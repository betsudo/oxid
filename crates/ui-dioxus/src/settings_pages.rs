// SPDX-License-Identifier: Apache-2.0

use dioxus::prelude::*;

use super::{BrandProfile, SettingsSection};

#[component]
pub(super) fn SettingsTasks(
    on_open_section: EventHandler<SettingsSection>,
    on_open_diagnostics: EventHandler<MouseEvent>,
    on_open_network_compatibility: EventHandler<MouseEvent>,
    on_open_developer: EventHandler<MouseEvent>,
) -> Element {
    #[cfg(feature = "ui-profile-dev")]
    let developer_tools_row = rsx! {
        button { class: "settings-task-row", r#type: "button", aria_label: "Open developer tools", onclick: move |event| on_open_developer.call(event),
            span { "Developer tools" }
            span { class: "settings-task-arrow", aria_hidden: "true", "›" }
        }
    };
    #[cfg(not(feature = "ui-profile-dev"))]
    let developer_tools_row = {
        let _ = on_open_developer;
        rsx! {}
    };

    rsx! {
        section { class: "settings-task-hub surface-card", aria_label: "Settings tasks",
            button { class: "settings-task-row", r#type: "button", aria_label: "Open Security", "data-action": "open-security", onclick: move |_| on_open_section.call(SettingsSection::Security),
                span { "Security" }
                span { class: "settings-task-arrow", aria_hidden: "true", "›" }
            }
            button { class: "settings-task-row", r#type: "button", aria_label: "Open Backup", "data-action": "open-backup", onclick: move |_| on_open_section.call(SettingsSection::Backup),
                span { "Backup" }
                span { class: "settings-task-arrow", aria_hidden: "true", "›" }
            }
            button { class: "settings-task-row", r#type: "button", aria_label: "Open Recovery", "data-action": "open-recovery", onclick: move |_| on_open_section.call(SettingsSection::Recovery),
                span { "Recovery" }
                span { class: "settings-task-arrow", aria_hidden: "true", "›" }
            }
            button { class: "settings-task-row", r#type: "button", aria_label: "Open Preferences", "data-action": "open-preferences", onclick: move |_| on_open_section.call(SettingsSection::Preferences),
                span { "Preferences" }
                span { class: "settings-task-arrow", aria_hidden: "true", "›" }
            }
            button { class: "settings-task-row", r#type: "button", aria_label: "Open Diagnostics", "data-action": "open-diagnostics", onclick: move |event| on_open_diagnostics.call(event),
                span { "Diagnostics" }
                span { class: "settings-task-arrow", aria_hidden: "true", "›" }
            }
            button { class: "settings-task-row", r#type: "button", aria_label: "Open network compatibility", "data-action": "open-network-compatibility", onclick: move |event| on_open_network_compatibility.call(event),
                span { "Network compatibility" }
                span { class: "settings-task-arrow", aria_hidden: "true", "›" }
            }
            {developer_tools_row}
            button { class: "settings-task-row", r#type: "button", aria_label: "Open About", "data-action": "open-about", onclick: move |_| on_open_section.call(SettingsSection::About),
                span { "About" }
                span { class: "settings-task-arrow", aria_hidden: "true", "›" }
            }
        }
    }
}

#[component]
pub(super) fn SettingsAbout() -> Element {
    let brand = consume_context::<BrandProfile>();
    rsx! {
        article { class: "surface-card",
            h2 { "{brand.product_name()}" }
            dl { class: "preview-list",
                div { dt { "Version" } dd { {env!("CARGO_PKG_VERSION")} } }
                div { dt { "License" } dd { {env!("CARGO_PKG_LICENSE")} } }
            }
        }
    }
}
