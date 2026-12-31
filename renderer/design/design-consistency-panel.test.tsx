// The side panel's Checks tab (design mode v2 Phase 5a, S225, S263), with the
// real components and results built by hand.
import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import type {
  ConsistencyDrift,
  ConsistencyResults,
  OffScaleExample,
  OffScaleGroup,
} from "../shared/design-canvas/consistency";
import {
  DesignConsistencyPanel,
  type DesignConsistencyPanelProps,
} from "./design-consistency-panel";

afterEach(() => cleanup());

const example = (over: Partial<OffScaleExample> = {}): OffScaleExample => ({
  selector: ".odd",
  tag: "div",
  text: "Odd",
  rect: { x: 0, y: 0, w: 10, h: 10 },
  frameId: "app-1",
  route: "/tokens",
  ...over,
});
const group = (over: Partial<OffScaleGroup> = {}): OffScaleGroup => ({
  appRoot: "web",
  property: "padding",
  value: "13px",
  count: 3,
  source: "design-md",
  nearest: { name: "spacing.md", text: "16px" },
  examples: [example()],
  ...over,
});
const drift: ConsistencyDrift = {
  token: "colors.primary",
  designValue: "#1a1c1e",
  cssVar: "--color-primary",
  liveValue: "#1b1c1e",
  frames: ["app-1"],
  appRoot: "web",
  designMdPath: "web/DESIGN.md",
};
const results = (over: Partial<ConsistencyResults> = {}): ConsistencyResults => ({
  checkedAt: 1,
  checked: 2,
  skipped: [],
  groups: [
    group(),
    group({
      property: "fontSize",
      value: "17px",
      count: 1,
      nearest: { name: "typography.body.fontSize", text: "16px" },
    }),
    group({
      property: "color",
      value: "#c81e1e",
      count: 2,
      nearest: { name: "colors.primary", text: "#1a1c1e" },
    }),
  ],
  drifts: [drift],
  notAsVariables: 0,
  truncated: false,
  sources: "Tokens: DESIGN.md (colours, type, spacing)",
  ...over,
});

function mount(over: Partial<DesignConsistencyPanelProps> = {}) {
  const calls: Array<[string, ...unknown[]]> = [];
  const props: DesignConsistencyPanelProps = {
    results: results(),
    running: false,
    titleOf: (frameId) => (frameId === "app-1" ? "Pricing" : frameId),
    onCheck: () => calls.push(["check"]),
    onShow: (entry, owner) => calls.push(["show", entry, owner]),
    onDrift: (entry, direction) => calls.push(["drift", entry, direction]),
    onFixAll: () => calls.push(["fix-all"]),
    onAddGroup: (entry) => calls.push(["add", entry]),
    ...over,
  };
  render(<DesignConsistencyPanel {...props} />);
  return { calls, panel: screen.getByRole("region", { name: "Consistency checks" }) };
}

test("drifts list both values, the variable, Update code and Update DESIGN.md", () => {
  const { panel, calls } = mount();
  const drifts = within(panel).getByRole("region", { name: "Code drift" });
  const row = within(drifts).getByRole("listitem");
  for (const text of ["colors.primary", "#1a1c1e", "#1b1c1e", "--color-primary"])
    assert.ok(within(row).getByText(text), text);
  fireEvent.click(within(row).getByRole("button", { name: "Update code: colors.primary" }));
  fireEvent.click(within(row).getByRole("button", { name: "Update DESIGN.md: colors.primary" }));
  assert.deepEqual(calls, [
    ["drift", drift, "code"],
    ["drift", drift, "design-md"],
  ]);
});

test("5a (S280, S281): split rows of one token or one value each name what sets them apart and act on their own entry", () => {
  const pricing = { ...drift, liveValue: "#222222", frames: ["app-2"] };
  const odd = group({
    source: "css-vars",
    nearest: { name: "--spacing-sm", text: "12px" },
    examples: [example({ frameId: "app-2", route: "/odd" })],
  });
  const { panel, calls } = mount({
    results: results({ drifts: [drift, pricing], groups: [group(), odd] }),
  });
  fireEvent.click(
    within(panel).getByRole("button", { name: "Update code: colors.primary (app #222222)" }),
  );
  fireEvent.click(
    within(panel).getByRole("button", { name: "Update DESIGN.md: colors.primary (app #1b1c1e)" }),
  );
  fireEvent.click(
    within(panel).getByRole("button", {
      name: "Add to chat: 13px padding (nearest --spacing-sm 12px, CSS variable scale)",
    }),
  );
  fireEvent.click(
    within(panel).getByRole("button", {
      name: "Show 13px padding (nearest spacing.md 16px, DESIGN.md scale) on Pricing",
    }),
  );
  assert.deepEqual(calls, [
    ["drift", pricing, "code"],
    ["drift", drift, "design-md"],
    ["add", odd],
    ["show", example(), group()],
  ]);
});

test("5a (S284): rows split only by DESIGN.md value, app root or the nearest token's value still have one name per button", () => {
  const drifts: ConsistencyDrift[] = [
    drift,
    { ...drift, designValue: "#000000" },
    {
      ...drift,
      token: "spacing.md",
      designValue: "16px",
      cssVar: "--spacing-md",
      liveValue: "18px",
    },
    {
      ...drift,
      token: "spacing.md",
      designValue: "16px",
      cssVar: "--spacing-md",
      liveValue: "18px",
      appRoot: "docs",
      designMdPath: "docs/DESIGN.md",
    },
  ];
  const groups = [group(), group({ nearest: { name: "spacing.md", text: "12px" } })];
  const { panel } = mount({ results: results({ drifts, groups }) });
  const names = within(panel)
    .getAllByRole("button")
    .map((button) => button.getAttribute("aria-label") ?? button.textContent ?? "");
  assert.equal(
    new Set(names).size,
    names.length,
    `every button has its own name: ${names.join(" | ")}`,
  );
  for (const name of [
    "Update code: colors.primary (DESIGN.md #1a1c1e)",
    "Update code: colors.primary (DESIGN.md #000000)",
    "Update DESIGN.md: spacing.md (in web)",
    "Update DESIGN.md: spacing.md (in docs)",
    "Add to chat: 13px padding (nearest spacing.md 16px)",
    "Show 13px padding (nearest spacing.md 12px) on Pricing",
  ]) {
    assert.ok(within(panel).getByRole("button", { name }), name);
  }
});

test("5a (S285): rows whose values share 70 characters name where they differ", () => {
  const stack = '"Inter Display Variable", ui-sans-serif, system-ui, -apple-system, Bli';
  const font = {
    ...drift,
    token: "typography.body.fontFamily",
    cssVar: "--font-body",
    liveValue: "Georgia, serif",
  };
  const drifts: ConsistencyDrift[] = [
    { ...font, designValue: `${stack}nkMacSystemFont, Arial` },
    { ...font, designValue: `${stack}nkMacSystemFont, Helvetica` },
  ];
  const { panel } = mount({ results: results({ drifts, groups: [] }) });
  const names = within(panel)
    .getAllByRole("button")
    .map((button) => button.getAttribute("aria-label") ?? button.textContent ?? "")
    .filter((name) => name.startsWith("Update code"));
  assert.equal(new Set(names).size, 2, names.join(" | "));
  assert.match(names[0]!, /Arial\)$/u);
  assert.match(names[1]!, /Helvetica\)$/u);
  for (const name of names) assert.ok(name.length < 140, `a short name: ${name}`);
});

/** A seeded generator of values built to collide once rendered (S286): separators, brackets, ellipses, long shared prefixes, control characters. */
function adversarial(seed: number) {
  let state = seed >>> 0;
  const next = () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = state;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
  const pieces = [
    "a",
    "b",
    ", ",
    " · ",
    "(",
    ")",
    "…",
    "DESIGN.md ",
    "app ",
    "in ",
    "nearest ",
    "1 of 2",
    "\u200b",
    "\u0007",
    "x".repeat(70),
  ];
  const pick = <T,>(list: readonly T[]) => list[Math.floor(next() * list.length)]!;
  const text = () =>
    Array.from({ length: 1 + Math.floor(next() * 4) }, () => pick(pieces)).join("");
  return { next, pick, text };
}

test("5a (S286): whatever the values, every action in the Checks tab has its own accessible name", () => {
  // A known collision first: two suffixes that render alike once joined with ", ".
  const known: ConsistencyDrift[] = [
    { ...drift, liveValue: "a, DESIGN.md b", designValue: "c" },
    { ...drift, liveValue: "a", designValue: "b, DESIGN.md c" },
  ];
  const cases: ConsistencyResults[] = [results({ drifts: known, groups: [] })];
  for (let seed = 1; seed <= 40; seed += 1) {
    const { next, pick, text } = adversarial(seed);
    const drifts = Array.from({ length: 2 + Math.floor(next() * 4) }, () => ({
      ...drift,
      token: pick(["colors.primary", "colors.primary (app a)", "typography.body.fontFamily"]),
      cssVar: pick(["--color-primary", text()]),
      liveValue: text(),
      designValue: text(),
      appRoot: pick(["web", "docs", text()]),
    }));
    const groups = Array.from({ length: 2 + Math.floor(next() * 4) }, () =>
      group({
        value: pick(["13px", "13px padding (nearest a)"]),
        source: pick(["design-md", "css-vars", "frequency"] as const),
        appRoot: pick(["web", text()]),
        ...(next() < 0.8 ? { nearest: { name: text(), text: text() } } : { nearest: undefined }),
        examples: [example({ frameId: pick(["app-1", "app-2"]) })],
      }),
    );
    cases.push(results({ drifts, groups }));
  }
  for (const [index, found] of cases.entries()) {
    const { panel } = mount({
      results: found,
      titleOf: (frameId) => (frameId === "app-1" ? "Pricing" : "Pricing on Home"),
    });
    const names = within(panel)
      .getAllByRole("button")
      .map((button) => button.getAttribute("aria-label") ?? button.textContent ?? "");
    const twice = names.filter((name, at) => names.indexOf(name) !== at);
    assert.deepEqual(twice, [], `case ${index}: ${twice.join(" | ")}`);
    cleanup();
  }
});

test("off-scale groups are grouped by property with Show and Add to chat", () => {
  const { panel, calls } = mount();
  const offScale = within(panel).getByRole("region", { name: "Off scale" });
  const headings = within(offScale)
    .getAllByRole("heading", { level: 4 })
    .map((heading) => heading.textContent);
  assert.deepEqual(
    headings,
    ["Colour", "Font size", "Spacing"],
    "in the panel's order, only the groups with values",
  );
  const spacing = within(offScale).getByRole("region", { name: "Spacing" });
  assert.ok(within(spacing).getByText("used 3×"));
  assert.ok(
    within(spacing).getByText("Nearest: spacing.md (16px)"),
    "the nearest token, named in full",
  );
  fireEvent.click(within(spacing).getByRole("button", { name: "Show 13px padding on Pricing" }));
  assert.deepEqual(calls[0], ["show", example(), group()]);
});

test("Add to chat on a row calls onAddGroup with that group", () => {
  const { panel, calls } = mount();
  fireEvent.click(within(panel).getByRole("button", { name: "Add to chat: 17px font size" }));
  assert.equal(calls.length, 1);
  assert.equal(calls[0]![0], "add");
  assert.equal((calls[0]![1] as OffScaleGroup).value, "17px");
});

test("Fix all with Aiden shows only when something was found", () => {
  const { panel, calls } = mount();
  fireEvent.click(within(panel).getByRole("button", { name: "Fix all with Aiden" }));
  assert.deepEqual(calls, [["fix-all"]]);
  cleanup();
  const clean = mount({ results: results({ groups: [], drifts: [] }) });
  assert.equal(within(clean.panel).queryByRole("button", { name: "Fix all with Aiden" }), null);
  assert.ok(within(clean.panel).getByText("No problems found on 2 frames."));
});

test("Not checked lists each skipped frame with its reason", () => {
  const { panel } = mount({
    results: results({
      skipped: [
        { frameId: "f1", title: "Checkout", reason: "zoomed-out" },
        { frameId: "f2", title: "Login", reason: "error" },
        { frameId: "f3", title: "Docs", reason: "over-limit" },
      ],
    }),
  });
  const rows = within(within(panel).getByRole("region", { name: "Not checked" }))
    .getAllByRole("listitem")
    .map((row) => row.textContent);
  assert.deepEqual(rows, ["CheckoutZoomed out", "LoginShowing an error", "DocsOver 12 frames"]);
});

test("every button has a full accessible name; the panel is a section labelled Consistency checks; swatches are hidden from assistive tech", () => {
  const { panel } = mount();
  assert.equal(panel.tagName, "SECTION");
  for (const button of within(panel).getAllByRole("button")) {
    const name = button.getAttribute("aria-label") ?? button.textContent ?? "";
    assert.ok(
      !["Show", "Add to chat", "Update code", "Update DESIGN.md"].includes(name.trim()),
      `${name} names its row`,
    );
    // WCAG 2.5.3: a voice user says what they see, so the name starts with the visible label.
    assert.ok(
      name.startsWith(button.textContent!.trim()),
      `"${name}" starts with its visible text "${button.textContent}"`,
    );
  }
  const swatches = panel.querySelectorAll("[data-swatch]");
  assert.ok(swatches.length >= 3, "the drift's two colours and the colour row");
  for (const swatch of swatches) assert.equal(swatch.getAttribute("aria-hidden"), "true");
});

test("before any check: a note and Check this page; while running it says Checking… and doesn't start another", () => {
  const { panel, calls } = mount({ results: null });
  fireEvent.click(within(panel).getByRole("button", { name: "Check this page" }));
  assert.deepEqual(calls, [["check"]]);
  cleanup();
  const busy = mount({ results: null, running: true });
  const button = within(busy.panel).getByRole("button", { name: "Checking…" });
  assert.equal(button.getAttribute("aria-disabled"), "true");
  fireEvent.click(button);
  assert.deepEqual(busy.calls, []);
});
