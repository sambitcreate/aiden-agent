import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { installBotTestIpc } from "../main/bots/test-dom";
import { McpAppSlot, McpAppsTranscriptProvider } from "./mcp-app-frame";
import type { AgentToolStep } from "../shared/generation-timeline";
import { MCP_APP_IFRAME_SANDBOX, mcpAppDocumentUrl } from "../shared/mcp-apps";
import { cacheAppearance } from "../lib/appearance-runtime";
import { createDefaultAppearanceConfig } from "../shared/appearance";

afterEach(() => {
  cleanup();
  localStorage.clear();
});

function step(
  toolCallId: string,
  toolName: string,
  status: AgentToolStep["status"],
): AgentToolStep {
  return {
    id: `step-${toolCallId}`,
    order: 0,
    kind: "tool",
    toolCallId,
    toolName,
    label: toolName,
    status,
    startedAt: 1,
    updatedAt: 1,
  };
}

const entry = {
  id: "a".repeat(32),
  generationId: "gen-1",
  toolCallId: "call-1",
  serverName: "Weather",
  title: "Forecast",
};
const src = mcpAppDocumentUrl("b".repeat(64));

function ipc() {
  return installBotTestIpc({
    "mcp:apps:list": async () => [entry],
    "mcp:apps:open": async () => ({
      src,
      view: {
        ...entry,
        tool: { name: "forecast" },
        toolInput: {},
        toolResult: { content: [] },
        csp: { connectDomains: [], resourceDomains: [] },
      },
    }),
  });
}

function slot(steps: AgentToolStep[], chatId = "chat-1") {
  return (
    <McpAppsTranscriptProvider chatId={chatId} followUpBusy={false} onPrompt={() => undefined}>
      <McpAppSlot generationId="gen-1" steps={steps} />
    </McpAppsTranscriptProvider>
  );
}

test("an app renders under its finished MCP call in a scripts-only sandbox", async () => {
  const calls = ipc();
  const view = render(slot([step("call-1", "weather__forecast", "completed")]));
  const frame = await waitFor(() => {
    const element = view.container.querySelector("iframe");
    assert.ok(element);
    return element;
  });
  assert.equal(frame.getAttribute("sandbox"), MCP_APP_IFRAME_SANDBOX);
  assert.equal(frame.getAttribute("sandbox"), "allow-scripts");
  assert.equal(frame.getAttribute("src"), src);
  assert.equal(frame.getAttribute("referrerpolicy"), "no-referrer");
  assert.ok(calls.some((call) => call.channel === "mcp:apps:open"));
});

test("running calls and built-in tools never ask for apps", () => {
  const calls = ipc();
  render(
    slot(
      [step("call-1", "weather__forecast", "running"), step("call-2", "read_file", "completed")],
      "chat-2",
    ),
  );
  assert.equal(
    calls.some((call) => call.channel.startsWith("mcp:apps:")),
    false,
  );
});

test("with inline visuals off the app waits behind an Open app card", async () => {
  cacheAppearance({ ...createDefaultAppearanceConfig(), inlineVisuals: "off" });
  const calls = ipc();
  const view = render(slot([step("call-1", "weather__forecast", "completed")], "chat-3"));
  const open = await view.findByRole("button", { name: "Open app" });
  assert.equal(view.container.querySelector("iframe"), null);
  assert.equal(
    calls.some((call) => call.channel === "mcp:apps:open"),
    false,
  );
  fireEvent.click(open);
  await waitFor(() => assert.ok(view.container.querySelector("iframe")));
});
