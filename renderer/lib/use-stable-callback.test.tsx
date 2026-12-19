import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import * as React from "react";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { useStableCallback } from "./use-stable-callback";

afterEach(() => {
  cleanup();
});

test("useStableCallback preserves function identity across re-renders and runs the latest closure in event handlers", () => {
  const seenIdentities: Array<(suffix: string) => string> = [];
  const results: string[] = [];

  function Demo({ label }: { label: string }) {
    const handleClick = useStableCallback((suffix: string) => `${label}:${suffix}`);
    seenIdentities.push(handleClick);
    return (
      <button type="button" onClick={() => results.push(handleClick("ok"))}>
        Trigger
      </button>
    );
  }

  const { rerender } = render(<Demo label="first" />);
  fireEvent.click(screen.getByRole("button", { name: "Trigger" }));

  rerender(<Demo label="second" />);
  fireEvent.click(screen.getByRole("button", { name: "Trigger" }));

  assert.equal(seenIdentities.length, 2);
  assert.strictEqual(seenIdentities[0], seenIdentities[1]);
  assert.deepEqual(results, ["first:ok", "second:ok"]);
});

test("useStableCallback updates before child useLayoutEffect runs", () => {
  const layoutObserved: number[] = [];

  function Child({ trigger, readCount }: { trigger: number; readCount: () => number }) {
    React.useLayoutEffect(() => {
      layoutObserved.push(readCount());
    }, [trigger, readCount]);
    return null;
  }

  function Parent({ count }: { count: number }) {
    const readCount = useStableCallback(() => count);
    return <Child trigger={count} readCount={readCount} />;
  }

  const { rerender } = render(<Parent count={1} />);
  rerender(<Parent count={2} />);
  rerender(<Parent count={3} />);

  assert.deepEqual(layoutObserved, [1, 2, 3]);
});

test("useStableCallback forwards multiple arguments, returns values, and keeps effects from re-subscribing", () => {
  let subscriptions = 0;
  let unsubscriptions = 0;
  const listenerRef: { current: ((a: number, b: string) => string) | null } = { current: null };

  function Demo({ prefix }: { prefix: string }) {
    const format = useStableCallback((count: number, tag: string) => `${prefix}:${count}:${tag}`);

    React.useEffect(() => {
      subscriptions += 1;
      listenerRef.current = format;
      return () => {
        unsubscriptions += 1;
        listenerRef.current = null;
      };
    }, [format]);

    return null;
  }

  const { rerender, unmount } = render(<Demo prefix="v1" />);
  assert.equal(subscriptions, 1);
  assert.equal(listenerRef.current?.(1, "a"), "v1:1:a");

  rerender(<Demo prefix="v2" />);
  assert.equal(subscriptions, 1);
  assert.equal(unsubscriptions, 0);
  assert.equal(listenerRef.current?.(2, "b"), "v2:2:b");

  unmount();
  assert.equal(unsubscriptions, 1);
});

test("useStableCallback updates in insertion-effect order (later insertion effects see new closure; earlier ones see previous)", () => {
  const earlierObserved: string[] = [];
  const laterObserved: string[] = [];

  function Demo({ label }: { label: string }) {
    const callbackRef = React.useRef<(() => string) | null>(null);
    React.useInsertionEffect(() => {
      if (callbackRef.current) {
        earlierObserved.push(callbackRef.current());
      }
    }, [label]);

    const readLabel = useStableCallback(() => label);
    React.useInsertionEffect(() => {
      callbackRef.current = readLabel;
      laterObserved.push(readLabel());
    }, [label, readLabel]);

    return null;
  }

  const { rerender } = render(<Demo label="first" />);
  rerender(<Demo label="second" />);
  rerender(<Demo label="third" />);

  assert.deepEqual(earlierObserved, ["first", "second"]);
  assert.deepEqual(laterObserved, ["first", "second", "third"]);
});
