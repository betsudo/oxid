// SPDX-License-Identifier: Apache-2.0

//! Signed-input admission and startup for public Portal mobile builds.

#[cfg(any(target_os = "ios", target_os = "android"))]
use std::time::{SystemTime, UNIX_EPOCH};

use oxid_adapter_deployment_profile::{
    AuthenticatedDeploymentProfile, DeploymentProfileVerifier, DeploymentTrustRoot,
};

#[cfg(any(target_os = "ios", target_os = "android"))]
use super::production_midnight_config;
use super::{
    ProductionDeploymentCompositionError as StartupError, authenticate_public_portal_manifest,
};
use crate::portal::PortalIdentityConfiguration;

const APP_AUDIENCE: &str = "io.medianox.oxid";

fn admit_public_inputs(
    reviewed_trust_root: &[u8],
    signed_profile: &[u8],
    portal_manifest: &[u8],
    now: u64,
    expected_network: &str,
) -> Result<(AuthenticatedDeploymentProfile, PortalIdentityConfiguration), StartupError> {
    let root = DeploymentTrustRoot::from_reviewed_json(reviewed_trust_root)
        .map_err(|_| StartupError::InvalidPublicPortalTrustPolicy)?;
    let verifier = DeploymentProfileVerifier::new(APP_AUDIENCE, [root], 1)
        .map_err(|_| StartupError::InvalidPublicPortalTrustPolicy)?;
    let profile = verifier
        .verify(signed_profile, now)
        .map_err(|_| StartupError::InvalidSignedPublicPortalProfile)?;
    if profile.midnight().network_id() != expected_network {
        return Err(StartupError::InvalidMidnightProfile);
    }
    let manifest = authenticate_public_portal_manifest(&profile, portal_manifest)?;
    let portal = PortalIdentityConfiguration::new(manifest, None, None)
        .map_err(|_| StartupError::InvalidSsiProfile)?;
    Ok((profile, portal))
}

#[cfg(any(target_os = "ios", target_os = "android"))]
pub struct PublicPortalConnection {
    access: oxid_adapter_midnight::PublicNetworkAccess,
    config: oxid_adapter_midnight::MidnightStandaloneConfig,
    genesis: [u8; 32],
    expires_at: u64,
    #[cfg(feature = "preprod-portal")]
    bundled_project_id: Option<&'static str>,
    refresh: std::sync::Mutex<()>,
}

#[cfg(any(target_os = "ios", target_os = "android"))]
impl PublicPortalConnection {
    /// Runs on a wallet worker. The report never includes credential inputs.
    pub fn check(&self) -> oxid_platform_ports::NetworkCompatibility {
        let Ok(_single_flight) = self.refresh.try_lock() else {
            return self.access.report();
        };
        if !now().is_ok_and(|seconds| seconds < self.expires_at) {
            return self.access.deployment_expired();
        }
        #[cfg(target_os = "android")]
        if !matches!(
            crate::initialize_android_tls(),
            crate::AndroidTlsInitialization::Ready
        ) {
            return self.access.report();
        }
        #[cfg(feature = "preprod-portal")]
        let credential = if self.config.indexer().network_id().as_str() == "preprod" {
            let secret = match self.bundled_project_id {
                Some(project_id) => Some(project_id.to_owned()),
                None => oxid_adapter_mobile_native::read_preprod_project_id()
                    .ok()
                    .flatten()
                    .map(|mut secret| std::mem::take(&mut *secret)),
            };
            secret.and_then(|secret| {
                oxid_adapter_midnight::MidnightPreprodCredential::new(secret).ok()
            })
        } else {
            None
        };
        #[cfg(not(feature = "preprod-portal"))]
        let credential = None;
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return self.access.report();
        };
        runtime.block_on(self.access.check(&self.config, &self.genesis, credential))
    }
}

#[cfg(any(target_os = "ios", target_os = "android"))]
fn now() -> Result<u64, StartupError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|time| time.as_secs())
        .map_err(|_| StartupError::InvalidSignedPublicPortalProfile)
}

#[cfg(any(target_os = "ios", target_os = "android"))]
pub fn compose_embedded_public_portal(
    reviewed_trust_root: &[u8],
    signed_profile: &[u8],
    portal_manifest: &[u8],
    network: &str,
    bundled_project_id: Option<&'static str>,
) -> Result<(crate::services::ApplicationServices, PublicPortalConnection), StartupError> {
    #[cfg(not(feature = "preprod-portal"))]
    let _ = bundled_project_id;
    let (profile, portal) = admit_public_inputs(
        reviewed_trust_root,
        signed_profile,
        portal_manifest,
        now()?,
        network,
    )?;
    let access = oxid_adapter_midnight::PublicNetworkAccess::default();
    let config = production_midnight_config(&profile)?
        .with_public_access(access.clone())
        .map_err(|_| StartupError::InvalidMidnightProfile)?;
    let (application, config) =
        super::public_portal::compose_signed_public_portal(&profile, config, portal)?;
    let connection = PublicPortalConnection {
        access,
        config,
        genesis: *profile.midnight().genesis_hash(),
        expires_at: profile.valid_until_seconds(),
        #[cfg(feature = "preprod-portal")]
        bundled_project_id,
        refresh: std::sync::Mutex::new(()),
    };
    Ok((application, connection))
}

#[cfg(all(
    feature = "preprod-portal",
    any(target_os = "ios", target_os = "android")
))]
pub fn begin_preprod_project_id_setup() -> Result<(), StartupError> {
    oxid_adapter_mobile_native::begin_preprod_project_id_setup()
        .map_err(|_| StartupError::PreprodCredentialUnavailable)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRUST: &[u8] = include_bytes!("../../tests/fixtures/preview-portal/trust-root.json");
    const PROFILE: &[u8] = include_bytes!("../../tests/fixtures/preview-portal/profile.json");
    const WRONG_NETWORK: &[u8] =
        include_bytes!("../../tests/fixtures/preview-portal/wrong-network.json");
    const MANIFEST: &[u8] = include_bytes!("../../tests/fixtures/preview-portal/portal.json");
    const NOW: u64 = 1_800_000_000;

    #[test]
    fn preview_startup_admits_reviewed_deployment_before_live_authentication() {
        let (profile, portal) = admit_public_inputs(TRUST, PROFILE, MANIFEST, NOW, "preview")
            .expect("valid signed inputs");
        assert_eq!(profile.midnight().network_id(), "preview");
        assert!(portal.client_factory.deployment().is_public_network());
        assert!(portal.test_ingress.is_none());
        assert!(portal.did_publisher.is_none());
    }

    #[test]
    fn preprod_startup_binds_the_preprod_manifest_and_rejects_preview() {
        let trust = include_bytes!("../../tests/fixtures/preprod-portal/trust-root.json");
        let profile = include_bytes!("../../tests/fixtures/preprod-portal/profile.json");
        let manifest = include_bytes!("../../tests/fixtures/preprod-portal/portal.json");
        let (profile, portal) = admit_public_inputs(trust, profile, manifest, NOW, "preprod")
            .expect("reviewed PreProd fixture");
        assert_eq!(profile.midnight().network_id(), "preprod");
        assert!(portal.client_factory.deployment().is_public_network());
        assert!(portal.test_ingress.is_none());
        assert_eq!(
            admit_public_inputs(TRUST, PROFILE, MANIFEST, NOW, "preprod").err(),
            Some(StartupError::InvalidMidnightProfile),
        );
    }

    #[test]
    fn keychain_fixture_is_admitted_but_refuses_to_send_the_project_id() {
        let trust = include_bytes!("../../tests/fixtures/preprod-portal/trust-root.json");
        let profile = include_bytes!("../../tests/fixtures/preprod-portal/keychain-profile.json");
        let manifest = include_bytes!("../../tests/fixtures/preprod-portal/portal.json");
        let (profile, _) = admit_public_inputs(trust, profile, manifest, NOW, "preprod")
            .expect("the keychain fixture must get past signed input admission");
        let credential = oxid_adapter_midnight::MidnightPreprodCredential::new(format!(
            "nightpreprod{}",
            "Z".repeat(32)
        ))
        .expect("synthetic fixture project ID");
        assert_eq!(
            futures::executor::block_on(super::super::authenticate_preprod_deployment(
                profile, credential,
            ))
            .err(),
            Some(StartupError::InvalidMidnightProfile),
        );
    }

    #[test]
    fn preview_startup_rejects_wrong_network_expiry_and_changed_inputs() {
        let check = |trust: &[u8], profile: &[u8], manifest: &[u8], now| {
            admit_public_inputs(trust, profile, manifest, now, "preview").err()
        };
        assert_eq!(
            check(TRUST, WRONG_NETWORK, MANIFEST, NOW),
            Some(StartupError::InvalidMidnightProfile)
        );
        assert_eq!(
            check(TRUST, PROFILE, MANIFEST, 1_900_000_000),
            Some(StartupError::InvalidSignedPublicPortalProfile)
        );
        let trust = std::str::from_utf8(TRUST).unwrap();
        let rolled_back = trust.replace(
            "\"minimumProfileSequence\": 3",
            "\"minimumProfileSequence\": 4",
        );
        assert_ne!(
            rolled_back, trust,
            "the negative case must change the trust root"
        );
        assert_eq!(
            check(rolled_back.as_bytes(), PROFILE, MANIFEST, NOW),
            Some(StartupError::InvalidSignedPublicPortalProfile)
        );
        assert_eq!(
            check(b"{}", PROFILE, MANIFEST, NOW),
            Some(StartupError::InvalidPublicPortalTrustPolicy)
        );
        assert_eq!(
            check(TRUST, PROFILE, b"{}", NOW),
            Some(StartupError::InvalidSsiProfile)
        );
    }
}
