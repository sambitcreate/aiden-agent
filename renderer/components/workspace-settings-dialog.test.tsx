import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { afterEach, test } from "node:test";
import * as React from "react";
import { useLocation, useRouter } from "@tanstack/react-router";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { installBotTestIpc } from "../main/bots/test-dom";
import { mountWithBotRouter } from "../main/bots/test-providers";
import { useCommandActions, useCommandHandler, useCommandPalette } from "../lib/command-system";
import type { SettingsSection } from "../lib/settings-section";
import type { AppSettings, Workspace } from "../lib/types";
import { NewChatActionsProvider, type NewChatActions } from "../lib/new-chat-actions";
import { WorkspaceProvider } from "../lib/workspace-context";
import { AppCommandPalette } from "./command-palette";
import { EnvironmentPanelProvider } from "./environment-panel";
import { WorkspaceTerminalProvider } from "./terminal-drawer";
import { TooltipProvider } from "./ui";

registerHooks({
  resolve(specifier, context, next) {
    if (specifier.endsWith(".css"))
      return { url: "data:text/javascript,export%20default%20%7B%7D", shortCircuit: true };
    return next(specifier, context);
  },
});

import {
  clearWorkspaceSettingsReturnContext,
  getWorkspaceSettingsReturnContext,
} from "../lib/workspace-settings-dialog-state";

const { openWorkspaceSettings, WorkspaceSettingsDialog } =
  await import("./workspace-settings-dialog");
const { SettingsView } = await import("../main/settings-view");

afterEach(() => {
  clearWorkspaceSettingsReturnContext();
  cleanup();
});

const WORKSPACE: Workspace = {
  id: "w1",
  name: "Project",
  folderPath: "/work/project",
  permission: "ask",
  createdAt: 1,
  updatedAt: 1,
};

async function openGeneral(settings: Partial<AppSettings>, workspace: Partial<Workspace> = {}) {
  installBotTestIpc({
    "workspaces:list": () => [{ ...WORKSPACE, ...workspace }],
    "settings:get": () => settings,
  });
  const { router } = await mountWithBotRouter(
    <WorkspaceProvider>
      <WorkspaceSettingsDialog />
    </WorkspaceProvider>,
    { initialPath: "/" },
  );
  await act(async () => openWorkspaceSettings("w1"));
  const dialog = await screen.findByRole("dialog");
  return { dialog, router };
}

test("with memory on in Settings, a workspace's Memory switch can be changed", async () => {
  const { dialog } = await openGeneral({});
  const toggle = await within(dialog).findByRole("switch", {
    name: "Use memory in this workspace",
  });
  assert.equal(toggle.getAttribute("aria-checked"), "true");
  assert.equal(toggle.hasAttribute("disabled"), false);
  assert.equal(within(dialog).queryByText(/Memory is off in Settings/u), null);
});

test("with memory off in Settings, the workspace's choice is kept but locked, and Settings is one click away", async () => {
  const { dialog, router } = await openGeneral({ memoryEnabled: false }, { memoryEnabled: false });
  const toggle = await within(dialog).findByRole("switch", {
    name: "Use memory in this workspace",
  });
  await waitFor(() => assert.equal(toggle.hasAttribute("disabled"), true));
  assert.equal(
    toggle.getAttribute("aria-checked"),
    "false",
    "the workspace's own choice still shows",
  );
  within(dialog).getByText(/Memory is off in Settings\. This choice applies when it's back on\./u);

  fireEvent.click(within(dialog).getByRole("button", { name: "Open Memory settings" }));
  await waitFor(() => assert.equal(router.state.location.pathname, "/settings"));
  assert.deepEqual({ ...router.state.location.search }, { section: "memory" });
  await waitFor(() => assert.equal(screen.queryByRole("dialog"), null));
});

function BridgeProviders({ children }: { children: React.ReactNode }) {
  return (
    <WorkspaceProvider>
      <WorkspaceTerminalProvider>
        <EnvironmentPanelProvider>
          <TooltipProvider>{children}</TooltipProvider>
        </EnvironmentPanelProvider>
      </WorkspaceTerminalProvider>
    </WorkspaceProvider>
  );
}

function SettingsRouteView() {
  const location = useLocation();
  if (location.pathname !== "/settings") return null;
  const search = location.search as { section?: SettingsSection };
  return (
    <BridgeProviders>
      <SettingsView initialSection={search.section} />
    </BridgeProviders>
  );
}

const NEW_CHAT_ACTIONS: NewChatActions = {
  openNewChatIn: async () => undefined,
  openFolderForNewChat: async () => {},
  cloneRepositoryForNewChat: async () => {},
};

function BridgeSidebar() {
  const router = useRouter();
  const actions = useCommandActions();
  const palette = useCommandPalette();
  // Mirrors the app's real handlers: RootView owns navigate.back, while the
  // palette runs registered commands such as chat.new.
  useCommandHandler("navigate.back", () => router.history.back());
  useCommandHandler("chat.new", () => router.navigate({ to: "/bots" }));
  return (
    <BridgeProviders>
      <NewChatActionsProvider value={NEW_CHAT_ACTIONS}>
        <WorkspaceSettingsDialog />
        <button type="button" onClick={() => actions.execute("navigate.back")}>
          Back shortcut
        </button>
        <button type="button" onClick={() => palette.setOpen(true)}>
          Open palette
        </button>
        <AppCommandPalette navigationBlockedReason={null} />
      </NewChatActionsProvider>
    </BridgeProviders>
  );
}

function installBridgeIpc(settings: Partial<AppSettings> = { memoryEnabled: false }) {
  installBotTestIpc({
    "workspaces:list": () => [WORKSPACE],
    "settings:get": () => settings,
    "providers:list": () => [],
    "mcp:list": () => [],
    "mcp:status": () => ({}),
    "skills:list": () => [],
    "skills:workspace-choices": () => [],
    "chats:list": () => [],
    "models:info": () => ({}),
    "browser:link-preference": () => "ask",
  });
}

async function mountBridge(settings?: Partial<AppSettings>) {
  installBridgeIpc(settings);
  return mountWithBotRouter(<SettingsRouteView />, {
    initialPath: "/",
    sidebar: <BridgeSidebar />,
  });
}

async function openMemoryFromWorkspace(
  router: Awaited<ReturnType<typeof mountWithBotRouter>>["router"],
) {
  await act(async () => openWorkspaceSettings("w1", "general"));
  const dialog = await screen.findByRole("dialog");
  fireEvent.click(within(dialog).getByRole("button", { name: "Open Memory settings" }));
  await waitFor(() => assert.equal(router.state.location.pathname, "/settings"));
  await screen.findByRole("button", { name: "Back to Project" });
}

async function reopenSettingsClean(
  router: Awaited<ReturnType<typeof mountWithBotRouter>>["router"],
  expectedPath = "/",
) {
  await screen.findByRole("button", { name: "Back to app" });
  assert.equal(screen.queryByRole("button", { name: "Back to Project" }), null);
  fireEvent.click(screen.getByRole("button", { name: "Back to app" }));
  await waitFor(() => assert.equal(router.state.location.pathname, expectedPath));
  assert.equal(screen.queryByRole("dialog"), null);
}

test("General tab groups fields under Workspace, Permissions, and Memory with inline approval radio cards", async () => {
  const { dialog } = await openGeneral({ approvalMode: "ask" });
  const workspaceGroup = within(dialog)
    .getByRole("heading", { name: "Workspace" })
    .closest("section")!;
  within(workspaceGroup).getByRole("textbox", { name: "Workspace name" });
  within(workspaceGroup).getByText("/work/project");

  const permissionsGroup = within(dialog)
    .getByRole("heading", { name: "Permissions" })
    .closest("section")!;
  within(permissionsGroup).getByRole("combobox", { name: "Folder access" });
  const approvalsRadioGroup = within(permissionsGroup).getByRole("radiogroup", {
    name: "Approvals in this workspace",
  });
  within(approvalsRadioGroup).getByText(
    "Follows Settings → Approvals & Automation → Approvals. Asks before sending, spending or changing anything.",
  );
  within(approvalsRadioGroup).getByText("Asks before sending, spending or changing anything.");
  within(approvalsRadioGroup).getByText(/Runs commands on your/u);

  const memoryGroup = within(dialog).getByRole("heading", { name: "Memory" }).closest("section")!;
  within(memoryGroup).getByRole("switch", { name: "Use memory in this workspace" });
});

test("opening Memory, Skills, or Connectors settings from WorkspaceSettingsDialog shows Back to <workspace> and restores workspace and tab", async () => {
  const { router } = await mountBridge({ memoryEnabled: false, skillsEnabled: false });

  // 1. General tab -> Open Memory settings -> Back to Project -> reopens General tab.
  await act(async () => openWorkspaceSettings("w1", "general"));
  let dialog = await screen.findByRole("dialog");
  fireEvent.click(within(dialog).getByRole("button", { name: "Open Memory settings" }));
  await waitFor(() => assert.equal(router.state.location.pathname, "/settings"));
  assert.deepEqual(getWorkspaceSettingsReturnContext(), {
    workspaceId: "w1",
    workspaceName: "Project",
    tab: "general",
  });
  const backFromMemory = await screen.findByRole("button", { name: "Back to Project" });
  fireEvent.click(backFromMemory);
  await waitFor(() => assert.equal(router.state.location.pathname, "/"));
  assert.equal(getWorkspaceSettingsReturnContext(), null);
  dialog = await screen.findByRole("dialog");
  assert.equal(
    within(dialog).getByRole("tab", { name: "General" }).getAttribute("aria-selected"),
    "true",
  );

  // 2. Skills tab -> Open Skills settings -> Back to Project -> reopens Skills tab.
  fireEvent.click(within(dialog).getByRole("tab", { name: "Skills" }));
  fireEvent.click(await within(dialog).findByRole("button", { name: "Open Skills settings" }));
  await waitFor(() => assert.equal(router.state.location.pathname, "/settings"));
  assert.deepEqual(getWorkspaceSettingsReturnContext(), {
    workspaceId: "w1",
    workspaceName: "Project",
    tab: "skills",
  });
  fireEvent.click(await screen.findByRole("button", { name: "Back to Project" }));
  await waitFor(() => assert.equal(router.state.location.pathname, "/"));
  assert.equal(getWorkspaceSettingsReturnContext(), null);
  dialog = await screen.findByRole("dialog");
  assert.equal(
    within(dialog).getByRole("tab", { name: "Skills" }).getAttribute("aria-selected"),
    "true",
  );

  // 3. Connectors tab -> Open Connectors -> Back to Project -> reopens Connectors tab.
  fireEvent.click(within(dialog).getByRole("tab", { name: "Connectors" }));
  fireEvent.click(await within(dialog).findByRole("button", { name: "Open Connectors" }));
  await waitFor(() => assert.equal(router.state.location.pathname, "/settings"));
  assert.deepEqual(getWorkspaceSettingsReturnContext(), {
    workspaceId: "w1",
    workspaceName: "Project",
    tab: "connectors",
  });
  fireEvent.click(await screen.findByRole("button", { name: "Back to Project" }));
  await waitFor(() => assert.equal(router.state.location.pathname, "/"));
  assert.equal(getWorkspaceSettingsReturnContext(), null);
  dialog = await screen.findByRole("dialog");
  assert.equal(
    within(dialog).getByRole("tab", { name: "Connectors" }).getAttribute("aria-selected"),
    "true",
  );

  // 4. Opening Settings directly without return context shows "Back to app".
  fireEvent.click(within(dialog).getByRole("button", { name: "Done" }));
  await waitFor(() => assert.equal(screen.queryByRole("dialog"), null));
  await act(async () => {
    await router.navigate({ to: "/settings", search: { section: "memory" } });
  });
  await screen.findByRole("button", { name: "Back to app" });
});

test("leaving Settings through the sidebar Go back clears the return context so a later visit shows Back to app", async () => {
  const { router } = await mountBridge();
  await openMemoryFromWorkspace(router);
  fireEvent.click(screen.getByRole("button", { name: "Go back" }));
  await waitFor(() => assert.equal(router.state.location.pathname, "/"));
  await waitFor(() => assert.equal(getWorkspaceSettingsReturnContext(), null));
  assert.equal(screen.queryByRole("dialog"), null);

  await act(async () => {
    await router.navigate({ to: "/settings", search: { section: "memory" } });
  });
  await reopenSettingsClean(router);
});

test("leaving Settings through the navigate.back shortcut clears the return context so a later visit shows Back to app", async () => {
  const { router } = await mountBridge();
  await openMemoryFromWorkspace(router);
  fireEvent.click(screen.getByRole("button", { name: "Back shortcut" }));
  await waitFor(() => assert.equal(router.state.location.pathname, "/"));
  await waitFor(() => assert.equal(getWorkspaceSettingsReturnContext(), null));
  assert.equal(screen.queryByRole("dialog"), null);

  await act(async () => {
    await router.navigate({ to: "/settings", search: { section: "memory" } });
  });
  await reopenSettingsClean(router);
});

test("leaving Settings through a command-palette jump clears the return context so a later visit shows Back to app", async () => {
  const { router } = await mountBridge();
  await openMemoryFromWorkspace(router);
  fireEvent.click(screen.getByRole("button", { name: "Open palette" }));
  const newChat = await screen.findByRole("option", { name: /^New chat$/u });
  fireEvent.click(newChat);
  await waitFor(() => assert.equal(router.state.location.pathname, "/bots"));
  await waitFor(() => assert.equal(getWorkspaceSettingsReturnContext(), null));
  assert.equal(screen.queryByRole("dialog"), null);

  await act(async () => {
    await router.navigate({ to: "/settings", search: { section: "memory" } });
  });
  await reopenSettingsClean(router, "/bots");
});
