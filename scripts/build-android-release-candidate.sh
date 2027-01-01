#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0

# Build and statically certify an arm64 Android release candidate. This command
# deliberately never queries adb or selects a device/AVD.
set -euo pipefail
umask 077

repository_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repository_root"

# shellcheck source=scripts/lib/android-java.sh
source "$repository_root/scripts/lib/android-java.sh"

android_sdk="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}"
build_tools_version="${OXID_ANDROID_BUILD_TOOLS_VERSION:-35.0.0}"
ndk_version="${OXID_ANDROID_NDK_VERSION:-27.0.12077973}"
application_compile_sdk="34"
plugin_compile_sdk="35"
candidate_directory="$repository_root/target/android-release-candidate"
lock_directory="$candidate_directory/.build.lock"

fail() {
  echo "android release candidate: $*" >&2
  exit 1
}

validate_portal_input() {
  local label="$1" path="$2" digest="$3"
  [[ "$path" = /* && -f "$path" && ! -L "$path" && "$digest" =~ ^[0-9a-f]{64}$ ]] \
    && [ "$(shasum -a 256 "$path" | awk '{print $1}')" = "$digest" ] \
    || fail "$portal_label $label path or digest is invalid"
}

portal_profile="${OXID_MOBILE_PORTAL_PROFILE:-unavailable}"
dynamic_issuers="${OXID_MOBILE_DYNAMIC_PREPROD_ISSUERS:-0}"
dioxus_release=true
rust_profile="android-release"
dioxus_mode="release"
release_args=(--release)
mobile_features="mobile,standalone-development"
artifact_directory="$candidate_directory"
receipt_schema="oxid-android-release-candidate-receipt-v1"
case "$portal_profile" in
  unavailable) ;;
  preview|preprod)
    command -v shasum >/dev/null 2>&1 || fail "required command 'shasum' is missing"
    case "$portal_profile" in
      preview) portal_label=Preview; profile_prefix=OXID_BUILD_PREVIEW ;;
      preprod) portal_label=PreProd; profile_prefix=OXID_BUILD_PREPROD ;;
    esac
    trust_root_path_name="${profile_prefix}_TRUST_ROOT_PATH"
    trust_root_digest_name="${profile_prefix}_TRUST_ROOT_SHA256"
    signed_profile_path_name="${profile_prefix}_SIGNED_PROFILE_PATH"
    signed_profile_digest_name="${profile_prefix}_SIGNED_PROFILE_SHA256"
    trust_root_digest="${!trust_root_digest_name:-}"
    signed_profile_digest="${!signed_profile_digest_name:-}"
    validate_portal_input "trust root" "${!trust_root_path_name:-}" "$trust_root_digest"
    validate_portal_input "signed profile" "${!signed_profile_path_name:-}" "$signed_profile_digest"
    validate_portal_input "Portal manifest" "${OXID_BUILD_PORTAL_DEPLOYMENT_MANIFEST_PATH:-}" "${OXID_BUILD_PORTAL_DEPLOYMENT_MANIFEST_SHA256:-}"
    mobile_features="$portal_profile-portal"
    artifact_directory="$candidate_directory/$portal_profile"
    receipt_schema="oxid-android-$portal_profile-candidate-receipt-v1"
    ;;
  *) fail "OXID_MOBILE_PORTAL_PROFILE must be 'unavailable', 'preview', or 'preprod' for Android candidate builds" ;;
esac
if [ -n "${OXID_PRIVATE_PREPROD_PROJECT_ID_FILE+x}" ]; then
  [ "$portal_profile" = preprod ] && [ -z "${CI+x}" ] \
    || fail "private PreProd project ID inputs require a local PreProd build"
  artifact_directory="$candidate_directory/preprod-private"
  receipt_schema="oxid-android-preprod-private-receipt-v1"
fi
case "$dynamic_issuers" in
  0) ;;
  1)
    [ "$portal_profile" = preprod ] && [ -z "${CI+x}" ] \
      || fail "dynamic issuer testing requires a local PreProd build"
    mobile_features="$mobile_features,development-dynamic-preprod-issuers"
    dioxus_release=false
    rust_profile="android-dev"
    release_args=()
    dioxus_mode="debug"
    artifact_directory="$candidate_directory/preprod-demo"
    receipt_schema="oxid-android-preprod-demo-receipt-v1"
    ;;
  *) fail "OXID_MOBILE_DYNAMIC_PREPROD_ISSUERS must be 0 or 1" ;;
esac
for input in OXID_ANDROID_DEMO_DIOXUS_BIN OXID_ANDROID_DEMO_DIOXUS_SHA256 \
    OXID_ANDROID_DEMO_DID_DIR OXID_ANDROID_DEMO_DID_MANIFEST_SHA256; do
  if [[ -n "${!input+x}" ]] && [ "$dynamic_issuers" != 1 ]; then
    fail "cached demo inputs require the private PreProd demo profile"
  fi
done
artifact="$artifact_directory/oxid-app-arm64-v8a-release.apk"
if [ "$dynamic_issuers" = 1 ]; then
  artifact="$artifact_directory/oxid-app-arm64-v8a-demo.apk"
fi
receipt="$artifact_directory/receipt.json"
app_dir="$repository_root/target/dx/oxid-app/$dioxus_mode/android/app"
raw_artifact="$app_dir/app/build/outputs/apk/debug/app-debug.apk"
gradle_build_file="$app_dir/build.gradle.kts"
gradle_wrapper_properties="$app_dir/gradle/wrapper/gradle-wrapper.properties"

# Cargo honors these ambient settings ahead of the certified rustup toolchain
# and fixed linker flags, so their presence makes the build non-hermetic.
for cargo_override in \
  RUSTC \
  RUSTC_WRAPPER \
  RUSTC_WORKSPACE_WRAPPER \
  CARGO_BUILD_RUSTC \
  CARGO_BUILD_RUSTC_WRAPPER \
  CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER \
  CARGO_ENCODED_RUSTFLAGS; do
  if [[ -n "${!cargo_override+x}" ]]; then
    fail "ambient Rust override $cargo_override is not allowed"
  fi
done

# HEAD and its tree identify source inputs only when no tracked or untracked
# source changes exist. Ignored generated outputs (including target/) remain
# allowed so this command can write its artifact and receipt.
source_worktree_is_clean() {
  [ -z "$(git status --porcelain --untracked-files=all)" ]
}
source_worktree_is_clean \
  || fail "source worktree is not clean; refusing to build an unverifiable receipt"
head="$(git rev-parse HEAD)"
tree="$(git rev-parse 'HEAD^{tree}')"

oxid_android_select_java

# A failed rerun must not leave a previous candidate or receipt looking current.
# These are private, ignored outputs owned exclusively by this command.
mkdir -p "$artifact_directory"
mkdir "$lock_directory" 2>/dev/null \
  || fail "another Android release-candidate build owns $lock_directory"
trap 'rmdir -- "$lock_directory"' EXIT
rm -f -- "$artifact" "$receipt" "$receipt.tmp"

for command_name in nix rustup java node jq shasum; do
  command -v "$command_name" >/dev/null 2>&1 || fail "required command '$command_name' is missing"
done
[ -n "$android_sdk" ] || fail "ANDROID_HOME or ANDROID_SDK_ROOT is required"
platform_revision() {
  local api="$1" role="$2" revision
  [ -d "$android_sdk/platforms/android-$api" ] || fail "$role Android platform API $api is not installed"
  [ -f "$android_sdk/platforms/android-$api/source.properties" ] || fail "$role Android platform API $api has no package revision"
  revision="$(awk -F= '$1 ~ /^[[:space:]]*Pkg.Revision[[:space:]]*$/ { value=$2; gsub(/^[[:space:]]+|[[:space:]]+$/, "", value); print value; exit }' "$android_sdk/platforms/android-$api/source.properties")"
  [ -n "$revision" ] || fail "$role Android platform API $api has no package revision"
  printf '%s' "$revision"
}
application_sdk_platform_revision="$(platform_revision "$application_compile_sdk" application)"
plugin_sdk_platform_revision="$(platform_revision "$plugin_compile_sdk" native-plugin)"
aapt="$android_sdk/build-tools/$build_tools_version/aapt"
zipalign="$android_sdk/build-tools/$build_tools_version/zipalign"
[ -x "$aapt" ] && [ -x "$zipalign" ] || fail "Android build-tools $build_tools_version with aapt and zipalign is not installed"
apksigner="$android_sdk/build-tools/$build_tools_version/apksigner"
if [ "$portal_profile" != unavailable ] && [ ! -x "$apksigner" ]; then
  fail "Android build-tools $build_tools_version with apksigner is required for $portal_label"
fi
build_tools_properties="$android_sdk/build-tools/$build_tools_version/source.properties"
[ -f "$build_tools_properties" ] || fail "Android build-tools $build_tools_version has no package revision"
[ "$(awk -F= '$1 ~ /^[[:space:]]*Pkg.Revision[[:space:]]*$/ { value=$2; gsub(/^[[:space:]]+|[[:space:]]+$/, "", value); print value; exit }' "$build_tools_properties")" = "$build_tools_version" ] \
  || fail "Android build-tools directory does not report $build_tools_version"
android_ndk="$android_sdk/ndk/$ndk_version"
[ -d "$android_ndk" ] || fail "Android NDK $ndk_version is not installed"
[ "$(awk -F= '$1 ~ /^[[:space:]]*Pkg.Revision[[:space:]]*$/ { value=$2; gsub(/^[[:space:]]+|[[:space:]]+$/, "", value); print value; exit }' "$android_ndk/source.properties")" = "$ndk_version" ] \
  || fail "Android NDK directory does not report $ndk_version"

# The receipt deliberately records only versions and immutable identities. It
# contains no local paths, devices, signing configuration, or app data.
nix_version="$(nix --version)"
nixpkgs_revision="$(nix flake metadata --json | jq -er '.locks.nodes.root.inputs.nixpkgs as $node | .locks.nodes[$node].locked.rev')"
rust_toolchain_bin="$(dirname -- "$(rustup which cargo)")"
rustc_version="$("$rust_toolchain_bin/rustc" --version)"
cargo_version="$("$rust_toolchain_bin/cargo" --version)"
java_home="$JAVA_HOME"
java_version="$("$java_home/bin/java" -version 2>&1 | head -n 1)"
java_major="$OXID_ANDROID_JAVA_MAJOR"

rustup target add aarch64-linux-android
if [ -n "${OXID_ANDROID_DEMO_DIOXUS_BIN:-}${OXID_ANDROID_DEMO_DIOXUS_SHA256:-}" ]; then
  dioxus_cli="${OXID_ANDROID_DEMO_DIOXUS_BIN:-}"
  validate_portal_input "Dioxus CLI" "$dioxus_cli" "${OXID_ANDROID_DEMO_DIOXUS_SHA256:-}"
else
  dioxus_output="$(nix build .#dioxus-cli --no-link --print-out-paths)"
  dioxus_cli="$dioxus_output/bin/dx"
fi
[ -x "$dioxus_cli" ] || fail "selected Dioxus CLI is not executable"

if [ "$portal_profile" != unavailable ]; then
  if [ -n "${OXID_ANDROID_DEMO_DID_DIR:-}${OXID_ANDROID_DEMO_DID_MANIFEST_SHA256:-}" ]; then
    did_artifacts_dir="${OXID_ANDROID_DEMO_DID_DIR:?the reviewed DID artifact path is required}"
    validate_portal_input "DID artifact manifest" "$did_artifacts_dir/manifest.json" \
      "${OXID_ANDROID_DEMO_DID_MANIFEST_SHA256:-}"
  else
    did_artifacts_dir="$(nix build .#midnight-did-ledger9-zkir --no-link --print-out-paths)"
  fi
  [ -f "$did_artifacts_dir/manifest.json" ] || fail "signed $portal_label candidate is missing the native DID artifact manifest"
  did_manifest_sha256="$(shasum -a 256 "$did_artifacts_dir/manifest.json" | awk '{print $1}')"
  export OXID_MIDNIGHT_DID_ARTIFACTS_DIR="$did_artifacts_dir"
fi

build() {
  local rustflags="${1:-}"
  ANDROID_HOME="$android_sdk" \
  ANDROID_SDK_ROOT="$android_sdk" \
  ANDROID_NDK_HOME="$android_ndk" \
  JAVA_HOME="$java_home" \
  RUSTC="$rust_toolchain_bin/rustc" \
  RUSTC_WRAPPER= \
  RUSTC_WORKSPACE_WRAPPER= \
  RUSTFLAGS="$rustflags" \
  GRADLE_OPTS="-Dorg.gradle.daemon=false -Dorg.gradle.workers.max=1" \
  KOTLIN_COMPILER_EXECUTION_STRATEGY=in-process \
  PATH="$rust_toolchain_bin:$java_home/bin:$android_sdk/platform-tools:/usr/bin:$PATH" \
    "$dioxus_cli" build \
      --android \
      ${release_args[@]+"${release_args[@]}"} \
      --package oxid-app \
      --no-default-features \
      --features "$mobile_features" \
      --target aarch64-linux-android \
      --locked
}

# The measured NDK r27 build requires both documented flags for 16 KiB ELF
# LOAD alignment. Build exactly once with the permanent configuration.
linker_flags="-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-z,common-page-size=16384"
receipt_linker_flags="$linker_flags"
if [ "$dynamic_issuers" = 1 ]; then
  linker_flags="$linker_flags -C link-arg=-Wl,--version-script=$repository_root/scripts/android-exports.map"
  receipt_linker_flags="$receipt_linker_flags -C link-arg=-Wl,--version-script=scripts/android-exports.map"
  python3 scripts/package-mobile-icons.py android-clean "$app_dir"
fi
# Require this invocation to produce the APK before taking the private snapshot.
rm -f -- "$raw_artifact"
build "$linker_flags"
[ -f "$raw_artifact" ] || fail "Dioxus did not create the Android APK"
if [ "$dynamic_issuers" = 1 ]; then
  python3 scripts/package-mobile-icons.py android "$app_dir"
  "$app_dir/gradlew" --project-dir "$app_dir" --no-daemon --max-workers=1 :app:assembleDebug
fi

# Snapshot the Dioxus output before any inspection. Every later check and the
# receipt digest describe this private, deterministic copy—not mutable output.
cp "$raw_artifact" "$artifact"
chmod 600 "$artifact"

node scripts/android-verify-16k.mjs "$artifact"
"$zipalign" -c -P 16 -v 4 "$artifact"
portal_binding=null
if [ "$portal_profile" != unavailable ]; then
  signature_report="$("$apksigner" verify --print-certs "$artifact")" || fail "$portal_label APK signature verification failed"
  signer_sha256="$(printf '%s\n' "$signature_report" | awk '/^Signer #[0-9]+ certificate SHA-256 digest: / { print $NF }')"
  [[ "$signer_sha256" =~ ^[0-9a-f]{64}$ ]] || fail "$portal_label APK must have exactly one SHA-256 signer fingerprint"
  portal_binding="$(jq -cn \
    --arg network "$portal_profile" \
    --arg features "$mobile_features" \
    --arg trustRootSha256 "$trust_root_digest" \
    --arg signedProfileSha256 "$signed_profile_digest" \
    --arg portalManifestSha256 "$OXID_BUILD_PORTAL_DEPLOYMENT_MANIFEST_SHA256" \
    --arg didArtifactManifestSha256 "$did_manifest_sha256" \
    --arg signerSha256 "$signer_sha256" \
    '{network:$network,features:$features,trustRootSha256:$trustRootSha256,signedProfileSha256:$signedProfileSha256,portalManifestSha256:$portalManifestSha256,didArtifactManifestSha256:$didArtifactManifestSha256,signerSha256:$signerSha256}')"
fi
apk_badging="$("$aapt" dump badging "$artifact")" || fail "could not inspect APK badging"
apk_package="$(printf '%s\n' "$apk_badging" | awk -F"'" '/^package: / { print $2; exit }')"
apk_abis=()
while IFS= read -r abi; do
  apk_abis+=("$abi")
done < <(printf '%s\n' "$apk_badging" | awk -F"'" '/^native-code: / { for (field = 2; field <= NF; field += 2) print $field; exit }')
apk_compile_sdk="$(printf '%s\n' "$apk_badging" | sed -n "s/^package: .*compileSdkVersion='\([^']*\)'.*/\1/p" | head -n 1)"
apk_min_sdk="$(printf '%s\n' "$apk_badging" | awk -F"'" '/^sdkVersion:/{ print $2; exit }')"
apk_target_sdk="$(printf '%s\n' "$apk_badging" | awk -F"'" '/^targetSdkVersion:/{ print $2; exit }')"
[ "$apk_package" = "io.medianox.oxid" ] || fail "APK package is not io.medianox.oxid"
[ "${#apk_abis[@]}" -eq 1 ] && [ "${apk_abis[0]}" = "arm64-v8a" ] \
  || fail "APK native ABI set is not exactly arm64-v8a"
[ "$apk_compile_sdk" = "$application_compile_sdk" ] || fail "APK application compileSdk is not $application_compile_sdk"
[ "$apk_min_sdk" = "23" ] || fail "APK minSdk is not 23"
[ "$apk_target_sdk" = "35" ] || fail "APK targetSdk is not 35"
apk_abis_json="$(printf '%s\n' "${apk_abis[@]}" | jq -R . | jq -s .)"

gradle_version="$(awk -F= '/^distributionUrl=/ { value=$2; sub(/^.*gradle-/, "", value); sub(/-bin\.zip$/, "", value); print value; exit }' "$gradle_wrapper_properties")"
[ -n "$gradle_version" ] || fail "could not determine the generated Gradle wrapper version"
android_gradle_plugin_version="$(sed -n 's/.*classpath("com\.android\.tools\.build:gradle:\([^"]*\)").*/\1/p' "$gradle_build_file" | head -n 1)"
[ -n "$android_gradle_plugin_version" ] || fail "could not determine the generated Android Gradle Plugin version"

artifact_sha256="$(shasum -a 256 "$artifact" | awk '{ print $1 }')"
artifact_bytes="$(wc -c < "$artifact" | tr -d ' ')"

# Refuse to publish a receipt if source provenance changed while building.
source_worktree_is_clean \
  || fail "source worktree changed during build; refusing to publish receipt"
[ "$(git rev-parse HEAD)" = "$head" ] \
  || fail "source HEAD changed during build; refusing to publish receipt"
[ "$(git rev-parse 'HEAD^{tree}')" = "$tree" ] \
  || fail "source tree changed during build; refusing to publish receipt"

jq -n \
  --arg schema "$receipt_schema" --arg network "$portal_profile" --argjson portal "$portal_binding" \
  --arg artifactName "${artifact##*/}" --argjson dioxusRelease "$dioxus_release" \
  --arg dioxusSha256 "$(shasum -a 256 "$dioxus_cli" | awk '{print $1}')" \
  --arg head "$head" --arg tree "$tree" \
  --arg artifactSha256 "$artifact_sha256" --argjson artifactBytes "$artifact_bytes" \
  --arg nix "$nix_version" --arg nixpkgsRevision "$nixpkgs_revision" \
  --arg rustc "$rustc_version" --arg cargo "$cargo_version" --arg java "$java_version" --arg javaMajor "$java_major" --arg gradle "$gradle_version" \
  --arg applicationCompileSdk "$application_compile_sdk" --arg applicationSdkPlatformRevision "$application_sdk_platform_revision" \
  --arg pluginCompileSdk "$plugin_compile_sdk" --arg pluginSdkPlatformRevision "$plugin_sdk_platform_revision" \
  --arg inspectionBuildTools "$build_tools_version" --arg ndk "$ndk_version" \
  --arg androidGradlePlugin "$android_gradle_plugin_version" --arg packagingBuildToolsSelection "android-gradle-plugin-default" \
  --arg apkPackage "$apk_package" --argjson apkAbis "$apk_abis_json" --arg apkCompileSdk "$apk_compile_sdk" \
  --arg apkMinSdk "$apk_min_sdk" --arg apkTargetSdk "$apk_target_sdk" \
  --arg linkerFlags "$receipt_linker_flags" --arg rustProfile "$rust_profile" \
  --arg gradleVariant "debug" --arg signing "generated-debug" \
  '{schema:$schema,source:{head:$head,tree:$tree},artifact:{name:$artifactName,sha256:$artifactSha256,bytes:$artifactBytes,abis:$apkAbis},tools:{nix:$nix,nixpkgsRevision:$nixpkgsRevision,rustc:$rustc,cargo:$cargo,java:$java,javaMajor:$javaMajor,gradle:$gradle,android:{platforms:{application:{api:$applicationCompileSdk,revision:$applicationSdkPlatformRevision},nativePlugin:{api:$pluginCompileSdk,revision:$pluginSdkPlatformRevision}},inspectionBuildTools:$inspectionBuildTools,ndk:$ndk}},apk:{package:$apkPackage,abis:$apkAbis,compileSdk:$apkCompileSdk,minSdk:$apkMinSdk,targetSdk:$apkTargetSdk},build:{dioxus:{release:$dioxusRelease,rustProfile:$rustProfile,cliSha256:$dioxusSha256},androidWrapper:{gradleVariant:$gradleVariant,signing:$signing,androidGradlePlugin:$androidGradlePlugin,buildToolsSelection:$packagingBuildToolsSelection},linkerFlags:$linkerFlags},checks:{androidVerify16k:"pass",zipalignPage16k:"pass",apkBadging:"pass"}} | if $portal == null then . else . + {($network):$portal} end' \
  >"$receipt.tmp"
chmod 600 "$receipt.tmp"
mv "$receipt.tmp" "$receipt"

echo "android-release-candidate: PASS artifact=${artifact#"$repository_root/"} receipt=${receipt#"$repository_root/"}"
