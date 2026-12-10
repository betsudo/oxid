// SPDX-License-Identifier: Apache-2.0

#![forbid(unsafe_code)]

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Mutex,
};

use oxid_adapter_store_atomic as store_atomic;
use oxid_identity_application::{DidRecordRepository, DidRecordRepositoryError};
use oxid_identity_domain::{
    DidDocument, DidDocumentMetadata, DidDocumentParts, DidLocalDetails, DidPublicationState,
    DidRecord, DidResolution, DidResolutionMetadata, DidResolutionSource, IdentityProfileId,
    JwkCurve, JwkKeyType, MidnightDid, PublicJwk, Service, ServiceEndpointValue,
    VerificationMethod, VerificationRelationship, VerificationRelationshipEntry,
};
use serde::{Deserialize, Serialize};

mod deployment;

pub use deployment::JsonDidDeploymentOperationRepository;

const PUBLIC_RECORDS_VERSION: u32 = 1;
const NAMED_RECORDS_VERSION: u32 = 2;
const MAX_RECORDS: usize = 128;
const MAX_STORE_BYTES: u64 = 2 * 1_024 * 1_024;
#[cfg(test)]
const STORE_FILE_NAME: &str = "did-records.json";

/// Durable DID documents and private inventory labels. Key and credential
/// material live in separate stores.
pub struct JsonDidRecordRepository {
    path: PathBuf,
    access: Mutex<()>,
}

impl JsonDidRecordRepository {
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            access: Mutex::new(()),
        }
    }

    #[must_use]
    pub fn configured_path(&self) -> &Path {
        &self.path
    }

    fn load_document(&self) -> Result<StoreDocument, DidRecordRepositoryError> {
        if let Some(parent) = self.path.parent() {
            store_atomic::reject_non_private_directory(parent).map_err(map_store_error)?;
        }
        let max_bytes = usize::try_from(MAX_STORE_BYTES).unwrap_or(usize::MAX);
        let Some(bytes) = store_atomic::read_owner_private_bounded(&self.path, max_bytes)
            .map_err(map_store_error)?
        else {
            return Ok(StoreDocument::default());
        };
        let document: StoreDocument =
            serde_json::from_slice(&bytes).map_err(|_| DidRecordRepositoryError::Integrity)?;
        validate_document(&document)?;
        Ok(document)
    }

    fn save_document(&self, mut document: StoreDocument) -> Result<(), DidRecordRepositoryError> {
        document.schema_version = schema_version_for(&document.records);
        validate_document(&document)?;
        let bytes = serde_json::to_vec_pretty(&document)
            .map_err(|_| DidRecordRepositoryError::Unavailable)?;
        if bytes.len() as u64 > MAX_STORE_BYTES {
            return Err(DidRecordRepositoryError::CapacityExceeded);
        }
        store_atomic::write_owner_private(&self.path, &bytes).map_err(map_store_error)
    }
}

/// DID inventory snapshot carried only inside an authenticated wallet archive.
/// It reuses the strict standalone store schema and validation.
pub fn encode_portable_did_snapshot(
    records: &[DidRecord],
) -> Result<Vec<u8>, DidRecordRepositoryError> {
    if records.len() > MAX_RECORDS {
        return Err(DidRecordRepositoryError::CapacityExceeded);
    }
    let records = records.iter().map(StoredRecord::from).collect::<Vec<_>>();
    let document = StoreDocument {
        schema_version: schema_version_for(&records),
        records,
    };
    validate_document(&document)?;
    let bytes = serde_json::to_vec(&document).map_err(|_| DidRecordRepositoryError::Integrity)?;
    if bytes.len() as u64 > MAX_STORE_BYTES {
        return Err(DidRecordRepositoryError::CapacityExceeded);
    }
    Ok(bytes)
}

/// Strictly decodes and revalidates every DID record in a wallet archive.
pub fn decode_portable_did_snapshot(
    bytes: &[u8],
) -> Result<Vec<DidRecord>, DidRecordRepositoryError> {
    if bytes.is_empty() || bytes.len() as u64 > MAX_STORE_BYTES {
        return Err(DidRecordRepositoryError::Integrity);
    }
    let document: StoreDocument =
        serde_json::from_slice(bytes).map_err(|_| DidRecordRepositoryError::Integrity)?;
    validate_document(&document)?;
    records_from_document(&document)
}

const fn map_store_error(error: store_atomic::AtomicStoreError) -> DidRecordRepositoryError {
    match error {
        store_atomic::AtomicStoreError::Integrity => DidRecordRepositoryError::Integrity,
        store_atomic::AtomicStoreError::Unavailable => DidRecordRepositoryError::Unavailable,
    }
}

impl DidRecordRepository for JsonDidRecordRepository {
    fn upsert(&self, record: DidRecord) -> Result<(), DidRecordRepositoryError> {
        let _guard = self
            .access
            .lock()
            .map_err(|_| DidRecordRepositoryError::Unavailable)?;
        let mut document = self.load_document()?;
        let profile = record.profile_id().as_str();
        let did = record.resolution().document().id().as_str();
        if let Some(existing) = document
            .records
            .iter_mut()
            .find(|entry| entry.profile_id == profile && entry.resolution.document.id == did)
        {
            let updated = StoredRecord::from(&record);
            existing.resolution = updated.resolution;
            existing.publication_state = updated.publication_state;
        } else {
            if document.records.len() >= MAX_RECORDS {
                return Err(DidRecordRepositoryError::CapacityExceeded);
            }
            document.records.push(StoredRecord::from(&record));
        }
        self.save_document(document)
    }

    fn set_local_details(
        &self,
        profile_id: &IdentityProfileId,
        did: &MidnightDid,
        details: DidLocalDetails,
    ) -> Result<(), DidRecordRepositoryError> {
        let _guard = self
            .access
            .lock()
            .map_err(|_| DidRecordRepositoryError::Unavailable)?;
        let mut document = self.load_document()?;
        let entry = document
            .records
            .iter_mut()
            .find(|entry| {
                entry.profile_id == profile_id.as_str()
                    && entry.resolution.document.id == did.as_str()
            })
            .ok_or(DidRecordRepositoryError::NotFound)?;
        entry.local_details = Some(StoredLocalDetails::from(&details));
        self.save_document(document)
    }

    fn list(
        &self,
        profile_id: &IdentityProfileId,
    ) -> Result<Vec<DidRecord>, DidRecordRepositoryError> {
        let _guard = self
            .access
            .lock()
            .map_err(|_| DidRecordRepositoryError::Unavailable)?;
        records_from_document(&self.load_document()?).map(|records| {
            records
                .into_iter()
                .filter(|record| record.profile_id() == profile_id)
                .collect()
        })
    }

    fn get(
        &self,
        profile_id: &IdentityProfileId,
        did: &MidnightDid,
    ) -> Result<DidRecord, DidRecordRepositoryError> {
        self.list(profile_id)?
            .into_iter()
            .find(|record| record.resolution().document().id() == did)
            .ok_or(DidRecordRepositoryError::NotFound)
    }

    fn remove(
        &self,
        profile_id: &IdentityProfileId,
        did: &MidnightDid,
    ) -> Result<(), DidRecordRepositoryError> {
        let _guard = self
            .access
            .lock()
            .map_err(|_| DidRecordRepositoryError::Unavailable)?;
        let mut document = self.load_document()?;
        let before = document.records.len();
        document.records.retain(|entry| {
            entry.profile_id != profile_id.as_str() || entry.resolution.document.id != did.as_str()
        });
        if document.records.len() == before {
            return Err(DidRecordRepositoryError::NotFound);
        }
        self.save_document(document)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoreDocument {
    schema_version: u32,
    records: Vec<StoredRecord>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredRecord {
    profile_id: String,
    resolution: StoredResolution,
    #[serde(default = "unknown_publication_state")]
    publication_state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local_details: Option<StoredLocalDetails>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct StoredLocalDetails {
    name: String,
    description: Option<String>,
}

impl From<&DidLocalDetails> for StoredLocalDetails {
    fn from(details: &DidLocalDetails) -> Self {
        Self {
            name: details.name().to_owned(),
            description: details.description().map(str::to_owned),
        }
    }
}

fn unknown_publication_state() -> String {
    "unknown".to_owned()
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredResolution {
    document: StoredDocument,
    document_metadata: StoredMetadata,
    content_type: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredDocument {
    contexts: Vec<String>,
    id: String,
    controllers: Vec<String>,
    also_known_as: Vec<String>,
    verification_methods: Vec<StoredMethod>,
    relationships: Vec<StoredRelationship>,
    services: Vec<StoredService>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredMethod {
    id: String,
    controller: String,
    public_key_jwk: StoredJwk,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredJwk {
    key_type: String,
    curve: String,
    x: String,
    y: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredRelationship {
    relationship: String,
    method_ids: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredService {
    id: String,
    types: Vec<String>,
    endpoints: Vec<StoredEndpoint>,
    endpoint_was_array: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredEndpoint {
    value: String,
    json_object: bool,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredMetadata {
    created: Option<String>,
    updated: Option<String>,
    deactivated: Option<bool>,
    version_id: Option<String>,
    next_update: Option<String>,
    next_version_id: Option<String>,
    equivalent_ids: Vec<String>,
    canonical_id: Option<String>,
}

impl Default for StoreDocument {
    fn default() -> Self {
        Self {
            schema_version: PUBLIC_RECORDS_VERSION,
            records: Vec::new(),
        }
    }
}

impl From<&DidRecord> for StoredRecord {
    fn from(record: &DidRecord) -> Self {
        let resolution = record.resolution();
        let document = resolution.document();
        let metadata = resolution.document_metadata();
        Self {
            profile_id: record.profile_id().as_str().to_owned(),
            publication_state: match record.publication_state() {
                DidPublicationState::Published => "published".to_owned(),
                DidPublicationState::Unpublished => "unpublished".to_owned(),
                DidPublicationState::Unknown => "unknown".to_owned(),
            },
            local_details: record.local_details().map(StoredLocalDetails::from),
            resolution: StoredResolution {
                document: StoredDocument {
                    contexts: document.contexts().to_vec(),
                    id: document.id().as_str().to_owned(),
                    controllers: vec![document.id().as_str().to_owned()],
                    also_known_as: document.also_known_as().to_vec(),
                    verification_methods: document
                        .verification_methods()
                        .iter()
                        .map(|method| StoredMethod {
                            id: method.id().to_owned(),
                            controller: method.controller().as_str().to_owned(),
                            public_key_jwk: StoredJwk {
                                key_type: method.public_key_jwk().key_type().as_str().to_owned(),
                                curve: method.public_key_jwk().curve().as_str().to_owned(),
                                x: method.public_key_jwk().x().to_owned(),
                                y: method.public_key_jwk().y().map(str::to_owned),
                            },
                        })
                        .collect(),
                    relationships: document
                        .relationships()
                        .iter()
                        .map(|entry| StoredRelationship {
                            relationship: entry.relationship().as_str().to_owned(),
                            method_ids: entry.method_ids().to_vec(),
                        })
                        .collect(),
                    services: document
                        .services()
                        .iter()
                        .map(|service| StoredService {
                            id: service.id().to_owned(),
                            types: service.types().to_vec(),
                            endpoints: service
                                .endpoints()
                                .iter()
                                .map(|endpoint| StoredEndpoint {
                                    value: endpoint.value().to_owned(),
                                    json_object: endpoint.is_json_object(),
                                })
                                .collect(),
                            endpoint_was_array: service.endpoint_was_array(),
                        })
                        .collect(),
                },
                document_metadata: StoredMetadata {
                    created: metadata.created.clone(),
                    updated: metadata.updated.clone(),
                    deactivated: metadata.deactivated,
                    version_id: metadata.version_id.clone(),
                    next_update: metadata.next_update.clone(),
                    next_version_id: metadata.next_version_id.clone(),
                    equivalent_ids: metadata.equivalent_ids.clone(),
                    canonical_id: metadata.canonical_id.clone(),
                },
                content_type: resolution.resolution_metadata().content_type.clone(),
            },
        }
    }
}

fn schema_version_for(records: &[StoredRecord]) -> u32 {
    if records.iter().any(|entry| entry.local_details.is_some()) {
        NAMED_RECORDS_VERSION
    } else {
        PUBLIC_RECORDS_VERSION
    }
}

fn validate_document(document: &StoreDocument) -> Result<(), DidRecordRepositoryError> {
    if document.schema_version != schema_version_for(&document.records)
        || document.records.len() > MAX_RECORDS
    {
        return Err(DidRecordRepositoryError::Integrity);
    }
    let records = records_from_document(document)?;
    let unique = records
        .iter()
        .map(|record| {
            (
                record.profile_id().as_str(),
                record.resolution().document().id().as_str(),
            )
        })
        .collect::<BTreeSet<_>>();
    if unique.len() != records.len() {
        return Err(DidRecordRepositoryError::Integrity);
    }
    Ok(())
}

fn records_from_document(
    document: &StoreDocument,
) -> Result<Vec<DidRecord>, DidRecordRepositoryError> {
    document
        .records
        .iter()
        .map(StoredRecord::to_domain)
        .collect()
}

impl StoredRecord {
    fn to_domain(&self) -> Result<DidRecord, DidRecordRepositoryError> {
        let profile = IdentityProfileId::parse(self.profile_id.clone())
            .map_err(|_| DidRecordRepositoryError::Integrity)?;
        let subject = MidnightDid::parse(self.resolution.document.id.clone())
            .map_err(|_| DidRecordRepositoryError::Integrity)?;
        let controllers = self
            .resolution
            .document
            .controllers
            .iter()
            .map(|value| {
                MidnightDid::parse(value.clone()).map_err(|_| DidRecordRepositoryError::Integrity)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let methods = self
            .resolution
            .document
            .verification_methods
            .iter()
            .map(|method| {
                let key_type = match method.public_key_jwk.key_type.as_str() {
                    "OKP" => JwkKeyType::Okp,
                    "EC" => JwkKeyType::Ec,
                    _ => return Err(DidRecordRepositoryError::Integrity),
                };
                let curve = match method.public_key_jwk.curve.as_str() {
                    "Ed25519" => JwkCurve::Ed25519,
                    "X25519" => JwkCurve::X25519,
                    "Jubjub" => JwkCurve::Jubjub,
                    "P-256" => JwkCurve::P256,
                    "secp256k1" => JwkCurve::Secp256k1,
                    "BLS12381G1" => JwkCurve::Bls12381G1,
                    "BLS12381G2" => JwkCurve::Bls12381G2,
                    _ => return Err(DidRecordRepositoryError::Integrity),
                };
                let jwk = PublicJwk::new(
                    key_type,
                    curve,
                    method.public_key_jwk.x.clone(),
                    method.public_key_jwk.y.clone(),
                )
                .map_err(|_| DidRecordRepositoryError::Integrity)?;
                let controller = MidnightDid::parse(method.controller.clone())
                    .map_err(|_| DidRecordRepositoryError::Integrity)?;
                VerificationMethod::new(&subject, &method.id, controller, jwk)
                    .map_err(|_| DidRecordRepositoryError::Integrity)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let relationships = self
            .resolution
            .document
            .relationships
            .iter()
            .map(|entry| {
                let relationship = match entry.relationship.as_str() {
                    "authentication" => VerificationRelationship::Authentication,
                    "assertionMethod" => VerificationRelationship::AssertionMethod,
                    "keyAgreement" => VerificationRelationship::KeyAgreement,
                    "capabilityInvocation" => VerificationRelationship::CapabilityInvocation,
                    "capabilityDelegation" => VerificationRelationship::CapabilityDelegation,
                    _ => return Err(DidRecordRepositoryError::Integrity),
                };
                Ok(VerificationRelationshipEntry::new(
                    relationship,
                    entry.method_ids.clone(),
                ))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let services = self
            .resolution
            .document
            .services
            .iter()
            .map(|service| {
                let endpoints = service
                    .endpoints
                    .iter()
                    .map(|endpoint| {
                        if endpoint.json_object {
                            ServiceEndpointValue::json_object(endpoint.value.clone())
                        } else {
                            ServiceEndpointValue::uri(endpoint.value.clone())
                        }
                    })
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| DidRecordRepositoryError::Integrity)?;
                Service::new(
                    &service.id,
                    service.types.clone(),
                    endpoints,
                    service.endpoint_was_array,
                )
                .map_err(|_| DidRecordRepositoryError::Integrity)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let document = DidDocument::new(DidDocumentParts {
            contexts: self.resolution.document.contexts.clone(),
            id: subject,
            controllers,
            also_known_as: self.resolution.document.also_known_as.clone(),
            verification_methods: methods,
            relationships,
            services,
        })
        .map_err(|_| DidRecordRepositoryError::Integrity)?;
        let metadata = &self.resolution.document_metadata;
        if self
            .resolution
            .content_type
            .as_deref()
            .is_some_and(|value| {
                !matches!(value, "application/did+ld+json" | "application/did+json")
            })
        {
            return Err(DidRecordRepositoryError::Integrity);
        }
        let resolution = DidResolution::new(
            document,
            DidDocumentMetadata {
                created: metadata.created.clone(),
                updated: metadata.updated.clone(),
                deactivated: metadata.deactivated,
                version_id: metadata.version_id.clone(),
                next_update: metadata.next_update.clone(),
                next_version_id: metadata.next_version_id.clone(),
                equivalent_ids: metadata.equivalent_ids.clone(),
                canonical_id: metadata.canonical_id.clone(),
            },
            DidResolutionMetadata {
                content_type: self.resolution.content_type.clone(),
            },
            DidResolutionSource::Stored,
        );
        let publication_state = match self.publication_state.as_str() {
            "published" => DidPublicationState::Published,
            "unpublished" => DidPublicationState::Unpublished,
            "unknown" => DidPublicationState::Unknown,
            _ => return Err(DidRecordRepositoryError::Integrity),
        };
        let local_details = self
            .local_details
            .as_ref()
            .map(|details| {
                DidLocalDetails::new(
                    &details.name,
                    details.description.as_deref().unwrap_or_default(),
                )
            })
            .transpose()
            .map_err(|_| DidRecordRepositoryError::Integrity)?;
        Ok(DidRecord::new(profile, resolution)
            .with_publication_state(publication_state)
            .with_local_details(local_details))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use oxid_identity_domain::{DID_CONTEXT, JWK_CONTEXT};
    use std::{
        env,
        sync::atomic::{AtomicU64, Ordering},
    };

    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    struct Store {
        root: PathBuf,
        path: PathBuf,
    }
    impl Store {
        fn new() -> Self {
            let root = env::temp_dir().join(format!(
                "oxid-did-store-{}-{}",
                std::process::id(),
                SEQUENCE.fetch_add(1, Ordering::Relaxed)
            ));
            Self {
                path: root.join("private").join(STORE_FILE_NAME),
                root,
            }
        }
    }
    impl Drop for Store {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[cfg(unix)]
    struct PermissionGuard {
        path: PathBuf,
        original: fs::Permissions,
    }

    #[cfg(unix)]
    impl PermissionGuard {
        fn set(path: &Path, mode: u32) -> Self {
            use std::os::unix::fs::PermissionsExt as _;

            let original = fs::metadata(path)
                .expect("permission metadata")
                .permissions();
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("set permissions");
            Self {
                path: path.to_owned(),
                original,
            }
        }
    }

    #[cfg(unix)]
    impl Drop for PermissionGuard {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.path, self.original.clone());
        }
    }

    fn record(profile: &str) -> DidRecord {
        record_with_deactivation(profile, None)
    }

    fn record_with_deactivation(profile: &str, deactivated: Option<bool>) -> DidRecord {
        let profile = IdentityProfileId::parse(profile).expect("profile");
        let did =
            MidnightDid::parse(format!("did:midnight:undeployed:{}", "a".repeat(64))).expect("DID");
        let document = DidDocument::new(DidDocumentParts {
            contexts: vec![DID_CONTEXT.to_owned(), JWK_CONTEXT.to_owned()],
            id: did.clone(),
            controllers: vec![did],
            also_known_as: Vec::new(),
            verification_methods: Vec::new(),
            relationships: Vec::new(),
            services: Vec::new(),
        })
        .expect("document");
        DidRecord::new(
            profile,
            DidResolution::new(
                document,
                DidDocumentMetadata {
                    deactivated,
                    ..DidDocumentMetadata::default()
                },
                DidResolutionMetadata::default(),
                DidResolutionSource::Standalone,
            ),
        )
    }

    #[test]
    fn reopens_profile_scoped_public_records_replaces_and_forgets_them() {
        let store = Store::new();
        let repository = JsonDidRecordRepository::new(&store.path);
        repository.upsert(record("profile_one")).expect("save");
        repository
            .upsert(record_with_deactivation("profile_one", Some(true)))
            .expect("replace");
        repository.upsert(record("profile_two")).expect("save");
        let reopened = JsonDidRecordRepository::new(&store.path);
        let profile = IdentityProfileId::parse("profile_one").expect("profile");
        let records = reopened.list(&profile).expect("list");
        assert_eq!(records.len(), 1);
        assert_eq!(
            records[0].resolution().source(),
            DidResolutionSource::Stored
        );
        assert_eq!(
            records[0].resolution().document_metadata().deactivated,
            Some(true)
        );
        reopened
            .remove(&profile, records[0].resolution().document().id())
            .expect("remove");
        assert!(reopened.list(&profile).expect("list").is_empty());
    }

    #[test]
    fn local_details_are_profile_scoped_and_survive_refresh_and_backup() {
        let store = Store::new();
        let repository = JsonDidRecordRepository::new(&store.path);
        let original = record("profile_one");
        let profile = original.profile_id().clone();
        let did = original.resolution().document().id().clone();
        let other_profile = IdentityProfileId::parse("profile_two").expect("profile");
        repository.upsert(original).expect("save original");
        repository
            .upsert(record("profile_two"))
            .expect("save other profile");
        assert!(
            repository
                .get(&profile, &did)
                .expect("existing record")
                .local_details()
                .is_none()
        );

        let details =
            DidLocalDetails::new(" Personal ", " For work events ").expect("valid details");
        repository
            .set_local_details(&profile, &did, details.clone())
            .expect("save details");
        repository
            .upsert(record_with_deactivation("profile_one", Some(true)))
            .expect("save new document");

        let reopened = JsonDidRecordRepository::new(&store.path);
        let saved = reopened.get(&profile, &did).expect("reopen named record");
        assert_eq!(saved.local_details(), Some(&details));
        assert_eq!(
            saved.resolution().document_metadata().deactivated,
            Some(true)
        );
        assert!(
            reopened
                .get(&other_profile, &did)
                .expect("other profile")
                .local_details()
                .is_none()
        );

        let on_disk: serde_json::Value =
            serde_json::from_slice(&fs::read(&store.path).expect("read named store"))
                .expect("decode named store");
        assert_eq!(on_disk["schemaVersion"], NAMED_RECORDS_VERSION);
        let bytes = encode_portable_did_snapshot(&[saved]).expect("encode");
        let mut snapshot: serde_json::Value = serde_json::from_slice(&bytes).expect("decode JSON");
        assert_eq!(snapshot["schemaVersion"], NAMED_RECORDS_VERSION);
        let restored = decode_portable_did_snapshot(&bytes).expect("decode");
        assert_eq!(restored[0].local_details(), Some(&details));

        snapshot["schemaVersion"] = PUBLIC_RECORDS_VERSION.into();
        let mismatched = serde_json::to_vec(&snapshot).expect("encode mismatched version");
        assert_eq!(
            decode_portable_did_snapshot(&mismatched),
            Err(DidRecordRepositoryError::Integrity)
        );
        let legacy = encode_portable_did_snapshot(&[record("profile_old")]).expect("encode v1");
        let legacy_json: serde_json::Value =
            serde_json::from_slice(&legacy).expect("decode v1 JSON");
        assert_eq!(legacy_json["schemaVersion"], PUBLIC_RECORDS_VERSION);
        let decoded = decode_portable_did_snapshot(&legacy).expect("read public v1");
        assert!(decoded[0].local_details().is_none());
    }

    fn rich_record(profile: &str) -> DidRecord {
        let profile = IdentityProfileId::parse(profile).expect("profile");
        let did =
            MidnightDid::parse(format!("did:midnight:undeployed:{}", "b".repeat(64))).expect("DID");
        let signing = VerificationMethod::new(
            &did,
            "#signing",
            did.clone(),
            PublicJwk::new(JwkKeyType::Okp, JwkCurve::Ed25519, "A".repeat(43), None)
                .expect("signing JWK"),
        )
        .expect("signing method");
        let agreement = VerificationMethod::new(
            &did,
            "#agreement",
            did.clone(),
            PublicJwk::new(JwkKeyType::Okp, JwkCurve::X25519, "A".repeat(43), None)
                .expect("agreement JWK"),
        )
        .expect("agreement method");
        let document = DidDocument::new(DidDocumentParts {
            contexts: vec![DID_CONTEXT.to_owned(), JWK_CONTEXT.to_owned()],
            id: did.clone(),
            controllers: vec![did.clone()],
            also_known_as: vec!["https://example.test/identity".to_owned()],
            verification_methods: vec![signing.clone(), agreement.clone()],
            relationships: vec![
                VerificationRelationshipEntry::new(
                    VerificationRelationship::Authentication,
                    vec![signing.id().to_owned()],
                ),
                VerificationRelationshipEntry::new(
                    VerificationRelationship::KeyAgreement,
                    vec![agreement.id().to_owned()],
                ),
            ],
            services: vec![
                Service::new(
                    format!("{did}#messages"),
                    vec!["DIDCommMessaging".to_owned()],
                    vec![
                        ServiceEndpointValue::uri("https://example.test/messages")
                            .expect("URI endpoint"),
                        ServiceEndpointValue::json_object(
                            r#"{"uri":"https://example.test/relay"}"#,
                        )
                        .expect("JSON endpoint"),
                    ],
                    true,
                )
                .expect("service"),
            ],
        })
        .expect("document");
        DidRecord::new(
            profile,
            DidResolution::new(
                document,
                DidDocumentMetadata {
                    created: Some("2026-08-01T00:00:00Z".to_owned()),
                    updated: Some("2026-08-02T00:00:00Z".to_owned()),
                    deactivated: Some(false),
                    version_id: Some("version-2".to_owned()),
                    next_update: Some("2026-09-01T00:00:00Z".to_owned()),
                    next_version_id: Some("version-3".to_owned()),
                    equivalent_ids: vec![did.as_str().to_owned()],
                    canonical_id: Some(did.as_str().to_owned()),
                },
                DidResolutionMetadata {
                    content_type: Some("application/did+json".to_owned()),
                },
                DidResolutionSource::Standalone,
            ),
        )
        .with_publication_state(DidPublicationState::Published)
    }

    #[test]
    fn portable_did_snapshot_round_trips_the_complete_public_schema() {
        let original = rich_record("profile_portable");
        let bytes = encode_portable_did_snapshot(std::slice::from_ref(&original))
            .expect("snapshot encodes");
        let decoded = decode_portable_did_snapshot(&bytes).expect("snapshot decodes");
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].profile_id(), original.profile_id());
        assert_eq!(decoded[0].publication_state(), original.publication_state());
        assert_eq!(
            decoded[0].resolution().document(),
            original.resolution().document()
        );
        assert_eq!(
            decoded[0].resolution().document_metadata(),
            original.resolution().document_metadata()
        );
        assert_eq!(
            decoded[0].resolution().resolution_metadata(),
            original.resolution().resolution_metadata()
        );
        assert_eq!(
            decoded[0].resolution().source(),
            DidResolutionSource::Stored
        );
    }

    #[test]
    fn legacy_snapshot_without_publication_state_is_loaded_as_unknown() {
        let original = rich_record("profile_legacy");
        let encoded = encode_portable_did_snapshot(std::slice::from_ref(&original))
            .expect("snapshot encodes");
        let mut legacy: serde_json::Value =
            serde_json::from_slice(&encoded).expect("snapshot is JSON");
        legacy["records"][0]
            .as_object_mut()
            .expect("record object")
            .remove("publicationState");
        let decoded = decode_portable_did_snapshot(
            &serde_json::to_vec(&legacy).expect("legacy snapshot encodes"),
        )
        .expect("legacy snapshot decodes");
        assert_eq!(decoded[0].publication_state(), DidPublicationState::Unknown);
    }

    #[test]
    fn rejects_malformed_wrong_schema_and_unknown_fields_without_echoing_contents() {
        let documents = [
            br#"{"schemaVersion":1,"records":["private-store-sentinel""#.as_slice(),
            br#"{"schemaVersion":3,"records":[]}"#.as_slice(),
            br#"{"schemaVersion":1,"records":[],"unexpected":true}"#.as_slice(),
        ];
        let profile = IdentityProfileId::parse("profile_one").expect("profile");
        for bytes in documents {
            let store = Store::new();
            store_atomic::write_owner_private(&store.path, bytes).expect("write fixture");
            let error = JsonDidRecordRepository::new(&store.path)
                .list(&profile)
                .expect_err("invalid store must fail");
            assert_eq!(error, DidRecordRepositoryError::Integrity);
            let diagnostic = format!("{error:?} {error}");
            assert!(!diagnostic.contains("private-store-sentinel"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn rejects_permissive_store_permissions() {
        use std::os::unix::fs::PermissionsExt as _;

        let store = Store::new();
        let repository = JsonDidRecordRepository::new(&store.path);
        repository.upsert(record("profile_one")).expect("save");
        fs::set_permissions(&store.path, fs::Permissions::from_mode(0o644)).expect("chmod");
        assert_eq!(
            repository.list(&IdentityProfileId::parse("profile_one").expect("profile")),
            Err(DidRecordRepositoryError::Integrity)
        );
    }

    #[cfg(unix)]
    #[test]
    fn failed_replacement_preserves_the_previous_document() {
        let store = Store::new();
        let repository = JsonDidRecordRepository::new(&store.path);
        repository.upsert(record("profile_one")).expect("save");
        let original = fs::read(&store.path).expect("original document");
        let parent = store.path.parent().expect("parent");
        let permission_guard = PermissionGuard::set(parent, 0o500);
        let result = repository.upsert(record_with_deactivation("profile_one", Some(true)));
        drop(permission_guard);
        assert_eq!(result, Err(DidRecordRepositoryError::Unavailable));
        assert_eq!(fs::read(&store.path).expect("preserved document"), original);
        let profile = IdentityProfileId::parse("profile_one").expect("profile");
        let did =
            MidnightDid::parse(format!("did:midnight:undeployed:{}", "a".repeat(64))).expect("DID");
        let restored = JsonDidRecordRepository::new(&store.path)
            .get(&profile, &did)
            .expect("restored record");
        assert_eq!(restored.resolution().document_metadata().deactivated, None);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinks() {
        use std::os::unix::fs::symlink;

        let store = Store::new();
        fs::create_dir_all(store.path.parent().expect("parent")).expect("directory");
        let target = store.root.join("target.json");
        fs::write(&target, br#"{"schemaVersion":1,"records":[]}"#).expect("target");
        symlink(&target, &store.path).expect("symlink");
        assert_eq!(
            JsonDidRecordRepository::new(&store.path)
                .list(&IdentityProfileId::parse("profile_one").expect("profile")),
            Err(DidRecordRepositoryError::Integrity)
        );
    }
}
