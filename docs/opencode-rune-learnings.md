# OpenCode (Rust/Rune) learnings for Aiden

Research snapshot: `/Users/sambitbiswas/projects/opencode` at `dadc240ef21` (`v2.6.6`,
2026-12-20), compared with Aiden's Rust/Rune port at `402ae6d9cf`.
Twelve read-only Antigravity Gemini Helium high explorers covered architecture, benchmarks,
memory, rendering, shell/workspace UX, theme/design, terminal/browser/office, plugins, session
timeline/GenUI, TUI/stories, headless tooling, and product UX/screenshots. Detailed reports and
copied screenshot analyses are under `.orch/reports/opencode-rune/` and
`.orch/ui-check/opencode-snaps/`.

## Screenshot gallery (checked-in OpenCode assets, copied for reference)

| Light workspace + split diff                                         | Dark workspace + split diff                                    |
| -------------------------------------------------------------------- | -------------------------------------------------------------- |
| ![OpenCode light hero](assets/opencode-rune/app-hero-light.png)      | ![OpenCode dark hero](assets/opencode-rune/app-hero-dark.png)  |
| **Ghostty-VT terminal + session sidebar**                            | **GPU vector sequence diagram**                                |
| ![Terminal showcase](assets/opencode-rune/showcase-terminal.png)     | ![Diagram showcase](assets/opencode-rune/showcase-diagram.png) |
| **Appearance settings / typography**                                 | **Empty new-session state**                                    |
| ![Appearance showcase](assets/opencode-rune/showcase-appearance.png) | ![Empty state showcase](assets/opencode-rune/showcase-egg.png) |

Architecture diagrams inspected by OC-01: [light](assets/opencode-rune/architecture-light.svg),
[dark](assets/opencode-rune/architecture-dark.svg).

These screenshots show the core visual lesson: calm, dense, native-feeling chrome with generous
negative space, crisp text, minimal borders, contextual detail on demand, and an absence of
persistent blur/glass effects.

## Executive summary — what to copy, in order

1. **Fix the dev-profile correctness hazard immediately.** Both projects pin `rustc 1.99.1`, and
   at the time of this audit Aiden set `[profile.dev.package."*"] opt-level = 1` (`rust/Cargo.toml:504-506`).
   OpenCode documents that `rustc 1.99.1` miscompiles a safe `#[derive(PartialEq)]` on AArch64 at
   `-O1` and uses `-O2`/CGU 32 for external dependencies, `-O0` for build scripts/proc-macros/cold
   crates, and `-O3` only for a short hot-crate list (`packages/desktop/Cargo.toml:171-321`).
   **Fixed in Wave 1 (W1-1):** dependencies now build at `-O2`/CGU 32 with `debug = false`,
   workspace crates use `debug = "line-tables-only"`, build scripts/proc-macros build at `-O0`, and
   `release-thin`/`perf` profiles were added (`rust/Cargo.toml`).
2. **Stop paying the macOS Metal blur tax.** Any persistent `.backdrop_blur()` flips
   `CAMetalLayer` to `framebufferOnly = false` and can pin **42–135 MiB** of AGX blit slabs.
   OpenCode keeps persistent chrome opaque and uses blur only on transient overlays. Aiden has
   **12 non-test blur sites**; start with the persistent chat toolbar
   (`rust/features/transcript/src/list.rs:1533`) and composer context bar
   (`rust/features/composer/src/views/shell.rs:3226`), then audit the rest.
3. **Take the rendering/navigation wins that have measured proofs.** OpenCode's warm tab switch
   dropped **42.46 → 3.86 ms** on a 480-message transcript and **344.52 → 7.19 ms / 723.34 → 6.80
   MiB** with 1,349 worktrees. Main levers: resting row-height recall, whole-row virtualization /
   versioned rows, settled Markdown prefix memoization, `RetainedRegion` isolation, coalesced
   navigation with deferred side effects, and paced background work.
4. **Upgrade UX around speed and discoverability, not decoration.** Highest-value gaps:
   update progress toast/titlebar pill + **What's New** dialog, row-level Settings search with
   highlight/reveal and shared **⌘K** indexing, unified `⌘K` modes with transcript snippets, warm
   tab hover previews, AT-safe type-to-compose, and recovery-first error copy with exact
   progress/next action.
5. **Adopt low-cost engineering guardrails, keep Aiden's stronger test assets.** OpenCode's
   zero-tests policy is not worth copying; Aiden's 2,025-entry parity ledger is a major asset.
   Copy its cheap structural ratchets (file size, folder shape, dialog size, text clipping,
   architecture boundaries), headless `--snap`/`--tree`/`--script` verification, and build/release
   tuning (compact unwind, guarded PGO, deployment target, SQLite build flags).

## Priority roadmap for Aiden

Effort/risk are engineering estimates from the explorer reports; measure locally before/after.

### P0 — correctness and memory safety (do first)

| Candidate                                                                                                                   | Why / expected impact                                                                                                                                                    | Effort | Risk / notes                                                                                                                                                 |
| --------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Replace dev `-O1` deps profile with OpenCode's O2/O0 profile matrix                                                         | Eliminates documented `rustc 1.99.1` AArch64 `-O1` miscompile hazard; also faster dev iteration from CGU/profile tuning.                                                 | S–M    | Medium: validate build times, cache size, and test/golden speed on macOS arm64 + Linux x64/arm64. Keep Aiden's manifest simple; benchmark before committing. |
| Remove persistent `.backdrop_blur()` from chat toolbar and composer context bar; audit remaining 10 sites                   | Potential **42–135 MiB** macOS GPU/compositor win and lower GPU bandwidth; restores `framebufferOnly`/AFBC-friendly surfaces.                                            | S      | Low/medium: verify visual parity with opaque fills; keep blur only on genuinely transient overlays or where measured worth it.                               |
| Cache `Pal::new()` / palette resolution; avoid per-call `format!` allocations                                               | Removes repeated palette allocation/color work in hot render paths; OpenCode caches/scopes `Arc<Pal>` per frame with rest pruning.                                       | S–M    | Low: preserve Aiden's WCAG contrast correction (stronger than OpenCode's). Add allocation/render timing evidence.                                            |
| Add static guardrails ratchet (file size, folder shape, dialog size, text-clip, architecture metadata)                      | OpenCode has 0 files >800 lines and 0 exception entries; Aiden has 920 files >800 / 315 >1,500 and 112 root `.rs` files. Ratchets stop drift without a big-bang rewrite. | S–M    | Low: baseline current exceptions first, then down-only ratchet; do not churn large files just to satisfy a line count.                                       |
| Add `inline-visuals` to `apps/aiden-desktop/scripts/smoke.sh` and a headless `--snap`/`--tree`/`--script` replay regression | OpenCode validates scenes/scripts offscreen in CI/smoke; Aiden's smoke omits the 8th scene.                                                                              | S      | Low: use existing scenes/tests; no host windows or real profiles.                                                                                            |

### P1 — visible performance and UX wins

| Candidate                                                                                                                                                                         | Why / expected impact                                                                                                                                                                     | Effort | Risk / notes                                                                                                                       |
| --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------ | ---------------------------------------------------------------------------------------------------------------------------------- |
| Streaming Markdown settled-prefix memoization (`stream_prefix`), settle cache                                                                                                     | OpenCode's session-view freezes completed Markdown prefix parsing during streaming; avoids re-parsing whole replies per token.                                                            | M      | Medium: preserve exact Markdown/accessibility tree and scroll anchoring; add parity/golden tests for streaming tail + code fences. |
| Virtual row version/heights + stack keys + settled-row stamp cache; `whole_rows`/overscan tuning                                                                                  | Measured OpenCode tab-switch win: 42.46 → 3.86 ms (480 messages); Aiden already has virtualization but can adopt versioned row invalidation and rest-height recall.                       | M      | Medium: virtualizer changes are high-regression; compare element trees, row heights, and scrolling tests.                          |
| Coalesce repeat navigation; defer invisible route side effects; use `rune::region_with`/`RetainedRegion`                                                                          | OpenCode: 3.6–4.3 ms warm tab switches, 6–7 ms with 1,349 worktrees; 120 ms untracked hover prefetch + response-gated background pacing. Aiden navigates synchronously on every repeat.   | M      | Medium: keep visible switching immediate, coalesce only invisible HTTP/RPC work; validate key-repeat and Escape paths.             |
| Settings row-level search + 1.8 s highlight/reveal + shared `⌘K` index                                                                                                            | OpenCode indexes individual setting rows with breadcrumbs and surfaces them in the unified switcher. Aiden currently filters pages only (`features/settings/src/shell.rs:98-111`).        | M      | Low/medium: additive UX; preserve existing keyboard navigation and accessibility labels.                                           |
| Unified `⌘K` search modes, full-text snippets, Quick Open, warm-streak tab hover previews, AT-safe type-to-compose                                                                | OpenCode's unified switcher and zero-debounce tab switching are visible discoverability/speed wins; type-to-compose needs screen-reader guards.                                           | M–L    | Medium: stage as independent pieces; avoid stealing focus or causing unexpected keyboard behavior.                                 |
| Update UX: live progress toast/titlebar pill + What's New dialog; consider binary deltas later                                                                                    | OpenCode shows bytes/stage, collapses to titlebar pill, and shows post-upgrade highlights. Aiden only shows a sidebar banner over Profile and downloads full assets.                      | M      | Medium: release/signing/feed work; start with UX + staged status, keep manual/network policy unchanged.                            |
| Recovery-first error copy and content-ready switching                                                                                                                             | Replace generic error strings with exact failure/progress/next-action copy (saved draft, retry point, offline status). Hold previous session briefly on cold load to avoid blank flashes. | S–M    | Low: copy/state work with existing tests; keep reduced-motion and accessibility semantics.                                         |
| Finish transcript/GenUI polish: `TextAppendProof` fused delta scanning, span-based bottom-first projection, diff coalescing (`BAND_LINES`), PreparedDiff cache, split-diff viewer | OpenCode measures low-cost append scanning and virtualized diff rendering; Aiden's `diff_pane` is unvirtualized and highlighter is one-shot.                                              | M–L    | Medium: preserve Aiden's AUM/GenUI pipeline; do not replace AUM with `rune-parts`, only adopt measured primitives.                 |

### P2 — platform, memory and architecture

| Candidate                                                                                                                                                                                                                                                                                           | Why / expected impact                                                                                                                                                                                   | Effort | Risk / notes                                                                                                                                       |
| --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------ | -------------------------------------------------------------------------------------------------------------------------------------------------- |
| Plan a Rune pin upgrade (`15041b21` → `4742921e`-class) to unlock `partial-damage`, `retained-paint`, `uber-shaders`, `cpu-boot`, `virtual-list`, `rune-kit` mermaid/math/chart                                                                                                                     | Could remove major renderer/input overhead and 8 `[patch.crates-io]` forks. OpenCode is already on the newer Rune line.                                                                                 | L      | High: broad API/visual regression surface; do as a dedicated upgrade spike with golden/tree/rect/pixel baselines, not mixed with UX work.          |
| Memory budgets and reclamation: OS allocators (`System`/SegmentHeap on Windows, `System`/libmalloc on macOS, patched mimalloc on Linux), idle/active sweep tiers, shared media cache budget, off-UI frees, SQLite PRAGMAs (`cache_size=-512`, `mmap_size=0`), 60+ `size_of` locks, cold zstd chunks | OpenCode holds ~200 MiB active / ~100 MiB idle; Aiden currently has no global allocator strategy, no rest/maintenance reclaim state machines, zero `size_of` locks, and no cold transcript compression. | L      | Medium/high: allocator changes need cross-platform profiling; do not copy `EmptyWorkingSet`/THP-disable hacks; measure footprint and frame pacing. |
| Architecture ratchets + `&dyn *Host` boundaries + wire `aiden-kernel` `StateSlots`/`OverlayDispatcher` + `LifecycleScheduler`                                                                                                                                                                       | OpenCode has 0 giant files and uses `&dyn *Host`/registries to keep feature crates cached; Aiden has 131 App fields and 491 generic `<H: Host>` entrypoints.                                            | L      | Medium: incremental migrations only; avoid a JS plugin VM or rewriting working Rust features in JS.                                                |
| Browser/terminal/office: Linux CEF sandbox preflight, 3-tier tab residency, shared GPU surfaces instead of base64 NDJSON; terminal retained regions + cell packing + idle compression                                                                                                               | Lowers resident memory and UI stalls; Aiden's browser currently hardcodes `no_sandbox: 1` on Linux in one path.                                                                                         | L      | High: platform/packaging/security changes; do Linux sandbox separately and validate alongside packaging/CI.                                        |
| Dev/release tooling: `MACOSX_DEPLOYMENT_TARGET=13.0` (chained fixups), compact unwind, guarded PGO + startup-order files, SQLite flags, sccache-safe fast dev script, lazy i18n bundle                                                                                                              | Measured OpenCode wins: ~19M fewer pre-`main` instructions, 3.7–9.2 MiB unwind savings, macOS PGO 3–7% less CPU / 119.8 → 98 MiB; PGO must re-key on Rune/compiler changes or fail closed to off.       | M–L    | Medium: PGO/linker flags only with reproducible CI checks and orphan guards; keep timing benchmarks off shared PR CI.                              |
| Extensibility: no new JS plugin VM; reuse declarative capability/trust prompts and idle-sweep state machines for MCP/ACP; zero-wake command metadata                                                                                                                                                | OpenCode's 18 plugins have 3,643 dyn-host references and sophisticated dormancy machinery; Aiden already has rquickjs, MCP/ACP/extensions/skills/hooks.                                                 | S–M    | Low/medium: adopt pure state-machine patterns, avoid adding a second scripting runtime.                                                            |

## What not to copy

- **Zero automated tests.** OpenCode's policy still needed headless smoke/replay and perf
  regression gates; Aiden's 2,025-entry parity ledger, golden/e2e tests, JUnit verification, and
  design rules are a competitive strength. Keep them.
- **Auto-downloading a ~350 MB CEF engine after first frame.** This conflicts with Aiden's
  manual-only network/privacy posture; keep explicit install/use.
- **Persistent blur/glass everywhere**, **silent background network prefetch**, **UTM/promotional
  links**, or **3D easter-egg investment** over core reliability.
- **A second JS UI/plugin runtime** or rewriting Rust features in JS. Adopt selected kernel/
  lifecycle/trust-prompt patterns only where they replace existing code.
- **Wall-clock CI perf gates that flake under shared runners.** Use deterministic allocation-count
  and replay checks, and run timing benches on dedicated hardware with explicit `SHIP`/`BLOCK`/
  `INCONCLUSIVE` gates.
- **Large Rune pin bumps mixed with product changes**, or PGO profiles reused after compiler/Rune
  changes without re-keying.

## OpenCode's architecture and data points (reference)

- **Four-tier progressive disclosure**: 18 built-in Psychoscript JS plugins → 39 decoupled
  `features/*` crates with zero cross-feature deps → headless/storage/rendering crates → desktop/
  web/installer shells (`packages/desktop/ARCHITECTURE.md`). Aiden already mirrors this shape with
  20 feature crates and 88 headless crates; its gap is file/field-boundary discipline and generic
  host boundaries, not the tier model itself.
- **Headless app verification**: `--snap`, `--tree`, `--script`, 144 ordered stories in
  `apps/desktop/src/stories/order.rs` (README says 111 — stale), `--office-check`,
  `--unwind-check`, and 73 co-located replay scripts. Aiden has 8 scenes and one smoke script that
  omits `inline-visuals`.
- **Memory/rendering**: opaque persistent chrome, no persistent blur; `const _: assert!(size_of)`
  locks on 60+ hot structs; zstd `--fast=1` cold message chunks; SQLite `cache_size=-512` and
  `mmap_size=0`; off-UI frees and shared media budgets.
- **UX**: update progress toast → titlebar pill + What's New; activity-gated one-time tips
  (2 min startup delay, 1 h first tip, 24 h interval, zero idle timers); minimal two-column
  Appearance settings; 220 pt font inputs rendered in their own typeface; recovery copy naming
  exact saved progress and next action.
- **Measured perf**: warm tab switches 42.46 → 3.86 ms (480 messages), 344.52 → 7.19 ms and
  723.34 → 6.80 MiB (1,349 worktrees), offline-copy encoding 111.97 → 8.51 MiB; macOS PGO
  3–7% less CPU and binary 119.8 → 98.0 MiB vs `release-thin`; compact unwind 3.7–9.2 MiB;
  deployment target 13.0 removes ~19M pre-`main` instructions.
- **Risks/open questions**: OpenCode's installed app reportedly ships a single 126 MB Mach-O; its
  docs/source/guardrail lists have minor drift (111 vs 144 stories, 11 vs 14 guardrails); Windows
  DLL split/layer packaging is specific to Windows Defender and does not automatically transfer
  to macOS; auto-update binary deltas need signing/release work and were not explicitly required
  for this exploration.

## Suggested execution order for the next phase

1. **Baseline Aiden**: capture launch time, idle/active footprint, warm chat switch (50/500/2,000
   messages), streaming frame cost, and allocation counts on macOS (and Linux when available).
2. **Land P0 hygiene** in small verified PRs: dev profile fix (measure build/test speed), persistent
   blur removal, palette cache, static ratchets, smoke scene coverage.
3. **Land measured P1 performance**: streaming Markdown memoization, virtual-row height recall /
   versioned invalidation, navigation coalescing and hover/reconnect pacing; add deterministic
   replay/regression checks.
4. **Land UX increments from screenshots and reports**: Settings row search + `⌘K` indexing,
   update progress/What's New, recovery copy, tab hover previews, AT-safe type-to-compose.
5. **Plan larger spikes separately**: Rune pin upgrade, memory allocator/reclaim state machines,
   browser/terminal GPU surfaces, PGO/build-profile tuning; gate each on measured before/after
   numbers on real packaged builds.

## Source reports

Full evidence, file:line references, benchmark tables, and screenshot analyses:
`.orch/reports/opencode-rune/OC-01-desktop-architecture.md` through
`OC-12-ux-research-synthesis.md` (12 reports), with copied assets under
`.orch/ui-check/opencode-snaps/OC-*/`. The copied reference screenshots in
`docs/assets/opencode-rune/` come from OpenCode's checked-in `packages/desktop/docs/assets/` for
discussion with attribution.
