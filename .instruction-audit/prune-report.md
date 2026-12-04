# Prune report — instruction enforcement and pruning

Branch: `chore/prune-instructions` (base `origin/main` `12ef1018a`).
Scope: Phase 1 checks, then Phase 2 pruning. No eval branch, tag, or ablation
run was touched; no PR was created.

## 1. Byte table

Every changed instruction-bearing file. Bytes are UTF-8 on disk; deleted files
are 0 after. `AGENTS.md` alone: **27,834 → 8,284 (−19,550, −70.2%)**.

| File | Before | After | Δ |
| --- | ---: | ---: | ---: |
| `AGENTS.md` | 27,834 | 8,284 | −19,550 |
| `GUI.md` | 4,614 | 2,864 | −1,750 |
| `ios/AGENTS.md` | 10,296 | 8,887 | −1,409 |
| `docs/design-guide.md` | 45,073 | 30,857 | −14,216 |
| `docs/settings-design-system.md` | 52,999 | 47,129 | −5,870 |
| `docs/ci.md` | 44,969 | 45,408 | +439 |
| `docs/linux.md` | 20,691 | 20,806 | +115 |
| `docs/plans/README.md` | 6,626 | 6,632 | +6 |
| `CONTRIBUTING.md` | 2,391 | 2,915 | +524 |
| `.memory/README.md` | 5,265 | 5,036 | −229 |
| `.memory/ios-client.md` | 14,859 | 14,692 | −167 |
| `.memory/linux-and-packaging.md` | 7,321 | 5,089 | −2,232 |
| `.memory/bots-start-chats.md` | 5,165 | 0 | −5,165 |
| `.memory/browser-fill-crop-scale.md` | 2,861 | 0 | −2,861 |
| `.memory/ci-and-e2e.md` | 9,175 | 0 | −9,175 |
| `.agents/skills/aiden-pr-ci/SKILL.md` | 6,047 | 5,336 | −711 |
| `.agents/skills/testing-aiden-agent-e2e/SKILL.md` | 6,761 | 6,301 | −460 |
| **Total (changed files)** | **272,947** | **210,236** | **−62,711 (−23.0%)** |

Post-report correction: `AGENTS.md` gained 159 bytes to keep two invariants accurate
(a models.dev list price is display-only and never routes; a Bot computer may start
for a call, routine, Computer tab, or sign-in card, not only an explicit click).
The intermediate pruned root was 8,443 B / 60 lines; the final adopted root after the ablation is **4,416 B / 37 lines** (see `final-adoption.md`). The total above is before the final adoption.

Additions are factual repairs: `docs/ci.md` gained the moved Cua disk-trim note
and lost two rotting numbers; `docs/linux.md` gained the pi.dev exception;
`CONTRIBUTING.md` gained the section `ios/Config/Shared.xcconfig` cites.

## 2. Phase 1 checks

### `scripts/docs-contract.test.mjs` (new; `npm run test:ci-policy`)

Independent oracles, no production-source grep:

1. **`.memory` index** — `git ls-files '.memory/*.md'` set equality with the
   links in `.memory/README.md` plus `README.md`. This failed on the two
   unindexed dated logs at audit time, which is why they are deleted here.
2. **Plans** — every top-level `docs/plans/*.md` (except README) is linked from
   the README; `docs/plans/completed/` is absent; `Last refreshed … vX.Y.Z` equals
   `package.json.version`; the stated Pi pin equals every root
   `@earendil-works/pi-*` pin; `Remote API revision N` equals the maximum numeric
   `AIDEN_REMOTE_*_CONTRACT_REVISION`, imported through `tsx` (a real module
   import, not a source regex).
3. **Attested deliverables** — parses each `subject-path:` block from
   `release.yml`, `server-bundle.yml`, and `ci.yml`, converts each basename glob
   to a matcher, and requires it in the owning doc:
   `docs/releasing.md` (all release assets), `docs/linux.md` (Linux assets,
   `install.sh`, `SHA256SUMS`), `packages/cli/README.md` (server `.tgz` and
   checksums), `docs/development.md` (APK and checksum). Each doc must also
   contain `gh attestation verify`, so deleting its verification command fails.

Registered in `package.json` `test:ci-policy` and the `core-git` lane in
`scripts/ci-test-registry.json`.

### `main/services/analytics/analytics-docs.test.ts` (new; `npm run test:analytics`)

Imports `ANALYTICS_EVENTS` and parses `docs/analytics.md`: normal table rows
(`| \`event\` | …`) and the crash table (rows whose `Sent as` cell names
`$exception` or `app_crashed`). Asserts documented registry events equal
`Object.keys(ANALYTICS_EVENTS)` in both directions, that the crash table
documents `app_crashed` and `$exception`, and that `$exception` is not a
registry event. Registered in `test:analytics` and the `core-git` lane.

### Small checks in existing suites

- `packages/cli/tests/bundle.test.mjs`: every `@earendil-works/pi-*` pin in the
  root and CLI manifests is exact semver and equal where both pin the package;
  `src/vendor/advisor` is absent and `src/vendor` contains only the legitimate
  build-time `electron-stub.ts`. **Deviation from the task wording:** the task
  said `packages/cli/src/vendor` should not exist, but the repo tracks
  `packages/cli/src/vendor/electron-stub.ts`, which `scripts/build.mjs` aliases
  for Electron imports. Deleting it would break the bundle, so the check bans
  vendored source copies instead of the directory.
- `scripts/analytics-build-config.test.mjs`: root dependencies contain no
  `posthog-js`, `@posthog/*`, replay, or rrweb package, and no `renderer/**`
  file imports a PostHog SDK.

### Results

| Command | Result |
| --- | --- |
| `npm run test:ci-policy` | **172 passed, 0 failed** |
| `npm run test:analytics` | **179 passed, 0 failed** |
| `npm --prefix packages/cli ci --ignore-scripts` | lockfile install, OK |
| `npm run cli:build` | built `dist/app` (313 files, 27.5 MiB) |
| `node --test packages/cli/tests/bundle.test.mjs` | **11 passed, 0 failed** |
| `npm run check:aiden-rules` | pass (105 allowlist entries, 4 inline) |
| `npm run lint` | pass |
| `npm run type-check` | pass |
| `node --test scripts/docs-contract.test.mjs` | **3 passed, 0 failed** |

## 3. Deleted sections and why each is safe

### `AGENTS.md` (27.8 → 8.3 KB)

| Deleted / collapsed | Replaced by |
| --- | --- |
| Analytics server internals (consent file, telemetry commands, lock, 250 ms stop, crash bounds) | `packages/cli/tests/analytics.test.mjs`; one privacy paragraph remains |
| Image-generation endpoints, cache location, key namespace | `main/services/image-generation/*.test.ts`, `network-allowlist`; manual-only sentence remains |
| Antigravity release/install/profile detail | `main/services/antigravity/definition.test.ts`; manual-only sentence remains |
| Lume/restore-image pins, env flags, storage flags, VM start matrix | `test:bot-computers`; manual-only sentence remains |
| Status-color, radio-card, text-entry, Settings and brain-icon detail | `appearance.test.ts`, `settings-design.test.tsx`, `text-input-focus-ring`, `no-brain-icon`; 2 judgment sentences remain |
| CLI type-check placement, bundle mechanics | `test:cli`; 2-line contract remains |
| CI topology, cache pins, E2E selection, shard formula, per-ecosystem registration tables, Cua runbook, source-grep mechanics | `check-ci-policy.test.mjs`, `ci-related-tests.test.mjs`, `ci-e2e-shards.test.mjs`, `ci-test-registry.test.mjs`, `cua-space-e2e.test.mjs`, `no-source-grep-test`; `test:ci-policy` pointer remains |
| Onboarding gallery art/skeleton/`oa-anim-*` rules | `onboarding-feature-gallery.test.tsx`, `onboarding-flow.test.tsx`; onboarding judgment remains |
| Stale `scripts/check-ci-policy.mjs`, "1 runner at 374s", duplicate suite list, Timeless Grotesk claim | The file does not exist, the number drifted, the suites are already named once, and no app code references the font |

Kept because no automated oracle exists: repo identity, memory/plans/doc-freshness
judgment, design taste and the ChatGPT-reference review, manual-only network
posture plus the pi.dev exception, analytics privacy invariant, PR/git process,
test-quality philosophy, mobile parity, onboarding judgment, house-style files,
and one guard-command list.

### `GUI.md`

Deleted the "Read what the task needs" routing table and the install-command
paragraph. Kept the theme-adoption process, fonts note, theme-value precedence,
and the six UI rules; the `graphical-*` skill triggers already cover routing.

### `docs/design-guide.md`

Deleted the `Enforced rules` catalog and its "known gaps" (the checker prints
the live list and `check-aiden-rules.test.mjs` covers it), leaving a three-line
allowlist protocol so the script's `docs/design-guide.md "Enforced rules"` error
pointer stays valid. Deleted pure code restatements: search/highlight,
reordering, resize handles, mentions, message history, collections
(`renderer/lib/*` and their tests are the source). Kept design rationale,
action shapes, approval cards, motion, layers, focus return, accessibility,
component sink, and verification.

### `docs/settings-design-system.md`

Deleted `Tokens and adaptation` (repeated global status/focus/responsive prose),
`Page notes` (component-level restatements), `Web pages` (covered by
`docs/web-fetch-extract.md` and `web-page-settings.test.tsx`), and `Checks` (the
scripts it named are the guard commands). Kept every page-specific structural
rule and the `MemoryCardIcon`/no-brain rule.

### `ios/AGENTS.md`

Compressed the shell/tab-deck paragraph from a code walkthrough to its traps:
size-class layout, one navigation path per area, kept-and-hidden tab decks
(100–180 ms flicker), `aidenTabTask`/`aidenOnTabShown`/`AidenTabPresence`,
animation-pause, dock accessibility/routing, recents-on-second-tap, compact
header, Xcode 27.1. Kept all security invariants and product boundaries.

### `.memory/`

- Deleted `bots-start-chats.md` and `browser-fill-crop-scale.md`: dated PR/incident
  logs, superseded by shipped docs/tests, unindexed.
- Deleted `ci-and-e2e.md`: routing, registry, packaging and Cua usage were
  duplicates of `docs/ci.md`, `test:ci-policy`, and the packaging tests. Moved
  only the unique fstrim/`datadisk` note to `docs/ci.md` (the ReportCrash trap was
  already recorded there).
- Deleted the installer/provenance restatement (`LNX-01`) from
  `linux-and-packaging.md`; kept every `.deb`/`.rpm` security, ordering, and
  world-writable trap.
- Deleted the `appSourcePaths` shipping-inventory line from `ios-client.md`; the
  shipping-target test fails without it.
- Updated the index table.

### `.agents/skills/`

`testing-aiden-agent-e2e`: CI matrices now point at `ci.yml`, the shard script,
and `docs/ci.md`; the local Cua commands, artifact/busy-Space behavior, Linux
sysctl/core trap, harness notes, and host-only list stay.
`aiden-pr-ci`: kept the check names (branch protection is outside the repo) and
the wake/triage procedure; replaced the duplicated repo CI rule list with a
pointer to `AGENTS.md`.

## 4. Stale fixes

- `docs/ci.md`: "remaining 59 methods" → "every other scenario method"; removed
  the rotten `374s` / `494s` snapshot while keeping the 900 s budget formula.
- `docs/linux.md`: names the launch/hourly pi.dev overlay exception; models.dev,
  image catalogs, and ordinary reads stay manual-only.
- `CONTRIBUTING.md`: added the cited "Code signing for contributors" section
  (`Config/Local.xcconfig`, gitignored, included last).
- `scripts/ci-changes.test.mjs`: fixture points at the existing
  `.memory/bots.md`.
- `docs/plans/README.md`: trimmed the lifecycle duplication and keeps the
  version/Pi/revision line the new check enforces.

## 5. Remaining risks / intentionally kept text

- The deleted design-guide sections were useful narrative references even
  though code/tests own the behavior; an agent now has to read the component or
  its tests. They were pure restatements and are recoverable from git.
- `AGENTS.md` still carries judgment an oracle cannot check: design taste, doc
  freshness, PR process, test quality, mobile parity, onboarding. These are the
  ablation's condition-A content.
- `.memory` and `.agents/skills` keep their unique traps; they are condition-A
  material and were not flattened to the minimal root.
- The docs-contract deliverable parser follows `subject-path` globs; if a future
  workflow attests a deliverable outside those blocks, it will not be seen. The
  owning-doc mapping is explicit in the test and easy to extend.
- `packages/cli/src/vendor/electron-stub.ts` legitimately exists; the check bans
  advisor/vendored source copies instead of the directory.
- The minimal root for condition C is in `.instruction-audit/minimal-root.md`
  (37 lines including `Checks`).

## 6. Commits

1. `docs: add instruction audit inventory and frozen preregistration` (audit evidence)
2. `test: enforce docs contracts and prune stale memory logs` (checks)
3. `docs: prune instructions to judgment and pointers` (prune)
4. `docs: fix stale platform and signing claims` (stale fixes)
5. This report and the minimal root.

Not committed: `.instruction-audit/build_inventory.py`, `.instruction-audit/_tables.md`,
hidden tests, and eval artifacts.
