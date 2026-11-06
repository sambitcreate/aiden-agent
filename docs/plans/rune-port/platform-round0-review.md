# Platform bounded Round 0 review

Reviewed 2026-11-06 by a fresh independent GPT-6.1 Sol agent at high reasoning.

Base: `b8c3a0da1d5a71724908d766acbebfb2b156fc85`.
Final reviewed implementation: `7d090a20f32ab5f95bbc4946187d314078e11adb`.
Intermediate candidates: `a2d29f2747f89dd2367305854894ae9df94cae3b` and `2c94ddc812d169eb9df1784ea398d1c268063fb3`.

Disposition: accepted for bounded integration. No unresolved blocking findings in the reviewed change. This accepts the recovery-lock correction, partial static discovery and executable policy checks. It does not complete Round 0 or establish Electron replacement, browser/PTY feasibility, native UI parity, current-main reconciliation, packaged acceptance or release readiness.

## Scope

Reviewed the immutable diff, repository instructions, outcome-parity plan, platform contract catalog, generated discovery data, inventory/reference scripts, policy tests, package test registration, affected README and shared ownership decision D009. Production review was read-only. No Cargo rebuild, app launch, provider access or shared build-output mutation was performed.

## Findings and resolutions

1. P2, fork fixture could falsely succeed after child timeout. At `a2d29f274`, the child ignored its READY write and RELEASE read results and always exited successfully. A timeout, EOF or interrupted read could release the inherited descriptor before parent reacquisition and allow the old close-only implementation to pass. Resolved in `2c94ddc812`: successful READY delivery and the exact RELEASE byte are required before exit zero; failed child I/O exits nonzero; parent `waitpid` retries EINTR. The existing two-second timeout and production contention deadline were preserved. Inspected the focused passing evidence in `/tmp/rune-platform-lock-review-green.log`.

2. P2, permission oracle did not isolate requesting origin. At `2c94ddc812`, the only attacker-origin case also used an attacker requesting URL, so removing the check-only origin validation still passed all four tests. Confirmed with an isolated copied-source mutation under bundled Node 22.23.4, recorded in `/tmp/rune-platform-policy-review-mutation.log`. Resolved in `7d090a20f`: an attacker requesting origin with an owned requesting URL independently expects check denial and request allowance. Repeating the same mutation now fails with `true !== false`, recorded in `/tmp/rune-platform-policy-review-mutation-fixed.log`. Production policy code was never changed by these experiments.

## Recovery-lock assessment

`RecoveryLock` is constructed only after successful acquisition. Its existing lexical lifetime covers all retained-receipt creation, comparison and completion operations. Drop explicitly releases the shared inherited lock before closing its descriptor; it does not shorten the transaction or unlink the permanent lock inode. An inherited child closing its old descriptor cannot release a subsequent lock acquired through a separate open file description. Failed acquisition never constructs a guard that could unlock another transaction.

The controlled child uses `close`, `write`, `read` and `_exit`, with stack values and descriptor access only. It avoids allocation, framework APIs and Rust destruction after fork. The parent releases and reaps the exact PID it created. The corrected handshake makes early child termination a fixture failure. These semantics agree with installed macOS `fork(2)` and `flock(2)` documentation; Apple's [archived flock manual](https://developer.apple.com/library/archive/documentation/System/Conceptual/ManPages_iPhoneOS/man2/flock.2.html) also documents the shared lock reference inherited through fork.

Inspected the supplied close-only RED log `/tmp/rune-platform-lock-red.log`, full 57-test GREEN log `/tmp/rune-platform-lock-green.log`, and corrected focused GREEN log. These are distinct evidence levels; the final test-only handshake change received the focused rerun, and this review did not rerun Cargo.

## Inventory and policy verification

- Regenerated discovery to `/tmp/rune-platform-review-discovery.json`; `cmp` matched the committed JSON byte for byte. The immutable refs resolved locally. Counts agree with the catalog: 61 candidate modules, 25 with value-load sites, nine changed reference-to-main modules, and nine unresolved computed loads per snapshot.
- Checked the changed-module list and the documented main browser held-password-field observation/redaction delta against actual Git source. Discovery records immutable source blobs, URLs and line locations. Import counts do not conceal that behavioral delta.
- Reviewed parser classification and exclusions. Type-only named imports, explicit type imports, value imports, direct dynamic imports/requires and namespace references are handled as candidates. This remains a bounded syntax census, not dependency closure. Aliases, computed loads, packages, native helpers, type-query/import-equals syntax and runtime reachability require separate inspection before completeness is claimed. No completeness claim is accepted here.
- Independently ran the unmodified final current-checkout policy suite under installed bundled Node `v22.23.4`: four tests passed. Independently ran the final three-ref comparison: 12 tests passed, recorded in `/tmp/rune-platform-policy-review-frozen-final.log`.
- Assertions exercise real production parsers, capability functions, installed permission callbacks and temporary filesystem discovery. They use explicit expected outcomes and require exactly one permission-request decision. The corrected origin case detects an independently introduced policy defect rather than relying on equality between implementations.
- The default policy command reads checkout files and does not invoke Git or require historical objects. Frozen comparison is explicitly opt-in and does not fetch. `test:rune` includes the current-checkout policy suite; D009 authorizes those root manifest entries.

The browser and terminal checks execute reusable policy/helper modules under Node. They do not create a browser engine, PTY, native terminal renderer or Rune adapter. Contract rows and package documentation preserve those distinctions and leave the parent capabilities unverified.

## Remaining acceptance

Keep the platform catalog's open gates: reconciled current-main contracts and mobile protocol baseline; complete semantic/runtime inventory; real browser and terminal feasibility; ownership and process-group adapter tests; native permissions, accessibility and IME; performance baselines and budgets; credential/account restart; packaging, signing, update and rollback. Final integration needs its own exact-head checks and independent review. No live account, hardware, signed artifact or full-port acceptance follows from this receipt.
