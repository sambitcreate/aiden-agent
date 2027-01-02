// Installs happy-dom and the fake IPC bridge; must stay the first import.
import {
  emitBotTestNotification,
  installBotTestIpc,
  type BotTestIpcCall,
} from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { afterEach, beforeEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { createBotTestQueryClient, mountWithBotRouter } from "../main/bots/test-providers";
import { KeyboardShortcutsDialog } from "./keyboard-shortcuts-dialog";
import { TooltipProvider } from "./ui";
import { CommandSystemProvider, useCommandHandler, useCommandSystem } from "../lib/command-system";
import { AppCapabilitiesProvider, DISABLED_APP_CAPABILITIES } from "../lib/app-capabilities";
import { applyKeybindingMutation, effectiveBindings, type CommandId } from "../shared/keybindings";

registerHooks({
  resolve(specifier, context, next) {
    if (specifier.endsWith(".css"))
      return { url: "data:text/javascript,export%20default%20%7B%7D", shortCircuit: true };
    return next(specifier, context);
  },
});

const { ShortcutSettings } = await import("./settings/shortcut-settings");

let calls: BotTestIpcCall[] = [];

function install(
  overrides = applyKeybindingMutation(undefined, {
    commandId: "chat.find",
    binding: "Command+Shift+G",
  }),
) {
  calls = installBotTestIpc({
    "shortcut:get": () => ({ overrides, effective: effectiveBindings(overrides), global: [] }),
    "shortcut:setRecording": () => ({
      overrides,
      effective: effectiveBindings(overrides),
      global: [],
    }),
    "app:setMenuCommands": () => true,
  });
}

beforeEach(() => install());
afterEach(cleanup);

let run: (commandId: CommandId) => boolean = () => false;
function Commands() {
  run = useCommandSystem().execute;
  return null;
}

test("⌘/ lists every key as set in Settings, with the built-in ones, and search narrows it", async () => {
  await mountWithBotRouter(null, {
    initialPath: "/",
    sidebar: (
      <TooltipProvider>
        <Commands />
        <KeyboardShortcutsDialog />
      </TooltipProvider>
    ),
  });
  await waitFor(() => assert.equal(run("shortcuts.show"), true));
  const dialog = await screen.findByRole("dialog", { name: "Keyboard shortcuts" });
  const find = within(dialog).getByText("Find in chat").closest("li")!;
  // The key someone set in Settings, not the default ⌘F.
  assert.match(find.textContent ?? "", /Shift\+G|⇧G/u);
  assert.ok(within(dialog).getByText("Next / previous area"), "a built-in key");
  assert.ok(within(dialog).getByRole("heading", { name: "In a chat" }));

  const search = within(dialog).getByRole("searchbox", { name: "Search keyboard shortcuts" });
  assert.equal(document.activeElement, search, "ready to type");
  fireEvent.change(search, { target: { value: "F6" } });
  assert.deepEqual(
    within(dialog)
      .getAllByRole("listitem")
      .map((item) => item.querySelector("p")?.textContent),
    ["Next / previous area"],
  );
  fireEvent.change(search, { target: { value: "nothing like this" } });
  assert.match(within(dialog).getByRole("status").textContent ?? "", /No keys match/u);
});

test("Esc closes the list and gives focus back to the message box", async () => {
  await mountWithBotRouter(<textarea aria-label="Message" />, {
    initialPath: "/",
    sidebar: (
      <TooltipProvider>
        <Commands />
        <KeyboardShortcutsDialog />
      </TooltipProvider>
    ),
  });
  const message = await screen.findByRole("textbox", { name: "Message" });
  message.focus();
  await waitFor(() => assert.equal(run("shortcuts.show"), true));
  const dialog = await screen.findByRole("dialog", { name: "Keyboard shortcuts" });
  fireEvent.keyDown(within(dialog).getByRole("searchbox", { name: "Search keyboard shortcuts" }), {
    key: "Escape",
  });
  await waitFor(() =>
    assert.ok(!screen.queryByRole("dialog", { name: "Keyboard shortcuts" }), "closed"),
  );
  assert.ok(document.activeElement === message, `focus is on ${document.activeElement?.tagName}`);
});

test("Change keys… goes to Settings → Keyboard shortcuts", async () => {
  const { router } = await mountWithBotRouter(null, {
    initialPath: "/",
    sidebar: (
      <TooltipProvider>
        <Commands />
        <KeyboardShortcutsDialog />
      </TooltipProvider>
    ),
  });
  await waitFor(() => assert.equal(run("shortcuts.show"), true));
  const dialog = await screen.findByRole("dialog", { name: "Keyboard shortcuts" });
  await act(async () => {
    within(dialog).getByRole("button", { name: "Change keys…" }).click();
  });
  await waitFor(() => assert.equal(router.state.location.pathname, "/settings"));
  assert.deepEqual({ ...router.state.location.search }, { section: "shortcut" });
  assert.equal(screen.queryByRole("dialog", { name: "Keyboard shortcuts" }), null);
  assert.equal(router.history.length, 2, "Settings opens as a new entry over the app");
});

test("Change keys… from inside Settings keeps Settings one history entry", async () => {
  const { router } = await mountWithBotRouter(null, {
    initialPath: "/",
    sidebar: (
      <TooltipProvider>
        <Commands />
        <KeyboardShortcutsDialog />
      </TooltipProvider>
    ),
  });
  await act(async () => {
    await router.navigate({ to: "/settings", search: { section: "appearance" } });
  });
  assert.equal(router.history.length, 2);
  await waitFor(() => assert.equal(run("shortcuts.show"), true));
  const dialog = await screen.findByRole("dialog", { name: "Keyboard shortcuts" });
  await act(async () => {
    within(dialog).getByRole("button", { name: "Change keys…" }).click();
  });
  await waitFor(() =>
    assert.deepEqual({ ...router.state.location.search }, { section: "shortcut" }),
  );
  assert.equal(router.history.length, 2, "the Settings entry was replaced, not stacked");
  // So Back (as Back to app does) leaves Settings.
  await act(async () => {
    router.history.back();
  });
  await waitFor(() => assert.equal(router.state.location.pathname, "/"));
});

test("Settings lists the built-in keys below the ones you can change, and its search finds them", async () => {
  const queryClient = createBotTestQueryClient();
  render(
    <QueryClientProvider client={queryClient}>
      <ShortcutSettings />
    </QueryClientProvider>,
  );
  const builtInTrigger = await screen.findByRole("button", { name: /Built-in keys/u });
  assert.equal(builtInTrigger.getAttribute("aria-expanded"), "false");
  const panelId = builtInTrigger.getAttribute("aria-controls")!;
  const panel = document.getElementById(panelId)!;
  assert.ok(within(panel).getByText("Allow once"));
  assert.ok(within(panel).getByText("Next / previous area"));
  assert.match(panel.textContent ?? "", /lists every key at once/u, "points to the ⌘/ list");
  fireEvent.change(screen.getByRole("searchbox", { name: "Search keyboard shortcuts" }), {
    target: { value: "approval" },
  });
  assert.equal(builtInTrigger.getAttribute("aria-expanded"), "true");
  assert.ok(within(panel).getByText("Allow once"));
  assert.equal(screen.queryByText("Next / previous area"), null);
  queryClient.clear();
});

test("Settings offers the design mode shortcut only while design mode is on", async () => {
  for (const designMode of [false, true]) {
    const queryClient = createBotTestQueryClient();
    const view = render(
      <QueryClientProvider client={queryClient}>
        <AppCapabilitiesProvider capabilities={{ ...DISABLED_APP_CAPABILITIES, designMode }}>
          <ShortcutSettings />
        </AppCapabilitiesProvider>
      </QueryClientProvider>,
    );
    await screen.findByRole("button", { name: /Built-in keys/u });
    assert.equal(
      screen.queryByText("Toggle design mode") !== null,
      designMode,
      `designMode: ${designMode}`,
    );
    view.unmount();
    queryClient.clear();
  }
});

function Handler({ commandId, onRun }: { commandId: CommandId; onRun: () => void }) {
  useCommandHandler(commandId, onRun);
  return null;
}

function menuCommandsSent(): string[] | undefined {
  const sent = calls.filter((call) => call.channel === "app:setMenuCommands");
  return sent[sent.length - 1]?.args[0] as string[] | undefined;
}

test("the menu bar learns which commands can run now, and its items run them", async () => {
  const queryClient = createBotTestQueryClient();
  let found = 0;
  const app = (open: boolean) => (
    <QueryClientProvider client={queryClient}>
      <CommandSystemProvider>
        {open ? <Handler commandId="chat.find" onRun={() => (found += 1)} /> : null}
        <textarea aria-label="Message" />
      </CommandSystemProvider>
    </QueryClientProvider>
  );
  const { rerender } = render(app(true));
  await waitFor(() => assert.ok(menuCommandsSent()?.includes("chat.find")));
  rerender(app(false));
  await waitFor(() =>
    assert.equal(
      menuCommandsSent()?.includes("chat.find"),
      false,
      "greyed out once no chat can run it",
    ),
  );
  rerender(app(true));
  await waitFor(() => assert.ok(menuCommandsSent()?.includes("chat.find")));

  // A click on the menu item runs it.
  emitBotTestNotification("app:command", { commandId: "chat.find" });
  assert.equal(found, 1);
  queryClient.clear();
});

test("Settings shows Composer shortcuts as editable rows, records bare Return, and offers one-click Replace on conflict", async () => {
  let overrides = applyKeybindingMutation(undefined, {
    commandId: "composer.submitAlternate",
    binding: "Command+Shift+Return",
  });
  installBotTestIpc({
    "shortcut:get": () => ({ overrides, effective: effectiveBindings(overrides), global: [] }),
    "shortcut:set-recording": () => ({
      overrides,
      effective: effectiveBindings(overrides),
      global: [],
    }),
    "shortcut:set": (mutation: unknown) => {
      overrides = applyKeybindingMutation(
        overrides,
        mutation as Parameters<typeof applyKeybindingMutation>[1],
      );
      return { overrides, effective: effectiveBindings(overrides), global: [] };
    },
  });
  const queryClient = createBotTestQueryClient();
  render(
    <QueryClientProvider client={queryClient}>
      <ShortcutSettings />
    </QueryClientProvider>,
  );

  const composerHeading = await screen.findByRole("heading", { name: "Composer" });
  const composerGroup = composerHeading.closest("section")!;
  assert.ok(within(composerGroup).getByText("Send message"));
  assert.ok(within(composerGroup).getByText("Insert new line"));
  assert.ok(within(composerGroup).getByText("Alternate busy send"));

  const builtInTrigger = screen.getByRole("button", { name: /Built-in keys/u });
  const builtInGroup = document.getElementById(builtInTrigger.getAttribute("aria-controls")!)!;
  assert.equal(within(builtInGroup).queryByText("Send / new line"), null);

  // Recording bare Return on Insert new line conflicts with Send message and offers Replace.
  const newlineButton = within(composerGroup).getByRole("button", {
    name: "Change shortcut for Insert new line",
  });
  fireEvent.click(newlineButton);
  await screen.findByText(/Press Return or a modifier and key/u);
  const activeRecorder = within(composerGroup).getByRole("button", {
    name: "Recording shortcut for Insert new line",
  });
  fireEvent.keyDown(activeRecorder, { key: "Enter", code: "Enter" });

  const replaceButton = await screen.findByRole("button", { name: "Replace existing shortcut" });
  fireEvent.click(replaceButton);
  await waitFor(() => assert.equal(effectiveBindings(overrides)["composer.newline"], "Return"));
  assert.equal(effectiveBindings(overrides)["composer.submit"], null);
  queryClient.clear();
});
