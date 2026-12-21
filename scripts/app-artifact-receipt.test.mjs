// SPDX-License-Identifier: Apache-2.0

import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { chmod, mkdtemp, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import { artifactSha256, sourceSha256 } from "./app-artifact-receipt.mjs";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const script = path.join(root, "scripts", "app-artifact-receipt.mjs");
const localPortalConfiguration = "mobile,standalone-development,standalone-local,standalone-portal"
  + "|ui=user|custody=development|network=local|tailnet=none|portal=local|proving=unavailable"
  + `|portal_manifest=${"a".repeat(64)}`;

function invoke(operation, temporaryRoot, overrides = {}) {
  const values = {
    platform: "ios-simulator",
    artifact: path.join(temporaryRoot, "OxidApp.app"),
    target: "aarch64-apple-ios-sim",
    configuration: localPortalConfiguration,
    receipt: path.join(temporaryRoot, "receipt.json"),
    ...overrides,
  };
  return spawnSync(process.execPath, [
    script,
    operation,
    "--platform", values.platform,
    "--artifact", values.artifact,
    "--target", values.target,
    "--configuration", values.configuration,
    "--receipt", values.receipt,
  ], { cwd: root, encoding: "utf8" });
}

test("receipt binds a private manifest to the exact source, configuration, and bundle", async () => {
  const temporaryRoot = await mkdtemp(path.join(tmpdir(), "oxid-artifact-receipt-"));
  try {
    const bundle = path.join(temporaryRoot, "OxidApp.app");
    await mkdir(path.join(bundle, "Frameworks"), { recursive: true });
    await writeFile(path.join(bundle, "OxidApp"), "binary-one", { mode: 0o755 });
    await writeFile(path.join(bundle, "Frameworks", "library"), "library-one");

    const missingReceipt = invoke("verify", temporaryRoot);
    assert.notEqual(missingReceipt.status, 0);

    const writeResult = invoke("write", temporaryRoot);
    assert.equal(writeResult.status, 0, writeResult.stderr);
    const receipt = JSON.parse(await readFile(path.join(temporaryRoot, "receipt.json"), "utf8"));
    assert.equal(receipt.head, execFileSync("git", ["rev-parse", "HEAD"], { cwd: root, encoding: "utf8" }).trim());
    assert.equal(receipt.sourceSha256, sourceSha256());
    assert.equal(receipt.artifactSha256, artifactSha256(bundle));

    const verifyResult = invoke("verify", temporaryRoot);
    assert.equal(verifyResult.status, 0, verifyResult.stderr);

    await writeFile(path.join(bundle, "Frameworks", "library"), "modified");
    const modifiedResult = invoke("verify", temporaryRoot);
    assert.notEqual(modifiedResult.status, 0);
    assert.match(modifiedResult.stderr, /does not match/);

    await writeFile(path.join(bundle, "Frameworks", "library"), "library-one");
    const wrongConfiguration = invoke("verify", temporaryRoot, {
      configuration: localPortalConfiguration.replace("a".repeat(64), "b".repeat(64)),
    });
    assert.notEqual(wrongConfiguration.status, 0);
    assert.match(wrongConfiguration.stderr, /does not match/);

    await chmod(path.join(temporaryRoot, "receipt.json"), 0o644);
    const publicReceipt = invoke("verify", temporaryRoot);
    assert.notEqual(publicReceipt.status, 0);
    assert.match(publicReceipt.stderr, /private regular/);
  } finally {
    await rm(temporaryRoot, { recursive: true, force: true });
  }
});

test("directory hashing is deterministic and observes executable mode", async () => {
  const temporaryRoot = await mkdtemp(path.join(tmpdir(), "oxid-artifact-hash-"));
  try {
    const bundle = path.join(temporaryRoot, "bundle");
    await mkdir(bundle);
    const executable = path.join(bundle, "app");
    await writeFile(executable, "same bytes", { mode: 0o644 });
    const first = artifactSha256(bundle);
    assert.equal(artifactSha256(bundle), first);
    await chmod(executable, 0o755);
    assert.notEqual(artifactSha256(bundle), first);
  } finally {
    await rm(temporaryRoot, { recursive: true, force: true });
  }
});

test("Local iOS Portal launcher and diagnostic cache include the reviewed manifest digest", async () => {
  const [launcher, diagnostic] = await Promise.all([
    readFile(path.join(root, "scripts", "run-ios-simulator.sh"), "utf8"),
    readFile(path.join(root, "scripts", "test-ios-portal-exact-sequence-simulator.sh"), "utf8"),
  ]);
  assert.match(launcher, /mobile_features="\$mobile_features,standalone-portal"\s+portal_artifact_binding="\|portal_manifest=\$portal_manifest_sha256"/);
  assert.match(launcher, /demo_cache_binding="\|demo_cache=\$demo_dx_digest\/\$demo_did_digest"/);
  assert.match(launcher, /artifact_configuration="[^"\n]*\$portal_artifact_binding\$demo_cache_binding"/);
  assert.match(diagnostic, /diagnostic_artifact_configuration\(\) \{[^}]*\|portal_manifest=\$manifest_sha"/);
});

test("Maestro wrappers ensure exact artifacts before deploy and expose phase metrics", async () => {
  const [iosWrapper, androidWrapper, android, ios] = await Promise.all([
    readFile(path.join(root, "scripts", "run-maestro-ios.sh"), "utf8"),
    readFile(path.join(root, "scripts", "run-maestro-android.sh"), "utf8"),
    readFile(path.join(root, "scripts", "run-android-emulator.sh"), "utf8"),
    readFile(path.join(root, "scripts", "run-ios-simulator.sh"), "utf8"),
  ]);
  for (const [wrapper, launcher] of [
    [iosWrapper, "run-ios-simulator.sh"],
    [androidWrapper, "run-android-emulator.sh"],
  ]) {
    assert.match(wrapper, new RegExp(`${launcher} ensure`));
    assert.match(wrapper, new RegExp(`${launcher} deploy`));
    assert.match(wrapper, /nix run \.#maestro -- test/);
    assert.match(wrapper, /factory-metrics phase=%s result=passed duration_ms=%s/);
    for (const phase of ["build", "deploy", "maestro"]) {
      assert.match(wrapper, new RegExp(`run_phase ${phase}`));
    }
  }
  assert.match(iosWrapper, /OXID_IOS_DEVICE:\?set OXID_IOS_DEVICE/);
  assert.match(androidWrapper, /case "\$OXID_ANDROID_DEVICE" in emulator-\[0-9\]\*/);
  assert.match(androidWrapper, /\^emulator-\[0-9\]\+\$/);
  for (const launcher of [android, ios]) {
    assert.match(launcher, /build\|deploy\|ensure\|run/);
    assert.match(launcher, /if \[ "\$operation" = "ensure" \]; then/);
    assert.match(launcher, /operation="deploy"/);
    assert.match(launcher, /operation="build"/);
  }
  assert.match(ios, /"\$operation" != "build" \] && \[ "\$operation" != "ensure"/);
});

test("target recipes preserve run and expose receipt-gated build and deploy modes", async () => {
  const [justfile, android, ios, runScript, guide, cargo, androidExports] = await Promise.all([
    readFile(path.join(root, "Justfile"), "utf8"),
    readFile(path.join(root, "scripts", "run-android-emulator.sh"), "utf8"),
    readFile(path.join(root, "scripts", "run-ios-simulator.sh"), "utf8"),
    readFile(path.join(root, "run.sh"), "utf8"),
    readFile(path.join(root, "docs", "factory", "application-targets.md"), "utf8"),
    readFile(path.join(root, "Cargo.toml"), "utf8"),
    readFile(path.join(root, "scripts", "android-exports.map"), "utf8"),
  ]);
  for (const recipe of [
    "desktop-build:",
    "desktop-run:",
    "android-build:",
    "android-deploy:",
    "android-run:",
    "ios-build:",
    "ios-deploy:",
    "ios-run:",
  ]) assert.match(justfile, new RegExp(`^${recipe}`, "m"));
  for (const launcher of [android, ios]) {
    assert.match(launcher, /build\|deploy\|ensure\|run/);
    assert.match(launcher, /if \[ "\$operation" != "deploy" \]; then/);
    assert.match(launcher, /app-artifact-receipt\.mjs" write/);
    assert.match(launcher, /app-artifact-receipt\.mjs" verify/);
    assert.match(launcher, /if \[ "\$operation" = "build" \] &&/);
    assert.match(launcher, /if \[ "\$operation" = "deploy" \]; then/);
  }
  const androidBuild = android.indexOf('"$dioxus_cli" build');
  const androidVerify = android.indexOf('android-verify-16k.mjs" "$apk"');
  const androidReceipt = android.indexOf('app-artifact-receipt.mjs" write');
  const androidInstall = android.indexOf('adb_device install -r "$apk"');
  assert.ok(androidBuild >= 0 && androidBuild < androidVerify);
  assert.ok(androidVerify < androidReceipt && androidReceipt < androidInstall);
  assert.match(
    android.slice(androidBuild - 2_000, androidVerify),
    /max-page-size=16384.*common-page-size=16384/s,
  );
  assert.match(android.slice(androidBuild - 2_000, androidVerify), /--version-script=\$android_export_map/);
  assert.match(androidExports, /Java_\*/);
  assert.match(androidExports, /^\s*main\*;/m);
  assert.match(androidExports, /local:\s*\n\s*\*;/);
  assert.match(
    cargo,
    /\[profile\.android-dev\]\ninherits = "dev"\ndebug = 1\nopt-level = 1\nstrip = "debuginfo"/,
  );
  assert.doesNotMatch(android.slice(androidBuild, androidVerify), /--release/);
  assert.match(guide, /`ios-deploy` installs into iOS Simulator/);
  assert.match(guide, /\[physical iPhone runbook\]\(ios-physical-development\.md\)/);
  const registration = "node --test scripts/app-artifact-receipt.test.mjs";
  assert.equal(runScript.split(registration).length - 1, 1);
});
