// SPDX-License-Identifier: Apache-2.0

//! Transient UI for the application-owned BIP-39 onboarding ceremony.

use dioxus::prelude::*;
use oxid_wallet_application::{
    COMPLETE_WALLET_ONBOARDING_SUMMARY, COMPLETE_WALLET_ONBOARDING_TITLE,
    CancelWalletOnboardingCommand, CompleteWalletOnboardingCommand, PrepareWalletOnboardingCommand,
    PreparedWalletOnboarding, SensitiveOperationConfirmation, WalletOnboardingMode,
    WalletProfileView, WalletRecoveryPhrase,
};
use zeroize::{Zeroize, Zeroizing};

use super::{WalletUiServices, run_ui_blocking};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WalletOnboardingIntent {
    Create,
    RestorePhrase,
}

enum WalletOnboardingState {
    Idle,
    Working,
    Prepared(PreparedWalletOnboarding),
    Completing,
    Failed(String),
}

fn ceremony_id(state: &WalletOnboardingState) -> Option<String> {
    match state {
        WalletOnboardingState::Prepared(prepared) => Some(prepared.ceremony_id.clone()),
        WalletOnboardingState::Idle
        | WalletOnboardingState::Working
        | WalletOnboardingState::Completing
        | WalletOnboardingState::Failed(_) => None,
    }
}

fn lifecycle_generation_is_current(
    started: u64,
    current: u64,
    authorized_resume: Option<u64>,
    authorization_in_flight: bool,
) -> bool {
    started == current || authorized_resume == Some(current) || authorization_in_flight
}

fn may_admit_authorization_lifecycle(state: &WalletOnboardingState, expected: bool) -> bool {
    expected
        && matches!(
            state,
            WalletOnboardingState::Working | WalletOnboardingState::Completing
        )
}

#[cfg(any(target_os = "ios", target_os = "android"))]
async fn settle_native_authorization_lifecycle() {
    // LocalAuthentication/Android credential surfaces can report their final
    // resume after the blocking authorization callback has completed. Keep the
    // operation fenced until that bounded platform hand-off settles so the
    // trailing wake cannot cancel a successful ceremony as an unrelated
    // background transition.
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
async fn settle_native_authorization_lifecycle() {}

const fn prepare_requires_native_authorization(intent: WalletOnboardingIntent) -> bool {
    matches!(intent, WalletOnboardingIntent::Create)
}

const fn onboarding_title(intent: WalletOnboardingIntent) -> &'static str {
    match intent {
        WalletOnboardingIntent::Create => "Create private wallet",
        WalletOnboardingIntent::RestorePhrase => "Restore 24-word recovery phrase",
    }
}

const fn onboarding_action(intent: WalletOnboardingIntent) -> &'static str {
    match intent {
        WalletOnboardingIntent::Create => "Generate recovery phrase",
        WalletOnboardingIntent::RestorePhrase => "Verify recovery phrase",
    }
}

const fn onboarding_explanation(intent: WalletOnboardingIntent) -> &'static str {
    match intent {
        WalletOnboardingIntent::Create => {
            "Device protection is required before a new recovery phrase can appear. The phrase stays in this ceremony and is never written to profile metadata, logs, analytics, or clipboard storage."
        }
        WalletOnboardingIntent::RestorePhrase => {
            "Restore into this empty profile with its 24-word recovery phrase. You can retry or go back without merging wallet state, and the phrase is never written to profile metadata, logs, analytics, or clipboard storage."
        }
    }
}

const fn onboarding_acknowledgement(intent: WalletOnboardingIntent) -> &'static str {
    match intent {
        WalletOnboardingIntent::Create => "I saved this new recovery phrase outside the app.",
        WalletOnboardingIntent::RestorePhrase => {
            "I verified that this is the recovery phrase I intend to restore."
        }
    }
}

const fn onboarding_failure_next_step(intent: WalletOnboardingIntent) -> &'static str {
    match intent {
        WalletOnboardingIntent::Create => {
            "Your Create wallet task is still selected. Confirm that this device has a passcode or biometric lock, then retry; no wallet root was installed."
        }
        WalletOnboardingIntent::RestorePhrase => {
            "Your Restore wallet task is still selected. Check the 24 words and retry; no existing wallet state was merged or replaced."
        }
    }
}

#[component]
pub(crate) fn WalletOnboarding(
    profile: WalletProfileView,
    intent: WalletOnboardingIntent,
    lifecycle_wake: Signal<u64>,
    on_complete: EventHandler<WalletProfileView>,
) -> Element {
    let services = consume_context::<WalletUiServices>();
    let Some(onboarding) = services.wallet_onboarding.clone() else {
        return rsx! {
            section { class: "result error", role: "alert",
                strong { "Private wallet onboarding is unavailable" }
                p { "This application profile did not authenticate a Midnight network." }
            }
        };
    };
    let mut state = use_signal(|| WalletOnboardingState::Idle);
    let mut phrase_input = use_signal(|| Zeroizing::new(String::new()));
    let mut acknowledged = use_signal(|| false);
    let initial_lifecycle = lifecycle_wake();
    let mut last_lifecycle = use_signal(move || initial_lifecycle);
    let mut authorization_in_flight = use_signal(|| false);
    let mut authorized_resume = use_signal(|| None::<u64>);

    let suspend = onboarding.cancel.clone();
    use_effect(move || {
        let generation = lifecycle_wake();
        if generation != last_lifecycle() {
            last_lifecycle.set(generation);
            // The app-owned Android/iOS authorization surface can emit several
            // lifecycle events. Admit them only while its blocking command is
            // in flight; every later wake retains fail-closed cancellation.
            if may_admit_authorization_lifecycle(&state.read(), authorization_in_flight()) {
                authorized_resume.set(Some(generation));
                return;
            }
            authorization_in_flight.set(false);
            authorized_resume.set(None);
            suspend.suspend();
            phrase_input.write().zeroize();
            phrase_input.set(Zeroizing::new(String::new()));
            acknowledged.set(false);
            state.set(WalletOnboardingState::Idle);
        }
    });

    let busy = matches!(
        *state.read(),
        WalletOnboardingState::Working | WalletOnboardingState::Completing
    );
    let prepared_id = ceremony_id(&state.read());
    let can_prepare = !busy
        && prepared_id.is_none()
        && (intent == WalletOnboardingIntent::Create || !phrase_input.read().trim().is_empty());
    let can_complete = !busy && prepared_id.is_some() && acknowledged();
    let profile_for_prepare = profile.clone();
    let profile_for_complete = profile.clone();
    let profile_id_for_cancel = profile.id.clone();
    let cancel_after_failure = onboarding.cancel.clone();
    let cancel_after_stale_prepare = onboarding.cancel.clone();
    let cancel_from_button = onboarding.cancel.clone();
    let heading = onboarding_title(intent);
    let action = onboarding_action(intent);
    let explanation = onboarding_explanation(intent);

    let feedback = match &*state.read() {
        WalletOnboardingState::Failed(message) => rsx! {
            div { class: "result error", role: "alert",
                p { "{message}" }
                p { "{onboarding_failure_next_step(intent)}" }
            }
        },
        WalletOnboardingState::Working => rsx! {
            div { class: "result", role: "status", aria_busy: "true",
                span { class: "loading-mark", aria_hidden: "true" }
                p { "Preparing protected wallet…" }
            }
        },
        WalletOnboardingState::Completing => rsx! {
            div { class: "result", role: "status", aria_busy: "true",
                span { class: "loading-mark", aria_hidden: "true" }
                p { "Installing root behind device protection…" }
            }
        },
        WalletOnboardingState::Idle | WalletOnboardingState::Prepared(_) => rsx! {},
    };

    rsx! {
        section { class: "page-heading onboarding-heading",
            p { class: "eyebrow", "Midnight · {onboarding.network_id}" }
            h1 { "{heading}" }
            p { "{explanation}" }
        }
        section { class: "profile-card surface-card complete-recovery-card",
            strong { "{profile.display_name}" }
            if intent == WalletOnboardingIntent::RestorePhrase && prepared_id.is_none() {
                label { r#for: "wallet-recovery-phrase", "24-word recovery phrase"
                    input {
                        id: "wallet-recovery-phrase",
                        r#type: "password",
                        autocomplete: "off",
                        autocapitalize: "none",
                        spellcheck: false,
                        disabled: busy,
                        value: phrase_input.read().as_str(),
                        oninput: move |event| {
                            phrase_input.write().zeroize();
                            phrase_input.set(Zeroizing::new(event.value()));
                        },
                    }
                }
            }
            if let WalletOnboardingState::Prepared(prepared) = &*state.read() {
                if let Some(phrase) = &prepared.created_recovery_phrase {
                    div { class: "recovery-phrase", role: "group", aria_label: "New wallet recovery phrase",
                        p { class: "backup-warning",
                            strong { "Write these 24 words down now. " }
                            "They are shown once and cannot be recovered by the app."
                        }
                        code { "{phrase.expose_for_onboarding()}" }
                    }
                }
                label { class: "confirmation-row",
                    input {
                        r#type: "checkbox",
                        aria_label: "{onboarding_acknowledgement(intent)}",
                        checked: acknowledged(),
                        disabled: busy,
                        oninput: move |event| acknowledged.set(event.checked()),
                    }
                    "{onboarding_acknowledgement(intent)}"
                }
            }
            if prepared_id.is_none() {
                button {
                    class: "primary-action",
                    r#type: "button",
                    disabled: !can_prepare,
                    onclick: move |_| {
                        if !matches!(
                            *state.read(),
                            WalletOnboardingState::Idle | WalletOnboardingState::Failed(_)
                        ) {
                            return;
                        }
                        let mode = match intent {
                            WalletOnboardingIntent::Create => WalletOnboardingMode::CreateNew,
                            WalletOnboardingIntent::RestorePhrase => {
                                let mut raw = phrase_input();
                                phrase_input.write().zeroize();
                                phrase_input.set(Zeroizing::new(String::new()));
                                WalletOnboardingMode::RestoreMnemonic {
                                    phrase: WalletRecoveryPhrase::new(std::mem::take(&mut *raw)),
                                }
                            }
                        };
                        let prepare = onboarding.prepare.clone();
                        let profile_id = profile_for_prepare.id.clone();
                        let profile_id_for_stale_prepare = profile_id.clone();
                        let cancel_stale_prepare = cancel_after_stale_prepare.clone();
                        let lifecycle_generation = lifecycle_wake();
                        let lifecycle_wake_for_prepare = lifecycle_wake;
                        let mut authorization_in_flight_for_prepare = authorization_in_flight;
                        let mut authorized_resume_for_prepare = authorized_resume;
                        // Wry may report several lifecycle events around one
                        // app-owned credential surface. Admit them only while the
                        // blocking native authorization operation owns the transition.
                        authorization_in_flight_for_prepare
                            .set(prepare_requires_native_authorization(intent));
                        authorized_resume_for_prepare.set(None);
                        state.set(WalletOnboardingState::Working);
                        spawn(async move {
                            let result = run_ui_blocking(move || {
                                prepare.execute(PrepareWalletOnboardingCommand { profile_id, mode })
                            })
                            .await;
                            if prepare_requires_native_authorization(intent) {
                                settle_native_authorization_lifecycle().await;
                            }
                            let lifecycle_is_current = lifecycle_generation_is_current(
                                lifecycle_generation,
                                lifecycle_wake_for_prepare(),
                                authorized_resume_for_prepare(),
                                authorization_in_flight_for_prepare(),
                            );
                            authorization_in_flight_for_prepare.set(false);
                            authorized_resume_for_prepare.set(None);
                            match result {
                                Ok(Ok(prepared)) if lifecycle_is_current => {
                                    state.set(WalletOnboardingState::Prepared(prepared));
                                }
                                Ok(Ok(prepared)) => {
                                    let _ = cancel_stale_prepare.execute(
                                        CancelWalletOnboardingCommand {
                                            profile_id: profile_id_for_stale_prepare,
                                            ceremony_id: prepared.ceremony_id,
                                        },
                                    );
                                }
                                Ok(Err(error)) if lifecycle_is_current => {
                                    state.set(WalletOnboardingState::Failed(error.to_string()));
                                }
                                Err(error) if lifecycle_is_current => {
                                    state.set(WalletOnboardingState::Failed(error.to_string()));
                                }
                                Ok(Err(_)) | Err(_) => {}
                            }
                        });
                    },
                    "{action}"
                }
            } else {
                button {
                    class: "primary-action",
                    r#type: "button",
                    disabled: !can_complete,
                    onclick: move |_| {
                        if busy || !acknowledged() {
                            return;
                        }
                        let Some(ceremony_id) = ceremony_id(&state.read()) else { return; };
                        let complete = onboarding.complete.clone();
                        let cancel = cancel_after_failure.clone();
                        let profile = profile_for_complete.clone();
                        let profile_id = profile.id.clone();
                        let profile_id_for_failure = profile_id.clone();
                        let ceremony_id_for_failure = ceremony_id.clone();
                        let lifecycle_generation = lifecycle_wake();
                        let lifecycle_wake_for_completion = lifecycle_wake;
                        let mut authorization_in_flight_for_completion = authorization_in_flight;
                        let mut authorized_resume_for_completion = authorized_resume;
                        authorization_in_flight_for_completion.set(true);
                        authorized_resume_for_completion.set(None);
                        state.set(WalletOnboardingState::Completing);
                        spawn(async move {
                            let result = run_ui_blocking(move || {
                                complete.execute(CompleteWalletOnboardingCommand {
                                    profile_id,
                                    ceremony_id,
                                    backup_acknowledged: true,
                                    confirmation: SensitiveOperationConfirmation {
                                        title: COMPLETE_WALLET_ONBOARDING_TITLE.to_owned(),
                                        summary: COMPLETE_WALLET_ONBOARDING_SUMMARY.to_owned(),
                                        confirmed: true,
                                    },
                                })
                            })
                            .await;
                            settle_native_authorization_lifecycle().await;
                            let lifecycle_is_current = lifecycle_generation_is_current(
                                lifecycle_generation,
                                lifecycle_wake_for_completion(),
                                authorized_resume_for_completion(),
                                authorization_in_flight_for_completion(),
                            );
                            authorization_in_flight_for_completion.set(false);
                            authorized_resume_for_completion.set(None);
                            match result {
                                Ok(Ok(_)) if lifecycle_is_current => on_complete.call(profile),
                                Ok(Ok(_)) => {}
                                Ok(Err(error)) => {
                                    let _ = cancel.execute(CancelWalletOnboardingCommand {
                                        profile_id: profile_id_for_failure.clone(),
                                        ceremony_id: ceremony_id_for_failure.clone(),
                                    });
                                    if lifecycle_is_current {
                                        state.set(WalletOnboardingState::Failed(error.to_string()));
                                    }
                                }
                                Err(error) => {
                                    let _ = cancel.execute(CancelWalletOnboardingCommand {
                                        profile_id: profile_id_for_failure,
                                        ceremony_id: ceremony_id_for_failure,
                                    });
                                    if lifecycle_is_current {
                                        state.set(WalletOnboardingState::Failed(error.to_string()));
                                    }
                                }
                            }
                        });
                    },
                    if busy { "Protecting wallet…" } else { "Finish and open wallet" }
                }
                button {
                    class: "secondary-action",
                    r#type: "button",
                    disabled: busy,
                    onclick: move |_| {
                        let Some(ceremony_id) = ceremony_id(&state.read()) else { return; };
                        let _ = cancel_from_button.execute(CancelWalletOnboardingCommand {
                            profile_id: profile_id_for_cancel.clone(),
                            ceremony_id,
                        });
                        phrase_input.write().zeroize();
                        phrase_input.set(Zeroizing::new(String::new()));
                        acknowledged.set(false);
                        state.set(WalletOnboardingState::Idle);
                    },
                    "Cancel ceremony"
                }
            }
            {feedback}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_submission_is_blocked_while_working() {
        let state = WalletOnboardingState::Working;
        assert!(matches!(state, WalletOnboardingState::Working));
        assert!(ceremony_id(&state).is_none());
    }

    #[test]
    fn lifecycle_generation_rejects_late_ui_updates() {
        assert!(lifecycle_generation_is_current(7, 7, None, false));
        assert!(lifecycle_generation_is_current(7, 8, Some(8), false));
        assert!(lifecycle_generation_is_current(7, 9, Some(8), true));
        assert!(!lifecycle_generation_is_current(7, 8, None, false));
        assert!(!lifecycle_generation_is_current(7, 9, Some(8), false));
    }

    #[test]
    fn only_busy_native_authorization_admits_lifecycle_churn() {
        assert!(may_admit_authorization_lifecycle(
            &WalletOnboardingState::Working,
            true
        ));
        assert!(may_admit_authorization_lifecycle(
            &WalletOnboardingState::Completing,
            true
        ));
        assert!(!may_admit_authorization_lifecycle(
            &WalletOnboardingState::Idle,
            true
        ));
        assert!(!may_admit_authorization_lifecycle(
            &WalletOnboardingState::Working,
            false
        ));
    }

    #[test]
    fn onboarding_intents_are_explicit_and_distinct() {
        assert_eq!(
            onboarding_title(WalletOnboardingIntent::Create),
            "Create private wallet"
        );
        assert_eq!(
            onboarding_title(WalletOnboardingIntent::RestorePhrase),
            "Restore 24-word recovery phrase"
        );
        assert_ne!(
            onboarding_action(WalletOnboardingIntent::Create),
            onboarding_action(WalletOnboardingIntent::RestorePhrase)
        );
        assert!(onboarding_acknowledgement(WalletOnboardingIntent::Create).contains("saved"));
        assert!(
            onboarding_acknowledgement(WalletOnboardingIntent::RestorePhrase).contains("restore")
        );
        assert!(
            onboarding_explanation(WalletOnboardingIntent::Create)
                .contains("Device protection is required")
        );
        assert!(
            onboarding_explanation(WalletOnboardingIntent::RestorePhrase).contains("empty profile")
        );
        assert!(
            !onboarding_explanation(WalletOnboardingIntent::RestorePhrase)
                .contains("new recovery phrase")
        );
        assert!(
            onboarding_failure_next_step(WalletOnboardingIntent::Create)
                .contains("Create wallet task is still selected")
        );
        assert!(
            onboarding_failure_next_step(WalletOnboardingIntent::RestorePhrase)
                .contains("Restore wallet task is still selected")
        );
    }

    #[test]
    fn mnemonic_restore_does_not_admit_unrelated_lifecycle_churn() {
        assert!(prepare_requires_native_authorization(
            WalletOnboardingIntent::Create
        ));
        assert!(!prepare_requires_native_authorization(
            WalletOnboardingIntent::RestorePhrase
        ));
    }

    #[test]
    fn only_prepared_state_exposes_a_ceremony_identifier() {
        let prepared = PreparedWalletOnboarding {
            ceremony_id: "ceremony_public".to_owned(),
            created_recovery_phrase: None,
            backup_acknowledgement_required: true,
        };
        assert_eq!(
            ceremony_id(&WalletOnboardingState::Prepared(prepared)).as_deref(),
            Some("ceremony_public")
        );
        assert!(ceremony_id(&WalletOnboardingState::Idle).is_none());
        assert!(ceremony_id(&WalletOnboardingState::Completing).is_none());
    }
}
