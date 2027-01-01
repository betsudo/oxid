# Install Oxid on a physical iPhone

Use this runbook to build Oxid from a fresh clone and install a developer-signed
app on an iPhone you control. The repository's `just ios-*` commands are for
Simulator. Start with the standalone smoke build to verify installation, camera
permission, navigation, and native custody without a blockchain account.
The standalone workflow needs only the public checkout and the developer's
own Xcode signing account. Codex and Claude Code can follow this page directly.

Choose one profile before compiling:

| Goal | Cargo features | Inputs |
| --- | --- | --- |
| First install and wallet UI smoke | `mobile,standalone-native-custody` | Mac, iPhone, and your own Apple development signing |
| Live PreProd and credential issuance | `preprod-portal` | Apple signing plus a current signed PreProd profile, matching trust root and Portal manifest, and your own PreProd Blockfrost project ID |

## 1. Prepare the Mac and iPhone

1. Install full Xcode from Apple and open it once to finish setup. Install
   the iOS platform components that support the connected iPhone. Use macOS
   and Xcode versions compatible with each other and the phone's iOS version.
2. Install [Nix](https://nixos.org/download/) with the `nix-command` and
   `flakes` features enabled. Install [Rustup](https://rustup.rs/) and open
   a shell where `rustup` is on PATH. The device build uses Rustup for the
   iPhoneOS target and Nix for the pinned Dioxus CLI and packaging tools.
   Check disk space and swap before the first build.
3. In **Xcode → Settings → Apple Accounts**, sign in with your own Apple Account.
   Select your Personal Team or an organization team you can use. Connect the
   iPhone over USB, unlock it, and approve **Trust This Computer** on the
   device. Enable **Settings → Privacy & Security → Developer Mode** on the
   phone and confirm after its restart if iOS asks.
   [Apple device setup](https://developer.apple.com/documentation/xcode/running-your-app-on-simulated-or-physical-devices)
   · [Developer Mode](https://developer.apple.com/documentation/xcode/enabling-developer-mode-on-a-device)
4. In Xcode's device manager, confirm that the phone is available. Record its
   provisioning UDID and select its exact identifier from `devicectl` for the
   install. Those identifiers can differ. Keep them in your local session.

```bash
git clone https://github.com/betsudo/oxid.git
cd oxid
git switch develop
git rev-parse HEAD

# Point at your full Xcode installation when the default is Command Line Tools.
export DEVELOPER_DIR="/Applications/Xcode.app/Contents/Developer"
xcodebuild -version
xcrun --sdk iphoneos --show-sdk-path
xcrun devicectl list devices
df -h .
sysctl vm.swapusage
rustup show active-toolchain
```

The operator handles Apple sign-in, any administrator prompts, device trust,
and the phone's system authentication. A fresh standalone install can use the
operator's own Apple account without an Oxid maintainer's signing keys.

## 2. Build the device bundle

Run these commands from the repository root in Bash. Use the standalone
feature string below for the first install. For PreProd, complete the private
configuration in the final section first and export
`OXID_IOS_FEATURES=preprod-portal`.

```bash
umask 077
export OXID_IOS_FEATURES="${OXID_IOS_FEATURES:-mobile,standalone-native-custody}"
rustup target add aarch64-apple-ios
oxid_rust_bin="$(dirname "$(rustup which cargo)")"

./bootstrap.sh -- bash -c '
  set -euo pipefail
  export DEVELOPER_DIR="$1" IPHONEOS_DEPLOYMENT_TARGET=15.0
  export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}" CARGO_PROFILE_IOS_DEV_DEBUG=0
  unset SDKROOT
  /usr/bin/xcrun --sdk iphoneos --show-sdk-path
  dx_path="$(nix build .#dioxus-cli --no-link --print-out-paths)/bin/dx"
  PATH="$2:/usr/bin:$PATH" "$dx_path" build --ios \
    --package oxid-app --no-default-features --features "$OXID_IOS_FEATURES" \
    --target aarch64-apple-ios --codesign=false --locked
' oxid-iphone-build "$DEVELOPER_DIR" "$oxid_rust_bin"
oxid_bundle="$PWD/target/dx/oxid-app/debug/ios/OxidApp.app"
oxid_executable="$(plutil -extract CFBundleExecutable raw "$oxid_bundle/Info.plist")"
xcrun vtool -show-build "$oxid_bundle/$oxid_executable"
xcrun lipo -archs "$oxid_bundle/$oxid_executable"
```

Check for an ARM64 executable whose platform is `IOS`. The command passes
the full Xcode path into the Nix shell because that shell supplies a macOS SDK
for other targets. The `xcrun` preflight must resolve the physical iPhoneOS SDK
before Cargo starts. The deployment target matches the minimum in
`apps/oxid/Dioxus.toml` and keeps Rust and native dependencies on the same
minimum iOS version.
Rustup selects the toolchain recorded in `rust-toolchain.toml` when these
commands run from the checkout.

## 3. Verify the build and optionally run the simulator smoke

The device build check should report `platform IOS`, `minos 15.0`, and
`arm64`. To test native custody before installing on a phone, create and boot
a disposable iPhone simulator in Xcode, then run the native custody XCTest
against its exact simulator UDID. This test resets Oxid's app data on the
selected simulator. In **Xcode → Settings → Locations → Command Line Tools**
select the full Xcode installation before running this smoke test. The test
runner uses the active selection reported by `xcode-select`.

```bash
xcrun simctl list devices booted
env -u DEVELOPER_DIR xcode-select -p
OXID_IOS_DEVICE="<disposable-simulator-UDID>" ./bootstrap.sh -- just ios-native-custody-smoke
```

Keep the simulator test and device packaging sequential. Device signing,
camera permission, and the final launch are verified on the phone.

## 4. Provision and sign a local copy

For a first install, create a temporary iOS **App** project in Xcode. Use a
unique development bundle ID you control, for example
`com.example.alex.oxiddev`. In **Signing & Capabilities**, select your team and
**Automatically manage signing**. Select the connected physical iPhone and run
the temporary app once. The signed `.app` under **Products** now supplies an
Apple-issued provisioning profile and the development entitlements. Use
**Show in Finder** to get its absolute path.

For updates, keep the same team, bundle ID, and Keychain access groups as the
existing Oxid install. Reuse an eligible provisioning template from the same
team. If signing or installation reports an identity mismatch, stop and
inspect the configuration. The existing installation and its data belong to
that signing identity.

Set these variables to the signed template and authorized iPhone:

```bash
export OXID_PROVISIONED_TEMPLATE_APP="/absolute/path/to/SignedTemplate.app"
export OXID_IOS_DEVICE_ID="exact-device-identifier-from-devicectl"
```

Run the following in the same Bash session as the build. It stages a copy so
each signed artifact can be traced to its source bundle and profile.

```bash
set -euo pipefail
umask 077
: "${OXID_PROVISIONED_TEMPLATE_APP:?select the Xcode-signed app template}"
: "${OXID_IOS_DEVICE_ID:?select the iPhone from devicectl}"
test -f "$OXID_PROVISIONED_TEMPLATE_APP/embedded.mobileprovision"
codesign --verify --strict "$OXID_PROVISIONED_TEMPLATE_APP"

ios_run="$(mktemp -d "$PWD/target/oxid-iphone.XXXXXX")"
signed_bundle="$ios_run/OxidApp.app"
bundle_id="$(plutil -extract CFBundleIdentifier raw "$OXID_PROVISIONED_TEMPLATE_APP/Info.plist")"
codesign -d --entitlements - --xml "$OXID_PROVISIONED_TEMPLATE_APP" > "$ios_run/entitlements.plist"
plutil -lint "$ios_run/entitlements.plist"
codesign -d --extract-certificates="$ios_run/template-cert-" "$OXID_PROVISIONED_TEMPLATE_APP"
signer="$(shasum -a 1 "$ios_run/template-cert-0" | awk '{print $1}')"
security find-identity -v -p codesigning | awk '{print tolower($2)}' | grep -Fx "$signer" >/dev/null

ditto "$oxid_bundle" "$signed_bundle"
./bootstrap.sh -- python3 scripts/package-mobile-icons.py ios "$signed_bundle"
info_plist="$signed_bundle/Info.plist"
plutil -replace CFBundleIdentifier -string "$bundle_id" "$info_plist"
plutil -replace CFBundlePackageType -string APPL "$info_plist"
plutil -replace MinimumOSVersion -string 15.0 "$info_plist"
plutil -lint "$info_plist"
cp "$OXID_PROVISIONED_TEMPLATE_APP/embedded.mobileprovision" "$signed_bundle/embedded.mobileprovision"
for framework in "$signed_bundle"/Frameworks/*.framework; do
  [[ -d "$framework" ]] || continue
  codesign --force --timestamp=none --sign "$signer" "$framework"
done
codesign --force --timestamp=none --generate-entitlement-der --sign "$signer" \
  --entitlements "$ios_run/entitlements.plist" "$signed_bundle"
codesign --verify --deep --strict "$signed_bundle"
git rev-parse HEAD > "$ios_run/source-head.txt"
printf '%s\n' "$OXID_IOS_FEATURES" > "$ios_run/features.txt"
shasum -a 256 "$signed_bundle/$oxid_executable" > "$ios_run/executable.sha256"
```

Review the profile's expiry, application identifier, authorized device, and
team before installing. Decode the profile locally with
`security cms -D -i "$signed_bundle/embedded.mobileprovision"` if necessary.
Keep provisioning output private. The staging commands sign the bundled
Dioxus Swift framework before the outer app.
[Apple signing troubleshooting](https://developer.apple.com/library/archive/technotes/tn2415/_index.html)

## 5. Install and verify

```bash
xcrun devicectl device install app --device "$OXID_IOS_DEVICE_ID" "$signed_bundle"
xcrun devicectl device process launch --device "$OXID_IOS_DEVICE_ID" "$bundle_id"
```

Use the same install command for a same-team update. Xcode's device manager
can also install the signed `.app`. [Manage apps on devices](https://developer.apple.com/documentation/xcode/managing-apps-on-devices)

On the first run, verify
that the app opens, can create a disposable test profile, and can open Wallet,
Documents, and Scan. Approve the camera
permission on the phone and dismiss the scanner. Confirm that your test profile
survives a normal quit and relaunch. Record the source commit, feature string,
signing verification, install result, and smoke test outcome. Keep wallet
material, raw credential offers, and device identifiers out of shared reports.

If installation fails, check Developer Mode, device trust, Xcode compatibility,
profile expiry, and the bundle ID and team identity. Resolve the specific
failure before retrying. Keep any existing app and wallet data intact.

## Optional PreProd and Lace ID Portal

For live issuance, obtain a current review-approved PreProd signed deployment
profile, trust root, Portal deployment manifest, and their SHA-256 pins from the
deployment operator. The [public issuance runbook](ledger9-public-issuance.md)
describes the trust and offer prerequisites. Keep the approved files outside
the checkout. Export each absolute path and the SHA-256 digest supplied with
the handoff:

| Input | Path variable | SHA-256 variable |
| --- | --- | --- |
| Trust root | `OXID_BUILD_PREPROD_TRUST_ROOT_PATH` | `OXID_BUILD_PREPROD_TRUST_ROOT_SHA256` |
| Signed profile | `OXID_BUILD_PREPROD_SIGNED_PROFILE_PATH` | `OXID_BUILD_PREPROD_SIGNED_PROFILE_SHA256` |
| Portal manifest | `OXID_BUILD_PORTAL_DEPLOYMENT_MANIFEST_PATH` | `OXID_BUILD_PORTAL_DEPLOYMENT_MANIFEST_SHA256` |

Use **Settings → Network compatibility → Enter project ID** on the iPhone to
configure your own PreProd Blockfrost project ID. The iOS app stores it in the
device Keychain.

```bash
export OXID_IOS_FEATURES=preprod-portal
did_artifacts="$(nix build .#midnight-did-ledger9-zkir --no-link --print-out-paths)"
export OXID_MIDNIGHT_DID_ARTIFACTS_DIR="$did_artifacts"
```

Repeat the device build, signing, and install with those inputs. Use only a
profile and revision configured for on-device proving. Confirm **Proving →
On device** and both indexer transports in **Network compatibility** before
attempting transactions. Use a test PreProd wallet with NIGHT and DUST and a
finalized holder DID. Then scan a fresh offer from the approved Portal, review
the request, and accept explicitly. Confirm the verified credential appears
in **Documents**. A local install smoke run can be completed while the
PreProd inputs or issuer are unavailable.

## Prompt to give a coding agent

> I am in a fresh Oxid clone on a Mac with my iPhone connected. Read AGENT.md
> and docs/factory/ios-physical-development.md. Prepare the pinned toolchain,
> build the standalone ARM64 iPhone app, and install it on my explicitly
> selected device under my Apple development team. Tell me when my Apple
> sign-in, device trust, Developer Mode, or Xcode provisioning needs manual
> action. Preserve existing apps and wallet data. Verify launch and report the
> source commit, configuration, install result, and remaining checks. Use the
> PreProd profile only if I provide the approved deployment inputs.
