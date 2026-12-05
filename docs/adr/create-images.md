# ADR: Create Images on Pi Image Models

- **Status:** Accepted; CI-1 and library/auto-save shipped (PRs [#382](https://github.com/sambitcreate/aiden-agent/pull/382), [#383](https://github.com/sambitcreate/aiden-agent/pull/383), [#443](https://github.com/sambitcreate/aiden-agent/pull/443), [#689](https://github.com/sambitcreate/aiden-agent/pull/689)); remains behind `AIDEN_EXPERIMENTAL_CREATE_IMAGES=1` (default off).
- **Depends on:** [Studio Foundation ADR](studio-foundation.md) (`createImages` flag, `/images` lazy route, `renderer/canvas/` kit, `main/services/studio-assets/` store, `aiden-asset:` document-bound grants).
- **Roadmap:** [Create Images rebuild plan](../plans/design-studio-create-images-rebuild-plan.md).

---

## 1. Provider layer (`ImageGenerationPort`)

- Lives in `main/services/create-images/image-port.ts`, with Electron-free types in `renderer/shared/images/port.ts`.
- Production binds the dedicated image-generation registry (`imageGeneration.models` in `main/services/create-images/main.ts`, `aiden-internal:image-gen:*` credential namespace — never chat/workspace keys, never calling `models.refresh()`).
- **Preflight before claim:** `preflight(request)` validates model availability (rejecting `openrouter/auto*`), reference support, reference limits (`maxReferences`, ≤ 4, 8 MiB / 40 MP via `resolvePiModelImageInputs`), and reserves worst-case asset-store room (4 images / 8 MiB across active runs) before claiming the ledger request. Its `send(claim)` callback commits the ledger claim immediately before provider dispatch, after Pi resolves the credential.
- **Validation & truncation:** Shared `parseGeneratedImages()` (`main/services/pi-model-image-output.ts`, shared with chat `generate_image`) drops non-PNG/JPEG/WebP items before the 4-image cap. More than 4 valid images keep the first 4 and flag the attempt `truncated` rather than failing a paid call.
- **Usage:** Every provider call records one `usageStore` entry with source `"create-images"` (`completed` / `failed` / `cancelled`), carrying no prompts or file paths.
- **Testing:** No product mock branches. Unit tests inject a fake provider via `createModels().setProvider(...)`; E2E redirects `https://openrouter.ai` to a loopback server in `tests/e2e/electron-test-bootstrap.cjs`.

## 2. Consent and billing safety (main-enforced)

Create Images runs are user-initiated UI actions, separate from chat `beforeToolCall` approvals:

- **`prepare-run`** loads the saved workflow at `workflowRevision` (rejecting stale revisions), validates reference support/counts/bytes/pixels and active-run cap (max 4 active runs across all workflows), and stores a single-use, document-bound `consentId` in memory (5-minute TTL). Sends nothing to providers.
- **`start-run`** consumes `consentId`, re-checks expiry, document owner, revision, plan digest, and model availability, and creates the run with `request_limit = totalRequests`. The port wrapper increments `runs.requests_sent` and refuses if `request_limit` would be exceeded.
- **No automatic paid retry or fallback:** Passes `maxRetries: 0`; never substitutes another model. "Retry failed" requires a new `prepare-run` + consent.
- **Run from here:** Uses latest succeeded upstream outputs; refuses with "Run upstream first" rather than silently adding paid requests.
- **Cancel & Quit:**
  - Queued attempts cancel without sending; running attempts abort via `AbortSignal` and retain `submitted_at` ("may have been billed").
  - If a provider settles successfully before abort takes effect, paid images are **kept** (`succeeded`, `cancel_requested=1`).
  - `cancel-run` accepts any Aiden renderer document (stopping can only reduce spend).
  - `shutdownAndQuit` aborts active runs (`app-quit`), waits up to 1.5 s for provider cancels and up to 3 s for pending auto-saves (within main's 5 s quit budget), and shows an honest quit confirmation when requests are in flight.

## 3. Persistence

### Workflow documents (`<userData>/create-images/workflows/`)

- `<id>.json` (`schemaVersion: 1`, max 2 MiB, no outputs/base64) + `index.json`, written with `writeJsonAtomic`.
- Per-workflow promise-chain serialization with optimistic concurrency (`baseRevision` → `conflict`). Renderer autosaves with 800 ms debounce, flushing on route leave and before `prepare-run`.

### Run ledger (`<userData>/create-images/runs-v1.sqlite`)

- Opened during startup reconciliation (`journal_mode=WAL`, `synchronous=NORMAL`, `user_version=1`, file-safety checks). Additive open ensures `attempts.prompt` and `exports (asset_id, path, exported_at)` exist without bumping `user_version`.
- One row per node attempt (O(1) prepared `INSERT`/`UPDATE`, `submitted_at` committed before provider dispatch).
- **Restart:** Sweeps `queued`/`running` attempts and runs to `interrupted`; never resubmits.
- **Retention:** Keeps 100 newest runs plus each surviving workflow node's latest succeeded output (ordered by attempt id). Reconciles `images-*` holds against the asset store on open; corrupt ledger is quarantined and recreated.
- **Prompts:** Stored in `attempts.prompt` for local history/search only; deleted with retention/workflow delete; never sent to usage, analytics, logs, or filenames.

### Auto-save & exports

- Every succeeded output is auto-saved in the background to `<Pictures>/Aiden/Create Images/<YYYY-MM-DD>/<HHMMSS> <workflow title> <sha8>.<ext>` via a hidden `.aiden-<uuid>.tmp` staging file + hard-link (or exclusive create fallback), keeping names under Linux's 255-byte limit.
- `exports` records `asset_id → path`. Failures log error code only (never path/title) and never fail the run.
- Tests never touch real `~/Pictures`: `CreateImagesRuntime` only writes outside `userData` when given `saveRoot`, and E2E isolates Electron's `pictures` path inside the test fixture home.

## 4. Scheduler, progress, IPC, and renderer

- **`scheduler-core.ts` (pure):** Topological ready-set dispatch; local nodes (`prompt`, `image-input`, `output`) resolve inline; `generate-image` runs under `settings.concurrency` (default 2, max 4; CI-1 caps 1 request per node and ≤ 4 requests per run). Branch failure skips only descendants.
- **Progress delivery:** Single `imageWorkflows:run-changed` full snapshot notification throttled at 250 ms (`createThrottledTrigger`) with immediate `flush()` on terminal transitions and monotonic snapshot `version`. No derived projection cache.
- **IPC (14 invoke + 1 notify, `main/handlers/create-images/`, `renderer/lib/create-images-ipc.ts`):** `list`, `create`, `get`, `save`, `mutate`, `list-models`, `import-image`, `prepare-run`, `start-run`, `cancel-run`, `get-run`, `list-runs`, `gallery` (newest-first, ≤ `GALLERY_MAX_ITEMS`, `thumb-512` grants, opaque `saveFolderLabel`), `image-action` (`view`, `save-as`, `copy`, `reveal`, `drag`, `save-all`, `reveal-saved`, `reveal-folder` — all authorized by asset id against the ledger/holds; no absolute paths cross IPC).
- **Renderer (`renderer/images/`, lazy route only):** Workflows / All Images tabs (`?view=images`), day-sectioned gallery with search/workflow/model filters and keyboard grid navigation (`library-core.ts`), workflow canvas editor composing `<StudioCanvas>`, consent sheet, run panel.
