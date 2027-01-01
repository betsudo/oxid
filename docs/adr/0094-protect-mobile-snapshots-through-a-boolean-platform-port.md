# ADR-0094: Protect mobile snapshots through a boolean platform port

- Status: Accepted
- Date: 2026-08-19
- Blueprint source: Sections 3–7, 12–13, 16–18, and 21
- Design source: `docs/design/ui-profiles.md` P6, rollout Phase 4a
- Tracking: issues #2, #32, #65, and #85
- Amends: ADR-0004, ADR-0006, ADR-0029, and ADR-0070
- Implementation state: issue #1279 keeps the payload-free Android `FLAG_SECURE` and iOS app-switcher overlay tied to the same default-off switch.

## Context

Render-only masking protects values inside the WebView but does not define how
the host operating system captures the application window. Android can prevent
screenshots, recording, and recent-task previews with `FLAG_SECURE`. iOS does
not expose an equivalent screenshot-blocking API; it can only cover the window
when the scene enters the background so the app switcher receives an opaque
preview.

The native operation needs no wallet value and must not become another generic
JavaScript/native command channel.

## Decision

Add `ScreenPrivacyPort::set_protected(bool)` to the platform boundary. The
request carries exactly one policy bit and returns only `Unavailable` or
`Failed`. It cannot receive balances, addresses, DIDs, credentials, claims,
protocol requests, routes, or arbitrary native command names.

`oxid-adapter-platform-system` maps that port to the existing single Manganis
mobile plugin. On Android the plugin performs the change on the UI thread and
sets or clears `WindowManager.LayoutParams.FLAG_SECURE`. On iOS it registers
scene background/foreground notifications. When enabled, backgrounding adds an
opaque black overlay to every application window; foregrounding removes it.
Disabling the policy also removes any retained overlay. User-facing copy and
documentation state that iOS does not block screenshots.

The composition root provides the native adapter only on iOS and Android and a
fail-closed unavailable adapter elsewhere. Dioxus sends the explicit Privacy
mode setting. Android applies it to the application window and its PreProd
access dialog. Route changes and lifecycle callbacks preserve the setting.

Native failures do not unmask the Dioxus presentation and are not logged with
payloads. They leave the OS capability unavailable while the render-only
protection remains active. This is privacy hardening, not wallet authority, and
does not participate in any transaction or consent decision.

## Consequences

- Android screenshots and recording are available when the switch is off.
  The switch suppresses capture when on, including on DID and credential
  offer screens.
- iOS app-switcher previews are opaque while protected, and foreground
  screenshots remain possible.
- The plugin receives a boolean and closed errors. Custody and consent
  keep their own checks.
- Physical-device checks use the window flag and actual captured content on
  synthetic DID and offer review screens in both switch states.

## Validation

- Platform-port and system-adapter tests prove unsupported targets fail with
  closed payload-free categories.
- Rust cross-target builds compile the typed JNI and Swift bridges; the Android
  JNI exception-recovery smoke continues to exercise the bridge afterwards.
- Android and iOS standalone smokes verify the switch through background and
  foreground transitions. Android host inspection reads
  `WindowManager.LayoutParams.FLAG_SECURE` as bit `0x2000`; this remains valid
  on hosts whose `dumpsys window` output omits the symbolic `SECURE` label. iOS
  UI coverage verifies foreground recovery after the privacy-overlay lifecycle.
- Strict architecture gates continue to forbid direct native dependencies in
  domain/application crates.

## Rejected alternatives

- A stringly `nativeCommand(name, payload)` bridge would create a general
  secret-export and authority surface.
- Treating iOS as screenshot-blocking would make a false platform claim.
- Applying native privacy only on app background would leave Android screen
  recording and foreground screenshots exposed.
- Making native success a prerequisite for wallet use would conflate a
  privacy hardening capability with custody and transaction correctness.
