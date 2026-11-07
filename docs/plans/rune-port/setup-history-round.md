# Native setup and active-history round

Status: implementation in progress, 2026-11-07. Common baseline `ea8f65dc44284077c527e6731c0ad1a0243b3684`; frozen Aiden reference remains `f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc`. Installed build 4 is unchanged until a new artifact passes acceptance.

## Parallel ownership

- Host worktree: durable profile/onboarding state using the original desktop policies and device-local formats; existing validated provider auth; no new public Remote contract.
- UI worktree: Profile, Provider and Tour, with separate workspace setup; exact-reference light/dark captures and keyboard/back/cancel/resume/error fixtures. Only shipped capabilities may be advertised.
- Platform worktree: existing run-checkpoint opt-in, active-run admission, snapshot replacement, saved-history reconciliation and terminal handoff; then private setup/controller assembly.

## Agreed private setup seam

`onboarding.get`, `onboarding.saveProfile`, `onboarding.setStep` (provider) and `onboarding.finish` return the original V2 onboarding snapshot, saved profile name, offline usable provider/model inventory and opaque launch/revision owner. Mutations serialize and require the current revision. Name storage is a display preference; no prompt injection is added. Authentication retains the original validator and sole durable credential commit. Skipping is explicitly Deferred, never Completed. Workspace setup follows onboarding and is not a new completion requirement. All network work remains foreground and explicit.

UI intents echo the root binding and revision; drafts cannot mark readiness. New native UI is not exposed until private setup, state ownership and interactions are integrated and reviewed.

## History acceptance

Request `Aiden-Run-Checkpoint: 1` on both existing run-feed routes. Restore a bounded checkpoint prefix atomically before later deltas. Snapshot cursor zero/reset, duplicate/out-of-order frames, equal terminal sequence and foreign identity follow the existing published contract. Saved history and question recaps reconcile without stopping the observer or losing newer live tokens. Terminal refresh replaces live output only on authoritative success; a failed read preserves readable output. Send stays disabled while active-run discovery or an interrupted feed leaves admission unknown. Navigation/host changes invalidate stale reads.

Reasoning/timeline are retained for history identity, not yet a complete rendered activity interface. Continuous external-run discovery, rich approvals, queue/steer, permissions, attachments, browser/terminal, voice and Bots remain separately cataloged gaps. No numerical UI/backend parity claim follows from this bounded round.

## Gates

Each lane runs meaningful focused behavioral tests and gets an independent GPT-6.1 Sol high review of its immutable candidate. Root then integrates and reviews the composed result. CLI/mobile/window tests are scheduled rather than run concurrently under load. A packaged build needs exact-source/artifact checks and native interaction acceptance. Hosted CI, real-provider accounts, signed distribution and full parity remain separate gates.

## History review correction

Initial candidate `31cba100` passed 162 native cases; independent GPT-6.1 Sol high review found two P2 races. Successful history GETs could lack an unsaved current reply, and persisted replies could arrive before queued SSE suffixes. Both schedules reproduced in behavioral RED tests. The correction keeps one live generation until terminal, fences stale reads and requires current saved-reply evidence before removing visible output. Missing saved output blocks Send; Refresh retries that history read without clearing output or changing its owner. Legitimate no-output terminal responses settle normally. The original failures and corrected logs are retained under `build/rune-setup-history/`.

Focused mobile consumers: Android ForeignRun and RemoteClient 60 passed; iOS 11 selected checkpoint, retained-prefix and history-handoff cases passed with zero skips. Source was unchanged in both clients. The dedicated simulator was removed and absence verified. These are local consumer gates, not physical-device/live-account acceptance. A fresh corrected-source review is required before acceptance.

A second review pass identified that a new saved assistant ID alone does not bind a reply to its run: completed retained runs can already be in initial history, and a later generation could be new. Both schedules reproduced RED. Handoff now requires the original terminal `done.messageId` or matching generation identity; thirteen focused history cases pass. Private availability uses `{id, modelCount}` rather than copying all model IDs into the 65,536-byte pipe; the ordinary model catalog retains full model selection. Backend boundary review and composed onboarding remain pending.

## Bounded history and model acceptance

Independent GPT-6.1 Sol high confirmation clears history through `b5f568a9` and private DTO through `35ecb2bd`. Independent checks: thirteen history, five checkpoint HTTPS and eleven private-model cases pass. The [validation summary](evidence/setup-history/history-model-validation.json) retains exact source and log hashes, mobile results and limits. Native onboarding UI/private host composition remains in progress. Installed build 4 is unchanged.

## Setup assembly checkpoint

Reviewed backend core `3a291233` / receipt `a34c49a6` and native UI `5393ec89` are assembled in the platform worktree. The combined baseline passed 202 Rust cases. The unchanged canonical CLI chain, with the new embedded-setup file registered, passed 289 cases with zero failures and three existing macOS PTY skips in 122.139 seconds under Node 22.23.4. Backend store uncertainty and complete-frame preflight findings have retained RED/GREEN evidence in the host review.

Assembly review found that uncertain current auth acknowledgments must retain the original flow, just as cancellation does. The corrected controller retains the owner until a different authoritative prompt or terminal event establishes progress, and never repeats an answer. Eight private-pipe controller cases cover that policy, stale prompts, cancellation cleanup, partial saves and host replacement. The managed Runtime driver now types the real profile field and clicks actual provider controls, resolves the exact added folder workspace and selects it before chat. Native-owned Node composition and fresh corrected-source review remain pending.

Root screenshot comparison confirmed remaining branding, stepper and footer differences. A separate measured UI polish round is active; prior immutable captures are retained. No 95 percent UI or full backend parity claim follows from these checks. First-time keyless discovery, the portable global instruction root, rich approvals, queue/steer and complete activity presentation remain explicit gaps.

## Build 5 preparation

Corrected independent native-owned setup composition passed in 2.848 seconds on native source `4dc51fe2`, with one completion and every persisted/workspace/revocation/cleanup oracle passing. The first fixture-only string-versus-structured-content failure remains retained; its strict decoder correction has independent review and five pure tests. Root also reproduced and fixed Profile Back/edit/Next routing against the reference: a successful profile save always returns to Provider, even when previous provider readiness survives. The corrected nine-case controller suite passes.

UI polish through `a84a746c` has independent source confirmation, 76 UI cases and 46 renders including the actual 680-pixel minimum. It restores the Aiden icon, compact progress circles, shared footer actions/separators, shadow and measured type roles. Full-product hard gates and unmeasured rubric slots remain open. Build script now stages version 0.2.0 build 5; no installed build 5 is claimed until artifact acceptance.

## Packaged acceptance observations

Frozen build 5 source is `9e220df3de17bd96269fb713a5dc9f6fcdc426cf`. Source gates passed 209 Rust tests, all-target compilation, 835-file SDK projection verification, four platform, thirteen Python UI and 32 tooling cases. The exact packaged setup journey, native question composition, relocated offline host smoke and sixteen PNG/tree scenes pass. Artifact/install acceptance remains separate.

Canonical CLI first passed 289/0/3; after five new pure fixture-oracle cases were registered, one run failed with CERT_SIGNATURE_FAILURE (293 pass, one fail, three existing PTY skips). Its original handshake material was not captured. Test-only handshake instrumentation and its negative self-test then passed the complete chain (295/0/3). A bounded standalone sample passed 32 fresh unique CA profiles and 64 authenticated reads, including 32 handshakes and 32 socket reuses, without reproduction. Neither result fixes or waives the original intermittent failure. No speculative production TLS patch, retry or deadline increase was made.

The packaged HTTPS controller initially rejected two inaccurate fixture assumptions: a saved reply ID differed from done.messageId, and cancellation omitted the saved partial reply and its generation timeline. Original server source confirms timeline-before-cancel persistence. Fixture corrections retain strict ownership, all existing assertions and deadlines; both initial failure logs remain in build/rune-setup-history.

## Local delivery checkpoint

[Build 5](setup-build5.md) is installed and locally validated. Native onboarding, original setup persistence and bounded active-run history are delivered; numerical parity, the intermittent TLS bug and broader acceptance remain open. This round is a bounded delivery within the active outcome-parity plan, not completion of that plan.
