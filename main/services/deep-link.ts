import {
  AIDEN_PROTOCOL_SCHEME,
  DEEP_LINK_CHAT_NOT_FOUND_PATH,
  extractDeepLinkCandidateFromArgv,
  formatChatDeepLink,
  isSafeDeepLinkChatId,
  parseChatDeepLink,
  type ParsedChatDeepLink,
} from "../../renderer/shared/deep-link.js";

export {
  AIDEN_PROTOCOL_SCHEME,
  DEEP_LINK_CHAT_NOT_FOUND_PATH,
  extractDeepLinkCandidateFromArgv,
  formatChatDeepLink,
  isSafeDeepLinkChatId,
  parseChatDeepLink,
  type ParsedChatDeepLink,
};

export type DeepLinkIntakeOutcome = "rejected" | "queued" | "dispatched";

export interface DeepLinkCoordinatorDeps {
  listRegularChats: () => Promise<ReadonlyArray<{ id: string }>>;
  navigateToPath: (path: string) => Promise<void>;
  logWarn: (message: string, details?: unknown) => void;
}

export interface DeepLinkCoordinator {
  handleIncomingUrl(rawUrl: unknown): DeepLinkIntakeOutcome;
  handleArgv(argv: readonly string[]): DeepLinkIntakeOutcome | "none";
  markReadyAndFlush(): Promise<void>;
  hasPending(): boolean;
}

function summarizeRejectedUrl(rawUrl: unknown): string {
  if (typeof rawUrl !== "string") return typeof rawUrl;
  return rawUrl.length > 160 ? `${rawUrl.slice(0, 160)}…` : rawUrl;
}

/**
 * Coordinates strict `aiden://chat/<id>` intake across cold-start queueing and
 * warm-launch delivery. Invalid or non-allowlisted URLs are dropped with a
 * warning and zero navigation side effects.
 */
export function createDeepLinkCoordinator(deps: DeepLinkCoordinatorDeps): DeepLinkCoordinator {
  let ready = false;
  let pendingChatId: string | null = null;
  let deliveryChain: Promise<void> = Promise.resolve();

  const dispatchChatId = (chatId: string): Promise<void> => {
    const run = async () => {
      try {
        const regularChats = await deps.listRegularChats();
        const exists = regularChats.some((chat) => chat.id === chatId);
        const targetPath = exists ? `/chat/${chatId}` : DEEP_LINK_CHAT_NOT_FOUND_PATH;
        await deps.navigateToPath(targetPath);
      } catch (error) {
        deps.logWarn("Could not open deep-linked chat.", error);
      }
    };
    deliveryChain = deliveryChain.then(run, run);
    return deliveryChain;
  };

  const handleIncomingUrl = (rawUrl: unknown): DeepLinkIntakeOutcome => {
    const parsed = parseChatDeepLink(rawUrl);
    if (!parsed) {
      deps.logWarn("Rejected invalid deep link URL.", { url: summarizeRejectedUrl(rawUrl) });
      return "rejected";
    }
    if (!ready) {
      pendingChatId = parsed.chatId;
      return "queued";
    }
    void dispatchChatId(parsed.chatId);
    return "dispatched";
  };

  const handleArgv = (argv: readonly string[]): DeepLinkIntakeOutcome | "none" => {
    const candidate = extractDeepLinkCandidateFromArgv(argv);
    if (candidate === null) return "none";
    return handleIncomingUrl(candidate);
  };

  const markReadyAndFlush = async (): Promise<void> => {
    ready = true;
    const chatId = pendingChatId;
    pendingChatId = null;
    if (chatId !== null) {
      await dispatchChatId(chatId);
      return;
    }
    await deliveryChain;
  };

  return {
    handleIncomingUrl,
    handleArgv,
    markReadyAndFlush,
    hasPending: () => pendingChatId !== null,
  };
}
