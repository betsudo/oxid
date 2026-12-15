// SPDX-License-Identifier: Apache-2.0
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import {
  assertIssueTarget,
  assertNormalizedDeliveryBase,
  deliveryTargetFromIssueBody,
  extractDeliveryTargetOption,
  parseDeliveryTarget,
} from "../../scripts/lib/delivery-target.mjs";
import {
  CRITICAL_CHECKS,
  auditMilestoneMerge,
  parseMergeMilestoneArgs,
  validateCriticalChecks,
  validateMilestoneChecks,
  validateMilestonePr,
} from "../../scripts/github/merge-milestone-pr.mjs";
import {
  buildTriageReceipt,
  currentTriageReceipt,
  parseTriageComment,
  validateFollowUpIssue,
} from "../../scripts/github/review-triage.mjs";
import {
  assertReviewActionAllowed,
  authorizeReview,
  buildReviewControlComment,
  currentReviewControl,
  freezeReview,
  initialReviewControl,
  parseReviewControlComment,
} from "../../scripts/github/review-control.mjs";
import {
  auditFollowUpDebt,
  closingPullRequestEvidence,
  followUpDebtRow,
  resolveClosingPullRequestEvidence,
} from "../../scripts/github/audit-follow-up-debt.mjs";
import { buildCreateFollowUpArgs } from "../../scripts/github/create-follow-up.mjs";
import { normalizeDevLoopsArgs } from "../../scripts/dev-loops.mjs";

test("delivery targets are exact develop or semantic milestone branches", () => {
  assert.deepEqual(parseDeliveryTarget("develop"), {
    branch: "develop", remoteRef: "origin/develop", kind: "factory",
  });
  assert.deepEqual(parseDeliveryTarget("origin/milestone-0.4.0"), {
    branch: "milestone-0.4.0", remoteRef: "origin/milestone-0.4.0", kind: "milestone",
  });
  assert.deepEqual(parseDeliveryTarget("milestone-2.0.13"), {
    branch: "milestone-2.0.13", remoteRef: "origin/milestone-2.0.13", kind: "milestone",
  });
  for (const invalid of ["", "main", "integration", "milestone-latest", "milestone-1.2", "milestone-01.2.3", " origin/develop"] ) {
    assert.throws(() => parseDeliveryTarget(invalid), /delivery target/);
  }
});

test("issue body carries exactly one unambiguous delivery target", () => {
  assert.equal(deliveryTargetFromIssueBody("## Goal\nShip it\n\n## Delivery target\n\n`milestone-0.4.0`\n\n## Context\nBounded").branch, "milestone-0.4.0");
  assert.equal(deliveryTargetFromIssueBody("### Delivery target\n\ndevelop\n").branch, "develop");
  assert.throws(() => deliveryTargetFromIssueBody("## Goal\nMissing"), /exactly one/);
  assert.throws(() => deliveryTargetFromIssueBody("## Delivery target\ndevelop\n## Delivery target\nmilestone-0.4.0"), /exactly one/);
  assert.throws(() => deliveryTargetFromIssueBody("## Delivery target\ndevelop\nmilestone-0.4.0"), /exactly one branch name/);
});

test("CLI delivery target is singular, stripped, and issue-bound", () => {
  const selected = extractDeliveryTargetOption(["pr", "create", "--delivery-base=milestone-0.4.0", "--head", "feat/issue-1"], { required: true });
  assert.deepEqual(selected.args, ["pr", "create", "--head", "feat/issue-1"]);
  assert.equal(selected.target.remoteRef, "origin/milestone-0.4.0");
  assert.throws(() => extractDeliveryTargetOption(["pr", "create"], { required: true }), /required/);
  assert.throws(() => extractDeliveryTargetOption(["--delivery-base", "develop", "--delivery-base", "milestone-0.4.0"]), /only once/);
  assert.equal(assertIssueTarget("## Delivery target\n\nmilestone-0.4.0", "origin/milestone-0.4.0").kind, "milestone");
  assert.throws(() => assertIssueTarget("## Delivery target\n\ndevelop", "milestone-0.4.0"), /does not match/);
});

test("bare issue targets and origin refs normalize only with exact repository proof", () => {
  const oid = "a".repeat(40);
  const proof = {
    repository: "MediaNoxLabs/oxid",
    remoteName: "origin",
    originUrl: "git@github.com:MediaNoxLabs/oxid.git",
    fetchRefspecs: ["+refs/heads/*:refs/remotes/origin/*"],
    resolvedRef: "origin/milestone-0.4.0",
    issueTargetOid: oid,
    envelopeTargetOid: oid,
  };
  assert.equal(
    assertNormalizedDeliveryBase("milestone-0.4.0", "origin/milestone-0.4.0", proof).branch,
    "milestone-0.4.0",
  );
  assert.equal(assertNormalizedDeliveryBase("develop", "origin/develop", {
    ...proof,
    originUrl: "https://github.com/MediaNoxLabs/oxid.git",
    resolvedRef: "origin/develop",
  }).branch, "develop");
  assert.equal(assertNormalizedDeliveryBase("milestone-0.4.0", "origin/milestone-0.4.0", {
    ...proof,
    repository: "betsudo/oxid",
    originUrl: "https://github.com/betsudo/oxid.git",
  }).branch, "milestone-0.4.0");
  assert.equal(assertNormalizedDeliveryBase("milestone-0.4.0", "origin/milestone-0.4.0", {
    ...proof,
    originUrl: "git@github.com:betsudo/oxid.git",
  }).branch, "milestone-0.4.0");

  for (const invalid of [
    { repository: "other/oxid" },
    { originUrl: "https://github.com/other/oxid.git" },
    { remoteName: "upstream" },
    { fetchRefspecs: ["+refs/heads/main:refs/remotes/origin/main"] },
    { resolvedRef: "origin/develop" },
    { envelopeTargetOid: "b".repeat(40) },
  ]) {
    assert.throws(
      () => assertNormalizedDeliveryBase("milestone-0.4.0", "origin/milestone-0.4.0", { ...proof, ...invalid }),
      /delivery target|repository|origin fetch mapping|resolved delivery ref|OIDs/u,
    );
  }
  assert.throws(
    () => assertNormalizedDeliveryBase("develop", "origin/milestone-0.4.0", proof),
    /does not match envelope target/u,
  );
});

test("a stacked PR keeps its conventional parent while retaining its delivery target", () => {
  const args = normalizeDevLoopsArgs([
    "pr", "create", "--head", "feat/issue-280", "--base", "docs/issue-279", "--delivery-base", "develop",
  ]);
  assert.deepEqual(args, ["pr", "create", "--head", "feat/issue-280", "--base", "docs/issue-279"]);
  assert.throws(
    () => normalizeDevLoopsArgs(["pr", "create", "--base", "main", "--delivery-base", "develop"]),
    /conventional issue branch/u,
  );
});

function milestonePr(overrides = {}) {
  return {
    state: "OPEN",
    baseRefName: "milestone-0.4.0",
    baseRefOid: "a".repeat(40),
    headRefName: "feat/issue-42",
    headRefOid: "b".repeat(40),
    isDraft: false,
    isCrossRepository: false,
    autoMergeRequest: null,
    mergeable: "MERGEABLE",
    mergeStateStatus: "CLEAN",
    title: "feat(wallet): stream one increment",
    body: "Closes #42",
    ...overrides,
  };
}

test("only issue-matched milestone PRs are eligible for automatic merge", () => {
  assert.equal(validateMilestonePr(milestonePr()).ok, true);
  for (const baseRefName of ["develop", "main", "integration", "milestone-latest"]) {
    assert.match(validateMilestonePr(milestonePr({ baseRefName })).failures.join("; "), /milestone-<x\.y\.z>/);
  }
  for (const overrides of [
    { state: "CLOSED" }, { isDraft: true }, { mergeStateStatus: "BEHIND" },
    { headRefOid: "short" }, { headRefName: "feat/issue-43" }, { body: "Refs #42" },
  ]) assert.equal(validateMilestonePr(milestonePr(overrides)).ok, false);
  assert.deepEqual(parseMergeMilestoneArgs(["--repo", "MediaNoxLabs/oxid", "--pr", "42", "--execute"]), {
    help: false, repo: "MediaNoxLabs/oxid", pr: 42, execute: true,
  });
});

test("critical checks are fixed, unique, and green", () => {
  const passing = CRITICAL_CHECKS.map((name) => ({ name, bucket: "pass", state: "SUCCESS" }));
  assert.equal(validateCriticalChecks(passing).ok, true);
  assert.equal(validateCriticalChecks(passing.filter((check) => check.name !== "scan")).ok, false);
  assert.equal(validateCriticalChecks(passing.map((check) => check.name === "scan" ? { ...check, bucket: "fail" } : check)).ok, false);
  assert.equal(validateCriticalChecks([...passing, passing[0]]).ok, false);
});

test("milestone audit permits only pending known SARIF projections after scan passes", () => {
  const passing = CRITICAL_CHECKS.map((name) => ({ name, bucket: "pass", state: "SUCCESS" }));
  const pendingProjection = { name: "Checkov", bucket: "pending", state: "QUEUED", workflow: "" };
  assert.equal(validateMilestoneChecks([...passing, pendingProjection]).ok, true);
  assert.equal(validateMilestoneChecks([...passing.map((check) => check.name === "scan" ? { ...check, bucket: "fail" } : check), pendingProjection]).ok, false);
  assert.equal(validateMilestoneChecks([...passing, { ...pendingProjection, workflow: "Scan" }]).ok, false);
  assert.equal(validateMilestoneChecks([...passing, { name: "unrecognized external check", bucket: "pending", state: "QUEUED" }]).ok, false);
  assert.equal(validateMilestoneChecks([...passing, { ...pendingProjection, bucket: "fail", state: "FAILURE" }]).ok, false);
  assert.equal(validateMilestoneChecks([...passing, { ...pendingProjection, bucket: "cancel", state: "CANCELLED" }]).ok, false);
  assert.equal(validateMilestoneChecks([...passing.map((check) => check.name === "scan" ? { ...check, bucket: "fail" } : check), { ...pendingProjection, bucket: "cancel", state: "CANCELLED" }]).ok, false);
  assert.equal(validateMilestoneChecks([...passing, { name: "Unit tests (Linux host)", bucket: "skipping", state: "SKIPPED" }]).ok, true);
});

test("review triage is exact-head and cannot defer a blocking finding", () => {
  const headSha = "b".repeat(40);
  const body = buildTriageReceipt({ headSha, followUpIssues: [51, 52] });
  assert.deepEqual(parseTriageComment(body).followUpIssues, [51, 52]);
  assert.deepEqual(currentTriageReceipt([{ body }], headSha).followUpIssues, [51, 52]);
  assert.throws(() => currentTriageReceipt([{ body }], "c".repeat(40)), /exactly one/);
  assert.throws(() => currentTriageReceipt([{ body: buildTriageReceipt({ headSha, blockingFindingCount: 1 }) }], headSha), /blocking findings/);
  assert.throws(() => currentTriageReceipt([{ body }, { body }], headSha), /exactly one/);
});

function followUpIssue(overrides = {}) {
  return {
    number: 51,
    state: "OPEN",
    createdAt: "2026-09-01T00:00:00.000Z",
    labels: [{ name: "factory:follow-up" }],
    body: [
      "## Problem", "Keep one bounded residual visible.", "",
      "## Delivery target", "", "`develop`", "",
      "## Acceptance criteria", "", "- [ ] The residual is resolved.", "",
      "## Dependencies", "", "- Origin: PR #42.",
    ].join("\n"),
    ...overrides,
  };
}

test("follow-up debt is labeled, acceptance-backed, target-bound, and origin-linked", () => {
  assert.equal(validateFollowUpIssue(followUpIssue(), { originPr: 42 }).ok, true);
  assert.match(validateFollowUpIssue(followUpIssue({ labels: [] }), { originPr: 42 }).failures.join("; "), /factory:follow-up/u);
  assert.match(validateFollowUpIssue(followUpIssue({ body: "## Problem\nToo little" }), { originPr: 42 }).failures.join("; "), /Acceptance criteria/u);
  assert.match(validateFollowUpIssue(followUpIssue(), { originPr: 43 }).failures.join("; "), /origin PR #43/u);
  assert.match(validateFollowUpIssue(followUpIssue({
    body: followUpIssue().body.replace("- [ ] The residual is resolved.", ""),
  }), { originPr: 42 }).failures.join("; "), /substantive list items in Acceptance criteria/u);
  assert.match(validateFollowUpIssue(followUpIssue({
    body: followUpIssue().body.replace("- Origin: PR #42.", ""),
  }), { originPr: 42 }).failures.join("; "), /substantive list items in Dependencies/u);
});

test("follow-up creation is dry-run-first and applies controlled debt labels", () => {
  const args = buildCreateFollowUpArgs({
    repo: "MediaNoxLabs/oxid",
    originPr: 42,
    title: "fix(factory): retain one deferred review finding",
    bodyFile: "/tmp/follow-up.md",
    body: followUpIssue().body,
    technicalDebt: true,
  });
  assert.deepEqual(args.slice(-4), ["--label", "factory:follow-up", "--label", "technical-debt"]);
  assert.throws(() => buildCreateFollowUpArgs({
    repo: "MediaNoxLabs/oxid", originPr: 42, title: "too short", bodyFile: "/tmp/follow-up.md", body: followUpIssue().body,
  }), /title/u);
});

test("review control caps ordinary rounds, allows explicit blockers, and freezes exact heads", () => {
  const heads = ["a", "b", "c", "d"].map((letter) => letter.repeat(40));
  let control = initialReviewControl(heads[0]);
  control = authorizeReview(control, { headSha: heads[0] });
  control = authorizeReview(control, { headSha: heads[1] });
  control = authorizeReview(control, { headSha: heads[2] });
  assert.throws(() => authorizeReview(control, { headSha: heads[3] }), /budget exhausted/u);
  control = authorizeReview(control, { headSha: heads[3], blockerOverride: "security" });
  control = freezeReview(control, { headSha: heads[3], disposition: "follow-up", followUpIssues: [51] });
  const body = buildReviewControlComment(control);
  assert.deepEqual(parseReviewControlComment(body), control);
  assert.deepEqual(currentReviewControl([{ body, user: { login: "yshyn-iohk" } }], heads[3], { required: true }), control);
  assert.throws(() => currentReviewControl([{ body, user: { login: "untrusted-author" } }], heads[3], { required: true }), /missing/u);
  assert.throws(() => assertReviewActionAllowed(control, { headSha: heads[3], action: "review" }), /rejects review/u);
  assert.throws(() => assertReviewActionAllowed(control, { headSha: heads[3], action: "push" }), /rejects push/u);
  assert.equal(assertReviewActionAllowed(control, { headSha: heads[3], action: "merge" }).ok, true);
  assert.throws(() => assertReviewActionAllowed(control, { headSha: "e".repeat(40), action: "merge" }), /head changed/u);
  assert.throws(() => authorizeReview(control, { headSha: "e".repeat(40) }), /requires a named blocker/u);
  const reopened = authorizeReview(
    currentReviewControl(
      [{ body, user: { login: "yshyn-iohk" } }],
      "e".repeat(40),
      { required: true, allowFrozenHeadChange: true },
    ),
    { headSha: "e".repeat(40), blockerOverride: "security" },
  );
  assert.equal(reopened.frozen, false);
  assert.equal(reopened.reviewRounds, 5);
  assert.equal(reopened.blockerOverride, "security");
});

test("review receipt updates use the canonical GitHub endpoint for both Oxid names", async (t) => {
  const fixture = await mkdtemp(path.join(tmpdir(), "oxid-review-routing-"));
  t.after(() => rm(fixture, { recursive: true, force: true }));
  const request = path.join(fixture, "request");
  const headSha = "a".repeat(40);
  const control = authorizeReview(initialReviewControl(headSha), { headSha });
  const comments = [[
    { id: 101, body: buildReviewControlComment(control), user: { login: "yshyn-iohk" } },
    { id: 102, body: buildTriageReceipt({ headSha }), user: { login: "yshyn-iohk" } },
  ]];
  await writeFile(path.join(fixture, "gh"), `#!${process.execPath}
const args = process.argv.slice(2);
const assert = require("node:assert/strict");
if (args[0] === "pr" && args[1] === "view") {
  assert.equal(args[4], "betsudo/oxid");
  console.log(JSON.stringify({ headRefOid: "${headSha}" }));
} else if (args[0] === "api" && args[1] === "repos/betsudo/oxid/issues/42/comments") {
  console.log(JSON.stringify(${JSON.stringify(comments)}));
} else if (args[0] === "api" && args[1] === "--method" && args[2] === "PATCH") {
  require("node:fs").writeFileSync(process.env.OXID_TEST_REQUEST, args[3]);
} else {
  throw new Error("Unexpected GitHub request: " + args.join(" "));
}
`, { mode: 0o700 });

  const run = (script, command, repo) => spawnSync(process.execPath, [
    fileURLToPath(new URL(`../../scripts/github/${script}.mjs`, import.meta.url)),
    ...command, "--repo", repo, "--pr", "42", "--head", headSha, "--post",
  ], {
    env: { ...process.env, PATH: `${fixture}${path.delimiter}${process.env.PATH}`, OXID_TEST_REQUEST: request },
    encoding: "utf8",
  });

  for (const [script, command, commentId] of [
    ["review-control", ["freeze", "--disposition", "clean"], 101],
    ["review-triage", [], 102],
  ]) {
    for (const repo of ["MediaNoxLabs/oxid", "betsudo/oxid"]) {
      const result = run(script, command, repo);
      assert.equal(result.status, 0, result.stderr);
      assert.equal(await readFile(request, "utf8"), `repos/betsudo/oxid/issues/comments/${commentId}`);
      await rm(request);
    }
    const invalid = run(script, command, "someone/oxid");
    assert.equal(invalid.status, 1, invalid.stderr);
    assert.match(invalid.stderr, /--repo must be betsudo\/oxid/u);
    await assert.rejects(readFile(request), { code: "ENOENT" });
  }
});

test("follow-up debt audit reports stale and invalid inventory without mutating it", () => {
  const issues = [
    followUpIssue(),
    followUpIssue({ number: 52, labels: [{ name: "factory:follow-up" }, { name: "technical-debt" }], body: followUpIssue().body.replace("PR #42", "PR #43") }),
  ];
  const result = auditFollowUpDebt(issues, {
    now: Date.parse("2026-10-15T00:00:00.000Z"),
    staleDays: 30,
    dependencyStates: new Map(),
  });
  assert.equal(result.total, 2);
  assert.equal(result.open, 2);
  assert.equal(result.stale, 2);
  assert.equal(result.technicalDebt, 1);
  assert.equal(result.invalid, 0);
});

test("follow-up debt audit accepts only one issue-bound merged closing PR", () => {
  const body = `## Problem\nDelivered controlled debt.\n\n## Delivery target\n\ndevelop\n\n## Acceptance criteria\n- [x] Fixed.\n\n## Dependencies\n- Origin PR #603\n`;
  const merged = closingPullRequestEvidence(604, [{
    number: 700,
    state: "MERGED",
    mergedAt: "2026-10-06T00:00:00.000Z",
    url: "https://github.com/MediaNoxLabs/oxid/pull/700",
  }]);
  const delivered = followUpDebtRow({
    number: 604,
    state: "CLOSED",
    body,
    labels: [{ name: "factory:follow-up" }],
    createdAt: "2026-09-01T00:00:00Z",
    deliveryEvidence: merged,
  });
  assert.equal(delivered.valid, true);
  assert.equal(delivered.deliveryEvidence, "merged");

  const issue = {
    number: 605,
    state: "CLOSED",
    body,
    labels: [{ name: "factory:follow-up" }],
    createdAt: "2026-09-01T00:00:00Z",
  };
  const cases = [
    ["none", closingPullRequestEvidence(605, [])],
    ["unmerged", closingPullRequestEvidence(605, [{
      number: 701, state: "OPEN", mergedAt: null,
      url: "https://github.com/MediaNoxLabs/oxid/pull/701",
    }])],
    ["unavailable", closingPullRequestEvidence(605, null)],
    ["ambiguous", closingPullRequestEvidence(605, [
      { number: 701, state: "MERGED", mergedAt: "2026-10-06T00:00:00.000Z", url: "https://github.com/MediaNoxLabs/oxid/pull/701" },
      { number: 702, state: "MERGED", mergedAt: "2026-10-06T00:01:00.000Z", url: "https://github.com/MediaNoxLabs/oxid/pull/702" },
    ])],
    ["wrong-issue", { ...merged, issueNumber: 999 }],
    ["legacy-boolean", true],
  ];
  for (const [name, deliveryEvidence] of cases) {
    const row = followUpDebtRow({ ...issue, deliveryEvidence });
    assert.equal(row.valid, false, name);
    assert.match(row.problems.join("; "), /closed without merged linked delivery evidence/u, name);
  }
});

test("closing PR evidence rejects unrelated and malformed pull request metadata", () => {
  for (const reference of [
    { number: 700, state: "MERGED", mergedAt: "2026-10-06T00:00:00.000Z", url: "https://github.com/other/oxid/pull/700" },
    { number: 700, state: "MERGED", mergedAt: "2026-10-06T00:00:00.000Z", url: "https://github.com/MediaNoxLabs/oxid/pull/701" },
    { number: 700, state: "MERGED", mergedAt: "yesterday", url: "https://github.com/MediaNoxLabs/oxid/pull/700" },
  ]) {
    assert.equal(closingPullRequestEvidence(604, [reference]).status, "unavailable");
  }
  assert.throws(() => closingPullRequestEvidence(0, []), /positive issue number/u);
});

test("closing PR evidence resolves bounded references before trusting merge state", () => {
  const linked = [
    { number: 700, url: "https://github.com/MediaNoxLabs/oxid/pull/700" },
    { number: 701, url: "https://github.com/MediaNoxLabs/oxid/pull/701" },
  ];
  const loaded = [];
  const ambiguous = resolveClosingPullRequestEvidence(604, linked, (number) => {
    loaded.push(number);
    return {
      number,
      state: "MERGED",
      mergedAt: `2026-10-06T00:0${number - 700}:00.000Z`,
      url: `https://github.com/MediaNoxLabs/oxid/pull/${number}`,
    };
  });
  assert.equal(ambiguous.status, "ambiguous");
  assert.deepEqual(loaded, [700, 701], "every bounded closing reference must be resolved");

  const merged = resolveClosingPullRequestEvidence(604, linked.slice(0, 1), (number) => ({
    number,
    state: "MERGED",
    mergedAt: "2026-10-05T13:49:56Z",
    url: `https://github.com/MediaNoxLabs/oxid/pull/${number}`,
  }));
  assert.equal(merged.status, "merged");
  assert.equal(merged.pullRequest.number, 700);
  assert.equal(resolveClosingPullRequestEvidence(604, linked.slice(0, 1), () => {
    throw new Error("API unavailable");
  }).status, "unavailable");
  assert.equal(resolveClosingPullRequestEvidence(604, linked.slice(0, 1), () => ({
    number: 999,
    state: "MERGED",
    mergedAt: "2026-10-06T00:00:00.000Z",
    url: "https://github.com/MediaNoxLabs/oxid/pull/999",
  })).status, "unavailable");
});

function milestoneAuditRun({
  reReadHead = "b".repeat(40),
  reReadAutoMergeRequest = null,
  issueTarget = "milestone-0.4.0",
  localBase = "a".repeat(40),
  reReadBase = localBase,
  autoMergeRequest = null,
  noRequiredChecksError = false,
  requiredChecks = CRITICAL_CHECKS.map((name) => ({ name, bucket: "pass", state: "SUCCESS", workflow: "fixture" })),
  selectedChecks = CRITICAL_CHECKS.map((name) => ({ name, bucket: "pass", state: "SUCCESS", workflow: "fixture" })),
} = {}) {
  const pr = milestonePr({ autoMergeRequest });
  let baseReads = 0;
  const control = freezeReview(
    authorizeReview(initialReviewControl(pr.headRefOid), { headSha: pr.headRefOid }),
    { headSha: pr.headRefOid, disposition: "clean" },
  );
  return (command, args) => {
    if (command === "git" && args[0] === "rev-parse" && args[1] === "--show-toplevel") return "/repo\n";
    if (command === "git" && args[0] === "rev-parse") return `${baseReads++ === 0 ? localBase : reReadBase}\n`;
    if (command === "git") return "";
    if (command === process.execPath) return "";
    if (command !== "gh") throw new Error(`unexpected command ${command}`);
    if (args[0] === "pr" && args[1] === "view" && args.at(-1).includes("state,")) return JSON.stringify(pr);
    if (args[0] === "pr" && args[1] === "view") return JSON.stringify({
      baseRefName: pr.baseRefName,
      baseRefOid: pr.baseRefOid,
      headRefOid: reReadHead,
      autoMergeRequest: reReadAutoMergeRequest,
    });
    if (args[0] === "issue" && args[1] === "view") return JSON.stringify({
      state: "OPEN",
      body: `## Goal\nShip one bounded increment safely.\n\n## Delivery target\n\n${issueTarget}\n\n## Acceptance criteria\n\n1. It works.`,
    });
    if (args[0] === "pr" && args[1] === "checks") {
      if (args.includes("--required") && noRequiredChecksError) {
        throw new Error("read effective required checks failed: no required checks reported on the branch");
      }
      return JSON.stringify(args.includes("--required") ? requiredChecks : selectedChecks);
    }
    if (args[0] === "api") return JSON.stringify([[
      { body: buildTriageReceipt({ headSha: pr.headRefOid }) },
      { body: buildReviewControlComment(control), user: { login: "yshyn-iohk" } },
    ]]);
    throw new Error(`unexpected gh args ${args.join(" ")}`);
  };
}

test("milestone audit binds issue target, base, selected required checks, triage, and final head", () => {
  const options = { repo: "MediaNoxLabs/oxid", pr: 42, execute: false };
  assert.equal(auditMilestoneMerge(options, { cwd: "/repo", run: milestoneAuditRun() }).target, "milestone-0.4.0");
  assert.equal(auditMilestoneMerge(options, {
    cwd: "/repo",
    run: milestoneAuditRun({ localBase: "c".repeat(40), reReadBase: "c".repeat(40) }),
  }).baseSha, "c".repeat(40));
  assert.throws(() => auditMilestoneMerge(options, {
    cwd: "/repo",
    run: milestoneAuditRun({ localBase: "c".repeat(40), reReadBase: "d".repeat(40) }),
  }), /base changed during the merge audit/);
  assert.throws(() => auditMilestoneMerge(options, { cwd: "/repo", run: milestoneAuditRun({ issueTarget: "develop" }) }), /does not match/);
  assert.throws(() => auditMilestoneMerge(options, { cwd: "/repo", run: milestoneAuditRun({ reReadHead: "c".repeat(40) }) }), /changed during/);
  assert.equal(auditMilestoneMerge(options, {
    cwd: "/repo",
    run: milestoneAuditRun({ requiredChecks: [] }),
  }).checks, 0);
  assert.equal(auditMilestoneMerge(options, {
    cwd: "/repo",
    run: milestoneAuditRun({ noRequiredChecksError: true }),
  }).checks, 0);
  assert.throws(() => auditMilestoneMerge(options, { cwd: "/repo", run: milestoneAuditRun({
    selectedChecks: [
      ...CRITICAL_CHECKS.map((name) => ({ name, bucket: "pass", state: "SUCCESS", workflow: "fixture" })),
      { name: "UI and application profiles (Linux host)", bucket: "fail", state: "FAILURE", workflow: "CI" },
    ],
  }) }), /pull request checks are not green/);
});

test("GitHub auto-merge availability cannot bypass the exact-head audit", () => {
  const options = { repo: "MediaNoxLabs/oxid", pr: 42, execute: false };
  const autoMergeRequest = {
    enabledAt: "2026-10-07T00:00:00Z",
    mergeMethod: "SQUASH",
  };
  assert.match(
    validateMilestonePr(milestonePr({ autoMergeRequest })).failures.join("; "),
    /GitHub auto-merge is active/u,
  );
  assert.throws(() => auditMilestoneMerge(options, {
    cwd: "/repo",
    run: milestoneAuditRun({ autoMergeRequest }),
  }), /GitHub auto-merge is active/u);
  assert.throws(() => auditMilestoneMerge(options, {
    cwd: "/repo",
    run: milestoneAuditRun({ reReadAutoMergeRequest: autoMergeRequest }),
  }), /GitHub auto-merge became active during the merge audit/u);
});

test("milestone merge implementation pins squash execution to the audited head", async () => {
  const source = await readFile(new URL("../../scripts/github/merge-milestone-pr.mjs", import.meta.url), "utf8");
  assert.match(source, /--required/);
  assert.match(source, /no required checks reported/);
  assert.doesNotMatch(source, /--watch/);
  assert.match(source, /--squash/);
  assert.match(source, /--match-head-commit/);
  assert.doesNotMatch(source, /--admin/);
  assert.match(source, /currentTriageReceipt/);
  assert.match(source, /currentReviewControl/);
  assert.doesNotMatch(source, /pr\.body\.includes/u);
  assert.match(source, /assertIssueTarget/);
  assert.match(source, /closeout-pr/);
  assert.match(source, /result\.headSha/);
  assert.match(source, /autoMergeRequest/);
  assert.doesNotMatch(source, /["'`]--auto["'`]/u);
});
