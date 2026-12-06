import { emitBotTestNotification, installBotTestIpc } from "../main/bots/test-dom";
import assert from "node:assert/strict";
import * as React from "react";
import { afterEach, test } from "node:test";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { createBotTestQueryClient } from "../main/bots/test-providers";
import {
  EnvironmentPanelLazyViewsContext,
  EnvironmentPanelProvider,
  EnvironmentWorkbench,
  useEnvironmentActions,
  useEnvironmentContextDetails,
  useEnvironmentDockInset,
  useEnvironmentGuards,
  useEnvironmentPanel,
  useEnvironmentSubagents,
  useEnvironmentSurface,
  type EnvironmentActionsContextValue,
  type EnvironmentPanelContextValue,
} from "./environment-panel";
import { WorkspaceTerminalProvider } from "./terminal-drawer";
import { WorkspaceProvider, useActiveWorkspace } from "../lib/workspace-context";
import { AppCapabilitiesProvider, DISABLED_APP_CAPABILITIES } from "../lib/app-capabilities";
import { CommandSystemProvider } from "../lib/command-system";
import { deviceWorkspace } from "../lib/device-workspace-store";
import type { Workspace } from "../lib/types";

afterEach(() => {
  cleanup();
  window.localStorage.clear();
});

const CAPABILITIES = { ...DISABLED_APP_CAPABILITIES, subagents: true };

function Probe({ onPanel }: { onPanel: (panel: EnvironmentPanelContextValue) => void }) {
  const panel = useEnvironmentPanel();
  onPanel(panel);
  return (
    <>
      <textarea aria-label="Composer" />
      <button type="button">Run chip</button>
      {/* Stands in for the open Subagents tool, so a close starts from focus inside it. */}
      {panel.toolsOpen ? (
        <div data-environment-surface="tools">
          <button type="button">Close Subagents</button>
        </div>
      ) : null}
    </>
  );
}

const nextFrame = () => new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));

async function renderPanel() {
  installBotTestIpc({ "workspaces:list": () => [], "browser:link-preference": () => "ask" });
  let panel!: EnvironmentPanelContextValue;
  await act(async () => {
    render(
      <QueryClientProvider client={createBotTestQueryClient()}>
        <AppCapabilitiesProvider capabilities={CAPABILITIES}>
          <WorkspaceProvider>
            <WorkspaceTerminalProvider>
              <EnvironmentPanelProvider>
                <Probe onPanel={(value) => (panel = value)} />
              </EnvironmentPanelProvider>
            </WorkspaceTerminalProvider>
          </WorkspaceProvider>
        </AppCapabilitiesProvider>
      </QueryClientProvider>,
    );
  });
  return () => panel;
}

test("closing a subagent opened from a run chip puts focus back on that chip", async () => {
  const current = await renderPanel();
  const chip = screen.getByRole("button", { name: "Run chip" });
  // The person was typing; the chip handed itself over as the place to come back to.
  screen.getByRole("textbox", { name: "Composer" }).focus();
  await act(async () => current().openSubagent("run-1", chip));
  await waitFor(() => assert.equal(current().toolsOpen, true));
  assert.equal(current().tab, "subagents");

  screen.getByRole("button", { name: "Close Subagents" }).focus();
  await act(async () => {
    current().closeTools();
    await nextFrame();
  });
  assert.equal(document.activeElement === chip, true);
});

test("a background browser reveal restores its own chat without changing the foreground panel", async () => {
  const current = await renderPanel();
  await act(async () => current().setActiveChat("first", "workspace"));
  await act(async () => current().showTools("files"));
  await act(async () =>
    emitBotTestNotification("browser:event", {
      type: "show",
      workspaceId: "workspace",
      presentationChatId: "second",
      tabId: "page",
    }),
  );
  assert.equal(current().tab, "files");
  await act(async () => current().setActiveChat("second", "workspace"));
  assert.equal(current().tab, "browser");
  assert.deepEqual(current().openTabs, ["browser"]);
  await act(async () => current().setActiveChat("first", "workspace"));
  assert.equal(current().tab, "files");
  assert.equal(current().toolsOpen, true);
});

test("restoring a disabled Device tab falls back to the launcher without inventing a Changes tab", async () => {
  const owner = JSON.stringify(["workspace", "saved-chat"]);
  window.localStorage.setItem("aiden-agent.environment.surface-state-version", "2");
  window.localStorage.setItem("aiden-agent.environment.open", "1");
  window.localStorage.setItem(`aiden-agent.environment.tab.${owner}`, "devices");
  window.localStorage.setItem(
    `aiden-agent.environment.open-tabs-v1.${owner}`,
    JSON.stringify({ version: 1, tabs: ["devices"] }),
  );
  const current = await renderPanel();
  await act(async () => current().setActiveChat("saved-chat", "workspace"));
  assert.equal(current().tab, "new-tab");
  assert.equal(window.localStorage.getItem(`aiden-agent.environment.tab.${owner}`), "devices");
});

test("an upgraded installation migrates legacy unsuffixed Environment tabs once into the first chat", async () => {
  window.localStorage.setItem("aiden-agent.environment.surface-state-version", "2");
  window.localStorage.setItem("aiden-agent.environment.open", "1");
  window.localStorage.setItem("aiden-agent.environment.tab", "files");
  window.localStorage.setItem(
    "aiden-agent.environment.open-tabs-v1",
    JSON.stringify({ version: 1, tabs: ["files", "context"] }),
  );
  window.localStorage.setItem("aiden-agent.environment.review-mode", "compare");

  const current = await renderPanel();
  // Initial mount (before any chat activates) must not clobber the legacy keys.
  assert.equal(window.localStorage.getItem("aiden-agent.environment.tab"), "files");

  // First explicit chat adopts the legacy open tabs, selected tab, and review mode.
  await act(async () => current().setActiveChat("first", "workspace"));
  assert.equal(current().tab, "files");
  assert.deepEqual(current().openTabs, ["files", "context"]);
  assert.equal(current().reviewMode, "compare");
  const firstOwner = JSON.stringify(["workspace", "first"]);
  assert.equal(window.localStorage.getItem(`aiden-agent.environment.tab.${firstOwner}`), "files");
  assert.deepEqual(
    JSON.parse(
      window.localStorage.getItem(`aiden-agent.environment.open-tabs-v1.${firstOwner}`) ?? "{}",
    ),
    { version: 1, tabs: ["files", "context"] },
  );
  assert.equal(window.localStorage.getItem("aiden-agent.environment.tab"), null);
  assert.equal(window.localStorage.getItem("aiden-agent.environment.open-tabs-v1"), null);

  // Subsequent chats and draft do not receive duplicated legacy global tabs.
  await act(async () => current().setActiveChat("second", "workspace"));
  assert.equal(current().tab, "new-tab");
  assert.deepEqual(current().openTabs, ["new-tab"]);
  assert.equal(current().reviewMode, "changes");

  await act(async () => current().setActiveChat(null, "workspace"));
  assert.equal(current().tab, "new-tab");
  assert.deepEqual(current().openTabs, ["new-tab"]);
  assert.equal(window.localStorage.getItem("aiden-agent.environment.tab"), null);
  assert.equal(window.localStorage.getItem("aiden-agent.environment.open-tabs-v1"), null);
  assert.equal(window.localStorage.getItem("aiden-agent.environment.review-mode"), null);

  // Returning to the first chat restores its migrated tabs and review mode.
  await act(async () => current().setActiveChat("first", "workspace"));
  assert.equal(current().tab, "files");
  assert.deepEqual(current().openTabs, ["files", "context"]);
  assert.equal(current().reviewMode, "compare");
});

test("leaving a chat for a non-chat surface never writes retired unsuffixed Environment tab keys", async () => {
  const current = await renderPanel();
  // Fresh mount before any chat activates does not seed unsuffixed keys.
  assert.equal(window.localStorage.getItem("aiden-agent.environment.open-tabs-v1"), null);
  assert.equal(window.localStorage.getItem("aiden-agent.environment.tab"), null);

  await act(async () => current().setActiveChat("chat-1", "workspace"));
  await act(async () => current().showTools("files"));
  await act(async () => current().openReview("compare"));
  assert.equal(window.localStorage.getItem("aiden-agent.environment.open-tabs-v1"), null);
  assert.equal(window.localStorage.getItem("aiden-agent.environment.tab"), null);

  // Navigating to a non-chat surface (e.g. Bots) clears activeChat without
  // recreating the retired unsuffixed tab keys.
  await act(async () => current().setActiveChat(null, null));
  assert.equal(window.localStorage.getItem("aiden-agent.environment.open-tabs-v1"), null);
  assert.equal(window.localStorage.getItem("aiden-agent.environment.tab"), null);
  assert.equal(window.localStorage.getItem("aiden-agent.environment.review-mode"), null);

  // Returning to the chat restores its persisted per-chat tabs and review mode.
  await act(async () => current().setActiveChat("chat-1", "workspace"));
  assert.equal(current().tab, "review");
  assert.deepEqual(current().openTabs, ["files", "review"]);
  assert.equal(current().reviewMode, "compare");
  assert.equal(window.localStorage.getItem("aiden-agent.environment.open-tabs-v1"), null);
});

const RETURNING_WORKSPACE: Workspace = {
  id: "ws-returning",
  name: "Returning Workspace",
  folderPath: "/tmp/returning-workspace",
  permission: "full",
  createdAt: 1,
  updatedAt: 1,
};

function renderWorkbenchWithLazySpies({
  onPanel,
  onActiveWorkspaceId,
  onBrowserLoad,
  onDevicesLoad,
}: {
  onPanel: (panel: EnvironmentPanelContextValue) => void;
  onActiveWorkspaceId: (id: string | undefined) => void;
  onBrowserLoad: () => void;
  onDevicesLoad: () => void;
}) {
  const LazyBrowserPanel = React.lazy(async () => {
    onBrowserLoad();
    return {
      default: ({ workspaceId, active }: { workspaceId: string; active: boolean }) => (
        <div
          data-testid="spy-browser-panel"
          data-workspace={workspaceId}
          data-active={String(active)}
        />
      ),
    };
  });
  const LazyDevicesPanel = React.lazy(async () => {
    onDevicesLoad();
    return {
      default: ({ workspaceId, active }: { workspaceId: string; active: boolean }) => (
        <div
          data-testid="spy-devices-panel"
          data-workspace={workspaceId}
          data-active={String(active)}
        />
      ),
    };
  });

  function PanelCapture() {
    onPanel(useEnvironmentPanel());
    onActiveWorkspaceId(useActiveWorkspace().active?.id);
    return null;
  }

  return render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <AppCapabilitiesProvider
        capabilities={{ ...DISABLED_APP_CAPABILITIES, subagents: true, devices: true }}
      >
        <CommandSystemProvider>
          <WorkspaceProvider>
            <WorkspaceTerminalProvider>
              <EnvironmentPanelProvider>
                <EnvironmentPanelLazyViewsContext.Provider
                  value={{ BrowserPanel: LazyBrowserPanel, DevicesPanel: LazyDevicesPanel }}
                >
                  <PanelCapture />
                  <EnvironmentWorkbench>
                    <div>Chat body</div>
                  </EnvironmentWorkbench>
                </EnvironmentPanelLazyViewsContext.Provider>
              </EnvironmentPanelProvider>
            </WorkspaceTerminalProvider>
          </WorkspaceProvider>
        </CommandSystemProvider>
      </AppCapabilitiesProvider>
    </QueryClientProvider>,
  );
}

test("Browser and Devices lazy loaders stay dormant for a returning workspace until explicitly activated", async () => {
  window.localStorage.setItem("aiden-agent.workspaceId", RETURNING_WORKSPACE.id);
  window.localStorage.setItem(
    "aiden.environmentPanel.tabs",
    JSON.stringify(["browser", "devices"]),
  );
  installBotTestIpc({
    "workspaces:list": () => [RETURNING_WORKSPACE],
    "settings:set": () => undefined,
    "browser:link-preference": () => "ask",
    "workspace-artifacts:list": () => [],
    "devices:get-state": () => ({ hostStatus: "stopped", hosts: [], devices: [], sessions: [] }),
  });

  let browserLoads = 0;
  let devicesLoads = 0;
  let activeWorkspaceId: string | undefined;
  let panel!: EnvironmentPanelContextValue;
  await act(async () => {
    renderWorkbenchWithLazySpies({
      onPanel: (value) => (panel = value),
      onActiveWorkspaceId: (id) => (activeWorkspaceId = id),
      onBrowserLoad: () => {
        browserLoads += 1;
      },
      onDevicesLoad: () => {
        devicesLoads += 1;
      },
    });
  });
  await waitFor(() => assert.equal(activeWorkspaceId, RETURNING_WORKSPACE.id));

  // Returning workspace with closed panel: neither heavy view loader runs.
  assert.equal(panel.toolsOpen, false);
  assert.equal(browserLoads, 0);
  assert.equal(devicesLoads, 0);

  // Opening the panel on its default New Tab still leaves Browser and Devices dormant.
  await act(async () => {
    panel.showTools();
    await nextFrame();
  });
  assert.equal(panel.toolsOpen, true);
  assert.equal(panel.tab, "new-tab");
  assert.equal(browserLoads, 0);
  assert.equal(devicesLoads, 0);

  // Direct Browser activation loads only Browser.
  await act(async () => {
    panel.showTools("browser");
  });
  const browserView = await screen.findByTestId("spy-browser-panel");
  assert.equal(browserView.getAttribute("data-workspace"), RETURNING_WORKSPACE.id);
  assert.equal(browserView.getAttribute("data-active"), "true");
  assert.equal(browserLoads, 1);
  assert.equal(devicesLoads, 0);

  // Direct Devices activation loads Devices.
  await act(async () => {
    panel.showTools("devices");
  });
  const devicesView = await screen.findByTestId("spy-devices-panel");
  assert.equal(devicesView.getAttribute("data-workspace"), RETURNING_WORKSPACE.id);
  assert.equal(devicesView.getAttribute("data-active"), "true");
  assert.equal(browserLoads, 1);
  assert.equal(devicesLoads, 1);
});

test("browser show and device reveal notifications activate dormant lazy loaders directly", async () => {
  window.localStorage.setItem("aiden-agent.workspaceId", RETURNING_WORKSPACE.id);
  deviceWorkspace.setAutoFloat(false);
  installBotTestIpc({
    "workspaces:list": () => [RETURNING_WORKSPACE],
    "settings:set": () => undefined,
    "browser:link-preference": () => "ask",
    "workspace-artifacts:list": () => [],
    "devices:get-state": () => ({ hostStatus: "stopped", hosts: [], devices: [], sessions: [] }),
  });

  let browserLoads = 0;
  let devicesLoads = 0;
  let activeWorkspaceId: string | undefined;
  let panel!: EnvironmentPanelContextValue;
  try {
    await act(async () => {
      renderWorkbenchWithLazySpies({
        onPanel: (value) => (panel = value),
        onActiveWorkspaceId: (id) => (activeWorkspaceId = id),
        onBrowserLoad: () => {
          browserLoads += 1;
        },
        onDevicesLoad: () => {
          devicesLoads += 1;
        },
      });
    });
    await waitFor(() => assert.equal(activeWorkspaceId, RETURNING_WORKSPACE.id));

    await act(async () => {
      panel.setActiveChat("chat-1", RETURNING_WORKSPACE.id);
      await nextFrame();
    });

    assert.equal(browserLoads, 0);
    assert.equal(devicesLoads, 0);

    await act(async () => {
      emitBotTestNotification("browser:event", {
        type: "show",
        workspaceId: RETURNING_WORKSPACE.id,
      });
    });
    await screen.findByTestId("spy-browser-panel");
    assert.equal(browserLoads, 1);
    assert.equal(devicesLoads, 0);

    await act(async () => {
      emitBotTestNotification("devices:reveal", {
        chatId: "chat-1",
        hostId: "local",
        deviceId: "sim-1",
      });
    });
    await screen.findByTestId("spy-devices-panel");
    assert.equal(devicesLoads, 1);
  } finally {
    deviceWorkspace.setAutoFloat(true);
  }
});

test("cross-chat openSubagentForChat survives releaseSubagents, changedOwner, and async subagents:list hydration", async () => {
  window.localStorage.setItem("aiden-agent.workspaceId", RETURNING_WORKSPACE.id);
  let resolveChatBList!: (snapshots: unknown[]) => void;
  const chatBListPromise = new Promise<unknown[]>((resolve) => {
    resolveChatBList = resolve;
  });
  installBotTestIpc({
    "workspaces:list": () => [RETURNING_WORKSPACE],
    "settings:set": () => undefined,
    "browser:link-preference": () => "ask",
    "workspace-artifacts:list": () => [],
    "devices:get-state": () => ({ hostStatus: "stopped", hosts: [], devices: [], sessions: [] }),
    "subagents:list": (chatId: unknown) => {
      if (chatId === "chat-b") return chatBListPromise;
      return [];
    },
  });

  let activeWorkspaceId: string | undefined;
  let panel!: EnvironmentPanelContextValue;
  await act(async () => {
    renderWorkbenchWithLazySpies({
      onPanel: (value) => (panel = value),
      onActiveWorkspaceId: (id) => (activeWorkspaceId = id),
      onBrowserLoad: () => {},
      onDevicesLoad: () => {},
    });
  });
  await waitFor(() => assert.equal(activeWorkspaceId, RETURNING_WORKSPACE.id));

  // Mount Chat A first.
  await act(async () => {
    panel.syncSubagents("chat-a", RETURNING_WORKSPACE.id, [], []);
    await nextFrame();
  });

  // OS notification click for Chat B arrives BEFORE Chat A unmounts or Chat B mounts.
  await act(async () => {
    panel.openSubagentForChat("chat-b", "run-bg-b");
    panel.releaseSubagents("chat-a", RETURNING_WORKSPACE.id);
    panel.syncSubagents("chat-b", RETURNING_WORKSPACE.id, [], []);
    await nextFrame();
  });

  // Panel is open on Subagents while subagents:list is in flight for Chat B.
  assert.equal(panel.toolsOpen, true);
  assert.equal(panel.tab, "subagents");

  // Once Chat B hydrates background runs from main, run-bg-b is automatically selected!
  await act(async () => {
    resolveChatBList([
      {
        version: 2,
        runId: "run-bg-b",
        groupId: "group-b",
        generationId: "gen-b",
        childId: "child-b",
        chatId: "chat-b",
        workspaceId: RETURNING_WORKSPACE.id,
        depth: 1,
        execution: "background",
        context: "fresh",
        authorityRevision: 1,
        revision: 2,
        role: "scout",
        label: "Audit logs",
        taskPreview: "Audit logs in background",
        state: "needs_attention",
        activity: "Waiting for approval",
        startedAt: 1_000,
        updatedAt: 2_000,
        modelId: "gpt-test",
        turns: 1,
        tools: 1,
        tokens: 100,
        warnings: [],
      },
    ]);
    await nextFrame();
  });
  await waitFor(() => assert.equal(panel.selectedSubagentRunId, "run-bg-b"));

  // A pending deep link for Chat D is cleared if the user navigates to Chat C instead.
  await act(async () => {
    panel.openSubagentForChat("chat-d", "run-bg-d");
    panel.releaseSubagents("chat-b", RETURNING_WORKSPACE.id);
    panel.syncSubagents("chat-c", RETURNING_WORKSPACE.id, [], []);
    await nextFrame();
  });
  assert.equal(panel.selectedSubagentRunId, null);
});

test("split environment panel slices isolate contextDetails, dockInset, and guard updates", async () => {
  installBotTestIpc({
    "workspaces:list": () => [RETURNING_WORKSPACE],
    "workspace-artifacts:list": () => [],
  });

  const renders = {
    actions: 0,
    guards: 0,
    dockInset: 0,
    surface: 0,
    contextDetails: 0,
  };
  let actionsRef!: EnvironmentActionsContextValue;

  function ActionsConsumer() {
    actionsRef = useEnvironmentActions();
    renders.actions += 1;
    return null;
  }
  function GuardsConsumer() {
    useEnvironmentGuards();
    renders.guards += 1;
    return null;
  }
  function DockInsetConsumer() {
    const inset = useEnvironmentDockInset();
    renders.dockInset += 1;
    return <span data-testid="dock-inset">{inset}</span>;
  }
  function SurfaceConsumer() {
    const surface = useEnvironmentSurface();
    renders.surface += 1;
    return <span data-testid="tools-open">{surface.toolsOpen ? "open" : "closed"}</span>;
  }
  function ContextDetailsConsumer() {
    const details = useEnvironmentContextDetails();
    renders.contextDetails += 1;
    return <span data-testid="context-chat">{details?.chat.id ?? "none"}</span>;
  }

  await act(async () => {
    render(
      <AppCapabilitiesProvider capabilities={CAPABILITIES}>
        <QueryClientProvider client={createBotTestQueryClient()}>
          <WorkspaceProvider>
            <CommandSystemProvider>
              <WorkspaceTerminalProvider>
                <EnvironmentPanelProvider>
                  <ActionsConsumer />
                  <GuardsConsumer />
                  <DockInsetConsumer />
                  <SurfaceConsumer />
                  <ContextDetailsConsumer />
                </EnvironmentPanelProvider>
              </WorkspaceTerminalProvider>
            </CommandSystemProvider>
          </WorkspaceProvider>
        </QueryClientProvider>
      </AppCapabilitiesProvider>,
    );
    await nextFrame();
  });

  await act(async () => {
    actionsRef.setActiveChat("chat-d2", RETURNING_WORKSPACE.id);
    await nextFrame();
  });

  const baseline = { ...renders };

  await act(async () => {
    actionsRef.setContextDetails({
      chat: {
        id: "chat-d2",
        title: "Test",
        workspaceId: RETURNING_WORKSPACE.id,
        model: "gpt-test",
        createdAt: 1,
        updatedAt: 2,
        messages: [],
      },
      providerId: "openai",
      providerLabel: "OpenAI",
      modelId: "gpt-test",
      modelLabel: "GPT Test",
      pressure: null,
      compacting: false,
    });
  });

  assert.equal(renders.contextDetails, baseline.contextDetails + 1);
  assert.equal(renders.actions, baseline.actions);
  assert.equal(renders.guards, baseline.guards);
  assert.equal(renders.dockInset, baseline.dockInset);
  assert.equal(renders.surface, baseline.surface);

  await act(async () => {
    actionsRef.reportDesignDockInset(312);
  });

  assert.equal(screen.getByTestId("dock-inset").textContent, "312");
  assert.equal(renders.dockInset, baseline.dockInset + 1);
  assert.equal(renders.actions, baseline.actions);
  assert.equal(renders.guards, baseline.guards);
  assert.equal(renders.surface, baseline.surface);
  assert.equal(renders.contextDetails, baseline.contextDetails + 1);

  await act(async () => {
    actionsRef.setGitOperationBusy(true);
  });

  assert.equal(renders.guards, baseline.guards + 1);
  assert.equal(renders.actions, baseline.actions);
  assert.equal(renders.dockInset, baseline.dockInset + 1);
  assert.equal(renders.surface, baseline.surface);

  await act(async () => {
    actionsRef.showTools("files");
  });

  assert.equal(screen.getByTestId("tools-open").textContent, "open");
  assert.equal(renders.surface, baseline.surface + 1);
  assert.equal(renders.actions, baseline.actions);
  assert.equal(renders.guards, baseline.guards + 1);
  assert.equal(renders.dockInset, baseline.dockInset + 1);

  await act(async () => {
    actionsRef.setGitOperationBusy(false);
  });
});

test("syncSubagents is idempotent when called repeatedly with unchanged owner and snapshots", async () => {
  installBotTestIpc({
    "workspaces:list": () => [RETURNING_WORKSPACE],
    "workspace-artifacts:list": () => [],
    "subagents:list": () => [],
    "subagents:escalations": () => [],
  });

  let actionsRef!: EnvironmentActionsContextValue;
  let subagentRenders = 0;
  let lastSubagentViews: unknown;

  function Consumer() {
    actionsRef = useEnvironmentActions();
    const subagents = useEnvironmentSubagents();
    subagentRenders += 1;
    lastSubagentViews = subagents.subagentViews;
    return null;
  }

  await act(async () => {
    render(
      <QueryClientProvider client={createBotTestQueryClient()}>
        <AppCapabilitiesProvider capabilities={CAPABILITIES} refresh={async () => CAPABILITIES}>
          <WorkspaceProvider>
            <WorkspaceTerminalProvider>
              <CommandSystemProvider>
                <EnvironmentPanelProvider>
                  <Consumer />
                </EnvironmentPanelProvider>
              </CommandSystemProvider>
            </WorkspaceTerminalProvider>
          </WorkspaceProvider>
        </AppCapabilitiesProvider>
      </QueryClientProvider>,
    );
    await nextFrame();
  });

  await act(async () => {
    actionsRef.syncSubagents("chat-stable", RETURNING_WORKSPACE.id, [], []);
    await nextFrame();
  });

  const rendersAfterFirstSync = subagentRenders;
  const viewsAfterFirstSync = lastSubagentViews;

  await act(async () => {
    actionsRef.syncSubagents("chat-stable", RETURNING_WORKSPACE.id, [], []);
    actionsRef.syncSubagents("chat-stable", RETURNING_WORKSPACE.id, [], []);
    await nextFrame();
  });

  assert.equal(subagentRenders, rendersAfterFirstSync);
  assert.equal(lastSubagentViews, viewsAfterFirstSync);
});
