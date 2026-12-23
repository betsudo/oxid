// SPDX-License-Identifier: Apache-2.0

use dioxus::prelude::*;
use oxid_platform_ports::{ProofServiceMode, ProofServiceSettingsError};

use super::{
    BrandProfile, NetworkCheck, NetworkCompatibilityUi, Route, WalletUiServices, run_ui_blocking,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SettingsSection {
    Hub,
    Security,
    Backup,
    Recovery,
    Preferences,
    About,
}

impl SettingsSection {
    pub(super) const fn route(self) -> Route {
        match self {
            Self::Hub => Route::Settings,
            Self::Security => Route::Security,
            Self::Backup => Route::Backup,
            Self::Recovery => Route::Recovery,
            Self::Preferences => Route::Preferences,
            Self::About => Route::About,
        }
    }
}

#[component]
pub(super) fn SettingsTasks(
    on_open_section: EventHandler<SettingsSection>,
    on_open_diagnostics: EventHandler<MouseEvent>,
    on_open_network_compatibility: EventHandler<MouseEvent>,
    on_open_proof_service: EventHandler<MouseEvent>,
    on_open_developer: EventHandler<MouseEvent>,
) -> Element {
    let has_proof_settings = consume_context::<WalletUiServices>()
        .proof_service_settings
        .is_some();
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
            if has_proof_settings {
                button { class: "settings-task-row", r#type: "button", onclick: move |event| on_open_proof_service.call(event),
                    span { "Proof service" }
                    span { class: "settings-task-arrow", aria_hidden: "true", "›" }
                }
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
pub(super) fn ProofServicePage() -> Element {
    render_proof_service_settings(consume_context::<WalletUiServices>().proof_service_settings)
}

fn render_proof_service_settings(
    settings: Option<std::sync::Arc<dyn oxid_platform_ports::ProofServiceSettingsPort>>,
) -> Element {
    let mut network = try_consume_context::<NetworkCompatibilityUi>();
    let mut preference = use_signal(|| settings.as_ref().map(|settings| settings.preference()));
    let mut saving = use_signal(|| false);
    let mut error = use_signal(|| None::<&'static str>);
    let select = use_callback(move |mode| {
        let Some(settings) = settings.clone() else {
            return;
        };
        if *saving.peek() {
            return;
        }
        saving.set(true);
        error.set(None);
        spawn(async move {
            let result = run_ui_blocking(move || settings.select(mode)).await;
            match result {
                Ok(Ok(selected)) => {
                    preference.set(Some(selected));
                    if let Some(network) = network.as_mut() {
                        let mut report = network.report.write();
                        report.proof_api = None;
                        report.prover = match mode {
                            ProofServiceMode::OnDevice => NetworkCheck::OnDevice,
                            ProofServiceMode::External => NetworkCheck::Ready,
                        };
                        drop(report);
                        network.on_refresh.call(());
                    }
                }
                Ok(Err(reason)) => error.set(Some(match reason {
                    ProofServiceSettingsError::ExternalNotAllowed => {
                        "External proving is unavailable in this build."
                    }
                    ProofServiceSettingsError::ExternalUnavailable => {
                        "The external proof service could not be reached."
                    }
                    ProofServiceSettingsError::ExternalIncompatible => {
                        "The external proof service uses an incompatible version."
                    }
                    ProofServiceSettingsError::StorageUnavailable => {
                        "The proof service preference could not be saved."
                    }
                })),
                Err(_) => error.set(Some("The proof service preference could not be saved.")),
            }
            saving.set(false);
        });
    });
    let selected = preference.read();
    let Some(selected) = selected.as_ref() else {
        return rsx! {
            p { "Proof service settings are unavailable." }
        };
    };
    let on_device = selected.mode == ProofServiceMode::OnDevice;
    let status = if on_device {
        "On-device"
    } else {
        "External endpoint"
    };
    let external_status = (!on_device)
        .then(|| network.map(|network| (network.report)().prover.label()))
        .flatten();
    rsx! {
        section { class: "surface-card settings-card", "data-screen": "settings-proof-service",
            p { role: "status", "Active proof service: {status}" }
            if let Some(availability) = external_status {
                p { "{availability}" }
            }
            if let Some(origin) = selected.reviewed_origin.as_ref() {
                p { "External proving shares private transaction inputs with {origin}." }
                if on_device {
                    button { class: "secondary-action", r#type: "button", disabled: saving(),
                        onclick: move |_| select.call(ProofServiceMode::External), "Use external endpoint"
                    }
                } else {
                    button { class: "secondary-action", r#type: "button", disabled: saving(),
                        onclick: move |_| select.call(ProofServiceMode::OnDevice), "Use on-device proving"
                    }
                }
            }
            if saving() { p { role: "status", "Updating proof service…" } }
            if let Some(message) = error() { p { role: "alert", "{message}" } }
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

#[cfg(test)]
mod proof_service_tests {
    use std::sync::Arc;

    use dioxus::dioxus_core::{DynamicNode, TemplateNode};
    use oxid_platform_ports::{ProofServicePreference, ProofServiceSettingsPort};

    use super::*;

    struct PreferenceFixture(ProofServiceMode, bool);

    impl ProofServiceSettingsPort for PreferenceFixture {
        fn preference(&self) -> ProofServicePreference {
            ProofServicePreference {
                mode: self.0,
                reviewed_origin: self.1.then(|| "https://prover.example.test".to_owned()),
            }
        }

        fn select(
            &self,
            _: ProofServiceMode,
        ) -> Result<ProofServicePreference, ProofServiceSettingsError> {
            panic!("rendering must not change the proof service")
        }
    }

    #[derive(Clone, PartialEq, Props)]
    struct HarnessProps {
        mode: Option<ProofServiceMode>,
        external_available: bool,
    }

    fn harness(props: HarnessProps) -> Element {
        let settings = props.mode.map(|mode| {
            Arc::new(PreferenceFixture(mode, props.external_available))
                as Arc<dyn ProofServiceSettingsPort>
        });
        render_proof_service_settings(settings)
    }

    fn collect_text<'a>(
        dom: &'a VirtualDom,
        owner: &'a VNode,
        node: &'a TemplateNode,
        output: &mut Vec<&'a str>,
    ) {
        match node {
            TemplateNode::Text { text } => output.push(text),
            TemplateNode::Element { children, .. } => {
                for child in *children {
                    collect_text(dom, owner, child, output);
                }
            }
            TemplateNode::Dynamic { id } => match &owner.dynamic_nodes[*id] {
                DynamicNode::Text(text) => output.push(&text.value),
                DynamicNode::Fragment(children) => {
                    for child in children {
                        for node in child.template.roots {
                            collect_text(dom, child, node, output);
                        }
                    }
                }
                DynamicNode::Component(component) => {
                    let child = component
                        .mounted_scope(*id, owner, dom)
                        .unwrap()
                        .root_node();
                    for node in child.template.roots {
                        collect_text(dom, child, node, output);
                    }
                }
                _ => {}
            },
        }
    }

    #[test]
    fn proof_settings_only_offer_reviewed_service_and_show_selected_mode() {
        for (mode, reviewed, expected_mode, offered_action, hidden_action) in [
            (
                None,
                false,
                "Proof service settings are unavailable.",
                "",
                "Use external endpoint",
            ),
            (
                Some(ProofServiceMode::OnDevice),
                false,
                "Active proof service: On-device",
                "",
                "Use external endpoint",
            ),
            (
                Some(ProofServiceMode::OnDevice),
                true,
                "Active proof service: On-device",
                "Use external endpoint",
                "Use on-device proving",
            ),
            (
                Some(ProofServiceMode::External),
                true,
                "Active proof service: External endpoint",
                "Use on-device proving",
                "Use external endpoint",
            ),
        ] {
            let mut dom = VirtualDom::new_with_props(
                harness,
                HarnessProps {
                    mode,
                    external_available: reviewed,
                },
            );
            dom.rebuild_in_place();
            let root = dom.get_scope(ScopeId::ROOT).unwrap().root_node();
            let mut parts = Vec::new();
            for node in root.template.roots {
                collect_text(&dom, root, node, &mut parts);
            }
            let rendered = parts.join(" ");
            assert!(rendered.contains(expected_mode), "{rendered}");
            assert!(rendered.contains(offered_action), "{rendered}");
            assert!(!rendered.contains(hidden_action), "{rendered}");
            assert_eq!(
                rendered.contains("https://prover.example.test"),
                reviewed,
                "{rendered}"
            );
        }
    }
}
