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
5. **Memory telemetry scope:** `rss_kib` in `aiden-feature-transcript` reads process-wide `ps -o rss=` on Unix (reporting `0` on non-Unix) and is informational telemetry rather than a hard threshold because allocator arena retention varies across platforms and test order.
