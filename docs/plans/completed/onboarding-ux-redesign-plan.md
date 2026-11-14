# Onboarding UX redesign

Status: Complete locally (`onboarding_ux_redesign`).
Date: 2026-11-13.

## Scope

Desktop first-run onboarding replaces the split-screen five-step modal gate with a centered three-step setup gate (`max-w-[680px]` inside the full-bleed theme backdrop) and moves starter Bot creation and capability discovery into a dismissible post-onboarding **Get started** strip on empty new draft chats:

1. **Step 1 — Profile, live theme preview & privacy (`profile`):**
   - Collects optional `Your name` and `Role or context` (`profile:save`), live-updates `Appearance mode` (`Light`, `Dark`, `System`) and `Themes` (`appearance:save` + `applyAppearanceConfig`), and includes `UsageDataOnboardingRow` with its expandable **What’s sent** sheet (`analytics:acknowledgeNotice` on Continue).
   - Stepper nav (`aria-label="Setup steps"`) displays `1. Profile`, `2. Connect AI`, and `3. Workspace`.
2. **Step 2 — Connect your AI (`provider`):**
   - Four inline capability groups without secondary modal-on-modal dialogs:
     - **Sign in:** Codex, Claude, GitHub Copilot, and Google Antigravity (inline install / browser sign-in status).
     - **API keys:** OpenAI, Anthropic, Google Gemini, OpenRouter, xAI, DeepSeek, Mistral, and Groq with inline encrypted key entry (`providers:saveBuiltinCredentials` / `providers:auth:start`) and collapsed **Privacy & billing notes** disclosure.
     - **Local & private models:** Ollama, LM Studio (`http://localhost:1234/v1` canonical connection, persisted across restarts), and Apple Intelligence on supported Macs (`darwin` arm64, macOS 26+).
     - **More providers & custom endpoints:** Collapsible searchable directory of remaining built-ins plus inline **Other Custom Provider** (`providers:saveCustomConnection` with inline endpoint/model validation).
   - **Skip provider** advances directly to Step 3 and marks completion outcome `"deferred"` when no provider is ready by finish.
3. **Step 3 — Project folder & safety (`workspace`):**
   - Optional starter folder picker (`workspace:pickDirectory` / `workspace:open`, or folderless chats when omitted).
   - Scoped **Starter workspace permission** radio cards (`No access`, `Ask first` default, `Full access` with confirmation warning) applied only to the chosen starter workspace (`workspace:setPermissionMode`) rather than mutating global fallback settings when no folder is chosen.
   - Finishes directly into the main workspace via **Start using Aiden** (`onboarding:complete` with `"completed"` or `"deferred"`).
4. **Post-onboarding progressive discovery (`renderer/components/onboarding-get-started.tsx`):**
   - Empty new draft chats render a dismissible **Get started** strip (`aiden.onboarding.get-started.dismissed.v1`, also reopenable anytime via Command-K) with contextual primary action (**Connect a provider** when no provider is ready, otherwise **Open a folder** when folderless), **Try a Bot** (`StarterBotsDialog`, deduplicating in-flight creation and focusing `Ask <Bot Name>` on start), and **Explore capabilities** (`CapabilityStudioDialog`).
   - **Capabilities** (`CapabilityStudioDialog`) wraps `OnboardingFeatureGallery` with category pills (`All`, `Build in your workspace`, `Choose and extend`, `Automate and stay in control`) and instant search across capability titles and descriptions.
   - `OnboardingFeatureGallery` renders capability descriptions at full resting opacity (`data-onboarding-feature-description`, `line-clamp-3`) instead of hover-only overlays, keeping every tile's `onboarding-art/` code-drawn illustration and `oa-anim-*` Reduce Motion posture intact.

Desktop only; no Aiden Remote protocol revision, CLI change, or network calls during onboarding navigation.

## Acceptance

- Returning upgrade users with `onboardingCompleted: true` skip the gate; partial progress resumes at the earliest incomplete step (`resolveInitialStepId`: `!profileReady` → `profile`, `!providerReady` → `provider`, else `workspace`).
- Step 1 live theme and mode controls update `document.documentElement` (`data-appearance-mode`, `data-theme`) immediately without waiting for Settings.
- Step 2 expands built-in API-key and custom-endpoint forms inline (`aria-pressed`, zero nested `role="dialog"` modals), preserves canonical LM Studio connections across relaunch, and supports skipping provider setup cleanly into `"deferred"` mode.
- Step 3 scopes workspace permission writes strictly to the selected starter workspace and finishes into the composer in three steps.
- Empty new draft chats surface the **Get started** strip, persist dismissal across reloads, launch starter Bots cleanly without duplicate IPC submissions, and open the searchable, unclipped **Capabilities** dialog across `1000px`, `600px`, and `390px` viewports with platform-accurate `Model Freedom` and `Bot computers` copy.
- `npm run lint`, `npm run test:onboarding`, `npm run test:ci-policy`, `npm run type-check:e2e`, and Playwright Electron E2E specs (`guided-setup`, `onboarding-lmstudio`, `bots-starter`, `usage-data`, `linux-window-controls`, `settings-unification`) pass.
