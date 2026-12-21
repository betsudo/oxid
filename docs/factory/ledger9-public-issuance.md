# Ledger 9 public issuance

Use the [local qualification](ledger9-local-issuance.md) first. Preview is the
first public phase. PreProd adds the separate Blockfrost transport admission
from [#1200](https://github.com/betsudo/oxid/issues/1200). Qualify one iOS
Simulator before the physical-device handoff.

## Sign one deployment

1. Start with the current public chain identity and the reviewed node, indexer,
   and private prover routes. Use fresh wallet and sync state for Preview.
2. Obtain an issuer DID on that chain and verify its Jubjub assertion method
   through the reviewed resolver. Record the exact Portal source lock and
   generate the canonical Ledger 9 Portal deployment manifest.
3. Put the issuer metadata URL, resolver base URL, and exact SHA-256 of the
   manifest in the signed deployment profile. The optional
   `ssi.portalManifestSha256` field is 64 lower-case hexadecimal characters.
   Deliver the exact manifest bytes with that profile.
4. Verify the signed profile and Portal configuration before requesting node
   genesis. The admission requires a same-network issuer DID and an exact
   match for both HTTPS routes. The issuer metadata uses
   `/.well-known/openid-credential-issuer` at the manifest's issuer origin.
   The resolver value is the base URL, including a path prefix when configured.
5. Require the issuer DID, assertion key, metadata, private prover, and
   resolver to be ready before creating an offer. Only use a fresh offer after
   the funded holder's DUST and native DID are ready.

The signature covers the optional manifest digest. A profile that omits it can
still be used for observation. Portal issuance requires the signed digest.
Local and Tailnet use their existing manifest routes. Keep transport
credentials, seeds, proofs, and offer contents out of profile bytes and run
evidence.

## Diagnose an offer from another deployment

Compare the offer's public issuer URL with the issuer origin in the app
artifact's admitted manifest. A Tailnet issuer and a hosted issuer on the
same Midnight network are separate deployments. Oxid reports **This issuer
is not configured in Oxid** before fetching metadata for an unconfigured
issuer. If the selected holder DID belongs to another chain network, the
app asks the user to switch wallets before exchanging the offer code.

To qualify a hosted issuer, ask the deployment owner for a reviewed signed
profile and exact manifest for that origin. The profile binds the network
and genesis, and the manifest binds the issuer DID, its Jubjub assertion
key, the resolver URL, and the deployment's source provenance. The public
discovery endpoints describe the protocol and credential configurations.
The signed inputs establish those deployment bindings. Verify the app
receipt and use a fresh test offer only after admission succeeds.

## Build the Preview app

The owner supplies three immutable public files:

- A reviewed trust root with `keyId`, `verifyingKeyHex` (the 32-byte Ed25519
  public key), `validFromSeconds`, `validUntilSeconds`,
  `minimumProfileSequence`, and optional `revokedAtSeconds`.
- The signed Preview deployment profile for audience `io.medianox.oxid`.
- The canonical Portal deployment manifest whose digest is inside that signed
  profile.

Export the absolute paths and independently reviewed SHA-256 digests:

```sh
export OXID_BUILD_PREVIEW_TRUST_ROOT_PATH=/absolute/path/preview-trust-root.json
export OXID_BUILD_PREVIEW_TRUST_ROOT_SHA256="reviewed-sha256"
export OXID_BUILD_PREVIEW_SIGNED_PROFILE_PATH=/absolute/path/preview-profile.json
export OXID_BUILD_PREVIEW_SIGNED_PROFILE_SHA256="reviewed-sha256"
export OXID_BUILD_PORTAL_DEPLOYMENT_MANIFEST_PATH=/absolute/path/portal-deployment.json
export OXID_BUILD_PORTAL_DEPLOYMENT_MANIFEST_SHA256="reviewed-sha256"
OXID_MOBILE_CUSTODY=native OXID_MOBILE_PORTAL_PROFILE=preview \
  ./bootstrap.sh -- bash scripts/run-ios-simulator.sh build
```

The build verifies the signed profile with the independent trust root and
requires its Portal digest to match. The artifact receipt binds all three
digests. Startup rechecks signature and time validity and admits the exact
HTTPS Portal configuration and issuer key. The wallet opens the saved realm
after this local validation. A worker then checks the live node genesis and
correlates the indexer's finalized block with the node at the same height.

A node or indexer failure leaves saved data available. Oxid resumes eligible
refreshes when the corresponding interfaces become ready. Sending, DUST
registration, and new DID transactions require the supported Ledger codec,
current transaction metadata, and the paired prover. The node can still
reconcile a pending submission during a prover outage.

Open **Settings → Network compatibility** to check again and view the
compiled component versions, observed API versions, and indexer progress.
**Copy diagnostics** includes typed statuses, versions, timestamps, and block
heights. It excludes routes, credentials, wallet identifiers, and payloads.

The Preview feature selects platform custody, native DID deployment, strict
Portal issuance, and the normal camera and link adapters. Wallet profiles,
checkpoints, DID records, encrypted credentials, and recovery journals are
stored in the app data directory scoped by network and genesis.

Deploy the artifact only to the receipt-owned simulator. Preview requires live
qualification. PreProd startup also requires the separate Blockfrost transport.

## Check the PreProd network before starting the wallet

Use the expected genesis from the independently reviewed signed profile.
Supply the PreProd project ID from a private input source that emits only the
credential, such as an owner-readable file. Use the normal local toolchain to
build the operator probe.

```bash
./bootstrap.sh -- cargo build --locked -p oxid-adapter-midnight --example preprod_preflight
target/debug/examples/preprod_preflight "$REVIEWED_PREPROD_GENESIS_HEX"   < "$OXID_PREPROD_PROJECT_ID_FILE"
```

The probe confirms the signed genesis over node WSS and checks the exact hash
of the HTTP indexer tip at the same node height. The node runtime and indexer
protocol at that block must agree on an explicitly supported PreProd Ledger 9
spec. PreProd moved from `2001100` to `2001300` at block 3,762,640 on
2026-12-08. Both specs use transaction version `4`, which the preflight
also checks. Preview retains its separate runtime policy.

Run the authenticated preflight and unsigned call encoding against the live
node with the PreProd project ID already loaded in the local environment:

```bash
cargo test --locked -p oxid-adapter-midnight --features mixed-era-replay \
  --lib live_preprod_runtime_preflight_and_unsigned_call -- --ignored
```

This check exercises current node metadata without submitting a transaction.
The mobile startup and Portal issuance require their own qualification.

## Build and provision the isolated PreProd iOS profile

Use independently reviewed PreProd signed inputs. Export the PreProd trust
root and signed profile paths and SHA-256 pins using the
`OXID_BUILD_PREPROD_TRUST_ROOT_*` and `OXID_BUILD_PREPROD_SIGNED_PROFILE_*`
settings. Pin the Portal deployment manifest the same way as Preview.

```bash
OXID_MOBILE_CUSTODY=native OXID_MOBILE_PORTAL_PROFILE=preprod   ./bootstrap.sh -- bash scripts/run-ios-simulator.sh build
```

Open **Settings → Network compatibility**. Use **Enter project ID**
to supply PreProd access or **Update project ID** to replace a stored ID in
the native secure field. Use **Check again** after saving. The credential
is stored in a device-only Keychain item and stays outside the
app build, the wallet profile, and the UI's state. Startup checks signed
inputs before accessing the credential. The background startup worker
requires the node genesis, the indexed block hash, and the GraphQL
WebSocket acknowledgement to agree with the configured routes.

In **Settings → Proof service**, **On-device** is the default. A signed proof
server URL does not activate external proving. Eligible development builds
offer the reviewed endpoint after an explicit selection and a version check.
Switch back to **On-device** to keep subsequent proof jobs local. A proof
already in progress keeps the choice it started with.

The build links a simulator-only Keychain identity into the simulator
executable. Physical iOS builds use their provisioned application identifier
and Keychain access group. [Apple Keychain entitlement guidance](https://developer.apple.com/documentation/security/errsecmissingentitlement)

For the private hosted demo, use `OXID_MOBILE_DYNAMIC_PREPROD_ISSUERS=1`
with the same signed profile and live resolver for build and deployment.
If the pinned Nix closure is unavailable, the private simulator lane accepts
the reviewed `OXID_IOS_DEMO_DIOXUS_BIN` and `OXID_IOS_DEMO_DIOXUS_SHA256`,
and `OXID_IOS_DEMO_DID_DIR` and `OXID_IOS_DEMO_DID_MANIFEST_SHA256` pairs.
The artifact receipt binds both pins. Keep the inputs outside the checkout
and use the same pairs when installing the signed simulator bundle.

## Build the PreProd Android APK

Use the same independently reviewed PreProd trust root, signed profile and
Portal manifest variables as the iOS build.

```bash
OXID_MOBILE_PORTAL_PROFILE=preprod ./bootstrap.sh -- just android-release-build
```

The launcher writes an ARM64 APK and a private receipt under
`target/android-release-candidate/preprod/`. Verify the receipt's source and
APK digest and the five digests in `.preprod` before installing. Confirm
that the APK signer matches the installed Oxid app and that the version
supports an in-place upgrade. Install on the authorized phone with
`adb -s "$AUTHORIZED_DEVICE" install -r`.

Open **Settings → Network compatibility** and use **Enter project
ID** or **Update project ID**. Save the ID in the Android password prompt and
tap **Check again**. Oxid encrypts the credential with a dedicated Android Keystore key and stores it
in the app's no-backup directory. The signed PreProd build uses a new
genesis-scoped wallet area. Create or restore a PreProd wallet and fund it
with test NIGHT only after the app authenticates the network and prover.

### Build a private Android APK for the hosted PreProd demo

For a local demo with the existing opt-in [dynamic PreProd issuer profile](../design/development-dynamic-preprod-issuers.md),
use a signed PreProd profile and matching Portal manifest containing the approved
live PreProd DID resolver. Set the profile expiry to cover the demo and use a
fresh offer for each run. Keep the trust inputs and any project ID outside the
checkout. If local provisioning is required, set `OXID_PRIVATE_PREPROD_PROJECT_ID_FILE`
to an owner-only file containing the PreProd project ID.

```bash
OXID_MOBILE_PORTAL_PROFILE=preprod OXID_MOBILE_DYNAMIC_PREPROD_ISSUERS=1 \
  ./bootstrap.sh -- just android-release-build
```

The private debug build is written to
`target/android-release-candidate/preprod-demo/` with its exact-head receipt.
The receipt records the APK, signer, signed profile, Portal manifest, native DID
manifest and Dioxus CLI digests. The standard release candidate keeps its
configured issuer policy. If the Nix tool closure is temporarily unavailable,
the local demo path accepts an independently reviewed Dioxus executable
(`OXID_ANDROID_DEMO_DIOXUS_BIN` with `OXID_ANDROID_DEMO_DIOXUS_SHA256`) and a
matching Ledger 9 DID artifact directory (`OXID_ANDROID_DEMO_DID_DIR` with
`OXID_ANDROID_DEMO_DID_MANIFEST_SHA256`). Use absolute paths and exact digest
pins for both pairs.

Before an in-place install, rehash the exact APK, compare its certificate with
the installed package, and confirm the target profile's network and genesis.
Use the same APK for upgrade and issuance qualification. Confirm the existing
wallet, DID and credential still open after the upgrade, then run one fresh
offer and reopen Oxid to confirm the new credential survived process restart.

## Replay wallet history across the Ledger 9 upgrade

The Preview and PreProd indexers retain legacy DUST and shielded history.
Oxid's public Portal build includes the native Ledger 8 decoder for that
history and selects the decoder from each event's `protocolVersion`. A
missing or invalid version, a wire-format mismatch, or a return to Ledger 8
after Ledger 9 stops replay at the most recent durable checkpoint.

The DUST cursor survives the transition. The Ledger 9 DUST tree starts empty
and replays the new era's registrations. Shielded replay carries its
commitment tree, owned notes, and observed outputs into Ledger 9. The wallet
releases reservations from legacy pending spends. Checkpoints record the
active ledger era, so a restart resumes with the correct decoder and the
same next cursor. Historical checkpoints can report progress while live
synchronization catches up. The native worker can reopen the stream from its
latest durable cursor when a replay window fills. This keeps sync progress
visible while retaining the overall session deadline. Transaction preparation
requires a current Ledger 9 result. When a public checkpoint's saved
cursors match, the wallet asks the indexer for that event again to learn the
current watermark. It applies only newer events. Silence or an empty
subscription response does not confirm the saved state.

Run the bounded native regression matrix before public qualification:

```bash
./bootstrap.sh -- cargo test --locked -p oxid-adapter-midnight --lib --features mixed-era-replay
```

The transport fixtures reopen DUST and shielded checkpoints before and after
the transition. They compare the resumed cursors and serialized wallet state
with uninterrupted replay at the same tip, then reject a return to Ledger 8.
Use the signed deployment to qualify real history on Preview and PreProd.
The standalone builds continue to use their Ledger 9 stream.
See [Midnight's Ledger 9 upgrade notes](https://docs.midnight.network/relnotes/ledger-9#detect-the-upgrade-in-your-wallet-or-dapp)
and [Oxid #1212](https://github.com/betsudo/oxid/issues/1212).

## Qualify the public app

Use protected native custody. On the receipt-owned simulator, fund the fresh
holder and open **Wallet status**. When **Review needed** appears under DUST,
open **Review DUST registration**, check the NIGHT amount and maximum DUST fee,
then select **Confirm registration**. Wait for the wallet to confirm the
transaction and refresh its DUST balance automatically. Deploy and resolve the
holder DID, then accept the Portal Digital Passport offer.
Check the encrypted store, replace the app process with its data intact, and
require fresh resolver-backed reverification. Capture exact source and
artifact hashes, non-sensitive results, durations, and simulator cleanup.
Physical-device evidence is a separate run.

The manifest admission boundary is only one prerequisite. Public wallet
composition, actual service readiness, and completion of the full journey
determine demo readiness. Track Preview in
[#1201](https://github.com/betsudo/oxid/issues/1201) and PreProd in
[#1202](https://github.com/betsudo/oxid/issues/1202).

## Prepare the physical Android Preview demo

Finish the Preview and PreProd simulator qualifications first. Use Preview
for the Android handoff in [#1203](https://github.com/betsudo/oxid/issues/1203).
Use the same reviewed Preview trust root, signed profile, Portal manifest,
and independent digests as the simulator qualification. On a clean checkout
of the approved Oxid commit, build the ARM64 test APK without connecting a
device.

```bash
OXID_MOBILE_PORTAL_PROFILE=preview ./bootstrap.sh -- just android-release-build
```

The command builds only the protected Preview composition. Cargo verifies
the signed profile, audience, network, and Portal manifest digest. The build
then checks the packaged ABI, 16 KiB alignment, and exactly one APK signer,
and writes both files under `target/android-release-candidate/preview/`
with their own receipt schema. The receipt binds the signed inputs, native
DID artifact manifest, and signer fingerprint. Compare the Gradle test
signer's fingerprint with the installed Oxid APK's signer before authorizing
an in-place update.

Check the receipt and artifact immediately before handing them to the device
operator.

```bash
(
  set -euo pipefail
  candidate=target/android-release-candidate/preview
  apk="$candidate/oxid-app-arm64-v8a-release.apk"
  receipt="$candidate/receipt.json"
  fail() { printf '%s\n' "$1" >&2; exit 1; }

  jq -e '.schema == "oxid-android-preview-candidate-receipt-v1"
    and .preview.network == "preview" and .preview.features == "preview-portal"' "$receipt" >/dev/null \
    || fail "Invalid Android Preview candidate receipt"
  head="$(git rev-parse --verify HEAD)" || fail "Android Preview source head unavailable"
  test "$head" = "$(jq -er '.source.head' "$receipt")" \
    || fail "Android Preview source head mismatch"
  test "${OXID_BUILD_PREVIEW_SIGNED_PROFILE_SHA256:?}" = "$(jq -er '.preview.signedProfileSha256' "$receipt")" \
    || fail "Android Preview signed profile mismatch"
  test "${OXID_BUILD_PREVIEW_TRUST_ROOT_SHA256:?}" = "$(jq -er '.preview.trustRootSha256' "$receipt")" \
    || fail "Android Preview trust root mismatch"
  test "${OXID_BUILD_PORTAL_DEPLOYMENT_MANIFEST_SHA256:?}" = "$(jq -er '.preview.portalManifestSha256' "$receipt")" \
    || fail "Android Preview Portal manifest mismatch"
  apk_digest="$(shasum -a 256 "$apk" | cut -d' ' -f1)" || fail "Android Preview APK unreadable"
  test "$apk_digest" = "$(jq -er '.artifact.sha256' "$receipt")" \
    || fail "Android Preview APK digest mismatch"
)
```

When the owner authorizes the exact physical device and confirms signer
continuity, install the verified APK.

```bash
adb -s "$AUTHORIZED_DEVICE" install -r target/android-release-candidate/preview/oxid-app-arm64-v8a-release.apk
```

If Android rejects the signature or version, resolve the signing or version
issue before proceeding. Preserve the owner's wallet data throughout the
demo. Use a separate protected test wallet for the public journey.

Open Oxid and wait for the wallet to finish startup. Follow the public
qualification steps with a fresh Portal QR displayed on a separate screen. After issuance, terminate and relaunch the app with its
data intact and verify the restored credential against the public resolver.
Record the verified source and APK digests, signer fingerprint, chain
identity, and non-sensitive outcomes. The handoff is `READY` when the
simulator qualifications, approved signed install, physical scan, issuance,
encrypted restart, and fresh reverification all pass. Record `NOT_READY`
with the first unmet prerequisite otherwise.
