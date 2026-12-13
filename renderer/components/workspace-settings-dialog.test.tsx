import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { afterEach, test } from "node:test";
import { useLocation } from "@tanstack/react-router";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { installBotTestIpc } from "../main/bots/test-dom";
import { mountWithBotRouter } from "../main/bots/test-providers";
import type { SettingsSection } from "../lib/settings-section";
import type { AppSettings, Workspace } from "../lib/types";
import { WorkspaceProvider } from "../lib/workspace-context";
import { TooltipProvider } from "./ui";

registerHooks({
  resolve(specifier, context, next) {
    if (specifier.endsWith(".css"))
      return { url: "data:text/javascript,export%20default%20%7B%7D", shortCircuit: true };
    if (specifier.endsWith("/history-nav"))
      return {
        url: "data:text/javascript,export%20function%20HistoryNavButtons()%7Breturn%20null%7D",
        shortCircuit: true,
      };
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

function SettingsRouteView() {
  const location = useLocation();
  if (location.pathname !== "/settings") return null;
  const search = location.search as { section?: SettingsSection };
  return <SettingsView initialSection={search.section} />;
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
    "Follows Settings → Approvals. Asks before sending, spending or changing anything.",
  );
  within(approvalsRadioGroup).getByText("Asks before sending, spending or changing anything.");
  within(approvalsRadioGroup).getByText(/Runs commands on your/u);

  const memoryGroup = within(dialog).getByRole("heading", { name: "Memory" }).closest("section")!;
  within(memoryGroup).getByRole("switch", { name: "Use memory in this workspace" });
});

test("opening Memory, Skills, or Connectors settings from WorkspaceSettingsDialog shows Back to <workspace> and restores workspace and tab", async () => {
  installBotTestIpc({
    "workspaces:list": () => [WORKSPACE],
    "settings:get": () => ({ memoryEnabled: false, skillsEnabled: false }),
    "providers:list": () => [],
    "mcp:list": () => [],
    "mcp:status": () => ({}),
    "skills:list": () => [],
    "skills:workspace-choices": () => [],
  });
  const { router } = await mountWithBotRouter(
    <TooltipProvider>
      <SettingsRouteView />
    </TooltipProvider>,
    {
      initialPath: "/",
      sidebar: (
        <TooltipProvider>
          <WorkspaceProvider>
            <WorkspaceSettingsDialog />
          </WorkspaceProvider>
        </TooltipProvider>
      ),
    },
  );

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
