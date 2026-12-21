//! A VM manager receives only typed operations. The workload paths and
//! executable selection belong to the operating system's service policy.
use anyhow::{Context, Result, ensure};
use asp_protocol::Task;
use serde::{Deserialize, Serialize};
use std::{future::Future, pin::Pin, time::Duration};
use uuid::Uuid;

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
    pub(crate) fn for_task(action: &str, task: &Task) -> Result<Self> {
        let service = task.service_id;
        let operation_id = task.operation_id;
        let revision = task.revision;
        ensure!(
            !service.is_nil() && !operation_id.is_nil() && revision > 0,
            "invalid operation"
        );
        Ok(match action {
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
        })
    }
}

/// One implementation per Agent. Return an empty acknowledgement, the
/// canonical ready Actr ID or the systemd properties expected by the VM observer.
pub trait VmControl: Send + Sync {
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
    let output = tokio::time::timeout(timeout, control.invoke(request))
        .await
        .context("VM provider timed out")??;
    ensure!(output.len() <= 8192, "oversized VM provider response");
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
}
