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
        let mut implicit_wasm = Vec::new();
        if profile == WASM_PROFILE {
            // Both scoped and unscoped WASM currently forward DataStream
            // (`SendDataChunk` / `RegisterStream`, see TODO(#486)). Unscoped
            // WASM additionally exposes the legacy RPC bridge and guest logs.
            implicit_wasm.push(WASM_DATA_STREAM_CAPABILITY);
            if !scoped_egress {
                implicit_wasm.push(WASM_LEGACY_RPC_CAPABILITY);
                implicit_wasm.push(WASM_GUEST_LOG_CAPABILITY);
            }
        }
        snapshot.capabilities.requested_capabilities = expand_capabilities(
            host.map_or(&empty, |host| &host.catalog),
            manifest
                .host
                .required_capabilities
                .iter()
                .map(String::as_str)
                .chain(implicit_wasm),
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
    static KEEL: OnceLock<Option<HostManifest>> = OnceLock::new();
    let (slot, load): (_, fn() -> anyhow::Result<HostManifest>) = match profile {
        WASM_PROFILE => (&WASM, || {
            let exe = std::env::current_exe()?;
            let companion = exe.with_file_name(CATALOG_FILE);
            let catalog = parse_catalog(&fs::read(companion)?).map_err(anyhow::Error::msg)?;
            anyhow::ensure!(
                catalog.capabilities == wasm_catalog().capabilities
                    && catalog.aliases.is_empty()
                    && catalog.components.is_empty(),
                "installed WASM capability catalog does not match the running Host"
            );
            wasm_host_manifest(&exe)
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

#[cfg(target_os = "android")]
fn installed_keel_host_manifest() -> anyhow::Result<HostManifest> {
    let apk = std::env::var_os("ACTRIUM_HOST_APK")
        .context("Keel Host requires a single installed APK")?;
    keel_android_host_manifest(Path::new(&apk))
}

#[cfg(not(any(windows, target_os = "android")))]
fn installed_keel_host_manifest() -> anyhow::Result<HostManifest> {
    let exe = std::env::current_exe()?;
    let app = exe
        .ancestors()
        .find(|root| root.extension().is_some_and(|ext| ext == "app"))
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

pub fn wasm_catalog() -> HostCapabilityCatalog {
    HostCapabilityCatalog {
        capabilities: crate::package_runtime::COMPONENT_HOST_CAPABILITIES
            .iter()
            .map(|name| ((*name).into(), cfg!(feature = "wasm-engine")))
            .collect(),
        aliases: BTreeMap::new(),
        components: Vec::new(),
    }
}

pub fn wasm_host_manifest(exe: &Path) -> anyhow::Result<HostManifest> {
    Ok(HostManifest {
        workload_profile: WASM_PROFILE.into(),
        artifacts: BTreeMap::from([("actr".into(), file_record(exe)?)]),
        catalog: wasm_catalog(),
    })
}

pub fn keel_host_manifest(app: &Path) -> anyhow::Result<HostManifest> {
    let resources = if app.join("Contents/Resources").is_dir() {
        app.join("Contents/Resources")
    } else {
        anyhow::ensure!(
            app.join("Actrium").is_file() && app.join("Info.plist").is_file(),
            "expected a flat Actrium iOS app or macOS app bundle"
        );
        app.to_owned()
    };
    let path = resources.join(CATALOG_FILE);
    let bytes = fs::read(&path).with_context(|| format!("read {}", path.display()))?;
    let catalog = parse_catalog(&bytes).map_err(anyhow::Error::msg)?;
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

/// A standalone APK includes the installed code, native libraries and assets.
pub fn keel_android_host_manifest(apk: &Path) -> anyhow::Result<HostManifest> {
    use std::io::{Read, Seek};
    let mut file = File::open(apk)?;
    let mut archive = zip::ZipArchive::new(&mut file)?;
    anyhow::ensure!(
        archive.index_for_name("AndroidManifest.xml").is_some(),
        "missing AndroidManifest.xml"
    );
    let mut bytes = Vec::new();
    const MAX_CATALOG: u64 = 1024 * 1024;
    archive
        .by_name("assets/host-capability-catalog.json")
        .context("missing Android Host capability catalog")?
        .take(MAX_CATALOG + 1)
        .read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() as u64 <= MAX_CATALOG, "oversized Host catalog");
    let catalog = parse_catalog(&bytes).map_err(anyhow::Error::msg)?;
    drop(archive);
    file.rewind()?;
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash)?;
    let artifact = HostArtifact::File {
        sha256: hex::encode(hash.finalize()),
    };
    let manifest = HostManifest {
        workload_profile: KEEL_PROFILE.into(),
        artifacts: BTreeMap::from([("base.apk".into(), artifact)]),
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

    const CATALOG: &[u8] =
        br#"{"capabilities":{"service.call":true},"aliases":{},"components":["View"]}"#;

    #[test]
    fn macos_keeps_using_contents_resources() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("Actrium.app");
        let resources = root.join("Contents/Resources");
        fs::create_dir_all(&resources)?;
        fs::write(resources.join(CATALOG_FILE), CATALOG)?;
        fs::write(root.join(CATALOG_FILE), b"invalid")?;
        let manifest = keel_host_manifest(&root)?;
        assert_eq!(manifest.catalog.components, ["View"]);
        assert_eq!(manifest.artifacts.len(), 2);
        Ok(())
    }

    #[test]
    fn ios_manifest_tracks_flat_bundle() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("Actrium.app");
        fs::create_dir(&root)?;
        fs::write(root.join("Actrium"), b"first")?;
        fs::write(root.join("Info.plist"), b"info")?;
        assert!(keel_host_manifest(&root).is_err());
        fs::write(root.join(CATALOG_FILE), CATALOG)?;
        let before = keel_host_manifest(&root)?;
        assert!(before.artifacts.contains_key("Actrium"));
        fs::write(root.join("Actrium"), b"second")?;
        let after = keel_host_manifest(&root)?;
        assert_ne!(before.build_digest(), after.build_digest());
        assert_eq!(before.catalog_digest(), after.catalog_digest());
        Ok(())
    }

    fn apk(path: &Path, catalog: &[u8]) -> anyhow::Result<()> {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(File::create(path)?);
        for (name, bytes) in [
            ("AndroidManifest.xml", b"manifest".as_slice()),
            ("assets/host-capability-catalog.json", catalog),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())?;
            zip.write_all(bytes)?;
        }
        zip.finish()?;
        Ok(())
    }

    #[test]
    fn android_manifest_tracks_whole_apk_independent_of_name() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("debug.apk");
        apk(&path, CATALOG)?;
        let before = keel_android_host_manifest(&path)?;
        let installed = temp.path().join("base.apk");
        fs::rename(path, &installed)?;
        let after = keel_android_host_manifest(&installed)?;
        assert_eq!(before.build_digest(), after.build_digest());
        assert_eq!(after.artifacts.len(), 1);
        let HostArtifact::File { sha256 } = &after.artifacts["base.apk"] else {
            anyhow::bail!("expected the APK file");
        };
        assert_eq!(*sha256, hex::encode(hash_bytes(&fs::read(&installed)?)));
        apk(&installed, &[b' '; 1024 * 1024 + 1])?;
        assert!(keel_android_host_manifest(&installed).is_err());
        apk(&installed, b"invalid")?;
        assert!(keel_android_host_manifest(&installed).is_err());
        Ok(())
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
