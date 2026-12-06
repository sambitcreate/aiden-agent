import { invoke, onNotification } from "./ipc-bridge";
import {
  ACP_HARNESS_STATUS_CHANNEL,
  parseAcpHarnessStatus,
  type AcpHarnessStatus,
} from "../shared/acp-harness.js";
import {
  parseAidenMcpApps,
  parseAidenMcpChatProvenance,
  parseAidenMcpIssuedApp,
  parseAidenMcpServerStatus,
  type AidenMcpAccess,
} from "../shared/aiden-mcp";
import type {
  AnalyticsNoticeChoice,
  AnalyticsRegistryView,
  AnalyticsStatusView,
} from "../shared/analytics";
import type {
  AppControlOperation,
  AppControlReceipt,
  AppControlSnapshot,
} from "../shared/app-controls";
import {
  APPROVAL_RULE_CHANNELS,
  type ApprovalRule,
  type ApprovalRuleAddInput,
  type ApprovalRuleChangeInput,
  type ApprovalRulePickerOption,
  type ApprovalRuleRowRef,
  type ApprovalRulesView,
} from "../shared/approval-rules";
import {
  HOOKS_CHANGED_CHANNEL,
  isHooksOverview,
  type HookListing,
  type HookRunRecord,
  type HookSaveRequest,
  type HooksChangedEvent,
  type HooksOverview,
  type HookTestResult,
} from "../shared/hooks-settings";
import { parseSkillCatalog, type SkillCatalogEntry } from "../shared/slash-commands";
import {
  SPENDING_CHANGED_CHANNEL,
  parseSpendingLimitUsd,
  parseSpendingStatusView,
  type SpendingChangedEvent,
  type SpendingStatusView,
} from "../shared/spending";
import type {
  StorageCleanupPreview,
  StorageCleanupRequest,
  StorageCleanupResult,
  StorageReport,
} from "../shared/storage";
import {
  USAGE_LIMITS_CHANGED_CHANNEL,
  parseUsageLimitWaits,
  type UsageLimitWaitView,
  type UsageLimitsChangedEvent,
} from "../shared/usage-limits";
import type { WebFetchRendererSnapshot } from "../shared/web-fetch-settings";
import type {
  WebKeyPoolId,
  WebSearchKeyPoolRendererState,
  WebSearchKeyPoolStrategy,
} from "../shared/web-search-key-pool";
import type {
  BoundedNonSecretProviderConfig,
  ComputerUseStatus,
  FormFillArtifactStatus,
  FormFillSettingsView,
  FoundationModelsConnectionStatus,
  McpLiveStatus,
  McpMacAppStatus,
  McpPendingLaunchApproval,
  McpPresetState,
  McpServer,
  McpServerDependents,
  McpStatus,
  McpToolSummary,
  Profile,
  Skill,
  UsageDateRange,
  UsageSummary,
  WebSearchExistingAuthConsentRequest,
  WebSearchProviderId,
  WebSearchRendererSnapshot,
  WebSearchRouteEntry,
  WebSearchSelection,
} from "./types";

export const appControlsApi = {
  acknowledgeNavigation: (requestId: string, status: "opened" | "blocked") =>
    invoke<boolean>("settings:controls:navigation-ack", requestId, status),
  get: (chatId: string, panelId: string) =>
    invoke<AppControlSnapshot>("settings:controls:get", chatId, panelId),
  apply: (chatId: string, panelId: string, operation: AppControlOperation) =>
    invoke<AppControlReceipt>("settings:controls:apply", chatId, panelId, operation),
  onChanged: (handler: () => void) => onNotification("settings:controls-changed", handler),
};

async function harnessStatus(channel: string, providerId: string): Promise<AcpHarnessStatus> {
  const status = parseAcpHarnessStatus(await invoke<unknown>(channel, providerId));
  if (!status) throw new Error("Aiden returned an invalid runtime status.");
  return status;
}

/** Managed runtimes for agent-backed providers such as Google Antigravity. */
export const harnessApi = {
  status: (providerId: string) => harnessStatus("providers:harness:status", providerId),
  install: (providerId: string) => harnessStatus("providers:harness:install", providerId),
  cancelInstall: (providerId: string) => invoke<void>("providers:harness:cancel", providerId),
  remove: (providerId: string) => harnessStatus("providers:harness:remove", providerId),
  onChanged: (handler: (status: AcpHarnessStatus) => void) =>
    onNotification<unknown>(ACP_HARNESS_STATUS_CHANNEL, (payload) => {
      const status = parseAcpHarnessStatus(payload);
      if (status) handler(status);
    }),
};

/** Replies waiting for a provider usage limit to clear, on this Mac. */
export const usageLimitsApi = {
  list: async () => parseUsageLimitWaits(await invoke<unknown>("usageLimits:list")),
  /** Send the waiting reply's test request now; false when it was tried in the last 30 seconds. */
  retryNow: (ownerKind: UsageLimitWaitView["ownerKind"], ownerId: string) =>
    invoke<boolean>("usageLimits:retryNow", ownerKind, ownerId),
  onChanged: (handler: (waits: UsageLimitWaitView[]) => void) =>
    onNotification<UsageLimitsChangedEvent>(USAGE_LIMITS_CHANGED_CHANNEL, (event) =>
      handler(parseUsageLimitWaits(event?.waits)),
    ),
};

export type BotSpendingLimitChoice =
  | { kind: "default" }
  | { kind: "none" }
  | { kind: "amount"; usd: number };

function parseBotSpendingLimitChoice(value: unknown): BotSpendingLimitChoice {
  const choice = value as { kind?: unknown; usd?: unknown } | null;
  if (choice?.kind === "none") return { kind: "none" };
  const usd = choice?.kind === "amount" ? parseSpendingLimitUsd(choice.usd) : undefined;
  return usd === undefined ? { kind: "default" } : { kind: "amount", usd };
}

function parseAnalyticsStatus(value: unknown): AnalyticsStatusView {
  const status = value as Partial<Record<keyof AnalyticsStatusView, unknown>> | null;
  return {
    enabled: status?.enabled === true,
    envDisabled: status?.envDisabled === true,
    hasKey: status?.hasKey === true,
    noticePending: status?.noticePending === true,
  };
}

/** Usage-data consent (Settings → About, onboarding and the one-time notice). */
export const analyticsApi = {
  status: async () => parseAnalyticsStatus(await invoke<unknown>("analytics:status")),
  setEnabled: async (enabled: boolean) =>
    parseAnalyticsStatus(await invoke<unknown>("analytics:setEnabled", enabled)),
  markNoticeShown: async (choice: AnalyticsNoticeChoice) =>
    parseAnalyticsStatus(await invoke<unknown>("analytics:markNoticeShown", choice)),
  registry: () => invoke<AnalyticsRegistryView>("analytics:registry"),
};

export const spendingApi = {
  status: async (ownerKind: SpendingStatusView["ownerKind"], ownerId: string) =>
    parseSpendingStatusView(await invoke<unknown>("spending:status", ownerKind, ownerId)),
  /** Raise the chat's limit, or the Bot's month, by the limit once more. */
  allowMore: async (notice: SpendingStatusView) =>
    parseSpendingStatusView(
      await invoke<unknown>("spending:allowMore", notice.ownerKind, notice.ownerId, notice),
    ),
  botLimit: async (botId: string) =>
    parseBotSpendingLimitChoice(await invoke<unknown>("spending:botLimit", botId)),
  /** "default" follows Settings, null is no limit, a number is the Bot's own. */
  setBotLimit: async (botId: string, choice: "default" | null | number) =>
    parseBotSpendingLimitChoice(await invoke<unknown>("spending:setBotLimit", botId, choice)),
  /** `ownerId` "*" means every chat or every Bot (the limits in Settings changed). */
  onChanged: (handler: (event: SpendingChangedEvent) => void) =>
    onNotification<SpendingChangedEvent>(SPENDING_CHANGED_CHANNEL, (event) => {
      if (
        (event?.ownerKind === "chat" || event?.ownerKind === "bot") &&
        typeof event.ownerId === "string"
      )
        handler(event);
    }),
};

type HookIpcResult<T> = { ok: true; value: T } | { ok: false; reason: string };

function unwrapHookResult<T>(result: HookIpcResult<T>): T {
  if (!result.ok) throw new Error(result.reason);
  return result.value;
}

export const hooksApi = {
  list: async (): Promise<HooksOverview> => {
    const overview = await invoke<unknown>("hooks:list");
    if (!isHooksOverview(overview)) throw new Error("Aiden could not read your hooks.");
    return overview;
  },
  approveProposal: async (proposalId: string) =>
    unwrapHookResult(
      await invoke<HookIpcResult<HookListing | undefined>>("hooks:approveProposal", proposalId),
    ),
  rejectProposal: (proposalId: string) => invoke<boolean>("hooks:rejectProposal", proposalId),
  save: async (request: HookSaveRequest) =>
    unwrapHookResult(await invoke<HookIpcResult<HookListing | undefined>>("hooks:save", request)),
  /** Approve exactly the digest the owner saw; a hook that changed since is refused. */
  approveDigest: async (hookId: string, digest: string) =>
    unwrapHookResult(
      await invoke<HookIpcResult<HookListing>>("hooks:approveDigest", hookId, digest),
    ),
  setEnabled: (hookId: string, enabled: boolean) =>
    invoke<boolean>("hooks:setEnabled", hookId, enabled),
  delete: async (hookId: string) =>
    unwrapHookResult(await invoke<HookIpcResult<void>>("hooks:delete", hookId)),
  setPaused: (paused: boolean) => invoke<boolean>("hooks:setPaused", paused),
  /**
   * Runs the hook's command against a sample payload. Only from an explicit Test press,
   * and only the version with `digest` (the one on screen); a hook that changed since is refused.
   */
  test: async (hookId: string, digest: string) =>
    unwrapHookResult(await invoke<HookIpcResult<HookTestResult>>("hooks:test", hookId, digest)),
  runLog: (hookId: string) => invoke<HookRunRecord[]>("hooks:runLog", hookId),
  onChanged: (handler: (event: HooksChangedEvent) => void) =>
    onNotification<HooksChangedEvent>(HOOKS_CHANGED_CHANNEL, (event) => {
      if (event && typeof event.reason === "string") handler(event);
    }),
};

/** Settings → Approvals, the rules page. */
export const approvalRulesApi = {
  list: () => invoke<ApprovalRulesView>(APPROVAL_RULE_CHANNELS.list),
  picker: () => invoke<ApprovalRulePickerOption[]>(APPROVAL_RULE_CHANNELS.picker),
  add: (input: ApprovalRuleAddInput) => invoke<ApprovalRule>(APPROVAL_RULE_CHANNELS.add, input),
  change: (input: ApprovalRuleChangeInput) =>
    invoke<{ changed: boolean }>(APPROVAL_RULE_CHANNELS.change, input),
  remove: (ref: ApprovalRuleRowRef) =>
    invoke<{ removed: boolean }>(APPROVAL_RULE_CHANNELS.remove, { ref }),
  refresh: () => invoke<ApprovalRulesView>(APPROVAL_RULE_CHANNELS.refresh),
  setAside: () => invoke<ApprovalRulesView>(APPROVAL_RULE_CHANNELS.setAside),
  onChanged: (handler: () => void) =>
    onNotification(APPROVAL_RULE_CHANNELS.changed, () => handler()),
};

export const computerUseApi = {
  status: (force = false) => invoke<ComputerUseStatus>("computerUse:status", force),
  setEnabled: (enabled: boolean) => invoke<ComputerUseStatus>("computerUse:setEnabled", enabled),
  requestPermissions: () => invoke<ComputerUseStatus>("computerUse:requestPermissions"),
  /** Clear every chat's Computer Use grant and turn off Always allow. */
  resetChatGrants: () => invoke<{ cleared: number }>("computerUse:resetChatGrants"),
};

export const formFillApi = {
  status: () => invoke<FormFillSettingsView>("formFill:status"),
  setEnabled: (enabled: boolean) => invoke<FormFillSettingsView>("formFill:setEnabled", enabled),
  download: () => invoke<FormFillArtifactStatus>("formFill:download"),
  cancel: () => invoke<FormFillArtifactStatus>("formFill:cancel"),
  remove: () => invoke<FormFillArtifactStatus>("formFill:remove"),
  onProgress: (handler: (status: FormFillArtifactStatus) => void) =>
    onNotification<FormFillArtifactStatus>("formFill:progress", handler),
};

export const titleProvidersApi = {
  status: () => invoke<FoundationModelsConnectionStatus | null>("titleProviders:status"),
  refresh: () => invoke<FoundationModelsConnectionStatus | null>("titleProviders:refresh"),
};

export const usageApi = {
  summary: (range: UsageDateRange = "1y") => invoke<UsageSummary>("usage:summary", range),
};

export const profileApi = {
  get: () => invoke<Profile>("profile:get"),
  setName: (name: string) => invoke<Profile>("profile:setName", name),
  shareImage: (dataUrl: string) => invoke<boolean>("profile:shareImage", dataUrl),
};

// ── Skills ────────────────────────────────────────────────────────────
export const skillsApi = {
  list: () => invoke<Skill[]>("skills:list"),
  save: (skill: Skill) => invoke<Skill>("skills:save", skill),
  remove: (id: string) => invoke<void>("skills:remove", id),
  catalog: async (workspaceId: string): Promise<SkillCatalogEntry[]> =>
    parseSkillCatalog(await invoke<unknown>("skills:catalog", workspaceId)),
  /** Every skill a workspace could switch off, with whether it is off there. */
  workspaceChoices: (workspaceId: string) =>
    invoke<import("../../main/services/skill-registry").WorkspaceSkillChoice[]>(
      "skills:workspaceChoices",
      workspaceId,
    ),
};

// ── MCP servers ───────────────────────────────────────────────────────
export const mcpApi = {
  /** Explicit Settings metadata check; never changes a Bot's grants. */
  inspectComposioWatch: () =>
    invoke<
      import("../../main/services/bot-routine-events/connector-watch-composio-probe").ComposioWatchProbePublicResult
    >("mcp:composioWatch:inspect"),
  /** Explicit foreground Calendar read acceptance, separate from metadata inspection. */
  checkComposioCalendarReads: () =>
    invoke<{ message: string }>("mcp:composioWatch:inspect", { calendarRead: true }),
  list: () => invoke<McpServer[]>("mcp:list"),
  /** Built-in provider catalog plus per-preset connection state. */
  presets: () => invoke<McpPresetState[]>("mcp:presets"),
  /** Save (or clear, with an empty string) a preset's API key. Keys never come back. */
  setPresetKey: (serverId: string, key: string) =>
    invoke<{ hasKey: boolean }>("mcp:setPresetKey", serverId, key),
  /** Resolves to the stored record (env/header values replaced by markers). `approveLaunch`: the editor, which shows the command, approves a local server to run. `fromEditor`: an editor save (sign-in and provider consent included), so kept values may follow an address it changed. */
  save: (server: McpServer, options?: { approveLaunch?: boolean; fromEditor?: boolean }) =>
    invoke<McpServer>("mcp:save", server, options),
  /** Local servers not approved to run on this device (added or changed outside Aiden). */
  launchApprovals: () => invoke<McpPendingLaunchApproval[]>("mcp:launchApprovals"),
  approveLaunch: (id: string, fingerprint: string) =>
    invoke<{ approved: true }>("mcp:approveLaunch", id, fingerprint),
  remove: (id: string) => invoke<void>("mcp:remove", id),
  status: (server: McpServer) => invoke<McpStatus>("mcp:status", server),
  /** Browser OAuth sign-in for a remote server. Resolves once tokens are stored. */
  /** `connectionError`: signed in and stored, but the follow-up connection failed for another reason. */
  authorize: (server: McpServer) =>
    invoke<{ authorized: boolean; connectionError?: string }>("mcp:authorize", server),
  /** Stop a sign-in waiting in the browser; frees the loopback port at once. */
  cancelAuthorize: (id: string) => invoke<{ cancelled: boolean }>("mcp:cancelAuthorize", id),
  /** Forget this server's OAuth session and disconnect it. */
  signOut: (id: string) => invoke<{ authorized: false }>("mcp:signOut", id),
  /** Connect to an unsaved draft without persisting it. `apiKey` is a pasted, unsaved preset key. */
  testDraft: (server: McpServer, apiKey?: string) =>
    invoke<McpStatus>("mcp:testDraft", server, apiKey),
  /** Schedules and Bots that rely on this server. */
  dependents: (id: string) => invoke<McpServerDependents>("mcp:dependents", id),
  /** Current per-server live status; changes arrive on `mcp:statusChanged`. */
  liveStatus: () => invoke<McpLiveStatus[]>("mcp:liveStatus"),
  /** The server's tools from its last discovery (never connects); null when none yet. */
  toolList: (id: string) => invoke<McpToolSummary[] | null>("mcp:toolList", id),
  /** Whether a Mac app connector's app (iMCP) is installed and open. Read-only. */
  macAppStatus: (presetId: string) => invoke<McpMacAppStatus>("mcp:macAppStatus", presetId),
  /** Open a Mac app connector's installed app. Only when the person chooses Open. */
  openMacApp: (presetId: string) => invoke<{ opened: true }>("mcp:openMacApp", presetId),
  onStatusChanged: (handler: (status: McpLiveStatus) => void) =>
    onNotification<McpLiveStatus>("mcp:statusChanged", handler),
  oauthStatus: (id: string) =>
    invoke<{
      authorized: boolean;
      needsSignIn?: boolean;
      hasSession?: boolean;
      providerAuthorized?: boolean;
    }>("mcp:oauthStatus", id),
  providerAuth: (server: McpServer, allowed: boolean) =>
    invoke<{ authorized: boolean }>("mcp:providerAuth", server, allowed),
  /** Drop cached connections so the next message reconnects with current config. */
  reconnect: () => invoke<void>("mcp:reconnect"),
};

// ── Settings → Storage (disk usage and cleanup) ───────────────────────
export const storageApi = {
  /** The cached inventory; a stale one refreshes in the background. */
  report: () => invoke<StorageReport>("storage:report"),
  /** Wait for a fresh scan (the page's Refresh button). */
  refresh: () => invoke<StorageReport>("storage:refresh"),
  preview: (request: StorageCleanupRequest) =>
    invoke<StorageCleanupPreview>("storage:preview", request),
  cleanup: (request: StorageCleanupRequest) =>
    invoke<StorageCleanupResult>("storage:cleanup", request),
  onChange: (handler: (event: { kind: "scan-started" | "scan-finished" }) => void) =>
    onNotification<{ kind: "scan-started" | "scan-finished" }>("storage:changed", handler),
};

// ── Web Search provider registry ─────────────────────────────────────
export const webSearchApi = {
  get: () => invoke<WebSearchRendererSnapshot>("webSearch:get"),
  consentExistingAuth: (request: WebSearchExistingAuthConsentRequest) =>
    invoke<WebSearchRendererSnapshot>("webSearch:existingAuth:consent", request),
  revokeExistingAuth: () => invoke<WebSearchRendererSnapshot>("webSearch:existingAuth:revoke"),
  setEnabled: (enabled: boolean) =>
    invoke<WebSearchRendererSnapshot>("webSearch:setEnabled", enabled),
  setSelection: (selection: WebSearchSelection) =>
    invoke<WebSearchRendererSnapshot>("webSearch:setSelection", selection),
  setAutomaticRoute: (route: WebSearchRouteEntry[]) =>
    invoke<WebSearchRendererSnapshot>("webSearch:setAutomaticRoute", route),
  setProviderConfig: (
    providerId: WebSearchProviderId,
    providerConfig: BoundedNonSecretProviderConfig | null,
  ) => invoke<WebSearchRendererSnapshot>("webSearch:setProviderConfig", providerId, providerConfig),
  setCredential: (providerId: WebSearchProviderId, key: string) =>
    invoke<WebSearchRendererSnapshot>("webSearch:setCredential", providerId, key),
  removeCredential: (providerId: WebSearchProviderId) =>
    invoke<WebSearchRendererSnapshot>("webSearch:removeCredential", providerId),
  keyPool: {
    get: (providerId: WebKeyPoolId) =>
      invoke<WebSearchKeyPoolRendererState>("webSearch:keyPool:get", providerId),
    add: (providerId: WebKeyPoolId, key: string, label?: string) =>
      invoke<WebSearchKeyPoolRendererState>("webSearch:keyPool:add", providerId, key, label),
    remove: (providerId: WebKeyPoolId, entryId: string) =>
      invoke<WebSearchKeyPoolRendererState>("webSearch:keyPool:remove", providerId, entryId),
    reorder: (providerId: WebKeyPoolId, entryIds: string[]) =>
      invoke<WebSearchKeyPoolRendererState>("webSearch:keyPool:reorder", providerId, entryIds),
    setStrategy: (providerId: WebKeyPoolId, strategy: WebSearchKeyPoolStrategy) =>
      invoke<WebSearchKeyPoolRendererState>("webSearch:keyPool:setStrategy", providerId, strategy),
    resetCooldown: (providerId: WebKeyPoolId, entryId: string) =>
      invoke<WebSearchKeyPoolRendererState>("webSearch:keyPool:resetCooldown", providerId, entryId),
  },
};

// ── Web pages (web_fetch) and extract mode ───────────────────────────
export const webFetchApi = {
  get: () => invoke<WebFetchRendererSnapshot>("webSearch:pages:get"),
  setEnabled: (enabled: boolean) =>
    invoke<WebFetchRendererSnapshot>("webSearch:pages:setEnabled", enabled),
  setExtractEnabled: (enabled: boolean) =>
    invoke<WebFetchRendererSnapshot>("webSearch:pages:setExtractEnabled", enabled),
  setExtractAccountId: (accountId: string | null) =>
    invoke<WebFetchRendererSnapshot>("webSearch:pages:setExtractAccountId", accountId),
};

// ── Telegram remote control ──────────────────────────────────────────
export interface TelegramStatus {
  enabled: boolean;
  hasToken: boolean;
  allowedUserId?: number;
  providerId?: string;
  model?: string;
  workspaceId?: string;
  polling: boolean;
  botUsername?: string;
  queuedCount: number;
  thinkingLevel?: import("../shared/generation-thinking").GenerationThinkingLevel;
  draftPreviews: boolean;
  activity: "quiet" | "thinking" | "tools" | "verbose";
  lastError?: string;
  rendering: "rich" | "html";
  voiceMode: "hidden" | "mirror" | "always";
  threadedMode: boolean;
  activeProfile: string;
  profiles: Array<{
    name: string;
    hasToken: boolean;
    settings: { enabled?: boolean; allowedUserId?: number };
    status: { status: string; queuedCount: number; lastError?: string };
  }>;
  recentDiagnostics: Array<{
    at: number;
    level: "info" | "warning" | "error" | "recovery";
    message: string;
  }>;
}

export const telegramApi = {
  get: () => invoke<TelegramStatus>("telegram:get"),
  setKey: (key: string) => invoke<{ hasKey: boolean }>("telegram:setKey", key),
  setEnabled: (enabled: boolean) => invoke<boolean>("telegram:setEnabled", enabled),
  resetPairing: () => invoke<{ reset: boolean }>("telegram:resetPairing"),
  setProvider: (providerId: string, model: string) =>
    invoke<{ providerId: string; model: string }>("telegram:setProvider", providerId, model),
  setWorkspace: (workspaceId?: string) =>
    invoke<{ workspaceId?: string }>("telegram:setWorkspace", workspaceId),
  setExperience: (input: {
    thinkingLevel?: import("../shared/generation-thinking").GenerationThinkingLevel;
    draftPreviews: boolean;
    activity: "quiet" | "thinking" | "tools" | "verbose";
    rendering: "rich" | "html";
    voiceMode: "hidden" | "mirror" | "always";
    threadedMode: boolean;
  }) => invoke("telegram:setExperience", input),
  selectProfile: (profile: string) =>
    invoke<{ profile: string }>("telegram:selectProfile", profile),
  createProfile: (profile: string) =>
    invoke<{ profile: string }>("telegram:createProfile", profile),
  deleteProfile: (profile: string) =>
    invoke<{ deleted: boolean }>("telegram:deleteProfile", profile),
  onModelSelectionChanged: (handler: (selection: { providerId: string; model: string }) => void) =>
    onNotification("telegram:model-selection-changed", handler),
};

/**
 * Settings → Connections → Apps using Aiden. `issueApp` is the only call that
 * returns a credential; callers keep it in component state only.
 */
export const aidenMcpApi = {
  status: async () => parseAidenMcpServerStatus(await invoke<unknown>("remote:mcpStatus")),
  setEnabled: async (enabled: boolean) =>
    parseAidenMcpServerStatus(await invoke<unknown>("remote:mcpSetEnabled", enabled)),
  issueApp: async (input: { name: string; access: AidenMcpAccess }) =>
    parseAidenMcpIssuedApp(await invoke<unknown>("remote:mcpIssueApp", input)),
  listApps: async () => parseAidenMcpApps(await invoke<unknown>("remote:mcpListApps")),
  revokeApp: async (appId: string) => {
    const result = await invoke<{ revoked?: unknown } | undefined>("remote:mcpRevokeApp", appId);
    return result?.revoked === true;
  },
  chatProvenance: async (chatId: string) =>
    parseAidenMcpChatProvenance(await invoke<unknown>("remote:mcpChatProvenance", chatId)),
};
