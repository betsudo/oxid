// SPDX-License-Identifier: Apache-2.0

use std::sync::Arc;

#[cfg(all(
    feature = "standalone-readiness",
    feature = "standalone-development",
    not(target_arch = "wasm32")
))]
use oxid_adapter_deployment_profile::StandaloneDeploymentReadiness;
#[cfg(all(
    feature = "standalone-readiness",
    feature = "standalone-development",
    not(target_arch = "wasm32")
))]
use oxid_capabilities_application::{DeploymentProfileService, StandaloneDeploymentProfile};

#[cfg(all(
    not(target_arch = "wasm32"),
    any(
        not(any(target_os = "ios", target_os = "android")),
        feature = "mobile-portal"
    )
))]
use super::did_deployment::{native_did_proving_material, with_native_did_deployment};

#[cfg(all(
    not(target_arch = "wasm32"),
    any(
        all(not(target_os = "ios"), not(target_os = "android")),
        all(
            feature = "mobile-portal",
            any(target_os = "ios", target_os = "android")
        )
    )
))]
use super::portal::PortalIdentityConfiguration;
#[cfg(all(
    not(target_arch = "wasm32"),
    any(
        not(any(target_os = "ios", target_os = "android")),
        test,
        feature = "standalone-development",
        feature = "mobile-portal"
    )
))]
use oxid_adapter_midnight::MidnightStandaloneConfig;
#[cfg(not(target_arch = "wasm32"))]
use oxid_adapter_midnight::MidnightSubmissionJournalConfig;
#[cfg(all(
    not(target_arch = "wasm32"),
    any(
        all(not(target_os = "ios"), not(target_os = "android")),
        all(
            feature = "mobile-portal",
            any(target_os = "ios", target_os = "android")
        )
    )
))]
use oxid_adapter_midnight::{
    MidnightAccountCheckpointConfig, MidnightDustCheckpointConfig,
    MidnightShieldedCheckpointConfig,
    protected_standalone_midnight_wallet_with_checkpoint_options_and_proving_material,
};
#[cfg(all(
    not(target_arch = "wasm32"),
    any(
        not(any(target_os = "ios", target_os = "android")),
        test,
        feature = "standalone-development",
        feature = "mobile-portal"
    )
))]
use oxid_adapter_midnight::{MidnightIndexerConfigError, MidnightStandaloneConfigError};
#[cfg(any(target_os = "ios", target_os = "android"))]
use oxid_adapter_midnight::{
    protected_simulated_midnight_wallet,
    protected_simulated_midnight_wallet_with_submission_journal,
};

#[cfg(all(
    not(target_arch = "wasm32"),
    any(
        not(any(target_os = "ios", target_os = "android")),
        test,
        feature = "standalone-development",
        feature = "mobile-portal"
    )
))]
use super::environment::HeadlessCompositionError;
use super::identity::CredentialPresentationComposition;
#[cfg(all(
    not(target_arch = "wasm32"),
    any(
        not(any(target_os = "ios", target_os = "android")),
        feature = "mobile-portal"
    )
))]
use super::identity::HeadlessCredentialProfile;
#[cfg(any(target_os = "ios", target_os = "android"))]
use super::passport_vault::with_simulated_passport_vault_calls;
#[cfg(all(
    not(target_arch = "wasm32"),
    any(
        not(any(target_os = "ios", target_os = "android")),
        feature = "mobile-portal"
    )
))]
use super::passport_vault::{
    node_anchored_passport_vault_state_source, with_passport_vault_state_source,
};
#[cfg(all(
    not(target_arch = "wasm32"),
    any(
        not(any(target_os = "ios", target_os = "android")),
        test,
        feature = "standalone-development"
    )
))]
use super::profile_headless::compose_headless_standalone;
#[cfg(all(not(target_arch = "wasm32"), feature = "standalone-development"))]
use super::profile_headless::compose_public_genesis_standalone;
#[cfg(all(
    not(target_arch = "wasm32"),
    any(
        all(not(target_os = "ios"), not(target_os = "android")),
        all(
            feature = "mobile-portal",
            any(target_os = "ios", target_os = "android")
        )
    )
))]
use super::profile_headless::development_security_and_profiles;
use super::services::ApplicationServices;
#[cfg(all(
    not(target_arch = "wasm32"),
    feature = "standalone-development",
    feature = "mobile-portal",
    any(target_os = "ios", target_os = "android")
))]
use super::standalone_genesis::{public_profile_protection, public_standalone_network};
#[cfg(all(
    not(target_arch = "wasm32"),
    any(
        not(any(target_os = "ios", target_os = "android")),
        feature = "mobile-portal"
    )
))]
use super::wiring::{
    compose_with_adapters_and_credential_profile_and_did_approvals,
    with_wallet_onboarding as with_portal_wallet_onboarding,
};
#[cfg(any(target_os = "ios", target_os = "android"))]
use super::wiring::{compose_with_adapters_and_presentation, with_native_wallet_onboarding};
#[cfg(any(target_os = "ios", target_os = "android"))]
use oxid_adapter_platform_system::OsRandom;
use oxid_adapter_platform_system::SystemClock;

#[cfg(all(
    feature = "standalone-readiness",
    feature = "standalone-development",
    feature = "mobile-portal",
    any(target_os = "ios", target_os = "android")
))]
const MOBILE_PORTAL_READINESS_URL: &str = "http://127.0.0.1:18090";
#[cfg(all(
    not(target_arch = "wasm32"),
    any(
        not(any(target_os = "ios", target_os = "android")),
        feature = "mobile-portal"
    )
))]
use oxid_adapter_storage_dev::DevelopmentWalletSecurity;
use oxid_adapter_storage_json::JsonWalletProfileRepository;
#[cfg(any(target_os = "ios", target_os = "android"))]
use oxid_adapter_storage_mobile::MobileWalletSecurity;
#[cfg(all(
    feature = "mobile-compact-artifacts",
    any(target_os = "ios", target_os = "android")
))]
use oxid_adapter_vc_midnight::CompactPresentationRuntimeError;
#[cfg(all(
    not(target_arch = "wasm32"),
    any(
        not(any(target_os = "ios", target_os = "android")),
        feature = "mobile-portal"
    )
))]
use oxid_wallet_application::WalletProtectionPort;

/// Payload-free Android TLS startup state exposed to the app composition
/// boundary without leaking JNI or native-adapter types.
#[cfg(all(feature = "android-platform-tls", target_os = "android"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AndroidTlsInitialization {
    Ready,
    Retry,
    Failed,
}

/// Initializes every Android certificate verifier selected by the composed
/// transport graph before the incoming UI is allowed to mount network effects.
#[cfg(all(feature = "android-platform-tls", target_os = "android"))]
#[must_use]
pub fn initialize_android_tls() -> AndroidTlsInitialization {
    match oxid_adapter_mobile_native::initialize_android_tls() {
        Ok(()) => AndroidTlsInitialization::Ready,
        Err(oxid_adapter_mobile_native::NativeBridgeError::Unavailable) => {
            AndroidTlsInitialization::Retry
        }
        Err(oxid_adapter_mobile_native::NativeBridgeError::Failed) => {
            AndroidTlsInitialization::Failed
        }
    }
}

/// Verifies that the Android Portal conformance composition is executing under
/// the repository's QEMU-only runtime boundary. iOS simulator authority is
/// already encoded by its distinct Rust target; non-mobile builds never reach
/// this feature because of the compile-time guard above.
#[cfg(all(feature = "mobile-portal", target_os = "android"))]
pub fn verify_android_portal_virtual_device_profile() -> Result<(), &'static str> {
    oxid_adapter_mobile_native::verify_android_qemu_profile()
        .map_err(|_| "standalone-portal requires Android QEMU at runtime")
}

#[cfg(test)]
#[path = "profile_mobile/tests.rs"]
mod tests;

/// Wires the complete standalone simulation through production mobile custody.
///
/// This opt-in harness exists so iOS/Android can exercise every wallet and SSI
/// flow against the same device-bound security adapter selected by normal
/// mobile composition. It never enables development custody and does not turn
/// simulated Midnight settlement into a production claim.
#[cfg(any(target_os = "ios", target_os = "android"))]
#[must_use]
pub fn compose_mobile_native_standalone() -> ApplicationServices {
    compose_mobile_native_standalone_with_presentation(
        CredentialPresentationComposition::Standalone,
    )
}

/// Wires the explicit standalone native-custody mobile harness to the
/// authenticated embedded Compact runtime through the foreground-only worker.
/// Normal production and ordinary standalone mobile composition do not call
/// this constructor.
#[cfg(all(
    feature = "mobile-compact-artifacts",
    any(target_os = "ios", target_os = "android")
))]
pub fn compose_mobile_native_standalone_with_compact_presentation()
-> Result<ApplicationServices, CompactPresentationRuntimeError> {
    let runtime =
        Arc::new(oxid_adapter_vc_midnight::load_embedded_mobile_compact_presentation_runtime()?);
    Ok(compose_mobile_native_standalone_with_presentation(
        CredentialPresentationComposition::StandaloneMobileZk(runtime),
    ))
}

#[cfg(any(target_os = "ios", target_os = "android"))]
fn compose_mobile_native_standalone_with_presentation(
    credential_presentation: CredentialPresentationComposition,
) -> ApplicationServices {
    let clock = Arc::new(SystemClock);
    let random = Arc::new(OsRandom);
    let security = Arc::new(MobileWalletSecurity::native(
        Arc::clone(&clock),
        Arc::clone(&random),
    ));
    let profiles = Arc::new(JsonWalletProfileRepository::at_default_location());
    let midnight = profiles
        .configured_path()
        .and_then(|path| path.parent())
        .map(|directory| directory.join("private/midnight-submissions.json"))
        .and_then(|path| MidnightSubmissionJournalConfig::new(path).ok())
        .map_or_else(
            || protected_simulated_midnight_wallet(Arc::clone(&clock), Arc::clone(&security)),
            |journal| {
                protected_simulated_midnight_wallet_with_submission_journal(
                    journal,
                    Arc::clone(&clock),
                    Arc::clone(&security),
                )
            },
        )
        .with_profile_association_repository(profiles.clone());
    let midnight = Arc::new(midnight);
    let services = compose_with_adapters_and_presentation(
        Arc::clone(&profiles),
        Arc::clone(&security),
        Arc::clone(&midnight),
        credential_presentation,
    );
    with_simulated_passport_vault_calls(with_native_wallet_onboarding(
        services,
        profiles,
        security,
        midnight,
        "undeployed".to_owned(),
    ))
}

/// Runs the explicit Android smoke probe for JNI exception recovery.
#[cfg(all(target_os = "android", feature = "android-jni-exception-recovery-test"))]
pub fn verify_android_jni_exception_recovery()
-> Result<(), oxid_adapter_mobile_native::NativeBridgeError> {
    oxid_adapter_mobile_native::verify_android_jni_exception_recovery()
}

/// Authenticates the immutable Compact presentation package selected by an
/// explicit mobile conformance build without changing composition by itself.
///
/// Callers that need proof execution must select
/// [`compose_mobile_native_standalone_with_compact_presentation`].
#[cfg(all(
    feature = "mobile-compact-artifacts",
    any(target_os = "ios", target_os = "android")
))]
pub fn authenticate_embedded_mobile_compact_presentation_artifacts()
-> Result<[u8; 32], CompactPresentationRuntimeError> {
    oxid_adapter_vc_midnight::load_embedded_mobile_compact_presentation_runtime()
        .map(|runtime| runtime.identity())
}

/// Wires the mobile development harness to an explicitly build-selected
/// standalone stack without making routes part of the network catalog.
///
/// The app crate exposes this constructor only behind its opt-in local or
/// tailnet live-stack route profile. Normal and native-custody mobile
/// composition never call it.
#[cfg(all(
    not(target_arch = "wasm32"),
    any(
        not(any(target_os = "ios", target_os = "android")),
        test,
        feature = "standalone-development"
    )
))]
pub fn compose_mobile_development_standalone_from_routes(
    indexer_websocket_url: &str,
    indexer_http_url: &str,
    node_websocket_url: &str,
    proof_server_url: &str,
) -> Result<ApplicationServices, HeadlessCompositionError> {
    let config = mobile_standalone_config_from_routes(
        indexer_websocket_url,
        indexer_http_url,
        node_websocket_url,
        proof_server_url,
    )?;
    Ok(compose_headless_standalone(config))
}

/// Wires the explicitly named public-genesis development profile to standalone routes.
#[cfg(all(not(target_arch = "wasm32"), feature = "standalone-development"))]
pub fn compose_mobile_public_genesis_standalone_from_routes(
    indexer_websocket_url: &str,
    indexer_http_url: &str,
    node_websocket_url: &str,
    proof_server_url: &str,
) -> Result<ApplicationServices, HeadlessCompositionError> {
    let config = mobile_standalone_config_from_routes(
        indexer_websocket_url,
        indexer_http_url,
        node_websocket_url,
        proof_server_url,
    )?;
    let (config, proof_service) = app_standalone_proving(config)?;
    let mut services = compose_public_genesis_standalone(config)
        .ok_or(HeadlessCompositionError::PublicStandaloneGenesisRequiresUndeployed)?;
    services.proof_service_settings = Some(proof_service);
    Ok(services)
}

#[cfg(all(
    not(target_arch = "wasm32"),
    any(feature = "standalone-development", feature = "desktop-portal-test")
))]
pub(super) fn app_standalone_proving(
    config: MidnightStandaloneConfig,
) -> Result<
    (
        MidnightStandaloneConfig,
        Arc<oxid_adapter_midnight::MidnightProofService>,
    ),
    HeadlessCompositionError,
> {
    let profiles = JsonWalletProfileRepository::at_default_location();
    let private = profiles
        .configured_path()
        .and_then(std::path::Path::parent)
        .ok_or(
            HeadlessCompositionError::InvalidMidnightLocalProvingConfiguration(
                oxid_adapter_midnight::MidnightLocalProvingConfigError::InvalidCacheDirectory,
            ),
        )?
        .join("private");
    app_standalone_proving_at(config, &private)
}

#[cfg(all(
    not(target_arch = "wasm32"),
    any(feature = "standalone-development", feature = "desktop-portal-test")
))]
pub(super) fn app_standalone_proving_at(
    config: MidnightStandaloneConfig,
    private: &std::path::Path,
) -> Result<
    (
        MidnightStandaloneConfig,
        Arc<oxid_adapter_midnight::MidnightProofService>,
    ),
    HeadlessCompositionError,
> {
    use oxid_adapter_midnight::{
        MidnightLocalProvingConfig, MidnightProofService, MidnightProvingMode,
    };

    let (cache, reviewed_endpoint) = match config.proving() {
        MidnightProvingMode::Local(cache) => (cache, None),
        MidnightProvingMode::Remote { proof_server_url } => (
            MidnightLocalProvingConfig::new(private.join("proof-cache"))
                .map_err(HeadlessCompositionError::InvalidMidnightLocalProvingConfiguration)?,
            cfg!(debug_assertions).then_some(proof_server_url),
        ),
    };
    let preference = format!(
        "{}-proof-service.preference",
        config.indexer().network_id().as_str()
    );
    let service = Arc::new(MidnightProofService::new(
        cache,
        private.join(preference),
        reviewed_endpoint.as_deref(),
    ));
    Ok((config.with_proof_service(service.clone()), service))
}

/// Wires public standalone genesis to immutable loopback routes and exposes a
/// sanitized local-profile readiness capability.
#[cfg(all(
    not(target_arch = "wasm32"),
    feature = "standalone-development",
    feature = "standalone-readiness"
))]
pub fn compose_mobile_public_genesis_local_standalone_from_routes(
    indexer_websocket_url: &str,
    indexer_http_url: &str,
    node_websocket_url: &str,
    proof_server_url: &str,
) -> Result<ApplicationServices, HeadlessCompositionError> {
    let services = compose_mobile_public_genesis_standalone_from_routes(
        indexer_websocket_url,
        indexer_http_url,
        node_websocket_url,
        proof_server_url,
    )?;
    with_standalone_deployment_profile(
        services,
        StandaloneDeploymentProfile::Local,
        indexer_websocket_url,
        indexer_http_url,
        node_websocket_url,
        proof_server_url,
        None,
    )
}

/// Wires public standalone genesis to immutable MagicDNS/TLS routes and
/// exposes a sanitized Tailnet-profile readiness capability.
#[cfg(all(
    not(target_arch = "wasm32"),
    feature = "standalone-development",
    feature = "standalone-readiness"
))]
pub fn compose_mobile_public_genesis_tailnet_standalone_from_routes(
    indexer_websocket_url: &str,
    indexer_http_url: &str,
    node_websocket_url: &str,
    proof_server_url: &str,
) -> Result<ApplicationServices, HeadlessCompositionError> {
    let services = compose_mobile_public_genesis_standalone_from_routes(
        indexer_websocket_url,
        indexer_http_url,
        node_websocket_url,
        proof_server_url,
    )?;
    with_standalone_deployment_profile(
        services,
        StandaloneDeploymentProfile::Tailnet,
        indexer_websocket_url,
        indexer_http_url,
        node_websocket_url,
        proof_server_url,
        None,
    )
}

/// Wires the exact manifest-authenticated Portal identity profile into the
/// explicit standalone-local mobile development composition.
///
/// Routes and deployment authority are build inputs owned by `oxid-app`'s
/// `standalone-portal` profile. No runtime environment, production, tailnet,
/// native-custody, or WebAssembly composition calls this constructor.
#[cfg(all(
    feature = "mobile-portal",
    any(target_os = "ios", target_os = "android"),
    not(target_arch = "wasm32")
))]
pub fn compose_mobile_development_portal_standalone_from_routes(
    indexer_websocket_url: &str,
    indexer_http_url: &str,
    node_websocket_url: &str,
    proof_server_url: &str,
    deployment_manifest: &[u8],
    deployment_manifest_sha256: &str,
) -> Result<ApplicationServices, HeadlessCompositionError> {
    let config = mobile_standalone_config_from_routes(
        indexer_websocket_url,
        indexer_http_url,
        node_websocket_url,
        proof_server_url,
    )?;
    let portal =
        PortalIdentityConfiguration::from_bytes(deployment_manifest, deployment_manifest_sha256)
            .map_err(|_| HeadlessCompositionError::InvalidPortalConfiguration)?;
    Ok(compose_development_portal_from_config(
        config,
        portal,
        CredentialPresentationComposition::Standalone,
    ))
}

/// Wires Portal issuance into the authenticated physical Android tailnet profile.
#[cfg(all(
    feature = "mobile-portal-tailnet",
    target_os = "android",
    not(target_arch = "wasm32")
))]
pub fn compose_mobile_development_portal_tailnet_from_routes(
    indexer_websocket_url: &str,
    indexer_http_url: &str,
    node_websocket_url: &str,
    proof_server_url: &str,
    deployment_manifest: &[u8],
    deployment_manifest_sha256: &str,
    public_origin: &str,
) -> Result<ApplicationServices, HeadlessCompositionError> {
    let config = mobile_standalone_config_from_routes(
        indexer_websocket_url,
        indexer_http_url,
        node_websocket_url,
        proof_server_url,
    )?;
    let portal = PortalIdentityConfiguration::from_tailnet_bytes(
        deployment_manifest,
        deployment_manifest_sha256,
        public_origin,
    )
    .map_err(|_| HeadlessCompositionError::InvalidPortalConfiguration)?;
    Ok(compose_development_portal_from_config(
        config,
        portal,
        CredentialPresentationComposition::Standalone,
    ))
}

/// Wires the explicitly named public-genesis profile to local Portal issuance.
#[cfg(all(
    feature = "mobile-portal",
    feature = "standalone-development",
    any(target_os = "ios", target_os = "android"),
    not(target_arch = "wasm32")
))]
pub fn compose_mobile_public_genesis_portal_standalone_from_routes(
    indexer_websocket_url: &str,
    indexer_http_url: &str,
    node_websocket_url: &str,
    proof_server_url: &str,
    deployment_manifest: &[u8],
    deployment_manifest_sha256: &str,
) -> Result<ApplicationServices, HeadlessCompositionError> {
    let config = mobile_standalone_config_from_routes(
        indexer_websocket_url,
        indexer_http_url,
        node_websocket_url,
        proof_server_url,
    )?;
    let portal =
        PortalIdentityConfiguration::from_bytes(deployment_manifest, deployment_manifest_sha256)
            .map_err(|_| HeadlessCompositionError::InvalidPortalConfiguration)?;
    let (config, proof_service) = app_standalone_proving(config)?;
    let mut services = compose_mobile_public_genesis_portal_from_config(
        config,
        portal,
        CredentialPresentationComposition::Standalone,
    )?;
    services.proof_service_settings = Some(proof_service);
    #[cfg(feature = "standalone-readiness")]
    return with_standalone_deployment_profile(
        services,
        StandaloneDeploymentProfile::Local,
        indexer_websocket_url,
        indexer_http_url,
        node_websocket_url,
        proof_server_url,
        Some(MOBILE_PORTAL_READINESS_URL),
    );
    #[cfg(not(feature = "standalone-readiness"))]
    Ok(services)
}

/// Wires the explicitly named public-genesis profile to Tailnet Portal issuance.
#[cfg(all(
    feature = "mobile-portal-tailnet",
    feature = "standalone-development",
    target_os = "android",
    not(target_arch = "wasm32")
))]
pub fn compose_mobile_public_genesis_portal_tailnet_from_routes(
    indexer_websocket_url: &str,
    indexer_http_url: &str,
    node_websocket_url: &str,
    proof_server_url: &str,
    deployment_manifest: &[u8],
    deployment_manifest_sha256: &str,
    public_origin: &str,
) -> Result<ApplicationServices, HeadlessCompositionError> {
    let config = mobile_standalone_config_from_routes(
        indexer_websocket_url,
        indexer_http_url,
        node_websocket_url,
        proof_server_url,
    )?;
    let portal = PortalIdentityConfiguration::from_tailnet_bytes(
        deployment_manifest,
        deployment_manifest_sha256,
        public_origin,
    )
    .map_err(|_| HeadlessCompositionError::InvalidPortalConfiguration)?;
    let (config, proof_service) = app_standalone_proving(config)?;
    let mut services = compose_mobile_public_genesis_portal_from_config(
        config,
        portal,
        CredentialPresentationComposition::Standalone,
    )?;
    services.proof_service_settings = Some(proof_service);
    #[cfg(feature = "standalone-readiness")]
    return with_standalone_deployment_profile(
        services,
        StandaloneDeploymentProfile::Tailnet,
        indexer_websocket_url,
        indexer_http_url,
        node_websocket_url,
        proof_server_url,
        Some(public_origin),
    );
    #[cfg(not(feature = "standalone-readiness"))]
    Ok(services)
}

#[cfg(all(
    not(target_arch = "wasm32"),
    feature = "standalone-development",
    feature = "standalone-readiness"
))]
fn with_standalone_deployment_profile(
    services: ApplicationServices,
    profile: StandaloneDeploymentProfile,
    indexer_websocket_url: &str,
    indexer_http_url: &str,
    node_websocket_url: &str,
    proof_server_url: &str,
    ssi_url: Option<&str>,
) -> Result<ApplicationServices, HeadlessCompositionError> {
    let readiness = StandaloneDeploymentReadiness::new(
        profile,
        indexer_websocket_url,
        indexer_http_url,
        node_websocket_url,
        proof_server_url,
        ssi_url,
    )
    .map_err(|_| HeadlessCompositionError::InvalidStandaloneDeploymentProfile)?;
    let readiness = if let Some(settings) = services.proof_service_settings() {
        readiness.with_external_prover_selection(move || {
            settings.preference().mode == oxid_platform_ports::ProofServiceMode::External
        })
    } else {
        readiness
    };
    Ok(
        services.with_deployment_profile(Arc::new(DeploymentProfileService::new(
            profile,
            Arc::new(readiness),
        ))),
    )
}

#[cfg(all(
    not(target_arch = "wasm32"),
    any(
        all(not(target_os = "ios"), not(target_os = "android")),
        all(
            feature = "mobile-portal",
            any(target_os = "ios", target_os = "android")
        )
    )
))]
pub(super) fn compose_development_portal_from_config(
    config: MidnightStandaloneConfig,
    portal: PortalIdentityConfiguration,
    credential_presentation: CredentialPresentationComposition,
) -> ApplicationServices {
    let clock = Arc::new(SystemClock);
    let (security, profiles) = development_security_and_profiles(&clock);
    compose_development_portal_with_security(
        config,
        portal,
        credential_presentation,
        DevelopmentPortalStorage {
            clock,
            security,
            profiles,
        },
        |security| security,
        None,
    )
}

#[cfg(all(
    feature = "development-did-approval",
    not(target_arch = "wasm32"),
    not(any(target_os = "ios", target_os = "android"))
))]
pub(super) fn compose_development_portal_from_config_with_did_approvals(
    config: MidnightStandaloneConfig,
    portal: PortalIdentityConfiguration,
    credential_presentation: CredentialPresentationComposition,
    did_approvals: Arc<oxid_identity_application::DidApprovalService>,
) -> ApplicationServices {
    let clock = Arc::new(SystemClock);
    let (security, profiles) = development_security_and_profiles(&clock);
    compose_development_portal_with_security(
        config,
        portal,
        credential_presentation,
        DevelopmentPortalStorage {
            clock,
            security,
            profiles,
        },
        |security| security,
        Some(did_approvals),
    )
}

#[cfg(all(
    not(target_arch = "wasm32"),
    feature = "standalone-development",
    feature = "mobile-portal",
    any(target_os = "ios", target_os = "android")
))]
fn compose_mobile_public_genesis_portal_from_config(
    config: MidnightStandaloneConfig,
    portal: PortalIdentityConfiguration,
    credential_presentation: CredentialPresentationComposition,
) -> Result<ApplicationServices, HeadlessCompositionError> {
    let clock = Arc::new(SystemClock);
    let (security, profiles) = development_security_and_profiles(&clock);
    let network_id = config.indexer().network_id().as_str().to_owned();
    let public_network = public_standalone_network(&network_id)
        .ok_or(HeadlessCompositionError::PublicStandaloneGenesisRequiresUndeployed)?;
    let protection_profiles = Arc::clone(&profiles);
    // The local Portal artifact is an explicitly authenticated simulator/QEMU
    // fixture. Its accepted OID4VCI path therefore uses the same bounded
    // development DID approval service as the named headless fixture. Normal,
    // production, and physical Tailnet compositions do not enable this feature
    // and continue to fail accepted signing effects closed.
    #[cfg(feature = "development-did-approval")]
    let did_approvals = Some(super::profile_headless::development_did_approval_service());
    #[cfg(not(feature = "development-did-approval"))]
    let did_approvals = None;
    Ok(compose_development_portal_with_security(
        config,
        portal,
        credential_presentation,
        DevelopmentPortalStorage {
            clock,
            security,
            profiles,
        },
        move |security| {
            Arc::new(public_profile_protection(
                public_network,
                protection_profiles,
                security,
            )) as Arc<dyn WalletProtectionPort>
        },
        did_approvals,
    ))
}

#[cfg(all(
    not(target_arch = "wasm32"),
    any(
        all(not(target_os = "ios"), not(target_os = "android")),
        all(
            feature = "mobile-portal",
            any(target_os = "ios", target_os = "android")
        )
    )
))]
fn compose_development_portal_with_security<N, F>(
    config: MidnightStandaloneConfig,
    portal: PortalIdentityConfiguration,
    credential_presentation: CredentialPresentationComposition,
    storage: DevelopmentPortalStorage<N>,
    protection_for_security: F,
    did_approvals: Option<Arc<oxid_identity_application::DidApprovalService>>,
) -> ApplicationServices
where
    N: oxid_platform_ports::RandomPort + 'static,
    F: FnOnce(Arc<DevelopmentWalletSecurity<SystemClock, N>>) -> Arc<dyn WalletProtectionPort>,
{
    let DevelopmentPortalStorage {
        clock,
        security,
        profiles,
    } = storage;
    let network_id = config.indexer().network_id().as_str().to_owned();
    let passport_vault_state_source = if portal.client_factory.deployment().is_ledger9_tailnet() {
        None
    } else {
        node_anchored_passport_vault_state_source(&config)
    };
    let did_config = config.clone();
    let private_store = profiles
        .configured_path()
        .and_then(|profile_path| profile_path.parent())
        .map(|directory| directory.join("private"));
    let account_checkpoints = private_store.as_ref().and_then(|directory| {
        MidnightAccountCheckpointConfig::new(directory.join("midnight-account-checkpoints.json"))
            .ok()
    });
    let dust_checkpoints = private_store.as_ref().and_then(|directory| {
        MidnightDustCheckpointConfig::new(directory.join("midnight-dust-checkpoints.bin")).ok()
    });
    let shielded_checkpoints = private_store.as_ref().and_then(|directory| {
        MidnightShieldedCheckpointConfig::new(directory.join("midnight-shielded-checkpoints.bin"))
            .ok()
    });
    let submission_journal = private_store.as_ref().and_then(|directory| {
        MidnightSubmissionJournalConfig::new(directory.join("midnight-submissions.json")).ok()
    });
    let midnight = Arc::new(
        protected_standalone_midnight_wallet_with_checkpoint_options_and_proving_material(
            config,
            account_checkpoints,
            dust_checkpoints,
            shielded_checkpoints,
            submission_journal,
            native_did_proving_material(),
            Arc::clone(&clock),
            Arc::clone(&security),
        )
        .with_profile_association_repository(profiles.clone()),
    );
    let services = compose_with_adapters_and_credential_profile_and_did_approvals(
        Arc::clone(&profiles),
        Arc::clone(&security),
        Arc::clone(&midnight),
        credential_presentation,
        HeadlessCredentialProfile::Portal(Box::new(portal)),
        protection_for_security,
        did_approvals,
    );
    let services = with_passport_vault_state_source(
        with_portal_wallet_onboarding(
            services,
            profiles,
            Arc::clone(&security),
            Arc::clone(&midnight),
            network_id,
        ),
        passport_vault_state_source,
    );
    with_native_did_deployment(services, &did_config, security, midnight)
}

#[cfg(all(
    not(target_arch = "wasm32"),
    any(
        all(not(target_os = "ios"), not(target_os = "android")),
        all(
            feature = "mobile-portal",
            any(target_os = "ios", target_os = "android")
        )
    )
))]
struct DevelopmentPortalStorage<N> {
    clock: Arc<SystemClock>,
    security: Arc<DevelopmentWalletSecurity<SystemClock, N>>,
    profiles: Arc<JsonWalletProfileRepository>,
}

#[cfg(all(
    not(target_arch = "wasm32"),
    any(
        not(any(target_os = "ios", target_os = "android")),
        test,
        feature = "standalone-development",
        feature = "mobile-portal"
    )
))]
fn mobile_standalone_config_from_routes(
    indexer_websocket_url: &str,
    indexer_http_url: &str,
    node_websocket_url: &str,
    proof_server_url: &str,
) -> Result<MidnightStandaloneConfig, HeadlessCompositionError> {
    let placeholder = oxid_adapter_midnight::standalone_configuration_placeholder_address()
        .map_err(|_| {
            HeadlessCompositionError::InvalidMidnightStandaloneConfiguration(
                MidnightStandaloneConfigError::Indexer(MidnightIndexerConfigError::InvalidAddress),
            )
        })?;
    MidnightStandaloneConfig::new(
        "undeployed",
        indexer_websocket_url,
        indexer_http_url,
        node_websocket_url,
        proof_server_url,
        placeholder.value(),
    )
    .map_err(HeadlessCompositionError::InvalidMidnightStandaloneConfiguration)
}

#[cfg(all(
    test,
    not(target_arch = "wasm32"),
    feature = "standalone-development",
    feature = "standalone-readiness"
))]
mod deployment_profile_tests {
    use super::*;

    #[test]
    fn local_profile_installs_the_bounded_projection() {
        let services = compose_mobile_public_genesis_local_standalone_from_routes(
            "ws://127.0.0.1:8088/api/v4/graphql/ws",
            "http://127.0.0.1:8088/api/v4/graphql",
            "ws://127.0.0.1:9944",
            "http://127.0.0.1:6300",
        )
        .expect("valid local profile");

        assert!(services.deployment_profile().is_some());
    }

    #[test]
    fn tailnet_profile_rejects_personal_ip_routes() {
        let result = compose_mobile_public_genesis_tailnet_standalone_from_routes(
            "wss://100.64.0.1:8443/api/v4/graphql/ws",
            "https://100.64.0.1:8443/api/v4/graphql",
            "wss://100.64.0.1:10000",
            "https://100.64.0.1",
        );

        assert!(matches!(
            result,
            Err(HeadlessCompositionError::InvalidStandaloneDeploymentProfile)
        ));
    }
}
