# Midnight Git source policy

- Status: Ledger 9 source policy selected for milestone 0.3.0
- Reviewed: 2026-11-18
- Tracking: issues #1191–#1195
- ADR: [ADR-0123](../adr/0123-adopt-one-ledger9-ssi-cohort.md)

## Selected cohort

Oxid admits one immutable Ledger 9 cohort. The compatibility manifest in
`config/midnight-integration-compatibility.json` is the machine-readable
authority for repositories, revisions, package versions, protocol, ZKIR
schema, Rust MSRV, and shared-stack releases.

| Repository | Revision | Purpose |
| --- | --- | --- |
| `betsudo/midnight-ledger` | `054aaad9a514bc2716fbf19649d4831395608738` | Ledger 9.1 transaction, state, Zswap, serialization, and cryptography packages |
| `betsudo/compact` | `3ddd2a907c53740ec1ec2dcbd535e55be34af280` | Compact Rust AST/runtime ABI 54 |
| `betsudo/midnight-zk` | `33b39fa72b806bb398f499fcd9f761b526c9aae6` | proving implementation selected by Ledger 9 |
| `betsudo/midnight-zkir` | `13b5770a5182eb06520ded803065190e5ede3d47` | ZKIR 3.2.1, schema 20 |
| `betsudo/midnight-identity` | `70272468ad28c4d0040e03f918c9a4661f650af2` | pinned Ledger 9 DID/VC source |

The identity revision includes the Rust/TypeScript DID parity changes from
`betsudo/midnight-identity#122` and the indexed-address fallback from
`betsudo/midnight-identity#120`. The cohort also includes
`betsudo/midnight-identity#124`, which refreshed the Compact compiler to `0.31.223`
and the Rust backend artifact to `0.3.0`. Runtime ABI 54 and IR schema 20
are unchanged.

The immutable Identity revision is the build input. Release qualification
also requires that the exact Identity revision be merged into Identity’s
`develop`, as recorded by `wallet.nativeIdentity.mergeRequiredBeforeRelease`.

## Required source form

Direct Midnight Git dependencies use HTTPS and a full immutable `rev`:

```toml
midnight-ledger = { package = "midnight-ledger-v9", version = "=1.0.2", git = "https://github.com/betsudo/midnight-ledger", rev = "054aaad9a514bc2716fbf19649d4831395608738", default-features = false }
midnight-compact-runtime = { version = "=0.2.0", git = "https://github.com/betsudo/compact", rev = "3ddd2a907c53740ec1ec2dcbd535e55be34af280", features = ["experimental-functional"] }
midnight-zkir = { version = "=3.2.1", git = "https://github.com/betsudo/midnight-zkir", rev = "13b5770a5182eb06520ded803065190e5ede3d47", default-features = false }
```

Branches, tags, abbreviated revisions, local paths, source rewrites, and a
mixed Ledger 8/Ledger 9 graph are forbidden. Registry packages may remain in
the transitive graph when selected by the reviewed cohort and locked by
`Cargo.lock`; they are not authority to introduce another Git source family.

## Adapter boundary

Ledger, generated Compact, ZKIR, and proving types remain inside outgoing
adapters. Oxid domain and application crates keep owned types and ports. The
source migration does not authorize a fake provider, out-of-band DID
publication, WebView composer, or JavaScript compatibility bridge.

## Enforcement

`scripts/check-midnight-sources.sh` evaluates locked Cargo metadata and rejects:

- unreviewed Git repositories or revisions;
- any previously selected Ledger 8 revision;
- mutable or local-path direct Midnight dependencies;
- the wrong Ledger, Zswap, Compact runtime, DID runtime, or ZKIR package
  version.

`scripts/check-midnight-integration-compatibility.mjs` verifies the declared
cohort, Rust toolchain, shared-stack contract, and product readiness truth.
Both checks are repository gates. The old Ledger 8 record remains only as
historical milestone 0.2.0 evidence.
