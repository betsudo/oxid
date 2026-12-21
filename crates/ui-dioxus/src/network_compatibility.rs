// SPDX-License-Identifier: Apache-2.0

use dioxus::prelude::*;

pub use oxid_platform_ports::{ComponentVersions, NetworkCheck, NetworkCompatibility};

use super::{WalletRealmLifecycleWake, WalletUiServices, run_ui_blocking};

#[derive(Clone, Copy)]
pub struct NetworkCompatibilityUi {
    pub network: &'static str,
    pub report: Signal<NetworkCompatibility>,
    pub checking: Signal<bool>,
    pub on_refresh: EventHandler<()>,
    pub on_set_access: Option<EventHandler<()>>,
}

impl NetworkCompatibilityUi {
    pub(crate) fn write_notice(self) -> Option<&'static str> {
        write_notice((self.report)())
    }
}

pub(super) fn use_network_compatibility_wake(
    mut realm_lifecycle_wake: Signal<WalletRealmLifecycleWake>,
) {
    let compatibility = try_consume_context::<NetworkCompatibilityUi>();
    let mut previous_network = use_signal(|| None);
    use_effect(move || {
        if let Some(compatibility) = compatibility {
            let report = (compatibility.report)();
            let current = (
                report.indexer_http,
                report.indexer_stream,
                report.ledger_api,
                report.node,
                report.write_block(),
            );
            if *previous_network.peek() != Some(current) {
                previous_network.set(Some(current));
                let next = realm_lifecycle_wake.peek().refresh_requested();
                realm_lifecycle_wake.set(next);
            }
        }
    });
}

#[component]
pub(super) fn NetworkCompatibilityNotice(on_open: EventHandler<MouseEvent>) -> Element {
    let Some(notice) = try_consume_context::<NetworkCompatibilityUi>()
        .and_then(NetworkCompatibilityUi::write_notice)
    else {
        return rsx! {};
    };
    rsx! {
        aside { class: "settings-card surface-card",
            p { role: "status", "{notice}" }
            button {
                class: "secondary-action", r#type: "button",
                onclick: move |event| on_open.call(event),
                "Network status"
            }
        }
    }
}

fn write_notice(report: NetworkCompatibility) -> Option<&'static str> {
    let blocked = report.write_block()?;
    Some(match blocked {
        NetworkCheck::Checking => "Checking the wallet’s connection. You can view saved data.",
        NetworkCheck::WrongNetwork => {
            "The network identity could not be verified. Live transactions are paused."
        }
        NetworkCheck::IndexerBehind => {
            "The indexer is catching up. Transactions will resume when it reaches the network."
        }
        NetworkCheck::Disagreement => {
            "The node and indexer disagree. Live transactions are paused."
        }
        NetworkCheck::AccessRequired => {
            "Connect this wallet to its network to resume live transactions."
        }
        NetworkCheck::Incompatible if report.transactions.ready() => {
            "The proof service version is incompatible. Sending and DID publication are paused."
        }
        NetworkCheck::Incompatible => {
            "Oxid cannot build transactions for this network interface. You can still view your saved wallet."
        }
        _ if report.transactions.ready() => {
            "The proof service is unavailable. Sending and DID publication are paused."
        }
        _ => "The network could not be checked. You can still view your saved wallet.",
    })
}

fn observed(value: Option<impl std::fmt::Display>) -> String {
    value.map_or_else(|| "Unavailable".to_owned(), |value| value.to_string())
}

#[component]
pub fn NetworkCompatibilityPage() -> Element {
    let source = try_consume_context::<NetworkCompatibilityUi>();
    let build = try_consume_context::<ComponentVersions>();
    let services = try_consume_context::<WalletUiServices>();
    let report = source.map_or_else(NetworkCompatibility::default, |source| (source.report)());
    let mut copied = use_signal(|| None::<&'static str>);
    let mut copying = use_signal(|| false);
    let status = if source.is_some() {
        write_notice(report).unwrap_or("Transaction interfaces are ready.")
    } else {
        "Live network checks are unavailable in this session."
    };
    let service = services.map(|services| services.public_text_exporter());

    rsx! {
        section { class: "settings-page", "data-screen": "network-compatibility",
            article { class: "settings-card surface-card",
                h2 {
                    if let Some(source) = source { "{source.network} connection" } else { "Connection status" }
                }
                p { role: "status", "{status}" }
                if let Some(source) = source {
                    div { class: "action-row",
                        button {
                            class: "secondary-action",
                            r#type: "button",
                            disabled: (source.checking)(),
                            onclick: move |_| source.on_refresh.call(()),
                            if (source.checking)() { "Checking…" } else { "Check again" }
                        }
                        if let Some(set_access) = source.on_set_access {
                            button {
                                class: "secondary-action", r#type: "button",
                                onclick: move |_| set_access.call(()),
                                {if report.node == NetworkCheck::AccessRequired { "Enter project ID" } else { "Update project ID" }}
                            }
                        }
                    }
                }
            }
            details { class: "settings-card surface-card", open: true,
                summary { "Technical details" }
                if let Some(build) = build {
                    dl {
                        dt { "Oxid" } dd { "{build.app}" }
                        dt { "Ledger library" } dd { "{build.ledger}" }
                        dt { "Onchain Runtime library" } dd { "{build.onchain_runtime}" }
                        dt { "Indexer API used by Oxid" } dd { "GraphQL v{build.indexer_api}" }
                        dt { "Expected proof server" } dd { "{build.proof_server}" }
                    }
                }
                dl {
                    dt { "Node runtime spec" } dd { {observed(report.runtime_spec)} }
                    dt { "Transaction version" } dd { {observed(report.transaction_version)} }
                    dt { "Live Ledger API version" } dd { {observed(report.ledger_api)} }
                    dt { "Indexer protocol version" } dd { {observed(report.indexer_protocol)} }
                    dt { "Indexer HTTP" } dd { "{report.indexer_http.label()}" }
                    dt { "Indexer stream" } dd { "{report.indexer_stream.label()}" }
                    dt { "Finalized block" } dd { {observed(report.finalized_height)} }
                    dt { "Indexed block" } dd { {observed(report.indexed_height)} }
                    dt { "Live proof server version" } dd { {observed(report.proof_api)} }
                    dt { "Last check (Unix time)" } dd { {observed(report.checked_at_seconds)} }
                }
                if let (Some(service), Some(build)) = (service, build) {
                    button {
                        class: "secondary-action", r#type: "button",
                        disabled: copying(),
                        onclick: move |_| {
                            let service = service.clone();
                            copying.set(true);
                            spawn(async move {
                                let result = run_ui_blocking(move || service.copy_network_diagnostics(report, build)).await;
                                copying.set(false);
                                copied.set(Some(if matches!(result, Ok(Ok(()))) {
                                    "Diagnostics copied."
                                } else {
                                    "The clipboard is unavailable."
                                }));
                            });
                        },
                        "Copy diagnostics"
                    }
                }
                if let Some(message) = copied() {
                    p { role: "status", "{message}" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dioxus::dioxus_core::Mutation;

    #[test]
    fn rejected_project_id_can_be_replaced_from_network_compatibility() {
        fn harness() -> Element {
            let report = use_signal(|| NetworkCompatibility {
                node: NetworkCheck::Unavailable,
                ..NetworkCompatibility::default()
            });
            let checking = use_signal(|| false);
            let on_refresh = use_callback(|()| {});
            let on_set_access = Some(use_callback(|()| {}));
            use_context_provider(|| NetworkCompatibilityUi {
                network: "PreProd",
                report,
                checking,
                on_refresh,
                on_set_access,
            });
            rsx! { NetworkCompatibilityPage {} }
        }

        let mut dom = VirtualDom::new(harness);
        assert!(dom.rebuild_to_vec().edits.iter().any(|edit| matches!(
            edit,
            Mutation::CreateTextNode { value, .. }
                if value == "Update project ID"
        )));
    }

    #[test]
    fn distinguishes_a_prover_failure_from_a_transaction_incompatibility() {
        let report = NetworkCompatibility {
            transactions: NetworkCheck::Ready,
            prover: NetworkCheck::Unavailable,
            ..NetworkCompatibility::default()
        };
        assert!(
            write_notice(report)
                .unwrap()
                .starts_with("The proof service")
        );
        let report = NetworkCompatibility {
            transactions: NetworkCheck::Incompatible,
            ..report
        };
        assert!(write_notice(report).unwrap().contains("saved wallet"));
    }
}
