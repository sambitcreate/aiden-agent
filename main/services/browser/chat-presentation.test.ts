import assert from "node:assert/strict";
import test from "node:test";
import {
  advanceBrowserPresentationIntent,
  canAdmitRestoreSelection,
  findReusableBrowserTab,
  planBrowserTabActivation,
  pruneRememberedBrowserTab,
  resolveBrowserShowChatId,
} from "./chat-presentation.js";
import { sameBrowserPage } from "./core.js";
import { chatBrowserState, type BrowserState } from "../../../renderer/shared/browser.js";

test("an in-flight A -> B restore is rejected after a rapid return to A", () => {
  let currentIntent = advanceBrowserPresentationIntent(undefined, 1, "chat-a");
  currentIntent = advanceBrowserPresentationIntent(currentIntent, 2, "chat-b");

  // B dispatched restore_selection(tabB, previousTabId: tabA, intent: 2), then
  // the user switched back to A before main admitted B's restore.
  currentIntent = advanceBrowserPresentationIntent(currentIntent, 3, "chat-a");

  assert.equal(
    canAdmitRestoreSelection({
      activeTabId: "tab-a",
      previousTabId: "tab-a",
      targetPresentationChatId: "chat-b",
      contextPresentationChatId: "chat-b",
      intent: 2,
      currentIntent,
    }),
    false,
  );
  // A stale restore without an intent token also cannot bypass an active intent fence.
  assert.equal(
    canAdmitRestoreSelection({
      activeTabId: "tab-a",
      previousTabId: "tab-a",
      targetPresentationChatId: "chat-b",
      contextPresentationChatId: "chat-b",
      currentIntent,
    }),
    false,
  );
  // A current restore matching the active intent sequence and chat is admitted.
  assert.equal(
    canAdmitRestoreSelection({
      activeTabId: "tab-b",
      previousTabId: "tab-b",
      targetPresentationChatId: "chat-a",
      contextPresentationChatId: "chat-a",
      intent: 3,
      currentIntent,
    }),
    true,
  );
  // Older intent tokens cannot move the monotonic fence backwards.
  assert.deepEqual(advanceBrowserPresentationIntent(currentIntent, 2, "chat-b"), {
    sequence: 3,
    chatId: "chat-a",
  });
});

test("background chats preserve a visible ownerless foreground guest", () => {
  const foregroundIntent = advanceBrowserPresentationIntent(undefined, 1, "chat-a");
  const ownerlessForeground = {
    id: "shared-1",
    visible: true,
    floating: false,
    presentationChatId: undefined,
    presentedByChatId: "chat-a",
  };

  // Another chat opening its own page in the background keeps the visible ownerless guest intact.
  const backgroundOpen = planBrowserTabActivation({
    target: { id: "tab-b", presentationChatId: "chat-b" },
    previous: ownerlessForeground,
    initiatingChatId: "chat-b",
    foregroundIntent,
    preserveForeground: true,
  });
  assert.equal(backgroundOpen.preserveForeground, true);
  assert.equal(backgroundOpen.hidePrevious, false);
  assert.deepEqual(backgroundOpen.rememberChatSelection, { chatId: "chat-b", tabId: "tab-b" });

  // Even when the visible ownerless page has no chat attribution (e.g. opened outside a chat),
  // a background chat cannot replace it.
  const unattributedOpen = planBrowserTabActivation({
    target: { id: "tab-b", presentationChatId: "chat-b" },
    previous: { id: "shared-1", visible: true, floating: false },
    initiatingChatId: "chat-b",
    preserveForeground: true,
  });
  assert.equal(unattributedOpen.preserveForeground, true);
  assert.equal(unattributedOpen.hidePrevious, false);

  // The chat currently presenting that ownerless guest CAN open and activate its own page.
  const foregroundOpen = planBrowserTabActivation({
    target: { id: "tab-a", presentationChatId: "chat-a" },
    previous: ownerlessForeground,
    initiatingChatId: "chat-a",
    foregroundIntent,
    preserveForeground: true,
  });
  assert.equal(foregroundOpen.preserveForeground, false);
  assert.equal(foregroundOpen.hidePrevious, true);

  // If the foreground chat moves to chat-b while the same ownerless guest stays visible,
  // foregroundIntent takes precedence over the older presentedByChatId.
  const switchedIntent = advanceBrowserPresentationIntent(foregroundIntent, 2, "chat-b");
  const afterSwitch = planBrowserTabActivation({
    target: { id: "tab-b", presentationChatId: "chat-b" },
    previous: ownerlessForeground,
    initiatingChatId: "chat-b",
    foregroundIntent: switchedIntent,
    preserveForeground: true,
  });
  assert.equal(afterSwitch.preserveForeground, false);
  assert.equal(afterSwitch.hidePrevious, true);
});

test("reusing an ownerless page in the background preserves foreground guest and routes reveal to initiating chat", () => {
  const tabs = [
    { id: "tab-a", url: "http://localhost:3000/a", presentationChatId: "chat-a" },
    { id: "shared-docs", url: "http://localhost:3000/docs", presentationChatId: undefined },
    { id: "tab-b", url: "http://localhost:3000/b", presentationChatId: "chat-b" },
  ];

  // Background chat-b matches the shared ownerless page without changing its owner.
  const reused = findReusableBrowserTab(tabs, "http://localhost:3000/docs", "chat-b", sameBrowserPage);
  assert.equal(reused?.id, "shared-docs");
  assert.equal(reused?.presentationChatId, undefined);

  const plan = planBrowserTabActivation({
    target: { id: reused!.id, presentationChatId: reused!.presentationChatId },
    previous: { id: "tab-a", visible: true, floating: false, presentationChatId: "chat-a" },
    initiatingChatId: "chat-b",
    foregroundIntent: { sequence: 1, chatId: "chat-a" },
    preserveForeground: true,
  });
  assert.equal(plan.preserveForeground, true);
  assert.equal(plan.hidePrevious, false);
  assert.deepEqual(plan.rememberChatSelection, { chatId: "chat-b", tabId: "shared-docs" });
  // Show events carry the initiating chat ID so EnvironmentPanel routes Browser to chat-b,
  // not to whichever chat happens to be in the foreground.
  assert.equal(resolveBrowserShowChatId("chat-b", reused?.presentationChatId), "chat-b");

  // Projected chat state restores shared-docs for chat-b while keeping it shared/ownerless
  // and keeping chat-a on tab-a.
  const state = {
    activeTabId: "tab-a",
    selectedTabIdByChat: { "chat-b": "shared-docs" },
    tabs: [
      { id: "tab-a", presentationChatId: "chat-a", selectedInChat: true },
      { id: "shared-docs" },
      { id: "tab-b", presentationChatId: "chat-b", selectedInChat: false },
    ],
  } as unknown as BrowserState;
  assert.equal(chatBrowserState(state, "chat-a").activeTabId, "tab-a");
  assert.equal(chatBrowserState(state, "chat-b").activeTabId, "shared-docs");
  assert.deepEqual(pruneRememberedBrowserTab(state.selectedTabIdByChat, "shared-docs"), undefined);
});
