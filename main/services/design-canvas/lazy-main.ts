import { createLazyModule } from "../../lazy-module.js";
import { peekLoadedSubsystem } from "../../loaded-subsystems.js";

export type DesignCanvasMainModule = typeof import("./main.js");

export interface DesignCanvasFlushableModule {
  designCanvasViews: { flush(options?: { drainBudgetMs?: number }): Promise<void> };
}

/**
 * Portion of `SHUTDOWN_BUDGET_MS.designViews` (1 000 ms) spent waiting on
 * in-flight loads and operations before forcing the final flush. Leaving
 * headroom guarantees already-pending views reach disk even if one operation
 * outlives the shutdown step.
 */
export const DESIGN_VIEWS_SHUTDOWN_DRAIN_BUDGET_MS = 600;

/** IPC channels whose handlers mutate `DesignCanvasViews` or adopt-ledger/canvas state and must be tracked across shutdown. */
export const DESIGN_CANVAS_VIEW_MUTATING_CHANNELS: ReadonlySet<string> = new Set([
  "designCanvas:view",
  "designCanvas:save",
  "designCanvas:placeArtifact",
  "designCanvas:placeAppRoute",
  "designCanvas:placeComponents",
  "designCanvas:placeStyles",
  "designCanvas:addAppView",
  "designCanvas:appPageVariant",
  "designCanvas:appPageTrash",
  "designCanvas:appAdopt",
  "designApp:scaffold",
]);

export interface DesignCanvasLoader<
  TModule extends DesignCanvasFlushableModule = DesignCanvasMainModule,
> {
  /** True when the subsystem is loaded or has a tracked view-mutating operation in flight. */
  hasPendingOrLoaded(): boolean;
  /**
   * Mark shutdown as begun and report whether `flushForShutdown()` has any
   * loaded subsystem or tracked operation to settle.
   */
  beginShutdown(): boolean;
  /**
   * Load the design-canvas module through the shared lazy loader and track the
   * full operation (both the load and `work`) until settlement so shutdown
   * never flushes `designCanvasViews` ahead of an in-flight view mutation.
   */
  run<TResult>(work: (mod: TModule) => Promise<TResult>): Promise<TResult>;
  /**
   * Track an already-loaded operation that can mutate `designCanvasViews`
   * (such as an active IPC handler or a turn's `showPage`) so shutdown waits
   * for it within budget before flushing.
   */
  track<TResult>(work: () => Promise<TResult>): Promise<TResult>;
  /**
   * Flush already-pending views immediately, drain tracked operations and any
   * in-flight load within `drainBudgetMs`, then flush again (even if the drain
   * cap was reached). Never triggers an import when nothing ever loaded or
   * touched the subsystem.
   */
  flushForShutdown(options?: { drainBudgetMs?: number }): Promise<boolean>;
}

/** Resolves `true` if `promise` settles within `ms`, or `false` once `ms` elapses. */
export function waitWithinMs(promise: Promise<unknown>, ms: number): Promise<boolean> {
  if (ms <= 0) return Promise.resolve(false);
  return new Promise<boolean>((resolve) => {
    const timer = setTimeout(() => resolve(false), ms);
    const settled = () => {
      clearTimeout(timer);
      resolve(true);
    };
    promise.then(settled, settled);
  });
}

export function createDesignCanvasLoader<TModule extends DesignCanvasFlushableModule>(deps: {
  loadModule: () => Promise<TModule>;
  peekRegistered?: () => DesignCanvasFlushableModule | undefined;
  onFlushError?: (error: unknown) => void;
}): DesignCanvasLoader<TModule> {
  const lazyModule = createLazyModule(deps.loadModule);
  const peekRegistered = deps.peekRegistered ?? (() => undefined);
  const onFlushError = deps.onFlushError ?? (() => undefined);
  const activeOperations = new Set<Promise<unknown>>();
  let shuttingDown = false;

  const peekTarget = (): DesignCanvasFlushableModule | undefined =>
    peekRegistered() ?? lazyModule.peek();

  const selfFlush = async (target: DesignCanvasFlushableModule | undefined): Promise<void> => {
    if (!shuttingDown || !target) return;
    try {
      await target.designCanvasViews.flush({ drainBudgetMs: 0 });
    } catch (error) {
      onFlushError(error);
    }
  };

  const trackPromise = <TResult>(task: Promise<TResult>): Promise<TResult> => {
    activeOperations.add(task);
    const done = () => {
      activeOperations.delete(task);
    };
    task.then(done, done);
    return task;
  };

  const hasPendingOrLoaded = (): boolean =>
    activeOperations.size > 0 || lazyModule.isLoaded() || peekRegistered() !== undefined;

  return {
    hasPendingOrLoaded,
    beginShutdown: () => {
      shuttingDown = true;
      return hasPendingOrLoaded();
    },
    run<TResult>(work: (mod: TModule) => Promise<TResult>): Promise<TResult> {
      return trackPromise(
        (async () => {
          const mod = await lazyModule.load();
          try {
            return await work(mod);
          } finally {
            await selfFlush(mod);
          }
        })(),
      );
    },
    track<TResult>(work: () => Promise<TResult>): Promise<TResult> {
      return trackPromise(
        (async () => {
          try {
            return await work();
          } finally {
            await selfFlush(peekTarget());
          }
        })(),
      );
    },
    async flushForShutdown(options?: { drainBudgetMs?: number }): Promise<boolean> {
      shuttingDown = true;
      const drainBudgetMs = options?.drainBudgetMs ?? DESIGN_VIEWS_SHUTDOWN_DRAIN_BUDGET_MS;
      const drainDeadline = Date.now() + Math.max(0, drainBudgetMs);
      let flushed = false;

      // Flush what is already loaded and dirty first so a hung operation never
      // holds back unrelated workspaces' pending view changes.
      const initialTarget = peekTarget();
      if (initialTarget) {
        await initialTarget.designCanvasViews.flush({ drainBudgetMs: 0 });
        flushed = true;
      }

      // Wait for tracked operations and any in-flight load within the drain budget.
      for (;;) {
        if (activeOperations.size > 0) {
          const settled = await waitWithinMs(
            Promise.allSettled([...activeOperations]),
            drainDeadline - Date.now(),
          );
          if (!settled) break;
          continue;
        }
        const inFlight = lazyModule.peekOrAwaitInFlight();
        const settled = await waitWithinMs(inFlight, drainDeadline - Date.now());
        if (!settled) break;
        if (activeOperations.size === 0) break;
      }

      // Final flush: runs even when the drain budget was hit, writing anything
      // that completed during the drain window without blocking on hung loads.
      const finalTarget = peekTarget();
      if (!finalTarget) return flushed;
      await finalTarget.designCanvasViews.flush({
        drainBudgetMs: Math.max(0, drainDeadline - Date.now()),
      });
      return true;
    },
  };
}

/**
 * Shared lazy loader and shutdown-drain tracker for `design-canvas/main.js`.
 *
 * Covered paths:
 * - Lazy service consumers (`chat-application-service-main`,
 *   `workspace-application-service-main`, `workspace-worktree-application-service-main`,
 *   and startup reconciliation in `main/index.ts`) load via `run(...)` and track
 *   their full enclosing service operations (`setDesignMode`, `moveEmptyToWorkspace`,
 *   `attachToWorkspace`, chat `remove`, workspace `remove`, worktree `remove`, and
 *   startup recovery) via `track(...)` from admission through settlement so shutdown
 *   never skips `flushForShutdown()` while a pre-Design step is still running.
 * - Already-loaded IPC view mutations (`DESIGN_CANVAS_VIEW_MUTATING_CHANNELS` wrapped
 *   in `main/handlers/design-canvas-main.ts`, adopt-ledger background undo/redo and
 *   `placeMockHome`, `chats:remove` in `main/handlers/chats.ts`)
 *   and turn `showPage` calls in `main/services/llm-client.ts` (whose generations also
 *   settle in `llmClient.shutdown()` before the design shutdown step) run through `track(...)`.
 * - Untouched sessions never import `design-canvas/main.js` at startup or quit.
 * - Because enclosing chat/workspace operations are tracked from admission, slow
 *   non-design work (such as git or file copying) in flight at quit can add up to
 *   `DESIGN_VIEWS_SHUTDOWN_DRAIN_BUDGET_MS` (~600 ms) to shutdown, even in sessions
 *   that never loaded the design canvas.
 */
export const designCanvasLoader = createDesignCanvasLoader<DesignCanvasMainModule>({
  loadModule: () => import("./main.js"),
  peekRegistered: () => peekLoadedSubsystem("designCanvas"),
  onFlushError: (error) => {
    void import("../../platform.js")
      .then(({ logger }) =>
        logger.warn("design", "Could not flush design canvas views during shutdown.", error),
      )
      .catch(() => undefined);
  },
});

/**
 * Wraps a Design Canvas IPC `handle` registrar so channels that mutate
 * `DesignCanvasViews` run inside `loader.track(...)`, ensuring shutdown drains
 * active view handlers before flushing.
 */
export function trackDesignCanvasViewHandlers<TEvent>(
  handle: (channel: string, handler: (event: TEvent, ...args: unknown[]) => unknown) => void,
  loader: Pick<DesignCanvasLoader, "track"> = designCanvasLoader,
): (channel: string, handler: (event: TEvent, ...args: unknown[]) => unknown) => void {
  return (channel, handler) =>
    handle(
      channel,
      DESIGN_CANVAS_VIEW_MUTATING_CHANNELS.has(channel)
        ? (event, ...args) => loader.track(() => Promise.resolve(handler(event, ...args)))
        : handler,
    );
}
