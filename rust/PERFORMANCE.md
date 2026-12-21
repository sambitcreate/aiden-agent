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
| `aiden-feature-composer` `slash_command_performance` (70 queries) | Debug (CI) | `2/2` passed in `1.85 s` total (`p95 < 100 ms` enforced) | `p95 < 100 ms` | PASS |

---

## Limitations & What These Harnesses Do Not Cover

1. **No GPU / window compositor rasterization:** `aiden-feature-transcript/tests/manual/main.rs` runs `aiden_feature_transcript::{view, sync}` inside `aiden_rune_test::Harness` (headless CPU layout, markdown shaping, virtualization, and scroll/stream state). Unlike `scripts/harness-transcript-performance.mjs` (which drives live Electron over CDP), it does **not** measure Metal/Vulkan/WGPU glyph upload, display-link present latency, IPC serialization across processes, or real compositor frame drops.
2. **Synthetic fixtures only:** All suites use deterministic synthetic messages, workflows, and SQLite stores under temporary directories — zero network calls, zero real user profiles, and no external assets or embedded HTML visual iframes.
3. **Host I/O & concurrent-load sensitivity:** Although `aiden-memory` subtracts paired WAL `FULL - NORMAL` fsync probe latency and all `manual` targets run serially (`--test-threads=1`), heavy concurrent disk or CPU load on the same host can still inflate wall-clock numbers.
4. **Debug vs Release builds:** `cargo xtask test --profile manual` compiles the default debug profile. Use `--release` when comparing absolute CPU timings against production binaries or profiling markdown/layout regressions.
5. **Profiles since Wave 1 (W1-1):** the default `dev` profile builds dependencies at `-O2` with `codegen-units = 32` and `debug = false` (never `-O1`, which miscompiles on `rustc 1.99.1` AArch64), workspace crates with `debug = "line-tables-only"`, and build scripts/proc-macros at `-O0`. Two new release-line profiles are available: `--profile release-thin` (`inherits = "release"`, thin LTO, 16 CGUs) for faster links, and `--profile perf` (`inherits = "release-quick"`, `debug = 1`) for profiler symbolication. Neither has been smoke-built in this lane yet (deferred to Wave 4/release window with disk headroom); Wave 0 baselines above were captured before the profile change.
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
- **Open merge-to-main / release gates (not waived by spike commit):** Linux container compile/test pass (Docker unavailable); story golden re-baseline (same pre-existing failures both pins, references untouched); full `perf-baseline.sh` / `PERFORMANCE.md` release and full-app Release measurements (`<5 ms` warm 500-msg target unmeasured; 300-worktree ~1 s remains; double view pass unknown); real-hardware fast-fling overscan check; full `cargo xtask ci` not run as one command; 3 pre-existing `aiden-server` clippy errors; owner decision on stale `Aiden Agent Dev/bots/runtime.lock` from disclosed accidental real-app run.
