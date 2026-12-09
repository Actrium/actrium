use std::{fs, net::SocketAddr, path::Path, sync::Arc, time::Duration};

use anyhow::{Context, Result, ensure};
use axum::{Router, body::Body, extract::Request};
use rcgen::{
    CertificateParams, CertificateSigningRequestParams, ExtendedKeyUsagePurpose, Issuer, KeyPair,
    KeyUsagePurpose,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use sha2::{Digest, Sha256};
use tokio::{net::TcpListener, task::JoinSet};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use uuid::Uuid;

#[derive(Clone)]
pub struct PeerCertificate(pub Option<String>);

pub fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub fn certificates(path: &Path) -> Result<Vec<CertificateDer<'static>>> {
    let values = CertificateDer::pem_file_iter(path)
        .with_context(|| format!("read certificates from {}", path.display()))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .with_context(|| format!("parse certificates from {}", path.display()))?;
    ensure!(!values.is_empty(), "no certificates in {}", path.display());
    Ok(values)
}

pub fn new_internal_client_identity(ca: &Path, ca_key: &Path) -> Result<(Vec<u8>, String)> {
    let ca_key_pair = KeyPair::from_pem(&fs::read_to_string(ca_key)?)?;
    let issuer = Issuer::from_ca_cert_pem(&fs::read_to_string(ca)?, ca_key_pair)?;
    let client_key = KeyPair::generate()?;
    let mut params = CertificateParams::default();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "asp-internal-dispatch");
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    // Renewals can reuse the public key, but each certificate needs its own serial number.
    params.serial_number = Some(Uuid::new_v4().as_bytes().to_vec().into());
    params.not_before = time::OffsetDateTime::now_utc() - time::Duration::minutes(5);
    params.not_after = params.not_before + time::Duration::days(365);
    let certificate = params.signed_by(&client_key, &issuer)?;
    let mut pem = certificate.pem().into_bytes();
    pem.extend_from_slice(client_key.serialize_pem().as_bytes());
    Ok((pem, digest(certificate.der().as_ref())))
}

pub fn new_client_certificate(
    ca: &Path,
    ca_key: &Path,
    csr: &str,
    pool_id: Uuid,
) -> Result<(String, String)> {
    let key = KeyPair::from_pem(&fs::read_to_string(ca_key)?)?;
    let issuer = Issuer::from_ca_cert_pem(&fs::read_to_string(ca)?, key)?;
    let mut request = CertificateSigningRequestParams::from_pem(csr)?;
    let mut params = CertificateParams::default();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, pool_id.to_string());
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    params.not_before = time::OffsetDateTime::now_utc() - time::Duration::minutes(5);
    params.not_after = params.not_before + time::Duration::days(90);
    request.params = params;
    let certificate = request.signed_by(&issuer)?;
    Ok((certificate.pem(), digest(certificate.der().as_ref())))
}

pub struct Listener {
    socket: TcpListener,
    acceptor: tokio_rustls::TlsAcceptor,
}

impl Listener {
    pub async fn bind(
        address: SocketAddr,
        certificate: &Path,
        key: &Path,
        agent_ca: &Path,
    ) -> Result<Self> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut root = rustls::RootCertStore::empty();
        for cert in certificates(agent_ca)? {
            root.add(cert)?;
        }
        let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
            Arc::new(root),
            provider.clone(),
        )
        .allow_unauthenticated()
        .build()?;
        let private_key = PrivateKeyDer::from_pem_file(key)
            .with_context(|| format!("server TLS file has no private key: {}", key.display()))?;
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_client_cert_verifier(verifier)
            .with_single_cert(certificates(certificate)?, private_key)?;
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let socket = TcpListener::bind(address)
            .await
            .with_context(|| format!("bind ASP HTTPS listener at {address}"))?;
        Ok(Self { socket, acceptor })
    }

    pub(crate) fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    pub async fn serve(self, app: Router, cancel: CancellationToken) -> Result<()> {
        const MAX_CONNECTIONS: usize = 512;
        const MAX_HANDSHAKES: usize = 64;
        const MAX_UNAUTHENTICATED_CONNECTIONS: usize = 64;
        const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
        const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);
        const H2_KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(20);
        const H2_KEEP_ALIVE_TIMEOUT: Duration = Duration::from_secs(10);
        const UNAUTHENTICATED_LIFETIME: Duration = Duration::from_secs(1200);

        let total_permits = Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS));
        let handshake_permits = Arc::new(tokio::sync::Semaphore::new(MAX_HANDSHAKES));
        let unauthenticated_permits =
            Arc::new(tokio::sync::Semaphore::new(MAX_UNAUTHENTICATED_CONNECTIONS));
        let mut connections = JoinSet::new();
        loop {
            let (stream, _) = tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                _ = connections.join_next(), if !connections.is_empty() => continue,
                result = self.socket.accept() => match result {
                    Ok(accepted) => accepted,
                    Err(error) => {
                        tracing::warn!(%error, "ASP TLS listener accept error");
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                },
            };
            let Ok(total_permit) = total_permits.clone().try_acquire_owned() else {
                continue;
            };
            let Ok(handshake_permit) = handshake_permits.clone().try_acquire_owned() else {
                continue;
            };
            let acceptor = self.acceptor.clone();
            let app = app.clone();
            let unauthenticated_permits = unauthenticated_permits.clone();
            connections.spawn(async move {
                let _total_permit = total_permit;
                let accepted =
                    tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await;
                drop(handshake_permit);
                let Ok(Ok(stream)) = accepted else {
                    return;
                };
                let fingerprint = stream
                    .get_ref()
                    .1
                    .peer_certificates()
                    .and_then(|chain| chain.first())
                    .map(|cert| digest(cert.as_ref()));
                let _unauth_permit = if fingerprint.is_none() {
                    let Ok(permit) = unauthenticated_permits.try_acquire_owned() else {
                        return;
                    };
                    Some(permit)
                } else {
                    None
                };
                let unauthenticated = fingerprint.is_none();
                let service = hyper_util::service::TowerToHyperService::new(tower::service_fn(
                    move |mut request: Request<hyper::body::Incoming>| {
                        let app = app.clone();
                        request
                            .extensions_mut()
                            .insert(PeerCertificate(fingerprint.clone()));
                        async move { app.oneshot(request.map(Body::new)).await }
                    },
                ));
                let io = hyper_util::rt::TokioIo::new(stream);
                let timer = hyper_util::rt::TokioTimer::new();
                let mut builder = hyper_util::server::conn::auto::Builder::new(
                    hyper_util::rt::TokioExecutor::new(),
                );
                let mut http1 = builder.http1();
                http1
                    .timer(timer.clone())
                    .header_read_timeout(HEADER_READ_TIMEOUT);
                if unauthenticated {
                    http1.keep_alive(false);
                }
                builder
                    .http2()
                    .timer(timer)
                    .keep_alive_interval(H2_KEEP_ALIVE_INTERVAL)
                    .keep_alive_timeout(H2_KEEP_ALIVE_TIMEOUT);
                let connection = builder.serve_connection(io, service);
                if unauthenticated {
                    let _ = tokio::time::timeout(UNAUTHENTICATED_LIFETIME, connection).await;
                } else {
                    let _ = connection.await;
                }
            });
        }
        connections.shutdown().await;
        Ok(())
    }
}
