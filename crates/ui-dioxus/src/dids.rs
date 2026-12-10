// SPDX-License-Identifier: Apache-2.0

use super::*;
use oxid_identity_application::{DidLocalDetails, SaveDidDetailsCommand};

// A freshly funded local wallet can require up to ten minutes before its NIGHT
// grant produces spendable DUST. Keep the user action admitted once and let the
// query-only observation loop cover that maturity window with a small finality
// margin instead of turning normal chain progress into a retry prompt.
const DID_REALM_PREFLIGHT_ATTEMPTS: usize = 360;
const DID_REALM_PREFLIGHT_POLL_INTERVAL: Duration = Duration::from_secs(2);

fn did_realm_prerequisites_ready(realm: &SelectedWalletRealmSyncView) -> bool {
    let account_ready = matches!(
        &realm.account,
        WalletRealmFamilyView::Ready(account)
            if account.source == WalletAccountSource::Live
                && account.sync.state == WalletSyncState::Synced
    );
    let dust_ready = matches!(
        &realm.dust,
        WalletRealmFamilyView::Ready(dust)
            if dust.state == "synced"
                && dust
                    .balance_atomic_units
                    .as_deref()
                    .and_then(|amount| amount.parse::<u128>().ok())
                    .is_some_and(|amount| amount > 0)
    );
    account_ready && dust_ready
}

fn did_realm_preflight_status(realm: &SelectedWalletRealmSyncView) -> String {
    let account = match &realm.account {
        WalletRealmFamilyView::Ready(account) => account.sync.state.as_str(),
        family => family.state_name(),
    };
    let (dust, has_dust, dust_progress) = match &realm.dust {
        WalletRealmFamilyView::Ready(dust) => (
            dust.state.as_str(),
            dust.balance_atomic_units
                .as_deref()
                .and_then(|amount| amount.parse::<u128>().ok())
                .is_some_and(|amount| amount > 0),
            match (dust.current_cursor, dust.target_cursor) {
                (Some(current), Some(target)) => format!(" {current}/{target}"),
                _ => String::new(),
            },
        ),
        family => (family.state_name(), false, String::new()),
    };
    format!(
        "NIGHT account {account}. DUST {dust}{dust_progress}{}.",
        if has_dust {
            " with spendable balance"
        } else if dust == "synced" {
            " while waiting for a spendable balance"
        } else {
            ""
        }
    )
}

async fn await_did_realm_prerequisites(
    services: WalletUiServices,
    profile_id: String,
    mut notice: Signal<Option<String>>,
) -> Result<(), String> {
    let command = SelectedWalletRealmSyncCommand { profile_id };
    let mut last_error = None;
    let mut last_status = None;
    notice.set(Some(
        "Preparing the Midnight wallet: synchronizing NIGHT and DUST automatically.".to_owned(),
    ));
    match run_ui_future(wallet_realm_lifecycle::explicit_retry(
        services.clone(),
        command.clone(),
    ))
    .await
    {
        Ok(Ok(projection)) if did_realm_prerequisites_ready(&projection.view) => return Ok(()),
        Ok(Ok(projection)) => {
            let status = did_realm_preflight_status(&projection.view);
            notice.set(Some(format!(
                "Preparing the Midnight wallet automatically. {status}"
            )));
            last_status = Some(status);
        }
        Ok(Err(error)) => last_error = Some(error),
        Err(error) => last_error = Some(error.to_string()),
    }

    // Action preflight is a command: admit it once. Subsequent observations
    // are queries so a finishing DUST worker can publish `synced` instead of
    // being replaced by another newly admitted synchronization request.
    for _attempt in 0..DID_REALM_PREFLIGHT_ATTEMPTS {
        tokio::time::sleep(DID_REALM_PREFLIGHT_POLL_INTERVAL).await;
        let query = services.get_selected_wallet_realm_sync();
        let query_command = command.clone();
        match run_ui_blocking(move || query.execute(query_command)).await {
            Ok(Ok(projection)) if did_realm_prerequisites_ready(&projection.view) => return Ok(()),
            Ok(Ok(projection)) => {
                let status = did_realm_preflight_status(&projection.view);
                notice.set(Some(format!(
                    "Preparing the Midnight wallet automatically. {status}"
                )));
                last_status = Some(status);
                last_error = None;
            }
            Ok(Err(error)) => last_error = Some(error.to_string()),
            Err(error) => last_error = Some(error.to_string()),
        }
    }
    let detail = last_error.or(last_status).unwrap_or_default();
    Err(
        format!("Wallet readiness timed out before DID publication. {detail}")
            .trim_end()
            .to_owned(),
    )
}

#[derive(Clone, PartialEq)]
enum DidJourney {
    Inventory,
    Create,
    Resolve,
    Detail(String),
}

fn did_deployment_progress_text(
    operation: &oxid_identity_application::DidDeploymentOperation,
) -> String {
    use oxid_identity_application::DidDeploymentFailure;

    let stage = match operation.state() {
        DidDeploymentState::RetryableFailure => match operation.failure() {
            Some(DidDeploymentFailure::ProtectionLocked) => "Unlock the wallet to continue",
            Some(DidDeploymentFailure::LedgerStateConflict) => {
                "DID publication paused due to a ledger state conflict"
            }
            Some(DidDeploymentFailure::AttemptLimitReached) => {
                "DID publication paused after unsuccessful transactions"
            }
            _ => "Waiting to retry publication",
        },
        DidDeploymentState::Submitting | DidDeploymentState::Confirming => {
            "Waiting for Midnight to confirm"
        }
        DidDeploymentState::AwaitingVisibility => "Waiting for the update to appear on Midnight",
        DidDeploymentState::OutcomeUnknown => "Recovering the previous submission",
        DidDeploymentState::Resolving => "Verifying the published DID",
        DidDeploymentState::Ready => "DID published",
        DidDeploymentState::Composing
        | DidDeploymentState::Funding
        | DidDeploymentState::Proving => "Preparing the next DID transaction",
    };
    format!(
        "{stage} ({} finalized, {} observed).",
        operation.receipts().len(),
        operation.observations().len()
    )
}

fn did_method_name(identifier: &str) -> &str {
    identifier
        .rsplit_once('#')
        .map_or(identifier, |(_, fragment)| fragment)
}

fn did_inventory_accessible_label(
    _did: &str,
    status: &str,
    management: &str,
    ordinal: usize,
) -> String {
    format!("Open {status} {management} DID {ordinal} details")
}

fn did_inventory_preview(did: &str) -> String {
    truncate_middle(did, 20, 10)
}

fn did_copy_message(result: Result<(), PublicTextExportError>) -> String {
    match result {
        Ok(()) => "DID copied to the clipboard.".to_owned(),
        Err(PublicTextExportError::Unavailable) => {
            "Clipboard access is unavailable on this device.".to_owned()
        }
        Err(PublicTextExportError::InvalidPublicText) => {
            "This DID cannot be copied because it is invalid.".to_owned()
        }
        Err(PublicTextExportError::Failed) => "The DID could not be copied.".to_owned(),
    }
}

fn copy_public_did(
    exporter: &dyn PublicTextExportPort,
    value: String,
) -> Result<(), PublicTextExportError> {
    PublicDid::new(value).and_then(|did| exporter.copy_did(did))
}

#[component]
fn DidRefreshControl(
    availability: DidRefreshAvailability,
    resolving: bool,
    on_refresh: EventHandler<MouseEvent>,
) -> Element {
    match availability {
        DidRefreshAvailability::Available => {
            let label = if resolving {
                "Refreshing DID…"
            } else {
                "Refresh from Midnight"
            };
            rsx! {
                button {
                    class: "secondary-action",
                    r#type: "button",
                    disabled: resolving,
                    onclick: move |event| on_refresh.call(event),
                    "{label}"
                }
            }
        }
        DidRefreshAvailability::LocalUnpublished => {
            let message = "Saved locally. This managed DID is not published to the selected Midnight network.";
            rsx! { p { class: "form-hint", "{message}" } }
        }
        DidRefreshAvailability::Unknown => {
            let message =
                "Network refresh is unavailable until this DID's publication state is known.";
            rsx! { p { class: "form-hint", "{message}" } }
        }
        DidRefreshAvailability::NotApplicable | DidRefreshAvailability::Unavailable => {
            let message =
                "Network refresh is unavailable for this DID in the selected Midnight network.";
            rsx! { p { class: "form-hint", "{message}" } }
        }
    }
}

fn load_did_page(services: &WalletUiServices, profile_id: &str) -> DidPageState {
    services
        .list_did_records()
        .execute(ListDidRecordsQuery {
            profile_id: profile_id.to_owned(),
        })
        .map_or_else(
            |error| DidPageState::Failed(did_operation_message(error)),
            |records| DidPageState::Ready {
                records,
                resolving: false,
                operation_error: None,
            },
        )
}

#[component]
fn IdentityDetailsFields(
    mut name: Signal<String>,
    mut description: Signal<String>,
    disabled: bool,
) -> Element {
    // Keep the mounted DOM values stable as WebKit emits input events. Reapplying
    // older signal values while typing can overwrite newer keystrokes or composition.
    let (initial_name, initial_description) =
        use_hook(|| (name.peek().clone(), description.peek().clone()));
    rsx! {
        label { r#for: "identity-local-name", "Name" }
        input {
            id: "identity-local-name", r#type: "text", required: true,
            maxlength: DidLocalDetails::MAX_NAME_CHARS as i64,
            disabled, value: "{initial_name}", oninput: move |event| name.set(event.value()),
            placeholder: "Personal",
        }
        label { r#for: "identity-local-description", "Description (optional)" }
        textarea {
            id: "identity-local-description", rows: 2,
            maxlength: DidLocalDetails::MAX_DESCRIPTION_CHARS as i64,
            disabled, value: "{initial_description}", oninput: move |event| description.set(event.value()),
        }
    }
}

async fn save_local_identity_details(
    service: Arc<dyn SaveDidDetailsUseCase>,
    profile_id: String,
    did: String,
    details: DidLocalDetails,
) -> Result<(), &'static str> {
    run_ui_blocking(move || {
        service.execute(SaveDidDetailsCommand {
            profile_id,
            did,
            details,
        })
    })
    .await
    .ok()
    .and_then(Result::ok)
    .ok_or("Couldn’t save identity details. Try again.")
}

async fn name_created_identity(
    service: Arc<dyn SaveDidDetailsUseCase>,
    profile_id: String,
    mut record: DidRecordView,
    details: DidLocalDetails,
) -> (DidRecordView, Option<String>) {
    match save_local_identity_details(
        service,
        profile_id,
        record.document.id.clone(),
        details.clone(),
    )
    .await
    {
        Ok(()) => {
            record.local_details = Some(details);
            (record, None)
        }
        Err(_) => (
            record,
            Some(
                "DID created. Open Edit identity details to save its name and description."
                    .to_owned(),
            ),
        ),
    }
}

#[component]
fn IdentityDetails(
    profile_id: String,
    did: String,
    details: Option<DidLocalDetails>,
    on_saved: EventHandler<DidLocalDetails>,
) -> Element {
    let service = consume_context::<WalletUiServices>().save_did_details;
    let mut editing = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut notice = use_signal(|| None::<&'static str>);
    let mut name = use_signal(String::new);
    let mut description = use_signal(String::new);
    let draft = DidLocalDetails::new(&name.read(), &description.read());
    let saved = details.clone();
    rsx! {
        if editing() {
            div { class: "did-local-details-form",
                IdentityDetailsFields { name, description, disabled: busy() }
                if let Err(message) = draft.as_ref() {
                    if !name.read().is_empty() {
                        p { class: "field-error", "{message}" }
                    }
                }
                div { class: "action-row",
                    button {
                        class: "primary-action", r#type: "button", disabled: busy() || draft.is_err(),
                        onclick: move |_| {
                            if busy() { return; }
                            let Ok(details) = DidLocalDetails::new(&name.peek(), &description.peek()) else { return; };
                            let service = service.clone();
                            let profile_id = profile_id.clone();
                            let did = did.clone();
                            busy.set(true);
                            notice.set(None);
                            spawn(async move {
                                match save_local_identity_details(service, profile_id, did, details.clone()).await {
                                    Ok(()) => {
                                        on_saved.call(details);
                                        editing.set(false);
                                        notice.set(Some("Identity details saved."));
                                    }
                                    Err(message) => notice.set(Some(message)),
                                }
                                busy.set(false);
                            });
                        },
                        "Save details"
                    }
                    button {
                        class: "secondary-action", r#type: "button", disabled: busy(),
                        onclick: move |_| { editing.set(false); notice.set(None); },
                        "Cancel"
                    }
                }
            }
        } else {
            if let Some(details) = details.as_ref() {
                h3 { class: "did-identity-name", "{details.name()}" }
                if let Some(description) = details.description() {
                    p { class: "did-identity-description", "{description}" }
                }
            }
            button {
                class: "text-action did-edit-details", r#type: "button",
                onclick: move |_| {
                    name.set(saved.as_ref().map_or_else(String::new, |details| details.name().to_owned()));
                    description.set(saved.as_ref().and_then(DidLocalDetails::description).unwrap_or_default().to_owned());
                    notice.set(None);
                    editing.set(true);
                },
                "Edit identity details"
            }
        }
        if let Some(message) = notice() {
            p { class: "form-hint", role: "status", "{message}" }
        }
    }
}

#[component]
pub(super) fn DidsPage(
    active_profile: WalletProfileView,
    pending_identity_request: Signal<Option<PendingIdentityRequest>>,
) -> Element {
    let services = consume_context::<WalletUiServices>();
    let mut state = use_signal(|| DidPageState::Loading);
    let mut did_input = use_signal(String::new);
    let mut off_chain = use_signal(|| false);
    let mut identity_name = use_signal(String::new);
    let mut identity_description = use_signal(String::new);
    let mut journey = use_signal(|| DidJourney::Inventory);
    let mut selected_network = use_signal(|| None::<String>);
    let mut did_creation = use_signal(|| DidCreationState::Ready);
    let mut did_creation_notice = use_signal(|| None::<String>);
    let mut pending_deployment =
        use_signal(|| None::<oxid_identity_application::DidDeploymentOperation>);
    let mut did_publication_busy = use_signal(|| false);
    let mut did_publication_notice = use_signal(|| None::<String>);
    let mut did_copy_notice = use_signal(|| None::<String>);
    let mut authentication_input = use_signal(String::new);
    let mut prepared_authentication = use_signal(|| None::<SelfIssuedAuthenticationView>);
    let mut authentication_consent = use_signal(|| false);
    let mut authentication_busy = use_signal(|| false);
    let mut authentication_notice = use_signal(|| None::<String>);
    use_effect(move || {
        let pending = pending_identity_request.read().clone();
        if let Some(request) = pending
            && request.kind == IdentityRequestKind::SelfIssuedAuthentication
        {
            authentication_input.set(request.request_uri);
            prepared_authentication.set(None);
            authentication_consent.set(false);
            authentication_notice.set(Some(
                "Imported login request loaded. Preview it before authenticating.".to_owned(),
            ));
        }
    });
    let profile_id = active_profile.id.clone();
    let load_services = services.clone();
    let load_profile = profile_id.clone();
    use_effect(move || {
        let services = load_services.clone();
        let profile_id = load_profile.clone();
        spawn(async move {
            state.set(
                run_ui_blocking(move || load_did_page(&services, &profile_id))
                    .await
                    .unwrap_or_else(|error| DidPageState::Failed(error.to_string())),
            );
        });
    });
    let network_services = services.clone();
    let network_profile = profile_id.clone();
    use_effect(move || {
        let services = network_services.clone();
        let profile_id = network_profile.clone();
        spawn(async move {
            let network = run_ui_blocking(move || {
                services
                    .list_wallet_networks()
                    .execute(WalletAccountQuery { profile_id })
            })
            .await
            .ok()
            .and_then(Result::ok)
            .map(|networks| networks.selected_network_id);
            selected_network.set(network);
        });
    });
    let progress_service = services.deploy_did();
    let progress_profile = IdentityProfileId::parse(profile_id.clone()).ok();
    use_effect(move || {
        let Some(network) = selected_network
            .read()
            .as_deref()
            .and_then(MidnightNetwork::parse)
        else {
            return;
        };
        let Some(profile) = progress_profile.clone() else {
            return;
        };
        let service = progress_service.clone();
        spawn(async move {
            let progress = run_ui_blocking(move || service.status(&profile, network))
                .await
                .ok()
                .and_then(Result::ok)
                .flatten()
                .filter(|operation| !operation.state().terminal());
            if selected_network.peek().as_deref() == Some(network.as_str()) {
                pending_deployment.set(progress);
            }
        });
    });
    let retained_deployment = pending_deployment.read().clone();
    let create_off_chain = off_chain() && retained_deployment.is_none();
    let create_details = DidLocalDetails::new(&identity_name.read(), &identity_description.read());

    let is_authentication_request = pending_identity_request
        .read()
        .as_ref()
        .is_some_and(|request| request.kind == IdentityRequestKind::SelfIssuedAuthentication);
    let state_snapshot = state.read().clone();
    let active_journey = journey();
    match state_snapshot {
        DidPageState::Loading => rsx! {
            article { class: "empty-state surface-card", role: "status", aria_busy: "true",
                span { class: "loading-mark", aria_hidden: "true" }
                h2 { "Loading identities" }
            }
        },
        DidPageState::Failed(message) => rsx! {
            article { class: "empty-state surface-card", role: "alert",
                "data-ui-primitive": "ErrorState",
                span { class: "empty-state__mark", aria_hidden: "true", "◇" }
                h2 { "DID capability unavailable" }
                p { "{message}" }
                button {
                    class: "secondary-action", r#type: "button",
                    onclick: move |_| {
                        let services = services.clone();
                        let profile_id = profile_id.clone();
                        state.set(DidPageState::Loading);
                        spawn(async move {
                            state.set(
                                run_ui_blocking(move || {
                                    load_did_page(&services, &profile_id)
                                })
                                .await
                                .unwrap_or_else(|error| {
                                    DidPageState::Failed(error.to_string())
                                }),
                            );
                        });
                    },
                    "Retry"
                }
            }
        },
        DidPageState::Ready {
            records,
            resolving,
            operation_error,
        } => {
            let creation = did_creation();
            let creating_did = creation == DidCreationState::Creating;
            let can_resolve = !resolving
                && !creating_did
                && !did_input.read().trim().is_empty()
                && did_input.read().len() <= 8_192;
            let resolve_services = services.clone();
            let resolve_profile = profile_id.clone();
            let retained_records = records.clone();
            let create_services = services.clone();
            let create_profile = profile_id.clone();
            let create_records = records.clone();
            let deploy_services = services.clone();
            let deploy_profile = profile_id.clone();
            let deploy_records = records.clone();
            let deployment_network = selected_network.read().clone();
            let ledger_deployment_available = deployment_network
                .as_deref()
                .and_then(MidnightNetwork::parse)
                .is_some_and(|network| network != MidnightNetwork::Offchain);
            // A saved operation can still reconcile on the node during a prover outage.
            let new_publication_paused = retained_deployment.is_none()
                && try_consume_context::<super::NetworkCompatibilityUi>()
                    .is_some_and(|compatibility| compatibility.write_notice().is_some());
            let publication_service = services.publish_did.clone();
            let publication_profile = profile_id.clone();
            let login_request = services.standalone_self_issued_request();
            let authentication_review_state = prepared_authentication
                .read()
                .as_ref()
                .map_or("idle", |preview| ui::review_state(&preview.state));
            rsx! {
                if active_journey == DidJourney::Create {
                    div { class: "did-journey-header",
                        button {
                            class: "did-back-action",
                            r#type: "button",
                            aria_label: "Back to identities",
                            onclick: move |_| journey.set(DidJourney::Inventory),
                            span { aria_hidden: "true", "‹" }
                        }
                        h2 { "Create a DID" }
                    }
                    article { class: "surface-card did-resolver-card did-task-card",
                        "data-testid": "identity-did-create",
                    IdentityDetailsFields { name: identity_name, description: identity_description, disabled: creation == DidCreationState::Creating }
                    if let Err(message) = create_details.as_ref() {
                        if !identity_name.read().is_empty() {
                            p { class: "field-error", "{message}" }
                        }
                    }
                    label { class: "did-mode-row",
                        span { "Off-chain" }
                        span { class: "form-switch",
                            input {
                                id: "did-off-chain", class: "form-switch__input",
                                r#type: "checkbox", role: "switch", aria_label: "Off-chain",
                                checked: create_off_chain,
                                disabled: creating_did || resolving || retained_deployment.is_some(),
                                onchange: move |event| off_chain.set(event.checked()),
                            }
                            span { aria_hidden: "true" }
                        }
                    }
                    if !create_off_chain {
                        if let Some(network) = deployment_network.as_deref().filter(|_| ledger_deployment_available) {
                            p { class: "form-hint", "Network · {ui::midnight_network(network)}" }
                        } else {
                            p { class: "form-hint", "Select a Midnight network to publish your DID." }
                        }
                    }
                    div { role: "status", aria_live: "polite", aria_atomic: "true",
                        if let Some(message) = did_creation_notice.read().as_deref() {
                            p { class: "form-hint", "{message}" }
                        } else if creation == DidCreationState::Creating {
                            p { class: "form-hint", "Creating DID…" }
                        } else if creation == DidCreationState::AwaitingConfirmation {
                            p { class: "form-hint", "Confirm before another protected DID creation command is sent." }
                        } else if let Some(operation) = retained_deployment.as_ref().filter(|_| creation == DidCreationState::Ready) {
                            p { class: "form-hint", "{did_deployment_progress_text(operation)}" }
                        }
                    }
                    if creation == DidCreationState::Ready && !create_off_chain {
                        button {
                            class: "primary-action", r#type: "button",
                            disabled: resolving || !ledger_deployment_available || new_publication_paused || create_details.is_err(),
                            onclick: move |_| {
                                let Ok(details) = DidLocalDetails::new(&identity_name.peek(), &identity_description.peek()) else { return; };
                                {
                                    let mut creation = did_creation.write();
                                    if !begin_did_creation_value(&mut creation) {
                                        return;
                                    }
                                }
                                did_creation_notice.set(None);
                                let readiness_services = deploy_services.clone();
                                let service = deploy_services.deploy_did();
                                let resolver = deploy_services.resolve_did();
                                let details_service = deploy_services.save_did_details.clone();
                                let profile_id = deploy_profile.clone();
                                let network = deployment_network.clone();
                                let records = deploy_records.clone();
                                spawn(async move {
                                    let Some(network) = network.as_deref().and_then(MidnightNetwork::parse) else {
                                        did_creation.set(DidCreationState::Failed);
                                        did_creation_notice.set(Some("Select a ledger-backed Midnight network before creating this DID.".to_owned()));
                                        return;
                                    };
                                    if network == MidnightNetwork::Offchain {
                                        did_creation.set(DidCreationState::Failed);
                                        did_creation_notice.set(Some("The selected network cannot publish a ledger-backed DID.".to_owned()));
                                        return;
                                    }
                                    if let Err(error) = await_did_realm_prerequisites(
                                        readiness_services,
                                        profile_id.clone(),
                                        did_creation_notice,
                                    )
                                    .await
                                    {
                                        did_creation.set(DidCreationState::Failed);
                                        did_creation_notice.set(Some(error));
                                        return;
                                    }
                                    let Ok(identity_profile_id) = IdentityProfileId::parse(profile_id.clone()) else {
                                        did_creation.set(DidCreationState::Failed);
                                        did_creation_notice.set(Some("The active profile cannot create a ledger-backed DID.".to_owned()));
                                        return;
                                    };
                                    let command = DeployDidCommand {
                                        profile_id: identity_profile_id,
                                        network,
                                        account_index: 0,
                                    };
                                    for _attempt in 0..300 {
                                        let service = service.clone();
                                        let command = command.clone();
                                        match run_ui_future(async move { service.execute(command).await }).await {
                                            Ok(Ok(operation)) if operation.state() == DidDeploymentState::Ready => {
                                                pending_deployment.set(None);
                                                let Some(did) = operation.did().map(|did| did.as_str().to_owned()) else {
                                                    did_creation.set(DidCreationState::Failed);
                                                    did_creation_notice.set(Some("Midnight confirmed the deployment without a resolvable DID.".to_owned()));
                                                    return;
                                                };
                                                let resolver = resolver.clone();
                                                let resolve_profile = profile_id.clone();
                                                let resolve_did = did.clone();
                                                match run_ui_future(async move {
                                                    resolver.execute(ResolveDidCommand {
                                                        profile_id: resolve_profile,
                                                        did: resolve_did,
                                                    }).await
                                                }).await {
                                                    Ok(Ok(record)) => {
                                                        let (record, details_error) = name_created_identity(details_service, profile_id, record, details).await;
                                                        identity_name.set(String::new());
                                                        identity_description.set(String::new());
                                                        let mut updated = records;
                                                        updated.retain(|existing| existing.document.id != record.document.id);
                                                        updated.push(record);
                                                        updated.sort_by(|left, right| left.document.id.cmp(&right.document.id));
                                                        state.set(DidPageState::Ready { records: updated, resolving: false, operation_error: details_error });
                                                        did_creation.set(DidCreationState::Created);
                                                        did_creation_notice.set(Some("Midnight DID published and verified.".to_owned()));
                                                        journey.set(DidJourney::Detail(did));
                                                    }
                                                    Ok(Err(error)) => {
                                                        did_creation.set(DidCreationState::Failed);
                                                        did_creation_notice.set(Some(did_operation_message(error)));
                                                    }
                                                    Err(error) => {
                                                        did_creation.set(DidCreationState::Failed);
                                                        did_creation_notice.set(Some(error.to_string()));
                                                    }
                                                }
                                                return;
                                            }
                                            Ok(Ok(operation)) if operation.state() == DidDeploymentState::RetryableFailure => {
                                                use oxid_identity_application::DidDeploymentFailure;
                                                let failure = operation.failure();
                                                let progress = did_deployment_progress_text(&operation);
                                                pending_deployment.set(Some(operation));
                                                match failure {
                                                    Some(DidDeploymentFailure::AttemptLimitReached) => {
                                                        did_creation.set(DidCreationState::Failed);
                                                        did_creation_notice.set(Some(progress));
                                                        return;
                                                    }
                                                    Some(DidDeploymentFailure::ProtectionLocked | DidDeploymentFailure::LedgerStateConflict) => {
                                                        did_creation.set(DidCreationState::Ready);
                                                        did_creation_notice.set(Some(progress));
                                                        return;
                                                    }
                                                    _ => {
                                                        did_creation_notice.set(Some(progress));
                                                    }
                                                }
                                            }
                                            Ok(Ok(operation)) => {
                                                did_creation_notice.set(Some(did_deployment_progress_text(&operation)));
                                                pending_deployment.set(Some(operation));
                                            }
                                            Ok(Err(error)) => {
                                                did_creation.set(DidCreationState::Failed);
                                                did_creation_notice.set(Some(error.to_string()));
                                                return;
                                            }
                                            Err(error) => {
                                                did_creation.set(DidCreationState::Failed);
                                                did_creation_notice.set(Some(error.to_string()));
                                                return;
                                            }
                                        }
                                        tokio::time::sleep(Duration::from_secs(2)).await;
                                    }
                                    did_creation.set(DidCreationState::Failed);
                                    did_creation_notice.set(Some("Midnight DID deployment did not finish within ten minutes. Progress was retained for a safe retry.".to_owned()));
                                });
                            },
                            if retained_deployment.is_some() { "Continue DID publication" } else { "Create DID" }
                        }
                    } else if creation == DidCreationState::Ready && create_off_chain {
                        button {
                            class: "primary-action", r#type: "button", disabled: resolving || create_details.is_err(),
                            onclick: move |_| {
                                let Ok(details) = DidLocalDetails::new(&identity_name.peek(), &identity_description.peek()) else { return; };
                                {
                                    let mut creation = did_creation.write();
                                    if !begin_did_creation_value(&mut creation) {
                                        return;
                                    }
                                }
                                did_creation_notice.set(None);
                                let service = create_services.create_did();
                                let details_service = create_services.save_did_details.clone();
                                let diagnostic_events = create_services.diagnostic_events();
                                let profile_id = create_profile.clone();
                                let records = create_records.clone();
                                spawn(async move {
                                    let create_profile = profile_id.clone();
                                    let result = run_ui_blocking(move || {
                                        service.execute(CreateDidCommand {
                                            profile_id: create_profile,
                                            network: "offchain".to_owned(),
                                        })
                                    })
                                    .await;
                                    match result {
                                        Ok(Ok(record)) => {
                                            diagnostic_events.record(
                                                DiagnosticCode::IdentityOffchainDidCreationSucceeded,
                                                DiagnosticSeverity::Info,
                                            );
                                            let (record, details_error) = name_created_identity(details_service, profile_id, record, details).await;
                                            let created_did = record.document.id.clone();
                                            identity_name.set(String::new());
                                            identity_description.set(String::new());
                                            let mut updated = records;
                                            updated.retain(|existing| existing.document.id != record.document.id);
                                            updated.push(record);
                                            updated.sort_by(|left, right| left.document.id.cmp(&right.document.id));
                                            state.set(DidPageState::Ready { records: updated, resolving: false, operation_error: details_error });
                                            did_creation.set(DidCreationState::Created);
                                            did_creation_notice.set(Some("DID created.".to_owned()));
                                            journey.set(DidJourney::Detail(created_did));
                                        }
                                        Ok(Err(error)) => {
                                            diagnostic_events.record(
                                                DiagnosticCode::IdentityOffchainDidCreationFailed,
                                                DiagnosticSeverity::Warning,
                                            );
                                            did_creation.set(DidCreationState::Failed);
                                            did_creation_notice.set(Some(did_operation_message(error)));
                                        }
                                        Err(error) => {
                                            diagnostic_events.record(
                                                DiagnosticCode::IdentityOffchainDidCreationFailed,
                                                DiagnosticSeverity::Warning,
                                            );
                                            did_creation.set(DidCreationState::Failed);
                                            did_creation_notice.set(Some(error.to_string()));
                                        }
                                    }
                                });
                            },
                            "Create DID"
                        }
                    } else if creation == DidCreationState::AwaitingConfirmation {
                        div { class: "action-row",
                            button {
                                class: "primary-action", r#type: "button",
                                onclick: move |_| {
                                    let mut creation = did_creation.write();
                                    if confirm_another_did_creation_value(&mut creation) {
                                        did_creation_notice.set(Some("Ready to create another DID.".to_owned()));
                                    }
                                },
                                "Confirm create another DID"
                            }
                            button {
                                class: "secondary-action", r#type: "button",
                                onclick: move |_| {
                                    did_creation.set(DidCreationState::Created);
                                    did_creation_notice.set(Some("No additional DID creation command was sent.".to_owned()));
                                },
                                "Cancel"
                            }
                        }
                    } else if creation != DidCreationState::Creating {
                        button {
                            class: "secondary-action", r#type: "button",
                            onclick: move |_| {
                                let mut creation = did_creation.write();
                                if arm_another_did_creation_value(&mut creation) {
                                    did_creation_notice.set(None);
                                }
                            },
                            if creation == DidCreationState::Failed { "Retry DID creation" } else { "Create another DID" }
                        }
                    }
                    }
                }
                if is_authentication_request {
                    article { class: "surface-card did-resolver-card",
                        "data-testid": "identity-siop-review",
                        "data-review-state": "{authentication_review_state}",
                    p { class: "card-eyebrow", "SIOPv2 draft 13" }
                    h2 { "Authenticate with a DID" }
                    p { class: "form-hint", "Preview the verifier and purpose before consent. This flow proves control of a managed DID; it does not disclose a credential. Nonce, state, and the signed ID token remain inside the protocol adapter." }
                    label { r#for: "self-issued-authentication-request", "Authentication request URI" }
                    textarea {
                        id: "self-issued-authentication-request",
                        maxlength: 32768,
                        rows: 4,
                        autocomplete: "off",
                        spellcheck: false,
                        value: "{authentication_input}",
                        oninput: move |event| authentication_input.set(event.value()),
                    }
                    if let Some(request) = login_request {
                        button {
                            class: "secondary-action",
                            r#type: "button",
                            disabled: authentication_busy(),
                            onclick: move |_| {
                                authentication_input.set(request.clone());
                                prepared_authentication.set(None);
                                authentication_consent.set(false);
                                authentication_notice.set(Some("Login request loaded. Preview it before authenticating.".to_owned()));
                            },
                            "Use login request"
                        }
                    }
                    button {
                        class: "primary-action",
                        r#type: "button",
                        disabled: authentication_busy() || authentication_input.read().trim().is_empty(),
                        onclick: {
                            let service = services.prepare_self_issued_authentication();
                            let profile_id = profile_id.clone();
                            move |_| {
                                let service = service.clone();
                                let profile_id = profile_id.clone();
                                let request = authentication_input.read().trim().to_owned();
                                authentication_busy.set(true);
                                authentication_notice.set(None);
                                spawn(async move {
                                    match run_ui_future(async move {
                                        service.execute(PrepareSelfIssuedAuthenticationCommand { profile_id, request }).await
                                    })
                                    .await
                                    {
                                        Ok(Ok(preview)) => {
                                            prepared_authentication.set(Some(preview));
                                            authentication_consent.set(false);
                                            authentication_notice.set(Some("Login preview ready. Review the verifier and purpose before consenting.".to_owned()));
                                        }
                                        Ok(Err(error)) => {
                                            prepared_authentication.set(None);
                                            authentication_notice.set(Some(self_issued_authentication_message(error)));
                                        }
                                        Err(error) => {
                                            prepared_authentication.set(None);
                                            authentication_notice.set(Some(error.to_string()));
                                        }
                                    }
                                    authentication_busy.set(false);
                                });
                            }
                        },
                        if authentication_busy() { "Checking request…" } else { "Preview login request" }
                    }
                    if let Some(preview) = prepared_authentication.read().clone() {
                        div { class: "credential-review-surface",
                            div { class: "consent-preview__heading",
                                h3 { "DID authentication preview" }
                                span { class: "status-pill", "{ui::protocol_state(&preview.state)}" }
                            }
                            if preview.state == "awaiting_consent" {
                                p { class: "privacy-consent-exemption", "Details shown for authorization." }
                                ol { class: "consent-questions", aria_label: "DID authentication consent questions",
                                    li { class: "consent-question",
                                        p { class: "card-eyebrow", "Who" }
                                        h4 { "Who is asking?" }
                                        code { title: "{preview.verifier}", "{preview.verifier}" }
                                        div { class: "consent-trust",
                                            span { class: "status-pill warning", "Unverified endpoint" }
                                            p { "This development profile has no production trust-registry or verified-domain signal." }
                                        }
                                    }
                                    li { class: "consent-question",
                                        p { class: "card-eyebrow", "What" }
                                        h4 { "What will you prove?" }
                                        p { "Control of the selected managed DID. No credential or document claims will be disclosed." }
                                    }
                                    li { class: "consent-question",
                                        p { class: "card-eyebrow", "From" }
                                        h4 { "Which identity?" }
                                        if let Some((holder_did, _)) = active_managed_authentication_method(&records) {
                                            code { title: "{holder_did}", "{holder_did}" }
                                            p { class: "form-hint", "A protected authentication method stays inside wallet custody." }
                                        } else {
                                            p { class: "field-error", role: "alert", "Create an active managed DID before authenticating." }
                                        }
                                    }
                                    li { class: "consent-question",
                                        p { class: "card-eyebrow", "Why" }
                                        h4 { "Why is it requested?" }
                                        p { "{preview.purpose}" }
                                    }
                                }
                                label { class: "confirmation-check",
                                    input {
                                        id: "self-issued-authentication-consent",
                                        r#type: "checkbox",
                                        aria_label: "Consent to DID authentication",
                                        disabled: active_managed_authentication_method(&records).is_none(),
                                        checked: authentication_consent(),
                                        onchange: move |event| authentication_consent.set(event.checked()),
                                    }
                                    span { "I reviewed this verifier and consent to authenticate with my active managed DID." }
                                }
                                div { class: "action-row",
                                    button {
                                        class: "primary-action",
                                        r#type: "button",
                                        disabled: authentication_busy() || !authentication_consent(),
                                        onclick: {
                                            let service = services.accept_self_issued_authentication();
                                            let profile_id = profile_id.clone();
                                            let authentication_id = preview.id.clone();
                                            let records = records.clone();
                                            move |_| {
                                                let Some((holder_did, method_id)) = active_managed_authentication_method(&records) else {
                                                    authentication_notice.set(Some("Create an active managed DID before authenticating.".to_owned()));
                                                    return;
                                                };
                                                let service = service.clone();
                                                let profile_id = profile_id.clone();
                                                let authentication_id = authentication_id.clone();
                                                authentication_busy.set(true);
                                                authentication_notice.set(None);
                                                spawn(async move {
                                                    match run_ui_future(async move {
                                                        service.execute(AcceptSelfIssuedAuthenticationCommand {
                                                            profile_id,
                                                            authentication_id,
                                                            holder_did,
                                                            method_id,
                                                            confirmed: true,
                                                            intent: "ACCEPT_SELF_ISSUED_AUTHENTICATION".to_owned(),
                                                        }).await
                                                    })
                                                    .await
                                                    {
                                                        Ok(Ok(result)) => {
                                                            prepared_authentication.set(Some(result));
                                                            authentication_notice.set(Some("DID authentication succeeded and the standalone verifier independently validated the proof.".to_owned()));
                                                        }
                                                        Ok(Err(error)) => authentication_notice.set(Some(self_issued_authentication_message(error))),
                                                        Err(error) => authentication_notice.set(Some(error.to_string())),
                                                    }
                                                    authentication_busy.set(false);
                                                });
                                            }
                                        },
                                        if authentication_busy() { "Authenticating…" } else { "Authenticate with DID" }
                                    }
                                    button {
                                        class: "secondary-action",
                                        r#type: "button",
                                        disabled: authentication_busy(),
                                        onclick: {
                                            let service = services.refuse_self_issued_authentication();
                                            let profile_id = profile_id.clone();
                                            let authentication_id = preview.id.clone();
                                            move |_| {
                                                let service = service.clone();
                                                let profile_id = profile_id.clone();
                                                let authentication_id = authentication_id.clone();
                                                authentication_busy.set(true);
                                                authentication_notice.set(None);
                                                spawn(async move {
                                                    let result = run_ui_blocking(move || {
                                                        service.execute(RefuseSelfIssuedAuthenticationCommand {
                                                            profile_id,
                                                            authentication_id,
                                                        })
                                                    })
                                                    .await;
                                                    match result {
                                                        Ok(Ok(result)) => {
                                                            prepared_authentication.set(Some(result));
                                                            authentication_consent.set(false);
                                                            authentication_notice.set(Some("Login request refused; ephemeral protocol secrets were discarded.".to_owned()));
                                                        }
                                                        Ok(Err(error)) => authentication_notice.set(Some(self_issued_authentication_message(error))),
                                                        Err(error) => authentication_notice.set(Some(error.to_string())),
                                                    }
                                                    authentication_busy.set(false);
                                                });
                                            }
                                        },
                                        "Refuse login"
                                    }
                                }
                            }
                        }
                    }
                    if let Some(message) = authentication_notice.read().as_deref() {
                        p { class: "form-hint", role: "status", "{message}" }
                    }
                }
                }
                if active_journey == DidJourney::Resolve {
                    div { class: "did-journey-header",
                        button {
                            class: "did-back-action",
                            r#type: "button",
                            aria_label: "Back to identities",
                            onclick: move |_| journey.set(DidJourney::Inventory),
                            span { aria_hidden: "true", "‹" }
                        }
                        h2 { "Resolve a DID" }
                    }
                    article { class: "surface-card did-resolver-card did-task-card",
                        "data-testid": "identity-did-resolve",
                    p { class: "form-hint", "Save a public DID to this profile without taking control of it." }
                    label { r#for: "did-identifier", "Midnight DID" }
                    input {
                        id: "did-identifier", r#type: "text", maxlength: 8192,
                        autocomplete: "off", spellcheck: false,
                        value: "{did_input}",
                        oninput: move |event| did_input.set(event.value()),
                    }
                    button {
                        class: "primary-action", r#type: "button", disabled: !can_resolve,
                        onclick: move |_| {
                            state.set(DidPageState::Ready { records: retained_records.clone(), resolving: true, operation_error: None });
                            let service = resolve_services.resolve_did();
                            let diagnostic_events = resolve_services.diagnostic_events();
                            let profile_id = resolve_profile.clone();
                            let did = did_input.read().trim().to_owned();
                            let is_offchain = did.starts_with("did:midnight:offchain:");
                            let mut records = retained_records.clone();
                            spawn(async move {
                                match run_ui_future(async move {
                                    service.execute(ResolveDidCommand { profile_id, did }).await
                                })
                                .await
                                {
                                    Ok(Ok(record)) => {
                                        if is_offchain {
                                            diagnostic_events.record(
                                                DiagnosticCode::IdentityOffchainDidResolutionSucceeded,
                                                DiagnosticSeverity::Info,
                                            );
                                        }
                                        let resolved_did = record.document.id.clone();
                                        records.retain(|existing| existing.document.id != record.document.id);
                                        records.push(record);
                                        records.sort_by(|left, right| left.document.id.cmp(&right.document.id));
                                        state.set(DidPageState::Ready { records, resolving: false, operation_error: None });
                                        journey.set(DidJourney::Detail(resolved_did));
                                    }
                                    Ok(Err(error)) => {
                                        if is_offchain {
                                            diagnostic_events.record(
                                                DiagnosticCode::IdentityOffchainDidResolutionFailed,
                                                DiagnosticSeverity::Warning,
                                            );
                                        }
                                        state.set(DidPageState::Ready { records, resolving: false, operation_error: Some(did_operation_message(error)) });
                                    }
                                    Err(error) => {
                                        if is_offchain {
                                            diagnostic_events.record(
                                                DiagnosticCode::IdentityOffchainDidResolutionFailed,
                                                DiagnosticSeverity::Warning,
                                            );
                                        }
                                        state.set(DidPageState::Ready { records, resolving: false, operation_error: Some(error.to_string()) });
                                    }
                                }
                            });
                        },
                        if resolving { "Resolving DID…" } else { "Resolve DID" }
                    }
                    if let Some(error) = operation_error.as_deref() {
                        p { class: "field-error", role: "alert", "{error}" }
                    }
                    details { class: "did-development-tools",
                        summary { "Development example" }
                        button {
                            class: "secondary-action", r#type: "button", disabled: resolving || creating_did,
                            onclick: move |_| did_input.set(STANDALONE_DID_FIXTURE.to_owned()),
                            "Load example DID"
                        }
                    }
                }
                }
                if active_journey == DidJourney::Inventory {
                    div { class: "did-inventory-actions",
                        button {
                            class: "primary-action",
                            r#type: "button",
                            onclick: move |_| {
                                off_chain.set(false);
                                journey.set(DidJourney::Create);
                            },
                            if retained_deployment.is_some() { "Resume DID publication" } else { "Create a DID" }
                        }
                        button {
                            class: "secondary-action",
                            r#type: "button",
                            onclick: move |_| journey.set(DidJourney::Resolve),
                            "Resolve a DID"
                        }
                    }
                    if records.is_empty() {
                        IdentityEmptyState {
                            title: "No identities yet".to_owned(),
                            description: "Create your own DID or look up a public one.".to_owned(),
                        }
                    } else {
                        section { class: "did-inventory", aria_label: "Saved decentralized identifiers",
                            "data-testid": "identity-did-inventory",
                            for (index, record) in records.clone().into_iter().enumerate() {
                                {
                                    let ordinal = index + 1;
                                    let did = record.document.id.clone();
                                    let source = ui::did_source(&record.source);
                                    let management = did_record_management_label(
                                        &record.source,
                                        &record.managed_method_ids,
                                    );
                                    let status = if record.document_metadata.deactivated == Some(true) {
                                        "Deactivated"
                                    } else if record.managed_method_ids.is_empty() {
                                        "Observed"
                                    } else {
                                        "Active"
                                    };
                                    let status_class = if status == "Active" {
                                        "did-inventory-card__status is-active"
                                    } else {
                                        "did-inventory-card__status"
                                    };
                                    let accessible_label = record.local_details.as_ref().map_or_else(
                                        || did_inventory_accessible_label(&did, status, management, ordinal),
                                        |details| format!("Open {} · {status} {management}", details.name()),
                                    );
                                    rsx! {
                                        button {
                                            class: "did-inventory-card",
                                            key: "{did}",
                                            "data-testid": "identity-did-item-{index}",
                                            "data-ui-primitive": "IdentityCard",
                                            r#type: "button",
                                            aria_label: "{accessible_label}",
                                            onclick: {
                                                let did = did.clone();
                                                move |_| {
                                                    did_copy_notice.set(None);
                                                    journey.set(DidJourney::Detail(did.clone()));
                                                }
                                            },
                                            span { class: "did-inventory-card__mark", aria_hidden: "true" }
                                            span { class: "did-inventory-card__body",
                                                span { class: "did-inventory-card__topline",
                                                    if let Some(details) = record.local_details.as_ref() {
                                                        span { class: "did-identity-name", "{details.name()}" }
                                                    } else {
                                                        span { class: "did-inventory-card__did", title: "{did}", "{did_inventory_preview(&did)}" }
                                                    }
                                                    span { class: "{status_class}", "{status}" }
                                                }
                                                span { class: "did-inventory-card__context", "{ui::midnight_network(&record.document.network)} · {source} · {management}" }
                                                span { class: "did-inventory-card__facts",
                                                    span { "{record.document.verification_methods.len()} methods" }
                                                    span { "{record.document.services.len()} services" }
                                                    span { "{record.document.also_known_as.len()} aliases" }
                                                }
                                            }
                                            span { class: "did-inventory-card__chevron", aria_hidden: "true", "›" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                } else if let DidJourney::Detail(selected_did) = active_journey.clone() {
                    if let Some(record) = records.iter().find(|record| record.document.id == selected_did).cloned() {
                        {
                            let did = record.document.id.clone();
                            let managed_did = did.clone();
                            let refresh_did = did.clone();
                            let refresh_profile = profile_id.clone();
                            let refresh_services = services.clone();
                            let forget_did = did.clone();
                            let forget_profile = profile_id.clone();
                            let forget_services = services.clone();
                            let retained_for_update = records.clone();
                            let retained_for_forget = records.clone();
                            let update_records = records.clone();
                            let publication_did = did.clone();
                            let copy_did = did.clone();
                            let copy_exporter = services.public_text_exporter();
                            let source = ui::did_source(&record.source);
                            let management = did_record_management_label(&record.source, &record.managed_method_ids);
                            let version = record.document_metadata.version_id.clone().unwrap_or_else(|| "Unversioned".to_owned());
                            let updated = record.document_metadata.updated.clone().unwrap_or_else(|| "No update timestamp".to_owned());
                            let is_managed = !record.managed_method_ids.is_empty();
                            let is_deactivated = record.document_metadata.deactivated == Some(true);
                            let is_offchain = record.document.network == "offchain";
                            let metadata_did = did.clone();
                            rsx! {
                                div { class: "did-journey-header",
                                    button {
                                        class: "did-back-action",
                                        r#type: "button",
                                        aria_label: "Back to identities",
                                        onclick: move |_| journey.set(DidJourney::Inventory),
                                        span { aria_hidden: "true", "‹" }
                                    }
                                    h2 { "DID details" }
                                }
                                article { class: "surface-card did-detail-hero",
                                    "data-testid": "identity-did-detail",
                                    "data-ui-primitive": "IdentityDetail",
                                    IdentityDetails {
                                        key: "{did}",
                                        profile_id: profile_id.clone(),
                                        did: did.clone(),
                                        details: record.local_details.clone(),
                                        on_saved: move |details| {
                                            if let DidPageState::Ready { records, .. } = &mut *state.write() {
                                                if let Some(record) = records.iter_mut().find(|record| record.document.id == metadata_did) {
                                                    record.local_details = Some(details);
                                                }
                                            }
                                        },
                                    }
                                    div { class: "did-detail-hero__status",
                                        span { class: if is_deactivated { "status-pill" } else if is_managed { "status-pill success" } else { "status-pill" },
                                            if is_deactivated { "Deactivated" } else if is_managed { "Managed" } else { "Observed" }
                                        }
                                        span { "{ui::midnight_network(&record.document.network)} · {source}" }
                                    }
                                    code { class: "did-detail-hero__identifier", title: "{did}",
                                        if is_offchain { "{did_inventory_preview(&did)}" } else { "{did}" }
                                    }
                                    button {
                                        class: "secondary-action did-copy-action",
                                        r#type: "button",
                                        aria_label: "Copy DID",
                                        onclick: move |_| {
                                            let exporter = copy_exporter.clone();
                                            let value = copy_did.clone();
                                            spawn(async move {
                                                let result = run_ui_blocking(move || {
                                                    copy_public_did(exporter.as_ref(), value)
                                                })
                                                .await
                                                .unwrap_or(Err(PublicTextExportError::Failed));
                                                did_copy_notice.set(Some(did_copy_message(result)));
                                            });
                                        },
                                        "Copy DID"
                                    }
                                    if let Some(notice) = did_copy_notice.read().as_ref() {
                                        p { class: "form-hint", role: "status", aria_live: "polite", "{notice}" }
                                    }
                                    if is_offchain {
                                        details { class: "did-record-metadata",
                                            summary { "Full DID" }
                                            code { class: "did-detail-hero__identifier", "{did}" }
                                        }
                                    }
                                    details { class: "did-record-metadata",
                                        summary { "Document metadata" }
                                        p { "{management}" }
                                        dl { class: "did-detail-facts",
                                            div { dt { "Version" } dd { "{version}" } }
                                            div { dt { "Updated" } dd { "{updated}" } }
                                        }
                                    }
                                    if is_offchain {
                                        p { class: "form-hint", "Off-chain DID · resolved on this device." }
                                    } else {
                                        DidRefreshControl {
                                            availability: record.refresh_availability,
                                            resolving,
                                            on_refresh: move |_| {
                                            let service = refresh_services.resolve_did();
                                            let profile_id = refresh_profile.clone();
                                            let did = refresh_did.clone();
                                            let target = did.clone();
                                            let mut next = update_records.clone();
                                            state.set(DidPageState::Ready { records: next.clone(), resolving: true, operation_error: None });
                                            spawn(async move {
                                                match run_ui_future(async move {
                                                    service.execute(ResolveDidCommand { profile_id, did }).await
                                                }).await {
                                                    Ok(Ok(updated)) => {
                                                        next.retain(|entry| entry.document.id != target);
                                                        next.push(updated);
                                                        next.sort_by(|left, right| left.document.id.cmp(&right.document.id));
                                                        state.set(DidPageState::Ready { records: next, resolving: false, operation_error: None });
                                                    }
                                                    Ok(Err(error)) => state.set(DidPageState::Ready { records: next, resolving: false, operation_error: Some(did_operation_message(error)) }),
                                                    Err(error) => state.set(DidPageState::Ready { records: next, resolving: false, operation_error: Some(error.to_string()) }),
                                                }
                                            });
                                            }
                                        }
                                    }
                                    if let Some(error) = operation_error.clone() {
                                        p { class: "field-error", role: "alert", "{error}" }
                                    }
                                }
                                section { class: "did-detail-sections", aria_label: "DID document details",
                                    article { class: "surface-card did-detail-section",
                                        div { class: "did-detail-section__heading",
                                            h2 { "Verification methods" }
                                            span { class: "status-pill", "{record.document.verification_methods.len()}" }
                                        }
                                        if record.document.verification_methods.is_empty() {
                                            p { "No verification methods are published." }
                                        } else {
                                            ul { class: "did-detail-list",
                                                for method in record.document.verification_methods.clone() {
                                                    li { key: "{method.id}",
                                                        span {
                                                            strong { "{did_method_name(&method.id)}" }
                                                            small { "{ui::key_curve(&method.public_key_jwk.curve)} · {method.public_key_jwk.key_type}" }
                                                        }
                                                        if record.managed_method_ids.contains(&method.id) {
                                                            span { class: "status-pill success", "Protected" }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    article { class: "surface-card did-detail-section",
                                        div { class: "did-detail-section__heading",
                                            h2 { "Services" }
                                            span { class: "status-pill", "{record.document.services.len()}" }
                                        }
                                        if record.document.services.is_empty() {
                                            p { "No service endpoints are published." }
                                        } else {
                                            ul { class: "did-detail-list",
                                                for service in record.document.services.clone() {
                                                    li { key: "{service.id}",
                                                        span {
                                                            strong { "{did_method_name(&service.id)}" }
                                                            small { {service.types.join(", ")} }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    article { class: "surface-card did-detail-section",
                                        div { class: "did-detail-section__heading",
                                            h2 { "Also known as" }
                                            span { class: "status-pill", "{record.document.also_known_as.len()}" }
                                        }
                                        if record.document.also_known_as.is_empty() {
                                            p { "No aliases are published." }
                                        } else {
                                            ul { class: "did-detail-list",
                                                for alias in record.document.also_known_as.clone() {
                                                    li { key: "{alias}", code { class: "privacy-value", "{alias}" } }
                                                }
                                            }
                                        }
                                    }
                                }
                                if is_managed && !is_offchain {
                                    ManagedDidControls {
                                        profile_id: profile_id.clone(),
                                        record: record.clone(),
                                        on_record: move |result: Result<DidRecordView, String>| {
                                            match result {
                                                Ok(updated) => {
                                                    let mut next = retained_for_update.clone();
                                                    next.retain(|entry| entry.document.id != managed_did);
                                                    next.push(updated);
                                                    next.sort_by(|left, right| left.document.id.cmp(&right.document.id));
                                                    state.set(DidPageState::Ready { records: next, resolving: false, operation_error: None });
                                                }
                                                Err(message) => state.set(DidPageState::Ready { records: retained_for_update.clone(), resolving: false, operation_error: Some(message) }),
                                            }
                                        }
                                    }
                                }
                                if is_managed && is_offchain {
                                    p { class: "form-hint", "Off-chain identities cannot be updated or deactivated in place. Create a new identity when its public state must change." }
                                }
                                if let Some(service) = publication_service.clone() && is_managed && !is_deactivated && !is_offchain {
                                    details { class: "did-development-tools",
                                        summary { "Development sharing" }
                                        p { class: "form-hint", "Share this public DID document with the configured test issuer. Private keys and credentials stay in the wallet." }
                                        button {
                                            class: "secondary-action",
                                            r#type: "button",
                                            disabled: did_publication_busy(),
                                            onclick: move |_| {
                                                if did_publication_busy() { return; }
                                                did_publication_busy.set(true);
                                                did_publication_notice.set(None);
                                                let service = service.clone();
                                                let profile_id = publication_profile.clone();
                                                let did = publication_did.clone();
                                                spawn(async move {
                                                    let result = run_ui_future(async move {
                                                        service.execute(PublishDidCommand {
                                                            profile_id,
                                                            did,
                                                            confirmed: true,
                                                            intent: PUBLISH_DID_TO_TEST_ISSUER_INTENT.to_owned(),
                                                        }).await
                                                    }).await;
                                                    did_publication_busy.set(false);
                                                    match result {
                                                        Ok(Ok(())) => did_publication_notice.set(Some("Public DID document shared with the configured test issuer.".to_owned())),
                                                        Ok(Err(error)) => did_publication_notice.set(Some(did_operation_message(error))),
                                                        Err(error) => did_publication_notice.set(Some(error.to_string())),
                                                    }
                                                });
                                            },
                                            if did_publication_busy() { "Sharing DID…" } else { "Share with test issuer" }
                                        }
                                        if let Some(message) = did_publication_notice.read().as_deref() {
                                            p { class: "form-hint", role: "status", aria_live: "polite", "{message}" }
                                        }
                                    }
                                }
                                details { class: "did-danger-zone",
                                    summary { "Remove from this profile" }
                                    p { class: "form-hint", if is_offchain { "This removes the saved record from this profile. Copies of the self-contained public identifier remain resolvable." } else { "This removes the saved record from this profile. It does not remove the public DID document from Midnight." } }
                                    button {
                                        class: "danger-action", r#type: "button",
                                        aria_label: "Forget saved DID {did}",
                                        onclick: move |_| {
                                            let service = forget_services.forget_did();
                                            let profile_id = forget_profile.clone();
                                            let did = forget_did.clone();
                                            let target = did.clone();
                                            let records = retained_for_forget.clone();
                                            state.set(DidPageState::Ready { records: records.clone(), resolving: true, operation_error: None });
                                            spawn(async move {
                                                let result = run_ui_blocking(move || service.execute(DidRecordQuery { profile_id, did })).await;
                                                match result {
                                                    Ok(Ok(())) => {
                                                        state.set(DidPageState::Ready {
                                                            records: records.iter().filter(|record| record.document.id != target).cloned().collect(),
                                                            resolving: false,
                                                            operation_error: None,
                                                        });
                                                        journey.set(DidJourney::Inventory);
                                                    }
                                                    Ok(Err(error)) => state.set(DidPageState::Ready { records, resolving: false, operation_error: Some(did_operation_message(error)) }),
                                                    Err(error) => state.set(DidPageState::Ready { records, resolving: false, operation_error: Some(error.to_string()) }),
                                                }
                                            });
                                        },
                                        "Forget from profile"
                                    }
                                }
                            }
                        }
                    } else {
                        article { class: "empty-state surface-card", role: "alert",
                            h2 { "Identity no longer available" }
                            p { "Return to the identity list and choose another DID." }
                            button { class: "secondary-action", r#type: "button", onclick: move |_| journey.set(DidJourney::Inventory), "Back to identities" }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DidRefreshControl, copy_public_did, did_inventory_accessible_label, did_inventory_preview,
        did_method_name, did_realm_preflight_status, did_realm_prerequisites_ready,
    };
    use dioxus::{
        dioxus_core::{AttributeValue, Mutation},
        prelude::*,
    };
    use oxid_identity_application::DidRefreshAvailability;
    use oxid_platform_ports::{
        PublicDid, PublicReceiveAddress, PublicTextExportError, PublicTextExportPort,
    };
    use oxid_wallet_application::{
        SelectedWalletRealmSyncView, WalletAccountSource, WalletAccountView, WalletDustSyncView,
        WalletRealmFamilyView, WalletSyncState, WalletSyncStatusView,
    };
    use std::sync::Mutex;

    #[derive(Default)]
    struct RecordingExporter {
        copied_dids: Mutex<Vec<String>>,
    }

    impl PublicTextExportPort for RecordingExporter {
        fn copy_did(&self, did: PublicDid) -> Result<(), PublicTextExportError> {
            self.copied_dids
                .lock()
                .expect("recording lock")
                .push(did.as_str().to_owned());
            Ok(())
        }

        fn copy_receive_address(
            &self,
            _address: PublicReceiveAddress,
        ) -> Result<(), PublicTextExportError> {
            unreachable!("DID copy must not use the receive-address boundary")
        }

        fn share_receive_address(
            &self,
            _address: PublicReceiveAddress,
        ) -> Result<(), PublicTextExportError> {
            unreachable!("DID copy must not use the share boundary")
        }
    }

    #[derive(Clone, PartialEq, Props)]
    struct RefreshHarnessProps {
        availability: DidRefreshAvailability,
        resolving: bool,
    }

    fn refresh_harness(props: RefreshHarnessProps) -> Element {
        rsx! {
            DidRefreshControl {
                availability: props.availability,
                resolving: props.resolving,
                on_refresh: move |_| {}
            }
        }
    }

    fn rendered_refresh(
        availability: DidRefreshAvailability,
        resolving: bool,
    ) -> (Vec<String>, bool, bool) {
        let mut dom = VirtualDom::new_with_props(
            refresh_harness,
            RefreshHarnessProps {
                availability,
                resolving,
            },
        );
        let edits = dom.rebuild_to_vec().edits;
        let text = edits
            .iter()
            .filter_map(|edit| match edit {
                Mutation::CreateTextNode { value, .. } => Some(value.to_string()),
                _ => None,
            })
            .collect();
        let actionable = edits
            .iter()
            .any(|edit| matches!(edit, Mutation::NewEventListener { name, .. } if name == "click"));
        let disabled = edits.iter().any(|edit| {
            matches!(
                edit,
                Mutation::SetAttribute {
                    name: "disabled",
                    value: AttributeValue::Bool(true),
                    ..
                }
            )
        });
        (text, actionable, disabled)
    }

    #[test]
    fn did_inventory_is_a_compact_master_detail_journey() {
        let source = include_str!("dids.rs");
        let production_source = source
            .split("#[cfg(test)]")
            .next()
            .expect("production source");
        assert!(source.contains("identity-did-inventory"));
        assert!(source.contains("identity-did-create"));
        let create = production_source
            .split_once("if active_journey == DidJourney::Create")
            .and_then(|(_, tail)| tail.split_once("if is_authentication_request"))
            .expect("DID creation journey")
            .0;
        assert_eq!(create.matches("h2 { \"Create a DID\" }").count(), 1);
        assert!(create.contains("ui::midnight_network(network)"));
        let (before_status, status_and_actions) = create
            .split_once("div { role: \"status\", aria_live: \"polite\", aria_atomic: \"true\",")
            .expect("persistent DID creation status region");
        let (status, actions) = status_and_actions
            .split_once("if creation == DidCreationState::Ready && !create_off_chain {")
            .expect("status precedes the state-specific actions");
        assert!(!before_status.contains("AwaitingConfirmation"));
        assert_eq!(create.matches("role: \"status\"").count(), 1);
        assert!(status.contains("if let Some(message) = did_creation_notice.read().as_deref()"));
        assert!(status.contains("else if let Some(operation) = retained_deployment.as_ref()"));
        assert!(status.contains("did_deployment_progress_text(operation)"));
        assert!(!actions.contains("{did_deployment_progress_text(operation)}"));
        assert!(!create.contains("aria_busy:"));
        assert!(!create.contains("failure.as_str()"));
        assert!(source.contains("identity-did-resolve"));
        assert!(source.contains("identity-did-detail"));
        assert!(source.contains("identity-siop-review"));
        assert!(source.contains("identity-did-item-{index}"));
        assert!(source.contains("data-review-state"));
        assert!(source.contains("did-inventory-card"));
        assert!(
            source.contains("did_inventory_accessible_label(&did, status, management, ordinal)")
        );
        assert!(!source.contains("aria_label: \"Open DID details for {did}\""));
        assert!(source.contains("did-detail-hero"));
        assert!(source.contains("DID document details"));
        assert!(source.contains("Refresh from Midnight"));
        assert!(create.contains("aria_label: \"Off-chain\""));
        assert!(create.contains("checked: create_off_chain"));
        assert!(
            create.contains("disabled: creating_did || resolving || retained_deployment.is_some()")
        );
        assert!(source.contains("Resolve DID"));
        assert!(source.contains("Create a DID"));
        assert!(source.contains("Resolve a DID"));
        assert!(source.contains("is_authentication_request"));
        assert!(!production_source.contains("Create a standalone DID"));
        assert!(source.contains("if is_authentication_request"));
        assert!(source.contains("if active_journey == DidJourney::Create"));
        assert!(source.contains("if active_journey == DidJourney::Resolve"));
        assert!(source.contains("DidJourney::Detail(did.clone())"));
        assert!(!production_source.contains("\"Standalone"));
        assert!(!production_source.contains("network: \"undeployed\""));
        assert!(source.contains("selected_network"));
    }

    #[test]
    fn did_method_name_prefers_the_human_readable_fragment() {
        assert_eq!(
            did_method_name("did:midnight:undeployed:alice#authentication"),
            "authentication"
        );
        assert_eq!(
            did_method_name("did:midnight:undeployed:alice"),
            "did:midnight:undeployed:alice"
        );
    }

    #[test]
    fn did_inventory_preview_keeps_recognizable_ends_for_narrow_rows() {
        assert_eq!(
            did_inventory_preview("did:midnight:undeployed:abcdefghijklmnopqrstuvwxyz0123456789"),
            "did:midnight:undeplo…0123456789"
        );
        assert_eq!(
            did_inventory_preview("did:midnight:alice"),
            "did:midnight:alice"
        );
    }

    #[test]
    fn did_copy_exports_the_exact_public_identifier_through_its_typed_boundary() {
        let exporter = RecordingExporter::default();
        let did = "did:midnight:undeployed:alice#authentication";
        copy_public_did(&exporter, did.to_owned()).expect("copy public DID");
        assert_eq!(
            *exporter.copied_dids.lock().expect("recording lock"),
            [did.to_owned()]
        );
    }

    #[test]
    fn identity_focus_order_uses_privacy_safe_one_based_accessible_names() {
        assert_eq!(
            did_inventory_accessible_label("did:midnight:undeployed:alice", "Active", "Managed", 1),
            "Open Active Managed DID 1 details"
        );
        assert_eq!(
            did_inventory_accessible_label(
                "did:midnight:undeployed:bob",
                "Observed",
                "Read only",
                2
            ),
            "Open Observed Read only DID 2 details"
        );
        assert!(
            !did_inventory_accessible_label(
                "did:midnight:undeployed:alice",
                "Active",
                "Managed",
                1
            )
            .contains("did:midnight:undeployed:alice")
        );
    }

    #[test]
    fn rendered_refresh_control_follows_typed_capability_state() {
        let (available, actionable, disabled) =
            rendered_refresh(DidRefreshAvailability::Available, false);
        assert_eq!(available, ["Refresh from Midnight"]);
        assert!(actionable);
        assert!(!disabled);

        let (busy, actionable, disabled) =
            rendered_refresh(DidRefreshAvailability::Available, true);
        assert_eq!(busy, ["Refreshing DID…"]);
        assert!(actionable);
        assert!(disabled);

        let (local, actionable, _) =
            rendered_refresh(DidRefreshAvailability::LocalUnpublished, false);
        assert_eq!(
            local,
            ["Saved locally. This managed DID is not published to the selected Midnight network."]
        );
        assert!(!actionable);

        let (unavailable, actionable, _) =
            rendered_refresh(DidRefreshAvailability::Unavailable, false);
        assert_eq!(
            unavailable,
            ["Network refresh is unavailable for this DID in the selected Midnight network."]
        );
        assert!(!actionable);

        let (not_applicable, actionable, _) =
            rendered_refresh(DidRefreshAvailability::NotApplicable, false);
        assert_eq!(
            not_applicable,
            ["Network refresh is unavailable for this DID in the selected Midnight network."]
        );
        assert!(!actionable);

        let (unknown, actionable, _) = rendered_refresh(DidRefreshAvailability::Unknown, false);
        assert_eq!(
            unknown,
            ["Network refresh is unavailable until this DID's publication state is known."]
        );
        assert!(!actionable);
    }

    fn did_realm_preflight_fixture(
        account_source: WalletAccountSource,
        account_state: WalletSyncState,
        dust_state: &str,
        dust_balance: Option<&str>,
    ) -> SelectedWalletRealmSyncView {
        SelectedWalletRealmSyncView {
            account: WalletRealmFamilyView::Ready(WalletAccountView {
                chain: "midnight".to_owned(),
                network_id: "undeployed".to_owned(),
                network_name: "Standalone".to_owned(),
                network_environment: "development".to_owned(),
                account_id: Some("account_1".to_owned()),
                source: account_source,
                addresses: Vec::new(),
                balances: Vec::new(),
                sync: WalletSyncStatusView {
                    state: account_state,
                    current_cursor: Some(2),
                    target_cursor: Some(2),
                    chain_tip_height: Some(5_255),
                    updated_at_millis: Some(42),
                },
                transactions: Vec::new(),
            }),
            dust: WalletRealmFamilyView::Ready(WalletDustSyncView {
                network_id: "undeployed".to_owned(),
                state: dust_state.to_owned(),
                current_cursor: Some(2),
                target_cursor: Some(2),
                events_processed: 2,
                balance_atomic_units: dust_balance.map(str::to_owned),
                updated_at_millis: Some(42),
                failure: None,
            }),
            shielded: WalletRealmFamilyView::Unsupported,
        }
    }

    #[test]
    fn ledger_did_preflight_requires_live_account_and_spendable_dust() {
        assert!(did_realm_prerequisites_ready(&did_realm_preflight_fixture(
            WalletAccountSource::Live,
            WalletSyncState::Synced,
            "synced",
            Some("1"),
        )));
        assert!(!did_realm_prerequisites_ready(
            &did_realm_preflight_fixture(
                WalletAccountSource::Cached,
                WalletSyncState::Synced,
                "synced",
                Some("1"),
            )
        ));
        assert!(!did_realm_prerequisites_ready(
            &did_realm_preflight_fixture(
                WalletAccountSource::Live,
                WalletSyncState::Syncing,
                "synced",
                Some("1"),
            )
        ));
        assert!(!did_realm_prerequisites_ready(
            &did_realm_preflight_fixture(
                WalletAccountSource::Live,
                WalletSyncState::Synced,
                "syncing",
                Some("1"),
            )
        ));
        assert!(!did_realm_prerequisites_ready(
            &did_realm_preflight_fixture(
                WalletAccountSource::Live,
                WalletSyncState::Synced,
                "synced",
                Some("0"),
            )
        ));
        assert_eq!(
            did_realm_preflight_status(&did_realm_preflight_fixture(
                WalletAccountSource::Live,
                WalletSyncState::Synced,
                "synced",
                Some("1"),
            )),
            "NIGHT account synced. DUST synced 2/2 with spendable balance."
        );
        assert_eq!(
            did_realm_preflight_status(&did_realm_preflight_fixture(
                WalletAccountSource::Live,
                WalletSyncState::Synced,
                "synced",
                Some("0"),
            )),
            "NIGHT account synced. DUST synced 2/2 while waiting for a spendable balance."
        );
        assert_eq!(
            did_realm_preflight_status(&did_realm_preflight_fixture(
                WalletAccountSource::Live,
                WalletSyncState::Syncing,
                "never_synced",
                None,
            )),
            "NIGHT account syncing. DUST never_synced 2/2."
        );
    }
}
