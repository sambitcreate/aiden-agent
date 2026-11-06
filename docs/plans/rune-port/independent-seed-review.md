# Rune independent seed review

Date: 2026-11-06. Reviewer: fresh GPT-6.1 Sol high agent, with no implementation authorship.

Reviewed prototype: `b6aa33384c22ea84a976925dbfde940f577d407a` against reference `bc663001f5efe88e94d26be8d2e7828ed92cfec4`.

Confirmed correction: `72e511f76c623c9f127c10e97c221233f6d8d7cd` against that prototype. The reviewed Rust files have no working-tree difference from this immutable correction commit.

## Scope and conclusion

This is a bounded review of production transport, credential storage, request identity and local lifecycle integration in `packages/rune-macos/src/{remote,credentials,idempotency,host,controller}.rs`. Supporting reads covered the embedded launch-device issuance, server replay scope, relevant behavioral tests, the existing foundation review and the outcome-parity plan. It is not an exhaustive review of the complete prototype patch or a full security audit.

One blocking safety finding in the prototype and two correction-round concurrency findings were resolved in the confirmed source. No unresolved actionable blocker remains in this scope before preparing the common migration seed. The migration plan has no identified blocking coordination defect; common checkpoints, file ownership, boundary decisions, separate outputs and fresh per-round reviews are explicit.

## Findings and resolutions

| Priority | Finding | Confirmed resolution |
| --- | --- | --- |
| P1 | A committed turn with a lost acknowledgement could be submitted again after local Stop/Start. The native pending filename included device identity, each launch issued a new device, and server replay was also device-scoped. The unchanged draft could therefore obtain a new key and reach a second admission. | A versioned guard now hashes host instance, operation and request body independently of the device, while retaining the issuing device inside the receipt. A different device fails before HTTP admission. Same-authority retries preserve the exact key. |
| P2 | An expected-key check followed by an unlocked file removal could delete a replacement receipt if completion and replacement interleaved. | Retain, migration and completion run under the same permanent descriptor lock. Completion verifies both device and exact attempt key while holding that lock. The lock is never unlinked by these operations. |
| P2 | The first locking revision silently abandoned completion on lock contention after receiving a successful host acknowledgement. A later intentional identical send could replay the old fulfilled key instead of creating a new turn. | Completion waits a bounded interval for short transactions and returns an error on failure. Controller callers propagate it before adopting Created/Sent, preserving visible uncertainty. Successful completion retires the receipt, allowing a later intentional identical send to receive a fresh key. |

Legacy records migrate only when their device-specific digest matches the current authority, preserving their key and age. The stable guard is written and synced before retiring the matching old record. Unknown legacy ownership fails closed rather than being guessed. The README documents the explicit manual recovery tradeoff. Expired, damaged and foreign-owned guards do not authorize a fresh request.

An initial 45-second total-SSE-timeout hypothesis was withdrawn. The pinned reqwest 0.12.28 blocking `Response::read` applies its timeout to each read, and the server supplies heartbeat traffic. The async client's total-deadline semantics do not establish a defect in this blocking client.

## Evidence and limits

Personally inspected the source, correction diff, controller propagation, lock lifetime and ownership checks, legacy ordering and focused assertions. Read `/tmp/aiden-rune-authority-full-tests.log`, which records 56 Rust tests passed with zero failures. The implementation owner reported eight focused recovery tests passed; these are included in the full suite. This reviewer did not independently execute those suites or run builds, change distribution outputs, access real profiles or submit provider credentials.

The focused tests cover same-authority recreation, rotated-authority refusal, wrong-attempt completion, content-free receipts, expiry, legacy migration, overlapping transactions and bounded completion waiting. A loopback HTTP fixture records one accepted request and verifies the rotated authority reaches zero additional HTTP admissions while the first receipt remains unresolved. That fixture tests the recovery boundary; it is not a complete Node-host restart, packaged-app or live-provider acceptance scenario.

Earlier CLI, HTTPS and packaged-host results belong to the separately recorded foundation validation. The corrected installed artifact still needs its own exact-artifact checks. Account authentication, complete question/structured-approval handling, separately grouped MCP cleanup after abrupt host death, VoiceOver/IME, full parity scores and signed distribution remain open acceptance areas. No 100% outcome or 95% UI achievement is asserted here.

Integration follow-up (root): corrected artifact checks subsequently passed against source72e511f76. See [foundation validation](foundation-validation.md) for final hashes and results; this does not change the reviewer's stated evidence scope.
