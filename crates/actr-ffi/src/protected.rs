//! Optional local authorization channel for a browser-launched Realm Front.
//! The socket carries proofs only. Application data always travels via the
//! authenticated Front actor and the actual peer discovered by Hyper.
mod exchange;
mod material;

use actr_protocol::{
    ActrId,
    verifier::{
        compute::{channel::ClientHandshake, multiplex::MultiplexChannel},
        now_ms,
    },
};
use anyhow::{Result, ensure};
use parking_lot::Mutex;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncWriteExt, BufReader},
    net::UnixStream,
    sync::{Mutex as AsyncMutex, watch},
    task::JoinHandle,
    time::timeout,
};

pub(crate) struct Protected {
    directory: PathBuf,
    front: Option<material::Front>,
    sessions: Mutex<HashMap<(String, String), Arc<Session>>>,
    closed: watch::Sender<bool>,
}

struct Session {
    link: Mutex<Option<Arc<Link>>>,
    opening: AsyncMutex<()>,
}

struct Link {
    caller: ActrId,
    target: ActrId,
    channel: Arc<Mutex<MultiplexChannel>>,
    renewal: JoinHandle<()>,
    invalidated: AtomicBool,
}

impl Link {
    fn close(&self) {
        self.invalidated.store(true, Ordering::Release);
        self.channel.lock().revoke();
        self.renewal.abort();
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.close();
    }
}

// Cancellation or a transport error leaves delivery uncertain. Do not reuse
// a sequence or let a late response complete a different call.
pub(crate) struct Pending {
    link: Arc<Link>,
    id: [u8; 16],
    complete: bool,
}

impl Pending {
    pub(crate) fn finish(mut self, reply: &[u8]) -> Result<Vec<u8>> {
        let (id, body) = self.link.channel.lock().open(reply, now_ms())?;
        ensure!(id == self.id, "mismatched protected response");
        self.complete = true;
        Ok(body)
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.complete {
            self.link.close();
        }
    }
}

impl Protected {
    /// A dedicated browser launch opts every Front in this process into
    /// protected delivery. An invalid or missing file never selects plaintext.
    pub(crate) fn configured(archive: &[u8]) -> Option<Arc<Self>> {
        std::env::var_os("ACTRIUM_PROTECTED_FRONT_DIR").map(|path| {
            Arc::new(Self {
                directory: PathBuf::from(path),
                // An invalid archive remains configured and fails closed.
                front: material::Front::read(archive).ok(),
                sessions: Mutex::new(HashMap::new()),
                closed: watch::channel(false).0,
            })
        })
    }

    async fn open(&self, caller: &ActrId, target: &ActrId) -> Result<Link> {
        let directory = material::directory(&self.directory, target)?;
        let m = material::load(&directory, caller, target)?;
        m.verify_front(
            self.front
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("invalid Front"))?,
        )?;
        let mut socket = BufReader::new(UnixStream::connect(&m.socket).await?);
        m.check_socket()?;
        // SAFETY: geteuid needs no pointers or caller-side invariants.
        ensure!(
            socket.get_ref().peer_cred()?.uid() == unsafe { libc::geteuid() },
            "foreign authorization gateway"
        );
        let hello = ClientHandshake::new()?;
        let dh = hello.public_key();
        let frame = format!(
            "{}\n",
            serde_json::json!({"op":"open","peer_dh":hex::encode(dh)})
        );
        socket.get_mut().write_all(frame.as_bytes()).await?;
        let mut history = exchange::ReplayWindow::default();
        let (scope, grant) = exchange::authorize(
            &mut socket,
            &m.deployment,
            &m.signature,
            target,
            &m.signing_key,
            dh,
            &mut history,
        )
        .await?;
        let mut until = grant.expires_ms();
        let channel = Arc::new(Mutex::new(MultiplexChannel::bind(
            hello,
            scope.clone(),
            &grant,
            now_ms(),
        )?));
        let peer = target.clone();
        let live = Arc::clone(&channel);
        let renewal = tokio::spawn(async move {
            loop {
                let left = until.min(m.deployment.expires_ms).saturating_sub(now_ms());
                if left == 0 || m.check_socket().is_err() {
                    break;
                }
                let next = exchange::authorize(
                    &mut socket,
                    &m.deployment,
                    &m.signature,
                    &peer,
                    &m.signing_key,
                    dh,
                    &mut history,
                );
                let Ok(Ok((observed, grant))) = timeout(Duration::from_millis(left), next).await
                else {
                    break;
                };
                if observed != scope
                    || m.check_socket().is_err()
                    || live.lock().renew(&grant, now_ms()).is_err()
                {
                    break;
                }
                until = grant.expires_ms();
            }
            live.lock().revoke();
        });
        Ok(Link {
            caller: caller.clone(),
            target: target.clone(),
            channel,
            renewal,
            invalidated: AtomicBool::new(false),
        })
    }

    fn session_slot(&self, caller: &ActrId, target: &ActrId) -> Result<Arc<Session>> {
        let mut sessions = self.sessions.lock();
        ensure!(!*self.closed.borrow(), "closed protected Front");
        sessions.retain(|_, session| {
            Arc::strong_count(session) > 1
                || session.link.lock().as_ref().is_some_and(|link| {
                    !link.invalidated.load(Ordering::Acquire) && !link.renewal.is_finished()
                })
        });
        let key = (caller.to_string_repr(), target.to_string_repr());
        if let Some(session) = sessions.get(&key) {
            return Ok(session.clone());
        }
        // Bound the number of concurrently live or opening authorizations.
        ensure!(sessions.len() < 64, "too many protected peers");
        let session = Arc::new(Session {
            link: Mutex::new(None),
            opening: AsyncMutex::new(()),
        });
        sessions.insert(key, session.clone());
        Ok(session)
    }

    async fn get_or_open(&self, caller: &ActrId, target: &ActrId) -> Result<Arc<Link>> {
        // Serialize establishment only for this caller and target. A slow
        // admission must not block another Service's independent session.
        let session = self.session_slot(caller, target)?;
        let _opening = session.opening.lock().await;
        ensure!(!*self.closed.borrow(), "closed protected Front");
        if let Some(link) = session.link.lock().as_ref()
            && !link.invalidated.load(Ordering::Acquire)
            && !link.renewal.is_finished()
        {
            ensure!(
                &link.caller == caller && &link.target == target,
                "different protected endpoints"
            );
            return Ok(link.clone());
        }
        let link = Arc::new(self.open(caller, target).await?);
        let mut slot = session.link.lock();
        ensure!(!*self.closed.borrow(), "closed protected Front");
        *slot = Some(link.clone());
        Ok(link)
    }

    async fn session(
        &self,
        caller: &ActrId,
        target: &ActrId,
        budget: Duration,
    ) -> Result<Arc<Link>> {
        let mut stop = self.closed.subscribe();
        ensure!(
            !*stop.borrow() && !budget.is_zero(),
            "inactive protected Front"
        );
        tokio::select! {
            biased;
            _=stop.changed()=>anyhow::bail!("closed protected Front"),
            link=timeout(budget,self.get_or_open(caller,target))=>link?,
        }
    }

    pub(crate) async fn prepare(&self, caller: &ActrId, target: &ActrId) -> Result<()> {
        // RTC setup has already completed. Hardware appraisal has its own
        // signed challenge deadline and may exceed a short RTC probe.
        self.session(caller, target, Duration::from_secs(120))
            .await
            .map(|_| ())
    }

    pub(crate) async fn begin(
        &self,
        caller: &ActrId,
        target: &ActrId,
        route: &str,
        body: &[u8],
        timeout_ms: i64,
    ) -> Result<(Pending, Vec<u8>)> {
        let budget = Duration::from_millis(u64::try_from(timeout_ms)?.min(120_000));
        let link = self.session(caller, target, budget).await?;
        let (id, wire) = link.channel.lock().seal(route, body, now_ms())?;
        Ok((
            Pending {
                link,
                id,
                complete: false,
            },
            wire,
        ))
    }

    pub(crate) fn close(&self) {
        self.closed.send_replace(true);
        for session in self.sessions.lock().values() {
            if let Some(link) = session.link.lock().take() {
                link.close();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_are_scoped_by_caller_and_target_and_close_together() -> Result<()> {
        let protected = Protected {
            directory: PathBuf::new(),
            front: None,
            sessions: Mutex::new(HashMap::new()),
            closed: watch::channel(false).0,
        };
        let caller = ActrId::from_string_repr("1.k7m2q9xh@provider.example")?;
        let other_caller = ActrId::from_string_repr("4.k7m2q9xh@provider.example")?;
        let first = ActrId::from_string_repr("2.k7m2q9xh@provider.example")?;
        let second = ActrId::from_string_repr("3.k7m2q9xh@provider.example")?;

        let a = protected.session_slot(&caller, &first)?;
        let a_again = protected.session_slot(&caller, &first)?;
        let b = protected.session_slot(&caller, &second)?;
        let c = protected.session_slot(&other_caller, &first)?;
        assert!(Arc::ptr_eq(&a, &a_again));
        assert!(!Arc::ptr_eq(&a, &b));
        assert!(!Arc::ptr_eq(&a, &c));
        let _opening = a.opening.try_lock()?;
        assert!(a_again.opening.try_lock().is_err());
        assert!(b.opening.try_lock().is_ok());

        protected.close();
        assert!(protected.session_slot(&caller, &first).is_err());
        assert!(protected.session_slot(&caller, &second).is_err());
        Ok(())
    }
}
