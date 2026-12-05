// Installs happy-dom and the fake IPC bridge; must stay the first import.
import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import type {
  DesignAdoptChip,
  DesignDirectionsChip,
  DesignDraftChip,
  DesignDriftChip,
  DesignElementChip,
  DesignErrorChip,
  DesignTextEditChip,
  DesignTokenChip,
} from "../shared/design-canvas/element-chips";
import { addDesignElementChip, clearDesignElementChips } from "./element-chip-store";
import { DesignElementChips } from "./design-element-chips";

const CHAT = "chips-row-chat";

afterEach(() => {
  cleanup();
  clearDesignElementChips(CHAT);
});

const chip = (id: string, component: string, route: string): DesignElementChip => ({
  kind: "element",
  id,
  frameId: "app-1",
  frameTitle: "Pricing",
  frameKind: "app",
  route,
  look: "light",
  component,
  owners: [],
  selector: `#${id}`,
  tag: "section",
  text: "",
});

function Row({ onFocusComposer }: { onFocusComposer(): void }) {
  return (
    <>
      <DesignElementChips chatId={CHAT} disabled={false} onFocusComposer={onFocusComposer} />
      <textarea aria-label="Message" />
    </>
  );
}

function seed() {
  addDesignElementChip(CHAT, "ws", chip("a", "PriceCard", "/pricing"));
  addDesignElementChip(CHAT, "ws", chip("b", "Hero", "/"));
  addDesignElementChip(CHAT, "ws", chip("c", "Footer", "/"));
}

test("each chip is a list item with a labelled remove button", () => {
  seed();
  render(<Row onFocusComposer={() => {}} />);
  const list = screen.getByRole("list", { name: "Design elements for Aiden" });
  const items = within(list).getAllByRole("listitem");
  assert.equal(items.length, 3);
  assert.equal(items[0]!.textContent?.includes("PriceCard on /pricing"), true);
  assert.equal(
    within(items[0]!).getByRole("button").getAttribute("aria-label"),
    "Remove PriceCard on /pricing",
  );
});

test("no chips, no list", () => {
  render(<Row onFocusComposer={() => {}} />);
  assert.equal(screen.queryByRole("list"), null);
});

test("Backspace on a focused chip removes it and focus moves to the next chip or the composer", async () => {
  seed();
  let composerFocused = 0;
  render(
    <Row
      onFocusComposer={() => {
        composerFocused += 1;
      }}
    />,
  );
  const first = screen.getByRole("button", { name: "Remove PriceCard on /pricing" });
  first.focus();
  await act(async () => {
    fireEvent.keyDown(first, { key: "Backspace" });
  });
  assert.equal(screen.queryByRole("button", { name: "Remove PriceCard on /pricing" }), null);
  assert.equal(
    document.activeElement?.getAttribute("aria-label"),
    "Remove Hero on /",
    "focus moves to the chip that took its place",
  );

  const last = screen.getByRole("button", { name: "Remove Footer on /" });
  last.focus();
  await act(async () => {
    fireEvent.keyDown(last, { key: "Delete" });
  });
  assert.equal(
    document.activeElement?.getAttribute("aria-label"),
    "Remove Hero on /",
    "the last chip hands focus to the one before it",
  );

  const only = screen.getByRole("button", { name: "Remove Hero on /" });
  await act(async () => {
    fireEvent.click(only);
  });
  assert.equal(screen.queryByRole("list"), null);
  assert.equal(composerFocused, 1, "with no chip left, focus goes back to the composer");
});

test("removing announces politely", async () => {
  seed();
  render(<Row onFocusComposer={() => {}} />);
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: "Remove Hero on /" }));
  });
  const status = screen.getByRole("status");
  assert.equal(status.getAttribute("aria-live"), "polite");
  assert.equal(status.textContent, "Removed Hero on /");
});

test("a chip added elsewhere shows up in the row", async () => {
  render(<Row onFocusComposer={() => {}} />);
  await act(async () => {
    addDesignElementChip(CHAT, "ws", chip("late", "Nav", "/docs"));
  });
  assert.ok(screen.getByRole("button", { name: "Remove Nav on /docs" }));
});

test("two chips with the same name are numbered (S286), tell apart by their tooltip's selector, and each removal is announced", async () => {
  addDesignElementChip(CHAT, "ws", {
    ...chip("a", "PriceCard", "/pricing"),
    selector: "main > section:nth-of-type(1)",
    source: "web/src/PriceCard.tsx:12",
  });
  addDesignElementChip(CHAT, "ws", {
    ...chip("b", "PriceCard", "/pricing"),
    selector: "main > section:nth-of-type(2)",
  });
  render(<Row onFocusComposer={() => {}} />);
  const items = within(
    screen.getByRole("list", { name: "Design elements for Aiden" }),
  ).getAllByRole("listitem");
  assert.equal(
    items[0]!.getAttribute("title"),
    "PriceCard on /pricing (1 of 2) · main > section:nth-of-type(1) · web/src/PriceCard.tsx:12",
  );
  assert.equal(
    items[1]!.getAttribute("title"),
    "PriceCard on /pricing (2 of 2) · main > section:nth-of-type(2)",
  );
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: "Remove PriceCard on /pricing (1 of 2)" }));
  });
  assert.equal(screen.getByRole("status").textContent, "Removed PriceCard on /pricing (1 of 2)");
  // The one left has its name to itself again.
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: "Remove PriceCard on /pricing" }));
  });
  assert.equal(screen.getByRole("status").textContent, "Removed PriceCard on /pricing");
});

// ---- Phase 4b: error and text-edit chips (S161) ----

test("an error chip is a list item labelled Error on /pricing with its message in the tooltip and a labelled remove button", () => {
  const error: DesignErrorChip = {
    kind: "error",
    id: "x1",
    origin: "page",
    appRoot: "web",
    frameId: "app-1",
    frameTitle: "Pricing",
    route: "/pricing",
    look: "light",
    message: "Cannot read properties of undefined",
    source: "web/src/Pricing.tsx:12",
  };
  act(() => void addDesignElementChip(CHAT, "ws", error));
  render(<Row onFocusComposer={() => {}} />);
  const list = screen.getByRole("list", { name: "Design elements for Aiden" });
  const [item] = within(list).getAllByRole("listitem");
  assert.ok(within(item!).getByText("Error on /pricing"));
  assert.match(item!.getAttribute("title") ?? "", /Cannot read properties of undefined/u);
  assert.match(item!.getAttribute("title") ?? "", /web\/src\/Pricing\.tsx:12/u);
  assert.ok(within(item!).getByRole("button", { name: "Remove Error on /pricing" }));
});

test("a text-edit chip is labelled Text on /pricing", () => {
  const { kind: _kind, ...element } = chip("t1", "PriceCard", "/pricing");
  const edit: DesignTextEditChip = {
    ...element,
    kind: "text-edit",
    changes: [{ before: "Pro", after: "Team" }],
  };
  act(() => void addDesignElementChip(CHAT, "ws", edit));
  render(<Row onFocusComposer={() => {}} />);
  const [item] = within(
    screen.getByRole("list", { name: "Design elements for Aiden" }),
  ).getAllByRole("listitem");
  assert.ok(within(item!).getByText("Text on /pricing"));
  assert.match(item!.getAttribute("title") ?? "", /Pro → Team/u);
  assert.ok(within(item!).getByRole("button", { name: "Remove Text on /pricing" }));
});

// ---- Phase 5a: drift chips (S226) ----

test("a drift chip's label and tooltip name the token and the direction", () => {
  const drift: DesignDriftChip = {
    kind: "drift",
    id: "d1",
    appRoot: "web",
    direction: "design-md",
    token: "colors.primary",
    designValue: "#1a1c1e",
    cssVar: "--color-primary",
    liveValue: "#1b1c1e",
    designMdPath: "web/DESIGN.md",
  };
  act(() => void addDesignElementChip(CHAT, "ws", drift));
  render(<Row onFocusComposer={() => {}} />);
  const [item] = within(
    screen.getByRole("list", { name: "Design elements for Aiden" }),
  ).getAllByRole("listitem");
  assert.ok(within(item!).getByText("Update DESIGN.md: colors.primary"));
  assert.match(item!.getAttribute("title") ?? "", /Change colors\.primary to #1b1c1e/u);
  assert.match(item!.getAttribute("title") ?? "", /DESIGN\.md #1a1c1e, the app #1b1c1e/u);
  assert.ok(within(item!).getByRole("button", { name: "Remove Update DESIGN.md: colors.primary" }));
});

// ---- Phase 5b: token and draft chips (S242) ----

test("a token chip's label and tooltip name the token; a draft chip's name the app", () => {
  const token: DesignTokenChip = {
    kind: "token",
    id: "t1",
    appRoot: "web",
    token: "components.button-primary.backgroundColor",
    value: "#1A1C1E",
    designMdPath: "web/DESIGN.md",
  };
  const draft: DesignDraftChip = {
    kind: "draft",
    id: "r1",
    appRoot: "docs",
    target: "docs/DESIGN.md",
  };
  act(() => {
    addDesignElementChip(CHAT, "ws", token);
    addDesignElementChip(CHAT, "ws", draft);
  });
  render(<Row onFocusComposer={() => {}} />);
  const [tokenItem, draftItem] = within(
    screen.getByRole("list", { name: "Design elements for Aiden" }),
  ).getAllByRole("listitem");
  assert.ok(within(tokenItem!).getByText("Change components.button-primary.backgroundColor"));
  assert.match(
    tokenItem!.getAttribute("title") ?? "",
    /components\.button-primary\.backgroundColor/u,
  );
  assert.match(tokenItem!.getAttribute("title") ?? "", /#1A1C1E/u);
  assert.match(tokenItem!.getAttribute("title") ?? "", /web\/DESIGN\.md/u);
  assert.ok(
    within(tokenItem!).getByRole("button", {
      name: "Remove Change components.button-primary.backgroundColor",
    }),
  );
  assert.ok(within(draftItem!).getByText("Draft DESIGN.md for docs"));
  assert.match(draftItem!.getAttribute("title") ?? "", /docs\/DESIGN\.md/u);
  assert.ok(within(draftItem!).getByRole("button", { name: "Remove Draft DESIGN.md for docs" }));
});

test("5b with S286: one token changed in two apps gives two chips whose names and tooltips tell them apart", () => {
  const web: DesignTokenChip = {
    kind: "token",
    id: "t1",
    appRoot: "web",
    token: "colors.primary",
    value: "#1A1C1E",
    designMdPath: "web/DESIGN.md",
  };
  act(() => void addDesignElementChip(CHAT, "ws", web));
  act(
    () =>
      void addDesignElementChip(CHAT, "ws", {
        ...web,
        id: "t2",
        appRoot: "docs",
        value: "#222222",
        designMdPath: "docs/DESIGN.md",
      }),
  );
  render(<Row onFocusComposer={() => {}} />);
  const list = screen.getByRole("list", { name: "Design elements for Aiden" });
  const removes = within(list)
    .getAllByRole("button")
    .map((button) => button.getAttribute("aria-label"));
  assert.equal(removes.length, 2);
  assert.notEqual(removes[0], removes[1], "no two Remove buttons read alike");
  const [first, second] = within(list).getAllByRole("listitem");
  assert.match(first!.getAttribute("title") ?? "", /web\/DESIGN\.md/u);
  assert.match(second!.getAttribute("title") ?? "", /docs\/DESIGN\.md/u);
});

test("a hostile token name is shown as its words, never as markup", () => {
  const token: DesignTokenChip = {
    kind: "token",
    id: "t1",
    appRoot: "web",
    token: "colors.<img src=x onerror=alert(1)>",
    value: "#1A1C1E",
    designMdPath: "web/DESIGN.md",
  };
  act(() => void addDesignElementChip(CHAT, "ws", token));
  const { container } = render(<Row onFocusComposer={() => {}} />);
  assert.equal(container.querySelector("img"), null);
  assert.ok(screen.getByText("Change colors.<img src=x onerror=alert(1)>"));
});

test("5a (S283): split drift chips of one token name their live value, in the label and the Remove button, and say it when removed", () => {
  const base: DesignDriftChip = {
    kind: "drift",
    id: "d1",
    appRoot: "web",
    direction: "code",
    token: "colors.primary",
    designValue: "#1a1c1e",
    cssVar: "--color-primary",
    liveValue: "#1b1c1e",
    designMdPath: "web/DESIGN.md",
  };
  act(() => void addDesignElementChip(CHAT, "ws", base));
  act(() => void addDesignElementChip(CHAT, "ws", { ...base, id: "d2", liveValue: "#222222" }));
  render(<Row onFocusComposer={() => {}} />);
  const list = screen.getByRole("list", { name: "Design elements for Aiden" });
  const removes = within(list)
    .getAllByRole("button")
    .map((button) => button.getAttribute("aria-label"));
  assert.deepEqual(removes, [
    "Remove Update code: colors.primary · app #1b1c1e",
    "Remove Update code: colors.primary · app #222222",
  ]);
  assert.ok(within(list).getByText("Update code: colors.primary · app #222222"));
  fireEvent.click(
    within(list).getByRole("button", { name: "Remove Update code: colors.primary · app #222222" }),
  );
  assert.equal(
    screen.getByRole("status").textContent,
    "Removed Update code: colors.primary · app #222222",
  );
  // With one left, its label is the token alone again.
  assert.ok(
    within(screen.getByRole("list", { name: "Design elements for Aiden" })).getByRole("button", {
      name: "Remove Update code: colors.primary",
    }),
  );
});

test("5a (S284): drift chips split only by DESIGN.md value or app root have their own labels and Remove names", () => {
  const base: DesignDriftChip = {
    kind: "drift",
    id: "d1",
    appRoot: "web",
    direction: "code",
    token: "colors.primary",
    designValue: "#1a1c1e",
    cssVar: "--color-primary",
    liveValue: "#1b1c1e",
    designMdPath: "web/DESIGN.md",
  };
  act(() => void addDesignElementChip(CHAT, "ws", base));
  act(() => void addDesignElementChip(CHAT, "ws", { ...base, id: "d2", designValue: "#000000" }));
  act(
    () =>
      void addDesignElementChip(CHAT, "ws", {
        ...base,
        id: "d3",
        token: "spacing.md",
        designValue: "16px",
        cssVar: "--spacing-md",
        liveValue: "18px",
      }),
  );
  act(
    () =>
      void addDesignElementChip(CHAT, "ws", {
        ...base,
        id: "d4",
        token: "spacing.md",
        designValue: "16px",
        cssVar: "--spacing-md",
        liveValue: "18px",
        appRoot: "docs",
      }),
  );
  render(<Row onFocusComposer={() => {}} />);
  const removes = within(screen.getByRole("list", { name: "Design elements for Aiden" }))
    .getAllByRole("button")
    .map((button) => button.getAttribute("aria-label"));
  assert.deepEqual(removes, [
    "Remove Update code: colors.primary · DESIGN.md #1a1c1e",
    "Remove Update code: colors.primary · DESIGN.md #000000",
    "Remove Update code: spacing.md · in web",
    "Remove Update code: spacing.md · in docs",
  ]);
});

test("5a (S285): drift chips whose values share 70 characters show where they differ, and chips that still read alike are numbered", () => {
  const stack = '"Inter Display Variable", ui-sans-serif, system-ui, -apple-system, Bli';
  assert.equal(stack.length, 70);
  const base: DesignDriftChip = {
    kind: "drift",
    id: "d1",
    appRoot: "web",
    direction: "code",
    token: "typography.body.fontFamily",
    designValue: `${stack}nkMacSystemFont, Arial`,
    cssVar: "--font-body",
    liveValue: "Georgia, serif",
    designMdPath: "web/DESIGN.md",
  };
  act(() => void addDesignElementChip(CHAT, "ws", base));
  act(
    () =>
      void addDesignElementChip(CHAT, "ws", {
        ...base,
        id: "d2",
        designValue: `${stack}nkMacSystemFont, Helvetica`,
      }),
  );
  // Two that differ only in a control character, which a label drops.
  act(
    () =>
      void addDesignElementChip(CHAT, "ws", {
        ...base,
        id: "d3",
        token: "colors.primary",
        cssVar: "--color-primary",
        designValue: "#1a1c1e",
        liveValue: "#1b1c1e",
      }),
  );
  act(
    () =>
      void addDesignElementChip(CHAT, "ws", {
        ...base,
        id: "d4",
        token: "colors.primary",
        cssVar: "--color-primary",
        designValue: "#1a1c1e",
        liveValue: "#1b1c1e\u200b",
      }),
  );
  render(<Row onFocusComposer={() => {}} />);
  const removes = within(screen.getByRole("list", { name: "Design elements for Aiden" }))
    .getAllByRole("button")
    .map((button) => button.getAttribute("aria-label") ?? "");
  assert.equal(new Set(removes).size, 4, removes.join(" | "));
  assert.match(removes[0]!, /Arial/u);
  assert.match(removes[1]!, /Helvetica/u);
  assert.deepEqual(removes.slice(2), [
    "Remove Update code: colors.primary (1 of 2)",
    "Remove Update code: colors.primary (2 of 2)",
  ]);
});

// ---- Phase 5c: directions and adopt chips (S244, S250) ----

const directions = (id: string, appRoot = "web"): DesignDirectionsChip => ({
  kind: "directions",
  id,
  appRoot,
  frameId: "o",
  route: "/pricing",
  title: "Pricing",
});
const adopt = (id: string, originalId: string): DesignAdoptChip => ({
  kind: "adopt",
  id,
  appRoot: "web",
  original: { frameId: originalId, route: "/pricing" },
  direction: { frameId: `${originalId}-v2`, route: "/pricing-v2", n: 2 },
  reason: "layout",
});

test("the composer row names an Explore directions chip and removes it with its button", async () => {
  let composer = 0;
  addDesignElementChip(CHAT, "ws", directions("x1"));
  render(<Row onFocusComposer={() => (composer += 1)} />);
  const [item] = within(
    screen.getByRole("list", { name: "Design elements for Aiden" }),
  ).getAllByRole("listitem");
  assert.ok(item!.textContent?.includes("Explore directions: /pricing"));
  assert.equal(item!.getAttribute("title"), "Explore directions: /pricing · Pricing · web");
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: "Remove Explore directions: /pricing" }));
  });
  assert.equal(screen.queryByRole("list"), null);
  assert.equal(screen.getByRole("status").textContent, "Removed Explore directions: /pricing");
  assert.equal(composer, 1, "focus goes back to the composer");
});

test("an adopt chip is named by its direction and original", () => {
  addDesignElementChip(CHAT, "ws", adopt("a1", "o"));
  render(<Row onFocusComposer={() => {}} />);
  assert.ok(screen.getByRole("button", { name: "Remove Adopt v2 of /pricing" }));
});

test("directions chips of two apps' /pricing, and adopt chips of two /pricing originals, each get a Remove name of their own", () => {
  act(() => void addDesignElementChip(CHAT, "ws", directions("x1")));
  act(() => void addDesignElementChip(CHAT, "ws", directions("x2", "docs")));
  act(() => void addDesignElementChip(CHAT, "ws", adopt("a1", "o")));
  act(() => void addDesignElementChip(CHAT, "ws", adopt("a2", "o-on-page-2")));
  render(<Row onFocusComposer={() => {}} />);
  const removes = within(screen.getByRole("list", { name: "Design elements for Aiden" }))
    .getAllByRole("button")
    .map((button) => button.getAttribute("aria-label") ?? "");
  assert.equal(new Set(removes).size, 4, removes.join(" | "));
  assert.ok(
    removes.slice(0, 2).every((name) => name.startsWith("Remove Explore directions: /pricing")),
  );
  assert.ok(removes.slice(2).every((name) => name.startsWith("Remove Adopt v2 of /pricing")));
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

test("5a (S286): whatever the values, every chip in the row has its own label and Remove name", () => {
  const base: DesignDriftChip = {
    kind: "drift",
    id: "d0",
    appRoot: "web",
    direction: "code",
    token: "colors.primary",
    designValue: "#1a1c1e",
    cssVar: "--color-primary",
    liveValue: "#1b1c1e",
    designMdPath: "web/DESIGN.md",
  };
  // A known collision first: two suffixes that render alike once joined with " · ".
  const known = [
    { ...base, id: "k1", liveValue: "a · DESIGN.md b", designValue: "c" },
    { ...base, id: "k2", liveValue: "a", designValue: "b · DESIGN.md c" },
  ];
  const cases: DesignDriftChip[][] = [known];
  for (let seed = 1; seed <= 40; seed += 1) {
    const { next, pick, text } = adversarial(seed);
    cases.push(
      Array.from({ length: 2 + Math.floor(next() * 5) }, (_, index) => ({
        ...base,
        id: `s${seed}-${index}`,
        direction: pick(["code", "design-md"] as const),
        token: pick(["colors.primary", "colors.primary · app a"]),
        cssVar: pick(["--color-primary", text()]),
        liveValue: text(),
        designValue: text(),
        appRoot: pick(["web", text()]),
      })),
    );
  }
  for (const [index, chips] of cases.entries()) {
    for (const entry of chips) act(() => void addDesignElementChip(CHAT, "ws", entry));
    render(<Row onFocusComposer={() => {}} />);
    const list = screen.getByRole("list", { name: "Design elements for Aiden" });
    const removes = within(list)
      .getAllByRole("button")
      .map((button) => button.getAttribute("aria-label") ?? "");
    const labels = within(list)
      .getAllByRole("listitem")
      .map((item) => item.querySelector("span.truncate")?.textContent ?? "");
    for (const [what, names] of [
      ["Remove", removes],
      ["label", labels],
    ] as const) {
      const twice = names.filter((name, at) => names.indexOf(name) !== at);
      assert.deepEqual(twice, [], `case ${index} ${what}: ${twice.join(" | ")}`);
    }
    cleanup();
    clearDesignElementChips(CHAT);
  }
});

test("6a (S398): renders a kind='components' chip with its accessible label and remove button", () => {
  addDesignElementChip(CHAT, "ws", { kind: "components", id: "comp-1", appRoot: "apps/web" });
  render(<Row onFocusComposer={() => {}} />);
  const list = screen.getByRole("list", { name: "Design elements for Aiden" });
  const item = within(list).getByRole("listitem");
  assert.equal(item.getAttribute("data-chip-kind"), "components");
  assert.match(item.textContent ?? "", /Component cards/i);
  assert.ok(within(item).getByRole("button", { name: /^Remove /u }));
});

test("H8: renders kind='handoff' chips with semantic Ready, Needs review, and Draft surfaces and escaped titles", () => {
  act(() => {
    addDesignElementChip(CHAT, "ws", {
      kind: "handoff",
      id: "h-ready",
      frameId: "f1",
      frameTitle: "Pricing",
      frameKind: "app",
      appRoot: "web",
      route: "/pricing",
      look: "light",
      readyState: "ready",
    });
    addDesignElementChip(CHAT, "ws", {
      kind: "handoff",
      id: "h-stale",
      frameId: "f2",
      frameTitle: "<img src=x onerror=alert(1)>",
      frameKind: "component",
      appRoot: "web",
      componentFile: "src/Button.canvas.tsx",
      exportName: "Primary",
      look: "light",
      readyState: "stale",
      staleReasons: ["code-saved"],
    });
    addDesignElementChip(CHAT, "ws", {
      kind: "handoff",
      id: "h-draft",
      frameId: "f3",
      frameTitle: "Landing",
      frameKind: "file",
      file: "design/landing.html",
      look: "light",
      readyState: "draft",
    });
  });
  const { container } = render(<Row onFocusComposer={() => {}} />);
  assert.equal(container.querySelector("img"), null);
  const items = within(
    screen.getByRole("list", { name: "Design elements for Aiden" }),
  ).getAllByRole("listitem");
  assert.equal(items.length, 3);
  assert.equal(items[0]!.getAttribute("data-chip-kind"), "handoff");
  assert.ok(items[0]!.className.includes("bg-status-green-surface"));
  assert.ok(items[1]!.className.includes("bg-status-warning-surface"));
  assert.ok(items[2]!.className.includes("bg-status-accent-surface"));
  assert.ok(within(items[0]!).getByText("Implement & PR: /pricing"));
});
