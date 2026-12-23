// SPDX-License-Identifier: Apache-2.0

//! Protected mobile composition for the authenticated Preview Portal profile.

#[cfg(unix)]
mod private_directory;

/// Public mobile state must never be reopened against a different genesis.
pub(super) fn public_portal_state_root(
    platform_profile_path: &std::path::Path,
    network: oxid_identity_application::MidnightNetwork,
    genesis: &[u8; 32],
) -> Option<std::path::PathBuf> {
    platform_profile_path
        .parent()
        .filter(|parent| parent.is_absolute())
        .map(|parent| {
            parent
                .join("public-networks")
                .join(network.as_str())
                .join(hex::encode(genesis))
        })
}

#[cfg(any(
    test,
    all(
        feature = "preprod-portal",
        any(target_os = "ios", target_os = "android")
    )
))]
mod legacy_preprod_profile;

#[cfg(all(
    feature = "public-portal",
    any(target_os = "ios", target_os = "android")
))]
pub(super) use native::compose_signed_public_portal;

#[cfg(all(
    feature = "public-portal",
    any(target_os = "ios", target_os = "android")
))]
mod native {
    use std::sync::Arc;

    use oxid_adapter_backup_complete::FileRecoveryJournal;
    use oxid_adapter_did_midnight::StandaloneDidLifecycle;
    use oxid_adapter_midnight::{
        MidnightAccountCheckpointConfig, MidnightDustCheckpointConfig, MidnightLocalProvingConfig,
        MidnightProofService, MidnightShieldedCheckpointConfig, MidnightSubmissionJournalConfig,
        protected_standalone_midnight_wallet_with_checkpoint_options_and_proving_material,
    };
    use oxid_adapter_platform_system::{OsRandom, SystemClock};
    use oxid_adapter_storage_credential_json::EncryptedJsonCredentialRepository;
    use oxid_adapter_storage_identity_json::{
        JsonDidDeploymentOperationRepository, JsonDidRecordRepository,
    };
    use oxid_adapter_storage_json::JsonWalletProfileRepository;
    use oxid_adapter_storage_mobile::{MobileDustRegistrationApproval, MobileWalletSecurity};
    use oxid_adapter_vc_midnight::{DigitalPassportDisclosureAdapter, MidnightCredentialVerifier};
    use oxid_credential_application::UnavailableCredentialInbox;
    use oxid_identity_application::MidnightNetwork;
    use oxid_wallet_application::{ChainNetworkId, WalletApprovalService};

    #[cfg(feature = "preprod-portal")]
    use super::legacy_preprod_profile;
    use super::public_portal_state_root;
    use crate::did_deployment::{native_did_deployment, native_did_proving_material};
    use crate::identity::{
        CredentialIssuanceComposition, CredentialPresentationComposition, IdentityAdapters,
        SelfIssuedAuthenticationComposition,
    };
    use crate::passport_vault::PassportVaultRepositoryComposition;
    use crate::portal::PortalIdentityConfiguration;
    use crate::services::ApplicationServices;
    use crate::wiring::{
        compose_with_identity_adapters_and_approvals, with_native_wallet_onboarding,
    };
    use oxid_adapter_deployment_profile::AuthenticatedDeploymentProfile;
    use oxid_adapter_midnight::MidnightStandaloneConfig;

    use super::super::ProductionDeploymentCompositionError as CompositionError;

    /// Opens the signed realm's protected storage. The Midnight adapter keeps
    /// its live chain requests closed until the connection admits them.
    pub(in crate::profile_production) fn compose_signed_public_portal(
        profile: &AuthenticatedDeploymentProfile,
        config: MidnightStandaloneConfig,
        portal: PortalIdentityConfiguration,
    ) -> Result<(ApplicationServices, MidnightStandaloneConfig), CompositionError> {
        let network = MidnightNetwork::parse(profile.midnight().network_id())
            .filter(|network| {
                matches!(network, MidnightNetwork::Preview | MidnightNetwork::Preprod)
            })
            .ok_or(CompositionError::InvalidMidnightProfile)?;
        let PortalIdentityConfiguration {
            client_factory,
            issuer_resolver,
            trust_anchor,
            test_ingress,
            did_publisher,
        } = portal;
        let platform_profiles = JsonWalletProfileRepository::at_platform_location();
        let state_root = platform_profiles
            .configured_path()
            .and_then(|path| {
                public_portal_state_root(path, network, profile.midnight().genesis_hash())
            })
            .ok_or(CompositionError::PlatformStorageUnavailable)?;
        let profiles = Arc::new(JsonWalletProfileRepository::new(
            state_root.join("wallet-profiles.json"),
        ));
        let private = super::private_directory::prepare(&state_root)
            .map_err(|_| CompositionError::PlatformStorageUnavailable)?;
        let local_proving = MidnightLocalProvingConfig::new(private.join("proof-cache"))
            .map_err(|_| CompositionError::PlatformStorageUnavailable)?;
        // ADR-0028 permits explicit remote proving for development. Only the
        // signed profile can supply the endpoint, and a separate user selection
        // is required even when the endpoint is present in the profile.
        let reviewed_endpoint =
            cfg!(debug_assertions).then(|| profile.midnight().proof_server_url());
        let proof_service = Arc::new(MidnightProofService::new(
            local_proving,
            private.join("proof-service.preference"),
            reviewed_endpoint,
        ));
        let config = config.with_proof_service(proof_service.clone());
        let account = private.join("midnight-account-checkpoints.json");
        let dust = private.join("midnight-dust-checkpoints.bin");
        let shielded = private.join("midnight-shielded-checkpoints.bin");
        let submissions = private.join("midnight-submissions.json");
        let account = MidnightAccountCheckpointConfig::new(account)
            .map_err(|_| CompositionError::PlatformStorageUnavailable)?;
        let dust = MidnightDustCheckpointConfig::new(dust)
            .map_err(|_| CompositionError::PlatformStorageUnavailable)?;
        let shielded = MidnightShieldedCheckpointConfig::new(shielded)
            .map_err(|_| CompositionError::PlatformStorageUnavailable)?;
        let submissions = MidnightSubmissionJournalConfig::new(submissions)
            .map_err(|_| CompositionError::PlatformStorageUnavailable)?;
        let backup_recovery =
            FileRecoveryJournal::new(private.join("complete-wallet-recovery.json"))
                .map_err(|_| CompositionError::PlatformStorageUnavailable)?;

        let proving_material = native_did_proving_material();
        let clock = Arc::new(SystemClock);
        let security = Arc::new(MobileWalletSecurity::native(
            Arc::clone(&clock),
            Arc::new(OsRandom),
        ));
        #[cfg(feature = "preprod-portal")]
        legacy_preprod_profile::link_existing_profile(
            &platform_profiles,
            &profiles,
            security.as_ref(),
            network,
            profile.midnight().genesis_hash(),
        )
        .map_err(|_| CompositionError::PlatformStorageUnavailable)?;
        let selected_network = ChainNetworkId::parse(network.as_str())
            .map_err(|_| CompositionError::InvalidMidnightProfile)?;
        let midnight = Arc::new(
            protected_standalone_midnight_wallet_with_checkpoint_options_and_proving_material(
                config.clone(),
                Some(account),
                Some(dust),
                Some(shielded),
                Some(submissions),
                proving_material,
                Arc::clone(&clock),
                Arc::clone(&security),
            )
            .with_profile_association_repository(profiles.clone())
            .restricted_to_network(selected_network),
        );
        let lifecycle = Arc::new(
            StandaloneDidLifecycle::with_jubjub_challenge_signing(
                security.clone(),
                security.clone(),
            )
            .with_ledger9_jubjub_jwk(),
        );
        let (client_factory, verifier) = match network {
            #[cfg(all(feature = "development-dynamic-preprod-issuers", debug_assertions))]
            MidnightNetwork::Preprod => (
                client_factory
                    .with_development_dynamic_preprod_issuers()
                    .map_err(|_| CompositionError::InvalidSsiProfile)?,
                Arc::new(
                    MidnightCredentialVerifier::with_dynamic_preprod_compact_policy(
                        Arc::clone(&issuer_resolver),
                        Arc::clone(&issuer_resolver),
                        clock.clone(),
                    ),
                ),
            ),
            _ => (
                client_factory,
                Arc::new(MidnightCredentialVerifier::with_compact_policy(
                    Arc::clone(&issuer_resolver),
                    Arc::clone(&issuer_resolver),
                    clock.clone(),
                    trust_anchor,
                )),
            ),
        };
        let dust_network = ChainNetworkId::parse(network.as_str())
            .map_err(|_| CompositionError::InvalidMidnightProfile)?;
        let approvals = Arc::new(WalletApprovalService::with_dust_registration_approval(
            clock,
            Arc::new(MobileDustRegistrationApproval::new(
                dust_network,
                Arc::clone(&security),
            )),
        ));
        let mut services = compose_with_identity_adapters_and_approvals(
            Arc::clone(&profiles),
            Arc::clone(&security),
            Arc::clone(&midnight),
            IdentityAdapters {
                backup_recovery_journal: Some(Arc::new(backup_recovery)),
                did_repository: Arc::new(JsonDidRecordRepository::new(
                    private.join("did-records.json"),
                )),
                did_resolver: issuer_resolver,
                did_lifecycle: lifecycle.clone(),
                did_jubjub_challenge_signing: lifecycle,
                did_publisher,
                credential_repository: Arc::new(EncryptedJsonCredentialRepository::new(
                    private.join("credentials.enc"),
                    private.join("credentials.key"),
                )),
                credential_inbox: Arc::new(UnavailableCredentialInbox),
                credential_verifier: verifier,
                credential_disclosure: Arc::new(DigitalPassportDisclosureAdapter),
                credential_issuance: CredentialIssuanceComposition::Portal(Box::new(
                    client_factory,
                )),
                self_issued_authentication: SelfIssuedAuthenticationComposition::Unavailable,
                credential_presentation: CredentialPresentationComposition::Unavailable,
                portal_test_ingress: test_ingress,
            },
            PassportVaultRepositoryComposition::unavailable(),
            |security| security,
            Some(approvals),
            None,
        );
        if let Some(deploy_did) = native_did_deployment(
            &config,
            Arc::clone(&security),
            Arc::clone(&midnight),
            Arc::clone(&services.did_resolution_port),
            Arc::new(JsonDidDeploymentOperationRepository::new(
                private.join("did-deployments.json"),
            )),
            services.diagnostic_events(),
        ) {
            services.deploy_did = deploy_did;
        }
        services.proof_service_settings = Some(proof_service);
        let application = with_native_wallet_onboarding(
            services,
            profiles,
            security,
            midnight,
            network.as_str().to_owned(),
        );
        Ok((application, config))
    }
}
