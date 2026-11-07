# Desktop build 6 local delivery

On November 7, 2026, Aiden Rune 0.2.0 build 6 was installed at `~/Applications/Aiden Rune.app` from clean production source `9603557d943e06582d526ae7ba127e49c85c58ac`. The previous build 5 is preserved at `~/Applications/Aiden Rune.app.backup-20261107T212544Z`. This is a native Aiden Desktop UI port with an internally managed engine; it requires no terminal commands or separate Electron app.

## Desktop outcomes

Launch starts the private engine automatically, then presents original profile/provider/tour setup or the workspace/chat shell. The shell has project selection, a native folder dialog, conversation search, a bottom composer and Settings. A selected folder becomes active only after the exact server acknowledgment and authoritative catalog agree. Real private folder paths support project search; paired Remote metadata remains unchanged. Significant trailing spaces in native folder paths are preserved. Reopen validates the saved project against current inventory and restores its most recent conversation without sending a message.

Source and exact packaged tests exercise profile validation, cancellation of unsubmitted authentication, setup acknowledgment, native folder cancellation/selection, path search, one foreground chat completion, saved profile/history, non-first project restoration and owned server shutdown. The exact bundle also passes six HTTPS scenarios, the structured-question continuation/recap journey, relocated offline-host checks and sixteen native scenes with zero warnings.

CUA observed the installed app entering **Opening Aiden** automatically without a host-choice or Start action. A subsequent read-only observation showed a workspace, new conversation, bottom composer and native model picker. That session was left untouched. Installed build 6 profile typing, Quit/reopen and live-provider completion were not independently observed. The visible managed-local “Aiden CLI” sidebar label was identified for a separate UI correction; it is not the intended product identity.

## TLS repair

The host lane reproduced `CERT_SIGNATURE_FAILURE` when a wildcard LAN listener and a private loopback listener reported the same port: a strict LAN request received the private listener's valid certificate. The fix gives cooperating hosts an actual loopback listener claim, commits/rolls back companion listeners together, and checks already-bound legacy IPv4/IPv6 listeners. Embedded startup can narrowly recover a colliding saved LAN port after revoking old credentials under the profile lease. Public committed-port behavior is unchanged. Certificate checks, deadlines and retries were not relaxed.

The original intermittent failure lacked a peer capture, so attribution to this reproduced defect remains an inference. An unmodified legacy process whose obsolete preflight precedes the new bind can still race. See [causal proof, RED/GREEN and review](host-tls-listener-ownership.md).

## Validation and artifact identity

Local gates pass: 235 Rust, four platform, thirteen Python UI, 32 tooling, 89 focused UI, thirteen independently run Desktop cases, nine iOS and 52 Android cases. Canonical CLI passes 295 with three existing macOS PTY skips. Thirty-six UI views and sixteen packaged scenes are separate from numerical parity acceptance. Fresh GPT-6.1 Sol high reviews cleared controller, UI, TLS and composed corrections; independent artifact review verifies source attribution, signatures, notices and contents.

Archive: `packages/rune-macos/dist/Aiden-Rune-0.2.0-build6-9603557d-macos-arm64.zip`, 62,183,237 bytes, SHA-256 `b98cc9acfbbd2f845bf3607dcd8ed6635cb3ced14140c9b10a381535bac0b3eb`. Signed native SHA-256: `d1d59dc2fba53b1f34ae959277cb5c78dadba1dcef5bf56d6512e66312cb3784`. The installed app matches stage across 1,742 regular files and 749 directory modes. The app is ad hoc signed; pinned Node 22.23.4 retains its Foundation signature and entitlements. This is not an independently reproducible or notarized release. [Machine-readable gate receipt](evidence/desktop-build6/validation-summary.json).

Full backend inventory, calibrated 95% UI acceptance, folderless No workspace, keyless-provider discovery, global instructions, complete activity/queue/steer, rich approval scopes, live accounts, physical-device, IME and VoiceOver acceptance remain open. No hosted CI, remote push, main merge or release publishing is claimed.


### Source follow-up: local desktop identity

Reviewed UI commit `935efcdf12979f63a5aac5ab78315729647aeb1d` changes only the managed-local Desktop sidebar to **Aiden on this Mac**. Paired host names and the unnamed fallback remain unchanged. A production Runtime case reproduced the visible label mismatch before the fix; fourteen focused Desktop tests pass, including an independent fresh GPT-6.1 Sol high run. The correction is integrated in source, not in the immutable installed build 6. No running session was stopped or replaced.
