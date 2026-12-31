# Rust/Rune port spec: storage, config, profiles and data compatibility

> Revised 2026-12-05 by the plan review. Where this spec and the master plan disagree, the master plan wins; see its section 13 (Review dispositions).
> `spending.json` (D18) and `tool-approval-rules.json` (D22) are written in v0.1 and are in the master plan's write allowlist (4.7); they are no longer "untouched". Keychain service and account names derive from the profile `appName` (D3).

Role: planner-storage. Status: draft for the v0.1 plan. Scope: everything Aiden keeps on disk, how
the Electron app reads and writes it, and what the Rust port must do so a person can quit one app,
open the other, and find the same chats, settings, keys and memory.

The hard requirement is bidirectional compatibility. The Rust app reads and writes the existing
Aiden profile in place. Nothing is imported into a new database, nothing the Electron app owns is
deleted, and every file the Rust app writes must load in the Electron app without a migration,
a quarantine or a "changed outside the app" rejection.

This differs from the reference port. `opencode-rune` replaced the Electron files with one
SQLite database and imports-then-deletes the legacy files
(`/Users/sambitbiswas/projects/opp/opencode-rune/crates/opencode-storage/src/native/import/mod.rs:1-5`).
Aiden cannot do that: both apps stay live on one profile.

## 1. Inventory

### 1.1 Where the data lives

| Root | Path | Owner | Source |
| --- | --- | --- | --- |
| Profile (userData) | `<appData>/<appName>`; `appName` is `Aiden Agent` (production) or `Aiden Agent Dev` (development) | Machine-local state, secrets, chats | `main/runtime-profile-core.ts:57-84` |
| appData | macOS `~/Library/Application Support`; Linux `$XDG_CONFIG_HOME` else `~/.config`; Windows `%APPDATA%` | Electron `app.getPath("appData")` | `main/runtime-profile.ts:21-29` |
| Session data | Same as userData | Chromium | `main/runtime-profile-core.ts:79` |
| Logs | `<userData>/logs` | Diagnostics | `main/runtime-profile-core.ts:80` |
| Crash dumps | `<userData>/Crashpad` | Crashpad | `main/runtime-profile-core.ts:81` |
| Portable config | `$AIDEN_CONFIG_DIR` (must be absolute) else `~/.aiden` (production) or `~/.aiden-dev` (development) | Hand-editable, user-owned | `main/runtime-profile-core.ts:39-54`, `main/services/aiden-config-dir.ts:26-38` |
| Shared memory | `<configDir>/memory/memory-v1.sqlite` | Shared with the `aiden serve` CLI | `main/services/memory-store-main.ts:15-35` |
| CLI agent dir | `~/.aiden/agent` (or `AIDEN_CODING_AGENT_DIR`) | `packages/cli` only; out of scope here | `packages/cli/src/cli.ts:10` |

Profile resolution rules (`main/runtime-profile-core.ts:30-84`):

- `AIDEN_RUNTIME_PROFILE` = `production` or `development`, else error with the exact message
  `AIDEN_RUNTIME_PROFILE must be "production" or "development"; received <json>.`. Absent: packaged
  builds are production, unpackaged are development.
- `--user-data-dir` overrides userData; empty is an error, relative is an error.
- `AIDEN_CONFIG_DIR` overrides the config dir; relative is an error. `path.resolve` drops a
  trailing separator.
- `globalShortcutsEnabled` = production, or `AIDEN_DEV_GLOBAL_SHORTCUTS=1`. `updatesEnabled` =
  production.
- Bootstrap creates userData, sessionData, logs, Crashpad and configDir with mode `0700`, then
  exports `AIDEN_RUNTIME_PROFILE` and `AIDEN_CONFIG_DIR` to child processes
  (`main/runtime-profile.ts:31-49`).

Host capabilities are a pure function of platform and arch (`main/services/host-platform-capabilities.ts:58-87`).
Settings may narrow them, never widen them. Bot computers are listed there as Apple-silicon only, but
the 2026-12-04 decision made Bot computers Linux-only. Treat the TS function as the source of truth
for v0.1 and pick up any later change from it.

### 1.2 Profile entries the port must know about

Measured from a real production profile (names only) and `STORAGE_PROFILE_LAYOUT`
(`main/services/storage-profile-inventory.ts:11-60`). "v0.1" marks entries the Rust app reads or
writes in v0.1. Everything else must be left byte-for-byte untouched.

| Entry | Format | Writer (TS) | v0.1 |
| --- | --- | --- | --- |
| `chats/index.json` | Compact JSON array of `ChatMeta`, sorted by `updatedAt` desc, mode 0600, no trailing newline | `chat-store-core.ts:511-545` | read + write |
| `chats/<id>.json` | Compact JSON `Chat`, mode 0600, no trailing newline (older files may be indented) | `chat-store-core.ts:1014-1041` | read + write |
| `chats/.chat-transaction.<id>.pending` | Body `1\n`, 0600, created `wx` | `chat-store-core.ts:573-597` | write + reconcile |
| `chats/images/<sha[0..2]>/<sha256>` | Raw image bytes, 0600, content-addressed; shard dirs 0700 | `chat-image-store.ts:1-9,79-82` | read + put |
| `chats/images/.sweep-needed` | Sweep marker | `chat-store-core.ts:135,1144` | leave alone |
| `chats/.<id>.json.<uuid>.corrupt`, `chats/.index.json.<uuid>.corrupt` | Quarantined bytes | `chat-store-core.ts:142-143,645-668,796-822` | write on corruption |
| `settings.json` | Pretty JSON `{ "settings": AppSettings, "analytics"?: … }` + `\n` | `portable-config-core.ts:1857-1866` | read + write |
| `config.json` (local) | Pretty JSON `{ workspaces, seeded, aidenDirMigratedAt?, webSearchProfileKind? }` + `\n`, 0600 | `portable-config-core.ts:1867-1883` | read + write |
| `config.json.pre-aiden-dir` | Legacy archive from the `~/.aiden` split | `portable-config-core.ts:161` | read only (later) |
| `provider-model-cache.json` | Pretty JSON `{ byProvider }` + `\n`, regenerable | `portable-config-core.ts:1884-1896` | read + write |
| `provider-keys.json` | Pretty JSON map id -> base64(safeStorage ciphertext), no trailing newline, 0600 | `secrets.ts:29-104` | read + write |
| `pi-provider-credentials.json` | `{ version: 1, entries: { id: { type, ciphertext } } }`, pretty | `pi-credential-store-core.ts:16-26,176,283` | read (v0.1 if OAuth providers are in scope) |
| `mcp-oauth.json` | safeStorage-bound | `portable-config-core.ts:16-17` | later |
| `chat-read-markers.json` | `{ version: 1, baselineAt, readThrough, readThroughSequence? }` | `chat-read-markers.ts:17-50,73` | read + write |
| `chat-triage.json` | `{ version: 1, chats: { id: { revision, updatedAt, pinnedAt?, doneAt?, snoozedUntil? } } }`, 0600, max 2 MiB | `chat-triage.ts:25-28,118-126` | read (writes later) |
| `main-window-state.json` | `{ version: 1, bounds, maximized, fullScreen }`, max 4 KiB, no rescue copy | `main-window-state.ts:8-14` | read + write |
| `usage.json` | Compact `UsageDatabase` | `usage-store.ts` | open question, see section 6 |
| `pi-compaction-sessions/<encoded cwd>/<ts>_<id>.jsonl` + `aiden-journal-index.json` | Pi SDK session JSONL, header `{type,version,id,timestamp,cwd,metadata}` with `metadata.kind = "aiden-chat-compaction-v1"` | `pi-compaction-session-store.ts:38-44` | read only (agent-runtime owns) |
| `subagent-runs*/`, `tool-output-spills{,-v2}.json`, `display-image-artifacts{,-v2}.json`, `generative-ui-artifacts{,-v2}.json` and each one's `*-blobs/`, `pi-runtime-effects-v1.sqlite` (was `pi-runtime-effects.json`), `chat-pull-requests/`, `chat-folders/`, `follow-through/`, `interrupted-waits.json`, `first-message-worktrees.json`, `bots*`, `memory/` (legacy), `spending.json`, `usage-limits.json`, `schedules.json`, `schedule-runs-v1.sqlite` (was `schedule-runs.json`), `approval-rules.json`, `aiden-remote-*.json`, `paired-hosts.json`, `workspace-artifacts/`, `worktrees/`, `worktree-snapshots/`, `voice-models/`, `dictation-history/`, … | Per-feature DataStores (about 80 instantiations: `grep -rn "new DataStore" main`) | Feature owners | untouched in v0.1 |
| `Cache/`, `Code Cache/`, `GPUCache/`, `Partitions/`, `Local Storage/`, `Session Storage/`, `Cookies`, `Local State`, `Preferences`, `Dawn*Cache`, `blob_storage`, … | Chromium | Electron | never touched |
| `SingletonLock`, `SingletonSocket`, `SingletonCookie` | Chromium process singleton symlinks | `main/index.ts:338` (`requestSingleInstanceLock`) | participate (section 3.7) |
| `.<file>.<sha256\|absent>.<uuidv4>.held` / `.previous`, `<file>.invalid-<iso>-<8hex>`, `<file>.conflict-<uuid>` | DataStore recovery and rescue copies | `data-store.ts:15-26,240-272,329-386` | write + recover |

Portable root (`~/.aiden`, `portable-config-core.ts:13-24,155-161,1186-1260`):

| Entry | Format | v0.1 |
| --- | --- | --- |
| `config.json` | Pretty JSON `PortableConfigShape { providers, providerIdAliases, mcpServers, skills, agentSlider? }` + `\n`, 0600, max 32 MiB, directory 0700 | read + write |
| `README.md` | Seeded once with `wx`; never overwritten | seed if absent (byte-identical text) |
| `skill/`, `skills/<name>/SKILL.md`, `scripts/` | Folder skills and scheduled scripts | read only (skills spec) |
| `memory/memory-v1.sqlite` (+ `-wal`, `-shm`) | SQLite WAL, FTS5 | read only in v0.1 |

### 1.3 Backend capabilities in this area

| Capability | TS source | Notes |
| --- | --- | --- |
| Runtime profile resolution and directory bootstrap | `main/runtime-profile-core.ts`, `main/runtime-profile.ts` | Must run before anything else opens a file. |
| Durable write primitives | `main/services/durable-fs.ts` | Stage sibling `.<name≤100 bytes>.<uuid>.tmp`, fsync, rename or exclusive hard link, fsync directory. |
| Safe reads | `main/services/regular-file-read.ts` | `O_RDONLY\|O_NOFOLLOW\|O_NONBLOCK`, refuse non-regular files (`EFTYPE`), size ceiling (`EFBIG`), optional single-link identity check (`EIDENTITY`). |
| Private directory and file hardening | `main/services/private-storage.ts:87-342` | 0700 directories, 0600 files, owner checks, symlink-hop validation for `~/.aiden`. |
| Generic JSON store (`DataStore<T>`) | `main/services/data-store.ts` | Load-once cache, serial mutation queue, rescue copies, protected publication (held/previous files), external-change rejection, reload on demand. |
| Chat store | `main/services/chat-store-core.ts` (2,478 lines) | Index + payload, per-chat locks, admission queue, exclusive maintenance, transactions, quarantine, legacy migrations, image externalization. |
| Chat image CAS | `main/services/chat-image-store.ts` | SHA-256 content addressing, exclusive publication, grace-window sweep. |
| Portable/local config split and migration | `main/services/portable-config-core.ts` (2,130 lines), `config-store-core.ts` (1,680 lines) | Four DataStores plus one-time `~/.aiden` split migration. |
| Portable config reload | `main/services/portable-config-watch-core.ts` | Re-read on window focus and wake; coalesced; notify only on real change. |
| Secure storage | `main/services/secure-storage*.ts`, `secrets.ts`, `secret-map-core.ts`, `pi-credential-store*.ts` | Electron `safeStorage` ciphertext; Linux requires a keyring backend. |
| Memory store | `main/services/memory-store.ts`, `memory-store-main.ts`, `memory-policy.ts`, `memory-shared.ts`, `memory-context.ts` | SQLite in the shared `~/.aiden/memory`, WAL, FTS5, migrations and legacy imports. |
| SQLite maintenance | `main/services/sqlite-reclamation.ts` | `auto_vacuum=INCREMENTAL` before the first table, `incremental_vacuum(128)` on open/close. |
| Durable jobs ledger | `main/services/durable-jobs/*` | `jobs-v1.sqlite`; "No production instance is constructed by this slice" (`durable-jobs/store.ts:60`). |
| Remote stream journal | `main/services/aiden-remote-stream-journal.ts` | Two DataStores (`aiden-remote-streams-v1.json` + `-live.json`); owned by the remote spec. |
| Sidebar side stores | `chat-triage.ts`, `chat-read-markers.ts` | Outside the chat payload so they never bump `summaryRevision`. |
| Migrations | `empty-chat-migration*.ts`, `pi-session-migration.ts`, `provider-config-migration-core.ts`, `provider-registry-legacy-migration-core.ts`, `legacy-pi-credential-migration*.ts`, `model-visibility-migration.ts`, in-read migrations in `chat-store-core.ts:848-1000` | See section 3.6. |
| Profile name | `main/services/profile.ts`, `profile-core.ts` | First read derives the name from `/usr/bin/id -F` (macOS) or the title-cased username and saves it to `settings.profileName`. |
| Storage usage page and cleanup | `main/services/storage-usage*.ts`, `renderer/components/settings/storage-settings.tsx`, `renderer/shared/storage.ts`, `docs/storage.md` | Settings → Storage. |

### 1.4 User-facing surfaces

Most of this area is invisible. The visible surfaces are:

1. **Settings → Storage** (`renderer/components/settings/storage-settings.tsx`, 679 lines; contract in section 2.2). Later milestone.
2. **First-run and secure-storage errors**: `Secure storage is unavailable. Start or unlock GNOME Keyring, KWallet, or another Secret Service provider, then restart Aiden.` (Linux) and `Secure storage is unavailable on this system.` (`secure-storage-core.ts:27-31`), and the save-key error `<message> Cannot save the API key.` (`secrets.ts:131,226`).
3. **Profile name** validation copy: `Enter the name you want shown on your profile.` and `Profile names can be up to 80 characters.` (`profile-core.ts:9-14`).
4. **Portable config README** shown to people who open `~/.aiden` (`portable-config-core.ts:1186-1260`).
5. **Hand edits picked up on focus**: editing `~/.aiden/config.json` while Aiden runs updates providers, MCP servers, skills and the Agent Slider on the next window focus without a restart. A JSON typo keeps the last good config in memory and writes nothing back until the person changes those settings in the UI.
6. **Degraded data stays visible and silent**: a torn chat file is set aside and the chat disappears from the list; a missing image keeps its placeholder; both are reported only to the diagnostics journal (`chat-store.ts:13-34`).

## 2. Exact UX contract

### 2.1 Behavior that must be identical in every milestone

These are behaviors, not pixels, but people notice them.

| Behavior | Contract | Source |
| --- | --- | --- |
| Chat list order | Index rows sorted by `updatedAt` descending; ties keep the order of the array before sorting (JS `Array.prototype.sort` is stable). | `chat-store-core.ts:518` |
| Sidebar preview | Last user or assistant message whose JS-trimmed content is non-empty, cut to 500 Unicode code points (`Array.from(...).slice(0,500)`), at most 2,000 UTF-8 bytes. | `chat-store-core.ts:1243-1270,74-75,452-454` |
| Unread and failed markers | `lastAssistantAt`, `lastAssistantSequence`, `lastAssistantMessageId`, `lastAssistantFailed` derive from the newest assistant message with visible output or a failed turn. | `chat-store-core.ts:1249-1283` |
| Default title | `DEFAULT_CHAT_TITLE` from `chat-title-policy.ts`, used when `input.title` trims to empty. | `chat-store-core.ts:1686` |
| Unknown workspace | A missing `workspaceId` reads as `"default"`. | `chat-store-core.ts:72,1274` |
| Damaged lineage | A damaged `forkedFrom` or `startedBy` is dropped, never the transcript; `ephemeral`/`designMode` other than literal `true` read as absent; an unknown `thinkingLevel` is dropped. | `chat-store-core.ts:864-919` |
| Corrupt chat | Unparseable bytes are moved to `.<id>.json.<uuid>.corrupt`, the row leaves the list, `chat-degraded`/`corrupt-data` goes to the diagnostics journal. No dialog. | `chat-store-core.ts:796-822`, `chat-store.ts:24-33` |
| Missing image | The attachment keeps `sha256` and no `data`; reported once per hash per process as `chat-degraded`/`not-found`. | `chat-store-core.ts:1086-1112`, `chat-store.ts:13-23` |
| Hand-edited config typo | Loads defaults for reading, keeps a `.invalid-…` rescue copy only when a write happens, and rejects writes to the portable file (`Cannot overwrite a JSON file that does not parse.`). | `data-store.ts:96-117,240-272`, `portable-config-core.ts:1835-1856` |
| External change during save | `Cannot overwrite a JSON file that changed outside the app.` | `data-store.ts:96-101` |
| Unsafe future schema | `Cannot overwrite a JSON file whose schema is not safe for this app version.` | `data-store.ts:110-115` |
| Profile name first read | macOS: `id -F` (1 s timeout), normalized NFKC with control chars collapsed, max 80 code points; else title-cased account name split on `._-` and spaces and camelCase, fallback `Aiden User`; saved to `settings.profileName`. | `profile.ts:14-56`, `profile-core.ts:1-15` |
| Second launch | A second launch while Aiden runs shows the existing main window and exits; no dialog. | `main/index.ts:338,2615` |

Every error string above is user-visible through toasts and settings rows owned by other areas, so
the Rust error `Display` text must be the same characters, including the typographic apostrophes
where the TS source uses them.

### 2.2 Settings → Storage (later milestone, contract recorded now)

Layout and copy, from `renderer/components/settings/storage-settings.tsx` and
`renderer/shared/storage.ts`. Spacing and type use the shared settings `FieldSet`/`Field`
components (`docs/settings-design-system.md`); the Rune versions come from the settings and design
specs. Tokens below are Tailwind classes resolved through `renderer/styles.css`.

- First `FieldSet` titled `On this <Mac|computer>` (`localComputerNoun(platform)`, line 369; `renderer/shared/computer-noun.ts:14-16`) with a small
  filled button: spinner `Loader2` with `motion-safe:animate-spin` and `Measuring…` while scanning,
  else `RefreshCw` and `Measure again` (lines 369-381).
- Body `p-4` (line 383): total in `text-heading1 font-semibold tabular-nums text-primary`, or `—`
  when unknown, followed by `used by Aiden` in `text-small text-secondary` with `gap-3`
  baseline alignment (lines 384-389).
- Caption `mt-0.5 text-small text-secondary`: `Measuring how much disk Aiden uses…`,
  `Not measured yet.`, the scan error or `Aiden could not measure local storage.`; before a report,
  `Checking how much disk Aiden uses…` (lines 40-42, 390-393).
- Category bar `mt-4` (`StorageBar`), outcome line `mt-3` with `role="status"`, load failure
  `Aiden could not measure local storage. Nothing was changed.` (lines 394-408).
- `What’s using space`: one `Field` per used category, a `size-2.5` round swatch with `gap-3`,
  an `InfoHint` with the category description, and size plus action (lines 414-435).
- `Largest worktrees` with `Remove…`; `Largest chats` with hint `Chats are deleted one at a time,
  and only when you ask.` and `Delete…`; empty state `Nothing to list yet` /
  `Worktrees and chats appear here once Aiden has some, largest first.` (lines 443-507).
- Kept rows: gray `Kept` badge and the reason from `STORAGE_PROTECTION_COPY`
  (`renderer/shared/storage.ts:136-147`), plus `Used today`/`Used yesterday`/`No recorded use`/
  `Used recently` (lines 50-62).
- Dialog titles: `Remove this worktree?`, `Remove unused worktrees?`, `Delete this chat?`,
  `Clear logs and diagnostics?`, `Clear browser cache?`, `Nothing to clear`; confirm labels
  `Removing…`, `Clear logs`, `Clear cache`, `Close`; `Unused for` select `w-40` with 7/14/30/90 days,
  default 14 (lines 519-637).
- Outcomes: `Freed <size>.`, `No measurable space was freed.`, `Aiden kept <label>: <reason>.`,
  `Nothing was removed.`, toast `Aiden could not work out what would be removed.`, and
  `Aiden could not finish cleaning up. The sizes below show what is left.` (lines 224-288).
- Byte formatting is decimal: `0 KB` for non-positive, `<n> B` under 1,000, rounded KB under 1 MB,
  MB with one decimal under 100 MB and whole above, GB with two decimals
  (`renderer/shared/storage.ts:443-452`). JS `toFixed` rounds half up on the exact binary value,
  which differs from Rust `{:.1}` on exact ties (1,250,000 bytes is `1.3 MB` in JS). Port it as
  `aiden_json::js::to_fixed` and golden-test the ties.
- Scan, cache, protection and cleanup semantics: `docs/storage.md`, unchanged.

Keyboard and focus for this page follow the settings spec: the refresh button keeps focus after
a scan (`refreshRef`, line 371), and a cancelled review stays closed (storage-settings test).

### 2.3 Visible surfaces in v0.1

v0.1 has no storage-owned screen. What v0.1 must reproduce exactly is data behavior that the
sidebar, transcript and settings surfaces display: list order, preview, unread and failed state,
titles, workspace grouping input, image attachments, settings values, provider key presence, and
the error strings above. Any Rust-only state that the Electron app has no UI for (for example
"profile in use by the other app") must not add UI; section 3.7 makes the second launch behave
like Electron's.

## 3. Rust design

### 3.1 Crates

All crates live in `rust/crates/`, are headless, carry `#![forbid(unsafe_code)]`, depend on no
`rune*` crate, and are usable by a future Rust `aiden serve`. This mirrors opencode-rune's layering
rule that `opencode-kernel`, `opencode-runtime` and `opencode-search` stay free of UI and storage
deps (`opencode-rune/ARCHITECTURE.md:280-285`).

| Crate | Purpose | Ports |
| --- | --- | --- |
| `aiden-json` | JS-compatible JSON: parse to an order-preserving value, serialize byte-identically to `JSON.stringify` (compact and 2-space pretty), JS string helpers. | Implicit `JSON.stringify` semantics everywhere; `bounded-json.ts`, `json-representation.ts`, `main/shared/guards.ts` |
| `aiden-profile` | Runtime profile, platform paths, host capabilities, profile lock and Chromium process-singleton interop. | `runtime-profile-core.ts`, `runtime-profile.ts`, `aiden-config-dir.ts`, `host-platform-capabilities.ts`, single-instance part of `main/index.ts` |
| `aiden-fs` | Durable writes, safe reads, private-storage hardening, and the generic `DataStore<T>`. | `durable-fs.ts`, `regular-file-read.ts`, `private-storage.ts`, `data-store.ts`, `serial-queue.ts` |
| `aiden-chats` | Chat store, image CAS, triage, read markers, summary revisions, in-read migrations. | `chat-store-core.ts`, `chat-image-store.ts`, `chat-summary-revision.ts`, `stored-message-fields.ts`, `chat-triage.ts`, `chat-read-markers.ts`, `empty-chat-migration*.ts` (later) |
| `aiden-config` | Portable/local split, settings, workspaces, model cache, normalization, reload watcher, credential snapshot bracket, README seed, migrations. | `portable-config-core.ts`, `portable-config-watch-core.ts`, `portable-credential-snapshot.ts`, `config-store-core.ts`, `profile.ts`, `profile-core.ts`, `main-window-state*.ts` |
| `aiden-secure-storage` | Electron `safeStorage` codec, OS key retrieval, provider key map with bindings, Pi credential document. | `secure-storage*.ts`, `secrets.ts`, `secret-map-core.ts`, `pi-credential-store*.ts`, `provider-credential-rotation-core.ts` (binding string only) |
| `aiden-memory` | SQLite memory store (read-only in v0.1), policy, context projection. | `memory-store.ts`, `memory-store-main.ts`, `memory-policy.ts`, `memory-shared.ts`, `memory-context.ts`, `sqlite-reclamation.ts` |
| `aiden-storage-usage` (later) | Profile scan, categories, protection rules, cleanup planning. | `storage-usage*.ts`, `storage-profile-inventory.ts`, `renderer/shared/storage.ts` |
| `aiden-durable-jobs` (later) | `jobs-v1.sqlite` ledger. | `durable-jobs/*` |

The providers planner owns provider semantics; this spec owns the on-disk codec they call
(`aiden-secure-storage`). The agent-runtime planner owns Pi journals; this spec owns the chat JSON
they sync from.

Workspace dependencies (add to `rust/Cargo.toml` `[workspace.dependencies]`; claim the file in the
status log first):

```toml
serde = { version = "1", features = ["derive"] }
serde_json = { version = "1", features = ["preserve_order"] }   # same as opencode-rune/Cargo.toml:95
indexmap = "2"
ryu-js = "1"            # ECMAScript Number::toString for f64
uuid = { version = "1", features = ["v4"] }
sha2 = "0.10"
base64 = "0.22"
rusqlite = { version = "0.41", default-features = false, features = ["bundled"] }  # bundled build has FTS5 and JSON1; opencode pins 0.41
rustix = { version = "1", features = ["fs", "process"] }   # O_NOFOLLOW/O_NONBLOCK opens, flock, getuid without unsafe
aes = "0.8"
cbc = { version = "0.1", features = ["alloc"] }
pbkdf2 = "0.12"
hmac = "0.12"
sha1 = "0.10"
zeroize = "1"
thiserror = "2"
tempfile = "3"          # tests
[target.'cfg(target_os = "macos")'.dependencies]
security-framework = "3"   # opencode-rune browser-pane uses get_generic_password
[target.'cfg(target_os = "linux")'.dependencies]
secret-service = { version = "4", features = ["rt-tokio-crypto-rust"] }  # or zbus directly; decide with the providers planner
```

Check every version against the lockfile when the workspace is created; the list above only
records intent.

### 3.2 `aiden-json`: byte-compatible JSON

Many correctness checks in the TS code compare `JSON.stringify` output: index verification
(`chat-store-core.ts:705`), transaction reconciliation (`:1356`), the empty-chat migration
fingerprint `sha256(JSON.stringify(chat))` (`empty-chat-migration.ts:15`), the legacy summary
revision `rev_` + base64url(sha256(JSON.stringify({id, workspaceId, title, createdAt, updatedAt})))
(`chat-summary-revision.ts:13-24`), and the provider key binding
`JSON.stringify({id, kind, baseUrl, needsKey})` (`provider-credential-rotation-core.ts:41-48`,
`model-runtime.ts:70`). A binding that differs by one byte makes `getProviderKey` return null, so
the person's API key looks missing. Byte equality is therefore a correctness requirement.

Design:

- `JsValue` = `serde_json::Value` with `preserve_order` (IndexMap).
- `to_js_string(&JsValue) -> String` and `to_js_string_pretty` use a custom
  `serde_json::ser::Formatter` whose `write_f64` emits ECMAScript `Number::toString` via `ryu-js`
  (`1.0` prints `1`, `1e21` prints `1e+21`, `-0` prints `0`), non-finite numbers print `null`, and
  pretty output uses two spaces and `"key": value`. serde_json already escapes `"`, `\\`,
  `\b \f \n \r \t` and other control characters as lowercase `\u00xx`, and leaves `/`, U+2028 and
  U+2029 raw, which matches `JSON.stringify`.
- Typed structs serialize through the same formatter. Field order in each struct equals the TS
  object-literal order (`metaOf` at `chat-store-core.ts:1271-1290` is the reference for
  `ChatMeta`). `Option::None` is skipped, like `undefined`.
- Parsing is tolerant of lone UTF-16 surrogate escapes (`"\ud800"`), which Node writes and
  serde_json rejects. `parse_js(&[u8])` first tries serde_json; on a surrogate error it re-parses
  with a pre-pass that maps each lone surrogate escape to a private marker and records that the
  document is not round-trippable. Such a document loads read-only: the Rust app never rewrites
  it and never quarantines it. Quarantining because of a parser difference would hide a chat the
  Electron app can still open.
- JS string helpers: `js_trim` (ECMAScript WhiteSpace plus LineTerminator, including U+FEFF, which
  Rust `str::trim` does not remove), `code_point_prefix(s, n)` (`Array.from(s).slice(0, n)`),
  `to_fixed(x, digits)`, `math_round`.
- Object key order: JS `Object.entries` lists integer-like keys first in ascending order. Records
  keyed by chat UUIDs or provider ids are unaffected. Records that can hold integer-like keys are
  normalized with `js_own_keys_order` before serialization so a Rust write matches a TS write.

### 3.3 `aiden-fs`

```rust
pub struct DurableIo { /* test seams: sync_file, sync_dir, rename, link */ }
pub fn sync_directory(dir: &Path) -> io::Result<()>;   // File::open(dir)?.sync_all()
pub fn sync_file(path: &Path) -> io::Result<()>;
pub fn staged_path_for(target: &Path) -> PathBuf;      // ".<name trimmed to 100 UTF-8 bytes>.<uuidv4>.tmp"
pub struct WriteAtomic<'a> { pub mode: Option<u32>, pub exclusive: bool, pub fsync: bool,
    pub mkdir_mode: Option<u32>, pub before_publish: Option<&'a dyn Fn() -> Result<(), StoreError>> }
pub fn write_file_atomic(target: &Path, data: &[u8], opts: WriteAtomic) -> Result<(), StoreError>;
pub fn read_regular_file(path: &Path, max_bytes: Option<u64>, identity: Option<FileIdentity>) -> Result<Vec<u8>, ReadError>;
pub fn ensure_private_directory(path: &Path, existing: Existing) -> Result<PrivateDirectoryResolution, StoreError>;
pub fn harden_private_file(path: &Path, owned_publication_paths: &[PathBuf]) -> Result<(), StoreError>;
```

- Exclusive publication is `std::fs::hard_link(staged, target)` (fails with `AlreadyExists`
  instead of replacing), then `remove_file(staged)`. Non-exclusive is `rename`.
- File modes are set with `fchmod` after create so the result does not depend on umask; the TS
  `writeFileAtomic` documents "Exact POSIX mode … independent of the process umask"
  (`durable-fs.ts:37-39`).
- `ReadError` keeps the Node codes (`NotFound`, `EFTYPE`, `EFBIG`, `EIDENTITY`) because callers
  branch on them.
- Windows: `fsync` on a directory is a no-op and hard links work on NTFS; keep the code paths but
  gate tests that need POSIX modes.

`DataStore<T>` is a direct port of `data-store.ts`:

```rust
pub struct DataStoreOptions<T> {
    // Asked again when a publication began meanwhile: its hard link is ours, not a foreign one.
    pub before_access: Option<Box<dyn Fn(&[PathBuf]) -> Result<(), StoreError> + Send + Sync>>,
    pub max_bytes: Option<u64>, pub file_mode: Option<u32>, pub compact: bool,
    pub preserve_corrupt_file: bool /* default true */,
    pub normalize: Option<fn(&JsValue) -> T>, pub is_safe: Option<fn(&JsValue) -> bool>,
    pub reload_before_write: bool, pub reject_corrupt_write: bool,
    pub reject_unsafe_write: bool, pub reject_external_changes: bool,
    pub hooks: PublishHooks<T>,   // before_external_cache_commit, before/after_write_publish + test seams
}
pub struct DataStore<T> { /* Mutex<State<T>> + a FIFO mutation lock */ }
impl<T: Clone + Serialize + DeserializeOwned> DataStore<T> {
    pub fn new(filename: &str, default: T, root: Arc<dyn Fn() -> PathBuf + Send + Sync>, opts: DataStoreOptions<T>) -> Self;
    pub fn load(&self) -> Result<T, StoreError>;
    pub fn save(&self, value: T, is_current: &dyn Fn() -> bool) -> Result<(), StoreError>;
    pub fn update<R>(&self, f: impl FnOnce(&mut T) -> Result<R, StoreError>, is_current: &dyn Fn() -> bool, receipt: Option<&mut PublicationReceipt>) -> Result<R, StoreError>;
    pub fn reload(&self) -> Result<bool, StoreError>;           // content comparison, never mtime
    pub fn loaded_from_corrupt_file(&self) -> Result<bool, StoreError>;
    pub fn loaded_from_unsafe_file(&self) -> Result<bool, StoreError>;
    pub fn loaded_disk_contents(&self) -> Result<Option<Vec<u8>>, StoreError>;
}
```

State machine per store (the TS fields `cache`, `diskSnapshot`, `corrupt`, `unsafe`,
`liveHeldFiles`, `ownedPublicationPaths`):

```
Unloaded --load--> Loaded{snapshot: Absent|Bytes, corrupt, unsafe}
Loaded --update/save--> [reload if reload_before_write] -> guards (corrupt/unsafe/external) ->
   stage(.<name>.<uuid>.tmp, fsync) ->
   protected?  hold(rename dest -> .<name>.<sha|absent>.<uuid>.held) -> verify held bytes ==
               snapshot -> link(staged, dest) -> commit cache -> fsync dir -> rename held ->
               .previous (kept until next startup)
   plain?      rename(staged, dest) -> commit cache -> fsync dir
Startup load: recover_held_files(): restore a held file whose destination is missing; delete a
   held/previous whose bytes hash to its encoded sha; move any other to <name>.conflict-<uuid>.
Corrupt write: preserve_corrupt(): hard link, else copy (exclusive), else rename to
   <name>.invalid-<ISO with : and . replaced by ->-<first 8 of uuid>; none worked and the file
   still exists -> DataStoreCorruptWriteError.
```

Recovery file names must match `isDataStoreRecoveryFile` exactly (`data-store.ts:15-26`): the hash
is 64 lowercase hex or `absent`, then a lowercase UUID v4 (`uuid::Uuid::new_v4().hyphenated()`),
then `.held` or `.previous`. A different naming scheme strands files that the Electron app will
never clean up. An earlier experiment left `.config.json.<sha>.<pid>-1-<hex>.previous` files in an
`aiden-rs-dev` profile; that is the failure to avoid.

Each process keeps its `.previous` files for its own lifetime (`data-store.ts:476-482`). If the
other app starts later, its startup recovery handles them, so files written by either app clean up
correctly.

### 3.4 `aiden-chats`

Types are `serde` structs whose field order follows the TS shapes, with
`#[serde(flatten)] extra: IndexMap<String, JsValue>` on `ChatPayload`, `StoredMessage` and
`Attachment`.

Unknown-field policy is the one intentional difference from TS. TS rebuilds messages from a known
field list on every read (`chat-store-core.ts:965-978`), so an older Electron build drops fields
written by a newer one. The Rust store keeps unknown keys on rewrite so neither app loses the
other's fields. Validation, migrations and privacy scrubbing still apply to known fields.

```rust
pub struct ChatStore { dir: Arc<dyn Fn() -> io::Result<PathBuf>>, resolve_provider: Arc<dyn ProviderIdResolver>, durability: ChatStoreDurability, inner: Mutex<Inner> }
pub trait ProviderIdResolver: Send + Sync { fn resolve(&self, id: Option<&str>) -> Option<String>; } // config store's alias resolution + migrateLegacyPiProviderId
impl ChatStore {
    pub fn list_summaries(&self) -> Result<Vec<ChatMeta>, ChatStoreError>;        // readSummaryIndex: no payload reads, fails closed
    pub fn list(&self) -> Result<Vec<ChatMeta>, ChatStoreError>;                   // verified index
    pub fn get(&self, id: &ChatId, with_image_bytes: bool) -> Result<Option<Chat>, ChatStoreError>;
    pub fn get_meta(&self, id: &ChatId) -> Result<Option<ChatMeta>, ChatStoreError>;
    pub fn create(&self, input: NewChat) -> Result<Chat, ChatStoreError>;
    pub fn create_with_first_message(&self, input: NewChat, first: StoredMessage, commit: FirstMessageCommit) -> Result<Chat, ChatStoreError>;
    pub fn append_message(&self, id: &ChatId, message: StoredMessage, guard: &dyn AuthorityGuard) -> Result<Chat, ChatStoreError>;
    pub fn update_message(&self, id: &ChatId, message_id: &str, patch: MessagePatch) -> Result<Chat, ChatStoreError>;
    pub fn rename(&self, id: &ChatId, title: TitleChange) -> Result<Option<Chat>, ChatStoreError>;
    pub fn set_model(&self, id: &ChatId, provider: Option<String>, model: Option<String>, thinking: Option<ThinkingLevel>) -> Result<Chat, ChatStoreError>;
    pub fn subscribe_index(&self, f: Box<dyn Fn() + Send + Sync>) -> Subscription;
    pub fn subscribe_titles(&self, f: Box<dyn Fn(&ChatId) + Send + Sync>) -> Subscription;
    // later: remove, clear, fork, copy, export, sweep_unused_images, Computer Use access, design mode
}
```

On-disk protocol, which is the compatibility contract:

1. **Ids**: `^[A-Za-z0-9._:-]+$` (`chat-store-core.ts:78`); new chat ids are lowercase UUID v4
   that also satisfy `isSafeSubagentIdentifier` (`renderer/shared/chat-identity.ts:15-19`).
2. **Mutation of one chat** (`writeChatAndMeta`, `:1311-1325`): create
   `.chat-transaction.<id>.pending` with `wx`, mode 0600, body `1\n`, fsync, fsync dir; write
   payload to `.<id>.json.<uuidv4>.chat-write.tmp` (`wx`, 0600, compact JSON, no newline), fsync,
   rename over `<id>.json`, fsync dir; patch the index row; remove the marker, fsync dir.
3. **Index write**: rows sorted by `updatedAt` desc, compact JSON, staged as
   `.index.json.<uuidv4>.index-write.tmp` (or `.chat-delete.tmp` for deletes), `wx`, 0600, fsync,
   rename, fsync dir (`:511-545`).
4. **Startup maintenance** (exclusive, `:340-362`): remove crash-left staging files that match the
   three staging regexes (`:88-93`), then reconcile every pending marker
   (`reconcileChatTransactions`, `:1328-1366`), then verify the index against payloads
   (`readIndex`, `:678-715`), rewriting it only if canonical metadata differs.
5. **Index recovery** (`:599-676`): a missing index is rebuilt from payloads; an unparseable or
   wrong-shaped index is quarantined and rebuilt. Operational read errors propagate and never
   publish an empty index.
6. **Summary listing** (`readSummaryIndex`, `:729-787`): metadata only, max 16 MiB and 10,000 rows,
   duplicate ids fail closed; legacy rows without `workspaceId`/`summaryRevision` are enriched and
   written once, then the verified memo is dropped.
7. **Payload read** (`readChat`, `:848-1000`): ENOENT is `None`; a syntax error quarantines unless
   the policy is `pure`; lineage/startedBy/ephemeral/designMode/thinkingLevel repairs; provider id
   alias migration (rewrite best-effort); privacy migration removes `pi.diagnostics` and
   `pi.errorMessage` and rebuilds `providerFailure` from the legacy Pi message, then rewrites.
8. **Images** (`withStoredImages`, `:1049-1080`; `chat-image-store.ts`): an image attachment with
   `data` is decoded from base64, stored at `images/<sha[0..2]>/<sha>` through exclusive
   publication (shard dirs 0700 and fsynced once per process), and the payload keeps
   `{…rest, sha256, width?, height?}` without `data` or `url`. Reads fill `data` back with
   concurrency 4 and size checks. Pixel sizes come from `imagePixelSize` (port with the transcript
   spec). Removing image files is reserved for the sweep (later), which must honor the 24 h grace
   window and the "referenced by any file in chats/, including staging and quarantine" rule
   (`:1121-1140`), because the other app may be mid-write.
9. **Locks**: one FIFO lock per chat plus an index lock; multi-chat operations take locks in sorted
   order; an admission queue keeps same-chat calls in call order (`:244-412`). In Rust this is a
   `parking_lot::Mutex<HashMap<ChatId, Arc<FairLock>>>`, and the exclusive-maintenance gate is an
   `RwLock`-style drain (shared operations count, maintenance waits for zero).
10. **External change detection**: the verified in-memory index is invalidated when
    `ino:size:mtime_ns:ctime_ns` of `index.json` changes (`:272-281,354-363`). This is how a
    write from the other app is noticed. Use `std::os::unix::fs::MetadataExt`.

Read markers and triage are ported DataStore wrappers with identical normalization and pruning
(`MAX_CHAT_READ_MARKERS = 10_000`, `renderer/shared/chat-row-state.ts:78`;
`MAX_CHAT_TRIAGE_ENTRIES = 5_000`, prune tiers at `chat-triage.ts:72-95`; snooze wake check 60 s).

### 3.5 `aiden-config`

`PortableConfigStores` holds four DataStores with exactly the TS options
(`portable-config-core.ts:1835-1896`):

| Store | File | Root | Options |
| --- | --- | --- | --- |
| `portable` | `config.json` | config dir | before_access = private-dir protector (symlink rules from the README), 0600, max 32 MiB, normalize/is_safe skill bounds, preserve corrupt, reload before write, reject corrupt, reject unsafe, reject external changes |
| `settings` | `settings.json` | userData | normalize `normalizeSettingsShape` (`:644-790`), preserve corrupt, reload before write, reject corrupt, reject external changes |
| `local` | `config.json` | userData | before_access protector, 0600, max 32 MiB, normalize/is_safe, reload before write, reject corrupt, reject unsafe, reject external changes |
| `model_cache` | `provider-model-cache.json` | userData | normalize, no rescue copy |

Rules carried over:

- `AppSettings` (153 fields in `renderer/shared/ipc-settings-usage-contracts.ts:212+`) is stored as
  an order-preserving `JsValue` document. Typed accessors (`settings.last_provider_id()`, …)
  project it. `normalizeSettingsShape` is ported as a pure function over `JsValue` that deletes
  wrong-typed keys and keeps unknown keys and future nested documents raw (`assistant`,
  `webSearch`, `webFetch`), exactly as TS does (`:741-756`). Writes patch the document instead of
  re-serializing a struct, so fields the Rust build does not know survive.
- Retired keys `modelPadPlacements` and `modelPadMetric` are dropped on read (`:600-622`).
- The Agent Slider lives only in portable `config.json`; a stray copy in `settings.json` is
  deleted (`:630-638`).
- `runtimeSettingsFrom` (`:792+`) is the safe projection that consumers see.
- The README is seeded with `create_new` and never overwritten; its text is a byte-identical
  constant with a golden test against `portableReadme()`.
- Migration (`runMigration`, `:1910-2110`): v0.1 handles the already-migrated profile
  (`aidenDirMigratedAt` set) and a fresh profile. A legacy pre-split profile, or any state where
  TS would `deferMigration`, loads read-only for the affected stores, as TS does. The legacy split
  itself is ported in v0.2 together with its 80 tests.
- Protect: `createCachedProtector` (`:1314-1831`) is ported in `aiden-config` (`src/protect.rs`): a verified
  stat signature lets a warm read skip the directory scan and file harden while permission,
  symlink, ownership and hard-link changes still re-harden on the very next read; the legacy
  archive and DataStore owned-publication paths bypass the cache. `aiden_fs::StorageIo` is the
  injectable filesystem behind `ensure_private_directory`/`harden_private_file` (fake uid, syscall
  counts, a link injected at the final owned-alias re-stat and re-check).
- Reload: `PortableConfigWatcher::refresh()` coalesces concurrent triggers and returns whether
  content changed. The last-safe-snapshot tracker (`portable-config-watch-core.ts:41-100`) is
  ported as is.
- Bot and MCP authority invalidation hooks (`portable-config.ts:16-63`) become `PublishHooks`
  callbacks supplied by those features; v0.1 passes no-ops because those features are out of v0.1.

`MainWindowState` (`main-window-state-core.ts`) and the profile-name service live here too.

### 3.6 Migrations

| Migration | Trigger | v0.1 behavior |
| --- | --- | --- |
| Provider id aliases in chats | Every `readChat`/index recovery (`chat-store-core.ts:598-602,958-961`) | Port (needs the config alias map). |
| Privacy scrub of `pi.diagnostics`/`errorMessage`, `providerFailure` | `readChat` (`:962-990`) | Port. |
| Legacy index enrichment (`workspaceId`, `summaryRevision`) | `readSummaryIndex` (`:777-787`) | Port. |
| Indented legacy chat payloads | Any rewrite emits compact JSON | Port (already implied). |
| `~/.aiden` split | Startup (`portable-config-core.ts:1898-2126`) | Already-migrated and fresh only; else read-only. |
| Settings normalization and retired keys | Every load | Port. |
| Empty-chat migration | `empty-workspace-chats-migration-v1.json` | Later. If the state file says incomplete, Rust leaves it for Electron and lists chats as they are. |
| Pi session migration, legacy Pi credentials, provider registry, model visibility | Startup in TS | Later; Rust detects "not yet migrated" markers and stays read-only for those stores. |
| Memory imports and scope aliases | Memory open (`memory-store.ts:429-505`) | Later; Rust opens memory without running them. |

General rule: a Rust build never runs a migration that is not ported 1:1 with its tests. When it
finds data that needs one, it reads what it safely can and does not write that store. The next
Electron launch performs the migration.

### 3.7 `aiden-profile`: one app per profile at a time

The two apps must never run on one profile at once. The chat store's locks are in-process; two
processes would interleave index writes and lose rows.

Electron uses Chromium's `ProcessSingleton` (`app.requestSingleInstanceLock()`, `main/index.ts:338`).
On macOS and Linux that is three symlinks in userData: `SingletonLock -> <hostname>-<pid>`,
`SingletonCookie -> <random>`, `SingletonSocket -> <tmpdir>/SingletonSocket` (a Unix socket). A
second Electron process connects, sends `START\0<cwd>\0<argv…>` plus Electron's additional data,
waits for `ACK`, and quits. Electron's main process then shows its window (`main/index.ts:2615`).
If the holder never answers, Chromium may treat it as hung and kill it.

Rust design:

1. On launch, read `SingletonLock`. If it names a live process on this host, connect to
   `SingletonSocket`, send the start message, wait for `ACK`, and exit with code 0. The Electron
   app comes forward, which is the same behavior as a second Electron launch.
2. Otherwise claim it the Chromium way: create the socket directory and socket, then create
   `SingletonCookie` and `SingletonLock` (`<hostname>-<pid>`) with `symlink` (atomic,
   fails if present), and serve the socket on a background thread. On any message reply `ACK` and
   call `AppHandle::open()` (Rune, `crates/rune/src/app.rs:1352+`), so a later Electron launch
   brings the Rust window forward and quits.
3. Also take an `flock` on `<userData>/aiden-rust.lock`, the same pattern as opencode's lease
   (`opencode-storage/src/native/lease.rs`), to exclude a second Rust process cheaply. Rune's
   `single_instance` admits every launch on macOS (`crates/rune/src/open_url/instance.rs:63`), so
   it is not enough on its own.
4. On quit, after the last flush, remove the three symlinks only if `SingletonLock` still names us.

Verify the wire format against the Electron version in `package.json` before building
(open question 1). The fallback if the protocol cannot be matched: refuse to start while
`SingletonLock` names a live process, and document that Electron must not be launched while the
Rust app runs.

Rune touchpoints, verified against the cached Rune source at `0d2cad2` (see risk 1 about the pin):

| Need | Rune API |
| --- | --- |
| Off-UI-thread reads (open chat, list) with latest-wins | `rune::Latest::request` (`rune-core/src/latest.rs:105,304`) |
| Background writes | `rune::task::spawn(name, work)` (`rune-core/src/task.rs:102`) |
| Index/title listener → UI | Listener pushes into a channel and calls `AppHandle::wake()` (`rune/src/app.rs`, "Wake the event loop so `AppSpec::poll` runs") |
| Reload `~/.aiden/config.json` on focus | `AppSpec::on_focus` (`rune/src/app.rs:591`) |
| Flush and release the profile on quit | `AppSpec::on_quit` (`:948`) and `on_close` (`:931`) |
| Bring window forward when Electron pings | `AppHandle::open()` |
| Platform folders | Do not use `rune::dirs::AppDirs` or `rune::prefs` for Aiden data. On Linux `AppDirs::data()` is `~/.local/share` while Electron uses `~/.config`, and `RUNE_DIRS_ROOT` would silently redirect a production profile. `aiden-profile` computes Electron's paths itself, and a test asserts `AppDirs::config()` matches on macOS/Linux as a cross-check. |
| Keychain | `security-framework` directly in the headless crate. `rune::credentials` reads one item per service (`rune/src/credentials.rs:156-210`) and works on macOS, but it would pull Rune into a headless crate, and its Linux backend uses its own `xdg:schema` (`credentials/secret_service.rs:2-15`), which cannot read Chromium's item. |

### 3.8 `aiden-secure-storage`: Electron `safeStorage` compatibility

Verified on a real profile: every value in `provider-keys.json` decodes from base64 to bytes that
start with `v10`. The macOS Keychain item is service `Aiden Agent Safe Storage`, account
`Aiden Agent Key` (`Aiden Agent Dev Safe Storage` / `Aiden Agent Dev Key` for development).
Only attributes were read; no secret was shown.

Codec (Chromium `os_crypt`, the same scheme opencode-rune decodes for browser cookies in
`crates/browser-pane/src/cookies/chromium.rs:63-115`):

| Platform | Key | Ciphertext |
| --- | --- | --- |
| macOS | PBKDF2-HMAC-SHA1(password = Keychain secret, salt `saltysalt`, 1003 iterations, 16 bytes) | `v10` + AES-128-CBC(PKCS#7, IV = 16 × `0x20`) |
| Linux, keyring backend | PBKDF2-HMAC-SHA1(password from Secret Service, `saltysalt`, 1 iteration, 16 bytes) | `v11` + AES-128-CBC, same IV |
| Linux `basic_text` | Password `peanuts`, `v10` | Refused: `secureStorageIsSafe` returns false (`secure-storage-core.ts:10-25`) |
| Windows | AES-256 key from `Local State` `os_crypt.encrypted_key` (DPAPI-wrapped, `DPAPI` prefix) | `v10` + 12-byte nonce + AES-256-GCM ciphertext + tag |

Differences from the cookie decoder that matter: safeStorage plaintext has no 32-byte
`SHA256(host)` prefix, so do not strip one. Encryption is needed too (CBC encrypt, random-free
because the IV is fixed, which matches Chromium).

Key handling rules:

- Read the Keychain item; never overwrite it. If it is absent (a profile the Electron app never
  wrote keys for), create it the way Electron would: a random password stored under that service
  and account, so the Electron app can later decrypt what Rust wrote. Confirm the generator format
  first (open question 2).
- A Keychain read from the Rust binary triggers a macOS access prompt, because the item's ACL
  trusts the Electron app's signature. Run it off the UI thread (`task::spawn`), only when a key
  is needed, and treat denial as "secure storage unavailable" with the TS copy.
- Linux: look the password up over Secret Service with Chromium's libsecret schema. Confirm the
  schema name and the `application` attribute Electron sets (open question 3). `secureStorageIsSafe`
  is ported as is: only `gnome_libsecret` and `kwallet*` count as safe.
- Zeroize the derived key and plaintext buffers (`zeroize`), like `ChromiumKey`'s `Drop`.

Provider key map (`secrets.ts`):

- File `provider-keys.json`, map id -> base64 ciphertext, written pretty (2 spaces) with no
  trailing newline, mode 0600, through `write_file_atomic`.
- Reserved ids: `__aiden_internal_provider_binding_v1__:<id>` (encrypted binding),
  `__aiden_internal_provider_quarantine_key_v1__:`, `__aiden_internal_provider_quarantine_binding_v1__:`,
  `__aiden_internal_provider_legacy_quarantine_key_v1__:`,
  `__aiden_internal_provider_legacy_quarantine_binding_v1__:`, and the marker
  `__aiden_legacy_unbound_provider_key_v1__` (`secrets.ts:30-33`, `secret-map-core.ts:3-7`).
- `get_provider_key(id, binding)` returns the key only when the decrypted binding equals
  `to_js_string({id, kind, baseUrl?, needsKey?})` in that key order with absent fields omitted.
- The parsed map is cached on `dev:ino:size:mtime_ns:ctime_ns` (`secrets.ts:47-80`) so per-request
  checks do not re-read the file.
- Unknown ids, including ids written by a newer Electron build, are kept on rewrite.

### 3.9 `aiden-memory`

Schema is fixed by `memory-store.ts:299-380`: tables `memory_facts`, `memory_documents`,
`memory_migrations`; FTS5 tables `memory_facts_fts`, `memory_documents_fts` with
`tokenize='unicode61 remove_diacritics 2'`; triggers `memory_facts_ai/ad/au`, `memory_documents_ai/ad`;
`PRAGMA journal_mode=WAL`, `synchronous=FULL`, `foreign_keys=ON`; file 0600, dir 0700. Busy timeout
is 100 ms in the desktop (`memory-store-main.ts:9`) and 5,000 ms by default (`memory-store.ts:83`).
The CLI writes the same file concurrently, so WAL and the busy timeout are mandatory.

Since v0.75.0 `memory_facts` also has `archived_at` and `last_used_at` (added on opening an older
file). A scope with 2,000 facts archives the least recently used ones instead of refusing a new
fact; facts the person typed and always-on facts are never archived. An archived fact stays
`active`, is neither listed nor counted, and comes back when a search finds it or it is saved again.

v0.1: open with `rusqlite` (bundled, so FTS5 is available) only if the file exists, set the busy
timeout, do not run `CREATE`, `ALTER`, migrations, imports or `incremental_vacuum`, and read
always-on and searchable facts for prompt context when `memory_enabled_for_chat` allows
(`memory-policy.ts:20-29`). Writes, migrations, legacy imports (`<userData>/memory/memory-v1.sqlite`)
and scope aliases are a later milestone ported with `memory-store.test.ts`.

SQLite maintenance for any store the Rust app creates later: `PRAGMA auto_vacuum=INCREMENTAL` only
when `sqlite_schema` is empty, and `PRAGMA incremental_vacuum(128)` on open/close with errors
ignored (`sqlite-reclamation.ts`).

### 3.10 What to reuse from opencode-rune

| opencode-rune piece | Use in Aiden |
| --- | --- |
| `crates/browser-pane/src/cookies/chromium.rs` (`derive_cbc_key`, `decrypt_chromium`, GCM path) and `aes128.rs` | Model for the safeStorage codec. Port with RustCrypto crates, add encrypt, drop host-hash stripping. |
| `crates/browser-pane/src/cookies/sources.rs:603` (`security_framework::passwords::get_generic_password`) and the `secret-tool` fallback at `:616-622` | Keychain read on macOS; Linux lookup design. |
| `crates/opencode-storage/src/native/lease.rs` | `flock` lease on a sibling file; stale files never block. |
| `crates/opencode-storage/src/lib.rs` `WriteTrouble`/`note_write` | Surface "disk full" vs other write failure to the UI without new UI (feed existing error toasts). |
| `crates/opencode-storage/src/boot_packet.rs` idea | Hydrate the first frame from `chats/index.json`, `settings.json` and window state in one read before the window opens, so the sidebar paints immediately. |
| `crates/opencode-platform/src/host.rs` `PlatformPaths` | Shape of `aiden_profile::Paths`. |
| Root `Cargo.toml` `serde_json` with `preserve_order`, `rusqlite 0.41 bundled` | Same choices. |
| Not reused | The single-SQLite write-behind store (Aiden writes durable JSON synchronously), and import-then-delete of legacy files (Aiden never deletes the Electron app's files). |

## 4. Test mapping

Rust tests use `tempfile::TempDir` roots, the same seams as the TS tests (fsync, rename and link
failure injection through `DurableIo`, clock injection, test hooks on DataStore), and one Rust test
per TS `test(...)` with the TS title kept in a doc comment. A parity manifest
`rust/parity/storage.toml` lists every TS test title with its Rust path and status
(`ported`, `pending:<milestone>`, `n/a:<reason>`); a check script fails when a TS title has no row.

Cross-app compatibility tests are added on top of the 1:1 ports. `rust/tools/compat/` holds a tsx
script that imports the real TS stores (read-only use of `main/services`, no edits) to (a) generate
fixture profiles and (b) load profiles written by the Rust stores and assert TS reads them without
quarantine, rescue copies, external-change errors or migrations. Fixtures are synthetic; no real
profile data is copied.

| # | TS test file | Tests | Rust target | Kind | Milestone |
| --- | --- | --- | --- | --- | --- |
| 1 | `main/runtime-profile-core.test.ts` | 9 | `aiden-profile/tests/runtime_profile.rs` | unit | v0.1 |
| 2 | `main/runtime-profile-bootstrap.test.ts` | 9 | not-applicable (`electron-only`): all 9 cases read Electron bootstrap sources (`main/bootstrap.ts`, `main/index.ts`, Vulkan flags, crashReporter, esbuild entry); profile and env rules are covered by the `runtime-profile-core` port | n/a | v0.1 (n/a) |
| 3 | `main/services/aiden-config-dir.test.ts` | 6 | `aiden-profile/tests/config_dir.rs` | unit | v0.1 |
| 4 | `main/services/host-platform-capabilities.test.ts` | 4 | `aiden-profile/tests/capabilities.rs` | unit | v0.1 |
| 5 | `main/shared/guards.test.ts` | 6 | `aiden-json/tests/guards.rs` | unit | v0.1 |
| 6 | `main/services/bounded-json.test.ts` | 5 | `aiden-json/tests/bounded.rs` | unit | v0.1 |
| 7 | `main/services/durable-fs.test.ts` | 11 | `aiden-fs/tests/durable_fs.rs` | integration (fault injection) | v0.1 |
| 8 | `main/services/data-store.test.ts` | 5 | `aiden-fs/tests/data_store.rs` | integration | v0.1 |
| 9 | `main/services/data-store.resilience.test.ts` | 52 | `aiden-fs/tests/data_store_resilience.rs` (the 7 `chat store:` cases go to `aiden-chats`) | integration | v0.1 |
| 10 | `main/services/chat-store-core.test.ts` | 77 | `aiden-chats/tests/chat_store.rs` (fork/copy/export/delete/design-mode/Computer Use cases `pending:v0.2`) | integration | v0.1 |
| 11 | `main/services/chat-image-storage.test.ts` | 19 | `aiden-chats/tests/images.rs` (sweep cases `pending:v0.2`) | integration | v0.1 |
| 12 | `main/services/chat-read-markers.test.ts` | 6 | `aiden-chats/tests/read_markers.rs` | integration | v0.1 |
| 13 | `main/services/chat-triage.test.ts` | 20 | `aiden-chats/tests/triage.rs` (write cases `pending:v0.2`) | integration | v0.1 |
| 14 | `main/services/portable-config-core.test.ts` | 80 | `aiden-config/tests/portable.rs` (legacy split `pending:v0.2`) | integration | v0.1 |
| 15 | `main/services/portable-config-core.roundtrip.test.ts` | 12 | `aiden-config/tests/roundtrip.rs` | golden | v0.1 |
| 16 | `main/services/portable-config-watch-core.test.ts` | 16 | `aiden-config/tests/watch.rs` | unit | v0.1 |
| 17 | `main/services/config-store-core.test.ts` | 132 | `aiden-config/tests/config_store.rs` (provider/MCP/skill semantics shared with the providers and settings specs; storage ports persistence cases, others `pending` under their owners) | integration | v0.1 |
| 18 | `main/services/main-window-state-core.test.ts` | 9 | `aiden-config/tests/window_state.rs` | unit | v0.1 |
| 19 | `main/services/profile.test.ts` | 2 | `aiden-config/tests/profile.rs` | unit | v0.1 |
| 20 | `main/services/secure-storage-core.test.ts` | 3 | `aiden-secure-storage/tests/safety.rs` | unit | v0.1 |
| 21 | `main/services/secret-map-core.test.ts` | 11 | `aiden-secure-storage/tests/secret_map.rs` | unit | v0.1 |
| 22 | `main/services/secrets.test.ts` | 18 | `aiden-secure-storage/tests/provider_keys.rs` (with an in-memory cipher) plus `codec_vectors.rs` (Chromium v10/v11 test vectors) | integration | v0.1 |
| 23 | `main/services/memory-policy.test.ts` | 2 | `aiden-memory/tests/policy.rs` | unit | v0.1 |
| 24 | `main/services/pi-credential-store-core.test.ts` | 22 | `aiden-secure-storage/tests/pi_credentials.rs` | integration | v0.1 if OAuth providers ship in v0.1, else v0.2 |
| 25 | `main/services/pi-credential-store.test.ts` | 4 | same | integration | same |
| 26 | `main/services/memory-store.test.ts` | 31 | `aiden-memory/tests/store.rs` | integration | v0.2 (read-path subset in v0.1) |
| 27 | `main/services/memory-store.perf.test.ts` | 2 | `aiden-memory/benches/` + `#[ignore]` budget test | perf | v0.2 |
| 28 | `main/services/memory-shared.test.ts` | 10 | `aiden-memory/tests/shared.rs` | unit | v0.2 |
| 29 | `main/services/memory-context.test.ts` | 15 | `aiden-memory/tests/context.rs` | unit | v0.2 |
| 30 | `main/services/memory-surface-matrix.test.ts` | 1 | `aiden-memory/tests/surface_matrix.rs` | integration | v0.2 |
| 31 | `main/services/folder-memory-moves.test.ts` | 9 | `aiden-memory/tests/folder_moves.rs` | integration | v0.3 |
| 32 | `main/services/workspace-memory-facts.test.ts` | 5 | `aiden-memory/tests/workspace_facts.rs` | unit | v0.2 |
| 33 | `main/services/sqlite-reclamation.test.ts` | 3 | `aiden-memory/tests/reclamation.rs` | integration | v0.2 |
| 34 | `main/services/chat-image-actions.test.ts` | 7 | `aiden-chats/tests/image_actions.rs` | integration | v0.2 |
| 35 | `main/services/empty-chat-migration.test.ts` | 11 | `aiden-chats/tests/empty_chat_migration.rs` | integration | v0.2 |
| 36 | `main/services/pi-session-migration.test.ts` | 6 | `aiden-chats/tests/pi_session_migration.rs` | integration | v0.3 |
| 37 | `main/services/pi-journal-fork.test.ts` | 4 | agent-runtime crate (journal owner) | integration | v0.2 (fork journal copy ships with v0.2 Fork) |
| 38 | `main/services/provider-config-migration-core.test.ts` | 6 | `aiden-config/tests/provider_migration.rs` | unit | v0.2 |
| 39 | `main/services/provider-registry-legacy-migration-core.test.ts` | 6 | `aiden-config/tests/registry_migration.rs` | unit | v0.2 |
| 40 | `main/services/legacy-pi-credential-migration-core.test.ts` | 4 | `aiden-secure-storage/tests/legacy_pi_migration.rs` | unit | v0.2 |
| 41 | `main/services/usage-store-core.test.ts` | 21 | `aiden-config/tests/usage.rs` (or the usage owner) | unit | see open question 6 |
| 42 | `main/services/tool-output-store.test.ts` | 9 | agent-runtime | integration | v0.2 |
| 43 | `main/services/display-image-artifact-store.test.ts` | 13 | transcript owner | integration | v0.2 |
| 44 | `main/services/generative-ui-artifact-store.test.ts` | 9 | transcript owner | integration | v0.3 |
| 45 | `main/services/pi-runtime-effect-store.test.ts` | 25 | agent-runtime | integration | v0.2 |
| 46 | `main/services/chat-pull-request-store.test.ts` | 20 | git/worktree owner | integration | v0.3 |
| 47 | `main/services/aiden-live-thread-store.test.ts` | 6 | live owner | integration | v0.3 |
| 48 | `main/services/staged-artifact-startup-recovery.test.ts` | 3 | `aiden-chats/tests/staged_recovery.rs` | integration | v0.2 |
| 49 | `main/services/storage-usage-core.test.ts` | 35 | `aiden-storage-usage/tests/core.rs` | unit + temp-dir integration | v0.3 |
| 50 | `main/services/storage-usage.test.ts` | 29 | `aiden-storage-usage/tests/service.rs` | integration | v0.3 |
| 51 | `renderer/components/settings/storage-settings.test.ts` | 20 | `apps/aiden-desktop` settings feature: state-machine tests plus offscreen golden renders (`--snap`) of each state | golden-render | v0.3 |
| 52 | `main/services/durable-jobs/store.test.ts` | 29 | `aiden-durable-jobs/tests/store.rs` | integration | when TS wires it |
| 53 | `main/services/durable-jobs/service.test.ts` | 29 | `aiden-durable-jobs/tests/service.rs` | integration | when TS wires it |
| 54 | `main/services/durable-jobs/worker.test.ts` | 2 | `aiden-durable-jobs/tests/worker.rs` | integration | when TS wires it |
| 55 | `main/services/terminal-history.test.ts` | 19 | terminal owner | integration | v0.3 |
| 56 | `main/services/diagnostic-journal.test.ts` | 39 | `aiden-diagnostics` (shell/infra owner) | integration | v0.2 |
| 57 | `main/services/profile-share-core.test.ts`, `profile-share-files.test.ts`, `profile-share.test.ts` | 13 | profile page owner | unit/integration | v0.3 |

Totals: 59 TS files (row 57 counts 3) and about 980 top-level `test(...)` cases (counted with
`grep -cE '^\s*(test|it)\('`). v0.1 ports 23 files (rows 1-23), about 514 cases. An estimated 60
of those are marked `pending:v0.2` because they exercise fork, delete, sweep, triage writes or the
legacy split; the exact split is settled when the parity manifest is filled in. `aiden-remote-streams.test.ts` (85 cases) covers the stream journal's merge rules and
belongs to the remote spec; storage only provides `DataStore`.

## 5. v0.1 cut

The goal for v0.1: launch, sidebar of existing chats, open a chat, send a prompt to a real
provider, streamed reply with tool calls and approvals, settings basics. Storage provides:

1. **Profile and paths**: production/development resolution with every env/flag rule; directory
   bootstrap at 0700; Electron-path parity on macOS and Linux.
2. **One app per profile**: Chromium singleton interop (or the documented fallback) plus the Rust
   `flock` lease.
3. **`aiden-json`** with byte-identical serialization and tolerant parsing.
4. **`aiden-fs`**: durable writes, safe reads, private-storage hardening, full `DataStore` port.
5. **Chats**: summary listing and verified listing, get with image bytes, create, create with first
   message, append, update message (streaming final write), rename, set model/thinking level;
   transactions and startup reconciliation; quarantine; crash-stage cleanup; in-read migrations;
   image put/read; index and title subscriptions. Streaming deltas stay in memory and are written
   at the same points TS writes (agent-runtime spec decides the cadence; the store API is the
   same).
6. **Sidebar state**: read markers (read and mark-read), triage (read only).
7. **Config**: `settings.json`, local `config.json` (workspaces), `~/.aiden/config.json`
   (providers, aliases, MCP servers, skills, Agent Slider), `provider-model-cache.json`, README
   seed, focus reload, already-migrated and fresh profiles; `main-window-state.json`; profile name.
8. **Secrets**: safeStorage codec on macOS (Keychain) and Linux (Secret Service), provider key read
   and write with bindings; Pi credentials read if OAuth providers are in v0.1.
9. **Memory**: read-only facts for prompt context.
10. **Pi journals**: not written by Rust in v0.1. The Electron app's
    `syncChatMessagesToPiSession` (`pi-compaction-session-store.ts:463-527`) appends any visible
    message missing from a journal, so chats continued in Rust stay consistent when reopened in
    Electron. Whether Rust reads journals for context is the agent-runtime spec's call.

Explicitly later:

- **v0.2**: chat delete, clear, fork, copy and export with every per-chat side store; image sweep;
  triage writes (pin, done, snooze, wake timer); memory writes, migrations, imports and aliases;
  legacy `~/.aiden` split; empty-chat, provider-config, provider-registry and legacy Pi credential
  migrations; staged-artifact recovery; diagnostics journal; MCP OAuth store; tool-output,
  display-image and Pi runtime-effect stores (with their owners).
- **v0.3**: Settings → Storage (scan, categories, protection rules, cleanup, Clear cache through the
  browser owner); Pi session migration and journal forks; folder memory moves; terminal history;
  pull-request links; Live threads; generative-UI artifacts; profile share.
- **Later**: durable jobs ledger (after TS constructs it in production); every remaining
  feature-owned DataStore (bots, schedules, approvals, remote, spending, usage limits, workspace
  artifacts, …) with its feature; Windows safeStorage (DPAPI + GCM); importing Chromium
  `Local Storage` UI preferences (sidebar width, composer drafts, model choice) from LevelDB.

## 6. Risks and open questions

Risks:

1. **Rune pin mismatch.** opencode-rune pins Rune at `15041b21d7f9728c9c9284be4871d6c0924f11b9`
   (`opencode-rune/Cargo.toml:77-115`), but the local cargo cache has only `0d2cad2`
   (`~/.cargo/git/checkouts/rune-c9b805e9ed8a3730/0d2cad2`) and the git db does not contain
   `15041b21`. The Rune APIs cited here were read from `0d2cad2`. Re-verify them after the first
   `cargo fetch` with the real pin.
2. **Two apps writing one profile.** Any gap in the singleton interop loses chat index rows. The
   Chromium protocol, including Electron's additional-data framing and the hung-process kill, must
   be verified against the shipped Electron version.
3. **Keychain prompt.** Reading `Aiden Agent Safe Storage` from a differently signed binary shows a
   macOS access prompt. If the person denies it, the Rust app must behave as "secure storage
   unavailable" and must never create a second item for the same service.
4. **Byte-level JSON drift.** A wrong number format, key order or escape breaks provider key
   bindings, summary revisions, migration fingerprints and index verification. Golden tests
   against `JSON.stringify` output generated by the compat script are required for every typed
   struct.
5. **Lone surrogates.** Node writes `\udXXX` escapes that serde_json rejects. Without the tolerant
   parser, Rust would quarantine chats that Electron reads fine.
6. **Unknown-field preservation vs. TS stripping.** Rust keeps fields TS drops. A field that only a
   newer Electron build understands is kept, but an older Electron build will still drop it on its
   next write. That is pre-existing TS behavior.
7. **Migrations that only Electron runs.** A profile that needs a migration Rust has not ported
   loads partly read-only. People who only use the Rust app on such a profile see stale data until
   Electron runs once. Detect and log it; adding UI would break the identical-UX rule.
8. **Concurrent CLI on memory.** `aiden serve` writes `~/.aiden/memory/memory-v1.sqlite`; the Rust
   reader must use WAL, a busy timeout and short read transactions.
9. **Durability semantics on macOS.** Node's `fsync` is plain `fsync`, not `F_FULLFSYNC`; Rust
   `sync_all` on macOS calls `F_FULLFSYNC`, which is slower. Choose deliberately (match TS for
   latency, or keep the stronger flush) and measure the append path.

Open questions:

1. Exact Chromium `ProcessSingleton` wire format in the Electron version Aiden ships
   (`START` framing, additional data, `ACK`, timeout, `kill_unresponsive`), and whether the socket
   directory must live under `$TMPDIR`.
2. How Electron generates the Safe Storage password when it is missing (Chromium's mac key store
   writes a random base64 string), so a Rust-created item is one Electron accepts.
3. Linux: the libsecret schema and `application` attribute Electron uses for `Aiden Agent`, and
   whether KWallet needs a separate path.
4. Should the Rust app use its own runtime profile name during development (to keep developer
   data apart) while production shares `Aiden Agent`? This spec assumes development shares
   `Aiden Agent Dev`, like the Electron dev build.
5. Is Windows in scope for any milestone? `hostPlatformCapabilities` treats it as `other`.
6. Per-turn `usage.json`, `spending.json` and `usage-limits.json` updates: if Rust runs turns
   without them, spending limits are not enforced and usage stats diverge. Which spec owns them,
   and are they v0.1? This spec recommends v0.1 for spending-limit enforcement.
7. Renderer `localStorage` preferences (sidebar width, environment panel, model selection, composer
   drafts) live in Chromium LevelDB. v0.1 keeps Rust-side equivalents in a Rust-owned
   `rust-ui-state.json` in userData (listed under "Other app data"). Is a one-time read-only import
   from LevelDB wanted for UX parity on first launch?
