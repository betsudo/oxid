# Wallet approval capability foundation

`oxid-wallet-application` owns `WalletApprovalService`, the closed
`WalletApprovalIntent` operation set, and opaque operation-typed capabilities.
This is process-local authority. Direct `SignWalletDataCommand` and
`DeleteWalletKeyCommand` now require the corresponding opaque capability;
`WalletSensitiveKeyService` consumes it immediately before custody. Backup,
onboarding, recovery and identity/protocol authorization retain their existing intent-pinning contracts. Transfer and DUST registration authorization/submission now request and consume four separately typed capabilities inside their application services.

## Trust and composition

`WalletApprovalService::new(clock)` always uses an unavailable approval port.
It cannot mint approval. A trusted composition root may explicitly inject a
`TrustedWalletApprovalPort` with `with_trusted_port`. Implementations must obtain
explicit approval for the exact structured intent through a trusted surface;
request receipt, remote confirmation booleans, and caller-defined prose are not
approval. Production composition retains the unavailable general approval
port. Signed mobile Preview and PreProd builds can supply the separate
`DustRegistrationApprovalPort`. It receives an exact DUST draft and transition,
checks the network, and obtains fresh device authentication for authorization
and for submission. Direct signing, deletion, and transfer approval stay
unavailable through this composition. Deterministic approving fixtures exist
under `cfg(test)` inside the
application tests and in `crates/composition/tests/direct_key_approval.rs`, a
Cargo integration-test target exercising the production application boundary
with real SHA-256 and recording custody. The repository test
`tests/repository/wallet-approval-boundary-contract.test.mjs` scans tracked Rust
sources, restricts injection/port references to the approval module and these
explicit test and development fixtures, and pins the general production
implementation to unavailable. It scopes the DUST-specific adapter and
composition to the signed native mobile profile.
Negative fixtures cover incoming injection, alias imports, auto-approval and
loss of the test-only fixture gate. Adding a trusted adapter requires deliberately
updating this guard alongside its security review.

The port returns only `TrustedWalletApprovalError::{Denied, Unavailable}`;
the service maps these to its own error taxonomy. The intent enum remains
exhaustive so trusted prompt renderers must handle every operation explicitly;
public error enums are non-exhaustive so callers must fail closed on future
failures. The sealed operation markers still prevent downstream-defined operations.

The closed operations are direct signing, key deletion, transfer authorization, transfer submission, DUST registration authorization and DUST registration submission. Sealed Rust marker
types tie each request and capability to one operation. Cross-operation use is
rejected by the compiler; application consumption also compares the complete
closed intent defensively. Capabilities have no public constructor, serializer,
byte/token accessor, or `Clone`. Sharing references does not copy authority.
A unique service identity rejects capabilities from another composition, even
if profile, digest, clock, and generation coincide.

### Canonical digest precondition

`CanonicalApprovalDigest::from_sha256` wraps 32 bytes; it does **not** compute or
validate canonicalization, SHA-256, or user approval. The trusted caller must
hash an unambiguous, operation-domain-separated canonical command encoding
including the key reference and every payload/command field affecting the
operation. The command boundary must independently reconstruct that digest and
profile from its concrete command for consumption, rather than copy expected
fields from a capability or accept an incoming asserted digest.

The direct-command service derives SHA-256 through `Sha256Port` (production
`SystemSha256`, backed by the pinned sha2 implementation). Its canonical bytes
are four ordered fields, each prefixed by an eight-byte unsigned big-endian byte
length: operation domain, parsed profile identifier, parsed key reference, and
payload. Domains are UTF-8 `oxid.wallet.sign-data.v1` and
`oxid.wallet.delete-key.v1`; deletion's payload is empty. Signing accepts 1 to
65,536 bytes. No incoming asserted digest is accepted. Approval requests and
consumption independently reconstruct the encoding from concrete command fields.
Commands and capabilities redact Debug; approval errors contain only closed
reason codes. Real-hash integration tests pin framing and compare the independently
reconstructed bytes, alongside scope/payload mismatch and custody-call assertions.

Normal, standalone, and headless composition share an unavailable approval
service. No trusted production renderer or approving surface is introduced.
Headless `wallet.key.sign` and `wallet.key.delete` return the fixed code/message
`approval_unavailable` for structurally valid object parameters, including legacy
confirmation prose/booleans and alleged JSON capabilities. Non-object parameters
are rejected earlier by the existing protocol validator as `invalid_params`.
Neither path returns a result or echoes authority. No signature or deletion occurs.
The capability manifest reports these operations unavailable. Other headless
methods, including key generation/listing and their custody labels, are unchanged.

## Lifecycle and consumption

The service captures approval generation and application-clock issue time before
calling the trusted port. Expiry is fixed at issue time plus 120,000 milliseconds,
including prompt time; callers cannot select an absolute expiry or extend TTL.
Checked timestamp overflow returns unavailable before prompting. It checks
generation and time again after approval, before minting.
The exclusive expiry is checked again at consumption, against the injected
trusted clock. Times before the original issue time fail closed with the distinct,
payload-free `approval_clock_went_backwards` diagnostic (no timestamps or IDs). Lock,
profile changes, and lifecycle cancellation must call `invalidate()` on the
shared service; its generation change invalidates both issued and in-flight
approvals. Composition wires invalidation before profile selection and before
protection initialize/unlock/lock, including failed transitions. The consumer
integration test checks both capabilities fail before custody after each of these
transitions. Generation overflow permanently disables that composition rather
than wrapping. Poisoned state and clock failures return unavailable.

Mint/consume generation checks serialize with invalidation. The trusted prompt
runs outside this lock, allowing invalidation while approval is pending.
The ordering decision is to retain `consume -> Result<(), WalletApprovalError>`
rather than issue a transferable consumed witness: a witness could itself be
retained beyond expiry or lifecycle invalidation without atomically fencing the
external effect. Consumers must execute `consume(...)?` immediately before the
protected effect, with no intervening prompt or asynchronous wait. The deterministic
`independent_capabilities_and_consume_before_failed_effect` test proves a failed
effect does not restore approval and an independently approved capability remains
usable. This is an explicit tested ordering contract, not a claim that Rust can
force an arbitrary consumer to call consume. Consumer migration must test the
actual custody call ordering and lifecycle boundary. Later operation failure never
restores authority: retry requires fresh approval. This primitive does not
atomically execute an external custody effect or provide durable recovery.

After issuer, generation and clock validation, consumption compares the
independently reconstructed expected intent before atomically spending the
capability. A mismatch conveys no authority and preserves the capability for its
approved operation; this avoids forcing another trusted prompt after a benign
caller mismatch. Equality is ordinary Rust equality, **not** claimed
constant-time, and the compared digest is not treated as secret. Each changed
digest byte and profile mismatch is tested. No incoming adapter may mint
authority. Successful consumption is irreversible. No registry, token
persistence, or replay-history cleanup is needed: single-use state lives inside
the opaque capability.

## Command/event property matrix

| Command/event | Property and evidence |
| --- | --- |
| Approve then consume | Explicit trusted fixture succeeds once; default composition returns unavailable |
| Replay / duplicate | Second consume returns already-consumed |
| Concurrent consume | Barrier-synchronized eight consumers produce exactly one success |
| Profile or digest mutation | Mismatch is rejected without spending matching authority; all 32 digest-byte mutations tested |
| Cross-operation substitution | Compile-fail doctest; internal defensive enum-mismatch test |
| Cloning / persistence | Clone compile-fail in application; Serialize/Deserialize compile-fail plus positive control in existing storage-json doctest host (no core serde dependency) |
| Expiry / backward clock | Equality at expiry, late approval, and time before issue fail closed |
| Supersession / cancellation | Generation invalidation rejects issued and in-flight approvals |
| Replacement / recovery | A new service rejects old service authority; fresh approval is required |
| Stale approval result | Barrier-controlled generation or expiry change during prompt prevents minting |
| Generation exhaustion / poisoned lock | No wrap or recovery; request, consume and invalidate remain unavailable |
| Effect failure after consume | No restore API exists; replay test proves authority remains spent |
| Duplicate completion callback | Impossible: synchronous port returns once; asynchronous adapters must resolve to one result |
| Diagnostics | Exact redacted Debug assertions; payload-free extensible error codes |

## Direct-command consumer property matrix

| Command/event | Evidence |
| --- | --- |
| Completion | Trusted fixture requests application-derived approval; both commands succeed and increment recording custody once |
| Duplicate / concurrent command | Replay rejected; eight competing consumers have exactly one custody effect per capability |
| Effect failure / recovery | Failed custody leaves capability spent; retry requires new approval, never restoration |
| Replacement | Another service rejects old issuer authority before custody |
| Profile/key/payload mismatch | Independently reconstructed intent mismatch; no custody call; original matching command remains usable |
| Operation mismatch | Command compile-fail doctest rejects signing capability as deletion authority; canonical domains differ |
| Expiry / stale authority | Both consumers reject expiry and generation mismatch before custody |
| Lock/unlock/initialize/profile supersession | Shared invalidation precedes transition; failed adapter transition still invalidates both capabilities |
| Cancellation | Dropping an unused capability abandons it; explicit authority invalidation cancels issued/in-flight approval. There is no asynchronous direct-command worker or cancellation callback |
| Background / late UI completion | No production UI approval producer exists; no UI pending approval can survive background. A future producer must wire lifecycle invalidation before admission |
| Duplicate completion / restart | Synchronous custody returns once; no completion event queue. Capabilities are nonserializable and replacement issuer rejects retained old authority |
| Observability | Redacted command/capability Debug; bounded errors and headless rejection responses never echo payload, prose or alleged authority |

Consumption and an external custody effect are ordered, not one atomic external
transaction. No asynchronous wait or prompt occurs between them. A later lifecycle
transition cannot retract an already-consumed operation; custody still enforces
its own lock/state policy. This preserves the foundation's explicit linearization
contract rather than claiming cross-adapter atomicity.

## Transfer and DUST command/event matrix

The four value-moving transitions use trusted request → independent retained-preview re-read → consume → protected port invocation. Incoming DTO prose/booleans/challenges remain non-authoritative compatibility inputs. Full canonical domain-preview equality binds profile, draft, challenge, network, account, asset identities/amounts, recipient (transfer), allowance (DUST), fee state, inputs, expiry and lifecycle state. This is structured equality, not a caller-asserted digest. ADR-0107 challenge construction is unchanged. Separate submission intent names the immutable authorized retained draft; native transaction bytes remain adapter-private. Capability expiry is the earlier of draft expiry and the existing fixed TTL.

Normal in-memory, headless, native and production compositions default unavailable. `compose_in_memory_with_approvals` is an explicit process-local test/demo dependency-injection entrypoint; it contains no approving producer and is never selected by incoming input or environment. The approving headless fixture exists only in a Cargo integration-test module and accepts only the four movement intents. Shared profile/protection invalidation also applies to the injected composition.

| Event | Evidence / boundary |
| --- | --- |
| Completion | Trusted headless fixture completes transfer/shielded/DUST stages; application tests retain canonical preview and separate DUST spendability semantics |
| Mutation / profile / cross-stage | Four-operation matrix changes every valid structured semantic field and profile, rejects other operation intents, preserves matching authority |
| Duplicate / concurrent / replay | Each operation's matrix has exactly one successful concurrent consume; another consume fails; no conversion between sealed operation types |
| Expiry / supersession / replacement | Draft-expiry equality, service invalidation and issuer replacement reject all four capability types |
| Async stale result | Both DUST transitions suspend on the second preview read; generation, expiry, mutation or stage replacement rejects before effect polling |
| Failure / cancellation / recovery | Both DUST transitions spend before polling a failing or pending effect; dropping the pending caller does not reuse authority and retry requires another trusted decision |
| Duplicate completion | Approval producer is synchronous and returns once; existing adapter lifecycle owns worker-event admission and reconciliation |
| Already-included transfer | Return existing public receipt through status read, without invoking submit or minting another approval |
| Untrusted adapter input | Headless legacy prose/boolean/public challenge and forged authority fail; explicit trusted fixture positive flows remain separate |

Consumption is not an atomic transaction with an external effect. A DUST future can suspend inside the adapter: creating it alone is not execution. The adapter must retain its profile/protection, challenge, retained-draft and lifecycle checks at actual effect admission; a consumed decision cannot be reused after failure/cancellation. Tests prove the application ordering without claiming that a later lock can retract an already-admitted effect. Read-only cancellation/status/reconciliation remain unchanged. No production approving surface is supplied.

Tests are deterministic and use no network, sleeps or real user approval. The
consumer fixture uses recording custody, not a production approving port. The
wallet application suite retains backup/onboarding/recovery intent-pinning coverage.
