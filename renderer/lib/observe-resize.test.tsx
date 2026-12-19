import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import * as React from "react";
import { act, cleanup, render } from "@testing-library/react";
import { observeResize } from "./observe-resize";

const originalResizeObserver = globalThis.ResizeObserver;
const originalQueueMicrotask = globalThis.queueMicrotask;

afterEach(() => {
  cleanup();
  Object.defineProperty(globalThis, "ResizeObserver", {
    configurable: true,
    writable: true,
    value: originalResizeObserver,
  });
  globalThis.queueMicrotask = originalQueueMicrotask;
});

function createMockResizeObserverClass() {
  const instances: MockResizeObserver[] = [];

  class MockResizeObserver {
    readonly observed = new Set<Element>();
    readonly observeCalls: Element[] = [];
    readonly unobserveCalls: Element[] = [];
    disconnected = false;
    private readonly callback: ResizeObserverCallback;

    constructor(callback: ResizeObserverCallback) {
      this.callback = callback;
      instances.push(this);
    }

    observe(target: Element) {
      this.observed.add(target);
      this.observeCalls.push(target);
    }

    unobserve(target: Element) {
      this.observed.delete(target);
      this.unobserveCalls.push(target);
    }

    disconnect() {
      this.disconnected = true;
      this.observed.clear();
    }

    trigger(entries: Array<{ target: Element; width: number; height: number }>) {
      const list = entries.map(
        ({ target, width, height }) =>
          ({
            target,
            contentRect: {
              width,
              height,
              x: 0,
              y: 0,
              top: 0,
              left: 0,
              right: width,
              bottom: height,
              toJSON: () => ({}),
            },
          }) as unknown as ResizeObserverEntry,
      );
      this.callback(list, this as unknown as ResizeObserver);
    }
  }

  return { MockResizeObserver, instances };
}

function installResizeObserver(value: unknown) {
  Object.defineProperty(globalThis, "ResizeObserver", {
    configurable: true,
    writable: true,
    value,
  });
}

test("pools subscriptions into one ResizeObserver and disconnects when the last unsubscribes", () => {
  const { MockResizeObserver, instances } = createMockResizeObserverClass();
  installResizeObserver(MockResizeObserver);

  const a = document.createElement("div");
  const b = document.createElement("div");
  const unsubA = observeResize(a, () => undefined);
  const unsubB = observeResize(b, () => undefined);

  assert.equal(instances.length, 1);
  assert.equal(instances[0]!.observed.size, 2);
  assert.equal(instances[0]!.disconnected, false);

  unsubA();
  assert.deepEqual(instances[0]!.unobserveCalls, [a]);
  assert.equal(instances[0]!.disconnected, false);

  // Calling unsubscribe again is a safe no-op.
  unsubA();
  assert.deepEqual(instances[0]!.unobserveCalls, [a]);

  unsubB();
  assert.deepEqual(instances[0]!.unobserveCalls, [a, b]);
  assert.equal(instances[0]!.disconnected, true);

  // Subscribing again creates a fresh observer instance.
  const unsubC = observeResize(a, () => undefined);
  assert.equal(instances.length, 2);
  assert.equal(instances[1]!.disconnected, false);
  unsubC();
  assert.equal(instances[1]!.disconnected, true);
});

test("commits batched React state updates synchronously inside flushSync", () => {
  const { MockResizeObserver, instances } = createMockResizeObserverClass();
  installResizeObserver(MockResizeObserver);

  let renders = 0;
  function Box() {
    renders += 1;
    const refA = React.useRef<HTMLDivElement>(null);
    const refB = React.useRef<HTMLDivElement>(null);
    const [sizes, setSizes] = React.useState({ a: 0, b: 0 });

    React.useLayoutEffect(() => {
      const a = refA.current;
      const b = refB.current;
      if (!a || !b) return;
      const stopA = observeResize(a, (entry) =>
        setSizes((current) => ({ ...current, a: entry.contentRect.width })),
      );
      const stopB = observeResize(b, (entry) =>
        setSizes((current) => ({ ...current, b: entry.contentRect.width })),
      );
      return () => {
        stopA();
        stopB();
      };
    }, []);

    return (
      <div>
        <div ref={refA} data-testid="box-a" />
        <div ref={refB} data-testid="box-b" />
        <span data-testid="summary">{`${sizes.a}x${sizes.b}`}</span>
      </div>
    );
  }

  const view = render(<Box />);
  assert.equal(instances.length, 1);
  const rendersAfterMount = renders;
  const boxA = view.getByTestId("box-a");
  const boxB = view.getByTestId("box-b");

  // Assert synchronously right after trigger() inside act() (before act flushes)
  // to verify flushSync commits the DOM update immediately in a single render.
  act(() => {
    instances[0]!.trigger([
      { target: boxA, width: 320, height: 100 },
      { target: boxB, width: 640, height: 200 },
    ]);
    assert.equal(view.getByTestId("summary").textContent, "320x640");
    assert.equal(
      renders,
      rendersAfterMount + 1,
      "both entries in the batch commit in a single React render",
    );
  });

  act(() => {
    view.unmount();
  });
  assert.equal(instances[0]!.disconnected, true);
});

test("avoids re-observing or re-delivering unchanged dimensions when a second subscriber joins", () => {
  const { MockResizeObserver, instances } = createMockResizeObserverClass();
  installResizeObserver(MockResizeObserver);

  const el = document.createElement("div");
  const firstCalls: number[] = [];
  const secondCalls: number[] = [];

  const stopFirst = observeResize(el, (entry) => firstCalls.push(entry.contentRect.width));
  assert.deepEqual(instances[0]!.observeCalls, [el]);

  instances[0]!.trigger([{ target: el, width: 200, height: 50 }]);
  assert.deepEqual(firstCalls, [200]);

  const stopSecond = observeResize(el, (entry) => secondCalls.push(entry.contentRect.width));
  assert.deepEqual(
    instances[0]!.observeCalls,
    [el],
    "observer.observe is not called again for an already-observed element",
  );
  assert.deepEqual(firstCalls, [200], "first subscriber is not re-notified on second join");
  assert.deepEqual(secondCalls, []);

  instances[0]!.trigger([{ target: el, width: 250, height: 50 }]);
  assert.deepEqual(firstCalls, [200, 250]);
  assert.deepEqual(secondCalls, [250]);

  stopFirst();
  assert.deepEqual(instances[0]!.unobserveCalls, [], "element stays observed while second remains");
  stopSecond();
  assert.deepEqual(instances[0]!.unobserveCalls, [el]);
  assert.equal(instances[0]!.disconnected, true);
});

test("isolates subscriber exceptions with queueMicrotask without blocking sibling subscribers", () => {
  const { MockResizeObserver, instances } = createMockResizeObserverClass();
  installResizeObserver(MockResizeObserver);

  const queued: Array<() => void> = [];
  globalThis.queueMicrotask = (fn: VoidFunction) => {
    queued.push(fn);
  };

  const el = document.createElement("div");
  const seen: number[] = [];
  const boom = new Error("subscriber failed");

  const stopThrowing = observeResize(el, () => {
    throw boom;
  });
  const stopHealthy = observeResize(el, (entry) => {
    seen.push(entry.contentRect.width);
  });

  instances[0]!.trigger([{ target: el, width: 410, height: 80 }]);

  assert.deepEqual(seen, [410], "healthy subscriber still runs after sibling throws");
  assert.equal(queued.length, 1, "throwing subscriber error is queued on a microtask");
  assert.throws(() => queued[0]!(), /subscriber failed/u);

  stopThrowing();
  stopHealthy();
});

test("replaces the shared observer when globalThis.ResizeObserver is swapped in tests", () => {
  const first = createMockResizeObserverClass();
  installResizeObserver(first.MockResizeObserver);

  const el1 = document.createElement("div");
  const stop1 = observeResize(el1, () => undefined);
  assert.equal(first.instances.length, 1);
  assert.equal(first.instances[0]!.disconnected, false);

  const second = createMockResizeObserverClass();
  installResizeObserver(second.MockResizeObserver);

  const el2 = document.createElement("div");
  const seen2: number[] = [];
  const stop2 = observeResize(el2, (entry) => seen2.push(entry.contentRect.width));

  assert.equal(first.instances[0]!.disconnected, true, "previous observer disconnected on swap");
  assert.equal(second.instances.length, 1, "new observer constructed with swapped class");

  // Stale unsubscribe from before the swap must not affect the new observer.
  stop1();
  assert.equal(second.instances[0]!.disconnected, false);

  second.instances[0]!.trigger([{ target: el2, width: 512, height: 90 }]);
  assert.deepEqual(seen2, [512]);

  stop2();
  assert.equal(second.instances[0]!.disconnected, true);
});

test("returns a no-op cleanup when ResizeObserver is unavailable", () => {
  installResizeObserver(undefined);
  const el = document.createElement("div");
  const stop = observeResize(el, () => {
    throw new Error("should not be called");
  });
  assert.doesNotThrow(() => stop());
});
