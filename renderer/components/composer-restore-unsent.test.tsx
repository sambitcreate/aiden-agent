// Installs happy-dom and the fake IPC bridge; must stay the first import.
import { installBotTestIpc } from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, beforeEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { Composer } from "./composer";
import { Toaster, TooltipProvider } from "./ui";
import { CommandSystemProvider } from "../lib/command-system";
import {
  discardComposerDraft,
  getComposerDraftRevision,
  restoreUnsentMessage,
  stageComposerText,
  takeComposerAttachmentSeed,
} from "../lib/composer-draft-store";
import { attachmentsWithBytes } from "../lib/stored-attachments";
import { GRABBED_ELEMENT_SCHEMA_VERSION } from "../shared/browser-element-grab";
import type { Attachment, Chat } from "../lib/types";
import { TEST_WORKSPACE, createTestQueryClient, settle } from "../lib/test-harness";

// A cancelled worktree send hands its message back to the draft. The real
// Composer, already open on that draft (the user left and came back), must
// take both the text and the attachments, not leave them for a later mount.

let queryClient: QueryClient;

const DRAFT = {
  id: "draft-restore",
  title: "New chat",
  messages: [],
  createdAt: 1,
  updatedAt: 1,
} as unknown as Chat;
const NOTES: Attachment = {
  id: "att-notes",
  kind: "text",
  name: "notes.txt",
  mimeType: "text/plain",
  size: 12,
  text: "login steps",
};

beforeEach(() => {
  localStorage.clear();
  installBotTestIpc({
    "settings:get": () => null,
    "app:renderer-ready": () => null,
    "shortcut:get": () => null,
  });
  queryClient = createTestQueryClient();
});

afterEach(() => {
  cleanup();
  queryClient.clear();
  discardComposerDraft(DRAFT.id);
  takeComposerAttachmentSeed(DRAFT.id);
});

function Harness({
  saving,
  onSend = async () => undefined,
}: {
  saving: boolean;
  onSend?: React.ComponentProps<typeof Composer>["onSend"];
}) {
  return (
    <QueryClientProvider client={queryClient}>
      <TooltipProvider>
        <CommandSystemProvider>
          <Composer
            ready
            hasMessages={false}
            chatId={DRAFT.id}
            sessionChat={DRAFT}
            workspace={TEST_WORKSPACE}
            freezeWhileSending
            firstMessageSaving={saving}
            onRenameChat={() => undefined}
            onSend={onSend}
            onStop={() => undefined}
            isGenerating={false}
          />
        </CommandSystemProvider>
      </TooltipProvider>
    </QueryClientProvider>
  );
}

test("an open composer takes back both the text and the attachments of a cancelled send", async () => {
  // Reopened while the send was pending: frozen and empty.
  const view = render(<Harness saving />);
  await settle();
  assert.equal((screen.getByRole("textbox") as HTMLTextAreaElement).value, "");
  assert.equal(
    (screen.getByRole("textbox") as HTMLTextAreaElement).readOnly,
    true,
    "a pending first send freezes the draft",
  );

  await act(async () => {
    restoreUnsentMessage(DRAFT.id, "Fix the login bug", [NOTES]);
  });
  // Cancel then unlocks the draft.
  await act(async () => {
    view.rerender(<Harness saving={false} />);
  });
  await settle();
  assert.equal((screen.getByRole("textbox") as HTMLTextAreaElement).value, "Fix the login bug");
  assert.equal(
    (screen.getByRole("textbox") as HTMLTextAreaElement).readOnly,
    false,
    "cancelling unfreezes it",
  );
  assert.ok(
    screen.queryAllByText("notes.txt").length > 0,
    "the attachment is back in the composer",
  );
  assert.equal(
    takeComposerAttachmentSeed(DRAFT.id),
    undefined,
    "nothing is left waiting for a later mount",
  );
});

test("staged text says a visual added it unless the stager asks for no notice", async () => {
  render(
    <>
      <Harness saving={false} />
      <Toaster />
    </>,
  );
  await settle();
  // The person's own New page or Ask Aiden action: the text arrives quietly.
  await act(async () => stageComposerText(DRAFT.id, "Make a page", { notice: null }));
  await settle();
  assert.equal((screen.getByRole("textbox") as HTMLTextAreaElement).value, "Make a page");
  assert.equal(screen.queryByText("A visual added a follow-up to your draft."), null);
  // A visual's follow-up keeps telling the person where it went.
  await act(async () => stageComposerText(DRAFT.id, "Drill into EMEA"));
  await screen.findByText("A visual added a follow-up to your draft.");
  assert.equal(
    (screen.getByRole("textbox") as HTMLTextAreaElement).value,
    "Make a page\n\nDrill into EMEA",
  );
});

test("with no composer open, the message waits for the next one", async () => {
  restoreUnsentMessage(DRAFT.id, "Fix the login bug", [NOTES]);
  render(<Harness saving={false} />);
  await settle();
  assert.equal((screen.getByRole("textbox") as HTMLTextAreaElement).value, "Fix the login bug");
  assert.ok(screen.queryAllByText("notes.txt").length > 0);
});

test("hydrating image attachment bytes before restoreUnsentMessage restores text, image, and grabbed elements", async () => {
  render(<Harness saving={false} />);
  await settle();

  const storedImage: Attachment = {
    id: "att-img-1",
    kind: "image",
    name: "screenshot.png",
    mimeType: "image/png",
    size: 4,
    url: "aiden-attachment://image/draft-restore/abc123",
  };
  const hydrated = await attachmentsWithBytes(DRAFT.id, [storedImage], async () => ({
    data: "iVBORw0KGgo=",
  }));
  assert.equal(hydrated[0]?.data, "iVBORw0KGgo=");

  await act(async () => {
    restoreUnsentMessage(DRAFT.id, "Check this layout", hydrated, [
      {
        version: GRABBED_ELEMENT_SCHEMA_VERSION,
        id: "el-nav",
        label: "Header nav",
        framework: "react",
        tagName: "nav",
        selector: "header nav",
        htmlSnippet: "<nav></nav>",
        boundingBox: { x: 0, y: 0, width: 320, height: 48 },
        pageUrl: "https://example.com",
        capturedAt: 1,
      },
    ]);
  });
  await settle();

  assert.equal((screen.getByRole("textbox") as HTMLTextAreaElement).value, "Check this layout");
  assert.ok(
    screen.queryAllByText("screenshot.png").length > 0 ||
      screen.queryAllByAltText("screenshot.png").length > 0,
    "the hydrated image attachment is restored",
  );
  assert.ok(screen.queryAllByText("Header nav").length > 0, "the grabbed element chip is restored");
});

test("restoreUnsentMessage restores skill chip, flushes draft immediately, preserves concurrent edits, and tracks voice inputSource", async () => {
  const sent: Array<{
    text: string;
    skillName?: string;
    inputSource?: string;
  }> = [];
  render(
    <Harness
      saving={false}
      onSend={async (text, _attachments, skill, options) => {
        sent.push({
          text,
          skillName: skill?.displayName,
          inputSource: options?.inputSource,
        });
      }}
    />,
  );
  await settle();

  const textbox = screen.getByRole("textbox") as HTMLTextAreaElement;
  const skill = {
    workspaceId: TEST_WORKSPACE.id,
    invocation: {
      version: 1 as const,
      invocationId: "skill-review",
      displayName: "Review PR",
      source: "workspace" as const,
    },
  };

  // 1. Restoring a voice prompt with no concurrent edits flushes localStorage synchronously
  // and keeps inputSource="voice" if re-sent without editing.
  await act(async () => {
    restoreUnsentMessage(DRAFT.id, "Check failing tests", [], [], { inputSource: "voice" });
  });
  await settle();
  assert.equal(textbox.value, "Check failing tests");
  const persisted = localStorage.getItem(`aiden:composer-draft:${DRAFT.id}`);
  assert.ok(persisted, "restored draft must be flushed to localStorage immediately");
  assert.equal(JSON.parse(persisted).text, "Check failing tests");

  await act(async () => {
    fireEvent.keyDown(textbox, { key: "Enter" });
  });
  await settle();
  assert.deepEqual(sent[0], {
    text: "Check failing tests",
    skillName: undefined,
    inputSource: "voice",
  });

  // 2. Editing a restored voice prompt clears inputSource before re-sending.
  await act(async () => {
    restoreUnsentMessage(DRAFT.id, "Voice prompt", [], [], { inputSource: "voice" });
  });
  await settle();
  await act(async () => {
    fireEvent.change(textbox, { target: { value: "Voice prompt edited by hand" } });
  });
  await settle();
  await act(async () => {
    fireEvent.keyDown(textbox, { key: "Enter" });
  });
  await settle();
  assert.deepEqual(sent[1], {
    text: "Voice prompt edited by hand",
    skillName: undefined,
    inputSource: undefined,
  });

  // 3. Concurrent typing before restoreUnsentMessage merges both texts instead of losing either,
  // and restores the skill chip.
  const revBeforeTyping = getComposerDraftRevision(DRAFT.id);
  await act(async () => {
    fireEvent.change(textbox, { target: { value: "Typed during IPC" } });
  });
  await settle();
  assert.ok(getComposerDraftRevision(DRAFT.id) > revBeforeTyping);

  await act(async () => {
    restoreUnsentMessage(DRAFT.id, "Taken back prompt", [NOTES], [], { selectedSkill: skill });
  });
  await settle();
  assert.equal(textbox.value, "Taken back prompt\n\nTyped during IPC");
  assert.ok(screen.queryAllByText("notes.txt").length > 0);
  assert.ok(screen.queryAllByText("Review PR").length > 0, "selected skill chip is restored");
  const mergedRaw = localStorage.getItem(`aiden:composer-draft:${DRAFT.id}`);
  assert.ok(mergedRaw);
  assert.equal(JSON.parse(mergedRaw).text, "Taken back prompt\n\nTyped during IPC");
});
