# Standalone foundation validation — 2026-11-06

Prototype source: `72e511f76c623c9f127c10e97c221233f6d8d7cd`, based on Aiden `bc663001f5efe88e94d26be8d2e7828ed92cfec4`. Native package0.2.0build2, arm64; ad-hoc outer signature, vendor-signed pinned Node22.23.4. No production release/notarization claim.

| Check | Result | Local evidence |
| --- | --- | --- |
| Rust native/controller/transport/lifecycle | 56 passed | `/tmp/aiden-rune-authority-full-tests.log` |
| Complete CLI behavior | 187 passed,3 platform skips | `/tmp/aiden-rune-cli-corrected-tests.log` |
| Shared Remote | 77 passed,1 existing skip | Prior scoped run, recorded in v0.2 plan |
| CLI typecheck | passed | Prior scoped run, recorded in v0.2 plan |
| Exact installed HTTPS/coordinator | six scenarios passed | `packages/rune-macos/evidence/installed-v02-final/` |
| Exact packaged Node/host | relocated offline startup,TLS/auth,loopback,EOF passed | Same evidence directory |
| Headless UI | 16 scenes/themes at1200×800 | Same evidence directory |
| Minimum native layout | eight initial/scrolled views at680×560, visually inspected; controls reachable | `packages/rune-macos/dist/min-layout/` |
| Native Mac app | Start/Stop/restart/quit,reaping,folder/auth cancellation passed; local lifecycle rechecked before ledger-only correction; corrected build relaunched at clean choice | CUA session; no real provider credential submitted |
| Zip extraction | all1726 file hashes match installed app; signatures valid | `packages/rune-macos/dist/verification.json` |

Final native binary SHA256: `3e180c1e7fc1862c9291c12d0c33aa4d61eb6e18563c30dd4cce019d7dfa4aad`.

Zip: `packages/rune-macos/dist/Aiden-Rune-0.2.0-macos-arm64.zip`,61015869bytes. SHA256: `ddbcb635a0c6f824f8a6d6d62c961c936496078ec4de86d46cfafcb4466b0129`.

Installed: `/Users/sambitbiswas/Applications/Aiden Rune.app`. Left at host choice with local server stopped. Choose Run on this Mac, Start Aiden, configure a provider and workspace, then Open conversations. Existing Electron/CLI profiles are not imported.

Evidence caveats: the first broad CLI run raced a rebuild of its own dist directory; discard its result as invalid. The stable run then exposed a pre-existing source-fixture helper-path assumption; explicit built CLI entry fixed the fixture without weakening assertions. The corrected sequential full suite is the reported result. Auth/recovery-copy review fixes and cross-device uncertain-send protection were rebuilt and final artifact checks repeated. Eight recovery tests cover one HTTP admission across authority rotation, legacy migration and contended/stale completion. One upstream verbatim license contains trailing whitespace; authored files and Rust formatting checks pass.

Remaining acceptance: real provider API-key/OAuth and credential relaunch; all question/structured approval flows; VoiceOver/CJK IME; long-running/crash/connector containment beyond verified ownership paths; full desktop/platform/UI parity; clean-Mac signed distribution. A live-parent cleanup helper deliberately refuses stale process IDs after abrupt host death. These limitations are catalog requirements, not waived parity gates. The local synthetic provider test proves actual Node/Pi inference and durable history, not a production account session.

Large binaries and logs are ignored local artifacts; this tracked receipt preserves the exact identity and result summary. Copy evidence to a durable review/release attachment before cleaning this worktree. No source or branch was pushed and nothing was merged into main.

Fresh independent source review: [independent seed review](independent-seed-review.md). Corrected installed receipt is bound to source72e511f76; all artifact checks above were rerun after that correction. Review findings and artifact validation are separate evidence.

## Later local artifact

2026-11-06: the corrected daily-chat source `e91708da4` was installed and separately verified. The hashes and source above remain the historical foundation record. See [daily-chat integration](ui-chat-integration.md) for the newer installed app/ZIP, exact artifact checks and remaining limits.
