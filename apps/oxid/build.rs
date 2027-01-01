// SPDX-License-Identifier: Apache-2.0

#![forbid(unsafe_code)]

use std::{env, fs, io::Read as _, path::PathBuf};

use sha2::{Digest as _, Sha256};

#[path = "src/portal_profile_authority.rs"]
mod portal_profile_authority;

const PORTAL_MANIFEST_PATH_ENV: &str = "OXID_BUILD_PORTAL_DEPLOYMENT_MANIFEST_PATH";
const PORTAL_MANIFEST_SHA256_ENV: &str = "OXID_BUILD_PORTAL_DEPLOYMENT_MANIFEST_SHA256";
const MAX_PORTAL_MANIFEST_BYTES: usize = 65_536;
const PORTAL_PROFILE_AUTHORITY_PATH_ENV: &str = "OXID_BUILD_PORTAL_PROFILE_AUTHORITY_PATH";
const PORTAL_PROFILE_AUTHORITY_SHA256_ENV: &str = "OXID_BUILD_PORTAL_PROFILE_AUTHORITY_SHA256";
const PORTAL_PUBLIC_ORIGIN_ENV: &str = "OXID_BUILD_PORTAL_PUBLIC_ORIGIN";
const MAX_PORTAL_PROFILE_AUTHORITY_BYTES: usize = 512;

fn active_portal_profile() -> Option<portal_profile_authority::PortalProfile> {
    let local = env::var_os("CARGO_FEATURE_STANDALONE_PORTAL").is_some();
    let tailnet = env::var_os("CARGO_FEATURE_STANDALONE_PORTAL_TAILNET").is_some();
    assert!(
        usize::from(local) + usize::from(tailnet) <= 1,
        "select exactly one standalone Portal profile"
    );
    if local {
        Some(portal_profile_authority::PortalProfile::Local)
    } else if tailnet {
        Some(portal_profile_authority::PortalProfile::AndroidTailnet)
    } else {
        None
    }
}

fn main() {
    let manifest_directory = PathBuf::from(
        env::var_os("CARGO_MANIFEST_DIR").expect("Cargo must provide CARGO_MANIFEST_DIR"),
    );
    let repository_root = manifest_directory
        .parent()
        .and_then(|apps| apps.parent())
        .expect("oxid app must remain under apps/");
    let brand_directory = repository_root.join("brands/oxid");
    let output_directory =
        PathBuf::from(env::var_os("OUT_DIR").expect("Cargo must provide OUT_DIR"));
    if let Some(network) = public_portal_network() {
        authorize_public_portal_build(network);
        if network == "preprod" {
            embed_preprod_simulator_keychain_identity(&manifest_directory);
        }
    }
    if cfg!(feature = "preprod-portal") {
        embed_private_preprod_project_id(&output_directory);
    }
    authorize_portal_profile();
    let brand = oxid_brand_build::load_brand_pack(&brand_directory)
        .unwrap_or_else(|error| panic!("default brand pack is invalid: {error}"));
    oxid_brand_build::validate_app_manifest(&brand, manifest_directory.join("Dioxus.toml"))
        .unwrap_or_else(|error| panic!("thin app manifest does not match its brand: {error}"));
    oxid_brand_build::generate_brand(&brand_directory, output_directory.clone())
        .unwrap_or_else(|error| panic!("default brand generation failed: {error}"));
    embed_portal_manifests(&output_directory);
    let lock = repository_root.join("Cargo.lock");
    println!("cargo:rerun-if-changed={}", lock.display());
    let packages = fs::read_to_string(&lock)
        .expect("workspace lockfile")
        .parse::<toml::Value>()
        .expect("valid workspace lockfile");
    let packages = packages["package"].as_array().expect("lockfile packages");
    let version = |name| {
        packages
            .iter()
            .find(|package| package["name"].as_str() == Some(name))
            .and_then(|package| package["version"].as_str())
            .expect("pinned Midnight component")
    };
    println!(
        "cargo:rustc-env=OXID_BUILD_LEDGER_VERSION={}",
        version("midnight-ledger-v9")
    );
    // The dependency comes from the same Git source as the Ledger 9 crate.
    let ledger_source = packages
        .iter()
        .find(|p| p["name"].as_str() == Some("midnight-ledger-v9"))
        .and_then(|p| p.get("source"))
        .expect("Ledger 9 Git source");
    let onchain = packages
        .iter()
        .find(|p| {
            p["name"].as_str() == Some("midnight-onchain-runtime")
                && p.get("source") == Some(ledger_source)
        })
        .and_then(|p| p["version"].as_str())
        .expect("pinned Ledger 9 Onchain Runtime");
    println!("cargo:rustc-env=OXID_BUILD_ONCHAIN_RUNTIME_VERSION={onchain}");
    let compatibility = repository_root.join("config/midnight-integration-compatibility.json");
    println!("cargo:rerun-if-changed={}", compatibility.display());
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(compatibility).expect("reviewed compatibility manifest"))
            .expect("valid compatibility manifest");
    let proof = manifest["sharedStack"]["proofServerRelease"]
        .as_str()
        .expect("reviewed prover version");
    println!("cargo:rustc-env=OXID_BUILD_PROVER_VERSION={proof}");

    println!("cargo:rerun-if-changed={}", brand_directory.display());
    println!(
        "cargo:rerun-if-changed={}",
        manifest_directory.join("Dioxus.toml").display()
    );
}

fn embed_private_preprod_project_id(out_dir: &std::path::Path) {
    use std::io::Write as _;

    const INPUT: &str = "OXID_PRIVATE_PREPROD_PROJECT_ID_FILE";
    println!("cargo:rerun-if-env-changed={INPUT}");
    println!("cargo:rerun-if-env-changed=CI");
    let project_id = if let Some(input) = env::var_os(INPUT) {
        assert!(
            env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android")
                && env::var_os("CI").is_none(),
            "private PreProd inputs require a local Android build"
        );
        let input = PathBuf::from(input);
        assert!(
            input.is_absolute(),
            "private PreProd input path must be absolute"
        );
        println!("cargo:rerun-if-changed={}", input.display());
        let metadata = fs::symlink_metadata(&input).expect("private PreProd input is unreadable");
        #[cfg(unix)]
        let owner_only = {
            use std::os::unix::fs::PermissionsExt as _;
            metadata.permissions().mode() & 0o077 == 0
        };
        #[cfg(not(unix))]
        let owner_only = false;
        assert!(
            metadata.is_file() && owner_only && metadata.len() <= 128,
            "private PreProd input must be an owner-only regular file"
        );
        let value = fs::read_to_string(input).expect("private PreProd input is unreadable");
        assert!(
            value.starts_with("nightpreprod")
                && (20..=128).contains(&value.len())
                && value.bytes().all(|byte| byte.is_ascii_alphanumeric()),
            "invalid private PreProd project ID"
        );
        value
    } else {
        String::new()
    };
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options
        .open(out_dir.join("private-preprod-access"))
        .and_then(|mut file| file.write_all(project_id.as_bytes()))
        .expect("could not write private PreProd build input");
}

fn authorize_portal_profile() {
    println!("cargo:rustc-check-cfg=cfg(oxid_portal_virtual_device_profile_authorized)");
    println!("cargo:rustc-check-cfg=cfg(oxid_portal_android_physical_profile_authorized)");
    println!("cargo:rerun-if-env-changed={PORTAL_PROFILE_AUTHORITY_PATH_ENV}");
    println!("cargo:rerun-if-env-changed={PORTAL_PROFILE_AUTHORITY_SHA256_ENV}");
    println!("cargo:rerun-if-env-changed={PORTAL_PUBLIC_ORIGIN_ENV}");
    let Some(profile) = active_portal_profile() else {
        return;
    };
    if profile == portal_profile_authority::PortalProfile::Local
        && (env::var_os("CARGO_FEATURE_STANDALONE_TAILNET").is_some()
            || env::var_os("CARGO_FEATURE_STANDALONE_NATIVE_CUSTODY").is_some())
    {
        panic!("standalone-portal is incompatible with tailnet and native custody");
    }
    if profile == portal_profile_authority::PortalProfile::Local
        && !env::var("CARGO_CFG_TARGET_OS")
            .is_ok_and(|target| matches!(target.as_str(), "ios" | "android"))
    {
        panic!("standalone-portal is available only on iOS and Android");
    }

    let path = PathBuf::from(env::var_os(PORTAL_PROFILE_AUTHORITY_PATH_ENV).unwrap_or_else(|| {
        panic!("standalone Portal requires repository virtual-device profile authority via {PORTAL_PROFILE_AUTHORITY_PATH_ENV}")
    }));
    assert!(
        path.is_absolute(),
        "{PORTAL_PROFILE_AUTHORITY_PATH_ENV} must be absolute"
    );
    let metadata = fs::symlink_metadata(&path).unwrap_or_else(|_| {
        panic!("standalone-portal profile authority must be a readable regular file")
    });
    assert!(
        metadata.file_type().is_file() && !metadata.file_type().is_symlink(),
        "standalone-portal profile authority must be a regular non-symlink file"
    );
    let bytes = fs::read(&path).unwrap_or_else(|_| {
        panic!("standalone-portal profile authority must be a readable regular file")
    });
    assert!(
        !bytes.is_empty() && bytes.len() <= MAX_PORTAL_PROFILE_AUTHORITY_BYTES,
        "standalone-portal profile authority has an invalid size"
    );
    let digest = env::var(PORTAL_PROFILE_AUTHORITY_SHA256_ENV).unwrap_or_else(|_| {
        panic!("standalone-portal requires {PORTAL_PROFILE_AUTHORITY_SHA256_ENV}")
    });
    assert!(
        digest.len() == 64
            && digest
                .bytes()
                .all(|value| value.is_ascii_digit() || (b'a'..=b'f').contains(&value)),
        "standalone-portal profile authority digest must be lowercase SHA-256"
    );
    let actual = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    assert_eq!(
        actual, digest,
        "standalone-portal profile authority digest mismatch"
    );
    let target = env::var("TARGET").expect("Cargo must provide TARGET");
    portal_profile_authority::validate_manifest(&bytes, profile, &target)
        .unwrap_or_else(|error| panic!("{error}"));
    if profile == portal_profile_authority::PortalProfile::AndroidTailnet {
        let public_origin = env::var(PORTAL_PUBLIC_ORIGIN_ENV).unwrap_or_else(|_| {
            panic!("Portal tailnet profile requires {PORTAL_PUBLIC_ORIGIN_ENV}")
        });
        oxid_adapter_identity_ingress::validate_tailnet_public_origin(&public_origin)
            .unwrap_or_else(|error| panic!("{error}"));
        println!("cargo:rustc-env=OXID_EMBEDDED_PORTAL_PUBLIC_ORIGIN={public_origin}");
        println!("cargo:rustc-cfg=oxid_portal_android_physical_profile_authorized");
    } else {
        println!("cargo:rustc-cfg=oxid_portal_virtual_device_profile_authorized");
    }
    println!("cargo:rerun-if-changed={}", path.display());
}

fn public_portal_network() -> Option<&'static str> {
    match (
        cfg!(feature = "preview-portal"),
        cfg!(feature = "preprod-portal"),
    ) {
        (true, false) => Some("preview"),
        (false, true) => Some("preprod"),
        (false, false) => None,
        (true, true) => panic!("select exactly one signed public Portal profile"),
    }
}

fn authorize_public_portal_build(network: &str) {
    if cfg!(feature = "development-dynamic-preprod-issuers") {
        assert!(
            network == "preprod" && env::var("PROFILE").is_ok_and(|profile| profile == "debug"),
            "dynamic PreProd issuer testing requires a PreProd debug build"
        );
    }
    assert!(
        env::var("CARGO_CFG_TARGET_OS")
            .is_ok_and(|target| matches!(target.as_str(), "ios" | "android")),
        "the selected public Portal profile is unavailable on this target"
    );
    let conflicting = [
        "DESKTOP",
        "WEB",
        "STANDALONE_DEVELOPMENT",
        "STANDALONE_NATIVE_CUSTODY",
        "STANDALONE_LOCAL",
        "STANDALONE_TAILNET",
        "STANDALONE_PORTAL",
        "STANDALONE_PORTAL_TAILNET",
        "PREPROD_OBSERVATION",
        "UI_PROFILE_DEV",
        "UI_PROFILE_DEMO",
    ];
    assert!(
        !conflicting
            .iter()
            .any(|feature| env::var_os(format!("CARGO_FEATURE_{feature}")).is_some()),
        "the selected public Portal profile requires the isolated protected mobile profile"
    );
}

fn embed_preprod_simulator_keychain_identity(manifest_directory: &std::path::Path) {
    if !env::var("TARGET").is_ok_and(|target| {
        matches!(
            target.as_str(),
            "aarch64-apple-ios-sim" | "x86_64-apple-ios"
        )
    }) {
        return;
    }
    // Like Xcode, attach Simulator entitlements to the Mach-O rather than
    // putting iOS entitlements in a host ad-hoc signature.
    let path = manifest_directory.join("ios/PreprodSimulator.entitlements");
    println!("cargo:rerun-if-changed={}", path.display());
    for argument in ["-sectcreate", "__TEXT", "__entitlements"] {
        println!("cargo:rustc-link-arg-bin=oxid-app=-Xlinker");
        println!("cargo:rustc-link-arg-bin=oxid-app={argument}");
    }
    println!("cargo:rustc-link-arg-bin=oxid-app=-Xlinker");
    println!("cargo:rustc-link-arg-bin=oxid-app={}", path.display());
}

fn embed_portal_manifests(output_directory: &std::path::Path) {
    let mobile_target = env::var("CARGO_CFG_TARGET_OS")
        .is_ok_and(|target| matches!(target.as_str(), "ios" | "android"));
    let public = public_portal_network();
    if !mobile_target || (public.is_none() && active_portal_profile().is_none()) {
        return;
    }
    let (manifest, digest) = read_pinned_input(
        PORTAL_MANIFEST_PATH_ENV,
        PORTAL_MANIFEST_SHA256_ENV,
        MAX_PORTAL_MANIFEST_BYTES,
    );
    #[cfg(any(feature = "preview-portal", feature = "preprod-portal"))]
    if let Some(network) = public {
        embed_public_profile(output_directory, &digest, network);
    }
    fs::write(output_directory.join("portal-deployment.json"), manifest)
        .expect("Portal deployment manifest could not be embedded");
    println!("cargo:rustc-env=OXID_EMBEDDED_PORTAL_DEPLOYMENT_SHA256={digest}");
}

#[cfg(any(feature = "preview-portal", feature = "preprod-portal"))]
fn embed_public_profile(output_directory: &std::path::Path, manifest_digest: &str, network: &str) {
    use oxid_adapter_deployment_profile::{DeploymentProfileVerifier, DeploymentTrustRoot};
    use std::time::{SystemTime, UNIX_EPOCH};

    let prefix = format!("OXID_BUILD_{}", network.to_ascii_uppercase());
    let (trust_bytes, _) = read_pinned_input(
        &format!("{prefix}_TRUST_ROOT_PATH"),
        &format!("{prefix}_TRUST_ROOT_SHA256"),
        4_096,
    );
    let (profile_bytes, _) = read_pinned_input(
        &format!("{prefix}_SIGNED_PROFILE_PATH"),
        &format!("{prefix}_SIGNED_PROFILE_SHA256"),
        65_536,
    );
    let root = DeploymentTrustRoot::from_reviewed_json(&trust_bytes)
        .expect("embedded public Portal trust policy is invalid");
    let verifier = DeploymentProfileVerifier::new("io.medianox.oxid", [root], 1)
        .expect("embedded public Portal trust policy is invalid");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("trusted build time is unavailable")
        .as_secs();
    let profile = verifier
        .verify(&profile_bytes, now)
        .expect("embedded signed public Portal profile was rejected");
    assert_eq!(
        profile.midnight().network_id(),
        network,
        "signed public Portal network mismatch"
    );
    assert!(
        profile.ssi().portal_manifest_sha256() == Some(manifest_digest),
        "signed public Portal manifest digest mismatch"
    );
    fs::write(
        output_directory.join(format!("{network}-trust-root.json")),
        trust_bytes,
    )
    .expect("public Portal trust root could not be embedded");
    fs::write(
        output_directory.join(format!("{network}-signed-profile.json")),
        profile_bytes,
    )
    .expect("signed public Portal profile could not be embedded");
}

fn read_pinned_input(path_env: &str, digest_env: &str, max_bytes: usize) -> (Vec<u8>, String) {
    println!("cargo:rerun-if-env-changed={path_env}");
    println!("cargo:rerun-if-env-changed={digest_env}");
    let path =
        PathBuf::from(env::var_os(path_env).unwrap_or_else(|| panic!("required {path_env}")));
    assert!(path.is_absolute(), "{path_env} must be absolute");
    let metadata = fs::symlink_metadata(&path)
        .unwrap_or_else(|_| panic!("{path_env} must select a readable regular file"));
    assert!(
        metadata.file_type().is_file(),
        "{path_env} must select a regular non-symlink file"
    );
    assert!(
        metadata.len() > 0 && metadata.len() <= max_bytes as u64,
        "{path_env} has an invalid size"
    );
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    fs::File::open(&path)
        .and_then(|file| file.take(max_bytes as u64 + 1).read_to_end(&mut bytes))
        .unwrap_or_else(|_| panic!("{path_env} must select a readable regular file"));
    assert!(
        !bytes.is_empty() && bytes.len() <= max_bytes,
        "{path_env} has an invalid size"
    );
    let digest = env::var(digest_env).unwrap_or_else(|_| panic!("required {digest_env}"));
    assert!(
        digest.len() == 64
            && digest
                .bytes()
                .all(|value| value.is_ascii_digit() || (b'a'..=b'f').contains(&value)),
        "{digest_env} must be lowercase SHA-256"
    );
    let actual = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    assert!(actual == digest, "{digest_env} mismatch");
    println!("cargo:rerun-if-changed={}", path.display());
    (bytes, digest)
}
