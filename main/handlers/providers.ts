import { peekLoadedSubsystem } from "../loaded-subsystems.js";
import { pendingLastWorkspace } from "../services/pending-last-workspace.js";
import { customModelThinkingLevels } from "../../renderer/shared/custom-model-options.js";
import { parseCompactionModelOverrides } from "../../renderer/shared/compaction.js";
// Provider configuration + API key IPC handlers. Thin — logic lives in services.

import { createTrustedIpc, ipcMain, logger } from "../platform.js";
import { noArgs, singleArg, tripleArgs, tupleArgs } from "../trusted-ipc-core.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";
import { PROVIDER_IPC_GROUP } from "./core-lazy-groups.js";
import { hostPlatformCapabilities } from "../services/host-platform-capabilities.js";
import {
  activeLinuxDictationHoldShortcut,
  bindLinuxDictationHoldShortcut,
  disableLinuxDictationHoldShortcut,
} from "../services/shortcut.js";
import { DictationHoldSettingsTransaction } from "../services/dictation-hold-settings.js";
import { configStore } from "../services/config-store.js";
import { canUseStoredProviderKey } from "../services/provider-key-policy.js";
import { secrets } from "../services/secrets.js";
import { listModels, testConnection } from "../services/models.js";
import {
  parseProviderAuthProviderId,
  parseProviderAuthResponseRequest,
  parseProviderAuthStartRequest,
} from "../services/provider-auth-flow-core.js";
import { providerAuthFlow } from "../services/provider-auth-flow.js";
import { providerAuthOwner } from "../services/provider-auth-owner.js";
import { providerRegistry } from "../services/provider-registry.js";
import { projectPiCatalogRefreshErrors } from "../services/pi-catalog-refresh.js";
import { isCustomProviderId } from "../services/custom-provider-id.js";
import { GOOGLE_PROVIDER_ID, parseGoogleThinkingSelection } from "../services/google-provider.js";
import {
  ANTHROPIC_PROVIDER_ID,
  parseAnthropicThinkingSelection,
} from "../services/anthropic-provider.js";
import {
  assertMutableProviderId,
  forwardCodexProviderStatusChanges,
} from "../services/provider-list-core.js";
import {
  appearanceEvents,
  applySettingsEffects,
} from "../services/settings-application-effects.js";
import { settingsEffectsFailureError } from "../../renderer/shared/settings-save-errors.js";
import {
  removeProviderWithCredentialCleanup,
  saveProviderWithCredentialRotation,
} from "../services/provider-credential-rotation.js";
import {
  normalizeProviderCredentialInput,
  providerConnectionSnapshot,
} from "../services/provider-credential-rotation-core.js";
import { listConfiguredProviders } from "../services/provider-list-main.js";
import { revealFutureProviderModelsOnce } from "../services/model-visibility-migration.js";
import {
  mcpProviderKeySharingIds,
  setMcpProviderKeySharing,
} from "../services/mcp-provider-auth.js";
import { createProviderKeySharingHandlers } from "./mcp-provider-auth.js";
import { invalidateBotRuntimeInventoryAuthority } from "../services/bot-runtime-inventory-lease.js";
import { modelsDevCacheRuntime, modelsDevCacheStatus } from "../services/models-dev-cache.js";
import { providerModelInfo } from "../services/provider-model-info.js";
import { listProvidersWithLegacyPiCredentialMigration } from "../services/legacy-pi-credential-migration.js";
import { createProviderCatalogHandlers } from "./provider-catalog-handlers.js";
import { asString } from "../shared/guards.js";
import { asProviderId, createProviderPayloadParser } from "./provider-payload.js";
import { parseSettingsPatch } from "./settings-patch.js";
import type { StoredProvider } from "../services/types.js";
import { MAX_CONFIG_ID_LENGTH } from "../services/types.js";
import { parseAppearanceConfig } from "../../renderer/shared/appearance.js";
import {
  normalizeProviderArtworkInput,
  persistableProviderArtwork,
} from "../services/provider-artwork.js";
import { isGenerationThinkingLevel } from "../../renderer/shared/generation-thinking.js";
import { isGeminiUsageScope } from "../../renderer/shared/gemini-usage-scope.js";
import { isGeminiTranscriptionModel } from "../../renderer/shared/voice-models.js";
import { reportApprovalModeChanged } from "../services/approval-gate/approval-analytics.js";
import { spending } from "../services/spending-main.js";
import { usageLimits } from "../services/usage-limit-main.js";

const parseProvider = createProviderPayloadParser({
  persistableArtwork: persistableProviderArtwork,
});

async function connectionKey(
  provider: StoredProvider,
  keyOverride: unknown,
): Promise<string | null> {
  // Keyless providers must never pull a stale stored secret into a connection
  // test merely because the provider ids happen to match. Discovery talks to
  // the HTTP endpoint directly, so it must send no compatibility token either.
  if (!provider.needsKey) return null;
  if (typeof keyOverride === "string" && keyOverride.trim()) return keyOverride.trim();

  const saved = await configStore.getProvider(provider.id);
  // A saved key is valid only for the saved endpoint/protocol. A draft with a
  // different endpoint must receive a newly typed key before it can be tested.
  if (!canUseStoredProviderKey(saved, provider)) return null;
  return secrets.getProviderKey(provider.id, JSON.stringify(providerConnectionSnapshot(provider)));
}

function replacementKey(value: unknown): string | null {
  return normalizeProviderCredentialInput(value);
}

/**
 * Save a provider and rotate its secret as one main-process operation. An
 * existing key is removed before a changed endpoint becomes usable, so a
 * renderer payload cannot redirect it to another host.
 */
async function saveProvider(
  provider: StoredProvider,
  keyOverride: unknown,
  isCurrent: () => boolean,
) {
  if (providerRegistry.isBuiltinProvider(provider.id)) {
    throw new Error(
      `${provider.label} is built into Aiden and has no editable endpoint configuration.`,
    );
  }
  if (!isCustomProviderId(provider.id)) {
    throw new Error(
      "Custom provider IDs are reserved by Aiden. Create a new custom connection instead.",
    );
  }
  assertMutableProviderId(provider.id);
  const replacement = provider.needsKey ? replacementKey(keyOverride) : null;
  return saveProviderWithCredentialRotation(provider, replacement, isCurrent);
}

async function listProviders() {
  const [providers, sharing] = await Promise.all([
    listConfiguredProviders(),
    mcpProviderKeySharingIds().catch(() => new Set<string>()),
  ]);
  return providers.map((provider) =>
    provider.isBuiltin && provider.credentialType === "api_key" && sharing.has(provider.id)
      ? { ...provider, connectorKeySharing: true }
      : provider,
  );
}

async function refreshProviderCatalogs(providerIds?: readonly string[], force = true) {
  const errors = await providerRegistry.refreshBuiltinCatalogs(providerIds, force);
  return {
    providers: await listProviders(),
    errors: projectPiCatalogRefreshErrors(errors),
  };
}

const linuxHoldSettings = new DictationHoldSettingsTransaction({
  active: activeLinuxDictationHoldShortcut,
  bind: bindLinuxDictationHoldShortcut,
  disable: disableLinuxDictationHoldShortcut,
});

export function registerProviderHandlers(): void {
  forwardCodexProviderStatusChanges(
    providerRegistry.codex,
    (channel, event) => ipcMain.broadcast(channel, event),
    () => invalidateBotRuntimeInventoryAuthority("provider_credential"),
  );

  const identity = (value: unknown) => value;

  bindTrustedIpcGroup(PROVIDER_IPC_GROUP, createTrustedIpc(), {
    "providers:list": {
      decode: noArgs,
      handle: async () => {
        const providers = await listProviders();
        // An earlier Hide all stops hiding models providers add later (once a
        // launch). Awaited so the window that asked reads the migrated settings.
        await revealFutureProviderModelsOnce(providers);
        return providers;
      },
    },
    "providers:normalizeArtwork": {
      decode: singleArg(identity),
      handle: (_event, input) => normalizeProviderArtworkInput(input),
    },
    "providers:auth:status": {
      decode: singleArg(parseProviderAuthProviderId),
      handle: async (_event, providerId) => providerAuthFlow.status(providerId),
    },
    "providers:auth:start": {
      decode: singleArg(parseProviderAuthStartRequest),
      handle: (event, request) => providerAuthFlow.start(providerAuthOwner(event), request),
    },
    "providers:auth:respond": {
      decode: singleArg(parseProviderAuthResponseRequest),
      handle: (event, request) => providerAuthFlow.respond(providerAuthOwner(event), request),
    },
    "providers:auth:cancel": {
      decode: singleArg(parseProviderAuthStartRequest),
      handle: (event, request) => providerAuthFlow.cancel(providerAuthOwner(event), request),
    },
    "providers:logout": {
      decode: singleArg(parseProviderAuthProviderId),
      handle: async (event, id) => {
        // Logout is a credential mutation, so reject requests queued by a document
        // that navigation or renderer replacement has already made stale.
        const owner = providerAuthOwner(event);
        const result = await providerAuthFlow.logout(id);
        // The opt-in belongs to the removed key; a later key must be opted in again.
        await setMcpProviderKeySharing(id, false, () => !owner.isDestroyed()).catch(
          () => undefined,
        );
        return result;
      },
    },
    "providers:validateOnboardingApiKey": {
      decode: tupleArgs(
        (providerIdValue) => {
          if (providerIdValue !== "openai" && providerIdValue !== "anthropic") {
            throw new Error("This provider does not support onboarding API-key validation.");
          }
          return providerIdValue as "openai" | "anthropic";
        },
        (keyValue) => {
          const key = normalizeProviderCredentialInput(keyValue);
          if (!key) throw new Error("Enter an API key before validating the connection.");
          return key;
        },
      ),
      handle: async (event, providerId, key) => {
        const owner = providerAuthOwner(event);
        return providerRegistry.validateAndStoreOnboardingApiKey(
          providerId,
          key,
          () => !owner.isDestroyed(),
        );
      },
    },
    "providers:save": {
      decode: tupleArgs(parseProvider, identity),
      handle: async (event, provider, keyOverride) => {
        const owner = providerAuthOwner(event);
        return saveProvider(provider, keyOverride, () => !owner.isDestroyed());
      },
    },
    "providers:remove": {
      decode: singleArg(asProviderId),
      handle: async (event, providerId) => {
        const owner = providerAuthOwner(event);
        if (providerRegistry.isBuiltinProvider(providerId)) {
          throw new Error("Providers built into Aiden cannot be removed.");
        }
        if (!isCustomProviderId(providerId)) {
          throw new Error("Only Aiden custom connections can be removed.");
        }
        assertMutableProviderId(providerId);
        await removeProviderWithCredentialCleanup(providerId, () => !owner.isDestroyed());
      },
    },
    // Optional keyOverride lets the user test a freshly typed key before saving it.
    "providers:test": {
      decode: tupleArgs(parseProvider, identity),
      handle: async (_event, provider, keyOverride) => {
        if (providerRegistry.isBuiltinProvider(provider.id)) {
          throw new Error("Providers built into Aiden use managed connection handling.");
        }
        if (!isCustomProviderId(provider.id)) {
          throw new Error("Only Aiden custom connections support endpoint tests.");
        }
        assertMutableProviderId(provider.id);
        const key = await connectionKey(provider, keyOverride);
        return testConnection(provider, key);
      },
    },
    "providers:listModels": {
      decode: tupleArgs(parseProvider, identity),
      handle: async (_event, provider, keyOverride) => {
        if (providerRegistry.isBuiltinProvider(provider.id)) {
          throw new Error("Providers built into Aiden use managed model discovery.");
        }
        if (!isCustomProviderId(provider.id)) {
          throw new Error("Only Aiden custom connections support endpoint model discovery.");
        }
        assertMutableProviderId(provider.id);
        const key = await connectionKey(provider, keyOverride);
        return listModels(provider, key);
      },
    },
    ...createProviderKeySharingHandlers({
      owner: providerAuthOwner,
      set: setMcpProviderKeySharing,
    }),
    ...createProviderCatalogHandlers({
      providerAuthOwner,
      isBuiltinProvider: (providerId) => providerRegistry.isBuiltinProvider(providerId),
      refreshProviderCatalogs,
      modelsDev: modelsDevCacheRuntime,
      modelsDevStatus: modelsDevCacheStatus,
      modelInfo: providerModelInfo,
    }),
    "settings:previewAppearance": {
      decode: singleArg(parseAppearanceConfig),
      handle: async (_event, appearance) => appearanceEvents.preview(appearance),
    },
    "settings:setGoogleThinking": {
      decode: tupleArgs(identity, identity),
      handle: async (_event, modelIdValue, levelValue) => {
        await providerRegistry.ensureBuiltinCatalogs();
        const selection = parseGoogleThinkingSelection(modelIdValue, levelValue, (modelId) =>
          providerRegistry.getBuiltinModel(GOOGLE_PROVIDER_ID, modelId),
        );
        return configStore.setGoogleThinkingLevel(selection.modelId, selection.level);
      },
    },
    "settings:setCodexThinking": {
      decode: tupleArgs(identity, identity),
      handle: async (_event, modelIdValue, levelValue) => {
        const selection = providerRegistry.codex.parseThinkingSelection(modelIdValue, levelValue);
        return configStore.setCodexThinkingLevel(selection.modelId, selection.level);
      },
    },
    "settings:setCompactionModelBudget": {
      decode: tupleArgs((modelKeyValue) => {
        if (typeof modelKeyValue !== "string")
          throw new Error("Choose an exact provider/model for the compaction budget.");
        return modelKeyValue;
      }, identity),
      handle: async (_event, modelKeyValue, budgetValue) => {
        if (budgetValue === null || budgetValue === undefined)
          return configStore.setCompactionModelBudget(modelKeyValue, undefined);
        const parsed = parseCompactionModelOverrides({ [modelKeyValue]: budgetValue });
        return configStore.setCompactionModelBudget(modelKeyValue, parsed[modelKeyValue]);
      },
    },
    "settings:setAnthropicThinking": {
      decode: tupleArgs(identity, identity),
      handle: async (_event, modelIdValue, levelValue) => {
        await providerRegistry.ensureBuiltinCatalogs();
        const selection = parseAnthropicThinkingSelection(modelIdValue, levelValue, (modelId) =>
          providerRegistry.getBuiltinModel(ANTHROPIC_PROVIDER_ID, modelId),
        );
        return configStore.setAnthropicThinkingLevel(selection.modelId, selection.level);
      },
    },
    "settings:setProviderThinking": {
      decode: tripleArgs(
        asProviderId,
        (modelIdValue) => {
          const modelId = asString(modelIdValue, "modelId");
          if (modelId.length > MAX_CONFIG_ID_LENGTH) {
            throw new Error("Invalid provider thinking selection.");
          }
          return modelId;
        },
        (levelValue) => {
          if (!isGenerationThinkingLevel(levelValue)) {
            throw new Error("Invalid provider thinking selection.");
          }
          return levelValue;
        },
      ),
      handle: async (_event, providerId, modelId, levelValue) => {
        await providerRegistry.ensureBuiltinCatalogs();
        const builtin = providerRegistry.builtinProvider(providerId);
        const custom = builtin ? undefined : await configStore.getProvider(providerId);
        const levels =
          builtin?.modelMetadata?.[modelId]?.thinkingLevels ??
          (custom?.kind === "openai" && custom.models.includes(modelId)
            ? customModelThinkingLevels(custom.modelMetadata?.[modelId]?.overrides)
            : undefined);
        if (!levels?.includes(levelValue)) {
          throw new Error("This thinking level is not supported by the selected model.");
        }
        return configStore.setProviderThinkingLevel(providerId, modelId, levelValue);
      },
    },
    "settings:setModelVisibility": {
      decode: tripleArgs(
        asProviderId,
        (modelIdValue) => {
          const modelId = asString(modelIdValue, "modelId");
          if (modelId.length > MAX_CONFIG_ID_LENGTH) {
            throw new Error("Invalid model visibility request.");
          }
          return modelId;
        },
        (hiddenValue) => {
          if (typeof hiddenValue !== "boolean") {
            throw new Error("Invalid model visibility request.");
          }
          return hiddenValue;
        },
      ),
      handle: async (_event, providerId, modelId, hiddenValue) =>
        configStore.setModelVisibility(providerId, modelId, hiddenValue),
    },
    "settings:showAllProviderModels": {
      decode: singleArg(asProviderId),
      handle: async (_event, providerId) => configStore.showAllProviderModels(providerId),
    },
    "settings:hideAllProviderModels": {
      decode: singleArg(asProviderId),
      handle: async (_event, providerId) => {
        // Hide what the provider lists now, read here rather than from the renderer;
        // models it adds later start shown.
        const provider = (await listProviders()).find((candidate) => candidate.id === providerId);
        if (!provider) throw new Error("This provider is no longer set up.");
        return configStore.hideAllProviderModels(providerId, provider.models);
      },
    },
    "settings:setGeminiVoiceSetup": {
      decode: tupleArgs(
        (scopeValue) => {
          if (!isGeminiUsageScope(scopeValue)) {
            throw new Error("Invalid Gemini voice setup.");
          }
          return scopeValue;
        },
        (modelValue) => {
          if (typeof modelValue !== "string") {
            throw new Error("Invalid Gemini voice setup.");
          }
          if (!isGeminiTranscriptionModel(modelValue)) {
            throw new Error("Choose a supported Gemini transcription model.");
          }
          return modelValue;
        },
      ),
      handle: async (_event, scopeValue, modelValue) => {
        await listProvidersWithLegacyPiCredentialMigration({ includeProviders: false });
        if (!(await providerRegistry.getBuiltinRequestAuth(GOOGLE_PROVIDER_ID))) {
          throw new Error("Add a Google API key in Providers before enabling Gemini voice.");
        }
        return configStore.setGeminiVoiceSetup(scopeValue, modelValue);
      },
    },
    "settings:setGeminiUsageScope": {
      decode: singleArg((scopeValue) => {
        if (!isGeminiUsageScope(scopeValue)) {
          throw new Error("Invalid Gemini usage scope.");
        }
        return scopeValue;
      }),
      handle: async (_event, scopeValue) => {
        await listProvidersWithLegacyPiCredentialMigration({ includeProviders: false });
        if (!(await providerRegistry.getBuiltinRequestAuth(GOOGLE_PROVIDER_ID))) {
          throw new Error("Add a Google API key in Providers before updating Gemini access.");
        }
        return configStore.setGeminiUsageScope(scopeValue);
      },
    },
    // The Agent Slider lives in the portable config.json, so it has its own
    // call rather than straddling both stores inside settings:set.
    "settings:setAgentSlider": {
      decode: singleArg(identity),
      handle: async (_event, slider) => configStore.setAgentSlider(slider),
    },
    "settings:setSubagentModels": {
      decode: singleArg(identity),
      handle: async (_event, value) => configStore.setSubagentModels(value),
    },
    "settings:setSubagentWatchdog": {
      decode: singleArg(identity),
      handle: async (_event, value) => configStore.setSubagentWatchdog(value),
    },
    // The first-run seed: writes only when config.json holds no slider at all.
    "settings:seedAgentSlider": {
      decode: singleArg(identity),
      handle: async (_event, slider) => configStore.seedAgentSlider(slider),
    },
    "settings:set": {
      decode: singleArg(identity),
      handle: async (_event, patch) => {
        const { settings: next, approvalModeChanged } = parseSettingsPatch(patch, process.platform);
        const approvalModeBefore = approvalModeChanged
          ? (await configStore.getSettings()).approvalMode
          : undefined;
        const pendingWorkspaceToken =
          next.lastWorkspaceId !== undefined
            ? pendingLastWorkspace.beginWrite(next.lastWorkspaceId)
            : undefined;
        if (pendingWorkspaceToken !== undefined) {
          ipcMain.broadcast("settings:controls-changed", {});
        }
        let saved: import("../services/types.js").AppSettings;
        try {
          saved =
            process.platform === "linux" && next.dictationHoldToTalk !== undefined
              ? await linuxHoldSettings.apply(next.dictationHoldToTalk, (isCurrent) =>
                  configStore.setSettings(next, isCurrent),
                )
              : await configStore.setSettings(next);
        } finally {
          if (pendingWorkspaceToken !== undefined) {
            pendingLastWorkspace.settleWrite(pendingWorkspaceToken);
          }
        }
        try {
          await applySettingsEffects(saved, next);
        } catch (error) {
          // The write is already durable. Mark the rejection so the renderer keeps
          // the persisted value and reports a partially-applied save instead of
          // rolling the control back as if nothing was stored.
          throw settingsEffectsFailureError(error);
        }
        if (next.quickChatKeepOpenOnBlur !== undefined) {
          peekLoadedSubsystem("quickChatWindow")?.syncQuickChatSettings(saved);
        }
        if (
          (next.botBubblesEnabled !== undefined || next.botBubblesFloatOverApps !== undefined) &&
          hostPlatformCapabilities().bots
        ) {
          // Loaded on demand: the bubble service pulls in the Bot application service.
          void import("../services/bot-bubbles/bot-bubbles-main.js")
            .then(({ botBubbleService }) => botBubbleService().syncSettings(saved))
            .catch((error: unknown) =>
              logger.warn("bot-bubbles", "Could not apply the Bot bubble settings.", error),
            );
        }
        if (next.quickChatDefaultPersistence !== undefined) {
          ipcMain.broadcast("settings:controls-changed", {});
        }
        if (approvalModeChanged)
          reportApprovalModeChanged("global", approvalModeBefore, saved.approvalMode);
        if (next.spendingLimits !== undefined) spending.settingsChanged();
        if (next.usageLimitWaitHours !== undefined) void usageLimits.waitSettingChanged();
        return saved;
      },
    },
  });
}
