use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::{mpsc, oneshot};

type Response = Result<Claims, QueryFailure>;

fn fixture() -> (InboundPermit, Claims, Arc<AtomicBool>) {
    let now = now_ms();
    let claims = Claims {
        instance: "instance".into(),
        issued_at_ms: now.saturating_sub(1),
        not_after_ms: now + 120_000,
        ..Default::default()
    };
    let channel = Arc::new(crate::transport::secure_channel::test_context(1));
    let live = Arc::new(AtomicBool::new(true));
    let observed = live.clone();
    let permit = InboundPermit {
        pin: RpcPin {
            channel,
            not_after_ms: claims.not_after_ms,
        },
        authority_id: authority_id(&claims),
        state: Arc::new(RwLock::new(Some(claims.clone()))),
        live: Arc::new(move || observed.load(Ordering::SeqCst)),
        query: None,
        envelope_digest: [0; 32],
    };
    (permit, claims, live)
}

fn start_watch(
    permit: InboundPermit,
) -> (
    mpsc::UnboundedReceiver<oneshot::Sender<Response>>,
    tokio::task::JoinHandle<()>,
) {
    let (sender, receiver) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        permit
            .watch_with(move || {
                let (respond, response) = oneshot::channel();
                sender.send(respond).unwrap();
                async move { response.await.unwrap() }
            })
            .await;
    });
    (receiver, task)
}

#[tokio::test(start_paused = true)]
async fn transient_rechecks_back_off_without_extending_the_existing_claim() {
    let (permit, old, _) = fixture();
    let state = permit.state.clone();
    let (mut requests, task) = start_watch(permit);
    let mut request = requests.recv().await.unwrap();
    for seconds in [1, 2, 4, 8, 10, 10] {
        let previous = tokio::time::Instant::now();
        request.send(Err(QueryFailure::Interrupted)).unwrap();
        request = requests.recv().await.unwrap();
        assert_eq!(
            tokio::time::Instant::now() - previous,
            Duration::from_secs(seconds)
        );
        assert_eq!(state.read().unwrap().as_ref(), Some(&old));
    }

    let mut fresh = old.clone();
    fresh.issued_at_ms += 1;
    fresh.not_after_ms += 1_000;
    request.send(Ok(fresh.clone())).unwrap();
    tokio::task::yield_now().await;
    assert_eq!(state.read().unwrap().as_ref(), Some(&fresh));
    task.abort();
}

#[tokio::test(start_paused = true)]
async fn authenticated_rejection_is_not_retried() {
    let (permit, old, _) = fixture();
    let state = permit.state.clone();
    let (mut requests, task) = start_watch(permit);
    requests
        .recv()
        .await
        .unwrap()
        .send(Err(QueryFailure::Denied))
        .unwrap();
    task.await.unwrap();
    assert!(requests.recv().await.is_none());
    assert_eq!(state.read().unwrap().as_ref(), Some(&old));
}

#[tokio::test(start_paused = true)]
async fn changed_scope_never_replaces_the_original_claim() {
    let (permit, old, _) = fixture();
    let state = permit.state.clone();
    let (mut requests, task) = start_watch(permit);
    let mut wrong = old.clone();
    wrong.instance = "replacement".into();
    wrong.issued_at_ms += 1;
    wrong.not_after_ms += 1_000;
    requests.recv().await.unwrap().send(Ok(wrong)).unwrap();
    task.await.unwrap();
    assert_eq!(state.read().unwrap().as_ref(), Some(&old));
    assert!(requests.recv().await.is_none());
}

#[tokio::test(start_paused = true)]
async fn channel_replacement_interrupts_an_in_flight_recheck() {
    let (permit, old, live) = fixture();
    let state = permit.state.clone();
    let (mut requests, task) = start_watch(permit);
    let reply = requests.recv().await.unwrap();
    live.store(false, Ordering::SeqCst);
    task.await.unwrap();
    assert!(reply.send(Ok(old.clone())).is_err());
    assert_eq!(state.read().unwrap().as_ref(), Some(&old));
}

#[tokio::test(start_paused = true)]
async fn expired_or_retired_permits_never_start_another_attempt() {
    for expire in [false, true] {
        let (permit, _, live) = fixture();
        let state = permit.state.clone();
        let (mut requests, task) = start_watch(permit);
        requests
            .recv()
            .await
            .unwrap()
            .send(Err(QueryFailure::Interrupted))
            .unwrap();
        if expire {
            state.write().unwrap().as_mut().unwrap().not_after_ms = now_ms();
        } else {
            live.store(false, Ordering::SeqCst);
        }
        task.await.unwrap();
        assert!(requests.recv().await.is_none());
    }
}

#[tokio::test]
async fn a_hung_recheck_cannot_outlive_the_existing_claim() {
    let (permit, _, _) = fixture();
    permit.state.write().unwrap().as_mut().unwrap().not_after_ms = now_ms() + 1_000;
    let (mut requests, task) = start_watch(permit);
    let reply = requests.recv().await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("permit expiry must cancel a hung recheck")
        .unwrap();
    assert!(reply.send(Err(QueryFailure::Interrupted)).is_err());
}

#[tokio::test(start_paused = true)]
async fn monotonic_deadline_limits_retries_even_when_wall_time_does_not_advance() {
    let (permit, _, _) = fixture();
    permit.state.write().unwrap().as_mut().unwrap().not_after_ms = now_ms() + 2_250;
    let (mut requests, task) = start_watch(permit);
    requests
        .recv()
        .await
        .unwrap()
        .send(Err(QueryFailure::Interrupted))
        .unwrap();
    let reply = requests.recv().await.unwrap();
    task.await.unwrap();
    assert!(reply.send(Err(QueryFailure::Interrupted)).is_err());
    assert!(requests.recv().await.is_none());
}
