# Frozen main reconciliation — 2026-11-06

Status: accepted for the bounded prototype after resumed validation and fresh lane/root reviews. The source reference advances to frozen `f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc`. Full parity and release acceptance remain open.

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

The initial full canonical CLI run had 252 passed, two failed and three skipped. Failures were `durable CLI Bots can message each other` (reply deadline) and default Remote startup (`CERT_SIGNATURE_FAILURE`). Exactly one focused rerun passed both cases (two passed, no skips), but neither failure is waived. Retained synthetic Bot state proves the reply was submitted about 14 seconds after the original turn completed, beyond the existing ten-second polling allowance; it does not show a lost courier wakeup. The TLS cause remains unproven because the failed fixture removed its certificate. Assertions and deadlines have not been weakened. An earlier invocation from the wrong repository directory passed these cases but failed a service fixture's relative child path; that invocation is not a substitute for the package-directory suite. Logs are retained as `/tmp/rune-reconcile-cli-package-tests.log` and `/tmp/rune-reconcile-cli-tests.log`.

## Artifact and next round

The installed and accepted app remains built from `e91708da488f1f5665f7fb8bf5123c7f3dfd9158`; this source candidate has not replaced it. Fresh GPT-6.1 Sol high review, resolution of the failing gate and root integration acceptance precede a new common checkpoint. Host/UI threads remain at the accepted checkpoint meanwhile. Structured questions, scoped approvals, missing platform capabilities, real provider acceptance and the full UI/state parity matrix remain open.

## Independent source review

Fresh GPT-6.1 Sol high reviewer `reconcile_baseline_review` found no actionable issues in exact merge `78520e0dbe13a19c69473b478cbc2ce054320119`, covering the seven resolutions and private lifetime/ownership, profile isolation and durable-response seams. This was a bounded source review, not approval of all 360 incoming commits or a waiver of the CLI failures. Root retained validation logs and hashes under `build/rune-reconciliation-evidence/`.

Fresh GPT-6.1 Sol high reviewer `rune_ci_review` found no actionable issues in exact CI/docs commit `19d92d581b83b6c31f18d2aa777834b2765d7c52`. Reviewed clean-checkout prerequisites, required-job selection and failure handling, behavioral tests and bounded claims. The job still requires its first hosted run.

Host now owns bounded repair of the two CLI failures, with explicit permission to merge candidate `19d92d581` into its isolated worktree for that repair. This does not advance the accepted common checkpoint. UI remains at `068121efa` and audits invalidated reference captures and question/approval presentation contracts without new runtime wiring. Root retains platform and integration.

## Resumed validation, November 6

The corrected host source `2ae50eeefa458db58d85f1ac1b0c32b55f8efafe` passed the resumed package-directory CLI run: 260 passed, zero failed and three macOS skips requiring util-linux PTY support. Corrected strict TLS diagnostics and two owned-HOME Bot fixtures also pass. The host evidence candidate is `2c6780cef7e83bbf45e08fe8330fc9ba1d297a04`; see [resumption receipt](evidence/cli-gates/resumed-validation.json). Prior canonical failures remain retained, including the later recurrence with valid post-failure certificates. The original fresh-profile TLS cause remains unproven. This green run does not establish that cause.

Platform assembly `8d52534ed60e9e416ff57e058cc26247cf9b2399` combines that host candidate with the accepted UI audit and identifies the next packaged preview as version 0.2.0 build 3. Fresh lane/root reviews and integrated native/transport/host checks are in progress. The accepted integration branch and installed app have not advanced to this assembly yet. Questionnaire presentation is under development behind synthetic fixtures; live response routing remains a later gate.

## Accepted prototype checkpoint

Fresh GPT-6.1 Sol high integration review cleared assembly `7401c1ccb6c070d3fd554b9c588591474d9c36bf` with no actionable findings after integrated checks. The [retained validation receipt](evidence/main-reconciliation/validation.json) records 60 Rust, four platform-policy, 13 Python, six HTTPS scenarios, root/CLI typechecks, rebuilt CLI and isolated offline host readiness/shutdown. The source/test delta from the reviewed host candidate is empty. The canonical CLI result is 260 passed, zero failed and three macOS PTY skips. Earlier failures remain evidence; fresh-profile TLS cause is still unproven.

This advances the shared source reference for further prototype work. It does not complete the outcome inventory, prove all incoming features, establish 95% UI fidelity or replace hosted/release acceptance. Build 3 packaging and installed-artifact acceptance follow separately. Host owns the next attended question responder slice; UI owns fixture-based questionnaire presentation; root owns transport, durable response attempts and controller integration.

## Installed artifact

[Version 0.2.0 build 3](reconciled-build3.md) is now installed from clean accepted source `45534bc4`. Staged/installed/extracted hashes, packaged transport/host/render checks and observed native Start/Stop passed, followed by independent Sol high artifact review. The app is open at host selection with its server stopped. Source and artifact acceptance remain bounded by the unresolved TLS attribution and full-parity/account/device/release gates above.
