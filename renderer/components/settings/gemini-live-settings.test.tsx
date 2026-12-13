import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { installBotTestIpc } from "../../main/bots/test-dom";
import { mountWithBotRouter } from "../../main/bots/test-providers";
import { DISABLED_APP_CAPABILITIES, type AppCapabilities } from "../../lib/app-capabilities";
import { ScheduledTasksSettings } from "./scheduled-tasks-settings";

registerHooks({
  resolve(specifier, context, next) {
    if (specifier.endsWith(".css"))
      return { url: "data:text/javascript,export%20default%20%7B%7D", shortCircuit: true };
    return next(specifier, context);
  },
});

const { AidenLiveSettings } = await import("./gemini-live-settings");

afterEach(cleanup);

async function mount(
  settings: Record<string, unknown> = {},
  capabilities?: AppCapabilities,
  {
    microphone = "granted",
    withScheduledTasks = false,
    liveStatus = {
      available: false,
      reason: "missing-provider",
      state: "idle",
    },
  }: {
    microphone?: string;
    withScheduledTasks?: boolean;
    liveStatus?: Record<string, unknown>;
  } = {},
) {
  let stored = { ...settings };
  installBotTestIpc({
    "settings:get": () => stored,
    // Main stores the Scheduled tasks switch in app settings.
    "schedule:settings": (patch: unknown) => {
      const enabled = (patch as { enabled?: boolean } | undefined)?.enabled;
      if (typeof enabled === "boolean") stored = { ...stored, scheduledTasksEnabled: enabled };
      return {
        enabled: stored.scheduledTasksEnabled !== false,
        defaultPermission: "read-only",
        defaultMcpEnabled: false,
      };
    },
    "schedule:list": () => [],
    "mcp:list": () => [],
    "assistant-live:status": () => liveStatus,
    "computerUse:status": () => ({ ready: false, detail: "Computer Use is off." }),
    "shortcut:get": () => ({ global: [] }),
  });
  (window as unknown as { aidenAPI: Record<string, unknown> }).aidenAPI.systemPreferences = {
    getMediaAccessStatus: async () => microphone,
    askForMediaAccess: async () => true,
  };
  const page = withScheduledTasks ? (
    <>
      <ScheduledTasksSettings />
      <AidenLiveSettings />
    </>
  ) : (
    <AidenLiveSettings />
  );
  await mountWithBotRouter(page, {
    initialPath: "/settings",
    ...(capabilities ? { capabilities } : {}),
  });
}

test("the page keeps Aiden Live's beta mark and says how to end session access", async () => {
  await mount();
  await screen.findByText("Beta");
  await screen.findByText(/Stop Live to end\s+session access\./u);
});

test("Actions offers the two rows that do something, not a static statement", async () => {
  await mount();
  await screen.findByRole("group", { name: "Scheduled tasks" });
  await screen.findByRole("group", { name: "Global shortcut" });
});

test("with Aiden Live off, only the switch remains", async () => {
  await mount({ aidenLiveEnabled: false });
  await screen.findByRole("switch", { name: "Aiden Live" });
  assert.equal(screen.queryByRole("group", { name: "Scheduled tasks" }) === null, true);
  assert.equal(screen.queryByText("Live readiness") === null, true);
  assert.equal(screen.queryByText("Audio devices") === null, true);
});

test("Screen and Accessibility is a readiness row only where this computer offers Computer Use", async () => {
  await mount({}, { ...DISABLED_APP_CAPABILITIES, geminiLive: true, computerUse: true });
  const offered = await screen.findByRole("group", { name: "Screen and Accessibility" });
  await within(offered).findByRole("button", { name: "Manage" });
  within(offered).getByText("Needs attention");
  cleanup();

  await mount({}, { ...DISABLED_APP_CAPABILITIES, geminiLive: true, computerUse: false });
  await screen.findByRole("group", { name: "Microphone" });
  assert.equal(screen.queryByRole("group", { name: "Screen and Accessibility" }), null);
});

test("a microphone the host can't report on is not shown as a problem", async () => {
  await mount({}, undefined, { microphone: "unknown" });
  const row = await screen.findByRole("group", { name: "Microphone" });
  await within(row).findByText("Not checked");
  assert.equal(within(row).queryByText("Needs attention"), null);

  fireEvent.click(within(row).getByRole("button", { name: "Allow" }));
  await within(row).findByText("Ready");
  cleanup();

  await mount({}, undefined, { microphone: "denied" });
  const denied = await screen.findByRole("group", { name: "Microphone" });
  await within(denied).findByText("Needs attention");
});

test("on Linux the microphone is ready with nothing to allow, since Linux has no app permission for it", async () => {
  await mount(
    {},
    { ...DISABLED_APP_CAPABILITIES, geminiLive: true, platform: "linux" },
    { microphone: "unknown" },
  );
  const row = await screen.findByRole("group", { name: "Microphone" });
  await within(row).findByText("Ready");
  within(row).getByText(/Linux doesn’t ask apps for microphone permission/u);
  assert.equal(within(row).queryByRole("button", { name: "Allow" }), null);
  assert.equal(within(row).queryByText("Not checked"), null);
});

test("Scheduled tasks reads On on a fresh install and follows the Scheduled tasks switch", async () => {
  await mount({}, undefined, { withScheduledTasks: true });
  const row = await screen.findByRole("group", { name: "Scheduled tasks" });
  await within(row).findByText("On");

  const toggle = await screen.findByRole("switch", { name: "Enable scheduled tasks" });
  await waitFor(() => assert.equal(toggle.getAttribute("aria-checked"), "true"));
  await waitFor(() => assert.equal(toggle.hasAttribute("disabled"), false));
  fireEvent.click(toggle);

  await within(row).findByText("Off");
  assert.equal(within(row).queryByText("On"), null);
});

test("Live readiness folds with a Ready badge when required checks pass, and opens when attention is needed", async () => {
  await mount(
    {},
    { ...DISABLED_APP_CAPABILITIES, geminiLive: true },
    {
      microphone: "granted",
      liveStatus: {
        available: true,
        reason: "available",
        model: "gemini-2.5-flash-native-audio",
        state: "idle",
      },
    },
  );
  const readyTitle = await screen.findByText("Live readiness");
  const readyDetails = readyTitle.closest("details") as HTMLDetailsElement | null;
  assert.ok(readyDetails);
  await waitFor(() => assert.equal(readyDetails.open, false));
  const readySummary = readyTitle.closest("summary");
  assert.ok(readySummary);
  await within(readySummary).findByText("Ready");
  cleanup();

  await mount({}, { ...DISABLED_APP_CAPABILITIES, geminiLive: true }, { microphone: "granted" });
  const missingTitle = await screen.findByText("Live readiness");
  const missingDetails = missingTitle.closest("details") as HTMLDetailsElement | null;
  assert.ok(missingDetails);
  await waitFor(() => assert.equal(missingDetails.open, true));
});

test("Permissions consolidates chat, voice approval, and app control switches, while Audio devices and Voice and look fold", async () => {
  const originalMediaDevices = navigator.mediaDevices;
  Object.defineProperty(navigator, "mediaDevices", {
    configurable: true,
    value: {
      enumerateDevices: async () => [],
      addEventListener: () => {},
      removeEventListener: () => {},
    },
  });
  try {
    await mount({}, { ...DISABLED_APP_CAPABILITIES, geminiLive: true });
    const permissionsHeading = await screen.findByText("Permissions");
    const permissionsSection = permissionsHeading.closest("section");
    assert.ok(permissionsSection);
    within(permissionsSection).getByRole("switch", { name: "Let Live use the open chat" });
    within(permissionsSection).getByRole("switch", { name: "Answer approvals by voice" });
    within(permissionsSection).getByRole("switch", { name: "Let Live move through Aiden" });

    const audioTitle = screen.getByText("Audio devices");
    const audioDetails = audioTitle.closest("details") as HTMLDetailsElement | null;
    assert.ok(audioDetails);
    assert.equal(audioDetails.open, false);
    screen.getByText("Input: System default · Output: System default");

    const voiceTitle = screen.getByText("Voice and look");
    const voiceDetails = voiceTitle.closest("details") as HTMLDetailsElement | null;
    assert.ok(voiceDetails);
    assert.equal(voiceDetails.open, false);
    screen.getByText("Puck · 1× · Spectrum");
  } finally {
    Object.defineProperty(navigator, "mediaDevices", {
      configurable: true,
      value: originalMediaDevices,
    });
  }
});

test("Audio devices opens automatically when listing audio devices fails", async () => {
  const originalMediaDevices = navigator.mediaDevices;
  Object.defineProperty(navigator, "mediaDevices", {
    configurable: true,
    value: {
      enumerateDevices: async () => {
        throw new Error("permission denied");
      },
      addEventListener: () => {},
      removeEventListener: () => {},
    },
  });
  try {
    await mount({}, { ...DISABLED_APP_CAPABILITIES, geminiLive: true });
    const audioTitle = await screen.findByText("Audio devices");
    const audioDetails = audioTitle.closest("details") as HTMLDetailsElement | null;
    assert.ok(audioDetails);
    await waitFor(() => assert.equal(audioDetails.open, true));
    await screen.findByRole("alert");
  } finally {
    Object.defineProperty(navigator, "mediaDevices", {
      configurable: true,
      value: originalMediaDevices,
    });
  }
});
