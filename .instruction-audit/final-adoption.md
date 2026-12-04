# Final adoption — post-eval note

The frozen rule selected C (minimal root) because all three medians were 20 and
B − C = A − C = 0 < 2.0. The eval was ceilinged: all 9 runs passed both probes,
A opened 0 of 43 non-root instruction files, and the fix was recoverable from the
reverted commit in git history in every condition.

## What was adopted

- **Always-on root:** C (`minimal-root.md`, 3,630 B) plus five operational pointers
  that the MCP task did not exercise but the inventory lists as judgment or a
  non-obvious runbook: register new tests (`test:ci-policy`), Cua Space E2E on a
  Mac, the two ChatGPT design references, the `graphical-*` skills, and the
  desktop Pi-pin line. Final `AGENTS.md` is 4,416 B / 37 lines, down from 27,834 B.
- **On-demand corpus retained:** `.memory/`, `.agents/skills/`, and the instruction
  docs are not part of the always-on prompt. A opened the MCP playbook in 1/3 runs (A-2); B opened it 3/3 and still tied C. They cost nothing when
  irrelevant and the inventory classifies 79% of their bytes as irreducible traps.
  Deleting them wholesale would be an untested change that removes security and
  runbook knowledge, not prompt bloat. The 62.7 KB of enforced/duplicated prose
  already deleted at the claim level stays deleted.
- **Checks added:** `scripts/docs-contract.test.mjs`,
  `main/services/analytics/analytics-docs.test.ts`, exact Pi-pin and no-vendored-CLI
  assertions, and the renderer analytics SDK/replay ban.

## Deliberate deviation

The eval's exact C file set is reproducible from `eval/conditions.json`; applying
its A..C file deletions literally would delete `docs/ci.md`, `docs/releasing.md`,
`ios/AGENTS.md`, every `.memory` playbook, and every skill on the strength of one
ceilinged task. The frozen rule is applied to the always-on root (the text that is
injected into every prompt); the on-demand corpus is retained and remains available
to the domains that need it. The audit should treat this as the one place the
literal condition-C file removal was not applied.
