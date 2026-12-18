use actr_protocol::verifier::*;
use anyhow::Context as _;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io,
    path::Path,
    sync::OnceLock,
};

pub const CATALOG_FILE: &str = "host-capability-catalog.json";
const OCI_CATALOG_FILE: &str = "oci-host-capability-catalog.json";

#[derive(Clone)]
pub(crate) struct Snapshot {
    pub workload: WorkloadFacts,
    pub capabilities: CapabilityFacts,
    pub host: HostFacts,
}

impl Snapshot {
    pub fn package(
        manifest: &actr_pack::ActrPackageManifest,
        archive_digest: [u8; 32],
        components: Option<Vec<String>>,
        scoped_egress: bool,
    ) -> Self {
        let profile = manifest.workload.profile.as_str();
        let mut snapshot = Self::base(profile, archive_digest);
        snapshot.workload.version = Some(manifest.actr.version.clone());
        snapshot.workload.host_api = Some(manifest.host.api.clone());
        let host = installed_host(profile);
        let empty = HostCapabilityCatalog {
            capabilities: BTreeMap::new(),
            aliases: BTreeMap::new(),
            components: Vec::new(),
        };
        let mut implicit = Vec::new();
        if profile == WASM_PROFILE {
            // Both scoped and unscoped WASM currently forward DataStream
            // (`SendDataChunk` / `RegisterStream`, see TODO(#486)). Unscoped
            // WASM additionally exposes the legacy RPC bridge and guest logs.
            implicit.push(WASM_DATA_STREAM_CAPABILITY);
            if !scoped_egress {
                implicit.push(WASM_LEGACY_RPC_CAPABILITY);
                implicit.push(WASM_GUEST_LOG_CAPABILITY);
            }
        } else if profile == OCI_PROFILE {
            implicit.push(OCI_GUEST_LOG_CAPABILITY);
        }
        snapshot.capabilities.requested_capabilities = expand_capabilities(
            host.map_or(&empty, |host| &host.catalog),
            manifest
                .host
                .required_capabilities
                .iter()
                .map(String::as_str)
                .chain(implicit),
            manifest
                .host
                .optional_capabilities
                .iter()
                .map(String::as_str),
        );
        if let Some(components) = components {
            snapshot.capabilities.components = components;
        }
        if let Some(host) = host
            && (profile != KEEL_PROFILE
                || snapshot
                    .capabilities
                    .components
                    .iter()
                    .all(|component| host.catalog.components.contains(component)))
        {
            snapshot.host.host_build_digest = Some(host.build_digest().to_vec().into());
            snapshot.capabilities.catalog_digest = Some(host.catalog_digest().to_vec().into());
        }
        snapshot
    }

    pub fn linked(version: &str) -> io::Result<Self> {
        let mut snapshot = Self::base(LINKED_PROFILE, digest_file(&std::env::current_exe()?)?);
        snapshot.workload.version = Some(version.to_owned());
        Ok(snapshot)
    }

    fn base(profile: &str, archive_digest: [u8; 32]) -> Self {
        let isolation_profile = match profile {
            WASM_PROFILE => "wasm",
            OCI_PROFILE => "oci",
            KEEL_PROFILE => "keel-guest",
            NATIVE_PROFILE => "native-dynamic",
            LINKED_PROFILE => "native-linked",
            _ => "unknown",
        };
        Self {
            workload: WorkloadFacts {
                profile: profile.to_owned(),
                version: None,
                artifact_digest: archive_digest.to_vec().into(),
                host_api: None,
            },
            capabilities: CapabilityFacts::default(),
            host: HostFacts {
                host_build_digest: None,
                isolation_profile: isolation_profile.into(),
                debug_enabled: None,
            },
        }
    }
}

fn installed_host(profile: &str) -> Option<&'static HostManifest> {
    static WASM: OnceLock<Option<HostManifest>> = OnceLock::new();
    static OCI: OnceLock<Option<HostManifest>> = OnceLock::new();
    static KEEL: OnceLock<Option<HostManifest>> = OnceLock::new();
    let (slot, load): (_, fn() -> anyhow::Result<HostManifest>) = match profile {
        WASM_PROFILE => (&WASM, || {
            installed_service_host(&std::env::current_exe()?, CATALOG_FILE, wasm_host_manifest)
        }),
        OCI_PROFILE => (&OCI, || {
            installed_service_host(
                &std::env::current_exe()?,
                OCI_CATALOG_FILE,
                oci_host_manifest,
            )
        }),
        KEEL_PROFILE => (&KEEL, installed_keel_host_manifest),
        _ => return None,
    };
    slot.get_or_init(|| match load() {
        Ok(manifest) => Some(manifest),
        Err(error) => {
            tracing::warn!(%error, %profile, "Could not identify the Verifier Host build");
            None
        }
    })
    .as_ref()
}

fn installed_service_host(
    exe: &Path,
    filename: &str,
    export: fn(&Path) -> anyhow::Result<HostManifest>,
) -> anyhow::Result<HostManifest> {
    let catalog =
        parse_catalog(&fs::read(exe.with_file_name(filename))?).map_err(anyhow::Error::msg)?;
    let manifest = export(exe)?;
    anyhow::ensure!(
        catalog.capabilities == manifest.catalog.capabilities
            && catalog.aliases.is_empty()
            && catalog.components.is_empty(),
        "installed capability catalog does not match the running {} Host",
        manifest.workload_profile
    );
    Ok(manifest)
}

#[cfg(not(windows))]
fn installed_keel_host_manifest() -> anyhow::Result<HostManifest> {
    let exe = std::env::current_exe()?;
    let app = exe
        .ancestors()
        .nth(3)
        .filter(|root| root.extension().is_some_and(|ext| ext == "app"))
        .ok_or_else(|| anyhow::anyhow!("Keel Host does not run within an app bundle"))?;
    keel_host_manifest(app)
}

#[cfg(windows)]
fn installed_keel_host_manifest() -> anyhow::Result<HostManifest> {
    let exe = std::env::current_exe()?;
    let directory = exe
        .parent()
        .context("Keel Host has no installation directory")?;
    anyhow::ensure!(
        exe.file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("Actrium.exe")),
        "Keel Host is not running from the Windows Actrium executable"
    );
    if let Some(renderer) = std::env::var_os("ACTRIUM_WINDOWS_RNW_HELPER")
        .filter(|path| !path.to_string_lossy().trim().is_empty())
    {
        anyhow::ensure!(
            fs::canonicalize(renderer)? == fs::canonicalize(directory.join(WINDOWS_RENDERER))?,
            "Keel Host is using a renderer outside the Windows Actrium installation"
        );
    }
    keel_windows_host_manifest(directory)
}

fn service_catalog(names: &[&str], supported: bool) -> HostCapabilityCatalog {
    HostCapabilityCatalog {
        capabilities: names
            .iter()
            .map(|name| ((*name).into(), supported))
            .collect(),
        aliases: BTreeMap::new(),
        components: Vec::new(),
    }
}

pub fn wasm_catalog() -> HostCapabilityCatalog {
    service_catalog(
        crate::package_runtime::COMPONENT_HOST_CAPABILITIES,
        cfg!(feature = "wasm-engine"),
    )
}

pub fn oci_catalog() -> HostCapabilityCatalog {
    let supported = cfg!(all(
        feature = "oci-engine",
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ));
    let mut catalog = service_catalog(actr_pack::oci::OCI_HOST_CAPABILITIES, supported);
    catalog
        .capabilities
        .insert(OCI_GUEST_LOG_CAPABILITY.into(), supported);
    catalog
}

fn service_host_manifest(
    exe: &Path,
    profile: &str,
    catalog: HostCapabilityCatalog,
) -> anyhow::Result<HostManifest> {
    Ok(HostManifest {
        workload_profile: profile.into(),
        artifacts: BTreeMap::from([("actr".into(), file_record(exe)?)]),
        catalog,
    })
}

pub fn wasm_host_manifest(exe: &Path) -> anyhow::Result<HostManifest> {
    service_host_manifest(exe, WASM_PROFILE, wasm_catalog())
}

pub fn oci_host_manifest(exe: &Path) -> anyhow::Result<HostManifest> {
    service_host_manifest(exe, OCI_PROFILE, oci_catalog())
}

pub fn keel_host_manifest(app: &Path) -> anyhow::Result<HostManifest> {
    let catalog = parse_catalog(&fs::read(
        app.join("Contents/Resources").join(CATALOG_FILE),
    )?)
    .map_err(anyhow::Error::msg)?;
    let mut artifacts = BTreeMap::new();
    visit_artifacts(app, app, &mut artifacts)?;
    let manifest = HostManifest {
        workload_profile: KEEL_PROFILE.into(),
        artifacts,
        catalog,
    };
    manifest.validate().map_err(anyhow::Error::msg)?;
    Ok(manifest)
}

#[cfg(windows)]
const WINDOWS_RENDERER: &str = "rnw/ActriumRnwHelper.exe";
const WINDOWS_HOST_ARTIFACTS: &str = include_str!("windows-host-artifacts.txt");

/// Calculate the identity of the installed Windows Host and its renderer.
pub fn keel_windows_host_manifest(directory: &Path) -> anyhow::Result<HostManifest> {
    let catalog =
        parse_catalog(&fs::read(directory.join(CATALOG_FILE))?).map_err(anyhow::Error::msg)?;
    let artifacts = WINDOWS_HOST_ARTIFACTS
        .lines()
        .map(|name| {
            let path = directory.join(name);
            let record =
                file_record(&path).with_context(|| format!("read Host artifact {name}"))?;
            Ok((name.to_owned(), record))
        })
        .collect::<anyhow::Result<BTreeMap<_, _>>>()?;
    let manifest = HostManifest {
        workload_profile: KEEL_PROFILE.into(),
        artifacts,
        catalog,
    };
    manifest.validate().map_err(anyhow::Error::msg)?;
    Ok(manifest)
}

fn visit_artifacts(
    root: &Path,
    path: &Path,
    artifacts: &mut BTreeMap<String, HostArtifact>,
) -> anyhow::Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            visit_artifacts(root, &path, artifacts)?;
            continue;
        }
        let name = path
            .strip_prefix(root)?
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("non-UTF-8 artifact path"))?;
        let value = if kind.is_symlink() {
            let target = fs::read_link(&path)?;
            HostArtifact::Symlink {
                symlink_target: target
                    .to_str()
                    .ok_or_else(|| anyhow::anyhow!("non-UTF-8 symlink target"))?
                    .to_owned(),
            }
        } else if kind.is_file() {
            file_record(&path)?
        } else {
            anyhow::bail!("unsupported Host artifact file type: {name}");
        };
        artifacts.insert(name.to_owned(), value);
    }
    Ok(())
}

fn file_record(path: &Path) -> io::Result<HostArtifact> {
    Ok(HostArtifact::File {
        sha256: hex::encode(digest_file(path)?),
    })
}

fn digest_file(path: &Path) -> io::Result<[u8; 32]> {
    let mut hash = Sha256::new();
    io::copy(&mut File::open(path)?, &mut hash)?;
    Ok(hash.finalize().into())
}

pub(crate) fn keel_components(
    manifest: &actr_pack::ActrPackageManifest,
    archive: &[u8],
) -> Option<Vec<String>> {
    let path = manifest.workload.keel.as_ref()?.capabilities.as_deref()?;
    let raw = manifest.read_declared_file(archive, path, 64 * 1024).ok()?;
    parse_keel_components(&raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oci_snapshot_includes_implicit_guest_logging() {
        let dir = tempfile::tempdir().unwrap();
        let mut manifest = actr_pack::oci::image_fixture(
            dir.path(),
            format!("sha256:{}", hex::encode(hash_bytes(&[0; 1024]))),
        );
        manifest.host.required_capabilities =
            vec!["actr.stream.send".into(), "fs.data.read-only".into()];
        manifest.validate().unwrap();
        let facts = Snapshot::package(&manifest, [7; 32], None, false);
        assert_eq!(facts.workload.profile, OCI_PROFILE);
        assert_eq!(facts.workload.artifact_digest.as_ref(), &[7; 32]);
        assert_eq!(facts.host.isolation_profile, "oci");
        let requested: Vec<_> = facts
            .capabilities
            .requested_capabilities
            .iter()
            .map(|cap| (cap.capability_id.as_str(), cap.optional_request))
            .collect();
        assert_eq!(
            requested,
            [
                ("actr.stream.send", false),
                ("fs.data.read-only", false),
                (OCI_GUEST_LOG_CAPABILITY, false)
            ]
        );
        let catalog = oci_catalog();
        assert_eq!(
            catalog.capabilities[OCI_GUEST_LOG_CAPABILITY],
            catalog.capabilities[actr_pack::oci::ACTR_RECEIVE]
        );
        manifest
            .host
            .required_capabilities
            .push(OCI_GUEST_LOG_CAPABILITY.into());
        assert!(manifest.validate().is_err());
    }

    #[test]
    fn oci_host_requires_its_matching_catalog_and_hashes_only_actr() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("actr");
        fs::write(&exe, b"actr").unwrap();
        let load = || installed_service_host(&exe, OCI_CATALOG_FILE, oci_host_manifest);
        assert!(load().is_err());
        let path = dir.path().join(OCI_CATALOG_FILE);
        fs::write(&path, serde_json::to_vec(&wasm_catalog()).unwrap()).unwrap();
        assert!(load().is_err());
        fs::write(path, serde_json::to_vec(&oci_catalog()).unwrap()).unwrap();
        let host = load().unwrap();
        host.validate().unwrap();
        assert_eq!(host.workload_profile, OCI_PROFILE);
        assert_eq!(
            host.build_digest(),
            oci_host_manifest(&exe).unwrap().build_digest()
        );
    }

    #[test]
    fn windows_keel_manifest_tracks_the_application_and_renderer() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(
            root.join(CATALOG_FILE),
            br#"{"capabilities":{"service.call":true},"aliases":{},"components":["View"]}"#,
        )
        .unwrap();
        for file in WINDOWS_HOST_ARTIFACTS.lines() {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, file).unwrap();
        }

        let provider = root.join("rnw/RNSVG.dll");
        fs::write(&provider, "renderer provider").unwrap();
        let released = keel_windows_host_manifest(root).unwrap();
        fs::write(root.join("unins000.exe"), "installer metadata").unwrap();
        let installed = keel_windows_host_manifest(root).unwrap();
        assert_eq!(released.build_digest(), installed.build_digest());
        assert_eq!(released.catalog_digest(), installed.catalog_digest());

        fs::write(root.join("rnw/Bundle/actrium.windows.bundle"), "changed").unwrap();
        let altered = keel_windows_host_manifest(root).unwrap();
        assert_ne!(released.build_digest(), altered.build_digest());

        fs::write(&provider, "updated renderer provider").unwrap();
        let updated = keel_windows_host_manifest(root).unwrap();
        assert_ne!(altered.build_digest(), updated.build_digest());
        fs::remove_file(&provider).unwrap();
        assert!(keel_windows_host_manifest(root).is_err());

        fs::write(&provider, "renderer provider").unwrap();
        fs::remove_file(root.join("rnw/ActriumRnwHelper.exe")).unwrap();
        assert!(keel_windows_host_manifest(root).is_err());
    }
}
