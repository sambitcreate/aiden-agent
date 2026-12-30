# Rust/Rune port: Settings and onboarding

> Revised 2026-12-05 by the plan review. Where this spec and the master plan disagree, the master plan wins; see its section 13 (Review dispositions).

Area spec for the Rust/Rune rewrite of Aiden. Master plan: [`../rust-rune-port-plan.md`](../rust-rune-port-plan.md). Sibling specs referenced here: `design.md` (tokens, `aiden-ui` primitives), `shell.md` (window, router, SplitView, palette, kernel), `storage.md` (`DataStore`, runtime profile, secrets), `providers.md` (provider registry, credentials, connection dialogs), `transcript.md` (composer, approvals in chat).

Scope: the full-screen Settings route and every page under it, the first-run onboarding overlay, the local profile, appearance and theme switching, the permission and privacy surfaces inside Settings and onboarding, settings search, and settings persistence through the `settings:*` main handlers.

All line references are to this worktree at the commit the port branched from. Rune APIs named below were checked against the local Rune checkout `~/.cargo/git/checkouts/rune-c9b805e9ed8a3730/0d2cad2` (see Risk R1: that is not the pinned rev).

---

## 1. Inventory

### 1.1 Settings shell

| Behavior | Source |
|---|---|
| Route `/settings?section=<id>`, the section is the only URL state; parsed by `parseSettingsSearch` | `renderer/main/router.tsx:243-252`, `renderer/shared/settings-section.ts:584-595` |
| Full-screen two-pane view: `SplitView` sidebar (default 272, min 236, max 340, shared `storageKey="aiden-agent"`), Back to app, "All settings" header, search field, grouped nav, content scrollport | `renderer/main/settings-view.tsx:253-407` |
| 32 sections, 21 pages, 5 groups, tab and anchor model (`links` on Appearance, `bots` on Approvals) | `renderer/shared/settings-section.ts:1-361, 363-435` |
| Section descriptions (one per section, `computer` noun is "Mac" on macOS, "computer" elsewhere) | `renderer/main/settings-view.tsx:218-251` |
| Pages that draw their own heading (`providers, skills, mcp, hooks, appearance, websearch, shortcut`) | `renderer/main/settings-view.tsx:121-129` |
| Host capability filtering (`computerUse, devices, botComputers, hooks, mcpServer, geminiLive?, bots?`), fallback to page's first available tab, then `providers` | `renderer/shared/settings-section.ts:437-543` |
| Settings search: every whitespace term must appear in title + keywords + description, any order; a row opens the first matching tab, a tab whose title matches wins | `renderer/shared/settings-section.ts:545-582` |
| Tab strip for merged pages (`Tabs`, `aria-label` = page title, `mb-7`), hidden for one-tab pages; only the selected panel mounts | `renderer/components/settings/settings-page.tsx:79-107` |
| Navigation is `replace: true` inside Settings so Back to app leaves in one step; anchors carry a `Date.now()` request in history state | `renderer/lib/settings-section.ts:9-20`, `settings-view.tsx:280-281` |
| Per-section scroll restoration id `settings-<section>`; new tab starts at top | `renderer/main/settings-view.tsx:282-296` |
| Anchor glide (`glideIntoView`, instant under Reduce Motion), request counts only for its own section | `renderer/components/settings/approval-mode-settings.tsx` (anchor effect), `renderer/lib/scroll-into-view.ts` |
| Aiden Live guard: 26 sections are user-only (`LiveGuard guard="you"`), Appearance/Links are live-safe | `renderer/main/settings-view.tsx:172-216` |
| Command palette has one row per section with the page title as detail; `settings.open` (⌘,), `settings.search`, `workspace.settings` (⇧⌘,) | `renderer/components/command-palette.tsx`, `renderer/shared/keybindings.ts:318-340, 711-720` |
| Assistant-facing page list (`assistantSettingsPages`) for the "show me the setting" chat control | `renderer/shared/settings-section.ts:477-482` |

### 1.2 Shared Settings primitives

| Primitive | Source | Notes |
|---|---|---|
| `SettingsPage`, `SettingsPageHeading`, `SettingsAnchorContext` | `renderer/components/settings/settings-page.tsx:1-77` | heading `h1` + description `p` |
| `FieldSet` (group title, `hint`, `action`, card) | `renderer/components/ui.tsx:372-398` | `section.settings-group @container mb-7` |
| `Field` (label, hint, description, horizontal/vertical) | `renderer/components/ui.tsx:400-447` | grid columns, inset separator |
| `FieldRowButton` | `renderer/components/ui.tsx:449-512` | flush row, inset focus |
| `SettingsDisclosure` (fold, `defaultOpen` latch, children stay mounted) | `renderer/components/ui.tsx:514-563` | |
| `Switch`, `RadioGroup`, `RadioGroupItem`, `RadioChoiceCard` | `renderer/components/ui.tsx:2558-2668` | |
| `Tabs` | `renderer/components/ui-primitives.tsx:87-118` | |
| `ListSearchField` | `renderer/components/list-search-field.tsx:1-97` | |
| `InfoHint` (two short sentences, trigger keeps focus) | `renderer/components/ui-info-hint.tsx` | rules in `docs/settings-design-system.md` "InfoHint rules" |
| `Callout`, `Badge`, `AlertDialog`, `Dialog`, `Select`, `Input`, `BotPageSkeleton`, `toast` | `renderer/components/ui.tsx` and siblings | owned by `design.md`; consumed here |
| Radio arrow navigation helper (one tab stop, arrows, Home/End) | `renderer/components/settings/radio-navigation.ts` | |
| Optimistic save hooks: `useSettingsSave` (`guard: "state" | "ref"`), `useSettingsPatch` (show at once, roll back + toast) | `renderer/lib/use-settings-save.ts:1-56`, `approval-mode-settings.tsx` (`useSettingsPatch`) | |

### 1.3 Pages (section → file → backend)

`v0.1` column: **Y** = in the v0.1 cut (section 5), **P** = partial, blank = later.

| Group / Page | Sections (tabs) | Main files (lines) | Backend calls | v0.1 |
|---|---|---|---|---|
| Models & Context / Providers | `providers` | `providers-settings.tsx` (655), `provider-editor.tsx` (667), `builtin-provider-editor.tsx`, `codex-provider-settings.tsx` (646), `provider-model-visibility.tsx`, `provider-setup-row.tsx`, `custom-model-options.tsx`, `guided-provider-chooser.tsx` (171), `provider-key-dialog.tsx` (79), `local-provider-dialog.tsx` (100) | `providers:*`, `settings:setModelVisibility`, `settings:{show,hide}AllProviderModels`, `settings:setGeminiUsageScope`, catalog refresh | **P** |
| Agent Slider | `agentSlider` | `agent-slider-settings.tsx` (1056) | `settings:setAgentSlider`, `settings:seedAgentSlider` | |
| Context & Limits | `limits` | `limits-settings.tsx`, `compaction-budget-settings.tsx`, `context-settings.tsx` | `settings:set` (`compactionEngine`, `cacheWarmingEnabled`, `longPromptCacheRetention`, `usageLimitWaitHours`, `spendingLimits`), `settings:setCompactionModelBudget` | |
| Subagents | `subagentModels`, `subagents`, `subagentWatchdog` | `subagent-*-settings.tsx`, `subagent-agent-detail-sheet.tsx` | `settings:setSubagentModels`, `settings:setSubagentWatchdog`, agent approval IPC | |
| Capabilities / Skills | `skills` | `skills-settings.tsx` | skills IPC, `skillsEnabled` | |
| Connectors | `mcp` | `mcp-settings.tsx` (1109) + 10 `mcp-*` files | MCP IPC | |
| Hooks | `hooks` | `hooks-settings.tsx` (1226) | hooks IPC | |
| Web Search | `websearch` | `web-search-settings.tsx` (2032), `web-search-key-pool.tsx`, `web-page-settings.tsx` | web search IPC | |
| Image Generation | `imageGeneration` | `image-generation-settings.tsx` (1113) | image IPC (own key namespace) | |
| Memory | `memory` | `memory-settings.tsx`, `memory-facts-section.tsx` | `memoryEnabled`, memory IPC | |
| Autonomy & Devices / Approvals | `approvals`, `appControls` (+ anchor `bots`) | `approval-mode-settings.tsx` (248), `approval-rules-settings.tsx` (530), `app-control-settings.tsx` | `settings:set` (`approvalMode`, `approvalModel`, `approvalChangesSeen`, `botMessaging`, `childChats`, `botRoutinesGoAhead`, `appControlPolicy`), approval rules IPC | **P** (When Aiden asks only) |
| Scheduled tasks | `scheduledTasks` | `scheduled-tasks-settings.tsx` | `scheduleApi.settings` | |
| Computers & VMs | `computerUse`, `botComputers` | `computer-use-settings.tsx`, `bot-computers-settings.tsx`, `bot-computer-base-screen.tsx` | computer-use, bot-computer IPC | |
| Bots | `botBubbles` | `bot-bubbles-settings.tsx` | `botBubblesEnabled`, `botBubblesFloatOverApps` | |
| Simulator | `simulator` | `device-workspace-settings.tsx`, `simulator-settings.tsx`, `simulator-ssh-hosts.tsx` | devices IPC | |
| Voice & Channels / Voice & Speech | `voice`, `tts`, `geminiLive` | `voice-settings.tsx`, `dictation-*`, `local-voice-settings.tsx`, `tts-settings.tsx`, `gemini-live-settings.tsx`, `live-*-settings.tsx`, `gemini-voice-setup-dialog.tsx`, `model-manager-view.tsx` | voice, TTS, Live IPC | |
| Connections | `remoteAccess`, `peerHosts`, `otherApps`, `telegram` | `remote-access-settings.tsx` (1031), `peer-*`, `aiden-mcp-settings.tsx`, `telegram-settings.tsx` | Remote, peer, Aiden MCP, Telegram IPC | |
| App / Appearance | `appearance` (+ anchor `links`) | `appearance-settings.tsx` (644), `sidebar-view-picker.tsx`, `links-settings.tsx`, `quick-chat-settings.tsx` | `settings:getAppearanceState`, `settings:previewAppearance`, `settings:set {appearance}`, `nativeTheme:*` | **P** |
| Keyboard shortcuts | `shortcut` | `shortcut-settings.tsx` (419), `dictation-shortcut-settings.tsx` | keybinding IPC | **P** (read-only list) |
| Storage | `storage` | `storage-settings.tsx` (679) | storage inventory IPC | |
| About | `about` | `about-settings.tsx` (326), `diagnostics-settings.tsx`, `harness-runtime-section.tsx` | `app:getInfo`, update IPC, `app:requestOnboardingReset`, analytics IPC | **P** |

Pop-ups that belong to this area but are not Settings pages: Workspace settings (`renderer/components/workspace-settings-dialog.tsx`, `renderer/lib/workspace-settings-view.ts`, `workspace-settings-dialog-state.ts`) and browser settings (`renderer/components/browser-settings.tsx`).

### 1.4 Onboarding

| Behavior | Source |
|---|---|
| Full-window modal overlay that blocks the workbench until main confirms state ("fail closed"); `waitForOnboardingActiveCheck` gate for early navigation | `renderer/components/onboarding-flow.tsx:108-170` |
| Three visible steps `profile` → `provider` → `tour` ("Your name", "Connect AI", "Finish setup") | `onboarding-flow.tsx:105-106` |
| Load: `app:getOnboardingState(legacyComplete)` or `app:setOnboardingOutcome("incomplete")` on reopen; generation counter discards stale loads; lazy-loaded step modules | `onboarding-flow.tsx:225-304` |
| Reopen from About → Show onboarding (`aiden:show-onboarding` window event) | `onboarding-flow.tsx:297-304`, `about-settings.tsx:200-216` |
| Profile step: name input (max 80), Enter submits, `profile:setName` then `app:setOnboardingProgress("profile")` | `onboarding-flow.tsx:384-401, 598-635` |
| Provider step: existing connections ("Use this connection: X", "Finish connection: X", "Review chat access: X"), Codex shortcut, `GuidedProviderChooser` (3 methods + Advanced connection), Set up later skip, provider sub-dialogs (`ProviderEditor`, `BuiltinProviderEditor`, `ProviderKeyDialog`, `LocalProviderDialog`, `GeminiVoiceSetupDialog`); on Continue persists progress, model selection, seeds the Agent Slider | `onboarding-flow.tsx:332-436, 637-689, 779-835`, `guided-provider-chooser.tsx` |
| Tour step: skipped-provider note, Usage data switch row, first-Bot step (when Bots exist on host and none yet), "Explore Aiden's features" gallery, "Other features and privacy" fold with TTS, cache warming and image-key disclosures | `onboarding-flow.tsx:691-756`, `onboarding-bots-step.tsx`, `onboarding-feature-gallery.tsx` (516), `onboarding-art/*` |
| Finish: `analytics.markNoticeShown("ok")` if the usage row showed enabled, `app:setOnboardingOutcome("completed" or "deferred", providerId)`, legacy marker, open first Bot chat and accept its access, focus composer | `onboarding-flow.tsx:437-486` |
| Main-owned state: `OnboardingState { version: 2, outcome, lastSatisfiedStep, selectedProviderId? }` in `settings.json` `onboarding`; readiness check; legacy migration; reconcile completed → incomplete when setup is no longer ready | `renderer/shared/onboarding.ts`, `main/services/onboarding-state-core.ts` (87), `main/services/onboarding-state.ts` (200), `main/index.ts:1658-1734` |
| Analytics `onboarding_finished { outcome, provider_id? }` (registry event) | `main/services/analytics/analytics-events.ts:45` |
| Onboarding reset ("Reset and restart…"): removes profile, providers, keys, preferences; keeps chats and projects | `main/services/onboarding-reset-core.ts`, `onboarding-reset.ts`, `about-settings.tsx:269-320` |
| API-key validation without a chat message | `main/services/onboarding-provider-validation.ts`, `provider-key-dialog.tsx` |
| One-time usage-data notice for installs that finished onboarding before it existed | `renderer/components/usage-data.tsx:248-314` |

### 1.5 Profile

| Behavior | Source |
|---|---|
| `profile:get` seeds a name from the OS (`/usr/bin/id -F` on macOS, title-cased username elsewhere, fallback "Aiden User") | `main/services/profile.ts` |
| Validation: NFKC, control chars → space, collapse whitespace, trim, non-empty, ≤ 80 chars, exact error copy | `main/services/profile-core.ts` |
| Profile route (`/profile`): editable name, usage summary metrics, date range, share/save snapshot PNG | `renderer/main/profile-view.tsx` (404), `main/services/profile-share*.ts`, `renderer/lib/usage-profile-data.ts`, `renderer/lib/profile-share-data.ts` |

### 1.6 Appearance and theme switching

| Behavior | Source |
|---|---|
| `AppearanceConfig` v1: mode, light/dark `ThemeVariantConfig`, fonts, sizes, reduce motion, chat width, work details, busy send, Linux title bar, etc.; defaults; normalize/parse; 10 presets (`aiden, slate, berry, moss, paper, calm, graphite, dusk, midnight, monochrome`) | `renderer/shared/appearance.ts:1-460, 509-740` |
| `resolveThemeTokens(variant, scheme)` → CSS custom properties, contrast safety (`themeVariantSafetyIssues`) | `renderer/shared/appearance.ts:905-1236` (owned by `design.md`) |
| Runtime apply, local cache (`aiden-agent.appearance-v1`), intent revisions (latest wins), native theme reconcile, applied scheme subscription | `renderer/lib/appearance-runtime.ts` |
| Appearance page: mode cards (System/Light/Dark with mini previews), theme tiles (5-col grid, previews in the applied scheme), "Current theme: X", Chat width cards, Sidebar view picker, Chat group (work details, collapse timing, tool activity, busy send, context usage, inline visuals), Linux Window group; debounced save 220 ms, preview broadcast, save error banner with Retry | `renderer/components/settings/appearance-settings.tsx:85-644`, `renderer/styles.css:2135-2460` |
| Main: `settings:getAppearance`, `settings:getAppearanceState` (pending flag), `settings:previewAppearance` (other windows follow the preview), `nativeTheme.setThemeSource/getInfo/onChanged` | `main/handlers/providers.ts:281-291`, `main/services/appearance-preview-core.ts` |

### 1.7 Persistence (`settings:get` / `settings:set`)

| Behavior | Source |
|---|---|
| `settings:get` = `configStore.getSettings()` overlaid with a pending `lastWorkspaceId` write | `main/handlers/providers.ts:277-280` |
| `settings:set(patch)`: `parseSettingsPatch` (strict / lenient / present parsers per key), Linux hold-to-talk transaction, `configStore.setSettings`, `applySettingsEffects`, Quick Chat sync, Bot bubble sync, `settings:controls-changed` broadcast, approval-mode analytics, spending and usage-limit hooks; returns the saved `AppSettings` | `main/handlers/providers.ts:416-447`, `main/handlers/settings-patch.ts` (121) |
| Fields that have their own calls and are rejected by `setSettings`: `agentSlider`, `subagentModels`, `subagentWatchdog` | `main/services/config-store-core.ts:1210-1245` |
| `AppSettings` (about 110 optional fields) | `renderer/shared/ipc-settings-usage-contracts.ts:212-330` |
| Files: device-local `<userData>/settings.json` (`{ settings: {...} }`), portable `~/.aiden/config.json` (providers, MCP, skills, Agent Slider), local `<userData>/config.json`, `provider-model-cache.json`; `DataStore` atomic writes with rescue copies | `main/services/portable-config-core.ts:155-158, 1835-1900`, `main/services/data-store.ts` (owned by `storage.md`) |
| Post-save effects (`stopCacheWarmers`, revoke Computer Use grants, stop Live, skills invalidation, publish appearance, publish controls) | `main/services/settings-application-effects-core.ts` |

### 1.8 Permissions and privacy surfaces in this area

Approvals mode and rules, Computer Use access disclosure, Usage data switch and "What's sent" sheet, Text to Speech cloud notice, onboarding privacy fold, Image Generation key separation note, Live guard (`data-live-guard="you"`), Apps using Aiden token sheet, Hooks approval, Connectors env review. Rules: `docs/settings-design-system.md` "InfoHint rules" (privacy, data leaving the device, charges and unattended authority stay visible on the page, never in a hint).

---

## 2. Exact UX contract

The Rust build must be pixel- and behavior-equivalent to the Electron build for every surface it ships. Everything below is a requirement, not a suggestion. Token names refer to `design.md`; values are the resolved defaults at `--ui-font-size: 14px`.

### 2.1 Settings shell geometry (`settings-view.tsx:299-406`)

- Sidebar pane: width 272 default, 236 min, 340 max, resizable, persisted under the same key as the chat shell (`storageKey="aiden-agent"`), collapsible with the shared SplitView toggle and history buttons in the sidebar actions slot (owned by `shell.md`).
- Sidebar inner column: padding 0 12 16 12 (`px-3 pb-4`).
- Back to app: transparent button, min height 40, padding-x 8, gap 12, `text-regular` (14/20), font-weight normal, `text-secondary`, ChevronLeft 20 px, left aligned, margin-bottom 8. Action: history back (leaves Settings in one step).
- "All settings" header: min height 40, padding-x 8, gap 12, ListFilter icon 20, `text-large-strong` (16/24) weight 500, `text-primary`, margin-bottom 16.
- Search: `ListSearchField` full width, clearable, placeholder `Search settings…`, aria-label `Search settings`, clear button aria-label `Clear settings search`; margin-bottom 24. Field: min height 32, radius `--radius-control` (12), fill `--surface-input` resting, `--surface-control` while focused, padding 4/10, gap 8, Search icon 16 `text-tertiary`, input `text-regular`, placeholder `text-secondary`, clear button 20 px circle, X 14, hover `control-hover`. Escape inside the field (capture phase) clears the query and blurs the field (`settings-view.tsx:323-334`).
- Nav (`aria-label="Settings"`): groups 20 apart (`space-y-5`); group label `text-small-strong` (12/16, weight 500), `text-tertiary`, padding-x 12, margin-bottom 8; rows 2 apart; row min height 40, padding 8/12, gap 12, `text-regular` `text-primary`, icon 20 in `text-secondary`, title truncates; row shape is the global button squircle (`--radius-button` 16, continuous corners; `styles.css:861-864`); hover `--surface-list-hover`; pressed and keyboard-focused `--surface-list-selection`; selected row `--surface-list-selection` and `aria-current="page"`; background transition `--motion-duration` 200 ms with `--motion-easing` `cubic-bezier(0.16, 1, 0.3, 1)`.
- Nav icons (lucide, 20 px): Providers `Server`, Agent Slider `SlidersHorizontal`, Context & Limits `Hourglass`, Subagents `Users`, Skills `Wand2`, Connectors `Plug`, Hooks `Webhook`, Web Search `Globe`, Image Generation `Image`, Memory `MemoryCardIcon` (SD-card silhouette, never a brain), Approvals `Bot`, Scheduled tasks `Clock3`, Computers & VMs `Monitor`, Bots `MessageCircle`, Simulator `TabletSmartphone`, Voice & Speech `Mic`, Connections `Smartphone`, Appearance `Palette`, Keyboard shortcuts `Keyboard`, Storage `HardDrive`, About `Info` (`settings-view.tsx:96-118`). Icon glyphs come from the same lucide path data (see `design.md` icon pipeline).
- Empty search: `role="status"` paragraph, padding 8/12, `text-small` relaxed leading, `text-tertiary`: `No settings match “<query>”.` (curly quotes, trimmed query).
- Content: scroll area titled "Settings"; inner column `max-width 1024` (`max-w-5xl`), centered, padding 24/20; container named `settings-content` with `--settings-card-radius: 16px`, `--settings-card-fill: color-mix(--surface-popover 72%, transparent)`, `--settings-row-inset: 16px`, `--settings-row-gap: 18px` (`styles.css:1237-1243`).
- Page: padding-bottom 28. Heading margin 0 4 26; `h1` `clamp(20px, ui-font-size × 1.85, 32px)` (25.9 at 14), weight 600, tracking -0.025em, line-height 1.25, `text-primary`; description margin-top 6, `text-small` (12), line-height 1.5, `text-secondary` (`styles.css:1246-1269`).
- Tab strip (merged pages): margin-bottom 28 (`mb-7`), wraps, gap 4, `role=tablist` with `aria-label` = page title and looping arrow keys; trigger height 28, padding-x 12, radius `--radius-menu` (8), `text-small`, `text-secondary`; hover and active fill `--surface-control` with `text-primary`; transition background+color 200 ms. Tab panel `role=tabpanel` labelled by the active tab (`settings-page.tsx:79-107`, `ui-primitives.tsx:87-118`).

### 2.2 Groups and rows (`ui.tsx:372-563`, `styles.css:1271-1371`)

- `FieldSet`: margin-bottom 28. Header margin 0 4 12, flex, gap 6; title `text-strong` (14/20) weight 600 (the `.settings-page` override wins over `text-large-strong`); optional hint after the title; optional action pushed to the end.
- Card: no border, radius 16, fill `--settings-card-fill`, shadow `--elevation-control` (light `0 1px 2px -1px rgb(0 0 0/.1), 0 4px 10px -8px rgb(0 0 0/.16)`; dark `0 1px 3px -1px rgb(0 0 0/.58), 0 5px 12px -9px rgb(0 0 0/.78)`, `styles.css:439, 532`), overflow visible so focus rings are not clipped.
- `Field`: min height 64, padding 12/16, gap 18; inset separator 1 px `--border-separator` from x=16 to width-16 at the bottom, hidden on the last row. Horizontal: two equal columns `minmax(0,1fr) minmax(0,1fr)`, control column right-aligned flex; a row containing a switch uses `minmax(0,1fr) auto` centered. Label `text-strong` `text-primary` with optional hint 6 px after; description margin-top 2, `text-small`, `text-secondary`, max width 34rem (476). ARIA: `role=group` labelled by the label, described by the description.
- Container breakpoint: when the content container is 540 px or narrower, horizontal rows stack into one column with gap 8, except rows with a switch, which keep the trailing column. This is a container query, not a window breakpoint.
- `FieldRowButton`: min height 56, padding 12/16, gap 12, flush (radius 0) except first/last rows take the card radius on their outer corners; hover `list-hover`, pressed `list-selection`; disabled opacity 0.45; inset separator like Field; keyboard focus ring offset -2.
- `SettingsDisclosure`: card like `FieldSet` (`mb-7`); summary row min height 56, padding 12/16, gap 12, hover `list-hover`; title `text-large-strong`, optional badge; summary line `text-small` `text-secondary` truncated; ChevronDown 16 `text-tertiary` rotating 180° over 200 ms when open; content under a 1 px top separator; children stay mounted when closed; `defaultOpen` turning true opens it unless the user already toggled it.
- `RadioChoiceCard`: radius `--radius-card` (12), fill `--surface-well`, padding 12/14, gap 12; hover `list-hover`; checked `list-selection`; radio 16 px circle, fill `--text-tertiary`-tone (`bg-tertiary`) resting, `bg-secondary` hover, `fill-accent` checked with a 6 px `fill-accent-foreground` dot; no borders anywhere; disabled opacity 0.45.
- `Switch`: track 40×24 pill, resting `control-hover` fill with `shadow-control-pressed`, hover/focus `control-active`; checked `fill-accent` with `shadow-control`, hover `fill-accent-hover`; thumb 20 px, white when off in every theme, `fill-accent-foreground` when on, translate x 2 → 18; transitions 200 ms standard easing; disabled opacity 0.45.
- Keyboard focus ring for all non-text controls: 2 px `--focus-ring`, offset 2 (or the component's `--keyboard-focus-offset`: -2 inside cards, 3 on theme tiles); rings show only after keyboard navigation (pointer modality hides them, `styles.css:917-930`). Text inputs show no ring: focus is a deeper fill and the caret.

### 2.3 Appearance page (`appearance-settings.tsx`, `styles.css:2135-2460`)

- Own heading `Appearance` / `Pick a theme, choose when Aiden uses its light or dark look, and set how wide conversations read.` (same metrics as 2.1).
- While loading: page `aria-busy`, inert, opacity 0.72.
- Save error banner (`role=alert`): margin -12 4 18, padding 10/12, radius 12, fill `color-mix(--support-red 9%, --surface-popover)`, `text-small` line-height 1.4; bold `Appearance changes are not saved.` + message; transparent small `Retry`.
- Theme section: `h2` "Theme" (`text-strong`, 600, margin 0 4 12). Mode picker: `radiogroup` "Theme mode", 3 equal columns, gap 12, margin-bottom 18. Card: preview with aspect ratio 1.52, radius 12, `elevation-control`, hover `elevation-control-hover` (150 ms ease-out); System shows a light and a dark half; preview scene geometry: toolbar pill (left 8%, top 13%, 38%×5), sidebar (inset 29% auto 0 8%, width 30%, top-left radius 8), content (inset 29% 8% 0 38%, padding 13% 10%, three 4 px bars at 62%, 90%, 74% width, gap 7). Label row: margin-top 8, padding 3/8, radius 12, `text-small` 500, icon 14 (Monitor/Sun/Moon), gap 5; checked label gets `list-selection` fill and `text-primary`.
- Theme tiles: `radiogroup` "Themes", 5 columns, gaps 16 (row) / 10 (column). Tile swatch aspect 1.52, radius 12, preset canvas fill, foreground "Aa" 30 px weight 500 tracking -0.02em; accent dot 11 px at right/bottom 8 with `0 0 0 1.5px rgb(255 255 255/.55), 0 1px 3px rgb(0 0 0/.3)`; selected check badge 21 px circle at -7/-7, `surface-popover` fill, `accent` check 11 px, `0 0 0 1px border-separator, elevation-control`; label padding 3/9, radius 12, `text-small` 500; selected label `list-selection` fill. Tiles always preview the scheme the window shows now, or a just-requested Light/Dark before the OS confirms it. Focus ring offset 3.
- "Current theme: <Label or Custom>" margin 14 4 0, `text-small` `text-secondary`.
- Chat width cards: Narrow 44rem, Default 52rem, Wide 64rem, Full none; preview column widths 44%/default/74%/100%.
- Radio groups use one tab stop, arrows move and select, Home/End jump; mode radios never disable while a mode change is pending (focus must not drop); the newest pending mode wins and a refused mode restores the previous one with a toast `Aiden could not change the theme mode.`
- Save pipeline: every edit applies immediately to this window, broadcasts `settings:previewAppearance` to other windows, then saves after 220 ms of quiet (`scheduleSave`); leaving the page with a dirty config flushes the save at once.

### 2.4 Approvals, When Aiden asks (`approval-mode-settings.tsx`)

- Optional "What changed" callout (upgrade installs until `approvalChangesSeen`), four bullets with the computer noun, `Got it` saves `approvalChangesSeen: true`.
- `FieldSet` "When Aiden asks" with InfoHint topic "approval modes" text: `Every Bot and workspace follows this, unless a workspace has its own in Workspace settings. Passwords and codes always come to you. Purchases and money do too, except in Never ask.`
- Vertical `RadioGroup` "Approval mode", padding 8, gap 4, `RadioChoiceCard` per mode: `Auto` — `A model approves routine actions and asks you about the rest.`; `Ask` — `Asks before sending, spending or changing anything.`; `Never ask` — `Runs commands on your <computer>, changes files, uses Computer Use and goes ahead with purchases without asking. Passwords and codes still come to you, and your block rules, hand-off rules and approval hooks apply.` (`renderer/shared/approval-mode.ts:16-31`). Auto shows only with a usable model; otherwise the note `Auto appears once a model is connected in Providers.` Unset mode reads Auto only when `approvalModeOrigin === "fresh"`, else Ask (`approval-mode.ts:69-79`). A failed save rolls back with toast `Couldn't change approvals.`

### 2.5 Onboarding (`onboarding-flow.tsx:494-778`)

- Overlay: full window, `z 60`, fill `--background` (canvas), padding 44 top / 16 sides and bottom (12 under 520 px wide); Escape and outside clicks are swallowed; screen-reader title `Set up Aiden`, description `Add your profile and a model connection, then review Aiden's core features.`
- Panel: `min(860, 100vw-32)` × `min(600, 100vh-60)`, radius `--radius-dialog` (16), fill `--surface-popover`, shadow `--elevation-onboarding`, two columns `220 | 1fr`; at window width ≤ 760 one column, full size, aside hidden; a 40 px drag strip across the top.
- Aside: right 1 px separator, fill `--theme-sidebar`, padding 28 20 20; app icon 56; `Set up Aiden` heading `text-heading2` (18/24) margin-top 20; blurb `text-small` secondary, leading 20, margin-top 8: `Add your profile and one model connection. You can change either later in Settings.`; progress list `aria-label="Setup progress"`, items gap 8, circle 20 with `text-mini` semibold tabular numbers, done/current circles `fill-accent`, future `control` fill, done shows Check 12; current item `aria-current="step"`.
- Header: height 56, bottom separator, padding-x 24 (16 under 520), `Step N of 3` `text-small-strong` secondary; on the provider step before a connection, a small transparent `Set up later` button (height 28, padding-x 8). At ≤ 760 a 32 px app icon precedes the step label.
- Body scrolls (overscroll contained), padding 20/24. Each step heading is an `h2` with `tabIndex=-1` that receives focus on every step change (next animation frame) and scroll resets to top.
- Profile step copy: `What should Aiden call you?` / `This personalizes your profile and model context on this device.` / label `Name` / placeholder `Your name` (height 40, max 80) / lock line `Stored privately on this device.` Icons: UserRound, Lock in `accent-text`.
- Provider step copy: `Connect your AI` / `Choose something you already use.`; connected card (`role=status`, `well` fill, radius 12, padding 16): `<label> is ready for chat`, model id, `Choose another connection`; loading `Loading providers…`; error `Couldn’t load providers.` + `Try again`; chooser methods `I have an account` / `Sign in with ChatGPT or another service.`, `I have an API key` / `Use a key from your AI provider.`, `I run a local model` / `Connect LM Studio or Ollama.`; sub-headings `Choose your account`, `Who issued your key?`, `Which app runs your model?`, `Other setup methods`; back `Connection methods`; fold `Advanced connection` / `Custom endpoints, Tailscale servers, and other setup methods` with `Custom endpoint`, `Tailscale server`, `Other setup methods`; empty `No providers offer this setup method.` Focus moves to the method heading when a method opens and back to the method button when it closes (`guided-provider-chooser.tsx:42-48`).
- API key dialog: title `Connect OpenAI` / `Connect Anthropic`, description `Your provider bills API usage. Aiden checks the key without sending a chat message and stores accepted keys encrypted on this device.`, field `API key` (password, placeholder `Paste your API key`), confirm `Validate key` / `Validating…`, error inline `role=alert`.
- Tour step copy: skipped card `Provider setup skipped` / `Add one anytime from Settings → Models & Providers → Providers.`; heading `Finish setup`; usage row `Share anonymous usage and crash data` / `Helps improve Aiden. Never includes your chats, files or keys.` (or `Turned off by your environment (DO_NOT_TRACK or AIDEN_ANALYTICS)`), with the `What’s sent` link opening the live analytics-registry sheet over the setup dialog; folds `Explore Aiden’s features`, `Other features and privacy` with the four disclosure paragraphs verbatim from `onboarding-flow.tsx:727-755`.
- Footer: top separator, padding 16/24; `Back` (transparent, ChevronLeft, disabled on step 1 and while saving); primary accent button with press feedback: `Next` → `Continue setup` (provider step, only once connected) → `Start using Aiden`, with ChevronRight; disabled until the step can continue (non-empty trimmed name; a connection; ready state).
- Loading: `Checking setup…` with a spinning LoaderCircle 16 (spin only when motion is allowed), `role=status`, `aria-live=polite`. Load error: red surface card with message (`Aiden couldn't load onboarding progress.` fallback) and `Try again`.
- Toasts: `Couldn't save your profile name.`, `Couldn’t save the Bot setup step.`, `Aiden couldn't finish onboarding.`; provider error line `Couldn’t save the connection. Choose it again to retry.`, `This connection has no available chat model. Check model visibility and chat access in Settings → Providers.`
- After finish: overlay closes and the composer takes focus when shown.

### 2.6 Copy

All copy is ported verbatim, including typographic apostrophes and quotes as they appear in source (the source mixes `'` and `’`; keep each string exactly as it is, Risk R6). The Rust port stores Settings copy in one `aiden-settings-core::copy` module (plain `&'static str` and `fn(..) -> String` for interpolated strings), generated or checked against the TS sources by a parity test (section 4.3) rather than retyped by hand. Section titles, tab labels, keywords and descriptions come from `settings-section.ts` and `settings-view.tsx:218-251` and are ported as const tables.

### 2.7 Keyboard and focus

| Key | Behavior | Source |
|---|---|---|
| ⌘, / Ctrl+, | Open Settings at the last or default section; does nothing while Settings is open | `keybindings.ts:330-340`, `docs/settings-design-system.md` "Pages and tabs" |
| ⇧⌘, | Workspace settings pop-up for the current workspace with a folder | `keybindings.ts:711-720` |
| Escape in Settings search | Clear the query and blur | `settings-view.tsx:323-334` |
| Tab / Shift+Tab | Back to app → search → nav rows → tabs → page controls (DOM order) | |
| Arrow keys in tab strip | Move between tabs (looping), selecting on focus | Radix Tabs `loop` |
| Arrow keys, Home, End in radio groups | One tab stop, move and select | `radio-navigation.ts` |
| Enter in onboarding name field | Next | `onboarding-flow.tsx:624-626` |
| Escape in onboarding | Ignored | `onboarding-flow.tsx:157-158` |
| F6 regions | Settings content is one region (`ScrollArea title="Settings"`) | owned by `shell.md` |

Focus rules: switching tabs keeps focus on the chosen tab (the scrollport stays mounted); dialogs return focus to their trigger (`returnFocus`), falling back to the Continue button in onboarding; anchors glide the row to the middle of the scrollport.

### 2.8 Motion

| Motion | Value | Reduce Motion |
|---|---|---|
| Hover/selection fills, switch, tab, disclosure chevron | 200 ms, `cubic-bezier(0.16, 1, 0.3, 1)` | instant |
| Theme preview shadow lift | 150 ms ease-out | instant |
| Anchor glide to row | `glideIntoView` (interruptible; stops when the user scrolls or leaves) | instant jump |
| Onboarding spinner | continuous spin (`motion-safe` only) | static icon |
| Fast/exit durations available to components | 120 ms; large panels 360 ms `cubic-bezier(0.22, 1, 0.36, 1)` | instant |

Reduce Motion follows `AppearanceConfig.reduceMotion` (`system`/`on`/`off`); `system` reads the OS through `Cx::system_reduced_motion()`, and the app applies the effective choice with `Cx::reduced_motion(on)` / reads it with `Cx::is_reduced_motion()` (`crates/rune/src/runtime/cx.rs:606, 698, 701`).

### 2.9 States

- Loading: pages with lists show `BotPageSkeleton` (for example Providers `Loading connections`, Shortcuts `Loading shortcuts`); Appearance shows the busy inert page; onboarding shows `Checking setup…`.
- Error: inline `role=alert` card near the failed action with a `Try again` button (Providers: `Couldn’t read all connections.`); toasts for failed saves, always after rolling the control back.
- Empty: Providers with no connections shows a card `Give Aiden a way to reply` / `Connect an account, use an API key or run a model on your <computer>.` with an accent `Connect AI` button; with connections the button reads `Connect another AI` (filled).
- Optimistic: switches and radios show the new value immediately and roll back on failure.

---

## 3. Rust/Rune design

### 3.1 Crates

| Crate | Kind | Purpose | Mirrors |
|---|---|---|---|
| `aiden-settings-core` | headless, `#![forbid(unsafe_code)]`, no Rune dep | Settings map (`SettingsSection`, `SettingsPageId`, `SettingsGroup`, destinations, pages, capability filter, resolve, search), copy tables, `AppSettings` model with serde, `SettingsPatch` parser (strict/lenient/present), approval-mode helpers, appearance model (`AppearanceConfig`, presets, normalize/parse), profile name validation, onboarding state model and pure functions, settings save and appearance intent state machines | `renderer/shared/settings-section.ts`, `settings-patch.ts`, `shared/appearance.ts` (model half), `shared/onboarding.ts`, `onboarding-state-core.ts`, `profile-core.ts`, `approval-mode.ts`; opencode `features/settings/src/{search,prefs,types}.rs` patterns |
| `aiden-settings-service` | headless, async, `#![forbid(unsafe_code)]` | The main-process side: `SettingsService` (`get`, `set(patch)`, `get_appearance_state`, `preview_appearance`, special setters), `OnboardingService`, `ProfileService`, `SettingsEffects` trait, broadcast of `settings:controls-changed` and appearance; built on the `SettingsStore` and `PortableStore` traits from `aiden-config` (storage.md) | `main/handlers/providers.ts:277-447`, `main/services/onboarding-state.ts`, `profile.ts`, `settings-application-effects-core.ts`, `appearance-preview-core.ts` |
| `aiden-feature-settings` | Rune UI (Tier 2 feature) | Settings screen: shell (sidebar, search, nav, tabs, scroll), settings widgets (FieldSet, Field, FieldRowButton, SettingsDisclosure, RadioChoiceCard rows, ListSearchField), and each ported page module; object-safe `SettingsHost` | opencode `features/settings` (shell.rs, pages/*, host.rs, search/view.rs) |
| `aiden-feature-onboarding` | Rune UI (Tier 2 feature) | Onboarding overlay, step views, guided provider chooser, tour folds, feature gallery and art (later); object-safe `OnboardingHost` | opencode `features/connect` (chooser dialog), `features/tips` (paced one-time state) |

Dependencies flow down only: `apps/aiden-desktop` → `aiden-feature-{settings,onboarding}` → `aiden-ui` (design.md), `aiden-kernel` (shell.md), `aiden-settings-core`; `aiden-settings-service` → `aiden-settings-core`, `aiden-config`; the desktop app wires the service to the UI through the host traits. No feature crate depends on another feature crate (opencode-rune Tier 2 rule). The settings widgets live in `aiden-feature-settings::widgets` at first; any that other features need (Workspace settings dialog, Bot settings tab, Remote settings) move down to `aiden-ui::settings` (decide with design.md; Open question Q3).

### 3.2 Key types (`aiden-settings-core`)

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SettingsSection { Providers, AgentSlider, Limits, SubagentModels, Subagents, SubagentWatchdog,
    Skills, Mcp, Hooks, Websearch, ImageGeneration, Telegram, RemoteAccess, PeerHosts, OtherApps,
    Approvals, AppControls, ComputerUse, Bots, BotComputers, BotBubbles, Simulator, Memory,
    ScheduledTasks, GeminiLive, Voice, Tts, Links, Shortcut, Appearance, Storage, About }

pub struct Destination { pub id: SettingsSection, pub title: &'static str,
    pub tab_label: Option<&'static str>, pub keywords: &'static [&'static str] }
pub static DESTINATIONS: [Destination; 32];         // order = SETTINGS_DESTINATIONS
pub enum SettingsGroup { ModelsContext, Capabilities, AutonomyDevices, VoiceChannels, App }
pub struct PageEntry { pub id: SettingsPageId, pub title: &'static str, pub group: SettingsGroup,
    pub tabs: &'static [SettingsSection], pub anchors: &'static [SettingsSection] }
pub static PAGES: [PageEntry; 21];
pub struct SettingsCapabilities { pub computer_use: bool, pub devices: bool, pub bot_computers: bool,
    pub hooks: bool, pub mcp_server: bool, pub gemini_live: Option<bool>, pub bots: Option<bool>,
    /// Rust-only: sections this build has ported (v0.1 cut); see section 5.
    pub ported: SectionSet }

pub fn available_pages(caps: &SettingsCapabilities) -> Vec<ResolvedPage>;     // merged-title rule
pub fn resolve_section(req: Option<SettingsSection>, caps: &SettingsCapabilities) -> SettingsSection;
pub fn first_matching_section(page: &ResolvedPage, query: &str, describe: &dyn Fn(SettingsSection) -> String) -> Option<SettingsSection>;
pub fn matches_search(title: &str, keywords: &[&str], query: &str, description: &str) -> bool; // Unicode lowercase, split on whitespace
pub fn parse_section(value: &serde_json::Value) -> Option<SettingsSection>;
pub fn assistant_pages(caps: &SettingsCapabilities) -> Vec<String>;
pub fn description(section: SettingsSection, computer: ComputerNoun) -> &'static str | String;
```

`toLocaleLowerCase` parity: use `str::to_lowercase` (Unicode default case mapping); the TS split regex `/\s+/u` maps to `split_whitespace`. A test feeds Turkish dotted I and German sharp s through both to pin behavior (Risk R7).

`AppSettings`: one `#[derive(Serialize, Deserialize, Default)]` struct with every field `Option<T>`, `#[serde(rename_all = "camelCase", skip_serializing_if = "Option::is_none")]`, plus `#[serde(flatten)] extra: serde_json::Map<String, Value>` so fields this build does not model (later milestones, newer Electron versions) round-trip unchanged. This is a hard rule: the Rust build must never drop a key the Electron build wrote, so users can move between builds (mirrors opencode-rune `stored.rs`, which keeps unknown `settings.v3` fields).

`SettingsPatch`: `parse_settings_patch(value: &Value, platform: Platform) -> Result<ParsedPatch, SettingsError>` reproduces each `strict`/`lenient`/`present` line of `settings-patch.ts:34-120` in the same order with the same error strings; `ParsedPatch { settings: PartialAppSettings, approval_mode_changed: bool }`. Fields with dedicated calls (`agentSlider`, `subagentModels`, `subagentWatchdog`) return the exact TS errors.

Appearance: `AppearanceConfig`, `ThemeVariantConfig`, `ThemePresetId`, `THEME_PRESETS` (hex palettes copied verbatim), `create_default_appearance()`, `normalize_appearance(&Value)`, `parse_appearance(&Value) -> Result`, `CHAT_WIDTH_OPTIONS`. Token resolution (`resolveThemeTokens`, contrast math) lives in `aiden-ui::theme` per `design.md`; this crate only depends on it through a `fn tokens(&ThemeVariantConfig, Scheme) -> Tokens` re-export or a small `aiden-theme` crate if design.md splits it out (Q3).

Onboarding: `OnboardingState { version: 2, outcome: Outcome, last_satisfied_step: Step, selected_provider_id: Option<String> }`, `OnboardingSnapshot`, `parse_onboarding_state`, `onboarding_step_index`, `should_open`, plus the pure functions of `onboarding-state-core.ts` (`provider_ready`, `evidence_provider`, `legacy_evidence_provider`, `legacy_outcome`, `progress_state`, `assert_can_complete`, `reconcile_outcome`).

Profile: `normalize_profile_name`, `validate_profile_name` (NFKC via `unicode-normalization`, `\p{Cc}` via `char::is_control`, char count by `chars().count()`), `MAX_PROFILE_NAME_LENGTH = 80`.

### 3.3 State machines

All machines follow the opencode-rune Lane B pattern: `<Name>Phase` / `<Name>Event` / `<Name>Effect` and a pure `step(&mut State, Event) -> Vec<Effect>`; the UI dispatches events and the host performs effects. This keeps every behavior unit-testable without a window.

1. `SettingsNav` (`aiden-settings-core::nav`): `{ section, query, anchor: Option<AnchorRequest { section, request: u64 }>, scroll_offsets: HashMap<String, f32> }`. Events: `Open(section, from_settings)`, `SelectTab(section)`, `Search(text)`, `ClearSearch`, `Back`, `HistoryRestore(entry)`. Effects: `ReplaceHistory`/`PushHistory`, `ScrollTo(scroll_id, y)`, `GlideTo(row_key)`, `FocusKeep`. Implements `replace: true` inside Settings, per-section scroll ids `settings-<section>`, reset-to-top on tab change, anchor request matching only its own section.
2. `SaveMachine` (generic over a patch type): `Idle → Pending(previous, optimistic) → Idle | Failed`. Mirrors `useSettingsPatch` and `useSettingsSave` (`guard: State` drops a second save while one is pending; `guard: Ref` same but checked synchronously). Effects: `Persist(patch)`, `Rollback(previous)`, `Toast(error)`.
3. `AppearanceIntent`: monotonically increasing revision; `Begin → revision`, `IsCurrent(rev)`, debounce 220 ms (`DebounceTimer` driven by the kernel tick clock, not wall threads), `PreviewBroadcast`, `Save(rev)`, `SaveFailed(rev)` → banner + Retry, `RuntimeChange(config)` supersedes pending, `NativeChange` reconcile, `ModeRequest(mode)` (latest wins; refused restores). Port of `appearance-runtime.ts` intent helpers and the page's refs.
4. `OnboardingMachine` (`aiden-settings-core::onboarding_flow`): `Checking → LoadError(msg) | Open { step: Profile|Provider|Tour, route: Option<ConnectionRoute>, connected: Option<Connected>, skipped: bool, saving: bool, bots_step: bool } | Closed`. Events: `Loaded(snapshot, bots_visible)`, `LoadFailed`, `Reopen`, `NameChanged`, `Next`, `Back`, `SkipProvider`, `ChooseRoute(route, trigger)`, `ConnectionConfirmed{..}`, `ConnectionFailed`, `BotsReady(bot, access)`, `Finished`. Effects: `CallSetName`, `CallProgress(step, provider)`, `CallOutcome(outcome, provider)`, `PersistModelSelection`, `SeedAgentSlider`, `MarkUsageNotice`, `OpenBotChat`, `AcceptBotAccess`, `FocusHeading`, `FocusComposer`, `Toast`. The `attempt` counter and `loadGeneration` counter of the TS component become fields; stale replies carry the generation and are ignored.
5. `ProviderChooser`: `Methods → Method(oauth|api_key|local|other)` with focus effects (heading on open, method button on close), `advanced_open` latch.

### 3.4 Host traits

```rust
pub trait SettingsHost: aiden_kernel::AppEnv + aiden_kernel::AppFeedback + aiden_kernel::AppOverlays {
    fn settings(&self) -> &aiden_settings_core::AppSettings;           // last saved snapshot
    fn settings_ui(&self) -> &SettingsUiState;  fn settings_ui_mut(&mut self) -> &mut SettingsUiState;
    fn capabilities(&self) -> &SettingsCapabilities;
    fn platform_noun(&self) -> ComputerNoun;
    fn save_settings(&mut self, patch: SettingsPatchValue, failure: &'static str, tx: &mut rune::Tx);
    fn appearance(&self) -> &AppearanceUiState;  fn appearance_mut(&mut self) -> &mut AppearanceUiState;
    fn set_theme_source(&mut self, mode: AppearanceMode, rev: u64, tx: &mut rune::Tx);
    fn providers(&self) -> ProvidersView<'_>;   // from providers.md
    fn open_route(&mut self, route: AppRoute, replace: bool, tx: &mut rune::Tx); // shell.md
    fn live_guard(&self, section: SettingsSection) -> LiveGuard;              // later milestone; v0.1 returns None
}
pub trait OnboardingHost: aiden_kernel::AppEnv + aiden_kernel::AppFeedback + aiden_kernel::AppOverlays { /* snapshot calls, profile, providers, analytics notice, bots (later) */ }
```

All state transitions, search, key handling and polling take `&dyn SettingsHost` / `&mut dyn SettingsHost`; generic `H: SettingsHost + 'static` appears only at `rune::El` callback edges, exactly as opencode-rune `features/settings/src/lib.rs:1-10` does. The desktop adapter (`apps/aiden-desktop/src/dialogs/settings.rs`) implements the trait and registers a `Feature<App>` with the kernel: overlay id `screen.settings` (full page, key band `MODAL` like opencode's settings, which uses `.with_key_in` without a render layer), command `settings.open` with default chord `mod+,` (suppressed while open), `workspace.settings` `mod+shift+,`, and palette rows from `DESTINATIONS`.

IPC: there is no renderer/main split in the Rust app. `aiden-settings-service` is called in-process through an async job runner (opencode `features/settings/src/jobs.rs` `SettingsJob`/`SettingsReply` pattern): UI enqueues a job, the reply is applied on the next `Ingest` tick. The `settings:*` channel names survive as job names and as the method names of the `aiden serve` HTTP/WS surface used by the CLI and Remote (`remote.md`), so the service keeps the exact validation of the Electron handlers.

### 3.5 Rune mapping (verified against Rune source)

| Aiden React/CSS | Rune (`rune` / `rune-kit`) | Notes |
|---|---|---|
| `div` flex row/col, gap, padding | `rune::row()`, `col()`, `.gap()`, `.px()`, `.py()`, `.pt()`… (`crates/rune/src/el.rs:359-370`) | |
| Grid columns of Field / tiles | `El::grid(cols, cell_w, cell_h, rows)` (`el/grid.rs:161`) for fixed tiles; Field rows use `row()` with two `grow(1.0)` children, or `grow` + `shrink` for the switch variant | equal-column grid via `equal_columns` |
| Container query at 540 | `.on_layout_any(|[x,y,w,h], tx| …)` (`el/layout_watch.rs:127`) stores content width in `SettingsUiState.content_w`; views branch on it. opencode does the same with the screen width passed into `shell::view` | one-frame lag on resize is acceptable only if `--settle` snapshots match (Risk R4) |
| `role`, `aria-*` | `.role("radiogroup")`, `.checked()`, `.label()`, `.labelled_by(key)`, `.described_by(key)`, `.expanded()`, `.level()`, `.busy()`, `.live_region()`, `.has_popup()` (`el.rs` and `el/a11y.rs`) | AccessKit-backed |
| Focusable, tab order, roving tabindex | `.focusable(true)`, `.tab_index(i32)` (`el.rs:191, 223`), `.focus_group()`; Tx `focus(key, ring)` (`el/tx.rs:727`), `focus_when_shown`, `return_focus` | radio groups: `tab_index(0)` on the checked item, `-1` on others |
| Focus ring 2 px, offset | `.focus_ring(width, offset, color)` (`el.rs:491`), `.no_focus_ring()`; ring only on keyboard modality via `keyboard_focus_only` | |
| hover/pressed fills | `.hover_fill(c)`, `.press_fill(c)` (`el.rs:449, 460`), `hover_motion`/`color_motion` for the 200 ms tween | |
| Squircle buttons | `.radius(16.0).continuous_corners()` (`el.rs:34`) | |
| Shadows (`elevation-control`) | `.box_shadow(rune::Shadow)` (`el.rs:148`); multi-layer shadows need two layers, see design.md | |
| Animation curves | `rune::Anim::new(rune::Curve::tween(0.2, rune::Easing::cubic(0.16, 1.0, 0.3, 1.0)))` (used the same way in opencode `features/settings/src/shell.rs:22` and `mode_card.rs`) | |
| Scroll area + restoration | `opencode_ui::scroller` pattern over `.scroll(ScrollSpec)`; Tx `scroll_to_y(key, y)`, `scroll_to_with(key, x, y, spring)` (`el/tx/scroll.rs:113, 137`) | anchor glide uses a spring; `Cx::is_reduced_motion()` → `scroll_to_instant` |
| Inert while loading | `.inert()` (`el.rs:988`), `.opacity(0.72)` | |
| Modal overlay | `.modal_trap()` (`el.rs:603`) plus kernel `OverlayStack` | onboarding swallows Escape |
| Dark/light/system | `Tx::set_color_scheme(rune::ColorScheme)` (`el/tx.rs:570`), `Cx::system_dark()` (`runtime/cx.rs:240`) | replaces Electron `nativeTheme.setThemeSource` |
| Switch, radio, select, tabs, dialog | Aiden-styled wrappers in `aiden-ui` built from `El` primitives. `rune_kit::{Switch, RadioGroup, SegmentedControl, Select, Dialog, Collapsible}` exist but draw `rune_kit::Kit` (OpenCode) geometry (`rune-kit/src/controls/switch.rs:86-141`); use them only where design.md confirms they can be driven to Aiden's exact metrics, else build on `El` | |
| Offscreen PNG for goldens | `--snap`, `--scene`, `--size`, `--settle`, `--tree`, `--script`, `--theme` flags (`crates/rune/src/tooling/flags.rs`) | `--tree` gives the element tree as JSON for structural assertions |

### 3.6 What to reuse from opencode-rune

- `features/settings/src/lib.rs` host discipline (object-safe `SettingsHost`, thin generic view edges) and `SettingsScreen` open/closed enum.
- `features/settings/src/shell.rs` two-pane structure (rail sticky at top, whole screen scrolls, narrow fallback below a width), but with Aiden's metrics and the SplitView from `shell.md` rather than opencode's fixed 256/240 rail.
- `features/settings/src/search/` index and reveal mechanics (incremental filter, reveal-and-light row). Aiden's search is simpler (page-level, term-AND match), so port the matcher from `settings-section.ts` and reuse only the view plumbing.
- `features/settings/src/jobs.rs` job/reply runner for async persistence.
- `features/settings/src/stored.rs` principle: read and write the other build's on-disk shape and keep unknown keys.
- `features/settings/src/mode_card.rs` as the model for Aiden's mode/width preview cards (sketch geometry as data).
- `features/connect` dialog state machine as a model for the provider chooser and key dialog.
- `features/tips` paced one-time state as a model for one-time notices (usage-data notice, What changed).
- `crates/opencode-kernel` `Feature`, `StateSlots`, `OverlayStack`, `CommandRegistry` (via `aiden-kernel`, shell.md).
- Do not adopt opencode's "no automated tests" policy; every machine and page here ships with ported tests (section 4).

### 3.7 Persistence compatibility

- The Rust build reads and writes the same `settings.json` (`{ "settings": { … } }`) under the same userData directory and the same `~/.aiden/config.json` as the Electron build, through `aiden-config` (storage.md), with atomic replace and rescue copies.
- Unknown keys are preserved (3.2). Values the Rust build cannot parse are left as stored and treated as unset for reading, matching `normalize*` behavior in TS (for example invalid `appearance` normalizes to defaults on read but is not rewritten until the user changes Appearance).
- The local appearance cache (`aiden-agent.appearance-v1` in renderer localStorage) has no Rust equivalent; the Rust app reads `appearance` from `settings.json` synchronously at launch before the first frame to avoid a theme flash (Risk R5).
- Sidebar view and Dock badge preferences live in renderer localStorage (`SidebarPreferences`) in Electron; the Rust build stores them in its own UI-state store (storage.md decides; Q4). They do not cross builds.

### 3.8 Privacy and network rules in this area

- Onboarding and Settings make no network calls except explicit user actions: key validation, catalog refresh (`Update model catalogs`), update checks. Listing providers never contacts a provider. Local model discovery for LM Studio/Ollama runs only after the user picks that route.
- Usage data: the switch reflects `DO_NOT_TRACK`/`AIDEN_ANALYTICS`; analytics go only through the registry events (`onboarding_finished`, approval-mode change) in the Rust analytics module (owned by another spec); no names, paths or provider keys in events (`provider_id` is a registry-validated id only).
- API keys typed in onboarding go straight to the secrets service (storage.md); the UI never logs or snapshots them (golden scenes use the password field empty).

---

## 4. Test mapping

### 4.1 Port kinds

- **U** unit test in a headless crate (`cargo test -p aiden-settings-core` / `-p aiden-settings-service`): pure functions and state machines.
- **I** integration test against the real `SettingsService` over a temp userData + temp `AIDEN_CONFIG_DIR` (no window): persistence, validation errors, effects.
- **V** view test: build the Rune `El` tree for a page from a fixture host, assert roles, labels, checked/disabled state and copy through the element tree (`--tree` JSON or an in-process tree walker), and drive events through the machine (`--script` for key sequences). This replaces Testing Library.
- **G** golden render: offscreen `--snap` PNG at fixed sizes and both schemes, compared against a reference PNG captured from the Electron app in headless Playwright Chromium (never on the host display) with a perceptual diff threshold agreed in design.md.
- **E** end-to-end: the Rust desktop binary in headless/scripted mode (`--script`, `--snap`) with a fake provider (the same fixture LM Studio server the TS e2e uses), mirroring the Playwright spec test by test.

### 4.2 Files (100 TS test files in this area)

Settings pages (`renderer/components/settings/`, 58 files; test counts in parentheses):

| TS file | Port | Rust target | Milestone |
|---|---|---|---|
| `settings-page.test.tsx` (4) | V | `aiden-feature-settings/tests/settings_page.rs` | v0.1 |
| `settings-design.test.tsx` (4) | V+G | `tests/settings_design.rs` (every ported destination uses FieldSet/Field; no brain icons; headings inside the shared heading) | v0.1 |
| `appearance-settings.test.tsx` (3) | U+V | `aiden-settings-core/tests/appearance_intent.rs`, `aiden-feature-settings/tests/appearance.rs` | v0.1 |
| `approval-mode-settings.test.tsx` (15) | V | `tests/approval_mode.rs` (v0.1 ports the 5 mode tests; Advanced, workspace and anchor tests in M2) | v0.1 partial |
| `providers-settings.test.tsx` (5) | V+I | `tests/providers_page.rs` | v0.1 (2 of 5; local server and title tests M2) |
| `about-settings.test.tsx` (3) | V | `tests/about.rs` | v0.1 |
| `shortcut-settings.test.tsx` (5) | V | `tests/shortcuts.rs` | v0.1 read-only (2), editing M2 |
| `provider-editor.test.tsx` (1), `provider-model-visibility.test.tsx` (3), `providers-catalog-update.test.tsx` (4), `custom-model-options.test.tsx` (3) | V+I | providers-owned crates (providers.md) render inside Settings | M2 |
| `sidebar-view-picker.test.tsx` (8), `links-settings.test.tsx` (8), `quick-chat-settings.test.tsx` (2) | V | `tests/appearance_*.rs` | M2 |
| `agent-slider-settings.test.tsx` (17) | V+I | `rust/features/models/tests/parity/agent_slider_settings.rs` (the page lives in `aiden-feature-models::slider_settings`; e2e `agent_slider_settings.rs`) | v0.2 |
| `limits-settings.test.tsx` (21), `compaction-budget-settings.test.tsx` (8) | V+I | `tests/limits.rs` | M2 |
| `approval-rules-settings.test.tsx` (13), `app-control-settings.test.tsx` (3) | V+I | `tests/approval_rules.rs`, `tests/app_controls.rs` | M2 |
| `memory-settings.test.tsx` (4), `skills-settings.test.tsx` (8) | V+I | `tests/memory.rs`, `tests/skills.rs` | M2 |
| `storage-settings.test.ts` (20) | U+V | `tests/storage_page.rs` | M2 |
| `diagnostics-settings.test.tsx` (5), `harness-runtime-section.test.tsx` (11) | V | `tests/about_diagnostics.rs` | M2 |
| `subagent-models-settings.test.tsx` (4), `subagent-agents-settings.test.tsx` (2), `subagent-agent-detail-sheet.test.tsx` (2), `subagent-watchdog-settings.test.tsx` (2) | V+I | `tests/subagents.rs` | M3 |
| `mcp-settings.test.tsx` (60), `mcp-preset-icons.test.ts` (3) | V+I | `tests/connectors.rs` | M3 |
| `hooks-settings.test.tsx` (23) | V+I | `tests/hooks.rs` | M3 |
| `web-search-settings.test.tsx` (20), `web-search-key-pool.test.tsx` (4), `web-page-settings.test.tsx` (9) | V+I | `tests/web_search.rs` | M3 |
| `image-generation-settings.test.tsx` (20) | V+I | `tests/image_generation.rs` | M3 |
| `scheduled-tasks-settings.test.tsx` (3), `chat-check-backs-settings.test.tsx` (2) | V+I | `tests/scheduled.rs` | M3 |
| `computer-use-settings.test.tsx` (5), `bot-computers-settings.test.tsx` (12), `bot-bubbles-settings.test.tsx` (3) | V+I | `tests/computers.rs`, `tests/bots_page.rs` | M4 |
| `simulator-settings.test.tsx` (10), `simulator-ssh-hosts.test.tsx` (7) | V+I | `tests/simulator.rs` | M4 |
| `voice-settings.test.tsx` (17), `local-voice-settings.test.tsx` (11), `dictation-dictionary-settings.test.tsx` (5), `dictation-vocabulary-settings.test.tsx` (4), `dictation-history-settings.test.tsx` (7), `dictation-shortcut-settings.test.tsx` (13), `model-manager-view.test.tsx` (5) | V+I | `tests/voice*.rs` | M4 |
| `tts-settings.test.tsx` (8) | V+I | `tests/tts.rs` | M4 |
| `gemini-live-settings.test.tsx` (7), `gemini-voice-setup.test.tsx` (2), `live-chat-access-settings.test.tsx` (2), `live-voice-approval-settings.test.tsx` (2) | V+I | `tests/live.rs` | M4 |
| `remote-access-settings.test.tsx` (23), `connections-settings.test.tsx` (12), `aiden-mcp-settings.test.tsx` (11), `telegram-settings.test.tsx` (14) | V+I | `tests/connections.rs`, `tests/telegram.rs` (contract shared with remote.md) | M4 |

Other renderer files (18):

| TS file | Port | Rust target | Milestone |
|---|---|---|---|
| `renderer/lib/settings-section.test.ts` (36) | U | `aiden-settings-core/tests/settings_section.rs` 1:1 | v0.1 |
| `renderer/shared/onboarding.test.ts` (4) | U | `tests/onboarding_state.rs` | v0.1 |
| `renderer/lib/onboarding-state.test.ts` (3) | U | `tests/onboarding_legacy_marker.rs` (legacy renderer marker becomes a no-op migration read; keep tests as "marker absent" cases) | v0.1 |
| `renderer/components/onboarding-flow.test.tsx` (15) | U+V | `aiden-feature-onboarding/tests/flow.rs` (machine + view); gallery/tour tests M2 | v0.1 (6 of 15) |
| `renderer/shared/appearance.test.ts` (29) | U | `aiden-settings-core/tests/appearance.rs` (model) + `aiden-ui/tests/theme_tokens.rs` (token half, design.md) | v0.1 |
| `renderer/lib/appearance-intent.test.ts` (6) | U | `tests/appearance_intent.rs` | v0.1 |
| `renderer/shared/keybindings.test.ts` (37) | U | `aiden-kernel` keymap tests (shell.md owns; listed here for the `settings.open` rows) | v0.1 (shell) |
| `renderer/components/usage-data.test.tsx` (12) | V | `aiden-feature-onboarding/tests/usage_row.rs` + About | v0.1 (row, 4), sheet M2 |
| `renderer/components/ui-info-hint.test.tsx` (8) | V | `aiden-ui/tests/info_hint.rs` (design.md) | v0.1 |
| `renderer/lib/shortcut-settings-contract.test.ts` (2) | U | `tests/shortcut_contract.rs` | M2 |
| `renderer/components/onboarding-bots-step.test.tsx` (14) | V+I | `tests/bots_step.rs` | M3 |
| `renderer/components/onboarding-feature-gallery.test.tsx` (12) | V+G | `tests/gallery.rs` | M2 |
| `renderer/components/workspace-settings-dialog.test.tsx` (2), `renderer/lib/workspace-settings-view.test.ts` (5) | U+V | `tests/workspace_settings.rs` | M2 |
| `renderer/components/browser-settings.test.tsx` (2) | V | browser spec | M4 |
| `renderer/lib/remote-settings-polling.test.ts` (2) | U | remote.md | M4 |
| `renderer/lib/profile-share-data.test.ts` (3), `renderer/lib/usage-profile-data.test.ts` (4) | U | `tests/profile_view.rs` | M2 |
| `renderer/shared/aiden-live-settings.test.ts`, `hooks-settings.test.ts`, `web-fetch-settings.test.ts` (parsers) | U | `aiden-settings-core/tests/patch_*.rs` | with their pages |

Main process (11):

| TS file | Port | Rust target | Milestone |
|---|---|---|---|
| `main/handlers/settings-patch.test.ts` (12) | U | `aiden-settings-core/tests/settings_patch.rs` 1:1 | v0.1 |
| `main/services/onboarding-state-core.test.ts` (7) | U | `tests/onboarding_core.rs` | v0.1 |
| `main/services/profile.test.ts` (2) | U+I | `aiden-settings-service/tests/profile.rs` | v0.1 |
| `main/services/settings-application-effects-core.test.ts` (5) | U | `tests/effects.rs` | v0.1 |
| `main/services/appearance-preview-core.test.ts` (3) | U | `tests/appearance_preview.rs` | v0.1 |
| `main/services/onboarding-provider-validation.test.ts` (3) | I | providers.md crate, called from onboarding | v0.1 |
| `main/services/onboarding-reset-core.test.ts` (3), `onboarding-reset-lifecycle.test.ts` (1) | U+I | `tests/onboarding_reset.rs` | M2 |
| `main/services/profile-share-core.test.ts` (2), `profile-share-files.test.ts` (3), `profile-share.test.ts` (8) | U+I | `tests/profile_share.rs` | M2 |

`main/services/config-store-core.test.ts` (3844 lines) belongs to storage.md; this spec depends on its `getSettings`/`setSettings` cases passing there.

Playwright e2e (10):

| TS spec | Port | Milestone |
|---|---|---|
| `tests/e2e/settings-unification.spec.ts` (16) | E+G; v0.1 ports: merged tabs + Back to app, opens at top, search opens matching tab, theme tiles persist, chat width persists, text-field fill focus, narrow/wide fit (for ported pages) | v0.1 (7 of 16) |
| `tests/e2e/onboarding-lmstudio.spec.ts` (4) | E; v0.1 ports the canonical LM Studio provider + relaunch and the API-key path | v0.1 (3 of 4) |
| `tests/e2e/providers-settings.spec.ts` (5) | E | v0.1 (2 of 5) |
| `tests/e2e/usage-data.spec.ts` (2) | E | v0.1 |
| `tests/e2e/workspace-settings.spec.ts` (1), `agent-slider-settings.spec.ts`, `settings-model-picker.spec.ts`, `settings-connectors.spec.ts`, `aiden-mcp-settings.spec.ts`, `settings-simulator-ssh-hosts.spec.ts` | E | M2–M4 with their pages |

Count: 58 (settings pages) + 18 (other renderer) + 11 (main) + 10 (e2e) = **97** files listed in the tables plus the 3 shared parser tests = **100**.

### 4.3 Rust-only tests that guard parity

- `copy_parity`: a build-time test reads the TS sources named in 2.6 and asserts every Rust copy constant exists verbatim in its source file (string search, not a source grep of behavior; it guards against retyping drift). Fails when TS copy changes without a Rust update.
- `section_map_parity`: deserializes a JSON dump of `SETTINGS_DESTINATIONS`/`SETTINGS_PAGES` produced from the TS module by a tiny script in `rust/tools/` and compares it with the Rust tables.
- `settings_roundtrip`: loads real `settings.json` fixtures written by the Electron build (including unknown keys and invalid values), saves through the Rust service, and asserts byte-equivalent JSON for untouched keys.
- Goldens (G): Settings shell at 1280×800 and 720×800 (sidebar overlay), Providers empty and connected, Appearance light/dark/system with each preset selected, Approvals mode, About, onboarding each step at 1100×760 and 700×700, both schemes.

---

## 5. v0.1 cut

Goal for the whole app: launch → sidebar of existing chats → open chat → send prompt to a real provider → streamed reply with tool calls and approvals → settings basics. This area contributes:

1. **Settings shell**, identical: Back to app, All settings, search (term-AND over title, keywords and description; empty state), groups, nav rows with icons, tab strip, per-section scroll reset, anchors (`links`, `bots` resolve to their page), ⌘, to open, Escape-in-search, history replace.
   - Unported sections are filtered through the same capability path (`SettingsCapabilities.ported`) as a host that lacks a feature, so the sidebar shows only ported pages, deep links and search fall back exactly as TS does for hidden sections, and no page renders half-built. (Q1 asks the owner to confirm this versus showing every page.)
2. **Providers page** (with providers.md): heading + hint, Your connections list (built-in and custom rows: icon, label, status badge, chat model line, Manage, Remove with confirm), empty state card, Connect AI / Connect another AI with the guided chooser (API key for Anthropic and OpenAI, LM Studio and Ollama local), Advanced fold with Add custom endpoint and Update model catalogs (manual models.dev refresh, master plan D27). Codex sign-in, Google scope, model visibility, chat title provider: M2.
3. **Appearance page**: heading, save error banner, Theme mode cards, theme tiles (all 10 presets), Current theme line, Chat width cards, Sidebar view picker, and the Chat group (Work details, When to collapse work details, Show tool activity, Send behavior while busy, Show context usage in composer), so v0.1's Queue/Steer and context meter are reachable. Inline visuals (v0.3) and the Linux Window group (D23) are hidden; links anchor content: M2. There are no contrast, font, smoothing, translucency or Reduce Motion controls on this page in Electron, and none are added.
4. **Approvals → When Aiden asks**: the mode radio cards with Auto gating and rollback, What changed callout. Rules page, Advanced (approval model, Bot messaging, child chats, routines), Controls in chat: M2. (The in-chat approval cards themselves are transcript.md.)
5. **Keyboard shortcuts**: read-only list of groups and bindings from the keymap; editing, recording, conflict resolution: M2.
6. **About**: Application card (name, version, build kind, repository link), Show onboarding, the usage-data switch, and the "Software update" row with "Open releases" (zero update traffic). Reset, Diagnostics and the usage-data sheet: M2.
7. **Onboarding**: the overlay with Profile, Provider (existing connections, guided chooser for API key and local, Set up later) and Finish setup (skipped note, usage data row, "Other features and privacy" fold). Bots step and the feature gallery and art: M2/M3. Codex and Google repair routes: M2.
8. **Backend**: `settings:get`/`settings:set` equivalents with the full patch validator (all keys, so unknown-to-UI settings written by other surfaces still validate), unknown-key preservation, appearance state/preview, native theme switching via Rune color scheme, onboarding state service with legacy migration, profile get/set with OS display-name seed, `onboarding_finished` analytics through the registry, the settings effects that v0.1 features need (`publishAppearance`, `publishControls`).

Later milestones (explicit):

- **M2 (daily-driver settings)**: Providers advanced (Codex, Google scope, model visibility, chat titles), Agent Slider, Context & Limits, Approvals rules/Advanced/Controls in chat, Appearance remainder (Inline visuals, Window, Links, Quick Chat), Shortcuts editing, About updates/reset/diagnostics/usage-data sheet, Memory, Skills, Storage, Workspace settings dialog, Profile view and share, onboarding feature gallery and art, onboarding reset.
- **M3 (capabilities)**: Subagents (3 tabs), Connectors (MCP, presets, OAuth, Mac app connectors), Hooks, Web Search and web pages, Image Generation, Scheduled tasks, onboarding Bots step.
- **M4 (devices and voice)**: Computers & VMs, Bots bubbles, Simulator, Voice & Speech (voice, dictation, local models, TTS, Aiden Live and Live guard), Connections (Remote access, peer hosts, Apps using Aiden, Telegram), browser settings.

---

## 6. Risks and open questions

### Risks

- **R1 Rune rev drift.** The only local Rune checkout is `0d2cad27f8…`, not the pinned `15041b21d7f9…` (the pinned commit is not in `~/.cargo/git/db`). API names in 3.5 were verified on `0d2cad2`; re-verify after the first `cargo fetch` of the pinned rev and fix this table if names moved.
- **R2 Container queries and CSS `clamp`/`color-mix`.** Rune has no CSS engine. Field stacking at 540 px, the heading `clamp(20, 1.85×, 32)`, `color-mix(surface-popover 72%, transparent)` and the red/warning banner mixes must be computed in Rust (`aiden-ui::theme` helpers). A one-frame layout lag from `on_layout_any` could show the wrong column count during live resize; goldens use `--settle`.
- **R3 rune-kit geometry is OpenCode's.** `rune_kit::Switch` draws 24×16 or its own raised track (`switch.rs:131-141`), not Aiden's 40×24 pill; Select, Dialog and RadioGroup likewise. Expect to build Aiden-specific controls on raw `El`, which is more code than reusing rune-kit.
- **R4 Squircle and multi-layer shadow fidelity.** CSS `corner-shape: squircle` and two-layer `box-shadow` need to match Rune's `continuous_corners` and shadow model closely enough for the golden threshold; agree the threshold in design.md.
- **R5 Theme flash at launch.** Electron applies a cached appearance from localStorage before React loads; the Rust app must read `settings.json` synchronously before the first frame (storage.md must offer a blocking read for this one value).
- **R6 Copy drift.** Copy mixes straight and curly apostrophes across strings (`Couldn't` vs `Couldn’t`); a retyped port will change them. The `copy_parity` test is required, not optional.
- **R7 Unicode case and normalization differences.** JS `toLocaleLowerCase()` (locale-sensitive), `normalize("NFKC")` and `\p{Cc}` versus Rust `to_lowercase`, `unicode-normalization` and `char::is_control` can differ for edge cases; pin with tests.
- **R8 Shared files between builds.** Both builds writing `settings.json` concurrently would race; the Rust and Electron apps must not run at once on one profile (single-instance lock scope, storage.md). Unknown-key preservation must also cover nested objects (`appearance`, `webSearch`, `tts`).
- **R9 Live guard and accessibility parity.** Aiden Live reads the DOM accessibility tree to act on Settings; in Rust it would read AccessKit. Out of v0.1, but the `LiveGuard` concept must survive in the host trait so M4 does not need a redesign.
- **R10 Size.** Settings is about 40,000 lines of TSX across 138 files plus 3,400 for onboarding; most pages are M2–M4. v0.1 deliberately ports about 10% of the page code.

### Open questions

- **Q1** v0.1 sidebar: hide unported pages through the capability filter (recommended, keeps behavior consistent) or show every page with a placeholder (visibly different UX)?
- **Q2** Should the Rust build share the Electron userData directory and `settings.json` (one profile, switch freely, recommended) or use its own runtime profile until parity?
- **Q3** Where do settings widgets (FieldSet, Field, SettingsDisclosure, RadioChoiceCard, ListSearchField) and theme token math live: `aiden-ui` (design.md) or this feature crate? Recommendation: `aiden-ui::settings` because Workspace settings, a Bot's Settings tab and Remote use them too.
- **Q4** Where do renderer-local preferences (`SidebarPreferences`, onboarding legacy marker, appearance cache) live in Rust, and do they migrate from Electron's localStorage (LevelDB on disk) or start fresh?
- **Q5** Golden baseline source: capture reference PNGs from the Electron app in headless Playwright at the commit the port tracks, and re-capture on every TS UI change, or freeze at a tag?
- **Q6** Fonts: Electron uses `-apple-system`/SF Pro via Chromium; Rune uses parley with its own font loading. Exact text metrics (and so truncation and wrapping in nav rows and descriptions) depend on design.md's font decision.
