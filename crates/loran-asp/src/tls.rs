use std::{
    fs,
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use axum::{
    Router,
    body::Body,
    extract::Request,
    http::{Method, StatusCode, Version},
    response::IntoResponse,
};
use rcgen::{
    CertificateParams, CertificateSigningRequestParams, ExtendedKeyUsagePurpose, Issuer, KeyPair,
    KeyUsagePurpose, PublicKeyData,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use sha2::{Digest, Sha256};
use tokio::{net::TcpListener, task::JoinSet, time::Instant};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use uuid::Uuid;

#[derive(Clone)]
pub struct PeerCertificate(pub Option<String>);

/// SPKI digest from the leaf authenticated by the listener. Unlike the
/// certificate fingerprint, it remains stable during same-key renewal.
#[derive(Clone, Copy)]
pub struct PeerSpkiSha256(pub [u8; 32]);

fn peer_spki(certificate: &[u8]) -> Option<PeerSpkiSha256> {
    let (rest, parsed) = x509_parser::parse_x509_certificate(certificate).ok()?;
    rest.is_empty()
        .then(|| PeerSpkiSha256(Sha256::digest(parsed.public_key().raw).into()))
}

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

// A rotation bundle may contain both roots. Select the current signing key's
// certificate and serialize only its public DER, never the input file.
fn agent_issuer(ca: &Path, ca_key: &Path) -> Result<(Issuer<'static, KeyPair>, String)> {
    let key = KeyPair::from_pem(&fs::read_to_string(ca_key)?)?;
    let public = key.subject_public_key_info();
    for der in certificates(ca)? {
        let (rest, parsed) = x509_parser::parse_x509_certificate(&der)
            .map_err(|_| anyhow::anyhow!("invalid Agent issuer certificate"))?;
        if parsed.public_key().raw == public && parsed.validity().is_valid() {
            ensure!(rest.is_empty() && parsed.is_ca(), "invalid Agent issuer");
            let issuer = Issuer::from_ca_cert_der(&der, key)?;
            let public_pem = pem::encode_config(
                &pem::Pem::new("CERTIFICATE", der.as_ref()),
                pem::EncodeConfig::new().set_line_ending(pem::LineEnding::LF),
            );
            return Ok((issuer, public_pem));
        }
    }
    anyhow::bail!("no current Agent CA matches the signing key")
}

pub fn new_internal_client_identity(ca: &Path, ca_key: &Path) -> Result<(Vec<u8>, String)> {
    let (issuer, _) = agent_issuer(ca, ca_key)?;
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
) -> Result<(asp_protocol::Enrollment, String)> {
    let (issuer, agent_ca_pem) = agent_issuer(ca, ca_key)?;
    let mut request = CertificateSigningRequestParams::from_pem(csr)?;
    let mut params = CertificateParams::default();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, pool_id.to_string());
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    params.not_before = time::OffsetDateTime::now_utc() - time::Duration::minutes(5);
    params.not_after = params.not_before + time::Duration::days(90);
    params.serial_number = Some(Uuid::new_v4().as_bytes().to_vec().into());
    request.params = params;
    let certificate = request.signed_by(&issuer)?;
    Ok((
        asp_protocol::Enrollment {
            pool_id,
            certificate: certificate.pem(),
            agent_ca_pem,
        },
        digest(certificate.der().as_ref()),
    ))
}

// Only bytes pulled from a successful package body count as progress. HTTP/2
// pings, request traffic and other responses must not refresh this deadline.
#[derive(Clone)]
pub(crate) struct PackageProgress(Arc<Mutex<Instant>>);

impl PackageProgress {
    pub(crate) fn body(
        reader: impl tokio::io::AsyncRead + Send + 'static,
        progress: Option<Self>,
    ) -> Body {
        let reader = tokio_util::io::InspectReader::new(reader, move |bytes| {
            if !bytes.is_empty()
                && let Some(progress) = &progress
            {
                *progress.0.lock().unwrap() = Instant::now();
            }
        });
        Body::from_stream(tokio_util::io::ReaderStream::new(reader))
    }

    async fn expired(&self, idle: Duration, limit: Instant) {
        loop {
            let deadline = (*self.0.lock().unwrap() + idle).min(limit);
            if deadline <= Instant::now() {
                return;
            }
            tokio::time::sleep_until(deadline).await;
        }
    }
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
        const PACKAGE_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(6 * 60 * 60);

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
                let certificate = stream
                    .get_ref()
                    .1
                    .peer_certificates()
                    .and_then(|chain| chain.first());
                let fingerprint = certificate.map(|cert| digest(cert.as_ref()));
                let spki = certificate.and_then(|cert| peer_spki(cert.as_ref()));
                let _unauth_permit = if fingerprint.is_none() {
                    let Ok(permit) = unauthenticated_permits.try_acquire_owned() else {
                        return;
                    };
                    Some(permit)
                } else {
                    None
                };
                let unauthenticated = fingerprint.is_none();
                let started = Instant::now();
                let deadline = started + UNAUTHENTICATED_LIFETIME;
                let progress =
                    unauthenticated.then(|| PackageProgress(Arc::new(Mutex::new(started))));
                let request_progress = progress.clone();
                let service = hyper_util::service::TowerToHyperService::new(tower::service_fn(
                    move |mut request: Request<hyper::body::Incoming>| {
                        let app = app.clone();
                        request
                            .extensions_mut()
                            .insert(PeerCertificate(fingerprint.clone()));
                        if let Some(spki) = spki {
                            request.extensions_mut().insert(spki);
                        }
                        if request.method() == Method::GET
                            && let Some(progress) = &request_progress
                        {
                            request.extensions_mut().insert(progress.clone());
                        }
                        let multiplexed = unauthenticated && request.version() == Version::HTTP_2;
                        async move {
                            let response = app.oneshot(request.map(Body::new));
                            // An active download must not extend another HTTP/2 handler.
                            if multiplexed {
                                tokio::time::timeout_at(deadline, response)
                                    .await
                                    .unwrap_or_else(|_| {
                                        Ok(StatusCode::REQUEST_TIMEOUT.into_response())
                                    })
                            } else {
                                response.await
                            }
                        }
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
                if let Some(progress) = progress {
                    tokio::pin!(connection);
                    if tokio::time::timeout_at(deadline, &mut connection)
                        .await
                        .is_err()
                    {
                        // Drain existing package bodies only. Do not accept more HTTP/2 streams.
                        connection.as_mut().graceful_shutdown();
                        let limit = started + PACKAGE_DOWNLOAD_TIMEOUT;
                        tokio::select! {
                            biased;
                            () = progress.expired(UNAUTHENTICATED_LIFETIME, limit) => {}
                            _ = connection => {}
                        }
                    }
                } else {
                    let _ = connection.await;
                }
            });
        }
        connections.shutdown().await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Extension, routing::get};
    use tokio::io::{AsyncWriteExt, DuplexStream};

    #[test]
    fn enrollment_returns_only_the_matching_public_issuer_during_rotation() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ca = dir.path().join("ca.pem");
        let ca_key = dir.path().join("key.pem");
        let make_ca = || -> Result<_> {
            let key = KeyPair::generate()?;
            let mut params = CertificateParams::default();
            params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
            Ok((params.self_signed(&key)?.pem(), key.serialize_pem()))
        };
        let (old, _) = make_ca()?;
        let (new, key) = make_ca()?;
        fs::write(&ca, format!("{old}{new}{key}"))?;
        fs::write(&ca_key, key)?;
        let agent = KeyPair::generate_for(&rcgen::PKCS_ED25519)?;
        let csr = CertificateParams::default()
            .serialize_request(&agent)?
            .pem()?;
        let pool = Uuid::new_v4();
        let (issued, fingerprint) = new_client_certificate(&ca, &ca_key, &csr, pool)?;
        assert_eq!(issued.agent_ca_pem, new);
        assert_eq!(issued.pool_id, pool);
        let der = CertificateDer::from_pem_slice(issued.certificate.as_bytes())?;
        assert_eq!(digest(&der), fingerprint);
        let mut roots = rustls::RootCertStore::empty();
        roots.add(CertificateDer::from_pem_slice(
            issued.agent_ca_pem.as_bytes(),
        )?)?;
        rustls::server::WebPkiClientVerifier::builder_with_provider(
            Arc::new(roots),
            Arc::new(rustls::crypto::ring::default_provider()),
        )
        .build()?
        .verify_client_cert(&der, &[], rustls::pki_types::UnixTime::now())?;
        fs::write(&ca, old)?;
        assert!(new_client_certificate(&ca, &ca_key, &csr, pool).is_err());
        Ok(())
    }

    #[test]
    fn peer_identity_tracks_the_public_key_across_certificate_renewal() -> Result<()> {
        let key = KeyPair::generate()?;
        let mut params = CertificateParams::default();
        params.serial_number = Some(vec![1].into());
        let first = params.self_signed(&key)?;
        params.serial_number = Some(vec![2].into());
        let renewed = params.self_signed(&key)?;
        let unrelated = params.self_signed(&KeyPair::generate()?)?;
        assert_ne!(digest(first.der()), digest(renewed.der()));
        let identity = |certificate: &CertificateDer<'_>| peer_spki(certificate).map(|peer| peer.0);
        assert!(identity(first.der()).is_some());
        assert_eq!(identity(first.der()), identity(renewed.der()));
        assert_ne!(identity(first.der()), identity(unrelated.der()));
        assert!(peer_spki(b"invalid certificate").is_none());
        Ok(())
    }

    // Advance server deadlines without making loopback I/O race Tokio's
    // automatic clock advancement while the test is waiting for a packet.
    async fn advance_minutes(minutes: u64) {
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(minutes * 60)).await;
        tokio::time::resume();
    }

    async fn transfer(writer: &mut DuplexStream, response: &mut reqwest::Response) -> Result<()> {
        writer.write_all(b"abc").await?;
        assert_eq!(response.chunk().await?.unwrap().as_ref(), b"abc");
        Ok(())
    }

    async fn assert_disconnected(response: &mut reqwest::Response) -> Result<()> {
        let result = tokio::time::timeout(Duration::from_secs(2), response.chunk()).await?;
        assert!(
            result.is_err(),
            "expected a truncated HTTP body, got {result:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn only_active_package_downloads_outlive_the_connection_deadline() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()])?;
        let pem = dir.path().join("cert.pem");
        let key = dir.path().join("key.pem");
        fs::write(&pem, cert.cert.pem())?;
        fs::write(&key, cert.signing_key.serialize_pem())?;
        let listener = Listener::bind("127.0.0.1:0".parse()?, &pem, &key, &pem).await?;
        let url = format!("https://{}", listener.local_addr()?);
        let client = reqwest::Client::builder()
            .use_rustls_tls()
            .no_proxy()
            .add_root_certificate(reqwest::Certificate::from_der(cert.cert.der())?)
            .build()?;

        let (send, mut writers) = tokio::sync::mpsc::channel(3);
        let route = get(
            move |Extension(progress): Extension<PackageProgress>, uri: axum::http::Uri| async move {
                let (writer, reader) = tokio::io::duplex(64);
                send.send(writer).await.unwrap();
                if uri.path().starts_with("/packages/") {
                    PackageProgress::body(reader, Some(progress))
                } else {
                    Body::from_stream(tokio_util::io::ReaderStream::new(reader))
                }
            },
        );
        let app = Router::new()
            .route("/packages/{name}", route.clone())
            .route("/other", route);
        let cancel = CancellationToken::new();
        let server = tokio::spawn(listener.serve(app, cancel.clone()));
        let mut open = async |path: &str| -> Result<_> {
            let response = client
                .get(format!("{url}/{path}"))
                .send()
                .await?
                .error_for_status()?;
            let writer = tokio::time::timeout(Duration::from_secs(2), writers.recv())
                .await?
                .unwrap();
            Ok((response, writer))
        };
        let (mut other, mut ordinary) = open("other").await?;
        let (mut stalled, mut idle) = open("packages/idle.actr").await?;
        let (mut active, mut download) = open("packages/large.actr").await?;

        for minute in (10..360).step_by(10) {
            advance_minutes(10).await;
            transfer(&mut download, &mut active).await?;
            match minute {
                10 => {
                    transfer(&mut ordinary, &mut other).await?;
                    transfer(&mut idle, &mut stalled).await?;
                }
                20 => assert_disconnected(&mut other).await?,
                30 => {
                    assert_disconnected(&mut stalled).await?;
                    // The extended transfer must still occupy one of the 64 anonymous slots.
                    let mut held = Vec::new();
                    for _ in 0..63 {
                        held.push(open("other").await?);
                    }
                    assert!(client.get(format!("{url}/other")).send().await.is_err());
                }
                _ => {}
            }
        }
        advance_minutes(10).await;
        assert_disconnected(&mut active).await?;
        cancel.cancel();
        server.await??;
        Ok(())
    }
}
