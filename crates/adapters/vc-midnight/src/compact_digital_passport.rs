// SPDX-License-Identifier: Apache-2.0

//! Strict native reader and issuer-proof verifier for the upstream Digital
//! Passport `compact-value-v1.base64url` credential family.
//!
//! Native signature verification uses the pinned Midnight Identity proof crate.
//! Wallet metadata, holder binding, and issuer policy stay in the adapter.

use base64::{Engine as _, engine::general_purpose};
use midnight_base_crypto::{hash::PersistentHashWriter, repr::BinaryHashRepr};
use midnight_transient_crypto::{
    curve::{EmbeddedFr, EmbeddedGroupAffine, Fr},
    fab::ValueReprAlignedValue,
    hash::{degrade_to_transient, transient_hash, upgrade_from_transient},
    repr::FieldRepr,
};
use oxid_credential_application::{
    BoundCredentialBundle, BoundCredentialError, BoundCredentialFuture, BoundCredentialIssuerPort,
    BoundCredentialRequest, CredentialInspection, CredentialInspectionFuture,
    CredentialVerificationError, CredentialVerificationPort,
};
use oxid_credential_domain::{
    CredentialFormat, CredentialMetadata, MAX_SIGNED_CREDENTIAL_BYTES, VerificationOutcome,
    VerificationReport, VerificationStage, VerificationStageName, VerificationStageStatus,
};
use oxid_foundation::UnixTimestampMillis;
use oxid_identity_application::{DidResolutionPort, DidResolutionPortError};
use oxid_identity_domain::{
    JwkCurve, JwkKeyType, MidnightDid, MidnightNetwork, VerificationRelationship,
};
use oxid_platform_ports::{ClockPort, PlatformError};
use std::sync::Arc;

use crate::credential_id;
use crate::digital_passport::{DigitalPassportCommitments, PACKAGE_ID, SCHEMA_ID};
use crate::passport_policy::DigitalPassportIssuerTrustAnchor;

const MCV1_MAGIC: &[u8; 4] = b"MCV1";
const CREDENTIAL_CHUNKS: usize = 18;
const PROOF_CHUNKS: usize = 9;
const ISSUANCE_CONTEXT: &[u8] = b"midnight:vc:issuance";
// Public reference-fixture scalars. Standalone composition is conformance
// infrastructure, not issuer custody; production composition never selects it.
const STANDALONE_PUBLIC_ISSUER_SCALAR: u64 = 123_456_789;
const STANDALONE_PUBLIC_NONCE_SCALAR: u64 = 11;

#[derive(Clone, Default)]
pub struct MidnightCompactCredentialVerifier {
    policy: Option<Arc<CompactCredentialPolicy>>,
}

struct CompactCredentialPolicy {
    resolver: Arc<dyn DidResolutionPort>,
    clock: Arc<dyn ClockPort>,
    trust: CompactIssuerTrust,
}

#[derive(Clone)]
enum CompactIssuerTrust {
    Anchored(DigitalPassportIssuerTrustAnchor),
    #[cfg(feature = "development-dynamic-preprod-issuers")]
    DynamicPreprod,
}

impl CompactIssuerTrust {
    fn network(&self) -> MidnightNetwork {
        match self {
            Self::Anchored(anchor) => anchor.network(),
            #[cfg(feature = "development-dynamic-preprod-issuers")]
            Self::DynamicPreprod => MidnightNetwork::Preprod,
        }
    }
}

impl MidnightCompactCredentialVerifier {
    #[must_use]
    pub fn with_policy(
        resolver: Arc<dyn DidResolutionPort>,
        clock: Arc<dyn ClockPort>,
        trust_anchor: DigitalPassportIssuerTrustAnchor,
    ) -> Self {
        Self {
            policy: Some(Arc::new(CompactCredentialPolicy {
                resolver,
                clock,
                trust: CompactIssuerTrust::Anchored(trust_anchor),
            })),
        }
    }

    /// Development-only verification for an issuer learned from the signed
    /// Compact credential. Trust still requires a fresh live PreProd DID
    /// resolution, exact assertion membership, and equality between the
    /// resolved Jubjub key and the already-validated detached proof key.
    #[cfg(feature = "development-dynamic-preprod-issuers")]
    #[must_use]
    pub fn with_dynamic_preprod_policy(
        resolver: Arc<dyn DidResolutionPort>,
        clock: Arc<dyn ClockPort>,
    ) -> Self {
        Self {
            policy: Some(Arc::new(CompactCredentialPolicy {
                resolver,
                clock,
                trust: CompactIssuerTrust::DynamicPreprod,
            })),
        }
    }
}

#[derive(Clone)]
pub struct StandaloneBoundCompactCredentialIssuer {
    clock: Arc<dyn ClockPort>,
}

impl StandaloneBoundCompactCredentialIssuer {
    #[must_use]
    pub fn new(clock: Arc<dyn ClockPort>) -> Self {
        Self { clock }
    }
}

impl BoundCredentialIssuerPort for StandaloneBoundCompactCredentialIssuer {
    fn issue<'a>(&'a self, request: BoundCredentialRequest) -> BoundCredentialFuture<'a> {
        Box::pin(async move {
            let issued_at = self
                .clock
                .now()
                .map_err(|_| BoundCredentialError::Unavailable)?
                .value()
                / 1_000;
            issue_bound_standalone_credential(&request, issued_at)
        })
    }
}

impl CredentialVerificationPort for MidnightCompactCredentialVerifier {
    fn inspect<'a>(
        &'a self,
        signed_bytes: &'a [u8],
        detached_proof: Option<&'a [u8]>,
    ) -> CredentialInspectionFuture<'a> {
        Box::pin(async move {
            let Some(policy) = self.policy.as_deref() else {
                return inspect(signed_bytes, detached_proof);
            };
            let inspection =
                inspect_in_network(signed_bytes, detached_proof, policy.trust.network())?;
            if inspection.verification.outcome() != VerificationOutcome::Valid {
                return Ok(inspection);
            }
            inspect_policy(signed_bytes, detached_proof, inspection, policy).await
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct VerificationMethodRef {
    pub(crate) did_contract_address: [u8; 32],
    pub(crate) method_id: [u8; 32],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CompactCredential {
    pub(crate) version: u16,
    pub(crate) package_id: [u8; 32],
    pub(crate) schema_id: [u8; 32],
    pub(crate) major_version: u16,
    pub(crate) minor_version: u16,
    pub(crate) issuer: VerificationMethodRef,
    pub(crate) holder: VerificationMethodRef,
    pub(crate) issued_at: u64,
    pub(crate) has_expiration: bool,
    pub(crate) expires_at: u64,
    pub(crate) commitments: DigitalPassportCommitments,
}

#[derive(Clone, Copy)]
pub(crate) struct CompactProof {
    pub(crate) signer: VerificationMethodRef,
    pub(crate) created_at: u64,
    pub(crate) challenge_hash: [u8; 32],
    pub(crate) public_key: EmbeddedGroupAffine,
    pub(crate) announcement: EmbeddedGroupAffine,
    pub(crate) response: Fr,
}

pub(crate) fn inspect(
    credential_bytes: &[u8],
    detached_proof: Option<&[u8]>,
) -> Result<CredentialInspection, CredentialVerificationError> {
    inspect_in_network(
        credential_bytes,
        detached_proof,
        MidnightNetwork::Undeployed,
    )
}

// Compact v1 signs contract addresses. The exact issuer policy supplies the
// DID namespace for both references. No credential or resolver text selects it.
fn inspect_in_network(
    credential_bytes: &[u8],
    detached_proof: Option<&[u8]>,
    network: MidnightNetwork,
) -> Result<CredentialInspection, CredentialVerificationError> {
    let credential = parse_credential(credential_bytes)?;
    let id = credential_id(credential_bytes)?;
    let issuer_did = did_from_contract_address(network, credential.issuer.did_contract_address);
    let holder_did = did_from_contract_address(network, credential.holder.did_contract_address);
    let issued_at_ms = credential
        .issued_at
        .checked_mul(1_000)
        .ok_or(CredentialVerificationError::InvalidCredential)?;
    let metadata = CredentialMetadata::new(
        "Digital Passport",
        issuer_did,
        Some(holder_did),
        CredentialFormat::MidnightCompactVc,
        Some(UnixTimestampMillis::new(issued_at_ms)),
    )
    .map_err(|_| CredentialVerificationError::InvalidCredential)?;

    if credential.version != 1 {
        return invalid(
            id,
            metadata,
            VerificationStageName::Structural,
            "version_mismatch",
        );
    }
    if credential.package_id != padded::<32>(PACKAGE_ID.as_bytes())
        || credential.schema_id != padded::<32>(SCHEMA_ID.as_bytes())
        || credential.major_version != 1
    {
        return invalid(
            id,
            metadata,
            VerificationStageName::Schema,
            "schema_mismatch",
        );
    }
    if credential.holder.did_contract_address == [0; 32] || credential.holder.method_id == [0; 32] {
        return invalid(
            id,
            metadata,
            VerificationStageName::Structural,
            "holder_binding_missing",
        );
    }
    if credential.has_expiration && credential.expires_at < credential.issued_at {
        return invalid(
            id,
            metadata,
            VerificationStageName::Temporal,
            "expiration_precedes_issuance",
        );
    }
    if credential.commitments.claim_root != claim_root(&credential.commitments) {
        return invalid(
            id,
            metadata,
            VerificationStageName::Schema,
            "claim_root_mismatch",
        );
    }

    let Some(proof_bytes) = detached_proof else {
        return invalid(
            id,
            metadata,
            VerificationStageName::Proof,
            "detached_proof_missing",
        );
    };
    let proof = match parse_proof(proof_bytes) {
        Ok(proof) => proof,
        Err(_) => {
            return invalid(
                id,
                metadata,
                VerificationStageName::Proof,
                "detached_proof_malformed",
            );
        }
    };
    if proof.signer != credential.issuer {
        return invalid(
            id,
            metadata,
            VerificationStageName::Proof,
            "issuer_method_mismatch",
        );
    }
    #[cfg(not(target_arch = "wasm32"))]
    let proof_valid =
        midnight_vc_proof::digital_passport_body_root(credential_bytes).is_ok_and(|body_root| {
            midnight_vc_proof::verify_body_root(body_root, proof_bytes).outcome
                == midnight_vc_proof::VerificationOutcome::Valid
        });
    #[cfg(target_arch = "wasm32")]
    let proof_valid = verify_issuance_proof(&credential, &proof);
    if !proof_valid {
        return invalid(
            id,
            metadata,
            VerificationStageName::Proof,
            "invalid_issuance_proof",
        );
    }

    Ok(CredentialInspection {
        id,
        metadata,
        verification: compact_report(VerificationOutcome::Valid, None)?,
    })
}

fn invalid(
    id: oxid_credential_domain::CredentialId,
    metadata: CredentialMetadata,
    stage: VerificationStageName,
    reason: &'static str,
) -> Result<CredentialInspection, CredentialVerificationError> {
    Ok(CredentialInspection {
        id,
        metadata,
        verification: compact_report(VerificationOutcome::Invalid, Some((stage, reason)))?,
    })
}

fn compact_report(
    outcome: VerificationOutcome,
    failure: Option<(VerificationStageName, &'static str)>,
) -> Result<VerificationReport, CredentialVerificationError> {
    let stages = VerificationStageName::ALL
        .into_iter()
        .map(|name| {
            let (status, reason) = match failure {
                Some((failed, reason)) if name == failed => {
                    (VerificationStageStatus::Failed, Some(reason.to_owned()))
                }
                Some(_) => (VerificationStageStatus::NotChecked, None),
                None if matches!(
                    name,
                    VerificationStageName::Structural
                        | VerificationStageName::Proof
                        | VerificationStageName::Schema
                ) =>
                {
                    (VerificationStageStatus::Passed, None)
                }
                None => (VerificationStageStatus::NotChecked, None),
            };
            VerificationStage::new(name, status, reason)
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| CredentialVerificationError::InvalidCredential)?;
    VerificationReport::new(outcome, stages)
        .map_err(|_| CredentialVerificationError::InvalidCredential)
}

async fn inspect_policy(
    credential_bytes: &[u8],
    detached_proof: Option<&[u8]>,
    inspection: CredentialInspection,
    policy: &CompactCredentialPolicy,
) -> Result<CredentialInspection, CredentialVerificationError> {
    let credential = parse_credential(credential_bytes)?;
    let proof = parse_proof(detached_proof.ok_or(CredentialVerificationError::InvalidCredential)?)?;
    let issuer_did_value = did_from_contract_address(
        policy.trust.network(),
        credential.issuer.did_contract_address,
    );
    let issuer_did = MidnightDid::parse(issuer_did_value.clone())
        .map_err(|_| CredentialVerificationError::InvalidCredential)?;
    let method_fragment = method_fragment(&credential.issuer.method_id)
        .ok_or(CredentialVerificationError::InvalidCredential)?;
    let canonical_method = format!("{}{method_fragment}", issuer_did.as_str());
    let resolution = match policy.resolver.resolve(&issuer_did).await {
        Ok(resolution) => resolution,
        Err(error) => {
            let reason = match error {
                DidResolutionPortError::NotFound => "issuer_not_found",
                DidResolutionPortError::InvalidDid => "invalid_issuer_did",
                DidResolutionPortError::MethodNotSupported => "issuer_method_unsupported",
                DidResolutionPortError::Unavailable
                | DidResolutionPortError::InvalidResponse
                | DidResolutionPortError::Rejected => "issuer_resolution_error",
            };
            return policy_failure(
                inspection,
                VerificationOutcome::Error,
                VerificationStageName::Issuer,
                reason,
            );
        }
    };
    #[cfg(feature = "development-dynamic-preprod-issuers")]
    if matches!(policy.trust, CompactIssuerTrust::DynamicPreprod) {
        if resolution.source() != oxid_identity_domain::DidResolutionSource::Live {
            return policy_failure(
                inspection,
                VerificationOutcome::Invalid,
                VerificationStageName::Issuer,
                "issuer_resolution_not_live",
            );
        }
        if resolution.document_metadata().deactivated == Some(true) {
            return policy_failure(
                inspection,
                VerificationOutcome::Invalid,
                VerificationStageName::Issuer,
                "issuer_deactivated",
            );
        }
    }
    if resolution.document().id() != &issuer_did {
        return policy_failure(
            inspection,
            VerificationOutcome::Invalid,
            VerificationStageName::Issuer,
            "issuer_subject_mismatch",
        );
    }
    let Some(method) = resolution
        .document()
        .verification_methods()
        .iter()
        .find(|method| method.id() == canonical_method)
    else {
        return policy_failure(
            inspection,
            VerificationOutcome::Invalid,
            VerificationStageName::Issuer,
            "verification_method_missing",
        );
    };
    let assertion_authorized = resolution
        .document()
        .relationships()
        .iter()
        .any(|relationship| {
            relationship.relationship() == VerificationRelationship::AssertionMethod
                && relationship
                    .method_ids()
                    .iter()
                    .any(|id| id == &canonical_method || id == method_fragment)
        });
    if !assertion_authorized {
        return policy_failure(
            inspection,
            VerificationOutcome::Invalid,
            VerificationStageName::Issuer,
            "method_not_assertion_authorized",
        );
    }
    if method.controller() != &issuer_did {
        return policy_failure(
            inspection,
            VerificationOutcome::Invalid,
            VerificationStageName::Issuer,
            "method_controller_mismatch",
        );
    }
    let proof_key =
        point_bytes(proof.public_key).ok_or(CredentialVerificationError::InvalidCredential)?;
    if !jwk_matches_proof(method.public_key_jwk(), &proof_key, &policy.trust) {
        return policy_failure(
            inspection,
            VerificationOutcome::Invalid,
            VerificationStageName::Issuer,
            "issuer_key_mismatch",
        );
    }

    let now = policy
        .clock
        .now()
        .map_err(|error| match error {
            PlatformError::ClockUnavailable | PlatformError::RandomnessUnavailable => {
                CredentialVerificationError::Unavailable
            }
        })?
        .value()
        / 1_000;
    let temporal_failure = if credential.issued_at > now {
        Some("issuance_in_future")
    } else if proof.created_at < credential.issued_at {
        Some("proof_before_issuance")
    } else if proof.created_at > now {
        Some("proof_in_future")
    } else if credential.has_expiration && proof.created_at >= credential.expires_at {
        Some("proof_after_expiration")
    } else if credential.has_expiration && now >= credential.expires_at {
        Some("credential_expired")
    } else {
        None
    };
    if let Some(reason) = temporal_failure {
        return policy_failure(
            inspection,
            VerificationOutcome::Invalid,
            VerificationStageName::Temporal,
            reason,
        );
    }

    let trusted = match &policy.trust {
        CompactIssuerTrust::Anchored(anchor) => {
            anchor.matches(&issuer_did_value, &credential.issuer.method_id, &proof_key)
        }
        #[cfg(feature = "development-dynamic-preprod-issuers")]
        CompactIssuerTrust::DynamicPreprod => true,
    };
    if !trusted {
        return policy_failure(
            inspection,
            VerificationOutcome::Invalid,
            VerificationStageName::Trust,
            "issuer_not_trusted",
        );
    }

    Ok(CredentialInspection {
        id: inspection.id,
        metadata: inspection.metadata,
        verification: policy_report(VerificationOutcome::Valid, None)?,
    })
}

fn policy_failure(
    inspection: CredentialInspection,
    outcome: VerificationOutcome,
    stage: VerificationStageName,
    reason: &'static str,
) -> Result<CredentialInspection, CredentialVerificationError> {
    Ok(CredentialInspection {
        id: inspection.id,
        metadata: inspection.metadata,
        verification: policy_report(outcome, Some((stage, reason)))?,
    })
}

fn policy_report(
    outcome: VerificationOutcome,
    failure: Option<(VerificationStageName, &'static str)>,
) -> Result<VerificationReport, CredentialVerificationError> {
    let stages = VerificationStageName::ALL
        .into_iter()
        .map(|name| {
            let passed = match failure.map(|(stage, _)| stage) {
                None => matches!(
                    name,
                    VerificationStageName::Structural
                        | VerificationStageName::Issuer
                        | VerificationStageName::Proof
                        | VerificationStageName::Temporal
                        | VerificationStageName::Schema
                        | VerificationStageName::Trust
                ),
                Some(VerificationStageName::Issuer) => name == VerificationStageName::Structural,
                Some(VerificationStageName::Temporal) => matches!(
                    name,
                    VerificationStageName::Structural
                        | VerificationStageName::Issuer
                        | VerificationStageName::Proof
                        | VerificationStageName::Schema
                ),
                Some(VerificationStageName::Trust) => matches!(
                    name,
                    VerificationStageName::Structural
                        | VerificationStageName::Issuer
                        | VerificationStageName::Proof
                        | VerificationStageName::Temporal
                        | VerificationStageName::Schema
                ),
                Some(_) => false,
            };
            let (status, reason) = if failure.is_some_and(|(stage, _)| stage == name) {
                (
                    VerificationStageStatus::Failed,
                    failure.map(|(_, reason)| reason.to_owned()),
                )
            } else if passed {
                (VerificationStageStatus::Passed, None)
            } else {
                (VerificationStageStatus::NotChecked, None)
            };
            VerificationStage::new(name, status, reason)
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| CredentialVerificationError::InvalidCredential)?;
    VerificationReport::new(outcome, stages)
        .map_err(|_| CredentialVerificationError::InvalidCredential)
}

fn method_fragment(method_id: &[u8; 32]) -> Option<&str> {
    let end = method_id
        .iter()
        .rposition(|byte| *byte != 0)
        .map_or(0, |index| index + 1);
    let value = std::str::from_utf8(&method_id[..end]).ok()?;
    let fragment = value.strip_prefix('#')?;
    if fragment.is_empty()
        || !fragment.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_' | b':' | b'%')
        })
    {
        return None;
    }
    Some(value)
}

/// Checks the holder address and method encoded in the signed Compact body
/// against the holder binding selected for this issuance request.
pub fn validate_compact_holder_binding(
    signed_credential: &[u8],
    expected_binding_method: &str,
) -> Result<(), CredentialVerificationError> {
    let invalid = CredentialVerificationError::InvalidCredential;
    let (expected_did, _) = expected_binding_method.split_once('#').ok_or(invalid)?;
    let did = MidnightDid::parse(expected_did).map_err(|_| invalid)?;
    if did.network() == MidnightNetwork::Offchain {
        return Err(invalid);
    }
    let holder = parse_credential(signed_credential)?.holder;
    let fragment = method_fragment(&holder.method_id).ok_or(invalid)?;
    let actual_did = did_from_contract_address(did.network(), holder.did_contract_address);
    (format!("{actual_did}{fragment}") == expected_binding_method)
        .then_some(())
        .ok_or(invalid)
}

fn point_bytes(point: EmbeddedGroupAffine) -> Option<[u8; 64]> {
    let mut bytes = [0_u8; 64];
    bytes[..32].copy_from_slice(&point.x()?.as_le_bytes());
    bytes[32..].copy_from_slice(&point.y()?.as_le_bytes());
    Some(bytes)
}

fn jwk_matches_proof(
    jwk: &oxid_identity_domain::PublicJwk,
    proof_key: &[u8; 64],
    trust: &CompactIssuerTrust,
) -> bool {
    if jwk.key_type() != JwkKeyType::Ec || jwk.curve() != JwkCurve::Jubjub {
        return false;
    }
    let Some(y) = jwk.y() else {
        return false;
    };
    let decode = |value| match trust {
        CompactIssuerTrust::Anchored(anchor) => anchor.decode_jwk_coordinate(value),
        #[cfg(feature = "development-dynamic-preprod-issuers")]
        CompactIssuerTrust::DynamicPreprod => {
            midnight_did_domain::decode_jubjub_jwk_coordinate_to_little_endian(value, "Jubjub").ok()
        }
    };
    matches!((decode(jwk.x()), decode(y)), (Some(x), Some(y)) if x == proof_key[..32] && y == proof_key[32..])
}

pub(crate) fn parse_credential(
    bytes: &[u8],
) -> Result<CompactCredential, CredentialVerificationError> {
    let chunks = parse_mcv1(bytes, CREDENTIAL_CHUNKS)?;
    let commitments = DigitalPassportCommitments {
        first_name: fixed(&chunks[12])?,
        last_name: fixed(&chunks[13])?,
        date_of_birth: fixed(&chunks[14])?,
        document_number: fixed(&chunks[15])?,
        issuing_state: fixed(&chunks[16])?,
        claim_root: fixed(&chunks[17])?,
    };
    Ok(CompactCredential {
        version: integer(&chunks[0])?,
        package_id: fixed(&chunks[1])?,
        schema_id: fixed(&chunks[2])?,
        major_version: integer(&chunks[3])?,
        minor_version: integer(&chunks[4])?,
        issuer: VerificationMethodRef {
            did_contract_address: fixed(&chunks[5])?,
            method_id: fixed(&chunks[6])?,
        },
        holder: VerificationMethodRef {
            did_contract_address: fixed(&chunks[7])?,
            method_id: fixed(&chunks[8])?,
        },
        issued_at: integer(&chunks[9])?,
        has_expiration: boolean(&chunks[10])?,
        expires_at: integer(&chunks[11])?,
        commitments,
    })
}

pub(crate) fn parse_proof(bytes: &[u8]) -> Result<CompactProof, CredentialVerificationError> {
    let chunks = parse_mcv1(bytes, PROOF_CHUNKS)?;
    Ok(CompactProof {
        signer: VerificationMethodRef {
            did_contract_address: fixed(&chunks[0])?,
            method_id: fixed(&chunks[1])?,
        },
        created_at: integer(&chunks[2])?,
        challenge_hash: fixed(&chunks[3])?,
        public_key: point(&chunks[4], &chunks[5])?,
        announcement: point(&chunks[6], &chunks[7])?,
        response: field(&chunks[8])?,
    })
}

fn parse_mcv1(
    bytes: &[u8],
    expected_chunks: usize,
) -> Result<Vec<Vec<u8>>, CredentialVerificationError> {
    if bytes.len() < 8 || bytes.len() > MAX_SIGNED_CREDENTIAL_BYTES || &bytes[..4] != MCV1_MAGIC {
        return Err(CredentialVerificationError::UnsupportedFormat);
    }
    let count = u32::from_be_bytes(
        bytes[4..8]
            .try_into()
            .map_err(|_| CredentialVerificationError::InvalidCredential)?,
    ) as usize;
    if count != expected_chunks {
        return Err(CredentialVerificationError::InvalidCredential);
    }
    let mut offset: usize = 8;
    let mut chunks = Vec::with_capacity(count);
    for _ in 0..count {
        let length_end = offset
            .checked_add(4)
            .filter(|end| *end <= bytes.len())
            .ok_or(CredentialVerificationError::InvalidCredential)?;
        let length = u32::from_be_bytes(
            bytes[offset..length_end]
                .try_into()
                .map_err(|_| CredentialVerificationError::InvalidCredential)?,
        ) as usize;
        offset = length_end;
        let end = offset
            .checked_add(length)
            .filter(|end| *end <= bytes.len())
            .ok_or(CredentialVerificationError::InvalidCredential)?;
        let chunk = bytes[offset..end].to_vec();
        if chunk.last() == Some(&0) {
            return Err(CredentialVerificationError::InvalidCredential);
        }
        chunks.push(chunk);
        offset = end;
    }
    if offset != bytes.len() {
        return Err(CredentialVerificationError::InvalidCredential);
    }
    Ok(chunks)
}

fn fixed<const N: usize>(bytes: &[u8]) -> Result<[u8; N], CredentialVerificationError> {
    if bytes.len() > N {
        return Err(CredentialVerificationError::InvalidCredential);
    }
    let mut value = [0; N];
    value[..bytes.len()].copy_from_slice(bytes);
    Ok(value)
}

fn integer<T>(bytes: &[u8]) -> Result<T, CredentialVerificationError>
where
    T: TryFrom<u64>,
{
    if bytes.len() > 8 {
        return Err(CredentialVerificationError::InvalidCredential);
    }
    let mut value = [0; 8];
    value[..bytes.len()].copy_from_slice(bytes);
    T::try_from(u64::from_le_bytes(value))
        .map_err(|_| CredentialVerificationError::InvalidCredential)
}

fn boolean(bytes: &[u8]) -> Result<bool, CredentialVerificationError> {
    match bytes {
        [] => Ok(false),
        [1] => Ok(true),
        _ => Err(CredentialVerificationError::InvalidCredential),
    }
}

fn field(bytes: &[u8]) -> Result<Fr, CredentialVerificationError> {
    if bytes.len() > 32 {
        return Err(CredentialVerificationError::InvalidCredential);
    }
    Fr::from_le_bytes(bytes).ok_or(CredentialVerificationError::InvalidCredential)
}

fn point(x: &[u8], y: &[u8]) -> Result<EmbeddedGroupAffine, CredentialVerificationError> {
    let x = field(x)?;
    let y = field(y)?;
    if x == Fr::from(0_u64) && y == Fr::from(0_u64) {
        // The MCV1 codec uses the all-zero pair for the identity point. A
        // Schnorr issuer key or announcement at identity would admit the
        // trivial all-zero proof, so credential proofs must reject it.
        return Err(CredentialVerificationError::InvalidCredential);
    }
    EmbeddedGroupAffine::new(x, y).ok_or(CredentialVerificationError::InvalidCredential)
}

fn verify_issuance_proof(credential: &CompactCredential, proof: &CompactProof) -> bool {
    let challenge = issuance_challenge(credential, proof);
    EmbeddedGroupAffine::generator() * proof.response
        == proof.announcement + proof.public_key * challenge
}

fn issuance_challenge(credential: &CompactCredential, proof: &CompactProof) -> Fr {
    let body_root = credential_body_root(credential);
    let proof_payload_root = persistent_hash(&(
        body_root,
        padded::<32>(ISSUANCE_CONTEXT),
        persistent_hash(&(proof.signer.did_contract_address, proof.signer.method_id)),
        upgrade_from_transient(transient_hash_value(proof.created_at)).0,
        proof.challenge_hash,
    ));
    degrade_to_transient(midnight_base_crypto::hash::HashOutput(persistent_hash(&(
        proof_payload_root,
        upgrade_from_transient(transient_hash_value(proof.public_key)).0,
        upgrade_from_transient(transient_hash_value(proof.announcement)).0,
    ))))
}

fn issue_bound_standalone_credential(
    request: &BoundCredentialRequest,
    issued_at: u64,
) -> Result<BoundCredentialBundle, BoundCredentialError> {
    let holder = holder_binding(request)?;
    validate_holder_public_key(request)?;

    let mut credential = parse_credential(&super::standalone_compact_credential())
        .map_err(|_| BoundCredentialError::Unavailable)?;
    credential.holder = holder;
    // The checked-in reference body is historical. Standalone issuance signs
    // a fresh holder-bound body with a bounded ten-year development lifetime.
    credential.issued_at = issued_at;
    credential.has_expiration = true;
    credential.expires_at = credential
        .issued_at
        .checked_add(10 * 365 * 24 * 60 * 60)
        .ok_or(BoundCredentialError::Unavailable)?;

    let template = parse_proof(&super::standalone_compact_proof())
        .map_err(|_| BoundCredentialError::Unavailable)?;
    let secret = EmbeddedFr::from(STANDALONE_PUBLIC_ISSUER_SCALAR);
    let public_key = EmbeddedGroupAffine::generator() * secret;
    if template.signer != credential.issuer || template.public_key != public_key {
        return Err(BoundCredentialError::Unavailable);
    }
    let nonce = EmbeddedFr::from(STANDALONE_PUBLIC_NONCE_SCALAR);
    let mut proof = CompactProof {
        signer: credential.issuer,
        created_at: issued_at,
        challenge_hash: template.challenge_hash,
        public_key,
        announcement: EmbeddedGroupAffine::generator() * nonce,
        response: Fr::from(0_u64),
    };
    let challenge = issuance_challenge(&credential, &proof);
    let response = nonce
        + EmbeddedFr::try_from(challenge).map_err(|_| BoundCredentialError::Unavailable)? * secret;
    proof.response =
        Fr::from_le_bytes(&response.as_le_bytes()).ok_or(BoundCredentialError::Unavailable)?;
    if !verify_issuance_proof(&credential, &proof) {
        return Err(BoundCredentialError::Unavailable);
    }

    Ok(BoundCredentialBundle {
        signed_bytes: encode_credential(&credential)?,
        detached_proof: Some(encode_proof(&proof)?),
        private_material: Some(super::standalone_private_material()),
    })
}

fn holder_binding(
    request: &BoundCredentialRequest,
) -> Result<VerificationMethodRef, BoundCredentialError> {
    let identifier = request
        .holder_did
        .strip_prefix("did:midnight:undeployed:")
        .ok_or(BoundCredentialError::InvalidHolderBinding)?;
    let did_contract_address = hex::decode(identifier)
        .ok()
        .and_then(|value| <[u8; 32]>::try_from(value).ok())
        .ok_or(BoundCredentialError::InvalidHolderBinding)?;
    if hex::encode(did_contract_address) != identifier {
        return Err(BoundCredentialError::InvalidHolderBinding);
    }
    let fragment = request
        .holder_binding_method_id
        .strip_prefix(&request.holder_did)
        .filter(|value| value.starts_with('#') && value.len() <= 32)
        .ok_or(BoundCredentialError::InvalidHolderBinding)?;
    if fragment.len() < 2
        || !fragment.bytes().all(|byte| {
            byte == b'#'
                || byte.is_ascii_alphanumeric()
                || matches!(byte, b'.' | b'-' | b'_' | b':' | b'%')
        })
    {
        return Err(BoundCredentialError::InvalidHolderBinding);
    }
    let mut method_id = [0_u8; 32];
    method_id[..fragment.len()].copy_from_slice(fragment.as_bytes());
    Ok(VerificationMethodRef {
        did_contract_address,
        method_id,
    })
}

fn validate_holder_public_key(
    request: &BoundCredentialRequest,
) -> Result<(), BoundCredentialError> {
    let decode = |value: &str| {
        general_purpose::URL_SAFE_NO_PAD
            .decode(value)
            .ok()
            .filter(|bytes| general_purpose::URL_SAFE_NO_PAD.encode(bytes) == value)
            .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
            .and_then(|bytes| Fr::from_le_bytes(&bytes))
            .ok_or(BoundCredentialError::InvalidHolderBinding)
    };
    let point = EmbeddedGroupAffine::new(
        decode(&request.public_key_x)?,
        decode(&request.public_key_y)?,
    )
    .ok_or(BoundCredentialError::InvalidHolderBinding)?;
    if point.is_identity() {
        Err(BoundCredentialError::InvalidHolderBinding)
    } else {
        Ok(())
    }
}

fn encode_credential(credential: &CompactCredential) -> Result<Vec<u8>, BoundCredentialError> {
    Ok(encode_mcv1(&[
        integer_chunk(credential.version),
        bytes_chunk(&credential.package_id),
        bytes_chunk(&credential.schema_id),
        integer_chunk(credential.major_version),
        integer_chunk(credential.minor_version),
        bytes_chunk(&credential.issuer.did_contract_address),
        bytes_chunk(&credential.issuer.method_id),
        bytes_chunk(&credential.holder.did_contract_address),
        bytes_chunk(&credential.holder.method_id),
        integer_chunk(credential.issued_at),
        if credential.has_expiration {
            vec![1]
        } else {
            Vec::new()
        },
        integer_chunk(credential.expires_at),
        bytes_chunk(&credential.commitments.first_name),
        bytes_chunk(&credential.commitments.last_name),
        bytes_chunk(&credential.commitments.date_of_birth),
        bytes_chunk(&credential.commitments.document_number),
        bytes_chunk(&credential.commitments.issuing_state),
        bytes_chunk(&credential.commitments.claim_root),
    ]))
}

pub(crate) fn encode_proof(proof: &CompactProof) -> Result<Vec<u8>, BoundCredentialError> {
    let public_x = proof
        .public_key
        .x()
        .ok_or(BoundCredentialError::Unavailable)?;
    let public_y = proof
        .public_key
        .y()
        .ok_or(BoundCredentialError::Unavailable)?;
    let announcement_x = proof
        .announcement
        .x()
        .ok_or(BoundCredentialError::Unavailable)?;
    let announcement_y = proof
        .announcement
        .y()
        .ok_or(BoundCredentialError::Unavailable)?;
    Ok(encode_mcv1(&[
        bytes_chunk(&proof.signer.did_contract_address),
        bytes_chunk(&proof.signer.method_id),
        integer_chunk(proof.created_at),
        bytes_chunk(&proof.challenge_hash),
        bytes_chunk(&public_x.as_le_bytes()),
        bytes_chunk(&public_y.as_le_bytes()),
        bytes_chunk(&announcement_x.as_le_bytes()),
        bytes_chunk(&announcement_y.as_le_bytes()),
        bytes_chunk(&proof.response.as_le_bytes()),
    ]))
}

fn encode_mcv1(chunks: &[Vec<u8>]) -> Vec<u8> {
    let mut output = Vec::new();
    output.extend_from_slice(MCV1_MAGIC);
    output.extend_from_slice(&(chunks.len() as u32).to_be_bytes());
    for chunk in chunks {
        output.extend_from_slice(&(chunk.len() as u32).to_be_bytes());
        output.extend_from_slice(chunk);
    }
    output
}

fn bytes_chunk(bytes: &[u8]) -> Vec<u8> {
    let length = bytes
        .iter()
        .rposition(|byte| *byte != 0)
        .map_or(0, |index| index + 1);
    bytes[..length].to_vec()
}

fn integer_chunk<T: Into<u64>>(value: T) -> Vec<u8> {
    bytes_chunk(&value.into().to_le_bytes())
}

pub(crate) fn credential_body_root(credential: &CompactCredential) -> [u8; 32] {
    persistent_hash(&(
        credential.version,
        (
            credential.package_id,
            credential.schema_id,
            credential.major_version,
            credential.minor_version,
        ),
        (
            credential.issuer.did_contract_address,
            credential.issuer.method_id,
        ),
        (
            credential.holder.did_contract_address,
            credential.holder.method_id,
        ),
        (),
        credential.issued_at,
        credential.has_expiration,
        credential.expires_at,
        (),
        (
            credential.commitments.first_name,
            credential.commitments.last_name,
            credential.commitments.date_of_birth,
            credential.commitments.document_number,
            credential.commitments.issuing_state,
        ),
        credential.commitments.claim_root,
    ))
}

fn claim_root(commitments: &DigitalPassportCommitments) -> [u8; 32] {
    persistent_hash(&(
        padded::<32>(b"midnight:vc:digital-passport:v1"),
        commitments.first_name,
        commitments.last_name,
        commitments.date_of_birth,
        commitments.document_number,
        commitments.issuing_state,
    ))
}

pub(crate) fn transient_hash_value<T>(value: T) -> Fr
where
    midnight_base_crypto::fab::AlignedValue: From<T>,
{
    let aligned = ValueReprAlignedValue(midnight_base_crypto::fab::AlignedValue::from(value));
    transient_hash(&aligned.field_vec())
}

pub(crate) fn persistent_hash<T: BinaryHashRepr + ?Sized>(value: &T) -> [u8; 32] {
    let mut writer = PersistentHashWriter::new();
    value.binary_repr(&mut writer);
    writer.finalize().0
}

fn did_from_contract_address(network: MidnightNetwork, address: [u8; 32]) -> String {
    format!("did:midnight:{}:{}", network.as_str(), hex::encode(address))
}

const fn padded<const N: usize>(value: &[u8]) -> [u8; N] {
    let mut padded = [0; N];
    let mut index = 0;
    while index < value.len() && index < N {
        padded[index] = value[index];
        index += 1;
    }
    padded
}

#[cfg(test)]
mod tests {
    use oxid_identity_application::{DidResolutionPort, DidResolutionPortFuture};
    use oxid_identity_domain::{
        DID_CONTEXT, DidDocument, DidDocumentMetadata, DidDocumentParts, DidResolution,
        DidResolutionMetadata, DidResolutionSource, JWK_CONTEXT, PublicJwk, VerificationMethod,
        VerificationRelationshipEntry,
    };
    use oxid_platform_ports::PlatformError;
    use std::{
        future::Future,
        pin::Pin,
        sync::Arc,
        task::{Context, Poll, Waker},
    };

    use super::*;

    const BODY_ROOT: [u8; 32] = [
        0xb4, 0x2f, 0x11, 0x15, 0x04, 0x2c, 0xef, 0xec, 0xbd, 0x53, 0x80, 0xa0, 0xa6, 0x30, 0xc0,
        0xef, 0x5f, 0x18, 0xbb, 0x13, 0xe7, 0x61, 0x5c, 0xb1, 0xde, 0x9d, 0x36, 0x25, 0x6f, 0x10,
        0x04, 0x32,
    ];

    fn fixture(value: &str) -> Vec<u8> {
        general_purpose::STANDARD
            .decode(value.trim())
            .expect("fixture base64")
    }

    #[test]
    fn ledger9_portal_anchor_and_resolved_jwk_use_canonical_big_endian_coordinates() {
        use midnight_did_domain::encode_jubjub_jwk_coordinate_from_little_endian;
        use sha2::{Digest as _, Sha256};

        let proof = parse_proof(&crate::standalone_compact_proof()).expect("proof");
        let proof_key = point_bytes(proof.public_key).expect("public coordinates");
        let x = encode_jubjub_jwk_coordinate_from_little_endian(&proof_key[..32], "x").unwrap();
        let y = encode_jubjub_jwk_coordinate_from_little_endian(&proof_key[32..], "y").unwrap();
        let wire = serde_json::json!({"crv":"Jubjub","kty":"EC","x":x,"y":y});
        let digest = hex::encode(Sha256::digest(serde_json::to_vec(&wire).unwrap()));
        let did = did_from_contract_address(
            MidnightNetwork::Undeployed,
            proof.signer.did_contract_address,
        );
        let method = format!("{did}{}", method_fragment(&proof.signer.method_id).unwrap());
        let anchor = DigitalPassportIssuerTrustAnchor::from_ledger9_portal_jubjub(
            &did, &method, &x, &y, &digest,
        )
        .unwrap();
        assert!(anchor.matches(&did, &proof.signer.method_id, &proof_key));
        let resolved = PublicJwk::new(JwkKeyType::Ec, JwkCurve::Jubjub, x, Some(y)).unwrap();
        let ledger9_trust = CompactIssuerTrust::Anchored(anchor.clone());
        assert!(jwk_matches_proof(&resolved, &proof_key, &ledger9_trust));
        let standalone_trust =
            CompactIssuerTrust::Anchored(crate::standalone_digital_passport_issuer_trust_anchor());
        assert!(!jwk_matches_proof(&resolved, &proof_key, &standalone_trust));
        let legacy = PublicJwk::new(
            JwkKeyType::Ec,
            JwkCurve::Jubjub,
            general_purpose::URL_SAFE_NO_PAD.encode(&proof_key[..32]),
            Some(general_purpose::URL_SAFE_NO_PAD.encode(&proof_key[32..])),
        )
        .unwrap();
        assert!(!jwk_matches_proof(&legacy, &proof_key, &ledger9_trust));
    }

    fn bound_request() -> BoundCredentialRequest {
        let holder_key = EmbeddedGroupAffine::generator() * EmbeddedFr::from(987_654_321_u64);
        BoundCredentialRequest {
            holder_did: format!("did:midnight:undeployed:{}", "ab".repeat(32)),
            holder_binding_method_id: format!(
                "did:midnight:undeployed:{}#holder-jubjub-1",
                "ab".repeat(32)
            ),
            public_key_x: general_purpose::URL_SAFE_NO_PAD
                .encode(holder_key.x().expect("holder x").as_le_bytes()),
            public_key_y: general_purpose::URL_SAFE_NO_PAD
                .encode(holder_key.y().expect("holder y").as_le_bytes()),
        }
    }

    #[derive(Clone, Copy)]
    struct FixedClock(u64);

    impl ClockPort for FixedClock {
        fn now(&self) -> Result<UnixTimestampMillis, PlatformError> {
            Ok(UnixTimestampMillis::new(self.0.saturating_mul(1_000)))
        }
    }

    #[derive(Clone, Copy)]
    enum ResolverMode {
        Valid,
        MissingMethod,
        NotAssertionAuthorized,
        WrongKey,
        WrongNetworkDocument,
        Unavailable,
        #[cfg(feature = "development-dynamic-preprod-issuers")]
        LiveValid,
        #[cfg(feature = "development-dynamic-preprod-issuers")]
        LiveWrongKey,
        #[cfg(feature = "development-dynamic-preprod-issuers")]
        LiveNotAssertionAuthorized,
        #[cfg(feature = "development-dynamic-preprod-issuers")]
        LiveDeactivated,
    }

    struct PolicyResolver(ResolverMode);

    impl DidResolutionPort for PolicyResolver {
        fn resolve<'a>(&'a self, did: &'a MidnightDid) -> DidResolutionPortFuture<'a> {
            let did = if matches!(self.0, ResolverMode::WrongNetworkDocument) {
                MidnightDid::parse(did.as_str().replacen(":preview:", ":undeployed:", 1))
                    .expect("fixture DID")
            } else {
                did.clone()
            };
            let mode = self.0;
            Box::pin(async move {
                if matches!(mode, ResolverMode::Unavailable) {
                    return Err(DidResolutionPortError::Unavailable);
                }
                let (methods, relationships) = if matches!(mode, ResolverMode::MissingMethod) {
                    (Vec::new(), Vec::new())
                } else {
                    let proof = parse_proof(&super::super::standalone_compact_proof())
                        .expect("standalone proof");
                    let coordinates = point_bytes(proof.public_key).expect("issuer key");
                    let wrong_key = matches!(mode, ResolverMode::WrongKey) || {
                        #[cfg(feature = "development-dynamic-preprod-issuers")]
                        {
                            matches!(mode, ResolverMode::LiveWrongKey)
                        }
                        #[cfg(not(feature = "development-dynamic-preprod-issuers"))]
                        false
                    };
                    let x = if wrong_key {
                        [7_u8; 32]
                    } else {
                        coordinates[..32].try_into().expect("x")
                    };
                    let y = if wrong_key {
                        [9_u8; 32]
                    } else {
                        coordinates[32..].try_into().expect("y")
                    };
                    let (x, y) = if did.network() == MidnightNetwork::Preprod {
                        (
                            midnight_did_domain::encode_jubjub_jwk_coordinate_from_little_endian(
                                &x, "x",
                            )
                            .expect("Ledger 9 x"),
                            midnight_did_domain::encode_jubjub_jwk_coordinate_from_little_endian(
                                &y, "y",
                            )
                            .expect("Ledger 9 y"),
                        )
                    } else {
                        (
                            general_purpose::URL_SAFE_NO_PAD.encode(x),
                            general_purpose::URL_SAFE_NO_PAD.encode(y),
                        )
                    };
                    let method = VerificationMethod::new(
                        &did,
                        "#issuer-key-1",
                        did.clone(),
                        PublicJwk::new(JwkKeyType::Ec, JwkCurve::Jubjub, x, Some(y)).expect("JWK"),
                    )
                    .expect("method");
                    let unauthorized = matches!(mode, ResolverMode::NotAssertionAuthorized) || {
                        #[cfg(feature = "development-dynamic-preprod-issuers")]
                        {
                            matches!(mode, ResolverMode::LiveNotAssertionAuthorized)
                        }
                        #[cfg(not(feature = "development-dynamic-preprod-issuers"))]
                        false
                    };
                    let relationship = if unauthorized {
                        VerificationRelationship::Authentication
                    } else {
                        VerificationRelationship::AssertionMethod
                    };
                    (
                        vec![method],
                        vec![VerificationRelationshipEntry::new(
                            relationship,
                            vec!["#issuer-key-1".to_owned()],
                        )],
                    )
                };
                let document = DidDocument::new(DidDocumentParts {
                    contexts: vec![DID_CONTEXT.to_owned(), JWK_CONTEXT.to_owned()],
                    id: did.clone(),
                    controllers: vec![did],
                    also_known_as: Vec::new(),
                    verification_methods: methods,
                    relationships,
                    services: Vec::new(),
                })
                .expect("document");
                Ok(DidResolution::new(
                    document,
                    DidDocumentMetadata {
                        deactivated: {
                            #[cfg(feature = "development-dynamic-preprod-issuers")]
                            {
                                matches!(mode, ResolverMode::LiveDeactivated).then_some(true)
                            }
                            #[cfg(not(feature = "development-dynamic-preprod-issuers"))]
                            None
                        },
                        ..DidDocumentMetadata::default()
                    },
                    DidResolutionMetadata::default(),
                    {
                        #[cfg(feature = "development-dynamic-preprod-issuers")]
                        {
                            if matches!(
                                mode,
                                ResolverMode::LiveValid
                                    | ResolverMode::LiveWrongKey
                                    | ResolverMode::LiveNotAssertionAuthorized
                                    | ResolverMode::LiveDeactivated
                            ) {
                                DidResolutionSource::Live
                            } else {
                                DidResolutionSource::Standalone
                            }
                        }
                        #[cfg(not(feature = "development-dynamic-preprod-issuers"))]
                        DidResolutionSource::Standalone
                    },
                ))
            })
        }
    }

    fn policy_verifier(mode: ResolverMode, now: u64) -> MidnightCompactCredentialVerifier {
        MidnightCompactCredentialVerifier::with_policy(
            Arc::new(PolicyResolver(mode)),
            Arc::new(FixedClock(now)),
            super::super::standalone_digital_passport_issuer_trust_anchor(),
        )
    }

    fn poll<T>(future: Pin<Box<dyn Future<Output = T> + Send + '_>>) -> T {
        let mut context = Context::from_waker(Waker::noop());
        let mut future = future;
        match future.as_mut().poll(&mut context) {
            Poll::Ready(output) => output,
            Poll::Pending => panic!("test future unexpectedly pending"),
        }
    }

    fn signed_proof(credential: &CompactCredential, created_at: u64) -> CompactProof {
        let secret = EmbeddedFr::from(STANDALONE_PUBLIC_ISSUER_SCALAR);
        let nonce = EmbeddedFr::from(STANDALONE_PUBLIC_NONCE_SCALAR);
        let template = parse_proof(&super::super::standalone_compact_proof()).expect("proof");
        let mut proof = CompactProof {
            signer: credential.issuer,
            created_at,
            challenge_hash: template.challenge_hash,
            public_key: EmbeddedGroupAffine::generator() * secret,
            announcement: EmbeddedGroupAffine::generator() * nonce,
            response: Fr::from(0_u64),
        };
        let challenge = issuance_challenge(credential, &proof);
        let response = nonce + EmbeddedFr::try_from(challenge).expect("challenge") * secret;
        proof.response = Fr::from_le_bytes(&response.as_le_bytes()).expect("response");
        proof
    }

    fn stage(inspection: &CredentialInspection, name: VerificationStageName) -> &VerificationStage {
        inspection
            .verification
            .stages()
            .iter()
            .find(|stage| stage.name() == name)
            .expect("stage")
    }

    #[test]
    fn matches_upstream_body_root_and_issuance_proof() {
        let body = fixture(super::super::STANDALONE_COMPACT_CREDENTIAL_B64);
        let proof = fixture(super::super::STANDALONE_COMPACT_PROOF_B64);
        let credential = parse_credential(&body).expect("credential");
        let proof_value = parse_proof(&proof).expect("proof");
        assert_eq!(
            encode_credential(&credential).expect("credential codec"),
            body
        );
        assert_eq!(encode_proof(&proof_value).expect("proof codec"), proof);
        assert_eq!(credential_body_root(&credential), BODY_ROOT);
        assert!(verify_issuance_proof(&credential, &proof_value));
        let inspected = super::inspect(&body, Some(&proof)).expect("inspection");
        assert_eq!(inspected.verification.outcome(), VerificationOutcome::Valid);
        assert_eq!(
            inspected.metadata.format(),
            CredentialFormat::MidnightCompactVc
        );
        for stage in inspected.verification.stages() {
            let expected = if matches!(
                stage.name(),
                VerificationStageName::Structural
                    | VerificationStageName::Proof
                    | VerificationStageName::Schema
            ) {
                VerificationStageStatus::Passed
            } else {
                VerificationStageStatus::NotChecked
            };
            assert_eq!(stage.status(), expected, "{:?}", stage.name());
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn pinned_proof_crate_matches_compact_credentials_and_rejects_other_issuers() {
        use midnight_vc_proof::{
            ResolvedIssuer, VerificationMethodRef, VerificationOutcome as NativeOutcome,
            decode_detached_proof, digital_passport_body_root, encode_detached_proof,
            verify_digital_passport,
        };

        let issued = issue_bound_standalone_credential(&bound_request(), 1_700_000_000)
            .expect("bound test credential");
        for (body, detached) in [
            (
                fixture(super::super::STANDALONE_COMPACT_CREDENTIAL_B64),
                fixture(super::super::STANDALONE_COMPACT_PROOF_B64),
            ),
            (
                issued.signed_bytes.to_vec(),
                issued.detached_proof.expect("detached proof").to_vec(),
            ),
        ] {
            let credential = parse_credential(&body).expect("credential");
            let old_proof = parse_proof(&detached).expect("proof");
            let proof = decode_detached_proof(&detached).expect("pinned proof codec");
            let method = VerificationMethodRef {
                controller_address: credential.issuer.did_contract_address,
                method_id: credential.issuer.method_id,
            };
            let issuer = ResolvedIssuer::new(method, old_proof.public_key);

            assert_eq!(proof.signer, method);
            assert_eq!(
                encode_detached_proof(&proof).expect("proof codec"),
                detached
            );
            assert_eq!(
                digital_passport_body_root(&body).expect("pinned body root"),
                credential_body_root(&credential)
            );
            assert!(verify_issuance_proof(&credential, &old_proof));
            assert_eq!(
                verify_digital_passport(&body, &detached, &issuer).outcome,
                NativeOutcome::Valid
            );

            let wrong_key = ResolvedIssuer::new(method, EmbeddedGroupAffine::generator());
            let mut other_method = method;
            other_method.method_id[0] ^= 1;
            let wrong_method = ResolvedIssuer::new(other_method, issuer.public_key);
            for (other_issuer, expected_reason) in [
                (wrong_key, "issuer_public_key_mismatch"),
                (wrong_method, "issuer_method_mismatch"),
            ] {
                let report = verify_digital_passport(&body, &detached, &other_issuer);
                assert_eq!(report.outcome, NativeOutcome::Invalid);
                assert!(
                    report
                        .stages
                        .iter()
                        .any(|stage| stage.reason == Some(expected_reason))
                );
            }
            assert_eq!(
                verify_digital_passport(&body, &detached[..detached.len() - 1], &issuer).outcome,
                NativeOutcome::Invalid
            );
        }
    }

    #[test]
    fn standalone_policy_anchors_issuer_time_and_trust_but_not_status() {
        let issued_at = 1_700_000_000;
        let issued = issue_bound_standalone_credential(&bound_request(), issued_at).expect("issue");
        let verifier = policy_verifier(ResolverMode::Valid, issued_at + 1);
        let inspection =
            poll(verifier.inspect(&issued.signed_bytes, issued.detached_proof.as_deref()))
                .expect("inspect");
        assert_eq!(
            inspection.verification.outcome(),
            VerificationOutcome::Valid
        );
        for name in [
            VerificationStageName::Issuer,
            VerificationStageName::Temporal,
            VerificationStageName::Trust,
        ] {
            assert_eq!(
                stage(&inspection, name).status(),
                VerificationStageStatus::Passed
            );
        }
        assert_eq!(
            stage(&inspection, VerificationStageName::Status).status(),
            VerificationStageStatus::NotChecked
        );
    }

    #[test]
    fn compact_addresses_use_the_configured_issuer_network() {
        use sha2::{Digest as _, Sha256};

        let issued_at = 1_700_000_000;
        let issued = issue_bound_standalone_credential(&bound_request(), issued_at).expect("issue");
        let proof_bytes = issued.detached_proof.as_deref().expect("proof bytes");
        let proof = parse_proof(proof_bytes).expect("proof");
        let key = point_bytes(proof.public_key).expect("public coordinates");
        let x = general_purpose::URL_SAFE_NO_PAD.encode(&key[..32]);
        let y = general_purpose::URL_SAFE_NO_PAD.encode(&key[32..]);
        let wire = serde_json::json!({"crv":"Jubjub","kty":"EC","x":x,"y":y});
        let digest = hex::encode(Sha256::digest(serde_json::to_vec(&wire).unwrap()));
        let issuer_did =
            did_from_contract_address(MidnightNetwork::Preview, proof.signer.did_contract_address);
        let method = format!(
            "{issuer_did}{}",
            method_fragment(&proof.signer.method_id).unwrap()
        );
        let anchor = DigitalPassportIssuerTrustAnchor::from_portal_jubjub(
            &issuer_did,
            &method,
            &x,
            &y,
            &digest,
        )
        .expect("Preview trust anchor");

        for (mode, expected_outcome) in [
            (ResolverMode::Valid, VerificationOutcome::Valid),
            (
                ResolverMode::WrongNetworkDocument,
                VerificationOutcome::Invalid,
            ),
        ] {
            let verifier = MidnightCompactCredentialVerifier::with_policy(
                Arc::new(PolicyResolver(mode)),
                Arc::new(FixedClock(issued_at + 1)),
                anchor.clone(),
            );
            let inspection =
                poll(verifier.inspect(&issued.signed_bytes, Some(proof_bytes))).expect("inspect");
            assert_eq!(inspection.verification.outcome(), expected_outcome);
            assert_eq!(inspection.metadata.issuer_did(), issuer_did);
            assert!(
                inspection
                    .metadata
                    .subject_did()
                    .unwrap()
                    .starts_with("did:midnight:preview:")
            );
        }
    }

    #[cfg(feature = "development-dynamic-preprod-issuers")]
    #[test]
    fn dynamic_preprod_policy_requires_live_assertion_key_equality() {
        let issued_at = 1_700_000_000;
        let issued = issue_bound_standalone_credential(&bound_request(), issued_at).expect("issue");
        let proof = issued.detached_proof.as_deref().expect("proof");

        for (mode, outcome, reason) in [
            (ResolverMode::LiveValid, VerificationOutcome::Valid, None),
            (
                ResolverMode::LiveWrongKey,
                VerificationOutcome::Invalid,
                Some("issuer_key_mismatch"),
            ),
            (
                ResolverMode::LiveNotAssertionAuthorized,
                VerificationOutcome::Invalid,
                Some("method_not_assertion_authorized"),
            ),
            (
                ResolverMode::Valid,
                VerificationOutcome::Invalid,
                Some("issuer_resolution_not_live"),
            ),
            (
                ResolverMode::LiveDeactivated,
                VerificationOutcome::Invalid,
                Some("issuer_deactivated"),
            ),
        ] {
            let verifier = MidnightCompactCredentialVerifier::with_dynamic_preprod_policy(
                Arc::new(PolicyResolver(mode)),
                Arc::new(FixedClock(issued_at + 1)),
            );
            let inspection = poll(verifier.inspect(&issued.signed_bytes, Some(proof)))
                .expect("bounded verification");
            assert_eq!(inspection.verification.outcome(), outcome);
            assert_eq!(
                inspection.metadata.issuer_did().split(':').nth(2),
                Some("preprod")
            );
            if let Some(reason) = reason {
                assert!(
                    inspection
                        .verification
                        .stages()
                        .iter()
                        .any(|stage| { stage.reason_code() == Some(reason) })
                );
            }
        }
    }

    #[test]
    fn compact_signed_body_must_match_the_selected_holder_address_and_method() {
        let request = bound_request();
        let issued = issue_bound_standalone_credential(&request, 1_700_000_000).expect("issue");
        assert_eq!(
            validate_compact_holder_binding(
                &issued.signed_bytes,
                &request.holder_binding_method_id
            ),
            Ok(())
        );
        for unexpected_method in [
            format!("{}#another-method", request.holder_did),
            format!(
                "did:midnight:undeployed:{}#holder-jubjub-1",
                "ff".repeat(32)
            ),
        ] {
            assert_eq!(
                validate_compact_holder_binding(&issued.signed_bytes, &unexpected_method),
                Err(CredentialVerificationError::InvalidCredential)
            );
        }
    }

    #[test]
    fn standalone_policy_rejects_missing_wrong_or_unavailable_issuer_evidence() {
        let issued_at = 1_700_000_000;
        let issued = issue_bound_standalone_credential(&bound_request(), issued_at).expect("issue");
        for (mode, outcome, reason) in [
            (
                ResolverMode::MissingMethod,
                VerificationOutcome::Invalid,
                "verification_method_missing",
            ),
            (
                ResolverMode::WrongKey,
                VerificationOutcome::Invalid,
                "issuer_key_mismatch",
            ),
            (
                ResolverMode::NotAssertionAuthorized,
                VerificationOutcome::Invalid,
                "method_not_assertion_authorized",
            ),
            (
                ResolverMode::Unavailable,
                VerificationOutcome::Error,
                "issuer_resolution_error",
            ),
        ] {
            let inspection = poll(
                policy_verifier(mode, issued_at + 1)
                    .inspect(&issued.signed_bytes, issued.detached_proof.as_deref()),
            )
            .expect("inspection result");
            assert_eq!(inspection.verification.outcome(), outcome);
            assert_eq!(
                stage(&inspection, VerificationStageName::Issuer).reason_code(),
                Some(reason)
            );
        }
    }

    #[test]
    fn standalone_policy_rejects_future_expired_and_invalid_proof_times() {
        let issued_at = 1_700_000_000;
        let issued = issue_bound_standalone_credential(&bound_request(), issued_at).expect("issue");
        let future = poll(
            policy_verifier(ResolverMode::Valid, issued_at - 1)
                .inspect(&issued.signed_bytes, issued.detached_proof.as_deref()),
        )
        .expect("future inspection");
        assert_eq!(
            stage(&future, VerificationStageName::Temporal).reason_code(),
            Some("issuance_in_future")
        );

        let credential = parse_credential(&issued.signed_bytes).expect("credential");
        let expired = poll(
            policy_verifier(ResolverMode::Valid, credential.expires_at)
                .inspect(&issued.signed_bytes, issued.detached_proof.as_deref()),
        )
        .expect("expired inspection");
        assert_eq!(
            stage(&expired, VerificationStageName::Temporal).reason_code(),
            Some("credential_expired")
        );

        let proof = signed_proof(&credential, credential.issued_at - 1);
        let proof_bytes = encode_proof(&proof).expect("encode proof");
        let invalid_time = poll(
            policy_verifier(ResolverMode::Valid, issued_at + 1)
                .inspect(&issued.signed_bytes, Some(&proof_bytes)),
        )
        .expect("proof-time inspection");
        assert_eq!(
            stage(&invalid_time, VerificationStageName::Temporal).reason_code(),
            Some("proof_before_issuance")
        );
    }

    #[test]
    fn standalone_policy_rejects_a_valid_but_untrusted_issuer() {
        let issued_at = 1_700_000_000;
        let issued = issue_bound_standalone_credential(&bound_request(), issued_at).expect("issue");
        let mut credential = parse_credential(&issued.signed_bytes).expect("credential");
        credential.issuer.did_contract_address = [0x22; 32];
        let credential_bytes = encode_credential(&credential).expect("encode credential");
        let proof_bytes = encode_proof(&signed_proof(&credential, issued_at)).expect("proof");
        let inspection = poll(
            policy_verifier(ResolverMode::Valid, issued_at + 1)
                .inspect(&credential_bytes, Some(&proof_bytes)),
        )
        .expect("inspect");
        assert_eq!(
            inspection.verification.outcome(),
            VerificationOutcome::Invalid
        );
        assert_eq!(
            stage(&inspection, VerificationStageName::Trust).reason_code(),
            Some("issuer_not_trusted")
        );
        assert_eq!(
            stage(&inspection, VerificationStageName::Status).status(),
            VerificationStageStatus::NotChecked
        );
    }

    #[test]
    fn reissues_the_exact_bundle_for_the_selected_holder_method() {
        let request = bound_request();
        let issued =
            issue_bound_standalone_credential(&request, 1_700_000_000).expect("bound issuance");
        let proof = issued.detached_proof.as_deref().expect("detached proof");
        let credential = parse_credential(&issued.signed_bytes).expect("credential");
        let parsed_proof = parse_proof(proof).expect("proof");

        assert_eq!(credential.holder.did_contract_address, [0xab; 32]);
        assert_eq!(
            bytes_chunk(&credential.holder.method_id),
            b"#holder-jubjub-1"
        );
        assert!(verify_issuance_proof(&credential, &parsed_proof));
        assert_ne!(
            issued.signed_bytes,
            super::super::standalone_compact_credential()
        );
        assert_eq!(
            issued.private_material,
            Some(super::super::standalone_private_material())
        );
        let inspected = super::inspect(&issued.signed_bytes, Some(proof)).expect("inspection");
        assert_eq!(inspected.verification.outcome(), VerificationOutcome::Valid);
        assert_eq!(
            inspected.metadata.subject_did(),
            Some(request.holder_did.as_str())
        );
    }

    #[test]
    fn rejects_noncanonical_holder_references_and_public_keys() {
        let mut request = bound_request();
        request.holder_binding_method_id = format!("{}#{}", request.holder_did, "x".repeat(32));
        assert_eq!(
            issue_bound_standalone_credential(&request, 1_700_000_000),
            Err(BoundCredentialError::InvalidHolderBinding)
        );

        let mut request = bound_request();
        request.public_key_x.push('=');
        assert_eq!(
            issue_bound_standalone_credential(&request, 1_700_000_000),
            Err(BoundCredentialError::InvalidHolderBinding)
        );

        let mut request = bound_request();
        request.holder_did = format!("did:midnight:undeployed:{}", "AB".repeat(32));
        request.holder_binding_method_id = format!("{}#holder-jubjub-1", request.holder_did);
        assert_eq!(
            issue_bound_standalone_credential(&request, 1_700_000_000),
            Err(BoundCredentialError::InvalidHolderBinding)
        );
    }

    #[test]
    fn rejects_body_proof_and_container_tampering() {
        let body = fixture(super::super::STANDALONE_COMPACT_CREDENTIAL_B64);
        let proof = fixture(super::super::STANDALONE_COMPACT_PROOF_B64);

        let mut tampered_body = body.clone();
        *tampered_body.last_mut().expect("body byte") ^= 1;
        let inspected = super::inspect(&tampered_body, Some(&proof)).expect("inspection");
        assert_eq!(
            inspected.verification.outcome(),
            VerificationOutcome::Invalid
        );

        let mut tampered_proof = proof.clone();
        *tampered_proof.last_mut().expect("proof byte") ^= 1;
        let inspected = super::inspect(&body, Some(&tampered_proof)).expect("inspection");
        assert_eq!(
            inspected.verification.outcome(),
            VerificationOutcome::Invalid
        );

        let mut trailing = body.clone();
        trailing.push(0);
        assert_eq!(
            super::inspect(&trailing, Some(&proof)),
            Err(CredentialVerificationError::InvalidCredential)
        );

        let inspected = super::inspect(&body, None).expect("inspection");
        assert_eq!(
            inspected.verification.outcome(),
            VerificationOutcome::Invalid
        );

        assert_eq!(
            point(&[], &[]),
            Err(CredentialVerificationError::InvalidCredential)
        );
    }
}
