import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import {
  createMemoryHistory,
  createRootRoute,
  createRouter,
  RouterProvider,
} from "@tanstack/react-router";
import { installBotTestIpc } from "../../main/bots/test-dom";
import { createBotTestQueryClient } from "../../main/bots/test-providers";
import {
  AppCapabilitiesProvider,
  DISABLED_APP_CAPABILITIES,
  type AppCapabilities,
} from "../../lib/app-capabilities";
import { Toaster, toast } from "../ui";
import { DictationShortcutSettings } from "./dictation-shortcut-settings";

afterEach(() => {
  toast.dismiss();
  cleanup();
});

async function mount(
  capabilities: Partial<AppCapabilities>,
  settings: Record<string, unknown> = {},
  saveGate?: Promise<void>,
  saveFails = false,
  linuxPasteStatus: unknown = null,
) {
  let stored = { ...settings };
  const calls = installBotTestIpc({
    "settings:get": () => stored,
    "settings:set": async (patch: unknown) => {
      await saveGate;
      if (saveFails) throw new Error("Save cancelled");
      const next = patch as Record<string, unknown>;
      stored = { ...stored, ...next };
      // Main keeps the release-events flag in step with the chosen behavior.
      if (next.dictationActivationMode)
        stored.dictationHoldToTalk = next.dictationActivationMode !== "toggle";
      return stored;
    },
    "shortcut:get": () => ({ effective: {}, global: [] }),
    "dictation:linuxPasteStatus": () => linuxPasteStatus,
  });
  const root = createRootRoute({
    component: () => (
      <QueryClientProvider client={createBotTestQueryClient()}>
        <AppCapabilitiesProvider capabilities={{ ...DISABLED_APP_CAPABILITIES, ...capabilities }}>
          <Toaster />
          <DictationShortcutSettings />
        </AppCapabilitiesProvider>
      </QueryClientProvider>
    ),
  });
  const router = createRouter({
    routeTree: root,
    history: createMemoryHistory({ initialEntries: ["/"] }),
  });
  await router.load();
  render(<RouterProvider router={router} />);
  await screen.findByText("Stop after silence");
  return calls;
}

const behavior = () => screen.queryByRole("combobox", { name: "Dictation shortcut behavior" });

async function openCaptureOptions() {
  await screen.findByText(/^Silence stop (?:on|off) · Sounds (?:on|off)$/u);
  const trigger = screen.getByRole("button", { name: /^Capture options/u });
  fireEvent.click(trigger);
  assert.equal(trigger.getAttribute("aria-expanded"), "true");
  return trigger;
}

test("a desktop with one behavior states it as a plain row with nothing to choose", async () => {
  await mount({});
  assert.notEqual(
    screen.queryByText("Press the global dictation shortcut once to start and again to stop."),
    null,
  );
  assert.equal(behavior() === null, true);
  assert.equal(screen.queryAllByRole("radio").length, 0);
});

test("the row describes the saved behavior next to its selector", async () => {
  await mount(
    { dictationHoldToTalk: true },
    { dictationHoldToTalk: true, dictationActivationMode: "hybrid" },
  );
  await waitFor(() => assert.equal(behavior()?.textContent?.includes("Tap or hold"), true));
  assert.notEqual(
    screen.queryByText(
      "Tap to start and tap again to stop, or hold while speaking and release to transcribe.",
    ),
    null,
  );
  assert.equal(
    screen.queryByText("Press once to start; press again to stop and transcribe.") === null,
    true,
  );
});

test("choosing a behavior saves it and the description follows", async () => {
  const calls = await mount({ dictationHoldToTalk: true }, { dictationHoldToTalk: true });
  const trigger = await screen.findByRole("combobox", { name: "Dictation shortcut behavior" });
  fireEvent.keyDown(trigger, { key: "ArrowDown" });
  fireEvent.click(await screen.findByRole("option", { name: "Tap or hold" }));
  await waitFor(() =>
    assert.deepEqual(calls.find((call) => call.channel === "settings:set")?.args[0], {
      dictationActivationMode: "hybrid",
    }),
  );
  await screen.findByText(
    "Tap to start and tap again to stop, or hold while speaking and release to transcribe.",
  );
});

test("while a behavior saves, focus stays on the selector and a second choice queues after it", async () => {
  let finishSave = () => {};
  const saveGate = new Promise<void>((resolve) => {
    finishSave = resolve;
  });
  const calls = await mount({ dictationHoldToTalk: true }, { dictationHoldToTalk: true }, saveGate);
  const trigger = await screen.findByRole("combobox", { name: "Dictation shortcut behavior" });
  const saves = () => calls.filter((call) => call.channel === "settings:set");
  const choose = async (name: string) => {
    trigger.focus();
    fireEvent.keyDown(trigger, { key: "ArrowDown" });
    fireEvent.click(await screen.findByRole("option", { name }));
    await waitFor(() => assert.equal(screen.queryByRole("option") === null, true));
  };

  await choose("Tap or hold");
  await waitFor(() => assert.equal(trigger.getAttribute("aria-busy"), "true"));
  await waitFor(() => assert.equal(document.activeElement === trigger, true));

  await choose("Hold to dictate");
  assert.equal(saves().length, 1, "the second choice queues behind the first save");

  finishSave();
  await waitFor(() => assert.equal(trigger.getAttribute("aria-busy"), "false"));
  await waitFor(() => assert.equal(saves().length, 2));
  assert.equal(trigger.textContent?.includes("Hold to dictate"), true);
  assert.equal(document.activeElement === trigger, true);
});

test("a desktop that assigns the hold shortcut keeps saying so while Press to toggle is selected", async () => {
  await mount({ dictationHoldSetup: true });
  assert.equal(behavior()?.textContent?.includes("Press to toggle"), true);
  assert.notEqual(
    screen.queryByText(/let your desktop assign a hold shortcut for this session/u),
    null,
  );
});

test("each dictation switch is named by its row and saves its own setting", async () => {
  const calls = await mount({});
  await openCaptureOptions();
  const saves = () =>
    calls.filter((call) => call.channel === "settings:set").map((call) => call.args[0]);
  fireEvent.click(screen.getByRole("switch", { name: "Stop after silence" }));
  fireEvent.click(screen.getByRole("switch", { name: "Clean up transcript" }));
  fireEvent.click(screen.getByRole("switch", { name: "Play sounds" }));
  await waitFor(() =>
    assert.deepEqual(saves(), [
      { dictationSilenceStop: true },
      { dictationCleanup: true },
      { dictationSounds: true },
    ]),
  );
});

test("a failed switch save says so without blaming hold shortcuts", async () => {
  await mount({}, {}, undefined, true);
  await openCaptureOptions();
  fireEvent.click(screen.getByRole("switch", { name: "Play sounds" }));
  await screen.findByText(/Couldn’t change dictation sounds\./u);
  assert.equal(screen.queryByText(/hold shortcuts/u), null);
});

test("a failed behavior change explains that hold shortcuts may be unsupported", async () => {
  await mount({ dictationHoldToTalk: true }, {}, undefined, true);
  const trigger = await screen.findByRole("combobox", { name: "Dictation shortcut behavior" });
  fireEvent.keyDown(trigger, { key: "ArrowDown" });
  fireEvent.click(await screen.findByRole("option", { name: "Tap or hold" }));
  await screen.findByText(/Your desktop may not support hold shortcuts/u);
});

const pasteMethod = () => screen.queryByRole("combobox", { name: "Dictation paste method" });

test("Linux shows the paste method and the tool main found instead of the copy-only note", async () => {
  await mount({ platform: "linux", linuxPaste: true }, {}, undefined, false, {
    session: "x11",
    desktop: "other",
    installed: ["xdotool", "ydotool"],
    tool: "xdotool",
    installHint: null,
  });
  await waitFor(() => assert.equal(pasteMethod()?.textContent?.includes("Ctrl+V"), true));
  await screen.findByText("xdotool");
  assert.notEqual(
    screen.queryByText(
      "Found xdotool, ydotool for this X11 session. If a tool fails, Aiden tries the next, then copies the transcript.",
    ),
    null,
  );
  assert.equal(
    screen.queryByText(
      "Completed transcripts are copied to the clipboard so you can paste them into any app.",
    ),
    null,
  );
});

test("with no tool for a GNOME Wayland session Settings names one to install", async () => {
  await mount({ platform: "linux", linuxPaste: true }, {}, undefined, false, {
    session: "wayland",
    desktop: "gnome",
    installed: ["wtype"],
    tool: null,
    installHint: "dotool",
  });
  await screen.findByText("None found");
  assert.notEqual(
    screen.queryByText(
      "Install dotool to paste automatically on this Wayland session; until then transcripts are copied. GNOME and KDE on Wayland need dotool or ydotool (with ydotoold running).",
    ),
    null,
  );
});

test("choosing Copy only saves it and hides the tool row", async () => {
  const calls = await mount({ platform: "linux", linuxPaste: true }, {}, undefined, false, {
    session: "x11",
    desktop: "other",
    installed: ["xdotool"],
    tool: "xdotool",
    installHint: null,
  });
  await screen.findByText("xdotool");
  const trigger = await screen.findByRole("combobox", { name: "Dictation paste method" });
  fireEvent.keyDown(trigger, { key: "ArrowDown" });
  fireEvent.click(await screen.findByRole("option", { name: "Copy only" }));
  await waitFor(() =>
    assert.deepEqual(calls.find((call) => call.channel === "settings:set")?.args[0], {
      dictationLinuxPasteMethod: "copy",
    }),
  );
  await screen.findByText("Only copies the transcript. Paste it yourself with Ctrl+V.");
  assert.equal(screen.queryByText("Paste tool"), null);
});

test("a host without Linux paste shows no method and never asks for the tool status", async () => {
  const calls = await mount({ platform: "other" });
  assert.equal(pasteMethod(), null);
  assert.equal(
    calls.some((call) => call.channel === "dictation:linuxPasteStatus"),
    false,
  );
});

test("a malformed tool status reads as unchecked rather than claiming a tool", async () => {
  await mount({ platform: "linux", linuxPaste: true }, {}, undefined, false, {
    session: "mir",
    tool: "xdotool",
  });
  await screen.findByText(
    "Aiden couldn’t check for keystroke tools. Transcripts are copied when pasting fails.",
  );
  await screen.findByText("None found");
});

test("choosing Super+V saves super-v and describes Omarchy universal paste", async () => {
  const calls = await mount({ platform: "linux", linuxPaste: true }, {}, undefined, false, {
    session: "wayland",
    desktop: "other",
    installed: ["wtype"],
    tool: "wtype",
    installHint: null,
  });
  await screen.findByText("wtype");
  const trigger = await screen.findByRole("combobox", { name: "Dictation paste method" });
  fireEvent.keyDown(trigger, { key: "ArrowDown" });
  fireEvent.click(await screen.findByRole("option", { name: "Super+V" }));
  await waitFor(() =>
    assert.deepEqual(calls.find((call) => call.channel === "settings:set")?.args[0], {
      dictationLinuxPasteMethod: "super-v",
    }),
  );
  await screen.findByText(
    "Puts the transcript on the clipboard, presses Super+V (Omarchy universal paste), then puts your previous clipboard text back.",
  );
});

test("Capture options folds Stop after silence and Play sounds behind a live summary while cleanup stays visible", async () => {
  await mount({}, { dictationCleanup: true });
  await screen.findByText("Silence stop off · Sounds off");
  const trigger = screen.getByRole("button", { name: /^Capture options/u });
  const disclosure = trigger.closest("[data-state]") as HTMLElement | null;
  assert.ok(disclosure);
  assert.equal(trigger.getAttribute("aria-expanded"), "false");

  const cleanupSwitch = screen.getByRole("switch", { name: "Clean up transcript" });
  assert.equal(disclosure.contains(cleanupSwitch), false);
  screen.getByText(/Sends the transcript to your chat model first/u);

  fireEvent.click(trigger);
  assert.equal(trigger.getAttribute("aria-expanded"), "true");
  assert.equal(disclosure.contains(cleanupSwitch), false);
  fireEvent.click(screen.getByRole("switch", { name: "Stop after silence" }));
  await screen.findByText("Silence stop on · Sounds off");
  fireEvent.click(screen.getByRole("switch", { name: "Play sounds" }));
  await screen.findByText("Silence stop on · Sounds on");
});
