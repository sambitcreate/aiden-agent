import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { installBotTestIpc } from "../main/bots/test-dom";
import { AppCapabilitiesProvider, DISABLED_APP_CAPABILITIES } from "../lib/app-capabilities";
import { OPEN_IMAGE_WORKFLOW_EVENT } from "./assistant-image-actions";
import { MessageList } from "./message-list";
import type { ChatMessage } from "../lib/types";
import type { ChatArtifactV1 } from "../shared/chat-artifacts";

afterEach(cleanup);

const PNG =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
const image = { id: "img-1", name: "Generated image.png", mimeType: "image/png", kind: "image" as const, size: 68, data: PNG };

function settled(): ChatMessage[] {
  return [{ id: "assistant-1", role: "assistant", content: "Here it is.", createdAt: 1, attachments: [image] }];
}

function list(messages: ChatMessage[], artifacts: ChatArtifactV1[] = [], streamingText: string | null = null) {
  return (
    <MessageList
      chatId="chat-1"
      messages={messages}
      streamingText={streamingText}
      streamingReasoning={null}
      streamingArtifacts={artifacts}
      timeline={null}
      liveSubagents={[]}
      subagentsEnabled={false}
      onOpenSubagent={() => undefined}
      agentActivity={null}
      error={null}
    />
  );
}

const flush = () => act(() => new Promise<void>((resolve) => setTimeout(resolve, 0)));

test("a settled generated image stands alone with its name, size and actions below it", async () => {
  const calls = installBotTestIpc({ "chats:saveImageToDownloads": () => ({ path: "/Users/me/Downloads/Generated image.png" }) });
  render(list(settled()));
  const figure = document.querySelector("[data-assistant-image='img-1']") as HTMLElement;
  assert.ok(figure);
  const open = within(figure).getByRole("button", { name: "Open Generated image.png preview" });
  assert.equal(open.querySelectorAll("svg").length, 0, "no control overlays the image");
  assert.ok(within(figure).getByText("Generated image.png · 68 B"));

  fireEvent.click(within(figure).getByRole("button", { name: "Save" }));
  await flush();
  assert.deepEqual(
    calls.filter((call) => call.channel.startsWith("chats:")),
    [{ channel: "chats:saveImageToDownloads", args: [{ chatId: "chat-1", attachmentId: "img-1" }] }],
  );

  fireEvent.click(within(figure).getByRole("button", { name: "Expand" }));
  const dialog = await screen.findByRole("dialog");
  assert.ok(within(dialog).getByRole("img", { name: "Generated image.png" }));
});

test("the caption's Copy button copies the stored image without a pointer menu", async () => {
  const calls = installBotTestIpc({ "chats:copyImage": () => true });
  render(list(settled()));
  const figure = document.querySelector("[data-assistant-image='img-1']") as HTMLElement;
  const buttons = within(figure).getAllByRole("button").map((button) => button.getAttribute("aria-label"));
  assert.deepEqual(buttons.slice(1), ["Expand", "Copy", "Save"]);
  fireEvent.click(within(figure).getByRole("button", { name: "Copy" }));
  await flush();
  assert.deepEqual(
    calls.filter((call) => call.channel.startsWith("chats:")),
    [{ channel: "chats:copyImage", args: [{ chatId: "chat-1", attachmentId: "img-1" }] }],
  );
});

test("a history image loads lazily into a box reserved from its header size", () => {
  installBotTestIpc();
  render(list(settled()));
  const img = screen.getByRole("img", { name: "Generated image.png" });
  assert.equal(img.getAttribute("loading"), "lazy");
  assert.equal(img.getAttribute("decoding"), "async");
  assert.deepEqual([img.getAttribute("width"), img.getAttribute("height")], ["1", "1"]);
  const box = screen.getByRole("button", { name: "Open Generated image.png preview" });
  assert.equal(box.style.aspectRatio.replace(/\s/gu, ""), "1/1");
});

test("right-click offers save, copy and the full view", async () => {
  const calls = installBotTestIpc({ "chats:copyImage": () => true });
  render(list(settled()));
  fireEvent.contextMenu(screen.getByRole("button", { name: "Open Generated image.png preview" }));
  const menu = await screen.findByRole("menu");
  assert.deepEqual(
    within(menu).getAllByRole("menuitem").map((item) => item.textContent),
    ["Save to Downloads", "Copy image", "Open full view"],
  );
  fireEvent.click(within(menu).getByRole("menuitem", { name: "Copy image" }));
  await flush();
  assert.deepEqual(
    calls.filter((call) => call.channel.startsWith("chats:")),
    [{ channel: "chats:copyImage", args: [{ chatId: "chat-1", attachmentId: "img-1" }] }],
  );
});

test("an image still streaming in can be expanded but not yet saved", () => {
  installBotTestIpc();
  render(list([], [{ version: 1, kind: "image", attachment: image }], "Here it is."));
  const figure = document.querySelector("[data-assistant-image='img-1']") as HTMLElement;
  assert.ok(within(figure).getByRole("button", { name: "Expand" }));
  assert.equal(within(figure).queryByRole("button", { name: "Save" }), null);
  assert.equal(within(figure).queryByRole("button", { name: "Copy" }), null);
  assert.equal(within(figure).queryByRole("button", { name: "Open in Images" }), null);
});

test("Open in Images imports the image into a blank workflow with an Image Input node and never auto-runs", async () => {
  const assetId = "a".repeat(64);
  const calls = installBotTestIpc({
    "imageWorkflows:import-image": () => ({
      assetId,
      mimeType: "image/png",
      width: 1,
      height: 1,
      bytes: 68,
      url: "aiden-asset://img",
    }),
    "imageWorkflows:create": (request: unknown) => {
      const { title } = request as { title?: string };
      return {
        workflow: {
          schemaVersion: 1,
          id: "wf-from-chat",
          title: title ?? "Untitled",
          revision: 1,
          createdAt: 100,
          updatedAt: 100,
          viewport: { x: 0, y: 0, zoom: 1 },
          nodes: [],
          edges: [],
          settings: { concurrency: 2 },
        },
      };
    },
    "imageWorkflows:save": () => ({ ok: true, revision: 2 }),
  });

  const navigated: string[] = [];
  const onOpen = (event: Event) => {
    const workflowId = (event as CustomEvent<{ workflowId?: string }>).detail?.workflowId;
    if (workflowId) navigated.push(workflowId);
  };
  window.addEventListener(OPEN_IMAGE_WORKFLOW_EVENT, onOpen);
  try {
    render(
      <AppCapabilitiesProvider capabilities={{ ...DISABLED_APP_CAPABILITIES, createImages: true }}>
        {list(settled())}
      </AppCapabilitiesProvider>,
    );
    const figure = document.querySelector("[data-assistant-image='img-1']") as HTMLElement;
    const button = within(figure).getByRole("button", { name: "Open in Images" });
    fireEvent.click(button);
    await flush();
    await flush();

    const imageCalls = calls.filter((call) => call.channel.startsWith("imageWorkflows:"));
    assert.deepEqual(
      imageCalls.map((call) => call.channel),
      ["imageWorkflows:import-image", "imageWorkflows:create", "imageWorkflows:save"],
      "imports, creates blank workflow, and saves without auto-running",
    );

    const importArg = imageCalls[0]!.args[0] as { source: string; name: string; mimeType: string; data: Uint8Array };
    assert.equal(importArg.source, "bytes");
    assert.equal(importArg.name, "Generated image.png");
    assert.equal(importArg.mimeType, "image/png");
    assert.equal(importArg.data.byteLength, Buffer.from(PNG, "base64").byteLength);
    assert.deepEqual([...importArg.data.slice(0, 4)], [0x89, 0x50, 0x4e, 0x47]);

    const createArg = imageCalls[1]!.args[0] as { template: string; title: string };
    assert.equal(createArg.template, "blank");
    assert.equal(createArg.title, "Generated image");

    const saveArg = imageCalls[2]!.args[0] as {
      workflowId: string;
      baseRevision: number;
      document: { nodes: Array<{ type: string; data: { assetId?: string; label?: string } }> };
    };
    assert.equal(saveArg.workflowId, "wf-from-chat");
    assert.equal(saveArg.baseRevision, 1);
    assert.equal(saveArg.document.nodes.length, 1);
    assert.equal(saveArg.document.nodes[0]!.type, "image-input");
    assert.equal(saveArg.document.nodes[0]!.data.assetId, assetId);
    assert.equal(saveArg.document.nodes[0]!.data.label, "Generated image.png");
    assert.deepEqual(navigated, ["wf-from-chat"]);
  } finally {
    window.removeEventListener(OPEN_IMAGE_WORKFLOW_EVENT, onOpen);
  }
});

test("right-click offers Open in Images when createImages capability is enabled", async () => {
  installBotTestIpc();
  render(
    <AppCapabilitiesProvider capabilities={{ ...DISABLED_APP_CAPABILITIES, createImages: true }}>
      {list(settled())}
    </AppCapabilitiesProvider>,
  );
  fireEvent.contextMenu(screen.getByRole("button", { name: "Open Generated image.png preview" }));
  const menu = await screen.findByRole("menu");
  assert.deepEqual(
    within(menu).getAllByRole("menuitem").map((item) => item.textContent),
    ["Save to Downloads", "Copy image", "Open in Images", "Open full view"],
  );
});
