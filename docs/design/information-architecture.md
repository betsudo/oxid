# Information Architecture

## Prototype-derived shell, and why it changed

Before ADR-0086, the shell used a 6-tab bottom bar (Assets, Vault, DIDs, Credentials,
Diagnostics, Settings) **plus** a hamburger menu duplicating all seven
destinations **plus** two header shortcuts, with no router, no back stack,
and every page a long single-column card stack
(`crates/ui-dioxus/src/lib.rs:1299-1864`). Six tabs is above the 3–5
convention, two of them (Diagnostics, Settings) are non-jobs for a consumer,
and the redundant hamburger signals unresolved IA. monobank's own audit
history warns exactly against this shape: navigation that "isn't scalable"
and buries key sections.

Phase 1a is delivered by ADR-0086 and Phase 1b by ADR-0087. The Dioxus adapter
owns a bounded route stack; Home, Wallet, Documents, and Activity are the
primary destinations, Scan is the elevated center action, and the former
global pages remain reachable through secondary routes. Home now projects safe
read-only summaries from the existing account, security, shielded, credential,
and Vault use cases. Wallet alone retains the complete operational account
surface, so no behavior or authority moved into navigation.

## The new shell

**Bottom bar, 4 tabs + 1 center action:**

```text
┌─────────────────────────────────────────────┐
│ [avatar ▾]   Home                           │  top bar
│                                             │
│                  content                    │
│                                             │
├─────────┬─────────┬───────┬────────┬────────┤
│  Home   │ Wallet  │ SCAN  │  IDs   │ Activity│
└─────────┴─────────┴───────┴────────┴────────┘
```

- **Home** — the monobank-style card stack: hero + product cards + quick
  actions + recent activity preview. The one screen that answers "how am I
  doing" in under a second.
- **Wallet** — accounts and money: balances, receive, send, sync, submission
  recovery. (Today's Assets page, decomposed.)
- **Scan** (center, visually elevated) — the universal camera entry. Every
  QR — payment address, credential offer, presentation request, login —
  routes through the existing `RouteIdentityRequestUseCase` classifier and
  lands in the right flow with a preview. Scan is the front door of the
  identity world; giving it the center slot is the single strongest
  "identity is a peer" statement the shell can make.
- **IDs** (user-facing name: *Documents* — EUDI vocabulary) — credential
  cards, DID management behind a secondary "Manage identities" surface,
  issuance entry ("Add document").
- **Activity** — a switch between Wallet history and Identity history. Wallet
  shows transfers and recovery. Identity shows credential issuance and
  sharing. Passport Vault shows its existing operations on its own screen
  when that capability is available.

**Top bar:** profile avatar (tap = profile/settings sheet: profile switcher,
security, backup, preferences, diagnostics-when-dev) and page title. The
**secret-mode eye toggle** is a Phase 4 target and stays absent until its
masking and native privacy policy are implemented (`ui-profiles.md`).

**Retired surfaces:**
- Hamburger menu: deleted (redundant with tabs + avatar sheet).
- Diagnostics tab: folded into Settings. Development builds expose a separate
  **Developer tools** secondary hub from the profile sheet: Capability manifest,
  Proof benchmark, and Event log each use a focused pushable route with Back;
  the product tab bar is hidden there so no wallet destination is claimed.
- Passport Vault is a **row on Home** when its capability is composed.

**Navigation mechanics:** ADR-0086 uses the existing signal as a closed,
bounded root-plus-secondary stack so sub-screens get explicit back behavior
and deep links from QR ingress land on a pushable route instead of mutating a
tab. Bottom sheets for
transient actions (receive QR, confirm, quick actions); full pages for
multi-step flows (send wizard, onboarding, backup) — the NN/g sheet-vs-page
rule adopted verbatim.

## Home, Wallet, and Documents

Home starts with **Receive**, **Send**, and **Present**. The center **Scan**
action is available through the tab bar. One row shows the selected network
and account freshness/source and opens Wallet. Documents and the optional
Passport Vault are visible in a vertical list. Wallet security and up to two
recent transfers follow. Home does not display a balance, address, block height,
or identifier; the existing privacy setting applies to transfer amounts.

Wallet shows the selected profile and a labelled network indicator in its
context row. The indicator opens network selection and synchronization details.
Live, saved, simulated, and unavailable states are distinct. NIGHT, Shielded
NIGHT, and DUST each have their own row above Receive and Send. DUST uses
smaller text. Amounts wrap within their row, show at least two decimal places,
and retain any additional precision. Saved amounts carry a freshness label.
The two latest transfers link to Activity. Advanced receive address tools
remain available below the preview.

Documents has one primary **Add document** action. **Present** and **Manage
identities** apply to the page, while a saved document row opens details with
issuer, issue time, and verification status. Detailed checks expand on demand. The identity inventory puts Create/Resume and Resolve ahead
of the records. Create asks for a name and optional description. Publication
uses the selected Midnight network by default. Switch on **Off-chain** to
create a self-contained Midnight DID without publishing a transaction. Both fields are local
to the wallet profile, travel in its encrypted backup, and can be edited without
updating the public DID. DID details also show the public identifier, copy action,
and available maintenance actions, with version and update time under Document
metadata.

### DID inventory compatibility

Existing DID inventories and backup snapshots use schema v1 and open on upgrade.
Saving the first name upgrades the DID inventory to schema v2 in the same atomic
write. An encrypted backup that includes a named DID also uses v2 for its DID
snapshot. Earlier builds support v1 only. Before downgrading, keep a current
encrypted backup for restoring names with a compatible build. Restore a
pre-upgrade v1 backup into a clean wallet on the earlier build.

Activity opens on Wallet history. The Identity switch opens a separate view
with credential offers and sharing activity. Each history loads independently
for the active profile. Wallet rows show direction, amount when a transfer has
one asset change, and outcome. Source, observed time and transaction identifiers
remain accessible in the details.

Settings opens as a single list of tasks, with Security, Backup and Recovery
first. Diagnostics places refresh and clear beside the local event log and
groups app capabilities in one expandable panel. Network compatibility shows
build and API versions, connection status, and a redacted diagnostic report.
About is the last task and shows the app version and license.

## Screen map (delta from today)

| Before Phase 1 (`Destination`) | Becomes | Notes |
| --- | --- | --- |
| Assets (2288-2651, one giant stack) | Home + Wallet | Hero/actions/cards to Home; sync panes collapse into the account card + a background-sync pattern (journeys.md §Sync); send panel becomes the Send wizard route. |
| Vault (5616-5925) | Home card → Vault section | Duplicated create-lock forms merged; contract-call lifecycle becomes a stepper (journeys.md §Vault). |
| DIDs (6015-6491) | IDs → "Manage identities" | DIDs are plumbing for most users; credentials are the product. Keep full DID management one level down, not a tab. |
| Credentials (7291-7672) | IDs (Documents) | Card grid of issuer-branded credential cards; protocol entry cards ("OpenID4VCI 1.0 Final" eyebrows) replaced by one "Add document" action + scan. |
| Diagnostics (7674-7751) | Settings → Diagnostics; expanded in dev profile | The 8 capability rows become the seed of the dev capability viewer. |
| Settings (7766-8227) | Avatar sheet → Settings | Split into Security, Backup, Preferences, About; backup copy rewritten (journeys.md §Backup). |
| Profile (8238-8288) | Avatar sheet → profile switcher | Same use cases, sheet presentation. |

Every page keeps its underlying use-case wiring; this is a re-housing, not a
re-plumbing.
