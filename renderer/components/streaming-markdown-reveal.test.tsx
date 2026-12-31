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
