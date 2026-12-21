// SPDX-License-Identifier: Apache-2.0

use dioxus::prelude::*;

use super::{
    DidsPage, DocumentsPage, PendingIdentityRequest, WalletProfileView, html_boolean_attribute,
    network_compatibility::NetworkCompatibilityNotice,
};

#[component]
pub(super) fn IdentityManagementPage(
    active_profile: WalletProfileView,
    pending_identity_request: Signal<Option<PendingIdentityRequest>>,
    on_add_document: EventHandler<MouseEvent>,
    on_present: EventHandler<MouseEvent>,
    on_open_network_compatibility: EventHandler<MouseEvent>,
) -> Element {
    let mut identity_selected = use_signal(|| false);
    let mut identity_opened = use_signal(|| false);

    rsx! {
        div { class: "activity-switcher", role: "group", aria_label: "Identity and credentials",
            button {
                id: "identity-tab", class: "activity-switcher__option", r#type: "button",
                aria_pressed: if identity_selected() { "true" } else { "false" },
                onclick: move |_| {
                    identity_opened.set(true);
                    identity_selected.set(true);
                },
                "Identity"
            }
            button {
                id: "credentials-tab", class: "activity-switcher__option", r#type: "button",
                aria_pressed: if identity_selected() { "false" } else { "true" },
                onclick: move |_| identity_selected.set(false),
                "Credentials"
            }
        }
        // Keep visited panels mounted so switching tabs retains draft input and
        // does not cancel in-progress operations.
        if identity_opened() {
            section {
                class: "page-stack identity-management-panel",
                aria_labelledby: "identity-tab",
                hidden: html_boolean_attribute(!identity_selected()),
                NetworkCompatibilityNotice { on_open: on_open_network_compatibility }
                DidsPage { active_profile: active_profile.clone(), pending_identity_request }
            }
        }
        section {
            class: "page-stack identity-management-panel",
            aria_labelledby: "credentials-tab",
            hidden: html_boolean_attribute(identity_selected()),
            DocumentsPage { active_profile, on_add_document, on_present }
        }
    }
}
