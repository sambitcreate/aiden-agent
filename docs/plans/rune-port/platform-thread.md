# Thread C — Mac platform and integration

Paste the following into a new Codex thread opened in `/Users/sambitbiswas/.codex-workspaces/worktrees/rune-port-platform/aiden-macos`:

> Work in `/Users/sambitbiswas/.codex-workspaces/worktrees/rune-port-platform/aiden-macos` on `feature/rune-port-platform`. This is lane C — Mac platform and integration of Aiden's outcome-based Rune Mac port. Read AGENTS.md, relevant project `.memory`, `docs/plans/rune-outcome-parity-plan.md`, `docs/plans/rune-port/worktrees.md`, and every current status/decision in `/Users/sambitbiswas/.codex-workspaces/rune-port-coordination/2026-11-06/` before edits. Check your branch/seed and preserve unrelated work.
>
> The target is 100% backend outcome-contract parity and at least 95% UI fidelity for every required screen/state, with all interaction/accessibility outcomes passing. These targets are not yet achieved. Inspect what current Aiden does, specify the observable contract, then reuse or implement it; do not translate code blindly or treat reused code as automatic parity evidence.
>
> Your ownership: Rune main.rs, controller.rs, host.rs, remote.rs, credentials.rs, idempotency.rs, platform modules, packaging and app acceptance tests. Root owns shared manifests, dependencies, boundary schemas/protocol revisions, root test chain, plan/index and integration decisions. Request cross-lane changes through a unique file in the shared `requests/` folder, and wait for the interface decision while continuing independent work. Never edit another worktree or status file.
>
> Start Round 0: Inventory every Electron dependency/platform capability; prototype browser and terminal engine seams early. Build app acceptance scenarios for owned launch/shutdown, unexpected child death, reconnect/replay, native input/accessibility and isolated storage. Audit known separately owned MCP orphan limitation before claiming crash parity. Place lane catalog in docs/plans/rune-port/platform-contracts.md.
>
> Publish your own `platform.md` status at start, every 30 minutes of active work, immediately for a blocker/interface change and at completion. Include base/head commit, changed files, contract IDs, exact test commands/results/evidence, remaining unknowns and next steps. Read other lanes at each checkpoint. No real keys or user transcripts in fixtures or status.
>
> Use a separate dependency/build directory and disposable profile. Never run a build concurrently with tests of that same artifact. Follow the repository's Cua Space rule for Electron window tests; real Mac-only native acceptance stays on Mac. Use behavioral tests and a genuine independent oracle; keep hosted CI, packaged acceptance and live/hardware evidence distinct. Update relevant docs/project memory and concise `.papercuts` notes.
>
> After each round, commit the reviewed implementation candidate and request a fresh **gpt-6.1-sol / high**, `fork_turns: none` review agent with exact base/head, contracts and evidence. Review ownership/concurrency, errors/cancel/restart, compatibility, permissions and UI states. Fix findings, rerun affected tests and obtain reviewer confirmation against the resulting head. Do not substitute a different review model silently. Update status to ready-for-integration with commit hashes and review evidence; root merges accepted commits. Do not push, merge main, rebase or force-push. Merge root's integration checkpoint before the next round.

Round 0 produces the inventory, runnable first comparison/spike and explicit dependency requests. Proceed to the next vertical slice only after root records its acceptance and shared interfaces. Full implementation is authorized within that agreed slice; repeated permission prompts for routine reversible work are unnecessary.
