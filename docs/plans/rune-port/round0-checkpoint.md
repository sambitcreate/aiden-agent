# Rune bounded integration checkpoint — 2026-11-06

The parent owns Mac platform work and integration. Separate GPT-6.1 Sol high threads own backend outcomes and native UI, with independent worktrees and build outputs. This checkpoint combines their first independently reviewed deliverables. **Full Round 0 remains open; it is not 95% UI or 100% backend acceptance.**

## Frozen inputs

| Input | Commit |
| --- | --- |
| Common lane seed | `b8c3a0da1d5a71724908d766acbebfb2b156fc85` |
| Host reviewed deliverable | `228b6cbfb9e9131f240c937e8fb14434256f9ea1` |
| UI reviewed deliverable | `cafecb88f9d9a71db574ebda35d8d97d7f3856ea` |
| Platform reviewed deliverable | `2c399380421e64f71c5ea1e3916f19f647b53614` |
| Platform reviewed implementation | `7d090a20f32ab5f95bbc4946187d314078e11adb` |
| Combined lane merge | `3ceea954b` |
| Original Aiden reference | `bc663001f5efe88e94d26be8d2e7828ed92cfec4` |
| Inspected main | `f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc` |

Main is 360 commits/969 changed files beyond the original reference, including Remote revision 53→59. It has been inspected, not merged. Root coordinates baseline reconciliation; lanes must not merge moving main independently.

## Delivered outcomes and limits

- **Host:** syntax inventories with unresolved candidates explicitly retained; independent synthetic outcome oracle comparing the production daemon and embedded private HTTPS server. Covers authorization ownership, workspace/chat, approval, retry identity, streaming, Stop, restart/history and revocation. This is not an Electron/Rune UI or live-provider comparison. [Contracts](host-contracts.md), [evidence](host-round0-evidence.md), [review](host-round0-review.md).
- **UI:** eight captures each from the native fixture, exact original Electron reference and inspected main, with DOM/ARIA evidence and publication/scoring tools. Production UI is unchanged. The first calibration earns 29.5 points with six unmeasured slots and unknown hard gates; its rubric remains a candidate and acceptance is false. [Catalog](ui-catalog.md), [evidence](ui-round0-evidence.md), [review](ui-round0-review.md).
- **Platform:** source inventory and real policy/helper checks for browser permissions, sign-in origins, host capabilities and terminal helper discovery. A real-fork fixture reproduced inherited recovery-lock contention; explicit unlock now releases the completed transaction while an unrelated child still holds the inherited descriptor. These policy checks do not establish browser-engine or PTY feasibility. [Contracts](platform-contracts.md), [review](platform-round0-review.md).

Each lane received fresh GPT-6.1 Sol high review and corrected its findings before integration. Root adds the UI harness to `npm run test:rune`, preserving the Rust and platform checks. Root integration validation and review results are recorded below after execution.

## Integrated validation

Combined source checks passed after all three merges and root test registration:

- `npm run test:rune`: 57 Rust, four current-checkout platform policy and 11 Python UI harness tests passed (`/tmp/rune-integrated-tests.log`).
- Bundled Node 22.23.4 running `--test packages/cli/tests/embedded-host.test.mjs`: seven passed (`/tmp/rune-integrated-embedded.log`). No CLI build ran concurrently.
- `git diff --check`: passed for root integration changes.

Fresh integrated GPT-6.1 Sol high review accepted candidate `a2920ea059f1298ec5787576c200b8ec7a3ece37` with no actionable findings; see [review receipt](integration-round0-review.md). Lane-local evidence remains distinct from these combined results. No new capture, packaged artifact or live-account acceptance is claimed. The Rune command is currently a local gate: neither the hosted workflow nor the root CI registry invokes it. Root must wire and verify a hosted Rune gate before PR readiness; registration in package.json alone is not CI coverage.

## Next coordinated slice

1. Publish the accepted integration SHA to both threads. Each lane merges it, preserving any local/ignored notes first; no rebase or shared build directories.
2. Host completes semantic/dynamic contract coverage and identifies current-main outcome changes, especially questions, structured approvals and stale acknowledgements.
3. UI resolves missing calibration measurements and interaction/accessibility gates, then implements the agreed daily-chat surface against the frozen fixture. No average score can hide a failing screen/state.
4. Parent reconciles the source baseline and proves real browser/PTY adapter feasibility, then establishes startup/stream/history/process-memory budgets. Agree shared contracts before dependent implementation.
5. Root adds the hosted Rune test gate during baseline/CI reconciliation, preserving the existing CI registry and required checks. Hosted execution must be verified on the exact PR head.
6. Every bounded round receives another fresh GPT-6.1 Sol high review, followed by root integration review and common-checkpoint publication.

The installed local v0.2 app still corresponds to source `72e511f76c623c9f127c10e97c221233f6d8d7cd`; this source checkpoint does not update its artifact receipt. Live-account acceptance, native full-surface parity, clean-Mac acceptance and signing/notarization remain separate gates. No main merge, push or release was performed.
