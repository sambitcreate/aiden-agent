import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import test from "node:test";
import {
  createLifecycleCheck,
  createShutdownReactivationController,
  createUpdateInstallIntent,
  hasShutdownBegun,
  isTerminalShutdownState,
  settleUpdateInstallQuit,
  shouldAllowAuxiliaryWindowClose,
  whenLifecycleCheckFree,
  shouldQuitAfterAllWindowsClose,
  shouldReleaseAuxiliaryWindows,
  type ProtectedWindowAction,
} from "./application-lifecycle-core.js";
import { createLazyModule } from "./lazy-module.js";
import { commitProcessShutdownAfter, createProcessQuitFence } from "./process-quit-fence.js";
import { createDeepLinkCoordinator } from "./services/deep-link.js";
import { createLastSafeSnapshotReload } from "./services/portable-config-watch-core.js";
import { createRendererReadinessGate } from "./services/renderer-readiness-core.js";

test("macOS retains its conventional last-window behavior", () => {
  assert.equal(shouldQuitAfterAllWindowsClose("darwin", false), false);
});

test("Linux quits without background ownership and stays alive for Remote Access", () => {
  assert.equal(shouldQuitAfterAllWindowsClose("linux", false), true);
  assert.equal(shouldQuitAfterAllWindowsClose("linux", true), false);
});

test("a hidden helper window never keeps a closing app alive on Linux and Windows", () => {
  const helper = { auxiliary: true };
  const app = { auxiliary: false };
  // Only the hidden snapshot window is left: release it so the app can quit.
  assert.equal(shouldReleaseAuxiliaryWindows("linux", false, [helper]), true);
  assert.equal(shouldReleaseAuxiliaryWindows("win32", false, [helper, helper]), true);
  // A real window is still open, macOS keeps running, or Remote Access keeps Aiden alive.
  assert.equal(shouldReleaseAuxiliaryWindows("linux", false, [helper, app]), false);
  assert.equal(shouldReleaseAuxiliaryWindows("darwin", false, [helper]), false);
  assert.equal(shouldReleaseAuxiliaryWindows("linux", true, [helper]), false);
  // Nothing is left to release; Electron already reports every window closed.
  assert.equal(shouldReleaseAuxiliaryWindows("linux", false, []), false);
});

/**
 * Electron's order on Linux: destroying the last window fires closed,
 * window-all-closed, app.quit() and before-quit before destroy() returns.
 * before-quit ignores a quit while a lifecycle check is in flight.
 */
function lastWindowApp(check: ReturnType<typeof createLifecycleCheck>) {
  const quits: string[] = [];
  const beforeQuit = () => {
    if (check.inFlight) return;
    quits.push("shutdown");
  };
  return { quits, destroyWindow: () => beforeQuit() };
}

test("a forced close of the last window still quits the app", async () => {
  const check = createLifecycleCheck((error) => assert.fail(String(error)));
  const app = lastWindowApp(check);

  // The close path: claim the check, decide to force, release in finally.
  assert.equal(check.tryBegin(), true);
  try {
    await Promise.resolve();
    check.afterRelease(app.destroyWindow);
    assert.deepEqual(app.quits, [], "the window is not destroyed while the check is held");
  } finally {
    check.release();
  }
  assert.deepEqual(app.quits, ["shutdown"]);
});

test("only one lifecycle action holds the check, and queued work runs once", () => {
  const errors: unknown[] = [];
  const check = createLifecycleCheck((error) => errors.push(error));
  let runs = 0;
  assert.equal(check.tryBegin(), true);
  assert.equal(check.tryBegin(), false);
  check.afterRelease(() => {
    runs += 1;
  });
  check.afterRelease(() => {
    throw new Error("window already gone");
  });
  check.afterRelease(() => {
    runs += 1;
  });
  check.release();
  check.release();
  assert.equal(runs, 2);
  assert.equal(errors.length, 1);
  assert.equal(check.inFlight, false);
  assert.equal(check.tryBegin(), true);
});

test("an accepted update install that never reaches the quit is withdrawn", async () => {
  const outcomes: Array<[string, () => Promise<boolean>, number]> = [
    ["the quit began", async () => true, 0],
    ["another lifecycle action held the check", async () => false, 1],
    [
      "the quit failed",
      async () => {
        throw new Error("window gone");
      },
      1,
    ],
  ];
  for (const [name, quit, expected] of outcomes) {
    let withdrawn = 0;
    const errors: unknown[] = [];
    await settleUpdateInstallQuit(
      quit,
      () => {
        withdrawn += 1;
      },
      (error) => errors.push(error),
    );
    assert.equal(withdrawn, expected, name);
    assert.equal(errors.length, name === "the quit failed" ? 1 : 0, name);
  }
});

test("deferred quit work waits for the action holding the check, whoever that is", () => {
  const check = createLifecycleCheck(() => assert.fail("no action should throw"));
  const ran: string[] = [];
  assert.equal(check.tryBegin(), true);
  whenLifecycleCheckFree(check, () => {
    ran.push("install quit");
  });
  assert.equal(ran.length, 0, "a quit already deciding owns the outcome until it releases");

  // The first queued action takes the check, so the next must keep waiting.
  whenLifecycleCheckFree(check, () => {
    ran.push("second");
  });
  check.release();
  assert.deepEqual(ran, ["install quit", "second"]);

  whenLifecycleCheckFree(check, () => {
    ran.push("free");
  });
  assert.deepEqual(ran, ["install quit", "second", "free"], "a free check runs at once");
});

test("work queued behind a check retaken during release runs after that release", () => {
  const check = createLifecycleCheck(() => assert.fail("no action should throw"));
  const ran: string[] = [];
  assert.equal(check.tryBegin(), true);
  whenLifecycleCheckFree(check, () => {
    ran.push("takes the check");
    assert.equal(check.tryBegin(), true);
  });
  whenLifecycleCheckFree(check, () => {
    ran.push("waits for it");
  });
  check.release();
  assert.deepEqual(ran, ["takes the check"]);
  check.release();
  assert.deepEqual(ran, ["takes the check", "waits for it"]);
});

function installIntent() {
  const state = { shutdownStarted: false, announced: 0 };
  const intent = createUpdateInstallIntent({
    shutdownStarted: () => state.shutdownStarted,
    onWithdrawn: () => {
      state.announced += 1;
    },
  });
  return { state, intent };
}

test("a renderer veto keeps the install for its retry, however many callers withdraw", () => {
  const { state, intent } = installIntent();
  intent.arm();
  intent.retryScheduled();
  // The vetoed quit's own cleanup and the wrapper around it both withdraw.
  intent.withdraw();
  intent.withdraw();
  assert.equal(intent.armed, true);
  assert.equal(state.announced, 0);
  intent.retryBegan();
  assert.equal(intent.take(), true, "the retried quit installs the update");
  assert.equal(intent.armed, false);
});

test("a retry the person then declines withdraws the install once", () => {
  const { state, intent } = installIntent();
  intent.arm();
  intent.retryScheduled();
  intent.retryBegan();
  intent.withdraw();
  intent.withdraw();
  assert.equal(intent.armed, false);
  assert.equal(state.announced, 1);
  assert.equal(intent.take(), false, "a later ordinary quit installs nothing");
});

test("a shutdown under way keeps the install, and failing it lets the withdrawal through", () => {
  const { state, intent } = installIntent();
  intent.arm();
  state.shutdownStarted = true;
  intent.withdraw();
  assert.equal(intent.armed, true);
  state.shutdownStarted = false;
  intent.withdraw();
  assert.equal(intent.armed, false);
});

class FakeLifecycleWindow extends EventEmitter {
  readonly webContents = new EventEmitter();
  destroyed = false;
  visible = false;
  preventUnload = false;
  closeRequested = 0;

  isDestroyed(): boolean {
    return this.destroyed;
  }

  show(): void {
    if (!this.destroyed) this.visible = true;
  }

  destroy(): void {
    if (this.destroyed) return;
    this.destroyed = true;
    this.visible = false;
    this.emit("closed");
  }

  /** Simulates Electron's BrowserWindow.close() including close + will-prevent-unload vetoes. */
  attemptClose(): boolean {
    if (this.destroyed) return true;
    let closePrevented = false;
    this.emit("close", {
      preventDefault: () => {
        closePrevented = true;
      },
    });
    if (closePrevented) return false;

    if (this.preventUnload) {
      let unloadForced = false;
      this.webContents.emit("will-prevent-unload", {
        preventDefault: () => {
          unloadForced = true;
        },
      });
      if (!unloadForced) return false;
    }

    this.destroyed = true;
    this.visible = false;
    this.emit("closed");
    return true;
  }
}

function createDeferred<T = void>() {
  let resolve!: (value: T | PromiseLike<T>) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

test("clicking the Dock icon during a committed quit opens no window, skips lazy loads, and lets app.quit() finish", async () => {
  const fence = createProcessQuitFence();
  const readiness = createRendererReadinessGate();
  readiness.reset();
  let mainWindow: FakeLifecycleWindow | null = null;
  let protectedAction: ProtectedWindowAction | null = null;
  let shutdownStarted = false;
  let forceAppQuit = false;
  const cleanupStarted = false;
  const openWindows = new Set<FakeLifecycleWindow>();
  let windowsCreated = 0;
  let foundationLoaderCalls = 0;
  let foundationRejections = 0;
  let deepLinkNavigations = 0;

  const foundationModelsModule = createLazyModule(
    async () => {
      foundationLoaderCalls += 1;
      return { status: async () => "ready" };
    },
    { isShutdownCommitted: () => fence.isShutdownCommitted() },
  );

  const deepLinks = createDeepLinkCoordinator({
    listRegularChats: async () => [{ id: "chat-1", workspaceId: "ws-1" }],
    listWorkspaces: async () => [{ id: "ws-1" }],
    navigateToPath: async () => {
      deepLinkNavigations += 1;
    },
    logWarn: () => undefined,
  });
  await deepLinks.markReadyAndFlush();

  const terminalState = () => ({
    forceAppQuit,
    shutdownCommitted: fence.isShutdownCommitted(),
    cleanupStarted,
  });

  const showMainWindow = () => {
    if (isTerminalShutdownState(terminalState())) return;
    windowsCreated += 1;
    const win = new FakeLifecycleWindow();
    mainWindow = win;
    openWindows.add(win);
    win.on("close", (event: { preventDefault(): void }) => {
      controller.onWindowClose(win, event);
    });
    win.on("closed", () => {
      openWindows.delete(win);
      if (mainWindow === win) mainWindow = null;
      protectedAction = null;
    });
  };

  const controller = createShutdownReactivationController<FakeLifecycleWindow>({
    getTerminalShutdownState: terminalState,
    getProtectedAction: () => protectedAction,
    getMainWindow: () => mainWindow,
    refreshFoundationModelsStatus: () => {
      void foundationModelsModule.load().catch(() => {
        foundationRejections += 1;
      });
    },
    showMainWindow,
    handleIncomingUrl: (url) => deepLinks.handleIncomingUrl(url),
    handleArgv: (argv) => deepLinks.handleArgv(argv),
    requestWindowClose: (win) => {
      win.closeRequested += 1;
    },
    disposeRendererReadiness: () => readiness.dispose(),
  });

  // A waiter blocked on renderer readiness must unblock as soon as shutdown commits.
  let readinessSettled = false;
  const waitingForRenderer = readiness.wait().then(() => {
    readinessSettled = true;
  });

  // Start and commit shutdown (simulating macOS quit with no main window open).
  shutdownStarted = true;
  assert.equal(hasShutdownBegun({ shutdownStarted, ...terminalState() }), true);
  const gate = await commitProcessShutdownAfter(fence, async () => undefined);
  assert.equal(gate.committed, true);
  controller.onTerminalShutdownCommitted();
  await waitingForRenderer;
  assert.equal(readinessSettled, true);

  // Simulate Dock click (`activate`), deep link (`open-url`), and second-instance mid-teardown.
  controller.onActivate();
  controller.onOpenUrl("aiden://chat/chat-1");
  controller.onSecondInstance(["aiden://chat/chat-1"]);
  await new Promise((resolve) => setImmediate(resolve));

  assert.equal(windowsCreated, 0, "no window may open after shutdown commits");
  assert.equal(openWindows.size, 0);
  assert.equal(foundationLoaderCalls, 0, "Foundation Models lazy module must not load");
  assert.equal(foundationRejections, 0, "no lazy-module rejection during shutdown");
  assert.equal(deepLinkNavigations, 0);

  // Final app.quit() closes every remaining window cleanly without stalling.
  forceAppQuit = true;
  const allClosed = [...openWindows].every((win) => win.attemptClose());
  assert.equal(allClosed, true);
  assert.equal(openWindows.size, 0);
});

test("lingering main and auxiliary windows close cleanly during terminal shutdown even with beforeunload vetoes", async () => {
  const fence = createProcessQuitFence();
  const readiness = createRendererReadinessGate();
  let mainWindow: FakeLifecycleWindow | null = null;
  let protectedAction: ProtectedWindowAction | null = null;
  let forceAppQuit = false;
  const cleanupStarted = false;
  let interactiveVetoes = 0;

  const terminalState = () => ({
    forceAppQuit,
    shutdownCommitted: fence.isShutdownCommitted(),
    cleanupStarted,
  });

  const controller = createShutdownReactivationController<FakeLifecycleWindow>({
    getTerminalShutdownState: terminalState,
    getProtectedAction: () => protectedAction,
    getMainWindow: () => mainWindow,
    refreshFoundationModelsStatus: () => undefined,
    showMainWindow: () => undefined,
    handleIncomingUrl: () => "rejected",
    handleArgv: () => "none",
    requestWindowClose: (win) => {
      win.closeRequested += 1;
    },
    disposeRendererReadiness: () => readiness.dispose(),
  });

  const attachMainHandlers = (win: FakeLifecycleWindow) => {
    win.on("close", (event: { preventDefault(): void }) => {
      controller.onWindowClose(win, event);
    });
    win.webContents.on("will-prevent-unload", (event: { preventDefault(): void }) => {
      controller.onWillPreventUnload(event, () => {
        interactiveVetoes += 1;
      });
    });
  };

  // While running, an unprotected close is intercepted by close-guard.
  const firstWindow = new FakeLifecycleWindow();
  mainWindow = firstWindow;
  attachMainHandlers(firstWindow);
  assert.equal(firstWindow.attemptClose(), false);
  assert.equal(firstWindow.closeRequested, 1);
  assert.equal(firstWindow.isDestroyed(), false);

  // An auxiliary window (Quick Chat / Bot Bubbles) hides instead of closing while running.
  const auxWindow = new FakeLifecycleWindow();
  let auxHidden = 0;
  auxWindow.on("close", (event: { preventDefault(): void }) => {
    if (
      !shouldAllowAuxiliaryWindowClose({
        destroying: false,
        shutdownCommitted: fence.isShutdownCommitted(),
      })
    ) {
      event.preventDefault();
      auxHidden += 1;
    }
  });
  assert.equal(auxWindow.attemptClose(), false);
  assert.equal(auxHidden, 1);

  // Committing shutdown destroys the lingering main window immediately.
  const gate = await commitProcessShutdownAfter(fence, () => undefined);
  assert.equal(gate.committed, true);
  controller.onTerminalShutdownCommitted();
  assert.equal(firstWindow.isDestroyed(), true);

  // Even if another window with protectedAction=null and a beforeunload veto
  // receives close during terminal shutdown, both close and will-prevent-unload
  // let app.quit() complete without stalling or triggering interactive retry.
  const lateWindow = new FakeLifecycleWindow();
  lateWindow.preventUnload = true;
  protectedAction = null;
  attachMainHandlers(lateWindow);
  forceAppQuit = true;
  assert.equal(lateWindow.attemptClose(), true);
  assert.equal(lateWindow.isDestroyed(), true);
  assert.equal(lateWindow.closeRequested, 0);
  assert.equal(interactiveVetoes, 0);

  // Auxiliary window also allows close after shutdown commits so app.quit() finishes.
  assert.equal(auxWindow.attemptClose(), true);
  assert.equal(auxWindow.isDestroyed(), true);
});

test("a cancelled pre-commit quit keeps an opening window visible, delivers links, and runs config keychain cleanup", async () => {
  const fence = createProcessQuitFence();
  const readiness = createRendererReadinessGate();
  let shutdownStarted = false;
  const forceAppQuit = false;
  const cleanupStarted = false;
  const protectedAction: ProtectedWindowAction | null = null;
  const openingWindow = new FakeLifecycleWindow();
  const navigatedPaths: string[] = [];

  const terminalState = () => ({
    forceAppQuit,
    shutdownCommitted: fence.isShutdownCommitted(),
    cleanupStarted,
  });

  // Simulate createdWindow.once("ready-to-show") guarded by isTerminalShutdown (not pre-commit shutdownStarted).
  openingWindow.once("ready-to-show", () => {
    if (isTerminalShutdownState(terminalState()) || openingWindow.isDestroyed()) return;
    openingWindow.show();
  });

  const deepLinks = createDeepLinkCoordinator({
    listRegularChats: async () => [{ id: "chat-42", workspaceId: "ws-1" }],
    listWorkspaces: async () => [{ id: "ws-1" }],
    navigateToPath: async (targetPath) => {
      navigatedPaths.push(targetPath);
    },
    logWarn: () => undefined,
  });
  await deepLinks.markReadyAndFlush();

  let dockActivations = 0;
  const controller = createShutdownReactivationController<FakeLifecycleWindow>({
    getTerminalShutdownState: terminalState,
    getProtectedAction: () => protectedAction,
    getMainWindow: () => openingWindow,
    refreshFoundationModelsStatus: () => undefined,
    showMainWindow: () => {
      dockActivations += 1;
    },
    handleIncomingUrl: (url) => deepLinks.handleIncomingUrl(url),
    handleArgv: (argv) => deepLinks.handleArgv(argv),
    requestWindowClose: (win) => {
      win.closeRequested += 1;
    },
    disposeRendererReadiness: () => readiness.dispose(),
  });

  // Portable config keychain cleanup wired like main/index.ts.
  let diskSnapshot = ["key-old", "key-keep"];
  const cleanedUpKeys: string[] = [];
  const reloadConfig = createLastSafeSnapshotReload(
    async () => true,
    async () => [...diskSnapshot],
    async () => true,
    async (previous, current) => {
      if (isTerminalShutdownState(terminalState())) {
        throw new Error("Portable credential reconciliation refused after shutdown committed.");
      }
      for (const key of previous) {
        if (!current.includes(key)) cleanedUpKeys.push(key);
      }
    },
  );
  // Seed initial baseline before quit starts.
  await reloadConfig();

  // Start a pre-commit quit whose Computer Use durability gate is still pending.
  shutdownStarted = true;
  const computerUseGate = createDeferred<void>();
  const quitAttempt = commitProcessShutdownAfter(fence, () => computerUseGate.promise);
  assert.equal(hasShutdownBegun({ shutdownStarted, ...terminalState() }), true);
  assert.equal(isTerminalShutdownState(terminalState()), false);

  // 1. Opening show:false window becomes ready while quit is still cancellable -> must show.
  openingWindow.emit("ready-to-show");
  assert.equal(openingWindow.visible, true);

  // 2. Incoming deep link during cancellable quit -> must not be dropped.
  controller.onOpenUrl("aiden://chat/chat-42");

  // 3. Hand-edit removing a key from config.json during cancellable quit -> cleanup runs.
  diskSnapshot = ["key-keep"];
  await reloadConfig();
  assert.deepEqual(cleanedUpKeys, ["key-old"]);

  // Computer Use durability write fails -> quit cancels and rolls back shutdownStarted.
  computerUseGate.reject(new Error("disk busy"));
  const outcome = await quitAttempt;
  assert.equal(outcome.committed, false);
  shutdownStarted = false;

  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(navigatedPaths, ["/chat/chat-42"]);
  assert.equal(openingWindow.visible, true);
  assert.equal(openingWindow.isDestroyed(), false);

  // App remains fully usable after the cancelled quit.
  controller.onActivate();
  assert.equal(dockActivations, 1);
  openingWindow.on("close", (event: { preventDefault(): void }) => {
    controller.onWindowClose(openingWindow, event);
  });
  assert.equal(openingWindow.attemptClose(), false);
  assert.equal(openingWindow.closeRequested, 1);
});

test("terminal shutdown aborts portable-config reconciliation by throwing so the last-safe baseline is never skipped", async () => {
  const fence = createProcessQuitFence();
  let diskSnapshot = ["key-a", "key-b"];
  let fileChanged = false;
  let reconcileCalls = 0;

  const reloadConfig = createLastSafeSnapshotReload(
    async () => true,
    async () => [...diskSnapshot],
    async () => fileChanged,
    async () => {
      if (
        isTerminalShutdownState({
          forceAppQuit: false,
          shutdownCommitted: fence.isShutdownCommitted(),
          cleanupStarted: false,
        })
      ) {
        throw new Error("Portable credential reconciliation refused after shutdown committed.");
      }
      reconcileCalls += 1;
    },
  );

  // Seed baseline while running (no file change yet).
  await reloadConfig();
  assert.equal(reconcileCalls, 0);

  // Commit terminal shutdown, then simulate a config change hitting reloadConfig.
  fence.commitProcessShutdown();
  diskSnapshot = ["key-b"];
  fileChanged = true;
  await assert.rejects(
    () => reloadConfig(),
    /Portable credential reconciliation refused after shutdown committed\./u,
  );
  assert.equal(reconcileCalls, 0);
});
