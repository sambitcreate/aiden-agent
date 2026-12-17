# Plans

This directory tracks **genuinely active, unshipped, or partially shipped plans** only. Code and git history are the source of truth for shipped behavior — update a row as milestones land, and when one finishes shipping, update the relevant guide in [`docs/`](../README.md) and delete the plan.

Last refreshed 2026-12-17 against `main` (`v0.72.0`, Remote API revision 73, Pi `1.6.0`).

---

## Active Plans

### Unshipped / Blocked

| Plan | Status | Remaining Scope |
| --- | --- | --- |
| [Mobile push and Live Activities over push](mobile-push-relay-plan.md) | Planned (no code yet) | Owner-run stateless Cloudflare Worker relay, APNs + Android FCM, AES-256-GCM sealed previews (claims next Remote rev after 72). Needs owner APNs/Firebase/Cloudflare setup first. |
| [Rust/Rune port](rust-rune-port-plan.md) ([area specs](rust-rune-port/tests.md)) | In progress (v0.1–v0.5 done 2026-12-17; next v0.6) | Rust backend and Rune UI with identical UX on the existing profile. `cargo xtask ci` and `rust-parity` are gated on `--milestone v0.5` (2026-12-17: 1,464 ported, 2 partial and 513 pending at `later`, 46 not-applicable; 0 errors, 0 warnings). v0.5 added scheduled-task webhooks, speech/Read Aloud (`aiden-tts`, `aiden-voice::local_speech::live`), Live voice (`aiden-live`, `aiden-feature-live`, native `rune::Recorder`/display share), Simulators/Devices (`aiden-devices`, `aiden-feature-devices`, software 3D `ViewerRuntime`, macOS VideoToolbox H.264), Bot computers (`aiden-bot-computers`, Linux VMs on Apple silicon Macs per `host-platform-capabilities.ts`), isolated Bot browser credential boundaries, Bots runtime/handlers/routine-events/Telegram/UI/bubbles/Remote Bots (`aiden-bots`, `aiden-bot-runtime`, `aiden-bot-routine-events`, `aiden-bot-handlers`, `aiden-telegram`, `aiden-feature-bots`, `aiden-feature-bots-pages`, `aiden-feature-bot-bubbles`), and Settings/Onboarding wiring. Remaining: v0.6 (Design mode/Studios and `aiden serve` parity), golden pixel drift (report-only), and v0.4–v0.5 deviations (plan 8.6–8.7). Run instructions in `rust/README.md`. |
| [Settings deslop](settings-deslop-plan.md) ([prototype](assets/settings-deslop-prototype.html)) | Proposed (no code yet) | Copy budget, title-only headings, shared settings row/sheet kit, disclosure behavioral tests, lint guardrail. 7 owner decisions open. |
| [Renderer custom-protocol compatibility](renderer-protocol-compatibility-plan.md) | Deferred | Replace `file://` renderer loading and disable `GrantFileProtocolExtraPrivileges` fuse after packaged scheme/preload/worker verification. |
| [Form-fill specialist](form-fill-specialist-plan.md) | Blocked upstream | Scorer groundwork exists disabled in `main/services/form-fill/`; blocked on `cua-driver` document-lifetime identity and atomic conditional writes. |
| [Generation progress notes](generation-progress-notes-plan.md) | Unstarted | Kept for future revisit on assistant progress narration. |
| [Performance, stability, and efficiency](performance-stability-efficiency-plan.md) | Reference / partial | Long-horizon performance checklist; many items have landed piecemeal. |

### Active Multi-Phase Plans

| Plan | Shipped on `main` | Remaining Scope |
| --- | --- | --- |
| [iOS new direction: concept-to-live upgrade](ios-new-direction-upgrade-plan.md) ([track reports](ios-new-direction/t1a-shell.md)) | Foundation kit, Home + Aurora, compact dock + push drawer + tab deck, Chats/Bots/Workspaces/Devices/Settings/Usage lanes, pixel-art device looks, workspace detail & run fold (iOS + Android), Remote rev 71 (keep-awake, Bot recency/memory-text, per-Bot spend, workspace pages) and rev 72 (`live:voice` relay & iPhone Live calls) (`#934`) | Remaining server fills (workspace `git` list fields, mode Option B), Workspace detail bottom composer, live-reply folding, Android Usage month/By Bot & Live call UI, and physical-device/Duo polish. |
| [Design mode v2: live app canvas & component cards](../superpowers/specs/2026-11-23-design-mode-live-app-design.md) | Integrated on `t3/design-mode-v2`: Phases 1a–5c, Phase 7 default-on launch (`AIDEN_DESIGN_LIVE=0` kill switch), Phase 6a Vite-family `*.canvas.tsx` component cards, Phase 6b Next.js bundled Vite runtime + zero-network shims + `DESIGN.md` `@*.canvas.tsx` links, Phase 6c offscreen component snapshots | Review & merge of `t3/design-mode-v2`; frameless audit follow-up. |
| [Bots that start chats in your workspaces](bots-start-chats-plan.md) | PRs 1–4 landed (`#1020`–`#1023`): hidden core, `workspace_chats` tool and per-Bot workspace list, hearing back with Stop/Pause/Delete, desktop Profile started-chats & lineage UI | PR 5: phones and `aiden serve`. |
| [Proactive Aiden](proactive-aiden-plan.md) | Phases 1, 2, 4, 5 (`#879`: keep-awake, check-backs, `/goal`, triggers, `child_chats`) | Phase 3 (background helpers, blocked on `BackgroundSubagentCoordinatorV2` activation) and Phase 6 (phones, `aiden serve`, experiments). |
| [Pull request babysitting](pr-babysitting-plan.md) | A1 (review bots, 10 comment-only cap, 1h red-check card, playbook) | B1 richer signals, C1 `pull_request` tool, C2 tap-to-merge, D1 until-merged + Inbox Watching, D2 phones, G1 goals waiting on PR. |
| [Upstream week of 2026-11-11](upstream-week-2026-11-11-plan.md) | All workstreams except W3 (`#795`–`#808`) | **W3:** suspendable Bot approvals, hook asks, and hand-offs on `pi-durable` signals/park (unblocked since Pi 1.6.0). |
| [Create Images rebuild](design-studio-create-images-rebuild-plan.md) | Track F (`#375`/`#376`), CI-1 (`#382`/`#383`), library/auto-save (`#689`); Design Studio retired for [Design Mode](../design-mode.md) | Create Images release readiness / default-on (currently behind `AIDEN_EXPERIMENTAL_CREATE_IMAGES=1`), direct Google image provider, CI-2+ features, onboarding tile. |
| [Cache-first loading states](cache-first-loading-states-plan.md) | iOS I1 + partial I2 (`#516`); write-side optimistic updates shipped (`#576`) | Remaining read-side cache-first screens across iOS (I3–I8), Android (A1–A5), and desktop renderer (D1–D5). |
| [Long-thread payload upgrade](long-thread-payload-upgrade-plan.md) | No-op timeline skip, compact chat JSON, content-addressed chat images, stream-journal coalescing, Remote HTTP gzip, phone 50-message window | Text-attachment externalization, consecutive timeline coalescing, desktop transcript windowing, bounded Pi blobs, `chats:get` projection. |
| [Managed worktree lifecycle](managed-worktree-lifecycle-plan.md) | P0 (`#185`), admission hardening (`#221`), process-before-files delete (`#500`), deleted-folder restore | Owner kinds, opt-in retention policy, automatic GC, worktree setup scripts, lifecycle UI. |
| [Subagent orchestration expansion](subagent-orchestration-expansion-plan.md) | Complete on `feature/subagents-pi-parity` (Tracks A–D, 16 slices, Remote rev `73`): background subagents & worktrees, ReDoS-safe structured output, acceptance gates, LSP pre-pass, watchdog, custom Markdown agents, per-agent memory & refinements, role-model routing & response-model verification, smart fork, declarative pipelines, 6-layer sandboxed scripted workflows, and content-addressed step reuse + 24h auto-resume | Archive under `completed/` once merged. |
| [Durable jobs & leases](durable-jobs-leases-plan.md) | PR 1 SQLite ledger (`main/services/durable-jobs/`, unwired); Bot slice superseded by Pi Durable | Decision on wiring for ordinary workspace chats (or retiring the unwired ledger). |
| [Code simplification](code-simplification-plan.md) | Phase 1 test-harness consolidation (`[Simplify v2]`); shared structural guards via `#1001` | Dead-code sweep, shared parsers, Remote/IPC, renderer, tools/subagents, storage/build/native, design system and mobile phases, each re-verified against current `main` before it lands. |
| [Audit (39 claims): confirmed fixes](audit-39-confirmed-fixes-plan.md) | Units A–F landed (`#1013`): parallel startup, table-driven `settings:set`, shared `handleIpc`/guards, woff2-only KaTeX, CLI/renderer hot-path wins | Disposition record for deferred follow-ups (#16 `ChatRow` memoization, #21 legacy PID, #23–#25 per-turn/re-read lifecycle redesigns). |

### Narrow Follow-Ups From Shipped Features

- [Shipped feature follow-ups](follow-ups.md) — Consolidated remaining deltas for Agent Slider (Android UI), iPhone Duo (Phase 4 polish), Inline HTML/SVG Previews (Android parity & Mermaid), Workspace Settings (CLI/phones), Inbox Sidebar (exit Beta + onboarding), Hybrid New Chat (Phase 5 remote drafts), Bot Hand-offs/Computers (phone state UI, sign-in hardening & CLI), Gemini TTS Read Aloud (streaming/Voice Studio), Harness Quality Upgrade (H2c/H5b), Hooks (phone step kind), and Voice Dictation (pill silence stop, dictionary biasing & Dictation UX).

---

## Architecture Decision Records

Durable ADRs promoted out of plans live in [`docs/adr/`](../adr/):
- [Studio Foundation ADR](../adr/studio-foundation.md)
- [Create Images ADR](../adr/create-images.md)
