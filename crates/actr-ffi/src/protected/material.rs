//! Read the Viewer authorization from a private directory, never from a peer.
use actr_protocol::{
    ActrId, ActrType,
    app_profile::{AppProfile, AppStatus, MAX_APP_PROFILE_BYTES, MembershipMode},
    signed_json,
    verifier::{compute::execution::Deployment, decode_digest, hash_bytes, now_ms},
};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::{SigningKey, VerifyingKey};
use std::{
    ffi::CStr,
    fs::{File, Metadata},
    io::Read,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

/// Parsed from the exact archive passed to Hyper for signature verification.
/// The archive digest must also match the operator-approved Profile before
/// any of these declarations can authorize a protected session.
pub(super) struct Front {
    sha256: [u8; 32],
    kind: ActrType,
    manifest: actr_pack::ActrPackageManifest,
    lock: Option<actr_config::LockFile>,
}

impl Front {
    pub(super) fn read(archive: &[u8]) -> Result<Self> {
        let actr_pack::RuntimePackageManifest::V2(manifest) =
            actr_pack::read_runtime_manifest(archive)?;
        let kind = ActrType::from_string_repr(&manifest.actr_type())?;
        let lock = if manifest
            .files
            .iter()
            .any(|file| file.path == "manifest.lock.toml" || file.role == "lock")
        {
            actr_hyper::verified_package_lock(
                archive,
                &manifest,
                actr_pack::DEFAULT_MAX_VERIFIED_ENTRY_BYTES,
            )?
        } else {
            None
        };
        Ok(Self {
            sha256: hash_bytes(archive),
            kind,
            manifest: *manifest,
            lock,
        })
    }
}

// Deliberately no Debug or serialization for the peer signing key.
pub(super) struct Material {
    pub deployment: Deployment,
    pub signature: [u8; 64],
    pub signing_key: SigningKey,
    pub socket: PathBuf,
    front_sha256: [u8; 32],
    front_type: ActrType,
    service: ActrType,
    aliases: Vec<String>,
    directory: Metadata,
    endpoint: Metadata,
}

impl Material {
    // The Profile is covered by the signed deployment. Hyper separately
    // verifies the same Front archive before registering its actual actor.
    // Do not interpret a transitive or merely Profile-asserted edge as a
    // direct dependency of the verified Front package.
    pub(super) fn verify_front(&self, front: &Front) -> Result<()> {
        ensure!(
            front.sha256 == self.front_sha256 && front.kind == self.front_type,
            "protected Front changed"
        );
        let version = semver::Version::parse(&self.service.version)?;
        let program = format!("{}/{}", self.service.publisher, self.service.name);
        let service_type = self.service.to_string_repr();
        let archive = hex::encode(self.deployment.archive);
        ensure!(
            self.aliases.iter().any(|alias| {
                let Some(dep) = front.manifest.dependencies.get(alias) else {
                    return false;
                };
                dep.actr == program
                    && semver::VersionReq::parse(&dep.version)
                        .is_ok_and(|constraint| constraint.matches(&version))
                    && front.lock.as_ref().is_none_or(|lock| {
                        lock.get_dependency_by_alias(alias).is_some_and(|entry| {
                            entry.actr_type == service_type
                                && entry
                                    .package_sha256
                                    .as_ref()
                                    .is_none_or(|digest| digest == &archive)
                        })
                    })
            }),
            "Front does not directly authorize the selected Service"
        );
        Ok(())
    }

    // Repeat after connect, in addition to checking the connected peer's UID.
    pub(super) fn check_socket(&self) -> Result<()> {
        let dir = self
            .socket
            .parent()
            .context("missing authorization directory")?;
        let current = open_directory(dir)?.metadata()?;
        ensure!(
            same_node(&self.directory, &current)
                && same_node(&self.endpoint, &self.socket.symlink_metadata()?),
            "authorization endpoint replaced"
        );
        Ok(())
    }
}

fn same_node(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev()
        && a.ino() == b.ino()
        && a.mode() == b.mode()
        && a.uid() == b.uid()
        && a.nlink() == b.nlink()
        && a.len() == b.len()
        && a.ctime() == b.ctime()
        && a.ctime_nsec() == b.ctime_nsec()
        && a.mtime() == b.mtime()
        && a.mtime_nsec() == b.mtime_nsec()
}

fn open_directory(path: &Path) -> Result<File> {
    ensure!(
        path.is_absolute() && path.canonicalize()?.as_os_str() == path.as_os_str(),
        "expected an absolute, canonical authorization directory"
    );
    let dir = File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY)
        .open(path)?;
    let m = dir.metadata()?;
    // SAFETY: geteuid takes no arguments and has no preconditions.
    let uid = unsafe { libc::geteuid() };
    ensure!(
        m.is_dir() && m.uid() == uid && m.mode() & 0o7777 == 0o700,
        "untrusted authorization directory"
    );
    Ok(dir)
}

fn read(dir: &File, name: &CStr, max: usize) -> Result<Zeroizing<Vec<u8>>> {
    // SAFETY: the open directory pins the lookup. Each caller supplies a
    // single literal filename and the flags never create or truncate files.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC | libc::O_NOCTTY,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    // SAFETY: openat returned a fresh owned descriptor on success.
    let mut file = unsafe { File::from_raw_fd(fd) };
    let before = file.metadata()?;
    ensure!(
        before.is_file()
            && before.uid() == dir.metadata()?.uid()
            && before.nlink() == 1
            && matches!(before.mode() & 0o7777, 0o400 | 0o600)
            && (1..=max as u64).contains(&before.len()),
        "untrusted authorization input"
    );
    let mut bytes = Zeroizing::new(vec![0; before.len() as usize]);
    file.read_exact(&mut bytes)?;
    ensure!(
        same_node(&before, &file.metadata()?),
        "authorization input changed"
    );
    Ok(bytes)
}

fn selection(raw: &[u8], d: &Deployment) -> Result<([u8; 32], ActrType, ActrType, Vec<String>)> {
    // The browser verifies the Realm signature. The operator signs the hash
    // of those exact bytes, including extensions and the detached signature.
    ensure!(hash_bytes(raw) == d.profile, "unapproved Realm Profile");
    let profile: AppProfile = serde_json::from_value(signed_json::parse(raw)?)?;
    profile
        .validate_fields(&d.realm)
        .map_err(anyhow::Error::msg)?;
    let domain = actr_protocol::uri::parse_realm_name(&d.realm)?;
    ensure!(
        profile.sequence == d.profile_sequence
            && profile.app.status == AppStatus::Active
            && profile.policy.membership == MembershipMode::InviteOnly
            && profile.provider.id == domain.domain()
            && profile.signature.key_id == format!("realm-signing:{}", domain.domain())
            && STANDARD.decode(&profile.signature.value)?.len() == 64,
        "unexpected Realm Profile scope"
    );
    if let Some(verifier) = profile.verifier {
        ensure!(
            verifier.key().map_err(anyhow::Error::msg)?.to_bytes() == d.verifier,
            "unapproved Realm verifier"
        );
    }
    let packages = profile.selection.context("missing approved packages")?;
    let (_, front) = packages.selected().map_err(anyhow::Error::msg)?;
    let service = packages
        .packages
        .get(&d.package_ref)
        .context("missing approved Service package")?;
    let aliases: Vec<_> = front
        .dependencies
        .iter()
        .filter(|(_, reference)| *reference == &d.package_ref)
        .map(|(alias, _)| alias.clone())
        .collect();
    let digest = front
        .fixed_digest()
        .and_then(decode_digest)
        .context("missing fixed Front")?;
    ensure!(
        d.package_ref != packages.front_package
            && service.local_path.is_none()
            && front.local_path.is_none()
            && service.fixed_digest().and_then(decode_digest) == Some(d.archive)
            && digest != [0; 32]
            && digest != d.archive
            && !aliases.is_empty(),
        "unapproved Front or target Service"
    );
    Ok((
        digest,
        front.actr_type().map_err(anyhow::Error::msg)?,
        service.actr_type().map_err(anyhow::Error::msg)?,
        aliases,
    ))
}

/// A root containing deployment.json is a single-target authorization.
/// Otherwise each target has its own directory named by the lowercase
/// SHA-256 of its canonical ActrId. Never fall back after selecting a path.
pub(super) fn directory(root: &Path, target: &ActrId) -> Result<PathBuf> {
    open_directory(root)?;
    match root.join("deployment.json").symlink_metadata() {
        Ok(_) => Ok(root.to_path_buf()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(root.join(hex::encode(hash_bytes(target.to_string_repr().as_bytes()))))
        }
        Err(error) => Err(error.into()),
    }
}

pub(super) fn load(path: &Path, caller: &ActrId, target: &ActrId) -> Result<Material> {
    let dir = open_directory(path)?;
    let directory = dir.metadata()?;
    let socket = path.join("session.sock");
    let endpoint = socket.symlink_metadata()?;
    ensure!(
        endpoint.file_type().is_socket()
            && endpoint.uid() == directory.uid()
            && endpoint.nlink() == 1
            && matches!(endpoint.mode() & 0o7777, 0o600 | 0o700),
        "untrusted authorization socket"
    );
    let hex = read(&dir, c"operator.hex", 65)?;
    let raw = std::str::from_utf8(&hex)?;
    let operator =
        decode_digest(raw.strip_suffix('\n').unwrap_or(raw)).context("invalid operator key")?;
    let operator = VerifyingKey::from_bytes(&operator)?;
    let raw = read(&dir, c"deployment.json", 64 * 1024)?;
    let deployment: Deployment = serde_json::from_value(signed_json::parse(&raw)?)?;
    let signature: [u8; 64] = read(&dir, c"deployment.sig", 64)?.as_slice().try_into()?;
    deployment
        .verify(&operator, &signature, now_ms())
        .map_err(anyhow::Error::msg)?;
    ensure!(
        caller != target && caller.realm == deployment.realm && target.realm == deployment.realm,
        "unexpected protected RPC endpoints"
    );
    let (front_sha256, front_type, service, aliases) = selection(
        &read(&dir, c"profile.json", MAX_APP_PROFILE_BYTES)?,
        &deployment,
    )?;
    let seed = read(&dir, c"peer.seed", 32)?;
    let signing_key = SigningKey::from_bytes(seed.as_slice().try_into()?);
    ensure!(
        signing_key.verifying_key().to_bytes() == deployment.peer,
        "unexpected authorization key"
    );
    let material = Material {
        deployment,
        signature,
        signing_key,
        socket,
        front_sha256,
        front_type,
        service,
        aliases,
        directory,
        endpoint,
    };
    material.check_socket()?;
    Ok(material)
}

#[cfg(test)]
mod tests {
    use super::*;
    use actr_protocol::app_profile::sign_document;
    use ed25519_dalek::Signer;
    use serde_json::json;
    use std::{
        collections::BTreeMap,
        fs,
        os::unix::{
            fs::{PermissionsExt, symlink},
            net::{UnixListener, UnixStream},
        },
    };

    const SERVICE_PROTO: &str = r#"syntax = "proto3";
package fixture;
message Request {}
message Reply {}
service Service { rpc Call(Request) returns (Reply); }
"#;
    fn front_archive(lock: Option<&str>) -> Result<Vec<u8>> {
        let dependencies = [
            ("service", "example.org/service"),
            ("backend", "example.org/backend"),
        ]
        .into_iter()
        .map(|(alias, actr)| {
            (
                alias.into(),
                actr_pack::ActrDependency {
                    actr: actr.into(),
                    version: "=1.0.0".into(),
                    contract: (alias == "service").then(|| "contracts/service.proto".into()),
                    required: true,
                },
            )
        })
        .collect();
        let mut manifest = actr_pack::ActrPackageManifest {
            format: actr_pack::ACTR_PACKAGE_FORMAT_V2.into(),
            actr: actr_pack::ActrDescriptor {
                publisher: "example.org".into(),
                name: "client".into(),
                version: "1.0.0".into(),
            },
            workload: actr_pack::WorkloadDescriptor {
                config: BTreeMap::new(),
                http: BTreeMap::new(),
                profile: actr_pack::KEEL_GUEST_PROFILE_V1.into(),
                entry: "workload/guest.js".into(),
                rpc_contract: None,
                wasm: None,
                oci: None,
                keel: Some(actr_pack::KeelGuestDescriptor {
                    runtime: "js".into(),
                    guest_api: actr_pack::KEEL_GUEST_PROFILE_V1.into(),
                    capabilities: None,
                    contract: None,
                }),
            },
            host: actr_pack::HostRequirements {
                profile: "actr.host/1".into(),
                api: "^1.0.0".into(),
                required_capabilities: Vec::new(),
                optional_capabilities: Vec::new(),
            },
            dependencies,
            extensions: Default::default(),
            signature: actr_pack::SignatureDescriptor {
                algorithm: "ed25519".into(),
                key_id: "filled-by-pack".into(),
            },
            files: [
                ("workload/guest.js", "workload", "text/javascript"),
                ("contracts/service.proto", "contract", "text/plain"),
            ]
            .into_iter()
            .map(|(path, role, media_type)| actr_pack::PackageFileEntry {
                path: path.into(),
                role: role.into(),
                media_type: media_type.into(),
                size: 0,
                sha256: "0".repeat(64),
            })
            .collect(),
        };
        let mut payloads = BTreeMap::from([
            ("workload/guest.js".into(), b"fixture".to_vec()),
            (
                "contracts/service.proto".into(),
                SERVICE_PROTO.as_bytes().to_vec(),
            ),
        ]);
        if let Some(lock) = lock {
            manifest.files.push(actr_pack::PackageFileEntry {
                path: "manifest.lock.toml".into(),
                role: "lock".into(),
                media_type: "application/toml".into(),
                size: 0,
                sha256: "0".repeat(64),
            });
            payloads.insert("manifest.lock.toml".into(), lock.as_bytes().to_vec());
        }
        Ok(actr_pack::pack_actr_package(&actr_pack::ActrPackOptions {
            manifest,
            payloads,
            signing_key: SigningKey::from_bytes(&[9; 32]),
        })?)
    }

    fn setup(dir: &Path) -> Result<(ActrId, ActrId, UnixListener, Vec<u8>)> {
        let caller = ActrId::from_string_repr("1.k7m2q9xh@provider.example")?;
        let target = ActrId::from_string_repr("2.k7m2q9xh@provider.example")?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        let socket = dir.join("session.sock");
        let listener = UnixListener::bind(&socket)?;
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
        let operator = SigningKey::from_bytes(&[1; 32]);
        let public = |n| SigningKey::from_bytes(&[n; 32]).verifying_key().to_bytes();
        let front = front_archive(None)?;
        let front_digest = hex::encode(hash_bytes(&front));
        let mut doc = json!({
            "schema":"actr.app/v1","sequence":7,
            "app":{"name":caller.realm,"display_name":"Fixture","status":"active","application_template_id":"demo"},
            "issuer":{"url":"https://provider.example/issuer","keys":[{"id":"3","algorithm":"Ed25519","public_key":STANDARD.encode(public(2)),"status":"active"}]},
            "provider":{"id":"provider.example","signaling":[],"ice":[]},
            "policy":{"membership":"invite-only"},"issued_at":"2026-01-01T00:00:00Z",
            "primary_package":"service","front_package":"front",
            "packages":{
                "service":{"type":"example.org/service@1.0.0","href":format!("https://provider.example/packages/{}.actr",hex::encode([8;32])),"sha256":hex::encode([8;32]),"dependencies":{"worker":"worker"}},
                "backend":{"type":"example.org/backend@1.0.0","href":"https://provider.example/backend.actr","sha256":hex::encode([20;32]),"dependencies":{"worker":"worker"}},
                "worker":{"type":"example.org/worker@1.0.0","href":"https://provider.example/worker.actr","sha256":hex::encode([21;32])},
                "front":{"type":"example.org/client@1.0.0","href":"https://provider.example/front.actr","sha256":front_digest,
                    "dependencies":{"service":"service","backend":"backend"}}
            }
        });
        sign_document(
            &mut doc,
            "realm-signing:provider.example",
            &SigningKey::from_bytes(&[7; 32]),
        );
        let raw = serde_json::to_vec(&doc)?;
        let deployment = Deployment {
            realm: caller.realm.clone(),
            service: "12345678-1234-1234-1234-123456789abc".parse()?,
            pool: "22345678-1234-1234-1234-123456789abc".parse()?,
            release: [6; 32],
            profile: hash_bytes(&raw),
            profile_sequence: 7,
            package_ref: "service".into(),
            archive: [8; 32],
            manifest: [10; 32],
            model: [11; 32],
            guest: [12; 32],
            reference: [13; 32],
            hardware_profile: [14; 32],
            inventory: [15; 32],
            device: [16; 32],
            launcher: public(3),
            verifier: public(4),
            peer: public(5),
            expires_ms: now_ms() + 60000,
        };
        let signature = operator.sign(&deployment.signing_input().map_err(anyhow::Error::msg)?);
        for (name, bytes) in [
            ("deployment.json", serde_json::to_vec(&deployment)?),
            ("deployment.sig", signature.to_bytes().to_vec()),
            (
                "operator.hex",
                format!("{}\n", hex::encode(public(1))).into_bytes(),
            ),
            ("profile.json", raw),
            ("peer.seed", vec![5; 32]),
        ] {
            let path = dir.join(name);
            fs::write(&path, bytes)?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        }
        Ok((caller, target, listener, front))
    }

    #[test]
    fn binds_the_actual_front_service_and_socket() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().canonicalize()?;
        let (caller, target, server, front) = setup(&path)?;
        let m = load(&path, &caller, &target)?;
        assert_eq!(m.signing_key.verifying_key().to_bytes(), m.deployment.peer);
        m.deployment
            .verify(
                &SigningKey::from_bytes(&[1; 32]).verifying_key(),
                &m.signature,
                now_ms(),
            )
            .map_err(anyhow::Error::msg)?;
        let parsed = Front::read(&front)?;
        m.verify_front(&parsed)?;
        let mut wrong = Front::read(&front)?;
        wrong.sha256 = [8; 32];
        assert!(m.verify_front(&wrong).is_err());
        let mut wrong = Front::read(&front)?;
        wrong.kind.name = "other".into();
        assert!(m.verify_front(&wrong).is_err());
        let mut wrong = Front::read(&front)?;
        wrong
            .manifest
            .dependencies
            .get_mut("service")
            .unwrap()
            .version = "=2.0.0".into();
        assert!(m.verify_front(&wrong).is_err());
        let mut wrong = Front::read(&front)?;
        wrong.manifest.dependencies.remove("service");
        assert!(m.verify_front(&wrong).is_err());
        assert!(load(&path, &caller, &caller).is_err());
        let other = ActrId::from_string_repr("2.k7m2q9xh@other.example")?;
        assert!(load(&path, &caller, &other).is_err());
        let _client = UnixStream::connect(&m.socket)?;
        let _accepted = server.accept()?;
        m.check_socket()?;
        fs::remove_file(&m.socket)?;
        let _replacement = UnixListener::bind(&m.socket)?;
        fs::set_permissions(&m.socket, fs::Permissions::from_mode(0o600))?;
        assert!(m.check_socket().is_err());
        Ok(())
    }

    #[test]
    fn rejects_aliases_permissions_and_unapproved_bytes() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().canonicalize()?;
        let (caller, target, _server, _) = setup(&path)?;
        let rejected = || assert!(load(&path, &caller, &target).is_err());
        let seed = path.join("peer.seed");
        let alias = path.join("other");
        fs::hard_link(&seed, &alias)?;
        rejected();
        fs::remove_file(&alias)?;
        fs::rename(&seed, &alias)?;
        symlink(&alias, &seed)?;
        rejected();
        fs::remove_file(&seed)?;
        fs::rename(&alias, &seed)?;
        fs::set_permissions(&seed, fs::Permissions::from_mode(0o640))?;
        rejected();
        fs::set_permissions(&seed, fs::Permissions::from_mode(0o400))?;
        load(&path, &caller, &target)?;
        for name in [
            "operator.hex",
            "deployment.json",
            "deployment.sig",
            "profile.json",
            "peer.seed",
        ] {
            let p = path.join(name);
            fs::set_permissions(&p, fs::Permissions::from_mode(0o600))?;
            let mut bytes = fs::read(&p)?;
            bytes[0] ^= 1;
            fs::write(&p, &bytes)?;
            rejected();
            bytes[0] ^= 1;
            fs::write(&p, &bytes)?;
        }
        fs::set_permissions(&path, fs::Permissions::from_mode(0o750))?;
        rejected();
        Ok(())
    }

    #[test]
    fn rejects_unbound_or_wrong_profile_even_with_updated_hash() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().canonicalize()?;
        let (caller, target, _server, _) = setup(&path)?;
        let mut d = load(&path, &caller, &target)?.deployment;
        let doc = signed_json::parse(&fs::read(path.join("profile.json"))?)?;
        for (selector, replacement) in [
            ("/sequence", json!(8)),
            ("/policy/membership", json!("open")),
            ("/signature/key_id", json!("realm-signing:other.example")),
            ("/packages/front/dependencies", json!({"backend":"backend"})),
            ("/packages/front/sha256", json!(hex::encode([8; 32]))),
            ("/packages/service/sha256", json!(hex::encode([20; 32]))),
        ] {
            let mut bad = doc.clone();
            *bad.pointer_mut(selector).unwrap() = replacement;
            let raw = serde_json::to_vec(&bad)?;
            d.profile = hash_bytes(&raw);
            assert!(selection(&raw, &d).is_err(), "{selector}");
        }
        Ok(())
    }

    #[test]
    fn selects_non_primary_direct_dependencies_but_not_transitive_ones() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().canonicalize()?;
        let (caller, target, _server, front) = setup(&path)?;
        let mut deployment = load(&path, &caller, &target)?.deployment;
        let raw = fs::read(path.join("profile.json"))?;
        deployment.package_ref = "backend".into();
        deployment.archive = [20; 32];
        let signature = SigningKey::from_bytes(&[1; 32])
            .sign(&deployment.signing_input().map_err(anyhow::Error::msg)?);
        fs::write(
            path.join("deployment.json"),
            serde_json::to_vec(&deployment)?,
        )?;
        fs::write(path.join("deployment.sig"), signature.to_bytes())?;
        let material = load(&path, &caller, &target)?;
        material.verify_front(&Front::read(&front)?)?;

        deployment.package_ref = "worker".into();
        deployment.archive = [21; 32];
        assert!(selection(&raw, &deployment).is_err());
        deployment.package_ref = "front".into();
        assert!(selection(&raw, &deployment).is_err());
        deployment.package_ref = "missing".into();
        assert!(selection(&raw, &deployment).is_err());
        Ok(())
    }

    #[test]
    fn signed_lock_must_select_the_same_direct_target_and_archive() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().canonicalize()?;
        let (caller, target, _server, _) = setup(&path)?;
        let mut material = load(&path, &caller, &target)?;
        let spec = actr_service_compat::build_self_contained_service_spec(
            "service",
            actr_service_compat::ProtoFile {
                name: "service.proto".into(),
                content: SERVICE_PROTO.into(),
                path: None,
            },
        )?;
        let lock = format!(
            r#"[metadata]
version = 2
generated_at = "2026-01-01T00:00:00Z"
[[dependency]]
name = "service"
alias = "service"
actr_type = "example.org/service@1.0.0"
package-sha256 = "{}"
fingerprint = "{}"
cached_at = "2026-01-01T00:00:00Z"
files = [{{ path = "service.proto", fingerprint = "{}" }}]
[[dependency]]
name = "backend"
alias = "backend"
actr_type = "example.org/backend@1.0.0"
package-sha256 = "{}"
fingerprint = "service_semantic:synthetic"
cached_at = "2026-01-01T00:00:00Z"
files = [{{ path = "backend.proto", fingerprint = "semantic:synthetic" }}]
"#,
            hex::encode([8; 32]),
            spec.fingerprint,
            spec.protobufs[0].fingerprint,
            hex::encode([20; 32]),
        );
        let archive = front_archive(Some(&lock))?;
        actr_pack::verify_runtime_package_bounded(
            &archive,
            &SigningKey::from_bytes(&[9; 32]).verifying_key(),
            actr_pack::DEFAULT_MAX_VERIFIED_ENTRY_BYTES,
        )?;
        let mut front = Front::read(&archive)?;
        material.front_sha256 = hash_bytes(&archive);
        material.verify_front(&front)?;
        let locked = front
            .lock
            .as_mut()
            .unwrap()
            .get_dependency_by_alias_mut("service")
            .unwrap();
        locked.package_sha256 = Some(hex::encode([20; 32]));
        assert!(material.verify_front(&front).is_err());

        let bad_lock = lock.replace("example.org/service@1.0.0", "example.org/service@2.0.0");
        assert!(Front::read(&front_archive(Some(&bad_lock))?).is_err());
        Ok(())
    }

    #[test]
    fn target_directories_are_distinct_and_do_not_fall_back() -> Result<()> {
        // macOS limits Unix socket paths, so use a short canonical root for
        // the full SHA-256 child name.
        let tmp = tempfile::tempdir_in("/tmp")?;
        let root = tmp.path().canonicalize()?;
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
        let first = ActrId::from_string_repr("2.k7m2q9xh@provider.example")?;
        let second = ActrId::from_string_repr("3.k7m2q9xh@provider.example")?;
        let first_dir = directory(&root, &first)?;
        let second_dir = directory(&root, &second)?;
        assert_ne!(first_dir, second_dir);
        fs::create_dir(&first_dir)?;
        let (caller, target, _server, _) = setup(&first_dir)?;
        assert_eq!(target, first);
        load(&directory(&root, &first)?, &caller, &first)?;
        assert!(load(&directory(&root, &second)?, &caller, &second).is_err());
        // Presence of direct deployment material explicitly selects singleton
        // mode. Invalid singleton material does not select a child instead.
        fs::write(root.join("deployment.json"), b"invalid")?;
        assert_eq!(directory(&root, &first)?, root);
        assert!(load(&directory(&root, &first)?, &caller, &first).is_err());
        Ok(())
    }
}
