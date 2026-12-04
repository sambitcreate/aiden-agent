// Kept measurements on the board (4c, S196–S198, S205, S206): what is drawn,
// the label's popover, and finding the ends again after a reload or hot update.
import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { ReactFlow, ReactFlowProvider } from "@xyflow/react";
import * as React from "react";
import { TooltipProvider } from "../components/ui";
import type { DesignMeasure } from "../shared/design-canvas/measures";
import {
  emptyDesignCanvas,
  type DesignCanvas,
  type DesignFrame,
} from "../shared/design-canvas/schema";
import { hideFrameError, notePageError, resetFrameFeedbackForTests } from "./app-frame-feedback";
import { deliverFrameEvent, deliverFrameReply, registerFrameProbe } from "./frame-probe";
import { KeptMeasures, useKeptMeasureLocator } from "./kept-measures";

afterEach(() => cleanup());

const title = {
  selector: "main > h1",
  tag: "h1",
  text: "Pricing",
  rect: { x: 100, y: 100, w: 400, h: 40 },
};
const card = {
  selector: "main > section",
  tag: "section",
  text: "Pro",
  rect: { x: 100, y: 164, w: 400, h: 300 },
};

function measure(id: string, extra: Partial<DesignMeasure> = {}): DesignMeasure {
  return {
    id,
    from: title,
    to: card,
    relation: "apart",
    gaps: { kind: "apart", horizontal: null, vertical: 24 },
    state: "ok",
    createdAt: "2026-11-29T00:00:00.000Z",
    ...extra,
  };
}

/** A 1280 x 800 app page drawn at scale 0.5: the page area is 640 x 400 below a 36 px header. */
function app(id: string, measures: DesignMeasure[], extra: Partial<DesignFrame> = {}): DesignFrame {
  return {
    id,
    kind: "app",
    title: id,
    x: 0,
    y: 0,
    w: 640,
    h: 436,
    appRoot: ".",
    route: "/pricing",
    viewport: { width: 1280, height: 800 },
    scale: 0.5,
    pageId: "page-1",
    createdBy: "person",
    measures,
    ...extra,
  };
}

const canvas = (...frames: DesignFrame[]): DesignCanvas => ({
  ...emptyDesignCanvas(),
  revision: 1,
  frames,
});

type LayerProps = Partial<React.ComponentProps<typeof KeptMeasures>> & {
  doc: DesignCanvas;
  zoom?: number;
};

function Layer({ zoom = 1, ...props }: LayerProps) {
  return (
    <TooltipProvider>
      <ReactFlowProvider>
        <div style={{ width: 1000, height: 800 }}>
          <ReactFlow nodes={[]} edges={[]} defaultViewport={{ x: 0, y: 0, zoom }} minZoom={0.05}>
            <KeptMeasures
              pageId="page-1"
              entered={null}
              hiddenFor={new Set()}
              hidden={false}
              presenting={false}
              onRemove={() => undefined}
              onClosed={() => undefined}
              {...props}
            />
          </ReactFlow>
        </div>
      </ReactFlowProvider>
    </TooltipProvider>
  );
}

const labels = () => screen.queryAllByRole("button", { name: /^Measurement:/ });
const lines = () => [...document.querySelectorAll<SVGLineElement>(".design-kept-measure-line")];
const ys = () =>
  lines().map((line) => [Number(line.getAttribute("y1")), Number(line.getAttribute("y2"))]);

test("a kept measurement on a frame of the page on screen draws one labelled button per measurement", () => {
  const inside = measure("m2", {
    relation: "inside",
    from: title,
    to: { ...card, rect: { x: 0, y: 0, w: 1280, h: 600 } },
    gaps: { kind: "inside", top: 100, right: 780, bottom: 460, left: 100 },
  });
  render(
    <Layer
      doc={canvas(
        app("a", [measure("m1"), inside]),
        app("elsewhere", [measure("x")], { pageId: "page-2" }),
      )}
    />,
  );
  assert.equal(labels().length, 2);
  assert.equal(lines().length, 1 + 4, "one apart line, four inside lines");
  // 24 page px apart at scale 0.5: from the title's bottom (36 + 140 / 2 = 106) to the card's top (36 + 82 = 118).
  assert.deepEqual(ys()[0], [106, 118]);
});

test("its label names the distance and both ends, and says not found when stale", () => {
  render(
    <Layer
      doc={canvas(
        app("a", [
          measure("m1"),
          measure("m2", { state: "stale", relation: "apart", to: { ...card, selector: "aside" } }),
        ]),
      )}
    />,
  );
  const names = labels().map((label) => label.getAttribute("aria-label"));
  assert.deepEqual(names, [
    'Measurement: 24 px apart vertically, from h1 "Pricing" to section "Pro"',
    'Measurement: 24 px apart vertically, from h1 "Pricing" to section "Pro", not found',
  ]);
  assert.equal(labels()[0]!.textContent, "24 px");
});

test("Enter on a label opens a labelled dialog with the distances; Remove removes it and focus goes back to the canvas", async () => {
  const removed: string[] = [];
  let closed = 0;
  render(
    <Layer
      doc={canvas(app("a", [measure("m1", { state: "stale" })]))}
      onRemove={(frameId, id) => removed.push(`${frameId}:${id}`)}
      onClosed={() => (closed += 1)}
    />,
  );
  const label = labels()[0]!;
  act(() => label.focus());
  fireEvent.click(label);
  const dialog = await screen.findByRole("dialog", { name: "Kept measurement" });
  assert.match(dialog.textContent ?? "", /24 px apart vertically/);
  assert.match(
    dialog.textContent ?? "",
    /Not found on the page now\. These are the last distances seen\./,
  );
  fireEvent.click(within(dialog).getByRole("button", { name: "Remove" }));
  assert.deepEqual(removed, ["a:m1"]);
  assert.equal(closed, 1);
});

test("Delete in the popover removes it", async () => {
  const removed: string[] = [];
  render(
    <Layer doc={canvas(app("a", [measure("m1")]))} onRemove={(_frameId, id) => removed.push(id)} />,
  );
  fireEvent.click(labels()[0]!);
  const dialog = await screen.findByRole("dialog", { name: "Kept measurement" });
  fireEvent.keyDown(within(dialog).getByRole("button", { name: "Remove" }), { key: "Delete" });
  assert.deepEqual(removed, ["m1"]);
});

test("below 25 % zoom, while presenting, on the entered frame, and while Inspect measures that frame, nothing is drawn", () => {
  const doc = canvas(app("a", [measure("m1")]));
  const cases: LayerProps[] = [
    { doc, zoom: 0.2 },
    { doc, presenting: true },
    { doc, hidden: true },
    { doc, entered: "a" },
    { doc, hiddenFor: new Set(["a"]) },
  ];
  for (const props of cases) {
    render(<Layer {...props} />);
    assert.equal(
      labels().length,
      0,
      JSON.stringify({ ...props, doc: undefined, hiddenFor: [...(props.hiddenFor ?? [])] }),
    );
    assert.equal(lines().length, 0);
    cleanup();
  }
  render(<Layer doc={doc} zoom={0.25} />);
  assert.equal(labels().length, 1, "at 25 % it is drawn");
});

test("a frame showing its error card draws none; hiding the card brings them back (4b, D4)", () => {
  resetFrameFeedbackForTests();
  try {
    render(
      <Layer doc={canvas(app("a", [measure("m1")]), app("b", [measure("m2")], { x: 700 }))} />,
    );
    assert.equal(labels().length, 2);
    act(() =>
      notePageError(
        "a",
        { origin: "page", kind: "error", message: "Boom", more: 0 },
        performance.now(),
      ),
    );
    assert.equal(labels().length, 1, "only the other frame's");
    act(() => hideFrameError("a"));
    assert.equal(labels().length, 2, "the person hid the card");
  } finally {
    resetFrameFeedbackForTests();
  }
});

test("segments outside the frame's body are clipped", () => {
  // The card's top is below the page area (800 px tall): the line from the title would leave the frame.
  const far = measure("m1", {
    to: { ...card, rect: { x: 100, y: 900, w: 400, h: 100 } },
    gaps: { kind: "apart", horizontal: null, vertical: 760 },
  });
  render(<Layer doc={canvas(app("a", [far]))} />);
  assert.deepEqual(ys(), [[106, 436]], "cut at the frame's bottom edge");
});

test("on a scrolled app frame, the lines move with the scroll, and a new page puts them back at the top", () => {
  render(<Layer doc={canvas(app("a", [measure("m1")]))} />);
  assert.deepEqual(ys(), [[106, 118]]);
  act(() => deliverFrameEvent("a", { type: "scroll", x: 0, y: 40 }));
  assert.deepEqual(ys(), [[86, 98]], "40 page px at scale 0.5 is 20 canvas units up");
  act(() => deliverFrameEvent("a", { type: "ready", pageKey: "k2" }));
  assert.deepEqual(ys(), [[106, 118]]);
});

test("a measurement popover closes when the canvas is hidden or presenting", async () => {
  const doc = canvas(app("a", [measure("m1")]));
  const view = render(<Layer doc={doc} />);
  fireEvent.click(labels()[0]!);
  await screen.findByRole("dialog", { name: "Kept measurement" });
  view.rerender(<Layer doc={doc} hidden />);
  await waitFor(() =>
    assert.equal(screen.queryByRole("dialog", { name: "Kept measurement" }), null),
  );
  view.rerender(<Layer doc={doc} />);
  assert.equal(
    screen.queryByRole("dialog", { name: "Kept measurement" }),
    null,
    "it doesn't come back by itself",
  );
  fireEvent.click(labels()[0]!);
  await screen.findByRole("dialog", { name: "Kept measurement" });
  view.rerender(<Layer doc={doc} presenting />);
  await waitFor(() =>
    assert.equal(screen.queryByRole("dialog", { name: "Kept measurement" }), null),
  );
});

test("a scroll from before a page switch isn't used once that frame's page went away", () => {
  const doc = canvas(app("a", [measure("m1")]));
  const gone = registerFrameProbe({
    frameId: "a",
    kind: "app",
    pageKey: "k1",
    pagePoint: () => null,
    screenRect: () => null,
    post: () => undefined,
  });
  const view = render(<Layer doc={doc} />);
  act(() => deliverFrameEvent("a", { type: "scroll", x: 0, y: 40 }));
  assert.deepEqual(ys(), [[86, 98]]);
  view.rerender(<Layer doc={doc} pageId="page-2" />);
  assert.equal(lines().length, 0);
  act(() => gone());
  view.rerender(<Layer doc={doc} />);
  assert.deepEqual(ys(), [[106, 118]], "drawn from the top, as the frame's page now is");
});

test("an open measurement popover closes when its measurement stops being drawn, and doesn't reopen when it's back", async () => {
  const doc = canvas(app("a", [measure("m1")]));
  const without = canvas(app("a", []));
  const view = render(<Layer doc={doc} />);
  const dialog = () => screen.queryByRole("dialog", { name: "Kept measurement" });
  const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  for (const [away, why] of [
    [<Layer doc={doc} entered="a" />, "entered"],
    [<Layer doc={doc} hiddenFor={new Set(["a"])} />, "measuring"],
    [<Layer doc={without} />, "removed, then undone"],
  ] as const) {
    fireEvent.click(labels()[0]!);
    await screen.findByRole("dialog", { name: "Kept measurement" });
    view.rerender(away);
    await waitFor(() => assert.equal(dialog(), null, why));
    view.rerender(<Layer doc={doc} />);
    await settle();
    assert.equal(dialog(), null, `${why}: it doesn't come back by itself`);
  }
});

/** Where a label sits on the canvas, from its wrapper's translate. */
const labelAt = (label: Element) => {
  const match = /translate\(([-\d.]+)px, ([-\d.]+)px\)/u.exec(
    (label.closest("[style]") as HTMLElement | null)?.style.transform ?? "",
  );
  return match ? [Number(match[1]), Number(match[2])] : null;
};

test("a measurement with no distance to draw keeps its label: a child that fills its parent and overlapping siblings (S303)", () => {
  // The child is exactly its parent: four zero gaps, so no line has any length.
  const filled = measure("fill", {
    relation: "inside",
    from: title,
    to: { ...card, rect: title.rect },
    gaps: { kind: "inside", top: 0, right: 0, bottom: 0, left: 0 },
  });
  // Overlapping on both axes: apart, but no gap either way.
  const over = measure("over", {
    to: { ...card, rect: { x: 300, y: 110, w: 400, h: 40 } },
    gaps: { kind: "apart", horizontal: null, vertical: null },
  });
  render(<Layer doc={canvas(app("a", [filled, over]))} />);
  assert.equal(lines().length, 0, "nothing to draw a line for");
  const [fillLabel, overLabel] = labels();
  assert.equal(
    fillLabel?.getAttribute("aria-label"),
    'Measurement: inside, 0 px top, 0 px right, 0 px bottom, 0 px left, from h1 "Pricing" to section "Pro"',
  );
  assert.equal(fillLabel?.textContent, "0 px");
  // At the element's middle: page (300, 120) at scale 0.5, below the 36 px header.
  assert.deepEqual(labelAt(fillLabel!), [150, 96]);
  assert.equal(
    overLabel?.getAttribute("aria-label"),
    'Measurement: overlapping, from h1 "Pricing" to section "Pro"',
  );
  assert.equal(overLabel?.textContent, "overlap");
  // At the overlap's middle: page x 300–500, y 110–140.
  assert.deepEqual(labelAt(overLabel!), [200, 98.5]);
  fireEvent.click(overLabel!);
  assert.ok(
    screen.getByRole("dialog", { name: "Kept measurement" }),
    "and its popover, with Remove",
  );
});

test("touching siblings (0 px apart) keep their label where they meet; scrolled out of the frame, it isn't drawn", () => {
  const touching = measure("touch", {
    to: { ...card, rect: { x: 100, y: 140, w: 400, h: 300 } },
    gaps: { kind: "apart", horizontal: null, vertical: 0 },
  });
  render(<Layer doc={canvas(app("a", [touching]))} />);
  assert.equal(labels()[0]?.textContent, "0 px");
  assert.deepEqual(labelAt(labels()[0]!), [150, 106]);
  act(() => deliverFrameEvent("a", { type: "scroll", x: 0, y: 400 }));
  assert.equal(labels().length, 0, "the place they meet is above the page area");
});

// ---- The locator -----------------------------------------------------------

type Posted = { frameId: string; command: { type: string; requestId: string; items?: unknown[] } };

/** A live page for frame `frameId` that answers each `locate` with `answer(items)`, from `replyKey`'s page. */
function livePage(
  frameId: string,
  answer: (items: { commentId: string }[]) => Record<string, unknown> | null,
  posted: Posted[],
  replyKey = "k1",
) {
  return registerFrameProbe({
    frameId,
    kind: "app",
    pageKey: "k1",
    pagePoint: () => null,
    screenRect: () => null,
    post: (command) => {
      const sent = command as Posted["command"];
      posted.push({ frameId, command: sent });
      const results = answer((sent.items ?? []) as { commentId: string }[]);
      if (results)
        queueMicrotask(() =>
          deliverFrameReply(frameId, replyKey, {
            type: "anchors",
            requestId: sent.requestId,
            results,
          } as never),
        );
    },
  });
}

const found = (end: typeof title, rect = end.rect) => ({
  candidates: [{ selector: end.selector, tag: end.tag, text: end.text, rect, selectorMatch: true }],
});

function Locator({
  doc,
  live,
  onChange,
}: {
  doc: DesignCanvas;
  live: ReadonlySet<string>;
  onChange(next: DesignCanvas, record: boolean | undefined): void;
}) {
  const current = React.useRef(doc);
  useKeptMeasureLocator({
    doc,
    live,
    enabled: true,
    change: (mutate, options) => {
      const next = mutate(current.current);
      if (next !== current.current) {
        current.current = next;
        onChange(next, options?.record);
      }
    },
  });
  return null;
}

const wait = (ms: number) => act(() => new Promise<void>((resolve) => setTimeout(resolve, ms)));

test("a ready posts one locate for the frame's measurements and writes the update without an undo step", async () => {
  const posted: Posted[] = [];
  const stop = livePage(
    "a",
    () => ({ "m1:from": found(title, { ...title.rect, y: 110 }), "m1:to": found(card) }),
    posted,
  );
  const changes: { next: DesignCanvas; record: boolean | undefined }[] = [];
  render(
    <Locator
      doc={canvas(app("a", [measure("m1")]))}
      live={new Set(["a"])}
      onChange={(next, record) => changes.push({ next, record })}
    />,
  );
  act(() => deliverFrameEvent("a", { type: "ready", pageKey: "k1" }));
  await waitFor(() => assert.equal(changes.length, 1));
  stop();
  assert.equal(posted.length, 1);
  assert.deepEqual(
    posted[0]!.command.items?.map((item) => (item as { commentId: string }).commentId),
    ["m1:from", "m1:to"],
  );
  assert.equal(changes[0]!.record, false);
  const updated = changes[0]!.next.frames[0]!.measures![0]!;
  assert.deepEqual(updated.gaps, { kind: "apart", horizontal: null, vertical: 14 });
});

/** A page's message that lands right after a commit, before passive effects run: a later sibling's layout effect. */
function ReadyAtCommit({ frameId }: { frameId: string }) {
  React.useLayoutEffect(
    () => deliverFrameEvent(frameId, { type: "ready", pageKey: "k1" }),
    [frameId],
  );
  return null;
}

test("a page's first ready that comes before passive effects run is still located (S302)", async () => {
  const posted: Posted[] = [];
  const stop = livePage(
    "a",
    () => ({ "m1:from": found(title, { ...title.rect, y: 110 }), "m1:to": found(card) }),
    posted,
  );
  const changes: DesignCanvas[] = [];
  render(
    <>
      <Locator
        doc={canvas(app("a", [measure("m1")]))}
        live={new Set(["a"])}
        onChange={(next) => changes.push(next)}
      />
      <ReadyAtCommit frameId="a" />
    </>,
  );
  await waitFor(() => assert.equal(changes.length, 1));
  stop();
  assert.equal(posted.length, 1);
});

test("an hmr re-locates 250 ms later, and an end still missing then is looked for once more 500 ms later", async () => {
  const posted: Posted[] = [];
  let answers = 0;
  // The first answer misses the card; the second finds it moved.
  const stop = livePage(
    "a",
    () =>
      answers++ === 0
        ? { "m1:from": found(title) }
        : { "m1:from": found(title), "m1:to": found(card, { ...card.rect, y: 200 }) },
    posted,
  );
  const changes: DesignCanvas[] = [];
  render(
    <Locator
      doc={canvas(app("a", [measure("m1")]))}
      live={new Set(["a"])}
      onChange={(next) => changes.push(next)}
    />,
  );
  act(() => deliverFrameEvent("a", { type: "hmr" }));
  await wait(150);
  assert.equal(posted.length, 0, "not before the page settles");
  await wait(200);
  assert.equal(posted.length, 1);
  assert.equal(changes.length, 0, "the first miss isn't marked stale");
  await wait(300);
  assert.equal(posted.length, 1, "the second look waits 500 ms");
  await wait(200);
  assert.equal(posted.length, 2);
  await waitFor(() => assert.equal(changes.length, 1));
  stop();
  assert.equal(changes[0]!.frames[0]!.measures![0]!.state, "ok");
  assert.deepEqual(changes[0]!.frames[0]!.measures![0]!.gaps, {
    kind: "apart",
    horizontal: null,
    vertical: 60,
  });
});

test("an end the second look still misses marks it stale", async () => {
  const posted: Posted[] = [];
  const stop = livePage("a", () => ({ "m1:from": found(title) }), posted);
  const changes: DesignCanvas[] = [];
  render(
    <Locator
      doc={canvas(app("a", [measure("m1")]))}
      live={new Set(["a"])}
      onChange={(next) => changes.push(next)}
    />,
  );
  act(() => deliverFrameEvent("a", { type: "hmr" }));
  await wait(850);
  await waitFor(() => assert.equal(changes.length, 1));
  stop();
  assert.equal(posted.length, 2);
  assert.equal(changes[0]!.frames[0]!.measures![0]!.state, "stale");
});

test("a reply for an older page key is dropped", async () => {
  const posted: Posted[] = [];
  const stop = livePage(
    "a",
    () => ({ "m1:from": found(title, { ...title.rect, y: 0 }), "m1:to": found(card) }),
    posted,
    "k0",
  );
  const changes: DesignCanvas[] = [];
  render(
    <Locator
      doc={canvas(app("a", [measure("m1")]))}
      live={new Set(["a"])}
      onChange={(next) => changes.push(next)}
    />,
  );
  act(() => deliverFrameEvent("a", { type: "ready", pageKey: "k1" }));
  await wait(50);
  stop();
  assert.equal(posted.length, 1);
  assert.equal(changes.length, 0);
});

test("a frame with no measurements posts nothing, and a frame that isn't live isn't asked", async () => {
  const posted: Posted[] = [];
  const stops = [livePage("bare", () => ({}), posted), livePage("idle", () => ({}), posted)];
  render(
    <Locator
      doc={canvas(app("bare", []), app("idle", [measure("m1")]))}
      live={new Set(["bare"])}
      onChange={() => undefined}
    />,
  );
  act(() => {
    deliverFrameEvent("bare", { type: "ready", pageKey: "k1" });
    deliverFrameEvent("idle", { type: "ready", pageKey: "k1" });
  });
  await wait(50);
  for (const stop of stops) stop();
  assert.deepEqual(posted, []);
});
