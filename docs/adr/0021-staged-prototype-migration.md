# ADR-0021: Migrate the prototype in vertical slices

- Status: Accepted
- Date: 2026-08-11
- Source: Blueprint Sections 14, 17, 18, and 19 plus prototype review
- Implementation state: M0 profile, wallet presentation shell, headless harness, and persistent profile lifecycle slices implemented; the current capability matrix and `docs/design/` supersede prototype completeness and visual-parity assumptions
- Amended by: ADR-0036, ADR-0037, ADR-0038, ADR-0039, ADR-0040, ADR-0041, ADR-0042, ADR-0043, ADR-0045, ADR-0046, ADR-0080, ADR-0119

## Context

The latest wallet prototype is embedded under `mobile-bench/` in the
`midnight-ledger` workspace. It combines valuable wallet, Midnight, SSI,
proving, storage, platform, and UI behavior with ledger-relative dependencies,
demo material, generated artifacts, and environment-specific hosts.

Copying the directory intact would preserve those couplings and contradict the
hexagonal boundaries. Rewriting every capability before validating the target
architecture would create a large, unverifiable migration.

## Decision

Treat `midnight-ledger` branch `feat/mobile-prototype` at immutable commit
`074b1a4bccbfee1740ee188374b606a022ecef42` as the reviewed migration baseline.
Move behavior in bounded vertical slices, reimplementing it with Oxid-owned
types and focused ports. Preserve provenance and useful behavioral lessons, but
do not copy ledger-relative paths, secrets, pre-production keys, generated
proofs, vendored JS, captured diagnostics, or platform signing state.

M0 migrates exactly Create Wallet Profile through foundation, domain,
application, platform ports, in-memory/system adapters, Dioxus, and composition.
The remaining source inventory and milestone destinations are maintained in
`docs/migration/midnight-ledger-prototype.md`.

After M0, ADR-0023 prioritizes the remaining parity work. The first follow-up
slice reimplements the safe visual shell, navigation, and capability-status
surfaces without importing SDK calls or pretending deferred adapters exist.
The next slices add a versioned headless driver and integrate profile
onboarding, selection, management, and public-metadata persistence into that
shell. ADR-0024 and ADR-0025 define their respective boundaries.

### 2026-09-14 product-boundary refinement

The immutable prototype is an evidence library, not a completeness mandate or
the Oxid design authority. The current
[capability matrix](../migration/midnight-prototype-capability-matrix.md)
classifies product behavior as adopted, adapted, intentionally excluded, or
open. Prototype provenance alone is neither a reason to retain a capability
nor a reason to delete it.

For presentation, [the Oxid design specification](../design/README.md) owns
the target information architecture, visual composition, interaction, copy,
accessibility, density, and UI profiles. Proven TLS, native lifecycle, Dioxus
UI-thread/worker, safe-area, screen-privacy, bridge, custody, consent, and
capability-honesty patterns remain reusable evidence and should survive behind
focused Oxid-owned boundaries. Prototype-specific screens, navigation, copy,
styling, controls, and aggregate component state may be incrementally
redesigned or removed only with replacement or exclusion evidence; issue #528
tracks that classification and cleanup.

Oxid retains its synthetic proof benchmark as optional development and demo
tooling through `developer-proof-benchmark`. Ordinary production and release
profiles compile out the benchmark feature, worker, route, and controls.
Wallet proving still uses separate product-bound conformance and smoke
evidence. Issue #527 is on hold for the feature isolation audit and retention
review.

## Consequences

- Each migrated capability is independently reviewable and testable.
- Prototype feature parity arrives incrementally rather than through a bulk
  directory move.
- Useful solved patterns can be retained without freezing prototype UI or
  accidental functionality as product requirements.
- Upstream behavior may need reimplementation instead of history-preserving
  file copies.
- Every later source refresh must record a new immutable baseline and repeat
  the exclusion/security review.
