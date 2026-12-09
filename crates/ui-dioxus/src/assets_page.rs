// SPDX-License-Identifier: Apache-2.0

use super::selected_realm_sync::{AccountSyncCard, WalletSyncOverview};
use super::*;

pub(super) fn load_account_page(services: &WalletUiServices, profile_id: &str) -> AccountPageState {
    let query = WalletAccountQuery {
        profile_id: profile_id.to_owned(),
    };
    let networks = match services.list_wallet_networks().execute(query.clone()) {
        Ok(networks) => networks,
        Err(error) => return AccountPageState::failed(error.to_string()),
    };
    let fail = |error| AccountPageState::Failed {
        error,
        networks: Some(networks.clone()),
    };
    let security =
        match services
            .get_wallet_security_status()
            .execute(WalletProfileSecurityCommand {
                profile_id: profile_id.to_owned(),
            }) {
            Ok(security) => security,
            Err(error) => return fail(error.to_string()),
        };
    let (account, custody_recovery_required) = match services.get_wallet_account().execute(query) {
        Ok(account) => (account, false),
        Err(error)
            if account_placeholder_recovery_required(security.state_name(), &error).is_some() =>
        {
            let custody_recovery_required =
                account_placeholder_recovery_required(security.state_name(), &error)
                    .expect("guard proves the placeholder state");
            let Some(account) = protected_account_placeholder(&networks) else {
                return fail("selected Midnight network is unavailable".to_owned());
            };
            (account, custody_recovery_required)
        }
        Err(WalletAccountError::Port(WalletAccountPortError::UnsupportedNetwork)) => {
            return fail(
                "No connection is configured for this network. Choose another network to continue."
                    .to_owned(),
            );
        }
        Err(error) => return fail(error.to_string()),
    };
    AccountPageState::Ready {
        networks,
        account: Box::new(account),
        security,
        custody_recovery_required,
        busy: None,
    }
}

pub(super) fn account_placeholder_recovery_required(
    security_state: &str,
    error: &WalletAccountError,
) -> Option<bool> {
    match (security_state, error) {
        (
            "Uninitialized",
            WalletAccountError::Port(WalletAccountPortError::ProtectionNotInitialized),
        ) => Some(true),
        ("Locked", WalletAccountError::Port(WalletAccountPortError::ProtectionLocked))
        | ("Uninitialized", WalletAccountError::Port(WalletAccountPortError::NotFound)) => {
            Some(false)
        }
        ("Unlocked", WalletAccountError::Port(WalletAccountPortError::NotFound)) => Some(false),
        _ => None,
    }
}

pub(super) fn protected_account_placeholder(
    networks: &WalletNetworkListView,
) -> Option<WalletAccountView> {
    let network = networks
        .networks
        .iter()
        .find(|network| network.network_id == networks.selected_network_id)?;
    Some(WalletAccountView {
        chain: network.chain.clone(),
        network_id: network.network_id.clone(),
        network_name: network.display_name.clone(),
        network_environment: network.environment.clone(),
        account_id: None,
        source: WalletAccountSource::Unavailable,
        addresses: Vec::new(),
        balances: Vec::new(),
        sync: WalletSyncStatusView {
            state: WalletSyncState::Unavailable,
            current_cursor: None,
            target_cursor: None,
            chain_tip_height: None,
            updated_at_millis: None,
        },
        transactions: Vec::new(),
    })
}

#[component]
pub(super) fn AssetsPage(
    active_profile: WalletProfileView,
    secret_mode: SecretModeController,
    send_entry: bool,
    pending_payment_request: Signal<Option<PendingPaymentRequest>>,
    on_realm_changed: EventHandler<()>,
    on_receive: EventHandler<MouseEvent>,
    on_send: EventHandler<MouseEvent>,
    on_select_primary: EventHandler<PrimaryDestination>,
) -> Element {
    let services = consume_context::<WalletUiServices>();
    let WalletRealmProjectionWake(mut projection_wake) =
        consume_context::<WalletRealmProjectionWake>();
    #[cfg(feature = "preprod-observation")]
    let observation_only = services.wallet_root_recovery.is_some();
    #[cfg(not(feature = "preprod-observation"))]
    let observation_only = false;
    let mut state = use_signal(|| AccountPageState::Loading);
    let mut sync_overview = use_signal(|| None::<WalletSyncOverview>);
    let mut network_details_open = use_signal(|| false);
    let profile_id = active_profile.id.clone();
    let services_for_load = services.clone();
    use_effect(move || {
        let services = services_for_load.clone();
        let profile_id = profile_id.clone();
        spawn(async move {
            state.set(
                run_ui_blocking(move || load_account_page(&services, &profile_id))
                    .await
                    .unwrap_or_else(|error| AccountPageState::failed(error.to_string())),
            );
        });
    });

    let security_service = services.get_wallet_security_status();
    let security_profile = active_profile.id.clone();
    use_effect(move || {
        let observation = projection_wake();
        if !matches!(&*state.peek(), AccountPageState::Ready { busy: None, .. }) {
            return;
        }
        let service = security_service.clone();
        let profile_id = security_profile.clone();
        spawn(async move {
            let Ok(Ok(updated)) = run_ui_blocking(move || {
                service.execute(WalletProfileSecurityCommand { profile_id })
            })
            .await
            else {
                return;
            };
            // A late observation must not overwrite an unlock in progress
            // or protection status from a newer projection.
            if *projection_wake.peek() != observation
                || !matches!(&*state.peek(), AccountPageState::Ready {
                    security, busy: None, ..
                } if *security != updated)
            {
                return;
            }
            if let AccountPageState::Ready { security, .. } = &mut *state.write() {
                *security = updated;
            }
        });
    });

    let on_network_selected = {
        let services = services.clone();
        let profile_id = active_profile.id.clone();
        move |network_id: String| {
            let Some(previous_networks) =
                begin_wallet_network_selection(&mut state.write(), &network_id)
            else {
                return;
            };
            sync_overview.set(None);
            let services = services.clone();
            let profile_id = profile_id.clone();
            spawn(async move {
                let result = run_ui_blocking(move || {
                    services
                        .select_wallet_network()
                        .execute(SelectWalletNetworkCommand {
                            profile_id: profile_id.clone(),
                            network_id,
                        })?;
                    Ok::<_, WalletAccountError>(load_account_page(&services, &profile_id))
                })
                .await;
                let error = match result {
                    Ok(Ok(page)) => {
                        state.set(page);
                        network_details_open.set(false);
                        on_realm_changed.call(());
                        return;
                    }
                    Ok(Err(error)) => error.to_string(),
                    Err(error) => error.to_string(),
                };
                state.set(AccountPageState::Failed {
                    error,
                    networks: Some(previous_networks),
                });
            });
        }
    };

    match state.read().clone() {
        AccountPageState::Loading => rsx! {
            div { class: "page-context",
                span { "{active_profile.display_name}" }
                span { role: "status", "Loading network…" }
            }
            section { class: "wallet-hero", "data-ui-primitive": "Card Skeleton",
                p { class: "eyebrow", "Assets" }
                div { class: "wallet-hero__number-row", aria_busy: "true",
                    strong { class: "wallet-balance wallet-skeleton", "…" }
                    span { "NIGHT" }
                }
                p { class: "wallet-hero__hint", "Loading the selected Midnight account boundary…" }
            }
        },
        AccountPageState::Failed { error, networks } => rsx! {
            WalletNetworkContext {
                profile: active_profile.display_name.clone(),
                network: networks.as_ref().and_then(selected_wallet_network_name).unwrap_or("Midnight").to_owned(),
                status: "Unavailable",
                tone: "critical",
                open: network_details_open(),
                on_toggle: move |_| network_details_open.toggle(),
            }
            if !send_entry {
                WalletActions { on_receive, on_send, send_note: Some("Wallet unavailable") }
            }
            section { id: "wallet-network-details", class: "wallet-network-details", hidden: !network_details_open(),
                if let Some(networks) = networks {
                    WalletNetworkPicker {
                        networks, disabled: false, observation_only, on_network_selected,
                    }
                }
            }
            article { class: "empty-state surface-card", role: "alert", "data-ui-primitive": "ErrorState",
                h2 { "Midnight account unavailable" }
                p { "{error}" }
                button {
                    class: "secondary-action",
                    r#type: "button",
                    onclick: move |_| {
                        if !matches!(&*state.peek(), AccountPageState::Failed { .. }) {
                            return;
                        }
                        let services = services.clone();
                        let profile_id = active_profile.id.clone();
                        state.set(AccountPageState::Loading);
                        spawn(async move {
                            state.set(
                                run_ui_blocking(move || {
                                    load_account_page(&services, &profile_id)
                                })
                                .await
                                .unwrap_or_else(|error| {
                                    AccountPageState::failed(error.to_string())
                                }),
                            );
                        });
                    },
                    "Retry"
                }
            }
        },
        AccountPageState::Ready {
            networks,
            account,
            security,
            custody_recovery_required,
            busy,
        } => {
            let night = balance_for(&account, "NIGHT")
                .map(|balance| ui::format_wallet_balance(&balance.atomic_units, balance.decimals))
                .unwrap_or_else(|| "—".to_owned());
            let unavailable = account.source == WalletAccountSource::Unavailable;
            let is_busy = busy.is_some();
            let account_hint = account_hint(&account, busy);
            let source_label = ui::account_source(account.source);
            let balances = sync_overview().filter(|view| view.network_id == account.network_id);
            let status = if account.source == WalletAccountSource::Unavailable
                && !has_protected_account(&account)
            {
                ("Not checked", "neutral")
            } else {
                wallet_network_status(account.source, account.sync.state)
            };
            let protected_account = has_protected_account(&account);
            let protection_available = security.is_available();
            let protection_unlocked = security.state_name() == "Unlocked";
            let (unshielded, shielded) = (
                account
                    .addresses
                    .iter()
                    .find(|address| address.kind == "unshielded"),
                account
                    .addresses
                    .iter()
                    .find(|address| address.kind == "shielded"),
            );
            let send_note = wallet_send_blocker(&account, observation_only, protection_unlocked);

            #[cfg(feature = "ui-profile-dev")]
            let lifecycle_label = services
                .reconcile_wallet_realm_lifecycle()
                .status()
                .ok()
                .map(|status| {
                    format!(
                        "Wallet lifecycle generation {}",
                        status.lifecycle_generation
                    )
                });
            #[cfg(not(feature = "ui-profile-dev"))]
            let lifecycle_label = None::<String>;
            let realm_card_key = format!("{}:{}", active_profile.id, account.network_id);
            let activate_services = services.clone();
            let activate_profile_id = active_profile.id.clone();
            let activate_networks = networks.clone();
            let activate_account = account.clone();
            let mut activate_state = state;
            let public_wallet = !observation_only
                && matches!(
                    account.network_id.as_str(),
                    "preprod" | "preview" | "mainnet"
                );
            let show_activation = wallet_account_activation_available(
                observation_only,
                protection_available,
                security.state_name(),
                protected_account,
                custody_recovery_required,
            ) && (send_entry
                || !public_wallet
                || security.state_name() != "Locked"
                || !balances.as_ref().is_some_and(|view| view.has_current_dust));
            let activation_label = if public_wallet {
                if security.state_name() == "Locked" {
                    format!("Unlock {} wallet", account.network_name)
                } else {
                    format!("Finish {} wallet setup", account.network_name)
                }
            } else if observation_only {
                "Authorize and finish account".to_owned()
            } else {
                "Activate development wallet".to_owned()
            };
            let activation_aria_label = if public_wallet {
                activation_label.as_str()
            } else if observation_only {
                "Finish recovered PreProd account"
            } else {
                "Activate protected Midnight account"
            };

            rsx! {
                WalletNetworkContext {
                    profile: active_profile.display_name.clone(),
                    network: account.network_name.clone(),
                    status: status.0,
                    tone: status.1,
                    open: network_details_open(),
                    on_toggle: move |_| network_details_open.toggle(),
                }

                if !send_entry {
                    section { class: "wallet-hero surface-card", aria_label: "Wallet balances", "data-ui-primitive": "Card",
                        "data-live-account-synced": account.source == WalletAccountSource::Live && account.sync.state == WalletSyncState::Synced,
                        div { class: "wallet-balances",
                            div { class: "wallet-balance-row",
                                span { class: "wallet-balance-label", "NIGHT" }
                                strong {
                                    class: "wallet-balance privacy-value",
                                    aria_hidden: if secret_mode.is_masked() { "true" } else { "false" },
                                    "{night}"
                                }
                                if account.source == WalletAccountSource::Cached {
                                    span { class: "wallet-balance-note", "Saved balance" }
                                }
                            }
                            div { class: "wallet-balance-row",
                                span { class: "wallet-balance-label", "Shielded NIGHT" }
                                strong {
                                    class: "wallet-balance privacy-value",
                                    "data-testid": "wallet-shielded-night-amount",
                                    aria_hidden: if secret_mode.is_masked() { "true" } else { "false" },
                                    {balances.as_ref().and_then(|view| view.shielded_night_amount.as_deref()).unwrap_or("—")}
                                }
                                if balances.as_ref().is_some_and(|view| view.shielded_night_amount.is_some() && !view.has_current_shielded_night) {
                                    span { class: "wallet-balance-note", "Saved balance" }
                                }
                            }
                            div { class: "wallet-balance-row wallet-balance-row--dust",
                                span { class: "wallet-balance-label", "DUST" }
                                strong {
                                    class: "wallet-balance privacy-value",
                                    "data-testid": "wallet-dust-amount",
                                    aria_hidden: if secret_mode.is_masked() { "true" } else { "false" },
                                    {balances.as_ref().and_then(|view| view.dust_amount.as_deref()).unwrap_or("—")}
                                }
                                if let Some(view) = balances.as_ref() {
                                    if view.dust_amount.is_some() && !view.has_current_dust {
                                        span { class: "wallet-balance-note", "Saved balance" }
                                    }
                                    span {
                                        class: "wallet-balance-note",
                                        role: "status",
                                        aria_label: "DUST {view.dust_label}",
                                        "{view.dust_label}"
                                    }
                                }
                            }
                        }
                        if secret_mode.is_masked() {
                            span { class: "visually-hidden", "Balances hidden" }
                        }
                        WalletActions { on_receive, on_send, send_note }
                    }
                }

                if send_entry {
                    match (send_note, unshielded, shielded) {
                        (None, Some(unshielded), Some(shielded)) => rsx! {
                            SendTransferPanel {
                                profile_id: active_profile.id.clone(),
                                active_network_id: account.network_id.clone(),
                                unshielded_receive_address: unshielded.value.clone(),
                                shielded_receive_address: shielded.value.clone(),
                                night_balance: balance_for(&account, "NIGHT").cloned(),
                                pending_payment_request,
                            }
                        },
                        (note, _, _) => rsx! {
                            article { class: "empty-state surface-card", role: "status",
                                p { class: "card-eyebrow", "Send NIGHT" }
                                h2 { "Send is not ready yet" }
                                p { {note.unwrap_or("Waiting for wallet addresses")} }
                            }
                        },
                    }
                }

                if observation_only && protection_available && security.state_name() == "Uninitialized" {
                    article { class: "surface-card development-card",
                        p { class: "card-eyebrow", "PreProd recovery" }
                        h2 { "Wallet root not installed" }
                        p { "Finish owner-root recovery from Settings before deriving or synchronizing this profile." }
                    }
                }

                if show_activation {
                    article { class: "surface-card development-card",
                        p { class: "card-eyebrow",
                            if public_wallet { "Wallet protection" } else if observation_only { "PreProd recovery" } else { "Standalone development" }
                        }
                        h2 {
                            if public_wallet && security.state_name() == "Locked" {
                                "Wallet locked"
                            } else if public_wallet {
                                "Set up wallet account"
                            } else if observation_only && security.state_name() == "Locked" {
                                "Unlock recovered PreProd wallet"
                            } else if observation_only {
                                "Finish recovered PreProd account"
                            } else if security.state_name() == "Uninitialized" {
                                "Activate protected test account"
                            } else if security.state_name() == "Locked" {
                                "Unlock protected test account"
                            } else {
                                "Derive protected NIGHT account"
                            }
                        }
                        p {
                            if public_wallet && security.state_name() == "Locked" {
                                "Use your device screen lock to resume syncing this wallet."
                            } else if public_wallet {
                                "Finish setting up the protected account for this network."
                            } else if observation_only {
                                "Native custody already holds the recovered root. Authorize account 0/address 0 derivation without entering the root again."
                            } else {
                                "This opt-in simulator/emulator mode uses development-only custody. It is not production key protection."
                            }
                        }
                        button {
                            class: "primary-action",
                            r#type: "button",
                            disabled: is_busy,
                            aria_label: "{activation_aria_label}",
                            onclick: move |_| {
                                if !matches!(&*activate_state.peek(),
                                    AccountPageState::Ready { account, busy: None, .. }
                                        if account.network_id == activate_account.network_id)
                                {
                                    return;
                                }
                                activate_state.set(AccountPageState::Ready {
                                    networks: activate_networks.clone(),
                                    account: activate_account.clone(),
                                    security,
                                    custody_recovery_required,
                                    busy: Some(account_activation_operation(security)),
                                });
                                let services = activate_services.clone();
                                let profile_id = activate_profile_id.clone();
                                let networks = activate_networks.clone();
                                let account = activate_account.clone();
                                spawn(async move {
                                    match activate_protected_account(
                                        services.clone(),
                                        profile_id.clone(),
                                        security,
                                    )
                                    .await
                                    {
                                        Ok(updated_security) => {
                                            if matches!(
                                                security.state_name(),
                                                "Uninitialized" | "Locked"
                                            ) {
                                                secret_mode.rearm();
                                            }
                                            let service = services.sync_selected_wallet_realm();
                                            activate_state.set(AccountPageState::Ready {
                                                networks: networks.clone(),
                                                account: account.clone(),
                                                security: updated_security,
                                                custody_recovery_required: false,
                                                busy: Some(AccountOperation::Syncing),
                                            });
                                            match run_ui_future(async move {
                                                service.execute(SelectedWalletRealmSyncCommand { profile_id }).await
                                            })
                                            .await
                                            {
                                                Ok(Ok(projection)) => {
                                                    let account = match projection.view.account {
                                                        WalletRealmFamilyView::Ready(updated) => Box::new(updated),
                                                        _ => account,
                                                    };
                                                    activate_state.set(AccountPageState::Ready {
                                                        networks,
                                                        account,
                                                        security: updated_security,
                                                        custody_recovery_required: false,
                                                        busy: None,
                                                    });
                                                    let generation = *projection_wake.peek();
                                                    projection_wake.set(generation.wrapping_add(1));
                                                    on_realm_changed.call(());
                                                }
                                                Ok(Err(error)) => activate_state.set(AccountPageState::failed(error.to_string())),
                                                Err(error) => activate_state.set(AccountPageState::failed(error.to_string())),
                                            }
                                        }
                                        Err(error) => activate_state.set(AccountPageState::failed(error)),
                                    }
                                });
                            },
                            match busy {
                                Some(AccountOperation::Unlocking) if public_wallet => "Unlocking…",
                                Some(AccountOperation::Syncing) if public_wallet => "Updating balances…",
                                Some(_) => "Activating…",
                                None => activation_label.as_str(),
                            }
                        }
                    }
                }

                section { id: "wallet-network-details", class: "wallet-network-details", hidden: !network_details_open(),
                    WalletNetworkPicker {
                        networks: networks.clone(), disabled: is_busy, observation_only, on_network_selected,
                    }
                    p { class: "wallet-hero__hint",
                        if let Some(height) = account.sync.chain_tip_height {
                            "{source_label} source · Block {height}"
                        } else {
                            "{source_label} source"
                        }
                    }
                    if is_busy || account.source != WalletAccountSource::Live {
                        p { class: "wallet-hero__hint", "{account_hint}" }
                    }
                    if let Some(lifecycle_label) = lifecycle_label.as_deref() {
                        small { class: "dev-lifecycle-marker", "{lifecycle_label}" }
                    }
                    AccountSyncCard {
                        key: "{realm_card_key}",
                        profile_id: active_profile.id.clone(),
                        secret_mode,
                        can_sync: protection_unlocked,
                        account_unavailable: unavailable,
                        on_balances_updated: move |balances: Option<WalletSyncOverview>| {
                            if *sync_overview.peek() != balances {
                                sync_overview.set(balances);
                            }
                        },
                        on_account_updated: move |updated_account: WalletAccountView| {
                            if let AccountPageState::Ready {
                                account, busy: None, ..
                            } = &mut *state.write()
                                && account.network_id == updated_account.network_id
                            {
                                **account = updated_account;
                            }
                        },
                    }
                }

                if custody_recovery_required {
                    article { class: "surface-card account-sync-card", role: "alert",
                        p { class: "card-eyebrow", "Wallet recovery" }
                        h2 { "Restore this wallet to continue" }
                        p { "The saved profile still refers to a protected Midnight account, but this app process cannot access its custody root. Restore the original recovery phrase or complete backup before synchronizing, registering DUST, or sending funds." }
                        p { class: "consent-copy", "Do not initialize a replacement root for this funded profile." }
                    }
                } else if observation_only {
                    article { class: "surface-card account-sync-card", role: "status",
                        p { class: "card-eyebrow", "PreProd observation" }
                        h2 { "Balances only" }
                        p { "This recovery profile exposes synchronization and receive addresses only. Sending, DUST registration, proving, and transaction submission are disabled for this slice." }
                    }
                }

                if !send_entry {
                    RecentWalletActivity { account: (*account).clone(), on_select_primary }
                    details { class: "surface-card wallet-address-details",
                        summary { "Receive addresses" }
                        if !protected_account || account.addresses.is_empty() {
                            h2 { "Address unavailable" }
                            p { "Activate and derive this profile's protected Midnight account before sharing a holder-controlled address." }
                        } else {
                            for address in account.addresses.iter() {
                                ReceiveAddress {
                                    key: "{address.kind}",
                                    kind: address.kind.clone(),
                                    value: address.value.clone(),
                                }
                            }
                        }
                    }
                }

                if wallet_write_actions_available(observation_only) {
                    SubmissionRecoveryPane { profile_id: active_profile.id.clone() }
                }
            }
        }
    }
}

fn selected_wallet_network_name(networks: &WalletNetworkListView) -> Option<&str> {
    networks
        .networks
        .iter()
        .find(|network| network.network_id == networks.selected_network_id)
        .map(|network| network.display_name.as_str())
}

fn wallet_send_blocker(
    account: &WalletAccountView,
    observation_only: bool,
    protection_unlocked: bool,
) -> Option<&'static str> {
    if !wallet_write_actions_available(observation_only) {
        Some("Balances and receiving only")
    } else if !protection_unlocked {
        Some("Unlock wallet to send")
    } else if !has_protected_account(account) {
        Some("Finish wallet setup to send")
    } else if !matches!(
        account.source,
        WalletAccountSource::Live | WalletAccountSource::Simulated
    ) || account.sync.state != WalletSyncState::Synced
    {
        Some("Waiting for a wallet update")
    } else {
        None
    }
}

fn wallet_network_status(
    source: WalletAccountSource,
    sync: WalletSyncState,
) -> (&'static str, &'static str) {
    use WalletAccountSource as Source;
    use WalletSyncState as Sync;
    match (source, sync) {
        (Source::Simulated, _) => ("Simulated", "neutral"),
        (Source::Cached, _) => ("Saved data", "warning"),
        (Source::Unavailable, _) | (_, Sync::Unavailable) => ("Unavailable", "critical"),
        (_, Sync::Stalled) => ("Needs attention", "warning"),
        (_, Sync::NeverSynced | Sync::Syncing) => ("Updating", "warning"),
        (Source::Live, Sync::Synced) => ("Up to date", "positive"),
    }
}

#[component]
fn WalletNetworkContext(
    profile: String,
    network: String,
    status: &'static str,
    tone: &'static str,
    open: bool,
    on_toggle: EventHandler<MouseEvent>,
) -> Element {
    rsx! {
        div { class: "page-context wallet-context",
            span { class: "wallet-context__profile", "{profile}" }
            button {
                class: "wallet-context__network",
                r#type: "button",
                "data-network-tone": "{tone}",
                aria_label: "Network details",
                aria_describedby: "wallet-network-summary",
                aria_controls: "wallet-network-details",
                aria_expanded: if open { "true" } else { "false" },
                onclick: on_toggle,
                span { class: "status-dot", aria_hidden: "true" }
                span { id: "wallet-network-summary", "{network} · {status}" }
                span { aria_hidden: "true", if open { "⌃" } else { "⌄" } }
            }
        }
    }
}

#[component]
fn WalletActions(
    on_receive: EventHandler<MouseEvent>,
    on_send: EventHandler<MouseEvent>,
    send_note: Option<&'static str>,
) -> Element {
    rsx! {
        div { class: "wallet-actions",
            button {
                class: if send_note.is_some() { "primary-action" } else { "secondary-action" },
                r#type: "button",
                onclick: on_receive,
                span { class: "wallet-action__icon", aria_hidden: "true", dangerous_inner_html: LUCIDE_RECEIVE }
                "Receive"
            }
            button {
                class: if send_note.is_some() { "secondary-action" } else { "primary-action" },
                r#type: "button",
                aria_describedby: send_note.map(|_| "wallet-send-note"),
                onclick: on_send,
                span { class: "wallet-action__icon", aria_hidden: "true", dangerous_inner_html: LUCIDE_SEND }
                "Send"
            }
            if let Some(note) = send_note {
                span { id: "wallet-send-note", class: "wallet-send-note", "{note}" }
            }
        }
    }
}

fn begin_wallet_network_selection(
    page: &mut AccountPageState,
    network_id: &str,
) -> Option<WalletNetworkListView> {
    let networks = match page {
        AccountPageState::Ready {
            networks,
            busy: None,
            ..
        }
        | AccountPageState::Failed {
            networks: Some(networks),
            ..
        } => networks,
        _ => return None,
    };
    if network_id == networks.selected_network_id
        || !networks
            .networks
            .iter()
            .any(|network| network.network_id == network_id)
    {
        return None;
    }
    let previous_networks = networks.clone();
    *page = AccountPageState::Loading;
    Some(previous_networks)
}

#[component]
fn WalletNetworkPicker(
    networks: WalletNetworkListView,
    disabled: bool,
    observation_only: bool,
    on_network_selected: EventHandler<String>,
) -> Element {
    rsx! {
        label { class: "network-field", "data-ui-primitive": "SegmentedControl",
            span { "Midnight network" }
            select {
                key: "{networks.selected_network_id}",
                value: "{networks.selected_network_id}",
                disabled: disabled || observation_only || networks.networks.len() < 2,
                onchange: move |event| on_network_selected.call(event.value()),
                for network in networks.networks.iter() {
                    option {
                        key: "{network.network_id}",
                        value: "{network.network_id}",
                        selected: network.selected,
                        "{network.display_name}"
                    }
                }
            }
            if observation_only {
                small { "The authenticated deployment fixes this recovered wallet to PreProd." }
            }
        }
    }
}

pub(super) async fn activate_protected_account(
    services: WalletUiServices,
    profile_id: String,
    current: WalletSecurityStatusView,
) -> Result<WalletSecurityStatusView, String> {
    match run_ui_blocking(move || {
        let command = || WalletProfileSecurityCommand {
            profile_id: profile_id.clone(),
        };
        let security = match current.state_name() {
            "Uninitialized" => services
                .initialize_wallet_security()
                .execute(command())
                .map_err(|error| error.to_string())?,
            "Locked" => services
                .unlock_wallet()
                .execute(command())
                .map_err(|error| error.to_string())?,
            "Unlocked" => current,
            _ => return Err("wallet protection is unavailable".to_owned()),
        };
        services
            .derive_wallet_account()
            .execute(DeriveWalletAccountCommand {
                profile_id,
                account_index: 0,
                address_index: 0,
            })
            .map_err(|error| error.to_string())?;
        Ok(security)
    })
    .await
    {
        Ok(result) => result,
        Err(error) => Err(error.to_string()),
    }
}

fn account_activation_operation(status: WalletSecurityStatusView) -> AccountOperation {
    match status.state_name() {
        "Uninitialized" => AccountOperation::Initializing,
        "Locked" => AccountOperation::Unlocking,
        _ => AccountOperation::Deriving,
    }
}

pub(super) fn has_protected_account(account: &WalletAccountView) -> bool {
    account
        .account_id
        .as_deref()
        .is_some_and(|account_id| account_id.starts_with("midnight_account_"))
        && account
            .addresses
            .iter()
            .any(|address| address.kind == "unshielded")
        && account
            .addresses
            .iter()
            .any(|address| address.kind == "shielded")
}

pub(super) const fn wallet_write_actions_available(observation_only: bool) -> bool {
    !observation_only
}

pub(super) fn wallet_account_activation_available(
    observation_only: bool,
    protection_available: bool,
    protection_state: &str,
    protected_account: bool,
    custody_recovery_required: bool,
) -> bool {
    protection_available
        && !custody_recovery_required
        && (!observation_only || protection_state != "Uninitialized")
        && (protection_state != "Unlocked" || !protected_account)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_selection_retires_old_account_actions_before_the_worker_returns() {
        let services = oxid_composition::compose_in_memory();
        let profile_id = services
            .create_wallet_profile()
            .execute(CreateWalletProfileCommand {
                display_name: "Wallet network switch".to_owned(),
            })
            .unwrap()
            .id;
        let networks = services
            .list_wallet_networks()
            .execute(WalletAccountQuery {
                profile_id: profile_id.clone(),
            })
            .unwrap();
        let mut page = AccountPageState::Ready {
            account: Box::new(protected_account_placeholder(&networks).unwrap()),
            networks: networks.clone(),
            security: services
                .get_wallet_security_status()
                .execute(WalletProfileSecurityCommand { profile_id })
                .unwrap(),
            custody_recovery_required: false,
            busy: None,
        };

        assert_eq!(
            begin_wallet_network_selection(&mut page, "preprod"),
            Some(networks),
        );
        assert_eq!(page, AccountPageState::Loading);
        assert!(begin_wallet_network_selection(&mut page, "preprod").is_none());
    }

    #[test]
    fn network_badge_distinguishes_live_updating_saved_and_simulated_sources() {
        use oxid_wallet_application::{WalletAccountSource as Source, WalletSyncState as Sync};

        assert_eq!(
            wallet_network_status(Source::Live, Sync::Synced),
            ("Up to date", "positive")
        );
        assert_eq!(
            wallet_network_status(Source::Live, Sync::Syncing),
            ("Updating", "warning")
        );
        assert_eq!(
            wallet_network_status(Source::Cached, Sync::Synced),
            ("Saved data", "warning")
        );
        assert_eq!(
            wallet_network_status(Source::Unavailable, Sync::Unavailable),
            ("Unavailable", "critical")
        );
        assert_eq!(
            wallet_network_status(Source::Simulated, Sync::Synced),
            ("Simulated", "neutral")
        );
    }

    #[test]
    fn saved_balances_cannot_make_send_look_ready() {
        let networks = WalletNetworkListView {
            selected_network_id: "preprod".to_owned(),
            networks: vec![oxid_wallet_application::WalletNetworkView {
                chain: "midnight".to_owned(),
                network_id: "preprod".to_owned(),
                display_name: "PreProd".to_owned(),
                environment: "test".to_owned(),
                selected: true,
            }],
        };
        let mut account = protected_account_placeholder(&networks).unwrap();
        account.account_id = Some("midnight_account_test".to_owned());
        account.addresses = ["unshielded", "shielded"]
            .map(|kind| oxid_wallet_application::WalletAddressView {
                kind: kind.to_owned(),
                value: "placeholder".to_owned(),
            })
            .into();
        account.source = WalletAccountSource::Cached;
        account.sync.state = WalletSyncState::Synced;

        assert_eq!(
            wallet_send_blocker(&account, false, true),
            Some("Waiting for a wallet update")
        );
        account.source = WalletAccountSource::Live;
        assert_eq!(wallet_send_blocker(&account, false, true), None);
        assert_eq!(
            wallet_send_blocker(&account, false, false),
            Some("Unlock wallet to send")
        );
    }
}
