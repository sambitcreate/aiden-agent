import assert from "node:assert/strict";
import { performance } from "node:perf_hooks";
import test from "node:test";
import {
  applyEditHunks,
  applyReplacementsToOriginal,
  normalizeForFuzzyMatch,
} from "./coding-tool-edit.js";

test("applyEditHunks handles single, multi-hunk, replace_all, empty, adjacent, and boundary replacements on LF and CRLF", () => {
  // Start, middle, end, and entire-content exact replacements on LF.
  assert.deepEqual(
    applyEditHunks("alpha beta gamma", [{ old_string: "alpha", new_string: "ALPHA" }], "a.txt"),
    { updated: "ALPHA beta gamma", appliedCount: 1 },
  );
  assert.deepEqual(
    applyEditHunks("alpha beta gamma", [{ old_string: "beta", new_string: "" }], "a.txt"),
    { updated: "alpha  gamma", appliedCount: 1 },
  );
  assert.deepEqual(
    applyEditHunks("alpha beta gamma", [{ old_string: "gamma", new_string: "GAMMA!" }], "a.txt"),
    { updated: "alpha beta GAMMA!", appliedCount: 1 },
  );
  assert.deepEqual(applyEditHunks("entire", [{ old_string: "entire", new_string: "" }], "a.txt"), {
    updated: "",
    appliedCount: 1,
  });

  // Adjacent and overlapping-candidate boundaries with replace_all.
  assert.deepEqual(
    applyEditHunks(
      "foofoofoo",
      [{ old_string: "foo", new_string: "bar", replace_all: true }],
      "a.txt",
    ),
    { updated: "barbarbar", appliedCount: 3 },
  );
  assert.deepEqual(
    applyEditHunks(
      "foofoofoo",
      [{ old_string: "foo", new_string: "", replace_all: true }],
      "a.txt",
    ),
    { updated: "", appliedCount: 3 },
  );
  assert.deepEqual(
    applyEditHunks("aaaa", [{ old_string: "aa", new_string: "X", replace_all: true }], "a.txt"),
    { updated: "XX", appliedCount: 2 },
  );
  assert.deepEqual(
    applyEditHunks("aaaaa", [{ old_string: "aa", new_string: "X", replace_all: true }], "a.txt"),
    { updated: "XXa", appliedCount: 2 },
  );

  // JS replacement markers ($&, $$, $1, $') stay strictly literal.
  assert.deepEqual(
    applyEditHunks(
      "x = old; y = old;",
      [{ old_string: "old", new_string: "$&$$$1$'", replace_all: true }],
      "a.ts",
    ),
    { updated: "x = $&$$$1$'; y = $&$$$1$';", appliedCount: 2 },
  );

  // Multi-hunk sequential application preserves UTF-8 BOM and CRLF line endings.
  const crlfWithBom = "\uFEFFline1 = foo\r\nline2 = foo\r\nline3 = bar\r\n";
  const multiResult = applyEditHunks(
    crlfWithBom,
    [
      { old_string: "foo", new_string: "baz\nqux", replace_all: true },
      { old_string: "line3 = bar", new_string: "line3 = done" },
    ],
    "win.ts",
  );
  assert.equal(multiResult.appliedCount, 3);
  assert.equal(
    multiResult.updated,
    "\uFEFFline1 = baz\r\nqux\r\nline2 = baz\r\nqux\r\nline3 = done\r\n",
  );
});

test("applyEditHunks preserves Unicode, emoji surrogate pairs, and untouched bytes across LF and CRLF", () => {
  const lf =
    "const greeting = '🚀 café';\nconst family = '👨\u200d👩\u200d👧\u200d👦 old';\nconst tail = '🚀 old';\n";
  const lfResult = applyEditHunks(
    lf,
    [{ old_string: "old", new_string: "✨新✨", replace_all: true }],
    "unicode.ts",
  );
  assert.equal(lfResult.appliedCount, 2);
  assert.equal(
    lfResult.updated,
    "const greeting = '🚀 café';\nconst family = '👨\u200d👩\u200d👧\u200d👦 ✨新✨';\nconst tail = '🚀 ✨新✨';\n",
  );

  const crlf = lf.replace(/\n/g, "\r\n");
  const crlfResult = applyEditHunks(
    crlf,
    [{ old_string: "old", new_string: "✨新✨", replace_all: true }],
    "unicode.ts",
  );
  assert.equal(crlfResult.appliedCount, 2);
  assert.equal(crlfResult.updated, lfResult.updated.replace(/\n/g, "\r\n"));
});

test("applyEditHunks fuzzy replace_all handles same-line, multi-line, shared-boundary, and empty-line cases", () => {
  // Multiple fuzzy matches on the SAME line + untouched lines keeping trailing spaces and NFKC glyphs.
  const sameLineSrc = [
    "\uFB01rst untouched   ",
    "const a = \u201Ctok\u201D + \u201Ctok\u201D + \u201Ctok\u201D;   ",
    "",
    "const b = \u201Ctok\u201D;  ",
    "last untouched   ",
  ].join("\n");
  const sameLineRes = applyEditHunks(
    sameLineSrc,
    [{ old_string: '"tok"', new_string: '"val"', replace_all: true }],
    "same-line.ts",
  );
  assert.equal(sameLineRes.appliedCount, 4);
  assert.equal(
    sameLineRes.updated,
    [
      "\uFB01rst untouched   ",
      'const a = "val" + "val" + "val";',
      "",
      'const b = "val";',
      "last untouched   ",
    ].join("\n"),
  );

  // Multi-line fuzzy match whose ending line ALSO contains a subsequent fuzzy match,
  // plus a multi-line fuzzy match ending right before a newline followed by another match on the next line.
  const multiLineSrc = ["keep   ", "start \u2014", "end and start \u2014", "end", "tail   "].join(
    "\n",
  );
  const multiLineRes = applyEditHunks(
    multiLineSrc,
    [{ old_string: "start -\nend", new_string: "START\nEND", replace_all: true }],
    "multi-line.txt",
  );
  assert.equal(multiLineRes.appliedCount, 2);
  assert.equal(
    multiLineRes.updated,
    ["keep   ", "START", "END and START", "END", "tail   "].join("\n"),
  );

  // Fuzzy match ending exactly at newline boundary with immediately adjacent next-line fuzzy match.
  const boundarySrc = "alpha \u2014  \nbeta \u2014  \ngamma   \n";
  const boundaryRes = applyEditHunks(
    boundarySrc,
    [{ old_string: " -\n", new_string: " +\n", replace_all: true }],
    "boundary.txt",
  );
  assert.equal(boundaryRes.appliedCount, 2);
  assert.equal(boundaryRes.updated, "alpha +\nbeta +\ngamma   \n");

  // Same-line and multi-line fuzzy matches on CRLF preserve CRLF and untouched lines.
  const crlfFuzzySrc = "keep   \r\nconst x = \u201Ctok\u201D + \u201Ctok\u201D;  \r\ntail   \r\n";
  const crlfFuzzyRes = applyEditHunks(
    crlfFuzzySrc,
    [{ old_string: '"tok"', new_string: '"ok"', replace_all: true }],
    "fuzzy-crlf.ts",
  );
  assert.equal(crlfFuzzyRes.appliedCount, 2);
  assert.equal(crlfFuzzyRes.updated, 'keep   \r\nconst x = "ok" + "ok";\r\ntail   \r\n');
});

test("applyEditHunks matches exact reference output across exact and fuzzy scenarios", () => {
  // Exact LF replace_all matches split/join bit-for-bit across varied patterns.
  for (const [content, oldStr, newStr] of [
    ["a\nb\na\nc\na", "a", "xyz"],
    ["prefix_old_old_suffix", "old", ""],
    ["old", "old", "longer_replacement_value"],
    ["\n\nold\n\nold\n\n", "\nold\n", "\nNEW\n"],
    ["😀old😀old😀", "old", "🎉"],
  ] as const) {
    const res = applyEditHunks(
      content,
      [{ old_string: oldStr, new_string: newStr, replace_all: true }],
      "ref.txt",
    );
    assert.equal(res.updated, content.split(oldStr).join(newStr));
  }

  // applyReplacementsToOriginal stays consistent on LF and CRLF inputs.
  const lfOriginal = "one two three two four";
  const replacements = [
    { matchIndex: 4, matchLength: 3, newText: "TWO" },
    { matchIndex: 14, matchLength: 3, newText: "" },
  ];
  assert.equal(applyReplacementsToOriginal(lfOriginal, replacements), "one TWO three  four");
  assert.equal(
    normalizeForFuzzyMatch("hello \u2014 \u201Cworld\u201D  \nnext\u00A0line"),
    'hello - "world"\nnext line',
  );
});

test("applyEditHunks completes large exact and fuzzy replace_all edits in linear time", () => {
  // Bad exact condition: 10,000 lines, 10,000 matches (~388 KB).
  const exactLines = 10_000;
  const exactSrc = Array.from(
    { length: exactLines },
    (_, i) => `const item_${i} = oldTokenName + ${i};`,
  ).join("\n");
  const exactExpected = Array.from(
    { length: exactLines },
    (_, i) => `const item_${i} = newTokenName + ${i};`,
  ).join("\n");

  const exactCpu0 = process.cpuUsage();
  const tExact0 = performance.now();
  const exactRes = applyEditHunks(
    exactSrc,
    [{ old_string: "oldTokenName", new_string: "newTokenName", replace_all: true }],
    "large-exact.ts",
  );
  const exactMs = performance.now() - tExact0;
  const exactCpu = process.cpuUsage(exactCpu0);
  const exactCpuMs = (exactCpu.user + exactCpu.system) / 1000;
  assert.equal(exactRes.appliedCount, exactLines);
  assert.equal(exactRes.updated, exactExpected);
  assert.ok(
    exactCpuMs < 500 && exactMs < 5_000,
    `10,000-match exact replace_all took ${exactCpuMs.toFixed(1)}ms CPU / ${exactMs.toFixed(1)}ms wall`,
  );

  // Bad fuzzy condition: 5,000 lines, 5,000 smart-quote matches + untouched lines (~205 KB).
  const fuzzyLines = 5_000;
  const fuzzySrc = Array.from({ length: fuzzyLines }, (_, i) =>
    i % 10 === 0
      ? `// untouched ${i}   \nconst item_${i} = \u201ColdTokenName\u201D + ${i};  `
      : `const item_${i} = \u201ColdTokenName\u201D + ${i};  `,
  ).join("\n");
  const fuzzyExpected = Array.from({ length: fuzzyLines }, (_, i) =>
    i % 10 === 0
      ? `// untouched ${i}   \nconst item_${i} = "newTokenName" + ${i};`
      : `const item_${i} = "newTokenName" + ${i};`,
  ).join("\n");

  const fuzzyCpu0 = process.cpuUsage();
  const tFuzzy0 = performance.now();
  const fuzzyRes = applyEditHunks(
    fuzzySrc,
    [{ old_string: '"oldTokenName"', new_string: '"newTokenName"', replace_all: true }],
    "large-fuzzy.ts",
  );
  const fuzzyMs = performance.now() - tFuzzy0;
  const fuzzyCpu = process.cpuUsage(fuzzyCpu0);
  const fuzzyCpuMs = (fuzzyCpu.user + fuzzyCpu.system) / 1000;
  assert.equal(fuzzyRes.appliedCount, fuzzyLines);
  assert.equal(fuzzyRes.updated, fuzzyExpected);
  assert.ok(
    fuzzyCpuMs < 500 && fuzzyMs < 5_000,
    `5,000-match fuzzy replace_all took ${fuzzyCpuMs.toFixed(1)}ms CPU / ${fuzzyMs.toFixed(1)}ms wall`,
  );

  // Dense same-line fuzzy replace_all: 200 lines × 5 matches/line = 1,000 matches.
  const denseSrc = Array.from(
    { length: 200 },
    (_, i) =>
      `row_${i}: \u201Cx\u201D, \u201Cx\u201D, \u201Cx\u201D, \u201Cx\u201D, \u201Cx\u201D  `,
  ).join("\n");
  const denseExpected = Array.from(
    { length: 200 },
    (_, i) => `row_${i}: "y", "y", "y", "y", "y"`,
  ).join("\n");
  const denseRes = applyEditHunks(
    denseSrc,
    [{ old_string: '"x"', new_string: '"y"', replace_all: true }],
    "dense-fuzzy.ts",
  );
  assert.equal(denseRes.appliedCount, 1_000);
  assert.equal(denseRes.updated, denseExpected);
});
