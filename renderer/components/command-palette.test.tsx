import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { installBotTestIpc } from "../main/bots/test-dom";
import { createBotTestQueryClient, mountWithBotRouter } from "../main/bots/test-providers";
import { useCommandSystem } from "../lib/command-system";
import { DISABLED_APP_CAPABILITIES } from "../lib/app-capabilities";
import { NewChatActionsProvider, type NewChatActions } from "../lib/new-chat-actions";
import { WorkspaceProvider } from "../lib/workspace-context";
import { useProvidersModelInfo } from "../lib/queries";
import type { ChatMeta, Provider, Workspace } from "../lib/types";
import { AppCommandPalette } from "./command-palette";

afterEach(cleanup);

const workspace = {
  id: "ws-1",
  name: "Project",
  folderPath: "/tmp/project",
  permission: "ask",
} as Workspace;
const november = new Date(2026, 10, 11, 11, 11).getTime();

function chat(id: string, title: string, updatedAt = november): ChatMeta {
  return { id, title, workspaceId: workspace.id, createdAt: updatedAt, updatedAt };
}

const newChatActions: NewChatActions = {
  openNewChatIn: async () => undefined,
  openFolderForNewChat: async () => {},
  cloneRepositoryForNewChat: async () => {},
};

function OpenChats() {
  const { palette } = useCommandSystem();
  return (
    <button type="button" onClick={() => palette.openMode("chats")}>
      Open chats
    </button>
  );
}

async function openChatSearch(chats: ChatMeta[]) {
  installBotTestIpc({
    "workspaces:list": () => [workspace],
    "chats:list": () => chats,
    "providers:list": () => [],
    "settings:get": () => ({}),
    "models:info": () => ({}),
  });
  await mountWithBotRouter(
    <WorkspaceProvider>
      <NewChatActionsProvider value={newChatActions}>
        <OpenChats />
        <AppCommandPalette navigationBlockedReason={null} />
      </NewChatActionsProvider>
    </WorkspaceProvider>,
  );
  fireEvent.click(screen.getByRole("button", { name: "Open chats" }));
  const input = await screen.findByLabelText("Search chats");
  await screen.findByText(chats[0].title);
  return input;
}

function optionNames(): string[] {
  return screen.getAllByRole("option").map((option) => option.textContent ?? "");
}

test("chat search ranks title matches and highlights the matched part", async () => {
  const input = await openChatSearch([
    chat("a", "Notes about deploys"),
    chat("b", "Deploy checklist"),
    chat("c", "Weekly review"),
  ]);
  fireEvent.change(input, { target: { value: "deploy" } });

  await waitFor(() => assert.equal(optionNames().length, 2));
  const names = optionNames();
  // The title that starts with the query comes first.
  assert.match(names[0], /^Deploy checklist/u);
  assert.match(names[1], /^Notes about deploys/u);
  const marks = [...document.querySelectorAll("[cmdk-item] mark")].map((mark) => mark.textContent);
  assert.deepEqual(marks, ["Deploy", "deploy"]);
});

test("a chat's date is not searchable, so a day number doesn't match every chat", async () => {
  const input = await openChatSearch([chat("a", "Trip planning"), chat("b", "Budget for Q11")]);
  fireEvent.change(input, { target: { value: "11" } });

  // Both chats were last updated on 11 November; only the title with "11" matches.
  await waitFor(() => assert.equal(optionNames().length, 1));
  assert.match(optionNames()[0], /^Budget for Q11/u);
});

test("the result count is announced once typing pauses", async () => {
  const input = await openChatSearch([chat("a", "Alpha"), chat("b", "Alpine"), chat("c", "Beta")]);
  fireEvent.change(input, { target: { value: "alp" } });
  const region = document.querySelector("[cmdk-root] [aria-live='polite']");
  assert.ok(region);
  assert.equal(region.textContent, "");
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 550));
  });
  assert.equal(region.textContent, "2 results");
});

test("a long chat list shows a page of chats and a Show more row that reveals the rest", async () => {
  const many = Array.from({ length: 70 }, (_, index) =>
    chat(`c${index}`, `Chat ${String(index).padStart(2, "0")}`, november - index),
  );
  const input = await openChatSearch(many);
  const selected = () =>
    document.querySelector("[cmdk-item][aria-selected='true']")?.textContent ?? "";

  // New chat, the 50 newest chats, then Show more.
  await waitFor(() => assert.equal(optionNames().length, 52));
  assert.equal(
    screen.getAllByRole("option")[51].getAttribute("aria-label"),
    "Show 20 more, 20 not shown",
  );
  assert.ok(!screen.queryByText("Chat 50"));

  fireEvent.keyDown(input, { key: "End" });
  await waitFor(() => assert.match(selected(), /^Show 20 more/u));
  fireEvent.keyDown(input, { key: "Enter" });

  // Every chat is reachable, and the first one revealed takes Show more's place.
  await waitFor(() => assert.equal(optionNames().length, 71));
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
  assert.match(selected(), /^Chat 50/u);
  assert.ok(input.isConnected, "Show more keeps the palette open");

  // A new query starts from one page again, and the count names every match
  // (New chat matches too).
  fireEvent.change(input, { target: { value: "chat" } });
  await waitFor(() => assert.equal(optionNames().length, 52));
  assert.match(optionNames()[51], /^Show 20 more/u);
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 550));
  });
  assert.equal(
    document.querySelector("[cmdk-root] [aria-live='polite']")?.textContent,
    "71 results",
  );
});

function PaletteBridge({
  onPalette,
}: {
  onPalette: (palette: ReturnType<typeof useCommandSystem>["palette"]) => void;
}) {
  const { palette } = useCommandSystem();
  onPalette(palette);
  return null;
}

test("command palette gates chat and model-info fetches until the matching mode opens and keeps handlers registered while closed", async () => {
  let chatListCalls = 0;
  let modelInfoCalls = 0;
  let paletteCtrl!: ReturnType<typeof useCommandSystem>["palette"];
  const provider: Provider = {
    id: "openai",
    kind: "openai",
    label: "OpenAI",
    baseUrl: "https://api.openai.com/v1",
    models: ["gpt-5"],
    needsKey: true,
    hasKey: true,
  };
  installBotTestIpc({
    "workspaces:list": () => [workspace],
    "chats:list": () => {
      chatListCalls += 1;
      return [chat("a", "First chat")];
    },
    "providers:list": () => [provider],
    "settings:get": () => ({}),
    "models:info": () => {
      modelInfoCalls += 1;
      return {};
    },
  });

  await mountWithBotRouter(
    <WorkspaceProvider>
      <NewChatActionsProvider value={newChatActions}>
        <PaletteBridge
          onPalette={(palette) => {
            paletteCtrl = palette;
          }}
        />
        <AppCommandPalette navigationBlockedReason={null} />
      </NewChatActionsProvider>
    </WorkspaceProvider>,
  );

  // While closed, palette content is unmounted and fetches nothing.
  assert.equal(document.querySelector("[data-command-palette-content]"), null);
  assert.equal(chatListCalls, 0);
  assert.equal(modelInfoCalls, 0);

  // Opening root commands does not fetch workspace chats or model-info metadata.
  await act(async () => {
    paletteCtrl.openMode("root");
  });
  await screen.findByLabelText("Search commands");
  assert.equal(chatListCalls, 0);
  assert.equal(modelInfoCalls, 0);

  // Switching to models loads models:info but still skips chats:list.
  await act(async () => {
    paletteCtrl.openMode("models");
  });
  await screen.findByLabelText("Search models");
  await waitFor(() => assert.equal(modelInfoCalls, 1));
  assert.equal(chatListCalls, 0);

  // Switching to chats now fetches chats:list.
  await act(async () => {
    paletteCtrl.openMode("chats");
  });
  await screen.findByText("First chat");
  assert.ok(chatListCalls >= 1);

  // Closing unmounts palette content cleanly.
  await act(async () => {
    paletteCtrl.setOpen(false);
  });
  assert.equal(document.querySelector("[data-command-palette-content]"), null);
});

test("⌘K Settings names the Bots rows by their settings and finds their keywords", async () => {
  let paletteCtrl!: ReturnType<typeof useCommandSystem>["palette"];
  installBotTestIpc({
    "workspaces:list": () => [workspace],
    "chats:list": () => [],
    "providers:list": () => [],
    "settings:get": () => ({}),
    "models:info": () => ({}),
  });

  await mountWithBotRouter(
    <WorkspaceProvider>
      <NewChatActionsProvider value={newChatActions}>
        <PaletteBridge
          onPalette={(palette) => {
            paletteCtrl = palette;
          }}
        />
        <AppCommandPalette navigationBlockedReason={null} />
      </NewChatActionsProvider>
    </WorkspaceProvider>,
    {
      capabilities: {
        ...DISABLED_APP_CAPABILITIES,
        platform: "darwin",
        bots: true,
        botComputers: true,
      },
    },
  );

  await act(async () => {
    paletteCtrl.openMode("settings");
  });
  const input = await screen.findByLabelText("Search settings");

  fireEvent.change(input, { target: { value: "message each other" } });
  await waitFor(() => assert.equal(optionNames().length, 1));
  assert.match(optionNames()[0], /^Bot messaging/u);

  fireEvent.change(input, { target: { value: "bot computers" } });
  await waitFor(() => assert.ok(optionNames().some((name) => /^Bot computers/u.test(name))));

  fireEvent.change(input, { target: { value: "chat heads" } });
  await waitFor(() => assert.equal(optionNames().length, 1));
  assert.match(optionNames()[0], /^Bot bubbles/u);
});

test("a long model list paginates at 50 rows and reveals the rest via Show more", async () => {
  let paletteCtrl!: ReturnType<typeof useCommandSystem>["palette"];
  const manyModels = Array.from(
    { length: 70 },
    (_, index) => `model-${String(index).padStart(2, "0")}`,
  );
  const provider: Provider = {
    id: "openai",
    kind: "openai",
    label: "OpenAI",
    baseUrl: "https://api.openai.com/v1",
    models: manyModels,
    needsKey: true,
    hasKey: true,
  };
  installBotTestIpc({
    "workspaces:list": () => [workspace],
    "chats:list": () => [],
    "providers:list": () => [provider],
    "settings:get": () => ({}),
    "models:info": () => ({}),
  });

  await mountWithBotRouter(
    <WorkspaceProvider>
      <NewChatActionsProvider value={newChatActions}>
        <PaletteBridge
          onPalette={(palette) => {
            paletteCtrl = palette;
          }}
        />
        <AppCommandPalette navigationBlockedReason={null} />
      </NewChatActionsProvider>
    </WorkspaceProvider>,
  );

  await act(async () => {
    paletteCtrl.openMode("models");
  });
  const input = await screen.findByLabelText("Search models");

  await waitFor(() => assert.equal(optionNames().length, 51));
  assert.equal(
    screen.getAllByRole("option")[50].getAttribute("aria-label"),
    "Show 20 more, 20 not shown",
  );
  assert.equal(
    optionNames().some((name) => /Model 50/i.test(name)),
    false,
  );

  fireEvent.click(screen.getAllByRole("option")[50]);
  await waitFor(() => assert.equal(optionNames().length, 70));
  assert.ok(optionNames().some((name) => /Model 50/i.test(name)));
  assert.ok(input.isConnected);
});

test("useProvidersModelInfo reuses cached descriptor and data when wrapper arrays recreate around unchanged providers", async () => {
  let infoCalls = 0;
  const provider: Provider = {
    id: "openai",
    kind: "openai",
    label: "OpenAI",
    baseUrl: "https://api.openai.com/v1",
    models: ["gpt-5", "gpt-5-mini"],
    modelMetadata: { "gpt-5": { source: "provider", contextLength: 200_000 } },
    needsKey: true,
    hasKey: true,
  };
  installBotTestIpc({
    "models:info": () => {
      infoCalls += 1;
      return {
        "gpt-5": {
          id: "gpt-5",
          displayName: "GPT-5",
          contextLength: 200_000,
          reasoning: true,
          images: true,
        },
      };
    },
  });

  const snapshots: Array<Record<string, Record<string, unknown>>> = [];
  function Probe({ providers }: { providers: Provider[] }) {
    const result = useProvidersModelInfo(providers);
    snapshots.push(result.data);
    return <div data-loading={String(result.isLoading)} />;
  }

  const qc = createBotTestQueryClient();
  const view = render(
    <QueryClientProvider client={qc}>
      <Probe providers={[provider]} />
    </QueryClientProvider>,
  );
  await waitFor(() =>
    assert.equal(
      (snapshots[snapshots.length - 1]?.openai?.["gpt-5"] as { displayName?: string } | undefined)
        ?.displayName,
      "GPT-5",
    ),
  );
  assert.equal(infoCalls, 1);
  const settled = snapshots[snapshots.length - 1]!;

  view.rerender(
    <QueryClientProvider client={qc}>
      <Probe providers={[provider]} />
    </QueryClientProvider>,
  );
  assert.equal(infoCalls, 1);
  assert.equal(snapshots[snapshots.length - 1], settled);
});

test("chats mode lists regular chats across all workspaces with workspace labels, active-workspace tie-breaking, and deep-link lookup", async () => {
  const otherWorkspace = {
    id: "ws-2",
    name: "Payments",
    folderPath: "/tmp/payments",
    permission: "ask",
  } as Workspace;
  const listArgs: unknown[] = [];
  installBotTestIpc({
    "workspaces:list": () => [workspace, otherWorkspace],
    "chats:list": (workspaceId?: unknown) => {
      listArgs.push(workspaceId);
      return [
        {
          id: "chat-other-1",
          title: "Deploy checklist",
          workspaceId: otherWorkspace.id,
          createdAt: november + 1000,
          updatedAt: november + 1000,
        },
        {
          id: "chat-active-1",
          title: "Deploy checklist",
          workspaceId: workspace.id,
          createdAt: november,
          updatedAt: november,
        },
        {
          id: "chat-other-2",
          title: "Billing webhook",
          workspaceId: otherWorkspace.id,
          createdAt: november - 1000,
          updatedAt: november - 1000,
        },
      ];
    },
    "providers:list": () => [],
    "settings:get": () => ({}),
    "models:info": () => ({}),
  });

  await mountWithBotRouter(
    <WorkspaceProvider>
      <NewChatActionsProvider value={newChatActions}>
        <OpenChats />
        <AppCommandPalette navigationBlockedReason={null} />
      </NewChatActionsProvider>
    </WorkspaceProvider>,
  );

  fireEvent.click(screen.getByRole("button", { name: "Open chats" }));
  const input = await screen.findByLabelText("Search chats");
  await screen.findByText("Billing webhook");

  // Unscoped regular-chat fetch (no workspaceId passed).
  assert.ok(listArgs.length >= 1);
  assert.equal(listArgs[0], undefined);

  // Active-workspace match ranks ahead of other workspace on equal query score,
  // and each row displays its workspace name.
  fireEvent.change(input, { target: { value: "deploy" } });
  await waitFor(() => assert.equal(optionNames().length, 2));
  const deployNames = optionNames();
  assert.match(deployNames[0], /^Deploy checklist.*Project/u);
  assert.match(deployNames[1], /^Deploy checklist.*Payments/u);

  // Pasting an aiden://chat/<id> link surfaces the matching chat immediately.
  fireEvent.change(input, { target: { value: "aiden://chat/chat-other-2" } });
  await waitFor(() => assert.equal(optionNames().length, 1));
  assert.match(optionNames()[0], /^Billing webhook.*Payments/u);
});

test("chat search hides Assistant threads and removed-workspace chats, labels No workspace as Chats, and hints at missing deep links", async () => {
  const noWorkspaceA = {
    id: "nows-a-0001",
    name: "No workspace",
    folderPath: "/tmp/a",
    permission: "ask",
    noWorkspace: true,
  } as Workspace;
  const noWorkspaceB = {
    id: "nows-b-0002",
    name: "No workspace",
    folderPath: "/tmp/b",
    permission: "ask",
    noWorkspace: true,
  } as Workspace;
  installBotTestIpc({
    "workspaces:list": () => [workspace, noWorkspaceA, noWorkspaceB],
    "chats:list": () => [
      chat("regular-1", "Regular chat"),
      { ...chat("assistant-1", "Assistant thread"), workspaceId: "assistant" },
      { ...chat("orphan-1", "Removed workspace chat"), workspaceId: "removed-ws" },
      {
        id: "nows-chat-a",
        title: "Scratch note",
        workspaceId: noWorkspaceA.id,
        createdAt: november,
        updatedAt: november,
      },
      {
        id: "nows-chat-b",
        title: "Quick thought",
        workspaceId: noWorkspaceB.id,
        createdAt: november,
        updatedAt: november,
      },
    ],
    "providers:list": () => [],
    "settings:get": () => ({}),
    "models:info": () => ({}),
  });

  await mountWithBotRouter(
    <WorkspaceProvider>
      <NewChatActionsProvider value={newChatActions}>
        <OpenChats />
        <AppCommandPalette navigationBlockedReason={null} />
      </NewChatActionsProvider>
    </WorkspaceProvider>,
  );
  fireEvent.click(screen.getByRole("button", { name: "Open chats" }));
  const input = await screen.findByLabelText("Search chats");
  await screen.findByText("Regular chat");
  await screen.findByText("Scratch note");

  const names = optionNames();
  const namesText = names.join("\n");
  assert.ok(names.some((name) => /^Quick thought.*Chats/u.test(name)));
  assert.ok(names.some((name) => /^Scratch note.*Chats/u.test(name)));
  assert.doesNotMatch(namesText, /Assistant thread|Removed workspace chat/u);
  assert.doesNotMatch(namesText, /nows-a-0001|nows-b-0002|No workspace ·/u);

  fireEvent.change(input, { target: { value: "aiden://chat/missing-chat" } });
  await waitFor(() =>
    assert.ok(screen.getByText(/No saved chat matches that link/u, { exact: false })),
  );
  assert.equal(screen.queryAllByRole("option").length, 0);
});
