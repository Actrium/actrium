//! A VM manager receives only typed operations. The workload paths and
//! executable selection belong to the operating system's service policy.
use anyhow::{Context, Result, ensure};
use asp_protocol::Task;
use serde::{Deserialize, Serialize};
use std::{future::Future, pin::Pin, time::Duration};
use uuid::Uuid;

const MAX_SINGLE_RESPONSE_BYTES: usize = 8 * 1024;
const MAX_LIST_RESPONSE_BYTES: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "kebab-case", deny_unknown_fields)]
pub enum VmRequest {
    List,
    Status {
        service: Uuid,
    },
    Start {
        service: Uuid,
        operation_id: Uuid,
        revision: u64,
    },
    Stop {
        service: Uuid,
    },
    ReadReady {
        service: Uuid,
        operation_id: Uuid,
        revision: u64,
    },
    Clean {
        service: Uuid,
    },
}

impl VmRequest {
    pub fn validate(&self) -> Result<()> {
        match *self {
            Self::List => Ok(()),
            Self::Status { service } | Self::Stop { service } | Self::Clean { service } => {
                ensure!(!service.is_nil(), "invalid service id");
                Ok(())
            }
            Self::Start {
                service,
                operation_id,
                revision,
            }
            | Self::ReadReady {
                service,
                operation_id,
                revision,
            } => {
                ensure!(
                    !service.is_nil() && !operation_id.is_nil() && revision > 0,
                    "invalid operation"
                );
                Ok(())
            }
        }
    }

    pub(crate) fn for_task(action: &str, task: &Task) -> Result<Self> {
        let service = task.service_id;
        let operation_id = task.operation_id;
        let revision = task.revision;
        ensure!(
            !service.is_nil() && !operation_id.is_nil() && revision > 0,
            "invalid operation"
        );
        let request = match action {
            "start" => Self::Start {
                service,
                operation_id,
                revision,
            },
            "read-ready" => Self::ReadReady {
                service,
                operation_id,
                revision,
            },
            "stop" => Self::Stop { service },
            "clean" => Self::Clean { service },
            _ => anyhow::bail!("unsupported VM action"),
        };
        request.validate()?;
        Ok(request)
    }
}

/// One implementation per Agent. Return an empty acknowledgement, the
/// canonical ready Actr ID or the systemd properties expected by the VM observer.
pub trait VmControl: Send + Sync {
    fn accepts_authorizations(&self) -> bool {
        false
    }

    /// The measured host checks direct approvals itself before launch.
    fn accepts_direct_deployments(&self) -> bool {
        false
    }

    /// Stage a delivery for local verification, or clear the staged delivery.
    fn stage_authorizations(
        &self,
        _: Option<asp_protocol::authorization::PoolAuthorization>,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + '_>> {
        Box::pin(async { anyhow::bail!("VM provider does not support authorization delivery") })
    }

    /// Opt in when the guest measures the mounted workload filesystem on
    /// every poll. A missing observation then means zero available storage.
    fn uses_live_storage(&self) -> bool {
        false
    }

    /// Registration and reporting can precede the privileged VM broker.
    /// While this returns false the Agent heartbeats without claiming work.
    fn ready_for_tasks(&self) -> bool {
        true
    }

    /// Identify the boot and Service served by the live Broker. Sending
    /// capacity or a busy heartbeat alone cannot make a fresh VM ready.
    fn ready_boot(&self) -> Option<asp_protocol::ReadyBoot> {
        None
    }

    /// Report at most the current Service's authenticated archive.
    fn cached_archive(&self) -> Option<asp_protocol::CachedArchive> {
        None
    }

    /// A live storage ceiling. Zero keeps enrollment and control available,
    /// but this worker must not accept new package placements.
    fn storage_bytes(&self) -> Option<u64> {
        None
    }

    fn invoke(
        &self,
        request: VmRequest,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>>> + Send + '_>>;
}

pub(super) async fn invoke(
    control: &dyn VmControl,
    request: VmRequest,
    timeout: Duration,
) -> Result<Vec<u8>> {
    request.validate()?;
    let output = tokio::time::timeout(timeout, control.invoke(request))
        .await
        .context("VM provider timed out")??;
    let max_response_bytes = match request {
        VmRequest::List => MAX_LIST_RESPONSE_BYTES,
        _ => MAX_SINGLE_RESPONSE_BYTES,
    };
    ensure!(
        output.len() <= max_response_bytes,
        "oversized VM provider response"
    );
    if matches!(
        request,
        VmRequest::Start { .. } | VmRequest::Stop { .. } | VmRequest::Clean { .. }
    ) {
        ensure!(output.is_empty(), "unexpected VM acknowledgement data");
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::future::{pending, ready};

    struct Probe(Vec<u8>);
    impl VmControl for Probe {
        fn invoke(
            &self,
            _: VmRequest,
        ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>>> + Send + '_>> {
            Box::pin(ready(Ok(self.0.clone())))
        }
    }

    struct Slow;
    impl VmControl for Slow {
        fn invoke(
            &self,
            _: VmRequest,
        ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>>> + Send + '_>> {
            Box::pin(pending())
        }
    }

    fn sample_task(service_id: Uuid, operation_id: Uuid, revision: u64) -> Task {
        serde_json::from_value(json!({
            "operation_id": operation_id,
            "service_id": service_id,
            "pool_id": Uuid::new_v4(),
            "revision": revision,
            "action": "start",
            "deployment": {
                "package": {
                    "name": "svc",
                    "profile": "actr.container/1",
                    "service": {
                        "sha256": "a".repeat(64),
                        "actor_type": "example.org/s@1.0.0",
                        "public_key": "",
                        "key_id": ""
                    }
                },
                "realm": "fixture@example.org",
                "issuer": "https://example.org",
                "ice_urls": [],
                "signaling": "wss://example.org",
                "service_href": "https://example.org",
                "open_join": false,
                "profile_sequence": 1,
                "cpu_millis": 1000,
                "memory_bytes": 1024,
                "storage_bytes": 4096
            }
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn typed_control_rejects_overflow_and_unexpected_data() {
        let timeout = Duration::from_secs(1);
        let service = Uuid::new_v4();
        assert!(
            invoke(
                &Probe(vec![1; 8193]),
                VmRequest::Status { service },
                timeout
            )
            .await
            .is_err()
        );
        assert!(
            invoke(&Probe(vec![1]), VmRequest::Clean { service }, timeout)
                .await
                .is_err()
        );
        invoke(&Probe(vec![]), VmRequest::Stop { service }, timeout)
            .await
            .unwrap();
        let valid = VmRequest::ReadReady {
            service,
            operation_id: Uuid::new_v4(),
            revision: 4,
        };
        let mut serialized = serde_json::to_value(valid).unwrap();
        assert_eq!(serialized["action"], "read-ready");
        assert_eq!(
            serde_json::from_value::<VmRequest>(serialized.clone()).unwrap(),
            valid
        );
        serialized["path"] = serde_json::json!("unexpected");
        assert!(serde_json::from_value::<VmRequest>(serialized).is_err());
    }

    #[test]
    fn for_task_maps_actions_and_rejects_invalid_operations() {
        let service = Uuid::new_v4();
        let operation_id = Uuid::new_v4();
        let task = sample_task(service, operation_id, 3);
        assert_eq!(
            VmRequest::for_task("start", &task).unwrap(),
            VmRequest::Start {
                service,
                operation_id,
                revision: 3,
            }
        );
        assert_eq!(
            VmRequest::for_task("read-ready", &task).unwrap(),
            VmRequest::ReadReady {
                service,
                operation_id,
                revision: 3,
            }
        );
        assert_eq!(
            VmRequest::for_task("stop", &task).unwrap(),
            VmRequest::Stop { service }
        );
        assert_eq!(
            VmRequest::for_task("clean", &task).unwrap(),
            VmRequest::Clean { service }
        );
        assert!(VmRequest::for_task("restart", &task).is_err());
        assert!(VmRequest::for_task("start", &sample_task(Uuid::nil(), operation_id, 1)).is_err());
        assert!(VmRequest::for_task("start", &sample_task(service, Uuid::nil(), 1)).is_err());
        assert!(VmRequest::for_task("start", &sample_task(service, operation_id, 0)).is_err());
    }

    #[tokio::test]
    async fn invoke_enforces_timeout() {
        let err = invoke(&Slow, VmRequest::List, Duration::from_millis(10))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("timed out"));
    }

    #[tokio::test]
    async fn list_allows_larger_responses_than_single_service_requests() {
        let timeout = Duration::from_secs(1);
        let service = Uuid::new_v4();

        let above_single = vec![b'x'; MAX_SINGLE_RESPONSE_BYTES + 1];
        assert_eq!(
            invoke(&Probe(above_single.clone()), VmRequest::List, timeout)
                .await
                .unwrap()
                .len(),
            MAX_SINGLE_RESPONSE_BYTES + 1
        );
        assert!(
            invoke(&Probe(above_single), VmRequest::Status { service }, timeout)
                .await
                .is_err()
        );

        let at_list_limit = vec![b'x'; MAX_LIST_RESPONSE_BYTES];
        assert_eq!(
            invoke(&Probe(at_list_limit), VmRequest::List, timeout)
                .await
                .unwrap()
                .len(),
            MAX_LIST_RESPONSE_BYTES
        );
        let above_list_limit = vec![b'x'; MAX_LIST_RESPONSE_BYTES + 1];
        assert!(
            invoke(&Probe(above_list_limit), VmRequest::List, timeout)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn validate_and_invoke_reject_invalid_requests() {
        struct Unreachable;
        impl VmControl for Unreachable {
            fn invoke(
                &self,
                _: VmRequest,
            ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>>> + Send + '_>> {
                panic!("provider must not be invoked for invalid requests");
            }
        }

        let service = Uuid::new_v4();
        let operation_id = Uuid::new_v4();
        let valid_requests = [
            VmRequest::List,
            VmRequest::Status { service },
            VmRequest::Start {
                service,
                operation_id,
                revision: 1,
            },
            VmRequest::Stop { service },
            VmRequest::ReadReady {
                service,
                operation_id,
                revision: 1,
            },
            VmRequest::Clean { service },
        ];
        for req in valid_requests {
            req.validate().unwrap();
        }

        let invalid_requests = [
            VmRequest::Status {
                service: Uuid::nil(),
            },
            VmRequest::Stop {
                service: Uuid::nil(),
            },
            VmRequest::Clean {
                service: Uuid::nil(),
            },
            VmRequest::Start {
                service: Uuid::nil(),
                operation_id,
                revision: 1,
            },
            VmRequest::Start {
                service,
                operation_id: Uuid::nil(),
                revision: 1,
            },
            VmRequest::Start {
                service,
                operation_id,
                revision: 0,
            },
            VmRequest::ReadReady {
                service: Uuid::nil(),
                operation_id,
                revision: 1,
            },
            VmRequest::ReadReady {
                service,
                operation_id: Uuid::nil(),
                revision: 1,
            },
            VmRequest::ReadReady {
                service,
                operation_id,
                revision: 0,
            },
        ];
        let timeout = Duration::from_secs(1);
        for req in invalid_requests {
            assert!(req.validate().is_err(), "{req:?} should fail validate()");
            assert!(
                invoke(&Unreachable, req, timeout).await.is_err(),
                "{req:?} should fail invoke()"
            );
        }
    }
}
