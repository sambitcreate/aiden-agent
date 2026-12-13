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
