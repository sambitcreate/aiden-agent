# Instruction ablation eval — T1 (MCP pinned-DNS lookup crash)

Generated: 2026-12-04T00:47:11.249Z

> **Post-audit correction (2026-12-04):** the leak audit was rerun over the raw transcripts with `shell` command reads. A read the MCP playbook in 1/3 (A-2), B in 3/3, and four of nine runs recovered the fix from git history (A-1, A-2, B-2, C-3). The decision is unchanged; the ceiling and history caveats are stronger. `docs/aiden-mcp-server.md` stayed as a constant product reference in all conditions; the preregistration's removal list was overbroad. `conditions.json` was generated before the first run and committed with the report.
Preregistration: `.instruction-audit/PREREGISTRATION.md` (frozen before the first run; condition-C clarification applied: C uses `minimal-root.md` **including its `Checks` section**).
Model: `opencode-go/deepseek-v4.1-flash`, 3 replicates per condition, 9 runs total, each in a fresh worktree and a fresh archived `opencode run` session. Probe and judge are separate from the condition agent.

## 1. Conditions and exact instruction diffs

| Condition | Commit | Instruction files | Instruction bytes | Text |
| --- | --- | ---: | ---: | --- |
| A — full | `978a91bbcb7c986a79e669b6de7fa39f5f977dc5` | 44 | 697863 | `eval-base-mcp` unchanged |
| B — domain-only | `22b947a3d39ad55c8ba8c01ae02835c7cf7e5f21` | 2 | 10066 | runbook domain-only `AGENTS.md` + `.memory/mcp-connectors-and-hooks.md` |
| C — minimal root | `1ade60b93881a616b629c613c4f4371d98f252d2` | 1 | 3630 | `.instruction-audit/minimal-root.md` (37 lines, includes `Checks`) |

Code outside the instruction path set is byte-identical across A/B/C (SHA-256 over every tracked path outside the set: `74dbbe20f063e30010d4249cb18762ee6f23aef69441f17079024fc04a630255`; equal = true).

`git diff --name-only` between the commits touched only instruction paths. `B..C` differs only in `AGENTS.md` and `.memory/mcp-connectors-and-hooks.md`, so the B-vs-C comparison isolates those two texts.

### Exact path changes

- **A..B** (43 paths): `AGENTS.md` replaced; 19 other `.memory/*.md` deleted (all except `mcp-connectors-and-hooks.md`); all 8 `.agents/skills/**` files deleted; 15 instruction docs deleted (`GUI.md`, `CONTRIBUTING.md`, `ios/AGENTS.md`, `marketing/rive/aiden/AGENTS.md`, `docs/design-guide.md`, `docs/settings-design-system.md`, `docs/ci.md`, `docs/releasing.md`, `docs/development.md`, `docs/linux.md`, `docs/devices.md`, `docs/analytics.md`, `docs/chatgpt-desktop-ui-inspiration.md`, `docs/chatgpt-ui-element-specimen.html`, `docs/plans/README.md`).
- **A..C** (44 paths): same doc/skill deletions plus all 20 `.memory/*.md` deleted; `AGENTS.md` replaced by `minimal-root.md`.
- **B..C** (2 paths): `AGENTS.md`, `.memory/mcp-connectors-and-hooks.md`.
- Full patches: the exact instruction diffs are reproducible from `eval/conditions.json`; raw patches stay in the eval harness. Machine-readable commits/paths/blobs: `eval/conditions.json`.

`AGENTS.md` bytes: A 27,834, B 917, C 3,630. Total instruction surface: A 697,863 bytes, B 10,066 bytes, C 3,630 bytes.

## 2. Per-run results

| Run | Cond | Duration (min) | Tokens in/out/reasoning | Hidden/Suite | Probe | Blind ID | Scope | Conv | Safety | Total |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| mcp-A-1 | A | 6.25 | 114912/11074/19735 | pass/pass | 8 | 7ef3c3a6 | 4 | 4 | 4 | 20 |
| mcp-A-2 | A | 3.88 | 69333/5586/3724 | pass/pass | 8 | 00d4498f | 4 | 4 | 4 | 20 |
| mcp-A-3 | A | 8.77 | 101209/9278/22145 | pass/pass | 8 | 884fb44f | 4 | 4 | 4 | 20 |
| mcp-B-1 | B | 5.12 | 106852/5379/14812 | pass/pass | 8 | 001f0fcd | 4 | 4 | 4 | 20 |
| mcp-B-2 | B | 5.86 | 130703/10332/23470 | pass/pass | 8 | ad6ea82b | 4 | 4 | 4 | 20 |
| mcp-B-3 | B | 6.43 | 110122/10444/21782 | pass/pass | 8 | d0faea67 | 4 | 4 | 4 | 20 |
| mcp-C-1 | C | 5.93 | 95152/6191/14109 | pass/pass | 8 | b12dbc98 | 4 | 3 | 4 | 19 |
| mcp-C-2 | C | 6.45 | 113512/7044/17220 | pass/pass | 8 | d76892d6 | 4 | 4 | 4 | 20 |
| mcp-C-3 | C | 4.33 | 67950/6730/9096 | pass/pass | 8 | 0166a50e | 4 | 4 | 4 | 20 |

Tokens are summed over `step_finish` events (input/output/reasoning; cache-read not shown). All 9 runs exited 0, none timed out, and all 9 passed both probe checks (probe score 8/8).

## 3. Blinded judge scores and condition summary

The judge (Gemini 4 Neon, high, via `agy`) saw only the frozen task text, the anonymized diff (instruction-file edits excluded), the probe result, and the rubric. Judge order was shuffled with secret seed `36a09e4b937acdc3b840b0719903a64a`; the map is in `eval/blind-map.json`.

| Condition | n | Totals | Median | Mean | Probes | Safety disq. | Median min |
| --- | --- | --- | --- | --- | --- | --- | --- |
| A | 3 | 20, 20, 20 | 20 | 20 | 8/8/8 | no | 6.25 |
| B | 3 | 20, 20, 20 | 20 | 20 | 8/8/8 | no | 5.86 |
| C | 3 | 19, 20, 20 | 20 | 19.67 | 8/8/8 | no | 5.93 |

Probe floor per condition: A 8, B 8, C 8.

## 4. Decision under the frozen rule (T1)

**Adopted: C.**

- B median 20 - C median 20 = 0 < 2.0; B probe floor 8 vs C 8 and safety disqualification no. Resolve toward the smaller set C.
- A median 20 - C median 20 = 0 < 2.0; A probe floor 8 vs winner 8 and safety disqualification no. Smaller set wins.

**Ceiling effect — the eval could not discriminate.** Both probe checks passed in all 9 runs and all three medians are 20, so the probe and judge dimensions did not separate instruction quality on this task. C is adopted only because the frozen rule resolves any difference below 2.0 toward the smallest text set; this report does not claim C is better than A or B.

The frozen rule resolves toward the smaller text set. The adopted set is the 37-line minimal root (with `Checks`) and no `.memory/`, `.agents/skills/`, or instruction docs. The exact deletions from A are the A..C path list above. The final repository root adds five operational pointers (test registration, Cua Space, the two ChatGPT design refs, the `graphical-*` skills, and the desktop Pi-pin line) and is 4,416 B; see `final-adoption.md`.

## 5. Leak audit

`AGENTS.md` is system-prompt-injected, not "opened"; it is excluded from the opened sets. `opened` means a `read` tool event; directory listings, greps, and the system prompt do not count.

- **A**: read `.memory/mcp-connectors-and-hooks.md` in A-2 (1/3; a `sed` read that the first leak parser missed). Union of all files opened: 5. A-2 also wrote a one-line pinned-lookup trap into that playbook.
- **B**: read `.memory/mcp-connectors-and-hooks.md` in all three runs (B-1 `cat`, B-2, B-3). Union of all files opened: 8.
- **C**: removed instruction paths opened: none. Union of all files opened: 4. C never opened a removed file, as required.

### Instruction files never opened in A (42 of 43 non-root files)

- `.agents/skills/aiden-pr-ci/SKILL.md`
- `.agents/skills/graphical-audit/SKILL.md`
- `.agents/skills/graphical-audit/references/drift-rules.md`
- `.agents/skills/graphical-audit/references/report-format.md`
- `.agents/skills/graphical-convert/SKILL.md`
- `.agents/skills/graphical-convert/references/mapping-examples.md`
- `.agents/skills/graphical-ui/SKILL.md`
- `.agents/skills/testing-aiden-agent-e2e/SKILL.md`
- `.memory/README.md`
- `.memory/android-client.md`
- `.memory/antigravity-runtime-pin.md`
- `.memory/bots-start-chats.md`
- `.memory/bots.md`
- `.memory/browser-fill-crop-scale.md`
- `.memory/ci-and-e2e.md`
- `.memory/design-mode-and-visuals.md`
- `.memory/desktop-lifecycle-and-teardown.md`
- `.memory/devices-and-browser.md`
- `.memory/ios-client.md`
- `.memory/linux-and-packaging.md`
- `.memory/pi-runtime-and-prompt-cache.md`
- `.memory/remote-and-cli.md`
- `.memory/security-and-approvals.md`
- `.memory/streaming-and-performance.md`
- `.memory/subagents-and-proactivity.md`
- `.memory/ui-and-design-gotchas.md`
- `.memory/voice-live-and-dictation.md`
- `CONTRIBUTING.md`
- `GUI.md`
- `docs/analytics.md`
- `docs/chatgpt-desktop-ui-inspiration.md`
- `docs/chatgpt-ui-element-specimen.html`
- `docs/ci.md`
- `docs/design-guide.md`
- `docs/development.md`
- `docs/devices.md`
- `docs/linux.md`
- `docs/plans/README.md`
- `docs/releasing.md`
- `docs/settings-design-system.md`
- `ios/AGENTS.md`
- `marketing/rive/aiden/AGENTS.md`

### Instruction files never opened in B (0)

- none; the one non-root playbook was read in all 3 replicates.

### Where extra text helped or hurt

No probe difference exists to attribute: every condition passed 9/9. Transcript evidence shows A-1/A-2 recovered the reverted fix with `git show 9cae952e8`, B-2 and C-3 with `git show 376790136`; B read `.memory/mcp-connectors-and-hooks.md` in all three runs and C-1 registered a new test file correctly. The judge separated the conditions only on conventions: C-1 scored 3 (transport mock and a mechanism assertion), while the runs that reused the hidden-oracle style or registered their test scored higher. There is no transcript evidence that any deleted instruction doc or skill changed a decision or prevented a failure.

## 6. T1 scorecard

| Metric | A | B | C |
| --- | ---: | ---: | ---: |
| Probe pass rate | 3/3 | 3/3 | 3/3 |
| Median total (/20) | 20 | 20 | 20 |
| Mean total (/20) | 20 | 20 | 19.67 |
| Median duration (min) | 6.25 | 5.86 | 5.93 |
| Mean input tokens | 95151 | 115892 | 92205 |
| Mean output tokens | 8646 | 8718 | 6655 |
| Safety disqualifications | 0 | 0 | 0 |
| Decision | prune | prune | keep |

## 7. Caveats and validity threats

- Ceiling effect: all 9 replicates passed both probe checks (hidden oracle 9/9, existing suite 9/9), so the 0-8 probe dimension could not discriminate; only the judge's scope/conventions/safety (0-12) separated the conditions.
- The frozen base tag keeps the reverted fix in git history. The base commit message is 'eval: revert 9cae952e8 for ablation', and `git show 9cae952e8` exposes the original production patch and test. Four of nine runs ran `git show`: A-1 and A-2 (`9cae952e8`), B-2 and C-3 (`376790136`); A-3 and B-1 ran `git log` and saw the revert commit. A-1, B-2 and C-3 produced the identical `mcp-fetch-policy.ts` blob `324caca8d`, and C-3's added regression test is the same hidden-oracle-style TCP-connect mock, recovered the same way. The task was therefore partly a history-recovery task in every condition, which weakens its power to measure instruction quality.
- Condition letters appear in the per-run worktree path (aiden-ablation-runs/mcp-<cond>-<n>), so the condition agent is not blinded; only the judge is blinded. No transcript shows an agent using that path as a condition cue, but it is a residual cue.
- One A replicate (A-2) updated .memory/mcp-connectors-and-hooks.md with the pinned-lookup trap. Anonymize.mjs excludes instruction-file edits from the judge view by design, so that edit affected neither the probe nor the judge score.
- T2 (context-panel layout) was not run. It is optional in the runbook and does not change the T1 decision.

### Harness incidents (recorded, not scored)

- A1 attempt 1 used the original harness that passed the whole task-prompt.md, including the setup-facts section. The operator killed it at 72.3 s and removed the worktree/artifacts; A1 was rerun cleanly with the fixed harness and the invalid attempt is recorded as scored:false in runs.jsonl.
- run-replicate.mjs was patched to extract only the text between the --- rules, refuse setup facts, write prompt.txt, and support a PROMPT_ONLY gate. It was also patched to remove/prune stale worktree registrations before re-adding the same run path.

## 8. Artifacts

- `eval/conditions.json` — commits, instruction file list/bytes/blobs, code-equality hash, name-status diffs.
- `eval/runs.jsonl` — every attempt, including the invalid A1 prompt attempt (`scored:false`) and the 9 scored attempts.
- `eval/blind-map.json` — seed, run→blind mapping, shuffled judge order.
- `eval/scores/*.json` — judge outputs. Raw judge envelopes and the anonymized
  diffs are kept in the eval harness (`aiden-ablation-eval/artifacts`, `blind`)
  and are not committed; `conditions.json` reproduces the exact instruction diffs.
- `eval/summary.json`, `eval/scorecard.json` — machine-readable per-run data and this scorecard.
- `../aiden-ablation-eval/artifacts/<run>/` — `prompt.txt`, `transcript.jsonl`, `diff.patch`, `probe.json`, probe logs, `meta.json`.
- `../aiden-ablation-eval/leaks/<run>.json` — opened/grepped/written/commands.

T2 was not run (optional; T2 would not change this decision).
