// The page's token collection (design mode v2 Phase 5a, S217), run as the
// real core source in a happy-dom page. happy-dom parses `<style>` rules and
// lists computed custom properties; `@layer` blocks and `@import` come from
// stub sheets carrying the browser's rule class names, as the breakpoint
// tests do.

import assert from "node:assert/strict";
import test from "node:test";
import { Window } from "happy-dom";

import { parseAppTokensReply } from "../../../../renderer/shared/design-canvas/app-scan-messages.js";
import { APP_SHEET_WALK_SOURCE } from "./sheet-walk-source.js";
import { TOKENS_CORE_SOURCE } from "./tokens-core-source.js";

type TokensRead = {
  rootFontSize: number;
  vars: Array<{ name: string; value: string }>;
  truncated: boolean;
};

function page(css: string, options: { before?: (window: Window) => void; html?: string } = {}) {
  const window = new Window({ url: "http://127.0.0.1:5173/" });
  window.document.write(
    `<!doctype html><html ${options.html ?? ""}><head><style>${css}</style></head><body><main>App</main></body></html>`,
  );
  options.before?.(window);
  const core = new Function(
    "window",
    `return (${TOKENS_CORE_SOURCE})(window, ${APP_SHEET_WALK_SOURCE})`,
  )(window) as { read(): TokensRead };
  return { window, read: () => core.read() };
}

class CSSLayerBlockRule {
  constructor(readonly cssRules: unknown[]) {}
}
class CSSStyleRule {
  constructor(
    readonly selectorText: string,
    readonly style: ArrayLike<string> & { getPropertyValue(name: string): string },
  ) {}
}
class CSSImportRule {
  constructor(
    readonly media: { mediaText: string },
    public styleSheet: unknown,
  ) {}
}
const declarations = (names: string[]) => Object.assign([...names], { getPropertyValue: () => "" });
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
    assert.ok(getter);
    Object.defineProperty(document, "styleSheets", {
      configurable: true,
      get: () => [...Array.from(getter!.call(document)), ...extra],
    });
  };
/** Computed values the stub sheets' names resolve to, since happy-dom doesn't apply stub rules. */
const withComputed =
  (values: Record<string, string>, listed = true) =>
  (window: Window) => {
    const real = window.getComputedStyle.bind(window);
    window.getComputedStyle = ((element: never) => {
      const style = real(element);
      if (element !== (window.document.documentElement as never)) return style;
      const names = listed ? Object.keys(values) : [];
      return new Proxy(style, {
        get(target, key) {
          if (key === "getPropertyValue")
            return (name: string) => values[name] ?? target.getPropertyValue(name);
          if (key === "length") return names.length;
          if (typeof key === "string" && /^\d+$/u.test(key)) return names[Number(key)];
          const value = Reflect.get(target, key);
          return typeof value === "function" ? value.bind(target) : value;
        },
      });
    }) as typeof window.getComputedStyle;
  };

test("tokens-read answers the custom properties of :root, :root.dark and :host rules, with computed values and the root font size", () => {
  const view = page(
    `
    :root { --color-primary: #1b1c1e; --spacing-md: 16px; }
    :root.dark { --color-surface: #000000; }
    :host { --radius-md: 8px; }
    html[data-theme="dark"] { --color-accent: red; }
    .dark { --color-muted: #333333; }
    html { font-size: 10px; }
  `,
    {
      // The theme rules apply to this root; :host never matches a document, so its value is the page's computed one.
      html: 'class="dark" data-theme="dark"',
      before: withComputed({ "--radius-md": "8px" }, false),
    },
  );
  const read = view.read();
  assert.equal(read.rootFontSize, 10);
  assert.equal(read.truncated, false);
  const names = read.vars.map((entry) => entry.name);
  for (const name of [
    "--color-primary",
    "--spacing-md",
    "--color-surface",
    "--radius-md",
    "--color-accent",
    "--color-muted",
  ]) {
    assert.ok(names.includes(name), `${name} in ${names.join(", ")}`);
  }
  // Values are the root's computed ones, so a rule that doesn't apply gives none.
  assert.equal(read.vars.find((entry) => entry.name === "--color-primary")?.value, "#1b1c1e");
  // The parser the canvas uses accepts the answer as it is.
  const parsed = parseAppTokensReply({ requestId: "r1", ...read });
  assert.ok(parsed);
  assert.equal(parsed.vars.length, read.vars.length);
});

test("a variable defined only in a .card rule isn't collected", () => {
  const read = page(
    `:root { --color-primary: #1b1c1e; } .card { --card-pad: 13px; padding: var(--card-pad); } main .x { --nested: 1px; }`,
    {
      before: withComputed({ "--color-primary": "#1b1c1e" }, false),
    },
  ).read();
  assert.deepEqual(read.vars, [{ name: "--color-primary", value: "#1b1c1e" }]);
});

test("Tailwind v4's @layer theme and an @import's sheet are walked, and the computed listing adds names no rule shows", () => {
  const theme = new CSSLayerBlockRule([
    new CSSStyleRule(":root, :host", declarations(["--spacing", "--text-sm"])),
  ]);
  const imported = new CSSImportRule(
    { mediaText: "" },
    { cssRules: [new CSSStyleRule(":root", declarations(["--color-brand"]))] },
  );
  const read = page(``, {
    before: (window) => {
      withSheets({ cssRules: [theme, imported] })(window);
      withComputed({
        "--spacing": "0.25rem",
        "--text-sm": "0.875rem",
        "--color-brand": "oklch(0.5 0.1 200)",
        "--from-script": "4px",
      })(window);
    },
  }).read();
  assert.deepEqual(read.vars, [
    { name: "--spacing", value: "0.25rem" },
    { name: "--text-sm", value: "0.875rem" },
    { name: "--color-brand", value: "oklch(0.5 0.1 200)" },
    { name: "--from-script", value: "4px" },
  ]);
});

test("tokens-read stops at 400 names and says truncated; bad names and long values are bounded", () => {
  const many = Array.from({ length: 450 }, (_, index) => `--v${index}: ${index}px;`).join(" ");
  const read = page(
    `:root { ${many} --${"x".repeat(120)}: 1px; --long: ${"a".repeat(300)}; }`,
  ).read();
  assert.equal(read.vars.length, 400);
  assert.equal(read.truncated, true);
  assert.ok(
    read.vars.every(
      (entry) => /^--[A-Za-z0-9_-]{1,98}$/u.test(entry.name) && entry.value.length <= 200,
    ),
  );
  const short = page(
    `:root { --${"x".repeat(120)}: 1px; --long: ${"a".repeat(300)}; --ok: 2px; }`,
  ).read();
  assert.deepEqual(
    short.vars.map((entry) => entry.name),
    ["--long", "--ok"],
  );
  assert.equal(short.vars[0]!.value.length, 200);
});
