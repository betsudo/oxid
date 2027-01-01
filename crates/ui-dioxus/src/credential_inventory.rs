// SPDX-License-Identifier: Apache-2.0

use super::*;

#[component]
pub(super) fn CredentialInventoryCard(
    credential: CredentialView,
    item_index: usize,
    on_open: EventHandler<MouseEvent>,
) -> Element {
    let outcome = credential.verification_outcome.clone();
    let verification = ui::verification_outcome(&outcome);
    let status_class = if outcome == "valid" {
        "status-pill success"
    } else {
        "status-pill warning"
    };
    rsx! {
        button {
            class: "credential-inventory-card",
            r#type: "button",
            "data-testid": "identity-document-item-{item_index}",
            "data-ui-primitive": "CredentialCard",
            aria_label: "Open {credential.display_name} document details. {verification}",
            onclick: move |event| on_open.call(event),
            div { class: "credential-inventory-card__heading",
                h2 { "{credential.display_name}" }
                span { class: status_class, "{verification}" }
            }
            span { class: "credential-inventory-card__action", aria_hidden: "true", "›" }
        }
    }
}
