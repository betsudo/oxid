// SPDX-License-Identifier: Apache-2.0

//! Bounded persistence for public Midnight submission reconciliation metadata.

use std::{
    collections::BTreeSet,
    path::{Component, Path, PathBuf},
    sync::Mutex,
};

use oxid_adapter_store_atomic as store_atomic;
use oxid_foundation::UnixTimestampMillis;
use oxid_wallet_domain::{
    ChainNetworkId, WalletProfileId, WalletTransactionDraftId, WalletTransferSubmissionMode,
};
use serde::{Deserialize, Serialize};

const SCHEMA_VERSION: u32 = 3;
const BROADCAST_SCHEMA_VERSION: u32 = 2;
const LEGACY_SCHEMA_VERSION: u32 = 1;
const MAX_RECORDS: usize = 128;
const MAX_FILE_BYTES: u64 = 256 * 1024;

/// Validated location for public transaction submission metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MidnightSubmissionJournalConfig {
    path: PathBuf,
}

impl MidnightSubmissionJournalConfig {
    /// Accepts only an explicit normalized absolute file path.
    pub fn new(path: impl Into<PathBuf>) -> Result<Self, MidnightSubmissionJournalConfigError> {
        let path = path.into();
        if !path.is_absolute()
            || path.file_name().is_none()
            || path
                .components()
                .any(|component| matches!(component, Component::CurDir | Component::ParentDir))
        {
            return Err(MidnightSubmissionJournalConfigError::InvalidPath);
        }
        Ok(Self { path })
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Safe configuration failure that never renders a filesystem path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MidnightSubmissionJournalConfigError {
    InvalidPath,
}

impl std::fmt::Display for MidnightSubmissionJournalConfigError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .write_str("Midnight submission journal path must be a normalized absolute file path")
    }
}

impl std::error::Error for MidnightSubmissionJournalConfigError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StoredSubmissionState {
    Broadcasting,
    OutcomeUnknown,
    Included,
    Rejected,
    Expired,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StoredSubmissionJournalEntry {
    pub(crate) profile_id: WalletProfileId,
    pub(crate) network_id: ChainNetworkId,
    pub(crate) draft_id: WalletTransactionDraftId,
    pub(crate) planning_fingerprint: [u8; 32],
    pub(crate) expires_at: UnixTimestampMillis,
    pub(crate) updated_at: UnixTimestampMillis,
    pub(crate) fee_specks: u128,
    pub(crate) transaction_hash: [u8; 32],
    pub(crate) anchor_block_hash: [u8; 32],
    pub(crate) block_hash: Option<[u8; 32]>,
    pub(crate) block_height: Option<u64>,
    pub(crate) state: StoredSubmissionState,
    pub(crate) mode: WalletTransferSubmissionMode,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DustRegistrationCancellation {
    profile_id: WalletProfileId,
    network_id: ChainNetworkId,
    draft_id: WalletTransactionDraftId,
}

#[derive(Default)]
struct JournalEntries {
    broadcasts: Vec<StoredSubmissionJournalEntry>,
    dust_cancellations: Vec<DustRegistrationCancellation>,
}

impl JournalEntries {
    fn cancelled_dust_network(
        &self,
        profile_id: &WalletProfileId,
        draft_id: &WalletTransactionDraftId,
    ) -> Option<ChainNetworkId> {
        self.dust_cancellations
            .iter()
            .find(|entry| &entry.profile_id == profile_id && &entry.draft_id == draft_id)
            .map(|entry| entry.network_id.clone())
    }

    fn cancel_dust_registration(
        &mut self,
        profile_id: &WalletProfileId,
        network_id: &ChainNetworkId,
        draft_id: &WalletTransactionDraftId,
    ) -> Result<(), SubmissionJournalStoreError> {
        if !draft_id.as_str().starts_with("dustreg_")
            || self
                .broadcasts
                .iter()
                .any(|entry| &entry.profile_id == profile_id && &entry.draft_id == draft_id)
        {
            return Err(SubmissionJournalStoreError::InvalidData);
        }
        if let Some(existing) = self.cancelled_dust_network(profile_id, draft_id) {
            return if &existing == network_id {
                Ok(())
            } else {
                Err(SubmissionJournalStoreError::InvalidData)
            };
        }
        if self.dust_cancellations.len() == MAX_RECORDS {
            return Err(SubmissionJournalStoreError::Unavailable);
        }
        self.dust_cancellations.push(DustRegistrationCancellation {
            profile_id: profile_id.clone(),
            network_id: network_id.clone(),
            draft_id: draft_id.clone(),
        });
        Ok(())
    }

    fn save(
        &mut self,
        entry: &StoredSubmissionJournalEntry,
    ) -> Result<(), SubmissionJournalStoreError> {
        validate_entry(entry)?;
        if self
            .cancelled_dust_network(&entry.profile_id, &entry.draft_id)
            .is_some()
        {
            return Err(SubmissionJournalStoreError::InvalidData);
        }
        // Apply capacity handling to a candidate so a failed save leaves all records untouched.
        let mut candidate = self.broadcasts.clone();
        upsert_entry(&mut candidate, entry.clone())?;
        self.broadcasts = candidate;
        Ok(())
    }
}

pub(crate) trait MidnightSubmissionJournalStore: Send + Sync {
    fn load(
        &self,
        profile_id: &WalletProfileId,
        draft_id: &WalletTransactionDraftId,
    ) -> Result<Option<StoredSubmissionJournalEntry>, SubmissionJournalStoreError>;

    /// Persist positive evidence that this exact DUST draft was retired before broadcast.
    fn cancel_dust_registration(
        &self,
        profile_id: &WalletProfileId,
        network_id: &ChainNetworkId,
        draft_id: &WalletTransactionDraftId,
    ) -> Result<(), SubmissionJournalStoreError>;

    fn cancelled_dust_network(
        &self,
        profile_id: &WalletProfileId,
        draft_id: &WalletTransactionDraftId,
    ) -> Result<Option<ChainNetworkId>, SubmissionJournalStoreError>;

    fn find_planning_fingerprint(
        &self,
        profile_id: &WalletProfileId,
        fingerprint: &[u8; 32],
    ) -> Result<Option<StoredSubmissionJournalEntry>, SubmissionJournalStoreError>;

    fn list(
        &self,
        profile_id: &WalletProfileId,
    ) -> Result<Vec<StoredSubmissionJournalEntry>, SubmissionJournalStoreError>;

    fn save(&self, entry: &StoredSubmissionJournalEntry)
    -> Result<(), SubmissionJournalStoreError>;

    /// Write only if the network lookup still describes the current journal row.
    fn replace_if_current(
        &self,
        expected: &StoredSubmissionJournalEntry,
        replacement: &StoredSubmissionJournalEntry,
    ) -> Result<StoredSubmissionJournalEntry, SubmissionJournalStoreError>;
}

pub(crate) struct UnavailableMidnightSubmissionJournalStore;

impl MidnightSubmissionJournalStore for UnavailableMidnightSubmissionJournalStore {
    fn load(
        &self,
        _: &WalletProfileId,
        _: &WalletTransactionDraftId,
    ) -> Result<Option<StoredSubmissionJournalEntry>, SubmissionJournalStoreError> {
        Ok(None)
    }

    fn cancel_dust_registration(
        &self,
        _: &WalletProfileId,
        _: &ChainNetworkId,
        _: &WalletTransactionDraftId,
    ) -> Result<(), SubmissionJournalStoreError> {
        Err(SubmissionJournalStoreError::Unavailable)
    }

    fn cancelled_dust_network(
        &self,
        _: &WalletProfileId,
        _: &WalletTransactionDraftId,
    ) -> Result<Option<ChainNetworkId>, SubmissionJournalStoreError> {
        Ok(None)
    }

    fn find_planning_fingerprint(
        &self,
        _: &WalletProfileId,
        _: &[u8; 32],
    ) -> Result<Option<StoredSubmissionJournalEntry>, SubmissionJournalStoreError> {
        Ok(None)
    }

    fn list(
        &self,
        _: &WalletProfileId,
    ) -> Result<Vec<StoredSubmissionJournalEntry>, SubmissionJournalStoreError> {
        Ok(Vec::new())
    }

    fn save(&self, _: &StoredSubmissionJournalEntry) -> Result<(), SubmissionJournalStoreError> {
        Err(SubmissionJournalStoreError::Unavailable)
    }
    fn replace_if_current(
        &self,
        _: &StoredSubmissionJournalEntry,
        _: &StoredSubmissionJournalEntry,
    ) -> Result<StoredSubmissionJournalEntry, SubmissionJournalStoreError> {
        Err(SubmissionJournalStoreError::Unavailable)
    }
}

#[derive(Default)]
pub(crate) struct MemoryMidnightSubmissionJournalStore {
    entries: Mutex<JournalEntries>,
}

impl MidnightSubmissionJournalStore for MemoryMidnightSubmissionJournalStore {
    fn load(
        &self,
        profile_id: &WalletProfileId,
        draft_id: &WalletTransactionDraftId,
    ) -> Result<Option<StoredSubmissionJournalEntry>, SubmissionJournalStoreError> {
        self.entries
            .lock()
            .map_err(|_| SubmissionJournalStoreError::Unavailable)
            .map(|entries| {
                entries
                    .broadcasts
                    .iter()
                    .find(|entry| &entry.profile_id == profile_id && &entry.draft_id == draft_id)
                    .cloned()
            })
    }

    fn cancel_dust_registration(
        &self,
        profile_id: &WalletProfileId,
        network_id: &ChainNetworkId,
        draft_id: &WalletTransactionDraftId,
    ) -> Result<(), SubmissionJournalStoreError> {
        self.entries
            .lock()
            .map_err(|_| SubmissionJournalStoreError::Unavailable)?
            .cancel_dust_registration(profile_id, network_id, draft_id)
    }

    fn cancelled_dust_network(
        &self,
        profile_id: &WalletProfileId,
        draft_id: &WalletTransactionDraftId,
    ) -> Result<Option<ChainNetworkId>, SubmissionJournalStoreError> {
        self.entries
            .lock()
            .map_err(|_| SubmissionJournalStoreError::Unavailable)
            .map(|entries| entries.cancelled_dust_network(profile_id, draft_id))
    }

    fn find_planning_fingerprint(
        &self,
        profile_id: &WalletProfileId,
        fingerprint: &[u8; 32],
    ) -> Result<Option<StoredSubmissionJournalEntry>, SubmissionJournalStoreError> {
        self.entries
            .lock()
            .map_err(|_| SubmissionJournalStoreError::Unavailable)
            .map(|entries| dominant_fingerprint_entry(&entries.broadcasts, profile_id, fingerprint))
    }

    fn list(
        &self,
        profile_id: &WalletProfileId,
    ) -> Result<Vec<StoredSubmissionJournalEntry>, SubmissionJournalStoreError> {
        self.entries
            .lock()
            .map_err(|_| SubmissionJournalStoreError::Unavailable)
            .map(|entries| sorted_profile_entries(&entries.broadcasts, profile_id))
    }

    fn save(
        &self,
        entry: &StoredSubmissionJournalEntry,
    ) -> Result<(), SubmissionJournalStoreError> {
        self.entries
            .lock()
            .map_err(|_| SubmissionJournalStoreError::Unavailable)?
            .save(entry)
    }

    fn replace_if_current(
        &self,
        expected: &StoredSubmissionJournalEntry,
        replacement: &StoredSubmissionJournalEntry,
    ) -> Result<StoredSubmissionJournalEntry, SubmissionJournalStoreError> {
        let mut entries = self
            .entries
            .lock()
            .map_err(|_| SubmissionJournalStoreError::Unavailable)?;
        compare_and_update(&mut entries.broadcasts, expected, replacement).map(|(entry, _)| entry)
    }
}

pub(crate) struct JsonMidnightSubmissionJournalStore {
    path: PathBuf,
    access: Mutex<()>,
}

impl JsonMidnightSubmissionJournalStore {
    pub(crate) fn new(config: MidnightSubmissionJournalConfig) -> Self {
        Self {
            path: config.path,
            access: Mutex::new(()),
        }
    }

    fn load_entries(&self) -> Result<JournalEntries, SubmissionJournalStoreError> {
        let parent = self
            .path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .ok_or(SubmissionJournalStoreError::InvalidData)?;
        store_atomic::reject_non_private_directory(parent).map_err(map_store_error)?;
        let max_bytes = usize::try_from(MAX_FILE_BYTES).unwrap_or(usize::MAX);
        let Some(bytes) = store_atomic::read_owner_private_bounded(&self.path, max_bytes)
            .map_err(map_store_error)?
        else {
            return Ok(JournalEntries::default());
        };
        decode_document(&bytes)
    }

    fn save_entries(&self, entries: &JournalEntries) -> Result<(), SubmissionJournalStoreError> {
        let bytes = encode_document(entries)?;
        store_atomic::write_owner_private(&self.path, &bytes).map_err(map_store_error)
    }
}

const fn map_store_error(error: store_atomic::AtomicStoreError) -> SubmissionJournalStoreError {
    match error {
        store_atomic::AtomicStoreError::Integrity => SubmissionJournalStoreError::InvalidData,
        store_atomic::AtomicStoreError::Unavailable => SubmissionJournalStoreError::Unavailable,
    }
}

impl MidnightSubmissionJournalStore for JsonMidnightSubmissionJournalStore {
    fn load(
        &self,
        profile_id: &WalletProfileId,
        draft_id: &WalletTransactionDraftId,
    ) -> Result<Option<StoredSubmissionJournalEntry>, SubmissionJournalStoreError> {
        let _guard = self
            .access
            .lock()
            .map_err(|_| SubmissionJournalStoreError::Unavailable)?;
        self.load_entries().map(|entries| {
            entries
                .broadcasts
                .into_iter()
                .find(|entry| &entry.profile_id == profile_id && &entry.draft_id == draft_id)
        })
    }

    fn cancel_dust_registration(
        &self,
        profile_id: &WalletProfileId,
        network_id: &ChainNetworkId,
        draft_id: &WalletTransactionDraftId,
    ) -> Result<(), SubmissionJournalStoreError> {
        let _guard = self
            .access
            .lock()
            .map_err(|_| SubmissionJournalStoreError::Unavailable)?;
        let mut entries = self.load_entries()?;
        entries.cancel_dust_registration(profile_id, network_id, draft_id)?;
        self.save_entries(&entries)
    }

    fn cancelled_dust_network(
        &self,
        profile_id: &WalletProfileId,
        draft_id: &WalletTransactionDraftId,
    ) -> Result<Option<ChainNetworkId>, SubmissionJournalStoreError> {
        let _guard = self
            .access
            .lock()
            .map_err(|_| SubmissionJournalStoreError::Unavailable)?;
        self.load_entries()
            .map(|entries| entries.cancelled_dust_network(profile_id, draft_id))
    }

    fn find_planning_fingerprint(
        &self,
        profile_id: &WalletProfileId,
        fingerprint: &[u8; 32],
    ) -> Result<Option<StoredSubmissionJournalEntry>, SubmissionJournalStoreError> {
        let _guard = self
            .access
            .lock()
            .map_err(|_| SubmissionJournalStoreError::Unavailable)?;
        self.load_entries()
            .map(|entries| dominant_fingerprint_entry(&entries.broadcasts, profile_id, fingerprint))
    }

    fn list(
        &self,
        profile_id: &WalletProfileId,
    ) -> Result<Vec<StoredSubmissionJournalEntry>, SubmissionJournalStoreError> {
        let _guard = self
            .access
            .lock()
            .map_err(|_| SubmissionJournalStoreError::Unavailable)?;
        self.load_entries()
            .map(|entries| sorted_profile_entries(&entries.broadcasts, profile_id))
    }

    fn save(
        &self,
        entry: &StoredSubmissionJournalEntry,
    ) -> Result<(), SubmissionJournalStoreError> {
        let _guard = self
            .access
            .lock()
            .map_err(|_| SubmissionJournalStoreError::Unavailable)?;
        let mut entries = self.load_entries()?;
        entries.save(entry)?;
        self.save_entries(&entries)
    }

    fn replace_if_current(
        &self,
        expected: &StoredSubmissionJournalEntry,
        replacement: &StoredSubmissionJournalEntry,
    ) -> Result<StoredSubmissionJournalEntry, SubmissionJournalStoreError> {
        let _guard = self
            .access
            .lock()
            .map_err(|_| SubmissionJournalStoreError::Unavailable)?;
        let mut entries = self.load_entries()?;
        let (entry, updated) = compare_and_update(&mut entries.broadcasts, expected, replacement)?;
        if updated {
            self.save_entries(&entries)?;
        }
        Ok(entry)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SubmissionJournalStoreError {
    Unavailable,
    InvalidData,
}

fn compare_and_update(
    entries: &mut [StoredSubmissionJournalEntry],
    expected: &StoredSubmissionJournalEntry,
    replacement: &StoredSubmissionJournalEntry,
) -> Result<(StoredSubmissionJournalEntry, bool), SubmissionJournalStoreError> {
    validate_entry(replacement)?;
    if expected.profile_id != replacement.profile_id
        || expected.draft_id != replacement.draft_id
        || expected.network_id != replacement.network_id
        || expected.transaction_hash != replacement.transaction_hash
    {
        return Err(SubmissionJournalStoreError::InvalidData);
    }
    let current = entries
        .iter_mut()
        .find(|entry| {
            entry.profile_id == expected.profile_id && entry.draft_id == expected.draft_id
        })
        .ok_or(SubmissionJournalStoreError::InvalidData)?;
    if current.network_id != expected.network_id
        || current.transaction_hash != expected.transaction_hash
    {
        return Err(SubmissionJournalStoreError::InvalidData);
    }
    let updated = current == expected && current != replacement;
    if updated {
        *current = replacement.clone();
    }
    Ok((current.clone(), updated))
}

fn upsert_entry(
    entries: &mut Vec<StoredSubmissionJournalEntry>,
    entry: StoredSubmissionJournalEntry,
) -> Result<(), SubmissionJournalStoreError> {
    if let Some(existing) = entries.iter_mut().find(|existing| {
        existing.profile_id == entry.profile_id && existing.draft_id == entry.draft_id
    }) {
        *existing = entry;
    } else {
        entries.push(entry);
    }
    entries.sort_by_key(|entry| entry.updated_at.value());
    while entries.len() > MAX_RECORDS {
        let removable = entries
            .iter()
            .position(|entry| is_safely_evictable(entry.state))
            .ok_or(SubmissionJournalStoreError::Unavailable)?;
        entries.remove(removable);
    }
    Ok(())
}

fn dominant_fingerprint_entry(
    entries: &[StoredSubmissionJournalEntry],
    profile_id: &WalletProfileId,
    fingerprint: &[u8; 32],
) -> Option<StoredSubmissionJournalEntry> {
    entries
        .iter()
        .filter(|entry| {
            &entry.profile_id == profile_id && &entry.planning_fingerprint == fingerprint
        })
        .max_by_key(|entry| {
            (
                submission_barrier_priority(entry.state),
                entry.updated_at.value(),
            )
        })
        .cloned()
}

const fn submission_barrier_priority(state: StoredSubmissionState) -> u8 {
    match state {
        StoredSubmissionState::Included => 3,
        StoredSubmissionState::Broadcasting | StoredSubmissionState::OutcomeUnknown => 2,
        StoredSubmissionState::Rejected | StoredSubmissionState::Expired => 1,
    }
}

const fn is_safely_evictable(state: StoredSubmissionState) -> bool {
    matches!(
        state,
        StoredSubmissionState::Rejected | StoredSubmissionState::Expired
    )
}

fn sorted_profile_entries(
    entries: &[StoredSubmissionJournalEntry],
    profile_id: &WalletProfileId,
) -> Vec<StoredSubmissionJournalEntry> {
    let mut selected = entries
        .iter()
        .filter(|entry| &entry.profile_id == profile_id)
        .cloned()
        .collect::<Vec<_>>();
    selected.sort_by_key(|entry| std::cmp::Reverse(entry.updated_at.value()));
    selected
}

fn validate_entry(entry: &StoredSubmissionJournalEntry) -> Result<(), SubmissionJournalStoreError> {
    if entry.transaction_hash == [0; 32]
        || (entry.mode == WalletTransferSubmissionMode::Live && entry.anchor_block_hash == [0; 32])
        || (entry.state == StoredSubmissionState::Included) != entry.block_hash.is_some()
        || (entry.state != StoredSubmissionState::Included && entry.block_height.is_some())
        || entry.block_height == Some(0)
    {
        return Err(SubmissionJournalStoreError::InvalidData);
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct JournalDocument {
    version: u32,
    records: Vec<JournalRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    dust_cancellations: Vec<JournalDustCancellation>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct JournalDustCancellation {
    profile_id: String,
    network_id: String,
    draft_id: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct JournalRecord {
    profile_id: String,
    network_id: String,
    draft_id: String,
    planning_fingerprint: String,
    expires_at_millis: u64,
    updated_at_millis: u64,
    fee_specks: String,
    transaction_hash: String,
    anchor_block_hash: String,
    block_hash: Option<String>,
    #[serde(default)]
    block_height: Option<u64>,
    state: String,
    mode: String,
}

fn encode_document(entries: &JournalEntries) -> Result<Vec<u8>, SubmissionJournalStoreError> {
    if entries.broadcasts.len() > MAX_RECORDS || entries.dust_cancellations.len() > MAX_RECORDS {
        return Err(SubmissionJournalStoreError::InvalidData);
    }
    let mut keys = BTreeSet::new();
    let records = entries
        .broadcasts
        .iter()
        .map(|entry| {
            validate_entry(entry)?;
            if !keys.insert((
                entry.profile_id.as_str().to_owned(),
                entry.draft_id.as_str().to_owned(),
            )) {
                return Err(SubmissionJournalStoreError::InvalidData);
            }
            Ok(JournalRecord::from(entry))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let dust_cancellations = entries
        .dust_cancellations
        .iter()
        .map(|entry| JournalDustCancellation {
            profile_id: entry.profile_id.as_str().to_owned(),
            network_id: entry.network_id.as_str().to_owned(),
            draft_id: entry.draft_id.as_str().to_owned(),
        })
        .collect::<Vec<_>>();
    let version = if dust_cancellations.is_empty() {
        BROADCAST_SCHEMA_VERSION
    } else {
        SCHEMA_VERSION
    };
    let bytes = serde_json::to_vec_pretty(&JournalDocument {
        version,
        records,
        dust_cancellations,
    })
    .map_err(|_| SubmissionJournalStoreError::InvalidData)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(SubmissionJournalStoreError::InvalidData);
    }
    Ok(bytes)
}

fn decode_document(bytes: &[u8]) -> Result<JournalEntries, SubmissionJournalStoreError> {
    let document: JournalDocument =
        serde_json::from_slice(bytes).map_err(|_| SubmissionJournalStoreError::InvalidData)?;
    if !matches!(
        document.version,
        LEGACY_SCHEMA_VERSION | BROADCAST_SCHEMA_VERSION | SCHEMA_VERSION
    ) || document.records.len() > MAX_RECORDS
        || document.dust_cancellations.len() > MAX_RECORDS
        || (document.version != SCHEMA_VERSION && !document.dust_cancellations.is_empty())
    {
        return Err(SubmissionJournalStoreError::InvalidData);
    }
    if document.version == LEGACY_SCHEMA_VERSION
        && document
            .records
            .iter()
            .any(|record| record.block_height.is_some())
    {
        return Err(SubmissionJournalStoreError::InvalidData);
    }
    let mut keys = BTreeSet::new();
    let broadcasts = document
        .records
        .into_iter()
        .map(|record| {
            let entry = StoredSubmissionJournalEntry::try_from(record)?;
            if !keys.insert((
                entry.profile_id.as_str().to_owned(),
                entry.draft_id.as_str().to_owned(),
            )) {
                return Err(SubmissionJournalStoreError::InvalidData);
            }
            Ok(entry)
        })
        .collect::<Result<_, _>>()?;
    let mut entries = JournalEntries {
        broadcasts,
        dust_cancellations: Vec::new(),
    };
    for record in document.dust_cancellations {
        if !keys.insert((record.profile_id.clone(), record.draft_id.clone())) {
            return Err(SubmissionJournalStoreError::InvalidData);
        }
        entries.cancel_dust_registration(
            &WalletProfileId::parse(record.profile_id)
                .map_err(|_| SubmissionJournalStoreError::InvalidData)?,
            &ChainNetworkId::parse(record.network_id)
                .map_err(|_| SubmissionJournalStoreError::InvalidData)?,
            &WalletTransactionDraftId::parse(record.draft_id)
                .map_err(|_| SubmissionJournalStoreError::InvalidData)?,
        )?;
    }
    Ok(entries)
}

impl From<&StoredSubmissionJournalEntry> for JournalRecord {
    fn from(entry: &StoredSubmissionJournalEntry) -> Self {
        Self {
            profile_id: entry.profile_id.as_str().to_owned(),
            network_id: entry.network_id.as_str().to_owned(),
            draft_id: entry.draft_id.as_str().to_owned(),
            planning_fingerprint: hex::encode(entry.planning_fingerprint),
            expires_at_millis: entry.expires_at.value(),
            updated_at_millis: entry.updated_at.value(),
            fee_specks: entry.fee_specks.to_string(),
            transaction_hash: hex::encode(entry.transaction_hash),
            anchor_block_hash: hex::encode(entry.anchor_block_hash),
            block_hash: entry.block_hash.map(hex::encode),
            block_height: entry.block_height,
            state: stored_state_name(entry.state).to_owned(),
            mode: submission_mode_name(entry.mode).to_owned(),
        }
    }
}

impl TryFrom<JournalRecord> for StoredSubmissionJournalEntry {
    type Error = SubmissionJournalStoreError;

    fn try_from(record: JournalRecord) -> Result<Self, Self::Error> {
        let entry = Self {
            profile_id: WalletProfileId::parse(record.profile_id)
                .map_err(|_| SubmissionJournalStoreError::InvalidData)?,
            network_id: ChainNetworkId::parse(record.network_id)
                .map_err(|_| SubmissionJournalStoreError::InvalidData)?,
            draft_id: WalletTransactionDraftId::parse(record.draft_id)
                .map_err(|_| SubmissionJournalStoreError::InvalidData)?,
            planning_fingerprint: decode_hash(&record.planning_fingerprint)?,
            expires_at: UnixTimestampMillis::new(record.expires_at_millis),
            updated_at: UnixTimestampMillis::new(record.updated_at_millis),
            fee_specks: record
                .fee_specks
                .parse()
                .map_err(|_| SubmissionJournalStoreError::InvalidData)?,
            transaction_hash: decode_hash(&record.transaction_hash)?,
            anchor_block_hash: decode_hash(&record.anchor_block_hash)?,
            block_hash: record
                .block_hash
                .map(|value| decode_hash(&value))
                .transpose()?,
            block_height: record.block_height,
            state: parse_stored_state(&record.state)?,
            mode: parse_submission_mode(&record.mode)?,
        };
        validate_entry(&entry)?;
        Ok(entry)
    }
}

fn decode_hash(value: &str) -> Result<[u8; 32], SubmissionJournalStoreError> {
    let bytes = hex::decode(value).map_err(|_| SubmissionJournalStoreError::InvalidData)?;
    bytes
        .try_into()
        .map_err(|_| SubmissionJournalStoreError::InvalidData)
}

const fn stored_state_name(state: StoredSubmissionState) -> &'static str {
    match state {
        StoredSubmissionState::Broadcasting => "broadcasting",
        StoredSubmissionState::OutcomeUnknown => "outcome_unknown",
        StoredSubmissionState::Included => "included",
        StoredSubmissionState::Rejected => "rejected",
        StoredSubmissionState::Expired => "expired",
    }
}

fn parse_stored_state(value: &str) -> Result<StoredSubmissionState, SubmissionJournalStoreError> {
    match value {
        "broadcasting" => Ok(StoredSubmissionState::Broadcasting),
        "outcome_unknown" => Ok(StoredSubmissionState::OutcomeUnknown),
        "included" => Ok(StoredSubmissionState::Included),
        "rejected" => Ok(StoredSubmissionState::Rejected),
        "expired" => Ok(StoredSubmissionState::Expired),
        _ => Err(SubmissionJournalStoreError::InvalidData),
    }
}

const fn submission_mode_name(mode: WalletTransferSubmissionMode) -> &'static str {
    match mode {
        WalletTransferSubmissionMode::Simulated => "simulated",
        WalletTransferSubmissionMode::Live => "live",
    }
}

fn parse_submission_mode(
    value: &str,
) -> Result<WalletTransferSubmissionMode, SubmissionJournalStoreError> {
    match value {
        "simulated" => Ok(WalletTransferSubmissionMode::Simulated),
        "live" => Ok(WalletTransferSubmissionMode::Live),
        _ => Err(SubmissionJournalStoreError::InvalidData),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        sync::atomic::{AtomicU64, Ordering},
    };

    static TEST_DIRECTORY_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new(label: &str) -> Self {
            let sequence = TEST_DIRECTORY_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "oxid-submission-journal-{label}-{}-{sequence}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("temporary directory");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
                    .expect("private temporary directory");
            }
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn entry(state: StoredSubmissionState) -> StoredSubmissionJournalEntry {
        StoredSubmissionJournalEntry {
            profile_id: WalletProfileId::parse("profile-test").expect("profile"),
            network_id: ChainNetworkId::parse("undeployed").expect("network"),
            draft_id: WalletTransactionDraftId::parse("txdraft-test").expect("draft"),
            planning_fingerprint: [1; 32],
            expires_at: UnixTimestampMillis::new(20),
            updated_at: UnixTimestampMillis::new(10),
            fee_specks: 42,
            transaction_hash: [2; 32],
            anchor_block_hash: [3; 32],
            block_hash: (state == StoredSubmissionState::Included).then_some([4; 32]),
            block_height: (state == StoredSubmissionState::Included).then_some(11),
            state,
            mode: WalletTransferSubmissionMode::Live,
        }
    }

    #[test]
    fn journal_round_trip_preserves_only_public_bounded_metadata() {
        let directory = TestDirectory::new("round-trip");
        let config = MidnightSubmissionJournalConfig::new(directory.path().join("journal.json"))
            .expect("valid path");
        let store = JsonMidnightSubmissionJournalStore::new(config.clone());
        let included = entry(StoredSubmissionState::Included);
        store.save(&included).expect("save succeeds");
        assert_eq!(
            store
                .load(&included.profile_id, &included.draft_id)
                .expect("load succeeds"),
            Some(included.clone())
        );
        let bytes = fs::read(config.path()).expect("journal is readable");
        let text = String::from_utf8(bytes).expect("journal is utf8");
        assert!(!text.contains("proof"));
        assert!(!text.contains("signature"));
        assert!(!text.contains("endpoint"));
        assert_eq!(
            store
                .find_planning_fingerprint(&included.profile_id, &[1; 32])
                .expect("fingerprint lookup succeeds"),
            Some(included)
        );
    }

    #[test]
    fn cancellation_and_broadcast_are_exclusive_and_survive_reopen() {
        let directory = TestDirectory::new("cancel-or-broadcast");
        let config =
            MidnightSubmissionJournalConfig::new(directory.path().join("journal.json")).unwrap();
        let store = JsonMidnightSubmissionJournalStore::new(config.clone());
        let mut broadcasting = entry(StoredSubmissionState::Broadcasting);
        broadcasting.draft_id = WalletTransactionDraftId::parse("dustreg_broadcasting").unwrap();
        let mut cancelled = broadcasting.clone();
        cancelled.draft_id = WalletTransactionDraftId::parse("dustreg_cancelled").unwrap();

        store.save(&broadcasting).unwrap();
        assert_eq!(
            store.cancel_dust_registration(
                &broadcasting.profile_id,
                &broadcasting.network_id,
                &broadcasting.draft_id
            ),
            Err(SubmissionJournalStoreError::InvalidData),
        );
        for _ in 0..2 {
            store
                .cancel_dust_registration(
                    &cancelled.profile_id,
                    &cancelled.network_id,
                    &cancelled.draft_id,
                )
                .unwrap();
        }
        drop(store);

        let reopened = JsonMidnightSubmissionJournalStore::new(config);
        let other_network = ChainNetworkId::parse("preprod").unwrap();
        let unrelated_profile = WalletProfileId::parse("profile-other").unwrap();
        assert_eq!(
            reopened
                .cancelled_dust_network(&cancelled.profile_id, &cancelled.draft_id)
                .unwrap(),
            Some(cancelled.network_id.clone())
        );
        assert_eq!(
            reopened
                .cancelled_dust_network(&unrelated_profile, &cancelled.draft_id)
                .unwrap(),
            None
        );
        assert_eq!(
            reopened.cancel_dust_registration(
                &cancelled.profile_id,
                &other_network,
                &cancelled.draft_id
            ),
            Err(SubmissionJournalStoreError::InvalidData),
        );
        assert_eq!(
            reopened.save(&cancelled),
            Err(SubmissionJournalStoreError::InvalidData)
        );
        assert_eq!(
            reopened.list(&broadcasting.profile_id).unwrap(),
            vec![broadcasting]
        );
    }

    #[test]
    fn late_submission_reconciliation_cannot_replace_newer_durable_evidence() {
        let directory = TestDirectory::new("reconcile-race");
        let config = MidnightSubmissionJournalConfig::new(directory.path().join("journal.json"))
            .expect("valid path");
        let memory = MemoryMidnightSubmissionJournalStore::default();
        let disk = JsonMidnightSubmissionJournalStore::new(config.clone());
        let waiting = entry(StoredSubmissionState::Broadcasting);
        let included = entry(StoredSubmissionState::Included);
        let unresolved = entry(StoredSubmissionState::OutcomeUnknown);

        for store in [&memory as &dyn MidnightSubmissionJournalStore, &disk] {
            store.save(&waiting).unwrap();
            assert_eq!(
                store.replace_if_current(&waiting, &included).unwrap(),
                included
            );
            assert_eq!(
                store.replace_if_current(&waiting, &unresolved).unwrap(),
                included
            );
            assert_eq!(
                store.load(&waiting.profile_id, &waiting.draft_id).unwrap(),
                Some(included.clone())
            );

            let mut other_network = unresolved.clone();
            other_network.network_id = ChainNetworkId::parse("preprod").unwrap();
            assert_eq!(
                store.replace_if_current(&waiting, &other_network),
                Err(SubmissionJournalStoreError::InvalidData)
            );
        }
        let reopened = JsonMidnightSubmissionJournalStore::new(config);
        assert_eq!(
            reopened
                .load(&waiting.profile_id, &waiting.draft_id)
                .unwrap(),
            Some(included)
        );
    }

    #[test]
    fn journal_reads_schema_one_records_without_a_block_height() {
        let document = serde_json::json!({
            "version": 1,
            "records": [{
                "profile_id": "profile-test",
                "network_id": "undeployed",
                "draft_id": "txdraft-test",
                "planning_fingerprint": "01".repeat(32),
                "expires_at_millis": 20,
                "updated_at_millis": 10,
                "fee_specks": "42",
                "transaction_hash": "02".repeat(32),
                "anchor_block_hash": "03".repeat(32),
                "block_hash": "04".repeat(32),
                "state": "included",
                "mode": "live"
            }]
        });
        let entries =
            decode_document(&serde_json::to_vec(&document).expect("legacy document serializes"))
                .expect("legacy schema remains readable")
                .broadcasts;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].block_height, None);
    }

    #[test]
    fn fingerprint_lookup_prefers_a_submission_barrier_over_newer_or_older_failures() {
        let profile_id = WalletProfileId::parse("profile-test").expect("profile");
        let fingerprint = [1; 32];

        let memory = MemoryMidnightSubmissionJournalStore::default();
        let mut rejected = entry(StoredSubmissionState::Rejected);
        rejected.draft_id = WalletTransactionDraftId::parse("txdraft-rejected").expect("draft");
        rejected.updated_at = UnixTimestampMillis::new(30);
        memory.save(&rejected).expect("rejected attempt saves");
        let mut unresolved = entry(StoredSubmissionState::OutcomeUnknown);
        unresolved.draft_id = WalletTransactionDraftId::parse("txdraft-unresolved").expect("draft");
        unresolved.updated_at = UnixTimestampMillis::new(20);
        memory.save(&unresolved).expect("unresolved attempt saves");
        assert_eq!(
            memory
                .find_planning_fingerprint(&profile_id, &fingerprint)
                .expect("memory lookup succeeds")
                .map(|stored| stored.state),
            Some(StoredSubmissionState::OutcomeUnknown)
        );

        let directory = TestDirectory::new("fingerprint-barrier");
        let json = JsonMidnightSubmissionJournalStore::new(
            MidnightSubmissionJournalConfig::new(directory.path().join("journal.json"))
                .expect("valid path"),
        );
        json.save(&rejected).expect("rejected attempt saves");
        let mut included = entry(StoredSubmissionState::Included);
        included.draft_id = WalletTransactionDraftId::parse("txdraft-included").expect("draft");
        included.updated_at = UnixTimestampMillis::new(10);
        json.save(&included).expect("included attempt saves");
        json.save(&unresolved).expect("unresolved attempt saves");
        assert_eq!(
            json.find_planning_fingerprint(&profile_id, &fingerprint)
                .expect("JSON lookup succeeds")
                .map(|stored| stored.state),
            Some(StoredSubmissionState::Included)
        );
    }

    #[test]
    fn journal_capacity_never_evicts_duplicate_submission_barriers() {
        let store = MemoryMidnightSubmissionJournalStore::default();
        for index in 0..MAX_RECORDS {
            let mut included = entry(StoredSubmissionState::Included);
            included.draft_id =
                WalletTransactionDraftId::parse(format!("txdraft-{index}")).expect("unique draft");
            included.updated_at = UnixTimestampMillis::new(index as u64 + 1);
            store.save(&included).expect("barrier saves");
        }

        let mut extra = entry(StoredSubmissionState::Broadcasting);
        extra.draft_id = WalletTransactionDraftId::parse("txdraft-capacity").expect("draft");
        extra.updated_at = UnixTimestampMillis::new(MAX_RECORDS as u64 + 1);
        assert_eq!(
            store.save(&extra),
            Err(SubmissionJournalStoreError::Unavailable)
        );
        assert_eq!(
            store
                .list(&extra.profile_id)
                .expect("existing barriers remain readable")
                .len(),
            MAX_RECORDS
        );
        assert_eq!(
            store
                .load(&extra.profile_id, &extra.draft_id)
                .expect("failed save is atomic"),
            None
        );

        let directory = TestDirectory::new("capacity-barriers");
        let path = directory.path().join("journal.json");
        let json = JsonMidnightSubmissionJournalStore::new(
            MidnightSubmissionJournalConfig::new(path.clone()).expect("valid path"),
        );
        for index in 0..MAX_RECORDS {
            let mut included = entry(StoredSubmissionState::Included);
            included.draft_id =
                WalletTransactionDraftId::parse(format!("txdraft-{index}")).expect("unique draft");
            included.updated_at = UnixTimestampMillis::new(index as u64 + 1);
            json.save(&included).expect("JSON barrier saves");
        }
        let before = fs::read(&path).expect("full journal is readable");
        assert_eq!(
            json.save(&extra),
            Err(SubmissionJournalStoreError::Unavailable)
        );
        assert_eq!(
            fs::read(&path).expect("failed save leaves journal readable"),
            before,
            "a capacity failure must leave the durable barrier set unchanged"
        );
    }

    #[test]
    fn journal_capacity_evicts_the_oldest_failed_attempt_before_a_barrier() {
        let store = MemoryMidnightSubmissionJournalStore::default();
        let mut rejected = entry(StoredSubmissionState::Rejected);
        rejected.draft_id = WalletTransactionDraftId::parse("txdraft-old-failure").expect("draft");
        rejected.updated_at = UnixTimestampMillis::new(1);
        store.save(&rejected).expect("failure saves");
        for index in 1..MAX_RECORDS {
            let mut included = entry(StoredSubmissionState::Included);
            included.draft_id =
                WalletTransactionDraftId::parse(format!("txdraft-{index}")).expect("unique draft");
            included.updated_at = UnixTimestampMillis::new(index as u64 + 1);
            store.save(&included).expect("barrier saves");
        }

        let mut extra = entry(StoredSubmissionState::OutcomeUnknown);
        extra.draft_id = WalletTransactionDraftId::parse("txdraft-new-barrier").expect("draft");
        extra.updated_at = UnixTimestampMillis::new(MAX_RECORDS as u64 + 1);
        store.save(&extra).expect("new barrier replaces failure");
        assert_eq!(
            store
                .load(&rejected.profile_id, &rejected.draft_id)
                .expect("lookup succeeds"),
            None
        );
        assert_eq!(
            store
                .load(&extra.profile_id, &extra.draft_id)
                .expect("lookup succeeds")
                .map(|stored| stored.state),
            Some(StoredSubmissionState::OutcomeUnknown)
        );
    }

    #[test]
    fn journal_rejects_invalid_paths_and_permissive_or_malformed_files() {
        assert_eq!(
            MidnightSubmissionJournalConfig::new("relative.json"),
            Err(MidnightSubmissionJournalConfigError::InvalidPath)
        );
        let directory = TestDirectory::new("invalid");
        let path = directory.path().join("journal.json");
        fs::write(&path, b"{}").expect("fixture writes");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
                .expect("permissions update");
        }
        let store = JsonMidnightSubmissionJournalStore::new(
            MidnightSubmissionJournalConfig::new(path).expect("valid path"),
        );
        assert_eq!(
            store.list(&WalletProfileId::parse("profile-test").expect("profile")),
            Err(SubmissionJournalStoreError::InvalidData)
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt as _, symlink};

            std::os::unix::fs::symlink(directory.path(), directory.path().join("linked"))
                .expect("fixture symlink is created");
            let linked = JsonMidnightSubmissionJournalStore::new(
                MidnightSubmissionJournalConfig::new(
                    directory.path().join("linked/submissions.json"),
                )
                .expect("linked path is structurally valid"),
            );
            assert_eq!(
                linked.save(&entry(StoredSubmissionState::Broadcasting)),
                Err(SubmissionJournalStoreError::InvalidData)
            );

            let target = directory.path().join("outside.json");
            fs::write(&target, b"outside").expect("target fixture writes");
            let direct_link = directory.path().join("direct-link.json");
            symlink(&target, &direct_link).expect("direct symlink is created");
            let linked_file = JsonMidnightSubmissionJournalStore::new(
                MidnightSubmissionJournalConfig::new(direct_link).expect("valid path"),
            );
            assert_eq!(
                linked_file.save(&entry(StoredSubmissionState::Broadcasting)),
                Err(SubmissionJournalStoreError::InvalidData)
            );
            assert_eq!(
                fs::read(target).expect("target remains readable"),
                b"outside"
            );

            let permissive = directory.path().join("permissive");
            fs::create_dir(&permissive).expect("permissive directory is created");
            fs::set_permissions(&permissive, fs::Permissions::from_mode(0o755))
                .expect("permissive mode is set");
            let permissive_store = JsonMidnightSubmissionJournalStore::new(
                MidnightSubmissionJournalConfig::new(permissive.join("journal.json"))
                    .expect("valid path"),
            );
            assert_eq!(
                permissive_store.save(&entry(StoredSubmissionState::Broadcasting)),
                Err(SubmissionJournalStoreError::InvalidData)
            );
        }
    }
}
