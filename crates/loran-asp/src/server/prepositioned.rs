use super::*;
use crate::protocol::prepositioned::{Inspection, Metadata, PoolPackage, Report, package_url};
use crate::store::prepositioned::Registered;
use axum::extract::DefaultBodyLimit;

pub(super) fn routes() -> Router<Shared> {
    Router::new()
        .route("/v1/agent/{id}/pool-packages", get(pending).post(report))
        .layer(DefaultBodyLimit::max(
            crate::protocol::prepositioned::MAX_METADATA + 1024,
        ))
}

async fn pending(
    State(state): State<Shared>,
    RoutePath(pool): RoutePath<Uuid>,
    Extension(peer): Extension<PeerCertificate>,
) -> Api<Json<Option<Inspection>>> {
    let peer = peer.0.ok_or_else(|| {
        ApiError(
            StatusCode::UNAUTHORIZED,
            "client certificate required".into(),
        )
    })?;
    store_blocking(move || state.store.pending_probe(pool, &peer))
        .await
        .map(Json)
}

async fn report(
    State(state): State<Shared>,
    RoutePath(pool): RoutePath<Uuid>,
    Extension(peer): Extension<PeerCertificate>,
    Json(result): Json<Report>,
) -> Api<StatusCode> {
    let peer = peer.0.ok_or_else(|| {
        ApiError(
            StatusCode::UNAUTHORIZED,
            "client certificate required".into(),
        )
    })?;
    store_blocking(move || state.store.report_probe(pool, &peer, result)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The admin API only signs profiles derived from verified metadata, never a
/// document or a digest supplied by the browser.
pub struct CheckedPackage {
    id: Uuid,
    pool: Uuid,
    inspection: Inspection,
    metadata: Metadata,
    artifact: crate::protocol::Artifact,
}
impl CheckedPackage {
    pub fn publisher(&self) -> &str {
        &self.inspection.publisher
    }
    pub fn artifact(&self) -> &crate::protocol::Artifact {
        &self.artifact
    }
    pub fn size(&self) -> u64 {
        self.metadata.size
    }
    pub fn profile(&self) -> Result<Value> {
        let (m, p) = self.metadata.parse()?;
        Ok(crate::package_profile::from_manifest(
            &m,
            p.as_ref(),
            &hex::encode(self.metadata.manifest_digest()),
            &self.metadata.sha256,
        ))
    }
}

impl Server {
    pub async fn registered_artifact(
        &self,
        href: String,
        digest: String,
    ) -> Result<crate::protocol::Artifact> {
        let app = self.state.clone();
        tokio::task::spawn_blocking(move || {
            app.store
                .pool_packages()?
                .into_iter()
                .find(|r| r.href == href && r.artifact.sha256 == digest)
                .map(|r| r.artifact)
                .context("missing registered package")
        })
        .await?
    }

    pub async fn inspect_package(
        &self,
        pool: Uuid,
        filename: String,
        key: [u8; 32],
    ) -> Result<Uuid> {
        let id = Uuid::new_v4();
        let app = self.state.clone();
        tokio::task::spawn_blocking(move || {
            app.store.begin_probe(
                pool,
                &Inspection {
                    id,
                    filename,
                    publisher: app.domain.clone(),
                    key,
                },
            )?;
            Ok(id)
        })
        .await?
    }

    pub async fn checked_package(&self, id: Uuid) -> Result<Option<CheckedPackage>> {
        let app = self.state.clone();
        tokio::task::spawn_blocking(move || {
            let (pool, inspection, report) = app.store.candidate(id)?;
            ensure!(inspection.publisher == app.domain, "provider changed");
            let Some(report) = report else {
                return Ok(None);
            };
            ensure!(!report.missing, "file not found on target VM");
            let metadata = report
                .metadata
                .context("file not readable or package verification failed")?;
            let artifact = metadata.verify(&inspection)?;
            Ok(Some(CheckedPackage {
                id,
                pool,
                inspection,
                metadata,
                artifact,
            }))
        })
        .await?
    }

    pub async fn register_package(
        &self,
        checked: CheckedPackage,
        origin: String,
        profile: Value,
    ) -> Result<()> {
        let app = self.state.clone();
        tokio::task::spawn_blocking(move || {
            let CheckedPackage {
                id,
                pool,
                inspection,
                metadata,
                artifact,
            } = checked;
            crate::package_profile::verify(
                &profile,
                &metadata.sha256,
                &artifact.actor_type,
                actr_pack::oci::CONTAINER_PROFILE,
                &artifact.key_id,
                &ed25519_dalek::VerifyingKey::from_bytes(&inspection.key)?,
            )?;
            let item = PoolPackage {
                standard_gpu: metadata.standard_gpu.clone(),
                size: metadata.size,
                pool_id: pool,
                href: package_url(&origin, &metadata.sha256)?,
                artifact,
                profile,
            };
            app.store.register_checked(
                id,
                Registered {
                    item,
                    filename: inspection.filename,
                    metadata,
                },
            )
        })
        .await?
    }
}
