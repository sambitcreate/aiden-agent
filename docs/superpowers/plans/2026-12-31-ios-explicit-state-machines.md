# iOS explicit state machines

Owner request, 2026-12-31: turn every implicit state machine in the iOS app into an explicit one. Six readers covered the app source, two more tried to refute each find, and one planned the order. 163 were kept, 17 refuted. Nothing was run for this survey: bugs listed here were found by reading and each needs a failing test first.

An implicit machine is one lifecycle whose phase has to be worked out from several stored values, or is set by hand from many places. Independent flags and Remote contract types are not.

## Pattern

Copy `ComposerVoiceInputReducer` (ios/AidenOnTheGo/Features/Chat/ComposerVoiceInputController.swift): a pure value type with `private(set) state`, session-fenced events, returned effects, one `transitionToIdle` that drains every owned resource, and a controller with one `apply(_:)`. `AidenHostConnectionLifecycle` and `AidenDurablePendingMutation` follow the same discipline. Those use one mutating method per event; new machines use an Event enum and one function.

SHAPE
`struct XMachine: Equatable, Sendable`, in its own file or a small model file. No SwiftUI, Task or client inside.
- `enum State`: cases carry their data and their token (stream id, send key, request id, or a counter that is never reused).
- `enum Event`: every async result carries the token it was issued with.
- `enum Effect: Equatable`: start, cancel, persist, haptic and so on.
- `private(set) var state` and ONE `mutating func handle(_ event: Event) -> [Effect]`, an exhaustive switch over (state, event) with no catch-all `default`. Time arrives in the event, never from `Date()`. One private exit function drains owned resources.

STALE AND ILLEGAL EVENTS
- Token does not match: ignored, state unchanged, no effects. This is normal.
- Event not allowed in this state: state unchanged, no effects, and recorded through one DEBUG-only trace that tests assert on. Never `assertionFailure`: late UI callbacks are normal.

OWNER
- The @MainActor model holds the machine and runs effects in one `run(_:)`. Task handles sit beside the machine in a token-keyed TaskSlot, never in the Equatable state.
- The machine is `@ObservationIgnored`. Existing property names stay as Equatable values written only when they change, so views, tests and `.task(id:)` keys keep working.
- Hot values stay outside the enum: reveal ticks, video frames, scroll offset, drawer progress, audio levels, draft text.

DO NOT MERGE SEPARATE FACTS
Mute and system pause, load and mutation, observation and recovery, approval and question can all coexist. Give each its own machine or value.

SHARED TYPES
- All in `ios/AidenOnTheGo/Models/AidenStateMachineSupport.swift`. `AidenTaskSlot` holds a machine's task under its token, and `AidenMachineTrace.refused` is the DEBUG-only trace.
- Plain loads: `AidenReadPhase<Value>` (idle, loading, loaded, failed; keeps the last value).
- Keyed requests: `AidenKeyedRequest` and `AidenKeyedReadCache`.
- Optimistic edits: `AidenPendingEdits` (confirmed value plus ordered pending edits; shown value = replay).
- Durable sends keep `AidenDurablePendingMutation`.

COMMIT ORDER PER CONVERSION
1. Characterization tests on the owner, green on today's code.
2. The conversion, no behaviour change, plus an event-by-state table test (stale token and illegal event for every state).
3. Each live bug as its own commit with a failing test. If step 1 would pin a bug, name that test as pinning it and flip it here.
4. Only then the visual change.

## Order

### Wave 0: shared scaffolding

First, before every other wave. One owner. Start only after the foundation agent has committed its current edits to project.pbxproj and check-ios-shipping-target.test.mjs, because both files are modified and uncommitted now.

- [x] `chat-background-refresh-slots` in project.pbxproj, check-ios-shipping-target.test.mjs

### Wave 1: model-only lanes

After wave 0, in parallel with the foundation kit work and with wave 2, and before the UI slice named in each lane. No two lanes share a file. One owner per lane; ids inside a lane run in the order listed.

- [x] `io-live-call`, `io-live-audio-engine` in AidenLiveVoiceCallModel.swift, AidenLiveVoiceAudioEngine.swift
- [x] `io-hold-to-talk` in AidenComposerSession.swift
- [x] `io-network-route-switch` in AidenNetworkPath.swift
- [x] `io-simulator-frame-stream`, `io-simulator-input-socket`, `remote-simulator-viewer-session` in AidenSimulatorStream.swift, AidenSimulatorViewerModel.swift
- [x] `remote-connection-state-adoption`, `remote-workspace-save-lane` in AidenRemoteCoordinator.swift, AidenHostConnectionLifecycle.swift
- [x] `shell-inbox-poller`, `shell-inbox-hint-stream`, `shell-inbox-workspace-lookup` in AidenUnifiedInboxStore.swift
- [x] `shell-pending-prompt-row` in AidenPendingPromptLoader.swift
- [x] `remote-home-chat-list-load`, `remote-home-pagination`, `remote-home-row-edits` in AidenHomeModel.swift
- [x] `shell-keep-awake` in AidenKeepAwakeModel.swift
- [x] `remote-usage-bot-spend-request`, `remote-usage-overview-request` in AidenUsageByBot.swift, AidenUsageOverview.swift
- [ ] `remote-routine-feed-fetch` in AidenScheduledRunNotifier.swift. Left as it is: each computer's fetch is already one value (none out, or out with its waiters), and how fresh the saved items are is a separate fact.
- [x] `shell-new-work-creation` in AidenNewWorkChatFlow.swift
- [x] `chat-read-aloud` in AidenReadAloud.swift
- [x] `chat-camera-session` in AidenAttachmentCamera.swift
- [x] `chat-workspace-chat-list-load` in AidenWorkspaceChatsModel.swift
- [x] `chat-jump-button` in AidenChatScrollPolicy.swift
- [x] `chat-gallery-save`, `chat-full-size-image-load` in AidenChatImages.swift
- [x] `bots-peers-visit-and-load`, `bots-peers-draft-review`, `bots-peer-exchange-stop`, `bots-peer-evidence` in AidenBotPeersModel.swift. `bots-peer-exchange-stop` was left as it is: the request is already a durable mutation, and the two facts beside it can both hold.
- [x] `bots-open-work-load`, `bots-open-work-evidence`, `bots-open-work-draft-review` in AidenBotOpenWorkModel.swift
- [x] `bots-watch-auxiliary`, `bots-watch-draft-review` in AidenBotWatchModel.swift. The one side job stays a single flag: nothing asks which job runs.
- [x] `bots-routine-models-draft-review` in AidenBotRoutineModelsModel.swift
- [x] `bots-resume-consent` in AidenBotResumeModel.swift
- [x] `bots-generated-avatar` in AidenBotGeneratedAvatarLifecycle.swift
- [x] `models-live-activity-content-phase`, `models-live-activity-run-card` in AgentRunActivityAttributes.swift, AidenRemoteLiveActivityManager.swift
- [x] `models-foreground-intent-claim` in AidenAppIntents.swift
- [x] `models-bot-search-run` in AidenSearchModel.swift
- [x] `io-chat-rename-receipt` in AidenChatCache.swift
- [x] `models-app-control-read`, `models-app-proposal-read` in AidenChat.swift

### Wave 2A: AidenChatViewModel

Starts with wave 1. One owner, strictly one step after another. Steps 1-2 before chat 4 and 5 and bots 3; steps 3-6 before chat 6; step 7 before chat 7 and before 2B step 6; the rest before chat 8 and home 5.

- [x] `chat-background-refresh-slots`, `chat-progress-observation` in AidenChatViewModel.swift. Task slots, with no states of their own: each only runs or doesn't.
- [x] `chat-prompt-cards` in AidenChatViewModel.swift, AidenChatViewModel+ForeignRuns.swift. The approval only: a question's card and the answer on its way can each hold without the other.
- [x] `chat-pending-send-recovery` in AidenPendingSendCoordinator.swift, AidenChatViewModel.swift
- [ ] `chat-send-lifecycle` in AidenChatViewModel.swift, AidenChatMutationSubMachines.swift. Left as it is: a send and guidance for the last run can overlap, and the rest is one function whose flag can't outlive it.
- [x] `chat-foreign-run-observer` in AidenForeignRunObserver.swift, AidenChatViewModel+ForeignRuns.swift
- [x] `chat-owned-stream` in AidenChatViewModel.swift
- [x] `chat-attachment-staging`, `chat-upload-revocation` in AidenChatViewModel.swift. `chat-upload-revocation` was left as it is: one revocation can be owed while another is handled, so they are two facts.
- [x] `chat-model-selection-provenance`, `chat-model-catalog-load`, `chat-launch-send` in AidenChatViewModel.swift. `chat-model-catalog-load` was left as it is: one read at a time and one flag, that it ended by itself.
- [x] `chat-transcript-load`, `chat-progress-projections`, `chat-composer-suggestion-loads`, `chat-presented-alert`, `chat-continue-in-new-chat` in AidenChatViewModel.swift, AidenChatViewModel+ComposerPower.swift. `chat-transcript-load` and `chat-continue-in-new-chat` were left as they are: each is a few facts that can all hold at once, with one writer each, and the second one's key already has its machine.
- [x] `chat-live-text-reveal` in AidenChatViewModel.swift

### Wave 2B: AidenBotSessionModel

In parallel with 2A, a second single owner, strictly one step after another. Steps 1-2 before bots 3 and chat 4 and 5; step 3 before bots 4; steps 4-6 before bots 7. Step 6 waits for 2A step 7.

- [x] `bots-approval-answer` in AidenBotAnswerMachines.swift
- [x] `bots-waiting-card-answer`, `bots-plan-response` in AidenBotAnswerMachines.swift
- [x] `bots-turn-control-intent`, `bots-issue-action` in AidenBotAnswerMachines.swift
- [ ] `bots-entry-card-response`, `bots-connection-request` in AidenBotSessionModel.swift. Left as they are: each answer goes out once per card, and its late result is checked against the card itself, so there is no state to go stale.
- [x] `bots-outbox-restore`, `bots-outgoing-message` in AidenBotOutboxMachines.swift
- [ ] `bots-outbox-flush` in AidenBotSessionModel.swift. Left as it is: a send and the timer for the next try can both be running, and whether a message waits for its turn belongs to the message.
- [x] `bots-session-feed-connection` in AidenBotFeedMachine.swift
- [x] `bots-attachment-batch` in AidenBotAttachmentBatchMachine.swift
- [ ] `bots-draft-restore` in AidenBotSessionModel.swift. Left as it is: the saved draft is read once, and the words typed meanwhile decide against it.

### Wave 3: machines owned by views

With the UI slice named in each item, by the SAME builder, as that slice's first commits. Move each machine out of the view into a small testable model file. Slices run in parallel except where an item names one shared owner.

- [x] `remote-pairing-attempt`, `remote-qr-scanner-session` in AidenPairingView.swift
- [x] `models-new-chat-link`, `models-scene-foreground-refresh` in ContentView.swift, AidenSceneRefreshGate.swift
- [x] `shell-run-on-choice` in AidenRunOnSheet.swift
- [ ] `chat-screen-lifetime`, `chat-detail-presentations` in AidenChatDetailView.swift
- [ ] `chat-browser-recording-card`, `chat-visual-viewer-presentation` in AidenChronologicalTranscript.swift
- [ ] `chat-app-control-panel`, `chat-app-proposal-card` in AidenChatCards.swift
- [ ] `remote-background-jobs`, `remote-spending-notice` in AidenBackgroundJobs.swift, AidenSpendingNotice.swift (`models-agent-roster-navigation` [x] in AidenChatProgress.swift)
- [ ] `chat-attachment-picker-overlay`, `chat-attachment-picker-library`, `chat-photo-asset-thumbnail` in AidenAttachmentPicker.swift
- [x] `bots-home-load`, `bots-home-create-sheet`, `bots-home-preset-start` in AidenBotsHomeView.swift
- [x] `bots-create-catalog` in AidenBotCreateView.swift. `bots-create-attempt` in AidenBotCreateFlow.swift is left as it is: each pairing's attempt is already one value, stored before it is sent and settled by its own key.
- [ ] `bots-chat-start-and-feed`, `bots-chat-route` in AidenBotSessionChatView.swift
- [x] `shell-bot-route-load` in AidenBotsTabView.swift
- [x] `bots-profile-load`, `bots-profile-identity-edit`, `bots-profile-pause`, `bots-profile-route` in AidenBotProfileView.swift
- [x] `bots-advanced-load`, `bots-chat-activity-save`, `bots-messaging-section-save`, `bots-messaging-store` in AidenBotAdvancedView.swift
- [x] `bots-allowed-list` in AidenBotAllowedView.swift
- [x] `bots-memory-load`, `bots-memory-edits` in AidenBotMemoryView.swift
- [x] `bots-routines-list`, `bots-routine-editor-save`, `bots-routine-directory-load` in AidenBotRoutinesView.swift, AidenBotRoutineModelsView.swift
- [x] `remote-bot-chat-tools-load`, `remote-bot-files-document` in AidenBotChatToolsView.swift
- [x] `remote-directory-rename-draft` in AidenWorkspaceDirectoryView.swift
- [x] `remote-folder-browser-load` in AidenFolderBrowserView.swift
- [x] `remote-git-review-load`, `remote-git-mutation`, `remote-git-diff-compare`, `remote-workspace-file-document`, `remote-workspace-file-index`, `remote-workspace-folder-pages` in AidenWorkspaceEnvironmentView.swift
- [x] `remote-git-push` in AidenWorkspaceGitView.swift
- [x] `remote-visual-viewer-page` in AidenVisualViewer.swift
- [x] `remote-workspace-access-switch`. The switch is gone: access is chosen in Workspace Settings, and its draft asks before Save
- [x] `remote-mac-speech-models`, `remote-settings-per-computer-readings` in AidenMacTranscriptionSettingsView.swift, AidenAppSettingsView.swift
- [x] `chat-agent-slider-settings-load` in AidenAgentSliderSettingsModel.swift
- [x] `remote-approval-mode-load`, `remote-approval-rules-writes`, `remote-approval-picker-load` in AidenApprovalSettingsModel.swift, AidenApprovalSettingsView.swift
- [x] `remote-providers-load`, `remote-provider-creation-save` in AidenProvidersView.swift
- [x] `shell-machine-forget` in AidenMachinesView.swift
- [x] `remote-scheduled-list-load`, `remote-scheduled-enabled-sync`, `remote-scheduled-editor-inventory`, `remote-scheduled-preview`, `remote-scheduled-detail-runs` in AidenScheduledTasksView.swift
- [x] `remote-scheduled-assistant-chat-start` in AidenScheduledTasksListView.swift
- [x] `shell-home-machine-aim`, `shell-home-send`, `shell-home-draft-restore`, `shell-home-composer-focus` in AidenHomeView.swift, now the `AidenNewChat…Machine` files
- [x] `remote-new-chat-agent-label` in AidenNewChatSheet.swift, now AidenNewChatAgent.swift
- [x] `shell-chat-autostart`, `shell-chat-route-load`, `shell-drawer`, `shell-sheet-handoff` in AidenAppShellView.swift, AidenAppNavigation.swift, AidenDrawerView.swift, now in their own machine files

### Wave 4: last and optional

After every UI slice has landed and the full unit suite is green. Each is its own commit or PR. Skipping any of them loses no fix that is known to matter.

- [ ] `shell-dock-loupe` in AidenDock.swift
- [ ] `chat-scroll-gesture-session` in AidenChatScrollPolicy.swift
- [ ] `io-chat-cache-presence` in AidenChatCache.swift
- [x] `remote-memory-switch` in AidenMemorySettingsModel.swift

## Left as they are

- `shell-hold-to-talk`: Already a value type changed only by its own tested transition methods. If the VoiceOver spent-action case proves real, fix it on its own.
- `remote-workspace-settings-draft-field`: A three-way merge with one `follow` function, not a lifecycle over time. At most a generic Field type.
- `chat-detail-presentations`: Do not make ONE enum: these are independent sheets on different levels. Only its three pairs convert, in wave 3.
- `bots-chat-route`: Do not make ONE route: it mixes pushes, sheets, a dialog and an importer. Only the exclusive routes convert, in wave 3.
- `shell-confirm-cover`: Split on purpose between presenter and stage, few writers, no bug found.
- `shell-dock-recents-cover`: Same split between presenter and stage; no bug found.
- `models-latest-value-throttle`: Small, private and tested, on the token path. Whether it is open is decided by the clock, so a stored phase would add a second truth.
- `shell-tab-switch-probe`: Diagnostics only; no behaviour a person sees.
- `bots-delete-queue`: All changes already happen in one method and no bug was found.
- `chat-run-input-receipt`: A short message shown or hidden with a token; no contradictory state was found.
- `chat-footer-reveal`: Already one value type with three events; converting only folds timestamps.
- `shell-list-scroll-restore`: Already a value type with three mutating functions; no bug found.
- `shell-git-review-phase`: The screen only receives inputs. The lifecycle belongs to its caller and is covered by the Git ids in wave 3; pass it a phase then.
- `models-aurora-work-lifecycle`: AidenAuroraState is already pure with two mutators. It is one of the models to copy, not to convert.

## Likely bugs

- STATUS: every entry was found by reading code; none was reproduced. Each needs a failing test first and its own commit, separate from the conversion. Wave 1 is the exception: the bugs listed for its machines were proven and fixed, except `io-live-audio-engine` (it couldn't be made to fail). In wave 2B, the bugs listed for `bots-approval-answer`, `bots-turn-control-intent` and `bots-session-feed-connection` were proven and fixed. Checking that feed turned up three more, also proven and fixed: a message that waited stayed unsent when the feed resumed with nothing missed, a frame from before a wake ended its grace, and a late first frame stopped a message on its way. READ AGAIN marks those whose code I rechecked at HEAD 2670f18c7c; the rest rest on the earlier checker's verdict.
- FIX FIRST: shell-home-machine-aim: Home's computer chip can leave the computer the person picked, so the message goes to the wrong Mac.
- FIX FIRST: bots-advanced-load (READ AGAIN): `.task(id: sessionIdentity.pairing)` in AidenBotAdvancedView calls `reset(for:)` on every appearance, so returning from a pushed page loses unsaved edits. AidenBotProfileView has the missing `startedPairing` guard.
- FIX FIRST: remote-workspace-file-document (READ AGAIN): `AidenWorkspaceFilesModel.save` sets `document` and `draft` from the answer without checking that the same file is open or that the person kept typing.
- FIX FIRST: remote-bot-files-document: opening a Bot file has no token, and typing during a save is lost.
- FIX FIRST: io-hold-to-talk (READ AGAIN): in AidenComposerSession, release during the start and hold again. The second hold returns early while the mic is busy, then the first start sees no hold and ends the recording.
- FIX FIRST: chat-send-lifecycle: `canSend` ignores run input that is still being submitted.
- FIX FIRST: chat-owned-stream: if the phone is revoked just after a send is accepted, the chat stays queued.
- FIX FIRST: chat-pending-send-recovery: the automatic resend can be lost with wrong wording, and Return cancels the countdown.
- FIX FIRST: chat-prompt-cards: tapping an expired approval leaves the chat waiting with no card, and a cancelled answer to a run started elsewhere is never marked unconfirmed.
- FIX FIRST: bots-approval-answer: Allowed stays on screen for an answer that failed after the feed reopened.
- FIX FIRST: shell-pending-prompt-row: an answer that returns after its row left the list is never reported, and a timed-out read is not tried again.
- FIX FIRST: remote-pairing-attempt: a refused certificate pin shows nothing and the scanner is gone.
- FIX FIRST: bots-routine-editor-save (`createKey` use READ AGAIN): after an uncertain failure the same idempotency key is sent with an edited body.
- FIX FIRST: remote-git-push: an old capability can open the push confirmation.
- FIX FIRST: remote-git-mutation: a change can overlap a refresh, and a pending key can be replaced.
- chat-foreign-run-observer: the reconcile task is never cleared when fenced, which blocks later ones.
- bots-session-feed-connection: waking with no network never shows Reconnecting.
- bots-generated-avatar: Cancel during an upload leaves the old photo on the phone.
- bots-memory-edits: undoing a failed edit restores the wrong list.
- bots-profile-load: the Offline banner sticks and the page's models are never made.
- bots-profile-identity-edit: a later pick flips back when an earlier answer lands.
- shell-inbox-poller: a hint that arrives during an outside read is lost, for up to 120 seconds.
- remote-connection-state-adoption: a failed second pairing restores an old connection state, and a connected Mac flaps after a revoke.
- remote-simulator-viewer-session: a simulator that was shut down boots again on return, and the wrong device can show as shut down.
- remote-scheduled-list-load: an older list answer undoes a write.
- remote-git-review-load: a stale saved review stays beside a refusal.
- remote-usage-bot-spend-request (READ AGAIN): in AidenUsageBotSpendModel.fetch, an answer dropped by `isCurrent()` leaves the request at `.loading`; a plain load then never asks again, so the placeholder sticks until a refresh.
- remote-mac-speech-models: download progress freezes.
- io-network-route-switch (handler READ AGAIN): going offline cancels the scheduled switch notice after the new route was recorded, so returning on that route reports no switch.
- shell-drawer: a stale next sheet, a cover removed under the finger, and a quick flick open after a row tap that leaves the drawer unable to close. Confirm on a phone.
- models-new-chat-link: another Mac's reconnect can dismiss the consent alert, and expiry is silent.
- models-live-activity-run-card: a finished row can be revived.
- chat-camera-session: a late ready overwrites interrupted. Confirm on a phone.
- io-live-call: the camera sheet stays over an ended call. Fixed 2027-01-01 with the new call screen.
- SMALLER, chat: chat-presented-alert; chat-composer-suggestion-loads; chat-read-aloud; chat-app-control-panel; chat-app-proposal-card; models-app-proposal-read; chat-gallery-save (Save stays off for 2.5 seconds); chat-workspace-chat-list-load (No chats yet after a failed load); chat-browser-recording-card (old failure still shown).
- SMALLER, Bots: bots-turn-control-intent; bots-messaging-section-save; bots-peers-visit-and-load; bots-peer-evidence; bots-routine-models-draft-review; bots-routines-list; bots-allowed-list; remote-bot-chat-tools-load; bots-home-preset-start (failure invisible with several machines, key matched by preset only).
- SMALLER, workspaces and settings: remote-workspace-file-index; remote-workspace-folder-pages; remote-folder-browser-load; remote-directory-rename-draft; remote-providers-load; remote-provider-creation-save; remote-approval-mode-load; remote-approval-rules-writes; remote-approval-picker-load; remote-settings-per-computer-readings; remote-scheduled-assistant-chat-start; remote-scheduled-detail-runs (No completed runs yet while loading).
- SMALLER, shell and networking: remote-home-chat-list-load (brief); shell-home-send; shell-chat-route-load; shell-keep-awake (old error stays); io-simulator-frame-stream; models-scene-foreground-refresh.
- UNPROVEN, write the test before calling it a bug: remote-scheduled-preview; remote-workspace-access-switch; remote-spending-notice; shell-bot-route-load; shell-hold-to-talk; io-live-audio-engine; models-live-activity-content-phase.
- CHECKED AND NOT A BUG: chat-photo-asset-thumbnail; remote-background-jobs.

## Risks

- PROJECT FILE CONFLICTS: every new Swift file needs an entry in project.pbxproj and in check-ios-shipping-target.test.mjs. Both are modified and uncommitted now by another agent. Only the wave 0 owner should add files; a lane that needs another file asks that owner.
- SOURCE TEXT PINS: check-ios-shipping-target.test.mjs matches source text, not just file names. A correct conversion can fail it, above all in AidenHomeModel, AidenAttachmentCamera, AidenAttachmentPicker, AidenWorkspaceEnvironmentView, the scheduled task pickers and the Bot catalog calls. It also reads fixed file lists for chat and shell sources, so code moved to a new file leaves those checks. Run it after each conversion.
- ONE OWNER AT A TIME: AidenChatViewModel, AidenBotSessionModel, AidenBotSessionChatView, AidenAppShellView, AidenAppNavigation, AidenWorkspaceEnvironmentView, AidenHomeView, AidenChatDetailView, AidenChatCards, AidenBotsHomeView, AidenBotCreateView, AidenBotProfileView and AidenMachinesView are each edited by several slices.
- WHAT BLOCKS THE UI: chat 4 and 5 and bots 3 must wait for 2A step 2 and 2B steps 1-2. If the UI cannot wait, restyle those cards from the existing properties and convert later; never do both in one commit.
- LOST STATES: forcing independent facts into one enum drops combinations people can reach. This was the most common correction to the candidates.
- OBSERVATION COST: a tracked enum redraws every reader on each change. Keep machines unobserved, publish only changed values, and compare AidenStreamingPerformanceTests before and after.
- VIEW IDENTITY AND ORDER: changing a value used by `.task(id:)`, `.id` or `didSet` can restart loads, lose focus or reorder haptics and Live Activity updates. Pin the order first.
- DEADLOCK: upload cleanup must never await the revocation purge.
- SAVED DATA: outbox records, pending sends, pending Bot creates, drafts, rename titles and Live Activity content keep their current stored shapes. Add decode tests from today's bytes.
- DURABLE SENDS: a conversion that changes when an idempotency key is made or cleared can send something twice or lose it. Keep AidenDurablePendingMutation where it is used.
- TEST SEAMS: some tests write state directly, for example `chatListLoadState` and `adopt(connectionState:)`. Keep a DEBUG-only seam rather than rewriting the tests in the same commit.
- THIN COVERAGE: startPairing, the QR scanner, the approval picker, Mac transcription settings, the folder browser, providers, and Bot profile pause and route have no direct tests today.
- PHONE CHECKS: camera, audio interruption, the drawer and dock gestures, full-screen covers and Live Activities cannot be proven in unit tests. ActivityKit tests skip when Live Activities are off.
- EVIDENCE: nothing was built or run for this plan. Bugs were found by reading, file locations were checked at HEAD 2670f18c7c except AidenVisualViewer.swift, and line numbers will move, so find code by symbol.
- MIXED COMMITS: putting a fix, a conversion and a restyle together hides regressions and makes a revert costly.
- SCOPE: this is about 160 machines. Stop after each wave with the full unit suite green. Waves 0 to 3 cover every bug worth fixing; wave 4 can be dropped.

## Every machine

| Id | Owner | Tracks | States |
|---|---|---|---|
| `chat-owned-stream` | AidenChatViewModel | The run this phone started or restored, from the first queued moment through live, offline, gap recovery and waiting for the finished transcript. | none(last terminal streamState), restoring(streamID), starting (accepted locally, no stream id yet), live(streamID, activity: running \| waitingForApproval \| waitingForQuestion \| reconciling, gapRecovery: Bool), waitingForNetwork(streamID), settling(streamID, terminal status, attempt, task), leftBehind(stream \| reconciliation) |
| `chat-send-lifecycle` | AidenChatViewModel | One message leaving the composer: a new turn or a Steer/Queue input, from tap to accepted, returned to the draft, or unconfirmed. | idle, makingWorktree(attempt), persisting(attempt), posting(attempt), adopting(receipt), submittingRunInput(attempt, mode) |
| `chat-pending-send-recovery` | AidenPendingSendCoordinator | A send whose outcome is unknown or was refused as busy, until it is resent, confirmed or discarded. | none, unreadable(message), unconfirmed(attempt), waitingToResend(attempt, retry count, due date, task), refusedBusy(attempt) |
| `chat-foreign-run-observer` | AidenForeignRunObserver (with AidenChatViewModel+ForeignRuns) | Following a run that another device or the Mac started: look it up, let it settle, show it live, then read the transcript. | idle, attaching(generation, reason: probe \| announced turn \| opening), settling(projection), live(projection), recovering(attempt), separate probe machine: stopped \| waiting(idle count) \| attached |
| `chat-prompt-cards` | AidenChatViewModel | An approval or question from the run: shown, being answered, answered, or being read again after an unclear reply. | none, shown(prompt), answering(prompt, button), answered(button), refreshing(previous prompt id) |
| `chat-attachment-staging` | AidenChatViewModel and AidenAttachmentStagingStore (AidenQuickPhotoStrip.swift) | A batch of picked photos, files or a camera shot from selection through preparing and uploading to ready attachments, or cancelled. | idle, preparing(batch), uploading(batch, item, fraction), unwinding(batch, keepsPromoted), per item: queued \| preparing(cancel box) \| uploading(cancel box, fraction) \| promoted \| cancelled |
| `chat-upload-revocation` | AidenChatViewModel | A revoked pairing discovered inside an upload, held until the upload has unwound and then handled. | none, deferred(error, context), handling(task) |
| `chat-model-selection-provenance` | AidenChatViewModel (with +AgentSlider) | Where the chat's current model and level came from, and whether a person's pick has reached the Mac yet. | derived(resolved with slider: Bool), picked(pick, origin: session \| restored, generation), sending(pick, generation), delivered(pick) |
| `chat-model-catalog-load` | AidenChatViewModel | Reading the Mac's model list and knowing when the answer, or its failure, is final enough to act on. | unread, cached(catalog), reading(previous), settled(catalog), unavailable(previous) |
| `chat-launch-send` | AidenChatViewModel (with AidenChatScreen.launchSend) | A message typed on Home that opens this chat and is sent once, when the chat is ready. | none, queued(prompt), sending(task), consumed |
| `chat-progress-projections` | AidenChatViewModel | Whether the task list and the agent roster on screen are current or only the last known copy. | none, fresh(value), lastKnown(value) |
| `chat-progress-observation` | AidenChatViewModel | The one long-running task that watches progress and roster updates for this chat. | idle, observing(generation, task) |
| `chat-live-text-reveal` | AidenChatViewModel | Buffered reply text being revealed word by word, then drained when the run ends. | idle, ticking(buffer, heldFragment), draining(buffer) |
| `chat-transcript-load` | AidenChatViewModel | Reading the chat's latest window and its earlier pages, with older reads fenced off by newer ones. | latest: unread \| loading \| settled, earlier: unknown \| none \| available \| loading(oldest id) |
| `chat-presented-alert` | AidenChatViewModel | The one alert the chat can show, and what kind of message it is. | none, error(message), recoveryWarning(message), missingFolder(refusal, offers continue), readAloud(message) |
| `chat-continue-in-new-chat` | AidenChatViewModel and AidenChatDetailView.isChoosingContinueWorkspace | The offer to carry a chat whose folder is gone into another workspace. | unavailable, offered(refusal), choosing(refusal), continuing(workspace), failed(message) |
| `chat-background-refresh-slots` | AidenChatViewModel | Single-flight background reads for the generated title and for late visual snapshots. | idle, running(id, task) |
| `chat-composer-suggestion-loads` | AidenChatViewModel | Loading the lists behind the slash and @ palettes: skills, agents and files. | idle, loading(task), loaded(value), failed, tries again when the palette is reopened |
| `chat-read-aloud` | AidenReadAloudPlayback | Reading one message aloud: asking the Mac for audio, playing it, stopping or failing. | idle, preparing(messageID, generation, remote job), playing(messageID, player), failed(message) |
| `chat-screen-lifetime` | AidenChatScreen | Whether a chat's screen is showing, being rebuilt by a fold or layout swap, hidden, or gone. | unseen, showing(count), rebuilding(count, still showing), awaitingRebuiltView(held hide, backstop), hidden(kept), left |
| `chat-detail-presentations` | AidenChatDetailView | Which sheet or follow-up action the chat's menu is showing. | none, session, session closing, then an action, workspaceFile(reference), renaming(title) |
| `chat-camera-session` | AidenAttachmentCameraController | The in-app camera from permission through ready, taking a photo, interruption and stop. | idle, requestingPermission(token), configuring(token), ready(position), capturing(generation, completion), switching(from position), interrupted, denied, restricted, unavailable, failed(message) |
| `chat-attachment-picker-overlay` | AidenAttachmentPickerOverlay | The picker panel mounting, animating in, changing page and animating out before it is removed. | hidden, mounting(mode), shown(mode), closing(mode) |
| `chat-attachment-picker-library` | AidenAttachmentPickerState | Which picker page is open and, on the photos page, how far its library has loaded. | closed, menu, quickPhotos(generation), photos(loading(generation) \| ready(assets, selection) \| denied \| failed), camera |
| `chat-jump-button` | AidenTranscriptFollowController | The jump-to-latest button appearing after a short delay and hiding at once. | hidden, revealPending(generation), shown |
| `chat-scroll-gesture-session` | AidenChatScrollObserver.Coordinator | One finger gesture on the transcript, from touch to the end of its momentum, and the delivery of its measurements. | idle, dragging, settlingRelease(work item), coasting, metric delivery: none \| scheduled(latest) |
| `chat-app-control-panel` | AidenNativeAppControlPanel | An app settings panel in the chat: loading, ready, confirming a change, applying it, or unsure whether it applied. | loading, ready(snapshot), confirming(snapshot, operation), applying(snapshot, operation), unconfirmed(snapshot?, operation), unavailable(message, last snapshot?) |
| `chat-app-proposal-card` | AidenAppProposalCard | An app or connector proposal: loading, waiting for the person, submitting, and settled, with secrets held only while needed. | loading, pending(view, draft secrets and scope), submitting(view), settled(view), failed(message, view?) |
| `chat-gallery-save` | AidenAttachmentGalleryView | Saving the picture on screen to Photos and showing how it went. | idle, saving, showingResult(message), needsPermission |
| `chat-full-size-image-load` | AidenFullSizeAttachmentView | Loading one full-size picture in the gallery, with a retry. | loading(attempt), image(UIImage), failed |
| `chat-photo-asset-thumbnail` | AidenPhotoAssetThumbnail | One photo grid cell asking the photo library for its picture. | idle, requesting(id, token), loaded(image), failed |
| `chat-agent-slider-settings-load` | AidenAgentSliderSettingsView | Reading the Mac's agent slider for its settings page. | loading(instance), loaded(catalog, instance), failed(message, last catalog?) |
| `chat-workspace-chat-list-load` | AidenWorkspaceChatsModel | Reading a workspace's chat list and deciding between skeleton, list, empty and failed. | unread, reading(shared task, previous list), loaded(chats), failed(message, previous list), machine gone |
| `chat-browser-recording-card` | AidenBrowserRecordingCardState | Playing a browser recording: fetch the file, own it while the player is up, delete it after. | idle, loading(generation), playing(file), failed(missing \| failed), disposed |
| `chat-visual-viewer-presentation` | AidenVisualRowView | The full-screen viewer for a visual and the picture gallery that can follow it. | closed, viewer, viewer, then gallery, gallery(selection) |
| `bots-session-feed-connection` | AidenBotSessionModel | The Bot chat's live event stream: opening, live, backing off, reopening for new grants or a foreground wake, stopped. | opening(generation, cursor: fresh or lastEventID, reason: first, reconnect, wake(graceUntil), regrant), live(generation), backingOff(failures, until, quietUntil?), reopening(reason), stopped, kept beside it as facts: hasLoaded (one Bool, not two), usedFallbackSnapshot this outage |
| `bots-outgoing-message` | AidenBotOutgoingMessage, written by AidenBotSessionModel | One sent message from the tap until the Mac's own transcript entry takes its place, or it fails. | waiting(neverSent or retryAfterLoss(attempts, frozen request)), inFlight(frozen request, key), echoedAwaitingReceipt(entryID, submissionID?), taken(submissionID, holding: queued(id), held, unheld(since)), failed(refused, mayHaveArrived(keepsKey) or attachmentsGone) |
| `bots-outbox-flush` | AidenBotSessionModel | Whether the outbox is idle, sending its head message, or waiting to try again. | idle, flushing(task), waitingRetry(task, attempt) |
| `bots-outbox-restore` | AidenBotSessionModel | The one read of last launch's unsent messages, and whether this model may write the outbox file yet. | notStarted, restoring(task, purgeGeneration), restored, dropped (access lost or released) |
| `bots-turn-control-intent` | AidenBotSessionModel | What the phone says between a tap on Stop or Resume and the Mac's own word about that turn. | none, stopping(run: startedAt?, requested or acknowledged), stopped this turn, quiet ending (run), resuming(requested or acknowledged) |
| `bots-approval-answer` | AidenBotSessionModel (sendApprovalAnswer) | One approval card from its arrival to the 'Allowed' line that replaces it. | none, waiting(card, keys by action), answering(card, button?, key, mark), answered(button), alwaysRequested(notice) |
| `bots-waiting-card-answer` | AidenBotSessionModel (answer, answerHandoff, finishHandoffOnMac, answerAccessRequest) | A question, hand-off or access request the Bot waits on: shown, answered at once, and brought back if the answer fails. The same machine is written out three times. | none, waiting(card), answering(card, answer, key, mark), hand-off only: waiting(card, onMac: opening or prompted(text)) |
| `bots-plan-response` | AidenBotSessionModel (adoptPlan, invalidatePlanResponses, respondToPlan) | One plan card's Approve, Not now or Stop request. | none, shown(plan, error?), responding(plan, decision, key, token) |
| `bots-issue-action` | AidenBotSessionModel (actOnIssue) | One action on an issue card: dropped at once if it settles the card, put back if it fails. | idle, acting(issue, action, key, mark) |
| `bots-entry-card-response` | AidenBotSessionModel (respondToProposal, sendBotUX) | The answer to a card inside a transcript entry (routine proposal, skill, lesson, notice), one per entry. Written twice. | idle, responding(entry id, decision, key, before: Entry), failed(key kept) |
| `bots-connection-request` | AidenBotSessionModel (requestConnection) | Asking the Mac to connect an app, one per plugin. | idle, sending(key), sent, failed(key kept?) |
| `bots-attachment-batch` | AidenBotSessionModel (attach, stageAndAttach, performAttach, performStagedAttach, cancelUploads) | One batch of files being uploaded for the next message. | idle, uploading(batch, task, item?, progress?) |
| `bots-draft-restore` | AidenBotSessionModel (restoreDraft) | Bringing back the words left in the composer, and from then on saving them. | notStarted, restoring(editsAtStart), ready(session), closed |
| `bots-resume-consent` | AidenBotResumeModel | The cost check and consent that come before a managed Resume is sent. | idle, checking(version, visit), awaitingConsent(submissionID, receiptID, version, visit) |
| `bots-chat-start-and-feed` | AidenBotSessionScreenParts and the Bot chat screen view | Building the chat's model for this Bot and machine and keeping one listener running for it. | idle, starting(key), failed(key), running(key, model, feed task, grants), ended(key) |
| `bots-chat-route` | the Bot chat screen view | What is pushed or presented over the chat, and what happens on the way back. | chat, profile(opensMemory), advanced, sessionSheet, peerExchange(id), files(grant), confirmingDelete, importingFile, leavingSheet(then: action) |
| `bots-profile-load` | AidenBotProfileView (load(for:), reset(for:)) | The Profile's read of its Bot: cold, saved copy, fresh, or offline on the saved copy. | cold(loading), saved(detail, context, refreshing), savedOffline(detail, context, message), fresh(detail, context), failed(message) |
| `bots-profile-identity-edit` | AidenBotProfileView (saveIdentity, apply(_:)) | The name, subtitle and character a person has changed, against what the Mac has confirmed. | per field: settled(value), per field: typing(text), per field: saving(value, newer?), failed(message), field back to the Mac's value |
| `bots-profile-pause` | AidenBotProfileView | Pausing or resuming a Bot from its Profile. | idle, changing(target, key), confirmed(target), waiting for the next read, idle with a kept key (target) |
| `bots-profile-route` | AidenBotProfileView | Which page is pushed over Profile, and whether the page it was opened for has been shown once. | profile, advanced, allowed, memory, edit |
| `bots-advanced-load` | AidenBotAdvancedView (load(for:), reset(for:)) | Advanced's settings: cold, saved copy, fresh, with or without unsaved edits. | cold, editing(baseline, catalog, draft, context, refreshing or settled), failed(message) |
| `bots-chat-activity-save` | AidenBotChatActivityModel | Saving each Chat activity pick at once, with the last pick winning. | idle(saved, revision), saving(target, next?), failed(reason), back on the saved value |
| `bots-messaging-section-save` | AidenBotMessagingSection | One Bot's 'can message other Bots' switch: the check, and the save. | check: unchecked, checked, checkFailed, save: idle, saving(target), failed |
| `bots-messaging-store` | AidenBotMessagingModel (MachineState per machine) | The all-Bots messaging switch, one per machine. | unknown, known(settings), saving(target, previous), known with an error |
| `bots-open-work-draft-review` | AidenBotOpenWorkModel | A person's unsaved edit to an open-work item while the Mac's copy changes or goes away. | none, adding(draft, listRevision, needsReview), editing(draft, baseline, revision, current), editing(..., conflict(latest)), editing(..., removed) |
| `bots-open-work-load` | AidenBotOpenWorkModel | Reading the open-work list. | cold, loading(token, last?), loaded(snapshot), failed(message, last?) |
| `bots-open-work-evidence` | AidenBotOpenWorkModel | Loading the chat text behind one open-work item. | closed, loading(item, token), shown(evidence), failed(message) |
| `bots-watch-draft-review` | AidenBotWatchModel | A person's unsaved watch while the Mac's copy changes or goes away, with its source list and last test. | none, adding(draft), editing(draft, baseline, current), editing(..., conflict(latest)), editing(..., removed), inside each: sources(none or list), test(none or result) |
| `bots-watch-auxiliary` | AidenBotWatchModel | The list read, and the one side job (find sources, test, or send) that may run. | read: idle, loading(token), failed, job: none, discovering, testing, dispatching |
| `bots-peers-visit-and-load` | AidenBotPeersModel | Whether the page is in front (a visit), and the read going on inside that visit. One counter serves both. | away, visiting(visit, idle), visiting(visit, loading(read)) |
| `bots-peers-draft-review` | AidenBotPeersModel | The unsaved peer description against the Mac's saved settings. | none, clean(saved), editing(draft, base), needsReview(draft, base, latest) |
| `bots-routine-models-draft-review` | AidenBotRoutineModelsModel | The unsaved routine model choice against the Mac's saved one, plus its read. | none, clean(saved), editing(draft, base), needsReview(draft, base, latest), read: idle or loading(token) |
| `bots-peer-exchange-stop` | AidenBotPeerExchangeModel | Stopping one Bot-to-Bot exchange until the Mac says it ended. | running, stopping(mine, in flight or uncertain), stopRequested(mine), waiting for the end, stopRequested(another device), staleView (refresh first), ended |
| `bots-peer-evidence` | AidenBotPeerExchangeModel (loadEvidence, clearEvidence) | Loading the text behind one exchange. | closed, loading(kind, token), shown(evidence), failed |
| `bots-routine-directory-load` | AidenBotRoutineModelDirectoryView | Reading the list of routines whose model can be set. | loading, loaded(routines, context), failed(message) |
| `bots-routines-list` | the routines card in AidenBotRoutinesView.swift | The Profile's routine list and the on/off flips waiting in it. | loading, loaded(routines, flips: [id: target]), failed(message), failed with old rows still shown |
| `bots-routine-editor-save` | the routine editor sheet in AidenBotRoutinesView.swift | Saving or deleting one routine from its editor. | editing, confirmingDelete, saving(request, key), deleting, failed(message, retry: (request, key)?) |
| `bots-generated-avatar` | AidenBotGeneratedAvatarModel | A Bot photo from picking and preparing it, through upload, to showing or reverting it. | idle, loading(attempt), preparing(generation), candidate(bytes, image), candidateUnconfirmed(bytes, image, attempt), uploading(bytes, image, attempt, token), reverting(attempt, token), failed(message, candidate?), beside it: authoritative(bot, context) |
| `bots-create-attempt` | AidenBotCreateFlow | One New Bot per pairing, from Create to the Bot being there, across failures and relaunches. | notLooked, looking(token), free, sending(input, step: storing, waitingForMac, frozen(request, key), made(bot), chatMade), failed(input, nothingSent), failed(input, mayHaveArrived(request, keys, sentAt), parked?), failed(input, made(bot), parked?), lapsed(request, sentAt): never sent again as it was |
| `bots-create-catalog` | AidenBotCreateView (load, adopt) | The picked computer's models inside New Bot. | loading(target), ready(target, catalog, draft), needsModel(target, catalog), failed(target, message) |
| `bots-home-create-sheet` | AidenBotsHomeView | The New Bot sheet, new or reopened by Try Again, and what closing it means for the failed Bot. | closed, creating(new), creating(retrying: failure), other sheet (templates, profile, memory, advanced) |
| `bots-home-load` | AidenBotsHomeView (load) | The Bots list read: cold, saved, refreshing, offline or failed, for one pairing. | hidden, cold(scope), saved(scope, snapshot, refreshing), fresh(scope, snapshot, note?), offline(scope, snapshot?), failed(scope, message, snapshot?) |
| `bots-home-preset-start` | AidenBotsHomeView (startChat(with:), openExisting, openChat(for:)) | Making a Bot from a template, or opening a Bot's chat, from Bots home. | idle(retry: (preset, version, key)?), starting(preset, version, key), opening(bot), failed(message, retry?) |
| `bots-memory-edits` | AidenBotMemoryModel (apply, send) | Edits to a Bot's memory that show at once and go to the Mac one after another. | settled(confirmed), saving(confirmed, queue: [edit, key]), failed(message) with the failed edit taken out |
| `bots-memory-load` | AidenBotMemoryModel (load) | Reading a Bot's memory, saved copy first. | cold, loading(last?), loaded, failed(message, last?) |
| `bots-allowed-list` | AidenBotAllowedModel | The list of actions a Bot may do without asking: reading it, and removing one entry. | cold, loading(token, last?), loaded(entries), removing(id, token, entries), failed(message, last?) |
| `remote-connection-state-adoption` | AidenRemoteCoordinator (connectionState / connectionIssue setters) over AidenHostConnection.adopt(connectionState:) and adopt(connectionIssue:) | Where the selected computer's connection stands during pairing, refresh, selection change and revocation; the coordinator writes it by hand around the already explicit AidenHostConnectionLifecycle. | noSelection(needsPairing), needsPairing, connecting(attempt, previous settled state), connected, offline(issue), awaitingConnect (arrived after a removal, purge running) |
| `remote-pairing-attempt` | AidenPairingView | One attempt to pair, from scanning or typing to success or a message. | entering(inputError?, ignoredQRPayload?), attempting(source: qr(payload) \| manual, task), failed(message, ignoredQRPayload?), succeeded |
| `remote-simulator-viewer-session` | AidenSimulatorViewerModel | One full-screen simulator session: boot, stream, input socket, background, shut down. | suspended(resumes: Bool), starting(device), connecting(device), streaming(device, input: connecting \| connected \| refused(message)), reconnecting(device, budget), openOnMac, shuttingDown(device), shutDown(name), failed(message) |
| `remote-workspace-file-document` | AidenWorkspaceFilesModel (document half) and its editor view | One opened workspace file: opening, reading, editing, saving, conflict. | closed, opening(path), readOnly(document, cached), editing(document, draft), saving(document, sent draft, current draft), conflict(document, draft, message), failed(message) |
| `remote-workspace-file-index` | AidenWorkspaceFilesModel (tree half) | Reading the workspace file tree: from cache, live, or recovering from a stale handle. | none, loading(shown: cached \| live \| nil), cached(index), live(index), failed(message, shown?), recovering(message) |
| `remote-workspace-folder-pages` | AidenWorkspaceFilesModel | Loading one folder's children, page by page. | unloaded, loading(first page), partial(cursor), loadingMore(cursor), complete |
| `remote-bot-files-document` | AidenBotConversationFilesModel | Listing a Bot chat's files and opening, editing and saving one. | closed, opening(token), editing(document, draft), saving(sent), conflict(message, offers reload), failed(message) |
| `remote-bot-chat-tools-load` | AidenBotChatToolsModel | Reading a Bot and its tool catalog for one chat, cached first and then live. | none, loading(shown?), cached(bot, catalog), live(bot, catalog, identity), failed(message, shown?) |
| `remote-git-review-load` | AidenWorkspaceGitModel | Reading a workspace's Git review: disk copy, live snapshot, failure. | none, loading(shown?), cached(review), live(review, snapshot, capability, branches), failed(message, shown?) |
| `remote-git-mutation` | AidenWorkspaceGitModel.execute and pendingMutation, with isCommitting / isBusy in AidenWorkspaceGitView | One Git change (commit, switch, push) including the case where its answer was lost. | idle, running(operation, idempotency key), awaitingReconcile(operation, key) |
| `remote-git-push` | AidenWorkspaceGitModel.preparePush with AidenWorkspaceGitView | Checking whether a push is allowed, then confirming it. | idle, preparing, ready(capability, snapshot), refused(message) |
| `remote-git-diff-compare` | AidenWorkspaceGitModel with AidenWorkspaceGitView | Which diff or branch comparison is being read and shown. | closed, loading(source), showing(source, diff), failed(message) |
| `remote-scheduled-list-load` | AidenScheduledTasksModel | Reading the scheduled task list and settings against edits made on the phone. | none, cached(tasks), loading(shown, write generation), live(tasks), failed(message, shown?) |
| `remote-scheduled-enabled-sync` | AidenScheduledTasksModel (setEnabled, finishEnabledSave, settled) | One task's on/off switch while its save is running and others wait for it. | settled, saving(wanted, waiters) |
| `remote-scheduled-editor-inventory` | AidenScheduledTasksModel | Whether the lists the task editor needs (models, scripts, connectors) are current. | unavailable, loading, current(catalog, scripts, servers), partial(catalog) |
| `remote-scheduled-preview` | AidenScheduledTaskEditor | Previewing the next run times for the schedule being edited. | none, loading(schedule, timezone), shown(dates) |
| `remote-scheduled-detail-runs` | AidenScheduledTaskDetailView | Reading a task's past runs, and which one of its edit, delete or run prompts is open. | runs: loading \| loaded([Run]) \| failed(message), prompt: none \| editing \| confirmingDelete \| confirmingRun |
| `remote-scheduled-assistant-chat-start` | AidenScheduledTasksView (assistant chat start) | Starting a chat that writes a scheduled task for the person. | idle, starting(token) |
| `remote-workspace-save-lane` | AidenWorkspaceSaveLane with enqueueWorkspaceSave, sendWorkspaceSave, enqueueWorkspaceRemoval, sendWorkspaceRemoval, cancelWorkspaceSaves | One workspace's queue of unanswered edits and its removal. | idle, saving(queue, own revisions), removing(task, edits ahead of it), removed, cancelled |
| `remote-home-chat-list-load` | AidenHomeModel (load, pollChats, enter, admitFirstPage) | Reading one computer's chat list for the Inbox, by poll or full load. | unresolved(context?), loading(attempt, shown), loaded(etag?), failed(message) |
| `remote-home-pagination` | AidenHomeModel (loadMoreChats) | Reading the next page of chats. | end, ready(cursor), loading(cursor, token), failed(cursor, message) |
| `remote-home-row-edits` | AidenHomeModel (localSummaryEdits) | A phone-side change to one chat row that a later server page must not undo. | none, edited(kind: whole \| activity \| triage(readThrough?) \| removed, write in flight or settled) |
| `remote-usage-bot-spend-request` | AidenUsageBotSpendModel | Asking one computer for this month's spend by Bot. | unasked, loading(token), answered, failed, unsupported |
| `remote-usage-overview-request` | AidenUsageOverviewModel | Asking one computer for its usage over one span. | unasked, loading(token), answered, failed |
| `remote-approval-mode-load` | AidenApprovalSettingsModel (load, setMode) | Reading and changing the computer's approval mode, and the page's load and error state. | loading, shown(mode), saving(from, to), failed(message) |
| `remote-approval-rules-writes` | AidenApprovalSettingsModel (write, add, beginRulesWrite, endRulesWrite) | Overlapping changes to the rules page and the re-read after a refused one. | settled(page), writing(count, latest generation, needsReread), rereading(generation) |
| `remote-approval-picker-load` | AidenApprovalSettingsModel.loadPicker with AidenApprovalRulePickerView | Loading the list of things a new rule can be about. | loading, loaded(options), failed(message) |
| `remote-mac-speech-models` | AidenMacTranscriptionSettingsView | Reading the computer's speech models and following a download until it ends. | loading, shown(status, idle), shown(status, polling), failed(message, status?) |
| `remote-settings-per-computer-readings` | AidenAppSettingsView (loadAgentSlider, loadReadAloudStatus) | A value read from the selected computer for one settings row; two copies of the same machine. | loading(computer), shown(computer, value), failed(computer), notConnected |
| `remote-memory-switch` | AidenMemorySettingsModel | Settings' Memory switch for one computer: read, optimistic flip, save, rollback. | noComputer, loading(computer), unavailable(computer, message), shown(settings, message?), saving(settings, wanted) |
| `remote-workspace-access-switch` | AidenWorkspaceAccessModel, since removed | A workspace's access switch: chosen, confirmed, saving, saved or refused. | settled(saved), confirming(saved, choice), saving(saved, choice, arrived?) |
| `remote-folder-browser-load` | AidenFolderBrowserView and AidenFolderPageView | Reading the approved roots, one folder's page, and further pages. | roots: loading \| loaded(context, roots) \| failed(message), page: loading \| loaded(page) \| loadingMore(page) \| failed(message), add: idle \| refused(message) |
| `remote-providers-load` | AidenProvidersView | Reading the providers of the connected computer. | loading, loaded(catalog), failed(message, catalog?), notConnected |
| `remote-provider-creation-save` | AidenProviderCreationView | Saving a new provider, with the same request key on a retry of the same form. | editing(message?), saving(request, key), retryable(request, key, message), finished |
| `remote-visual-viewer-page` | AidenVisualViewer | One full-screen visual, from loading its page to showing it or failing. | loading, drawing(document, outdated), shown(document, outdated, prompt?), failed(message) |
| `remote-directory-rename-draft` | AidenWorkspacesDirectoryView | Which prompt the Workspaces list shows, and a typed name kept for a retry after a refused rename. | none, naming(new), renaming(workspace), confirmingFirstArchive(workspace), confirmingRemoval(workspace), confirmingScratch, browsing, plus rename draft: none \| kept(workspace id, text) |
| `remote-workspace-settings-draft-field` | AidenWorkspaceSettingsDraft | One settings field while the person edits it and the computer may change it too. | untouched, edited, edited, changed on the computer |
| `remote-background-jobs` | AidenBackgroundJobsModel | The background jobs of the open chat and the stopping of one. | none, shown(chat, jobs, stopping ids, message?) |
| `remote-spending-notice` | AidenSpendingNoticeModel | The spending-limit notice for one Bot or chat and its Allow more button. | none, shown(owner, spending, message?), allowing(owner, spending) |
| `remote-new-chat-agent-label` | AidenNewChatSheet (loadAgent) | Reading the agent a new chat will start on. | notOffered, loading, shown(label) |
| `remote-qr-scanner-session` | AidenInlineQRScannerView.Coordinator | The camera capture session behind the QR scanner. | idle, configuring, scanning, delivered, stopped |
| `remote-routine-feed-fetch` | AidenBotRoutineFeedReader | One computer's shared read of the routine feed, so many readers cause one request. | empty, reading(generation, waiters), fresh(window, generation) |
| `shell-inbox-poller` | AidenUnifiedInboxStore with its private Poller class (1205) | Whether one machine's chat list is suspended, waiting for its next poll, due, or being read right now. | absent (hidden, blocked or stopped), suspended(warm: hasWalked), due, waiting(since, jitter, failures, nap), reading(task, epoch, startedBy: loop or outside, dirty: Bool) |
| `shell-inbox-hint-stream` | AidenUnifiedInboxStore: syncHintStream (729), stopHintStream (751), setHintStreamLive (764), hintLoop (815) | The state of one machine's change-hint stream, which decides between the 120 s heartbeat and normal polling. | off (not connected or no grant), opening(token, failures), live(token), backingOff(token, failures), refused(connectionGeneration) |
| `shell-inbox-workspace-lookup` | Machine (1184), written by learnWorkspaces (1034) | For each unknown workspace id on a machine, whether the store still has to ask for the workspace list. | unasked, failing(count), settled |
| `shell-pending-prompt-row` | AidenPendingPromptLoader (106) | One Needs you row's card, from waiting to be read, through its prompt, to the answer and what the machine said. | absent, queued(key, showing previous entry?), reading(key, token, task, showing previous entry?), loaded(prompt, version, failure?), answering(prompt, line, version, task, deferredKey?), answered(line, version, re-reading?), unavailable(key) |
| `shell-home-machine-aim` | AidenHomeComposerModel.aim(_:) (about 685), with AidenNewWorkPicker.target | Whether the computer on Home's chip was set by Home itself or picked by the person. | unaimed, automatic(picker, machine?), chosen(picker, machine) |
| `shell-home-send` | AidenHomeComposerModel (519): send(using:), finish, giveBack, updateStatus, textChanged, openReadyChat | Home's sends that are still making a chat, and the one line under the composer that says how they went. | in-flight sends: ordered list of (id, prompt, machine name, task), banner: none \| failed(reason) \| needsChoice \| noComputer \| ready(chat) |
| `shell-home-draft-restore` | AidenHomeComposerModel: restore, textChanged, write, scheduleSave | Home's saved draft being read back, and then kept in step with the field. | restoring(editsSeen), ready(session), ready(session, save pending) |
| `shell-home-composer-focus` | AidenHomeComposerSlot (787), mirrored in the shell's DockBar (AidenAppShellView 744-745) | Whether Home's composer is resting, being typed in, or waiting for the folder and computer sheet to close. | offScreen, resting, composing, choosingPlace(restoresFocus: Bool) |
| `shell-drawer` | AidenAppShellView (openDrawer 1334, closeDrawer 1355-1370, the swipe functions 1372-1408, the cover 507-551, drawerOverlay 1214), AidenDrawerReveal and AidenDrawerOverlay in AidenDrawerView.swift (502, 638), and AidenAppNavigation.drawerIsOpen | The menu drawer from shut, through a drag or slide, to open, covered by Search, and away again with whatever should follow it. | closed, openingByFinger(progress), settlingOpen(token), open, draggingShut(progress), open under Search(entering \| covering \| leaving), settlingShut(token, then: nothing \| sheet \| refocus the menu button) |
| `shell-sheet-handoff` | AidenAppShellView (237-240, 512-522, 558-590), and the same pattern in AidenDockHost (AidenDockRecentsPopover.swift) | What the shell presents or opens once the present cover or sheet has gone. | none, presenting(sheet), leaving(then: sheet \| route \| footer) |
| `shell-dock-recents-cover` | AidenDockHost (open) and AidenDockRecentsCover (isShown) | The recents list over the dock appearing, being open, and fading out before its cover goes. | closed, opening(list), open(list), closing(list), closed(then: footer) |
| `shell-chat-autostart` | AidenAppNavigation (414-415) | The one chat that should start listening or open its camera when it opens. | none, voice(chat), camera(chat) |
| `shell-chat-route-load` | AidenChatRouteModel (1553) | Opening a chat route: finding the chat, then showing it, sending it to its Bot, or saying why it cannot open. | loading(token, task), waiting (no load running, retried when the connection settles), ready(chat, owner), botChat(id), unavailable(reason, reload in flight?) |
| `shell-bot-route-load` | AidenBotRouteModel (184) | Opening a Bot route: its durable session, its older chat, or the offer to start its first chat. | loading, session, chat(chat, allowsMutations), noChat(name, start: blocked \| ready \| starting), unavailable(reason) |
| `shell-keep-awake` | AidenKeepAwakeModel (22) | One computer's keep-awake switch: read, shown, being saved, or left out. | noComputer, loading (no value yet), unavailable (no route, unsupported, or first read failed), ready(status, note?), saving(from: status, to: Bool, task) |
| `shell-new-work-creation` | AidenNewWorkChatFlow (100): create(in:), create(workspace:), finish, awaitReady | The New chat sheet making a chat: waiting for the computer, making a workspace, opening the chat. | idle, creatingWorkspace(named \| scratch), waitingForComputer(then: the step it paused), openingChat |
| `shell-run-on-choice` | AidenRunOnSheet (@State 189-192, choose 335) | The Run on sheet after a computer is tapped: trying to reach it, or saying it did not answer. | idle, reaching(computer, token, task), failed(message) |
| `shell-hold-to-talk` | AidenHoldToTalkTracker (56), used by AidenComposerPrimaryAction's @State tracker and isPressed | One press on the Talk button, read as a tap, a hold, or a hold that was let go. | idle, pressed, holding, holdEnded (the action that may follow is spent), slidOff (keeps its claim on the action) |
| `shell-dock-loupe` | AidenDockLoupeState (153) and AidenDock (settleTask 321, handleSelectionChange 562, handlePanChanged 609, handlePanEnded 639, cancelScrub 674) | The dock's moving highlight: at rest, flying to a tapped tab, or following a finger along the dock. | resting, flying(settle task), scrubbing(hovered tab), settling |
| `shell-confirm-cover` | AidenConfirmCoverModifier (coverIsUp 25) and AidenConfirmCoverStage (isShown 53, change 56) | A confirm card's cover, which must stay up until the card has faded out. | down, shown, hiding(token) |
| `shell-machine-forget` | AidenMachinesView (314-315, 406-454) and AidenMachineDetailView (74-76, 178-196, 336-341) | Forgetting a computer: asking first, doing it, and saying when it did not work. | idle, confirming(id), forgetting(id), failed(message) |
| `shell-tab-switch-probe` | AidenTabSwitchProbe | Measuring one tab switch: waiting for it to be drawn, waiting for its first frame, then watching later frames. | idle, waitingForCommit, waitingForFirstFrame(committed), watching(committed, firstFrame) |
| `io-live-call` | AidenLiveVoiceCallModel (@MainActor @Observable) | One Live voice call, from the tap to the hang-up or the sentence that says why it ended. | idle, openingMicrophone(call), startingSession(call, signals), awaitingReady(call, session, buffered audio capped at 6,400 bytes), live(call, session, turn: listening \| speaking, upload: idle \| posting, buffered audio capped at 64,000 bytes), ended(message: String?), Orthogonal while not idle or ended: hold = {muted, pausedBySystem}, both may be true together |
| `io-live-audio-engine` | AidenLiveVoiceAudioEngine | The microphone and speaker of one Live call: asking permission, running, held by an interruption, stopped. | stopped, askingPermission(generation), running(Resources: engine, player, continuation, watchers), interrupted(Resources) |
| `io-hold-to-talk` | AidenComposerSession (@MainActor @Observable) | Who owns the composer's current recording (a hold or a tap) and whether a finger is still down on it. | idle, holdStarting(hold id), releasedWhileStarting(hold id), holdRecording(hold id), tapStarting or tapRecording, finishing (transcript on its way) |
| `io-simulator-frame-stream` | AidenSimulatorFrameStream (lines 277-367, values behind an NSLock) | One MJPEG connection to a simulator, from the request to its single ending. | ready, connecting(task), receivingHeaders accepted(task, parser), receiving(task, parser), finished (cancelled by the owner, refused, too large, or disconnected) |
| `io-simulator-input-socket` | AidenSimulatorInputSocket (lines 370-462, values behind an NSLock) | One WebSocket that carries touches to a simulator, from connecting to its single close. | ready, connecting(task), open(task), peerClosing(task, code), closed |
| `io-network-route-switch` | AidenNetworkPathMonitor.handlePathUpdate, with AidenNetworkAvailability.routeSignature and AidenInterfaceSwitchDebouncer.pendingTask | Whether the phone has settled on the route its listeners know about, or is moving to another one. | unknown (no route seen yet), settled(route: the one listeners know), switching(from: known route, to: new route, debounce token), offline(known route) |
| `io-chat-cache-presence` | AidenChatCache, with its private ChatWriteClock (lock) and Lifetimes (@MainActor) | Whether one chat, or a whole paired Mac, is present in the cache, being removed, or removed, and from which write token on it may come back. | present(floor: 0), removing(token, cleanups still running), removed(floor: token given at the end of cleanup), present again (first detail write above the floor that reached disk), For a whole Mac: present, purging(token), purged(floor) |
| `io-chat-rename-receipt` | AidenChatCache (pendingRename, acceptRename, retireRenameAfterFetch, saveChats) | A title the person changed, shown over the older cached chat until a later fetch from the computer has caught up. | notLoaded (disk not asked yet), none, pending(title, origin, cutoff), retired (disk must not be asked again) |
| `models-new-chat-link` | ContentView, with AidenNewChatLinkConsent (lines 4-43) and AidenExternalNewChatQueue (46-65) | One external 'new chat' link, from the tap through waiting for its machine and asking for consent to creating and opening the chat. | idle, waiting(entry: URL target and receipt time), asking(target, askedAt), creating(target) |
| `models-live-activity-run-card` | AidenRemoteLiveActivityManager | Which Lock Screen surface one run is on: none, its own card, merging into the Mac's summary card, a summary row, or ended. | untracked, liveWithoutCard, card(activity, content, throttle), merging(card, row content), summaryRow(content), ended |
| `models-live-activity-content-phase` | AgentRunActivityAttributes.ContentState and AgentRunActivityStateReducer (529-820) | The phase a Live Activity's content shows: working, waiting on the person, out of date, or finished. | active(kind), waitingForApproval(target?), waitingForAnswer, stale overlay on any non-final state, final(complete \| failed(error) \| cancelled) |
| `models-bot-search-run` | AidenSearchModel (63-371) | One search across the paired machines' Bots, from typing through each machine's reply to settled results. | idle, asking(run, kept hits when revalidating), stopped(run with partial hits), settled(run, answeredAt?), nothingToAsk(query) |
| `models-app-proposal-read` | AidenAppProposalCache (4796-4871) | Reading one app proposal card, from first load through refreshes to a decided proposal that no longer changes. | untracked, reading(token), pending(view), revalidating(view, token), missing, settled(view) |
| `models-app-control-read` | AidenAppControlCache (4592-4641) | Reading one app control card's snapshot, through reloads, refreshes and disconnects. | untracked, reading(token, last?), loaded(snapshot), missing (still tracked) |
| `models-foreground-intent-claim` | AidenForegroundIntentRouter (190-474) | A Home Screen or Shortcut request, from delivery to an opened tab or a created chat, including whether it may still use the mic or camera. | none, tab(tab), chatsWaiting([action]), creating(action, keepsCapture) |
| `models-latest-value-throttle` | AidenLatestValueThrottle | One coalescing window: ready to deliver, cooling down, or holding a value with a flush scheduled. | open(last?), cooling(last, since), scheduled(last, since, pending, token, task) |
| `models-scene-foreground-refresh` | ContentView (194-196, 355-401) | The reconnect that runs when the app returns to the foreground, which holds back external links until it finishes. | background, refreshing(attempt), active, inactive |
| `models-agent-roster-navigation` | AidenChatProgressSheet (about 340-385) | Where the person is in the agents sheet: one turn's roster, or an agent's detail, while the roster changes underneath. | roster(turn?), detail(path, scope), unavailable |
