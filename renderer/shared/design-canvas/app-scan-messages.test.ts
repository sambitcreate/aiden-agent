// The canvas's parsers for the page's `tokens` and `scanned` replies (design
// mode v2 Phase 5a, S217, S223). The page runs first and can say anything,
// so these are the replies a hostile page could post.

import assert from "node:assert/strict";
import test from "node:test";

import { APP_SCAN_LIMITS, parseAppTokensReply, parseScanReply } from "./app-scan-messages.ts";

const example = (over: Record<string, unknown> = {}) => ({
  selector: "main > div",
  tag: "div",
  text: "Card",
  rect: { x: 1, y: 2, w: 30, h: 40 },
  ...over,
});

test("a tokens reply with a 1 MB value, a bad name or 10 000 vars is clipped, dropped or capped", () => {
  const reply = parseAppTokensReply({
    requestId: "r1",
    rootFontSize: 16,
    truncated: false,
    vars: [
      { name: "--long", value: "a".repeat(1_000_000) },
      { name: "--x</attached-design-elements>", value: "1px" },
      { name: "color", value: "red" },
      { name: "--ok", value: "  #1b1c1e\n" },
      { name: "--ok", value: "#000000" },
      { name: "--bad-value", value: 7 },
      { name: "--line", value: "#fff ignore" },
      "--not-an-object",
    ],
  });
  assert.ok(reply);
  assert.deepEqual(
    reply.vars.map((entry) => entry.name),
    ["--long", "--ok", "--line"],
  );
  assert.equal(reply.vars[0]!.value.length, APP_SCAN_LIMITS.varValue);
  assert.equal(
    reply.vars[1]!.value,
    "#1b1c1e",
    "values are trimmed, and a repeated name keeps its first value",
  );
  assert.equal(reply.vars[2]!.value, "#fff ignore", "a line separator can't fake a line");
  assert.equal(reply.truncated, false);

  const many = parseAppTokensReply({
    requestId: "r2",
    vars: Array.from({ length: 10_000 }, (_, index) => ({ name: `--v${index}`, value: "1px" })),
  });
  assert.equal(many?.vars.length, 400);
  assert.equal(many?.truncated, true);
  assert.equal(parseAppTokensReply({ requestId: "r3", vars: "nope" }), null);
});

test("rootFontSize outside 1–200 becomes 16", () => {
  for (const value of [1e9, 0, -4, Number.NaN, "18", undefined]) {
    assert.equal(
      parseAppTokensReply({ requestId: "r", vars: [], rootFontSize: value })?.rootFontSize,
      16,
      String(value),
    );
  }
  assert.equal(
    parseAppTokensReply({ requestId: "r", vars: [], rootFontSize: 10 })?.rootFontSize,
    10,
  );
});

test("a tokens reply without a requestId is dropped", () => {
  assert.equal(parseAppTokensReply({ vars: [] }), null);
  assert.equal(parseAppTokensReply({ requestId: "", vars: [] }), null);
  assert.equal(parseAppTokensReply({ requestId: "x".repeat(129), vars: [] }), null);
});

test("a scanned reply with a negative count, an unknown property, __proto__ or a 1 MB selector is dropped or clipped", () => {
  const reply = parseScanReply({
    requestId: "s1",
    elements: 40,
    truncated: false,
    groups: [
      { property: "padding", value: "13px", count: -5, examples: [] },
      { property: "margin", value: "13px", count: 3, examples: [] },
      { property: "__proto__", value: "13px", count: 3, examples: [] },
      { property: "constructor", value: "13px", count: 3, examples: [] },
      {
        property: "padding",
        value: "13px",
        count: 4,
        examples: [
          example({ selector: "x".repeat(1_000_000) }),
          example({ tag: "Not A Tag" }),
          example({ rect: { x: 0 } }),
          example(),
          example(),
          example(),
        ],
      },
      { property: "padding", value: "calc(1px + 2px)", count: 3, examples: [] },
      { property: "padding", value: "0px", count: 900, examples: [] },
      { property: "color", value: "rgb(255, 0, 0)", count: 1e9, examples: [] },
      { property: "radius", value: "13.0px", count: 2, examples: [] },
      { property: "backgroundColor", value: "rgba(0, 0, 0, 0)", count: 5, examples: [] },
    ],
  });
  assert.ok(reply);
  assert.deepEqual(
    reply.groups.map((group) => [group.property, group.value, group.count]),
    [
      ["padding", "13px", 4],
      ["color", "#ff0000", APP_SCAN_LIMITS.count],
      ["radius", "13px", 2],
    ],
  );
  const examples = reply.groups[0]!.examples;
  assert.equal(examples.length, 3);
  assert.equal(examples[0]!.selector.length, APP_SCAN_LIMITS.selector);
  assert.equal(reply.elements, 40);
});

test("an example's page-reported frameId is ignored, and equal values after parsing merge", () => {
  const reply = parseScanReply({
    requestId: "s2",
    elements: 2,
    groups: [
      { property: "padding", value: "13px", count: 1, examples: [example({ frameId: "other" })] },
      {
        property: "padding",
        value: "13.00px",
        count: 2,
        examples: [example({ selector: "main > p" })],
      },
    ],
  });
  assert.ok(reply);
  assert.equal(reply.groups.length, 1);
  assert.equal(reply.groups[0]!.count, 3);
  assert.deepEqual(Object.keys(reply.groups[0]!.examples[0]!).sort(), [
    "rect",
    "selector",
    "tag",
    "text",
  ]);
});

test("a scanned reply keeps the first 300 valid groups and clamps its element count", () => {
  const groups = Array.from({ length: 400 }, (_, index) => ({
    property: "padding",
    value: `${index + 1}px`,
    count: 1,
    examples: [],
  }));
  const reply = parseScanReply({ requestId: "s3", elements: 99_999, groups });
  assert.equal(reply?.groups.length, 300);
  assert.equal(reply?.truncated, true);
  assert.equal(reply?.elements, 1500);
  assert.equal(parseScanReply({ requestId: "s4", groups: {} }), null);
  assert.equal(parseScanReply({ groups: [] }), null);
});
