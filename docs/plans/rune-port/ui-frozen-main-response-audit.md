# Frozen-main UI and response audit

2026-11-06. UI lane B audited local Git objects without merging main or the unaccepted reconciliation candidates. Accepted Rune source baseline is `068121efa542ee975f0346785109211d5d2a116a`. Electron reference A is `bc663001f5efe88e94d26be8d2e7828ed92cfec4`; inspected frozen main B is `f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc`. This delivery changes documentation and audit receipts only. It does not implement responses, advance the accepted baseline, recapture screens or replace the installed app.

The four settled daily-chat reference views already come from exact B. They remain usable for that bounded layout comparison. Questions, approval scopes, replay and uncertain receipts need separate evidence. No capture establishes 95% fidelity or complete interaction/accessibility parity. The candidate scoring rubric remains unfrozen.

## Capture disposition

| Evidence | Disposition against B |
| --- | --- |
| `evidence/ui-chat-slice/reference-f7dc35c0/chat{,-minimum}-{light,dark}.*` | Retain. Exact B archive and tool receipts, neutral pointer, blurred chat input, reduced motion and settled synthetic content are recorded in the manifest. PNG, geometry and ARIA hashes were rechecked for this audit. These are four rest states, not streaming or response interaction coverage. |
| `evidence/ui-chat-slice/reference-bc663001` and older Round 0 A captures | Preserve as historical A. They cannot independently establish B parity. Onboarding/gallery/settings additions are already enumerated in the Round 0 inventory. Any claim about those changed screens must use B and the relevant state. No old score is silently replaced. |
| `evidence/ui-editor-cap/native` | Retain as corrected native short-fixture evidence. All eight PNGs match the earlier short fixtures byte for byte. The separate long-draft RED/GREEN evidence supersedes the earlier 180px maximum with the accepted 147px seven-line bound. A short still cannot prove that bound. |
| Earlier daily-chat native `before` and pre-correction results | Historical measurement only. Do not use the old 180px growth behavior as the accepted contract. |
| Root's installed e917 render/host smoke | Retain under its own delivery receipt. It does not establish current-main runtime equivalence, paired question/approval states, VoiceOver or complete interaction parity. |
| Questions, scope menus, malformed/host-only approvals, stale replies and unknown outcomes | Never captured in this Rune slice. These are open gaps, rather than invalidated passing evidence. |

The [audit receipt](ui-response-audit-evidence.json) records source blob identities and rechecked artifact hashes. Existing manifests and PNGs were not edited. The [daily-chat record](ui-chat-layout-slice.md), [cap correction](ui-editor-cap-correction.md) and [root integration record](ui-chat-integration.md) remain the owning dated evidence.

## Source changes that limit extrapolation

The inspected paths and both immutable blob IDs are in the receipt. These findings compare A with exact B, not a later working candidate.

| Source | Observed change and consequence |
| --- | --- |
| `renderer/main/chat-pane.tsx`, `chat-layout.tsx`, `components/composer.tsx`, `markdown.tsx`, `shared/appearance.ts` | Unchanged in this comparison. This supports retaining the exact-B settled layout evidence; it does not prove every dependency or state equivalent. |
| `renderer/styles.css` | Changed hunks concern settings group headings and removal of settings computer-use container layout rules. No chat/composer palette or geometry hunk was found. A changed global stylesheet alone does not invalidate every chat still. |
| `components/message-bubble.tsx`, `message-list.tsx` | New replayed-text-length propagation, including text-block offsets, affects streaming reveal. Add replay/checkpoint/truncation states before claiming equivalent streaming presentation. |
| `lib/hosts/remote-chat-session.ts`, `remote-stream-translator.ts` | Window refresh sequencing and live-frame handoff changed. Checkpoints hydrate reply/reasoning/timeline content; replay length and incomplete reasoning are tracked; idle can settle an orphan run. Settled short content does not cover reconnect, stale refresh, truncation, reasoning-only or timeline-only handoff. |
| `components/chat-approval-card.tsx` | The only A-to-B hunk changes the always-rule destination to `Settings → Bots & Approvals → Tool approvals`. An A capture of that hint would be stale for B. None of the four settled chat views exposes it. |
| Question composer, recap, expiry notice and `shared/ask-user-question.ts` | Unchanged. Their existing interaction contract still needs a Rune implementation and native evidence. Absence of source drift does not close this gap. |
| `shared/tool-approval-scope.ts` | B adds separate Bot rule families. Do not infer that generic chat/always scopes authorize Bot, connection, site or run grants. |

Owning reference sources are available at [frozen B](https://github.com/sambitcreate/aiden-agent/tree/f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc). The source paths above are immutable Git-object audit inputs, even where the accepted checkout still has older code.

## Question states and interactions to preserve

These are source-derived requirements from B, not executed Rune behavior. The executed shared-service subset and its limits are documented in [host-response-contracts.md](host-response-contracts.md).

| Proposed case | Required native behavior | Evidence still needed |
| --- | --- | --- |
| UI-Q-01 pending single/multi | Display up to four questions, each with two to five options. Preserve raw option labels as wire identity and `questionIndex`; strip the recommended suffix only for display. Recommended preselection does not submit. Keep drafts per bound prompt. | Render and drive single/multi, recommended, long text, empty and changed prompt at both sizes/themes. HOST-QUESTION-002 covers a shared-service subset. |
| UI-Q-02 navigation/custom/skip | Tabs support arrows/Home/End. Digits select/toggle only outside text editing. Enter on a selected single-choice row commits the current question; Enter on an unselected row selects it first. Multi-choice Enter toggles. Command/Control-Enter commits the current answer only when eligible and outside custom editing/composition. Commit advances to the next question or submits on the final question. Custom Enter commits trimmed text, Shift-Enter inserts a newline, Escape exits custom editing while preserving its draft. Escape outside custom skips the current question. | Real keyboard and IME checks, focus restoration, retained drafts across tabs and prompt replacement. |
| UI-Q-03 wire validation | Omit skipped indices and empty multi answers. Do not invent a skipped answer kind or send an empty multi array. Custom text is bounded at 4000 characters. Close questionnaire sends cancellation with no answers; it is distinct from Skip and global Stop. | Validated controller adapter plus negative fixtures for duplicate indices, foreign labels, oversize custom text and stale prompt. |
| UI-Q-04 expiry/restart/recap | Announce the final 30 seconds once. An expired/restarted answer becomes an explicit follow-up offer, with Send or Queue where supported and Discard. It must not submit against the old prompt. Show settled answers, custom/multi/skipped/dismissed/expired outcomes accurately. | Authoritative deadline policy, late-answer/new-turn route and queue availability assigned by root; paired expiry, late-offer and recap captures. |
| UI-Q-05 sending/replacement | Disable response controls while the owned attempt is pending. A late reply after Stop, navigation, host activation or prompt replacement cannot settle or unlock the replacement. | Native held-response fixtures. HOST-QUESTION-003 proves the server access race only. |

Desktop `AskUserQuestionResponseV1` includes version and prompt identity. The existing Remote request body is only `{cancelled, answers}`; identity is routed, and the receipt has `promptId` and `resolvedAt`. Desktop `expiresAt` may be absent; Remote pending snapshots require it. `timedOut` is main-owned and must not be accepted as a UI-selected outcome. Root must own this adapter rather than sending the desktop object verbatim.

## Approval states and interactions to preserve

| Proposed case | Required native behavior | Evidence still needed |
| --- | --- | --- |
| UI-A-01 basic and offered scopes | Show exact command/file target and effects. Offer Allow once and only the broader scopes admitted by the host and detail family. Chat scope concerns the same normalized target while the app remains open; always persists the narrow workspace rule until revoked. File permission can cover later arbitrary writes to that file, not just the displayed patch. | Typed admission/projection, exact copy, menu navigation, remembered-rule destination and scope serialization tests. HOST-STRUCTURED-002 covers one exact-command rule through a fixture consumer. |
| UI-A-02 structured details | Preserve schedule, automation, workspace-write, MCP mutation, shell, run-grant, form-fill and classifier distinctions. Special families can remain once-only even when plain approvals offer remembered scopes. Form-fill exclusions and computer-use setup need dedicated typed paths if supported. | Family inventory, capability gates and root-approved response options. The existing Remote shape must not be assumed to support every desktop option. |
| UI-A-03 restricted/malformed | Honor `canAllow=false`. Missing or invalid privileged details cannot degrade into a generic allowable card. Keep Deny/Stop recovery where authorized. A colocated native UI does not itself grant host authority, and a headless host has no assumed Electron fallback. | Host-control versus device-projection policy assigned by root. HOST-STRUCTURED-003 verifies device deny-only behavior for one subagent-shell case. |
| UI-A-04 shortcuts/focus | Start with safe Deny focus. Advertise named actions and scope menu. Enable approval shortcuts only for the current eligible card with an empty composer; disable during response and specialized computer-use setup. Keep long details scrollable with actions reachable. | Keyboard, screen reader and minimum-window fixtures for each admitted family. |
| UI-A-05 stale/unknown | Keep prompt state distinct from receipt state. SSE can settle a prompt while its HTTP result remains unknown. Never label an unknown outcome as success, restore a captured card or create a fresh attempt key for the same intent. An old acknowledgement must not clear new busy/receipt state. | Per-attempt controller fixtures across host/target replacement and disk reopen. HOST-STALE-002 and HOST-ACK-003 cover server effects, not this UI lifetime. |

HOST-ACK-003 executes a difference between A/checkpoint and B after outcome-write loss. D011 chooses B's unknown-on-retry policy. This audit proposes that target; it does not change the accepted 068 runtime or its historical test expectation. Shared-service tests do not establish external tool execution, all rich approval families, production rule admission, crash durability or native acknowledgements.

## Accessibility and visual acceptance gaps

Question tabs need selected state and panel relationships; single choices need selection announcements and multi choices need checkbox state. Custom text needs a persistent label and error association. Response status must announce sending, rejection, expiry and uncertainty without announcing each timer tick. Restore focus to the still-current control or a deliberate replacement target, never an old host's element.

Use Aiden semantic fills and shared action shapes. Do not add decorative choice/status borders. Text inputs keep the resting border and use input-background/caret focus states; non-text keyboard controls retain the neutral focus-visible ring. Reduced motion must leave a complete still state. No brain icons or raster onboarding art are proposed.

The existing ARIA captures describe Electron's settled chat only. Rune questions/approvals need actual keyboard, VoiceOver, focus order, disabled actions, text zoom/long content, light/dark, minimum-window and real IME evidence. None is credited by this audit.

## Boundary and next ownership

The [callback proposal](ui-response-boundary-proposal.md) describes the intended `ui.rs` inputs and intents. It requests root assignment for authority projection, typed snapshots, stable attempts/receipts, daemon responder lifetime, transport serialization, deadline and follow-up policy, capability admission and behavioral fixtures. No callback name or wire change is accepted by this document.

UI activation/navigation ownership is ephemeral; the unresolved attempt's identity and immutable response payload must survive relaunch under root's durable storage policy. Invalidating a UI binding must not delete that receipt. A changed answer or scope cannot reuse its key with a changed body, and ambiguity cannot authorize a fresh key.

No plan status changed. Root retains the plan index, reconciliation/CI gate, manifests and installation. After a fresh independent GPT-6.1 Sol high review, this lane stops at the documentation handoff until root publishes an accepted baseline and assigns implementation boundaries.
