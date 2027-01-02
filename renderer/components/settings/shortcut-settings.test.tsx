import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { installBotTestIpc } from "../../main/bots/test-dom";
import { createBotTestQueryClient } from "../../main/bots/test-providers";
import { AppCapabilitiesProvider, DISABLED_APP_CAPABILITIES } from "../../lib/app-capabilities";
import {
  COMMANDS,
  type CommandId,
  type KeybindingMutation,
  type KeybindingSnapshot,
} from "../../shared/keybindings";

registerHooks({
  resolve(specifier, context, next) {
    if (specifier.endsWith(".css"))
      return { url: "data:text/javascript,export%20default%20%7B%7D", shortCircuit: true };
    return next(specifier, context);
  },
});

const { ShortcutSettings } = await import("./shortcut-settings");

afterEach(cleanup);

type Held = { mutation: KeybindingMutation; finish(): void; fail(message?: string): void };

function defaults(overrides?: Partial<KeybindingSnapshot>): KeybindingSnapshot {
  return {
    overrides: { version: 1, commands: {} },
    effective: Object.fromEntries(
      COMMANDS.map((command) => [
        command.id,
        command.defaultEnabled === false ? null : command.defaultBinding,
      ]),
    ) as Record<CommandId, string | null>,
    global: [],
    ...overrides,
  };
}

/** Main's shortcut store, with every save held open until the test finishes or fails it. */
async function mount(
  capabilities?: { designMode: boolean; designLive: boolean },
  initialSnapshot?: KeybindingSnapshot,
) {
  let snapshot = initialSnapshot ?? defaults();
  const held: Held[] = [];
  installBotTestIpc({
    "shortcut:get": () => snapshot,
    "shortcut:set-recording": () => snapshot,
    "shortcut:set": (value: unknown) => {
      const mutation = value as KeybindingMutation;
      return new Promise((resolve, reject) => {
        held.push({
          mutation,
          finish() {
            const binding =
              "binding" in mutation
                ? mutation.binding
                : "disabled" in mutation && mutation.disabled
                  ? null
                  : snapshot.effective[mutation.commandId];
            snapshot = {
              ...snapshot,
              overrides: {
                version: 1,
                commands: { ...snapshot.overrides.commands, [mutation.commandId]: { binding } },
              },
              effective: { ...snapshot.effective, [mutation.commandId]: binding },
            };
            resolve(snapshot);
          },
          fail: (message = "The shortcut could not be registered.") => reject(new Error(message)),
        });
      });
    },
  });
  const settings = (
    <QueryClientProvider client={createBotTestQueryClient()}>
      <ShortcutSettings />
    </QueryClientProvider>
  );
  render(
    capabilities ? (
      <AppCapabilitiesProvider capabilities={{ ...DISABLED_APP_CAPABILITIES, ...capabilities }}>
        {settings}
      </AppCapabilitiesProvider>
    ) : (
      settings
    ),
  );
  await screen.findByRole("switch", { name: "Disable Focus composer" });
  return held;
}

test("back-to-back switch presses queue in FIFO order, keep controls enabled and focused, and emit no success toast", async () => {
  const { toast } = await import("../ui");
  const originalToastSuccess = toast.success;
  let toastSuccessCalls = 0;
  toast.success = ((...args: Parameters<typeof toast.success>) => {
    toastSuccessCalls += 1;
    return originalToastSuccess(...args);
  }) as typeof toast.success;
  try {
    const held = await mount();
    const focusToggle = screen.getByRole("switch", { name: "Disable Focus composer" });
    const openAidenToggle = screen.getByRole("switch", { name: "Disable Open Aiden" });
    focusToggle.focus();
    fireEvent.click(focusToggle);
    await waitFor(() => assert.equal(held.length, 1));
    assert.equal(focusToggle.hasAttribute("disabled"), false);
    assert.equal(openAidenToggle.hasAttribute("disabled"), false);
    assert.equal(document.activeElement, focusToggle);
    assert.equal(
      focusToggle.getAttribute("aria-checked"),
      "true",
      "non-optimistic write waits for main confirmation",
    );

    // Clicking another switch while the first save is in flight queues it behind the first.
    fireEvent.click(openAidenToggle);
    assert.equal(held.length, 1, "second write waits in FIFO queue until first settles");

    await act(async () => held[0]!.finish());
    await waitFor(() => assert.equal(held.length, 2));
    assert.equal(focusToggle.getAttribute("aria-checked"), "false");
    assert.equal(focusToggle.getAttribute("aria-label"), "Enable Focus composer");
    assert.equal(document.activeElement, focusToggle);

    await act(async () => held[1]!.finish());
    await waitFor(() => assert.equal(openAidenToggle.getAttribute("aria-checked"), "false"));
    assert.equal(openAidenToggle.getAttribute("aria-label"), "Enable Open Aiden");
    assert.equal(document.activeElement, focusToggle);
    assert.deepEqual(
      held.map((save) => save.mutation),
      [
        { commandId: "composer.focus", disabled: true },
        { commandId: "assistant.open", disabled: true },
      ],
    );
    assert.equal(toastSuccessCalls, 0, "shortcut updates must not emit toast.success");
  } finally {
    toast.success = originalToastSuccess;
  }
});

test("a failed save leaves the switch as it was and says why", async () => {
  const held = await mount();
  const toggle = screen.getByRole("switch", { name: "Disable Focus composer" });
  fireEvent.click(toggle);
  await waitFor(() => assert.equal(held.length, 1));
  await act(async () => held[0]!.fail());
  await screen.findByText("The shortcut could not be registered.");
  assert.equal(toggle.getAttribute("aria-checked"), "true");
  assert.equal(toggle.hasAttribute("disabled"), false);
});

test("recording a shortcut keeps the recorder enabled and focused while it saves", async () => {
  const held = await mount();
  const recorder = screen.getByRole("button", { name: "Change shortcut for Focus composer" });
  const before = recorder.textContent;
  fireEvent.click(recorder);
  await screen.findByRole("button", { name: "Recording shortcut for Focus composer" });
  recorder.focus();
  fireEvent.keyDown(recorder, {
    key: "k",
    code: "KeyK",
    metaKey: true,
    ctrlKey: true,
    shiftKey: true,
  });
  await waitFor(() => assert.equal(held.length, 1));
  assert.equal(recorder.hasAttribute("disabled"), false);
  assert.equal(document.activeElement, recorder);
  const recorded = held[0]!.mutation;
  assert.ok("binding" in recorded && recorded.commandId === "composer.focus");

  await act(async () => held[0]!.finish());
  await waitFor(() =>
    assert.equal(recorder.getAttribute("aria-label"), "Change shortcut for Focus composer"),
  );
  assert.notEqual(recorder.textContent, before, "the recorder shows the new shortcut");
  assert.equal(document.activeElement, recorder);
});

test("4c: with designLive, Find a frame is rebindable and Tidy up and Copy as image are read-only built-in keys", async () => {
  await mount({ designMode: true, designLive: true });
  fireEvent.click(screen.getByRole("button", { name: /In-app shortcuts/u }));
  fireEvent.click(screen.getByRole("button", { name: /Built-in keys/u }));
  assert.ok(screen.getByRole("button", { name: "Change shortcut for Find a frame" }));
  assert.ok(screen.getByText("Tidy up"));
  assert.ok(screen.getByText("Copy as image"));
  assert.equal(
    screen.queryByRole("button", { name: /^Change shortcut for (Tidy up|Copy as image)$/u }),
    null,
    "they can't be changed",
  );
});

test("4c: without designLive none of them is listed", async () => {
  await mount({ designMode: true, designLive: false });
  fireEvent.click(screen.getByRole("button", { name: /In-app shortcuts/u }));
  fireEvent.click(screen.getByRole("button", { name: /Built-in keys/u }));
  assert.equal(screen.queryByRole("button", { name: "Change shortcut for Find a frame" }), null);
  assert.equal(screen.queryByText("Tidy up"), null);
  assert.equal(screen.queryByText("Copy as image"), null);
});

test("Global shortcuts and Composer start expanded while In-app shortcuts and Built-in keys fold with live summaries and auto-expand on search", async () => {
  const customSnapshot = defaults();
  customSnapshot.overrides.commands["chat.find"] = { binding: "Command+Shift+G" };
  customSnapshot.effective["chat.find"] = "Command+Shift+G";
  await mount(undefined, customSnapshot);

  assert.ok(screen.getByRole("heading", { name: "Global shortcuts" }));
  assert.ok(screen.getByRole("heading", { name: "Composer" }));

  const inAppTrigger = screen.getByRole("button", { name: /In-app shortcuts/u });
  const builtInTrigger = screen.getByRole("button", { name: /Built-in keys/u });
  assert.equal(inAppTrigger.getAttribute("aria-expanded"), "false");
  assert.equal(builtInTrigger.getAttribute("aria-expanded"), "false");
  assert.match(inAppTrigger.textContent ?? "", /62 shortcuts · 1 custom/u);
  assert.match(builtInTrigger.textContent ?? "", /16 reference keys · View all with/u);

  const search = screen.getByRole("searchbox", { name: "Search keyboard shortcuts" });
  fireEvent.change(search, { target: { value: "Find in chat" } });
  assert.equal(inAppTrigger.getAttribute("aria-expanded"), "true");
  assert.ok(screen.getByRole("button", { name: "Change shortcut for Find in chat" }));

  // Clearing search restores the default folded state.
  fireEvent.change(search, { target: { value: "" } });
  assert.equal(inAppTrigger.getAttribute("aria-expanded"), "false");
  assert.equal(builtInTrigger.getAttribute("aria-expanded"), "false");

  // Manual toggle is preserved across search and clear.
  fireEvent.click(inAppTrigger);
  assert.equal(inAppTrigger.getAttribute("aria-expanded"), "true");
  fireEvent.change(search, { target: { value: "approval" } });
  assert.equal(
    screen.getByRole("button", { name: /Built-in keys/u }).getAttribute("aria-expanded"),
    "true",
  );
  fireEvent.change(search, { target: { value: "" } });
  assert.equal(
    screen.getByRole("button", { name: /In-app shortcuts/u }).getAttribute("aria-expanded"),
    "true",
  );
  assert.equal(
    screen.getByRole("button", { name: /Built-in keys/u }).getAttribute("aria-expanded"),
    "false",
  );
});

test("quiet badges omit In app and Default pills, keeping only Global runtime, Custom, and Disabled badges", async () => {
  const customSnapshot = defaults({
    global: [
      { commandId: "composer.focus", binding: "CommandOrControl+Alt+Space", state: "active" },
    ],
  });
  customSnapshot.overrides.commands["composer.submitAlternate"] = {
    binding: "Command+Shift+Return",
  };
  customSnapshot.effective["composer.submitAlternate"] = "Command+Shift+Return";
  customSnapshot.overrides.commands["chat.find"] = { binding: null };
  customSnapshot.effective["chat.find"] = null;

  await mount(undefined, customSnapshot);

  assert.equal(screen.queryByText("In app"), null);
  assert.equal(screen.queryByText("Default"), null);

  const globalSection = screen
    .getByRole("heading", { name: "Global shortcuts" })
    .closest("section")!;
  assert.ok(within(globalSection).getByText("Global · Active"));
  assert.equal(within(globalSection).getAllByText(/^Global ·/u).length, 4);

  const composerSection = screen.getByRole("heading", { name: "Composer" }).closest("section")!;
  assert.ok(within(composerSection).getByText("Custom"));
  assert.equal(within(composerSection).queryByText("Disabled"), null);

  fireEvent.click(screen.getByRole("button", { name: /In-app shortcuts/u }));
  assert.ok(screen.getByText("Disabled"));
});

test("sticky SettingsSaveBanner supports Retry, Dismiss, and Replace existing shortcut on conflict", async () => {
  const held = await mount();
  const recorder = screen.getByRole("button", { name: "Change shortcut for Insert new line" });
  fireEvent.click(recorder);
  await screen.findByRole("button", { name: "Recording shortcut for Insert new line" });
  fireEvent.keyDown(recorder, { key: "Enter", code: "Enter" });
  await waitFor(() => assert.equal(held.length, 1));

  await act(async () => held[0]!.fail("Return is already used by Send message."));
  const banner = document.querySelector("[data-settings-save-banner]");
  assert.ok(banner, "renders shared SettingsSaveBanner");
  assert.match(banner.className, /\bsticky\b/u);
  assert.match(banner.className, /\btop-0\b/u);
  assert.match(banner.className, /\bz-20\b/u);

  // Retry replays the failed write; Replace existing shortcut sends replace: true.
  const retryButton = screen.getByRole("button", { name: "Retry" });
  const replaceButton = screen.getByRole("button", { name: "Replace existing shortcut" });
  assert.ok(retryButton);
  assert.ok(replaceButton);

  fireEvent.click(replaceButton);
  await waitFor(() => assert.equal(held.length, 2));
  assert.deepEqual(held[1]!.mutation, {
    commandId: "composer.newline",
    binding: "Return",
    replace: true,
  });

  await act(async () => held[1]!.finish());
  await waitFor(() => assert.equal(screen.queryByRole("alert"), null));
});

test("a failed shortcut update renders one dismissible inline alert without firing a duplicate toast", async () => {
  const { toast } = await import("../ui");
  const originalToastError = toast.error;
  let toastErrorCalls = 0;
  toast.error = ((...args: Parameters<typeof toast.error>) => {
    toastErrorCalls += 1;
    return originalToastError(...args);
  }) as typeof toast.error;
  try {
    const held = await mount();
    const toggle = screen.getByRole("switch", { name: "Disable Focus composer" });
    fireEvent.click(toggle);
    await waitFor(() => assert.equal(held.length, 1));
    await act(async () => held[0]!.fail());

    const alerts = await screen.findAllByRole("alert");
    assert.equal(alerts.length, 1);
    assert.match(alerts[0]!.textContent ?? "", /The shortcut could not be registered\./u);
    assert.equal(toastErrorCalls, 0, "inline alert must not also fire toast.error");

    fireEvent.click(screen.getByRole("button", { name: "Dismiss error" }));
    assert.equal(screen.queryByRole("alert"), null);
  } finally {
    toast.error = originalToastError;
  }
});
