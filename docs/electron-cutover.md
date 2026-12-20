# Electron-to-Rust/Rune Cutover & Retirement Plan (v1.0)

This document defines the staged cutover from the Electron desktop app (`main/`, `renderer/`) to the Rust/Rune desktop app (`rust/apps/aiden-desktop`), the explicit v1.0 Windows platform decision, profile/data migration and rollback mechanics, and the go/no-go checklist required before retiring Electron.

- Master port plan: [docs/plans/rust-rune-port-plan.md](plans/rust-rune-port-plan.md)
- Release & provenance contract: [docs/releasing.md](releasing.md)
- Linux install & compatibility: [docs/linux.md](linux.md)
- Rust workspace & test suites: [rust/README.md](../rust/README.md), [rust/apps/aiden-desktop/README.md](../rust/apps/aiden-desktop/README.md)
- Signed packaging & updater procedures: [rust/PACKAGING.md](../rust/PACKAGING.md) (implemented by v1.0 packaging workstream W10-1; offline-verified, real signing/notarization/packaging runs remain release/owner steps).

---

## 1. Explicit v1.0 Platform Decision: macOS and Linux Only (No Windows)

**Decision:** Windows is **unsupported and out of scope for v1.0**. Aiden v1.0 ships packaged desktop builds for **macOS (Apple silicon; Intel only if explicitly added to release CI)** and **Linux (x64 / arm64)** only, matching the existing Electron distribution scope (`package.json` `build.mac` and `build.linux` only, no `build.win`; `docs/releasing.md` publishes Apple silicon `Aiden-Agent-Beta-<version>-arm64.dmg` plus Linux packages).

### Grounding in source and tests

| Layer | Evidence | Behavior on unsupported hosts (`win32` / BSD / `other`) |
| --- | --- | --- |
| TS capability policy | `main/services/host-platform-capabilities.ts:1-87`; `main/handlers/bots-platform-contract.test.ts:50-52` | `platform` collapses to `"other"` (`"darwin" \| "linux" \| "other"`). Every host capability (`bots`, `computerUse`, `botComputers`, `appleFoundationModels`, `accessibilityPaste`, `dictationHoldToTalk`, `linuxPaste`, `dockIcon`, `badgeCount`, `nativeShare`, `macAppConnectors`, `backgroundJobs`, `hooks`, `mcpServer`, `liveScreenShare`, `chatCheckBacks`, `keepAwake`, `childChats`) is `false`. |
| Rust platform & capabilities | `rust/crates/aiden-core/src/platform.rs`; `rust/crates/aiden-profile/src/capabilities.rs`; `rust/crates/aiden-profile/tests/parity/host_platform_capabilities.rs` | `Platform::from_node_name("win32") == Platform::Other`. `host_platform_capabilities("win32", _)` sets all native capability flags `false`. |
| Packaged-runtime gate | `rust/crates/aiden-profile/src/runtime_mode.rs` | `is_packaged_build_for(Platform::Other, ..)` returns `false` unconditionally; unsupported hosts never report packaged or claim production OS integration. |
| Profile locking & filesystem | `rust/crates/aiden-profile/src/{runtime,lease,singleton}.rs` | Unconditionally uses `std::os::unix` (`flock`, Unix domain sockets, POSIX `0600`/`0700` modes, symlinks). |
| Secure storage / keyring | `rust/crates/aiden-secrets/src/keyring.rs:29-56` | macOS Keychain (`security-framework`) and Linux Secret Service only; `Platform::Other` has no Windows Credential Manager / DPAPI backend and degrades to unavailable/non-persistent storage. |
| Updater engines | `rust/crates/aiden-updater/src/{lib,linux,linux_package}.rs` | `should_enable_app_updates` admits `Platform::MacOs` and eligible `Platform::Linux` (AppImage or DEB/RPM) only. No NSIS, MSI, or Squirrel.Windows installer/updater engine exists. |
| Native helpers | `native/*`, `scripts/build-*.mjs` | macOS Swift/C helpers (`apple-foundation-models`, `cua-s1-forms`, `computer-use-broker`, `imcp-launcher`, `lease-flock`, `worktree-*`, `subagent-*`, `bot-inbox-writer`) and Linux C helpers (`global-shortcuts-portal`, `secret-service-authority`, `linux-managed-payload`, POSIX C helpers). Zero Windows helpers. |
| Bot computers | `main/services/host-platform-capabilities.ts:6,70`; `rust/crates/aiden-profile/src/capabilities.rs:14` | Linux VMs via Lume (`Virtualization.framework`) on **Apple silicon Macs (`darwin` + `arm64`) only**. |

> **Note on existing Windows mentions in Rust:** Several TS-parity modules retain `ExecPlatform::Windows`, `#[cfg(target_os = "windows")]`, or `win32` string branches (e.g., `aiden-git`, `aiden-acp`, `aiden-design-canvas`, `aiden-remote-host`, `aiden-server` `--daemon` refusal) strictly to preserve 1:1 TS unit-test parity on platform-neutral logic. They are **not** evidence of a Windows desktop build or support claim.

### User-facing behavior & what a future Windows port would require

- **v1.0 user-facing behavior:** No Windows binary, installer, or update feed is published. Building on Windows is unsupported and fails closed in Unix-only profile/helper crates.
- **Future Windows port prerequisites (post-v1.0, separate RFC):**
  1. Windows Credential Manager / DPAPI (`CryptProtectData`) backend in `aiden-secrets` compatible with Chromium's Windows `v10`/`v20` `safeStorage` key format.
  2. Windows named-mutex / `ProcessSingleton` interop and file-locking (`LockFileEx`) in `aiden-profile`, replacing `std::os::unix` calls and `0600`/`0700` ACL equivalents.
  3. Native process-group / Job Object management for coding tools, background jobs, hooks, MCP stdio launchers, and subagent runners.
  4. Windows terminal PTY (ConPTY) replacing `script(1)` / POSIX PTYs, Windows CEF sidecar build, and Windows global shortcuts / notifications / system tray / clipboard paste.
  5. Signed Authenticode MSI/NSIS packaging (`latest.yml`) and Windows updater engine in `aiden-updater`, plus Windows CI runners and visual golden references.

---

## 2. Profile Ownership & Single-Writer Handoff

Aiden Electron and Aiden Rust operate on the **same user profile** (`Aiden Agent` + `~/.aiden` in packaged production builds; `Aiden Agent Dev` + `~/.aiden-dev` in development builds), honoring `AIDEN_RUNTIME_PROFILE`, `AIDEN_CONFIG_DIR`, and `AIDEN_DEV_GLOBAL_SHORTCUTS` (`main/runtime-profile-core.ts:3-5`, `rust/crates/aiden-profile/src/runtime.rs:13-24`), plus Electron's `--user-data-dir` and Rust's `--profile-dir` (`rust/apps/aiden-desktop/src/launch.rs:38-44`). Concurrent writes from both apps on one profile can corrupt chat indexes, SQLite stores, or Durable Bot sessions.

### Current state vs required pre-cutover gate

| Mechanism | Implemented in | Wired in `aiden-server`? | Wired in `aiden-desktop`? |
| --- | --- | --- | --- |
| Rust flock lease (`<userData>/aiden-rust.lock`, `0600`) | `rust/crates/aiden-profile/src/lease.rs` | Yes (`ProfileLease::acquire`) | Yes (`apps/aiden-desktop/src/main.rs:38` -> `launch.rs:118-120`) |
| Chromium `ProcessSingleton` probe/claim/activate (`SingletonLock`, `SingletonCookie`, `SingletonSocket`, `START\0...\0` + `shutdown(SHUT_WR)` + `ACK`) | `rust/crates/aiden-profile/src/singleton.rs` (wire format empirically verified against Electron 43.8.4) | Yes: refuses live Electron profile at startup (`host.rs:182-203`, `cli.rs:167-173`) and watches `SingletonLock` to drain/exit if Electron starts later (`guard.rs:21-39`) | **NO (Pre-Cutover Blocker):** `aiden-desktop` currently calls only `ProfileLease::acquire` and does **not** probe, activate, or claim Chromium's `SingletonLock`/`SingletonSocket`. |

**Mandatory Phase 0 pre-cutover gate (before dual-publish):**
1. Wire `aiden_profile::singleton::probe` / `activate` / `claim` into `aiden-desktop` launch alongside `ProfileLease::acquire`:
   - If Electron (or another Rust desktop instance) holds `SingletonLock`, `aiden-desktop` must send `START\0...` + `shutdown(SHUT_WR)`, await `ACK` to bring the running window forward, and exit cleanly without touching any profile file.
   - While `aiden-desktop` owns the profile, it must hold `SingletonLock` / `SingletonCookie` / `SingletonSocket` and reply `ACK` to any second launch (Electron or Rust), focusing its own main window.
2. Un-ignore or explicitly execute the Electron interop suite (`rust/crates/aiden-profile/tests/singleton_electron.rs`, currently `#[ignore]` at lines 36 and 73) on real packaged macOS and Linux builds in both directions (Electron-first → Rust-second, and Rust-first → Electron-second).
3. Until Phase 0 closes, never run Electron and Rust desktop concurrently on the same profile; always quit one completely before starting the other.

---

## 3. In-Place Data Compatibility & Migration Matrix

On first launch against an existing Electron profile, Rust reads Electron's profile files in place under the write allowlist (`rust/crates/aiden-profile/src/allowlist.rs`) without destructive rewrites.

| Subsystem | Electron layout / files | Rust compatibility & migration mechanics | Rollback to Electron |
| --- | --- | --- | --- |
| Profile & portable split | `<userData>` (`Aiden Agent` / `Aiden Agent Dev`) + `~/.aiden` (`config.json`, `skills/`, `agents/`, `README.md`) | `aiden-profile/src/runtime.rs` resolves identical paths. `aiden-config/src/stores.rs::run_migration` implements legacy pre-split migration. Unknown JSON keys are preserved (`aiden-json` `preserve_order`). | Compatible; Electron ignores Rust-only files. |
| Settings & UI state | `<userData>/settings.json`, `<userData>/main-window-state.json`, Electron LevelDB `localStorage` | `settings.json` (including model selection: `lastProviderId`, `lastModel`, `lastThinkingLevel`) and `main-window-state.json` round-trip in place (Rust keeps `x`/`y`/`fullScreen` untouched when writing size/maximized). Shell layout preferences (sidebar, view, quick view, terminal, device, and design UI keys — `rust/apps/aiden-desktop/src/ui_state.rs`) live in Rust-owned `<userData>/rust-ui-state.json` (no LevelDB import; starts from defaults once, plan D12). Unsent composer drafts are kept in memory during a session (`composer_drafts`) and are **not** migrated from Electron LevelDB `localStorage`. | Electron reads `settings.json` and its own LevelDB `localStorage` unchanged and ignores `rust-ui-state.json`. |
| Approvals & rules | `<userData>/approval-rules.json`, `<userData>/tool-approval-rules.json` | Both files are in `WriteAllowlist::desktop()` (`aiden-profile/src/allowlist.rs:442-446`) and preserve Bot receipts, Bot rules, and quarantine evidence (plan D22). | Compatible in place. |
| Credentials & Safe Storage | macOS Keychain (`Aiden Agent Safe Storage` / `Aiden Agent Key`), Linux Secret Service (`chrome_libsecret_os_crypt_password_v2`), `<userData>/provider-keys.json`, `paired-hosts.json`, `peer-pending-requests.json` (`0600`) | `aiden-secrets` implements Chromium's `v10`/`v11` AES-CBC codec, reads existing OS keyring items, and creates a Chromium-format item only when not-found (denial fails closed as "Secure storage is unavailable", plan D3). **Caveat:** a differently signed binary triggers a macOS Keychain prompt until shipped with the identical Developer ID Team/signing identity; KWallet profiles stay unsupported (plan D25). `paired-hosts.json` / `peer-pending-requests.json` use the same `0600` Safe Storage codec (importing and removing legacy plaintext dev files on first load). | Compatible when both builds share the production Developer ID signing identity and Keychain ACL; denied prompt degrades safely. |
| Chats, Pi journals & runs | `<userData>/chats/**`, Pi session journals, `<userData>/usage.json`, `spending.json`, `usage-limits.json`, `chat-read-markers.json`, `chat-triage.json` | Shared JSON/image CAS read and written byte-compatibly. Rust-owned durable run/effect recovery lives in `<userData>/rust-runs/` (plan D11); Pi journals stay compatible via prompt-time sync (`PiCompactionSessionStore`). | Electron ignores `rust-runs/` and re-syncs visible messages via `syncChatMessagesToPiSession`. |
| Memory | `<aidenConfigDir>/memory/memory-v1.sqlite` (`-wal`/`-shm`; default `~/.aiden/memory/memory-v1.sqlite` in production, `~/.aiden-dev/memory/memory-v1.sqlite` in development; legacy `<userData>/memory/memory-v1.sqlite` is ignored as unknown) | `aiden-memory` (`rust/crates/aiden-memory/src/store.rs`) reads/writes the shared SQLite schema with WAL and frozen chat-head semantics alongside Electron and `packages/cli`. | Compatible in place; include `<aidenConfigDir>` in backups. |
| Bots & Durable sessions | `<userData>/bots/**`, per-Bot Pi Durable `session.sqlite` | `aiden-bot-runtime` `open_file_migrating` (`durable_harness.rs:815-824`, `electron_session.rs`) detects `@earendil-works/pi-durable` schema (v2), creates a backup (`*.electron.bak`) before converting to `SqliteDurableStorage`, and fails closed leaving the original intact on any unreadable DB. Pending panel edits persist in `<userData>/bot-pending-changes.json`. Task-scoped `aiden.execution-binding` migration is implemented and tested in `rust/crates/aiden-bot-runtime/src/electron_session.rs:229-325` (fails closed on corrupt/orphan docs); re-verify against a real packaged profile before cutover. | To roll back a Bot session to Electron, quit Rust and restore `*.electron.bak` over `session.sqlite` (or restore full profile backup). Electron ignores `bot-pending-changes.json`. |
| Bot computers | Apple silicon macOS Lume Linux VMs (`<userData>/bot-computers/**`) | Same Lume/Virtualization.framework Linux VM layout, manual-only restore/start rules (`AGENTS.md`). | Compatible in place. |
| Scheduled tasks & webhooks | `<userData>/schedules.json`, `<userData>/schedule-runs.json`, `<userData>/scheduled-task-triggers.json` | Shared JSON schema (`rust/crates/aiden-schedule/src/store.rs`, `aiden-profile/src/allowlist.rs:471-477`), cron/script/connected-app/webhook triggers. | Compatible in place. |
| Remote Access, TLS & `aiden serve` | `<userData>/aiden-remote-v1.json`, SEC1 CA/leaf TLS identity, paired device tokens, Remote API rev 73 | `aiden-remote-tls` loads Electron's SEC1 CA/leaf identity and renews with the same key (preserving the SPKI pin so paired iOS/Android phones reconnect without re-pairing). `packages/cli` (`aiden serve`) remains a separate self-contained npm package (`AGENTS.md`); `aiden-server` provides the Rust headless binary speaking rev 73. | Paired phones remain paired across switch/rollback because SPKI pin and device tokens are unchanged. |
| Browser, Design & Images | CEF sidecar (`Aiden Browser Engine.app`), `<userData>/design-canvases/**` (`design-canvases-v2-backup/**`), `<userData>/studio-assets/**`, `<userData>/create-images/**`, `<userData>/image-generation-settings.json` | Browser sidecar starts only on explicit use (Keychain-backed cookies on lasting profiles). Design canvases, Studio assets, and Create Images files are in `WriteAllowlist::desktop()` (`aiden-profile/src/allowlist.rs:180-192,504-507`; note `design-projects` is a storage-inventory category sentinel only, not a profile directory). Create Images remains behind `AIDEN_EXPERIMENTAL_CREATE_IMAGES` (matching Electron). | Compatible in place; browser cookies live in CEF's separate browser profile dir (Electron Chromium cookies are not imported). |
| Diagnostics & crash dumps | `<userData>/Crashpad/`, diagnostics journal | Rust local crash capture writes session-only panic-hook JSON `.dmp` files (`0600`, ≤16 MiB, newest 3 / 7 days) under `<userData>/Crashpad` — **not** native Crashpad minidumps (no `SIGSEGV`/`SIGKILL`/`abort` capture; plan §8.9). | Electron ignores JSON `.dmp` files or prunes them under standard retention bounds. |

### Native helper binary inventory (must be bundled in packaged Rust builds)

Packaging layout and build automation belong to `rust/PACKAGING.md` (W10-1). At cutover, packaged Rust builds must ship and sign the platform-appropriate helpers matching `scripts/build-*.mjs` and `native/`:

- **macOS (`.app/Contents/Helpers/` & `Contents/Frameworks/`, matching `package.json:523-534` and [rust/PACKAGING.md](../rust/PACKAGING.md)):**
  - Helper `.app` bundles: `Contents/Helpers/Aiden Foundation Models Helper.app` (`scripts/build-foundation-models-helper.mjs`), `Contents/Helpers/Aiden CUA-S1 Forms Helper.app` (`scripts/build-cua-s1-forms-helper.mjs`), plus `native/computer-use-broker` (and externally managed `CuaDriver.app` / `lume.app` in `signIgnore`).
  - POSIX C helpers: `aiden-imcp-launcher`, `aiden-lease-flock`, `aiden-worktree-file-io`, `aiden-worktree-remover`, `aiden-bot-inbox-writer`, `aiden-subagent-run-store`, `aiden-subagent-file-mutator`, `aiden-subagent-shell-runner`.
  - Browser sidecar: `Aiden Browser Engine.app` (opt-in CEF 156.4.0 sidecar, signed & notarized).
- **Linux (AppImage / DEB / RPM):**
  - Linux C helpers: `global-shortcuts-portal` (`native/global-shortcuts-portal`), `secret-service-authority` (`native/secret-service-authority`), `aiden-package-install` (`Helpers/aiden-package-install` for `pkexec` DEB/RPM self-update), plus the POSIX C helpers (`lease-flock`, `worktree-file-io`, `worktree-remover`, `bot-inbox-writer`, `subagent-run-store`, `subagent-file-mutator`, `subagent-shell-runner`).
  - Browser sidecar: Linux CEF sidecar binary & resources.

---

## 4. Network, Privacy & Diagnostics Invariants Across Cutover

Every `AGENTS.md` network and privacy rule applies unchanged before, during, and after cutover:

1. **Manual-only network endpoints:** `models.dev` (only on explicit **Update model catalogs**), image catalogs, agent harness runtimes (Antigravity/ACP), Bot computers, and restore images remain manual-only with fixed endpoints or pinned URLs. No VM, helper, or browser sidecar starts on listing, startup, or onboarding.
2. **One automatic catalog exception:** the pinned `pi.dev` built-in model overlay (`https://pi.dev/api/models/providers/<id>`, credential-free), refreshed at launch and hourly while open. List prices remain display-only and never route models.
3. **Key namespace isolation:** Image-generation API keys stay in their own namespace and never authorize chat turns.
4. **Update feed traffic:** Unpackaged/source/development builds (`is_packaged == false`), builds run with `AIDEN_RUNTIME_PROFILE=development`, builds without `app-update.yml` (including default local Electron `npm run dist` builds, which embed no feed unless `AIDEN_ENABLE_AUTO_UPDATES=1` is set per [docs/releasing.md](releasing.md)), and Linux installs that are neither AppImage-eligible nor system DEB/RPM-eligible (`!(linux_appimage_eligible || linux_package_eligible)`) perform **zero** update checks (`should_enable_app_updates == false` in `rust/crates/aiden-updater/src/lib.rs:840-848` and [rust/PACKAGING.md](../rust/PACKAGING.md), showing "Updates unavailable in this build" / "Open releases"). Only eligible packaged production builds (macOS `.app`, or eligible Linux AppImage / system DEB / RPM installs) that ship `app-update.yml` — such as release-workflow builds (`AIDEN_ENABLE_AUTO_UPDATES=1` for Electron; `cargo xtask package ... --distribution --enable-auto-updates` for Rust) — contact the fixed public GitHub Releases feed configured in `app-update.yml` (`latest-mac.yml`, `latest-linux.yml`, `latest-linux-arm64.yml`), never logging secrets or query strings.
5. **Analytics (PostHog):** Sent only in distribution builds (`distribution` Cargo feature / `AIDEN_POSTHOG_PROJECT_KEY` supplied exclusively in distribution CI, never embedded in source/dev builds or `packages/cli`), only to the fixed US host `https://us.i.posthog.com`, and strictly limited to registered events (`aiden-analytics` registry). Never sends chats, prompts, files, paths, credentials, or free text.
6. **Crash dumps & backups:** Crash dumps stay local (`0600`) and are never uploaded automatically or logged. Export never silently includes crash dumps. Any manual whole-profile backup is user-private and must preserve `0600`/`0700` permissions (never paste or upload profile archives or secret files).

---

## 5. Staged Cutover & Electron Retirement Plan

| Phase | Goal | Entry gate | Deliverables / changes | Rollback |
| --- | --- | --- | --- | --- |
| **Phase 0: Pre-Cutover Gates** | Close all v1.0 code, packaging, singleton, golden, and real-build blockers | v0.7 parity green (2,025 entries, 0 errors/warnings) + v0.8 gap closure + v1.0 implementation wave V10 landed (W10-1..W10-5, reviewer-verified; plan 8.10) | 1. Wire Chromium `ProcessSingleton` probe/activate/claim into `aiden-desktop` (`singleton_electron` verified on real Electron + Rust builds).<br>2. Validate W10-1 signed packaging & real updater engines with real certs/Linux package tools (macOS `.app`/DMG/ZIP + `latest-mac.yml`, Linux AppImage/DEB/RPM + `latest-linux*.yml` + `pkexec` helper, all native helpers bundled).<br>3. Re-verify W10-2 runtime carryovers, W10-3 Bot pages parity, and W10-4 perf budgets/flake fixes on Linux/CI (offline verification landed).<br>4. Refresh React golden references (macOS + Linux container after updating `v01-hidden.mjs`/`run.mjs`/`run.sh` to current shipped pages and coupled golden hosts) and promote `rust-macos` + `rust-goldens-linux` to blocking CI.<br>5. Complete Real Packaged Build Acceptance Matrix (§6). | Stay on Electron; zero user impact. |
| **Phase 1: Internal & Canary Opt-In** | Dogfood signed/notarized Rust builds against real Electron profiles | Phase 0 exit checklist 100% green | Publish signed Rust builds as explicit opt-in GitHub pre-release / secondary download assets (separate artifact names, **not** overwriting `latest-mac.yml` / `latest-linux*.yml` or `Aiden-Agent-Beta-arm64.dmg`). Test Keychain reuse with production Developer ID, Electron→Rust profile launch, Bot SQLite migration, Remote phone reconnection, and manual rollback. | Quit Rust, restore `*.electron.bak` if any Bot session was migrated, reopen Electron. |
| **Phase 2: Dual-Publish Window** | Publish Electron and Rust binaries side by side for ≥ 2 release cycles | ≥ 14 days clean Phase 1 dogfooding with zero data-loss, Keychain-lockout, or updater bugs | Publish both Electron (default `latest-*.yml` feed) and signed Rust artifacts in the same GitHub Release with `SHA256SUMS` and SLSA v1 attestations (`docs/releasing.md`). Communicate opt-in migration guide and backup instructions in release notes (`docs/release-notes/v<version>.md`). | Users switch back to the Electron asset from the same release; profile remains readable. |
| **Phase 3: Default Cutover (Feed + Downloads)** | Make Rust/Rune the default desktop app for new downloads and automatic updates | Zero P0/P1 regressions across Phase 2 dual-publish; consumer contract (`homebrew-tap`, `aiden-website`, `download.chatwithaiden.com` redirect Worker) updated and verified | 1. Cut `Aiden-Agent-Beta-arm64.dmg`, Homebrew Cask, and `install.sh` over to the signed Rust artifacts.<br>2. Cut `latest-mac.yml`, `latest-linux.yml`, and `latest-linux-arm64.yml` over to the Rust ZIP / AppImage / DEB / RPM payloads so existing Electron installs auto-update seamlessly into the signed Rust app on next restart.<br>3. Keep the final Electron release artifacts published as an explicit manual rollback download link in release notes for 1–2 releases.<br>4. Keep `packages/cli` (`aiden serve`) publishing unchanged on npm until CLI retirement is decided separately. | **Feed rollback:** publish a newer SemVer patch release pointing `latest-*.yml` back to the Electron build (never overwrite an existing GitHub release tag, per `docs/releasing.md`), or instruct affected users to install the previous Electron DMG/DEB/RPM/AppImage and restore their profile backup (`*.electron.bak` for Bots). |
| **Phase 4: Electron Retirement & Removal** | Remove Electron build, packaging, and CI jobs once Rust has proven stable | ≥ 2 stable Rust default releases + ≥ 30 days with no rollback trigger and zero blocking parity regressions | 1. Freeze and archive Electron release jobs in `.github/workflows/release.yml` and remove Electron E2E/packaging from `CI required` (keeping `rust-parity` disabled only once TS sources are deleted, and preserving `protocol/`, `ios/`, `android/`, and `packages/cli` contracts).<br>2. Remove `main/`, `renderer/`, `electron-builder` config, and Electron-only `scripts/` in a dedicated, reviewed retirement PR.<br>3. Update `docs/ci.md`, `docs/releasing.md`, `docs/linux.md`, and remove `docs/plans/rust-rune-port-plan.md` from `docs/plans/README.md` once fully shipped. | Tag the final pre-removal commit (`electron-final`) before deleting `main/` and `renderer/`. |

### User backup & rollback procedure

1. **Before switching (recommended for Phase 1–2 testers):**
   - Quit Aiden completely (verify no `Aiden Agent` or `aiden-desktop` process is running).
   - Copy both the `<userData>` profile directory and the `<aidenConfigDir>` portable root privately while preserving permissions (`cp -a` on Linux, `cp -pR` on macOS):
     - macOS: `~/Library/Application Support/Aiden Agent` and `~/.aiden` (or `Aiden Agent Dev` and `~/.aiden-dev` for development profiles; if `AIDEN_CONFIG_DIR` is set to an absolute path, back up that directory instead of `~/.aiden`)
     - Linux: `${XDG_CONFIG_HOME:-~/.config}/Aiden Agent` and `~/.aiden` (or `Aiden Agent Dev` / `~/.aiden-dev` / `$AIDEN_CONFIG_DIR`)
   - Keep the backup local and private (`0700` dir / `0600` secret files); never share or upload it.
2. **Rolling back from Rust to Electron:**
   - Quit `aiden-desktop` completely (confirm `aiden-rust.lock` is released).
   - If any Bot was opened in Rust and migrated its Durable session, restore `<bot-dir>/session.sqlite.electron.bak` over `session.sqlite` (or restore the full pre-cutover backup).
   - Launch the Electron build; Rust-only files (`aiden-rust.lock`, `rust-ui-state.json`, `rust-runs/`, `bot-pending-changes.json`) are ignored by Electron.

---

## 6. Fake/Injected Tests vs Mandatory Real Packaged Build Verification

Automated unit, parity, and in-process `AppHarness` E2E suites use temp profiles, `MemoryKeyring`, loopback servers, and injected runners (`AGENTS.md` / `COMMON-V10.md`). Passing CI is **necessary but not sufficient** for cutover. Every item in the right column must be verified manually on real signed, notarized macOS (Apple silicon; Intel only if explicitly added to release CI) and Linux (x64 + arm64, X11 + Wayland) packages before Phase 3 cutover:

| Area | Proven by automated Rust tests (fake/injected) | Must be verified on real packaged builds |
| --- | --- | --- |
| Profile singleton & lease | `aiden-profile` flock lease tests; `singleton` unit tests on temp Unix sockets (`singleton_electron` is `#[ignore]`) | Real Electron ↔ Rust second-instance launch in both orders (`START`/`ACK` window focus, zero corruption), stale-lock recovery after `SIGKILL`. |
| Keychain / Secret Service | `MemoryKeyring` + `v10`/`v11` Safe Storage byte fixtures | Real macOS login Keychain read/write with production Developer ID (no unexpected repeated prompt; access-denied fails closed cleanly); real GNOME Keyring / `secret-service-authority` on Linux; KWallet fail-closed message. |
| Code signing & notarization | Packaging layout, plist/entitlements, checksums, fake command runner (W10-1) | `codesign --verify --deep --strict`, `spctl --assess -vv`, `xcrun notarytool` + stapled DMG/ZIP, Gatekeeper first-launch on clean macOS, SLSA `gh attestation verify` on all release assets. |
| Auto-updater & restart swap | Fake HTTP feed/download/stall/cancel/SHA-512, fake AppImage/`pkexec`/bundle-swap (W10-1) | Real Electron → Rust auto-update via `latest-mac.yml` (ZIP swap + relaunch), real Linux AppImage atomic replace, real DEB (`apt-get`) and RPM (`dnf`) upgrade via `pkexec` on Ubuntu & Fedora, plus rollback test. |
| Native helpers & OS permissions | Injected/fake helper runners (`FakeRunner`, mock brokers) | Real Apple Foundation Models Swift helper on macOS 26+, real CUA-S1 form-fill + Computer Use Accessibility/Screen Recording prompts + live kernel launch constraint on physical Mac (`docs/releasing.md`), real `global-shortcuts-portal` under Wayland, real Linux voice paste (`xdotool`/`wtype`) & audio playback, real `script(1)` terminal on Linux. |
| Bot computers & Browser sidecar | Fake Lume/SSH/RFB harnesses; loopback CEF tests | Real Lume Linux VM restore/start/VNC/SSH on physical Apple silicon Mac (manual-only trigger verified); real `Aiden Browser Engine.app` launch, Keychain cookie persistence, and Bot isolated browser credential boundary. |
| Remote Access & mobile clients | Loopback `aiden-remote-server` + contract fixture tests (rev 73) | Real LAN Bonjour (`dns-sd` / `mdns-sd`) + Tailscale reachability from physical iOS and Android apps already paired to Electron (zero re-pairing, SPKI pin preserved). |
| Diagnostics & PostHog | Local panic-hook child-process test (`aiden-analytics`), `NoopTransport` / loopback PostHog unit tests | Real packaged distribution build sends only registry events when opted in (zero network when opted out); panic dump writes `0600` JSON `.dmp` and never uploads; non-distribution build embeds zero PostHog key. |

---

## 7. Go / No-Go Exit Checklist (v1.0 Cutover)

Every item must be checked off with recorded evidence before advancing to **Phase 3 (Default Cutover)**. Items owned by sibling v1.0 workstreams are explicitly marked with their owner and current status (do not mark complete until merged and verified on `main`).

| # | Gate | Owner | Status | Required Evidence |
| --- | --- | --- | --- | --- |
| 1 | Parity ledger gate & static checks | Orchestrator / All | **Met at v0.7** (keep green) | `cargo xtask parity check --strict --milestone v0.7` (2,025 entries, 0 errors, 0 warnings), `cargo xtask arch-check` (0 problems), `cargo clippy --workspace --all-targets --locked -- -D warnings`, `npm run test:ci-policy`. |
| 2 | Signed packaging, helper bundling & real updater engines (macOS + Linux) | W10-1 / Release | **Implemented & reviewer-ACCEPT; real signing/packaging acceptance pending** | Wired desktop updater (`is_packaged`, `app-update.yml`, AppImage, `linux_package_eligible`), real feed/download/verify/install, all native helpers bundled & signed in offline tests, `rust/PACKAGING.md`; real packaged verification (§6) remains release/owner. |
| 3 | Desktop Chromium `ProcessSingleton` interop (`aiden-desktop` ↔ Electron) | Pre-cutover engineering (Phase 0) | **Open (Blocker)** | `aiden-desktop` calls `aiden_profile::singleton::{probe,activate,claim}`; `singleton_electron` passes both directions on real Electron + Rust builds. |
| 4 | Runtime carry-overs (stalled SSE quit, Linux helpers/voice/terminal, v0.2 carryovers) | W10-2 | **Implemented & reviewer-ACCEPT; Linux-only desktop runs pending** | App-level quit cancels stalled SSE cleanly; Linux portal off UI thread; Linux voice/sounds/`script(1)`/`pkexec` verified offline/injected (real Linux desktop runs pending); fork-summary branch ids, MCP idle sweep, phone `decideOwedTurnApproval`, Find fingerprint, model picker popover resolved (plan 8.10). |
| 5 | Bot pages & runtime parity against Electron (plan §8.7) | W10-3 | **Implemented & reviewer-ACCEPT** | Sidebar replacement, resizable/saved Bot panel, bubble shrink (themed-card limitation), paired-computer Bot chat parity, watch rows, shared Composio/OAuth connection setup, local-time spending months, wake/focus/Linux-net retries (native unlock pending), onboarding Bots art, `aiden.execution-binding` migration. |
| 6 | Performance budgets & parallel-e2e flake stabilization | W10-4 | **Implemented & reviewer-ACCEPT** | Working opt-in `--profile manual` perf targets + budgets documented (`rust/PERFORMANCE.md`); known parallel-e2e flakes (`background_jobs`, `voice_dictation`, `inline_visuals`, `design_app_status`, server lease) root-caused and fixed; real-CEF 6 s timeout under extreme CPU load remains CI serial-grouping follow-up. |
| 7 | React golden-reference refresh & blocking golden CI | W10-5 (analysis/residuals) + Orchestrator (capture & CI flip) | **Analysis/UI fixes done; capture & CI flip pending Orchestrator** | `v01-hidden.mjs` + `run.mjs`/`tools/linux/run.sh` milestones need updating past v0.4/v0.3; macOS & Linux references recaptured; `rust-macos` and `rust-goldens-linux` green and added to `jobs.required.needs` + `scripts/check-ci-policy.test.mjs` + `docs/ci.md`. |
| 8 | Explicit Windows v1.0 decision & honest platform reporting | W10-5 | **Decided (Unsupported for v1.0)** | Documented in §1, `docs/plans/rust-rune-port-plan.md`, `rust/README.md`, `aiden-core/src/platform.rs`, and `aiden-profile/src/runtime_mode.rs`. |
| 9 | Real packaged macOS + Linux acceptance & consumer contract | Release / Owner | **Pending Phase 1–2** | All rows in §6 signed off on physical Apple silicon Mac + Linux x64/arm64; `homebrew-tap`, `aiden-website`, and `download.chatwithaiden.com` verified; SLSA v1 attestations verified. |
