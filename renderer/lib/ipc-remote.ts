import { invoke, onNotification } from "./ipc-bridge";
import type { RemoteApprovalPrompt } from "./ipc";
import type {
  AidenRemoteBeginPairingResult,
  AidenRemoteConnectionMode,
  AidenRemoteSettingsSnapshot,
} from "../shared/aiden-remote";
import type {
  AskUserQuestionPromptV1,
  AskUserQuestionResponseV1,
} from "../shared/ask-user-question";
import type { SavedChatIntent } from "../shared/chat-intent";
import type { PeerBotSessionMessage, PeerBotSessionSubscription } from "../shared/peer-bot-session";
import type {
  PeerDiscoveryState,
  PeerHostFeedMessage,
  PeerHostFeedSnapshot,
  PeerHostStatus,
  PeerHostView,
  PeerOperationOutcome,
  PeerPairingProgress,
  PeerPairingResult,
  PeerRunFrameMessage,
  PeerRunSubscription,
  PeerRunTarget,
} from "../shared/peer-host";
import type { PeerOperation } from "../shared/peer-operation";
import type { ToolApprovalScope } from "../shared/tool-approval-scope";

export const peerHostsApi = {
  removeRoute: (hostId: string, routeId: string) =>
    invoke<void>("remote:peerRouteRemove", hostId, routeId),
  restoreRoutes: (hostId: string) => invoke<void>("remote:peerRoutesRestore", hostId),
  pendingIntents: (hostId: string, chatId: string) =>
    invoke<SavedChatIntent[]>("remote:peerIntentsList", hostId, chatId),
  saveIntent: (intent: SavedChatIntent) => invoke<void>("remote:peerIntentsPut", intent),
  removeIntent: (hostId: string, chatId: string, key: string) =>
    invoke<void>("remote:peerIntentsRemove", hostId, chatId, key),
  list: () => invoke<PeerHostView[]>("remote:peersList"),
  pair: (payload: string) => invoke<PeerHostView>("remote:peersPair", payload),
  setEnabled: (id: string, enabled: boolean) => invoke<void>("remote:peersSetEnabled", id, enabled),
  remove: (id: string) => invoke<void>("remote:peersRemove", id),
  /**
   * Retries a host now: one backing off, or one blocked by a version
   * mismatch. A connected host is left alone; an auth or identity block
   * clears only by re-pairing.
   */
  reconnect: (id: string) => invoke<void>("remote:peerReconnect", id),
  operation: (hostId: string, operation: PeerOperation) =>
    invoke<unknown>("remote:peerOperation", hostId, operation),
  onChanged: (handler: () => void) => onNotification("remote:peers-changed", handler),
  /** Like `operation`, but failures come back as typed outcomes instead of throwing. */
  call: (hostId: string, operation: PeerOperation, admission?: { savedIntent: boolean }) =>
    invoke<PeerOperationOutcome>("remote:peerCall", hostId, operation, admission),
  statuses: () => invoke<PeerHostStatus[]>("remote:peerHostStatuses"),
  /** Last-known rows; null when the host is disabled or unknown. */
  feed: (hostId: string) => invoke<PeerHostFeedSnapshot | null>("remote:peerHostFeed", hostId),
  runSubscribe: (hostId: string, target: PeerRunTarget, afterSequence = 0) =>
    invoke<PeerRunSubscription>("remote:peerRunSubscribe", hostId, target, afterSequence),
  runUnsubscribe: (subscriptionId: string) =>
    invoke<boolean>("remote:peerRunUnsubscribe", subscriptionId),
  /** Follow a host Bot's durable conversation; frames arrive on `onBotSession`. */
  botSessionSubscribe: (hostId: string, botId: string) =>
    invoke<PeerBotSessionSubscription>("remote:peerBotSessionSubscribe", hostId, botId),
  botSessionUnsubscribe: (subscriptionId: string) =>
    invoke<boolean>("remote:peerBotSessionUnsubscribe", subscriptionId),
  onBotSession: (handler: (message: PeerBotSessionMessage) => void) =>
    onNotification<PeerBotSessionMessage>("remote:peer-bot-session", handler),
  onHostFeed: (handler: (message: PeerHostFeedMessage) => void) =>
    onNotification<PeerHostFeedMessage>("remote:host-feed", handler),
  onRunFrame: (handler: (message: PeerRunFrameMessage) => void) =>
    onNotification<PeerRunFrameMessage>("remote:peer-run-frame", handler),
  onHostState: (handler: (status: PeerHostStatus) => void) =>
    onNotification<PeerHostStatus>("remote:peer-host-state", handler),
  rename: (id: string, name: string) => invoke<PeerHostView>("remote:peersRename", id, name),
  /** Search for other desktops while the Add device sheet is open. */
  discoveryStart: () => invoke<PeerDiscoveryState>("remote:peerDiscoveryStart"),
  discoveryRefresh: () => invoke<PeerDiscoveryState>("remote:peerDiscoveryRefresh"),
  discoveryStop: () => invoke<void>("remote:peerDiscoveryStop"),
  onDiscovery: (handler: (state: PeerDiscoveryState) => void) =>
    onNotification<PeerDiscoveryState>("remote:peer-discovery", handler),
  pairRequest: (attemptId: string, deviceId: string, replaceHostId?: string) =>
    invoke<PeerPairingResult>("remote:peerPairRequest", attemptId, deviceId, replaceHostId),
  pairSetupCode: (
    attemptId: string,
    input: { deviceId: string; code: string } | { address: string; code: string },
    replaceHostId?: string,
  ) => invoke<PeerPairingResult>("remote:peerPairSetupCode", attemptId, input, replaceHostId),
  pairLink: (attemptId: string, link: string, replaceHostId?: string) =>
    invoke<PeerPairingResult>("remote:peerPairLink", attemptId, link, replaceHostId),
  pairCancel: (attemptId: string) => invoke<boolean>("remote:peerPairCancel", attemptId),
  onPairingProgress: (handler: (progress: PeerPairingProgress) => void) =>
    onNotification<PeerPairingProgress>("remote:peer-pairing-progress", handler),
};

export const aidenRemoteApi = {
  setupPairing: (
    transport: "lan" | "tailscale",
    expected: {
      instanceId: string;
      enabled: boolean;
      connectionMode: AidenRemoteConnectionMode;
    },
  ) => invoke<AidenRemoteBeginPairingResult>("remote:setupPairing", transport, expected),
  get: () => invoke<AidenRemoteSettingsSnapshot>("remote:get"),
  setEnabled: (enabled: boolean) =>
    invoke<AidenRemoteSettingsSnapshot>("remote:setEnabled", enabled),
  setConnectionMode: (mode: AidenRemoteConnectionMode) =>
    invoke<AidenRemoteSettingsSnapshot>("remote:setConnectionMode", mode),
  setDisplayName: (displayName: string) =>
    invoke<AidenRemoteSettingsSnapshot>("remote:setDisplayName", displayName),
  moveToAvailablePort: () => invoke<AidenRemoteSettingsSnapshot>("remote:moveToAvailablePort"),
  connectTailscale: () => invoke<AidenRemoteSettingsSnapshot>("remote:tailscaleConnect"),
  disconnectTailscale: () => invoke<AidenRemoteSettingsSnapshot>("remote:tailscaleDisconnect"),
  reconcileTailscale: () => invoke<AidenRemoteSettingsSnapshot>("remote:tailscaleReconcile"),
  reviewTailscaleTakeover: () =>
    invoke<import("../shared/aiden-remote").AidenRemoteTailscaleTakeoverReviewView>(
      "remote:tailscaleReviewTakeover",
    ),
  takeOverTailscale: (token: string) =>
    invoke<AidenRemoteSettingsSnapshot>("remote:tailscaleTakeOver", token),
  beginPairing: (transport: "lan" | "tailscale") =>
    invoke<AidenRemoteBeginPairingResult>("remote:beginPairing", transport),
  closePairing: (pairingSessionId: string) =>
    invoke<{ closed: boolean }>("remote:closePairing", pairingSessionId),
  revokeDevice: (deviceId: string) =>
    invoke<AidenRemoteSettingsSnapshot>("remote:revokeDevice", deviceId),
  addApprovedRoot: () => invoke<AidenRemoteSettingsSnapshot>("remote:addApprovedRoot"),
  removeApprovedRoot: (rootId: string) =>
    invoke<AidenRemoteSettingsSnapshot>("remote:removeApprovedRoot", rootId),
  /**
   * Whether the Remote Access runtime module is loaded in main. Always
   * registered and cheap: surfaces that are always mounted check it before
   * Remote reads so a cold launch never loads Remote Access just to learn
   * there is nothing pending.
   */
  runtimeLoaded: () => invoke<boolean>("remote:runtimeLoaded"),
  pendingApproval: (chatId: string) =>
    invoke<RemoteApprovalPrompt | null>("remote:getPendingApproval", chatId),
  pendingQuestion: (chatId: string) =>
    invoke<(AskUserQuestionPromptV1 & { source: "remote" }) | null>(
      "remote:getPendingQuestion",
      chatId,
    ),
  respondQuestion: (chatId: string, promptId: string, response: AskUserQuestionResponseV1) =>
    invoke<{ status: "answered" | "elsewhere" }>(
      "remote:respondQuestionFromHost",
      chatId,
      promptId,
      response,
    ),
  respondApproval: (
    chatId: string,
    approvalId: string,
    decision: "allow" | "deny",
    scope?: ToolApprovalScope,
  ) =>
    scope && scope !== "once"
      ? invoke<{ resolved: true }>(
          "remote:respondApprovalFromHost",
          chatId,
          approvalId,
          decision,
          scope,
        )
      : invoke<{ resolved: true }>("remote:respondApprovalFromHost", chatId, approvalId, decision),
  onChanged: (handler: () => void) => onNotification("remote:changed", handler),
  onApprovalChanged: (handler: (payload: { chatId: string }) => void) =>
    onNotification("remote:approval-changed", handler),
  setAcceptPairingRequests: (accept: boolean) =>
    invoke<AidenRemoteSettingsSnapshot>("remote:setAcceptPairingRequests", accept),
  listPairingRequests: () =>
    invoke<import("../shared/aiden-remote").AidenRemotePairingRequestPrompt[]>(
      "remote:listPairingRequests",
    ),
  respondPairingRequest: (requestId: string, decision: "allow" | "deny") =>
    invoke<import("../shared/aiden-remote").AidenRemotePairingRequestDecisionView>(
      "remote:respondPairingRequest",
      requestId,
      decision,
    ),
  onPairingRequestsChanged: (handler: () => void) =>
    onNotification("remote:pairing-requests-changed", handler),
};
