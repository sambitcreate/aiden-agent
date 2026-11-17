# Onboarding UX redesign

Status: Complete locally (`onboarding_ux_redesign`).
Date: 2026-11-13.

## Scope

Desktop first-run onboarding replaces the split-screen multi-step modal gate with a centered three-step setup gate (`max-w-[540px]` on Steps 1 & 3 and `max-w-[740px]` 2-column compact grid on Step 2, with a viewport-bounded card body and pinned `Back` / `Continue` footer inside the full-window theme backdrop under a 52px `.drag-region` top bar) and moves starter Bot creation and capability discovery into a dismissible post-onboarding **Get started** strip on empty new draft chats:

1. **Step 1 — Identity & Theme (`profile`):**
   - Collects required `Your name` (`profile:setName`), live-updates `Appearance mode` (`System`, `Light`, `Dark`) and all 10 `THEME_PRESETS` (`settings:set` for `appearance` + `beginAppearanceIntent` / `runAppearanceIntent` / `applyAppearanceConfig`), and includes `UsageDataOnboardingRow` with its expandable **What’s sent** sheet (`analytics:markNoticeShown("ok")` on Step 3 finish when Step 1 displayed sharing as on).
   - Stepper `<ol aria-label="Setup steps">` displays `1 · 2 · 3` for `Identity & Theme`, `Connect AI`, and `Project & Safety`.
2. **Step 2 — Connect AI (`provider`):**
   - Header-inline **Privacy & billing notes** toggle (`[data-onboarding-tts-privacy]`, `Settings → Voice & Speech → Text to Speech`, `Settings → Context & Limits` prompt cache warming, `Settings → Image Generation` separate keys), a compact horizontal **Saved** chip strip for reuse/repair (`availableChatModel` check plus `GeminiVoiceSetupDialog` chat-access upgrade when a saved Google Gemini key is `transcription_only`), unexpanded initial state (`choice = null` until a card is clicked), and a 2-column compact grid (`grid-cols-2 max-[560px]:grid-cols-1` with full-width `col-span-full` inline setup panels) across four capability groups without secondary modal-on-modal dialogs (except full `ProviderEditor` and `GeminiVoiceSetupDialog` repair):
     - **Sign in:** **ChatGPT** (`openai-signin` + `CodexProviderSettings`) and **Google Antigravity** (manual-only ACP harness install / browser sign-in status).
     - **API keys:** **Anthropic API key** and **OpenAI API key** (`providers:validateOnboardingApiKey`), plus **Google Gemini** and **OpenRouter** (`createProviderAuthSession` / `providers:auth:start`) with inline encrypted key entry.
     - **Local & private models:** **LM Studio** (canonical `http://127.0.0.1:1234/v1`, preserved across restarts via `localProviderDraft` when unedited) and **Ollama** (`http://127.0.0.1:11434/v1`) with inline `Check server` and discovery on Continue.
     - **More providers & custom endpoints:** Collapsible searchable directory of remaining built-in providers (`xAI`, `DeepSeek`, `Mistral`, `Groq`, etc.), **Tailscale custom model**, and **Other Custom Provider** (`ProviderEditor` `layer="onboarding"`, `providers:save`).
   - **Skip provider** advances directly to Step 3 and marks completion outcome `"deferred"` when no provider is ready by finish.
3. **Step 3 — Project & Safety (`workspace`):**
   - Optional starter folder picker (`workspaces:createFromFolder`, or folderless chats when omitted).
   - Scoped **Starter workspace approvals** borderless radio cards (`Auto` Recommended default -> `{ approvalMode: "auto", permission: "ask" }`, `Ask` -> `{ approvalMode: "ask", permission: "ask" }`, `Never ask` with semantic warning -> `{ approvalMode: "never", permission: "ask" }`, and `Chat only` -> `{ approvalMode: null, permission: "none" }`) applied strictly to `pickedWorkspace` or the starter `activeWorkspace` without mutating global `Settings → Approvals` defaults for future folders.
   - Finishes directly into the main workspace via **Start using Aiden** (`app:setOnboardingOutcome("completed" | "deferred", verifiedProviderId)`), synchronizing `queryKeys.settings` immediately.
4. **Post-onboarding progressive discovery (`renderer/components/onboarding-get-started.tsx`):**
   - Empty new draft chats render a dismissible **Get started** strip (`aiden:onboarding:v2:get-started-dismissed`, reset via Settings → About **Show onboarding** or **Reset and restart…**) above `<Composer>` offering **Open folder**, **Try a Bot** (`BotTemplatesDialog`, gated by `capabilities.bots`, deduplicating in-flight creation and focusing `Ask <Bot Name>` on start without trigger `returnFocus` theft), and **Explore capabilities** (`CapabilityStudioDialog`). Empty-provider chats continue using `ChatPane`'s existing **Connect a provider** CTA.
   - **Capabilities** (`CapabilityStudioDialog`) wraps `OnboardingFeatureGallery` with category pills (`All`, `Build in your workspace`, `Choose and extend`, `Automate and stay in control`) and instant search across capability titles and descriptions.
   - `OnboardingFeatureGallery` renders full unclipped capability descriptions (`data-onboarding-feature-description`) below `<FeatureArt />` at resting opacity instead of hover-only overlays, keeping every tile's `onboarding-art/` code-drawn illustration and `oa-anim-*` Reduce Motion posture intact.

Desktop only; no Aiden Remote protocol revision, CLI change, or network calls during onboarding navigation.

## Acceptance

- Returning users with `outcome: "completed" | "deferred"` (`shouldOpenOnboarding`) skip the gate; partial progress resumes via `onboardingStepIndex(snapshot)` (`0` → `profile`, `1` → `provider`, `2` → `workspace`).
- Step 1 live theme and mode controls update `document.documentElement` (`data-appearance-mode`, `data-theme`) immediately without waiting for Settings.
- Step 2 expands built-in API-key, ACP harness, local-server, and custom-endpoint forms inline (`aria-pressed`, zero nested `role="dialog"` modals), preserves canonical `http://127.0.0.1:1234/v1` LM Studio connections across relaunch, and supports skipping provider setup cleanly into `"deferred"` mode.
- Step 3 scopes workspace permission writes strictly to the starter workspace and finishes into the composer in three steps.
- Empty new draft chats surface the **Get started** strip immediately on finish, persist dismissal across reloads, launch starter Bots cleanly without duplicate IPC submissions, and open the searchable, unclipped **Capabilities** dialog across `1000px`, `600px`, and `390px` viewports with platform-accurate `Model Freedom` and `Bot computers` copy.
- `npm run build`, `npm run lint`, `npm run test:onboarding`, `npm run test:preflight`, `npm run test:ci-policy`, `npm run type-check:e2e`, and Playwright Electron E2E specs (`guided-setup`, `onboarding-lmstudio`, `bots-starter`, `usage-data`, `linux-window-controls`, `settings-unification`) pass.
