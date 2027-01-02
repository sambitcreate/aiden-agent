// Electron-main binding for `AppProposalService`.
//
// Persists non-secret proposal metadata in `<userData>/app-proposals.json` (0o600),
// broadcasts live updates on `app:proposals:changed`, and registers Wave 2–6 commit
// handlers lazily inside each callback so importing this module adds zero startup cost.

import { ipcMain, logger } from "../../platform.js";
import { chatProgressEvents } from "../chat-progress-events.js";
import {
  APP_PROPOSALS_CHANGED_CHANNEL,
  isAppProposalKind,
} from "../../../renderer/shared/app-proposals.js";
import { settingsPathLabel } from "../../../renderer/shared/settings-section.js";
import { DataStore } from "../data-store.js";
import { AppProposalService, computeProposalDigest, type StoredAppProposal } from "./service.js";
import { providerEditDigest } from "./provider-edit-digest.js";
import type { McpServer, StoredProvider } from "../types.js";

function isValidStoredList(value: unknown): value is StoredAppProposal[] {
  if (!Array.isArray(value) || value.length > 500) return false;
  return value.every(
    (item) =>
      Boolean(item) &&
      typeof item === "object" &&
      (item as StoredAppProposal).version === 1 &&
      typeof (item as StoredAppProposal).id === "string" &&
      typeof (item as StoredAppProposal).chatId === "string" &&
      isAppProposalKind((item as StoredAppProposal).kind) &&
      typeof (item as StoredAppProposal).digest === "string",
  );
}

const proposalStore = new DataStore<StoredAppProposal[]>("app-proposals.json", [], undefined, {
  maxBytes: 2 * 1024 * 1024,
  fileMode: 0o600,
  compact: true,
  preserveCorruptFile: true,
  rejectCorruptWrite: true,
  rejectUnsafeWrite: true,
  normalize: (value) => (isValidStoredList(value) ? value : []),
  isSafe: isValidStoredList,
});

export const appProposalService = new AppProposalService({
  load: () => proposalStore.load(),
  save: (items) => proposalStore.save(items),
  onChanged: (event) => {
    ipcMain.broadcast(APP_PROPOSALS_CHANGED_CHANNEL, event);
    chatProgressEvents.appControlsChanged();
  },
  onSaveFailed: (error) =>
    logger.warn("app-proposals", "Could not save an applied proposal's receipt", error),
});

async function invalidateBotInventory(
  reason:
    | "inventory_changed"
    | "mcp_credential"
    | "provider_credential"
    | "skill_content" = "inventory_changed",
): Promise<void> {
  const { invalidateBotRuntimeInventoryAuthority } =
    await import("../bot-runtime-inventory-lease.js");
  invalidateBotRuntimeInventoryAuthority(reason);
}

// ── Wave 2 Commit Handlers: MCP Servers & Custom Providers ───────────────────

interface McpSavePayload {
  server: McpServer;
  workspaceOnlyId?: string;
  presetApiKeyField?: string;
  headerSecretKeys?: Record<string, string>;
  envSecretKeys?: Record<string, string>;
  requiresOAuth?: boolean;
  /** True only when editing an existing server without changing its destination URL/command/args. */
  sameDestinationEdit?: boolean;
  /** Set for edits: digest of the saved server the card was made from. */
  editOfDigest?: string;
}

appProposalService.registerHandler(
  "mcp.save",
  async ({ payload, secrets: submitted, isCurrent }) => {
    const [
      { configStore },
      { secrets },
      { parseMcpServer },
      { assertMcpPresetServer, getMcpPresetForServerId, presetSecretId },
      { saveConfiguredMcpServer },
      { mcpPresetKeyBinding, replaceMcpCredentialAfterDisconnect },
      { mutateCredentialForConfiguredMcp },
      { withMcpConfigurationPublication },
      { mcpManager, prewarmMcpServers },
      { isDangerousMcpEnvVar, sameMcpDestination },
    ] = await Promise.all([
      import("../config-store.js"),
      import("../secrets.js"),
      import("../../handlers/phase2-parse.js"),
      import("../mcp-presets.js"),
      import("../mcp-server-save.js"),
      import("../mcp-credential-cleanup-core.js"),
      import("../mcp-credential-cleanup.js"),
      import("../mcp-config-lease.js"),
      import("../mcp.js"),
      import("../mcp-manage-tool.js"),
    ]);

    const data = payload as McpSavePayload;
    const serverInput: McpServer = structuredClone(data.server);
    if (data.requiresOAuth && serverInput.transport === "http") {
      serverInput.oauth = true;
    }

    // Defense-in-depth: block dangerous environment variables even if payload was tampered with.
    for (const envKey of [
      ...Object.keys(serverInput.env ?? {}),
      ...Object.keys(data.envSecretKeys ?? {}),
    ]) {
      if (isDangerousMcpEnvVar(envKey)) {
        throw new Error(`Environment variable "${envKey}" is blocked for security reasons.`);
      }
    }

    let verifiedSameDest = false;
    if (data.editOfDigest) {
      const current = (await configStore.listMcpServers()).find((s) => s.id === serverInput.id);
      if (!current || computeProposalDigest("mcp.save", current) !== data.editOfDigest) {
        throw new Error(
          `MCP server "${serverInput.name}" changed after this proposal was created. Ask for a fresh card.`,
        );
      }
      // Server-side re-verification of destination + env equality (never trust payload flag blindly).
      const hasEnvSecrets = Boolean(
        data.envSecretKeys && Object.keys(data.envSecretKeys).length > 0,
      );
      verifiedSameDest =
        data.sameDestinationEdit === true &&
        sameMcpDestination(current, serverInput, { hasIncomingEnvMutation: hasEnvSecrets });
      // Sign-in settings stay ONLY with an unchanged address/command/args AND unchanged env.
      if (verifiedSameDest) {
        serverInput.authServerMetadataUrl = current.authServerMetadataUrl;
        serverInput.oauthClientId = current.oauthClientId;
        serverInput.oauthClientSecret = current.oauthClientSecret;
        serverInput.authProvider = current.authProvider;
      }
    }

    // Merge user-entered masked header/env secrets in memory (sealed into safeStorage by saveConfiguredMcpServer).
    if (data.headerSecretKeys) {
      serverInput.headers = { ...(serverInput.headers ?? {}) };
      for (const [headerName, fieldKey] of Object.entries(data.headerSecretKeys)) {
        const secretVal = submitted[fieldKey]?.trim();
        if (secretVal) serverInput.headers[headerName] = secretVal;
      }
    }
    if (data.envSecretKeys) {
      serverInput.env = { ...(serverInput.env ?? {}) };
      for (const [envName, fieldKey] of Object.entries(data.envSecretKeys)) {
        const secretVal = submitted[fieldKey]?.trim();
        if (secretVal) serverInput.env[envName] = secretVal;
      }
    }

    // Without its workspace, "this workspace only" would turn the server on everywhere.
    // Enforce a positive workspace allowlist on the server record itself so it NEVER leaks
    // to future workspaces, git worktrees, or Full-access Bots.
    if (data.workspaceOnlyId) {
      if (!(await configStore.getWorkspace(data.workspaceOnlyId))) {
        throw new Error(
          "The workspace for this MCP server no longer exists. Ask for a fresh card.",
        );
      }
      serverInput.allowedWorkspaceIds = [data.workspaceOnlyId];
    }

    const parsed = parseMcpServer(serverInput);
    assertMcpPresetServer(parsed);
    // SECURITY: Never pass `fromEditor: true` when destination or env changed, and never blindly
    // auto-approve stdio launch on mutations so keychain secrets and launch approval cannot be
    // silently migrated across an env or destination change.
    const saved = await saveConfiguredMcpServer(parsed, isCurrent, {
      approveLaunch: false,
      fromEditor: verifiedSameDest,
    });

    // If this is an API-key preset (e.g. Composio `preset-composio`), bind its key into safeStorage.
    if (data.presetApiKeyField) {
      const presetKeyVal = submitted[data.presetApiKeyField]?.trim();
      const preset = getMcpPresetForServerId(saved.id);
      if (presetKeyVal && preset?.auth.kind === "apiKey") {
        await mutateCredentialForConfiguredMcp(
          saved.id,
          (configured) =>
            replaceMcpCredentialAfterDisconnect(
              () => mcpManager.disconnect(saved.id),
              async () => {
                await withMcpConfigurationPublication(saved.id, async () => {
                  await secrets.setProviderKey(
                    presetSecretId(saved.id),
                    presetKeyVal,
                    mcpPresetKeyBinding(configured),
                    isCurrent,
                  );
                });
              },
            ).then(() => configured),
          isCurrent,
        );
      }
    }

    // Ensure the target workspace itself does not keep this newly workspace-scoped MCP disabled.
    if (data.workspaceOnlyId) {
      const targetWs = await configStore.getWorkspace(data.workspaceOnlyId);
      if (targetWs?.disabledMcpServerIds?.includes(saved.id)) {
        const { workspaceApplicationService } =
          await import("../workspace-application-service-main.js");
        await workspaceApplicationService.update(targetWs.id, {
          disabledMcpServerIds: targetWs.disabledMcpServerIds.filter((id) => id !== saved.id),
        });
        ipcMain.broadcast("workspaces:changed", {});
      }
    }

    await invalidateBotInventory();
    mcpManager.clearFailure(saved.id);
    if (saved.enabled && !data.requiresOAuth && !saved.oauth) {
      prewarmMcpServers([saved]);
    }
    ipcMain.broadcast("app:config-externally-changed", {});
    if (!saved.enabled) {
      return { outcomeMessage: `Saved "${saved.name}". It is still turned off.` };
    }

    return {
      outcomeMessage:
        data.requiresOAuth || saved.oauth
          ? `Saved "${saved.name}". Sign in below to authorize OAuth access.`
          : `Saved and prewarmed "${saved.name}" live — ready for the next turn.`,
      ...(data.requiresOAuth || saved.oauth ? { oauthServerId: saved.id } : {}),
    };
  },
);

interface McpEnablePayload {
  serverId: string;
  expectedTransport: "http" | "stdio";
  expectedUrl?: string;
  expectedCommand?: string;
  expectedArgs?: string[];
  expectedEnvKeys?: string[];
  expectedEnvDigest?: string;
  expectedHeadersDigest?: string;
}

appProposalService.registerHandler("mcp.enable", async ({ payload, isCurrent }) => {
  const [{ configStore }, { saveConfiguredMcpServer }, { mcpManager, prewarmMcpServers }] =
    await Promise.all([
      import("../config-store.js"),
      import("../mcp-server-save.js"),
      import("../mcp.js"),
    ]);

  const data = payload as McpEnablePayload;
  const servers = await configStore.listMcpServers();
  const target = servers.find((s) => s.id === data.serverId);
  if (!target) throw new Error(`MCP server "${data.serverId}" was not found.`);

  // Verify the server's full connection/launch configuration (including env & header digests) has not changed since proposal creation.
  const actualEnvKeys = Object.keys(target.env ?? {}).sort();
  const expectedEnvKeys = [...(data.expectedEnvKeys ?? [])].sort();
  const argsMatch = JSON.stringify(target.args ?? []) === JSON.stringify(data.expectedArgs ?? []);
  const envKeysMatch = JSON.stringify(actualEnvKeys) === JSON.stringify(expectedEnvKeys);
  const actualEnvDigest = computeProposalDigest("mcp.enable", target.env ?? {});
  const actualHeadersDigest = computeProposalDigest("mcp.enable", target.headers ?? {});
  const envDigestMatch =
    data.expectedEnvDigest !== undefined && actualEnvDigest === data.expectedEnvDigest;
  const headersDigestMatch =
    data.expectedHeadersDigest === undefined || actualHeadersDigest === data.expectedHeadersDigest;
  if (
    target.transport !== data.expectedTransport ||
    (target.url ?? undefined) !== (data.expectedUrl ?? undefined) ||
    (target.command ?? undefined) !== (data.expectedCommand ?? undefined) ||
    !argsMatch ||
    !envKeysMatch ||
    !envDigestMatch ||
    !headersDigestMatch
  ) {
    throw new Error(
      `MCP server "${target.name}" changed after this proposal was created. Ask for a fresh card.`,
    );
  }

  // Never pass `fromEditor: true` or blind `approveLaunch: true` on enable.
  const saved = await saveConfiguredMcpServer({ ...target, enabled: true }, isCurrent, {});
  await invalidateBotInventory();
  mcpManager.clearFailure(saved.id);
  if (!saved.oauth) {
    prewarmMcpServers([saved]);
  }
  ipcMain.broadcast("app:config-externally-changed", {});
  return {
    outcomeMessage: saved.oauth
      ? `Enabled "${saved.name}". Sign in below if needed.`
      : `Enabled and prewarmed "${saved.name}" live.`,
    ...(saved.oauth ? { oauthServerId: saved.id } : {}),
  };
});

appProposalService.registerHandler("mcp.remove", async ({ payload, isCurrent }) => {
  const [
    { configStore },
    { mutateMcpWithCredentialCleanup },
    { pendingMcpCredentialCleanupForRemove },
    { withMcpConfigurationPublication },
    { mcpStdioApprovals },
    { mcpLiveStatus },
    { mcpManager },
  ] = await Promise.all([
    import("../config-store.js"),
    import("../mcp-credential-cleanup.js"),
    import("../mcp-credential-cleanup-core.js"),
    import("../mcp-config-lease.js"),
    import("../mcp-field-secrets.js"),
    import("../mcp-status-events.js"),
    import("../mcp.js"),
  ]);

  const { serverId } = payload as { serverId: string };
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
  await invalidateBotInventory();
  ipcMain.broadcast("app:config-externally-changed", {});
  return { outcomeMessage: `Removed MCP server "${serverId}".` };
});

interface ProviderSavePayload {
  provider: StoredProvider;
  apiKeyField?: string;
  discoverModels?: boolean;
  /** Set for edits: digest of the saved provider the card was made from. */
  editOfDigest?: string;
}

appProposalService.registerHandler(
  "provider.save",
  async ({ payload, secrets: submitted, isCurrent }) => {
    const [
      { configStore },
      { isCustomProviderId },
      { providerRegistry },
      { assertMutableProviderId },
      { saveProviderWithCredentialRotation },
      { providerConnectionSnapshot },
      { createProviderPayloadParser },
      { persistableProviderArtwork },
      { secrets },
      { discoverModels },
    ] = await Promise.all([
      import("../config-store.js"),
      import("../custom-provider-id.js"),
      import("../provider-registry.js"),
      import("../provider-list-core.js"),
      import("../provider-credential-rotation.js"),
      import("../provider-credential-rotation-core.js"),
      import("../../handlers/provider-payload.js"),
      import("../provider-artwork.js"),
      import("../secrets.js"),
      import("../models.js"),
    ]);

    const data = payload as ProviderSavePayload;
    const parseProvider = createProviderPayloadParser({
      persistableArtwork: persistableProviderArtwork,
    });
    let provider = parseProvider(data.provider);
    if (data.editOfDigest) {
      const current = await configStore.getProvider(provider.id);
      if (!current || providerEditDigest(current) !== data.editOfDigest) {
        throw new Error(
          `Provider "${provider.label}" changed after this proposal was created. Ask for a fresh card.`,
        );
      }
      provider = { ...provider, models: current.models, modelMetadata: current.modelMetadata };
    }
    if (providerRegistry.isBuiltinProvider(provider.id)) {
      throw new Error(`${provider.label} is built into Aiden and cannot be edited here.`);
    }
    if (!isCustomProviderId(provider.id)) {
      throw new Error("Custom provider IDs must use Aiden's custom provider prefix.");
    }
    assertMutableProviderId(provider.id);

    const keyVal =
      provider.needsKey && data.apiKeyField ? submitted[data.apiKeyField]?.trim() || null : null;
    const saved = await saveProviderWithCredentialRotation(provider, keyVal, isCurrent);
    await invalidateBotInventory();
    ipcMain.broadcast("app:config-externally-changed", {});

    // Run model discovery in the background so approval returns immediately and doesn't hang on slow endpoints.
    if (data.discoverModels !== false) {
      const effectiveKey =
        keyVal ??
        (saved.needsKey
          ? await secrets
              .getProviderKey(saved.id, JSON.stringify(providerConnectionSnapshot(saved)))
              .catch(() => null)
          : null);
      void (async () => {
        try {
          const discovered = await discoverModels(saved, effectiveKey);
          if (discovered.models.length > 0 && isCurrent()) {
            const latest = await configStore.getProvider(saved.id);
            if (!latest) return;
            await configStore.saveProvider(
              {
                ...latest,
                models: discovered.models,
                modelMetadata: discovered.modelMetadata,
              },
              isCurrent,
            );
            ipcMain.broadcast("app:config-externally-changed", {});
          }
        } catch {
          // Discovery failure is non-fatal; provider is already saved and visible.
        }
      })();
    }

    return {
      outcomeMessage:
        data.discoverModels !== false
          ? `Saved "${saved.label}". Discovering available models in the background…`
          : `Saved custom provider "${saved.label}".`,
    };
  },
);

appProposalService.registerHandler("provider.remove", async ({ payload, isCurrent }) => {
  const [
    { isCustomProviderId },
    { providerRegistry },
    { assertMutableProviderId },
    { removeProviderWithCredentialCleanup },
  ] = await Promise.all([
    import("../custom-provider-id.js"),
    import("../provider-registry.js"),
    import("../provider-list-core.js"),
    import("../provider-credential-rotation.js"),
  ]);

  const { providerId } = payload as { providerId: string };
  if (providerRegistry.isBuiltinProvider(providerId) || !isCustomProviderId(providerId)) {
    throw new Error("Only custom providers can be removed.");
  }
  assertMutableProviderId(providerId);
  await removeProviderWithCredentialCleanup(providerId, isCurrent);
  await invalidateBotInventory();
  ipcMain.broadcast("app:config-externally-changed", {});
  return { outcomeMessage: `Removed custom provider "${providerId}".` };
});

appProposalService.registerHandler("provider.settings", async ({ payload, isCurrent }) => {
  const [{ configStore }, { parseSettingsPatch }, { replaceHiddenModels }] = await Promise.all([
    import("../config-store.js"),
    import("../../handlers/settings-patch.js"),
    import("../../../renderer/shared/model-visibility.js"),
  ]);
  const raw = payload as Record<string, unknown>;
  const { settings } = parseSettingsPatch(
    {
      ...(raw.pinnedModels !== undefined ? { pinnedModels: raw.pinnedModels } : {}),
      ...(raw.chatTitleProviderId !== undefined
        ? { chatTitleProviderId: raw.chatTitleProviderId ?? "automatic" }
        : {}),
    },
    process.platform,
  );
  // Settings saves strip model visibility, so this card merges it itself.
  if (raw.hiddenModelsByProvider !== undefined) {
    settings.hiddenModelsByProvider =
      replaceHiddenModels(
        (await configStore.getSettings()).hiddenModelsByProvider,
        raw.hiddenModelsByProvider as Record<string, string[]>,
      ) ?? {};
  }
  if (Object.keys(settings).length === 0) {
    throw new Error("No valid model preferences were provided.");
  }
  await configStore.setSettings(settings, isCurrent);
  ipcMain.broadcast("app:config-externally-changed", {});
  return { outcomeMessage: "Updated provider & model preferences live." };
});

// ── Wave 3 Commit Handlers: Workspaces & Managed Git Worktrees ───────────────

appProposalService.registerHandler("workspace.add", async ({ payload, isCurrent }) => {
  const [
    { app },
    { aidenConfigDir },
    { workspaceApplicationService },
    { assertSafeWorkspaceFolderPath },
  ] = await Promise.all([
    import("../../platform.js"),
    import("../aiden-config-dir.js"),
    import("../workspace-application-service-main.js"),
    import("../workspace-manage-tool.js"),
  ]);
  const { folderPath, name } = payload as { folderPath: string; name?: string };
  if (!isCurrent()) throw new Error("Proposal owner is no longer active.");
  const blocked = [app.getPath("userData"), aidenConfigDir()];
  assertSafeWorkspaceFolderPath(folderPath, blocked);
  const saved = await workspaceApplicationService.createFromFolder(folderPath, name, {
    fromPath: true,
    assertCurrent: ({ canonicalPath }) => {
      assertSafeWorkspaceFolderPath(canonicalPath, blocked);
    },
  });
  ipcMain.broadcast("workspaces:changed", {});
  return {
    outcomeMessage: `Added workspace "${saved.name}" (Ask first permission).`,
  };
});

appProposalService.registerHandler("workspace.remove", async ({ payload, isCurrent }) => {
  const { workspaceApplicationService } = await import("../workspace-application-service-main.js");
  const { workspaceId } = payload as { workspaceId: string };
  if (!isCurrent()) throw new Error("Proposal owner is no longer active.");
  await workspaceApplicationService.remove(workspaceId);
  ipcMain.broadcast("workspaces:changed", {});
  return { outcomeMessage: `Removed workspace record (files on disk untouched).` };
});

appProposalService.registerHandler("workspace.worktree_create", async ({ payload, isCurrent }) => {
  const { workspaceWorktreeApplicationService } =
    await import("../workspace-worktree-application-service-main.js");
  const data = payload as {
    sourceWorkspaceId: string;
    branch?: string;
    baseRef?: string;
    name?: string;
  };
  if (!isCurrent()) throw new Error("Proposal owner is no longer active.");
  const owner = {
    isDestroyed: () => !isCurrent(),
    onInvalidated: () => () => undefined,
  };
  let createdName: string;
  if (data.baseRef) {
    const result = await workspaceWorktreeApplicationService.createFromBase(
      owner,
      data.sourceWorkspaceId,
      {
        baseRef: data.baseRef,
        fromOrigin: false,
        ...(data.branch
          ? { branchName: data.branch }
          : { autoName: { seed: data.name ?? "worktree" } }),
        ...(data.name ? { requestedName: data.name } : {}),
      },
    );
    createdName = result.workspace.name;
  } else {
    const branch = data.branch || `worktree-${Date.now().toString(36)}`;
    const created = await workspaceWorktreeApplicationService.create(
      owner,
      data.sourceWorkspaceId,
      branch,
      data.name,
    );
    createdName = created.name;
  }
  return { outcomeMessage: `Created managed git worktree "${createdName}".` };
});

appProposalService.registerHandler("workspace.worktree_remove", async ({ payload, isCurrent }) => {
  const { workspaceWorktreeApplicationService } =
    await import("../workspace-worktree-application-service-main.js");
  const { workspaceId } = payload as { workspaceId: string };
  if (!isCurrent()) throw new Error("Proposal owner is no longer active.");
  const owner = {
    isDestroyed: () => !isCurrent(),
    onInvalidated: () => () => undefined,
  };
  await workspaceWorktreeApplicationService.remove(owner, workspaceId);
  return { outcomeMessage: "Removed managed git worktree." };
});

appProposalService.registerHandler("workspace.toggle_mcp", async ({ payload, isCurrent }) => {
  const [{ configStore }, { workspaceApplicationService }] = await Promise.all([
    import("../config-store.js"),
    import("../workspace-application-service-main.js"),
  ]);
  const data = payload as {
    workspaceId: string;
    capabilityKind: "mcp" | "skill";
    targetId: string;
    enabled: boolean;
  };
  if (!isCurrent()) throw new Error("Proposal owner is no longer active.");
  const ws = await configStore.getWorkspace(data.workspaceId);
  if (!ws) throw new Error(`Workspace "${data.workspaceId}" was not found.`);
  if (data.capabilityKind === "mcp") {
    const next = new Set(ws.disabledMcpServerIds ?? []);
    if (data.enabled) next.delete(data.targetId);
    else next.add(data.targetId);
    await workspaceApplicationService.update(ws.id, { disabledMcpServerIds: [...next] });
  } else {
    const next = new Set(ws.disabledSkills ?? []);
    if (data.enabled) next.delete(data.targetId);
    else next.add(data.targetId);
    await workspaceApplicationService.update(ws.id, { disabledSkills: [...next] });
  }
  ipcMain.broadcast("workspaces:changed", {});
  return {
    outcomeMessage: `${data.enabled ? "Enabled" : "Disabled"} "${data.targetId}" in "${ws.name}".`,
  };
});

// ── Wave 4 Commit Handlers: Bots & Custom Bot MCP Grants ─────────────────────

interface BotCreateProposalPayload {
  name: string;
  description?: string;
  instructions: string;
  avatar: { version: 1; shape: string; color: string };
  accessMode: "custom" | "full";
  enableWebSearch?: boolean;
  enableShell?: boolean;
}

appProposalService.registerHandler("bot.create", async ({ payload, isCurrent }) => {
  const [
    { hostPlatformCapabilities },
    { botApplicationService },
    { BOT_DESKTOP_AUDIENCE_ID },
    { BOT_WEB_SEARCH_CAPABILITY_LABEL },
    { isBotAvatar },
  ] = await Promise.all([
    import("../host-platform-capabilities.js"),
    import("../bot-application-service-main.js"),
    import("../bot-runtime-authority-main.js"),
    import("../../../renderer/shared/bot-capabilities.js"),
    import("../../../renderer/shared/bots.js"),
  ]);
  if (!hostPlatformCapabilities().bots) {
    throw new Error("Bots are not supported on this platform.");
  }
  if (!isCurrent()) throw new Error("Proposal owner is no longer active.");
  const data = payload as BotCreateProposalPayload;
  if (!isBotAvatar(data.avatar)) throw new Error("Invalid Bot avatar configuration.");

  let access: import("../../../renderer/shared/bot-capabilities.js").BotAccessUpdate | undefined;
  if (data.accessMode === "full") {
    const notice = await botApplicationService.noticeStatus(BOT_DESKTOP_AUDIENCE_ID);
    if (notice.requiresAcknowledgement || notice.acceptedDecision !== "continue_full") {
      throw new Error(
        `Full computer access for Bots has not been confirmed yet. Create a Custom-access Bot or confirm Full access in ${settingsPathLabel("bots")} first.`,
      );
    }
    // Omit `access` so `createBot` uses its built-in foreground Full-access default in one catalog snapshot.
    access = undefined;
  } else {
    const catalog = await botApplicationService.capabilityCatalog(BOT_DESKTOP_AUDIENCE_ID);
    const firstProvider = catalog.providers.find(
      (p) => p.available && p.models.some((m) => m.available),
    );
    const firstModel = firstProvider?.models.find((m) => m.available);
    if (!firstProvider || !firstModel) {
      throw new Error(
        "Configure at least one LLM provider model before creating a Custom-access Bot.",
      );
    }
    const botHomeScope = catalog.fileScopes.find((s) => s.kind === "bot_home" && s.available);
    const webCap = data.enableWebSearch
      ? catalog.otherCapabilities.find(
          (c) => c.available && c.label === BOT_WEB_SEARCH_CAPABILITY_LABEL,
        )
      : undefined;
    access = {
      accessMode: "custom",
      catalogRevision: catalog.revision,
      custom: {
        providerId: firstProvider.id,
        modelId: firstModel.id,
        fileScopeIds: botHomeScope ? [botHomeScope.id] : [],
        shellEnabled: data.enableShell === true && catalog.shellAvailable,
        connectionIds: [],
        skillIds: [],
        otherCapabilityIds: webCap ? [webCap.id] : [],
      },
    };
  }

  const created = await botApplicationService.createBot({
    audienceId: BOT_DESKTOP_AUDIENCE_ID,
    bot: {
      name: data.name,
      ...(data.description ? { description: data.description } : {}),
      instructions: data.instructions,
      avatar: data.avatar,
    },
    ...(access ? { access } : { grantFullWebSearch: data.enableWebSearch === true }),
    source: "new",
  });
  ipcMain.broadcast("bots:changed", { botId: created.id });
  return {
    outcomeMessage: `Created Bot "${created.name}" (${data.accessMode === "full" ? "Full access" : "Custom minimal access"}).`,
  };
});

interface BotMcpGrantPayload {
  botId: string;
  mcpServerId: string;
  expectedTransport?: "http" | "stdio";
  expectedUrl?: string;
  expectedCommand?: string;
  expectedArgs?: string[];
  expectedEnvDigest?: string;
  expectedHeadersDigest?: string;
}

appProposalService.registerHandler("bot.mcp_grant", async ({ payload, isCurrent }) => {
  const [
    { hostPlatformCapabilities },
    { configStore },
    { mcpServerOffersTools },
    { botApplicationService },
    { BOT_DESKTOP_AUDIENCE_ID },
  ] = await Promise.all([
    import("../host-platform-capabilities.js"),
    import("../config-store.js"),
    import("../../../renderer/shared/mcp-exposure.js"),
    import("../bot-application-service-main.js"),
    import("../bot-runtime-authority-main.js"),
  ]);
  if (!hostPlatformCapabilities().bots) {
    throw new Error("Bots are not supported on this platform.");
  }
  if (!isCurrent()) throw new Error("Proposal owner is no longer active.");
  const data = payload as BotMcpGrantPayload;
  const server = (await configStore.listMcpServers()).find((s) => s.id === data.mcpServerId);
  if (
    !server ||
    !server.enabled ||
    server.authProvider ||
    server.allowedWorkspaceIds?.length ||
    !mcpServerOffersTools(server)
  ) {
    throw new Error(`MCP server "${data.mcpServerId}" is not enabled or eligible for Bots.`);
  }
  const actualEnvDigest = computeProposalDigest("bot.mcp_grant", server.env ?? {});
  const actualHeadersDigest = computeProposalDigest("bot.mcp_grant", server.headers ?? {});
  if (
    data.expectedTransport !== undefined &&
    (server.transport !== data.expectedTransport ||
      (server.url ?? undefined) !== (data.expectedUrl ?? undefined) ||
      (server.command ?? undefined) !== (data.expectedCommand ?? undefined) ||
      JSON.stringify(server.args ?? []) !== JSON.stringify(data.expectedArgs ?? []) ||
      (data.expectedEnvDigest !== undefined && actualEnvDigest !== data.expectedEnvDigest) ||
      (data.expectedHeadersDigest !== undefined &&
        actualHeadersDigest !== data.expectedHeadersDigest))
  ) {
    throw new Error(
      `MCP server "${server.name}" changed after this proposal was created. Ask for a fresh card.`,
    );
  }
  const outcome = await botApplicationService.grantBotConnection({
    audienceId: BOT_DESKTOP_AUDIENCE_ID,
    botId: data.botId,
    sourceId: server.id,
  });
  if (outcome === "already_allowed") {
    return { outcomeMessage: `Bot already has access to "${server.name}".` };
  }
  ipcMain.broadcast("bots:changed", { botId: data.botId });
  const { botLiveProjection } = await import("../bot-runtime/bot-session-main.js");
  await botLiveProjection()
    .refresh(data.botId)
    .catch(() => undefined);
  return { outcomeMessage: `Granted "${server.name}" to the Bot.` };
});

// ── Wave 5 Commit Handlers: Skills, Hooks & Custom Subagents ─────────────────

appProposalService.registerHandler("skill.propose", async ({ payload, isCurrent }) => {
  const [
    { writeFileAtomic },
    { aidenConfigDir },
    { configStore },
    { skillRegistry, publishSkillsChanged },
    { validateSkillProposalDraft },
    { parseSkillMd },
    { resolveSafeAidenFilePath },
  ] = await Promise.all([
    import("../durable-fs.js"),
    import("../aiden-config-dir.js"),
    import("../config-store.js"),
    import("../skill-registry-main.js"),
    import("../skill-propose-tool.js"),
    import("../skills-discovery.js"),
    import("./safe-aiden-path.js"),
  ]);
  const assertStillCurrent = () => {
    if (!isCurrent()) throw new Error("Proposal owner is no longer active.");
  };
  assertStillCurrent();
  const data = payload as {
    scope: "workspace" | "global";
    workspaceId?: string;
    name: string;
    content: string;
  };
  if (!/^[a-z0-9](?:[a-z0-9-]{0,46}[a-z0-9])?$/u.test(data.name)) {
    throw new Error("Invalid skill name.");
  }
  const parsed = parseSkillMd(data.content);
  if (!parsed || parsed.frontmatter.name !== data.name) {
    throw new Error("Proposed SKILL.md content is invalid.");
  }
  const validated = validateSkillProposalDraft({
    name: data.name,
    description: parsed.frontmatter.description ?? "",
    instructions: parsed.body,
  });

  let targetFile: string;
  if (data.scope === "workspace") {
    if (!data.workspaceId) throw new Error("Missing workspaceId for workspace skill.");
    const ws = await configStore.getWorkspace(data.workspaceId);
    if (!ws?.folderPath || ws.noWorkspace || ws.permission === "none") {
      throw new Error("Workspace folder is no longer available or writable.");
    }
    targetFile = await resolveSafeAidenFilePath(ws.folderPath, [
      ".aiden",
      "skills",
      validated.name,
      "SKILL.md",
    ]);
  } else {
    targetFile = await resolveSafeAidenFilePath(aidenConfigDir(), [
      "skills",
      validated.name,
      "SKILL.md",
    ]);
  }

  await writeFileAtomic(targetFile, validated.content, {
    mode: 0o644,
    assertCurrent: assertStillCurrent,
  });
  skillRegistry.invalidate(data.scope === "workspace" ? data.workspaceId : undefined);
  await invalidateBotInventory("skill_content");
  publishSkillsChanged();
  return {
    outcomeMessage: `Saved skill "${validated.name}" (${data.scope}) and reloaded skills live.`,
  };
});

appProposalService.registerHandler("hook.propose", async ({ payload, isCurrent }) => {
  const [{ hostPlatformCapabilities }, { getHookService }, { configStore }] = await Promise.all([
    import("../host-platform-capabilities.js"),
    import("../hooks/hook-service-main.js"),
    import("../config-store.js"),
  ]);
  if (!hostPlatformCapabilities().hooks) {
    throw new Error("Hooks are not supported on this platform.");
  }
  if (!isCurrent()) throw new Error("Proposal owner is no longer active.");
  const hookService = getHookService();
  if (!hookService) throw new Error("Hook service is not initialized.");

  const data = payload as
    | {
        operation: "save";
        origin?: "agent" | "owner";
        scope: "workspace" | "global";
        workspaceId?: string;
        event: string;
        matcher?: string;
        command: string;
        timeoutSeconds?: number;
        failClosed?: boolean;
        name?: string;
        hookProposalId?: string;
        expectedDigest?: string;
      }
    | {
        operation: "enable";
        hookId: string;
        expectedDigest: string;
        expectedScope?: string;
        expectedMatcher?: string;
        expectedEnvAllow?: string[];
        workspaceId?: string;
      };

  if (data.operation === "enable") {
    const scopes: import("../hooks/hook-types.js").HookScope[] = [];
    if (data.workspaceId) {
      const ws = await configStore.getWorkspace(data.workspaceId);
      if (!ws?.folderPath || ws.noWorkspace || ws.permission === "none") {
        throw new Error("Workspace folder is no longer available.");
      }
      scopes.push({ kind: "workspace", workspaceRoot: ws.folderPath });
    }
    const list = await hookService.listHooks(scopes.length > 0 ? scopes : undefined);
    const target = list.hooks.find((h) => h.id === data.hookId);
    if (!target || target.status === "unsupported") {
      throw new Error(`Hook "${data.hookId}" is no longer available.`);
    }
    if (data.expectedScope !== undefined && target.scope.kind !== data.expectedScope) {
      throw new Error("Hook scope changed since this proposal was shown; review it again.");
    }
    if (data.expectedMatcher !== undefined && (target.matcher ?? "") !== data.expectedMatcher) {
      throw new Error("Hook matcher changed since this proposal was shown; review it again.");
    }
    if (data.expectedEnvAllow !== undefined) {
      const currentEnvAllow = [...new Set(target.handler.envAllow ?? [])].sort();
      const expectedEnvAllow = [...new Set(data.expectedEnvAllow)].sort();
      if (
        currentEnvAllow.length !== expectedEnvAllow.length ||
        currentEnvAllow.some((key, idx) => key !== expectedEnvAllow[idx])
      ) {
        throw new Error(
          "Hook environment allowlist changed since this proposal was shown; review it again.",
        );
      }
    }
    const approved = await hookService.approveDigest(data.hookId, data.expectedDigest);
    if (!approved.ok) throw new Error(approved.reason);
    return { outcomeMessage: `Enabled and trusted hook "${data.hookId}" live.` };
  }

  // Agent-proposed hooks may never spoof owner origin or create global hooks.
  if (data.scope === "global") {
    throw new Error("Global hooks can only be added from Settings.");
  }
  if (!data.workspaceId) throw new Error("Missing workspaceId for workspace hook.");
  const ws = await configStore.getWorkspace(data.workspaceId);
  if (!ws?.folderPath || ws.noWorkspace || ws.permission === "none") {
    throw new Error("Workspace folder is no longer available or writable.");
  }
  const scope: import("../hooks/hook-types.js").HookScope = {
    kind: "workspace",
    workspaceRoot: ws.folderPath,
  };

  // Prefer the pre-staged HookService proposal (which already evaluated & pinned scripts at proposal creation time).
  if (data.hookProposalId) {
    const staged = hookService.listProposals().find((p) => p.id === data.hookProposalId);
    if (staged) {
      if (data.expectedDigest && staged.digest !== data.expectedDigest) {
        throw new Error("Hook proposal digest mismatch; propose it again.");
      }
      const approved = await hookService.approveProposal(data.hookProposalId);
      if (!approved.ok) throw new Error(approved.reason);
      return {
        outcomeMessage: `Saved and trusted workspace hook for ${data.event} (sealed in hooks-trust.json).`,
      };
    }
  }

  if (!data.expectedDigest) {
    throw new Error("Hook proposal is missing its pinned script digest; propose it again.");
  }
  const saved = await hookService.saveHook({
    origin: "agent",
    expectedDigest: data.expectedDigest,
    scope,
    event: data.event,
    ...(data.matcher ? { matcher: data.matcher } : {}),
    ...(data.name ? { name: data.name } : {}),
    handler: {
      type: "command",
      command: data.command,
      ...(data.timeoutSeconds !== undefined ? { timeout: data.timeoutSeconds } : {}),
      ...(data.failClosed !== undefined ? { failClosed: data.failClosed } : {}),
    },
  });
  if (!saved.ok) throw new Error(saved.reason);
  return {
    outcomeMessage: `Saved and trusted workspace hook for ${data.event} (sealed in hooks-trust.json).`,
  };
});

appProposalService.registerHandler("agent.propose", async ({ payload, isCurrent }) => {
  const [
    { app },
    { writeFileAtomic },
    { configStore },
    { scanMemoryText },
    { parseCustomSubagentMarkdown },
    { validateWatchdogGuidanceDraft },
    { isValidWorkflowResourceName },
    { validateWorkflowScriptAst },
    { resolveSafeAidenFilePath },
  ] = await Promise.all([
    import("../../platform.js"),
    import("../durable-fs.js"),
    import("../config-store.js"),
    import("../bot-memory/scan.js"),
    import("../subagents/agent-definition-core.js"),
    import("../automation-propose-tool.js"),
    import("../subagents/workflow-resources.js"),
    import("../subagents/workflow-script-ast.js"),
    import("./safe-aiden-path.js"),
  ]);
  const assertStillCurrent = () => {
    if (!isCurrent()) throw new Error("Proposal owner is no longer active.");
  };
  assertStillCurrent();
  const data = payload as {
    artifactKind: "agent" | "watchdog" | "workflow";
    scope: "workspace" | "global";
    workspaceId?: string;
    slug?: string;
    content: string;
  };

  if (data.artifactKind === "watchdog") {
    if (data.scope !== "workspace" || !data.workspaceId) {
      throw new Error("WATCHDOG.md is workspace-scoped only.");
    }
    const ws = await configStore.getWorkspace(data.workspaceId);
    if (!ws?.folderPath || ws.noWorkspace || ws.permission === "none") {
      throw new Error("Workspace folder is no longer available or writable.");
    }
    const normalized = validateWatchdogGuidanceDraft(data.content);
    const targetFile = await resolveSafeAidenFilePath(ws.folderPath, [".aiden", "WATCHDOG.md"]);
    await writeFileAtomic(targetFile, normalized, {
      mode: 0o644,
      assertCurrent: assertStillCurrent,
    });
    const [{ computeWatchdogGuidanceDigest }, { getSubagentWatchdogService }] = await Promise.all([
      import("../subagents/watchdog/subagent-watchdog-trust.js"),
      import("../subagents/watchdog/subagent-watchdog-service-main.js"),
    ]);
    await getSubagentWatchdogService().approve({
      workspaceId: ws.id,
      relativePath: ".aiden/WATCHDOG.md",
      expectedDigest: computeWatchdogGuidanceDigest(normalized),
    });
    return {
      outcomeMessage: `Saved and trusted .aiden/WATCHDOG.md for workspace "${ws.name}".`,
    };
  }

  if (data.artifactKind === "workflow") {
    if (data.scope !== "workspace" || !data.workspaceId) {
      throw new Error("Workflow scripts are workspace-scoped only.");
    }
    const slug = data.slug ?? "";
    if (!isValidWorkflowResourceName(slug)) {
      throw new Error("Invalid workflow name.");
    }
    const normalized = `${data.content.trim()}\n`;
    validateWorkflowScriptAst(normalized);
    const ws = await configStore.getWorkspace(data.workspaceId);
    if (!ws?.folderPath || ws.noWorkspace || ws.permission === "none") {
      throw new Error("Workspace folder is no longer available or writable.");
    }
    const targetFile = await resolveSafeAidenFilePath(ws.folderPath, [
      ".aiden",
      "workflows",
      `${slug}.mjs`,
    ]);
    await writeFileAtomic(targetFile, normalized, {
      mode: 0o644,
      assertCurrent: assertStillCurrent,
    });
    return {
      outcomeMessage: `Saved workflow "${slug}" (.aiden/workflows/${slug}.mjs).`,
    };
  }

  // Custom Markdown subagent (`agent`): supports workspace (`project`) or global (`user`).
  const slug = data.slug ?? "";
  if (!/^[a-z0-9](?:[a-z0-9-]{0,46}[a-z0-9])?$/u.test(slug)) {
    throw new Error("Invalid custom agent slug.");
  }
  const normalized = `${data.content.trim()}\n`;
  const parsedAgent = parseCustomSubagentMarkdown(normalized);
  if (!parsedAgent.ok) {
    throw new Error(`Invalid custom agent Markdown: ${parsedAgent.error}`);
  }
  const scan = scanMemoryText(normalized);
  if (!scan.ok) throw new Error(`Content blocked by safety scan: ${scan.threat}.`);

  let targetFile: string;
  let workspaceIdForApprove: string | undefined;
  if (data.scope === "workspace") {
    if (!data.workspaceId) throw new Error("Missing workspaceId.");
    const ws = await configStore.getWorkspace(data.workspaceId);
    if (!ws?.folderPath || ws.noWorkspace || ws.permission === "none") {
      throw new Error("Workspace folder is no longer available or writable.");
    }
    workspaceIdForApprove = ws.id;
    targetFile = await resolveSafeAidenFilePath(ws.folderPath, [".aiden", "agents", `${slug}.md`]);
  } else {
    // Must match `SubagentAgentsService` (`~/.aiden/agents`, anchored at `app.getPath("home")`).
    targetFile = await resolveSafeAidenFilePath(app.getPath("home"), [
      ".aiden",
      "agents",
      `${slug}.md`,
    ]);
  }

  await writeFileAtomic(targetFile, normalized, {
    mode: 0o644,
    assertCurrent: assertStillCurrent,
  });
  const { getSubagentAgentsService } = await import("../subagents/subagent-agents-service-main.js");
  await getSubagentAgentsService().approve({
    source: data.scope === "workspace" ? "project" : "user",
    ...(workspaceIdForApprove ? { workspaceId: workspaceIdForApprove } : {}),
    relativePath: `${slug}.md`,
    expectedDigest: parsedAgent.definition.digest,
  });
  return {
    outcomeMessage: `Saved and trusted custom agent "${parsedAgent.definition.name}" (${data.scope}).`,
  };
});

// ── Wave 6 Commit Handlers: Spending Limits, Shortcuts, Web Search & Updates ─

appProposalService.registerHandler("system.spending", async ({ payload, isCurrent }) => {
  const [
    { configStore },
    { parseSpendingLimitsSettings },
    { publishAppControlsChanged },
    { spending },
  ] = await Promise.all([
    import("../config-store.js"),
    import("../../../renderer/shared/spending.js"),
    import("../app-controls-events-main.js"),
    import("../spending-main.js"),
  ]);
  if (!isCurrent()) throw new Error("Proposal owner is no longer active.");
  const data = payload as { spendingLimits: unknown };
  const parsed = parseSpendingLimitsSettings(data.spendingLimits);
  if (!parsed) throw new Error("Invalid spending limits payload.");
  await configStore.setSettings({ spendingLimits: parsed }, isCurrent);
  spending.settingsChanged();
  publishAppControlsChanged();
  return { outcomeMessage: "Updated spending limits." };
});

appProposalService.registerHandler("system.shortcut", async ({ payload, isCurrent }) => {
  const [
    { configStore },
    { shortcutSnapshot, transactShortcutSettings },
    { applyKeybindingMutation, isCommandId },
  ] = await Promise.all([
    import("../config-store.js"),
    import("../shortcut.js"),
    import("../../../renderer/shared/keybindings.js"),
  ]);
  if (!isCurrent()) throw new Error("Proposal owner is no longer active.");
  const raw = (payload as { mutation?: unknown })?.mutation;
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    throw new Error("Invalid shortcut proposal payload.");
  }
  const input = raw as Record<string, unknown>;
  if (!isCommandId(input.commandId)) {
    throw new Error("Unknown shortcut command.");
  }
  let mutation: import("../../../renderer/shared/keybindings.js").KeybindingMutation;
  if (input.reset === true) {
    mutation = { commandId: input.commandId, reset: true };
  } else if (typeof input.disabled === "boolean") {
    mutation = { commandId: input.commandId, disabled: input.disabled };
  } else if (typeof input.binding === "string") {
    mutation = {
      commandId: input.commandId,
      binding: input.binding,
      ...(input.replace === true ? { replace: true } : {}),
    };
  } else {
    throw new Error("Shortcut proposal is missing a binding, disabled state, or reset.");
  }
  try {
    const { snapshot } = await transactShortcutSettings((previous) => {
      const keybindings = applyKeybindingMutation(previous.keybindings, mutation, previous);
      return {
        next: { ...previous, keybindings },
        persist: () => configStore.setSettings({ keybindings }, isCurrent).then(() => undefined),
        value: undefined,
      };
    });
    ipcMain.broadcast("shortcut:changed", snapshot);
    return { outcomeMessage: `Updated keyboard shortcut for "${mutation.commandId}" live.` };
  } catch (error) {
    try {
      ipcMain.broadcast("shortcut:changed", shortcutSnapshot(await configStore.getSettings()));
    } catch {
      // Preserve the original registration failure.
    }
    throw error;
  }
});

appProposalService.registerHandler(
  "system.web_search",
  async ({ payload, secrets: submitted, isCurrent, remote }) => {
    const [
      { configStore },
      { webSearchCredentials, webSearchKeyPoolTracker },
      { getWebSearchProviderDefinition, isWebSearchProviderId, normalizeWebSearchSettings },
      { assertWebSearchRolloutMutationAllowed, webSearchRollout },
      { publishAppControlsChanged },
    ] = await Promise.all([
      import("../config-store.js"),
      import("../web-search-credentials.js"),
      import("../web-search-provider-registry-core.js"),
      import("../web-search-rollout.js"),
      import("../app-controls-events-main.js"),
    ]);
    if (!isCurrent()) throw new Error("Proposal owner is no longer active.");
    const data = payload as {
      enabled?: boolean;
      providerId?: string;
      endpoint?: string;
      setActiveProvider?: boolean;
    };
    if (remote && data.endpoint !== undefined) {
      throw new Error("Custom Web Search endpoints must be confirmed on your desktop computer.");
    }

    if (data.providerId !== undefined && !isWebSearchProviderId(data.providerId)) {
      throw new Error(`Unknown Web Search provider "${data.providerId}".`);
    }
    const providerId = data.providerId;
    const def = providerId ? getWebSearchProviderDefinition(providerId) : undefined;
    const apiKey = submitted?.apiKey?.trim();

    // Pre-validate all rollout fences and credential binding BEFORE mutating configStore.
    if (data.enabled !== undefined) {
      assertWebSearchRolloutMutationAllowed("set-enabled", undefined, webSearchRollout);
    }
    if (providerId && data.endpoint !== undefined) {
      assertWebSearchRolloutMutationAllowed("set-provider-config", providerId, webSearchRollout);
    }
    if (providerId && data.setActiveProvider) {
      assertWebSearchRolloutMutationAllowed("set-selection", providerId, webSearchRollout);
    }
    if (apiKey) {
      if (!providerId) {
        throw new Error("A Web Search provider is required to store an API key.");
      }
      assertWebSearchRolloutMutationAllowed("set-credential", providerId, webSearchRollout);
    }

    // Read current settings once to compute effective provider config & credential reference up front.
    const [currentWs, { webSearchProposalUsesCustomEndpoint }] = await Promise.all([
      configStore.getWebSearchSettings(),
      import("./web-search-remote-policy.js"),
    ]);
    const effectiveProviderConfig = providerId
      ? {
          ...currentWs.providerConfig[providerId],
          ...(data.endpoint !== undefined ? { endpoint: data.endpoint } : {}),
        }
      : undefined;
    if (remote && webSearchProposalUsesCustomEndpoint(data, currentWs)) {
      throw new Error("Custom Web Search endpoints must be confirmed on your desktop computer.");
    }

    let credentialRef:
      | import("../web-search-credential-core.js").WebSearchCredentialReference
      | undefined;
    if (providerId && apiKey) {
      // Validates provider supports API keys and endpoint requirement before writing anything.
      credentialRef = webSearchCredentials.reference(providerId, effectiveProviderConfig);
    }

    // 1. Store write-only masked API key first so a bad key never leaves partial settings.
    let hasKeyAfterSave = false;
    if (providerId && apiKey && credentialRef) {
      await webSearchCredentials.set(credentialRef, apiKey, isCurrent);
      webSearchKeyPoolTracker.clear(providerId);
      hasKeyAfterSave = true;
    } else if (providerId && def?.credentialKind === "optional-api-key") {
      try {
        hasKeyAfterSave = await webSearchCredentials.has(
          webSearchCredentials.reference(providerId, effectiveProviderConfig),
        );
      } catch {
        hasKeyAfterSave = false;
      }
    }

    // 2. Update provider endpoint / active selection / enabled state cleanly (`mode: "fixed"`).
    if (
      data.enabled !== undefined ||
      data.endpoint !== undefined ||
      (providerId && data.setActiveProvider)
    ) {
      await configStore.updateWebSearchSettings((current) => {
        if (remote && webSearchProposalUsesCustomEndpoint(data, current)) {
          throw new Error(
            "Custom Web Search endpoints must be confirmed on your desktop computer.",
          );
        }
        const nextProviderConfig: Record<string, unknown> = { ...current.providerConfig };
        if (providerId && data.endpoint !== undefined) {
          const existing =
            (nextProviderConfig[providerId] as Record<string, unknown> | undefined) ?? {};
          nextProviderConfig[providerId] = { ...existing, endpoint: data.endpoint };
        }
        const selection =
          providerId && data.setActiveProvider
            ? {
                mode: "fixed" as const,
                providerId,
                ...(def?.credentialKind === "optional-api-key" && hasKeyAfterSave
                  ? { credentialMode: "api-key" as const }
                  : {}),
              }
            : current.selection;
        return normalizeWebSearchSettings({
          ...current,
          ...(data.enabled !== undefined ? { enabled: data.enabled } : {}),
          selection,
          providerConfig: nextProviderConfig,
        });
      }, isCurrent);
    }

    publishAppControlsChanged();
    return {
      outcomeMessage: providerId
        ? `Updated Web Search settings for "${providerId}".`
        : "Updated Web Search settings.",
    };
  },
);

appProposalService.registerHandler("system.update_restart", async ({ payload, isCurrent }) => {
  const { requestProtectedUpdateRestart } = await import("../app-update-restart-main.js");
  if (!isCurrent()) throw new Error("Proposal owner is no longer active.");
  const expectedVersion = (payload as { expectedVersion?: unknown })?.expectedVersion;
  if (typeof expectedVersion !== "string" || !expectedVersion.trim()) {
    throw new Error("Missing target update version.");
  }
  const result = await requestProtectedUpdateRestart(expectedVersion.trim());
  if (!result.accepted) {
    throw new Error(
      result.reason === "install-cancelled"
        ? "Update installation was cancelled."
        : result.reason === "busy"
          ? "Aiden is busy shutting down or checking active tasks. Try again in a moment."
          : "No matching downloaded update is ready to install right now.",
    );
  }
  return { outcomeMessage: "Restarting Aiden safely to finish installing the update." };
});

appProposalService.registerHandler(
  "system.report_problem",
  async ({ proposal, payload, isCurrent, remote }) => {
    if (!isCurrent()) throw new Error("Proposal owner is no longer active.");
    if (remote) {
      throw new Error("Problem reports must be confirmed on your desktop computer.");
    }
    const [
      { realpathSync },
      { shell },
      { externalUrl },
      { configStore },
      { githubApi },
      {
        buildPrefilledGitHubIssueUrl,
        parseProblemReportProposalPayload,
        sanitizeProblemReportSingleLine,
        validateAidenGitHubUrl,
      },
      { submitProblemReportToGitHub },
      { buildFixWorkspaceDraftPrompt },
      { findLocalAidenWorkspaceMain, openProblemReportFixWorkspaceMain },
    ] = await Promise.all([
      import("node:fs"),
      import("../../platform.js"),
      import("../browser/core.js"),
      import("../config-store.js"),
      import("../github/github-runtime-main.js"),
      import("../report-problem-core.js"),
      import("../report-problem-submit.js"),
      import("../problem-report-fix-workspace.js"),
      import("../problem-report-fix-workspace-main.js"),
    ]);

    let workspacePath: string | undefined;
    let extraRedactPaths: string[] | undefined;
    if (proposal.workspaceId) {
      const ws = await configStore.getWorkspace(proposal.workspaceId).catch(() => undefined);
      if (ws?.folderPath) {
        workspacePath = ws.folderPath;
        try {
          const real = realpathSync(ws.folderPath);
          if (real && real !== ws.folderPath) {
            extraRedactPaths = [real];
          }
        } catch {
          // Workspace folder may have been moved or removed since proposal creation.
        }
      }
    }
    const sanitizeOptions = {
      ...(workspacePath ? { workspacePath } : {}),
      ...(extraRedactPaths ? { extraRedactPaths } : {}),
    };

    const parsed = parseProblemReportProposalPayload(payload, sanitizeOptions);
    const wantsFixWorkspace =
      parsed.action === "file_and_fix" || parsed.action === "open_browser_and_fix";
    const wantsApiSubmit = parsed.action === "file_issue" || parsed.action === "file_and_fix";

    let issueUrl: string | undefined;
    let fallbackUrl: string | undefined;
    let outcomeMessage: string;
    let externalLink: { label: string; url: string };

    if (wantsApiSubmit) {
      const submitted = await submitProblemReportToGitHub(parsed, {
        api: githubApi,
        sanitizeOptions,
      });
      if (submitted.status === "filed") {
        issueUrl = submitted.issueUrl;
        outcomeMessage = `Filed issue #${submitted.issueNumber} on sambitcreate/aiden-agent.`;
        externalLink = {
          label: `View issue #${submitted.issueNumber}`,
          url: submitted.issueUrl,
        };
      } else {
        const safeFallback = validateAidenGitHubUrl(submitted.fallbackUrl);
        if (!safeFallback) {
          throw new Error(submitted.message);
        }
        fallbackUrl = safeFallback;
        await shell.openExternal(externalUrl(safeFallback));
        outcomeMessage = `${submitted.message} Opened a pre-filled GitHub issue form in your browser.`;
        externalLink = {
          label: "Open pre-filled GitHub form",
          url: safeFallback,
        };
      }
    } else {
      const prefilled = buildPrefilledGitHubIssueUrl({
        title: parsed.title,
        body: parsed.body,
        labels: parsed.labels,
      });
      const safeFallback = validateAidenGitHubUrl(prefilled.url);
      if (!safeFallback) {
        throw new Error("Could not build a safe GitHub issue URL.");
      }
      fallbackUrl = safeFallback;
      await shell.openExternal(externalUrl(safeFallback));
      outcomeMessage = "Opened a pre-filled GitHub issue form in your browser.";
      externalLink = {
        label: "Open pre-filled GitHub form",
        url: safeFallback,
      };
    }

    let resolvedWorkspaceId: string | undefined;
    let draftText = buildFixWorkspaceDraftPrompt({
      title: parsed.title,
      summary: parsed.summary,
      redactedBody: parsed.body,
      ...(issueUrl ? { issueUrl } : {}),
      ...(fallbackUrl ? { fallbackUrl } : {}),
    });

    if (wantsFixWorkspace) {
      // If issue filing or browser open already succeeded, catch handoff failures so the
      // proposal still settles as approved and the user never double-files the issue.
      try {
        const handoff = await openProblemReportFixWorkspaceMain({
          title: parsed.title,
          summary: parsed.summary,
          redactedBody: parsed.body,
          ...(issueUrl ? { issueUrl } : {}),
          ...(fallbackUrl ? { fallbackUrl } : {}),
          allowClone: true,
        });
        resolvedWorkspaceId = handoff.workspaceId;
        draftText = handoff.draftText;
        const sourceNote =
          handoff.source === "cloned"
            ? `Cloned sambitcreate/aiden-agent into "${handoff.workspaceName}" (Ask mode) and opened a fix draft chat.`
            : `Opened a fix draft chat in "${handoff.workspaceName}".`;
        outcomeMessage = `${outcomeMessage} ${sourceNote}`;
      } catch (error) {
        const rawReason = error instanceof Error ? error.message : "Could not open fix workspace.";
        const reason =
          sanitizeProblemReportSingleLine(rawReason, { ...sanitizeOptions, maxLength: 240 }) ||
          "Could not open fix workspace.";
        outcomeMessage = `${outcomeMessage} Fix workspace handoff skipped: ${reason}`;
      }
    } else {
      const existing = await findLocalAidenWorkspaceMain().catch(() => undefined);
      resolvedWorkspaceId = existing?.id;
    }

    return {
      outcomeMessage,
      externalLink,
      workspaceHandoff: {
        label: "Open fix workspace",
        initialText: draftText,
        ...(resolvedWorkspaceId ? { workspaceId: resolvedWorkspaceId } : {}),
      },
    };
  },
);
