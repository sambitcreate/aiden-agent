// Installs happy-dom and the fake IPC bridge; must stay the first import.
import { installBotTestIpc } from "../main/bots/test-dom";
import assert from "node:assert/strict";
import * as React from "react";
import { afterEach, beforeEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { emptyDesignCanvas } from "../shared/design-canvas/schema";
import {
  DESIGN_CANVAS_SAVE_DELAY_MS,
  resetClosedRefusedCanvasesForTests,
  useDesignCanvas,
} from "../design/use-design-canvas";
import { hasRefusedDesignCanvas } from "../design/design-refused-store";
import { mountWithBotRouter } from "../main/bots/test-providers";
import { NewChatActionsProvider } from "../lib/new-chat-actions";
import { queryKeys } from "../lib/queries";
import type { ChatMeta, Workspace } from "../lib/types";
import { WorkspaceProvider } from "../lib/workspace-context";
import { writeSidebarPreferences } from "../lib/use-sidebar-view";
import { ChatSidebar } from "./chat-sidebar";
import { EnvironmentPanelProvider } from "./environment-panel";
import { WorkspaceTerminalProvider } from "./terminal-drawer";

function workspace(id: string, folderPath: string): Workspace {
  return { id, name: id, folderPath, permission: "full", createdAt: 1, updatedAt: 1 };
}

function chat(id: string, workspaceId: string, updatedAt: number): ChatMeta {
  return { id, title: `Chat ${id}`, workspaceId, createdAt: 1, updatedAt };
}

let workspaces: Workspace[];
let chats: ChatMeta[];
let clears: number;

const NEW_CHAT_ACTIONS = {
  openNewChatIn: async () => undefined,
  openFolderForNewChat: async () => undefined,
  cloneRepositoryForNewChat: async () => undefined,
};

beforeEach(() => {
  localStorage.clear();
  clears = 0;
  workspaces = [workspace("site", "/Users/person/site"), workspace("docs", "/Users/person/docs")];
  chats = [chat("hero", "site", 30), chat("pricing", "site", 20), chat("guide", "docs", 25)];
  installBotTestIpc({
    "settings:get": () => null,
    "shortcut:get": () => null,
    "workspaces:list": () => workspaces,
    "chats:list": () => chats,
    "browser:link-preference": () => "ask",
  });
});

afterEach(() => {
  cleanup();
  resetClosedRefusedCanvasesForTests();
});

/**
 * The layout's side of the scope: only the person's ‹ All workspaces clears it,
 * and only their "Show only <workspace>" brings it back.
 */
function ScopedSidebar({ initialScope }: { initialScope: string | null }) {
  const [cleared, setCleared] = React.useState(false);
  return (
    <WorkspaceProvider>
      <WorkspaceTerminalProvider>
        <EnvironmentPanelProvider>
          <NewChatActionsProvider value={NEW_CHAT_ACTIONS}>
            <ChatSidebar
              activeChatId="hero"
              scopeWorkspaceId={cleared ? null : initialScope}
              onClearScope={() => {
                clears += 1;
                setCleared(true);
              }}
              restorableScopeWorkspaceId={cleared ? initialScope : null}
              onRestoreScope={() => setCleared(false)}
            />
          </NewChatActionsProvider>
        </EnvironmentPanelProvider>
      </WorkspaceTerminalProvider>
    </WorkspaceProvider>
  );
}

async function mountScoped(scope: string | null) {
  const mounted = await mountWithBotRouter(null, {
    initialPath: "/",
    sidebar: <ScopedSidebar initialScope={scope} />,
  });
  await screen.findByRole("button", { name: /^Chat hero/u });
  return mounted;
}

const chatRows = () =>
  screen
    .getAllByRole("button")
    .map((button) => button.textContent ?? "")
    .filter((text) => text.startsWith("Chat "));

const backRow = () => screen.getByRole("button", { name: "All workspaces" });
const restoreRow = () => screen.queryByRole("button", { name: "Show only site" });
const fullList = () => screen.getByRole("button", { name: /Expand docs/u });

test("a scoped sidebar lists only the workspace's chats under its name and path, after ‹ All workspaces", async () => {
  await mountScoped("site");
  await waitFor(() => assert.deepEqual(chatRows(), ["Chat hero", "Chat pricing"]));

  const heading = screen.getByRole("heading", { name: "site" });
  const group = heading.closest("[data-sidebar-scope]");
  assert.ok(group, "the heading leads the scoped group");
  assert.ok(
    within(group as HTMLElement).getByTitle("/Users/person/site"),
    "the path shows under the name",
  );
  assert.equal(
    screen.queryByRole("button", { name: /docs/u }),
    null,
    "other workspaces are hidden",
  );

  const list = backRow().closest("[data-sidebar-scope-list]");
  assert.ok(list);
  const firstRow = list.querySelector("[data-roving-item]");
  assert.equal(firstRow, backRow(), "‹ All workspaces is the first row");
});

test("‹ All workspaces brings every workspace back, and Show only <workspace> scopes again", async () => {
  await mountScoped("site");
  assert.equal(restoreRow(), null, "nothing to restore while scoped");
  await act(async () => {
    fireEvent.click(backRow());
  });
  assert.equal(clears, 1);
  await waitFor(() => fullList());
  assert.equal(screen.queryByRole("button", { name: "All workspaces" }), null);

  const restore = restoreRow();
  assert.ok(restore, "the cleared workspace is offered back");
  await act(async () => {
    fireEvent.click(restore);
  });
  await waitFor(() => assert.deepEqual(chatRows(), ["Chat hero", "Chat pricing"]));
  backRow();
  assert.equal(restoreRow(), null);
});

test("arrow keys in a scoped sidebar start from ‹ All workspaces", async () => {
  await mountScoped("site");
  const hero = screen.getByRole("button", { name: /^Chat hero/u });
  // The open chat holds the list's Tab stop, as in the unscoped sidebar.
  assert.equal(hero.getAttribute("tabindex"), null);
  assert.equal(backRow().getAttribute("tabindex"), "-1");

  hero.focus();
  fireEvent.keyDown(hero, { key: "ArrowUp" });
  assert.equal(document.activeElement, backRow(), "↑ from the first chat reaches the back row");
  fireEvent.keyDown(backRow(), { key: "ArrowDown" });
  assert.equal(document.activeElement, hero);
  fireEvent.keyDown(hero, { key: "Home" });
  assert.equal(document.activeElement, backRow(), "Home lands on the back row");
});

test("a scope with no chats right now shows every workspace and comes back with its chats", async () => {
  const { queryClient } = await mountScoped("site");
  const siteChats = queryClient
    .getQueryData<ChatMeta[]>(queryKeys.chatsIn(undefined))
    ?.filter((entry) => entry.workspaceId === "site");
  assert.equal(siteChats?.length, 2);

  // The list empties for a moment (a refetch, or the last chats archived elsewhere).
  await act(async () => {
    queryClient.setQueryData<ChatMeta[]>(queryKeys.chatsIn(undefined), (current) =>
      current?.filter((entry) => entry.workspaceId !== "site"),
    );
  });
  await waitFor(() => fullList());
  assert.equal(
    screen.queryByRole("button", { name: "All workspaces" }),
    null,
    "no empty scoped list",
  );
  assert.equal(clears, 0, "the scope is not cleared for good");

  await act(async () => {
    queryClient.setQueryData<ChatMeta[]>(queryKeys.chatsIn(undefined), (current) => [
      ...(siteChats ?? []),
      ...(current ?? []),
    ]);
  });
  await waitFor(() => assert.deepEqual(chatRows(), ["Chat hero", "Chat pricing"]));
  backRow();
});

test("a removed workspace shows every workspace without clearing the scope", async () => {
  const { queryClient } = await mountScoped("site");
  await act(async () => {
    queryClient.setQueryData<Workspace[]>(queryKeys.workspaces, (current) =>
      current?.filter((entry) => entry.id !== "site"),
    );
  });
  await waitFor(() => screen.getByRole("button", { name: /^Chat guide|^Expand docs/u }));
  assert.equal(screen.queryByRole("button", { name: "All workspaces" }), null);
  assert.equal(clears, 0);
});

test("an unscoped sidebar shows no back row and nothing to restore", async () => {
  await mountScoped(null);
  assert.equal(screen.queryByRole("button", { name: "All workspaces" }), null);
  assert.equal(restoreRow(), null);
  assert.equal(clears, 0);
});

test("deleting the only chat of a hidden No workspace warns and discards its refused Design canvas and close guard", async () => {
  const hiddenWs: Workspace = {
    id: "nows-solo",
    name: "No workspace",
    folderPath: "/tmp/nows-solo",
    permission: "full",
    noWorkspace: true,
    createdAt: 1,
    updatedAt: 1,
  };
  workspaces = [workspace("site", "/Users/person/site"), hiddenWs];
  chats = [chat("solo", "nows-solo", 40), chat("hero", "site", 30)];
  const deletedChats: string[] = [];
  const doc = { ...emptyDesignCanvas(), revision: 1 };
  installBotTestIpc({
    "workspaces:list": () => workspaces,
    "chats:list": () => chats,
    "chats:remove": (id: unknown) => {
      deletedChats.push(String(id));
      chats = chats.filter((entry) => entry.id !== id);
      return true;
    },
    "designCanvas:get": () => doc,
    "designCanvas:save": () => ({ ok: false, reason: "invalid", issues: ["too large"] }),
    "shortcut:get": () => null,
    "settings:get": () => null,
    "browser:link-preference": () => "ask",
  });

  // Trigger save_refused on the hidden No-workspace chat and unmount so it sits in the closed refusal registry.
  let canvas!: ReturnType<typeof useDesignCanvas>;
  function Harness() {
    canvas = useDesignCanvas("nows-solo", "solo");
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
  mountedCanvas.unmount();
  assert.equal(hasRefusedDesignCanvas("nows-solo"), true);
  assert.equal(document.documentElement.dataset.aidenDirty, "1");

  await mountScoped(null);
  if (typeof globalThis.CSS === "undefined") {
    (globalThis as unknown as { CSS: typeof window.CSS }).CSS = window.CSS;
  }
  const expandChats = screen.queryByRole("button", { name: /Expand Chats/u });
  if (expandChats) fireEvent.click(expandChats);
  const soloRow = await screen.findByRole("button", { name: /^Chat solo/u });
  fireEvent.contextMenu(soloRow);
  const deleteItem = await screen.findByRole("menuitem", { name: "Delete" });
  fireEvent.click(deleteItem);

  const dialog = await screen.findByRole("alertdialog");
  assert.ok(
    within(dialog).getByText(
      /Unsaved Design canvas edits that couldn't be saved will be discarded\./u,
    ),
    "delete confirmation warns about discarding refused Design edits",
  );
  await act(async () => {
    fireEvent.click(within(dialog).getByRole("button", { name: "Delete" }));
  });
  await waitFor(() => assert.deepEqual(deletedChats, ["solo"]));
  assert.equal(
    hasRefusedDesignCanvas("nows-solo"),
    false,
    "refused Design entry is discarded on delete",
  );
  assert.equal(
    document.documentElement.dataset.aidenDirty,
    "0",
    "Design close guard clears after delete",
  );
});

test("ChatSidebar virtualizes 500 chats across Recents, Projects search, and Scoped project views", async () => {
  const now = Date.now();
  workspaces = [
    workspace("alpha", "/Users/person/alpha"),
    workspace("beta", "/Users/person/beta"),
    workspace("gamma", "/Users/person/gamma"),
  ];
  chats = Array.from({ length: 500 }, (_, index) => ({
    id: `c-${index}`,
    title: `Chat item ${index}`,
    workspaceId: workspaces[index % workspaces.length]!.id,
    createdAt: now - index * 60_000,
    updatedAt: now - index * 30_000,
  }));

  const mountLargeSidebar = async (scope: string | null) => {
    await mountWithBotRouter(null, {
      initialPath: "/",
      sidebar: <ScopedSidebar initialScope={scope} />,
    });
    await screen.findByRole("button", { name: /^Chat item 0$/u });
  };

  // 1. Scoped project with ~167 chats mounts only the bounded visible window.
  await mountLargeSidebar("alpha");
  const scopedRows = document.querySelectorAll(
    "[data-virtualized-chat-list] [data-roving-row]",
  ).length;
  assert.ok(
    scopedRows >= 20 && scopedRows <= 45,
    `expected bounded scoped rows (20..45), got ${scopedRows}`,
  );
  cleanup();

  // 2. Recents view with 500 chats mounts only the bounded visible window and scrolls cleanly.
  writeSidebarPreferences({ view: "recent" });
  await mountLargeSidebar(null);
  const recentRows = document.querySelectorAll(
    "[data-virtualized-chat-list] [data-roving-row]",
  ).length;
  assert.ok(
    recentRows >= 20 && recentRows <= 50,
    `expected bounded Recents rows (20..50) for 500 chats, got ${recentRows}`,
  );
  const scrollEl = document.querySelector<HTMLElement>("[data-sidebar-scroll]")!;
  act(() => {
    scrollEl.scrollTop = 250 * 38;
    fireEvent.scroll(scrollEl);
  });
  assert.ok(
    screen.getByRole("button", { name: /^Chat item 250$/u }),
    "scrolling Recents mounts chat rows at the scrolled offset",
  );
  cleanup();

  // 3. Projects search matching all 500 chats across all workspaces stays bounded.
  writeSidebarPreferences({ view: "projects" });
  await mountLargeSidebar(null);
  const searchInput = screen.getByRole("searchbox", { name: "Search chats…" });
  act(() => {
    fireEvent.change(searchInput, { target: { value: "Chat item" } });
  });
  const searchRows = document.querySelectorAll(
    "[data-virtualized-chat-list] [data-roving-row]",
  ).length;
  assert.ok(
    searchRows >= 20 && searchRows <= 60,
    `expected bounded Projects search rows (20..60) for 500 matches, got ${searchRows}`,
  );
});
