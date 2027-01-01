# Aiden Rust/Rune port: project handoff

Written 2026-12-24, rewritten 2027-01-01. The history of the work until then is in Git (`git log -p HANDOFF.md`).

## 1. Where it stands

1. **The port follows `main` at `652f186cf9`**: Electron v0.75.0 (tag `v0.75.0`, `c99113fb02`; Pi 1.10.0, Remote API revision 77) and 19 changes more. Every work package for it is merged. The screens were compared with v0.75.0's, and what changed after it was looked at again.
2. **Mac first. Linux is paused** (section 5).
3. **No person has used it yet.** Everything was tested by programs, off the screen. A trial copy for the Mac can be built and tried beside the installed Aiden ([rust/TRY-IT.md](rust/TRY-IT.md)). Section 4 lists what only a person can check.
4. **It is not released.** No build was signed with the Developer ID, notarized or updated (section 6).
5. **Don't open a real Aiden profile with it yet.** It would share its data with the Electron app. Use the trial copy, or `--profile-dir` with a throwaway folder ([docs/electron-cutover.md](docs/electron-cutover.md), sections 2, 6 and 7).

Last complete test runs, 2026-12-31 and 2027-01-01:

| Part | Commit | Passed | Failed |
|---|---|---|---|
| Desktop app: library, end to end, parity | `40dd158475` | 2,966 | 0 |
| Every other crate, `aiden-server`, the browser and the pictures included | `be5e194331` | 27,512 | 5 |

Of the five, four need Node or a macOS file mark (`com.apple.provenance`) that the test machine lacks, and pass on a Mac that has them; the fifth, a list of shared parts that had to name a new one, was put right. The changes after these commits (`833b2bce3f` is the last one of the app's code) were tested with what they touch, not with a complete run. The parity ledger has 2,126 entries and no errors: 23,513 of 25,461 TypeScript cases are ported.

What the app lacks is in [rust/KNOWN-GAPS.md](rust/KNOWN-GAPS.md), one line each, the ones a person meets first on top. What turned out to be wrong in Electron is in [electron-defects.md](docs/plans/rust-rune-port/electron-defects.md); by the owner's rule such faults are fixed in the Rust app and Electron is left alone.

## 2. Where everything is

| Item | Place |
|---|---|
| Branch with all the work | `claude/aiden-rust-rune-handoff-6ad7ea`. It is on GitHub too, without a pull request. The branch `claude/aiden-rust-rune-port-9800d4` there is older: the state of 2026-12-24, which does not compile |
| What it is compared with | `main` at `652f186cf9`. It is merged into the branch, so outside `rust/` the branch has that version's files |
| The port | `rust/`: 4 apps, 89 crates in `crates/`, 20 in `features/`, the `xtask` checks and the parity ledger |
| Setup, running, tests | [rust/README.md](rust/README.md), [desktop](rust/apps/aiden-desktop/README.md), [server](rust/apps/aiden-server/README.md) |
| Structure | [rust/ARCHITECTURE.md](rust/ARCHITECTURE.md) |
| Packaging and signing | [rust/PACKAGING.md](rust/PACKAGING.md) |
| Speed, memory, size | [rust/PERFORMANCE.md](rust/PERFORMANCE.md) |
| Master plan and area specs | [docs/plans/rust-rune-port-plan.md](docs/plans/rust-rune-port-plan.md), `docs/plans/rust-rune-port/` |
| The way from Electron to Rust | [docs/electron-cutover.md](docs/electron-cutover.md) |
| The apps it replaces | `main/`, `renderer/` (Electron) and `packages/cli/` (npm server), kept as the reference |

The work was done with helper scripts and notes in an untracked folder, `.orch/`, on the machine it was made on. Nothing here needs them. What had to survive was moved into the files above; its reports and logs only explain how a decision came about.

In the checkout the work was done in, a line in `.git/info/exclude` hides `rust/`, so `git status` does not show new Rust files. [rust/README.md](rust/README.md) has the command that stages them. A fresh clone does not have this problem.

## 3. Build, test and package

Needed: a Mac with Apple silicon, Xcode, rustup, Node 22.22 or newer, about 100 GB of free space, and CMake with Ninja for the browser engine (`build-browser-engine`, and `clippy --workspace`, which compiles it too). Rust is pinned in `rust/rust-toolchain.toml` (1.99.1). Rune, the UI framework, is pinned by one revision in `rust/Cargo.toml`; keep every Rune entry on the same one.

```sh
npm ci                      # once, from the root: the generators and checks need it
npm run build:native        # the small native helpers that tests and packages use
npm run build               # only for a package: the phone's visual viewer

cd rust                     # always run Cargo from here
export PATH="$HOME/.cargo/bin:$PATH"   # rustup's Cargo, not Homebrew's

cargo build --locked -p aiden-desktop
cargo run   --locked -p aiden-desktop -- --profile-dir /tmp/aiden-try    # opens a window

cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked -p aiden-schedule                                    # one crate
cargo test --locked -p aiden-desktop --test e2e -- onboarding_lmstudio   # one group of desktop tests
cargo xtask test --profile ci                                            # everything but end to end and pictures
cargo xtask test --profile e2e
cargo xtask arch-check
cargo xtask hygiene
cargo xtask aiden-rules
cargo xtask parity check --strict --milestone v0.7
```

- Tests open no window, and use loopback servers, throwaway profiles and a made-up Keychain. A crowded machine makes some of them fail: run a failed one alone first.
- The browser engine is a separate program: `cargo xtask build-browser-engine --release` makes `rust/target/Aiden Browser Engine.app`. The first build downloads Chromium's framework. Tests of the browser need it, and so does a package.
- From the root, `npm run test:ci-policy` and `npm run verify:static` check the repository's own rules.

The trial copy, with nothing but Cargo:

```sh
cd rust
export RUSTC_WRAPPER="$PWD/tools/rustc-release-wrapper.sh" CARGO_TARGET_DIR="$PWD/target/shipped"
cargo build --release --locked -p aiden-desktop -p aiden-terminal --bin aiden-desktop --bin aiden-pty
unset RUSTC_WRAPPER CARGO_TARGET_DIR
cargo xtask package macos --version 0.1.0 --arch arm64 \
  --binary target/shipped/release/aiden-desktop --output ../build/try-package \
  --sign-identity - --trial --allow-missing-vendor-apps --require-browser-engine
```

The release build takes about 40 minutes on a fast Mac. [PACKAGING.md](rust/PACKAGING.md) explains the options and the signed build.

## 4. Never tried by a person

- The window itself: the first start, moving, resizing, full screen, two displays, how fast it feels.
- The browser's sign-in windows with a real provider: the window in front, typing, Command-V, the tab signed in afterwards; closing the tab and quitting with one open; clicking and typing in DevTools.
- Real providers and a real Composio account, beyond loopback servers.
- Banners and what macOS asks about them, the microphone, screen recording and Accessibility.
- Live on real loudspeakers: that it neither hears itself nor lowers other sound too much.
- Pairing a real phone, Bonjour and Tailscale in a home network.
- A real profile with years of data and old keys, opened by the packaged app and then by Electron again.
- Setting up a Bot computer, and Computer Use with the real CuaDriver.
- The Keychain's questions for an app with another signature.

## 5. Linux

The app and the server compile for Linux and their headless tests ran in the container of `rust/tools/linux`. There is no package, and nobody has started the app on a Linux desktop. An inspection on 2026-12-30 found 47 gaps, three of them severe: KWallet, keyrings that have to ask, and a glibc newer than promised. They are at the end of [KNOWN-GAPS.md](rust/KNOWN-GAPS.md).

Unfinished work is on the local branches `claude/rust-port-lane-20` to `claude/rust-port-lane-22`. It is not merged and was not reviewed. The owner paused Linux on 2026-12-30; take it up only when asked.

## 6. Left before a release

1. **A person tries the trial copy** ([rust/TRY-IT.md](rust/TRY-IT.md)) and what they find is fixed.
2. **Signing and notarization:** the Developer ID certificate and the notary account. Terminals that outlive the app, updates and the reuse of Electron's Keychain entry work only with the real signature.
3. **Vendor apps:** CuaDriver 0.84.1, lume 0.8.0 and the Linux driver for Bot computers have to be fetched on the Mac that packages (`npm run computer-use:vendor`, `npm run bot-computers:vendor`). The trial copy of 2027-01-01 (from `833b2bce3f`) has lume only; no package with all three has been made.
4. **One real Set up of a Bot computer.** Then `SET_UP_OFF` in `rust/apps/aiden-desktop/src/bot_computers.rs` can go.
5. **Updates:** an update from one signed Rust build to the next, and from Electron to Rust, with the way back.
6. **`main` after `652f186cf9`:** merge it and port what is new. Expect wide conflicts.
7. **CI:** the comparison with Electron's screens only reports today; make it required ([docs/ci.md](docs/ci.md)).
8. Then the stages and the go/no-go list of [docs/electron-cutover.md](docs/electron-cutover.md).

**The owner has to decide**

- Apple signing and notarization access, and when to publish.
- The command palette's tabs (All, Chats, Bots, Models), which Electron does not have: keep or drop.
- Selected text: Rune's colour, or the system's as in Electron.
- 104 pictures that differ from Electron's only at the edges of shapes: accepted for now (`accepted.json` beside each golden test).
- About 512 test entries that old test runs left in the Keychain of the Mac this was made on, and 16 GB of old build output there. Nothing was deleted.

## 7. Decisions already made

| Topic | Decision |
|---|---|
| User data | Electron and Rust share one profile, so file formats stay compatible both ways. Electron must be v0.74 or newer |
| Electron's defects | Fixed in the Rust app; Electron's code is left alone |
| Telegram | Removed, as in Electron |
| Terminals after a restart | A small Rust helper keeps them. Never attach to an unknown background process |
| Interrupted tool actions | Electron's `pi-runtime-effects-v1.sqlite` format |
| Reference pictures | Electron v0.75.0's screens |
| Windows | Out of scope for v1.0 |
| Interactive command-line app | Dropped. `aiden serve` and `aiden run` stay |
| Bot computers | Linux virtual machines only; "Set up" stays off until a real one was tested |

## 8. Rules to keep

`AGENTS.md` has them all. The ones that matter most here:

- Tests never use the real Keychain, network or user profile, and open no window.
- Model lists and downloads happen only when the user asks, apart from the exception in `AGENTS.md`. Virtual machines never start on their own.
- Analytics go only to the fixed PostHog US host and never include chats, files, paths or credentials.
- Don't weaken a test, skip it or raise a limit to make a check pass. Reference pictures and fixtures come only from their generators.
- A feature is done when the running app or `aiden serve` reaches it, with a test that goes through the app.
