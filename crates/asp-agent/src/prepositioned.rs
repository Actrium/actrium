//! VM-only, administrator-staged archives. Never follow a path from an App Profile.
use super::*;
use actr_pack::oci::{CONTAINER_PROFILE, OciArchive, writer::open_resource};
use asp_protocol::{
    artifact::verify_artifact,
    prepositioned::{
        Inspection, MAX_METADATA, Metadata, Report as InspectionReport, check_filename,
    },
};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{cell::RefCell, io::Read};

pub(super) const ROOT: &str = "/data/actr/packages";

fn inspection_archive(root: &Path, name: &str) -> Result<(OciArchive, u64)> {
    #[cfg(target_os = "linux")]
    if let Some(dir) = actr_pack::oci::verity::directory() {
        return Ok(actr_pack::oci::verity::open_cached(
            &dir,
            name,
            Default::default(),
        )?);
    }
    let file = open_resource(root, name)?;
    let size = file.metadata()?.len();
    ensure!(size <= actr_pack::MAX_ARCHIVE_BYTES, "oversized archive");
    Ok((OciArchive::snapshot(file, Default::default())?, size))
}

pub(super) fn inspect(root: &Path, request: &Inspection) -> Result<Metadata> {
    check_filename(&request.filename)?;
    let (archive, size) = inspection_archive(root, &request.filename)?;
    let header = archive.metadata();
    let manifest = String::from_utf8(header.manifest_raw.clone())?;
    let signature = STANDARD.encode(&header.signature_raw);
    let key = ed25519_dalek::VerifyingKey::from_bytes(&request.key)?;
    let verified = archive.verify(&key, None)?;
    // Retain only the signed inputs requested by the privacy validator.
    let files = RefCell::new(BTreeMap::new());
    verified.manifest().read_privacy_contract_with(|path| {
        let bytes = verified.read_metadata(path)?;
        let mut files = files.borrow_mut();
        files.insert(path.to_owned(), STANDARD.encode(&bytes));
        if files.values().map(String::len).sum::<usize>() > MAX_METADATA {
            return Err(actr_pack::PackError::InvalidPackage(
                "too much contract metadata".into(),
            ));
        }
        Ok(bytes)
    })?;
    let standard_gpu = if verified
        .manifest()
        .host
        .required_capabilities
        .iter()
        .any(|c| c == actr_pack::oci::GPU_CUDA)
    {
        let (model, memory_mib) = actr_config::standard_cuda::inventory()?;
        Some(asp_protocol::prepositioned::StandardGpu { model, memory_mib })
    } else {
        None
    };
    let metadata = Metadata {
        standard_gpu,
        sha256: hex::encode(verified.archive_digest()),
        size,
        manifest,
        signature,
        contracts: files.into_inner(),
    };
    metadata.verify(request)?;
    ensure!(
        serde_json::to_vec(&metadata)?.len() < MAX_METADATA,
        "oversized local metadata"
    );
    Ok(metadata)
}

pub(super) async fn probe(client: Client, endpoint: Url, template: Option<PathBuf>) -> Result<()> {
    let Some(request) = client
        .get(endpoint.clone())
        .send()
        .await?
        .error_for_status()?
        .json::<Option<Inspection>>()
        .await?
    else {
        return Ok(());
    };
    let id = request.id;
    let result = tokio::task::spawn_blocking(move || {
        let meta = inspect(Path::new(ROOT), &request)?;
        if meta.standard_gpu.is_some() {
            let (_, config) = oci_configuration(
                template.as_deref().context("missing OCI grant")?,
                &meta.sha256,
                actr_pack::MAX_ARCHIVE_BYTES,
            )?;
            ensure!(
                config
                    .allowed_capabilities
                    .iter()
                    .any(|c| c == actr_pack::oci::GPU_CUDA)
                    && config.max_package_bytes >= meta.size,
                "GPU not granted or package too large"
            );
        }
        Ok::<_, anyhow::Error>(meta)
    })
    .await?;
    let missing = result
        .as_ref()
        .err()
        .and_then(|e| e.downcast_ref::<std::io::Error>())
        .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    if let Err(error) = &result {
        tracing::warn!(%id,%error,"Local package inspection failed");
    }
    client
        .post(endpoint)
        .json(&InspectionReport {
            id,
            metadata: result.ok(),
            missing,
        })
        .send()
        .await?
        .error_for_status()?;
    Ok(())
}

// Mutable packages need a private snapshot. Only a kernel-sealed package
// from the protected directory can be shared across workload restarts.
pub(super) fn stage(
    root: &Path,
    state: &Path,
    filename: &str,
    deployment: &Deployment,
    limit: u64,
) -> Result<(PathBuf, Option<asp_protocol::artifact::NetworkGrants>)> {
    check_filename(filename)?;
    let artifact = &deployment.package.service;
    validate_digest(&artifact.sha256)?;
    ensure!(
        deployment.package.profile == CONTAINER_PROFILE,
        "expected a local OCI package"
    );
    #[cfg(target_os = "linux")]
    if let Some(dir) = actr_pack::oci::verity::directory() {
        let limits = actr_pack::oci::OciLimits {
            archive_bytes: limit,
            ..Default::default()
        };
        let (archive, _) = actr_pack::oci::verity::open_cached(&dir, filename, limits)?;
        let verified = asp_protocol::artifact::verify_oci_artifact(archive, artifact)?;
        // Resolve grants from the verified snapshot, not a freshly opened path.
        let grants = asp_protocol::artifact::grants_from_manifest(
            verified.manifest(),
            verified.privacy_contract()?.as_ref(),
            &deployment.workload_config,
            &artifact.sha256,
        )?;
        return Ok((dir.join(filename), Some(grants)));
    }
    let source = open_resource(root, filename).context("local package missing or unsafe")?;
    let size = source.metadata()?.len();
    ensure!(
        size > 0 && size <= limit.min(actr_pack::MAX_ARCHIVE_BYTES),
        "local package exceeds size limit"
    );
    let mut copy = tempfile::NamedTempFile::new_in(state)?;
    ensure!(
        std::io::copy(&mut source.take(size + 1), copy.as_file_mut())? == size,
        "local package size changed"
    );
    verify_artifact(copy.path(), artifact, Some(CONTAINER_PROFILE))?;
    let path = state.join(format!("local-{}.actr", artifact.sha256));
    copy.persist(&path)?;
    Ok((path, None))
}
