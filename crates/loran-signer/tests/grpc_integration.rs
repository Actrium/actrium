use base64::Engine as _;
use loran_proto::{
    admin::v1::NonceCredential,
    signer::v1::{
        EnsureNamedKeyRequest, HealthCheckRequest, LookupNamedKeysRequest, SignRequest,
        signer_client::SignerClient,
    },
};
use nonce_auth::{CredentialBuilder, storage::MemoryStorage};
use signer::{
    GrpcClient, GrpcClientConfig, KeyEncryptor, KeyStorage, SignerError, SignerServiceConfig,
    create_grpc_service,
    types::{ensure_named_key_payload, lookup_named_keys_payload, sign_request_payload},
};
use tempfile::TempDir;
use tokio::{
    sync::oneshot,
    task::JoinHandle,
    time::{Duration, Instant, sleep},
};
use tokio_stream::wrappers::TcpListenerStream;
use tonic::{Code, transport::Server};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

struct GrpcTestServer {
    endpoint: String,
    shutdown_tx: Option<oneshot::Sender<()>>,
    handle: JoinHandle<()>,
    _temp_dir: TempDir,
}

impl Drop for GrpcTestServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        self.handle.abort();
    }
}

async fn start_grpc_server(psk: &str) -> GrpcTestServer {
    let temp_dir = tempfile::tempdir().expect("create temp dir");

    let config = SignerServiceConfig::default();

    let storage = KeyStorage::from_config(
        &config.storage,
        KeyEncryptor::no_encryption(),
        temp_dir.path(),
    )
    .await
    .expect("create key storage");

    let grpc_service = create_grpc_service(storage, MemoryStorage::new(), psk.to_string());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind tcp listener");
    let addr = listener.local_addr().expect("read listener addr");
    let endpoint = format!("http://{addr}");
    let incoming = TcpListenerStream::new(listener);

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let handle = tokio::spawn(async move {
        Server::builder()
            .add_service(grpc_service)
            .serve_with_incoming_shutdown(incoming, async move {
                let _ = shutdown_rx.await;
            })
            .await
            .expect("grpc test server crashed");
    });

    GrpcTestServer {
        endpoint,
        shutdown_tx: Some(shutdown_tx),
        handle,
        _temp_dir: temp_dir,
    }
}

async fn connect_client(endpoint: &str) -> SignerClient<tonic::transport::Channel> {
    let start = Instant::now();
    loop {
        if let Ok(client) = SignerClient::connect(endpoint.to_string()).await {
            return client;
        }

        if start.elapsed() > CONNECT_TIMEOUT {
            panic!("grpc server not ready at {endpoint}");
        }
        sleep(Duration::from_millis(50)).await;
    }
}

fn sign_credential(psk: &str, payload: &str) -> NonceCredential {
    let credential = CredentialBuilder::new(psk.as_bytes())
        .sign(payload.as_bytes())
        .expect("sign nonce credential");

    NonceCredential {
        timestamp: credential.timestamp,
        nonce: credential.nonce,
        signature: credential.signature,
    }
}

fn sign_credential_with_timestamp(psk: &str, payload: &str, ts: u64) -> NonceCredential {
    let credential = CredentialBuilder::new(psk.as_bytes())
        .with_time_provider(move || Ok(ts))
        .sign(payload.as_bytes())
        .expect("sign nonce credential with timestamp");

    NonceCredential {
        timestamp: credential.timestamp,
        nonce: credential.nonce,
        signature: credential.signature,
    }
}

#[tokio::test]
async fn test_grpc_health_and_key_lifecycle() {
    let psk = "test-signer-grpc-psk";
    let server = start_grpc_server(psk).await;
    let mut client = connect_client(&server.endpoint).await;

    let health_before = client
        .health_check(HealthCheckRequest {
            credential: sign_credential(psk, "health_check"),
        })
        .await
        .expect("health check before generate")
        .into_inner();
    assert_eq!(health_before.status, "healthy");
    assert_eq!(health_before.service, "signer");
    assert_eq!(health_before.key_count, 0);

    let generated = client
        .ensure_named_key(EnsureNamedKeyRequest {
            name: "test".to_string(),
            credential: sign_credential(psk, &ensure_named_key_payload("test")),
        })
        .await
        .expect("ensure named key")
        .into_inner();
    assert!(generated.key_id > 0);

    // verifying key must be 32-byte Ed25519 public key
    let vk_bytes = base64::engine::general_purpose::STANDARD
        .decode(generated.verifying_key.as_bytes())
        .expect("verifying key should be valid base64");
    assert_eq!(vk_bytes.len(), 32, "Ed25519 verifying key must be 32 bytes");

    // sign a message using the generated key
    let message = b"test message for signing";
    let signature = client
        .sign(SignRequest {
            key_id: generated.key_id,
            message: message.to_vec(),
            credential: sign_credential(psk, &sign_request_payload(generated.key_id, message)),
        })
        .await
        .expect("sign message")
        .into_inner();
    assert_eq!(
        signature.signature.len(),
        64,
        "Ed25519 signature must be 64 bytes"
    );

    // verify signature is valid
    let vk_array: [u8; 32] = vk_bytes.try_into().unwrap();
    let verifying_key = ed25519_dalek::VerifyingKey::from_bytes(&vk_array).unwrap();
    let sig_array: [u8; 64] = signature.signature.try_into().unwrap();
    let sig = ed25519_dalek::Signature::from_bytes(&sig_array);
    use ed25519_dalek::Verifier;
    assert!(
        verifying_key.verify(message, &sig).is_ok(),
        "Signature must verify"
    );

    let health_after = client
        .health_check(HealthCheckRequest {
            credential: sign_credential(psk, "health_check"),
        })
        .await
        .expect("health check after generate")
        .into_inner();
    assert!(health_after.key_count >= 1);
}

#[tokio::test]
async fn test_grpc_ensure_named_key_rejects_invalid_signature() {
    let psk = "test-signer-grpc-psk";
    let server = start_grpc_server(psk).await;
    let mut client = connect_client(&server.endpoint).await;

    let err = client
        .ensure_named_key(EnsureNamedKeyRequest {
            name: "test".to_string(),
            credential: sign_credential(psk, &ensure_named_key_payload("other")),
        })
        .await
        .expect_err("a credential for another name must be rejected");
    assert_eq!(err.code(), Code::Unauthenticated);
}

#[tokio::test]
async fn test_grpc_sign_authentication_binds_exact_message() {
    let psk = "test-ks-grpc-psk";
    let server = start_grpc_server(psk).await;
    let mut client = connect_client(&server.endpoint).await;
    let generated = client
        .ensure_named_key(EnsureNamedKeyRequest {
            name: "test".to_string(),
            credential: sign_credential(psk, &ensure_named_key_payload("test")),
        })
        .await
        .expect("ensure named key")
        .into_inner();

    let approved_message = b"approved";
    let error = client
        .sign(SignRequest {
            key_id: generated.key_id,
            message: b"tampered".to_vec(),
            credential: sign_credential(
                psk,
                &sign_request_payload(generated.key_id, approved_message),
            ),
        })
        .await
        .expect_err("credential for different bytes must be rejected");

    assert_eq!(error.code(), Code::Unauthenticated);
}

#[tokio::test]
async fn test_grpc_rejects_replay_nonce() {
    let psk = "test-signer-grpc-psk";
    let server = start_grpc_server(psk).await;
    let mut client = connect_client(&server.endpoint).await;

    let credential = sign_credential(psk, &ensure_named_key_payload("test"));
    client
        .ensure_named_key(EnsureNamedKeyRequest {
            name: "test".to_string(),
            credential: credential.clone(),
        })
        .await
        .expect("first request should succeed");

    let replay_err = client
        .ensure_named_key(EnsureNamedKeyRequest {
            name: "test".to_string(),
            credential,
        })
        .await
        .expect_err("replayed nonce should be rejected");
    assert_eq!(replay_err.code(), Code::Unauthenticated);
}

#[tokio::test]
async fn test_grpc_sign_nonexistent_key_returns_not_found() {
    let psk = "test-signer-grpc-psk";
    let server = start_grpc_server(psk).await;
    let mut client = connect_client(&server.endpoint).await;

    let missing_key_id = 9_999_999_u32;
    let message = b"test";
    let err = client
        .sign(SignRequest {
            key_id: missing_key_id,
            message: message.to_vec(),
            credential: sign_credential(psk, &sign_request_payload(missing_key_id, message)),
        })
        .await
        .expect_err("missing key should return not found");
    assert_eq!(err.code(), Code::NotFound);
}

#[tokio::test]
async fn test_grpc_rejects_stale_timestamp() {
    let psk = "test-signer-grpc-psk";
    let server = start_grpc_server(psk).await;
    let mut client = connect_client(&server.endpoint).await;

    let err = client
        .health_check(HealthCheckRequest {
            credential: sign_credential_with_timestamp(psk, "health_check", 0),
        })
        .await
        .expect_err("stale timestamp should be rejected");
    assert_eq!(err.code(), Code::Unauthenticated);
}

#[tokio::test]
async fn lookup_named_keys_is_authenticated_and_never_provisions_or_revives_keys() {
    let psk = "lookup-test";
    let server = start_grpc_server(psk).await;
    let mut client = connect_client(&server.endpoint).await;
    let mut lookup = LookupNamedKeysRequest {
        names: vec!["first".into(), "second".into()],
        credential: sign_credential(psk, &lookup_named_keys_payload(&["firstsecond".into()])),
    };
    assert_eq!(
        client
            .lookup_named_keys(lookup.clone())
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    lookup.credential = sign_credential(psk, &lookup_named_keys_payload(&lookup.names));
    assert!(
        client
            .lookup_named_keys(lookup.clone())
            .await
            .unwrap()
            .into_inner()
            .verifying_keys
            .is_empty()
    );
    assert!(client.lookup_named_keys(lookup).await.is_err());
    let health = || HealthCheckRequest {
        credential: sign_credential(psk, "health_check"),
    };
    assert_eq!(
        client
            .health_check(health())
            .await
            .unwrap()
            .into_inner()
            .key_count,
        0
    );

    let mut signer = GrpcClient::new(&GrpcClientConfig {
        endpoint: server.endpoint.clone(),
        loran_shared_key: psk.into(),
        timeout_seconds: 5,
        enable_tls: false,
        tls_domain: None,
        ca_cert: None,
        client_cert: None,
        client_key: None,
    })
    .await
    .unwrap();
    let (_, key) = signer.ensure_named_key("first").await.unwrap();
    signer.retire_named_key("second").await.unwrap();
    let mut names: Vec<_> = (0..128).map(|i| format!("missing-{i}")).collect();
    names.extend(["first".into(), "second".into()]);
    assert_eq!(
        signer.lookup_named_keys(&names).await.unwrap(),
        [("first".into(), key)].into()
    );
    assert_eq!(
        client
            .health_check(health())
            .await
            .unwrap()
            .into_inner()
            .key_count,
        2
    );
}

#[tokio::test]
async fn test_signer_grpc_client_end_to_end() {
    let psk = "test-signer-grpc-psk";
    let server = start_grpc_server(psk).await;

    let mut client = GrpcClient::new(&GrpcClientConfig {
        endpoint: server.endpoint.clone(),
        loran_shared_key: psk.to_string(),
        timeout_seconds: 5,
        enable_tls: false,
        tls_domain: None,
        ca_cert: None,
        client_cert: None,
        client_key: None,
    })
    .await
    .expect("create grpc client");

    let status = client.health_check().await.expect("health check");
    assert_eq!(status, "healthy");

    let (key_id, verifying_key_bytes) = client
        .ensure_named_key("test")
        .await
        .expect("ensure named key");
    assert!(key_id > 0);
    assert_eq!(
        client
            .get_verifying_key(key_id)
            .await
            .expect("verifying key"),
        verifying_key_bytes
    );

    // sign a message
    let message = b"end-to-end test message";
    let signature = client.sign(key_id, message).await.expect("sign");
    assert_eq!(signature.len(), 64);

    // verify signature
    let verifying_key = ed25519_dalek::VerifyingKey::from_bytes(&verifying_key_bytes).unwrap();
    let sig_array: [u8; 64] = signature.try_into().unwrap();
    let sig = ed25519_dalek::Signature::from_bytes(&sig_array);
    use ed25519_dalek::Verifier;
    assert!(
        verifying_key.verify(message, &sig).is_ok(),
        "Signature must verify end-to-end"
    );
    assert_eq!(
        client.active_signing_key(key_id).await.unwrap(),
        verifying_key_bytes
    );
    client.retire_named_key("test").await.unwrap();
    assert!(client.active_signing_key(key_id).await.is_err());
    assert_eq!(
        client.get_verifying_key(key_id).await.unwrap(),
        verifying_key_bytes
    );
}

#[tokio::test]
async fn test_signer_grpc_client_rejects_wrong_shared_secret() {
    let server = start_grpc_server("correct-secret").await;

    let mut client = GrpcClient::new(&GrpcClientConfig {
        endpoint: server.endpoint.clone(),
        loran_shared_key: "wrong-secret".to_string(),
        timeout_seconds: 5,
        enable_tls: false,
        tls_domain: None,
        ca_cert: None,
        client_cert: None,
        client_key: None,
    })
    .await
    .expect("create grpc client");

    let err = client
        .ensure_named_key("test")
        .await
        .expect_err("wrong shared secret should fail");
    match err {
        SignerError::Internal(msg) => {
            assert!(
                msg.contains("valid authentication credentials")
                    || msg.contains("Invalid signature"),
                "unexpected error message: {msg}"
            );
        }
        other => panic!("expected internal grpc auth error, got {other:?}"),
    }
}

#[tokio::test]
async fn test_signer_grpc_client_rejects_invalid_endpoint() {
    let result = GrpcClient::new(&GrpcClientConfig {
        endpoint: "not-a-valid-endpoint".to_string(),
        loran_shared_key: "test-signer-grpc-psk".to_string(),
        timeout_seconds: 1,
        enable_tls: false,
        tls_domain: None,
        ca_cert: None,
        client_cert: None,
        client_key: None,
    })
    .await;

    match result {
        Ok(_) => panic!("invalid endpoint should be rejected"),
        Err(SignerError::Internal(msg)) => {
            assert!(
                msg.contains("Invalid endpoint") || msg.contains("Failed to connect to Signer"),
                "unexpected error message: {msg}"
            );
        }
        Err(other) => panic!("expected invalid endpoint internal error, got {other:?}"),
    }
}

#[tokio::test]
async fn test_signer_grpc_client_fails_when_server_unreachable() {
    let listener =
        std::net::TcpListener::bind("127.0.0.1:0").expect("bind temporary local listener");
    let addr = listener.local_addr().expect("read temporary listener addr");
    drop(listener);

    let result = GrpcClient::new(&GrpcClientConfig {
        endpoint: format!("http://{addr}"),
        loran_shared_key: "test-signer-grpc-psk".to_string(),
        timeout_seconds: 1,
        enable_tls: false,
        tls_domain: None,
        ca_cert: None,
        client_cert: None,
        client_key: None,
    })
    .await;

    match result {
        Ok(_) => panic!("unreachable endpoint should fail"),
        Err(SignerError::Internal(msg)) => {
            assert!(
                msg.contains("Failed to connect to Signer"),
                "unexpected error message: {msg}"
            );
        }
        Err(other) => panic!("expected connection failure internal error, got {other:?}"),
    }
}
