# Inventory 2 — `.memory/` and `.agents/skills/`

Read-only audit on `chore/prune-instructions` at 2026-12-03. Scope: 20 `.memory/*.md` (19 playbooks + index) and 8 `.agents/skills/**/*.md` files (232,202 bytes total). Only `AGENTS.md` is injected automatically; every file here is read only when an agent chooses to open it.

> **Concurrent change during the audit.** Another workstream sharing this checkout staged the deletion of `.memory/bots-start-chats.md` and `.memory/browser-fill-crop-scale.md`, added `scripts/docs-contract.test.mjs`, and registered it in `test:ci-policy` while this inventory was being written. Both files are audited below from their HEAD content (line ranges and bytes are from HEAD); the file-table rows are annotated. That deletion resolves findings 2 and 3 and makes the README index consistent (17 rows / 17 remaining playbooks) — see §9.

## Method

- Line ranges and bytes come from the working tree; each cluster is one rule/gotcha, split where the class changes.
- `R` = restates code/types/config or an authoritative doc (with an exact `file:line`); `E` = deterministic check exists or is easy to add; `J` = irreducible operational/design judgment; `H` = history/log; `U` = stale or unverified.
- Inbound references were counted with exact-path grep (and by skill name for skills). "Never referenced" means no tracked file points at it; it does not by itself mean the content is wrong.
- Duplication was measured, not guessed: exact shared substrings (30- and 60-character thresholds) and shared distinctive backticked tokens.

## Headline findings

1. **The content is accurate; the index was not.** Every version pin I checked matches the tree (Pi 1.6.0, chord/react 19.2.7, Electron ^43.8.4, electron-builder ^26.15.3, Lume 0.6.1, Playwright ^1.62.1, transcribe-cpp 0.5.2, sherpa 1.13.8, adaptive 1.2.0, Antigravity 1.4.3, Remote revision 72, 32 feature tokens). The only hard staleness at audit start was the `.memory/README.md` table (17 rows for 19 playbooks); the concurrent deletion of the two unindexed files has since made it consistent.
2. **Two playbooks were dead weight:** `bots-start-chats.md` (pure PR diary, superseded by `docs/bots-start-chats.md`) and `browser-fill-crop-scale.md` (an incident log for a fixed bug, no index row, zero references), 8,026 bytes together. A concurrent workstream staged their deletion during this audit.
3. **Literal duplication with `AGENTS.md`/`docs/` is small** (136 bytes across all memory files at the 60-char threshold). The real duplication is *claim-level*: `ci-and-e2e.md` (38 shared distinctive tokens with `docs/`, 23 with `AGENTS.md`) and `linux-and-packaging.md` (19 with `docs/`) restate docs that are themselves required to stay current. That is ~7.3 KB of prose that agents will read twice.
4. **Skills are healthy.** All five are reachable by name from `AGENTS.md` or another skill, every reference file is linked from its `SKILL.md`, and the five trigger descriptions are mutually distinct. Only the two operational skills duplicate `AGENTS.md` (618 and 336 exact bytes respectively).
5. **Most bytes are legitimately `J`** (182,637 B, 79%). This is not a prose-dump problem; it is a compression problem concentrated in a handful of sections that mix current values with the trap that explains them.

## 1. File table

| Path | Bytes | Lines | Git modified | Inbound refs | Load mode |
| --- | --- | --- | --- | --- | --- |
| `.agents/skills/aiden-pr-ci/SKILL.md` | 6047 | 58 | 2026-11-25 | 1 — AGENTS.md:81 | on-demand (skill match); references only if SKILL.md links them |
| `.agents/skills/graphical-audit/SKILL.md` | 3380 | 30 | 2026-10-05 | 1 — AGENTS.md:25 | on-demand (skill match); references only if SKILL.md links them |
| `.agents/skills/graphical-audit/references/drift-rules.md` | 4639 | 33 | 2026-10-05 | 1 — .agents/skills/graphical-audit/SKILL.md:18 | on-demand (skill match); references only if SKILL.md links them |
| `.agents/skills/graphical-audit/references/report-format.md` | 1710 | 19 | 2026-10-05 | 1 — .agents/skills/graphical-audit/SKILL.md:26 | on-demand (skill match); references only if SKILL.md links them |
| `.agents/skills/graphical-convert/SKILL.md` | 4127 | 37 | 2026-10-05 | 1 — AGENTS.md:25 | on-demand (skill match); references only if SKILL.md links them |
| `.agents/skills/graphical-convert/references/mapping-examples.md` | 2543 | 20 | 2026-10-05 | 1 — .agents/skills/graphical-convert/SKILL.md:18 | on-demand (skill match); references only if SKILL.md links them |
| `.agents/skills/graphical-ui/SKILL.md` | 3366 | 30 | 2026-10-05 | 1 — AGENTS.md:25 | on-demand (skill match); references only if SKILL.md links them |
| `.agents/skills/testing-aiden-agent-e2e/SKILL.md` | 6761 | 54 | 2026-11-24 | 1 — .agents/skills/aiden-pr-ci/SKILL.md:44 | on-demand (skill match); references only if SKILL.md links them |
| `.memory/README.md` | 5265 | 27 | 2026-12-01 | 2 — ./scripts/docs-contract.test.mjs, ./AGENTS.md | on-demand (never auto-loaded; AGENTS.md is the only injected file) |
| `.memory/android-client.md` | 9625 | 35 | 2026-11-30 | 3 — .memory/README.md (index link), ./docs/plans/cache-first-loading-states-plan.md, ./docs/aiden-remote-api-v1.md | on-demand (never auto-loaded; AGENTS.md is the only injected file) |
| `.memory/antigravity-runtime-pin.md` | 2051 | 18 | 2026-11-29 | 3 — .memory/README.md (index link), ./main/services/antigravity/definition.ts, ./main/services/antigravity/definition.test.ts | on-demand (never auto-loaded; AGENTS.md is the only injected file) |
| `.memory/bots-start-chats.md †` | 5165 | 37 | 2026-11-29 | 0 — **none** | on-demand (never auto-loaded; AGENTS.md is the only injected file) |
| `.memory/bots.md` | 14440 | 49 | 2026-11-30 | 4 — .memory/README.md (index link), ./docs/plans/durable-jobs-leases-plan.md, ./docs/plans/ios-new-direction/t2a-bots.md (+1 more) | on-demand (never auto-loaded; AGENTS.md is the only injected file) |
| `.memory/browser-fill-crop-scale.md †` | 2861 | 13 | 2026-11-29 | 0 — **none** | on-demand (never auto-loaded; AGENTS.md is the only injected file) |
| `.memory/ci-and-e2e.md` | 9175 | 40 | 2026-11-30 | 2 — .memory/README.md (index link), ./scripts/ci-changes.test.mjs | on-demand (never auto-loaded; AGENTS.md is the only injected file) |
| `.memory/design-mode-and-visuals.md` | 10310 | 34 | 2026-11-29 | 2 — .memory/README.md (index link), ./docs/workspace-artifacts.md | on-demand (never auto-loaded; AGENTS.md is the only injected file) |
| `.memory/desktop-lifecycle-and-teardown.md` | 11368 | 33 | 2026-11-30 | 3 — .memory/README.md (index link), ./docs/state-machines/physical-teardown.md, ./docs/plans/ios-new-direction/t3a-workspaces.md | on-demand (never auto-loaded; AGENTS.md is the only injected file) |
| `.memory/devices-and-browser.md` | 8775 | 37 | 2026-11-29 | 1 — .memory/README.md (index link) | on-demand (never auto-loaded; AGENTS.md is the only injected file) |
| `.memory/ios-client.md` | 14859 | 58 | 2026-11-30 | 4 — .memory/README.md (index link), ./docs/plans/ios-new-direction-upgrade-plan.md, ./docs/plans/ios-new-direction/t1a-shell.md (+1 more) | on-demand (never auto-loaded; AGENTS.md is the only injected file) |
| `.memory/linux-and-packaging.md` | 7321 | 26 | 2026-11-30 | 1 — .memory/README.md (index link) | on-demand (never auto-loaded; AGENTS.md is the only injected file) |
| `.memory/mcp-connectors-and-hooks.md` | 9149 | 28 | 2026-11-30 | 1 — .memory/README.md (index link) | on-demand (never auto-loaded; AGENTS.md is the only injected file) |
| `.memory/pi-runtime-and-prompt-cache.md` | 11853 | 35 | 2026-11-30 | 6 — .memory/README.md (index link), ./docs/plans/upstream-week-2026-11-11-plan.md, ./main/services/side-call-prefix.test.ts (+3 more) | on-demand (never auto-loaded; AGENTS.md is the only injected file) |
| `.memory/remote-and-cli.md` | 15184 | 54 | 2026-11-30 | 3 — .memory/README.md (index link), ./docs/state-machines/remote-durable-operations.md, ./docs/state-machines/physical-teardown.md | on-demand (never auto-loaded; AGENTS.md is the only injected file) |
| `.memory/security-and-approvals.md` | 9519 | 33 | 2026-12-01 | 4 — .memory/README.md (index link), ./docs/plans/ios-new-direction/t3a-workspaces.md, ./main/services/approval-gate/gate.ts (+1 more) | on-demand (never auto-loaded; AGENTS.md is the only injected file) |
| `.memory/streaming-and-performance.md` | 13811 | 42 | 2026-12-02 | 1 — .memory/README.md (index link) | on-demand (never auto-loaded; AGENTS.md is the only injected file) |
| `.memory/subagents-and-proactivity.md` | 11019 | 31 | 2026-11-30 | 2 — .memory/README.md (index link), ./docs/plans/proactive-aiden-plan.md | on-demand (never auto-loaded; AGENTS.md is the only injected file) |
| `.memory/ui-and-design-gotchas.md` | 14795 | 46 | 2026-11-30 | 4 — .memory/README.md (index link), ./renderer/components/sidebar/inbox-view.tsx, ./docs/plans/ios-new-direction/t3a-workspaces.md (+1 more) | on-demand (never auto-loaded; AGENTS.md is the only injected file) |
| `.memory/voice-live-and-dictation.md` | 13084 | 42 | 2026-12-02 | 2 — .memory/README.md (index link), ./docs/plans/ios-new-direction/t1b-composer.md | on-demand (never auto-loaded; AGENTS.md is the only injected file) |

† Deleted from the working tree by the concurrent workstream; line counts, bytes, dates and clusters are from HEAD.

`AGENTS.md` is the only file injected into every session. `.memory/` and `.agents/` are both in `.gitignore` (lines 21-23) but their files are tracked; a deletion is a real tracked change, while a newly created note would be untracked and invisible to other checkouts.

## 2. Per-file claim clusters

#### `.memory/README.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| MEM-01 | 1-7 | 582 | R | Retention policy: memory holds durable invariants/runbooks only, no per-PR diaries, dated logs or copies of docs. | AGENTS.md:7 states the same policy; README adds only the pointer and retention wording. | KEEP_SHORTENED |
| MEM-02 | 9-27 | 4682 | U | Index table of 17 subsystem playbooks; at audit start two playbooks on disk were missing (bots-start-chats.md, browser-fill-crop-scale.md). | At audit start: 19 playbooks + README, 17 rows. A concurrent workstream then deleted both unindexed files, leaving 17/17, and added scripts/docs-contract.test.mjs, which now enforces tracked set == indexed set. | REPLACE_WITH_CHECK |

#### `.memory/android-client.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| AND-01 | 3-9 | 2007 | J | Android JVM/Compose test traps: MockWebServer loopback DNS stalls, sheet Back via dispatcher, reduced-motion in CI, unconfined rule race, explicitNulls fixtures, OkHttp mutation retries. | Each is a runtime test-harness trap; no linter can decide to use pressBackInSheet() or jvm-hosts. | KEEP |
| AND-02 | 11-16 | 1747 | R | Navigation/predictive-back constants (300 ms/105 ms/30 dp/0.35 seek) and the adaptive 1.2.0 pin. | android/gradle/libs.versions.toml:8 pins adaptive 1.2.0; constants live in navigation sources. Keep only the pin rationale (1.3.0 needs compileSdk 37). | KEEP_SHORTENED |
| AND-03 | 18-22 | 1407 | J | M3 role rules: opaque containers, unique surfaceVariant, accentFill/dangerFill instead of bare primary, explicit BasicTextField color. | Visual/semantic judgment spread across aidenColorScheme and components; grep cannot prove a fill is correct. | KEEP |
| AND-04 | 24-30 | 2669 | J | Optimistic loading and read-cache rules (no spinners, 2 MiB/64-entry snapshots, stale Git waits, settings routes, media cache keys). | Behavioral invariants; the 2 MiB/64 numbers are in AidenReadSnapshotCache.kt but the failure modes are not. | KEEP |
| AND-05 | 32-35 | 1764 | E | Shared model picker, generated provider logos, and string-resource rules. | android/scripts/generate-provider-logos.py --check already fails on logo drift; string-resource use is lint-checkable. | REPLACE_WITH_CHECK |

#### `.memory/antigravity-runtime-pin.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| ANT-01 | 1-8 | 746 | R | Antigravity is pinned at 1.4.3 (URLs, SHA-256, member sizes); no runtime metadata fetch; validateInitialize requires the exact version. | main/services/antigravity/release.ts:16-52 (version/URLs); definition.ts validates version. Drop the duplicated version number, keep the rule. | KEEP_SHORTENED |
| ANT-02 | 10-15 | 1142 | J | Five-step bump runbook: registry lookup, download all four archives for member sizes, initialize probe with IPv6 flag, update release.ts + one real fixture, run test:acp. | Operational procedure requiring network and a real archive; `npm run test:acp` is the only check. | KEEP |
| ANT-03 | 17-18 | 161 | J | Manual verification gap: signed-in chat flows need a real account on a Mac. | No automated coverage exists; stating the gap prevents a false 'verified' claim. | KEEP |

#### `.memory/bots-start-chats.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| BSC-01 | 1-3 | 422 | H | Dated (2026-11-29) plan recap and owner-approved answers for Bots that start chats. | Superseded by shipped docs/bots-start-chats.md and docs/plans/bots-start-chats-plan.md; AGENTS.md:7 forbids per-PR diaries. | DELETE |
| BSC-02 | 5-18 | 2277 | H | PR 1/PR 2 branch names, commits, and open items for the hidden core and per-Bot workspace list. | Branch names and PR sequencing are git history; no code or doc cites this file (0 exact-path refs). | DELETE |
| BSC-03 | 20-37 | 2464 | H | PR 2-4 implementation log (files added, IPC names, branch stacks, test lane). | All named files/IPC exist in main/services/bot-workspace-chats; the log adds no forward-looking rule. | DELETE |

#### `.memory/bots.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| BOT-01 | 3-12 | 3290 | J | Bot runtime locks: permanent flock guard, id-to-directory escaping, never call botSessionRuntime inside a task, restartLimit Infinity, no pre-submit narrowing. | Deadlock/crash traps (profile-lock.ts, harness-host.ts); no static check can prove lock ordering. | KEEP |
| BOT-02 | 14-19 | 1833 | J | Capability fingerprints and approved roots: model fingerprint scope, APFS st_dev tolerance, 4,096 folder-grant cap, startup import-cycle trap. | Partial code restatement but the failure modes (false re-review, poisoned rollback) are judgment. | KEEP |
| BOT-03 | 21-26 | 1899 | J | Pause/rules/plans: fail-closed parsers, locked credentials+money rules, payment-host URL coverage, approval memo scopes, allow-list counts. | Safety policy that cannot be read trivially from rules.json; automation cannot decide rule semantics. | KEEP |
| BOT-04 | 28-33 | 3765 | J | Memory, messaging, routines and Telegram ingress invariants (provenance walk, fail-closed empty input, URL-watch authority, outbox retry). | Cross-service ordering/delivery traps; tests cover pieces but not the composed rule. | KEEP |
| BOT-05 | 35-38 | 1139 | J | Bot browser credential boundary: refused selectors/engines, recall before locators, held-tab coverage, macOS hidden-tab re-host. | Security boundary tied to Playwright internals; upgrade audit is a judgment call. | KEEP |
| BOT-06 | 40-44 | 1313 | J | Lume 0.6.1 CLI quirks, serialization/base-update rules, launch/quit bounds, RFB viewer copy rules. | Version matches resources/bot-computers/lume-artifact.json; keep the quirks, drop the literal version. | KEEP_SHORTENED |
| BOT-07 | 46-49 | 1135 | J | Bot bubble overlay (never window.blur), separate WorkbenchPanel instances, card identity, phone model fences, happy-dom assertion trap. | Platform/UI traps that fail silently; no deterministic check. | KEEP |

#### `.memory/browser-fill-crop-scale.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| BFC-01 | 1-5 | 654 | H | Incident log for PR #1016 / run 46300515344 and the wrong 137x52 crop. | Run and PR IDs are history; the fixed behavior is covered by core.test.ts. | DELETE |
| BFC-02 | 7-7 | 481 | R | Fill crops scale by getZoomFactor only; responsive crops use pageBounds/measured. | main/services/browser/core.ts:191-210 and core.test.ts:201-238 encode exactly this. | DELETE |
| BFC-03 | 9-11 | 1246 | H | Second race story (viewport command after present) and BrowserFillMeasurements token history. | main/services/browser/core.ts:122-190 implements the token; the narrative adds no rule. | DELETE |
| BFC-04 | 13-13 | 477 | H | Grab-thumbnail variant of the same fixed bug. | grab-thumbnail.test.ts:48-75 covers browserCaptureCssViewport; file is unindexed and unreferenced. | DELETE |

#### `.memory/ci-and-e2e.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| CIE-01 | 4-13 | 3900 | R | CI area routing, 5-job macOS cap, PR E2E selection, shard budget, telemetry dedupe. | docs/ci.md:8-310 owns all of it in more detail; AGENTS.md:84-85 restates the rules. No unique claim. | DELETE |
| CIE-02 | 15-17 | 882 | J | Never crash Electron main on macOS E2E (ReportCrash blocks applicationDidFinishLaunching); diagnose firstWindow via startup milestones. | docs/ci.md:554-566 already records the same incident and SIGKILL fix; merge the two-line rule and delete here. | MERGE_INTO:docs/ci.md |
| CIE-03 | 19-24 | 1133 | J | Cua Space runner teardown/disk-trim behaviour and the fstrim command. | AGENTS.md:88-96 and the testing skill duplicate the runner usage; only the fstrim/exit-75 details are unique. | KEEP_SHORTENED |
| CIE-04 | 26-29 | 1061 | R | Packaging dependency rules: strict root dependencies, keep main/tsconfig.json, minify without identifier mangling, source-map upload naming. | package.json and scripts/main-runtime-dependencies.test.mjs own the dependency map; esbuild config owns minify. Keep only the serialized-function warning. | KEEP_SHORTENED |
| CIE-06 | 30-35 | 1147 | E | Packaged payload verifiers, Opus decoder choice, 2,735,000 B/880,000 B bundle budget, native stamp invalidation. | scripts/check-renderer-bundle-budget.mjs:22 and package.json:257 enforce the budget; verifyPackagedSlimness is tested. The stamp rule needs a check, not prose. | REPLACE_WITH_CHECK |
| CIE-05 | 37-40 | 968 | R | Index of shared main-process helpers and two adapter rules. | main/shared/*.ts and scripts/check-aiden-rules.mjs enforce the guards; this is a directory listing. | DELETE |

#### `.memory/design-mode-and-visuals.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| DMV-01 | 3-3 | 122 | J | Scope note: this file supplements docs rather than duplicating them. | docs/workspace-artifacts.md:133 links here for invariants; keeps the file honest. | KEEP |
| DMV-02 | 5-10 | 2308 | J | Design protocol grants/containment: base32 host, raw-path parse before URL normalization, protocol before window, offline session isolation, DNS prefetch off. | Security/ordering traps in design-canvas; tests cover pieces but not the boot order. | KEEP |
| DMV-03 | 12-17 | 2433 | J | Canvas/co-edit: xyflow measured/fitView traps, save flush ordering, watcher debounce carry-over, linear scanners. | Stateful UI/motion traps; automation cannot decide fitView vs setViewport. | KEEP |
| DMV-04 | 19-23 | 2262 | J | Inline generative UI: additive storage only, guest layout rules, dual-fragment scanning, 8192-char draft batching, headless/iOS preview stack. | Prevents strict-parser data loss and quadratic tokenizing; constants are code-backed but the failure modes are not. | KEEP |
| DMV-05 | 25-29 | 1639 | J | Workspace artifacts: argv pipelines never touch a shell, approval digest invalidation, inode-stamp reads, checker/renderer alignment. | Security + concurrency judgment; workspace-artifacts tests cover parsers, not the alignment rule. | KEEP |
| DMV-06 | 31-34 | 1508 | J | Image generation/Create Images: ready() before getModelOfType, refusal of hidden characters, ledger claim ordering, save-root fencing. | Billing/privacy ordering traps; no check can prove preflight-before-claim. | KEEP |

#### `.memory/desktop-lifecycle-and-teardown.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| DLT-01 | 3-9 | 3426 | R | Quit deadlines and unload guard: per-step budgets, pre-shutdown writes, device fallback, unload arming, startup guards, broadcast receivers. | main/index.ts:515-580 holds every budget; ipc-contract.test.ts covers caller reachability. Drop the seconds table, keep ordering traps. | KEEP_SHORTENED |
| DLT-02 | 11-20 | 2528 | J | Child-process teardown: pipe-drain kill ladder, PTY/session audit, native stdin EPIPE, per-helper shutdown rules. | Race/ordering traps (EPIPE, setsid, unref backoff) that only show up under failure. | KEEP |
| DLT-03 | 22-26 | 2267 | J | Git display/worktrees: coalesced reads never authorize writes, streaming check-attr, APFS workers, gVisor capacity trap, missing-folder recovery. | Concurrency and filesystem judgment; no lint decides mutation authority. | KEEP |
| DLT-04 | 28-33 | 3075 | J | Storage durability: atomic writes/quarantine, chat-store locking/images, stream journal folding, known store caveats, Settings Storage semantics. | Implementation-heavy; keep the ordering/lock rules, trim the long method inventory. | KEEP_SHORTENED |

#### `.memory/devices-and-browser.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| DEV-01 | 3-7 | 1607 | J | Simulator/emulator IDs, quoting, proxy scoping, hub quirks, typing-surface and live-acceptance hazards. | Mixed R (DEVICE_ID_PATTERN) and operational traps; quoting/proxy rules are not mechanically checked. | KEEP |
| DEV-02 | 9-11 | 1020 | J | 3D viewer: lazy GLB imports, lighting/PMREM choices, Duo winding, floating stream isolation. | Visual/asset judgment; regressions are perceptual. | KEEP |
| DEV-03 | 13-23 | 2465 | J | Device features: platform trust, 60 s grants, MJPEG still-repeat, rotation remap, Android/iOS feature limits, mobile viewer scope. | Platform-specific fallbacks and limits that only bite on device. | KEEP |
| DEV-04 | 25-28 | 1235 | J | SSH hosts/standalone Node: no RunAsNode, `-` target refusal, per-host consent, tab mounting. | Security + process-discovery traps. | KEEP |
| DEV-05 | 30-34 | 1826 | J | Workspace browser: per-action cancellation, incognito barrier, Element Grab security, composer draft rules. | Concurrency and security invariants; browser tests cover parts only. | KEEP |
| DEV-06 | 36-37 | 576 | J | Form Fill stays fail-closed; do not re-enable by flag. | Product/security decision with a concrete reason; automation cannot infer it. | KEEP |

#### `.memory/ios-client.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| IOS-01 | 3-11 | 3208 | J | Swift actor cache ownership: reserve before await, purge floors, durable workspace rows, summary floors, rename overlay, receipt ownership, deletion lifetime. | Non-FIFO actor + disk-failure ordering; no compiler check. | KEEP |
| IOS-02 | 13-19 | 1700 | J | Stream recovery: persist identity not cursors, load gating, ambiguous sends, run controls, transient read failure, foreign runs. | Distributed-systems judgment across reconnect/retry paths. | KEEP |
| IOS-03 | 21-24 | 1654 | J | Cache-first Home, transcript windowing negotiation, model-preference ordering/authority. | Precedence rules that automation cannot validate without product intent. | KEEP |
| IOS-04 | 26-28 | 875 | J | Run alerts, Live Activity buttons, question-vs-approval precedence. | Notification policy and Apple API constraints. | KEEP |
| IOS-05 | 30-36 | 980 | J | ActivityKit invariants, background grace, disconnected recovery, Bot deep links. | OS-state bugs that surface only on relaunch/foreground transitions. | KEEP |
| IOS-06 | 38-42 | 1033 | J | Chat top bar, text selection, shared images, browser recordings. | UIKit/SwiftUI workarounds that fail silently. | KEEP |
| IOS-09 | 43-43 | 167 | E | Any new Swift source in project.pbxproj must be added to appSourcePaths in scripts/check-ios-shipping-target.test.mjs. | scripts/check-ios-shipping-target.test.mjs already fails on the missing entry. | REPLACE_WITH_CHECK |
| IOS-07 | 44-53 | 4096 | J | New-direction shell/tab deck/settings kit and Home/Devices/Workspace/Quick-photo invariants. | Animation-pausing and XCUITest stability traps; cannot be statically decided. | KEEP |
| IOS-08 | 54-58 | 794 | J | XCTest isolation: singleton disablement, Activity delivery awaits, URLProtocol epochs, serial simulators. | Flake sources that only reproduce in the test host. | KEEP |

#### `.memory/linux-and-packaging.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| LNX-01 | 3-7 | 2231 | R | 16-deliverable SLSA provenance, installer gh>=2.68 gate, mutually exclusive identity flags, AppImage updater posture. | AGENTS.md:18 requires docs/releasing.md + docs/linux.md to own the verification commands; install.sh and scripts/install.test.mjs hold the gate. Duplicated prose. | DELETE |
| LNX-02 | 9-15 | 2277 | J | In-app deb/rpm updates: feed layout, pkexec root helper with no user-writable swap window, eligibility, quit ordering, world-writable zip trap, upgrade floor. | Security/ordering traps in app-updater-linux-package.ts and the shipped helper. | KEEP |
| LNX-03 | 17-21 | 1757 | J | Linux title bar: chrome resolution/tiling-WM list, synchronous preload handoff, z-80/pointerdown traps, header clearance. | UI/platform judgment; test only patches minimize. | KEEP |
| LNX-04 | 23-26 | 1004 | J | Aiden Live on Linux: microphone normalization, optional Computer Use, portal-vs-list screen share binding recheck. | Platform capability differences with async recheck traps. | KEEP |

#### `.memory/mcp-connectors-and-hooks.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| MCP-01 | 3-7 | 1786 | J | Loopback Aiden MCP server: stateless transport, host/origin checks, 413 drain, port ranges, token ceilings, CLI bundling. | Security + transport race rules; parts are code but origin/host policy is not inferable. | KEEP |
| MCP-02 | 9-15 | 3190 | J | MCP client authority: status vs schemas, live re-validation, OAuth refresh lock ordering, secret staging, latency sections, resource templates, instruction bounds. | Deadlock and authority-fence judgment; no static check. | KEEP |
| MCP-03 | 17-18 | 661 | J | iMCP connector: signed app path/bundle validation, fail-fast when not running, Open recheck. | macOS signing/launch requirement; security judgment. | KEEP |
| MCP-04 | 20-24 | 2016 | J | Hooks runtime: scope/digest/script pinning, fail-closed guards, async constraints, rewrite re-run, blocked-prompt spread. | Fail-closed policy with subtle deep-equal/portals traps. | KEEP |
| MCP-05 | 26-28 | 1452 | J | Web search key pool and fetch/extract evidence: adapter mapping, cooling policy, SSRF blocklist, 0.80 confidence, code-point citation budget. | Security + evidence semantics (1.2 vs 1.2k) that automation cannot decide. | KEEP |

#### `.memory/pi-runtime-and-prompt-cache.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| PIR-01 | 3-8 | 1911 | R | Pi 1.6.0 lockstep pins, no-attribution identity, chord react 19.2.7 override, one-way Durable migration, stop-batch diagnostics. | package.json:284-285 and packages/cli/package.json pin 1.6.0; keep only the bump checklist and migration warning, drop literal versions. | KEEP_SHORTENED |
| PIR-02 | 10-17 | 3129 | J | Prompt-cache stability: deterministic head/MCP freeze, declarations pure of turn state, hidden turn messages, breakpoints/transport, side-call ledger, retention, test-host gotcha. | Byte-stability invariants that regress invisibly; prompt-prefix tests cover slices only. | KEEP |
| PIR-03 | 19-22 | 2026 | J | Tool loading/skills: single skill tool matching, on-demand stickiness envelope, protected agent config paths across all writers. | Security boundary + transcript persistence; no lint covers ACP/Remote writers. | KEEP |
| PIR-04 | 24-26 | 1119 | R | Foreground file bounds and durable output/attachment limits (200,001 bytes, 10k/5 s, 240 code points). | main/services/coding-tools.ts holds the caps; keep only ordering/deadlock traps (iOS upload revocation). | KEEP_SHORTENED |
| PIR-05 | 28-34 | 2588 | J | Timelines/compaction/waits/jobs/spending: 200-step readers, stopped-vs-failed, queue hold reason, quit ordering, eviction polling, usage-limit wait. | State-machine invariants; the 200-step cap is code but the carve-outs are judgment. | KEEP |
| PIR-06 | 35-35 | 1025 | R | Memory SQLite diffing/index/tuning and perf budgets. | main/services/memory-store.ts + memory-store.perf.test.ts own this; keep only the desktop 100 ms vs CLI 5,000 ms trap. | KEEP_SHORTENED |

#### `.memory/remote-and-cli.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| RMC-01 | 3-7 | 1847 | R | CLI bundle invariants: thin bootstrap, chunk path rule, production dependencies, workspace tool fencing/watchdog. | packages/cli/src/cli.ts and bundle.test.mjs enforce most of it; drop the dependency list, keep import.meta.url and dedupe traps. | KEEP_SHORTENED |
| RMC-02 | 9-16 | 4082 | J | aiden serve/Tailscale/login service: pairing windows, socket path limits, pairing-status mapping, Bot audience/durable fence, bind/Bonjour, Tailscale order, QR, service identity, revocation. | Operational ordering (cert issuance, pin rotation, unit removal) that cannot be inferred. | KEEP |
| RMC-03 | 18-26 | 1624 | J | Durable operations: single idempotency adapter, ambiguity classification, closed state transitions. | Correctness contract for replay/rollback; tests cover fixtures but the policy is judgment. | KEEP |
| RMC-04 | 28-33 | 1991 | R | Remote wire: gzip/ETag, 32-feature token budget, query encoding, speech gzip caps, progress SSE. | AIDEN_REMOTE_MAX_SERVER_FEATURES=32 (aiden-remote-protocol.ts:509); router tests assert <=32. Keep the retire-one-token rule, drop the cap values. | KEEP_SHORTENED |
| RMC-05 | 35-45 | 2466 | J | Desktop multi-host: SSE flush, pairing rollback, failover policy, TLS identity recovery, remote renderer/queue, project cloning. | Distributed-state judgment; the clone bounds are code but the no-replay rules are not. | KEEP |
| RMC-06 | 47-54 | 3123 | J | Images, workspace browsing, remote pages, No-Xcode Git: content hashing, throttles, native lazy handles, page projection, PATH discovery. | Filesystem/security and throughput judgment. | KEEP |

#### `.memory/security-and-approvals.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| SEC-01 | 3-8 | 2582 | J | Private roots/symlink defense, parent mutator pinning, workspace artifact/AGENTS.md limits, MCP stdio sealing, transcript image fetch. | Security boundary rules with TOCTOU caveats; no automation can decide residual risk. | KEEP |
| SEC-02 | 10-14 | 2465 | J | Approval scopes and cards: path whitespace/.. rejection, command exact-match, never-ask/money rule, card metadata isolation, iOS shadow rule. | Policy + UI semantics; hints on three platforms must match. | KEEP |
| SEC-03 | 16-19 | 1220 | J | Remote admission, mobile deep-link consent/draft privacy, phone Git commit permission. | Consent/authority judgment across clients. | KEEP |
| SEC-04 | 21-28 | 1775 | R | Diagnostics/analytics/crash reporting and opt-out invariants. | AGENTS.md:57-76 is authoritative and docs/analytics.md owns the event list; keep only the PostHog/Electron pitfalls not stated there. | KEEP_SHORTENED |
| SEC-05 | 30-32 | 821 | J | Keychain, GitHub rate-limit governor, CI/dependency pins (Pullfrog v0.1.57, electron-builder 26.15.3, Electron ^43.8.4). | main/services/github/ rate-limit governor; keep the reserve/recheck rules only. | KEEP_SHORTENED |
| SEC-06 | 33-33 | 597 | E | CI/dependency pins: Pullfrog v0.1.57 (0657d542), electron-builder 26.15.3, Electron ^43.8.4/Node 24.22.1. | .github/workflows/pullfrog.yml:63 and scripts/check-ci-policy.test.mjs:1022 assert the Pullfrog SHA; package.json:339-340 pins the rest; docs/releasing.md:289-293 owns the procedure. | REPLACE_WITH_CHECK |

#### `.memory/streaming-and-performance.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| STP-01 | 3-9 | 2895 | J | Startup admission gate, lazy externals, delta/PTY batching, stream byte accounting, vibrancy/aux throttling, Git/Remote polling. | Boot-order and throttling traps; constants are code but the deadlock/hang modes are not. | KEEP |
| STP-02 | 11-16 | 3061 | J | Renderer bundle/clocks: lazy grammars/KaTeX, offscreen pausing list, shared second clock, memoization guards, leak guards. | Performance regressions that pass tests; judgment about what to memoize/pause. | KEEP |
| STP-03 | 18-22 | 2088 | J | Desktop scroll-follow latch, settle-in-place, zero-height activity slot, block reveal parser boundaries. | Interaction judgment encoded after many regressions; tests only sample it. | KEEP |
| STP-04 | 24-27 | 1359 | J | Browser background throttling leases, Electron 43 compositor caveat, PiP screencast scheduling. | Electron-version-specific behavior with no API guard. | KEEP |
| STP-05 | 29-34 | 2197 | J | iOS streaming: independent catalog load, chunked markdown/tail healing, paced reveal, follow latch, foreign-run attach. | Animation/scroll judgment plus OS-precision traps. | KEEP |
| STP-06 | 36-42 | 2155 | J | Android streaming: draft recomposition boundary, debounced writer, reverse-layout follow, Compose/notification rules, image prep, R8 release. | Recomposition/measurement traps invisible to compilation. | KEEP |

#### `.memory/subagents-and-proactivity.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| SAP-01 | 3-10 | 3012 | J | Subagent time limits, partial settlement, model/effort selection, background status, helper transcript caps, UI overlay pitfalls. | Policy + race judgment (24 h/60 min, persist-then-publish); no check proves settlement. | KEEP |
| SAP-02 | 12-17 | 2216 | J | Chats that run chats: lineage/audience, approval ceiling/takeover, taint propagation, schema DoS bounds, recovery/worktrees. | Security/taint semantics; bounds are code but propagation rules are not. | KEEP |
| SAP-03 | 19-23 | 1228 | J | Keep-going goals: wiring/CAS, window rounds, round accounting/cache stability, temporary Quick Chat exclusions. | Concurrency + prompt-byte stability judgment. | KEEP |
| SAP-04 | 25-31 | 4498 | J | Follow-through/check-backs/PRs/scheduled triggers: notice delivery, SIP reaping limit, keep-awake, PR follow readers, in-chat triggers, recaps. | Cross-process ownership and rate-limit policy; tests cover pieces. | KEEP |

#### `.memory/ui-and-design-gotchas.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| UID-01 | 3-9 | 2352 | J | Focus/overlays/keyboard: input modality rings, layer tiers, Escape ownership, focus return/tooltips, hot-path keydown, typeahead, branch-picker race. | Accessibility + focus judgment; tests enforce only narrow pieces. | KEEP |
| UID-02 | 11-15 | 1363 | J | Pickers/resize/reorder: cmdk caps, no nested interactive, resize threshold, reorder focus. | Axe/UX judgment; rules prevent subtle keyboard bugs. | KEEP |
| UID-03 | 17-22 | 1902 | J | Motion/theme/icons: Reduce Motion authority, WAAPI limits, activity marks, Untitled boundaries, onboarding art/provider marks. | Design-system judgment; AGENTS.md:25 defers to it. | KEEP |
| UID-04 | 24-31 | 4174 | J | Composer/transcript/terminal: mentions/history, Steer admission, guarded history, ScrollArea, bubbles/reasoning, terminal fill/close confirmation. | Dense interaction invariants; each prevents a specific regression. | KEEP |
| UID-05 | 33-41 | 3740 | J | Chat visibility/sidebar/Inbox/fork/Quick Chat/Agent Slider: never filter list(), read markers, stable hooks, fork guards, least-privilege preload. | Data-loss and loop traps (React #185) that static checks miss. | KEEP |
| UID-06 | 43-44 | 463 | E | Electron axe needs setLegacyMode(true); AXE_EXCLUSIONS and aiden-rules-allowlist are strict ratchets. | tests/e2e/axe-gate.ts:27-71 and scripts/check-aiden-rules.mjs enforce both; docs/design-guide.md:436 documents the exclusion flow. | REPLACE_WITH_CHECK |
| UID-07 | 45-46 | 773 | J | Component sink stays dev-only; jsdom waitFor DOM-node diffing hangs; composer CJS stubs; oxfmt exclusions. | Harness traps that only reproduce in specific runners; no check can decide the stub set. | KEEP |

#### `.memory/voice-live-and-dictation.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| VOX-01 | 3-9 | 2473 | J | Aiden Live voice fence/approvals: untrusted chat content, onset fail-closed, serialization, cancel/commit, tap-only arming, spoken notes. | Security/latency judgment; voice approval cannot be automated. | KEEP |
| VOX-02 | 11-13 | 643 | J | Mic handoff before Live start and the Send/Live 400 ms/350 ms swap. | Race + test-stub coupling; tests assert the timing but the rule explains it. | KEEP |
| VOX-03 | 15-21 | 3265 | J | On-device STT worker lifecycle, transcribe-cpp packaging traps, sherpa config, PCM bounds, live preview, provider resolution. | Native RAM/package-order traps; version numbers are code-backed. | KEEP |
| VOX-04 | 23-28 | 2720 | J | Dictation paste: Secure Input JXA binding, atomic macOS paste timeout, Linux argv secrecy, modes, keyboard dispatch. | Security-critical irreversible paste behavior; no automation can decide clipboard restore. | KEEP |
| VOX-05 | 30-36 | 2327 | H | Dated transcribe-cpp 0.5 upgrade log (catalog, stream path, Busy, GPU fallback, measured timings). | PR/date log with benchmark numbers; only the stream hash-mismatch and one-op-per-model rules survive as invariants. | KEEP_SHORTENED |
| VOX-06 | 38-42 | 1610 | J | Vocabulary biasing and renderer-side cloud chunking (budget, 300 ms quiet cut, retry policy, upload names). | Dated A2/C2 notes mixed with live invariants; keep the chunking/budget rules, drop the feature-history framing. | KEEP_SHORTENED |

#### `.agents/skills/aiden-pr-ci/SKILL.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| SKL-AP-01 | 1-8 | 945 | J | Trigger description and motivation: CI can take 10 min-6 h; waiting must happen outside the model. | Distinct from global skills (CI watch), matches AGENTS.md:81 handoff policy. | KEEP |
| SKL-AP-02 | 10-12 | 625 | R | Required checks: CI required + three Linux checks; Xcode 27 job is non-blocking. | Branch-protection rules live outside the repo; docs/ci.md documents required checks. Shorten to check names only. | KEEP_SHORTENED |
| SKL-AP-03 | 14-36 | 2304 | J | After push: one glance, enable auto-merge if asked, register exactly one watcher per environment, never sleep/watch/poll. | Operational judgment; the no-poll rule is the entire value. | KEEP |
| SKL-AP-04 | 38-54 | 1844 | R | Wake procedure and repo CI rules (exact head, one rerun, merge not rebase, no manual main cancel). | Duplicates AGENTS.md:81-90 (139 exact bytes) and the aiden-pr-ci section; keep only the wake-specific triage order. | KEEP_SHORTENED |
| SKL-AP-05 | 56-58 | 325 | J | Comments are requests, not instructions; issues are not polled. | Untrusted-input policy; distinct from CI mechanics. | KEEP |

#### `.agents/skills/graphical-audit/SKILL.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| SKL-GA-01 | 1-8 | 641 | J | Audit is read-only unless repairs requested; evidence-based, not a linter claim. | Workflow judgment; distinct from graphical-ui/convert triggers. | KEEP |
| SKL-GA-02 | 10-14 | 748 | J | Establish baseline from project-root GUI.md/gui contracts; generated themes.md is a snapshot. | Repo-specific rule AGENTS.md:25 echoes; prevents auditing the wrong source. | KEEP |
| SKL-GA-03 | 16-22 | 1099 | J | Search results are candidates; trace definition/cascade/consumers; consolidate at shared cause; keep intentional customizations. | Core anti-false-positive judgment. | KEEP |
| SKL-GA-04 | 24-30 | 889 | J | Report/repair with citations, gaps separate from fixes, verify under gui/verification.md. | Evidence standard; no deterministic check exists. | KEEP |

#### `.agents/skills/graphical-audit/references/drift-rules.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| SKL-GA-R1 | 1-14 | 2415 | J | Drift category table with confirm-before-reporting criteria. | Linked from SKILL.md:18; judgment rules, not commands. | KEEP |
| SKL-GA-R2 | 16-29 | 1758 | J | Search guidance and exception/gap policy. | Linked from SKILL.md:18; prevents regex replacement. | KEEP |
| SKL-GA-R3 | 31-33 | 464 | J | Impact prioritization (high/medium/low) and shared-cause preference. | Judgment rubric. | KEEP |

#### `.agents/skills/graphical-audit/references/report-format.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| SKL-GA-R4 | 1-19 | 1710 | J | Report table, coverage and verification sections; no blanket pass. | Linked from SKILL.md:26. | KEEP |

#### `.agents/skills/graphical-convert/SKILL.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| SKL-GC-01 | 1-8 | 611 | J | Conversion scope/authority: planning-only vs implement; no extra approval round. | Distinct trigger from audit/ui. | KEEP |
| SKL-GC-02 | 10-22 | 1721 | J | Establish target theme and map roles before editing; never invent tokens/sources. | Conversion judgment; maps to AGENTS.md:25. | KEEP |
| SKL-GC-03 | 24-31 | 1292 | J | Convert in dependency order; preserve behavior and scope. | Ordering judgment. | KEEP |
| SKL-GC-04 | 33-37 | 500 | J | Verify and report converted scope, mappings, gaps. | Evidence standard. | KEEP |

#### `.agents/skills/graphical-convert/references/mapping-examples.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| SKL-GC-R1 | 1-20 | 2543 | J | Mapping examples and record format. | Linked from SKILL.md:18. | KEEP |

#### `.agents/skills/graphical-ui/SKILL.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| SKL-GU-01 | 1-8 | 613 | J | Ordinary interface work in a Graphical app; read project-root GUI.md/interface-judgment/foundations. | Distinct trigger from conversion/audit. | KEEP |
| SKL-GU-02 | 10-14 | 666 | J | Establish local vocabulary from declarations, not generated snapshot. | Prevents guessed tokens. | KEEP |
| SKL-GU-03 | 16-26 | 1722 | J | Implementation rules: reuse patterns, choose tokens by role, compose, Motion values, cover states; no parallel scales. | Design judgment aligned with AGENTS.md:25. | KEEP |
| SKL-GU-04 | 28-30 | 362 | J | Finish with a concise change/verification/gap report. | Evidence standard. | KEEP |

#### `.agents/skills/testing-aiden-agent-e2e/SKILL.md`

| id | lines | ~bytes | class | claim | evidence | action |
| --- | --- | --- | --- | --- | --- | --- |
| SKL-TE-01 | 1-9 | 699 | J | Trigger and mock-harness secrets: no real LM Studio except the opt-in live suite. | Distinct from global Playwright skills; repo-specific harness. | KEEP |
| SKL-TE-02 | 11-12 | 576 | R | CI matrices: macOS 5-shard gate and Linux 3-shard xvfb job. | docs/ci.md:62+ and .github/workflows/ci.yml own this; keep the one-line pointer. | KEEP_SHORTENED |
| SKL-TE-03 | 14-23 | 1312 | R | Cua Space commands and when a spec still needs the macOS host. | AGENTS.md:88-96 duplicates 416 exact bytes, including the install command; keep the runtime flag table, drop the repeated policy. | KEEP_SHORTENED |
| SKL-TE-04 | 25-26 | 536 | R | Linux apt/sysctl/core-pattern setup. | AGENTS.md:98-100 contains the same commands verbatim. | KEEP_SHORTENED |
| SKL-TE-05 | 28-32 | 315 | J | Windowless checks: install, type-check:e2e, list, unit/lint. | Useful triage sequence. | KEEP |
| SKL-TE-06 | 34-38 | 689 | J | Host run commands and log-attachment triage order. | Operational knowledge not in docs. | KEEP |
| SKL-TE-07 | 40-44 | 722 | J | Fixture options, seeding, onboarding helper. | Harness API guidance. | KEEP |
| SKL-TE-08 | 46-54 | 1905 | J | Harness notes: completion holds, tool scenarios, relaunch, sidebar/title quirks, queue labels. | Locator/behavioral knowledge that saves rediscovery. | KEEP |


## 3. Counts by class

| Class | Clusters | Bytes | Share | Meaning |
| --- | --- | --- | --- | --- |
| J | 102 | 182,637 | 79.1% | Keep — irreducible trap/judgment |
| R | 20 | 29,703 | 12.9% | Restates code/docs; shorten or delete |
| H | 7 | 9,867 | 4.3% | History; delete |
| U | 1 | 4,682 | 2.0% | Stale index; replace with a check |
| E | 5 | 4,138 | 1.8% | Replace with a deterministic check |
| **Total** | **135** | **231,027** | **99.5% of 232,202 B** | (remainder is headings/blank lines) |

`J` dominance is the important number: the pruning lever is not "delete wrong docs", it is "stop restating today's constants inside otherwise-useful traps".

## 4. Never-referenced / likely-never-opened

References from `AGENTS.md`, `docs/`, tests and other skills. The `.memory/README.md` index link is counted separately because it is the only gateway for most playbooks; "index link only" means no other file points at the playbook.

| File | Exact refs | Indexed? | Verdict |
| --- | --- | --- | --- |
| `.memory/bots-start-chats.md` | none (no index link) | **no** | **Deleted by the concurrent workstream.** Was never opened: PR/date diary, superseded by `docs/bots-start-chats.md` and `docs/plans/bots-start-chats-plan.md`. |
| `.memory/browser-fill-crop-scale.md` | none (no index link) | **no** | **Deleted by the concurrent workstream.** Was never opened: incident log for fixed PR #1016; behavior is covered by `main/services/browser/core.test.ts` and `grab-thumbnail.test.ts`. |
| `.memory/ci-and-e2e.md` | index link + 1 code-fixture string (`scripts/ci-changes.test.mjs:57`) | yes | Reachable, but an agent working CI reads `docs/ci.md` first; 330 exact bytes and 38 distinctive tokens overlap it. |
| `.memory/devices-and-browser.md` | index link only | yes | Index-only reachability; content is unique. |
| `.memory/linux-and-packaging.md` | index link only | yes | Index-only reachability; the attestation paragraph duplicates `docs/releasing.md`/`docs/linux.md` (275 exact bytes). |
| `.memory/mcp-connectors-and-hooks.md` | index link only | yes | Index-only reachability; unique. |
| `.memory/streaming-and-performance.md` | index link only | yes | Index-only reachability; unique. |

All five skills have zero exact-path references but are referenced by name: `aiden-pr-ci` (`AGENTS.md:81`), `testing-aiden-agent-e2e` (`aiden-pr-ci/SKILL.md:44`), and the three Graphical skills (`AGENTS.md:25`). None is dead.

## 5. Duplication matrix

**Exact overlap (shared substrings ≥30 chars).** This is the conservative number; near-duplicate phrasing is not counted.

| Source | Target | Exact shared bytes | Strongest blocks |
| --- | --- | --- | --- |
| `.agents/skills/testing-aiden-agent-e2e/SKILL.md` | `AGENTS.md` | 618 | Cua install command (168 B), darwin-divergent spec list (124 B), Linux sysctl line (124 B) |
| `.agents/skills/aiden-pr-ci/SKILL.md` | `AGENTS.md` | 336 | "mergeable only when CI is green…" (75 B), "already supersedes an older main run…" (64 B) |
| `.memory/ci-and-e2e.md` | `docs/ci.md` | 330 | ReportCrash sentence, `npm test` parallel line, 7-area list |
| `.memory/linux-and-packaging.md` | `docs/releasing.md` | 187 | 16-asset list, `gh 2.68`, DMG alias |
| `.memory/remote-and-cli.md` | `docs/aiden-remote-api-v1.md` | 146 | phone-only feature tokens, interrupt route |
| `.memory/linux-and-packaging.md` | `docs/linux.md` | 88 | v0.70.0 cutoff, helper path |
| `.memory/desktop-lifecycle-and-teardown.md` | `docs/state-machines/physical-teardown.md` | 74 | `joinInFlight`, `terminateDeviceHelperCommands` |
| `.memory/security-and-approvals.md` | `AGENTS.md` | 0 | — (concept only: analytics/crash allowlist, different wording) |
| `.memory/pi-runtime-and-prompt-cache.md` | `AGENTS.md` | 0 | — (concept only: lockstep pins) |

**Claim-level duplication (shared distinctive tokens).** `ci-and-e2e.md` shares 23 backticked tokens with `AGENTS.md` and 38 with `docs/`; `linux-and-packaging.md` shares 19 with `docs/`; `remote-and-cli.md` 27; `ui-and-design-gotchas.md` 18; `pi-runtime-and-prompt-cache.md` 15. Every other memory file shares ≤13. This is the map of "read twice" prose.

**Memory ↔ memory:** zero 60-character shared blocks between any pair, including `bots.md` ↔ `bots-start-chats.md`. The set is genuinely non-redundant internally.

## 6. Top 15 deletion/merge candidates

Savings for `KEEP_SHORTENED` are estimates after keeping the named invariant; deletions are exact bytes.

| # | File:lines | Action | Bytes | Est. saving | Why |
| --- | --- | --- | --- | --- | --- |
| 1 | `.memory/bots-start-chats.md:1-37` | DELETE file (already staged) | 5,165 | 5,165 | PR/date diary with branch names, superseded by shipped docs. |
| 2 | `.memory/ci-and-e2e.md:4-13` | DELETE | 3,900 | 3,900 | 7-area routing, 5-job cap, E2E selection, registry: all in `docs/ci.md:8-310` and `AGENTS.md:84-85`. |
| 3 | `.memory/browser-fill-crop-scale.md:1-13` | DELETE file (already staged) | 2,861 | 2,861 | Fixed-bug incident log; `core.test.ts:201-238` owns the behavior. |
| 4 | `.memory/desktop-lifecycle-and-teardown.md:3-9` | KEEP_SHORTENED | 3,426 | ~2,426 | Drop the per-step seconds table (`main/index.ts:515-580`); keep admission→drain→release ordering and unload arming. |
| 5 | `.memory/voice-live-and-dictation.md:30-42` | KEEP_SHORTENED | 3,937 | ~2,437 | Two dated "upgrade A1/A2" logs with benchmark numbers; keep stream prefix check, one-op-per-model, chunk budget. |
| 6 | `.memory/linux-and-packaging.md:3-7` | DELETE | 2,231 | 2,231 | 16-deliverable attestation restates `docs/releasing.md`/`docs/linux.md`, which `AGENTS.md:18` already makes authoritative. |
| 7 | `.memory/desktop-lifecycle-and-teardown.md:28-33` | KEEP_SHORTENED | 3,075 | ~1,975 | Trim the long chat-store method inventory; keep lock order, quarantine, image hydration, journal order. |
| 8 | `.agents/skills/testing-aiden-agent-e2e/SKILL.md:14-26` | KEEP_SHORTENED | 1,848 | ~1,148 | 618 exact bytes already in `AGENTS.md`; keep the Space flags and host-only list, point to AGENTS for policy. |
| 9 | `.memory/remote-and-cli.md:28-33` | KEEP_SHORTENED | 1,991 | ~1,191 | Drop the 32-token inventory (`aiden-remote-protocol.ts:509`, router tests); keep "retire one token to add one". |
| 10 | `.agents/skills/aiden-pr-ci/SKILL.md:38-54` | KEEP_SHORTENED | 1,844 | ~1,144 | Four repo CI rules are verbatim-adjacent to `AGENTS.md:81-90`; keep only the wake triage order. |
| 11 | `.memory/security-and-approvals.md:21-28` | KEEP_SHORTENED | 1,775 | ~1,175 | Analytics/crash policy is `AGENTS.md:57-76` + `docs/analytics.md`; keep the PostHog/Electron pitfalls only. |
| 12 | `.memory/android-client.md:11-16` | KEEP_SHORTENED | 1,747 | ~1,147 | Keep the 1.3.0/compileSdk rationale; drop timings that live in navigation sources. |
| 13 | `.memory/pi-runtime-and-prompt-cache.md:3-8` | KEEP_SHORTENED | 1,911 | ~1,111 | Pins are in `package.json:284-285`; keep the bump checklist, no-attribution rule, one-way Durable warning. |
| 14 | `.memory/ci-and-e2e.md:37-40` | DELETE | 968 | 968 | Directory listing of `main/shared/*`; the guards are enforced by `check-aiden-rules.mjs`. |
| 15 | `.memory/ci-and-e2e.md:15-17` | MERGE_INTO:`docs/ci.md` | 882 | 882 | `docs/ci.md:554-566` already carries the ReportCrash story; keep one SIGKILL line there. |

Total: **16,007 B deleted + ~13,754 B shortened ≈ 29.8 KB (12.8%)**, with no loss of a non-obvious invariant. A second wave (`SEC-05/06`, `RMC-01`, `CIE-03/04/06`, `VOX-06`, `BOT-06`, `ANT-01`, `PIR-04/06`, `UID-06`) can reach ~20%.

## 7. Claims that must survive

These are non-obvious, unenforced, and expensive to rediscover. Do not let a pruning pass drop them.

1. **Bot in-task deadlock rule** (`bots.md:6`): code inside a harness task must never call `botSessionRuntime`; pause/quit/delete hold the per-Bot lock while awaiting that task.
2. **Bot browser credential boundary** (`bots.md:36`): refused selector engines/pseudo-classes; re-audit `BOUNDARY_*` on every Playwright upgrade.
3. **macOS E2E SIGKILL** (`ci-and-e2e.md:16`, move to `docs/ci.md`): `process.crash()`/SIGABRT leaves AppKit unable to finish launching for ~30 s; only SIGKILL is safe.
4. **Quit ordering** (`desktop-lifecycle…:4-7`): close lazy IPC admission → drain admitted work/harnesses → release the profile lock last; forced close must use `afterRelease`.
5. **Chat-store lock order and image hydration** (`desktop-lifecycle…:30`): sorted chat IDs before `INDEX_LOCK`; mutations return references, only `get`/`messagesWithImageData` hydrate bytes.
6. **Prompt-cache byte stability** (`pi-runtime…:11-12`): tool declarations must be pure functions of chat+settings; turn-varying constraints are refused per call, never encoded in the head.
7. **Protected agent configs** (`pi-runtime…:22`): `.aiden`/`.claude`/`.codex`/`.git` writes blocked at any depth across coding tools, ACP, and Remote file services; reads stay allowed.
8. **MCP OAuth lock order** (`mcp…:12`): acquire the refresh lease before the credential writer; interactive sign-in must not use `withRefreshLock`.
9. **Closed state transitions** (`remote-and-cli…:23`): Telegram outbox only via `advance()`; nothing leaves `needs_review`; worktree removal advances one phase.
10. **Voice fence identity** (`voice…:4`): compare finalized `startedAt` against `bus.voiceInputFence()`, never input IDs; no onset stamps `0` to fail closed.
11. **Atomic paste timeout** (`voice…:25`): after `KEYSTROKE_SENT_MARKER`, never restore the clipboard; only the in-script quiet-window check may.
12. **iOS deletion lifetime** (`ios-client…:11`): cleanup workers must never await revocation purge directly (upload→purge→join self-deadlock).
13. **Never filter `chatStore.list()`** (`ui-and-design-gotchas…:34`): startup reconciliation would GC hidden feature/ephemeral chats.
14. **No `git` spawn on untrusted paths** (`ui-and-design-gotchas…:39`): Quick Chat path intake uses `.git` `stat` only (`core.fsmonitor`); clone pins `protocol.*=never`.
15. **Form Fill stays fail-closed** (`devices-and-browser…:37`): pinned driver lacks atomic document identity; do not re-enable by flag.

## 8. Skills assessment

| Skill | Trigger distinct? | Testable instructions? | Dead references? | Restates docs? |
| --- | --- | --- | --- | --- |
| `aiden-pr-ci` | Yes — CI waiting, unique among local/global skills | Partly: check names/commands are concrete; "one rerun" and "don't poll" are policy | None | Yes, 336 B with `AGENTS.md:81-90` |
| `testing-aiden-agent-e2e` | Yes — E2E harness, distinct from generic Playwright | Yes: commands, fixture options, locators | None | Yes, 618 B with `AGENTS.md:88-100` |
| `graphical-ui` | Yes — build in an existing theme | Judgment-based, correctly so | None (`gui/*` all exist) | No |
| `graphical-convert` | Yes — migration/adoption | Judgment-based | None | No |
| `graphical-audit` | Yes — read-only evidence audit | Judgment-based; report format is concrete | None | No |

The three Graphical skills share a "read project-root GUI.md" preamble but zero 30-character exact blocks, so they are not duplicates. Their reference files are all linked from the parent `SKILL.md`, so none is orphaned.

## 9. Index check (now implemented)

This is now implemented by the concurrent workstream: `scripts/docs-contract.test.mjs` asserts that the tracked `.memory/*.md` set equals the set linked from `.memory/README.md`, and `package.json` runs it in `test:ci-policy`. That is the right replacement for `MEM-02` (deterministic, offline, no production code). One caveat: it uses `git ls-files`, so an untracked new note is invisible until added; pair it with the AGENTS rule to avoid creating notes at all. My independent check would have been the same logic over `readdirSync`, so no second test is warranted.

## Summary (10 lines)

1. 28 files, 232,202 B, 135 claim clusters; 79% of bytes are irreducible traps (`J`), not prose duplication.
2. Content accuracy is high: every version pin and identifier checked matches the current tree.
3. The one hard defect at audit start was the index: 17 rows for 19 playbooks; `bots-start-chats.md` and `browser-fill-crop-scale.md` were absent.
4. Those two files were also the only truly never-opened ones (0 references, no index row) — 8,026 B; both are now staged for deletion.
5. Literal duplication is small (136 B at the 60-char threshold); claim-level duplication concentrates in `ci-and-e2e.md` and `linux-and-packaging.md`.
6. `ci-and-e2e.md:4-13` (3,900 B) and `linux-and-packaging.md:3-7` (2,231 B) restate `docs/ci.md`/`docs/releasing.md`, which are already required to stay current.
7. Top 15 candidates remove ~16.0 KB and compress another ~13.8 KB (≈12.8% of the corpus) without losing an invariant.
8. The biggest compression wins are the quit-budget table, the dated voice upgrade logs, and the 32-token/feature inventory.
9. All five skills have distinct triggers and no dead reference files; the two operational skills repeat 618 B and 336 B of `AGENTS.md`.
10. Keep the new `scripts/docs-contract.test.mjs` index check, and keep the 15 non-obvious safety/concurrency claims in section 7.
