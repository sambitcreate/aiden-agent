# Electron E2E `Resulting promise was garbage collected.` — 2026-11-30

Symptom: `aiden.app.evaluate(...)` failed intermittently with `Error: electronApplication.evaluate: Resulting promise was garbage collected.` on synchronous main-process calls right after launch, relaunch, or reload — for example `tests/e2e/chat-top-bar.spec.ts:470` (`BrowserWindow.getAllWindows()[0].setSize(1280, 800)`, run 46495218569 / job 142119443579) and `setWindowWidth` (`tests/e2e/design-mode-helpers.ts:18`) in the design-live specs after relaunch.

Cause:
- Playwright's `ElectronApplication.evaluate` and `evaluateHandle` send CDP `Runtime.callFunctionOn` with `awaitPromise: true` over Electron's Node inspector (`--inspect=0`).
- When a CDP request arrives while Electron's main process is executing a synchronous JavaScript turn (heavy right after `firstAidenWindow` resolves, when `main/index.ts` releases startup IPC admission and dynamically loads deferred background services), Node's inspector IO thread dispatches it through `v8::Isolate::RequestInterrupt`.
- `RequestInterrupt` runs inside the interrupted turn's `v8::MicrotasksScope`, so microtasks do not drain until that turn returns.
- For any synchronous return value (such as `undefined` from `setSize` / `setBounds`), Playwright's `UtilityScript._promiseAwareJsonValueNoThrow` returns the plain value, and V8 Inspector's `ProtocolPromiseHandler` wraps it in a new unreferenced `v8::Promise`, queues its `.then` response microtask, and tracks the promise with a weak global handle (`SetWeak`).
- When the interrupted JS turn resumes and its allocations trigger an ordinary V8 GC (no `--expose-gc` or forced GC involved) before microtasks drain, the unreferenced promise has no strong references, V8 collects it, `GlobalHandles::InvokeFirstPassWeakCallbacks` calls `PromiseHandlerTracker::discard(..., kPromiseCollected)` (`"Promise was collected"`), and Playwright's `crExecutionContext.ts` rewrites that to `Resulting promise was garbage collected.`

Evidence:
- On Electron 43.8.4 (`V8 15.0.245.31-electron.0`) + Playwright 1.62.1 in Linux Cua Space:
  - Under a synthetic allocating JS loop (no `--expose-gc`): raw `app.evaluate` hit `"garbage collected"` 27/40 times and raw `app.evaluateHandle` hit it 38/40 times; `setImmediate`-deferred versions hit 0/40 and 0/40.
  - Against unmodified Aiden across 8 real launches (`setSize` called 30 times right after `domcontentloaded`): raw `app.evaluate` hit `"garbage collected"` 14/240 times; `setImmediate`-deferred `app.evaluate` hit 0/240 times.

Fix:
- `tests/e2e/electron-evaluate.ts` (`patchElectronEvaluate`) wraps `app.evaluate`, `app.evaluateHandle`, and handles returned by `app.evaluateHandle` on every launched Electron app in `tests/e2e/fixtures.ts`.
- Each evaluation returns a `new Promise` whose body runs inside `setImmediate(...)`. Because libuv's immediate queue strongly roots the callback and Promise across the interrupted turn and its microtask drain, V8 cannot collect the Promise during an interrupt GC, and the user function runs and settles on a clean event-loop turn whose microtask queue drains immediately.
- `firstAidenWindow` / `withStartupMilestones` keeps the unpatched `rawEvaluate` so startup-hang diagnostics still work if macOS AppKit stalls before `ready`.
- `tests/e2e/electron-evaluate.test.ts` reproduces the raw V8 Inspector `"Promise was collected"` failure against a busy `node --inspect=0` child and verifies the deferred wrapper eliminates it while preserving sync/async/error/arity/handle semantics.

Rules that follow:
- Do not add catch-and-retry wrappers around `aiden.app.evaluate` or raise timeouts to hide `Resulting promise was garbage collected.`
- Any new `electron.launch(...)` harness that calls `app.evaluate` or `app.evaluateHandle` should apply `patchElectronEvaluate` from `tests/e2e/electron-evaluate.ts`.

Details: `docs/ci.md` (2026-11-30 entry).
