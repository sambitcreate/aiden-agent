import { installBotTestIpc } from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, beforeEach, mock, test } from "node:test";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { Composer } from "./composer";
import { TooltipProvider } from "./ui";
import { CommandSystemProvider } from "../lib/command-system";
import {
  APPEARANCE_CHANGE_EVENT,
  applyAppearanceConfig,
  cacheAppearance,
} from "../lib/appearance-runtime";
import { createDefaultAppearanceConfig } from "../shared/appearance";
import type { BusySendPreference } from "../shared/appearance";
import { ActivityFeed } from "./activity-feed";
import type { GenerationTimeline } from "../shared/generation-timeline";
import { createTestQueryClient } from "../lib/test-harness";
import {
  applyKeybindingMutation,
  detectedKeyboardPlatform,
  effectiveBindings,
  type KeybindingOverridesV1,
} from "../shared/keybindings";

let queryClient: QueryClient;
let sent: string[];
function preference(mode: BusySendPreference) {
  cacheAppearance({ ...createDefaultAppearanceConfig(), busySendBehavior: mode });
  window.dispatchEvent(new CustomEvent(APPEARANCE_CHANGE_EVENT));
}
beforeEach(() => {
  localStorage.clear();
  sent = [];
  installBotTestIpc({
    "settings:get": () => null,
    "app:renderer-ready": () => null,
    "shortcut:get": () => null,
  });
  queryClient = createTestQueryClient();
});
afterEach(() => {
  cleanup();
  queryClient.clear();
  localStorage.clear();
});
const flush = () => act(() => new Promise<void>((resolve) => setTimeout(resolve, 0)));
function Harness({ generating = true, steer = true }: { generating?: boolean; steer?: boolean }) {
  return (
    <QueryClientProvider client={queryClient}>
      <TooltipProvider>
        <CommandSystemProvider>
          <Composer
            ready
            chatId="busy-preferences"
            hasMessages
            isGenerating={generating}
            onStop={() => undefined}
            onSend={async () => {
              sent.push("send");
            }}
            onQueue={async () => {
              sent.push("queue");
            }}
            onSteer={
              steer
                ? async () => {
                    sent.push("steer");
                  }
                : undefined
            }
          />
        </CommandSystemProvider>
      </TooltipProvider>
    </QueryClientProvider>
  );
}

test("busy default drives Enter and button; modifier Enter uses the other action", async () => {
  preference("steer");
  render(<Harness />);
  await flush();
  const textbox = screen.getByRole("textbox");
  fireEvent.change(textbox, { target: { value: "Guidance" } });
  fireEvent.keyDown(textbox, { key: "Enter" });
  await flush();
  assert.deepEqual(sent, ["steer"]);
  fireEvent.change(textbox, { target: { value: "Follow-up" } });
  fireEvent.keyDown(textbox, { key: "Enter", ctrlKey: true });
  await flush();
  assert.deepEqual(sent, ["steer", "queue"]);
  fireEvent.change(textbox, { target: { value: "More guidance" } });
  fireEvent.click(screen.getByRole("button", { name: "Steer response" }));
  await flush();
  assert.deepEqual(sent, ["steer", "queue", "steer"]);
});

test("a live settings change updates busy default and unsupported steering safely queues", async () => {
  render(<Harness steer={false} />);
  await flush();
  act(() => preference("steer"));
  fireEvent.change(screen.getByRole("textbox"), { target: { value: "Follow up" } });
  assert.ok(screen.getByRole("button", { name: "Queue message" }));
  fireEvent.keyDown(screen.getByRole("textbox"), { key: "Enter" });
  await flush();
  assert.deepEqual(sent, ["queue"]);
});

test("idle modifier Enter sends normally and Shift+Enter never sends", async () => {
  preference("steer");
  render(<Harness generating={false} />);
  await flush();
  const textbox = screen.getByRole("textbox");
  fireEvent.change(textbox, { target: { value: "Request" } });
  fireEvent.keyDown(textbox, { key: "Enter", shiftKey: true });
  assert.deepEqual(sent, []);
  fireEvent.keyDown(textbox, { key: "Enter", metaKey: true });
  await flush();
  assert.deepEqual(sent, ["send"]);
});

const completed: GenerationTimeline = {
  version: 3,
  generationId: "mode-run",
  startedAt: 1,
  finishedAt: 2,
  status: "completed",
  steps: [
    {
      kind: "tool",
      id: "read",
      order: 0,
      toolName: "read_file",
      toolCallId: "read",
      label: "Read file",
      status: "completed",
      startedAt: 1,
      updatedAt: 2,
      target: "prefs.json",
    },
  ],
};
test("activity levels distinguish collapsed, retained ticker, detailed trail and verbose history", () => {
  const view = render(<ActivityFeed timeline={completed} mode="compact" />);
  const disclosure = view.container.querySelector("details")!;
  assert.equal(disclosure.open, false);
  view.rerender(<ActivityFeed timeline={completed} mode="standard" retainDetails />);
  assert.ok(view.container.querySelector(".activity-feed-window"));
  assert.equal(
    view.container.querySelector('[role="status"]'),
    null,
    "retained completed work is not announced as running",
  );
  view.rerender(<ActivityFeed timeline={completed} mode="detailed" retainDetails />);
  assert.equal(disclosure.open, true);
  view.rerender(<ActivityFeed timeline={completed} mode="detailed" />);
  assert.equal(disclosure.open, false);
  view.rerender(<ActivityFeed timeline={completed} mode="verbose" />);
  assert.equal(disclosure.open, true);
  fireEvent.click(view.container.querySelector("summary")!);
  view.rerender(<ActivityFeed timeline={completed} mode="detailed" retainDetails />);
  assert.equal(disclosure.open, false);
});

test("automatically closing a focused activity trail returns focus to its header", () => {
  const view = render(<ActivityFeed timeline={completed} mode="detailed" retainDetails />);
  const section = view.container.querySelector("details")!;
  const trail = section.querySelector<HTMLElement>('[role="list"]')!;
  trail.tabIndex = -1;
  act(() => trail.focus());
  assert.equal(document.activeElement, trail);
  view.rerender(<ActivityFeed timeline={completed} mode="detailed" />);
  assert.equal(section.open, false);
  assert.equal(document.activeElement, section.querySelector("summary"));
});

test("live preferences survive route remounts when browser storage cannot save", async () => {
  const view = render(<Harness />);
  await flush();
  const storage = mock.method(localStorage, "setItem", () => {
    throw new Error("storage full");
  });
  try {
    await act(async () => {
      applyAppearanceConfig(
        { ...createDefaultAppearanceConfig(), busySendBehavior: "steer" },
        false,
        false,
      );
      await Promise.resolve();
    });
    assert.equal(localStorage.getItem("aiden-agent.appearance-v1"), null);
    assert.ok(screen.getByRole("button", { name: "Steer response" }));
    view.unmount();
    render(<Harness />);
    await flush();
    assert.ok(
      screen.getByRole("button", { name: "Steer response" }),
      "the remounted composer keeps the accepted preference",
    );
  } finally {
    storage.mock.restore();
    await act(async () => {
      applyAppearanceConfig(createDefaultAppearanceConfig(), false, false);
      await Promise.resolve();
    });
  }
});

test("automatic trail collapse restores a stuck reader before hiding details, but respects tail following", () => {
  let restores = 0;
  const view = render(
    <div data-follow="false">
      <ActivityFeed timeline={completed} mode="detailed" retainDetails />
    </div>,
  );
  const section = view.container.querySelector("details")!;
  const header = section.querySelector("summary")!;
  section.getBoundingClientRect = () => ({ top: -80 }) as DOMRect;
  header.getBoundingClientRect = () => ({ top: 0, bottom: 24 }) as DOMRect;
  view.container.querySelector<HTMLElement>("[data-follow]")!.getBoundingClientRect = () =>
    ({ top: 0, bottom: 500 }) as DOMRect;
  section.scrollIntoView = () => {
    restores += 1;
  };
  view.rerender(
    <div data-follow="false">
      <ActivityFeed timeline={completed} mode="detailed" />
    </div>,
  );
  assert.equal(restores, 1);
  view.rerender(
    <div data-follow="true">
      <ActivityFeed timeline={completed} mode="detailed" retainDetails />
    </div>,
  );
  view.rerender(
    <div data-follow="true">
      <ActivityFeed timeline={completed} mode="detailed" />
    </div>,
  );
  assert.equal(restores, 1, "the follow latch owns the new-message destination");
});

test("Queue default supports alternate steering and an unavailable alternate preserves the draft", async () => {
  const view = render(<Harness />);
  await flush();
  const textbox = screen.getByRole("textbox") as HTMLTextAreaElement;
  fireEvent.change(textbox, { target: { value: "Guide the response" } });
  fireEvent.keyDown(textbox, { key: "Enter", metaKey: true });
  await flush();
  assert.deepEqual(sent, ["steer"]);
  view.rerender(<Harness steer={false} />);
  fireEvent.change(textbox, { target: { value: "Keep this draft" } });
  fireEvent.keyDown(textbox, { key: "Enter", ctrlKey: true });
  await flush();
  assert.deepEqual(sent, ["steer"]);
  assert.equal(textbox.value, "Keep this draft");
});

test("automatic folding never scrolls back to an offscreen historical trail", () => {
  let restores = 0;
  const view = render(
    <div data-follow="false">
      <ActivityFeed timeline={completed} mode="detailed" retainDetails />
    </div>,
  );
  const section = view.container.querySelector("details")!;
  const header = section.querySelector("summary")!;
  const viewport = view.container.querySelector<HTMLElement>("[data-follow]")!;
  viewport.getBoundingClientRect = () => ({ top: 0, bottom: 500 }) as DOMRect;
  section.getBoundingClientRect = () => ({ top: -800 }) as DOMRect;
  header.getBoundingClientRect = () => ({ top: -100, bottom: -76 }) as DOMRect;
  section.scrollIntoView = () => {
    restores += 1;
  };
  view.rerender(
    <div data-follow="false">
      <ActivityFeed timeline={completed} mode="detailed" />
    </div>,
  );
  assert.equal(
    restores,
    0,
    "a displaced header above the viewport must not steal the scroll position",
  );
});

test("automatic folds ignore headers covered by the toolbar but restore visible pinned headers", () => {
  let restores = 0;
  const content = (open: boolean) => (
    <div data-follow="false" style={{ "--scroll-area-sticky-top": "52px" } as React.CSSProperties}>
      <ActivityFeed timeline={completed} mode="detailed" retainDetails={open} />
    </div>
  );
  const view = render(content(true));
  const viewport = view.container.querySelector<HTMLElement>("[data-follow]")!;
  const section = view.container.querySelector("details")!;
  const header = section.querySelector("summary")!;
  viewport.getBoundingClientRect = () => ({ top: 0, bottom: 500 }) as DOMRect;
  section.getBoundingClientRect = () => ({ top: -168 }) as DOMRect;
  header.getBoundingClientRect = () => ({ top: -24, bottom: 12 }) as DOMRect;
  section.scrollIntoView = () => {
    restores += 1;
  };
  view.rerender(content(false));
  assert.equal(restores, 0, "the toolbar covers the header's sliver inside the raw viewport");
  view.rerender(content(true));
  header.getBoundingClientRect = () => ({ top: 52, bottom: 88 }) as DOMRect;
  view.rerender(content(false));
  assert.equal(
    restores,
    1,
    "a header visibly pinned below the toolbar still preserves the reader's place",
  );
});

function swappedComposerOverrides(): KeybindingOverridesV1 {
  let overrides = applyKeybindingMutation(undefined, {
    commandId: "composer.submitAlternate",
    binding: "Command+Shift+Return",
  });
  overrides = applyKeybindingMutation(overrides, {
    commandId: "composer.submit",
    binding: "Command+Return",
  });
  overrides = applyKeybindingMutation(overrides, {
    commandId: "composer.newline",
    binding: "Return",
  });
  return overrides;
}

function primaryModifierKey() {
  return detectedKeyboardPlatform() === "darwin" ? { metaKey: true } : { ctrlKey: true };
}

test("swapped composer shortcuts make Enter insert a newline and Cmd/Ctrl+Enter send", async () => {
  const overrides = swappedComposerOverrides();
  installBotTestIpc({
    "settings:get": () => null,
    "app:renderer-ready": () => null,
    "shortcut:get": () => ({ overrides, effective: effectiveBindings(overrides), global: [] }),
  });
  preference("steer");
  render(<Harness />);
  await flush();

  const textbox = screen.getByRole("textbox") as HTMLTextAreaElement;
  fireEvent.change(textbox, { target: { value: "Line 1" } });
  textbox.setSelectionRange(6, 6);
  fireEvent.keyDown(textbox, { key: "Enter", code: "Enter" });
  await flush();
  assert.deepEqual(sent, [], "bare Enter must not send when bound to newline");
  assert.equal(textbox.value, "Line 1\n");

  // IME composition (Chromium keyCode 229) must neither send nor insert a newline.
  fireEvent.keyDown(textbox, { key: "Enter", code: "Enter", keyCode: 229 });
  fireEvent.keyDown(textbox, {
    key: "Enter",
    code: "Enter",
    ...primaryModifierKey(),
    keyCode: 229,
  });
  await flush();
  assert.deepEqual(sent, []);
  assert.equal(textbox.value, "Line 1\n");

  // Primary submit sends in default busy mode (steer).
  fireEvent.keyDown(textbox, { key: "Enter", code: "Enter", ...primaryModifierKey() });
  await flush();
  assert.deepEqual(sent, ["steer"]);

  // Alternate busy send uses the opposite action (queue).
  fireEvent.change(textbox, { target: { value: "Queue this" } });
  fireEvent.keyDown(textbox, {
    key: "Enter",
    code: "Enter",
    ...primaryModifierKey(),
    shiftKey: true,
  });
  await flush();
  assert.deepEqual(sent, ["steer", "queue"]);
});

test("non-Enter newline binding inserts a newline programmatically at the caret", async () => {
  const overrides = applyKeybindingMutation(undefined, {
    commandId: "composer.newline",
    binding: "Alt+J",
  });
  let shortcutsLoaded = false;
  installBotTestIpc({
    "settings:get": () => null,
    "app:renderer-ready": () => null,
    "shortcut:get": () => {
      shortcutsLoaded = true;
      return { overrides, effective: effectiveBindings(overrides), global: [] };
    },
  });
  render(<Harness generating={false} />);
  await flush();
  await flush();
  assert.equal(shortcutsLoaded, true);

  const textbox = screen.getByRole("textbox") as HTMLTextAreaElement;
  fireEvent.change(textbox, { target: { value: "hello world" } });
  textbox.setSelectionRange(5, 5);
  fireEvent.keyDown(textbox, { key: "j", code: "KeyJ", altKey: true });
  await flush();
  assert.equal(textbox.value, "hello\n world");
  assert.deepEqual(sent, []);
});

test("Enter still accepts active slash palette items when Enter is rebound to composer.newline", async () => {
  const overrides = swappedComposerOverrides();
  installBotTestIpc({
    "settings:get": () => null,
    "app:renderer-ready": () => null,
    "shortcut:get": () => ({ overrides, effective: effectiveBindings(overrides), global: [] }),
    "skills:list": () => [],
  });
  let settingsOpened = 0;
  render(
    <QueryClientProvider client={queryClient}>
      <TooltipProvider>
        <CommandSystemProvider>
          <Composer
            ready
            chatId="popover-precedence"
            hasMessages
            isGenerating={false}
            onStop={() => undefined}
            onOpenSettings={() => {
              settingsOpened += 1;
            }}
            onSend={async () => {
              sent.push("send");
            }}
          />
        </CommandSystemProvider>
      </TooltipProvider>
    </QueryClientProvider>,
  );
  await flush();
  await flush();

  const textbox = screen.getByRole("textbox") as HTMLTextAreaElement;
  fireEvent.focus(textbox);
  fireEvent.change(textbox, { target: { value: "/settings", selectionStart: 9, selectionEnd: 9 } });
  textbox.setSelectionRange(9, 9);
  fireEvent.select(textbox);
  await flush();
  fireEvent.keyDown(textbox, { key: "Enter", code: "Enter" });
  await flush();
  assert.equal(settingsOpened, 1, "slash command should execute on Enter");
  assert.deepEqual(sent, [], "Enter in slash palette must not send");
  assert.equal(
    textbox.value.includes("\n"),
    false,
    "Enter in slash palette must not insert a newline",
  );
});
