export interface BrowserPresentationIntent {
  sequence: number;
  chatId?: string;
}

export interface BrowserTabActivationPlan {
  /** Remembered chat selection to persist without changing a shared page's owner. */
  rememberChatSelection?: { chatId: string; tabId: string };
  /** Keep the visible foreground guest and activeTabId untouched. */
  preserveForeground: boolean;
  /** Transfer floating presentation from the previous tab to the target tab. */
  transferFloating: boolean;
  /** Hide the previously visible guest before activating the target tab. */
  hidePrevious: boolean;
}

export function validBrowserPresentationIntent(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value > 0;
}

export function advanceBrowserPresentationIntent(
  current: BrowserPresentationIntent | undefined,
  intent: unknown,
  chatId: string | undefined,
): BrowserPresentationIntent | undefined {
  if (!validBrowserPresentationIntent(intent)) return current;
  if (!current || intent > current.sequence) return { sequence: intent, chatId };
  return current;
}

/**
 * Admit a returning chat's deferred selection restore only when the workspace's
 * active page has not moved and no newer foreground presentation intent has
 * superseded it (including an A -> B -> A cycle that landed back on A).
 */
export function canAdmitRestoreSelection(params: {
  activeTabId: string | null;
  previousTabId: string | null;
  targetPresentationChatId?: string;
  contextPresentationChatId?: string;
  intent?: unknown;
  currentIntent?: BrowserPresentationIntent;
}): boolean {
  if (params.activeTabId !== params.previousTabId) return false;
  if (
    params.targetPresentationChatId &&
    params.targetPresentationChatId !== params.contextPresentationChatId
  ) {
    return false;
  }
  if (params.intent !== undefined && !validBrowserPresentationIntent(params.intent)) {
    return false;
  }
  if (params.currentIntent) {
    if (params.intent === undefined || params.intent < params.currentIntent.sequence) {
      return false;
    }
    if (params.currentIntent.chatId !== params.contextPresentationChatId) {
      return false;
    }
  }
  return true;
}

/**
 * Decide how activating a target page affects per-chat selection and any
 * currently visible native guest. Once a foreground presentation intent exists,
 * its chat identity (including the no-chat state) is authoritative over stale
 * ownership or presentation attribution on the currently active tab. Preserves
 * the foreground guest and activeTabId whenever a different chat opens,
 * selects, or reuses a page in the background.
 */
export function planBrowserTabActivation(params: {
  target: { id: string; presentationChatId?: string };
  previous?: {
    id: string;
    visible: boolean;
    floating: boolean;
    presentationChatId?: string;
    presentedByChatId?: string;
  };
  initiatingChatId?: string;
  /**
   * True when the activation originates from an existing page whose current
   * presentation identity is known (including the no-chat state, `undefined`).
   * Unlike an unattributed workspace open (e.g. `open_file`), a page-originated
   * activation must not adopt a newer foreground chat.
   */
  explicitInitiator?: boolean;
  foregroundIntent?: BrowserPresentationIntent;
  preserveForeground: boolean;
}): BrowserTabActivationPlan {
  const chatId = params.initiatingChatId ?? params.target.presentationChatId;
  const hasInitiator = Boolean(chatId) || Boolean(params.explicitInitiator);
  const previous = params.previous;
  const foregroundChatId = params.foregroundIntent
    ? params.foregroundIntent.chatId
    : (previous?.presentationChatId ?? previous?.presentedByChatId);
  // An unattributed ownerless foreground open (e.g. open_file) takes over the
  // visible workspace page; align the foreground chat's remembered selection so
  // BrowserPanel does not immediately restore the previous tab over the newly
  // opened page. Page-originated activations (e.g. popups) carry their source
  // page's presentation identity instead of adopting a different foreground chat.
  const rememberChatId = hasInitiator ? chatId : foregroundChatId;
  const rememberChatSelection = rememberChatId
    ? { chatId: rememberChatId, tabId: params.target.id }
    : undefined;

  if (
    hasInitiator &&
    params.preserveForeground &&
    previous &&
    (previous.visible || Boolean(params.foregroundIntent)) &&
    previous.id !== params.target.id &&
    foregroundChatId !== chatId
  ) {
    return {
      rememberChatSelection,
      preserveForeground: true,
      transferFloating: false,
      hidePrevious: false,
    };
  }

  if (previous && previous.id !== params.target.id) {
    const previousChatId = previous.presentationChatId ?? previous.presentedByChatId;
    const canTransferFloating =
      previous.floating &&
      (!previousChatId || (!hasInitiator && !chatId) || previousChatId === chatId);
    return {
      rememberChatSelection,
      preserveForeground: false,
      transferFloating: canTransferFloating,
      hidePrevious: !canTransferFloating && previous.visible,
    };
  }

  return {
    rememberChatSelection,
    preserveForeground: false,
    transferFloating: false,
    hidePrevious: false,
  };
}

/**
 * Resolve ownership and activation attribution for a popup spawned by an
 * existing page. Preserves ownerless source pages as ownerless while carrying
 * the page's current presentation identity so handoffs to a newer foreground
 * chat are neither interrupted nor misattributed.
 */
export function resolveBrowserPopupPresentation(source: {
  presentationChatId?: string;
  presentedByChatId?: string;
}): {
  presentationChatId?: string;
  initiatingChatId?: string;
  explicitInitiator: true;
} {
  return {
    presentationChatId: source.presentationChatId,
    initiatingChatId: source.presentationChatId ?? source.presentedByChatId,
    explicitInitiator: true,
  };
}

/** Fixed native title of OAuth/feature popups, so compositor window rules keep matching. */
export const BROWSER_POPUP_WINDOW_TITLE = "Aiden Browser Popup";

/**
 * Keeps a popup's native title at `BROWSER_POPUP_WINDOW_TITLE` for its lifetime.
 * Electron copies each document `<title>` to the window unless
 * `page-title-updated` is prevented; the page's own title and content are
 * unaffected.
 */
export function keepBrowserPopupWindowTitle(window: {
  on(event: "page-title-updated", listener: (event: { preventDefault(): void }) => void): unknown;
}): void {
  window.on("page-title-updated", (event) => event.preventDefault());
}

/** Route browser reveal events to the initiating chat even when reusing an ownerless page. */
export function resolveBrowserShowChatId(
  initiatingChatId?: string,
  tabPresentationChatId?: string,
): string | undefined {
  return initiatingChatId ?? tabPresentationChatId;
}

/** Prefer the initiating chat's own page, then a shared ownerless page, without mutating ownership. */
export function findReusableBrowserTab<T extends { url: string; presentationChatId?: string }>(
  tabs: readonly T[],
  url: string,
  initiatingChatId: string | undefined,
  matchesUrl: (candidateUrl: string, targetUrl: string) => boolean,
): T | undefined {
  if (initiatingChatId) {
    const owned = tabs.find(
      (candidate) =>
        candidate.presentationChatId === initiatingChatId && matchesUrl(candidate.url, url),
    );
    if (owned) return owned;
  }
  return tabs.find((candidate) => !candidate.presentationChatId && matchesUrl(candidate.url, url));
}

/** Drop per-chat selection references to a closed tab. */
export function pruneRememberedBrowserTab(
  selectedTabIdByChat: Readonly<Record<string, string>> | undefined,
  closedTabId: string,
): Record<string, string> | undefined {
  if (!selectedTabIdByChat) return undefined;
  let changed = false;
  const next: Record<string, string> = {};
  for (const [chatId, tabId] of Object.entries(selectedTabIdByChat)) {
    if (tabId === closedTabId) changed = true;
    else next[chatId] = tabId;
  }
  if (!changed) return { ...selectedTabIdByChat };
  return Object.keys(next).length ? next : undefined;
}
