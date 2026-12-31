# Physical teardown

A process is stopped when something observed it gone. Asking it to stop, a timeout, and a sent signal are not that proof.

## Process groups

`createProcessGroupTerminator` in `main/shared/process-group.ts` owns a group's stop. `finished()` answers with what was seen:

| Settlement | Meaning |
|---|---|
| `not_requested` | Nobody asked this group to stop. |
| `exit_confirmed` | The group is gone, or only zombies remain. |
| `cleanup_unconfirmed` | Something in the group still ran after SIGKILL and the wait that follows it. |

SIGTERM comes first, then SIGKILL after the grace period, then up to two seconds of confirmation. Every probe stays inside those two seconds, and a group of only zombies confirms straight away, since a non-reaping init may never clear it. `runBoundedShellCommand` and `runScheduledScript` report `backgroundStopped` only when the stop was confirmed. Their timeout and abort stop watching before that wait, so cleanup cannot rewrite how the command ended.

`recordCheckGroup` in `follow-through/background-jobs.ts` already kept its durable record until exit was observable, and stays as it is. `git-clone-runner.ts` waits for `finished()` before removing its private staging folder but does not read the answer.

## Subagent shell

`createSubagentShellBrokerV2` in `subagents/subagent-shell.ts` owns one approved command from prepare to terminal record. `shutdown()` ends every prepare and dispatch through one stop signal and returns only when they settled, and every caller shares that one result, so the child runner's bounded drain reports a helper that did not stop.

The order per call stays: prepared, authorized, dispatch started, then a terminal record. After dispatch started, an unconfirmed outcome is recorded as `unknown` and never retried. Before it, the call is cancelled and its workspace admission released.

Descendant cleanup is proved in `native/subagent-shell-runner/main.c`, which reports `cleanup_unconfirmed` itself. The native protocol is unchanged.

## Computer Use host

`CuaDriverHost` owns each session's bridge, broker launcher and lease directory. A runtime is reclaimed only when both children were seen to exit. If one was not, the host keeps the runtime and its directory and rechecks them before the next session and at shutdown, so a late exit is reclaimed. If an exit is still unseen at shutdown, `shutdown()` rejects with `cleanup_unconfirmed`, which the controller already reports as a failed teardown. The host keeps watching after that, so a child that exits later is still reclaimed.

Everything else stayed as it was. `CuaDriverHost.shutdown()`, `CuaDriverSession` and `ComputerUseController` already had one close promise, exactly-once close notification and a poisoned state (`backend:M116`, `M117`, `M118`). The native broker, guard, supervisor and JSON-RPC filter (`cli-native:N01` to `N04`) were not changed; their frames and process-group identity checks are out of bounds here.

## MCP stdio servers

`AidenStdioTransport` in `main/services/mcp-stdio-transport.ts` keeps protocol close and group cleanup apart. `close()` resolves only when the group is gone or the wait after SIGKILL ran out. A group leaves the published list only once nothing in it runs, so the exit hook can still reach a survivor. `aiden serve stop` cannot use a listed group once its wrapper exited: `daemonMcpGroups()` in `packages/cli` trusts a group only if a current member is a direct child of the daemon. That gap predates this work and is not fixed here. A survivor is rechecked every second and leaves the list once gone, because a listed ID gets signalled later and could by then belong to something else. SIGKILL is sent only to a group that still exists.

## Owners kept as they are

| Inventory | Owner | Why |
|---|---|---|
| `backend:M121`, `M122` | `bot-computers/host.ts` | A failed stop counts as off only if Lume says so, an unreadable state counts as on, and the slot stays held until then. Read only; no real VM was run. |
| `backend:M089`, `M090` | `acp/` | Shutdown waits for launches and one exit rejects pending calls. On leader exit the group gets SIGKILL and its ledger entry is released without waiting, so a descendant stuck past SIGKILL would be forgotten. Not reproduced and left as is. |
| `backend:M102`, `M103` | `subagents/child-agent-runtime.ts`, `subagent-inference-process-core.ts` | Shutdown returns false and keeps its children when isolation or settlement is not clean. |

## Rust desktop terminals

The Rust app's shells run in `aiden-pty` (`rust/crates/aiden-terminal/src/helper`), a small program of its own that takes the place of the `opencode-pty` daemon Electron bundles. It speaks the same protocol 9 and also names itself (`aiden-pty`) and its revision. The app attaches only when all three match, and it checks the file before starting it: a regular executable that only root or the user can change, and in a packaged Mac app one signed by Aiden's team under that name. It never contacts, stops or signals a program that is something else. Its files are in `<userData>/pty-helper` (`0700`, files `0600`), apart from Electron's `<userData>/pty`.

| Event | What happens to the shells |
|---|---|
| The window shows another workspace | The drawer closes and they keep running in the helper, without a pane. Coming back opens the drawer again with each screen restored from the helper's checkpoint. The window shows at most 8; the rest wait out of sight and Aiden says so. |
| The app restarts for an update | The app writes a one-use ticket that lasts 120 seconds, and the next app claims it. Output from the time between is shown and saved to history once. A busy helper has 7 seconds to answer the quit (Electron gives it 5); one that never answers is ended with its shells. A claim the next app gave up waiting for does not use the ticket up. |
| A shell started without the helper, because it was missing or took over 5 seconds to start | It ends with the app, also at an update. `aiden: a terminal runs without the helper` on standard error says why. |
| Nobody claims the ticket | The helper hangs the shells up and exits. |
| The update's installer does not start | The app claims its own ticket back and ends that helper before it exits. |
| The app quits, or crashes | The helper sees its owner's connection close without a ticket, hangs the shells up, kills what is left and exits. A normal quit asks it to and waits, up to 5 seconds. |
| A shell exits | Its tab goes once its last output is saved. A shell that could not start, or went down with a crashed helper, leaves a notice instead of a tab. After a crash the next terminal starts a new helper, whose shells have other ids. |
| The app loses touch with a shell that still runs | Its tab goes with a notice, and the shell counts as one without a pane: opening the drawer or coming back to the workspace shows it again. |
| A pane, or its workspace, closes | SIGHUP to the shell's group, then SIGKILL after 2 seconds. If the helper does not answer, the app keeps asking. |
| A worktree is removed | The app asks the helper which shells it runs there, those it never heard of too, ends them, waits for them, then audits their POSIX sessions. It refuses if any of that takes more than 5 seconds, or while the last app's shells are still arriving. |

A launch that finds files from an earlier helper takes over a valid ticket and otherwise ends that helper, but only if it answers as Aiden's. While the helper does not answer, the app asks again every second until the ticket expires. A terminal opened in the meantime runs under `script(1)`, because a second helper would leave the first one's shells to end. After taking over, the app also lists the helper's shells, so one the last app had lost comes back too. A helper that died after it answered, or whose process is gone or is another program by now, is not waited for: the ticket is dropped and new terminals start a new helper at once.

The program shown in a terminal's tab is read once a second only while the window is the active one, once more when it becomes active again, and once after each line that is typed (`pty/watch.rs`).

A request that was sent but not answered in time may still have been carried out. So the app does not start that shell a second time, and the helper ends a shell it could not tell anyone about. A process is signalled only while it answers as Aiden's helper or its command line names the helper's folder, never for its number alone.

Aiden may have been started with SIGINT, SIGQUIT or SIGHUP ignored, by `nohup` for one. Shells get the usual reaction to all signals back before they start, so Ctrl+C works in them.

If the helper is missing, not trusted or cannot start, the shell runs under `script(1)` as the app's own child. Those shells end with their pane and with the app.

## Rust desktop: removing a worktree

Everything that still works in a managed worktree is stopped before Aiden touches its folder, in this order. Each step is checked, and one that fails keeps the worktree and its record. The worktree of a started chat that never moved into it goes the same way.

| Step | What stops |
|---|---|
| 1 | New work: the workspace is marked as changing, so chats, helpers, terminals and design mode's dev servers of it are refused, and a second change of it too. |
| 2 | Its open operations, background hooks that run in the folder, and design mode's dev servers there. Electron leaves the last two running in the folder it deletes. No background hook starts there from now on: a reply that step 4 ends would start one for its last tool. |
| 3 | Its shells, as in the table above. |
| 4 | Its helpers, a queued background one included, then its replies. |
| 5 | Checks, background commands and pull request follows of its chats. Follows are only paused: they go on if the removal fails, and end with it otherwise. |
| 6 | Its scheduled work, which also goes on if the removal fails. |

Its Git watch closes whether or not the folder goes. After the folder is gone, its record, panes, artifacts, saved approvals, canvas and the design grants for its folder go too. A removal that was interrupted finishes at the next launch, also when Git had already removed the branch.

A helper's own worktree has no workspace. The background hooks in it are stopped before it is deleted, on the desktop and in `aiden serve`; if one does not end within 5 s, the worktree is kept. `aiden serve` does the same for a managed worktree a phone removes.

## Quit and update install

`createLifecycleCheck` in `main/application-lifecycle-core.ts` serializes close, reload, quit and onboarding reset. `shutdownAndQuit` joins a shutdown already running, and `cleanupApplication` runs once. `createUpdateInstallIntent` owns an accepted update install. It waits for the check to be free, because whoever holds it owns the outcome. A quit that completes installs the update. A quit cancelled for good withdraws the install before it releases the check, and the update stays ready, so a later ordinary quit cannot install it unasked. A renderer veto retries the quit, and the install rides on that retry. A failed shutdown also withdraws it.

The flags in `main/index.ts` (`backend:M001`) stay where they are. Each is written in few places and the cancel paths reset them, but they have no Electron-free harness, so moving them would trade a read-checked flow for an untested one.

## Audited remainder and verification boundaries

Every item previously left open in this slice has now been audited in source and reconciled against its behavioral unit suites. Hardware, OS-permission, and real-device/VM acceptance boundaries are recorded explicitly so static/unit evidence is never overstated as physical acceptance.

### `backend:M112` — Background jobs (`main/services/follow-through/background-jobs.ts`)

**Disposition:** Retain.

- **Ownership & lifecycle:** `BackgroundJobs` owns spawned process-group jobs (`start`), adopted leftover groups (`adopt`), and check-group crash-recovery records (`recordCheckGroup`), serialized onto `<logDir>/running.json` via a chained atomic temp-and-rename writer (`recordWrite`).
- **Teardown & admission fences:** `shutdown()` sets `closed = true`, clears the port-scan timer, awaits `stopRecord(job, "app-quit")` for all live jobs, and drains `recordWrite`. `start()` throws synchronously once `closed` is true; `adopt()` rechecks `this.closed` before and after `adoptSettleMs` and after `markedMembers()`, so an in-flight adoption cannot register a job after shutdown starts.
- **Confirmation boundaries:**
  - `recordCheckGroup` / `releaseCheckGroup` and `stopWorkspace` confirm group exit via `processGroupStillRuns` before dropping the record or allowing workspace removal.
  - Adopted jobs (`stopAdopted`) signal only processes carrying `AIDEN_BACKGROUND_JOB=<id>` (SIGTERM then up to 3 SIGKILL rounds via `endMarked`). If exit cannot be confirmed or inspection fails, the job stays `running`, stays in `running.json`, is skipped by `stopChat(..., forget = true)`, and causes `stopWorkspace` to reject so a later Stop or `reapPreviousLaunch()` still owns it.
  - Spawned jobs send SIGTERM then SIGKILL after `stopGraceMs`, destroy pipes 1 s after SIGKILL so detached pipe-holders cannot wedge `close`, and run a final synchronous `signalGroup(pid, "SIGKILL")` inside `finish()` without waiting for post-SIGKILL descendant confirmation before dropping the entry from `running.json`. That bounded-teardown trade-off is retained as designed; `reapPreviousLaunch()` recovers crash leftovers using `processStartTime` and marker checks so reused PIDs are never signalled.
- **Verification boundary:** Real-process POSIX unit tests in `main/services/follow-through/background-jobs.test.ts` (`npm run test:follow-through`).

### `backend:M125`, `M126`, `M130`, `M156`, `clients:C43` — Browser, device helper host, terminal, Ghostty

**Disposition:** Retain all five owners.

- **`backend:M125` Browser (`main/services/browser/service.ts`, `core.ts`, `private-session.ts`, `files.ts`):**
  - `BrowserActionQueue` serializes per-tab automation behind `tail`. `interrupt()` increments `epoch`, marks all pending actions cancelled, and aborts the active `AbortController`; `interruptForHumanInput()` cancels only `source === "agent"` work and preserves `"user"` commands both active and queued.
  - `BrowserPrivateSession` serializes last-tab cleanup (`clearStorageData`, `clearCache`, `clearAuthCache` via `Promise.allSettled`) before allowing a new private tab in `open()`, failing closed on cleanup error until a subsequent `clear()` succeeds.
  - `close(tab)` is idempotent (`tab.closing`), cancels file consumers and held-field watches, interrupts the queue, detaches debugger/PiP/recording windows (`destroy()`), closes `webContents` without waiting for `beforeunload`, and triggers `privateSession.clear()` on the last incognito tab. `shutdown()` cancels file acquisitions, closes all tabs, drains `this.persistence`, and awaits `browserFileService.shutdown()`.
  - **Verification boundary:** Pure core/queue/private-session/recording/file unit suites (`npm run test:browser`); live Chromium `WebContentsView` / CDP / Electron window teardown requires Electron E2E, not headless unit tests.
- **`backend:M126` Device helper host (`main/services/devices/local-device-host.ts`, `device-service.ts`, `ssh-device-host.ts`, `device-recording.ts`):**
  - `createLocalDeviceHost` fences `expo-device-hub` and `agent-device` startup with a monotonic `generation`, `stopped` flag, and serialized `startLock`. `stop()` bumps `generation`, sets `stopped = true`, aborts any pending readiness probe, sends `SIGTERM` to pending and active hub children once (`WeakSet`), awaits `stopAgent()` (`daemon stop` falling back to `terminateRecordedDaemon` checked by `lstart` and installed daemon path), and removes `hub.json`.
  - Under quit budget pressure (`SHUTDOWN_BUDGET_MS.devices = 8 s`), `terminateRunningDeviceCommands()` sets `commandsCancelledForQuit = true` and `SIGTERM`s all active helper commands so post-deadline commands cannot spawn or outlive quit.
  - `createDeviceRecorder` bounds recording stop (`SIGINT` → `SIGKILL` after 15 s) and cleans up Android remote files once per entry; `terminate()` immediately `SIGKILL`s live recorder children.
  - **Verification boundary:** Fake-process/fake-clock unit tests (`npm run test:devices`); real Xcode `simctl` / Android emulator / SSH host teardown requires macOS hardware/simulator acceptance.
- **`backend:M130` Terminal (`main/services/terminal.ts`, `terminal-spawn-helper.ts`):**
  - `create()` revalidates `owner` and `webContentsEpochs` across every async step before spawning, validates `pty.pid > 0` (marking `unverifiableWorkspaces` fail-closed otherwise), records `pty.pid` as the POSIX session ID for worktree cleanup, and registers `onExit` before owner invalidation so a synchronous teardown always settles `exited`.
  - `terminate()` clears coalesce timers, sends `SIGHUP` to `-pid` + `pty.kill()`, escalates to `SIGKILL` after `killGraceMs` (2 s), and releases `settleExit` after a second grace interval. `closeForWorkspaceAndWait()` waits for pending PTY exits and audits every tracked POSIX session ID via `managedWorktreeSessionHasMembers`, throwing `ManagedWorktreeProcessActiveError` if any process survives or is unverifiable. `flushHistory()` drains debounced scrollback writes during quit (`2 s` budget).
  - **Verification boundary:** Unit tests with coverage gate (`npm run test:terminal:coverage`).
- **`backend:M156` & `clients:C43` Ghostty (`renderer/lib/ghostty-terminal/surface.ts`, `runtime.ts`, `core.ts`):**
  - `GhosttyTerminalSurface.dispose()` is idempotent (`this.disposed = true`), disconnects `ResizeObserver`, removes font/DPR/appearance/DOM listeners, clears selection-scroll, cursor-blink, synchronized-output, composition-suppression, and resize-debounce timers (flushing final grid dimensions once on unmount), cancels `requestAnimationFrame`, disposes `GhosttyTerminalCore` (freeing WASM handles; `runtime.ts` zero-initializes handle slots so partial-init disposal is safe), and removes mounted DOM nodes. All post-dispose callbacks guard on `this.disposed` and monotonic font/copy/paste tokens.
  - **Verification boundary:** Headless unit/DOM-mock tests (`npm run test:ghostty-terminal`); GPU/canvas presentation and real IME composition require Electron/browser acceptance.

### `cli-native:N13`, `O01` — iMCP launcher and bounded-command guard

**Disposition:** Retain both (read-audited; native/helper boundaries unchanged).

- **`cli-native:N13` (`native/imcp-launcher/main.swift`):** Verifies Apple static code-signing requirements on `iMCP.app` (`co.dododo.iMCP`) and `imcp-server` (`TeamIdentifier TTY35UM57S`, no network access) before spawning with `LaunchCodeRequirement`. Installs a `SIGTERM` `DispatchSource` that `SIGKILL`s `-child.processIdentifier`, and a `terminationHandler` that `SIGKILL`s the child's process group on exit before propagating exit/signal status. **Verification boundary:** Static read audit; code-signature execution requires signed macOS host binary acceptance.
- **`cli-native:O01` (`scripts/bounded-command-guard.mjs`):** Detached process-group lease wrapper that ignores `SIGTERM`/`SIGINT` itself so it remains the occupied group leader until `terminate` / `release` / IPC `disconnect` runs `terminateGroup(graceMs)` (idempotent `terminating` flag: `SIGTERM` to `-process.pid`, then `SIGKILL` to `-process.pid` after `graceMs`, followed by `process.exit(70)`). **Verification boundary:** Exercised by real-process bounded-shell unit tests (`main/services/bounded-shell-command.test.ts`).

### Rank 13 capture and input owners (`backend:M131`, `M133`–`M138`)

**Disposition:** Retain all owners; static/unit lifecycle verified, physical hardware/OS-permission acceptance not claimed here.

| Inventory | Owner(s) | Lifecycle & Teardown Invariants | Verification Boundary |
|---|---|---|---|
| `backend:M131` | `main/services/dictation-coordinator.ts`, `dictation-paste.ts`, `linux-dictation-portal.ts` | Single serialized promise queue (`enqueue`); explicit `DictationStage` (`idle → starting → recording → transcribing → delivering → idle`); operation-ID fencing on `release`/`result`/`error`; audio-scaled transcription watchdog; `dispose()` sets `disposed`, clears hide/release/watchdog timers, ends hold-watch, destroys pill. | Unit/mocked-timer tests (`npm run test:voice`); real macOS Accessibility/Secure Input/hotkey release and Linux xdg-desktop-portal require desktop hardware acceptance. |
| `backend:M133` | `main/services/gemini-live/service.ts` | `shuttingDown` blocks new sessions and `bindDisplayMedia`; `shutdown()` aborts active sessions, closes protocols, disposes display bindings, and awaits `pendingThreadFinalization` and in-flight starts (bounded by `SHUTDOWN_BUDGET_MS.geminiLive = 3 s`). | Unit tests (`npm run test:gemini-live`); live audio/screen-capture permissions and real Google Live WebSocket require hardware/authorized-packaged acceptance (`test:gemini-live:packaged:authorized`). |
| `backend:M134`–`M137` | `main/services/local-speech-worker-host.ts`, `local-speech-lane.ts`, `local-speech-process-core.ts`, `local-speech-engine.ts`, `local-speech-downloads.ts` | `LocalSpeechLane` serializes access to the single worker and aborts queued vs active callers cleanly. `LocalSpeechWorkerHost` fences forks with monotonic `generation`, retires workers before replacing models (`retirementsSettled()` guarantees two native models are never resident at once), escalates stubborn workers to `SIGKILL` after `exitWaitMs` (2 s), and `shutDown()` detaches synchronously while still tracking background `SIGKILL` escalation. | Fake-process unit tests (`npm run test:voice`); real sherpa-onnx native memory release and microphone capture require hardware/smoke acceptance (`test:stt-smoke`). |
| `backend:M138` | `main/services/tts/service.ts`, `audio-store.ts`, `browser/recordings.ts`, `devices/device-recording.ts` | `createTtsService` enforces one active job (`cancelActiveJob`), per-document owner invalidation releasing `audioStore` bytes and cancelling active jobs, pause-wait wakeups on termination, and idempotent start intent keys per document. Recording owners bound duration and clean up temp/remote files on stop/discard/quit. | Unit/loopback tests (`npm run test:tts`, `test:browser`, `test:devices`); real audio output playback and OS screen-recording permissions require hardware acceptance. |

### Rank 14 remainder: startup and updater owners (`backend:M002`–`M004`, `M165`, `M192`)

**Disposition:** Retain all owners.

| Inventory | Owner(s) | Lifecycle & Teardown Invariants | Verification Boundary |
|---|---|---|---|
| `backend:M002` | `main/application-lifecycle-core.ts`, `main/services/quit-barrier.ts` | Pure core already extracted: `createLifecycleCheck`, `createUpdateInstallIntent`, `settleUpdateInstallQuit`, `closeRendererBeforeShutdown` (5 s hang deadline → `destroy()`), `withDeadline`, `joinInFlight`, `requireWithinDeadline`. | Unit tests (`main/services/quit-barrier.test.ts`, `main/services/onboarding-reset-lifecycle.test.ts`). |
| `backend:M003`, `M004` | `main/services/startup-ipc-admission.ts`, `startup-chat-reconciliation.ts`, `renderer-crash-recovery.ts`, `main/index.ts` startup sequence | `installProcessStartupIpcAdmission` holds every `ipcMain.handle` invoke in arrival order until `openProcessStartupIpcAdmission()` runs strictly after all durable reconciliation finishes. `decideRendererRecovery` caps automatic reloads at 3 per 60 s with exponential backoff (`250 ms` → `2 s`). Startup failure destroys an unadmitted window and joins `shutdownAndQuit()` (falling back to `app.exit(1)` if Computer Use persistence refuses quit with no window left). | Unit tests (`npm run test:diagnostics`, `test:chat-visibility`); full Electron cold-start sequence requires Electron E2E. |
| `backend:M165`, `M192` | `main/services/app-updater-core.ts`, `app-updater.ts`, `app-updater-linux.ts`, `app-updater-linux-package.ts` | `AppUpdateController` owns explicit snapshot phases (`idle → checking → downloading → ready | error`), single-flight `operationPromise`, monotonic progress guard, and `dispose()` that stops future publications while preserving a completed `ready` snapshot for quit-time install handoff. `AppUpdateService` owns 15 s initial / 6 h periodic / backoff retry timers, 2 min download-stall watchdog (`CancellationToken`), `AppUpdateInstallHandoff` (catching synchronous `quitAndInstall` failure), AppImage SHA-512 atomic replacement, and DEB/RPM pre-quit `pkexec` install (`autoInstallOnAppQuit = false`). `dispose()` clears all timers, cancels active download, and detaches updater listeners. | Pure core & Linux installer unit tests (`npm run test:branding`); real Squirrel/macOS code-signed update install and `pkexec` prompt require packaged release acceptance. |

## Cross-lane shutdown and restart trace (P1–P5)

Traced end-to-end across `main/index.ts` (`requestApplicationQuit`, `runShutdownAndQuit`, `cleanupApplication`, and `app.whenReady` startup reconciliation) and the landed P1–P4 owners (`remote-durable-operations.md`, `.memory/remote-and-cli.md`, `.memory/desktop-lifecycle-and-teardown.md`):

### Shutdown order (`runShutdownAndQuit`)

1. **Admission & pre-shutdown durability (outside ceiling):**
   - `createLifecycleCheck` serializes quit against close/reload/onboarding reset; `shutdownAndQuit` uses `joinInFlight` so concurrent callers join one run.
   - `shutdownStarted = true` and `llmClient.setQuitInProgress(true)` block new owed-turn launches (`P1`).
   - `prepareComputerUseForQuit()` persists Computer Use state within `PRE_SHUTDOWN_BUDGET_MS.computerUseSettings` (5 s). Failure rolls back `shutdownStarted`, withdraws `updateInstall`, clears `quitInProgress`, and leaves Aiden open.
   - `armShutdownCeiling()` arms the hard ceiling (`SHUTDOWN_HARD_CEILING_MS`, exiting with code `1` if any step escapes its per-step budget).
2. **Serial drain of active producers (P1 → P5 → P2/P3):**
   - `closeLazyIpcGroups()` fences all lazy IPC groups (refusing new invokes on untouched, in-flight, and already-loaded groups without importing untouched modules), and any already-in-flight lazy IPC module imports settle within `SHUTDOWN_BUDGET_MS.lazyIpcLoads` (2 s) without running their registrars or dispatching invokes, ensuring module-level subsystem registrations complete before teardown peeks.
   - `stopKeepAwake()` and `shutdownGoalLoop()` halt new goal rounds synchronously.
   - `storageUsageService.shutdown()` (6 s) stops storage sweeps before chats/worktrees tear down.
   - `geminiLiveService.shutdown()` (3 s, Rank 13) closes Live sessions and flushes thread finalization.
   - `llmClient.abortAll()` + `llmClient.shutdown()` (7 s, `P1` `M005`/`M006`/`M012`/`M177`) aborts active parent generations, drains settlement through `settleGeneration`, and prevents owed turns from starting.
   - `shutdownFollowThrough()` (6 s, `P5` `M112`) stops background jobs and persists check/follow state.
   - `modelPaceRecorder.flush()` (1 s).
   - `subagentRuntimeRegistry.shutdown()` (7 s, `P1`/`P5` `M102`/`M103`/`subagent-shell.ts`) drains child runtimes and shell brokers.
   - `spending.flush()`, `usageLimits.flush()`, `usageStore.flush()` (1 s); `analyticsService().shutdown()` (2 s, `M166`); optional packaged-soak receipt finalization (exiting `1` on receipt failure).
   - `stopAidenRemoteServiceAndSettle()` (5 s, `P2`/`P3` `M056`/`M057`/`M178` + streams/idempotency) closes the Remote HTTP/SSE server, revokes/drains in-flight operations, and settles durable operation snapshots.
3. **Synchronous cut (`cleanupApplication`, idempotent):**
   - Disposes `appUpdateService`, global shortcuts, dictation (`M131`), quick chat, local speech (`M134`–`M137`), Foundation Models connection, `formFillRuntime`, `computerUseStatus` invalidation, `scheduleService.stop()` (`P6`), `stopScheduledTaskTriggers()`, `telegramService.stop()`, `llmClient.abortAll()`, `subagentRuntimeRegistry.abortAll()`, watchers, and triggers `mcpManager.closeAll({ final: true })`.
4. **Parallel bounded teardown (P2, P4, P5, P6):**
   - Provider OAuth sign-in (`2 s`, `M078`); Computer Use host (`5.5 s`, `M116`–`M118`).
   - Bot ingress stop (`scheduleService.stopAndSettle()` + `telegramService.stopAndSettle()`, `5.5 s`) is requested before `shutdownBotSessionRuntime()` (`5 s`, `M023`/`M024`), reducing the chance of late harness opens while harnesses close and release profile locks. This ordering is **not** a strict ingress settlement fence (see the late-send / 5 s timeout gap below).
   - `subagentRunStore.flush()` + `close()` (`3 s`); `terminalService.flushHistory()` (`2 s`, `M130`).
   - `createImagesRuntime.shutdown("app-quit")` (`5 s`) **strictly before** `studioAssetStore.close()` (`2 s`).
   - `browserService.shutdown()` (`3 s`, `M125`); `shutdownBotComputers(4_000)` (`5 s`, `M121`/`M122`); `shutdownDevices()` (`8 s`, `M126`, calling `terminateDeviceHelperCommands()` on timeout); `settleFoundationModelsHelperStops(1_500)` (`2 s`); `mcpManager.closeAllWithin(2_000)` (`3 s`); `shutdownAntigravity()` (`4 s`, `M089`/`M090`).
5. **Final diagnostics & exit:**
   - Flushes subagent diagnostics, diagnostic journal, and diagnostic health (`1 s` each).
   - Sets `forceAppQuit = true`; if `updateInstall.take()` is armed, hands off to `appUpdateService.installDownloadedUpdateAndRestart()` (disarming ceiling on success), else calls `app.quit()`.

### The Rust app

**Desktop.** The steps, their order and their deadlines are in `rust/apps/aiden-desktop/src/kernel_features/teardown.rs`; `aiden-kernel` runs them (`run_teardown`) when the app is dropped. They follow the list above, then `quit/mod.rs` ends the background runtime (5 s), closes the stores (the subagent runs: 3 s, shared with their last flush) and unties the services. The hard ceiling is 5 s above the sum of all these deadlines. Background subagents are saved as interrupted (3 s) before any helper is told to stop; what stopped helpers still report is saved once the replies are over.

- Every way out goes through `teardown::quit` or `commit_quit`: the menu, **Close → Quit** in Images, the last window, an update, an onboarding reset, and SIGTERM, SIGINT or SIGHUP (`quit_signals.rs` next to it). Each asks first about unsaved edits and image requests in flight; an update that is called off there installs nothing later. A second signal, more than a second after the first, kills the running commands and exits with 130, unless the person answered the first one's question with Cancel: then the next signal asks again. Quitting then saves Computer Use as off (5 s, or the app stays open) and commits the `QuitFence`. From then on no reply, queued message, title, goal round, Bot turn or scheduled run starts.
- A reply the quit cuts off is saved with its text, its finished steps and `application_shutdown`, so **Resume** works on the next launch. A Stop pressed while the turn is being settled still counts as a Stop. The wait for the replies lasts until the window has been handed each one's end, not only until its run is over.
- A scheduled run whose reply the quit cuts off records its half answer, its chat and "Stopped before it finished.", and that chat offers **Resume** too. Runs without a reply in flight are cancelled at once. Side questions (`/btw`) end first and are not saved.
- The person's hooks end after the replies and the helpers, because their end can start one more: the background ones, and the setup of a new worktree that is still waited for (2 s). None starts after that.
- Closing the window while the app stays open (macOS) asks about unsaved edits too. **Discard** drops them with the window (the open file, the image editor and the design canvases), so a later quit does not ask about work nobody can see. A quit that has something to ask while no window is open opens the window first.
- Remote Access starts and stops away from the window's thread (`remote_access/away.rs`), so a quit can come while it still starts: what is being built is waited for, then stopped, and nothing starts it again.
- Terminals get SIGHUP together, then SIGKILL for those that stay. Main does not wait for that when a terminal runs without its daemon, so such a shell can outlive the app.

**`aiden serve`.** `rust/apps/aiden-server/src/stopping.rs`. New commands and connections are refused first. Then chats (8 s), Bots (6 s), Aiden Remote (6 s) and the scheduler (7 s) stop side by side, then the commands already sent finish (1.5 s), then the socket, the hooks and usage data. Chats close their intake before anything else stops, give background subagents 3 s, and save each running answer as `application_shutdown`. Bots stop only once each running turn is saved as one to resume. A part that misses its deadline is named on stderr and left behind. A second SIGINT, SIGTERM or SIGHUP kills the running commands and exits with 130, and so does a stop that takes 13 s, because `aiden serve stop` sends SIGKILL after 15 s. Main has no deadlines here.

### Restart reconciliation order (`app.whenReady`, before `openProcessStartupIpcAdmission`)

All renderer invokes are held by `startup-ipc-admission.ts` until every recovery step below settles:
1. Studio assets & `createImagesRuntime.initialize()` restart sweep (before any image run starts).
2. `displayImageArtifactStore` / `generativeUiArtifactStore` initialization (quarantining corrupt staging or failing closed on chat mutations) and `subagentRunStore.initialize()`.
3. `reapFollowThroughProcesses()` (`M112` `reapPreviousLaunch()` — **before** chat or worktree deletion so orphaned shells cannot hold files open).
4. `reconcilePendingChatDeletions()` (`P4` roll-forward across tool outputs, image/HTML artifacts, Pi effects/compaction, design canvas, `chatStore`, inbox state), followed by `sweepOrphanedEphemeralChats()` and `prepareNoWorkspaceChats()`.
5. Recovery of staged image (`M147`) and HTML artifacts into interrupted assistant messages.
6. `startBotApplication()` (rolls forward `bot-lifecycle-journal-core` pending create/delete/model ops, `M026`/`M035`; reconciles Bot sessions & pending deletes) and background `reconcileBotComputers()` (`M121`/`M122`).
7. `migrateLegacyEmptyWorkspaceChats()` (throwing `EmptyChatMigrationSnapshotError` aborts startup rather than admitting writers after an uncertain snapshot), `reconcileChatScopedStores` (Pi effect & compaction stores against full unfiltered `chatStore.list()`), and `reconcilePendingManagedWorktreeDeletions()` (`P4` `git.ts`, blocking each pending workspace via `scheduleService.cancelWorkspace` + `backgroundJobs.stopWorkspace`).
8. Credential reconciliation: `reconcilePendingProviderCredentialRotation()`, `reconcilePendingMcpCredentialCleanup()`, `cleanupRetiredMcpServerCredentials()`, `sealPlaintextMcpServerFields()`.
9. Follow-through & goal restoration (`startFollowThrough()`, `startGoalLoop()` — active goals come back paused), `childChatCompletions.recoverOwed()`, `startKeepAwake()`, and `initializeAidenRemoteService()`.
10. `openProcessStartupIpcAdmission()` — only now do renderer invokes, `scheduleService.start()` (with lock-screen catch-up deferral), `startScheduledTaskTriggers()`, `telegramService.start()`, and `appUpdateService.start()` activate, each guarded by `if (shutdownHasBegun()) return`.

### Cross-lane gaps noted (none silently hidden)

- Every step in `runShutdownAndQuit` is bounded by `settleShutdownStep` so a wedged step cannot hang quit, and `SHUTDOWN_HARD_CEILING_MS` forces `app.exit(1)` as a last resort. When a step times out (e.g., `parentGenerations`, `subagentRuntime`, `botRuntime`, or `mcpServers`), physical cleanup may still be finishing asynchronously or left to next-launch crash recovery (`reapPreviousLaunch()`, `reconcilePendingChatDeletions()`, `reconcilePendingManagedWorktreeDeletions()`, `pending-deletes.json`, `pi-durable` interrupted state).
- **Bot ingress stop vs. runtime shutdown late-send gap:** Running `scheduleService.stopAndSettle()` before `shutdownBotSessionRuntime()` requests stop first, rather than guaranteeing strict ingress settlement before harnesses close:
  - `scheduleService.stopAndSettle()` (`main/services/schedule-service-core.ts`) races `cancelAndSettle()` against a 5 s cap and returns with a warning even while `runningTasks` are still live.
  - In `main/services/scheduled-bot-routines.ts`, `abortable(ports.send(...), signal)` only races cancellation against an already-started `ports.send()` promise without cancelling the underlying `send()` call.
  - `BotSessionService.send()` and `openBot()` (`main/services/bot-runtime/bot-session-service.ts`) do not check `shuttingDown` (only `appendEntry` checks `shuttingDown`); harness admission closes only once `BotHarnessHost.shutdown()` flips `shutDown = true` and rejects subsequent `host.open()` calls with `BotHarnessHostClosedError`. A late in-flight `send()` can therefore still race into `openBot()` before `host.shutdown()` begins.
- `aiden serve stop` in `packages/cli` still cannot reap an MCP group whose wrapper exited (documented under MCP stdio servers above).
- No end-to-end Electron multi-subsystem kill-and-restart harness exists across all P1–P5 lanes simultaneously; verification combines this static trace with per-lane unit/integration suites and the packaged subagent/compaction/diagnostics acceptance scripts.

