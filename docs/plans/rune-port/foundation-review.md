# Rune foundation final-round integration review

Date: 2026-11-06. Reviewer: GPT-6.1 Sol, high reasoning.

Reviewed source: `b6aa33384c22ea84a976925dbfde940f577d407a`.
Base: `bc663001f5efe88e94d26be8d2e7828ed92cfec4`.

Historical bounded review. The subsequent rotated-authority correction below supersedes its original no-blocker conclusion; `b6aa33384` must not be used as the final migration seed.

## Scope and conclusion

Read-only review of the standalone Mac integration in `host.rs`, `controller.rs`, `main.rs` and the relevant UI action/authentication paths, with targeted inspection of the embedded host and ownership-checked MCP cleanup. The final immutable source contains the reviewed fixes. No unresolved blocking finding remains in this integration scope before preparing the common migration seed.

This is an independent review of changes supplied by the integration, UI and backend owners. This reviewer previously implemented the transport/credential foundation and coordinator fixture; it is not a fresh independent review of those earlier contributions or a repository-wide security audit.

The migration plan was reviewed separately as seed documentation. Its current revisions require native completion or capability gating for exposed prompts/tools, calibrated visual scoring with an independent scorer, invalidation of evidence when reference behavior changes, motion recordings and Round 0 performance budgets. These are future gates, not achieved parity claims.

## Findings resolved in the frozen source

| Finding | Inspected resolution |
| --- | --- |
| A stale authentication response could clear a newer prompt in the same flow. | Auth action results now require both matching flow identity and, for `auth.respond`, matching prompt identity before success or error adoption. |
| An unowned browser URL could be adopted by a later sign-in flow. | Standalone `OpenUrl` events are ignored; only flow/provider-tagged auth events publish sign-in URLs. |
| Local Refresh could restore a remote pairing when no workspace was selected. | The local fallback refreshes its owned host; Connect is guarded to Remote mode. |
| A new or empty host could inherit another host's selections/transcript. | Host context is cleared during mode selection, local start, local exit and connection adoption; local conversation entry checks catalog membership. |
| Duplicate auth submissions and oversized pasted responses could leave unusable prompt state. | UI submission ownership blocks duplicates; an oversized response is rejected before entering the submitting state, preserves editable text and shows a validation error. |
| Local recovery guidance directed users to an unavailable Electron owner. | Local question, oversized-preview and replay-gap guidance now describes available Stop/Refresh/new-message recovery. Native question completion remains a migration requirement. |
| Quit during local startup could lose ownership of the starting child. | Launch registers the child under its mutex before readiness waiting; cancellation and shutdown reach that owned host. |
| Delayed mutation acknowledgements could replace terminal conversation status. | Stop/approval acknowledgements preserve settled state; the coordinator fixture deliberately reorders these responses after terminal SSE. |

## Evidence: inspected versus reported

Personally inspected on the immutable source:

- Resolved commit and parent with `git log`/`git rev-parse`.
- Read relevant source directly with `git show b6aa33384:<path>`, including auth adoption, local routing, context clearing, launch cancellation and shutdown.
- Confirmed no source difference between that commit and the reviewed working-tree Rust integration and embedded lifecycle files.
- Inspected behavioral coverage for stale auth ownership, editable oversized responses, queued-action wake, local selection validation and owned startup cancellation.
- Checked the emergency cleanup's profile lease, expected PID, exact runtime/entry and direct-child process-group checks. No unowned-kill path was identified in this scope. Forced group termination retains an unreaped owned Child.

Integration-owner evidence reported for this source, recorded in the committed [managed-host acceptance record](../rune-local-host-v02-plan.md):

| Check | Reported result | Reviewer status |
| --- | --- | --- |
| Rust native/UI/controller/transport/supervisor suites | 50 passed | Source and relevant assertions inspected; final suite not independently rerun by this reviewer. |
| Full CLI suite | 187 passed, zero failures, three platform skips | Reported evidence; not independently rerun by this reviewer. |
| Embedded host behavioral suite | Six passed, including Node/Pi inference through a disposable local compatible endpoint, restart/history and owned cleanup | Relevant implementation inspected; result reported by backend/integration owners. |
| Installed application and package checks | Native local start/auth prompt/cancel/folder picker/stop/restart/quit; six HTTPS scenarios; 16 fixture renders; relocated host and signature checks | Reported artifact acceptance; this review does not independently certify the installed artifact or its hash. |

Earlier reviewer-run fixture checks are not substituted for exact-head suite or artifact evidence. No builds, CLI distribution mutations, real-profile access or live-provider requests were performed during this final confirmation.

## Acceptance limits

- This is a standalone local text-agent foundation, not the complete Electron replacement. The 100% backend-outcome and 95% per-screen UI targets remain unmeasured until Round 0 inventories and calibrated evidence exist.
- Native question answers and unsupported structured approvals remain incomplete. A bundled headless host has no alternative owning Electron UI; full-port milestones must implement these paths or gate the corresponding capability explicitly.
- The inference fixture exercises real Node/Pi request/stream/tool plumbing against a disposable compatible endpoint. It does not establish attended production-provider OAuth/API-key, account-billing or long-running live-tool acceptance.
- Complete VoiceOver/IME, long-history and whole-process-tree performance, clean-machine signed/notarized distribution, migration and rollback remain separate gates.
- Graceful shutdown and a wedged but still owned live host have cleanup paths. An already-dead host can leave separately grouped MCP processes whose former ownership can no longer be established. Do not weaken ownership checks to kill stale recorded PIDs; crash parity remains a platform-lane requirement.


## Subsequent correction: rotated request authority

A fresh independent seed reviewer subsequently found a P1 duplicate-send path missed by this initial bounded review. The embedded host rotates its device on restart, while both the old native receipt digest and the server replay ledger were device-scoped. An accepted send with a lost acknowledgement could therefore be resubmitted under a new device/key after local Stop/Start. The initial review conclusion does not approve that source as the current seed.

The corrective implementation stores a versioned, content-free stable host/kind/request guard containing its issuing device, request key and creation time. The original authority retains its exact retry key. A different device cannot resend the same uncertain operation or clear its guard. Completion checks both device and exact attempt key. A permanent private descriptor lock serializes filesystem admission/completion across workers and app instances; completion waits for a bounded interval and reports failure before receipt adoption rather than silently leaving an acknowledged operation pending.

Matching legacy receipts migrate under their original authority only after the new guard is persisted. Unmatched legacy receipts fail closed because their old hashed filenames cannot establish ownership. They are never automatically discarded. The recovery guide requires explicit review and backup before archival of identified legacy records; new versioned guards remain intact.

Personally executed after this correction: all 56 Rust tests passed, including eight focused recovery tests. A real loopback HTTP fixture records one admitted request for an intentionally lost acknowledgement and zero second admission after device rotation. Additional behavior tests cover same-device retry, foreign completion, delayed exact-key completion, lock contention and release, legacy migration/refusal, age limits and content-free persistence. Local outputs: `/tmp/aiden-rune-authority-tests.log` and `/tmp/aiden-rune-authority-full-tests.log`.

This reviewer implemented the correction; its independent confirmation belongs to the fresh seed reviewer. The replacement source commit, rerun artifact checks and final reviewer disposition must be recorded in [foundation validation](foundation-validation.md) before publishing the common seed. Earlier installed artifacts and their hashes do not validate this subsequent source change.
