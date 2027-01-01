# Rust Performance Budgets & Opt-In `manual` Profile

This document defines the Rust workspace's performance suites, how they map to the TypeScript/Electron baselines, how to run them outside CI via the opt-in `manual` profile, and what the current headless harnesses do and do not measure.

## Architecture: Opt-In `manual` Profile (Non-Breaking with Parity Verify)

### Why ledger-referenced perf files stay in CI

In the TypeScript baseline (`package.json`):
- `renderer/lib/slash-command-performance.test.ts` runs in CI (`npm test` -> `test:slash-commands`).
- `main/services/memory-store.perf.test.ts`, `main/services/create-images/run-ledger.perf.test.ts`, and `scripts/harness-transcript-performance.mjs` are excluded from `npm test` and run manually.

In the Rust workspace, `cargo xtask ci` runs `cargo xtask parity verify` over **only** the `ci` and `e2e` JUnit XML outputs (`target/nextest/ci/junit.xml` and `target/nextest/e2e/junit.xml`). Every `/// ts:` test listed in a ledger-backed `entry.rust` file (`rust/crates/aiden-memory/tests/perf.rs` and `rust/crates/aiden-create-images/tests/parity/run_ledger_perf.rs`) must appear and pass in `ci`/`e2e` JUnit; moving those ledger-listed files exclusively into `manual` without modifying the ledger or `parity verify` would cause `verify-missing` failures in `cargo xtask ci`.

To give Rust a real opt-in performance profile **without** breaking the 2,025-entry parity ledger or `parity verify`:

1. **Dedicated `manual` test binaries (`test = false`):** Each crate with opt-in performance budgets declares a `[[test]]` target named `manual` with `test = false` (matching the existing `aiden-voice-native` manual binary pattern):
   - `rust/crates/aiden-memory/tests/manual/main.rs`
   - `rust/crates/aiden-create-images/tests/manual/main.rs`
   - `rust/features/transcript/tests/manual/main.rs`
   None of these files carry `//! port-of:` or `/// ts:` markers, so `parity check --strict` and `parity verify` treat them as Rust-only opt-in suites.
2. **Excluded from CI and default `cargo test`:**
   - `test = false` excludes `manual` from plain `cargo test` and from `cargo xtask test --profile ci` / `--profile default` / `--profile golden` / `--profile e2e`.
   - `cargo xtask test --profile manual` selects **only** targets named `manual` (both under `cargo-nextest` via `default-filter = "binary(manual)"` in `rust/.config/nextest.toml`, and under the `cargo test` fallback in `rust/xtask/src/runner.rs` via `selection("manual", pkg)`).
3. **Serialized execution (`retries = 0`, single-threaded):**
   - `rust/.config/nextest.toml` pins `[profile.manual]` to `retries = 0`, writes `target/nextest/manual/junit.xml`, and puts `binary(manual)` in `test-group = "serial"`.
   - `rust/xtask/src/runner.rs` (`libtest_args("manual")`) passes `--test-threads=1` to libtest in the `cargo test` fallback so concurrent test threads do not skew latency measurements.
4. **CI-resident parity files stay conservative:**
   - `rust/crates/aiden-memory/tests/perf.rs` (ex-sync budgets, resilient to disk sync jitter) and `rust/crates/aiden-create-images/tests/parity/run_ledger_perf.rs` (10 s debug/CI guard) remain in `ci` to satisfy `parity verify`.
   - `rust/features/composer/tests/parity/slash_command_performance.rs` remains in `ci`, matching TS (`test:slash-commands`).

---

## How to Run

All commands run from `rust/` with `--locked` and the default `rust/target` directory. Run one Cargo command at a time on an otherwise quiet machine for comparable timings.

### Opt-in `manual` profile via `xtask` (debug build, writes `target/nextest/manual/junit.xml`)

```bash
cd rust
cargo xtask test --profile manual -p aiden-memory -p aiden-create-images -p aiden-feature-transcript
```

Run a single crate:

```bash
cd rust
cargo xtask test --profile manual -p aiden-memory
cargo xtask test --profile manual -p aiden-create-images
cargo xtask test --profile manual -p aiden-feature-transcript
```

> **Note on `cargo-nextest`:** When `cargo-nextest` is not installed on the host, `cargo xtask test` automatically falls back to `cargo test --locked -p <crate> --test manual -- --test-threads=1` and still writes JUnit XML to `rust/target/nextest/manual/junit.xml`.

### Release / optimized timings (`--release`, prints structured `[perf:*]` lines)

```bash
cd rust
cargo test --locked --release -p aiden-memory --test manual -- --test-threads=1 --nocapture
cargo test --locked --release -p aiden-create-images --test manual -- --test-threads=1 --nocapture
cargo test --locked --release -p aiden-feature-transcript --test manual -- --test-threads=1 --nocapture
```

### CI-resident slash-command latency check

```bash
cd rust
cargo test --locked -p aiden-feature-composer --test parity slash_command_performance -- --nocapture
```

---

## Performance Budgets: TypeScript vs Rust

| Suite | TS Reference & Budget | Rust Target & Profile | Rust Budget & Method |
| --- | --- | --- | --- |
| **Memory store: `deleteSourceChat`** | `main/services/memory-store.perf.test.ts` (manual): `< 2.0 ms` ex-sync median over 4,000-doc workspace | `aiden-memory` `tests/manual/main.rs` (`manual`); `tests/perf.rs` (`ci` parity) | **`< 2.0 ms` ex-sync median** (exact TS budget): 2 warm-up + 15 measured samples, subtracting paired SQLite WAL `FULL - NORMAL` sync-probe median |
| **Memory store: 1-msg incremental append** | `main/services/memory-store.perf.test.ts` (manual): `< 5.0 ms` ex-sync median (1,000-msg active chat + 4,000-doc workspace) | `aiden-memory` `tests/manual/main.rs` (`manual`); `tests/perf.rs` (`ci` parity) | **`< 5.0 ms` ex-sync median** (exact TS budget): 2 warm-up + 15 measured samples, subtracting paired WAL `FULL - NORMAL` sync-probe median |
| **Create-images: 500-node run ledger** | `main/services/create-images/run-ledger.perf.test.ts` (manual): `< 1,000 ms` inside `HookedLedger` | `aiden-create-images` `tests/manual/main.rs` (`manual`); `tests/parity/run_ledger_perf.rs` (`ci`, 10 s guard) | **`< 1,000 ms` median** (exact TS budget): 1 warm-up + median of 3 measured 500-node runs (1 Prompt, 4 Generate, 495 Output) |
| **Create-images: 500 attempts claim + finish** | `main/services/create-images/run-ledger.perf.test.ts` (manual): `< 1,000 ms` | `aiden-create-images` `tests/manual/main.rs` (`manual`); `tests/parity/run_ledger_perf.rs` (`ci`, 10 s guard) | **`< 1,000 ms` median** (exact TS budget): 1 warm-up + median of 3 measured 500-attempt claim+finish runs |
| **Transcript: 50 / 500 / 2,000-msg cold & warm open** | `scripts/harness-transcript-performance.mjs` (manual, Electron CDP): records `coldOpenMs`, `warmOpenMs`, `domNodes` | `aiden-feature-transcript` `tests/manual/main.rs` (`manual`) | **Debug:** `< 150 / 250 / 500 ms` (cold & warm); **Release:** `< 50 / 100 / 200 ms`; plus **O(1) virtualization guard** (`elements_500 <= 2 * elements_50`, `elements_2000 <= 2 * elements_50`) |
| **Transcript: 400-delta live stream (500-msg base)** | `scripts/harness-transcript-performance.mjs` (manual, Electron CDP): 400 deltas, `firstDeltaVisibleMs`, frame timing, idle wakeups, RSS | `aiden-feature-transcript` `tests/manual/main.rs` (`manual`) | **Debug:** first visible `< 1,000 ms`, per-delta p95 `< 40 ms`; **Release:** first visible `< 400 ms`, per-delta p95 `< 16 ms`; **0 idle wakeups** after settle; logs RSS (`ps -o rss=`) |
| **Slash command palette (max catalog)** | `renderer/lib/slash-command-performance.test.ts` (CI): p95 `< 100 ms` over 70 queries | `aiden-feature-composer` `tests/parity/slash_command_performance.rs` (`ci`) | **`p95 < 100 ms`** over 70 queries (exact TS budget, stays in CI) |

---

## Measured Results (Reference Machine: macOS Apple Silicon, local worktree)

Measurements captured serially (`--test-threads=1`) on the host machine (note: `cargo-nextest` is not installed on this host, so `cargo xtask test --profile manual` ran via the serialized `cargo test` fallback).

| Suite / Scenario | Profile | Measured | Budget | Status |
| --- | --- | --- | --- | --- |
| `aiden-memory` `delete_source_chat` (ex-sync median) | Debug | `0.325 ms` (raw median `0.377 ms`, p95 `1.023 ms`, wal_sync `0.053 ms`) | `< 2.0 ms` | PASS |
| `aiden-memory` `delete_source_chat` (ex-sync median) | Release | `0.283 ms` (raw median `0.331 ms`, p95 `1.076 ms`, wal_sync `0.048 ms`) | `< 2.0 ms` | PASS |
| `aiden-memory` `incremental_append` (ex-sync median) | Debug | `1.970 ms` (raw median `2.021 ms`, p95 `3.268 ms`, wal_sync `0.051 ms`) | `< 5.0 ms` | PASS |
| `aiden-memory` `incremental_append` (ex-sync median) | Release | `0.936 ms` (raw median `0.989 ms`, p95 `2.219 ms`, wal_sync `0.053 ms`) | `< 5.0 ms` | PASS |
| `aiden-create-images` `500_node_run_ledger` (median / max) | Debug | `31.24 ms` / `31.81 ms` | `< 1,000 ms` | PASS |
| `aiden-create-images` `500_node_run_ledger` (median / max) | Release | `10.55 ms` / `11.15 ms` | `< 1,000 ms` | PASS |
| `aiden-create-images` `500_attempts_claim_finish` (median / max) | Debug | `45.49 ms` / `47.93 ms` | `< 1,000 ms` | PASS |
| `aiden-create-images` `500_attempts_claim_finish` (median / max) | Release | `44.60 ms` / `57.82 ms` | `< 1,000 ms` | PASS |
| `aiden-feature-transcript` `open count=50` (cold / warm) | Debug | `12.80 ms` / `3.68 ms` (`676/676` elements, RSS `37,888 KiB`) | `< 150 ms` | PASS |
| `aiden-feature-transcript` `open count=50` (cold / warm) | Release | `7.53 ms` / `2.24 ms` (`676/676` elements, RSS `31,696 KiB`) | `< 50 ms` | PASS |
| `aiden-feature-transcript` `open count=500` (cold / warm) | Debug | `13.73 ms` / `4.34 ms` (`676/676` elements, RSS `41,488 KiB`) | `< 250 ms` | PASS |
| `aiden-feature-transcript` `open count=500` (cold / warm) | Release | `7.58 ms` / `2.71 ms` (`676/676` elements, RSS `34,144 KiB`) | `< 100 ms` | PASS |
| `aiden-feature-transcript` `open count=2000` (cold / warm) | Debug | `18.30 ms` / `6.47 ms` (`676/676` elements, RSS `48,752 KiB`) | `< 500 ms` | PASS |
| `aiden-feature-transcript` `open count=2000` (cold / warm) | Release | `9.54 ms` / `3.21 ms` (`676/676` elements, RSS `41,056 KiB`) | `< 200 ms` | PASS |
| `aiden-feature-transcript` `stream_400_deltas` (500-msg base) | Debug | first visible `329.77 ms`, median `4.58 ms`, p95 `5.74 ms`, total `1,966.14 ms`, 0 idle wakeups, RSS `50,368 KiB` | first `< 1,000 ms`, p95 `< 40 ms` | PASS |
| `aiden-feature-transcript` `stream_400_deltas` (500-msg base) | Release | first visible `146.58 ms`, median `1.78 ms`, p95 `2.15 ms`, total `775.02 ms`, 0 idle wakeups, RSS `44,720 KiB` | first `< 400 ms`, p95 `< 16 ms` | PASS |
| `aiden-feature-transcript` `find_in_2000_messages_while_a_reply_streams` (2026-12-31) | Debug | new query over 2,000 messages `59`–`67 ms`; each streamed word with Find open `5.5 ms` (`3.3 ms` at the 1,000-match limit), before `48`–`49 ms` | no budget: a word costs a tenth of a new query | — |
| `aiden-feature-composer` `slash_command_performance` (70 queries) | Debug (CI) | `2/2` passed in `1.85 s` total (`p95 < 100 ms` enforced) | `p95 < 100 ms` | PASS |

---

## Limitations & What These Harnesses Do Not Cover

1. **No GPU / window compositor rasterization:** `aiden-feature-transcript/tests/manual/main.rs` runs `aiden_feature_transcript::{view, sync}` inside `aiden_rune_test::Harness` (headless CPU layout, markdown shaping, virtualization, and scroll/stream state). Unlike `scripts/harness-transcript-performance.mjs` (which drives live Electron over CDP), it does **not** measure Metal/Vulkan/WGPU glyph upload, display-link present latency, IPC serialization across processes, or real compositor frame drops.
2. **Synthetic fixtures only:** All suites use deterministic synthetic messages, workflows, and SQLite stores under temporary directories — zero network calls, zero real user profiles, and no external assets or embedded HTML visual iframes.
3. **Host I/O & concurrent-load sensitivity:** Although `aiden-memory` subtracts paired WAL `FULL - NORMAL` fsync probe latency and all `manual` targets run serially (`--test-threads=1`), heavy concurrent disk or CPU load on the same host can still inflate wall-clock numbers.
4. **Debug vs Release builds:** `cargo xtask test --profile manual` compiles the default debug profile. Use `--release` when comparing absolute CPU timings against production binaries or profiling markdown/layout regressions.
5. **Profiles since Wave 1 (W1-1):** the default `dev` profile builds dependencies at `-O2` with `codegen-units = 32` and `debug = false` (never `-O1`, which miscompiles on `rustc 1.99.1` AArch64), workspace crates with `debug = "line-tables-only"`, and build scripts/proc-macros at `-O0`. Two new release-line profiles are available: `--profile release-thin` (`inherits = "release"`, thin LTO, 16 CGUs) for faster links, and `--profile perf` (`inherits = "release-quick"`, `debug = 1`) for profiler symbolication. Neither has been built for `aiden-desktop` yet; `--profile release-quick` has (see [Release measurements](#release-measurements-2026-12-22-release-quick)). Wave 0 baselines were captured before the profile change.
5. **Memory telemetry scope:** `rss_kib` in `aiden-feature-transcript` reads process-wide `ps -o rss=` on Unix (reporting `0` on non-Unix) and is informational telemetry rather than a hard threshold because allocator arena retention varies across platforms and test order.

---

## Wave 0 Baseline (2026-12-20, pre-Wave-1 performance changes)

Captured serially on the host (Apple Silicon macOS, pinned `cargo/rustc 1.99.1` via
`PATH="$HOME/.cargo/bin:$PATH"`, default `rust/target`, no concurrent cargo jobs); baseline includes
only the opt-in harnesses/smoke/size_of locks/static guardrails, before the dev-profile, Pal-cache,
blur-removal, SQLite PRAGMA, or Wave 2 changes. Only the debug profile was built (disk headroom was
~21 GiB; `--release`/`release-thin` builds are deferred to a quiescent release-capable window).
These are informational baselines, not PR CI gates.

### Transcript manual suite (`CARGO_INCREMENTAL=0 cargo test --locked -p aiden-feature-transcript --test manual -- --test-threads=1 --nocapture`, debug)

| Scenario | Measured (debug) | Notes |
| --- | --- | --- |
| Open 50 / 500 / 2,000 msgs (cold / warm) | `10.78 / 3.54 ms`, `12.43 / 3.95 ms`, `17.03 / 6.37 ms` | `676/676` elements; RSS `64,880 KiB` at 2,000 |
| Stream 400 deltas (500-msg base) | first visible `308.02 ms`, median `4.29 ms`, p95 `5.39 ms`, total `1,842.28 ms` | `0` idle wakeups; RSS `65,024 KiB` |
| Code-heavy 12,157 B reply, 400 deltas | early (`0..100`) p50 `3.46 ms` / p95 `4.40 ms`; late (`300..400`) p50 `4.48 ms` / p95 `4.95 ms`; p95 slope `1.13×`; first visible `38.82 ms`, first code delta `138`, 3/4 code blocks at end; total `1,607.35 ms` | RevealGate delays first fenced block until delta 138; 4/4 at settle |
| Resize storm (500 msgs, 125 expanded 5-step tool groups, 80 resizes) | capped: bottom median `2.83 ms` / p95 `3.66 ms`, navigated `2.16 / 2.85 ms` (`elements 820/820/820`, `607/578/607`); full width: bottom `3.64 / 4.44 ms`, navigated `2.89 / 3.44 ms` | Full-width prose actually re-wraps `1063/743/1223/640`; capped stays `640` |

### Desktop manual suite (`CARGO_INCREMENTAL=0 cargo test --locked -p aiden-desktop --test manual -- --test-threads=1 --nocapture`, debug)

| Scenario | 0 worktrees (median) | 300 worktrees (median) | Notes |
| --- | --- | --- | --- |
| Chat switch 50 / 500 / 2,000 msgs | `61.47 / 162.35 / 331.28 ms` | `1,185.49 / 1,252.43 / 1,467.52 ms` | 300 worktrees add ~`1.1 s` to every switch; each switch re-reads/parses chat JSON (`app.rs:3304`) |
| 20 `chat.next` events | held (1 press + 19 repeats): `170.72 ms` total, `1` navigation, median `5.30 ms`; 20 fresh taps: `1,400.46 ms`, `20` navigations, median `71.03 ms` | held: `1,296.86 ms`, `1` navigation, repeat max `1,194.26 ms`; taps: `23,868.51 ms`, `20` navigations, median `1,191.27 ms` | Held repeats are currently dropped (`ChatNext` `allow_repeat: None`), so a held key navigates once; fresh taps show full cost |
| `⌘K` open | median `34.04 ms`, p95 `47.83 ms` | median `74.19 ms`, p95 `104.89 ms` | `frames_max=1`, 500 chats |
| `⌘K` query typing | median `24.35 ms`, p95 `25.19 ms` | median `43.76 ms`, p95 `46.07 ms` | options `5/3/1` |
| Settings search key / query | key median `10.39 ms` p95 `11.45 ms`; query median `71.48 ms` p95 `110.71 ms` | key median `10.69 ms` p95 `12.81 ms`; query median `75.20 ms` p95 `119.67 ms` | 19 nav rows unfiltered, filtered min 1 |

### Memory / launch / binary baseline (`RUNS=1 LIVE_FRAMES=60 rust/tools/perf-baseline.sh rust/target/debug/aiden-desktop`)

- Binary (debug): `800,280,752` B; `__TEXT,__text` `236,757,244` B; `__TEXT,__eh_frame` `54,843,436` B;
  `LC_DYLD_INFO_ONLY`, `minos=11.0` (pre-macOS-13 deployment target).
- Offscreen scene `chat-history` (`light`, 4 frames): `/usr/bin/time -l` max RSS `256,262,144` B,
  peak footprint `149,456,048` B; live-sampled `footprint` (60 frames) peak `149,472,432` B; `vmmap`
  physical footprint `46.9 MiB` peak. **Caveat:** this is `render_runtime_to_offscreen` — there is no
  live `CAMetalLayer`, `effect_warm`, or window surface, so it cannot prove the Q1 persistent-blur
  AGX blit-slab delta; live-window measurement remains unavailable under the no-host-window policy.
  The `chat-history` scene seeds only 2 short messages, so this is a launch/footprint baseline, not
  a steady-state multi-chat live-window memory measurement.

---

## Wave 2 & Wave 3 Results (2026-12-21, debug unless noted)

Measurements below were captured on the shared host while other workers compiled, so they are
indicative (debug profile) rather than quiescent Release gates.

### Wave 2 (rendering, navigation, shell isolation)

| Task | Result | Notes |
| --- | --- | --- |
| W2-1 (re-scoped) | Reveal-gate samples `100 → 5`; code-heavy stream total `~1,386 → ~1,257 ms` (`-9%`); late-stream p95 `4.48–4.68 → 3.76–3.90 ms` (`-17%`); late/early p95 slope `~1.27× → ~1.08×` | `stream_prefix` split dropped after profiling: rune-kit `15041b21` already grows parses from the last block and memoizes settled blocks, and `render/code.rs:334-337` ties word-reveal/selection to `NodeId`; the un-cached `StreamingRevealParser` reveal gate was fixed instead (bounded LRU pool of 4, append-proof only, exact fresh-parse fallback) |
| W2-2 | Heavy-code streaming `971 ms` total (vs `1,601 ms` Wave 0, `~1,250 ms` after W2-1); resize medians `1.4–2.8 ms` (vs `2.1–3.6 ms` Wave 0) | `.whole_rows()`, `.virtual_rows_version`, `.virtual_rows_append_only()`, per-row `rune::memo` with complete per-row stamp; lib 19/19, parity 333/333; transcript golden suite remains pre-existing report-only drift (identical at HEAD swap) |
| W2-3 | Held-key repeats coalesce to one final route flush; 300-worktree lookups O(1) via `workspaces_by_id`/`managed_worktree_ids` | Manual `aiden-desktop` bench was not re-run (disk floor); Wave 0 baseline remains `1185–1468 ms` warm switch at 300 worktrees (debug). Release `<15 ms` target remains informational/unmeasured |
| W2-4 | `rune::memo::region_warnings()` empty across e2e; 0 sidebar/top-bar rebuilds during typing/streaming; Remote Access / Inbox clock ticks no longer invalidate stamp | `shell_regions` e2e 1/1, `inbox_sidebar` 8/8; separate pre-existing `composer_dictation::up_cannot_abandon_capture` race (`focusable` vs `busy(true)`) |
| W2-5 | 1,801-line patch parse+state `0.79–0.98 ms` dev; scroll-to-end 40 wheels + 60 frames `371.5–465.5 ms`; `55` rows mounted | Release `<20 ms` end-to-end not verified; unmodified hunk gaps cannot expand until `aiden-git` supplies full-context patches/blob text (follow-up) |

### Wave 3 (UX) notes

- W3-1/2/3/4/5 landing: settings row search/reveal, `⌘K` modes/snippets/focus origin, update toast/pill and local What's New, recovery cards/F6/hold, hover preview/type-to-compose/GenUI polish.
- `⌘K` debug timing after W3-2 fix (median): per key `27.8–28.0 ms` at 0 worktrees (`W0-1`: `24.4 ms`), `47.2–48.3 ms` at 300 worktrees (`W0-1`: `43.8 ms`); open `~5–8 ms` slower than `W0-1`. Short profile attributed only a few percent to palette code; app-wide polling/frame work dominates. Release `<16 ms` p95 target remains unmeasured (Owner Q5 informational).
- Expected golden diff: `settings_search_result` (query `"theme"`) now lists matching Theme rows; parity references were left untouched (settings golden suite was already report-only failing). Known pre-existing unrelated failures: `accessibility::core_surfaces` (extra Profile button), `peers_end_to_end::lan_discovery` (`"Connect"` vs `"Connect to <computer>"`), `aiden-shell --test golden` 2/14 pixel differences.
- Deferred for disk/quiescent window: full workspace `cargo xtask ci`/`e2e`/`clippy`, cold A/B profile comparison, `release-thin`/`perf` smoke builds, and Release timings for Wave 1–3 targets.

---

## Wave 4 & Wave 5 Results (2026-12-21, debug unless noted)

### Wave 4 (memory, platform, architecture)

| Task | Result | Notes |
| --- | --- | --- |
| W4-1 (Linux sandbox, tab residency, throttling, diagnostics) | Linux probe compiled/clippy-clean for `x86_64-unknown-linux-gnu` only; tab tiers Active→Hidden 60 s→Frozen 120 s→Hibernated 15 min with 17 blockers; desktop browser/bot/design/environment e2e 146/146 on rebuilt release sidecar | Linux kernel probe NOT run (Docker unavailable); memory saving unmeasured; 3 MiB/tab diagnostics with credential redaction |
| W4-2 (terminal packed cells, handoff, detach) | Debug flood: scrollback memory `~82 → ~27 MB` (`-67%`, target ≥40%); app wakes for 500k printed lines `850–884 → 27–34`; parse 4×100k log lines `3.4–4.9 → 1.6–1.8 s`; 1,500 random streams / 404,847 rows identical | `Cell <= 8`, `RenderedCell <= 16`, `CellStyle <= 9`, `CellColor <= 4`, `BgSpan <= 8`, `ScreenLine <= 32`; mouse-move 16 ms cap implemented/tested but unwired (PTY mouse reporting not yet ported); idle-detach savings unmeasured |
| W4-3 (`bg_drop`, `ImageBudget`, memory breakdown, warmth) | Shared image ceilings 16/2/2 MiB, 480/320 pt gallery caps, bomb/header-first validation, SHA-256 `data:` keys; MCP/ACP warmth 20 s / 45 s cold / 10 min idle / 15 s→960 s backoff; targeted tests + e2e create_images/environment_devices_stream 15/15+2/2 | `bg_drop` reuses Tokio blocking pool; `memory_breakdown` closed `&'static str` keys only, export-only; GPU residency ledger added in Wave 5B |
| W4-4 (macOS 13 target, SQLite flags, release gates, reclaim) | `MACOSX_DEPLOYMENT_TARGET=13.0`, audited `LIBSQLITE3_FLAGS` keep FTS5/JSON1; memory 86/86 incl. FTS5; packaging 11/11 incl. mandatory unwind/otool/config gate test; desktop memory_reclaim/window_state 5/5; 3 pre-existing clippy errors in untouched `aiden-server` test | `mimalloc`/Linux RssAnon and full `--release` packaging measurement deferred (Cargo.lock frozen; see linux_alloc spec); three W1-5b private stores documented follow-up |
| W4-5 (kernel slots/overlays/lifecycle, `&dyn *Host`) | `struct App` fields `131 → 121`, `app.rs 5130 → 5054` (baseline lowered); ~330 helpers converted; kernel 12+5+doctest, desktop lib 388/388, e2e 1012/1017 (all failures also on old pin) | No measurable rebuild gain (`CARGO_INCREMENTAL=0`: 287 s vs 286–287 s; rlib `-0.6%`); update state/reveal/overlays conversions partial; full e2e no single green run (launch-method/stack issues documented) |

### Wave 5 (isolated branch `wave5-rune-pin-spike`: `487a4eaf95`, `925293ef10`)

Rune pin `15041b21` → `4742921e0157d2570791a668f265fe8e48da3707`; 8 `[patch.crates-io]` overrides removed; `Cargo.lock` 804→624 packages (Rune-only changes; +14 for `rune-mermaid` in 5B).

- **Stage 5A:** workspace checks + targeted suites pass with no failure unique to the new pin; desktop lib 388/388, parity 261/261, e2e 1012/1017 (5 failures also fail on old pin, 1 flaky on both), `smoke.sh` 16 snaps + 3 replays + `--unwind-check` (re-verified after 5B: pass), static gates parity 2025/0/0 / arch 0 / hygiene 0 errors / rules pass. Transcript `release-quick` old→new: stream 400 deltas median `1.16 → 0.68 ms`, code-heavy p95 `1.82 → 1.04 ms`, full-width resize p95 `2.45 → 1.06 ms`, warm open 500/2,000 `2.57/3.51 → 2.03/3.08 ms`, process memory +5–11%. (0–300 worktree full-app suite debug 5A: Cmd+K 38.8/73.4→32.8/44.9 ms; 2,000-msg switch 318→483 ms regression.)
- **Stage 5B:** chat file-stamp model cache; debug no-worktree chat switch 50/500/2,000 msgs `68→48 / 171→80 / 511→185 ms` (old pin 318 ms at 2,000; 5A 483 ms); row-height recall with Rune default overscan restored (explicit `.virtual_overscan(0.75,0.25)` removed after review; no measured gain); terminal/live-wave/jump-pill `RetainedRegion` islands (terminal per-line frame debug `11.3–12.9 → 4.1–5.6 ms`); `SyntaxSessionPool` + 12 B `PackedSpan` shared with git review; native GPU Mermaid diagrams + spring-zoom lightbox; OS system contrast/increased-contrast + software-tier shadow/fade skipping + icon rotation; hidden env-only Windfoil selector; schema v2 export-only GPU residency ledger. Targeted UI/shell/settings/desktop/e2e suites passed per reports.
- **Open gates:** after `IMPL-OPUS-I` (`17.7 ms` 0-wt / `26.2 ms` 300-wt) and `IMPL-NEON-2` (`release-quick`, load `12.4→10.1`), warm 500-message `switch_to` median is `15.8 / 14.4 ms` (`min 8.4 / 8.8 ms`) at 0 worktrees against `<5 ms` and `21.5 / 22.4 ms` (`min 9.9 / 9.9 ms`) at 300 worktrees against `<15 ms`, while `chat.next` held/taps at 300 worktrees now meet `<15 ms` (`9.2 / 9.1 ms` held, `13.3 / 13.1 ms` taps; 300-worktree overhead is down from `+365 ms` to `~+1 ms` on `chat.next` held and `+1.1–1.5 ms` on `switch_to` `min`); `⌘K` open (`7.2–9.6 ms` p95) and typing (`4.7–5.6 ms` p95) pass `<16 ms`; story goldens are recaptured but still red on both platforms; the Linux container pass has open failures (both in [tests.md §3.6.2](../docs/plans/rust-rune-port/tests.md)); no live-window GPU, fast-fling or fat-LTO `release` measurement of the full app; owner decision on the stale `Aiden Agent Dev/bots/runtime.lock` from the disclosed accidental real-app run.

---

## Release measurements (2026-12-22, `release-quick`)

Apple M1 Max, 64 GB, macOS 27.0, AC power, `rustc 1.99.1`, commit `29ecc21cda` plus uncommitted test,
lint and Linux-only changes. Nothing was compiling. The host was not otherwise idle: OrbStack and
desktop apps were open, and the first run started while the build's load average was still falling.
Every suite ran twice; the two values are run 1 / run 2. `release-quick` has no LTO and 16 codegen
units, so it is optimised but is **not** the shipped `release` profile (fat LTO, 1 unit).

```bash
cd rust
cargo build --locked --profile release-quick -p aiden-desktop
RUNS=5 tools/perf-baseline.sh target/release-quick/aiden-desktop
cargo test --locked --profile release-quick -p aiden-desktop --test manual -- --test-threads=1 --nocapture
cargo test --locked --profile release-quick -p aiden-feature-transcript -p aiden-memory -p aiden-create-images --test manual -- --test-threads=1 --nocapture
```

### Full app (`aiden-desktop` manual suite, headless)

| Scenario | 0 worktrees, median (p95) | 300 worktrees, median (p95) |
| --- | --- | --- |
| Warm switch, 50 messages | `25.0 / 24.3 ms` (`28.5 / 26.0`) | `390 / 394 ms` (`394 / 405`) |
| Warm switch, 500 messages | `33.9 / 33.9 ms` (`35.6 / 35.6`) | `400 / 400 ms` (`403 / 405`) |
| Warm switch, 2,000 messages | `55.2 / 56.3 ms` (`58.3 / 61.4`) | `420 / 427 ms` (`429 / 431`) |
| `chat.next`, held (20 events) | `13.8 / 14.0 ms` (`24.0 / 23.5`) | `238 / 239 ms` (`397 / 392`) |
| `chat.next`, 20 taps | `27.0 / 25.1 ms` (`28.1 / 27.7`) | `394 / 396 ms` (`400 / 400`) |
| `⌘K` open, 500 chats | `13.8 / 13.3 ms` (`17.2 / 17.1`) | `21.0 / 20.6 ms` (`27.4 / 27.2`) |
| `⌘K` typing, per key | `10.2 / 9.4 ms` (`11.5 / 10.6`) | `12.3 / 13.3 ms` (`14.4 / 14.1`) |
| Settings search, per key | `5.8 / 6.2 ms` (`8.8 / 8.5`) | `5.8 / 5.5 ms` (`8.2 / 8.2`) |

Against the plan's informational targets:

- Warm switch of a 500-message chat `<5 ms`: **missed** (`33.9 ms`).
- Switch with 300 worktrees `<15 ms`: **missed** (about `400 ms`). Cost barely changes with message
  count, so it comes from the worktrees, not the transcript.
- `⌘K` `<16 ms` p95: **met for typing** (up to `14.4 ms`), **missed for opening** (`17 ms`, `27 ms` with
  300 worktrees).
- All 20 held-key events navigated in this harness, which lets each event settle; it does not show
  how repeats coalesce when they arrive faster than a frame.

### Transcript, memory and image suites

| Scenario | Run 1 / run 2 | Budget |
| --- | --- | --- |
| Open 50 messages, cold; warm | `5.9 / 6.2 ms`; `1.6 / 2.4 ms` | `< 50 ms` |
| Open 500 messages, cold; warm | `6.9 / 7.1 ms`; `1.9 / 2.4 ms` | `< 100 ms` |
| Open 2,000 messages, cold; warm | `8.6 / 9.2 ms`; `3.5 / 3.5 ms` | `< 200 ms` |
| Stream 400 deltas: median; p95; first visible | `0.77 / 0.80 ms`; `1.09 / 1.11 ms`; `51 / 47 ms` | p95 `< 16 ms`, first `< 400 ms` |
| Code-heavy stream: overall p95; late/early slope | `1.33 / 1.39 ms`; `0.98× / 0.95×` | — |
| Resize, full width, scrolled up: median; p95 | `1.35 / 1.35 ms`; `1.78 / 1.82 ms` | — |
| Memory `delete_source_chat` (ex-sync) | `0.26 / 0.30 ms` | `< 2 ms` |
| Memory `incremental_append` (ex-sync) | `0.82 / 0.83 ms` | `< 5 ms` |
| Image ledger: 500 nodes; 500 attempts | `10.4 / 9.9 ms`; `35.9 / 36.5 ms` | `< 1,000 ms` |

### Launch, memory and size (`perf-baseline.sh`, offscreen `chat-history`, 5 runs)

- Wall time `0.55–0.65 s`; max RSS `222.0–222.3 MB`; peak footprint `144.6–146.3 MB`.
- Binary `350,035,088` B, `__TEXT,__text` `192,936,060` B, `__TEXT,__eh_frame` `25,213,660` B, `minos=13.0`.
- The live-sampled pass is unusable: the process ended after one sample (`5.7 MB`), so only the
  `time -l` peaks above count.

### Not measured

- The shipped `release` profile, and `release-thin` or `perf`, for the full app.
- A real window: Metal layer and compositor memory, present latency, dropped frames.
- Linux timings. The container is arm64 with software Vulkan and is only used for tests.
- Any Electron comparison on the same fixtures.

## Release measurements after the switch and `⌘K` work (2026-12-22, `release-quick`)

Same machine, profile, suite and sample counts as the section above, with IMPL-OPUS-I's changes. One
quiet run (load average 5.7 at the start and the end, nothing compiling); the "before" column is the
range of the two runs above. Runs on a busy host are
in the task report and are not used here.

| Scenario, median (p95) | Before | 0 worktrees | Before | 300 worktrees |
| --- | --- | --- | --- | --- |
| Warm switch, 50 messages | `24–25 ms` | `17.4 ms` (`21.8`) | `390–394 ms` | `23.8 ms` (`31.3`) |
| Warm switch, 500 messages | `33.9 ms` | `17.7 ms` (`24.9`) | `400 ms` | `26.2 ms` (`35.5`) |
| Warm switch, 2,000 messages | `55–56 ms` | `25.3 ms` (`27.2`) | `420–427 ms` | `31.8 ms` (`33.1`) |
| `chat.next`, held | `14 ms` | `10.7 ms` (`17.4`) | `238 ms` | `15.3 ms` (`24.5`) |
| `chat.next`, 20 taps | `25–27 ms` | `18.3 ms` (`21.9`) | `395 ms` | `25.4 ms` (`28.0`) |
| `⌘K` open, 500 chats | `13–14 ms` (`17`) | `7.6 ms` (`10.0`) | `21 ms` (`27`) | `9.3 ms` (`11.3`) |
| `⌘K` typing, per key | `9–10 ms` (`11.5`) | `5.1 ms` (`6.1`) | `12–13 ms` (`14.4`) | `6.0 ms` (`6.6`) |

- `⌘K` open `<16 ms` p95: **met** at 0 and 300 worktrees.
- Warm switch of a 500-message chat `<5 ms`: **still missed** (`17.7 ms`; the fastest sample was `10.9 ms`).
- Switch with 300 worktrees `<15 ms`: **still missed** (`24–32 ms`; the fastest sample was `15.5 ms`).

## Release measurements after `IMPL-NEON-2` (2026-12-22, `release-quick`)

Same machine, profile, suite (`tests/manual/main.rs` unchanged), fixtures, and sample counts as the
sections above, after `IMPL-NEON-2`'s lazy sidebar groups, `PROJECTS_CACHE`, zero-clone transcript
move-swap, 4-entry fast-key context-pressure LRU, `PLAN_CACHE` LRU, and redundant sync/frame
elimination (`mark_chat_read_through`, `design::layout::poll`, `sync_design_mode_state`,
`follow_through_chips`, `child_chats`, `github_pr`, same-folder `top.workspace` chip preservation).
Protector `lstat` checks (`before_access`) remain untouched on every config/chat read.

Two back-to-back runs (`--test-threads=1`), with 2 concurrent sibling `clippy-driver` processes
still active on the shared host (load average `12.44` before run 1 → `10.77` between runs → `10.06`
after run 2; `frames_max=1` on every switch scenario). Values are `run 1 / run 2`.

| Scenario, median (p95), ms | Pre-OPUS-I (0 wt) | IMPL-OPUS-I (0 wt, load 5.7) | IMPL-NEON-2 (0 wt, load 12.4→10.1) | Pre-OPUS-I (300 wt) | IMPL-OPUS-I (300 wt, load 5.7) | IMPL-NEON-2 (300 wt, load 12.4→10.1) |
| --- | --- | --- | --- | --- | --- | --- |
| Warm switch, 50 msgs | `24–25` (`26–29`) | `17.4` (`21.8`) | `15.7 / 15.4` (`21.7 / 19.6`), min `7.9 / 8.4` | `390–394` (`394–405`) | `23.8` (`31.3`) | `21.5 / 21.9` (`25.9 / 23.6`), min `8.7 / 9.1` |
| Warm switch, 500 msgs | `33.9` (`35.6`) | `17.7` (`24.9`), min `10.9` | `15.8 / 14.4` (`21.8 / 21.6`), min `8.4 / 8.8` | `400` (`403–405`) | `26.2` (`35.5`), min `15.5` | `21.5 / 22.4` (`25.8 / 25.7`), min `9.9 / 9.9` |
| Warm switch, 2,000 msgs | `55–56` (`58–61`) | `25.3` (`27.2`) | `16.3 / 17.2` (`23.2 / 23.7`), min `10.5 / 10.0` | `420–427` (`429–431`) | `31.8` (`33.1`) | `19.2 / 19.7` (`28.0 / 26.1`), min `10.6 / 11.3` |
| `chat.next`, held (20) | `13.8–14.0` (`23.5–24.0`) | `10.7` (`17.4`) | `8.2 / 8.2` (`23.3 / 12.0`), min `6.5 / 6.6` | `238–239` (`392–397`) | `15.3` (`24.5`) | `9.2 / 9.1` (`15.4 / 12.9`), min `8.0 / 7.8` |
| `chat.next`, 20 taps | `25–27` (`27.7–28.1`) | `18.3` (`21.9`) | `10.6 / 11.0` (`51.6 / 13.7`), min `6.3 / 6.7` | `394–396` (`400`) | `25.4` (`28.0`) | `13.3 / 13.1` (`16.9 / 16.5`), min `8.0 / 7.6` |
| `⌘K` open, 500 chats | `13–14` (`17.1–17.2`) | `7.6` (`10.0`) | `5.8 / 6.3` (`7.2 / 8.4`) | `21` (`27.2–27.4`) | `9.3` (`11.3`) | `8.0 / 7.4` (`9.6 / 9.0`) |
| `⌘K` typing, per key | `9.4–10.2` (`10.6–11.5`) | `5.1` (`6.1`) | `3.9 / 4.1` (`4.7 / 5.2`) | `12.3–13.3` (`14.1–14.4`) | `6.0` (`6.6`) | `4.9 / 5.0` (`5.6 / 5.6`) |
| Settings search, per key | `5.8–6.2` (`8.5–8.8`) | — | `3.2 / 3.3` (`5.8 / 6.1`) | `5.5–5.8` (`8.2`) | — | `3.4 / 3.4` (`6.1 / 6.3`) |

Transcript manual suite (`release-quick`, `aiden-feature-transcript --test manual`): stream 400
deltas median `0.68 ms`, p95 `0.95 ms`; code-heavy stream p95 `1.29 ms`, slope `0.93×`; warm open
50 / 500 / 2,000 messages `1.94 / 1.91 / 2.82 ms`; full-width scrolled-up resize median `1.34 ms`,
p95 `1.81 ms`.

Against the plan's targets:

- `⌘K` open & typing `<16 ms` p95: **met** (`7.2–9.6 ms` open p95, `4.7–5.6 ms` typing p95 at 0 and 300 worktrees).
- Transcript streaming `<16 ms` p95: **met** (`0.95 ms` 400-delta p95, `1.29 ms` code-heavy p95).
- `chat.next` with 300 worktrees `<15 ms`: **met** (`9.2 / 9.1 ms` held median, `13.3 / 13.1 ms` taps median; 300-worktree overhead reduced to `+0.9 ms` held / `+2.1 ms` taps, with only `701` vs `476` elements mounted via lazy `SidebarBlock::ProjectGroup`).
- Warm switch (`switch_to`) with 300 worktrees `<15 ms`: **missed on median** (`19.2–22.4 ms`), **well under on single-frame floor** (`min 8.7–11.3 ms`, down from `15.5 ms` in `IMPL-OPUS-I`; `+0.8–1.5 ms` 300-worktree overhead on `min`).
- Warm switch of a 500-message chat at 0 worktrees `<5 ms`: **still missed** (`15.8 / 14.4 ms` median, `min 8.4 / 8.8 ms` vs `17.7 ms` / `min 10.9 ms` in `IMPL-OPUS-I`). Two structural floors remain: (1) `switch_to` calls `AppHarness::update(s.navigate)` (`rt.frame(0.0)`) followed by `app.pump()` (`rt.frame(16.0)`), where `TranscriptUi::open_chat` + `sync_with_tx` run on the `poll` pass and host load `10.1–12.4` adds variance; (2) a single full headless desktop frame switching 4 surfaces (Transcript + Sidebar + TopBar + Composer) plus untouched protector `lstat` (`~1.4–2 ms`) and Rune layout/shaping/a11y rebuild has a `~7–8 ms` `release-quick` floor (`1.9 ms` transcript-only + `~5–6 ms` shell/Rune frame, matching `⌘K` open at `5.8–6.3 ms`). Re-measuring on an idle host (load `< 6`, 0 `rustc` processes) and in fat-LTO `release` remains follow-up work.

## The shipped `release` profile, packaged (2026-12-31)

Apple M1 Max, macOS 27.0, AC power, load average 5. The trial package (commit
`25c918ae28`, fat LTO, `rust/tools/rustc-release-wrapper.sh`, signed ad hoc), measured with the
program inside the app bundle, offscreen, seven runs:

```bash
RUNS=7 LIVE_FRAMES=0 tools/perf-baseline.sh "…/Aiden Agent Trial.app/Contents/MacOS/aiden-desktop"
```

| | `release-quick`, 2026-12-22 | `release`, packaged |
| --- | --- | --- |
| Start, render, exit (`chat-history`) | `0.55–0.65 s` | `0.49–0.51 s`, median `0.51 s` |
| CPU time of a run | not noted | `0.51–0.53 s` |
| Max RSS | `222 MB` | `260–262 MB` |
| Peak footprint | `145–146 MB` | `205–207 MB` |
| Program | `350.0 MB` | `231.6 MB` |
| `__TEXT,__text` | `192.9 MB` | `155.8 MB` |
| `__TEXT,__eh_frame` | `25.2 MB` | `0.05 MB` |

- Without the wrapper the same `release` build has `13.6 MB` of `__eh_frame`, a `256.0 MB` program, and
  `package macos` refuses it.
- The two columns are nine days of features apart, so the 60 MB more memory is not the profile's doing. It was
  the shipped model list (`resources/model-capabilities.json`, 9 MB), which is read since 2026-12-29: `heap` and
  `malloc_history` on this package show 58 MB of it in memory, more than half of that empty room in its maps.
  `crates/aiden-providers/src/bundled_catalog.rs` now drops what nobody reads while it reads, and gives the
  empty room back: a test program that only reads the list grew by 47 MB with it, and by another 66 MB when it
  then read the list the old way (2026-12-31, debug build). The package was not measured again.
- The whole app is `567 MB` (`257 MB` as a ZIP): browser engine `265 MB`, program `221 MB`, resources `59 MB`,
  helpers `24 MB`, of which lume is `21 MB`. CuaDriver and the Bot computers' Linux driver are not in it.
- Not measured: a real window, and start-up from the Dock.

### The next trial package (2027-01-01)

The same Mac and the same commands, load average 4 to 6, commit `833b2bce3f` (the last one of the app's code). Nothing
else was built or tested on this Mac meanwhile.

| | 2026-12-31 | 2027-01-01 |
| --- | --- | --- |
| Start, render, exit (`chat-history`) | `0.49–0.51 s`, median `0.51 s` | `0.51–0.55 s`, median `0.52 s` |
| CPU time of a run | `0.51–0.53 s` | `0.54–0.58 s` |
| Max RSS | `260–262 MB` | `235–238 MB` |
| Peak footprint | `205–207 MB` | `180–182 MB` |
| Program | `231.6 MB` | `232.6 MB` |
| `__TEXT,__text` | `155.8 MB` | `156.6 MB` |
| `__TEXT,__eh_frame` | `0.05 MB` | `0.05 MB` |

The 25 MB less are the smaller shipped model list. The peaks contain the picture that such a run takes at its end.

A chat with a stand-in model on loopback, off screen, in a throwaway profile; `footprint` and `ps` looked at the program
about three times a second, before the picture is taken. Each reply has twelve list items and a code block, and ended
before the next question:

| | Footprint | RSS |
| --- | --- | --- |
| At rest, an empty chat | `87 MB` | `159 MB` |
| After one turn | `92 MB` | `185 MB` |
| After 20 turns | `103 MB` | `196 MB` |
| After 60 turns | `102 MB` | `204 MB` |

In the run of 60 turns the footprint fell once, from about `99 MB` to `84 MB` after a dozen turns, and then grew by about
`0.35 MB` a turn. Whether that levels off in a much longer chat was not measured.

- The whole app is `568 MB` (`257 MB` as a ZIP), with the same parts as before: lume is in it, CuaDriver and the Linux
  driver are not.
- Not measured: a real window, its memory, start-up from the Dock, and a long day of use.
