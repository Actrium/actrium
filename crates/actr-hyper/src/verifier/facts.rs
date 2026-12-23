use actr_protocol::verifier::*;
#[cfg(any(windows, target_os = "android", test))]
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
        WASM_PROFILE => (&WASM, || Ok(wasm_host_manifest())),
        OCI_PROFILE => (&OCI, || Ok(oci_host_manifest())),
        KEEL_PROFILE => (&KEEL, installed_keel_host_manifest),
        _ => return None,
    };
    slot.get_or_init(|| match load() {
        Ok(manifest) => Some(manifest),
        Err(error) => {
            tracing::warn!(%error, %profile, "Could not load the Verifier Host catalog");
            None
        }
    })
    .as_ref()
}

#[cfg(target_os = "android")]
fn installed_keel_host_manifest() -> anyhow::Result<HostManifest> {
    let apk = std::env::var_os("ACTRIUM_HOST_APK")
        .context("the Keel Host catalog requires a single installed APK")?;
    keel_android_host_manifest(Path::new(&apk))
}

#[cfg(target_os = "ios")]
fn installed_keel_host_manifest() -> anyhow::Result<HostManifest> {
    keel_ios_host_manifest(&std::env::current_exe()?)
}

#[cfg(any(target_os = "ios", test))]
fn keel_ios_host_manifest(exe: &Path) -> anyhow::Result<HostManifest> {
    let app = exe
        .parent()
        .filter(|root| root.extension().is_some_and(|ext| ext == "app"))
        .ok_or_else(|| anyhow::anyhow!("Keel Host does not run within an iOS app bundle"))?;
    load_keel_catalog(app)
}

#[cfg(not(any(windows, target_os = "android", target_os = "ios")))]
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
    service_catalog(actr_pack::oci::OCI_HOST_CAPABILITIES, supported)
}

pub fn wasm_host_manifest() -> HostManifest {
    HostManifest {
        workload_profile: WASM_PROFILE.into(),
        catalog: wasm_catalog(),
    }
}

pub fn oci_host_manifest() -> HostManifest {
    HostManifest {
        workload_profile: OCI_PROFILE.into(),
        catalog: oci_catalog(),
    }
}

pub fn keel_host_manifest(app: &Path) -> anyhow::Result<HostManifest> {
    load_keel_catalog(&app.join("Contents/Resources"))
}

#[cfg(windows)]
const WINDOWS_RENDERER: &str = "rnw/ActriumRnwHelper.exe";

pub fn keel_windows_host_manifest(directory: &Path) -> anyhow::Result<HostManifest> {
    load_keel_catalog(directory)
}

fn load_keel_catalog(directory: &Path) -> anyhow::Result<HostManifest> {
    Ok(HostManifest {
        workload_profile: KEEL_PROFILE.into(),
        catalog: parse_catalog(&fs::read(directory.join(CATALOG_FILE))?)
            .map_err(anyhow::Error::msg)?,
    })
}

/// A standalone APK carries the generated catalog as an asset. The Verifier
/// identifies a Host by that catalog's digest, so reading it from the installed
/// archive keeps Android in step with the macOS and Windows bundles.
#[cfg(any(target_os = "android", test))]
fn keel_android_host_manifest(apk: &Path) -> anyhow::Result<HostManifest> {
    const MAX_CATALOG: u64 = 1024 * 1024;
    use std::io::Read as _;
    let file = File::open(apk).with_context(|| format!("open {}", apk.display()))?;
    let mut archive = zip::ZipArchive::new(file)?;
    let mut bytes = Vec::new();
    archive
        .by_name("assets/host-capability-catalog.json")
        .context("the APK has no Host capability catalog asset")?
        .take(MAX_CATALOG + 1)
        .read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() as u64 <= MAX_CATALOG,
        "oversized Host capability catalog"
    );
    Ok(HostManifest {
        workload_profile: KEEL_PROFILE.into(),
        catalog: parse_catalog(&bytes).map_err(anyhow::Error::msg)?,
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
    fn oci_snapshot_reports_only_declared_guest_logging() {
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
        assert!(facts.host.host_build_digest.is_none());
        assert_eq!(
            facts.capabilities.catalog_digest.unwrap().as_ref(),
            &oci_host_manifest().catalog_digest()
        );
        let requested: Vec<_> = facts
            .capabilities
            .requested_capabilities
            .iter()
            .map(|cap| (cap.capability_id.as_str(), cap.optional_request))
            .collect();
        assert_eq!(
            requested,
            [("actr.stream.send", false), ("fs.data.read-only", false),]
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
        manifest.validate().unwrap();
        let facts = Snapshot::package(&manifest, [7; 32], None, false);
        assert!(
            facts.capabilities.requested_capabilities.iter().any(|cap| {
                cap.capability_id == OCI_GUEST_LOG_CAPABILITY && !cap.optional_request
            })
        );
    }

    #[test]
    fn service_snapshots_use_compiled_catalogs_without_build_fingerprints() {
        for host in [wasm_host_manifest(), oci_host_manifest()] {
            let installed = installed_host(&host.workload_profile).unwrap();
            assert_eq!(installed.catalog_digest(), host.catalog_digest());
        }
    }

    #[test]
    fn keel_hosts_only_require_the_generated_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let resources = dir.path().join("Contents/Resources");
        fs::create_dir_all(&resources).unwrap();
        let file = resources.join(CATALOG_FILE);
        fs::write(
            &file,
            br#"{"capabilities":{"host:service.call":true},"aliases":{},"components":["View"]}"#,
        )
        .unwrap();
        let mac = keel_host_manifest(dir.path()).unwrap();
        fs::write(resources.join("Actrium.exe"), b"different build").unwrap();
        let windows = keel_windows_host_manifest(&resources).unwrap();
        assert_eq!(mac.catalog_digest(), windows.catalog_digest());
        fs::remove_file(file).unwrap();
        assert!(keel_host_manifest(dir.path()).is_err());
    }

    #[test]
    fn ios_reads_the_catalog_from_the_app_root() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Actrium.app");
        fs::create_dir(&app).unwrap();
        let exe = app.join("Actrium");
        assert!(keel_ios_host_manifest(&exe).is_err());
        fs::write(
            app.join(CATALOG_FILE),
            br#"{"capabilities":{"host:service.call":true},"aliases":{},"components":[]}"#,
        )
        .unwrap();
        let manifest = keel_ios_host_manifest(&exe).unwrap();
        assert_eq!(manifest.workload_profile, KEEL_PROFILE);
        assert!(manifest.catalog.capabilities["host:service.call"]);
        assert!(keel_ios_host_manifest(&dir.path().join("Actrium")).is_err());
    }

    fn write_apk(path: &Path, catalog: Option<&[u8]>) {
        use std::io::Write as _;
        let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("AndroidManifest.xml", options).unwrap();
        zip.write_all(b"manifest").unwrap();
        if let Some(catalog) = catalog {
            zip.start_file("assets/host-capability-catalog.json", options)
                .unwrap();
            zip.write_all(catalog).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn android_manifest_reads_the_apk_catalog_asset() {
        const CATALOG: &[u8] =
            br#"{"capabilities":{"host:service.call":true},"aliases":{},"components":["View"]}"#;
        let dir = tempfile::tempdir().unwrap();
        let apk = dir.path().join("base.apk");
        write_apk(&apk, Some(CATALOG));
        let manifest = keel_android_host_manifest(&apk).unwrap();
        assert_eq!(manifest.workload_profile, KEEL_PROFILE);
        assert!(
            manifest
                .catalog
                .components
                .iter()
                .any(|name| name == "View")
        );
        assert_eq!(
            manifest.catalog_digest(),
            HostManifest {
                workload_profile: KEEL_PROFILE.into(),
                catalog: parse_catalog(CATALOG).unwrap(),
            }
            .catalog_digest()
        );

        write_apk(&apk, None);
        assert!(keel_android_host_manifest(&apk).is_err());
        assert!(keel_android_host_manifest(&dir.path().join("missing.apk")).is_err());

        write_apk(&apk, Some(&[b' '; 1024 * 1024 + 1]));
        assert!(keel_android_host_manifest(&apk).is_err());
    }
}
