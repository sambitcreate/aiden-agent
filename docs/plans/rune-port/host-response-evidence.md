# Host response-slice evidence

2026-11-06. Base `87b623d3027e346cee1f3a40a8d29141ec96cf21`, Node v26.12.1, npm11.20.0. Production runtime and dependency pins remain unchanged. Historical builds use CLI esbuild0.28.1 and target Node22 syntax; these executions used Node26, not a Node22 runtime acceptance run.

| Check | Result |
| --- | --- |
| `npm run type-check` | Passed after correcting the fixture's empty-ledger type to include the real ledger's initial schema. |
| `node_modules/.bin/tsx --test main/services/aiden-remote-streams.test.ts main/services/tool-approval.test.ts main/services/ask-user-question-coordinator.test.ts` | 117 passed,0failed/skipped. Includes6new composition cases in the already registered Remote test file. |
| `node packages/cli/scripts/rune-response-compare.mjs /tmp/rune-response-comparison.json` | 18case/target executions passed. Uses local Git objects forbc663001,87b623d3,f7dc35c01, with the same current fixture. No fetch/provider/network/window. |
| `node --check packages/cli/scripts/rune-response-compare.mjs`, `git diff --check` | Passed. |

[comparison.json](evidence/host-responses/comparison.json) includes the observations and exact production-source/bundle hashes. Fixture SHA-256 is `708719ee8b8034d3dbf5322b8d84545eb6082506b2bf04b2eee9c88ae74f1e4a`; receipt SHA-256 is `44b5f395cd10da4c975418af73b9810b11d504643782854902d487a6a1f2e0ac`. The inspected-main graph includes57sources; the reference and checkpoint graphs include52each, including their fail-loud CLI Electron stub and this slice's fixture. Default Electron storage is not exercised; stores use explicit disposable roots.

The first prototype loader rejected esbuild's leading-dot entry path and bare built-in imports. Both were corrected before the successful comparison. The fixture initially constructed new rule-book/service owners around existing store objects; inspection found DataStore caches reads, so restart evidence now requires fresh DataStore and journal objects. All focused cases and the historical comparison passed again after that correction.

The tests deliberately exercise concurrent same-key questions and, separately, approval outcome-write failure. They do not combine concurrent joins with outcome-write failure. Rule writes/revocation are shared-service fixture composition, not the live tool dispatcher; the measured approval effect is a coordinator decision, not external tool execution. Native/mobile/UI/CLI-question wiring, real crash/power loss, deadline/expiry combinations, revocation races, preparation failures and dynamic tool inventory remain untested by this slice.

The executed legacy/main replay difference is preserved in the observations. Root D011 chooses inspected-main ownership/unrecorded semantics as the target when root reconciles main. The current-checkout test must then explicitly expect unknown; historical profiles retain their exact older expectation.

Fresh independent GPT-6.1 Sol high review is pending against the candidate commit. The lane will fix findings and obtain final exact-head confirmation before handing this slice back for integration.

## Pinned-runtime confirmation, 2026-11-06

Root requested a second execution with the installed bundled Node runtime. The executable `/Users/sambitbiswas/Applications/Aiden Rune.app/Contents/Helpers/node` reported `v22.23.4`. No app launch, rebuild, installation or shared build-output mutation occurred.

```sh
'/Users/sambitbiswas/Applications/Aiden Rune.app/Contents/Helpers/node' --import tsx --test main/services/aiden-remote-streams.test.ts main/services/tool-approval.test.ts main/services/ask-user-question-coordinator.test.ts
'/Users/sambitbiswas/Applications/Aiden Rune.app/Contents/Helpers/node' packages/cli/scripts/rune-response-compare.mjs /tmp/rune-response-node22-comparison.json
```

The focused suites passed117/117,0failed/skipped, about7.5seconds. All18historical executions passed. The loader's children use `process.execPath`, so their scenario code also ran under Node22.23.4. The new pinned-runtime receipt is byte-for-byte identical to the original committed Node26 receipt, SHA-256 `44b5f395cd10da4c975418af73b9810b11d504643782854902d487a6a1f2e0ac`. The original Node26 evidence above is retained as the earlier execution, not relabeled.

Fresh independent GPT-6.1 Sol high review of candidate `7cbc25ad19db4bd22863a964b21bec2357c402b7` found no actionable findings. The reviewer independently passed117focused tests and18historical executions and reproduced the receipt byte for byte. See [review record](host-response-review.md). The pinned runtime added execution evidence only; no code or expected behavior changed.
