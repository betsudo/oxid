#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0

set -euo pipefail

operation="${1:-${OXID_TARGET_OPERATION:-run}}"
requested_operation="$operation"
case "$operation" in
  build|deploy|ensure|run) ;;
  *)
    echo "Usage: $0 [build|deploy|ensure|run]" >&2
    exit 1
    ;;
esac

if [ "$(uname -s)" != "Darwin" ]; then
  echo "The iOS simulator requires macOS and Xcode." >&2
  exit 1
fi

required_commands=(jq node)
if [ "${OXID_STANDALONE_NETWORK_PROFILE:-simulated}" = "tailnet" ]; then
  required_commands+=(shasum tailscale)
fi
if [ "$operation" != "deploy" ]; then
  required_commands+=(nix rustup)
fi
for command_name in "${required_commands[@]}"; do
  if ! command -v "$command_name" >/dev/null 2>&1; then
    echo "Required command '$command_name' is missing." >&2
    exit 1
  fi
done

if [ ! -x /usr/bin/xcrun ] || [ ! -x /usr/bin/xcodebuild ] \
  || [ ! -x /usr/bin/open ] || [ ! -x /usr/bin/plutil ]; then
  echo "Xcode command-line tools are required." >&2
  exit 1
fi

xcode_developer_dir="${OXID_XCODE_DEVELOPER_DIR:-}"
if [ -n "$xcode_developer_dir" ]; then
  if [[ "$xcode_developer_dir" != /* ]] || [ ! -d "$xcode_developer_dir" ] \
    || [ -L "$xcode_developer_dir" ]; then
    echo "OXID_XCODE_DEVELOPER_DIR must select an available absolute Xcode developer directory." >&2
    exit 1
  fi
else
  xcode_developer_dir="$(env -u DEVELOPER_DIR /usr/bin/xcode-select -p)"
fi
if ! DEVELOPER_DIR="$xcode_developer_dir" /usr/bin/xcodebuild -version >/dev/null 2>&1 \
  || ! DEVELOPER_DIR="$xcode_developer_dir" /usr/bin/xcrun --find simctl >/dev/null 2>&1; then
  echo "The selected developer directory does not provide a usable full Xcode installation." >&2
  exit 1
fi

ios_xcrun() {
  DEVELOPER_DIR="$xcode_developer_dir" /usr/bin/xcrun "$@"
}

repository_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repository_root"

portal_profile_authority_directory=""
cleanup_portal_profile_authority() {
  if [ -n "$portal_profile_authority_directory" ]; then
    rm -rf -- "$portal_profile_authority_directory"
  fi
}
trap cleanup_portal_profile_authority EXIT

mobile_custody="${OXID_MOBILE_CUSTODY:-development}"
case "$mobile_custody" in
  development)
    mobile_features="mobile,standalone-development"
    ;;
  native)
    mobile_features="mobile,standalone-native-custody"
    ;;
  *)
    echo "OXID_MOBILE_CUSTODY must be 'development' or 'native'." >&2
    exit 1
    ;;
esac

standalone_network_profile="${OXID_STANDALONE_NETWORK_PROFILE:-simulated}"
tailnet_artifact_binding="none"
case "$standalone_network_profile" in
  simulated)
    ;;
  local)
    if [ "$mobile_custody" != "development" ]; then
      echo "OXID_STANDALONE_NETWORK_PROFILE=local requires development custody." >&2
      exit 1
    fi
    mobile_features="$mobile_features,standalone-local"
    ;;
  tailnet)
    if [ "$mobile_custody" != "development" ]; then
      echo "OXID_STANDALONE_NETWORK_PROFILE=tailnet requires development custody." >&2
      exit 1
    fi
    "$repository_root/scripts/standalone-tailnet-routes.sh" status >/dev/null
    tailnet_receipt="$repository_root/target/standalone-tailnet-routes/receipt.json"
    tailnet_dns_name="$(jq -r '.dnsName' "$tailnet_receipt")"
    indexer_port="$(jq -r '.routes[] | select(.name == "indexer") | .port' "$tailnet_receipt")"
    node_port="$(jq -r '.routes[] | select(.name == "node") | .port' "$tailnet_receipt")"
    proof_port="$(jq -r '.routes[] | select(.name == "proof") | .port' "$tailnet_receipt")"
    OXID_TAILNET_ORIGIN_POLICY_INPUT="$tailnet_dns_name" node "$repository_root/scripts/e2e/tailnet-origin-policy.mjs" --host-env >/dev/null || {
      echo "The receipt does not contain a canonical MagicDNS identity." >&2
      exit 1
    }
    export OXID_BUILD_MIDNIGHT_INDEXER_WS_URL="wss://$tailnet_dns_name:$indexer_port/api/v4/graphql/ws"
    export OXID_BUILD_MIDNIGHT_INDEXER_HTTP_URL="https://$tailnet_dns_name:$indexer_port/api/v4/graphql"
    export OXID_BUILD_MIDNIGHT_NODE_WS_URL="wss://$tailnet_dns_name:$node_port"
    export OXID_BUILD_MIDNIGHT_PROOF_SERVER_URL="https://$tailnet_dns_name:$proof_port"
    tailnet_artifact_binding="$(
      printf '%s\n' \
        "$OXID_BUILD_MIDNIGHT_INDEXER_WS_URL" \
        "$OXID_BUILD_MIDNIGHT_INDEXER_HTTP_URL" \
        "$OXID_BUILD_MIDNIGHT_NODE_WS_URL" \
        "$OXID_BUILD_MIDNIGHT_PROOF_SERVER_URL" \
        | shasum -a 256 | awk '{print $1}'
    )"
    mobile_features="$mobile_features,standalone-tailnet"
    ;;
  *)
    echo "OXID_STANDALONE_NETWORK_PROFILE must be 'simulated', 'local', or 'tailnet' for iOS Simulator." >&2
    exit 1
    ;;
esac

validate_pinned_build_input() {
  local path="$1" digest="$2"
  [[ "$path" = /* && -f "$path" && ! -L "$path" && "$digest" =~ ^[0-9a-f]{64}$ ]] \
    && [ "$(shasum -a 256 "$path" | awk '{print $1}')" = "$digest" ]
}

portal_profile="${OXID_MOBILE_PORTAL_PROFILE:-unavailable}"
dynamic_preprod_issuers="${OXID_MOBILE_DYNAMIC_PREPROD_ISSUERS:-0}"
case "$dynamic_preprod_issuers:$portal_profile" in
  0:*|1:preprod) ;;
  *)
    echo "OXID_MOBILE_DYNAMIC_PREPROD_ISSUERS must be 0, or 1 with the PreProd Portal profile." >&2
    exit 1
    ;;
esac
demo_dx="${OXID_IOS_DEMO_DIOXUS_BIN:-}"
demo_dx_digest="${OXID_IOS_DEMO_DIOXUS_SHA256:-}"
demo_did_dir="${OXID_IOS_DEMO_DID_DIR:-}"
demo_did_digest="${OXID_IOS_DEMO_DID_MANIFEST_SHA256:-}"
demo_cache_binding=""
if [ -n "$demo_dx$demo_dx_digest$demo_did_dir$demo_did_digest" ]; then
  if [ "$dynamic_preprod_issuers" != 1 ] || [ -n "${CI+x}" ]; then
    echo "Cached simulator inputs require the private PreProd demo profile." >&2
    exit 1
  fi
  if ! validate_pinned_build_input "$demo_dx" "$demo_dx_digest" || [ ! -x "$demo_dx" ] \
    || ! validate_pinned_build_input "$demo_did_dir/manifest.json" "$demo_did_digest"; then
    echo "The reviewed simulator tool or DID manifest path or digest is invalid." >&2
    exit 1
  fi
  demo_cache_binding="|demo_cache=$demo_dx_digest/$demo_did_digest"
fi

portal_manifest_path=""
portal_manifest_sha256=""
portal_profile_authority_path=""
portal_profile_authority_sha256=""
portal_artifact_binding=""
case "$portal_profile" in
  unavailable)
    ;;
  local|preview|preprod)
    portal_manifest_path="${OXID_BUILD_PORTAL_DEPLOYMENT_MANIFEST_PATH:-}"
    portal_manifest_sha256="${OXID_BUILD_PORTAL_DEPLOYMENT_MANIFEST_SHA256:-}"
    if ! validate_pinned_build_input "$portal_manifest_path" "$portal_manifest_sha256"; then
      echo "The Portal deployment manifest path or digest is invalid." >&2
      exit 1
    fi
    if [ "$portal_profile" = "local" ]; then
      if [ "$mobile_custody" != "development" ] || [ "$standalone_network_profile" != "local" ]; then
        echo "OXID_MOBILE_PORTAL_PROFILE=local requires the standalone-local development profile." >&2
        exit 1
      fi
      mobile_features="$mobile_features,standalone-portal"
      portal_artifact_binding="|portal_manifest=$portal_manifest_sha256"
    else
      if [ "$mobile_custody" != "native" ] || [ "$standalone_network_profile" != "simulated" ] || \
        [ "${OXID_UI_PROFILE:-user}" != "user" ] || \
        [ "${OXID_MOBILE_PRESENTATION_PROVING:-unavailable}" != "unavailable" ]; then
        echo "OXID_MOBILE_PORTAL_PROFILE=$portal_profile requires the isolated native user profile." >&2
        exit 1
      fi
      public_prefix="OXID_BUILD_$(printf '%s' "$portal_profile" | tr '[:lower:]' '[:upper:]')"
      trust_path_name="${public_prefix}_TRUST_ROOT_PATH"
      trust_digest_name="${public_prefix}_TRUST_ROOT_SHA256"
      profile_path_name="${public_prefix}_SIGNED_PROFILE_PATH"
      profile_digest_name="${public_prefix}_SIGNED_PROFILE_SHA256"
      trust_digest="${!trust_digest_name:-}"
      signed_profile_digest="${!profile_digest_name:-}"
      if ! validate_pinned_build_input "${!trust_path_name:-}" "$trust_digest" || \
        ! validate_pinned_build_input "${!profile_path_name:-}" "$signed_profile_digest"; then
        echo "The signed $portal_profile deployment profile or trust root path or digest is invalid." >&2
        exit 1
      fi
      portal_artifact_binding="|$portal_profile=$signed_profile_digest/$trust_digest/$portal_manifest_sha256"
      mobile_features="$portal_profile-portal"
      if [ "$dynamic_preprod_issuers" = 1 ]; then
        mobile_features="$mobile_features,development-dynamic-preprod-issuers"
      fi
    fi
    ;;
  *)
    echo "OXID_MOBILE_PORTAL_PROFILE must be 'unavailable', 'local', 'preview', or 'preprod' for iOS Simulator." >&2
    exit 1
    ;;
esac

did_artifacts_dir=""
if [ "$portal_profile" != "unavailable" ] && [ "$operation" != "deploy" ]; then
  if [ -n "$demo_did_dir" ]; then
    did_artifacts_dir="$demo_did_dir"
  else
    did_artifacts_dir="$(nix build .#midnight-did-ledger9-zkir --no-link --print-out-paths)"
  fi
fi

ui_profile="${OXID_UI_PROFILE:-user}"
case "$ui_profile" in
  user)
    ;;
  dev)
    mobile_features="$mobile_features,ui-profile-dev"
    ;;
  demo)
    if [ "$mobile_custody" != "development" ] || \
      [ "$standalone_network_profile" != "simulated" ]; then
      echo "OXID_UI_PROFILE=demo requires the simulated development composition." >&2
      exit 1
    fi
    mobile_features="$mobile_features,ui-profile-demo"
    ;;
  *)
    echo "OXID_UI_PROFILE must be 'user', 'dev', or 'demo'." >&2
    exit 1
    ;;
esac

mobile_presentation_proving="${OXID_MOBILE_PRESENTATION_PROVING:-unavailable}"
presentation_artifacts_dir=""
case "$mobile_presentation_proving" in
  unavailable)
    ;;
  artifacts)
    if [ "$mobile_custody" != "native" ]; then
      echo "OXID_MOBILE_PRESENTATION_PROVING=artifacts requires OXID_MOBILE_CUSTODY=native." >&2
      exit 1
    fi
    mobile_features="$mobile_features,standalone-native-proving-artifacts"
    if [ "$operation" != "deploy" ]; then
      presentation_artifacts_dir="$(
        nix build .#presentation-compact-artifacts --no-link --print-out-paths
      )"
    fi
    ;;
  *)
    echo "OXID_MOBILE_PRESENTATION_PROVING must be 'unavailable' or 'artifacts'." >&2
    exit 1
    ;;
esac

case "$(uname -m)" in
  arm64)
    rust_target="aarch64-apple-ios-sim"
    ;;
  x86_64)
    rust_target="x86_64-apple-ios"
    ;;
  *)
    echo "Unsupported macOS architecture: $(uname -m)" >&2
    exit 1
    ;;
esac

device=""
if [ "$operation" != "build" ] && [ "$operation" != "ensure" ]; then
  device="${OXID_IOS_DEVICE:-}"
  if [ -z "$device" ]; then
    device="$(
      ios_xcrun simctl list devices booted -j \
        | jq -r 'first(.devices[][] | select(.isAvailable and (.name | startswith("iPhone"))) | .udid) // empty'
    )"
  fi
  if [ -z "$device" ]; then
    device="$(
      ios_xcrun simctl list devices available -j \
        | jq -r 'first(.devices[][] | select(.isAvailable and (.name | startswith("iPhone"))) | .udid) // empty'
    )"
  fi
  if [ -z "$device" ]; then
    echo "No available iPhone simulator was found." >&2
    exit 1
  fi

  device_state="$(
    ios_xcrun simctl list devices -j \
      | jq -r --arg device "$device" 'first(.devices[][] | select(.udid == $device) | .state) // empty'
  )"
  if [ -z "$device_state" ]; then
    echo "OXID_IOS_DEVICE does not identify an installed simulator: $device" >&2
    exit 1
  fi
  if [ "$device_state" != "Booted" ]; then
    ios_xcrun simctl boot "$device"
  fi

  /usr/bin/open -a Simulator --args -CurrentDeviceUDID "$device"
  ios_xcrun simctl bootstatus "$device" -b
fi

if [ "$portal_profile" = "local" ] && [ "$operation" != "deploy" ]; then
  portal_profile_authority_directory="$(mktemp -d "${TMPDIR:-/tmp}/oxid-portal-profile-ios.XXXXXX")"
  chmod 700 "$portal_profile_authority_directory"
  portal_profile_authority_path="$portal_profile_authority_directory/authority.json"
  "$repository_root/scripts/e2e/write-portal-profile-authority.sh" \
    ios_simulator "$rust_target" "$portal_profile_authority_path"
  portal_profile_authority_sha256="$(shasum -a 256 "$portal_profile_authority_path" | awk '{print $1}')"
fi

app_bundle="$repository_root/target/dx/oxid-app/debug/ios/OxidApp.app"
artifact_receipt="$repository_root/target/dx/oxid-app/debug/ios/oxid-app-artifact-receipt.json"
artifact_configuration="$mobile_features|ui=$ui_profile|custody=$mobile_custody|network=$standalone_network_profile|tailnet=$tailnet_artifact_binding|portal=$portal_profile|proving=$mobile_presentation_proving$portal_artifact_binding$demo_cache_binding"

artifact_verified=0
if [ "$operation" = "ensure" ]; then
  if node "$repository_root/scripts/app-artifact-receipt.mjs" verify \
    --platform ios-simulator \
    --artifact "$app_bundle" \
    --target "$rust_target" \
    --configuration "$artifact_configuration" \
    --receipt "$artifact_receipt"; then
    artifact_verified=1
    operation="deploy"
  else
    operation="build"
  fi
fi

if [ "$operation" != "deploy" ]; then
  rustup target add "$rust_target"
  rust_toolchain_bin="$(dirname -- "$(rustup which cargo)")"
  if [ -n "$demo_dx" ]; then
    dioxus_cli="$demo_dx"
  else
    dioxus_output="$(nix build .#dioxus-cli --no-link --print-out-paths)"
    dioxus_cli="$dioxus_output/bin/dx"
  fi
  PATH="$rust_toolchain_bin:/usr/bin:$PATH" \
    DEVELOPER_DIR="$xcode_developer_dir" \
    OXID_BUILD_PORTAL_DEPLOYMENT_MANIFEST_PATH="$portal_manifest_path" \
    OXID_BUILD_PORTAL_DEPLOYMENT_MANIFEST_SHA256="$portal_manifest_sha256" \
    OXID_BUILD_PORTAL_PROFILE_AUTHORITY_PATH="$portal_profile_authority_path" \
    OXID_BUILD_PORTAL_PROFILE_AUTHORITY_SHA256="$portal_profile_authority_sha256" \
    OXID_MIDNIGHT_DID_ARTIFACTS_DIR="$did_artifacts_dir" \
    OXID_PRESENTATION_ARTIFACTS_DIR="$presentation_artifacts_dir" \
    env -u SDKROOT \
    "$dioxus_cli" build \
      --ios \
      --package oxid-app \
      --no-default-features \
      --features "$mobile_features" \
      --target "$rust_target" \
      --locked

  if [ ! -d "$app_bundle" ]; then
    echo "Dioxus did not create the expected app bundle: $app_bundle" >&2
    exit 1
  fi
  python3 "$repository_root/scripts/package-mobile-icons.py" ios "$app_bundle"
  if [ "$mobile_presentation_proving" = "artifacts" ]; then
    packaged_bytes="$(find "$app_bundle" -type f -exec /usr/bin/stat -f '%z' {} + | awk '{ total += $1 } END { print total + 0 }')"
    echo "Authenticated Compact artifact measurement bundle: $packaged_bytes uncompressed bytes."
  fi
  node "$repository_root/scripts/app-artifact-receipt.mjs" write \
    --platform ios-simulator \
    --artifact "$app_bundle" \
    --target "$rust_target" \
    --configuration "$artifact_configuration" \
    --receipt "$artifact_receipt"
elif [ "$artifact_verified" = "0" ]; then
  node "$repository_root/scripts/app-artifact-receipt.mjs" verify \
    --platform ios-simulator \
    --artifact "$app_bundle" \
    --target "$rust_target" \
    --configuration "$artifact_configuration" \
    --receipt "$artifact_receipt"
fi

if [ "$operation" = "build" ] && [ "$requested_operation" = "build" ]; then
  echo "Built iOS Simulator bundle: $app_bundle"
  exit 0
fi

if [ "$requested_operation" = "ensure" ]; then
  echo "Ensured iOS Simulator bundle: $app_bundle"
  exit 0
fi

if [ "${OXID_IOS_RESET_DATA:-0}" = "1" ]; then
  ios_xcrun simctl uninstall "$device" io.medianox.oxid >/dev/null 2>&1 || true
fi
ios_xcrun simctl install "$device" "$app_bundle"

if [ "$operation" = "deploy" ]; then
  echo "Deployed io.medianox.oxid to iOS Simulator $device without launching it."
  exit 0
fi

bundle_identifier="$(/usr/bin/plutil -extract CFBundleIdentifier raw "$app_bundle/Info.plist")"
ios_xcrun simctl terminate "$device" "$bundle_identifier" >/dev/null 2>&1 || true
ios_xcrun simctl launch "$device" "$bundle_identifier"

echo "Launched $bundle_identifier ($ui_profile profile, $mobile_custody custody, $standalone_network_profile network) on simulator $device."
