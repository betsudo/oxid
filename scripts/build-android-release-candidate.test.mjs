// SPDX-License-Identifier: Apache-2.0

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { chmod, copyFile, mkdir, mkdtemp, readFile, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const rustOverrides = [
  "RUSTC",
  "RUSTC_WRAPPER",
  "RUSTC_WORKSPACE_WRAPPER",
  "CARGO_BUILD_RUSTC",
  "CARGO_BUILD_RUSTC_WRAPPER",
  "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
  "CARGO_ENCODED_RUSTFLAGS",
];

function cleanEnvironment(overrides = {}) {
  const environment = { ...process.env };
  for (const variable of rustOverrides) delete environment[variable];
  for (const variable of [
    "OXID_MOBILE_PORTAL_PROFILE", "OXID_MOBILE_DYNAMIC_PREPROD_ISSUERS",
    "OXID_ANDROID_DEMO_DIOXUS_BIN", "OXID_ANDROID_DEMO_DIOXUS_SHA256",
    "OXID_ANDROID_DEMO_DID_DIR", "OXID_ANDROID_DEMO_DID_MANIFEST_SHA256",
    "OXID_PRIVATE_PREPROD_PROJECT_ID_FILE", "CI",
  ]) delete environment[variable];
  return { ...environment, ...overrides };
}

async function createFakeJdk17(rootDirectory) {
  const home = path.join(rootDirectory, "jdk17");
  const java = path.join(home, "bin", "java");
  await mkdir(path.dirname(java), { recursive: true });
  await writeFile(java, "#!/bin/sh\nexit 0\n", { mode: 0o755 });
  await writeFile(path.join(home, "release"), 'JAVA_VERSION="17.0.12"\n');
  return home;
}

test("release-candidate build is arm64-only, statically verified, and device-free", async () => {
  const [script, justfile, guide, nativePluginGradle] = await Promise.all([
    readFile(path.join(root, "scripts", "build-android-release-candidate.sh"), "utf8"),
    readFile(path.join(root, "Justfile"), "utf8"),
    readFile(path.join(root, "docs", "factory", "application-targets.md"), "utf8"),
    readFile(path.join(root, "crates", "adapters", "mobile-native-plugin", "android", "build.gradle.kts"), "utf8"),
  ]);

  assert.match(
    justfile,
    /^android-release-build:\n    env -u RUSTC_WRAPPER \.\/scripts\/build-android-release-candidate\.sh$/m,
  );
  assert.match(script, /--release/);
  assert.match(script, /--target aarch64-linux-android/);
  assert.match(script, /candidate_directory="\$repository_root\/target\/android-release-candidate"/);
  assert.match(script, /artifact="\$artifact_directory\/oxid-app-arm64-v8a-release.apk"/);
  assert.match(script, /node scripts\/android-verify-16k\.mjs "\$artifact"/);
  assert.match(nativePluginGradle, /compileSdk = 35/);
  assert.match(script, /application_compile_sdk="34"/);
  assert.match(script, /plugin_compile_sdk="35"/);
  assert.doesNotMatch(script, /OXID_ANDROID_COMPILE_SDK/);
  assert.match(script, /platform_revision "\$application_compile_sdk" application/);
  assert.match(script, /platform_revision "\$plugin_compile_sdk" native-plugin/);
  assert.match(script, /aapt="\$android_sdk\/build-tools\/\$build_tools_version\/aapt"/);
  assert.match(script, /with aapt and zipalign is not installed/);
  assert.match(script, /build_tools_properties="\$android_sdk\/build-tools\/\$build_tools_version\/source\.properties"/);
  assert.match(script, /Android build-tools directory does not report \$build_tools_version/);
  assert.match(script, /"\$zipalign" -c -P 16 -v 4 "\$artifact"/);
  assert.match(script, /"\$aapt" dump badging "\$artifact"/);
  assert.match(script, /sed -n "s\/\^package: \.\*compileSdkVersion='/);
  assert.match(script, /APK package is not io\.medianox\.oxid/);
  assert.match(script, /APK native ABI set is not exactly arm64-v8a/);
  assert.match(script, /while IFS= read -r abi; do/);
  assert.match(script, /apk:\{package:\$apkPackage,abis:\$apkAbis,/);
  assert.match(script, /APK application compileSdk is not \$application_compile_sdk/);
  assert.match(script, /APK minSdk is not 23/);
  assert.match(script, /APK targetSdk is not 35/);
  assert.match(script, /platforms:\{application:\{api:\$applicationCompileSdk,revision:\$applicationSdkPlatformRevision\},nativePlugin:\{api:\$pluginCompileSdk,revision:\$pluginSdkPlatformRevision\}\}/);
  assert.match(script, /artifact:\{name:\$artifactName,sha256:\$artifactSha256,bytes:\$artifactBytes,abis:\$apkAbis\}/);
  const permanentFlags = "-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-z,common-page-size=16384";
  assert.match(script, new RegExp(`linker_flags="${permanentFlags}"`));
  assert.equal((script.match(/build "\$linker_flags"/g) ?? []).length, 1);
  assert.doesNotMatch(script, /if ! node scripts\/android-verify-16k\.mjs/);
  assert.match(script, /source_worktree_is_clean\(\)/);
  assert.match(script, /\.locks\.nodes\.root\.inputs\.nixpkgs as \$node \| \.locks\.nodes\[\$node\]\.locked\.rev/);
  assert.match(script, /mkdir "\$lock_directory" 2>\/dev\/null/);
  assert.match(script, /trap 'rmdir -- "\$lock_directory"' EXIT/);
  assert.match(script, /rustc_version="\$\("\$rust_toolchain_bin\/rustc" --version\)"/);
  assert.match(script, /cargo_version="\$\("\$rust_toolchain_bin\/cargo" --version\)"/);
  assert.match(script, /source "\$repository_root\/scripts\/lib\/android-java\.sh"/);
  assert.match(script, /oxid_android_select_java/);
  assert.match(script, /java_home="\$JAVA_HOME"/);
  assert.match(script, /JAVA_HOME="\$java_home"/);
  assert.match(script, /RUSTC="\$rust_toolchain_bin\/rustc"/);
  assert.match(script, /^  RUSTC_WRAPPER= \\$/m);
  assert.match(script, /^  RUSTC_WORKSPACE_WRAPPER= \\$/m);
  assert.match(script, /PATH="\$rust_toolchain_bin:\$java_home\/bin:/);
  assert.match(script, /java:\$java,javaMajor:\$javaMajor/);
  assert.match(script, /rust_profile="android-release"/);
  assert.match(script, /gradleVariant "debug"/);
  assert.match(script, /signing "generated-debug"/);
  assert.match(script, /com\\\.android\\\.tools\\\.build:gradle:/);
  assert.match(script, /inspectionBuildTools:\$inspectionBuildTools/);
  assert.match(script, /androidGradlePlugin:\$androidGradlePlugin,buildToolsSelection:\$packagingBuildToolsSelection/);
  assert.match(script, /dioxus:\{release:\$dioxusRelease,rustProfile:\$rustProfile,cliSha256:\$dioxusSha256\}/);
  assert.match(script, /androidWrapper:\{gradleVariant:\$gradleVariant,signing:\$signing,androidGradlePlugin:\$androidGradlePlugin,buildToolsSelection:\$packagingBuildToolsSelection\}/);
  assert.match(script, /chmod 600 "\$receipt\.tmp"/);
  assert.doesNotMatch(script, /^\s*adb\s|OXID_ANDROID_DEVICE|OXID_ANDROID_AVD|am start/m);
  assert.match(guide, /just android-release-build/);
  assert.match(guide, /does not select, boot, install to, or launch/);
  assert.match(guide, /API 34 for the Dioxus-generated\napplication and API 35 for the tracked native plugin/);
  assert.match(guide, /both `aapt` and `zipalign`/);
  assert.match(guide, /application compile SDK is\n34, min SDK is 23, and target SDK is 35/);
  assert.match(guide, /there is no application compile-SDK override/);
  assert.match(guide, /Rust profile `android-release`/);
  assert.match(guide, /Gradle variant `debug` with generated debug signing/);
});

test("release-candidate source and artifact guards are statically fail-closed", async () => {
  const script = await readFile(path.join(root, "scripts", "build-android-release-candidate.sh"), "utf8");
  const preGuard = script.indexOf('source_worktree_is_clean \\\n  || fail "source worktree is not clean');
  const capture = script.indexOf('head="$(git rev-parse HEAD)"');
  const lock = script.indexOf('mkdir "$lock_directory" 2>/dev/null');
  const invalidate = script.indexOf('rm -f -- "$artifact" "$receipt" "$receipt.tmp"');
  const build = script.indexOf('build "$linker_flags"');
  const snapshot = script.indexOf('cp "$raw_artifact" "$artifact"');
  const verify = script.indexOf('node scripts/android-verify-16k.mjs "$artifact"');
  const hash = script.indexOf('artifact_sha256="$(shasum -a 256 "$artifact"');
  const postGuard = script.indexOf('source worktree changed during build; refusing to publish receipt');
  const receipt = script.indexOf('jq -n \\\n  --arg schema');

  assert.ok(preGuard >= 0 && preGuard < capture && capture < lock && lock < invalidate && invalidate < build);
  assert.ok(build < snapshot && snapshot < verify && verify < hash);
  assert.ok(hash < postGuard && postGuard < receipt);
  assert.match(script, /\[ "\$\(git rev-parse HEAD\)" = "\$head" \] \\\n  \|\| fail "source HEAD changed during build; refusing to publish receipt"/);
  assert.match(script, /\[ "\$\(git rev-parse 'HEAD\^\{tree\}'\)" = "\$tree" \] \\\n  \|\| fail "source tree changed during build; refusing to publish receipt"/);
  assert.match(script, />"\$receipt\.tmp"/);
  assert.match(script, /mv "\$receipt\.tmp" "\$receipt"/);
  assert.doesNotMatch(script, /\[\[\s+-v\s+/, "macOS Bash 3.2 does not support [[ -v VAR ]]");
});

test("Public Portal candidates require exact pinned inputs and keep their outputs isolated", async (t) => {
  const temporaryRoot = await mkdtemp(path.join(tmpdir(), "oxid-android-preview-"));
  t.after(() => rm(temporaryRoot, { recursive: true, force: true }));
  const scriptsDirectory = path.join(temporaryRoot, "scripts");
  const scriptPath = path.join(scriptsDirectory, "build-android-release-candidate.sh");
  await mkdir(path.join(scriptsDirectory, "lib"), { recursive: true });
  await copyFile(path.join(root, "scripts", "build-android-release-candidate.sh"), scriptPath);
  await copyFile(path.join(root, "scripts", "lib", "android-java.sh"), path.join(scriptsDirectory, "lib", "android-java.sh"));
  await run("git", ["init", "-q"], temporaryRoot);
  // Valid digests reach the dirty source guard without using an SDK or device.
  const payload = "synthetic reviewed bytes\n";
  const digest = createHash("sha256").update(payload).digest("hex");
  const input = path.join(temporaryRoot, "input.json");
  const link = path.join(temporaryRoot, "link.json");
  await writeFile(input, payload);
  await symlink(input, link);
  for (const [network, name] of [["preview", "Preview"], ["preprod", "PreProd"]]) {
    const prefix = `OXID_BUILD_${network.toUpperCase()}`;
    const bindings = {
      [`${prefix}_TRUST_ROOT_PATH`]: input,
      [`${prefix}_TRUST_ROOT_SHA256`]: digest,
      [`${prefix}_SIGNED_PROFILE_PATH`]: input,
      [`${prefix}_SIGNED_PROFILE_SHA256`]: digest,
      OXID_BUILD_PORTAL_DEPLOYMENT_MANIFEST_PATH: input,
      OXID_BUILD_PORTAL_DEPLOYMENT_MANIFEST_SHA256: digest,
    };
    const execute = (overrides = {}) => run("bash", [scriptPath], temporaryRoot, cleanEnvironment({
      OXID_MOBILE_PORTAL_PROFILE: network, ...bindings, ...overrides,
    }), false);
    for (const [variable, label] of [
      [`${prefix}_TRUST_ROOT_SHA256`, "trust root"],
      [`${prefix}_SIGNED_PROFILE_SHA256`, "signed profile"],
      ["OXID_BUILD_PORTAL_DEPLOYMENT_MANIFEST_SHA256", "Portal manifest"],
    ]) {
      const result = await execute({ [variable]: "0".repeat(64) });
      assert.equal(result.code, 1);
      assert.match(result.stderr, new RegExp(`${name} ${label} path or digest is invalid`));
    }
    const symlinkInput = await execute({ [`${prefix}_TRUST_ROOT_PATH`]: link });
    assert.equal(symlinkInput.code, 1);
    assert.match(symlinkInput.stderr, new RegExp(`${name} trust root path or digest is invalid`));
    const matches = await execute();
    assert.equal(matches.code, 1);
    assert.match(matches.stderr, /source worktree is not clean/);
    const dynamic = await execute({ OXID_MOBILE_DYNAMIC_PREPROD_ISSUERS: "1" });
    assert.equal(dynamic.code, 1);
    assert.match(dynamic.stderr, network === "preprod"
      ? /source worktree is not clean/ : /dynamic issuer testing requires a local PreProd build/);
    const ciDynamic = await execute({ OXID_MOBILE_DYNAMIC_PREPROD_ISSUERS: "1", CI: "true" });
    assert.match(ciDynamic.stderr, /dynamic issuer testing requires a local PreProd build/);
    const unpinnedLocalTool = await execute({ OXID_ANDROID_DEMO_DIOXUS_BIN: input });
    assert.match(unpinnedLocalTool.stderr, /cached demo inputs require the private PreProd demo profile/);

  }
  const unsupported = await run("bash", [scriptPath], temporaryRoot, cleanEnvironment({
    OXID_MOBILE_PORTAL_PROFILE: "mainnet",
  }), false);
  assert.equal(unsupported.code, 1);
  assert.match(unsupported.stderr, /must be 'unavailable', 'preview', or 'preprod'/);

  const source = await readFile(scriptPath, "utf8");
  assert.match(source, /mobile_features="\$portal_profile-portal"/);
  assert.match(source, /artifact_directory="\$candidate_directory\/\$portal_profile"/);
  assert.match(source, /lock_directory="\$candidate_directory\/\.build\.lock"/);
  assert.match(source, /receipt_schema="oxid-android-\$portal_profile-candidate-receipt-v1"/);
  assert.match(source, /"\$apksigner" verify --print-certs "\$artifact"/);
  assert.match(source, /if \$portal == null then \. else \. \+ \{\(\$network\):\$portal\} end/);
});

test("Preview handoff rejects a wrong source or profile even for the exact APK", async (t) => {
  const directory = await mkdtemp(path.join(tmpdir(), "oxid-android-preview-handoff-"));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const guide = await readFile(path.join(root, "docs", "factory", "ledger9-public-issuance.md"), "utf8");
  const snippet = [...guide.matchAll(/^```bash\n([\s\S]*?)^```/gm)]
    .map((match) => match[1])
    .find((block) => block.includes("Android Preview source head mismatch"));
  assert.ok(snippet);
  await run("git", ["init", "-q"], directory);
  await run("git", ["-c", "user.name=Test", "-c", "user.email=test@example.invalid",
    "commit", "--allow-empty", "--no-gpg-sign", "-qm", "fixture"], directory);
  const head = (await run("git", ["rev-parse", "HEAD"], directory)).stdout.trim();
  const candidate = path.join(directory, "target", "android-release-candidate", "preview");
  await mkdir(candidate, { recursive: true });
  const apk = "fixture APK bytes";
  await writeFile(path.join(candidate, "oxid-app-arm64-v8a-release.apk"), apk);
  const digest = createHash("sha256").update(apk).digest("hex");
  const profile = "1".repeat(64);
  const trust = "2".repeat(64);
  const manifest = "3".repeat(64);
  const env = cleanEnvironment({
    OXID_BUILD_PREVIEW_SIGNED_PROFILE_SHA256: profile,
    OXID_BUILD_PREVIEW_TRUST_ROOT_SHA256: trust,
    OXID_BUILD_PORTAL_DEPLOYMENT_MANIFEST_SHA256: manifest,
  });
  const receipt = {
    schema: "oxid-android-preview-candidate-receipt-v1",
    source: { head },
    preview: {
      network: "preview", features: "preview-portal",
      signedProfileSha256: profile, trustRootSha256: trust, portalManifestSha256: manifest,
    },
    artifact: { sha256: digest },
  };
  const check = async (value) => {
    await writeFile(path.join(candidate, "receipt.json"), JSON.stringify(value));
    return run("bash", ["-c", snippet], directory, env, false);
  };
  assert.equal((await check(receipt)).code, 0);
  const wrongHead = await check({ ...receipt, source: { head: "0".repeat(40) } });
  assert.equal(wrongHead.code, 1);
  assert.match(wrongHead.stderr, /source head mismatch/);
  const wrongProfile = await check({
    ...receipt, preview: { ...receipt.preview, signedProfileSha256: "0".repeat(64) },
  });
  assert.equal(wrongProfile.code, 1);
  assert.match(wrongProfile.stderr, /signed profile mismatch/);
});

test("release-candidate build rejects ambient Rust overrides without disclosing their values", async (t) => {
  const temporaryRoot = await mkdtemp(path.join(tmpdir(), "oxid-android-release-overrides-"));
  t.after(() => rm(temporaryRoot, { recursive: true, force: true }));
  const scriptsDirectory = path.join(temporaryRoot, "scripts");
  const scriptPath = path.join(scriptsDirectory, "build-android-release-candidate.sh");
  await mkdir(path.join(scriptsDirectory, "lib"), { recursive: true });
  await copyFile(path.join(root, "scripts", "build-android-release-candidate.sh"), scriptPath);
  await copyFile(path.join(root, "scripts", "lib", "android-java.sh"), path.join(scriptsDirectory, "lib", "android-java.sh"));
  await chmod(scriptPath, 0o755);
  await writeFile(path.join(temporaryRoot, ".gitignore"), "/jdk17/\n");
  await run("git", ["init", "-q"], temporaryRoot);
  await run("git", ["config", "user.email", "test@example.invalid"], temporaryRoot);
  await run("git", ["config", "user.name", "Test"], temporaryRoot);
  await run("git", ["add", "scripts/build-android-release-candidate.sh", "scripts/lib/android-java.sh", ".gitignore"], temporaryRoot);
  await run("git", ["commit", "-qm", "fixture"], temporaryRoot);

  for (const variable of rustOverrides) {
    const sentinel = `secret-${variable}`;
    const result = await run("bash", [scriptPath], temporaryRoot, cleanEnvironment({ [variable]: sentinel }), false);
    assert.notEqual(result.code, 0, `${variable} must fail`);
    assert.match(result.stderr, new RegExp(variable));
    assert.doesNotMatch(`${result.stdout}${result.stderr}`, new RegExp(sentinel));
  }

  const cleanResult = await run("bash", [scriptPath], temporaryRoot, cleanEnvironment({
    OXID_ANDROID_JAVA_HOME: await createFakeJdk17(temporaryRoot),
  }), false);
  assert.doesNotMatch(`${cleanResult.stdout}${cleanResult.stderr}`, /ambient Rust override/);
});

test("release-candidate build fails before invoking Nix when its worktree is dirty", async (t) => {
  const temporaryRoot = await mkdtemp(path.join(tmpdir(), "oxid-android-release-guard-"));
  t.after(() => rm(temporaryRoot, { recursive: true, force: true }));
  const scriptsDirectory = path.join(temporaryRoot, "scripts");
  const fakeBin = path.join(temporaryRoot, "bin");
  const sdk = path.join(temporaryRoot, "sdk");
  const marker = path.join(temporaryRoot, "nix-was-invoked");
  const scriptPath = path.join(scriptsDirectory, "build-android-release-candidate.sh");

  await Promise.all([
    mkdir(path.join(scriptsDirectory, "lib"), { recursive: true }),
    mkdir(fakeBin, { recursive: true }),
    mkdir(path.join(sdk, "platforms", "android-34"), { recursive: true }),
    mkdir(path.join(sdk, "platforms", "android-35"), { recursive: true }),
    mkdir(path.join(sdk, "build-tools", "35.0.0"), { recursive: true }),
    mkdir(path.join(sdk, "ndk", "27.0.12077973"), { recursive: true }),
  ]);
  await copyFile(path.join(root, "scripts", "build-android-release-candidate.sh"), scriptPath);
  await copyFile(path.join(root, "scripts", "lib", "android-java.sh"), path.join(scriptsDirectory, "lib", "android-java.sh"));
  await chmod(scriptPath, 0o755);
  await writeFile(path.join(sdk, "platforms", "android-34", "source.properties"), "Pkg.Revision = 1\n");
  await writeFile(path.join(sdk, "platforms", "android-35", "source.properties"), "Pkg.Revision = 1\n");
  await writeFile(path.join(sdk, "build-tools", "35.0.0", "source.properties"), "Pkg.Revision = 35.0.0\n");
  await writeFile(path.join(sdk, "ndk", "27.0.12077973", "source.properties"), "Pkg.Revision = 27.0.12077973\n");
  await writeFile(path.join(sdk, "build-tools", "35.0.0", "aapt"), "#!/bin/sh\nexit 0\n", { mode: 0o755 });
  await writeFile(path.join(sdk, "build-tools", "35.0.0", "zipalign"), "#!/bin/sh\nexit 0\n", { mode: 0o755 });
  await writeFile(path.join(fakeBin, "nix"), `#!/bin/sh\nprintf invoked >"${marker}"\nexit 1\n`, { mode: 0o755 });

  await run("git", ["init", "-q"], temporaryRoot);
  await run("git", ["config", "user.email", "test@example.invalid"], temporaryRoot);
  await run("git", ["config", "user.name", "Test"], temporaryRoot);
  await writeFile(path.join(temporaryRoot, ".gitignore"), "/bin/\n/sdk/\n/jdk17/\n");
  await run("git", ["add", "scripts/build-android-release-candidate.sh", "scripts/lib/android-java.sh", ".gitignore"], temporaryRoot);
  await run("git", ["commit", "-qm", "fixture"], temporaryRoot);
  await writeFile(path.join(temporaryRoot, "uncommitted-source-input"), "dirty\n");

  const result = await run("bash", [scriptPath], temporaryRoot, {
    ...cleanEnvironment(),
    ANDROID_HOME: sdk,
    PATH: `${fakeBin}${path.delimiter}${process.env.PATH}`,
  }, false);
  assert.notEqual(result.code, 0);
  assert.match(result.stderr, /source worktree is not clean/);
  await assert.rejects(readFile(marker));

  await rm(path.join(temporaryRoot, "uncommitted-source-input"));
  const ignoredOnlyResult = await run("bash", [scriptPath], temporaryRoot, {
    ...cleanEnvironment(),
    ANDROID_HOME: sdk,
    OXID_ANDROID_JAVA_HOME: await createFakeJdk17(temporaryRoot),
    PATH: `${fakeBin}${path.delimiter}${process.env.PATH}`,
  }, false);
  assert.notEqual(ignoredOnlyResult.code, 0);
  assert.equal(await readFile(marker, "utf8"), "invoked");
});

function run(command, args, cwd, env = process.env, rejectOnFailure = true) {
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, { cwd, env, stdio: ["ignore", "pipe", "pipe"] });
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (chunk) => { stdout += chunk; });
    child.stderr.on("data", (chunk) => { stderr += chunk; });
    child.on("error", reject);
    child.on("close", (code) => {
      const result = { code, stdout, stderr };
      if (code !== 0 && rejectOnFailure) reject(new Error(`${command} failed: ${stderr}`));
      else resolve(result);
    });
  });
}
