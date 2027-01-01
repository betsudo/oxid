// SPDX-License-Identifier: Apache-2.0

use super::*;

#[test]
fn locked_night_can_resume_even_when_dust_is_synced() {
    let mut realm = selected_realm_status(
        WalletSyncState::Synced,
        dust_status("synced", Some(2), Some(2)),
        shielded_status("synced", Some(2), Some(2)),
    );
    realm.account = WalletRealmFamilyView::ProtectionLocked;
    let night = selected_realm_sync::selected_realm_account_state(&realm.account);
    let status = selected_realm_sync::selected_realm_lifecycle_presentation(night);
    assert_eq!(status.label, "Unlock to sync");
    assert!(!status.retry, "a network retry cannot authorize custody");
    assert_eq!(selected_realm_sync_state(&realm), "protection_locked");
    assert!(assets_page::wallet_account_activation_available(
        false, true, "Locked", true, false
    ));

    realm.account = WalletRealmFamilyView::Unavailable;
    let night = selected_realm_sync::selected_realm_account_state(&realm.account);
    assert_eq!(
        selected_realm_sync::selected_realm_lifecycle_presentation(night).label,
        "Offline"
    );
}

#[test]
fn shielded_progress_reports_an_observed_target_or_a_waiting_state() {
    use selected_realm_sync::wallet_shielded_status;

    let mut shielded = shielded_status("syncing", Some(49), Some(99));
    assert_eq!(
        wallet_shielded_status(&WalletRealmFamilyView::Ready(shielded.clone())),
        "Updating · 50%"
    );
    shielded.target_cursor = None;
    assert_eq!(
        wallet_shielded_status(&WalletRealmFamilyView::Ready(shielded)),
        "Updating"
    );
    assert_eq!(
        wallet_shielded_status(&WalletRealmFamilyView::ProtectionLocked),
        "Unlock to sync"
    );
}

#[test]
fn wallet_status_separates_live_night_dust_balance_and_registration() {
    use oxid_wallet_application::{
        ChainNetworkId, SelectedWalletRealmActionReadiness, SelectedWalletRealmIdentity,
        SelectedWalletRealmObservation, SelectedWalletRealmSpendableNightView,
        WalletDustRegistrationSettlementIdentity, WalletDustRegistrationSettlementState,
        WalletProfileId,
    };
    use selected_realm_sync::{wallet_dust_observed_amount, wallet_dust_status};

    let identity = SelectedWalletRealmIdentity {
        profile: WalletProfileId::parse("profile_wallet_status").unwrap(),
        realm: ChainNetworkId::parse("undeployed").unwrap(),
    };
    let mut dust = dust_status("synced", Some(2), Some(2));
    dust.balance_atomic_units = Some("0".to_owned());
    let mut realm = SelectedWalletRealmProjection {
        generation: 7,
        revision: 2,
        fresh: true,
        consistent: true,
        actionable: SelectedWalletRealmActionReadiness::Ready,
        observation: SelectedWalletRealmObservation::Settled,
        spendable_night: SelectedWalletRealmSpendableNightView::Zero,
        view: selected_realm_status(
            WalletSyncState::Synced,
            dust.clone(),
            shielded_status("synced", Some(2), Some(2)),
        ),
        identity,
    };
    let mut settlement = WalletDustSettlementProjection::default();
    settlement.identity = Some(WalletDustRegistrationSettlementIdentity {
        profile: realm.identity.profile.clone(),
        realm: realm.identity.realm.clone(),
        generation: realm.generation,
    });

    assert_eq!(
        selected_realm_sync::selected_realm_account_state(&realm.view.account),
        "synced"
    );
    if let WalletRealmFamilyView::Ready(account) = &mut realm.view.account {
        account.source = WalletAccountSource::Cached;
    }
    assert_eq!(
        selected_realm_sync::selected_realm_account_state(&realm.view.account),
        "cached",
        "a retained account snapshot must not present as current"
    );
    assert_eq!(selected_realm_sync_state(&realm.view), "cached");
    if let WalletRealmFamilyView::Ready(account) = &mut realm.view.account {
        account.sync.state = WalletSyncState::Stalled;
    }
    assert_eq!(
        selected_realm_sync::selected_realm_account_state(&realm.view.account),
        "stalled",
        "a cached snapshot that stops recovering must remain retryable"
    );
    assert_eq!(selected_realm_sync_state(&realm.view), "stalled");
    if let WalletRealmFamilyView::Ready(account) = &mut realm.view.account {
        account.source = WalletAccountSource::Live;
        account.sync.state = WalletSyncState::Synced;
    }
    assert_eq!(
        wallet_dust_observed_amount(&realm.view.dust).as_deref(),
        Some("0.00")
    );
    for (state, expected) in [
        (
            WalletDustRegistrationSettlementState::NotEligible,
            "Waiting for eligible NIGHT",
        ),
        (
            WalletDustRegistrationSettlementState::AwaitingAuthorization,
            "Review needed",
        ),
        (
            WalletDustRegistrationSettlementState::Submitting,
            "Registering",
        ),
        (
            WalletDustRegistrationSettlementState::Confirming,
            "Waiting for Midnight",
        ),
        (
            WalletDustRegistrationSettlementState::Degraded,
            "Needs attention",
        ),
        (
            WalletDustRegistrationSettlementState::Ready,
            "No spendable DUST",
        ),
    ] {
        settlement.state = state;
        assert_eq!(wallet_dust_status(&realm, &settlement).0, expected);
    }

    realm.view.dust = WalletRealmFamilyView::Ready(dust_status("syncing", Some(20), Some(40)));
    for (state, expected) in [
        (
            WalletDustRegistrationSettlementState::ActionRequired,
            "Syncing",
        ),
        (WalletDustRegistrationSettlementState::Degraded, "Syncing"),
        (WalletDustRegistrationSettlementState::TimedOut, "Syncing"),
        (
            WalletDustRegistrationSettlementState::Submitting,
            "Registering",
        ),
        (
            WalletDustRegistrationSettlementState::Confirming,
            "Waiting for Midnight",
        ),
    ] {
        settlement.state = state;
        assert_eq!(wallet_dust_status(&realm, &settlement).0, expected);
    }

    realm.view.dust = WalletRealmFamilyView::Ready(dust_status("stalled", Some(20), Some(40)));
    settlement.state = WalletDustRegistrationSettlementState::Degraded;
    assert_eq!(wallet_dust_status(&realm, &settlement).0, "Needs attention");

    settlement.state = WalletDustRegistrationSettlementState::Ready;
    dust.balance_atomic_units = None;
    realm.view.dust = WalletRealmFamilyView::Ready(dust.clone());
    assert_eq!(wallet_dust_observed_amount(&realm.view.dust), None);
    assert_eq!(
        wallet_dust_status(&realm, &settlement).0,
        "Updating balance"
    );
    dust.balance_atomic_units = Some("1".to_owned());
    realm.view.dust = WalletRealmFamilyView::Ready(dust.clone());
    assert_eq!(wallet_dust_status(&realm, &settlement).0, "Ready");

    if let WalletRealmFamilyView::Ready(account) = &mut realm.view.account {
        account.source = WalletAccountSource::Cached;
    }
    assert_eq!(selected_realm_sync_state(&realm.view), "cached");
    assert_eq!(
        wallet_dust_status(&realm, &settlement).0,
        "Ready",
        "a fresh DUST observation remains independent from a stale NIGHT snapshot"
    );
    if let WalletRealmFamilyView::Ready(account) = &mut realm.view.account {
        account.source = WalletAccountSource::Live;
    }

    dust.state = "cached".to_owned();
    realm.view.dust = WalletRealmFamilyView::Ready(dust.clone());
    assert_eq!(
        wallet_dust_observed_amount(&realm.view.dust).as_deref(),
        Some("0.000000000000001")
    );
    assert_eq!(
        wallet_dust_status(&realm, &settlement).0,
        "Updating balance",
        "a retained DUST amount is not spend-ready"
    );

    settlement.state = WalletDustRegistrationSettlementState::Degraded;
    realm.view.dust = WalletRealmFamilyView::ProtectionLocked;
    assert_eq!(wallet_dust_status(&realm, &settlement).0, "Unlock to sync");
    dust.failure = Some("protection_locked".to_owned());
    realm.view.dust = WalletRealmFamilyView::Ready(dust.clone());
    assert_eq!(wallet_dust_status(&realm, &settlement).0, "Unlock to sync");

    dust.failure = None;
    dust.state = "synced".to_owned();
    realm.view.dust = WalletRealmFamilyView::Ready(dust);
    realm.generation += 1;
    assert_eq!(wallet_dust_status(&realm, &settlement).0, "Ready");
    settlement.identity.as_mut().unwrap().generation = realm.generation;
    realm.identity.profile = WalletProfileId::parse("profile_other").unwrap();
    assert_eq!(wallet_dust_status(&realm, &settlement).0, "Ready");
    settlement.identity.as_mut().unwrap().profile = realm.identity.profile.clone();
    realm.identity.realm = ChainNetworkId::parse("preprod").unwrap();
    assert_eq!(wallet_dust_status(&realm, &settlement).0, "Ready");
}

#[test]
fn overview_shielded_night_distinguishes_unobserved_zero_and_saved_value() {
    use selected_realm_sync::observed_shielded_night_units;

    let mut status = shielded_status("syncing", Some(1), Some(2));
    status.balances.clear();
    assert_eq!(observed_shielded_night_units(&status), None);
    status.state = "synced".to_owned();
    assert_eq!(observed_shielded_night_units(&status), Some("0"));
    status.state = "cached".to_owned();
    status
        .balances
        .push(oxid_wallet_application::WalletShieldedTokenBalanceView {
            token_type_hex: NATIVE_SHIELDED_NIGHT_TOKEN_TYPE.to_owned(),
            atomic_units: "12500001".to_owned(),
        });
    assert_eq!(observed_shielded_night_units(&status), Some("12500001"));
    assert!(!status.is_complete());
}

#[test]
fn wallet_balance_precision_pads_but_never_rounds() {
    assert_eq!(ui::format_wallet_balance("0", 6), "0.00");
    assert_eq!(ui::format_wallet_balance("5500000", 6), "5.50");
    assert_eq!(ui::format_wallet_balance("12500001", 6), "12.500001");
    assert_eq!(ui::format_wallet_balance("1", 15), "0.000000000000001");
    assert_eq!(ui::format_wallet_balance("invalid", 6), "—");
}
