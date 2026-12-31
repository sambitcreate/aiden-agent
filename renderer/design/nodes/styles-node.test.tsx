// The Styles frame on the canvas (design mode v2 Phase 5b, S236, S239, S242):
// what it draws from a DESIGN.md reply, the missing state with the running
// app's CSS variables, entering and leaving, and the token and draft chips
// its items add. The frame is drawn for real; the read, the font measurer
// and the page's variables are fakes.

// Installs happy-dom and the fake IPC bridge; must stay the first import.
import { installBotTestIpc } from "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { ReactFlowProvider, type NodeProps } from "@xyflow/react";
import { AppCapabilitiesProvider, DISABLED_APP_CAPABILITIES } from "../../lib/app-capabilities";
import type { DesignSystemReply } from "../../lib/ipc";
import type { DesignFrame } from "../../shared/design-canvas/schema";
import type { DesignNode } from "../canvas-adapter-core";
import { clearDesignElementChips, peekDesignElementChips } from "../element-chip-store";
import { deliverFrameEvent } from "../frame-probe";
import type { DesignSystemRead } from "../styles-frame-data";
import { DesignNodeContext, type DesignNodeContextValue } from "./design-node-context";
import { StylesFrame, StylesNode, firstLiveAppFrame, type StylesFrameProps } from "./styles-node";

afterEach(() => {
  cleanup();
  clearDesignElementChips("chat-1");
});

const noop = () => undefined;

function stylesFrame(overrides: Partial<DesignFrame> = {}): DesignFrame {
  return {
    id: "styles-1",
    kind: "styles",
    title: "Web",
    appRoot: "web",
    x: 0,
    y: 0,
    w: 960,
    h: 720,
    pageId: "page-1",
    createdBy: "person",
    ...overrides,
  } as DesignFrame;
}

type Reply = Extract<DesignSystemReply, { status: string }>;

function okReply(over: Partial<Reply> = {}): Reply {
  return {
    status: "ok",
    appRoot: "web",
    path: "web/DESIGN.md",
    hash: "h1",
    summary: { errors: 2, warnings: 1, infos: 0 },
    tokens: [
      { path: "colors.primary", kind: "color", value: "#1A1C1E" },
      { path: "colors.overlay", kind: "color", value: "#11223380" },
      { path: "colors.light.surface", kind: "color", value: "#ffffff" },
      { path: "colors.dark.surface", kind: "color", value: "#000000" },
      {
        path: "typography.body",
        kind: "typography",
        value: "16px Inter",
        parts: { fontFamily: "Inter", fontSize: "16px", fontWeight: "400", lineHeight: "1.5" },
      },
      {
        path: "typography.mono",
        kind: "typography",
        value: "14px Fancy",
        parts: { fontFamily: "Fancy Grotesk", fontSize: "14px" },
      },
      {
        path: "typography.evil",
        kind: "typography",
        value: "12px x",
        parts: { fontFamily: "x; color: red", fontSize: "12px" },
      },
      { path: "typography.plain", kind: "typography", value: "18px", parts: { fontSize: "18px" } },
      { path: "rounded.md", kind: "dimension", value: "0.5rem" },
      { path: "spacing.lg", kind: "dimension", value: "24px" },
    ],
    components: [
      {
        name: "button-primary",
        properties: [
          { name: "backgroundColor", kind: "color", value: "#1A1C1E" },
          { name: "textColor", kind: "unresolved", value: "{colors.missing}" },
        ],
      },
    ],
    prose: {
      overview: [{ type: "p", text: "Calm and <script>alert(1)</script> quiet." }],
      dosAndDonts: [{ type: "li", text: "Do keep contrast high." }],
    },
    findings: [
      {
        severity: "error",
        rule: "broken-ref",
        path: "components.button-primary.textColor",
        message: "Reference {colors.missing} not found.",
      },
      { severity: "warning", rule: "contrast", message: "Low contrast." },
    ],
    ...over,
  };
}

const ready = (reply: Reply): DesignSystemRead => ({ status: "ready", reply });

/** "Inter" and the generics are installed; every other family falls back. */
const measure = (font: string) => (font.includes('"Inter"') ? 101 : 100);

function Frame(props: Partial<StylesFrameProps>) {
  return (
    <AppCapabilitiesProvider
      capabilities={{ ...DISABLED_APP_CAPABILITIES, designMode: true, designLive: true }}
    >
      <StylesFrame
        frame={stylesFrame()}
        chatId="chat-1"
        workspaceId="workspace-1"
        selected={false}
        entered={false}
        zoomedOut={false}
        read={ready(okReply())}
        watchFailed={false}
        liveFrame={null}
        onEnter={noop}
        onLeave={noop}
        onRemove={noop}
        measure={measure}
        {...props}
      />
    </AppCapabilitiesProvider>
  );
}

const region = () => screen.getByRole("region", { name: "Styles for Web" });

test("an ok reply draws the sections in order with headings, and an empty class is one line", () => {
  render(
    <Frame
      read={ready(
        okReply({
          tokens: [{ path: "colors.primary", kind: "color", value: "#1A1C1E" }],
          components: [],
          prose: {},
          findings: [],
        }),
      )}
    />,
  );
  const headings = within(region())
    .getAllByRole("heading", { level: 3 })
    .map((heading) => heading.textContent);
  assert.deepEqual(headings, [
    "Colors",
    "Typography",
    "Rounded",
    "Spacing",
    "Components",
    "Guidance",
    "Findings",
  ]);
  assert.ok(screen.getByText("No spacing tokens in DESIGN.md."));
  assert.ok(screen.getByText("No typography tokens in DESIGN.md."));
  assert.ok(screen.getByText("No findings."));
});

test("the header shows the DESIGN.md path and the lint counts in words", () => {
  render(<Frame />);
  const header = screen.getByRole("group", { name: "Web" });
  assert.match(header.textContent ?? "", /web\/DESIGN\.md/u);
  assert.match(header.textContent ?? "", /2 errors, 1 warning/u);
});

test("light and dark colours sit side by side under Light and Dark", () => {
  render(<Frame entered />);
  const light = screen.getByRole("button", { name: "Change colors.light.surface, #ffffff" });
  const dark = screen.getByRole("button", { name: "Change colors.dark.surface, #000000" });
  const row = light.closest("[data-scheme-row]");
  assert.ok(row, "the pair is one row");
  assert.equal(row.contains(dark), true, "dark sits beside light");
  assert.ok(screen.getByText("Light"));
  assert.ok(screen.getByText("Dark"));
});

test("a type level is set in its family, size, weight and line height; an uninstalled family says Not installed here; a refused family says Can't show this font family and the row has no font-family style", () => {
  render(<Frame />);
  const samples = Array.from(document.querySelectorAll<HTMLElement>("[data-type-sample]"));
  const body = samples.find((sample) =>
    sample.closest("[data-type-level]")?.textContent?.includes("typography.body"),
  )!;
  const style = getComputedStyle(body);
  // happy-dom drops the quotes the frame writes; the family is the file's, and nothing else.
  assert.match(style.fontFamily, /^"?Inter"?$/u);
  assert.equal(style.fontSize, "16px");
  assert.equal(style.fontWeight, "400");
  assert.equal(style.lineHeight, "24px");
  const level = (token: string) =>
    samples
      .find((sample) => sample.closest("[data-type-level]")?.textContent?.includes(token))!
      .closest<HTMLElement>("[data-type-level]")!;
  assert.match(level("typography.mono").textContent ?? "", /Not installed here/u);
  assert.doesNotMatch(level("typography.body").textContent ?? "", /Not installed here/u);
  const evil = level("typography.evil");
  assert.match(evil.textContent ?? "", /Can't show this font family/u);
  assert.equal(
    evil.querySelector<HTMLElement>("[data-type-sample]")!.style.fontFamily,
    "",
    "a refused family is never set",
  );
  const plain = level("typography.plain");
  assert.doesNotMatch(
    plain.textContent ?? "",
    /Not installed here|Can't show/u,
    "a level with no family says nothing about fonts",
  );
});

// The checker and the borderless swatch are drawn by renderer/styles.css, which happy-dom doesn't load;
// design-live-styles.spec.ts checks their computed style in the real window.
test("a colour with alpha says so in its name; an opaque one doesn't", () => {
  render(<Frame entered />);
  assert.ok(screen.getByRole("button", { name: "Change colors.overlay, #11223380, with alpha" }));
  assert.ok(screen.getByRole("button", { name: "Change colors.primary, #1a1c1e" }));
});

test("prose renders as text: a <script> in it is visible text and no element", () => {
  render(<Frame />);
  assert.ok(screen.getByText("Calm and <script>alert(1)</script> quiet."));
  assert.equal(region().querySelector("script"), null);
  assert.ok(screen.getByRole("heading", { name: "Overview" }));
  assert.ok(screen.getByRole("heading", { name: "Do's and Don'ts" }));
});

test("findings show severity in words", () => {
  render(<Frame />);
  const findings = screen.getByRole("heading", { name: "Findings" }).closest("section")!;
  assert.match(findings.textContent ?? "", /Error/u);
  assert.match(findings.textContent ?? "", /Warning/u);
  assert.match(findings.textContent ?? "", /broken-ref/u);
  assert.match(findings.textContent ?? "", /Reference \{colors\.missing\} not found\./u);
});

test("a too-large status shows its status words and no tokens", () => {
  render(
    <Frame
      entered
      read={ready({ status: "too-large", appRoot: "web", path: "web/DESIGN.md", findings: [] })}
    />,
  );
  assert.ok(screen.getByText("This DESIGN.md is over 64 KiB, so it isn't checked."));
  assert.equal(screen.queryByRole("heading", { name: "Colors" }), null);
  assert.equal(screen.queryAllByRole("button", { name: /^Change / }).length, 0);
});

test("a status this build doesn't know shows the fallback words", () => {
  render(<Frame read={ready({ status: "from-the-future", appRoot: "web" })} />);
  assert.ok(screen.getByText("This DESIGN.md can't be shown right now."));
});

const missingReply = (): Reply => ({ status: "missing", appRoot: "web", target: "web/DESIGN.md" });

test("missing with a live frame of the app root shows its variables, --spacing as unit and --font-sans as text, and the frame's title from the document", async () => {
  const asked: string[] = [];
  render(
    <Frame
      read={ready(missingReply())}
      liveFrame={{ frameId: "app-1", title: "Pricing" }}
      readVars={async (frameId) => {
        asked.push(frameId);
        return {
          vars: [
            { name: "--color-primary", value: "#1a1c1e" },
            { name: "--spacing", value: "0.25rem" },
            { name: "--font-sans", value: "Inter, sans-serif" },
            { name: "--whatever", value: "calc(1px + 2px)" },
          ],
          rootFontSize: 16,
        };
      }}
    />,
  );
  assert.ok(screen.getByText("From the running app's CSS variables (Pricing)"));
  await waitFor(() => assert.ok(screen.getByText("--font-sans: Inter")));
  assert.deepEqual(asked, ["app-1"]);
  assert.ok(screen.getByText("#1a1c1e"));
  assert.ok(screen.getByText("unit"));
  assert.ok(screen.getByText("4px"));
  assert.ok(screen.getByText("and 1 other variable"));
});

test("with two live frames of that root, the higher one on the page is used", () => {
  const app = (
    id: string,
    x: number,
    y: number,
    title: string,
    overrides: Partial<DesignFrame> = {},
  ): DesignFrame =>
    ({
      id,
      kind: "app",
      title,
      x,
      y,
      w: 400,
      h: 300,
      appRoot: "web",
      route: "/",
      pageId: "page-1",
      createdBy: "aiden",
      ...overrides,
    }) as DesignFrame;
  const frames = [
    app("low", 0, 500, "Low"),
    app("high", 600, 100, "High"),
    app("other-root", 0, 0, "Admin", { appRoot: "admin" }),
    app("not-live", 0, 50, "Asleep"),
    app("other-page", 0, 0, "Elsewhere", { pageId: "page-2" }),
  ];
  const live = new Set(["low", "high", "other-root", "other-page"]);
  assert.deepEqual(firstLiveAppFrame(frames, "page-1", live, "web"), {
    frameId: "high",
    title: "High",
  });
  assert.equal(firstLiveAppFrame(frames, "page-1", new Set(), "web"), null);
});

test("missing with no live frame says to start the app", () => {
  render(<Frame read={ready(missingReply())} />);
  assert.ok(screen.getByText("Start the app and show one of its pages to see its CSS variables."));
});

test("Draft DESIGN.md shows only for missing", () => {
  render(<Frame entered read={ready(missingReply())} />);
  assert.ok(screen.getByRole("button", { name: "Draft DESIGN.md" }));
  cleanup();
  render(<Frame entered />);
  assert.equal(screen.queryByRole("button", { name: "Draft DESIGN.md" }), null);
});

test("not entered: items don't take the pointer and a double-click enters; entered: the wheel scrolls the body and items are buttons", () => {
  const entered: string[] = [];
  const { rerender } = render(<Frame onEnter={() => entered.push("in")} />);
  assert.equal(
    getComputedStyle(region()).pointerEvents,
    "none",
    "a click passes to the frame, which selects it",
  );
  assert.equal(
    screen.queryAllByRole("button", { name: /^Change / }).length,
    0,
    "items aren't buttons yet",
  );
  assert.ok(screen.getByText("colors.primary"), "but they're still drawn");
  fireEvent.doubleClick(region());
  assert.deepEqual(entered, ["in"]);

  rerender(<Frame entered />);
  assert.notEqual(getComputedStyle(region()).pointerEvents, "none");
  assert.equal(getComputedStyle(region()).overflowY, "auto", "the body scrolls");
  // xyflow's contract: a `nowheel` element's wheel isn't the canvas's zoom.
  assert.equal(region().classList.contains("nowheel"), true);
  assert.ok(screen.getAllByRole("button", { name: /^Change / }).length > 0);
});

test("entering moves focus to the first section's item", async () => {
  const { rerender } = render(<Frame />);
  rerender(<Frame entered />);
  await waitFor(() =>
    assert.equal(
      document.activeElement,
      screen.getByRole("button", { name: "Change colors.primary, #1a1c1e" }),
    ),
  );
});

test("below 25 % zoom only the header and section counts are drawn", () => {
  render(<Frame zoomedOut />);
  assert.equal(screen.queryByText("colors.primary"), null);
  assert.ok(screen.getByText("Colors"));
  assert.match(region().textContent ?? "", /Colors\s*4/u);
  assert.match(region().textContent ?? "", /Typography\s*4/u);
  assert.match(region().textContent ?? "", /Findings\s*2/u);
});

test("the region is labelled Styles for <app>, and every item has a full accessible name", () => {
  render(<Frame entered />);
  const names = screen
    .getAllByRole("button", { name: /^Change / })
    .map((button) => button.getAttribute("aria-label"));
  for (const expected of [
    "Change colors.primary, #1a1c1e",
    "Change typography.body, 16px Inter",
    "Change typography.mono, 14px Fancy, Not installed here",
    "Change typography.evil, 12px x, Can't show this font family",
    "Change rounded.md, 0.5rem",
    "Change spacing.lg, 24px",
    "Change components.button-primary.backgroundColor, #1A1C1E",
    "Change components.button-primary.textColor, {colors.missing}, not found",
  ]) {
    assert.equal(names.includes(expected), true, `${expected} is named in full`);
  }
});

test("a watch failure shows the reopen line", () => {
  render(<Frame watchFailed />);
  assert.ok(screen.getByText("Changes to DESIGN.md show when you reopen this canvas."));
  cleanup();
  render(<Frame />);
  assert.equal(screen.queryByText("Changes to DESIGN.md show when you reopen this canvas."), null);
});

test("Esc on a focused item leaves the frame and puts focus on the frame's node", () => {
  const left: string[] = [];
  render(
    // Stands in for xyflow's node wrapper, which takes focus.
    <div className="react-flow__node" data-id="styles-1" tabIndex={0}>
      <Frame entered onLeave={() => left.push("out")} />
    </div>,
  );
  const item = screen.getByRole("button", { name: "Change colors.primary, #1a1c1e" });
  act(() => item.focus());
  let reachedOutside = false;
  document.addEventListener("keydown", () => (reachedOutside = true), { once: true });
  fireEvent.keyDown(item, { key: "Escape", code: "Escape" });
  assert.deepEqual(left, ["out"]);
  assert.equal(document.activeElement, document.querySelector('[data-id="styles-1"]'));
  assert.equal(reachedOutside, false, "the canvas doesn't also see this Esc");
});

// ── Chips (S242) ──

const chips = () => peekDesignElementChips("chat-1")?.chips ?? [];

test("Enter on a swatch adds Change colors.primary and sends no pointUsed", () => {
  const calls = installBotTestIpc({});
  render(<Frame entered />);
  const swatch = screen.getByRole("button", { name: "Change colors.primary, #1a1c1e" });
  act(() => swatch.focus());
  // A button's Enter is its click.
  fireEvent.click(swatch);
  assert.deepEqual(
    chips().map((chip) => ({ ...chip, id: "" })),
    [
      {
        kind: "token",
        id: "",
        appRoot: "web",
        token: "colors.primary",
        value: "#1a1c1e",
        designMdPath: "web/DESIGN.md",
      },
    ],
  );
  assert.ok(screen.getByText("Added Change colors.primary to your message"));
  fireEvent.click(swatch);
  assert.equal(chips().length, 1, "a second press is already");
  assert.ok(screen.getByText("Already in your message"));
  assert.equal(
    calls.some((call) => call.channel === "designCanvas:pointUsed"),
    false,
  );
});

test("a component property adds components.button-primary.backgroundColor", () => {
  installBotTestIpc({});
  render(<Frame entered />);
  fireEvent.click(
    screen.getByRole("button", {
      name: "Change components.button-primary.backgroundColor, #1A1C1E",
    }),
  );
  const [chip] = chips();
  assert.equal(chip?.kind, "token");
  assert.equal(
    chip?.kind === "token" ? chip.token : null,
    "components.button-primary.backgroundColor",
  );
  assert.equal(chip?.kind === "token" ? chip.value : null, "#1A1C1E");
});

test("arrow keys move within a section and Tab moves between sections", () => {
  render(<Frame entered />);
  const colours = screen.getByRole("heading", { name: "Colors" }).closest("section")!;
  const items = within(colours).getAllByRole("button");
  assert.deepEqual(
    items.map((item) => item.tabIndex),
    items.map((_item, index) => (index === 0 ? 0 : -1)),
    "one tab stop per section",
  );
  act(() => items[0]!.focus());
  fireEvent.keyDown(items[0]!, { key: "ArrowRight", code: "ArrowRight" });
  assert.equal(document.activeElement, items[1]);
  assert.equal(items[1]!.tabIndex, 0, "the stop follows focus");
  assert.equal(items[0]!.tabIndex, -1);
  fireEvent.keyDown(items[1]!, { key: "End", code: "End" });
  assert.equal(document.activeElement, items[items.length - 1]);
  fireEvent.keyDown(items[items.length - 1]!, { key: "ArrowDown", code: "ArrowDown" });
  assert.equal(document.activeElement, items[items.length - 1], "the last stays put");
  fireEvent.keyDown(items[items.length - 1]!, { key: "Home", code: "Home" });
  assert.equal(document.activeElement, items[0]);
  // Every other section has its own single stop, which Tab reaches next.
  const typography = screen.getByRole("heading", { name: "Typography" }).closest("section")!;
  const stops = within(typography)
    .getAllByRole("button")
    .filter((button) => button.tabIndex === 0);
  assert.equal(stops.length, 1);
});

test("Draft DESIGN.md adds a draft chip with main's target, leaves the frame and focuses the composer region", () => {
  installBotTestIpc({});
  const left: string[] = [];
  render(
    <>
      <div data-focus-region="composer">
        <textarea aria-label="Message" />
      </div>
      <Frame
        entered
        read={ready({ status: "missing", appRoot: "web", target: "docs/DESIGN.md" })}
        onLeave={() => left.push("out")}
      />
    </>,
  );
  fireEvent.click(screen.getByRole("button", { name: "Draft DESIGN.md" }));
  assert.deepEqual(
    chips().map((chip) => ({ ...chip, id: "" })),
    [{ kind: "draft", id: "", appRoot: "web", target: "docs/DESIGN.md" }],
  );
  assert.deepEqual(left, ["out"]);
  assert.equal(document.activeElement, screen.getByRole("textbox", { name: "Message" }));
  assert.equal(peekDesignElementChips("chat-1")?.chips.length, 1, "nothing was sent");
});

test("not entered, Draft DESIGN.md is drawn but is no button, so nothing can press it; entering makes it the frame's first stop", async () => {
  installBotTestIpc({});
  const { rerender } = render(<Frame read={ready(missingReply())} />);
  assert.ok(within(region()).getByText("Draft DESIGN.md"), "it's still drawn");
  assert.equal(
    within(region()).queryAllByRole("button").length,
    0,
    "nothing in the frame is a button yet",
  );
  assert.equal(region().querySelectorAll("button").length, 0, "no button element at all");
  rerender(<Frame entered read={ready(missingReply())} />);
  await waitFor(() =>
    assert.equal(document.activeElement, screen.getByRole("button", { name: "Draft DESIGN.md" })),
  );
});

test("a running page with no CSS variables says so", async () => {
  render(
    <Frame
      read={ready(missingReply())}
      liveFrame={{ frameId: "app-1", title: "/" }}
      readVars={async () => ({ vars: [], rootFontSize: 16 })}
    />,
  );
  assert.ok(await screen.findByText("No CSS variables on this page."));
});

test("a page whose variables arrive after it's ready (a lazily loaded stylesheet) is read again at 1 s and 3 s, and a page with variables isn't", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const flush = () =>
    act(async () => {
      for (let turn = 0; turn < 5; turn += 1) await Promise.resolve();
    });
  let asked = 0;
  let answer: { vars: { name: string; value: string }[]; rootFontSize: number } = {
    vars: [],
    rootFontSize: 16,
  };
  const readVars = async () => {
    asked += 1;
    return answer;
  };
  render(
    <Frame
      read={ready(missingReply())}
      liveFrame={{ frameId: "app-1", title: "/tokens" }}
      readVars={readVars}
    />,
  );
  await flush();
  assert.equal(asked, 1);
  assert.ok(screen.getByText("No CSS variables on this page."));
  // The stylesheet lands after the first read; no frame event says so.
  answer = { vars: [{ name: "--color-primary", value: "#1b1c1e" }], rootFontSize: 16 };
  act(() => t.mock.timers.tick(999));
  await flush();
  assert.equal(asked, 1, "not before 1 s");
  act(() => t.mock.timers.tick(1));
  await flush();
  assert.equal(asked, 2);
  assert.ok(screen.getByText("--color-primary"));
  // Variables found: nothing more is read.
  act(() => t.mock.timers.tick(10_000));
  await flush();
  assert.equal(asked, 2);
});

test("the page's variables: a stopped app's are never shown again when it restarts, and the frame's Light/Dark switch reads them again", async () => {
  const answers: Array<
    (value: { vars: { name: string; value: string }[]; rootFontSize: number }) => void
  > = [];
  let asked = 0;
  const readVars = (_frameId: string) => {
    asked += 1;
    return new Promise<{ vars: { name: string; value: string }[]; rootFontSize: number } | null>(
      (resolve) => answers.push(resolve),
    );
  };
  const props = { read: ready(missingReply()), readVars } as const;
  const one = (value: string) => ({ vars: [{ name: "--color-primary", value }], rootFontSize: 16 });
  const { rerender } = render(<Frame {...props} liveFrame={{ frameId: "app-1", title: "/" }} />);
  await waitFor(() => assert.equal(answers.length, 1));
  await act(async () => answers[0]!(one("#111111")));
  assert.ok(await screen.findByText("#111111"));

  // The app stops, then starts again: the old run's values aren't shown while the new page answers.
  rerender(<Frame {...props} liveFrame={null} />);
  assert.ok(screen.getByText("Start the app and show one of its pages to see its CSS variables."));
  rerender(<Frame {...props} liveFrame={{ frameId: "app-1", title: "/" }} />);
  // Compared as a boolean: a failing assert would otherwise print the whole element.
  assert.equal(screen.queryByText("#111111") === null, true, "the stopped run's values are gone");
  await waitFor(() => assert.equal(answers.length, 2));
  await act(async () => answers[1]!(one("#222222")));
  assert.ok(await screen.findByText("#222222"));

  // The frame's Dark switch: the page answers again in its new scheme.
  act(() => deliverFrameEvent("app-1", { type: "scheme", dark: true }));
  await waitFor(() => assert.equal(asked, 3));
  await act(async () => answers[2]!(one("#f5f5f5")));
  assert.ok(await screen.findByText("#f5f5f5"));
});

test("a valid long font stack whose first family is installed isn't marked Not installed here", () => {
  // Eight families in 187 characters: under the 200 a DESIGN.md may use, though quoted it's over 200.
  const rest = Array.from(
    { length: 7 },
    (_unused, index) => `Fallback Family ${String(index).padStart(9, "0")}`,
  );
  const family = ["Inter", ...rest].join(",");
  assert.ok(family.length <= 200);
  const reply = okReply({
    tokens: [
      {
        path: "typography.long",
        kind: "typography",
        value: "16px Inter",
        parts: { fontFamily: family, fontSize: "16px" },
      },
    ],
    components: [],
    findings: [],
  });
  render(<Frame entered read={ready(reply)} />);
  assert.ok(screen.getByRole("button", { name: "Change typography.long, 16px Inter" }));
});

test("a missing reply with no target from main offers no Draft", () => {
  render(<Frame entered read={ready({ status: "missing", appRoot: "web" })} />);
  assert.equal(screen.queryByRole("button", { name: "Draft DESIGN.md" }), null);
});

// ── The node, with the canvas's context ──

function nodeContext(overrides: Partial<DesignNodeContextValue> = {}): DesignNodeContextValue {
  return {
    chatId: "chat-1",
    workspaceId: "workspace-1",
    grant: null,
    live: new Set(),
    visible: true,
    entered: null,
    versionOf: () => 0,
    frameVersionOf: () => 0,
    autoFocusId: null,
    enter: noop,
    leave: noop,
    openInBrowser: noop,
    markMissing: noop,
    remove: noop,
    update: noop,
    openFullWindow: noop,
    download: noop,
    comment: noop,
    moveEnd: noop,
    editing: null,
    edit: noop,
    autoFocusDone: noop,
    pageEditing: null,
    onPageEdit: noop,
    pageEditCommand: noop,
    pageEditFinish: noop,
    pageEditComment: noop,
    renaming: null,
    rename: noop,
    resizeStart: noop,
    activeResize: null,
    setViewport: noop,
    addAppView: noop,
    duplicateAppPage: noop,
    trashAppPage: noop,
    trashing: new Set(),
    flushCanvas: async () => true,
    stylesWatchFailed: () => false,
    firstLiveAppFrame: () => null,
    ...overrides,
  };
}

function NodeHarness({
  context,
  designLive = true,
}: {
  context: DesignNodeContextValue;
  designLive?: boolean;
}) {
  const frame = stylesFrame();
  const props = {
    id: frame.id,
    data: { frame },
    selected: false,
    type: "styles",
  } as unknown as NodeProps<DesignNode>;
  return (
    <AppCapabilitiesProvider
      capabilities={{ ...DISABLED_APP_CAPABILITIES, designMode: true, designLive }}
    >
      <ReactFlowProvider>
        <DesignNodeContext.Provider value={context}>
          <StylesNode {...props} />
        </DesignNodeContext.Provider>
      </ReactFlowProvider>
    </AppCapabilitiesProvider>
  );
}

test("the node reads its app root's DESIGN.md through main and shows the watch failure the canvas reports", async () => {
  const calls = installBotTestIpc({ "designCanvas:designSystem": () => okReply() });
  render(<NodeHarness context={nodeContext({ stylesWatchFailed: (root) => root === "web" })} />);
  await waitFor(() => assert.ok(screen.getByText("colors.primary")));
  const asked = calls
    .filter((call) => call.channel === "designCanvas:designSystem")
    .map((call) => call.args[0]);
  assert.deepEqual(asked, [{ chatId: "chat-1", appRoot: "web" }]);
  assert.ok(screen.getByText("Changes to DESIGN.md show when you reopen this canvas."));
});

test("the node's More menu offers Remove from canvas only", async () => {
  installBotTestIpc({ "designCanvas:designSystem": () => okReply() });
  const removed: string[] = [];
  render(<NodeHarness context={nodeContext({ remove: (id) => removed.push(id) })} />);
  const more = screen.getByRole("button", { name: "More actions for Web" });
  fireEvent.pointerDown(more, { button: 0, ctrlKey: false, pointerType: "mouse" });
  const items = await screen.findAllByRole("menuitem");
  assert.deepEqual(
    items.map((item) => item.textContent),
    ["Remove from canvas"],
  );
  fireEvent.click(items[0]!);
  assert.deepEqual(removed, ["styles-1"]);
});

test("flag off: the node asks nothing", async () => {
  const calls = installBotTestIpc({ "designCanvas:designSystem": () => okReply() });
  render(<NodeHarness context={nodeContext()} designLive={false} />);
  await act(async () => new Promise((resolve) => setTimeout(resolve, 10)));
  assert.equal(
    calls.some((call) => call.channel === "designCanvas:designSystem"),
    false,
  );
});

// ── 6b (S427-S430): DESIGN.md component links ──

const sampleRefs = [
  {
    file: "src/components/Button.canvas.tsx",
    exportName: "Primary",
    componentName: "button-primary",
    status: "ok" as const,
  },
  {
    file: "src/components/Missing.canvas.tsx",
    componentName: "Missing",
    status: "missing" as const,
  },
  {
    file: "src/components/Secret.canvas.tsx",
    componentName: "Secret",
    status: "unreadable" as const,
  },
  { file: "src/components/Card.canvas.tsx", componentName: "Card", status: "ok" as const },
];

test("6b (S427/n4): unentered Styles frame draws component ref statuses without interactive buttons", () => {
  render(<Frame read={ready(okReply({ componentRefs: sampleRefs }))} />);
  assert.ok(screen.getByText("src/components/Button.canvas.tsx#Primary"));
  assert.ok(screen.getByText("File not found"));
  assert.ok(screen.getByText("Can't read file"));
  assert.ok(screen.getByText("src/components/Card.canvas.tsx"));
  assert.equal(
    within(region()).queryAllByRole("button").length,
    0,
    "unentered frame has no buttons",
  );
});

test("6b (S428/m3): entered Components section shares one roving Tab stop across ref buttons and token properties", () => {
  const cardIds = new Map<string, string[]>([
    ["src/components/Card.canvas.tsx#", ["card-existing"]],
  ]);
  render(
    <Frame
      entered
      read={ready(okReply({ componentRefs: sampleRefs }))}
      componentCards={{
        frameIds: (file, exportName) => cardIds.get(`${file}#${exportName ?? ""}`) ?? [],
        activate: async () => {},
      }}
    />,
  );
  const section = screen.getByRole("heading", { name: "Components" }).closest("section")!;
  const items = within(section).getAllByRole("button");
  // Order: matched ref Button.canvas.tsx#Primary -> 2 YAML properties -> unmatched ref Card.canvas.tsx
  assert.equal(items.length, 4);
  assert.equal(
    items[0]!.getAttribute("aria-label"),
    "Show cards for src/components/Button.canvas.tsx#Primary",
  );
  assert.equal(
    items[3]!.getAttribute("aria-label"),
    "Focus cards for Card (src/components/Card.canvas.tsx)",
  );
  assert.deepEqual(
    items.map((el) => el.tabIndex),
    [0, -1, -1, -1],
    "single Tab stop for the entire Components section",
  );
  act(() => items[0]!.focus());
  fireEvent.keyDown(items[0]!, { key: "ArrowDown", code: "ArrowDown" });
  assert.equal(document.activeElement, items[1]);
  fireEvent.keyDown(items[1]!, { key: "End", code: "End" });
  assert.equal(document.activeElement, items[3]);
  assert.equal(items[3]!.tabIndex, 0);
});

test("6b (m4/M6/M2/m5/S319): clicking Show cards moves focus to the frame node, keeps Tab stop while in flight, announces busy click, traps non-cmd keys, and refreshes on enter and settle", async () => {
  let resolveActivate!: () => void;
  const activations: Array<[string, string | undefined]> = [];
  const left: string[] = [];
  let refreshes = 0;

  const wrap = (entered: boolean) => (
    <div className="react-flow__node" data-id="styles-1" tabIndex={0}>
      <Frame
        entered={entered}
        read={ready(okReply({ componentRefs: sampleRefs }))}
        onLeave={() => left.push("leave")}
        onRefreshRead={() => {
          refreshes += 1;
        }}
        componentCards={{
          frameIds: () => [],
          activate: (file, exportName) => {
            activations.push([file, exportName]);
            return new Promise<void>((resolve) => {
              resolveActivate = resolve;
            });
          },
        }}
      />
    </div>
  );

  const { container, rerender } = render(wrap(false));
  assert.equal(refreshes, 0);

  // Entering triggers an immediate refresh read (M6).
  rerender(wrap(true));
  assert.equal(refreshes, 1, "entering Styles frame refreshes DESIGN.md ref statuses");

  const nodeEl = container.querySelector<HTMLElement>(".react-flow__node")!;
  const showBtn = screen.getByRole("button", {
    name: "Show cards for src/components/Button.canvas.tsx#Primary",
  });
  act(() => showBtn.focus());
  assert.equal(document.activeElement, showBtn);

  // S319: non-⌘ keys on a focused ref button never bubble to the canvas.
  let leakedToDocument = false;
  const listener = () => {
    leakedToDocument = true;
  };
  document.addEventListener("keydown", listener);
  fireEvent.keyDown(showBtn, { key: "Backspace", code: "Backspace" });
  document.removeEventListener("keydown", listener);
  assert.equal(
    leakedToDocument,
    false,
    "non-modifier key stays trapped inside entered Styles frame",
  );

  // Click starts activation: focus moves to .react-flow__node before onLeave (M2), aria-disabled keeps Tab stop (m5),
  // and clicking while busy announces through the live region without re-invoking activate.
  fireEvent.click(showBtn);
  assert.deepEqual(activations, [["src/components/Button.canvas.tsx", "Primary"]]);
  assert.deepEqual(left, ["leave"]);
  assert.equal(
    document.activeElement,
    nodeEl,
    "focus moves to the Styles frame node instead of dropping to <body>",
  );
  assert.equal(document.activeElement === document.body, false);
  assert.equal(showBtn.getAttribute("aria-disabled"), "true");
  assert.equal(showBtn.hasAttribute("disabled"), false);
  assert.equal(showBtn.tabIndex, 0, "roving Tab stop stays reachable while aria-disabled");

  fireEvent.click(showBtn);
  assert.equal(activations.length, 1, "double-click while in flight is ignored");
  assert.equal(screen.getByRole("status").textContent?.trim(), "Already adding those cards.");

  await act(async () => {
    resolveActivate();
  });
  await waitFor(() => assert.equal(showBtn.getAttribute("aria-disabled"), null));
  assert.equal(refreshes, 2, "settling activation refreshes DESIGN.md ref statuses");
});

test("6b (n2): zoomed-out SectionCounts includes YAML components plus unmatched componentRefs", () => {
  render(<Frame zoomedOut read={ready(okReply({ componentRefs: sampleRefs }))} />);
  // okReply has 1 YAML component (button-primary, matched by Button.canvas.tsx#Primary) + 3 unmatched refs = 4.
  const row = screen.getByText("Components").closest("li")!;
  assert.equal(within(row).getByText("4").textContent, "4");
});

test("6b (m9): lint-failed DESIGN.md still surfaces componentRefs with interactive Show cards buttons", () => {
  const lintFailed: Reply = {
    status: "parse-error",
    appRoot: "web",
    path: "web/DESIGN.md",
    findings: [{ severity: "error", rule: "yaml", message: "Bad YAML block." }],
    componentRefs: [
      { file: "src/components/Card.canvas.tsx", componentName: "Card", status: "ok" },
    ],
  };
  render(<Frame entered read={ready(lintFailed)} />);
  assert.ok(
    screen.getByRole("button", { name: "Show cards for Card (src/components/Card.canvas.tsx)" }),
  );
  assert.ok(screen.getByText("Bad YAML block."));
});
