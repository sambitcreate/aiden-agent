import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { installBotTestIpc } from "../../main/bots/test-dom";
import { createBotTestQueryClient } from "../../main/bots/test-providers";
import type { AppSettings, Provider } from "../../lib/types";
import type { SubagentWatchdogGuidanceListResponse } from "../../shared/subagent-watchdog";
import { SubagentWatchdogSettings } from "./subagent-watchdog-settings";

afterEach(cleanup);

const PROVIDERS: Provider[] = [
  {
    id: "anthropic",
    label: "Anthropic",
    kind: "anthropic",
    baseUrl: "https://api.anthropic.com",
    needsKey: true,
    hasKey: true,
    models: ["claude-sonnet-4", "claude-haiku-4"],
  } as unknown as Provider,
  {
    id: "antigravity",
    label: "Google Antigravity",
    kind: "acp",
    baseUrl: "",
    needsKey: false,
    hasKey: true,
    models: ["gemini-2.5-pro"],
  } as unknown as Provider,
];

const DIGEST_A = "a".repeat(64);

const INITIAL_GUIDANCE: SubagentWatchdogGuidanceListResponse = {
  enabled: true,
  items: [
    {
      id: "ws-1:.aiden/WATCHDOG.md",
      workspaceId: "ws-1",
      workspaceName: "Core",
      workspaceRoot: "/tmp/ws-core",
      relativePath: ".aiden/WATCHDOG.md",
      status: "waiting-for-approval",
      digest: DIGEST_A,
      preview: "# Rules\n- Verify auth guards.",
    },
  ],
};

function renderWatchdogSettings(
  initialSettings: AppSettings = {},
  initialGuidance: SubagentWatchdogGuidanceListResponse = INITIAL_GUIDANCE,
) {
  let currentSettings: AppSettings = { ...initialSettings };
  let currentGuidance: SubagentWatchdogGuidanceListResponse = structuredClone(initialGuidance);

  const calls = installBotTestIpc({
    "settings:get": () => currentSettings,
    "providers:list": () => PROVIDERS,
    "settings:setSubagentWatchdog": (payload: unknown) => {
      const next = { ...currentSettings };
      if (payload === null) delete next.subagentWatchdog;
      else next.subagentWatchdog = payload as AppSettings["subagentWatchdog"];
      currentSettings = next;
      return currentSettings;
    },
    "subagents:watchdog:list": () => currentGuidance,
    "subagents:watchdog:approve": (req: unknown) => {
      const r = req as { workspaceId: string; relativePath: string; expectedDigest: string };
      currentGuidance = {
        ...currentGuidance,
        items: currentGuidance.items.map((item) =>
          item.workspaceId === r.workspaceId &&
          item.relativePath === r.relativePath &&
          item.digest === r.expectedDigest
            ? { ...item, status: "approved" }
            : item,
        ),
      };
      return currentGuidance;
    },
    "subagents:watchdog:revoke": (req: unknown) => {
      const r = req as { workspaceId: string; relativePath: string };
      currentGuidance = {
        ...currentGuidance,
        items: currentGuidance.items.map((item) =>
          item.workspaceId === r.workspaceId && item.relativePath === r.relativePath
            ? { ...item, status: "waiting-for-approval" }
            : item,
        ),
      };
      return currentGuidance;
    },
  });

  const queryClient = createBotTestQueryClient();
  const view = render(
    <QueryClientProvider client={queryClient}>
      <SubagentWatchdogSettings />
    </QueryClientProvider>,
  );
  return {
    view,
    ipc: {
      callsTo: (channel: string) =>
        calls.filter((entry) => entry.channel === channel).map((entry) => entry.args),
    },
  };
}

const EMPTY_GUIDANCE: SubagentWatchdogGuidanceListResponse = {
  enabled: true,
  items: [],
};

test("gates disabled watchdog controls by default, reveals them when enabled, preserves saved values across toggles, and switches to mid_run cadence", async () => {
  const { ipc } = renderWatchdogSettings({}, EMPTY_GUIDANCE);

  const lspSwitch = (await screen.findByRole("switch", {
    name: "Workspace LSP pre-pass",
  })) as HTMLButtonElement;
  const watchdogSwitch = screen.getByRole("switch", {
    name: "Enable second-model watchdog",
  }) as HTMLButtonElement;

  assert.equal(lspSwitch.getAttribute("aria-checked"), "true");
  assert.equal(watchdogSwitch.getAttribute("aria-checked"), "false");

  // Dependent watchdog controls are gated while watchdog is disabled.
  assert.equal(screen.queryByRole("combobox", { name: "Watchdog model" }), null);
  assert.equal(screen.queryByRole("combobox", { name: "Watchdog reasoning effort" }), null);
  assert.equal(screen.queryByRole("radio", { name: /Completion boundary only/i }), null);
  assert.equal(
    screen.queryByRole("switch", { name: "Fail closed if watchdog is unavailable" }),
    null,
  );

  // Guidance disclosure stays collapsed when watchdog is off and no file needs attention.
  const guidanceDetails = screen.getByText("Workspace WATCHDOG.md guidance").closest("details");
  assert.ok(guidanceDetails);
  assert.equal(guidanceDetails.open, false);
  screen.getByText("No workspace files found");

  // Enable watchdog -> calls dedicated settings:setSubagentWatchdog channel and reveals dependent controls.
  fireEvent.click(watchdogSwitch);
  await waitFor(() => {
    assert.equal(ipc.callsTo("settings:setSubagentWatchdog").length, 1);
  });
  assert.deepEqual(ipc.callsTo("settings:setSubagentWatchdog")[0], [{ enabled: true }]);
  assert.equal(ipc.callsTo("settings:set").length, 0);

  const failClosedSwitch = (await screen.findByRole("switch", {
    name: "Fail closed if watchdog is unavailable",
  })) as HTMLButtonElement;
  assert.equal(failClosedSwitch.getAttribute("aria-checked"), "false");
  screen.getByRole("combobox", { name: "Watchdog model" });
  screen.getByRole("combobox", { name: "Watchdog reasoning effort" });

  // Switch cadence to mid_run via RadioChoiceCard -> reveals numeric interval input and persists cadence.
  const midRunRadio = screen.getByRole("radio", { name: /Mid-run and completion/i });
  fireEvent.click(midRunRadio);
  await waitFor(() => {
    assert.equal(ipc.callsTo("settings:setSubagentWatchdog").length, 2);
  });
  assert.deepEqual(ipc.callsTo("settings:setSubagentWatchdog")[1], [
    { enabled: true, cadence: "mid_run" },
  ]);

  const intervalInput = await screen.findByLabelText("Mid-run interval");
  fireEvent.change(intervalInput, { target: { value: "5" } });
  fireEvent.blur(intervalInput);
  await waitFor(() => {
    assert.equal(ipc.callsTo("settings:setSubagentWatchdog").length, 3);
  });
  assert.deepEqual(ipc.callsTo("settings:setSubagentWatchdog")[2], [
    { enabled: true, cadence: "mid_run", midRunEveryToolCalls: 5 },
  ]);

  // Toggle watchdog off and back on -> dependent controls hide then restore saved cadence & interval.
  fireEvent.click(watchdogSwitch);
  await waitFor(() => {
    assert.equal(ipc.callsTo("settings:setSubagentWatchdog").length, 4);
  });
  assert.deepEqual(ipc.callsTo("settings:setSubagentWatchdog")[3], [
    { cadence: "mid_run", midRunEveryToolCalls: 5 },
  ]);
  assert.equal(screen.queryByLabelText("Mid-run interval"), null);

  fireEvent.click(watchdogSwitch);
  await waitFor(() => {
    assert.equal(ipc.callsTo("settings:setSubagentWatchdog").length, 5);
  });
  assert.deepEqual(ipc.callsTo("settings:setSubagentWatchdog")[4], [
    { enabled: true, cadence: "mid_run", midRunEveryToolCalls: 5 },
  ]);
  const restoredInterval = (await screen.findByLabelText("Mid-run interval")) as HTMLInputElement;
  assert.equal(restoredInterval.value, "5");
});

test("auto-opens WATCHDOG.md guidance disclosure with warning badge when a file awaits approval, inspects SHA-256 digest, approves, and revokes", async () => {
  const { ipc } = renderWatchdogSettings();

  const inspectBtn = await screen.findByRole("button", { name: "Inspect & approve" });
  const guidanceDetails = screen.getByText("Workspace WATCHDOG.md guidance").closest("details");
  assert.ok(guidanceDetails);
  assert.equal(guidanceDetails.open, true);
  screen.getByText("1 needs approval");

  fireEvent.click(inspectBtn);

  // ApprovalCodeWell displays the exact SHA-256 digest and contents.
  assert.ok(await screen.findByText(DIGEST_A));
  assert.ok(screen.getByText(/Verify auth guards/));

  const confirmBtn = screen.getByRole("button", { name: "Approve digest" });
  fireEvent.click(confirmBtn);

  await waitFor(() => {
    assert.equal(ipc.callsTo("subagents:watchdog:approve").length, 1);
  });
  assert.deepEqual(ipc.callsTo("subagents:watchdog:approve")[0], [
    {
      workspaceId: "ws-1",
      relativePath: ".aiden/WATCHDOG.md",
      expectedDigest: DIGEST_A,
    },
  ]);

  const revokeBtn = await screen.findByRole("button", { name: "Revoke" });
  fireEvent.click(revokeBtn);
  await waitFor(() => {
    assert.equal(ipc.callsTo("subagents:watchdog:revoke").length, 1);
  });
  assert.deepEqual(ipc.callsTo("subagents:watchdog:revoke")[0], [
    {
      workspaceId: "ws-1",
      relativePath: ".aiden/WATCHDOG.md",
      digest: DIGEST_A,
    },
  ]);
});

test("opens InfoHint tooltips for deterministic verification, second-model watchdog, fail-closed behavior, and digest approval", async () => {
  renderWatchdogSettings({ subagentWatchdog: { enabled: true } });

  const verificationHint = await screen.findByRole("button", {
    name: "About deterministic verification",
  });
  fireEvent.click(verificationHint);
  assert.match((await screen.findByRole("tooltip")).textContent ?? "", /zero model calls/i);
  fireEvent.keyDown(verificationHint, { key: "Escape" });

  const watchdogHint = screen.getByRole("button", { name: "About second-model watchdog" });
  fireEvent.keyDown(watchdogHint, { key: "Enter" });
  assert.match((await screen.findByRole("tooltip")).textContent ?? "", /human tool approvals/i);
  fireEvent.keyDown(watchdogHint, { key: "Escape" });

  const failClosedHint = screen.getByRole("button", { name: "About fail-closed behavior" });
  fireEvent.click(failClosedHint);
  assert.match((await screen.findByRole("tooltip")).textContent ?? "", /provider outages/i);
  fireEvent.keyDown(failClosedHint, { key: "Escape" });

  const digestHint = screen.getByRole("button", { name: "About WATCHDOG.md digest approval" });
  fireEvent.click(digestHint);
  assert.match((await screen.findByRole("tooltip")).textContent ?? "", /SHA-256 digest/i);
});
