// SPDX-License-Identifier: Apache-2.0

use crate::{
    BrandProfile, WalletRealmLifecycleWake, WalletUiServices, format_transfer_asset,
    run_ui_blocking, run_ui_future, truncate_middle, ui,
};
use dioxus::prelude::*;
use oxid_wallet_application::{WalletTransferSubmissionQuery, WalletTransferSubmissionStatusView};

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

#[component]
pub(crate) fn SubmissionRecoveryPane(profile_id: String) -> Element {
    let services = consume_context::<WalletUiServices>();
    let brand = consume_context::<BrandProfile>();
    let mut state = use_signal(|| SubmissionRecoveryPaneState::Loading);
    let lifecycle_wake = consume_context::<Signal<WalletRealmLifecycleWake>>();
    let mut last_foreground = use_signal(|| None);
    let load_services = services.clone();
    let load_profile = profile_id.clone();
    use_effect(move || {
        let Some(foreground) = lifecycle_wake().foreground_generation() else {
            return;
        };
        if *last_foreground.peek() == Some(foreground) {
            return;
        }
        last_foreground.set(Some(foreground));
        let previous = state.peek().clone();
        if matches!(
            &previous,
            SubmissionRecoveryPaneState::Ready {
                reconciling: true,
                ..
            }
        ) {
            return;
        }
        let service = load_services.list_wallet_transfer_submissions();
        let profile_id = load_profile.clone();
        spawn(async move {
            let result = run_ui_blocking(move || service.execute(profile_id)).await;
            if lifecycle_wake.peek().foreground_generation() != Some(foreground)
                || *state.peek() != previous
            {
                return;
            }
            state.set(match result {
                Ok(Ok(submissions)) => SubmissionRecoveryPaneState::Ready {
                    latest: submissions.into_iter().next().map(Box::new),
                    reconciling: false,
                    operation_error: None,
                },
                Ok(Err(error)) => submission_history_unavailable(previous, error.to_string()),
                Err(error) => submission_history_unavailable(previous, error.to_string()),
            });
        });
    });

    match state.read().clone() {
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
                        let service = services.list_wallet_transfer_submissions();
                        let profile_id = profile_id.clone();
                        state.set(SubmissionRecoveryPaneState::Loading);
                        spawn(async move {
                            let result = run_ui_blocking(move || service.execute(profile_id)).await;
                            state.set(match result {
                                Ok(Ok(submissions)) => SubmissionRecoveryPaneState::Ready {
                                    latest: submissions.into_iter().next().map(Box::new),
                                    reconciling: false,
                                    operation_error: None,
                                },
                                Ok(Err(error)) => SubmissionRecoveryPaneState::Failed(error.to_string()),
                                Err(error) => SubmissionRecoveryPaneState::Failed(error.to_string()),
                            });
                        });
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
                                let recovery_status = current.clone();
                                state.set(SubmissionRecoveryPaneState::Ready {
                                    latest: Some(current.clone()),
                                    reconciling: true,
                                    operation_error: None,
                                });
                                let service = reconcile_services.reconcile_wallet_transfer_submission();
                                let profile_id = reconcile_profile.clone();
                                let draft_id = draft_id.clone();
                                spawn(async move {
                                    match run_ui_future(async move {
                                        service.execute(WalletTransferSubmissionQuery {
                                            profile_id,
                                            draft_id,
                                        }).await
                                    })
                                    .await
                                    {
                                        Ok(Ok(updated)) => state.set(SubmissionRecoveryPaneState::Ready {
                                            latest: Some(Box::new(updated)),
                                            reconciling: false,
                                            operation_error: None,
                                        }),
                                        Ok(Err(error)) => state.set(SubmissionRecoveryPaneState::Ready {
                                            latest: Some(recovery_status),
                                            reconciling: false,
                                            operation_error: Some(error.to_string()),
                                        }),
                                        Err(error) => state.set(SubmissionRecoveryPaneState::Ready {
                                            latest: Some(recovery_status),
                                            reconciling: false,
                                            operation_error: Some(error.to_string()),
                                        }),
                                    }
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
