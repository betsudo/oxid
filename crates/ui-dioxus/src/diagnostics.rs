// SPDX-License-Identifier: Apache-2.0

use std::sync::Arc;

use dioxus::prelude::*;
use oxid_diagnostics_application::{
    CLEAR_LOCAL_DIAGNOSTICS_INTENT, ClearDiagnosticsCommand, ClearDiagnosticsUseCase,
    DiagnosticEventSinkPort, DiagnosticSeverity, DiagnosticSnapshotView,
    GetDiagnosticSnapshotUseCase,
};
use oxid_wallet_application::{WalletAccountSource, WalletProfileView};
#[cfg(feature = "ui-profile-dev")]
use oxid_wallet_application::{
    WalletDustRegistrationTimelineCode, WalletOperationEffect, WalletOperationEvent,
    WalletOperationOutcome, WalletOperationTimelineSnapshot, WalletOperationTrigger,
};

use super::labels as ui;
use super::{AccountPageState, WalletUiServices, load_account_page, run_ui_blocking};

/// Process-local, payload-free diagnostic use cases consumed by the
/// Diagnostics page.
pub struct DiagnosticsUiServices {
    pub(super) events: Arc<dyn DiagnosticEventSinkPort>,
    pub(super) get: Arc<dyn GetDiagnosticSnapshotUseCase>,
    pub(super) clear: Arc<dyn ClearDiagnosticsUseCase>,
}

impl DiagnosticsUiServices {
    #[must_use]
    pub fn new(
        events: Arc<dyn DiagnosticEventSinkPort>,
        get: Arc<dyn GetDiagnosticSnapshotUseCase>,
        clear: Arc<dyn ClearDiagnosticsUseCase>,
    ) -> Self {
        Self { events, get, clear }
    }
}

#[derive(Clone)]
enum LocalDiagnosticsPageState {
    Loading,
    Ready(DiagnosticSnapshotView),
    Failed,
}

#[cfg(feature = "ui-profile-dev")]
#[derive(Clone)]
enum OperationTimelinePageState {
    Loading,
    Ready(WalletOperationTimelineSnapshot),
    Failed,
}

#[cfg(feature = "ui-profile-dev")]
#[derive(Clone, Debug, PartialEq, Eq)]
struct OperationTimelineRow {
    sequence: u64,
    command: &'static str,
    event: String,
    duration_millis: u64,
}

#[cfg(feature = "ui-profile-dev")]
fn project_operation_timeline(state: &OperationTimelinePageState) -> Vec<OperationTimelineRow> {
    let OperationTimelinePageState::Ready(snapshot) = state else {
        return Vec::new();
    };
    snapshot
        .records()
        .iter()
        .rev()
        .map(|record| OperationTimelineRow {
            sequence: record.sequence,
            command: operation_trigger_label(record.trigger),
            event: operation_event_label(record.event),
            duration_millis: record.duration.value(),
        })
        .collect()
}

#[cfg(feature = "ui-profile-dev")]
const fn operation_trigger_label(trigger: WalletOperationTrigger) -> &'static str {
    match trigger {
        WalletOperationTrigger::Initial => "automatic",
        WalletOperationTrigger::ManualRefresh => "retry",
        WalletOperationTrigger::ActionPreflight => "action preflight",
    }
}

#[cfg(feature = "ui-profile-dev")]
fn operation_event_label(event: WalletOperationEvent) -> String {
    match event {
        WalletOperationEvent::Admitted => "command admitted".to_owned(),
        WalletOperationEvent::EffectPlanned(effect) => {
            format!("{} planned", operation_effect_label(effect))
        }
        WalletOperationEvent::DustRegistration(code) => {
            format!("DUST registration {}", dust_registration_code_label(code))
        }
        WalletOperationEvent::EffectCompleted {
            effect, outcome, ..
        } => format!(
            "{} {}",
            operation_effect_label(effect),
            operation_outcome_label(outcome)
        ),
        WalletOperationEvent::Terminal { outcome, .. } => {
            format!("command {}", operation_outcome_label(outcome))
        }
    }
}

#[cfg(feature = "ui-profile-dev")]
const fn operation_effect_label(effect: WalletOperationEffect) -> &'static str {
    match effect {
        WalletOperationEffect::SyncAccount => "public account sync",
        WalletOperationEffect::SyncDust => "DUST sync",
        WalletOperationEffect::SyncShielded => "shielded sync",
        WalletOperationEffect::DustRegistrationPrepare => "DUST registration prepare",
        WalletOperationEffect::DustRegistrationAuthorization => "DUST registration authorization",
        WalletOperationEffect::DustRegistrationSubmit => "DUST registration submission",
        WalletOperationEffect::DustRegistrationObserveTransaction => {
            "DUST registration observation"
        }
        WalletOperationEffect::DustRegistrationRefreshDust => "DUST refresh",
    }
}

#[cfg(feature = "ui-profile-dev")]
const fn operation_outcome_label(outcome: WalletOperationOutcome) -> &'static str {
    match outcome {
        WalletOperationOutcome::Succeeded => "succeeded",
        WalletOperationOutcome::InProgress => "in progress",
        WalletOperationOutcome::Stale => "stale",
        WalletOperationOutcome::Missing => "missing",
        WalletOperationOutcome::Blocked => "blocked",
        WalletOperationOutcome::Unsupported => "unsupported",
        WalletOperationOutcome::PartialFailure => "partially failed",
        WalletOperationOutcome::Failed => "failed",
        WalletOperationOutcome::Superseded => "superseded",
        WalletOperationOutcome::SelectionChanged => "selection changed",
        WalletOperationOutcome::Cancelled => "cancelled",
        WalletOperationOutcome::NoChanges => "made no changes",
    }
}

#[cfg(feature = "ui-profile-dev")]
const fn dust_registration_code_label(code: WalletDustRegistrationTimelineCode) -> &'static str {
    match code {
        WalletDustRegistrationTimelineCode::EligibilityObserved => "eligibility observed",
        WalletDustRegistrationTimelineCode::PreparationPending => {
            "registration preparation pending"
        }
        WalletDustRegistrationTimelineCode::PreparationRequiresFunding => {
            "registration needs more NIGHT"
        }
        WalletDustRegistrationTimelineCode::RegistrationAlreadyCurrent => {
            "registration already current"
        }
        WalletDustRegistrationTimelineCode::Prepared => "prepared",
        WalletDustRegistrationTimelineCode::AuthorizationSucceeded => "authorization succeeded",
        WalletDustRegistrationTimelineCode::AuthorizationRejected => "authorization rejected",
        WalletDustRegistrationTimelineCode::SubmissionAccepted => "submission accepted",
        WalletDustRegistrationTimelineCode::FinalityObserved => "finality observed",
        WalletDustRegistrationTimelineCode::ReconciliationPending => "reconciliation pending",
        WalletDustRegistrationTimelineCode::ReconciliationIncluded => "reconciliation included",
        WalletDustRegistrationTimelineCode::ReconciliationDropped => "reconciliation dropped",
        WalletDustRegistrationTimelineCode::DustRefreshedReady => "DUST ready",
        WalletDustRegistrationTimelineCode::DustRefreshedPending => "DUST pending",
        WalletDustRegistrationTimelineCode::DroppedRegistrationAbandoned => {
            "dropped registration abandoned"
        }
        WalletDustRegistrationTimelineCode::Cancelled => "cancelled",
        WalletDustRegistrationTimelineCode::Offline => "offline",
        WalletDustRegistrationTimelineCode::TimedOut => "timed out",
        WalletDustRegistrationTimelineCode::AdapterFailed => "adapter failed",
        WalletDustRegistrationTimelineCode::Suspended => "suspended",
        WalletDustRegistrationTimelineCode::Resumed => "resumed",
        WalletDustRegistrationTimelineCode::Retry => "retry",
        WalletDustRegistrationTimelineCode::Superseded => "superseded",
        WalletDustRegistrationTimelineCode::Restored => "restored",
    }
}

#[cfg(feature = "ui-profile-dev")]
async fn load_operation_timeline(
    get: Arc<dyn oxid_wallet_application::GetWalletOperationTimelineUseCase>,
) -> OperationTimelinePageState {
    match run_ui_blocking(move || get.execute()).await {
        Ok(Ok(snapshot)) => OperationTimelinePageState::Ready(snapshot),
        Ok(Err(_)) | Err(_) => OperationTimelinePageState::Failed,
    }
}

/// The Diagnostics page has only the composed booleans to work with:
/// `ready` is true for both the in-process standalone issuer and the
/// `standalone-portal` HTTP backend, and only the portal build omits the
/// in-process demo offer (see `apps/oxid/src/main.rs`). Route on that
/// distinction so a Portal-composed build is never mislabeled as the
/// generic in-process standalone issuer.
const fn credential_protocol_labels(
    ready: bool,
    standalone_demo_offer_available: bool,
) -> (&'static str, &'static str) {
    if !ready {
        return ("Not connected", "Not connected");
    }
    if standalone_demo_offer_available {
        ("Standalone Midnight DID", "OpenID4VCI 1.0 · standalone")
    } else {
        (
            "Standalone Midnight DID · Portal HTTP",
            "OpenID4VCI 1.0 · standalone-portal",
        )
    }
}

#[derive(Debug, PartialEq, Eq)]
struct DiagnosticsProjection {
    summary: String,
    rows: Vec<(String, String)>,
    ready: bool,
    empty: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DiagnosticEventToolbarState {
    loading: bool,
}

/// Keeps the event-ring actions in one stable toolbar across all snapshot states.
const fn diagnostic_event_toolbar_state(
    state: &LocalDiagnosticsPageState,
) -> DiagnosticEventToolbarState {
    DiagnosticEventToolbarState {
        loading: matches!(state, LocalDiagnosticsPageState::Loading),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DiagnosticEventRow {
    sequence: u64,
    code: String,
    severity: String,
}

fn project_event_log(
    state: &LocalDiagnosticsPageState,
    show_info: bool,
    show_warnings: bool,
    show_errors: bool,
    query: &str,
) -> Vec<DiagnosticEventRow> {
    let LocalDiagnosticsPageState::Ready(snapshot) = state else {
        return Vec::new();
    };
    let normalized_query = query.trim().to_ascii_lowercase();
    snapshot
        .recent()
        .iter()
        .rev()
        .filter(|event| match event.severity() {
            DiagnosticSeverity::Info => show_info,
            DiagnosticSeverity::Warning => show_warnings,
            DiagnosticSeverity::Error => show_errors,
        })
        .filter(|event| {
            normalized_query.is_empty()
                || event.code().as_str().contains(&normalized_query)
                || event.severity().as_str().contains(&normalized_query)
        })
        .map(|event| DiagnosticEventRow {
            sequence: event.sequence(),
            code: event.code().as_str().to_owned(),
            severity: event.severity().as_str().to_owned(),
        })
        .collect()
}

fn diagnostic_view_state(state: &LocalDiagnosticsPageState, visible_events: usize) -> &'static str {
    match state {
        LocalDiagnosticsPageState::Loading => "loading",
        LocalDiagnosticsPageState::Failed => "error",
        LocalDiagnosticsPageState::Ready(snapshot) if snapshot.recent().is_empty() => "empty",
        LocalDiagnosticsPageState::Ready(_) if visible_events == 0 => "filtered-empty",
        LocalDiagnosticsPageState::Ready(_) => "ready",
    }
}

fn has_retained_diagnostic_events(state: &LocalDiagnosticsPageState) -> bool {
    matches!(state, LocalDiagnosticsPageState::Ready(snapshot) if !snapshot.recent().is_empty())
}

fn project_diagnostics(state: &LocalDiagnosticsPageState) -> DiagnosticsProjection {
    match state {
        LocalDiagnosticsPageState::Loading => DiagnosticsProjection {
            summary: "Loading".to_owned(),
            rows: Vec::new(),
            ready: false,
            empty: false,
        },
        LocalDiagnosticsPageState::Failed => DiagnosticsProjection {
            summary: "Status unavailable".to_owned(),
            rows: Vec::new(),
            ready: false,
            empty: false,
        },
        LocalDiagnosticsPageState::Ready(snapshot) => {
            let rows = snapshot
                .counts()
                .iter()
                .map(|count| {
                    (
                        count.code().as_str().to_owned(),
                        format!(
                            "{} · {} occurrence{}",
                            count.severity().as_str(),
                            count.occurrences(),
                            if count.occurrences() == 1 { "" } else { "s" }
                        ),
                    )
                })
                .collect::<Vec<_>>();
            DiagnosticsProjection {
                summary: format!(
                    "{} retained · {} total · {} evicted · capacity {}",
                    snapshot.recent().len(),
                    snapshot.total_events(),
                    snapshot.evicted_events(),
                    snapshot.capacity()
                ),
                empty: rows.is_empty(),
                rows,
                ready: true,
            }
        }
    }
}

fn map_diagnostic_snapshot(
    result: Result<
        Result<DiagnosticSnapshotView, oxid_diagnostics_application::DiagnosticsError>,
        super::UiBlockingTaskError,
    >,
) -> LocalDiagnosticsPageState {
    match result {
        Ok(Ok(snapshot)) => LocalDiagnosticsPageState::Ready(snapshot),
        Ok(Err(_)) | Err(_) => LocalDiagnosticsPageState::Failed,
    }
}

async fn load_diagnostic_snapshot(
    get: Arc<dyn GetDiagnosticSnapshotUseCase>,
) -> LocalDiagnosticsPageState {
    map_diagnostic_snapshot(run_ui_blocking(move || get.execute()).await)
}

async fn clear_diagnostics_and_reload(
    clear: Arc<dyn ClearDiagnosticsUseCase>,
    get: Arc<dyn GetDiagnosticSnapshotUseCase>,
) -> LocalDiagnosticsPageState {
    map_diagnostic_snapshot(
        run_ui_blocking(move || {
            clear.execute(ClearDiagnosticsCommand {
                confirmed: true,
                intent: CLEAR_LOCAL_DIAGNOSTICS_INTENT.to_owned(),
            })?;
            get.execute()
        })
        .await,
    )
}

#[component]
pub(super) fn DiagnosticsPage(active_profile: WalletProfileView) -> Element {
    let services = consume_context::<WalletUiServices>();
    let credential_protocol_ready = services.credential_issuance_ready();
    let (did_adapter_state, credential_protocol_state) = credential_protocol_labels(
        credential_protocol_ready,
        services.standalone_credential_offer().is_some(),
    );
    let mut account_state = use_signal(|| AccountPageState::Loading);
    let mut diagnostic_state = use_signal(|| LocalDiagnosticsPageState::Loading);
    let show_info = use_signal(|| true);
    let show_warnings = use_signal(|| true);
    let show_errors = use_signal(|| true);
    let event_query = use_signal(String::new);
    let mut clear_confirmation = use_signal(|| false);
    let profile_id = active_profile.id.clone();
    let effect_services = services.clone();
    use_effect(move || {
        let services = effect_services.clone();
        let profile_id = profile_id.clone();
        let get_diagnostics = services.get_diagnostic_snapshot();
        spawn(async move {
            account_state.set(
                run_ui_blocking(move || load_account_page(&services, &profile_id))
                    .await
                    .unwrap_or_else(|error| AccountPageState::failed(error.to_string())),
            );
        });
        spawn(async move {
            diagnostic_state.set(load_diagnostic_snapshot(get_diagnostics).await);
        });
    });

    let (protection_state, protection_ready, midnight_state, midnight_ready, completion_state) =
        match account_state.read().clone() {
            AccountPageState::Loading => (
                "Loading".to_owned(),
                false,
                "Loading".to_owned(),
                false,
                "Loading".to_owned(),
            ),
            AccountPageState::Failed { .. } => (
                "Status unavailable".to_owned(),
                false,
                "Status unavailable".to_owned(),
                false,
                "Status unavailable".to_owned(),
            ),
            AccountPageState::Ready {
                account, security, ..
            } => {
                let protection_ready = security.is_available();
                let midnight_ready = account.source != WalletAccountSource::Unavailable;
                (
                    format!("{} · {}", security.state_name(), security.protection_name()),
                    protection_ready,
                    format!(
                        "{} · {}",
                        ui::account_source(account.source),
                        ui::account_sync_state(account.sync.state)
                    ),
                    midnight_ready,
                    if account.source == WalletAccountSource::Simulated {
                        "Deterministic simulation".to_owned()
                    } else {
                        "Not connected".to_owned()
                    },
                )
            }
        };
    let diagnostic_projection = project_diagnostics(&diagnostic_state.read());
    let diagnostic_summary = diagnostic_projection.summary;
    let diagnostic_rows = diagnostic_projection.rows;
    let diagnostics_ready = diagnostic_projection.ready;
    let diagnostics_empty = diagnostic_projection.empty;
    let diagnostic_toolbar = diagnostic_event_toolbar_state(&diagnostic_state.read());
    let has_retained_events = has_retained_diagnostic_events(&diagnostic_state.read());
    let diagnostic_events = project_event_log(
        &diagnostic_state.read(),
        show_info(),
        show_warnings(),
        show_errors(),
        &event_query(),
    );
    let refresh_services = services.clone();
    let clear_services = services.clone();
    let mut refresh_state = diagnostic_state;
    let mut clear_state = diagnostic_state;
    let view_state = diagnostic_view_state(&diagnostic_state.read(), diagnostic_events.len());
    rsx! {
        div { "data-screen": "diagnostics-overview", "data-view-state": "{view_state}",
            section { class: "page-heading",
                p { class: "eyebrow", "Capability status" }
                p { "This view reports only capabilities that are actually composed into the current application." }
            }
            div { class: "diagnostic-grid",
            CapabilityStatus { name: "Profile lifecycle", state: "Create · list · select · restore".to_owned(), ready: true }
            CapabilityStatus { name: "Profile metadata store", state: "Persistent · public metadata only".to_owned(), ready: true }
            CapabilityStatus { name: "Protected secret store", state: protection_state, ready: protection_ready }
            CapabilityStatus { name: "Midnight account", state: midnight_state, ready: midnight_ready }
            CapabilityStatus { name: "Transaction completion", state: completion_state, ready: midnight_ready }
            CapabilityStatus { name: "Local proof provider", state: "Device-gated".to_owned(), ready: false }
            CapabilityStatus { name: "DID adapter", state: did_adapter_state.to_owned(), ready: credential_protocol_ready }
            CapabilityStatus {
                name: "Credential protocols",
                state: credential_protocol_state.to_owned(),
                ready: credential_protocol_ready,
            }
        }
            section { class: "surface-card", "data-ui-primitive": "StateSurface",
            p { class: "card-eyebrow", "Secret-safe runtime health" }
            p { "Telemetry is off. Events use fixed codes, retain no payloads, and disappear when this process exits." }
            section { class: "diagnostic-event-log", aria_label: "Local event log",
                div { class: "diagnostic-event-log__toolbar",
                    div { class: "diagnostic-event-log__heading",
                        h2 { "Local event log" }
                        p { "Retained events for this process." }
                    }
                    DiagnosticEventControls {
                        loading: diagnostic_toolbar.loading,
                        on_refresh: move |_| {
                                let get = refresh_services.get_diagnostic_snapshot();
                                refresh_state.set(LocalDiagnosticsPageState::Loading);
                                spawn(async move {
                                    refresh_state.set(load_diagnostic_snapshot(get).await);
                                });
                        },
                        on_clear: move |_| clear_confirmation.set(true),
                    }
                }
                CapabilityStatus { name: "Bounded event ring", state: diagnostic_summary, ready: diagnostics_ready }
                if clear_confirmation() {
                    ClearDiagnosticsConfirmation {
                        on_confirm: move |_| {
                                    let clear = clear_services.clear_diagnostics();
                                    let get = clear_services.get_diagnostic_snapshot();
                                    clear_confirmation.set(false);
                                    clear_state.set(LocalDiagnosticsPageState::Loading);
                                    spawn(async move {
                                        clear_state.set(clear_diagnostics_and_reload(clear, get).await);
                                    });
                        },
                        on_cancel: move |_| clear_confirmation.set(false),
                    }
                }
                div { class: "diagnostic-grid",
                    CapabilityStatus { name: "Privacy boundary", state: "No persistence · no upload · no payloads".to_owned(), ready: true }
                    if diagnostics_empty && diagnostics_ready {
                        article { class: "capability-row",
                            span { class: "capability-dot ready" }
                            div { strong { "No diagnostic events recorded" } p { "Runtime health is clean for this process." } }
                        }
                    }
                    for (code, detail) in diagnostic_rows {
                        article { class: "capability-row", key: "{code}",
                            span { class: "capability-dot queued" }
                            div { strong { "{code}" } p { "{detail}" } }
                        }
                    }
                }
                DiagnosticEventFeed {
                    events: diagnostic_events,
                    ready: diagnostics_ready,
                    show_info,
                    show_warnings,
                    show_errors,
                    event_query,
                    has_retained_events,
                    key_prefix: "diagnostic-event",
                }
            }
            }
        }
    }
}

#[cfg(feature = "ui-profile-dev")]
#[component]
pub(super) fn DeveloperDiagnosticsPage() -> Element {
    let services = consume_context::<WalletUiServices>();
    let mut diagnostic_state = use_signal(|| LocalDiagnosticsPageState::Loading);
    let mut operation_state = use_signal(|| OperationTimelinePageState::Loading);
    let show_info = use_signal(|| true);
    let show_warnings = use_signal(|| true);
    let show_errors = use_signal(|| true);
    let event_query = use_signal(String::new);
    let mut clear_confirmation = use_signal(|| false);
    let load_services = services.clone();
    use_effect(move || {
        let get = load_services.get_diagnostic_snapshot();
        let get_operations = load_services.get_wallet_operation_timeline();
        spawn(async move {
            diagnostic_state.set(load_diagnostic_snapshot(get).await);
        });
        spawn(async move {
            operation_state.set(load_operation_timeline(get_operations).await);
        });
    });

    let projection = project_diagnostics(&diagnostic_state.read());
    let has_retained_events = has_retained_diagnostic_events(&diagnostic_state.read());
    let events = project_event_log(
        &diagnostic_state.read(),
        show_info(),
        show_warnings(),
        show_errors(),
        &event_query(),
    );
    let operations = project_operation_timeline(&operation_state.read());
    let operation_summary = match &*operation_state.read() {
        OperationTimelinePageState::Loading => "Loading command history".to_owned(),
        OperationTimelinePageState::Failed => "Command history unavailable".to_owned(),
        OperationTimelinePageState::Ready(snapshot) => format!(
            "{} retained · {} total · {} evicted",
            snapshot.records().len(),
            snapshot.total_records(),
            snapshot.evicted_records()
        ),
    };
    let refresh_services = services.clone();
    let clear_services = services.clone();
    let mut refresh_state = diagnostic_state;
    let mut clear_state = diagnostic_state;
    let view_state = diagnostic_view_state(&diagnostic_state.read(), events.len());
    rsx! {
        div { "data-screen": "event-log", "data-view-state": "{view_state}",
            section { class: "page-heading",
                p { class: "eyebrow", "Development tool" }
                p { "Bounded, payload-free events for this process only. Telemetry is off." }
            }
            section { class: "surface-card diagnostic-event-log", aria_label: "Recent diagnostic events", "data-ui-primitive": "StateSurface",
            DiagnosticEventControls {
                loading: matches!(*diagnostic_state.read(), LocalDiagnosticsPageState::Loading),
                on_refresh: move |_| {
                        let get = refresh_services.get_diagnostic_snapshot();
                        let get_operations = refresh_services.get_wallet_operation_timeline();
                        refresh_state.set(LocalDiagnosticsPageState::Loading);
                        operation_state.set(OperationTimelinePageState::Loading);
                        spawn(async move { refresh_state.set(load_diagnostic_snapshot(get).await); });
                        spawn(async move { operation_state.set(load_operation_timeline(get_operations).await); });
                },
                on_clear: move |_| clear_confirmation.set(true),
            }
            if clear_confirmation() {
                ClearDiagnosticsConfirmation {
                    on_confirm: move |_| {
                                let clear = clear_services.clear_diagnostics();
                                let get = clear_services.get_diagnostic_snapshot();
                                clear_confirmation.set(false);
                                clear_state.set(LocalDiagnosticsPageState::Loading);
                                spawn(async move { clear_state.set(clear_diagnostics_and_reload(clear, get).await); });
                    },
                    on_cancel: move |_| clear_confirmation.set(false),
                }
            }
            CapabilityStatus { name: "Bounded event ring", state: projection.summary, ready: projection.ready }
            DiagnosticEventFeed {
                events,
                ready: projection.ready,
                show_info,
                show_warnings,
                show_errors,
                event_query,
                has_retained_events,
                key_prefix: "developer-diagnostic-event",
            }
            details { class: "diagnostic-operation-log",
                summary {
                    strong { "Wallet command timeline" }
                    small { "{operation_summary}" }
                }
                p { class: "field-hint", "Typed, payload-free command and effect records. Identifiers, addresses, endpoints, and raw errors are never displayed." }
                if operations.is_empty() {
                    p { class: "field-hint", "No wallet commands are retained for this process." }
                }
                div { class: "diagnostic-grid",
                    for operation in operations {
                        article { class: "capability-row", key: "wallet-operation-{operation.sequence}",
                            span { class: "capability-dot queued" }
                            div {
                                strong { "{operation.event}" }
                                p { "#{operation.sequence} · {operation.command} · {operation.duration_millis} ms" }
                            }
                        }
                    }
                }
            }
            }
        }
    }
}

#[component]
fn DiagnosticEventFeed(
    events: Vec<DiagnosticEventRow>,
    ready: bool,
    mut show_info: Signal<bool>,
    mut show_warnings: Signal<bool>,
    mut show_errors: Signal<bool>,
    mut event_query: Signal<String>,
    has_retained_events: bool,
    key_prefix: &'static str,
) -> Element {
    rsx! {
        div { class: "diagnostic-event-filters", "data-ui-primitive": "TaskRow",
            label { class: "confirmation-check",
                input { r#type: "checkbox", checked: show_info(), "data-action": "filter-info-events", onchange: move |event| show_info.set(event.checked()) }
                span { "Info" }
            }
            label { class: "confirmation-check",
                input { r#type: "checkbox", checked: show_warnings(), "data-action": "filter-warning-events", onchange: move |event| show_warnings.set(event.checked()) }
                span { "Warnings" }
            }
            label { class: "confirmation-check",
                input { r#type: "checkbox", checked: show_errors(), "data-action": "filter-error-events", onchange: move |event| show_errors.set(event.checked()) }
                span { "Errors" }
            }
        }
        label { class: "network-field",
            span { "Search fixed event codes" }
            input { r#type: "search", value: "{event_query}", "data-action": "search-event-codes", placeholder: "midnight.dust", oninput: move |event| event_query.set(event.value()) }
        }
        if events.is_empty() && ready {
            if has_retained_events {
                p { class: "field-hint", "No retained events match these filters." }
            } else {
                p { class: "field-hint", "No events have been retained in this process." }
            }
        }
        div { class: "diagnostic-grid",
            for event in events {
                article { class: "capability-row", key: "{key_prefix}-{event.sequence}", "data-ui-primitive": "StateSurface",
                    span { class: "capability-dot queued" }
                    div { strong { "{event.code}" } p { "#{event.sequence} · {event.severity}" } }
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UtilityIconButtonKind {
    Refresh,
    Clear,
}

impl UtilityIconButtonKind {
    const fn aria_label(self) -> &'static str {
        match self {
            Self::Refresh => "Refresh diagnostic events",
            Self::Clear => "Clear local diagnostic events",
        }
    }

    const fn icon(self) -> &'static str {
        match self {
            Self::Refresh => LUCIDE_REFRESH_CW,
            Self::Clear => LUCIDE_TRASH_2,
        }
    }

    const fn class_name(self) -> &'static str {
        match self {
            Self::Refresh => "utility-icon-button",
            Self::Clear => "utility-icon-button utility-icon-button--danger",
        }
    }
}

// Lucide's ISC notice is already reproduced in THIRD_PARTY_NOTICES.md.
const LUCIDE_REFRESH_CW: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12a9 9 0 0 0-15.5-6.2L3 8"/><path d="M3 3v5h5"/><path d="M3 12a9 9 0 0 0 15.5 6.2L21 16"/><path d="M16 16h5v5"/></svg>"#;
const LUCIDE_TRASH_2: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 6h18"/><path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6"/><path d="M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/><line x1="10" x2="10" y1="11" y2="17"/><line x1="14" x2="14" y1="11" y2="17"/></svg>"#;

#[component]
fn DiagnosticEventControls(
    loading: bool,
    on_refresh: EventHandler<MouseEvent>,
    on_clear: EventHandler<MouseEvent>,
) -> Element {
    rsx! {
        div { class: "diagnostic-event-controls", aria_label: "Diagnostic event utilities",
            UtilityIconButton { kind: UtilityIconButtonKind::Refresh, disabled: loading, loading, on_click: on_refresh }
            UtilityIconButton { kind: UtilityIconButtonKind::Clear, disabled: loading, loading: false, on_click: on_clear }
        }
    }
}

#[component]
fn UtilityIconButton(
    kind: UtilityIconButtonKind,
    disabled: bool,
    loading: bool,
    on_click: EventHandler<MouseEvent>,
) -> Element {
    let label = if loading {
        "Refreshing diagnostic events"
    } else {
        kind.aria_label()
    };
    rsx! {
        button {
            class: "{kind.class_name()}",
            "data-ui-primitive": "IconButton",
            "data-action": match kind { UtilityIconButtonKind::Refresh => "refresh-diagnostics", UtilityIconButtonKind::Clear => "clear-diagnostics" },
            r#type: "button",
            aria_label: "{label}",
            title: "{label}",
            disabled,
            onclick: move |event| on_click.call(event),
            span { class: if loading { "utility-icon-button__icon utility-icon-button__icon--loading" } else { "utility-icon-button__icon" }, aria_hidden: "true", dangerous_inner_html: "{kind.icon()}" }
        }
    }
}

#[component]
fn ClearDiagnosticsConfirmation(
    on_confirm: EventHandler<MouseEvent>,
    on_cancel: EventHandler<MouseEvent>,
) -> Element {
    rsx! {
        div { class: "surface-card", role: "alertdialog", aria_label: "Confirm clearing local diagnostic events",
            h2 { "Clear retained events?" }
            p { "This removes the process-local event ring. It cannot be undone." }
            div { class: "button-row",
                button { class: "danger-action", r#type: "button", onclick: move |event| on_confirm.call(event), "Clear now" }
                button { class: "secondary-button", r#type: "button", onclick: move |event| on_cancel.call(event), "Keep events" }
            }
        }
    }
}

#[component]
fn CapabilityStatus(name: &'static str, state: String, ready: bool) -> Element {
    rsx! {
        article { class: "capability-row", "data-ui-primitive": "StateSurface",
            span { class: if ready { "capability-dot ready" } else { "capability-dot queued" } }
            div {
                strong { "{name}" }
                p { "{state}" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn protocol_labels_never_mislabel_the_portal_http_backend_as_generic_standalone() {
        assert_eq!(
            credential_protocol_labels(false, false),
            ("Not connected", "Not connected")
        );
        assert_eq!(
            credential_protocol_labels(true, true),
            ("Standalone Midnight DID", "OpenID4VCI 1.0 · standalone")
        );
        assert_eq!(
            credential_protocol_labels(true, false),
            (
                "Standalone Midnight DID · Portal HTTP",
                "OpenID4VCI 1.0 · standalone-portal",
            )
        );
    }

    #[test]
    fn utility_icon_controls_keep_familiar_actions_accessible_and_distinct() {
        assert_eq!(
            UtilityIconButtonKind::Refresh.aria_label(),
            "Refresh diagnostic events"
        );
        assert_eq!(
            UtilityIconButtonKind::Clear.aria_label(),
            "Clear local diagnostic events"
        );
        assert_eq!(
            UtilityIconButtonKind::Refresh.class_name(),
            "utility-icon-button"
        );
        assert_eq!(
            UtilityIconButtonKind::Clear.class_name(),
            "utility-icon-button utility-icon-button--danger"
        );
        assert!(UtilityIconButtonKind::Refresh.icon().contains("<svg"));
        assert!(UtilityIconButtonKind::Clear.icon().contains("<svg"));
    }

    #[cfg(feature = "ui-profile-dev")]
    #[test]
    fn wallet_operation_labels_are_closed_and_human_readable() {
        assert_eq!(
            operation_event_label(WalletOperationEvent::EffectPlanned(
                WalletOperationEffect::SyncShielded,
            )),
            "shielded sync planned"
        );
        assert_eq!(
            operation_event_label(WalletOperationEvent::Terminal {
                outcome: WalletOperationOutcome::Superseded,
                failure: None,
            }),
            "command superseded"
        );
        assert_eq!(
            operation_trigger_label(WalletOperationTrigger::ActionPreflight),
            "action preflight"
        );
    }
    use std::{
        collections::VecDeque,
        sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use oxid_diagnostics_application::{
        ClearedDiagnosticsView, DiagnosticCode, DiagnosticCountView, DiagnosticEventView,
        DiagnosticSeverity, DiagnosticsError,
    };

    use super::*;

    const SECRET_SENTINEL: &str = "__OXID_TEST_ONLY_SYNTHETIC_DIAGNOSTICS_BRIDGE_SENTINEL__";

    enum FakeGetOutcome {
        Return(Result<DiagnosticSnapshotView, DiagnosticsError>),
        Panic,
    }

    struct FakeGetDiagnostics {
        outcomes: Mutex<VecDeque<FakeGetOutcome>>,
        calls: Arc<Mutex<Vec<&'static str>>>,
        bridge_panics: Arc<AtomicUsize>,
    }

    impl FakeGetDiagnostics {
        fn new(outcomes: Vec<FakeGetOutcome>, calls: Arc<Mutex<Vec<&'static str>>>) -> Self {
            Self {
                outcomes: Mutex::new(outcomes.into()),
                calls,
                bridge_panics: Arc::new(AtomicUsize::new(0)),
            }
        }
    }

    impl GetDiagnosticSnapshotUseCase for FakeGetDiagnostics {
        fn execute(&self) -> Result<DiagnosticSnapshotView, DiagnosticsError> {
            self.calls.lock().expect("call log").push("get");
            let outcome = self
                .outcomes
                .lock()
                .expect("snapshot outcomes")
                .pop_front()
                .expect("configured snapshot outcome");
            match outcome {
                FakeGetOutcome::Return(outcome) => outcome,
                FakeGetOutcome::Panic => {
                    self.bridge_panics.fetch_add(1, Ordering::SeqCst);
                    panic!("{SECRET_SENTINEL}");
                }
            }
        }
    }

    enum FakeClearOutcome {
        Return(Result<ClearedDiagnosticsView, DiagnosticsError>),
        Panic,
    }

    struct FakeClearDiagnostics {
        outcome: FakeClearOutcome,
        calls: Arc<Mutex<Vec<&'static str>>>,
        commands: Arc<Mutex<Vec<ClearDiagnosticsCommand>>>,
        bridge_panics: Arc<AtomicUsize>,
    }

    impl FakeClearDiagnostics {
        fn new(
            outcome: FakeClearOutcome,
            calls: Arc<Mutex<Vec<&'static str>>>,
            commands: Arc<Mutex<Vec<ClearDiagnosticsCommand>>>,
        ) -> Self {
            Self {
                outcome,
                calls,
                commands,
                bridge_panics: Arc::new(AtomicUsize::new(0)),
            }
        }
    }

    impl ClearDiagnosticsUseCase for FakeClearDiagnostics {
        fn execute(
            &self,
            command: ClearDiagnosticsCommand,
        ) -> Result<ClearedDiagnosticsView, DiagnosticsError> {
            self.calls.lock().expect("call log").push("clear");
            self.commands.lock().expect("commands").push(command);
            match self.outcome {
                FakeClearOutcome::Return(outcome) => outcome,
                FakeClearOutcome::Panic => {
                    self.bridge_panics.fetch_add(1, Ordering::SeqCst);
                    panic!("{SECRET_SENTINEL}");
                }
            }
        }
    }

    fn populated_snapshot() -> DiagnosticSnapshotView {
        DiagnosticSnapshotView::new(
            8,
            4,
            1,
            vec![
                DiagnosticCountView::new(
                    DiagnosticCode::HeadlessRequestRejected,
                    DiagnosticSeverity::Warning,
                    1,
                ),
                DiagnosticCountView::new(
                    DiagnosticCode::MidnightDustSyncFailed,
                    DiagnosticSeverity::Error,
                    3,
                ),
            ],
            vec![
                DiagnosticEventView::new(
                    2,
                    DiagnosticCode::HeadlessRequestRejected,
                    DiagnosticSeverity::Warning,
                ),
                DiagnosticEventView::new(
                    4,
                    DiagnosticCode::MidnightDustSyncFailed,
                    DiagnosticSeverity::Error,
                ),
            ],
        )
    }

    fn projection_text(projection: &DiagnosticsProjection) -> String {
        let rows = projection
            .rows
            .iter()
            .map(|(code, detail)| format!("{code} {detail}"))
            .collect::<Vec<_>>()
            .join(" ");
        format!("{} {rows}", projection.summary)
    }

    fn assert_closed_unavailable(state: &LocalDiagnosticsPageState) {
        assert!(matches!(state, LocalDiagnosticsPageState::Failed));
        let projection = project_diagnostics(state);
        assert_eq!(
            projection,
            DiagnosticsProjection {
                summary: "Status unavailable".to_owned(),
                rows: Vec::new(),
                ready: false,
                empty: false,
            }
        );
        assert!(!projection_text(&projection).contains(SECRET_SENTINEL));
    }

    #[test]
    fn event_toolbar_keeps_48px_actions_paired_with_the_event_log_at_narrow_widths() {
        let styles = include_str!("../assets/styles.css");
        assert!(styles.contains(".diagnostic-event-log__toolbar"));
        assert!(styles.contains("grid-template-columns: minmax(0, 1fr) auto;"));
        assert!(styles.contains("@media (max-width: 30rem)"));
        let toolbar_targets = styles
            .split(".diagnostic-event-controls .utility-icon-button {")
            .nth(1)
            .and_then(|suffix| suffix.split('}').next())
            .expect("diagnostics toolbar touch-target rule");
        assert!(toolbar_targets.contains("width: 3rem;"));
        assert!(toolbar_targets.contains("min-width: 3rem;"));
        assert!(toolbar_targets.contains("min-height: 3rem;"));
    }

    #[test]
    fn event_toolbar_is_stable_for_loading_empty_populated_and_failed_snapshots() {
        assert_eq!(
            diagnostic_event_toolbar_state(&LocalDiagnosticsPageState::Loading),
            DiagnosticEventToolbarState { loading: true }
        );
        for state in [
            LocalDiagnosticsPageState::Failed,
            LocalDiagnosticsPageState::Ready(DiagnosticSnapshotView::new(
                8,
                0,
                0,
                Vec::new(),
                Vec::new(),
            )),
            LocalDiagnosticsPageState::Ready(populated_snapshot()),
        ] {
            assert_eq!(
                diagnostic_event_toolbar_state(&state),
                DiagnosticEventToolbarState { loading: false }
            );
        }
    }

    #[test]
    fn event_log_view_state_is_closed_and_payload_free() {
        assert_eq!(
            diagnostic_view_state(&LocalDiagnosticsPageState::Loading, 0),
            "loading"
        );
        assert_eq!(
            diagnostic_view_state(&LocalDiagnosticsPageState::Failed, 0),
            "error"
        );
        assert_eq!(
            diagnostic_view_state(
                &LocalDiagnosticsPageState::Ready(DiagnosticSnapshotView::new(
                    8,
                    0,
                    0,
                    Vec::new(),
                    Vec::new(),
                )),
                0,
            ),
            "empty"
        );
        assert_eq!(
            diagnostic_view_state(&LocalDiagnosticsPageState::Ready(populated_snapshot()), 0),
            "filtered-empty"
        );
        assert_eq!(
            diagnostic_view_state(&LocalDiagnosticsPageState::Ready(populated_snapshot()), 1),
            "ready"
        );
    }

    #[test]
    fn projects_loading_failed_and_ready_diagnostics() {
        assert_eq!(
            project_diagnostics(&LocalDiagnosticsPageState::Loading),
            DiagnosticsProjection {
                summary: "Loading".to_owned(),
                rows: Vec::new(),
                ready: false,
                empty: false,
            }
        );
        assert_eq!(
            project_diagnostics(&LocalDiagnosticsPageState::Failed),
            DiagnosticsProjection {
                summary: "Status unavailable".to_owned(),
                rows: Vec::new(),
                ready: false,
                empty: false,
            }
        );
        assert_eq!(
            project_diagnostics(&LocalDiagnosticsPageState::Ready(populated_snapshot())),
            DiagnosticsProjection {
                summary: "2 retained · 4 total · 1 evicted · capacity 8".to_owned(),
                rows: vec![
                    (
                        "headless.request.rejected".to_owned(),
                        "warning · 1 occurrence".to_owned(),
                    ),
                    (
                        "midnight.dust.sync.failed".to_owned(),
                        "error · 3 occurrences".to_owned(),
                    ),
                ],
                ready: true,
                empty: false,
            }
        );
    }

    #[test]
    fn projects_ready_empty_diagnostics() {
        let projection = project_diagnostics(&LocalDiagnosticsPageState::Ready(
            DiagnosticSnapshotView::new(1_024, 0, 0, Vec::new(), Vec::new()),
        ));

        assert_eq!(
            projection.summary,
            "0 retained · 0 total · 0 evicted · capacity 1024"
        );
        assert!(projection.rows.is_empty());
        assert!(projection.ready);
        assert!(projection.empty);
    }

    #[test]
    fn event_log_is_newest_first_and_filters_closed_labels() {
        let state = LocalDiagnosticsPageState::Ready(populated_snapshot());

        let all = project_event_log(&state, true, true, true, "");
        assert_eq!(
            all.iter().map(|event| event.sequence).collect::<Vec<_>>(),
            [4, 2]
        );
        assert_eq!(all[0].code, "midnight.dust.sync.failed");
        assert_eq!(all[0].severity, "error");

        let warning = project_event_log(&state, true, true, false, "HEADLESS.REQUEST");
        assert_eq!(warning.len(), 1);
        assert_eq!(warning[0].sequence, 2);

        let error = project_event_log(&state, true, false, true, "error");
        assert_eq!(error.len(), 1);
        assert_eq!(error[0].sequence, 4);
        let filtered = project_event_log(&state, false, false, false, "");
        assert!(filtered.is_empty());
        assert_eq!(project_event_log(&state, true, true, true, ""), all);
        let LocalDiagnosticsPageState::Ready(snapshot) = &state else {
            unreachable!("test state is ready");
        };
        assert_eq!(snapshot.recent().len(), 2);
    }

    #[test]
    fn event_search_never_projects_unknown_payload_text() {
        let state = LocalDiagnosticsPageState::Ready(populated_snapshot());
        let events = project_event_log(&state, true, true, true, SECRET_SENTINEL);
        assert!(events.is_empty());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn initial_and_refresh_snapshot_outcomes_use_payload_free_states() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let get = Arc::new(FakeGetDiagnostics::new(
            vec![
                FakeGetOutcome::Return(Ok(populated_snapshot())),
                FakeGetOutcome::Return(Err(DiagnosticsError::Unavailable)),
            ],
            calls.clone(),
        ));

        let initial = futures::executor::block_on(load_diagnostic_snapshot(get.clone()));
        let refresh = futures::executor::block_on(load_diagnostic_snapshot(get));

        assert_eq!(
            project_diagnostics(&initial).summary,
            "2 retained · 4 total · 1 evicted · capacity 8"
        );
        assert_closed_unavailable(&refresh);
        assert_eq!(*calls.lock().expect("call log"), ["get", "get"]);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn initial_and_refresh_snapshot_bridge_failures_are_closed() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let get = Arc::new(FakeGetDiagnostics::new(
            vec![FakeGetOutcome::Panic, FakeGetOutcome::Panic],
            calls.clone(),
        ));
        let bridge_panics = Arc::clone(&get.bridge_panics);

        let initial = futures::executor::block_on(load_diagnostic_snapshot(get.clone()));
        let refresh = futures::executor::block_on(load_diagnostic_snapshot(get));

        assert_closed_unavailable(&initial);
        assert_closed_unavailable(&refresh);
        assert_eq!(bridge_panics.load(Ordering::SeqCst), 2);
        assert_eq!(*calls.lock().expect("call log"), ["get", "get"]);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn clear_uses_exact_command_before_reloading() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let commands = Arc::new(Mutex::new(Vec::new()));
        let clear = Arc::new(FakeClearDiagnostics::new(
            FakeClearOutcome::Return(Ok(ClearedDiagnosticsView { cleared_events: 4 })),
            calls.clone(),
            commands.clone(),
        ));
        let get = Arc::new(FakeGetDiagnostics::new(
            vec![FakeGetOutcome::Return(Ok(DiagnosticSnapshotView::new(
                8,
                0,
                0,
                Vec::new(),
                Vec::new(),
            )))],
            calls.clone(),
        ));

        let state = futures::executor::block_on(clear_diagnostics_and_reload(clear, get));

        assert_eq!(*calls.lock().expect("call log"), ["clear", "get"]);
        assert_eq!(
            *commands.lock().expect("commands"),
            [ClearDiagnosticsCommand {
                confirmed: true,
                intent: CLEAR_LOCAL_DIAGNOSTICS_INTENT.to_owned(),
            }]
        );
        let projection = project_diagnostics(&state);
        assert!(projection.ready);
        assert!(projection.empty);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn clear_and_reload_failures_are_redacted_and_stop_in_order() {
        let clear_failure_calls = Arc::new(Mutex::new(Vec::new()));
        let clear_failure = Arc::new(FakeClearDiagnostics::new(
            FakeClearOutcome::Return(Err(DiagnosticsError::Unavailable)),
            clear_failure_calls.clone(),
            Arc::new(Mutex::new(Vec::new())),
        ));
        let skipped_get = Arc::new(FakeGetDiagnostics::new(
            Vec::new(),
            clear_failure_calls.clone(),
        ));

        let clear_failure =
            futures::executor::block_on(clear_diagnostics_and_reload(clear_failure, skipped_get));
        assert_eq!(*clear_failure_calls.lock().expect("call log"), ["clear"]);
        assert_closed_unavailable(&clear_failure);

        let reload_failure_calls = Arc::new(Mutex::new(Vec::new()));
        let reload_failure = futures::executor::block_on(clear_diagnostics_and_reload(
            Arc::new(FakeClearDiagnostics::new(
                FakeClearOutcome::Return(Ok(ClearedDiagnosticsView { cleared_events: 4 })),
                reload_failure_calls.clone(),
                Arc::new(Mutex::new(Vec::new())),
            )),
            Arc::new(FakeGetDiagnostics::new(
                vec![FakeGetOutcome::Return(Err(DiagnosticsError::Unavailable))],
                reload_failure_calls.clone(),
            )),
        ));
        assert_eq!(
            *reload_failure_calls.lock().expect("call log"),
            ["clear", "get"]
        );
        assert_closed_unavailable(&reload_failure);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn clear_bridge_failure_stops_before_reload() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let clear = Arc::new(FakeClearDiagnostics::new(
            FakeClearOutcome::Panic,
            calls.clone(),
            Arc::new(Mutex::new(Vec::new())),
        ));
        let bridge_panics = Arc::clone(&clear.bridge_panics);
        let skipped_get = Arc::new(FakeGetDiagnostics::new(Vec::new(), calls.clone()));

        let state = futures::executor::block_on(clear_diagnostics_and_reload(clear, skipped_get));

        assert_eq!(bridge_panics.load(Ordering::SeqCst), 1);
        assert_eq!(*calls.lock().expect("call log"), ["clear"]);
        assert_closed_unavailable(&state);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn post_clear_reload_bridge_failure_is_closed() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let get = Arc::new(FakeGetDiagnostics::new(
            vec![FakeGetOutcome::Panic],
            calls.clone(),
        ));
        let bridge_panics = Arc::clone(&get.bridge_panics);

        let state = futures::executor::block_on(clear_diagnostics_and_reload(
            Arc::new(FakeClearDiagnostics::new(
                FakeClearOutcome::Return(Ok(ClearedDiagnosticsView { cleared_events: 4 })),
                calls.clone(),
                Arc::new(Mutex::new(Vec::new())),
            )),
            get,
        ));

        assert_eq!(bridge_panics.load(Ordering::SeqCst), 1);
        assert_eq!(*calls.lock().expect("call log"), ["clear", "get"]);
        assert_closed_unavailable(&state);
    }
}
