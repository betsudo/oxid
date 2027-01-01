// SPDX-License-Identifier: Apache-2.0

use dioxus::prelude::*;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct SecretModeController {
    enabled: Signal<bool>,
}

impl SecretModeController {
    pub(super) const fn new(enabled: Signal<bool>) -> Self {
        Self { enabled }
    }

    pub(super) fn is_masked(self) -> bool {
        (self.enabled)()
    }
}

#[component]
pub(super) fn SessionPrivacyCard(secret_mode: SecretModeController) -> Element {
    let mut enabled = secret_mode.enabled;
    #[cfg(target_os = "android")]
    let description = "Hide balances and block screen capture for this session.";
    #[cfg(target_os = "ios")]
    let description = "Hide balances and protect app switcher previews for this session.";
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    let description = "Hide balances for this session.";

    rsx! {
        article { class: "settings-card surface-card privacy-settings",
            div { class: "privacy-settings__heading",
                h2 { "Privacy mode" }
                label { class: "form-switch",
                    input {
                        id: "privacy-mode",
                        class: "form-switch__input",
                        r#type: "checkbox",
                        role: "switch",
                        aria_label: "Privacy mode",
                        checked: enabled(),
                        onchange: move |event| enabled.set(event.checked()),
                    }
                    span { aria_hidden: "true" }
                }
            }
            p { "{description}" }
        }
    }
}
