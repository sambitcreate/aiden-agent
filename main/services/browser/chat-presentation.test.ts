import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import test from "node:test";
import {
  advanceBrowserPresentationIntent,
  BROWSER_POPUP_WINDOW_TITLE,
  canAdmitRestoreSelection,
  keepBrowserPopupWindowTitle,
  findReusableBrowserTab,
  planBrowserTabActivation,
  pruneRememberedBrowserTab,
  resolveBrowserPopupPresentation,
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
  const reused = findReusableBrowserTab(
    tabs,
    "http://localhost:3000/docs",
    "chat-b",
    sameBrowserPage,
  );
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

test("newer foreground intent overrides A-owned visible tab until B restores", () => {
  type SimulatedTab = {
    id: string;
    url: string;
    presentationChatId?: string;
    presentedByChatId?: string;
    visible: boolean;
    floating: boolean;
  };
  const tabs: SimulatedTab[] = [
    {
      id: "tab-a1",
      url: "http://localhost:3000/a1",
      presentationChatId: "chat-a",
      presentedByChatId: "chat-a",
      visible: true,
      floating: false,
    },
    {
      id: "tab-a2",
      url: "http://localhost:3000/a2",
      presentationChatId: "chat-a",
      visible: false,
      floating: false,
    },
    {
      id: "tab-a3",
      url: "http://localhost:3000/a3",
      presentationChatId: "chat-a",
      visible: false,
      floating: false,
    },
    {
      id: "tab-b",
      url: "http://localhost:3000/b",
      presentationChatId: "chat-b",
      visible: false,
      floating: false,
    },
  ];
  let activeTabId: string | null = "tab-a1";
  const selectedTabIdByChat: Record<string, string> = { "chat-a": "tab-a1", "chat-b": "tab-b" };
  let foregroundIntent = advanceBrowserPresentationIntent(undefined, 1, "chat-a");

  const applyActivation = (
    targetId: string,
    preserveForeground: boolean,
    initiatingChatId?: string,
  ) => {
    const target = tabs.find((entry) => entry.id === targetId)!;
    const previous = activeTabId ? tabs.find((entry) => entry.id === activeTabId) : undefined;
    const plan = planBrowserTabActivation({
      target: { id: target.id, presentationChatId: target.presentationChatId },
      previous: previous
        ? {
            id: previous.id,
            visible: previous.visible,
            floating: previous.floating,
            presentationChatId: previous.presentationChatId,
            presentedByChatId: previous.presentedByChatId,
          }
        : undefined,
      initiatingChatId,
      foregroundIntent,
      preserveForeground,
    });
    if (plan.rememberChatSelection) {
      selectedTabIdByChat[plan.rememberChatSelection.chatId] = plan.rememberChatSelection.tabId;
    }
    if (!plan.preserveForeground) {
      if (previous && previous.id !== target.id && plan.hidePrevious) {
        previous.visible = false;
        previous.presentedByChatId = undefined;
      }
      activeTabId = target.id;
    }
    return plan;
  };

  // User switches to chat-b: its newer foreground intent lands while chat-a's owned tab
  // is still visible and B's restore_selection(tab-b, previousTabId: tab-a1, intent: 2) is pending.
  foregroundIntent = advanceBrowserPresentationIntent(foregroundIntent, 2, "chat-b");

  // Background chat-a selects another A-owned tab (service.ts `select` path).
  const selectPlan = applyActivation("tab-a2", true, "chat-a");
  assert.equal(selectPlan.preserveForeground, true);
  assert.equal(selectPlan.hidePrevious, false);
  assert.equal(activeTabId, "tab-a1");
  assert.equal(tabs[0].visible, true);
  assert.equal(selectedTabIdByChat["chat-a"], "tab-a2");

  // Background chat-a also reuses another A-owned tab via `open_link`.
  const reused = findReusableBrowserTab(
    tabs,
    "http://localhost:3000/a3",
    "chat-a",
    sameBrowserPage,
  );
  assert.equal(reused?.id, "tab-a3");
  const openLinkPlan = applyActivation(reused!.id, true, "chat-a");
  assert.equal(openLinkPlan.preserveForeground, true);
  assert.equal(openLinkPlan.hidePrevious, false);
  assert.equal(activeTabId, "tab-a1");
  assert.equal(tabs[0].visible, true);
  assert.equal(selectedTabIdByChat["chat-a"], "tab-a3");
  assert.equal(resolveBrowserShowChatId("chat-a", reused?.presentationChatId), "chat-a");

  // Even if tab-a1 is already hidden during handoff while B's restore is still pending,
  // background chat-a cannot advance activeTabId and invalidate B's pending restore.
  tabs[0].visible = false;
  const hiddenHandoffPlan = applyActivation("tab-a2", true, "chat-a");
  assert.equal(hiddenHandoffPlan.preserveForeground, true);
  assert.equal(activeTabId, "tab-a1");
  tabs[0].visible = true;

  // B's pending restore now lands: activeTabId is still tab-a1, so it is admitted and replaces tab-a1.
  assert.equal(
    canAdmitRestoreSelection({
      activeTabId,
      previousTabId: "tab-a1",
      targetPresentationChatId: "chat-b",
      contextPresentationChatId: "chat-b",
      intent: 2,
      currentIntent: foregroundIntent,
    }),
    true,
  );
  const restorePlan = applyActivation("tab-b", false, "chat-b");
  assert.equal(restorePlan.preserveForeground, false);
  assert.equal(restorePlan.hidePrevious, true);
  assert.equal(restorePlan.transferFloating, false);
  assert.equal(activeTabId, "tab-b");
  assert.equal(tabs[0].visible, false);

  // If A's visible tab was floating, foreground B taking over does not inherit A's floating state.
  const floatingTakeover = planBrowserTabActivation({
    target: { id: "tab-b", presentationChatId: "chat-b" },
    previous: {
      id: "tab-a1",
      visible: true,
      floating: true,
      presentationChatId: "chat-a",
      presentedByChatId: "chat-a",
    },
    initiatingChatId: "chat-b",
    foregroundIntent,
    preserveForeground: true,
  });
  assert.equal(floatingTakeover.preserveForeground, false);
  assert.equal(floatingTakeover.transferFloating, false);
  assert.equal(floatingTakeover.hidePrevious, true);
});

test("no-chat foreground intent overrides stale ownership and presentation attribution", () => {
  const initialIntent = advanceBrowserPresentationIntent(undefined, 1, "chat-a");
  const noChatIntent = advanceBrowserPresentationIntent(initialIntent, 2, undefined);
  assert.deepEqual(noChatIntent, { sequence: 2, chatId: undefined });

  // While A's owned tab remains visible under a newer no-chat foreground intent (e.g. draft),
  // background chat-a selecting or reusing another A-owned tab preserves the foreground.
  const ownedPrevious = {
    id: "tab-a1",
    visible: true,
    floating: false,
    presentationChatId: "chat-a",
    presentedByChatId: "chat-a",
  };
  const backgroundSelect = planBrowserTabActivation({
    target: { id: "tab-a2", presentationChatId: "chat-a" },
    previous: ownedPrevious,
    initiatingChatId: "chat-a",
    foregroundIntent: noChatIntent,
    preserveForeground: true,
  });
  assert.equal(backgroundSelect.preserveForeground, true);
  assert.equal(backgroundSelect.hidePrevious, false);
  assert.deepEqual(backgroundSelect.rememberChatSelection, { chatId: "chat-a", tabId: "tab-a2" });

  // Same when the visible tab is ownerless with stale presentedByChatId from chat-a.
  const ownerlessPrevious = {
    id: "shared-1",
    visible: true,
    floating: false,
    presentationChatId: undefined,
    presentedByChatId: "chat-a",
  };
  const backgroundOverOwnerless = planBrowserTabActivation({
    target: { id: "tab-a2", presentationChatId: "chat-a" },
    previous: ownerlessPrevious,
    initiatingChatId: "chat-a",
    foregroundIntent: noChatIntent,
    preserveForeground: true,
  });
  assert.equal(backgroundOverOwnerless.preserveForeground, true);
  assert.equal(backgroundOverOwnerless.hidePrevious, false);

  // An ownerless foreground activation from the no-chat state itself is allowed through
  // without attributing the selection to the previous chat.
  const noChatOpen = planBrowserTabActivation({
    target: { id: "shared-2", presentationChatId: undefined },
    previous: ownedPrevious,
    initiatingChatId: undefined,
    foregroundIntent: noChatIntent,
    preserveForeground: true,
  });
  assert.equal(noChatOpen.preserveForeground, false);
  assert.equal(noChatOpen.hidePrevious, true);
  assert.equal(noChatOpen.rememberChatSelection, undefined);
});

test("ownerless foreground open updates the foreground chat's remembered tab without reverting to an earlier page", () => {
  const foregroundIntent = advanceBrowserPresentationIntent(undefined, 1, "chat-a");
  const selectedTabIdByChat: Record<string, string> = {
    "chat-a": "shared-html",
    "chat-b": "tab-b",
  };

  // A foreground chat has already remembered an ownerless HTML preview (e.g. via open_link),
  // and now an ownerless open_file (preview.pdf) runs without an initiatingChatId.
  const openPdfPlan = planBrowserTabActivation({
    target: { id: "shared-pdf", presentationChatId: undefined },
    previous: {
      id: "shared-html",
      visible: true,
      floating: false,
      presentationChatId: undefined,
      presentedByChatId: "chat-a",
    },
    initiatingChatId: undefined,
    foregroundIntent,
    preserveForeground: true,
  });
  assert.equal(openPdfPlan.preserveForeground, false);
  assert.equal(openPdfPlan.hidePrevious, true);
  assert.deepEqual(openPdfPlan.rememberChatSelection, {
    chatId: "chat-a",
    tabId: "shared-pdf",
  });

  if (openPdfPlan.rememberChatSelection) {
    selectedTabIdByChat[openPdfPlan.rememberChatSelection.chatId] =
      openPdfPlan.rememberChatSelection.tabId;
  }

  // Projected chat state for chat-a now stays on shared-pdf (so BrowserPanel does not
  // fire restore_selection back to shared-html), while chat-b retains tab-b and
  // shared-pdf stays ownerless.
  const state = {
    activeTabId: "shared-pdf",
    selectedTabIdByChat,
    tabs: [
      { id: "shared-html" },
      { id: "shared-pdf" },
      { id: "tab-b", presentationChatId: "chat-b", selectedInChat: true },
    ],
  } as unknown as BrowserState;
  assert.equal(chatBrowserState(state, "chat-a").activeTabId, "shared-pdf");
  assert.equal(chatBrowserState(state, "chat-b").activeTabId, "tab-b");
});

test("ownerless popup from A's still-presented shared tab preserves B's pending foreground handoff", () => {
  type SimulatedTab = {
    id: string;
    presentationChatId?: string;
    presentedByChatId?: string;
    visible: boolean;
    floating: boolean;
  };
  const tabs: SimulatedTab[] = [
    {
      id: "shared-a",
      presentationChatId: undefined,
      presentedByChatId: "chat-a",
      visible: true,
      floating: false,
    },
    {
      id: "tab-b",
      presentationChatId: "chat-b",
      visible: false,
      floating: false,
    },
  ];
  let activeTabId: string | null = "shared-a";
  const selectedTabIdByChat: Record<string, string> = {
    "chat-a": "shared-a",
    "chat-b": "tab-b",
  };
  let foregroundIntent = advanceBrowserPresentationIntent(undefined, 1, "chat-a");

  // User switches A -> B: B's foreground intent lands while A's ownerless tab
  // is still visible and B's restore_selection(tab-b, previousTabId: shared-a, intent: 2) is pending.
  foregroundIntent = advanceBrowserPresentationIntent(foregroundIntent, 2, "chat-b");

  // A's still-presented ownerless tab spawns a popup before B's restore is admitted.
  const sourceTab = tabs[0];
  const popupPresentation = resolveBrowserPopupPresentation({
    presentationChatId: sourceTab.presentationChatId,
    presentedByChatId: sourceTab.presentedByChatId,
  });
  assert.equal(popupPresentation.presentationChatId, undefined);
  assert.equal(popupPresentation.initiatingChatId, "chat-a");
  assert.equal(popupPresentation.explicitInitiator, true);

  const popupTab: SimulatedTab = {
    id: "shared-popup",
    presentationChatId: popupPresentation.presentationChatId,
    visible: false,
    floating: false,
  };
  tabs.push(popupTab);

  const previous = tabs.find((entry) => entry.id === activeTabId)!;
  const popupPlan = planBrowserTabActivation({
    target: { id: popupTab.id, presentationChatId: popupTab.presentationChatId },
    previous: {
      id: previous.id,
      visible: previous.visible,
      floating: previous.floating,
      presentationChatId: previous.presentationChatId,
      presentedByChatId: previous.presentedByChatId,
    },
    initiatingChatId: popupPresentation.initiatingChatId,
    explicitInitiator: popupPresentation.explicitInitiator,
    foregroundIntent,
    preserveForeground: true,
  });

  // Popup stays ownerless, is remembered under chat-a (not chat-b), and leaves
  // activeTabId and the visible guest untouched until chat-b restores.
  assert.equal(popupTab.presentationChatId, undefined);
  assert.equal(popupPlan.preserveForeground, true);
  assert.equal(popupPlan.hidePrevious, false);
  assert.deepEqual(popupPlan.rememberChatSelection, { chatId: "chat-a", tabId: "shared-popup" });
  assert.equal(
    resolveBrowserShowChatId(
      popupPresentation.initiatingChatId,
      popupPresentation.presentationChatId,
    ),
    "chat-a",
  );

  if (popupPlan.rememberChatSelection) {
    selectedTabIdByChat[popupPlan.rememberChatSelection.chatId] =
      popupPlan.rememberChatSelection.tabId;
  }
  assert.equal(activeTabId, "shared-a");
  assert.equal(sourceTab.visible, true);
  assert.equal(selectedTabIdByChat["chat-b"], "tab-b");
  assert.equal(selectedTabIdByChat["chat-a"], "shared-popup");

  // Chat B's pending restore_selection now arrives: activeTabId still matches previousTabId,
  // so B's restore is admitted and B lands on tab-b instead of A's popup.
  assert.equal(
    canAdmitRestoreSelection({
      activeTabId,
      previousTabId: "shared-a",
      targetPresentationChatId: "chat-b",
      contextPresentationChatId: "chat-b",
      intent: 2,
      currentIntent: foregroundIntent,
    }),
    true,
  );
  const restorePlan = planBrowserTabActivation({
    target: { id: "tab-b", presentationChatId: "chat-b" },
    previous: {
      id: sourceTab.id,
      visible: sourceTab.visible,
      floating: sourceTab.floating,
      presentationChatId: sourceTab.presentationChatId,
      presentedByChatId: sourceTab.presentedByChatId,
    },
    initiatingChatId: "chat-b",
    foregroundIntent,
    preserveForeground: false,
  });
  assert.equal(restorePlan.preserveForeground, false);
  assert.equal(restorePlan.hidePrevious, true);
  sourceTab.visible = false;
  sourceTab.presentedByChatId = undefined;
  activeTabId = "tab-b";

  const state = {
    activeTabId,
    selectedTabIdByChat,
    tabs: [
      { id: "shared-a" },
      { id: "tab-b", presentationChatId: "chat-b", selectedInChat: true },
      { id: "shared-popup" },
    ],
  } as unknown as BrowserState;
  assert.equal(chatBrowserState(state, "chat-b").activeTabId, "tab-b");
  assert.equal(chatBrowserState(state, "chat-a").activeTabId, "shared-popup");
});

test("ownerless popup activates in foreground when its presenting chat is still foreground, and preserves B when opened from an unattributed page", () => {
  // While chat-a is still the foreground chat, a popup from chat-a's visible ownerless tab
  // activates in foreground, remains ownerless, and updates chat-a's remembered tab.
  const chatAIntent = advanceBrowserPresentationIntent(undefined, 1, "chat-a");
  const foregroundPopupPresentation = resolveBrowserPopupPresentation({
    presentationChatId: undefined,
    presentedByChatId: "chat-a",
  });
  const foregroundPopupPlan = planBrowserTabActivation({
    target: {
      id: "shared-popup-a",
      presentationChatId: foregroundPopupPresentation.presentationChatId,
    },
    previous: {
      id: "shared-a",
      visible: true,
      floating: false,
      presentationChatId: undefined,
      presentedByChatId: "chat-a",
    },
    initiatingChatId: foregroundPopupPresentation.initiatingChatId,
    explicitInitiator: foregroundPopupPresentation.explicitInitiator,
    foregroundIntent: chatAIntent,
    preserveForeground: true,
  });
  assert.equal(foregroundPopupPresentation.presentationChatId, undefined);
  assert.equal(foregroundPopupPlan.preserveForeground, false);
  assert.equal(foregroundPopupPlan.hidePrevious, true);
  assert.deepEqual(foregroundPopupPlan.rememberChatSelection, {
    chatId: "chat-a",
    tabId: "shared-popup-a",
  });

  // If a no-chat or hidden ownerless tab spawns a popup after chat-b's foreground intent lands,
  // the explicit source identity prevents adopting chat-b or breaking chat-b's pending restore.
  const chatBIntent = advanceBrowserPresentationIntent(chatAIntent, 2, "chat-b");
  const unattributedPopupPresentation = resolveBrowserPopupPresentation({
    presentationChatId: undefined,
    presentedByChatId: undefined,
  });
  const unattributedPopupPlan = planBrowserTabActivation({
    target: {
      id: "shared-popup-unattributed",
      presentationChatId: unattributedPopupPresentation.presentationChatId,
    },
    previous: {
      id: "shared-draft",
      visible: true,
      floating: false,
      presentationChatId: undefined,
      presentedByChatId: undefined,
    },
    initiatingChatId: unattributedPopupPresentation.initiatingChatId,
    explicitInitiator: unattributedPopupPresentation.explicitInitiator,
    foregroundIntent: chatBIntent,
    preserveForeground: true,
  });
  assert.equal(unattributedPopupPlan.preserveForeground, true);
  assert.equal(unattributedPopupPlan.hidePrevious, false);
  assert.equal(unattributedPopupPlan.rememberChatSelection, undefined);
});

test("a popup's document title never replaces its fixed native title", () => {
  // Mirrors Electron: the window takes the page title unless the event is prevented.
  class FakePopupWindow extends EventEmitter {
    title = BROWSER_POPUP_WINDOW_TITLE;
    pageTitleUpdated(pageTitle: string): void {
      let prevented = false;
      this.emit("page-title-updated", { preventDefault: () => (prevented = true) }, pageTitle);
      if (!prevented) this.title = pageTitle;
    }
  }
  const unpinned = new FakePopupWindow();
  unpinned.pageTitleUpdated("Sign in - Provider");
  assert.equal(unpinned.title, "Sign in - Provider");

  const popup = new FakePopupWindow();
  keepBrowserPopupWindowTitle(popup);
  popup.pageTitleUpdated("Sign in - Provider");
  popup.pageTitleUpdated("Consent");
  assert.equal(popup.title, "Aiden Browser Popup");
});
