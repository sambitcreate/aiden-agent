# Frozen main reconciliation — 2026-11-06

Status: candidate under review. The shared accepted checkpoint remains `068121efa542ee975f0346785109211d5d2a116a`. Do not start dependent lane changes from this candidate until root publishes acceptance.

## Source and contract boundaries

Merge `78520e0db` combines the accepted Rune checkpoint with frozen Aiden main `f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc`. The original prototype reference was `bc663001f5efe88e94d26be8d2e7828ed92cfec4`; the incoming main contains 360 commits and 969 changed files relative to that reference. This is a source-baseline reconciliation, not a semantic review of every incoming feature or full Round 0 completion.

Seven conflicts were resolved explicitly: plan index, root and CLI test manifests, CLI guide, Bot initialization, parity-test exports and serve startup. Both test inventories survive. Bot configuration reads the selected profile while embedded hosts exclude home skills. Serve retains main's tracked operations and draining lifetime, plus Rune's asynchronous readiness, loopback binding and private channel: no public Unix control socket, Telegram startup or public pairing output. Owner-checked cleanup and Rune's connector cleanup remain combined.

D011 now applies to the registered current-checkout response test: a decision whose outcome cannot be persisted remains **unknown** on retry; the effect must not execute twice. Historical snapshots keep their old explicit expectations. Remote revision 59 and its iOS/Android consumers arrive together; all 738 tracked mobile files are byte-identical to the frozen main. No new protocol revision or dependency-pin change is introduced here. Rune does not thereby implement all newly available host features.

## Validation

- Root and CLI TypeScript checks passed under bundled Node 22.23.4.
- Focused Remote response, durable operation, approval and question suites: 139 passed.
- Rune: 60 Rust, four current-checkout platform-policy and 13 Python UI-harness tests passed.
- Rebuilt native binary: six real HTTPS fixture scenarios passed, including pin/hostname and redirect rejection, streaming, approval and cancellation.
- Rebuilt embedded CLI host: relocated isolated offline smoke passed, including trusted TLS, credential checks, loopback listeners and parent-EOF shutdown.
- CI policy suite: 82 passed. The new macOS Rune job participates in the required aggregate for desktop/CLI changes; hosted execution is pending.
- Android focused JVM consumers: 217 passed. iOS simulator consumers: 253 passed, five expected physical/signed-device skips. No physical-device, real paired-host or release acceptance claim. Exact commands, logs and results are retained under `build/rune-reconciliation-mobile/validation-summary.md` in the platform checkout.

The full canonical CLI run is not green: 252 passed, two failed, three skipped. Failures were `durable CLI Bots can message each other` (reply deadline) and default Remote startup (`CERT_SIGNATURE_FAILURE`). They are under investigation; assertions and deadlines have not been weakened. An earlier invocation from the wrong repository directory passed these cases but failed a service fixture's relative child path; that invocation is not a substitute for the package-directory suite. Logs are retained as `/tmp/rune-reconcile-cli-package-tests.log` and `/tmp/rune-reconcile-cli-tests.log`.

## Artifact and next round

The installed and accepted app remains built from `e91708da488f1f5665f7fb8bf5123c7f3dfd9158`; this source candidate has not replaced it. Fresh GPT-6.1 Sol high review, resolution of the failing gate and root integration acceptance precede a new common checkpoint. Host/UI threads remain at the accepted checkpoint meanwhile. Structured questions, scoped approvals, missing platform capabilities, real provider acceptance and the full UI/state parity matrix remain open.
