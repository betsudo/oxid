// SPDX-License-Identifier: Apache-2.0

//! Approval authority cannot cross the JSON storage boundary. This test host
//! already owns serde; the application core remains dependency-free.
//!
//! ```
//! use oxid_wallet_application::{WalletApprovalCapability, SignDataApproval};
//! fn serde_control<T: serde::Serialize + serde::de::DeserializeOwned>() {}
//! serde_control::<String>();
//! fn capability_type_is_available(_: Option<WalletApprovalCapability<SignDataApproval>>) {}
//! capability_type_is_available(None);
//! ```
//!
//! ```compile_fail,E0277
//! use oxid_wallet_application::{WalletApprovalCapability, SignDataApproval};
//! fn needs_serialize<T: serde::Serialize>() {}
//! needs_serialize::<WalletApprovalCapability<SignDataApproval>>();
//! ```
//!
//! ```compile_fail,E0277
//! use oxid_wallet_application::{WalletApprovalCapability, SignDataApproval};
//! fn needs_deserialize<T: serde::de::DeserializeOwned>() {}
//! needs_deserialize::<WalletApprovalCapability<SignDataApproval>>();
//! ```

#![deny(unsafe_code)]

use std::{
    collections::BTreeSet,
    env, fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[cfg(not(target_os = "android"))]
use directories::ProjectDirs;
use oxid_adapter_store_atomic as store_atomic;
use oxid_foundation::UnixTimestampMillis;
use oxid_wallet_application::{
    WalletAccountAssociation, WalletBackupReceiptRepository, WalletDustRegistrationRecoveryRecord,
    WalletDustRegistrationRecoveryStore, WalletDustRegistrationRecoveryStoreError,
    WalletDustRegistrationRecoveryStoreProvider, WalletProfileAssociationRepository,
    WalletProfileAssociationRepositoryError, WalletProfileAssociations, WalletProfileRepository,
    WalletProfileRepositoryError,
};
use oxid_wallet_domain::{ChainNetworkId, ProfileName, WalletProfile, WalletProfileId};
use serde::{Deserialize, Serialize};

const SCHEMA_VERSION: u32 = 3;
const LEGACY_SCHEMA_VERSION: u32 = 1;
const ASSOCIATION_SCHEMA_VERSION: u32 = 2;
const MAX_PROFILE_COUNT: usize = 128;
const MAX_STORE_BYTES: u64 = 1024 * 1024;
const STORE_FILE_NAME: &str = "wallet-profiles.json";
const DUST_REGISTRATION_RECOVERY_FILE_NAME: &str = "wallet-dust-registration-recovery.bin";
const MAX_DUST_REGISTRATION_RECOVERY_BYTES: usize = 4096;

/// Owner-private persistence colocated with one JSON profile repository.
struct JsonWalletDustRegistrationRecoveryStore {
    path: Option<PathBuf>,
    access: Arc<Mutex<()>>,
}

impl JsonWalletDustRegistrationRecoveryStore {
    fn path(&self) -> Result<&Path, WalletDustRegistrationRecoveryStoreError> {
        self.path
            .as_deref()
            .ok_or(WalletDustRegistrationRecoveryStoreError::Unavailable)
    }

    fn validate_parent(&self) -> Result<(), WalletDustRegistrationRecoveryStoreError> {
        let parent = self
            .path()?
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .ok_or(WalletDustRegistrationRecoveryStoreError::Unavailable)?;
        store_atomic::reject_non_private_directory(parent).map_err(map_recovery_store_error)
    }
}

impl WalletDustRegistrationRecoveryStore for JsonWalletDustRegistrationRecoveryStore {
    fn save(
        &self,
        record: WalletDustRegistrationRecoveryRecord,
    ) -> Result<(), WalletDustRegistrationRecoveryStoreError> {
        let _access = self
            .access
            .lock()
            .map_err(|_| WalletDustRegistrationRecoveryStoreError::Unavailable)?;
        let bytes = record
            .encode()
            .map_err(|_| WalletDustRegistrationRecoveryStoreError::Corrupt)?;
        if bytes.len() > MAX_DUST_REGISTRATION_RECOVERY_BYTES {
            return Err(WalletDustRegistrationRecoveryStoreError::Corrupt);
        }
        store_atomic::write_owner_private(self.path()?, &bytes).map_err(map_recovery_store_error)
    }

    fn load(
        &self,
    ) -> Result<
        Option<WalletDustRegistrationRecoveryRecord>,
        WalletDustRegistrationRecoveryStoreError,
    > {
        let _access = self
            .access
            .lock()
            .map_err(|_| WalletDustRegistrationRecoveryStoreError::Unavailable)?;
        self.validate_parent()?;
        store_atomic::read_owner_private_bounded(self.path()?, MAX_DUST_REGISTRATION_RECOVERY_BYTES)
            .map_err(map_recovery_store_error)?
            .map(|bytes| {
                WalletDustRegistrationRecoveryRecord::decode(&bytes)
                    .map_err(|_| WalletDustRegistrationRecoveryStoreError::Corrupt)
            })
            .transpose()
    }

    fn clear(&self) -> Result<(), WalletDustRegistrationRecoveryStoreError> {
        let _access = self
            .access
            .lock()
            .map_err(|_| WalletDustRegistrationRecoveryStoreError::Unavailable)?;
        self.validate_parent()?;
        let path = self.path()?;
        if store_atomic::read_owner_private_bounded(path, MAX_DUST_REGISTRATION_RECOVERY_BYTES)
            .map_err(map_recovery_store_error)?
            .is_none()
        {
            return Ok(());
        }
        fs::remove_file(path).map_err(|_| WalletDustRegistrationRecoveryStoreError::Unavailable)
    }
}

const fn map_recovery_store_error(
    error: store_atomic::AtomicStoreError,
) -> WalletDustRegistrationRecoveryStoreError {
    match error {
        store_atomic::AtomicStoreError::Integrity => {
            WalletDustRegistrationRecoveryStoreError::Integrity
        }
        store_atomic::AtomicStoreError::Unavailable => {
            WalletDustRegistrationRecoveryStoreError::Unavailable
        }
    }
}

/// JSON persistence for public profile labels and active selection.
///
/// This adapter must never be extended to contain seeds, private keys,
/// credentials, or recovery material. Those require protected platform ports.
pub struct JsonWalletProfileRepository {
    path: Option<PathBuf>,
    access: Mutex<()>,
    recovery_access: Arc<Mutex<()>>,
}

impl JsonWalletProfileRepository {
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: Some(path.into()),
            access: Mutex::new(()),
            recovery_access: Arc::new(Mutex::new(())),
        }
    }

    /// Uses an explicit override or a platform-conventional durable
    /// application data directory. Failure to resolve one is retained as an
    /// unavailable repository rather than silently selecting temporary storage.
    #[must_use]
    pub fn at_default_location() -> Self {
        let path = env::var_os("OXID_PROFILE_STORE_PATH")
            .map(PathBuf::from)
            .or_else(default_store_path);

        Self {
            path,
            access: Mutex::new(()),
            recovery_access: Arc::new(Mutex::new(())),
        }
    }

    /// Uses the app's platform-owned data location without an environment
    /// override. Production compositions can scope sibling stores from here.
    #[must_use]
    pub fn at_platform_location() -> Self {
        Self {
            path: default_store_path(),
            access: Mutex::new(()),
            recovery_access: Arc::new(Mutex::new(())),
        }
    }

    /// Returns the resolved public-profile store path so the composition root
    /// can colocate other independently bounded public metadata stores.
    #[must_use]
    pub fn configured_path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    fn path(&self) -> Result<&Path, WalletProfileRepositoryError> {
        self.path
            .as_deref()
            .ok_or(WalletProfileRepositoryError::Unavailable)
    }

    fn recovery_path(&self) -> Result<PathBuf, WalletDustRegistrationRecoveryStoreError> {
        self.path
            .as_deref()
            .and_then(Path::parent)
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(|parent| parent.join(DUST_REGISTRATION_RECOVERY_FILE_NAME))
            .ok_or(WalletDustRegistrationRecoveryStoreError::Unavailable)
    }

    fn load_document(&self) -> Result<StoreDocument, WalletProfileRepositoryError> {
        let path = self.path()?;
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .ok_or(WalletProfileRepositoryError::Unavailable)?;
        store_atomic::reject_non_private_directory(parent).map_err(map_store_error)?;
        let max_bytes = usize::try_from(MAX_STORE_BYTES).unwrap_or(usize::MAX);
        let Some(bytes) =
            store_atomic::read_owner_private_bounded(path, max_bytes).map_err(map_store_error)?
        else {
            return Ok(StoreDocument::default());
        };
        let mut document: StoreDocument = serde_json::from_slice(&bytes)
            .map_err(|_| WalletProfileRepositoryError::Unavailable)?;
        validate_document(&document)?;
        if document.schema_version != SCHEMA_VERSION {
            document.schema_version = SCHEMA_VERSION;
        }

        Ok(document)
    }

    fn save_document(&self, document: &StoreDocument) -> Result<(), WalletProfileRepositoryError> {
        let path = self.path()?;
        let bytes = encode_document(document)?;
        store_atomic::write_owner_private(path, &bytes).map_err(map_store_error)
    }

    /// Links existing public profile metadata into a new, empty store. A
    /// populated destination always wins, including a concurrent first write.
    pub fn create_with_active_profile(
        &self,
        profile: &WalletProfile,
        associations: &WalletProfileAssociations,
    ) -> Result<bool, WalletProfileRepositoryError> {
        let _guard = self
            .access
            .lock()
            .map_err(|_| WalletProfileRepositoryError::Unavailable)?;
        let document = StoreDocument {
            profiles: vec![ProfileRecord::from(profile)],
            active_profile_id: Some(profile.id().as_str().to_owned()),
            account_associations: vec![AssociationRecord::from_domain(profile.id(), associations)],
            ..StoreDocument::default()
        };
        let bytes = encode_document(&document)?;
        store_atomic::create_owner_private(self.path()?, &bytes).map_err(map_store_error)
    }
}

fn encode_document(document: &StoreDocument) -> Result<Vec<u8>, WalletProfileRepositoryError> {
    validate_document(document)?;
    let bytes = serde_json::to_vec_pretty(document)
        .map_err(|_| WalletProfileRepositoryError::Unavailable)?;
    if bytes.len() as u64 > MAX_STORE_BYTES {
        return Err(WalletProfileRepositoryError::Unavailable);
    }
    Ok(bytes)
}

const fn map_store_error(_: store_atomic::AtomicStoreError) -> WalletProfileRepositoryError {
    WalletProfileRepositoryError::Unavailable
}

/// Canonical, bounded public profile/association snapshot used only inside the
/// authenticated wallet backup adapter.
pub fn encode_portable_profile_snapshot(
    profile: &WalletProfile,
    associations: Option<&WalletProfileAssociations>,
) -> Result<Vec<u8>, WalletProfileRepositoryError> {
    let snapshot = PortableProfileSnapshot {
        schema_version: 1,
        profile: ProfileRecord::from(profile),
        account_associations: associations
            .map(|value| AssociationRecord::from_domain(profile.id(), value)),
    };
    let bytes =
        serde_json::to_vec(&snapshot).map_err(|_| WalletProfileRepositoryError::Unavailable)?;
    if bytes.len() as u64 > MAX_STORE_BYTES {
        return Err(WalletProfileRepositoryError::Unavailable);
    }
    Ok(bytes)
}

/// Strictly decodes the authenticated public profile/association section.
pub fn decode_portable_profile_snapshot(
    bytes: &[u8],
) -> Result<(WalletProfile, Option<WalletProfileAssociations>), WalletProfileRepositoryError> {
    if bytes.is_empty() || bytes.len() as u64 > MAX_STORE_BYTES {
        return Err(WalletProfileRepositoryError::Unavailable);
    }
    let snapshot: PortableProfileSnapshot =
        serde_json::from_slice(bytes).map_err(|_| WalletProfileRepositoryError::Unavailable)?;
    if snapshot.schema_version != 1 {
        return Err(WalletProfileRepositoryError::Unavailable);
    }
    let profile = profile_from_record(&snapshot.profile)?;
    let associations = snapshot
        .account_associations
        .as_ref()
        .map(AssociationRecord::to_domain)
        .transpose()
        .map_err(|_| WalletProfileRepositoryError::Unavailable)?;
    if snapshot
        .account_associations
        .as_ref()
        .is_some_and(|record| record.profile_id != profile.id().as_str())
    {
        return Err(WalletProfileRepositoryError::Unavailable);
    }
    Ok((profile, associations))
}

#[cfg(not(target_os = "android"))]
fn default_store_path() -> Option<PathBuf> {
    ProjectDirs::from("io", "medianox", "oxid")
        .map(|directories| directories.data_local_dir().join(STORE_FILE_NAME))
}

#[cfg(target_os = "android")]
#[allow(unsafe_code)]
fn default_store_path() -> Option<PathBuf> {
    use jni::{
        JavaVM,
        objects::{JObject, JString},
    };

    let android_context = std::panic::catch_unwind(ndk_context::android_context).ok()?;

    // SAFETY: `ndk-context` is initialized by Dioxus/Tao before application
    // `main` and guarantees that `vm()` is the process JavaVM pointer.
    let java_vm = unsafe { JavaVM::from_raw(android_context.vm().cast()) }.ok()?;
    let mut environment = java_vm.attach_current_thread().ok()?;

    // SAFETY: `ndk-context` guarantees that `context()` remains a valid Android
    // Context reference while the activity is alive. This wrapper is scoped to
    // the attached JNI frame and does not delete or retain the reference.
    let context = unsafe { JObject::from_raw(android_context.context().cast()) };
    let files_directory = environment
        .call_method(&context, "getFilesDir", "()Ljava/io/File;", &[])
        .ok()?
        .l()
        .ok()?;
    if files_directory.is_null() {
        return None;
    }
    let absolute_path = environment
        .call_method(
            files_directory,
            "getAbsolutePath",
            "()Ljava/lang/String;",
            &[],
        )
        .ok()?
        .l()
        .ok()?;
    if absolute_path.is_null() {
        return None;
    }
    let absolute_path = JString::from(absolute_path);
    let absolute_path: String = environment.get_string(&absolute_path).ok()?.into();

    Some(
        PathBuf::from(absolute_path)
            .join("oxid")
            .join(STORE_FILE_NAME),
    )
}

impl WalletDustRegistrationRecoveryStoreProvider for JsonWalletProfileRepository {
    fn wallet_dust_registration_recovery_store(
        &self,
    ) -> Arc<dyn WalletDustRegistrationRecoveryStore> {
        Arc::new(JsonWalletDustRegistrationRecoveryStore {
            path: self.recovery_path().ok(),
            access: Arc::clone(&self.recovery_access),
        })
    }
}

impl WalletProfileRepository for JsonWalletProfileRepository {
    fn save(&self, profile: WalletProfile) -> Result<(), WalletProfileRepositoryError> {
        let _guard = self
            .access
            .lock()
            .map_err(|_| WalletProfileRepositoryError::Unavailable)?;
        let mut document = self.load_document()?;
        if document
            .profiles
            .iter()
            .any(|stored| stored.id == profile.id().as_str())
        {
            return Err(WalletProfileRepositoryError::Conflict);
        }
        if document.profiles.len() >= MAX_PROFILE_COUNT {
            return Err(WalletProfileRepositoryError::Unavailable);
        }

        document.profiles.push(ProfileRecord::from(&profile));
        self.save_document(&document)
    }

    fn list(&self) -> Result<Vec<WalletProfile>, WalletProfileRepositoryError> {
        let _guard = self
            .access
            .lock()
            .map_err(|_| WalletProfileRepositoryError::Unavailable)?;
        profiles_from_document(&self.load_document()?)
    }

    fn remove(&self, id: &WalletProfileId) -> Result<(), WalletProfileRepositoryError> {
        let _guard = self
            .access
            .lock()
            .map_err(|_| WalletProfileRepositoryError::Unavailable)?;
        let mut document = self.load_document()?;
        let before = document.profiles.len();
        document
            .profiles
            .retain(|profile| profile.id != id.as_str());
        if document.profiles.len() == before {
            return Err(WalletProfileRepositoryError::NotFound);
        }
        document
            .account_associations
            .retain(|record| record.profile_id != id.as_str());
        document
            .complete_backup_receipts
            .retain(|record| record.profile_id != id.as_str());
        if document.active_profile_id.as_deref() == Some(id.as_str()) {
            document.active_profile_id = None;
        }
        self.save_document(&document)
    }

    fn set_active(
        &self,
        id: &WalletProfileId,
    ) -> Result<WalletProfile, WalletProfileRepositoryError> {
        let _guard = self
            .access
            .lock()
            .map_err(|_| WalletProfileRepositoryError::Unavailable)?;
        let mut document = self.load_document()?;
        let profile = profiles_from_document(&document)?
            .into_iter()
            .find(|profile| profile.id() == id)
            .ok_or(WalletProfileRepositoryError::NotFound)?;

        document.active_profile_id = Some(id.as_str().to_owned());
        self.save_document(&document)?;
        Ok(profile)
    }

    fn active(&self) -> Result<Option<WalletProfile>, WalletProfileRepositoryError> {
        let _guard = self
            .access
            .lock()
            .map_err(|_| WalletProfileRepositoryError::Unavailable)?;
        let document = self.load_document()?;
        let Some(active_profile_id) = document.active_profile_id.as_deref() else {
            return Ok(None);
        };

        profiles_from_document(&document)?
            .into_iter()
            .find(|profile| profile.id().as_str() == active_profile_id)
            .map(Some)
            .ok_or(WalletProfileRepositoryError::Unavailable)
    }
}

impl WalletBackupReceiptRepository for JsonWalletProfileRepository {
    fn load_complete_backup_at(
        &self,
        profile_id: &WalletProfileId,
    ) -> Result<Option<UnixTimestampMillis>, WalletProfileRepositoryError> {
        let _guard = self
            .access
            .lock()
            .map_err(|_| WalletProfileRepositoryError::Unavailable)?;
        let document = self.load_document()?;
        if !document
            .profiles
            .iter()
            .any(|profile| profile.id == profile_id.as_str())
        {
            return Err(WalletProfileRepositoryError::NotFound);
        }
        Ok(document
            .complete_backup_receipts
            .iter()
            .find(|record| record.profile_id == profile_id.as_str())
            .map(|record| UnixTimestampMillis::new(record.completed_at_millis)))
    }

    fn record_complete_backup_at(
        &self,
        profile_id: &WalletProfileId,
        completed_at: UnixTimestampMillis,
    ) -> Result<(), WalletProfileRepositoryError> {
        let _guard = self
            .access
            .lock()
            .map_err(|_| WalletProfileRepositoryError::Unavailable)?;
        let mut document = self.load_document()?;
        if !document
            .profiles
            .iter()
            .any(|profile| profile.id == profile_id.as_str())
        {
            return Err(WalletProfileRepositoryError::NotFound);
        }
        let completed_at_millis = document
            .complete_backup_receipts
            .iter()
            .find(|record| record.profile_id == profile_id.as_str())
            .map_or(completed_at.value(), |previous| {
                previous.completed_at_millis.max(completed_at.value())
            });
        document
            .complete_backup_receipts
            .retain(|record| record.profile_id != profile_id.as_str());
        document.complete_backup_receipts.push(BackupReceiptRecord {
            profile_id: profile_id.as_str().to_owned(),
            completed_at_millis,
        });
        self.save_document(&document)
    }
}

impl WalletProfileAssociationRepository for JsonWalletProfileRepository {
    fn load_associations(
        &self,
        profile_id: &WalletProfileId,
    ) -> Result<Option<WalletProfileAssociations>, WalletProfileAssociationRepositoryError> {
        let _guard = self
            .access
            .lock()
            .map_err(|_| WalletProfileAssociationRepositoryError::Unavailable)?;
        let document = self
            .load_document()
            .map_err(map_association_repository_error)?;
        document
            .account_associations
            .iter()
            .find(|record| record.profile_id == profile_id.as_str())
            .map(AssociationRecord::to_domain)
            .transpose()
    }

    fn save_associations(
        &self,
        profile_id: &WalletProfileId,
        associations: WalletProfileAssociations,
    ) -> Result<(), WalletProfileAssociationRepositoryError> {
        let _guard = self
            .access
            .lock()
            .map_err(|_| WalletProfileAssociationRepositoryError::Unavailable)?;
        let mut document = self
            .load_document()
            .map_err(map_association_repository_error)?;
        if !document
            .profiles
            .iter()
            .any(|profile| profile.id == profile_id.as_str())
        {
            return Err(WalletProfileAssociationRepositoryError::Integrity);
        }
        document
            .account_associations
            .retain(|record| record.profile_id != profile_id.as_str());
        document
            .account_associations
            .push(AssociationRecord::from_domain(profile_id, &associations));
        self.save_document(&document)
            .map_err(map_association_repository_error)
    }

    fn remove_associations(
        &self,
        profile_id: &WalletProfileId,
    ) -> Result<(), WalletProfileAssociationRepositoryError> {
        let _guard = self
            .access
            .lock()
            .map_err(|_| WalletProfileAssociationRepositoryError::Unavailable)?;
        let mut document = self
            .load_document()
            .map_err(map_association_repository_error)?;
        document
            .account_associations
            .retain(|record| record.profile_id != profile_id.as_str());
        self.save_document(&document)
            .map_err(map_association_repository_error)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoreDocument {
    schema_version: u32,
    profiles: Vec<ProfileRecord>,
    active_profile_id: Option<String>,
    #[serde(default)]
    account_associations: Vec<AssociationRecord>,
    #[serde(default)]
    complete_backup_receipts: Vec<BackupReceiptRecord>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PortableProfileSnapshot {
    schema_version: u32,
    profile: ProfileRecord,
    account_associations: Option<AssociationRecord>,
}

impl Default for StoreDocument {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            profiles: Vec::new(),
            active_profile_id: None,
            account_associations: Vec::new(),
            complete_backup_receipts: Vec::new(),
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BackupReceiptRecord {
    profile_id: String,
    completed_at_millis: u64,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AssociationRecord {
    profile_id: String,
    selected_network_id: String,
    accounts: Vec<AccountAssociationRecord>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AccountAssociationRecord {
    network_id: String,
    account_index: u32,
    address_index: u32,
}

impl AssociationRecord {
    fn from_domain(profile_id: &WalletProfileId, associations: &WalletProfileAssociations) -> Self {
        Self {
            profile_id: profile_id.as_str().to_owned(),
            selected_network_id: associations.selected_network_id().as_str().to_owned(),
            accounts: associations
                .accounts()
                .iter()
                .map(|account| AccountAssociationRecord {
                    network_id: account.network_id().as_str().to_owned(),
                    account_index: account.account_index(),
                    address_index: account.address_index(),
                })
                .collect(),
        }
    }

    fn to_domain(
        &self,
    ) -> Result<WalletProfileAssociations, WalletProfileAssociationRepositoryError> {
        let selected = ChainNetworkId::parse(self.selected_network_id.clone())
            .map_err(|_| WalletProfileAssociationRepositoryError::Integrity)?;
        let accounts = self
            .accounts
            .iter()
            .map(|account| {
                WalletAccountAssociation::new(
                    ChainNetworkId::parse(account.network_id.clone())
                        .map_err(|_| WalletProfileAssociationRepositoryError::Integrity)?,
                    account.account_index,
                    account.address_index,
                )
                .map_err(|_| WalletProfileAssociationRepositoryError::Integrity)
            })
            .collect::<Result<Vec<_>, _>>()?;
        WalletProfileAssociations::new(selected, accounts)
            .map_err(|_| WalletProfileAssociationRepositoryError::Integrity)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProfileRecord {
    id: String,
    display_name: String,
    created_at_millis: u64,
}

impl From<&WalletProfile> for ProfileRecord {
    fn from(profile: &WalletProfile) -> Self {
        Self {
            id: profile.id().as_str().to_owned(),
            display_name: profile.display_name().as_str().to_owned(),
            created_at_millis: profile.created_at().value(),
        }
    }
}

fn validate_document(document: &StoreDocument) -> Result<(), WalletProfileRepositoryError> {
    if !matches!(
        document.schema_version,
        LEGACY_SCHEMA_VERSION | ASSOCIATION_SCHEMA_VERSION | SCHEMA_VERSION
    ) || document.profiles.len() > MAX_PROFILE_COUNT
        || document.account_associations.len() > document.profiles.len()
        || document.complete_backup_receipts.len() > document.profiles.len()
        || (document.schema_version < SCHEMA_VERSION
            && !document.complete_backup_receipts.is_empty())
    {
        return Err(WalletProfileRepositoryError::Unavailable);
    }

    let profiles = profiles_from_document(document)?;
    let unique_ids: BTreeSet<_> = profiles.iter().map(WalletProfile::id).collect();
    if unique_ids.len() != profiles.len() {
        return Err(WalletProfileRepositoryError::Unavailable);
    }
    if document
        .active_profile_id
        .as_ref()
        .is_some_and(|active_id| {
            !profiles
                .iter()
                .any(|profile| profile.id().as_str() == active_id)
        })
    {
        return Err(WalletProfileRepositoryError::Unavailable);
    }

    let profile_ids = profiles
        .iter()
        .map(|profile| profile.id().as_str())
        .collect::<BTreeSet<_>>();
    let association_ids = document
        .account_associations
        .iter()
        .map(|record| record.profile_id.as_str())
        .collect::<BTreeSet<_>>();
    if association_ids.len() != document.account_associations.len()
        || !association_ids.is_subset(&profile_ids)
        || document
            .account_associations
            .iter()
            .any(|record| record.to_domain().is_err())
    {
        return Err(WalletProfileRepositoryError::Unavailable);
    }

    let receipt_ids = document
        .complete_backup_receipts
        .iter()
        .map(|record| record.profile_id.as_str())
        .collect::<BTreeSet<_>>();
    if receipt_ids.len() != document.complete_backup_receipts.len()
        || !receipt_ids.is_subset(&profile_ids)
    {
        return Err(WalletProfileRepositoryError::Unavailable);
    }

    Ok(())
}

const fn map_association_repository_error(
    error: WalletProfileRepositoryError,
) -> WalletProfileAssociationRepositoryError {
    match error {
        WalletProfileRepositoryError::Unavailable => {
            WalletProfileAssociationRepositoryError::Unavailable
        }
        WalletProfileRepositoryError::Conflict | WalletProfileRepositoryError::NotFound => {
            WalletProfileAssociationRepositoryError::Integrity
        }
    }
}

fn profiles_from_document(
    document: &StoreDocument,
) -> Result<Vec<WalletProfile>, WalletProfileRepositoryError> {
    document.profiles.iter().map(profile_from_record).collect()
}

fn profile_from_record(
    record: &ProfileRecord,
) -> Result<WalletProfile, WalletProfileRepositoryError> {
    let id = WalletProfileId::parse(record.id.clone())
        .map_err(|_| WalletProfileRepositoryError::Unavailable)?;
    let display_name = ProfileName::parse(&record.display_name)
        .map_err(|_| WalletProfileRepositoryError::Unavailable)?;
    Ok(WalletProfile::new(
        id,
        display_name,
        UnixTimestampMillis::new(record.created_at_millis),
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use std::fs;

    static TEST_DIRECTORY_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    struct TestStore {
        root: PathBuf,
        path: PathBuf,
    }

    impl TestStore {
        fn new() -> Self {
            let sequence = TEST_DIRECTORY_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let root = env::temp_dir().join(format!(
                "oxid-storage-json-test-{}-{sequence}",
                std::process::id()
            ));
            Self {
                path: root.join(STORE_FILE_NAME),
                root,
            }
        }
    }

    impl Drop for TestStore {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn write_private_fixture(store: &TestStore, bytes: &[u8]) {
        fs::create_dir_all(&store.root).expect("test directory should be created");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&store.root, fs::Permissions::from_mode(0o700))
                .expect("test directory should be private");
        }
        fs::write(&store.path, bytes).expect("fixture should be written");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&store.path, fs::Permissions::from_mode(0o600))
                .expect("fixture should be private");
        }
    }

    fn profile(id: &str, name: &str, created_at_millis: u64) -> WalletProfile {
        WalletProfile::new(
            WalletProfileId::parse(id).expect("identifier should be valid"),
            ProfileName::parse(name).expect("name should be valid"),
            UnixTimestampMillis::new(created_at_millis),
        )
    }

    fn dust_registration_recovery_record() -> WalletDustRegistrationRecoveryRecord {
        use oxid_wallet_application::{
            WalletDustRegistrationRecoveryRegistration,
            WalletDustRegistrationSettlementAuthorizationPhase,
            WalletDustRegistrationSettlementState,
        };

        WalletDustRegistrationRecoveryRecord {
            version: 1,
            profile_id: "profile_test".to_owned(),
            realm_id: "undeployed".to_owned(),
            generation: 7,
            eligibility_revision: 11,
            eligible: true,
            preparation_revision: 13,
            recovery_revision: 17,
            state: WalletDustRegistrationSettlementState::Ready,
            registration: Some(WalletDustRegistrationRecoveryRegistration {
                draft_id: "dustreg_test".to_owned(),
                authorization_phase: WalletDustRegistrationSettlementAuthorizationPhase::Submitted,
                transaction_id: Some("tx_test".to_owned()),
                observation_revision: 29,
                finality_revision: 29,
                reconciliation_revision: 23,
                dust_revision: 31,
                dust_observation_revision: 29,
                dust_ready: true,
                included: true,
                abandonment_revision: 0,
            }),
        }
    }

    #[test]
    fn dust_registration_recovery_reopens_and_clears_owner_private_state() {
        let store = TestStore::new();
        let record = dust_registration_recovery_record();
        let repository = JsonWalletProfileRepository::new(&store.path);
        repository
            .wallet_dust_registration_recovery_store()
            .save(record.clone())
            .expect("recovery record saves");

        let reopened =
            JsonWalletProfileRepository::new(&store.path).wallet_dust_registration_recovery_store();
        assert_eq!(
            reopened.load().expect("recovery record loads"),
            Some(record)
        );
        reopened.clear().expect("recovery record clears");
        assert_eq!(reopened.load().expect("cleared store loads"), None);
    }

    #[cfg(unix)]
    #[test]
    fn dust_registration_recovery_preserves_policy_failure_without_deleting_the_file() {
        use std::os::unix::fs::symlink;

        let store = TestStore::new();
        fs::create_dir_all(&store.root).expect("test directory should exist");
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&store.root, fs::Permissions::from_mode(0o700))
            .expect("test directory should be private");
        let target = store.root.join("recovery-target");
        fs::write(&target, b"not a recovery record").expect("target fixture writes");
        let recovery_path = store.root.join(DUST_REGISTRATION_RECOVERY_FILE_NAME);
        symlink(&target, &recovery_path).expect("recovery path is symlinked");

        let recovery =
            JsonWalletProfileRepository::new(&store.path).wallet_dust_registration_recovery_store();
        assert_eq!(
            recovery.load(),
            Err(WalletDustRegistrationRecoveryStoreError::Integrity)
        );
        assert_eq!(
            recovery.clear(),
            Err(WalletDustRegistrationRecoveryStoreError::Integrity)
        );
        assert!(
            recovery_path.is_symlink(),
            "integrity failure must not delete the path"
        );
        assert_eq!(fs::read(target).unwrap(), b"not a recovery record");
    }

    #[cfg(unix)]
    #[test]
    fn dust_registration_recovery_rejects_a_non_private_parent_directory() {
        use std::os::unix::fs::PermissionsExt as _;

        let store = TestStore::new();
        let recovery =
            JsonWalletProfileRepository::new(&store.path).wallet_dust_registration_recovery_store();
        recovery
            .save(dust_registration_recovery_record())
            .expect("recovery record saves privately");
        fs::set_permissions(&store.root, fs::Permissions::from_mode(0o755))
            .expect("test directory becomes non-private");

        assert_eq!(
            recovery.load(),
            Err(WalletDustRegistrationRecoveryStoreError::Integrity)
        );
        assert_eq!(
            recovery.clear(),
            Err(WalletDustRegistrationRecoveryStoreError::Integrity)
        );
        assert!(
            store
                .root
                .join(DUST_REGISTRATION_RECOVERY_FILE_NAME)
                .exists(),
            "integrity failure must preserve the recovery record"
        );
    }

    #[test]
    fn reopens_profiles_and_active_selection() {
        let store = TestStore::new();
        let profile = profile("profile_primary", "Primary", 42);
        let profile_id = profile.id().clone();
        let repository = JsonWalletProfileRepository::new(&store.path);
        repository
            .save(profile.clone())
            .expect("save should succeed");
        repository
            .set_active(&profile_id)
            .expect("selection should succeed");

        let reopened = JsonWalletProfileRepository::new(&store.path);
        assert_eq!(
            reopened.list().expect("list should load"),
            vec![profile.clone()]
        );
        assert_eq!(
            reopened.active().expect("active should load"),
            Some(profile)
        );
    }

    #[test]
    fn reopens_monotonic_backup_receipts_and_removes_them_with_the_profile() {
        let store = TestStore::new();
        let profile = profile("profile_backed_up", "Backed up", 42);
        let profile_id = profile.id().clone();
        let repository = JsonWalletProfileRepository::new(&store.path);
        repository.save(profile).expect("profile saves");
        repository
            .record_complete_backup_at(&profile_id, UnixTimestampMillis::new(200))
            .expect("receipt saves");
        repository
            .record_complete_backup_at(&profile_id, UnixTimestampMillis::new(100))
            .expect("older observation does not regress");

        let reopened = JsonWalletProfileRepository::new(&store.path);
        assert_eq!(
            reopened
                .load_complete_backup_at(&profile_id)
                .expect("receipt loads"),
            Some(UnixTimestampMillis::new(200))
        );
        reopened.remove(&profile_id).expect("profile removes");
        assert_eq!(
            reopened.load_complete_backup_at(&profile_id),
            Err(WalletProfileRepositoryError::NotFound)
        );
        let serialized =
            String::from_utf8(fs::read(&store.path).expect("store reads")).expect("store is UTF-8");
        assert!(!serialized.contains("profile_backed_up"));
    }

    #[test]
    fn reopens_public_midnight_account_associations() {
        let store = TestStore::new();
        let profile = profile("profile_associated", "Associated", 42);
        let profile_id = profile.id().clone();
        let repository = JsonWalletProfileRepository::new(&store.path);
        repository.save(profile).expect("save should succeed");
        let associations = WalletProfileAssociations::new(
            ChainNetworkId::parse("devnet").expect("network identifier"),
            vec![
                WalletAccountAssociation::new(
                    ChainNetworkId::parse("devnet").expect("network identifier"),
                    3,
                    7,
                )
                .expect("account coordinates"),
            ],
        )
        .expect("profile associations");
        repository
            .save_associations(&profile_id, associations.clone())
            .expect("associations should save");

        let reopened = JsonWalletProfileRepository::new(&store.path);
        assert_eq!(
            reopened
                .load_associations(&profile_id)
                .expect("associations should load"),
            Some(associations)
        );
        let serialized =
            String::from_utf8(fs::read(&store.path).expect("read store")).expect("store is UTF-8");
        for forbidden in [
            "address\"",
            "keyReference",
            "endpoint",
            "balance",
            "history",
        ] {
            assert!(!serialized.contains(forbidden));
        }
    }

    #[test]
    fn portable_profile_snapshot_round_trips_without_repository_file_state() {
        let profile = profile("profile_portable", "Portable", 99);
        let associations = WalletProfileAssociations::new(
            ChainNetworkId::parse("preprod").expect("network identifier"),
            vec![],
        )
        .expect("profile associations");
        let encoded = encode_portable_profile_snapshot(&profile, Some(&associations))
            .expect("snapshot encodes");
        assert!(!String::from_utf8_lossy(&encoded).contains("completeBackupReceipts"));
        let decoded = decode_portable_profile_snapshot(&encoded).expect("snapshot decodes");
        assert_eq!(decoded, (profile, Some(associations)));
    }

    #[test]
    fn rejects_duplicate_profile_identifiers() {
        let store = TestStore::new();
        let repository = JsonWalletProfileRepository::new(&store.path);
        repository
            .save(profile("profile_primary", "Primary", 42))
            .expect("first save should succeed");

        assert_eq!(
            repository.save(profile("profile_primary", "Other", 43)),
            Err(WalletProfileRepositoryError::Conflict)
        );
    }

    #[test]
    fn rejects_relative_store_paths() {
        let repository = JsonWalletProfileRepository::new("wallet-profiles.json");
        assert_eq!(
            repository.list(),
            Err(WalletProfileRepositoryError::Unavailable)
        );
    }

    #[test]
    fn file_contains_only_versioned_public_profile_metadata() {
        let store = TestStore::new();
        let repository = JsonWalletProfileRepository::new(&store.path);
        let profile = profile("profile_public", "Public label", 42);
        repository.save(profile).expect("save should succeed");

        let value: serde_json::Value =
            serde_json::from_slice(&fs::read(&store.path).expect("store should be readable"))
                .expect("store should contain JSON");
        assert_eq!(value["schemaVersion"], SCHEMA_VERSION);
        assert_eq!(value["profiles"][0]["displayName"], "Public label");
        let serialized = value.to_string();
        for forbidden in ["seed", "privateKey", "credential", "recovery"] {
            assert!(!serialized.contains(forbidden));
        }
    }

    #[test]
    fn rejects_corrupt_or_unknown_store_schemas() {
        let store = TestStore::new();
        write_private_fixture(
            &store,
            br#"{"schemaVersion":999,"profiles":[],"activeProfileId":null}"#,
        );
        let repository = JsonWalletProfileRepository::new(&store.path);

        assert_eq!(
            repository.list(),
            Err(WalletProfileRepositoryError::Unavailable)
        );
    }

    #[test]
    fn reads_schema_two_documents_without_fabricating_backup_receipts() {
        let store = TestStore::new();
        write_private_fixture(
            &store,
            br#"{"schemaVersion":2,"profiles":[{"id":"profile_legacy","displayName":"Legacy","createdAtMillis":42}],"activeProfileId":"profile_legacy","accountAssociations":[]}"#,
        );
        let repository = JsonWalletProfileRepository::new(&store.path);
        let profile_id = WalletProfileId::parse("profile_legacy").expect("profile identifier");

        assert_eq!(repository.list().expect("legacy profiles load").len(), 1);
        assert_eq!(
            repository
                .load_complete_backup_at(&profile_id)
                .expect("legacy receipt query succeeds"),
            None
        );
    }

    #[test]
    fn rejects_unknown_fields_and_dangling_active_selection() {
        let store = TestStore::new();
        write_private_fixture(
            &store,
            br#"{"schemaVersion":1,"profiles":[],"activeProfileId":null,"secret":"no"}"#,
        );
        let repository = JsonWalletProfileRepository::new(&store.path);
        assert_eq!(
            repository.list(),
            Err(WalletProfileRepositoryError::Unavailable)
        );

        write_private_fixture(
            &store,
            br#"{"schemaVersion":1,"profiles":[],"activeProfileId":"profile_missing"}"#,
        );
        assert_eq!(
            repository.active(),
            Err(WalletProfileRepositoryError::Unavailable)
        );
    }

    #[cfg(unix)]
    #[test]
    fn creates_owner_only_store_files() {
        use std::os::unix::fs::PermissionsExt as _;

        let store = TestStore::new();
        let repository = JsonWalletProfileRepository::new(&store.path);
        repository
            .save(profile("profile_private_file", "Public metadata", 42))
            .expect("save should succeed");

        let mode = fs::metadata(&store.path)
            .expect("store metadata should be readable")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_store_files() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};

        let store = TestStore::new();
        fs::create_dir_all(&store.root).expect("test directory should be created");
        fs::set_permissions(&store.root, fs::Permissions::from_mode(0o700))
            .expect("test directory should be private");
        let target = store.root.join("outside.json");
        fs::write(&target, b"outside").expect("target should be written");
        symlink(&target, &store.path).expect("store symlink should be created");

        let repository = JsonWalletProfileRepository::new(&store.path);
        assert_eq!(
            repository.list(),
            Err(WalletProfileRepositoryError::Unavailable)
        );
        assert_eq!(
            repository.save(profile("profile_redirected", "Redirected", 42)),
            Err(WalletProfileRepositoryError::Unavailable)
        );
        assert_eq!(
            fs::read(target).expect("target should remain readable"),
            b"outside"
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_permissive_parent_directories() {
        use std::os::unix::fs::PermissionsExt as _;

        let store = TestStore::new();
        fs::create_dir_all(&store.root).expect("test directory should be created");
        fs::set_permissions(&store.root, fs::Permissions::from_mode(0o755))
            .expect("test directory should be permissive");
        let repository = JsonWalletProfileRepository::new(&store.path);

        assert_eq!(
            repository.save(profile("profile_exposed", "Exposed", 42)),
            Err(WalletProfileRepositoryError::Unavailable)
        );
        assert!(!store.path.exists());
    }
}
