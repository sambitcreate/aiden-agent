# CI, E2E & Packaging Playbook

## CI Routing, macOS Runner Cap & Test Registry
- **Area routing (`scripts/ci-changes.mjs`):** Routes across 7 areas (`desktop`, `apple`, `ios`, `android`, `cli`, `linux`, `catalog`). A diff touching only `resources/model-capabilities.json` is `catalog-only` even on `main`; unknown/empty diffs run everything. Branch protection requires only **CI required** (`scripts/ci-required.mjs`).
- **5-job macOS concurrency cap:** GitHub caps macOS runners at 5 concurrent jobs. To prevent multi-hour queues:
  - PRs run `core-git`, `runtime-subagents`, and `renderer-other` on Ubuntu (`macos` lane stays on macOS), and run full E2E on Linux shards (`linux-e2e`) plus only the ~9 darwin-only specs in `scripts/ci-e2e-spec-map.json` on 1 macOS runner.
  - `main` still runs all 4 macOS lanes and all macOS E2E shards, using run-specific concurrency groups so newer pushes never cancel an in-flight `main` baseline.
  - Before moving any test file off the `macos` lane, audit BOTH explicit skips AND early `return`s (which silently report pass off darwin). Worktree lifecycle tests stay on macOS.
- **Native routing inventory:** Shared public Remote contract files (including `bot-routine-model-directory.ts`, `bot-presets.ts`, `assistant.ts`, `bot-connections.ts`, `chat-triage.ts`, `custom-model-options.ts`, `provider-failure.ts`) must stay explicitly listed in `ci-changes.mjs` so single-file edits select both iOS and Android. Generic host helpers, `renderer/shared/`, and scripts-only `package.json` edits intentionally avoid triggering iOS.
- **Test registry invariants:** `npm test` runs `scripts/run-ci-tests.mjs --parallel`. `validateRegistry` discovers test files on disk and requires every file to appear in `test:serial` + `scripts/ci-test-registry.json`, `workflowScripts`, or `manual`; it rejects root `pretest`/`posttest` hooks and duplicate prerequisite IDs.
- **Shared build artifact & E2E shards:** One macOS `build` job archives `build/` for `verify` and E2E shards. Shards are single-worker with a 20-min job budget and `--fail-on-flaky-tests`. When updating shard weights, never treat cancelled/truncated shard runs as complete file windows; `diagnostics-production.spec.ts` is excluded from Linux shards.
- **CI telemetry quirk:** `actions/runs/{id}/jobs?filter=all` lists copied jobs twice (dedupe by `(run, name, start, end)`), and cancelled jobs with no `runner_name` carry a fake `started_at`.

## macOS E2E Startup Hang Trap
- **Never crash Electron main on macOS E2E:** Ending the Electron main process with `process.crash()`, `SIGSEGV`, or `SIGABRT` triggers macOS `ReportCrash` (~30 s) and a UserNotificationCenter "quit unexpectedly" dialog. Any subsequent Electron launch overlapping that window reaches `will-finish-launching` but never receives `applicationDidFinishLaunching` (`ready` never fires, `settingsPrepared:false`, `app.quit()` hangs). Always use `SIGKILL` to simulate unclean main exit (renderer crashes via `forcefullyCrashRenderer` do not trigger the dialog).
- **Diagnosing `firstWindow` timeouts:** `tests/e2e/electron-test-bootstrap.cjs` + `firstAidenWindow` append startup milestones to timeouts. `"native ready never"` means AppKit never finished launching — look for host-level blockers (crash dialogs, ReportCrash) rather than Aiden startup code.

## Local Cua Space E2E Runner (`scripts/cua-space-e2e.sh`)
- **Sync & install safety:** Archives symlinks as links, excludes paths reached through a symlink ancestor (even if Git-tracked), aborts if guest cleanup fails, and hashes both extracted npm manifests before reusing `node_modules`.
- **Teardown & disk trim:** An `EXIT` trap armed once the Space is ready suspends the Space (and deletes a custom `CUA_SPACE` created by that run) even after `tar`/`sb cp` errors, while skipping teardown on exit 75 (busy), `--watch`, or `CUA_SPACE_KEEP=1`. Teardown takes the Space run lock first so concurrent agents sharing `aiden-e2e` do not stop each other's run.
- **Reclaiming macOS disk space:** `cua cache prune` drops old ~4 GiB digests inside the VM, but `datadisk` is mounted without `discard`, so space only returns to macOS after `fstrim`. The runner invokes cua's internal `limactl` best-effort after teardown; manual trim command:
  `LIMA_HOME=~/.cua/runtimes/linux/vm/_lima <limactl> shell --workdir / colima-cua sudo fstrim -v /mnt/lima-colima-cua`.
  Tests of the runner MUST set `CUA_HOME` so they never touch the real VM.

## Packaging Size, Dependencies & Native Stamps
- **Strict root `dependencies`:** Hold only packages reached by main or preload (renderer deps belong in `devDependencies`). `scripts/main-runtime-dependencies.test.mjs` verifies against the real esbuild metafile; `createRequire`-loaded externals (`minimatch`, `node-pty`, `sherpa-onnx-node`, `ws`) must stay listed in its `RUNTIME_LOADED` map.
- **Keep `main/tsconfig.json`:** esbuild resolves the nearest tsconfig; without `main/tsconfig.json`, root `"*"` path mappings override `packages: "external"` and bundle `node-pty`/`posthog-node` into main.
- **Minification & source maps:** Main/preload production builds use `minifyWhitespace` + `minifySyntax` ONLY — never enable identifier minification (serialized functions and stack names rely on original names). Emit hidden/external maps, exclude `**/*.map` from `app.asar`, and upload symbols as `symbols-macos-<run_id>` (must NOT match `release-*`). Symbolicate via `node:module` `SourceMap.findEntry`.
- **Packaged payload & verifiers:**
  - `build.files` excludes `.ts`/test/example/docs/README-style `.md` and `node-pty` Windows prebuilds/`src`/`deps`/`third_party`, while keeping `yaml/dist/doc` (runtime code), licenses, and `asarUnpack: node-pty/**`.
  - `verifyPackagedSlimness` checks hoisted `node_modules` by `name@version` (not lockfile path) and requires valid compact `resources/model-capabilities.json` (produced offline into `build/package-resources/` by `package:model-catalog`).
  - Use `opus-decoder` + `codec-parser` (~0.42 MB, lazy dynamic `import()`) for Ogg/Opus — NEVER `ogg-opus-decoder` (~12.8 MB via `opus-ml`).
  - `npm run check:bundle-budget` caps main-window entry + modulepreloads at 3,520,000 B raw / 1,075,000 B gzip.
- **Native C helper stamps:** `compileNativeC` (10 parallel builders in `scripts/build-native-c-helpers.mjs`) writes `build/native/*.stamp`. A compiler upgrade at the same `xcrun` path does NOT invalidate stamps — delete `build/native/*.stamp` to force a rebuild.

## Shared Main-Process Security Helpers (`main/shared/`)
- Reuse `guards.ts` (`isRecord`, `hasExactKeys`), `path-containment.ts` (`isPathInside`, `resolveRealPathInside` with `allowRoot: false` when root cannot be target), `redaction.ts` (`CREDENTIAL_TOKEN_PATTERNS`, `redactUrlCredentials`), `bounded-body.ts` (`readBoundedBody`), and `process-group.ts` (`createProcessGroupTerminator`, `waitForChildExit`, `decodeCappedUtf8`).
- Web search adapters must normalize URLs through `normalizeWebSearchSourceUrl` (`main/services/web-search-adapter-kit.ts`), which rejects `\p{Cc}` before WHATWG URL parsing (WHATWG silently strips tab/CR/LF).
- Peer host credentials must use `secureStorage` (Linux backend allowlist, fails closed), never raw `safeStorage`.
