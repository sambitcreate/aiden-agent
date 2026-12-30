# Aiden Rust/Rune port: project handoff

Written 2026-12-24, 00:22 UTC. All work was stopped at 00:16 UTC on 2026-12-24. Nothing is running.

## 1. Read this first

1. **The code does not build right now.** Work stopped in the middle of edits. The desktop app, the server and one test file have compile errors (section 4).
2. **The code is on GitHub, in one work-in-progress commit.** Check out `claude/aiden-rust-rune-port-9800d4`. There is no pull request (section 3).
3. **The `.orch/` folder is not on GitHub.** It holds the reports, reviews, logs and draft patches this document refers to. Ask the owner for a copy.
4. **Do not run the Rust app on a real Aiden profile.** It shares its data with the Electron app, and several features are half connected. Use `--profile-dir` with a throwaway folder.
5. **There is a known security hole in the unfinished Bots work.** A web page can get a Bot to create an active routine without approval (section 5, Proactive Bots).

## 2. Where everything is

| Item | Location |
|---|---|
| **Worktree (all current work)** | `/Users/sambitbiswas/projects/aiden-agent/.claude/worktrees/proactive-aiden-plan-f98bae` |
| Main checkout it belongs to | `/Users/sambitbiswas/projects/aiden-agent` (on another branch; do not work there) |
| Branch | `claude/aiden-rust-rune-port-9800d4` (pushed to GitHub) |
| Last commit | The tip of the branch, a work-in-progress commit. Its parent, `29ecc21cda`, is the last commit that passed the static checks |
| GitHub repository (private) | `https://github.com/sambitcreate/aiden-agent` |
| Version of `main` being matched | The tag `v0.75.0`, `c99113fb02`, since 2026-12-30 (Pi 1.10.0, Remote API revision 77). When this document was written it was `f50cd3847e` (v0.74) |
| Common ancestor with `main` | `bdb4b26c6e` (v0.72.0). The branch is 43 commits ahead of `f50cd3847e` and 1,066 behind it |

Paths below are relative to the worktree.

| Folder or file | What it holds |
|---|---|
| `rust/` | The port: 4 apps, 88 entries in `crates/`, 20 in `features/`, the `xtask` checks and the parity ledger |
| `main/`, `renderer/`, `packages/cli/` | The original Electron app and CLI, kept as the reference |
| `ios/`, `android/` | Phone apps that talk to the desktop and server |
| `docs/plans/rust-rune-port-plan.md` | Master plan: architecture, decisions, milestones, known deviations |
| `docs/electron-cutover.md` | How to move users from Electron to Rust, with a go/no-go list |
| `rust/README.md`, `rust/ARCHITECTURE.md`, `rust/PACKAGING.md`, `rust/PERFORMANCE.md` | Setup, structure, signing and performance targets |
| `.orch/` | Working notes, reports, reviews and logs. **Ignored by git, so copy it separately** |
| `.orch/reports/main-parity/SUMMARY.md` | The backlog, with owner decisions at the end |
| `.orch/reports/impl/` | One `IMPL-*.md` report per work package |
| `.orch/reports/impl/review/` | One `REV-*.md` report per review |
| `.orch/status.md` | Full work log, newest at the bottom |
| `.orch/handoff/drafts/` | Unapplied patch scripts, saved from temporary folders |
| `.orch/handoff/git-ignored-rust-files.txt` | The 445 new Rust files that were hidden from git until the last commit |

## 3. How the work is stored

- **On GitHub:** everything in the source tree. The last commit holds all the unfinished P0 and P1 work: about 1,790 changed files, 470 new and 83 deleted. It does not compile (section 4).
- **Only on the owner's Mac:** `.orch/` (about 340 MB, mostly logs). `rust/target/` is build output and can be left behind.

**If you work in the original worktree on that Mac:** `rust/` is hidden by a line in the main checkout's `.git/info/exclude`, so new Rust files do not show in `git status`. Do not run a plain `git add -f rust/`, which would also stage about 59 GB of build output. Use this from the worktree root:

```sh
git ls-files -z -o --exclude-per-directory=.gitignore rust/ \
  | git add -f --pathspec-from-file=- --pathspec-file-nul
```

A fresh clone does not have this problem.

The commits were searched for common key formats before the push. Only made-up test values were found. This was a pattern search, not a full audit.

## 4. State of the build

This comes from one check of the whole workspace after all work stopped: `cargo check --workspace --all-targets --keep-going`. The log is `.orch/logs/HANDOFF-check.log`.

| Part | Errors | Files |
|---|---|---|
| `aiden-desktop` (library) | 9 | `src/scheduled_ext/mcp_push_driver.rs`, `src/scheduled_ext/codemode_tools.rs`, `src/schedule_runtime.rs:505` |
| `aiden-server` (library) | 6 | `src/schedule_cli.rs` (lines 194, 507, 578, 580, 620, 751) |
| `aiden-peer` (one test file) | 2 | `tests/manager_resilience.rs` (lines 459, 872) |

The desktop and server errors come from the unfinished schedules work. Because both libraries fail, their own tests were not checked and may hold more errors.

**Known failing tests in code that does compile:**

- `aiden-schedule`: 368 pass, 3 fail. All three are in `wall_clock` (expiry and retry timing).
- `aiden-bot-runtime`, `proactive_bots`: 3 pass, 2 fail. One is the test for the security hole.

**Last full desktop run, 2026-12-23 22:48 UTC** (before the current breakage):

| Suite | Pass | Fail |
|---|---|---|
| Library | 419 | 0 |
| Parity | 270 | 0 |
| End to end | 859 | 187 |
| Screenshot comparisons | 0 | 7 |

The 187 failures are listed in `.orch/reports/impl/E2E-FULL-RUN-1223.md`:

- **93** report "Bad file descriptor". Something appears to leak open files until the Mac cannot start new processes. The source is not known, and it could be in the app rather than the tests.
- **80** failed after the leak began, without that error. They could be either.
- **14** failed before the leak began, so they have another cause.

Fixes were written for many of the non-leak failures, but none was confirmed by a rerun. Some fixes changed what a test expects, to match newer behaviour in `main`. **Have someone check each changed expectation against `main`.**

The 7 screenshot failures were judged to be real differences from `main`'s newer screens, not rendering errors. No reference image was approved or edited.

## 5. What is done and what is not

### Finished

- **v0.1 to v0.7:** the port of the v0.72 app, committed on the branch. At the last strict check, the parity ledger had 2,025 entries and no errors.
- **v1.0 preparation:** packaging, updater, performance work and the cutover plan, committed. Real signing, notarization and Linux packaging have not been run.
- **All P0 items** (data loss and security with a shared profile): reviewed and accepted. In the last commit.
- **P1 packages finished, in the last commit:**
  - App proposals
  - Chat search and `aiden://` links
  - Chat screen and composer
  - Settings, first part. Its review asked for changes, which were carried into the second part below
  - Compaction and media limits
  - Telegram removal. All review findings were fixed, but no second review was recorded
  - Onboarding and connectors

"Finished" means the package passed its own checks at the time. Later edits have since broken the desktop and server builds, so rerun these tests once the code compiles.

### Code written, not finished

| Package | Backlog IDs | State | Report in `.orch/reports/impl/` |
|---|---|---|---|
| **Schedules** | B-14, B-21 | Furthest behind. Review: 4 blockers, 12 major, 7 minor. The new parts were not connected to the app. The rework is what broke the build | `IMPL-P1-SCHEDULE-ENHANCEMENTS.md` |
| **Proactive Bots** | B-20, B-30 | Review: 2 blockers, 5 major, 4 minor. Fixes in progress | `IMPL-P1-PROACTIVE-BOTS.md` |
| **Bot-to-bot messages, after-reply work** | B-27, B-35 | Review: 1 blocker, 3 major, 8 minor. Its report says the main fixes are in; not verified | `IMPL-P1-PEER-SETTLEMENT.md` |
| **Connector catalog and sign-in** | B-23, B-24, B-37, B-42 | Review: 1 major, 3 minor. Fixes written; sign-in tests pass, the shutdown fix is untested | `IMPL-P1-MCP-CATALOG-OAUTH.md` |
| **Stop and take-back** | B-13, B-15 | Review accepted with 2 minor fixes. Final checks not finished | `IMPL-P1-STOP-TAKEBACK.md` |
| **Remote API revision 74** | B-17, B-38 | Code accepted. One staging step remains (see below) and final desktop tests | `IMPL-P1-REMOTE-REV74-B38.md` |
| **Tools and Bot errors** | B-11, B-12 | Code complete. Desktop checks remain | `IMPL-P1-TOOLS-BOT-ERRORS.md` |
| **Secret redaction** | B-09, B-41 | Code accepted. Final checks remain | `IMPL-P1-SECURITY-REDACTION.md` |
| **Settings, second part** | UI-11 to UI-15 | Fixes for 9 failing tests written, not confirmed | `IMPL-P1-UI-SETTINGS-B.md` |

**Proactive Bots blockers**

- **Approval bypass:** the check that notices outside content does not work, so a web page can lead a Bot to create an active routine with no approval card. A fix was in progress, and its test still fails.
- **Stuck routines:** in `aiden serve`, a routine that uses a connector waits forever for an approval.

**Remote revision 74 staging step:** stage `main/services/aiden-remote-inbox-hints.test.ts` in the same commit as its ledger entry, or the parity check fails.

Schedules, Proactive Bots, Bot-to-bot messages and connectors each need a new review after their fixes. Findings are in `REV-P1-SCHEDULE-OPUS.md`, `REV-P1-PROACTIVE-PEER-OPUS.md` and `REV-P1-MCP-STOP-NEON.md`.

### Started, mostly not connected

This code was held back until the packages above were finished. Many new files are not declared in any `mod` line, so **the compiler does not see them**.

| Package | Backlog IDs | State |
|---|---|---|
| Live command output | B-34, UI-20 | Core compiled; screen and tests not connected |
| Connector apps and visuals in chat | B-25, UI-25 | Core in place; chat screen not connected |
| Schedule screens | UI-21, UI-22 | Drafted |
| Terminals that survive a restart | B-28 | Drafted, never compiled. Scripts in `drafts/pty-helper-and-mcp/` |
| `aiden run` command | B-22 | Compiled at 23:02 UTC, tests never run |
| Push alerts, revision 76 | B-19 | Service and routes connected; desktop and server hosts not |
| Bot computers on Linux | B-04, UI-24 | Drafted, never compiled. Scripts in `drafts/linux-bot-computers/` |
| Pi 1.10.0 models and providers | B-26, V75-PIN | Done on 2026-12-30: version, model lists, default models and goldens. This row said 1.8.0 before |
| Orderly quit | B-36 | Drafted. Script in `drafts/security-pi180-quit-fence/` |

The draft scripts edit files by matching exact text. Read them before running; some may no longer match.

### Not started

- **Proactive tools in `aiden serve`, and a screen to grant, see and remove approved reads.** Both were found missing in review.
- **Bot issue cards and Linux desktop details:** B-40, UI-23, UI-31, UI-32.
- **Performance caches:** B-39, PERF-52.
- **Smaller rows with no confirmed owner:** check B-32, B-33, B-43, UI-28 to UI-30, UI-33 to UI-39 and the P2 list in `SUMMARY.md` against the code.

## 6. Suggested order of work

1. Clone the branch and get a copy of `.orch/` (section 3).
2. Get the code compiling. Finish the schedules connection, or put the old schedules code back and keep the new version aside.
3. Keep prechecks, script watches and connector push triggers switched off until they work from end to end. Otherwise, tasks saved by Electron look active and do the wrong thing.
4. Close the Bot approval bypass and the stuck routines.
5. Find the open-files leak, then rerun the full desktop suite.
6. Finish the nine packages in "Code written, not finished", with new reviews where noted.
7. Connect the held-back packages one or two at a time, checking the build after each.
8. Merge current `main`. Expect wide conflicts, since `main` was reformatted. Then:
   - remove the two temporary ledger exclusions
   - move the Remote API revision from 73 to 76 together with iOS, Android and the fixtures
   - update the docs that still describe Pi 1.6.0
9. Capture new reference screenshots from `main` on macOS and Linux, then make that check required in CI.
10. Build and test iOS and Android. Neither was built in this phase.
11. Follow `docs/electron-cutover.md` for signed builds, both-app testing and release.

## 7. Owner decisions already made

| Topic | Decision |
|---|---|
| User data | Electron and Rust share one profile, so file formats must stay compatible both ways. Electron must be v0.74 or newer |
| Telegram | Removed, matching `main` |
| Terminals after a restart | Build a Rust helper that follows `main`'s design. Never attach to an unknown background process |
| Interrupted tool actions | Use `main`'s `pi-runtime-effects-v1.sqlite` format |
| Reference screenshots | Move to `main`'s v0.74 screens |
| Windows | Out of scope for v1.0 |
| Interactive command-line app | Dropped. `aiden serve` and `aiden run` stay |
| Bot computers | Linux virtual machines only. "Set up" stays off until a real setup has been tested |

**Still needed from the owner**

- One real Bot computer setup on a Mac, before "Set up" is switched on.
- Apple signing and notarization access, and approval for release steps.
- A decision on about 512 leftover test entries in the Mac's Keychain, from earlier test runs. Do not bulk-delete them without the owner.
- A decision on 16 GB of old build output in a temporary `p0target` folder. It was kept because deletion was not approved.

## 8. How to build and test

- **Rust:** 1.99.1, pinned in `rust/rust-toolchain.toml`. Put `~/.cargo/bin` first in `PATH`; a Homebrew Rust on this Mac otherwise takes over.
- **Rune (the UI framework):** pinned to `4742921e0157d2570791a668f265fe8e48da3707` in `rust/Cargo.toml`. Keep every Rune entry on the same version.
- **Run Cargo from `rust/`,** so its settings are picked up.

```sh
cd rust
export PATH="$HOME/.cargo/bin:$PATH"

cargo check --locked --workspace --all-targets --keep-going
cargo test  --locked -p aiden-schedule                      # one crate
cargo test  --locked -p aiden-desktop --test e2e -- onboarding_lmstudio  # one group of desktop tests
cargo run   --locked -p aiden-desktop -- --profile-dir /tmp/aiden-try

cargo run --locked -p aiden-xtask -- arch-check
cargo run --locked -p aiden-xtask -- hygiene
cargo run --locked -p aiden-xtask -- aiden-rules
cargo run --locked -p aiden-xtask -- parity check --strict --milestone v0.7
```

From the worktree root, `npm run test:ci-policy` and `npm run verify:static` check the repository rules.

**Disk:** `rust/target/` is 59 GB, and the Mac had 47 GB free at the stop. Old `.o` files in `rust/target/debug/deps` pile up quickly. `.orch/bin/capped-cargo` deletes old ones, limits parallel builds to four and refuses to start below 15 GB free.

## 9. Project rules to keep

`AGENTS.md` has the full list. The ones that matter most here:

- Tests never use the real Keychain, network or user profile.
- Model lists and downloads happen only when the user asks, apart from the exception listed in `AGENTS.md`. Virtual machines never start on their own.
- Analytics go only to the fixed PostHog US host and never include chats, files, paths or credentials.
- Do not weaken a test, skip it or raise a limit to make a check pass. Reference images and fixtures come only from their generators.
- Change the parity ledger only through `python3 .orch/ledger_edit.py`.
- A feature counts as done when the running app or `aiden serve` reaches it, with a test that goes through the app. Passing unit tests alone hid the schedules problem.
