import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, render } from "@testing-library/react";
import { renderToStaticMarkup } from "react-dom/server";
import { STREAMING_REVEAL_RELEASE_MS } from "../lib/streaming-reveal.js";
import { Markdown, MarkdownContent } from "./markdown.js";
import { StreamingMarkdownReveal } from "./streaming-markdown-reveal.js";

const STREAMING = "First paragraph.\n\nSecond paragraph still streaming";

afterEach(() => {
  cleanup();
  delete document.documentElement.dataset.reduceMotion;
});

function renderReveal(content: string, complete: boolean, reduceMotion: boolean) {
  document.documentElement.dataset.reduceMotion = String(reduceMotion);
  const { container } = render(<StreamingMarkdownReveal content={content} complete={complete} />);
  const surface = container.querySelector(".streaming-reveal");
  assert.ok(surface, "the reveal surface renders");
  return surface;
}

test("reduced motion shows a streaming reply as written, unfinished prose included", () => {
  const text = renderReveal(STREAMING, false, true).textContent ?? "";
  assert.match(text, /First paragraph\./u);
  assert.match(text, /Second paragraph still streaming/u);
});

test("reduced motion shows new tokens at the reveal cadence rather than on every token", async () => {
  document.documentElement.dataset.reduceMotion = "true";
  const { container, rerender } = render(
    <StreamingMarkdownReveal content={STREAMING} complete={false} />,
  );
  const surface = () => container.querySelector(".streaming-reveal")?.textContent ?? "";
  assert.match(surface(), /Second paragraph still streaming/u);

  rerender(<StreamingMarkdownReveal content={`${STREAMING} and more`} complete={false} />);
  assert.doesNotMatch(surface(), /and more/u, "a token right after a release waits");

  await act(() => new Promise((resolve) => setTimeout(resolve, STREAMING_REVEAL_RELEASE_MS + 50)));
  assert.match(
    surface(),
    /still streaming and more/u,
    "the waiting text shows once the cadence allows",
  );

  rerender(<StreamingMarkdownReveal content={`${STREAMING} and more. Done`} complete />);
  assert.match(surface(), /and more\. Done/u, "the end of the turn shows at once");
});

test("without reduced motion a finished paragraph shows while the unfinished one waits", () => {
  const text = renderReveal(STREAMING, false, false).textContent ?? "";
  assert.match(text, /First paragraph\./u);
  assert.doesNotMatch(text, /Second paragraph still streaming/u);
});

test("a finished reply shows in full whatever the motion preference", () => {
  for (const reduceMotion of [false, true]) {
    const text = renderReveal(STREAMING, true, reduceMotion).textContent ?? "";
    assert.match(text, /First paragraph\./u);
    assert.match(text, /Second paragraph still streaming/u);
    cleanup();
  }
});

test("only a reply that is still streaming fades its blocks in", () => {
  assert.equal(renderReveal(STREAMING, false, false).hasAttribute("data-streaming"), true);
  cleanup();
  assert.equal(
    renderReveal(STREAMING, true, false).hasAttribute("data-streaming"),
    false,
    "a reply that mounts finished shows at once instead of fading in under the handoff",
  );
});

test("committed top-level blocks stay DOM-identical and unmutated while the tail grows and settles", () => {
  document.documentElement.dataset.reduceMotion = "true";
  const block0 = "Committed opening paragraph.";
  const block1 = "## Committed section";
  const initial = `${block0}\n\n${block1}\n\nTail starting`;
  const view = render(<StreamingMarkdownReveal content={initial} complete={false} />);

  const firstPara = view.container.querySelectorAll("p")[0]!;
  const secondHeading = view.container.querySelector("h2")!;
  assert.equal(firstPara.textContent, block0);
  assert.equal(secondHeading.textContent, "Committed section");

  let committedMutations = 0;
  const observer = new MutationObserver((records) => {
    committedMutations += records.length;
  });
  observer.observe(firstPara, {
    childList: true,
    subtree: true,
    characterData: true,
    attributes: true,
  });
  observer.observe(secondHeading, {
    childList: true,
    subtree: true,
    characterData: true,
    attributes: true,
  });

  view.rerender(
    <StreamingMarkdownReveal
      content={`${block0}\n\n${block1}\n\nTail starting keeps growing.\n\nThird block`}
      complete={false}
    />,
  );
  view.rerender(
    <StreamingMarkdownReveal
      content={`${block0}\n\n${block1}\n\nTail starting keeps growing.\n\nThird block finished.`}
      complete
    />,
  );
  observer.disconnect();

  assert.equal(
    committedMutations,
    0,
    "committed blocks undergo zero DOM mutations across tail growth and settle",
  );
  assert.ok(
    view.container.querySelectorAll("p")[0] === firstPara,
    "committed first paragraph keeps exact DOM node",
  );
  assert.ok(
    view.container.querySelector("h2") === secondHeading,
    "committed heading keeps exact DOM node",
  );
});

test("block-split Markdown and StreamingMarkdownReveal match single-document MarkdownContent HTML and fall back cleanly", () => {
  const samples = [
    "# Heading\n\nPara 1.\n\n```ts\nconst a = 1;\n\nconst b = 2;\n```\n\n> quote 1\n> quote 2\n\n| h | v |\n| - | - |\n| 1 | 2 |\n\n- tight 1\n- tight 2\n\nFinal.",
    "See [design][d].\n\n[d]: https://example.com/design",
    "Note[^1]\n\n[^1]: Footnote body.",
    "- Item 1\n\n  Second paragraph in item 1.\n\n- Item 2",
  ];
  for (const sample of samples) {
    const singleDoc = renderToStaticMarkup(
      <div className="x">
        <MarkdownContent content={sample} />
      </div>,
    );
    const settledHtml = renderToStaticMarkup(<Markdown content={sample} />);
    const revealHtml = renderToStaticMarkup(<StreamingMarkdownReveal content={sample} complete />);
    const inner = (html: string) => html.slice(html.indexOf(">") + 1, html.lastIndexOf("</div>"));
    assert.equal(inner(settledHtml), inner(singleDoc), `Markdown parity: ${sample.slice(0, 24)}`);
    assert.equal(inner(revealHtml), inner(singleDoc), `Reveal parity: ${sample.slice(0, 24)}`);
  }

  // Dynamic fallback mid-stream when a reference link definition arrives later.
  document.documentElement.dataset.reduceMotion = "true";
  const view = render(
    <StreamingMarkdownReveal content={"Read [the notes][n].\n\n"} complete={false} />,
  );
  assert.equal(view.container.querySelector("a"), null);
  view.rerender(
    <StreamingMarkdownReveal
      content={"Read [the notes][n].\n\n[n]: https://example.com/notes"}
      complete
    />,
  );
  assert.equal(
    view.container.querySelector("a")?.getAttribute("href"),
    "https://example.com/notes",
  );
});

test("block-split Markdown and StreamingMarkdownReveal preserve exact CommonMark/GFM parity on loose lists, indented code, and >50 URLs", () => {
  const inner = (html: string) => html.slice(html.indexOf(">") + 1, html.lastIndexOf("</div>"));
  const paritySamples = [
    "Intro.\n\n1. **Step 1**\n\n2. **Step 2**\n\n3. **Step 3**\n\n## After\n\nDone.",
    "5. First\n\n6. Second",
    "1. First\n\n1. Second\n\n1. Third",
    "5. First\n\n  Not continued.\n\n6. Second",
    "- Parent\n  - Child 1\n  - Child 2\n\n- Sibling",
    "- Parent\n\n  - Child 1\n\n  - Child 2\n\n- Sibling",
    "1. Run:\n\n   ```ts\n   const x = 1;\n   ```\n\n2. Done",
    "- # Heading\n\n- > Quote\n\n- Before\n\n  ---\n\n  After",
    "- Table:\n\n  | a | b |\n  | - | - |\n  | 1 | 2 |\n\n- Next",
    "- [x] Done\n\n- [ ] Todo\n\nAfter.",
    "- Dash\n\n* Star\n\nAfter.",
    "Before.\n\n    const a = 1;\n\n    const b = 2;\n\nAfter.",
    "- first\n\u00a0\n- second",
    "- first\n  \u00a0\n\n- second",
    "Para 1\n\u00a0\nPara 2",
    "* First\n\n* **Bold**\n\n* Third",
    "* First\n\n* * *\n\nAfter.",
  ];
  for (const sample of paritySamples) {
    const singleDoc = renderToStaticMarkup(
      <div className="x">
        <MarkdownContent content={sample} />
      </div>,
    );
    const settledHtml = renderToStaticMarkup(<Markdown content={sample} />);
    const revealHtml = renderToStaticMarkup(<StreamingMarkdownReveal content={sample} complete />);
    assert.equal(inner(settledHtml), inner(singleDoc), `Markdown parity: ${sample.slice(0, 32)}`);
    assert.equal(inner(revealHtml), inner(singleDoc), `Reveal parity: ${sample.slice(0, 32)}`);
  }

  // >50 URLs across split blocks: preserve exact 50 rich-link cap and identical HTML.
  const sixtyBlocks = Array.from(
    { length: 60 },
    (_, i) => `Section ${i + 1}: https://github.com/org/repo/pull/${i + 1}`,
  ).join("\n\n");
  const straddlingBlocks = [
    ...Array.from(
      { length: 49 },
      (_, i) => `PR ${i + 1}: https://github.com/org/repo/pull/${i + 1}`,
    ),
    Array.from({ length: 5 }, (_, i) => `https://github.com/org/repo/pull/${50 + i}`).join(" "),
    ...Array.from(
      { length: 5 },
      (_, i) => `Tail ${i + 1}: https://github.com/org/repo/pull/${60 + i}`,
    ),
  ].join("\n\n");
  const nonRichThenRich = [
    ...Array.from({ length: 55 }, (_, i) => `Plain ${i + 1}: https://example.com/item/${i + 1}`),
    ...Array.from(
      { length: 3 },
      (_, i) => `Rich ${i + 1}: https://github.com/org/repo/pull/${i + 1}`,
    ),
  ].join("\n\n");
  const looseListWithSixtyUrls = Array.from(
    { length: 60 },
    (_, i) =>
      `${i + 1}. Reviewed https://github.com/org/repo/pull/${i + 1} and https://example.com/${i + 1}`,
  ).join("\n\n");
  const bareWwwNotionBlocks = Array.from(
    { length: 51 },
    (_, i) => `Doc ${i + 1}: www.notion.so/workspace/Page-${i + 1}`,
  ).join("\n\n");

  for (const [label, sample, provider, expectedRichLinks] of [
    ["60 rich blocks", sixtyBlocks, "github", 50],
    ["straddling block at #50", straddlingBlocks, "github", 50],
    ["55 non-rich then 3 rich", nonRichThenRich, "github", 3],
    ["60-item loose list with 120 URLs", looseListWithSixtyUrls, "github", 50],
    ["51 bare www. GFM autolinks", bareWwwNotionBlocks, "notion", 50],
  ] as const) {
    const singleDoc = renderToStaticMarkup(
      <div className="x">
        <MarkdownContent content={sample} richLinks />
      </div>,
    );
    const settledHtml = renderToStaticMarkup(<Markdown content={sample} richLinks />);
    const revealHtml = renderToStaticMarkup(
      <StreamingMarkdownReveal content={sample} richLinks complete />,
    );
    assert.equal(inner(settledHtml), inner(singleDoc), `Rich Markdown parity: ${label}`);
    assert.equal(inner(revealHtml), inner(singleDoc), `Rich Reveal parity: ${label}`);
    assert.equal(
      settledHtml.match(new RegExp(`data-rich-link-provider="${provider}"`, "gu"))?.length ?? 0,
      expectedRichLinks,
      `Exact rich-link count: ${label}`,
    );
  }
});

test("committed blocks and loose-list items stay DOM-identical when streaming across loose lists and >50 URLs", () => {
  document.documentElement.dataset.reduceMotion = "true";

  // 1. Loose list streaming: intro <p> and committed <li> nodes never remount or mutate.
  const listStart = "Intro paragraph.\n\n1. **Step 1**\n\n2. **Step 2**\n\n";
  const listView = render(
    <StreamingMarkdownReveal content={listStart} richLinks complete={false} />,
  );
  const introPara = listView.container.querySelector("p")!;
  const orderedList = listView.container.querySelector("ol")!;
  const firstListItem = orderedList.querySelectorAll("li")[0]!;
  assert.equal(introPara.textContent, "Intro paragraph.");
  assert.equal(firstListItem.textContent?.trim(), "Step 1");

  let listMutations = 0;
  const listObserver = new MutationObserver((records) => {
    listMutations += records.length;
  });
  listObserver.observe(introPara, {
    childList: true,
    subtree: true,
    characterData: true,
    attributes: true,
  });
  listObserver.observe(firstListItem, {
    childList: true,
    subtree: true,
    characterData: true,
    attributes: true,
  });

  listView.rerender(
    <StreamingMarkdownReveal
      content={`${listStart}3. **Step 3**\n\n4. **Step 4**\n\n## Conclusion\n\nAll done.`}
      richLinks
      complete
    />,
  );
  listObserver.disconnect();
  assert.equal(listMutations, 0, "committed intro and loose-list item undergo zero DOM mutations");
  assert.equal(listView.container.querySelector("p"), introPara);
  assert.equal(listView.container.querySelector("ol"), orderedList);
  assert.equal(listView.container.querySelectorAll("ol > li")[0], firstListItem);
  assert.equal(listView.container.querySelectorAll("ol > li").length, 4);
  cleanup();

  // 2. Crossing 50 URLs mid-stream: committed blocks before URL #51 never unmount or mutate.
  const first50 = Array.from(
    { length: 50 },
    (_, i) => `PR ${i + 1}: https://github.com/org/repo/pull/${i + 1}\n\n`,
  ).join("");
  const urlView = render(<StreamingMarkdownReveal content={first50} richLinks complete={false} />);
  const firstBlockPara = urlView.container.querySelectorAll("p")[0]!;
  let urlMutations = 0;
  const urlObserver = new MutationObserver((records) => {
    urlMutations += records.length;
  });
  urlObserver.observe(firstBlockPara, {
    childList: true,
    subtree: true,
    characterData: true,
    attributes: true,
  });

  const extra10 = Array.from(
    { length: 10 },
    (_, i) => `PR ${51 + i}: https://github.com/org/repo/pull/${51 + i}\n\n`,
  ).join("");
  urlView.rerender(<StreamingMarkdownReveal content={`${first50}${extra10}`} richLinks complete />);
  urlObserver.disconnect();

  assert.equal(urlMutations, 0, "crossing >50 URLs does not remount or mutate earlier blocks");
  assert.equal(urlView.container.querySelectorAll("p")[0], firstBlockPara);
  assert.equal(urlView.container.querySelectorAll('[data-rich-link-provider="github"]').length, 50);
  assert.equal(urlView.container.querySelectorAll("a").length, 60);
});
