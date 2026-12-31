import assert from "node:assert/strict";
import test from "node:test";
import * as React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import ReactMarkdown from "react-markdown";
import {
  advanceStreamingRevealGate,
  INITIAL_STREAMING_REVEAL_GATE,
  lastStreamingRevealBoundary,
  scanStreamingRevealBoundary,
  INITIAL_STREAMING_REVEAL_BOUNDARY_SCAN,
  STREAMING_REVEAL_FALLBACK_MS,
  STREAMING_REVEAL_HANDOFF_MS,
  STREAMING_REVEAL_MAX_WAIT_MS,
  STREAMING_REVEAL_RELEASE_MS,
  parseStreamingReveal,
  StreamingRevealParser,
  IncrementalMarkdownBlockSplitter,
  splitMarkdownBlocks,
  type StreamingRevealGate,
  splitStreamingRevealUnit,
  streamingRevealHandoffDelay,
} from "./streaming-reveal.js";

function units(text: string, complete = false) {
  return parseStreamingReveal(text, complete).flatMap((block) =>
    block.units.map((unit) => ({ block: block.kind, ...unit })),
  );
}

function renderChunkedMarkdown(chunks: string[]): string {
  return renderToStaticMarkup(
    React.createElement(
      "p",
      null,
      chunks.map((chunk, index) => {
        const parts = splitStreamingRevealUnit(chunk);
        return React.createElement(
          "span",
          { key: index },
          parts.leadingWhitespace,
          parts.markdown
            ? React.createElement(ReactMarkdown, {
                components: {
                  p: ({ children }) => React.createElement(React.Fragment, null, children),
                },
                children: parts.markdown,
              })
            : null,
          parts.trailingWhitespace,
        );
      }),
    ),
  );
}

test("keeps previously emitted prose units prefix-stable as text grows", () => {
  const first = units(
    "This is a sufficiently long opening sentence that can settle naturally. A second thought",
  );
  const next = units(
    "This is a sufficiently long opening sentence that can settle naturally. A second thought keeps growing.",
  );

  assert.ok(first.length > 0);
  assert.deepEqual(next.slice(0, first.length), first);
});

test("holds a short local-model fragment until completion, then reveals it exactly", () => {
  const partial = units("9.9 is larger than ");
  const complete = units("9.9 is larger than 9.11.", true);

  assert.deepEqual(partial, []);
  assert.equal(complete.map((unit) => unit.text).join(""), "9.9 is larger than 9.11.");
});

test("preserves spaces and newlines outside independently parsed Markdown chunks", () => {
  const html = renderChunkedMarkdown([
    "Rain falls softly ",
    "on thirsty earth.\n",
    "It taps gently against ",
    "windowpanes.",
  ]);

  assert.match(html, /softly <\/span><span>on/u);
  assert.match(html, /earth\.\n<\/span><span>It/u);
  assert.match(html, /against <\/span><span>windowpanes/u);
  assert.doesNotMatch(html, /softly<\/span><span>on|against<\/span><span>windowpanes/u);
});

test("withholds ambiguous starters while previewing open code with a stable block", () => {
  assert.deepEqual(units("#"), []);
  assert.deepEqual(units("1."), []);

  const beforeClosingFence = units("```ts\nconst answer = 1;\n");
  const openClosingFence = units("```ts\nconst answer = 1;\n```");
  const closedClosingFence = units("```ts\nconst answer = 1;\n```\n");
  assert.deepEqual(openClosingFence, beforeClosingFence);
  assert.equal(closedClosingFence[0]?.id, beforeClosingFence[0]?.id);
  assert.equal(closedClosingFence[0]?.text, beforeClosingFence[0]?.text);
  assert.equal(beforeClosingFence[0]?.text, "```ts\nconst answer = 1;\n```\n");
  // While open, the fence exposes its raw code so it can render unhighlighted;
  // once it closes the same code is marked settled, ready to highlight in place.
  assert.deepEqual(beforeClosingFence[0]?.openCode, { code: "const answer = 1;\n", lang: "ts" });
  assert.equal(closedClosingFence[0]?.openCode, undefined);
  assert.deepEqual(closedClosingFence[0]?.fence, beforeClosingFence[0]?.openCode);
  assert.deepEqual(units("~~~\nplain\n")[0]?.openCode, { code: "plain\n" });

  const longerFence = units("````md\n```not a closing fence\n````");
  assert.equal(longerFence[0]?.text, "````md\n```not a closing fence\n````\n");

  const completedCode = units("```ts\nconst answer = 1;\n```", true);
  assert.equal(completedCode.length, 1);
  assert.equal(completedCode[0]?.block, "markdown");
  assert.equal(completedCode[0]?.text, "```ts\nconst answer = 1;\n```");
});

test("reveals lists and tables atomically with their canonical Markdown source", () => {
  const growingList = units("- Read files\n  - Note details");
  const extendedList = units("- Read files\n  - Note details\n- Run tests");
  assert.equal(growingList.length, 1);
  assert.equal(growingList[0]?.id, extendedList[0]?.id);
  assert.equal(growingList[0]?.text, "- Read files\n  - Note details");
  assert.equal(extendedList[0]?.text, "- Read files\n  - Note details\n- Run tests");

  const listSource = "- Read files\n  - Note details\n- Run tests\n\n";
  const list = units(listSource);
  assert.deepEqual(
    list.map((unit) => [unit.block, unit.text]),
    [["markdown", listSource.slice(0, -1)]],
  );

  const tableSource = "| Name | State |\n| --- | --- |\n| Build | Done |\n";
  const table = units(tableSource, true);
  assert.equal(table.length, 1);
  assert.equal(table[0]?.block, "markdown");
  assert.equal(table[0]?.text, tableSource);
});

test("holds potential table headers through separator and row arrival", () => {
  const header = units("| Name | State |\n");
  const partialSeparator = units("| Name | State |\n| ---");
  const separator = units("| Name | State |\n| --- | --- |\n");
  const row = units("| Name | State |\n| --- | --- |\n| Build | Done |\n");

  assert.deepEqual(header, []);
  assert.deepEqual(partialSeparator, []);
  assert.equal(separator.length, 1);
  assert.equal(row.length, 1);
  assert.equal(separator[0]?.id, row[0]?.id);
  assert.equal(separator[0]?.text, "| Name | State |\n| --- | --- |\n");
  assert.equal(row[0]?.text, "| Name | State |\n| --- | --- |\n| Build | Done |\n");
  const complete = units("| Name | State |\n| --- | --- |\n| Build | Done |\n", true);
  assert.equal(complete.length, 1);
  assert.equal(complete[0]?.block, "markdown");
});

test("never retracts prose when a later pipe makes the open line ambiguous", () => {
  const text = "A complete sentence. | maybe a table later\nSecond line";
  let previous: ReturnType<typeof units> = [];
  for (let end = 1; end <= text.length; end += 1) {
    const next = units(text.slice(0, end));
    assert.deepEqual(next.slice(0, previous.length), previous, text.slice(0, end));
    previous = next;
  }
});

test("does not emit an inline Markdown group with an unmatched delimiter", () => {
  const partial = units(
    "This sentence is long enough to reveal but ends with an unfinished **bold phrase that continues ",
  );
  assert.equal(
    partial.some((unit) => unit.text.includes("unfinished **")),
    false,
  );

  const settled = units(
    "This sentence is long enough to reveal and ends with a finished **bold phrase** naturally. ",
  );
  assert.ok(settled.length > 0);
});

test("holds italic, strike, link, and multiline markup until it balances", () => {
  const prefixes = [
    "A sufficiently long sentence ending in *unfinished italic formatting ",
    "A sufficiently long sentence ending in ~~unfinished strike formatting ",
    "A sufficiently long sentence ending in [unfinished link text",
    "A sufficiently long sentence ending in [link text](https://example.com",
    "A sufficiently long first line with *emphasis that\ncontinues on the next line ",
  ];
  for (const prefix of prefixes) {
    assert.equal(
      units(prefix).some((unit) => /unfinished|emphasis that/u.test(unit.text)),
      false,
      prefix,
    );
  }

  const multiline =
    "A sufficiently long first line with *emphasis that\ncontinues on the next line* and settles. ";
  assert.ok(units(multiline).length > 0);
});

test("completion flushes the prose remainder", () => {
  assert.equal(units("Short remainder").length, 0);
  const longOpenProse =
    "This intentionally unpunctuated local model response keeps producing enough words to reveal a stable group before completion ";
  assert.ok(units(longOpenProse).length > 0);
  assert.equal(units("Short remainder", true).length, 1);
});

test("completion never drops valid inline code, math, links, or intraword underscores", () => {
  const samples = [
    "Use `a*b` now.",
    "Visit [docs](https://example.com/a_b) now.",
    "Price is `$5` today.",
    "Use file_name now.",
    "Math $x_1$ is useful.",
    "Display $$ E = mc ",
  ];
  for (const sample of samples) {
    assert.equal(
      units(sample, true)
        .map((unit) => unit.text)
        .join(""),
      sample,
    );
  }
});

const streaming = { complete: false, reducedMotion: false };

/** Drives the gate the way the renderer does: on each delta and at `nextAt`. */
function releasesFor(deltas: { at: number; text: string }[], end: number) {
  let gate: StreamingRevealGate = INITIAL_STREAMING_REVEAL_GATE;
  let content = "";
  let nextAt: number | null = null;
  const releases: { at: number; text: string }[] = [];
  const step = (now: number) => {
    const result = advanceStreamingRevealGate(gate, { content, ...streaming }, now);
    if (result.gate.text !== gate.text) releases.push({ at: now, text: result.gate.text });
    gate = result.gate;
    nextAt = result.nextAt;
  };
  let index = 0;
  for (let now = 0; now <= end; now += 1) {
    let changed = false;
    while (index < deltas.length && deltas[index]!.at === now) {
      content += deltas[index]!.text;
      index += 1;
      changed = true;
    }
    if (changed || (nextAt !== null && now >= nextAt)) step(now);
  }
  return { releases, content };
}

test("new text joins at block boundaries, no more than once per release interval", () => {
  const response = [
    "Here is the plan. It has a few steps.\n\n",
    "## Steps\n\n",
    "- Read files\n- Note details\n- Run tests\n\n",
    "| a | b |\n| --- | --- |\n| 1 | 2 |\n| 3 | 4 |\n\n",
    "```ts\nconst a = 1;\n\nconst b = 2;\n```\n\n",
    "Final words with `code` and **bold**. Done!\n\n",
  ].join("");
  // A fast model: four characters every 16ms.
  const deltas = [];
  for (let offset = 0; offset < response.length; offset += 4) {
    deltas.push({ at: (offset / 4) * 16, text: response.slice(offset, offset + 4) });
  }
  const { releases } = releasesFor(deltas, deltas[deltas.length - 1]!.at + 2_000);
  assert.ok(releases.length > 3, "the reply arrives in several steps");
  assert.equal(releases[releases.length - 1]!.text, response, "and all of it arrives");
  for (let index = 1; index < releases.length; index += 1) {
    assert.ok(
      releases[index]!.at - releases[index - 1]!.at >= STREAMING_REVEAL_RELEASE_MS,
      `release ${index} waits for the interval`,
    );
  }
  // What is on screen only ever grows: every block keeps its place and text.
  for (let index = 1; index < releases.length; index += 1) {
    const before = parseStreamingReveal(releases[index - 1]!.text).flatMap((block) => block.units);
    const after = parseStreamingReveal(releases[index]!.text).flatMap((block) => block.units);
    before.forEach((unit, position) => {
      assert.equal(after[position]?.id, unit.id);
      assert.ok(after[position]!.text.startsWith(unit.text), `"${unit.text}" is never retracted`);
    });
  }
});

test("boundaries are whole paragraphs, list items, table rows, and code lines", () => {
  const cases: [string, string][] = [
    ["Para one.\n\nPara two is still", "Para one.\n\n"],
    // A heading waits for the paragraph under it.
    ["## Title\n\nBody starts", ""],
    ["## Title\n\nBody.\n\n", "## Title\n\nBody.\n\n"],
    // Each item joins once the next one starts.
    ["- a\n- b\n- c", "- a\n- b\n"],
    ["## Steps\n- a\n- b", "## Steps\n- a\n"],
    // A table joins with its first body row, then a row at a time.
    ["| h | k |\n| --- | --- |\n", ""],
    ["| h | k |\n| --- | --- |\n| 1 | 2 |\n| 3 |", "| h | k |\n| --- | --- |\n| 1 | 2 |\n"],
    // An open fence grows by finished lines; a blank line inside it is code.
    ["```ts\n", ""],
    ["```ts\nconst a = 1;\n\nconst b", "```ts\nconst a = 1;\n\n"],
    ["```ts\na\n```\n", "```ts\na\n```\n"],
    ["No line has ended yet", ""],
  ];
  for (const [text, released] of cases) {
    assert.equal(text.slice(0, lastStreamingRevealBoundary(text)), released, JSON.stringify(text));
  }
});

test("a scan resumed chunk by chunk finds the same boundary as a full scan", () => {
  const response = [
    "Intro line.\n\n## Steps\n\n- one\n- two\n  continued\n- three\n\n",
    "| h | k |\n| --- | --- |\n| 1 | 2 |\n| 3 | 4 |\n\nAfter the table.\n\n",
    "````md\n```ts\ninner\n```\n\nstill code\n````\n\n1. first\n2) second\n\nEnd.",
  ].join("");
  for (const size of [1, 2, 3, 5, 8, 13, 40]) {
    let scan = INITIAL_STREAMING_REVEAL_BOUNDARY_SCAN;
    for (let end = size; end < response.length + size; end += size) {
      const prefix = response.slice(0, end);
      const result = scanStreamingRevealBoundary(scan, prefix);
      assert.equal(
        result.boundary,
        lastStreamingRevealBoundary(prefix),
        `${size}: ${JSON.stringify(prefix)}`,
      );
      scan = result.scan;
    }
  }
  // A replaced text starts the scan over rather than trusting the old lines.
  const scanned = scanStreamingRevealBoundary(
    INITIAL_STREAMING_REVEAL_BOUNDARY_SCAN,
    "```ts\na\n",
  ).scan;
  assert.equal(
    scanStreamingRevealBoundary(scanned, "Plain.\n\nMore").boundary,
    "Plain.\n\n".length,
  );
});

test("text a tool step closed joins whole at the next release, not at once", () => {
  const content = "Checked the config.\n\nNow reading the file that defines";
  const shown = advanceStreamingRevealGate(
    INITIAL_STREAMING_REVEAL_GATE,
    { content, ...streaming },
    0,
  );
  assert.equal(shown.gate.text, "Checked the config.\n\n");
  const closed = { content, ...streaming, closed: true };
  const waiting = advanceStreamingRevealGate(shown.gate, closed, 100);
  assert.equal(waiting.gate.text, "Checked the config.\n\n", "the release interval still holds");
  assert.equal(waiting.nextAt, STREAMING_REVEAL_RELEASE_MS);
  const joined = advanceStreamingRevealGate(waiting.gate, closed, waiting.nextAt!);
  assert.equal(
    joined.gate.text,
    content,
    "then the unfinished sentence joins without the longest wait",
  );
  assert.equal(joined.nextAt, null);
});

test("a tail with no boundary waits, then joins after the longest wait", () => {
  const content = "Intro.\n\n## Next section";
  let { gate, nextAt } = advanceStreamingRevealGate(
    INITIAL_STREAMING_REVEAL_GATE,
    { content, ...streaming },
    0,
  );
  assert.equal(gate.text, "Intro.\n\n");
  ({ gate, nextAt } = advanceStreamingRevealGate(gate, { content, ...streaming }, 500));
  assert.equal(gate.text, "Intro.\n\n", "an unfinished heading waits");
  assert.equal(nextAt, STREAMING_REVEAL_MAX_WAIT_MS);
  ({ gate, nextAt } = advanceStreamingRevealGate(gate, { content, ...streaming }, nextAt!));
  assert.equal(gate.text, content);
  assert.equal(nextAt, null);
});

test("the end of the text releases everything at once", () => {
  const first = advanceStreamingRevealGate(
    INITIAL_STREAMING_REVEAL_GATE,
    { content: "One.\n\nTwo", ...streaming },
    0,
  ).gate;
  const content = "One.\n\nTwo.\n\n```ts\nopen";
  const { gate, nextAt } = advanceStreamingRevealGate(
    first,
    { content, complete: true, reducedMotion: false },
    1,
  );
  assert.equal(gate.text, content);
  assert.equal(nextAt, null);
});

test("reduced motion releases unfinished text whole, but no more often than the reveal", () => {
  const reduced = { complete: false, reducedMotion: true };
  let { gate, nextAt } = advanceStreamingRevealGate(
    INITIAL_STREAMING_REVEAL_GATE,
    { content: "One.\n\nTwo", ...reduced },
    0,
  );
  assert.equal(gate.text, "One.\n\nTwo", "the first text shows at once, unfinished tail included");
  assert.equal(nextAt, null);

  const grown = "One.\n\nTwo.\n\n```ts\nopen";
  ({ gate, nextAt } = advanceStreamingRevealGate(gate, { content: grown, ...reduced }, 50));
  assert.equal(gate.text, "One.\n\nTwo", "a token right after a release waits for the cadence");
  assert.equal(nextAt, STREAMING_REVEAL_RELEASE_MS);

  ({ gate, nextAt } = advanceStreamingRevealGate(gate, { content: grown, ...reduced }, nextAt!));
  assert.equal(gate.text, grown, "the wait ends with all the text, unclosed code fence included");
  assert.equal(nextAt, null);

  const finished = `${grown}\n\`\`\``;
  ({ gate, nextAt } = advanceStreamingRevealGate(
    gate,
    { content: finished, complete: true, reducedMotion: true },
    STREAMING_REVEAL_RELEASE_MS + 1,
  ));
  assert.equal(gate.text, finished, "the end of the turn never waits");
  assert.equal(nextAt, null);
});

test("a reply that is replaced rather than extended starts the gate over", () => {
  const shown = advanceStreamingRevealGate(
    INITIAL_STREAMING_REVEAL_GATE,
    { content: "First answer.\n\nMore", ...streaming },
    0,
  ).gate;
  const { gate } = advanceStreamingRevealGate(
    shown,
    { content: "Retry.\n\nThen", ...streaming },
    10,
  );
  assert.equal(gate.text, "Retry.\n\n");
});

test("reduced motion removes the final handoff wait", () => {
  assert.equal(streamingRevealHandoffDelay(true), 0);
  assert.equal(streamingRevealHandoffDelay(false), STREAMING_REVEAL_HANDOFF_MS);
  assert.ok(STREAMING_REVEAL_FALLBACK_MS > STREAMING_REVEAL_HANDOFF_MS * 5);
});

test("incremental parsing matches a full parse at every streamed prefix", () => {
  const response = [
    "Here is the plan. It has a few steps.\n\n",
    "## Steps\n\n",
    "- Read files\n  - Note details\n- Run tests\n\n",
    "1. First\n\n2. Second after a gap\n\n",
    "| a | b |\n| - | - |\n| 1 | 2 |\n\n",
    "```ts\nconst a = 1;\n\nconst b = 2;\n```\n\n",
    "> quoted line\n\n",
    "$$\nx^2\n$$\n\n",
    "Final words with `code` and **bold**. Done!",
  ].join("");
  const parser = new StreamingRevealParser();
  for (let end = 1; end <= response.length; end += 1) {
    const prefix = response.slice(0, end);
    assert.deepEqual(parser.parse(prefix), parseStreamingReveal(prefix), `prefix ${end}`);
  }
  assert.deepEqual(parser.parse(response, true), parseStreamingReveal(response, true));
});

test("incremental parsing starts over when the text is not an append", () => {
  const parser = new StreamingRevealParser();
  parser.parse("First paragraph.\n\nSecond paragraph.\n\nThird");
  const replaced = "Different start.\n\nThen more.";
  assert.deepEqual(parser.parse(replaced), parseStreamingReveal(replaced));
  assert.deepEqual(parser.parse(""), []);
});

test("splitMarkdownBlocks splits safe top-level blocks and keeps fences/math intact across blank lines", () => {
  const blocks = splitMarkdownBlocks(
    "# Title\n\nIntro paragraph.\n\n```ts\nconst a = 1;\n\nconst b = 2;\n```\n\n$$\nx = 1\n\ny = 2\n$$\n\n- a\n- b\n\nDone.",
  );
  assert.ok(blocks);
  assert.deepEqual(
    blocks.map((block) => [block.key, block.text, block.committed]),
    [
      ["block:0", "# Title\n\n", true],
      ["block:9", "Intro paragraph.\n\n", true],
      ["block:27", "```ts\nconst a = 1;\n\nconst b = 2;\n```\n\n", true],
      ["block:65", "$$\nx = 1\n\ny = 2\n$$\n\n", true],
      ["block:85", "- a\n- b\n\n", true],
      ["block:94", "Done.", false],
    ],
  );
});

test("splitMarkdownBlocks falls back on reference links, footnotes, and unclosed HTML", () => {
  const fallbackCases = [
    "Read [notes][n].\n\n[n]: https://example.com",
    "Claim[^1]\n\n[^1]: source",
    "<!-- unclosed\n\ncomment -->\n\nAfter",
  ];
  for (const sample of fallbackCases) {
    assert.equal(splitMarkdownBlocks(sample), null, JSON.stringify(sample));
  }
});

test("splitMarkdownBlocks keeps loose lists and multi-paragraph indented code intact without aborting surrounding blocks", () => {
  const looseOrdered = splitMarkdownBlocks("Intro.\n\n1. First\n\n2. Second\n\n## After\n\nTail.");
  assert.ok(looseOrdered);
  assert.deepEqual(
    looseOrdered.map((b) => [b.key, b.text, b.committed, Boolean(b.looseList)]),
    [
      ["block:0", "Intro.\n\n", true, false],
      ["block:8", "1. First\n\n2. Second\n\n", true, true],
      ["block:29", "## After\n\n", true, false],
      ["block:39", "Tail.", false, false],
    ],
  );
  assert.deepEqual(looseOrdered[1]?.looseList, {
    ordered: true,
    start: 1,
    items: [
      { key: "item:8", start: 8, text: "First", committed: true },
      { key: "item:18", start: 18, text: "Second", committed: true },
    ],
  });

  const looseUnordered = splitMarkdownBlocks("- Item 1\n\n  Continued paragraph.\n\n- Item 2");
  assert.ok(looseUnordered);
  assert.equal(looseUnordered.length, 1);
  assert.equal(looseUnordered[0]?.committed, false);
  assert.deepEqual(looseUnordered[0]?.looseList, {
    ordered: false,
    start: 1,
    items: [
      { key: "item:0", start: 0, text: "Item 1\n\nContinued paragraph.", committed: true },
      { key: "item:34", start: 34, text: "Item 2", committed: false },
    ],
  });

  const indentedCode = splitMarkdownBlocks("Before.\n\n    code 1\n\n    code 2\n\nAfter.");
  assert.ok(indentedCode);
  assert.deepEqual(
    indentedCode.map((b) => [b.text, b.committed]),
    [
      ["Before.\n\n", true],
      ["    code 1\n\n    code 2\n\n", true],
      ["After.", false],
    ],
  );

  // Thematic break closes the preceding list instead of merging into it.
  const thematicBreak = splitMarkdownBlocks("- Item 1\n\n---\n\nAfter.");
  assert.ok(thematicBreak);
  assert.deepEqual(
    thematicBreak.map((b) => b.text),
    ["- Item 1\n\n", "---\n\n", "After."],
  );
});

test("splitMarkdownBlocks keeps complex lists as single blocks without aborting surrounding blocks", () => {
  const cases = [
    "- [x] Done\n\n- [ ] Todo\n\nAfter.",
    "- Dash\n\n* Star\n\nAfter.",
    "1. Line 1\nlazy wrap\n\n2. Item 2\n\nAfter.",
    "1. First\n\n\tindented\n\n2. Second\n\nAfter.",
  ];
  for (const sample of cases) {
    const blocks = splitMarkdownBlocks(sample);
    assert.ok(blocks, JSON.stringify(sample));
    assert.equal(blocks.length, 2, JSON.stringify(sample));
    assert.equal(blocks[0]?.looseList, undefined, JSON.stringify(sample));
    assert.equal(blocks[1]?.text, "After.", JSON.stringify(sample));
  }
});

test("IncrementalMarkdownBlockSplitter matches full splits across prefixes and preserves committed refs", () => {
  const response = [
    "First paragraph.\n\n",
    "## Section\n\n",
    "```ts\nconst x = 1;\n\nconst y = 2;\n```\n\n",
    "Tail paragraph.",
  ].join("");
  const splitter = new IncrementalMarkdownBlockSplitter();
  let previousCommitted: ReturnType<typeof splitMarkdownBlocks> = [];

  for (let end = 1; end <= response.length; end += 1) {
    const prefix = response.slice(0, end);
    const incremental = splitter.parse(prefix);
    assert.deepEqual(incremental, splitMarkdownBlocks(prefix), `prefix ${end}`);
    assert.ok(incremental);
    const committedNow = incremental.filter((block) => block.committed);
    if (previousCommitted && committedNow.length >= previousCommitted.length) {
      for (let i = 0; i < previousCommitted.length; i += 1) {
        if (i < committedNow.length - 1) {
          assert.equal(
            committedNow[i],
            previousCommitted[i],
            `committed block ${i} keeps reference identity at prefix ${end}`,
          );
        }
      }
    }
    previousCommitted = committedNow;
  }

  // Late link reference triggers fallback, and non-append resets cleanly.
  assert.equal(splitter.parse(`${response}\n\n[ref]: https://example.com`), null);
  assert.deepEqual(splitter.parse("Fresh.\n\nSecond."), splitMarkdownBlocks("Fresh.\n\nSecond."));
});

test("IncrementalMarkdownBlockSplitter matches full splits across every prefix of mixed loose lists and preserves committed item refs", () => {
  const response = [
    "Intro.\n\n",
    "1. First step\n\n",
    "   Extra detail.\n\n",
    "2. Second step\n\n",
    "3. Third step\n\n",
    "## After\n\n",
    "Done.",
  ].join("");
  const splitter = new IncrementalMarkdownBlockSplitter();
  let previousListBlockKey: string | null = null;
  let previousCommittedItems: ReturnType<typeof splitMarkdownBlocks> = [];

  for (let end = 1; end <= response.length; end += 1) {
    const prefix = response.slice(0, end);
    const incremental = splitter.parse(prefix);
    assert.deepEqual(incremental, splitMarkdownBlocks(prefix), `prefix ${end}`);
    assert.ok(incremental);
    const tail = incremental[incremental.length - 1];
    if (tail?.looseList && !tail.committed) {
      const committedItems = tail.looseList.items.filter((item) => item.committed);
      if (previousListBlockKey === tail.key && previousCommittedItems) {
        for (let i = 0; i < previousCommittedItems.length; i += 1) {
          assert.equal(
            committedItems[i],
            previousCommittedItems[i],
            `committed loose-list item ${i} keeps reference identity at prefix ${end}`,
          );
        }
      }
      previousListBlockKey = tail.key;
      previousCommittedItems = committedItems;
    } else {
      previousListBlockKey = null;
      previousCommittedItems = [];
    }
  }

  // Replacing an uncommitted multi-line string of shorter/equal length with a ref def must fall back.
  const fresh = new IncrementalMarkdownBlockSplitter();
  assert.ok(fresh.parse("a\nb\nc"));
  assert.equal(fresh.parse("[ref]: https://example.com\nfoo\nbar"), null);
});

test("IncrementalMarkdownBlockSplitter never mistakes half-typed `* **Bold**` bullets for dividers", () => {
  const samples = [
    "* First\n\n* **Bold**\n\n* Third\n\nAfter.",
    "- First\n\n- --flag\n\n- Third\n\nAfter.",
    "* First\n\n* * *\n\nAfter.",
  ];
  for (const sample of samples) {
    const splitter = new IncrementalMarkdownBlockSplitter();
    for (let end = 1; end <= sample.length; end += 1) {
      const prefix = sample.slice(0, end);
      assert.deepEqual(
        splitter.parse(prefix),
        splitMarkdownBlocks(prefix),
        `${JSON.stringify(sample)} prefix ${end} (${JSON.stringify(prefix)})`,
      );
    }
  }

  // Half-typed `* **` after a bullet stays inside the same uncommitted block, then forms one loose list.
  const splitter = new IncrementalMarkdownBlockSplitter();
  const partial = splitter.parse("* First\n\n* **");
  assert.ok(partial);
  assert.equal(partial.length, 1);
  assert.equal(partial[0]?.committed, false);

  const completed = splitter.parse("* First\n\n* **Bold**");
  assert.ok(completed);
  assert.equal(completed.length, 1);
  assert.deepEqual(
    completed[0]?.looseList?.items.map((item) => item.text),
    ["First", "**Bold**"],
  );
});

test("splitMarkdownBlocks treats only ASCII spaces/tabs as CommonMark blank lines (preserving U+00A0 NBSP)", () => {
  const nbspBetweenBullets = splitMarkdownBlocks("- first\n\u00a0\n- second");
  assert.ok(nbspBetweenBullets);
  assert.equal(nbspBetweenBullets.length, 1);
  assert.equal(nbspBetweenBullets[0]?.looseList, undefined);
  assert.equal(nbspBetweenBullets[0]?.text, "- first\n\u00a0\n- second");

  const nbspBetweenParas = splitMarkdownBlocks("Para 1\n\u00a0\nPara 2");
  assert.ok(nbspBetweenParas);
  assert.equal(nbspBetweenParas.length, 1);
  assert.equal(nbspBetweenParas[0]?.text, "Para 1\n\u00a0\nPara 2");

  const indentedNbspInLooseItem = splitMarkdownBlocks("- first\n  \u00a0\n\n- second");
  assert.ok(indentedNbspInLooseItem);
  assert.equal(indentedNbspInLooseItem.length, 1);
  assert.deepEqual(
    indentedNbspInLooseItem[0]?.looseList?.items.map((item) => item.text),
    ["first\n\u00a0", "second"],
  );
});

/** Reference inline-balance check used to verify exact parity of incremental prose parsing. */
function referenceInlineMarkupBalanced(value: string): boolean {
  let candidate = "";
  let index = 0;
  while (index < value.length) {
    const character = value[index]!;
    if (character === "\\") {
      candidate += "  ";
      index += Math.min(2, value.length - index);
      continue;
    }
    if (character === "`") {
      let runLength = 1;
      while (value[index + runLength] === "`") runLength += 1;
      const marker = "`".repeat(runLength);
      const closing = value.indexOf(marker, index + runLength);
      if (closing < 0) return false;
      candidate += " ".repeat(closing + runLength - index);
      index = closing + runLength;
      continue;
    }
    if (character === "$") {
      const runLength = value[index + 1] === "$" ? 2 : 1;
      const marker = "$".repeat(runLength);
      const closing = value.indexOf(marker, index + runLength);
      if (closing >= 0) {
        candidate += " ".repeat(closing + runLength - index);
        index = closing + runLength;
        continue;
      }
      if (runLength === 2) return false;
    }
    candidate += character;
    index += 1;
  }
  candidate = candidate.replace(/(?<=[\p{L}\p{N}])[*_](?=[\p{L}\p{N}])/gu, "");
  for (const token of ["**", "__", "~~"]) {
    const pieces = candidate.split(token);
    if ((pieces.length - 1) % 2 !== 0) return false;
    candidate = pieces.join("");
  }
  for (const token of ["*", "_"]) {
    if ((candidate.split(token).length - 1) % 2 !== 0) return false;
  }
  if (candidate.split("[").length - 1 !== candidate.split("]").length - 1) return false;
  if (candidate.includes("](")) {
    if (candidate.split("(").length - 1 !== candidate.split(")").length - 1) return false;
  }
  return true;
}

function referenceProseUnits(text: string, complete: boolean) {
  const sentenceEnders = new Set([".", "!", "?", "…"]);
  const trailingClosers = new Set(['"', "'", ")", "]", "”", "’"]);
  const result: { id: string; text: string; end: number }[] = [];
  let currentStart = 0;
  let pendingSentenceEnd = false;
  const emit = (end: number, force = false) => {
    if (end <= currentStart) return;
    const value = text.slice(currentStart, end);
    if (!force && !referenceInlineMarkupBalanced(value)) return;
    result.push({ id: `prose-${currentStart}-${end}`, text: value, end });
    currentStart = end;
    pendingSentenceEnd = false;
  };
  for (let index = 0; index < text.length; index += 1) {
    const character = text[index]!;
    if (character === "\n") {
      emit(index + 1);
      continue;
    }
    if (/\s/u.test(character) && index + 1 - currentStart >= 72) {
      emit(index + 1);
      continue;
    }
    if (/\s/u.test(character) && pendingSentenceEnd) {
      emit(index + 1);
      continue;
    }
    if (sentenceEnders.has(character)) {
      pendingSentenceEnd = true;
    } else if (!(pendingSentenceEnd && trailingClosers.has(character))) {
      pendingSentenceEnd = false;
    }
  }
  if (complete && currentStart < text.length) emit(text.length, complete);
  return result;
}

test("incremental prose inline-balance matches reference semantics across tricky Markdown and streaming prefixes", () => {
  const handCrafted = [
    "Consider files matching *.ts where the module exports a helper function that validates inputs and returns normalized state.",
    "Calculate 2 * 3 = 6 and then keep writing a very long sentence without another asterisk so it stays unbalanced until the end.",
    "Use foo_bar_baz and a*b*c and café_résumé and 𝐀*𝐁 and 𝐀_𝐁 in one long sentence that crosses seventy two characters cleanly.",
    "Escaped \\*star\\* and \\_under\\_ and \\`tick\\` and \\\\ double slash and \\$dollar and trailing \\",
    "Multi-backtick ``a`b`` and ``a``` and ``a```b` and `a`` and ```` and `a*b_c[d](e` done.",
    "Math $5 and *open $10 and $x_1$ and $$E = mc^2$$ and $$unclosed and $foo$$ and $foo$$bar$$ and $a$$$b$$ and $$$ and $$$$.",
    "Single dollar with backtick $5 and `code $10` and `more` and $a\\$b and $a\\$b*c.",
    "Cross-token merges: [a]__(__ and [a]_(_ and _**_**__ and ]**(** and ~**~** and ~__~__ and ]~~(~~ and ***foo**bar* and ****.",
    "Brackets and parens: ][ and )( and [text](https://example.com/a_(b)_c) and [text](unclosed and [a] (b and [a](b)(c.",
    "Surrogates: \\𝐀*b and 𝐀*\\b and 😀*😀 and 𝐀*b and a*𝐀 in one sentence.",
    'Sentence enders: Hello! "World." (Wait?) [Ok]… Next line\nwith *multiline\nemphasis* and ~~strike\nthrough~~.',
    "Non-ASCII whitespace:\u00a0word\u2003another\u3000sentence. Next\u00a0one\u00a0with\u00a0lots\u00a0of\u00a0words\u00a0to\u00a0cross\u00a0seventy\u00a0two\u00a0characters\u00a0here.",
  ];

  // Check every 1-character streaming prefix on every hand-crafted single-paragraph sample.
  for (const sample of handCrafted) {
    const parser = new StreamingRevealParser();
    for (let end = 1; end <= sample.length; end += 1) {
      const prefix = sample.slice(0, end);
      for (const complete of [false, true]) {
        const expected = referenceProseUnits(prefix, complete);
        const actual = parseStreamingReveal(prefix, complete).flatMap((block) => block.units);
        assert.deepEqual(
          actual,
          expected,
          `prefix mismatch (complete=${complete}): ${JSON.stringify(prefix)}`,
        );
      }
      assert.deepEqual(
        parser.parse(prefix, false).flatMap((block) => block.units),
        referenceProseUnits(prefix, false),
        `streaming mismatch: ${JSON.stringify(prefix)}`,
      );
    }
  }

  // Deterministic differential fuzz over 250 single-line prose strings with dense inline syntax.
  let seed = 0x51a7f00d;
  const nextRand = () => {
    seed = (seed * 1664525 + 1013904223) >>> 0;
    return seed / 0x100000000;
  };
  const alphabet = [
    "a",
    "b",
    "1",
    " ",
    " ",
    " ",
    ".",
    "!",
    ")",
    '"',
    "\\",
    "`",
    "$",
    "*",
    "_",
    "~",
    "[",
    "]",
    "(",
    "é",
    "𝐀",
    "\u00a0",
  ];
  for (let trial = 0; trial < 250; trial += 1) {
    const length = 20 + Math.floor(nextRand() * 140);
    let sample = "Prose ";
    for (let i = 0; i < length; i += 1) {
      sample += alphabet[Math.floor(nextRand() * alphabet.length)]!;
    }
    for (const complete of [false, true]) {
      const expected = referenceProseUnits(sample, complete);
      const actual = parseStreamingReveal(sample, complete).flatMap((block) => block.units);
      assert.deepEqual(
        actual,
        expected,
        `fuzz trial ${trial} (complete=${complete}): ${JSON.stringify(sample)}`,
      );
    }
  }
});

test("open paragraphs with unmatched inline markers parse linearly across streaming releases", () => {
  const filler =
    "the module exports a helper function that validates inputs and returns normalized state ";
  const makeParagraph = (prefix: string, targetLength: number) =>
    (prefix + filler.repeat(Math.ceil(targetLength / filler.length))).slice(0, targetLength);

  const unbalancedCases = [
    makeParagraph("Consider files matching *.ts where ", 10_000),
    makeParagraph("Consider files matching *.ts where ", 20_000),
    makeParagraph("Calculate 2 * 3 = 6 while explaining how ", 10_000),
    makeParagraph("Open inline code `const value = 1 and ", 10_000),
    makeParagraph("Open display math $$E = mc^2 where ", 10_000),
    makeParagraph("Open link [documentation](https://example.com/path where ", 10_000),
  ];

  const startedAt = performance.now();
  for (const sample of unbalancedCases) {
    assert.deepEqual(parseStreamingReveal(sample, false), []);
    const completed = parseStreamingReveal(sample, true).flatMap((block) => block.units);
    assert.equal(completed.map((unit) => unit.text).join(""), sample);
  }

  // 50 incremental streaming releases of a 10 KB paragraph with an unmatched `*.ts` asterisk.
  const streamed = makeParagraph("Consider files matching *.ts where ", 10_000);
  const parser = new StreamingRevealParser();
  for (let end = 200; end <= streamed.length; end += 200) {
    assert.deepEqual(parser.parse(streamed.slice(0, end), false), []);
  }
  const finalUnits = parser.parse(streamed, true).flatMap((block) => block.units);
  assert.equal(finalUnits.map((unit) => unit.text).join(""), streamed);

  const elapsedMs = performance.now() - startedAt;
  assert.ok(
    elapsedMs < 500,
    `expected linear-time parsing (<500ms) for 10KB/20KB unbalanced prose and 50 streaming releases, took ${elapsedMs.toFixed(1)}ms`,
  );
});
