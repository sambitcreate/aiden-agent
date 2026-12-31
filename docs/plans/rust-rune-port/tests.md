# Rust/Rune port: test inventory and parity infrastructure

> Revised 2026-12-05 by the plan review. Where this spec and the master plan disagree, the master plan wins; see its section 13 (Review dispositions).

Area owner: planner-tests. Scope: every TypeScript/JavaScript test in the repository, the runners
and CI wiring around them, and the Rust test conventions, parity ledger, checker, harness crates
and CI jobs that let the Rust/Rune port prove feature parity file by file and case by case.

This spec is the single authority for **how** tests port. Area specs (`shell.md`, `design.md`,
`settings.md`, `agent.md`, `storage.md`, `transcript.md`, `providers.md`, `remote.md`, ...) own
**which** of their files port in which milestone. Where an area spec proposed its own manifest
(`agent.md` `rust/parity/agent.toml`, `providers.md` `rust/scripts/parity.sh`, `shell.md`
`rust/tests/PARITY.md`), that proposal is replaced by the single ledger in section 3.5; their
tables become the seed for it (section 3.5.4).

Numbers below were computed from `git ls-files` at `bdb4b26c6` with a classifier script (kept in
the session scratchpad; it becomes `cargo xtask parity seed`, section 3.6). Case counts count
`test(`/`it(`/`test.skip(`/`test.only(` calls at line start plus the 25 multi-line `test(` openers,
so they are within about 1% of the real number.

---

## 1. Inventory

### 1.1 What exists today

| Ecosystem | Files | Cases | Runner | Where it runs |
| --- | ---: | ---: | --- | --- |
| `node:test` unit/integration/component (`*.test.ts`, `*.test.tsx`, `*.test.mjs`) under `main/`, `renderer/`, `scripts/`, `packages/cli/tests/`, `tests/e2e/*.test.ts` | 1,920 | 23,370 | `tsx --test` / `node --test` | `scripts/run-ci-tests.mjs` lanes, `npm run test:*` |
| Playwright Electron (`tests/e2e/*.spec.ts`) | 103 | 358 | `playwright test --config=playwright.config.ts` | `e2e` (5 macOS shards), `linux-e2e` (3 Ubuntu shards) |
| Playwright Chromium (`tests/generative-ui/*.spec.ts`) | 2 | 19 | preserved `test:generative-ui` | preserved lane |
| **Total JS/TS** | **2,025** | **23,752** | | |
| iOS XCTest (`ios/AidenOnTheGoTests`, `ios/AidenOnTheGoUITests`) | 110 | n/c | `xcodebuild` | `ios`, `ios-27` |
| Android JUnit (`android/app/src/test`) | 170 | n/c | Gradle | `android` |
| Swift packages (`native/apple-foundation-models`, `native/cua-s1-forms`) | 5 | n/c | `swift test` | `apple` |
| Rust helpers (`native/computer-use-broker`, `native/linux-managed-payload`) | 2 crates | n/c | `cargo test` | `macos` lane, Linux payload jobs |

The iOS, Android, Swift and existing Rust helper tests are **out of scope** for porting: the
mobile apps are consumers of the Remote API contract and keep their own tests; the Rust desktop
server must keep them green through the shared fixtures in `protocol/aiden-remote/v1/fixtures/`
(section 3.4). Electron's own `native/*` helpers are replaced, not ported (section 4.3).

Frameworks actually used (`git grep` counts over test files): `node:test` 1,920 files, Vitest 0,
`@testing-library/react` 236, `react-dom/server` `renderToStaticMarkup` 76, `happy-dom` 19
(installed by `main/bots/test-dom.ts` as the first import, e.g.
`renderer/components/sidebar/chat-row.test.tsx:1-2`), `mock.timers` 57, `mock.fn`/`mock.method`
53, injected clocks (`now: () =>`, `clock`, `nowMs`) 318, `process.env` mutation 25,
`process.platform` branches 73, `@earendil-works/pi-ai` 180, `pi-agent-core` 67, `pi-durable` 27,
`pi-mcp` 26, `chord` 32. Snapshot files: 0 (`.snap`/`__snapshots__`). Template-literal titles: 6.
Duplicate titles within a file: 0. `describe(`: 10 files. `t.test` subtests: 0. Skips/todos: 123.

### 1.2 By package and kind

Kinds (heuristic, first match wins): **e2e** Playwright Electron spec; **chromium** Playwright
browser spec; **policy** `scripts/` build/CI/release test; **view** renders React
(`@testing-library/react`, `react-dom/server|client`); **source-contract** reads `styles.css`,
`.ts(x)`, `.css` or `.md` source text and asserts on it; **contract** file name contains
`contract`, imports `protocol/`, or reads a `fixtures/*.json`; **process** spawns children
(`node:child_process`); **integration-net** opens sockets (`node:http|https|net|tls|dgram`,
`createServer`); **integration-fs** uses the file system or temp dirs; **unit** everything else.

| Group | Files | Cases | unit | integration-fs | integration-net | process | contract | source-contract | view | e2e | chromium | policy |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| main/handlers | 76 | 650 | 51 | 15 |  |  | 4 | 6 |  |  |  |  |
| main/services (flat) | 482 | 6994 | 260 | 133 | 31 | 23 | 22 | 13 |  |  |  |  |
| main/services/&lt;subdir&gt; | 552 | 7608 | 285 | 181 | 15 | 45 | 9 | 11 | 6 |  |  |  |
| main/ (other) | 24 | 165 | 21 | 1 |  | 1 |  | 1 |  |  |  |  |
| renderer/components | 192 | 1934 | 2 | 2 |  |  | 1 | 3 | 184 |  |  |  |
| renderer/lib | 235 | 1891 | 193 | 4 | 1 |  | 7 | 7 | 23 |  |  |  |
| renderer/shared | 133 | 1192 | 118 | 2 |  | 3 | 6 | 4 |  |  |  |  |
| renderer/ (other: main, design, images, pill, canvas, bot-bubbles, component-sink, preload) | 130 | 1842 | 38 |  |  |  |  |  | 92 |  |  |  |
| packages/cli | 15 | 396 |  | 1 | 2 | 11 |  | 1 |  |  |  |  |
| scripts | 79 | 698 |  |  |  |  |  |  |  |  |  | 79 |
| tests (e2e, generative-ui) | 107 | 382 | 1 |  |  | 1 |  |  |  | 103 | 2 |  |
| **Total** | **2025** | **23752** | **969** | **339** | **49** | **84** | **49** | **46** | **305** | **103** | **2** | **79** |

`main/services/<subdir>` by size: design-canvas 95, subagents 79, bot-runtime 44, browser 26,
bot-computers 25, devices 24, telegram 24, bot-routine-events 16, gemini-live 15, create-images 14,
acp 11, follow-through 11, analytics 10, approval-gate 9, computer-use 9, goal 9,
workspace-artifacts 9, rpiv-todo 8, then 33 directories with 1-7 files.

### 1.3 By product area (seed for the ledger `area` field)

Heuristic path/name mapping; the area specs' tables override it when the ledger is seeded.

| Area (spec) | Files | Cases | Notes |
| --- | ---: | ---: | --- |
| Agent runtime, tools, approvals, MCP, hooks, git/worktrees (`agent.md`, integrations) | 326 | 4,080 | 180 files import pi packages; port only after `aiden-agent-*` exists |
| Bots, Telegram, bot runtime (later) | 327 | 3,724 | no v0.1 surface |
| Design mode / canvas / Studio (later) | 204 | 3,450 | no v0.1 surface |
| Computer Use, browser, devices, Live, speech, images (later) | 233 | 2,382 | no v0.1 surface |
| Remote, peers, CLI (`remote.md`) | 131 | 2,281 | contract fixtures shared with iOS/Android |
| Subagents, ACP, workflows (later) | 121 | 1,484 | |
| Settings, onboarding, diagnostics (`settings.md`) | 69 | 805 | |
| Providers, models, credentials (`providers.md`) | 106 | 781 | |
| Transcript and composer (`transcript.md`) | 82 | 751 | |
| Shell, sidebar, windows, keyboard (`shell.md`) | 82 | 701 | |
| Storage (`storage.md`) | 28 | 469 | |
| Design system (`design.md`) | 21 | 194 | |
| Build/CI/release tooling (this spec) | 79 | 698 | `scripts/` |
| Unclassified (scheduled tasks, Live/assistant, memory, terminal, profile share, misc) | 251 | 2,245 | assigned by `parity seed` from spec tables, else `owner: "unassigned"` |

At the time of writing the eight finished area specs name 636 of the 2,025 files (109 of them in
more than one spec, which the seed resolves by the spec that lists a Rust target for it). About
1,400 files belong to areas with no spec yet (bots, design mode, subagents, Computer Use, devices,
Live): they enter the ledger as `pending` with `milestone: "later"`.

### 1.4 Runners, registry and CI (what the Rust side must mirror)

| Capability | Source | Behavior the Rust side must keep |
| --- | --- | --- |
| Unit lanes | `scripts/ci-test-registry.json` (`lanes`: core-git 536, runtime-subagents 512, renderer-other 682, macos 24 files), `scripts/run-ci-tests.mjs:20-24` (aliases), `docs/ci.md:117-131` | Every file runs exactly once; files whose assertions weaken off macOS live in a macOS lane. Rust: nextest filtersets + `platforms` in the ledger (3.7). |
| Registry policy | `scripts/ci-test-registry.mjs` `validateRegistry()`, `docs/ci.md:125-168` | Every test file is reachable from a blocking job or allowlisted with a reason, fails closed on stale allowlist entries. Rust: `parity check` (3.6) gives the same guarantee for `rust/`. |
| Prerequisite builds | `ci-test-registry.json` `prerequisites` (16, e.g. `worktree-remover-build`) | Native helpers built before tests. Rust: none for most operations (in-process); v1.0 Linux packaging must still ship the `secret-service-authority` and `global-shortcuts-portal` C helpers, which the Rust Linux supervisors spawn. |
| Preserved commands | `ci-test-registry.json` `preserved` (8: browser, generative-ui-chromium, terminal-coverage, ios-release-policy, native helper tests, ...) | Some suites keep their own process isolation. Rust: nextest runs each test in its own process by default, which covers the isolation reason. |
| Manual tests | `ci-test-registry.json` `manual` (4: two perf budgets, STT smoke needing models, Linux D-Bus integration) | Opt-in suites stay opt-in: Rust uses a nextest profile `manual`, never `#[ignore]` (3.7). |
| Change selection | `scripts/ci-changes.mjs:230-270` | `rust/` is today an **unknown path**, so every port PR selects every area (full CI). Section 3.8 proposes a `rust` area. |
| Required gate | `scripts/ci-required.mjs`, `docs/ci.md:40-48` | Jobs report `always` or by area; skips are only allowed when every area is false. |
| Playwright config | `playwright.config.ts:11-38` | Serial (`workers: 1`), 90 s test timeout, 10 s expect timeout, 1 retry in CI with `--fail-on-flaky-tests`, traces on failure, no video. |
| E2E fixture | `tests/e2e/fixtures.ts` (1,451 lines) | Fresh `user-data`, separate absolute `AIDEN_CONFIG_DIR`, env allowlist (`isolatedAppEnvironment`, `:645-656`), mock LM Studio on a random loopback port (`/api/v1/models`, `/api/v0/models`, `/v1/models`, `POST /v1/chat/completions`, `:434-449`), scripted replies (`enqueueToolScenario`, `enqueueStreamedReply`, `rateLimitCompletions`, `failCompletions`, `cutOffCompletions`, `answerToolFreeCompletions`, `hold/releaseCompletions`, `:138-177`), `relaunch()` (`:201-215`), leak reports at teardown, `assertNoPersistedProviderCredentials` (`:1069`). |
| E2E constants | `tests/e2e/fixtures.ts:44-49, 912-921` | `custom:lmstudio`, model `aiden-e2e-vision` / "Aiden E2E Vision", profile "E2E Local User", reply "Deterministic E2E response received.", workspace `aiden-e2e-workspace`, composer primary button names `Send message | Queue message | Set up Aiden Live | Start Aiden Live`. The Rust fake provider and harness use the same values so a TS and a Rust run of the same scenario are comparable. |
| Fake OpenRouter | `tests/e2e/fake-openrouter.ts` (154 lines) | Image generation and OpenRouter routing to loopback (later milestone). |
| Accessibility gate | `tests/e2e/axe-gate.ts:4-28`, `tests/e2e/accessibility.spec.ts:50-52` | WCAG 2.0/2.1/2.2 A+AA axe rules on every core surface; exclusion list may only shrink. |
| Window isolation | `tests/e2e/README.md` (Cua Space, xvfb on Linux) | Tests never open windows on the developer's display. Rust: no test opens a window at all (3.3). |
| Test-support modules | 51 files (`*test-support*`, `fake-*`, `*-fake.mjs`): e.g. `main/services/git-test-support.ts`, `mcp-test-support.ts`, `memory-test-support.ts`, `bot-runtime/test-support/faux.ts`, `github/github-fake-server.ts`, `gemini-live/fake-live-server.ts`, `tests/e2e/mcp-stdio-fake.mjs` | Each fake ports once into the owning crate's `testkit` module or into `aiden-testkit` when shared. |
| Shared fixtures | `protocol/aiden-remote/v1/fixtures/*.json` (10, consumed by TS, iOS `AidenRemoteContractFixture.swift`, Android `AidenBotContractTest.kt`), `protocol/aiden-appearance-v1.json`, `main/services/fixtures/` (67: search/web providers, Gemini, OpenAI responses), `tests/fixtures/` (design mocks), `packages/cli/tests/fixtures/` | Rust reads them **in place**; never copies them into `rust/` (3.4). |
| Reference UI harnesses | `renderer/component-sink/component-sink.tsx` (+ its test), `renderer/visual-snapshot/main.tsx` | Source of the React reference shots (design.md 3.9). |

---

## 2. Exact UX contract: what parity tests must pin

The tests infrastructure does not own a surface; it owns the **oracles** that prove another area's
surface is identical. Each dimension below names the oracle, its source of truth, and the tolerance.
These are binding for every area spec.

| Dimension | Oracle (Rust) | Source of truth | Tolerance |
| --- | --- | --- | --- |
| Copy | Exact string equality on AccessKit names/values and `ElementInfo.text`; `copy_parity` tests read the TS source string (settings.md 4.3) | The TS test's own literal (e.g. `chat-row.test.tsx:42-55` "Needs approval", "Working", "Failed", "Unread") | Exact, including `'` vs `’` |
| Roles, names, states | `Runtime::accessibility_json()` (`rune/src/runtime/api.rs:789`, dump format `rune/src/a11y/dump.rs:1-40`) queried by role + name | ARIA in the TS assertion (`aria-label`, `aria-busy`, `aria-haspopup`, `aria-expanded`, `aria-checked`, `aria-disabled`) | Exact. Rune `El` builders available: `role`, `label`, `busy`, `checked`, `checked_mixed`, `disabled`, `expanded`, `has_popup`, `level`, `live_region`, `labelled_by`, `described_by`, `shortcut_hint`, `required`, `invalid`, `read_only` (`rune/src/el/a11y.rs`). `aria-current`/`aria-selected` have no builder: see R5. |
| Keyboard | `Runtime::key(KeyEvent { key, mods })` and `key_up` (`rune/src/runtime/input/api.rs:186, 222`; `Mods { shift, cmd, alt, ctrl, logo }` in `rune-edit/src/keys.rs:58-67`) | The TS test or Playwright `keyboard.press` sequence | Exact key sequence; `cmd` means ⌘ on macOS and Ctrl elsewhere, as Rune defines it |
| Focus | `Runtime::presented_focus_key()` (`api.rs:613`), `ElementInfo.focused`/`focus_visible` (`runtime/elements.rs:26-28`), `has_focus()` | TS `document.activeElement` / `toBeFocused()` | Exact element identity (Rune `key`) |
| Layout | `Runtime::presented(key) -> ([x,y,w,h], opacity)` (`api.rs:527`), `ElementInfo.rect` | React reference `getBoundingClientRect` of the selectors in each story's golden manifest (React components carry no `data-golden` attributes; master plan 5.3) | ±0.5 px boxes, ±1 px text widths, macOS only (fonts, R3) |
| Pixels | In-process offscreen render: `Gpu::test_headless()` → `Renderer::new(&device, OFFSCREEN_FORMAT)` → `Offscreen::new` → `render_runtime_to_offscreen` → `Offscreen::read` (`rune/src/render/offscreen.rs:107-160`, `render/device.rs:281-310`) | React reference PNG from headless Playwright Chromium | Per-pixel ΔE2000 ≤ 2 outside text, SSIM ≥ 0.985 overall (design.md 3.9); one comparator for every spec (answers agent.md open question 6) |
| Motion and timing | `Runtime::frame(dt)` with a virtual clock, `presented_pose(key)` sampled at fixed t; `set_system_reduced_motion(true)` | Motion tokens in `renderer/styles.css` / `renderer/shared/appearance.ts`, contract tests such as `renderer/lib/dialog-motion-contract.test.ts` | Pose at sample t within 1 frame at 60 Hz |
| States | Scenes: a named state fn per empty / loading / error / streaming / approval state (opencode-rune `AppSpec.scenes`, `rune/src/tooling.rs:17-26`) | The TS test's fixture props | Exact tree, pixel tolerance as above |
| Theme | `Env::new(system_dark, scale)` (`rune/src/runtime/cx.rs:5-12`), `set_system_dark`, `set_system_increased_contrast` | `protocol/aiden-appearance-v1.json`, `appearance.test.ts` | Exact token values |
| Accessibility gate | Structural checks over the AccessKit tree per surface: every interactive node has a name, no duplicate names among siblings of the same role, headings ordered, focus order equals visual order, text contrast from `ElementInfo.text_color` vs effective `fill` ≥ 4.5:1 (3:1 large) | `tests/e2e/axe-gate.ts:4-12` WCAG A/AA tags | Zero violations; exclusion list may only shrink, as in TS |
| Isolation and privacy | Harness asserts no outbound connection except to its own loopback fakes, no write outside its temp root, no provider secret persisted in plain files | `tests/e2e/README.md`, `fixtures.ts:645-656, 1069`, AGENTS.md "Network and privacy" | Zero |

Test timeouts mirror Playwright: per e2e scenario 90 s, per wait 10 s (`playwright.config.ts:20-23`),
expressed as nextest `slow-timeout` in the `e2e` profile; unit tests default to nextest's 60 s
slow warning and a 120 s terminate.

---

## 3. Rust design

### 3.1 Layout

```
rust/
  Cargo.toml                 workspace (shared file; orchestrator owns edits)
  rust-toolchain.toml        stable, pinned like opencode-rune (channel 1.99.1, clippy, rustfmt)
  clippy.toml                disallowed-methods (3.2)
  .config/nextest.toml       profiles: default, ci, e2e, golden, manual
  crates/
    aiden-testkit/           headless test support (no Rune), dev-dependency only
    aiden-rune-test/         Rune Runtime harness: queries, input, goldens, comparator
    aiden-fake-provider/     loopback LM Studio/OpenAI-compatible fake (port of tests/e2e/fixtures.ts mock)
    aiden-e2e/               in-process AppHarness over aiden-desktop (dev-only)
    <area crates>/tests/parity/main.rs + <stem>.rs   ported TS tests (3.3)
  xtask/                     aiden-xtask: parity, goldens, arch-check, ci
  parity/
    tests.json               the ledger (3.5)
    tests.schema.json        JSON Schema for the ledger
    fixtures/<area>/         byte goldens generated from TS (owned by area specs)
    reference/<story>/       React reference PNG + rects JSON (design.md 3.9)
  tools/
    reference-shots/         Node .mjs + Playwright Chromium, headless (design.md owns)
    ts-fixtures/             Node .mjs generators run with `node --import tsx`, read-only over main/ and renderer/
```

Node tools under `rust/tools/` are `.mjs`, not `.ts`, so they stay outside the
"every tracked TypeScript file belongs to a CI-checked tsconfig" policy
(`scripts/check-ci-policy.test.mjs:2237`); they are still linted by the root `eslint .`. No file
under `rust/` is named `*.test.mjs`/`*.test.ts`, so the JS registry policy never claims it.

### 3.2 Determinism rules (enforced, not advised)

opencode-rune's `clippy.toml` bans ambient time and env (`std::env::var`, `SystemTime::now`); the
port adopts that and goes further because tests rely on it:

```toml
# rust/clippy.toml
disallowed-methods = [
  { path = "std::env::var",          reason = "read env once at the platform boundary; pass PlatformPaths/AppEnv" },
  { path = "std::env::var_os",       reason = "same" },
  { path = "std::env::set_var",      reason = "unsafe in edition 2024 and racy in parallel tests; inject config" },
  { path = "std::env::remove_var",   reason = "same" },
  { path = "std::time::SystemTime::now", reason = "use the injected Clock (aiden_testkit::FakeClock in tests)" },
  { path = "std::time::Instant::now",    reason = "use the injected Clock; Rune frames use the runtime's virtual clock" },
  { path = "std::thread::sleep",     reason = "tests advance FakeClock; production waits on the Clock" },
  { path = "rune::Tx::open_url",     reason = "route through the harness-recorded opener (opencode-rune harness-log pattern)" },
  { path = "ureq::Body::as_reader",  reason = "read a buffered body through aiden_net_trust::read_bounded_body" },
  { path = "ureq::Body::into_reader", reason = "same" },
]
```

- Edition 2024 makes `std::env::set_var` `unsafe`; with `#![forbid(unsafe_code)]` the 25 TS
  tests that mutate `process.env` cannot be ported literally. They port by passing the value
  through the code's config/`PlatformPaths` struct, which is how production code must read it.
- Clock: one `Clock` trait (`now_ms() -> i64`, `monotonic() -> Duration`, `sleep_until`) owned
  by the kernel crate (shell.md); `aiden_testkit::FakeClock` implements it with `advance(ms)`.
  The 318 TS files with injected `now` and the 57 with `mock.timers` map onto it.
- Randomness and ids: injected `IdSource`; tests use a seeded sequence.
- Network: production HTTP agents are built through one constructor; tests get a loopback-only
  agent (`aiden_testkit::net::loopback_agent()`), which refuses any host but `127.0.0.1`/`::1`.
  Local discovery browses and announces on loopback only, under a service type of the test process
  (`aiden_peer::loopback_test_service_type()`): the system's responder repeats a real Aiden there.
  CI Linux runs the test binaries in an unprivileged network namespace (3.8) so a stray egress
  fails, which is the Rust analogue of AGENTS.md's privacy rule.
- Opening things: every external open (URL, reveal in Finder) goes through an opener trait; the
  harness records instead of opening, as opencode-rune's `crates/harness-log/src/lib.rs:1-45`
  does for proof runs.

### 3.3 Test conventions

**Placement.** One TS test file ports to one Rust module. Ported tests live in the crate that owns
the code, in a single integration-test binary per crate to keep link time bounded (about 1,850
files would otherwise be 1,850 binaries):

```
rust/crates/aiden-shell/tests/parity/main.rs     // mod chat_row; mod sidebar_workspace_groups; ...
rust/crates/aiden-shell/tests/parity/chat_row.rs
```

Module name is the TS stem in snake_case. If two TS files with the same stem land in one crate
(71 stems repeat across the repo, e.g. `dev-log`, `design-app`), prefix the parent directory
(`handlers_design_app.rs`). Tests that need private items go in `src/<module>/tests.rs` under
`#[cfg(test)]` and carry the same header. Rust-only tests (no TS twin) go in `tests/<name>.rs`
or in-crate `mod tests` and carry no `port-of` header.

**Markers.** The checker reads two line comments, nothing else (no proc macro, no `syn`):

```rust
//! port-of: renderer/components/sidebar/chat-row.test.tsx

use aiden_rune_test::{Harness, Role};

/// ts: each row state shows its one status pill next to the title
#[test]
fn each_row_state_shows_its_one_status_pill_next_to_the_title() {
    for (state, pills) in [(RowState::NeedsApproval, &["Needs approval"][..]), /* ... */] {
        let h = Harness::mount(ChatRowFixture::new("Fix the build", state), (320.0, 40.0));
        assert_eq!(h.labels_by_role(Role::Image), pills, "{state:?}");
        assert!(h.has_text("Fix the build"));
    }
}
```

- `//! port-of: <ts path>` at the top of the module (one line per TS file if, rarely, one Rust
  module ports two tiny TS files; the ledger must then list the same Rust path for both).
- `/// ts: <exact TS title>` directly above the test attribute. Template-literal titles keep
  `${...}` verbatim (`/// ts: command palette preserves selected chat on live ${field} change`).
- Function name: snake_case slug of the title, truncated at 100 chars, de-duplicated with `_2`.
- A parametrised TS test (a loop around assertions, or a loop around `test(`) ports as one Rust
  test with the same loop; no `rstest`/`test-case` dependency.

**Async.** Crates on tokio use `#[tokio::test(start_paused = true)]` so tokio time is virtual;
sync crates (ureq-based providers, opencode-rune style) use plain `#[test]` with `FakeClock`.
`aiden-testkit` is runtime-agnostic.

**Assertion mapping.**

| TS | Rust |
| --- | --- |
| `assert.equal` / `strictEqual` / `deepEqual` / `deepStrictEqual` | `assert_eq!` (`pretty_assertions` for structured diffs) |
| `assert.ok(x)` | `assert!(x)` |
| `assert.match(s, /re/)` | exact comparison when the regex pins a literal; otherwise `regex` crate, dev-only |
| `assert.throws` / `assert.rejects` | `assert!(matches!(r, Err(Error::Kind { .. })))`; never compare error `Display` unless the TS test compares the message (then exact) |
| `mock.fn()` / `mock.method()` | a hand-written fake implementing the trait plus `aiden_testkit::Recorder<T>` for call logs (no `mockall`) |
| `mock.timers` / injected `now` | `FakeClock::advance` |
| `mkdtemp(tmpdir())` | `aiden_testkit::TempRoot` (`tempfile::TempDir` with `user_data()`, `config_dir()`, `home()`, `workspace()` subpaths) |
| `createServer` fakes | `aiden_testkit::net::FakeHttp` on `127.0.0.1:0` |
| `child_process` git fixtures (`git-test-support.ts`) | `aiden_testkit::git::Repo` (real `git` binary, isolated `HOME`, `GIT_CONFIG_NOSYSTEM`) passed through `Command::env`, never the process env |
| `process.platform === "darwin"` branches | `#[cfg(target_os = "macos")]` when the code differs at compile time; `aiden_testkit::platform::require(Platform::MacOs)` (prints one `skip:` line, returns) when it differs at run time; the ledger records `platforms` |
| `@testing-library/react` `render` / `screen.getByRole` / `fireEvent` | `aiden_rune_test::Harness` (3.3.1) |
| `renderToStaticMarkup` + regex over `aria-label`/`data-*` | AccessKit tree queries; `data-*` hooks become Rune `.key("...")` lookups or assertions on view state; class names become token assertions on `ElementInfo` (`fill`, `radius`, `text_style`, `border_color`) |
| Source-contract (`readFileSync("renderer/styles.css")` + regex) | Assertions on `aiden-theme` token values and on built `El` styles via `ElementInfo`; **never** a grep of Rust source (AGENTS.md "Tests") |
| Playwright `page.getByRole(...).click()`, `keyboard.press`, `expect(...).toBeVisible()` | `aiden_e2e::AppHarness` with the same query API as `Harness` plus `wait_until(cond, 10 s virtual)` |

#### 3.3.1 `aiden-rune-test` API (grounded in Rune `0d2cad2`, see R1)

```rust
pub struct Harness<S: 'static> { rt: rune::Runtime<S>, clock_s: f64 }

impl<S: 'static> Harness<S> {
    /// `view` must be a fn item: Runtime::new takes `fn(&S, &mut Cx<S>) -> El` (runtime.rs:453),
    /// so fixtures carry their props inside `S`.
    pub fn mount(state: S, view: fn(&S, &mut rune::Cx<S>) -> rune::El, size: (f32, f32)) -> Self;
    pub fn with_theme(self, theme: TestTheme) -> Self;      // aiden-theme preset + Env::new(dark, scale)
    pub fn reduced_motion(self, on: bool) -> Self;          // Runtime::set_system_reduced_motion
    pub fn keyboard_access(self, on: bool) -> Self;         // set_full_keyboard_access / set_tab_visits_controls
    pub fn settle(&mut self);                               // frame(0) + settle_all() (api.rs:108)
    pub fn advance(&mut self, ms: f64);                     // frame(dt) in 1/60 s steps

    // queries over accessibility_json() (api.rs:789) joined with elements() (api.rs:521) for rects/focus
    pub fn by_role(&self, role: Role, name: &str) -> Node;  // panics with the tree dump on 0 or >1 match
    pub fn all_by_role(&self, role: Role) -> Vec<Node>;
    pub fn by_label(&self, label: &str) -> Node;
    pub fn by_text(&self, text: &str) -> Node;
    pub fn by_key(&self, key: &str) -> Node;                // Runtime::find / presented
    pub fn query_by_role(&self, role: Role, name: &str) -> Option<Node>;

    // input (input/api.rs:22-232): pointer at the node's centre, keys, text, paste, wheel, IME
    pub fn click(&mut self, node: &Node);                   // pointer_move + pointer_down + pointer_up + frame
    pub fn right_click(&mut self, node: &Node);             // secondary_down/up
    pub fn hover(&mut self, node: &Node);
    pub fn press(&mut self, chord: &str);                   // "mod+shift+k", "F6", "Escape"; parsed to KeyEvent
    pub fn type_text(&mut self, text: &str);                // Key::Text per grapheme
    pub fn paste(&mut self, text: &str);
    pub fn wheel(&mut self, node: &Node, dy: f32);
    pub fn a11y_action(&mut self, node: &Node, action: accesskit::Action); // accessibility_action (api.rs:771)

    // state
    pub fn focused(&self) -> Option<Node>;                  // presented_focus_key (api.rs:613)
    pub fn state(&self) -> &S;
    pub fn update(&mut self, f: impl FnOnce(&mut S, &mut rune::Tx));

    // snapshots
    pub fn tree(&self) -> serde_json::Value;                // normalised: rects rounded to 0.5, ids stripped
    pub fn snap(&mut self) -> Option<Rgba>;                 // Gpu::test_headless(); None + one skip line when RUNE_ALLOW_NO_GPU=1 and no adapter
}

pub mod golden {
    pub fn assert_tree(h: &Harness<impl Sized>, name: &str);             // compares to parity/reference/<shard>/<story>/tree.json through the ARIA→AccessKit table; a Rust-owned snapshot (AIDEN_UPDATE_GOLDENS=1) is only an extra regression check
    pub fn assert_rects(h: &Harness<impl Sized>, story: &str);           // vs parity/reference/<story>.rects.json
    pub fn assert_pixels(img: &Rgba, story: &str, mask: &[Rect]);        // vs parity/reference/<story>.png, ΔE2000/SSIM
}
```

`Node` carries role, name, value, states (checked, expanded, disabled, busy, has_popup), rect,
focused, focus_visible and the Rune key. Failure messages print the relevant subtree, like Testing
Library's `prettyDOM`. Fonts: the harness registers the same font files the app registers (design
spec) through `Runtime::add_font` / `set_font_families` (`api.rs:401-403`) so text metrics match
the binary.

#### 3.3.2 `aiden-e2e::AppHarness`

In-process equivalent of `tests/e2e/fixtures.ts` `test.extend({ aiden })`:

```rust
pub struct AppOptions {
    pub portable_config_seed: ConfigSeed,          // Empty | LmStudio (fixtures.ts:129)
    pub workspace_seed: WorkspaceSeed,             // None | Named(String) | Many(Vec<String>)
    pub app_flags: Vec<(String, String)>,          // replaces appEnvironment; passed as AppEnv, not process env
    pub lm_studio_catalog: Option<Vec<String>>,
    pub size: (f32, f32),                          // 1280x800 default
}
pub struct AppHarness {
    pub root: TempRoot, pub provider: FakeProvider, pub ui: Harness<aiden_desktop::App>,
}
impl AppHarness {
    pub fn launch(opts: AppOptions) -> Self;       // builds aiden_desktop::App with PlatformPaths under root
    pub fn relaunch(self) -> Self;                 // drops services (runs quit barrier), rebuilds from the same root
    pub fn wait_until(&mut self, what: &str, f: impl Fn(&Self) -> bool); // virtual 10 s budget, polls services + frames
    pub fn finish_lm_studio_onboarding(&mut self);       // fixtures.ts:888
    pub fn composer_primary_button(&self) -> Node;       // fixtures.ts:912-921
    pub fn choose_folderless_workspace(&mut self, name: &str); // fixtures.ts:923
    pub fn wait_for_toasts_to_clear(&mut self);          // fixtures.ts:952
    pub fn assert_no_persisted_provider_credentials(&self); // fixtures.ts:1069
}
```

It never creates a window: `aiden-desktop` must expose `App::new(paths, env) -> App` plus the
`view` fn so the harness can host it on a plain `rune::Runtime`; window creation stays in the
binary's `main`. A separate binary smoke test runs the built `aiden-desktop` with Rune's headless
flags (`--snap <png> --scene <name>`, `rune/src/tooling/flags.rs:135-271`), exactly as
opencode-rune's `apps/desktop/scripts/smoke-app.sh:18-25` does, and asserts a non-empty PNG.

#### 3.3.3 `aiden-fake-provider`

Port of the mock LM Studio in `tests/e2e/fixtures.ts`: `GET /api/v1/models`, `/api/v0/models`,
`/v1/models`, `POST /v1/chat/completions` with SSE, request capture, and the scenario API
(`enqueue_tool_scenario`, `enqueue_streamed_reply` with `push`/`push_delta`/`finish`,
`rate_limit_completions`, `fail_completions`, `cut_off_completions`,
`answer_tool_free_completions`, `hold_completions`/`release_completions`). Same constants as
section 1.4. Built on `std::net::TcpListener` + a thread per connection (no tokio requirement),
so both sync and async crates can use it. `fake-openrouter.ts` follows in the image milestone.
providers.md's protocol goldens use the same crate's SSE writer for recorded transcripts.

### 3.4 Wire-contract fixtures shared with TS

- Rust tests read shared fixtures in place through
  `aiden_testkit::repo_file("protocol/aiden-remote/v1/fixtures/contract.json")`, which resolves
  from `CARGO_MANIFEST_DIR` up to the repository root and fails if the file is not tracked.
  Consumers today: TS (`main/services/aiden-remote-*.test.ts`), iOS
  (`ios/AidenOnTheGoTests/AidenRemoteContractFixture.swift`), Android
  (`android/.../AidenBotContractTest.kt`); Rust becomes the fourth. A fixture change must keep
  all four green in one PR (AGENTS.md "Mobile contract changes").
- Fixtures that exist only as TS computations (system prompts, tool JSON Schemas, appearance
  token maps, approval hashes; agent.md, design.md, settings.md) are generated by
  `rust/tools/ts-fixtures/*.mjs` (run with `node --import tsx`, read-only over `main/` and
  `renderer/`) into `rust/parity/fixtures/<area>/`, checked in, and regenerated by
  `cargo xtask parity fixtures` (which shells out to Node; dev-only, never in the Rust test run).
  Each generated file starts with a header naming its generator and the TS commit.
- Byte-for-byte fixtures (JSON) are compared after parsing with `serde_json` `preserve_order`
  when key order is part of the contract (as opencode-rune's workspace dependency does), and
  canonicalised otherwise.

### 3.5 Parity ledger: `rust/parity/tests.json`

#### 3.5.1 Format

```json
{
  "$schema": "./tests.schema.json",
  "version": 1,
  "tsBaseline": "bdb4b26c6",
  "entries": [
    {
      "ts": "renderer/components/sidebar/chat-row.test.tsx",
      "area": "shell",
      "spec": "docs/plans/rust-rune-port/shell.md",
      "kind": "view",
      "milestone": "v0.1",
      "status": "ported",
      "rust": ["rust/crates/aiden-shell/tests/parity/chat_row.rs"],
      "platforms": ["macos", "linux"],
      "excludedCases": [
        { "title": "a remote row carries its host marker and a ••• menu named for the chat", "reason": "remote rows ship in v0.3 (remote.md)", "milestone": "v0.3" }
      ],
      "portedAgainst": { "commit": "bdb4b26c6", "sha256": "4f0c…" }
    },
    {
      "ts": "scripts/configure-electron-fuses.test.mjs",
      "area": "build-ci-release",
      "spec": "docs/plans/rust-rune-port/tests.md",
      "kind": "policy",
      "milestone": "n/a",
      "status": "not-applicable",
      "naCategory": "electron-only",
      "reason": "Electron fuse flipping; a Rust binary has no fuses. Hardening of the Rust binary is covered by the release milestone's packaging tests."
    }
  ]
}
```

Field rules (enforced by `tests.schema.json` and the checker):

| Field | Type | Rule |
| --- | --- | --- |
| `ts` | repo-relative path | Unique; must be a tracked TS/JS test file unless `status` is `ts-ahead` or `ts-removed` |
| `area` | enum | `shell`, `design`, `settings`, `agent`, `storage`, `transcript`, `providers`, `remote`, `integrations`, `bots`, `design-mode`, `subagents`, `computer-use`, `devices`, `live`, `build-ci-release`, `unassigned` |
| `spec` | path | The area spec that decides it |
| `kind` | enum | `unit`, `integration`, `contract`, `view`, `golden`, `e2e`, `source-contract`, `policy`. Area specs' letters map as: U→unit, I/M→integration, C (remote)→contract, C (shell/transcript)/V→view, G→golden, E→e2e, S→source-contract |
| `milestone` | enum | `v0.1`, `v0.2`, `v0.3`, `v0.4`, `v0.5`, `v0.6`, `v0.7`, `later`, `n/a` |
| `status` | enum | `pending`, `partial`, `ported`, `not-applicable`, `ts-ahead`, `ts-removed` |
| `rust` | path[] | Required for `partial`/`ported`; each file must exist and carry `//! port-of: <ts>` |
| `platforms` | enum[] | Where the TS test does its full work (`macos`, `linux`); defaults to both |
| `excludedCases` | `{title, reason, milestone?, naCategory?, coveredBy?}`[] | TS case titles deliberately not ported (yet); a version `milestone` means pending; `milestone: "n/a"` needs a case `naCategory`: `electron-source-grep` (only greps Electron/TS source), `js-runtime-only` (observes JS runtime machinery), `build-tooling` (asserts the TS npm script / CI registry plan), `removed-feature` (guards that an entry point TS removed stays rejected, where the Rust API never had a selector that could name it), `replaced` (the Rust port of another TS case already proves the same behaviour; requires `coveredBy`). Never for a case with real Rust behaviour |
| `naCategory` | enum | Required for `not-applicable`: `electron-only` (IPC, preload, fuses, BrowserWindow, Chromium), `build-tooling` (TS CI/registry policy), `replaced` (behaviour moved; requires `coveredBy`), `out-of-scope` (iOS/Android/Apple release), `removed-feature` |
| `coveredBy` | string[] | Rust test ids (`crate::module::fn`) that cover a `replaced` file |
| `reason` | string | Required for `not-applicable` and `partial`; plain sentence |
| `portedAgainst` | `{commit, sha256}` | Set when status becomes `partial`/`ported`: the TS file digest the port matched |

#### 3.5.2 Derived numbers (never stored)

The checker computes, per entry: TS case titles (scanned live from the TS file), Rust `/// ts:`
titles found in the listed files, missing titles, extra Rust titles with no TS twin, and whether
the TS file changed since `portedAgainst.sha256` (stale). Storing none of these keeps the ledger
hand-editable and merge-friendly; one entry per line block, sorted by `ts`.

#### 3.5.3 Status semantics

- `pending`: nothing ported. Allowed to have no `rust`. If any Rust file declares `port-of` this
  TS file, the checker fails ("flip to partial").
- `partial`: some titles ported; every missing title must be in `excludedCases` with a milestone.
- `ported`: every TS title is either matched by a `/// ts:` title in the listed files or listed in
  `excludedCases`; `portedAgainst` set.
- `not-applicable`: no Rust port; `naCategory` + `reason` required; `replaced` needs `coveredBy`
  pointing at existing Rust tests.
- `ts-ahead`: the port of a test from a newer `main` than this checkout's `main/` (`portedAgainst`
  names that commit and `reason` the version). Everything but the titles is checked, and a milestone
  counts it as ported; the checker fails ("flip to ported or partial") once the checkout has the
  file. It is for whole files only. A new case in a test file this checkout has in an older version
  can't be entered: a `/// ts:` title the older file lacks is `renamed-title`. Such a port names
  the title in a plain comment (`rust-only: v0.75.0 "..."`, `v0.75: ...` or `main: ...`), and its Rust
  file is listed in the row of the TS file; a Rust file has one `port-of`, so one that ports cases of
  several TS files stands in the row of the first. When `main`'s newer files arrive, `missing-title`
  names each of these cases; search the Rust tests for the title and make it a `/// ts:` line.
- `ts-removed`: the TS file was deleted upstream; the Rust tests stay (they still describe
  behaviour) until the area owner retires them. Lets the TS app keep evolving without breaking
  the Rust checker.

#### 3.5.4 Seeding

`cargo xtask parity seed` (run once, then hand-maintained):
1. Lists TS test files with the globs in 3.6 step 1.
2. Assigns `kind` with the section 1.2 heuristics, `area` with section 1.3.
3. Reads every `docs/plans/rust-rune-port/*.md` table row that names a TS path or file name and
   takes its spec, Rust target and milestone (v0.1 markers: `v0.1`, a `1` in a v0.1 column,
   `yes`); rows in several specs go to the spec that names a Rust target. A first parse of the
   eight finished specs finds 636 named files and 149 explicitly marked v0.1 (transcript 92,
   storage 25, settings 22, design 10); shell.md, agent.md, providers.md and remote.md use
   other milestone notations and are imported by name in the seed's per-spec rules.
4. Marks every `scripts/` row per section 4.3 and every Electron-only path
   (`*preload*`, `main/windows/`, `*electron*`, `*ipc*`) as `not-applicable` candidates for
   the owning spec to confirm.
5. Everything else: `pending`, `milestone: "later"`, `area` from 1.3 or `unassigned`.

### 3.6 Checker: `cargo xtask parity`

`rust/xtask` is a normal workspace binary (`aiden-xtask`, `#![forbid(unsafe_code)]`, deps:
`serde`, `serde_json`, `sha2`, `walkdir`, `jsonschema` (dev), no Rune). Subcommands:

| Command | What it does | Exit |
| --- | --- | --- |
| `parity check` | Structural validation (below). Default mode in CI. | 1 on any error |
| `parity check --strict` | Also fails on stale ports (TS changed since `portedAgainst`) and on unregistered TS files | 1 |
| `parity check --milestone <m>` | Fails unless every `<m>` entry is `ported` or `not-applicable` and none of its `excludedCases` names `<m>`. Cumulative: an entry of an earlier milestone also fails when one of its `excludedCases` is deferred to a milestone after its own and at or before `<m>` (a v0.1 row with a case excluded to v0.2 fails `--milestone v0.2`). `cargo xtask ci` runs it with `GATE_MILESTONE` (currently `v0.7`) | 1 |
| `parity verify --junit <path>` | Reads nextest's JUnit report and fails if any `/// ts:` test of a `ported` entry did not run and pass (catches `#[ignore]`, cfg-ed out, or filtered tests) | 1 |
| `parity report [--json\|--markdown]` | Progress per area × milestone (files and cases), stale list; prints to stdout only | 0 |
| `parity seed` / `parity sync` | Seed once; `sync` adds new TS files as `pending`/`unassigned` and marks deleted ones `ts-removed` (writes the ledger; never in CI) | 0 |
| `parity fixtures` | Runs `rust/tools/ts-fixtures/*.mjs` (dev only) | per tool |

`parity check` algorithm:
1. **TS discovery**: `git ls-files -z` for `main/ renderer/ scripts/ tests/ packages/cli/tests/`
   matching `*.test.{ts,tsx,mts,mjs,js,cjs}` and `*.spec.ts` (same set as section 1, 2,025 today).
2. **TS titles**: a small tokenizer (no JS parser): skips `//` and `/* */` comments and string
   contents, finds the identifiers `test`/`it` (optionally `.skip|.only|.todo|.fixme`) followed by
   `(` and whitespace/newlines, reads the first string literal (`"`, `'` or a backtick template;
   `${...}` kept verbatim). Playwright `test.describe("x", ...)` titles are not prefixed; titles
   are unique per file today (0 duplicates), and the checker fails on a duplicate so that stays
   true. Titles built from variables are reported as `<dynamic>` and must be handled with
   `excludedCases` or a literal-title refactor of the Rust side.
3. **Rust discovery**: walk `rust/crates/**`, `rust/features/**`, `rust/apps/**` and `rust/xtask/**` `*.rs`; collect `//! port-of:`
   headers and `/// ts:` lines (the next non-doc, non-attribute line must be a test attribute:
   `#[test]`, `#[tokio::test...]`).
4. **Rules** (errors):
   - every tracked TS test file has exactly one entry (warning, not error, until `--strict`;
     see open question Q1);
   - no entry for a path that is neither tracked nor `ts-ahead`/`ts-removed`;
   - schema valid; enum values known; `reason`/`naCategory`/`coveredBy` present where required;
   - `ported`/`partial`: every `rust` path exists and has the matching `port-of` header; ported
     titles ⊆ TS titles (a Rust `/// ts:` title that matches nothing means the TS test was
     renamed: fail with both names); `ported` covers all non-excluded titles;
   - every `port-of` header in Rust names a ledger entry whose `rust` list includes that file;
   - `pending` entries have no Rust file claiming them;
   - `coveredBy` ids resolve to existing `#[test]` functions.
5. **Output**: one line per problem (`path: rule: detail`), then the summary table. `--json`
   emits the same for tooling.

The checker itself has tests (`rust/xtask/tests/parity.rs`) on small fixture trees under
`rust/xtask/tests/fixtures/` covering each rule, the tokenizer edge cases (multi-line `test(`,
template titles, comments containing `test("`), and the JUnit cross-check.

`cargo xtask arch-check` (adapted from opencode-rune's `scripts/arch-check.sh`, minus its
"no tests" rule): crate layering, no cycles, `#![forbid(unsafe_code)]` in headless crates, single
Rune rev pin across the workspace, and no `std::env::set_var` anywhere including tests.

Other xtask commands: `aiden-rules [--staged]` (the AGENTS.md/DESIGN.md source rules, port of
`check-aiden-rules` without its three React hook rules, which only that script holds), `catalog [check|update]` (offline validation of
`resources/model-capabilities.json`; `update` refreshes from models.dev, manual only) and
`model-catalog-check --live <path> --bundled <path> --pi <version>` (offline id comparison).
`cargo xtask ci` runs `aiden-rules` and `catalog check` before the parity check.

#### 3.6.1 Reference-shot milestones

The React references show surfaces the Rust app does not ship yet. `rust/tools/reference-shots/run.mjs
--milestone v0.1|v0.2|v0.3|v0.4|v1.0` (default `v1.0`, `DEFAULT_MILESTONE`; `rust/tools/linux/run.sh
capture` takes `AIDEN_CAPTURE_MILESTONE`, same default) picks the hide list in `lib/v01-hidden.mjs`
(`hiddenOptionsForMilestone`): before each non-design capture it sets `display: none` on exactly
the surfaces the Rust side never builds at that milestone (Settings pages outside
`V01_SETTINGS_PAGES`/`V02_SETTINGS_PAGES`/`V03_SETTINGS_PAGES`, which follow
`settings_capabilities()`; slash commands outside `V0x_SLASH_COMMANDS`; Profile and the Device
connections popover; the Browser tool, v0.4; Read aloud, v0.5; the v0.1-only top-bar tools,
`Duplicate chat` and branch chip). Before v0.3 it also hides Scheduled, voice input, the Inline
visuals row and the Hooks/Scheduled tasks/Voice/Storage pages; at v0.3 it hides only the later
Settings tabs (`V03_LATER_SETTINGS_TABS`: Control other devices, Telegram, Text to Speech, Aiden
Live) and a tab strip left with one tab, and at v0.4 the v0.5 tabs. At v1.0 it hides only what the
Rust app does not have: the Image Generation and Bots (bubbles) Settings pages
(`V10_SETTINGS_PAGES` follows `PORTED_SETTINGS_SECTIONS`), slash commands outside
`V10_SLASH_COMMANDS`, Connect Tailscale server, and in the `shell-view` shard the Device connections
popover (the `aiden-shell` golden host has no `aiden-feature-peers`). Each rule names where Rust drops the surface. Never use
the list to hide a surface the milestone is meant to ship; the design shard never runs it.
Recapture the affected stories whenever the list or a milestone's page set changes. The v0.3
default was recaptured on 2026-12-09 for the stories whose trees or pixels changed (composer,
desktop a11y and window stories, settings About/Appearance/Approvals/Shortcuts, shell and top-bar
stories, Providers editor) on macOS and Linux; the feature golden hosts mirror it (`aiden-shell`
`NavCapabilities::V0_3` and `FakeShell.duplicate`, `FakeComposerHost.voice`, the settings golden's
desktop capabilities).

Every story was recaptured at v1.0 on 2026-12-21, on macOS and in the Linux container, and the
golden hosts follow: `aiden-shell` shows Profile, the settings golden uses the desktop's section list
and an empty diagnostics status, the composer golden offers the argument slash commands, and the
providers golden has a chat title provider. The `desktop` shard answers `app:getInfo` with
`DESKTOP_APP_INFO` (`lib/ipc-defaults.mjs`), the capabilities of Aiden on an Apple silicon Mac,
because its Rust side is the whole app; the feature shards keep the shared stub. The previous macOS
PNGs held slightly shifted colours (the `#f6f7f9` contract background was stored as `#f7f7f9`); the
new ones hold the exact token.
Captures pin the page timezone to UTC (the Rust goldens use a fixed UTC clock) and launch
Chromium through `lib/chromium-classic-scrollbars.sh` (`-AppleShowScrollBars Always`; Playwright
rejects non-flag `args`), so scrollbar gutters do not depend on the host's settings.

The `workbench` shard shows the workbench beside a chat (launcher, Review, Files, Browser, Terminal,
Context, Subagents, Devices, Artifacts), Quick View, the design canvas and Images, as the whole
v0.75.0 app draws them over stubbed answers. Its stories have no golden: `apps/aiden-desktop/tests/e2e/look_workbench/mod.rs`
puts the running Rust app in the same states and, with `AIDEN_SNAP_DIR` set, writes
`<state>-<light|dark>.png` for a person to compare with the React picture. A fixture may name another
with `extends` and give only what differs. Main's browser menus and its Browser settings open from
native menus, so there is no React picture of them.

#### 3.6.1a Reviewed differences from the React references

`golden::assert_story` compares every story with React first, at the limits of section 3.3 (they are
the same for every story). Rune and Chromium smooth edges differently, so many right pictures miss
the limits by a few edge pixels. Such a story keeps, in the crate that tests it,
`tests/golden/accepted/<story>/`: `<variant>.png`, the Rust picture somebody compared with React's,
and `accepted.json`, with the reason and the fingerprint of the `reference.png` it was judged
against (and tree rows or rects that are different on purpose). From then on the render must match
that picture, text included. These pictures are not references: deleting `accepted/` shows every
remaining difference from React again. An entry without a reason, one judged against another React
picture and one that is no longer needed fail.

To renew one after a change of the design:

1. `AIDEN_UPDATE_GOLDENS=1 cargo test -p <crate> --test golden` writes the new pictures with an
   empty reason, so the next normal run is still red.
2. Look at the old picture (git), the new one and React's `reference.png`, and compare with the
   renderer's own code. If the app is wrong, fix it and start again. The text mask of React's
   comparison hides moved text, so check the text's place by eye.
3. Write the reason of each picture into `accepted.json` and run the test again.

React references captured after v0.70 that the shared `rust/parity/reference/` does not hold yet
live in the testing crate's `tests/golden/reference/<story>/<variant>/`, which is read first.
The full-window scenes of `aiden-desktop` (`golden::assert_scene_pixels`) follow the same rules.

#### 3.6.2 Linux golden container

Linux Chromium references and the Rune render they are compared with are produced in **one**
image, `rust/tools/linux/Dockerfile`, so fonts, font rasterisation and the Chromium build are
shared:

```sh
docker build --tag aiden-rust-linux --file rust/tools/linux/Dockerfile rust/tools/linux
# capture the Linux references for a shard (writes linux-<variant>/ directories)
docker run --rm --volume "$PWD:/work" --volume aiden-rust-capture:/tmp/aiden-capture \
  aiden-rust-linux capture        # AIDEN_CAPTURE_SHARD / AIDEN_CAPTURE_STORY narrow it
# Keep the aiden-rust-capture volume: in a fresh /tmp/aiden-capture Vite re-optimizes its deps on
# the first story load and that load fails ("504 Outdated Optimize Dep"); rerun once warm.
# compare Rune with those references (tree, rect and pixel goldens)
docker run --rm --volume "$PWD:/work" --volume aiden-rust-target:/target \
  aiden-rust-linux goldens        # AIDEN_GOLDEN_ARGS="-p <crate>" narrows it
```

The image is Playwright's pinned Chromium (`v1.62.1`, matching `@playwright/test`) plus Rust
1.99.1, the workspace's Linux build packages and Mesa's lavapipe (`lvp_icd.json`) for a software
Vulkan device. The pinned test font is checked in: the Liberation 2.1.5 faces (Sans and Mono,
regular/bold/italic, OFL 1.1, `SHA256SUMS`) in `rust/parity/fonts/liberation`. `run.sh` verifies
the checksums, makes those files the container's only Liberation faces and checks that fontconfig
(Chromium's font source) resolves every pinned family and style to them. It sets
`AIDEN_REFERENCE_PLATFORM=linux`, `AIDEN_GOLDEN_PLATFORM=linux`, `AIDEN_GOLDEN_FONT`/`_MONO`/
`_FACES` (the same files) and the same families for the capture CSS (stories and the design sink);
`Harness::mount_golden` (and the sink) register every face through `Runtime::add_font`, set the
sans/mono families and pin the sans face's metrics in `aiden_theme::font_metrics`. Captures run in
a throwaway copy of the tree with its own `node_modules`, so they never replace the macOS
checkout's native modules; each captured `linux-<variant>/` replaces the repository's copy. Linux
references live beside the macOS ones in `linux-<variant>/{rects.json,reference.png}`; the React
`tree.json` stays the single platform-independent oracle in `<variant>/`, because every story
renders the stub's `platform: "darwin"` app on both hosts (the desktop golden launches the Rust
app with `Platform::MacOs` for the same reason). Only references captured with the tool are used;
never hand-edit or re-bless one. The references are captured on arm64, so CI runs the job on an
arm64 runner (rasterisation is only pinned per architecture).

Layout values that come from the face or the Chromium platform, not a design token, are computed
the way Chromium computes them rather than hard-coded from macOS:

- the space under an inline-block (a `<textarea>` on its parent's line box) is the strut's
  descent: ascent and descent rounded to whole pixels (a descent rounded down borrows a pixel from
  the ascent), then the descent plus the larger half of the leading
  (`aiden_theme::font_metrics::inline_block_descent`, checked against 12 Linux Chromium
  measurements; the system font keeps its measured 5 pt);
- the `scrollbar-width: thin` gutter is 11 px on macOS and 10 px on Linux
  (`aiden_ui::components::shell::SCROLLBAR_GUTTER`).

Status at v1.0 (2026-12-22, Rune `4742921e`): every macOS reference directory has a Linux twin (7
shards, 463 `linux-<variant>` directories), and all of them, on both platforms, were recaptured with
`--milestone v1.0`. After golden-harness triage (fixing `providers-advanced-catalogs` container
scroll via `overflow: clip`, bumping `appearance-page.golden.json` viewport to `760x2072` and
matching `.settings-page`'s `28 px` bottom padding in the settings host, opening `Advanced` via state
in the providers host to avoid retained hover fill, applying standard `rune_masks` text and
rounded-corner masks in `aiden-desktop` matching `assert_story`, and checking the measured Linux
Liberation Sans `18 pt` initial-tile offset in `aiden-feature-models`) and real UI parity fixes
(always rendering `Device connections` in the sidebar + invalidating its stamp when Remote is off,
wiring `Show Device` into the chat top bar and overflow menu behind `devices_enabled()`, restoring
the accessible-only `"Unavailable: "` slash prefix and slash palette `-4 px` anchor offset,
dropping `.pt(1.0)` on closed `settings_disclosure` panels, matching React `button` line-height in
composer approvals, workspace picker row heights, `Chat title provider` `w-48` select width,
workspace chip squircle/12 pt typography, Quick View icon + divider, inverted composer Live button
fill, `AidenActivityMark` in transcript callouts, and onboarding `Name` label line height), all 7
desktop scenes pass tree checks, all 6 macOS rect failures are resolved, and the `accessibility`
e2e gate passes. Residual v0.72 golden failures are Rune-vs-Chromium AA/font-rasterization pixel
diffs, intentional Wave 3 W3-1 settings search rows, upstream `rune-kit-core` markdown roles, and
virtualized row count; the golden baseline will move to `main`'s screens rather than chasing old
v0.72 AA pixel perfection.

So `rust-goldens-linux` and `rust-macos` stay **report-only**: they print the exact diffs without
gating **CI required**. No ΔE/SSIM/rect threshold was loosened (the 7 `aiden-desktop` scenes now
apply the same standard `rune_masks` text/corner masks that `assert_story` uses on every other
shard), and stories without a Linux reference print one skip line on Linux. When both are green
against the `main` baseline, promote them in one change: add both jobs to `jobs.required.needs` in
`.github/workflows/ci.yml`, add `Object.freeze({ areas: Object.freeze(["rust"]) })` for each to
`REQUIRED_JOB_RULES` in `scripts/ci-required.mjs`, flip the "stays report-only" assertion in
`scripts/check-ci-policy.test.mjs`, and update `docs/ci.md`.

Always run Linux goldens through `rust/tools/linux/run.sh goldens`. It pins the Liberation test font;
a plain `cargo test --test golden` in the same image uses another font and fails on text widths.

#### 3.6.3 Linux test pass (2026-12-22, arm64 container, offline)

Everything except `aiden-browser-engine` compiles, and clippy with `-D warnings` is clean. The suites
are **not green**, and no earlier Linux baseline exists to separate old failures from new:

- **Unit and integration.** 119 tests in the last large package group failed on Linux and not on macOS; 58
  of them fail both as root and unprivileged. Among them: folder watcher tests with a fake clock that
  give up before blocking file work finishes (the set changes from run to run), and the
  `aiden-remote-files` tests, whose workspace listing needs the Mac directory helper.
- **`aiden-desktop` e2e.** 837 passed, 94 failed, 2 skipped. 16 of the 94 pass as root, where nested
  `cargo` builds can write. 54 are live-design tests: the container has no Linux browser engine and not
  the full repo `node_modules`. The other 24 include tests that expect macOS shortcut names, and
  `navigation_queue::held_key_history…`, whose Linux branch presses Alt+Left although "Go back" has no
  such binding.

A usable Linux gate needs an image with the engine, the repo's `node_modules`, ffmpeg, a secret
service, and a writable target for an unprivileged user.

### 3.7 Running tests

`cargo-nextest` is the preferred runner (process per test, retries, JUnit, filtersets); it is not installed today, so `cargo xtask test` falls back to `cargo test` with the same binary selection (master plan 7.1). Selection is by test binary, never by name: ported Playwright specs live in `tests/e2e/main.rs`, goldens in `tests/golden/main.rs`. Profiles in
`rust/.config/nextest.toml`:

| Profile | Filter | Notes |
| --- | --- | --- |
| `default` | everything except `binary(e2e)`, `binary(golden)` and the `manual` group | local dev |
| `ci` | same, JUnit to `target/nextest/ci/junit.xml`, `retries = 0`, `fail-fast = false` | flaky tests are fixed, not retried (AGENTS.md "record a flake instead of weakening a check") |
| `e2e` | `binary(e2e)` in `aiden-e2e` and `aiden-desktop` | Parallel: each `AppHarness` owns its temp root and loopback port (Playwright runs serially only because Electron owns global state). `slow-timeout = { period = "30s", terminate-after = 3 }` = 90 s, as Playwright |
| `golden` | `binary(golden)` | pixel and rect goldens run on macOS; on Linux they run when `AIDEN_GOLDEN_PLATFORM=linux` selects the Linux Chromium references (3.6.2), else `pixel_goldens_enabled` prints one skip line and tree goldens still run |
| `manual` | perf budgets, live LM Studio (`AIDEN_E2E_LIVE_LMSTUDIO` analogue passed as an AppEnv flag), speech smoke | never in CI, mirrors `ci-test-registry.json` `manual` |

#### 3.7.1 Suites added in v0.2 wave D (2026-12-07)

Desktop e2e (`rust/apps/aiden-desktop/tests/e2e/`, each through the real app path):
`inbox_sidebar` (Inbox, triage, Snooze submenu keys, Dock badge, paired-phone approval),
`floating_chat` (Quick Chat window through `AppHarness::quick_chat`), `command_palette`,
`command_palette_contract`, `keyboard_shortcuts_dialog`, `approval_rules_settings`,
`approval_auto` (loopback fake provider and page server: Auto pass, Auto ask, Ask mode, Block
rule), `settings_connectors`, `workspace_settings`, `chat_copy_export` (copy, export, duplicate,
fork picker, fork with summary, Find in chat), `chat_preferences_sticky`, `chat_frozen_head` and
`interrupted_reply_resume`. Desktop parity adds `tests/parity/floating_chat_app.rs` and
`tests/parity/chat_preferences.rs`. Crate parity suites were added in `aiden-shell-core` (Inbox,
Dock badge, Quick Chat, command palette), `aiden-shell`, `aiden-keymap`, `aiden-shared`,
`aiden-slash`, `aiden-approvals` (rules page, judge, replay, spend, analytics, run taint),
`aiden-chats` (export, session copy, fork, deletion, titles, append commit, recent cache, startup
reconciliation, chat visibility, image placements), `aiden-chat-orchestration` (interrupted
reply, pending attention), `aiden-analytics` (diagnostics contract, health, support, renderer
diagnostics), `aiden-compaction` (`pi-legacy-session`), `aiden-transcript-core`,
`aiden-feature-transcript` (chat find bar, fork summary card) and `aiden-feature-settings`.

`aiden_e2e::Options.chat_titles` defaults to on, as TS e2e does (`tests/e2e/fixtures.ts`
answers the title request with the deterministic completion), so e2e chats get model titles and a
`chat-title` usage bucket; a test that needs the seed title must say so.

Flake notes (fixed, not retried):

- **MCP stdio connect (10 s).** The stdio handshake waited on `ps`/`lsof` probes with no timeout,
  so a loaded machine could hold `initialize` past the 10 s connect deadline. Every probe now runs
  through `aiden_mcp::transport::probe_output`, capped at `PROBE_TIMEOUT` (2 s) like TS's
  `spawnSync(..., { timeout: 2_000 })`; a timeout counts as no answer. (`R-S-sweep`)
- `hosts::mcp_controls::tests::approve_launch_refuses_a_fingerprint_that_was_not_shown` failed
  once in a full `--lib` run and passes alone (`R-S-chatcore`); record it if it recurs.
- **Apps using Aiden port range (e2e).** The loopback MCP server binds the first free port of a
  fixed range shared by every app in the e2e process, and a restart rebinds only the saved port,
  so a parallel test could take it. Tests whose app runs that server hold
  `aiden_e2e::hold_mcp_port_range()` (like `hold_remote_port_range`). (`R-final`)
- **Scheduled task result (e2e).** The run's `Finished` event reaches the Scheduled view
  asynchronously (TS: `schedule:updated`, then a refetch), so the test waits for the view's
  `last_result` instead of reading it right after the reply. (`R-final`)
- **Live dictation final answer (e2e).** The fake speech worker polls for its answer file to
  exist; a plain `fs::write` could be seen created but empty, so the final decode answered "".
  The answer is now written beside the file and renamed into place. (`R-final`)
- Open: `analytics_save_events` reports through the process-global analytics seam, which every
  app launch in the e2e process replaces. It failed once, only with extra app processes added on
  top of a full run. The fix is to run it with no other app alive (an exclusive harness lock, or
  its own test binary); record it if it recurs in a normal run.

Platform split mirrors the TS `macos` lane rule: a test whose TS twin is in the `macos` lane (24
files today: git, worktrees, workspace files, coding tools, devices, dictation paste, ...) gets
`platforms: ["macos"]` in the ledger and runs in the macOS Rust job; everything else runs on
Ubuntu.

#### 3.7.2 v0.5 parity and e2e coverage (Bots and media, 2026-12-16)

- **Crate parity suites (`cargo xtask test --profile ci`):**
  - **Bot crates (9 crates — 6 headless + 3 Rune feature):** `aiden-bots` (Bot identity, pause,
    avatars, capabilities, messages, memory, plans, open work, rules, peers, issues, learning,
    skills, wake-ups, health, delivery, settings changes, workspace chats, scheduled routines,
    shared `BotMutationGate`), `aiden-bot-computers` (Linux VM provisioning on Apple silicon Macs,
    control, RFB/VNC screen frames, SSH guest driver, bounded process/resource probes),
    `aiden-bot-runtime` (durable harness on Pi Durable's SQLite format, with both
    of Electron's session fixtures and an ignored test that runs the real library, streaming partials, tool assembly & effect-time revalidation,
    crash-recovery SIGKILL memo tests, live projection, `LegacyChatWorkHost`),
    `aiden-bot-routine-events` (event sources, Composio calendar/watch inspection, iMCP mail host),
    `aiden-bot-handlers` (desktop Bot command/IPC handlers), `aiden-telegram` (Bot API, bindings,
    inbound/outbound, markdown, queue, thread store), plus Rune feature crates
    `aiden-feature-bots`, `aiden-feature-bots-pages`, and `aiden-feature-bot-bubbles`, alongside
    `aiden-remote-server` Bot routes/sessions and `aiden-browser` Bot credential boundary tests.
  - **Speech, Live, Devices, and Webhooks crates:** `aiden-voice` (including `local_speech::live` /
    `local_speech_live_core`, 21 parity cases) and `aiden-voice-native`, `aiden-tts` (Read Aloud &
    voice resolution), `aiden-live` + `aiden-feature-live`, `aiden-devices` +
    `aiden-feature-devices` (including `ViewerRuntime` 3D Phone/Duo scene math and Android/iOS
    stream/feature parity), and `aiden-schedule` webhooks.
- **Desktop e2e suites (`rust/apps/aiden-desktop/tests/e2e/`, `cargo xtask test --profile e2e`):**
  - **Bots (18 suites):** `bot_access_requests`, `bot_browser`, `bot_computer_tab`, `bot_computers`,
    `bot_connect_card`, `bot_connector_watches`, `bot_handoff_own_screen`, `bot_live_chat`,
    `bot_messaging`, `bot_open_work`, `bot_peers`, `bot_plans`, `bot_routine_models`, `bot_sign_in`,
    `bots_persistence`, `bots_platform_contract`, `bots_sidebar_panel`, `bots_starter`.
  - **Devices & Simulators (8 suites):** `environment_devices_agent`, `environment_devices_android`,
    `environment_devices_features`, `environment_devices_stream`, `environment_devices_support`,
    `environment_devices_tab`, `settings_simulator_ssh_hosts`, `simulator_settings`.
  - **Speech, Read Aloud, Live & Webhooks (8 suites):** `composer_dictation`, `voice_dictation`,
    `voice_settings_gemini_setup`, `read_aloud`, `remote_speech`, `live_app_control`, `live_voice`,
    `scheduled_webhooks`.
- **Electron/WebAudio-only `not-applicable` rows (v0.5):** six Live & MediaRecorder rows
  (`renderer/lib/live-pcm-capture.test.ts`, `renderer/lib/pcm-recorder.test.ts` with `coveredBy` on
  `tts/voice_recorder.rs`, `renderer/lib/media-recorder-stop.test.ts`,
  `main/services/gemini-live/app-control/debugger-port.test.ts`,
  `main/services/gemini-live/display-capture-acceptance-core.test.ts`, and
  `main/services/gemini-live/display-media-contract.test.ts`) plus two Node `.mjs` Live
  spike/acceptance scripts (`scripts/gemini-live-electron-spike-core.test.mjs`,
  `scripts/gemini-live-google-acceptance.test.mjs`) are marked `not-applicable` with exact rationale
  in master plan §8.7.
- **Headless and no-Keychain test safety:** every unit and e2e suite runs without opening a host OS
  window or touching real OS key stores, microphones, cameras, screens, or VMs:
  - `ProviderKeyStore` injects `MemoryKeyring`, and Bot capability anchors read `EnvSnapshot`
    (`AIDEN_E2E_KEEP_AWAKE_LOG` / test profile) so e2e runs never write to the real macOS login
    Keychain or Linux Secret Service (`Review-Batch-8`).
  - `DesktopBotBubbles` checks `is_e2e_headless()` (`cfg!(test)`, `AIDEN_E2E_KEEP_AWAKE_LOG` in
    process env or `EnvSnapshot`, `AIDEN_HEADLESS`, or empty `rune::displays()`) so per-display
    overlay window controllers execute full access/state/view logic without spawning host windows.
  - Live voice replaces audio/screen/provider I/O with silent `LiveSeams` fakes, Devices injects
    fake host ports (`set_test_ports_factory`), and Bot computers never download restore images or
    start Lume VMs during tests.
- **Report-only pixel goldens:** `rust-goldens-linux` and `rust-macos` remain report-only and do
  not gate `CI required`; known settings (0/8 baseline from `S-sweep`) and onboarding (0/5 pixel)
  diffs remain unblessed until visual golden reconciliation.

### 3.8 CI for the Rust workspace

Landed in v0.2 (wave D). The jobs as they run are in [`docs/ci.md`](../../ci.md): required
`rust-parity` (`parity check --strict --milestone v0.7` since 2026-12-19, matching `GATE_MILESTONE`; also runs
on TS test-file changes), `rust-static` and `rust-test` (Linux, `ci` and `e2e` profiles, then
`parity verify`); report-only `rust-goldens-linux` (the 3.6.2 container) and `rust-macos` (golden
profile on PRs, whole `cargo xtask ci` on `main`). The original proposal follows; where it differs,
`docs/ci.md` and `.github/workflows/ci.yml` win.

1. **Area**: add `rust` to `ci-changes.mjs`: `rust/**` selects `rust` only (plus `desktop` when
   `rust/tools/**` changes, since those run Node against `renderer/`); `protocol/**` adds `rust`
   to its list; TS test files under `main/ renderer/ tests/` add `rust` so `parity check` sees new
   or renamed TS tests (cheap job only).
2. **Jobs** (all with SHA-pinned actions like the rest of `ci.yml`, caches keyed on
   `rust/Cargo.lock` + `rust/rust-toolchain.toml`, `~/.cargo/git/db` cached because Rune is a git
   dependency):
   - `rust-static` (ubuntu-24.04, `always` when `rust`): `cargo fmt --check`,
     `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo xtask arch-check`,
     `cargo xtask parity check`.
   - `rust-parity` (ubuntu-24.04, when `desktop` or `rust`): only `cargo xtask parity check`
     (builds `aiden-xtask` alone, under a minute warm), so a TS-only PR that renames a ported
     test is told immediately.
   - `rust-test-linux` (ubuntu-24.04, when `rust`): `cargo nextest run --workspace --locked
     --profile ci` inside `unshare --net --map-root-user` (needs the
     `kernel.apparmor_restrict_unprivileged_userns=0` sysctl CI already sets for Linux E2E), with
     `RUNE_ALLOW_NO_GPU=1`; then `cargo xtask parity verify --junit target/nextest/ci/junit.xml`.
   - `rust-test-macos` (macos-26): PRs run only `platforms: macos` tests and the `golden`
     profile, and only when Rust UI crates or `parity/reference/` changed (macOS capacity is the
     bottleneck, about 20 jobs/hour); `main` runs the whole workspace there.
   - `rust-smoke` (macos-26, main only at first): build `aiden-desktop` release, run
     `--snap` headless smoke (3.3.2).
3. **Required gate**: add the jobs to `ci-required.mjs` under area `rust` (and `rust-parity`
   under `desktop`/`rust`).
4. **Registry**: teach `validateRegistry()` that `rust/Cargo.toml` is executed by a blocking job
   (as it does for Swift packages and the CLI), so a workspace member can't silently drop out.
5. **ESLint**: add `rust/target/**` to the flat-config `ignores` (build scripts can emit `.js`).
6. **Docs**: `docs/ci.md` gains a "Rust workspace" section; `docs/plans/README.md` links the
   master plan (orchestrator).

### 3.9 What comes from opencode-rune, and what does not

opencode-rune's `AGENTS.md` "No tests" policy forbids `#[test]`, `tests/`, goldens and CI test
steps, and its `scripts/arch-check.sh` enforces that. The port rejects that policy and keeps the
rest of its tooling:

| opencode-rune piece | Use here |
| --- | --- |
| `clippy.toml` `disallowed-methods` (env, `SystemTime::now`, `rune::Tx::open_url`) | Adopted and extended (3.2) |
| `crates/harness-log` (record external opens in proof runs) | Same pattern behind the opener trait; tests assert on the record |
| `AppSpec.scenes` + `--snap`/`--scene` and `apps/desktop/scripts/smoke-app.sh` headless smoke | Scenes are the golden stories; smoke script copied for `aiden-desktop` |
| `stories/` playground and `--fixture` data | Fixture states for `Harness`/goldens instead of hand-built props |
| `scripts/arch-check.sh`, `scripts/clippy.sh`, `scripts/guardrails.sh` | Ported into `aiden-xtask arch-check` / `cargo xtask ci`, with the "zero tests" rule inverted to "every port-of resolves" |
| `[profile.dev.package."*"] opt-level = 1` + hot crates at 3 | Copied; keeps test builds and golden renders fast |
| Rune git pin block (rune + patched winit, wgpu-hal, sctk-adwaita, accesskit_*, parley_engine, naga) | Copied exactly into `rust/Cargo.toml` (orchestrator) |
| Explicit state machines rule | Machines are the unit under test: transition tables port 1:1 from TS `*-machine`/reducer tests |

Rune's own test idioms used here, read in its source: `Runtime::new(state, view, viewport, Env)`
plus `frame`/`update` (`runtime/tests/shimmer.rs:79`), `Gpu::test_headless()` +
`RUNE_ALLOW_NO_GPU` (`render/device.rs:285-310`), in-process offscreen PNG
(`runtime/tests/one_snap.rs:40-60`, `render/offscreen.rs:107-160`).

---

## 4. Test mapping

### 4.1 How each kind ports (all areas)

| TS kind | Files | Rust form | Crate/tooling |
| --- | ---: | --- | --- |
| unit | 969 | `#[test]` in the owning headless crate's `tests/parity` | `aiden-testkit` |
| integration-fs | 339 | `#[test]` with `TempRoot`; same file layouts | `aiden-testkit` |
| integration-net | 49 | loopback `FakeHttp`/real server on `127.0.0.1:0` | `aiden-testkit`, `aiden-fake-provider` |
| process | 84 | real `git`/shell with isolated env passed to `Command`; Electron child-process cases become not-applicable | `aiden-testkit::git` |
| contract | 49 | fixture conformance reading shared fixtures in place | `aiden-testkit::repo_file` |
| source-contract | 46 | token/`ElementInfo` assertions; doc/source greps dropped with reason | `aiden-rune-test`, `aiden-theme` |
| view | 305 | `Harness` tree + input tests; plus a `golden_*` test per v0.1 surface story | `aiden-rune-test` |
| e2e | 103 | `AppHarness` scenarios, one Rust test per Playwright test | `aiden-e2e`, `aiden-fake-provider` |
| chromium | 2 | later, with generative UI | |
| policy | 79 | mostly not-applicable; 4 port to `aiden-xtask` (4.3) | `aiden-xtask` |

Final disposition (2026-12-19, v0.7 done): 2,025 entries, 1,923 `ported`, 102 `not-applicable`,
0 `pending`/`partial`/`later`; TS cases ported 22,864/23,831 (the remaining cases are in
`not-applicable` entries). Of the 79 `scripts/` files: 14 ported (4 in v0.2, 1 in v0.3, 6 with
their subsystem, `vendor-cua-driver` 1/17 cases in v0.7), and 65 `not-applicable` — 36
`build-tooling`, 16 `electron-only`, 8 `out-of-scope`, and 5 `replaced` with verified
`coveredBy` Rust tests (`global-shortcuts-portal`, `secret-service-authority{,.integration}`,
`subagent-run-store-packaged-acceptance`, `vendor-lume`). `stt-smoke.test.ts` is `build-tooling`
n/a with a compiled opt-in manual test in `aiden-voice-native` not run in CI (needs >2 GB model
downloads). Electron-only files include preload channel tests, `main/windows/`, IPC
parse/contract tests, fuses, CSP, bundle budget, renderer readiness/diagnostics plumbing and
`native-ipc-core`. Final numbers are decided per entry by the owning spec.

### 4.2 Files owned by this spec: `tests/` (107 files, 382 cases)

Disposition and milestone per file. Partial entries name the cases in or out of v0.1 by title in
the ledger's `excludedCases`.

| TS file | Cases | Milestone | Port |
| --- | ---: | --- | --- |
| `e2e/accessibility.spec.ts` | 1 | v0.1 | AccessKit structure gate per v0.1 surface (launch, sidebar, chat, composer, approval card, Settings > Providers/Appearance); axe rules mapped to tree checks (section 2) |
| `e2e/axe-gate.test.ts` | 3 | n/a | `replaced`: self-test of the axe helper; `aiden-rune-test` has its own tests for the structural gate |
| `e2e/electron-evaluate.test.ts` | 2 | n/a | `electron-only`: Playwright Electron evaluate helper |
| `e2e/chat-follow-bottom.spec.ts` | 3 | v0.1 | all 3 |
| `e2e/chat-shell-interactions.spec.ts` | 31 | v0.1 (partial) | v0.1: shell keyboard isolation, F6 areas + chat-list arrows, composer footer one row, Command+/ key list, long prompt fold/copy, ↑ history; command palette, Inbox order, workspace reorder, bulk select, @-mentions → v0.2 |
| `e2e/cut-off-reply.spec.ts` | 2 | v0.1 | all 2 |
| `e2e/draft-agent-chats.spec.ts` | 10 | v0.1 (partial) | v0.1: abandoned drafts never persist, Back from Settings, failed first send retains draft, late receipt; workspace pickers/migration → v0.2 |
| `e2e/model-call-retry.spec.ts` | 2 | v0.1 | all 2 |
| `e2e/no-workspace-chat.spec.ts` | 4 | v0.1 (partial) | v0.1: create/reload an ordinary chat; hidden folder + one Chats group; skills and legacy install → v0.2 |
| `e2e/onboarding-lmstudio.spec.ts` | 4 | v0.1 (partial) | v0.1: canonical LM Studio provider survives relaunch, keyless profile kept, API-key setup for another provider; feature tour → v0.2 |
| `e2e/provider-failure-actions.spec.ts` | 2 | v0.1 | all 2 |
| `e2e/providers-settings.spec.ts` | 5 | v0.1 | all 5 |
| `e2e/settings-unification.spec.ts` | 16 | v0.1 (partial) | v0.1: theme tiles, chat width, text-field focus fill, pages fit narrow/wide, merged page tabs, page opens at top, settings search; Live audio, skills toggle, workspace paths, compaction budgets, cache warming, inline visuals, context usage, chat detail prefs, Bot messaging → v0.2/later |
| `e2e/app-controls.spec.ts`, `chat-fork`, `chat-top-bar` (4 cases → v0.3), `custom-model-options`, `diagnostics-production`, `environment-focus`, `follow-through-lifecycle`, `guided-setup` (7 cases → v0.4+), `interrupted-reply-resume`, `keep-going-goals` (1 case → v0.5), `linux-window-controls`, `lmstudio-chat-attachments`, `memory-list`, `provider-artwork`, `quick-view-cards`, `remote-access-lifecycle` (3 cases → v0.4), `svg-code-preview`, `terminal`, `usage-limit-wait`, `workspace-folder-missing`, `workspace-panel` (6 cases → v0.4), `worktree-folder-deleted` (22 specs; ported) | | v0.2 | `AppHarness` scenarios. Re-milestoned from the original v0.2 list: `chat-message-queue`, `transcript-image-consent`, `usage-data` → v0.1; `crash-reporting`, `inline-visuals` → v0.3; `aiden-mcp-settings`, `inbox-sidebar`, `interrupted-question-resume`, `settings-connectors`, `settings-model-picker`, `workspace-settings` → later; `agent-slider-settings` → v0.2, ported 2026-12-07 (the ledger is authoritative) |
| `e2e/chats-that-run-chats`, `subagent-background`, `subagent-helper-chat`, `subagent-pill`, `subagent-workflows` (5 specs) | | v0.3 | `AppHarness`; `peer-project-clone` and `floating-chat` → later |
| `e2e/bot-*` and `bots-*` (15), `browser*` (8), `design-*` (16), `environment-devices-*` (5), `create-images`, `studio-foundation`, `live-app-control`, `keep-going-goals-computer-use`, `assistant-scheduled-profile`, `settings-simulator-ssh-hosts`, `lmstudio-chat-attachments.live` (51 specs, 124 cases) | | later | `AppHarness`; the `.live` spec is a `manual` nextest profile |
| `generative-ui/containment.spec.ts`, `generative-ui/visual-viewer.spec.ts` | 19 | later | Chromium containment of generated UI; follows the inline-visuals decision |

v0.1 from this table: 11 files (one partial-by-design accessibility gate, 6 full, 5 partial),
about 55 of their 80 cases. Plus three **Rust-only** e2e scenarios with no Playwright twin,
because the v0.1 flow has unit/component coverage but no TS end-to-end test for them (their TS
unit twins are listed in agent.md/transcript.md):

- `e2e_tool_call_with_approval_round_trip`: fake provider issues a tool call, Ask mode shows the
  approval card (copy and buttons from `renderer/components/chat-approval-card.test.tsx`), Allow
  once runs the tool, the reply streams to completion.
- `e2e_deny_tool_call`: Deny produces the TS-equivalent denied tool result and the reply settles.
- `e2e_launch_opens_the_most_recent_chat_and_lists_saved_chats`: chats from an earlier run
  appear in the sidebar, launch replace-navigates `/` to the active workspace's most recent chat
  (TS `ChatIndex`), and an older chat opens on click (covers the storage → shell path at launch).
  `e2e_launch_without_chats_keeps_the_draft` covers a workspace with no chats.

### 4.3 Files owned by this spec: `scripts/` (79 files, 698 cases)

| TS file | Cases | Milestone | Disposition |
| --- | ---: | --- | --- |
| `check-aiden-rules.test.mjs` | 23 | v0.2 | port: `cargo xtask lint aiden-rules` (raw colour outside `aiden-theme`, literal easing outside `aiden-ui` motion, brain icon, text-input focus ring) + fixture tests |
| `update-model-capabilities.test.mjs`, `model-snapshot-core.test.mjs`, `model-catalog-check-core.test.ts` | 11 | v0.2 | port: `cargo xtask catalog` reads the same `resources/model-capabilities.json`; parse/merge cases |
| `ci-test-registry`, `run-ci-tests`, `ci-changes`, `ci-required`, `ci-related-tests`, `ci-e2e-shards`, `ci-e2e-timings`, `ci-timings`, `check-ci-policy`, `safe-test-reporter`, `e2e-shutdown-diagnostics`, `pullfrog-locked-runtime`, `git-hooks`, `eslint-config`, `docs-contract`, `cua-space-e2e` (16 files, 190 cases) | | n/a | `build-tooling`: the TS CI stays TS; extended (not ported) when section 3.8 lands |
| `worktree-file-io`, `worktree-remover`, `subagent-file-mutator`, `subagent-run-store`, `secret-service-authority`, `native-c-build-core`, `native-helpers`, `bot-inbox-writer`, `global-shortcuts-portal`, `secret-service-authority.integration` (10 files, 117 cases) | | v0.7 | 5 ported to owning crates (worktrees, subagent file mutator/run store, bot inbox writer); 5 n/a (2 `build-tooling`: native helper build scripts; 3 `replaced` with verified `coveredBy` host-side Rust tests: `global-shortcuts-portal`, `secret-service-authority{,.integration}`) — note the Rust Linux supervisors still spawn the C helpers, so v1.0 packages must ship them |
| `build-electron`, `configure-electron-fuses`, `sign-macos`, `verify-macos-package`, `verify-linux-package`, `run-macos-distribution`, `prepare-macos-dev-runtime`, `prepare-macos-package-output`, `hide-dmg-support-files`, `patch-electron-builder-keychain`, `check-macos-release`, `prepare-ci-release`, `publish-github-release`, `prepare-linux-update-feed`, `linux-payload-inventory`, `linux-managed-payload`, `install`, `main-runtime-dependencies`, `check-renderer-bundle-budget`, `renderer-csp`, `check-release-consumers`, `analytics-build-config` (22 files, 174 cases) | | n/a | `electron-only` / `build-tooling` / `out-of-scope` as per file: Electron packaging/signing/release; v1.0 Rust packaging writes its own equivalents (bundle layout, codesign/notarize, Linux packages, analytics key only in distribution builds) |
| `linux-electron-role-probe/*`, `linux-protected-ipc-probe/*`, `linux-selinux-boundary-probe/*`, `linux-computer-use-host-preflight`, `computer-use-packaged-acceptance`, `bot-computers-packaged-acceptance-core`, `vendor-cua-driver`, `vendor-lume`, `subagent-packaged-soak`, `subagent-run-store-packaged-acceptance`, `subagent-inference-worker-smoke` (14 files, 113 cases) | | n/a | packaged/Electron probe acceptance; `vendor-cua-driver` ported 1/17 cases (checked-in provenance pin agreement in `aiden-computer-use`, 16 npm-script cases n/a `build-tooling`); others `electron-only` / `build-tooling` / `replaced` per file |
| `check-ios-app-store-metadata`, `check-ios-shipping-target`, `check-ios-testflight-policy`, `ios-asc-monitor`, `ios-live-activity-process-proof`, `apple-developer-tools`, `patch-pi-oauth-branding` (7 files, 41 cases) | | n/a | `out-of-scope`: iOS/Apple release policy and the TS Pi OAuth patch |
| `gemini-live-electron-spike-core`, `gemini-live-google-acceptance`, `aiden-remote-lan-transport-spike`, `vendor-generative-ui-libs`, `stt-smoke`, `diagnostic-policy` (6 files, 29 cases) | | n/a | `vendor-generative-ui-libs` ported v0.3; the electron/LAN spikes `electron-only`; `stt-smoke` `build-tooling` n/a with a compiled opt-in manual test in `aiden-voice-native` not run in CI (needs >2 GB downloads); `diagnostic-policy` `build-tooling` n/a referencing existing desktop/analytics tests |

Totals (final, 2026-12-19): 79 files — 14 `ported`, 65 `not-applicable` (36 `build-tooling`, 16
`electron-only`, 8 `out-of-scope`, 5 `replaced` with verified `coveredBy`). The earlier projection
of 46 `replaced` was superseded: signed Rust packaging is v1.0, so packaging/probe scripts use
`electron-only`/`build-tooling`/`out-of-scope` instead of a `replaced` link without a Rust test.

### 4.4 Rust-only tests this spec adds (no TS twin)

| Rust test | Purpose | Milestone |
| --- | --- | --- |
| `rust/xtask/tests/parity.rs` | checker rules, tokenizer edge cases, JUnit cross-check | v0.1 |
| `aiden-testkit/tests/*.rs` | `FakeClock`, `TempRoot` isolation, loopback-only agent refuses external hosts, `git::Repo` isolation | v0.1 |
| `aiden-rune-test/tests/*.rs` | query semantics (0/1/many matches), `press` chord parsing per platform, comparator (identical, shifted, ΔE threshold, SSIM threshold, masks) | v0.1 |
| `aiden-fake-provider/tests/*.rs` | each scenario API against a raw HTTP client: SSE framing, 429 headers, cut-off parts, hold/release | v0.1 |
| `aiden-e2e/tests/smoke.rs` | launch → relaunch keeps data; no window created; no file outside root | v0.1 |

---

## 5. v0.1 cut

The infrastructure the v0.1 app needs before any area can claim parity, plus the e2e proof of
the v0.1 flow (launch → sidebar of existing chats → open chat → send prompt to a real provider →
streamed reply with tool calls and approvals → settings basics).

**Deliverables**

1. `rust/rust-toolchain.toml`, `rust/clippy.toml` (3.2), `rust/.config/nextest.toml` (3.7).
2. `aiden-testkit`: `TempRoot`, `FakeClock`, `IdSource` seeding, `Recorder`, `net::{FakeHttp,
   loopback_agent}`, `git::Repo`, `repo_file`, `platform::require`, JSON compare helpers.
3. `aiden-rune-test`: `Harness`, `Node`, queries, input, `tree()`, `snap()`, `golden::{assert_tree,
   assert_rects, assert_pixels}` with the section 2 comparator and thresholds.
4. `aiden-fake-provider`: LM Studio/OpenAI-compatible mock with the v0.1 scenario APIs
   (streamed reply, tool scenario, rate limit, fail, cut off, hold/release).
5. `aiden-e2e`: `AppHarness` with launch/relaunch and the fixtures.ts helpers listed in 3.3.2.
6. `aiden-xtask`: `parity {seed, sync, check, check --milestone, verify, report}`, `arch-check`.
7. `rust/parity/tests.json` seeded for all 2,025 files and `tests.schema.json`;
   every v0.1 entry from the area specs present with `milestone: "v0.1"`.
8. Ported e2e: the 11 `tests/e2e` files of section 4.2 (v0.1 cases) and the 3 Rust-only scenarios.
9. Headless binary smoke (`--snap`) script under `rust/apps/aiden-desktop/scripts/`.
10. Local command that reproduces CI exactly: `cargo xtask ci` = fmt check + clippy + arch-check +
    parity check + nextest `ci` profile + parity verify (+ `golden` profile on macOS).

**Exit criterion for v0.1 (with the other areas)**: `cargo xtask parity check --milestone v0.1`
passes, `parity verify` passes against a full `ci` run on macOS and Linux, the accessibility gate
passes on every v0.1 surface, and pixel goldens pass on macOS for every v0.1 story listed in
design.md, settings.md, shell.md and transcript.md.

**Later milestones (explicit)**

- v0.2 (met 2026-12-06): e2e specs in the v0.2 row of 4.2 (22 specs); `check-aiden-rules` and catalog tooling
  ports; `parity check --strict` on PRs (unregistered TS files fail); CI wiring of 3.8 if not
  already approved; Linux rect goldens against Linux Chromium references.
- v0.3: subagent e2e (5 specs), `crash-reporting`, `inline-visuals`; Rust server run against iOS/Android contract tests in CI.
- later: bots, design mode, browser, devices, Computer Use, Live, Studio, images e2e (51 specs);
  generative-UI containment; packaged/release tests for the Rust app (replacing the 46
  `scripts/` entries marked `replaced`); perf budgets as `manual` profile;
  live LM Studio acceptance.

---

## 6. Risks and open questions

### Risks

- **R1 Rune revision mismatch.** The workspace pins Rune `15041b21d7f9728c9c9284be4871d6c0924f11b9`
  (opencode-rune `Cargo.toml`, `Cargo.lock`), but the only local checkout is `0d2cad2`
  (2026-11-25) and the pinned commit is not in `~/.cargo/git/db`. Every Rune API cited here
  (`Runtime::new`, `frame`, `elements`, `accessibility_json`, `presented`, `presented_focus_key`,
  input API, `Gpu::test_headless`, `Offscreen`, `render_runtime_to_offscreen`) was read at
  `0d2cad2`. Re-verify after the first `cargo fetch` of the pinned rev; `aiden-rune-test` is the
  single place that absorbs API drift.
- **R2 Case counting is lexical.** Titles are scanned, not evaluated. Loops that call `test()`
  (6 template titles today) and future variable titles need `excludedCases` or a literal Rust
  title. The checker fails loudly on `<dynamic>` titles rather than guessing.
- **R3 Font-dependent goldens.** React references on macOS use the system UI font; Rune must
  register a metric-identical face or the ±1 px text tolerance fails. Linux CI has no SF fonts,
  so text rects and pixels are macOS-only in v0.1, and macOS runner capacity (about 20 jobs/hour)
  limits how often they run on PRs.
- **R4 GPU in CI.** Pixel goldens need a wgpu adapter. macOS runners have Metal; Ubuntu runners
  may not (lavapipe would need to be installed and pinned). `RUNE_ALLOW_NO_GPU=1` keeps Linux
  green by skipping, and `parity verify` must treat a GPU skip as "not run" only for the
  `golden` profile, never for tree/rect tests.
- **R5 ARIA without a Rune equivalent.** `aria-current`, `aria-selected`, `role="status"`
  live text and `data-*` hooks used by 76 `renderToStaticMarkup` tests have no direct `El`
  builder in `rune/src/el/a11y.rs`. Ports must assert the same user-visible fact another way
  (AccessKit `selected` via role semantics, Rune keys, view state). If a UX-relevant state cannot
  be expressed in AccessKit, that is an accessibility regression to raise upstream, not a test to
  drop.
- **R6 TS keeps moving.** Main lands many PRs a day. Without `parity check` in TS CI, ported
  tests go stale silently. `portedAgainst.sha256` plus `--strict` catches it, but someone has to
  run `parity sync`; the `rust-parity` job (3.8) is the real fix.
- **R7 Compile time.** About 1,850 ported modules plus Rune (a large git dependency with patched
  winit/wgpu-hal/naga/parley/accesskit) make cold CI builds long; one test binary per crate,
  `opt-level = 1` for deps (opencode-rune `[profile.dev.package."*"]`) and target caching are
  required from day one.
- **R8 In-process e2e vs real binary.** `AppHarness` hosts the app on a bare `Runtime`, so window
  chrome, native menus, global shortcuts and multi-window behaviour are not exercised; the
  `--snap` smoke covers launch only. Shell-level e2e that depend on native windows
  (`linux-window-controls.spec.ts`, traffic-light layout) need Rune's headless multi-window
  `--script` runs (`rune/src/tooling/headless_run.rs`) and are scheduled for v0.2.
- **R9 pi-dependent tests.** 180 TS files import `@earendil-works/pi-ai` types or fakes; their
  Rust ports wait for `aiden-agent-*`/`aiden-pi-ai` and their fixtures come from the pinned JS
  (agent.md, providers.md). The worktree's installed pi version can differ from the manifest pin
  (agent.md risk 5): fixture generation must run after `npm ci`.
- **R10 Edition-2024 env rule.** Porting the 25 env-mutating TS tests forces production code to
  take config explicitly. That is the right design, but it can ripple into area crates that
  planned to read env vars directly.

### Open questions

- **Q1** Should a new TS test file without a ledger entry fail TS PRs (via `rust-parity`), or only
  warn until the port reaches v1.0? Failing keeps the ledger exact but makes every TS author touch
  `rust/parity/tests.json`.
- **Q2** Section 3.8 needs edits to `.github/workflows/ci.yml`, `scripts/ci-*.mjs`,
  `eslint.config`, `docs/ci.md`. Approve them as part of v0.1, or keep the Rust port off CI (and
  run `cargo xtask ci` locally) until v0.1 lands?
- **Q3** Reference shots: capture the React references at a frozen TS tag per milestone, or
  re-capture on every TS UI change (keeps parity live, costs churn)? Shared with design.md Q5 and
  settings.md Q5.
- **Q4** Is installing lavapipe on Ubuntu runners acceptable so pixel goldens also run on Linux,
  or are pixel goldens macOS-only for good?
- **Q5** Should ported tests keep the TS case title as the Rust function name (slug) as specified,
  or shorter idiomatic names with the title only in `/// ts:`? The checker only needs the comment.
- **Q6** `cargo-nextest` becomes a required tool for contributors (`cargo install --locked
  cargo-nextest`). Acceptable, or should `cargo test` remain the documented default with nextest
  only in CI?
