// Merging a consistency check's scans into results (design mode v2 Phase 5a,
// S224, S227). Every expected list is worked out by hand from the fixture.

import assert from "node:assert/strict";
import test from "node:test";

import type { CodeDrift } from "./code-drift.ts";
import {
  CONSISTENCY_LIMITS,
  consistencyAnnouncement,
  consistencyResults,
  driftCount,
  type CheckedFrame,
  type ConsistencyResults,
} from "./consistency.ts";
import { buildTokenSet, type ScanExample, type ScanGroup, type TokenSet } from "./design-tokens.ts";

const example = (selector: string): ScanExample => ({
  selector,
  tag: "div",
  text: "",
  rect: { x: 0, y: 0, w: 10, h: 10 },
});
const group = (
  property: ScanGroup["property"],
  value: string,
  count: number,
  selectors: string[] = [],
): ScanGroup => ({
  property,
  value,
  count,
  examples: selectors.map(example),
});
const frame = (
  frameId: string,
  appRoot: string,
  groups: ScanGroup[],
  over: Partial<CheckedFrame> = {},
): CheckedFrame => ({
  frameId,
  appRoot,
  route: `/${frameId}`,
  title: frameId,
  groups,
  truncated: false,
  ...over,
});
const spacingMd = (): TokenSet =>
  buildTokenSet({ designMd: [{ path: "spacing.md", kind: "dimension", value: "16px" }] });

const results = (
  frames: CheckedFrame[],
  tokenSets: Map<string, TokenSet>,
  drifts = new Map<string, { path: string; drifts: CodeDrift[]; notAsVariables: number }>(),
) => consistencyResults({ frames, skipped: [], tokenSets, drifts, now: 1000 });

test("equal groups from two frames of one app root merge counts and keep 3 examples in all", () => {
  const out = results(
    [
      frame("a", ".", [group("padding", "13px", 2, [".a1", ".a2"])]),
      frame("b", ".", [group("padding", "13px", 3, [".b1", ".b2", ".b3"])]),
    ],
    new Map([[".", spacingMd()]]),
  );
  assert.equal(out.groups.length, 1);
  const [merged] = out.groups;
  assert.equal(merged!.count, 5);
  assert.deepEqual(
    merged!.examples.map((item) => [item.frameId, item.route, item.selector]),
    [
      ["a", "/a", ".a1"],
      ["a", "/a", ".a2"],
      ["b", "/b", ".b1"],
    ],
  );
  assert.deepEqual(merged!.nearest, { name: "spacing.md", text: "16px" });
  assert.equal(merged!.source, "design-md");
  assert.equal(out.checked, 2);
  assert.equal(out.checkedAt, 1000);
});

test("5a (S281): one value judged differently on two frames of one app root is two groups, each with its own nearest token, count and examples", () => {
  const sm = buildTokenSet({ cssVars: [{ name: "--spacing-sm", value: "12px" }] });
  const lg = buildTokenSet({ cssVars: [{ name: "--spacing-lg", value: "16px" }] });
  const out = results(
    [
      frame("home", ".", [group("padding", "13px", 2, [".h"])], { tokenSet: sm }),
      frame("pricing", ".", [group("padding", "13px", 3, [".p"])], { tokenSet: lg }),
      frame("docs", ".", [group("padding", "13px", 1, [".d"])], { tokenSet: sm }),
    ],
    new Map([[".", spacingMd()]]),
  );
  assert.deepEqual(
    out.groups.map((item) => [
      item.value,
      item.nearest?.name,
      item.count,
      item.examples.map((entry) => entry.frameId),
    ]),
    [
      ["13px", "--spacing-sm", 3, ["home", "docs"]],
      ["13px", "--spacing-lg", 3, ["pricing"]],
    ],
  );
});

test("groups are judged against their own app root's token set", () => {
  const out = results(
    [
      frame("web", "apps/web", [group("padding", "13px", 4)]),
      frame("docs", "apps/docs", [group("padding", "13px", 4)]),
    ],
    new Map([
      ["apps/web", spacingMd()],
      ["apps/docs", buildTokenSet({ cssVars: [{ name: "--spacing-odd", value: "13px" }] })],
    ]),
  );
  assert.deepEqual(
    out.groups.map((item) => item.appRoot),
    ["apps/web"],
  );
});

test("on-scale groups are left out; off-scale groups are sorted by count and capped at 80", () => {
  const set = buildTokenSet({
    designMd: [
      { path: "spacing.md", kind: "dimension", value: "16px" },
      { path: "colors.primary", kind: "color", value: "#1a1c1e" },
      { path: "rounded.md", kind: "dimension", value: "8px" },
    ],
  });
  const out = results(
    [
      frame("a", ".", [
        group("padding", "16px", 30),
        group("padding", "13px", 2),
        group("gap", "20px", 7),
        group("color", "#1a1c1e", 9),
        group("color", "#ff0000", 4),
        group("radius", "8px", 3),
        group("radius", "5px", 1),
        // No font-size tokens anywhere: nothing to judge against, so nothing is off.
        group("fontSize", "17px", 6),
      ]),
    ],
    new Map([[".", set]]),
  );
  assert.deepEqual(
    out.groups.map((item) => [item.property, item.value, item.count]),
    [
      ["gap", "20px", 7],
      ["color", "#ff0000", 4],
      ["padding", "13px", 2],
      ["radius", "5px", 1],
    ],
  );
  assert.equal(out.truncated, false);

  const many = results(
    [
      frame(
        "a",
        ".",
        Array.from({ length: 120 }, (_, index) => group("padding", `${100 + index}px`, 1 + index)),
      ),
    ],
    new Map([[".", spacingMd()]]),
  );
  assert.equal(many.groups.length, CONSISTENCY_LIMITS.groups);
  assert.equal(many.groups[0]!.count, 120);
  assert.equal(many.truncated, true);
});

test("a truncated frame scan makes the results truncated", () => {
  const out = results([frame("a", ".", [], { truncated: true })], new Map([[".", spacingMd()]]));
  assert.equal(out.truncated, true);
});

test("drifts from two app roots are kept with their root and DESIGN.md path, and notAsVariables is summed", () => {
  const drift = (token: string, frames: string[]): CodeDrift => ({
    token,
    designValue: "#1a1c1e",
    cssVar: "--color-primary",
    liveValue: "#1b1c1e",
    frames,
  });
  const out = results(
    [frame("a", "apps/web", []), frame("b", "apps/web", []), frame("c", "apps/docs", [])],
    new Map(),
    new Map([
      [
        "apps/web",
        {
          path: "apps/web/DESIGN.md",
          drifts: [drift("colors.primary", ["a", "b"])],
          notAsVariables: 2,
        },
      ],
      [
        "apps/docs",
        { path: "DESIGN.md", drifts: [drift("colors.primary", ["c"])], notAsVariables: 1 },
      ],
    ]),
  );
  assert.deepEqual(
    out.drifts.map((item) => [item.appRoot, item.designMdPath, item.frames]),
    [
      ["apps/web", "apps/web/DESIGN.md", ["a", "b"]],
      ["apps/docs", "DESIGN.md", ["c"]],
    ],
  );
  assert.equal(out.notAsVariables, 3);
});

const shaped = (groups: number, drifts: number, checked: number): ConsistencyResults => ({
  checkedAt: 0,
  sources: "",
  checked,
  skipped: [],
  groups: Array.from({ length: groups }, (_, index) => ({
    appRoot: ".",
    property: "padding",
    value: `${index}px`,
    count: 1,
    source: "design-md",
    examples: [],
  })),
  drifts: Array.from({ length: drifts }, (_, index) => ({
    token: `colors.c${index}`,
    designValue: "#000000",
    cssVar: `--color-c${index}`,
    liveValue: "#111111",
    frames: ["a"],
    appRoot: ".",
    designMdPath: "DESIGN.md",
  })),
  notAsVariables: 0,
  truncated: false,
});

test("driftCount is off-scale groups plus drifts", () => {
  assert.equal(driftCount(shaped(7, 1, 3)), 8);
  assert.equal(driftCount(shaped(0, 0, 2)), 0);
});

test("the announcement reads 7 off-scale values and 1 drift on 3 frames, and No problems found on 2 frames", () => {
  assert.equal(
    consistencyAnnouncement(shaped(7, 1, 3)),
    "Consistency: 7 off-scale values and 1 drift on 3 frames.",
  );
  assert.equal(
    consistencyAnnouncement(shaped(1, 2, 1)),
    "Consistency: 1 off-scale value and 2 drifts on 1 frame.",
  );
  assert.equal(
    consistencyAnnouncement(shaped(0, 0, 2)),
    "Consistency: No problems found on 2 frames.",
  );
  assert.equal(
    consistencyAnnouncement(shaped(0, 0, 0)),
    "Consistency: No frames could be checked.",
  );
});

test("the sources line names one app root's sources, and each root's by name when there are several", () => {
  const vars = buildTokenSet({ cssVars: [{ name: "--radius-md", value: "8px" }] });
  assert.equal(
    results([frame("a", "web", [])], new Map([["web", spacingMd()]])).sources,
    "Tokens: DESIGN.md (spacing)",
  );
  assert.equal(
    results(
      [frame("a", "web", []), frame("b", "docs", [])],
      new Map([
        ["web", spacingMd()],
        ["docs", vars],
      ]),
    ).sources,
    "web: Tokens: DESIGN.md (spacing); docs: Tokens: CSS variables (radii)",
  );
  assert.equal(results([], new Map()).sources, "");
});
