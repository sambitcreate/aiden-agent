import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import * as React from "react";
import { act, cleanup, render } from "@testing-library/react";
import katex from "katex";
import { renderToStaticMarkup } from "react-dom/server";
import { Markdown, MarkdownContent } from "./markdown.js";
import {
  loadMarkdownMath,
  markdownMathPlugins,
  subscribeMarkdownMath,
  TYPESET_FORMULA_CACHE_LIMIT,
} from "../lib/markdown-math.js";

const MATH = "Euler: $e^{i\\pi} + 1 = 0$ and\n\n$$\n\\int_0^1 x\\,dx\n$$";

test("math renders as typed until KaTeX loads, then as KaTeX markup", async () => {
  const before = renderToStaticMarkup(<Markdown content={MATH} />);
  assert.doesNotMatch(before, /class="katex/u);
  assert.match(before, /e\^\{i\\pi\} \+ 1 = 0/u, "TeX source stays readable while loading");

  let notified = 0;
  const unsubscribe = subscribeMarkdownMath(() => {
    notified += 1;
  });
  // The stylesheet is a Vite asset; the renderer runtime loads it, Node cannot.
  // Starting the load here makes the mounted messages share it.
  const loading = loadMarkdownMath(async () => {});

  // Mounted messages: only messages that can hold math re-render on load, and
  // split-block rich-link budgets refresh when `$...$` stops being a link.
  const mathRichBudgetContent = [
    "$https://github.com/org/repo/pull/999$",
    ...Array.from(
      { length: 50 },
      (_, index) => `PR ${index + 1}: https://github.com/org/repo/pull/${index + 1}`,
    ),
  ].join("\n\n");
  const commits = { math: 0, plain: 0 };
  const { container } = render(
    <>
      <React.Profiler id="math" onRender={() => void (commits.math += 1)}>
        <div data-message="math">
          <Markdown content={MATH} />
        </div>
      </React.Profiler>
      <React.Profiler id="plain" onRender={() => void (commits.plain += 1)}>
        <div data-message="plain">
          <Markdown content={"A long reply with **no** formulas."} />
        </div>
      </React.Profiler>
      <div data-message="math-rich-budget">
        <Markdown content={mathRichBudgetContent} richLinks />
      </div>
    </>,
  );
  const mountCommits = { ...commits };

  assert.ok(!container.querySelector(".katex"), "nothing typesets before KaTeX lands");
  assert.equal(
    container.querySelectorAll(
      '[data-message="math-rich-budget"] [data-rich-link-provider="github"]',
    ).length,
    50,
    "before KaTeX loads, the raw `$url$` block counts toward the 50-link cap",
  );
  assert.equal(
    container
      .querySelector(
        '[data-message="math-rich-budget"] a[href="https://github.com/org/repo/pull/50"]',
      )
      ?.getAttribute("data-rich-link-provider"),
    null,
    "before KaTeX loads, the 51st URL is denied a rich preview",
  );
  await act(async () => {
    assert.equal(await loading, true);
  });
  unsubscribe();
  assert.equal(notified, 1);

  assert.ok(
    container.querySelector('[data-message="math"] .katex'),
    "the mounted math message typesets once KaTeX lands",
  );
  assert.equal(
    container.querySelectorAll(
      '[data-message="math-rich-budget"] [data-rich-link-provider="github"]',
    ).length,
    50,
    "after KaTeX loads, the freed slot is granted to the 50th real link instead of dropping to 49",
  );
  assert.equal(
    container
      .querySelector(
        '[data-message="math-rich-budget"] a[href="https://github.com/org/repo/pull/50"]',
      )
      ?.getAttribute("data-rich-link-provider"),
    "github",
    "after KaTeX owns `$url$`, the 50th real link receives its rich preview",
  );
  assert.ok(commits.math > mountCommits.math);
  assert.equal(commits.plain, mountCommits.plain, "a message without math does not re-render");
  cleanup();

  const after = renderToStaticMarkup(<Markdown content={MATH} />);
  assert.match(after, /class="katex"/u);
  assert.match(after, /class="katex-display"/u);
});

test("a re-parsed reply typesets only the formulas it has not typeset before", async (t) => {
  assert.equal(await loadMarkdownMath(async () => {}), true);
  const typeset = t.mock.method(katex, "renderToString");
  const first = "Area: $\\pi r^{2}_{cache}$\n\n$$\n\\sum_{k=1}^{n} k_{cache}\n$$";
  const firstMarkup = renderToStaticMarkup(<Markdown content={first} />);
  assert.equal(typeset.mock.callCount(), 2, "two new formulas, two KaTeX renders");

  const grown = `${first}\n\nAnd $\\sqrt{2}_{cache}$`;
  const grownMarkup = renderToStaticMarkup(<Markdown content={grown} />);
  assert.equal(typeset.mock.callCount(), 3, "the next release typesets only the new formula");
  assert.equal((grownMarkup.match(/class="katex"/gu) ?? []).length, 3, "every formula still shows");

  assert.equal(
    renderToStaticMarkup(<Markdown content={first} />),
    firstMarkup,
    "reused formulas render exactly like freshly typeset ones",
  );
  assert.equal(typeset.mock.callCount(), 3);
});

test("a streaming formula that is still being written does not evict settled formulas", async (t) => {
  assert.equal(await loadMarkdownMath(async () => {}), true);
  const settled = "Settled: $\\alpha_{kept}$";
  renderToStaticMarkup(<Markdown content={settled} />);
  const typeset = t.mock.method(katex, "renderToString");

  // Each release of an open `$$` block is a new partial formula; every one still shows.
  for (let release = 0; release <= TYPESET_FORMULA_CACHE_LIMIT; release += 1) {
    const partial = `Working\n\n$$\nx^{${release}}`;
    const markup = renderToStaticMarkup(<MarkdownContent content={partial} streaming />);
    if (release === 0) assert.match(markup, /class="katex-display"/u);
  }
  const partialRenders = typeset.mock.callCount();
  assert.equal(partialRenders, TYPESET_FORMULA_CACHE_LIMIT + 1);

  renderToStaticMarkup(<Markdown content={settled} />);
  assert.equal(
    typeset.mock.callCount(),
    partialRenders,
    "the settled formula is still a cache hit",
  );
});

test("messages without math delimiters never use the math plugins", async () => {
  assert.equal(await loadMarkdownMath(async () => {}), true);
  const markup = renderToStaticMarkup(
    <Markdown content={"| a | b |\n| - | - |\n| 1 | 2 |\n\nCosts 5 USD."} />,
  );
  assert.match(markup, /<table>/u);
  assert.doesNotMatch(markup, /class="katex/u);
});

test("ordinary chat Markdown requires image consent while links retain their targets", () => {
  const markup = renderToStaticMarkup(
    <Markdown
      content={"![chart](https://example.test/chart.png) [docs](https://example.test/docs)"}
    />,
  );
  assert.doesNotMatch(markup, /<img|rel="preload"/u);
  assert.match(markup, /Load image/u);
  assert.match(markup, /<a href="https:\/\/example\.test\/docs"/u);
});

test("mutating HAST nodes returned by cachedRehypeMath does not corrupt cached formulas", async () => {
  assert.equal(await loadMarkdownMath(async () => {}), true);
  const math = markdownMathPlugins();
  assert.ok(math);
  const plugin = math.rehype as () => (tree: unknown, file: unknown) => void;
  const transform = plugin();
  const makeTree = () => ({
    type: "root",
    children: [
      {
        type: "element",
        tagName: "code",
        properties: { className: ["language-math", "math-inline"] },
        children: [{ type: "text", value: "a_{iso} + b_{iso}" }],
      },
    ],
  });

  const firstTree = makeTree();
  transform(firstTree, {});
  const firstSpan = firstTree.children[0] as {
    properties: { className?: string[] };
    children: unknown[];
  };
  assert.ok(firstSpan.properties.className?.includes("katex"));
  // Simulate a downstream rehype plugin mutating properties and children in-place.
  firstSpan.properties.className?.push("mutated-class");
  firstSpan.children.length = 0;

  const secondTree = makeTree();
  transform(secondTree, {});
  const secondSpan = secondTree.children[0] as {
    properties: { className?: string[] };
    children: unknown[];
  };
  assert.ok(secondSpan.properties.className?.includes("katex"));
  assert.equal(secondSpan.properties.className?.includes("mutated-class"), false);
  assert.ok(secondSpan.children.length > 0, "cached HAST children stay intact");
});
