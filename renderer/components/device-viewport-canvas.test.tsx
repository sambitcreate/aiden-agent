import assert from "node:assert/strict";
import test from "node:test";
import { DOMImplementation } from "@xmldom/xmldom";
import * as React from "react";
import { createPhoneInteraction, type Point } from "../lib/device-3d/interaction.js";
import {
  DeviceViewportCanvas,
  useDeviceViewportHost,
  type DeviceViewportMountContext,
  type DeviceViewportMountResult,
  type DeviceViewportViewer,
} from "./device-viewport-canvas.js";

interface FakeMediaQueryList {
  readonly media: string;
  readonly listeners: Set<() => void>;
  addEventListener: (type: string, listener: () => void) => void;
  removeEventListener: (type: string, listener: () => void) => void;
  trigger: () => void;
}

interface TestDom {
  readonly container: Element;
  readonly appWrapper: Element;
  readonly focusCalls: Array<FocusOptions | undefined>;
  readonly setRect: (rect: { left: number; top: number; width: number; height: number }) => void;
  readonly setPixelRatio: (ratio: number) => void;
  readonly triggerResize: () => void;
  readonly resizeObservers: Array<{ observed: Element[]; disconnected: boolean }>;
  readonly mediaQueries: FakeMediaQueryList[];
  readonly setMatchMediaEnabled: (enabled: boolean) => void;
  readonly dispatchWindowBlur: () => void;
  readonly windowBlurListeners: Set<() => void>;
  readonly ipcUnsubscribed: string[];
  readonly emitTrackpadScrollEnd: () => void;
  readonly restore: () => void;
}

function installTestDom(): TestDom {
  const document = new DOMImplementation().createDocument(
    null,
    "html",
    null,
  ) as unknown as Document;
  const body = document.createElement("body");
  const appWrapper = document.createElement("div");
  appWrapper.setAttribute("role", "application");
  const container = document.createElement("div");
  appWrapper.appendChild(container);
  body.appendChild(appWrapper);
  document.documentElement.appendChild(body);

  let rect = { left: 10, top: 20, width: 200, height: 400 };
  const focusCalls: Array<FocusOptions | undefined> = [];
  const elementListeners = new WeakMap<object, Map<string, Set<EventListener>>>();

  const restoreCallbacks: Array<() => void> = [];
  const patchProperty = (target: object, key: PropertyKey, descriptor: PropertyDescriptor) => {
    const previous = Object.getOwnPropertyDescriptor(target, key);
    Object.defineProperty(target, key, { configurable: true, ...descriptor });
    restoreCallbacks.push(() => {
      if (previous) Object.defineProperty(target, key, previous);
      else Reflect.deleteProperty(target, key);
    });
  };
  const patchMethod = (target: object, key: PropertyKey, value: unknown) => {
    patchProperty(target, key, { writable: true, enumerable: true, value });
  };

  const elementPrototype = Object.getPrototypeOf(container) as object;
  patchMethod(
    elementPrototype,
    "addEventListener",
    function (this: object, type: string, listener: EventListener) {
      let map = elementListeners.get(this);
      if (!map) {
        map = new Map();
        elementListeners.set(this, map);
      }
      let set = map.get(type);
      if (!set) {
        set = new Set();
        map.set(type, set);
      }
      set.add(listener);
    },
  );
  patchMethod(
    elementPrototype,
    "removeEventListener",
    function (this: object, type: string, listener: EventListener) {
      elementListeners.get(this)?.get(type)?.delete(listener);
    },
  );
  patchMethod(elementPrototype, "getBoundingClientRect", () => ({
    ...rect,
    right: rect.left + rect.width,
    bottom: rect.top + rect.height,
    x: rect.left,
    y: rect.top,
    toJSON: () => rect,
  }));
  const findApplicationAncestor = (start: unknown) => {
    let node = start as {
      getAttribute?: (name: string) => string | null;
      parentNode?: unknown;
    } | null;
    while (node) {
      if (node.getAttribute?.("role") === "application") return node;
      node = (node.parentNode as typeof node) ?? null;
    }
    return null;
  };
  patchMethod(elementPrototype, "closest", function (this: unknown, selector: string) {
    return selector === '[role="application"]' ? findApplicationAncestor(this) : null;
  });
  patchMethod(elementPrototype, "focus", function (this: unknown, options?: FocusOptions) {
    if (this === (appWrapper as unknown)) focusCalls.push(options);
  });
  patchProperty(elementPrototype, "style", { get: () => ({}) });

  const documentPrototype = Object.getPrototypeOf(document) as object;
  patchMethod(documentPrototype, "addEventListener", () => undefined);
  patchMethod(documentPrototype, "removeEventListener", () => undefined);

  const resizeObservers: Array<{
    callback: () => void;
    observed: Element[];
    disconnected: boolean;
  }> = [];
  class FakeResizeObserver {
    readonly observed: Element[] = [];
    disconnected = false;
    constructor(readonly callback: () => void) {
      resizeObservers.push(this);
    }
    observe(target: Element) {
      this.observed.push(target);
    }
    unobserve() {
      // unused
    }
    disconnect() {
      this.disconnected = true;
    }
  }

  let pixelRatio = 2;
  let matchMediaEnabled = true;
  const mediaQueries: FakeMediaQueryList[] = [];
  const windowBlurListeners = new Set<() => void>();
  const ipcHandlers = new Map<string, Set<(payload: unknown) => void>>();
  const ipcUnsubscribed: string[] = [];

  const ipc = {
    invoke: () => Promise.resolve(undefined),
    onNotification(method: string, handler: (payload: unknown) => void) {
      let set = ipcHandlers.get(method);
      if (!set) {
        set = new Set();
        ipcHandlers.set(method, set);
      }
      set.add(handler);
      return () => {
        set.delete(handler);
        ipcUnsubscribed.push(method);
      };
    },
  };

  const windowValue: Record<string, unknown> = {
    document,
    event: undefined,
    aidenAPI: { ipc },
    HTMLIFrameElement: class HTMLIFrameElement {},
    get devicePixelRatio() {
      return pixelRatio;
    },
    get matchMedia() {
      if (!matchMediaEnabled) return undefined;
      return (media: string): FakeMediaQueryList => {
        const listeners = new Set<() => void>();
        const query: FakeMediaQueryList = {
          media,
          listeners,
          addEventListener(type: string, listener: () => void) {
            if (type === "change") listeners.add(listener);
          },
          removeEventListener(type: string, listener: () => void) {
            if (type === "change") listeners.delete(listener);
          },
          trigger() {
            for (const listener of [...listeners]) listener();
          },
        };
        mediaQueries.push(query);
        return query;
      };
    },
    addEventListener(type: string, listener: () => void) {
      if (type === "blur") windowBlurListeners.add(listener);
    },
    removeEventListener(type: string, listener: () => void) {
      if (type === "blur") windowBlurListeners.delete(listener);
    },
  };

  Object.defineProperty(document, "defaultView", { configurable: true, value: windowValue });

  const keys = [
    "window",
    "document",
    "navigator",
    "Node",
    "Element",
    "HTMLElement",
    "ResizeObserver",
  ] as const;
  const previous = new Map(
    keys.map((key) => [key, Object.getOwnPropertyDescriptor(globalThis, key)]),
  );
  const ElementConstructor = Object.getPrototypeOf(document.documentElement).constructor;
  Object.defineProperties(globalThis, {
    window: { configurable: true, value: windowValue },
    document: { configurable: true, value: document },
    navigator: { configurable: true, value: { userAgent: "device-viewport-canvas-test" } },
    Node: { configurable: true, value: ElementConstructor },
    Element: { configurable: true, value: ElementConstructor },
    HTMLElement: { configurable: true, value: ElementConstructor },
    ResizeObserver: { configurable: true, value: FakeResizeObserver },
  });

  return {
    container,
    appWrapper,
    focusCalls,
    setRect(next) {
      rect = next;
    },
    setPixelRatio(next) {
      pixelRatio = next;
    },
    triggerResize() {
      for (const observer of resizeObservers) {
        if (!observer.disconnected) observer.callback();
      }
    },
    resizeObservers,
    mediaQueries,
    setMatchMediaEnabled(enabled) {
      matchMediaEnabled = enabled;
    },
    dispatchWindowBlur() {
      for (const listener of [...windowBlurListeners]) listener();
    },
    windowBlurListeners,
    ipcUnsubscribed,
    emitTrackpadScrollEnd() {
      for (const handler of [...(ipcHandlers.get("devices:trackpad-scroll-end") ?? [])]) {
        handler(undefined);
      }
    },
    restore() {
      for (const key of keys) {
        const descriptor = previous.get(key);
        if (descriptor) Object.defineProperty(globalThis, key, descriptor);
        else Reflect.deleteProperty(globalThis, key);
      }
      for (let i = restoreCallbacks.length - 1; i >= 0; i -= 1) {
        restoreCallbacks[i]!();
      }
    },
  };
}

const settle = () => new Promise<void>((resolve) => setTimeout(resolve, 0));
const last = <T,>(items: readonly T[]): T | undefined => items[items.length - 1];

function reactPropsOf(element: Element): Record<string, (...args: unknown[]) => unknown> {
  const key = Object.keys(element).find((name) => name.startsWith("__reactProps$"));
  assert.ok(key, "expected React props on rendered element");
  return (element as unknown as Record<string, Record<string, (...args: unknown[]) => unknown>>)[
    key
  ]!;
}

interface FakeViewer extends DeviceViewportViewer {
  readonly resizes: Array<{ width: number; height: number; ratio: number }>;
  readonly cancelledInputs: number[];
  disposed: boolean;
}

function createFakeViewer(): FakeViewer {
  const resizes: Array<{ width: number; height: number; ratio: number }> = [];
  const cancelledInputs: number[] = [];
  const viewer: FakeViewer = {
    resizes,
    cancelledInputs,
    disposed: false,
    resize(width, height, ratio) {
      resizes.push({ width, height, ratio });
    },
    resetPose() {
      // noop
    },
    capture: () => Promise.resolve(null),
    cancelInput() {
      cancelledInputs.push(1);
    },
    dispose() {
      viewer.disposed = true;
    },
  };
  return viewer;
}

test("ResizeObserver and matchMedia resolution changes resize the viewer and rebind across repeated switches", async () => {
  const dom = installTestDom();
  try {
    const viewer = createFakeViewer();
    const sourceCanvas = document.createElement("canvas") as unknown as HTMLCanvasElement;
    const sourceRef: React.RefObject<HTMLCanvasElement | null> = { current: sourceCanvas };
    const loadViewer = () => Promise.resolve({ tag: "fake-module" });
    const loadAssets = () => Promise.resolve(null);
    const frameListeners: Array<(() => void) | null> = [];
    const resets: Array<(() => void) | null> = [];
    const captures: Array<(() => Promise<Blob | null>) | null> = [];
    let afterResizeCalls = 0;

    function Harness() {
      const mount = React.useCallback(
        (
          _ctx: DeviceViewportMountContext<{ tag: string }>,
        ): DeviceViewportMountResult<FakeViewer> => ({
          viewer,
          interaction: createPhoneInteraction({
            screenPoint: () => null,
            touch: () => undefined,
            orbit: () => undefined,
            zoomBy: () => undefined,
          }),
          frameListener: () => undefined,
          onAfterResize: () => {
            afterResizeCalls += 1;
          },
        }),
        [],
      );
      const { hostRef, canvasRef, interactionRef } = useDeviceViewportHost({
        source: sourceRef,
        loadViewer,
        loadAssets,
        mount,
        onFrameListener: (fn) => frameListeners.push(fn),
        onResetReady: (fn) => resets.push(fn),
        onCaptureReady: (fn) => captures.push(fn),
        onUnavailable: () => assert.fail("unexpected onUnavailable"),
      });
      return (
        <DeviceViewportCanvas
          hostRef={hostRef}
          canvasRef={canvasRef}
          interactionRef={interactionRef}
        />
      );
    }

    const { createRoot } = await import("react-dom/client");
    const { flushSync } = await import("react-dom");
    const root = createRoot(dom.container);
    flushSync(() => root.render(<Harness />));
    await settle();

    // Initial mount sizes the viewer and runs onAfterResize.
    assert.deepEqual(viewer.resizes, [{ width: 200, height: 400, ratio: 2 }]);
    assert.equal(afterResizeCalls, 1);
    assert.equal(dom.resizeObservers.length, 1);
    assert.equal(dom.mediaQueries.length, 1);
    assert.equal(dom.mediaQueries[0]!.media, "(resolution: 2dppx)");

    // ResizeObserver triggers a resize with the updated rect.
    dom.setRect({ left: 0, top: 0, width: 320, height: 640 });
    dom.triggerResize();
    assert.deepEqual(viewer.resizes[1], { width: 320, height: 640, ratio: 2 });

    // Moving to a 1x display fires matchMedia change, resizes, and rebinds to 1dppx.
    dom.setPixelRatio(1);
    dom.mediaQueries[0]!.trigger();
    assert.deepEqual(viewer.resizes[2], { width: 320, height: 640, ratio: 1 });
    assert.equal(dom.mediaQueries[0]!.listeners.size, 0);
    assert.equal(dom.mediaQueries.length, 2);
    assert.equal(dom.mediaQueries[1]!.media, "(resolution: 1dppx)");
    assert.equal(dom.mediaQueries[1]!.listeners.size, 1);

    // Moving back to a 2x display fires the rebound query.
    dom.setPixelRatio(2);
    dom.mediaQueries[1]!.trigger();
    assert.deepEqual(viewer.resizes[3], { width: 320, height: 640, ratio: 2 });
    assert.equal(dom.mediaQueries[2]!.media, "(resolution: 2dppx)");

    flushSync(() => root.unmount());
    assert.equal(dom.resizeObservers[0]!.disconnected, true);
    assert.equal(dom.mediaQueries[2]!.listeners.size, 0);
    assert.equal(viewer.disposed, true);
    assert.equal(last(frameListeners), null);
    assert.equal(last(resets), null);
    assert.equal(last(captures), null);
  } finally {
    dom.restore();
  }
});

test("DeviceViewportCanvas normalizes pointer coordinates, ignores non-primary mouse buttons, captures pointer, and focuses [role=application]", async () => {
  const dom = installTestDom();
  try {
    dom.setMatchMediaEnabled(false);
    const touches: Array<{ phase: string; point: Point }> = [];
    const orbits: Array<{ dx: number; dy: number }> = [];
    const interaction = createPhoneInteraction({
      screenPoint: (point) => point,
      touch: (phase, point) => touches.push({ phase, point }),
      orbit: (dx, dy) => orbits.push({ dx, dy }),
      zoomBy: () => undefined,
    });
    const hostRef: React.RefObject<HTMLDivElement | null> = { current: null };
    const canvasRef: React.RefObject<HTMLCanvasElement | null> = { current: null };
    const interactionRef: React.RefObject<typeof interaction | null> = { current: interaction };

    const { createRoot } = await import("react-dom/client");
    const { flushSync } = await import("react-dom");
    const root = createRoot(dom.container);
    flushSync(() =>
      root.render(
        <DeviceViewportCanvas
          hostRef={hostRef}
          canvasRef={canvasRef}
          interactionRef={interactionRef}
        />,
      ),
    );

    const host = dom.container.firstChild as Element;
    assert.equal(host.getAttribute("class"), "device-phone-viewport");
    const canvas = host.firstChild as Element;
    assert.equal(canvas.tagName.toLowerCase(), "canvas");
    assert.equal(canvas.getAttribute("aria-hidden"), "true");

    const props = reactPropsOf(canvas);
    const capturedIds: number[] = [];
    let prevented = 0;
    const makeEvent = (overrides: Record<string, unknown> = {}) => ({
      pointerType: "mouse",
      button: 0,
      pointerId: 7,
      clientX: 110, // (110 - 10) / 200 = 0.5
      clientY: 220, // (220 - 20) / 400 = 0.5
      altKey: false,
      preventDefault() {
        prevented += 1;
      },
      currentTarget: Object.assign(canvas, {
        setPointerCapture(id: number) {
          capturedIds.push(id);
        },
      }),
      ...overrides,
    });

    // Right-click (non-primary mouse button) is ignored before pointer capture.
    props.onPointerDown!(makeEvent({ button: 2 }));
    assert.equal(touches.length, 0);
    assert.equal(capturedIds.length, 0);
    assert.equal(dom.focusCalls.length, 0);

    // Primary button begins touch, prevents default, captures pointer, and focuses [role="application"].
    props.onPointerDown!(makeEvent());
    assert.deepEqual(touches, [{ phase: "begin", point: { x: 0.5, y: 0.5 } }]);
    assert.equal(prevented, 1);
    assert.deepEqual(capturedIds, [7]);
    assert.deepEqual(dom.focusCalls, [{ preventScroll: true }]);

    // Move updates normalized coordinates.
    props.onPointerMove!(makeEvent({ clientX: 160, clientY: 120 }));
    assert.deepEqual(touches[1], { phase: "move", point: { x: 0.75, y: 0.25 } });

    // PointerUp moves and ends the touch.
    props.onPointerUp!(makeEvent({ clientX: 170, clientY: 140 }));
    assert.deepEqual(touches[2], { phase: "move", point: { x: 0.8, y: 0.3 } });
    assert.deepEqual(touches[3], { phase: "end", point: { x: 0.8, y: 0.3 } });

    // Alt-click forces orbit; lostPointerCapture cancels it cleanly.
    props.onPointerDown!(makeEvent({ pointerId: 9, altKey: true, clientX: 110, clientY: 220 }));
    props.onPointerMove!(makeEvent({ pointerId: 9, clientX: 130, clientY: 260 }));
    assert.equal(orbits.length, 1);
    assert.ok(Math.abs(orbits[0]!.dx - 0.1) < 1e-6);
    assert.ok(Math.abs(orbits[0]!.dy - 0.1) < 1e-6);
    props.onLostPointerCapture!(makeEvent({ pointerId: 9 }));
    assert.equal(interaction.active(), false);

    // Context menu is prevented.
    props.onContextMenu!(makeEvent());
    assert.equal(prevented, 3);

    flushSync(() => root.unmount());
  } finally {
    dom.restore();
  }
});

test("window blur, onInputCancel, and unmount cancel active input and clean up mount resources", async () => {
  const dom = installTestDom();
  try {
    const viewer = createFakeViewer();
    const sourceCanvas = document.createElement("canvas") as unknown as HTMLCanvasElement;
    const sourceRef: React.RefObject<HTMLCanvasElement | null> = { current: sourceCanvas };
    const loadViewer = () => Promise.resolve({});
    const loadAssets = () => Promise.resolve(null);
    const activeStates: Array<{ active: boolean; mode: string }> = [];
    const inputCancels: Array<(() => void) | null> = [];
    let mountDisposed = 0;

    function Harness() {
      const mount = React.useCallback((): DeviceViewportMountResult<FakeViewer> => {
        const interaction = createPhoneInteraction({
          screenPoint: () => null,
          touch: () => undefined,
          orbit: () => undefined,
          zoomBy: () => undefined,
          onInteractionActive: (active, mode) => activeStates.push({ active, mode }),
        });
        return {
          viewer,
          interaction,
          frameListener: () => undefined,
          dispose: () => {
            mountDisposed += 1;
          },
        };
      }, []);
      const { hostRef, canvasRef, interactionRef } = useDeviceViewportHost({
        source: sourceRef,
        loadViewer,
        loadAssets,
        mount,
        onFrameListener: () => undefined,
        onResetReady: () => undefined,
        onInputCancel: (cancel) => inputCancels.push(cancel),
        onUnavailable: () => assert.fail("unexpected onUnavailable"),
      });
      return (
        <DeviceViewportCanvas
          hostRef={hostRef}
          canvasRef={canvasRef}
          interactionRef={interactionRef}
        />
      );
    }

    const { createRoot } = await import("react-dom/client");
    const { flushSync } = await import("react-dom");
    const root = createRoot(dom.container);
    flushSync(() => root.render(<Harness />));
    await settle();

    // onInputCancel registered a canceller that calls viewer.cancelInput().
    assert.equal(typeof inputCancels[0], "function");
    inputCancels[0]!();
    assert.equal(viewer.cancelledInputs.length, 1);

    // Start an orbit pointer interaction, then fire window blur.
    const canvas = (dom.container.firstChild as Element).firstChild as Element;
    const props = reactPropsOf(canvas);
    props.onPointerDown!({
      pointerType: "mouse",
      button: 0,
      pointerId: 3,
      clientX: 100,
      clientY: 100,
      altKey: false,
      preventDefault: () => undefined,
      currentTarget: Object.assign(canvas, { setPointerCapture: () => undefined }),
    });
    assert.deepEqual(last(activeStates), { active: true, mode: "orbit" });

    dom.dispatchWindowBlur();
    assert.deepEqual(last(activeStates), { active: false, mode: "orbit" });
    assert.equal(viewer.cancelledInputs.length, 2);

    // Unmount removes blur listener, unsubscribes IPC, clears onInputCancel, and runs mount dispose.
    flushSync(() => root.unmount());
    assert.equal(dom.windowBlurListeners.size, 0);
    assert.deepEqual(dom.ipcUnsubscribed, ["devices:trackpad-scroll-end"]);
    assert.equal(last(inputCancels), null);
    assert.equal(mountDisposed, 1);
    assert.equal(viewer.disposed, true);
  } finally {
    dom.restore();
  }
});

test("unmounting during lazy viewer load skips mounting and leaves no leaked listeners", async () => {
  const dom = installTestDom();
  try {
    const sourceCanvas = document.createElement("canvas") as unknown as HTMLCanvasElement;
    const sourceRef: React.RefObject<HTMLCanvasElement | null> = { current: sourceCanvas };
    let resolveViewer!: (value: { ok: true }) => void;
    const loadViewer = () =>
      new Promise<{ ok: true }>((resolve) => {
        resolveViewer = resolve;
      });
    const loadAssets = () => Promise.resolve(null);
    let mountCalls = 0;

    function Harness() {
      const mount = React.useCallback((): DeviceViewportMountResult<FakeViewer> => {
        mountCalls += 1;
        return {
          viewer: createFakeViewer(),
          interaction: createPhoneInteraction({
            screenPoint: () => null,
            touch: () => undefined,
            orbit: () => undefined,
            zoomBy: () => undefined,
          }),
          frameListener: () => undefined,
        };
      }, []);
      const { hostRef, canvasRef, interactionRef } = useDeviceViewportHost({
        source: sourceRef,
        loadViewer,
        loadAssets,
        mount,
        onFrameListener: () => undefined,
        onResetReady: () => undefined,
        onUnavailable: () => assert.fail("unexpected onUnavailable"),
      });
      return (
        <DeviceViewportCanvas
          hostRef={hostRef}
          canvasRef={canvasRef}
          interactionRef={interactionRef}
        />
      );
    }

    const { createRoot } = await import("react-dom/client");
    const { flushSync } = await import("react-dom");
    const root = createRoot(dom.container);
    flushSync(() => root.render(<Harness />));

    // Unmount before loadViewer resolves.
    flushSync(() => root.unmount());
    resolveViewer({ ok: true });
    await settle();

    assert.equal(mountCalls, 0);
    assert.equal(dom.resizeObservers[0]!.disconnected, true);
    assert.equal(dom.windowBlurListeners.size, 0);
    assert.equal(dom.mediaQueries[0]!.listeners.size, 0);
  } finally {
    dom.restore();
  }
});
