# ADR: Studio Foundation

- **Status:** Accepted and shipped (PRs [#375](https://github.com/sambitcreate/aiden-agent/pull/375), [#376](https://github.com/sambitcreate/aiden-agent/pull/376)).
- **Updated:** 2026-11-28 (Design Studio retired 2026-10-31 in favor of [Design Mode](../design-mode.md); shared foundation serves **Create Images** and **Design Mode**).
- **Related:** [Create Images ADR](create-images.md), [Design Mode](../design-mode.md).

This ADR records the shared architectural invariants owned by the Studio Foundation: feature flags, hidden feature-chat classification, the content-addressed studio asset store (`aiden-asset:`), and the shared React Flow canvas kit.

---

## 1. Feature flags (`main/services/studio/feature-flags.ts`)

- Electron-free, injectable environment parsers:
  - `CREATE_IMAGES_FEATURE_FLAG = "AIDEN_EXPERIMENTAL_CREATE_IMAGES"` (default **off**; enabled only by `"1"` or `"true"`, case-insensitive).
  - `DESIGN_MODE_KILL_SWITCH = "AIDEN_DESIGN_MODE"` (default **on**; disabled by `"0"`, `"false"`, `"off"`, `"no"`).
  - `studioAssetsEnabled(env)` returns `true` when Create Images (or any studio asset consumer) is enabled.
- `appHandlers.getInfo()` exposes capabilities to the renderer, parsed fail-closed in `renderer/lib/app-capabilities.tsx`.
- With `AIDEN_EXPERIMENTAL_CREATE_IMAGES` off, `/images` redirects to `/`, the Images nav row and `images.open` command are omitted (via `paletteCommands(capabilities)` in `renderer/lib/command-system-core.ts`), and no `studio-assets/` directory or SQLite database is created.

## 2. Hidden feature chats (`renderer/shared/chat-visibility.ts`)

Electron-free module (bundled by both desktop and CLI):

```ts
export type ChatOwnerV1 = { kind: "design-project"; projectId: string };
export type ChatSurface = "regular" | "assistant" | "bot" | "feature" | "ephemeral";
export function chatSurface(chat: {
  workspaceId?: string;
  botId?: string;
  owner?: ChatOwnerV1;
  ephemeral?: boolean;
}): ChatSurface;
export function isUserVisibleChat(chat): boolean; // chatSurface(chat) === "regular"
```

- **Precedence:** `owner` → `"feature"`, then `botId` → `"bot"`, then the Assistant workspace → `"assistant"`, then `ephemeral === true` → `"ephemeral"`, else `"regular"`.
- **Allow-list admission:** Every projection admits surfaces explicitly so any `owner` kind is hidden by default across sidebar lists, search, `/chat-summaries`, Remote per-chat routes (`404`), Remote progress (`404`), forks, `/btw`, and empty-chat sweeps.
- **Fail-closed store validation:** `chatStore.create` rejects `owner` + `botId`; `isValidMeta` rejects malformed `owner`; public parsers (`parseChatCreate`, Remote create) cannot set `owner`. (`ChatOwnerV1` remains supported after Design Studio retirement so legacy developer `design-project` chats stay hidden.)
- **Critical invariant — `chatStore.list()` stays unfiltered:** Startup reconciliation (`reconcileChatScopedStores` in `main/services/startup-chat-reconciliation.ts`), `fork-summary-service-main.ts`, `empty-chat-migration-main.ts`, `bot-capability-services-main.ts`, and `bot-inbox-projection` must receive the full unfiltered chat list so background GC never deletes state belonging to hidden chats.

## 3. Studio asset store, `aiden-asset:` protocol, and grants

### Storage layout (`main/services/studio-assets/`)

Created lazily under `<userData>/studio-assets/` only when `studioAssetsEnabled()`:

```
assets-v1.sqlite               node:sqlite, WAL, synchronous=NORMAL, user_version=1, mode 0600
blobs/<id[0..2]>/<id>          immutable sha256 bytes, writeFileAtomic({ exclusive: true, mode: 0o600 })
thumbs/<id>-<edge>.png         regenerable cache, writeFileAtomic({ fsync: false })
```

- **Schema:** `assets (id, media_type, bytes, width, height, created_at, touched_at)` and `holds (holder, asset_id)` with holder keys `` `${kind}:${id}` `` (`images-workflow:<id>`, `images-run:<id>`, etc.).
- **Validation:** Magic-byte sniffing for PNG/JPEG/WebP, declared-MIME match, and shared dimension checks (`displayImageDimensions` / `validateDisplayImageDimensions`, max 16,384 px edge, 20 MP, no APNG).
- **Limits (`contract.ts`):** 32 MiB per asset, 10 GiB total store, 100,000 assets max.
- **GC model (holders, not ref-counts):** `collectGarbage()` deletes unheld rows whose `touched_at` is older than a 1-hour grace period in one synchronous `node:sqlite` transaction (preventing GC/`retain` interleaving), then unlinks blobs and thumbnails. Runs at startup, every 20 minutes while open, and before refusing a `put` for `quota`.
- **Corruption recovery:** Corrupt DBs or invalid `user_version` are quarantined as `assets-v1.sqlite.corrupt-<timestamp>` (mode 0600) and rebuilt via `recovery_pending`, re-indexing valid blobs into a `recovered` table that GC never collects. A newer `user_version > 1` fails `initialize()` as `unavailable` without touching the file.
- **Thumbnails:** `nativeImage` via `StudioAssetThumbnailer` (`256 | 512`). WebP or decode failures fall back to original bytes; decode failures are cached in memory (up to 512).

### Document-bound grants & protocol

- `StudioAssetGrants.issue(owner: RendererDocumentOwner, assetId, rendition)` returns `aiden-asset://grant/<43-char base64url token>`.
- Tokens are unguessable 256-bit capabilities bound to the issuing renderer document, deduped per `(document, assetId, rendition)`, revoked automatically on `owner.onInvalidated` (no TTL), capped at 8,192 with oldest-first eviction.
- `createStudioAssetRequestHandler`: `GET`/`HEAD` only (405 otherwise), exact `aiden-asset://grant/<token>` with no query/fragment (404 otherwise), unknown/revoked → 404, store error → 503, headers `cache-control: no-store`, `x-content-type-options: nosniff`, `content-disposition: inline`.
- **Custom scheme registration:** Consolidated into one `registerCustomSchemes()` call in `main/services/custom-schemes.ts` (handling `aiden-genui`, `aiden-design`, and conditionally `aiden-asset`).
- **Startup ordering invariant:** `installStudioAssetProtocol` (`studio-assets/startup-core.ts`) must install the protocol handler **before** `createMainWindow` because Chromium binds custom-scheme subresource loaders when the document commits; `startStudioAssets` opens the SQLite store during startup reconciliation. Requests before open get 404 (no grant); store failures get 503.
- **CSP:** `main-window.html` `img-src` includes `aiden-asset:` (inert when no handler/grant exists).

## 4. Shared canvas kit (`renderer/canvas/`)

- Built on pinned `@xyflow/react` (lazy-loaded only with `/images` or Design Mode so the main entry bundle stays within `scripts/check-renderer-bundle-budget.mjs`).
- Shared exports: `<StudioSurface>`, `<StudioCanvas>` (Select/Hand tools, Space-to-pan, zoom 10–400%, MiniMap, focusable `role="region"` with neutral focus ring), `<CanvasToolRail>`, `<CanvasZoomControls>`, `<CanvasNodeChrome>`, and `resolveCanvasKey` (`canvas-keymap-core.ts` — unmodified keys scoped to the canvas region, ignored in editable targets or IME).
- CSS tokens only (`--color-background`, `--color-separator`, `--color-list-selection`, `--focus-ring`), imported only by lazy routes.
