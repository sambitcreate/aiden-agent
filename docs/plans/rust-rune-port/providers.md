# Rust/Rune port spec: Providers, models and credentials

> Revised 2026-12-05 by the plan review. Where this spec and the master plan disagree, the master plan wins; see its section 13 (Review dispositions).

Status: planning spec (planner-providers, 2026-12-05). Drives the `aiden-pi-ai`, `aiden-secrets`, `aiden-providers`, `aiden-limits` and `aiden-feature-models` / `aiden-feature-providers` crates of the port in `rust/`. Master plan: [`../rust-rune-port-plan.md`](../rust-rune-port-plan.md).

Everything below is grounded in the TypeScript sources on branch `claude/aiden-rust-rune-port-9800d4` (desktop `v0.72.0`, Pi `1.6.0`). Line citations are `path:line` against that tree.

## 0. The one fact that shapes this area

Aiden does not implement providers itself. **Pi (`@earendil-works/pi-ai` 1.6.0) owns every built-in provider**: the model catalog, the auth semantics (API key, OAuth, ambient env), the wire protocols, and the streaming event model. Aiden wraps it:

- `main/services/provider-registry.ts:500-516` builds one process-wide `Models` from `builtinProviders()` (44 providers), wraps each in `withAidenPiCompatibility` and `withPiRemoteCatalog` (pi.dev overlay), adds Concentrate (`concentrate-provider.ts:157`) and Antigravity (desktop-only ACP harness).
- Aiden-owned **custom connections** (`custom:` ids, `custom-provider-id.ts:2`) are built per request into a one-provider Pi `Models` that uses Pi's `openai-completions` or `anthropic-messages` API implementation (`model-runtime-core.ts:254-296`).
- ChatGPT / Codex (`openai-codex`) has its own service (`codex-provider.ts:233`, 798 lines) with an isolated transport.

So the Rust port of this area is, at its core, **a Rust port of the subset of pi-ai Aiden uses** (types, event stream, 5 wire protocols, auth/OAuth, catalog) plus Aiden's wrappers (registry, credential stores, discovery, usage-limit wait, spending meter) plus the Rune UI. opencode-rune has no equivalent of the protocol layer (its OpenCode server does provider I/O), so that part is new; its patterns (explicit state machines, ureq on worker threads, `net-trust`, Connect dialog machine) are reused.

**Pi 1.10.0 (2026-12-30).** The port follows the pin of the tag `v0.75.0` (`c99113fb02`, #1246); `1.6.0` below is the pin this page was first written against. Between 1.8.0 and 1.10.0 the wire forms this port uses did not change. What did, for `rust/`:

- `aiden_pi_ai::PI_AI_VERSION`, the bundled model lists, their date in `pi_remote_catalog.rs` and the provider goldens (only their version and the `pi/1.10.0` user agent differ). Default models: `radius` is `deepseek-v4.1-flash`, and `google-ai-ultra` has `gemini-4-hydrogen`.
- `google-ai-ultra` has a model list but is not in Pi's `builtinProviders()`, so neither app offers it. Three of its refusals are not tried again (`aiden-compaction/src/classify.rs`).
- Codemode finds a tool by another spelling and through its namespace (`tools.docs.search` for `docs__search`), and says when a script's own variable hides a global. `codemode_prelude.js` is Pi's own file; a Bot's scripts go through the same lookup.
- Not ported: the shorter codemode description and the `api()` lookup that Pi Durable 1.10 gives a Bot. Aiden's own codemode tool has neither in `main`.

**Pi 1.8.0 (2026-12-23).** What that step (`22a9da363a`, #1085) changed for `rust/`:

- `aiden_pi_ai::PI_AI_VERSION`, the bundled catalog, the five new defaults and the provider goldens moved together. When the port moves to a newer Pi than this repository has installed, the generators take them from another checkout: `node --import tsx rust/tools/ts-fixtures/providers/pi-catalog.mjs --pi-ai-root <checkout> --ts-commit <sha>`, and the same flags for `provider-protocol/{pi-golden,google-golden}.mjs`. They refuse a checkout whose pi-ai is not `PI_AI_VERSION`.
- Google `xhigh` and `opencode-go`'s `openai-responses` are native, so `pi_provider_compatibility.rs` is a pass-through, as on `main`. Google's transport now feeds usage-limit waits.
- OpenRouter image models split into `openrouter-chat-images` (`/chat/completions`, `image_config.aspect_ratio`) and `openrouter-images` (`/images`, top-level `aspect_ratio`), chosen by the bundled catalog.
- `Usage.imageOutput`, `ModelCost.imageOutput` and `cost.totalFromProvider` (OpenRouter's billed total) are read, priced and stored.

**Account sign-ins (2026-12-24).** `aiden_providers::oauth::ProviderOAuth` is Pi's login and refresh for `anthropic`, `github-copilot`, `kimi-coding`, `meta`, `openai` (ChatGPT), `openrouter`, `radius` and `xai`; `openai-codex` keeps `CodexOAuth`.

- `aiden_providers::sign_ins::SignIns` runs one sign-in at a time per window over the auth-flow coordinator. The desktop's Settings and onboarding and `aiden auth login` use the same one. A sign-in starts only when the person asks for it, and ends when the page or window closes.
- A stored account, one saved by Electron too, is refreshed when it has less than five minutes left, once for all callers. Errors carry the status and one of the known OAuth or device-flow codes, never the token endpoint's text.
- A refresh ends after 15 seconds in all. Stop, or quitting, ends only the wait for it: the answer is still stored, because the provider may have retired the old refresh token. Quitting waits for a credential that is on its way to the file, and for nothing else of a sign-in. No refresh runs on an async worker (`aiden_pi_ai::event::EventStream::lazy`; `daemon_turns::account_auth` in the server).
- A credential file that can't be read is an error everywhere (chat, voice, the goal reviewer, `aiden serve`). It never falls back to a key from the environment.
- Before a turn, a built-in provider's model has to be one the account may use, else main's "is not currently available through Pi's … provider" is shown and nothing is sent.
- Copilot's `availableClassifierModelIds` never makes a stored account another one, and a refresh leaves it as it was, because Electron signs a Bot's approval with it. An approval signed without that list stays and is signed the present way (`adopt_provider_signature`).
- Only the ChatGPT sign-in sends the per-install device id: `<userData>/provider-login-device-id` on the desktop, `deviceId` in `<agentDir>/settings.json` for the server.
- First-run setup says what that sign-in shares before one starts, and goes on with the OpenAI connection when an older ChatGPT / Codex sign-in is there too (`chatgpt_ready_provider`).
- API keys from before Pi's credential store (`provider-keys.json`: `openai`, `anthropic`, `google`, `deepseek`, `moonshot`) move into it on a thread of their own at launch, once the provider aliases are safe (`providers/legacy_keys.rs`). A key in Pi's store wins and is not decrypted for it, a signed-out provider's key stays out, and the old record goes only after Pi's store took the key. A run that could not finish is repeated at a later provider list.
- Radius speaks Pi's own `pi-messages` protocol (`aiden_pi_ai::api::pi_messages`). Its account's model list comes from `https://radius.pi.dev/v1/config`, only when the person refreshes the catalogs or signs in.

**Provider requests (2026-12-28).**

- Claude through GitHub Copilot is sent as Pi sends it: `authorization: Bearer`, the Copilot headers, no `x-api-key` (goldens `anthropic-copilot*`).
- Only models that this app can send to are offered, on the desktop, by `aiden serve`, to phones and by the CLI. `aiden_pi_ai::transport::can_reach` decides it from the model's protocol and address, never from a list of names: `prepare` needs a protocol for its `api`, and the address may be neither empty nor hold a `{PLACEHOLDER}` that no setting of the provider fills in. Every provider of Pi is listed in Settings, as on `main`, also TypeSafe, which has no chat models. What stays hidden are Cloudflare Workers AI's classifier models and, on the server, models whose protocol in `models.json` nobody knows. `every_offered_model_of_the_bundled_lists_has_a_transport` checks every bundled list. A scheduled task on the app default follows the saved `lastProviderId`, never the provider that the window fell back to.
- Saved keys and choices stay, and a chat that names such a model says why it doesn't run. The full `builtin_provider_ids()` still decides which saved providers a built-in one shadows.
- In the server's `models.json` a provider with an `api` or `baseUrl` of its own counts with those: Azure's DeepSeek model is offered once `azure` has a `baseUrl`. A provider that a person added stays offered without an address, so that its error can be seen.
- Mistral, Amazon Bedrock, Azure, Google Vertex AI and Cloudflare (2026-12-30) are ported from Pi 1.10.0: `api::mistral_conversations`, `api::bedrock_converse_stream` with `aws/` (event stream, SigV4, the credential chain with profiles, roles, single sign-on, `aws login`, web identity, programs, containers and EC2), `api::azure_openai_responses`, `api::google_vertex` with `google_credentials`, and Cloudflare's addresses and headers in `provider_requests`. The 79 cases of `cloud-golden.json` come from Pi's own code (`rust/tools/ts-fixtures/provider-protocol/cloud-golden.mjs`).
- What a request reads beside its key is a `ProviderEnv`: the `env` of the stored credential first, then the environment, and only the names of `provider_env_names()`. The desktop sets it for every request of a built-in provider (`ProviderBook::request_env`), the server in `account_auth::signed`. Nothing reads `~/.aws` or Google's files before a request needs them. AWS secrets of the environment are masked like keys.
- Bedrock, Vertex and Cloudflare ask several questions, so their key is set up through the sign-in's prompts (`aiden_providers::api_key_login`), in Settings, in setup and with `aiden auth login <provider> api_key`. A stored set-up counts as configured without being tried; what is missing is named by the request. Azure has no form for its address, as in Electron: it comes from `AZURE_OPENAI_BASE_URL` or `AZURE_OPENAI_RESOURCE_NAME`.
- Not ported: `external_account` and `external_account_authorized_user` files, Google's metadata server and `GOOGLE_CLOUD_QUOTA_PROJECT` for Vertex; `AWS_ENDPOINT_URL` and `endpoint_url` for Bedrock itself; the AWS SDK's own retries; profiles that need an MFA code.
- `aiden catalog refresh` and a sign-in on the server fetch pi.dev's lists into `<agentDir>/models-store.json` in Pi's own format (`daemon_turns::model_lists`). Image and decision models that the npm CLI saved there are kept. Serve only reads the file.
- `headers`, `authHeader` and `compat` of `models.json` count on the server (`daemon_turns::{configured_models, request_headers}`). Headers never enter a `Model`, so no list, session or reply can hold one. Their secrets are masked when the file is read, and again as they are sent.
- Every request of the server is signed by `daemon_turns::account_auth::signed`, a chat's own turn too: an account's headers and address, a renewed token and configured headers count for each request.

Note: this worktree's `node_modules/@earendil-works/pi-ai/package.json` reports `1.5.2` while `package.json:292` pins `1.6.0`. Port from a fresh `npm pack @earendil-works/pi-ai@1.6.0`, not from the stale `node_modules`.

---

## 1. Inventory

### 1.1 Backend capabilities (main process)

| Capability | Source | Notes |
| --- | --- | --- |
| Pi authority / registry | `main/services/provider-registry.ts` (516) | `ProviderRegistry`: `builtinProviders()` (excludes Codex and `custom:`), `listBuiltinProviders()` (renderer-safe snapshot with `hasKey`, `canLogout`, `credentialType`, `authMethods`), `authBackend()`/`logoutBackend()`, `validateAndStoreOnboardingApiKey()`, `ensureBuiltinCatalogs()` (no-network hydration, shared in-flight promise), `refreshBuiltinCatalogs()` (15 s timeout, line 345), `assertBuiltinModelAvailable()`, `streamSimple`, `migrateLegacyApiKeys()`. |
| Catalog-refresh warning copy | `provider-registry.ts:60-73` | "Credentials were saved, but the model catalog could not refresh. Cached models are still available. Retry in Provider Settings. Affected: …" (≤3 ids, sanitized). |
| Model runtime resolution | `model-runtime-core.ts` (297), `model-runtime.ts` (189) | Codex → isolated stream; Pi native → `withPromptCacheBreakpoints(native.streamSimple)`; custom → build `Model` (`buildModel`, lines 54-108: thinking map from custom effort levels, GLM chat-template compat, forced adaptive thinking, cache affinity), errors "No API key set for {label}. Add one in Settings → Providers." (line 248), "Model "{id}" is no longer available for {label}…" (line 240). `withPinnedBotProviderAuth` (Bot admission fence). |
| Custom endpoints + discovery | `models.ts` (666) | `normalizeProviderBaseUrl` (http/https only, no creds/query/fragment, no host-local metadata service), `assertOnboardingTailnetBaseUrl` (`.ts.net` / Tailnet IP), discovery: generic `/models`, LM Studio native `/api/v1/models`, Ollama `/api/tags` + `/api/show` (bounded concurrency), Google paginated (≤10 pages). Limits: 10 s timeout, 1 MiB body, 2 000 models, 256-char ids (lines 66-70). HTTP failure copy (lines 82-89). |
| Custom ids | `custom-provider-id.ts` | `custom:` prefix; LM Studio / Ollama template ids incl. numeric siblings (`custom:ollama-2`). |
| Provider list projection | `provider-list-core.ts` (91) | `providerDisplayLabel` ("OpenCode Go"), `mergeCodexProvider`, `assertMutableProviderId`, `providers:auth:status-changed` broadcast. |
| Pi auth flow coordinator | `provider-auth-flow-core.ts` (959) | One active flow per owner window; UUIDv4 flow ids; prompts (`text`/`secret`/`select`/`manual_code`), events (`info`, `auth_url`, `device_code`, `browser_open_failed`, `progress`), `done`/`error`; 16 min flow timeout, 5 s cleanup timeout (lines 22-23); error codes `port_busy`, `rate_limited`, `timed_out`, `verification_failed`, `sign_in_failed` with ChatGPT-specific copy (lines 270-335); external URL validation (ChatGPT host allow-list, line 242). |
| IPC contract | `renderer/shared/ipc-provider-contracts.ts` (≈200) | `StoredProvider`, `Provider`, `ProviderModelMetadata`, `CodexProviderSnapshot`, auth DTOs. Raw credentials never cross IPC. |
| IPC handlers | `main/handlers/providers.ts` (452) | `providers:list`, `:normalizeArtwork`, `:auth:status/start/respond/cancel`, `:logout`, `:save`, `:remove`, `:test`, catalog handlers, model visibility settings (`settings:showAllProviderModels` …), `settings:setGeminiUsageScope`, `settings:setAgentSlider`. |
| ChatGPT / Codex | `codex-provider.ts` (798), `codex-transport.ts`, `codex-auth-failure.ts` | OAuth via Pi `openai-codex` (`https://auth.openai.com`, loopback `:1455/auth/callback`, device code), base `https://chatgpt.com/backend-api`, `CodexRuntimeError` codes, credential generation fence, `needsAttention`. |
| Anthropic | `anthropic-provider.ts` (112) | Default models, thinking selection parse, legacy preset migration. Pi OAuth: `claude.ai/oauth/authorize`, token `platform.claude.com/v1/oauth/token`, loopback `:53692` with free-port fallback. |
| Google Gemini | `google-provider.ts` (205), `renderer/shared/google-provider.ts`, `gemini-usage-scope.ts` | `GOOGLE_DEFAULT_MODEL = "gemini-2.5-flash"`, base `generativelanguage.googleapis.com/v1beta`, key-map migration, "Transcription only" scope. |
| Concentrate | `concentrate-provider.ts` (160) | Aiden built-in on `openai-responses`, `https://api.concentrate.ai/v1`. |
| Antigravity (ACP harness) | `main/services/antigravity/*` | Desktop-only provider backed by an agent harness. |
| Pi compatibility shims | `pi-provider-compatibility.ts` (131), `pi-model-metadata.ts`, `pi-default-models.ts` (65), `pi-model-tools.ts`, `pi-model-image-output.ts` | Extra APIs per provider, metadata projection to `ProviderModelMetadata`, preferred default model per provider. |
| pi.dev overlay | `pi-remote-catalog.ts` (403), `pi-catalog-refresh.ts` (261), `pi-models-store.ts` (286) | `https://pi.dev/api/models/providers/{id}`, ETag / `If-None-Match`, `x-pi-model-catalog-minimum-version`, `last-modified` must be newer than the bundled generation (`AIDEN_PI_CATALOG_GENERATED_AT`), ±5 min skew, 4 h freshness (`PI_REMOTE_CATALOG_REFRESH_INTERVAL_MS`, line 20), 5 MiB / 10 000 models / bounded costs, 404/501 negative cache. Persisted in `userData/pi-provider-models.json`. Renderer ticks hourly (`renderer/lib/provider-catalog-revalidation.ts:9`). The only automatic network catalog (AGENTS.md exception). |
| models.dev display cache | `models-dev-cache-core.ts` (209), `models-dev-cache.ts` | `https://models.dev/api.json`, **manual only** ("Update model catalogs"), `models-dev-display-cache.json`. List price display-only, never routes. |
| Packaged model list and working context (v0.75.0) | `models-catalog-core.ts`, `model-runtime.ts` (`withResolvedWorkingLimits`) | `aiden-providers` `bundled_catalog` reads `resources/model-capabilities.json` once per process, never on the window's thread; missing or damaged gives an empty list and one log line. `catalog::with_working_limits` lowers the context of hosted built-in models: Claude 384,000; GPT-6.1 and later Sol/Terra at OpenAI 500,000; Astra and older Codex models 272,000; other GPT models the first dearer price step. Never above the model's own limits, never for local or custom providers, never over a length the person set (`customModelOptions`, or `models.json` `contextWindow` for serve). |
| Model info / hover details | `provider-model-info-core.ts` (145), `models-catalog-core.ts` (549) | Merged capability info per `provider::model` for the picker and detail card; runtime limits (`RuntimeModelLimits`). |
| Local runtimes | `local-runtime-status.ts`, `models.ts` LM Studio/Ollama paths | Loading probes, recommended model hint. |
| Apple Foundation Models | `foundation-models-connection*.ts` (683) | Swift helper app spawned via `open -W`, protocol v1, 5 s status / 15 s generation timeouts, states `ready`/`model_preparing`/`apple_intelligence_disabled`/… Used for chat titles only. |
| Secrets (legacy key store) | `secrets.ts` (465), `secret-map-core.ts` (157), `secure-storage*.ts` | `userData/provider-keys.json`: providerId → base64 Electron `safeStorage` ciphertext; binding/quarantine entries; stat-stamp parse cache; serial queue. Linux fails closed unless `gnome_libsecret`/`kwallet*` (`secure-storage-core.ts:10-25`). |
| Pi credential store | `pi-credential-store-core.ts` (448), `pi-credential-store.ts` | `userData/pi-provider-credentials.json` `{version:1, entries:{id:{type, ciphertext}}}`, atomic write + dir fsync, per-scope locks, grant identity (volatile OAuth fields excluded), `aiden-internal:` slots, Bot-authority fence hooks. |
| Legacy migrations | `provider-registry-legacy-migration-core.ts`, `legacy-pi-credential-migration*.ts`, `provider-config-migration-core.ts`, `google-provider-migration`, `retired-model-scoring-cleanup*.ts`, `model-visibility-migration.ts` | One-release migrations; port only the readers needed for existing profiles. |
| Credential rotation / key policy | `provider-credential-rotation-core.ts`, `provider-key-policy.ts`, `provider-login-identity.ts`, `portable-credential-snapshot.ts` | Max key length, connector key sharing, per-install login device id (`userData/provider-login-device-id`). |
| Provider artwork | `provider-artwork*.ts`, `renderer/assets/provider-logos/*.svg` (44 SVGs) | Normalized custom artwork (never a path). |
| Provider failure classification | `provider-failure.ts` (179), `renderer/shared/provider-failure.ts` (137) | `ProviderFailureV1` categories, presentation copy, actions `try_again`/`open_providers`/`continue`/`compact`. |
| Usage-limit wait | `usage-limit-core.ts` (1033), `usage-limit-stream.ts` (355), `usage-limit-service.ts`, `usage-limit-main.ts` | Header/text classification, backoff 15 s→30 min, plan retry 15 min, min wait 5 s, Retry now ≥30 s, give-up refusal 5 min, one-test-request gate, `userData/usage-limits.json` (25 h retention). Contract: `docs/usage-limits-and-spending.md`. |
| Spending ledger | `spending-core.ts` (374), `spending-service.ts` (370), `spending-dispatch-ledger.ts`, `spending-main.ts`, `aiden-remote-spending.ts` | Chat / Bot-month / routine-run limits, dispatch receipts (format v2), `userData/spending.json`. |
| Usage store | `usage-store*.ts`, `usage-accounting.ts` | Per-response usage rows for the Usage view. |
| Model call retry | `model-call-retry.ts`, `renderer/shared/model-call-retry.ts` | Workspace chat retries ×5, 2–32 s. |
| Thinking reconcile | `chat-thinking-level-reconcile.ts`, `chat-model-selection-meta.ts` | Clamp a chat's saved level to the model's levels. |
| Remote projection | `aiden-remote-models.ts`, `aiden-remote-providers.ts` | Phone model list (owned by the remote spec; consumes this area's snapshot). |

### 1.2 Renderer surfaces and shared logic

| Surface | Source | Notes |
| --- | --- | --- |
| Composer model popover (Agent Slider + Other models + reassign) | `renderer/components/agent-model-popover.tsx` (590) | Shared with the transcript/composer spec; this area owns its list sub-view and data. |
| Model list panel + detail card | `renderer/components/model-list-panel.tsx` (606) | Search, Recent group, pinned models (`Command+Shift+P`), paging (`MODEL_LIST_PAGE = 100`), hover detail card. |
| Compact model picker | `renderer/components/model-picker.tsx` (231) | Bot chats. |
| Thinking control | `renderer/components/thinking-control.tsx` (117) | Expanding radiogroup. |
| Provider icon | `renderer/components/provider-icon.tsx` (132), `renderer/lib/pi-provider-display.ts` (125) | 44 SVG slugs, featured order. |
| Settings → Providers | `renderer/components/settings/providers-settings.tsx` (655) | Your connections, Codex card, built-in rows, custom rows, Connect AI chooser, Advanced (custom endpoints, Apple FM, chat title provider, model catalog). |
| Guided chooser | `renderer/components/guided-provider-chooser.tsx` (171) | I have an account / I have an API key / I run a local model; Advanced connection. |
| API-key dialog (onboarding) | `renderer/components/provider-key-dialog.tsx` (79) | OpenAI / Anthropic validate-and-store. |
| Local provider dialog | `renderer/components/local-provider-dialog.tsx` (100) | LM Studio / Ollama check for models. |
| Built-in provider editor (Pi auth) | `renderer/components/settings/builtin-provider-editor.tsx` (344), `renderer/lib/provider-auth-session.ts` (150) | Method choice, prompts, browser/device code, key save. |
| ChatGPT / Codex settings | `renderer/components/settings/codex-provider-settings.tsx` (646), `renderer/lib/codex-auth-*.ts` | Sign in / Sign in again / Sign out / Clear sign-in, device code, cancel. |
| Custom provider editor | `renderer/components/settings/provider-editor.tsx` (667), `custom-model-options.tsx` (224), `provider-model-visibility.tsx` (219), `model-manager-view.tsx` (310), `provider-connector-key-sharing.tsx` | Base URL, key, discovery, manual models, effort control, sampling per thinking level, visibility. |
| Spending notices | `renderer/components/spending/*` | 80% line, reached notice with Allow $X more. |
| Limits settings | `renderer/components/settings/limits-settings.tsx` | Context & Limits page (settings spec owns layout; logic here). |
| Provider failure callout | `renderer/components/message-list.tsx` (uses `ProviderFailureCallout`) | Transcript spec renders; copy/actions owned here. |
| Shared logic | `renderer/shared/{provider-thinking,anthropic-thinking,codex-thinking,google-thinking,generation-thinking,custom-model-options,model-preferences,model-visibility,model-eligibility,usage-limits,spending,provider-failure,provider-deployment,credential-tokens}.ts`, `renderer/lib/{model-picker-data,composer-thinking-levels,use-model-selection,provider-catalog-revalidation,provider-chat-readiness,onboarding-provider}.ts` | Pure logic; ports 1:1 into headless Rust crates. |

---

## 2. Exact UX contract (surfaces in this area)

Tokens resolve through the design spec's Rune theme (`renderer/styles.css`, `renderer/shared/appearance.ts`). Values quoted here: `--radius-popover: 12px`, `--radius-dialog: 16px`, `--radius-control: 12px`, `--radius-card: 12px`, `--radius-pill: 9999px` (`styles.css:267-275`); `--motion-duration: 200ms`, `--motion-easing: cubic-bezier(0.16, 1, 0.3, 1)` (`styles.css:329-332`); reduce-motion sets all durations to 0 ms (`styles.css:613-619`). `1rem = 16px`.

### 2.1 Composer model trigger (`agent-model-popover.tsx:386-430`, identical in `model-picker.tsx:146-185`)

- Transparent small button, `gap 6px`, `max-width min(224px, 45vw)`, shrinks. Leading 16 px provider icon in `text-tertiary` only when a model is selected.
- Label: stop label (Agent Slider) › model label › "Model unavailable" › "Select model" › "No models".
- `aria-label`: "Selected model is unavailable. Choose a model." / "Selected model: {label}[, {stop} on the Agent Slider]. Choose a model." / "Choose a model" / the unavailable message. `title`: "Selected model is unavailable." or the unavailable message: "No chat models are available. Open Settings → Providers to discover models for a connection."
- Disabled when `disabled || !hasModels`.
- Narrow composer (`@container composer (max-width: 420px)`, `styles.css:1413-1422`): label hidden, trigger becomes 28 px wide (`1.75rem`) with zero inline padding.

### 2.2 Model popover (`agent-model-popover.tsx:432-588`)

- Opens above (`side="top"`, `align="end"`), `sideOffset 8`, collision padding `top 40, right 12, bottom 12, left 12`. Accessible name "Choose agent".
- Panel: `width min(320px, 100vw − 24px)`, `rounded-popover`, `bg-popover`, `shadow-popover`, overflow hidden. Detail card sits beside it with an 8 px gap only in list views and when wide.
- Slider view: padding top 10, bottom 6; Agent Slider (composer spec); list "Stops without a model to run" of unavailable stops (`{label} · {reasonText}`); 1 px separator `mx 8 mt 10 mb 4`; rows "Other models…" (Search icon, `kbd` with `prettyAccelerator("Command+L")`, `aria-keyshortcuts`) and "Customize slider…" (SlidersHorizontal icon; `opacity-45` + sr-only reason when settings are blocked).
- `Cmd+L` inside the slider view opens the list (`OTHER_MODELS_SHORTCUT`, `renderer/shared/built-in-keys.ts:12`), ignored during IME composition.
- List view header: icon-only "Back to slider" button (ChevronLeft), heading "Other models" or "Choose a model for {stop}", optional tertiary reason line.
- **Escape** in list/reassign view goes back to the slider (does not close); Escape in slider view closes.
- Focus on open: slider thumb (slider view) or search field (`requestAnimationFrame` focus).
- Reassign failure toast: "Couldn’t save the slider stop."

### 2.3 Model list panel (`model-list-panel.tsx`)

- Search input placeholder "Filter models…", accessible label "Filter chat models", list label "Chat model" (lines 415-417). Empty: "No models found." (569). "Recent" group (572). Page size 100 with a "show more" row (Ellipsis icon, strong title, tertiary detail; lines 575-594).
- Row: provider icon 16 px tertiary; label `text-small-strong` with match highlighting; second line `text-small text-tertiary`; optional format; check icon in `text-accent-text` for the active row; pin button ("Pin"/"Unpin", `Pin` icon 14 px, filled + accent when pinned). Pin shortcut `Command+Shift+P` (line 118), announcement "Pinned {label}" / "Unpinned {label}" in a polite live region; failure toast "Couldn’t update pinned models.".
- Escape inside the search does not stop propagation; other keys do (line 557).
- Hover/preview updates the detail card (`onMouseEnter`).
- Detail card (lines 274-340): `w 224px`, `h min(360px, 70vh)`, `rounded-popover`, `bg-popover`, `p 12`, `shadow-popover`; header icon + name (`small-strong`) + tertiary lines; capabilities "Vision · Tools · Reasoning · Open weights"; `dl` rows Inputs, Parameters, Context, Max output, List price, Released, Knowledge (tertiary label, secondary right-aligned tabular value) with `border-t border-separator pt 8`; footer "Loading model details…" / "No additional model details."; mono `text-mini` quaternary model id. Fallbacks "Not listed", "Unknown", "Standard generation".

### 2.4 Thinking control (`thinking-control.tsx`)

- Box `32×72 px` (`h-8 w-18`, line 35); inner `role="radiogroup"` `aria-label="{provider} thinking level"`, absolutely anchored bottom-right, `min-width 72`, `rounded-dialog` (16 px), `p 2`, transparent at rest; on hover/focus-within → `bg-popover` + `shadow-popover` (200 ms, standard easing).
- Labels: Off, Low, Med, High, XHigh, Max (lines 5-12). When `off` exists but `canDisable` is false, the off option reads "Hide" with aria "Thinking: hide model thoughts" and title "Hide model thoughts (this model still uses its minimum thinking level)".
- Collapsed shows only the selected pill (`max-h 28`); unselected pills `max-h 0`, `opacity 0`, pointer-events none; on hover/focus-within they expand to `max-h 28`, `opacity 1`, `text-tertiary`, hover `bg-list-hover`, active/focus `bg-list-selection`. Transition of max-height/background/box-shadow/color/opacity at `--motion-duration`. Pills `min-h 28`, `rounded-pill`, `px 12`, `text-regular`; selected pill `bg-popover` + `shadow-control` while expanded.
- Keyboard: roving tabindex (selected = 0). ArrowRight/ArrowDown next (wraps), ArrowLeft/ArrowUp previous (wraps), Home first, End last; selection follows focus (calls `onChange`), `preventDefault`. Disabled: `aria-disabled`, sr-only reason, title suffix " · {reason}". Focus ring offset −2 px.
- Titles: "{provider} thinking: {level|off}"; aria "Thinking: off" / "Thinking: {level} effort".

### 2.5 Settings → Providers (`providers-settings.tsx:344-655`)

- Page heading "Providers", description "Choose which AI services Aiden can use for chat.", InfoHint "Connect an account, an API key or a local model. Custom endpoints and catalog updates are in Advanced."
- Loading: `BotPageSkeleton label="Loading connections" groups={[2, 2]}`. Error card (`role="alert"`): "Couldn’t read all connections." + small "Try again".
- "Your connections" (`settings-group-title text-large-strong`). Codex card when configured/showing/error. Built-in card rows via `ProviderSetupRow` (`provider-setup-row.tsx`): row `px 16 py 12 gap 12`; 32 px logo tile `rounded-control bg-control text-secondary` with 18 px icon; name `strong` + badge; subtitle `small tertiary mt 2`; trailing filled small button "Manage" (hasKey) or "Reconnect". Rows separated by `Separator mx 16`.
- Badges (`statusBadge`, lines 58-65): built-in "Configured" / warning "Needs attention"; custom blue "No key needed", green+check "Key saved", warning "Needs API key". Subtitle: available chat model › "Add an API key" › "No chat model available"; Gemini transcription-only "Transcription only · chat models hidden".
- Custom rows: same layout + "Manage" + icon-only trash "Remove {label}". Remove confirm "Remove this provider?" with "Removing…"/"Remove"; failure "Aiden could not remove this provider. Try again."
- Empty state card: "Give Aiden a way to reply" / "Connect an account, use an API key or run a model on your {Mac|computer}."; button "Connect AI" (accent) or "Connect another AI" (filled), `aria-expanded`, toggles the inline chooser.
- Advanced disclosure "Advanced" / "Custom endpoints, chat titles, and model catalogs": "Add custom endpoint", "Connect Tailscale server"; Apple Foundation Models row (badge per state, "On-device" blue badge, refresh icon button "Refresh Apple Foundation Models status"); "Chat title generation" select (Automatic / On-device only / Selected chat model); "Model catalog" with "Update model catalogs" / "Updating…", outcomes "Provider inventory and model details are up to date." + toast "Model catalogs updated.", partial copy (line 254), failure "Catalog update failed; cached data is still available.".

### 2.6 Guided chooser (`guided-provider-chooser.tsx`)

- Three tall muted buttons (`px 16 py 12 gap 12`, 20 px icon secondary): "I have an account" / "Sign in with ChatGPT or another service."; "I have an API key" / "Use a key from your AI provider."; "I run a local model" / "Connect LM Studio or Ollama.".
- Method view: small transparent "Connection methods" back button (ChevronLeft), heading (`text-small-strong`, focus target, `tabIndex -1`): "Choose your account" / "Who issued your key?" / "Which app runs your model?" / "Other setup methods". Grid of muted provider buttons, 2 columns ≥ `sm`. OpenAI under OAuth reads "ChatGPT"; "ChatGPT / Codex" added under Other / OAuth when needed. Empty: "No providers offer this setup method."
- Focus: entering a method focuses the heading; Back restores focus to the method's trigger (`useLayoutEffect`, lines 42-48).
- Advanced connection disclosure: "Custom endpoint", "Tailscale server", filled "Other setup methods".
- Order: featured ids `openai, anthropic, google, xai, concentrate, openrouter, deepseek, vercel-ai-gateway, opencode, opencode-go, zai-coding-cn, kimi-coding` then More (`pi-provider-display.ts:7-20`).

### 2.7 Dialogs

- API-key dialog (`provider-key-dialog.tsx`): title "Connect OpenAI" / "Connect Anthropic"; description "Your provider bills API usage. Aiden checks the key without sending a chat message and stores accepted keys encrypted on this device."; field "API key" (password, autofocus, placeholder "Paste your API key"); confirm "Validate key" / "Validating…" disabled while empty/busy; dismiss disabled while busy; error `role="alert"` red small; fallback "Couldn’t validate the API key."; catalog warning toast.
- Local dialog (`local-provider-dialog.tsx`): "Connect {LM Studio|Ollama}", "Start {label}, enable its server and load a chat model.", confirm "Check for models" / "Checking…"; errors "Couldn’t reach {label}. Check the server address and that the server is running. {cause}", "Server reached, but no chat models were found. Load a model in your server, then try again.", fallback "Couldn’t connect to the local server."; Advanced "Edit server address and connection options" → editor.
- Built-in editor: title "Set up {label}", description "Pi owns this provider's endpoint, models, credentials, and request transport."; confirm "Save key" (API-key secret prompt) else "Continue"; progress "Starting native provider setup…" / "Continuing native provider setup…"; OpenAI OAuth privacy note "OpenAI sign-in shares a random installation identifier with OpenAI. Your chats and workspace details are excluded."; Advanced "Key sharing and model visibility".
- Codex card: badges Signing out / Checking / Needs attention / Configured / Sign in needed; buttons "Sign in" / "Sign in again" / "Sign out" / "Clear sign-in" / "Cancel sign-in" / "Retry cancel"; device code with "Copy device code"; confirm "Sign out of ChatGPT?" / "Clear ChatGPT sign-in?"; toasts "ChatGPT sign-in cancelled.", "ChatGPT sign-in is configured.", "Signed out of ChatGPT on this device.".
- Auth flow copy owned by the coordinator (`provider-auth-flow-core.ts:270-335, 349-356, 771-839`): "Browser login" / "Complete sign-in in your default browser.", "Device code" / "Use a short code on OpenAI's verification page.", "Paste the authorization code or redirect URL from your browser." (placeholder "Authorization code or redirect URL"), "Aiden couldn't open the browser automatically. Use the sign-in link below.", timeout/port/rate/expired/verification messages.

### 2.8 Transcript-facing copy owned here

- Provider failure presentation (`renderer/shared/provider-failure.ts:69-137`): title "Generation failed", per-category messages, retried variants, actions "Try again" / "Open Providers" / "Continue" / "Compact and try again".
- Usage-limit wait row "Waiting for {provider}'s usage limit · next try at {time}" + "Retry now"; give-up refusal "{provider} is still at its usage limit, and Aiden stopped waiting for it a few minutes ago." (`docs/usage-limits-and-spending.md`).
- Spending: "This chat has used $4.10 of its $5.00 limit." (≥80%), "This chat reached its $5.00 spending limit. Allow more to keep going.", "Allow $X more", routine "This routine run reached its $X spending limit. The next run starts fresh."; presets $1…$500 (`renderer/shared/spending.ts:12`).

---

## 3. Rust/Rune design

### 3.1 Crates

```
rust/
  crates/aiden-pi-ai/          # headless port of the pi-ai subset (types, stream, protocols, auth, catalog)
  crates/aiden-secrets/        # cipher backends, legacy key map, Pi credential store
  crates/aiden-providers/      # registry, custom endpoints, discovery, auth coordinator, Codex, overlays
  crates/aiden-limits/         # usage-limit wait gate + spending ledger + usage store
  crates/aiden-net-trust/      # copy of opencode-rune crates/net-trust (MIT), ureq agent configs
  features/models/             # aiden-feature-models: model list panel, detail card, thinking control, picker trigger
  features/providers/          # aiden-feature-providers: Settings → Providers, chooser, dialogs, auth UI
```

All headless crates: `#![forbid(unsafe_code)]`, no Rune dependency, clippy-clean, no `unwrap()` on user data. Feature crates depend on Rune and the design spec's `aiden-ui` foundation (the Aiden equivalent of `opencode-ui`), never on `rune-kit`'s OpenCode styling directly.

### 3.2 `aiden-pi-ai` (the protocol layer)

Module map mirrors pi-ai's `dist/` so each Rust file can cite its JS twin:

| Module | Port of | Contents |
| --- | --- | --- |
| `types` | `types.d.ts` | `Api` (`enum KnownApi` + `Other(String)`), `Model { id, name, api, provider, base_url, input, cost, headers, reasoning, thinking_level_map, prompt_cache, context_window, max_tokens, sampling_params, sampling_params_by_thinking_level, compat: Compat }`, `ThinkingLevel` (`off/minimal/low/medium/high/xhigh/max`), `Usage` (incl. `cache_write_1h`, `reasoning`, `cost.total_from_provider`), `Content { Text, Thinking{redacted, signature}, ToolCall{arguments_error, namespace, thought_signature}, Image }`, `AssistantMessage`, `StopReason`, `TranscriptContext`, `Tool`, `JsonValue = serde_json::Value`. Serde field names stay camelCase so persisted Pi sessions round-trip (agent-runtime spec reads them). |
| `event` | `utils/event-stream.js` | `enum AssistantMessageEvent { Start, TextStart, TextDelta, TextEnd, ThinkingStart/Delta/End, ToolcallStart/Delta/End, Done{reason, message}, Error{reason, error} }`; `EventStream { rx: Receiver<AssistantMessageEvent>, abort: AbortHandle }` with `fn result(self) -> AssistantMessage`; `duration_ms` measured on a monotonic clock. |
| `sse` | shared | Bounded line reader (32 MiB line cap like opencode-kit `client.rs:728`), `event:`/`data:` framing, `[DONE]`. Pure: `SseDecoder::push(&[u8]) -> Vec<SseFrame>`. |
| `json_stream` | `utils/streaming-json.js`, `utils/json-parse.js` | Partial tool-argument JSON parser and repair (`argumentsError` text). |
| `transform` | `api/transform-messages.js`, `utils/transcript.js` | Cross-provider replay (drop foreign thinking signatures, split error tool-result images, collapse system messages). |
| `simple_options` | `api/simple-options.js` | Thinking budgets, `clampThinkingLevel`, `adjustMaxTokensForThinking`, `clampMaxTokensToContext`. |
| `api::anthropic_messages` | `api/anthropic-messages.js` (1547) | Request builder (system, cache-control breakpoints, adaptive/forced thinking, tool schemas, `metadata.user_id`), SSE event parser, OAuth header variant, stop-reason map, usage incl. 1 h cache writes. |
| `api::openai_completions` | `api/openai-completions.js` (1348) | Chat Completions incl. compat matrix (`thinkingFormat`, `supportsReasoningEffort`, `chatTemplateKwargs` with `$var`), OpenRouter cost, prompt-cache key, sampling params merge. Serves custom endpoints, Ollama, LM Studio, OpenRouter, DeepSeek, xAI, Groq, … |
| `api::openai_responses` | `api/openai-responses*.js` (1103) | Responses API events (output items, reasoning summaries, function calls, namespaces), `store:false` encrypted reasoning replay. |
| `api::openai_codex_responses` | `api/openai-codex-responses.js` (1326) | ChatGPT backend variant (headers, account id from JWT claim, websocket transport is **later**; SSE first). |
| `api::google_generative_ai` | `api/google-*.js` (870) | Gemini REST `streamGenerateContent?alt=sse` (pi uses `@google/genai`; we call REST directly), thought signatures, thinking level/budget mapping. |
| `catalog` | `providers/*.js`, `providers/data/*.json`, `models.js` | Bundled provider data (`data/providers/*.json`, 1.1 MB, regenerated and verified via `node rust/tools/ts-fixtures/providers/pi-catalog.mjs [--check]`, embedded with `include_bytes!`), `trait Provider`, `struct Models` (registry with `get_provider`, `get_model`, `get_available`, `check_auth`, `get_auth`, `stream_simple`), `calculate_cost`, `supported_thinking_levels`. |
| `auth` | `auth/*.js` | `enum Credential { ApiKey{key, env}, OAuth{access, refresh, expires, extra: Map} }` (serde `type` tag, unknown OAuth fields preserved), `trait CredentialStore { read, list, modify, delete }`, resolution order (stored → env `*_API_KEY` → none), `AuthInteraction` (prompt / event callbacks as channels). |
| `auth::oauth` | `auth/oauth/*.js` | `pkce`, `callback_server` (std `TcpListener` on `127.0.0.1`, fixed port then free-port fallback where the provider allows, one-shot, 16 min cap), `device_code` polling, providers `anthropic`, `openai_codex`, `github_copilot` (later), `openrouter` (later), `xai` (later). Client ids/URLs copied verbatim from the pinned JS. |
| `identity` | `utils/identity.js` | `User-Agent` `Aiden-Agent pi-ai/1.6.0`-style identity and attribution headers. |

Transport: `ureq` 3.x (same as opencode-rune `Cargo.toml:96`) through `aiden-net-trust::agent_config_for(base)`, run on a worker via `rune_core::task::spawn` (verified `rune-core/src/task.rs:102`) or a plain `std::thread` in headless/server builds. Cancellation: `AbortHandle(Arc<AtomicBool>)` checked between reads plus `timeout_per_read`; the worker drops the body reader on abort and emits `Error{reason: Aborted}`. No async runtime is introduced (matches opencode-kit `client.rs:690-770`). `onResponse` becomes a `ResponseObserver` callback receiving status + the allow-listed rate-limit headers only (usage-limit contract).

Each protocol is split into **pure** `build_request(&Model, &TranscriptContext, &SimpleStreamOptions) -> HttpRequest` and **pure** `Parser::push(SseFrame) -> Vec<AssistantMessageEvent>`, with a thin shared `drive(request, parser, sink)` loop. That makes golden tests possible without sockets.

### 3.3 `aiden-secrets`

- `trait Cipher { fn available(&self) -> bool; fn encrypt(&self, &str) -> Result<Vec<u8>>; fn decrypt(&self, &[u8]) -> Result<Zeroizing<String>>; }`.
- `ElectronSafeStorageCipher` (**compat, default for v0.1**): reads the Electron "Safe Storage" password once via `rune::credentials::Credentials::system()` (verified `crates/rune/src/credentials.rs`; Keychain generic password on macOS, Secret Service on Linux with Rune's `dbus` feature) and implements Chromium `os_crypt`: `v10` prefix, AES-128-CBC, PBKDF2-HMAC-SHA1 (salt `saltysalt`, 1003 iterations on macOS, 1 on Linux), IV of 16 spaces; Linux `v11`. Exact service/account names are an open question (§6). This keeps `provider-keys.json` and `pi-provider-credentials.json` byte-compatible so the Electron and Rust apps can share a profile.
- `MemoryCipher` for tests (`RUNE_CREDENTIALS=memory` semantics), and a fail-closed Linux check equal to `secureStorageIsSafe` (`secure-storage-core.ts:10-25`) with the same message.
- `LegacyKeyMap` = port of `secrets.ts` + `secret-map-core.ts` (binding/quarantine prefixes verbatim, stat-stamp cache using `(dev, ino, len, mtime_ns, ctime_ns)` via `std::os::unix::fs::MetadataExt`, serial queue = a `Mutex`-guarded writer).
- `PiCredentialStore` = port of `pi-credential-store-core.ts`: document v1, atomic write (`tempfile` + rename + dir fsync, durability warning), per-scope locks, `grant_identity` (drop `access/refresh/expires/availableModelIds`), `aiden-internal:` prefix, `before/after_write_publish` hooks for the Bot-authority fence.

### 3.4 `aiden-providers`

- `ProviderRegistry` (port of `provider-registry.ts`) owning `aiden_pi_ai::Models` with the Aiden wrappers: `PiRemoteCatalog` (overlay, policy, freshness), `PiCompatibility`, `Concentrate`, Codex excluded from generic auth. API: `list_builtin() -> Vec<ProviderDto>`, `auth_backend(id, AuthType)`, `logout_backend(id)`, `validate_and_store_onboarding_key`, `ensure_catalogs()` (no network), `refresh_catalogs(ids, force)` (15 s), `assert_model_available`, `stream_simple`.
- `CustomConnections`: `StoredProvider` (serde identical to `ipc-provider-contracts.ts:35-67`, persisted by the storage spec's portable `~/.aiden/config.json` store), `normalize_base_url`, `assert_tailnet_url`, discovery (`discover_generic`, `discover_lmstudio`, `discover_ollama`, `discover_google`) with the same limits and copy, `build_model` (port of `model-runtime-core.ts:54-108`).
- `ModelRuntime::resolve(provider_id, model_id, conversation_id) -> ResolvedRuntime` (port of `resolveModelRuntimeWith`): Codex / native / custom branches, prompt-cache breakpoints wrapper (agent-runtime spec owns its internals), pinned Bot auth.
- `AuthFlowCoordinator` (port of `provider-auth-flow-core.ts`) as an explicit machine:
  `enum FlowState { Authenticating{flow, pending: Option<PendingPrompt>, deadline}, Committing{flow}, Done }`, events `Start`, `Prompt`, `Respond{prompt_id, value}`, `Cancel`, `OwnerInvalidated`, `Timeout`, `BackendSettled(Outcome)`; effects `Send(ProviderAuthEventDto|PromptDto|Done|Error)`, `OpenExternal(url)`, `ArmTimer(deadline)`. Single active flow, one pending prompt, bounded copy (8 192), error-code mapping and diagnostics exactly as TS. This is the same shape as opencode-rune `features/connect/src/machine.rs` (`State::{Loading, Choosing, Form, Starting, Entering, Submitting, Waiting, Refreshing, Connected, Failed}` with attempt ids), which the UI machine below mirrors.
- `CodexService` (port of `codex-provider.ts`): snapshot, credential generation, `needs_attention`, isolated stream preparation, `CodexRuntimeError` codes.
- `ModelsDevCache` (manual-only), `ProviderModelInfo`, `ModelsCatalog` (runtime limits), `ProviderArtwork`, `ProviderFailure` classification, `LocalRuntimeStatus`. `FoundationModels` keeps spawning the existing Swift helper bundle (`native/`) — later milestone.
- Analytics: `provider_connected {provider_id, auth}` only through the analytics spec's registry (`analyticsProviderId` sanitizer).

### 3.5 `aiden-limits`

- `usage_limit::{classify, decide_wait, backoff_ms, Gate, Entries}`: 1:1 port of `usage-limit-core.ts` (constants verbatim), `with_usage_limit_wait(stream_fn)` wrapper (port of `usage-limit-stream.ts`), persistence of `usage-limits.json`.
- `spending::{Ledger, Document v2, DispatchLedger, block_message}`: port of `spending-core.ts`, `spending-dispatch-ledger.ts`, `spending-service.ts`; meter wraps `stream_simple`.
- `usage_store`: per-response usage rows (Usage view, later UI).

### 3.6 Headless shared logic (`aiden-providers::prefs`, no UI)

Ports of `renderer/shared/{generation,provider,anthropic,codex,google}-thinking.ts`, `custom-model-options.ts`, `model-preferences.ts`, `model-visibility.ts`, `model-eligibility.ts`, `provider-deployment.ts`, `usage-limits.ts`, `spending.ts`, `provider-failure.ts` and `renderer/lib/{model-picker-data,composer-thinking-levels,provider-chat-readiness,pi-provider-display}.ts`. These are where most renderer unit tests land.

### 3.7 UI on Rune (verified against the local Rune checkout)

| Aiden surface | Rune building blocks |
| --- | --- |
| Thinking control | `El::role("radiogroup")` (`crates/rune/src/el/a11y.rs:644`, role table `a11y/roles.rs:155`), roving focus via `El::key` (`el.rs:503`) + `el/focus.rs`; expand/collapse on hover/focus-within with motion (`el/motion.rs`), durations from the Aiden theme (`200 ms`, `cubic-bezier(0.16,1,0.3,1)`, 0 under reduce motion). Pure `ThinkingControlState { levels, selected, focused }` + `fn key(KeyEvent) -> Option<Change>` for tests. |
| Model popover / list | Anchored popover (`rune-kit/src/overlays/popover.rs:27 anchored`, `anchor_rect` line 106 for collision padding) restyled with Aiden tokens; virtualized list `el/virtual_list.rs`; search field `El` text input; pins and Recent from `prefs`. Overlay registration and Escape bands follow opencode-rune's kernel (`OverlayRegistration`, Escape band ordering) as adopted by the shell spec. |
| Detail card | Plain `col`/`row` layout, tabular-nums text style from the theme. |
| Provider icons | `rune_image` `svg(bytes, size_pt, scale)` (`crates/rune-image/src/lib.rs:452`) over the 44 SVGs embedded with `include_bytes!`; or `rune::Icon` statics as opencode-ui `provider_mark.rs` does. |
| Settings → Providers | Settings shell from the settings spec; `ProviderSetupRow` as an `aiden-ui` component; badges per design spec semantic fills. |
| API-key field | `El` text input `.secure()` (`crates/rune/src/el/input.rs:179`: masks, disables copy/undo/IME, zeroizes buffers, omits a11y text). |
| Browser sign-in | `Tx::open_url_then` (`crates/rune/src/open_url.rs:99`); failure → `browser_open_failed` copy. |
| Async work | `rune_core::latest::Latest::request` (`latest.rs:304`) for list/test/validate; `rune_core::machine::{Seq, Attempt, Effects}` (`machine.rs:53-76`) for the dialog machines; `Tx::wake_at` (`el/tx.rs:460`) for the 16 min timeout and usage-limit countdowns; `Tx::instant` (`el/tx.rs:995`) for immediate redraw. |
| Device code copy | Rune clipboard (`crates/rune/src/clipboard.rs`). |

UI state machines (in feature crates, Rune-free cores for tests): `ConnectMachine` (chooser method → route → dialog), `KeyDialogMachine` (`Editing → Validating → Saved|Error`, stale-attempt guard = TS `pending` ref), `LocalDialogMachine` (`Idle → Checking → Saved|Error`), `PiAuthMachine` (renderer side of the coordinator: `Choosing → Starting → Prompt{type} → Waiting{url|device_code} → Committing → Done|Failed`), `CodexCardMachine`, `ModelPopoverMachine` (`Closed → Slider → List|Reassign{stop}`, open-request counter = TS `openRequestRef`, `closeSignal`).

### 3.8 What to reuse from opencode-rune

- **Copy** `crates/net-trust` (MIT) as `aiden-net-trust`; adopt its rule that every ureq agent comes from it.
- **Mirror** `features/connect/src/machine.rs` (attempt-scoped async results, `Signin::{Key, Browser, Code, Command, External}`, paste editing) for the Pi auth UI, and `features/connect/src/dialog.rs` for the searchable chooser structure. Keep Aiden's copy and layout.
- **Mirror** opencode-kit's SSE read loop (`crates/opencode-kit/src/client.rs:690-770`: bounded `read_line`, per-read timeout, liveness check) for provider streams.
- **Mirror** `opencode-ui/src/provider_mark.rs` fallback lookup for provider icons (Aiden fallback is its own generic mark).
- **Do not reuse** `rune-theme-opencode` provider icons or OpenCode copy; `features/connect/src/usage_limit.rs` is a ChatGPT dialog Aiden does not have.
- **Do not adopt** the no-tests policy.

---

## 4. Test mapping

84 TS unit/component test files (768 `test`/`it` cases, counted with a line grep, so treat as approximate) plus 8 Playwright specs in `tests/e2e/` are in this area. All are listed below (grouped files are summed). Every TS file gets one Rust test file with the same name in snake case and one Rust `#[test]` per TS case, named after the TS title, so parity is countable (`rust/scripts/parity.sh` compares case titles).

Kinds: **U** pure unit (`#[test]` in the headless crate), **I** integration (local `TcpListener` fake server or temp dir; replaces Node `createServer`/fs fixtures), **G** golden render (offscreen Rune `--snap` PNG + accessibility tree compared to Playwright reference shots of the React UI), **M** UI machine unit (Rune-free state/key handling).

| TS test | Cases | Rust target | Kind |
| --- | ---: | --- | --- |
| main/services/aiden-remote-models.test.ts | 20 | aiden-providers `remote_models` (remote spec consumes) | U |
| main/services/anthropic-provider.test.ts | 3 | aiden-providers `anthropic` | U |
| main/services/antigravity/{auth,definition,service}.test.ts | 18 | aiden-providers `antigravity` (later) | U/I |
| main/services/chat-thinking-level-reconcile.test.ts | 4 | `prefs::thinking` | U |
| main/services/codex-provider.test.ts | 37 | aiden-providers `codex` | U/I |
| main/services/concentrate-provider.test.ts | 3 | aiden-providers `concentrate` | U |
| main/services/custom-model-options.test.ts | 17 | `prefs::custom_model_options` | U |
| main/services/foundation-models-connection{,-core}.test.ts | 20 | aiden-providers `foundation_models` (later) | U/I |
| main/services/generation-runtime.test.ts | 24 | aiden-providers `runtime` | U |
| main/services/google-provider.test.ts | 9 | aiden-providers `google` | U |
| main/services/legacy-pi-credential-migration-core.test.ts | 4 | aiden-secrets `migration` | U |
| main/services/local-runtime-status.test.ts | 4 | aiden-providers `local_runtime` | I |
| main/services/model-runtime-core.test.ts | 15 | aiden-providers `runtime` | U |
| main/services/models-dev-cache-core.test.ts, models-dev-live-app-policy.test.ts | 11 | aiden-providers `models_dev` (policy test asserts manual-only: no request without an explicit action) | U/I |
| main/services/models.test.ts | 27 | aiden-providers `discovery` | I |
| main/services/onboarding-provider-validation.test.ts | 3 | aiden-providers `onboarding` | I |
| main/services/pi-credential-store{,-core}.test.ts | 26 | aiden-secrets `pi_store` | U/I |
| main/services/pi-model-image-output.test.ts, pi-model-tools.test.ts | 36 | aiden-pi-ai `compat` / aiden-providers `pi_tools` | U |
| main/services/pi-provider-contract.test.ts | 5 | aiden-pi-ai `catalog` | U |
| main/services/pi-remote-catalog.test.ts | 45 | aiden-providers `remote_catalog` | I |
| main/services/pi-thinking-disclosure.integration.test.ts | 2 | aiden-pi-ai protocol goldens | I |
| main/services/portable-credential-snapshot.test.ts | 3 | aiden-config `credential_snapshot` (next to the `LastSafeSnapshotReload` its listener drives; v0.2) | U |
| main/services/provider-artwork{,-core}.test.ts | 11 | aiden-providers `artwork` | U |
| main/services/provider-auth-flow-core.test.ts | 37 | aiden-providers `auth_flow` (machine) | U |
| main/services/provider-auth-owner.test.ts | 7 | aiden-providers `auth_flow::owner` | U |
| main/services/provider-config-migration-core.test.ts | 6 | aiden-providers `migration` | U |
| main/services/provider-credential-rotation-core.test.ts | 8 | aiden-secrets `rotation` | U |
| main/services/provider-failure.test.ts | 8 | aiden-providers `failure` | U |
| main/services/provider-key-policy.test.ts | 2 | aiden-secrets `policy` | U |
| main/services/provider-list-core.test.ts | 5 | aiden-providers `list` | U |
| main/services/provider-model-info-core.test.ts | 8 | aiden-providers `model_info` | U |
| main/services/provider-registry-legacy-migration-core.test.ts | 6 | aiden-secrets `migration` | U |
| main/services/provider-registry.test.ts | 1 | aiden-providers `registry` | I |
| main/services/retired-model-scoring-cleanup-core.test.ts | 4 | aiden-providers `migration` | U |
| main/services/secret-map-core.test.ts, secrets.test.ts, secure-storage-core.test.ts | 32 | aiden-secrets | U/I |
| main/services/spending-core.test.ts, spending-dispatch-ledger.test.ts, spending-service.test.ts | 26 | aiden-limits `spending` | U/I |
| main/services/usage-limit-core.test.ts, usage-limit-stream.test.ts | 27 | aiden-limits `usage_limit` | U/I |
| main/services/usage-store-core.test.ts | 21 | aiden-limits `usage_store` | U |
| renderer/components/agent-model-popover.test.tsx | 16 | features/models `popover` | M + G |
| renderer/components/model-hover-details.test.tsx | 4 | features/models `detail_card` | G |
| renderer/components/model-picker.test.tsx | 12 | features/models `picker` | M + G |
| renderer/components/provider-failure-callout.test.tsx | 3 | transcript spec (copy from `prefs::failure`) | G |
| renderer/components/settings/custom-model-options.test.tsx | 3 | features/providers `custom_options` | M |
| renderer/components/settings/limits-settings.test.tsx | 21 | settings spec page + `prefs::limits` | M + G |
| renderer/components/settings/model-manager-view.test.tsx | 5 | features/providers `model_manager` | M |
| renderer/components/settings/provider-editor.test.tsx | 1 | features/providers `editor` | M |
| renderer/components/settings/provider-model-visibility.test.tsx | 3 | features/providers `visibility` | M |
| renderer/components/settings/providers-catalog-update.test.tsx | 4 | features/providers `catalog_update` | M |
| renderer/components/settings/providers-settings.test.tsx | 5 | features/providers `page` | M + G |
| renderer/components/spending/spending-limit-notice.test.tsx | 2 | features/models `spending_notice` | G |
| renderer/components/thinking-control.test.tsx | 5 | features/models `thinking` | M + G |
| renderer/components/usage-data.test.tsx | 12 | usage view (later) | M |
| renderer/lib/codex-auth-session.test.ts, codex-auth-view-state.test.ts, codex-provider-cache.test.ts | 24 | features/providers `codex_card` | M |
| renderer/lib/google-provider-migration.test.ts | 7 | aiden-providers `migration` | U |
| renderer/lib/model-details.test.ts, model-display.test.ts, model-picker-data.test.ts | 35 | `prefs::model_picker` | U |
| renderer/lib/pi-provider-display.test.ts | 8 | `prefs::display` | U |
| renderer/lib/provider-catalog-revalidation.test.ts | 2 | aiden-providers `revalidation` (hourly tick) | U |
| renderer/lib/slow-model-load.test.ts | 4 | features/models | U |
| renderer/lib/use-model-selection.test.ts | 9 | `prefs::selection` | U |
| renderer/shared/{anthropic,codex,google,provider}-thinking.test.ts | 15 | `prefs::thinking` | U |
| renderer/shared/gemini-usage-scope.test.ts | 3 | `prefs::google` | U |
| renderer/shared/model-preferences.test.ts | 6 | `prefs::model_preferences` | U |
| renderer/shared/provider-deployment.test.ts | 4 | `prefs::deployment` | U |
| renderer/shared/spending.test.ts, usage-limits.test.ts | 10 | `prefs::limits` | U |

Playwright specs (8) → Rune scripted UI tests (`--script` headless runs with offscreen snapshots): `providers-settings`, `custom-model-options`, `model-call-retry`, `onboarding-lmstudio`, `provider-artwork`, `provider-failure-actions`, `settings-model-picker`, `usage-limit-wait`.

**New Rust-only goldens with no TS twin (needed because pi-ai's own tests are not in the app):** per protocol, recorded SSE transcripts → expected `AssistantMessageEvent` sequences and final `AssistantMessage` JSON, generated once by running the pinned JS pi-ai against the same byte streams (`rust/tools/pi-golden` Node script, dev-only). Seed with `main/services/fixtures/{openai-responses,gemini}/*.json` and the OpenRouter recording server (`openrouter-recording-test-support.ts`). Cover: text, thinking (with signatures and redaction), parallel tool calls with partial JSON, usage/cost, `length` stop, HTTP 4xx/5xx/429 bodies, mid-stream disconnect, abort. These are the parity proof for the protocol layer.

---

## 5. v0.1 cut

Goal (shared): launch → sidebar of existing chats → open chat → send to a real provider → streamed reply with tool calls and approvals → settings basics. For this area that means:

1. **Read existing credentials unchanged**: `ElectronSafeStorageCipher`, `PiCredentialStore` (read/write), `LegacyKeyMap` (read + legacy migration), Linux fail-closed. A profile used by Electron Aiden keeps working in both apps.
2. **Catalog**: bundled pi-ai 1.6.0 provider data; `pi-provider-models.json` restore (no network at launch is acceptable for v0.1 only if the pi.dev overlay refresh is included as below); pi.dev overlay refresh at launch + hourly tick with the 4 h freshness window (it is the AGENTS.md-sanctioned automatic fetch and keeps model lists identical to Electron).
3. **Protocols**: `anthropic-messages`, `openai-responses`, `openai-completions` with streaming text, thinking, tool calls, usage/cost, abort, error bodies. This covers Anthropic (API key **and** existing Claude OAuth tokens with refresh), OpenAI, Concentrate, OpenRouter, xAI, DeepSeek, Groq, Vercel AI Gateway, OpenCode/OpenCode Go, Z.ai, Kimi, every custom endpoint, LM Studio and Ollama.
4. **Runtime resolution**: native + custom branches of `resolveModelRuntimeWith`; prompt-cache breakpoints (agent-runtime spec); provider failure classification + copy.
5. **Settings → Providers basics**: page heading, Your connections (built-in rows + custom rows with Manage/Remove), empty state, Connect AI chooser (all three methods), API-key dialog (OpenAI/Anthropic onboarding validation), generic Pi API-key setup for other built-ins (`api_key` prompt `secret` → Save key), Local dialog (LM Studio/Ollama check for models), remove confirm. Advanced disclosure shows "Add custom endpoint" and "Update model catalogs" (manual models.dev refresh on click only) in v0.1; the chat-title and Apple Foundation Models rows are hidden and the summary copy stays verbatim (master plan D27).
6. **Composer**: model trigger, popover list view (Other models list, search, Recent, pins, detail card) and thinking control — identical UX. The Agent Slider view is owned by the transcript/composer spec; if it is not in v0.1 the popover opens straight on the list, which is a documented deviation for that spec to resolve, not this one.
7. **Model preferences**: thinking preferences per provider/model, hidden models, recent/pinned models (settings.json fields, read/write compatible).

Ported tests in v0.1 (32 files): `provider-registry`, `model-runtime-core`, `generation-runtime`, `models`, `onboarding-provider-validation`, `pi-credential-store-core`, `pi-credential-store`, `secret-map-core`, `secrets`, `secure-storage-core`, `provider-registry-legacy-migration-core`, `legacy-pi-credential-migration-core`, `pi-remote-catalog`, `pi-provider-contract`, `provider-list-core`, `provider-model-info-core`, `provider-failure`, `custom-model-options` (main), `chat-thinking-level-reconcile`, `anthropic-thinking`, `codex-thinking`, `google-thinking`, `provider-thinking`, `model-preferences`, `model-picker-data`, `pi-provider-display`, `provider-catalog-revalidation`, `use-model-selection`, `thinking-control`, `model-picker`, `agent-model-popover` (list-view cases), `providers-settings`; plus the protocol goldens for the three APIs.

### Later milestones (explicit)

- **v0.2**: ChatGPT / Codex (`openai-codex-responses` SSE, Codex card, browser + device-code sign-in, `needsAttention`), interactive OAuth sign-in for Anthropic and other Pi OAuth providers (coordinator machine, callback server, device code), Google Gemini protocol + Gemini usage scope, usage-limit wait (`aiden-limits::usage_limit`, wait row, Retry now, `usage-limits.json`), model call retry, custom provider editor (base URL, discovery, manual models, effort control, sampling per level, visibility, artwork), Tailscale endpoint template, provider key sharing.
- **v0.3**: spending limits (ledger v2, notices, Allow more, routine caps, Remote projection), usage store + Usage view, models.dev manual cache and hover details' list price/knowledge fields, Apple Foundation Models helper (chat titles), chat title provider setting, Antigravity ACP provider, remaining Pi providers needing other APIs (Bedrock Converse, Vertex, Azure Responses, Mistral Conversations, GitHub Copilot OAuth + headers, Cloudflare), Codex websocket transport, deferred responses, image-generation keys (`aiden-internal:` slots, image spec), classifier APIs, Bot pinned auth / Bot authority fences (Bots spec).

During v0.1 the chooser lists only providers whose API is ported; others are hidden rather than shown with different behavior (documented deviation, removed in v0.3).

---

## 6. Risks and open questions

Risks

1. **Porting pi-ai is the critical path.** About 7 k lines of JS across the five protocols plus OAuth, shaped around vendor SDKs (`@anthropic-ai/sdk`, `openai`, `@google/genai`) whose retry, header and error behavior must be reproduced over plain HTTP. Mitigation: pure builder/parser split plus goldens generated from the pinned JS, and porting only three APIs for v0.1.
2. **Pi version drift.** Desktop bumps Pi with `npm run pi-upgrade:advance`; the Rust port must pin the same version (catalog data, generation timestamp `AIDEN_PI_CATALOG_GENERATED_AT`, user agent) or the pi.dev overlay rejects or diverges. Needs a `rust/scripts/sync-pi-catalog` step in the Pi upgrade flow and a CI check that the Rust pin equals `package.json`.
3. **Keychain access prompt.** The Electron "Safe Storage" item's ACL trusts the Electron binary; the first read from the Rust binary will show a macOS Keychain prompt (and every launch if the user does not choose Always Allow, or the binary's signature changes in dev builds). Linux Secret Service attribute schemas used by Chromium may not match `rune::credentials` service-name lookup.
4. **Rune checkout mismatch.** The pin is rev `15041b21…`, but the only local checkout is `~/.cargo/git/checkouts/rune-c9b805e9ed8a3730/0d2cad2` (HEAD `0d2cad27…`) and the git db lacks `15041b21`. The APIs cited above were checked against `0d2cad27`; re-verify after the first `cargo fetch` at the pin.
5. **`rune::credentials` maturity**: its docs say the macOS/Linux backends have been unit-tested behind seams but not exercised against a live Keychain or Secret Service daemon.
6. **Sync HTTP and cancellation**: ureq has no mid-read cancel; abort latency is bounded by `timeout_per_read`. Pick a value (≈1 s poll with a liveness check, as opencode-kit does) so Stop feels instant without breaking slow first tokens.
7. **Two apps on one profile**: concurrent writers to `pi-provider-credentials.json`, `provider-keys.json`, `spending.json` across Electron and Rust processes. TS uses in-process locks only; the Rust port should add an advisory file lock, or document "one app at a time".
8. **Prompt-cache and session attribution wrappers** (`withPromptCacheBreakpoints`, `withOpenCodeSessionAttribution`, `withoutMessageThreads`) sit between this area and agent-runtime; a missed wrapper silently changes cost and cache hit rate.

Open questions (owner)

1. Credential storage for the Rust app: keep Electron `safeStorage` compatibility indefinitely (shared profile, switch back freely), or migrate once to a Rust-owned key in `rune::credentials` (one prompt, no Electron rollback)? This spec assumes compatibility for v0.1.
2. Exact Electron Safe Storage service/account names for Aiden's packaged and dev builds (expected "{productName} Safe Storage"; confirm on a machine with the packaged app, without logging values).
3. Should v0.1 include ChatGPT / Codex sign-in, given it is the "I have an account" default path? It adds a fourth protocol and the OAuth machinery; this spec puts it in v0.2.
4. During v0.1, hide unported providers in the chooser (spec default), or list them with an "Available in a later release" state (a visible UX change)?
5. Should `aiden serve` (CLI) move to the Rust `aiden-providers` crate in the same milestone, or stay on TS until the desktop port is at parity?
6. Golden generation needs the pinned JS pi-ai at dev time (Node). Acceptable as a dev-only tool, or should goldens be hand-authored?
