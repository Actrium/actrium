//! Initialization needed when Wasmtime replaces a trapped guest Store.

use crate::executor::LifecyclePhase;
use crate::workload::{HostAbiFn, InvocationContext};
use actr_protocol::ActrResult;
use futures_util::future::BoxFuture;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

type LifecycleCall = (InvocationContext, HostAbiFn);

pub(crate) type LifecycleContextFactory =
    Arc<dyn Fn(LifecyclePhase) -> BoxFuture<'static, ActrResult<LifecycleCall>> + Send + Sync>;

/// Node-owned context factory and terminal failure signal. The factory uses
/// lifecycle authority and current credentials, never the triggering RPC.
#[derive(Default)]
pub(crate) struct WasmRecovery {
    context: Mutex<Option<LifecycleContextFactory>>,
    pub(crate) failed: CancellationToken,
    pub(crate) stopping: CancellationToken,
}

impl WasmRecovery {
    pub(super) fn attempt(self: &Arc<Self>) -> RecoveryAttempt {
        RecoveryAttempt {
            recovery: self.clone(),
            armed: true,
        }
    }

    pub(crate) fn set_context_factory(&self, factory: LifecycleContextFactory) {
        *self.context.lock().expect("WASM recovery context poisoned") = Some(factory);
    }

    pub(super) async fn context(
        &self,
        phase: LifecyclePhase,
        mut original: LifecycleCall,
    ) -> ActrResult<LifecycleCall> {
        let factory = self
            .context
            .lock()
            .expect("WASM recovery context poisoned")
            .clone();
        if let Some(factory) = factory {
            factory(phase).await
        } else {
            // Standalone host users (including the integration harness) may
            // supply their own lifecycle bridge. Retain only lifecycle calls.
            original.0.caller_id = None;
            Ok(original)
        }
    }
}

/// An abandoned replacement is unusable. Ordered teardown is terminal without
/// converting a deliberate stop into a backend failure.
pub(super) struct RecoveryAttempt {
    recovery: Arc<WasmRecovery>,
    armed: bool,
}

impl RecoveryAttempt {
    pub(super) fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for RecoveryAttempt {
    fn drop(&mut self) {
        if self.armed && !self.recovery.stopping.is_cancelled() {
            self.recovery.failed.cancel();
        }
    }
}

/// Only startup phases belong to recovery. In particular, neither an inbound
/// dispatch nor any of its replies or egress operations is replayed.
#[derive(Default)]
pub(super) struct StartupHooks {
    start: Option<LifecycleCall>,
    ready: Option<LifecycleCall>,
}

impl StartupHooks {
    pub(super) fn remember(
        &mut self,
        phase: LifecyclePhase,
        invocation: &InvocationContext,
        host_abi: &HostAbiFn,
    ) {
        let slot = match phase {
            LifecyclePhase::OnStart => &mut self.start,
            LifecyclePhase::OnReady => &mut self.ready,
            LifecyclePhase::OnStop => return,
        };
        *slot = Some((invocation.clone(), host_abi.clone()));
    }

    pub(super) fn calls(&self) -> impl Iterator<Item = (LifecyclePhase, LifecycleCall)> {
        [
            (LifecyclePhase::OnStart, self.start.clone()),
            (LifecyclePhase::OnReady, self.ready.clone()),
        ]
        .into_iter()
        .filter_map(|(phase, call)| call.map(|call| (phase, call)))
    }
}
