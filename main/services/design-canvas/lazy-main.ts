import { createLazyModule } from "../../lazy-module.js";
import { peekLoadedSubsystem } from "../../loaded-subsystems.js";

export type DesignCanvasMainModule = typeof import("./main.js");

export interface DesignCanvasFlushableModule {
  designCanvasViews: { flush(): Promise<void> };
}

export interface DesignCanvasLoader<
  TModule extends DesignCanvasFlushableModule = DesignCanvasMainModule,
> {
  /** Load `design-canvas/main.js` once through the shared lazy loader. */
  load(): Promise<TModule>;
  /** True once `load()` has resolved in this process. */
  isLoaded(): boolean;
  /** True when the subsystem is loaded, loading, or has a tracked view-mutating operation in flight. */
  hasPendingOrLoaded(): boolean;
  /**
   * Mark shutdown as begun and report whether `flushForShutdown()` has any
   * loaded subsystem, in-flight load, or tracked operation to settle.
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
   * (such as an active IPC handler) so shutdown waits for it before flushing.
   */
  track<TResult>(work: () => Promise<TResult>): Promise<TResult>;
  /**
   * Wait for every tracked operation and in-flight load to settle, then flush
   * `designCanvasViews` if the subsystem was loaded. Never triggers an import
   * when nothing ever loaded or touched the subsystem.
   */
  flushForShutdown(): Promise<boolean>;
}

export function createDesignCanvasLoader<TModule extends DesignCanvasFlushableModule>(deps: {
  loadModule: () => Promise<TModule>;
  peekRegistered?: () => DesignCanvasFlushableModule | undefined;
}): DesignCanvasLoader<TModule> {
  const lazyModule = createLazyModule(deps.loadModule);
  const peekRegistered = deps.peekRegistered ?? (() => undefined);
  const activeOperations = new Set<Promise<unknown>>();
  let inFlightLoads = 0;
  let shuttingDown = false;

  const trackPromise = <TResult>(task: Promise<TResult>): Promise<TResult> => {
    activeOperations.add(task);
    const done = () => {
      activeOperations.delete(task);
    };
    task.then(done, done);
    return task;
  };

  const load = (): Promise<TModule> => {
    if (lazyModule.isLoaded()) return lazyModule.load();
    inFlightLoads += 1;
    const promise = lazyModule.load();
    const done = () => {
      inFlightLoads -= 1;
    };
    promise.then(done, done);
    return promise;
  };

  const hasPendingOrLoaded = (): boolean =>
    activeOperations.size > 0 ||
    inFlightLoads > 0 ||
    lazyModule.isLoaded() ||
    peekRegistered() !== undefined;

  return {
    load,
    isLoaded: () => lazyModule.isLoaded(),
    hasPendingOrLoaded,
    beginShutdown: () => {
      shuttingDown = true;
      return hasPendingOrLoaded();
    },
    run<TResult>(work: (mod: TModule) => Promise<TResult>): Promise<TResult> {
      return trackPromise(
        (async () => {
          const mod = await load();
          const result = await work(mod);
          if (shuttingDown) {
            await mod.designCanvasViews.flush();
          }
          return result;
        })(),
      );
    },
    track<TResult>(work: () => Promise<TResult>): Promise<TResult> {
      return trackPromise(
        (async () => {
          const result = await work();
          if (shuttingDown) {
            const target = peekRegistered() ?? lazyModule.peek();
            if (target) await target.designCanvasViews.flush();
          }
          return result;
        })(),
      );
    },
    async flushForShutdown(): Promise<boolean> {
      shuttingDown = true;
      let flushed = false;
      for (;;) {
        if (activeOperations.size > 0) {
          await Promise.allSettled([...activeOperations]);
          continue;
        }
        const loaded = peekRegistered() ?? (await lazyModule.peekOrAwaitInFlight());
        if (activeOperations.size > 0) continue;
        const target = peekRegistered() ?? lazyModule.peek() ?? loaded;
        if (!target) return flushed;
        await target.designCanvasViews.flush();
        flushed = true;
        if (activeOperations.size === 0) return true;
      }
    },
  };
}

/**
 * Shared lazy loader and shutdown-drain tracker for `design-canvas/main.js`.
 * Every main-process consumer that lazily loads the design canvas routes
 * through this singleton so quit waits for in-flight loads and view mutations
 * before the final `designCanvasViews.flush()`, while never loading the module
 * on startup or when design mode was never touched.
 */
export const designCanvasLoader = createDesignCanvasLoader<DesignCanvasMainModule>({
  loadModule: () => import("./main.js"),
  peekRegistered: () => peekLoadedSubsystem("designCanvas"),
});
