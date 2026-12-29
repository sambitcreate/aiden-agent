import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { renderToStaticMarkup } from "react-dom/server";
import { HighlightEngine } from "../lib/syntax-highlight-engine.js";
import {
  HighlightWorkerPool,
  setHighlightWorkerPoolForTests,
  type HighlightWorkerLike,
  type HighlightWorkerRequest,
} from "../lib/syntax-highlight.js";
import { CodeBlock } from "./code-block.js";
import { Markdown, MarkdownContent } from "./markdown.js";

const SVG =
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><circle cx="5" cy="5" r="4"/></svg>';

afterEach(() => {
  cleanup();
  setHighlightWorkerPoolForTests(null);
});

function installTestWorkerPool() {
  const engine = new HighlightEngine();
  const requests: HighlightWorkerRequest[] = [];
  const pool = new HighlightWorkerPool({
    hardwareConcurrency: 4,
    workerFactory: () => {
      const worker: HighlightWorkerLike = {
        onmessage: null,
        onerror: null,
        postMessage(request) {
          requests.push(request);
          void engine.handleRequest(request).then((response) => {
            worker.onmessage?.({ data: response });
          });
        },
        terminate() {},
      };
      return worker;
    },
  });
  setHighlightWorkerPoolForTests(pool);
  return { pool, requests };
}

function previewButtons(markup: string): string[] {
  const host = document.createElement("div");
  host.innerHTML = markup;
  return [...host.querySelectorAll("button")]
    .filter((button) => button.getAttribute("aria-label") === "Preview")
    .map((button) => button.getAttribute("aria-pressed") ?? "");
}

test("a closed chat svg fence offers an unpressed Preview toggle", () => {
  const markup = renderToStaticMarkup(<CodeBlock code={SVG} lang="svg" previewable />);
  assert.deepEqual(previewButtons(markup), ["false"]);
  assert.match(markup, /<pre/u, "starts on the code");
});

test("no Preview toggle outside chat, while streaming, or for other languages", () => {
  assert.deepEqual(previewButtons(renderToStaticMarkup(<CodeBlock code={SVG} lang="svg" />)), []);
  assert.deepEqual(
    previewButtons(renderToStaticMarkup(<CodeBlock code={SVG} lang="svg" previewable plain />)),
    [],
  );
  assert.deepEqual(
    previewButtons(renderToStaticMarkup(<CodeBlock code={SVG} lang="ts" previewable />)),
    [],
  );
  assert.deepEqual(
    previewButtons(
      renderToStaticMarkup(<CodeBlock code={'<svg viewBox="0 0 1 1">'} lang="svg" previewable />),
    ),
    [],
  );
});

test("Preview swaps the code for the drawing and back, keeping Copy", () => {
  const { container } = render(<CodeBlock code={SVG} lang="svg" previewable />);
  const toggle = screen.getByRole("button", { name: "Preview" });

  fireEvent.click(toggle);
  assert.equal(toggle.getAttribute("aria-pressed"), "true");
  const image = screen.getByRole("img", {
    name: "SVG preview",
  }) as HTMLImageElement;
  assert.equal(decodeURIComponent(image.getAttribute("src")!.split(",").slice(1).join(",")), SVG);
  assert.equal(container.querySelector("pre"), null);
  assert.ok(screen.getByRole("button", { name: "Copy code" }));

  fireEvent.click(toggle);
  assert.equal(toggle.getAttribute("aria-pressed"), "false");
  assert.equal(screen.queryByRole("img", { name: "SVG preview" }), null);
  assert.ok(container.querySelector("pre")?.textContent?.includes("<circle"));
});

test("an svg the browser cannot draw shows a note instead of a blank card", () => {
  render(
    <CodeBlock code={'<svg viewBox="0 0 10 10"><circle r="4"/></svg>'} lang="svg" previewable />,
  );
  fireEvent.click(screen.getByRole("button", { name: "Preview" }));
  fireEvent.error(screen.getByRole("img", { name: "SVG preview" }));
  assert.equal(screen.queryByRole("img", { name: "SVG preview" }), null);
  assert.ok(screen.getByText("Couldn't draw this SVG."));
});

test("chat Markdown offers Preview on svg fences, render_ui's restricted Markdown does not", () => {
  const content = `Here:\n\n\`\`\`svg\n${SVG}\n\`\`\`\n`;
  const restricted = { inert: true, openLink: () => {} };
  assert.deepEqual(previewButtons(renderToStaticMarkup(<Markdown content={content} />)), ["false"]);
  assert.deepEqual(
    previewButtons(renderToStaticMarkup(<Markdown content={content} restricted={restricted} />)),
    [],
  );
});

test("streaming open code fence highlights incrementally and preserves completed line DOM identity", async () => {
  const { requests } = installTestWorkerPool();

  const lines = Array.from(
    { length: 500 },
    (_, index) => `const line_${index}: number = ${index};`,
  );
  const chunk1 = `${lines.slice(0, 200).join("\n")}\nconst partial`;
  const chunk2 = `${lines.slice(0, 400).join("\n")}\nconst partial2`;
  const closed = `${lines.join("\n")}\n`;

  const view = render(<MarkdownContent content={`\`\`\`ts\n${chunk1}`} streaming />);

  await waitFor(() => {
    const highlightedKeywords = view.container.querySelectorAll(".hljs-keyword");
    assert.ok(highlightedKeywords.length >= 200);
  });

  const firstCompletedNodes = [...view.container.querySelectorAll("[data-code-line]")].slice(
    0,
    200,
  );
  assert.equal(firstCompletedNodes.length, 200);

  // Append lines 200..399 while fence stays open.
  view.rerender(<MarkdownContent content={`\`\`\`ts\n${chunk2}`} streaming />);

  await waitFor(() => {
    assert.equal(view.container.querySelectorAll("[data-code-line]").length, 400);
    assert.ok(view.container.querySelectorAll(".hljs-keyword").length >= 400);
  });

  const nodesAfterChunk2 = [...view.container.querySelectorAll("[data-code-line]")];
  for (let i = 0; i < 200; i += 1) {
    assert.equal(
      nodesAfterChunk2[i],
      firstCompletedNodes[i],
      `completed line ${i} must keep exact DOM node identity across streaming chunks`,
    );
  }

  // Close the fence with lines 400..499.
  view.rerender(<MarkdownContent content={`\`\`\`ts\n${closed}\`\`\``} streaming={false} />);

  await waitFor(() => {
    assert.equal(view.container.querySelectorAll("[data-code-line]").length, 500);
    assert.ok(view.container.querySelectorAll(".hljs-keyword").length >= 500);
  });

  const nodesAfterClose = [...view.container.querySelectorAll("[data-code-line]")];
  for (let i = 0; i < 200; i += 1) {
    assert.equal(
      nodesAfterClose[i],
      firstCompletedNodes[i],
      `completed line ${i} must not remount when the closing fence arrives`,
    );
  }

  const incrementalRequests = requests.filter((req) => req.kind === "incremental");
  assert.equal(incrementalRequests.length, 3);
  assert.deepEqual(
    incrementalRequests.map((req) => (req.kind === "incremental" ? req.lines.length : 0)),
    [200, 200, 100],
    "worker only receives newly appended lines on each update",
  );
});

test("closed CodeBlock highlights asynchronously via worker pool and falls back for unknown languages", async () => {
  installTestWorkerPool();

  const view = render(<CodeBlock code="const value = 42;" lang="ts" />);
  await waitFor(() => {
    assert.ok(view.container.querySelector(".hljs-keyword")?.textContent === "const");
    assert.ok(view.container.querySelector(".hljs-number")?.textContent === "42");
  });

  view.rerender(<CodeBlock code="+++[>+<-]" lang="brainfuck" />);
  assert.equal(view.container.querySelector(".hljs-keyword"), null);
  assert.equal(view.container.querySelector("code")?.textContent, "+++[>+<-]");
});
