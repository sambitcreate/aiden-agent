# Aiden on Rust and Rune

A port of the Aiden desktop app and server to Rust, with a Rune (GPU-native Rust UI) front end.
It follows Aiden for Electron (`main` at `652f186cf9`: v0.75.0 and 19 changes more) in look and behaviour; that app's tests are ported 1:1 and tracked in a
parity ledger. Mac first: Linux builds, but is paused and has no package. What is missing or different:
[KNOWN-GAPS.md](KNOWN-GAPS.md). A copy to try beside the installed Aiden: [TRY-IT.md](TRY-IT.md). State and
next steps: [HANDOFF.md](../HANDOFF.md). Plan: [docs/plans/rust-rune-port-plan.md](../docs/plans/rust-rune-port-plan.md).
Shape of the workspace: [ARCHITECTURE.md](ARCHITECTURE.md).

## Setup

- Toolchain: `rust-toolchain.toml` pins Rust 1.99.1 with clippy and rustfmt; rustup installs it
  on first use. If another `cargo` (for example Homebrew's) comes first on `PATH`, put rustup's
  first: `export PATH="$HOME/.cargo/bin:$PATH"`.
- Run every command below from `rust/`. Pass `--locked` so `Cargo.lock` never changes silently.
- `rust/` is listed in this checkout's `.git/info/exclude`, so `git status` does not show it.
  `git add -f rust/` would bypass `rust/.gitignore` too and stage the build output (`target/`
  grows past 100 GB). Stage only what `rust/.gitignore` allows (plan 9.0(1)), from the
  repository root:

  ```sh
  git ls-files -z -o --exclude-per-directory=.gitignore rust/ \
    | git add -f --pathspec-from-file=- --pathspec-file-nul
  git add -u rust/
  ```

  Once `/rust/` leaves `.git/info/exclude`, a plain `git add rust/` works.
- Use a separate target dir per kind of build so headless runs never rebuild Rune:

```sh
CARGO_TARGET_DIR=target/headless cargo test --locked -p aiden-json   # headless crates
CARGO_TARGET_DIR=target/warm cargo build --workspace --all-targets --locked
```

## Run

The desktop app and the server work on an existing Aiden profile on **macOS**. Both compile for Linux and
pass their headless tests there, but nobody has used the app on a Linux desktop (`KNOWN-GAPS.md`, last
section). Windows is out of scope for v1.0. No packaged build was accepted on a real profile yet, so keep to
`--profile-dir` or the trial copy ([docs/electron-cutover.md](../docs/electron-cutover.md)). A debug build resolves the `Aiden Agent
Dev` (`~/.aiden-dev`) profile and a release build resolves `Aiden Agent` (`~/.aiden`), as Electron
does. `AIDEN_RUNTIME_PROFILE`, `AIDEN_CONFIG_DIR`, and `AIDEN_DEV_GLOBAL_SHORTCUTS` are honoured
(`rust/crates/aiden-profile/src/runtime.rs`). `--profile-dir <dir>` puts the whole profile under
`<dir>`; use it to try the app without touching a real profile. Only one writer may hold a profile:
both binaries take `<userData>/aiden-rust.lock`, `aiden-desktop` participates in Chromium's
`ProcessSingleton` (`SingletonLock`/`SingletonCookie`/`SingletonSocket`, bringing an already-running
Electron or Rust window forward on second launch), and `aiden-server` probes and watches
`SingletonLock` (refusing to start or draining if a desktop app opens the profile). Real packaged
macOS/Linux interop verification remains tracked in [docs/electron-cutover.md](../docs/electron-cutover.md).

### Desktop

```sh
cargo run -p aiden-desktop                                   # opens the window on your profile
cargo run -p aiden-desktop -- --profile-dir /tmp/aiden-try   # throwaway profile
cargo run -p aiden-desktop -- --version
```

The desktop also renders offscreen, with no window, through Rune's headless flags. Use
`--profile-dir` so a render never touches a real profile:

```sh
cargo run -p aiden-desktop -- --profile-dir /tmp/aiden-snap --scene chat-history \
  --theme dark --snap chat-history-dark.png --tree chat-history-dark.json --settle --frames 4
apps/aiden-desktop/scripts/smoke.sh   # builds, then renders every scene in light and dark
```

The scenes are `first-launch`, `chat-history`, `streaming`, `approval-pending`,
`workspace-picker`, `settings-appearance`, `onboarding` and `inline-visuals`
(`apps/aiden-desktop/src/scenes.rs`).
A scene sets in-memory UI state over the profile (a fixture chat and an in-memory LM Studio
model) and writes nothing to it; no provider is called. What the app hides
or lacks is listed in [apps/aiden-desktop/README.md](apps/aiden-desktop/README.md).

### Server

```sh
cargo run -p aiden-server -- status [--profile-dir <dir>]
cargo run -p aiden-server -- serve  [--profile-dir <dir>] [--port <even port>]
cargo run -p aiden-server -- pair   [--profile-dir <dir>] [--port <even port>]
```

`serve` speaks the Remote API (contract revision 77) over LAN HTTPS with the profile's TLS
identity, so phones already paired with Aiden Agent connect without re-pairing. `pair` prints a
QR code and setup code for a new phone. The wired routes and the Electron lease caveat are in
[apps/aiden-server/README.md](apps/aiden-server/README.md).

## Workspace crate map & features

The workspace (`rust/Cargo.toml`) is organized into Tier 3 headless/UI foundation crates
(`crates/`), Tier 2 Rune feature crates (`features/`, zero cross-feature edges), Tier 4 apps
(`apps/aiden-desktop`, `apps/aiden-server`, `apps/aiden-sink`, plus opt-in CEF sidecar
`apps/aiden-browser-engine`), and `xtask` (`aiden-xtask`). See [ARCHITECTURE.md](ARCHITECTURE.md)
for layering rules.

| Area | Headless & foundation crates (`crates/`) | Rune feature crates (`features/`) |
| --- | --- | --- |
| Core, storage & config (v0.1–v0.3) | `aiden-core`, `aiden-json`, `aiden-protocol`, `aiden-shared`, `aiden-net-trust`, `aiden-fs`, `aiden-profile`, `aiden-config`, `aiden-chats`, `aiden-memory`, `aiden-storage-usage`, `aiden-analytics`, `aiden-updater`, `aiden-keep-awake` | `aiden-feature-settings`, `aiden-feature-onboarding` |
| Design, shell, transcript & composer (v0.1–v0.3) | `aiden-theme`, `aiden-icons`, `aiden-ui`, `aiden-keymap`, `aiden-shell-core`, `aiden-kernel`, `aiden-shell`, `aiden-transcript-core`, `aiden-genui-core`, `aiden-composer-core`, `aiden-pdf`, `aiden-slash`, `aiden-markdown`, `aiden-settings-core`, `aiden-settings-service` | `aiden-feature-transcript`, `aiden-feature-composer`, `aiden-feature-approvals` |
| Providers, agent, tools, MCP, git & schedules (v0.1–v0.3) | `aiden-secrets`, `aiden-pi-ai`, `aiden-provider-prefs`, `aiden-providers`, `aiden-limits`, `aiden-generation-core`, `aiden-approvals`, `aiden-tools`, `aiden-web`, `aiden-mcp`, `aiden-mcp-oauth`, `aiden-mcp-server`, `aiden-skills`, `aiden-hooks`, `aiden-goals`, `aiden-agent-core`, `aiden-agent-runtime`, `aiden-extensions`, `aiden-compaction`, `aiden-chat-orchestration`, `aiden-git`, `aiden-worktrees`, `aiden-github`, `aiden-composio`, `aiden-terminal`, `aiden-schedule` | `aiden-feature-models`, `aiden-feature-providers`, `aiden-feature-terminal`, `aiden-feature-scheduled` |
| Remote, peers, subagents, browser, Computer Use & artifacts (v0.1–v0.4) | `aiden-remote-proto`, `aiden-remote-crypto`, `aiden-remote-tls`, `aiden-remote-host`, `aiden-remote-server`, `aiden-peer`, `aiden-subagents`, `aiden-subagent-tools`, `aiden-acp`, `aiden-browser`, `aiden-computer-use`, `aiden-artifacts` | `aiden-feature-peers`, `aiden-feature-subagents`, `aiden-feature-browser` |
| Speech, Read Aloud & Live voice (v0.3–v0.5) | `aiden-voice` (dictation + `local_speech::live`), `aiden-voice-native` (on-device FFI), `aiden-tts` (TTS & Read Aloud), `aiden-live` (Live voice protocol/controller/app control) | `aiden-feature-voice`, `aiden-feature-live` |
| Simulators & Devices (v0.5) | `aiden-devices` (simctl/adb/hub, SSH hosts, peer devices, 3D Phone/Duo `ViewerRuntime`, stream/feature cores) | `aiden-feature-devices` |
| Bots & Bot computers (v0.5) | `aiden-bots` (stores, capabilities, plans, open work, peers, learning, memory, health, routines, `BotMutationGate`), `aiden-bot-computers` (Linux VMs on Apple silicon Macs, RFB/VNC, SSH guest driver), `aiden-bot-runtime` (durable harness, Electron session migration, streaming, tool assembly), `aiden-bot-routine-events` (event sources, Composio/iMCP watches), `aiden-bot-handlers` (desktop Bot command handlers) | `aiden-feature-bots` (avatar, chat cards, sidebar, create/delete/profile), `aiden-feature-bots-pages` (Bot chat pane & tabs), `aiden-feature-bot-bubbles` (bubble service, overlay access, heads, transitions) |
| Design mode, Studios & serve (v0.6) | `aiden-design-core` (schema, drawing, rich text, styles frames, element chips), `aiden-design-canvas` (canvas store/tools/handlers, app server/boards, app frames, components, DESIGN.md), `aiden-studio` (Studio assets store/validation), `aiden-server` (`aiden serve` CLI parity), desktop `src/design/**` (runtime, IPC, tools, window, real in-frame page host) | `aiden-feature-design-mode` (canvas shell, panels, nodes, inspect, app chrome, layout, page-host surface) |
| Images Studio & remaining parity (v0.7) | `aiden-image-generation` (image provider catalog/credential view/fal, Replicate and OpenRouter adapters/settings/runtime), `aiden-create-images` (workflow schema/store, scheduler, run ledger/coordinator/executor, consent, gallery, image port/export, handlers), plus remaining parity across workspace/follow-through, providers, settings/shell/transcript/storage/subagents/Ghostty terminal | `aiden-feature-images` (Images Studio home/library/canvas/consent/run panel/viewer; wired through desktop `src/images/**`, Settings Image Generation page and transcript placeholder) |
| Testkits & fixtures (dev-only) | `aiden-testkit`, `aiden-fake-provider`, `aiden-rune-test`, `aiden-agent-testkit`, `aiden-e2e`, `aiden-acp-fake-agent` | — |

## Build and check

```sh
cargo check --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo fmt --all --check
cargo xtask arch-check            # tiers, foundation order, one Rune rev, forbid(unsafe_code), no set_var
cargo tree -i aws-lc-rs           # must find nothing: ring is the only rustls provider
cargo xtask aiden-rules [--staged]  # AGENTS.md/DESIGN.md source rules (port of check-aiden-rules)
cargo xtask catalog [check|update]  # validate resources/model-capabilities.json offline; `update` is manual only
cargo xtask ci                    # fmt, clippy, arch-check, aiden-rules, catalog check, parity check, ci + e2e tests, verify, goldens (macOS), then the configured milestone gate (GATE_MILESTONE) last (no bypass)
```

Packaging, signing, notarization, native helper bundling and update-feed procedures live in
[PACKAGING.md](PACKAGING.md) (`cargo xtask package macos|linux|audit`, offline-verified; real
signing/Linux package-tool runs remain release/CI steps). Performance budgets and the opt-in
manual profile live in [PERFORMANCE.md](PERFORMANCE.md).

## Tests

`cargo xtask test --profile <profile> [-p <crate>]...` is the one test command. It runs
`cargo nextest run --profile <profile>` when cargo-nextest is installed, and otherwise the same
selection through `cargo test` (one run per lib and test binary), writing JUnit to
`target/nextest/<profile>/junit.xml` either way. `--fallback` forces the `cargo test` path.

| Profile | Runs |
| --- | --- |
| `default`, `ci` | lib unit tests and every test binary except `e2e`, `golden` and `manual` |
| `e2e` | `tests/e2e/main.rs` binaries (ported Playwright specs) |
| `golden` | `tests/golden/main.rs` binaries (byte, tree, rect and pixel goldens), one thread |
| `manual` | `tests/manual/main.rs` binaries (opt-in, never in CI) |

```sh
cargo xtask test --profile ci -p aiden-core -p aiden-json -p aiden-protocol -p aiden-shared \
  -p aiden-net-trust -p aiden-testkit -p aiden-xtask
cargo xtask test --profile golden -p aiden-json
```

Desktop suites (parity, e2e, golden) and the offscreen smoke script are described in
[apps/aiden-desktop/README.md](apps/aiden-desktop/README.md); the server's in
[apps/aiden-server/README.md](apps/aiden-server/README.md).

### Linux

Run Linux tests in a container (OrbStack or Docker) from the repository root. CI containers
have no GPU, so tell Rune to fall back to its software path:

```sh
# Package names are Debian's; add what a crate's build script asks for.
docker run --rm -v "$PWD":/src -w /src/rust -e RUNE_ALLOW_NO_GPU=1 rust:1.99.1 \
  bash -c 'apt-get update && apt-get install -y libxkbcommon-dev libwayland-dev libdbus-1-dev pkg-config \
    && CARGO_TARGET_DIR=target/linux cargo xtask test --profile ci'
```

Pixel and rect goldens on Linux use Linux Chromium references and the same pinned test font in one
container (plan 5.7, tests.md 3.6.2); without that recipe Linux runs tree goldens and behaviour tests
only. The recipe lives in `tools/linux` (`Dockerfile` + `run.sh`, modes `capture`, `goldens`, `all`);
the pinned test font is the Liberation 2.1.5 set checked in at `parity/fonts/liberation` (OFL 1.1,
`SHA256SUMS` beside it).

CI runs these checks in the `rust-*` jobs of `.github/workflows/ci.yml`; which are required and
which only report is in [docs/ci.md](../docs/ci.md).

## Parity ledger

Every TS test file of the baseline has an entry in `parity/entries/<shard>.json` (index:
`parity/tests.json`, schema: `parity/tests.schema.json`).

```sh
cargo xtask parity check [--strict] [--milestone v0.4|v0.5|v0.6|v0.7] [--json]  # ledger vs TS tree vs Rust markers
cargo xtask parity report [--json|--markdown]                          # counts by milestone, status, shard
cargo xtask parity verify --junit target/nextest/ci/junit.xml          # every ported title passed
cargo xtask parity sync                                                # add new TS files, drop deleted ones
cargo xtask parity titles <file>                                       # the test titles xtask reads from a TS file
```

`--milestone <m>` is cumulative: it also fails on an earlier milestone's row that still defers a
case to `<m>` or before (tests.md §3.6). A ported module starts with `//! port-of: <ts path>`; each ported test carries
`/// ts: <exact TS title>` directly above its test attribute.

## TS fixtures

Byte goldens generated from the TS app live in `parity/fixtures/<shard>/`, written by
`tools/ts-fixtures/<shard>/*.mjs` (read-only over `main/` and `renderer/`). Each generator
first runs `tools/ts-fixtures/lib/preflight.mjs`, which refuses to run while `node_modules`
differs from `package-lock.json`. Regenerate after `npm ci` at the repository root:

```sh
node rust/tools/ts-fixtures/lib/preflight.mjs   # from the repository root
cargo xtask parity fixtures foundation
```

Until a fixture exists, its golden test prints `skip:` and passes.
`tools/ts-fixtures/foundation/import-graph.mjs` (the shared-layer scan in ARCHITECTURE.md)
only reads files and can run any time: `node rust/tools/ts-fixtures/foundation/import-graph.mjs`.

## Rules

AGENTS.md applies here too: manual-only catalogs and downloads with fixed endpoints, analytics
only through the event registry, never chats, prompts, files, paths or credentials. Headless
crates carry `#![forbid(unsafe_code)]`; no `unwrap()` outside tests and no `expect()` on user
data; time, ids and the environment come through `aiden-core` seams; tests use loopback servers
and temp dirs only.
