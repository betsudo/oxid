// SPDX-License-Identifier: Apache-2.0

use dioxus::prelude::*;

#[component]
pub(super) fn SettingsAbout(
    on_open_network_compatibility: EventHandler<MouseEvent>,
    on_open_diagnostics: EventHandler<MouseEvent>,
    on_open_developer: EventHandler<MouseEvent>,
) -> Element {
    #[cfg(feature = "ui-profile-dev")]
    let developer_tools_card = rsx! {
        article { class: "settings-card surface-card",
            div {
                p { class: "card-eyebrow", "Development" }
                h2 { "Developer tools" }
                p { "Open capability diagnostics, the proof benchmark, and other explicitly composed development surfaces." }
            }
            button {
                class: "secondary-action",
                r#type: "button",
                aria_label: "Open developer tools",
                onclick: move |event| on_open_developer.call(event),
                "Open developer tools"
            }
        }
    };
    #[cfg(not(feature = "ui-profile-dev"))]
    let developer_tools_card = {
        let _ = on_open_developer;
        rsx! {}
    };

    rsx! {
        article { class: "settings-card surface-card",
            h2 { "Network compatibility" }
            p { "Check the app and service versions for this wallet." }
            button {
                class: "secondary-action", r#type: "button",
                onclick: move |event| on_open_network_compatibility.call(event),
                "Open network compatibility"
            }
        }
        {developer_tools_card}
        article { class: "settings-card surface-card",
            div {
                p { class: "card-eyebrow", "Data collection" }
                h2 { "Local-first · telemetry off" }
                p { "No analytics or remote-storage adapter is active. Development simulation is local and production chain/identity adapters remain explicit capabilities." }
            }
            span { class: "status-pill success", "Enforced" }
        }
        article { class: "settings-card surface-card",
            div {
                p { class: "card-eyebrow", "About" }
                h2 { "Diagnostics" }
                p { "Review composed capabilities and bounded local runtime health without exposing wallet payloads." }
            }
            button {
                class: "secondary-action",
                r#type: "button",
                aria_label: "Open diagnostics",
                onclick: move |event| on_open_diagnostics.call(event),
                "Open diagnostics"
            }
        }
    }
}
