# Frozen task prompt — T2 (Context panel layout)

Used verbatim if T2 runs. Do not edit after its first run.

---

The Context panel (`ContextBreakdown` with `layout="panel"`) currently lays its
context-window tile grid out beside the headline and category list in a narrow
two-column arrangement with 10 columns. The Quick View card already uses a
full-width 20-column strip. Make the panel use the same full-width 20-column strip,
ordered headline, then tile grid, then the "each tile is..." caption, then the
category list. Keep the card layout unchanged. Do not change unrelated UI, tokens,
or behavior. Update the component's tests so the panel order and column count are
covered. Run the focused renderer test before finishing. Do not commit.

---

## Task setup facts (not shown to the agent)

- Base: `origin/main` at `12ef1018a` with merge `b59567e1d` reverted in full.
- Hidden oracle: the fixed `renderer/components/context-breakdown.test.tsx` from
  `b59567e1d`, copied over the base file at grading time (25 tests; 24 pass on base,
  the layout test fails; all 25 pass on the fix).
- Model: `opencode-go/deepseek-v4.1-flash`; 20-minute timeout; fresh worktree.
