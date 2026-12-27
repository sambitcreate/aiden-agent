// Installs happy-dom and the fake IPC bridge; must stay the first import.
import { installBotTestIpc } from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, beforeEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import * as React from "react";
import { Composer } from "./composer";
import { FilesPanel } from "./files-panel";
import { MessageBubble } from "./message-bubble";
import { SelectionQuoteToolbar } from "./selection-quote-toolbar";
import { TooltipProvider } from "./ui";
import { CommandSystemProvider } from "../lib/command-system";
import { discardComposerDraft, loadComposerDraftQuotes } from "../lib/composer-draft-store";
import { textQuoteDelivery } from "../lib/text-quote";
import { createTestQueryClient } from "../lib/test-harness";
import type { Attachment, Workspace, WorkspaceFileEntry, WorkspaceFileIndex } from "../lib/types";

const WORKSPACE: Workspace = {
  id: "ws-quote",
  name: "app",
  folderPath: "/tmp/app",
  permission: "full",
  createdAt: 1,
  updatedAt: 1,
};

let queryClient: QueryClient;
let sentPayloads: Array<{ text: string; attachments: Attachment[] }>;
let rejectSend: Error | null;
let chatCounter = 0;

function nextChatId(): string {
  chatCounter += 1;
  return `chat-quote-${chatCounter}`;
}

function makeEntry(path: string): WorkspaceFileEntry {
  return {
    path,
    name: path.split("/").pop()!,
    parentPath: path.includes("/") ? path.slice(0, path.lastIndexOf("/")) : "",
    depth: path.split("/").length - 1,
    kind: "file",
  };
}

beforeEach(() => {
  localStorage.clear();
  sentPayloads = [];
  rejectSend = null;
  installBotTestIpc({
    "settings:get": () => null,
    "app:renderer-ready": () => null,
    "shortcut:get": () => null,
    "workspaces:files": () =>
      ({
        entries: [makeEntry("docs/ARCHITECTURE.md")],
        truncated: false,
        skippedDirectories: 0,
      }) as WorkspaceFileIndex,
    "workspaces:readFile": (_wsId: unknown, filePath: unknown) => ({
      path: String(filePath),
      content: "# Webhook Architecture\n\nWebhook delivery workers persist dead-letter events.",
      size: 76,
      mtimeMs: 1,
    }),
  });
  queryClient = createTestQueryClient();
});

afterEach(() => {
  cleanup();
  queryClient.clear();
});

function renderComposer(chatId: string, workspace: Workspace | undefined = WORKSPACE) {
  const inputRef = React.createRef<HTMLTextAreaElement>();
  const element = (nextChatIdArg: string) => (
    <QueryClientProvider client={queryClient}>
      <CommandSystemProvider>
        <TooltipProvider>
          <Composer
            ready
            hasMessages
            chatId={nextChatIdArg}
            workspace={workspace}
            inputRef={inputRef}
            onSend={async (text, attachments) => {
              if (rejectSend) throw rejectSend;
              sentPayloads.push({ text, attachments });
            }}
            onStop={() => {}}
            isGenerating={false}
          />
        </TooltipProvider>
      </CommandSystemProvider>
    </QueryClientProvider>
  );
  const view = render(element(chatId));
  const textarea = screen.getByRole("textbox") as HTMLTextAreaElement;
  // happy-dom returns empty getClientRects() unless stubbed.
  Object.defineProperty(textarea, "getClientRects", {
    configurable: true,
    value: () => [{ width: 300, height: 40 }],
  });
  return { view, textarea, rerenderChat: (id: string) => view.rerender(element(id)) };
}

test("delivering quotes attaches removable cards without altering typed draft, persists across chat switches, and serializes on send", async () => {
  const chatA = nextChatId();
  const chatB = nextChatId();
  const { textarea, rerenderChat } = renderComposer(chatA);

  try {
    fireEvent.change(textarea, {
      target: { value: "Can we make the jitter cap configurable?" },
    });

    await act(async () => {
      const delivered = textQuoteDelivery.captureByChat(chatA)?.deliver({
        source: { kind: "message", role: "assistant", messageId: "m-1" },
        text: "Use exponential backoff with jitter capped at 30 seconds.",
      });
      assert.equal(delivered, true);
    });

    await waitFor(() => {
      assert.equal(document.querySelectorAll("[data-quote-chip]").length, 1);
    });
    assert.equal(textarea.value, "Can we make the jitter cap configurable?");
    assert.equal(document.activeElement, textarea, "focus returns to composer textarea");
    assert.equal(loadComposerDraftQuotes(chatA).length, 1);

    // Switch to another chat and back: quote cards persist per chat.
    rerenderChat(chatB);
    assert.equal(document.querySelectorAll("[data-quote-chip]").length, 0);
    rerenderChat(chatA);
    await waitFor(() => {
      assert.equal(document.querySelectorAll("[data-quote-chip]").length, 1);
    });

    // Send serializes quotes into prompt payload and clears draft quotes.
    const sendButton = screen.getByRole("button", { name: /send/i });
    await act(async () => {
      fireEvent.click(sendButton);
    });

    assert.equal(sentPayloads.length, 1);
    assert.ok(sentPayloads[0]!.text.includes("<quoted-excerpts>"));
    assert.ok(
      sentPayloads[0]!.text.includes("Use exponential backoff with jitter capped at 30 seconds."),
    );
    assert.ok(sentPayloads[0]!.text.includes("Can we make the jitter cap configurable?"));
    assert.equal(document.querySelectorAll("[data-quote-chip]").length, 0);
    assert.equal(loadComposerDraftQuotes(chatA).length, 0);

    // Sent payload renders compact read-only quote chips above the user bubble.
    cleanup();
    render(<MessageBubble role="user" content={sentPayloads[0]!.text} />);
    await waitFor(() => {
      assert.equal(document.querySelectorAll("[data-quote-chip]").length, 1);
    });
    assert.equal(document.querySelectorAll("[data-quote-chip-remove]").length, 0);
    assert.ok(screen.getByText("Can we make the jitter cap configurable?"));
  } finally {
    discardComposerDraft(chatA);
    discardComposerDraft(chatB);
  }
});

test("failed send restores staged quote cards and removing a card restores focus to textarea", async () => {
  const chatId = nextChatId();
  const { textarea } = renderComposer(chatId);

  try {
    await act(async () => {
      textQuoteDelivery.capture(WORKSPACE.id)?.deliver({
        source: { kind: "file", path: "docs/ARCHITECTURE.md" },
        text: "Webhook delivery workers persist dead-letter events.",
      });
    });
    await waitFor(() => {
      assert.equal(document.querySelectorAll("[data-quote-chip]").length, 1);
    });

    rejectSend = new Error("Network unavailable");
    const sendButton = screen.getByRole("button", { name: /send/i });
    await act(async () => {
      fireEvent.click(sendButton);
    });
    await waitFor(() => {
      assert.equal(document.querySelectorAll("[data-quote-chip]").length, 1);
    });

    const removeBtn = document.querySelector<HTMLButtonElement>("[data-quote-chip-remove]");
    assert.ok(removeBtn);
    fireEvent.click(removeBtn);
    assert.equal(document.querySelectorAll("[data-quote-chip]").length, 0);
    assert.equal(document.activeElement, textarea);
  } finally {
    discardComposerDraft(chatId);
  }
});

test("FilesPanel offers a Preview/Edit toggle for Markdown files and renders formatted Markdown in Preview mode", async () => {
  render(
    <QueryClientProvider client={queryClient}>
      <CommandSystemProvider>
        <TooltipProvider>
          <FilesPanel
            workspace={WORKSPACE}
            active
            compact={false}
            requestedPath="docs/ARCHITECTURE.md"
            requestedPathKey={1}
          />
        </TooltipProvider>
      </CommandSystemProvider>
    </QueryClientProvider>,
  );

  const previewToggle = await screen.findByRole("button", { name: "Preview" });
  const editToggle = screen.getByRole("button", { name: "Edit" });
  assert.equal(editToggle.getAttribute("aria-pressed"), "true");
  assert.equal(previewToggle.getAttribute("aria-pressed"), "false");

  fireEvent.click(previewToggle);
  await waitFor(() => {
    assert.equal(previewToggle.getAttribute("aria-pressed"), "true");
    assert.ok(document.querySelector('[data-markdown-preview=""]'));
  });
  assert.ok(screen.getByText("Webhook Architecture"));
  assert.ok(screen.getByText("Webhook delivery workers persist dead-letter events."));

  fireEvent.click(editToggle);
  await waitFor(() => {
    assert.equal(document.querySelector('[data-markdown-preview=""]'), null);
    assert.ok(screen.getByRole("textbox", { name: "Edit docs/ARCHITECTURE.md" }));
  });
});

test("SelectionQuoteToolbar evaluates an already-settled selection on mount (lazy-load first selection)", async () => {
  const container = document.createElement("div");
  const row = document.createElement("div");
  row.setAttribute("data-quote-role", "assistant");
  const textNode = document.createTextNode("Already selected before mount");
  row.appendChild(textNode);
  container.appendChild(row);
  document.body.appendChild(container);

  const originalGetSelection = window.getSelection;
  const quoted: Array<{ text: string }> = [];
  const fakeSelection = {
    isCollapsed: false,
    rangeCount: 1,
    anchorNode: textNode,
    anchorOffset: 0,
    focusNode: textNode,
    focusOffset: textNode.data.length,
    toString: () => textNode.data,
    removeAllRanges: () => {},
    getRangeAt: () => ({
      startContainer: textNode,
      endContainer: textNode,
      commonAncestorContainer: textNode,
      getBoundingClientRect: () => ({
        top: 200,
        bottom: 220,
        left: 100,
        right: 300,
        width: 200,
        height: 20,
      }),
      getClientRects: () => [
        { top: 200, bottom: 220, left: 100, right: 300, width: 200, height: 20 },
      ],
    }),
  } as unknown as Selection;

  window.getSelection = () => fakeSelection;
  try {
    const containerRef = { current: container };
    render(
      <SelectionQuoteToolbar
        containerRef={containerRef}
        resolveSource={() => ({ kind: "message", role: "assistant" })}
        onQuote={(q) => quoted.push(q)}
      />,
    );

    const quoteBtn = await waitFor(() => {
      const btn = document.querySelector<HTMLButtonElement>("[data-selection-quote-button]");
      assert.ok(btn, "toolbar should appear for pre-existing selection on mount");
      return btn;
    });
    fireEvent.click(quoteBtn);
    assert.equal(quoted.length, 1);
    assert.equal(quoted[0]?.text, "Already selected before mount");
  } finally {
    window.getSelection = originalGetSelection;
    container.remove();
  }
});
