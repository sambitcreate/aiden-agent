import type { ElectronApplication, JSHandle } from "@playwright/test";

export type DeferredEvaluatePayload = {
  source: string;
  isFunction: boolean;
  hasArg: boolean;
  arg: unknown;
};

/**
 * Matches Playwright's `normalizeEvaluationExpression` so arrow functions,
 * function declarations/expressions, async functions, and object-method
 * shorthands all evaluate cleanly inside `(0, eval)(source)`.
 */
export function normalizeEvaluateSource(pageFunction: unknown): {
  source: string;
  isFunction: boolean;
} {
  if (typeof pageFunction !== "function") {
    return { source: String(pageFunction), isFunction: false };
  }
  const trimmed = String(pageFunction).trim();
  try {
    new Function(`(${trimmed})`);
    return { source: `(${trimmed})`, isFunction: true };
  } catch {
    const prefixed = trimmed.startsWith("async ")
      ? `async function ${trimmed.slice("async ".length)}`
      : `function ${trimmed}`;
    try {
      new Function(`(${prefixed})`);
      return { source: `(${prefixed})`, isFunction: true };
    } catch {
      throw new Error("Passed function is not well-serializable!");
    }
  }
}

export function deferElectronEvaluatePayload(
  pageFunction: unknown,
  args: readonly unknown[],
): DeferredEvaluatePayload {
  const { source, isFunction } = normalizeEvaluateSource(pageFunction);
  const hasArg = args.length > 0;
  return { source, isFunction, hasArg, arg: hasArg ? args[0] : undefined };
}

/**
 * Self-contained evaluator sent to Electron's main process.
 *
 * Playwright's `ElectronApplication.evaluate` and `evaluateHandle` send CDP
 * `Runtime.callFunctionOn` with `awaitPromise: true` over Node's inspector.
 * When a message arrives while the main process is mid-turn (for example
 * loading startup modules or handling the initial IPC burst), Node dispatches
 * it via `v8::Isolate::RequestInterrupt`, which returns to the interrupted JS
 * turn before V8 drains microtasks. If the evaluated function returns a
 * non-Promise (or an already-fulfilled Promise), V8 Inspector's
 * `ProtocolPromiseHandler` wraps it in an unreferenced Promise tracked by a
 * weak global handle; any ordinary GC during the remainder of the interrupted
 * turn collects that Promise before its `.then` microtask runs and rejects the
 * call with `Resulting promise was garbage collected.`
 *
 * Deferring execution to `setImmediate` keeps the returned Promise strongly
 * rooted by libuv's immediate queue across the interrupted turn and its
 * microtasks, then runs the user function and settles on a clean event-loop
 * turn whose microtask queue drains immediately.
 */
export function runDeferredEvaluate(
  target: unknown,
  payload: DeferredEvaluatePayload,
): Promise<unknown> {
  return new Promise((resolve, reject) => {
    setImmediate(() => {
      try {
        const evaluated = (0, eval)(payload.source) as unknown;
        const result = payload.isFunction
          ? (evaluated as (...args: unknown[]) => unknown)(
              ...(payload.hasArg ? [target, payload.arg] : [target]),
            )
          : evaluated;
        if (
          result !== null &&
          (typeof result === "object" || typeof result === "function") &&
          typeof (result as PromiseLike<unknown>).then === "function"
        ) {
          (result as PromiseLike<unknown>).then(resolve, reject);
        } else {
          resolve(result);
        }
      } catch (error) {
        reject(error);
      }
    });
  });
}

type Evaluatable = {
  evaluate: (...args: unknown[]) => Promise<unknown>;
  evaluateHandle: (...args: unknown[]) => Promise<JSHandle>;
};

function patchEvaluatable(target: Evaluatable): void {
  const rawEvaluate = target.evaluate.bind(target);
  const rawEvaluateHandle = target.evaluateHandle.bind(target);

  target.evaluate = (pageFunction: unknown, ...rest: unknown[]) =>
    rawEvaluate(runDeferredEvaluate, deferElectronEvaluatePayload(pageFunction, rest));

  target.evaluateHandle = async (pageFunction: unknown, ...rest: unknown[]) => {
    const handle = await rawEvaluateHandle(
      runDeferredEvaluate,
      deferElectronEvaluatePayload(pageFunction, rest),
    );
    patchEvaluatable(handle as unknown as Evaluatable);
    return handle;
  };
}

/**
 * Wraps `app.evaluate`, `app.evaluateHandle`, and handles returned by
 * `app.evaluateHandle` so main-process evaluations settle on a clean
 * `setImmediate` turn instead of inside a V8 interrupt. Returns the original
 * unpatched `app.evaluate` for startup-hang diagnostics when the event loop
 * may itself be wedged.
 */
export function patchElectronEvaluate(
  app: ElectronApplication,
): ElectronApplication["evaluate"] {
  const rawEvaluate = app.evaluate.bind(app);
  patchEvaluatable(app as unknown as Evaluatable);
  return rawEvaluate;
}
