# Phase 2: close the v0.1 gate — work packages

Written 2026-12-05 by the phase-2 planner agent. Wave 1 builders started and were stopped mid-work; their partial edits are in the WIP commit. Re-check each package against the code before resuming.

Phase-2 plan to close the v0.1 gate: 189 errors (29 pending files, 36 partial, 124 cases excluded to v0.1 itself), plus feature work B, UX evidence C, the ci gate D and Linux E. It has two waves. Wave 1 has 9 packages: shared infrastructure, React references, the library and UI-crate cores, and the desktop restructure with shell wiring. Wave 2 has 7 packages: desktop integration split by module, the server, two golden-parity packages, and docs plus Linux.

COMMON PROTOCOL (every package's instructions repeat it):
- Toolchain and builds:
  - Run `export PATH=$HOME/.cargo/bin:$PATH`, run cargo from rust/, and always pass --locked.
  - Use only rust/target (or rust/target/headless for crates with no Rune dependency).
  - Run `df -h /` before big builds and stop if it shows under 20 GB free.
  - Never open a window on the host display.
  - Never edit main/, renderer/, packages/ or tests/.
  - Do not commit, push or open PRs.
- Status file: append start, claim and finish lines to /private/tmp/claude-501/s/473397699570/scratchpad/agent-status.md.
- Ledger edits: every ledger edit goes through `python3 /private/tmp/claude-501/s/473397699570/scratchpad/ledger_edit.py show|set|add-excluded|drop-excluded <ts> ...`.
  - I wrote and tested this script. It takes a global flock and keeps the shard format (json indent=2, ensure_ascii=False, trailing newline). All 36 shards round-trip byte-identically.
  - It lets several packages own different rows of one shard (agent, desktop, providers, transcript-core, shell-core) without clobbering each other.
  - A package edits only its own gateEntries rows.
- Ports are 1:1: a `//! port-of:` header on each module and `/// ts: <exact title>` on each test, with the same cases and assertions, never weakened.
- Exclusion rule: a case may stay excluded only if one of these holds; anything else in a package's rows is v0.1 work to build and port.
  - Its feature is in plan 8.2.
  - Its feature is in a later section-10 milestone.
  - Its feature's own TS test file has a later ledger milestone. For example, chat-find-bar.test.tsx is `later`, so Find-in-chat cases are excluded as `later`.
- `ported` means:
  - every v0.1 case is ported, and
  - the real app reaches the code path, or, for a pure core whose only Electron consumer is an 8.2 or later feature, the reason names that consumer. The final report must list every such row for review.
- Host traits: new methods get default implementations that keep today's behaviour, and the package records them in the status file for the wave-2 owner.
- Paths outside ownedPaths are read-only:
  - to change one, append a request to the status file;
  - or, when no package owns the path this wave, claim it and make only additive changes;
  - library public APIs stay additive within a wave, so every other package keeps compiling.
- Root Cargo.toml and Cargo.lock change only after a claim in the status file; prefer existing workspace deps.
- Disjointness exceptions:
  - In wave 2, apps/aiden-desktop/tests/e2e/main.rs is shared append-only: each desktop package adds only its own `mod` lines.
  - The aiden-desktop Cargo.toml is owned by w2-desktop-shell-e2e; the other packages request dependency changes from it.

DESIGN DECISIONS AND KNOWN AMBIGUITIES:
1. Runtime and compaction are one package (w1-agent-runtime): aiden-compaction depends on aiden-agent-runtime, the runtime's tests dev-depend on compaction, and the excluded harness cases mix both.
2. Wave-1 w1-desktop-shell first restructures apps/aiden-desktop into per-concern modules with sub-states (turns/, providers/, hosts/*). Wave-2 desktop packages then own disjoint files. Its exact layout is fixed in its instructions.
3. Plan 9.3 makes the final `cargo xtask ci` on macOS and Linux an orchestrator gate. w1-gate-infra makes the container work and does a first full Linux run. w2-docs-linux reruns it as packages land; the orchestrator runs the last gate after wave 2.
4. Desktop full-window pixel scenes (owned by w2-goldens-shell) also contain composer and transcript regions fixed by w2-goldens-chat in the same wave. This is the one acknowledged same-wave coupling; the final scene pixel pass is part of the orchestrator's post-wave gate.
5. Plan contradictions the builders must resolve the stated way:
   - Chat delete: 8.1(2) wires the delete dialog and chat.delete, and pi-runtime-effect-store has deletion cases excluded to v0.1. Section 10 lists chat delete as v0.2. 8.1 wins, so delete ships in v0.1.
   - D27: the manual models.dev refresh ships in v0.1 even though models-dev-cache-core.test.ts is `later`. w1-providers-core ports those rows early.
   - 8.1(5) "General" page: Electron has none, so there is nothing to build.
   - Agent Slider: 8.1(1) lists the agentSlider dispatch, but the README calls the slider not v0.1. w1-composer-ui verifies against 8.1 and records its decision in the status file.
6. Docker and OrbStack are available. The rust:1.99.1 image is already local and 82 GB of disk is free.
   - The Linux target lives in the named docker volume aiden-rust-linux-target, mounted over /src/rust/target, never in a new rust/target/linux folder.
   - Playwright Chromium is installed (chromium-1234). The tool never downloads it.
   - If the node_modules preflight fails, the builder reports to the orchestrator instead of running npm ci.

## Wave 1

### w1-gate-infra: xtask ci gate failure, 2x golden harness API, Linux container

**Owned paths:** `rust/xtask/**`, `rust/crates/aiden-rune-test/**`, `rust/tools/linux/** (new)`, `rust/README.md`, `docs/plans/rust-rune-port-plan.md (only sections 5.4-5.7, 7.3, 9.0(5) and the Status bullets about ci, golden scale and Linux)`

**Gate entries:** D: `cargo xtask ci` exits non-zero while `cargo xtask parity check --milestone v0.1` reports errors; E: Linux container builds (libxkbcommon etc. present) and runs the test suites and `parity verify`; C (infra): contract-scale golden helpers in aiden-rune-test used by wave-2 golden packages

**Instructions:** PROTOCOL: see summary (PATH, --locked, default target dir only, df check, no windows, no TS edits, no commits, status-file lines, ledger only via scratchpad/ledger_edit.py, additive APIs).

READ FIRST: rust/xtask/src/main.rs (fn ci at ~line 233 prints the v0.1 gate but returns Ok), rust/xtask/src/parity.rs (CheckOptions, check, Severity), rust/xtask/tests/ (fixture-tree tests, rust/xtask/tests/fixtures, common/), rust/crates/aiden-rune-test/src/{harness.rs (RENDER_SCALE=2.0, mount, mount_scaled, snap), golden/mod.rs (assert_tree, assert_rects, assert_pixels, rect_mask, reference_dir), golden/pixels.rs, golden/aria_map.rs}, rust/parity/reference/RENDER_CONTRACT.json, rust/tools/reference-shots/stories/shell-view/*.golden.json (manifest format: story, rune{story,test}, sizes, case{selector|title}, rects{key:{selector, rune}}), plan sections 5.3-5.7 and 7.3, rust/README.md (Linux section uses CARGO_TARGET_DIR=target/linux, which the disk rule now forbids). Rune headless APIs: ~/.cargo/git/checkouts/rune-c9b805e9ed8a3730/15041b2/crates/rune/src/tooling/ (headless_run.rs, Offscreen, Env).

D. CI GATE: Move the gate into a library function (e.g. `aiden_xtask::parity::milestone_gate(&Context, "v0.1") -> Result<(), Vec<Problem>>`) and call it as the LAST step of `ci`, after fmt, clippy, arch-check, parity check, the ci and e2e test profiles, verify and (on macOS) golden. When it reports errors, print the count and the first 50 lines, then return Err(1) so the process exits non-zero. Add no bypass flag. Add xtask tests on fixture trees: one where a v0.1 entry is `pending`, or a case is excluded to `v0.1` itself, makes the gate fail; one where every entry is ported passes. Update plan 7.3 ("prints ... without failing" -> fails) and the README build table.

C. GOLDEN HARNESS (additive only; do not change the existing signatures that aiden-shell, aiden-ui, aiden-sink, features/* and aiden-desktop tests call):
- `RenderContract` loader for rust/parity/reference/RENDER_CONTRACT.json. Assert deviceScaleFactor == RENDER_SCALE.
- `Harness::mount_golden(state, view, viewport, scheme)`: renders at the contract scale, with the contract's opaque base colour (#f6f7f9 light, #181b21 dark) as the offscreen clear colour. Find the real Rune clear-colour/Env API in the Rune checkout; never guess. If Rune has no clear-colour hook, put a full-size base fill under the view root and document it.
- `golden::variant_name(dark, font=14, size: Option<(w,h)>)` -> "aiden-light-14" or "aiden-dark-14-1280x800", the names w1-reference-shots writes.
- `golden::StoryManifest` parser for rust/tools/reference-shots/stories/<shard>/<story>.golden.json: rects key -> {selector, rune key, optional text:true}, sizes, optional masks.
- `golden::story_fixture(shard, story) -> serde_json::Value`, reading rust/parity/fixtures/<shard>/stories/<story>.json.
- `golden::assert_story(h, shard, story, variant, rune_tree_fallback)`:
  - tree: compare against tree.json, else rune-tree.json;
  - rects: map manifest keys to Harness rects by Rune key, with the text flag;
  - pixels: mask text rects, manifest masks and squircle corners;
  - tolerances: plan 5.6 (rects 0.5 px, text width 1 px, deltaE2000 <= 2 outside text, SSIM >= 0.985);
  - on macOS, a manifest story without reference.png FAILS (no silent skip); off macOS, pixel and rect checks print one skip line.
Unit-test the pure parts: contract parse, manifest parse, variant names, masks.

E. LINUX CONTAINER:
- rust/tools/linux/Dockerfile FROM rust:1.99.1 (already in the local image store). apt-get the system libraries the workspace build scripts need: at least libxkbcommon-dev, libxkbcommon-x11-dev, libwayland-dev, libdbus-1-dev, pkg-config, libfontconfig1-dev, libfreetype-dev, libx11-xcb-dev, libxcursor-dev, libxi-dev, libxrandr-dev, libvulkan-dev, mesa-vulkan-drivers, clang. Iterate on real build-script errors.
- rust/tools/linux/run.sh [cmd...]:
  - builds the image as aiden-rust-linux:1.99.1;
  - runs `docker run --rm -v <repo>:/src -v aiden-rust-linux-target:/src/rust/target -v aiden-rust-linux-cargo:/usr/local/cargo/registry -w /src/rust -e RUNE_ALLOW_NO_GPU=1 aiden-rust-linux:1.99.1 <cmd>`; the default cmd is `cargo xtask ci`;
  - the named volume masks the host target, so Linux and macOS artifacts never mix and no folder is created under rust/;
  - before building it checks `df -h /` and refuses under 50 GB free (it prints the headless-only command instead).
- Run it over the current tree: first `cargo xtask test --profile ci -p aiden-json` to prove libxkbcommon is found, then `cargo xtask test --profile ci`, `--profile e2e` and `cargo xtask parity verify` over both JUnit files.
- Record per-crate Linux failures in the status file, naming the wave-1 owner of each crate. Fix only container and infra issues yourself.
- Replace the README Linux recipe with run.sh. Report `docker system df -v` volume sizes in your final message.

VERIFY: `cargo xtask test --profile ci -p aiden-xtask -p aiden-rune-test`; `cargo clippy -p aiden-xtask -p aiden-rune-test --all-targets --locked -- -D warnings`; `cargo fmt -p aiden-xtask -p aiden-rune-test --check`; `cargo check --workspace --all-targets --locked`; `cargo xtask arch-check`; `cargo xtask ci; echo $?` must print a non-zero code because the gate is still unmet.

**Acceptance:**
- `cargo xtask ci` exits non-zero on the current tree with a gate-error summary; xtask fixture-tree tests prove gate pass and fail
- aiden-rune-test exposes mount_golden, RenderContract, variant_name, StoryManifest, story_fixture and assert_story, all unit-tested; existing callers compile unchanged
- `cargo xtask test --profile ci -p aiden-xtask -p aiden-rune-test` passes; clippy and fmt clean for the owned crates; `cargo check --workspace --all-targets --locked` and `cargo xtask arch-check` pass
- rust/tools/linux/run.sh builds the image and runs the ci and e2e profiles plus parity verify in the container with the named target volume; results and failures are recorded per crate in the status file
- README Linux section and plan 7.3 updated; no new target folder under rust/

### w1-reference-shots: React reference host with root providers, and headless captures of every v0.1 surface (light and dark)

**Owned paths:** `rust/tools/reference-shots/** (lib/, run.mjs, vite.config.mjs, story-host, stories/{shell-view,transcript-view,composer-view,settings,models-ui,desktop}/**; stories/design and the component-sink path stay as they are)`, `rust/parity/reference/{shell-view,transcript-view,composer-view,settings,models-ui,desktop}/**: only the files reference.png, rects.json, tree.json and new variant directories (never rune-tree.json, never desktop/a11y/*.json)`, `rust/parity/fixtures/{shell-view,transcript-view,composer-view,settings,models-ui,desktop}/stories/**`

**Gate entries:** C: React reference.png, rects.json and tree.json for every v0.1 story in shell-view, transcript-view, composer-view, settings (incl. onboarding), models-ui and the 7 desktop scenes plus the accessibility-gate states, light and dark (plan 5.3, 8.1(8), 8.3 last bullet)

**Instructions:** PROTOCOL: see summary. This package writes JS/JSX and JSON only, and may import from renderer/ read-only. Run node from the repository root. Playwright Chromium is already installed (~/Library/Caches/ms-playwright/chromium-1234); never download a browser. Run `node rust/tools/reference-shots/../ts-fixtures/lib/preflight.mjs` (rust/tools/ts-fixtures/lib/preflight.mjs). If it fails because node_modules is stale, STOP, write it to the status file and report; do not run npm ci yourself. Only headless Chromium, no windows, and all requests must stay on 127.0.0.1 (run.mjs already aborts others; keep that).

PROBLEM TODAY: run.mjs captures only the design shard's component-sink.html. lib/story-host.tsx mounts per-package stories with just QueryClient and a memory router, so container components (ChatSidebar, chat top bar, composer, Settings pages, onboarding, providers) throw for missing root providers such as WorkspaceProvider and render error pages. Every non-design reference directory holds only the Rust-blessed rune-tree.json.

1. FIX THE HOST. Reproduce the app's provider tree:
   - renderer/main/app.tsx (around lines 100-120: QueryClientProvider, AppCapabilitiesProvider, TooltipProvider, ...);
   - the route-level stack in renderer/main/chat-transition.test.tsx lines 95-125 (WorkspaceProvider > WorkspaceTerminalProvider > EnvironmentPanelProvider > RoutedBotPanelProvider > CommandSystemProvider, inside TooltipProvider and QueryClientProvider);
   - plus the TanStack memory router at the story path.
   Extend lib/api-stub.mjs so window.aidenAPI answers every ipc channel these providers and components invoke at mount from the story fixture (rust/parity/fixtures/<shard>/stories/<story>.json; reuse existing fixtures, add keys as needed) and emits onNotification and nativeTheme. An unhandled channel must be logged and fail the capture, never resolve undefined silently. Each story must render with no error boundary: assert no element with the app's error view or role=alert unless the story is an error state, and assert the story root has non-zero size.

2. EXTEND run.mjs. For --shard other than design, serve the story host page (e.g. story-host.html?shard=&story=&path=) per manifest:
   - viewport per manifest `sizes` (default contract viewport);
   - variants aiden-light-14 and aiden-dark-14, with directory names from the variant naming (`aiden-light-14` or `aiden-light-14-1280x800` when the story has sizes), matching aiden-rune-test's variant_name from w1-gate-infra: `aiden-<light|dark>-14[-<W>x<H>]`;
   - the same appearance seeding, base colour, reduced motion, assertMounted, fonts.ready and element screenshot of `[data-reference-story]` or the manifest selector;
   - rects.json from manifest selectors and tree.json via lib/ax-tree.mjs.
   Keep design behaviour byte-identical (do not recapture design).

3. STORIES AND MANIFESTS for every v0.1 surface and state. Start from the Rust story inventory (the directories that already hold rune-tree.json):
   - shell-view: shell-add-workspace-menu, shell-collapsed, shell-compact-sheet, shell-delete-dialog, shell-empty, shell-recent, shell-rename-dialog, shell-row-states, shell-workspaces, topbar-detached, topbar-normal, topbar-not-repo (jsx and golden.json exist; make them render);
   - transcript-view: code-blocks, empty-chat, image, long-chat, long-markdown, provider-failure, reasoning-collapsed, reasoning-expanded, streaming-mid-reveal, tool-activity (jsx exist, manifests missing);
   - composer-view: approval-card-answered, approval-card-command, approval-card-diff, composer-approval-slot, composer-busy, composer-empty, composer-picker-open, composer-question, composer-queued, composer-slash-palette, composer-spending-notice, composer-with-attachments, composer-with-draft (nothing exists yet);
   - settings: about, appearance, appearance-page, approvals, approvals-what-changed, onboarding-checking, onboarding-profile, onboarding-provider, onboarding-provider-connected, onboarding-tour, search-no-match, shortcuts;
   - models-ui: composer-list, composer-slider, composer-trigger, picker-search, providers-advanced, providers-builtin-dialog, providers-chooser, providers-connections, providers-editor, providers-empty, providers-key-dialog, providers-local-dialog, providers-remove-dialog, thinking-collapsed, thinking-expanded;
   - desktop full-window 1280x800: first-launch, chat-history, streaming, approval-pending, workspace-picker, settings-appearance, onboarding. Mount the real app root and router (renderer/main/app.tsx, renderer/main/router.tsx) at the scene route, with fixture data mirroring rust/apps/aiden-desktop/src/scenes.rs and the aiden-e2e seeded profile: one fixture JSON per scene under rust/parity/fixtures/desktop/stories/;
   - accessibility-gate states for tests/e2e/accessibility.spec.ts: a11y-chat-window, a11y-settings-providers, a11y-settings-appearance, a11y-delete-dialog (tree.json is the deliverable; png too).
   Also add stories for these v0.1 states if the inventory lacks them:
   - composer busy menu (Steer/Queue) and the queued-messages editor;
   - footer workspace-approvals chip and its open menu;
   - transcript live tool steps;
   - transcript image consent;
   - Providers key dialog (filled) and Advanced with Update model catalogs;
   - Settings search result.
   Hidden v0.1 features (plan 8.2) get no story. Every story's golden.json names the rects the Rust side will compare (rune keys: read the matching Rust golden test and the Rune keys in the crate) and carries a top comment saying which Rust test consumes it. Write rust/tools/reference-shots/stories/inventory.json mapping surface -> stories -> variants, so the wave-2 golden packages know the coverage.

4. FIXTURES are the single data source for both sides. Existing fixture files (models-ui, settings and shell-view stories) are read by Rust golden tests in other packages: extend them, and change existing values only when needed to make the React story render, recording each change in the status file.

5. CAPTURE: run `node rust/tools/reference-shots/run.mjs --shard <s>` for the six shards. Commit nothing; leave the files in the tree. Spot-check a few PNGs by reading them (Read tool) for error pages and blank renders.

VERIFY: every run exits 0; every manifest story has reference.png, rects.json and tree.json under each variant; zero unhandled aidenAPI channels; zero blocked off-origin requests (log them); `git status rust/parity/reference/design` shows no changes.

**Acceptance:**
- story-host mounts every story inside the app's root and route provider tree; no story renders an error page or a zero-size root
- run.mjs captures non-design shards with sizes and light/dark variants named aiden-<scheme>-14[-WxH]; design output unchanged
- reference.png, rects.json and tree.json exist for every inventory story (shell-view, transcript-view, composer-view, settings incl. onboarding, models-ui, 7 desktop scenes, 4 a11y states), light and dark
- every story has a golden.json manifest naming React selectors and Rune keys, plus a fixture under rust/parity/fixtures/<shard>/stories/; stories/inventory.json lists coverage
- no network outside 127.0.0.1; no browser download; unhandled IPC channels fail the run

### w1-agent-runtime: Managed runtime, effect store, session port and compaction: all cases excluded to v0.1

**Owned paths:** `rust/crates/aiden-agent-runtime/**`, `rust/crates/aiden-compaction/**`, `rust/crates/aiden-agent-core/**`, `rust/crates/aiden-agent-testkit/**`, `rust/crates/aiden-generation-core/**`, `rust/tools/ts-fixtures/agent/runtime-*.mjs (new)`, `rust/parity/fixtures/agent/runtime/** (new)`, `rust/parity/fixtures/generation-core/**`

**Gate entries:** main/services/pi-agent-runtime-harness.test.ts (51 cases excluded to v0.1 + status partial); main/services/pi-runtime-effect-store.test.ts (16 cases excluded to v0.1 + status partial); main/services/pi-session-port.test.ts (status partial; 2 v0.2 exclusions may stay); main/services/pi-compaction-core.test.ts (44 cases excluded to v0.1 + status partial)

**Instructions:** PROTOCOL: see summary. Ledger rows live in the shared `agent` shard: use only scratchpad/ledger_edit.py, only for these 4 rows.

READ:
- the TS tests and sources: main/services/pi-agent-runtime-harness.test.ts (4793 lines) and pi-agent-runtime-harness*.ts, pi-runtime-effect-store.test.ts and pi-runtime-effect-store*.ts, pi-session-port.test.ts and pi-session-port.ts, pi-compaction-core.test.ts (3433 lines) and pi-compaction-core.ts, renderer/shared/compaction.ts;
- the specs docs/plans/rust-rune-port/agent.md and docs/plans/rust-rune-port-plan.md D11 (no Pi journals: run recovery and compaction summaries persist in a Rust-owned `<userData>/rust-runs/` folder; aiden-profile's WriteAllowlist already classifies rust-runs/);
- the existing ports: rust/crates/aiden-agent-runtime/tests/parity/{pi_agent_runtime_harness.rs, pi_runtime_effect_store.rs, pi_session_port.rs} and rust/crates/aiden-compaction/tests/parity/pi_compaction_core.rs;
- the row's excludedCases (`python3 .../ledger_edit.py show <ts>`): port every case whose milestone is v0.1 and then drop its exclusion.

WORK:
- Harness: effect-store wiring (managed effects record prepare/dispatch/terminal evidence outside the journal; fail before dispatch when preparation cannot become durable; stop continuation when terminal evidence cannot persist; provider tool-call ids repeat across turns); tool plans committed before effects; queue durability (queued input durable, managed steering accepted only while active, admitted steering appears once and journals its committed id, Stop before Pi reads/emits steering, queueAdmissionBlocked, agent-end rejection after final drain, replay after terminal provider error, owed follow-ups reported); emergency projection and checkpoint (engine x cap x write-fails matrix); between-tool pressure including queued steering; preflight without valid usage compacts semantically before provider I/O; cancellation semantics (Stop vs quit: cancelled vs interrupted; no wait on stalled projections or forced compaction); host-failure taxonomy (critical lifecycle failures, startup infrastructure failures out of the journal, policy taxonomy for provider-hook faults, diagnostics classified before redaction); prompt order (volatile memory after cache-stable prompt and skill contributions); and "Aiden's requests to OpenRouter carry no pi attribution headers". If that header logic lives in aiden-pi-ai (owned by w1-providers-core), request the change in the status file and port the case once it lands; if it does not land in time, leave it excluded with reason 'awaiting aiden-pi-ai header change' and list it in your final report.
- Effect store (rust-runs/): restart recovery with one durable no-repeat boundary; concurrent startup callers share recovery; failed startup stays closed and can retry; quarantine of corrupt or unsupported stores without overwriting bytes; strict schema parsers; byte-pressure pruning that never evicts unknown effects; chat deletion that rejects live work and deletes terminal and unknown records (the API wave-2 desktop delete calls); orphan reconciliation that keeps visible chats.
- Compaction: the memory-fact exclusion from the summarizer; summary instructions reaching the summary request (failing sources never fail compaction); split-turn summaries with separate request identities; upstream checkpoint semantics (ordinary, empty, length-stopped, split); overflow retry once per streak; model ownership (stale or foreign usage ignored, model switch to a smaller window compacts before I/O); pre-prompt pressure rules; cancellation and rollback (restore exact prior leaf, rollback failure stays a closed session failure); transient retry and backoff cancellation; usage-limit reset handling; 'renderer compaction defaults match the pi runtime defaults' against renderer/shared/compaction.ts values; and corrupt indexed headers deleted with private chat data (in rust-runs/ terms, per D11).
- For byte-exact payloads, generate fixtures with node --import tsx scripts rust/tools/ts-fixtures/agent/runtime-*.mjs (read-only over main/ and renderer/) into rust/parity/fixtures/agent/runtime/.
- Expose additive APIs the wave-2 desktop and server need, documented in the crate README or lib docs and the status file: an effect-store handle opened at `<userData>/rust-runs/`, compaction triggers (automatic and preflight) with events the UI can show, steering receipts, and chat-deletion reconciliation.
- Keep source compatibility with aiden-chat-orchestration, aiden-desktop and aiden-remote-server, which compile against today's APIs.
- Flip the 4 rows to `ported` only when every v0.1 case passes. Exclusions that stay must name a later milestone (extensions, VCC, on-demand tools, codemode, durable Pi journals D11) with a reason.

VERIFY: `cargo xtask test --profile ci -p aiden-agent-runtime -p aiden-compaction -p aiden-agent-core -p aiden-agent-testkit -p aiden-generation-core` (headless crates: CARGO_TARGET_DIR=target/headless is allowed); clippy -D warnings and fmt for these crates; `cargo check --workspace --all-targets --locked`; `cargo xtask arch-check`; `cargo xtask parity check --milestone v0.1 2>&1 | grep -E 'pi-agent-runtime-harness|pi-runtime-effect-store|pi-session-port|pi-compaction-core'` prints nothing; `cargo xtask parity verify --junit target/nextest/ci/junit.xml` (or the headless junit path) passes for these titles.

**Acceptance:**
- all 111 cases excluded to v0.1 in the harness, effect-store and compaction rows are ported 1:1 with /// ts: markers and pass
- pi-agent-runtime-harness, pi-runtime-effect-store, pi-session-port and pi-compaction-core rows are `ported`; remaining exclusions carry later milestones and reasons
- effect store persists under rust-runs/ (D11) and exposes chat-deletion and restart-recovery APIs; compaction and steering APIs are documented for wave 2
- workspace still compiles (`cargo check --workspace --all-targets --locked`); clippy, fmt and arch-check clean; parity check reports no error for these rows

### w1-chat-orchestration: Chat orchestration pending files: admission, owed turns, prompt assembly, generation context, memory store

**Owned paths:** `rust/crates/aiden-chat-orchestration/**`, `rust/crates/aiden-memory/**`, `rust/tools/ts-fixtures/agent/orchestration-*.mjs (new)`, `rust/parity/fixtures/agent/orchestration/** (new)`

**Gate entries:** main/handlers/chat.parse.test.ts; main/services/chat-generation-owner.test.ts; main/services/chat-generation-start.test.ts; main/services/chat-owed-turns.test.ts; main/services/chat-prompt-assembly.test.ts; main/services/chat-prompt-sections.test.ts; main/services/chat-run-input-admission.test.ts; main/services/chat-turn-admission-lifecycle.test.ts; main/services/chat-turn-admission.test.ts; main/services/generation-context.test.ts; main/services/generation-emergency-outcome.test.ts; main/services/generation-initialization-terminal.test.ts; main/services/prompt-prefix-stability.test.ts; main/services/memory-store.test.ts

**Instructions:** PROTOCOL: see summary. The 13 agent rows share the `agent` shard and memory-store is in `storage`: edit only through scratchpad/ledger_edit.py.

READ:
- each TS test and its source under main/services (chat-turn-admission*.ts, chat-run-input-admission.ts, chat-owed-turns.ts, chat-generation-start.ts, chat-generation-owner.ts, chat-prompt-assembly.ts, chat-prompt-sections.ts, generation-context.ts, generation-emergency-outcome.ts, generation-initialization-terminal.ts, prompt-prefix-stability-related prompt builders, memory-store.ts), main/handlers/chat-params.ts, chat-create-params.ts, chat-append-params.ts and chat-first-message-params.ts;
- docs/plans/rust-rune-port/agent.md and plan D9 (Queue and Steer both ship), D11, D18;
- the current crate: rust/crates/aiden-chat-orchestration/src/{service.rs, projection.rs, reply.rs, history.rs, rules_file.rs}, used by apps/aiden-desktop/src/generation.rs and aiden-remote-server.

WORK (about 235 TS cases):
- Port each file 1:1 into new modules of aiden-chat-orchestration, with one tests/parity/<stem>.rs per TS file:
  - turn admission and its lifecycle;
  - run-input admission: queue and steer receipts accepted, rejected or unknown; steering only while active; durable queued input;
  - owed turns: committed follow-ups a run ends without draining;
  - generation start and owner;
  - emergency outcome;
  - initialization terminal;
  - generation context;
  - prompt assembly and sections (system blocks, cache-stable order, volatile memory last);
  - prompt-prefix stability: byte-exact prefixes across turns. Generate the expected bytes from TS with node --import tsx scripts rust/tools/ts-fixtures/agent/orchestration-*.mjs (read-only over main/ and renderer/) into rust/parity/fixtures/agent/orchestration/.
- chat.parse.test.ts: port the start, append, create and first-message envelope parsing and the bounds as Rust parsers that aiden-chat-orchestration exposes (the desktop and the server's POST /chats/{id}/turns use them). Mark these cases n/a with naCategory electron-source-grep: the ones that only esbuild-bundle or grep Electron source, and the ones that assert renderer-IPC-only behaviour with no Rust counterpart. Exclude the browser grabbedElements cases to v0.4 (browser). Port the Bot-identity refusals: rejecting input is v0.1 behaviour.
- memory-store.test.ts: memory reads and prompt contribution are v0.1. Memory writes and migrations are v0.2 (plan 8.2 'memory writes', section 10). Exclude only the cases that exercise writes or migrations, with milestone v0.2, and port every read/projection case against aiden-memory.
- Expose additive service APIs for wave 2, documented in lib docs and the status file:
  - steer(chat, text) -> receipt;
  - queue admission and pause/resume;
  - owed-turn reporting;
  - prompt assembly with memory;
  - a per-response usage port (e.g. a `UsageRecorder` trait the service calls with each response's usage, which aiden-desktop and aiden-server plug into aiden-limits' usage store in wave 2).
  Keep existing public APIs compiling for aiden-desktop and aiden-remote-server.
- If you need changes in aiden-agent-runtime or aiden-generation-core (owned by w1-agent-runtime), request them in the status file and code against the existing API meanwhile.

VERIFY: `cargo xtask test --profile ci -p aiden-chat-orchestration -p aiden-memory`; clippy -D warnings and fmt for both; `cargo check --workspace --all-targets --locked`; `cargo xtask arch-check`; `cargo xtask parity check --milestone v0.1` shows none of your 14 rows; parity verify passes for their titles.

**Acceptance:**
- all 14 rows are `ported` with 1:1 /// ts: tests that pass; exclusions only for write/migration (v0.2), browser (v0.4) or electron-source-grep (n/a) with reasons
- prompt-prefix stability is checked against TS-generated byte fixtures
- steer, queue, owed-turn, prompt-assembly and usage-recorder APIs exist, are documented for wave 2 and are additive
- workspace compiles; clippy, fmt, arch-check and parity check clean for these rows

### w1-providers-core: Provider runtime pending files, API-key storage (Keychain/Secret Service), manual models.dev refresh

**Owned paths:** `rust/crates/aiden-providers/**`, `rust/crates/aiden-secrets/**`, `rust/crates/aiden-limits/**`, `rust/crates/aiden-provider-prefs/**`, `rust/crates/aiden-pi-ai/**`, `rust/crates/aiden-fake-provider/**`, `rust/tools/ts-fixtures/providers/**`, `rust/tools/ts-fixtures/provider-protocol/**`, `rust/parity/fixtures/providers/**`, `rust/parity/fixtures/provider-protocol/**`

**Gate entries:** main/services/custom-model-options.test.ts; main/services/generation-runtime.test.ts; main/services/model-runtime-core.test.ts; main/services/pi-provider-contract.test.ts; main/services/pi-remote-catalog.test.ts; B: keyed-provider API-key save/remove (D3) core; B: manual models.dev 'Update model catalogs' refresh core (D27); also port later-providers rows main/services/models-dev-cache-core.test.ts and models-dev-live-app-policy.test.ts

**Instructions:** PROTOCOL: see summary. The rows are in the `providers` and `later-providers` shards: edit only through scratchpad/ledger_edit.py.

READ:
- the TS tests and sources main/services/{custom-model-options, generation-runtime, model-runtime-core, pi-provider-contract, pi-remote-catalog, pi-catalog-refresh, models-dev-cache-core, models-dev-cache, models-catalog*, secure-storage*, provider key storage}.ts;
- docs/plans/rust-rune-port/providers.md and storage.md 3.8;
- plan D3, D25, D27 and 6.4 (only the pi.dev overlay is automatic; models.dev only on an explicit click, fixed URL https://models.dev/api.json);
- the existing crates: aiden-providers/src/{models_dev.rs, catalog.rs, registry.rs, lib.rs (pi_overlay)} and aiden-secrets/src/{keyring.rs, provider_keys.rs, safe_storage.rs, secure_storage_core.rs, pi_store.rs}.

WORK:
1. Port the 5 pending files 1:1, plus models-dev-cache-core.test.ts and models-dev-live-app-policy.test.ts (they back D27's v0.1 refresh; set those rows to ported even though their milestone is `later`).
2. API keys for keyed providers. Implement the write, read and remove path the desktop and onboarding call (e.g. `ProviderKeyStore::{save, load, remove}`), byte-compatible with Electron:
   - safeStorage-encrypted provider keys in the same file and format Electron uses, checked against rust/parity/fixtures/provider-protocol/safe-storage-vectors.json;
   - Keychain on macOS through security-framework, and Linux Secret Service with Chromium's libsecret schema, with D3's semantics: not-found creates exactly one item in Chromium's format (random 16 bytes, base64); denied fails closed as 'secure storage unavailable'; KWallet is unavailable per D25.
   Tests use MemoryKeyring and fakes only: NEVER touch the real Keychain or Secret Service in tests. If the item-creation format cannot be verified against Electron, keep 8.3's recorded deviation and say so in the status file.
3. The manual models.dev refresh service the 'Update model catalogs' button calls: an explicit call only, the fixed URL, TS bounds (size, timeout), cache file location and bytes as models-dev-cache.ts writes them, merged into the catalog, and result states whose copy comes verbatim from TS providers settings. Nothing calls it automatically.
4. Confirm the pi.dev overlay refresh (launch, hourly, 4 h freshness) matches pi-remote-catalog.test.ts.
5. aiden-limits: keep the usage-store (usage_accounting / UsageRequestRecord, usage.json TS format) and usage-limit gate APIs ready for w1-desktop-shell / w2-desktop-turns to call. Additive changes only; desktop compiles against them today.
6. aiden-pi-ai: if w1-agent-runtime requests the OpenRouter 'no pi attribution headers' behaviour, implement it here with a test.

All public API changes stay additive: aiden-desktop, aiden-remote-server and features/providers compile against today's API. Network: tests use loopback servers only.

VERIFY: `cargo xtask test --profile ci -p aiden-providers -p aiden-secrets -p aiden-limits -p aiden-provider-prefs -p aiden-pi-ai -p aiden-fake-provider`; clippy and fmt for these; `cargo check --workspace --all-targets --locked`; `cargo xtask arch-check`; the parity check shows none of your rows; parity verify passes.

**Acceptance:**
- custom-model-options, generation-runtime, model-runtime-core, pi-provider-contract and pi-remote-catalog rows `ported`; models-dev-cache-core and models-dev-live-app-policy ported
- provider API-key save, load and remove exist, byte-compatible with Electron (fixture-verified), with D3 not-found and denied semantics; tests never touch the real OS keyring
- the manual models.dev refresh service exists with the fixed URL, explicit trigger only, and TS cache format and copy
- all changes additive; workspace compiles; clippy, fmt, arch-check and parity check clean for these rows

### w1-composer-ui: Composer feature: footer approvals chip, attachment fence, prompt history, queue and steer UI, models and providers UI capabilities

**Owned paths:** `rust/features/composer/**`, `rust/features/approvals/**`, `rust/features/models/**`, `rust/features/providers/**`, `rust/crates/aiden-composer-core/**`, `rust/crates/aiden-slash/**`, `rust/parity/reference/composer-view/**/rune-tree.json`, `rust/parity/reference/models-ui/**/rune-tree.json`, `rust/parity/fixtures/models-ui/** (except stories/**)`

**Gate entries:** renderer/components/composer.test.tsx (8 cases excluded to v0.1: the footer workspace approvals chip and menu + status partial); renderer/components/composer-attachments-mounted.test.tsx ('mounted established Composer blocks attachment intake until failed send restores its payload' + status partial); renderer/components/composer-edit-last.test.tsx (pending); renderer/lib/composer-attach.test.ts (transcript-core shard, partial: core not reached); renderer/lib/composer-history.test.ts (transcript-core shard, partial: core not reached)

**Instructions:** PROTOCOL: see summary. Ledger edits only through scratchpad/ledger_edit.py for your 5 rows.

READ:
- renderer/components/composer.tsx and composer-*.tsx, renderer/components/composer.test.tsx, composer-attachments-mounted.test.tsx, composer-edit-last.test.tsx, renderer/lib/composer-history.ts, composer-attach.ts;
- the workspace approvals chip sources (search renderer/ for the approvals chip and 'Use Settings', 'Chat only', 'Never ask'), renderer/components/settings/providers-settings.tsx;
- tests/e2e/chat-message-queue.spec.ts, chat-shell-interactions.spec.ts and accessibility.spec.ts (the capability lists below come from these specs, which wave 2 ports against the app);
- rust/features/composer/src/{lib.rs (ComposerHost), views/shell.rs (Send/Queue/Steer/Stop, BusySendMode), state.rs}, rust/features/composer/tests/parity/{composer.rs, composer_attachments_mounted.rs} and the ledger rows' reasons (ledger_edit.py show).
- UI rules: AGENTS.md UI section, GUI.md, docs/design-guide.md. Use existing tokens and aiden-ui primitives only; keep non-text focus visible.

WORK:
1. The footer workspace approvals chip and menu (composer.test.tsx v0.1 exclusions):
   - no chip when the workspace follows Settings -> Approvals;
   - a customized workspace shows its mode, and 'Use Settings' hands it back;
   - a workspace stored as Full access reads as 'Never ask'; Auto needs a usable model;
   - a Chat only workspace keeps its chip and points to Workspace settings;
   - a No workspace chat always shows the chip and switches to Chat only and back;
   - the menu opens only on real hover movement (stationary post-mount pointer events are ignored);
   - arrow keys move without changing, Enter chooses, and a keyboard choice keeps the menu open.
   Add ComposerHost methods with defaults that keep today's behaviour (chip hidden). Wave-2 w2-desktop-turns implements them over config.json workspaces.
2. Attachment intake fence: an established composer blocks intake until a failed send restores its payload.
3. composer-edit-last: prompt history. ↑ in an empty composer shows history with each previous reply and recalls prompts, using aiden_composer_core::history and attach so those cores are reached by the shipped feature (flip composer-attach and composer-history to ported). Edit in fork is plan 8.2 (chat fork): exclude with milestone v0.2.
4. Capabilities the wave-2 e2e specs will exercise through the app. Build any that are missing, each with a Harness behaviour test in this crate:
   - the queued-messages editor (edit, reorder, delete without touching the draft);
   - Stop pauses the queue and Resume sends it;
   - the busy send pill offers only Steer and Queue, with hold-drag-release choosing the mode;
   - Steer eligibility (host steer_available, nothing attached);
   - rejected and unknown Steer receipts keep the draft without replaying it;
   - the blocked-send explanation beside the composer clears when the draft changes;
   - a drop target shows on file drag-over and clears on leave;
   - Escape in an empty composer stops the response, but not while a draft or menu owns it;
   - footer controls share one row and collapse instead of wrapping;
   - selector menus use opaque theme surfaces;
   - '@' in a workspace picks a file into one chip that Backspace removes whole;
   - the composer squircle follows resizing and draft growth without clipping controls;
   - the workspace bar auto-hides after sending;
   - accessibility labels: the 'Composer workspace bar' group and the chip label '<name>. Choose a workspace.' (see the accessibility.spec.ts row reason).
5. features/models: the composer model trigger, list view and thinking control exist. Plan 8.1(1) wires agentSlider.previous/next; check whether the Agent Slider surface exists and record in the status file whether v0.1 needs more.
6. features/providers: the API-key dialog save and remove call the host and show the host's result (no more 'fails with an error'), Advanced -> 'Update model catalogs' button states and copy from providers-settings.tsx, and 'Add custom endpoint'. Add host methods with defaults; wave-2 w2-desktop-providers implements them.
7. Keep this package's golden tests passing at today's scale. Re-bless rune-tree.json (AIDEN_BLESS_GOLDENS=1) only for intended changes, and list them in the status file. Wave 2 converts the goldens to 2x and React comparison.

VERIFY: `cargo xtask test --profile ci -p aiden-feature-composer -p aiden-feature-approvals -p aiden-feature-models -p aiden-feature-providers -p aiden-composer-core -p aiden-slash` and `--profile golden` for the same feature crates; clippy and fmt for them; `cargo check --workspace --all-targets --locked` (aiden-desktop must still compile thanks to defaulted trait methods); `cargo xtask arch-check`; the parity check shows none of your 5 rows.

**Acceptance:**
- composer.test.tsx, composer-attachments-mounted, composer-edit-last, composer-attach and composer-history rows `ported`; only fork (v0.2) and other 8.2/later cases remain excluded with reasons
- approvals chip and menu, attachment fence, prompt history, queue editor, Steer/Queue pill, blocked-send, drop target, Escape and footer-row behaviours exist with Harness tests
- new ComposerHost and ProvidersHost methods have behaviour-preserving defaults and are listed in the status file for wave 2
- workspace compiles; feature-crate ci and golden profiles pass; clippy, fmt and arch-check clean

### w1-transcript-ui: Transcript feature: overlay insets and jump button, live tool-step rows, image consent gating, compaction rows, prompt fold and selection

**Owned paths:** `rust/features/transcript/**`, `rust/crates/aiden-transcript-core/**`, `rust/crates/aiden-markdown/**`, `rust/parity/reference/transcript-view/**/rune-tree.json`, `rust/parity/fixtures/transcript-view/** (except stories/**)`, `rust/parity/fixtures/transcript-core/**`

**Gate entries:** renderer/components/scroll-area-follow.test.tsx ('the transcript reserves room for the overlaid toolbar, composer, and floating chrome'; 'the jump button is centred on the chat column the composer uses, not on the scrollport box' + status partial); renderer/lib/generation-stream.test.ts (transcript-core shard, status partial; 4 v0.4 exclusions may stay); B: live tool-step rows while a turn runs (view side); B: transcript images view-side consent gating (no load before consent)

**Instructions:** PROTOCOL: see summary. Ledger edits only through scratchpad/ledger_edit.py for your rows.

READ:
- renderer/components/scroll-area*.tsx, message-list*.tsx, activity-feed.tsx, transcript-image.tsx, the chat pane overlay layout in renderer/main/chat-pane.tsx and chat-layout.tsx;
- the test files renderer/components/scroll-area-follow.test.tsx and renderer/lib/generation-stream.test.ts;
- tests/e2e/chat-follow-bottom.spec.ts and transcript-image-consent.spec.ts, plus the transcript parts of chat-shell-interactions.spec.ts (wave 2 ports them through the app; build the feature-side capability now);
- rust/features/transcript/src/{host.rs (TranscriptSource, TranscriptHost), follow.rs, list.rs, activity_feed.rs, attachments.rs, bubble.rs}, the existing tests in rust/features/transcript/tests/parity/scroll_area_follow.rs, and apps/aiden-desktop/README.md 'Known v0.1 gaps' (edge fade stops at the top bar and composer; no live tool-step rows).

WORK:
1. Overlay layout: the conversation scrollport runs under the top bar and the composer, reserving room through host-provided insets (toolbar, composer and floating chrome heights) with the TS edge fade. The jump-to-bottom button is centred on the chat column the composer uses. Port both v0.1 cases against the real Rune views; the host supplies insets through a new defaulted TranscriptHost method. Wave-2 w2-desktop-shell-e2e adopts the overlay in apps/aiden-desktop/src/view.rs.
2. Live tool-step rows: add `TranscriptSource` access to the running turn's live GenerationTimeline (a new method defaulting to None). Render it with the same activity-feed and tool-step components as saved replies, including the live edge progress between reasoning, prose and late tool-call identity (chat-follow-bottom 'workspace tool stream'), and the follow-bottom behaviour while it streams. Wave-2 w2-desktop-turns feeds it from chat:timeline events.
3. Transcript images: the view never loads image bytes before consent. Show the consent affordance with TS copy, and load only after the host reports consent. Use a defaulted host method; the desktop wiring of main/handlers/transcript-images core is in w1-desktop-shell.
4. Compaction: if TS renders compaction rows or notices in the transcript (check renderer for the compaction summary/divider), render them from the saved and live timeline.
5. From chat-shell-interactions: a long prompt wraps inside its column, folds behind a chevron and copies in full from the bubble; sent user prompts are selectable with the pointer; older content stays findable, copyable and keyboard-reachable with reduced motion. Find-in-chat (Cmd+F) is NOT in scope: chat-find-bar.test.tsx is a `later` ledger row.
6. generation-stream.test.ts: confirm every v0.1 case is ported and reached (helper runs and artifact channels stay v0.4), then flip to ported.
7. Keep goldens passing at today's scale; re-bless rune-tree.json only for intended changes, listed in the status file.

VERIFY: `cargo xtask test --profile ci -p aiden-feature-transcript -p aiden-transcript-core -p aiden-markdown`, `--profile golden -p aiden-feature-transcript`; clippy and fmt; `cargo check --workspace --all-targets --locked`; arch-check; the parity check shows neither row.

**Acceptance:**
- scroll-area-follow and generation-stream rows `ported`; both scroll-area cases run against real Rune views
- live timeline rendering, image consent gating, overlay insets, jump-button centring and prompt fold/selection exist with Harness tests; host additions defaulted and listed for wave 2
- workspace compiles; ci and golden profiles for the owned crates pass; clippy, fmt and arch-check clean

### w1-shell-design-ui: Shell, design primitives, Settings and onboarding features: sidebar, top bar, title reveal, focus return and modality, settings capabilities

**Owned paths:** `rust/crates/aiden-shell/**`, `rust/crates/aiden-ui/**`, `rust/crates/aiden-theme/**`, `rust/crates/aiden-icons/**`, `rust/crates/aiden-settings-core/**`, `rust/features/settings/**`, `rust/features/onboarding/**`, `rust/apps/aiden-sink/**`, `rust/parity/reference/{shell-view,settings,design}/**/rune-tree.json`, `rust/parity/fixtures/design/**`, `rust/parity/fixtures/settings/** (except stories/**)`

**Gate entries:** renderer/components/chat-sidebar.test.tsx ('settings reuses the chat sidebar width so the chrome does not jump' + status partial); renderer/components/chat-top-bar-presence.test.tsx (pending); renderer/lib/chat-title-reveal.test.ts (shell-core shard, partial: core not reached); renderer/shared/appearance.test.ts ('status primitives keep semantic fills and icons without decorative edges' + status partial); renderer/lib/focus-return.test.tsx (design shard, partial: core not reached); renderer/lib/input-modality.test.ts (design shard, partial: core not reached)

**Instructions:** PROTOCOL: see summary. Ledger edits only through scratchpad/ledger_edit.py for your 6 rows.

READ:
- renderer/components/chat-sidebar.tsx and sidebar/*, chat-top-bar*.tsx (WorkspaceToolButtons), renderer/lib/chat-title-reveal.ts, focus-return.ts(x), input-modality.ts, renderer/shared/appearance.ts and status primitives in renderer/components/ui;
- the test files above;
- tests/e2e/settings-unification.spec.ts and chat-shell-interactions.spec.ts (sidebar, menu and settings capabilities; wave 2 ports them through the app);
- rust/crates/aiden-shell/src/{sidebar.rs, top_bar.rs, split.rs, roving.rs, selection.rs, organize_menu.rs, overflow.rs}, aiden-ui (status, dialog, menu primitives), aiden_shell_core::{title_reveal} (read-only: owned by w1-desktop-shell), rust/features/settings/src/*, and the ledger row reasons;
- UI rules: AGENTS.md, GUI.md, docs/design-guide.md, docs/settings-design-system.md. No invented tokens, and no decorative outlines on choices or statuses.

WORK:
1. The Settings route reuses the chat sidebar width so the chrome does not jump: port the case against real views.
2. chat-top-bar-presence: port every case. WorkspaceToolButtons whose features are later (terminal drawer v0.2, git mutations v0.3, Files if later) are excluded with milestone and reason. Buttons whose feature is v0.1 (check 'Open' in editor through the Opener seam: not in 8.2 and not in section 10) are built with defaulted ChatTopBarHost methods.
3. Title reveal/fade in the top bar through aiden_shell_core::title_reveal, so the row flips.
4. Status primitives keep semantic fills and icons without decorative edges, as real aiden-ui views.
5. Wire focus-return (dialogs, menus and popovers return focus to the invoker) and input modality (focus ring only for keyboard modality) into the aiden-ui primitives, so every app surface reaches them. Flip both rows.
6. Capabilities for the wave-2 e2e specs. Build any that are missing, each with Harness tests:
   - Settings:
     - theme tiles select a preset for both schemes, persist and reflow to the content width;
     - the chat width setting drives transcript and composer width through the host;
     - text fields rest on a fill and deepen it on focus without an accent edge;
     - every Settings page fits narrow and wide windows;
     - a merged Settings page switches tabs in place, and Back to app leaves in one step;
     - a page or tab opens at the top;
     - Settings search opens the tab that matched;
     - composer context-usage visibility, chat detail, collapse and busy-send preferences persist without overflowing;
     - the workspace-paths preference, if it is part of v0.1 Appearance.
   - Sidebar:
     - holding Command reveals the ⌘1-9 hints;
     - chats move between workspaces, open from their menu and delete from the keyboard alone (8.1(2) delete dialog);
     - F6 and arrows move between areas and rows;
     - typing searches the list, Shift+arrows selects a run, and the bulk bar deletes it;
     - manual workspace order moves by keyboard and by drag and persists;
     - overflow menus stay to the right of the sidebar;
     - highlighted menu rows stay readable and destructive rows stay red;
     - joined editor actions keep square hover seams and visible keyboard focus.
   Inbox and the command palette are v0.2: skip them.
7. features/onboarding: the API-key path ships in v0.1 (8.1(5)). Make sure the onboarding key step calls a defaulted host save method that wave-2 w2-desktop-providers implements.
8. Keep goldens passing (aiden-shell and aiden-ui already render at 2x). Re-bless rune-tree.json only for intended changes, listed in the status file.

New SidebarHost, ChatTopBarHost, SettingsHost and OnboardingHost methods get defaults that keep today's behaviour; list them for wave 2.

VERIFY: `cargo xtask test --profile ci -p aiden-shell -p aiden-ui -p aiden-theme -p aiden-icons -p aiden-settings-core -p aiden-feature-settings -p aiden-feature-onboarding -p aiden-sink` and `--profile golden` for the Rune crates; clippy and fmt; `cargo check --workspace --all-targets --locked`; arch-check; the parity check shows none of your 6 rows.

**Acceptance:**
- chat-sidebar, chat-top-bar-presence, chat-title-reveal, appearance, focus-return and input-modality rows `ported`; only later-milestone features excluded, with reasons
- focus-return and input modality are reached through aiden-ui primitives; the title reveal is in the top bar; status primitives verified on real views
- Settings, sidebar and onboarding capabilities needed by settings-unification and chat-shell-interactions exist with Harness tests; host additions defaulted and listed
- workspace compiles; ci and golden profiles for owned crates pass; clippy, fmt and arch-check clean

### w1-desktop-shell: Desktop restructure for wave-2 ownership, native menu, window-state writes, shell-core and desktop core wiring, image consent

**Owned paths:** `rust/apps/aiden-desktop/**`, `rust/crates/aiden-e2e/**`, `rust/crates/aiden-shell-core/**`, `rust/crates/aiden-keymap/**`, `rust/crates/aiden-kernel/**`, `rust/crates/aiden-tools/**`, `rust/crates/aiden-web/**`, `rust/crates/aiden-approvals/**`, `rust/crates/aiden-chats/**`, `rust/crates/aiden-config/**`, `rust/crates/aiden-settings-service/**`, `rust/crates/aiden-profile/**`, `rust/crates/aiden-fs/**`, `rust/parity/fixtures/approvals-tools/**`, `rust/parity/reference/desktop/**/rune-tree.json`, `rust/parity/reference/desktop/a11y/**`

**Gate entries:** main/application-lifecycle-core.test.ts; main/handlers/window-controls.test.ts; main/services/aiden-app-navigation.test.ts; main/services/renderer-readiness-core.test.ts; renderer/lib/guarded-history.test.ts; renderer/lib/chat-draft-git-mode.test.ts; renderer/lib/composer-type-focus.test.ts; main/native-ipc-core.test.ts; main/services/shortcut-registration-core.test.ts; main/services/shortcut-transaction-core.test.ts; main/services/generation-delta-coalescer.test.ts; main/handlers/transcript-images.test.ts; tests/e2e/transcript-image-consent.spec.ts; B: native macOS menu + Linux menu popup (Cmd+N and Cmd+, while typing); B: main-window-state.json written back

**Instructions:** PROTOCOL: see summary. Ledger edits only through scratchpad/ledger_edit.py (shell-core, transcript-core, desktop and generation-core shards: your rows only). Never run the desktop with a window: test through aiden-e2e AppHarness and Rune headless flags only.

READ:
- rust/apps/aiden-desktop/{README.md, src/*.rs (app.rs is 1531 lines), tests/**}, rust/crates/aiden-e2e/src/lib.rs;
- plan 8.1(1), 8.3 and D10;
- TS sources: main/services/application-menu-core.ts, native-menu-command-contract.test.ts, main-window-state.ts and main-window-state-core.ts, main/application-lifecycle-core.ts, main/handlers/window-controls.ts, main/services/aiden-app-navigation.ts, renderer-readiness-core.ts, renderer/lib/guarded-history.ts, chat-draft-git-mode.ts, composer-type-focus.ts, main/native-ipc-core.ts, shortcut-registration-core.ts, shortcut-transaction-core.ts, generation-delta-coalescer.ts, main/handlers/transcript-images.ts, tests/e2e/transcript-image-consent.spec.ts;
- Rune APIs in ~/.cargo/git/checkouts/rune-c9b805e9ed8a3730/15041b2/crates/rune: src/native_menu/mod.rs (MenuItem::new, key_equivalent, menu, id, enabled; set_menu), src/app.rs:900 standard_menus, src/app/config.rs:237 on_popup_menu and src/popup_menu/, src/shortcuts/README.md (global shortcuts), src/el/tx.rs (window_maximized ~880, toggle_maximized), tests/menu_key_equivalent_macos.rs and popup_menu_macos.rs (how they test headlessly). Read the real APIs; never guess.

STEP 1, RESTRUCTURE (no behaviour change; all existing parity, e2e and golden tests stay green). Wave 2 assigns these files to different packages, so create exactly this layout:
- src/app.rs keeps App, Services, new/start/sync/poll, navigation, and event dispatch.
- src/turns/mod.rs holds a `TurnsState` sub-struct with every live-turn, queue and busy-mode field moved out of App, and the turn methods: send_message, queue_message, remove_queued, start_turn, stop, open_chat_busy, decide, apply_generation, send_next_queued, finish_turn, stored_message.
- src/turns/generation.rs is the old generation.rs; src/turns/limits.rs is the old limits.rs; src/turns/tools.rs holds the tool catalog construction.
- src/providers/mod.rs is the old providers.rs plus reload_providers, ensure_selection and provider request handling, with a `ProvidersState` sub-struct; src/providers/onboarding.rs is the old onboarding.rs.
- src/hosts/mod.rs holds kit, AppEnv, AppFeedback, AppOverlays, ShellUiAccess and active_workspace.
- One file per host group: hosts/shell.rs (SidebarHost, ChatTopBarHost), hosts/settings.rs (SettingsHost), hosts/transcript.rs (TranscriptSource, Actions, Clock, Host), hosts/composer.rs (ComposerHost), hosts/approvals.rs (ApprovalsHost), hosts/providers.rs (ProvidersHost and providers_page), hosts/models.rs (ModelsHost), hosts/onboarding.rs (OnboardingHost and chooser).
- UiEvent becomes `UiEvent::{Turns(turns::Event), Providers(providers::Event), App(..)}`, routed by app.rs to `turns::apply_event` and `providers::apply_event`.
- New src/menu.rs and src/window_state.rs.
Record the final layout in apps/aiden-desktop/README.md and the status file.

STEP 2, FEATURES:
- (a) Native macOS menu bar built from aiden-keymap's menu model (application-menu-core semantics: capability-filtered per D10, effective keybinding overrides as key equivalents). Cmd+N (chat.new) and Cmd+, (settings.open) must fire while the composer has focus: the menu's key equivalent wins over the text field, as in Electron. On Linux, show the menu model through Rune's popup menu wherever Electron shows the Linux application menu (read application-menu-core and main/menu wiring). Test headlessly: the menu model content, and key-equivalent dispatch through AppHarness with the composer focused. Remove the 'Shortcuts while typing' gap from the README.
- (b) main-window-state.json writes per main-window-state(-core).ts: when to save (resize, maximize and unmaximize, close), debounce, and the bounds and maximized format, written through aiden-fs with the TS bytes. If Rune exposes no window position at the pin, keep the stored x and y unchanged and write size and maximized. Test with AppHarness on a temp profile against the TS expectations (main-window-state-core cases are already ported in shell-core). The path is already in WriteAllowlist::desktop().
- (c) Wire each pure core into the real app, and give each wiring an AppHarness/e2e test in tests/e2e/desktop_flows.rs proving the app reaches it:
  - lifecycle: macOS keeps running on last-window close and Linux quits;
  - window controls;
  - app navigation and guarded history in back/forward;
  - renderer readiness, if there is a Rune analogue (re-render after state reload);
  - chat-draft-git-mode in draft creation;
  - composer-type-focus: typing outside a field lands in the composer;
  - native-ipc broadcast receivers routing settings and appearance change notifications;
  - shortcut transaction: serialized keybinding override persistence;
  - shortcut registration: global shortcuts through rune shortcuts.
  Any core whose ONLY Electron consumer is an 8.2/later feature (for example global Quick Chat or dictation shortcuts) is flipped to ported with a reason naming that consumer, and listed in your final report.
- (d) The generation delta coalescer in the generation event path, batching deltas to the UI as TS does.
- (e) Transcript images: route the transcript image path through core::transcript_images (main/handlers/transcript-images semantics) with the consent setting. Port tests/e2e/transcript-image-consent.spec.ts: zero network requests before consent, through streaming and reload. Use a counting fake fetch, never real network. The view-side consent is built by w1-transcript-ui in parallel: implement its defaulted host method once it appears, and until then wire everything below the view.
- (f) AppHarness gains a golden mode that renders at aiden_rune_test::RENDER_SCALE (2.0) with the RENDER_CONTRACT base colour, for wave-2 desktop scene goldens; keep the default 1x for behaviour tests.

Ownership notes: aiden-tools, aiden-web, aiden-approvals, aiden-chats, aiden-config, aiden-settings-service, aiden-profile and aiden-fs are yours this wave. Answer requests from w1-agent-runtime (it depends on aiden-tools) in the status file, and keep changes to them additive.

VERIFY: `cargo xtask test --profile ci -p aiden-desktop -p aiden-e2e -p aiden-shell-core -p aiden-keymap -p aiden-kernel`, `cargo xtask test --profile e2e -p aiden-desktop`, `cargo xtask test --profile golden -p aiden-desktop`; `apps/aiden-desktop/scripts/smoke.sh` (offscreen); clippy and fmt for owned crates; `cargo check --workspace --all-targets --locked`; arch-check; the parity check shows none of your rows; parity verify passes for their titles.

**Acceptance:**
- apps/aiden-desktop is restructured into the prescribed modules (turns/, providers/, hosts/*, menu.rs, window_state.rs) with TurnsState and ProvidersState sub-states and split UiEvent; all pre-existing tests still pass
- native macOS menu and Linux popup built from the keymap menu model; Cmd+N and Cmd+, work with the composer focused (AppHarness test)
- main-window-state.json is written back per TS semantics and bytes (test on a temp profile)
- all 13 listed rows `ported`, each with an app-level test proving the real app reaches the core, or a reason naming an 8.2/later-only consumer (listed in the final report); transcript-image-consent e2e passes with zero pre-consent requests
- AppHarness golden mode renders at 2x with the contract base; ci, e2e and golden profiles, smoke script, clippy, fmt, arch-check and workspace check all pass

## Wave 2

### w2-desktop-turns: Desktop agent integration: orchestration, effect store, compaction, Steer, live tool rows, usage and limits, web tools, chat-message-queue and follow-bottom e2e

**Owned paths:** `rust/apps/aiden-desktop/src/turns/**`, `rust/apps/aiden-desktop/src/hosts/transcript.rs`, `rust/apps/aiden-desktop/src/hosts/composer.rs`, `rust/apps/aiden-desktop/src/hosts/approvals.rs`, `rust/apps/aiden-desktop/tests/e2e/{chat_message_queue,chat_follow_bottom,provider_failure_actions,cut_off_reply,model_call_retry,agent_flows}.rs`, `rust/apps/aiden-desktop/tests/e2e/main.rs (shared append-only: own mod lines)`, `rust/crates/aiden-chat-orchestration/**`, `rust/crates/aiden-agent-runtime/**`, `rust/crates/aiden-compaction/**`, `rust/crates/aiden-agent-core/**`, `rust/crates/aiden-agent-testkit/**`, `rust/crates/aiden-generation-core/**`, `rust/crates/aiden-tools/**`, `rust/crates/aiden-web/**`, `rust/crates/aiden-limits/**`, `rust/crates/aiden-memory/**`, `rust/crates/aiden-approvals/**`, `rust/crates/aiden-fake-provider/**`

**Gate entries:** tests/e2e/chat-message-queue.spec.ts; tests/e2e/chat-follow-bottom.spec.ts; tests/e2e/provider-failure-actions.spec.ts (Open Providers card on a classified terminal outcome); main/services/usage-store-core.test.ts (providers shard: the app must build UsageRequestRecords); B: web_fetch (public-only) and web_search (default Exa anonymous route) in the agent tool catalog; B: Steer distinct from Queue; B: compaction in the running app (automatic/preflight; messages queue behind it); B: live tool-step rows while a turn runs; 8.1(4): usage-limit waits (usage-limits.json) gated, besides spending

**Instructions:** PROTOCOL: see summary. Desktop files outside ownedPaths are read-only (w2-desktop-shell-e2e owns app.rs, view.rs and commands.rs; request seams through the status file). Add only your own `mod` lines to tests/e2e/main.rs. Ledger rows only via scratchpad/ledger_edit.py.

READ:
- the wave-1 status-file entries (APIs exposed by w1-agent-runtime, w1-chat-orchestration and w1-providers-core; defaulted host methods added by w1-composer-ui and w1-transcript-ui);
- the restructured apps/aiden-desktop/src/turns/* and hosts/*;
- TS tests/e2e/chat-message-queue.spec.ts (20 cases), chat-follow-bottom.spec.ts, provider-failure-actions.spec.ts, main/services/usage-store-core.test.ts;
- plan 8.1(3)(4), D9, D11, D18, 6.4 (web_fetch public-only, 5 MiB, 20 s, 5 redirects);
- integrations.md section 2 rows for web_fetch and web_search, and their defaults (web search on, route [{providerId:'exa', credentialMode:'anonymous'}]).

WORK:
1. Run turns through the wave-1 orchestration APIs: turn and run-input admission, owed turns, prompt assembly with memory, and the effect store opened at <userData>/rust-runs/ (D11) with restart recovery on launch.
2. Steer: a busy chat's Steer sends guidance into the running response through the steer receipt API. Accepted, rejected and unknown receipts behave per the TS specs; a Steer that misses the finishing response is sent once as the next turn; Stop before Aiden reads accepted Steer guidance keeps it once. Queue stays distinct: Stop pauses the queue and Resume sends it. Set ComposerHost steer_available truthfully and implement the composer host methods w1-composer-ui added (queue editor, footer approvals chip over config.json workspace approvals, blocked-send reasons).
3. Compaction in the app: preflight and automatic compaction through the runtime, messages sent during compaction queue behind it and survive a failed compaction, and compaction rows show in the transcript. Re-check the chat-transition and desktop rows' compaction exclusions with w2-desktop-shell-e2e.
4. Live tool-step rows: consume chat:timeline / runtime timeline events into TurnsState, and implement the TranscriptSource live-timeline method from w1-transcript-ui.
5. Usage: record a UsageRequestRecord per response into usage.json (TS document format) through aiden-limits, via the orchestration UsageRecorder port; flip usage-store-core. Enforce usage-limit waits (usage-limits.json) at admission with the existing notice, alongside spending (D18).
6. Web tools: register web_fetch and web_search (aiden-tools web.rs over aiden-web) in turns/tools.rs, gated by settings (web search default on, default Exa anonymous route, public-only fetch with per-hop checks), and run them through the 9-step approval gate and the side-by-side policy. Test with injected fake transports (a fake Exa MCP server on loopback where the public-only resolver is injectable for tests only; never real network) in tests/e2e/agent_flows.rs. Remove the web-tools gap from the README notes in the status file.
7. Provider failures: the Open Providers card on a classified terminal outcome (provider-failure-actions).
8. Port chat-message-queue (20), chat-follow-bottom (6) and provider-failure-actions 1:1 on AppHarness with the fake provider. Cases whose features are 8.2/later (Agent Slider stops if v0.2, image follow-ups only if image attachments are later) are excluded with milestone and reason; everything else is ported.
9. Report README gap changes in the status file; w2-docs-linux edits the READMEs and the plan.

VERIFY: `cargo xtask test --profile ci -p aiden-desktop -p aiden-chat-orchestration -p aiden-agent-runtime -p aiden-compaction -p aiden-tools -p aiden-web -p aiden-limits -p aiden-memory -p aiden-approvals`; `cargo xtask test --profile e2e -p aiden-desktop`; clippy and fmt for owned crates; `cargo check --workspace --all-targets --locked`; arch-check; the parity check shows none of your rows; `cargo xtask parity verify` over the ci and e2e JUnit passes.

**Acceptance:**
- chat-message-queue, chat-follow-bottom, provider-failure-actions and usage-store-core rows `ported`, with only 8.2/later exclusions
- Steer and Queue are distinct and per spec; compaction runs in the app and queues behind it; live tool-step rows render during a turn
- web_fetch (public-only) and web_search (default Exa anonymous) are registered, settings-gated and approval-gated, tested with loopback or fake transports only
- usage.json records per response; usage-limit and spending gates enforced at admission
- ci and e2e profiles pass; clippy, fmt, arch-check, workspace check and parity verify clean for these rows

### w2-desktop-providers: Desktop providers integration: save API keys, Update model catalogs, keyed onboarding, usage-data consent e2e

**Owned paths:** `rust/apps/aiden-desktop/src/providers/**`, `rust/apps/aiden-desktop/src/hosts/providers.rs`, `rust/apps/aiden-desktop/src/hosts/models.rs`, `rust/apps/aiden-desktop/src/hosts/onboarding.rs`, `rust/apps/aiden-desktop/tests/e2e/{providers_settings,onboarding_lmstudio,usage_data}.rs`, `rust/apps/aiden-desktop/tests/e2e/main.rs (shared append-only: own mod lines)`, `rust/crates/aiden-providers/**`, `rust/crates/aiden-secrets/**`, `rust/crates/aiden-provider-prefs/**`, `rust/crates/aiden-pi-ai/**`, `rust/crates/aiden-analytics/**`

**Gate entries:** tests/e2e/providers-settings.spec.ts; tests/e2e/onboarding-lmstudio.spec.ts (status partial: keyed-provider setup is v0.1 per 8.1(5); re-check its v0.2 exclusion); tests/e2e/usage-data.spec.ts; B: Settings -> Providers stores API keys (Keychain/Secret Service per D3); B: 'Update model catalogs' (manual models.dev, D27)

**Instructions:** PROTOCOL: see summary. Desktop files outside ownedPaths are read-only; add only your own mod lines to tests/e2e/main.rs; ledger rows only via scratchpad/ledger_edit.py.

READ:
- the wave-1 status entries from w1-providers-core (ProviderKeyStore and models.dev refresh APIs) and from w1-composer-ui and w1-shell-design-ui (defaulted ProvidersHost and OnboardingHost methods);
- TS tests/e2e/providers-settings.spec.ts, onboarding-lmstudio.spec.ts and usage-data.spec.ts, renderer/components/settings/providers-settings.tsx, the onboarding flow, and main/services usage-data consent handling;
- plan 8.1(3)(5), D3, D25, D27, 6.4, and AGENTS.md (models.dev manual-only; analytics Noop in v0.1).

WORK:
1. Saving API keys: implement the ProvidersHost save and remove methods over aiden-secrets' ProviderKeyStore, with real Keychain on macOS and Secret Service on Linux in the app. Tests inject MemoryKeyring: never touch the real OS keyring in tests. Model requests for keyed providers read the stored key (generation.rs is w2-desktop-turns': if the key must flow into turns/generation.rs, request that seam in the status file; prefer resolving keys inside providers/ behind an existing function the bridge already calls).
2. Update model catalogs: the Advanced button calls the manual models.dev refresh (explicit click only; nothing at launch), shows TS states and copy, and merges results into the model list.
3. Onboarding covers the LM Studio and API-key paths (8.1(5)): port the keyed-provider case of onboarding-lmstudio (its v0.2 exclusion contradicts 8.1(5)); the Calendar tour step stays v0.3 if section 10 says so.
4. usage-data: the analytics consent file polling treats only a missing file as pending; on in onboarding, and turning it off in Settings survives relaunch. Analytics stays NoopTransport; only the consent state is stored. If a Settings About host change is needed, request it from w2-desktop-shell-e2e.
5. Port providers-settings (6), onboarding-lmstudio (remaining) and usage-data (2) 1:1 on AppHarness. 'agent runtime focus follows its actions when install finishes or fails' concerns harness runtimes: exclude it with that feature's milestone if section 10 or 8.2 places it later.
6. Report README gap changes ('keyed providers', 'model catalog refresh', 'models.dev catalogs') in the status file.

VERIFY: `cargo xtask test --profile ci -p aiden-desktop -p aiden-providers -p aiden-secrets -p aiden-provider-prefs -p aiden-pi-ai -p aiden-analytics`; `cargo xtask test --profile e2e -p aiden-desktop`; clippy and fmt; `cargo check --workspace --all-targets --locked`; arch-check; the parity check shows none of your rows; parity verify.

**Acceptance:**
- providers-settings, onboarding-lmstudio and usage-data rows `ported` (keyed onboarding ported; only 8.2/later exclusions)
- Settings -> Providers saves and removes API keys through Keychain/Secret Service (MemoryKeyring in tests) and keyed models can stream
- 'Update model catalogs' runs the manual models.dev refresh only on click, with TS copy and states
- ci and e2e profiles pass; clippy, fmt, arch-check, workspace check and parity verify clean

### w2-desktop-shell-e2e: Desktop shell integration and e2e: chat-shell-interactions, settings-unification, accessibility gate, drafts, no-workspace chats, chat delete, overlay layout

**Owned paths:** `rust/apps/aiden-desktop/src/{app.rs,lib.rs,main.rs,launch.rs,commands.rs,menu.rs,window_state.rs,ui_state.rs,view.rs,links.rs,workspaces.rs,write_guard.rs}`, `rust/apps/aiden-desktop/src/hosts/{mod.rs,shell.rs,settings.rs}`, `rust/apps/aiden-desktop/src/core/**`, `rust/apps/aiden-desktop/tests/parity/**`, `rust/apps/aiden-desktop/tests/e2e/{main.rs,desktop_flows.rs,accessibility.rs,chat_shell_interactions.rs,settings_unification.rs,draft_agent_chats.rs,no_workspace_chat.rs,transcript_image_consent.rs}`, `rust/apps/aiden-desktop/Cargo.toml`, `rust/apps/aiden-desktop/scripts/**`, `rust/crates/aiden-e2e/**`, `rust/crates/aiden-shell-core/**`, `rust/crates/aiden-keymap/**`, `rust/crates/aiden-kernel/**`, `rust/crates/aiden-chats/**`, `rust/crates/aiden-config/**`, `rust/crates/aiden-settings-service/**`, `rust/crates/aiden-profile/**`, `rust/crates/aiden-fs/**`, `rust/parity/reference/desktop/a11y/**`

**Gate entries:** tests/e2e/chat-shell-interactions.spec.ts; tests/e2e/settings-unification.spec.ts; tests/e2e/accessibility.spec.ts (status partial: step gaps; compare against React reference trees); tests/e2e/draft-agent-chats.spec.ts (status partial: 'New chat in…' is v0.1 per D26; re-check the v0.2 exclusions); tests/e2e/no-workspace-chat.spec.ts; renderer/main/chat-transition.test.tsx (status partial: re-check exclusions now that compaction is v0.1)

**Instructions:** PROTOCOL: see summary. You own tests/e2e/main.rs, but w2-desktop-turns and w2-desktop-providers append their own mod lines: never remove or reorder theirs. You own the aiden-desktop Cargo.toml: apply dependency requests from the other desktop packages logged in the status file. Ledger rows only via scratchpad/ledger_edit.py.

READ:
- the wave-1 status entries (host methods added by w1-shell-design-ui and w1-transcript-ui, the w1-desktop-shell layout, the effect-store chat-deletion API from w1-agent-runtime);
- TS tests/e2e/chat-shell-interactions.spec.ts (31 cases), settings-unification.spec.ts (16), accessibility.spec.ts, draft-agent-chats.spec.ts, no-workspace-chat.spec.ts, renderer/main/chat-transition.test.tsx;
- the current Rust ports (tests/e2e/accessibility.rs, draft_agent_chats.rs; tests/parity/chat_transition.rs) and their ledger reasons;
- plan 8.1(1)(2)(5)(8), 5.10, D26.

WORK:
1. Implement the shell and settings host methods added in wave 1 (SidebarHost, ChatTopBarHost, SettingsHost) and adopt the transcript overlay layout in view.rs: the conversation runs under the top bar and composer with insets, and the jump button is centred on the chat column. Remove that README gap via the status file.
2. Chat delete (8.1(2) wires the delete dialog and chat.delete): delete through aiden-chats plus the effect-store deletion reconciliation API. Live work is rejected, as in TS.
3. Port chat-shell-interactions 1:1. Exclude only:
   - the command palette, Inbox and Composio cases (v0.2 or later per section 10);
   - Find in chat ('later': chat-find-bar.test.tsx is a later row);
   - compaction-engine VCC (later);
   - Agent Slider, only if confirmed outside v0.1 in the status-file decision by w1-composer-ui;
   - the browser.
   Everything else is ported, including Command+/ listing every key with the menu bar (menu.rs from wave 1), F6 and arrows, typeahead, Shift-select, bulk delete, the Command-hold hints, workspace order by keyboard and drag, menus and seams, footer row collapse, the long-prompt fold, prompt selection, '@' mentions and ↑ history.
4. Port settings-unification 1:1. Live audio, Skills, Telegram and Bot messaging, Inline visuals (8.2), paid cache warming and model compaction budgets are excluded only where 8.2 or a later milestone places them; check each against 8.1(5). The workspace-paths, theme-tile, chat-width, text-field, page-fit, tab, opens-at-top and search cases are v0.1.
5. accessibility.spec.ts: compare each step's tree against the React tree.json that w1-reference-shots captured for the desktop a11y stories (a11y-chat-window, a11y-settings-providers, a11y-settings-appearance, a11y-delete-dialog) through aiden_rune_test::golden::assert_tree. Close the step gaps: the 'Composer workspace bar' group and chip label are now emitted by features/composer; the model picker popover is v0.1 (8.1(3) list view); Live and browser stay later. Status becomes `ported`.
6. draft-agent-chats: port the 'New chat in…' flows (D26, v0.1) and unreadable-history handling if v0.1; legacy migration stays v0.2. no-workspace-chat: port all 4 cases (skills are v0.2: exclude that case).
7. chat-transition: port the compaction cases now that compaction ships; keep Remote, side questions and race-guard internals excluded with reasons.
8. Also take over the transcript-image-consent e2e file (ported in wave 1) and keep it passing.

VERIFY: `cargo xtask test --profile ci -p aiden-desktop -p aiden-e2e -p aiden-shell-core -p aiden-keymap -p aiden-kernel -p aiden-chats -p aiden-config -p aiden-settings-service`; `cargo xtask test --profile e2e -p aiden-desktop`; smoke.sh; clippy and fmt; `cargo check --workspace --all-targets --locked`; arch-check; the parity check shows none of your rows; parity verify over the ci and e2e JUnit.

**Acceptance:**
- chat-shell-interactions, settings-unification, accessibility, draft-agent-chats, no-workspace-chat and chat-transition rows `ported`; exclusions only for 8.2/section-10/later-row features, each with milestone and reason
- the accessibility gate compares against React reference trees for chat window, Settings Providers, Settings Appearance and the delete dialog
- chat delete works with effect-store reconciliation; the overlay layout is adopted in the app
- ci and e2e profiles, smoke script, clippy, fmt, arch-check, workspace check and parity verify clean

### w2-server: Server: wire revocation, make the router and service rows TS-exact, usage and approvals parity

**Owned paths:** `rust/crates/aiden-remote-server/**`, `rust/crates/aiden-remote-host/**`, `rust/crates/aiden-remote-proto/**`, `rust/crates/aiden-remote-crypto/**`, `rust/crates/aiden-remote-tls/**`, `rust/apps/aiden-server/**`, `rust/parity/fixtures/server/**`, `rust/parity/fixtures/remote-foundation/**`

**Gate entries:** main/services/aiden-remote-revocation.test.ts (remote-host shard, partial: core not reached); main/services/aiden-remote-router.test.ts (partial: step gaps; approval snapshot canAllow and expiry differ from TS); main/services/aiden-remote-service.test.ts (partial: step gaps)

**Instructions:** PROTOCOL: see summary. Ledger rows only via scratchpad/ledger_edit.py.

READ:
- main/services/aiden-remote-revocation.ts and its test, aiden-remote-router.test.ts and aiden-remote-service.test.ts (focus on the v0.1 cases in plan 8.1(6));
- the rows' reasons (ledger_edit.py show);
- rust/crates/aiden-remote-server/tests/parity/{aiden_remote_router.rs, aiden_remote_service.rs}, rust/apps/aiden-server/{README.md, tests/server/remote_service.rs}, rust/crates/aiden-remote-host/src (revocation);
- the wave-1 status entries for orchestration APIs (UsageRecorder, steer) and the effect store.

WORK:
1. Wire revocation into the running server: revoked devices are rejected on every authenticated route and on the SSE stream, as TS does. Add an app-level test in apps/aiden-server/tests that proves the server reaches it. Flip the row.
2. Router 'authenticated chat, model, turn, stream, cancel, and approval routes preserve the contract':
   - make the approval snapshot TS-exact (canAllow and expiry as the TS test asserts) by using a policy or fake that matches TS, not by changing assertions;
   - the PATCH /chats/{id} rename and POST /streams/{id}/inputs steps are v0.2 routes, not in 8.1(6). Keep them unasserted only if the row's reason documents them as v0.2 step gaps and plan 8.3 lists them. Otherwise implement them.
   Then set the row `ported`.
3. Service 'explicit enable serves authenticated API shell over LAN HTTPS': the status().running and persisted enabled:false assertions belong to the desktop Remote toggle (v0.2). Record them in 8.3 via w2-docs-linux (status-file request) and set the row `ported` with the documented step gap. If the headless server can honour status() at no cost, implement it instead.
4. GET /usage serves records the server's own turns write: plug the orchestration UsageRecorder into aiden-limits' usage store in the server's turn path. Approvals route through the same policy as the desktop.
5. Keep contract revision 73 byte-compatible (contract.json fixtures).

VERIFY: `cargo xtask test --profile ci -p aiden-remote-server -p aiden-remote-host -p aiden-server`; clippy and fmt; `cargo check --workspace --all-targets --locked`; arch-check; the parity check shows none of the 3 rows; parity verify.

**Acceptance:**
- aiden-remote-revocation, aiden-remote-router and aiden-remote-service rows `ported`; revocation is reached by the running server (app-level test)
- the approval snapshot matches TS exactly; any remaining step gaps are v0.2 routes documented in the row reason and in plan 8.3
- GET /usage returns usage recorded by server-run turns; contract-revision-73 byte fixtures still pass
- ci profile, clippy, fmt, arch-check and workspace check clean

### w2-goldens-shell: UX parity goldens at 2x against React: shell-view, settings and onboarding, design, the 7 desktop scenes

**Owned paths:** `rust/crates/aiden-shell/**`, `rust/crates/aiden-ui/**`, `rust/crates/aiden-theme/**`, `rust/crates/aiden-icons/**`, `rust/crates/aiden-settings-core/**`, `rust/crates/aiden-rune-test/**`, `rust/features/settings/**`, `rust/features/onboarding/**`, `rust/apps/aiden-sink/**`, `rust/apps/aiden-desktop/src/scenes.rs`, `rust/apps/aiden-desktop/tests/golden/**`, `rust/tools/reference-shots/{run.mjs,vite.config.mjs,lib/**}`, `rust/tools/reference-shots/stories/{shell-view,settings,desktop,design}/**`, `rust/parity/reference/{shell-view,settings,design}/**`, `rust/parity/reference/desktop/** (except a11y/**)`, `rust/parity/fixtures/{shell-view,settings,desktop,design}/**`

**Gate entries:** C / 8.1(8): macOS pixel and rect goldens and React tree goldens pass under RENDER_CONTRACT (2x) for every shell-view, settings (incl. onboarding) and desktop-scene story; design goldens stay green; 8.3: the 'scene goldens render at 1x and compare only to blessed trees' deviation is removed

**Instructions:** PROTOCOL: see summary. Feature-crate source here is yours. w2-desktop-shell-e2e and w2-desktop-providers may request small host or feature changes through the status file: apply them promptly.

READ:
- plan 5.3-5.7 (contract, comparator, masks);
- rust/parity/reference/RENDER_CONTRACT.json;
- rust/tools/reference-shots/stories/inventory.json and the manifests and fixtures from w1-reference-shots;
- aiden-rune-test's wave-1 helpers (mount_golden, assert_story, variant_name, StoryManifest, story_fixture);
- the AppHarness golden mode from w1-desktop-shell;
- the existing goldens: crates/aiden-shell/tests/golden/main.rs (already at RENDER_SCALE), crates/aiden-ui/tests/golden, apps/aiden-sink/tests/golden, features/settings/tests/golden and features/onboarding/tests/golden (rendering at 1x today), apps/aiden-desktop/tests/golden/main.rs (1x, PIXEL_REFERENCE_PENDING lists all 7 scenes).

WORK:
1. Convert every golden test in your crates to the contract (2x, contract base colour, reduced motion, settled) through assert_story, feeding each story the same fixture JSON as the React story. Move each Rust rune-tree.json into the React variant directory names (aiden-<scheme>-14[-WxH]); delete the old light/dark-only directories only after their tests have moved.
2. Compare tree (React tree.json), rects and pixels for every manifest story, light and dark. Where Rune differs from React, fix the Rune view (tokens, spacing, typography, layout) to match React. Never loosen tolerances or widen masks beyond text, squircle corners (plan 5.6) and the documented no-Rune-builder attributes. If a React story is wrong (fixture mismatch or an error state), fix the story and fixture and recapture it with `node rust/tools/reference-shots/run.mjs --shard <s> --story <k>`.
3. Desktop scenes: empty PIXEL_REFERENCE_PENDING. Each scene renders through the AppHarness golden mode with scenes.rs data aligned to the React desktop fixtures, and compares pixels, rects and trees. The composer and transcript regions of these scenes depend on w2-goldens-chat's fixes: coordinate through the status file and rerun once it reports done. The final pass of the full scenes is the orchestrator's post-wave gate, and you record any residual diff with its owner.
4. Design shard: keep its 279 references passing; recapture only if a story harness bug is found.
5. Golden parity is macOS-only in v0.1. On Linux the tree goldens still run (verify with rust/tools/linux/run.sh if time allows).

VERIFY: `cargo xtask test --profile golden -p aiden-shell -p aiden-ui -p aiden-sink -p aiden-feature-settings -p aiden-feature-onboarding -p aiden-desktop`; `cargo xtask test --profile ci` for the same crates; clippy and fmt; `cargo check --workspace --all-targets --locked`; arch-check.

**Acceptance:**
- every shell-view, settings and onboarding story compares tree, rects and pixels at 2x against the React reference, light and dark, within plan 5.6 tolerances, with no new masks or loosened thresholds
- the 7 desktop scenes have React references compared at 2x; PIXEL_REFERENCE_PENDING is empty (any residual diff in chat-owned regions is recorded in the status file for the orchestrator gate)
- rune-tree.json files live under the React variant names; design goldens still pass
- golden and ci profiles, clippy, fmt, arch-check and workspace check clean

### w2-goldens-chat: UX parity goldens at 2x against React: transcript-view, composer-view (incl. approvals), models-ui and providers

**Owned paths:** `rust/features/transcript/**`, `rust/features/composer/**`, `rust/features/approvals/**`, `rust/features/models/**`, `rust/features/providers/**`, `rust/crates/aiden-markdown/**`, `rust/crates/aiden-transcript-core/**`, `rust/crates/aiden-composer-core/**`, `rust/crates/aiden-slash/**`, `rust/tools/reference-shots/stories/{transcript-view,composer-view,models-ui}/**`, `rust/parity/reference/{transcript-view,composer-view,models-ui}/**`, `rust/parity/fixtures/{transcript-view,composer-view,models-ui,transcript-core}/**`

**Gate entries:** C / 8.1(8): macOS pixel and rect goldens and React tree goldens pass under RENDER_CONTRACT (2x) for every transcript-view, composer-view and models-ui story, light and dark; 8.3: the 'feature goldens render at 1x against Rust-blessed trees' deviation is removed for these shards

**Instructions:** PROTOCOL: see summary. Feature-crate source here is yours. w2-desktop-turns and w2-desktop-providers may request small host or feature changes through the status file: apply them promptly. For tool and harness fixes in rust/tools/reference-shots/lib or run.mjs, or in aiden-rune-test, request them from w2-goldens-shell.

READ: plan 5.3-5.7; RENDER_CONTRACT.json; stories/inventory.json and the manifests and fixtures for your shards; aiden-rune-test's assert_story helpers; the existing goldens in features/{transcript,composer,approvals,models,providers}/tests/golden/main.rs (1x today, compared to Rust-blessed rune-tree.json; composer-view and transcript-view use light/dark directories).

WORK:
1. Convert every golden test to the contract (2x, base colour, reduced motion, settled) through assert_story, with the same fixture JSON as the React story. Move rune-tree.json into the React variant names (aiden-<scheme>-14[-WxH]).
2. Compare tree, rects and pixels for every story, including the new wave-1 states: busy Steer/Queue menu, queue editor, footer approvals chip and menu, live tool steps, image consent, Providers key dialog, Advanced with Update model catalogs.
3. Fix Rune views to match React: Markdown and code-block typography and highlighting, reasoning, activity and tool steps, callouts, user-message fold, composer squircle, chips, model popover list, thinking control, Providers page and dialogs. Never loosen tolerances or add masks beyond plan 5.6. Math stays on the 8.3 fallback if no TeX layout passes: record it.
4. If a React story is wrong, fix the story and fixture and recapture with `node rust/tools/reference-shots/run.mjs --shard <s> --story <k>`.
5. When done, write 'done' to the status file so w2-goldens-shell can rerun the desktop scenes.

VERIFY: `cargo xtask test --profile golden -p aiden-feature-transcript -p aiden-feature-composer -p aiden-feature-approvals -p aiden-feature-models -p aiden-feature-providers`; `cargo xtask test --profile ci` for these crates plus aiden-markdown, aiden-transcript-core, aiden-composer-core and aiden-slash; clippy and fmt; `cargo check --workspace --all-targets --locked`; arch-check.

**Acceptance:**
- every transcript-view, composer-view and models-ui story compares tree, rects and pixels at 2x against React, light and dark, within plan 5.6 tolerances, with no loosened thresholds or extra masks
- rune-tree.json files moved under React variant names; the old light/dark directories removed after migration
- golden and ci profiles, clippy, fmt, arch-check and workspace check clean; completion recorded in the status file

### w2-docs-linux: Docs, deviations list, and the Linux container full suite plus parity verify

**Owned paths:** `docs/plans/rust-rune-port-plan.md`, `docs/plans/rust-rune-port/**`, `rust/README.md`, `rust/ARCHITECTURE.md`, `rust/apps/aiden-desktop/README.md`, `rust/apps/aiden-server/README.md`, `rust/tools/linux/**`, `rust/xtask/**`

**Gate entries:** E: full `cargo xtask test --profile ci` and `--profile e2e` plus `cargo xtask parity verify` in the Linux container (tree goldens included); Docs: plan Status section, 8.3 deviations, 7.3 ci gate, READMEs' Known v0.1 gaps match the code

**Instructions:** PROTOCOL: see summary. Every behaviour, platform, command, version, contract, CI or release change updates the docs (AGENTS.md). You consolidate the doc notes other packages leave in the status file.

READ: the status file from both waves; plan Status, 8.1, 8.3 and 9.3; rust/README.md; apps/aiden-desktop/README.md (Known v0.1 gaps); apps/aiden-server/README.md; rust/tools/linux/{Dockerfile, run.sh} from w1-gate-infra.

WORK:
1. Linux:
   - check `df -h /` (≥ 50 GB free, else run the headless subset and report);
   - run `rust/tools/linux/run.sh cargo xtask test --profile ci`, then `--profile e2e`, then `cargo xtask parity verify --junit target/nextest/ci/junit.xml --junit target/nextest/e2e/junit.xml` inside the container (the named volume target, never a new folder under rust/), repeating as wave-2 packages report done;
   - fix container and infra issues yourself (Dockerfile packages, run.sh, xtask runner behaviour on Linux);
   - for crate failures, write a status-file line naming the owning wave-2 package and the failing test;
   - finish with a full `rust/tools/linux/run.sh cargo xtask ci` run, and record its exit code and gate summary in the status file and in your final report.
2. Docs:
   - update the plan Status section (counts from `cargo xtask parity report` and `parity check --milestone v0.1`, what works, what remains);
   - in 8.3, remove the deviations that wave 1 and wave 2 closed (live tool steps, 1x goldens, missing React references, native menu while typing, window-state writes, keyed providers, model catalog refresh, web tools, Steer, compaction, transcript images, usage limits), and add any new documented step gaps (server v0.2 routes, ported-core reasons with 8.2-only consumers);
   - make 7.3 state that `cargo xtask ci` fails while the v0.1 gate fails;
   - update the READMEs' 'Known v0.1 gaps', the Linux instructions and the desktop module layout.
   Keep docs factual against the code: verify each claim with grep or tests.
3. Do not edit crates other than xtask. If xtask needs a fix, keep the gate-failure behaviour and its tests intact.

VERIFY: `cargo xtask test --profile ci -p aiden-xtask`; the Linux runs above with exit codes recorded; `cargo xtask parity report --markdown` numbers match the plan Status text; the markdown renders (no broken relative links: check with grep that linked files exist).

**Acceptance:**
- the Linux container runs the full ci and e2e profiles and parity verify; results and exit codes recorded, failures attributed to owners in the status file
- plan Status, 7.3, 8.3 and the READMEs reflect the code after wave 2 (closed deviations removed; remaining ones listed with reasons)
- the named docker volume is used for the Linux target; no new folder under rust/; aiden-xtask tests pass

