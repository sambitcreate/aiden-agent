# Native response callback proposal

2026-11-06. UI-only planning from accepted source `068121efa542ee975f0346785109211d5d2a116a`, exact frozen Electron main `f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc` and the accepted host response contracts. Names below are sketches for root assignment, not new Rust types or Remote contracts. Read the [state audit](ui-frozen-main-response-audit.md) for capture limits and required interactions.

## Observed current boundary

At 068, `UiAction::DecideApproval { id, allow }` and `ApprovalRow` represent a basic decision. The row has summary/detail text, busy and can-allow flags, without offered scopes, structured question data or attempt ownership. Dispatch blocks busy cards and unauthorized allow. `approval_view` offers Deny and Allow once, and unsupported questions remain recovery text.

`controller.rs` filters envelopes by epoch/navigation and binds requests to a cloned client and current Stream/Run target. It generates a fresh key per approval dispatch. Success removes a card by ID; generic error clears every approval's busy flag. `ApprovalDetails` reads ID/canAllow/toolName/summary. `remote.rs` sends basic decision/key with no question method or scope argument. These facts describe the current limited path. They do not prove a duplicate-effect or stale-ack bug, because this audit has not executed a native held-response schedule.

The new question/scoped/uncertainty requirements need stronger explicit ownership than an ID and Boolean. Existing epoch/navigation checks remain useful but do not independently establish per-attempt receipt cleanup.

## Proposed controller-owned inputs

The controller supplies a validated `PendingInteractionSnapshot` and opaque `UiBindingToken`. The logical binding identifies the authority and installation/device or local launch, connection activation epoch, navigation, chat, Stream/Run target and prompt/approval. The token also distinguishes replacement generations. UI drafts are keyed to that binding, rather than a display name or array index.

Questions carry the validated raw labels, question indices, single/multi mode, descriptions, recommended display metadata and authoritative expiry state. Approvals carry a validated detail family, exact display data, can-allow policy and offered decisions. Unknown or unsupported privileged data produces a restricted state. Root owns validation and the authority policy; UI does not infer permission from missing fields.

Keep the current prompt state separate from `ResponseAttemptState`. A controller-issued attempt token owns sending, receipt and uncertainty. An authoritative settled prompt may coexist with an unknown HTTP outcome. The UI can retire the prompt while the controller retains the original attempt receipt. It must not claim the response succeeded merely because the card vanished.

The activation/navigation binding is ephemeral. Durable attempt identity belongs to the controller/host storage policy and must survive relaunch while unresolved. Invalidating a UI binding must not delete, replace or forget the original unresolved receipt. Root assigns durable recovery and retention; this proposal adds no wire field.

Each durable attempt binds an immutable response intent as well as its original target and key. For approvals that includes decision, scope and any admitted structured options; for questions it includes cancellation and the validated answer payload. A changed selection cannot reuse the same key with a different body. An ambiguous original attempt also cannot authorize a fresh key for a changed or repeated intent. Root must resolve or gate that transition from authoritative state and the retained receipt.

## Proposed UI intents

| Sketch | Meaning and limits |
| --- | --- |
| `SubmitQuestion { binding, draftAnswers }` | Uses raw option labels and question indices, trimmed custom answers and omitted skips. Controller validates against its current snapshot and serializes the existing route/body. |
| `CancelQuestion { binding }` | Explicitly closes the questionnaire with cancellation and no answers. It does not implicitly Stop the run. |
| `DecideApproval { binding, offeredDecision }` | Deny, Allow once, or an exact host-offered broader scope. UI cannot invent a scope, target, remembered rule or privileged option. Specialized options need an assigned typed contract. |
| `SendLateFollowUp { binding, draft }` / `DiscardLateAnswer { binding }` | Separate explicit actions after expiry/restart. Controller selects an admitted new-turn or queue path. No old-prompt response is sent. Queue is displayed only if the assigned host path supports it. |
| `RefreshPending { binding }` | Read authoritative state after ambiguity. This is not a repeated write. Explicit retry of the same intent, if admitted, remains owned by the original controller attempt/key. |

UI never creates an idempotency key, selects an authority/endpoint, persists a grant, imports a profile or owns credentials. Controller returns typed definite success/rejection, unknown, or stale-discarded results. Transport errors must not all become retryable definite rejection.

## Required lifetime invariants

1. Capture binding and attempt ownership before dispatch. Validate both after await and before changing busy, receipt or focus state. Cleanup from attempt A must not unlock attempt B, even if they share a prompt ID.
2. Navigation, host activation, Stop, revocation or prompt replacement invalidates UI adoption of an old reply. Root decides how any old durable receipt completes under its original owner. Never adopt it into the new target.
3. Same immutable intent retains its stable key through ambiguity, allowed retry and relaunch. A timeout, lost connection or outcome-write failure cannot authorize a fresh-key mutation. Changing a selection cannot change the original attempt body or erase its unresolved receipt. D011 selects B's unrecorded/unknown policy.
4. Host authoritative pending state controls whether the prompt is available. A late rejection/unknown receipt cannot resurrect an old snapshot. SSE settlement and response receipt may arrive in either order.
5. Deny, questionnaire Close, per-question Skip, global Stop and late follow-up remain separate actions. Deadline truth and timeout outcome belong to the host; UI countdown presentation does not settle a prompt.

## Decisions requested from root

| Owner to assign | Concrete decision before UI implementation |
| --- | --- |
| Shared types/controller | Snapshot and opaque binding/attempt types, replacement generations, immutable response intent, typed results and per-attempt cleanup API. Separate ephemeral UI binding from durable unresolved-attempt recovery/retention across relaunch. |
| Host daemon | Question responder generation/cancellation lifetime, scoped approval admission and production rule consumer. A UI cannot advertise question support without a responder. |
| Transport/controller | Existing question and approval route/body/receipt adapters, stable key persistence and ambiguity mapping. Existing v1 shapes need no revision merely to wire Rune. New fields/capabilities require root-owned protocol and Swift/Kotlin fixture coordination. |
| Authority/capabilities | Local authorized host-control versus Remote device projection, supported structured families, deny-only/Stop behavior and policy for unsupported tools. Colocation alone is not authority. |
| Deadline/follow-up | Clock/expiry source, restart handling, late-answer routing and whether queue is actually supported. |
| Test ownership | Shared-service cases plus controller held-ack schedules and UI keyboard/accessibility fixtures. Include same-card attempt replacement, changed selection during ambiguity, host switch with reused IDs, stale cleanup, response/SSE reordering and unknown receipt recovery after disk reopen/relaunch. |

The host cases HOST-QUESTION-002/003, HOST-STRUCTURED-002/003, HOST-STALE-002 and HOST-ACK-003 are starting oracles with documented limits. They do not replace native UI/controller fixtures or prove all rich detail families. Root retains cross-lane types, manifests and protocol ownership; this document makes no implementation assignment.
