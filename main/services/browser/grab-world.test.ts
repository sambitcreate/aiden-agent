import assert from "node:assert/strict";
import test, { after } from "node:test";
import { Window } from "happy-dom";
import { FrameworkBridge } from "./grab-runtime/bridge.js";
import { browserGrabRuntimeSource } from "./grab-runtime.generated.js";
import {
  BrowserGrabBudget,
  browserGrabInspectorScript,
  browserGrabRuntimeScript,
  browserGrabStartScript,
} from "./grab-world.js";

type PageWindow = Window & { eval(code: string): unknown } & Record<string, unknown>;

const windows: Window[] = [];
after(async () => {
  await Promise.all(windows.map((window) => window.happyDOM.close()));
});

function page(html: string): PageWindow {
  const window = new Window({ url: "http://localhost:3000/" }) as PageWindow;
  windows.push(window);
  window.document.body.innerHTML = html;
  return window;
}

/** Runs `body` with the isolated side's globals pointing at `window`'s document. */
function asIsolatedWorld<T>(window: PageWindow, body: () => T): T {
  const names = ["window", "document", "MouseEvent", "CustomEvent"] as const;
  const saved = names.map((name) => Object.getOwnPropertyDescriptor(globalThis, name));
  const values = [window, window.document, window.MouseEvent, window.CustomEvent];
  names.forEach((name, index) =>
    Object.defineProperty(globalThis, name, {
      value: values[index],
      configurable: true,
      writable: true,
    }),
  );
  try {
    return body();
  } finally {
    names.forEach((name, index) => {
      const descriptor = saved[index];
      if (descriptor) Object.defineProperty(globalThis, name, descriptor);
      else delete (globalThis as Record<string, unknown>)[name];
    });
  }
}

function withReactFibers(window: PageWindow): { app: Element; button: Element; input: Element } {
  const document = window.document;
  const app = document.getElementById("app") as unknown as Element;
  const section = document.getElementById("hero") as unknown as Element;
  const button = document.getElementById("cta") as unknown as Element;
  const input = document.getElementById("secret") as unknown as Element;
  function LandingHero() {}
  const heroFiber = {
    tag: 0,
    type: LandingHero,
    memoizedProps: { variant: "primary", value: "typed-secret" },
    _debugSource: { fileName: "/src/LandingHero.tsx", lineNumber: 4, columnNumber: 2 },
    return: { tag: 5, type: "main", stateNode: app, return: null },
  };
  const sectionFiber = { tag: 5, type: "section", stateNode: section, return: heroFiber };
  (section as unknown as Record<string, unknown>)["__reactFiber$t"] = sectionFiber;
  (button as unknown as Record<string, unknown>)["__reactFiber$t"] = {
    tag: 5,
    type: "button",
    stateNode: button,
    return: sectionFiber,
  };
  (input as unknown as Record<string, unknown>)["__reactFiber$t"] = {
    tag: 5,
    type: "input",
    stateNode: input,
    return: heroFiber,
  };
  return { app, button, input };
}

const FIXTURE = `<main id="app"><section id="hero"><button id="cta">Go</button><input id="secret" type="password"></section></main><p id="plain">Plain</p>`;

test("the page's world gets only the framework inspector, never Grab's controls, and the isolated runtime installs once", () => {
  const window = page(FIXTURE);
  window.eval(browserGrabInspectorScript(browserGrabRuntimeSource, "aiden-grab-test"));
  for (const name of [
    "__aidenGrabStart",
    "__aidenGrabNext",
    "__aidenGrabResume",
    "__aidenGrabStop",
  ]) {
    assert.equal(window[name], undefined, name);
  }

  const isolated = page(FIXTURE);
  isolated.eval(browserGrabRuntimeScript(browserGrabRuntimeSource));
  const start = isolated.__aidenGrabStart;
  assert.equal(typeof start, "function");
  assert.equal(
    isolated.eval(
      browserGrabStartScript({ accent: { bg: "#000000", fg: "#ffffff" }, inspectorChannel: "c" }),
    ),
    true,
  );
  // Installing again for the same document keeps the running session's runtime.
  isolated.eval(browserGrabRuntimeScript(browserGrabRuntimeSource));
  assert.equal(isolated.__aidenGrabStart, start);
  (isolated.__aidenGrabStop as () => void)();
});

test("the framework bridge reads component names and props from the page's world over its own channel", () => {
  const window = page(FIXTURE);
  const { button, input } = withReactFibers(window);
  window.eval(browserGrabInspectorScript(browserGrabRuntimeSource, "aiden-grab-a"));

  asIsolatedWorld(window, () => {
    const bridge = new FrameworkBridge("aiden-grab-a");
    assert.equal(bridge.componentName(button), "LandingHero");
    assert.equal(
      bridge.componentName(window.document.getElementById("plain") as unknown as Element),
      null,
    );

    const inspected = bridge.inspect(button, false);
    assert.equal(inspected.react?.componentName, "LandingHero");
    assert.equal(inspected.react?.source?.fileName, "/src/LandingHero.tsx");
    assert.equal(inspected.react?.props?.variant, "primary");
    // A credential target's props carry no contents.
    assert.notEqual(bridge.inspect(input, true).react?.props?.value, "typed-secret");

    // Another session's channel, and a disposed one, get no answers.
    const stranger = new FrameworkBridge("aiden-grab-b");
    assert.equal(stranger.componentName(button), null);
    stranger.dispose();
    bridge.dispose();
    assert.equal(new FrameworkBridge("aiden-grab-a").componentName(button), null);
  });
});

test("an answer the bridge did not ask for is ignored", () => {
  const window = page(FIXTURE);
  window.eval(browserGrabInspectorScript(browserGrabRuntimeSource, "aiden-grab-c"));
  asIsolatedWorld(window, () => {
    const bridge = new FrameworkBridge("aiden-grab-c");
    window.document.dispatchEvent(
      new window.CustomEvent("aiden-grab-c:reply", {
        detail: JSON.stringify("Forged") as unknown as object,
      }),
    );
    assert.equal(
      bridge.componentName(window.document.getElementById("plain") as unknown as Element),
      null,
    );
    bridge.dispose();
  });
});

test("a grab session sends a bounded number of grabs, however quickly the person clicks", () => {
  const budget = new BrowserGrabBudget(3);
  assert.equal(budget.admit(), "send");
  assert.equal(budget.admit(), "send");
  assert.equal(budget.admit(), "end");
});
