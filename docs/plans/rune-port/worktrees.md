# Rune worktrees and checkpoints

Status: Three lane checkouts are prepared from the common plan seed (2026-11-06); Round 0 is active: parent owns platform/integration and dedicated host/UI threads are running.

Reference Aiden: `bc663001f5efe88e94d26be8d2e7828ed92cfec4` (0.64.0). Prototype: `b6aa33384` (managed standalone host + native client), followed by reviewed recovery fix `72e511f76`. The exact complete prototype and plan commits are recorded in the shared coordination `integration.md` after creation; all three lanes must start at the same plan commit. Discover it reproducibly with `git log --all --format='%H %s' --grep='Plan outcome-based Rune migration across three worktrees'`.

| Thread | Branch | Checkout |
| --- | --- | --- |
| Root integration | `feature/rune-port-integration` | `/Users/sambitbiswas/.codex-workspaces/worktrees/ios-723af320-6d65-4b09-802a-162e42292fd3/aiden-macos` |
| A / Host | `feature/rune-port-host` | `/Users/sambitbiswas/.codex-workspaces/worktrees/rune-port-host/aiden-macos` |
| B / UI | `feature/rune-port-ui` | `/Users/sambitbiswas/.codex-workspaces/worktrees/rune-port-ui/aiden-macos` |
| C / Platform | `feature/rune-port-platform` | `/Users/sambitbiswas/.codex-workspaces/worktrees/rune-port-platform/aiden-macos` |

Shared operational status: `/Users/sambitbiswas/.codex-workspaces/rune-port-coordination/2026-11-06/`. Each lane reads all records but writes only its own status and uniquely named requests. Root alone writes integration/decisions. This is local file coordination, not automatic messaging between separate threads.

Dependencies are intentionally not copied. Run the required lockfile installs in each worktree, with its own outputs. Use distinct `CUA_SPACE` names (`rune-host`, `rune-ui`, `rune-platform`) when window-opening Electron tests are needed. Do not copy real `.env`, credentials, signing keys or profiles. Never run all three installations against the same `~/Applications/Aiden Rune.app`; root owns installed-app acceptance, while lanes use their own staged bundles and explicit disposable profiles.

Host and UI threads are now running; see [thread assignments](thread-status.md). The parent owns the platform lane and root integration. Keep all existing worktrees and branches intact.

Preparation disk observation: the shared Mac had about30GiB free before creating lane worktrees, and the integration Cargo target alone was3.1GiB. Check free space before dependency installation or full native builds; schedule heavy builds and remove only a lane's own regenerable outputs when appropriate. Do not solve disk pressure by sharing mutable targets or deleting other worktrees.
