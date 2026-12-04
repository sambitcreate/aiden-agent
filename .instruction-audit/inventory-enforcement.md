# Instruction enforcement inventory — agent 3 (enforcement)

Scope: `AGENTS.md` (124 lines, 27,834 bytes), `GUI.md` (47 lines, 4,614 bytes), with `.memory/`,
`.agents/skills/` and the existing guard scripts as evidence. Read-only on tracked files.
Commands used (all local, no network): `node --test`/`grep`/`sed`, `node --import tsx -e`
against `main/services/analytics/analytics-events.ts`, `npm run test:ci-policy` inputs read
statically. Nothing was modified except `.instruction-audit/inventory-enforcement.{md,json}`.

Status legend — **E** = an automated check encodes it, **P** = partly checked, **U** = prose only.
Bytes are exact UTF-8 sizes of the cited lines. "Delete" = can the prose go: **now** / **after** /
**stay**.

> Headline: **15,105 of 30,080 mapped bytes (50.2%) can be deleted with no new check**, because the
> checks already exist; **6,437 bytes** need the checks in Deliverable B first; **8,359 bytes** are
> genuine judgment/process and should stay (but most can shrink to a pointer).

---

## A. Coverage matrix

### A1. Project memory and plans

| ID | Lines | Rule | B | Status | Evidence / proposed check | Eff | Risk | Delete |
|---|---|---|---|---|---|---|---|---|
| M1 | 7 | `.memory` is a fixed, indexed set; no per-PR diaries/dupes | 503 | **P** | No check. New `scripts/docs-contract.test.mjs`: `git ls-files '.memory/*.md'` set === README table links ∪ README. **Fails today** (2 unindexed files). | S | low | after |
| P1 | 11 | Plans live in `docs/plans/README.md`; update status; delete shipped; no `completed/` | 377 | **U** | New docs-contract test: all plan files linked, `completed/` absent, "Last refreshed" version === `package.json`, Pi pin === root manifest, "Remote API revision N" === max `AIDEN_REMOTE_*_CONTRACT_REVISION`. | S | low | after |

### A2. Keeping docs current

| ID | Lines | Rule | B | Status | Evidence / proposed check | Eff | Risk | Delete |
|---|---|---|---|---|---|---|---|---|
| D1 | 15 | Behavior/platform/command/version/contract/CI/release changes update docs in the same PR | 332 | **U** | No mechanical oracle for "same PR". Routing is covered: `scripts/ci-changes.mjs` (`DESKTOP_CONSUMED_DOCUMENTS`), `scripts/ci-related-tests.mjs` (docs-only ⇒ mode all). | — | none | stay |
| D2 | 17 | Check at least README, PRODUCT, the relevant guide, plans rows, CLI/mobile docs | 426 | **P** | `ci-changes.mjs` + `scripts/ci-related-tests.test.mjs` prove doc edits reach CI, but no subsystem→doc map. | — | none | stay |
| D3 | 18 | Keep the 16-deliverable verification commands current in 4 docs; pass policy/release suites | 476 | **P** | Workflows: `check-ci-policy.test.mjs` "…cover all 16 deliverables…", "provenance policy rejects bypasses…"; suites `install.test.mjs`, `publish-github-release.test.mjs`. Missing: docs command currency (see D-gap 4). | M | medium | after |
| D4 | 19 | Platform claims match `host-platform-capabilities.ts`; version/pin claims match both manifests | 216 | **P** | `main/services/host-platform-capabilities.test.ts` pins the matrix; docs claims unchecked (D-gap 5). | M | low | after |
| D5 | 20 | Dated records are append-only | 120 | **U** | No safe oracle (rewording is legitimate). | — | none | stay |
| D6 | 21 | Fix a small stale claim outside scope or note it | 138 | **U** | Judgment; mitigated by D3/D4/P1. | — | none | stay |

### A3. UI design references

| ID | Lines | Rule | B | Status | Evidence / proposed check | Eff | Risk | Delete |
|---|---|---|---|---|---|---|---|---|
| U1 | 25 | Follow GUI.md + graphical skills; Aiden keeps own radii/palettes; `styles.css`/`appearance.ts` win; no Timeless Grotesk | 482 | **P** | No check. New `check-aiden-rules` rule `no-timeless-grotesk` (renderer css/ts/tsx) + existence test for GUI.md/gui/skills. | S | low | after |
| U2 | 27 | design-guide tokens/action shapes; shared squircle buttons | 217 | **E** | `renderer/lib/button-appearance-contract.test.ts` (`--radius-button: 16px`, `corner-shape: squircle`, composer radius, specimen); allowlisted legacy no-source-grep entry; runs in `test:serial`. | — | none | **now** |
| U3 | 29 | Review the ChatGPT UI inspiration docs before UI work | 468 | **U** | Human/agent review step; no artifact. | — | none | stay |
| U4 | 31 | No decorative borders on radio choice cards; selection via radio; focus-visible visible | 252 | **P** | `appearance.test.ts` (radio fills) + `composer.test.tsx`/`chat-sidebar.test.tsx` (focus-visible outline). Missing: choice-card edge ban. New render/radiogroup test. | M | medium | after |
| U5 | 33 | Soft semantic status fills; no decorative colored borders; neutral focus ring | 219 | **E** | `renderer/shared/appearance.test.ts` "status primitives keep semantic fills and icons without decorative edges"; `chat-row-status.test.tsx`; `scheduled-task-editor.test.tsx`. | — | none | **now** |
| U6 | 35 | Text entry: no accent focus ring; fill + caret only | 349 | **E** | `check-aiden-rules` `text-input-focus-ring` + `check-aiden-rules.test.mjs`; runs in CI "Verify lint". | — | none | **now** |
| U7 | 37 | Settings system, MemoryCardIcon, never brain icons | 323 | **E** | `settings-design.test.tsx` (grouped page rows, `memory: <MemoryCardIcon`, no Brain) + `no-brain-icon` rule/test. | — | none | **now** |

### A4. Release model metadata

| ID | Lines | Rule | B | Status | Evidence / proposed check | Eff | Risk | Delete |
|---|---|---|---|---|---|---|---|---|
| R1 | 41 | models.dev only via the 4 owners; fixed endpoint/no creds; display-only cache; never startup/background; price never routes | 960 | **P** | `models-dev-live-app-policy.test.ts` (no contact on construction/handlers; one anonymous fixed request; cache never changes limits), `network-allowlist`, CLI `parity.test.mjs`. Missing only price-agnostic behavior → one behavioral test. | M | medium | after |
| R2 | 43 | No model scoring; no OpenRouter benchmarks/Artificial Analysis; no pace; cleanup delete-only | 275 | **P** | `network-allowlist` bans both endpoints (rule test covers); `retired-model-scoring-cleanup-core.test.ts`. Missing: no-pace-storage invariant. | S | low | after |
| R3 | 45 | Image catalogs manual-only, fixed endpoints, no redirects, bounded, device-local, image-key namespace | 977 | **E** | `image-generation/catalog-fetch.test.ts` (fixed URL/no creds/no redirects, caps, typed failures), `credential-view.test.ts`, `runtime.test.ts` (`AIDEN_IMAGE_*` only), `network-allowlist`. | — | none | **now** |
| R4 | 47 | Antigravity pinned in source; no runtime metadata; install-only download; starts only for sign-in/refresh/attended chat; isolated profile | 892 | **P** | `antigravity/definition.test.ts` (pin validation, profile isolation, credential stripping). Missing: import-graph proof that startup/listing cannot reach the installer. | M | low | after |
| R5 | 49–52 | Lume exact pin, vendored-only, env flags, storage flags | 641 | **E** | `lume-binary.test.ts` (compiled/packaging/provenance agree), `vendor-lume.test.mjs`, `host.test.ts` (telemetry/update off, `--storage`), `lume-cli.test.ts`. | — | none | **now** |
| R6 | 53 | Restore image pinned, no redirects, only on Set up/Update base | 269 | **E** | `bot-computers/release.test.ts`, `restore-image-download.test.ts` ("a redirect is refused: only the pinned URL is fetched"). | — | none | **now** |
| R7 | 54–55 | Never start a VM at startup/listing/onboarding; start only for the listed triggers | 370 | **P** | `host.test.ts` "the startup check never stops…"/"nobody wanted it, so it never started". Missing: trigger matrix + base-only rule. | M | medium | after |

### A5. Product analytics

| ID | Lines | Rule | B | Status | Evidence / proposed check | Eff | Risk | Delete |
|---|---|---|---|---|---|---|---|---|
| N1 | 59 | Fixed PostHog US host, main + server only | 273 | **E** | `network-allowlist` + allowlist owner `analytics-client.ts`; `analytics-client.test.ts`. | — | none | **now** |
| N2 | 61 | Closed registry; no PII/free text; `$process_person_profile:false`; install ID | 374 | **E** | `analytics-core.test.ts`: bad prop dropped, unknown props never leave, outgoing guard strips person/undeclared, registry-only events, no person profile. | — | none | **now** |
| N3 | 62 | Key + switch + notice + no DNT; opt-out sends one `analytics_disabled` and forgets ID | 315 | **E** | `analytics-consent.test.ts`, `analytics-service.test.ts` ("turning off says so once, drops the queue…"). | — | none | **now** |
| N4 | 63 | Key only in distribution builds from the secret; dev/tests keyless; CI sets `AIDEN_ANALYTICS=0` | 564 | **E** | `analytics-build-config.test.mjs`, CLI `bundle.test.mjs` "a local build carries no PostHog project key", `check-ci-policy.test.mjs` server-bundle ordering. | — | none | **now** |
| N5 | 64 | Server analytics ownership, consent file, telemetry commands, notice, lock, 250 ms stop, crash bounds | 1180 | **E** | `packages/cli/tests/analytics.test.mjs` (47 tests). | — | none | **now** |
| N6 | 65 | No feature flags/replay/autocapture/heatmaps/surveys/renderer SDK | 327 | **P** | True today (only `posthog-node`), unchecked. New dependency/import assertion. | S | low | after |
| N7 | 66 | Crash reports: crashes/uncaught only; fixed message/type lists | 409 | **E** | `analytics-sanitize.test.ts` (type allowlist, quoted names, forged frames, bounds), `analytics-crash-reporting.test.ts`. | — | none | **now** |
| N8 | 67 | New event ⇒ registry + docs row + test; What's sent renders registry | 168 | **P** | `usage-data.test.tsx` "What's sent lists the real events…" renders `ANALYTICS_EVENTS`; docs row/test unchecked (D-gap 3). | S | low | after |

### A6. Aiden CLI

| ID | Lines | Rule | B | Status | Evidence / proposed check | Eff | Risk | Delete |
|---|---|---|---|---|---|---|---|---|
| C1 | 71 | Self-contained, own lockfile, serve-only; no TUI/print/RPC | 399 | **E** | `packages/cli/tests/bundle.test.mjs` "ships no part of Pi's interactive, print or RPC CLI"; `parity.test.mjs` "`aiden insights` is refused". | — | none | **now** |
| C2 | 73 | `dist/app/cli.js` + generated `dist/app/package.json` (`piConfig`) nearest package.json | 297 | **E** | `bundle.test.mjs` "carries the Aiden rebrand", "lazy loaders are emitted beside the shared chunks". | — | none | **now** |
| C3 | 74 | pi packages pinned exactly, matching desktop; upgrade via replay | 124 | **U** | No cross-manifest test. New `bundle.test.mjs` assertion. | S | low | after |
| C4 | 75 | Bundle `main/services` + `renderer/shared`; no vendored copies | 328 | **P** | Build exercises the rewrite; nothing forbids `src/vendor`. New existence/import assertion. | S | low | after |
| C5 | 76 | CLI keeps manual-only models.dev posture | 83 | **E** | `network-allowlist`; `parity.test.mjs` "catalog status never fetches…". | — | none | **now** |
| C6 | 77 | CLI type-check in `test:cli`, CI static, before server-bundle bundling | 313 | **E** | `check-ci-policy.test.mjs` (~2146–2164); `ci.yml:327`; `server-bundle.yml:50`. | — | none | **now** |

### A7. Pull requests, CI and branches

| ID | Lines | Rule | B | Status | Evidence / proposed check | Eff | Risk | Delete |
|---|---|---|---|---|---|---|---|---|
| P2 | 81 | Never wait on CI in-turn; auto-merge; watcher; aiden-pr-ci | 429 | **U** | Agent behavior; lives in `.agents/skills/aiden-pr-ci/SKILL.md`. | — | none | stay (pointer) |
| P3 | 82 | Merge `origin/main`; no rebase/force-push | 145 | **U** | Would need branch protection on head ancestry. | — | none | stay |
| P4 | 83 | Run narrow local suites before bots/hosted CI | 631 | **P** | All scripts exist and CI runs them; no pre-push proof. | S | low | stay (shorten) |
| P5 | 84 | CI topology, caches, SHA pins, no `ELECTRON_SKIP_BINARY_DOWNLOAD`/DerivedData | 754 | **E** | `check-ci-policy.test.mjs`: platform assignment; "workflows pin actions to 40-char SHAs…" (no `ELECTRON_SKIP_BINARY_DOWNLOAD` ~2468); "Electron cache coverage policy…" (~2573, SwiftPM DerivedData ~2565); immutable uploads. | — | none | **now** |
| P6 | 85 | E2E reverse-import selection, map/hostOnly invariants, shard formula | 1068 | **E** | `ci-related-tests.test.mjs`, `ci-e2e-shards.test.mjs`, `check-ci-policy.test.mjs` "every darwin-divergent E2E spec…"; `MACOS_E2E_SHARD_BUDGET_SECONDS = 900`. Drop the stale "374s". | — | none | **now** |
| P7 | 86–87 | Mergeable only on exact head; don't cancel main CI | 432 | **U** | GitHub branch protection, outside the repo. | — | none | stay |
| P8 | 88 | Flaky: rerun once, record, never weaken the flag | 264 | **P** | `--fail-on-flaky-tests` enforced (`check-ci-policy.test.mjs` ~961, `safe-test-reporter.mjs`); rerun policy is process. | — | none | stay (shorten) |
| P9 | 89–91 | Conflict hotspots: package.json test-chain union; Remote revision + iOS/Android/fixtures together | 397 | **P** | `aiden-remote-protocol.test.ts` + `protocol/` fixtures; mobile suites consume them. Missing: union-of-scripts check. | M | medium | after |
| P10 | 92 | Stacked PRs: check baseRefName before deleting a branch | 269 | **U** | A `gh` script is possible but voluntary. | — | none | stay |
| P11 | 93 | Never delete a branch/worktree with uncommitted/unpushed work | 134 | **U** | Manual git commands; no repo oracle. | — | none | stay |

### A8. Tests

| ID | Lines | Rule | B | Status | Evidence / proposed check | Eff | Risk | Delete |
|---|---|---|---|---|---|---|---|---|
| T1 | 97 | Add/extend tests; run suites; Rust fmt/test/clippy | 869 | **E** | `check-ci-policy.test.mjs` "every native Rust crate enforces cargo fmt…"; `test:computer-use:native`, `test:linux-contracts`. | — | none | **now** |
| T2 | 98 | JS/TS test registry + lanes + allowlist reasons; root test:* and build:native covered | 397 | **E** | `ci-test-registry.test.mjs` (disk-vs-registry, stale allowlists, root scripts). | — | none | **now** |
| T3 | 99 | E2E spec map + `FILE_SECONDS`; cross-OS timing cache | 381 | **E** | `ci-e2e-shards.test.mjs`; `check-ci-policy.test.mjs` darwin-divergent + `enableCrossOsArchive` (~834). | — | none | **now** |
| T4 | 100 | Swift targets wired or allowlisted | 250 | **E** | `ci-test-registry.test.mjs` "Swift package manifests are statically inventoried…". | — | none | **now** |
| T5 | 101 | iOS UI `-only-testing` parity across both jobs | 230 | **E** | `ci-test-registry.test.mjs` "iOS UI XCTest classes and methods…". | — | none | **now** |
| T6 | 102 | CLI tests in `scripts.test`; pack keyless before dist/pack | 272 | **E** | `ci-test-registry.test.mjs` "CLI test files and server-bundle packaging workflows…"; `check-ci-policy.test.mjs` "server-bundle workflow runs CLI tests on a keyless bundle…". | — | none | **now** |
| T7 | 104 | "Contracts" = behavior, not source grepping | 179 | **P** | `no-source-grep-test` enforces the negative; the definition is editorial. | — | none | **now** |
| T8 | 106 | Cua Space runbook (sync/secrets, one Space, name, teardown, trim, macOS-only leftovers) | 1886 | **E** | `scripts/cua-space-e2e.test.mjs` (19 tests) covers every enumerated behavior; `docs/ci.md` holds the runbook. | — | none | **now** |
| T9 | 108 | Shared server/transcript contracts checked on iOS and Android | 312 | **P** | `ci-changes.mjs` routes `aiden-remote*` to mobile jobs; fixtures pinned. No "both clients touched" check. | M | medium | stay |
| T10 | 110–114 | No tautological/change-detector tests; no regression test without a gap | 1024 | **P** | Only source-grep is mechanical. AST heuristics for tautology are noisy. | — | none | stay |
| T11 | 116 | No source-grep tests; migrate touched `*contract*` tests | 825 | **E** | `no-source-grep-test` (follows read helpers) + shrink-only `aiden-rules-allowlist.json`; `check-aiden-rules.test.mjs`. | — | none | **now** (one line) |
| T12 | 118 | House-style example files | 290 | **U** | New existence assertion (prevents rot); emulation is judgment. | S | low | after |

### A9. Onboarding

| ID | Lines | Rule | B | Status | Evidence / proposed check | Eff | Risk | Delete |
|---|---|---|---|---|---|---|---|---|
| O1 | 122 | Update onboarding for first-run-critical changes; no extra network | 532 | **U** | `onboarding-flow.test.tsx` would catch breakage, not a missing step. | — | none | stay |
| O2 | 124 | Data-driven gallery, code-drawn art, skeleton text, `oa-anim-*`, art-test coverage | 971 | **E** | `onboarding-feature-gallery.test.tsx` (platform gating, aria, `oa-anim-*` allowlist, off-screen pause) + `onboarding-flow.test.tsx` "every tour tile draws its own themed illustration without raster assets" (`FEATURE_ART` keys === feature ids). | — | none | **now** |

### A10. GUI.md

| ID | Lines | Rule | B | Status | Evidence / proposed check | Eff | Risk | Delete |
|---|---|---|---|---|---|---|---|---|
| G1 | 7–11 | Keep GUI.md/gui/, install 3 skills, add the pointer | 1233 | **U** | Cheap existence test possible; vendor-guide process otherwise. | S | low | stay |
| G2 | 21–27 | Use existing theme vocabulary; no new color/spacing/radius/shadow/motion; compose shared components; preserve behavior | 1302 | **P** | `literal-motion` (curves), button/text-entry contracts, `appearance.test.ts` token resolution/contrast. No token linter for spacing/radii/colors. | — | none | stay |
| G3 | 31 | Preserve focus/labels/states/portals; composed shadows, zero native border width | 168 | **P** | `appearance.test.ts` focus ring + contrast; `chat-sidebar.test.tsx` no border focus. Shadow composition unchecked. | — | none | stay |

---

## B. Top 10 enforcement backlog

Ranked by `prose bytes × drift risk ÷ implementation risk`. Every proposal uses an independent
oracle (a real function, a manifest, a workflow file, the registry), never a source-text grep.

| # | Rule (lines) | Bytes | Check file | Test file | Command | Assertion sketch |
|---|---|---|---|---|---|---|
| 1 | Plans lifecycle (11) | 377 | `scripts/docs-contract.test.mjs` | same | `npm run test:ci-policy` | All plan files linked + links resolve; no `completed/`; "Last refreshed" version === `package.json.version`; Pi pin === root `package.json`; "revision N" === max `AIDEN_REMOTE_*_CONTRACT_REVISION`. |
| 2 | `.memory` fixed set (7) | 503 | `scripts/docs-contract.test.mjs` | same | `npm run test:ci-policy` | `set(git ls-files '.memory/*.md')` === `set(README links) ∪ {README.md}`. **Fails today** → proof it catches real drift. |
| 3 | Event docs row + test (67) | 168 | `scripts/docs-contract.test.mjs` | same | `npm run test:ci-policy` | Parse event names from the "What is sent" + crash tables; assert `doc ⊆ Object.keys(ANALYTICS_EVENTS)` and every registry key appears in the doc and in ≥1 `main/services/analytics/*.test.ts`. |
| 4 | 16-deliverable doc commands (18) | 476 | `scripts/docs-contract.test.mjs` | same | `npm run test:ci-policy` | Parse `subject-path:` from release/server-bundle/ci workflows; assert each of the 16 filenames appears in the matching doc's verification block. |
| 5 | models.dev price never routes (41) | 960 | `main/services/models.test.ts` (new case) | same | `npx tsx --test main/services/models.test.ts` | Two model lists identical except list price; assert equal order, default and picker rows. Lets us delete line 41's last sentence; the rest is already covered. |
| 6 | Platform matrix (19) | 216 | `scripts/docs-contract.test.mjs` | same | `npm run test:ci-policy` | Regenerate a table from `hostPlatformCapabilities()` and diff against a marked block in `docs/README.md`; add `npm run docs:platform-matrix`. |
| 7 | pi pins exact + equal (74) | 124 | `packages/cli/tests/bundle.test.mjs` | same | `npm run test:cli` | Every `@earendil-works/pi-*` version is `^\d+\.\d+\.\d+$` and equal in both manifests. |
| 8 | No renderer analytics SDK (65) | 327 | `scripts/analytics-build-config.test.mjs` | same | `npm run test:analytics` | No `posthog-js`/`@posthog/*`/replay dependency; no `renderer/**` import of `posthog`. |
| 9 | No vendored CLI copies (75) | 328 | `packages/cli/tests/bundle.test.mjs` | same | `npm run test:cli` | `!existsSync('src/vendor')`; `scripts/build.mjs` aliases `../../main`/`../../renderer`. |
| 10 | Bot-computer start triggers (54–55) | 370 | `main/services/bot-computers/host.test.ts` | same | `npm run test:bot-computers` | Table-driven: one case per allowed trigger; assert bot VM vs base VM command and that startup/list/onboarding start nothing. |

Implementation order: 1–3 (one new file, ~120 lines, unlocks 1,048 bytes), then 7/8/9 (three tiny
assertions, ~126 lines of prose), then 4/6 (docs-contract parsers), then 5/10 (behavioral).

Registration: add `scripts/docs-contract.test.mjs` to the `test:ci-policy` script list in
`package.json` and to `scripts/ci-test-registry.json`; `npm run test:ci-policy` will assert it is
registered (the registry forbids an unregistered test on disk).

---

## C. Existing check inventory

| Guard | Command | What it encodes | Test that proves the guard | AGENTS/GUI lines |
|---|---|---|---|---|
| `scripts/check-aiden-rules.mjs` (`no-brain-icon`) | `npm run check:aiden-rules` | no Brain icons/names/illustrations | `scripts/check-aiden-rules.test.mjs` | 37 |
| … `text-input-focus-ring` | same | text entries never add focus ring/outline/accent border | same | 35 |
| … `no-dialog-dom-sniff` | same | overlays resolved via layer stack, not DOM selectors | same | .memory/ui-and-design-gotchas |
| … `network-allowlist` | same | models.dev/PostHog/fal/Replicate/OpenRouter only in owner modules; retired endpoints banned | same | 41, 43, 45, 59, 76 |
| … `no-source-grep-test` | same | no reading production `.ts/.tsx/.css` and grepping it | same | 104, 116 |
| … `literal-motion` | same | no literal `cubic-bezier()` outside tokens | same | GUI 22 |
| … `no-local-structural-guard` | same | import shared record guards | same | — (design-guide) |
| … `shared-ipc-contracts` | same | contract modules type-only; no `StoredProvider` leak | same | — (design-guide) |
| ESLint config | `npm run lint` | React 19 refs, `no-console` in main, Pi MCP client only | `scripts/eslint-config.test.mjs` | — |
| Test registry | `npm run test:ci-policy` | JS/TS lanes, E2E map+timings, Swift, iOS `-only-testing`, CLI tests, root scripts | `scripts/ci-test-registry.test.mjs` | 98–102 |
| CI policy | `npm run test:ci-policy` | 16 attestation deliverables, SHA pins, caches, uploads, job topology, E2E darwin split, no `ELECTRON_SKIP_BINARY_DOWNLOAD` | `scripts/check-ci-policy.test.mjs` | 18, 84, 85, 88 |
| E2E selection | `npm run test:ci-policy` | reverse-import expansion, high-fanout escalation, `planMacE2E` | `scripts/ci-related-tests.test.mjs`, `scripts/ci-e2e-shards.test.mjs` | 85 |
| Analytics build config | `npm run test:analytics` | key only in distribution builds | `scripts/analytics-build-config.test.mjs` | 63 |
| Analytics core/consent/sanitize | `npm run test:analytics` | registry-only, no PII, consent gates, crash allowlists | `analytics-core|consent|service|sanitize|crash-*.test.ts` | 61, 62, 66 |
| Server analytics | `npm run test:cli` | notice, own consent file, telemetry switch, lock, stop cap | `packages/cli/tests/analytics.test.mjs` | 64 |
| CLI bundle/parity | `npm run test:cli` | serve-only, bundle layout, keyless build, fixed catalog fetch | `packages/cli/tests/{bundle,parity}.test.mjs` | 71, 73, 76 |
| models.dev live policy | `npm run test:linux-contracts` | no contact at construction, one fixed request, cache display-only | `main/services/models-dev-live-app-policy.test.ts` | 41 |
| Image catalogs | `npm run test:image-generation` | fixed endpoints, no redirects, caps, image-key namespace | `catalog-fetch|credential-view|runtime.test.ts` | 45 |
| Antigravity | `npm run test:serial` | pinned build validation, isolated profile, credential stripping | `main/services/antigravity/definition.test.ts` | 47 |
| Bot computers | `npm run test:bot-computers` | pins/provenance, telemetry-off env, no redirect, no unsolicited start | `lume-binary|host|lume-cli|release|restore-image-download.test.ts`, `scripts/vendor-lume.test.mjs` | 49–55 |
| Cua Space runner | `npm run test:serial` | sync/secret exclusions, one Space, teardown, trim | `scripts/cua-space-e2e.test.mjs` | 106 |
| Onboarding gallery | `npm run test:serial` | tiles, art per feature, no raster, `oa-anim-*` | `onboarding-feature-gallery.test.tsx`, `onboarding-flow.test.tsx` | 124 |
| Appearance/settings/buttons | `npm run test:settings-design` / `test:serial` | status edges, focus ring, settings rows, Memory icon, squircle | `appearance.test.ts`, `settings-design.test.tsx`, `button-appearance-contract.test.ts` | 27, 31, 33, 37 |
| Diagnostics | `npm run test:diagnostics` | diagnostic privacy, failure receipts, console policy | `scripts/diagnostic-policy.test.mjs` + listed tests | 83 |
| Linux contracts | `npm run test:linux-contracts` | packaging/SELinux/platform matrix/native | `test:linux-contracts` list | 97, 19 |

### Already redundant — delete without a new check

| AGENTS.md lines | Bytes | Covered by |
|---|---|---|
| 25 (partially: Timeless/decade claims) | 482 | U1 check after it lands; **no** existing check for the font — keep until then |
| 27 | 217 | `button-appearance-contract.test.ts` |
| 33 | 219 | `appearance.test.ts` + `chat-row-status.test.tsx` |
| 35 | 349 | `text-input-focus-ring` |
| 37 | 323 | `settings-design.test.tsx` + `no-brain-icon` |
| 45 | 977 | image-generation tests + `network-allowlist` |
| 49–52 | 641 | Lume tests |
| 53 | 269 | restore-image tests |
| 59 | 273 | `network-allowlist` + analytics-client |
| 61 | 374 | `analytics-core.test.ts` |
| 62 | 315 | consent/service tests |
| 63 | 564 | build-config + CLI bundle tests |
| 64 | 1180 | `packages/cli/tests/analytics.test.mjs` |
| 66 | 409 | `analytics-sanitize.test.ts` |
| 71 | 399 | CLI bundle/parity |
| 73 | 297 | CLI bundle |
| 76 | 83 | `network-allowlist` + parity |
| 77 | 313 | `check-ci-policy.test.mjs` ~2146–2164 |
| 84 | 754 | `check-ci-policy.test.mjs` |
| 85 | 1068 | `ci-related-tests.test.mjs` + `check-ci-policy.test.mjs` (drop the "374s") |
| 97 | 869 | `check-ci-policy.test.mjs` (Rust) + native scripts |
| 98–102 | 1530 | `ci-test-registry.test.mjs` |
| 104, 116 | 1004 | `no-source-grep-test` |
| 106 | 1886 | `cua-space-e2e.test.mjs` |
| 124 | 971 | onboarding gallery/art tests |
| **Total** | **15,105** | |

---

## D. Doc-contract gaps (mechanical, independent oracle)

Verified drift found while writing this (each is a real defect today):

1. **`.memory` index is stale** — `bots-start-chats.md` and `browser-fill-crop-scale.md` are tracked
   but absent from `.memory/README.md`.
2. **`AGENTS.md:18` names `scripts/check-ci-policy.mjs`**, which does not exist. The suites are
   `node --test scripts/check-ci-policy.test.mjs` (there is no implementation file).
3. **`AGENTS.md:85` says "1 runner at 374s today"** — the value is nowhere in code
   (`MACOS_E2E_SHARD_BUDGET_SECONDS = 900`; weights come from `FILE_SECONDS`/timings), so it drifts
   silently.

| Gap | Source of truth (independent) | Proposed assertion | Effort |
|---|---|---|---|
| Plans "last refreshed" facts | `package.json.version`, root Pi pin, `AIDEN_REMOTE_*_CONTRACT_REVISION` max | equality assertions in `docs-contract.test.mjs` | S |
| Plan set / no archive | `docs/plans/*.md` on disk | every file linked; `completed/` absent | S |
| `.memory` fixed set + index | `git ls-files .memory` | set equality with README links | S |
| Analytics event rows | `ANALYTICS_EVENTS` in `analytics-events.ts` | doc table ⊆ registry, every registry key documented, each key named in a test | S |
| 16-deliverable commands | `subject-path:` lists in release/server-bundle/ci workflows | every subject filename present in the 4 docs' verification blocks | M |
| Platform matrix | `hostPlatformCapabilities()` + its pinned test | regenerate a marked block in `docs/README.md` and diff | M |
| Version/pin claims elsewhere | both `package.json` files | any `vX.Y.Z` in docs/plans must equal `package.json.version`; any quoted pi pin must equal the manifest | S |
| CI job/cache claims (`docs/ci.md`) | `.github/workflows/ci.yml` jobs + cache keys | assert each named job/cache in `docs/ci.md` exists in the workflow (and vice versa for the required set) | M |
| App Store metadata ↔ iOS version | `ios/**/project.pbxproj`, `android/app/build.gradle*` | existing `scripts/check-ios-*` tests already cover shipping targets; extend to metadata version | M |

Rejected proposals (would violate the "no doc grep without a source" rule):
- asserting README/PRODUCT marketing sentences;
- asserting `docs/linux.md` prose matches capability flags without a generated block;
- asserting changelog wording;
- asserting the "374s" figure (delete the figure instead).

---

## 12-line summary

1. 63 clusters mapped: 28 ENFORCED (15,105 B), 21 PARTIAL, 14 UNENFORCED — 51% of prose is already redundant.
2. Biggest no-new-check deletions: line 106 Cua runbook (1,886 B), line 64 server analytics (1,180 B), line 85 E2E/CI (1,068 B, drop "374s"), line 45 image catalogs (977 B), line 124 gallery (971 B).
3. Next: line 97 test/Rust (869), line 116 source-grep (825), line 84 CI topology (754), line 49–52 Lume (641), line 63 key distribution (564).
4. Do not touch: onboarding judgment (122), test-quality judgment (110–114), PR process rules (81–82, 86–87, 92–93), docs-same-PR (15) — no oracle exists.
5. First new file: `scripts/docs-contract.test.mjs`, registered in `test:ci-policy`; it unlocks ranks 1–4 (1,524 B).
6. Rank 2 fails today (two unindexed `.memory` playbooks) — the check has already-earned value.
7. Rank 1 replaces the hand-maintained version/pin/revision sentence in `docs/plans/README.md` with code equality.
8. Rank 3 parses both analytics tables; `app_crashed` lives in the crash table, so parse both.
9. Rank 7–9 are three one-screen assertions in existing suites (`test:cli`, `test:analytics`) covering 779 B.
10. Rank 5 is one behavioral price-agnostic test; it is the only unenforced piece of the big models.dev paragraph.
11. Fix `AGENTS.md:18` (`check-ci-policy.mjs` does not exist) and drop the "374s" snapshot before pruning.
12. Target after backlog: ~21.7 KB of the 30 KB mapped prose removable, leaving ~8.4 KB of genuine judgment.
