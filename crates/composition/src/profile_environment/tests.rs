// SPDX-License-Identifier: Apache-2.0

use oxid_adapter_midnight::{MidnightProvingMode, MidnightStandaloneConfig};
use oxid_platform_ports::ProofServiceMode;

use super::*;
use crate::identity::CredentialPresentationComposition;
use crate::profile_mobile::app_standalone_proving_at;

fn standalone_plan() -> HeadlessEnvironmentPlan {
    HeadlessEnvironmentPlan {
        portal: None,
        credential_presentation: CredentialPresentationComposition::Standalone,
        midnight_config: Some(HeadlessMidnightConfig::Standalone(
            MidnightStandaloneConfig::new_without_unshielded_address(
                "undeployed",
                "ws://127.0.0.1:8088/graphql/ws",
                "http://127.0.0.1:8088/graphql",
                "ws://127.0.0.1:9944",
                "http://127.0.0.1:6300",
            )
            .unwrap(),
        )),
        checkpoints: None,
        dust_checkpoints: None,
        shielded_checkpoints: None,
        submission_journal: None,
        passport_vault_deployment_height: None,
        passport_vault_composer: None,
    }
}

#[test]
fn environment_app_and_headless_handle_the_same_legacy_prover_explicitly() {
    let app = assemble_headless_environment(
        standalone_plan(),
        Some(|legacy| {
            assert!(matches!(
                legacy.proving(),
                MidnightProvingMode::Remote { .. }
            ));
            let unique = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let private = std::env::temp_dir().join(format!("oxid-environment-prover-{unique}"));
            let (config, settings) = app_standalone_proving_at(legacy, &private)?;
            assert!(!private.exists());
            assert!(matches!(config.proving(), MidnightProvingMode::Local(_)));
            Ok((config, settings))
        }),
    )
    .unwrap();
    assert_eq!(
        app.proof_service_settings().unwrap().preference().mode,
        ProofServiceMode::OnDevice
    );

    let headless = assemble_headless_environment(standalone_plan(), None).unwrap();
    assert!(headless.proof_service_settings().is_none());
}
