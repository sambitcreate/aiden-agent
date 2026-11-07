# Aiden Rune outcome-parity migration

Status: Active Round 0 (2026-11-06); parent owns Mac platform/integration, and dedicated GPT-6.1 Sol high backend/UI threads are running in their prepared worktrees. This is the active full-port plan. The [v0.1 record](rune-macos-v01-plan.md) and [managed-host v0.2 record](rune-local-host-v02-plan.md) describe prototypes, not desktop replacement acceptance.

## Objective and reference

Replace Aiden's Electron presentation/runtime dependencies with a native Rune Mac application while preserving user-visible and backend outcomes. Keep shared Aiden Node/Pi services where they already implement the correct behavior. A different language, component structure or process boundary is acceptable; a missing permission, lost transcript, different side effect or dead control is not.

Targets: **100% of cataloged backend outcome contracts pass**, and **at least 95% UI fidelity per required screen/state**. These are release gates, not current claims. Finite test coverage cannot prove all possible behavior; publish the complete inventory, tested scenarios, failures and unknowns alongside the score. Unknown or untested features never count as passing. A prototype milestone may ship a clearly limited subset, but cannot be called the full port.

Freeze the initial reference at Aiden commit `bc663001f5efe88e94d26be8d2e7828ed92cfec4` (0.64.0), the source used for this prototype. Rune is pinned to `781e2b6d87cd5f32d6f4365956fad4baaf24ee50`. The seed commit and worktree paths are recorded in `rune-port/worktrees.md`. Before broad implementation, compare the reference with current `origin/main`; root records additions, changed behavior and removals, invalidates affected contracts/captures, reruns their comparisons and advances the reference in a coordinated round. Do not silently compare different Aiden versions or update dependencies independently. A read-only `git ls-remote origin refs/heads/main` on2026-11-06 observed `f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc`, ahead of the prototype reference. Round0 reconciliation is therefore required, not optional: fetch/review the delta, map additions/changes/removals and integrate the current shared-service baseline before declaring any full-port slice current. This preparation does not merge that moving main into the prototype.

## Working method: observe, specify, implement, compare

For every feature:

1. Inspect its current renderer entry, host handler/service, persistence, platform policy, native consumers and existing behavioral tests. Run the existing experience with synthetic data. Record what the person sees and what the host actually does.
2. Create a stable contract ID with preconditions, action, expected return/error, ordered events, durable writes, external side effects, permission ownership, cancellation and restart behavior. Include failure, concurrent and stale-response cases, not just the successful click.
3. Choose reuse or an explicit adapter. Prefer original shared code. Do not copy implementation merely to match source structure, or substitute a stub that silently succeeds.
4. Implement a vertical slice, then run the same independent scenario against the frozen Electron reference and Rune/local host. Compare outcomes and explain every difference. Tests must exercise behavior; source greps and snapshots of implementation text do not establish parity.
5. Review with a fresh GPT-6.1 Sol agent at **high** reasoning, fix findings, rerun affected tests, then integrate that round. Archive evidence against exact commits and artifact hashes.

## Three lanes and ownership

| Lane / branch | Owns | First deliverable | Does not independently edit |
| --- | --- | --- | --- |
| A — `feature/rune-port-host` | `packages/cli/src/**`, CLI behavioral tests; shared host extraction/adapters in `main/services/**`; backend differential harness and contract catalog | Outcome inventory + reference replay harness for auth/workspaces/chat/approvals/persistence | Rust presentation/controller, packaging, global protocol/version or root test-chain changes |
| B — `feature/rune-port-ui` | `packages/rune-macos/src/ui.rs`, `theme.rs`, new native components; native UI fixtures/tests and visual evidence | Reference captures + screen/state inventory + core chat/onboarding reproduction | Host behavior, transport/lifecycle, CLI, shared DTOs or Cargo dependency changes |
| C — `feature/rune-port-platform` | Rust `controller.rs`, `host.rs`, `remote.rs`, `credentials.rs`, `idempotency.rs`, `main.rs`; platform adapters, Rune packaging/CI and app integration tests | Reusable app acceptance runner + browser/terminal feasibility spikes and lifecycle matrix | UI/theme files, CLI/shared business logic, global protocol/version changes |

Root remains integration owner in the current checkout (`feature/rune-port-integration`), not a fourth implementation lane. Root owns shared boundary decisions, contract schemas, Cargo manifests/lock, root `package.json`, main docs/index, dependency pins and release claims. Lane A may propose CLI build/test-manifest changes, lane C may propose packaging changes; when both touch `packages/cli/scripts/build.mjs`, root assigns one writer for that round. Any file outside a lane's ownership requires a recorded handoff before editing. Split the large native modules into focused files through agreed interfaces, not competing refactors.

Each lane has a separate Git worktree, its own dependencies, `target`, `dist`, disposable profiles, ports and Cua Space. Never symlink mutable `node_modules` or build outputs between worktrees. Build and test the same artifact serially. Do not use real credentials, chats or profiles as fixture data. Keep other project worktrees untouched.

## Backend acceptance: 100% outcomes

Every contract uses this record:

```
ID / feature / reference commit / source entrypoints / owner
Preconditions and initial durable state
Action(s), authority/attempt identity and injected failure schedule
Expected return/errors, events and terminal state
Expected persisted writes and external side effects (including zero effects)
Cancellation, duplicate/retry, disconnect/restart and concurrent-client variants
Reference evidence / Rune evidence / exact test command / artifact hash
Status: uninventoried | specified | implemented | verified | blocked
Difference and resolution; reviewer report; remaining live acceptance
```

Execute real production paths with deterministic provider/tool fixtures and temporary storage. Compare final state and event traces, including run admission, approval grants, duplicate prevention across local host/device rotation, Stop settlement, ordered replay, history restoration, revocation and process ownership. Normalize only documented nondeterminism (timestamps, generated IDs with consistent identity mapping, temporary roots); never normalize missing events, error codes, permission decisions, tool results or differing writes. Reusing a service is supporting evidence, not automatic credit for an untested adapter.

Use an independently specified oracle plus baseline differential runs: matching a known bug is not the objective. A discovered baseline defect gets a separate decision, regression scenario and approved corrected expectation; don't silently change the port's contract. Real providers are nondeterministic: verify request semantics/authority and response handling with recorded synthetic fixtures, then run attended live account acceptance separately. No actual keys in traces.

A contract passes only when every required variant passes on the exact integrated head. Critical gates cannot be averaged: credentials/consent, data durability, idempotency, cancellation, ownership, startup network posture and migration/rollback must all pass. Any shared Remote change also requires iOS and Android consumer review, focused suites and coordinated revision/fixture updates. No optional field or protocol bump without root's boundary decision.

## UI acceptance: at least 95%, without hiding broken interactions

Lane B captures the actual Aiden reference before styling Rune. Read `GUI.md`, the graphical-ui skill, `docs/design-guide.md`, both ChatGPT inspiration/specimen references, and `docs/settings-design-system.md`; Aiden's semantic tokens, radii and palettes remain authoritative.

Capture paired reference/native screenshots with identical synthetic data, viewport in logical pixels, scale, theme, font configuration, scroll position and settled animation time. Required matrix: light/dark, default/minimum supported window, long content and empty/loading/disabled/error/active states; add all supported presets and text sizes before replacement acceptance. Record renderer/OS/font differences rather than masking entire regions. Capture timed motion traces or recordings for animation/transition states, including reduced motion; still images alone cannot score motion. Crops may exclude OS chrome only if the exclusion is identical and documented.

Score each required screen/state out of 100 using a fixed rubric: layout/spacing 30, typography/wrapping 20, surfaces/colors/radii 20, icons/control geometry 15, state/motion fidelity 15. Use overlays, measured geometry and image diffs as evidence; each deduction needs a concrete mismatch and screenshot location. No single screenshot similarity number establishes usable parity. Every required screen/state must score at least 95; empty space and high-scoring screens cannot hide a weak screen. Round 0 must define numerical geometry/typography tolerances and deduction anchors for each category, then score a calibration pair with an independent reviewer. Lane B proposes scores; an independent reviewer confirms them. Root resolves disagreements using the recorded measurements. Freeze those anchors, calibration evidence, rubric and fixture list before implementation; changes require root decision with before/after accounting.

Independently require 100% of cataloged interaction outcomes: keyboard shortcuts, selection/copy, scrolling, focus restoration, input editing/IME, accessibility names/roles/state, error recovery and reduced motion. Native VoiceOver traversal, CJK composition, multiline editing, Retina/multiple-display behavior and resizing require real Mac acceptance. A screenshot cannot satisfy these gates. Avoid brain icons, decorative status borders, accent text-input focus rings and inconsistent action shapes.

## Initial feature inventory (must expand in Round 0)

This table is a coverage starting point, not a declaration that every surface is cataloged or implemented. Enumerate all renderer routes/settings, IPC/Remote handlers, CLI capabilities, tool registrations, platform flags and onboarding features; reconcile every discovered entry with a row and contract IDs. Keep feature status in the lane-owned catalogs.

| Family | Reference starting points | Required outcomes/states | Primary lane |
| --- | --- | --- | --- |
| First run, host selection, provider auth | `renderer/components/onboarding-flow.tsx`, `settings/providers-settings.tsx`, `main/services/provider-auth-flow.ts` | Local/remote setup, key/OAuth prompts/cancel, model catalog/selection/effort, custom connections, isolated profiles | A+B+C |
| Chat and transcripts | `renderer/main/chat-pane.tsx`, `main/services/aiden-remote-protocol.ts`, Remote fixtures | Draft/create/send, stream text/thinking/activity, Markdown/code, errors, queue/edit/retry, Stop, search/history, compaction, reopen/live replay | A+B |
| Tools and consent | Shared admission/approval services and native iOS/Android consumers | All approval/question variants, Ask/Allow/Deny, stale/duplicate decisions, grants/revocation, tool outputs and recovery | A+B |
| Workspaces, Git and files | Workspace settings, Git/worktree services, hybrid-new-chat plan | Folderless/projects, add/remove, branch/worktree on send, diff/review, files/attachments, durable changes and no unintended writes | A+B |
| Connectors, skills and memory | `settings/mcp-settings.tsx`, `skills-settings.tsx`, `memory-settings.tsx` | Explicit setup/sign-in, scoped tools/skills, memory CRUD, permissions, export/import and offline/manual-only fetch rules | A+B |
| Bots, Inbox, schedules | Bot runtime, sidebar/Inbox/settings/scheduled-tasks surfaces | Identities/grants, messages, durable runs, routines, deletion, unattended authorization and reconciliation | A+B |
| Browser, terminal, artifacts | `browser-panel.tsx`, `terminal-drawer.tsx`, visual/artifact services | Navigation/origins, sessions, downloads, browser tools, PTY lifecycle, selection, interactive visuals and safe external actions | C+B+A |
| Computer, simulators, Bot computers | `main/services/host-platform-capabilities.ts`, computer/simulator/Bot computer settings | Native permissions, capture/control, pinned helpers/manual downloads, computer lifecycle and accessible controls | C+A+B |
| Devices and remote access | Connections/peer settings; Remote and native clients | Pair/revoke, trust, peers, history/stream recovery, access modes, concurrent clients and offline behavior | A+C+B |
| Voice, images, local/Apple models | Voice/image/local-model settings and platform services | Explicit model downloads, speech/dictation/audio, image generation/history, credential separation and OS capabilities | C+A+B |
| Appearance, settings, help and app shell | `settings/settings-page.tsx`, appearance/about, menus/sidebar | All settings pages, palettes/type sizes, shortcuts, windows, Dock/menu bar, notifications, links, accessibility and help | B+C |
| Delivery, data and privacy | Build/release scripts, credential/storage services, analytics policy | Signed install/upgrade/rollback, optional explicit migration, profile locks, backup, diagnostics, opt-out/manual network rules | C+A |

## Rounds and integration gates

| Round | Parallel deliverables | Exit gate |
| --- | --- | --- |
| 0 — Baseline and seams | A enumerates outcome contracts and first replay runner; B inventories/captures screens and fixes scoring fixtures; C enumerates Electron dependencies and tests browser/terminal/platform feasibility | Inventory has no unexplained entry; first reference/native comparisons run; baseline startup/stream latency, long-history responsiveness and whole-process-tree memory measured with explicit regression budgets; DTO/ownership decisions frozen; independent review |
| 1 — Daily text workflow | A auth/model/workspace/chat/stream/history parity; B onboarding, navigation, composer/transcript and provider/settings basics; C local supervision, secure transport, storage, restart and keyboard/window integration | Same synthetic journeys pass end-to-end; every exposed tool/prompt has a complete native response path, or is explicitly capability-gated for that limited milestone (no Electron-host fallback); permissions and restart failures covered; each implemented screen ≥95; attended account check separately recorded |
| 2 — Agent work and durability | A tools/approvals/questions/queue/retry/compaction/connectors/memory; B all corresponding activity/cards/settings; C attachments/files and recovery/performance harness | All state transitions including cancel/reconnect/crash and competing clients pass; no lost work or silent retries |
| 3 — Desktop surfaces | A browser/terminal/artifact/tool adapters; B browser/terminal/Git/files/visual surfaces; C implement chosen engines and OS permissions | Browser/terminal spike gates passed; native selection/IME/accessibility and containment proven; outcome/UI scores met |
| 4 — Complete capability coverage | A Bots/Inbox/schedules/devices and remaining service parity; B remaining settings, galleries and onboarding; C voice/images/computer/simulators/notifications/platform integration | All cataloged supported-Mac features implemented and verified, with live hardware/account evidence where required |
| 5 — Replacement acceptance | A data compatibility/migration/recovery; B complete visual/accessibility audit; C signing/notarization/update/rollback and clean-Mac tests | All backend contracts pass, every UI fixture ≥95, no critical open findings or untested capability; exact release-artifact acceptance and explicit release decision |

Rounds are acceptance boundaries, not calendar estimates. Split large rounds into reviewed vertical slices. Do not block independent inventories or UI fixture work on host implementation. Browser/terminal feasibility happens in Round 0: a failed engine spike stops dependent parity promises early. Keep the Electron app available throughout; standalone v0.2 has its own profile and is not an automatic data migration.

## Communication between separate threads

The shared local coordination directory is `/Users/sambitbiswas/.codex-workspaces/rune-port-coordination/2026-11-06/`. It is outside worktrees so all three top-level threads see the same records immediately. No credential or private content belongs there. Its records are operational; promote durable decisions and completed evidence into repository docs before integration.

- Each lane alone writes its `host.md`, `ui.md` or `platform.md`: timestamp, round, base/head commit, owned files, completed contract IDs, exact tests/evidence, blockers, dependencies, next step and review status.
- Root alone writes `integration.md` and `decisions.md`, assigning shared-file ownership and accepting/rejecting boundary changes. Lanes write uniquely named request files under `requests/`; root records decisions referencing those requests. Never overwrite another lane's status.
- Read all statuses and decisions at start, before changing a boundary, before integration and at round completion. Write status through a temporary file and atomic rename so readers never see a partial update. Publish status at least every 30 minutes of active work and immediately for a blocker/interface change. Continue independent work while a dependency is pending.
- Existing subagents in one thread can use collaboration messages for prompt delivery. Separate top-level threads do not automatically receive those messages; the files are the shared source of truth. No promise of push notification: readers poll at checkpoints. No email/Slack messages are needed.

## Review and Git protocol

Each lane starts from the same reviewed seed. Make focused local commits after relevant checks. Root integrates accepted lane commits by merge into the integration branch in dependency order (contracts/adapters, UI, app wiring), resolves shared hotspots and reruns integrated gates. For the next round, lanes merge the published integration checkpoint into their branches; never rebase/force-push a reviewed/shared branch. Do not merge into main or publish a release as part of preparing these worktrees.

After **every round in every lane**, spawn a fresh `gpt-6.1-sol`, `reasoning_effort: high`, `fork_turns: none` reviewer. Give it immutable base/head, diff, contracts, evidence and relevant instructions; it does not review its own implementation. Review edge cases, concurrency, stale state, failure/cancel/restart, consent, compatibility, tests and UI states. Store findings with severity, evidence and resolution; fixes need targeted reruns and reviewer confirmation. Root also gets a fresh review of the integrated round. If the requested model is unavailable, record the blocker rather than silently substituting a different model. No round is complete on an unreviewed dirty tree.

Run narrow tests before hosted CI. Run exact-head CI before any future PR merge. Source tests, packaged tests, native/hardware acceptance and signed-distribution acceptance are distinct evidence levels. A passed fixture is not a live-provider or physical-device claim. Avoid raising timeouts/retries or weakening assertions to hide flaky behavior. Update affected README/PRODUCT/guides/plan index and project `.memory`, and record papercuts in each worktree.

## Plan review record

2026-11-06, GPT-6.1 Sol high independent review: addressed the early-round local question/approval completion gate, required calibrated UI deduction anchors plus an independent scorer, and made reference updates invalidate changed/removed behavior as well as catalog additions. Round 0 still must produce the actual calibrated measurements and complete inventories.

## Ready-to-use thread handoffs

Use the lane prompts in [host](rune-port/host-thread.md), [UI](rune-port/ui-thread.md) and [platform](rune-port/platform-thread.md), with the exact checkout/branch table in [worktrees](rune-port/worktrees.md). Start with Round 0, then implement only the agreed next vertical slice. Root's integration thread keeps this plan and the cross-lane decisions current.

## Reconciliation progress, 2026-11-06

The frozen-main merge is now a local candidate, with dedicated native CI wiring and focused server/mobile evidence. See the [reconciliation record](rune-port/main-reconciliation.md) for exact refs and the failing CLI gate. It has not advanced the accepted baseline or completed Round 0.

## Accepted source reference, November 6

Frozen main `f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc` is now integrated for bounded prototype work after [reconciliation validation and fresh reviews](rune-port/main-reconciliation.md). Canonical CLI passes 260 cases with three platform skips; integrated native, transport, host and type checks pass. Earlier failures remain retained and the intermittent startup TLS cause is unproven. Full feature inventory and per-state UI/backend acceptance remain open. The initial reference and its historical comparison receipts remain immutable.

## Bounded setup/history delivery, November 7

[Build 5](rune-port/setup-build5.md) delivers original durable setup/profile outcomes, reviewed native onboarding interactions and active-run history/checkpoint handoff in the local standalone prototype. Three isolated worktrees and fresh GPT-6.1 Sol high source/UI/artifact reviews were used. It does not complete Round 0: inventories, calibrated per-state UI acceptance and all backend outcome gates remain open, including the intermittent TLS failure. Next priorities are first-time keyless provider discovery, portable global instruction parity, rich approval scopes and complete activity/queue/steer presentation.


## Bounded desktop journey and TLS delivery, November 7

[Build 6](rune-port/desktop-build6.md) delivers automatic internal startup, normal project/chat navigation, exact folder paths and non-first project/history restoration. The three worktrees completed fresh GPT-6.1 Sol high source and artifact reviews. A captured wrong-peer TLS listener collision now has a strict-validation-preserving fix; historical attribution and the unmodified legacy-process startup race remain bounded limitations. Canonical CLI295/0/3, native235 plus focused UI/mobile/packaged gates pass. Installed automatic startup and workspace/model-picker presentation were observed; that does not substitute for live-account or installed restart acceptance. The current visible local host label is being corrected separately. Round0 inventory, independent UI scoring and full outcome acceptance remain active.
