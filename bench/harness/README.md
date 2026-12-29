# Harness Bench

Compares coding-agent **harnesses** (tools, system prompt, loop) on the same model and tasks:

| id                                   | What runs                                                                                                                                                                                            |
| ------------------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `aiden`                              | Aiden's CLI daemon turn engine (`packages/cli`: Aiden's pinned Pi core + Aiden coding tools, prompt and extensions), driven by `adapters/aiden-driver.mjs` exactly as `aiden serve` runs a chat turn |
| `pi-pin`                             | Stock pi at Aiden's pinned version (`packages/cli/node_modules`), the baseline Aiden builds on (runs before 2026-12-14 call it `pi-1.8`)                                                             |
| `pi`                                 | Stock pi built from `~/projects/harness-bench-worktrees/pi` (earendil-works/pi `main`)                                                                                                               |
| `opencode`                           | Stock OpenCode from `~/projects/harness-bench-worktrees/opencode` (anomalyco/opencode `dev`), run from source with bun                                                                               |
| `opencode-installed`, `pi-installed` | The binaries on `PATH`                                                                                                                                                                               |

The desktop app's chat harness (`main/services/llm-client.ts` + `PiAgentRuntimeHarness`) needs Electron and is not covered yet; the CLI daemon shares its coding tools (`main/services/coding-tools.ts`).

## Setup

```bash
npm run cli:install && npm run cli:build      # Aiden CLI + parity-test-api bundle
git -C ~/projects/pi worktree add --detach ~/projects/harness-bench-worktrees/pi origin/main
(cd ~/projects/harness-bench-worktrees/pi && npm install && npm run build)
git -C ~/projects/opencode worktree add --detach ~/projects/harness-bench-worktrees/opencode origin/dev
(cd ~/projects/harness-bench-worktrees/opencode && bun install)
```

Credentials: each trial copies only the model's provider entry from `~/.pi/agent/auth.json` (pi, Aiden via its env var) or `~/.local/share/opencode/auth.json` (OpenCode) into a throwaway home that is deleted after the trial. Nothing else from your configs (extensions, plugins, skills, MCP, global AGENTS.md/CLAUDE.md, memory) is loaded, so every harness runs stock.

## Run

```bash
node bench/harness/server.mjs                     # workbench: http://127.0.0.1:4317
node bench/harness/server.mjs run --harnesses aiden,pi-pin,pi,opencode --tasks all --trials 3 --concurrency 6
```

Options: `--model provider/id` (default `opencode-go/deepseek-v4.1-flash`), `--thinking off|minimal|low|medium|high` (OpenCode gets the `#<level>` variant), `--tasks id,id`.

## How a trial works

1. Copy `tasks/<id>/repo` to a fresh temp dir outside any repository and commit it (or run `setup.sh`, which builds its own git history).
2. Launch the harness headlessly with `HOME` and its config dirs pointed at a throwaway home, full tool access and auto-approval.
3. Stream its JSONL into normalized events (`tool_call`, `tool_result`, `text`, `thinking`, `turn` with tokens, `error`).
4. When it exits, save its diff, copy the hidden `tasks/<id>/verify/` files in and run `verify.sh`. Exit 0 passes.

Metrics: pass, wall time, turns (model requests), tool calls by name, tool errors, tokens (input / output incl. reasoning / cache read / cache write). Cost is priced from one table (`lib/pricing.mjs`) for every harness, because OpenCode reports $0 on subscription providers.

Results land in `bench/harness/results/<run>/` (`run.json`, per-trial `events.jsonl`, `raw.jsonl`, `stderr.log`, `diff.patch`).

## Tasks

Tier 1: 12 small tasks (bug fixes, features, refactor, data wrangling, repo exploration, git archaeology, performance, async debugging, shell scripting), each checked by hidden tests. Each task's verifier fails on the unmodified repo. Terminal-Bench 2.x through Harbor (which has `pi` and `opencode` adapters) is the next step for a public, harder suite; it needs Docker running and a Harbor adapter for Aiden.

### Tier 4: Aiden features (`m4-*`)

Tasks where Aiden's additions over stock pi (durable memory, the todo tool) could matter. Three of them are **multi-session**: `task.json` gives `sessions`, a list of prompts. Each session is a fresh agent invocation (a new chat with no history) that shares the workspace and the trial's agent home, so anything carried from one session to the next went through files or the harness's own memory. `timeoutSec` covers all sessions together, and the hidden verifier runs once after the last one.

| Task                    | Sessions | What it measures                                                                                               |
| ----------------------- | -------: | -------------------------------------------------------------------------------------------------------------- |
| `m4-memory-conventions` |        2 | Four house rules stated in chat during an unrelated fix, then applied to a new feature. Score: 6 checks.       |
| `m4-memory-facts`       |        3 | Deploy facts given in chat in session 1, needed in session 3 after an unrelated session 2. Score: 5 facts.     |
| `m4-continue-migration` |        2 | A migration started with three user decisions, one of them invisible in the code, then finished in a new chat. |
| `m4-long-checklist`     |        1 | A 15-requirement CLI build in one prompt, scored per requirement, to measure drift on long multi-step work.    |

These are not neutral: pi has no memory store, so it can only carry facts forward by writing them down (for example in `AGENTS.md`, which it loads on startup). That is the point of the tier: whether Aiden's memory and todo tools turn into finished work.

`reference/` holds a reference solution per task and `reference/check-task.sh <id> [reference/<id>.sh]`, which shows that a task fails untouched and passes with its reference. Runs before 2026-12-14 call the pinned-pi harness `pi-1.8`; it is now `pi-pin`, labelled with the pi version Aiden's CLI actually bundles.

**First run (`2026-12-14T14-06-53-27ze`, 3 trials, `opencode-go/deepseek-v4.1-flash`, thinking high):**

| Task                    | Aiden (score avg) | Pi 1.10.0  | OpenCode 2.5.1 dev |
| ----------------------- | ----------------- | ---------- | ------------------ |
| `m4-memory-facts`       | 2/3 (0.67)        | 0/3 (0)    | 3/3 (1.0)          |
| `m4-memory-conventions` | 0/3 (0.33)        | 0/3 (0.33) | 2/3 (0.78)         |
| `m4-continue-migration` | 0/3 (0.73)        | 1/3 (0.80) | 1/3 (0.80)         |
| `m4-long-checklist`     | 3/3 (1.0)         | 3/3 (1.0)  | 3/3 (1.0)          |
| Total cost              | $0.059            | $0.074     | $0.112             |

OpenCode's dev build has its own file memory (notes under its data dir) and also wrote `AGENTS.md`. Aiden called `remember_fact` for the deploy facts in 2 of 3 trials, and never for the house rules or the "don't touch `src/legacy/`" decision: its tool description says never to store instructions, and both are instructions. The checklist task saturated: all three harnesses met all 15 requirements, so it needs a harder version to show drift.

#### After the memory change (2026-12-14)

Aiden's memory now saves rules and decisions as well as facts (`main/services/memory-context.ts`). The memory tool's description and its `load_tools` catalog line name rules and decisions. A chat that can save memory also gets one line of standing guidance: save stated rules and decisions, and check memory when asked to continue earlier work. Each step was rerun on Aiden alone (3 trials per task):

| Change                                                   | Run                        | Facts | House rules | Migration | Checklist | Total |
| -------------------------------------------------------- | -------------------------- | ----- | ----------- | --------- | --------- | ----- |
| Before                                                   | `2026-12-14T14-06-53-27ze` | 2/3   | 0/3         | 0/3       | 3/3       | 5/12  |
| Tool description only                                    | `2026-12-14T15-29-59-t04i` | 3/3   | 0/3         | 0/3       | 3/3       | 6/12  |
| + catalog line (the model sees only this before loading) | `2026-12-14T15-32-42-7rjd` | 3/3   | 3/3         | 0/3       | 3/3       | 9/12  |
| + standing save/recall guidance                          | `2026-12-14T15-40-25-sutr` | 3/3   | 3/3         | 3/3       | 3/3       | 12/12 |

Tier 1 with the final change (`2026-12-14T15-42-55-s4fc`, 1 trial): 12/12, no `remember_fact` calls, first-turn prompt about 100 tokens larger. The desktop also indexes earlier chats for `recall_memory`; the CLI does not, so on the server the decisions only carry over when they were saved.

Side-by-side rerun with the fix (`2026-12-14T19-13-49-8eh6`, 3 trials each):

| Task                  | Aiden     | Pi 1.10.0 | OpenCode 2.5.1 dev |
| --------------------- | --------- | --------- | ------------------ |
| Facts from chat       | 3/3       | 1/3       | 3/3                |
| House rules           | 3/3       | 0/3       | 0/3                |
| Continue a migration  | 3/3       | 0/3       | 0/3                |
| 15-requirement build  | 3/3       | 3/3       | 3/3                |
| Total                 | **12/12** | 4/12      | 6/12               |
| Cost (all 12 trials)  | $0.051    | $0.043    | $0.072             |
| Median tokens / trial | 44k       | 35k       | 81k                |

OpenCode fell from 9/12 to 6/12: this time it wrote no `AGENTS.md` and recorded no rules or decisions it read back, so its memory depends on the model choosing to use it.
