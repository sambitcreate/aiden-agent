# Packaging, Signing, Notarization, and Updates (`aiden-desktop`)

This document describes the v1.0 Rust/Rune desktop packaging, helper bundling, signing, notarization, and in-app update pipeline for **macOS** and **Linux**.

> **Offline & manual-only guarantee:** `cargo xtask package` never downloads binaries, models, AppImage runtimes, or catalogs from the network. All native helpers, vendored bundles, and model catalogs must be built or staged beforehand using the existing scripts. Distribution analytics (`AIDEN_POSTHOG_PROJECT_KEY`) are only compiled in when `--features distribution` is explicitly enabled during the release `cargo build`.

---

## 1. Prerequisites & Helper Build Artifacts

Packaging copies only allowlisted production artifacts from existing build outputs and refuses `*-test`, `*-fixture`, `*.stamp`, or secret files.

### Common prerequisites (macOS + Linux)
1. **Bump workspace version first:** update `[workspace.package] version` in `rust/Cargo.toml` to the exact release version (e.g. `"1.0.0"`) before building. `cargo xtask package` fails closed if `--version` differs from `rust/Cargo.toml` or `<binary> --version`, preventing a packaged build from reporting a stale version and re-offering the same update in a loop.
2. Validate the bundled models snapshot offline:
   ```sh
   cd rust && cargo xtask catalog check
   ```
3. Ensure native speech libraries (`@transcribe-cpp/*` and `sherpa-onnx-*`) are installed under `node_modules/` (or pass `--speech-packages-dir <dir>`):
   - macOS `arm64`: `@transcribe-cpp/darwin-arm64-metal/libtranscribe.dylib` + `sherpa-onnx-darwin-arm64/libsherpa-onnx-c-api.dylib`
   - macOS `x64`: `sherpa-onnx-darwin-x64/libsherpa-onnx-c-api.dylib`
   - Linux `x64`: `@transcribe-cpp/linux-x64-cpu-vulkan/libtranscribe.so` + `sherpa-onnx-linux-x64/libsherpa-onnx-c-api.so`
   - Linux `arm64`: `@transcribe-cpp/linux-arm64-cpu-vulkan/libtranscribe.so` + `sherpa-onnx-linux-arm64/libsherpa-onnx-c-api.so`
   The phone's visual viewer (`build/renderer/visual-viewer/viewer.{js,css}`, from `npm run build`) and both `THIRD_PARTY_NOTICES.md` files (the repository's and `rust/`'s) are mandatory too.
4. Build `aiden-desktop` in release mode, on macOS through `rust/tools/rustc-release-wrapper.sh`. It keeps the unwind tables within the budget (`package macos` refuses the binary otherwise) and the builder's folders out of the binary. Cargo does not notice when a wrapper is switched on, so it needs a target folder no other build uses. Put this in front of each `cargo build` below on macOS (not in front of the browser engine's, whose script wants the usual folder):
   ```sh
   RUSTC_WRAPPER="$PWD/tools/rustc-release-wrapper.sh" CARGO_TARGET_DIR="$PWD/target/shipped" cargo build …
   ```
   - Non-distribution (zero PostHog key — `package audit` fails closed if any `phc_` key is present, except the maker's own inside a vendor program with the pinned SHA-256):
     ```sh
     cd rust && cargo build --release --locked -p aiden-desktop --bin aiden-desktop
     ```
   - Distribution build (only when `AIDEN_POSTHOG_PROJECT_KEY` is explicitly supplied by the release CI environment):
     ```sh
     cd rust && AIDEN_DISTRIBUTION_BUILD=1 cargo build --release --locked -p aiden-desktop --bin aiden-desktop --features distribution
     ```

### macOS helper prerequisites
Run the existing repo scripts on macOS to populate `build/native/`, `build/computer-use/`, and `build/bot-computers/`:
- `npm run computer-use:vendor` → `build/computer-use/CuaDriver.app` (pinned upstream Developer ID signature; **never re-signed**)
- `npm run computer-use:vendor` for Linux arm64 → `build/computer-use/cua-driver-linux-arm64/cua-driver`, the driver a Bot computer (a Linux machine) gets; its SHA-256 must be the one in `resources/computer-use/cua-driver-linux-arm64-artifact.json`
- `npm run bot-computers:vendor` → `build/bot-computers/lume.app` (pinned upstream Developer ID signature + `vm.networking` provisioning profile; **never re-signed**)
- `npm run generative-ui:vendor` → `resources/generative-ui/`
- `npm run build:native`, again after every change in `native/` (packaging cannot see that a helper is older than the app) → `build/native/` containing all 7 minimal-entitlement helpers + 2 Swift helper apps:
  - `aiden-imcp-launcher` (installed to both `Contents/Helpers/aiden-imcp-launcher` and `Contents/MacOS/aiden-imcp-launcher` for Rust sibling lookup)
  - `aiden-lease-flock`
  - `aiden-subagent-run-store`
  - `aiden-subagent-file-mutator`
  - `aiden-subagent-shell-runner`
  - `aiden-worktree-remover`
  - `aiden-worktree-file-io`
  - `Aiden Foundation Models Helper.app`
  - `Aiden CUA-S1 Forms Helper.app`
- `aiden-pty`, the terminal helper, is a cargo binary of this workspace. `xtask package` takes it from the folder `--binary` is in, so build both: `cargo build --release --locked -p aiden-terminal --bin aiden-pty`
- Browser sidecar: `cd rust && cargo xtask build-browser-engine --release` → `rust/target/Aiden Browser Engine.app` (bundled into `Contents/Frameworks/Aiden Browser Engine.app`; required by default when `--distribution` is set unless `--allow-missing-browser-engine` is explicitly passed, or when `--require-browser-engine` is set). Because `bundle-macos.sh` defaults to ad-hoc signing without hardened runtime, `cargo xtask package macos` re-signs all nested CEF libraries, `Chromium Embedded Framework.framework`, all five `aiden-browser-engine Helper*.app` bundles, and outer `Aiden Browser Engine.app` strictly inside-out with Developer ID + `--options runtime --timestamp`.

### Linux helper prerequisites
Build the 7 native Linux ELF helpers for the target architecture (`x64` or `arm64`) under `build/native/`:
- `aiden-global-shortcuts-portal` (installed to both `Helpers/aiden-global-shortcuts-portal` and `<install_root>/aiden-global-shortcuts-portal` for Rust `dictation.rs` sibling lookup)
- `aiden-secret-service-authority`
- `aiden-worktree-remover`
- `aiden-lease-flock` (after each file save the app asks it whether another program still has the old file open)
- `aiden-subagent-run-store`
- `aiden-subagent-file-mutator`
- `aiden-subagent-shell-runner`
- `aiden-pty` (terminal helper, cargo-built beside `--binary` as on macOS)
- Root-run DEB/RPM package update installer script is copied automatically from `scripts/aiden-package-install.sh` → `Helpers/aiden-package-install` (mode `0755`).

---

## 2. Deterministic Bundle & Package Layouts

### macOS (`Aiden Agent.app`)
```text
Aiden Agent.app/
  Contents/
    Info.plist                                   # CFBundleIdentifier=com.sambitcreate.aiden-agent
    MacOS/
      aiden-desktop                              # 0755
      aiden-imcp-launcher                        # 0755 (sibling lookup)
    Frameworks/
      Aiden Browser Engine.app/                  # optional CEF sidecar
    Helpers/
      aiden-imcp-launcher                        # 0755, hardened runtime + minimal entitlements
      aiden-lease-flock                          # 0755, hardened runtime + minimal entitlements
      aiden-pty                                  # 0755, hardened runtime + minimal entitlements (identifier `aiden-pty`)
      aiden-subagent-file-mutator                # 0755, hardened runtime + minimal entitlements
      aiden-subagent-run-store                   # 0755, hardened runtime + minimal entitlements
      aiden-subagent-shell-runner                # 0755, hardened runtime + minimal entitlements
      aiden-worktree-file-io                     # 0755, hardened runtime + minimal entitlements
      aiden-worktree-remover                     # 0755, hardened runtime + minimal entitlements
      Aiden Foundation Models Helper.app/        # hardened runtime + inherited entitlements
      Aiden CUA-S1 Forms Helper.app/             # hardened runtime + inherited entitlements
      CuaDriver.app/                             # broker + bundle Dev-ID signed (minimal); pinned cua-driver untouched
      lume.app/                                  # upstream signature + entitlements preserved (verified before & after)
    Resources/
      app-icon.icns
      app-icon.png
      app-icon-monochrome.png
      app-update.yml                             # written only with --enable-auto-updates
      model-capabilities.json                    # offline-validated snapshot
      generative-ui/                             # mandatory
      design-app-template/                       # mandatory
      design-board-runner/                       # mandatory
      visual-viewer/{viewer.js,viewer.css}       # mandatory (visuals on a paired phone)
      THIRD_PARTY_NOTICES.md                     # mandatory
      THIRD_PARTY_NOTICES.rust.md                # mandatory (rust/THIRD_PARTY_NOTICES.md)
      trial-copy                                 # only with --trial
      speech/silero_vad.onnx                     # mandatory
      @transcribe-cpp/<platform>-<arch>/         # mandatory native speech library (Mach-O verified & signed)
      sherpa-onnx-<platform>-<arch>/             # mandatory native speech library (Mach-O verified & signed)
      computer-use/{cua-driver-artifact.json,LICENSE.cua-driver.md}
      bot-computers/{lume-artifact.json,LICENSE.lume.md}
      bot-computers/cua-driver-linux-arm64/cua-driver       # 0644, hash-checked against its artifact file
      bot-computers/cua-driver-linux-arm64-artifact.json
```

### Linux (AppImage / DEB `/opt/Aiden Agent` / RPM `/opt/Aiden Agent`)
```text
<install_root>/
  aiden-agent                                    # 0755 (aiden-desktop binary)
  aiden-global-shortcuts-portal                  # 0755 (sibling lookup for dictation)
  Helpers/
    aiden-global-shortcuts-portal                # 0755
    aiden-lease-flock                            # 0755
    aiden-package-install                        # 0755 (scripts/aiden-package-install.sh)
    aiden-pty                                    # 0755 (terminal helper)
    aiden-secret-service-authority               # 0755
    aiden-subagent-file-mutator                  # 0755
    aiden-subagent-run-store                     # 0755
    aiden-subagent-shell-runner                  # 0755
    aiden-worktree-remover                       # 0755
  resources/
    app-icon.png
    app-icon-monochrome.png
    app-update.yml                               # written only with --enable-auto-updates
    model-capabilities.json
    package-type                                 # "appimage", "deb", or "rpm"
    generative-ui/                               # mandatory
    design-app-template/                         # mandatory
    design-board-runner/                         # mandatory
    visual-viewer/{viewer.js,viewer.css}         # mandatory
    THIRD_PARTY_NOTICES.md                       # mandatory
    THIRD_PARTY_NOTICES.rust.md                  # mandatory
    speech/silero_vad.onnx                       # mandatory
    @transcribe-cpp/linux-<arch>-cpu-vulkan/     # mandatory native speech library (ELF verified)
    sherpa-onnx-linux-<arch>/                    # mandatory native speech library (ELF verified)
```
- **Desktop entry:** `com.sambitcreate.aiden-agent.desktop` (`Name=Aiden Agent`, `Icon=aiden-agent`, `Categories=Development;`).
- **DEB package:** `Package: aiden-agent`, `Architecture: amd64|arm64`, built with `/usr/bin/dpkg-deb --root-owner-group --build`.
- **RPM package:** `Name: aiden-agent`, built with `/usr/bin/rpmbuild -bb --target x86_64|aarch64`.
- **AppImage:** built only with a caller-supplied preinstalled `--appimagetool <path>` (never downloaded).
- **Payload inventory:** deterministic schema-v1 `inventory-<format>-<arch>.json` (sorted paths, SHA-256 per regular file, zero symlinks, zero group/other-writable entries).
- **Linux CEF browser sidecar note:** Only macOS `rust/apps/aiden-browser-engine/scripts/bundle-macos.sh` currently produces a packaged CEF sidecar; `packaging/linux.rs` does not yet bundle a Linux CEF `aiden-browser-engine` sidecar.

---

## 3. Release Invocations

### macOS trial copy
A copy to try beside an installed Aiden, signed ad hoc, for this Mac only (`rust/TRY-IT.md` is the page for the person who tries it):
```sh
cd rust && cargo xtask package macos \
  --version 0.1.0 --arch arm64 \
  --binary target/shipped/release/aiden-desktop \
  --output ../build/try-package \
  --sign-identity - --trial --allow-missing-vendor-apps
```
- `--trial` builds `Aiden Agent Trial.app` with its own bundle id (`com.sambitcreate.aiden-agent.trial`) and no `aiden://` registration, and writes `Resources/trial-copy`. The app sees that file and always uses `~/Library/Application Support/Aiden Agent Trial`, `~/.aiden-trial` and the Keychain item `Aiden Agent Trial Safe Storage`, as a development profile: no global shortcuts, no updates, the development Remote and MCP ports. Its two Bot access entries in the Keychain have the installed app's names and an account of their own, made from the folder's path; whoever deletes the folder has to delete them too (commands in `TRY-IT.md`), or the next trial copy keeps its Bots off.
- `--allow-missing-vendor-apps` packages without `CuaDriver.app`, `lume.app` or the Linux driver if they were never vendored on this Mac, and prints which were left out.
- `--require-browser-engine` stops when the browser engine is missing. Without it the app is packaged without a browser, and only a warning says so.
- `--browser-engine <app>` takes the browser engine from another place than `rust/target/Aiden Browser Engine.app`.
- `--distribution` and `--enable-auto-updates` refuse `--trial` and `--allow-missing-vendor-apps`.
- **Without `--trial` a release package is the real app:** opened by a double click it uses the installed Aiden's own profile (`docs/electron-cutover.md`).

### macOS signed & notarized release
```sh
cd rust && cargo xtask package macos \
  --version 1.0.0 \
  --arch arm64 \
  --binary target/shipped/release/aiden-desktop \
  --output ../release/rust-macos \
  --distribution \
  --enable-auto-updates \
  --archives \
  --sign-identity "Developer ID Application: <name on the certificate> (5WP229CBB8)" \
  --notarize-keychain-profile "aiden-notary"
```
Supported notarization flags (configure **exactly one** strategy; matches `scripts/check-macos-release.mjs`):
- Keychain profile: `--notarize-keychain-profile <profile>` (optional `--notarize-keychain <path>`)
- App Store Connect API key: `--notarize-api-key <p8-path> --notarize-api-key-id <id> --notarize-api-issuer <uuid>`
- Apple ID: `--notarize-apple-id <email> --notarize-password-file <file> --notarize-team-id 5WP229CBB8`

Signing & notarization sequence (fixed absolute paths, no shell; `--distribution` and `--enable-auto-updates` enforce Developer ID preflight + credentials and fail closed without them):
1. Reconcile `--version` against `rust/Cargo.toml` and `<binary> --version`, and run `check_macos_release_preflight` (verifying keychain Developer ID Application identity for `5WP229CBB8` and exactly one notarization credential strategy).
2. Audit the staged `.app` tree for forbidden files (`.env`, `.p12`, `.pfx`, `.pem`, `.key`, `.p8`, `id_rsa`, `id_ed25519`, `*-test`, `*-fixture`, `*.stamp`, shared-writable modes), private key PEM headers, and `phc_` PostHog project keys outside the pinned vendor programs (exact path and SHA-256) and the main `--distribution` binary.
3. Verify pinned `CuaDriver.app/Contents/MacOS/cua-driver` (exact SHA-256 + upstream designated requirement) and `lume.app` (exact byte size + SHA-256 + upstream requirement + `com.apple.security.virtualization` & `com.apple.vm.networking` entitlements) **before** signing.
   The load commands of every program and library in the bundle are read as well: each must name a system library or one inside the bundle, never a folder of the build Mac or Homebrew.
4. When `Contents/Frameworks/Aiden Browser Engine.app` is bundled, sign its nested code strictly inside-out with `--options runtime --timestamp`: nested `.dylib`/`.so` and `.app`/`.xpc` inside `Chromium Embedded Framework.framework` → `Chromium Embedded Framework.framework` → all five `aiden-browser-engine Helper*.app` bundles (`entitlements.mac.inherit.plist`) → outer `Aiden Browser Engine.app` (`entitlements.mac.inherit.plist`). Then sign bundled speech `.dylib` files (`--options runtime --timestamp`) and both first-party Swift helper `.app` bundles (`Aiden Foundation Models Helper.app`, `Aiden CUA-S1 Forms Helper.app`) with `--options runtime --timestamp --entitlements resources/entitlements.mac.inherit.plist`.
5. Sign all 8 minimal-entitlement CLI helpers (including `Contents/MacOS/aiden-imcp-launcher`), `CuaDriver.app/Contents/MacOS/aiden-cua-broker`, and `CuaDriver.app` itself with `--options runtime --timestamp --entitlements resources/entitlements.computer-use.plist` (never touching pinned `cua-driver` or `lume.app`). `aiden-pty` is signed with `--identifier aiden-pty`, and a `--distribution` build then verifies the requirement the app checks before it starts the helper (that identifier and Aiden's team); with any other signature terminals fall back to `script(1)` and end with the app.
6. Sign `Aiden Agent.app` with `--options runtime --timestamp --entitlements resources/entitlements.mac.plist`.
7. Re-verify pinned `cua-driver` and `lume.app` (untouched) and run `/usr/bin/codesign --verify --deep --strict --verbose=2` on `Chromium Embedded Framework.framework`, all five `aiden-browser-engine Helper*.app` bundles, `Aiden Browser Engine.app`, `aiden-cua-broker`, `CuaDriver.app`, and `Aiden Agent.app`.
8. Build a temporary `.notarize-submission.zip` (`/usr/bin/ditto -c -k --norsrc --noextattr --keepParent`, emitting zero `__MACOSX` AppleDouble entries), submit to `/usr/bin/xcrun notarytool submit --wait`, staple `Aiden Agent.app` (`/usr/bin/xcrun stapler staple` + `stapler validate`), run `/usr/sbin/spctl --assess --type execute --verbose=4`, and delete the temporary ZIP.
9. **After** `Aiden Agent.app` is stapled, create the final `Aiden-Agent-<v>-<arch>-mac.zip` (`/usr/bin/ditto -c -k --norsrc --noextattr --keepParent`, preserving stapled `Contents/CodeResources` without `__MACOSX` xattr entries) and `Aiden-Agent-Beta-<v>-<arch>.dmg` (`/usr/bin/hdiutil`), notarize/staple the DMG, and emit `latest-mac.yml` and `SHA256SUMS` over the final post-staple archives.

### Linux release (AppImage + DEB + RPM)
```sh
cd rust && cargo xtask package linux \
  --version 1.0.0 \
  --arch x64 \
  --binary target/shipped/release/aiden-desktop \
  --output ../release/rust-linux-x64 \
  --distribution \
  --enable-auto-updates \
  --build-packages \
  --appimagetool /usr/local/bin/appimagetool
```
Omit `--build-packages` for stage-only layout + inventory generation (useful on non-Linux hosts or pre-packaging checks).

### Standalone bundle audit
```sh
cd rust && cargo xtask package audit --dir ../release/rust-macos/"Aiden Agent.app"
cd rust && cargo xtask package audit --dir ../release/rust-linux-x64/stage-deb-x64/opt/"Aiden Agent" --linux
```
On macOS this covers the file tree and the libraries every program loads.

---

## 4. Update Feeds & In-App Updater Contract

When `--enable-auto-updates` is set, packaging embeds `app-update.yml`:
```yaml
provider: generic
url: https://github.com/sambitcreate/aiden-agent/releases/latest/download
updaterCacheDirName: aiden-agent-updater
```
And emits platform feeds matching `aiden-updater::feed`:
- **macOS:** `latest-mac.yml` referencing `Aiden-Agent-<v>-<arch>-mac.zip` (base64 SHA-512 + exact byte size).
- **Linux x64:** `latest-linux.yml` referencing `Aiden-Agent-<v>-x86_64-linux.AppImage`, `Aiden-Agent-<v>-amd64-linux.deb`, `Aiden-Agent-<v>-x86_64-linux.rpm` (with legacy top-level `path`/`sha512` pointing to the AppImage).
- **Linux arm64:** `latest-linux-arm64.yml` referencing `Aiden-Agent-<v>-arm64-linux.AppImage`, `Aiden-Agent-<v>-arm64-linux.deb`, `Aiden-Agent-<v>-aarch64-linux.rpm`.

### Runtime eligibility (`aiden-updater::detect`)
- **Source / development builds:** `is_packaged == false` or `AIDEN_RUNTIME_PROFILE=development` or missing `app-update.yml` → **zero update traffic**, no backend loaded, no background timers, manual checks report `Unavailable` ("Updates unavailable in this build").
- **macOS packaged production `.app`:** release binary inside `*.app/Contents/MacOS/aiden-desktop` with `Contents/Resources/app-update.yml` → selects only exact-arch or universal ZIP (never a mismatched single-arch ZIP), downloads verified ZIP via `aiden-net-trust` HTTPS with prompt `CancellationToken` abort and bounded CDN re-resolution, validates ZIP central directory + local headers (rejecting traversal, symlinks, special files, setuid, case-insensitive duplicates, mismatches, bombs, and out-of-scope entries while tolerating strictly scoped `__MACOSX/Aiden Agent.app/.../._*` AppleDouble metadata) + `Info.plist` version + `CFBundleExecutable` Mach-O architecture + `codesign --verify --deep --strict` + `codesign -dvvv` (`Authority=Developer ID Application:`, `TeamIdentifier=5WP229CBB8`, `CodeDirectory ... flags=0x...(runtime)`) + `xcrun stapler validate` + `spctl --assess`, then quits cleanly, releases `ProfileLease` (`<userData>/aiden-rust.lock`), swaps atomically with rollback on failure, and relaunches after lease release (or swaps quietly without relaunch on ordinary quit).
- **Linux AppImage:** mounted regular single-link type-2 AppImage (`APPIMAGE` / `APPDIR` / `/proc/self/mountinfo` `fuse|fuse.*|squashfs`) with `resources/app-update.yml` → pins inode identity, downloads verified AppImage, quits cleanly and drops `ProfileLease`, atomically replaces preserving filename and mode `0755`, and relaunches with `APPIMAGE_SILENT_INSTALL=true` (or swaps quietly without relaunch on ordinary quit).
- **Linux DEB / RPM:** system-owned install under protected root-owned non-writable ancestors with `resources/package-type` (`deb` or `rpm`), `resources/app-update.yml`, `Helpers/aiden-package-install`, and fixed absolute package tools (`/usr/bin/pkexec`, `/usr/bin/apt-get`, `/usr/bin/dpkg-deb`, `/usr/bin/dpkg-query`, `/usr/bin/dnf`, `/usr/bin/rpm`) → installs **only** on explicit "Update and restart" off the UI thread (never on ordinary quit), re-verifying eligibility and SHA-512/version as root via `Helpers/aiden-package-install`, reading back the installed version, and only on success quitting and dropping `ProfileLease` before spawning the upgraded executable (on Polkit cancel or failure, the current app stays open and reports the error).

---

## 5. Audit Scope & Remaining CI / Owner Setup

What is verified offline in this repository (`cargo test --locked -p aiden-updater`, `-p aiden-xtask --test packaging`, `-p aiden-desktop --lib`, `-p aiden-feature-settings --test parity`):
- Packaged/source detection matrix, `app-update.yml` & feed YAML round-trip, SemVer/downgrade/prerelease gates, URL query-string redaction, loopback HTTP download/redirect/Range/progress/cancel/stall-watchdog/SHA-512 verification.
- macOS ZIP central-directory traversal/bomb rejection, fixed-argv `codesign`/`notarytool`/`stapler`/`spctl`/`ditto`/`hdiutil` verification, bundle swap & rollback with injected runners.
- Linux AppImage atomic replace, DEB/RPM `pkexec` fixed-argv/exit-code/version-readback/root-vs-non-root handling, deterministic payload inventories, and secret/permission/cross-platform leak audits.

What remains external CI / repository-owner setup (cannot be run inside offline tests):
1. **Apple Developer ID certificate & notarization credentials:** Provision `Developer ID Application: ... (5WP229CBB8)` in the macOS release runner keychain (or `CSC_LINK` / `CSC_KEY_PASSWORD`) and configure one notarization credential strategy (`APPLE_KEYCHAIN_PROFILE` or App Store Connect API key).
2. **Linux release runners & preinstalled packaging tools:** Run `cargo xtask package linux --build-packages` on Linux x64 and arm64 runners with `dpkg-deb`, `rpmbuild`, and a pinned preinstalled `appimagetool` (no network download at package time).
3. **GitHub Actions release workflow integration & GitHub Releases publication:** Wire `cargo build --release --features distribution` + `cargo xtask package macos|linux` into the release workflow (with `AIDEN_POSTHOG_PROJECT_KEY` injected only on tagged distribution builds) and upload all archives, `latest-mac.yml`, `latest-linux*.yml`, and `SHA256SUMS` to `https://github.com/sambitcreate/aiden-agent/releases`.
4. **Live smoke tests on real signed artifacts:** Execute a real Gatekeeper/notarization launch check on a clean macOS host and live AppImage + DEB (`apt-get`) + RPM (`dnf`) upgrade smoke tests in Linux containers/VMs against a staged GitHub release. Also finish a task while another app is in front: macOS asks once whether Aiden may send notifications, the banner carries Aiden's name and icon, and a click opens the task's chat, also with the window closed (Linux: the same without the question, through the desktop's notification service).
