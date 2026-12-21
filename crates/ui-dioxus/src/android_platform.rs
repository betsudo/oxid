// SPDX-License-Identifier: Apache-2.0

#[cfg(target_os = "android")]
use std::time::Duration;

#[cfg(target_os = "android")]
use dioxus::prelude::*;

#[cfg(target_os = "android")]
use super::{WalletApp, WalletUiServices, run_ui_blocking};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AndroidPlatformInitialization {
    Ready,
    Retry,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AndroidPlatformState {
    Initializing,
    Ready,
    Failed,
}

fn terminal_state(initialization: AndroidPlatformInitialization) -> Option<AndroidPlatformState> {
    match initialization {
        AndroidPlatformInitialization::Ready => Some(AndroidPlatformState::Ready),
        AndroidPlatformInitialization::Retry => None,
        AndroidPlatformInitialization::Failed => Some(AndroidPlatformState::Failed),
    }
}

/// Prevents network-backed wallet and identity effects from mounting until
/// Android's certificate verifier has both its JVM classes and runtime handles.
#[cfg(target_os = "android")]
#[component]
pub fn App() -> Element {
    let services = consume_context::<WalletUiServices>();
    let initializer = services.android_platform_initializer.clone();
    let mut state = use_signal(|| AndroidPlatformState::Initializing);
    let render_epoch = use_android_render_recovery();

    use_future(move || {
        let initializer = initializer.clone();
        async move {
            let Some(initializer) = initializer else {
                state.set(AndroidPlatformState::Ready);
                return;
            };
            for _ in 0..30 {
                let initialize = initializer.clone();
                let result = run_ui_blocking(move || initialize()).await;
                match result.map(terminal_state) {
                    Ok(Some(terminal)) => {
                        state.set(terminal);
                        return;
                    }
                    Ok(None) => tokio::time::sleep(Duration::from_millis(100)).await,
                    Err(_) => {
                        state.set(AndroidPlatformState::Failed);
                        return;
                    }
                }
            }
            state.set(AndroidPlatformState::Failed);
        }
    });

    rsx! {
        span { id: "oxid-android-render-epoch", hidden: true, "data-epoch": "{render_epoch}" }
        match state() {
            AndroidPlatformState::Ready => rsx! { WalletApp {} },
            AndroidPlatformState::Initializing => rsx! {
                main { role: "status", aria_busy: "true", "Preparing secure Android networking…" }
            },
            AndroidPlatformState::Failed => rsx! {
                main { role: "alert", "Secure Android networking is unavailable. Restart the app to retry." }
            },
        }
    }
}

#[cfg(target_os = "android")]
fn use_android_render_recovery() -> u64 {
    use dioxus::mobile::{tao::event::Event, use_window, use_wry_event_handler};

    let window = std::rc::Rc::downgrade(&use_window());
    let mut epoch = use_signal(|| 0_u64);
    let mut suspended = false;
    use_wry_event_handler(move |event, _| match event {
        Event::Suspended => suspended = true,
        Event::Resumed if std::mem::take(&mut suspended) => {
            let next = epoch.peek().wrapping_add(1);
            epoch.set(next);
            if let Some(window) = window.upgrade() {
                // Use the host WebView evaluator so this probe still runs when
                // the Dioxus runtime is waiting for a render acknowledgement.
                let script = format!(
                    "({})('{next}');",
                    include_str!("android_render_recovery.js")
                );
                let _ = window.webview.evaluate_script(&script);
            }
        }
        _ => {}
    });
    epoch()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialization_results_have_closed_terminal_transitions() {
        let transitions = [
            terminal_state(AndroidPlatformInitialization::Ready),
            terminal_state(AndroidPlatformInitialization::Retry),
            terminal_state(AndroidPlatformInitialization::Failed),
        ];
        assert!(!transitions.contains(&Some(AndroidPlatformState::Initializing)));
        assert_eq!(
            transitions,
            [
                Some(AndroidPlatformState::Ready),
                None,
                Some(AndroidPlatformState::Failed),
            ],
        );
    }
}
