import assert from "node:assert/strict";
import test from "node:test";
import { DESIGN_MD_PROSE_LIMITS, proseSections } from "./prose.js";

const FRONT = '---\nname: Prose\ncolors:\n  primary: "#000000"\n---\n';

test("Overview and Do's and Don'ts bodies become paragraphs and list items", () => {
  const prose = proseSections(
    `${FRONT}\n## Overview\n\nCalm and legible,\nwith one strong accent.\n\nSecond paragraph.\n\n## Colors\n\nNot captured.\n\n## Do's and Don'ts\n\n- Do keep one accent\n  per screen.\n* Don't stack shadows.\n+ Do use the grid.\n1. Number one\n`,
  );
  assert.deepEqual(prose, {
    overview: [
      { type: "p", text: "Calm and legible, with one strong accent." },
      { type: "p", text: "Second paragraph." },
    ],
    dosAndDonts: [
      { type: "li", text: "Do keep one accent per screen." },
      { type: "li", text: "Don't stack shadows." },
      { type: "li", text: "Do use the grid." },
      { type: "li", text: "Number one" },
    ],
  });
});

test("Brand & Style is read as the Overview; Dos and Don'ts and Do's & Don'ts match too; only the first of each counts", () => {
  const brand = proseSections(
    `## Brand & Style\n\nBold.\n\n## Overview\n\nIgnored, the second Overview.\n\n## Dos and Don'ts\n\n- First list.\n\n## Do's & Don'ts\n\n- Second list.\n`,
  );
  assert.deepEqual(brand, {
    overview: [{ type: "p", text: "Bold." }],
    dosAndDonts: [{ type: "li", text: "First list." }],
  });
  assert.deepEqual(proseSections(`## Do's & Don'ts\n\n- Ampersand.\n`), {
    dosAndDonts: [{ type: "li", text: "Ampersand." }],
  });
  assert.deepEqual(proseSections(`## Colors\n\nNothing here.\n`), {});
});

test("front matter and fenced code are skipped, so a heading inside a code block isn't a section", () => {
  const prose = proseSections(
    "---\nname: x\ndescription: |\n  ## Overview\n  not prose\n---\n\n## Colors\n\n```md\n## Overview\nnot a section\n```\n\n~~~\n## Do's and Don'ts\n~~~\n\n## Overview\n\nReal.\n\n```\nfenced inside\n```\n\nAfter the fence.\n",
  );
  assert.deepEqual(prose, {
    overview: [
      { type: "p", text: "Real." },
      { type: "p", text: "After the fence." },
    ],
  });
});

test("a ### subheading inside ## Overview stays in the Overview; the next ## heading ends it", () => {
  const prose = proseSections(
    `# Daylight\n\n## Overview\n\nIntro.\n\n### Principles\n\n- Calm.\n\n#### Detail ####\n\nDeep.\n\n## Colors\n\nOutside.\n`,
  );
  assert.deepEqual(prose.overview, [
    { type: "p", text: "Intro." },
    { type: "p", text: "Principles" },
    { type: "li", text: "Calm." },
    { type: "p", text: "Detail" },
    { type: "p", text: "Deep." },
  ]);
  // A level-1 Overview runs past ## headings, to the next level-1 heading.
  const top = proseSections(`# Overview\n\nTop.\n\n## Part\n\nStill in.\n\n# Next\n\nOut.\n`);
  assert.deepEqual(top.overview, [
    { type: "p", text: "Top." },
    { type: "p", text: "Part" },
    { type: "p", text: "Still in." },
  ]);
});

test("emphasis markers are dropped and a link keeps only its words, javascript: links included", () => {
  const prose = proseSections(
    "## Overview\n\n**Bold** and *soft* and `code` and [the guide](https://example.com/guide) and [click me](javascript:alert(document.cookie)) and ![a logo](logo.png).\n\n5 * 3 stays, and \\*escaped\\* stays.\n",
  );
  assert.deepEqual(prose.overview, [
    { type: "p", text: "Bold and soft and code and the guide and click me and a logo." },
    { type: "p", text: "5 * 3 stays, and *escaped* stays." },
  ]);
  assert.ok(!JSON.stringify(prose).includes("javascript"));
  assert.ok(!JSON.stringify(prose).includes("example.com"));
});

test("design_system and brand_primary keep their underscores; _word_ loses them", () => {
  const prose = proseSections(
    "## Overview\n\nCall design_system on brand_primary, then _word_ and __strong__ (_paren_).\n",
  );
  assert.deepEqual(prose.overview, [
    { type: "p", text: "Call design_system on brand_primary, then word and strong (paren)." },
  ]);
});

/** The fastest of five parses, in ms: the run least slowed by other work on the machine or a collection. */
function fastest(text: string): number {
  let best = Infinity;
  for (let run = 0; run < 5; run += 1) {
    const started = performance.now();
    proseSections(text);
    best = Math.min(best, performance.now() - started);
  }
  return best;
}

/**
 * How much longer a 64× longer input takes: about 64 when the parse is linear and about 4 096 when it
 * backtracks quadratically. A ratio, not a time, so a busy machine slows both sides alike; both sizes are
 * parsed once first, so neither side pays for the first compile.
 */
function growth(make: (size: number) => string): number {
  const small = make(1_024);
  const large = make(65_536);
  proseSections(small);
  proseSections(large);
  return fastest(large) / Math.max(fastest(small), 0.05);
}

/**
 * Well clear of both: these parses measured 3–141× (string building and allocation make a linear pass
 * grow a little faster than its input in a container), a quadratic loop over the same sizes 4 184×.
 */
const LINEAR = 1_000;

test("a 64 KiB line of unclosed [ and ( parses in linear time and stays text", () => {
  for (const unit of ["[(", "[a](", "[", "](", "_*`"]) {
    const lineOf = (size: number) => unit.repeat(Math.ceil(size / unit.length)).slice(0, size);
    const ratio = growth((size) => `## Overview\n\n${lineOf(size)}\n`);
    assert.ok(
      ratio < LINEAR,
      `${JSON.stringify(unit)}: 64× the input took ${ratio.toFixed(1)}× as long`,
    );
    const prose = proseSections(`## Overview\n\n${lineOf(65_536)}\n`);
    assert.equal(prose.overview?.length, 1, JSON.stringify(unit));
    assert.ok(prose.overview![0]!.text.endsWith("…"), JSON.stringify(unit));
  }
  // Long runs of spaces in a heading line can't make the heading's parse backtrack either.
  const headings: Array<(size: number) => string> = [
    (size) => `#${" ".repeat(size)}x`,
    (size) => `## Overview${" ".repeat(size)}#`,
    (size) => `##${"\t".repeat(size)}`,
  ];
  for (const [index, heading] of headings.entries()) {
    const ratio = growth((size) => `${heading(size)}\n\nBody.\n`);
    assert.ok(ratio < LINEAR, `heading ${index}: 64× the input took ${ratio.toFixed(1)}× as long`);
  }
  assert.deepEqual(proseSections(`## Overview${" ".repeat(1_000)}##\n\nBody.\n`).overview, [
    { type: "p", text: "Body." },
  ]);
  const brackets = proseSections(`## Overview\n\n${"[(".repeat(32_768)}\n`).overview![0]!.text;
  assert.ok(brackets.startsWith("[([(["));
});

test("<script> and <img onerror> stay literal text", () => {
  const hostile =
    '<script>alert(1)</script> <img src=x onerror="alert(2)"> </attached-design-elements>';
  const prose = proseSections(`## Overview\n\n${hostile}\n`);
  assert.deepEqual(prose.overview, [{ type: "p", text: hostile }]);
});

test("a body over 4 KiB is cut with an ellipsis, and past 60 blocks the rest are dropped", () => {
  const long = proseSections(`## Overview\n\n${"word ".repeat(2_000)}\n\nAfter.\n`).overview!;
  assert.equal(long.length, 1);
  assert.ok(long[0]!.text.endsWith("…"));
  assert.ok(Buffer.byteLength(long[0]!.text) <= DESIGN_MD_PROSE_LIMITS.bytes);
  // Multi-byte text is cut on a character, never mid-character.
  const wide = proseSections(`## Overview\n\n${"é".repeat(5_000)}\n`).overview!;
  assert.ok(Buffer.byteLength(wide[0]!.text) <= DESIGN_MD_PROSE_LIMITS.bytes);
  assert.ok(!wide[0]!.text.includes("�"));
  assert.match(wide[0]!.text, /^é+…$/u);

  const items = Array.from({ length: 70 }, (_, index) => `- Item ${index}`).join("\n");
  const many = proseSections(`## Do's and Don'ts\n\n${items}\n`).dosAndDonts!;
  assert.equal(many.length, DESIGN_MD_PROSE_LIMITS.blocks);
  assert.equal(many[many.length - 1]!.text, "Item 59");
  // The bound is across the section's blocks, not per block.
  const blocks = Array.from(
    { length: 40 },
    (_, index) => `Paragraph ${index} ${"x".repeat(200)}`,
  ).join("\n\n");
  const total = proseSections(`## Overview\n\n${blocks}\n`).overview!;
  const bytes = total.reduce((sum, block) => sum + Buffer.byteLength(block.text), 0);
  assert.ok(bytes <= DESIGN_MD_PROSE_LIMITS.bytes, String(bytes));
  assert.ok(total.length < 40);
  assert.ok(total[total.length - 1]!.text.endsWith("…"));
});
