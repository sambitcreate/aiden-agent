# Host Round 0 evidence

2026-11-06, macOS arm64, Node v26.12.1, npm 11.20.0. Lane base is `b8c3a0da1d5a71724908d766acbebfb2b156fc85`; reference and observed main remain the immutable refs in [host-contracts.md](host-contracts.md). This record covers a bounded portable-host adapter spike. Complete Round 0 acceptance remains open.

## Local checks

| Command | Result |
| --- | --- |
| `npm ci --no-audit --no-fund` at root and CLI | Passed in this worktree with its own dependencies. CLI-only install was insufficient for shared-service imports; see papercut. No lockfile changes. |
| `npm --prefix packages/cli run build` | Passed, 332 bundled app files, reported 63.4 MiB. Production sources remain at seed. |
| `node --test packages/cli/tests/embedded-host.test.mjs` | 7 passed. Includes existing private HTTPS/lifecycle fixtures and the new portable comparison. |
| `npm --prefix packages/cli test` | 191 total, 188 passed, 3 platform skips, 0 failed. About 94.6 seconds. |
| Focused `Rune Round 0` test after final missing-approval-event guard | Passed. The guard requires an actual approval event and rejects missing/out-of-order approval before text. |
| `node --check` on inventory/fixture/test modules, `git diff --check` | Passed. |
| Inventory JSON parse and unique discovery-ID check per snapshot | Passed. This checks discovery artifact integrity, not production behavior. |

The first fixture iterations failed because they used daemon field names for Remote DTOs and expected a late auth-done event after owner invalidation. Those fixture errors were corrected, with explicit mappings and a no-late-completion assertion. These were implementation changes, not unexplained reruns or classified flakes.

No Electron window, Swift/Kotlin suite, Rune controller, live provider, account, device, performance or signed artifact acceptance ran in this lane. The host runtime was built/tested serially; the comparison uses temporary private profiles and a synthetic provider bound to loopback.

## Artifact hashes

SHA-256 after the successful lane build and checks:

| Artifact | SHA-256 |
| --- | --- |
| `host-discovery.json` | `26e9d900c39999144e1d575a674c702f4c68dc7174d713eaf2be1728a0b0ab1f` |
| `packages/cli/dist/app/embedded-host.js` | `116824b64500aad1eaacdca94c058296ff0d7a0323598b15e7bee30d003b890c` |
| `packages/cli/dist/parity-test-api.js` | `cdb0b39db1046b2646cca78a3b8e2aef2798f5eb1f334f9ac2522df8b5fee032` |

The generated bundles are local build evidence and are not committed. The discovery artifact records Git blobs rather than working-tree source and reproduces from the three pinned refs.

## Independent expected observation

Both production targets returned the same observation under the independently specified scenario:

```json
{
  "messages": [
    {"role":"user","content":"Approve fixture"},
    {"role":"assistant","content":"Accepted fixture reply"},
    {"role":"user","content":"Stop fixture"},
    {"role":"assistant","content":"Partial fixture reply"}
  ],
  "marker":"approved once",
  "inferenceRequests":3
}
```

The file write appends, so executing the tool twice changes its contents and fails the oracle. The auth fixture recorded one credential commit and suppressed both the late credential and late done after owner invalidation. Comparison observations omit only the explicitly documented DTO differences and do not establish equivalence for other events, permissions, writes or effects.

## Review

Fresh GPT-6.1 Sol high review and confirmation completed. The reviewer found three P2 issues at initial candidate62f83c62b and confirmed their corrections with no remaining actionable findings at `af4752ad393bdf3c31c84c249ea146227b9cecd9`. See the [review record](host-round0-review.md). No main merge, push, release or acceptance-app installation is authorized by this evidence.

The fresh review of candidate `62f83c62b64e361ac6f85d08df1dfc5ce188b33b` found three P2 fixture/discovery gaps. The [review record](host-round0-review.md) records their corrections. After those corrections, the embedded suite again passed all 7 tests. An in-memory fixture mutation that removes owner-invalidation callbacks now fails before shutdown with "late login committed before cleanup". A separate check verified the preload exported constants and NotificationChannel in all three generated snapshots. The full CLI result above belongs to the initial candidate; the affected complete embedded suite was rerun after the fixes.
