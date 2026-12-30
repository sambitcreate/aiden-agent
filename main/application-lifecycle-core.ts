export type ProtectedWindowAction = "close" | "quit" | "reload" | "onboarding-reset";

export interface TerminalShutdownState {
  forceAppQuit: boolean;
  shutdownCommitted: boolean;
  cleanupStarted: boolean;
}

/**
 * Whether application shutdown has entered a terminal phase that can no longer
 * be cancelled. Excludes pre-commit `shutdownStarted`, because a failed
 * durability gate (for example `prepareComputerUseForQuit`) still cancels the
 * quit and leaves Aiden open.
 */
export function isTerminalShutdownState(state: TerminalShutdownState): boolean {
  return state.forceAppQuit || state.shutdownCommitted || state.cleanupStarted;
}

/**
 * Whether any shutdown phase has started (either pre-commit or terminal), so
 * late startup steps, reactivation events, and new window creation must stop.
 */
export function hasShutdownBegun(
  state: TerminalShutdownState & { shutdownStarted: boolean },
): boolean {
  return state.shutdownStarted || isTerminalShutdownState(state);
}

/**
 * Whether a main-window `close` event should pass straight through instead of
 * being intercepted by `event.preventDefault()` / `requestWindowClose()`.
 *
 * Once terminal shutdown is active, closing any remaining window must never be
 * blocked — even if `protectedAction` was already cleared when an earlier
 * window closed or shutdown began with no window open.
 */
export function shouldAllowMainWindowClose(
  state: TerminalShutdownState & { protectedAction: ProtectedWindowAction | null },
): boolean {
  return (
    isTerminalShutdownState(state) ||
    state.protectedAction === "close" ||
    state.protectedAction === "quit" ||
    state.protectedAction === "onboarding-reset"
  );
}

/**
 * Whether an auxiliary window (`quick-chat`, `bot-bubbles`) should allow its
 * `close` event instead of converting it to hide/tuck via `event.preventDefault()`.
 */
export function shouldAllowAuxiliaryWindowClose(state: {
  destroying: boolean;
  shutdownCommitted: boolean;
}): boolean {
  return state.destroying || state.shutdownCommitted;
}

export interface ShutdownLifecycleWindow {
  isDestroyed(): boolean;
  destroy(): void;
}

export interface PreventableEvent {
  preventDefault(): void;
}

export interface ShutdownReactivationDeps<TWindow extends ShutdownLifecycleWindow> {
  getTerminalShutdownState(): TerminalShutdownState;
  getProtectedAction(): ProtectedWindowAction | null;
  getMainWindow(): TWindow | null;
  refreshFoundationModelsStatus(): void;
  showMainWindow(): void;
  handleIncomingUrl(url: string): "rejected" | "queued" | "dispatched";
  handleArgv(argv: readonly string[]): "rejected" | "queued" | "dispatched" | "none";
  requestWindowClose(window: TWindow): void;
  disposeRendererReadiness(): void;
}

export interface ShutdownReactivationController<TWindow extends ShutdownLifecycleWindow> {
  onActivate(): void;
  onOpenUrl(url: string): void;
  onSecondInstance(commandLine: readonly string[]): void;
  onWindowClose(window: TWindow, event: PreventableEvent): boolean;
  onWillPreventUnload(event: PreventableEvent, onInteractiveVeto: () => void): "forced" | "vetoed";
  onTerminalShutdownCommitted(): void;
}

/**
 * Coordinates OS reactivation, main-window close/unload handling, and committed
 * shutdown cleanup against `isTerminalShutdownState`.
 *
 * Pre-commit `shutdownStarted` (while `prepareComputerUseForQuit()` can still
 * fail and leave Aiden open) intentionally does not trip these gates, so an
 * opening window or incoming deep link is preserved if the quit is cancelled.
 * Once shutdown commits (or `forceAppQuit` / `cleanupStarted` is set), no new
 * window or reactivation work starts and any surviving window closes freely.
 */
export function createShutdownReactivationController<TWindow extends ShutdownLifecycleWindow>(
  deps: ShutdownReactivationDeps<TWindow>,
): ShutdownReactivationController<TWindow> {
  const isTerminal = () => isTerminalShutdownState(deps.getTerminalShutdownState());
  return {
    onActivate() {
      if (isTerminal()) return;
      deps.refreshFoundationModelsStatus();
      deps.showMainWindow();
    },
    onOpenUrl(url) {
      if (isTerminal()) return;
      if (deps.handleIncomingUrl(url) === "rejected") deps.showMainWindow();
    },
    onSecondInstance(commandLine) {
      if (isTerminal()) return;
      const outcome = deps.handleArgv(commandLine);
      if (outcome !== "dispatched") deps.showMainWindow();
    },
    onWindowClose(window, event) {
      if (
        shouldAllowMainWindowClose({
          ...deps.getTerminalShutdownState(),
          protectedAction: deps.getProtectedAction(),
        })
      ) {
        return true;
      }
      event.preventDefault();
      deps.requestWindowClose(window);
      return false;
    },
    onWillPreventUnload(event, onInteractiveVeto) {
      if (isTerminal()) {
        event.preventDefault();
        return "forced";
      }
      onInteractiveVeto();
      return "vetoed";
    },
    onTerminalShutdownCommitted() {
      deps.disposeRendererReadiness();
      const window = deps.getMainWindow();
      if (window && !window.isDestroyed()) window.destroy();
    },
  };
}

export function shouldQuitAfterAllWindowsClose(
  platform: NodeJS.Platform,
  backgroundServiceRunning: boolean,
): boolean {
  return platform !== "darwin" && !backgroundServiceRunning;
}

/**
 * Electron reports `window-all-closed` only once every window is gone,
 * helper ones included. When only helper windows (the visual snapshot
 * renderer, the dictation pill) remain and closing should quit, they must be
 * released so it can.
 */
export function shouldReleaseAuxiliaryWindows(
  platform: NodeJS.Platform,
  backgroundServiceRunning: boolean,
  remaining: readonly { auxiliary: boolean }[],
): boolean {
  return (
    remaining.length > 0 &&
    remaining.every((window) => window.auxiliary) &&
    shouldQuitAfterAllWindowsClose(platform, backgroundServiceRunning)
  );
}

export interface LifecycleCheck {
  /** True while a close, reload, quit or onboarding reset is being decided. */
  readonly inFlight: boolean;
  /** Claim the check; false when another lifecycle action already holds it. */
  tryBegin(): boolean;
  /** Run `action` once the check is released, not before. */
  afterRelease(action: () => void): void;
  /** Release the check, then run the actions queued with `afterRelease`. */
  release(): void;
}

/**
 * Serializes window close, reload, quit and onboarding reset. Destroying the
 * last window fires `window-all-closed` and `before-quit` before `destroy()`
 * returns, and `before-quit` ignores a quit while a check is in flight. Work
 * that can re-enter the lifecycle that way is queued with `afterRelease`, so
 * the quit it starts is handled instead of swallowed.
 */
export function createLifecycleCheck(onError: (error: unknown) => void): LifecycleCheck {
  let inFlight = false;
  let pending: (() => void)[] = [];
  return {
    get inFlight() {
      return inFlight;
    },
    tryBegin() {
      if (inFlight) return false;
      inFlight = true;
      return true;
    },
    afterRelease(action) {
      pending.push(action);
    },
    release() {
      inFlight = false;
      const actions = pending;
      pending = [];
      for (const action of actions) {
        try {
          action();
        } catch (error) {
          onError(error);
        }
      }
    },
  };
}

export interface UpdateInstallIntent {
  readonly armed: boolean;
  arm(): void;
  /** A renderer veto interrupted the quit and scheduled its retry. */
  retryScheduled(): void;
  retryBegan(): void;
  /** The quit is off for good. Ignored while a retry or a shutdown still carries it. */
  withdraw(): void;
  /** Hand the install to the quit that is completing. */
  take(): boolean;
}

/** An accepted install either installs as a quit completes or is withdrawn, never left armed. */
export function createUpdateInstallIntent(deps: {
  shutdownStarted(): boolean;
  onWithdrawn(): void;
}): UpdateInstallIntent {
  let armed = false;
  let retryPending = false;
  return {
    get armed() {
      return armed;
    },
    arm() {
      armed = true;
    },
    retryScheduled() {
      retryPending = true;
    },
    retryBegan() {
      retryPending = false;
    },
    withdraw() {
      if (!armed || retryPending || deps.shutdownStarted()) return;
      armed = false;
      deps.onWithdrawn();
    },
    take() {
      const was = armed;
      armed = false;
      return was;
    },
  };
}

/**
 * Run `action` once no lifecycle action holds the check. Whoever holds it owns
 * the outcome until it releases, so the action decides only after that.
 */
export function whenLifecycleCheckFree(check: LifecycleCheck, action: () => void): void {
  if (check.inFlight) check.afterRelease(() => whenLifecycleCheckFree(check, action));
  else action();
}

/**
 * An accepted update install waits for its quit. If that quit never begins
 * (the window is gone), nothing else would withdraw it, and the next ordinary
 * quit would install unasked. Call this with the check free: `false` from a
 * busy check only says this caller lost the race.
 */
export async function settleUpdateInstallQuit(
  quit: () => Promise<boolean>,
  withdraw: () => void,
  onError: (error: unknown) => void,
): Promise<void> {
  let quitting = false;
  try {
    quitting = await quit();
  } catch (error) {
    onError(error);
  }
  if (!quitting) withdraw();
}
