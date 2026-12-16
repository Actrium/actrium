use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use asp_protocol::artifact::verify_artifact;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use clap::Parser;
use loran_asp::{
    catalog::Catalog,
    protocol::{Artifact, Package},
};
use serde::Deserialize;
use sha2::{Digest, Sha256};

#[derive(Parser)]
struct Args {
    #[arg(long)]
    manifest: PathBuf,
    #[arg(long)]
    output: PathBuf,
}

#[derive(Deserialize)]
struct Input {
    name: String,
    profile: String,
    service: PackageInput,
    front: PackageInput,
}

#[derive(Deserialize)]
struct PackageInput {
    path: PathBuf,
    public_key: String,
}

fn main() -> Result<()> {
    let args = Args::parse();
    ensure!(!args.output.exists(), "catalog output already exists");
    let parent = args
        .output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let staging = tempfile::tempdir_in(parent)?;
    let base = args
        .manifest
        .parent()
        .context("catalog manifest has no directory")?;
    let input: Vec<Input> = serde_json::from_slice(&fs::read(&args.manifest)?)?;
    let packages = input
        .into_iter()
        .map(|input| {
            let service = stage(base, staging.path(), input.service, Some(&input.profile))?;
            let front = stage(base, staging.path(), input.front, None)?;
            Ok(Package {
                name: input.name,
                profile: input.profile,
                service,
                front: Some(front),
                publisher_id: None,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    fs::write(
        staging.path().join("catalog.json"),
        serde_json::to_vec_pretty(&packages)?,
    )?;
    let catalog = Catalog::load(staging.path().into())?;
    for package in &packages {
        catalog.verify(package)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(staging.path(), fs::Permissions::from_mode(0o755))?;
    }
    fs::rename(staging.path(), &args.output)?;
    Ok(())
}

fn stage(
    base: &Path,
    destination: &Path,
    input: PackageInput,
    profile: Option<&str>,
) -> Result<Artifact> {
    let path = base.join(input.path);
    let metadata = actr_pack::oci::read_file_manifest(&path)?;
    let mut file = fs::File::open(&path)?;
    ensure!(
        file.metadata()?.len() <= actr_pack::MAX_ARCHIVE_BYTES,
        "package exceeds archive size limit"
    );
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    let signer: [u8; 32] = STANDARD
        .decode(&input.public_key)?
        .try_into()
        .map_err(|_| anyhow::anyhow!("invalid Publisher public key length"))?;
    let artifact = Artifact {
        sha256: hex::encode(hash.finalize()),
        actor_type: metadata.actr_type().to_string_repr(),
        key_id: actr_pack::compute_key_id(&signer),
        public_key: input.public_key,
    };
    let target = destination.join(format!("{}.actr", artifact.sha256));
    fs::copy(&path, &target)?;
    verify_artifact(&target, &artifact, profile)?;
    Ok(artifact)
}
