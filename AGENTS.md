# Aiden Agent

Aiden Agent is a privately owned Electron application. Its only source repository is `https://github.com/sambitcreate/aiden-agent`.

## Docs and memory

`.memory/` holds subsystem playbooks, not diaries, dated logs, or copies of `docs/`. Update one only for a durable trap; the existing playbooks are tracked in an otherwise ignored folder. Active plans live in `docs/plans/README.md`: update status as milestones land and delete a shipped plan after its guide is updated. `npm run test:ci-policy` checks the playbook index, plan index, and the plan header's version, Pi pin, and Remote API revision.

Every behavior, platform, command, version, contract, CI, or release change updates the affected docs in the same PR. Platform claims follow `main/services/host-platform-capabilities.ts`; versions and pins follow the manifests. Append to dated records; fix small out-of-scope staleness or note it in the PR.

## UI

Follow `GUI.md`, `docs/design-guide.md`, and `docs/settings-design-system.md`, and use the project's existing tokens and shared components. `renderer/styles.css` and `renderer/shared/appearance.ts` outrank reference snapshots. Do not invent colors, spacing, radii, shadows, or motion values, and do not decorate choices or statuses with outlines: use the control, semantic fills, labels, and icons. Keep non-text keyboard focus visible. Read `docs/chatgpt-desktop-ui-inspiration.md` and `docs/chatgpt-ui-element-specimen.html` before adding or restyling a component, and use the `graphical-*` skills for UI work.

## Network and privacy

models.dev, image catalogs, agent harness runtimes, Bot computers, and Bot computer Linux images are manual-only: fixed endpoints or pinned URLs, downloads only on explicit user action, and no VM/agent start from listing, startup, or onboarding; image-generation keys stay in their own namespace and never authorize chat. The one exception is the pinned pi.dev model overlay, refreshed at launch and hourly. A list price is display-only and never routes models. A Bot computer may also start for its call, a routine, its Computer tab, or the sign-in card; Set up and Update base start the base computer only. Usage and crash data go only to the fixed PostHog US host through `main/services/analytics/`; only registry events may be sent, never chats, prompts, files, paths, credentials, or free text, and the key exists only in distribution builds. Mobile push alerts go only to the fixed origin in `main/services/push/push-relay-origin.ts` (`redirect: "error"`, 5 s timeout, no retries, `AIDEN_PUSH=0` kill switch), opt-in per paired phone (`push:alerts`), sending only `{token, kind, thread, pairing, sealed}` to a stateless relay that stores nothing; startup alone never sends pushes and tests inject a fake sender.

## CLI

`packages/cli` is a self-contained npm package with its own lockfile: the `aiden serve` server, its admin commands, and `aiden run`, which does one task and exits through the same turn code as serve. It has no interactive TUI, Pi print mode, or RPC mode. Keep `dist/app/cli.js` and the generated `dist/app/package.json` (`piConfig`) as the nearest package.json, pin pi packages exactly to the desktop line, and bundle shared `main`/`renderer` sources rather than vendoring them. Its lint script runs the repository root ESLint install and `eslint.config.js`, so lint needs the root install too.

## Pull requests

Never wait on CI or comments inside your turn; push, enable auto-merge if asked, hand off to a watcher, and end. Merge `origin/main` into a shared branch; never rebase or force-push one under review (across a formatting normalization commit, resolve conflicts in the merge commit, run `npm run format`, and confirm `npm run format:check` passes; bulk formatting commits live in `.git-blame-ignore-revs`). Merge only on exact-head green, never cancel `main` CI by hand, rerun a failed job at most once, and record a flake instead of weakening a check. After merging `main`, recheck the root `package.json` test chain and the Aiden Remote revision (update iOS, Android, and fixtures together). Check `baseRefName` before deleting a branch, and never delete uncommitted or unpushed work.

## Tests

Test behavior, not implementation: no tautologies, change detectors, or regression tests without a real behavioral gap. Prefer calling the real function, rendering, Playwright, and register-and-invoke over grepping production source. Add coverage for changed behavior and run the narrow suite first. Register new test files and standalone `*-smoke.*` scripts per the repo policy (`npm run test:ci-policy` checks registry lanes, `workflowScripts` `platforms`/`areas` scopes, `macos`-lane placement for Darwin-divergent unit tests, and that every `main/` and `renderer/` file either matches a behavioral unit suite or falls back to `mode: "all"` without supplemental contract/policy/packaging suites masking it; run `npm run test:workflow-script-worker-smoke` after workflow sandbox changes). Mobile contract changes are checked against both iOS and Android consumers. On a Mac, run window-opening tests in a Cua Space with `npm run test:e2e:space`, not on the host.

## Checks

Run `npm run verify:static` (`npm run test:ci-policy`, `npm run format:check`, `npm run type-check`, `npm run type-check:e2e`, `npm run type-check:cli`, `npm run check:rust`, `npm run lint`, `npm run check:aiden-rules`, and `npm run check:frozen-migrations`; `npm run format` writes oxfmt fixes), plus the narrow `test:*` suite for the code you touched (`npm run test:cli` also runs `packages/cli` lint); for faster local iteration, use `npm run type-check:main`, `npm run type-check:renderer`, `npm run test:changed`, or `npm run test:related -- <paths>`; `npm install` configures `.githooks` (`pre-commit` and `pre-push`) automatically. Run `npm run audit:deps` locally to reproduce the OSV-Scanner dependency vulnerability audit against `osv-scanner.toml` across root npm, `packages/cli`, Rust, Android, and iOS lockfiles without adding network calls to offline `verify:static`. For Android changes, `cd android && ./gradlew :app:testDebugUnitTest :app:lintDebug :app:lintRelease :app:assembleRelease :app:compileDebugAndroidTestKotlin` enforces zero Kotlin compiler warnings (`aidenAllWarningsAsErrors` defaults to `true`; bypass only temporarily with `-PaidenAllWarningsAsErrors=false`) and zero deterministic Android Lint warnings; `npm run test:ci-policy` pins the informational lint set and rejects baselines, `disable`, and `lintConfig`. For Swift changes on macOS, run `npm run lint:swift` (`xcrun swift format lint --strict --recursive --configuration .swift-format` across `ios/` and `native/`; `npm run format:swift` applies formatting fixes), plus `npm run test:native`, `npm run test:form-fill:native`, `npm run build:native`, and `node scripts/build-imcp-launcher.mjs` (all enforce `-warnings-as-errors`, and `ios/AidenOnTheGo.xcodeproj` enables target-scoped `SWIFT_TREAT_WARNINGS_AS_ERRORS = YES` and `GCC_TREAT_WARNINGS_AS_ERRORS = YES` on the four local iOS targets).

## Onboarding

When a change affects first-run setup, provider configuration, profile data, permissions, privacy, or core workspace capabilities, update onboarding at the right moment. Keep it concise and themed, preserve motion and focus, and add no network calls beyond the explicit actions the user chooses.
