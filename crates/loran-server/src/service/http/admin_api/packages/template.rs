//! Resolve upload-only fields after the original inventory has been verified.

use std::{collections::BTreeSet, fs, path::Path};

use actr_pack::{
    ActrPackageManifest, DEFAULT_MAX_VERIFIED_ENTRY_BYTES, MAX_UNPACKED_BYTES,
    egress::PRIVACY_CONTRACT_PATH, release::validate_signing_payloads,
};
use actr_protocol::ActrType;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use toml::{Spanned, Table, Value};

use super::{
    ApiError, ReleaseSigner, bad_package, internal,
    upload::{Candidate, Input, MAX_MANIFEST_BYTES, check_manifest, invalid, too_large},
};

const LOCAL: &str = "$publisher";
const LOCK: &str = "manifest.lock.toml";

impl Input {
    pub(super) fn publisher(&self) -> Result<Option<&str>, ApiError> {
        let actr = self
            .fields
            .get("actr")
            .and_then(Value::as_table)
            .ok_or_else(|| invalid("Missing [actr] in manifest.toml."))?;
        match actr.get("publisher") {
            None => Ok(None),
            Some(Value::String(name)) if name == LOCAL => Ok(None),
            Some(Value::String(name)) => Ok(Some(name)),
            _ => Err(invalid("Invalid actr.publisher.")),
        }
    }

    pub(super) fn resolve(
        mut self,
        signer: &ReleaseSigner,
        directory: &Path,
    ) -> Result<(Candidate, Vec<String>), ApiError> {
        let mut changes = Vec::new();
        let local = self.resolve_manifest(signer, &mut changes)?;
        let document = if changes.is_empty() {
            self.document
        } else {
            toml::to_string(&self.fields)
                .map_err(internal)?
                .into_bytes()
        };
        let mut candidate = check_manifest(document)?;
        let manifest = &mut candidate.manifest;
        if manifest.files != self.files {
            return Err(invalid(
                "File inventory changed while resolving the manifest.",
            ));
        }
        for (alias, dep) in &manifest.dependencies {
            ActrType::from_string_repr(&format!("{}@0.0.0", dep.actr))
                .map_err(|_| invalid(format!("Invalid dependencies.{alias}.actr.")))?;
            semver::VersionReq::parse(&dep.version)
                .map_err(|_| invalid(format!("Invalid dependencies.{alias}.version.")))?;
        }

        let release = manifest.actr_type();
        let publisher = &signer.publisher;
        let mut identities = BTreeSet::from([release.clone()]);
        let lock_changed = edit_file(manifest, directory, LOCK, "lock", &mut changes, |source| {
            lock_edits(source, publisher, local, &mut identities)
        })?;
        let privacy_changed = edit_file(
            manifest,
            directory,
            PRIVACY_CONTRACT_PATH,
            "contract",
            &mut changes,
            |source| privacy_edits(source, publisher, &release, &identities),
        )?;
        if lock_changed || privacy_changed {
            candidate.document = manifest.to_toml().map_err(bad_package)?.into_bytes();
        }
        if candidate.document.len() > MAX_MANIFEST_BYTES {
            return Err(too_large());
        }
        validate_signing_payloads(manifest, directory, MAX_UNPACKED_BYTES).map_err(bad_package)?;
        Ok((candidate, changes))
    }

    fn resolve_manifest(
        &mut self,
        signer: &ReleaseSigner,
        changes: &mut Vec<String>,
    ) -> Result<BTreeSet<String>, ApiError> {
        let publisher = &signer.publisher;
        if let Some(fixed) = self.publisher()? {
            if fixed != publisher {
                return Err(invalid(
                    "The selected Publisher differs from manifest.toml.",
                ));
            }
        } else {
            self.fields
                .get_mut("actr")
                .and_then(Value::as_table_mut)
                .ok_or_else(|| invalid("Missing [actr] in manifest.toml."))?
                .insert("publisher".into(), Value::String(publisher.clone()));
            changes.push(format!("actr.publisher = {publisher}"));
        }
        let signature = self
            .fields
            .entry("signature")
            .or_insert_with(|| Value::Table(Table::new()))
            .as_table_mut()
            .ok_or_else(|| invalid("Invalid [signature]."))?;
        for (name, value) in [
            ("algorithm", "ed25519"),
            ("key-id", signer.signing_key_id.as_str()),
        ] {
            match signature.get(name) {
                Some(field) if field.as_str() == Some(value) => {}
                Some(_) => {
                    return Err(invalid(format!(
                        "signature.{name} does not match the configured release signer."
                    )));
                }
                None => {
                    signature.insert(name.into(), Value::String(value.into()));
                    changes.push(format!("signature.{name} = {value}"));
                }
            }
        }

        let mut local = BTreeSet::new();
        if let Some(deps) = self
            .fields
            .get_mut("dependencies")
            .and_then(Value::as_table_mut)
        {
            for (alias, dep) in deps {
                let Some(field) = dep.get_mut("actr") else {
                    continue;
                };
                let Some(value) = field.as_str() else {
                    continue;
                };
                if let Some(resolved) = resolve_reference(value, publisher) {
                    changes.push(format!("dependencies.{alias}.actr = {resolved}"));
                    local.insert(alias.clone());
                    *field = Value::String(resolved);
                }
            }
        }
        Ok(local)
    }
}

fn lock_edits(
    source: &str,
    publisher: &str,
    mut local: BTreeSet<String>,
    identities: &mut BTreeSet<String>,
) -> Result<Vec<Edit>, ApiError> {
    let lock: Lock = parse(source, LOCK)?;
    let mut edits = Vec::new();
    for entry in lock.dependency {
        let alias = entry.alias;
        let resolved = resolve_reference(entry.actr_type.get_ref(), publisher);
        if local.remove(&alias) != resolved.is_some() {
            return Err(invalid(format!(
                "Inconsistent local Publisher markers for {alias}."
            )));
        }
        if let Some(value) = resolved {
            identities.insert(value.clone());
            edits.push((
                entry.actr_type,
                format!("dependency.{alias}.actr_type"),
                value,
            ));
        }
    }
    if let Some(alias) = local.first() {
        return Err(invalid(format!(
            "Local dependency {alias} requires a matching lock entry."
        )));
    }
    Ok(edits)
}

fn privacy_edits(
    source: &str,
    publisher: &str,
    release: &str,
    identities: &BTreeSet<String>,
) -> Result<Vec<Edit>, ApiError> {
    let doc: PrivacyDocument = parse(source, PRIVACY_CONTRACT_PATH)?;
    let contract = doc.privacy_contract;
    let mut edits = Vec::new();
    if let Some(value) = resolve_reference(contract.release_id.get_ref(), publisher) {
        if value != release {
            return Err(invalid(
                "Privacy Contract release_id differs from this release.",
            ));
        }
        edits.push((contract.release_id, "release_id".into(), value));
    }
    if let Some(id) = contract.contract_id
        && let Some(value) = resolve_reference(id.get_ref(), publisher)
    {
        if value.split('#').next() != Some(release) {
            return Err(invalid(
                "Privacy Contract contract_id differs from this release.",
            ));
        }
        edits.push((id, "contract_id".into(), value));
    }
    for role in contract.actr_role {
        if let Some(id) = role.actr_type
            && let Some(value) = resolve_reference(id.get_ref(), publisher)
        {
            if !identities.contains(&value) {
                return Err(invalid(format!(
                    "Unknown local identity for role {}.",
                    role.role
                )));
            }
            edits.push((id, format!("actr_role.{}.actr_type", role.role), value));
        }
    }
    Ok(edits)
}

fn resolve_reference(value: &str, publisher: &str) -> Option<String> {
    let (prefix, rest) = value.split_once('/')?;
    (prefix == LOCAL).then(|| format!("{publisher}/{rest}"))
}

#[derive(Deserialize)]
struct Lock {
    #[serde(default)]
    dependency: Vec<Dependency>,
}

#[derive(Deserialize)]
struct Dependency {
    alias: String,
    actr_type: Spanned<String>,
}

#[derive(Deserialize)]
struct PrivacyDocument {
    privacy_contract: Contract,
}

#[derive(Deserialize)]
struct Contract {
    release_id: Spanned<String>,
    contract_id: Option<Spanned<String>>,
    #[serde(default)]
    actr_role: Vec<Role>,
}

#[derive(Deserialize)]
struct Role {
    role: String,
    actr_type: Option<Spanned<String>>,
}

fn parse<T: serde::de::DeserializeOwned>(source: &str, path: &str) -> Result<T, ApiError> {
    toml::from_str(source).map_err(|cause| invalid(format!("Invalid {path}: {cause}")))
}

type Edit = (Spanned<String>, String, String);

/// Edit only the parsed TOML string tokens. Keep all unrelated bytes, including
/// comments, third-party references and network destinations, intact.
fn edit_file(
    manifest: &mut ActrPackageManifest,
    directory: &Path,
    path: &str,
    role: &str,
    changes: &mut Vec<String>,
    edits: impl FnOnce(&str) -> Result<Vec<Edit>, ApiError>,
) -> Result<bool, ApiError> {
    let Some(entry) = manifest.files.iter_mut().find(|file| file.path == path) else {
        return Ok(false);
    };
    if entry.role != role {
        return Err(invalid(format!("{path} must have role {role}.")));
    }
    if entry.size > DEFAULT_MAX_VERIFIED_ENTRY_BYTES as u64 {
        return Err(too_large());
    }
    let target = directory.join(path);
    let source = fs::read_to_string(&target)
        .map_err(|_| invalid(format!("Cannot read {path} as UTF-8.")))?;
    if source.len() as u64 != entry.size
        || !hex::encode(Sha256::digest(source.as_bytes())).eq_ignore_ascii_case(&entry.sha256)
    {
        return Err(invalid(format!("{path} changed after upload.")));
    }
    let mut edits = edits(&source)?;
    if edits.is_empty() {
        return Ok(false);
    }
    edits.sort_by_key(|(field, _, _)| field.span().start);
    let mut result = String::with_capacity(source.len());
    let mut position = 0;
    for (field, name, value) in edits {
        let span = field.span();
        result.push_str(&source[position..span.start]);
        result.push_str(&Value::String(value.clone()).to_string());
        position = span.end;
        if result.len() > DEFAULT_MAX_VERIFIED_ENTRY_BYTES {
            return Err(too_large());
        }
        changes.push(format!("{path} · {name} = {value}"));
    }
    result.push_str(&source[position..]);
    entry.size = result.len() as u64;
    entry.sha256 = hex::encode(Sha256::digest(result.as_bytes()));
    fs::write(target, result).map_err(internal)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::http::admin_api::packages::upload::inventory;

    const LOCK_INPUT: &str = r#"[metadata]
version = 2
generated_at = "2026-01-01T00:00:00Z"
[[dependency]]
name = "echo"
alias = "local"
actr_type = "$publisher/echo@1.0.1"
fingerprint = "service_semantic:echo"
cached_at = "2026-01-01T00:00:00Z"
files = [{path = "echo.proto", fingerprint = "semantic:echo"}]
[[dependency]]
name = "echo"
alias = "external"
actr_type = "other.example/echo@1.0.1"
fingerprint = "service_semantic:third-party"
cached_at = "2026-01-01T00:00:00Z"
files = [{path = "other.proto", fingerprint = "semantic:other"}]
"#;

    const PRIVACY: &str = r#"[privacy_contract]
schema_version = 2
release_id = "$publisher/app@1.0.0"
contract_id = "$publisher/app@1.0.0#privacy"
[[privacy_contract.actr_role]]
role = "own"
actr_type = "$publisher/app@1.0.0"
[[privacy_contract.actr_role]]
role = "other"
actr_type = "other.example/echo@1.0.1"
[[privacy_contract.terminal]]
alias = "weather"
source = "other"
url = "https://other.example/$publisher/echo"
method = "GET"
required = false
data_classes = ["public"]
"#;

    fn resolve(
        dir: &Path,
        lock: &str,
        privacy: &str,
    ) -> Result<(Candidate, Vec<String>), ApiError> {
        let mut document = r#"format = "actr-package/2"
[actr]
name = "app"
version = "1.0.0"
[workload]
profile = "actr.native/1"
entry = "binary"
[host]
profile = "actr.host/1"
api = "^1.0.0"
required-capabilities = ["storage"]
[dependencies.local]
actr = "$publisher/echo"
version = "^1.0"
required = true
[dependencies.external]
actr = "other.example/echo"
version = "=1.0.1"
required = true
"#
        .to_owned();
        fs::create_dir_all(dir.join("contracts")).unwrap();
        for (path, role, data) in [
            ("binary", "workload", "bytes $publisher/echo"),
            (LOCK, "lock", lock),
            (PRIVACY_CONTRACT_PATH, "contract", privacy),
        ] {
            fs::write(dir.join(path), data).unwrap();
            document.push_str(&format!(
                r#"[[files]]
path = "{path}"
role = "{role}"
media-type = "application/octet-stream"
size = {}
sha256 = "{:x}"
"#,
                data.len(),
                Sha256::digest(data)
            ));
        }
        let signer = ReleaseSigner {
            publisher: "a.example".into(),
            signing_key_id: "actr-pub-0123456789abcdef".into(),
        };
        inventory(document.into_bytes())?.resolve(&signer, dir)
    }

    #[test]
    fn only_explicit_identity_fields_and_their_file_digests_change() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let (candidate, changes) = resolve(dir, LOCK_INPUT, PRIVACY).unwrap();
        let manifest =
            ActrPackageManifest::from_toml(std::str::from_utf8(&candidate.document).unwrap())
                .unwrap();
        assert_eq!(manifest.dependencies["local"].actr, "a.example/echo");
        assert_eq!(manifest.dependencies["local"].version, "^1.0");
        assert_eq!(manifest.dependencies["external"].actr, "other.example/echo");
        assert_eq!(manifest.host.required_capabilities, ["storage"]);
        assert_eq!(
            fs::read_to_string(dir.join(LOCK)).unwrap(),
            LOCK_INPUT.replacen("$publisher/echo@", "a.example/echo@", 1)
        );
        assert_eq!(
            fs::read_to_string(dir.join(PRIVACY_CONTRACT_PATH)).unwrap(),
            PRIVACY.replace("$publisher/app@", "a.example/app@")
        );
        assert_eq!(
            fs::read_to_string(dir.join("binary")).unwrap(),
            "bytes $publisher/echo"
        );
        assert!(changes.iter().any(|field| field.contains("contract_id")));
        for file in manifest.files {
            let data = fs::read(dir.join(file.path)).unwrap();
            assert_eq!(file.size, data.len() as u64);
            assert_eq!(file.sha256, hex::encode(Sha256::digest(data)));
        }
    }

    #[test]
    fn inconsistent_or_ambiguous_identifiers_are_rejected() {
        let temp = tempfile::tempdir().unwrap();
        for lock in [
            LOCK_INPUT.replace("$publisher/echo", "a.example/echo"),
            LOCK_INPUT.replace("$publisher/echo", "$publisher/wrong"),
            LOCK_INPUT.replace("@1.0.1", "@2.0.0"),
            LOCK_INPUT.replace("alias = \"external\"", "alias = \"local\""),
            LOCK_INPUT.replace("other.example/", "$publisher/"),
        ] {
            assert!(resolve(temp.path(), &lock, PRIVACY).is_err());
        }
        assert!(
            resolve(
                temp.path(),
                LOCK_INPUT,
                &PRIVACY.replace("other.example/echo", "$publisher/unknown")
            )
            .is_err()
        );
    }
}
