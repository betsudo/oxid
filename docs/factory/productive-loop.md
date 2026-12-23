<!-- SPDX-License-Identifier: Apache-2.0 -->

# Productive development loop

This is the operating policy for keeping Oxid's assurance proportional to the
change. It supersedes the “every lens and every build on every push” posture.
The security boundary remains strict; repetition and duplicate authority do
not.

## Service levels and hard bounds

- A draft-direction result should take at most 10 minutes.
- A routine PR should be merge-ready in 35–60 minutes of elapsed time.
- One review agent is the routine default and one automatic review/fix round is
  the limit. A second opinion requires high risk, a disputed finding, or an
  explicit owner request.
- Only one PR candidate is auto-driven remotely by each parent session. One
  top-level `/dev-loop` invocation dispatches exactly one tracked implementation
  child and stops after its pushed draft-PR checkpoint. It never auto-resumes
  or launches review, pre-approval, or CI-only children.
- Keep at most two active managed delivery worktrees per Git common checkout
  on a host. An experiment may use a temporary third worktree only when its
  owner and deletion date are recorded.
- Multiple parents may work different issue branches locally or on other
  hosts. One mutating parent owns each issue worktree; repository merges remain
  serialized.
- A clean gate is evidence, not permission to push directly to a protected
  branch. An authorized agent may merge only an issue-backed PR to its declared
  `milestone-<x.y.z>` through the guarded audit. Humans alone merge to
  `develop` or `main`.

An SLO miss is a process finding. Do not answer it by adding retries, reviewers,
or a second implementation path. Record which phase consumed the time and fix
that phase.

Default routing is Terra for routine repository delivery, Sol only for a
specific architecture or difficult-reasoning need, and Luna for bounded
scouting or small documentation edits. A smaller model that exhausts its turn
budget loading contracts is not cheaper than a capable worker that finishes.

## Reversibility-first complexity check

Before execution, state one short complexity classification using three facts:
reversibility, blast radius, and evidence cost. Choose the lowest class supported
by evidence:

- **Low:** local or ignored state, an exact pin/config edit, no durable data or
  external policy change, and a direct rollback. Implement in the current issue
  and run one focused smoke.
- **Medium:** checked-in behavior or CI routing with a bounded repository blast
  radius and ordinary PR rollback. Use the affected target plan and one review.
- **High:** credentials, security/branch policy, durable data migration, release,
  protocol/custody semantics, or coordinated cross-system change. Add the
  specific evidence or approval that the identified risk requires.

Do not promote a low-complexity change merely because tooling calls it an
upgrade. A separate canary issue, ADR, staging branch, extra reviewer, or full
platform matrix requires a named risk that the focused smoke cannot falsify.

## Two delivery profiles

Profile selection is explicit and local to each Pi invocation, so independent
engineers, local sessions, and cloud workers do not overwrite shared mode
state:

| Profile | Purpose | Required evidence | Remote posture |
| --- | --- | --- | --- |
| `prototype` | Answer one product or technical hypothesis quickly | `basic`, plus an explicitly needed focused unit or headless check | Local only; evidence is provisional and never merge-eligible |
| `production-ready` | Produce a reviewable, merge-eligible increment | Mandatory acceptance and safety evidence, affected fast targets, one review round, hosted CI, and complete finding triage | Guarded milestone flow or human durable-branch handoff |

Invoke the public entrypoint as:

```text
/dev-loop prototype issue <n>
/dev-loop production-ready issue <n>
```

The default is `production-ready`. A prototype aims for first feedback within
three minutes, a focused iteration within ten minutes, and a bounded work item
within one hour. It uses at most one scope/correctness reviewer and does not
infer full Nix, coverage, quality, real Lace ID Portal or Midnight stacks,
desktop/mobile, physical-device, Tailnet, hosted-CI, or review-panel work. Run
one of those only when it is the hypothesis being tested, and still classify
the result as provisional.

A prototype closes with its hypothesis, result, changed paths, checks run,
known gaps, resource use, and promotion plan. Promotion is a deliberate new
`production-ready` invocation: fetch and refresh from the recorded delivery base,
audit every shortcut and known gap, discard provisional gate claims, rebuild
the handoff envelope, recompute the affected targets, and execute the normal
production gates. Do not turn a prototype into a PR by merely pushing its head.

Both profiles retain issue-backed worktrees, branch and commit grammar,
DCO/GPG requirements, secret and custody boundaries, process ownership, and
disk limits. The machine-readable contract is
`.pi/delivery-profiles.json`; `scripts/factory/audit-pi.mjs` rejects drift.

`production-ready` also has an internal `small-slice` startup path; it is not a
third delivery profile. The deterministic startup may select it only for an
explicitly refined, low-risk, small-scope issue with no T1, ambiguity,
dependency, workflow, release, or cross-repository flag. Its worker loads only
the envelope's scoped required reads and must make a first source mutation or
return an evidence-backed blocker before 20 tool calls. Missing or ineligible
facts fall back to `regular-production-ready` with a recorded reason. Both
execution paths retain the same focused tests, signed/DCO commit, exact-head
review, selected hosted CI, and merge-authority rules, and report comparable
time-to-first-mutation, tool, token, validation, and fallback metrics.

## Delivery targets and concurrent trains

Several milestone trains may stream concurrently. Each session binds one work
item to one explicit base; there is no repository-global “current milestone”
that independent workers can overwrite. Product branches target their selected
`milestone-<x.y.z>`. Factory, harness, CI, documentation, dependency, and
governance branches can target `develop` so factory tuning remains isolated
from every active product train.

One branch is never merged separately into two trains. If both need the same
change, land it through human review in `develop` and create an explicit sync
or backport PR for each train. When stacked work is necessary, keep at most two
active engineering branches and preserve the final milestone target in both
work items. See [the delivery authority](../issue-branch-delivery.md) for train
lifecycle and human promotion rules.

Production-ready uses a 70% routine quality target during the current delivery
phase. This is a throughput budget, not permission to ship a known defect:
acceptance criteria, correctness, security, provenance, and selected required
checks remain 100% complete. Resolve blocking defects and the highest-value
quality improvements within one automatic review round. Preserve remaining
advisory improvements in the PR follow-up comment or an issue; do not change an
otherwise eligible exact head merely to polish it.
Both gates therefore configure `blockCleanOnFindingSeverities: [high]`;
`worth-fixing-now` and `defer` findings remain visible in the disposition
ledger and PR comment without blocking a clean verdict.

## One candidate, two checkpoints

1. Record the reversibility-first complexity class. Before worktree creation or
   model dispatch, factory admission requires an implementation surface, stable
   semantic AC / DoD matrix rows (each containing the stable identifier,
   concrete criterion, and completion evidence), verification commands, size,
   one delivery target, and non-goals. Product work uses its criteria-backed
   `origin/milestone-<x.y.z>`; factory work may use `origin/develop`. Start
   from that fetched ref in a dedicated worktree. Run
   `node scripts/worktree-lifecycle.mjs audit` before creating another.
2. Make a bounded change and run the narrowest meaningful local test. During
   planning and closeout, the Product Manager updates
   `docs/factory/demo-inventory.json` for demo-affecting capability changes, or
   records a justified no-demo impact. The inventory CLI is read-only; an
   explicit `/scenario prepare` request delegates bounded preparation to the
   active agent under the existing authority and resource-ownership rules.
3. Keep draft review outside the implementation invocation. The persistent
   supervisor owns focused review, canonical fan-in, and any resulting explicit
   retry; no Pi child chains into a reviewer. Implementation-child dispatches
   carry an explicit `oxid.dev-loop-admission/1` extension binding whose phase
   is `implementation`; `draft_gate` and `preApproval` are rejected at admission
   rather than classified from prompts. The binding uses the supported bounded
   `pi-subagents` `extensionBindings` channel, not a new top-level tool field.
4. Run the target planner locally against the intended base and head:

   ```bash
   delivery_base="${DELIVERY_BASE:?set DELIVERY_BASE to the recorded origin/... ref}"
   node scripts/ci/target-plan.mjs \
     --base "$(git merge-base HEAD "$delivery_base")" \
     --head HEAD \
     --event pull_request \
     --delivery-profile production-ready
   ```

5. Run focused pre-commit checks, commit once, then create exactly one
   post-commit canonical change-relevant L0 receipt with `node
   scripts/loop/local-gate.mjs run --delivery-base "$delivery_base" --gate-id
   production-ready`. The immutable repository-owned gate derives its command
   from `scripts/ci/target-plan.mjs` for HEAD versus the recorded delivery base:
   non-Rust runs `./run.sh repository --strict`; Rust runs `./run.sh basic
   --strict`, including repository contracts. Do not supply a command: arbitrary
   or focused commands are rejected. Do not run a pre-commit full gate plus a
   second full receipt. An unchanged-head review/checkpoint verifies the same
   gate ID without a command. Hosted CI owns wider affected unit, headless, UI,
   coverage, and Nix fan-out. Push one coherent candidate and open the draft PR.
   Do not push after each finding; every push cancels CI and stales exact-head
   evidence.
6. The implementation child stops. The persistent supervisor runs one focused
   correctness/security review and waits for protected contexts once. Reviewers
   verify the producer receipt and never rerun its full gate on an unchanged
   head. A bounded non-critical finding is complete for this increment only when
   its follow-up issue and mapping comment exist; a second automatic fix/review
   cycle is forbidden for advisory-only findings. Before each review, reserve
   the exact head through `review-control.mjs authorize-review`. The routine
   budget is one round; two repair rounds remain available only for blocking
   defects. A fourth round requires a named security, irreversible-effect,
   required-CI, or currently-wired acceptance override. Post one current-head
   receipt with `review-triage.mjs`; a new head invalidates it.
   Reducer/coordinator/scheduler changes reach this step only after a compact
   command/event property matrix covers completion, recovery, supersession or
   replacement, cancellation, stale events, and duplicate events with tests or
   explicit impossibility arguments.
7. Classify every finding as repair-now, follow-up, or rejected noise. A safe
   deferral must use an open `factory:follow-up` issue with acceptance criteria,
   delivery target, dependencies, and origin PR. Apply `technical-debt` only as
   a secondary maintainability classification. Freeze the reviewed head with
   `review-control.mjs freeze`; review, ready, and push actions then fail while
   CI observation, metrics, merge, closeout, and status remain allowed.
8. For a release-profile/high-risk change, an owner request, or a disputed finding, run
   the manually invoked current-head Claude review once after the last edit.
9. Recheck current-head and delivery-base freshness. Use
   `scripts/github/merge-milestone-pr.mjs` for an eligible product increment;
   it audits by default and mutates only with `--execute`. Hand every
   milestone promotion, direct factory PR, and release promotion to a human.
   Return a failed critical audit to remediation.

   Direct review-ready issue PRs to `develop` can use a clean current-head
   pre-approval checkpoint when the base policy permits review-ready delivery
   and disables Copilot rounds. The develop audit uses this path only when
   the detector reports an absent draft checkpoint as its sole failure and
   the PR has no draft verdict. A recorded draft verdict keeps its existing
   authority. Required CI, review freeze, and the human merge remain required.

## Assurance levels and target routing

The planner is conservative and based on changed paths plus an explicit
`feature`, `integration`, or `release` profile. L0 basic evidence is emitted
for every PR within five minutes. L1 unit and L2 headless integration have
ten-minute bounds on the Linux host. A routine feature PR runs unit plus one
affected host consumer: headless for shared/headless/Compact code, or UI for
UI/platform code. Optimized UI release, coverage, quality, and Nix packaging
remain available on demand and run in the complete `develop`/`main` profiles;
Compact source changes retain their artifact check. The complete target/dependency inventory and missing platform
gates live in [the CI target matrix](ci-target-matrix.md).

The workflow keeps the existing required context names as aggregators, so
branch protection never treats an intentionally skipped lane as missing and no
one-step ruleset migration is needed.

The existing required scanner context remains path-independent because a
secret can be committed in any file. It is already a short parallel check and
is not on the Rust/Nix critical path.

Build/toolchain/lockfile changes and unknown or unavailable diff state select
every public hosted target. Shared core changes use the headless consumer on
feature PRs; focused components do not pay for unrelated consumers. The nightly
is the backstop for complete hermetic validation, not an excuse to weaken a
change-relevant PR gate.

## State and disk lifecycle

Pi packages are installed once beneath the common checkout and resolved from
linked worktrees. A running Pi process must be restarted after `.pi/`,
`.devloops`, or package-pin changes because already-loaded instructions and
extensions do not update in place.

That shared-package location does not make the common checkout an executable
policy root. Every worker resolves `git rev-parse --show-toplevel` in its
current directory and runs tracked preflight, routing, and validation scripts
from that active worktree. `--git-common-dir` is used only for topology and
shared private storage; a stale primary checkout must never replace the active
worktree's tracked policy.

Rust targets stay worktree-local. Compilation is reused through one bounded 10 GiB
`sccache`, so an old target can be deleted without paying the entire historical
compile cost again.

Audit is read-only:

```bash
node scripts/worktree-lifecycle.mjs audit
node scripts/worktree-lifecycle.mjs audit --json
```

After a PR is merged, its supervisor records the final metric/closeout receipt,
changes to another checkout, and closes the exact merged worktree immediately:

```bash
node scripts/worktree-lifecycle.mjs closeout-pr \
  --pr <number> --path /absolute/managed/worktree \
  --expect-head <merged-pr-head-sha> --execute
```

This is an exact PR closeout, not a sweep. The command re-reads the hosted
merged PR and requires an exact head, branch, and canonical managed path. It
refuses the primary checkout, its current working directory, dirty or locked
worktrees, and all unavailable or mismatched evidence. Other Codex Desktop and
Pi sessions may retain their worktrees; their mere presence or age is not
cleanup authority.

After a successful exact closeout, the receipt reports a bounded best-effort Pi
package-closure cleanup. It removes only unreferenced age-eligible closures and
stale interrupted state; a live same-host package installer lock is preserved.
If a linked worktree unexpectedly contains a real `.pi/npm` directory,
provisioning moves it into Git-common private quarantine before installing the
managed closure link. The result reports `quarantinedStore`; cleanup retains
that recoverable directory for the normal retention window before reclaiming
it.
A blocked or failed package cleanup is reported in `packageClosureCleanup` and
does not undo the already successful worktree closeout. Audit or explicitly
request that cleanup before closeout when needed:

```bash
node scripts/factory/pi-package-closures.mjs audit
node scripts/factory/pi-package-closures.mjs cleanup --execute
```

Mutation is intentionally awkward and single-target. It requires an exact
registered path, the expected head, and `--execute`. Worktree removal also
requires a clean head already integrated into its recorded milestone or
`origin/develop` delivery base and at least seven days old. The audit accepts
direct Git ancestry first. For a squash merge,
it uses one exact merged GitHub PR head/base/merge-commit match and verifies that
merge commit against a remotely observed, current delivery base. Stale,
unavailable, malformed, or ambiguous hosted evidence fails closed and is shown
in the `mergeProof` field. The retired `integration` branch has one explicit
exception for its full-tree promotion in PR #258: both the historical PR and
promotion are fetched by exact identity, the former merge must be an ancestor
of the promoted head, the promoted and merged trees must match, and the latter
merge must be integrated into current `origin/develop`. A clean retained commit
that is itself an ancestor of PR #258's exact head is also reconciled for
admission; this is retention and cleanup evidence only, not delivery or merge
authority. Dirty worktrees remain active even when their committed head is
delivered because untracked owner work is outside the promotion proof. No other
historical base receives transitive trust. `audit` remains mutation-free but is
no longer purely local: non-ancestor heads make bounded read-only `git ls-remote` and authenticated
`gh api graphql` calls. Without network access, a logged-in `gh`, or a current
local delivery ref, those heads report `unavailable`; direct ancestry and the
rest of the inventory remain usable. The human table appends `proof` as its last
column so the pre-existing column positions remain stable; prefer `--json` for
automation:

```bash
node scripts/worktree-lifecycle.mjs clean-target \
  --path /absolute/worktree --expect-head <sha> --execute

node scripts/worktree-lifecycle.mjs remove \
  --path /absolute/worktree --expect-head <sha> \
  --older-than-days 7 --execute
```

Never bulk-delete worktrees based only on branch names or “gone” upstreams.
Preserve dirty/untracked files and open PR heads first.

When an old clean worktree contains a unique or superseded head that must be
preserved but must not be represented as delivered, archive it explicitly:

```bash
node scripts/worktree-lifecycle.mjs archive \
  --path /absolute/worktree --expect-head <sha> \
  --issue <number> --disposition owner-preserved \
  --older-than-days 7 --owner-approved --execute
```

The only dispositions are `owner-preserved`, `superseded`, and
`integrated-equivalent`. The command refuses the primary checkout, dirty or
recent worktrees, already-integrated heads, missing owner approval, and
non-issue-backed archives. Before removal it creates an exact private
`refs/oxid-archive/worktrees/<sha>` ref and a mode-0600 receipt under the Git
common directory. This keeps the commit recoverable without claiming merge or
acceptance; restoring or deleting an archive remains a separate owner action.

## Failure and cancellation rules

- On cancellation or bounded-drain failure, the owner of a spawned process group
  terminates its descendants and escalates to `KILL` after a bounded grace
  period. Reconciliation is complete only when every exact owned descendant is
  terminal; otherwise preserve the branch/session and report owned process state
  to the supervisor. Tests must put cleanup in an exit trap, not only after the
  happy-path assertion.
- A canceled hosted run is not a failed product gate. Inspect only the latest
  run for the current head.
- A provider, transport, or pinned-runtime failure is not a code finding. Retry
  once only when the operation is idempotent and the same head remains current;
  otherwise preserve state and stop.
- If a fix changes the head, accumulate all known findings before starting the
  next remote cycle.

## Metrics to retain

For each issue/PR/head, leave one v1 record through
`scripts/factory/metrics.mjs`. Retain routing, phase and validation durations,
hosted CI wall time, review sessions/turns/tool calls, harness token counters,
per-required-check queue/execution time, pushes after first CI, failed/canceled
attempts, and peak target/worktree size. A zero
means a measured zero, never “unknown.” When the active harness exposes no
exact token counters, record `tokens: null`; the audit reports that coverage
gap and excludes it from token distributions and totals rather than inviting
an estimate. Token buckets must be non-overlapping; cached input cannot also be
counted as ordinary input.

Raw records live owner-private beneath the common Git directory and may contain
usage counts, but never prompts, transcripts, credentials, identifiers, raw
commands/output, or provider billing/account details. PR comments and committed
reports contain aggregates only. The Quality Steward audits weekly and after an
incident, reviews median/p90 and SLO violations monthly, and files bounded
findings. Keep raw records for 90 days, then remove them only through an
explicit owner maintenance action; the audit command is read-only.

The Quality Steward also runs `just follow-up-audit` weekly and after review
budget exhaustion. The audit is read-only and reports stale or invalid
`factory:follow-up` inventory; triage or closure is a separate issue-backed
decision.
