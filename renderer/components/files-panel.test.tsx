import { installBotTestIpc } from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import * as React from "react";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { createBotTestQueryClient } from "../main/bots/test-providers";
import { CommandSystemProvider } from "../lib/command-system";
import { HighlightEngine } from "../lib/syntax-highlight-engine";
import {
  HighlightWorkerPool,
  setHighlightWorkerPoolForTests,
  type HighlightWorkerLike,
} from "../lib/syntax-highlight";
import type { Workspace, WorkspaceFileEntry, WorkspaceFileIndex } from "../lib/types";
import {
  countTextLines,
  countTextLinesUpTo,
  FileEditorGutter,
  FilesPanel,
  formatLineNumbers,
  type FileEditorCommentRange,
  type FileEditorGutterHandle,
} from "./files-panel";
import { TooltipProvider } from "./ui";
import { deferred } from "../../main/shared/async-test-support.js";

afterEach(() => {
  cleanup();
  setHighlightWorkerPoolForTests(null);
});

const WORKSPACE: Workspace = {
  id: "ws-1",
  name: "prompt-lab",
  folderPath: "/Users/me/prompt-lab",
  permission: "full",
  createdAt: 0,
  updatedAt: 0,
};

const entry = (path: string, kind: WorkspaceFileEntry["kind"]): WorkspaceFileEntry => ({
  path,
  name: path.split("/").pop()!,
  parentPath: path.includes("/") ? path.slice(0, path.lastIndexOf("/")) : "",
  depth: path.split("/").length - 1,
  kind,
});
const index = (...entries: WorkspaceFileEntry[]): WorkspaceFileIndex =>
  ({ entries, truncated: false, skippedDirectories: 0 }) as WorkspaceFileIndex;

function panel(props: { requestedPath: string | null; requestedPathKey: number }) {
  return (
    <QueryClientProvider client={createBotTestQueryClient()}>
      <CommandSystemProvider>
        <TooltipProvider>
          <FilesPanel workspace={WORKSPACE} active compact={false} {...props} />
        </TooltipProvider>
      </CommandSystemProvider>
    </QueryClientProvider>
  );
}

test("a link to a folder newer than the loaded index expands it once the refreshed index lists it", async () => {
  const refresh = deferred<WorkspaceFileIndex>();
  let loads = 0;
  const calls = installBotTestIpc({
    "workspaces:files": () => (++loads === 1 ? index(entry("README.md", "file")) : refresh.promise),
    "workspaces:readFile": () => {
      throw new Error("new-folder is not a file.");
    },
  });
  const view = render(panel({ requestedPath: null, requestedPathKey: 0 }));
  await screen.findByRole("button", { name: "README.md" });

  // The agent created new-folder after the index loaded, then linked it.
  view.rerender(panel({ requestedPath: "new-folder", requestedPathKey: 1 }));
  await waitFor(() => assert.equal(loads, 2));
  assert.equal(
    calls.some((call) => call.channel === "workspaces:readFile"),
    false,
    "not read as a file from a stale index",
  );

  await act(async () => {
    refresh.resolve(
      index(
        entry("README.md", "file"),
        entry("new-folder", "directory"),
        entry("new-folder/a.css", "file"),
      ),
    );
  });
  const folder = await screen.findByRole("button", { name: "new-folder" });
  await waitFor(() => assert.equal(folder.getAttribute("aria-expanded"), "true"));
  assert.ok(await screen.findByRole("button", { name: "a.css" }));
  assert.equal(
    calls.some((call) => call.channel === "workspaces:readFile"),
    false,
  );
});

test("a link to a file the index lists opens it in the editor without another refresh", async () => {
  let loads = 0;
  installBotTestIpc({
    "workspaces:files": () => {
      loads += 1;
      return index(entry("thermostat", "directory"), entry("thermostat/style.css", "file"));
    },
    "workspaces:readFile": (_workspaceId, path) => ({
      path,
      content: "h1 { color: tomato; }",
      size: 21,
      modifiedAt: 0,
      version: "v1",
    }),
  });
  const view = render(panel({ requestedPath: null, requestedPathKey: 0 }));
  await screen.findByRole("button", { name: "thermostat" });
  view.rerender(panel({ requestedPath: "thermostat/style.css", requestedPathKey: 1 }));
  const editor = await screen.findByRole("textbox", { name: "Edit thermostat/style.css" });
  assert.equal((editor as HTMLTextAreaElement).value, "h1 { color: tomato; }");
  assert.equal(loads, 1);
});

test("countTextLines and formatLineNumbers avoid redundant work across same-line edits", () => {
  assert.equal(countTextLines(""), 1);
  assert.equal(countTextLines("single line"), 1);
  assert.equal(countTextLines("a\nb\nc"), 3);
  assert.equal(countTextLines("a\nb\n"), 3);

  const first = formatLineNumbers(3);
  assert.equal(first, "1\n2\n3");
  assert.equal(formatLineNumbers(3), first);
  assert.equal(formatLineNumbers(0), "1");
});

test("reopening the Files tab reuses the React Query file index without an extra IPC read", async () => {
  let loads = 0;
  installBotTestIpc({
    "workspaces:files": () => {
      loads += 1;
      return index(entry("README.md", "file"));
    },
  });
  const qc = createBotTestQueryClient();
  const renderTab = (active: boolean) => (
    <QueryClientProvider client={qc}>
      <CommandSystemProvider>
        <TooltipProvider>
          <FilesPanel
            workspace={WORKSPACE}
            active={active}
            requestedPath={null}
            requestedPathKey={0}
            compact={false}
          />
        </TooltipProvider>
      </CommandSystemProvider>
    </QueryClientProvider>
  );

  const view = render(renderTab(true));
  await screen.findByRole("button", { name: "README.md" });
  assert.equal(loads, 1);

  view.rerender(renderTab(false));
  view.rerender(renderTab(true));
  await screen.findByRole("button", { name: "README.md" });
  assert.equal(loads, 1);
});

test("virtualized file tree renders only visible slice for 4,000 entries and scrolls revealed off-screen folders into view", async () => {
  const entries: WorkspaceFileEntry[] = Array.from({ length: 4_000 }, (_, i) =>
    entry(`file-${String(i).padStart(4, "0")}.ts`, i === 3500 ? "directory" : "file"),
  );
  installBotTestIpc({
    "workspaces:files": () => index(...entries),
  });
  const qc = createBotTestQueryClient();
  const renderTree = (requestedPath: string | null, requestedPathKey: number) => (
    <QueryClientProvider client={qc}>
      <CommandSystemProvider>
        <TooltipProvider>
          <FilesPanel
            workspace={WORKSPACE}
            active
            requestedPath={requestedPath}
            requestedPathKey={requestedPathKey}
            compact={false}
          />
        </TooltipProvider>
      </CommandSystemProvider>
    </QueryClientProvider>
  );

  const view = render(renderTree(null, 0));
  await screen.findByRole("button", { name: "file-0000.ts" });
  const initialTreeButtons = screen
    .getByRole("region", { name: "Workspace files" })
    .querySelectorAll('button[title^="file-"]');
  assert.ok(initialTreeButtons.length > 0 && initialTreeButtons.length < 100);
  assert.equal(screen.queryByRole("button", { name: "file-3500.ts" }), null);

  // Revealing an off-screen folder near index 3500 scrolls it into the rendered window.
  view.rerender(renderTree("file-3500.ts", 1));
  const revealed = await screen.findByRole("button", { name: "file-3500.ts" });
  assert.equal(revealed.getAttribute("aria-expanded"), "true");
});

test("typing in the file editor updates draft state without rebuilding or clearing file search results", async () => {
  let dirtyUpdates = 0;
  installBotTestIpc({
    "workspaces:files": () => index(entry("a.ts", "file"), entry("b.ts", "file")),
    "workspaces:readFile": (_wsId, path) => ({
      path,
      content: "const x = 1;\n",
      size: 13,
      modifiedAt: 0,
      version: "v1",
    }),
  });
  render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <CommandSystemProvider>
        <TooltipProvider>
          <FilesPanel
            workspace={WORKSPACE}
            active
            requestedPath="a.ts"
            requestedPathKey={1}
            compact={false}
            onEditorStateChange={() => {
              dirtyUpdates += 1;
            }}
          />
        </TooltipProvider>
      </CommandSystemProvider>
    </QueryClientProvider>,
  );

  const editor = await screen.findByRole("textbox", { name: "Edit a.ts" });
  const updatesBeforeType = dirtyUpdates;
  fireEvent.change(editor, { target: { value: "const x = 42;\n" } });
  assert.ok(dirtyUpdates > updatesBeforeType);
  assert.ok(await screen.findByText("Edited"));
  assert.ok(screen.getByRole("button", { name: "a.ts" }));
});

test("FilesPanel supports gutter line-range selection and Comment on selection delivery without breaking editing", async () => {
  const { reviewCommentDelivery } = await import("../lib/review-comment-context");
  const received: Array<{
    source: string;
    filePath: string;
    rangeLabel: string;
    comment: string;
    excerpt: string;
    fenceLanguage: string;
  }> = [];
  const unregister = reviewCommentDelivery.register({
    workspaceId: WORKSPACE.id,
    chatId: "chat-files",
    available: () => true,
    receive: (payload) => {
      received.push(payload);
      return true;
    },
  });

  try {
    installBotTestIpc({
      "workspaces:files": () => index(entry("src/helper.ts", "file")),
      "workspaces:readFile": (_wsId, path) => ({
        path,
        content: "const one = 1;\nconst two = 2;\nconst three = 3;\nconst four = 4;",
        size: 62,
        modifiedAt: 0,
        version: "v1",
      }),
    });

    render(panel({ requestedPath: "src/helper.ts", requestedPathKey: 1 }));
    const editor = (await screen.findByRole("textbox", {
      name: "Edit src/helper.ts",
    })) as HTMLTextAreaElement;

    // 1. Gutter click + shift-click range selection
    fireEvent.click(screen.getByRole("button", { name: "Select line 2" }));
    fireEvent.click(screen.getByRole("button", { name: "Select line 3" }), { shiftKey: true });
    assert.ok(screen.getByText("L2-L3"));

    const noteInput = screen.getByRole("textbox", { name: "Review comment for L2-L3" });
    fireEvent.change(noteInput, { target: { value: "Combine these constants" } });
    fireEvent.click(screen.getByRole("button", { name: "Add to chat" }));

    assert.equal(received.length, 1);
    assert.equal(received[0]?.source, "file");
    assert.equal(received[0]?.filePath, "src/helper.ts");
    assert.equal(received[0]?.rangeLabel, "L2-L3");
    assert.equal(received[0]?.comment, "Combine these constants");
    assert.equal(received[0]?.excerpt, "const two = 2;\nconst three = 3;");
    assert.equal(received[0]?.fenceLanguage, "ts");

    // 2. Text selection + "Comment on selection" works even when line wrapping is toggled on
    fireEvent.click(screen.getByRole("button", { name: "Wrap long lines" }));
    editor.setSelectionRange(0, 14);
    fireEvent.select(editor);
    fireEvent.click(screen.getByRole("button", { name: "Comment on selection" }));
    assert.ok(screen.getByText("L1"));
    fireEvent.click(screen.getByRole("button", { name: "Add to chat" }));

    assert.equal(received.length, 2);
    assert.equal(received[1]?.rangeLabel, "L1");
    assert.equal(received[1]?.excerpt, "const one = 1;");

    // 3. Text editing still works normally
    fireEvent.change(editor, { target: { value: "const one = 10;\n" } });
    assert.equal(editor.value, "const one = 10;\n");
  } finally {
    unregister();
  }
});

test("FilesPanel toggles read-only syntax-highlighted preview without losing editable textarea state", async () => {
  const engine = new HighlightEngine();
  setHighlightWorkerPoolForTests(
    new HighlightWorkerPool({
      hardwareConcurrency: 4,
      workerFactory: () => {
        const worker: HighlightWorkerLike = {
          onmessage: null,
          onerror: null,
          postMessage(request) {
            void engine.handleRequest(request).then((response) => {
              worker.onmessage?.({ data: response });
            });
          },
          terminate() {},
        };
        return worker;
      },
    }),
  );

  installBotTestIpc({
    "workspaces:files": () => index(entry("demo.ts", "file")),
    "workspaces:readFile": (_wsId, path) => ({
      path,
      content: "const answer: number = 42;\n",
      size: 27,
      modifiedAt: 0,
      version: "v1",
    }),
  });

  const { container } = render(panel({ requestedPath: "demo.ts", requestedPathKey: 1 }));
  const editor = (await screen.findByRole("textbox", {
    name: "Edit demo.ts",
  })) as HTMLTextAreaElement;
  fireEvent.change(editor, { target: { value: "const updated = 99;\n" } });

  // Switch to read-only highlighted preview.
  fireEvent.click(screen.getByRole("button", { name: "Preview syntax highlighting" }));
  const previewRegion = await screen.findByRole("region", { name: "Preview demo.ts" });
  assert.equal(screen.queryByRole("textbox", { name: "Edit demo.ts" }), null);

  await waitFor(() => {
    assert.equal(previewRegion.querySelector(".hljs-keyword")?.textContent, "const");
    assert.equal(previewRegion.querySelector(".hljs-number")?.textContent, "99");
  });

  // Switch back to edit mode and confirm unsaved textarea draft is intact.
  fireEvent.click(screen.getByRole("button", { name: "Edit file" }));
  const restored = (await screen.findByRole("textbox", {
    name: "Edit demo.ts",
  })) as HTMLTextAreaElement;
  assert.equal(restored.value, "const updated = 99;\n");
  assert.equal(container.querySelector('[aria-label="Preview demo.ts"]'), null);
});

test("countTextLinesUpTo matches slice().split() across empty, LF, CRLF, and out-of-bounds offsets", () => {
  assert.equal(countTextLinesUpTo("", 0), 1);
  assert.equal(countTextLinesUpTo("", 10), 1);
  assert.equal(countTextLinesUpTo("hello", 0), 1);
  assert.equal(countTextLinesUpTo("hello", -5), 1);
  assert.equal(countTextLinesUpTo("hello", 5), 1);
  assert.equal(countTextLinesUpTo("hello", 999), 1);

  const mixed = "alpha\r\nbeta\ngamma\r\n\ndelta\n";
  for (let offset = 0; offset <= mixed.length; offset += 1) {
    assert.equal(
      countTextLinesUpTo(mixed, offset),
      mixed.slice(0, offset).split("\n").length,
      `offset ${offset} should match slice().split()`,
    );
  }
  assert.equal(countTextLinesUpTo(mixed, mixed.length + 50), countTextLines(mixed));
});

test("FileEditorGutter skips re-renders when draft changes without changing lineCount and re-renders when lineCount changes", () => {
  let gutterRenderReads = 0;
  const trackedRanges = new Proxy<ReadonlyArray<FileEditorCommentRange>>([], {
    get(target, prop, receiver) {
      if (prop === "length") gutterRenderReads += 1;
      return Reflect.get(target, prop, receiver);
    },
  });
  const clicks: Array<{ line: number; shiftKey: boolean }> = [];

  function EditorHarness() {
    const [draft, setDraft] = React.useState("line 1\nline 2\nline 3");
    const gutterHandleRef = React.useRef<FileEditorGutterHandle>(null);
    const onLineClick = React.useCallback((line: number, shiftKey: boolean) => {
      clicks.push({ line, shiftKey });
    }, []);
    return (
      <div>
        <FileEditorGutter
          handleRef={gutterHandleRef}
          lineCount={countTextLines(draft)}
          hidden={false}
          selectedStartLine={null}
          selectedEndLine={null}
          commentedRanges={trackedRanges}
          onLineClick={onLineClick}
        />
        <textarea
          aria-label="Harness editor"
          value={draft}
          onChange={(event) => setDraft(event.target.value)}
        />
      </div>
    );
  }

  render(<EditorHarness />);
  const readsAfterMount = gutterRenderReads;
  assert.ok(readsAfterMount >= 1, "initial mount renders gutter");

  const textarea = screen.getByRole("textbox", { name: "Harness editor" }) as HTMLTextAreaElement;
  let current = textarea.value;
  for (let i = 0; i < 15; i += 1) {
    current += "a";
    fireEvent.change(textarea, { target: { value: current } });
  }
  assert.equal(
    gutterRenderReads,
    readsAfterMount,
    "typing without adding/removing newlines must not re-render FileEditorGutter",
  );

  // Adding a newline changes lineCount, so FileEditorGutter must update.
  current = `${current}\nline 4`;
  fireEvent.change(textarea, { target: { value: current } });
  const readsAfterNewline = gutterRenderReads;
  assert.ok(readsAfterNewline > readsAfterMount, "changing lineCount re-renders FileEditorGutter");
  assert.ok(screen.getByRole("button", { name: "Select line 4" }));

  // Subsequent same-line edits on the new line also skip gutter re-renders.
  for (let i = 0; i < 5; i += 1) {
    current += "b";
    fireEvent.change(textarea, { target: { value: current } });
  }
  assert.equal(gutterRenderReads, readsAfterNewline);

  // Delegated clicks on gutter buttons invoke onLineClick; clicking the container itself is a no-op.
  fireEvent.click(screen.getByRole("button", { name: "Select line 4" }), { shiftKey: true });
  const gutter = document.querySelector("[data-file-editor-gutter]") as HTMLElement;
  fireEvent.click(gutter);
  assert.deepEqual(clicks, [{ line: 4, shiftKey: true }]);
});

test("FilesPanel virtualizes 4,800-line gutter to bounded DOM nodes, supports delegated scrolled clicks, highlights active/commented lines, and clamps on shrink", async () => {
  const { reviewCommentDelivery } = await import("../lib/review-comment-context");
  const received: Array<{ rangeLabel: string; excerpt: string }> = [];
  const unregister = reviewCommentDelivery.register({
    workspaceId: WORKSPACE.id,
    chatId: "chat-large-file",
    available: () => true,
    receive: (payload) => {
      received.push({ rangeLabel: payload.rangeLabel, excerpt: payload.excerpt });
      return true;
    },
  });

  try {
    const content = Array.from(
      { length: 4_800 },
      (_, i) => `export const row_${i + 1} = ${i + 1};`,
    ).join("\n");
    installBotTestIpc({
      "workspaces:files": () => index(entry("src/large.ts", "file")),
      "workspaces:readFile": (_wsId, path) => ({
        path,
        content,
        size: content.length,
        modifiedAt: 0,
        version: "v1",
      }),
    });

    const { container } = render(panel({ requestedPath: "src/large.ts", requestedPathKey: 1 }));
    const editor = (await screen.findByRole("textbox", {
      name: "Edit src/large.ts",
    })) as HTMLTextAreaElement;

    // 1. Bounded gutter DOM nodes at mount (fallback viewport 600px => ~42 buttons, NOT 4,800).
    const initialButtons = Array.from(
      container.querySelectorAll<HTMLButtonElement>("[data-file-gutter-line]"),
    );
    assert.ok(
      initialButtons.length >= 30 && initialButtons.length <= 80,
      `expected bounded gutter buttons (~42-80), got ${initialButtons.length}`,
    );
    assert.ok(screen.getByRole("button", { name: "Select line 1" }));
    assert.equal(screen.queryByRole("button", { name: "Select line 2405" }), null);

    // 2. Typing without changing lineCount keeps exact same gutter button DOM nodes.
    const firstButtonBeforeType = initialButtons[0];
    fireEvent.change(editor, { target: { value: `${content} // edited` } });
    assert.equal(
      container.querySelector<HTMLButtonElement>('[data-file-gutter-line="1"]'),
      firstButtonBeforeType,
    );

    // 3. Scroll deep into the file (line ~2401 => scrollTop = 48,000px) and click/shift-click scrolled lines.
    editor.scrollTop = 48_000;
    fireEvent.scroll(editor);

    const scrolledButtons =
      container.querySelectorAll<HTMLButtonElement>("[data-file-gutter-line]");
    assert.ok(
      scrolledButtons.length >= 30 && scrolledButtons.length <= 80,
      `expected bounded scrolled gutter buttons, got ${scrolledButtons.length}`,
    );
    assert.equal(screen.queryByRole("button", { name: "Select line 1" }), null);

    const line2405 = screen.getByRole("button", { name: "Select line 2405" });
    const line2407 = screen.getByRole("button", { name: "Select line 2407" });
    fireEvent.click(line2405);
    fireEvent.click(line2407, { shiftKey: true });

    assert.ok(screen.getByText("L2405-L2407"));
    assert.equal(line2405.getAttribute("data-file-gutter-selected"), "true");
    assert.equal(
      screen
        .getByRole("button", { name: "Select line 2406" })
        .getAttribute("data-file-gutter-selected"),
      "true",
    );
    assert.equal(line2407.getAttribute("data-file-gutter-selected"), "true");

    // 4. Submitting comment marks lines as commented and clears active selection.
    fireEvent.click(screen.getByRole("button", { name: "Add to chat" }));
    assert.equal(received.length, 1);
    assert.equal(received[0]?.rangeLabel, "L2405-L2407");
    assert.match(received[0]?.excerpt ?? "", /row_2405/);
    assert.equal(line2405.getAttribute("data-file-gutter-selected"), null);
    assert.equal(line2405.getAttribute("data-file-gutter-commented"), "true");
    assert.equal(line2407.getAttribute("data-file-gutter-commented"), "true");

    // 5. Shrinking the scrolled file to 3 lines clamps stored scroll state immediately so a
    // subsequent grow back to 4,800 lines stays aligned at line 1 instead of snapping to 48,000px.
    fireEvent.change(editor, { target: { value: "one\ntwo\nthree" } });
    const shrunkButtons = container.querySelectorAll<HTMLButtonElement>("[data-file-gutter-line]");
    assert.equal(shrunkButtons.length, 3);
    assert.ok(screen.getByRole("button", { name: "Select line 1" }));
    assert.ok(screen.getByRole("button", { name: "Select line 3" }));

    const gutter = container.querySelector<HTMLDivElement>("[data-file-editor-gutter]")!;
    assert.equal(gutter.scrollTop, 0);

    fireEvent.change(editor, { target: { value: content } });
    assert.ok(screen.getByRole("button", { name: "Select line 1" }));
    assert.equal(screen.queryByRole("button", { name: "Select line 2405" }), null);

    // Toggling line wrap off after shrink-then-grow must not restore the stale 48,000px offset.
    fireEvent.click(screen.getByRole("button", { name: "Wrap long lines" }));
    fireEvent.click(screen.getByRole("button", { name: "Turn off line wrapping" }));
    assert.equal(gutter.scrollTop, 0);
    assert.ok(screen.getByRole("button", { name: "Select line 1" }));
  } finally {
    unregister();
  }
});

test("FilesPanel preserves the plain-text line-number gutter for files over 5,000 lines", async () => {
  const content = Array.from({ length: 5_500 }, (_, i) => `const n${i + 1} = ${i + 1};`).join("\n");
  installBotTestIpc({
    "workspaces:files": () => index(entry("src/huge.ts", "file")),
    "workspaces:readFile": (_wsId, path) => ({
      path,
      content,
      size: content.length,
      modifiedAt: 0,
      version: "v1",
    }),
  });

  const { container } = render(panel({ requestedPath: "src/huge.ts", requestedPathKey: 1 }));
  await screen.findByRole("textbox", { name: "Edit src/huge.ts" });

  assert.equal(container.querySelectorAll("[data-file-gutter-line]").length, 0);
  const plainGutter = container.querySelector<HTMLPreElement>(
    '[data-file-editor-gutter] pre[aria-hidden="true"]',
  );
  assert.ok(plainGutter, "expected plain <pre> line-number gutter above 5,000 lines");
  assert.ok(plainGutter.textContent?.startsWith("1\n2\n3\n"));
  assert.ok(plainGutter.textContent?.endsWith("\n5500"));
});

test("FilesPanel keeps focused gutter line-number buttons mounted and focused when scrolled away", async () => {
  const content = Array.from({ length: 4_800 }, (_, i) => `const n${i + 1} = ${i + 1};`).join("\n");
  installBotTestIpc({
    "workspaces:files": () => index(entry("src/focus.ts", "file")),
    "workspaces:readFile": (_wsId, path) => ({
      path,
      content,
      size: content.length,
      modifiedAt: 0,
      version: "v1",
    }),
  });

  render(panel({ requestedPath: "src/focus.ts", requestedPathKey: 1 }));
  const editor = (await screen.findByRole("textbox", {
    name: "Edit src/focus.ts",
  })) as HTMLTextAreaElement;

  const line5 = screen.getByRole("button", { name: "Select line 5" });
  act(() => {
    line5.focus();
  });
  assert.equal(document.activeElement, line5);

  // Scroll deeply so line 5 is far above the visible window; line 5 stays mounted & focused.
  editor.scrollTop = 48_000;
  fireEvent.scroll(editor);
  assert.equal(screen.getByRole("button", { name: "Select line 5" }), line5);
  assert.equal(document.activeElement, line5);
  assert.ok(screen.getByRole("button", { name: "Select line 2405" }));

  // Scroll back to top: line 5 stays the exact same focused DOM node.
  editor.scrollTop = 0;
  fireEvent.scroll(editor);
  assert.equal(screen.getByRole("button", { name: "Select line 5" }), line5);
  assert.equal(document.activeElement, line5);

  // Focus a deep line (2405), scroll back to top: line 2405 stays pinned & focused.
  editor.scrollTop = 48_000;
  fireEvent.scroll(editor);
  const line2405 = screen.getByRole("button", { name: "Select line 2405" });
  act(() => {
    line2405.focus();
  });
  assert.equal(document.activeElement, line2405);

  editor.scrollTop = 0;
  fireEvent.scroll(editor);
  assert.equal(screen.getByRole("button", { name: "Select line 2405" }), line2405);
  assert.equal(document.activeElement, line2405);

  // Once focus leaves the gutter, the off-screen pinned line unmounts.
  act(() => {
    editor.focus();
  });
  assert.equal(screen.queryByRole("button", { name: "Select line 2405" }), null);
});

test("FilesPanel syncs virtualized gutter scrolling and delegated clicks in read-only syntax preview mode", async () => {
  const content = Array.from({ length: 4_800 }, (_, i) => `const n${i + 1} = ${i + 1};`).join("\n");
  installBotTestIpc({
    "workspaces:files": () => index(entry("src/preview-large.ts", "file")),
    "workspaces:readFile": (_wsId, path) => ({
      path,
      content,
      size: content.length,
      modifiedAt: 0,
      version: "v1",
    }),
  });

  const { container } = render(
    panel({ requestedPath: "src/preview-large.ts", requestedPathKey: 1 }),
  );
  await screen.findByRole("textbox", { name: "Edit src/preview-large.ts" });

  fireEvent.click(screen.getByRole("button", { name: "Preview syntax highlighting" }));
  const preview = await screen.findByRole("region", { name: "Preview src/preview-large.ts" });
  preview.scrollTop = 60_000;
  fireEvent.scroll(preview);

  const gutterButtons = container.querySelectorAll<HTMLButtonElement>("[data-file-gutter-line]");
  assert.ok(gutterButtons.length >= 30 && gutterButtons.length <= 80);

  const line3005 = screen.getByRole("button", { name: "Select line 3005" });
  fireEvent.click(line3005);
  assert.ok(screen.getByText("L3005"));
  assert.equal(line3005.getAttribute("data-file-gutter-selected"), "true");
});
