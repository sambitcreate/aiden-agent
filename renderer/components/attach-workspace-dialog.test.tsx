// Installs happy-dom and the fake IPC bridge; must stay the first import.
import { installBotTestIpc } from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { Toaster } from "./ui";
import type { Chat, Workspace } from "../lib/types";
import { attachableProjectWorkspaces, AttachWorkspaceDialog } from "./attach-workspace-dialog";
import { emptyDesignCanvas } from "../shared/design-canvas/schema";
import {
  DESIGN_CANVAS_SAVE_DELAY_MS,
  resetClosedRefusedCanvasesForTests,
  useDesignCanvas,
} from "../design/use-design-canvas";
import { hasRefusedDesignCanvas } from "../design/design-refused-store";

const WORKSPACES: Workspace[] = [
  {
    id: "default",
    name: "No workspace",
    folderPath: "/tmp/nows",
    permission: "ask",
    noWorkspace: true,
    createdAt: 1,
    updatedAt: 50,
  },
  {
    id: "assistant",
    name: "Assistant",
    folderPath: "/tmp/asst",
    permission: "ask",
    createdAt: 1,
    updatedAt: 40,
  },
  { id: "folderless", name: "Folderless", permission: "ask", createdAt: 1, updatedAt: 30 },
  {
    id: "ws-alpha",
    name: "Alpha",
    folderPath: "/Users/me/alpha",
    permission: "ask",
    createdAt: 1,
    updatedAt: 20,
  },
  {
    id: "ws-beta",
    name: "Beta",
    folderPath: "/Users/me/beta",
    permission: "ask",
    createdAt: 1,
    updatedAt: 100,
  },
];

afterEach(() => {
  cleanup();
  resetClosedRefusedCanvasesForTests();
});

test("attachableProjectWorkspaces keeps only folder-backed project workspaces sorted by recency", () => {
  assert.deepEqual(
    attachableProjectWorkspaces(WORKSPACES).map((ws) => ws.id),
    ["ws-beta", "ws-alpha"],
  );
});

test("AttachWorkspaceDialog attaches immediately when scratch folder is empty", async () => {
  const calls = installBotTestIpc({
    "chats:inspectAttachFiles": () => ({
      hasFiles: false,
      totalBytes: 0,
      truncated: false,
      entries: [],
    }),
    "chats:attachToWorkspace": () => ({
      chat: {
        id: "chat-1",
        title: "Quick",
        workspaceId: "ws-beta",
        createdAt: 1,
        updatedAt: 2,
        messages: [],
      } satisfies Chat,
      copiedPaths: [],
      oldWorkspaceId: "nows-1",
    }),
  });

  let closed = false;
  let attachedTo = "";
  render(
    <AttachWorkspaceDialog
      open
      onOpenChange={(next) => {
        if (!next) closed = true;
      }}
      chatId="chat-1"
      workspaces={WORKSPACES}
      onAttached={(_result, target) => {
        attachedTo = target?.id ?? "no-workspace";
      }}
    />,
  );

  // Filter input narrows the list to Beta only.
  fireEvent.change(screen.getByLabelText("Filter workspaces"), { target: { value: "Beta" } });
  assert.equal(screen.queryByRole("button", { name: /Alpha/u }), null);
  const betaBtn = screen.getByRole("button", { name: /Beta/u });

  await act(async () => {
    fireEvent.click(betaBtn);
  });

  assert.deepEqual(calls, [
    { channel: "chats:inspectAttachFiles", args: ["chat-1"] },
    {
      channel: "chats:attachToWorkspace",
      args: [{ chatId: "chat-1", targetWorkspaceId: "ws-beta" }],
    },
  ]);
  assert.equal(attachedTo, "ws-beta");
  assert.equal(closed, true);
});

test("AttachWorkspaceDialog shows scratch-file preflight and respects Trash vs Copy", async () => {
  const attachCalls: unknown[] = [];
  installBotTestIpc({
    "chats:inspectAttachFiles": () => ({
      hasFiles: true,
      totalBytes: 512,
      truncated: false,
      entries: [{ relativePath: "notes.md", sizeBytes: 512, isDirectory: false }],
    }),
    "chats:attachToWorkspace": (input) => {
      attachCalls.push(input);
      return {
        chat: {
          id: "chat-1",
          title: "Quick",
          workspaceId: "ws-alpha",
          createdAt: 1,
          updatedAt: 2,
          messages: [],
        } satisfies Chat,
        copiedPaths: [],
        oldWorkspaceId: "nows-1",
      };
    },
  });

  render(
    <AttachWorkspaceDialog
      open
      onOpenChange={() => undefined}
      chatId="chat-1"
      workspaces={WORKSPACES}
      onAttached={() => undefined}
    />,
  );

  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: /Alpha/u }));
  });

  // Preflight lists notes.md and does NOT call attachToWorkspace yet.
  assert.equal(attachCalls.length, 0);
  assert.equal(Boolean(screen.getByText("notes.md")), true);

  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: "Leave behind (Trash)" }));
  });

  assert.deepEqual(attachCalls, [
    { chatId: "chat-1", targetWorkspaceId: "ws-alpha", fileAction: "trash" },
  ]);
});

test("AttachWorkspaceDialog says so when the chat's canvas was too large to bring along", async () => {
  installBotTestIpc({
    "chats:inspectAttachFiles": () => ({
      hasFiles: false,
      totalBytes: 0,
      truncated: false,
      entries: [],
    }),
    "chats:attachToWorkspace": () => ({
      chat: {
        id: "chat-1",
        title: "Quick",
        workspaceId: "ws-beta",
        createdAt: 1,
        updatedAt: 2,
        messages: [],
      } satisfies Chat,
      copiedPaths: [],
      oldWorkspaceId: "nows-1",
      canvasCarried: false,
    }),
  });
  render(
    <>
      <Toaster />
      <AttachWorkspaceDialog
        open
        onOpenChange={() => undefined}
        chatId="chat-1"
        workspaces={WORKSPACES}
        onAttached={() => undefined}
      />
    </>,
  );
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: /Beta/u }));
  });
  assert.ok(await screen.findByText("The canvas was too large to bring along."));
});

test("from a project workspace the dialog moves the chat: No workspace first, the current workspace left out, no file step", async () => {
  const calls = installBotTestIpc({
    "chats:attachToWorkspace": () => ({
      chat: {
        id: "chat-1",
        title: "Parser",
        workspaceId: "nows-7",
        createdAt: 1,
        updatedAt: 2,
        messages: [],
      } satisfies Chat,
      copiedPaths: [],
      oldWorkspaceId: "ws-alpha",
    }),
  });
  const targets: Array<string | null> = [];
  render(
    <AttachWorkspaceDialog
      open
      onOpenChange={() => undefined}
      chatId="chat-1"
      workspaces={WORKSPACES}
      sourceWorkspace={WORKSPACES.find((ws) => ws.id === "ws-alpha")!}
      onAttached={(_result, target) => {
        targets.push(target?.id ?? null);
      }}
    />,
  );

  assert.equal(Boolean(screen.getByRole("heading", { name: "Move to workspace" })), true);
  const rows = screen.getAllByRole("button").filter((button) => button.closest("ul"));
  assert.deepEqual(
    rows.map((row) => row.querySelector(".font-medium")?.textContent),
    ["No workspace", "Beta"],
  );

  await act(async () => {
    fireEvent.click(rows[0]!);
  });
  assert.deepEqual(calls, [
    { channel: "chats:attachToWorkspace", args: [{ chatId: "chat-1", toNoWorkspace: true }] },
  ]);
  assert.deepEqual(targets, [null]);
});

test("AttachWorkspaceDialog blocks moving a chat while its workspace has a refused Design canvas, then allows move after discard", async () => {
  const doc = { ...emptyDesignCanvas(), revision: 1 };
  const calls = installBotTestIpc({
    "designCanvas:get": () => doc,
    "designCanvas:save": () => ({ ok: false, reason: "invalid", issues: ["too large"] }),
    "chats:attachToWorkspace": () => ({
      chat: {
        id: "chat-1",
        title: "Parser",
        workspaceId: "ws-beta",
        createdAt: 1,
        updatedAt: 2,
        messages: [],
      } satisfies Chat,
      copiedPaths: [],
      oldWorkspaceId: "ws-alpha",
    }),
  });

  let canvas!: ReturnType<typeof useDesignCanvas>;
  function Harness() {
    canvas = useDesignCanvas("ws-alpha", "chat-1");
    return null;
  }
  const mountedCanvas = render(<Harness />);
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 10));
  });
  await act(async () => {
    canvas.change((current) => ({
      ...current,
      frames: [
        ...current.frames,
        {
          id: "oversized",
          kind: "note",
          title: "oversized",
          x: 0,
          y: 0,
          w: 200,
          h: 120,
          text: "x",
          pageId: "page-1",
          createdBy: "person",
        },
      ],
    }));
  });
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, DESIGN_CANVAS_SAVE_DELAY_MS + 30));
  });
  assert.equal(canvas.saveError, "refused");
  assert.equal(hasRefusedDesignCanvas("ws-alpha"), true);
  assert.equal(document.documentElement.dataset.aidenDirty, "1");

  const targets: Array<string | null> = [];
  render(
    <AttachWorkspaceDialog
      open
      onOpenChange={() => undefined}
      chatId="chat-1"
      workspaces={WORKSPACES}
      sourceWorkspace={WORKSPACES.find((ws) => ws.id === "ws-alpha")!}
      onAttached={(_result, target) => {
        targets.push(target?.id ?? null);
      }}
    />,
  );

  const betaBtn = screen.getByRole("button", { name: /Beta/u });
  await act(async () => {
    fireEvent.click(betaBtn);
  });
  assert.equal(
    calls.some((call) => call.channel === "chats:attachToWorkspace"),
    false,
    "move must be blocked while workspace has a refused Design canvas",
  );
  assert.ok(screen.getByText(/Resolve or discard the unsaved Design canvas error/u));

  // Discarding resolves the refusal, clears the close guard, and unblocks moving the chat.
  await act(async () => {
    canvas.discard();
  });
  assert.equal(hasRefusedDesignCanvas("ws-alpha"), false);
  assert.equal(document.documentElement.dataset.aidenDirty, "0");

  await act(async () => {
    fireEvent.click(betaBtn);
  });
  assert.equal(
    calls.some((call) => call.channel === "chats:attachToWorkspace"),
    true,
    "move succeeds once refused Design canvas is resolved",
  );
  assert.deepEqual(targets, ["ws-beta"]);
  mountedCanvas.unmount();
});
