# Chat, composer, approvals, onboarding and voice UX pass (2026-10 optimization audit)

Branch `ux/chat-approvals-onboarding`. The finding IDs refer to the audit's renderer-UX report.

## Changes

- **UI-32: IPC errors.** `renderer/lib/ipc-error.ts` strips Electron's "Error invoking remote method '<ch>': Error:" wrapper once, in `ipc.ts` `invoke()`. Screens no longer need to strip it themselves. Use `userFacingErrorMessage(error, fallback)` for caught errors.
- **UI-47: Stop pauses the queue.** Stop calls `messageQueue.pause()` instead of discarding. Queued follow-ups (text and images) stay visible as "Paused", and Resume sends them. The e2e Stop specs in `chat-message-queue.spec.ts` assert this.
- **UI-48: approval focus.** An approval takes focus only when `approvalShouldTakeFocus` (`composer-type-focus.ts`) allows it, so focus is not stolen from a draft.
- **UI-49: approval position and scope.** Approvals show "1 of N", and scope hints are linked through `aria-describedby`.
- **UI-39/40/42/43: chat pane states.**
  - Loading is a `role=status` "Loading conversation…".
  - A failed load with no messages shows an alert EmptyState with "Try again" (`persistedChat.refetch`).
  - With no provider, the pane shows a "Connect a provider" button to Settings → Providers.
  - Shared copy lives in `renderer/lib/provider-setup-copy.ts`.
  - `EmptyState` gained `action` and `role` props.
- **UI-41: generation errors.** The "Generation failed" callout is `role=alert`.
- **UI-44: file drop target.** Dragging files over the composer shows a "Drop to attach" overlay (`.composer-drop-overlay`, squircle, semantic fills, no border).
- **UI-50: ask-user options.**
  - Single-choice options are plain action buttons inside a `role=group`, with ", current answer" exposed to screen readers.
  - Multi-select options keep `role=checkbox`.
- **UI-51: question countdown.** `AskUserQuestionCountdown` shows the time left. It announces once, at 30 s or less.
- **UI-52: thinking control.** `ThinkingControl` takes a `disabledReason`, exposed as a description and in titles.
- **UI-67: voice key error.** The OpenAI voice key error names OpenAI.
- **UI-69: pill error timing.** Pill errors stay up for `errorHideDelayMs(message)`: 60 ms per character, clamped to 4–10 s.
- **UI-24/25/30/31: onboarding.**
  - Next has a visible and described reason when ChatGPT sign-in is pending.
  - The redundant header text, the duplicate toasts and the "Other ways" `aria-live` were removed.
  - Skip provider sits above the absolute drag strip (`relative z-10`); before, mouse clicks landed on the strip.
  - Without `aria-live`, the modal provider dialog correctly hides the background choices, because `hideOthers` skips aria-live nodes. E2E checks behind the dialog need `includeHidden`.

- UI-77: Escape in the focused, empty composer (no text, attachments, or skill) stops the running response (`escapeStopsGeneration` in `composer-type-focus.ts`; Stop button carries `aria-keyshortcuts="Escape"`). Slash palette, menus and dialogs own Escape first; a draft keeps Escape harmless.
- UI-78: blocked sends (attachments/Git busy, 1 MB, Steer/Redirect text-only, invalid skill, vision) show an inline `role=status` hint linked to the textarea via `aria-describedby` instead of toasts. The hint is derived from a snapshot of draft/attachments/skill/mode/busy, so it clears on any change without an effect. Genuine send failures still toast.

## Deferred

- **UI-45:** needs main to return per-file skip reasons, which is an IPC contract change.
- **UI-46:** cosmetic.
- **UI-49 shortcuts:** the ⌘↩ / ⌘⌫ approval shortcuts could collide with composer chords.
- **UI-41 Retry/Regenerate and UI-43 `role=log` and speaker labels:** these sit inside transcript rows, which belong to the streaming-render branch.
- **UI-42/52/53, model-picker parts:** the picker file belongs to the renderer-bundle branch.
- **UI-54:** per-chat model. Done 2026-10-27; see mobile-model-preference-remediation.md.
- **UI-26:** the shared e2e onboarding fixture and the plan J01 product decision.
- **UI-28:** copy consolidation across the Pi 1.0 PRs (X-6).
- **UI-29:** moving the TTS disclosure, low impact.
- **UI-31 RadioGroup conversion:** it would break `finishLmStudioOnboarding`.
- **UI-68:** needs a new native IPC channel (`x-apple.systempreferences` Privacy_Microphone), plus Live "Allow" retry after a denial.
- **UI-69 and UI-70:**
  - UI-69's hover-hold and Settings action are not done.
  - UI-70 needs a cancel path in `use-voice-recorder` and a pill binding.

## Question countdown follow-up, 2026-10-26

The chat footer's countdown and questionnaire card shared `questionnaire.promptId` as sibling React keys. With optional footer slots, parent updates could orphan countdown nodes and their timers, leaving repeated rows even after answering. The countdown now uses a distinct `countdown:` key. The mounted routed ChatPane test in `renderer/main/chat-transition.test.tsx` covers repeated prompt refreshes, selected-answer and custom-draft preservation, answering, active prompt replacement, and dismissal. No server, transcript, CLI or native-client contract changes.

## Guided connection direction (2026-11-05)

The owner selected Guided connection (Option 1) from the interactive desktop study. The implementation sequence, placement of Advanced, readiness rules, and acceptance journeys are in [the guided connection plan](../docs/plans/completed/guided-provider-connection-plan.md).

Implemented the shared chooser in Settings (`GuidedProviderChooser`), listing existing connections first and preserving custom addresses, manual models and model overrides during local discovery.

## Guided connection integration (2026-11-06)

Merged current main into the guided connection branch, retaining the Settings reorganization’s InfoHint controls and model-catalog disclosure, and connecting Google credential repair (`GeminiVoiceSetupDialog`) directly to explicit Gemini chat-access consent and `availableChatModel` readiness confirmation.

## Onboarding UX redesign & main integration (2026-11-13 / 2026-11-16)

Branch `onboarding_ux_redesign` (see `docs/plans/completed/onboarding-ux-redesign-plan.md`), merged with `main` (`0f9a4aba2`, including PR #779 Settings reorg, PR #781 Guided connection, PR #818 computer noun parity, and PR #821 Rakazo approvals & Bot UX simplification):

- **3-step centered onboarding gate (`renderer/components/onboarding-flow.tsx`, `renderer/lib/onboarding-provider.ts`):**
  - Replaced the floating `860x600` 2-column sidebar dialog with a full-window single-column centered gate (`["profile", "provider", "workspace"]`) guarded against Aiden Live (`LiveGuard guard="you"` + `data-onboarding-active="true"`), under a unified 52px `.drag-region` top bar respecting `leadingClusterOffset` and `useWindowControlsInset`, with a `1 · 2 · 3` `<ol aria-label="Setup steps">` indicator (`Identity & Theme`, `Connect AI`, `Project & Safety`) and `Skip provider` on Step 2.
  - **Step 1 (`profile`):** Name input (`Enter` advances), `localComputerNoun` privacy note, live Appearance mode (`System`/`Light`/`Dark`) and all 10 `THEME_PRESETS` wired via `beginAppearanceIntent` / `runAppearanceIntent` / `applyAppearanceConfig` / `settingsApi.set`, plus `UsageDataOnboardingRow` and the `What's sent` sheet (`usageShownEnabled` persists across steps and is acknowledged only if Step 1 actually displayed the switch as on).
  - **Step 2 (`provider`):** Widens to `max-w-[740px]` (Steps 1 & 3 stay `max-w-[540px]`, with a viewport-bounded scrollable card body and pinned `Back` / `Continue` footer) so the entire step fits in one desktop view without scrolling. Features a header-inline `Privacy & billing notes` trigger (`[data-onboarding-tts-privacy]`, `Settings → Voice & Speech → Text to Speech`, `Settings → Context & Limits` prompt cache warming, `Settings → Image Generation` separate keys), a compact horizontal `Saved` chip strip (`Use this connection` via `availableChatModel`, `Review chat access` opening `GeminiVoiceSetupDialog` when `geminiUsageScope === "transcription_only"`, and `Finish connection`), unexpanded initial state (`choice = null` until clicked), and 2-column compact grids (`grid-cols-2 grid-flow-row-dense gap-2 max-[560px]:grid-cols-1` with `col-span-full` inline panels) across 4 borderless groups: `Sign in` (compact ChatGPT OpenAI/Codex rows + manual-only ACP harness providers like Google Antigravity), `API keys` (Anthropic, OpenAI, plus inline Google Gemini and OpenRouter via `createProviderAuthSession`), `Local & private models` (LM Studio & Ollama reusing `localProviderDraft` with optional URL override, inline `Check server`, and automatic discovery on `Continue`), and collapsible `More providers & custom endpoints` (search input + 2-column grid of Tailscale, `Other Custom Provider` opening `ProviderEditor`, and remaining built-in providers inline).
  - **Step 3 (`workspace`):** Optional folder picker (`workspacesApi.createFromFolder()`) and 4 borderless `Starter workspace approvals` radio cards (`Auto` Recommended default -> `{ approvalMode: "auto", permission: "ask" }`, `Ask` -> `{ approvalMode: "ask", permission: "ask" }`, `Never ask` with semantic warning banner -> `{ approvalMode: "never", permission: "ask" }`, and `Chat only` -> `{ approvalMode: null, permission: "none" }`) scoped strictly to the starter workspace without mutating global `Settings → Approvals` defaults.
- **Post-onboarding activation (`renderer/components/onboarding-get-started.tsx`, `renderer/components/onboarding-feature-gallery.tsx`, `renderer/lib/onboarding-state.ts`, `renderer/main/chat-pane.tsx`):**
  - Added a calm, dismissible `OnboardingGetStartedStrip` (`bg-well`, borderless) above `<Composer>` on empty new draft chats once onboarding is `"completed"` or `"deferred"`, offering `Open folder`, `Try a Bot` (`BotTemplatesDialog`, gated on `capabilities.bots`, opening `/bots/$botId/chat` with composer focus and preventing trigger `returnFocus` theft), and `Explore capabilities` (`CapabilityStudioDialog` with search and category filters across all 37 tiles including `designMode`, `botWatches`, `botOpenWork`, `botRoutineModels`, and `botPeers`). Dismissal persists under `aiden:onboarding:v2:get-started-dismissed` and resets when reopening or resetting onboarding in `AboutSettings`.
  - Upgraded `OnboardingFeatureGallery` so every tile renders its `<FeatureArt>` stage above an always-visible title and description (`opacity: 1` at rest, hover, and focus, unclipped at `1000px`/`600px`/`390px`), and removed `renderer/components/onboarding-bots-step.tsx`.
