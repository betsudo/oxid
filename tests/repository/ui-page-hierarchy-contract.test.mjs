// SPDX-License-Identifier: Apache-2.0

import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";

const app = await readFile("crates/ui-dioxus/src/lib.rs", "utf8");
const settings = await readFile("crates/ui-dioxus/src/settings_pages.rs", "utf8");
const assets = await readFile("crates/ui-dioxus/src/assets_page.rs", "utf8");
const vault = await readFile("crates/ui-dioxus/src/passport_vault.rs", "utf8");

test("primary routes do not repeat their route title in the shared context row", () => {
  assert.match(
    app,
    /id: "destination-heading",[\s\S]*?role: "heading",[\s\S]*?aria_level: "1"/,
  );
  assert.doesNotMatch(app, /page-context__title/);
  assert.doesNotMatch(app, /fn page_context_primary_label/);
});

test("primary page content does not repeat the visible destination heading", () => {
  assert.doesNotMatch(app, /h1 \{ "Documents" \}/);
  assert.doesNotMatch(app, /h1 \{ "Activity" \}/);
  assert.doesNotMatch(vault, /h1 \{ "Passport Vault" \}/);
  assert.doesNotMatch(assets, /Wallet overview/);
  assert.match(vault, /aria_label: "Loading Passport Vault"/);
});

test("realm and balance values remain subordinate to the route heading", () => {
  assert.match(app, /strong \{ class: "home-card__value", "\{network\}"/);
  assert.match(app, /aria_describedby: "home-network-status"/);
  assert.doesNotMatch(app, /h[12] \{[^\n]*\{network\}/);
  assert.match(assets, /strong \{ class: "wallet-balance/);
  assert.doesNotMatch(assets, /h1 \{/);
});

test("Network compatibility is a Settings task and About stays last", () => {
  const [tasks, about] = settings.split("pub(super) fn SettingsAbout");
  const actions = [...tasks.matchAll(/"data-action": "([^"]+)"/g)].map((match) => match[1]);
  assert.deepEqual(actions, [
    "open-security",
    "open-backup",
    "open-recovery",
    "open-preferences",
    "open-diagnostics",
    "open-network-compatibility",
    "open-about",
  ]);
  assert.match(app, /on_open_network_compatibility: move \|_\| navigation\.write\(\)\.push\(Route::NetworkCompatibility\)/);
  assert.doesNotMatch(about, /Network compatibility|Diagnostics/);
  assert.match(about, /"Version"[\s\S]*"License"/);
});
