# Root / governance instruction inventory

Read-only audit of the always-on instruction surface and the governance docs `AGENTS.md` tells agents to follow. Branch `chore/prune-instructions`, based on `origin/main` at Aiden `v0.72.0`.

Method: every claim cluster was checked against code, config, tests, or the script it names. Class definitions: **R** restates code/types/config (real source cited), **E** mechanically enforceable (existing check cited), **J** irreducible judgment, **H** history/factual documentation (not an agent instruction), **U** unverified/stale/unclear.

## 1. File table

| Path | Bytes | Lines | Load mode | Referencing files |
| --- | ---: | ---: | --- | ---: |
| `AGENTS.md` | 27834 | 124 | auto (AGENTS.md family) | 53 |
| `CLAUDE.md` | 11 | 1 | auto (imports AGENTS.md) | 5 |
| `ios/AGENTS.md` | 10296 | 59 | auto (scoped AGENTS.md) | 2 |
| `marketing/rive/aiden/AGENTS.md` | 1486 | 38 | auto (scoped AGENTS.md) | 0 |
| `GUI.md` | 4614 | 47 | on-demand | 10 |
| `CONTRIBUTING.md` | 2391 | 38 | on-demand | 7 |
| `README.md` | 9397 | 90 | on-demand (instruction-like lines only) | 76 |
| `docs/design-guide.md` | 45073 | 663 | on-demand | 16 |
| `docs/settings-design-system.md` | 52999 | 228 | on-demand | 12 |
| `docs/plans/README.md` | 6626 | 49 | on-demand | 12 |
| `docs/ci.md` | 44969 | 632 | on-demand | 4 |
| `docs/releasing.md` | 23552 | 293 | on-demand | 3 |
| `docs/development.md` | 7968 | 115 | on-demand | 4 |
| `docs/linux.md` | 20691 | 335 | on-demand | 3 |
| `docs/devices.md` | 49886 | 285 | on-demand | 3 |

Referencing-file counts come from `git grep -l -F <path>` (self excluded). `README.md`'s count is inflated by generic "README.md" links in every package.

## 2. Claim clusters

Clusters are consecutive lines expressing one rule. Ranges cover every content line; blank separator lines and section headings at the top of a cluster are included. For the long tutorial docs (`docs/ci.md`, `docs/releasing.md`, `docs/development.md`, `docs/linux.md`, `docs/devices.md`) only agent-facing rules are inventoried, not user tutorials.

### `AGENTS.md` (27712 B)

| ID | Lines | Bytes | Claim | Class | Evidence (verified) | Rec |
| --- | --- | ---: | --- | :---: | --- | --- |
| A01 | 1–3 | 146 | Repo identity and sole source repository URL. | H | Git remote / README.md:15 | KEEP |
| A02 | 5–7 | 522 | .memory/ is a fixed set of subsystem playbooks; do not add per-PR diaries or duplicate docs/*.md. | J | No check distinguishes a durable trap from a diary; .memory/ is both gitignored (.gitignore:23) and 20 files are tracked (git ls-files .memory). | KEEP_SHORTENED |
| A03 | 9–11 | 387 | Plans live in docs/plans/README.md; delete a plan when it ships; no completed/ archive. | J | Whether a plan 'finished shipping' is a judgment; the no-archive half is a one-line directory check. | KEEP_SHORTENED |
| A04 | 13–15 | 357 | Every behavior/platform/version/CI/release change updates affected docs in the same PR. | J | No automated oracle for doc freshness; a stale-doc check would need claim-by-claim parsing. | KEEP_SHORTENED |
| A05 | 17–17 | 426 | Checklist of at least which docs to update (README, PRODUCT, docs/*, plans, CLI, mobile). | R | All listed paths exist (README.md, PRODUCT.md, docs/ci.md, docs/linux.md, docs/releasing.md, docs/development.md, docs/devices.md, docs/plans/README.md, packages/cli/README.md); docs/README.md is the index. | KEEP_SHORTENED |
| A06 | 18–18 | 476 | Workflow/attestation/checksum/install.sh changes keep the 16-deliverable commands current and pass four local suites. | E | scripts/check-ci-policy.test.mjs:1733 asserts all 16 deliverables; check-ci-policy.test.mjs is already in npm run test:ci-policy (package.json:251); publish-github-release.test.mjs and install.test.mjs run in test:branding (package.json:79). | KEEP_SHORTENED |
| A07 | 19–19 | 216 | Platform claims must match host-platform-capabilities.ts and feature flags; version/pin claims must match package.json files. | R | main/services/host-platform-capabilities.ts:1-60; package.json:version 0.72.0, engines >=22.22; packages/cli/package.json 0.1.0. No automated doc-vs-code check exists. | KEEP_SHORTENED |
| A08 | 20–20 | 120 | Dated records (changelogs, TestFlight logs, release notes) are history: append, never rewrite. | J | Whether text is a dated record is contextual; no check. | KEEP |
| A09 | 21–21 | 138 | Fix a small out-of-scope stale claim, or note it in the PR description. | J | Scope judgement. | KEEP |
| A10 | 23–25 | 507 | UI work follows GUI.md and the graphical-* skills; Aiden keeps its own radii/palettes; styles.css + appearance.ts outrank gui/themes/; Timeless Grotesk unused. | R | GUI.md:7,17 states the same precedence; .agents/skills/{graphical-ui,graphical-convert,graphical-audit}/SKILL.md exist; renderer/styles.css:272-278; renderer/shared/appearance.ts. | KEEP_SHORTENED |
| A11 | 27–27 | 217 | Follow docs/design-guide.md for action shapes/tokens/a11y; reuse the shared squircle button. | R | docs/design-guide.md:5-34 (Reusable action shapes) already owns this, including renderer/styles.css:272 and ui.tsx Button. | KEEP_SHORTENED |
| A12 | 29–29 | 468 | Review docs/chatgpt-desktop-ui-inspiration.md and docs/chatgpt-ui-element-specimen.html before UI work; use semantic tokens. | R | Both files exist; docs/settings-design-system.md:3 repeats the same pointer. | KEEP_SHORTENED |
| A13 | 31–31 | 252 | No decorative borders/outlines on radio choice cards; always keep visible focus-visible rings. | J | Contrast/visual judgement; docs/design-guide.md:20-35 and 224-232 repeat it; no check detects a decorative border. | MOVE_TO_DOMAIN_DOC |
| A14 | 33–33 | 219 | Status colors stay in soft semantic fills; no colored decorative borders; non-text focus uses neutral ring. | J | Same judgment; duplicated at docs/design-guide.md:201-232 and docs/settings-design-system.md:51. | MOVE_TO_DOMAIN_DOC |
| A15 | 35–35 | 349 | Text-entry controls add no accent border/outline/ring on focus; keep resting border; non-text controls keep focus-visible. | E | scripts/check-aiden-rules.mjs:131 textInputFocusRing (rule registered at :660); docs/design-guide.md:229-231 repeats it. | REPLACE_WITH_CHECK |
| A16 | 37–37 | 323 | Settings follow docs/settings-design-system.md; use MemoryCardIcon for Memory; never add brain icons/illustrations. | E | scripts/check-aiden-rules.mjs:75 noBrainIcon (registered :659); docs/settings-design-system.md:179. | KEEP_SHORTENED |
| A17 | 41–41 | 960 | models.dev may be contacted only by models:refresh, dist/release, the foreground Update model catalogs action, and aiden catalog models-dev fetch; fixed endpoint, no credentials, cache display-only, never startup/background, price text only. | E | scripts/check-aiden-rules.mjs:195 networkAllowlist; main/services/models-dev-cache-core.test.ts:13,34,94 (fixed anonymous request, same-version cache, redirects rejected); renderer price text only is not covered by a single test. | KEEP_SHORTENED |
| A18 | 43–43 | 275 | Aiden no longer scores models; never contact OpenRouter benchmarks or Artificial Analysis; only delete-only cleanup may touch leftovers. | E | scripts/check-aiden-rules.mjs:185-193 bans the endpoints (:662); main/services/retired-model-scoring-cleanup-core.ts:1-22. | KEEP_SHORTENED |
| A19 | 45–45 | 977 | Image-generation catalogs are manual-only (OpenRouter/fal/Replicate fixed endpoints, no redirects, bounded); bundled lists; device-local cache; image keys only in aiden-internal:image-gen:* and never authorize chat. | E | main/services/image-generation/catalog-fetch.test.ts:54,67,94; credential-view.test.ts:6,29; runtime.test.ts:235; catalog-fetch.ts:106,122,276. | KEEP_SHORTENED |
| A20 | 47–47 | 892 | ACP harness runtimes (Antigravity) are manual-only: pinned release table, no runtime metadata fetch, download only on Install, isolated profile, no ~/.gemini. | E | main/services/antigravity/release.ts; definition.test.ts:32,49,84; auth.test.ts:110,165. | KEEP_SHORTENED |
| A21 | 49–49 | 70 | Bot computers (Lume and the macOS restore image) are manual-only. | H | Section lead-in for A22-A25. | KEEP |
| A22 | 51–52 | 569 | Lume ships at an exact pin, vendored binary only, telemetry/update env off, isolated HOME, every command names Aiden storage. | E | main/services/bot-computers/lume-binary.test.ts:17,79,107; lume-cli.test.ts:21,81; host.test.ts:254. | KEEP_SHORTENED |
| A23 | 53–53 | 269 | macOS restore image is pinned (URL/size/SHA-256), no redirects, downloaded only after Set up/Update base. | E | main/services/bot-computers/release.ts; integration/host tests cover setup gating. | KEEP_SHORTENED |
| A24 | 54–54 | 88 | Startup, listing, onboarding and background work never download/create/start a VM. | J | No single test asserts the absence of VM creation on every startup path; integration tests cover specific flows. | KEEP |
| A25 | 55–55 | 281 | A Bot computer starts only for its computer/computer_shell call, a routine, its Computer tab, or Open on sign-in; Set up/Update base/element control start the base computer only. | E | main/services/bot-computers/host.test.ts, integration.test.ts cover launch gating; Computer-tab and sign-in paths are renderer behavior. | KEEP_SHORTENED |
| A26 | 57–59 | 295 | Analytics/crash go only to the fixed PostHog US host via main/services/analytics/; see docs/analytics.md. | E | scripts/check-aiden-rules.mjs:188 (PostHog hosts); main/services/analytics/analytics-client.ts; docs/analytics.md exists. | MOVE_TO_DOMAIN_DOC |
| A27 | 61–61 | 374 | Only registry events/properties may be sent; never chats/prompts/replies/files/paths/credentials/free text; personless payload; random install ID. | E | main/services/analytics/analytics-core.ts:82,255-287; analytics-core.test.ts:60,73,115. | MOVE_TO_DOMAIN_DOC |
| A28 | 62–62 | 315 | Sending needs key + Usage data on + notice shown + no DO_NOT_TRACK/AIDEN_ANALYTICS=0; off sends one analytics_disabled and forgets the install ID. | E | main/services/analytics/analytics-consent.test.ts; analytics-service.test.ts. | MOVE_TO_DOMAIN_DOC |
| A29 | 63–63 | 564 | Key exists only in distribution builds from AIDEN_POSTHOG_PROJECT_KEY; dev/unpacked/Docker/tests/E2E never construct the client; CI launches set AIDEN_ANALYTICS=0. | E | main/services/analytics/analytics-build-config.ts; analytics-service.test.ts; packages/cli/tests/analytics.test.mjs:245 (no key => no transport). | MOVE_TO_DOMAIN_DOC |
| A30 | 64–64 | 1180 | Server analytics: own consent/install ID file, telemetry status\|on\|off, only aiden serve sends, CI sends nothing, re-read + cross-process lock, stop <=250 ms. | E | packages/cli/tests/analytics.test.mjs:107,120,160,202,212,228,269,290,315; packages/cli/src/server-analytics.ts. | MOVE_TO_DOMAIN_DOC |
| A31 | 65–65 | 327 | No feature flags, session replay, autocapture, heatmaps, surveys or renderer-side PostHog SDK; renderer only reads status/changes setting. | E | No renderer PostHog dependency (package.json has none); main/services/analytics owns sending. | MOVE_TO_DOMAIN_DOC |
| A32 | 66–66 | 409 | Crash reports cover crashes/uncaught errors only; message/type kept only from fixed allowlists in analytics-sanitize.ts, else Error. | E | main/services/analytics/analytics-sanitize.test.ts; analytics-crash-reporting.test.ts. | MOVE_TO_DOMAIN_DOC |
| A33 | 67–67 | 168 | Adding an event means registry + docs/analytics.md row + a test; Settings What's sent renders from the registry. | E | main/services/analytics/analytics-events.ts; docs/analytics.md; Settings sheet reads the registry. | MOVE_TO_DOMAIN_DOC |
| A34 | 69–71 | 430 | packages/cli is a self-contained serve-only package (own lockfile, no interactive TUI/print/RPC); see packages/cli/README.md. | R | packages/cli/package.json (own lockfile); packages/cli/README.md; no check forbids adding a TUI. | KEEP_SHORTENED |
| A35 | 73–73 | 297 | CLI bundle layout is a contract: dist/app/cli.js + generated dist/app/package.json (piConfig) nearest the bundle. | E | packages/cli/tests/bundle.test.mjs. | KEEP_SHORTENED |
| A36 | 74–74 | 124 | Pin pi packages exactly (same line as desktop) and upgrade only through replay evaluation. | R | package.json and packages/cli/package.json pin @earendil-works/* at 1.6.0; replay evaluation is process judgement. | KEEP_SHORTENED |
| A37 | 75–75 | 328 | CLI bundles main/services and renderer/shared directly; aidenRelativeTsRewritePlugin maps .js to .ts; no vendored copies. | R | packages/cli/scripts/build.mjs (aidenRelativeTsRewritePlugin). | KEEP_SHORTENED |
| A38 | 76–76 | 83 | CLI keeps the same manual-only models.dev posture. | E | scripts/check-aiden-rules.mjs:195 covers packages/cli code too. | KEEP_SHORTENED |
| A39 | 77–77 | 313 | npm --prefix packages/cli run type-check runs inside test:cli and before bundling in server-bundle.yml. | E | package.json:test:cli; .github/workflows/server-bundle.yml. | DELETE |
| A40 | 79–81 | 465 | Never wait on CI/PR comments in-turn (no sleep/gh watch loops); push then hand off to a watcher; follow the aiden-pr-ci skill. | J | Turn behavior cannot be checked; .agents/skills/aiden-pr-ci/SKILL.md owns the detail. | KEEP_SHORTENED |
| A41 | 82–82 | 145 | Update a shared PR branch by merging origin/main; never rebase/force-push a reviewed branch. | J | Git-history policy; no check. | KEEP |
| A42 | 83–83 | 631 | Before bot reviews/hosted CI, run the narrow local suites for touched surfaces. | E | Every listed script exists in package.json (type-check, type-check:e2e, lint, check:aiden-rules, test:ci-policy, test:diagnostics, test:linux-contracts). | KEEP_SHORTENED |
| A43 | 84–84 | 754 | Hosted PR CI topology: one Ubuntu linux-build bundle, macos-26 verify rebuilds C17 helpers, mac-e2e gate, cli-package skip, SHA-pinned caches; never ELECTRON_SKIP_BINARY_DOWNLOAD or cached DerivedData. | E | scripts/check-ci-policy.test.mjs (job topology, cache/pin assertions at :782-866, :1017); docs/ci.md:62-103. | KEEP_SHORTENED |
| A44 | 85–85 | 1068 | PR E2E selection expands reverse imports, stops at hubs, escalates high-fanout at 8+/25+, falls back to all; darwin-divergent specs stay off map.macos; hostOnly Computer Use; planMacE2E formula. | E | scripts/ci-related-tests.mjs:1216-1246; scripts/ci-e2e-spec-map.json (macos 11, hostOnly 1); scripts/check-ci-policy.test.mjs deletes on violations; docs/ci.md:208-299. | DELETE |
| A45 | 86–86 | 162 | A PR is mergeable only when CI is green on its exact head commit. | J | Process judgement; no check. | KEEP |
| A46 | 87–87 | 269 | Do not cancel main CI by hand; concurrency supersedes and the newest commit is the release baseline. | J | Process judgement. | KEEP |
| A47 | 88–88 | 264 | A flake that passes on rerun is still a bug; rerun at most once, record spec/symptom/link, never weaken timeouts/retries/fail-on-flaky. | J | Policy judgement; --fail-on-flaky-tests exists but the response to a flake is not checkable. | KEEP |
| A48 | 89–91 | 397 | Merge-conflict hotspots: union-resolve the root test chain; claim the next Remote revision only at merge and update iOS/Android/fixtures together. | J | Conflict resolution and revision claiming are judgement; the revision number itself is in protocol files. | KEEP |
| A49 | 92–92 | 269 | Before deleting a branch by hand, check no open PR uses it as baseRefName as well as headRefName. | J | GitHub API state; no repo check. | KEEP |
| A50 | 93–93 | 134 | Never delete a branch/worktree with uncommitted or unpushed work; check git status and remote tip first. | J | Safety judgement; no check. | KEEP |
| A51 | 95–97 | 879 | Add/extend tests for behavior changes; run relevant suites; Rust crates need fmt/test/clippy. | E | package.json:test:computer-use:native and test:linux-contracts run cargo fmt/test/clippy. | KEEP_SHORTENED |
| A52 | 98–102 | 1534 | Per-ecosystem test registration rules (JS/TS lanes, Playwright map+FILE_SECONDS, Swift targets, iOS -only-testing, CLI scripts.test). | E | scripts/ci-test-registry.mjs:26,48,1755,2006,2113,2551; scripts/ci-test-registry.json; enforced by npm run test:ci-policy (package.json:251). | DELETE |
| A53 | 104–104 | 179 | 'Contracts' means behavioral/API contracts (outputs, IPC register-and-invoke, rendered UI), not grepping production source. | J | Definition that guides test design; no check. | KEEP |
| A54 | 106–106 | 1886 | On a Mac run window-opening tests in a Cua Space via test:e2e:space; lists sync exclusions, Node/xvfb/CI, Space lifecycle, host-only cases, Linux steps. | R | scripts/cua-space-e2e.sh:3,13-17,23,51,75,125-140; docs/development.md:89-91 is the shorter copy. | KEEP_SHORTENED |
| A55 | 108–108 | 312 | Shared server contracts or transcript UI changes must be checked against both native clients with focused tests and mobile suites. | J | Cross-client review judgement; selection routing only partially covers it (scripts/ci-changes.mjs mirrored list). | KEEP |
| A56 | 110–110 | 358 | Tautological tests are harmful (assert the system under test, loop a constant list, assert a mock got what the test built). | J | Test-quality judgement with no mechanical oracle. | KEEP |
| A57 | 112–112 | 276 | Change-detector tests are harmful (exact className/JSX/keyframes/private setters/large snapshots). | J | Judgement; snapshots are sometimes legitimate. | KEEP |
| A58 | 114–114 | 386 | No regression test without a genuine behavioral gap; reproduce the user/API failure or provide an independent oracle. | J | Judgement. | KEEP |
| A59 | 116–116 | 825 | Do not add/extend source-grep tests; prefer real calls, rendering, E2E, or register-and-invoke; replace existing grep contracts when touched. | E | scripts/check-aiden-rules.mjs:273 noSourceGrepTest (registered :663). | REPLACE_WITH_CHECK |
| A60 | 118–118 | 290 | House-style test examples to emulate (chat-message-queue, portable-config-core, data-store.resilience, parser handler tests). | J | Taste/pattern guidance; the files exist. | KEEP |
| A61 | 120–122 | 547 | Update onboarding for setup-critical features; keep it concise, themed, and free of extra network calls. | J | Product judgement; onboarding tests cover specific flows only. | KEEP |
| A62 | 124–124 | 971 | Feature-tour bento: data-driven, shipped features only, hover/keyboard/reduced-motion preserved, code-drawn art per tile, skeleton text, oa-anim-* only, covered by the onboarding art test. | E | renderer/components/onboarding-feature-gallery.test.tsx (no <img>, code-drawn, keyboard, platform gating). | KEEP_SHORTENED |

### `CLAUDE.md` (10 B)

| ID | Lines | Bytes | Claim | Class | Evidence (verified) | Rec |
| --- | --- | ---: | --- | :---: | --- | --- |
| C01 | 1–1 | 10 | Claude reads AGENTS.md. | R | CLAUDE.md:1 is `@AGENTS.md`; no duplicate content. | KEEP |

### `ios/AGENTS.md` (10268 B)

| ID | Lines | Bytes | Claim | Class | Evidence (verified) | Rec |
| --- | --- | ---: | --- | :---: | --- | --- |
| I01 | 1–3 | 329 | Aiden On The Go is the native SwiftUI companion; desktop is authority; Hermex is a foundation only. | J | Product boundary judgement; ios/PROJECT_SPEC.md is the named authority. | KEEP_SHORTENED |
| I02 | 5–15 | 693 | Read AGENTS.md, PROJECT_SPEC.md, remote-access/bot guides, openapi.json and contract.json before changing mobile behavior; resolve conflicts at the narrower safety boundary; no Hermes WebUI fallback. | R | ios/PROJECT_SPEC.md, docs/aiden-on-the-go-remote-access.md, protocol/aiden-remote/v1/openapi.json, protocol/aiden-remote/v1/fixtures/contract.json all exist. | KEEP_SHORTENED |
| I03 | 17–19 | 165 | Keep the shipped mobile foundation/durable Bot behavior stable; new work follows PROJECT_SPEC and the current contract revision. | J | Stability judgement. | KEEP |
| I04 | 20–21 | 267 | Add focused XCTest + cross-platform contract coverage per slice; run full suites and review before merging; distinguish simulator from physical-device acceptance. | J | Process judgement; CI runs the suites but the distinction is human. | KEEP_SHORTENED |
| I05 | 22–22 | 63 | Preserve unrelated user changes and imported MIT attribution. | J | Judgement; THIRD_PARTY_NOTICES.md exists. | KEEP |
| I06 | 23–23 | 142 | New third-party dependencies need explicit approval; prefer Apple frameworks and locked dependencies. | J | Review judgement. | KEEP |
| I07 | 24–24 | 734 | Verify with terminal xcodebuild/xcrun against a named simulator/device; record destination; hardware behavior needs a physical device; CODE_SIGNING_ALLOWED=NO is not entitlement evidence. | J | Acceptance-evidence judgement; no repo oracle distinguishes a valid device run. | KEEP |
| I08 | 26–28 | 178 | Never invent endpoints/JSON shapes; change contract, fixture, TS tests and Swift tests together. | E | main/services/aiden-remote-protocol.test.ts:473 and fixture-driven tests; protocol/aiden-remote/v1/fixtures/contract.json is consumed by main + native tests. | KEEP_SHORTENED |
| I09 | 29–29 | 208 | Decode additive fields tolerantly but fail closed on missing identity/auth/capability/ownership/revision/sequence/expiry/precondition fields. | J | Security invariant; Swift tests cover some decoders but not every field family. | KEEP |
| I10 | 30–30 | 171 | Never send/persist credentials in URLs, App Group, App Intents, logs, Live Activities, fixtures, or source control; device credentials live in Keychain. | J | Security invariant; no repo-wide oracle over Swift/plist/log paths. | KEEP |
| I11 | 31–31 | 173 | LAN traffic uses hostname/cert validation plus the QR-pinned P-256 SPKI SHA-256; a matching pin never bypasses trust. | J | Security invariant; Swift trust delegate tests cover parts. | KEEP |
| I12 | 32–32 | 158 | The client never sends a free-form desktop path; workspace selections/identities use separate opaque server-issued capabilities. | J | Security/contract invariant. | KEEP |
| I13 | 33–33 | 113 | TCP/SSE loss never retries turn creation or abandons server-owned work; reconcile by stable IDs and sequence. | J | Durability invariant; protocol tests cover some supervisors. | KEEP |
| I14 | 34–34 | 169 | Workspace remote controls cannot mint Assistant/unattended authority, enable Computer Use, add a terminal, or widen a workspace chat's stored permission/tool contract. | J | Authority invariant; server tests cover capability narrowing partially. | KEEP |
| I15 | 35–35 | 307 | Bots use a separate main-owned Full/Custom policy; Full is default; OS permissions, global disables, approvals and Computer Use opt-in remain authoritative. | J | Security policy; bot-allowed/bot-access tests cover pieces. | KEEP_SHORTENED |
| I16 | 36–36 | 277 | No generic terminal or client-supplied shell endpoint; the desktop bot runtime may use its shell tool within policy, starting in the Bot home. | J | Security boundary; no oracle over the whole endpoint surface. | KEEP |
| I17 | 38–42 | 613 | Product boundaries: retain Hermex only where PROJECT_SPEC maps 1:1; no Kanban/Hermes-only panels; dictation/Read Aloud limits; Workspace permission lives in Workspace Settings. | J | Product judgement; PROJECT_SPEC.md is the authority. | KEEP_SHORTENED |
| I18 | 43–43 | 329 | App Intents are App-Group-cache-only; Live Activities are bounded last-known state; dictation/Read Aloud paths are fixed. | J | Product/security judgement. | KEEP_SHORTENED |
| I19 | 44–44 | 736 | One three-tab shell (Chats/Bots/Workspaces) + drawer; Inbox is a Chats filter; never hide a tab; Mac redesign deferred. | J | Owner decision recorded in code (AidenAppTab.barTabs); layout intent is judgement. | KEEP_SHORTENED |
| I20 | 45–46 | 640 | Durable Bot chats use AidenBotSessionChatView/Model; share components; one hidden Aiden-managed home per Bot, not a Git repo, path injected only by desktop. | R | ios/AidenOnTheGo/Features/Shell/*; main/services/bot home code. Structural rationale is R. | KEEP_SHORTENED |
| I21 | 47–47 | 3044 | TabView/.sidebarAdaptable + size-class layout, AidenTabDeck/AidenDock, aidenTabTask/aidenOnTabShown/AidenTabPresence, accessibility traits, iPhone Duo build with Xcode 27.1. | R | ios/AidenOnTheGo/Features/Shell/{AidenDock,AidenTabDeck,AidenAppNavigation,AidenAppShellView}.swift; ios/DEVELOPMENT.md:7 (Xcode 27.1). | KEEP_SHORTENED |
| I22 | 48–48 | 282 | Use the system Image Playground sheet; upload only the accepted normalized image as the canonical Bot photo; keep the semantic avatar path on unsupported devices. | J | Product/UX judgement; native behavior. | KEEP |
| I23 | 50–59 | 477 | Approved Apple identity: team, bundle, widget, App Group, Keychain service, URL scheme; old Hermes identifiers must not return. | R | ios/Config/Shared.xcconfig:8-14 (DEVELOPMENT_TEAM, APP_BUNDLE_IDENTIFIER, APP_GROUP_IDENTIFIER, KEYCHAIN_SERVICE, APP_URL_SCHEME). | KEEP_SHORTENED |

### `marketing/rive/aiden/AGENTS.md` (1479 B)

| ID | Lines | Bytes | Claim | Class | Evidence (verified) | Rec |
| --- | --- | ---: | --- | :---: | --- | --- |
| M01 | 1–9 | 321 | Rive project: prefer rive docs/schema over memory; never guess types/properties. | J | Tool-usage judgement; project has no automated check. | KEEP |
| M02 | 11–14 | 214 | Use rive schema and rive docs to look up types/properties. | R | Rive CLI usage; local project scope. | KEEP |
| M03 | 16–24 | 378 | After every edit run rive --verify and rive inspect --summary, then read the output. | J | Verification discipline; no repo check. | KEEP |
| M04 | 26–38 | 566 | Screenshot with --advance=1; preview with rive . in background; never rive push or an HTML/web runtime. | J | Tool constraints; rive push would upload to the user's account (safety judgement). | KEEP |

### `GUI.md` (4605 B)

| ID | Lines | Bytes | Claim | Class | Evidence (verified) | Rec |
| --- | --- | ---: | --- | :---: | --- | --- |
| G01 | 1–3 | 259 | GUI.md + skills implement the supplied Untitled theme in the app's own styling system. | H | Framework doc. | KEEP |
| G02 | 5–11 | 1254 | Keep GUI.md and gui/ at root; install the three skills; add a pointer to active agent instructions; fonts are references only. | R | .agents/skills/graphical-* exist; AGENTS.md:25 already carries the pointer; gui/themes.md. | KEEP_SHORTENED |
| G03 | 13–17 | 606 | gui/themes.md holds literal theme values; local active tokens take precedence after customization; read only needed sections. | R | gui/themes.md exists; AGENTS.md:25 states the same precedence. | KEEP_SHORTENED |
| G04 | 19–27 | 1324 | UI rules: find the active theme first; use existing vocabulary; no invented values; preserve refs/behavior; reuse components; preserve a11y/portals/shadows; preserve dependency versions. | J | Design judgement; duplicated by .agents/skills/graphical-ui/SKILL.md and gui/foundations.md. | KEEP_SHORTENED |
| G05 | 29–47 | 1162 | Read only what the task needs; reference/skill routing table. | R | gui/*.md files and .agents/skills/*/SKILL.md are the targets. | DELETE |

### `CONTRIBUTING.md` (2380 B)

| ID | Lines | Bytes | Claim | Class | Evidence (verified) | Rec |
| --- | --- | ---: | --- | :---: | --- | --- |
| K01 | 1–5 | 376 | Bug fixes/docs welcome; new features/UI/architecture need a Feature Request and design alignment first. | J | Contribution policy; not checkable. | KEEP |
| K02 | 7–12 | 547 | Before a PR: check existing issues, link bug issues, discuss features, one problem per PR. | J | Review policy. | KEEP_SHORTENED |
| K03 | 14–18 | 241 | Install with npm install && npm run dev; run test/type-check/lint before a PR. | E | package.json:dev, test, type-check, lint. | KEEP_SHORTENED |
| K04 | 20–26 | 240 | Scoped runs: test:ci:core-git, test:ci:runtime-subagents, test:ci:renderer-other. | E | All three scripts exist in package.json. | DELETE |
| K05 | 28–31 | 663 | UI PRs attach before/after screenshots and follow design docs; behavior changes update docs; shared contracts check ios/android; see AGENTS.md and docs/ci.md. | R | Duplicates AGENTS.md:15,27-37,108 and CONTRIBUTING's own links. | KEEP_SHORTENED |
| K06 | 33–38 | 313 | AI-assisted PRs: name the model, understand and test every change, no unverified AI summaries. | J | Disclosure/verification policy. | KEEP |

### `docs/design-guide.md` (45032 B)

| ID | Lines | Bytes | Claim | Class | Evidence (verified) | Rec |
| --- | --- | ---: | --- | :---: | --- | --- |
| D01 | 1–3 | 47 | Guide title. | H |  | KEEP |
| D02 | 5–34 | 3060 | Action shapes: shared Button/squircle, px table per surface, no new pill/circle variant, clipping only inside masks. | R | renderer/styles.css:272,278,648-666,840-858; renderer/components/ui.tsx Button variants. | KEEP_SHORTENED |
| D03 | 36–100 | 4434 | Approval card structure, wording, focus order, remembered scopes, risk tags, one-at-a-time stacking, status line. | R | renderer/components/chat-approval-card.tsx; approval-card-parts.tsx; tests cover card states. | KEEP_SHORTENED |
| D04 | 102–132 | 2328 | Scheduled-task approval card structure, wording, scroll behavior, revision 39 schedule card. | R | main/services/aiden-remote-approval-schedule.ts:23; main/services/aiden-remote-protocol.ts:143; renderer card tests. | KEEP_SHORTENED |
| D05 | 133–143 | 1676 | Untitled structure: motion, dialog sizes, borderless surfaces, filled fields, button padding, type steps. | R | renderer/styles.css tokens; ui.tsx Dialog sizes; appearance.ts type scale. | KEEP_SHORTENED |
| D06 | 144–199 | 3588 | Motion tokens, Reduce Motion attribute, generated-UI transitions, ToolbarPresence, presence/unmount semantics. | R | renderer/styles.css:332-334,595-596; renderer/lib/{appearance-runtime,use-presence,toolbar-presence}.ts(x). | KEEP_SHORTENED |
| D07 | 201–232 | 2033 | Color/fill pairs for WCAG AA, focus-visible via input modality, no decorative borders, no text-entry ring. | E | renderer/styles.css:363-371,457-465; renderer/lib/input-modality.ts; check-aiden-rules.mjs:131 (text-input-focus-ring). | KEEP_SHORTENED |
| D08 | 234–250 | 1172 | Every model/provider mark uses ProviderIcon; name models via resolveModelDisplay; iOS/Android parity. | R | renderer/components/provider-icon.tsx. | KEEP_SHORTENED |
| D09 | 252–270 | 1204 | Cache-first reads and optimistic writes; no indeterminate spinners; pending labels for irreversible actions. | J | Product behavior rule; tests cover specific screens, not the principle. | KEEP_SHORTENED |
| D10 | 272–276 | 815 | Agent activity uses shared activity marks; pass active={false} for terminal states; Hi-bit sprite exception. | R | docs/activity-marks.md; renderer activity-mark component. | KEEP_SHORTENED |
| D11 | 278–336 | 4099 | Inbox row layout, status pill, Dock/launcher count from inbox-state.ts, quick action, triage menus, undo toasts. | R | renderer/components/sidebar/chat-row.tsx; renderer/shared/inbox-state.ts. | KEEP_SHORTENED |
| D12 | 337–367 | 2128 | Layer stack tiers, useLayer Escape, hasOpenLayer, dismiss-key helpers, keepOpenWhileComposing. | R | renderer/lib/layer-stack.ts; renderer/lib/dismiss-key.ts; renderer/components/ui.tsx. | KEEP_SHORTENED |
| D13 | 369–387 | 1243 | Focus return via returnFocus(candidates, options); Dialog/AlertDialog behavior; one tooltip provider. | R | renderer/lib/focus-return.ts. | KEEP_SHORTENED |
| D14 | 389–433 | 2630 | Search/highlight via text-match, MatchText, debounced announcement, revealInList; long lists via list-limit; nested-interactive rule. | R | renderer/lib/{text-match,list-limit,reveal-in-list}.ts. | DELETE |
| D15 | 434–436 | 878 | Accessibility gate: tests/e2e/accessibility.spec.ts audits core surfaces with axe + aria snapshots. | R | tests/e2e/accessibility.spec.ts; tests/e2e/axe-gate.ts. | KEEP_SHORTENED |
| D16 | 438–457 | 1263 | Component sink: dev:sink on 4144, shared primitives, dev-only, coverage test fails on unlisted exports. | R | package.json:dev:sink; renderer/component-sink/component-sink.test.tsx. | KEEP_SHORTENED |
| D17 | 459–481 | 1364 | Reorder draft keyboard/pointer/announcer behavior. | R | renderer/lib/reorder-draft.ts. | DELETE |
| D18 | 483–512 | 1883 | Resize handle orientation/panel/3px keys/focus behavior. | R | renderer/lib/use-resize-handle.ts. | DELETE |
| D19 | 514–544 | 1981 | Composer @ mention picker behavior, ranking, chips, send formatting. | R | renderer/lib/composer-mentions.ts; renderer/components/composer-mention-picker.tsx. | DELETE |
| D20 | 546–565 | 1248 | Message history popover behavior and keys. | R | renderer/lib/composer-history.ts; renderer/components/composer-history-popover.tsx. | DELETE |
| D21 | 567–606 | 2639 | Collections: roving rows, typeahead, focus recovery, multi-select, selection bar, listener placement. | R | renderer/lib/{roving-rows,focus-recovery,use-row-selection,range-selection,bulk-delete}.ts. | DELETE |
| D22 | 608–654 | 2867 | Enforced rules: restates all eight check-aiden-rules rules, known gaps, and the allowance protocol. | E | scripts/check-aiden-rules.mjs:658-667 RULES + :640-654 allowlist behavior; scripts/aiden-rules-allowlist.json. | DELETE |
| D23 | 656–663 | 452 | Verification: exercise hover/focus/disabled/themes/narrow/overflow; extend button + Electron interaction tests. | R | Existing Playwright suites; described nowhere new. | KEEP_SHORTENED |

### `docs/settings-design-system.md` (52943 B)

| ID | Lines | Bytes | Claim | Class | Evidence (verified) | Rec |
| --- | --- | ---: | --- | :---: | --- | --- |
| S01 | 1–3 | 170 | Settings adapts Appearance + the two ChatGPT desktop UI references. | R | renderer/components/settings/appearance-settings.tsx; both reference docs exist. | KEEP_SHORTENED |
| S02 | 5–11 | 921 | Composition: SettingsPage/FieldSet/Field own headings, groups, separators; shared primitives; inputs keep resting border. | R | renderer/components/settings/settings-page.tsx; renderer/styles.css settings classes. | KEEP_SHORTENED |
| S03 | 12–23 | 2568 | Settings map: settings-section.ts is single source; URL section state; tab navigation/replace; scroll restoration; missing-section fallback; anchors. | R | renderer/shared/settings-section.ts:1-30,44,59,83,88,139,144,165,267. | KEEP_SHORTENED |
| S04 | 25–39 | 1405 | InfoHint policy: <=2 sentences, nothing clickable; longer text -> disclosure; controls/privacy/charges on the page; name topic. | J | Policy judgement about disclosure placement; specific items depend on product risk. | KEEP |
| S05 | 41–47 | 1118 | SettingsDisclosure folds: summary states contents, badge, defaultOpen behavior, destructive actions outside; group action in FieldSet. | R | renderer/components/ui.tsx SettingsDisclosure. | KEEP_SHORTENED |
| S06 | 49–53 | 921 | Tokens/adaptation: settings variables, 26/32 headings, soft surfaces, no outline, width-based row reflow, grid minmax. | R | renderer/styles.css .settings-responsive block. | DELETE |
| S07 | 55–55 | 2266 | Agent Slider section behavior (preview, templates, stops, undo, seeding, unreadable config). | R | renderer/components/settings/agent-slider-settings.tsx; main/handlers/providers.ts:403 (settings:setAgentSlider). | KEEP_SHORTENED |
| S08 | 57–59 | 411 | Provider connections: Connect AI / Connect another AI; Advanced catalogs/endpoints; errors beside the action. | R | renderer/components/settings/providers-*.tsx. | DELETE |
| S09 | 61–63 | 1272 | Theme tiles preview the mode's look; readAppliedAppearanceScheme; iOS/Android parity; three tests named. | E | appearance-settings.test.tsx; named iOS/Android tests exist. | KEEP_SHORTENED |
| S10 | 65–69 | 918 | Workspace labels: showWorkspacePaths/workspacePathFormat schema, display-only, stable duplicate IDs, full path for filesystem ops. | R | renderer/shared/appearance.ts; sidebar/picker code. | KEEP_SHORTENED |
| S11 | 71–73 | 1454 | Chat width preference values, CSS token mapping, padding fallback, v1 migration, radio-card treatment, settings-unification.spec.ts. | E | renderer/shared/appearance.ts:76,453,560,622; tests/e2e/settings-unification.spec.ts. | KEEP_SHORTENED |
| S12 | 75–79 | 1928 | Sidebar view picker (By workspace/Recent/Inbox), store sync, radio-card a11y, Dock badge switch, tests. | E | renderer/.../sidebar-view-picker.test.tsx; renderer/shared SidebarPreferences. | KEEP_SHORTENED |
| S13 | 81–83 | 1225 | Scheduled tasks While you're away: keep-awake row, live status push, unsupported-host hiding, tests. | E | renderer/components/settings/scheduled-tasks-settings.test.tsx. | KEEP_SHORTENED |
| S14 | 85–87 | 883 | Linux window frame: linuxTitleBar values, auto/Aiden/system, switch behavior, strict parsing, spec. | E | renderer/shared/appearance.ts; linux-window-controls.spec.ts. | KEEP_SHORTENED |
| S15 | 89–103 | 5581 | Aiden Live settings: vocabulary, dictation history, availability switches, LiveGuard authority, voice/look/chats/approvals/app-control groups. | R | renderer/components/settings/{dictation-*,aiden-live-*,live-*}.tsx; renderer/main/settings-view.tsx:194-195 (LiveGuard). | KEEP_SHORTENED |
| S16 | 105–112 | 1035 | Page notes: TTS groups, Skills search threshold, Providers hints, shortcuts recorder, Telegram reset, browser Done. | R | Corresponding settings components. | DELETE |
| S17 | 114–122 | 3032 | Connectors: heading/menu, directory cards/badges, encrypted-field wording, Composio service switch, local sealed-env review, iMCP signature checks. | E | main/services/mcp-launch-review-core.test.ts; mcp-field-secrets-core.test.ts. | KEEP_SHORTENED |
| S18 | 124–128 | 2147 | Apps using Aiden: capability gating, MCP server switch/status, app list, Add app radio cards, one-time token sheet, Revoke dialog. | R | renderer/components/settings/aiden-mcp-settings.tsx; main/services/aiden-mcp-server.ts. | KEEP_SHORTENED |
| S19 | 130–137 | 3237 | Workspace settings dialog: entry points, 860px dialog, tabs, per-tab fields, off-list storage, main-process enforcement across chats/subagents. | E | main/services/workspace-application-service.test.ts; config-store-core.test.ts (disabledSkills/disabledMcpServerIds). | KEEP_SHORTENED |
| S20 | 139–141 | 2878 | Context & Limits: compaction, prompt cache warming, 1-hour cache allowlist/trade-off, usage limits, spending limits; CLI has its own switch. | R | renderer/shared/prompt-cache-retention.ts; AppSettings fields in appearance/settings schema; docs/usage-limits-and-spending.md. | KEEP_SHORTENED |
| S21 | 143–149 | 5963 | A Bot's Settings tab: tab order, hero, groups, batching, tools, approvals pointer. | R | renderer/main/bots/bot-panel-header.tsx; bot-advanced.tsx. | KEEP_SHORTENED |
| S22 | 151–157 | 3470 | Hooks settings: page structure, status badges, approval digest, detail sheet, test/delete, proposal card, Add hook fields. | R | renderer/components/settings/hooks-settings.tsx. | KEEP_SHORTENED |
| S23 | 159–161 | 917 | Web pages: Read web pages switch, Cloudflare setup, extract mode, What leaves this device. | R | renderer/components/settings/web-page-settings.tsx. | DELETE |
| S24 | 163–165 | 695 | Scheduled tasks: chatCheckBacks row, desktop-only, search keywords. | R | renderer/components/settings/scheduled-tasks-settings.tsx. | DELETE |
| S25 | 167–175 | 2732 | Storage page: measurement, category list, largest worktrees/chats, destructive confirmations, kept rows, size labels. | E | npm run test:storage; docs/storage.md. | KEEP_SHORTENED |
| S26 | 177–179 | 203 | Use MemoryCardIcon for Memory; no brain glyphs/illustrations. | E | scripts/check-aiden-rules.mjs:75 noBrainIcon. | REPLACE_WITH_CHECK |
| S27 | 181–183 | 721 | Checks: test:settings-design, test:storage, settings-unification spec, agent-slider spec, accessibility audit. | E | package.json:test:settings-design, test:storage; tests/e2e/settings-unification.spec.ts. | DELETE |
| S28 | 185–192 | 479 | Composer context usage switch vs workspace strip; presentation only. | R | renderer/shared/appearance.ts showComposerContextUsage. | DELETE |
| S29 | 194–228 | 2393 | Work details modes/timing, busy send Queue/Steer, bot tool-activity switch, link row, platform scope. | R | renderer/shared/appearance.ts workDetails/busySendBehavior; renderer/settings components. | KEEP_SHORTENED |

### `docs/plans/README.md` (6611 B)

| ID | Lines | Bytes | Claim | Class | Evidence (verified) | Rec |
| --- | --- | ---: | --- | :---: | --- | --- |
| P01 | 1–5 | 390 | Plans dir tracks active/unshipped only; delete shipped plans; refresh date/version/revision pin. | J | Status header; the lifecycle rule duplicates AGENTS.md:11. | DELETE |
| P02 | 9–41 | 6019 | Active plan status tables. | H | Dated status record; not an agent rule. | KEEP |
| P03 | 45–49 | 202 | ADR index. | H | Pointer to docs/adr/. | KEEP |

### `docs/ci.md` (44608 B)

| ID | Lines | Bytes | Claim | Class | Evidence (verified) | Rec |
| --- | --- | ---: | --- | :---: | --- | --- |
| CI01 | 8–38 | 2213 | Change selection: seven areas, prose docs select nothing but AGENTS.md/design guide are not prose, main pushes are full, catalog-only PR. | E | scripts/ci-changes.mjs; scripts/ci-changes.test.mjs in test:ci-policy; scripts/check-ci-policy.test.mjs. | KEEP_SHORTENED |
| CI02 | 40–60 | 1579 | Required-job rules, main-run cancellation, manual dispatch groups. | E | scripts/ci-required.mjs; scripts/check-ci-policy.test.mjs. | KEEP_SHORTENED |
| CI03 | 64–88 | 1776 | Static/linux-build/verify topology and the commands each runs. | R | .github/workflows/ci.yml; package.json scripts. | KEEP_SHORTENED |
| CI04 | 89–103 | 1157 | Cache list and constraints: SHA-pinned actions, ELECTRON_SKIP_BINARY_DOWNLOAD never set, DerivedData uncached, 9 Rust instances. | E | scripts/check-ci-policy.test.mjs:782-866,1017; .github/workflows/ci.yml. | KEEP_SHORTENED |
| CI05 | 104–124 | 1606 | Apple/iOS job behavior; manual iOS UI allowlist budget; lane placement rule (macOS-only test -> macos lane). | E | scripts/ci-test-registry.json manualIosUiTests; check-ci-policy.test.mjs iOS assertions. | KEEP_SHORTENED |
| CI06 | 125–167 | 3045 | Registry invariants: one lane per file, explicit assignment, unknown hooks fail, per-ecosystem wiring, fail-closed allowlists. | E | scripts/ci-test-registry.mjs:26,29,1755,2006,2113,2551; and ci.md:164-167. | KEEP_SHORTENED |
| CI07 | 168–238 | 5321 | Parallel runner, flaky reporting, timing caches, macOS PR spec selection and shard scaling, hostOnly rules. | E | scripts/run-ci-tests.mjs; scripts/ci-related-tests.mjs:1216-1246; check-ci-policy.test.mjs:820-866,986. | KEEP_SHORTENED |
| CI08 | 239–309 | 5123 | Linux shards/packaging, Android, reverse-import unit selection, E2E map maintenance commands, doc-path dropping, rerun artifact. | E | scripts/ci-select-tests.mjs; scripts/ci-related-tests.mjs; scripts/check-ci-policy.test.mjs; package.json:test:ci-policy. | KEEP_SHORTENED |
| CI09 | 311–632 | 22788 | Measurement history, dated flake postmortems and run links. | H | Dated records; no agent instruction. | KEEP |

### `docs/releasing.md` (23495 B)

| ID | Lines | Bytes | Claim | Class | Evidence (verified) | Rec |
| --- | --- | ---: | --- | :---: | --- | --- |
| R01 | 1–13 | 834 | Public repo publishes source/signed binaries/updater metadata; electron-builder 26.15.3 backport and when to remove it. | R | package.json devDependencies electron-builder ^26.15.3; branding suite checks the backport. | KEEP_SHORTENED |
| R02 | 15–29 | 1085 | Model catalog refresh: dist/release.yml only; no post-merge bot; failed fetch keeps snapshot; live app only on Update model catalogs. | E | scripts/model-snapshot-core; main/services/models-dev-cache-core.test.ts; network-allowlist. | KEEP_SHORTENED |
| R03 | 31–43 | 1047 | Built-in model lists: pinned Pi + live pi.dev overlay revalidated at launch then hourly, 4h freshness; models:check advisory. | R | main/services/pi-remote-catalog.ts:20; main/services/pi-catalog-refresh.ts:53-65. | KEEP_SHORTENED |
| R04 | 45–105 | 5144 | Release behavior: RELEASES_ENABLED, exact SemVer, no tag reuse, gates, dist, latest-mac.yml, consumers, updater, rerun rules. | E | scripts/check-ci-policy.test.mjs assertReleaseStagingAndPublishPolicy (:1193); scripts/publish-github-release.test.mjs; release.yml. | KEEP_SHORTENED |
| R05 | 107–162 | 3671 | Artifact provenance: pinned actions/attest, 16 deliverables, install.sh gh 2.68+, attestation boundaries. | E | scripts/check-ci-policy.test.mjs:154,1733; install.sh:289-307; scripts/verify-renderer-csp.mjs. | KEEP_SHORTENED |
| R06 | 164–207 | 2376 | Operator verification command for SHA256SUMS/assets; checksum alone is not authentication; in-app updates check SHA-512 only. | J | Operator procedure; the command itself is illustrative and must be adapted. | KEEP_SHORTENED |
| R07 | 209–213 | 1271 | Production renderer CSP strips localhost from 5 entrypoints; file:// loading unchanged pending plan; entitlement sets exact. | E | scripts/verify-renderer-csp.mjs:7; resources/entitlements.*.plist; package verifier. | KEEP_SHORTENED |
| R08 | 214–229 | 1244 | macOS 27 beta launch-policy failure: diagnose without deleting app data; reinstall steps; record OS boundary. | J | Diagnostic judgement; OS behavior. | KEEP |
| R09 | 231–255 | 1798 | Physical Mac acceptance on a personal Mac Studio; do not install a persistent runner in a personal account; if needed, separate runner account rules. | J | Security/ops judgement. | KEEP_SHORTENED |
| R10 | 257–280 | 2080 | Release environment setup, secrets table, permissions, trigger, beta channel, never commit credentials. | E | check-ci-policy.test.mjs:177-190 (permissions), 1494+ (provenance); release.yml. | KEEP_SHORTENED |
| R11 | 281–286 | 291 | Version-line changes: bump package.json and package-lock.json exactly; never lower or reuse a tag. | E | scripts/check-ci-policy.test.mjs release policy; prepare-ci-release tests. | KEEP_SHORTENED |
| R12 | 287–293 | 2654 | Pullfrog pinned review runtime; refresh bootstrap command + pins + test:ci-policy; real review run required on change. | E | scripts/pullfrog-locked-runtime.test.mjs; scripts/check-ci-policy.test.mjs:1027. | KEEP_SHORTENED |

### `docs/development.md` (7957 B)

| ID | Lines | Bytes | Claim | Class | Evidence (verified) | Rec |
| --- | --- | ---: | --- | :---: | --- | --- |
| V01 | 1–22 | 762 | Architecture diagram and core technologies (Electron 43, React 19, TS, Vite, Tailwind, TanStack, Radix, Pi, Swift, Rust). | R | package.json deps: electron ^43.8.4, react ^19.1.1, vite ^8.0.2, tailwindcss ^4.2.2. | KEEP_SHORTENED |
| V02 | 24–31 | 954 | Requirements: macOS or glibc 2.34+ Linux, Node 22.22+ (CI pins 22.23.4), C17 toolchain, Rust components, Xcode 26+, signing identity for distribution. | R | package.json engines >=22.22; .github/workflows/ci.yml:47 node-version 22.23.4. | KEEP_SHORTENED |
| V03 | 33–44 | 884 | Run locally: npm install/dev; dev:sink; dev runtime separation; DEVELOPER_DIR override. | E | package.json:dev, dev:sink; scripts/prepare-macos-dev-runtime. | KEEP_SHORTENED |
| V04 | 46–70 | 1931 | Companion clients and headless server: iOS TestFlight only, Android attested debug APK with gh command, CLI serve-only. | E | scripts/check-ci-policy.test.mjs:199-240 (Android provenance); docs/linux.md:329-335. | KEEP_SHORTENED |
| V05 | 72–93 | 1696 | Verify changes: the suite list, scoped lanes, Cua Space on macOS / xvfb on Linux, new-target wiring through test:ci-policy. | E | package.json scripts; scripts/ci-test-registry.mjs; scripts/cua-space-e2e.sh. | KEEP_SHORTENED |
| V06 | 95–115 | 1730 | Package the app: package/package:verify/package:linux; dist vs dist:linux; release pointer; model metadata aliases. | E | package.json:package, package:linux, dist, dist:linux; docs/releasing.md. | KEEP_SHORTENED |

### `docs/linux.md` (19536 B)

| ID | Lines | Bytes | Claim | Class | Evidence (verified) | Rec |
| --- | --- | ---: | --- | :---: | --- | --- |
| L01 | 8–42 | 1921 | install.sh requires gh 2.68+ and SLSA verification for Linux and post-0.70.0 macOS; pre-0.70.0 behavior; --expected-commit/--user/--download-only/--plan. | E | install.sh:289-323; scripts/install.test.mjs in test:branding. | KEEP_SHORTENED |
| L02 | 74–91 | 1079 | Linux desktop requirements; refuse to save secrets on Electron basic_text; keyless local connections unaffected. | E | main/services/secure-storage-core.test.ts:9; main/services/secure-storage-core.ts:2. | KEEP_SHORTENED |
| L03 | 93–108 | 950 | On-device dictation models ship unpacked; Vulkan at runtime with CPU fallback; glibc floor. | R | packages and transcribe.cpp integration; no single check. | KEEP |
| L04 | 110–126 | 708 | Tailscale operator grant; Aiden scopes Serve to /api/aiden/v1; aiden remote check/service install. | R | main/services/tailscale*; scripts/test:tailscale-live. | KEEP_SHORTENED |
| L05 | 128–180 | 3604 | Linux platform behavior: parity list, title bar/menu, shortcuts, Vulkan/Wayland, editor discovery, badge count, keep-awake, Bot keyring authority fail-closed. | R | main/services/host-platform-capabilities.ts:1-60; Linux window/keep-awake code. | KEEP_SHORTENED |
| L06 | 182–225 | 4114 | Open work, watches, routine models, Live parity, omitted Mac-only features, dictation hold/toggle, model metadata offline claim. | U | main/services/host-platform-capabilities.ts:5-8 (computerUse/botComputers/appleFoundationModels false on Linux) supports omissions; but 'startup and ordinary reads stay offline' (:225) conflicts with the launch pi.dev overlay refresh (docs/releasing.md:33-37, main/services/pi-catalog-refresh.ts:53-65). | KEEP_SHORTENED |
| L07 | 227–279 | 2985 | Dictation paste tool order, dotool/ydotool requirements, paste methods, transcript never in argv. | E | main/services/dictation-paste-linux-core.test.ts:104-237 (argv/stdin at :147). | KEEP_SHORTENED |
| L08 | 281–327 | 2984 | Updates: deb/rpm via pkexec helper with digest/name/version checks, AppImage, SHA-512 feed only, SELinux metadata fail-closed, manual replacement, issue-report fields. | E | npm run test:linux-contracts; native/linux-managed-payload/src/trusted_path.rs; app-updater-linux tests. | KEEP_SHORTENED |
| L09 | 329–335 | 1191 | Headless server: aiden serve on Linux, systemd user service, workspace tool limits, durable-bots migration. | R | packages/cli/README.md; main services/cli-durable-bots.md. | KEEP_SHORTENED |

### `docs/devices.md` (21869 B inventoried; the rest is tutorial/history excluded by scope)

| ID | Lines | Bytes | Claim | Class | Evidence (verified) | Rec |
| --- | --- | ---: | --- | :---: | --- | --- |
| E01 | 1–6 | 638 | Simulator feature: macOS-only, AIDEN_EXPERIMENTAL_DEVICES flag, adapted from T3 (MIT). | R | main/services/host-platform-capabilities.ts; THIRD_PARTY_NOTICES.md. | KEEP_SHORTENED |
| E02 | 44–46 | 519 | Agent access: pinned agent-device, device_* tools, ask permission gates, subagents/bots/assistant excluded. | J | Tool-authority judgement; device-tools tests cover the tool set. | KEEP |
| E03 | 57–70 | 2234 | SSH hosts: system ssh BatchMode, contact only on explicit actions, forwarded loopback hub has no auth (known risk), agent never connects/installs. | J | Security warning about a documented residual risk; the forward behavior is in ssh-device-host.ts, but the risk acceptance is judgement. | KEEP |
| E04 | 72–80 | 1454 | Helper updates only on explicit action and approved helper; version reads touch disk only; prune under a lock. | R | main/services/devices/device-toolchain.ts; device-tool-maintenance.ts. | KEEP_SHORTENED |
| E05 | 94–94 | 729 | device_screenshot saveTo path containment: workspace or Downloads, symlink checks, held-descriptor write, ask first. | E | main/services/devices/device-save-path.ts:208; device-features tests. | KEEP_SHORTENED |
| E06 | 158–231 | 11679 | Internals: hub binds 127.0.0.1 behind a token proxy allowlist; device settings never proxied; four device_* tools; consent epochs; SSH tunnel known risk. | R | main/services/devices/device-hub-proxy.ts; device-service.ts; tests/e2e/environment-devices-*.spec.ts. | KEEP_SHORTENED |
| E07 | 250–285 | 4616 | Tests and phone viewer: test:devices, E2E fakes, acceptance script, mobile grant/stream constraints. | E | package.json:test:devices; tests/e2e/environment-devices-*.spec.ts; scripts/devices-acceptance.mjs. | KEEP_SHORTENED |

### `README.md` (475 B inventoried; the rest is tutorial/history excluded by scope)

| ID | Lines | Bytes | Claim | Class | Evidence (verified) | Rec |
| --- | --- | ---: | --- | :---: | --- | --- |
| RM1 | 80–87 | 202 | Development quick start (npm install && npm run dev) and the development-guide link. | R | package.json:dev; docs/development.md. | KEEP_SHORTENED |
| RM2 | 88–88 | 126 | Contributing link plus the bug-fix/feature-request policy. | J | Duplicates CONTRIBUTING.md:5 and its link. | DELETE |
| RM3 | 89–90 | 147 | Security policy and license links. | H | SECURITY.md, LICENSE. | KEEP |

## 3. Counts by class and bytes

| Class | Clusters | Bytes | Share of inventoried bytes |
| --- | ---: | ---: | ---: |
| R | 69 | 112896 | 42.0% |
| E | 67 | 95399 | 35.5% |
| H | 8 | 29678 | 11.0% |
| J | 57 | 26893 | 10.0% |
| U | 1 | 4114 | 1.5% |
| **Total** | **202** | **268980** | 100% |

Per file:

| File | Clusters | Inventoried bytes |
| --- | ---: | ---: |
| `AGENTS.md` | 62 | 27712 |
| `CLAUDE.md` | 1 | 10 |
| `ios/AGENTS.md` | 23 | 10268 |
| `marketing/rive/aiden/AGENTS.md` | 4 | 1479 |
| `GUI.md` | 5 | 4605 |
| `CONTRIBUTING.md` | 6 | 2380 |
| `docs/design-guide.md` | 23 | 45032 |
| `docs/settings-design-system.md` | 29 | 52943 |
| `docs/plans/README.md` | 3 | 6611 |
| `docs/ci.md` | 9 | 44608 |
| `docs/releasing.md` | 12 | 23495 |
| `docs/development.md` | 6 | 7957 |
| `docs/linux.md` | 9 | 19536 |
| `docs/devices.md` | 7 | 21869 |
| `README.md` | 3 | 475 |

Headline: **69 R clusters (113 KB) restate code or config**, and **67 E clusters (95 KB) are already enforced** by `scripts/check-aiden-rules.mjs`, `scripts/ci-test-registry.mjs`, `scripts/check-ci-policy.test.mjs`, Playwright, or focused unit tests. Only 57 J clusters (26.3 KB) and 8 H clusters (29.0 KB) are not reducible this way.

## 4. Top 15 DELETE / REPLACE_WITH_CHECK candidates

Ranked by bytes removed.

| Rank | ID | Location | Bytes saved | Rec |
| ---: | --- | --- | ---: | --- |
| 1 | D22 | `docs/design-guide.md:608–654` | 2867 | DELETE |
| 2 | D21 | `docs/design-guide.md:567–606` | 2639 | DELETE |
| 3 | D14 | `docs/design-guide.md:389–433` | 2630 | DELETE |
| 4 | D19 | `docs/design-guide.md:514–544` | 1981 | DELETE |
| 5 | D18 | `docs/design-guide.md:483–512` | 1883 | DELETE |
| 6 | A52 | `AGENTS.md:98–102` | 1534 | DELETE |
| 7 | D17 | `docs/design-guide.md:459–481` | 1364 | DELETE |
| 8 | D20 | `docs/design-guide.md:546–565` | 1248 | DELETE |
| 9 | G05 | `GUI.md:29–47` | 1162 | DELETE |
| 10 | A44 | `AGENTS.md:85–85` | 1068 | DELETE |
| 11 | S16 | `docs/settings-design-system.md:105–112` | 1035 | DELETE |
| 12 | S06 | `docs/settings-design-system.md:49–53` | 921 | DELETE |
| 13 | S23 | `docs/settings-design-system.md:159–161` | 917 | DELETE |
| 14 | A59 | `AGENTS.md:116–116` | 825 | REPLACE_WITH_CHECK |
| 15 | S27 | `docs/settings-design-system.md:181–183` | 721 | DELETE |

All 24 candidates together save **26,001 B**. The 15 above save **22,795 B**.

### AGENTS.md quick wins (always-on bytes, weighted higher)

| ID | Lines | Bytes | Rec | What goes |
| --- | --- | ---: | --- | --- |
| A52 | 98–102 | 1534 | DELETE | Per-ecosystem test registration rules (JS/TS lanes, Playwright map+FILE_SECONDS, Swift targets, iOS -only-testing, CLI scripts.test). |
| A30 | 64–64 | 1180 | MOVE_TO_DOMAIN_DOC | Server analytics: own consent/install ID file, telemetry status\|on\|off, only aiden serve sends, CI sends nothing, re-read + cross-process lock, stop <=250 ms. |
| A44 | 85–85 | 1068 | DELETE | PR E2E selection expands reverse imports, stops at hubs, escalates high-fanout at 8+/25+, falls back to all; darwin-divergent specs stay off map.macos; hostOnly Computer Use; planMacE2E formula. |
| A59 | 116–116 | 825 | REPLACE_WITH_CHECK | Do not add/extend source-grep tests; prefer real calls, rendering, E2E, or register-and-invoke; replace existing grep contracts when touched. |
| A29 | 63–63 | 564 | MOVE_TO_DOMAIN_DOC | Key exists only in distribution builds from AIDEN_POSTHOG_PROJECT_KEY; dev/unpacked/Docker/tests/E2E never construct the client; CI launches set AIDEN_ANALYTICS=0. |
| A32 | 66–66 | 409 | MOVE_TO_DOMAIN_DOC | Crash reports cover crashes/uncaught errors only; message/type kept only from fixed allowlists in analytics-sanitize.ts, else Error. |
| A27 | 61–61 | 374 | MOVE_TO_DOMAIN_DOC | Only registry events/properties may be sent; never chats/prompts/replies/files/paths/credentials/free text; personless payload; random install ID. |
| A15 | 35–35 | 349 | REPLACE_WITH_CHECK | Text-entry controls add no accent border/outline/ring on focus; keep resting border; non-text controls keep focus-visible. |
| A31 | 65–65 | 327 | MOVE_TO_DOMAIN_DOC | No feature flags, session replay, autocapture, heatmaps, surveys or renderer-side PostHog SDK; renderer only reads status/changes setting. |
| A28 | 62–62 | 315 | MOVE_TO_DOMAIN_DOC | Sending needs key + Usage data on + notice shown + no DO_NOT_TRACK/AIDEN_ANALYTICS=0; off sends one analytics_disabled and forgets the install ID. |
| A39 | 77–77 | 313 | DELETE | npm --prefix packages/cli run type-check runs inside test:cli and before bundling in server-bundle.yml. |
| A26 | 57–59 | 295 | MOVE_TO_DOMAIN_DOC | Analytics/crash go only to the fixed PostHog US host via main/services/analytics/; see docs/analytics.md. |
| A13 | 31–31 | 252 | MOVE_TO_DOMAIN_DOC | No decorative borders/outlines on radio choice cards; always keep visible focus-visible rings. |
| A14 | 33–33 | 219 | MOVE_TO_DOMAIN_DOC | Status colors stay in soft semantic fills; no colored decorative borders; non-text focus uses neutral ring. |
| A33 | 67–67 | 168 | MOVE_TO_DOMAIN_DOC | Adding an event means registry + docs/analytics.md row + a test; Settings What's sent renders from the registry. |

That is **8,192 B (29.6%) of AGENTS.md** removable without losing a judgment rule: 3,632 B of analytics prose moves to `docs/analytics.md`, 2,915 B of CI/test-registry detail deletes against `docs/ci.md` + the registry script, 1,174 B of rule restatements become check pointers, and 471 B of UI rule text moves to `docs/design-guide.md`.

### Duplicated claim groups (quantified)

| Rule set | Copies | Bytes |
| --- | --- | ---: |
| Test registration per ecosystem | `AGENTS.md:97–102` (2,404) + `docs/ci.md:125–167` (3,045) + `docs/development.md:93` (~550) | 3 surfaces, ~6.0 KB |
| PR E2E map/FILE_SECONDS/shard rules | `AGENTS.md:85` (1,068) + `docs/ci.md:208–238,282–291` (3,061) | 2 surfaces, 4.1 KB |
| Cua Space E2E runner | `AGENTS.md:106` (1,886) + `docs/development.md:89–93` (764) | 2 surfaces, 2.7 KB |
| UI action shapes/tokens/focus/borders | `AGENTS.md:25–37` (2,322) + `GUI.md:19–27` (1,324) + `docs/design-guide.md:5–34,133–143,201–232` (6,769) + `docs/settings-design-system.md:5–11,49–53` (1,842) | 4 surfaces, 12.3 KB, plus `gui/*.md` and 3 skills |
| `check-aiden-rules` rule descriptions | `docs/design-guide.md:608–654` (2,867) restates `scripts/check-aiden-rules.mjs:658–667` | 2 copies |
| Analytics privacy contract | `AGENTS.md:57–67` (4,103) vs `docs/analytics.md` | 2 copies |

## 5. Contradictions and stale claims

1. **`docs/ci.md:112–114` — stale count.** "the remaining 59 `AidenShellUITests` scenario methods stay in `manualIosUiTests`". Actual: `scripts/ci-test-registry.json` `manualIosUiTests` contains **80** `AidenShellUITests/<method>` entries, and `.github/workflows/ci.yml` runs 2 methods (`testShellLaunchesForEveryScenario`, `testUnpairedChatsOffersPairingAndExplainsInvalidManualInput`). Replace the number with "every other scenario method" (or 80); otherwise it rots again.
2. **`docs/linux.md:222–225` contradicts the shipped overlay refresh.** It says provider inventories "may refresh only from the provider services the user has configured" and "startup and ordinary reads stay offline". But `docs/releasing.md:33–37` says the app revalidates the pi.dev overlay **at launch** and checks hourly, and the code does exactly that: `main/services/pi-remote-catalog.ts:20` (4 h freshness), `main/services/pi-catalog-refresh.ts:49–65`, and `main/services/provider-registry.ts:352,375–384` (startup hydration/refresh). This is class **U**; scope the sentence to models.dev and the device-local display cache.
3. **`AGENTS.md:7` — the `.memory/` gitignore claim is only half true.** `.gitignore:23` ignores the directory, but 20 `.memory/*.md` files are tracked (`git ls-files .memory`), so edits to existing playbooks *are* committed while new files are not. The "do not create new per-PR files" half has no check. Clarify: existing playbooks tracked; new files ignored and discouraged.
4. **`CONTRIBUTING.md` is missing a section its own code cites.** `ios/Config/Shared.xcconfig:6` tells contributors: "never edit this file or project.pbxproj to sign with your own Apple team. Create Config/Local.xcconfig … see CONTRIBUTING.md ('Code signing for contributors')". `CONTRIBUTING.md` (38 lines) has no signing or iOS section. Restore the section or fix the comment.
5. **`AGENTS.md:18` duplicates a suite it already requires.** It lists `node --test scripts/check-ci-policy.test.mjs` separately, but that file is inside `npm run test:ci-policy` (`package.json:251`). Similarly `node --test scripts/publish-github-release.test.mjs` and `install.test.mjs` are inside `test:branding` (`package.json:79`), not `test:ci-policy`. Merge into two commands.
6. **`AGENTS.md:85` and `docs/ci.md:222–223` embed a measurement in a rule.** "1 runner at 374s today" is a snapshot of Darwin spec weights; both copies will drift independently. The formula (`Math.min(shardCount, Math.max(1, Math.ceil(plannedSeconds / 900)))`, `scripts/ci-related-tests.mjs:1243`) is the durable part; the 374 s should be a dated note.
7. **`AGENTS.md:41` vs `docs/releasing.md:31–43` — manual-only wording is too broad.** `AGENTS.md` says model metadata is manual-only and never polled in the background; the pinned Pi + pi.dev overlay is fetched at launch and hourly. The network allowlist (`scripts/check-aiden-rules.mjs:185–193`) covers models.dev/PostHog/fal/Replicate/OpenRouter but **not** pi.dev, so the guarantee is split across two docs. Say "models.dev and the image-generation catalogs are manual-only; the pinned pi.dev overlay refreshes in the background."
8. **`docs/plans/README.md:5` pins are accurate today, not durable.** `v0.72.0` (`package.json:version`), Remote revision 72 (`main/services/aiden-remote-protocol.ts:475`), Pi 1.6.0 (root and CLI pins) all match. Keep, but this line will silently rot; the refresh discipline in the same file is doing the work.
9. **`GUI.md:7` is a vendored framework instruction that no longer applies.** It tells the reader to "add a short pointer to the project's active agent instructions"; `AGENTS.md:25` already has that pointer. It also asks to keep `gui/` at the root, which is done. This is harmless but is duplication, not a rule for this repo.

## 6. Claims that must survive because no automated oracle exists

- **PR/git safety:** merge `origin/main` rather than rebase/force-push (`AGENTS.md:82`); mergeable only on exact-head green (86); never cancel main CI by hand (87); flake policy (88); conflict hotspots and Remote-revision claim timing (89–91); `baseRefName` check before branch deletion (92); never delete unpushed work (93).
- **Test philosophy:** tautological tests (110), change-detector tests (112), no regression test without a behavioral gap (114). None is checkable, and all three prevent real damage.
- **Bot-computer startup boundary:** "startup, listing, onboarding and background work never download, create or start a VM" (`AGENTS.md:54`). Tests cover individual flows; no test asserts absence across every startup path.
- **iOS security invariants:** credentials never in URLs/App Group/App Intents/logs/Live Activities/fixtures (`ios/AGENTS.md:30`); fail-closed decoding of identity/auth/capability/ownership/revision/sequence/expiry/preconditions (29); no free-form desktop path (32); TCP/SSE loss never retries turn creation (33); workspace controls cannot widen authority (34); no generic terminal endpoint (36). `AidenRemotePhase0Tests.swift:70–77` covers pin/CA/host/expiry but not the full invariant list.
- **SSH simulator tunnel risk:** the forwarded hub is open to every local process (`docs/devices.md:68,222`). This is a documented residual risk, not a behavior a test can prove.
- **Disclosure placement:** privacy/charges/unattended-authority text belongs on the page, not in an `InfoHint` (`docs/settings-design-system.md:25–39`). No check decides whether a disclosure is adequate.
- **Onboarding judgement:** update onboarding for setup-critical features and keep the tour limited to shipped value (`AGENTS.md:120–122`).
- **Cross-client review:** shared server contracts and transcript UI need both native clients inspected (`AGENTS.md:108`); routing only partially enforces this.
- **Project-memory/plans/doc-freshness conventions** (`AGENTS.md:5–21`): judgment about what is durable, shipped, or stale.

## 7. Summary (10 lines)

1. The 15 in-scope files hold 301 KB; 202 claim clusters cover 263 KB of it (tutorial/history sections excluded by scope).
2. 69 clusters (113 KB, 42%) merely restate code/config, and every one has a real source file cited in the JSON.
3. 67 clusters (95 KB, 36%) are already enforced; the largest owners are `check-aiden-rules`, `ci-test-registry`, `check-ci-policy.test.mjs`, and the analytics/image/antigravity/Lume test suites.
4. The single biggest delete is `docs/design-guide.md:608–654` (2,867 B), a prose copy of the eight `check-aiden-rules` rules.
5. On the always-on surface, **8,192 B of AGENTS.md (29.6%)** can go with zero loss of judgment: 3,632 B of analytics moves to `docs/analytics.md`, 2,915 B of CI/test-registry detail deletes against `docs/ci.md`, 1,174 B becomes check pointers, and 471 B of UI rules moves to `docs/design-guide.md`.
6. Four rule sets are duplicated 2–4 times: test registration (~6.0 KB), E2E selection (~4.1 KB), Cua Space (~2.7 KB), and UI action/token rules (~12.3 KB plus skills).
7. Real stale claims: the "59" iOS methods (now 80), and linux.md's "startup stays offline" versus the shipped pi.dev launch/hourly refresh.
8. Two governance gaps: CONTRIBUTING.md is cited for an iOS signing section it no longer has, and AGENTS.md's `.memory` gitignore claim hides that 20 playbooks are tracked.
9. 57 J clusters (26.3 KB) are irreducible; the PR/CI, test-philosophy, iOS-security, VM-startup and disclosure-placement rules are listed in §6 and must not be pruned.
10. Recommended order: delete §4 rows, then MOVE the analytics block, then shorten the duplicated CI blocks to pointers, then fix §5.1–§5.4; re-run `npm run test:ci-policy` and `npm run check:aiden-rules` after any doc that names a script changes.
