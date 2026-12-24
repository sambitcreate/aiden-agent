# Rust/Rune port spec: agent runtime and chat orchestration

Area owner: planner-agent. Status: draft for the v0.1 plan (2026-12-05).
Scope: the agent loop (Pi), tool execution, approvals, compaction, thinking/reasoning, steering/queueing, Stop, subagents, goals, tool loading, built-in tools, slash commands (semantics), hooks and skills.

Neighbouring specs and where the line falls:

| Neighbour | They own | This spec owns |
| --- | --- | --- |
| `providers.md` | pi-ai port: `Model`, credentials, the per-provider HTTP/SSE stream, thinking-level maps, usage/cost | The `ModelStream` trait the loop calls (section 3.2), retry and cut-off policy around it |
| `storage.md` | Chat store, Pi journal bytes (`JsonlSessionRepo`, Pi 0.87.1 format), tool-output store files | The `SessionPort` trait the runtime appends through, compaction entries' meaning |
| `transcript.md` | Message list, activity feed rendering, reasoning block, composer, busy-send pill, queued-message strip, slash palette UI | Timeline data (step labels, statuses), reasoning text projection, run-input admission results and receipt copy, slash command catalog data, the approval card |
| `remote.md` | Remote API HTTP/SSE wire, `aiden serve` process | The `GenerationEvent` stream both desktop and server consume; one shared engine for both |
| `settings.md` | Settings pages (Approvals, Hooks, Skills, Subagents) | Approval mode semantics, rules evaluation, hook/skill runtime |
| `design.md` | Tokens, `aiden-ui` primitives (Button, Text, DropdownMenu, Tooltip) | Approval card composition using them |

---

## 1. Inventory

### 1.1 Backend capabilities (main process)

| Capability | TS source | Notes |
| --- | --- | --- |
| IPC entry: start, cancel, run input, approve, questionnaire, handoff | `main/handlers/chat.ts:32-251` | `chat:start` returns `{streamId, accepted, started}`; stream/turn ids validated with `isSafeSubagentIdentifier` |
| Generation pipeline (admission, init, run, settlement) | `main/services/llm-client.ts` (8,559 lines; `start` at :4231, `[runAdmittedStart]` :4331-7970, public API :4222-8559) | One giant closure today. Emits `chat:delta`, `chat:reasoning-delta`, `chat:tool`, `chat:status`, `chat:approval`, `chat:timeline`, `chat:done`, `chat:error`, `chat:questionnaire`, `chat:todo`, `chat:subagents`, `chat:artifact` |
| Pi agent loop | `node_modules/@earendil-works/pi-agent-core/dist/agent-loop.js` (680 lines), `agent.js` (440), `types.d.ts` | `runLoop`: steering poll, `prepareNextTurn`, `declareToolChanges`, `prepareRequest`, stream, tool batch, `finishTurn`, follow-ups, `explicitContinuation` |
| Managed runtime harness | `main/services/pi-agent-runtime-harness.ts` (3,384 lines; class at :940, `runManaged` :1961, `queueSteer` :2756, `queueFollowUp` :2775, `abort` :2846, `cancelAndSettle` :2853) | Extensions (:103-153), terminal outcomes (:241-270), run input (:314-328), retry/continue/stop events (:330-384), queue receipts (:396-401), queue cap 32 (:941) |
| Managed run gate | `main/services/pi-managed-run-state.ts` (81 lines) | Pure reducer: running / queue open-closed / stop requested / stop-before-run / shutdown-interrupted |
| Retry policy | `main/services/model-call-retry.ts` | 5 retries, 2/4/8/16/32 s, cap 60 s; timeouts at most 2 retries |
| Cut-off continuation | `main/services/cut-off-reply.ts` | `MAX_CUT_OFF_CONTINUATIONS = 2`, exact host-guard text |
| Parallel reads | `main/services/side-by-side-tools.ts` | Only `read_file, list_dir, glob, grep, web_search, web_fetch` + read-only MCP; max 4 at once |
| Runtime events / effects / failures | `pi-runtime-events.ts`, `pi-runtime-effect-core.ts`, `pi-runtime-effect-store.ts`, `pi-runtime-failure.ts`, `pi-runtime-tool.ts`, `provider-failure.ts` | Effect evidence outside the journal; renderer-safe failure classes |
| Session journal port | `main/services/pi-session-port.ts` (append message/compaction/branch summary/custom, buildContext, branch, moveTo) | Bytes owned by `storage.md` |
| Context projection | `generation-context.ts` (tool result text cap 32,000 chars; recent tool output budget 40,000 tokens; response reserve 20%; safety 5%; min reserve 1,024), `generation-messages.ts` | `transformContext` + `convertToLlm` |
| Compaction | `pi-compaction-core.ts` (1,608), `pi-compaction-session-store.ts`, `compaction-precompute.ts`, legacy `@aiden/pi-legacy-harness` `harness/compaction/compaction.js` (prompts at :295, :298, :330, :480; defaults :75), `renderer/shared/compaction.ts` (reserve 16,384, keep recent 20,000), `pi-vcc/` (VCC engine) | Reasons `threshold`, `overflow`, `manual` |
| Prompt assembly | `chat-system-prompt.ts`, `chat-prompt-assembly.ts`, `chat-prompt-sections.ts`, `prompt-cache-breakpoints.ts`, `prompt-cache-lifetimes.ts`, `response-format-guidance.ts` | Byte-stable prefix is tested (`prompt-prefix-stability.test.ts`) |
| Turn admission and ownership | `chat-turn-admission.ts`, `chat-turn-admission-lifecycle.ts`, `chat-generation-owner.ts`, `chat-generation-start.ts`, `generation-settlement.ts`, `generation-initialization-terminal.ts` | One generation per chat; owner = renderer document |
| Steer / queue admission, owed turns | `chat-run-input-admission.ts`, `chat-owed-turns.ts`, `chat-owed-turn-start.ts`, `chat-owed-turn-prompts.ts`, `renderer/shared/chat-run-input.ts`, `docs/chat-composer-busy-controls.md` | `MAX_RUN_INPUT_TEXT = 200,000` |
| Stop | `chat-cancel.ts` (`lifecycle` vs `user_stop`), `GENERATION_CANCELLATION_ORIGINS` in `renderer/shared/generation-timeline.ts:100-107` | |
| Timeline (activity steps) | `generation-timeline.ts` (projector :437, `safeToolDescriptor` :276-430), `renderer/shared/generation-timeline.ts` (types :18-128, version 3), `generation-delta-coalescer.ts` | Labels are user-facing copy |
| Thinking levels | `chat-thinking-level-reconcile.ts`, `generation-runtime.ts`, `renderer/shared/{anthropic,codex,google,provider}-thinking.ts`, `generation-thinking.ts`, `agent-slider.ts` | Level maps live in `providers.md`; reconcile + disclosure here |
| Tool approval coordinator | `tool-approval.ts` (498): outcomes `allowed/denied/cancelled/detached/unavailable` (:128), block reasons (:145-164), prompt phases (:137), shared cards for identical parallel calls, per-run denied memory | |
| Approval gate (pure) | `approval-gate/gate.ts` (9-step order at :6-37), `tool-classes.ts`, `run-approval.ts`, `run-taint.ts`, `workspace-tool-approval.ts`, `approval-analytics.ts` | Decision table test pins every row |
| Approval mode | `renderer/shared/approval-mode.ts` (labels, help copy, workspace policy, legacy tiers) | |
| Approval rules | `approval-rules/*`, `tool-approval-rules.ts` | Always-allow / ask / block rules |
| Auto judge | `approval-judge/judge.ts`, `model-complete.ts` | Only steps 6 and 8 |
| Tool assembly | `tools.ts`, `agent-tool-assembly.ts`, `chat-turn-tool-policy.ts` | Mode allowlists |
| On-demand tools | `on-demand-tools.ts` (`load_tools`, `ON_DEMAND_TOOL_NAMES` :26-), `docs/tool-loading.md` | `aiden-chat-orchestration` `prompt/on_demand.rs` (list, `load_tools`) and `prompt/on_demand_turn.rs` (what each step declares, the saved record); Bot turns declare every tool |
| Built-in coding tools | `coding-tools.ts` (2,206): `read_file`, `write_file`, `edit_file`, `list_dir`, `glob`, `grep`, `run_command`; limits :43-68; `APPROVAL_TOOL_NAMES` :72; `summarizeToolCall` :670; `RUN_COMMAND_DESCRIPTION_GUIDANCE` :2022 | `coding-tool-matcher.ts`, `coding-tool-glob-worker.ts`, `bounded-shell-command.ts`, `model-file-policy.ts` |
| Web tools | `web-fetch*.ts`, `public-only-fetch.ts`, `web-extract-core.ts`, `web-page-text.ts`; `web-search*.ts` (20+ adapters) | |
| Everyday extensions | `ask-user-question-*`, `rpiv-todo/`, `rpiv-btw/`, `advisor-*`, `display-image-extension.ts`, `context-pressure-tools.ts` | |
| Skills | `skill-registry*.ts`, `skills-discovery.ts`, `skill-tools.ts` (one `skill` tool), `skill-invocation-turn.ts`, `claude-plugin-skill-roots.ts`, `docs/skills.md` | |
| Hooks | `hooks/` (12 events at `hook-types.ts:10-23`), `workspace-chat-hooks.ts`, `agent-surface-hooks.ts`, `hooks-tool.ts`, `hook-blocked-prompt.ts`, `docs/hooks.md` | macOS/Linux only |
| Subagents | `subagents/` (193 files), `chat-orchestration/` (child chats, completion delivery), `main/handlers/subagent*.ts` | |
| Goals / check-backs | `goal/` (goal-core, loop, reviewer, verdict, round start, proposals), `renderer/shared/goal.ts` (50 rounds, 3 stalls, 30 min waits, 1.5 s settle), `docs/keep-going-goals.md` | |
| Slash commands | `renderer/shared/slash-commands.ts` (catalog :153-, limits :6-16), `renderer/lib/slash-command-*.ts` | |
| Server (`aiden serve`) | `packages/cli/src/daemon-chats.ts` uses `pi-coding-agent` `createAgentSession` (a second runtime), `daemon-approvals.ts`, `daemon-turn-lifecycle.ts` | The Rust port unifies both on one engine |

### 1.2 User-facing surfaces

| Surface | TS source | Owner |
| --- | --- | --- |
| Approval card above the composer (plain command, file diff, summary fallback, specialized bodies) | `renderer/components/chat-approval-card.tsx`, `approval-card-parts.tsx`, `approval-code-well.tsx`, `renderer/shared/approval-card-model.ts`, `renderer/lib/approval-shortcuts.ts` | this spec |
| Answered approval status line ("Allowed once", "Denied", ...) | `approval-card-parts.tsx:142-167`, `approval-card-model.ts:176-183` | this spec |
| Activity feed rows ("Read file", "Run command", "<Step> stopped") | `renderer/components/activity-feed.tsx`, `renderer/lib/agent-steps.ts` | transcript (labels from here) |
| Reasoning block ("Thinking", live line) | `renderer/components/reasoning-block.tsx` | transcript (text from here) |
| Thinking control and agent slider | `thinking-control.tsx`, `agent-slider.tsx` | transcript/composer (levels from here) |
| Busy send pill (Steer / Queue) and Stop | `busy-send-button.tsx` (hold 450 ms, :30), copy at :26-27 | composer (admission from here) |
| Queued messages strip, receipts | `queued-messages.tsx`, `renderer/lib/chat-message-queue.ts:373-404` | composer (copy functions from here) |
| Ask-user-question card, todo panel, btw card | `ask-user-question-*.tsx`, `todo-panel.tsx`, `btw-card.tsx` | later milestones |
| Goal bar, goal proposals | `goal-bar.tsx` | later |
| Subagent chips, roster, panel, helper chat | `subagent-*.tsx`, `subagents-panel.tsx` | later |
| Hook proposal approval, Settings → Hooks | `hook-proposal-approval.tsx`, `settings/hooks-settings.tsx` | later |
| Slash palette | `composer-slash-palette.tsx` | composer (catalog from here) |

---

## 2. Exact UX contract

Everything below is binding for the Rune port. Values come from source; tokens resolve through `renderer/styles.css` and `renderer/shared/appearance.ts` (the design spec maps them to `aiden-theme`).

### 2.1 Approval card (`ChatApprovalCard`)

Layout, top to bottom (`chat-approval-card.tsx:456-711`, `approval-card-parts.tsx:22-140`, `styles.css:668-752`):

| Element | Measurement / token | Source |
| --- | --- | --- |
| Shell | `bg-popover`, padding 16 (`p-4`), radius `--radius-composer` 40 px squircle, shadow `--elevation-composer` (light `0 2px 8px rgb(0 0 0/.12)`, dark `.45`), scrolls vertically inside the space the composer footer leaves (`min-h-0 overflow-y-auto overscroll-contain`) | `styles.css:274,449,542,668-673` |
| Focus-within tint | background `color-mix(popover 98%, text-primary)`, 150 ms ease-out | `styles.css:672,730-732` |
| Section focus | `tabIndex=-1`; focus ring 2 px `focus-ring`, offset 2, only `:focus-visible` | `:565-575` |
| Icon tile | 44×44 (`size-11`), radius 14 squircle, `bg-fill-accent`, glyph 20 px (`size-5`) `text-fill-accent-foreground`; glyph: SquareTerminal (command), FilePen (edit), FilePlus (write), ShieldQuestion (other), CalendarClock (schedule) | `approval-card-parts.tsx:22-28`, `chat-approval-card.tsx:78-97`, `styles.css:686-689` |
| Short window | at window height ≤ 560 px the tile is hidden and the next element loses its top margin | `styles.css:691-701` |
| Title | `Text variant=strong`, centered, `text-balance`, margin-top 10 (`mt-2.5`); "1 of N" suffix in `font-normal text-tertiary` with 6 px left margin when N>1 | `:584-591` |
| Command well | margin-top 12, `bg-well`, radius 40−16 = 24 px squircle, max-height 160 (`max-h-40`), padding 12 vertical, 16 left; right padding 48 (words face), 80 (command face with words), 40 (command only); `whitespace-pre-wrap break-words`, text selectable, focusable (`tabIndex=0`) | `:104-190`, `styles.css:681-684` |
| Command faces | Words face: tertiary small caption "What it will do" then the explanation. Command face: caption "Command" (only when an explanation exists), a non-selectable tertiary `$ ` prompt, then the command in mono | `:124-150` |
| Flip button | top-right (8 px inset) icon-only small transparent button, ArrowLeftRight 14 px, tooltip and aria-label "Show the command" / "Show what it will do"; Copy button "Copy command" only on the command face | `:153-171` |
| Flip motion | only a person-initiated flip animates: 200 ms (`--motion-duration`), `cubic-bezier(0,0,0.2,1)`, from `opacity 0, perspective(640px) rotateX(-60deg)` to none; none under Reduce Motion | `styles.css:705-723` |
| Command tags | centered wrap row, gap 6, margin-top 8; Badge red with TriangleAlert for `risk`, gray `font-normal text-secondary` for `calm`; list label "What Aiden sees in this command" | `:174-190` |
| File diff well | margin-top 12, max-height 224 (`max-h-56`), padding 10 vertical, mono small, scrolls both axes, rows padded 16 horizontally; edit rows prefixed `- `, `+ `, `  ` (non-selectable), removed `bg-status-red-surface text-status-red`, added green, context tertiary; write rows plain primary; empty: "Empty file" / "No visible change"; footer "N more line(s) not shown"; sr-only "Removed: "/"Added: " | `:195-245` |
| Summary fallback | small mono well, max-height 128, padding 12/16, selectable | `:622-633` |
| Meta line | small secondary, centered, margin-top 10: "`path` · N line(s)" (write), "`path` · A added, R removed" (edit), else "`<requester>` is paused until you choose." | `:71-76`, `:634-651` |
| Workspace grant note | "This action needs workspace permission. To allow future actions of this type, choose Allow in this workspace." | `:652-656` |
| Unreviewable body | "Aiden cannot safely authorize this action from this view. Deny it here or review the exact action on the device that owns this chat." | `:593-597` |
| Invalid privileged | title "Invalid privileged approval blocked", footer "This malformed privileged action cannot be allowed. Deny it to continue." | `:585-587,635-636` |
| Actions | container-query row, margin-top 14, gap 8; two equal `size=large` buttons: Deny (`variant=filled`) and Allow (`variant=accent`); labels: "Deny"/"Cancel" (form fill)/"Dismiss" (hook); "Allow once"/"Sending…"/"Fill N field(s)"/"Allow for run"/"Apply" | `approval-card-parts.tsx:44-139`, `chat-approval-card.tsx:684-709` |
| Remember menu | when scopes beyond once exist: Allow joins a 40 px chevron button (border-left `fill-accent-foreground/25`, aria-label "More ways to allow"), menu opens on top, aligned end, 320 px wide; each row label + small tertiary hint | `approval-card-parts.tsx:98-136` |
| Scope labels and hints | "Allow once", "Allow in this chat", "Allow in this workspace"; hints "Won't ask again for this exact command here. Undo in Settings → Approvals.", "... until Aiden quits.", workspace: "Won't ask again before running commands / changing files / using your Mac with Computer Use in this workspace. Remove it in Workspace settings." | `tool-approval-scope.ts:90-101`, `chat-approval-card.tsx:253-281` |
| Keyboard | ⌘↩ allow once, ⌘⌫ deny (Ctrl+Enter / Ctrl+Backspace on Linux and Windows); only when the message box is empty (no text, not even spaces, no staged attachment), focus is not in another text field/terminal/editor/device screen, no overlay is open, no repeat/alt/shift; hints shown on buttons at 65% opacity, 6 px left margin, only when the actions container is ≥ 448 px (`@md`) | `renderer/lib/approval-shortcuts.ts`, `approval-card-parts.tsx:65-74` |
| Go to approval | focus card without scrolling, then scroll nearest (smooth unless Reduce Motion), accent tint `color-mix(popover 88%, status-accent)` fading over 1,200 ms decelerate; under Reduce Motion it holds still for 1,200 ms then disappears | `chat-approval-card.tsx:317-341`, `styles.css:738-752` |
| Live status (a11y) | polite status region outside the card that survives between approvals: "Approval needed for `<tool>`[, 1 of N]" / "`<Bot>` needs approval for ..." / "Approval needed for Computer Use"; the card body remounts per approval id | `:376-395`, `:413-431` |
| Headlines | "Run on your Mac?", "Change files on your Mac?", "Use your Mac with Computer Use?", "Save this scheduled task?", "Change this automation?", else "Review before `<tool label>`[ → target]" (Linux uses the platform computer noun) | `approval-card-model.ts:108-125` |
| Answered line | one-row shell, padding 16×10, icon Check (green) / X / Clock (tertiary), small secondary label: "Allowed once", "Allowed in this chat", "Allowed in this workspace", "Always allowed", "Denied", "No longer active" | `approval-card-parts.tsx:142-167`, `approval-card-model.ts:176-183` |

### 2.2 Backend copy the UI shows verbatim

- Block reasons sent to the model (`tool-approval.ts:145-164`): "The user denied this action.", "Approval is unavailable while this response continues in the background. Return to the chat and retry the action.", "Aiden could not present the approval request. Return to the chat and retry the action.", "The action was cancelled before approval.", and the attended-schedule decline text.
- Truncated tool batch error (Pi `agent-loop.js`): `Tool call "<name>" was not executed: the response hit the output token limit, so its arguments may be truncated. Re-issue the tool call with complete arguments.`; unknown tool `Tool <name> not found`; abort `Operation aborted`; blocked default `Tool execution was blocked`.
- Cut-off continuation text (`cut-off-reply.ts`): "[Aiden host guard] Your previous reply was cut off before it finished. Continue exactly where it stopped, without repeating anything already written and without any preamble."
- Step labels (`generation-timeline.ts:276-430`): "Read file", "List directory", "Find files", "Search files", "Write file", "Edit file", "Run command" (detail = model's description, never the command), "Web search", "Fetch web page" (host only), "Ask a question", "Update task list", "Compact context", and the rest; unknown tools are title-cased. Safe issue details (:52-58).
- Run-input receipts (`renderer/lib/chat-message-queue.ts:373-404`, `docs/chat-composer-busy-controls.md`): "Steering the current run", "Queued to run next", "Saved to the chat — the run was cancelled before it could use it", "... the run queue was full", "... it wasn't sent to the run", "... the run ended before it could use it"; steer rejections "Aiden is stopping this response, so it can't take guidance.", "This response already has the maximum pending guidance. Queue it instead.", "Steer accepts plain text only.", "The current response has ended. Send your message normally."
- Busy pill modes (`busy-send-button.tsx:26-27`): Steer "Add guidance without stopping" (aria "Steer response"), Queue "Run after this response" (aria "Queue message"); title "Click to send · hold for options"; chevron aria "Choose message action".
- Approval mode labels and help (`approval-mode.ts:16-33`): "Auto", "Ask", "Never ask" and their help lines.
- `run_command` description guidance (`coding-tools.ts:2022-2023`) and every tool description/schema string: the model sees them, so they are byte-identical.
- System prompt text (`chat-system-prompt.ts`, `response-format-guidance.ts`) byte-identical.

### 2.3 Behavioural contract (must match)

1. One generation per chat; a second `start` while busy fails with "This chat already has a response in progress." and the other start-gate messages at `llm-client.ts:4243-4261`.
2. The renderer subscribes before start (caller-supplied stream id), so no opening token is lost.
3. Streaming: text deltas in order, a separator inserted between assistant turns (`assistantTurnTextSeparator`), a `reset` delta then full text when the terminal message differs from the streamed projection (`llm-client.ts:7066-7090`). Reasoning deltas are separate and exposed only for providers that expose reasoning; reasoning segments separated by a blank line.
4. Tool batches: sequential unless every call is a side-by-side read; approvals are asked one at a time before any call in the batch runs; at most 4 reads run at once; identical parallel calls share one card; a denied effect is never asked again in the same run.
5. Stop: cancels the exact stream, cancels pending approvals ("cancelled" outcome), marks running steps `cancelled` with `stoppedByUser`, ends with `done{cancelled:true, cancellationOrigin:"user_stop"}`; Pi never drains steer or follow-up queues after an aborted terminal; accepted steer input stays in the transcript once and is never re-run.
6. Steer/queue admission as specified in `docs/chat-composer-busy-controls.md` (committed-before-admitted, queue cap 32, owed turn when the queue closed first).
7. Retry: provider transient failures retry with 2, 4, 8, 16, 32 s waits (max 7 attempts including one compact-and-retry); timeouts at most 3 tries; Stop during a wait ends without another request.
8. Cut-off replies continue at most twice; tool calls in a length-stopped message never run.
9. Context overflow compacts then retries once; threshold compaction before the request when usage crosses `contextWindow − reserveTokens`.
10. Timeline step status machine: `pending → awaiting_approval → running → completed | failed | blocked | cancelled`; timeline status `running → completed | failed | cancelled`; first-writer-wins cancellation origin.

---

## 3. Rust/Rune design

### 3.1 Principles

- One engine for desktop and `aiden serve`. Today the server runs a second runtime (`pi-coding-agent` `createAgentSession` in `packages/cli/src/daemon-chats.ts:26`); the port runs both on `aiden-agent-runtime`, which removes a class of parity bugs. The server-only behaviours in `docs/tool-loading.md` (no `skill` tool, skill loading off for workspace chats) become configuration, not a fork.
- Headless crates are `#![forbid(unsafe_code)]`, clippy-clean, no `unwrap()` on user-data paths, and have no Rune dependency. UI crates depend on headless crates, never the reverse (opencode-rune's layering rule, `ARCHITECTURE.md` "Tier 3").
- Every behaviour with phases is an explicit `enum State` + `fn step(&mut State, Event) -> rune::machine::Effects<Effect>` (opencode-rune `AGENTS.md` "Explicit state machines"; `rune_core::machine` at `crates/rune-core/src/machine.rs`, re-exported as `rune::machine`). Headless crates use the same shape through a tiny local `Effects` type (or `rune-core` directly, which has no GPU dependency) so they stay Rune-free.
- Async: `tokio` (multi-thread runtime) in headless crates. The loop needs concurrent tool calls, cancellable timers (retry waits, approval timeouts of 5 and 30 minutes), process groups and streaming HTTP; `aiden serve` needs the same runtime for its HTTP server. opencode-rune uses blocking `ureq` on `rune::task` threads because it is only a client; we are the server. Cancellation is `tokio_util::sync::CancellationToken` (parent run token → child per tool/approval), mirroring `AbortSignal`.
- Desktop bridge: the Rune app starts one tokio runtime on a dedicated thread in `AppSpec::setup` (`setup: Option<fn(&mut S, Waker)>`, `crates/rune/src/tooling.rs:33`). Commands go in through a `tokio::sync::mpsc::UnboundedSender<AgentCommand>`; events come out through `std::sync::mpsc` plus the `rune::Waker` (`Arc<dyn Fn() + Send + Sync>`, `crates/rune-core/src/lib.rs:52`), drained in `AppSpec::poll` (`:36`) in the Ingest phase, the way opencode-rune's `tick::poll_stream` drains its SSE inbox (`apps/desktop/src/tick.rs:93-165`).

### 3.2 Crates

All under `rust/crates/`. Names are proposals; align with the master plan.

| Crate | Kind | Purpose | Ports |
| --- | --- | --- | --- |
| `aiden-agent-core` | headless | Pi agent loop | `pi-agent-core` `agent-loop.js`, `agent.js`, `types.d.ts`; `runToolCall` for nested (codemode) calls |
| `aiden-agent-runtime` | headless | Managed run harness: run gate, retries, cut-off and Stop continuations, extensions, durability through `SessionPort`, effect evidence, terminal outcomes, runtime events | `pi-agent-runtime-harness.ts`, `pi-managed-run-state.ts`, `model-call-retry.ts`, `cut-off-reply.ts`, `side-by-side-tools.ts`, `pi-runtime-*.ts`, `provider-failure.ts` |
| `aiden-compaction` | headless | LLM compaction (prompts verbatim from the frozen 0.87.1 harness), token estimation, budget resolution; VCC later | `pi-compaction-core.ts`, `pi-compaction-session-store.ts`, `renderer/shared/compaction.ts`, legacy `compaction/*.js` |
| `aiden-approvals` | headless | Pure gate, tool classes, run approval policy, taint, `ApprovalCoordinator`, rules evaluation, approval-mode policy, card model strings, previews and scopes | `approval-gate/*`, `tool-approval.ts`, `tool-approval-rules.ts`, `approval-rules/*`, `renderer/shared/{approval-mode,approval-card-model,tool-approval-scope,tool-approval-preview,command-reading}.ts` |
| `aiden-tools` | headless | Built-in tools, schema validation, `summarize_tool_call`, `safe_tool_descriptor`, side-by-side policy, on-demand declarations, tool output store, bounded shell | `coding-tools.ts`, `coding-tool-matcher.ts`, `bounded-shell-command.ts`, `model-file-policy.ts`, `web-fetch*.ts`, `public-only-fetch.ts`, `on-demand-tools.ts`, `tool-output-*.ts` |
| `aiden-chat-orchestration` | headless | `GenerationService` (the `llmClient` replacement): turn admission, owners, initialization, run wiring, settlement, run-input admission, owed turns, timeline projector, delta coalescer, prompt assembly, context projection, thinking reconcile, `GenerationEvent` stream, receipt copy | `llm-client.ts` (split by phase), `chat-*.ts` listed in 1.1, `generation-*.ts`, `chat-system-prompt.ts`, `chat-prompt-*.ts`, `prompt-cache-*.ts` |
| `aiden-slash` | headless | Slash command catalog (data table copied 1:1), argument parsing, ranking, availability | `renderer/shared/slash-commands.ts`, `renderer/lib/slash-command-core.ts` |
| `aiden-agent-testkit` | dev-only | `FauxModel` (scripted `AssistantMessageEvent` streams, port of `pi-ai/providers/faux`), fake tools, in-memory `SessionPort`, temp workspaces, paused tokio clock, parity macros | test support |
| `aiden-feature-approvals` | Rune feature | Approval card, answered line, ask-card frame, approval shortcuts, reply machine | `chat-approval-card.tsx`, `approval-card-parts.tsx`, `approval-shortcuts.ts` |
| Later: `aiden-skills`, `aiden-hooks`, `aiden-goals`, `aiden-subagents`, `aiden-web-search`, `aiden-extensions` (ask-user-question, todo, btw, advisor, display-image) | headless (+ feature crates for their UI) | | |

Dependency direction: `aiden-agent-core` ← `aiden-agent-runtime` ← `aiden-compaction` (runtime calls it through a trait) ← `aiden-chat-orchestration` → `aiden-tools`, `aiden-approvals`, `aiden-slash`. External: `aiden-ai` (providers spec: messages, `Model`, `ModelStream`), `aiden-store` (storage spec: `SessionPort`, chat store).

### 3.3 Key types (`aiden-agent-core`)

Messages mirror pi-ai exactly (`pi-ai/dist/types.d.ts:255-420`) and serialize with serde to the same JSON (field names in camelCase) so journals round-trip. They belong in `aiden-ai`; this crate re-exports them.

```rust
pub enum AgentMessage { System(SystemMessage), User(UserMessage), Assistant(AssistantMessage), ToolResult(ToolResultMessage), Custom(CustomMessage) }
pub enum StopReason { Pending, Stop, Length, ToolUse, Error, Aborted, Deferred }
pub enum ThinkingLevel { Off, Minimal, Low, Medium, High, Xhigh, Max }

#[async_trait]
pub trait AgentTool: Send + Sync {
    fn name(&self) -> &str;
    fn label(&self) -> &str;
    fn description(&self) -> &str;
    fn parameters(&self) -> &serde_json::Value;           // JSON Schema, byte-identical to the TypeBox output
    fn execution_mode(&self) -> Option<ToolExecutionMode>;  // Sequential | Parallel
    fn replay(&self) -> ReplayPolicy;                       // Never | Safe
    fn prepare_arguments(&self, args: Value) -> Value { args }
    async fn execute(&self, call_id: &str, args: Value, cancel: CancellationToken, on_update: UpdateSink) -> Result<AgentToolResult, ToolError>;
}

pub struct AgentLoopConfig {
    pub model: Arc<Model>, pub reasoning: Option<ThinkingLevel>, pub tool_execution: ToolExecutionMode,
    pub hooks: Arc<dyn LoopHooks>,   // convert_to_llm, transform_context, before/after_tool_call, finish_turn,
                                     // prepare_request, prepare_next_turn, steering/follow-up polls, api key
}
pub enum AgentEvent { AgentStart, AgentEnd { messages }, TurnStart, TurnEnd { message, tool_results },
    MessageStart(AgentMessage), MessageUpdate { message, event: AssistantMessageEvent }, MessageEnd(AgentMessage),
    ToolExecutionStart { id, name, args }, ToolExecutionUpdate { id, name, args, partial }, ToolExecutionEnd { id, name, result, is_error, duration_ms } }

pub async fn run_agent_loop(prompts: Vec<AgentMessage>, ctx: AgentContext, cfg: AgentLoopConfig,
    emit: &mut dyn EventSink, cancel: CancellationToken, stream: &dyn ModelStream) -> Vec<AgentMessage>;
pub async fn run_agent_loop_continue(...);
pub async fn run_tool_call(...) -> AgentToolCallOutcome;   // nested calls pass through the same hooks
```

`run_loop` is a literal port of `agent-loop.js:runLoop` (outer follow-up loop, inner tool/steering loop, `explicitContinuation`), `declare_tool_changes` (system message `toolsAdded/toolsRemoved` deltas), truncated-batch failure, sequential vs parallel execution with ordered results, `afterToolCall` patch merge rules. `Agent` (queues with `QueueMode::{All, OneAtATime}`, `steer`, `follow_up`, `abort`, `wait_for_idle`) ports `agent.js`.

### 3.4 Managed runtime (`aiden-agent-runtime`)

```rust
pub enum ManagedRun {                       // explicit form of pi-managed-run-state.ts
    Idle { stop_before_run: bool, shutdown: Shutdown },
    Running { queue: Queue /* Open|Closed */, stop: Stop /* None|Requested */, shutdown: Shutdown },
}
pub enum ManagedRunEvent { RunStarted, AgentStarted, QueueClosed, StopRequested, ShutdownRequested, ParentAborted, ShutdownRecorded, RunSettled, Reset }
pub fn step(state: &mut ManagedRun, ev: ManagedRunEvent);       // same transitions; `pi-managed-run-state.test.ts` ports 1:1
pub fn queue_block(state: &ManagedRun, disposed: bool) -> Option<QueueBlock>;
```

`RuntimeHarness` holds the `Agent`, extension snapshot (`RuntimeExtension` trait = the TS interface at `pi-agent-runtime-harness.ts:103-153`), contribution snapshot, deferred/late tools, `SessionBinding` (session port, compaction options, durable sections, effect store), and exposes `run_managed(input: RunInput, opts: RunOptions) -> TerminalOutcome`, `queue_steer`, `queue_follow_up` (cap 32, receipts `Accepted{Steer|FollowUp}` / `Rejected{NotActive|Cancelled|InvalidMessage|Capacity}`), `abort`, `abort_for_shutdown`, `cancel_and_settle`, `take_undelivered_queued_messages`.

```rust
pub enum TerminalOutcome {
    Completed { final_message: AssistantMessage, attempts: u32 },
    AppCancelled { final_message: Option<_>, abandoned: bool, attempts: u32 },
    ProviderFailed { reason: FailureReason, final_message: Option<_>, provider_failure: Option<ProviderFailureV1>, abandoned: bool, attempts: u32 },
    HostFailed { fault: HostFaultKind, final_message: Option<_>, abandoned: bool, attempts: u32 },
} // + emergency_projection
```

Retry: `RetryMachine { Idle, Waiting { attempt: Attempt, due }, Exhausted }` with `MODEL_CALL_RETRY_POLICY` (5 retries, 2 s base doubling, 60 s cap) and the timeout cap; `PI_RUNTIME_MAX_ATTEMPTS = 5 + 2`. Cut-off: `kept_cut_off_reply` + continuation message, cap 2. Stop continuation (`onStop`) is a hook for goals later.

### 3.5 Approvals (`aiden-approvals`)

- `gate::decide(ctx: &GateContext, action: &GateAction) -> GateDecision` returns `Allow | Ask{step} | Deny{reason} | HandOff | Judge | Lookup(what)`: the 9-step order in `gate.ts:6-37`, including the "lookup and ask again" protocol so reads stay in the caller. Pure; the decision-table test ports row for row.
- `ApprovalCoordinator` (async): `request(descriptor, effect, cancel, owner) -> ApprovalOutcome` with the four-phase prompt lifetime as an enum (`Admitted → Publishing → Published → Settled`), shared cards keyed by `(effect, tool, summary, details, preview, reading, scopes)`, per-stream denied set, closed streams (`Cancelled | Detached`), one-shot settlement via `tokio::sync::oneshot`, `decide(id, allowed, owner, payload) -> bool` (owner-checked), `decide_as_host`, publish/withdraw callbacks that become `GenerationEvent::Approval` / `ApprovalWithdrawn`. `canonical_json` and `tool_call_approval_effect` (SHA-256 of canonical JSON) are byte-compatible with the TS so remembered grants carry over.
- `ApprovalCardModel`: headline, meta, status label, scope labels and hints, `remember_scope_hint`; all copy in one module so UI and Remote share it.

### 3.6 Tools (`aiden-tools`)

- Schemas: each tool's JSON Schema is checked into `rust/crates/aiden-tools/schemas/*.json`, generated once from the TS (TypeBox → JSON) by a fixture script, and a test asserts the Rust tool returns exactly that value. Argument validation ports pi-ai `validateToolArguments` including its error text (the model reads it).
- Workspace guard: lexical + real-root verification per call (`verifyWorkspaceRoot`, pinned identity), protected credential paths (`model-file-policy.ts`), `SKIP_DIRS`, limits from `coding-tools.ts:43-68`.
- `run_command`: `tokio::process::Command` with `std::os::unix::process::CommandExt::process_group(0)` (safe std API), kill the group with `rustix::process::kill_process_group` (safe), 120 s timeout, 10 MiB output cap, 20,000-char model output cap, environment from `agentShellCommandEnvironment` equivalent. Leftover-process handoff to background jobs arrives with background jobs (later).
- `grep` / `glob`: walk with `ignore`'s walker configured to TS semantics (no gitignore unless TS honours it; `SKIP_DIRS`), `MAX_GREP_MATCHES 200`, 5 s, 10 MiB; patterns use `fancy-regex` with JS-compatible flags (see risks).
- `edit_file`: exact unique `old_string` replacement, line-change counts (`lineChangeCounts`, exact-diff limits :88-89), approval preview lines.
- `web_fetch`: `reqwest` + public-only resolver policy (`public-only-fetch.ts`), page-text extraction ported from `web-page-text.ts`.
- Descriptors: `safe_tool_descriptor(name, args) -> SafeToolDescriptor` and `summarize_tool_call` with identical strings.

### 3.7 Orchestration (`aiden-chat-orchestration`)

`GenerationService` (one per process; the server and desktop each own one):

```rust
pub enum AgentCommand {
    Start { stream_id, params: ChatStartParams, owner: OwnerId, turn_id, reply: oneshot::Sender<StartReceipt> },
    Cancel { stream_id, origin: CancelOrigin /* Lifecycle | UserStop */, owner },
    AdmitRunInput { stream_id, mode: RunInputMode, text, input_source, owner, reply },
    Approve { approval_id, decision, owner, payload, reply },
    AnswerQuestionnaire { .. },                       // later
    TransferOwner { chat_id, from, to },              // window handoff
}
pub enum GenerationEvent {   // one variant per IPC channel today, so Remote maps 1:1
    Delta { stream_id, delta: String, reset: bool }, ReasoningDelta { stream_id, delta },
    Tool { stream_id, phase: ToolPhase, tool_name }, Status { stream_id, phase: StatusPhase },
    Approval(ApprovalPrompt), ApprovalWithdrawn { approval_id, outcome }, Timeline(ChatTimelineNotification),
    Done { stream_id, content, cancelled: bool, cancellation_origin: Option<_>, .. }, Error { stream_id, message },
}
```

`llm-client.ts`'s run closure splits into phase modules with an explicit lifecycle machine:

```text
Generation: Admitted ─handoff→ Initializing{cancel_requested?} ─runtime built→ Running ─terminal→ Settling ─persisted→ Settled
             └ cancel before run → Settled(cancelled)      └ renderer detached → Running{detached} (approvals short-circuit "detached")
```

Phases: `admission.rs` (turn lease, deletion/copy/workspace gates), `init.rs` (model runtime resolution via `aiden-ai`, tool assembly, prompt assembly, extensions), `run.rs` (harness wiring: `beforeToolCall` = hooks → gate → coordinator; `afterToolCall` = tool output store, taint; event projection to `GenerationEvent` with the text/reasoning reconcile from `llm-client.ts:6990-7210`), `settle.rs` (persist visible turn, timeline terminal, owed turns, usage records), `run_input.rs`, `owed_turns.rs`, `timeline.rs` (projector), `coalesce.rs`, `prompt.rs` (byte-stable head, cache breakpoints), `context.rs`.

### 3.8 Rune mapping (`aiden-feature-approvals`)

Verified against the local Rune checkout (`~/.cargo/git/checkouts/rune-c9b805e9ed8a3730/0d2cad2`, see risks about the pin):

| Need | Rune API | Where verified |
| --- | --- | --- |
| Squircle radius 40 / 24 / 14 | `El::radius(r).continuous_corners()` | `crates/rune/src/el/visuals.rs:19,34` |
| Composer shadow | `El::shadow(y, blur, color)` (or `box_shadow`) | `el/visuals.rs:139` |
| Padding, gaps, max height, scroll | `padding`, `px/py/pt/pl/pr`, `gap`, `max_h`, `scroll` | `el/layout.rs`, `el/scroll.rs` |
| Focusable section, keys | `El::focusable(true)`, `El::key(..)`, `on_key_preview` for ⌘↩/⌘⌫ before the composer sees them | `el/focus.rs:132-191`, `el.rs:503` |
| Focus moves | `Tx::focus(key, ring)`, `Tx::return_focus` | `el/tx.rs:727-748` |
| Live status | `El::live_region(LiveRegion::Polite)`, `Tx::announce` | `el/a11y.rs:554`, `el/tx.rs:641` |
| Role and label | `El::role`, `El::label` | `el/a11y.rs:644-655` |
| Motion | `transition_motion`, `opacity_motion`, `CubicBezier` (`rune_motion`) | `el/motion.rs:256`, `lib.rs:343` |
| Timers (arrival tint 1,200 ms) | `Tx::wake_at` + `rune::machine::Attempt` fencing | `el/tx.rs:423-460`, `rune-core/src/machine.rs` |
| Headless render for goldens | `rune::tooling::headless_run` | `crates/rune/src/tooling.rs:1-15` |

UI machines:

```rust
pub enum Reply { Idle { attempt: Attempt }, Sending { attempt, decision: Decision, scope: Scope }, Answered(Decision, Scope), Failed { attempt, error: String } }
// after opencode-rune features/timeline-extras/src/permission/reply.rs: first press claims, buttons off ("Sending…"), failure gives buttons back with the error line
pub enum Arrival { None, Tinting { attempt: Attempt, due: f64 } }          // Go to approval
pub enum CommandFace { Words, Command { flipped_by_person: bool } }
```

Reuse from opencode-rune:

- Copy the root `Cargo.toml` pin block (`rune` and every patched crate on rev `15041b21d7f9728c9c9284be4871d6c0924f11b9`) verbatim.
- Patterns: explicit machines with `Attempt` fencing (`crates/opencode-runtime/src/machines/queue.rs`, `send_failed.rs`), the permission/question reply machines (`features/timeline-extras/src/permission/reply.rs`, `question/reply.rs`), the feature-crate shape (`Phase/Event/Effect + step`, object-safe `&mut dyn Host`, `StateSlots`), the tick phases Ingest → Derive → React → Persist, subagent activity capsule (`features/subagents/src/activity.rs`) and inbox queue strip (`features/inbox/src/queue`) as starting points for the later subagent and queue UIs.
- Not reusable: opencode-rune has no agent loop (it talks to the OpenCode server over HTTP/SSE via `opencode-kit`), and its no-tests policy does not apply here.

---

## 4. Test mapping

Rules:

- One Rust test file per TS test file, same stem in snake_case, under the crate that owns the code: `rust/crates/<crate>/tests/<stem>.rs`. Each TS `test("title")` becomes one `#[test]` / `#[tokio::test(start_paused = true)]` named by a slug of the title, with the TS title in a doc comment. A parity manifest `rust/parity/agent.toml` lists `ts_file → rust_file → expected test count`; a check script compares counts (and fails on a missing port unless the entry is marked `deferred = "<milestone>"`).
- Providers are always `FauxModel` scripts; time is tokio's paused clock; file and shell tests use temp dirs; no network.
- Byte goldens: system prompts, tool declarations (JSON Schema), `canonical_json`, approval effect hashes and journal entries are generated from the TS by `rust/parity/gen-fixtures.ts` (run with `tsx`, read-only over `main/` and `renderer/`) into `rust/parity/fixtures/agent/`, and the Rust must match byte for byte.
- UI: React component tests (`*.test.tsx`) port as (a) element-tree assertions on a headless Rune render (copy, roles, labels, enabled/disabled, focus order) and (b) golden PNGs compared with Playwright Chromium reference shots of the React component at the same size, light and dark, with a small per-pixel tolerance.

Counts (files in this area): main-process directories 127 (subagents 79, approval-gate 9, goal 9, rpiv-todo 8, hooks 7, chat-orchestration 6, rpiv-btw 4, approval-judge 3, approval-rules 1, pi-vcc 1), top-level `main/services` 109, `workspace-chat-hooks.test.ts`, `assistant/tool-loop-guard.test.ts`, `main/handlers/chat.parse.test.ts` 3, renderer 75. Total: 314.

| Group | TS files | Rust kind | Milestone |
| --- | --- | --- | --- |
| Agent loop and harness: `pi-agent-runtime-harness.test.ts` (107 tests), `pi-agent-runtime-harness-finish-turn`, `pi-managed-run-state`, `pi-runtime-events`, `pi-runtime-effect-store`, `pi-verification-store`, `side-by-side-tools`, `pi-session-port`, `pi-journal-fork`, `pi-legacy-session`, `pi-session-migration`, `pi-session-v4-upgrade`, `pi-codemode`, `pi-tool-discovery`, `pi-model-tools`, `pi-model-image-output`, `pi-local-classifier`, `pi-cache-*`, `pi-upgrade-evaluation` | 21 | integration (`FauxModel`) | core in v0.1; codemode, classifier, cache warming, image output later |
| Generation pipeline: `generation-*` (10), `chat-generation-start`, `chat-generation-owner`, `chat-turn-admission`, `chat-turn-admission-lifecycle`, `chat-run-input-admission`, `chat-owed-turns`, `chat-owed-turn-prompts`, `chat-append-commit`, `chat-first-message-commit`, `chat-activity-core`, `startup-chat-reconciliation`, `recent-chat-cache`, `run-event-projection`, `provider-failure`, `usage-limit-*` (2), `main/handlers/chat.parse` | 28 | unit + integration | mostly v0.1 |
| Prompt and context: `chat-prompt-assembly`, `chat-prompt-sections`, `prompt-prefix-stability`, `prompt-section-secret`, `prompt-cache-breakpoints`, `prompt-cache-lifetimes`, `agents-instructions`, `close-guard-prompt`, `compaction-cached-prefix`, `context-pressure-tools`, `chat-thinking-level-reconcile`, `pi-thinking-disclosure.integration`, `pi-compaction-core`, `pi-vcc/vcc` | 14 | unit + byte goldens | v0.1 except VCC, cache lifetimes, agents instructions |
| Approvals: `tool-approval`, `tool-approval-rules`, `approval-gate/*` (9), `approval-judge/*` (3), `approval-rules/rules` | 15 | unit (decision table row for row) | gate, coordinator, modes v0.1; judge (Auto) and rules page M2 |
| Tools: `coding-tools` (3,823 lines), `bounded-shell-command`, `on-demand-tools`, `tool-output-store`, `web-fetch`, `web-fetch-transport`, `public-only-fetch`, `web-extract-core`, `web-search*` (15), `vision-analysis-tool`, `display-image-*` (2), `schedule-tool`, `aiden-ui-tool`, `task-quality-adapter`, `assistant/tool-loop-guard`, `advisor-*` (4), `ask-user-question-*` (2) | 37 | unit + integration over temp dirs | coding tools, shell, fetch v0.1; the rest later |
| Skills, hooks, slash: `skill-*` (5), `skills-discovery`, `skill-invocation-flow.integration`, `hooks/*` (7), `hooks-tool`, `hook-blocked-prompt`, `agent-surface-hooks`, `workspace-chat-hooks`, `chat-triage`, `chat-title-*` (2) | 21 | unit + integration (hooks run real `sh` in temp dirs) | M2/M3 |
| Subagents, child chats, goals, todo, btw | 79 + 6 + 9 + 8 + 4 = 106 | unit + integration | M3/M4 |
| Renderer shared/lib logic: `approval-card-model`, `tool-approval-preview`, `approval-shortcuts`, `generation-stream`, `turn-thinking-level`, `agent-steps`, `slash-commands`, `slash-command-core`, `slash-command-actions`, `slash-command-performance`, `compaction`, `compaction-command-admission`, `context-pressure`, `context-pressure-feed`, `provider-thinking`, `anthropic-thinking`, `codex-thinking`, `google-thinking`, `agent-slider`, `agent-slider-*` (2), `goal`, `goal-notification`, `todo`, `btw`, `ask-user-question`, `hooks-settings`, `remote-approval`, `reasoning-disclosure`, subagent shared/lib (12), `skill-catalog-workspace` | 46 | unit | approval, slash, thinking, compaction, generation-stream v0.1 |
| Renderer components: `chat-approval-card`, `agent-approval-card`, `classifier-approval`, `computer-use-access-approval`, `form-fill-approval`, `subagent-shell-approval`, `activity-feed`, `reasoning-block`, `reasoning-visibility-control`, `thinking-control`, `goal-bar`, `todo-panel`, `btw-card`, `ask-user-question-*` (4), `composer-slash-palette`, subagent components (7), settings (approval mode, approval rules, compaction budget, hooks, skills, agent slider, subagent ×4) | 29 | element tree + golden PNG | `chat-approval-card`, `thinking-control` v0.1; activity feed and reasoning block via transcript spec |

Group counts are approximate (a few files sit in two groups); the 314 total is exact. The full file list is reproducible: `find main/services/{chat-orchestration,approval-gate,approval-judge,approval-rules,subagents,goal,hooks,rpiv-todo,rpiv-btw,pi-vcc} -name '*.test.ts'`, the top-level filter in the appendix, and the renderer filter (`approv|tool-|slash|goal|subagent|reasoning|thinking|busy|queued|run-input|agent-step|agent-slider|compaction|skill|hook|ask-user|todo|btw|context-pressure|steer|classifier|activity-feed|generation`, excluding image-generation, Bot and Live voice files, which belong to other specs).

---

## 5. v0.1 cut

Goal: launch → sidebar → open chat → send a prompt to a real provider → streamed reply with tool calls and approvals → settings basics, with this area's surfaces identical to the Electron app.

In v0.1:

1. `aiden-agent-core`: full loop port (steering, follow-ups, sequential/parallel batches, truncated batch, before/after hooks, `declare_tool_changes`, nested `run_tool_call`).
2. `aiden-agent-runtime`: managed run gate, journaling of input and assistant tool plans before effects, retries with the exact waits, cut-off continuation (2), Stop and quit semantics, queue cap 32, terminal outcomes, runtime events; extension trait with only built-in extensions registered.
3. `aiden-compaction`: LLM engine for threshold, overflow-retry and manual (`/compact`) with the frozen prompts and default budgets; per-model overrides read from settings.
4. `aiden-approvals`: gate steps for Ask and Never ask modes, Mac grant classes, Always-allow scopes (once/chat/workspace), coordinator with sharing and denied memory, approval-mode policy and copy. Auto mode falls back to Ask (the TS rule "Auto without a usable judge is Ask" already exists) until the judge lands.
5. `aiden-tools`: `read_file`, `write_file`, `edit_file`, `list_dir`, `glob`, `grep`, `run_command`, `web_fetch`; descriptors and summaries; side-by-side policy. No `load_tools` (no on-demand tools exist yet, so the declared list matches what TS would declare with those tools absent).
6. `aiden-chat-orchestration`: start/cancel/approve/admit-run-input, owner documents per window, turn admission and gates, timeline v3 projection, text/reasoning projection and reconcile, thinking-level reconcile, prompt assembly with byte goldens, context projection, settlement, steer/queue admission and owed turns, `GenerationEvent` stream consumed by desktop and `aiden serve`.
7. `aiden-slash`: catalog and filtering; commands whose targets exist in v0.1 (new, model, settings, hotkeys, name, copy, delete, compact) act; the rest show their existing "unavailable" reasons.
8. `aiden-feature-approvals`: plain command card (words/command flip, tags, copy), file write/edit diff card, summary fallback, remember menu, ⌘↩/⌘⌫, answered line, Go to approval tint, short-window rule, live status.

v0.1 tests to port (51 files):

```text
main/services/pi-agent-runtime-harness.test.ts            (v0.1 subset; codemode/MCP cases deferred in the manifest)
main/services/pi-agent-runtime-harness-finish-turn.test.ts
main/services/pi-managed-run-state.test.ts
main/services/pi-runtime-events.test.ts
main/services/pi-runtime-effect-store.test.ts
main/services/pi-session-port.test.ts
main/services/side-by-side-tools.test.ts
main/services/provider-failure.test.ts
main/services/generation-timeline.test.ts
main/services/generation-delta-coalescer.test.ts
main/services/generation-settlement.test.ts
main/services/generation-messages.test.ts
main/services/generation-context.test.ts
main/services/generation-runtime.test.ts
main/services/generation-initialization-terminal.test.ts
main/services/generation-emergency-outcome.test.ts
main/services/chat-generation-start.test.ts
main/services/chat-generation-owner.test.ts
main/services/chat-turn-admission.test.ts
main/services/chat-turn-admission-lifecycle.test.ts
main/services/chat-run-input-admission.test.ts
main/services/chat-owed-turns.test.ts
main/services/chat-prompt-assembly.test.ts
main/services/chat-prompt-sections.test.ts
main/services/prompt-prefix-stability.test.ts
main/services/prompt-cache-breakpoints.test.ts
main/services/chat-thinking-level-reconcile.test.ts
main/services/pi-thinking-disclosure.integration.test.ts
main/services/pi-compaction-core.test.ts                  (LLM engine cases; VCC cases deferred)
main/services/tool-approval.test.ts
main/services/tool-approval-rules.test.ts
main/services/approval-gate/gate.test.ts
main/services/approval-gate/gate-modes.test.ts
main/services/approval-gate/decision-table.test.ts
main/services/approval-gate/approval-mode.test.ts
main/services/approval-gate/tool-classes.test.ts
main/services/approval-gate/run-approval.test.ts
main/services/approval-gate/workspace-tool-approval.test.ts
main/services/coding-tools.test.ts
main/services/bounded-shell-command.test.ts
main/services/web-fetch.test.ts
main/services/public-only-fetch.test.ts
main/handlers/chat.parse.test.ts
renderer/shared/approval-card-model.test.ts
renderer/shared/tool-approval-preview.test.ts
renderer/shared/compaction.test.ts
renderer/shared/slash-commands.test.ts
renderer/lib/slash-command-core.test.ts
renderer/lib/approval-shortcuts.test.ts
renderer/lib/generation-stream.test.ts
renderer/components/chat-approval-card.test.tsx
```

Later milestones (explicit):

- M2 "everyday tools": Auto mode with the judge (`approval-judge/*`), approval rules page backend, run taint and new-destination checks, `web_search` with its adapters and key pool, `ask_user_question`, `todo`, `btw`, `advisor`, `display_image`, context-pressure tools, on-demand tool loading (`load_tools`), tool output store, skills (registry, discovery incl. Claude plugin roots, `skill` tool, slash skill invocation), agents instructions (`AGENTS.md`), prompt cache lifetimes and warming, chat titles and triage.
- M3 "automation": hooks (all 12 events, trust store, script coverage, async queue 4/32, `hooks` tool and proposals), goals and `/until` checks, check-backs, owed-turn prompts for unattended runs, background jobs and run_command leftover handoff, follow pull request, schedule tool, VCC compaction engine.
- M4 "delegation": subagents (roles, capability profiles, approvals v2, background coordinator, worktrees, MCP mutation, watchdog, workflows), child chats, codemode and nested MCP calls, MCP tools in the loop (with `mcp.md` if it exists), Computer Use, form fill, browser tools, device tools, generative UI and artifacts tools, image generation and classify.
- Later still: Bots' runtime surface (`bot-*`), ACP harnesses (Antigravity), Aiden Live chat tools, Telegram.

---

## 6. Risks and open questions

Risks:

1. Rune pin not available locally: the root `Cargo.toml` pin `15041b21d7f9728c9c9284be4871d6c0924f11b9` is not in `~/.cargo/git/db/rune-c9b805e9ed8a3730`; the local checkout is `0d2cad27f83747120156c8406f6ecfd2a018bd39`. Every Rune API cited above was read at `0d2cad2` and must be re-verified after `cargo fetch` with the pin.
2. Perspective flip: Rune has 2D `rotate`/`scale` (`el/visuals.rs:531-556`) but no `perspective() rotateX()`. The command flip needs a Rune addition or an accepted deviation; decide before building the card. Container queries (`@md` shortcut hints) need width measurement (`layout_watch`) instead of CSS.
3. Monolith: `llm-client.ts` is 8,559 lines with a 3,600-line closure; the phase split risks behaviour drift. Port by the tests above first, then split; keep a trace comparison (sequence of `GenerationEvent`s for the same `FauxModel` script) between TS and Rust as a golden.
4. Frozen Pi 0.87.1 boundary: journal bytes and compaction semantics come from `@aiden/pi-legacy-harness` while live agents use pi 1.6. The Rust port must read and write the 0.87.1 journal format exactly (with `storage.md`) or existing chats break.
5. Installed node_modules mismatch: `package.json` pins pi 1.6.0 but the worktree has 1.5.2 installed. Fixture generation must run after `npm ci` at the pinned versions.
6. Regex semantics: JS `RegExp` (used by `grep`, hook matchers, timeout detection `model-call-retry.ts:21`) differs from Rust `regex`; use `fancy-regex` and port the TS tests that hit edge cases; document unsupported syntax in the tool error.
7. JSON Schema and validator text: tool argument errors are model-visible; pi-ai's validator messages must be reproduced, not replaced by `jsonschema` crate messages.
8. Token estimation and context math must match exactly or compaction and trimming trigger at different points (tests pin numbers).
9. Hidden coupling: the loop touches analytics, usage store, spending limits, keep-awake, design mode, Computer Use gates and Remote host runs inside the same closure. v0.1 stubs these behind traits; each stub is a parity gap tracked in the manifest.
10. Server unification changes `aiden serve` behaviour where its `pi-coding-agent` runtime differs from desktop today. `remote.md` must list the server-visible differences and the CLI parity tests (`packages/cli/src/parity-test-api.ts`) decide.
11. Test volume: 314 files, the harness suite alone 4,793 lines. Port order follows the v0.1 list; deferred files stay in the manifest so the count is honest.

Open questions:

1. Does `providers.md` define the message types and `ModelStream` in one crate (`aiden-ai`)? This spec assumes so.
2. Where does the owner "renderer document" map in Rune: one owner per window, or per chat view inside a window (split views)?
3. Should Auto mode ship in v0.1? It is the default for fresh installs (`approval-mode.ts:69-80`); without the judge v0.1 behaves as Ask. Shipping the judge needs `model-complete.ts` and its spend accounting.
4. Fixture generation from TS: is a read-only `tsx` script under `rust/parity/` acceptable, given the rule against editing the TS app?
5. Approval card in Remote: Remote copies only `reading` and never `preview` (`tool-approval.ts:20-30`); confirm `remote.md` keeps that split.
6. Rune headless golden tolerance: what per-pixel threshold do the design and transcript specs use, so all goldens share one comparator?

---

## Appendix: reproducing the test inventory

Top-level `main/services` filter (109 files after removing `pi-credential-store*`, `pi-remote-catalog` and `pi-provider-contract`, which belong to `providers.md`):

```sh
ls main/services/*.test.ts | grep -E "/(llm-|generation-|pi-|chat-(cancel|generation|run-input|turn|prompt|system|owed|thinking|activity|append|first-message|summary|title|triage|model)|tool-|tools|coding-tool|bounded-shell|on-demand|agent-|agents-|skill|skills|hook|web-fetch|web-search|web-extract|public-only|compaction|context-pressure|cut-off|side-by-side|model-call|prompt-|ask-user|task-quality|advisor|usage-limit|run-event|run-transcript|subagent|steer|queue|close-guard|aiden-app-tools|aiden-ui-tool|display-image|schedule-tool|share-image|vision-analysis|markup-edits|recent-chat|visible-chat|startup-chat|provider-failure)" \
  | grep -vE "pi-credential-store|pi-remote-catalog|pi-provider-contract"
```

Plus `main/services/workspace-chat-hooks.test.ts`, `main/services/assistant/tool-loop-guard.test.ts` and `main/handlers/chat.parse.test.ts`.
