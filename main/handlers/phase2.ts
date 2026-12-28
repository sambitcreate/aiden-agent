import { approveReviewedMcpLaunch } from "../services/mcp-launch-review-core.js";
import { confirmMcpLaunch } from "../services/mcp-launch-review.js";
import { createMcpProviderAuthHandlers } from "./mcp-provider-auth.js";
import { buildMcpPresetStates } from "./mcp-preset-states.js";
import { hasMcpProviderAuthGrant, setMcpProviderAuthGrant } from "../services/mcp-provider-auth.js";
// Phase-2 IPC handlers: Skills, MCP servers, Exa web search, and voice transcription.

import { app, createTrustedIpc, ipcMain } from "../platform.js";
import { noArgs, singleArg, tupleArgs } from "../trusted-ipc-core.js";
import { PHASE2_IPC_GROUP } from "./core-lazy-groups.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";
import { createComposioWatchInspectionHandlers } from "./composio-watch-inspection.js";
import {
  createComposioSettingsInspection,
  saveComposioSettingsInspection,
} from "../services/bot-routine-events/composio-settings-inspection.js";
import {
  createComposioSettingsCalendarReadCheck,
  saveComposioCalendarReadCheck,
} from "../services/bot-routine-events/composio-settings-calendar-check.js";
import { COMPOSIO_SERVICE_SERVER_ID } from "../../renderer/shared/composio-service.js";
import { configStore } from "../services/config-store.js";
import { publishAppControlsChanged } from "../services/app-controls-events-main.js";
import { secrets } from "../services/secrets.js";
import type { ForegroundComposioSettingsClientPort } from "../services/foreground-composio-settings-client.js";
import {
  authorizeMcpServer,
  cancelMcpAuthorization,
  clearOAuth,
  endReservedMcpAuthorization,
  mcpOAuthSignInStateFor,
  reserveMcpAuthorization,
  suspendMcpOAuthOperations,
} from "../services/mcp-oauth.js";
import { createMcpControlHandlers, type McpDraftCredentials } from "./mcp-controls.js";
import { mcpDiagnostics } from "../services/mcp-failure-diagnostics.js";
import { mcpLiveStatus } from "../services/mcp-status-events.js";
import { botsGrantingMcpServer, scheduledTasksUsingMcpServer } from "../services/mcp-dependents.js";
import type { McpServer } from "../services/types.js";
import { mcpStdioLaunchFingerprint } from "../services/mcp-field-secrets-core.js";
import { resolveMcpConnectionCredentials } from "../services/mcp-connection-credentials.js";
import { isMcpMacAppOpen, mcpMacAppStatus, openMcpMacApp } from "../services/mcp-mac-apps.js";
import {
  mcpStdioApprovals,
  resolveStoredMcpFieldSecrets,
  storedMcpEnvForApproval,
} from "../services/mcp-field-secrets.js";
import type { McpOAuthOperation } from "../services/mcp-oauth-operation.js";
import {
  mutateCredentialForConfiguredMcp,
  mutateMcpWithCredentialCleanup,
  reconcilePendingMcpCredentialCleanup,
  withConfiguredMcp,
} from "../services/mcp-credential-cleanup.js";
import {
  mcpPresetKeyBinding,
  mcpRuntimeConnectionSnapshot,
  sameMcpRuntimeConnection,
  pendingMcpCredentialCleanupForRemove,
  replaceMcpCredentialAfterDisconnect,
} from "../services/mcp-credential-cleanup-core.js";
import {
  assertMcpPresetServer,
  getMcpPresetForServerId,
  MCP_PRESETS,
  presetSecretId,
  presetServerId,
} from "../services/mcp-presets.js";
import { publishSkillsChanged, skillRegistry } from "../services/skill-registry-main.js";
import { workspaceSkillChoices } from "../services/skill-registry.js";
import { transcribeCloud } from "../services/transcription.js";
import { asString } from "../shared/guards.js";
import { parseSkill, parseMcpServer } from "./phase2-parse.js";
import { rendererDocumentOwner } from "../services/renderer-document-owner.js";
import type { RendererDocumentOwner } from "../services/renderer-document-owner.js";
import { mutatePortableConfigAndSync } from "../services/portable-credential-snapshot.js";
import {
  mcpConfigurationLeases,
  withMcpConfigurationPublication,
} from "../services/mcp-config-lease.js";
import {
  webSearchCredentials,
  webSearchKeyPoolTracker,
} from "../services/web-search-credentials.js";
import { createWebSearchKeyPoolHandlers } from "./web-search-key-pool.js";
import { createWebFetchHandlers } from "./web-fetch.js";
import { webFetchService } from "../services/web-fetch-main.js";
import { webSearchExistingAuthReuse } from "../services/web-search-auth-reuse-main.js";
import {
  DEFAULT_WEB_SEARCH_FALLBACK_ON,
  WEB_SEARCH_PROVIDER_REGISTRY,
  getWebSearchProviderDefinition,
  isWebSearchProviderId,
  normalizeWebSearchSettings,
  projectWebSearchProviderRegistry,
  webSearchRouteReadiness,
  type WebSearchProviderStatus,
  type WebSearchProviderId,
  type WebSearchProviderReadiness,
  type WebSearchRendererSnapshot,
  type WebSearchRouteReadiness,
  type WebSearchSettingsV2,
} from "../services/web-search-provider-registry-core.js";
import { webSearchAdapterAvailable } from "../services/web-search-provider-registry.js";
import {
  webSearchExistingAuthRendererStatus,
  type WebSearchExistingAuthRendererOption,
  type WebSearchExistingAuthRendererStatus,
} from "../services/web-search-auth-reuse-core.js";
import {
  assertWebSearchRolloutMutationAllowed,
  webSearchProviderVisible,
  webSearchRollout,
  webSearchSettingsForRollout,
} from "../services/web-search-rollout.js";

// The MCP runtime and Gemini Live transcription are loaded on first use, so
// a cold `skills:catalog` read (which loads this group) stays light.
type McpModule = typeof import("../services/mcp.js");
type GeminiLiveTranscription =
  typeof import("../services/gemini-live-transcription.js").geminiLiveTranscription;
let mcpModulePromise: Promise<McpModule> | undefined;
function loadMcp(): Promise<McpModule> {
  mcpModulePromise ??= import("../services/mcp.js").catch((error: unknown) => {
    mcpModulePromise = undefined;
    throw error;
  });
  return mcpModulePromise;
}
async function loadMcpManager(): Promise<McpModule["mcpManager"]> {
  return (await loadMcp()).mcpManager;
}
function prewarmMcpServers(servers?: readonly McpServer[]): void {
  void loadMcp()
    .then(({ prewarmMcpServers: prewarm }) => prewarm(servers))
    .catch(() => undefined);
}
async function withForegroundComposioSettingsMcpClient<T>(
  server: McpServer,
  signal: AbortSignal,
  operation: (port: ForegroundComposioSettingsClientPort) => Promise<T>,
): Promise<T> {
  return (await loadMcp()).withForegroundComposioSettingsMcpClient(server, signal, operation);
}
async function saveConfiguredMcpServer(
  ...args: Parameters<typeof import("../services/mcp-server-save.js").saveConfiguredMcpServer>
): ReturnType<typeof import("../services/mcp-server-save.js").saveConfiguredMcpServer> {
  return (await import("../services/mcp-server-save.js")).saveConfiguredMcpServer(...args);
}
async function sealPlaintextMcpServerFields(
  ...args: Parameters<typeof import("../services/mcp-server-save.js").sealPlaintextMcpServerFields>
): Promise<void> {
  return (await import("../services/mcp-server-save.js")).sealPlaintextMcpServerFields(...args);
}
let loadedGeminiLiveTranscription: GeminiLiveTranscription | undefined;
async function loadGeminiLiveTranscription(): Promise<GeminiLiveTranscription> {
  loadedGeminiLiveTranscription ??= (await import("../services/gemini-live-transcription.js"))
    .geminiLiveTranscription;
  return loadedGeminiLiveTranscription;
}

/** Credentials for a Settings draft test: never bound, saved, or borrowed across endpoints. */
function draftCredentialResolver(credentials: McpDraftCredentials) {
  return (draft: McpServer, isCurrent: () => boolean): Promise<McpServer> =>
    resolveMcpConnectionCredentials(draft, {
      isMacAppOpen: (preset) => isMcpMacAppOpen(preset),
      // Stored env/header values only go where the saved server already connects.
      resolveFieldSecrets: async (server) => {
        if (!credentials.savedDestination) {
          throw new Error(
            "Enter the header and environment values again to test a changed connection.",
          );
        }
        await reconcilePendingMcpCredentialCleanup();
        return resolveStoredMcpFieldSecrets(server);
      },
      presetKey: async (server, binding) => {
        if (credentials.apiKey) return credentials.apiKey;
        if (!credentials.matchesSaved) return null;
        // A pending credential cleanup must finish before a saved key is read.
        await reconcilePendingMcpCredentialCleanup();
        return secrets.getProviderKey(presetSecretId(server.id), binding);
      },
      isCurrent,
      missingKey: (name) => `${name} needs an API key — paste one to test the connection.`,
    });
}

async function mcpServerDependents(serverId: string) {
  const [
    { scheduleStore },
    { botStore },
    { botCapabilityStore },
    { BotCapabilityUnavailableError },
  ] = await Promise.all([
    import("../services/schedule-store.js"),
    import("../services/bot-store.js"),
    import("../services/bot-capability-services-main.js"),
    import("../services/bot-capability-store-core.js"),
  ]);
  const [tasks, bots] = await Promise.all([scheduleStore.list(), botStore.list()]);
  return {
    schedules: scheduledTasksUsingMcpServer(serverId, tasks),
    bots: await botsGrantingMcpServer(serverId, bots, async (botId) => {
      try {
        return await botCapabilityStore.getBotBinding(botId);
      } catch (error) {
        // A Bot without a stored policy (or a store still starting) grants nothing.
        if (error instanceof BotCapabilityUnavailableError) return undefined;
        throw error;
      }
    }),
  };
}

interface ActiveVoiceTranscription {
  controller: AbortController;
  removeOwnerInvalidation: () => void;
}

const activeVoiceTranscriptions = new Map<string, ActiveVoiceTranscription>();

function webSearchMutationOwner(event: Electron.IpcMainInvokeEvent): RendererDocumentOwner {
  return rendererDocumentOwner(
    event,
    () => new Error("Web Search changes must come from the active application document."),
  );
}

function webSearchSettingsSnapshot(
  settings: WebSearchSettingsV2,
  statuses: Partial<Record<WebSearchProviderId, WebSearchProviderStatus>>,
  existingAuth: {
    options: readonly WebSearchExistingAuthRendererOption[];
    status: WebSearchExistingAuthRendererStatus;
  },
): WebSearchRendererSnapshot {
  const selection = structuredClone(settings.selection);
  const route =
    selection.mode === "fixed"
      ? [
          {
            providerId: selection.providerId,
            credentialMode: selection.credentialMode ?? "anonymous",
          },
        ]
      : structuredClone(selection.route);
  return {
    settings: structuredClone(settings),
    // This helper receives only categorical statuses. The registry projection
    // removes fixed origins and all credential details.
    providers: projectWebSearchProviderRegistry(statuses).filter((provider) =>
      webSearchProviderVisible(provider.id, webSearchRollout),
    ),
    selection,
    route,
    routeReadiness: webSearchRouteReadiness(
      settings,
      Object.fromEntries(
        Object.entries(statuses).map(([providerId, status]) => [
          providerId,
          {
            hasCredential: status?.hasCredential === true,
            hasExistingProviderAuth: status?.hasExistingProviderAuth === true,
          },
        ]),
      ) as Partial<Record<WebSearchProviderId, WebSearchProviderReadiness>>,
    ).map((readiness) => ({
      ...readiness,
      // Credential readiness alone cannot make a provider available when its
      // reviewed main-process adapter is absent (for example, a rollback
      // build with Exa intentionally disabled).
      ready: readiness.ready && statuses[readiness.providerId]?.ready === true,
    })) as WebSearchRouteReadiness[],
    existingAuth,
  };
}

function supportsApiKeyCredential(
  definition: ReturnType<typeof getWebSearchProviderDefinition>,
): boolean {
  return (
    definition?.credentialKind === "optional-api-key" ||
    definition?.credentialKind === "api-key" ||
    definition?.credentialKind === "endpoint-and-api-key" ||
    definition?.credentialKind === "api-key-and-zone"
  );
}

async function readWebSearchSnapshot(): Promise<WebSearchRendererSnapshot> {
  // The rollout is an immutable main-process projection. The durable settings
  // document remains untouched so re-enabling the zoo restores the user's
  // route, provider configuration, and credentials exactly as saved.
  const settings = webSearchSettingsForRollout(
    await configStore.getWebSearchSettings(),
    webSearchRollout,
  );
  const statuses: Partial<Record<WebSearchProviderId, WebSearchProviderStatus>> = {};
  let existingAuthOptions: readonly WebSearchExistingAuthRendererOption[] = [];
  let existingAuthStatus = webSearchExistingAuthRendererStatus("not-consented");
  try {
    [existingAuthOptions, existingAuthStatus] = await Promise.all([
      webSearchExistingAuthReuse.options(),
      webSearchExistingAuthReuse.status(),
    ]);
  } catch {
    // A missing/corrupt local binding or unavailable Pi catalog is a redacted
    // setup state, never a reason to expose details or ask the network.
    existingAuthOptions = [];
    existingAuthStatus = webSearchExistingAuthRendererStatus("invalid");
  }
  await Promise.all(
    WEB_SEARCH_PROVIDER_REGISTRY.filter((definition) =>
      webSearchProviderVisible(definition.id, webSearchRollout),
    ).map(async (definition) => {
      const config = settings.providerConfig[definition.id];
      if (supportsApiKeyCredential(definition)) {
        let hasCredential = false;
        try {
          hasCredential = await webSearchCredentials.has(
            webSearchCredentials.reference(definition.id, config),
          );
        } catch {
          hasCredential = false;
        }
        const hasExistingProviderAuth =
          definition.id === "openai" && existingAuthStatus.state === "ready";
        statuses[definition.id] = {
          configurationStatus:
            hasCredential ||
            hasExistingProviderAuth ||
            definition.credentialKind === "optional-api-key"
              ? hasCredential || hasExistingProviderAuth
                ? "configured"
                : "not-required"
              : "needs-setup",
          ready:
            webSearchAdapterAvailable(definition.id) &&
            definition.releaseState === "shipped" &&
            (hasCredential ||
              hasExistingProviderAuth ||
              definition.credentialKind === "optional-api-key"),
          hasCredential,
          ...(definition.id === "openai" ? { hasExistingProviderAuth } : {}),
        };
        return;
      }
      if (definition.credentialKind === "endpoint") {
        const configured = typeof config?.endpoint === "string";
        statuses[definition.id] = {
          configurationStatus: configured ? "configured" : "needs-setup",
          ready:
            webSearchAdapterAvailable(definition.id) &&
            definition.releaseState === "shipped" &&
            configured,
        };
        return;
      }
      if (definition.credentialKind === "none") {
        statuses[definition.id] = {
          configurationStatus: "not-required",
          ready: webSearchAdapterAvailable(definition.id) && definition.releaseState === "shipped",
        };
        return;
      }
      // Existing-provider-auth and future auth combinations stay explicit
      // until their provider-specific binding is implemented.
      statuses[definition.id] = {
        configurationStatus: "needs-setup",
        ready: false,
      };
    }),
  );
  return webSearchSettingsSnapshot(settings, statuses, {
    options: existingAuthOptions,
    status: existingAuthStatus,
  });
}

async function updateWebSearchSnapshot(
  event: Electron.IpcMainInvokeEvent,
  mutation: (current: WebSearchSettingsV2) => WebSearchSettingsV2,
): Promise<WebSearchRendererSnapshot> {
  const owner = webSearchMutationOwner(event);
  await configStore.updateWebSearchSettings(mutation, () => !owner.isDestroyed());
  publishAppControlsChanged();
  if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
  return readWebSearchSnapshot();
}

function voiceOperationKey(owner: RendererDocumentOwner, value: unknown): string {
  const operationId = asString(value, "operationId");
  if (operationId.length > 128 || !/^[A-Za-z0-9._:-]+$/u.test(operationId)) {
    throw new Error("Invalid voice transcription operation.");
  }
  return `${owner.id}:${owner.documentId}:${operationId}`;
}

// Re-exported so the IPC contract surface stays queryable from one module.
export { asString, parseSkill, parseMcpServer };

/**
 * Stored sign-in state plus this process's live finding that stored tokens
 * stopped working. `needsSignIn` comes from the stored session too, so it
 * survives restarts; `hasSession` offers Sign out whenever anything is stored.
 */
async function mcpOAuthSignInState(serverId: string, server: McpServer | undefined) {
  const stored = await mcpOAuthSignInStateFor(serverId, server);
  return { ...stored, needsSignIn: stored.needsSignIn || mcpLiveStatus.needsSignIn(serverId) };
}

export function registerPhase2Handlers(): void {
  const inspectComposio = createComposioWatchInspectionHandlers<Electron.IpcMainInvokeEvent>({
    owner: (event) =>
      rendererDocumentOwner(
        event,
        () => new Error("Composio inspection needs the active application document."),
      ),
    inspect: createComposioSettingsInspection({
      configured: async () =>
        (await configStore.listMcpServers()).find(
          (server) => server.id === COMPOSIO_SERVICE_SERVER_ID,
        ),
      withClient: withForegroundComposioSettingsMcpClient,
      publish: (result, current) =>
        saveComposioSettingsInspection(app.getPath("userData"), result, current),
    }),
    checkCalendarReads: createComposioSettingsCalendarReadCheck({
      configured: async () =>
        (await configStore.listMcpServers()).find(
          (server) => server.id === COMPOSIO_SERVICE_SERVER_ID,
        ),
      withClient: withForegroundComposioSettingsMcpClient,
      publish: (result, current) =>
        saveComposioCalendarReadCheck(app.getPath("userData"), result, current),
    }),
  });
  mcpLiveStatus.subscribe((status) => ipcMain.broadcast("mcp:statusChanged", status));

  bindTrustedIpcGroup(PHASE2_IPC_GROUP, createTrustedIpc(), {
    ...createMcpProviderAuthHandlers<Electron.IpcMainInvokeEvent>({
      owner: (event) =>
        rendererDocumentOwner(
          event,
          () => new Error("MCP credential approval requires the active application document."),
        ),
      publish: (parsed, allowed, isCurrent) =>
        mutateCredentialForConfiguredMcp(
          parsed.id,
          async (configured) => {
            if (
              !sameMcpRuntimeConnection(
                mcpRuntimeConnectionSnapshot(parsed),
                mcpRuntimeConnectionSnapshot(configured),
              )
            )
              throw new Error("This MCP server configuration changed. Try again.");
            const admission = mcpConfigurationLeases.acquire(parsed.id);
            await (await loadMcpManager()).disconnect(parsed.id);
            admission.assertCurrent();
            await withMcpConfigurationPublication(parsed.id, () => {
              const publication = mcpConfigurationLeases.acquire(parsed.id);
              return setMcpProviderAuthGrant(
                parsed,
                allowed,
                () => isCurrent() && !publication.signal.aborted,
              );
            });
          },
          isCurrent,
        ),
    }),
    ...inspectComposio,
    ...createMcpControlHandlers<Electron.IpcMainInvokeEvent>({
      owner: (event) =>
        rendererDocumentOwner(
          event,
          () => new Error("MCP changes must come from the active application document."),
        ),
      configured: async (serverId) =>
        (await configStore.listMcpServers()).find((server) => server.id === serverId),
      authorize: async (parsed, isCurrent, ownerSignal) => {
        let reserved: McpOAuthOperation | undefined;
        try {
          return await withConfiguredMcp(
            parsed.id,
            mcpRuntimeConnectionSnapshot(parsed),
            async () => {
              await (await loadMcpManager()).disconnect(parsed.id);
              // Sign-in reaches the server with its stored header values and client secret.
              const result = await authorizeMcpServer(
                await resolveStoredMcpFieldSecrets(parsed),
                isCurrent,
                ownerSignal,
                reserved,
              );
              reserved = undefined;
              prewarmMcpServers([parsed]);
              return result;
            },
            isCurrent,
            () => {
              reserved = reserveMcpAuthorization(parsed.id);
            },
          );
        } finally {
          if (reserved) endReservedMcpAuthorization(reserved);
        }
      },
      reportAuthorizeFailure: (server, error) => mcpDiagnostics.signInFailed(server, error),
      reportAuthorizeSuccess: (server) => mcpDiagnostics.recovered(server),
      cancelAuthorization: cancelMcpAuthorization,
      signOut: (server, isCurrent) =>
        mutateCredentialForConfiguredMcp(
          server.id,
          async () => {
            // Supersede background refresh writers and fence leases so calls in
            // flight fail as superseded instead of using the cleared session.
            const release = suspendMcpOAuthOperations(server.id);
            try {
              await (await loadMcpManager()).disconnect(server.id);
              await clearOAuth(server.id, isCurrent);
            } finally {
              release();
            }
            mcpLiveStatus.clearAuthFailure(server.id);
          },
          isCurrent,
        ),
      testDraft: async (server, credentials, isCurrent) => {
        const mcpManager = await loadMcpManager();
        return mcpManager.status(
          server,
          isCurrent,
          mcpManager.statusGeneration(server.id),
          draftCredentialResolver(credentials),
        );
      },
      admitSaved: (saved, operation, isCurrent) =>
        withConfiguredMcp(saved.id, mcpRuntimeConnectionSnapshot(saved), operation, isCurrent),
      signInState: (server) => mcpOAuthSignInState(server.id, server),
      dependents: mcpServerDependents,
      liveStatus: () => mcpLiveStatus.snapshot(),
      toolList: (serverId) => mcpLiveStatus.tools(serverId),
      pendingLaunchApprovals: async () => {
        await sealPlaintextMcpServerFields();
        const pending = [];
        for (const server of await configStore.listMcpServers()) {
          if (server.transport !== "stdio" || (await mcpStdioApprovals.isApproved(server)))
            continue;
          pending.push({
            serverId: server.id,
            fingerprint: mcpStdioLaunchFingerprint(server),
            command: server.command ?? "",
            args: server.args ?? [],
            // Generic cards show names only. The explicit foreground review
            // resolves exact values in trusted main code before approval.
            env: await storedMcpEnvForApproval(server),
          });
        }
        return pending;
      },
      approveLaunch: async (server, fingerprint, isCurrent) => {
        const approved = await approveReviewedMcpLaunch(server.id, fingerprint, {
          seal: (id) => sealPlaintextMcpServerFields([id], { throwOnError: true }),
          configured: async (id) =>
            (await configStore.listMcpServers()).find((candidate) => candidate.id === id),
          resolve: resolveStoredMcpFieldSecrets,
          confirm: confirmMcpLaunch,
          approve: (current, shown) => mcpStdioApprovals.approveShown(current, shown),
          isCurrent,
        });
        if (!approved) return false;
        (await loadMcpManager()).clearFailure(server.id);
        prewarmMcpServers();
        return true;
      },
      launchApproved: (server) => mcpStdioApprovals.isApproved(server),
      macAppStatus: (preset) => mcpMacAppStatus(preset),
      openMacApp: (preset, isCurrent) => openMcpMacApp(preset, undefined, isCurrent),
    }),
    ...createWebSearchKeyPoolHandlers<Electron.IpcMainInvokeEvent>({
      credentials: webSearchCredentials,
      tracker: webSearchKeyPoolTracker,
      providerConfig: async (providerId) =>
        (await configStore.getWebSearchSettings()).providerConfig[providerId],
      owner: webSearchMutationOwner,
      assertMutationAllowed: (providerId) =>
        assertWebSearchRolloutMutationAllowed(
          "set-credential",
          isWebSearchProviderId(providerId) ? providerId : undefined,
          webSearchRollout,
        ),
    }),
    // Reading web pages (`web_fetch`) and extract mode; keys use the pool above.
    ...createWebFetchHandlers<Electron.IpcMainInvokeEvent>({
      owner: webSearchMutationOwner,
      snapshot: () => webFetchService.snapshot(),
      update: (mutation, isCurrent) => configStore.updateWebFetchSettings(mutation, isCurrent),
    }),

    // ── Skills ───────────────────────────────────────────────────────────
    "skills:list": {
      decode: noArgs,
      handle: async () => configStore.listSkills(),
    },
    "skills:save": {
      decode: singleArg((skill) => skill),
      handle: async (_event, skill) => {
        try {
          return await mutatePortableConfigAndSync(() => configStore.saveSkill(parseSkill(skill)));
        } finally {
          skillRegistry.invalidate();
          publishSkillsChanged();
        }
      },
    },
    "skills:remove": {
      decode: singleArg((id) => asString(id, "id")),
      handle: async (_event, id) => {
        try {
          await mutatePortableConfigAndSync(() => configStore.removeSkill(id));
        } finally {
          skillRegistry.invalidate();
        }
      },
    },
    // Every skill a workspace could switch off, including ones already off there.
    "skills:workspaceChoices": {
      decode: singleArg((workspaceId) => asString(workspaceId, "workspaceId")),
      handle: async (_event, workspaceId) =>
        workspaceSkillChoices(await skillRegistry.snapshot(workspaceId)),
    },

    // ── MCP servers ──────────────────────────────────────────────────────
    "mcp:list": {
      decode: noArgs,
      handle: async () => configStore.listMcpServers(),
    },
    // Built-in provider catalog with per-preset connection state. Preset API keys
    // live in the encrypted secrets store ("mcp:<serverId>"), never in config.json.
    "mcp:presets": {
      decode: noArgs,
      handle: async () =>
        buildMcpPresetStates({
          presets: MCP_PRESETS,
          servers: await configStore.listMcpServers(),
          serverIdFor: (preset) => presetServerId(preset.id),
          validate: (server) => {
            assertMcpPresetServer(server);
          },
          isReady: async (preset, serverId, existing) =>
            preset.auth.kind === "apiKey"
              ? Boolean(
                  existing &&
                  (await secrets.getOrBindLegacyProviderKey(
                    presetSecretId(serverId),
                    mcpPresetKeyBinding(existing),
                  )),
                )
              : preset.auth.kind === "none"
                ? Boolean(existing)
                : Boolean(existing) &&
                  (await mcpOAuthSignInState(serverId, existing)).authorized &&
                  !mcpLiveStatus.needsSignIn(serverId),
          signIn: async (preset, serverId, existing) => {
            if (preset.auth.kind !== "oauth") return undefined;
            const state = await mcpOAuthSignInState(serverId, existing);
            return { needsSignIn: state.needsSignIn, hasSession: state.hasSession };
          },
        }),
    },
    // Save or clear a preset's API key. Empty key clears; the key is never returned.
    "mcp:setPresetKey": {
      decode: tupleArgs(
        (serverId) => asString(serverId, "serverId"),
        (key) => key,
      ),
      handle: async (event, id, key) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("MCP changes must come from the active application document."),
        );
        const isCurrent = () => !owner.isDestroyed();
        const preset = getMcpPresetForServerId(id);
        if (!preset || preset.auth.kind !== "apiKey") {
          throw new Error("This MCP preset does not accept an API key.");
        }
        const value = typeof key === "string" ? key.trim() : "";
        const mcpManager = await loadMcpManager();
        const configured = await mutateCredentialForConfiguredMcp(
          id,
          (configured) =>
            replaceMcpCredentialAfterDisconnect(
              () => mcpManager.disconnect(id),
              async () => {
                await withMcpConfigurationPublication(id, async () => {
                  if (value)
                    await secrets.setProviderKey(
                      presetSecretId(id),
                      value,
                      mcpPresetKeyBinding(configured),
                      isCurrent,
                    );
                  else await secrets.deleteKey(presetSecretId(id), isCurrent);
                });
              },
            ).then(() => configured),
          isCurrent,
        );
        if (value) prewarmMcpServers([configured]);
        return { hasKey: Boolean(value) };
      },
    },
    "mcp:save": {
      decode: tupleArgs(
        (server) => server,
        (options) => options,
      ),
      handle: async (event, server, options) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("MCP changes must come from the active application document."),
        );
        const isCurrent = () => !owner.isDestroyed();
        const parsed = parseMcpServer(server);
        assertMcpPresetServer(parsed);
        // Only the editor, which shows the command, approves a local server to run.
        const flags =
          typeof options === "object" && options !== null
            ? (options as { approveLaunch?: unknown; fromEditor?: unknown })
            : {};
        const approveLaunch = flags.approveLaunch === true;
        // Editor saves (sign-in and provider consent included) may carry kept
        // values to an address the person changed there; other saves cannot.
        const fromEditor = approveLaunch || flags.fromEditor === true;
        const saved = await saveConfiguredMcpServer(parsed, isCurrent, {
          approveLaunch,
          fromEditor,
        });
        if (approveLaunch) (await loadMcpManager()).clearFailure(saved.id);
        // Saving (or enabling) connects in the background so the next turn is warm.
        prewarmMcpServers([saved]);
        return saved;
      },
    },
    "mcp:remove": {
      decode: singleArg((id) => asString(id, "id")),
      handle: async (event, serverId) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("MCP changes must come from the active application document."),
        );
        const isCurrent = () => !owner.isDestroyed();
        const mcpManager = await loadMcpManager();
        await mutateMcpWithCredentialCleanup(
          serverId,
          (current) => pendingMcpCredentialCleanupForRemove(current, serverId),
          async () => {
            await mcpManager.disconnect(serverId);
            await withMcpConfigurationPublication(serverId, () =>
              configStore.removeMcpServer(serverId, isCurrent),
            );
            await mcpManager.forget(serverId);
          },
          isCurrent,
        );
        await mcpStdioApprovals.forget(serverId);
        mcpLiveStatus.forget(serverId);
      },
    },
    "mcp:status": {
      decode: singleArg((server) => server),
      handle: async (event, server) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("MCP status must come from the active application document."),
        );
        const parsed = parseMcpServer(server);
        const mcpManager = await loadMcpManager();
        let statusGeneration = 0;
        return withConfiguredMcp(
          parsed.id,
          mcpRuntimeConnectionSnapshot(parsed),
          async () => {
            const status = await mcpManager.status(
              parsed,
              () => !owner.isDestroyed(),
              statusGeneration,
            );
            if (!parsed.oauth) return { ...status, authorized: undefined };
            const signIn = await mcpOAuthSignInState(parsed.id, parsed);
            return {
              ...status,
              authorized: signIn.authorized,
              ...(signIn.needsSignIn ? { needsSignIn: true } : {}),
              ...(signIn.hasSession ? { hasSession: true } : {}),
            };
          },
          () => !owner.isDestroyed(),
          () => {
            statusGeneration = mcpManager.statusGeneration(parsed.id);
          },
        );
      },
    },
    "mcp:oauthStatus": {
      decode: singleArg((id) => asString(id, "id")),
      handle: async (_event, serverId) => {
        const server = (await configStore.listMcpServers()).find((item) => item.id === serverId);
        const signIn = await mcpOAuthSignInState(serverId, server);
        return {
          ...signIn,
          providerAuthorized: server ? await hasMcpProviderAuthGrant(server) : false,
        };
      },
    },
    // Force-drop all cached MCP connections so the next message reconnects fresh.
    "mcp:reconnect": {
      decode: noArgs,
      handle: async () => {
        await (await loadMcpManager()).closeAll();
        prewarmMcpServers();
      },
    },

    // ── Web Search settings and credentials ─────────────────────────────
    "webSearch:get": {
      decode: noArgs,
      handle: async (event) => {
        const owner = webSearchMutationOwner(event);
        if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
        return readWebSearchSnapshot();
      },
    },
    "webSearch:existingAuth:consent": {
      decode: singleArg((value) => value),
      handle: async (event, value) => {
        const owner = webSearchMutationOwner(event);
        assertWebSearchRolloutMutationAllowed("existing-auth", undefined, webSearchRollout);
        await webSearchExistingAuthReuse.consent(value, () => !owner.isDestroyed());
        if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
        return readWebSearchSnapshot();
      },
    },
    "webSearch:existingAuth:revoke": {
      decode: noArgs,
      handle: async (event) => {
        const owner = webSearchMutationOwner(event);
        assertWebSearchRolloutMutationAllowed("existing-auth", undefined, webSearchRollout);
        await webSearchExistingAuthReuse.revoke(() => !owner.isDestroyed());
        if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
        return readWebSearchSnapshot();
      },
    },
    "webSearch:setEnabled": {
      decode: singleArg((enabled) => {
        if (typeof enabled !== "boolean") throw new Error("Web Search enabled must be a boolean.");
        return enabled;
      }),
      handle: async (event, enabled) => {
        assertWebSearchRolloutMutationAllowed("set-enabled", undefined, webSearchRollout);
        return updateWebSearchSnapshot(event, (current) =>
          normalizeWebSearchSettings({ ...current, enabled }),
        );
      },
    },
    "webSearch:setSelection": {
      decode: singleArg((selection) => selection),
      handle: async (event, selection) => {
        assertWebSearchRolloutMutationAllowed("set-selection", undefined, webSearchRollout);
        return updateWebSearchSnapshot(event, (current) =>
          normalizeWebSearchSettings({ ...current, selection }),
        );
      },
    },
    "webSearch:setAutomaticRoute": {
      decode: singleArg((route) => route),
      handle: async (event, route) => {
        assertWebSearchRolloutMutationAllowed("set-automatic-route", undefined, webSearchRollout);
        return updateWebSearchSnapshot(event, (current) => {
          const fallbackOn =
            current.selection.mode === "automatic"
              ? current.selection.fallbackOn
              : [...DEFAULT_WEB_SEARCH_FALLBACK_ON];
          return normalizeWebSearchSettings({
            ...current,
            selection: { mode: "automatic", route, fallbackOn },
          });
        });
      },
    },
    "webSearch:setProviderConfig": {
      decode: tupleArgs(
        (providerId) => providerId,
        (providerConfig) => providerConfig,
      ),
      handle: async (event, providerId, providerConfig) => {
        if (!isWebSearchProviderId(providerId)) {
          throw new Error("Unknown Web Search provider.");
        }
        assertWebSearchRolloutMutationAllowed("set-provider-config", providerId, webSearchRollout);
        return updateWebSearchSnapshot(event, (current) => {
          const nextProviderConfig: Record<string, unknown> = { ...current.providerConfig };
          if (providerConfig === null) delete nextProviderConfig[providerId];
          else nextProviderConfig[providerId] = providerConfig;
          return normalizeWebSearchSettings({ ...current, providerConfig: nextProviderConfig });
        });
      },
    },
    "webSearch:setCredential": {
      decode: tupleArgs(
        (providerId) => providerId,
        (key) => key,
      ),
      handle: async (event, providerId, key) => {
        const owner = webSearchMutationOwner(event);
        if (!isWebSearchProviderId(providerId)) throw new Error("Unknown Web Search provider.");
        assertWebSearchRolloutMutationAllowed("set-credential", providerId, webSearchRollout);
        const settings = await configStore.getWebSearchSettings();
        const reference = webSearchCredentials.reference(
          providerId,
          settings.providerConfig[providerId],
        );
        await webSearchCredentials.set(reference, key, () => !owner.isDestroyed());
        if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
        return readWebSearchSnapshot();
      },
    },
    "webSearch:removeCredential": {
      decode: singleArg((providerId) => providerId),
      handle: async (event, providerId) => {
        const owner = webSearchMutationOwner(event);
        if (!isWebSearchProviderId(providerId)) throw new Error("Unknown Web Search provider.");
        assertWebSearchRolloutMutationAllowed("set-credential", providerId, webSearchRollout);
        const settings = await configStore.getWebSearchSettings();
        const reference = webSearchCredentials.reference(
          providerId,
          settings.providerConfig[providerId],
        );
        await webSearchCredentials.remove(reference, () => !owner.isDestroyed());
        webSearchKeyPoolTracker.clear(providerId);
        if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
        return readWebSearchSnapshot();
      },
    },

    // ── Voice transcription ──────────────────────────────────────────────
    "voice:transcribe": {
      decode: (...raw: unknown[]) => {
        if (raw.length > 5) throw new Error("voice:transcribe accepts at most 5 arguments.");
        return [raw[0], raw[1], raw[2], raw[3], raw[4]] as const;
      },
      handle: async (event, audioBase64, mimeType, model, operationId, provider) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Voice transcription must come from the active application document."),
        );
        // Recorded audio is resolved in the renderer; on-device audio never comes here.
        if (provider !== "openai" && provider !== "gemini") {
          throw new Error("Invalid cloud voice provider.");
        }
        const key = voiceOperationKey(owner, operationId);
        activeVoiceTranscriptions.get(key)?.controller.abort();
        const controller = new AbortController();
        const removeOwnerInvalidation = owner.onInvalidated(() => controller.abort());
        activeVoiceTranscriptions.set(key, { controller, removeOwnerInvalidation });
        try {
          return await transcribeCloud(
            {
              audioBase64: asString(audioBase64, "audioBase64"),
              mimeType: typeof mimeType === "string" ? mimeType : "audio/webm",
              model: typeof model === "string" ? model : undefined,
              signal: AbortSignal.any([controller.signal, AbortSignal.timeout(120_000)]),
            },
            provider,
          );
        } finally {
          removeOwnerInvalidation();
          if (activeVoiceTranscriptions.get(key)?.controller === controller) {
            activeVoiceTranscriptions.delete(key);
          }
        }
      },
    },
    "voice:transcribeCancel": {
      decode: singleArg((operationId) => operationId),
      handle: (event, operationId) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Voice transcription must come from the active application document."),
        );
        activeVoiceTranscriptions.get(voiceOperationKey(owner, operationId))?.controller.abort();
      },
    },
    "voice:streamStart": {
      decode: noArgs,
      handle: async (event) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Voice streaming must come from the active application document."),
        );
        return (await loadGeminiLiveTranscription()).start(owner);
      },
    },
    "voice:streamPush": {
      decode: tupleArgs(
        (sessionId) => asString(sessionId, "sessionId"),
        (pcmBase64) => pcmBase64,
      ),
      handle: (event, id, pcmBase64) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Voice streaming must come from the active application document."),
        );
        // A push follows its awaited start, so the module is normally loaded and the push stays synchronous.
        if (loadedGeminiLiveTranscription)
          return loadedGeminiLiveTranscription.push(owner, id, pcmBase64);
        return loadGeminiLiveTranscription().then((transcription) =>
          transcription.push(owner, id, pcmBase64),
        );
      },
    },
    "voice:streamFinish": {
      decode: singleArg((sessionId) => asString(sessionId, "sessionId")),
      handle: async (event, id) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Voice streaming must come from the active application document."),
        );
        return (await loadGeminiLiveTranscription()).finish(owner, id);
      },
    },
    "voice:streamCancel": {
      decode: singleArg((sessionId) => asString(sessionId, "sessionId")),
      handle: (event, id) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Voice streaming must come from the active application document."),
        );
        if (loadedGeminiLiveTranscription) return loadedGeminiLiveTranscription.cancel(owner, id);
        return loadGeminiLiveTranscription().then((transcription) =>
          transcription.cancel(owner, id),
        );
      },
    },
  });
}
