# Aiden Agent

Aiden Agent is a privately owned Electron application. Its only source repository is `https://github.com/sambitcreate/aiden-agent`.

## Project memory and plans

`.memory/` holds the fixed set of subsystem playbooks indexed in [`.memory/README.md`](.memory/README.md). It is in `.gitignore` and the existing playbooks are force-added: do not add per-PR diaries, dated logs, or copies of `docs/*.md`, and update a playbook only for a durable invariant, trap, or runbook. Active plans live in [`docs/plans/README.md`](docs/plans/README.md); update their rows as milestones land, delete a plan once it ships (after updating the relevant `docs/` guide), and keep no `completed/` archive. `npm run test:ci-policy` checks the playbook index, plan index, and the plan header's version, Pi pin, and Remote API revision.

## Keeping docs current

Every change that alters behavior, platform support, commands, settings, versions, contracts, CI workflows, or release facts updates the affected docs in the same PR. Search the docs for claims the change makes stale before finishing.

- Check at least `README.md`, `PRODUCT.md`, the relevant `docs/*.md` guide, `docs/plans/README.md` rows, `packages/cli/README.md`, and mobile docs/App Store metadata.
- Platform claims match `main/services/host-platform-capabilities.ts` and the feature flags; version and pin claims match the root and CLI manifests.
- Dated records (changelogs, TestFlight logs, release notes) are history: append, don't rewrite. Fix a small out-of-scope stale claim or note it in the PR.

## UI design

For UI work, follow `GUI.md` and use `graphical-ui`, `graphical-convert`, or `graphical-audit` from `.agents/skills/`. [`docs/design-guide.md`](docs/design-guide.md) owns action shapes, semantic tokens, and accessibility; [`docs/settings-design-system.md`](docs/settings-design-system.md) owns Settings. The definitions in `renderer/styles.css` and `renderer/shared/appearance.ts` outrank the `gui/themes/` snapshot, and Aiden keeps its own radii and preset palettes rather than copying the reference theme. Read both `docs/chatgpt-desktop-ui-inspiration.md` and `docs/chatgpt-ui-element-specimen.html` before adding or restyling a component, and adapt them to the existing visual language. Do not put decorative borders or outlines on radio choice cards or status controls: selection and status come from the radio, semantic fills, labels, and icons, and non-text keyboard focus keeps the visible neutral focus ring. `npm run check:aiden-rules` enforces the mechanical subset (text-entry focus, brain icons, motion literals, network owners, source-grep tests).

## Network posture

models.dev may be contacted only by `npm run models:refresh`, the release/dist refresh, the foreground **Update model catalogs** action, and `aiden catalog models-dev fetch`: a fixed endpoint without credentials, display-only caches, never startup, background, or onboarding. A list price is display-only and never orders, seeds, or routes models. The one network exception is the pinned pi.dev model overlay, which refreshes at launch and then hourly. Image-generation catalogs, agent harness runtimes, Lume, and the macOS restore image are also manual-only: fixed endpoints or pinned source URLs, downloads only on explicit user action, and no VM/agent start from listing, startup, or onboarding; a Bot computer may also start for its call, a routine, its Computer tab, or the sign-in card. `npm run test:analytics`, `test:image-generation`, `test:acp`, `test:bot-computers`, and `test:cli` hold the behavior.

Anonymous usage and crash data go only to the fixed PostHog US host through `main/services/analytics/`, from the main and server processes; only registry events and properties may be sent, never chats, prompts, files, paths, credentials, custom provider names/URLs, or free text. The key exists only in distribution builds. See [`docs/analytics.md`](docs/analytics.md); `npm run test:analytics` covers the registry, consent, sanitizer, and docs agreement.

## Aiden CLI (`packages/cli`)

The headless server is a self-contained npm package with its own lockfile, deliberately not a root workspace. It is serve-only: `aiden serve` plus short admin subcommands, with no interactive TUI, print mode, or RPC mode. The bundle layout is a contract (`packages/cli/dist/app/cli.js` plus generated `dist/app/package.json` with `piConfig` as the nearest package.json); pi packages stay pinned exactly to the desktop line; shared `main/services` and `renderer/shared` sources are bundled directly, never vendored. `npm run test:cli` covers the bundle, parity, pins, and CLI type-check.

## Pull requests, CI, and branches

- Never wait on CI or PR comments in your own turn: no `sleep` loops, `gh run watch`, `gh pr checks --watch`, or repeated glances. Push, turn on auto-merge if asked, hand the wait to a watcher (see `aiden-pr-ci` in `.agents/skills/`), and end the turn.
- Update a shared PR branch by merging `origin/main`; never rebase or force-push one that has a PR, reviews, or CI history. A PR is mergeable only when CI is green on its exact head commit.
- Do not cancel `main` CI by hand. Rerun a failed job at most once; a failure that passes on rerun is still a bug, so record the spec, symptom, and run link and never weaken timeouts, retries, or `--fail-on-flaky-tests`.
- Recheck the conflict hotspots after every `main` merge: the root `package.json` test chain (resolve by union) and the Aiden Remote protocol revision (claim the next revision at merge time and update iOS, Android, and fixtures together).
- Before deleting a branch by hand, check that no open PR uses it as `baseRefName` as well as `headRefName`. Never delete a branch or worktree with uncommitted or unpushed work.
- Run the narrow local suites for the touched surfaces before requesting bot reviews or waiting on hosted CI.

## Tests

Add or extend tests when behavior, layout, configuration, or contracts change, and run the narrow suites before finishing. Test registration and CI topology are enforced by `npm run test:ci-policy`; for Rust crates run `npm run test:computer-use:native` and `npm run test:linux-contracts` (fmt, locked tests, clippy).

"Contracts" means behavioral or API contracts: function outputs, IPC register-and-invoke, and rendered UI. It does not mean grepping production source text.

- Do not write tautological tests, change detectors, or regression tests without a genuine behavioral gap; reproduce the user/API-visible failure or provide an independent oracle.
- Prefer calling the real function with fixtures, rendering with Testing Library, Playwright for user flows, and register-and-invoke for IPC. `check:aiden-rules` bans source-grep tests; replace one you touch with behavioral coverage.
- House-style examples: `renderer/lib/chat-message-queue.test.ts`, `main/services/portable-config-core.test.ts`, `main/services/data-store.resilience.test.ts`, and focused parser handler tests.

On a Mac, run window-opening tests in a Cua Space with `npm run test:e2e:space -- [playwright args]` and other window-opening commands through `--run`. Run specs whose darwin branch you changed, and macOS-only behavior, on the host; Linux hosts follow the steps in `docs/ci.md`. Headless `tsx --test` / `node --test` suites run directly.

Changes to shared server contracts or transcript/activity UI are checked against both native clients: inspect iOS and Android consumers, update their implementations and focused tests, and run the mobile suites even when the change starts on desktop or server.

## Onboarding

Onboarding is where a new user learns and configures setup-critical features. When a change affects first-run setup, provider/model configuration, profile data, permissions, privacy expectations, or core workspace capabilities, update onboarding at the right moment: keep it concise and themed, preserve macOS-style motion and focus, and add no network calls beyond the explicit provider/auth actions the user chooses. Keep the feature-tour gallery data-driven, show only shipped first-session value, and keep its art and behavior tests passing.

## Guard commands

`npm run check:aiden-rules`, `npm run test:ci-policy`, `npm run type-check`, `npm run lint`, and `npm run type-check:e2e` for spec changes. Run the narrow `test:*` script for the surface you touched (`test:analytics`, `test:cli`, `test:settings-design`, `test:bot-computers`, and so on).
