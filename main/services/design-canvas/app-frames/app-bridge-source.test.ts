// The live app bridge, run in a happy-dom page on an app origin with a
// stand-in parent and a fake importer (design mode v2 Phase 3a, D12, D13,
// S11). happy-dom has no layout, so `elementFromPoint` is stubbed.

import assert from "node:assert/strict";
import test, { mock } from "node:test";
import { Window } from "happy-dom";
import { transformWithOxc } from "vite";

import {
  parseAppBridgeMessage,
  type AppBridgeMessage,
} from "../../../../renderer/shared/design-canvas/app-bridge-messages.js";
import {
  APP_BREAKPOINTS_SOURCE,
  APP_BRIDGE_SOURCE,
  appBridgeInjection,
} from "./app-bridge-source.js";

const ORIGIN = "http://127.0.0.1:5173";

type Page = {
  window: Window;
  raw: Array<Record<string, unknown>>;
  sent: AppBridgeMessage[];
  imported: string[];
  run(nonce: string): void;
  send(data: unknown, source?: unknown): void;
  pointAt(selector: string | null): void;
  hot: { fire(event: string): void };
};

function page(
  html: string,
  options: { url?: string; nonce?: string | null; before?: (window: Window) => void } = {},
): Page {
  const window = new Window({ url: options.url ?? `${ORIGIN}/pricing` });
  window.document.write(html);
  // No dev server here: a module fetch for a source map fails at once (4b, S157).
  window.fetch = (async () => {
    throw new TypeError("offline");
  }) as never;
  options.before?.(window);
  const raw: Array<Record<string, unknown>> = [];
  const sent: AppBridgeMessage[] = [];
  const parent = {
    postMessage(data: unknown) {
      const copy = JSON.parse(JSON.stringify(data)) as Record<string, unknown>;
      raw.push(copy);
      const message = parseAppBridgeMessage(copy, ORIGIN);
      assert.ok(message, `the canvas can read ${JSON.stringify(copy)}`);
      sent.push(message);
    },
  };
  Object.defineProperty(window, "parent", { value: parent, configurable: true });
  let pointed: unknown = null;
  window.document.elementFromPoint = () => pointed as never;
  const imported: string[] = [];
  const listeners = new Map<string, Array<() => void>>();
  const importer = async (url: string) => {
    imported.push(url);
    return {
      createHotContext(owner: string) {
        assert.equal(owner, "/@aiden/bridge");
        return {
          on: (event: string, callback: () => void) =>
            listeners.set(event, [...(listeners.get(event) ?? []), callback]),
        };
      },
    };
  };
  const run = (nonce: string) => {
    new Function(
      "window",
      "importer",
      `return void (${APP_BRIDGE_SOURCE})(${JSON.stringify(nonce)}, importer)`,
    )(window, importer);
  };
  if (options.nonce !== null) run(options.nonce ?? "nonce-1");
  return {
    window,
    raw,
    sent,
    imported,
    run,
    send(data, source = parent) {
      const event = new window.MessageEvent("message", { data });
      Object.defineProperty(event, "source", { value: source });
      window.dispatchEvent(event);
    },
    pointAt(selector) {
      pointed = selector ? window.document.querySelector(selector) : null;
    },
    hot: { fire: (event) => (listeners.get(event) ?? []).forEach((callback) => callback()) },
  };
}

const PRICING = `<!doctype html><html><head><title>Pricing</title></head><body><main><h1>Pricing</h1><p id="plan">Pro</p></main></body></html>`;
const of = <T extends AppBridgeMessage["type"]>(view: Page, type: T) =>
  view.sent.filter(
    (message): message is Extract<AppBridgeMessage, { type: T }> => message.type === type,
  );
const settle = () => new Promise((resolve) => setTimeout(resolve, 10));

test("the once-guard installs once per nonce; a guessed value doesn't stop it; a new nonce installs again", () => {
  const view = page(PRICING);
  assert.equal(of(view, "route").length, 1);
  view.run("nonce-1");
  assert.equal(
    of(view, "route").length,
    1,
    "the same document's second injection installs nothing",
  );
  view.window.dispatchEvent(new view.window.Event("load"));
  assert.equal(of(view, "ready").length, 1, "one ready once the page has loaded");
  view.run("nonce-2");
  assert.equal(of(view, "route").length, 2, "a new document's nonce installs");

  const guessed = page(PRICING, {
    before: (window) => Object.assign(window, { __aidenAppBridge: "guess" }),
  });
  assert.equal(of(guessed, "route").length, 1);
});

test("the injected expression's value is undefined, even with Promise.prototype.then replaced", () => {
  const window = new Window({ url: `${ORIGIN}/` });
  Object.defineProperty(window, "parent", { value: { postMessage() {} }, configurable: true });
  const then = Promise.prototype.then;
  let value: unknown = "unset";
  try {
    Promise.prototype.then = function () {
      return "page-controlled";
    } as unknown as typeof then;
    value = new Function("window", `return ${appBridgeInjection("n")}`)(window);
  } finally {
    Promise.prototype.then = then;
  }
  assert.equal(value, undefined);
});

test("the bridge answers only its parent, and only aiden-app requests", async () => {
  const view = page(PRICING);
  view.pointAt("h1");
  view.send({ type: "aiden-app:pick-at", requestId: "r1", x: 1, y: 1 }, { postMessage() {} });
  view.send({ type: "aiden-design:pick-at", requestId: "r2", x: 1, y: 1 });
  await settle();
  assert.deepEqual(of(view, "picked"), []);
  view.send({ type: "aiden-app:pick-at", requestId: "r3", x: 1, y: 1 });
  await settle();
  assert.deepEqual(
    of(view, "picked").map((message) => message.requestId),
    ["r3"],
  );
  assert.ok(
    view.raw.every((message) => String(message.type).startsWith("aiden-app:")),
    "every message is prefixed",
  );
});

test("the shared core answers pick-at and locate as the design bridge does", async () => {
  const view = page(PRICING);
  view.pointAt("#plan");
  view.send({ type: "aiden-app:pick-at", requestId: "r1", x: 3, y: 4 });
  await settle();
  const [picked] = of(view, "picked");
  assert.equal(picked?.element?.selector, "#plan");
  assert.equal(picked?.element?.text, "Pro");
  assert.deepEqual(picked?.point, [3, 4]);
  view.send({
    type: "aiden-app:locate",
    requestId: "l1",
    items: [{ commentId: "c1", selector: "#plan", text: "Pro", tag: "p" }],
  });
  const [anchors] = of(view, "anchors");
  assert.equal(anchors?.results.c1?.candidates[0]?.selectorMatch, true);
});

test("route posts the path at start and after pushState, replaceState and popstate; a long path is cut", () => {
  const view = page(PRICING, { url: `${ORIGIN}/pricing?plan=pro` });
  view.window.history.pushState({}, "", "/checkout");
  view.window.history.replaceState({}, "", "/checkout?step=2");
  view.window.happyDOM.setURL(`${ORIGIN}/back`);
  view.window.dispatchEvent(new view.window.PopStateEvent("popstate", { state: null }));
  view.window.history.pushState({}, "", `/${"x".repeat(3000)}`);
  const paths = of(view, "route").map((message) => message.path);
  assert.deepEqual(paths.slice(0, 4), [
    "/pricing?plan=pro",
    "/checkout",
    "/checkout?step=2",
    "/back",
  ]);
  assert.equal(paths[4]?.length, 2048);
});

test("errors: thrown, rejected, Vite's and Next.js's overlays and a failed module each post their kind", async () => {
  const view = page(
    `${PRICING.replace("</head>", '<script type="module" src="/src/main.tsx"></script></head>')}`,
  );
  const own = Object.assign(new Error("boom"), {
    stack: `Error: boom\n    at render (${ORIGIN}/src/Pricing.tsx?t=1:13:5)\n    at x (${ORIGIN}/src/main.tsx:1:1)`,
  });
  view.window.dispatchEvent(
    new view.window.ErrorEvent("error", { message: "Uncaught Error: boom", error: own }),
  );
  const foreign = Object.assign(new Error("far"), {
    stack: "Error: far\n    at y (https://cdn.example/lib.js:4:2)",
  });
  view.window.dispatchEvent(
    new view.window.ErrorEvent("error", { message: "m".repeat(2000), error: foreign }),
  );
  const rejection = new view.window.Event("unhandledrejection");
  Object.defineProperty(rejection, "reason", { value: new Error("nope") });
  view.window.dispatchEvent(rejection);
  view.window.document.body.appendChild(view.window.document.createElement("vite-error-overlay"));
  view.window.document.body.appendChild(view.window.document.createElement("nextjs-portal"));
  view.window.document
    .querySelector("script[type=module]")!
    .dispatchEvent(new view.window.Event("error"));
  await settle();
  const errors = of(view, "error");
  // The overlays are seen by a MutationObserver, so after the rest.
  assert.deepEqual(errors.map((message) => message.kind).sort(), [
    "error",
    "error",
    "module",
    "overlay",
    "overlay",
    "rejection",
  ]);
  // 4b (S157): a raw transformed line is never sent; with no map there's only the path.
  assert.deepEqual(errors[0]!.at, { path: "src/Pricing.tsx" });
  assert.equal(errors[1]!.message.length, 500, "a 2 000-character message is cut");
  assert.equal(errors[1]!.at, undefined, "a frame on another origin gives no at");
  assert.equal(errors[2]!.message, "nope");
  assert.match(errors.find((message) => message.kind === "module")!.message, /\/src\/main\.tsx/u);
});

test("an error thrown inside a dependency points at the first line of the app's own code below it", async () => {
  const view = page(PRICING);
  const stacks = [
    `Error: bad input\n    at parse (${ORIGIN}/node_modules/.vite/deps/zod.js?v=1:50:11)\n    at Pricing (${ORIGIN}/src/Pricing.tsx:12:5)`,
    `Error: x\n    at a (${ORIGIN}/@fs/Users/me/lib.js:3:1)\n    at b (https://cdn.example/lib.js:4:2)\n    at c (${ORIGIN}/src/Plans.tsx:40:9)`,
    `Error: y\n    at a (${ORIGIN}/node_modules/react-dom.js:1:1)\n    at b (https://cdn.example/lib.js:4:2)`,
  ];
  for (const stack of stacks) {
    view.window.dispatchEvent(
      new view.window.ErrorEvent("error", {
        message: "boom",
        error: Object.assign(new Error("boom"), { stack }),
      }),
    );
  }
  await settle();
  assert.deepEqual(
    of(view, "error").map((message) => message.at),
    [{ path: "src/Pricing.tsx" }, { path: "src/Plans.tsx" }, undefined],
  );
});

test("hmr: only the page's own Vite client is imported, and its afterUpdate posts hmr", async () => {
  const vite = page(
    `<!doctype html><html><head><script type="module" src="/base/@vite/client"></script></head><body></body></html>`,
    { url: `${ORIGIN}/base/pricing` },
  );
  await settle();
  assert.deepEqual(vite.imported, [`${ORIGIN}/base/@vite/client`]);
  vite.hot.fire("vite:afterUpdate");
  assert.equal(of(vite, "hmr").length, 1);

  for (const src of [null, "https://evil.example/@vite/client", "//evil.example/@vite/client"]) {
    const script = src === null ? "" : `<script type="module" src="${src}"></script>`;
    const other = page(`<!doctype html><html><head>${script}</head><body></body></html>`);
    await settle();
    assert.deepEqual(other.imported, [], String(src));
  }
});

test("an unmodified Escape posts escape; Shift+Escape doesn't", () => {
  const view = page(PRICING);
  view.window.document.body.dispatchEvent(
    new view.window.KeyboardEvent("keydown", { key: "Escape", shiftKey: true, bubbles: true }),
  );
  assert.equal(of(view, "escape").length, 0);
  view.window.document.body.dispatchEvent(
    new view.window.KeyboardEvent("keydown", { key: "Escape", bubbles: true }),
  );
  assert.equal(of(view, "escape").length, 1);
});

test("set-scheme turns dark on and puts back exactly what it changed", () => {
  const view = page(PRICING);
  const root = view.window.document.documentElement;
  view.send({ type: "aiden-app:set-scheme", dark: true });
  assert.equal(root.style.colorScheme, "dark");
  assert.equal(root.getAttribute("data-theme"), "dark");
  assert.ok(root.classList.contains("dark"));
  view.send({ type: "aiden-app:set-scheme", dark: false });
  assert.equal(root.style.colorScheme, "");
  assert.equal(root.hasAttribute("data-theme"), false);
  assert.equal(root.classList.contains("dark"), false);

  const own = page(PRICING.replace("<html>", '<html class="dark" data-theme="brand">'));
  const ownRoot = own.window.document.documentElement;
  own.send({ type: "aiden-app:set-scheme", dark: true });
  assert.equal(ownRoot.getAttribute("data-theme"), "dark");
  own.send({ type: "aiden-app:set-scheme", dark: false });
  assert.ok(ownRoot.classList.contains("dark"), "the page's own class stays");
  assert.equal(ownRoot.getAttribute("data-theme"), "brand", "the page's own data-theme comes back");
});

test("source-at answers through the React walk, and with no element, owners only", async () => {
  const view = page(PRICING);
  function App() {}
  function Pricing() {}
  const owner = { type: App, _debugOwner: null };
  const component = {
    type: Pricing,
    _debugOwner: owner,
    _debugSource: { fileName: "src/Pricing.tsx", lineNumber: 13 },
    return: owner,
  };
  const fiber = { type: "h1", return: component, _debugOwner: component };
  Object.assign(view.window.document.querySelector("h1")!, { __reactFiber$abc: fiber });
  view.pointAt("h1");
  view.send({ type: "aiden-app:source-at", requestId: "s1", x: 1, y: 1 });
  view.pointAt(null);
  view.send({ type: "aiden-app:source-at", requestId: "s2", x: 1, y: 1 });
  await settle();
  const sources = of(view, "source");
  assert.deepEqual(
    sources.find((message) => message.requestId === "s1"),
    {
      type: "source",
      requestId: "s1",
      component: "Pricing",
      owners: ["App"],
      path: "src/Pricing.tsx",
      line: 13,
    },
  );
  assert.deepEqual(
    sources.find((message) => message.requestId === "s2"),
    { type: "source", requestId: "s2", owners: [] },
  );
});

// Breakpoints (Phase 3c, S91). happy-dom parses `@media`, `@supports`,
// `@scope` and `@container` from `<style>`, but drops `@layer` blocks,
// `@import` and media nested in a style rule, so those come from stub sheets
// whose rule classes carry the browser's constructor names.

class CSSMediaRule {
  constructor(
    readonly media: { mediaText: string },
    readonly cssRules: unknown[] = [],
  ) {}
}
class CSSLayerBlockRule {
  constructor(readonly cssRules: unknown[]) {}
}
class CSSStyleRule {
  constructor(readonly cssRules: unknown[]) {}
}
class CSSContainerRule {
  constructor(readonly cssRules: unknown[]) {}
}
class CSSSupportsRule {
  constructor(readonly cssRules: unknown[]) {}
}
class CSSImportRule {
  constructor(
    readonly media: { mediaText: string },
    public styleSheet: unknown,
  ) {}
}
const media = (text: string, rules: unknown[] = []) => new CSSMediaRule({ mediaText: text }, rules);
const sheet = (cssRules: unknown[]) => ({ cssRules });
/** Adds stub sheets after the page's own. */
const withSheets =
  (...extra: unknown[]) =>
  (window: Window) => {
    const document = window.document;
    let getter: (() => ArrayLike<unknown>) | undefined;
    for (
      let proto: object | null = document;
      proto && !getter;
      proto = Object.getPrototypeOf(proto)
    ) {
      getter = Object.getOwnPropertyDescriptor(proto, "styleSheets")?.get;
    }
    assert.ok(getter, "happy-dom has document.styleSheets");
    Object.defineProperty(document, "styleSheets", {
      configurable: true,
      get: () => [...Array.from(getter!.call(document)), ...extra],
    });
  };
const styled = (css: string) =>
  `<!doctype html><html><head><style>${css}</style></head><body><main>App</main></body></html>`;
const VITE = `<script type="module" src="/@vite/client"></script>`;
const loaded = (view: Page) => {
  view.window.dispatchEvent(new view.window.Event("load"));
  return view;
};
const ticks = (view: Page) => of(view, "breakpoints").map((message) => message.widths);
const latest = (view: Page): number[] | undefined => ticks(view)[ticks(view).length - 1];

test("breakpoints come from min-width, max-width and range queries", () => {
  const view = loaded(
    page(
      styled(`
    @media (min-width: 768px) { a { color: red } }
    @media (max-width: 767.98px) { a { color: blue } }
    @media (width >= 64rem) { a { color: green } }
    @media screen and (min-width: 40em) and (orientation: landscape) { a { color: gold } }
    @media (min-height: 500px) { a { color: pink } }
  `),
    ),
  );
  const ready = view.sent.findIndex((message) => message.type === "ready");
  const first = view.sent.findIndex((message) => message.type === "breakpoints");
  assert.ok(ready !== -1 && first > ready, "the list follows ready");
  assert.deepEqual(ticks(view), [[640, 768, 1024]]);
});

test("a chained range gives both ends", () => {
  const view = loaded(page(styled(`@media (640px <= width < 1024px) { a { color: red } }`)));
  assert.deepEqual(latest(view), [640, 1024]);
});

test("nested media inside @supports, @layer and @scope count; container queries don't", () => {
  const css = `
    @supports (display: grid) { @media (max-width: 499px) { a { color: red } } }
    @scope (.card) { @media (min-width: 900px) { a { color: red } } }
    @container (min-width: 400px) { a { color: red } }
  `;
  const stub = sheet([
    new CSSLayerBlockRule([
      media("(min-width: 1200px)"),
      new CSSStyleRule([media("(width >= 40rem)")]),
    ]),
    new CSSContainerRule([media("(min-width: 333px)")]),
  ]);
  const view = loaded(page(styled(css), { before: withSheets(stub) }));
  assert.deepEqual(
    latest(view),
    [500, 640, 900, 1200],
    "a media rule nested in a style rule counts; one in a container doesn't",
  );
});

test("an @import's media and its sheet count, without looping", () => {
  const opened: string[] = [];
  const counted = (name: string, rules: unknown[]) => ({
    get cssRules() {
      opened.push(name);
      return rules;
    },
  });
  const firstRules: unknown[] = [];
  const first = counted("first", firstRules);
  const second = counted("second", [
    new CSSImportRule({ mediaText: "all" }, first),
    media("(min-width: 500px)"),
  ]);
  firstRules.push(
    new CSSImportRule({ mediaText: "screen and (min-width: 900px)" }, second),
    media("(max-width: 299px)"),
  );
  const view = loaded(page(PRICING, { before: withSheets(first, second) }));
  assert.deepEqual(latest(view), [300, 500, 900]);
  assert.deepEqual(opened.sort(), ["first", "second"], "each sheet of the cycle is read once");
});

test("a cross-origin sheet is skipped without throwing", () => {
  const foreign = {
    get cssRules(): never {
      throw new Error("SecurityError: cannot access rules");
    },
  };
  const foreignImport = sheet([new CSSImportRule({ mediaText: "(min-width: 700px)" }, foreign)]);
  const view = loaded(
    page(styled(`@media (min-width: 600px) { a { color: red } }`), {
      before: withSheets(foreign, foreignImport),
    }),
  );
  assert.deepEqual(latest(view), [600, 700], "the import's own media still counts");
  assert.deepEqual(of(view, "error"), []);
});

test("the walk stops at its caps", () => {
  const read: number[] = [];
  const rules = Array.from({ length: 5000 }, (_, index) => ({
    get constructor() {
      read.push(index);
      return CSSMediaRule;
    },
    media: { mediaText: `(min-width: ${index < 4000 ? 300 : 250}px)` },
    cssRules: [],
  }));
  const view = loaded(page(styled(""), { before: withSheets(sheet(rules)) }));
  assert.deepEqual(latest(view), [300], "5 000 rules still give a result");
  assert.ok(read.length > 0 && read.every((index) => index < 4000), "rules past 4 000 aren't read");

  const opened: number[] = [];
  const many = Array.from({ length: 70 }, (_, index) => ({
    get cssRules() {
      opened.push(index);
      return [media(`(min-width: ${1000 + index}px)`)];
    },
  }));
  const sheets = loaded(page(PRICING, { before: withSheets(...many) }));
  assert.equal(new Set(opened).size, 64, "64 sheets are read");
  assert.deepEqual(
    [...new Set(opened)].sort((a, b) => a - b),
    Array.from({ length: 64 }, (_, index) => index),
    "the first 64",
  );
  assert.equal(latest(sheets)?.length, 24);

  let nested: unknown = media("(min-width: 3000px)");
  for (let level = 0; level < 9; level += 1) nested = new CSSSupportsRule([nested]);
  const deep = sheet([nested, new CSSSupportsRule([media("(min-width: 400px)")])]);
  const long = media(`(min-width: 800px)${" ".repeat(1100)}`);
  const capped = loaded(page(styled(""), { before: withSheets(deep, sheet([long])) }));
  assert.deepEqual(
    latest(capped),
    [400],
    "past depth 8 and over 1 024 characters, nothing is read",
  );
});

test("out-of-range ticks are dropped and the list is capped at 24 before posting", () => {
  const css = [
    ...Array.from(
      { length: 30 },
      (_, index) => `@media (min-width: ${300 + index * 10}px) { a { color: red } }`,
    ),
    `@media (min-width: 120px) { a { color: red } }`,
    `@media (min-width: 4500px) { a { color: red } }`,
  ].join("\n");
  const view = loaded(page(styled(css)));
  const widths = latest(view)!;
  assert.equal(widths.length, 24);
  assert.ok(
    widths.every((width) => width >= 200 && width <= 4000),
    String(widths),
  );
  assert.deepEqual(
    widths,
    Array.from({ length: 24 }, (_, index) => 300 + index * 10),
    "the narrowest 24, in order",
  );

  const edges = loaded(
    page(
      styled(
        `@media (min-width: 199.5px) { a {} } @media (max-width: 3999px) { a {} } @media (max-width: 4000px) { a {} }`,
      ),
    ),
  );
  assert.deepEqual(latest(edges), [200, 4000]);
});

test("removing every media rule sends an empty list once", async () => {
  const view = loaded(
    page(
      `<!doctype html><html><head>${VITE}<style id="app">@media (min-width: 768px) { a { color: red } }</style></head><body></body></html>`,
    ),
  );
  await settle();
  view.window.dispatchEvent(new view.window.Event("load"));
  view.hot.fire("vite:afterUpdate");
  assert.deepEqual(ticks(view), [[768]], "an unchanged list isn't sent again");

  view.window.document.getElementById("app")!.textContent =
    "@media (min-width: 1024px) { a { color: red } }";
  view.hot.fire("vite:afterUpdate");
  view.window.document.getElementById("app")!.remove();
  view.hot.fire("vite:afterUpdate");
  view.hot.fire("vite:afterUpdate");
  assert.deepEqual(ticks(view), [[768], [1024], []]);
  assert.equal(of(view, "hmr").length, 4, "each update still posts hmr");

  const plain = loaded(page(PRICING));
  assert.deepEqual(ticks(plain), [], "a page with no breakpoints sends none");
});

test("breakpointsOf follows the tick table: min and >= ceil, max and > floor + 1, < ceil", () => {
  const { breakpointsOf } = new Function(`return ${APP_BREAKPOINTS_SOURCE}`)() as {
    breakpointsOf(text: string): number[];
  };
  const cases: Array<[string, number[]]> = [
    ["(min-width: 600.5px)", [601]],
    ["(max-width: 600.5px)", [601]],
    ["(max-width: 600px)", [601]],
    ["(width >= 600px)", [600]],
    ["(600px <= width)", [600]],
    ["(width <= 600px)", [601]],
    ["(600px >= width)", [601]],
    ["(width > 600px)", [601]],
    ["(600px < width)", [601]],
    ["(width < 600px)", [600]],
    ["(600px > width)", [600]],
    ["(1024px > width >= 640px)", [1024, 640]],
    ["(MIN-WIDTH: 48EM)", [768]],
    ["(min-width:30rem)", [480]],
    ["not all and (min-width: 300px), print and (max-width: 299px)", [300, 300]],
    ["((min-width: 500px) or (max-width: 200px))", [500, 201]],
    ["(min-height: 600px), (orientation: portrait), (min-aspect-ratio: 16/9)", []],
    ["(min-device-width: 600px), (min-width: 50%), (min-width: 40vw), (min-width: 600)", []],
    ["(min-width: ), (min-width 600px), (width = 600px), width >= 600px", []],
    ["", []],
  ];
  for (const [text, expected] of cases) assert.deepEqual(breakpointsOf(text), expected, text);
});

// Phase 4a (S119, S121, S122, S125, S142): inspect, step and measure. happy-dom
// has no layout, so rects come from a stubbed getBoundingClientRect.
const CARDS = `<!doctype html><html><head><title>Pricing</title></head><body>
  <main id="main" style="display:flex;row-gap:24px;padding:32px">
    <h1 id="pricing-title" class="title big" style="font-size:32px;line-height:40px;letter-spacing:0.5px;color:rgb(26, 28, 30);font-family:'Inter', sans-serif">Pricing</h1>
    <section class="price-card" style="padding:16px;border-radius:12px;background-color:rgb(240, 246, 252)"><h2>Free</h2></section>
    <section class="price-card" style="padding:16px;border-radius:12px"><h2>Pro</h2></section>
  </main>
</body></html>`;
const boxes: Record<string, { x: number; y: number; w: number; h: number }> = {
  "#main": { x: 0, y: 0, w: 664, h: 600 },
  "#pricing-title": { x: 32, y: 32, w: 600, h: 40 },
  "section:nth-of-type(1)": { x: 32, y: 96, w: 600, h: 120 },
  "section:nth-of-type(2)": { x: 32, y: 240, w: 600, h: 120 },
};
function laidOut(view: Page) {
  for (const [selector, box] of Object.entries(boxes)) {
    const element = view.window.document.querySelector(selector)!;
    // Viewport coordinates: the document position minus the current scroll.
    Object.defineProperty(element, "getBoundingClientRect", {
      value: () => ({
        left: box.x - view.window.scrollX,
        top: box.y - view.window.scrollY,
        width: box.w,
        height: box.h,
        right: 0,
        bottom: 0,
        x: 0,
        y: 0,
      }),
      configurable: true,
    });
  }
  return view;
}
const inspectedOf = (view: Page, requestId: string) =>
  of(view, "inspected").find((message) => message.requestId === requestId);

test("inspect-at reports the element under the point with its values and parent rect", async () => {
  const view = laidOut(page(CARDS));
  view.pointAt("#pricing-title");
  view.send({ type: "aiden-app:inspect-at", requestId: "i1", x: 40, y: 40 });
  await settle();
  const element = inspectedOf(view, "i1")?.element;
  assert.ok(element, "an element came back");
  assert.equal(element.selector, "#pricing-title");
  assert.equal(element.tag, "h1");
  assert.equal(element.text, "Pricing");
  assert.deepEqual(element.rect, { x: 32, y: 32, w: 600, h: 40 });
  assert.deepEqual(element.parentRect, { x: 0, y: 0, w: 664, h: 600 });
  assert.equal(element.values.font.size, 32);
  assert.equal(element.values.font.lineHeight, 40);
  assert.equal(element.values.font.tracking, 0.5);
  assert.equal(element.values.font.family, "Inter");
  assert.equal(element.values.color, "#1a1c1e");
  assert.deepEqual(element.crumbs, ["body", "main#main", "h1#pricing-title.title.big"]);
  assert.deepEqual(element.steps, { parent: true, child: false, previous: false, next: true });
  view.pointAt(null);
  view.send({ type: "aiden-app:inspect-at", requestId: "i2", x: 1, y: 1 });
  await settle();
  assert.deepEqual(inspectedOf(view, "i2"), { type: "inspected", requestId: "i2", element: null });
});

test("inspect-step walks parent, child and siblings from the selected element, and answers null at the ends", async () => {
  const view = laidOut(page(CARDS));
  view.pointAt("section:nth-of-type(1)");
  view.send({ type: "aiden-app:inspect-at", requestId: "i1", x: 40, y: 100 });
  const steps: Array<[string, string, string | null]> = [
    ["s1", "next", "#main > section:nth-of-type(2)"],
    ["s2", "next", null],
    ["s3", "previous", "#main > section:nth-of-type(1)"],
    ["s4", "previous", "#pricing-title"],
    ["s5", "previous", null],
    ["s6", "parent", "#main"],
    ["s7", "child", "#pricing-title"],
    ["s8", "child", null],
  ];
  for (const [requestId, step] of steps)
    view.send({ type: "aiden-app:inspect-step", requestId, step });
  await settle();
  for (const [requestId, step, selector] of steps) {
    assert.equal(
      inspectedOf(view, requestId)?.element?.selector ?? null,
      selector,
      `${requestId} ${step}`,
    );
  }
  assert.equal(inspectedOf(view, "s2")?.element, null);
});

test("inspect-root inspects the first element under body", async () => {
  const view = laidOut(page(CARDS));
  view.send({ type: "aiden-app:inspect-root", requestId: "r1" });
  await settle();
  assert.equal(inspectedOf(view, "r1")?.element?.selector, "#main");
});

test("measure-at reports the hovered rect and whether it contains the selected element", async () => {
  const view = laidOut(page(CARDS));
  view.pointAt("section:nth-of-type(1)");
  view.send({ type: "aiden-app:inspect-at", requestId: "i1", x: 1, y: 1 });
  view.pointAt("section:nth-of-type(2)");
  view.send({ type: "aiden-app:measure-at", requestId: "m1", x: 1, y: 1 });
  view.pointAt("#main");
  view.send({ type: "aiden-app:measure-at", requestId: "m2", x: 1, y: 1 });
  view.pointAt("section:nth-of-type(1)");
  view.send({ type: "aiden-app:measure-at", requestId: "m3", x: 1, y: 1 });
  const measured = of(view, "measured");
  const answer = (requestId: string) => {
    const found = measured.find((message) => message.requestId === requestId);
    return found ? { target: found.target, contains: found.contains } : undefined;
  };
  assert.deepEqual(answer("m1"), { target: boxes["section:nth-of-type(2)"], contains: false });
  assert.deepEqual(answer("m2"), { target: boxes["#main"], contains: true });
  assert.deepEqual(
    measured.find((message) => message.requestId === "m3"),
    { type: "measured", requestId: "m3", target: null, contains: false },
    "the selected element itself measures nothing",
  );
});

// Phase 4c (S196, S207): a kept measurement needs both ends named.
test("4c: measure-at answers the target's selector, tag and text", async () => {
  const view = laidOut(page(CARDS));
  view.pointAt("section:nth-of-type(1)");
  view.send({ type: "aiden-app:inspect-at", requestId: "i1", x: 1, y: 1 });
  view.pointAt("section:nth-of-type(2)");
  view.send({ type: "aiden-app:measure-at", requestId: "m1", x: 1, y: 1 });
  await settle();
  const measured = of(view, "measured").find((message) => message.requestId === "m1");
  assert.deepEqual(measured?.element, {
    selector: "#main > section:nth-of-type(2)",
    tag: "section",
    text: "Pro",
  });
  assert.deepEqual(measured?.target, boxes["section:nth-of-type(2)"]);
});

test("4c: inspect-at names the parent alongside parentRect, and body has neither", async () => {
  const view = laidOut(page(CARDS));
  view.pointAt("#pricing-title");
  view.send({ type: "aiden-app:inspect-at", requestId: "i1", x: 1, y: 1 });
  view.pointAt("#main");
  view.send({ type: "aiden-app:inspect-at", requestId: "i2", x: 1, y: 1 });
  view.pointAt("body");
  view.send({ type: "aiden-app:inspect-at", requestId: "i3", x: 1, y: 1 });
  await settle();
  const title = inspectedOf(view, "i1")?.element;
  assert.equal(title?.parent?.selector, "#main");
  assert.equal(title?.parent?.tag, "main");
  assert.deepEqual(title?.parentRect, boxes["#main"]);
  const main = inspectedOf(view, "i2")?.element;
  assert.equal(main?.parent?.tag, "body");
  assert.ok(main?.parentRect, "body's rect comes with its name");
  const body = inspectedOf(view, "i3")?.element;
  assert.equal(body?.tag, "body");
  assert.equal(body?.parent, undefined);
  assert.equal(body?.parentRect, undefined);
});

test("inspect-clear forgets the selection: a step after it answers null", async () => {
  const view = laidOut(page(CARDS));
  view.pointAt("#pricing-title");
  view.send({ type: "aiden-app:inspect-at", requestId: "i1", x: 1, y: 1 });
  view.send({ type: "aiden-app:inspect-clear" });
  view.send({ type: "aiden-app:inspect-step", requestId: "s1", step: "next" });
  view.send({ type: "aiden-app:measure-at", requestId: "m1", x: 1, y: 1 });
  await settle();
  assert.equal(inspectedOf(view, "s1")?.element, null);
  assert.equal(of(view, "measured")[0]?.target, null);
});

test("inspect commands from another window are ignored", async () => {
  const view = laidOut(page(CARDS));
  view.pointAt("#pricing-title");
  view.send({ type: "aiden-app:inspect-at", requestId: "i1", x: 1, y: 1 }, { postMessage() {} });
  view.send({ type: "aiden-app:measure-at", requestId: "m1", x: 1, y: 1 }, view.window);
  await settle();
  assert.deepEqual(of(view, "inspected"), []);
  assert.deepEqual(of(view, "measured"), []);
});

test("a page that replaced getComputedStyle still gets a reply the parser bounds", async () => {
  const view = laidOut(page(CARDS));
  const huge = "x".repeat(100_000);
  view.window.getComputedStyle = (() => new Proxy({}, { get: () => huge })) as never;
  view.pointAt("#pricing-title");
  view.send({ type: "aiden-app:inspect-at", requestId: "i1", x: 1, y: 1 });
  await settle();
  const raw = view.raw.find((message) => message.type === "aiden-app:inspected")!;
  assert.ok(JSON.stringify(raw).length < 8_000, "the page cut its own values as a first bound");
  const element = inspectedOf(view, "i1")?.element;
  assert.ok(element);
  assert.equal(element.values.font.size, null);
  assert.ok((element.values.font.family ?? "").length <= 80);
});

test("inspected rects are in document pixels: after scrolling 300 px the same element's y grows by 300", async () => {
  const view = laidOut(page(CARDS));
  view.pointAt("section:nth-of-type(2)");
  // The element sits at document y 240; the viewport rect moves up as the page scrolls.
  view.send({ type: "aiden-app:inspect-at", requestId: "a", x: 1, y: 1 });
  await settle();
  const before = inspectedOf(view, "a")!.element!.rect.y;
  Object.defineProperty(view.window, "scrollY", { value: 300, configurable: true });
  const element = view.window.document.querySelector("section:nth-of-type(2)")!;
  Object.defineProperty(element, "getBoundingClientRect", {
    value: () => ({ left: 32, top: 240, width: 600, height: 120 }),
    configurable: true,
  });
  view.send({ type: "aiden-app:inspect-at", requestId: "b", x: 1, y: 1 });
  await settle();
  assert.equal(inspectedOf(view, "b")!.element!.rect.y, before + 300);
});

test("inspect-at includes the React walk's source", async () => {
  const view = laidOut(page(CARDS));
  function Pricing() {}
  const component = {
    type: Pricing,
    _debugOwner: null,
    _debugSource: { fileName: "src/Pricing.tsx", lineNumber: 9 },
    return: null,
  };
  Object.assign(view.window.document.querySelector("h1")!, {
    __reactFiber$x: { type: "h1", return: component },
  });
  view.pointAt("h1");
  view.send({ type: "aiden-app:inspect-at", requestId: "i1", x: 1, y: 1 });
  await settle();
  assert.deepEqual(inspectedOf(view, "i1")?.element?.source, {
    component: "Pricing",
    owners: [],
    path: "src/Pricing.tsx",
    line: 9,
  });
});

test("pick-at on an app page reports the walk for the element it picked, the parent with wide", async () => {
  const view = laidOut(page(CARDS));
  function Card() {}
  function Pricing() {}
  const pricing = {
    type: Pricing,
    _debugOwner: null,
    _debugSource: { fileName: "src/Pricing.tsx", lineNumber: 3 },
    return: null,
  };
  const card = {
    type: Card,
    _debugOwner: pricing,
    _debugSource: { fileName: "src/Card.tsx", lineNumber: 5 },
    return: pricing,
  };
  Object.assign(view.window.document.querySelector("section h2")!, {
    __reactFiber$x: { type: "h2", return: card },
  });
  Object.assign(view.window.document.querySelector("section")!, {
    __reactFiber$x: { type: "section", return: pricing },
  });
  view.pointAt("section h2");
  view.send({ type: "aiden-app:pick-at", requestId: "p1", x: 1, y: 1 });
  view.send({ type: "aiden-app:pick-at", requestId: "p2", x: 1, y: 1, wide: true });
  await settle();
  const picked = of(view, "picked");
  const narrow = picked.find((message) => message.requestId === "p1")!;
  const wide = picked.find((message) => message.requestId === "p2")!;
  assert.equal(narrow.element?.tag, "h2");
  assert.deepEqual(narrow.source, {
    component: "Card",
    owners: ["Pricing"],
    path: "src/Card.tsx",
    line: 5,
  });
  assert.equal(wide.element?.tag, "section");
  assert.deepEqual(wide.source, {
    component: "Pricing",
    owners: [],
    path: "src/Pricing.tsx",
    line: 3,
  });
  assert.equal("sourcePath" in narrow.element!, false);
});

test("pick-at keeps the element and point it picked when the page scrolls during the source fetch", async () => {
  const view = laidOut(page(CARDS));
  // A React 19 stack frame, so the walk fetches the module for its map.
  const component = { type: function Pricing() {}, _debugOwner: null, return: null };
  const host = {
    type: "h1",
    return: component,
    _debugStack: { stack: `Error\n    at Pricing (${ORIGIN}/src/Pricing.tsx:4:10)` },
  };
  Object.assign(view.window.document.querySelector("h1")!, { __reactFiber$x: host });
  view.window.fetch = (async () => {
    Object.defineProperty(view.window, "scrollY", { value: 500, configurable: true });
    view.pointAt("section:nth-of-type(2)");
    return { text: async () => "export {}" };
  }) as never;
  view.pointAt("h1");
  view.send({ type: "aiden-app:pick-at", requestId: "p1", x: 10, y: 20 });
  await settle();
  const [picked] = of(view, "picked");
  assert.equal(picked?.element?.selector, "#pricing-title");
  assert.deepEqual(picked?.element?.rect, boxes["#pricing-title"]);
  assert.deepEqual(picked?.point, [10, 20]);
  assert.deepEqual(picked?.source, { component: "Pricing", owners: [], path: "src/Pricing.tsx" });
});

test("the app bridge posts scroll at most once a frame, and once right after ready", async () => {
  const view = page(CARDS);
  await settle();
  const initial = of(view, "scroll");
  assert.deepEqual(initial, [{ type: "scroll", x: 0, y: 0 }], "one scroll right after ready");
  const readyAt = view.sent.findIndex((message) => message.type === "ready");
  const scrollAt = view.sent.findIndex((message) => message.type === "scroll");
  assert.ok(readyAt >= 0 && scrollAt > readyAt);
  Object.defineProperty(view.window, "scrollY", { value: 120, configurable: true });
  for (let index = 0; index < 5; index += 1)
    view.window.dispatchEvent(new view.window.Event("scroll"));
  await new Promise((resolve) => setTimeout(resolve, 50));
  assert.deepEqual(of(view, "scroll").slice(1), [{ type: "scroll", x: 0, y: 120 }]);
});

// ---- Phase 4b: settled, mapped error sources and text edits (S153, S157, S163, S170–S173, S176, S177, S186, S189) ----

const flush = async (times = 5) => {
  for (let index = 0; index < times; index += 1) await Promise.resolve();
};
const settledOf = (view: Page, requestId: string) =>
  of(view, "settled").filter((message) => message.requestId === requestId);
const WORDS = `<!doctype html><html><head></head><body><main><h1 id="title">Pricing</h1><p id="tagline">Hello <strong>world</strong> again</p><p id="counter"></p><span id="badge">New</span><p id="pic">Look <img src="/a.png"> here</p><form><label id="field">Name <input id="name"></label></form></main></body></html>`;

function timed(): void {
  mock.timers.enable({ apis: ["setTimeout", "Date"], now: 10_000 });
}

test("expect-update after a text change answers settled changed once the DOM has been quiet for 400 ms", async () => {
  timed();
  try {
    const view = page(WORDS);
    view.send({ type: "aiden-app:expect-update", requestId: "u1", sinceMs: 0 });
    mock.timers.tick(100);
    view.window.document.querySelector("#title")!.firstChild!.textContent = "Plans";
    await flush();
    mock.timers.tick(399);
    assert.deepEqual(settledOf(view, "u1"), []);
    mock.timers.tick(1);
    assert.deepEqual(settledOf(view, "u1"), [{ type: "settled", requestId: "u1", changed: true }]);
  } finally {
    mock.timers.reset();
  }
});

test("expect-update with sinceMs counts a mutation that happened before the request", async () => {
  timed();
  try {
    const view = page(WORDS);
    view.window.document.querySelector("#title")!.firstChild!.textContent = "Plans";
    await flush();
    mock.timers.tick(250);
    view.send({ type: "aiden-app:expect-update", requestId: "u1", sinceMs: 300 });
    mock.timers.tick(150);
    assert.deepEqual(settledOf(view, "u1"), [{ type: "settled", requestId: "u1", changed: true }]);
    // A mutation older than sinceMs doesn't count.
    view.window.document.querySelector("#tagline strong")!.firstChild!.textContent = "there";
    await flush();
    mock.timers.tick(1000);
    view.send({ type: "aiden-app:expect-update", requestId: "u2", sinceMs: 300 });
    mock.timers.tick(5000);
    assert.deepEqual(settledOf(view, "u2"), [{ type: "settled", requestId: "u2", changed: false }]);
  } finally {
    mock.timers.reset();
  }
});

test("expect-update with no mutation answers changed false at 5 s, and a page that mutates every 100 ms answers changed true at 5 s", async () => {
  timed();
  try {
    const quiet = page(WORDS);
    quiet.send({ type: "aiden-app:expect-update", requestId: "q", sinceMs: 0 });
    mock.timers.tick(4999);
    assert.deepEqual(settledOf(quiet, "q"), []);
    mock.timers.tick(1);
    assert.deepEqual(settledOf(quiet, "q"), [{ type: "settled", requestId: "q", changed: false }]);

    const clock = page(WORDS);
    clock.send({ type: "aiden-app:expect-update", requestId: "c", sinceMs: 0 });
    for (let index = 0; index < 50; index += 1) {
      clock.window.document.querySelector("#counter")!.textContent = String(index);
      await flush();
      mock.timers.tick(100);
    }
    assert.deepEqual(settledOf(clock, "c"), [{ type: "settled", requestId: "c", changed: true }]);
  } finally {
    mock.timers.reset();
  }
});

test("two overlapping expect-updates count one mutation once: the second stays open and answers changed false at 5 s", async () => {
  timed();
  try {
    const view = page(WORDS);
    view.send({ type: "aiden-app:expect-update", requestId: "r1", sinceMs: 0 });
    view.send({ type: "aiden-app:expect-update", requestId: "r2", sinceMs: 0 });
    mock.timers.tick(100);
    view.window.document.querySelector("#title")!.firstChild!.textContent = "Plans";
    await flush();
    mock.timers.tick(400);
    const answered = [...settledOf(view, "r1"), ...settledOf(view, "r2")];
    assert.deepEqual(
      answered,
      [{ type: "settled", requestId: "r1", changed: true }],
      "one mutation answers one save",
    );
    mock.timers.tick(5000);
    assert.deepEqual(settledOf(view, "r2"), [{ type: "settled", requestId: "r2", changed: false }]);
  } finally {
    mock.timers.reset();
  }
});

test("attribute changes alone don't count as a mutation", async () => {
  timed();
  try {
    const view = page(WORDS);
    view.send({ type: "aiden-app:expect-update", requestId: "a", sinceMs: 0 });
    for (let index = 0; index < 10; index += 1) {
      view.window.document.querySelector("#title")!.setAttribute("style", `opacity: ${index / 10}`);
      await flush();
      mock.timers.tick(100);
    }
    mock.timers.tick(5000);
    assert.deepEqual(settledOf(view, "a"), [{ type: "settled", requestId: "a", changed: false }]);
  } finally {
    mock.timers.reset();
  }
});

test("a vite-error-overlay appearing after expect-update answers changed false, and the bridge's own outline and style nodes never count", async () => {
  timed();
  try {
    const view = page(WORDS);
    view.send({ type: "aiden-app:expect-update", requestId: "o", sinceMs: 0 });
    const overlay = view.window.document.createElement("vite-error-overlay");
    view.window.document.body.appendChild(overlay);
    await flush();
    overlay.appendChild(view.window.document.createElement("div"));
    await flush();
    view.pointAt("#title");
    view.send({ type: "aiden-app:hover-at", x: 1, y: 1 });
    await flush();
    mock.timers.tick(5000);
    assert.deepEqual(settledOf(view, "o"), [{ type: "settled", requestId: "o", changed: false }]);
    assert.ok(
      of(view, "error").some((message) => message.kind === "overlay"),
      "the overlay is still reported",
    );
  } finally {
    mock.timers.reset();
  }
});

test("one mutation answers changed true for one expect-update; the next request with the same sinceMs answers false", async () => {
  timed();
  try {
    const view = page(WORDS);
    view.window.document.querySelector("#title")!.firstChild!.textContent = "Plans";
    await flush();
    view.send({ type: "aiden-app:expect-update", requestId: "first", sinceMs: 2000 });
    mock.timers.tick(400);
    view.send({ type: "aiden-app:expect-update", requestId: "second", sinceMs: 2000 });
    mock.timers.tick(5000);
    assert.deepEqual(settledOf(view, "first"), [
      { type: "settled", requestId: "first", changed: true },
    ]);
    assert.deepEqual(settledOf(view, "second"), [
      { type: "settled", requestId: "second", changed: false },
    ]);
  } finally {
    mock.timers.reset();
  }
});

/** Inspects `selector` and starts an edit of it with `requestId`. */
async function beginEdit(view: Page, selector: string, requestId = "e1"): Promise<void> {
  view.pointAt(selector);
  view.send({ type: "aiden-app:inspect-at", requestId: `inspect-${requestId}`, x: 1, y: 1 });
  view.send({ type: "aiden-app:edit-begin", requestId });
  await flush();
}
type Target = { dispatchEvent(event: never): boolean };
const keyDown = (view: Page, key: string, target?: Target | null) =>
  (
    (target ?? view.window.document.activeElement ?? view.window.document.body) as unknown as Target
  ).dispatchEvent(
    new view.window.KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }) as never,
  );
const editEnds = (view: Page) => of(view, "edit-end");

test("committing or cancelling a text edit, then expect-update {sinceMs: 1000}, answers changed false", async () => {
  timed();
  try {
    for (const key of ["Enter", "Escape"]) {
      const view = page(WORDS);
      await beginEdit(view, "#title");
      const heading = view.window.document.querySelector("#title")!;
      heading.firstChild!.textContent = "Typed words";
      await flush();
      keyDown(view, key, heading);
      await flush();
      assert.equal(editEnds(view).length, 1, key);
      view.send({ type: "aiden-app:expect-update", requestId: key, sinceMs: 1000 });
      mock.timers.tick(5000);
      assert.deepEqual(
        settledOf(view, key),
        [{ type: "settled", requestId: key, changed: false }],
        key,
      );
    }
  } finally {
    mock.timers.reset();
  }
});

test("edit-begin edits the inspector's selected element; Enter commits and edit-end reports the plain change", async () => {
  const view = page(WORDS);
  await beginEdit(view, "#title");
  const heading = view.window.document.querySelector("#title")!;
  assert.equal(heading.getAttribute("contenteditable"), "true");
  const [started] = of(view, "edit-start");
  assert.equal(started?.requestId, "e1");
  assert.equal(started?.element.selector, "#title");
  heading.firstChild!.textContent = "Plans";
  keyDown(view, "Enter", heading);
  const [ended] = editEnds(view);
  assert.deepEqual(
    {
      requestId: ended?.requestId,
      cancelled: ended?.cancelled,
      plain: ended?.plain,
      changes: ended?.changes,
    },
    {
      requestId: "e1",
      cancelled: false,
      plain: true,
      changes: [{ before: "Pricing", after: "Plans" }],
    },
  );
  assert.equal(heading.hasAttribute("contenteditable"), false);
});

test("a click inside the element being edited (a Space on an edited button) reaches none of the page's own handlers; after the edit it does", async () => {
  const view = page(
    `<!doctype html><html><head></head><body><div id="root"><button id="counter" type="button">Count 0</button></div></body></html>`,
  );
  const root = view.window.document.querySelector("#root")!;
  const button = view.window.document.querySelector("#counter")!;
  // React listens on its root container, in both phases.
  let clicks = 0;
  root.addEventListener("click", () => (clicks += 1), true);
  root.addEventListener("click", () => (clicks += 1));
  await beginEdit(view, "#counter");
  button.dispatchEvent(new view.window.MouseEvent("click", { bubbles: true, cancelable: true }));
  assert.equal(clicks, 0, "the edit's words aren't a press of the button");
  keyDown(view, "Enter", button);
  button.dispatchEvent(new view.window.MouseEvent("click", { bubbles: true, cancelable: true }));
  assert.equal(clicks, 2);
});

test("after edit-end the element holds its original child nodes, the same objects, with their original text", async () => {
  const view = page(WORDS);
  const heading = view.window.document.querySelector("#title")!;
  const original = heading.firstChild!;
  await beginEdit(view, "#title");
  // Typing that replaced the node React holds.
  heading.textContent = "Typed over";
  keyDown(view, "Enter", heading);
  assert.equal(heading.childNodes.length, 1);
  assert.equal(heading.firstChild, original, "the same text node object");
  assert.equal((original as unknown as { data: string }).data, "Pricing");
  assert.equal(editEnds(view)[0]?.changes[0]?.after, "Typed over");
});

test("an element with adjacent text nodes (Count {count}) keeps both text node objects, and the page never calls normalize", async () => {
  const view = page(WORDS);
  const counter = view.window.document.querySelector("#counter")!;
  const count = view.window.document.createTextNode("Count ");
  const value = view.window.document.createTextNode("3");
  counter.append(count, value);
  let normalized = 0;
  const normalize = view.window.Node.prototype.normalize;
  view.window.Node.prototype.normalize = function (this: Node) {
    if (this.isConnected) normalized += 1;
    return normalize.call(this);
  };
  await beginEdit(view, "#counter");
  value.data = "4";
  keyDown(view, "Enter", counter);
  assert.equal(normalized, 0, "nothing in the page is normalized");
  assert.deepEqual([...counter.childNodes], [count, value]);
  assert.equal(value.data, "3");
  assert.deepEqual(editEnds(view)[0]?.changes, [{ before: "Count 3", after: "Count 4" }]);
});

test("an edit inside <p>Hello <strong>world</strong></p> puts back the strong's own text node", async () => {
  const view = page(WORDS);
  const strong = view.window.document.querySelector("#tagline strong")!;
  const inner = strong.firstChild!;
  const paragraph = view.window.document.querySelector("#tagline")!;
  const kids = [...paragraph.childNodes];
  await beginEdit(view, "#tagline");
  strong.textContent = "everyone";
  paragraph.appendChild(view.window.document.createElement("br"));
  keyDown(view, "Enter", paragraph);
  assert.deepEqual([...paragraph.childNodes], kids);
  assert.equal(strong.firstChild, inner);
  assert.equal((inner as unknown as { data: string }).data, "world");
  assert.equal(editEnds(view)[0]?.plain, false, "a node was added");
});

test("edit-start and edit-end carry edit-begin's requestId, and nothing posts edit-* without an edit-begin", async () => {
  const view = page(WORDS);
  view.send({ type: "aiden-app:edit-finish", cancel: false });
  view.pointAt("#title");
  view.send({ type: "aiden-app:inspect-at", requestId: "i", x: 1, y: 1 });
  view.send({ type: "aiden-app:edit-finish", cancel: true });
  await flush();
  assert.deepEqual([...of(view, "edit-start"), ...editEnds(view)], []);
  view.send({ type: "aiden-app:edit-begin", requestId: "e9" });
  view.send({ type: "aiden-app:edit-finish", cancel: false });
  assert.deepEqual(
    [...of(view, "edit-start"), ...editEnds(view)].map((message) => message.requestId),
    ["e9", "e9"],
  );
  // An edit-begin with no inspected element edits nothing.
  const fresh = page(WORDS);
  fresh.send({ type: "aiden-app:edit-begin", requestId: "e1" });
  assert.deepEqual(of(fresh, "edit-start"), []);
});

test("a double-click on an app page starts no edit", async () => {
  const view = page(WORDS);
  view.window.document
    .querySelector("#title")!
    .dispatchEvent(new view.window.MouseEvent("dblclick", { bubbles: true, cancelable: true }));
  assert.equal(
    view.window.document.querySelector("#title")!.hasAttribute("contenteditable"),
    false,
  );
  assert.deepEqual(of(view, "edit-start"), []);
});

test("Esc cancels, posts edit-end cancelled, and no escape message goes out while editing", async () => {
  const view = page(WORDS);
  await beginEdit(view, "#title");
  const heading = view.window.document.querySelector("#title")!;
  heading.firstChild!.textContent = "Nope";
  keyDown(view, "Escape", heading);
  assert.deepEqual(of(view, "escape"), []);
  const [ended] = editEnds(view);
  assert.equal(ended?.cancelled, true);
  assert.deepEqual(ended?.changes, []);
  assert.equal(heading.textContent, "Pricing");
  keyDown(view, "Escape", view.window.document.body);
  assert.equal(of(view, "escape").length, 1, "after the edit Esc leaves again");
});

test("deleting every character reports not plain with text ''", async () => {
  const view = page(WORDS);
  await beginEdit(view, "#tagline");
  const paragraph = view.window.document.querySelector("#tagline")!;
  paragraph.replaceChildren();
  keyDown(view, "Enter", paragraph);
  const [ended] = editEnds(view);
  assert.equal(ended?.plain, false);
  assert.equal(ended?.text, "");
  assert.equal(paragraph.textContent, "Hello world again");
});

test("pasting rich text inserts plain text", async () => {
  const view = page(WORDS);
  const inserted: unknown[] = [];
  (view.window.document as unknown as { execCommand: unknown }).execCommand = (
    command: string,
    _ui: boolean,
    value: string,
  ) => {
    inserted.push([command, value]);
    return true;
  };
  await beginEdit(view, "#title");
  const heading = view.window.document.querySelector("#title")!;
  const paste = new view.window.Event("paste", { bubbles: true, cancelable: true });
  Object.defineProperty(paste, "clipboardData", {
    value: {
      getData: (type: string) =>
        type === "text/plain" ? "Plain\nwords" : type === "text/html" ? "<b>Rich</b>" : "",
    },
  });
  heading.dispatchEvent(paste);
  assert.equal(paste.defaultPrevented, true);
  assert.deepEqual(inserted, [["insertText", "Plain words"]]);
});

test("paste falls back to a Range insert when execCommand is unavailable", async () => {
  const view = page(WORDS);
  await beginEdit(view, "#title");
  const heading = view.window.document.querySelector("#title")!;
  const paste = new view.window.Event("paste", { bubbles: true, cancelable: true });
  Object.defineProperty(paste, "clipboardData", {
    value: { getData: (type: string) => (type === "text/plain" ? " plans" : "<i>x</i>") },
  });
  heading.dispatchEvent(paste);
  assert.equal(paste.defaultPrevented, true);
  assert.equal(heading.textContent?.includes("plans"), true);
  assert.equal(heading.querySelector("i"), null);
  keyDown(view, "Enter", heading);
  assert.equal(heading.textContent, "Pricing", "the restore takes it out again");
});

test("edit-finish from the canvas commits", async () => {
  const view = page(WORDS);
  await beginEdit(view, "#title");
  view.window.document.querySelector("#title")!.firstChild!.textContent = "Plans";
  view.send({ type: "aiden-app:edit-finish", cancel: false });
  const [ended] = editEnds(view);
  assert.equal(ended?.cancelled, false);
  assert.deepEqual(ended?.changes, [{ before: "Pricing", after: "Plans" }]);
});

test("inspected reports editable for a heading and not for an input or an element with 21 text nodes", async () => {
  const view = page(WORDS);
  const busy = view.window.document.createElement("p");
  busy.id = "busy";
  for (let index = 0; index < 21; index += 1)
    busy.appendChild(view.window.document.createTextNode(`w${index} `));
  view.window.document.querySelector("main")!.appendChild(busy);
  const editable = async (selector: string, requestId: string) => {
    view.pointAt(selector);
    view.send({ type: "aiden-app:inspect-at", requestId, x: 1, y: 1 });
    await settle();
    return inspectedOf(view, requestId)?.element?.editable;
  };
  assert.equal(await editable("#title", "h"), true);
  assert.equal(await editable("#name", "i"), undefined);
  assert.equal(await editable("#field", "l"), undefined, "a label holding an input");
  assert.equal(await editable("#busy", "b"), undefined);
});

test("inspecting an img inside a p reports not editable, and inspecting a span reports the span, not its paragraph", async () => {
  const view = page(WORDS);
  view.pointAt("#pic img");
  view.send({ type: "aiden-app:inspect-at", requestId: "img", x: 1, y: 1 });
  await settle();
  assert.equal(inspectedOf(view, "img")?.element?.editable, undefined);
  await beginEdit(view, "#badge");
  assert.equal(of(view, "edit-start")[0]?.element.selector, "#badge");
  assert.equal(
    view.window.document.querySelector("#badge")!.getAttribute("contenteditable"),
    "true",
  );
});

// Error sources (S157, S177).
const PROBE_MODULE = ["export function Probe() {", '  throw new Error("boom");', "}"].join("\n");
async function probeModule() {
  const result = await transformWithOxc(PROBE_MODULE, "/app/src/Probe.tsx", {
    lang: "tsx",
    jsx: { runtime: "automatic", development: true },
    sourcemap: true,
  });
  const code = result.code;
  const lines = code.split("\n");
  const line = lines.findIndex((text) => text.includes("throw new Error")) + 1;
  const column = lines[line - 1]!.indexOf("throw") + 1;
  const text = `${code}\n//# sourceMappingURL=data:application/json;base64,${Buffer.from(JSON.stringify(result.map)).toString("base64")}\n`;
  return { text, line, column };
}
const throwWith = (view: Page, stack: string, message = "boom") =>
  view.window.dispatchEvent(
    new view.window.ErrorEvent("error", {
      message,
      error: Object.assign(new Error(message), { stack }),
    }),
  );

test("an error thrown from a module with an inline map posts at with the mapped source line", async () => {
  const module = await probeModule();
  const view = page(WORDS);
  const fetched: string[] = [];
  view.window.fetch = (async (url: string) => {
    fetched.push(url);
    return { text: async () => module.text };
  }) as never;
  throwWith(
    view,
    `Error: boom\n    at Probe (${ORIGIN}/src/Probe.tsx?t=1:${module.line}:${module.column})`,
  );
  await settle();
  assert.deepEqual(of(view, "error")[0]?.at, { path: "src/Probe.tsx", line: 2 });
  assert.deepEqual(fetched, [`${ORIGIN}/src/Probe.tsx?t=1`]);
});

test("an error whose module has no map posts at with the path and no line", async () => {
  const view = page(WORDS);
  view.window.fetch = (async () => ({ text: async () => "export {}" })) as never;
  throwWith(view, `Error: boom\n    at Probe (${ORIGIN}/src/Probe.tsx:7:3)`);
  await settle();
  assert.deepEqual(of(view, "error")[0]?.at, { path: "src/Probe.tsx" });
});

test("a module fetch that never answers posts the error within 1 s, with the path and no line", async () => {
  const view = page(WORDS);
  view.window.fetch = (() => new Promise(() => {})) as never;
  const started = Date.now();
  throwWith(view, `Error: boom\n    at Probe (${ORIGIN}/src/Probe.tsx:7:3)`);
  while (of(view, "error").length === 0 && Date.now() - started < 3000) await settle();
  assert.ok(Date.now() - started < 1500, `${Date.now() - started} ms`);
  assert.deepEqual(of(view, "error")[0]?.at, { path: "src/Probe.tsx" });
});

test("a stack whose top frames are /@vite/client, /@react-refresh and another origin maps the app frame below them", async () => {
  const view = page(WORDS);
  const fetched: string[] = [];
  view.window.fetch = (async (url: string) => {
    fetched.push(url);
    return { text: async () => "export {}" };
  }) as never;
  throwWith(
    view,
    [
      "Error: boom",
      `    at a (${ORIGIN}/@vite/client:10:1)`,
      `    at b (${ORIGIN}/@react-refresh:20:2)`,
      "    at c (http://127.0.0.1:9999/src/Other.tsx:1:1)",
      `    at Probe (${ORIGIN}/src/Probe.tsx:7:3)`,
    ].join("\n"),
  );
  await settle();
  assert.deepEqual(of(view, "error")[0]?.at, { path: "src/Probe.tsx" });
  assert.deepEqual(fetched, [`${ORIGIN}/src/Probe.tsx`]);
});

test("an error whose module fetch is slow posts before a later error with no stack", async () => {
  const view = page(WORDS);
  let answer: (value: unknown) => void = () => {};
  view.window.fetch = (() => new Promise((resolve) => (answer = resolve))) as never;
  throwWith(view, `Error: first\n    at Probe (${ORIGIN}/src/Probe.tsx:7:3)`, "first");
  view.window.dispatchEvent(new view.window.ErrorEvent("error", { message: "second" }));
  await settle();
  assert.deepEqual(of(view, "error"), [], "the second waits for the first");
  answer({ text: async () => "export {}" });
  await settle();
  assert.deepEqual(
    of(view, "error").map((message) => message.message),
    ["first", "second"],
  );
});

// Phase 5a (S217, S223, S256): the token collection and the scan, request-only.
const TOKENS_PAGE = `<!doctype html><html><head><title>Tokens</title><style>:root { --color-primary: #1b1c1e; --spacing-md: 16px; } .card { --card-pad: 13px; }</style></head><body><main>App</main></body></html>`;

test("5a: tokens-read answers the page's root variables with its request id; nothing is sent without one", async () => {
  const view = page(TOKENS_PAGE);
  view.window.dispatchEvent(new view.window.Event("load"));
  await settle();
  assert.equal(of(view, "tokens").length, 0, "no tokens unasked");
  view.send({ type: "aiden-app:tokens-read" });
  view.send({ type: "aiden-app:tokens-read", requestId: "x".repeat(129) });
  view.send({ type: "aiden-app:tokens-read", requestId: "t0" }, { postMessage() {} });
  await settle();
  assert.equal(of(view, "tokens").length, 0, "a bad id or another window gets no answer");
  view.send({ type: "aiden-app:tokens-read", requestId: "t1" });
  await settle();
  const [reply] = of(view, "tokens");
  assert.equal(reply?.requestId, "t1");
  assert.equal(reply?.rootFontSize, 16);
  assert.deepEqual(
    reply?.vars.filter((entry) => entry.name !== "--card-pad"),
    [
      { name: "--color-primary", value: "#1b1c1e" },
      { name: "--spacing-md", value: "16px" },
    ],
  );
  assert.equal(
    reply?.vars.some((entry) => entry.name === "--card-pad"),
    false,
    "a .card rule's variable isn't collected",
  );
});

/** `laidOut`'s boxes as whole viewport rects, right and bottom included, as the scan's visibility test reads them. */
function laidOutWhole(view: Page) {
  for (const [selector, box] of Object.entries(boxes)) {
    const element = view.window.document.querySelector(selector)!;
    const rect = {
      left: box.x,
      top: box.y,
      width: box.w,
      height: box.h,
      right: box.x + box.w,
      bottom: box.y + box.h,
      x: box.x,
      y: box.y,
    };
    Object.defineProperty(element, "getBoundingClientRect", {
      value: () => rect,
      configurable: true,
    });
  }
  return view;
}

test("5a: scan answers the laid-out page's groups with its request id, and nothing is sent without one", async () => {
  const view = laidOutWhole(page(CARDS));
  await settle();
  assert.equal(of(view, "scanned").length, 0);
  view.send({ type: "aiden-app:scan", requestId: "s1" });
  await settle();
  const [reply] = of(view, "scanned");
  assert.equal(reply?.requestId, "s1");
  const group = (property: string, value: string) =>
    reply?.groups.find((entry) => entry.property === property && entry.value === value);
  assert.equal(group("padding", "16px")?.count, 2);
  assert.equal(group("radius", "12px")?.count, 2);
  assert.equal(group("padding", "32px")?.count, 1);
  assert.equal(group("fontSize", "32px")?.examples[0]?.selector, "#pricing-title");
  assert.equal(group("backgroundColor", "#f0f6fc")?.count, 1);
  assert.equal(reply?.truncated, false);
});

test("5a: describe reports ownText for a span with text and not for a div that only wraps one", async () => {
  const view = page(
    `<!doctype html><html><body><div id="wrap">  <span id="label">Hello</span>  </div></body></html>`,
  );
  view.pointAt("#label");
  view.send({ type: "aiden-app:inspect-at", requestId: "o1", x: 1, y: 1 });
  view.pointAt("#wrap");
  view.send({ type: "aiden-app:inspect-at", requestId: "o2", x: 1, y: 1 });
  await settle();
  assert.equal(inspectedOf(view, "o1")?.element?.ownText, true);
  assert.equal(inspectedOf(view, "o2")?.element?.ownText, false);
});
