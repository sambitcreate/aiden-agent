import { useInsertionEffect, useRef, useState } from "react";

/**
 * Returns a callback with a stable function identity across renders that
 * invokes the latest committed `callback` once React runs this hook's
 * `useInsertionEffect`.
 *
 * Intended for event handlers, subscriptions, and layout/passive effects.
 * - Do not call the returned function during render or from a `useInsertionEffect`
 *   declared earlier in the same component (or in a child whose insertion effect
 *   runs before this hook's), because the backing ref has not updated yet and
 *   would invoke the previous commit's function.
 * - Do not wrap a callback in `useStableCallback` merely to satisfy
 *   `react-hooks/exhaustive-deps` when changing its captured inputs genuinely
 *   needs to re-run an effect or recompute a memo.
 */
export function useStableCallback<Args extends unknown[], Return>(
  callback: (...args: Args) => Return,
): (...args: Args) => Return {
  const callbackRef = useRef(callback);
  useInsertionEffect(() => {
    callbackRef.current = callback;
  }, [callback]);
  const [stableCallback] = useState(
    () =>
      (...args: Args): Return =>
        callbackRef.current(...args),
  );
  return stableCallback;
}
