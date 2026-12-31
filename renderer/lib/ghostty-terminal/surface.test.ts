import assert from "node:assert/strict";
import test from "node:test";
import { GhosttyTerminalCore, type GhosttyTheme } from "./core";
import { isMacPlatform } from "./host-platform";
import {
  GhosttyTerminalSurface,
  isTerminalCopyShortcut,
  isTerminalHostReservedShortcut,
  isTerminalLinkActivatable,
  isTerminalLinkPointerGesture,
  isTerminalPasteShortcut,
  terminalLinkAtPositionWithRange,
  terminalSelectionAutoscrollRows,
} from "./surface";

const testTheme: GhosttyTheme = {
  foreground: { r: 238, g: 238, b: 238 },
  background: { r: 17, g: 17, b: 17 },
  cursor: { r: 10, g: 132, b: 255 },
  palette: Array.from({ length: 256 }, (_, value) => ({ r: value, g: value, b: value })),
};

test("macOS Command chords stay with the host instead of reaching the PTY", () => {
  assert.equal(isTerminalHostReservedShortcut({ metaKey: true }), true);
  assert.equal(isTerminalHostReservedShortcut({ metaKey: false }), false);
});

test("terminal link affordances honor the host navigation predicate", () => {
  const canActivate = (text: string) =>
    /^https?:\/\//u.test(text) || /\.(?:html?|pdf)$/u.test(text);
  assert.equal(isTerminalLinkActivatable("https://example.com", canActivate), true);
  assert.equal(isTerminalLinkActivatable("docs/guide.pdf", canActivate), true);
  assert.equal(isTerminalLinkActivatable("renderer/main.ts:12", canActivate), false);
});

test("dragging past the edge speeds up with distance and stops inside the terminal", () => {
  assert.equal(terminalSelectionAutoscrollRows(100, 50, 300), 0);
  assert.equal(terminalSelectionAutoscrollRows(301, 50, 300), 1);
  assert.equal(terminalSelectionAutoscrollRows(49, 50, 300), -1);
  assert.equal(terminalSelectionAutoscrollRows(350, 50, 300), 15);
  assert.equal(terminalSelectionAutoscrollRows(0, 50, 300), -15);
  assert.equal(terminalSelectionAutoscrollRows(900, 50, 300), 15);
});

test("a link containing wide characters resolves whole from either half of a wide cell", async () => {
  const url = "https://example.com/界面/docs";
  const core = await GhosttyTerminalCore.create(60, 4, 8, 16, testTheme, () => undefined);
  try {
    core.write(`see ${url} now`);
    const rows = core.snapshot().rowData;
    const start = "see ".length;
    const firstWideColumn = start + "https://example.com/".length;
    for (const column of [start, firstWideColumn, firstWideColumn + 1]) {
      assert.equal(terminalLinkAtPositionWithRange(rows, 0, column)?.text, url);
    }
    const endColumn = firstWideColumn + "界面".length * 2 + "/docs".length - 1;
    assert.deepEqual(terminalLinkAtPositionWithRange(rows, 0, start)?.range, {
      start: { x: start, y: 0 },
      end: { x: endColumn, y: 0 },
    });
    assert.equal(terminalLinkAtPositionWithRange(rows, 0, endColumn + 2), null);
  } finally {
    core.dispose();
  }
});

test("a link ending in a wide character covers both of its cells", async () => {
  const url = "https://example.com/界";
  const core = await GhosttyTerminalCore.create(60, 4, 8, 16, testTheme, () => undefined);
  try {
    core.write(url);
    const rows = core.snapshot().rowData;
    const lastColumn = "https://example.com/".length + 1;
    assert.equal(terminalLinkAtPositionWithRange(rows, 0, 0)?.range.end.x, lastColumn);
    assert.equal(terminalLinkAtPositionWithRange(rows, 0, lastColumn)?.text, url);
  } finally {
    core.dispose();
  }
});

function withNavigator(stub: unknown, run: () => void): void {
  const previous = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  if (stub === undefined) {
    Reflect.deleteProperty(globalThis, "navigator");
  } else {
    Object.defineProperty(globalThis, "navigator", {
      configurable: true,
      writable: true,
      value: stub,
    });
  }
  try {
    run();
  } finally {
    if (previous) {
      Object.defineProperty(globalThis, "navigator", previous);
    } else {
      Reflect.deleteProperty(globalThis, "navigator");
    }
  }
}

test("isMacPlatform and terminal shortcuts read navigator.userAgentData.platform", () => {
  withNavigator(
    {
      userAgentData: { platform: "macOS" },
      userAgent: "Mozilla/5.0 (X11; Linux x86_64)",
    },
    () => {
      assert.equal(isMacPlatform(), true);
      assert.equal(
        isTerminalCopyShortcut({ key: "c", metaKey: true, ctrlKey: false, shiftKey: false }),
        true,
      );
      assert.equal(
        isTerminalCopyShortcut({ key: "c", metaKey: false, ctrlKey: true, shiftKey: false }),
        false,
      );
      assert.equal(
        isTerminalPasteShortcut({ key: "v", metaKey: true, ctrlKey: false, shiftKey: false }),
        true,
      );
      assert.equal(
        isTerminalPasteShortcut({ key: "Insert", metaKey: false, ctrlKey: false, shiftKey: true }),
        false,
      );
      assert.equal(isTerminalLinkPointerGesture({ metaKey: true, ctrlKey: false }), true);
      assert.equal(isTerminalLinkPointerGesture({ metaKey: false, ctrlKey: true }), false);
    },
  );

  withNavigator({ userAgentData: { platform: "iOS" }, userAgent: "" }, () => {
    assert.equal(isMacPlatform(), true);
  });

  withNavigator(
    {
      userAgentData: { platform: "Linux" },
      userAgent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)",
    },
    () => {
      assert.equal(isMacPlatform(), false);
      assert.equal(
        isTerminalCopyShortcut({ key: "c", metaKey: false, ctrlKey: true, shiftKey: false }),
        true,
      );
      assert.equal(
        isTerminalPasteShortcut({ key: "v", metaKey: false, ctrlKey: true, shiftKey: true }),
        true,
      );
      assert.equal(
        isTerminalPasteShortcut({ key: "Insert", metaKey: false, ctrlKey: false, shiftKey: true }),
        true,
      );
      assert.equal(isTerminalLinkPointerGesture({ metaKey: false, ctrlKey: true }), true);
    },
  );
});

test("isMacPlatform falls back to navigator.userAgent when userAgentData is absent or blank", () => {
  withNavigator(
    { userAgent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36" },
    () => {
      assert.equal(isMacPlatform(), true);
      assert.equal(
        isTerminalCopyShortcut({ key: "c", metaKey: true, ctrlKey: false, shiftKey: false }),
        true,
      );
    },
  );

  withNavigator(
    {
      userAgentData: { platform: "" },
      userAgent: "Mozilla/5.0 (iPad; CPU OS 18_0 like Mac OS X) AppleWebKit/605.1.15",
    },
    () => {
      assert.equal(isMacPlatform(), true);
      assert.equal(
        isTerminalPasteShortcut({ key: "v", metaKey: true, ctrlKey: false, shiftKey: false }),
        true,
      );
    },
  );

  withNavigator(
    {
      userAgentData: { platform: "" },
      userAgent: "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36",
    },
    () => {
      assert.equal(isMacPlatform(), false);
      assert.equal(isTerminalLinkPointerGesture({ metaKey: false, ctrlKey: true }), true);
    },
  );
});

test("terminal platform helpers handle missing navigator and honor explicit platform overrides", () => {
  withNavigator(undefined, () => {
    assert.equal(isMacPlatform(), false);
    assert.equal(
      isTerminalCopyShortcut({ key: "c", metaKey: false, ctrlKey: true, shiftKey: false }),
      true,
    );
    assert.equal(
      isTerminalPasteShortcut({ key: "v", metaKey: false, ctrlKey: true, shiftKey: true }),
      true,
    );
    assert.equal(isTerminalLinkPointerGesture({ metaKey: false, ctrlKey: true }), true);

    assert.equal(isMacPlatform("MacIntel"), true);
    assert.equal(isMacPlatform("macOS"), true);
    assert.equal(isMacPlatform("iOS"), true);
    assert.equal(
      isTerminalCopyShortcut(
        { key: "c", metaKey: true, ctrlKey: false, shiftKey: false },
        "MacIntel",
      ),
      true,
    );
    assert.equal(
      isTerminalPasteShortcut(
        { key: "v", metaKey: true, ctrlKey: false, shiftKey: false },
        "macOS",
      ),
      true,
    );
    assert.equal(isTerminalLinkPointerGesture({ metaKey: true, ctrlKey: false }, "iOS"), true);
  });

  withNavigator({ userAgentData: { platform: "macOS" } }, () => {
    assert.equal(isMacPlatform("Linux x86_64"), false);
    assert.equal(isMacPlatform(""), false);
    assert.equal(
      isTerminalPasteShortcut(
        { key: "v", metaKey: false, ctrlKey: true, shiftKey: true },
        "Linux x86_64",
      ),
      true,
    );
  });
});

test("GhosttyTerminalSurface caches layout reads, reads scrollbar once per frame, debounces accessibleOutput, and marks only hovered link rows dirty", async () => {
  const listeners = new Map<string, Set<(event?: unknown) => void>>();
  const rafQueue: Array<{ id: number; cb: () => void }> = [];
  const timeoutQueue = new Map<number, { fn: () => void; ms: number }>();
  let nextId = 1;
  let clientHeightReads = 0;
  let offsetLeftReads = 0;
  let offsetTopReads = 0;
  const drawnTexts: string[] = [];

  const makeEl = (tagName: string) => {
    const elListeners = new Map<string, Set<(event?: unknown) => void>>();
    const el: Record<string, unknown> = {
      tagName,
      style: {},
      className: "",
      classList: {
        add: () => undefined,
        remove: () => undefined,
        toggle: () => undefined,
      },
      hidden: false,
      tabIndex: 0,
      textContent: "",
      parentElement: null as unknown,
      clientWidth: 320,
      clientHeight: 160,
      width: 300,
      height: 150,
      setAttribute: (name: string, value: string) => {
        if (name === "aria-label" && value === "Terminal output") {
          createdAccessible = el;
        }
      },
      getAttribute: () => null,
      addEventListener: (type: string, fn: (event?: unknown) => void) => {
        let set = elListeners.get(type);
        if (!set) {
          set = new Set();
          elListeners.set(type, set);
        }
        set.add(fn);
      },
      removeEventListener: (type: string, fn: (event?: unknown) => void) => {
        elListeners.get(type)?.delete(fn);
      },
      dispatch: (type: string, event: Record<string, unknown> = {}) => {
        for (const fn of elListeners.get(type) ?? []) {
          fn(event);
        }
      },
      append: () => undefined,
      remove: () => undefined,
      focus: () => undefined,
      hasPointerCapture: () => false,
      setPointerCapture: () => undefined,
      releasePointerCapture: () => undefined,
      getBoundingClientRect: () => ({
        left: 0,
        top: 0,
        width: 320,
        height: 160,
        right: 320,
        bottom: 160,
      }),
      replaceChildren: (...children: Array<{ parentElement: unknown }>) => {
        for (const child of children) child.parentElement = el;
      },
    };
    if (tagName === "div") {
      Object.defineProperty(el, "clientHeight", {
        get() {
          clientHeightReads += 1;
          return 160;
        },
      });
    }
    if (tagName === "canvas") {
      Object.defineProperty(el, "offsetLeft", {
        get() {
          offsetLeftReads += 1;
          return 0;
        },
      });
      Object.defineProperty(el, "offsetTop", {
        get() {
          offsetTopReads += 1;
          return 0;
        },
      });
      const ctx = new Proxy(
        {
          canvas: el,
          font: "",
          fillStyle: "",
          measureText: () => ({
            width: 8,
            actualBoundingBoxAscent: 10,
            actualBoundingBoxDescent: 2,
          }),
          fillText: (value: string) => drawnTexts.push(value),
        },
        {
          get: (obj, prop) => (obj as Record<string, unknown>)[prop as string] ?? (() => undefined),
          set: (obj, prop, value) => {
            (obj as Record<string, unknown>)[prop as string] = value;
            return true;
          },
        },
      );
      el.getContext = () => ctx;
    }
    return el;
  };

  let createdCanvas: ReturnType<typeof makeEl> | null = null;
  let createdInput: ReturnType<typeof makeEl> | null = null;
  let createdAccessible = null as ReturnType<typeof makeEl> | null;

  const savedWindow = Object.getOwnPropertyDescriptor(globalThis, "window");
  const savedDocument = Object.getOwnPropertyDescriptor(globalThis, "document");
  const savedResizeObserver = Object.getOwnPropertyDescriptor(globalThis, "ResizeObserver");
  const origScrollbarState = GhosttyTerminalCore.prototype.scrollbarState;
  let scrollbarCalls = 0;

  // Warm up the Ghostty WASM runtime before installing the mock browser window
  // so this test works even when run standalone.
  (await GhosttyTerminalCore.create(10, 2, 8, 16, testTheme, () => undefined)).dispose();

  try {
    Object.defineProperty(globalThis, "document", {
      configurable: true,
      writable: true,
      value: {
        documentElement: { dataset: {} },
        createElement: (tag: string) => {
          const el = makeEl(tag);
          if (tag === "canvas" && createdCanvas === null) createdCanvas = el;
          if (tag === "textarea" && createdInput === null) createdInput = el;
          return el;
        },
        fonts: {
          addEventListener: () => undefined,
          removeEventListener: () => undefined,
          load: () => Promise.resolve([]),
          add: () => undefined,
        },
      },
    });
    Object.defineProperty(globalThis, "window", {
      configurable: true,
      writable: true,
      value: {
        devicePixelRatio: 1,
        innerHeight: 800,
        requestAnimationFrame: (cb: () => void) => {
          const id = nextId++;
          rafQueue.push({ id, cb });
          return id;
        },
        cancelAnimationFrame: (id: number) => {
          const idx = rafQueue.findIndex((item) => item.id === id);
          if (idx !== -1) rafQueue.splice(idx, 1);
        },
        setTimeout: (fn: () => void, ms = 0) => {
          const id = nextId++;
          timeoutQueue.set(id, { fn, ms });
          return id;
        },
        clearTimeout: (id: number) => {
          timeoutQueue.delete(id);
        },
        setInterval: () => nextId++,
        clearInterval: () => undefined,
        matchMedia: () => ({
          addEventListener: () => undefined,
          removeEventListener: () => undefined,
        }),
        addEventListener: (type: string, fn: (event?: unknown) => void) => {
          let set = listeners.get(type);
          if (!set) {
            set = new Set();
            listeners.set(type, set);
          }
          set.add(fn);
        },
        removeEventListener: () => undefined,
      },
    });
    Object.defineProperty(globalThis, "ResizeObserver", {
      configurable: true,
      writable: true,
      value: class {
        observe() {}
        disconnect() {}
      },
    });
    GhosttyTerminalCore.prototype.scrollbarState = function () {
      scrollbarCalls += 1;
      return origScrollbarState.call(this);
    };

    const mount = makeEl("div") as unknown as HTMLElement;
    const surface = await GhosttyTerminalSurface.create(mount, {
      theme: testTheme,
      font: { size: 12, family: "monospace" },
      beforeKey: () => false,
      onData: () => undefined,
      onResize: () => undefined,
      onSelectionChange: () => undefined,
      onLinkActivate: () => undefined,
    });
    try {
      const flushRaf = () => {
        const items = rafQueue.splice(0, rafQueue.length);
        for (const item of items) item.cb();
      };
      // Reset counters after initial fit().
      flushRaf();
      clientHeightReads = 0;
      offsetLeftReads = 0;
      offsetTopReads = 0;
      scrollbarCalls = 0;

      // Steady-state frame: 1 scrollbarState read, 0 layout reads, debounced accessibleOutput.
      surface.write("https://example.com\r\nsecondrow\r\nthirdrow");
      flushRaf();
      assert.equal(scrollbarCalls, 1);
      assert.equal(clientHeightReads, 0);
      assert.equal(offsetLeftReads, 0);
      assert.equal(offsetTopReads, 0);
      assert.equal(createdAccessible?.textContent, "");
      // Debounce timer exists (>= 100ms); focusing textarea flushes immediately.
      assert.ok([...timeoutQueue.values()].some((t) => t.ms >= 100));
      (createdInput as { dispatch: (type: string) => void } | null)?.dispatch("focus");
      assert.match(String(createdAccessible?.textContent), /https:\/\/example\.com/);
      flushRaf();

      // Hovering a link on row 0 redraws row 0 (plus cursor row 2), never untouched row 1.
      drawnTexts.length = 0;
      const isMac = isMacPlatform();
      (
        createdCanvas as { dispatch: (type: string, e: Record<string, unknown>) => void } | null
      )?.dispatch("pointermove", {
        clientX: 16,
        clientY: 12,
        metaKey: isMac,
        ctrlKey: !isMac,
        buttons: 0,
        pointerId: 1,
      });
      flushRaf();
      assert.ok(drawnTexts.includes("https://example.com"));
      assert.equal(drawnTexts.includes("secondrow"), false);
    } finally {
      surface.dispose();
    }
  } finally {
    GhosttyTerminalCore.prototype.scrollbarState = origScrollbarState;
    if (savedWindow) Object.defineProperty(globalThis, "window", savedWindow);
    else delete (globalThis as Record<string, unknown>).window;
    if (savedDocument) Object.defineProperty(globalThis, "document", savedDocument);
    else delete (globalThis as Record<string, unknown>).document;
    if (savedResizeObserver)
      Object.defineProperty(globalThis, "ResizeObserver", savedResizeObserver);
    else delete (globalThis as Record<string, unknown>).ResizeObserver;
  }
});
