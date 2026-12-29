use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use actr_config::{ConfigParser, LockFile, ManifestConfig};
use actr_pack::archive::Snapshot;
use actr_pack::{
    ACTR_PACKAGE_FORMAT_V2, ActrDependency, ActrDescriptor, ActrPackOptions, ActrPackageManifest,
    ActriumExtension, BROWSER_PROFILE_V1, COMPONENT_PROFILE_V1, HostRequirements,
    PackageExtensions, PackageFileEntry, SignatureDescriptor, WasmWorkloadDescriptor,
    WorkloadDescriptor,
};
use anyhow::{Context, Result};
use base64::Engine;
use ed25519_dalek::SigningKey;
use sha2::{Digest, Sha256};

pub struct PackageBuildInput {
    pub binary_path: PathBuf,
    pub config_path: PathBuf,
    pub key_path: PathBuf,
    pub output_path: PathBuf,
    pub target: String,
    pub resources: Vec<(String, PathBuf)>,
}

pub struct PackageBuildSummary {
    pub actr_type: String,
    pub target: String,
    pub binary_path: PathBuf,
    pub output_path: PathBuf,
    pub binary_hash: String,
    pub package_size: usize,
    pub public_key: String,
}

#[derive(Debug)]
struct ValidatedLock {
    parsed: LockFile,
    bytes: Vec<u8>,
}

fn workload_for_target(target: &str) -> Result<(&str, &str, &str)> {
    match target {
        "wasm32-wasip2" => Ok((COMPONENT_PROFILE_V1, "bin/actr.wasm", "application/wasm")),
        "wasm32-unknown-unknown" => Ok((BROWSER_PROFILE_V1, "bin/actr.wasm", "application/wasm")),
        other if other.starts_with("wasm") => {
            anyhow::bail!(
                "unsupported target {other}; build a Component with wasm32-wasip2 or a browser module with wasm32-unknown-unknown"
            )
        }
        _ => Ok(("actr.native/1", "bin/actr", "application/octet-stream")),
    }
}

fn read_validated_lock(lock_path: &Path) -> Result<Option<ValidatedLock>> {
    if !lock_path.exists() {
        return Ok(None);
    }

    let bytes = std::fs::read(lock_path)
        .with_context(|| format!("Failed to read {}", lock_path.display()))?;
    let raw = std::str::from_utf8(&bytes)
        .with_context(|| format!("{} is not valid UTF-8", lock_path.display()))?;
    let parsed: LockFile = raw
        .parse()
        .with_context(|| format!("Failed to parse {}", lock_path.display()))?;
    parsed.validate_aliases().with_context(|| {
        format!(
            "Invalid {}; run `actr deps install` before packaging",
            lock_path.display()
        )
    })?;
    Ok(Some(ValidatedLock { parsed, bytes }))
}

fn validate_packaged_dependencies(
    config: &ManifestConfig,
    lock: Option<&ValidatedLock>,
) -> Result<()> {
    if !config.dependencies.is_empty() && lock.is_none() {
        anyhow::bail!(
            "manifest declares remote dependencies but manifest.lock.toml is missing; run `actr deps install` before packaging"
        );
    }

    let Some(lock) = lock else {
        return Ok(());
    };
    if lock.parsed.dependencies.len() != config.dependencies.len() {
        anyhow::bail!(
            "manifest.lock.toml dependency set does not match manifest.toml; run `actr deps install` before packaging"
        );
    }
    for dependency in &config.dependencies {
        let locked = lock
            .parsed
            .get_dependency_by_alias(&dependency.alias)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "manifest dependency '{}' is missing from manifest.lock.toml; run `actr deps install` before packaging",
                    dependency.alias
                )
            })?;
        if let Some(expected_type) = &dependency.actr_type {
            let expected = expected_type.to_string_repr();
            if locked.actr_type != expected {
                anyhow::bail!(
                    "manifest dependency '{}' has ActrType {}, but manifest.lock.toml contains {}; run `actr deps install` before packaging",
                    dependency.alias,
                    expected,
                    locked.actr_type
                );
            }
        }
        if let Some(expected_service) = &dependency.service {
            if locked.name != expected_service.name
                || locked.fingerprint != expected_service.fingerprint
            {
                anyhow::bail!(
                    "manifest dependency '{}' service reference does not match manifest.lock.toml; run `actr deps install` before packaging",
                    dependency.alias
                );
            }
        }
    }
    Ok(())
}

pub fn resolve_key_path(custom: Option<&Path>, config_keychain: Option<&str>) -> Result<PathBuf> {
    if let Some(path) = custom {
        return Ok(path.to_path_buf());
    }

    if let Some(path) = config_keychain {
        if let Some(stripped) = path.strip_prefix("~/") {
            let home = dirs::home_dir()
                .ok_or_else(|| anyhow::anyhow!("Unable to determine home directory"))?;
            return Ok(home.join(stripped));
        }
        return Ok(PathBuf::from(path));
    }

    anyhow::bail!(
        "No signing key configured.\nSpecify --key, or set publisher.keychain in your CLI config."
    )
}

/// Load an publisher signing key from a keychain JSON file, returning the key
/// alongside the optional `publisher` binding recorded in the keychain.
///
/// A keychain that carries a `publisher` field is bound to that
/// publisher; callers must verify it matches the package publisher
/// before signing (see [`ensure_publisher_matches`]). Keychains without the
/// field remain unbound for backward compatibility.
pub fn load_signing_key_with_publisher(key_path: &Path) -> Result<(SigningKey, Option<String>)> {
    if !key_path.exists() {
        anyhow::bail!(
            "Key file not found: {}\nRun `actr pkg keygen` to generate a key first.",
            key_path.display()
        );
    }

    let content = std::fs::read_to_string(key_path)?;
    let json: serde_json::Value = serde_json::from_str(&content)?;
    let publisher = json
        .get("publisher")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let private_b64 = json["private_key"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("Key file missing private_key field"))?;
    let private_bytes = base64::engine::general_purpose::STANDARD.decode(private_b64)?;
    let key_arr: [u8; 32] = private_bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("private_key must be exactly 32 bytes"))?;
    Ok((SigningKey::from_bytes(&key_arr), publisher))
}

/// Enforce that a keychain's bound publisher matches the package
/// publisher. No-op when the keychain carries no `publisher` field
/// (backward-compatible: legacy keychains remain usable and only log a warning
/// advising that binding the keychain is recommended).
pub fn ensure_publisher_matches(
    keychain_publisher: Option<&str>,
    package_publisher: &str,
) -> Result<()> {
    match keychain_publisher {
        Some(kc_publisher) if kc_publisher == package_publisher => Ok(()),
        Some(kc_publisher) => anyhow::bail!(
            "Publisher mismatch: keychain is bound to '{}' but the package publisher is '{}'. \
             Rebind the keychain with `actr pkg keygen --publisher {} --force` or use a matching keychain.",
            kc_publisher,
            package_publisher,
            package_publisher,
        ),
        None => {
            tracing::warn!(
                "Keychain has no 'publisher' binding; the package publisher '{}' is not \
                 verified against the signing key. Run `actr pkg keygen --publisher {}` to \
                 bind the keychain and prevent cross-publisher signing.",
                package_publisher,
                package_publisher,
            );
            Ok(())
        }
    }
}

pub fn load_verifying_key(path: &Path) -> Result<ed25519_dalek::VerifyingKey> {
    let content = std::fs::read_to_string(path)?;
    let json: serde_json::Value = serde_json::from_str(&content)?;
    let public_b64 = json["public_key"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("Key file missing public_key field"))?;
    let public_bytes = base64::engine::general_purpose::STANDARD.decode(public_b64)?;
    let key_arr: [u8; 32] = public_bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("public_key must be exactly 32 bytes"))?;
    ed25519_dalek::VerifyingKey::from_bytes(&key_arr)
        .map_err(|e| anyhow::anyhow!("Invalid public key: {e}"))
}

pub fn load_verifying_key_from_dev_key(path: &Path) -> Result<ed25519_dalek::VerifyingKey> {
    if !path.exists() {
        anyhow::bail!(
            "No key file found at {}. Specify --pubkey or run `actr pkg keygen` first.",
            path.display()
        );
    }

    load_verifying_key(path)
}

pub fn default_dist_output_path(config_path: &Path, target: &str) -> Result<PathBuf> {
    let file_name = default_package_file_name(config_path, target)?;
    let manifest_dir = config_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    Ok(manifest_dir.join("dist").join(file_name))
}

fn default_package_file_name(config_path: &Path, target: &str) -> Result<String> {
    let config = ConfigParser::from_manifest_file(config_path).with_context(|| {
        format!(
            "Failed to parse manifest for default output path: {}",
            config_path.display()
        )
    })?;
    let file_name = format!(
        "{}-{}-{}-{}.actr",
        config.package.actr_type.publisher,
        config.package.actr_type.name,
        config.package.actr_type.version,
        target
    );
    // Defense-in-depth: `parse_package` now validates the identity (including
    // `version`), but require the generated filename to be exactly one normal
    // path component so it can never escape `dist/` regardless of how it was
    // produced (CWE-22 / CWE-73).
    let mut components = Path::new(&file_name).components();
    match (components.next(), components.next()) {
        (Some(std::path::Component::Normal(_)), None) => Ok(file_name),
        _ => anyhow::bail!(
            "generated package filename `{}` is not a single path component",
            file_name
        ),
    }
}

pub(super) fn project_privacy_contract_path(manifest: &Path) -> PathBuf {
    manifest
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(actr_pack::egress::PRIVACY_CONTRACT_PATH)
}

pub(crate) fn prepare_package(input: &PackageBuildInput) -> Result<ActrPackOptions<Snapshot>> {
    let (signing_key, keychain_publisher) = load_signing_key_with_publisher(&input.key_path)?;
    let config = ConfigParser::from_manifest_file(&input.config_path).with_context(|| {
        format!(
            "Failed to parse manifest configuration from {}",
            input.config_path.display()
        )
    })?;
    let actr = &config.package.actr_type;
    ensure_publisher_matches(keychain_publisher.as_deref(), &actr.publisher)?;
    let lock = read_validated_lock(&config.config_dir.join("manifest.lock.toml"))?;
    validate_packaged_dependencies(&config, lock.as_ref())?;

    let (profile, entry, media_type) = workload_for_target(&input.target)?;
    anyhow::ensure!(
        config.wasm_fuel_per_invocation.is_none() || profile == COMPONENT_PROFILE_V1,
        "[workload.wasm] requires an actr.component/1 target (wasm32-wasip2)"
    );
    let workload_config = toml::Value::Table(config.workload_config)
        .try_into()
        .context("Invalid [workload.config]")?;
    let workload_http: BTreeMap<String, actr_pack::deployment::HttpBinding> =
        toml::Value::Table(config.workload_http)
            .try_into()
            .context("Invalid [workload.http]")?;
    let mut files = Vec::new();
    let mut payloads = BTreeMap::new();
    let mut add_file = |path: &str, role: &str, media_type: &str, bytes: Snapshot| -> Result<()> {
        anyhow::ensure!(
            !payloads.contains_key(path),
            "duplicate package payload {path}"
        );
        files.push(PackageFileEntry {
            path: path.to_owned(),
            role: role.to_owned(),
            media_type: media_type.to_owned(),
            size: bytes.len() as u64,
            sha256: hex::encode(Sha256::digest(&bytes)),
        });
        payloads.insert(path.to_owned(), bytes);
        Ok(())
    };
    let binary = Snapshot::open(&input.binary_path)
        .with_context(|| format!("Failed to read binary: {}", input.binary_path.display()))?;
    add_file(entry, "workload", media_type, binary)?;
    for (path, local) in &input.resources {
        add_file(
            path,
            "resource",
            "application/javascript",
            Snapshot::open(local)
                .with_context(|| format!("Failed to read resource: {}", local.display()))?,
        )?;
    }
    for proto in &config.exports {
        let name = proto
            .file_name()
            .context("RPC export path has no file name")?;
        add_file(
            &format!("contracts/{name}"),
            "contract",
            "text/plain",
            Snapshot::Memory(proto.content.as_bytes().to_vec()),
        )?;
    }

    let required_capabilities = if workload_http.is_empty() {
        Vec::new()
    } else {
        let path = project_privacy_contract_path(&input.config_path);
        anyhow::ensure!(
            !super::pkg::same_output(&input.output_path, &path)?,
            "package output must differ from the Privacy Contract"
        );
        let contents = std::fs::read(&path)
            .with_context(|| format!("Failed to read Privacy Contract {}", path.display()))?;
        let capabilities =
            actr_pack::egress::privacy_contract_capabilities(&contents, &actr.to_string_repr())?;
        add_file(
            actr_pack::egress::PRIVACY_CONTRACT_PATH,
            "contract",
            "application/toml",
            Snapshot::Memory(contents),
        )?;
        capabilities
    };

    let mut dependencies = BTreeMap::new();
    if let Some(lock) = lock {
        for locked in &lock.parsed.dependencies {
            let target = actr_protocol::ActrType::from_string_repr(&locked.actr_type)
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
            dependencies.insert(
                locked.alias.clone(),
                ActrDependency {
                    actr: format!("{}/{}", target.publisher, target.name),
                    version: format!("={}", target.version),
                    contract: None,
                    required: true,
                },
            );
        }
        add_file(
            "manifest.lock.toml",
            "lock",
            "application/toml",
            Snapshot::Memory(lock.bytes),
        )?;
    }

    let mut rpc_contract = None;
    if profile == COMPONENT_PROFILE_V1 {
        let mut contracts = files
            .iter()
            .filter(|file| file.role == "contract" && file.path.ends_with(".proto"));
        if let Some(name) = config
            .binary
            .as_ref()
            .and_then(|binary| binary.rpc_contract.as_deref())
        {
            let path = format!("contracts/{name}");
            anyhow::ensure!(
                contracts.any(|file| file.path == path),
                "[binary].rpc_contract must match the filename of an exported Proto: {name}"
            );
            rpc_contract = Some(path);
        } else if contracts.nth(1).is_some() {
            anyhow::bail!(
                "multiple Component Proto exports; set [binary].rpc_contract to the filename of the exported Proto to publish"
            );
        }
    }

    let manifest = ActrPackageManifest {
        format: ACTR_PACKAGE_FORMAT_V2.into(),
        actr: ActrDescriptor {
            publisher: actr.publisher.clone(),
            name: actr.name.clone(),
            version: actr.version.clone(),
            display_name: config.display_name.clone(),
        },
        workload: WorkloadDescriptor {
            config: workload_config,
            http: workload_http,
            profile: profile.into(),
            entry: entry.into(),
            rpc_contract,
            wasm: config.wasm_fuel_per_invocation.map(|fuel_per_invocation| {
                WasmWorkloadDescriptor {
                    fuel_per_invocation,
                }
            }),
            keel: None,
            oci: None,
        },
        host: HostRequirements {
            profile: "actr.host/1".into(),
            api: "^1.0.0".into(),
            required_capabilities,
            optional_capabilities: Vec::new(),
        },
        workspace: None,
        dependencies,
        extensions: PackageExtensions {
            actrium: config
                .package
                .description
                .clone()
                .map(|description| ActriumExtension {
                    description: Some(description),
                    ..Default::default()
                }),
        },
        signature: SignatureDescriptor {
            algorithm: "ed25519".into(),
            key_id: actr_pack::compute_key_id(signing_key.verifying_key().as_bytes()),
        },
        files,
    };
    Ok(ActrPackOptions {
        manifest,
        payloads,
        signing_key,
    })
}

pub(crate) fn pack_verified_package(
    options: &ActrPackOptions<Snapshot>,
    file: &mut std::fs::File,
) -> Result<actr_pack::InspectedActrPackage> {
    actr_pack::actr_package::pack_to(options, &mut *file)?;
    let verified = actr_pack::verify_actr_package_file(
        file,
        &options.signing_key.verifying_key(),
        actr_pack::archive::addressable_limit(),
    )?;
    actr_pack::archive::validate_workload(file, &verified.manifest)?;
    Ok(verified)
}

pub fn build_package(input: PackageBuildInput) -> Result<PackageBuildSummary> {
    let package = prepare_package(&input)?;
    let binary_hash = package.manifest.workload_file()?.sha256.clone();
    let actr_type = package.manifest.actr_type();
    let public_key = base64::engine::general_purpose::STANDARD
        .encode(package.signing_key.verifying_key().as_bytes());
    let parent = input
        .output_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut staged = super::pkg::stage_package(&input.output_path)?;
    pack_verified_package(&package, staged.as_file_mut())?;
    let package_size = usize::try_from(staged.as_file().metadata()?.len())?;
    staged.persist(&input.output_path)?;

    Ok(PackageBuildSummary {
        actr_type,
        target: input.target,
        binary_path: input.binary_path,
        output_path: input.output_path,
        binary_hash,
        package_size,
        public_key,
    })
}

pub fn print_build_summary(summary: &PackageBuildSummary) {
    println!("Package built successfully");
    println!();
    println!("  type:        {}", summary.actr_type);
    println!("  target:      {}", summary.target);
    println!("  binary:      {}", summary.binary_path.display());
    println!("  binary_hash: {}...", &summary.binary_hash[..16]);
    println!("  output:      {}", summary.output_path.display());
    println!("  size:        {} bytes", summary.package_size);
    println!();
    println!("Public key (for verification):");
    println!("  {}", summary.public_key);
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD as B64;
    use ed25519_dalek::SigningKey;
    use std::fs;
    use tempfile::TempDir;

    fn write_manifest(dir: &TempDir, version: &str) -> PathBuf {
        let path = dir.path().join("manifest.toml");
        fs::write(
            &path,
            format!(
                "edition = 1\n\n[package]\nname = \"Echo\"\npublisher = \"acme\"\nversion = \"{version}\"\n"
            ),
        )
        .unwrap();
        path
    }

    fn write_keychain(path: &Path, publisher: Option<&str>) -> SigningKey {
        let signing_key = SigningKey::from_bytes(&rand::Rng::r#gen(&mut rand::rngs::OsRng));
        let json = match publisher {
            Some(publisher) => serde_json::json!({
                "private_key": B64.encode(signing_key.to_bytes()),
                "public_key": B64.encode(signing_key.verifying_key().to_bytes()),
                "publisher": publisher,
            }),
            None => serde_json::json!({
                "private_key": B64.encode(signing_key.to_bytes()),
                "public_key": B64.encode(signing_key.verifying_key().to_bytes()),
            }),
        };
        fs::write(path, json.to_string()).unwrap();
        signing_key
    }

    #[test]
    fn load_signing_key_with_publisher_reads_optional_binding() {
        let dir = TempDir::new().unwrap();
        let key_path = dir.path().join("k.json");

        // Bound keychain → publisher is returned.
        write_keychain(&key_path, Some("acme"));
        let (_, publisher) = load_signing_key_with_publisher(&key_path).unwrap();
        assert_eq!(publisher.as_deref(), Some("acme"));

        // Unbound keychain → None (backward compatible).
        write_keychain(&key_path, None);
        let (_, publisher) = load_signing_key_with_publisher(&key_path).unwrap();
        assert!(publisher.is_none());
    }

    #[test]
    fn ensure_publisher_matches_passes_when_equal_or_unbound() {
        // Bound + matching → ok.
        assert!(ensure_publisher_matches(Some("acme"), "acme").is_ok());
        // Unbound → ok (legacy keychain, warns only).
        assert!(ensure_publisher_matches(None, "acme").is_ok());
    }

    #[test]
    fn ensure_publisher_matches_rejects_cross_publisher() {
        let err = ensure_publisher_matches(Some("acme"), "other").unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("Publisher mismatch"), "got: {msg}");
        assert!(msg.contains("acme"), "got: {msg}");
        assert!(msg.contains("other"), "got: {msg}");
    }

    #[test]
    fn build_package_rejects_publisher_mismatch_before_packaging() {
        let dir = TempDir::new().unwrap();
        let manifest_path = write_manifest(&dir, "1.0.0");
        let key_path = dir.path().join("bound-other.json");
        // Keychain bound to "rival" but manifest says "acme".
        write_keychain(&key_path, Some("rival"));

        let err = match build_package(PackageBuildInput {
            binary_path: dir.path().join("nonexistent.wasm"),
            config_path: manifest_path,
            key_path,
            output_path: dir.path().join("dist/out.actr"),
            target: "wasm32-wasip1".to_string(),
            resources: vec![],
        }) {
            Ok(_) => panic!("expected a publisher mismatch error"),
            Err(e) => e,
        };
        let msg = format!("{err}");
        assert!(msg.contains("Publisher mismatch"), "got: {msg}");
        // Must fail before touching the (non-existent) binary.
        assert!(
            !dir.path().join("dist").exists(),
            "no packaging should occur"
        );
    }

    #[test]
    fn default_package_file_name_rejects_traversal_version() {
        let dir = TempDir::new().unwrap();
        // `../../../outside` would escape `dist/` if interpolated unchecked; it is
        // now rejected at manifest parsing before any filename is produced.
        let path = write_manifest(&dir, "../../../outside");
        let err = default_package_file_name(&path, "wasm32-wasip2").unwrap_err();
        let chain = format!("{:#}", err);
        assert!(
            chain.contains("version") || chain.contains("Invalid"),
            "expected a version-validation error, got: {chain}"
        );
    }

    #[test]
    fn default_package_file_name_is_single_normal_component() {
        let dir = TempDir::new().unwrap();
        let path = write_manifest(&dir, "1.0.0");
        let name = default_package_file_name(&path, "wasm32-wasip2").unwrap();
        assert_eq!(name, "acme-Echo-1.0.0-wasm32-wasip2.actr");
        // The generated filename is always exactly one normal path component.
        let mut components = Path::new(&name).components();
        assert!(matches!(
            components.next(),
            Some(std::path::Component::Normal(_))
        ));
        assert!(components.next().is_none());
    }

    #[test]
    fn package_binary_kind_distinguishes_native_components_and_browser_modules() {
        assert_eq!(
            workload_for_target("wasm32-wasip2").unwrap().0,
            COMPONENT_PROFILE_V1
        );
        assert_eq!(
            workload_for_target("wasm32-unknown-unknown").unwrap().0,
            BROWSER_PROFILE_V1
        );
    }

    #[test]
    fn project_wasm_fuel_is_written_into_the_signed_component_manifest() {
        let dir = TempDir::new().unwrap();
        let config_path = write_manifest(&dir, "1.0.0");
        let source = fs::read_to_string(&config_path).unwrap();
        fs::write(
            &config_path,
            format!("{source}\n[workload.wasm]\nfuel-per-invocation = 100_000_000\n"),
        )
        .unwrap();
        let binary_path = dir.path().join("actr.wasm");
        fs::write(&binary_path, b"component").unwrap();
        let key_path = dir.path().join("key.json");
        let signing_key = write_keychain(&key_path, Some("acme"));
        let mut input = PackageBuildInput {
            config_path,
            binary_path,
            key_path,
            output_path: dir.path().join("component.actr"),
            target: "wasm32-wasip2".into(),
            resources: vec![],
        };
        let options = prepare_package(&input).unwrap();
        let package = actr_pack::actr_package::pack_to(&options, std::io::Cursor::new(Vec::new()))
            .unwrap()
            .into_inner();
        let verified =
            actr_pack::verify_actr_package(&package, &signing_key.verifying_key()).unwrap();
        assert_eq!(
            verified
                .manifest
                .workload
                .wasm
                .unwrap()
                .fuel_per_invocation
                .get(),
            100_000_000
        );

        input.target = "aarch64-apple-darwin".into();
        let error = match prepare_package(&input) {
            Ok(_) => panic!("native package must reject WASM fuel"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("[workload.wasm] requires"), "{error}");

        let source = fs::read_to_string(&input.config_path).unwrap();
        fs::write(&input.config_path, source.replace("100_000_000", "0")).unwrap();
        input.target = "wasm32-wasip2".into();
        assert!(prepare_package(&input).is_err());
    }

    #[test]
    fn project_deployment_configuration_is_preserved_in_the_signed_package() {
        use actr_pack::deployment::ConfigType;
        use actr_pack::egress::{HTTP_CAPABILITY, HTTPS_CAPABILITY, PRIVACY_CONTRACT_PATH};

        let dir = TempDir::new().unwrap();
        let config_path = write_manifest(&dir, "1.0.0");
        let source = fs::read_to_string(&config_path).unwrap();
        fs::write(
            dir.path().join("base.toml"),
            format!(
                "{source}{}",
                r#"
[workload.config]
model_url = { type = "string", required = true }
model_key = { type = "string", required = true }

[workload.http.model]
url_param = "model_url"
credential_param = "model_key"
"#
            ),
        )
        .unwrap();
        let source = source.replace("edition = 1", "edition = 1\ninherit = \"base.toml\"");
        fs::write(
            &config_path,
            format!(
                "{source}{}",
                r#"
[workload.config]
search_url = { type = "string", required = true }
enable_search = { type = "boolean", required = true }

[workload.http.search]
url_param = "search_url"
"#
            ),
        )
        .unwrap();
        let privacy_path = dir.path().join(PRIVACY_CONTRACT_PATH);
        fs::create_dir_all(privacy_path.parent().unwrap()).unwrap();
        fs::write(
            &privacy_path,
            r#"
[privacy_contract]
schema_version = 2
release_id = "acme/Echo@1.0.0"

[[privacy_contract.actr_role]]
role = "service"
actr_type = "acme/Echo@1.0.0"

[[privacy_contract.terminal]]
alias = "model"
source = "service"
destination = "deployment"
scheme = "https"
method = "POST"
required = true
data_classes = ["model_input"]
bearer = true

[[privacy_contract.terminal]]
alias = "search"
source = "service"
destination = "deployment"
scheme = "http"
method = "POST"
required = true
data_classes = ["search_query"]
"#,
        )
        .unwrap();
        let binary_path = dir.path().join("actr.wasm");
        fs::write(&binary_path, b"component").unwrap();
        let key_path = dir.path().join("key.json");
        let signing_key = write_keychain(&key_path, Some("acme"));

        let options = prepare_package(&PackageBuildInput {
            config_path,
            binary_path,
            key_path,
            output_path: dir.path().join("component.actr"),
            target: "wasm32-wasip2".into(),
            resources: vec![],
        })
        .unwrap();
        let package = actr_pack::actr_package::pack_to(&options, std::io::Cursor::new(Vec::new()))
            .unwrap()
            .into_inner();
        let verified =
            actr_pack::verify_actr_package(&package, &signing_key.verifying_key()).unwrap();
        assert_eq!(verified.manifest.workload.config.len(), 4);
        assert!(verified.manifest.workload.config["model_key"].required);
        assert_eq!(
            verified.manifest.workload.config["enable_search"].kind,
            ConfigType::Boolean
        );
        assert_eq!(
            verified.manifest.workload.http["model"]
                .credential_param
                .as_deref(),
            Some("model_key")
        );
        assert_eq!(
            verified.manifest.workload.http["search"].url_param,
            "search_url"
        );
        assert_eq!(
            verified.manifest.host.required_capabilities,
            [HTTP_CAPABILITY, HTTPS_CAPABILITY]
        );
        assert_eq!(
            verified
                .manifest
                .read_declared_file(&package, PRIVACY_CONTRACT_PATH, 4096)
                .unwrap(),
            fs::read(&privacy_path).unwrap()
        );
    }

    #[test]
    fn prepare_component_records_the_selected_rpc_export() {
        let dir = TempDir::new().unwrap();
        let config_path = write_manifest(&dir, "1.0.0");
        let project = fs::read_to_string(&config_path).unwrap().replace(
            "edition = 1",
            "edition = 1\nexports = [\"echo.proto\", \"other.proto\"]",
        ) + "\n[binary]\npath = \"actr.wasm\"\nrpc_contract = \"echo.proto\"\n";
        fs::write(&config_path, project).unwrap();
        for proto in ["echo", "other"] {
            fs::write(
                dir.path().join(format!("{proto}.proto")),
                format!("syntax = \"proto3\"; package {proto};"),
            )
            .unwrap();
        }
        let binary_path = dir.path().join("actr.wasm");
        fs::write(&binary_path, []).unwrap();
        let key_path = dir.path().join("key.json");
        write_keychain(&key_path, Some("acme"));

        let package = prepare_package(&PackageBuildInput {
            config_path,
            binary_path,
            key_path,
            output_path: dir.path().join("component.actr"),
            target: "wasm32-wasip2".into(),
            resources: vec![],
        })
        .unwrap();
        assert_eq!(
            package.manifest.workload.rpc_contract.as_deref(),
            Some("contracts/echo.proto")
        );
        assert!(package.payloads.contains_key("contracts/other.proto"));
    }

    #[test]
    fn package_lock_validation_rejects_v1_and_accepts_empty_v2() {
        let dir = TempDir::new().unwrap();
        let lock_path = dir.path().join("manifest.lock.toml");
        fs::write(
            &lock_path,
            "[metadata]\nversion = 1\ngenerated_at = \"2026-01-01T00:00:00Z\"\n",
        )
        .unwrap();
        let error = read_validated_lock(&lock_path).unwrap_err().to_string();
        assert!(error.contains("actr deps install"), "{error}");

        fs::write(
            &lock_path,
            "[metadata]\nversion = 2\ngenerated_at = \"2026-01-01T00:00:00Z\"\n",
        )
        .unwrap();
        assert!(read_validated_lock(&lock_path).unwrap().is_some());
    }

    #[test]
    fn packaging_requires_lock_to_match_manifest_dependencies() {
        let dir = TempDir::new().unwrap();
        let manifest_path = dir.path().join("manifest.toml");
        fs::write(
            &manifest_path,
            r#"edition = 1

[package]
name = "EchoClient"
publisher = "acme"
version = "1.0.0"

[dependencies]
echo = { actr_type = "acme/EchoService@1.0.0", service = "EchoService:service_semantic:echo" }
"#,
        )
        .unwrap();
        let config = ConfigParser::from_manifest_file(&manifest_path).unwrap();
        let missing_error = validate_packaged_dependencies(&config, None)
            .unwrap_err()
            .to_string();
        assert!(
            missing_error.contains("actr deps install"),
            "{missing_error}"
        );

        let lock_path = dir.path().join("manifest.lock.toml");
        fs::write(
            &lock_path,
            r#"[metadata]
version = 2
generated_at = "2026-08-06T00:00:00Z"

[[dependency]]
name = "EchoService"
alias = "echo"
actr_type = "acme/EchoService@1.0.0"
fingerprint = "service_semantic:echo"
cached_at = "2026-08-06T00:00:00Z"

[[dependency.files]]
path = "echo/echo.proto"
fingerprint = "semantic:echo"
"#,
        )
        .unwrap();
        let lock = read_validated_lock(&lock_path).unwrap().unwrap();
        validate_packaged_dependencies(&config, Some(&lock)).unwrap();
    }
}
