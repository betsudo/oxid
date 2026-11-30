# RustSec advisory exceptions

- Initial decision date: 2026-08-11
- Last updated: 2026-08-12
- Next mandatory review: before 2026-10-01, every Dioxus/Wry upgrade, and before
  any release described as production-capable; the Midnight exception is also
  reviewed on every Midnight dependency update
- Scope: development-stage Dioxus shell and native Midnight adapter. The
  transaction path can balance DUST, prove locally or through an explicitly
  configured development proof server, and submit in development/headless
  mode, but cannot claim production custody.

`scripts/check-advisories.sh` denies all Cargo audit warnings except the exact
IDs below. These are transitive dependencies of Dioxus 0.7.10 and its desktop
WebView stack; Oxid does not depend on them directly.

## GTK3 maintenance advisories

Accepted temporarily:

- `RUSTSEC-2024-0411`
- `RUSTSEC-2024-0412`
- `RUSTSEC-2024-0413`
- `RUSTSEC-2024-0414`
- `RUSTSEC-2024-0415`
- `RUSTSEC-2024-0416`
- `RUSTSEC-2024-0418`
- `RUSTSEC-2024-0419`
- `RUSTSEC-2024-0420`

These mark the Dioxus/Wry Linux GTK3 bindings as unmaintained and provide no
safe compatible upgrade. They are target-specific and do not enter the Oxid
domain/application crates. Remove them together when stable Dioxus/Wry moves to
a maintained Linux WebView binding. Do not expand this set for a new UI stack
without a new review.

## Constrained unsoundness advisories

- `RUSTSEC-2024-0429` affects `glib::VariantStrIter` below version 0.20. Oxid
  does not call this API; `glib 0.18.5` is present only in the Linux GTK3 path.
  The M0 UI handles public profile labels and no secrets. Remove this exception
  as soon as the Dioxus/Wry graph uses `glib >=0.20`.
- `RUSTSEC-2026-0097` affects `rand` when a custom logger recursively calls
  thread RNG while it reseeds. The advisory's affected range also covered
  `rand 0.7.0-0.8.5`; the workspace's own direct pin sat inside it until the
  2026-08-19 bump to `=0.8.7` (fixed release), so the exception now scopes
  only the remaining `rand 0.7.3` occurrence: a build dependency of
  `phf_codegen -> selectors -> kuchikiki -> Wry` that Oxid neither configures
  nor calls at runtime. Remove it when Wry's parser graph no longer resolves
  `rand 0.7`.

## Other unmaintained transitive crates

- `RUSTSEC-2024-0370` (`proc-macro-error`) is used by GTK3 proc macros.
- `RUSTSEC-2024-0436` (`paste`) is used by Dioxus desktop's image-codec graph.
- `RUSTSEC-2025-0057` (`fxhash`) is used by Wry's HTML parser.

Each has no compatible safe upgrade at the Oxid boundary. They carry maintenance
risk but no vulnerability described by the advisory. Remove each exception when
its owning upstream graph drops the crate.

## Midnight ledger maintenance advisory

- `RUSTSEC-2025-0141` classifies `bincode 2.0.1` as unmaintained and reports no
  vulnerability or patched version. The 2026-11-20 Ledger 9 review used a
  locked normal-edge inverse tree for the `preview-portal` iOS Simulator
  target at `a9a953ed3fe85ab960ac66b17fa36d319db0c039`. It found
  `midnight-zk-stdlib 1.3.0` in the mixed-era replay cohort and
  `midnight-zk-stdlib 2.4.0` in the current proof cohort. Both depend on
  `bincode 2.0.1`. It is present in the app's runtime dependency graph.
- Keep the exception limited to development qualification pending a
  production release decision. [#10](https://github.com/betsudo/oxid/issues/10)
  tracks upstream replacement. Before dropping the exception, verify the old
  dependency is absent and compare encoded historical replay state and native
  Ledger 9 proof interoperability against the current pins.

## Subxt submission-graph advisories

- `RUSTSEC-2026-0173` classifies `proc-macro-error2 2.0.1` as unmaintained.
  It is an active build-time dependency of `subxt-macro 0.44.3`; it is not
  linked as runtime wallet logic. The reviewed Subxt submission surface matches
  the prototype, and the latest Subxt release checked on 2026-08-12 still used
  the same macro dependency. Remove the exception when Subxt migrates, or when
  Oxid replaces the aggregate Subxt client behind the submission adapter.
- `RUSTSEC-2025-0161` classifies `libsecp256k1 0.7.2` as unmaintained.
  `RUSTSEC-2026-0002` and `RUSTSEC-2026-0253` describe soundness defects in
  `lru 0.12.5`. These packages are present only in Cargo's resolved optional
  `subxt-lightclient -> smoldot` lockfile graph. Oxid does not enable Subxt's
  light-client feature, and `cargo tree` confirms neither package is in the
  enabled native or WebAssembly trees. Cargo audit scans every lockfile package,
  including disabled optionals, so the exact IDs are ignored to preserve a
  deny-by-default gate without claiming they execute.
- Enabling Subxt light-client support is forbidden under these exceptions. It
  requires an ADR/dependency review and removal or replacement of the affected
  packages first.
- `RUSTSEC-2026-0344` affects `ruzstd 0.8.3`, which is locked through the same
  optional light-client graph. The gate treats this exact advisory and version
  as inactive only if a locked inverse Cargo tree is empty with all workspace
  features, platforms, and dependency kinds enabled for inspection. A failed
  graph query or any reachable path fails the gate. Remove this check when
  Subxt stops resolving the affected decompressor. See #1197.

## Temporary Ledger 9 proving dependency exception

- [RUSTSEC-2026-0387](https://rustsec.org/advisories/RUSTSEC-2026-0387.html)
  applies to the active `crypto-bigint 0.5.5` dependency reached through the
  pinned Midnight ZK and Compact curve dependencies. It can expose
  secret-dependent timing. Oxid's direct custody dependencies resolve to the
  fixed version, and the upstream selected graph still includes `0.5.5`.
- The gate reports and accepts only that advisory and package version through
  December 2, 2026 UTC. It denies the finding again on December 3. The
  exception accepts residual risk while the shared Ledger 9 dependency cohort
  is repaired. [Oxid #1197](https://github.com/betsudo/oxid/issues/1197) tracks
  compatible upstream pins, focused cryptographic regression tests, and
  removal of the exception.
- The locked graph still reaches `elliptic-curve 0.13.8` through
  `midnight-curves 0.3.1` and Compact's `p256 0.13.2` pin. The advisory's
  fixed range starts at `crypto-bigint 0.7.6`, outside the current
  `crypto-bigint 0.5` requirement. A compatible upgrade must cover Compact,
  the pinned Midnight ZK/Ledger cohort, and legacy replay dependencies.
  The currently selected Subxt light-client cohort still resolves
  `ruzstd 0.8.3` in the lockfile. Keep its graph-reachability guard until
  the selected Subxt release resolves the patched decompressor.

## Temporary Ledger 9 Dalek exception

- [RUSTSEC-2026-0620](https://rustsec.org/advisories/RUSTSEC-2026-0620.html)
  affects the AVX-512 backend. For `curve25519-dalek 4.1.3`, that backend
  requires nightly Rust on an eligible x86-64 CPU. Oxid's reviewed build
  profiles use stable Rust. The active dependency is Midnight's
  `midnight-curves`. Subxt's disabled light-client graph also locks 4.1.3.
- The 5.x dependency is locked to the patched `5.1.0`. The gate accepts
  only this advisory on `4.1.3` through December 30, 2026 UTC and reports the
  exception on every affected run. [Oxid #1250](https://github.com/betsudo/oxid/issues/1250)
  tracks the compatible upgrade and removal of the exception.

## Yanked crate versions

A yank is a **withdrawal** notice, not a vulnerability. `Cargo.lock` pins the
exact bytes by checksum, so a yanked-but-pinned dependency is byte-identical to
the one already audited: a yank removes a version from *new* resolution and
changes nothing already resolved. Yanks carry no advisory ID, so they cannot be
expressed in the ignore list above.

Permitted yanks are therefore listed in `allowed_yanked` in
`scripts/check-advisories.sh` as `name@version`, and **anything yanked and not
listed there still fails the gate**.

- **`arrayref@0.3.9`** — issue #113. Versions 0.3.5 through 0.3.9 were all
  yanked on 2026-08-20, and the replacement 0.3.10, published the same day, adds
  a normal dependency on `proc-macro1`: created that day, nine total downloads,
  owned by `dtolney` with the display name "David Tolnay" and a repository URL
  inside `dtolnay`'s namespace, carrying build-dependencies `ureq`, `rustls`,
  and `base64` — build-time network access in a crate that replaces one with no
  dependencies at all. Remaining on the checksum-pinned 0.3.9 is the safe
  action; updating is the unsafe one. Revisit when upstream resolves the
  suspected account compromise, and re-read the replacement's dependency diff
  before removing this entry.

## Enforcement

- New advisory IDs fail CI.
- The quality gate evaluates Cargo audit's JSON report: **any** vulnerability
  fails, and any `unmaintained` or `unsound` finding outside the ignore list
  above fails. Only the `yanked` class is judged against `allowed_yanked`,
  because `cargo audit --deny` has no granularity below the whole class.
- That policy is covered by fixture tests: a clean report and a permitted yank
  pass; a non-permitted yank, an unmaintained finding, and a vulnerability each
  fail. Re-run them when the gate changes — a gate that cannot fail is worse
  than no gate.
- Cargo deny independently enforces license, source, wildcard, and duplicate
  dependency policy.
- Production custody work cannot proceed while an applicable unsoundness
  exception remains unreviewed.
