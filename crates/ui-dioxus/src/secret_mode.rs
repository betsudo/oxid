// SPDX-License-Identifier: Apache-2.0

use dioxus::prelude::*;
use std::time::Duration;

const REVEAL_MINUTES: u64 = 10;
const REVEAL_DURATION: Duration = Duration::from_secs(REVEAL_MINUTES * 60);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum PrivacyVisibility {
    #[default]
    Off,
    Masked,
    TemporarilyRevealed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SecretModeState {
    visibility: PrivacyVisibility,
    reveal_generation: u64,
}

impl SecretModeState {
    fn is_enabled(self) -> bool {
        self.visibility != PrivacyVisibility::Off
    }

    fn set_enabled(&mut self, enabled: bool) {
        self.reveal_generation = self.reveal_generation.wrapping_add(1);
        self.visibility = if enabled {
            PrivacyVisibility::Masked
        } else {
            PrivacyVisibility::Off
        };
    }

    fn toggle(&mut self) -> Option<u64> {
        if self.visibility == PrivacyVisibility::Masked {
            self.reveal_generation = self.reveal_generation.wrapping_add(1);
            self.visibility = PrivacyVisibility::TemporarilyRevealed;
            Some(self.reveal_generation)
        } else {
            self.set_enabled(true);
            None
        }
    }

    fn rearm(&mut self) {
        self.set_enabled(self.is_enabled());
    }

    fn timeout(&mut self, generation: u64) {
        if self.visibility == PrivacyVisibility::TemporarilyRevealed
            && self.reveal_generation == generation
        {
            self.rearm();
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct SecretModeController {
    state: Signal<SecretModeState>,
}

impl SecretModeController {
    pub(super) const fn new(state: Signal<SecretModeState>) -> Self {
        Self { state }
    }

    pub(super) fn is_masked(self) -> bool {
        (self.state)().visibility == PrivacyVisibility::Masked
    }

    pub(super) fn rearm(mut self) {
        // Publish even while off so the native snapshot guard can re-evaluate
        // after suspension restores its separate background protection.
        self.state.write().rearm();
    }

    pub(super) fn toggle(mut self) {
        let timeout_generation = self.state.write().toggle();
        if let Some(generation) = timeout_generation {
            let mut state = self.state;
            spawn(async move {
                tokio::time::sleep(REVEAL_DURATION).await;
                state.write().timeout(generation);
            });
        }
    }
}

#[component]
pub(super) fn SessionPrivacyCard(secret_mode: SecretModeController) -> Element {
    let mut state = secret_mode.state;
    let enabled = state().is_enabled();
    let masked = secret_mode.is_masked();

    rsx! {
        article { class: "settings-card surface-card privacy-settings",
            div { class: "privacy-settings__heading",
                h2 { "Privacy mode" }
                label { class: "privacy-mode-switch",
                    input {
                        class: "privacy-mode-switch__input",
                        r#type: "checkbox",
                        role: "switch",
                        aria_label: "Privacy mode",
                        checked: enabled,
                        onchange: move |event| state.write().set_enabled(event.checked()),
                    }
                    span { aria_hidden: "true" }
                }
            }
            p {
                if enabled {
                    "A reveal lasts up to {REVEAL_MINUTES} minutes. Balances hide again when you switch profiles, unlock the wallet, or return to Oxid."
                } else {
                    "Hide balances and other private values for this app session."
                }
            }
            if enabled {
                button {
                    class: "secondary-action",
                    r#type: "button",
                    aria_label: if masked { format!("Reveal private values for {REVEAL_MINUTES} minutes") } else { "Hide private values now".to_owned() },
                    onclick: move |_| secret_mode.toggle(),
                    if masked { "Reveal for {REVEAL_MINUTES} minutes" } else { "Hide now" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn balances_start_visible_and_remain_visible_after_rearm_until_privacy_is_enabled() {
        let mut state = SecretModeState::default();
        assert_eq!(state.visibility, PrivacyVisibility::Off);
        state.rearm();
        assert_eq!(state.visibility, PrivacyVisibility::Off);
        assert!(state.toggle().is_none());
        assert_eq!(state.visibility, PrivacyVisibility::Masked);
    }

    #[test]
    fn timed_reveal_rearms_and_a_stale_timer_cannot_override_newer_state() {
        let mut state = SecretModeState::default();
        state.set_enabled(true);
        let first = state.toggle().expect("masked values can be revealed");
        state.rearm();
        assert_eq!(state.visibility, PrivacyVisibility::Masked);
        let second = state.toggle().expect("a new reveal can be scheduled");

        state.timeout(first);
        assert_eq!(state.visibility, PrivacyVisibility::TemporarilyRevealed);
        state.timeout(second);
        assert_eq!(state.visibility, PrivacyVisibility::Masked);

        let third = state.toggle().expect("masked values can be revealed again");
        state.set_enabled(false);
        state.timeout(third);
        state.rearm();
        assert_eq!(state.visibility, PrivacyVisibility::Off);
    }
}
