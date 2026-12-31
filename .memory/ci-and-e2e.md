# CI, Packaging & Security Traps

## Packaging

- Keep `main/tsconfig.json`: esbuild resolves the nearest tsconfig; without it, root path mappings override `packages: "external"` and bundle `node-pty`/`posthog-node` into main.
- Main/preload production builds use `minifyWhitespace` + `minifySyntax` only. Never enable identifier minification; serialized functions and stack names rely on original names.
- A compiler upgrade at the same `xcrun` path does not invalidate `build/native/*.stamp`; delete the stamps to force a rebuild.
- Root `dependencies` hold only packages reached by main/preload; `scripts/main-runtime-dependencies.test.mjs` verifies against the real esbuild metafile.

## Security helpers

- Web search adapters normalize URLs through `normalizeWebSearchSourceUrl`, which rejects `\p{Cc}` before WHATWG URL parsing (WHATWG silently strips tab/CR/LF).
- Peer host credentials use `secureStorage` (Linux backend allowlist, fails closed), never raw `safeStorage`.

## CI

- Before moving a test off the `macos` lane, audit both explicit skips and early `return`s (which silently report pass off darwin); worktree lifecycle tests stay on macOS.
- Moving a mixed-platform file into `macos` drops its Linux-only assertions (PRs run only `macos` on macOS and main runs every lane on macOS): split Darwin-only cases into a `*-darwin.test.ts` file in `macos` and keep the Linux file in its Ubuntu lane, or run it through a linux-platform `workflowScripts` entry. `validateRegistry()` fails closed on a `macos`-lane Linux branch with no Linux run; `darwinDivergentUnitAllowlist` is a validated file+reason allowlist with stale-entry rejection.

## Rust workspace builds

- Parallel cargo lanes (`CARGO_TARGET_DIR=target/<lane>`) eat disk fast: stale incremental sessions, split-debuginfo `*.o` in `debug/deps` and `build/*/out/*.rcgu.o` grow past 20 GB in hours. Prune those (never a lane mid-build) and re-run a build that then reports a missing incremental session.
- Rust e2e (`aiden_e2e::Options`) generates chat titles by default, like TS e2e: chats get model titles and a `chat-title` usage bucket, so assert the title or usage list with that in mind rather than turning titles off.
- Process probes on a handshake path (`ps`/`lsof` around MCP stdio) must be time-bounded (`aiden_mcp::transport::probe_output`, 2 s like TS `spawnSync` timeouts); an unbounded probe on a loaded machine looks like a 10 s connect flake.
- The shared `.git/info/exclude` lists `/rust/` and `.orch/`, which hides new Rust files from `git status`; add them with `git add -f`. Linux-only crates (`mdns-sd`) need `--offline` for a `--locked` check on macOS.

## CI telemetry

- `actions/runs/{id}/jobs?filter=all` lists copied jobs twice; dedupe by `(run, name, start, end)`. Cancelled jobs with no runner name carry a fake `started_at`.
