# Midnight Ledger 9 dependency review

- Status: Ledger 9 cohort active on `develop`
- Reviewed: 2026-11-18
- Tracking: issues #1191, #1192, and #1193
- Rust: 1.99

## Immutable cohort

Oxid selects one Ledger 9 cohort for its native production graph:

| Component | Revision | Selected API |
| --- | --- | --- |
| `betsudo/midnight-ledger` | `054aaad9a514bc2716fbf19649d4831395608738` | `midnight-ledger-v9 1.0.2`, `midnight-zswap 9.0.1` |
| `betsudo/compact` | `3ddd2a907c53740ec1ec2dcbd535e55be34af280` | Rust runtime `0.2.0`, ABI 54 |
| `betsudo/midnight-zk` | `33b39fa72b806bb398f499fcd9f761b526c9aae6` | `midnight-proofs 0.8.2` |
| `betsudo/midnight-zkir` | `13b5770a5182eb06520ded803065190e5ede3d47` | ZKIR `3.2.1`, schema 20 |
| `betsudo/midnight-identity` | `70272468ad28c4d0040e03f918c9a4661f650af2` | pinned DID/VC Ledger 9 source `0.5.0` |

Preview and PreProd history includes events encoded before the Ledger 9
upgrade. The adapter's optional `mixed-era-replay` feature pins the published
Ledger 8.1.3 decoder cohort with lockfile checksums. That cohort is used only
for historical wallet replay. The Ledger 9 graph continues to own live state,
transaction construction, proving, and DID/VC calls. The source check admits
only the exact replay aliases in `wallet.historicalReplay`. See [the public
issuance runbook](../factory/ledger9-public-issuance.md#replay-wallet-history-across-the-ledger-9-upgrade).

The identity revision includes the Rust/TypeScript DID parity changes from
`betsudo/midnight-identity#122` and the indexed-address fallback from
`betsudo/midnight-identity#120`. The cohort also includes
`betsudo/midnight-identity#124`, which refreshed the Compact compiler to `0.31.223`
and the Rust backend artifact to `0.3.0`. Runtime ABI 54 and IR schema 20
are unchanged.

The immutable Identity revision is the build input. Release qualification
also requires that the exact Identity revision be merged into Identity’s
`develop`, as recorded by `wallet.nativeIdentity.mergeRequiredBeforeRelease`.

## Runtime topology

Development attaches read-only to the designated owner's shared
`midnight-network` stack. `scripts/midnight-attach.sh` validates:

- node `2.1.101` on `http://127.0.0.1:9944`;
- Indexer API v4 on `http://127.0.0.1:8088/api/v4/graphql` and its WebSocket
  companion;
- protocol `2,001,100` and an exact node/indexer block-hash match;
- proof server `9.0.2` on `http://127.0.0.1:6300`.

The attach command never owns the shared Docker lifecycle. An isolated stack
is required for destructive chain-state tests or incompatible revisions.

## Boundaries and risks

Ledger, Compact, proving, and generated types remain inside outgoing adapters.
Oxid domain and application ports use owned types. The Ledger 9 DID runtime
replaces the removed Ledger 8 generated-executor API with typed
`DidContractCall`, `Ledger9DidProvider`, `LedgerIndexerProvider`, and durable
finality reconciliation. The native provider and its qualification are recorded in #1193. Test fixtures
and offline resolution remain separate from live publication evidence.

`scripts/check-midnight-sources.sh` audits the resolved Cargo metadata. It
admits only the five reviewed Git sources above and rejects all previously
selected Ledger 8 revisions, mutable branches, and local paths.
