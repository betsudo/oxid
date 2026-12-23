// SPDX-License-Identifier: Apache-2.0

use std::{error::Error, fmt, sync::Arc};

use crate::{
    DeleteKeyApproval, SignDataApproval, WalletApprovalCapability, WalletApprovalError,
    WalletApprovalService, WalletProfileAssociationRepository,
};
use oxid_foundation::OpaqueIdError;
use oxid_wallet_domain::{
    WalletKeyAlgorithm, WalletKeyDescriptor, WalletKeyLabel, WalletKeyLabelError, WalletKeyPurpose,
    WalletKeyReference, WalletProfileId, WalletProtectionClass, WalletProtectionState,
    WalletSecurityStatus, WalletSignature,
};

/// Maximum raw payload accepted by the generic signing application boundary.
pub const MAX_SIGNING_PAYLOAD_BYTES: usize = 64 * 1024;
/// Canonical compressed-point and scalar width used by Midnight's Jubjub
/// challenge-signing boundary.
pub const JUBJUB_COMPACT_BYTES: usize = 32;
const MAX_INTENT_TITLE_CHARACTERS: usize = 96;
const MAX_INTENT_SUMMARY_CHARACTERS: usize = 512;

/// Safe failures returned by protected adapters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WalletSecurityPortError {
    Unavailable,
    NotInitialized,
    AlreadyInitialized,
    Locked,
    NotFound,
    Conflict,
    UnsupportedAlgorithm,
    AuthorizationDenied,
    InvalidOperation,
}

impl fmt::Display for WalletSecurityPortError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::Unavailable => "wallet protection is unavailable",
            Self::NotInitialized => "wallet protection is not initialized",
            Self::AlreadyInitialized => "wallet protection is already initialized",
            Self::Locked => "wallet is locked",
            Self::NotFound => "protected key was not found",
            Self::Conflict => "protected key metadata conflicts with an existing key",
            Self::UnsupportedAlgorithm => "key algorithm is not supported by this adapter",
            Self::AuthorizationDenied => "wallet authorization was denied",
            Self::InvalidOperation => "protected operation could not be completed",
        };
        formatter.write_str(message)
    }
}

impl Error for WalletSecurityPortError {}

/// Focused outgoing port for wallet protection and authorization state.
pub trait WalletProtectionPort: Send + Sync {
    fn status(
        &self,
        profile_id: &WalletProfileId,
    ) -> Result<WalletSecurityStatus, WalletSecurityPortError>;

    fn initialize(
        &self,
        profile_id: &WalletProfileId,
    ) -> Result<WalletSecurityStatus, WalletSecurityPortError>;

    fn unlock(
        &self,
        profile_id: &WalletProfileId,
    ) -> Result<WalletSecurityStatus, WalletSecurityPortError>;

    fn lock(
        &self,
        profile_id: &WalletProfileId,
    ) -> Result<WalletSecurityStatus, WalletSecurityPortError>;
}

/// Adapter-neutral request for generating a protected key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenerateProtectedKeyRequest {
    pub label: WalletKeyLabel,
    pub algorithm: WalletKeyAlgorithm,
    pub purpose: WalletKeyPurpose,
}

/// One validated BIP32 child segment. The hardened bit is metadata, never key material.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WalletHdPathComponent {
    index: u32,
    hardened: bool,
}

impl WalletHdPathComponent {
    pub const MAX_INDEX: u32 = (1 << 31) - 1;

    pub const fn new(index: u32, hardened: bool) -> Result<Self, WalletHdPathError> {
        if index > Self::MAX_INDEX {
            return Err(WalletHdPathError::IndexOutOfBounds);
        }
        Ok(Self { index, hardened })
    }

    #[must_use]
    pub const fn index(self) -> u32 {
        self.index
    }

    #[must_use]
    pub const fn hardened(self) -> bool {
        self.hardened
    }
}

/// Bounded derivation path passed only between application and custody adapters.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WalletHdPath(Vec<WalletHdPathComponent>);

impl WalletHdPath {
    pub const MAX_DEPTH: usize = 10;

    pub fn new(components: Vec<WalletHdPathComponent>) -> Result<Self, WalletHdPathError> {
        if components.is_empty() {
            return Err(WalletHdPathError::Empty);
        }
        if components.len() > Self::MAX_DEPTH {
            return Err(WalletHdPathError::TooDeep);
        }
        Ok(Self(components))
    }

    #[must_use]
    pub fn components(&self) -> &[WalletHdPathComponent] {
        &self.0
    }
}

/// Validation failures for adapter-neutral protected derivation paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WalletHdPathError {
    Empty,
    TooDeep,
    IndexOutOfBounds,
}

impl fmt::Display for WalletHdPathError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::Empty => "wallet derivation path must not be empty",
            Self::TooDeep => "wallet derivation path exceeds the maximum depth",
            Self::IndexOutOfBounds => "wallet derivation index must be less than 2^31",
        };
        formatter.write_str(message)
    }
}

impl Error for WalletHdPathError {}

/// Adapter-neutral request for deriving and retaining a protected child key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeriveProtectedKeyRequest {
    pub label: WalletKeyLabel,
    pub algorithm: WalletKeyAlgorithm,
    pub purpose: WalletKeyPurpose,
    pub path: WalletHdPath,
}

/// Focused outgoing port for operations that must keep private bytes protected.
pub trait WalletKeyOperationPort: Send + Sync {
    fn generate(
        &self,
        profile_id: &WalletProfileId,
        request: GenerateProtectedKeyRequest,
    ) -> Result<WalletKeyDescriptor, WalletSecurityPortError>;

    fn list(
        &self,
        profile_id: &WalletProfileId,
    ) -> Result<Vec<WalletKeyDescriptor>, WalletSecurityPortError>;

    fn sign(
        &self,
        profile_id: &WalletProfileId,
        key_reference: &WalletKeyReference,
        payload: &[u8],
    ) -> Result<WalletSignature, WalletSecurityPortError>;

    fn delete(
        &self,
        profile_id: &WalletProfileId,
        key_reference: &WalletKeyReference,
    ) -> Result<(), WalletSecurityPortError>;
}

/// Public output of one protected Jubjub Schnorr challenge operation.
///
/// All byte strings use Midnight's canonical encodings: the points are
/// compressed and the response scalar is little-endian. No secret scalar or
/// nonce crosses this boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WalletJubjubChallengeSignature {
    pub public_key: [u8; JUBJUB_COMPACT_BYTES],
    pub announcement: [u8; JUBJUB_COMPACT_BYTES],
    pub response: [u8; JUBJUB_COMPACT_BYTES],
}

pub type WalletJubjubChallengeDeriver<'a> = dyn FnMut(
        &[u8; JUBJUB_COMPACT_BYTES],
        &[u8; JUBJUB_COMPACT_BYTES],
    ) -> Result<[u8; JUBJUB_COMPACT_BYTES], WalletSecurityPortError>
    + 'a;

/// Focused adapter-to-adapter capability for Schnorr protocols whose
/// challenge commits to the public key and nonce announcement.
///
/// Custody creates a fresh nonce and invokes `derive_challenge` with public
/// compressed points. The callback returns a canonical little-endian Midnight
/// field. Custody then computes the response while keeping both the private
/// key and nonce inside the adapter for the entire synchronous operation.
pub trait WalletJubjubChallengeSigningPort: Send + Sync {
    fn sign_jubjub_challenge(
        &self,
        profile_id: &WalletProfileId,
        key_reference: &WalletKeyReference,
        derive_challenge: &mut WalletJubjubChallengeDeriver<'_>,
    ) -> Result<WalletJubjubChallengeSignature, WalletSecurityPortError>;
}

/// Focused outgoing port for HD derivation without exposing root or child secrets.
/// It may run during account refresh and must never request user presence.
pub trait WalletKeyDerivationPort: Send + Sync {
    fn derive(
        &self,
        profile_id: &WalletProfileId,
        request: DeriveProtectedKeyRequest,
    ) -> Result<WalletKeyDescriptor, WalletSecurityPortError>;
}

/// Focused adapter-to-adapter operation for algorithms that require a private witness.
///
/// The callback borrows one BIP32 child for the duration of the operation. The
/// secret is never returned from the port and this capability has no incoming
/// application use case. Production adapters may reject paths or operations
/// their platform custody cannot support.
pub trait WalletDerivedSecretUsePort: Send + Sync {
    fn use_derived_secret(
        &self,
        profile_id: &WalletProfileId,
        path: &WalletHdPath,
        operation: &mut dyn FnMut(&[u8; 32]) -> Result<(), WalletSecurityPortError>,
    ) -> Result<(), WalletSecurityPortError>;

    /// Use a child from an already authorized session. Called by background
    /// reconciliation, which must receive `Locked` without requesting user presence.
    /// Adapters whose ordinary key use can prompt must override this method.
    fn use_unlocked_derived_secret(
        &self,
        profile_id: &WalletProfileId,
        path: &WalletHdPath,
        operation: &mut dyn FnMut(&[u8; 32]) -> Result<(), WalletSecurityPortError>,
    ) -> Result<(), WalletSecurityPortError> {
        self.use_derived_secret(profile_id, path, operation)
    }
}

/// Public status returned to incoming adapters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WalletSecurityStatusView {
    pub state: WalletProtectionState,
    pub protection: WalletProtectionClass,
    pub user_presence_required: bool,
    pub portable_backup_supported: bool,
}

impl From<WalletSecurityStatus> for WalletSecurityStatusView {
    fn from(status: WalletSecurityStatus) -> Self {
        Self {
            state: status.state(),
            protection: status.protection(),
            user_presence_required: status.user_presence_required(),
            portable_backup_supported: status.portable_backup_supported(),
        }
    }
}

impl WalletSecurityStatusView {
    #[must_use]
    pub const fn state_name(self) -> &'static str {
        match self.state {
            WalletProtectionState::Uninitialized => "Uninitialized",
            WalletProtectionState::Locked => "Locked",
            WalletProtectionState::Unlocked => "Unlocked",
            WalletProtectionState::Unavailable => "Unavailable",
        }
    }

    #[must_use]
    pub const fn protection_name(self) -> &'static str {
        match self.protection {
            WalletProtectionClass::DevelopmentOnly => "Development only",
            WalletProtectionClass::OperatingSystem => "Operating system",
            WalletProtectionClass::HardwareBacked => "Hardware backed",
            WalletProtectionClass::Unavailable => "Not connected",
        }
    }

    #[must_use]
    pub const fn is_available(self) -> bool {
        !matches!(self.state, WalletProtectionState::Unavailable)
    }
}

/// Public protected-key metadata returned to incoming adapters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WalletKeyView {
    pub key_reference: String,
    pub label: String,
    pub algorithm: WalletKeyAlgorithm,
    pub purpose: WalletKeyPurpose,
    pub public_key_encoding: oxid_wallet_domain::PublicKeyEncoding,
    pub public_key_bytes: Vec<u8>,
    pub created_at_millis: u64,
}

impl From<&WalletKeyDescriptor> for WalletKeyView {
    fn from(descriptor: &WalletKeyDescriptor) -> Self {
        Self {
            key_reference: descriptor.reference().as_str().to_owned(),
            label: descriptor.label().as_str().to_owned(),
            algorithm: descriptor.algorithm(),
            purpose: descriptor.purpose(),
            public_key_encoding: descriptor.public_key().encoding(),
            public_key_bytes: descriptor.public_key().bytes().to_vec(),
            created_at_millis: descriptor.created_at().value(),
        }
    }
}

/// Safe signature result returned to incoming adapters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WalletSignatureView {
    pub algorithm: WalletKeyAlgorithm,
    pub signature_bytes: Vec<u8>,
}

impl From<WalletSignature> for WalletSignatureView {
    fn from(signature: WalletSignature) -> Self {
        Self {
            algorithm: signature.algorithm(),
            signature_bytes: signature.bytes().to_vec(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WalletProfileSecurityCommand {
    pub profile_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenerateWalletKeyCommand {
    pub profile_id: String,
    pub label: String,
    pub algorithm: WalletKeyAlgorithm,
    pub purpose: WalletKeyPurpose,
}

/// Explicit human-readable consent supplied by an incoming adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SensitiveOperationConfirmation {
    pub title: String,
    pub summary: String,
    pub confirmed: bool,
}

/// Direct signing requires authority for this exact command, not caller prose.
pub struct SignWalletDataCommand<'a> {
    pub profile_id: String,
    pub key_reference: String,
    pub payload: Vec<u8>,
    pub approval: &'a WalletApprovalCapability<SignDataApproval>,
}

/// Operation typing rejects a signing approval at the deletion boundary.
/// ```compile_fail
/// use oxid_wallet_application::{DeleteWalletKeyCommand, WalletApprovalCapability, SignDataApproval};
/// fn substitute(cap: &WalletApprovalCapability<SignDataApproval>) {
///     let _ = DeleteWalletKeyCommand { profile_id: "p".into(), key_reference: "k".into(), approval: cap };
/// }
/// ```
pub struct DeleteWalletKeyCommand<'a> {
    pub profile_id: String,
    pub key_reference: String,
    pub approval: &'a WalletApprovalCapability<DeleteKeyApproval>,
}

impl fmt::Debug for SignWalletDataCommand<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SignWalletDataCommand([REDACTED])")
    }
}
impl fmt::Debug for DeleteWalletKeyCommand<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DeleteWalletKeyCommand([REDACTED])")
    }
}

pub trait GetWalletSecurityStatusUseCase: Send + Sync {
    fn execute(
        &self,
        command: WalletProfileSecurityCommand,
    ) -> Result<WalletSecurityStatusView, WalletSecurityError>;
}

pub trait InitializeWalletSecurityUseCase: Send + Sync {
    fn execute(
        &self,
        command: WalletProfileSecurityCommand,
    ) -> Result<WalletSecurityStatusView, WalletSecurityError>;
}

pub trait UnlockWalletUseCase: Send + Sync {
    fn execute(
        &self,
        command: WalletProfileSecurityCommand,
    ) -> Result<WalletSecurityStatusView, WalletSecurityError>;
}

pub trait LockWalletUseCase: Send + Sync {
    fn execute(
        &self,
        command: WalletProfileSecurityCommand,
    ) -> Result<WalletSecurityStatusView, WalletSecurityError>;
}

pub trait GenerateWalletKeyUseCase: Send + Sync {
    fn execute(&self, command: GenerateWalletKeyCommand) -> Result<WalletKeyView, WalletKeyError>;
}

pub trait ListWalletKeysUseCase: Send + Sync {
    fn execute(
        &self,
        command: WalletProfileSecurityCommand,
    ) -> Result<Vec<WalletKeyView>, WalletKeyError>;
}

pub trait SignWalletDataUseCase: Send + Sync {
    fn execute(
        &self,
        command: SignWalletDataCommand<'_>,
    ) -> Result<WalletSignatureView, SensitiveWalletOperationError>;
}

pub trait DeleteWalletKeyUseCase: Send + Sync {
    fn execute(
        &self,
        command: DeleteWalletKeyCommand<'_>,
    ) -> Result<(), SensitiveWalletOperationError>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WalletSecurityError {
    InvalidProfileIdentifier(OpaqueIdError),
    RecoveryRequired,
    Operation(WalletSecurityPortError),
}

impl fmt::Display for WalletSecurityError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidProfileIdentifier(error) => error.fmt(formatter),
            Self::RecoveryRequired => formatter.write_str("Restore this wallet to continue."),
            Self::Operation(error) => error.fmt(formatter),
        }
    }
}

impl Error for WalletSecurityError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WalletKeyError {
    InvalidProfileIdentifier(OpaqueIdError),
    InvalidKeyReference(OpaqueIdError),
    InvalidLabel(WalletKeyLabelError),
    Operation(WalletSecurityPortError),
}

impl fmt::Display for WalletKeyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidProfileIdentifier(error) | Self::InvalidKeyReference(error) => {
                error.fmt(formatter)
            }
            Self::InvalidLabel(error) => error.fmt(formatter),
            Self::Operation(error) => error.fmt(formatter),
        }
    }
}

impl Error for WalletKeyError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SensitiveWalletOperationError {
    InvalidProfileIdentifier(OpaqueIdError),
    InvalidKeyReference(OpaqueIdError),
    EmptyPayload,
    PayloadTooLarge,
    ConfirmationRequired,
    InvalidConfirmation,
    Approval(WalletApprovalError),
    Operation(WalletSecurityPortError),
}

impl fmt::Display for SensitiveWalletOperationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::InvalidProfileIdentifier(error) | Self::InvalidKeyReference(error) => {
                return error.fmt(formatter);
            }
            Self::EmptyPayload => "signing payload must not be empty",
            Self::PayloadTooLarge => "signing payload exceeds the application limit",
            Self::ConfirmationRequired => "explicit confirmation is required",
            Self::InvalidConfirmation => "confirmation intent is invalid",
            Self::Approval(error) => return error.fmt(formatter),
            Self::Operation(error) => return error.fmt(formatter),
        };
        formatter.write_str(message)
    }
}

impl Error for SensitiveWalletOperationError {}

pub struct WalletProtectionService<P: ?Sized> {
    protection: Arc<P>,
    approvals: Option<Arc<WalletApprovalService>>,
    associations: Option<Arc<dyn WalletProfileAssociationRepository>>,
}

impl<P: ?Sized> WalletProtectionService<P> {
    #[must_use]
    pub const fn new(protection: Arc<P>) -> Self {
        Self {
            protection,
            approvals: None,
            associations: None,
        }
    }

    #[must_use]
    pub fn with_approvals(protection: Arc<P>, approvals: Arc<WalletApprovalService>) -> Self {
        Self {
            protection,
            approvals: Some(approvals),
            associations: None,
        }
    }

    #[must_use]
    pub fn with_profile_associations(
        mut self,
        associations: Arc<dyn WalletProfileAssociationRepository>,
    ) -> Self {
        self.associations = Some(associations);
        self
    }

    fn invalidate_approvals(&self) -> Result<(), WalletSecurityError> {
        if let Some(approvals) = &self.approvals {
            approvals.invalidate().map_err(|_| {
                WalletSecurityError::Operation(WalletSecurityPortError::Unavailable)
            })?;
        }
        Ok(())
    }
}

impl<P> GetWalletSecurityStatusUseCase for WalletProtectionService<P>
where
    P: WalletProtectionPort + ?Sized + 'static,
{
    fn execute(
        &self,
        command: WalletProfileSecurityCommand,
    ) -> Result<WalletSecurityStatusView, WalletSecurityError> {
        let profile_id = parse_profile_id(command.profile_id)?;
        self.protection
            .status(&profile_id)
            .map(Into::into)
            .map_err(WalletSecurityError::Operation)
    }
}

impl<P> InitializeWalletSecurityUseCase for WalletProtectionService<P>
where
    P: WalletProtectionPort + ?Sized + 'static,
{
    fn execute(
        &self,
        command: WalletProfileSecurityCommand,
    ) -> Result<WalletSecurityStatusView, WalletSecurityError> {
        let profile_id = parse_profile_id(command.profile_id)?;
        if let Some(associations) = self.associations.as_ref()
            && self
                .protection
                .status(&profile_id)
                .map_err(WalletSecurityError::Operation)?
                .state()
                == WalletProtectionState::Uninitialized
            && associations
                .load_associations(&profile_id)
                .map_err(|_| WalletSecurityError::Operation(WalletSecurityPortError::Unavailable))?
                .is_some_and(|saved| !saved.accounts().is_empty())
        {
            return Err(WalletSecurityError::RecoveryRequired);
        }
        self.invalidate_approvals()?;
        self.protection
            .initialize(&profile_id)
            .map(Into::into)
            .map_err(WalletSecurityError::Operation)
    }
}

impl<P> UnlockWalletUseCase for WalletProtectionService<P>
where
    P: WalletProtectionPort + ?Sized + 'static,
{
    fn execute(
        &self,
        command: WalletProfileSecurityCommand,
    ) -> Result<WalletSecurityStatusView, WalletSecurityError> {
        let profile_id = parse_profile_id(command.profile_id)?;
        self.invalidate_approvals()?;
        self.protection
            .unlock(&profile_id)
            .map(Into::into)
            .map_err(WalletSecurityError::Operation)
    }
}

impl<P> LockWalletUseCase for WalletProtectionService<P>
where
    P: WalletProtectionPort + ?Sized + 'static,
{
    fn execute(
        &self,
        command: WalletProfileSecurityCommand,
    ) -> Result<WalletSecurityStatusView, WalletSecurityError> {
        let profile_id = parse_profile_id(command.profile_id)?;
        self.invalidate_approvals()?;
        self.protection
            .lock(&profile_id)
            .map(Into::into)
            .map_err(WalletSecurityError::Operation)
    }
}

pub struct WalletKeyService<K> {
    key_operations: Arc<K>,
}

impl<K> WalletKeyService<K> {
    #[must_use]
    pub const fn new(key_operations: Arc<K>) -> Self {
        Self { key_operations }
    }
}

impl<K> GenerateWalletKeyUseCase for WalletKeyService<K>
where
    K: WalletKeyOperationPort + 'static,
{
    fn execute(&self, command: GenerateWalletKeyCommand) -> Result<WalletKeyView, WalletKeyError> {
        let profile_id = WalletProfileId::parse(command.profile_id)
            .map_err(WalletKeyError::InvalidProfileIdentifier)?;
        let label = WalletKeyLabel::parse(command.label).map_err(WalletKeyError::InvalidLabel)?;
        let descriptor = self
            .key_operations
            .generate(
                &profile_id,
                GenerateProtectedKeyRequest {
                    label,
                    algorithm: command.algorithm,
                    purpose: command.purpose,
                },
            )
            .map_err(WalletKeyError::Operation)?;
        Ok(WalletKeyView::from(&descriptor))
    }
}

impl<K> ListWalletKeysUseCase for WalletKeyService<K>
where
    K: WalletKeyOperationPort + 'static,
{
    fn execute(
        &self,
        command: WalletProfileSecurityCommand,
    ) -> Result<Vec<WalletKeyView>, WalletKeyError> {
        let profile_id = WalletProfileId::parse(command.profile_id)
            .map_err(WalletKeyError::InvalidProfileIdentifier)?;
        let mut descriptors = self
            .key_operations
            .list(&profile_id)
            .map_err(WalletKeyError::Operation)?;
        descriptors.sort_by(|left, right| {
            left.created_at()
                .cmp(&right.created_at())
                .then_with(|| left.reference().cmp(right.reference()))
        });
        Ok(descriptors.iter().map(WalletKeyView::from).collect())
    }
}

fn parse_profile_id(profile_id: String) -> Result<WalletProfileId, WalletSecurityError> {
    WalletProfileId::parse(profile_id).map_err(WalletSecurityError::InvalidProfileIdentifier)
}

/// Validates a bounded human-readable consent record before an incoming
/// adapter schedules sensitive work asynchronously.
pub fn validate_confirmation(
    confirmation: &SensitiveOperationConfirmation,
) -> Result<(), SensitiveWalletOperationError> {
    if !confirmation.confirmed {
        return Err(SensitiveWalletOperationError::ConfirmationRequired);
    }
    let title = confirmation.title.trim();
    let summary = confirmation.summary.trim();
    let invalid = title.is_empty()
        || summary.is_empty()
        || title.chars().count() > MAX_INTENT_TITLE_CHARACTERS
        || summary.chars().count() > MAX_INTENT_SUMMARY_CHARACTERS
        || title.chars().any(char::is_control)
        || summary.chars().any(char::is_control);
    if invalid {
        return Err(SensitiveWalletOperationError::InvalidConfirmation);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use oxid_foundation::UnixTimestampMillis;
    use oxid_wallet_domain::{PublicKeyEncoding, WalletPublicKey};

    use super::*;

    #[test]
    fn hd_paths_are_nonempty_bounded_and_retain_hardening_metadata() {
        let hardened = WalletHdPathComponent::new(WalletHdPathComponent::MAX_INDEX, true)
            .expect("largest child index is valid");
        assert_eq!(hardened.index(), (1 << 31) - 1);
        assert!(hardened.hardened());
        assert_eq!(
            WalletHdPathComponent::new(1 << 31, false),
            Err(WalletHdPathError::IndexOutOfBounds)
        );
        assert_eq!(WalletHdPath::new(Vec::new()), Err(WalletHdPathError::Empty));
        assert_eq!(
            WalletHdPath::new(vec![hardened; WalletHdPath::MAX_DEPTH + 1]),
            Err(WalletHdPathError::TooDeep)
        );
    }

    struct RecordingAdapter {
        status: Mutex<WalletSecurityStatus>,
        sign_calls: Mutex<usize>,
    }

    impl Default for RecordingAdapter {
        fn default() -> Self {
            Self {
                status: Mutex::new(WalletSecurityStatus::new(
                    WalletProtectionState::Uninitialized,
                    WalletProtectionClass::DevelopmentOnly,
                    false,
                    false,
                )),
                sign_calls: Mutex::new(0),
            }
        }
    }

    impl WalletProtectionPort for RecordingAdapter {
        fn status(
            &self,
            _: &WalletProfileId,
        ) -> Result<WalletSecurityStatus, WalletSecurityPortError> {
            self.status
                .lock()
                .map(|status| *status)
                .map_err(|_| WalletSecurityPortError::Unavailable)
        }

        fn initialize(
            &self,
            _: &WalletProfileId,
        ) -> Result<WalletSecurityStatus, WalletSecurityPortError> {
            let status = WalletSecurityStatus::new(
                WalletProtectionState::Unlocked,
                WalletProtectionClass::DevelopmentOnly,
                false,
                false,
            );
            *self
                .status
                .lock()
                .map_err(|_| WalletSecurityPortError::Unavailable)? = status;
            Ok(status)
        }

        fn unlock(
            &self,
            profile_id: &WalletProfileId,
        ) -> Result<WalletSecurityStatus, WalletSecurityPortError> {
            self.initialize(profile_id)
        }

        fn lock(
            &self,
            _: &WalletProfileId,
        ) -> Result<WalletSecurityStatus, WalletSecurityPortError> {
            let status = WalletSecurityStatus::new(
                WalletProtectionState::Locked,
                WalletProtectionClass::DevelopmentOnly,
                false,
                false,
            );
            *self
                .status
                .lock()
                .map_err(|_| WalletSecurityPortError::Unavailable)? = status;
            Ok(status)
        }
    }

    impl WalletKeyOperationPort for RecordingAdapter {
        fn generate(
            &self,
            _: &WalletProfileId,
            request: GenerateProtectedKeyRequest,
        ) -> Result<WalletKeyDescriptor, WalletSecurityPortError> {
            Ok(WalletKeyDescriptor::new(
                WalletKeyReference::parse("key_test").expect("valid reference"),
                request.label,
                request.algorithm,
                request.purpose,
                WalletPublicKey::new(PublicKeyEncoding::Ed25519Compressed, vec![7; 32]),
                UnixTimestampMillis::new(42),
            ))
        }

        fn list(
            &self,
            _: &WalletProfileId,
        ) -> Result<Vec<WalletKeyDescriptor>, WalletSecurityPortError> {
            Ok(Vec::new())
        }

        fn sign(
            &self,
            _: &WalletProfileId,
            _: &WalletKeyReference,
            _: &[u8],
        ) -> Result<WalletSignature, WalletSecurityPortError> {
            *self
                .sign_calls
                .lock()
                .map_err(|_| WalletSecurityPortError::Unavailable)? += 1;
            Ok(WalletSignature::new(
                WalletKeyAlgorithm::Ed25519,
                vec![9; 64],
            ))
        }

        fn delete(
            &self,
            _: &WalletProfileId,
            _: &WalletKeyReference,
        ) -> Result<(), WalletSecurityPortError> {
            Ok(())
        }
    }

    fn confirmation(confirmed: bool) -> SensitiveOperationConfirmation {
        SensitiveOperationConfirmation {
            title: "Sign test challenge".to_owned(),
            summary: "Authorize the standalone conformance challenge".to_owned(),
            confirmed,
        }
    }

    #[test]
    fn protection_service_maps_typed_status_without_secret_input() {
        let adapter = Arc::new(RecordingAdapter::default());
        let service = WalletProtectionService::new(adapter);
        let command = WalletProfileSecurityCommand {
            profile_id: "profile_test".to_owned(),
        };

        assert_eq!(
            GetWalletSecurityStatusUseCase::execute(&service, command.clone())
                .expect("status should load")
                .state,
            WalletProtectionState::Uninitialized
        );
        assert_eq!(
            InitializeWalletSecurityUseCase::execute(&service, command)
                .expect("setup should succeed")
                .state,
            WalletProtectionState::Unlocked
        );
    }

    #[test]
    fn key_generation_normalizes_public_metadata() {
        let service = WalletKeyService::new(Arc::new(RecordingAdapter::default()));
        let view = GenerateWalletKeyUseCase::execute(
            &service,
            GenerateWalletKeyCommand {
                profile_id: "profile_test".to_owned(),
                label: "  Login key  ".to_owned(),
                algorithm: WalletKeyAlgorithm::Ed25519,
                purpose: WalletKeyPurpose::Authentication,
            },
        )
        .expect("generation should succeed");

        assert_eq!(view.key_reference, "key_test");
        assert_eq!(view.label, "Login key");
        assert_eq!(view.public_key_bytes, vec![7; 32]);
    }

    #[test]
    fn legacy_confirmation_validation_remains_for_other_intent_pinned_consumers() {
        assert_eq!(
            validate_confirmation(&confirmation(false)),
            Err(SensitiveWalletOperationError::ConfirmationRequired)
        );
        assert_eq!(validate_confirmation(&confirmation(true)), Ok(()));
    }
}
