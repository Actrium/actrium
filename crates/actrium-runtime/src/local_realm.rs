//! Local Realm (`<installation-id>.actr.alt`) identity, persistent local
//! Realm records, local credential issuance, and embedded loopback signaling.
//!
//! A local Realm is bound to a single Actrium installation, uses no DNS, no
//! App Profile, and no external Actr Facility Provider. Front and Service Actrs
//! inside a local Realm still authenticate through locally signed credentials
//! and produce a [`VerifiedChannel`] for the standard `actrium.session.v1`
//! Attach and exclusive-lease protocol.

use std::{
    collections::HashMap,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use actr_protocol::uri::{ActrUri, ActrUriError, LOCAL_REALM_SUFFIX, parse_realm_name};
use actrium_core::{
    realm_link::{can_share_realm_link, open_realm_link},
    session::{MemberRole, VerifiedChannel},
};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand::RngCore;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use thiserror::Error;
use uuid::Uuid;

const BASE32_LOWER_ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
const INSTALLATION_FILE: &str = "installation.json";
const LOCAL_ROOT_KEY_REF: &str = "local-realm-root";
const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Error)]
pub enum LocalRealmError {
    #[error("URI error: {0}")]
    Uri(#[from] ActrUriError),
    #[error("Realm `{0}` is not a local Realm for this installation")]
    NotLocalRealm(String),
    #[error("local Realm `{0}` was not found")]
    RealmNotFound(String),
    #[error("local Realm `{0}` has been retired and cannot be reused")]
    RealmRetired(String),
    #[error("local Service `{0}` is offline")]
    ServiceOffline(String),
    #[error("credential verification failed: {0}")]
    InvalidCredential(String),
    #[error("key store error: {0}")]
    KeyStore(String),
    #[error("local Realm I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("local Realm JSON failed: {0}")]
    Json(#[from] serde_json::Error),
}

/// Abstract secret storage for local Realm signing keys and Service private
/// keys. Platform shells plug in macOS Keychain, Windows Credential Locker,
/// iOS Keychain, or Android Keystore; [`FileKeyStore`] is provided for tests
/// and desktop development.
pub trait LocalKeyStore: Send + Sync {
    fn get_or_create_signing_key(&self, key_ref: &str) -> Result<SigningKey, LocalRealmError>;
    fn get_signing_key(&self, key_ref: &str) -> Result<Option<SigningKey>, LocalRealmError>;
    fn delete_key(&self, key_ref: &str) -> Result<(), LocalRealmError>;
}

/// In-memory key store for unit tests.
#[derive(Default)]
pub struct InMemoryKeyStore {
    keys: Mutex<HashMap<String, [u8; 32]>>,
}

impl LocalKeyStore for InMemoryKeyStore {
    fn get_or_create_signing_key(&self, key_ref: &str) -> Result<SigningKey, LocalRealmError> {
        let mut guard = self
            .keys
            .lock()
            .map_err(|_| LocalRealmError::KeyStore("key store lock poisoned".into()))?;
        let bytes = guard.entry(key_ref.to_owned()).or_insert_with(|| {
            let mut secret = [0u8; 32];
            rand::rngs::OsRng.fill_bytes(&mut secret);
            secret
        });
        Ok(SigningKey::from_bytes(bytes))
    }

    fn get_signing_key(&self, key_ref: &str) -> Result<Option<SigningKey>, LocalRealmError> {
        let guard = self
            .keys
            .lock()
            .map_err(|_| LocalRealmError::KeyStore("key store lock poisoned".into()))?;
        Ok(guard.get(key_ref).map(SigningKey::from_bytes))
    }

    fn delete_key(&self, key_ref: &str) -> Result<(), LocalRealmError> {
        let mut guard = self
            .keys
            .lock()
            .map_err(|_| LocalRealmError::KeyStore("key store lock poisoned".into()))?;
        guard.remove(key_ref);
        Ok(())
    }
}

/// File-backed key store that writes 32-byte Ed25519 seeds with mode `0600` on
/// Unix platforms.
pub struct FileKeyStore {
    dir: PathBuf,
    lock: Mutex<()>,
}

impl FileKeyStore {
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, LocalRealmError> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        Ok(Self {
            dir,
            lock: Mutex::new(()),
        })
    }

    fn key_path(&self, key_ref: &str) -> PathBuf {
        let digest = hex_sha256(key_ref.as_bytes());
        self.dir.join(format!("{digest}.key"))
    }
}

impl LocalKeyStore for FileKeyStore {
    fn get_or_create_signing_key(&self, key_ref: &str) -> Result<SigningKey, LocalRealmError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| LocalRealmError::KeyStore("file key store lock poisoned".into()))?;
        let path = self.key_path(key_ref);
        if path.exists() {
            let bytes = fs::read(&path)?;
            let seed: [u8; 32] = bytes
                .try_into()
                .map_err(|_| LocalRealmError::KeyStore("corrupt Ed25519 key length".into()))?;
            return Ok(SigningKey::from_bytes(&seed));
        }
        let mut secret = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut secret);
        atomic_write_secret(&path, &secret)?;
        Ok(SigningKey::from_bytes(&secret))
    }

    fn get_signing_key(&self, key_ref: &str) -> Result<Option<SigningKey>, LocalRealmError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| LocalRealmError::KeyStore("file key store lock poisoned".into()))?;
        let path = self.key_path(key_ref);
        if !path.exists() {
            return Ok(None);
        }
        let bytes = fs::read(&path)?;
        let seed: [u8; 32] = bytes
            .try_into()
            .map_err(|_| LocalRealmError::KeyStore("corrupt Ed25519 key length".into()))?;
        Ok(Some(SigningKey::from_bytes(&seed)))
    }

    fn delete_key(&self, key_ref: &str) -> Result<(), LocalRealmError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| LocalRealmError::KeyStore("file key store lock poisoned".into()))?;
        let path = self.key_path(key_ref);
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.into()),
        }
    }
}

/// Persistent installation-scoped identity for local Realms
/// (`<installation-id>.actr.alt`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallationIdentity {
    pub schema_version: u32,
    pub installation_id: String,
    pub root_key_ref: String,
    pub root_public_key_hex: String,
    pub created_at_epoch_secs: u64,
}

impl InstallationIdentity {
    pub fn local_domain(&self) -> String {
        format!("{}{}", self.installation_id, LOCAL_REALM_SUFFIX)
    }

    pub fn realm_link(&self, realm_id: &str) -> String {
        format!("actr://{}/{realm_id}", self.local_domain())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalRealmStatus {
    Active,
    Retired,
}

/// Persisted record for one local Realm (one per local application instance).
/// Local Realms carry no App Profile and no Actr Facility Provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalRealmRecord {
    pub schema_version: u32,
    pub realm_id: String,
    pub realm_name: String,
    pub status: LocalRealmStatus,
    pub next_serial: u64,
    pub primary_service_actr_id: Option<String>,
    pub created_at_epoch_secs: u64,
    pub retired_at_epoch_secs: Option<u64>,
}

/// Claims signed by the installation's local Realm root key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalActrCredentialClaims {
    pub realm_name: String,
    pub actr_id: String,
    pub actr_type: String,
    pub actr_public_key_hex: String,
    pub member: String,
    pub client_key_id: String,
    pub role: MemberRole,
    pub issued_at_epoch_secs: u64,
    pub expires_at_epoch_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalActrCredential {
    pub claims: LocalActrCredentialClaims,
    pub signature_hex: String,
}

/// Persistent store for an installation's local Realms and local credential
/// issuance.
pub struct LocalRealmStore {
    root: PathBuf,
    identity: InstallationIdentity,
    key_store: Arc<dyn LocalKeyStore>,
    lock: Mutex<()>,
}

impl LocalRealmStore {
    pub fn open(
        root: impl Into<PathBuf>,
        key_store: Arc<dyn LocalKeyStore>,
    ) -> Result<Self, LocalRealmError> {
        Self::open_with_installation_id(root, key_store, None)
    }

    /// Open or initialize a local Realm store, optionally pinning an existing
    /// platform-persisted `installation_id` (e.g. from macOS
    /// `InstallationIdProvider`) so the shell and runtime share one identity.
    pub fn open_with_installation_id(
        root: impl Into<PathBuf>,
        key_store: Arc<dyn LocalKeyStore>,
        preferred_installation_id: Option<String>,
    ) -> Result<Self, LocalRealmError> {
        let root = root.into();
        let realms_dir = root.join("local-realms");
        fs::create_dir_all(&realms_dir)?;
        let identity_path = root.join(INSTALLATION_FILE);
        let identity = if let Some(existing) =
            read_optional_json::<InstallationIdentity>(&identity_path)?
        {
            validate_installation_id(&existing.installation_id)?;
            // Ensure the root signing key still matches the persisted public key.
            let signing_key = key_store
                .get_signing_key(&existing.root_key_ref)?
                .ok_or_else(|| {
                    LocalRealmError::KeyStore("missing installation local root signing key".into())
                })?;
            if hex_encode(&signing_key.verifying_key().to_bytes()) != existing.root_public_key_hex {
                return Err(LocalRealmError::KeyStore(
                    "installation local root key does not match persisted public key".into(),
                ));
            }
            existing
        } else {
            let installation_id = match preferred_installation_id {
                Some(id) => {
                    validate_installation_id(&id)?;
                    id
                }
                None => generate_installation_id(),
            };
            validate_installation_id(&installation_id)?;
            let signing_key = key_store.get_or_create_signing_key(LOCAL_ROOT_KEY_REF)?;
            let created = InstallationIdentity {
                schema_version: SCHEMA_VERSION,
                installation_id,
                root_key_ref: LOCAL_ROOT_KEY_REF.to_owned(),
                root_public_key_hex: hex_encode(&signing_key.verifying_key().to_bytes()),
                created_at_epoch_secs: now_epoch_secs(),
            };
            atomic_write_json(&identity_path, &created)?;
            created
        };

        Ok(Self {
            root,
            identity,
            key_store,
            lock: Mutex::new(()),
        })
    }

    pub fn identity(&self) -> &InstallationIdentity {
        &self.identity
    }

    pub fn installation_id(&self) -> &str {
        &self.identity.installation_id
    }

    pub fn local_domain(&self) -> String {
        self.identity.local_domain()
    }

    pub fn can_share_link(&self, input: &str) -> bool {
        can_share_realm_link(input)
    }

    fn realm_path(&self, realm_id: &str) -> PathBuf {
        self.root
            .join("local-realms")
            .join(format!("{realm_id}.json"))
    }

    /// Create a brand-new local Realm for a new local application instance.
    pub fn create_realm(&self) -> Result<LocalRealmRecord, LocalRealmError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| LocalRealmError::KeyStore("local realm lock poisoned".into()))?;
        for _ in 0..16 {
            let realm_id = generate_realm_id();
            let path = self.realm_path(&realm_id);
            if path.exists() {
                continue;
            }
            let realm_name = format!("{realm_id}@{}", self.identity.local_domain());
            parse_realm_name(&realm_name)?;
            let record = LocalRealmRecord {
                schema_version: SCHEMA_VERSION,
                realm_id,
                realm_name,
                status: LocalRealmStatus::Active,
                next_serial: 1,
                primary_service_actr_id: None,
                created_at_epoch_secs: now_epoch_secs(),
                retired_at_epoch_secs: None,
            };
            atomic_write_json(&path, &record)?;
            return Ok(record);
        }
        Err(LocalRealmError::KeyStore(
            "failed to allocate unique local realm_id".into(),
        ))
    }

    pub fn get_realm(&self, realm_id: &str) -> Result<LocalRealmRecord, LocalRealmError> {
        read_optional_json::<LocalRealmRecord>(&self.realm_path(realm_id))?
            .ok_or_else(|| LocalRealmError::RealmNotFound(realm_id.to_owned()))
    }

    /// Allocate a monotonically increasing, never-reused persistent `ActrId`
    /// inside an active local Realm (`<serial_hex>.<realm_id>@<installation-id>.actr.alt`).
    pub fn allocate_actr_id(&self, realm_id: &str) -> Result<String, LocalRealmError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| LocalRealmError::KeyStore("local realm lock poisoned".into()))?;
        let path = self.realm_path(realm_id);
        let mut record = read_optional_json::<LocalRealmRecord>(&path)?
            .ok_or_else(|| LocalRealmError::RealmNotFound(realm_id.to_owned()))?;
        if record.status != LocalRealmStatus::Active {
            return Err(LocalRealmError::RealmRetired(record.realm_name));
        }
        let serial = record.next_serial;
        record.next_serial = record
            .next_serial
            .checked_add(1)
            .ok_or_else(|| LocalRealmError::KeyStore("local Realm serial exhausted".into()))?;
        atomic_write_json(&path, &record)?;
        Ok(format!("{serial:x}.{}", record.realm_name))
    }

    pub fn bind_primary_service(
        &self,
        realm_id: &str,
        service_actr_id: &str,
    ) -> Result<LocalRealmRecord, LocalRealmError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| LocalRealmError::KeyStore("local realm lock poisoned".into()))?;
        let path = self.realm_path(realm_id);
        let mut record = read_optional_json::<LocalRealmRecord>(&path)?
            .ok_or_else(|| LocalRealmError::RealmNotFound(realm_id.to_owned()))?;
        if record.status != LocalRealmStatus::Active {
            return Err(LocalRealmError::RealmRetired(record.realm_name));
        }
        record.primary_service_actr_id = Some(service_actr_id.to_owned());
        atomic_write_json(&path, &record)?;
        Ok(record)
    }

    /// Permanently retire a local Realm. Retired RealmIds are never reused.
    pub fn retire_realm(&self, realm_id: &str) -> Result<LocalRealmRecord, LocalRealmError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| LocalRealmError::KeyStore("local realm lock poisoned".into()))?;
        let path = self.realm_path(realm_id);
        let mut record = read_optional_json::<LocalRealmRecord>(&path)?
            .ok_or_else(|| LocalRealmError::RealmNotFound(realm_id.to_owned()))?;
        record.status = LocalRealmStatus::Retired;
        record.retired_at_epoch_secs = Some(now_epoch_secs());
        atomic_write_json(&path, &record)?;
        Ok(record)
    }

    /// Resolve a Realm link strictly against this installation's local Realms.
    /// Rejects foreign `.actr.alt` links with `ActrUriError::LocalRealmForeign`
    /// and never performs DNS or network discovery.
    pub fn resolve_local_link(
        &self,
        input: &str,
    ) -> Result<(ActrUri, LocalRealmRecord), LocalRealmError> {
        let parsed = open_realm_link(
            input,
            self.installation_id(),
            |uri| Ok::<ActrUri, LocalRealmError>(uri.clone()),
            |uri| Err(LocalRealmError::NotLocalRealm(uri.domain().to_owned())),
        )?;
        let realm_id = parsed
            .realm_id()
            .ok_or_else(|| LocalRealmError::RealmNotFound(input.to_owned()))?;
        let record = self.get_realm(realm_id)?;
        if record.status != LocalRealmStatus::Active {
            return Err(LocalRealmError::RealmRetired(record.realm_name));
        }
        Ok((parsed, record))
    }

    /// Issue a locally signed Actr credential bound to a persistent Actr key
    /// stored in [`LocalKeyStore`].
    pub fn issue_local_credential(
        &self,
        realm_id: &str,
        actr_id: &str,
        actr_type: &str,
        role: MemberRole,
        ttl_secs: u64,
    ) -> Result<LocalActrCredential, LocalRealmError> {
        let record = self.get_realm(realm_id)?;
        if record.status != LocalRealmStatus::Active {
            return Err(LocalRealmError::RealmRetired(record.realm_name));
        }
        let expected_suffix = format!(".{}", record.realm_name);
        if !actr_id.ends_with(&expected_suffix) {
            return Err(LocalRealmError::InvalidCredential(format!(
                "ActrId `{actr_id}` does not belong to local Realm `{}`",
                record.realm_name
            )));
        }
        let actr_key_ref = format!("local-actr-key:{actr_id}");
        let actr_key = self.key_store.get_or_create_signing_key(&actr_key_ref)?;
        let root_key = self
            .key_store
            .get_signing_key(&self.identity.root_key_ref)?
            .ok_or_else(|| LocalRealmError::KeyStore("missing installation root key".into()))?;
        let now = now_epoch_secs();
        let claims = LocalActrCredentialClaims {
            realm_name: record.realm_name,
            actr_id: actr_id.to_owned(),
            actr_type: actr_type.to_owned(),
            actr_public_key_hex: hex_encode(&actr_key.verifying_key().to_bytes()),
            member: format!("local:{}", self.identity.installation_id),
            client_key_id: format!("local-client:{}", self.identity.installation_id),
            role,
            issued_at_epoch_secs: now,
            expires_at_epoch_secs: now.saturating_add(ttl_secs.max(1)),
        };
        let signing_bytes = credential_signing_bytes(&claims)?;
        let signature = root_key.sign(&signing_bytes);
        Ok(LocalActrCredential {
            claims,
            signature_hex: hex_encode(&signature.to_bytes()),
        })
    }

    pub fn revoke_actr_key(&self, actr_id: &str) -> Result<(), LocalRealmError> {
        self.key_store
            .delete_key(&format!("local-actr-key:{actr_id}"))
    }

    /// Verify a locally issued credential against this installation's root key,
    /// active Realm status, and current clock.
    pub fn verify_local_credential(
        &self,
        credential: &LocalActrCredential,
        expected_realm_name: &str,
        now_epoch_secs: u64,
    ) -> Result<(), LocalRealmError> {
        if credential.claims.realm_name != expected_realm_name {
            return Err(LocalRealmError::InvalidCredential(format!(
                "credential realm `{}` does not match `{expected_realm_name}`",
                credential.claims.realm_name
            )));
        }
        let realm_uri = parse_realm_name(expected_realm_name)?;
        if !realm_uri.is_local() || realm_uri.domain() != self.local_domain() {
            return Err(LocalRealmError::NotLocalRealm(
                expected_realm_name.to_owned(),
            ));
        }
        let realm_id = realm_uri
            .realm_id()
            .ok_or_else(|| LocalRealmError::RealmNotFound(expected_realm_name.to_owned()))?;
        let record = self.get_realm(realm_id)?;
        if record.status != LocalRealmStatus::Active {
            return Err(LocalRealmError::RealmRetired(record.realm_name));
        }
        if now_epoch_secs >= credential.claims.expires_at_epoch_secs {
            return Err(LocalRealmError::InvalidCredential(
                "local Actr credential expired".into(),
            ));
        }
        let expected_suffix = format!(".{expected_realm_name}");
        if !credential.claims.actr_id.ends_with(&expected_suffix) {
            return Err(LocalRealmError::InvalidCredential(
                "credential ActrId does not match its Realm".into(),
            ));
        }
        let pubkey_bytes = hex_decode_fixed::<32>(&self.identity.root_public_key_hex)
            .map_err(|_| LocalRealmError::InvalidCredential("corrupt root public key".into()))?;
        let verifying_key = VerifyingKey::from_bytes(&pubkey_bytes)
            .map_err(|_| LocalRealmError::InvalidCredential("invalid root verifying key".into()))?;
        let sig_bytes = hex_decode_fixed::<64>(&credential.signature_hex)
            .map_err(|_| LocalRealmError::InvalidCredential("malformed signature hex".into()))?;
        let signature = Signature::from_bytes(&sig_bytes);
        let signing_bytes = credential_signing_bytes(&credential.claims)?;
        verifying_key
            .verify(&signing_bytes, &signature)
            .map_err(|_| LocalRealmError::InvalidCredential("signature verification failed".into()))
    }
}

#[derive(Debug, Clone)]
struct OnlineLocalService {
    realm_name: String,
    service_actr_id: String,
    runtime_instance_id: String,
    credential: LocalActrCredential,
}

/// Embedded loopback signaling router for local Realms (`.actr.alt` only).
///
/// Never performs DNS lookups or external network calls, and establishes a
/// mutually authenticated [`VerifiedChannel`] between a local Front Actr and
/// a running local Service Actr in the same local Realm.
pub struct LocalEmbeddedSignaling {
    store: Arc<LocalRealmStore>,
    online_services: Mutex<HashMap<String, OnlineLocalService>>,
}

impl LocalEmbeddedSignaling {
    pub fn new(store: Arc<LocalRealmStore>) -> Self {
        Self {
            store,
            online_services: Mutex::new(HashMap::new()),
        }
    }

    /// Register a running local Service endpoint on the loopback signaling bus.
    pub fn register_service(
        &self,
        credential: LocalActrCredential,
        runtime_instance_id: String,
    ) -> Result<(), LocalRealmError> {
        let now = now_epoch_secs();
        self.store
            .verify_local_credential(&credential, &credential.claims.realm_name, now)?;
        let mut guard = self
            .online_services
            .lock()
            .map_err(|_| LocalRealmError::KeyStore("signaling lock poisoned".into()))?;
        guard.insert(
            credential.claims.actr_id.clone(),
            OnlineLocalService {
                realm_name: credential.claims.realm_name.clone(),
                service_actr_id: credential.claims.actr_id.clone(),
                runtime_instance_id,
                credential,
            },
        );
        Ok(())
    }

    pub fn unregister_service(&self, service_actr_id: &str) {
        if let Ok(mut guard) = self.online_services.lock() {
            guard.remove(service_actr_id);
        }
    }

    pub fn is_service_online(&self, service_actr_id: &str) -> bool {
        self.online_services
            .lock()
            .is_ok_and(|guard| guard.contains_key(service_actr_id))
    }

    /// Establish a mutually authenticated [`VerifiedChannel`] from a local
    /// Front Actr to an online local Service Actr in the same local Realm.
    ///
    /// Returns [`LocalRealmError::ServiceOffline`] when the target Service is
    /// not running; never falls back to type discovery or creates a replacement.
    pub fn connect_front(
        &self,
        front_credential: &LocalActrCredential,
        front_runtime_instance_id: &str,
        target_service_actr_id: &str,
    ) -> Result<VerifiedChannel, LocalRealmError> {
        let now = now_epoch_secs();
        let service = {
            let guard = self
                .online_services
                .lock()
                .map_err(|_| LocalRealmError::KeyStore("signaling lock poisoned".into()))?;
            guard
                .get(target_service_actr_id)
                .cloned()
                .ok_or_else(|| LocalRealmError::ServiceOffline(target_service_actr_id.to_owned()))?
        };
        // Both endpoints must hold valid credentials for the exact same active local Realm.
        self.store
            .verify_local_credential(&service.credential, &service.realm_name, now)?;
        self.store
            .verify_local_credential(front_credential, &service.realm_name, now)?;

        let channel_id = format!("local-ch-{}", Uuid::new_v4().simple());
        let mut hasher = Sha256::new();
        hasher.update(b"actrium-local-channel-v1:");
        hasher.update(channel_id.as_bytes());
        hasher.update(b":");
        hasher.update(service.realm_name.as_bytes());
        hasher.update(b":");
        hasher.update(front_credential.claims.actr_id.as_bytes());
        hasher.update(b":");
        hasher.update(service.service_actr_id.as_bytes());
        hasher.update(b":");
        hasher.update(front_credential.claims.actr_public_key_hex.as_bytes());
        hasher.update(b":");
        hasher.update(service.credential.claims.actr_public_key_hex.as_bytes());
        let transcript_digest = hasher.finalize().to_vec();

        let peer_actr_public_key =
            hex_decode_fixed::<32>(&front_credential.claims.actr_public_key_hex)
                .map_err(|_| {
                    LocalRealmError::InvalidCredential("malformed Front public key".into())
                })?
                .to_vec();
        let negotiation_digest =
            Sha256::digest(format!("local-realm:{}", service.realm_name).as_bytes()).to_vec();
        let peer_actr_state_digest = Sha256::digest(
            format!(
                "local-front-state:{}:{}",
                front_credential.claims.actr_id, front_runtime_instance_id
            )
            .as_bytes(),
        )
        .to_vec();

        Ok(VerifiedChannel {
            channel_id,
            channel_transcript_digest: transcript_digest,
            peer_actr_id: front_credential.claims.actr_id.clone(),
            peer_actr_type: front_credential.claims.actr_type.clone(),
            peer_member: front_credential.claims.member.clone(),
            peer_client_key: front_credential.claims.client_key_id.clone(),
            peer_role: front_credential.claims.role,
            peer_actr_public_key,
            peer_actr_state_digest,
            peer_credential_expires_at_epoch_secs: front_credential.claims.expires_at_epoch_secs,
            local_runtime_instance_id: service.runtime_instance_id,
            peer_runtime_instance_id: front_runtime_instance_id.to_owned(),
            negotiation_digest,
        })
    }
}

fn generate_installation_id() -> String {
    let mut bytes = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    encode_base32_lower(&bytes)
}

fn generate_realm_id() -> String {
    let mut bytes = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let encoded = encode_base32_lower(&bytes);
    encoded[..12].to_owned()
}

fn encode_base32_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity((bytes.len() * 8).div_ceil(5));
    let mut buffer: u32 = 0;
    let mut bits_in_buffer: u32 = 0;
    for &byte in bytes {
        buffer = (buffer << 8) | u32::from(byte);
        bits_in_buffer += 8;
        while bits_in_buffer >= 5 {
            bits_in_buffer -= 5;
            let idx = ((buffer >> bits_in_buffer) & 0x1f) as usize;
            out.push(BASE32_LOWER_ALPHABET[idx] as char);
        }
    }
    if bits_in_buffer > 0 {
        let idx = ((buffer << (5 - bits_in_buffer)) & 0x1f) as usize;
        out.push(BASE32_LOWER_ALPHABET[idx] as char);
    }
    out
}

fn validate_installation_id(id: &str) -> Result<(), LocalRealmError> {
    let domain = format!("{id}{LOCAL_REALM_SUFFIX}");
    let _uri: ActrUri = format!("actr://{domain}").parse()?;
    Ok(())
}

fn credential_signing_bytes(
    claims: &LocalActrCredentialClaims,
) -> Result<Vec<u8>, LocalRealmError> {
    let mut out = b"actrium-local-credential-v1:".to_vec();
    out.extend_from_slice(&serde_json::to_vec(claims)?);
    Ok(out)
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn hex_sha256(bytes: &[u8]) -> String {
    hex_encode(&Sha256::digest(bytes))
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn hex_decode_fixed<const N: usize>(hex: &str) -> Result<[u8; N], ()> {
    if hex.len() != N * 2 {
        return Err(());
    }
    let mut out = [0u8; N];
    for (i, chunk) in hex.as_bytes().chunks_exact(2).enumerate() {
        let s = std::str::from_utf8(chunk).map_err(|_| ())?;
        out[i] = u8::from_str_radix(s, 16).map_err(|_| ())?;
    }
    Ok(out)
}

fn read_optional_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, LocalRealmError> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.into()),
    }
}

fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), LocalRealmError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec_pretty(value)?;
    let tmp = path.with_extension(format!("tmp.{}", Uuid::new_v4().simple()));
    {
        let mut file = File::create(&tmp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

fn atomic_write_secret(path: &Path, bytes: &[u8]) -> Result<(), LocalRealmError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp.{}", Uuid::new_v4().simple()));
    {
        let mut file = File::create(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn installation_identity_persists_across_reopen_and_rejects_foreign_links() {
        let dir = TempDir::new().unwrap();
        let keys = Arc::new(FileKeyStore::open(dir.path().join("keys")).unwrap());
        let store1 = LocalRealmStore::open(dir.path(), keys.clone()).unwrap();
        let id1 = store1.installation_id().to_owned();
        assert_eq!(id1.len(), 26);

        let realm = store1.create_realm().unwrap();
        assert!(realm.realm_name.ends_with(&format!("@{id1}.actr.alt")));
        let link = store1.identity().realm_link(&realm.realm_id);
        assert!(!store1.can_share_link(&link));

        // Reopen preserves installation_id and local Realm records.
        let store2 = LocalRealmStore::open(dir.path(), keys).unwrap();
        assert_eq!(store2.installation_id(), id1);
        let (_, resolved) = store2.resolve_local_link(&link).unwrap();
        assert_eq!(resolved.realm_name, realm.realm_name);

        // Foreign local Realm link fails with LocalRealmForeign (AC-019).
        let foreign_id = if let Some(rest) = id1.strip_prefix('a') {
            format!("b{rest}")
        } else {
            format!("a{}", &id1[1..])
        };
        let foreign_link = format!("actr://{foreign_id}.actr.alt/{}", realm.realm_id);
        let err = store2.resolve_local_link(&foreign_link).unwrap_err();
        assert!(matches!(
            err,
            LocalRealmError::Uri(ActrUriError::LocalRealmForeign(_))
        ));
        assert!(!store2.can_share_link(&foreign_link));
    }

    #[test]
    fn embedded_signaling_authenticates_same_realm_and_rejects_offline_or_cross_realm() {
        let dir = TempDir::new().unwrap();
        let keys = Arc::new(InMemoryKeyStore::default());
        let store = Arc::new(LocalRealmStore::open(dir.path(), keys).unwrap());
        let signaling = LocalEmbeddedSignaling::new(store.clone());

        let realm_a = store.create_realm().unwrap();
        let realm_b = store.create_realm().unwrap();
        let svc_id = store.allocate_actr_id(&realm_a.realm_id).unwrap();
        let front_a_id = store.allocate_actr_id(&realm_a.realm_id).unwrap();
        let front_b_id = store.allocate_actr_id(&realm_b.realm_id).unwrap();
        assert_ne!(svc_id, front_a_id);

        let svc_cred = store
            .issue_local_credential(
                &realm_a.realm_id,
                &svc_id,
                "notes.example/team-notes@1.0.0",
                MemberRole::Owner,
                3600,
            )
            .unwrap();
        let front_a_cred = store
            .issue_local_credential(
                &realm_a.realm_id,
                &front_a_id,
                "notes.example/team-notes-front@1.0.0",
                MemberRole::Owner,
                3600,
            )
            .unwrap();
        let front_b_cred = store
            .issue_local_credential(
                &realm_b.realm_id,
                &front_b_id,
                "notes.example/team-notes-front@1.0.0",
                MemberRole::Owner,
                3600,
            )
            .unwrap();

        // Offline service fails explicitly (AC-003).
        let err = signaling
            .connect_front(&front_a_cred, "front-rt-1", &svc_id)
            .unwrap_err();
        assert!(matches!(err, LocalRealmError::ServiceOffline(_)));

        // Online service accepts same-Realm Front and produces a VerifiedChannel.
        signaling
            .register_service(svc_cred, "svc-rt-1".into())
            .unwrap();
        let channel = signaling
            .connect_front(&front_a_cred, "front-rt-1", &svc_id)
            .unwrap();
        assert_eq!(channel.peer_actr_id, front_a_id);
        assert_eq!(channel.local_runtime_instance_id, "svc-rt-1");
        assert_eq!(channel.peer_runtime_instance_id, "front-rt-1");

        // Cross-Realm Front is rejected even on the same installation.
        let cross_err = signaling
            .connect_front(&front_b_cred, "front-rt-2", &svc_id)
            .unwrap_err();
        assert!(matches!(cross_err, LocalRealmError::InvalidCredential(_)));

        // Retiring the Realm invalidates credentials and blocks new connections.
        store.retire_realm(&realm_a.realm_id).unwrap();
        let retired_err = signaling
            .connect_front(&front_a_cred, "front-rt-3", &svc_id)
            .unwrap_err();
        assert!(matches!(retired_err, LocalRealmError::RealmRetired(_)));
    }
}
