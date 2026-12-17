import { persistedChatWorkspaceId } from "../../renderer/shared/chat-workspace.js";
import { isUserVisibleChat, type ChatSurfaceInput } from "../../renderer/shared/chat-visibility.js";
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

/** Explicit opt-in so unpackaged/dev and E2E runs can exercise the OS handler without taking it from production. */
export const AIDEN_DEV_DEEP_LINK_PROTOCOL_ENV = "AIDEN_DEV_DEEP_LINK_PROTOCOL";

/** Registers the OS `aiden://` handler only for packaged builds unless a dev/E2E run opts in. */
export function shouldRegisterDeepLinkProtocol(
  isPackaged: boolean,
  environment: NodeJS.ProcessEnv,
): boolean {
  return isPackaged || environment[AIDEN_DEV_DEEP_LINK_PROTOCOL_ENV]?.trim() === "1";
}

export type DeepLinkIntakeOutcome = "rejected" | "queued" | "dispatched";

export interface DeepLinkChatCandidate extends ChatSurfaceInput {
  id: string;
}

export interface DeepLinkCoordinatorDeps {
  listRegularChats: () => Promise<ReadonlyArray<DeepLinkChatCandidate>>;
  listWorkspaces: () => Promise<ReadonlyArray<{ id: string }>>;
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
  const pendingChatIds: string[] = [];
  let deliveryChain: Promise<void> = Promise.resolve();

  const dispatchChatId = (chatId: string): Promise<void> => {
    const run = async () => {
      try {
        const [regularChats, workspaces] = await Promise.all([
          deps.listRegularChats(),
          deps.listWorkspaces(),
        ]);
        const workspaceIds = new Set(workspaces.map((workspace) => workspace.id));
        // Assistant threads and chats from a removed workspace can appear in
        // the unscoped list, but the main chat route must not open them.
        const exists = regularChats.some(
          (chat) =>
            chat.id === chatId &&
            isUserVisibleChat(chat) &&
            workspaceIds.has(persistedChatWorkspaceId(chat.workspaceId)),
        );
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
      pendingChatIds.push(parsed.chatId);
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
    const queuedChatIds = pendingChatIds.splice(0);
    for (const chatId of queuedChatIds) {
      await dispatchChatId(chatId);
    }
    await deliveryChain;
  };

  return {
    handleIncomingUrl,
    handleArgv,
    markReadyAndFlush,
    hasPending: () => pendingChatIds.length > 0,
  };
}
