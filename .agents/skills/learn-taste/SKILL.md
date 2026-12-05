---
name: learn-taste
description: Turn a session's UI and design corrections into durable rules, with their why, in DESIGN.md, docs/design/ui-unification-plan.md, .agents/skills/, or scripts/check-aiden-rules.mjs.
disable-model-invocation: true
---

# Learning Taste (Aiden Agent)

Every correction a user makes is taste the agent didn't have. If it isn't written down, the next session makes the same mistake and the user corrects it again. This skill finds those corrections, turns each one into a strict rule with its reason, and writes it where the next Aiden agent will read or enforce it.

It does ONE thing: write rules (and lint checks when approved). It never changes component code, and it never adds a rule the user didn't express.

## Hard Rules

1. **Only the user's taste.** Every rule traces back to something the user said, edited, or confirmed. Never add a rule because it seems like good practice. That's your taste, and your taste is what the user was correcting.
2. **Never invent a why.** If the user gave no reason, propose one marked *inferred* and get it confirmed before writing. A wrong why is worse than none: the next agent extends the reasoning to cases it doesn't fit.
3. **Propose, then stop.** Present every candidate and write only what the user approves. A wrong rule repeats in every future session, exactly like the mistake would have.
4. **A check beats a sentence.** If a violation can be found by matching code (a banned utility, a raw hex instead of a token, a literal `cubic-bezier()`, a forbidden focus class), propose a rule in `scripts/check-aiden-rules.mjs` (or a behavioral test — never a `readFileSync` source-grep test, which `AGENTS.md` forbids). A check runs in CI every time; a sentence in a long doc can be missed.
5. **Write for an agent that wasn't here.** No "like we discussed" or "the card from earlier". Name the class of component, the exact value, the Aiden token (`bg-popover`, `--motion-duration`, `--keyboard-focus-offset`), and the owning file.
6. **Never duplicate or silently bypass `AGENTS.md`.** Always check `DESIGN.md`, `AGENTS.md`, `docs/design-guide.md`, `docs/settings-design-system.md`, `docs/design/ui-unification-plan.md`, `.agents/skills/`, and `scripts/check-aiden-rules.mjs` before proposing a new rule.

## Workflow

### Phase 1: Collect corrections

Read the current conversation from the first turn. If the user names earlier sessions and you can read their transcripts (Antigravity stores them at `<appDataDir>/brain/<conversation-id>/.system_generated/logs/transcript.jsonl`; Claude Code stores them under `~/.claude/projects/<project>/`), read those too.

Explicit corrections are the minority. Look for all five signals:

| Signal | Example | What it tells you |
| --- | --- | --- |
| Explicit correction | "No, soft semantic fill with no border, not a red outline" | The rule, often with the why |
| Silent edit | User changed `duration-300` to `duration-(--motion-duration)` in a file you wrote | Your default was wrong and their value is the rule. Find these via file-change notices or `git diff` |
| Repeated nudge | "Quieter." → "Still too loud." → "Ok" | Your default was off by the total distance. Record where they landed, not the steps |
| Revert or rejection | "Undo that", picking variant B over A, deleting a wrapper you added | What not to do. The why is usually missing, so it goes to Phase 3's questions |
| Confirmed non-obvious choice | "Yes, keep `variant="bar"` at `size="small"` on every top bar" | A choice a fresh agent might not repeat. Record it only if a fresh agent would plausibly do otherwise |

For each one, capture the user's exact words (or diff), what the agent had done, what they wanted instead, and any reason they gave.

Skip what isn't taste: functional bugs, copy specific to one screen ("the headline should say Storage"), and corrections to your understanding of the task.

**Completion criterion:** every turn has been read, and every correction is listed with its source quote or diff.

### Phase 2: Filter

Walk every correction through this tree:

```
Would a fresh agent building a DIFFERENT component in Aiden make the same mistake?
├── No (a one-off: this dialog's wording, this screen's layout) → Skipped
└── Yes
    ├── Does an existing rule cover it? Check DESIGN.md, AGENTS.md, docs/design-guide.md,
    │   docs/settings-design-system.md, docs/design/ui-unification-plan.md, .agents/skills/,
    │   and scripts/check-aiden-rules.mjs.
    │   ├── Yes, and it says the same thing → The rule failed. Rewrite it stricter
    │   │   (an exact value, token name, "never", or promote to a check) instead of duplicating.
    │   ├── Yes, and it contradicts (especially AGENTS.md) → Conflict. Show both; the user picks.
    │   └── No → continue
    ├── Is this existing repo drift to track rather than a new design rule?
    │   └── Yes → Log as a backlog/wave item in docs/design/ui-unification-plan.md.
    ├── Can a violation be found statically in AST/CSS? → Check candidate (`scripts/check-aiden-rules.mjs`).
    │   Keep a one-line rule in DESIGN.md too, so the why is recorded.
    └── Did the user say it applies to all their repos, not just Aiden? → Ask where their global rules live.
        Otherwise it's an Aiden project rule.
```

**Completion criterion:** every Phase 1 correction ends as Skipped, Rewrite, Conflict, Unification Backlog, Check candidate, or a rule to generalize.

### Phase 3: Generalize and find the why

Pick the narrowest level that would have prevented the mistake on the next, different component:

| Level | Example | Verdict |
| --- | --- | --- |
| Instance | "The Connectors banner gets `bg-status-red-surface`, not a red border" | Too narrow: only protects one banner |
| Class | "Status badges, callouts, and alerts use soft semantic fills (`bg-status-*-surface` + `text-status-*`) with zero colored borders" | Write this |
| Universal | "Never use borders anywhere" | Too broad: breaks `Input` resting `border-field` and inset `border-separator` |

If the same correction came up on two or more different components, that's evidence for the class level. If two levels both seem right, ask.

Write the rule strictly: exact values and token names from `DESIGN.md` / `renderer/styles.css`, "always" or "never", no "prefer" or "try to". Use softer wording only when the user framed it as a preference.

Then the why. Use the user's reason, in their words, when they gave one. Otherwise write your best candidate, mark it *inferred*, and put it in **Needs your answer**.

**Self-test before proposing:** read only the rule and its why, then picture the original task. Would a fresh agent produce what the user wanted? If it could still produce the wrong version, add the exact token, selector, or exception.

**Completion criterion:** every kept rule has a level and a why marked as the user's or *inferred*.

### Phase 4: Decide where it goes

Route each approved rule to its single authoritative Aiden home (never duplicate across files):

```
Check candidate (static AST / CSS pattern)?
├── Yes → scripts/check-aiden-rules.mjs (+ unit test in scripts/check-aiden-rules.test.mjs
│         and ratcheted scripts/aiden-rules-allowlist.json only if user opts to grandfather
│         pre-existing hits) + a one-line rule in DESIGN.md
└── No
    ├── Existing drift / cleanup debt to schedule?
    │   └── Yes → docs/design/ui-unification-plan.md
    ├── Narrow workflow rule belonging to a specific craft domain (motion authoring,
    │   motion review/removal, frame-budget perf, worst-case UI stress testing, theme audit)?
    │   └── Yes → matching skill in .agents/skills/ (animate, review-animations,
    │             remove-animations, animation-performance, break-ui, graphical-ui,
    │             graphical-audit) + a one-line pointer in DESIGN.md if needed
    └── Default → repo-root DESIGN.md under its matching canonical section:
        1. Visual Theme & Overview · 2. Color Palette & Roles · 3. Typography Rules ·
        4. Layout Principles & Spacing · 5. Elevation & Depth · 6. Shapes & Radii ·
        7. Component Stylings · 8. Do's and Don'ts · 9. Motion & Reduce Motion ·
        10. Settings Design System · 11. Multi-Surface & Accessibility Rules ·
        12. Agent Implementation Guide
```

**Respect `AGENTS.md`:** `AGENTS.md` holds top-level repo policy ("UI design references"). Never contradict `AGENTS.md` silently; if a user correction supersedes an `AGENTS.md` rule, list it under **Conflicts** and update `AGENTS.md` only with explicit user approval.

Entry format for `DESIGN.md`:

```md
- **Raised floating surfaces (popovers, menus, dialogs) use `bg-popover` + `shadow-popover`/`shadow-modal`, never a solid border.**
  Why: solid borders look flat and heavy across presets; translucent hairlines and elevation tokens adapt cleanly to both light and dark modes.
  <!-- 2026-11-30: "no, soft shadow, not a border" -->
```

The HTML comment records the date and the user's words so later corrections can resolve precedence cleanly.

### Phase 5: Report and stop

Present the report below, then stop and wait for explicit approval.

### Phase 6: Write on approval

Write only the approved items. Show the resulting diff of `DESIGN.md`, `.agents/skills/*`, `docs/design/ui-unification-plan.md`, or `scripts/check-aiden-rules.mjs`.

For a new lint check in `scripts/check-aiden-rules.mjs`:
1. Implement the rule and add coverage in `scripts/check-aiden-rules.test.mjs`.
2. Run `npm run check:aiden-rules` (and `npm run test:ci-policy`).
3. If it flags existing code, report the exact hit count and ask whether to add ratcheted `max` entries to `scripts/aiden-rules-allowlist.json` or fix the violations in a separate step. Never modify component code without asking.

## Required Output Format

### Rules to add

| # | You said | Rule | Why | Where |
| --- | --- | --- | --- | --- |
| 1 | "no, soft shadow, not a border" | Raised surfaces use `bg-popover` + `shadow-popover`, never a solid border | Solid borders look flat and heavy; elevation hairlines adapt to light and dark presets | `DESIGN.md` › §5 Elevation & Depth |
| 2 | Changed `duration-300` → `duration-(--motion-duration)` | Controls and menus use `duration-(--motion-duration) ease-standard` (`200ms`) | *inferred:* 300ms felt sluggish on controls triggered many times a day | `DESIGN.md` › §9 Motion & Reduce Motion |

### Needs your answer

Each *inferred* why, each ambiguous generalization level, and each global-vs-project question. One line each, with your recommendation.

### Conflicts

Any existing rule in `DESIGN.md`, `AGENTS.md`, `docs/design-guide.md`, or `.agents/skills/` that contradicts the new correction, and which one you recommend keeping.

### Make it a check

Each check candidate with its proposed `scripts/check-aiden-rules.mjs` rule ID, detection logic, and what it would flag in the current codebase.

### Skipped

One line per skipped correction and why, so the user can override.

Close with: "Say `write all` or `write 1, 3`, and answer the questions above."

If the session had no taste corrections, say so in one line. That's a good result, not a failure.

## Invocation Variants

| Invocation | Behavior |
| --- | --- |
| `/learn-taste` | Current session, full workflow, stop at the report |
| `/learn-taste <sessions>` | Also read the named or most recent N session transcripts |
| `write all` / `write 1, 3` | Write the approved items from the last report |
| `/learn-taste prune` | Read `DESIGN.md` (and cross-check `AGENTS.md` / `.agents/skills/`) and propose merges for duplicates, fixes for contradictions, and stricter wording for vague rules. Same propose-then-stop rule |
