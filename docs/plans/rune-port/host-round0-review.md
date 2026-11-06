# Host Round 0 independent review

Fresh reviewer: GPT-6.1 Sol, high reasoning, `fork_turns:none`. Immutable base `b8c3a0da1d5a71724908d766acbebfb2b156fc85`; reviewed initial candidate `62f83c62b64e361ac6f85d08df1dfc5ce188b33b`. The reviewer independently passed the focused comparison, reproduced the discovery artifact byte for byte, and matched the three recorded artifact hashes. The review found three P2 issues.

| Finding | Evidence | Correction and targeted validation |
| --- | --- | --- |
| Shutdown masked auth owner-invalidation failure | Removing all owner-invalidation callback calls in an in-memory fixture still passed because shutdown independently aborted/suppressed the flow. | Wait for the coordinator's owner subscription to settle, then check exactly one commit and no late completion before shutdown. Shutdown is cleanup. The same mutation now rejects with "late login committed before cleanup". |
| Stop request count had no independent oracle | Adding one extra observed Stop request to each target still passed because their counts matched at four. | Require exactly three inference requests after Stop and again after restart for each target, independently of the differential comparison. Complete embedded suite passes after the correction. |
| Exported variable declarations were absent | Parser expected export modifiers and a name on one AST node. It omitted preload allowlists and protocol constants. | Collect every binding from exported variable statements, including destructuring. Regenerate catalog. Explicit checks confirm INVOKE_PREFIXES, NATIVE_INVOKE_CHANNELS, NOTIFICATION_CHANNEL_VALUES and NotificationChannel at all three refs. |

After corrections, all 7 embedded-host tests pass. No production runtime or protocol changed. Final exact-head reviewer confirmation remains pending and will be recorded at the integration-ready checkpoint.

The reviewer agreed with the stated limits. This is not Electron-reference or Rune-native parity. Reconciliation, dynamic/per-operation inventory, questions/scoped consent, delayed acknowledgements, mobile, performance and live acceptance remain open gates.
