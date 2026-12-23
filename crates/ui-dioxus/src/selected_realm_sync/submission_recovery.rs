// SPDX-License-Identifier: Apache-2.0

use crate::{
    BrandProfile, WalletRealmLifecycleWake, WalletUiServices, format_transfer_asset,
    run_ui_blocking, run_ui_future, truncate_middle, ui,
    wallet_realm_lifecycle::WalletSubmissionJournalWake,
};
use dioxus::prelude::*;
use oxid_wallet_application::{
    WalletAccountQuery, WalletRealmLifecycleIdentity, WalletTransferSubmissionQuery,
    WalletTransferSubmissionStatusView,
};

#[derive(Clone, Debug, PartialEq, Eq)]
enum SubmissionRecoveryPaneState {
    Loading,
    Ready {
        latest: Option<Box<WalletTransferSubmissionStatusView>>,
        reconciling: bool,
        operation_error: Option<String>,
    },
    Failed(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct SubmissionObservation {
    foreground: u64,
    realm: u64,
    request: u64,
}

impl SubmissionObservation {
    fn new(wake: WalletRealmLifecycleWake, request: u64) -> Option<Self> {
        Some(Self {
            foreground: wake.foreground_generation()?,
            realm: wake.realm_generation,
            request,
        })
    }

    fn is_current(self, wake: WalletRealmLifecycleWake, request: u64) -> bool {
        Self::new(wake, request) == Some(self)
    }
}

type ScopedSubmissionState = (u64, SubmissionRecoveryPaneState);

#[component]
pub(crate) fn SubmissionRecoveryPane(profile_id: String) -> Element {
    let services = consume_context::<WalletUiServices>();
    let brand = consume_context::<BrandProfile>();
    let lifecycle_wake = consume_context::<Signal<WalletRealmLifecycleWake>>();
    let WalletSubmissionJournalWake(journal_wake) =
        consume_context::<WalletSubmissionJournalWake>();
    let mut state = use_signal(|| {
        (
            lifecycle_wake.peek().realm_generation,
            SubmissionRecoveryPaneState::Loading,
        )
    });
    let mut latest_request = use_signal(|| 0u64);
    let mut last_scope = use_signal(|| None);
    let load_services = services.clone();
    let load_profile = profile_id.clone();
    use_effect(move || {
        let wake = lifecycle_wake();
        let scope = SubmissionObservation::new(wake, journal_wake());
        if *last_scope.peek() == scope {
            return;
        }
        last_scope.set(scope);
        if scope.is_some() {
            start_history_read(
                load_services.clone(),
                load_profile.clone(),
                lifecycle_wake,
                latest_request,
                state,
            );
        }
    });

    let (rendered_realm, pane) = state.read().clone();
    if lifecycle_wake().realm_generation != rendered_realm {
        return rsx! {};
    }

    match pane {
        SubmissionRecoveryPaneState::Loading => rsx! {},
        SubmissionRecoveryPaneState::Failed(error) => rsx! {
            article { id: "transaction-recovery", class: "surface-card submission-recovery-card", role: "alert",
                p { class: "card-eyebrow", "Transaction recovery" }
                h2 { "Submission history unavailable" }
                p { "{error}" }
                button {
                    class: "secondary-action",
                    r#type: "button",
                    onclick: move |_| {
                        start_history_read(services.clone(), profile_id.clone(), lifecycle_wake, latest_request, state);
                    },
                    "Retry"
                }
            }
        },
        SubmissionRecoveryPaneState::Ready { latest: None, .. } => rsx! {},
        SubmissionRecoveryPaneState::Ready {
            latest: Some(submission),
            reconciling,
            operation_error,
        } => {
            let draft_id = submission.draft_id.clone();
            let current = submission.clone();
            let reconcile_services = services.clone();
            let reconcile_profile = profile_id.clone();
            let heading = if reconciling {
                "Checking transfer outcome"
            } else if submission.reconciliation_allowed {
                "Confirmation pending"
            } else {
                ui::submission_heading(&submission.state)
            };
            rsx! {
                article {
                    id: "transaction-recovery",
                    class: "surface-card submission-recovery-card",
                    role: "status",
                    aria_live: "polite",
                    aria_busy: if reconciling { "true" } else { "false" },
                    p { class: "card-eyebrow", "Latest transaction" }
                    h2 { "{heading}" }
                    if !submission.reconciliation_allowed {
                        p { "{ui::submission_note(&submission.state, brand.product_name())}" }
                    }
                    dl { class: "preview-list",
                        if let Some(mode) = submission.mode.as_deref() {
                            div { dt { "Mode" } dd { "{ui::submission_mode(mode)}" } }
                        }
                        if let Some(transaction_id) = submission.transaction_id.as_deref() {
                            div { dt { "Transaction" } dd { title: "{transaction_id}", "{truncate_middle(transaction_id, 16, 8)}" } }
                        }
                        if let Some(block_id) = submission.block_id.as_deref() {
                            div { dt { "Block" } dd { title: "{block_id}", "{truncate_middle(block_id, 16, 8)}" } }
                        }
                        if let Some(fee) = submission.fee.as_ref() {
                            div { dt { "DUST fee" } dd { "{format_transfer_asset(fee)}" } }
                        }
                    }
                    if let Some(error) = operation_error {
                        p { class: "field-error", role: "alert", "{error}" }
                    }
                    if submission.reconciliation_allowed {
                        button {
                            class: "secondary-action",
                            r#type: "button",
                            disabled: reconciling,
                            aria_label: "Reconcile transaction submission with Midnight",
                            onclick: move |_| {
                                let wake = *lifecycle_wake.peek();
                                if wake.realm_generation != rendered_realm
                                    || wake.foreground_generation().is_none()
                                    || matches!(&state.peek().1, SubmissionRecoveryPaneState::Ready { reconciling: true, .. })
                                {
                                    return;
                                }
                                let request = latest_request.peek().wrapping_add(1);
                                let Some(observation) = SubmissionObservation::new(wake, request) else {
                                    return;
                                };
                                latest_request.set(request);
                                let recovery_status = current.clone();
                                state.set((observation.realm, SubmissionRecoveryPaneState::Ready {
                                    latest: Some(current.clone()),
                                    reconciling: true,
                                    operation_error: None,
                                }));
                                let service = reconcile_services.reconcile_wallet_transfer_submission();
                                let profile_id = reconcile_profile.clone();
                                let draft_id = draft_id.clone();
                                spawn(async move {
                                    let result = run_ui_future(async move {
                                        service.execute(WalletTransferSubmissionQuery {
                                            profile_id,
                                            draft_id,
                                        }).await
                                    }).await;
                                    if !observation.is_current(*lifecycle_wake.peek(), *latest_request.peek()) {
                                        return;
                                    }
                                    let (latest, operation_error) = match result {
                                        Ok(Ok(updated)) => (Box::new(updated), None),
                                        Ok(Err(error)) => (recovery_status, Some(error.to_string())),
                                        Err(error) => (recovery_status, Some(error.to_string())),
                                    };
                                    state.set((observation.realm, SubmissionRecoveryPaneState::Ready {
                                        latest: Some(latest),
                                        reconciling: false,
                                        operation_error,
                                    }));
                                });
                            },
                            if reconciling { "Reconciling…" } else { "Reconcile with Midnight" }
                        }
                    } else if submission.replacement_allowed {
                        p { class: "consent-copy", "Midnight finalized no inclusion for this attempt. A newly prepared transfer may replace it." }
                    }
                }
            }
        }
    }
}

fn start_history_read(
    services: WalletUiServices,
    profile_id: String,
    lifecycle_wake: Signal<WalletRealmLifecycleWake>,
    mut latest_request: Signal<u64>,
    mut state: Signal<ScopedSubmissionState>,
) {
    let request = latest_request.peek().wrapping_add(1);
    let Some(observation) = SubmissionObservation::new(*lifecycle_wake.peek(), request) else {
        return;
    };
    latest_request.set(request);
    let (previous_realm, previous) = state.peek().clone();
    let previous = if previous_realm == observation.realm {
        previous
    } else {
        SubmissionRecoveryPaneState::Loading
    };
    let networks = services.list_wallet_networks();
    let history = services.list_wallet_transfer_submissions();
    spawn(async move {
        let result = run_ui_blocking(move || {
            let networks = networks
                .execute(WalletAccountQuery {
                    profile_id: profile_id.clone(),
                })
                .map_err(|error| error.to_string())?;
            let identity =
                WalletRealmLifecycleIdentity::parse(profile_id, networks.selected_network_id)
                    .map_err(|_| "The selected wallet network is unavailable.".to_owned())?;
            history
                .execute_in_realm(&identity)
                .map_err(|error| error.to_string())
        })
        .await;
        if !observation.is_current(*lifecycle_wake.peek(), *latest_request.peek()) {
            return;
        }
        let next = match result {
            Ok(Ok(submissions)) => SubmissionRecoveryPaneState::Ready {
                latest: submissions.into_iter().next().map(Box::new),
                reconciling: false,
                operation_error: None,
            },
            Ok(Err(error)) => submission_history_unavailable(previous, error),
            Err(error) => submission_history_unavailable(previous, error.to_string()),
        };
        state.set((observation.realm, next));
    });
}

fn submission_history_unavailable(
    previous: SubmissionRecoveryPaneState,
    error: String,
) -> SubmissionRecoveryPaneState {
    match previous {
        SubmissionRecoveryPaneState::Ready {
            latest: Some(latest),
            ..
        } => SubmissionRecoveryPaneState::Ready {
            latest: Some(latest),
            reconciling: false,
            operation_error: Some(error),
        },
        _ => SubmissionRecoveryPaneState::Failed(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_realm_switch_invalidates_both_previous_journal_reads_and_manual_retries() {
        let local = WalletRealmLifecycleWake::INITIAL;
        let preprod = local.realm_changed();
        let local_read = SubmissionObservation::new(local, 1).unwrap();
        let local_retry = SubmissionObservation::new(local, 2).unwrap();
        let preprod_read = SubmissionObservation::new(preprod, 3).unwrap();
        assert_eq!(
            local.foreground_generation(),
            preprod.foreground_generation()
        );

        for completion_order in [
            [local_read, preprod_read, local_retry],
            [local_retry, preprod_read, local_read],
        ] {
            let accepted = completion_order
                .into_iter()
                .filter(|result| result.is_current(preprod, 3))
                .collect::<Vec<_>>();
            assert_eq!(accepted.len(), 1);
            assert!(accepted[0] == preprod_read);
        }
    }

    #[test]
    fn a_new_foreground_observation_wins_in_both_completion_orders() {
        let current = WalletRealmLifecycleWake::INITIAL;
        let manual = SubmissionObservation::new(current, 1).unwrap();
        let resumed = current.resumed();
        let newest = SubmissionObservation::new(resumed, 2).unwrap();
        for order in [[manual, newest], [newest, manual]] {
            let mut shown = None;
            for completed in order {
                if completed.is_current(resumed, 2) {
                    shown = Some(completed);
                }
            }
            assert!(shown == Some(newest));
        }
        assert!(!newest.is_current(resumed.suspended(), 2));
        assert!(newest.is_current(resumed.refresh_requested(), 2));
        assert!(!newest.is_current(resumed, 3));
    }

    #[test]
    fn failed_foreground_journal_read_retains_the_last_pending_transfer() {
        let latest = Box::new(WalletTransferSubmissionStatusView {
            draft_id: "txdraft_resume".to_owned(),
            state: "outcome_unknown".to_owned(),
            cancellation_allowed: false,
            retryable: false,
            replacement_allowed: false,
            reconciliation_allowed: true,
            transaction_id: None,
            block_id: None,
            fee: None,
            mode: None,
        });
        let previous = SubmissionRecoveryPaneState::Ready {
            latest: Some(latest.clone()),
            reconciling: false,
            operation_error: None,
        };
        assert_eq!(
            submission_history_unavailable(previous, "Network unavailable".to_owned()),
            SubmissionRecoveryPaneState::Ready {
                latest: Some(latest),
                reconciling: false,
                operation_error: Some("Network unavailable".to_owned()),
            },
        );
    }
}
