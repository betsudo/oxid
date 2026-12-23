// SPDX-License-Identifier: Apache-2.0

use super::*;

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn mobile_development_routes_require_tls_for_remote_proving() {
    drop(
        compose_mobile_development_standalone_from_routes(
            "wss://laptop.example.invalid:8443/api/v4/graphql/ws",
            "https://laptop.example.invalid:8443/api/v4/graphql",
            "wss://laptop.example.invalid:10000",
            "https://laptop.example.invalid",
        )
        .expect("explicit TLS standalone routes compose without network I/O"),
    );
    assert!(matches!(
        compose_mobile_development_standalone_from_routes(
            "ws://100.64.0.1:8088/api/v4/graphql/ws",
            "http://100.64.0.1:8088/api/v4/graphql",
            "ws://100.64.0.1:9944",
            "http://100.64.0.1:6300",
        ),
        Err(
            HeadlessCompositionError::InvalidMidnightStandaloneConfiguration(
                MidnightStandaloneConfigError::InvalidProofEndpoint
            )
        )
    ));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn mobile_development_routes_accept_the_reviewed_loopback_stack() {
    drop(
        compose_mobile_development_standalone_from_routes(
            "ws://127.0.0.1:8088/api/v4/graphql/ws",
            "http://127.0.0.1:8088/api/v4/graphql",
            "ws://127.0.0.1:9944",
            "http://127.0.0.1:6300",
        )
        .expect("reviewed localhost standalone routes compose without network I/O"),
    );
}

#[cfg(feature = "standalone-development")]
#[test]
fn app_environment_proof_settings_require_consent_for_a_legacy_endpoint() {
    use oxid_adapter_midnight::{MidnightProvingMode, MidnightStandaloneConfig};
    use oxid_platform_ports::{ProofServiceMode, ProofServiceSettingsPort as _};

    let legacy = MidnightStandaloneConfig::new_without_unshielded_address(
        "undeployed",
        "ws://127.0.0.1:8088/api/v4/graphql/ws",
        "http://127.0.0.1:8088/api/v4/graphql",
        "ws://127.0.0.1:9944",
        "http://127.0.0.1:6300",
    )
    .expect("legacy standalone configuration");
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let private = std::env::temp_dir().join(format!("oxid-proof-mode-{unique}"));
    let (app, settings) = super::app_standalone_proving_at(legacy.clone(), &private).unwrap();
    assert!(matches!(
        legacy.proving(),
        MidnightProvingMode::Remote { .. }
    ));
    assert!(matches!(app.proving(), MidnightProvingMode::Local(_)));
    assert_eq!(settings.preference().mode, ProofServiceMode::OnDevice);
    assert_eq!(
        settings.preference().reviewed_origin.as_deref(),
        cfg!(debug_assertions).then_some("http://127.0.0.1:6300")
    );
    assert!(
        !private.exists(),
        "initial composition never writes a preference"
    );
}
