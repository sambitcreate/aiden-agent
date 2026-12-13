import { useInsertionEffect, useRef, useState } from "react";

/**
 * Returns a callback with a stable function identity across renders that always
 * invokes the latest `callback`.
 *
 * Intended for event handlers and effects. Do not call the returned function
 * during render, because the ref is updated in `useInsertionEffect` and reading
 * it during render would invoke the previous commit's function.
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
