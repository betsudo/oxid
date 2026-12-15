// SPDX-License-Identifier: Apache-2.0

use oxid_diagnostics_application::{DiagnosticCode, DiagnosticEventSinkPort, DiagnosticSeverity};
use oxid_platform_ports::ScreenPrivacyPort;

pub(crate) fn apply_screen_privacy(
    screen_privacy: &dyn ScreenPrivacyPort,
    diagnostic_events: &dyn DiagnosticEventSinkPort,
    enabled: bool,
) {
    if screen_privacy.set_protected(enabled).is_err() && enabled {
        diagnostic_events.record(
            DiagnosticCode::ScreenPrivacyActivationFailed,
            DiagnosticSeverity::Error,
        );
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use oxid_platform_ports::ScreenPrivacyError;

    use super::*;

    struct FixedScreenPrivacy {
        enabled: bool,
        result: Result<(), ScreenPrivacyError>,
    }

    impl ScreenPrivacyPort for FixedScreenPrivacy {
        fn set_protected(&self, protected: bool) -> Result<(), ScreenPrivacyError> {
            assert_eq!(protected, self.enabled);
            self.result
        }
    }

    #[derive(Default)]
    struct RecordingDiagnosticSink {
        events: Mutex<Vec<(DiagnosticCode, DiagnosticSeverity)>>,
    }

    impl DiagnosticEventSinkPort for RecordingDiagnosticSink {
        fn record(&self, code: DiagnosticCode, severity: DiagnosticSeverity) {
            self.events
                .lock()
                .expect("diagnostic events")
                .push((code, severity));
        }
    }

    #[test]
    fn activation_failure_records_only_the_closed_diagnostic() {
        let diagnostics = RecordingDiagnosticSink::default();

        apply_screen_privacy(
            &FixedScreenPrivacy {
                enabled: true,
                result: Err(ScreenPrivacyError::Failed),
            },
            &diagnostics,
            true,
        );

        assert_eq!(
            *diagnostics.events.lock().expect("diagnostic events"),
            vec![(
                DiagnosticCode::ScreenPrivacyActivationFailed,
                DiagnosticSeverity::Error,
            )]
        );
    }

    #[test]
    fn screen_protection_follows_both_values_of_the_toggle() {
        let diagnostics = RecordingDiagnosticSink::default();

        for enabled in [false, true, false] {
            apply_screen_privacy(
                &FixedScreenPrivacy {
                    enabled,
                    result: Ok(()),
                },
                &diagnostics,
                enabled,
            );
        }

        assert!(
            diagnostics
                .events
                .lock()
                .expect("diagnostic events")
                .is_empty()
        );
    }
}
