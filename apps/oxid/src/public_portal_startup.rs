// SPDX-License-Identifier: Apache-2.0

use std::sync::{Arc, Mutex};

use dioxus::{mobile::tao::event::Event, prelude::*};
use oxid_composition::{
    ApplicationServices, ProductionDeploymentCompositionError as StartupError,
    PublicPortalConnection, PublicPortalStartupLinks,
};
use oxid_ui_dioxus::{NetworkCompatibility, NetworkCompatibilityPage, NetworkCompatibilityUi};

#[cfg(feature = "preview-portal")]
const NETWORK: &str = "Preview";
#[cfg(feature = "preprod-portal")]
const NETWORK: &str = "PreProd";

#[derive(Clone, Default)]
struct Startup(Arc<Mutex<PublicPortalStartupLinks<Arc<ApplicationServices>>>>);

fn forward_link(application: &Arc<ApplicationServices>, link: String) {
    let _ = application.identity_link_ingress().capture(link);
}

#[derive(Clone)]
struct ReadyWallet(Arc<ApplicationServices>, Arc<PublicPortalConnection>);

impl PartialEq for ReadyWallet {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

enum StartupState {
    Connecting,
    ConnectionFailed(StartupError),
    Ready(ReadyWallet),
}

pub(super) fn launch() {
    let startup = Startup::default();
    let events = startup.clone();
    let config = dioxus::mobile::Config::new()
        .with_custom_index(include_str!("../assets/index.html").to_owned())
        .with_custom_event_handler(move |event, _target| {
            if let Event::Opened { urls } = event {
                if let Ok(mut links) = events.0.lock() {
                    for url in urls {
                        links.receive(url.as_str(), forward_link);
                    }
                }
                return;
            }
            let Some(application) = events
                .0
                .lock()
                .ok()
                .and_then(|links| links.application().cloned())
            else {
                return;
            };
            match event {
                Event::Suspended => {
                    let _ = application
                        .set_credential_presentation_foreground()
                        .execute(false);
                }
                Event::Resumed => {
                    let _ = application
                        .set_credential_presentation_foreground()
                        .execute(true);
                }
                _ => {}
            }
        });
    dioxus::LaunchBuilder::new()
        .with_context(startup)
        .with_context(super::generated_brand::BRAND_PROFILE)
        .with_context(super::COMPONENT_VERSIONS)
        .with_cfg(config)
        .launch(PublicPortalStartup);
}

async fn connect(startup: Startup) -> StartupState {
    let (done, result) = futures::channel::oneshot::channel();
    let worker = std::thread::Builder::new()
        .name("oxid-public-portal-startup".to_owned())
        .spawn(move || {
            let application =
                compose_from_embedded_profile().and_then(|(application, connection)| {
                    let ready = Arc::new(application);
                    startup
                        .0
                        .lock()
                        .map_err(|_| StartupError::PublicPortalRuntimeUnavailable)?
                        .publish(Arc::clone(&ready), forward_link);
                    Ok(ReadyWallet(ready, Arc::new(connection)))
                });
            let _ = done.send(application);
        });
    if worker.is_err() {
        return StartupState::ConnectionFailed(StartupError::PublicPortalRuntimeUnavailable);
    }
    match result.await {
        Ok(Ok(wallet)) => StartupState::Ready(wallet),
        Ok(Err(error)) => StartupState::ConnectionFailed(error),
        Err(_) => StartupState::ConnectionFailed(StartupError::PublicPortalRuntimeUnavailable),
    }
}

#[cfg(feature = "preview-portal")]
fn compose_from_embedded_profile()
-> Result<(ApplicationServices, PublicPortalConnection), StartupError> {
    oxid_composition::compose_embedded_public_portal(
        include_bytes!(concat!(env!("OUT_DIR"), "/preview-trust-root.json")),
        include_bytes!(concat!(env!("OUT_DIR"), "/preview-signed-profile.json")),
        include_bytes!(concat!(env!("OUT_DIR"), "/portal-deployment.json")),
        "preview",
        None,
    )
}

#[cfg(feature = "preprod-portal")]
fn bundled_preprod_project_id() -> Option<&'static str> {
    let value = include_str!(concat!(env!("OUT_DIR"), "/private-preprod-access"));
    (!value.is_empty()).then_some(value)
}

#[cfg(feature = "preprod-portal")]
fn compose_from_embedded_profile()
-> Result<(ApplicationServices, PublicPortalConnection), StartupError> {
    oxid_composition::compose_embedded_public_portal(
        include_bytes!(concat!(env!("OUT_DIR"), "/preprod-trust-root.json")),
        include_bytes!(concat!(env!("OUT_DIR"), "/preprod-signed-profile.json")),
        include_bytes!(concat!(env!("OUT_DIR"), "/portal-deployment.json")),
        "preprod",
        bundled_preprod_project_id(),
    )
}

#[component]
fn PublicPortalStartup() -> Element {
    let startup = consume_context::<Startup>();
    let mut state = use_signal(|| StartupState::Connecting);
    let mut details = use_signal(|| false);
    let initial = startup.clone();
    use_future(move || {
        let initial = initial.clone();
        async move { state.set(connect(initial).await) }
    });

    match &*state.read() {
        StartupState::Ready(wallet) => rsx! { ActiveWallet { wallet: wallet.clone() } },
        StartupState::Connecting => rsx! {
            main { style: "padding: 24px", role: "status", "Opening your wallet…" }
        },
        StartupState::ConnectionFailed(error) => rsx! {
            main { style: "padding: 24px",
                h1 { "{NETWORK} access" }
                p { role: "status", "{error}" }
                button { r#type: "button", onclick: move |_| {
                    let is_open = *details.peek();
                    details.set(!is_open);
                }, "Network compatibility" }
                if details() {
                    NetworkCompatibilityPage {}
                }
                button {
                    onclick: move |_| {
                        if matches!(*state.peek(), StartupState::Connecting) {
                            return;
                        }
                        state.set(StartupState::Connecting);
                        let startup = startup.clone();
                        spawn(async move { state.set(connect(startup).await) });
                    },
                    "Retry connection"
                }
            }
        },
    }
}

#[component]
fn ActiveWallet(wallet: ReadyWallet) -> Element {
    use_context_provider(|| super::wallet_ui(&wallet.0));
    let mut report = use_signal(NetworkCompatibility::default);
    let mut checking = use_signal(|| false);
    let mut foreground = use_signal(|| true);
    let epoch = use_signal(|| 0u64);
    let connection = Arc::clone(&wallet.1);
    let refresh = use_callback(move |()| {
        if *checking.peek() || !*foreground.peek() {
            return;
        }
        checking.set(true);
        let connection = Arc::clone(&connection);
        let check_epoch = *epoch.peek();
        spawn(async move {
            let (done, result) = futures::channel::oneshot::channel();
            if std::thread::Builder::new()
                .name("oxid-network-check".to_owned())
                .spawn(move || {
                    let _ = done.send(connection.check());
                })
                .is_ok()
                && let Ok(observed) = result.await
                && check_epoch == *epoch.peek()
            {
                report.set(observed);
            }
            checking.set(false);
            if *foreground.peek() && check_epoch != *epoch.peek() {
                refresh_after_lifecycle(epoch);
            }
        });
    });
    let _ = dioxus::mobile::use_wry_event_handler(move |event, _| match event {
        Event::Suspended => {
            foreground.set(false);
            refresh_after_lifecycle(epoch);
        }

        Event::Resumed => {
            foreground.set(true);
            refresh_after_lifecycle(epoch);
        }
        _ => {}
    });
    use_effect(move || {
        let _ = epoch();
        if *foreground.peek() {
            refresh.call(());
        }
    });
    use_future(move || async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            if *foreground.peek() {
                refresh.call(());
            }
        }
    });
    let mut setup_error = use_signal(|| false);
    let set_access = use_callback(move |()| {
        #[cfg(feature = "preprod-portal")]
        setup_error.set(oxid_composition::begin_preprod_project_id_setup().is_err());
        #[cfg(not(feature = "preprod-portal"))]
        setup_error.set(false);
    });
    #[cfg(feature = "preprod-portal")]
    let on_set_access = bundled_preprod_project_id().is_none().then_some(set_access);
    #[cfg(not(feature = "preprod-portal"))]
    let on_set_access = {
        let _ = set_access;
        None
    };
    // A Settings or manual refresh advances the observation even if a check
    // is already running. Its completion will service the newer epoch.
    let request_refresh = use_callback(move |()| refresh_after_lifecycle(epoch));
    use_context_provider(|| NetworkCompatibilityUi {
        network: NETWORK,
        report,
        checking,
        on_refresh: request_refresh,
        on_set_access,
    });
    rsx! {
        if setup_error() {
            p { role: "alert", "The secure input could not be opened. Try again." }
        }
        oxid_ui_dioxus::App {}
    }
}

fn refresh_after_lifecycle(mut epoch: Signal<u64>) {
    let next = epoch.peek().wrapping_add(1);
    epoch.set(next);
}
