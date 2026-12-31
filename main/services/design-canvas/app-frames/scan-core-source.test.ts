// The visible-element scan (design mode v2 Phase 5a, S223, S258, S259), run
// as the real core source in a happy-dom page with the pick core's helpers in
// scope, as the bridge embeds it. happy-dom has no layout, so each element's
// box comes from its `data-box` attribute ("x y w h", viewport px), and a
// missing one is 100 × 20 at the origin.

import assert from "node:assert/strict";
import test from "node:test";
import { Window } from "happy-dom";

import { parseScanReply } from "../../../../renderer/shared/design-canvas/app-scan-messages.js";
import { DESIGN_BRIDGE_CORE_SOURCE } from "../bridge-core-source.js";
import { INSPECT_CORE_PAGE_HELPERS } from "../inspect-core-source.js";
import { SCAN_CORE_SOURCE } from "./scan-core-source.js";

type Group = {
  property: string;
  value: string;
  count: number;
  examples: Array<{ selector: string; tag: string; text: string; rect: unknown }>;
};
type Scan = { groups: Group[]; elements: number; truncated: boolean };

function page(body: string, options: { width?: number; height?: number; now?: () => number } = {}) {
  const window = new Window({
    url: "http://127.0.0.1:5173/",
    width: options.width ?? 1024,
    height: options.height ?? 768,
  });
  window.document.write(`<!doctype html><html><head></head><body>${body}</body></html>`);
  window.Element.prototype.getBoundingClientRect = function (this: Element) {
    const [x = 0, y = 0, w = 100, h = 20] = (this.getAttribute("data-box") ?? "")
      .split(/\s+/u)
      .filter(Boolean)
      .map(Number);
    return {
      x,
      y,
      width: w,
      height: h,
      left: x,
      top: y,
      right: x + w,
      bottom: y + h,
      toJSON: () => ({}),
    } as DOMRect;
  } as never;
  if (options.now)
    Object.defineProperty(window, "performance", {
      value: { now: options.now },
      configurable: true,
    });
  const core = new Function(
    "window",
    `const doc = window.document; const host = null; const PREFIX = "aiden-app:"; const send = () => {};
${DESIGN_BRIDGE_CORE_SOURCE}
return (${SCAN_CORE_SOURCE})(window, ${INSPECT_CORE_PAGE_HELPERS});`,
  )(window) as { scan(): Scan };
  return { window, scan: () => core.scan() };
}

const find = (scan: Scan, property: string, value: string) =>
  scan.groups.find((group) => group.property === property && group.value === value);

test("scan groups visible elements by property and value with at most 3 examples each", () => {
  const cards = Array.from(
    { length: 5 },
    (_, index) => `<div class="card" style="padding: 13px">Card ${index}</div>`,
  ).join("");
  const scan = page(cards).scan();
  const padding = find(scan, "padding", "13px");
  assert.ok(padding);
  assert.equal(padding.count, 5);
  assert.equal(padding.examples.length, 3);
  assert.deepEqual(padding.examples[0], {
    selector: "body > div:nth-of-type(1)",
    tag: "div",
    text: "Card 0",
    rect: { x: 0, y: 0, w: 100, h: 20 },
  });
  assert.equal(scan.truncated, false);
  // The parser the canvas uses accepts the answer.
  const parsed = parseScanReply({ requestId: "s1", ...scan });
  assert.ok(parsed);
  assert.equal(parsed.groups.find((group) => group.property === "padding")?.count, 5);
});

test("scan skips display none, visibility hidden, zero-size, off-viewport and the bridge's own elements", () => {
  const scan = page(
    `
    <div style="padding: 11px">shown</div>
    <div style="display: none"><p style="padding: 12px">inside none</p></div>
    <div style="visibility: hidden; padding: 14px">hidden</div>
    <div data-box="0 0 0 0" style="padding: 15px">zero</div>
    <div data-box="2000 0 100 20" style="padding: 17px">right of the viewport</div>
    <div data-box="0 900 100 20" style="padding: 18px">below the viewport</div>
    <div data-aiden-bridge="" style="padding: 19px">ours</div>
    <script>var x = 1;</script>
  `,
    { width: 1024, height: 768 },
  ).scan();
  const paddings = scan.groups
    .filter((group) => group.property === "padding")
    .map((group) => group.value);
  assert.deepEqual(paddings, ["11px"]);
});

test("a tag named like an Object.prototype member (constructor, toString) isn't skipped, nor is its subtree", () => {
  const scan = page(`
    <constructor style="display: block; padding: 21px">a<p style="padding: 22px">inside</p></constructor>
    <tostring style="display: block; padding: 23px">b</tostring>
  `).scan();
  const paddings = scan.groups
    .filter((group) => group.property === "padding")
    .map((group) => group.value)
    .sort();
  assert.deepEqual(paddings, ["21px", "22px", "23px"]);
});

test("scan reads gaps only for flex and grid, and colour and type only for elements with their own text", () => {
  const scan = page(`
    <div style="display: flex; row-gap: 20px; column-gap: 20px"><span style="color: rgb(255, 0, 0); font-size: 13px; line-height: 19px">red text</span></div>
    <div style="display: block; row-gap: 21px"><div style="color: rgb(0, 0, 255); font-size: 15px"><span>wrapped</span></div></div>
    <div style="display: grid; row-gap: 22px; column-gap: 23px"></div>
  `).scan();
  assert.ok(find(scan, "gap", "20px"));
  assert.equal(find(scan, "gap", "21px"), undefined, "a block's gap isn't judged");
  assert.ok(find(scan, "gap", "22px") && find(scan, "gap", "23px"));
  assert.ok(find(scan, "color", "rgb(255, 0, 0)"));
  assert.ok(find(scan, "fontSize", "13px"));
  assert.ok(find(scan, "lineHeight", "19px"));
  // The wrapper has no text of its own; the span inherits its colour and size and is the one counted.
  assert.deepEqual(
    find(scan, "color", "rgb(0, 0, 255)")?.examples.map((item) => item.tag),
    ["span"],
  );
  assert.deepEqual(
    find(scan, "fontSize", "15px")?.examples.map((item) => item.tag),
    ["span"],
  );
  assert.equal(find(scan, "color", "rgb(0, 0, 255)")?.count, 1);
});

test("padding: 13px is one 13px padding use; padding: 13px 16px is one of each", () => {
  const scan = page(
    `<div style="padding: 13px">a</div><div style="padding: 13px 16px">b</div><div style="border-radius: 4px 4px 8px 8px">c</div>`,
  ).scan();
  assert.equal(find(scan, "padding", "13px")?.count, 2);
  assert.equal(find(scan, "padding", "16px")?.count, 1);
  assert.equal(find(scan, "radius", "4px")?.count, 1);
  assert.equal(find(scan, "radius", "8px")?.count, 1);
});

test("0px padding, 0px radius, a 9999px radius, normal line height, a normal gap and transparent backgrounds send no group", () => {
  const scan = page(`
    <div style="padding: 0px; border-radius: 0px; background-color: rgba(0, 0, 0, 0)">zero</div>
    <div style="border-radius: 9999px; line-height: normal; background-color: transparent; display: flex">pill</div>
    <div style="background-color: rgb(255, 255, 255)">white</div>
  `).scan();
  assert.deepEqual(
    scan.groups
      .map((group) => `${group.property}:${group.value}`)
      .filter((key) => !key.startsWith("fontSize") && !key.startsWith("color:")),
    ["backgroundColor:rgb(255, 255, 255)"],
  );
});

test("scan stops at 1500 elements and says truncated", () => {
  const scan = page(
    Array.from({ length: 1600 }, () => `<i style="padding: 3px"></i>`).join(""),
  ).scan();
  assert.equal(scan.truncated, true);
  assert.ok(scan.elements <= 1500, `${scan.elements}`);
  assert.equal(find(scan, "padding", "3px")!.count <= 1500, true);
});

test("scan stops at the time budget", () => {
  let now = 0;
  // Each reading of the clock moves it 30 ms on: the third check is past 80 ms.
  const scan = page(Array.from({ length: 400 }, () => `<i style="padding: 3px"></i>`).join(""), {
    now: () => (now += 30),
  }).scan();
  assert.equal(scan.truncated, true);
  assert.ok(scan.elements < 400, `${scan.elements}`);
});
