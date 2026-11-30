import { emitBotTestNotification, installBotTestIpc } from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { createBotTestQueryClient } from "../main/bots/test-providers";
import { EnvironmentPanelProvider, useEnvironmentPanel, type EnvironmentPanelContextValue } from "./environment-panel";
import { WorkspaceTerminalProvider } from "./terminal-drawer";
import { WorkspaceProvider } from "../lib/workspace-context";
import { AppCapabilitiesProvider, DISABLED_APP_CAPABILITIES } from "../lib/app-capabilities";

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
  await act(async () => emitBotTestNotification("browser:event", {
    type: "show", workspaceId: "workspace", presentationChatId: "second", tabId: "page",
  }));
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
  window.localStorage.setItem(`aiden-agent.environment.open-tabs-v1.${owner}`, JSON.stringify({ version: 1, tabs: ["devices"] }));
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
    JSON.parse(window.localStorage.getItem(`aiden-agent.environment.open-tabs-v1.${firstOwner}`) ?? "{}"),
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

  // Returning to the first chat restores its migrated tabs and review mode.
  await act(async () => current().setActiveChat("first", "workspace"));
  assert.equal(current().tab, "files");
  assert.deepEqual(current().openTabs, ["files", "context"]);
  assert.equal(current().reviewMode, "compare");
});
