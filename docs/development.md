# Development and architecture

This guide covers building, running, testing, and packaging Aiden Agent from a source checkout.

## Architecture

```text
React renderer
    │ allowlisted context bridge
    ▼
Electron preload
    │ typed IPC and notifications
    ▼
Electron main process
    ├── Pi agent and model adapters
    ├── workspace-scoped tools, Git, review, and terminal
    ├── encrypted credentials and local JSON stores
    ├── MCP, attachments, search, and voice
    └── hardened native helpers, plus macOS-only Apple model and Computer Use helpers
```

Core technologies include Electron 43, React 19, TypeScript, Vite, Tailwind CSS, TanStack Router and Query, Radix UI, the Pi agent runtime, Swift, and Rust.

## Requirements

- macOS or a glibc 2.34+ x64/arm64 Linux desktop
- Node.js 22.22 or newer and npm (CI pins `22.23.4`; use the newest release of your Node line)
- A C17 compiler (`clang`/`gcc` or Xcode Command Line Tools), plus `pkg-config`, `libsecret-1` headers (`libsecret-1-dev`), and `gio-unix-2.0` headers (`libglib2.0-dev`) on Linux (`rpm` and `libselinux1-dev` for Linux packaging checks)
- Rust and Cargo with the `rustfmt` and `clippy` components (`rustup`, in `~/.cargo/bin` or on `PATH`, or set `CARGO`; `cargo`, `rust`, `rustfmt`, and `clippy` on Fedora) for `npm run check:rust` (`npm run verify:static`), macOS Computer Use helper tests, packaged macOS builds, and Linux `native/linux-managed-payload` contract tests (`npm run test:linux-contracts`)
- A full Xcode installation for macOS native helpers (`npm run build:native` / `npm run package`), with Xcode 26 or newer required for Apple Foundation Models builds
- An Apple signing identity only for packaged macOS distribution builds

## Run locally

```bash
npm install
npm run dev
```

`npm run dev:sink` opens the development-only component sink, a page of every shared UI primitive in its states with a theme preset and Light/Dark toolbar. See [Component sink](design-guide.md#component-sink).

The development launcher prepares a platform-appropriate **Aiden Agent Dev** runtime that can run beside the installed **Aiden Agent** app. Development uses separate app-data, Chromium session, log, crash, and `~/.aiden-dev` roots; it does not copy production data, register global shortcuts, register the `aiden://` OS URL handler, or check the production update feed by default. Set `AIDEN_DEV_GLOBAL_SHORTCUTS=1` only when a development run intentionally needs the global bindings, and set `AIDEN_DEV_DEEP_LINK_PROTOCOL=1` only when a development or E2E run intentionally needs to register Aiden as the OS handler for `aiden://` (otherwise it would take links from an installed production Aiden Agent). See [Chat links and cross-workspace search](chat-links.md).

Native builds discover the newest compatible full Xcode without changing the machine-wide `xcode-select` setting; `DEVELOPER_DIR` remains available as a per-command override.

## Companion clients and headless server

- **iOS and iPadOS (`ios/`)** — Aiden On The Go is distributed through TestFlight only (GitHub Releases do not publish an IPA). Open `ios/AidenOnTheGo.xcodeproj` or follow [`ios/README.md`](../ios/README.md).
- **Android (`android/`)** — Validation runs separately from the desktop release; relevant merges to `main` attest and upload `aiden-on-the-go-debug-apk-<sha>-<run_id>-<run_attempt>` (`app-debug.apk` and `app-debug.apk.sha256`) as a 14-day GitHub Actions workflow artifact. Before sideloading an extracted main-branch artifact, check its SHA-256 digest and verify SLSA v1 provenance against the reviewed 40-character `main` commit with `gh` 2.68+:

  ```bash
  approved_commit=REPLACE_WITH_APPROVED_40_CHARACTER_COMMIT
  (cd /absolute/path/to/extracted-apk && sha256sum --check app-debug.apk.sha256)
  for subject in /absolute/path/to/extracted-apk/app-debug.apk.sha256 /absolute/path/to/extracted-apk/app-debug.apk; do
    gh attestation verify "$subject" \
      --hostname github.com \
      --repo sambitcreate/aiden-agent \
      --cert-identity https://github.com/sambitcreate/aiden-agent/.github/workflows/ci.yml@refs/heads/main \
      --cert-oidc-issuer https://token.actions.githubusercontent.com \
      --source-ref refs/heads/main \
      --source-digest "$approved_commit" \
      --signer-digest "$approved_commit" \
      --deny-self-hosted-runners \
      --predicate-type https://slsa.dev/provenance/v1 \
      --format json
  done
  ```

  See [`android/README.md`](../android/README.md).

- **Headless server (`packages/cli/`)** — `aiden serve` is a daemon for paired phones and Macs, and `aiden run` does one task from standard input and exits. There is no interactive terminal UI. Build it from a clone, or verify the attested `aiden-server-keyed-{linux-x64,linux-arm64,darwin-arm64}-<sha>-<run_id>-<run_attempt>` workflow artifact (`server-bundle.yml@refs/heads/main`), following [`packages/cli/README.md`](../packages/cli/README.md).
- **Marketing website (`website/`)** — Self-contained Vite + React static site for `chatwithaiden.com` and the `download.chatwithaiden.com` redirect Worker, deployed to Cloudflare Workers via `.github/workflows/website.yml` independently of desktop, mobile, and CLI builds. Local `.githooks/pre-push` still runs root `verify:static`; run `cd website && npm test && npm run build && npm run check:worker` to verify website changes locally. See [`website/README.md`](../website/README.md).

## Verify changes

```bash
npm run verify:static              # runs test:ci-policy, format:check, type-check, type-check:e2e, type-check:cli, check:rust, lint, check:aiden-rules, check:frozen-migrations, and check:knip
npm test                           # full CI suite (includes lanes needing Ruby, Cargo, Playwright Chromium)
npm run test:ci-policy             # multi-ecosystem CI manifest inventory, routing, and workflow policy checks
npm run build:native               # macOS + Xcode only (Apple Foundation Models and CUA-S1 Swift helpers)
npm run test:native                # macOS + Xcode 26+ only (Apple Foundation Models Swift tests)
npm run test:form-fill:native      # macOS + Xcode only (CUA-S1 form-fill Swift tests)
npm run test:subagent-worker-smoke # Electron build + pinned subagent inference worker smoke
npm run test:cli                   # headless server (packages/cli) lint, type-check, keyless build, and test suite
npm run type-check
npm run type-check:cli             # headless server (packages/cli) TypeScript check
npm run check:rust                 # Rust cargo fmt and clippy static checks for native crates
npm run format:check      # check formatting with oxfmt (run `npm run format` to write fixes)
npm run lint
npm run build
```

`npm run verify:static` runs every portable CI policy and static gate with bounded parallelism: `npm run test:ci-policy`, `npm run format:check`, `npm run type-check`, `npm run type-check:e2e`, `npm run type-check:cli`, `npm run check:rust`, `npm run lint`, `npm run check:aiden-rules`, `npm run check:frozen-migrations`, and `npm run check:knip`. Running `npm install` configures repository-local `core.hooksPath` to `.githooks` (when no effective `core.hooksPath` is already configured), where `.githooks/pre-commit` checks staged index contents (`oxfmt`, `cargo fmt`, `eslint`, `check:aiden-rules`, and `test:ci-policy` when policy surfaces are staged) and `.githooks/pre-push` runs `npm run verify:static` for non-delete pushes with repository-scoped Git variables such as `GIT_DIR` cleared (Git exports `GIT_DIR` to hooks in linked worktrees, and a test's scratch `git init` would otherwise re-initialize the shared repository as bare). Tests that create throwaway repositories should still strip those variables from the environment they pass to `git`.

For Android changes, run from `android/`:

```bash
./gradlew :app:testDebugUnitTest :app:lintDebug :app:lintRelease :app:assembleRelease :app:compileDebugAndroidTestKotlin
```

Kotlin compiler warnings and deterministic Android Lint warnings fail the build. `allWarningsAsErrors` is backed by the `aidenAllWarningsAsErrors` Gradle property, which defaults to `true` (pass `-PaidenAllWarningsAsErrors=false` only to bypass an upstream toolchain warning temporarily), and CI policy pins the exact informational lint checks and rejects baselines, `disable`, and `lintConfig` overrides. See [android/README.md](../android/README.md).

Configure `git config blame.ignoreRevsFile .git-blame-ignore-revs` once per clone so local `git blame` ignores bulk formatting commits. When updating an open PR branch across `main`, merge `origin/main` rather than rebasing, then run `npm run format`.

For faster local iteration, run incremental split typechecks (`npm run type-check:main`, `npm run type-check:renderer`), related tests (`npm run test:changed`, `npm run test:changed -- --base origin/main`, `npm run test:related -- <paths>`), or a scoped lane (`npm run test:ci:core-git`, `npm run test:ci:runtime-subagents`, or `npm run test:ci:renderer-other`).

For Playwright Electron E2E runs:

- On macOS, run window-opening E2E suites off-screen in a Cua Space with `npm run test:e2e:space -- [playwright args]`.
- On Linux, run under `xvfb-run --auto-servernum npm run test:e2e` (with the CI prerequisites).

New targets across JS/TS (`package.json` + `scripts/ci-test-registry.json`), Swift (`native/*/Package.swift`), iOS UI (`ios/AidenOnTheGoUITests/*.swift`), and the CLI (`packages/cli/package.json`) are audited on Ubuntu by `npm run test:ci-policy` and must be wired into CI or allowlisted with a reason (`manual`, `manualScripts`, `manualSwiftTargets`, `manualIosUiTests`). See [Continuous integration](ci.md) for change selection, test lanes, Electron shards, manifest inventory rules, and the `CI required` gate.

## Package the app

```bash
# macOS
npm run package
npm run package:verify

# Linux (built on the target architecture)
npm run package:linux
npm run package:linux:verify
```

Distribution builds use `npm run dist` on macOS (requires Developer ID signing plus notarization) or `npm run dist:linux` on Linux (AppImage, `.deb`, `.rpm`). The release pipeline fails closed, verifies the platform artifacts, checks the deployed Homebrew and website consumers, and publishes updater metadata only with the matching verified artifacts. Read [macOS releases and automatic updates](releasing.md) before enabling publication.

### Release metadata and download aliases

- The checked-in `models.dev` snapshot is refreshed only manually through `npm run models:refresh` in a reviewed pull request; `npm run dist`, `npm run dist:linux`, `release.yml`, `linux-installers.yml`, and `server-bundle.yml` package the committed snapshot offline.
- `npm run models:check` lists models pi.dev offers that the pinned Pi catalog doesn't bundle. The release workflow runs it as an advisory warning; see [Built-in model lists](releasing.md#built-in-model-lists).
- Aiden no longer fetches benchmark scores (OpenRouter, Artificial Analysis) or measures model pace; a delete-only cleanup removes what earlier versions stored.
- Each public release publishes a signed Apple silicon macOS DMG/ZIP pair and verified Linux AppImage/DEB/RPM builds for x64 and arm64 with checksums.
- The canonical website download is the `Aiden-Agent-Beta-arm64.dmg` alias from the latest public GitHub release; `download.chatwithaiden.com/Aiden-Agent-Beta.dmg` is maintained in [`website/cloudflare/download-redirect/`](../website/cloudflare/download-redirect/) as a non-cacheable redirect to that alias (its R2 object is a manual rollback fallback if the Worker route is disabled). Release preflight verifies both paths before signing begins.
