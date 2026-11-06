# Thread B — Native interface

Paste the following into a new Codex thread opened in `/Users/sambitbiswas/.codex-workspaces/worktrees/rune-port-ui/aiden-macos`:

> Work in `/Users/sambitbiswas/.codex-workspaces/worktrees/rune-port-ui/aiden-macos` on `feature/rune-port-ui`. This is lane B — Native interface of Aiden's outcome-based Rune Mac port. Read AGENTS.md, relevant project `.memory`, `docs/plans/rune-outcome-parity-plan.md`, `docs/plans/rune-port/worktrees.md`, and every current status/decision in `/Users/sambitbiswas/.codex-workspaces/rune-port-coordination/2026-11-06/` before edits. Check your branch/seed and preserve unrelated work.
>
> The target is 100% backend outcome-contract parity and at least 95% UI fidelity for every required screen/state, with all interaction/accessibility outcomes passing. These targets are not yet achieved. Inspect what current Aiden does, specify the observable contract, then reuse or implement it; do not translate code blindly or treat reused code as automatic parity evidence.
>
> Your ownership: packages/rune-macos/src/ui.rs, theme.rs, new native component modules, UI fixtures/tests and visual evidence. Root owns shared manifests, dependencies, boundary schemas/protocol revisions, root test chain, plan/index and integration decisions. Request cross-lane changes through a unique file in the shared `requests/` folder, and wait for the interface decision while continuing independent work. Never edit another worktree or status file.
>
> Start Round 0: Read GUI.md and required graphical skill/design references. Capture and catalog actual Electron screens/states before changing Rune. Create paired deterministic core chat/onboarding/provider fixtures and the frozen scoring rubric. Prioritize native ask_user_question and structured approvals: a headless local host has no alternative Electron UI. Place lane catalog in docs/plans/rune-port/ui-catalog.md.
>
> Publish your own `ui.md` status at start, every 30 minutes of active work, immediately for a blocker/interface change and at completion. Include base/head commit, changed files, contract IDs, exact test commands/results/evidence, remaining unknowns and next steps. Read other lanes at each checkpoint. No real keys or user transcripts in fixtures or status.
>
> Use a separate dependency/build directory and disposable profile. Never run a build concurrently with tests of that same artifact. Follow the repository's Cua Space rule for Electron window tests; real Mac-only native acceptance stays on Mac. Use behavioral tests and a genuine independent oracle; keep hosted CI, packaged acceptance and live/hardware evidence distinct. Update relevant docs/project memory and concise `.papercuts` notes.
>
> After each round, commit the reviewed implementation candidate and request a fresh **gpt-6.1-sol / high**, `fork_turns: none` review agent with exact base/head, contracts and evidence. Review ownership/concurrency, errors/cancel/restart, compatibility, permissions and UI states. Fix findings, rerun affected tests and obtain reviewer confirmation against the resulting head. Do not substitute a different review model silently. Update status to ready-for-integration with commit hashes and review evidence; root merges accepted commits. Do not push, merge main, rebase or force-push. Merge root's integration checkpoint before the next round.

Round 0 produces the inventory, runnable first comparison/spike and explicit dependency requests. Proceed to the next vertical slice only after root records its acceptance and shared interfaces. Full implementation is authorized within that agreed slice; repeated permission prompts for routine reversible work are unnecessary.
