# Aiden Harness Optimization & Benchmarking Plan

> **Evidence baseline:** Harness Bench run `2026-12-12T18-17-56-q6wj` (12 tasks × 3 trials = 36 trials/harness, `opencode-go/deepseek-v4.1-flash`, `thinking=high`, 36/36 pass across all 4 harnesses), wire-level HTTP payload captures, cold-start CPU/I/O profiling, and direct source diffs across Aiden `0.73.0` (Pi `1.8.0`), Pi `1.8.0`, Pi `1.10.0` (`49f07ad83`), and OpenCode `2.5.1` (`f3c7736940`).

---

## Executive Summary & Root-Cause Scoreboard

Aiden currently uses **2.43× more total tokens** (`49.2k` vs `20.3k`), **1.77× longer median wall time** (`30.4s` vs `17.2s`), **1.35× more turns** (`7.50` vs `5.56`), **1.64× more tool calls** (`8.86` vs `5.42`), **3.25× more tool errors** (`0.36` vs `0.11`), and **1.63× higher cost** (`$0.1189` vs `$0.0728`) than Pi `1.10.0` on identical tasks and models. Per task (median of 3 trials), Aiden used more tokens on **12/12** tasks and cost more on 11/12 and took longer on 11/12; it matched or beat Pi on turns in 2 tasks and on tool calls in 3 (re-checked 2026-12-14 from `run.json`).

### Critical Finding 1: 85%+ of the Gap Is Aiden's Wrapper, Not Pi Version Lag

Splitting `(Aiden − Pi 1.10.0)` into **Aiden Wrapper (`Aiden − Pi 1.8.0`)** vs **Pi Upgrade (`Pi 1.8.0 − Pi 1.10.0`)** reveals where the gap actually lives:

| Metric (36 trials/harness)   | Aiden `0.73.0` (Pi `1.8.0`) |              Pi `1.8.0` |             Pi `1.10.0` |         OpenCode `2.5.1` | Aiden Wrapper (`A − P8`) | Pi Delta (`P8 − P10`) |
| ---------------------------- | --------------------------: | ----------------------: | ----------------------: | -----------------------: | -----------------------: | --------------------: |
| **Pass rate**                |                36/36 (100%) |            36/36 (100%) |            36/36 (100%) |             36/36 (100%) |                        — |                     — |
| **Total cost (36 trials)**   |                  `$0.11890` |              `$0.08992` |          **`$0.07281`** |               `$0.14735` |  **`+$0.02898` (62.9%)** |   `+$0.01711` (37.1%) |
| **Median wall (mean)**       |         `30.44s` (`40.84s`) | **`16.49s`** (`29.98s`) | `17.24s` (**`26.49s`**) |      `27.93s` (`46.70s`) |   **`+13.95s` (105.7%)** |      `-0.75s` (-5.7%) |
| **Avg turns (sum)**          |                `7.50` (270) |        **`5.56`** (200) |        **`5.56`** (200) |             `6.33` (228) |     **`+1.94` (100.0%)** |         `0.00` (0.0%) |
| **Avg tool calls (inner)**   |             `8.86` (`8.86`) |         `6.11` (`6.11`) |     `5.42` (**`5.42`**) |    **`5.33`** (`9.00`\*) |      **`+2.75` (79.8%)** |       `+0.69` (20.2%) |
| **Avg tool errors (sum)**    |                `0.361` (13) |             `0.139` (5) |         **`0.111`** (4) | `0.000`\* (`0.361` true) |     **`+0.222` (88.9%)** |      `+0.028` (11.1%) |
| **Turn-1 prompt tok (med)**  |           `3,493` (`3,468`) |       `1,740` (`1,714`) |   **`1,718`** (`1,693`) |                  `6,353` |     **`+1,753` (98.8%)** |          `+22` (1.2%) |
| **Uncached input tok/trial** |                     `7,867` |                 `5,368` |             **`4,463`** |                 `10,493` |     **`+2,499` (73.4%)** |        `+905` (26.6%) |
| **CacheRead tok/trial**      |                    `38,020` |                `16,601` |            **`13,653`** |                 `48,309` |    **`+21,419` (87.9%)** |      `+2,948` (12.1%) |
| **Output tok/trial (reas.)** |           `3,348` (`1,389`) |       `2,738` (`1,444`) |   **`2,187`** (`1,078`) |        `3,957` (`1,878`) |       **`+610` (52.5%)** |        `+551` (47.5%) |
| **Total tok/trial (median)** |                    `49,234` |     `24,707` (`17,638`) | **`20,303`** (`17,962`) |                 `62,760` |    **`+24,527` (84.8%)** |      `+4,404` (15.2%) |

### Critical Finding 2: Two Benchmark Illusions We Debunked Directly from Code & Logs

1. **Pi `1.8.0` → `1.10.0` did NOT deliver an 18% architectural token drop.**
   - Direct `git diff 867444aa6..49f07ad83` of `packages/coding-agent/src/core/{tools,system-prompt.ts}` shows **only 3 files / 28 insertions**: adding `<model>` identity (`#12969`, primarily for Qwen4-class models), Windows case-insensitive `file-mutation-queue.ts` keys, and removing `stripAtPrefix` in `path-utils.ts`. Zero changes to `read`, `edit`, `write`, `bash`, `truncate`, `openai-completions`, or `agent-loop`.
   - Medians are virtually identical (`17,638` tok for Pi `1.8.0` vs `17,962` for Pi `1.10.0`; `5.0` vs `5.0` turns; `16.5s` vs `17.2s` wall), task win/loss is **6/12 vs 6/12**, and a paired task-level t-test gives **`t = -0.841`** (not significant). Three stochastic retry tails in `pi-1.8` (`py-lru-ttl-cache__3`: `139.5k` tok) moved the raw mean. Upgrading Pi is still valuable (clean hygiene, `<model>`, `pi-codemode` `api()`), **but upgrading Pi alone will not fix Aiden's 2.4× gap.**
2. **OpenCode's `0.0 tool errors` and `5.33 tool calls` are code-mode accounting artifacts.**
   - OpenCode runs `full_codemode` where 192/192 outer calls are `execute({ code })` executing **`9.00` inner tool calls/trial** (`324` static / `347` logged inner calls—_more_ than Aiden's `319`).
   - OpenCode returns JS sandbox crashes with `state.status === "completed"` and `metadata.metadata.error === true`. Because `bench/harness/lib/harnesses.mjs:138` checks `state.status !== "error"`, it masked **9 `execute` crashes** (7× `TypeError: The called value is not a function` from Python reST backticks inside JS template literals + 2× Psychoscript `path` host-global collisions) + **1 swallowed inner `read` error** + **11+ non-zero shell exits**. OpenCode's real failure rate (`~0.36/trial`) matches Aiden's, while its mandatory JS sandbox adds **`6.4s` med / `12.5s` avg** sandbox overhead + **`5.54s` med** Bun boot + **`6,353` Turn-1 prompt tokens**.
3. **Aiden's own benchmark numbers are slightly _understated_ due to a driver truncation bug.**
   - `bench/harness/adapters/aiden-driver.mjs:80-85` writes the Pi journal with `process.stdout.write()` and exits immediately via `process.exit(0)` without draining stdout. On `aiden__py-todo-cli__1`, line 84 was truncated mid-JSON (`7,830B`), dropping **5 tail tool calls** (`3× edit_file`, `2× run_command`) and **`26.47s`** of tail turns from token/cost totals.

### Root-Cause Attribution Scoreboard (Aiden `0.73.0` vs Pi `1.10.0`)

Every single gap has been traced to exact code paths in `packages/cli/src/` and shared `main/services/`:

| Root Cause                                                                                                                                                                                                                                                                                                                 | Exact Location                                                                                                                                                                                                                                    | Tokens / Trial                                                                                | Cost (36t)                        | Wall Time                                                    | Turns / Errors                                                                                                   | Surface Impact                                                                                      |
| -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------- | --------------------------------- | ------------------------------------------------------------ | ---------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------- |
| **1. Static Turn-1 prefix bloat (+1,775 tok = 2.03× Pi)** — 8 unused eager tools (`todo`, `advisor`, `render_artifact`, `render_ui`, `recall_memory`, `remember_fact`, `forget_fact`, `web_search`) + `todo` 1,100c + `advisor` 1,461c + dead Pi `<docs>` 1,161c + 3 redundant search schemas (`list_dir`, `glob`, `grep`) | `packages/cli/src/daemon-chats.ts:792-804,1072`; `main/services/rpiv-todo/extension.ts:60-102`; `packages/cli/src/extensions/advisor.ts:144-202`; `main/services/advisor-runtime.ts:565-583`; `main/services/pi-agent-runtime-harness.ts:709-715` | **`~+13.5k` tok/trial** (`+1,775` × `7.5` turns; `~+2,035` uncached T1 + `~+11.5k` cacheRead) | **`~+$0.014` (~30%)**             | `+0.4s` med T1 prefill                                       | Cross-trial T1 cache hit **3/36** vs Pi **33/36**                                                                | CLI (full); Desktop (partial: `todo`, `advisor` prompt, `memory`, `web_search`, on-demand guidance) |
| **2. Single-hunk `edit_file` + no per-file serialization + no fuzzy/CRLF match**                                                                                                                                                                                                                                           | `main/services/coding-tools.ts:1348,1363-1464`                                                                                                                                                                                                    | **`~+5.5k` tok/trial**                                                                        | `~+$0.008`                        | `+3.5–4.0s`                                                  | **`+0.83` turns/trial** (11 sequential same-file edit chains vs 0 in Pi/OC) + **1 conflict error** (`+8.5k` tok) | **Shared (Desktop + CLI)**                                                                          |
| **3. Broken `<tools>(none)` + missing coding `<rules>` + fragmented `list_dir`/`glob`/`grep` exploration**                                                                                                                                                                                                                 | `packages/cli/src/daemon-chats.ts:866,1072-1086`; `main/services/coding-tools.ts:1579-2364`                                                                                                                                                       | **`~+4.5k` tok/trial**                                                                        | `~+$0.007`                        | `+3.0–3.5s`                                                  | **`+0.57–0.78` turns/trial** (10 pure list/search turns vs 0 in Pi) + **1 `grep` `(?i)` error** (`+3.9k` tok)    | CLI (broken `<tools>`); **Shared** (`list_dir`/`grep`)                                              |
| **4. Post-edit `/tmp` script import-path traps & cleanup turns**                                                                                                                                                                                                                                                           | Driven by missing concise shell rules & `/tmp` file habits (14 `/tmp` runs vs 0 in Pi `1.10.0`)                                                                                                                                                   | **`~+3.2k` tok/trial**                                                                        | `~+$0.005`                        | `+2.0–2.5s`                                                  | **`+0.41` turns/trial** + **6 import-path errors** (`+43.7k` tok / 36t)                                          | **Shared (Desktop + CLI)**                                                                          |
| **5. Hard parallel-read cap of 4 rejecting (not queueing) + double-wrapping in CLI**                                                                                                                                                                                                                                       | `main/services/foreground-read-scope.ts:18,27-29`; `packages/cli/src/workspace-coding-tools.ts:11,46`                                                                                                                                             | **`+235` tok/trial** (`+8.5k` across 2 hits)                                                  | `+$0.0003`                        | `+0.3s` avg                                                  | **2 pure harness errors** (`js-rename-api__1/2`)                                                                 | **Shared (Desktop + CLI)**                                                                          |
| **6. Output verbosity (2.3× final replies, 32% pre-tool chatter, `run_command.description`)**                                                                                                                                                                                                                              | Missing concise `<rules>` + verbose `todo`/`advisor` prose + `main/services/coding-tools.ts:2437-2458`                                                                                                                                            | **`+1,161` output tok/trial** (incl. extra turns)                                             | **`~+$0.025` (54% of cost gap!)** | **`+2.0s` med** on final turn alone                          | Adds streaming wall time on every turn                                                                           | **Shared** (`description`, `todo`/`advisor`); CLI (`<rules>`)                                       |
| **7. Cold-start 43× `acquireLease` + 86× `fsyncSync` thundering herd + 16.6 MB `parity-test-api.js`**                                                                                                                                                                                                                      | `packages/cli/src/provider-credentials.ts:60-76`; `packages/cli/src/state.ts:102-124`; `bench/harness/adapters/aiden-driver.mjs:27`                                                                                                               | `0`                                                                                           | `$0`                              | **`+0.64s` med** (`~500ms` lock herd + `314ms` bundle parse) | Startup overhead on every fresh `agentDir`                                                                       | CLI (`provider-credentials.ts`, `aiden-driver.mjs`)                                                 |
| **8. Latent Anthropic cache-breakpoint ordering bug**                                                                                                                                                                                                                                                                      | `packages/cli/src/daemon-chats.ts:795-800`; `packages/cli/src/extensions/memory.ts:118-128`                                                                                                                                                       | `0` on empty memory; **`+2.6k` uncached/turn on Anthropic** when workspace memory has facts   | High on Anthropic                 | —                                                            | Pushes `todo` + `advisor` into uncached volatile tail                                                            | CLI daemon                                                                                          |

### Desktop vs CLI Architecture Note

Harness Bench currently drives `packages/cli/dist/parity-test-api.js` (the exact turn engine behind `aiden serve`).

- **Directly shared between Desktop (`main/services/llm-client.ts`) and CLI (`packages/cli/src/daemon-chats.ts`)**: all 7 tools in `main/services/coding-tools.ts`, `foreground-read-scope.ts`, `coding-tool-matcher.ts`, `bounded-shell-command.ts`, `rpiv-todo/extension.ts`, `advisor-runtime.ts`, `memory-context.ts`, `web-search.ts`, `prompt-cache-breakpoints.ts`. Fixing these improves **both** Desktop and CLI immediately.
- **Divergent**: Desktop already uses `main/services/chat-system-prompt.ts` + `main/services/on-demand-tools.ts` (35 deferred tools behind `load_tools`) and MCP `codemode`, whereas CLI `daemon-chats.ts` bypasses both. Even on Desktop, however, `todo`, `memory` (3 tools), `web_search`, `advisor`'s 1,461+ char `executorPrompt` (`pi-agent-runtime-harness.ts:709-715`), and on-demand tool guidance blocks in `chat-system-prompt.ts:44-100` (`aidenAppGuidance`, `BROWSER_AGENT_GUIDANCE`, `DEVICE_AGENT_GUIDANCE`, `COMPUTER_USE_AGENT_GUIDANCE`, `FOLLOW_PULL_REQUEST_GUIDANCE`, `SUBAGENT_PARENT_SECURITY_GUIDANCE`) are still injected eagerly. Part 2 fixes both surfaces and converges them.

---

## Part 1: Workbench & Measurement Fixes

Before optimizing Aiden's harness, fix the measurement bugs and blind spots in `bench/harness/` so every A/B iteration is fair, reproducible, and statistically trustworthy.

### 1.1 Fix Fairness, Accounting & Fidelity Bugs (Stage 0 — Prerequisite)

| #      | Bug / Artifact                                                                                                                      | Target File(s)                                                                                                            | Concrete Fix                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    | Verification                                                                                                                                                      |
| ------ | ----------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **W1** | **Aiden driver truncates tail journal on large trials** (`aiden__py-todo-cli__1` line 84 cut mid-JSON, losing 5 tool calls & 26.5s) | `bench/harness/adapters/aiden-driver.mjs:26,80-85`                                                                        | Replace fire-and-forget `process.stdout.write` + `process.exit(0)` with awaited drain (`await new Promise(r => process.stdout.write(chunk, r))` or `writeSync(1, ...)` for journal replay, plus `await new Promise(r => process.stdout.end(r))` before exit; let event loop exit naturally or exit after stdout `finish`).                                                                                                                                                                                                                                                                                                                      | Re-run `py-todo-cli` and verify `raw.jsonl` parses 100% valid JSON lines and `liveCalls === journalCalls`.                                                        |
| **W2** | **OpenCode `0.0 tool errors` masks `execute` script crashes & inner tool failures**                                                 | `bench/harness/lib/harnesses.mjs:122-140`                                                                                 | Inspect `state.metadata?.metadata?.error === true`, non-empty `state.metadata?.error`, and inner tool error metadata (when present) in `parseOpencodeLine`; emit `ok: false` on `execute` script crashes AND track a separate `nonZeroShellExits` metric across _all_ harnesses so expected non-zero `bash`/`run_command`/`tools.shell` exits (e.g., reproducing a failing test) are reported separately from **harness/tool errors** (`toolErrors` vs `shellNonZero`).                                                                                                                                                                         | Run `node bench/harness/server.mjs rescore 2026-12-12T18-17-56-q6wj` on a copy and verify OpenCode shows the 9 `execute` crashes + inner errors instead of `0.0`. |
| **W3** | **`rescoreRun()` clobbers Pi event timestamps**                                                                                     | `bench/harness/lib/runner.mjs:487`                                                                                        | Preserve per-event timestamps from `json.ts ?? json.timestamp ?? json.message?.timestamp ?? prevTimestamp`, falling back to `old` event timestamps when `raw.jsonl` lines lack timestamps (never overwrite every event with `trial.startedAt`).                                                                                                                                                                                                                                                                                                                                                                                                 | Rescore a Pi run and assert Turn 1..N timestamps remain monotonically increasing and match original wall time.                                                    |
| **W4** | **Aiden live events drop `args`/`id` and bunch journal turns at trial end**                                                         | `bench/harness/adapters/aiden-driver.mjs:43-48`, `bench/harness/lib/harnesses.mjs:170-199`, `bench/harness/ui/app.js:900` | Include `toolCallId`, truncated `args`, and per-turn live `turn_end` usage/timestamps from Aiden's stream/journal events (with `message.timestamp` on journal replay). Fix `app.js:900` `eventKey` to include event index/sequence (`ev.seq`) so sub-millisecond events never collide and vanish from the timeline.                                                                                                                                                                                                                                                                                                                             | Open an Aiden trial drawer in the workbench UI and verify tool arguments and per-turn timestamps interleave chronologically.                                      |
| **W5** | **Single-model price table makes OpenCode `$0.00` on every other model**                                                            | `bench/harness/lib/pricing.mjs:4-17`                                                                                      | Populate `TABLE` for all models in `server.mjs:19-26` (`deepseek-v4-pro`, `glm-5.4`, `kimi-k3`, `qwen3.8-max`, `minimax-m4`) plus standard reference models (`claude-sonnet-4-6`, `claude-opus-4-6`, `gpt-5.4`, `gemini-2.5-pro`/`3-flash`), and emit a loud warning/badge when `costSource !== "price-table"` so mixed pricing never silently compares `$0` against billed costs.                                                                                                                                                                                                                                                              | Check `priceFor()` returns defined rates for every model in `MODELS` and UI surfaces `costSource`.                                                                |
| **W6** | **Scoreboard & charts hide key efficiency signals and rely on outlier-sensitive means**                                             | `bench/harness/lib/runner.mjs:66-154`, `bench/harness/ui/app.js:3-14,348-492`                                             | 1. Add `cacheWrite`, `reasoning`, `turn1PromptTokens`, `cacheHitRate` (Turn 2..N), `harnessErrors` vs `shellNonZero`, and `innerToolCallsAvg` to `summarize()` and scoreboard/drawer.<br>2. Add `TOOL_CATEGORIES` entries for `execute`, `list`, `todo`, `load_tools`, `codemode`.<br>3. Replace pooled-across-tasks `wallMedianMs` / raw mean alone with **per-task median aggregated across tasks** (macro-median), **10%-trimmed mean**, **IQR**, and **paired task-level delta + Wilcoxon signed-rank / paired-t p-value** vs a pinned baseline (so 1 outlier trial like `py-lru-ttl-cache__3` can never masquerade as an 18% improvement). | Verify Pi `1.8.0` vs Pi `1.10.0` shows `Δ median ≈ +1.8%`, `p > 0.4` (not significant), while Aiden vs Pi `1.10.0` shows `p < 0.001` across all 12 tasks.         |

### 1.2 Upgrade Workbench into an Automated A/B Optimization Loop

Add four lightweight capabilities to `bench/harness/` (keeping the zero-dependency ES module architecture):

1. **Ablation Harness Variants (`--aiden-flags` / `AIDEN_BENCH_FLAGS`)**:
   - Allow `aiden` (and named variants like `aiden:p0`, `aiden:p1`, `aiden:no-todo`) in `lib/harnesses.mjs` to pass JSON/CSV feature flags via env to `aiden-driver.mjs` (or compare two git worktrees / CLI dist paths via `--aiden-dist <path>`), so a single benchmark run compares `aiden-baseline` vs `aiden-candidate` vs `pi` head-to-head on the exact same model and concurrency window.
2. **Interleaved Randomized Trial Scheduling (`lib/runner.mjs:271-280`)**:
   - Shuffle harness order within each `(task, trial)` block instead of fixed `[aiden, pi-1.8, pi, opencode]` ordering, eliminating systematic API rate-limit or warm-cache ordering bias across harnesses.
3. **Per-Phase Timing & Prompt/Schema Token Inspector**:
   - Record per-trial `phases`: `bootstrapMs` (`spawn → aiden_start`), `preLlmMs` (`aiden_start → first model request`), `firstTurnMs`, `modelMs` (sum of LLM turn latencies), `toolMs` (sum of tool execution durations), `finalTurnMs`, `teardownMs` (`turn_end → exit`).
   - Add a `--inspect-prompt` mode (or automatic Turn-1 capture in `aiden-driver.mjs`) that saves `prompt-breakdown.json` per harness: system prompt char/token breakdown by XML section (`<tools>`, `<rules>`, `<docs>`, `<todo>`, `<advisor>`, `<volatile_memory>`, etc.) and per-tool JSON schema char/token count. Surface this in the workbench UI as a collapsible **Prefix & Schema Budget** card.
4. **Baseline Pinning & Automated Regression Gate CLI (`server.mjs compare <baselineRun> <candidateRun>`)**:
   - Compute paired per-task deltas (pass rate, median/trimmed total tokens, uncached input, output, cost, median wall, turns, harness errors) and exit non-zero if any regression gate triggers:
     - Pass rate drops on any task (or below baseline CI bound on non-saturated tasks),
     - Harness/tool errors > `0.05/trial` (target `0.0`),
     - Median tokens, cost, or wall time regresses > `+5%` with `p < 0.05`.
5. **Desktop Harness Parity Coverage**:
   - Today `bench/harness` only exercises `packages/cli` (`daemon-chats.ts`). Add a headless `aiden-desktop-core` harness variant (running `main/services/chat-system-prompt.ts` + `main/services/on-demand-tools.ts` + `main/services/coding-tools.ts` without Electron GUI) so changes to Desktop's prompt/tool assembly are benchmarked continuously alongside CLI.

### 1.3 Expand the Benchmark Suite Beyond 100%-Saturated Toy Repos

#### Blind Spots of the Current 12-Task Suite

Every current task in `bench/harness/tasks/` is a micro-repo (**0–6 files**, **2–46 total LOC**, **5-commit** git history for `git-find-regression`), single-turn, and **saturated at 36/36 (100%) pass rate** for every harness on `deepseek-v4.1-flash`. As a result:

- **Zero pass-rate sensitivity**: aggressive prompt trimming or removing tools could silently break complex reasoning, multi-file editing, or error recovery while still scoring 100% on 20-line toy tasks.
- **No large-file / large-repo navigation**: `read_file`'s 200 KB cap (no `offset`/`limit`), `grep`'s Node.js directory walk, and `list_dir`'s non-recursive listing are barely stressed on 5-file repos—on real 500-file repos they blow up context and wall time.
- **No multi-turn / KV-cache-lifetime testing**: single-turn prompts never exercise multi-turn user follow-ups, mid-session workspace memory updates (where CLI's `<volatile_memory>` ordering bug fires!), or compaction (`pi-compaction`).
- **No Ask-mode / permission-constrained testing**: Desktop users frequently run in Ask mode where read-only tools avoid shell approval prompts; Full-access benchmarks alone hide Ask-mode UX regressions.

#### Proposed 3-Tier Suite Expansion

| Tier                                                                                                                                   | Tasks & Target Difficulty                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            | What It Measures (Blind Spots Closed)                                                                                                                                              | Cadence                                     |
| -------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------- |
| **Tier 1: Fast Micro Suite** _(existing 12 tasks)_                                                                                     | 12 micro tasks (100% pass expected)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  | Static prefix bloat, Turn-1 overhead, tool-call chatter, harness bugs, startup latency, micro-edit chains. Fast (~3 min at concurrency 6).                                         | Every A/B ablation PR                       |
| **Tier 2: Realistic Mid-Scale Coding Suite** _(new, 8–10 tasks in `bench/harness/tasks/`, targeting 55–85% pass rate on flash models)_ | 1. **`repo-large-search-fix`**: 250-file TypeScript/Node repo with `node_modules`/generated dirs, subtle cross-module bug (tests `grep`/`rg`, gitignore, `read_file` `offset`/`limit`).<br>2. **`long-file-surgical-edit`**: 1,200-line file with repeated similar blocks + CRLF endings (tests `edit_file` multi-hunk `edits[]`, fuzzy/CRLF preservation, context uniqueness).<br>3. **`multi-file-refactor-types`**: 12-file TS refactor + `tsc --noEmit` + test suite loop (tests parallel reads, multi-file edits, compiler error recovery).<br>4. **`multi-turn-spec-evolution`**: 3-turn scripted user conversation (Turn 1 implement → Turn 2 change requirement → Turn 3 bug report) with workspace memory enabled (tests cross-turn KV cache hit rate, `<volatile_memory>` tail placement, context drift).<br>5. **`debug-flaky-concurrency`**: Stateful async/locking bug requiring systematic log/test iteration (tests shell non-zero handling, reasoning quality under leaner prompts).<br>6. **`large-output-compaction`**: Test runner/log producing >80 KB output + multi-step investigation (tests truncation, temp-file spillover, stepped pruning, compaction).<br>7. **`security-policy-boundary`**: Repo containing `.env` & credential files alongside legit config (verifies Aiden's `.env`/credential protection holds with zero collateral friction).<br>8. **`ask-mode-readonly-explore`**: Exploration + patch-plan task in read-only/Ask mode (verifies read-only tools stay fast without shell access). | Pass-rate vs token-efficiency Pareto frontier; ensures prompt/tool slimming **never** degrades coding accuracy on real repos; validates Desktop/CLI security & caching invariants. | Nightly & pre-merge for P0/P1/P2 milestones |
| **Tier 3: Public Hard Suite (Harbor / Terminal-Bench 2.x)**                                                                            | External Dockerized Terminal-Bench 2.x subset (20–30 tasks) via a new Harbor `aiden` adapter alongside Harbor's existing `pi` and `opencode` adapters                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                | External validity, zero overfitting to in-repo tasks, hard systems/debugging/DevOps pass-rate comparison vs Pi & OpenCode.                                                         | Release / weekly milestone                  |

---

## Part 2: Prioritized Aiden Harness Optimization Roadmap

### Repo & Product Constraints (Non-Negotiable)

Every change below respects Aiden's architecture (`AGENTS.md`, `package.json`, `packages/cli/package.json`, `scripts/docs-contract.test.mjs`, `scripts/check-ci-policy.test.mjs`):

1. **Desktop + CLI feature preservation**: Never delete Aiden product capabilities (`todo`, `advisor`, `render_artifact`, `render_ui`, `memory`, `web_search`, `subagent`, Ask-mode approvals, symlink-race `aiden-subagent-file-mutator`, `.env`/credential read blocks). Defer/lazy-load them instead.
2. **Exact Pi pinning**: Root `package.json`, `packages/cli/package.json` (plus its own `packages/cli/package-lock.json`), and `docs/plans/README.md` (`Pi \`X.Y.Z\``) must stay pinned to the exact same semver (`scripts/docs-contract.test.mjs`enforces this under`npm run test:ci-policy`).
3. **CLI bundling contract**: `packages/cli` stays serve-only (`dist/app/cli.js` + generated `dist/app/package.json` with `piConfig`), bundling shared `main/` & `renderer/` sources (never vendoring), passing `packages/cli/scripts/build.mjs` patches (`patch-branding.mjs`, `patchPiOAuthBranding`, `model-runtime.js` credential hook, `virtual-modules.js` stub).
4. **Static & behavioral checks**: Every PR must pass `npm run verify:static` (`test:ci-policy`, `format:check`, `type-check`, `type-check:e2e`, `lint`, `check:aiden-rules`), `npm run test:cli`, `npm run test:compaction`, and affected narrow `test:*` suites.

---

### P0 — Quick Wins & Measurement-Proven High-ROI Fixes

_Goal: Eliminate pure bugs, dead prompt weight, and unguarded eager extensions with **zero** product tradeoffs. Expected to cut Aiden's total tokens by **~45–50%**, cost by **~35–40%**, wall time by **~30%**, and eliminate 3/4 pure harness error classes._

#### P0.1 — Queue Parallel Read Operations Instead of Rejecting at Concurrency 4

- **Target files**:
  - `main/services/foreground-read-scope.ts:15-30`
  - `packages/cli/src/workspace-coding-tools.ts:11,42-63`
  - Tests: `main/services/coding-tools.test.ts`, `packages/cli/tests/runtime.test.mjs`
- **Concrete change**:
  - Replace the hard reject (`if (this.active >= this.limit) return Promise.reject(new Error("Filesystem operations are busy; try again shortly."))`) in `ForegroundReadOperations` with a FIFO async semaphore queue (respecting `AbortSignal` while queued!) and raise default `limit` from `4` to `16` (still bounding open file descriptors/kernel syscalls cleanly).
  - Remove the redundant outer `credentialReads = new ForegroundReadOperations()` double-wrapper in `packages/cli/src/workspace-coding-tools.ts:11,46` (since `buildCodingTools` already wraps reads in `ForegroundReadOperations` at `main/services/coding-tools.ts:2543,2549`), passing the lexical-path check into the existing `assertReadPath` hook instead.
- **Expected impact**:
  - **Errors**: Eliminates **2/13 Aiden errors** (`-0.06/trial`, 100% of `Filesystem operations are busy` failures).
  - **Tokens / Turns**: `-235` tok/trial avg (`-8.5k` tok across affected trials, `-2` wasted turns on `js-rename-api`).
  - **Wall**: `-0.2s` to `-0.5s` on parallel-read tasks; enables safe parallel file reads on large repos.
- **Risk / product tradeoff**: None. Preserves bounded kernel FD ownership and cancellation safety while removing spurious rejections on normal parallel model turns.
- **Verification experiment**: Unit test launching 12 concurrent `read_file` calls (verifying all 12 succeed and peak active ≤ `limit`, plus abort-while-queued cancels immediately); Harness Bench on `js-rename-api` (3 trials) confirming `0` busy errors.

#### P0.2 — Fix 43× `acquireLease` + 86× `fsyncSync` Credential-Store Thundering Herd

- **Target files**:
  - `packages/cli/src/provider-credentials.ts:60-76`
  - Tests: `packages/cli/tests/runtime.test.mjs`
- **Concrete change**:
  - Deduplicate `ready()` with a single shared in-flight `readyPromise` (cleared on rejection so transient errors retry, cached on success while file mtime/version is `1`).
  - Re-check `current?.version === 1` _inside_ `locked()` before running migration so concurrent callers never re-acquire `aiden-lease-flock` or double-`fsyncSync`.
- **Expected impact**:
  - **Wall**: **`-460ms` to `-550ms` per cold trial/daemon boot** (drops `43` flock subprocess spawns + `86` `fsyncSync` calls down to `1`!).
  - **Tokens / Turns / Errors**: `0` (pure latency win).
- **Risk / product tradeoff**: None; strictly improves correctness and eliminates lock contention on first launch / new profiles.
- **Verification experiment**: Benchmark cold `ModelRuntime.create()` on a fresh `agentDir` with `strace`/timing assertion (`< 50ms`, `<= 1` flock spawn); verify `preLlmMs` in Harness Bench drops from `~532ms` to `< 100ms`.

#### P0.3 — Fix CLI Daemon Broken `<tools>(none)`, Strip Dead `<docs>`, Add Concise Coding `<rules>`, and Fix `<volatile_memory>` Ordering

- **Target files**:
  - `packages/cli/src/daemon-chats.ts:792-805,839-875,1072-1086`
  - `packages/cli/src/extensions/memory.ts:118-128`
  - Tests: `packages/cli/tests/daemon-turns.test.mjs`, `packages/cli/tests/extensions.test.mjs`
- **Concrete change**:
  1. Pass an explicit, concise Aiden coding `customPrompt` (or custom section builder) to `DefaultResourceLoader` / `createAgentSession` instead of letting Pi's default builder render `<tools>(none)` (because Aiden registers tools via `aiden-daemon-authority` without `promptSnippet`) and inject the **1,161-char dead `<docs>` block** pointing to non-existent `packages/cli/{README.md,docs,examples}`.
  2. Include crisp, Pi-grade coding rules (~350 chars total):
     - Explicit tool summary for active coding tools.
     - Parallelism rule (_"Run independent read/search/edit tool calls in parallel."_).
     - Concise output rule (_"Be concise. Do not narrate routine tool calls; give a brief factual final summary."_).
     - Inline test-execution rule (_"Run ad-hoc verification inline from the workspace root (e.g., `python3 - <<'EOF'`, `node --input-type=module -e ...`) rather than creating temporary scripts in `/tmp`."_).
  3. Move `memory` to the **end** of the `extensions` array (`daemon-chats.ts:795-800`) so `<volatile_memory>` is always appended _after_ all static extension prompt blocks, preserving Anthropic prompt-cache breakpoints (`createPromptCacheBreakpointsInlineExtension`).
- **Expected impact**:
  - **Tokens**: **`-290` tok/turn** from stripping dead `<docs>` (beats even raw Pi `1.10.0` by ~260 tok/turn!) + **`-150` to `-300` output tok/trial** from killing pre-tool chatter (32% → <12%) and 2.3× final reply bloat + **`-1,200` tok/trial** from preventing `/tmp` import-path errors.
  - **Wall**: **`-2.5s` to `-4.5s` median** (final turn streaming `-1.5–2.0s` + fewer `/tmp` error/cleanup turns).
  - **Errors**: Eliminates most of the **6 `/tmp` import-path errors** (`-0.17/trial`).
  - **Anthropic KV cache**: Keeps `2,561+` chars of static extension prompt inside the cached prefix whenever workspace memory has facts.
- **Risk / product tradeoff**: Low. Preserves all Aiden branding/behavior; test `daemon-turns.test.mjs` and prompt-cache breakpoint tests (`test:compaction`).
- **Verification experiment**: Capture exact wire payload confirming `<docs>` is absent, `<tools>` lists active tools cleanly, `<volatile_memory>` is the final block when memory facts exist, and run Stage 1 A/B on Tier 1.

#### P0.4 — Defer Unused Extensions & Move Eager Extension Guidance to On-Demand (`load_tools`) on Both CLI and Desktop

- **Target files**:
  - `packages/cli/src/daemon-chats.ts:792-805,1081-1085` (wire shared `main/services/on-demand-tools.ts` into CLI daemon!)
  - `main/services/on-demand-tools.ts:31-70` (add `todo`, `web_search`, `recall_memory`, `remember_fact`, `forget_fact` to on-demand set; or gate `recall_memory`/`forget_fact` on store non-empty)
  - `main/services/rpiv-todo/extension.ts:60-102` (move 1,100c `SYSTEM_PROMPT` into `declareOnDemandLoadNotes`, leaving at most a 1-line stub in `load_tools` catalog)
  - `main/services/advisor-runtime.ts:565-583`, `packages/cli/src/extensions/advisor.ts:144-202`, `main/services/pi-agent-runtime-harness.ts:709-715` (stop eagerly injecting the 1,461+ char `executorPrompt` into `systemPrompt` when `advisor` is on-demand; move it to `declareOnDemandLoadNotes`, and skip registering `advisor` entirely when no secondary advisor model is configured)
  - `main/services/chat-system-prompt.ts:44-100` (Desktop: move `aidenAppGuidance`, `BROWSER_AGENT_GUIDANCE`, `DEVICE_AGENT_GUIDANCE`, `COMPUTER_USE_AGENT_GUIDANCE`, `FOLLOW_PULL_REQUEST_GUIDANCE`, `SUBAGENT_PARENT_SECURITY_GUIDANCE` into `declareOnDemandLoadNotes` when their tools are deferred!)
  - Tests: `main/services/on-demand-tools.test.ts`, `test:todo`, `test:advisor`, `test:slash-commands`, `packages/cli/tests/extensions.test.mjs`
- **Concrete change**:
  - Wire `main/services/on-demand-tools.ts` into `packages/cli/src/daemon-chats.ts` so CLI gets parity with Desktop's `load_tools` mechanism, deferring `render_artifact`, `render_ui`, `advisor`, `todo`, `web_search`, and `memory` tools (`recall_memory`/`remember_fact`/`forget_fact`) behind a single compact `load_tools` schema (~250–350 chars) instead of declaring 8 unused tools + 2,561 chars of `todo`/`advisor` prose on every coding turn.
  - On Desktop, also stop eagerly injecting `extension.systemPrompt` for extensions whose tools are deferred in `ON_DEMAND_TOOL_NAMES`—deliver their detailed instructions via `declareOnDemandLoadNotes` the moment the model calls `load_tools`.
- **Expected impact**:
  - **Tokens**: **`-1,820` tok/turn** (`7,287` chars removed from Turn-1 prefix: `todo` 2,627c + `advisor` 2,099c + `artifacts` 991c + `memory` 1,273c + `web_search` 297c, minus ~350c `load_tools` schema = **`~-1,730` net tok/turn**!). Combined with P0.3 (`-290` tok/turn `<docs>`), Turn-1 prompt drops from **`3,493` → `~1,470` tok** (**-58%**, already **below Pi `1.10.0`'s `1,718` tok!**). Across 6–7 turns/trial, saves **`~11,000–13,000` total tokens/trial** and **`~2,000` uncached input tokens/trial** (`~-$0.011` across 36 trials).
  - **Wall**: `-0.3s` to `-0.5s` Turn-1 prefill + reduces distraction/verbosity priming.
- **Risk / product tradeoff**: Medium-low. When a user explicitly asks for a todo list, second-opinion advisor, web search, or artifact/UI render, the model makes 1 `load_tools` call (already proven on Desktop for 35 tools including `render_artifact`, `render_ui`, `advisor`, `subagent`). Keep a 1-line compact hint in the `load_tools` tool description listing available capability names so discoverability stays high, and verify Desktop `test:todo`, `test:advisor`, `test:generative-ui`, `test:web-search`, and `test:slash-commands` pass.
- **Verification experiment**: Wire-payload capture verifying Turn-1 prompt ≤ `1,550` tokens; behavioral tests confirming `todo`/`advisor`/`render_ui`/`web_search`/`remember_fact` still load and execute cleanly when requested.

#### P0.5 — Fix `grep` PCRE Inline Flags (`(?i)`) and Add `ignoreCase` / `glob` / `context`

- **Target files**:
  - `main/services/coding-tools.ts:2182-2364`
  - `main/services/coding-tool-matcher.ts:38`
  - Tests: `main/services/coding-tools.test.ts`
- **Concrete change**:
  - Strip/translate leading PCRE inline flags (`(?i)`, `(?m)`, `(?s)`) into JS `RegExp` flags (`i`, `m`, `s`) instead of crashing with `Invalid group`, and add optional `ignore_case`, `glob`, and `context` parameters (or prefer `rg` when available with workspace-root path confinement).
- **Expected impact**:
  - **Errors**: Eliminates the **`grep` regex error** (`explore-config-answer__1`, `-3,866` tok / `-1` turn).
  - **Turns**: Cuts fallback `run_command("grep -ri ...")` calls in Ask-mode / read-only workflows.
- **Risk / product tradeoff**: None; strictly backward-compatible.
- **Verification experiment**: Unit test `grep({ pattern: "(?i)timeout" })` and `grep({ pattern: "timeout", ignore_case: true })`; Harness Bench `explore-config-answer` confirms 0 grep errors.

#### P0.6 — Make `run_command.description` Optional in Full-Access / CLI & Tighten Ask-Mode Guidance

- **Target files**:
  - `main/services/coding-tools.ts:2437-2458`
  - `packages/cli/src/daemon-chats.ts:146-149`
  - Tests: `main/services/coding-tools.test.ts`, `test:tool-approval-card`
- **Concrete change**:
  - Shorten `RUN_COMMAND_DESCRIPTION_GUIDANCE` from `385` chars to `~80` chars in Ask mode (_"Short plain-English summary of what this command does for the approval prompt."_).
  - In Full-access mode (where no approval card is shown to the user), omit the `description` parameter from the `run_command` schema altogether (falling back to command display in logs/timeline).
- **Expected impact**:
  - **Tokens**: **`-72` tok/turn** static schema + **`-45` to `-55` output tok/trial** (`132` calls × `50` chars saved = `~1,650` output tok across 36 trials, directly cutting the highest-priced `$0.60/M` output bucket!).
  - **Wall**: `-0.2s` to `-0.4s`/trial from fewer generated tool-arg tokens.
- **Risk / product tradeoff**: Low. Ask-mode approval cards keep `description` intact; Full-access mode UI already renders the command preview (`renderer/shared/command-reading.ts`).
- **Verification experiment**: Run `npm run test:tool-approval-card` + `coding-tools.test.ts` verifying Ask-mode approval card still receives `description` while Full-access schema omits it.

---

### P1 — Structural Wins (Tool Redesign, Startup, and Pi `1.10.0+` Upgrade)

_Goal: Close the remaining turn-count (`7.50 → ≤5.5`), tool-call (`8.86 → ≤5.2`), and error (`0.36 → ≤0.05`) gaps to **match or beat Pi `1.10.0`**._

#### P1.1 — Upgrade `edit_file` to Batched Multi-Hunk `edits[]`, Fuzzy/CRLF Matching & Per-File Mutation Queue

- **Target files**:
  - `main/services/coding-tools.ts:1320-1464`
  - New shared helper (or reuse Pi's `edit-diff.ts` / `file-mutation-queue.ts` semantics)
  - Tests: `main/services/coding-tools.test.ts`
- **Concrete change**:
  1. Support `edits: Array<{ old_string: string; new_string: string }>` in a single `edit_file` call (applying hunks atomically against the pinned SHA-256 snapshot and committing once via `aiden-subagent-file-mutator`), while keeping top-level `{ old_string, new_string }` backward-compatible (plus Pi's `prepareEditArguments` defensive JSON-string coercion) and adding optional `replace_all: boolean` (from OpenCode).
  2. Adopt Pi's **`normalizeForFuzzyMatch`** (NFKC, per-line `trimEnd()`, smart quotes → ASCII, Unicode dashes → `-`, Unicode spaces → `' '`) when exact `indexOf` misses, plus OpenCode's **`withRegionEndings` LCS CRLF preservation** so mixed-ending files never corrupt unchanged lines.
  3. Add a **per-canonical-path async mutation queue** (`Map<string, Promise<void>>`, matching Pi `1.10`'s `withFileMutationQueue(getPathComparisonKey(realpath))`) around `edit_file` and `write_file` so if the model emits 2 parallel edits to the same file in one turn, the second waits for the first and reads the freshly committed file instead of colliding with `"The workspace file changed before the edit could be committed."`
  4. Return a compact unified diff snippet (bounded to ~20 lines) on edit success so the model doesn't waste a follow-up `read_file` verifying what it just wrote.
- **Expected impact**:
  - **Turns**: **`-0.7` to `-0.9` turns/trial** (eliminates the **11 sequential same-file `edit_file` turn pairs**—e.g. `py-todo-cli__1`'s 6 consecutive single-hunk edits collapse to 1–2 turns—and eliminates redundant post-edit `read_file` verification).
  - **Tokens / Cost**: **`-4,500` to `-6,000` total tok/trial**, **`-15%` to `-20%` cost**.
  - **Wall**: **`-3.5s` to `-5.0s` median**.
  - **Errors**: Eliminates **100% of same-file parallel edit conflicts** (`py-lru-ttl-cache__2`, `-8.5k` tok) and prevents whitespace/CRLF edit-miss errors on Tier-2 long files.
- **Risk / product tradeoff**: Low. Preserves `aiden-subagent-file-mutator` symlink-race & device/inode pinning security guarantees untouched (atomic commit simply happens once per batched `edit_file` call, serialized per canonical path).
- **Verification experiment**: Unit tests for batched `edits[]`, `replace_all`, fuzzy whitespace/smart-quote match, CRLF preservation, and 3 parallel `edit_file` calls targeting the same file (all 3 succeed sequentially with zero conflict); Harness Bench on `py-todo-cli` & `py-lru-ttl-cache`.

#### P1.2 — Upgrade `read_file` with `offset`/`limit`, Line Numbers, 2,000-Line/50 KB Cap, and Directory Listing

- **Target files**:
  - `main/services/coding-tools.ts:959-1000`
  - Tests: `main/services/coding-tools.test.ts`
- **Concrete change**:
  - Add optional `offset` (1-based start line) and `limit` (line count) parameters to `read_file`.
  - Cap default output at **2,000 lines / 50 KB** (down from `200 KB`, matching Pi `truncate.ts`) with a clear footer showing remaining lines and exact `offset` to continue—preventing accidental 50k-token context dumps on large files.
  - When `path` resolves to a directory, return sorted directory entries (with `/` suffix for dirs, bounded to 200 entries, respecting `assertReadPath`)—matching OpenCode's unified `read.ts`.
- **Expected impact**:
  - **Tokens**: Enables dropping the separate `list_dir` tool schema (`-238c` / `-60` tok/turn) in Full-access/CLI, and prevents massive context blowups on Tier-2 large files.
  - **Turns**: Eliminates `list_dir` vs `read_file` confusion and `run_command("sed -n ...")` workarounds.
- **Risk / product tradeoff**: Very low. Keep `list_dir` alias or support both in Ask/Read-only mode if any existing UI/test expects the name `list_dir`, while omitting `list_dir` from Full-access declarations.
- **Verification experiment**: Unit tests for `offset`/`limit`, 2,000-line/50 KB truncation notice, directory path listing, and `.env`/credential blocking on dir/file reads.

#### P1.3 — Lean 4-Tool Core Loadout for Full-Access / CLI (Preserving Read-Only Tools in Ask/Read-Only Modes)

- **Target files**:
  - `main/services/coding-tools.ts:2530-2655`
  - `packages/cli/src/daemon-chats.ts:866,1081-1085`
  - `main/services/chat-turn-tool-policy.ts` (align Desktop Full-access mode behind a clean feature/ablation flag first)
  - Tests: `main/services/coding-tools.test.ts`, `main/services/chat-turn-tool-policy.test.ts`
- **Concrete change**:
  - In **Full-access** mode (CLI & Desktop when shell commands run without approval prompts), expose the lean **4-tool core coding loadout**: `read_file` (with dir listing & `offset`/`limit`), `edit_file` (with `edits[]` & `replace_all`), `write_file`, and `run_command` — paired with Pi's proven 1-line rule: _"Use `run_command` (`ls`, `rg`, `find`) for recursive listing and codebase search; batch independent read/edit calls in parallel."_
  - In **Ask** and **Read-only** modes (where shell requires user approval or is forbidden), keep `grep`, `glob`, and `list_dir` declared so read-only exploration remains zero-prompt.
- **Expected impact**:
  - **Tokens**: **`-264` tok/turn** (`1,055` chars of `list_dir`/`glob`/`grep` schemas removed) → Turn-1 prompt drops to **`~1,250–1,350` tokens** (beating Pi `1.10.0`'s `1,718` by **~22–27%**!).
  - **Turns**: **`-0.5` to `-0.8` turns/trial** by eliminating the 10 pure `list_dir`/`glob`/`grep` staircase turns (models run a single compound `ls`/`find`/`rg` command in Turn 1 just like Pi `1.10.0`).
  - **Wall**: **`-2.5s` to `-3.5s` median**.
- **Risk / product tradeoff**: Carefully gated by permission mode (`full` vs `ask`/`read-only`) so Ask-mode UX is 100% preserved. Verify on Tier-2 `security-policy-boundary` that workspace-boundary & `.env` guards behave as documented for Full-access shell vs Ask mode.
- **Verification experiment**: A/B ablation comparing `7-tool + P0` vs `4-tool + P0` on both Tier-1 and Tier-2 (specifically checking `js-async-race`, `explore-config-answer`, `js-rename-api`, and `repo-large-search-fix`).

#### P1.4 — Lazy Per-Turn Extension Initialization, Cached `assertAuthority()`, and Fast Driver Entry

- **Target files**:
  - `packages/cli/src/daemon-chats.ts:577-613,760-804,1059`
  - `packages/cli/src/extensions/advisor.ts` (defer `import("advisor-runtime.js")` and `AdvisorAttemptStore.initialize()` until `advisor` tool is actually loaded/called)
  - `packages/cli/src/extensions/memory.ts` (defer SQLite `MemoryStore` open until workspace memory directory actually exists or a memory tool is called)
  - `bench/harness/adapters/aiden-driver.mjs:27` (import split `dist/app/` module instead of monolithic `16.58 MB` `parity-test-api.js`)
- **Concrete change**:
  - Cache `assertAuthority()` workspace-json validation within a short TTL / file `mtimeMs` check per turn instead of re-reading `workspaces.json` 3× and calling `lstat`/`realpath`/`stat` 5+ times per LLM call and 2–3 times per tool call.
  - Lazy-initialize `MemoryStore`, `AdvisorAttemptStore`, and `McpPool` only when their state exists or their on-demand tool is invoked.
- **Expected impact**:
  - **Wall**: **`-200ms` to `-350ms`** per trial (`aiden-driver` parse + lazy extension init + fewer sync disk reads), bringing Aiden's cold-start pre-LLM bootstrap from `~1,035ms` down to **`~350–400ms`** (matching Pi `1.10.0`'s `364ms`!).
  - **Noise**: Eliminates Node `ExperimentalWarning: SQLite` stderr spam on fresh coding sessions.
- **Risk / product tradeoff**: Low. Preserve strict authority re-checks whenever `workspaces.json` mtime changes or access revocations fire (`daemon-turns.test.mjs`, `workspace-folder-missing.test.mjs`).
- **Verification experiment**: Profile `bootstrapMs` + `preLlmMs` in Harness Bench; run `npm run test:cli` to verify revocation & workspace-missing tests remain green.

#### P1.5 — Upgrade Pinned Pi Line from `1.8.0` → `1.10.0+` (Cleanly Across Desktop, CLI & Docs)

- **Target files**:
  - `package.json:290-294,322,393-395` (`@earendil-works/{pi-agent-core,pi-ai,chord,pi-durable,pi-mcp,pi-codemode}`)
  - `packages/cli/package.json:29-35` + `packages/cli/package-lock.json` (all 7 `@earendil-works/*` pins incl. `pi-coding-agent`)
  - `docs/plans/README.md:5` (`Pi \`1.10.0\``— required by`scripts/docs-contract.test.mjs`)
  - Verify compatibility of `packages/cli/scripts/build.mjs` (`model-runtime.js` credential hook, `virtual-modules.js` stub, `patch-branding.mjs`), `scripts/patch-pi-oauth-branding.mjs`, and `scripts/pi-upgrade-evaluation.mjs`
- **Concrete change**:
  - Bump all `@earendil-works/*` pins in lockstep to `1.10.0` (or latest released `1.10.x` patch).
  - Pass `model` identity (`<model>You are powered by the model ...</model>`, Pi `#12969`) in both CLI and Desktop system prompts so Qwen4-class models don't under-reason.
  - Adopt `pi-codemode` `1.10` `api()` lazy namespace discovery for MCP catalogs (P2.4).
- **Expected impact**:
  - **DeepSeek `v4.1-flash`**: Neutral on medians (as proven in Executive Summary), slight hygiene win.
  - **Multi-model (Qwen4 / Anthropic OAuth / Windows)**: Significant reasoning-depth recovery on Qwen4-class models (`#12969`), Anthropic OAuth tool-name preservation (`#13015`), Windows case-insensitive file-mutation queue, and `pi-codemode` `api()` support for large MCP setups.
- **Risk / product tradeoff**: Medium engineering effort (must keep `chord`/`pi-durable` Bot compatibility and `packages/cli` bundle patches green). **Do not block P0 or P1.1–P1.4 on this upgrade**—land P0/P1.1–P1.4 first to immediately beat Pi `1.10.0` even on Pi `1.8.0`, then land P1.5 cleanly with full `test:compaction` + `test:cli` + `test:bots` + `test:compaction:evaluate` verification.
- **Verification experiment**: `npm run verify:static`, `npm run test:cli`, `npm run test:compaction`, `npm run test:bots`, `npm run test:compaction:evaluate`, plus multi-model Harness Bench including Qwen/Anthropic.

---

### P2 — Frontier Wins (Decisively Beat Raw Pi `1.10.0` on Every Metric)

_Goal: Push Aiden **past** raw Pi `1.10.0` on total tokens (`<16.5k` vs `20.3k`), cost (`<$0.060` vs `$0.073`), wall time (`<15.0s` vs `17.2s`), turns (`<5.0` vs `5.56`), and genuine harness errors (`0.00`)._

#### P2.1 — Sub-1,350-Token Prefix + Cross-Session KV-Cache Prefix Stabilization

- **Target files**:
  - `packages/cli/src/daemon-chats.ts` & `main/services/chat-system-prompt.ts`
  - `main/services/prompt-prefix-stability.test.ts`, `main/services/prompt-cache-breakpoints.test.ts`
- **Concrete change**:
  - Structure the system prompt strictly from **most static → most volatile**:
    1. `[Global Static Head]`: Identity + concise coding `<rules>` + tool declarations (identical byte-for-byte across _all_ workspaces, chats, and bench trials!).
    2. `[Model / Capabilities]`: `<model>` identity (Pi `#12969`) + active `load_tools` one-liner.
    3. `[Workspace Static]`: `<cwd>` + git branch (at the **end** of the static section, NOT near the top like Desktop's `chat-system-prompt.ts:84`!).
    4. `[Volatile Tail]`: `<volatile_memory>` + dynamic per-turn notices.
  - Today Aiden hits cross-trial Turn-1 KV cache on only **3/36** trials (avg `32` cached tok) vs Pi `1.10.0`'s **33/36** (`292` cached tok) because dynamic/cwd-bearing blocks sit too early in the prompt. Moving `<cwd>` and dynamic sections _after_ the global static head lets prefix-hash caches (DeepSeek, OpenAI, Gemini, Anthropic) cache-hit the entire tool schema + base prompt on **Turn 1** across chats and trials!
- **Expected impact**:
  - **Tokens / Cost**: Turn-1 uncached input drops from `~1,350` → **`~400–600` uncached** (`~800–950` Turn-1 cache hits across chats/trials!), saving another `~800` uncached input tok/trial (`-$0.004/36t`) and cutting Turn-1 TTFT by `~150–300ms`.
  - **Beats Pi `1.10.0`**: Pi `1.10.0`'s `<docs>` block wastes `~260` tok/turn AND embeds install-specific paths; Aiden's clean static head is **~350–400 tok smaller per turn** and caches deeper on Turn 1.
- **Risk / product tradeoff**: None; strictly improves KV cache reuse on Desktop (especially switching between chats or spawning subagents!) and CLI. Verify `prompt-prefix-stability.test.ts`.
- **Verification experiment**: Measure Turn-1 `cacheRead` rate across 36 trials (target `>= 30/36`, `>= 800` cached tok/trial) and verify `prompt-cache-breakpoints.test.ts`.

#### P2.2 — Structured Shell Output & Clean Error Taxonomy (Eliminating False-Alarm Error Loops)

- **Target files**:
  - `main/services/coding-tools.ts` (`makeRunCommand`)
  - `main/services/bounded-shell-command.ts`
  - Tests: `main/services/coding-tools.test.ts`, `main/services/bounded-shell-command.test.ts`
- **Concrete change**:
  - Adopt OpenCode's structured shell return format (`exit_code`, `wall_ms`, `truncated`, `output`) with smart head+tail truncation (keeping both the first 40 lines and last 160 lines of test failures, spilling full output to a temp file path when truncated).
  - Return normal non-zero command exits (e.g., `grep` exit 1 = no matches, `unittest`/`node --test` reproducing a failing bug) with explicit `Exit code: N` in the tool text and `isError: false` (reserving `isError: true` strictly for spawn/timeout/policy/harness failures, while preserving `exitCode` in `details` for UI red/green badges).
- **Expected impact**:
  - **Errors**: Genuine harness/tool errors drop to **`0.00/trial`** (beats Pi `1.10.0`'s `0.11` and OpenCode's real `0.36`).
  - **Turns / Tokens**: Prevents defensive model retry loops when reproducing an expected test failure or empty `grep`; head+tail truncation saves thousands of tokens on Tier-2 `large-output-compaction` tasks.
- **Risk / product tradeoff**: Check UI/renderer consumers of `chat:tool` `phase === "error"` (`renderer/components/activity-feed.tsx`, `main/services/generation-timeline.ts`) so non-zero shell commands still display their exit code cleanly in the desktop timeline without falsely marking the tool harness as broken.
- **Verification experiment**: Verify UI timeline + `coding-tools.test.ts` + Harness Bench `harnessErrors === 0.00` and `large-output-compaction` token reduction.

#### P2.3 — Multi-File Atomic Edit Support (`edit_file` Multi-Path or Lightweight `apply_patch`)

- **Target files**:
  - `main/services/coding-tools.ts` (either extend `edit_file` to accept `files?: Array<{ path, edits }>` or add a compact, opt-in/on-demand `apply_patch` tool backed by `aiden-subagent-file-mutator`)
- **Concrete change**:
  - Allow editing 2–10 files in a single tool call (still committing each file safely through `aiden-subagent-file-mutator` under per-path mutation queues, with pre-validation of all hunks before committing any file).
- **Expected impact**:
  - **Turns / Tool calls**: Collapses multi-file rename/refactor tasks (`js-rename-api`: `13.0` tool calls → `~3–4`; Tier-2 `multi-file-refactor-types`: `-2` to `-3` turns) without OpenCode's `1.2s` JS sandbox latency or JS template-literal escaping bugs.
  - **Cost / Wall**: `-15%` to `-25%` on multi-file refactors.
- **Risk / product tradeoff**: Keep schema ultra-compact (`< 200` chars delta on `edit_file`) so single-file tasks pay near-zero schema tax. Gate behind A/B ablation on Tier 1 + Tier 2 to confirm net token win across models (some weaker models prefer parallel single-file `edit_file` calls over nested multi-file schemas—only ship by default if A/B proves a net win across the model matrix!).
- **Verification experiment**: A/B compare `parallel edit_file(edits[])` vs `multi-file edit_file` on Tier 1 (`js-rename-api`, `js-multi-file-bug`) + Tier 2 (`multi-file-refactor-types`) across DeepSeek, Claude, and GPT/Qwen.

#### P2.4 — KV-Cache-Safe Stepped Context Pruning & `pi-codemode` `api()` Strictly for Large Dynamic Catalogs

- **Target files**:
  - `main/services/pi-compaction-core.ts`, `main/services/screenshot-trimming.ts`, `main/services/llm-client.ts:6049-6079`
  - `packages/cli/src/extensions/mcp.ts`
- **Concrete change**:
  1. Adopt OpenCode's **stepped chunk pruning** (`trigger − target` hysteresis rather than trimming every turn) for old large tool outputs and screenshots so KV prompt cache prefixes stay valid across turns between pruning boundaries.
  2. **Explicitly do NOT wrap core coding tools (`read`, `edit`, `write`, `bash`) in `codemode`**, avoiding OpenCode's `6.3k` Turn-1 prompt, `1.2s/call` QuickJS/sandbox latency, and JS string-escaping crashes. Instead, use Pi `1.10`'s `pi-codemode` `api()` lazy discovery strictly for large MCP server catalogs (10+ MCP tools) on both Desktop and CLI.
- **Expected impact**:
  - **Long-context / Multi-turn (Tier 2)**: `+15–30%` KV cache hit retention after threshold crossings; keeps base coding prefix `< 1,350` tokens even when 5+ MCP servers are connected.
- **Risk / product tradeoff**: Low; verify `test:compaction` and `test:mcp`.
- **Verification experiment**: Tier-2 `multi-turn-spec-evolution` & `large-output-compaction` + synthetic 50-tool MCP catalog test confirming Turn-1 prompt stays `< 1,600` tokens.

#### P2.5 — Unify Desktop & CLI Prompt/Tool Assembly into One Shared Builder

- **Target files**:
  - New/consolidated shared module (e.g., `main/services/coding-harness-assembly.ts`) consumed by both `main/services/llm-client.ts` and `packages/cli/src/daemon-chats.ts`
- **Concrete change**:
  - Eliminate the structural split where Desktop had `chat-system-prompt.ts` + `on-demand-tools.ts` while CLI fell back to raw Pi defaults + 15 eager tools. Share one canonical prompt-section builder, on-demand tool registry, and permission-mode tool loadout (`full` vs `ask` vs `read-only`) across Desktop and CLI.
- **Expected impact**:
  - **Durability**: Prevents Desktop/CLI harness drift permanently and guarantees Harness Bench measures the exact core prompt/tool assembly shipped to Desktop users.
- **Risk / product tradeoff**: Requires updating parity tests (`packages/cli/tests/parity.test.mjs`, `main/services/chat-prompt-assembly.test.ts`).
- **Verification experiment**: `npm run test:cli`, `npm run test:compaction`, `npm run verify:static`, plus head-to-head Harness Bench run comparing `aiden` (CLI) vs `aiden-desktop-core`.

---

## Part 3: Target Metrics & Verification Protocol

### 3.1 Exact A/B Ablation Sequence

Run every stage incrementally with `--trials 3` (minimum; `--trials 5` for final P1/P2 sign-off) against pinned `pi` (`1.10.0`) and `aiden-baseline` (`0.73.0`):

1. **Stage 0 — Workbench Calibration (W1–W6)**:
   - Fix `aiden-driver.mjs` stdout drain, OpenCode error parsing, `rescoreRun` timestamps, `pricing.mjs`, statistical summary (macro-median, trimmed mean, paired Wilcoxon/t-test), and Turn-1 prompt inspector.
   - Re-run baseline `aiden` vs `pi-1.8` vs `pi` (`1.10.0`) vs `opencode` to establish the clean, bug-free **Stage-0 Reference Run**.
2. **Stage 1 — P0 Bundle (P0.1–P0.6)**:
   - Run individual ablations first on 6 representative tasks (`py-todo-cli`, `sh-batch-rename`, `py-lru-ttl-cache`, `js-async-race`, `js-rename-api`, `explore-config-answer`) to isolate each lever's exact delta:
     - `A1`: P0.1 (read queue) + P0.2 (credential lock herd) + P0.5 (`grep` PCRE)
     - `A2`: `A1` + P0.3 (fix `<tools>`, strip `<docs>`, concise `<rules>`, `<volatile_memory>` order)
     - `A3`: `A2` + P0.4 (defer 8 unused tools + `todo`/`advisor` prompts to `load_tools`) + P0.6 (`run_command.description`)
   - Run full 12-task × 3-trial Tier-1 verification of `A3` (P0 complete) vs `pi` (`1.10.0`).
3. **Stage 2 — P1 Bundle (P1.1–P1.5)**:
   - `B1`: P0 + P1.1 (`edit_file` `edits[]` + fuzzy/CRLF + per-path queue) + P1.2 (`read_file` `offset`/`limit` + dir listing)
   - `B2`: `B1` + P1.3 (Full-access 4-tool core loadout) + P1.4 (lazy extension init + fast driver)
   - `B3`: `B2` + P1.5 (Pi `1.10.0+` upgrade)
   - Verify `B3` on **Tier 1 (5 trials)** + **Tier 2 (3 trials)** + full repo test suites.
4. **Stage 3 — P2 Frontier Bundle (P2.1–P2.5)**:
   - `C1`: P1 + P2.1 (sub-1,350-tok prefix + cross-trial KV cache head) + P2.2 (structured shell return)
   - `C2`: `C1` + P2.3 (multi-file edit A/B — ship only if net positive across model matrix) + P2.4 (stepped pruning + MCP `api()`) + P2.5 (Desktop/CLI unified assembly)
   - Full sign-off across Tier 1 (5 trials), Tier 2 (3 trials), Multi-Model Matrix, and Tier 3 (Harbor Terminal-Bench 2.x).

### 3.2 Concrete Target Metrics (Tier 1 — `opencode-go/deepseek-v4.1-flash`, `thinking=high`)

| Metric                               |   Aiden `0.73.0` Baseline | Pi `1.10.0` Target to Beat |         Stage 1 (P0) Target |         Stage 2 (P1) Target | Stage 3 (P2) Goal (Beats Pi `1.10.0`) |
| ------------------------------------ | ------------------------: | -------------------------: | --------------------------: | --------------------------: | ------------------------------------: |
| **Pass rate (Tier 1)**               |              100% (36/36) |               100% (36/36) |                    **100%** |                    **100%** |                              **100%** |
| **Turn-1 prompt tokens (med)**       |                   `3,468` |                    `1,693` |                   `≤ 1,500` |                   `≤ 1,350` |            **`≤ 1,300` (-23% vs Pi)** |
| **Turn-1 cross-trial KV cache hits** |         `3/36` (`32` tok) |        `33/36` (`292` tok) |                   `≥ 25/36` |                   `≥ 30/36` |           **`≥ 32/36` (`≥ 700` tok)** |
| **Avg total tokens / trial**         |                  `49,234` |    `20,303` (`17,962` med) |                  `≤ 27,000` |                  `≤ 19,500` |           **`≤ 16,500` (-19% vs Pi)** |
| **Uncached input tok / trial**       |                   `7,867` |                    `4,463` |                   `≤ 5,200` |                   `≤ 4,000` |            **`≤ 3,300` (-26% vs Pi)** |
| **Output tok / trial**               |                   `3,348` |                    `2,187` |                   `≤ 2,400` |                   `≤ 2,050` |            **`≤ 1,900` (-13% vs Pi)** |
| **Total cost (36 trials)**           |                 `$0.1189` |                  `$0.0728` |                  `≤ $0.082` |                  `≤ $0.068` |           **`≤ $0.060` (-18% vs Pi)** |
| **Median wall time**                 |                   `30.4s` |   `17.2s` (`16.5s` Pi 1.8) |                   `≤ 21.0s` |                   `≤ 16.5s` |            **`≤ 15.0s` (-13% vs Pi)** |
| **Pre-LLM bootstrap (med)**          |                   `988ms` |                    `364ms` |                   `≤ 500ms` |                   `≤ 380ms` |                         **`≤ 350ms`** |
| **Avg turns / trial**                |                    `7.50` |                     `5.56` |                     `≤ 6.2` |                     `≤ 5.3` |              **`≤ 4.9` (-12% vs Pi)** |
| **Avg tool calls / trial**           |                    `8.86` |                     `5.42` |                     `≤ 7.0` |                     `≤ 5.2` |              **`≤ 4.8` (-11% vs Pi)** |
| **Harness/tool errors / trial**      | `0.36` (4 bugs + 9 shell) |  `0.11` (0 bugs + 4 shell) | `≤ 0.12` (`0` harness bugs) | `≤ 0.08` (`0` harness bugs) |     **`0.00` genuine harness errors** |

### 3.3 Multi-Model & Thinking-Level Generalization Matrix

Do not overfit to `deepseek-v4.1-flash` (`thinking=high`). Validate Stage 2 (P1) and Stage 3 (P2) across provider families and caching architectures:

| Model                              | Provider / Cache Architecture        | Thinking          | Suite                     | Purpose                                                                                      |
| ---------------------------------- | ------------------------------------ | ----------------- | ------------------------- | -------------------------------------------------------------------------------------------- |
| `opencode-go/deepseek-v4.1-flash`  | Prefix-hash KV cache                 | `high` & `medium` | Tier 1 (5t) + Tier 2 (3t) | Primary fast iteration & headline parity vs Pi `1.10.0`                                      |
| `anthropic/claude-sonnet-4-6`      | Explicit `cache_control` breakpoints | `medium` / `high` | Tier 1 (3t) + Tier 2 (3t) | Validates `<volatile_memory>` cache-breakpoint ordering & `cacheWrite`/`cacheRead` economics |
| `openai/gpt-5.4` (or Codex)        | Automatic prefix caching             | `medium`          | Tier 1 (3t) + Tier 2 (3t) | Validates OpenAI tool-call parallelism & `edit_file` `edits[]` adherence                     |
| `opencode-go/qwen3.8-max`          | Prefix-hash KV cache                 | `high`            | Tier 1 (3t)               | Validates Pi `1.10`'s `<model>` grounding (`#12969`) & non-DeepSeek reasoning stability      |
| `opencode-go/glm-5.4` or `kimi-k3` | OpenAI-compatible                    | `high`            | Tier 1 (3t)               | Checks prompt/schema sensitivity on alternative open-weights models                          |

### 3.4 Regression Gates & Required Repo Verification

No optimization PR may merge unless **all four gates** pass:

1. **Correctness Gate (Benchmark)**:
   - Tier 1 pass rate = `100%` (zero regressions on any trial).
   - Tier 2 pass rate ≥ baseline (no drop > `0` tasks on paired comparison; prompt trimming must never trade accuracy for tokens).
   - Genuine harness/tool errors = `0` across all trials.
2. **Efficiency Gate (Statistical)**:
   - Paired per-task comparison (`server.mjs compare`) shows statistically significant improvement (`p < 0.05` via Wilcoxon signed-rank or paired-t on Tier 1) with no individual task regressing > `+10%` tokens or wall time without an explicit documented reason.
3. **Product & Security Gate (Aiden Repo Suites)**:
   - `npm run verify:static` (`test:ci-policy`, `format:check`, `type-check`, `type-check:e2e`, `lint`, `check:aiden-rules`)
   - `npm run test:cli` (includes `bundle`, `runtime`, `extensions`, `parity`, `daemon-turns`, `workspace-folder-missing`)
   - `npm run test:compaction` (includes `prompt-prefix-stability`, `prompt-cache-breakpoints`, `chat-prompt-assembly`, `chat-turn-tool-policy`, `pi-agent-runtime-harness`, `pi-codemode`, `pi-upgrade-evaluation`)
   - `npm run test:slash-commands` (includes `on-demand-tools.test.ts`), `npm run test:todo`, `npm run test:advisor`, `npm run test:tool-approval-card`, and `tsx --test main/services/coding-tools.test.ts`
   - For P1.5 (Pi `1.10.0+` upgrade): additionally run `npm run test:bots` and `npm run test:compaction:evaluate`.
4. **Desktop Parity Gate**:
   - Confirm Desktop Ask-mode approvals (`test:tool-approval-card`), `.env`/credential read blocks (`coding-tools.test.ts`, `cliWorkspaceCodingTools`), `aiden-subagent-file-mutator` symlink-race tests (`test:subagent-file-mutator:native`), and on-demand loading of `todo`/`advisor`/`render_ui`/`web_search`/`memory` all pass without regressions.
