import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { installBotTestIpc } from "../../main/bots/test-dom";
import { mountWithBotRouter } from "../../main/bots/test-providers";
import { DISABLED_APP_CAPABILITIES, type AppCapabilities } from "../../lib/app-capabilities";
import { TooltipProvider } from "../ui";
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
    "settings:set": (patch: unknown) => {
      stored = { ...stored, ...(patch as Record<string, unknown>) };
      return stored;
    },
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
  await mountWithBotRouter(<TooltipProvider delayDuration={0}>{page}</TooltipProvider>, {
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
  await within(offered).findByRole("button", { name: "Manage Screen and Accessibility" });
  within(offered).getByText("Needs attention");
  screen.getByRole("button", { name: "Manage Google Live model" });
  screen.getByRole("button", { name: "Manage Global shortcut" });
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
  const readyTrigger = await screen.findByRole("button", { name: /^Live readiness/u });
  await waitFor(() => assert.equal(readyTrigger.getAttribute("aria-expanded"), "false"));
  await within(readyTrigger).findByText("Ready");
  cleanup();

  await mount({}, { ...DISABLED_APP_CAPABILITIES, geminiLive: true }, { microphone: "granted" });
  const missingTrigger = await screen.findByRole("button", { name: /^Live readiness/u });
  await waitFor(() => assert.equal(missingTrigger.getAttribute("aria-expanded"), "true"));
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
    const voiceApprovals = within(permissionsSection).getByRole("switch", {
      name: "Answer approvals by voice",
    });
    within(permissionsSection).getByRole("switch", { name: "Let Live move through Aiden" });
    screen.getByText("Allow and deny phrases in 11 languages");
    await waitFor(() => assert.equal(voiceApprovals.hasAttribute("disabled"), false));
    fireEvent.click(voiceApprovals);
    await waitFor(() =>
      assert.equal(screen.queryByText("Allow and deny phrases in 11 languages") === null, true),
    );

    const audioTrigger = screen.getByRole("button", { name: /^Audio devices/u });
    assert.equal(audioTrigger.getAttribute("aria-expanded"), "false");
    screen.getByText("Input: System default · Output: System default");

    const voiceTrigger = screen.getByRole("button", { name: /^Voice and look/u });
    assert.equal(voiceTrigger.getAttribute("aria-expanded"), "false");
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
    const audioTrigger = await screen.findByRole("button", { name: /^Audio devices/u });
    const audioDisclosure = audioTrigger.closest("[data-state]") as HTMLElement | null;
    assert.ok(audioDisclosure);
    await waitFor(() => assert.equal(audioTrigger.getAttribute("aria-expanded"), "true"));
    const alert = await screen.findByRole("alert");
    assert.equal(audioDisclosure.contains(alert), false);
  } finally {
    Object.defineProperty(navigator, "mediaDevices", {
      configurable: true,
      value: originalMediaDevices,
    });
  }
});

test("Audio devices stays folded without a false alarm while enumeration settles", async () => {
  const originalMediaDevices = navigator.mediaDevices;
  localStorage.setItem(
    "aiden.live.audio-devices.v1",
    JSON.stringify({ input: "fixture-mic", output: "default" }),
  );
  let finish!: (devices: MediaDeviceInfo[]) => void;
  const pending = new Promise<MediaDeviceInfo[]>((resolve) => {
    finish = resolve;
  });
  Object.defineProperty(navigator, "mediaDevices", {
    configurable: true,
    value: {
      enumerateDevices: () => pending,
      addEventListener: () => {},
      removeEventListener: () => {},
    },
  });
  try {
    await mount({}, { ...DISABLED_APP_CAPABILITIES, geminiLive: true });
    const audioTrigger = await screen.findByRole("button", { name: /^Audio devices/u });
    const audioDisclosure = audioTrigger.closest("[data-state]") as HTMLElement;
    assert.equal(audioTrigger.getAttribute("aria-expanded"), "false");
    assert.equal(within(audioDisclosure).queryByText("Needs attention"), null);
    screen.getByText("Input: Checking device… · Output: System default");

    finish([
      { kind: "audioinput", deviceId: "fixture-mic", label: "Fixture mic" } as MediaDeviceInfo,
    ]);
    await screen.findByText("Input: Fixture mic · Output: System default");
    assert.equal(audioTrigger.getAttribute("aria-expanded"), "false");
    assert.equal(within(audioDisclosure).queryByText("Needs attention"), null);
  } finally {
    localStorage.removeItem("aiden.live.audio-devices.v1");
    Object.defineProperty(navigator, "mediaDevices", {
      configurable: true,
      value: originalMediaDevices,
    });
  }
});

test("Audio devices treats hidden device IDs as permission-limited instead of unavailable", async () => {
  const originalMediaDevices = navigator.mediaDevices;
  localStorage.setItem(
    "aiden.live.audio-devices.v1",
    JSON.stringify({ input: "fixture-mic", output: "default" }),
  );
  Object.defineProperty(navigator, "mediaDevices", {
    configurable: true,
    value: {
      enumerateDevices: async () => [
        { kind: "audioinput", deviceId: "", label: "" } as MediaDeviceInfo,
      ],
      addEventListener: () => {},
      removeEventListener: () => {},
    },
  });
  try {
    await mount({}, { ...DISABLED_APP_CAPABILITIES, geminiLive: true });
    const audioTrigger = await screen.findByRole("button", { name: /^Audio devices/u });
    const audioDisclosure = audioTrigger.closest("[data-state]") as HTMLElement;
    await screen.findByText("Input: Saved device · Output: System default");
    assert.equal(audioTrigger.getAttribute("aria-expanded"), "false");
    assert.equal(within(audioDisclosure).queryByText("Needs attention"), null);
    within(audioDisclosure).getByText(/Device names aren’t available/u);
  } finally {
    localStorage.removeItem("aiden.live.audio-devices.v1");
    Object.defineProperty(navigator, "mediaDevices", {
      configurable: true,
      value: originalMediaDevices,
    });
  }
});

test("Audio devices opens with attention when only system-default output is supported", async () => {
  const originalMediaDevices = navigator.mediaDevices;
  const originalAudioContext = Object.getOwnPropertyDescriptor(globalThis, "AudioContext");
  localStorage.setItem(
    "aiden.live.audio-devices.v1",
    JSON.stringify({ input: "default", output: "fixture-speaker" }),
  );
  Object.defineProperty(globalThis, "AudioContext", { configurable: true, value: undefined });
  Object.defineProperty(navigator, "mediaDevices", {
    configurable: true,
    value: {
      enumerateDevices: async () => [
        {
          kind: "audiooutput",
          deviceId: "fixture-speaker",
          label: "Fixture speaker",
        } as MediaDeviceInfo,
      ],
      addEventListener: () => {},
      removeEventListener: () => {},
    },
  });
  try {
    await mount({}, { ...DISABLED_APP_CAPABILITIES, geminiLive: true });
    const audioTrigger = await screen.findByRole("button", { name: /^Audio devices/u });
    const audioDisclosure = audioTrigger.closest("[data-state]") as HTMLElement;
    await waitFor(() => assert.equal(audioTrigger.getAttribute("aria-expanded"), "true"));
    within(audioDisclosure).getByText("Needs attention");
    screen.getByText("Input: System default · Output: System default only");
    const output = within(audioDisclosure).getByRole("combobox", { name: "Live output device" });
    assert.match(output.textContent ?? "", /System default only/u);
    within(audioDisclosure).getByText("This runtime supports system-default output only.");

    fireEvent.pointerDown(output, { button: 0, ctrlKey: false, pointerType: "mouse" });
    fireEvent.click(await screen.findByRole("option", { name: "System default" }));
    await waitFor(() => assert.equal(within(audioDisclosure).queryByText("Needs attention"), null));
  } finally {
    localStorage.removeItem("aiden.live.audio-devices.v1");
    if (originalAudioContext) {
      Object.defineProperty(globalThis, "AudioContext", originalAudioContext);
    } else {
      delete (globalThis as { AudioContext?: unknown }).AudioContext;
    }
    Object.defineProperty(navigator, "mediaDevices", {
      configurable: true,
      value: originalMediaDevices,
    });
  }
});

test("a devicechange failure after Audio devices is closed still shows its alert outside the fold", async () => {
  const originalMediaDevices = navigator.mediaDevices;
  const deviceChangeListeners: Array<() => void> = [];
  let fail = false;
  Object.defineProperty(navigator, "mediaDevices", {
    configurable: true,
    value: {
      enumerateDevices: async () => {
        if (fail) throw new Error("permission denied");
        return [];
      },
      addEventListener: (type: string, listener: () => void) => {
        if (type === "devicechange") deviceChangeListeners.push(listener);
      },
      removeEventListener: () => {},
    },
  });
  try {
    await mount({}, { ...DISABLED_APP_CAPABILITIES, geminiLive: true });
    const audioTrigger = await screen.findByRole("button", { name: /^Audio devices/u });
    const audioDisclosure = audioTrigger.closest("[data-state]") as HTMLElement;
    await waitFor(() => assert.equal(audioTrigger.getAttribute("aria-expanded"), "false"));
    fireEvent.click(audioTrigger);
    assert.equal(audioTrigger.getAttribute("aria-expanded"), "true");
    fireEvent.click(audioTrigger);
    assert.equal(audioTrigger.getAttribute("aria-expanded"), "false");

    fail = true;
    deviceChangeListeners[0]?.();
    const alert = await screen.findByRole("alert");
    assert.match(alert.textContent ?? "", /Could not list audio devices/u);
    assert.equal(audioDisclosure.contains(alert), false);
    assert.equal(audioTrigger.getAttribute("aria-expanded"), "false");
  } finally {
    Object.defineProperty(navigator, "mediaDevices", {
      configurable: true,
      value: originalMediaDevices,
    });
  }
});

test("Live audio device pickers expose the selected device name in a keyboard-focus Tooltip", async () => {
  await mount();
  const audioTrigger = await screen.findByRole("button", { name: /^Audio devices/u });
  if (audioTrigger.getAttribute("aria-expanded") !== "true") fireEvent.click(audioTrigger);
  const inputSelect = await screen.findByRole("combobox", { name: "Live input device" });
  assert.equal(inputSelect.hasAttribute("title"), false);
  act(() => inputSelect.focus());
  const tooltip = await screen.findByRole("tooltip");
  assert.equal(tooltip.textContent, "System default");
  fireEvent.keyDown(inputSelect, { key: "Escape" });
  await waitFor(() => assert.equal(screen.queryByRole("tooltip"), null));
});
