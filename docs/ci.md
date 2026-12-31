# Continuous integration

The `CI` workflow exposes one aggregate result, **CI required**. The gate fails
when detection, policy checks, or a selected job fails, is cancelled, is missing,
or unexpectedly skips. Branch protection can require this check; the workflow
itself does not change repository protection settings.

## Selecting work

PRs compare the merge base and PR head using complete, NUL-delimited Git output.
Rename detection is disabled so both the removed and added paths select work.
`scripts/ci-changes.mjs` maps each path to eight areas: `desktop`, `apple`, `ios`,
`android`, `cli`, `linux`, `catalog` and `rust`, reading its policy-verified tables from
`scripts/ci-routing-manifest.json` using only built-in Node.js modules before
`npm ci`. Only explicit prose documentation paths
(including root community docs such as `README.md`, `CONTRIBUTING.md`, `SECURITY.md`,
and `CODE_OF_CONDUCT.md`, plus `.github/ISSUE_TEMPLATE/`—validated by the always-run
policy job—and pull request templates), `marketing/`, `website/`, and
`.github/workflows/website*.yml` select no app areas; unit-tested documents
listed in `desktopConsumedDocuments` (such as `AGENTS.md`, `docs/design-guide.md`,
and `docs/analytics.md`) are not treated as prose and select `desktop`. The
marketing site under `website/` runs its own tests, static build, Cloudflare
Worker previews (PRs), and Cloudflare production deploys (`main`) in
`.github/workflows/website.yml` (with closed-PR preview cleanup in
`.github/workflows/website-preview-cleanup.yml`), and `ci.yml` ignores
`website/**` and `.github/workflows/website*.yml` on `push` to `main` so website
merges do not trigger or cancel desktop `main` runs. Android-only and iOS-only
PRs select their own platform checks, `assets/mobile-nav-icons/` selects only
`ios` and `android`, renderer-only PRs select desktop checks (with
`renderer/assets/provider-logos/*.svg` also selecting `ios` and `android`, and
CLI-compiled `renderer/` helpers in `cliRendererModules` also selecting `cli`),
and CLI-only PRs select the CLI jobs plus static checks (with
`packages/cli/src/remote*.ts` also selecting `ios` and `android`). Desktop
changes always imply `catalog`. `renderer/shared/` selects `desktop`, `cli` and
`linux`; the Remote and native-cited shared contracts in `mobileSharedContracts`
select every area. Remote `main/` modules (`main/{services,handlers}/**/aiden-remote*`
plus `remoteServerModules`) select `ios` and `android` alongside host areas,
while `remoteStopNodes` explicitly stops traversal at desktop wiring hubs
(`main/loaded-subsystems.ts`, `main/services/chat-store.ts`, and other
desktop-only services) so desktop-only edits keep skipping scarce mobile
runners. Delimited `linux` path tokens promote the `linux` area only inside host
trees (never under `ios/`, `android/`, `protocol/`, `packages/cli/`, Apple
`native/` packages, `assets/mobile-nav-icons/`, or
`renderer/assets/provider-logos/`), and `packaging/aur/` selects `desktop` and
`linux`. Infrastructure, unknown paths, empty diffs and detection failures
select every area, with narrower cases on PRs: `native/apple-foundation-models/`
and
`native/cua-s1-forms/` select `desktop` and `apple`, `scripts/ci-test-registry.json`
selects `desktop`, and a
root `package.json` change confined to `scripts` selects `desktop`, `cli` and
`linux`. That case compares the merge base and head manifests, and stays full if
either cannot be read or the change touches what the Apple and iOS jobs execute:
`test:native`, `test:form-fill:native`, `test:ios-release`, their hooks and any
script they reach through `npm run` or `npm run-script`. Policy checks always run
and fail closed in `npm run test:ci-policy` whenever a Remote import, native
`renderer/shared/` citation, CLI `renderer/` import, or unit-tested `docs/*.md`
file lacks coverage in `scripts/ci-routing-manifest.json`.

`rust/**` selects the `rust` area alone; `rust/tools/**` also selects `desktop`
because the reference-shot tooling runs Node against `renderer/`, and a
`protocol/` change selects `rust` beside every protocol consumer. TS test files
the parity checker reads (`main/`, `renderer/`, `scripts/`, `tests/`,
`packages/cli/tests/`) also set the `rust-parity` plan decision: only the cheap
`cargo xtask parity check --strict` job runs for them, so a renamed or new test
file is reported without building the Rust workspace.

Every main push that triggers CI and every merge-group run is full (reason `forced-full`), including a
push that changes only the generated model catalog
(`resources/model-capabilities.json`), so every main commit and merge-queue
batch runs the full baseline. On pull requests, a change confined to
`resources/model-capabilities.json` selects `desktop`, `cli`, `linux`, and
`catalog` (reason `catalog-only`) so CLI bundling, desktop packaging, and catalog
contracts run while mobile and Apple jobs skip. Linux packaging jobs run
only when the `linux` area is selected, which includes every full main run.

`scripts/ci-required.mjs` lists, per job, either `always` or the areas that select
it. A job may skip only when every one of its areas is false; any other skip,
failure, cancellation or missing result fails **CI required**. On macOS, both
`build` and `e2e` follow the `mac-e2e` plan decision instead of an area (see
below), while `linux-build` and `linux-e2e` follow `desktop` or `linux`. Branch
protection should require only **CI required** plus the per-arch `Linux x64` and
`Linux arm64` checks.

PR pushes and merge-queue batches (`merge_group`) share `ci-${{ github.ref }}`
with `cancel-in-progress: true`, so a newer push or replacement batch cancels
the superseded in-progress run. Main pushes and manual `workflow_dispatch` runs
each use a run-scoped concurrency group (`ci-${{ github.run_id }}`) with
`cancel-in-progress: false`, so rapid merges on `main` finish independently
without out-of-order cancellation or manual restarts. When a workflow run is
cancelled by concurrency or manually, `CI required` (`required`), `Linux x64` /
`Linux arm64` (`linux-required`), and `CI timing report` (`timings`) are skipped
via `if: ${{ always() && !cancelled() }}` instead of booting tail runners or
marking superseded commits as failed; on a manually cancelled PR run, skipping
`linux-required` leaves both per-arch checks unexpanded and blocks merging. In
any non-cancelled run where an upstream job fails, times out, or skips
unexpectedly, `required` and `linux-required` still run and fail closed. Each
main run of `Release consumer contract` still has its own concurrency group. The
release workflows (`release.yml`, the TestFlight workflows) have their own
non-cancelling groups and do not depend on CI, so cancelling CI never cancels a
release. Runner capacity can still cause queueing.

## Execution and coverage

- Formatting (`npm run format:check`, configured by `.oxfmtrc.json`;
  `npm run format` writes fixes and `.git-blame-ignore-revs` records bulk
  normalization commits) runs unconditionally on Ubuntu in `policy` so every PR,
  including documentation-only changes, is gated. `npm run format:check` also
  gates the macOS and Linux release, Linux installer, and keyed server bundle
  workflows, and `.oxfmtrc.json` changes select the full CI matrix. TypeScript
  (`npm run type-check`, which chains the root project and
  `scripts/tsconfig.json` for `scripts/` and `docs/`; `npm run type-check:e2e`,
  covering `tests/e2e` and `tests/generative-ui`; and
  `npm --prefix packages/cli run type-check` after `npm --prefix packages/cli ci`
  when `cli` is selected), Rust static checks (`npm run check:rust`, running
  `cargo fmt -- --check` across `native/*` crates and `cargo clippy --locked --all-targets -- -D warnings`
  for `linux-managed-payload` on Linux plus `computer-use-broker` on macOS from
  each crate's directory so `rust-toolchain.toml` and `.cargo/config.toml`
  apply), lint (enforcing `@typescript-eslint` `flat/recommended`
  across `.ts`, `.tsx`, `.mts`, and `.cts`, `eslint-plugin-react-hooks` on
  `renderer/**/*.{ts,tsx}` with `react-hooks/rules-of-hooks` at `"error"` and
  `react-hooks/exhaustive-deps` at `"warn"`—advisory in `npm run lint` while
  pre-existing renderer warnings are retired—React 19 ref checks, and the MCP client
  and PostHog import bans; Node globals apply to Node `.js`/`.mjs`/`.cjs` scripts
  but not browser worklets or design-board Next shims; standalone
  `npm --prefix packages/cli run lint` lints `packages/cli` from the repository
  root with the root ESLint install and `eslint.config.js`, so the package import
  ban and `dist/**` ignore apply, and gates `test:cli`, `server-bundle.yml`, and
  `packages/cli/Dockerfile`), and
  Aiden design rules (`npm run check:aiden-rules`, including the renderer hooks/effect
  gates `no-render-ref-write`, `no-unreasoned-state-sync`, and
  `no-hookless-use-function` with upper-bound per-file `max` budgets), and frozen
  SQLite migrations (`npm run check:frozen-migrations`), and unused-code checks
  (`npm run check:knip`) run concurrently on Ubuntu in `static` (selected
  whenever `desktop`, `cli`, or `linux` changes) via GitHub Actions
  `background: true` steps and a `wait-all:` barrier, with `npm run lint`
  passing `--cache --cache-location .eslintcache --cache-strategy content` so
  fresh CI checkouts hit `.eslintcache` by content hash rather than mtime.
  Because `static` gates `linux` changes, `linux` and `linux-rpm` do not repeat
  `type-check` or `lint`.
  Local incremental split typechecks (`npm run type-check:main` and
  `npm run type-check:renderer`, backed by `tsconfig.main.json` and
  `tsconfig.renderer.json`) are developer shortcuts; CI runs the root
  `npm run type-check`, and the always-run `policy` job verifies both that every
  git-tracked TypeScript file belongs to a CI-checked `tsconfig.json` and that
  the split configs stay in sync with root `tsconfig.json`. One Ubuntu
  `linux-build` job (selected when `desktop` or `linux` is `true`) runs
  `npm run build`, checks `npm run check:bundle-budget`, and uploads `build/` as
  a tarred, one-day `linux-desktop-build.tar` artifact. All three `linux-e2e`
  shards, `linux` `x64` packaging (which re-runs
  `AIDEN_DISTRIBUTION_BUILD=1 npm run build:electron:production` and
  `npm run package:model-catalog` before `electron-builder` so distribution
  metadata stays exact, while `arm64` runs `npm run dist:linux` natively), and
  macOS `verify` (which runs `rm -rf build/native && npm run build:native:c` to
  replace Linux C17 helpers with darwin binaries) restore `build/` from
  `linux-build` instead of compiling duplicate bundles. On macOS, `jobs.build`
  runs only when `mac-e2e` is `true`, executing `npm run build` and
  `npm run build:native` (compiling both required Swift helpers into
  `build/native/`) to feed the macOS `e2e` shards, saving a `macos-26` slot on
  desktop pull requests without macOS-only E2E specs. `verify` runs diagnostics,
  branding, the foreground file-tools Electron smoke,
  `test:subagent-worker-smoke:run`, `test:workflow-script-worker-smoke:run`
  (locally `npm run test:workflow-script-worker-smoke` builds
  `build/main/workflow-script-host.cjs` and runs the Node 22 `--permission`
  sandbox smoke; `packages/cli/Dockerfile` and `server-bundle.yml` also run it
  against `packages/cli/dist/app/workflow-script-host.cjs`), and
  production-profile diagnostics against the restored bundle; the model-catalog
  suite runs in its own Ubuntu `catalog` job, in `npm test`, and in `release.yml`.
- Workflows cache toolchain downloads with 40-character SHA-pinned actions:
  `@electron/get` (`~/.cache/electron` and `~/Library/Caches/electron`) before
  every root `npm ci` that runs `electron/install.js` (isolating digest-pinned
  `fedora:44` and `archlinux:base-*` container keys from host Ubuntu runners because
  container `HOME` differs, and
  never setting `ELECTRON_SKIP_BINARY_DOWNLOAD` on workflow jobs),
  `electron-builder` caches on all packaging jobs keyed on the resolved
  `electron-builder`, `app-builder-lib`, and `builder-util` versions from
  `package-lock.json` (so unrelated npm bumps do not bust AppImage/fpm/7zip toolsets),
  incremental static-analysis caches (`build/tsbuildinfo`, `.eslintcache`, and
  `build/rust-static-check` alongside Cargo registry/git directories) in `static`,
  Playwright Chromium (`~/.cache/ms-playwright` and `~/Library/Caches/ms-playwright`,
  checking `ldd` on Linux cache hits and running `npx playwright install-deps chromium`
  only when a required shared library is missing),
  Cargo registries, git checkouts, and crate target directories across all 9 Rust
  job instances (isolating `fedora:44` keys from Ubuntu) plus the Rust
  workspace jobs' registry and git caches keyed on `rust/Cargo.lock` and
  `rust/rust-toolchain.toml`, `packages/cli/package-lock.json`
  alongside the root lockfile in `actions/setup-node`, rotated `docker buildx`
  BuildKit caches for `apt-get` and `/root/.npm` mounts in `cli-linux`, SwiftPM
  `AidenOnTheGoSourcePackages` checkouts in `ios`, `ios-27` (`.github/workflows/ios-xcode27-nightly.yml`),
  and both TestFlight workflows (`DerivedData` stays uncached), Android 36 SDK platform and
  build-tools in `android-verify`, and Android 36 SDK platform, build-tools,
  emulator, and x86_64 system-image directories in `android-ui`. Sharded
  E2E jobs in `ci.yml` (`e2e` and `linux-e2e`) use restore-only
  `actions/cache/restore` steps for the Electron binary because upstream `build`
  and `linux-build` already populate that exact key in the same workflow run,
  while `unit` and `linux` keep read-write `actions/cache` so pull requests stay warm.
- The `apple` job runs both Apple Foundation Models (`test:native`) and CUA-S1
  form-fill (`test:form-fill:native`) Swift package tests. The `ios` job (and
  the standalone `ios-27` workflow in `.github/workflows/ios-xcode27-nightly.yml`,
  which runs on a daily schedule, `workflow_dispatch`, and `main` pushes touching
  `ios/**` or `protocol/**`—failing red without `continue-on-error: true` so
  Xcode 27 regressions alert maintainers while keeping pull requests off scarce
  hosted macOS slots)
  resolves Swift packages into a cached directory
  keyed on `Package.resolved`, builds for testing once for the generic device
  and once for the simulator, lets `xcodebuild` boot the selected iPhone
  simulator (a separate `simctl bootstatus -b` step made the shell UI smoke
  miss its New chat button), runs unit `test-without-building` against
  the shared DerivedData on one simulator with parallel clones off, and then runs the
  selected simulator UI suites (`AidenShellUITests` launch/search smokes plus the
  offline `AidenSandboxedHTMLUITests`, `AidenWorkspaceHTMLUITests`, and
  `AidenAgentSliderUITests` classes). `AidenBotUXUITests` and every other
  `AidenShellUITests` scenario method stay in `manualIosUiTests` so `jobs.ios`
  stays within its 50-minute budget. Both `ios` and `ios-27` emit named
  `[phase]` timings (`build (device)`, `build (simulator)`, `test (unit)`,
  `test (shell UI)`) so a stall shows which phase hung. iOS-only changes also run shipping and
  TestFlight policies in that job; full desktop runs execute them through the
  preserved regression lane.
- Eight desktop lanes use `scripts/ci-test-registry.json`: `core-git`,
  `runtime-subagents`, `runtime-bots`, `renderer-components`, `renderer-ui`,
  `renderer-other`, `cli-unit` (running only the preserved `cli-package` suite),
  and `macos`. GitHub allows five concurrent macOS jobs on this plan, and macOS
  is where jobs queue, so both pull requests and `main` (matching `release.yml`)
  run the seven Linux-clean lanes on Ubuntu and keep only the `macos` lane on
  `macos-26`. To keep catching unexpected Mac-only regressions in the seven
  Ubuntu lanes without saturating `macos-26` on every push to `main`,
  `.github/workflows/unit-macos-nightly.yml` runs all eight lanes on `macos-26`
  daily (`09:00 UTC`, plus `workflow_dispatch`) and fails red on any failure.
  The `macos` lane holds every file that fails, skips or asserts less off
  macOS, plus the native helper suites, terminal coverage and Rust checks.
  When you add a test that only does its work on macOS, put its file in `macos`:
  `validateRegistry()` and `npm run test:ci-policy` fail closed if any file in
  a non-`macos` lane skips off `darwin`,
  skips on case-sensitive filesystems (`caseInsensitive`), or puts Darwin-only
  assertions inside an `if (process.platform === "darwin")` branch; a bare
  runtime comparison that renders the same assertion on both platforms (for
  example `process.platform === "darwin" ? "Mac" : "computer"`) is reported by
  `unitTestHasDarwinPlatformBranch()` but is not Darwin-divergent by itself.
  The rule is file-granular, so a file that also has Linux-only assertions must
  either keep those cases in a Linux lane (split the Darwin cases into a
  separate `*-darwin.test.ts` file) or also run on Linux through a
  linux-platform `workflowScripts` entry; `validateRegistry()` fails closed if
  a `macos`-lane file with a Linux-only branch has no Linux run. Deliberate
  exceptions belong in `darwinDivergentUnitAllowlist` with a `file` and
  `reason`; entries are validated and fail closed when missing, duplicated,
  outside a non-macos lane, or no longer Darwin-divergent.
- Every ordinary file in
  the `pretest:serial`/`test:serial` graph belongs to exactly one lane. New files
  require explicit assignment; unknown shell commands, environment changes, test
  flags and root `pretest`/`posttest` hooks fail the inventory check rather than
  silently dropping or duplicating coverage. `scripts/ci-test-registry.mjs` loads
  `yaml` lazily so `jobs.changes` (`ci-changes.mjs`, `ci-select-tests.mjs`) stays
  dependency-free before `npm ci`, while `validateRegistry()` runs static
  multi-ecosystem manifest discovery on Ubuntu in `jobs.policy` without requiring
  macOS runners or Xcode:
  - **JS/TS test files, smoke scripts, and root scripts**: every `*.test.*` file
    and standalone `*-smoke.(cjs|mjs|js|ts|tsx)` script under `main/`,
    `renderer/` and `scripts/` (outside `fixtures/` and `node_modules/`) must be
    reachable from the serial graph, from a `workflowScripts` entry (npm scripts
    executed unconditionally in a blocking workflow job and step whose
    `continue-on-error` is absent or statically `false`, annotated with
    `platforms` and `areas` verified against parsed workflow `runs-on` and `if`
    gates and limited to known change areas plus `mac-e2e` and `release`), or
    from the `manual` allowlist with a reason; every Darwin-divergent unit test
    file must belong to `lanes.macos` unless listed in
    `darwinDivergentUnitAllowlist` with a reason; every file covered only by
    Linux-gated `workflowScripts` must avoid `darwin` platform branches and
    appear in `linuxOnlyTestFiles` with a reason; every root
    `package.json` `test:*` script and `build:native` must be covered by the
    serial graph, `workflowScripts`, a covered local alias, or `manualScripts`.
  - **Swift packages (`native/*/Package.swift`)**: every `.target`,
    `.executableTarget`, and `.testTarget` is statically parsed and must map to a
    workflow-invoked build or test script (`build:native`, `test:native`,
    `test:form-fill:native`) or be allowlisted in `manualSwiftTargets` with a
    reason. A `node scripts/build-*.mjs --required` helper covers the
    `const product` it builds, whether it calls `swift build` itself or
    through the shared `buildSwiftHelperApp` in `scripts/swift-helper-build.mjs`.
  - **iOS UI tests (`ios/AidenOnTheGoUITests/*.swift`)**: every `XCTestCase`
    subclass (direct, or through another parsed test class in any file;
    including cross-file `extension` methods) and zero-argument
    `func test*()` method must be selected identically in `jobs.ios` (in `ci.yml`)
    and `jobs.ios-27` (in `ios-xcode27-nightly.yml`) via
    `-only-testing:AidenOnTheGoUITests/...` flags (with `jobs.ios` and both UI test
    steps remaining blocking) or listed in
    `manualIosUiTests` with a reason. The scanner skips string interpolation
    (`\(…)`, nested strings included), and a `func test*()` in a class that
    inherits something it cannot tie to `XCTestCase`, or in an extension of an
    undeclared type, fails the check instead of being dropped.
  - **Headless CLI (`packages/cli/tests/*.test.mjs`)**: every CLI test file on
    disk (excluding `fixtures/`) must appear in `packages/cli/package.json`
    `scripts.test`, and any workflow job packing `./packages/cli`
    (`server-bundle.yml`) must keep `continue-on-error` absent or statically
    `false` on both the packing job and its prerequisite steps while building a
    keyless bundle (`npm run cli:build`) and running
    `npm --prefix packages/cli test` without `AIDEN_POSTHOG_PROJECT_KEY` before
    `npm run cli:dist` and `npm pack ./packages/cli`.
    Every allowlist (`manual`, `manualScripts`, `linuxOnlyTestFiles`,
    `darwinDivergentUnitAllowlist`, `manualSwiftTargets`, `manualIosUiTests`)
    fails closed on stale entries whenever CI begins executing a previously
    manual, Linux-only, or Darwin-divergent target. Prerequisite and preserved
    ids must be unique, so the runner schedules each build once.
- `npm test` runs `scripts/run-ci-tests.mjs --parallel`: the prerequisites
  concurrently, then the unit lanes concurrently with prefixed output (sharing
  one machine-sized pool of Node test workers), then independent preserved
  commands with bounded concurrency (2). Single-lane CI runs pass
  `--lane <name> --parallel --summary` so prerequisites and independent
  preserved commands overlap without splitting the lane's own Node test workers.
  Each registered file runs once. `npm run test:serial` keeps the original chain,
  which runs some files more than once, for comparison.
- When a lane fails, the runner lists its failed tests again after all of its
  output, each with its file, line and error, and adds the list to the job
  summary. A lane's TAP output runs to tens of thousands of lines, so the end of
  the log is where a failure stays findable.
- Browser containment, terminal coverage thresholds, Ruby policy, Rust
  formatting/tests/clippy and native helper production/test builds retain their
  execution modes. Registry validation checks both files and these prerequisites.
- The Rust/Rune workspace has its own required jobs (master plan 7.3,
  `docs/plans/rust-rune-port/tests.md` 3.8), selected only by `rust/**` except
  for the cheap parity job:
  - `rust-parity` (`ubuntu-24.04`, minutes) builds `aiden-xtask` and runs
    `cargo xtask parity check --strict --milestone v0.7` (matching
    `rust/xtask/src/main.rs` `GATE_MILESTONE` and `scripts/check-ci-policy.test.mjs`).
    It also runs for a TS test-file change through the `rust-parity`
    decision, so a renamed or new TS test fails the PR before the port goes stale.
  - `rust-static` runs `cargo fmt --all --check`, `cargo clippy --workspace
--all-targets --locked -- -D warnings`, `cargo xtask arch-check`,
    `cargo xtask aiden-rules` and `cargo xtask catalog check`.
  - `rust-test` runs `cargo xtask test --profile ci` and `--profile e2e` (covering all
    workspace crates and in-process desktop e2e suites, including v0.5 Bots, Devices,
    Live, Speech, and Webhooks suites, using headless/no-Keychain test harnesses), then
    `cargo xtask parity verify` over both JUnit reports, with `RUNE_ALLOW_NO_GPU=1`
    because the runners have no GPU.
  - `rust-goldens-linux` (`ubuntu-24.04-arm`) builds `rust/tools/linux/Dockerfile`
    and runs the golden profile inside it against the checked-in Linux Chromium
    references (`linux-<variant>/`). The references are captured in the same
    image with `rust/tools/reference-shots` and the pinned Liberation faces in
    `rust/parity/fonts/liberation`, on arm64, so the job runs on an arm64 runner.
  - `rust-macos` runs the macOS pixel and rect goldens (`--profile golden`) on
    every Rust PR; on `main` it runs the whole `cargo xtask ci`, which includes
    the golden profile.
    Both golden jobs are report-only for now: the golden profile has known failures
    (after the v1.0 reference recapture most stories still differ in pixels on both
    platforms; `tests.md` 3.6.2 lists the counts, the tree/rect gaps and the promotion steps),
    so they show their exact diffs without gating **CI required**.
    Cargo registry and git caches are keyed on `rust/Cargo.lock` and
    `rust/rust-toolchain.toml`; `~/.cargo/git` is cached because Rune is a git
    dependency.
- On `main`, merge-group runs and `workflow_dispatch`, Electron files run across
  five isolated macOS runners with one worker each and
  `--fail-on-flaky-tests`, retaining the 20-minute job limit. File-duration weights
  prefer the median of recent hosted Playwright JSON timings (Actions cache plus
  per-shard artifacts, merged per platform into `platforms.darwin` and
  `platforms.linux` on `main` only; CI never pushes timing files). The `ubuntu-24.04`
  `e2e-spec-timings` job saves `test-results/e2e-spec-timings.json` with
  `enableCrossOsArchive: true` under
  `e2e-spec-timings-v1-${{ github.sha }}-${{ github.run_id }}-${{ github.run_attempt }}`,
  and `changes` (`ubuntu-24.04`), `e2e` (`macos-26`), `linux-e2e` (`ubuntu-24.04`),
  and `e2e-spec-timings` restore with `enableCrossOsArchive: true` and `restore-keys`
  `e2e-spec-timings-v1-${{ github.sha }}-` then `e2e-spec-timings-v1-`, so macOS
  and Linux runners share one archive scope and reruns match commit timings before
  older `main` archives. Missing or unreadable stores fall back to the conservative
  `FILE_SECONDS` table covering every runnable spec (seeded from hosted runs
  41784199399 and 41789418295 plus conservative estimates for newer specs), then to
  30s for synthetic or unrecorded paths.
  Cancelled terminal windows are lower bounds, never treated as completed timings.
  The completed run 41778188548 independently checks the allocation. A measured
  budget check reserves two minutes for setup/cleanup and at least three minutes
  of headroom; real runner variation can still differ. `npm run test:ci-policy`
  verifies cross-OS cache settings, complete `FILE_SECONDS` coverage, and cold-cache
  shard headroom; newly discovered specs still get a default weight at runtime and
  always run. A real Playwright collection check verifies
  that every deterministic case belongs to exactly one shard. Live-provider specs
  remain opt-in; production diagnostics run separately with the production profile.
  Pull requests may run a subset of specs (see below); unused shards still start
  and exit successfully so required check names stay stable.
- On pull requests, macOS runs only the specs in the spec map's `macos` list
  (the 11 hosted specs that skip tests or subsystem checks off `darwin`: the
  isolated keychain, the iOS Simulator device tabs and SSH hosts, guided
  setup's Computer Use and Apple models, Picture in Picture screencast and
  crash recovery in `browser-throttling.spec.ts`, `Computer Use` in
  `settings-model-picker.spec.ts`, and `Screen and
Accessibility` in `assistant-scheduled-profile.spec.ts`) that the PR
  selected. The `changes` job restores the recorded E2E timings cache and
  passes its Darwin weights (falling back to `FILE_SECONDS`) into `planMacE2E`,
  which computes the macOS PR shard count from
  `Math.min(shardCount, Math.max(1, Math.ceil(plannedSeconds / 900)))` against
  the 900s net budget (20-minute timeout minus two minutes of setup/cleanup
  reserve and three minutes of headroom) and records those effective weights in
  `ci-test-selection.json` so PR macOS shard sizing and spec-to-shard assignment
  always use the same Darwin timings. That keeps one runner for a small set of specs and scales `Electron E2E (1/N)`
  shards past `900s`. Specs that require interactive macOS Accessibility and Screen
  Recording permissions (`AIDEN_E2E_COMPUTER_USE_HOST=1`) belong in `hostOnly`
  (`keep-going-goals-computer-use.spec.ts`); hosted CI never sets
  `AIDEN_E2E_COMPUTER_USE_HOST` and ignores `hostOnly` during selection while
  mapping `main/services/computer-use/` to active hosted specs
  (`guided-setup.spec.ts` and `keep-going-goals.spec.ts`). When the PR selects
  no `macos` spec, both `jobs.build` and `jobs.e2e` on `macos-26` skip and the
  `changes` job reports `mac-e2e=false`, which is the only way **CI required**
  accepts either skip. Every other selected spec runs on the Linux shards, so
  shared modifier and noun branches (`Meta` vs `Control`, `Mac` vs `computer`)
  stay Linux-only on pull requests and run on macOS at merge, as with the unit
  lanes. When you add an E2E spec that skips tests or subsystem checks off
  `darwin`, add it to `macos` (or `hostOnly` if it requires host permissions) in
  `scripts/ci-e2e-spec-map.json`; `npm run test:ci-policy` fails if any
  `darwin`-divergent spec in `tests/e2e/` is missing from both lists.
- Linux runs the selected Electron specs across dynamically sized Ubuntu shards
  in `linux-e2e` (`1..8` runners from `needs.changes.outputs.linux-e2e-shards`,
  targeting `550s` net per shard using recorded Linux timings so scoped PRs run
  on 1–3 runners while full PRs and `main` fan out up to 8 shards), beside the
  packaging job rather than after it. Both full and scoped `linux-e2e` runs
  execute the exact hosted runnable spec list and snapshotted Linux weights
  recorded in `ci-test-selection.json` (`selection.linuxE2E`), failing closed if
  a runner's resolved spec list or weights ever diverge from the `changes` plan.
  `jobs.changes` uses a blobless full-history
  checkout (`fetch-depth: 0` with `filter: blob:none`) to speed up diff routing
  and shard planning, and each `linux-e2e` shard installs only its runtime X11 /
  keyring dependencies (`xvfb`, `gnome-keyring`, `dbus-x11`) with slim APT index
  flags and downloads `linux-desktop-build.tar` in `background: true` steps
  overlapped with `actions/cache` and `npm ci` before an unconditional `wait:`
  barrier. Any `desktop` or `linux` change
  selects `linux-build` and `linux-e2e`, so a renderer-only PR builds once on
  `ubuntu-24.04` and runs its E2E specs across its planned shards without waiting
  on the macOS queue. `jobs.linux` uses `if: ${{ !failure() && !cancelled() }}`
  so its matrix still expands when `linux-build` skips on non-desktop PRs, and
  the required `Linux x64` and `Linux arm64` checks (`linux-required`) fail
  closed if `changes`, `linux-build`, `linux`, or `linux-e2e` fails, cancels, or
  unexpectedly skips. Linux packaging exports `XZ_DEFAULTS="-T0"` so `fpm`
  compresses `.deb` and `.rpm` archives across all runner cores, and the `x64`
  leg hands its verified RPM to the Fedora `linux-rpm`
  job as `linux-rpm-x64-<run_id>` and its verified DEB to the Arch Linux
  `linux-arch` (dated, digest-pinned `archlinux:base-*`) job as `linux-deb-x64-<run_id>`, each with
  `compression-level: 0` (avoiding redundant recompression of already-compressed
  installers) and `overwrite: true`, the run-scoped handoffs that let re-running only
  `linux-rpm` or `linux-arch` still find the producer's artifact while a `linux`
  re-run replaces it. `linux-arch` verifies the AUR `aiden-agent-bin` `PKGBUILD`,
  native helpers (`test:linux-native`), Arch Linux contracts (`test:linux-contracts`),
  installed package and shared-library resolution, `transcribe-cpp` CPU fallback
  without `vulkan-icd-loader`, and `.tar.bz2` extraction (`tar` + `bzip2`).
  Unlike `Linux x64 · Fedora RPM`, the `Linux x64 · Arch Linux` check is
  advisory: it is not in the `main` ruleset or any required aggregate, because
  its rolling `pacman -Syu` upgrade (retained to avoid Arch partial-upgrade ABI
  breaks) can fail on upstream churn, and its pinned `archlinux:base-*` digest
  needs periodic refreshes when Arch keyrings expire. Treat a red Arch
  check as a real regression unless the log shows a mirror or keyring failure.
  `scripts/linux-hyprland-smoke.sh` (headless Hyprland, PipeWire, portal, and
  keyring) is a manual Arch/Omarchy VM check; no workflow runs it.
- Android splits validation into two parallel required jobs gated by
  `needs.changes.outputs.android == 'true'` so Gradle builds/lint and KVM
  emulator tests overlap instead of running serially:
  - **`android-verify`** (`ubuntu-24.04`) caches only Android 36 SDK platform
    and build-tools plus Gradle's build cache, runs **Verify Android**
    (`:app:testDebugUnitTest`, `:app:lintDebug`, and
    `:app:compileDebugAndroidTestKotlin`) and **Verify Android release**
    (`:app:lintRelease` and `:app:assembleRelease`) on every Android change, and
    assembles, checksums, attests, and uploads the installable debug APK only on
    `main`.
  - **`android-ui`** (`ubuntu-24.04`, 3 parallel KVM emulator shards
    `shard: [0, 1, 2]`) caches the Android 36 SDK, emulator, and x86_64 system
    image, overlaps `/dev/kvm` setup with cache restoration, and runs
    `:app:connectedDebugAndroidTest` with
    `-Pandroid.testInstrumentationRunnerArguments.numShards=3` and
    `-Pandroid.testInstrumentationRunnerArguments.shardIndex=${{ matrix.shard }}`
    under `contents: read` permissions.
    `android/app/build.gradle.kts` enforces Kotlin `allWarningsAsErrors` through
    the `aidenAllWarningsAsErrors` Gradle property, which defaults to `true` in CI
    and release (`-PaidenAllWarningsAsErrors=false` is an explicit temporary
    bypass), and sets lint `abortOnError = true`, `warningsAsErrors = true`, and
    `checkDependencies = true`. Only environment-dependent SDK and remote
    dependency version checks (`AndroidGradlePluginVersion`, `GradleDependency`,
    `NewerVersionAvailable`, and `OldTargetApi`) remain informational for offline
    and runner-image determinism; `npm run test:ci-policy` pins that exact
    informational set, the property default, both CI lint variants, sharded UI
    runner arguments, and rejects lint baselines, `disable`, and `lintConfig`
    overrides. Hosted iOS compilation is not physical-device XCTest acceptance.

On pull requests only, unit lanes run the registry files whose import graph
reaches a changed path. A quoted path to a source file (`new URL("./x.tsx",
import.meta.url)`, `"main/services/x.ts"`, worklet `?no-inline` URLs, or
compiled `.js` worker references resolved back to `.ts`/`.js`) counts as an
import, so a test or worker host that reads or spawns a file is still selected
when that source changes. `path.join("renderer", "preload.ts")` segments and
targeted subdirectory `readdir` walks count as well, while top-level `main/`,
`renderer/`, `scripts/`, and `packages/cli/` root walks are ignored so
whole-tree contract scanners cannot mask missing unit coverage. Built-in unit
ownership rules cover out-of-band Browser Grab sources, workers whose built
filename differs from source, dynamically loaded search/VM/device-model
fixtures, secondary preloads, and secondary window entrypoints. Handler and IPC
edits directly own `main/handlers/ipc-contract.test.ts`; on other desktop
edits, cross-cutting contract (`main/handlers/ipc-contract.test.ts`), policy,
and packaging suites (`scripts/*.test.*`) run as non-masking supplemental
checks so any `main/` or `renderer/` file with zero behavioral unit matches
falls back to `mode: "all"` (`reason: "unmapped-path"`). Electron E2E selection (`selectRelatedE2ESpecs`) also expands changed
production files through `buildReverseImportGraph` before matching prefixes in
`scripts/ci-e2e-spec-map.json`, stopping reverse-import walks at `requiresFullE2E`
paths (`map.full`, configs, shared harness), wiring hubs (`main/handlers/index.ts`,
`renderer/lib/ipc.ts`), and 40-import aggregators so leaf edits stay scoped.
When a changed file has 8+ direct importers or matches 25+ specs, E2E selection
returns `mode: "all"` (`reason: "high-fanout"`), and if `related` selection
yields zero active Linux specs it falls back to `mode: "all"` so required Linux
checks never pass with zero E2E assertions. Pushes to `main`, merge-group runs,
releases, and `workflow_dispatch` keep the full suites. Selection also falls
back to the full suite when a changed path is unmapped, or when shared config,
fixtures, `package.json`, lockfiles, CI files, or test infra (`map.full`) are
edited directly. `scripts/ci-select-tests.mjs` also records `packages/cli`
reachability (`cli.run`) in `ci-test-selection.json`: on pull requests whose
changed paths neither lie under `packages/cli/` nor reach `packages/cli/`
through the reverse import graph, `cli-unit` skips the preserved
`cli-package` install/bundle/test command, whereas `push`, `merge_group`,
`workflow_dispatch`, infrastructure PRs, and changes reaching `packages/cli`
run `cli-package` unconditionally. Empty unit lanes skip their `tsx --test`
invocation but still start. When you add or remove a deterministic E2E spec,
update `scripts/ci-e2e-spec-map.json` (with the `renderer/` and `main/`
prefixes it covers) and `FILE_SECONDS` in `scripts/ci-e2e-shards.mjs`, then run
`npm run test:ci-policy`; CI policy fails if a runnable spec is missing from
either table, if an entry names a spec that no longer exists, if a listed prefix
matches no file on disk, or if a `darwin`-divergent spec is omitted from
`macos` / `hostOnly`. Shared harness files belong in the map's `full` list so
they keep every spec. Prefixes are exact paths, directories (`settings/`), or
stems that continue with `/`, `.`, or `-` (`chat-fork` matches
`chat-fork-service.ts`). Changing a hosted spec file itself selects that spec.
Unit-test files (`*.test.*`) outside `tests/e2e/` take no part in E2E selection;
the unit selection covers them, so editing a module beside its companion test
selects only the module's specs. Prose documentation paths
(`isSafeDocumentationPath` in `scripts/ci-changes.mjs`, which excludes
`AGENTS.md`, `docs/design-guide.md` and other documents a test or package reads)
are dropped before unit, E2E and `cli-package` selection, so a doc edit beside
code keeps related selection; a list of only such docs keeps the full-suite
fallback.
A failed-job rerun downloads the original `changes` job's selection artifact,
not a name built from the rerun attempt.

Use `node scripts/run-ci-tests.mjs --list` or `--dry-run` to inspect assignments.
Set `AIDEN_CI_TEST_SELECTION` to the downloaded selection file to reproduce
the PR's filtered lane locally. The runner reads this variable at its CLI
entry point so tests can build independent plans in the same environment.
Use `--lane core-git`, `--lane runtime-subagents`, `--lane runtime-bots`,
`--lane renderer-components`, `--lane renderer-ui`, `--lane renderer-other`,
`--lane cli-unit`, or `--lane macos` to reproduce a lane, and `--summary` to
report timings. The `macos`
lane needs a Mac. For fast local related-test runs outside CI, use
`npm run test:changed` (inspects working-tree edits, falls back to committed
changes ahead of `origin/main` when the working tree is clean, or accepts
`--base <ref>`) or `npm run test:related -- <paths>`; both validate the test
registry so unregistered test files fail closed, skip the `macos` lane on
non-macOS hosts with a notice, schedule affected preserved suites (or report
them when `--unit-only` is passed), and guard `mode: "all"` fallbacks behind
`--full` (with `--dry-run` / `--list` / `--json` for inspection). Existing focused npm commands remain available. Browser-dependent
lanes cache Playwright Chromium binaries and still run `npx playwright install-deps chromium`
on Linux cache hits because a warm browser binary cache does not install host
system libraries.

## Measurement and rollout

An advisory report (`scripts/ci-timings.mjs`, running in `timings` after
`required` and `linux-required` settle) fetches every job page for the current
workflow attempt and summarizes execution, **Queue** (runner wait from
`job.created_at` to `job.started_at`), **Waiting on jobs** (dependency wait from
attempt start to `job.created_at`), per-platform runner-minutes and slow steps.
Timing rows, elapsed time and runner-minute totals stay isolated to the current
attempt.

When any attempt in the workflow run failed, the summary opens with a **First
failure** block (or **Non-blocking failure** when required gates passed and only
an advisory job failed) naming the earliest failing blocking
job (preferring validation jobs over aggregate gates such as `CI required` and
over non-blocking jobs), its failed step, the first failed test extracted from
its job log (including `##[error]` runner lines and workflow `::error`
annotations as fallbacks), and a direct link to the failing job and step. If the
current attempt itself has a blocking failure, that current failure is reported
so a rerun-passed job from an earlier attempt never hides why the latest attempt
is red; when the current attempt passes after a rerun (`GITHUB_RUN_ATTEMPT > 1`),
the report scans earlier attempts (bounded by a shared API budget and at most 5
prior attempts) so the original failure stays visible at the top of the summary.

Named `[phase]` timings identify where a slow or stalled run stopped:

- Headless server chart rendering (`packages/cli/tests/server-visuals.test.mjs`,
  via `renderServerVisualImage`'s `onPhase` hook): `browser launch`, `page ready`,
  `screenshot`, and `close`.
- iOS build and simulator jobs (`ios` in `.github/workflows/ci.yml` and `ios-27`
  in `.github/workflows/ios-xcode27-nightly.yml`):
  `build (device)`, `build (simulator)`, `test (unit)`, and `test (shell UI)`;
  `xcodebuild` boots the simulator inside `test (unit)`.

Each phase logs `[phase] <scope> / <phase>: started` before work begins and
`[phase] <scope> / <phase>: <duration> (ok|failed)` on completion. If a job
stalls or times out mid-phase, `scripts/ci-timings.mjs` reads those lines from
the failing job's log and surfaces the phase sequence—marking any unfinished
phase as **stalled**—in the **First failure** block. Job logs always contain
ANSI colour codes, so the log fetch passes `gh api --allow-escape-sequences`
(gh 2.97 and later otherwise refuse the response, even into a pipe). Because
those logs are PR-controlled, the script strips every terminal control (CSI,
OSC, DCS and other string controls, 8-bit C1 forms, and stray C0/C1 bytes)
before parsing, so none reaches the step summary or stdout. API/reporting failure
cannot fail `CI required`. Test lanes also write elapsed summaries.

The September 21 sample of ten successful PR runs had a 25m43s median completion,
25m24s median Electron job and 14m09s median verify job. The older draft ran in
9m16s on a smaller suite; that is not a prediction for today's tests. Compare
multiple comparable full and selected-lane runs, including queue delays, failures,
reruns and total runner usage. Parallelism may trade more runner-minutes for less
waiting. Browser caches, install retries and further Linux migration are follow-up
experiments only if measured overhead or failures justify them.

On 2026-11-04, run [41789418295](https://github.com/sambitcreate/aiden-agent/actions/runs/41789418295)
hit the 20-minute job limit on Electron shard 1 after starting its final case;
GitHub's annotation explicitly identified the job deadline, with no individual
spec failure printed. Its three shards collected 118/80/96 cases. Shards 2 and 3
completed their test steps in 881/684 seconds; shard 1 was cancelled after 1,126
seconds of testing plus setup. The earlier run 41784199399 instead timed out on
shard 3, so refreshing weights from one fast runner alone would conceal the
variance. Four shards using the conservative complete-file measurements project
under 15 minutes each before the setup reserve, while the independent completed
run projects roughly 10–11 minutes. This adds one runner's setup cost in exchange
for headroom. It changes neither test timeouts nor retries; exact-head hosted CI
must still pass.

The Linux x64 job in run [41801806234](https://github.com/sambitcreate/aiden-agent/actions/runs/41801806234/job/126479810811)
failed the flaky-test gate on 2026-11-04: the Usage data persistence check read a
fresh profile's `settings.json` before it existed, then passed on its existing
retry. The switch updates optimistically, so its unchecked state does not prove
that the first settings write has finished. That test now treats only `ENOENT`
as a pending poll result and still requires persisted `analytics.enabled: false`
before relaunching and checking the switch again. A filesystem regression also
requires malformed JSON and other read errors to fail. This changes no product
behavior, test timeout, retry policy or flaky-test gate.

The local proactive suite also exposed a fake-clock ordering failure in the
held-event gap test on 2026-11-04. A fixed 20 ms pause could expire before a
timer's store read finished; the next clock advance then missed a retry timer
registered afterward. The test now gates that read deliberately and waits for
the dispatcher's drain before advancing again. It checks the full five-minute
boundary, exact run order and settled durable receipts without a timing guess.
The production event dispatcher and its limits are unchanged.

Electron shard 2 in run [41813917090](https://github.com/sambitcreate/aiden-agent/actions/runs/41813917090/job/126521250640)
failed the flaky-test gate on the Bot-browser held-tab reveal case: its first
attempt failed the gray-pixel assertion and its existing retry passed. The
fixture showed a new password field after two seconds without establishing that
the periodic held-tab scanner had observed it first. A controlled slow scan
reproduced the unmasked field and text leak under that unsupported premise.
The fixture now waits for the real scanner to finish observing the new password
before the person presses Show, then retains every pixel, no-secret and typing
refusal assertion. Its standalone Electron uses sRGB so exact red controls do
not depend on a host display profile, and pixel snapshots follow two animation
frames after the person's page action rather than assuming load/click means
paint has finished. Production masking, its documented
first-observation limitation, timeouts, retries and the flaky-test gate remain
unchanged.

macOS Electron shard 4 failed the flaky-test gate on the Bot sign-in held-tab
case on PR #838 (run [44480107376](https://github.com/sambitcreate/aiden-agent/actions/runs/44480107376)),
PR #875 (run [45012146127](https://github.com/sambitcreate/aiden-agent/actions/runs/45012146127/job/137213169353))
and PR #876 (run [45013317593](https://github.com/sambitcreate/aiden-agent/actions/runs/45013317593/job/137188222625)):
after the release the Bot got "This tab's password protection was not ready when
it was released". The fixture answered **I'm signed in** as soon as the held tab
reported the callback page loaded, before the browser's own privacy read of that
page had finished. Releasing a held tab whose current page was never inspected
is refused on purpose (a later read cannot tell what a shown password field used
to be), so the fixture raced the product's fail-closed rule rather than finding a
product bug. It now waits for the held tab's read of the callback page, one that
began after the page stopped loading, before the person answers, as the
Bot-browser fixture already does. A person looking at the page answers well after
that read. The release rule, timeouts, retries and the flaky-test gate are
unchanged.

On 2026-11-23 the hosted macOS queue was measured across every CI run since
the self-hosted Mac Studio routing was reverted (#594, 2026-10-28). A full run
does about 25 minutes of work, but pull-request runs took a median of 2 h 08 m
and main runs 7 h 05 m, because macOS jobs waited a median of 40 minutes for one
of the plan's five macOS slots (41% waited over an hour) while Ubuntu jobs
started at once. All five slots were busy 44% of the time, and Electron E2E used
45% of all macOS job minutes. Pull requests therefore stopped running the full
E2E suite on macOS: Linux runs their selected specs and macOS runs only the
macOS-only ones. Main keeps every spec on macOS.

On 2026-11-22 the macOS Electron E2E jobs outgrew four shards. On `main`
(run [45019275411](https://github.com/sambitcreate/aiden-agent/actions/runs/45019275411))
shards 2 and 4 hit the 20-minute job limit, and on PR #882 shard 1 hit it on both
attempts (run [45064649034](https://github.com/sambitcreate/aiden-agent/actions/runs/45064649034)),
each time with no failed test, still running specs when cancelled. The four jobs
of that PR run took about 70 minutes of runner time together, against 57 minutes
on `main` run 45004973683 earlier the same day, so even a perfect four-way split
leaves under two minutes of headroom per job. CI now runs five macOS shards,
which brings an even split to about 14 minutes per job for one more runner
setup. The 20-minute job limit, retries and the flaky-test gate are unchanged.

On 2026-12-04 the cold fallback weights outgrew both shard plans once the
subagent background and workflow specs joined `main`'s suite: the busiest of five
macOS shards came to 906 s and of three Linux shards to 1,507 s, each a few
seconds past the 900 s and 1,500 s windows that keep 180 s of headroom after the
120 s setup reserve. With no measured timing for the new specs, `main` now plans
six macOS shards (`E2E_SHARD_COUNT`) and `linux-e2e` runs four. The job limits,
the headroom and reserve, retries and the flaky-test gate are unchanged.

On 2026-11-11 the flakes that kept `main` red between 2026-11-05 and 2026-11-10
were fixed at their causes, without adding a retry or weakening an assertion.
One wall-clock ceiling was raised; the iOS item says which.

- The design-canvas region test (`renderer-other`, job 129429421249) gave the
  lazy canvas chunk RTL's one-second `waitFor` to load. It now awaits that module
  itself, then leaves only the render after it to `waitFor`. Under 90 concurrent
  runs it failed 87 times before the change and 0 times after.
- Three voice-recorder tests (`renderer-other`, job 127324138476) checked
  `recording` and the live transcript reset straight after `onTranscript`. Those
  updates render from an async `onstop` callback outside `act`, so the checks now
  wait for that render too.
- The subagent shell runner's stalled `setsid` cases (`runtime-subagents`, job 128208665607) raced the fixture's own one-second bound against the runner's
  two-second deadline. That deadline also covers helper and shell startup, so on
  a slow host it fired first. The fixture runs now take a deadline that only a
  real hang reaches, and the fixture's own bound decides the result.
- Design-canvas text editing (Electron, job 130172496593) reloaded a page under
  the next edit. FSEvents could report the canvas's own write late. The watcher
  now records the digest of each write the canvas makes and drops a report whose
  file still holds those bytes. An event that names no file could also be a
  stylesheet or image beside the page, so it is put down to that write only
  under three conditions:
  - It arrives within three seconds of the write. A report still waiting for
    the quiet period when those seconds pass is judged by when its event
    arrived.
  - Every file beside the page still has the size, inode, and modification and
    change times it had when the write began. The walk skips hidden folders,
    which the watcher ignores, and stops after 500 entries; a larger folder
    counts as changed.
  - None of those files was modified or changed in the three seconds before
    the write began, or since. This catches a stylesheet changed while the
    walk was running, which the walk itself may have taken in, and one changed
    just before the edit whose report arrives late.

  The canvas's write changes only the page itself. Editing two pages in one
  folder within three seconds can still reload the first page once more than
  needed, because its neighbour changed.

  Each page such an event queues is checked on its own. The edited page stays,
  while every other page, and a page whose neighbours changed, is still
  reported. The editor reloads the page itself when no frame shows the change in
  place.

- Terminal docking (Electron, job 130153055685) lost the order of typed input.
  Each keystroke's access check waits on disk, and `ipcMain.handle` lets those
  handlers finish out of order. Input for one session is now written in the
  order it arrived.
- Three iOS foreign-run tests in `AidenChatTests` (jobs 127594787585,
  128145304945 and 130166879005) timed out. Their waits counted 500
  ten-millisecond sleeps on the main actor, while the work they waited on ran
  off it. In those runs ordinary tests took up to 43 seconds on the stalled
  host, and the count ran out before the stub answered. Waits for a lookup to
  finish now await the lookup tasks themselves and then assert the exact
  request count. The remaining condition waits are bounded by 30 seconds of
  wall-clock time, the same failure-only ceiling `waitForRequests` uses. That
  is longer than the old budget of about 5 to 9 seconds. A six-second stub
  stall fails all three tests under the old waits.

Still open. None of these reproduced their CI symptom locally in 10–20 repeats
each:

- `crash-reporting.spec.ts:41`: an unhandled "Target crashed" right after a
  browser tab's renderer is killed (job 130172496756). Locally, 5 of 10
  repeats failed differently: the fixture's first `firstWindow` timed out.
- A first turn that is never answered, in `worktree-folder-deleted.spec.ts:15`
  (job 130053226128).
- `testHeldHomeHTTPResponseCannotReplaceSettlementOrNewerHomeOwner` (job
  127814921450).

Later on 2026-11-11, the last two fixed-count polls in `AidenChatTests` (a
local `waitUntil` and `waitUntil(attempts:)`) took the same 30-second
wall-clock ceiling as `waitForCondition`. Neither had failed yet, but both
counted main-actor turns the same way. The `bots-persistence.spec.ts:10`
failures (jobs 128096428982, 128273572690 and 128292737560, all on
2026-11-07) predate bb90b9125. That change removed about 6.8 seconds of
Keychain calls from each Bot turn, which had pushed the first answer past
the spec's 10-second expectation. It has not failed since, so it is no longer
listed as open.

`AidenChatMarkdownTests.testAPressDuringAStreamIsNotLostToTheNextToken`
failed on 2026-11-11 (job 130752861135). It pressed the copy button after a
fixed 50 ms pause, and the runner had not redrawn the next token yet, so the
press copied the old source. The test now waits, up to the helper's 3-second
ceiling, until the new code text is in the accessibility tree.

`bot-plans.spec.ts:15` failed again on 2026-11-11 (job 130773369673, after
jobs 128235396340 and 128250445861). Chromium's keyboard scroll animates, and a
Home press sent while the End animation was still settling sometimes left the
plan review at the bottom. The review now handles Home and End itself and jumps
straight to its top or bottom, so the test presses Home once and expects the
first step back in view.

The 30-second `waitForCondition` ceiling is an explicit exception to the
AGENTS.md rule against raising timeouts. It applies to all of that helper's
roughly 30 callers in `AidenChatTests`. For the lookup waits it is only a
backstop, because those now await the lookup tasks. For the two "live foreign
output" waits in `testIdleChatAttachesToARunTheRosterAnnouncesAndShowsItLive`
and `testAnnouncedRunNotYetRegisteredIsAttachedByOneRetry`, the longer ceiling
is the whole fix: nothing deterministic was found to wait on instead.

The exception is justified on three counts:

- The wait polls a condition against the wall clock instead of counting
  main-actor turns, so it ends as soon as the output appears and costs nothing
  on a healthy host.
- The old budget was a count of sleeps, not a time. On a stalled CI host it ran
  out after about 5 to 9 seconds, while ordinary tests in those runs took up to
  43 seconds.
- It matches `waitForRequests` (38ab09a53), which already used a 30-second
  wall-clock ceiling.

Replacing those two waits with an expectation the stub fulfils, once it has
served the run's events and the model has shown them, would make the ceiling
bound only a failure there too.

On 2026-11-12 the design-canvas watcher and frame-picture gaps left out of
#793 were closed:

- A folder beside an edited page that is reached through a link now counts as
  changed. The walk never enters a linked folder, so a stylesheet or image
  inside it could change while neither the link nor its target folder did, and
  its one unnamed event inside the three seconds was put down to the canvas.
- The "touched since shortly before the write began" check now reads the
  write's start on the clock that stamps the workspace's files. That offset
  is taken from the page's own times just after the canvas writes it. A
  network volume whose clock runs behind the Mac's could otherwise stamp a
  stylesheet changed during the walk as older than the write.
- A write's note of the files beside its page is let go when its three
  seconds end, not at the next report.
- Of two pictures of one frame captured at once, the one whose capture
  started last is kept, whichever comes back first.
- The "page edited in place" canvas test had polled between `act` calls
  because RTL's `waitFor` hung there, never returning or timing out. The hang
  was the check itself: a failed `assert.equal(iframe, null)` makes Node's
  strict assertion diff happy-dom's whole inspected `<iframe>` against `null`.
  That synchronous diff had not finished after 40 seconds in any local run,
  so neither `waitFor`'s interval nor its timeout could run. The check now compares a
  boolean, as the rest of the file does, and uses `waitFor`.

On 2026-11-20 the macOS Electron E2E startup hang was traced to
`crash-reporting.spec.ts:41`. The hang hit `guided-setup.spec.ts:6` (job
136038828632), `follow-through-lifecycle.spec.ts:30` (job 136069197442) and
`environment-devices-tab.spec.ts:16` on `main` (job 136046189973). In each, the
first launch showed no window within 30 seconds, quitting then hung, and the log
showed `settingsPrepared:false`.

- The crash test ended its app with `process.crash()`. On macOS, ReportCrash
  then spends about 30 seconds on the crashed process and raises a "quit
  unexpectedly" dialog through UserNotificationCenter. An Electron launch that
  overlaps that window reaches `will-finish-launching` but never gets AppKit's
  `applicationDidFinishLaunching`, so `ready` never fires. Its main thread
  waits idle in `-[NSApplication run]`, and `app.quit()` before `ready` never
  completes.
- The hangs began when the shards moved on 2026-11-20, which put another spec's
  launch 30 to 50 seconds after the crash test. In 4 of the 5 jobs where the
  crash test sat just before `environment-devices-tab.spec.ts`, that launch
  hung. None of about 30 jobs that ran other specs straight after it hung.
- A probe workflow reproduced it (run 44680079058, 2 of 2 jobs). The fixture's
  new startup milestones read "will-finish-launching 1065 ms, native ready
  never, Playwright run 1878 ms". This also explains the `firstWindow` timeouts
  in local repeats of the crash test, listed as still open on 2026-11-11.
- The test now ends the process with `SIGKILL` from the same
  `uncaughtExceptionMonitor`, after Aiden's own monitor has written the pending
  crash record. A killed process leaves no crash report and no dialog, and the
  test's assertions do not depend on the signal: the relaunch's `after_crash`
  comes from the unclean-run marker. In the probe's validation run
  (44681438771), three macOS jobs ran the crash test with `SIGKILL` and then
  the device-tab and follow-through specs, three rounds each: all 9 rounds
  passed and no crash dialog appeared. Two control jobs kept `process.crash()`:
  both raised the dialog, and 2 of their 6 rounds hung with "native ready
  never".
- When the first window does not open, the fixture's error now lists the
  startup milestones the bootstrap recorded, so a later hang shows how far
  launch got.

On 2026-11-24 the blocking iOS job was failing or hanging on `main` (job 138014789163) and on PRs that touch no iOS code (#890, #900, #901, #904, #915).
Different tests failed each time, and every failing test had stalled for
minutes on a test that takes a fraction of a second locally:

- `AidenSandboxedHTMLTests.testAPreviewPageMakesNoNetworkConnections` ran
  192 and 345 seconds and missed a 30-second page load (jobs 138345806379,
  138355678757).
- `AidenNativeIntegrationTests.testReconcileEndsAnActivityFromAnOlderPairing`
  ran 128 seconds; its in-memory demo machines took about 95 seconds to
  connect, past the scheduler's 10-second probe (job 138386215673).
- `AidenChatTests.testUploadCleanupRevocationDoesNotDeadlockRemoval` ran 228
  and 596 seconds (job 138014789163, then an `IDERunOperation` crash in
  xcodebuild, and #904's run 45340108118).
- #900's run 45336499109 hung after 2,512 passes with both clones silent until
  the 50-minute limit, and #890's run had a clone time out connecting to
  `com.apple.instruments.deviceservice.lockdown`.

Two causes were fixed:

- The XCTest step ran two parallel simulator clones on the 3-core, 7 GB hosted
  runner. The clones took 6 to 9 minutes to boot before any test ran, and
  then the suite took 1,360 to 1,550 seconds of wall time, more than the 759
  to 1,032 seconds its tests summed to. One test host grows to about 1.6 GB
  over a local full run, so two of them plus WebKit content processes left
  whole test processes stalled. The step now passes
  `-parallel-testing-enabled NO` and runs one simulator, in both iOS jobs.
  Local Xcode keeps the scheme's parallel setting. On one simulator the full
  suite ran in 273 seconds locally (2,569 passed) with the host's load
  average near 130.
- `AidenChatProgressLifecycleURLProtocol.releaseHeldRequest()` only completed
  a request that had already been held. A request that arrived after the
  test's release was still held, with nobody left to release it, so a test
  whose request was late waited on it until the session's request timeout
  instead of failing at its own short wait. Release now ends the hold, and
  each `AidenChatTests` test starts by resetting the fixture's holds,
  overrides and open stream.

On 2026-11-30 the recurring `electronApplication.evaluate: Resulting promise was garbage collected.` Electron E2E flake (for example `tests/e2e/chat-top-bar.spec.ts:470` in Linux E2E (2/3), run 46495218569 / job 142119443579, and `setWindowWidth` in design-mode specs after relaunch) was traced to Playwright's CDP `Runtime.callFunctionOn` (`awaitPromise: true`) interacting with Node's V8 inspector interrupt dispatch:

- When a main-process `evaluate` or `evaluateHandle` arrives while Electron's main process is executing a synchronous JavaScript turn (heavy right after `firstAidenWindow` resolves, as `main/index.ts` releases startup IPC admission and dynamically loads deferred background services), Node's inspector IO thread delivers it via `v8::Isolate::RequestInterrupt`. That interrupt returns to the interrupted turn before V8 drains microtasks.
- For synchronous return values (such as `undefined` from `BrowserWindow.setSize` / `setBounds`), V8 Inspector's `ProtocolPromiseHandler` wraps the value in a new unreferenced `v8::Promise` tracked with a weak handle and queues its `.then` response microtask. An ordinary V8 GC during the remainder of the interrupted turn collects that unreferenced promise before microtasks drain and rejects the CDP call with `Promise was collected`, which Playwright rewrites to `Resulting promise was garbage collected.`
- A Linux Cua Space probe against unmodified Aiden on Electron 43.8.4 / Playwright 1.62.1 reproduced `14/240` hits across 8 launches with raw `app.evaluate`, and `0/240` hits when execution is deferred through `setImmediate`.
- `tests/e2e/electron-evaluate.ts` (`patchElectronEvaluate`) now wraps `app.evaluate`, `app.evaluateHandle`, and handles returned by `app.evaluateHandle` on every launch in `tests/e2e/fixtures.ts`, deferring execution into a `setImmediate`-backed Promise so libuv's immediate queue strongly roots the Promise across any interrupted turn and settles it on a clean event-loop turn. `withStartupMilestones` retains the unpatched `rawEvaluate` for startup-hang diagnostics. `tests/e2e/electron-evaluate.test.ts` covers the V8 inspector reproduction and evaluate semantics.

On 2026-12-04 and 2026-12-05 these CI failures did not come from the PRs'
changes. No check, timeout, retry or the flaky-test gate was changed for them.

- Pullfrog failed on #1068 and #1065 after 46 to 47 minute runs, with no
  failed step and a missing log blob. Each was rerun once.
- iOS build and simulator tests (required) on #1070: `xcodebuild
test-without-building` printed nothing for about 35 minutes, until the
  50-minute job limit cancelled it, with no test failure. The failed jobs were
  rerun once.
- iOS (Xcode 27, non-blocking) on #1061 exited 65 with "Early unexpected exit,
  operation never finished bootstrapping" and "Lost pending connection to the
  test runner before launch". Sandboxed-page timeouts in that job were also
  seen on `main`. The job does not block, so it was left alone.
- Android build and APK on #1061 failed after about 3 minutes while Gradle
  downloaded a Maven artifact (`DefaultExternalResourceArtifactResolver.downloadByCoords`).
  A fresh run after merging `main` cleared it.
- Linux E2E (1/4) on #1047, which touches no design-mode code, failed
  `design-live-directions.spec.ts` "C: Adopt v2 writes v2's code into the page,
  sends both copies to the Trash and takes their frames off" on its first
  attempt. The dependent Linux arm64 and Linux x64 jobs then failed only at
  "Require selected Linux builds". The test was identified by matching the safe
  test reporter's sha256 `testId` against `playwright test --list`.
- Earlier in the same window: the `portable-config-core` concurrency test, the
  Android emulator zip download, `design-live-components.spec.ts` Scenario B,
  `crash-reporting.spec.ts` and `inline-visuals.spec.ts`, an `ENOTEMPTY` in
  `forked-context-pruned`, and an `ENOTCONN` in
  `scripts/bot-inbox-writer.test.mjs:103`, thrown synchronously by
  `child.stdin.end`.
- Android build and APK on #1078 hit Maven Central `429 Too Many Requests`
  twice. A fresh run after merging `main` cleared it.
- Core git on #938: `main/services/board-server-main.test.ts:261` read
  `'running'` where it expected `'stopped'`. The rerun passed.
- CLI package on #938: `packages/cli/tests/parity.test.mjs` failed in teardown
  with `ENOENT` on a rename. The rerun passed.
- Pullfrog on #938 stopped when its runner received a shutdown signal during
  `npm install`. It was rerun once.
- iOS (Xcode 27, non-blocking) on #1081 timed out after 30 seconds on
  "EventSource: sandboxed page finishes loading", as on `main`.
- iOS shell UI on #1084 (which touches no iOS code, after #1082):
  `AidenAgentSliderUITests.testANewChatStaysOnTheStopItStartedOn` failed with
  `No New chat button after opening Workspaces twice: app in the foreground; Workspaces tab selected; at the Workspaces root; navigation bars ["Workspaces"]; drawer closed; no system alert`
  while unit tests passed.
- Runtime-subagents on #1084 hit the known `ENOTEMPTY` teardown flake in
  `main/services/subagents/forked-context-pruned.test.ts` (`run-retry-fail-1`);
  the subsequent run passed.
- Runtime-subagents on #1087 (`d35ab82`, run 47692597826 / job 146218842856)
  hit the same `ENOTEMPTY` teardown flake in `forked-context-pruned.test.ts`
  (`run-retry-fail-1`); the next run passed.
- iOS shell UI on #1087 (`f4c1070`, run 47696430440, which touches no `ios/`
  code; unit tests passed on both attempts and the full job passed on `449cb01`):
  attempt 1 (job 146231755343) failed `AidenShellUITests.testUnpairedChatsOffersPairingAndExplainsInvalidManualInput`
  with keyboard focus staying on `Computer address` instead of `Setup code or pairing payload`;
  attempt 2 (job 146258759248) passed that test and hit the known
  `AidenAgentSliderUITests.testANewChatStaysOnTheStopItStartedOn`
  (`No New chat button after opening Workspaces twice`) plus
  `AidenSandboxedHTMLUITests.testATapOnAPreviewLinkAsksFirstAndAScrollNeverDoes`
  (`a real tap must offer the link`).
- iOS shell UI on #1124 (`fd37cff`, run 48493982672 / job 148989446388, whose
  `ios/` changes are comments only): the known
  `AidenAgentSliderUITests.testANewChatStaysOnTheStopItStartedOn`
  (`No New chat button after opening Workspaces twice`, Workspaces tab selected
  at its root). Unit tests passed, as did the Xcode 27 job. It failed again on
  `3d394f0` and is explained below.
- Linux E2E shard 3 on #1129 (run 48830500415) read the title request when it arrived after the chat request. The browser-grab spec now finds the user message carrying the browser element before checking its context, redaction and thumbnail.

The iOS shell UI smoke's `No New chat button` failures on #941, #938 and #1082
were not a flake. On iOS 26 the dock's `accessibilityRepresentation` reported
tab frames wider than the 258 pt track it draws, so a tap at the Workspaces
frame's centre landed beside the tab. #1082 removed the representation, and
`AidenStateMatrix.newChatButton` now names the screen state when the button
never shows.

The failures of that test on #1084, #1087 and #1124 had another cause,
reproduced under CPU load on the iOS 26.5 simulator. Installing the app makes
`liveactivitiesd` start it in the background for Live Activities that earlier
tests left behind. When that start beat XCUITest's, the test joined a process
without its `-AidenDemoScenario` arguments, which had no paired computer and so
no New chat button. The first UI test after the unit tests is the one exposed.
`AidenStateMatrix.launch` now detects that screen and launches once more.

Release workflows, signing/notarization, publication and repository protection
settings remain unchanged. The previous draft's release-admission rewrite has
been removed to keep release hardening separate from this CI rollout.

Shared public Remote DTO, parser and limit modules select both native clients even when edited without a server file, including Bot watches, Open work, routine models and their separately served directory, starter Bot presets, peers and resume contracts. Connection cards, message outcome categories, triage patches, approval controls and custom-model inputs also select native validation. Native source comments naming TypeScript files are not a complete contract inventory. Add newly mirrored public contracts to the inventory and cover their single-file classification. Generic host helpers remain on the desktop/CLI/Linux route.

On 2026-12-14 two `main` E2E failures were fixed at their causes without
changing any timeout, retry, assertion or the flaky-test gate:

- `Electron E2E (2/6)` failed on `tests/e2e/workspace-settings.spec.ts` because
  its `requestWith` helper matched the last request quoting the prompt, which
  could be the tool-free chat-title side request instead of the agent completion
  carrying `<name>Release notes</name>`. The helper now considers only
  `/v1/chat/completions` requests with the agent's tool schema, matching the
  fixture's own title/agent request distinction.
- `Linux E2E (4/4)` flaked on `design-live-components.spec.ts` Scenario C:
  after Focus cards only one node was selected for 10 seconds (`Expected: 8`,
  `Received: 1`). A local Focus cards request selects `placed ∪ already` frames,
  while main's companion `designCanvas:focus` broadcast carries no `select` and
  can name only `placed`. `receiveFocus` only preserved local `select: true` for
  an exact frame-set match, so that broadcast replaced the pending request and
  left the previous Styles frame selected. `receiveFocus` now keeps the local
  request when the broadcast names a subset of its frames, and
  `activateComponentCards` selects the target frames directly when the reply
  arrives. A unit regression test covers the subset broadcast.

On 2026-12-20 (UTC) iOS (Xcode 27, non-blocking) failed on #1231 (`f33b1b1`,
run 50550803629 / job 155985506251), which touches no `ios/` code.
`AidenVisualViewerTests.testAnInlinePageCannotPromptWithoutATouchAndItsHeightsArriveCoalesced`
hit its own 10-second wait for a real web view (`Timed out`) and is listed four
times. The same job failed on `main` on 2026-12-17 (`27a7a9f`, the known
sandboxed-page timeout) and 2026-12-18 (`7b26c47`,
`AidenInboxTests.testLoadMoreAsksEachMachineWithAPageLeftOnce`). The job does
not block, so it was left alone, and no check, timeout or retry was changed.

## Cua Space disk reclaim

`cua cache prune` drops old image digests inside the VM, but its `datadisk` is mounted without `discard`, so the space returns to macOS only after `fstrim`. The runner invokes cua's internal `limactl` best-effort after teardown; the manual form is `LIMA_HOME=~/.cua/runtimes/linux/vm/_lima <limactl> shell --workdir / colima-cua sudo fstrim -v /mnt/lima-colima-cua`. Tests of the runner set `CUA_HOME` so they never touch the real VM.

## Dependency vulnerability auditing

- **Pull request delta gate (`dependency-review` in `.github/workflows/ci.yml`)**: Runs on `ubuntu-24.04` on `pull_request` events using `scripts/audit-deps.mjs --prepare-pr-diff` and SHA-pinned `google/osv-scanner-action/osv-scanner-action` with `--config=osv-scanner.toml` across all six production lockfiles and manifests (including `devDependencies` and `android/gradle/libs.versions.toml`). PRs that do not touch any production manifest or `osv-scanner.toml` exit quickly without scanning; manifest changes diff base vs head findings (`--base-json`) so newly introduced high or critical advisories fail **CI required** without blocking unrelated pull requests on pre-existing advisories or depending on GitHub's Dependency Graph API. `osv-scanner.toml` edits validate all six manifests against the updated config. `scripts/ci-required.mjs` allows `dependency-review` to skip only outside `pull_request` events (`push`, `workflow_dispatch`, `merge_group`) and fails closed otherwise.
- **Scheduled and `main` OSV-Scanner workflow (`.github/workflows/dependency-audit.yml`)**: Runs daily, on `workflow_dispatch`, and on `main` lockfile pushes on `ubuntu-24.04` with top-level `contents: read` and job-scoped `security-events: write`. It runs SHA-pinned OSV-Scanner with `--config=osv-scanner.toml` across all six production lockfiles and manifests (`package-lock.json`, `packages/cli/package-lock.json` including `devDependencies` bundled by `packages/cli/scripts/build.mjs`, `native/computer-use-broker/Cargo.lock`, `native/linux-managed-payload/Cargo.lock`, `android/gradle/libs.versions.toml` exported via `scripts/audit-deps.mjs --export-android-lockfile`, and `ios/AidenOnTheGo.xcodeproj/project.xcworkspace/xcshareddata/swiftpm/Package.resolved`), uploads SARIF results to GitHub Security, and fails on any unwaived high or critical advisory.
- **Release preflight gates**: `.github/workflows/release.yml` runs a blocking `ubuntu-24.04` `dependency-audit` job scanning root npm and both Rust `Cargo.lock` files before `macos-build` and `linux-release`. `.github/workflows/server-bundle.yml` scans the full `packages/cli/package-lock.json` graph before `npm run cli:dist`, packaging, and attestation.
- **Waivers and template exclusions (`osv-scanner.toml`)**: Temporary waivers for pre-existing advisories live in root `osv-scanner.toml` with explicit `effectiveUntil` dates and reasons. Template fixtures (`resources/design-app-template/package-lock.json` and `resources/design-board-runner/package-lock.json`) are excluded from release blocking and automated lockfile mutation.
- **Local reproduction (`npm run audit:deps`)**: Contributors can run `npm run audit:deps` locally (using `osv-scanner` on `PATH` or `OSV_SCANNER_BIN`) to run the same six-manifest OSV-Scanner check against `osv-scanner.toml`. It stays separate from offline `npm run verify:static`.
