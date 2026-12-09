// SPDX-License-Identifier: Apache-2.0

#![forbid(unsafe_code)]

use std::{error::Error, fmt, future::Future, pin::Pin, sync::Arc};

use oxid_foundation::OpaqueIdError;
pub use oxid_identity_domain::{
    DidDocument, DidLocalDetails, DidPublicationState, DidRecord, DidResolution,
    DidResolutionSource, IdentityProfileId, JwkCurve, MidnightDid, MidnightDidError,
    MidnightNetwork, VerificationRelationship,
};

mod approval;
mod credential_issuance;
mod credential_presentation;
mod deployment;
mod lifecycle;
mod self_issued_authentication;

pub use approval::*;
pub use credential_issuance::*;
pub use credential_presentation::*;
pub use deployment::*;
pub use lifecycle::*;
pub use self_issued_authentication::*;

pub type DidResolutionPortFuture<'a> =
    Pin<Box<dyn Future<Output = Result<DidResolution, DidResolutionPortError>> + Send + 'a>>;

/// Resolver boundary. Implementations may call a configured service or a
/// deliberately narrow standalone fixture, but never receive a profile scope.
pub trait DidResolutionPort: Send + Sync {
    fn resolve<'a>(&'a self, did: &'a MidnightDid) -> DidResolutionPortFuture<'a>;

    fn refresh_availability(&self, _: &MidnightDid) -> DidRefreshAvailability {
        DidRefreshAvailability::Unavailable
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DidRefreshAvailability {
    Available,
    NotApplicable,
    LocalUnpublished,
    Unavailable,
    Unknown,
}

pub type DidPublicationPortFuture<'a> =
    Pin<Box<dyn Future<Output = Result<(), DidPublicationPortError>> + Send + 'a>>;

/// Explicit egress boundary for making one public DID resolution available to
/// an external resolver. Composition must keep this capability absent unless a
/// reviewed environment deliberately provides it.
pub trait DidPublicationPort: Send + Sync {
    fn publish<'a>(&'a self, resolution: DidResolution) -> DidPublicationPortFuture<'a>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DidPublicationPortError {
    Unavailable,
    InvalidConfiguration,
    InvalidCapability,
    Rejected,
}

impl fmt::Display for DidPublicationPortError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Unavailable => "DID publication capability is unavailable",
            Self::InvalidConfiguration => "DID publication configuration is invalid",
            Self::InvalidCapability => "DID publication authorization is invalid",
            Self::Rejected => "DID publication was rejected",
        })
    }
}

impl Error for DidPublicationPortError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DidResolutionPortError {
    Unavailable,
    NotFound,
    InvalidDid,
    MethodNotSupported,
    InvalidResponse,
    Rejected,
}

impl fmt::Display for DidResolutionPortError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Unavailable => "DID resolution capability is unavailable",
            Self::NotFound => "DID was not found",
            Self::InvalidDid => "DID resolver rejected the identifier",
            Self::MethodNotSupported => "DID method is not supported by the resolver",
            Self::InvalidResponse => "DID resolver returned an invalid response",
            Self::Rejected => "DID resolution was rejected",
        })
    }
}

impl Error for DidResolutionPortError {}

/// Profile-scoped DID document and private inventory metadata persistence boundary.
pub trait DidRecordRepository: Send + Sync {
    /// Document refreshes preserve the local details of any existing entry.
    fn upsert(&self, record: DidRecord) -> Result<(), DidRecordRepositoryError>;
    /// Updates private metadata without replacing the stored public document.
    fn set_local_details(
        &self,
        _profile_id: &IdentityProfileId,
        _did: &MidnightDid,
        _details: DidLocalDetails,
    ) -> Result<(), DidRecordRepositoryError> {
        Err(DidRecordRepositoryError::Unavailable)
    }
    fn list(
        &self,
        profile_id: &IdentityProfileId,
    ) -> Result<Vec<DidRecord>, DidRecordRepositoryError>;
    fn get(
        &self,
        profile_id: &IdentityProfileId,
        did: &MidnightDid,
    ) -> Result<DidRecord, DidRecordRepositoryError>;
    fn remove(
        &self,
        profile_id: &IdentityProfileId,
        did: &MidnightDid,
    ) -> Result<(), DidRecordRepositoryError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DidRecordRepositoryError {
    NotFound,
    CapacityExceeded,
    Integrity,
    Unavailable,
}

impl fmt::Display for DidRecordRepositoryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::NotFound => "DID record was not found",
            Self::CapacityExceeded => "DID record capacity was exceeded",
            Self::Integrity => "DID record storage failed integrity validation",
            Self::Unavailable => "DID record storage is unavailable",
        })
    }
}

impl Error for DidRecordRepositoryError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolveDidCommand {
    pub profile_id: String,
    pub did: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DidRecordQuery {
    pub profile_id: String,
    pub did: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListDidRecordsQuery {
    pub profile_id: String,
}

pub const PUBLISH_DID_TO_TEST_ISSUER_INTENT: &str = "MAKE_DID_AVAILABLE_TO_TEST_ISSUER";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishDidCommand {
    pub profile_id: String,
    pub did: String,
    pub confirmed: bool,
    pub intent: String,
}

pub trait ResolveDidUseCase: Send + Sync {
    fn execute<'a>(&'a self, command: ResolveDidCommand) -> DidRecordViewFuture<'a>;
}

pub type DidRecordViewFuture<'a> =
    Pin<Box<dyn Future<Output = Result<DidRecordView, DidOperationError>> + Send + 'a>>;

pub trait ListDidRecordsUseCase: Send + Sync {
    fn execute(&self, query: ListDidRecordsQuery) -> Result<Vec<DidRecordView>, DidOperationError>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveDidDetailsCommand {
    pub profile_id: String,
    pub did: String,
    pub details: DidLocalDetails,
}

pub trait SaveDidDetailsUseCase: Send + Sync {
    fn execute(&self, command: SaveDidDetailsCommand) -> Result<(), DidOperationError>;
}

pub trait GetDidRecordUseCase: Send + Sync {
    fn execute(&self, query: DidRecordQuery) -> Result<DidRecordView, DidOperationError>;
}

pub trait ForgetDidUseCase: Send + Sync {
    fn execute(&self, command: DidRecordQuery) -> Result<(), DidOperationError>;
}

pub trait PublishDidUseCase: Send + Sync {
    fn execute<'a>(&'a self, command: PublishDidCommand) -> DidPublicationUseCaseFuture<'a>;
}

pub type DidPublicationUseCaseFuture<'a> =
    Pin<Box<dyn Future<Output = Result<(), DidOperationError>> + Send + 'a>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DidOperationError {
    InvalidProfileIdentifier(OpaqueIdError),
    InvalidDid(MidnightDidError),
    Resolution(DidResolutionPortError),
    Persistence(DidRecordRepositoryError),
    Lifecycle(DidLifecyclePortError),
    Publication(DidPublicationPortError),
    InvalidNetwork,
    EmptyPayload,
    PayloadTooLarge,
    ConfirmationRequired,
    InvalidConfirmation,
    Approval(DidApprovalError),
    CredentialIssuance(CredentialIssuanceFlowError),
    CredentialPresentation(CredentialPresentationFlowError),
    SelfIssuedAuthentication(SelfIssuedAuthenticationFlowError),
    RetainedRecordChanged,
    SubjectMismatch,
}

impl fmt::Display for DidOperationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidProfileIdentifier(error) => error.fmt(formatter),
            Self::InvalidDid(error) => error.fmt(formatter),
            Self::Resolution(error) => error.fmt(formatter),
            Self::Persistence(error) => error.fmt(formatter),
            Self::Lifecycle(error) => error.fmt(formatter),
            Self::Publication(error) => error.fmt(formatter),
            Self::InvalidNetwork => formatter.write_str("Midnight DID network is unsupported"),
            Self::EmptyPayload => formatter.write_str("DID signing payload must not be empty"),
            Self::PayloadTooLarge => {
                formatter.write_str("DID signing payload exceeds the application limit")
            }
            Self::ConfirmationRequired => formatter.write_str("explicit confirmation is required"),
            Self::InvalidConfirmation => formatter.write_str("confirmation intent is invalid"),
            Self::Approval(error) => write!(formatter, "{error}"),
            Self::CredentialIssuance(error) => write!(formatter, "{error}"),
            Self::CredentialPresentation(error) => write!(formatter, "{error}"),
            Self::SelfIssuedAuthentication(error) => write!(formatter, "{error}"),
            Self::RetainedRecordChanged => formatter.write_str("retained DID record changed"),
            Self::SubjectMismatch => {
                formatter.write_str("resolved DID document subject does not match the request")
            }
        }
    }
}

impl Error for DidOperationError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicJwkView {
    pub key_type: String,
    pub curve: String,
    pub x: String,
    pub y: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerificationMethodView {
    pub id: String,
    pub controller: String,
    pub public_key_jwk: PublicJwkView,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerificationRelationshipView {
    pub relationship: String,
    pub method_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceEndpointView {
    pub value: String,
    pub is_json_object: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DidServiceView {
    pub id: String,
    pub types: Vec<String>,
    pub endpoints: Vec<ServiceEndpointView>,
    pub endpoint_was_array: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DidDocumentView {
    pub contexts: Vec<String>,
    pub id: String,
    pub network: String,
    pub also_known_as: Vec<String>,
    pub verification_methods: Vec<VerificationMethodView>,
    pub relationships: Vec<VerificationRelationshipView>,
    pub services: Vec<DidServiceView>,
}

impl From<&DidDocument> for DidDocumentView {
    fn from(document: &DidDocument) -> Self {
        Self {
            contexts: document.contexts().to_vec(),
            id: document.id().as_str().to_owned(),
            network: document.id().network().as_str().to_owned(),
            also_known_as: document.also_known_as().to_vec(),
            verification_methods: document
                .verification_methods()
                .iter()
                .map(|method| {
                    let jwk = method.public_key_jwk();
                    VerificationMethodView {
                        id: method.id().to_owned(),
                        controller: method.controller().as_str().to_owned(),
                        public_key_jwk: PublicJwkView {
                            key_type: jwk.key_type().as_str().to_owned(),
                            curve: jwk.curve().as_str().to_owned(),
                            x: jwk.x().to_owned(),
                            y: jwk.y().map(str::to_owned),
                        },
                    }
                })
                .collect(),
            relationships: document
                .relationships()
                .iter()
                .map(|entry| VerificationRelationshipView {
                    relationship: entry.relationship().as_str().to_owned(),
                    method_ids: entry.method_ids().to_vec(),
                })
                .collect(),
            services: document
                .services()
                .iter()
                .map(|service| DidServiceView {
                    id: service.id().to_owned(),
                    types: service.types().to_vec(),
                    endpoints: service
                        .endpoints()
                        .iter()
                        .map(|endpoint| ServiceEndpointView {
                            value: endpoint.value().to_owned(),
                            is_json_object: endpoint.is_json_object(),
                        })
                        .collect(),
                    endpoint_was_array: service.endpoint_was_array(),
                })
                .collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DidDocumentMetadataView {
    pub created: Option<String>,
    pub updated: Option<String>,
    pub deactivated: Option<bool>,
    pub version_id: Option<String>,
    pub next_update: Option<String>,
    pub next_version_id: Option<String>,
    pub equivalent_ids: Vec<String>,
    pub canonical_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DidRecordView {
    pub document: DidDocumentView,
    pub refresh_availability: DidRefreshAvailability,
    pub document_metadata: DidDocumentMetadataView,
    pub content_type: Option<String>,
    pub source: String,
    pub managed_method_ids: Vec<String>,
    pub local_details: Option<DidLocalDetails>,
}

impl From<&DidResolution> for DidRecordView {
    fn from(resolution: &DidResolution) -> Self {
        let metadata = resolution.document_metadata();
        Self {
            document: DidDocumentView::from(resolution.document()),
            refresh_availability: DidRefreshAvailability::Unavailable,
            document_metadata: DidDocumentMetadataView {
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
            source: resolution.source().as_str().to_owned(),
            managed_method_ids: Vec::new(),
            local_details: None,
        }
    }
}

struct CredentialPresentationAuthority {
    flow: Arc<CredentialPresentationFlowService>,
    hash: Arc<dyn oxid_platform_ports::Sha256Port>,
    challenge_signing: Arc<dyn DidJubjubChallengeSigningPort>,
}

pub struct DidService {
    repository: Arc<dyn DidRecordRepository>,
    resolver: Arc<dyn DidResolutionPort>,
    lifecycle: Arc<dyn DidLifecyclePort>,
    approvals: Option<(
        Arc<DidApprovalService>,
        Arc<dyn oxid_platform_ports::Sha256Port>,
    )>,
    credential_issuance: Option<(
        Arc<CredentialIssuanceFlowService>,
        Arc<dyn oxid_platform_ports::Sha256Port>,
    )>,
    self_issued_authentication: Option<(
        Arc<SelfIssuedAuthenticationFlowService>,
        Arc<dyn oxid_platform_ports::Sha256Port>,
    )>,
    credential_presentation: Option<CredentialPresentationAuthority>,
}

pub struct DidPublicationService {
    repository: Arc<dyn DidRecordRepository>,
    publisher: Arc<dyn DidPublicationPort>,
}

impl DidPublicationService {
    #[must_use]
    pub const fn new(
        repository: Arc<dyn DidRecordRepository>,
        publisher: Arc<dyn DidPublicationPort>,
    ) -> Self {
        Self {
            repository,
            publisher,
        }
    }
}

fn persisted_record_view(service: &DidService, record: &DidRecord) -> DidRecordView {
    let mut view = record_view(service, record);
    view.local_details = service
        .repository
        .get(record.profile_id(), record.resolution().document().id())
        .ok()
        .and_then(|saved| saved.local_details().cloned());
    view
}

fn record_view(service: &DidService, record: &DidRecord) -> DidRecordView {
    let resolution = record.resolution();
    let mut view = DidRecordView::from(resolution);
    view.local_details = record.local_details().cloned();
    view.managed_method_ids = service
        .lifecycle
        .managed_method_ids(record.profile_id(), resolution)
        .unwrap_or_default();
    view.refresh_availability = match record.publication_state() {
        DidPublicationState::Unpublished => DidRefreshAvailability::LocalUnpublished,
        DidPublicationState::Unknown => DidRefreshAvailability::Unknown,
        DidPublicationState::Published => match service
            .resolver
            .refresh_availability(resolution.document().id())
        {
            DidRefreshAvailability::Available => DidRefreshAvailability::Available,
            DidRefreshAvailability::NotApplicable
            | DidRefreshAvailability::LocalUnpublished
            | DidRefreshAvailability::Unavailable
            | DidRefreshAvailability::Unknown => DidRefreshAvailability::Unavailable,
        },
    };
    view
}

impl DidService {
    #[must_use]
    pub fn new<R, D>(repository: Arc<R>, resolver: Arc<D>) -> Self
    where
        R: DidRecordRepository + 'static,
        D: DidResolutionPort + 'static,
    {
        Self {
            repository,
            resolver,
            lifecycle: Arc::new(UnavailableDidLifecycle),
            approvals: None,
            credential_issuance: None,
            self_issued_authentication: None,
            credential_presentation: None,
        }
    }

    #[must_use]
    pub const fn from_ports(
        repository: Arc<dyn DidRecordRepository>,
        resolver: Arc<dyn DidResolutionPort>,
        lifecycle: Arc<dyn DidLifecyclePort>,
    ) -> Self {
        Self {
            repository,
            resolver,
            lifecycle,
            approvals: None,
            credential_issuance: None,
            self_issued_authentication: None,
            credential_presentation: None,
        }
    }

    /// Composition-only injection. Ordinary services cannot approve protected operations.
    #[must_use]
    pub fn with_approvals(
        mut self,
        approvals: Arc<DidApprovalService>,
        hash: Arc<dyn oxid_platform_ports::Sha256Port>,
    ) -> Self {
        self.approvals = Some((approvals, hash));
        self
    }

    /// Composition-only injection for accepted protocol-stage issuance signing.
    #[must_use]
    pub fn with_credential_issuance_authority(
        mut self,
        authority: Arc<CredentialIssuanceFlowService>,
        hash: Arc<dyn oxid_platform_ports::Sha256Port>,
    ) -> Self {
        self.credential_issuance = Some((authority, hash));
        self
    }

    /// Composition-only injection for accepted SIOPv2 ID-token signing.
    #[must_use]
    pub fn with_self_issued_authentication_authority(
        mut self,
        authority: Arc<SelfIssuedAuthenticationFlowService>,
        hash: Arc<dyn oxid_platform_ports::Sha256Port>,
    ) -> Self {
        self.self_issued_authentication = Some((authority, hash));
        self
    }

    /// Composition-only injection for accepted presentation signing bundles.
    #[must_use]
    pub fn with_credential_presentation_authority(
        mut self,
        authority: Arc<CredentialPresentationFlowService>,
        hash: Arc<dyn oxid_platform_ports::Sha256Port>,
        challenge_signing: Arc<dyn DidJubjubChallengeSigningPort>,
    ) -> Self {
        self.credential_presentation = Some(CredentialPresentationAuthority {
            flow: authority,
            hash,
            challenge_signing,
        });
        self
    }
}

fn parse_profile(value: String) -> Result<IdentityProfileId, DidOperationError> {
    IdentityProfileId::parse(value).map_err(DidOperationError::InvalidProfileIdentifier)
}

fn parse_did(value: String) -> Result<MidnightDid, DidOperationError> {
    MidnightDid::parse(value).map_err(DidOperationError::InvalidDid)
}

impl ResolveDidUseCase for DidService {
    fn execute<'a>(&'a self, command: ResolveDidCommand) -> DidRecordViewFuture<'a> {
        Box::pin(async move {
            let profile_id = parse_profile(command.profile_id)?;
            let did = parse_did(command.did)?;
            let resolution = self
                .resolver
                .resolve(&did)
                .await
                .map_err(DidOperationError::Resolution)?;
            if resolution.document().id() != &did {
                return Err(DidOperationError::SubjectMismatch);
            }
            let record = DidRecord::new(profile_id, resolution)
                .with_publication_state(DidPublicationState::Published);
            self.repository
                .upsert(record.clone())
                .map_err(DidOperationError::Persistence)?;
            Ok(persisted_record_view(self, &record))
        })
    }
}

impl ListDidRecordsUseCase for DidService {
    fn execute(&self, query: ListDidRecordsQuery) -> Result<Vec<DidRecordView>, DidOperationError> {
        let profile_id = parse_profile(query.profile_id)?;
        let mut records = self
            .repository
            .list(&profile_id)
            .map_err(DidOperationError::Persistence)?;
        records.sort_by(|left, right| {
            left.resolution()
                .document()
                .id()
                .cmp(right.resolution().document().id())
        });
        Ok(records
            .iter()
            .map(|record| record_view(self, record))
            .collect())
    }
}

impl SaveDidDetailsUseCase for DidService {
    fn execute(&self, command: SaveDidDetailsCommand) -> Result<(), DidOperationError> {
        let profile_id = parse_profile(command.profile_id)?;
        let did = parse_did(command.did)?;
        self.repository
            .set_local_details(&profile_id, &did, command.details)
            .map_err(DidOperationError::Persistence)
    }
}

impl GetDidRecordUseCase for DidService {
    fn execute(&self, query: DidRecordQuery) -> Result<DidRecordView, DidOperationError> {
        let profile_id = parse_profile(query.profile_id)?;
        let did = parse_did(query.did)?;
        let record = self
            .repository
            .get(&profile_id, &did)
            .map_err(DidOperationError::Persistence)?;
        Ok(record_view(self, &record))
    }
}

impl ForgetDidUseCase for DidService {
    fn execute(&self, command: DidRecordQuery) -> Result<(), DidOperationError> {
        let profile_id = parse_profile(command.profile_id)?;
        let did = parse_did(command.did)?;
        self.repository
            .remove(&profile_id, &did)
            .map_err(DidOperationError::Persistence)
    }
}

impl PublishDidUseCase for DidPublicationService {
    fn execute<'a>(&'a self, command: PublishDidCommand) -> DidPublicationUseCaseFuture<'a> {
        Box::pin(async move {
            if !command.confirmed {
                return Err(DidOperationError::ConfirmationRequired);
            }
            if command.intent != PUBLISH_DID_TO_TEST_ISSUER_INTENT {
                return Err(DidOperationError::InvalidConfirmation);
            }
            let profile_id = parse_profile(command.profile_id)?;
            let did = parse_did(command.did)?;
            let record = self
                .repository
                .get(&profile_id, &did)
                .map_err(DidOperationError::Persistence)?;
            if record.resolution().document_metadata().deactivated == Some(true) {
                return Err(DidOperationError::Lifecycle(
                    DidLifecyclePortError::Deactivated,
                ));
            }
            self.publisher
                .publish(record.resolution().clone())
                .await
                .map_err(DidOperationError::Publication)?;
            self.repository
                .upsert(record.with_publication_state(DidPublicationState::Published))
                .map_err(DidOperationError::Persistence)
        })
    }
}

/// Fails closed when a production resolver has not been explicitly composed.
#[derive(Clone, Copy, Debug, Default)]
pub struct UnavailableDidResolver;

impl DidResolutionPort for UnavailableDidResolver {
    fn resolve<'a>(&'a self, _: &'a MidnightDid) -> DidResolutionPortFuture<'a> {
        Box::pin(async { Err(DidResolutionPortError::Unavailable) })
    }

    fn refresh_availability(&self, _: &MidnightDid) -> DidRefreshAvailability {
        DidRefreshAvailability::Unavailable
    }
}

/// Fails closed when a production identity store has not been reviewed.
#[derive(Clone, Copy, Debug, Default)]
pub struct UnavailableDidRecordRepository;

impl DidRecordRepository for UnavailableDidRecordRepository {
    fn upsert(&self, _: DidRecord) -> Result<(), DidRecordRepositoryError> {
        Err(DidRecordRepositoryError::Unavailable)
    }
    fn list(&self, _: &IdentityProfileId) -> Result<Vec<DidRecord>, DidRecordRepositoryError> {
        Err(DidRecordRepositoryError::Unavailable)
    }
    fn get(
        &self,
        _: &IdentityProfileId,
        _: &MidnightDid,
    ) -> Result<DidRecord, DidRecordRepositoryError> {
        Err(DidRecordRepositoryError::Unavailable)
    }
    fn remove(
        &self,
        _: &IdentityProfileId,
        _: &MidnightDid,
    ) -> Result<(), DidRecordRepositoryError> {
        Err(DidRecordRepositoryError::Unavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxid_identity_domain::{
        DID_CONTEXT, DidDocumentMetadata, DidDocumentParts, DidResolutionMetadata,
        DidResolutionSource, JWK_CONTEXT,
    };
    use std::sync::Mutex;

    const DID: &str =
        "did:midnight:undeployed:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const OTHER_DID: &str =
        "did:midnight:undeployed:abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";

    fn resolution() -> DidResolution {
        resolution_for(DID, None)
    }

    fn resolution_for(did: &str, updated: Option<&str>) -> DidResolution {
        let did = MidnightDid::parse(did).expect("DID");
        DidResolution::new(
            DidDocument::new(DidDocumentParts {
                contexts: vec![DID_CONTEXT.to_owned(), JWK_CONTEXT.to_owned()],
                id: did.clone(),
                controllers: vec![did],
                also_known_as: Vec::new(),
                verification_methods: Vec::new(),
                relationships: Vec::new(),
                services: Vec::new(),
            })
            .expect("document"),
            DidDocumentMetadata {
                updated: updated.map(str::to_owned),
                ..DidDocumentMetadata::default()
            },
            DidResolutionMetadata::default(),
            DidResolutionSource::Standalone,
        )
    }

    #[derive(Default)]
    struct MemoryRepository(Mutex<Vec<DidRecord>>);
    impl DidRecordRepository for MemoryRepository {
        fn upsert(&self, record: DidRecord) -> Result<(), DidRecordRepositoryError> {
            let mut records = self.0.lock().expect("lock");
            records.retain(|old| {
                old.profile_id() != record.profile_id()
                    || old.resolution().document().id() != record.resolution().document().id()
            });
            records.push(record);
            Ok(())
        }
        fn list(
            &self,
            profile: &IdentityProfileId,
        ) -> Result<Vec<DidRecord>, DidRecordRepositoryError> {
            Ok(self
                .0
                .lock()
                .expect("lock")
                .iter()
                .filter(|record| record.profile_id() == profile)
                .cloned()
                .collect())
        }
        fn get(
            &self,
            profile: &IdentityProfileId,
            did: &MidnightDid,
        ) -> Result<DidRecord, DidRecordRepositoryError> {
            self.list(profile)?
                .into_iter()
                .find(|record| record.resolution().document().id() == did)
                .ok_or(DidRecordRepositoryError::NotFound)
        }
        fn remove(
            &self,
            profile: &IdentityProfileId,
            did: &MidnightDid,
        ) -> Result<(), DidRecordRepositoryError> {
            let mut records = self.0.lock().expect("lock");
            let before = records.len();
            records.retain(|record| {
                record.profile_id() != profile || record.resolution().document().id() != did
            });
            if records.len() == before {
                Err(DidRecordRepositoryError::NotFound)
            } else {
                Ok(())
            }
        }
    }

    struct RejectingUpsertRepository(Mutex<Vec<DidRecord>>);
    impl DidRecordRepository for RejectingUpsertRepository {
        fn upsert(&self, _: DidRecord) -> Result<(), DidRecordRepositoryError> {
            Err(DidRecordRepositoryError::Integrity)
        }

        fn list(
            &self,
            profile: &IdentityProfileId,
        ) -> Result<Vec<DidRecord>, DidRecordRepositoryError> {
            Ok(self
                .0
                .lock()
                .expect("lock")
                .iter()
                .filter(|record| record.profile_id() == profile)
                .cloned()
                .collect())
        }

        fn get(
            &self,
            profile: &IdentityProfileId,
            did: &MidnightDid,
        ) -> Result<DidRecord, DidRecordRepositoryError> {
            self.list(profile)?
                .into_iter()
                .find(|record| record.resolution().document().id() == did)
                .ok_or(DidRecordRepositoryError::NotFound)
        }

        fn remove(
            &self,
            _: &IdentityProfileId,
            _: &MidnightDid,
        ) -> Result<(), DidRecordRepositoryError> {
            Err(DidRecordRepositoryError::Unavailable)
        }
    }

    struct FixedResolver;
    impl DidResolutionPort for FixedResolver {
        fn resolve<'a>(&'a self, _: &'a MidnightDid) -> DidResolutionPortFuture<'a> {
            Box::pin(async { Ok(resolution()) })
        }

        fn refresh_availability(&self, _: &MidnightDid) -> DidRefreshAvailability {
            DidRefreshAvailability::Available
        }
    }

    struct UpdatedResolver;
    impl DidResolutionPort for UpdatedResolver {
        fn resolve<'a>(&'a self, _: &'a MidnightDid) -> DidResolutionPortFuture<'a> {
            Box::pin(async { Ok(resolution_for(DID, Some("2026-09-25T00:00:00Z"))) })
        }

        fn refresh_availability(&self, _: &MidnightDid) -> DidRefreshAvailability {
            DidRefreshAvailability::Available
        }
    }

    struct ErrorResolver(DidResolutionPortError);
    impl DidResolutionPort for ErrorResolver {
        fn resolve<'a>(&'a self, _: &'a MidnightDid) -> DidResolutionPortFuture<'a> {
            let error = self.0;
            Box::pin(async move { Err(error) })
        }

        fn refresh_availability(&self, _: &MidnightDid) -> DidRefreshAvailability {
            DidRefreshAvailability::Available
        }
    }

    struct NotApplicableResolver;
    impl DidResolutionPort for NotApplicableResolver {
        fn resolve<'a>(&'a self, _: &'a MidnightDid) -> DidResolutionPortFuture<'a> {
            Box::pin(async { Err(DidResolutionPortError::NotFound) })
        }

        fn refresh_availability(&self, _: &MidnightDid) -> DidRefreshAvailability {
            DidRefreshAvailability::NotApplicable
        }
    }

    struct MismatchedResolver;
    impl DidResolutionPort for MismatchedResolver {
        fn resolve<'a>(&'a self, _: &'a MidnightDid) -> DidResolutionPortFuture<'a> {
            Box::pin(async { Ok(resolution_for(OTHER_DID, Some("2026-09-25T00:00:00Z"))) })
        }

        fn refresh_availability(&self, _: &MidnightDid) -> DidRefreshAvailability {
            DidRefreshAvailability::Available
        }
    }

    #[derive(Default)]
    struct RecordingPublisher(Mutex<Vec<String>>);

    impl DidPublicationPort for RecordingPublisher {
        fn publish<'a>(&'a self, resolution: DidResolution) -> DidPublicationPortFuture<'a> {
            Box::pin(async move {
                self.0
                    .lock()
                    .expect("lock")
                    .push(resolution.document().id().as_str().to_owned());
                Ok(())
            })
        }
    }

    struct FixedLifecycle;
    impl DidLifecyclePort for FixedLifecycle {
        fn managed_method_ids(
            &self,
            _: &IdentityProfileId,
            _: &DidResolution,
        ) -> Result<Vec<String>, DidLifecyclePortError> {
            Ok(vec![format!("{DID}#auth-1")])
        }

        fn create(
            &self,
            _: &IdentityProfileId,
            network: oxid_identity_domain::MidnightNetwork,
        ) -> Result<DidResolution, DidLifecyclePortError> {
            if network == oxid_identity_domain::MidnightNetwork::Undeployed {
                Ok(resolution())
            } else {
                Err(DidLifecyclePortError::UnsupportedNetwork)
            }
        }

        fn update(
            &self,
            _: &IdentityProfileId,
            current: &DidResolution,
            _: DidUpdate,
        ) -> Result<DidResolution, DidLifecyclePortError> {
            Ok(current.clone())
        }

        fn deactivate(
            &self,
            _: &IdentityProfileId,
            current: &DidResolution,
        ) -> Result<DidResolution, DidLifecyclePortError> {
            Ok(DidResolution::new(
                current.document().clone(),
                DidDocumentMetadata {
                    deactivated: Some(true),
                    ..current.document_metadata().clone()
                },
                current.resolution_metadata().clone(),
                DidResolutionSource::Standalone,
            ))
        }

        fn sign(
            &self,
            _: &IdentityProfileId,
            _: &DidResolution,
            method_id: &str,
            _: &[u8],
        ) -> Result<DidLifecycleSignature, DidLifecyclePortError> {
            Ok(DidLifecycleSignature {
                method_id: method_id.to_owned(),
                algorithm: DidKeyAlgorithm::Ed25519,
                signature_bytes: vec![7; 64],
            })
        }
    }

    #[test]
    fn resolves_persists_lists_gets_and_forgets_by_profile() {
        let service = DidService::new(
            Arc::new(MemoryRepository::default()),
            Arc::new(FixedResolver),
        );
        let command = ResolveDidCommand {
            profile_id: "profile_test".to_owned(),
            did: DID.to_owned(),
        };
        assert_eq!(
            futures_for_test::block_on(ResolveDidUseCase::execute(&service, command))
                .expect("resolve")
                .document
                .id,
            DID
        );
        assert_eq!(
            ListDidRecordsUseCase::execute(
                &service,
                ListDidRecordsQuery {
                    profile_id: "profile_test".to_owned()
                }
            )
            .expect("list")
            .len(),
            1
        );
        assert!(
            GetDidRecordUseCase::execute(
                &service,
                DidRecordQuery {
                    profile_id: "profile_other".to_owned(),
                    did: DID.to_owned()
                }
            )
            .is_err()
        );
        ForgetDidUseCase::execute(
            &service,
            DidRecordQuery {
                profile_id: "profile_test".to_owned(),
                did: DID.to_owned(),
            },
        )
        .expect("forget");
    }

    #[test]
    fn successful_refresh_replaces_the_saved_document_after_subject_validation() {
        let repository = Arc::new(MemoryRepository::default());
        let profile = IdentityProfileId::parse("profile_test").expect("profile");
        let did = MidnightDid::parse(DID).expect("DID");
        repository
            .upsert(DidRecord::new(profile.clone(), resolution()))
            .expect("seed record");
        let service = DidService::new(repository.clone(), Arc::new(UpdatedResolver));

        let refreshed = futures_for_test::block_on(ResolveDidUseCase::execute(
            &service,
            ResolveDidCommand {
                profile_id: profile.as_str().to_owned(),
                did: did.as_str().to_owned(),
            },
        ))
        .expect("refresh");

        assert_eq!(
            refreshed.document_metadata.updated.as_deref(),
            Some("2026-09-25T00:00:00Z")
        );
        assert_eq!(
            repository
                .get(&profile, &did)
                .expect("saved record")
                .resolution()
                .document_metadata()
                .updated
                .as_deref(),
            Some("2026-09-25T00:00:00Z")
        );
    }

    #[test]
    fn failed_remote_refreshes_retain_the_last_saved_document() {
        for error in [
            DidResolutionPortError::NotFound,
            DidResolutionPortError::Unavailable,
            DidResolutionPortError::InvalidResponse,
        ] {
            let repository = Arc::new(MemoryRepository::default());
            let profile = IdentityProfileId::parse("profile_test").expect("profile");
            let did = MidnightDid::parse(DID).expect("DID");
            repository
                .upsert(DidRecord::new(profile.clone(), resolution()))
                .expect("seed record");
            let service = DidService::new(repository.clone(), Arc::new(ErrorResolver(error)));

            assert_eq!(
                futures_for_test::block_on(ResolveDidUseCase::execute(
                    &service,
                    ResolveDidCommand {
                        profile_id: profile.as_str().to_owned(),
                        did: did.as_str().to_owned(),
                    },
                )),
                Err(DidOperationError::Resolution(error))
            );
            assert_eq!(
                repository
                    .get(&profile, &did)
                    .expect("last saved record")
                    .resolution()
                    .document_metadata()
                    .updated,
                None
            );
        }
    }

    #[test]
    fn subject_mismatch_and_persistence_failure_retain_the_last_saved_document() {
        let profile = IdentityProfileId::parse("profile_test").expect("profile");
        let did = MidnightDid::parse(DID).expect("DID");
        let mismatch_repository = Arc::new(MemoryRepository::default());
        mismatch_repository
            .upsert(DidRecord::new(profile.clone(), resolution()))
            .expect("seed record");
        let mismatch_service =
            DidService::new(mismatch_repository.clone(), Arc::new(MismatchedResolver));
        assert_eq!(
            futures_for_test::block_on(ResolveDidUseCase::execute(
                &mismatch_service,
                ResolveDidCommand {
                    profile_id: profile.as_str().to_owned(),
                    did: did.as_str().to_owned(),
                },
            )),
            Err(DidOperationError::SubjectMismatch)
        );
        assert_eq!(
            mismatch_repository
                .get(&profile, &did)
                .expect("last saved record")
                .resolution()
                .document_metadata()
                .updated,
            None
        );

        let rejecting_repository =
            Arc::new(RejectingUpsertRepository(Mutex::new(vec![DidRecord::new(
                profile.clone(),
                resolution(),
            )])));
        let persistence_service =
            DidService::new(rejecting_repository.clone(), Arc::new(UpdatedResolver));
        assert_eq!(
            futures_for_test::block_on(ResolveDidUseCase::execute(
                &persistence_service,
                ResolveDidCommand {
                    profile_id: profile.as_str().to_owned(),
                    did: did.as_str().to_owned(),
                },
            )),
            Err(DidOperationError::Persistence(
                DidRecordRepositoryError::Integrity
            ))
        );
        assert_eq!(
            rejecting_repository
                .get(&profile, &did)
                .expect("last saved record")
                .resolution()
                .document_metadata()
                .updated,
            None
        );
    }

    #[test]
    fn record_view_distinguishes_publication_state_from_custody_and_resolver_reachability() {
        let repository = Arc::new(MemoryRepository::default());
        let profile = IdentityProfileId::parse("profile_test").expect("profile");
        repository
            .upsert(
                DidRecord::new(profile.clone(), resolution())
                    .with_publication_state(DidPublicationState::Unpublished),
            )
            .expect("seed unpublished record");
        let managed_service = DidService::from_ports(
            repository.clone(),
            Arc::new(NotApplicableResolver),
            Arc::new(FixedLifecycle),
        );
        assert_eq!(
            GetDidRecordUseCase::execute(
                &managed_service,
                DidRecordQuery {
                    profile_id: profile.as_str().to_owned(),
                    did: DID.to_owned(),
                },
            )
            .expect("managed record")
            .refresh_availability,
            DidRefreshAvailability::LocalUnpublished
        );

        repository
            .upsert(
                DidRecord::new(profile.clone(), resolution())
                    .with_publication_state(DidPublicationState::Published),
            )
            .expect("seed published record");
        let unavailable_managed_service = DidService::from_ports(
            repository.clone(),
            Arc::new(UnavailableDidResolver),
            Arc::new(FixedLifecycle),
        );
        assert_eq!(
            GetDidRecordUseCase::execute(
                &unavailable_managed_service,
                DidRecordQuery {
                    profile_id: profile.as_str().to_owned(),
                    did: DID.to_owned(),
                },
            )
            .expect("managed record without resolver")
            .refresh_availability,
            DidRefreshAvailability::Unavailable
        );

        repository
            .upsert(DidRecord::new(profile.clone(), resolution()))
            .expect("seed legacy unknown record");
        let observed_service = DidService::new(repository, Arc::new(UnavailableDidResolver));
        assert_eq!(
            GetDidRecordUseCase::execute(
                &observed_service,
                DidRecordQuery {
                    profile_id: profile.as_str().to_owned(),
                    did: DID.to_owned(),
                },
            )
            .expect("unknown record")
            .refresh_availability,
            DidRefreshAvailability::Unknown
        );
    }

    #[test]
    fn publication_requires_exact_explicit_intent_and_shares_the_stored_public_resolution() {
        let repository = Arc::new(MemoryRepository::default());
        repository
            .upsert(DidRecord::new(
                IdentityProfileId::parse("profile_test").expect("profile"),
                resolution(),
            ))
            .expect("record");
        let publisher = Arc::new(RecordingPublisher::default());
        let service = DidPublicationService::new(repository.clone(), publisher.clone());

        let denied = futures_for_test::block_on(PublishDidUseCase::execute(
            &service,
            PublishDidCommand {
                profile_id: "profile_test".to_owned(),
                did: DID.to_owned(),
                confirmed: false,
                intent: PUBLISH_DID_TO_TEST_ISSUER_INTENT.to_owned(),
            },
        ));
        assert_eq!(denied, Err(DidOperationError::ConfirmationRequired));
        assert!(publisher.0.lock().expect("lock").is_empty());

        futures_for_test::block_on(PublishDidUseCase::execute(
            &service,
            PublishDidCommand {
                profile_id: "profile_test".to_owned(),
                did: DID.to_owned(),
                confirmed: true,
                intent: PUBLISH_DID_TO_TEST_ISSUER_INTENT.to_owned(),
            },
        ))
        .expect("publication");
        assert_eq!(publisher.0.lock().expect("lock").as_slice(), [DID]);
        assert_eq!(
            repository
                .get(
                    &IdentityProfileId::parse("profile_test").expect("profile"),
                    &MidnightDid::parse(DID).expect("DID"),
                )
                .expect("published record")
                .publication_state(),
            DidPublicationState::Published
        );
    }

    #[test]
    fn creates_updates_signs_and_deactivates_with_approval() {
        let service = DidService::from_ports(
            Arc::new(MemoryRepository::default()),
            Arc::new(FixedResolver),
            Arc::new(FixedLifecycle),
        );
        let created = CreateDidUseCase::execute(
            &service,
            CreateDidCommand {
                profile_id: "profile_test".to_owned(),
                network: "undeployed".to_owned(),
            },
        )
        .expect("create");
        assert_eq!(created.document.id, DID);
        assert_eq!(
            created.refresh_availability,
            DidRefreshAvailability::LocalUnpublished
        );

        let denied = UpdateDidUseCase::execute(
            &service,
            UpdateDidCommand {
                profile_id: "profile_test".to_owned(),
                did: DID.to_owned(),
                operation: DidUpdate::AddAlsoKnownAs {
                    value: "https://example.test/denied".to_owned(),
                },
            },
        );
        assert_eq!(
            denied,
            Err(DidOperationError::Approval(DidApprovalError::Unavailable))
        );
        let service = service.with_approvals(
            Arc::new(crate::approval::tests::service().0),
            Arc::new(crate::lifecycle::tests::TestHash::default()),
        );

        UpdateDidUseCase::execute(
            &service,
            UpdateDidCommand {
                profile_id: "profile_test".to_owned(),
                did: DID.to_owned(),
                operation: DidUpdate::AddAlsoKnownAs {
                    value: "https://example.test/accepted".to_owned(),
                },
            },
        )
        .expect("update");

        assert_eq!(
            SignDidPayloadUseCase::execute(
                &service,
                SignDidPayloadCommand {
                    profile_id: "profile_test".to_owned(),
                    did: DID.to_owned(),
                    method_id: "#auth-1".to_owned(),
                    payload: b"challenge",
                }
            )
            .expect("sign")
            .signature_bytes
            .len(),
            64
        );
        assert_eq!(
            SignDidPayloadUseCase::execute(
                &service,
                SignDidPayloadCommand {
                    profile_id: "profile_test".to_owned(),
                    did: DID.to_owned(),
                    method_id: "#auth-1".to_owned(),
                    payload: &[],
                }
            ),
            Err(DidOperationError::EmptyPayload)
        );

        let deactivated = DeactivateDidUseCase::execute(
            &service,
            DeactivateDidCommand {
                profile_id: "profile_test".to_owned(),
                did: DID.to_owned(),
            },
        )
        .expect("deactivate");
        assert_eq!(deactivated.document_metadata.deactivated, Some(true));
    }

    mod futures_for_test {
        use std::{
            future::Future,
            pin::pin,
            task::{Context, Poll, Waker},
        };
        pub fn block_on<F: Future>(future: F) -> F::Output {
            let mut future = pin!(future);
            let waker = Waker::noop();
            let mut context = Context::from_waker(waker);
            loop {
                if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
                    return output;
                }
            }
        }
    }
}
