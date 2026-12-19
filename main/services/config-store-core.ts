import {
  compactionEngineFrom,
  isCompactionEngine,
  parseCompactionModelOverrides,
  type CompactionEngine,
  type CompactionModelBudget,
  type CompactionModelOverrides,
} from "../../renderer/shared/compaction.js";
import { isRecord } from "../shared/guards.js";
import { validateLocalClassifierPreference } from "../../renderer/shared/local-classifier.js";
import { isUsageLimitWaitHours } from "../../renderer/shared/usage-limits.js";
import { parseSpendingLimitsSettings } from "../../renderer/shared/spending.js";
import { randomBytes } from "node:crypto";
import {
  getPresetVariant,
  normalizeAppearanceConfig,
  parseAppearanceConfig,
  type ThemePresetId,
} from "../../renderer/shared/appearance.js";
import { appControlPolicy, appControlRevision, type AppControlState } from "./app-controls-core.js";
import { parseSubagentModelSettingsStrict } from "./subagents/subagent-model-selection.js";
import { parseSubagentWatchdogSettingsStrict } from "./subagents/watchdog/subagent-watchdog-settings.js";
import {
  parseAppControlOperation,
  parseNewChatModelValue,
  type AppControlOperation,
} from "../../renderer/shared/app-controls.js";
// Custom-provider configuration + lightweight app settings persistence.
// Pi built-ins are derived from its runtime registry, not seeded into this file.
//
// This is the read/write API the rest of the app calls. Behind it the data is
// split four ways (see portable-config-core.ts): provider intent, aliases, MCP
// servers, and skills are portable and live in ~/.aiden/config.json; workspaces
// and seeding markers are machine-local; so are UI settings and the model
// discovery cache. Callers see none of that.
//
// Platform-independent: the stores and the keychain are injected, so the routing
// and the seeding order are exercisable without Electron. config-store.ts binds
// the real ones.

import * as path from "node:path";
import {
  composeStoredProvider,
  emptyPortableConfig,
  splitStoredProvider,
  isPortableProviderList,
  isProviderAliasMap,
  isProvisionedWorktreeFile,
  isWorktreeIndex,
  isMcpServerList,
  withoutRetiredMcpServers,
  retiredMcpServerIds,
  isSkillList,
  mergeProviderModelCacheEntries,
  providerAliasSourcesAreInactive,
  resolveProviderAlias,
  resolvedProviderAliasRoutes,
  runtimeSettingsFrom,
  portableAgentSlider,
  type PortableConfigShape,
  type PortableConfigStores,
  type ProviderModelCacheEntry,
  type ProviderModelCacheShape,
  type SettingsShape,
} from "./portable-config-core.js";
import {
  PROVIDER_LEGACY_QUARANTINE_BINDING_PREFIX,
  PROVIDER_LEGACY_QUARANTINE_KEY_PREFIX,
} from "./secret-map-core.js";
import { parseTtsSettingsDocument } from "./tts/settings.js";
import { normalizeTtsSettings, type TtsSettingsV1 } from "../../renderer/shared/tts.js";
import {
  migratePiProviderConfig,
  needsLegacyGooglePresetCatalog,
} from "./provider-config-migration-core.js";
import { providerConnectionSnapshot } from "./provider-credential-rotation-core.js";
import {
  mergeGoogleThinkingPreference,
  type GoogleThinkingLevel,
} from "../../renderer/shared/google-thinking.js";
import {
  mergeCodexThinkingPreference,
  type CodexThinkingLevel,
} from "../../renderer/shared/codex-thinking.js";
import {
  mergeAnthropicThinkingPreference,
  type AnthropicThinkingLevel,
} from "../../renderer/shared/anthropic-thinking.js";
import { mergeProviderThinkingPreference } from "../../renderer/shared/provider-thinking.js";
import {
  isGenerationThinkingLevel,
  type GenerationThinkingLevel,
} from "../../renderer/shared/generation-thinking.js";
import {
  parseAgentSliderPatch,
  remapAgentSliderProvider,
  type AgentSliderSettings,
} from "../../renderer/shared/agent-slider.js";
import {
  GOOGLE_PROVIDER_ID,
  migrateLegacyPiProviderId,
} from "../../renderer/shared/google-provider.js";
import {
  hideAllProviderModels,
  hidesFutureModels,
  revealFutureProviderModels,
  remapHiddenModelProvider,
  withModelVisibility,
  withoutProviderVisibility,
} from "../../renderer/shared/model-visibility.js";
import {
  remapPinnedModelsProvider,
  remapRecentModelsProvider,
  withoutProviderPinnedModels,
  withoutProviderRecentModels,
} from "../../renderer/shared/model-preferences.js";
import { hiddenModelsForGeminiScope } from "../../renderer/shared/gemini-usage-scope.js";
import { ASSISTANT_WORKSPACE_ID } from "../../renderer/shared/assistant.js";
import { workspaceCapabilityFields } from "./workspace-capabilities.js";
import {
  freshWebSearchSettings,
  migrateWebSearchSettingsWithReport,
  parseWebSearchSettings,
  normalizeWebSearchSettings,
  type WebSearchSettingsV2,
} from "./web-search-provider-registry-core.js";
import {
  defaultWebFetchSettings,
  parseWebFetchSettings,
  type WebFetchSettingsV1,
} from "../../renderer/shared/web-fetch-settings.js";
import { parseAnalyticsState, type AnalyticsState } from "./analytics/analytics-consent.js";
import {
  approvalModeAfterUpgrade,
  parseApprovalMode,
  parseWorkspaceMacGrants,
} from "../../renderer/shared/approval-mode.js";
import { resetLegacyPiCredentialMigration } from "./legacy-pi-credential-migration-core.js";
import type {
  AppSettings,
  McpServer,
  Provider,
  Skill,
  StoredProvider,
  Workspace,
} from "./types.js";

/** The slice of the keychain store this module needs. See secrets.ts. */
export interface SecretsPort {
  hasKey(providerId: string): Promise<boolean>;
  getProviderKey?(providerId: string, binding: string): Promise<string | null>;
  deleteKey(providerId: string, isCurrent?: () => boolean): Promise<void>;
  /** Explicit removal: also drops the provider's recovery quarantines. */
  deleteProviderKeyWithQuarantine(providerId: string): Promise<void>;
  migrateKeys(migrate: (keys: Record<string, unknown>) => boolean): Promise<void>;
  migrateProviderKeysWithBindings(
    migrations: ReadonlyArray<{
      legacyProviderId: string;
      providerId: string;
      binding: string;
    }>,
  ): Promise<boolean>;
}

/** Every install starts with one folderless workspace so chats have a home. */
const DEFAULT_WORKSPACE_ID = "default";
function defaultWorkspace(): Workspace {
  const now = Date.now();
  return {
    id: DEFAULT_WORKSPACE_ID,
    name: "Workspace",
    permission: "ask",
    createdAt: now,
    updatedAt: now,
  };
}

const PERMISSIONS = new Set(["full", "ask", "none"]);

/** Point every Agent Slider stop at its provider's current id, as `lastProviderId` is. */
function withResolvedStopProviders(
  slider: AgentSliderSettings,
  resolve: (id: string) => string,
): AgentSliderSettings {
  return {
    ...slider,
    stops: slider.stops.map((stop) =>
      stop.providerId ? { ...stop, providerId: resolve(stop.providerId) } : stop,
    ),
  };
}

function ownRecordEntry<T>(record: Readonly<Record<string, T>>, key: string): T | undefined {
  return Object.prototype.hasOwnProperty.call(record, key) ? record[key] : undefined;
}

function setRecordEntry<T>(record: Record<string, T>, key: string, value: T): void {
  Object.defineProperty(record, key, {
    value,
    enumerable: true,
    configurable: true,
    writable: true,
  });
}

function providerAliasRoutes(
  aliases: Readonly<Record<string, string>>,
): Array<readonly [source: string, target: string]> {
  return resolvedProviderAliasRoutes(aliases)
    .sort((left, right) => left[2] - right[2])
    .map(([source, target]) => [source, target] as const);
}

function normalizePortableConfig(value: unknown): {
  config: PortableConfigShape;
  unsafe: boolean;
} {
  if (!isRecord(value)) return { config: emptyPortableConfig(), unsafe: true };

  let unsafe = false;
  const has = (key: string) => Object.prototype.hasOwnProperty.call(value, key);
  const providers = value.providers;
  let safeProviders: PortableConfigShape["providers"] = [];
  if (!has("providers")) {
    safeProviders = [];
  } else if (isPortableProviderList(providers)) {
    safeProviders = providers;
  } else {
    unsafe = true;
  }

  const aliases = value.providerIdAliases;
  let safeAliases = !has("providerIdAliases")
    ? {}
    : isProviderAliasMap(aliases)
      ? aliases
      : ((unsafe = true), {});
  if (!providerAliasSourcesAreInactive(safeAliases, safeProviders)) {
    unsafe = true;
    safeAliases = {};
  }

  const mcpServers = withoutRetiredMcpServers(value.mcpServers);
  const safeMcpServers = !has("mcpServers")
    ? []
    : isMcpServerList(mcpServers)
      ? mcpServers
      : ((unsafe = true), []);
  const skills = value.skills;
  const safeSkills = !has("skills") ? [] : isSkillList(skills) ? skills : ((unsafe = true), []);

  return {
    config: {
      ...structuredClone(value),
      providers: safeProviders,
      providerIdAliases: safeAliases,
      mcpServers: safeMcpServers,
      skills: safeSkills,
    } as PortableConfigShape,
    unsafe,
  };
}

function normalizeWorkspace(workspace: Workspace): Workspace {
  // Only a literal `true` marks a scratch or No workspace record; anything else is dropped.
  const {
    scratch,
    noWorkspace,
    disabledSkills,
    disabledMcpServerIds,
    approvalMode,
    macGrants,
    ...w
  } = workspace;
  return {
    ...w,
    ...(scratch === true ? { scratch } : {}),
    ...(noWorkspace === true ? { noWorkspace } : {}),
    name: w.name.trim() || "Workspace",
    permission: PERMISSIONS.has(w.permission) ? w.permission : "ask",
    ...(parseApprovalMode(approvalMode) ? { approvalMode: parseApprovalMode(approvalMode) } : {}),
    ...(parseWorkspaceMacGrants(macGrants)
      ? { macGrants: parseWorkspaceMacGrants(macGrants) }
      : {}),
    ...(typeof w.memoryEnabled === "boolean" ? { memoryEnabled: w.memoryEnabled } : {}),
    // No workspace chats always use the global skills and connectors.
    ...(noWorkspace === true
      ? {}
      : workspaceCapabilityFields({ disabledSkills, disabledMcpServerIds })),
    managedWorktree:
      w.managedWorktree &&
      typeof w.managedWorktree.repositoryPath === "string" &&
      path.isAbsolute(w.managedWorktree.repositoryPath) &&
      typeof w.managedWorktree.worktreePath === "string" &&
      path.isAbsolute(w.managedWorktree.worktreePath) &&
      typeof w.managedWorktree.branch === "string" &&
      typeof w.managedWorktree.createdFromHead === "string" &&
      (w.managedWorktree.worktreeGitDir === undefined ||
        (typeof w.managedWorktree.worktreeGitDir === "string" &&
          path.isAbsolute(w.managedWorktree.worktreeGitDir)))
        ? {
            ...(typeof w.managedWorktree.sourceWorkspaceId === "string" &&
            w.managedWorktree.sourceWorkspaceId.trim().length > 0
              ? { sourceWorkspaceId: w.managedWorktree.sourceWorkspaceId }
              : {}),
            repositoryPath: w.managedWorktree.repositoryPath,
            worktreePath: w.managedWorktree.worktreePath,
            branch: w.managedWorktree.branch,
            ...(typeof w.managedWorktree.worktreeGitDir === "string"
              ? { worktreeGitDir: w.managedWorktree.worktreeGitDir }
              : {}),
            ...(typeof w.managedWorktree.ownershipToken === "string"
              ? { ownershipToken: w.managedWorktree.ownershipToken }
              : {}),
            ...(isWorktreeIndex(w.managedWorktree.worktreeDevice)
              ? { worktreeDevice: w.managedWorktree.worktreeDevice }
              : {}),
            ...(isWorktreeIndex(w.managedWorktree.worktreeInode)
              ? { worktreeInode: w.managedWorktree.worktreeInode }
              : {}),
            createdFromHead: w.managedWorktree.createdFromHead,
            ...(Array.isArray(w.managedWorktree.provisionedFiles)
              ? {
                  provisionedFiles: w.managedWorktree.provisionedFiles
                    .filter(isProvisionedWorktreeFile)
                    .slice(0, 4_096),
                }
              : {}),
          }
        : undefined,
    folderPath:
      typeof w.folderPath === "string" && path.isAbsolute(w.folderPath) ? w.folderPath : undefined,
  };
}

function hasProviderCache(
  entry: ProviderModelCacheEntry | undefined,
): entry is ProviderModelCacheEntry {
  return entry?.models !== undefined || entry?.modelMetadata !== undefined;
}

/** Parsed compaction preferences; invalid stored overrides read as absent, as in `getSettings`. */
export type CompactionSettingsSnapshot = Readonly<{
  compactionEngine: CompactionEngine;
  compactionModelOverrides: CompactionModelOverrides | undefined;
}>;

/** Notify change listeners; a throwing listener never fails the write that triggered it. */
function notifyListeners(listeners: ReadonlySet<() => void>): void {
  for (const listener of [...listeners]) {
    try {
      listener();
    } catch {
      // Observers are best-effort signals.
    }
  }
}

export function createConfigStore(
  configStores: PortableConfigStores,
  secrets: SecretsPort,
  reportDeferredError: (area: string, error: unknown) => void = () => undefined,
) {
  const { portable, settings: settingsStore, local: localStore, modelCache } = configStores;
  const workspaceListeners = new Set<() => void>();
  let seedPromise: Promise<boolean> | null = null;
  let secretMigrationAliases: Array<readonly [source: string, target: string]> = [];
  let secretMigrationTargets: Array<Readonly<{ id: string; binding: string }>> = [];
  let secretMigrationComplete = false;
  // Unresolved (not failed) records wait for the next launch; a thrown
  // keychain error still retries on the next read.
  let secretMigrationDeferred = false;
  let secretMigrationPromise: Promise<void> | null = null;
  // TTS settings revision: monotonic per session, seeded randomly so a restart
  // can never alias an older revision. Used for renderer compare-and-set.
  let ttsSettingsRevisionCounter = 0;
  const ttsSettingsRevisionSeed = randomBytes(8).toString("hex");
  const nextTtsSettingsRevision = (): string =>
    `tts-${ttsSettingsRevisionSeed}-${(ttsSettingsRevisionCounter += 1)}`;

  async function portableConfigSafeForCredentialReconciliation(
    reloadFromDisk: boolean,
  ): Promise<boolean> {
    if (!(await ensureSeeded())) return false;
    if (reloadFromDisk) {
      // A prior config mutation may have failed after publication. Restart
      // journals must decide from authoritative disk bytes, never cache.
      await portable.reload();
    }
    if (await portable.loadedFromCorruptFile()) return false;
    return !normalizePortableConfig(await portable.load()).unsafe;
  }

  async function attemptSecretMigration(): Promise<void> {
    if (secretMigrationComplete || secretMigrationDeferred) return;
    if (!secretMigrationPromise) {
      secretMigrationPromise = (async () => {
        let unresolved = false;
        const customAliasSources = new Set(secretMigrationAliases.map(([legacyId]) => legacyId));
        const bindingByTarget = new Map(
          secretMigrationTargets.map((target) => [target.id, target.binding]),
        );
        const migrations = secretMigrationAliases.flatMap(([legacyProviderId, providerId]) => {
          const binding = bindingByTarget.get(providerId);
          return binding === undefined ? [] : [{ legacyProviderId, providerId, binding }];
        });
        if (
          migrations.length !== secretMigrationAliases.length ||
          !(await secrets.migrateProviderKeysWithBindings(migrations))
        ) {
          unresolved = true;
        }
        await secrets.migrateKeys((keys) => {
          let changed = false;
          const legacyGoogleKey = ownRecordEntry(keys, "gemini");
          if (legacyGoogleKey !== undefined && !customAliasSources.has("gemini")) {
            if (typeof legacyGoogleKey !== "string") {
              unresolved = true;
              return false;
            }
            const currentGoogleKey = ownRecordEntry(keys, GOOGLE_PROVIDER_ID);
            const quarantineKeyId = `${PROVIDER_LEGACY_QUARANTINE_KEY_PREFIX}gemini`;
            if (currentGoogleKey === undefined) {
              setRecordEntry(keys, GOOGLE_PROVIDER_ID, legacyGoogleKey);
            } else if (
              typeof currentGoogleKey === "string" &&
              ownRecordEntry(keys, quarantineKeyId) === undefined &&
              ownRecordEntry(keys, `${PROVIDER_LEGACY_QUARANTINE_BINDING_PREFIX}gemini`) ===
                undefined
            ) {
              // The current google key wins; the superseded one stays
              // recoverable but can no longer reach any provider.
              setRecordEntry(keys, quarantineKeyId, legacyGoogleKey);
            } else {
              unresolved = true;
              return changed;
            }
            delete keys.gemini;
            changed = true;
          }
          return changed;
        });
        if (unresolved) {
          // The same records give the same outcome, so later reads in this
          // process neither re-run the keychain migration nor re-report it.
          secretMigrationDeferred = true;
          reportDeferredError(
            "provider-secret-migration",
            new Error("Legacy provider credentials contain unresolved future-version records."),
          );
        } else {
          secretMigrationComplete = true;
        }
      })()
        .catch((error: unknown) => {
          reportDeferredError("provider-secret-migration", error);
        })
        .finally(() => {
          secretMigrationPromise = null;
        });
    }
    await secretMigrationPromise;
  }

  /**
   * Materialize the v2 Web Search preference exactly once during config
   * seeding. This is deliberately a local JSON/keychain operation: no
   * provider adapter or network path is reachable from startup migration.
   */
  async function ensureWebSearchSettings(): Promise<void> {
    const document = await settingsStore.load();
    // A malformed settings file is user-owned. Existing config-store behavior
    // is to expose safe defaults while refusing every write until the file is
    // repaired; Web Search migration must preserve that invariant.
    if (await settingsStore.loadedFromCorruptFile()) return;
    const hasWebSearch = Object.prototype.hasOwnProperty.call(document.settings, "webSearch");
    if (hasWebSearch) {
      // The settings normalizer canonicalizes supported v2 documents and keeps
      // unsupported/future values verbatim. Do not reinterpret a present value
      // as legacy absence: an older build must never overwrite preferences it
      // cannot understand during startup.
      return;
    }

    const local = await localStore.load();
    const profileKind =
      local.webSearchProfileKind ??
      (typeof local.aidenDirMigratedAt === "number"
        ? "upgrade"
        : local.seeded === false
          ? "fresh"
          : "upgrade");
    const migration = migrateWebSearchSettingsWithReport({
      exaEnabled: document.settings.exaEnabled,
      hasExaKey: await secrets.hasKey("exa"),
      evidence: {
        profileKind,
        seeded: local.seeded,
        hasPersistedProfile: profileKind === "upgrade",
        settingsFileExists: (await settingsStore.loadedDiskContents()) !== null,
        onboarding: document.settings.onboarding,
      },
    });
    await settingsStore.update((next) => {
      next.settings.webSearch = migration.settings;
    });
  }

  /**
   * The approval mode on the first start of a release with modes (§7,
   * deviation a): an install already in use gets Ask, never Auto; a fresh
   * one stays unset and follows a usable model to Auto. Local JSON only.
   */
  async function ensureApprovalModeSettings(): Promise<void> {
    if (await settingsStore.loadedFromCorruptFile()) return;
    const { settings } = await settingsStore.load();
    if (settings.approvalModeOrigin === "fresh" || settings.approvalModeOrigin === "upgrade")
      return;
    const local = await localStore.load();
    // Read the outcome raw: an earlier release may have stored an older
    // onboarding version that today's parser no longer accepts.
    const onboardingOutcome =
      settings.onboarding && typeof settings.onboarding === "object"
        ? (settings.onboarding as { outcome?: unknown }).outcome
        : undefined;
    const workspaces = Array.isArray(local.workspaces) ? local.workspaces : [];
    const inUse =
      (typeof onboardingOutcome === "string" && onboardingOutcome !== "incomplete") ||
      typeof settings.lastProviderId === "string" ||
      workspaces.some(
        (workspace) =>
          workspace.id !== DEFAULT_WORKSPACE_ID || typeof workspace.folderPath === "string",
      );
    const mode = approvalModeAfterUpgrade({
      stored: parseApprovalMode(settings.approvalMode) !== undefined,
      // Every profile gets `aidenDirMigratedAt` when the split runs, so only the
      // durable fresh-vs-upgrade marker says whether an older Aiden used it.
      upgradedProfile:
        local.webSearchProfileKind === "upgrade" ||
        (local.webSearchProfileKind === undefined && local.seeded !== false),
      inUse,
    });
    await settingsStore.update((next) => {
      if (next.settings.approvalModeOrigin !== undefined) return;
      if (mode) next.settings.approvalMode = mode;
      next.settings.approvalModeOrigin = mode ? "upgrade" : "fresh";
    });
  }

  /**
   * Migrate onto the split layout, then backfill anything a newer release added.
   *
   * `migratePiProviderConfig` straddles the split: it rewrites providers and
   * aliases (portable) while also remapping `settings.lastProviderId` (local). It
   * runs over a composite draft and the halves are written separately, which is
   * safe here because seeding happens once before any handler can race it.
   *
   * The composite must carry the real `models` and `modelMetadata`, because
   * `isUntouchedPiPreset` compares both to decide whether a legacy preset was
   * ever edited. Composing from an empty cache would make every untouched preset
   * look customised and retain providers this migration exists to retire.
   */
  async function ensureSeeded(): Promise<boolean> {
    if (!seedPromise) {
      seedPromise = (async () => {
        if (!(await configStores.ensureMigrated())) return false;
        if (await localStore.loadedFromUnsafeFile()) return false;
        if (await portable.loadedFromCorruptFile()) return false;

        const localLoaded = await localStore.load();
        const seeded = localLoaded.seeded;
        const cacheBefore = (await modelCache.load()).byProvider;
        const currentSettings = runtimeSettingsFrom((await settingsStore.load()).settings);
        let lastProviderId = currentSettings.lastProviderId;
        let hiddenModelsByProvider = currentSettings.hiddenModelsByProvider;
        let pinnedModels = currentSettings.pinnedModels;
        let recentModels = currentSettings.recentModels;
        let migrated: StoredProvider[] = [];
        let providersChanged = false;
        let aliasRoutesForMigration: Record<string, string> = {};

        // Read-modify-*maybe*-write. Seeding is the single gate every other
        // caller awaits, so nothing can interleave between this load and the
        // save. Writing only on a real change matters because the target is a
        // file the user edits by hand: an unconditional rewrite on every launch
        // would reorder their keys, drop anything Aiden does not recognise, and
        // — before the corrupt-file guard below — silently replace a file with a
        // JSON typo with an empty default.
        const before = await portable.load();
        noteRetiredMcpServers(before);
        const normalized = normalizePortableConfig(before);
        const config = normalized.config;
        if (normalized.unsafe) return false;
        const aliasesBeforeMigration = Object.fromEntries(Object.entries(config.providerIdAliases));

        // A fresh install already starts with no providers. Never use this
        // machine's local seed marker to clear portable provider intent: a
        // valid ~/.aiden/config.json may have been copied here from another
        // machine before this local root exists.
        const draft = {
          providers: config.providers.map((intent) =>
            composeStoredProvider(intent, cacheBefore[intent.id]),
          ),
          providerIdAliases: config.providerIdAliases,
          settings: { lastProviderId: currentSettings.lastProviderId },
        };
        const googlePreset = needsLegacyGooglePresetCatalog(draft)
          ? await import("./google-provider.js").then((mod) => ({
              models: mod.googleProviderModelIds(),
              metadata: mod.googleProviderModelMetadata(),
            }))
          : undefined;
        providersChanged = migratePiProviderConfig(draft, googlePreset);
        config.providers = draft.providers.map((provider) => splitStoredProvider(provider).intent);
        config.providerIdAliases = draft.providerIdAliases ?? {};
        aliasRoutesForMigration = aliasesBeforeMigration;
        for (const [source, target] of Object.entries(config.providerIdAliases)) {
          if (!Object.prototype.hasOwnProperty.call(aliasRoutesForMigration, source)) {
            setRecordEntry(aliasRoutesForMigration, source, target);
          }
        }
        lastProviderId = draft.settings.lastProviderId;
        migrated = draft.providers;
        if (normalizePortableConfig(config).unsafe) {
          // Migration may add an alias to an otherwise maximum-capacity graph.
          // Never publish a document this same build would reject on restart.
          return false;
        }

        const activeProviderIds = new Set(config.providers.map((provider) => provider.id));
        const cacheAliasEntries = providerAliasRoutes(aliasRoutesForMigration).filter(
          ([legacyId, targetId]) =>
            legacyId !== targetId &&
            !activeProviderIds.has(legacyId) &&
            activeProviderIds.has(targetId),
        );
        // Apply identity changes to provider/model keyed preferences too. Custom
        // aliases retain precedence over the built-in Azure rename.
        const preferenceRoutes = new Map(cacheAliasEntries);
        if (!preferenceRoutes.has("azure-openai-responses"))
          preferenceRoutes.set("azure-openai-responses", "azure");
        // The Agent Slider shares this file with the providers, so its stops
        // move in the same write that renames them. Only the matching
        // `providerId` values change; everything else, including a malformed
        // or newer hand edit, stays as written.
        if (config.agentSlider !== undefined) {
          for (const [legacyId, targetId] of preferenceRoutes) {
            config.agentSlider = remapAgentSliderProvider(config.agentSlider, legacyId, targetId);
          }
        }

        if (JSON.stringify(config) !== JSON.stringify(before)) {
          await portable.save(config);
        }

        if (!seeded) {
          await localStore.update((config) => void (config.seeded = true));
        }
        secretMigrationAliases = cacheAliasEntries;
        const providerThinkingByModel = { ...currentSettings.providerThinkingByModel };
        const compactionModelOverrides = { ...currentSettings.compactionModelOverrides };
        for (const [legacyId, targetId] of preferenceRoutes) {
          hiddenModelsByProvider = remapHiddenModelProvider(
            hiddenModelsByProvider,
            legacyId,
            targetId,
          );
          pinnedModels = remapPinnedModelsProvider(pinnedModels, legacyId, targetId);
          recentModels = remapRecentModelsProvider(recentModels, legacyId, targetId);
          if (Object.prototype.hasOwnProperty.call(providerThinkingByModel, legacyId)) {
            providerThinkingByModel[targetId] = {
              ...providerThinkingByModel[legacyId],
              ...providerThinkingByModel[targetId],
            };
            delete providerThinkingByModel[legacyId];
          }
          for (const key of Object.keys(compactionModelOverrides)) {
            if (!key.startsWith(`${legacyId}/`)) continue;
            const target = `${targetId}/${key.slice(legacyId.length + 1)}`;
            if (!Object.prototype.hasOwnProperty.call(compactionModelOverrides, target))
              compactionModelOverrides[target] = compactionModelOverrides[key]!;
            delete compactionModelOverrides[key];
          }
        }
        if (
          JSON.stringify(providerThinkingByModel) !==
            JSON.stringify(currentSettings.providerThinkingByModel ?? {}) ||
          JSON.stringify(compactionModelOverrides) !==
            JSON.stringify(currentSettings.compactionModelOverrides ?? {}) ||
          lastProviderId !== currentSettings.lastProviderId ||
          JSON.stringify(hiddenModelsByProvider) !==
            JSON.stringify(currentSettings.hiddenModelsByProvider) ||
          JSON.stringify(pinnedModels) !== JSON.stringify(currentSettings.pinnedModels) ||
          JSON.stringify(recentModels) !== JSON.stringify(currentSettings.recentModels)
        ) {
          await settingsStore.update((config) => {
            config.settings.lastProviderId = lastProviderId;
            config.settings.hiddenModelsByProvider = hiddenModelsByProvider;
            if (pinnedModels) config.settings.pinnedModels = pinnedModels;
            if (recentModels) config.settings.recentModels = recentModels;
            if (Object.keys(providerThinkingByModel).length)
              config.settings.providerThinkingByModel = providerThinkingByModel;
            if (Object.keys(compactionModelOverrides).length)
              config.settings.compactionModelOverrides = compactionModelOverrides;
          });
        }
        secretMigrationTargets = [
          ...new Map(
            cacheAliasEntries.flatMap(([, targetId]) => {
              const intent = config.providers.find((provider) => provider.id === targetId);
              if (!intent) return [];
              const stored = composeStoredProvider(intent, ownRecordEntry(cacheBefore, targetId));
              return [
                [
                  targetId,
                  {
                    id: targetId,
                    binding: JSON.stringify(providerConnectionSnapshot(stored)),
                  },
                ] as const,
              ];
            }),
          ).values(),
        ];
        const cacheAliasRepairNeeded = cacheAliasEntries.some(([legacyId]) =>
          hasProviderCache(ownRecordEntry(cacheBefore, legacyId)),
        );
        if (providersChanged || cacheAliasRepairNeeded) {
          // Re-home the discovery cache onto the IDs that survived, the same way
          // secrets.migrateKeys re-homes API keys. Entries for retired presets
          // are dropped rather than orphaned under an ID nothing references.
          // Alias repair also runs independently on later launches so a crash
          // after the portable write cannot permanently strand cache data.
          await modelCache.update((draft) => {
            if (providersChanged) {
              const next: Record<string, ProviderModelCacheEntry> = {};
              for (const provider of migrated) {
                const embedded = splitStoredProvider(provider).cache;
                const existing = ownRecordEntry(cacheBefore, provider.id);
                const legacy = cacheAliasEntries
                  .filter(([, targetId]) => targetId === provider.id)
                  .map(([legacyId]) => ownRecordEntry(cacheBefore, legacyId))
                  .reduce<ProviderModelCacheEntry>(
                    (combined, entry) => mergeProviderModelCacheEntries(entry, combined),
                    {},
                  );
                const cache = mergeProviderModelCacheEntries(
                  mergeProviderModelCacheEntries(embedded, legacy),
                  existing,
                );
                if (hasProviderCache(cache)) setRecordEntry(next, provider.id, cache);
              }
              draft.byProvider = next;
              return;
            }
            for (const [legacyId, targetId] of cacheAliasEntries) {
              const legacy = ownRecordEntry(draft.byProvider, legacyId);
              if (!hasProviderCache(legacy)) continue;
              setRecordEntry(
                draft.byProvider,
                targetId,
                mergeProviderModelCacheEntries(legacy, ownRecordEntry(draft.byProvider, targetId)),
              );
              delete draft.byProvider[legacyId];
            }
          });
        }
        if (!Array.isArray(localLoaded.workspaces) || localLoaded.workspaces.length === 0) {
          await localStore.update((config) => {
            if (!Array.isArray(config.workspaces) || config.workspaces.length === 0) {
              config.workspaces = [defaultWorkspace()];
            }
          });
        }
        await ensureWebSearchSettings();
        await ensureApprovalModeSettings();
        return true;
      })().catch((error: unknown) => {
        seedPromise = null;
        throw error;
      });
    }
    const completed = await seedPromise;
    if (!completed) {
      seedPromise = null;
    } else {
      // Provider credentials are independently encrypted, so malformed or
      // temporarily unavailable secret storage must defer only key migration,
      // never the window/updater startup path or ordinary config reads.
      await attemptSecretMigration();
    }
    return completed;
  }

  async function requireSeededForWrite(): Promise<void> {
    if (!(await ensureSeeded())) {
      throw new Error(
        "Config migration is deferred; fix ~/.aiden/config.json and restart before changing settings.",
      );
    }
  }

  // Saved legacy SSE servers seen by this process. Any write drops them from
  // the file, so remember their ids until their credentials are cleaned up.
  const retiredMcpIds = new Set<string>();
  const noteRetiredMcpServers = (value: unknown) => {
    const servers =
      value && typeof value === "object"
        ? (value as { mcpServers?: unknown }).mcpServers
        : undefined;
    for (const id of retiredMcpServerIds(servers)) retiredMcpIds.add(id);
  };

  let portableMemo: { source: unknown; config: PortableConfigShape; unsafe: boolean } | undefined;

  async function readPortable(): Promise<PortableConfigShape> {
    await ensureSeeded();
    const loaded = await portable.load();
    noteRetiredMcpServers(loaded);
    if (portableMemo && portableMemo.source === loaded) {
      return portableMemo.config;
    }
    const normalized = normalizePortableConfig(loaded);
    portableMemo = { source: loaded, ...normalized };
    return normalized.config;
  }

  async function mutatePortable<R>(
    mutation: (draft: PortableConfigShape) => R | Promise<R>,
    isCurrent: () => boolean = () => true,
  ): Promise<R> {
    await requireSeededForWrite();
    if (await portable.loadedFromCorruptFile()) {
      throw new Error("Portable config contains invalid JSON; fix ~/.aiden/config.json first.");
    }
    return portable.update(async (draft) => {
      noteRetiredMcpServers(draft);
      const normalized = normalizePortableConfig(draft);
      if (normalized.unsafe) {
        throw new Error(
          "Portable config is malformed; edit ~/.aiden/config.json before changing it.",
        );
      }
      Object.assign(draft, normalized.config);
      const result = await mutation(draft);
      const mutated = normalizePortableConfig(draft);
      if (mutated.unsafe) {
        throw new Error("The requested change would create an invalid portable config.");
      }
      Object.assign(draft, mutated.config);
      return result;
    }, isCurrent);
  }

  let compactionSnapshot: { source: SettingsShape; value: CompactionSettingsSnapshot } | undefined;

  let agentSliderSnapshot:
    | { source: unknown; value: AgentSliderSettings | undefined; unreadable: boolean }
    | undefined;

  /**
   * The settings callers see: settings.json plus the Agent Slider projected
   * read-only from the portable config.json, its only durable home. The
   * normalized slider is reused until the portable document changes. A
   * present but malformed slider (a hand edit) reads as absent and sets
   * `agentSliderUnreadable`, so the editor can tell it from "never set up".
   */
  async function publicSettings(settings: AppSettings): Promise<AppSettings> {
    const runtime = runtimeSettingsFrom(settings);
    let document: PortableConfigShape;
    try {
      await ensureSeeded();
      document = await portable.load();
    } catch {
      // An unreadable portable root leaves machine-local settings readable.
      return runtime;
    }
    if (agentSliderSnapshot?.source !== document) {
      const value = portableAgentSlider(document);
      agentSliderSnapshot = {
        source: document,
        value,
        unreadable: value === undefined && document.agentSlider !== undefined,
      };
    }
    if (agentSliderSnapshot.value) runtime.agentSlider = structuredClone(agentSliderSnapshot.value);
    else if (agentSliderSnapshot.unreadable) runtime.agentSliderUnreadable = true;
    return runtime;
  }

  async function mutateSettings<R>(
    mutation: (draft: SettingsShape) => R | Promise<R>,
    isCurrent: () => boolean = () => true,
  ): Promise<R> {
    await requireSeededForWrite();
    return settingsStore.update(mutation, isCurrent);
  }

  async function updateSettings(
    mutation: (draft: SettingsShape) => void | Promise<void>,
    isCurrent: () => boolean = () => true,
  ): Promise<AppSettings> {
    const saved = await mutateSettings(async (config) => {
      await mutation(config);
      return structuredClone(config.settings);
    }, isCurrent);
    return publicSettings(saved);
  }

  async function readModelCache(): Promise<ProviderModelCacheShape> {
    await ensureSeeded();
    return modelCache.load();
  }

  async function toProvider(
    p: StoredProvider,
    providerIdAliases: Readonly<Record<string, string>>,
  ): Promise<Provider> {
    return {
      ...p,
      hasKey: secrets.getProviderKey
        ? Boolean(await secrets.getProviderKey(p.id, JSON.stringify(providerConnectionSnapshot(p))))
        : await secrets.hasKey(p.id),
      legacyIds: Object.keys(providerIdAliases).filter(
        (legacyId) => resolveProviderAlias(providerIdAliases, legacyId) === p.id,
      ),
    };
  }

  return {
    /**
     * Reset setup-owned configuration without deleting user-created work.
     * Skills and workspaces remain; providers, MCP connections, preferences,
     * and regenerable provider discovery data return to first-launch defaults.
     */
    async resetUserSetup(): Promise<void> {
      await mutatePortable((config) => {
        config.providers = [];
        config.providerIdAliases = {};
        config.mcpServers = [];
      });
      await mutateSettings((config) => {
        config.settings = {};
      });
      await modelCache.update((config) => {
        config.byProvider = {};
      });
      resetLegacyPiCredentialMigration();
    },

    /**
     * Ids of saved legacy SSE servers this process found in the portable
     * file. They never load, so their stored sign-ins and header values are
     * cleaned up instead.
     */
    async retiredMcpServerIds(): Promise<string[]> {
      await readPortable();
      return [...retiredMcpIds];
    },

    /** Forget retired ids whose credentials were cleaned up. */
    forgetRetiredMcpServerIds(ids: readonly string[]): void {
      for (const id of ids) retiredMcpIds.delete(id);
    },

    async portableConfigSafeForCredentialReconciliation(): Promise<boolean> {
      return portableConfigSafeForCredentialReconciliation(true);
    },

    async cachedPortableConfigSafeForCredentialReconciliation(): Promise<boolean> {
      return portableConfigSafeForCredentialReconciliation(false);
    },

    /**
     * Legacy Pi keys may be copied only after provider aliases were read from a
     * safe portable document and their encrypted keys finished migrating. If
     * either half is deferred, an old built-in-looking ID could still belong to
     * a custom endpoint and must remain untouched.
     */
    async providerLegacyCredentialMigrationReady(): Promise<boolean> {
      if (!(await ensureSeeded()) || !secretMigrationComplete) return false;
      if (await portable.loadedFromCorruptFile()) return false;
      return !normalizePortableConfig(await portable.load()).unsafe;
    },

    /**
     * A built-in logout may delete a pre-Pi key only when the built-in provably owns it: the
     * migration preconditions hold and no provider alias maps that id to a custom endpoint.
     */
    async legacyProviderKeyOwnedByBuiltin(legacyId: string): Promise<boolean> {
      if (!(await this.providerLegacyCredentialMigrationReady())) return false;
      const target = (await readPortable()).providerIdAliases[legacyId];
      return target === undefined || target === legacyId;
    },

    async listProviders(): Promise<Provider[]> {
      const config = await readPortable();
      const cache = await readModelCache();
      return Promise.all(
        config.providers.map((intent) =>
          toProvider(
            composeStoredProvider(intent, ownRecordEntry(cache.byProvider, intent.id)),
            config.providerIdAliases,
          ),
        ),
      );
    },

    /**
     * Configured providers without credential presence. Callers that only need
     * labels or deployment shape use this so a turn never walks the keychain.
     */
    async listStoredProviders(): Promise<StoredProvider[]> {
      const config = await readPortable();
      const cache = await readModelCache();
      return config.providers.map((intent) =>
        composeStoredProvider(intent, ownRecordEntry(cache.byProvider, intent.id)),
      );
    },

    async getProvider(id: string): Promise<StoredProvider | undefined> {
      const config = await readPortable();
      const intent = config.providers.find((p) => p.id === id);
      if (!intent) return undefined;
      return composeStoredProvider(intent, ownRecordEntry((await readModelCache()).byProvider, id));
    },

    /** Insert or update a provider record (upsert by id). */
    async saveProvider(
      provider: StoredProvider,
      isCurrent: () => boolean = () => true,
    ): Promise<Provider> {
      validateLocalClassifierPreference(provider);
      const { intent, cache } = splitStoredProvider(provider);
      const stored = await mutatePortable((config) => {
        const idx = config.providers.findIndex((p) => p.id === intent.id);
        if (idx >= 0) {
          config.providers[idx] = { ...config.providers[idx], ...intent };
          // An explicit metadata save replaces user overrides, including reset.
          if (provider.modelMetadata !== undefined && intent.customModelOptions === undefined) {
            delete config.providers[idx].customModelOptions;
          }
        } else config.providers.push(intent);
        return structuredClone(config.providers.find((p) => p.id === intent.id)!);
      }, isCurrent);
      const entry = await modelCache.update((draft) => {
        const next = { ...ownRecordEntry(draft.byProvider, intent.id), ...cache };
        setRecordEntry(draft.byProvider, intent.id, next);
        return structuredClone(next);
      }, isCurrent);
      const config = await readPortable();
      return toProvider(composeStoredProvider(stored, entry), config.providerIdAliases);
    },

    async removeProvider(id: string, isCurrent: () => boolean = () => true): Promise<void> {
      await mutatePortable((config) => {
        config.providers = config.providers.filter((p) => p.id !== id);
      }, isCurrent);
      // Once portable deletion commits, finish every dependent cleanup even if
      // the requesting renderer navigates away. Otherwise recreating this ID
      // can revive stale cache or visibility state.
      await modelCache.update((draft) => void delete draft.byProvider[id]);
      await mutateSettings((config) => {
        config.settings.hiddenModelsByProvider = withoutProviderVisibility(
          config.settings.hiddenModelsByProvider,
          id,
        );
        const pinnedModels = withoutProviderPinnedModels(config.settings.pinnedModels, id);
        if (pinnedModels) config.settings.pinnedModels = pinnedModels;
        const recentModels = withoutProviderRecentModels(config.settings.recentModels, id);
        if (recentModels) config.settings.recentModels = recentModels;
      });
      await secrets.deleteProviderKeyWithQuarantine(id);
    },

    /** Resolve a historical provider identity without ever falling through to a new Pi provider. */
    async resolveProviderId(id: string | undefined): Promise<string | undefined> {
      if (!id) return id;
      const config = await readPortable();
      return resolveProviderAlias(config.providerIdAliases, id) ?? migrateLegacyPiProviderId(id);
    },

    /** Machine-local product-analytics consent, never exposed through settings:get. */
    async getAnalyticsState(): Promise<AnalyticsState> {
      await ensureSeeded();
      return parseAnalyticsState((await settingsStore.load()).analytics);
    },

    async updateAnalyticsState(
      mutate: (state: AnalyticsState) => AnalyticsState,
      isCurrent?: () => boolean,
    ): Promise<AnalyticsState> {
      return mutateSettings((config) => {
        const next = mutate(parseAnalyticsState(config.analytics));
        config.analytics = { ...next };
        return next;
      }, isCurrent);
    },

    async getSettings(): Promise<AppSettings> {
      await ensureSeeded();
      return publicSettings((await settingsStore.load()).settings);
    },

    /**
     * The compaction preferences alone, for hot read paths such as the
     * composer's context meter. The settings store replaces its cached document
     * on every write or external reload, so the parsed snapshot is reused until
     * the document identity changes instead of cloning all settings per call.
     */
    async getCompactionSettings(): Promise<CompactionSettingsSnapshot> {
      await ensureSeeded();
      const document = await settingsStore.load();
      if (compactionSnapshot?.source !== document) {
        let compactionModelOverrides: CompactionModelOverrides | undefined;
        if (document.settings.compactionModelOverrides !== undefined) {
          try {
            compactionModelOverrides = parseCompactionModelOverrides(
              document.settings.compactionModelOverrides,
            );
          } catch {
            compactionModelOverrides = undefined;
          }
        }
        compactionSnapshot = {
          source: document,
          value: Object.freeze({
            compactionEngine: compactionEngineFrom(document.settings.compactionEngine),
            compactionModelOverrides,
          }),
        };
      }
      return compactionSnapshot.value;
    },

    /** Read the normalized Web Search document after startup migration. */
    async getWebSearchSettings(): Promise<WebSearchSettingsV2> {
      await ensureSeeded();
      const settings = runtimeSettingsFrom((await settingsStore.load()).settings);
      // A present but unsupported/future document is projected closed. The
      // raw value remains durable for a newer build, while runtime callers get
      // a supported shape that cannot authorize a request.
      return settings.webSearch ?? { ...freshWebSearchSettings(), enabled: false };
    },

    /** Atomically update only Web Search settings; credentials stay elsewhere. */
    async updateWebSearchSettings(
      mutation: (current: WebSearchSettingsV2) => WebSearchSettingsV2,
      isCurrent: () => boolean = () => true,
    ): Promise<AppSettings> {
      return updateSettings((config) => {
        const hasWebSearch = Object.prototype.hasOwnProperty.call(config.settings, "webSearch");
        const current = parseWebSearchSettings(config.settings.webSearch);
        if (!current && hasWebSearch) {
          throw new Error(
            "Web Search settings are invalid or from a newer version; repair settings.json before changing them.",
          );
        }
        const next = normalizeWebSearchSettings(
          mutation(structuredClone(current ?? freshWebSearchSettings())),
        );
        config.settings.webSearch = next;
      }, isCurrent);
    },

    /** Read the `web_fetch` document; a future or invalid one reads as off. */
    async getWebFetchSettings(): Promise<WebFetchSettingsV1> {
      await ensureSeeded();
      const stored = (await settingsStore.load()).settings;
      const settings = runtimeSettingsFrom(stored);
      if (settings.webFetch) return settings.webFetch;
      return Object.prototype.hasOwnProperty.call(stored, "webFetch")
        ? { ...defaultWebFetchSettings(), enabled: false }
        : defaultWebFetchSettings();
    },

    /** Atomically update only the `web_fetch` document; keys stay in the key pool. */
    async updateWebFetchSettings(
      mutation: (current: WebFetchSettingsV1) => WebFetchSettingsV1,
      isCurrent: () => boolean = () => true,
    ): Promise<WebFetchSettingsV1> {
      const saved = await mutateSettings((config) => {
        const stored = Object.prototype.hasOwnProperty.call(config.settings, "webFetch");
        const current = parseWebFetchSettings(config.settings.webFetch);
        if (!current && stored) {
          throw new Error(
            "Web page settings are invalid or from a newer version; repair settings.json before changing them.",
          );
        }
        const next = parseWebFetchSettings(
          mutation(structuredClone(current ?? defaultWebFetchSettings())),
        );
        if (!next) throw new Error("Web page settings must be a supported version 1 document.");
        config.settings.webFetch = next;
        return structuredClone(config.settings);
      }, isCurrent);
      return parseWebFetchSettings(saved.webFetch) ?? defaultWebFetchSettings();
    },

    /** Read the normalized Text to Speech document after startup migration. */
    async getTtsSettings(): Promise<{
      settings: TtsSettingsV1;
      revision: string;
    }> {
      await ensureSeeded();
      const settings = runtimeSettingsFrom((await settingsStore.load()).settings);
      return {
        settings: settings.tts ?? normalizeTtsSettings(undefined),
        revision: `tts-${ttsSettingsRevisionSeed}-${ttsSettingsRevisionCounter}`,
      };
    },

    /**
     * Atomically update only Text to Speech preferences. A document written by
     * a newer version is refused rather than downgraded; credentials never
     * live in this document.
     */
    async updateTtsSettings(
      mutation: (current: TtsSettingsV1) => TtsSettingsV1,
      isCurrent: () => boolean = () => true,
    ): Promise<{ settings: TtsSettingsV1; revision: string }> {
      const saved = await mutateSettings((config) => {
        const hasTts = Object.prototype.hasOwnProperty.call(config.settings, "tts");
        const current = parseTtsSettingsDocument(config.settings.tts);
        if (!current && hasTts) {
          throw new Error(
            "Text to Speech settings are invalid or from a newer version; repair settings.json before changing them.",
          );
        }
        config.settings.tts = normalizeTtsSettings(
          mutation(structuredClone(current ?? normalizeTtsSettings(undefined))),
        );
        return structuredClone(config.settings);
      }, isCurrent);
      const settings = runtimeSettingsFrom(saved);
      return {
        settings: settings.tts ?? normalizeTtsSettings(undefined),
        revision: nextTtsSettingsRevision(),
      };
    },

    /** Revision and nested appearance merge happen inside the settings lease. */
    async updateAppControl(
      input: AppControlOperation,
      isCurrent: () => boolean,
      remote = false,
      authorize?: () => Promise<void>,
    ): Promise<AppSettings> {
      const operation = parseAppControlOperation(input);
      if (operation.control === "memory.workspace")
        throw new Error("Workspace memory needs its workspace application service.");
      return updateSettings(async (config) => {
        await authorize?.();
        const state: AppControlState = { settings: runtimeSettingsFrom(config.settings) };
        if (remote && state.settings.remoteAppControlsEnabled !== true)
          throw new Error("Chat controls from paired devices were disabled.");
        if (!isCurrent() || appControlPolicy(state.settings) === "disabled")
          throw new Error("App control authority changed.");
        if (appControlRevision(state, operation.control) !== operation.expectedRevision)
          throw new Error("Settings changed. Refresh this control.");
        if (operation.control === "models.newChat") {
          const selection = parseNewChatModelValue(String(operation.value))!;
          // A level belongs to its model: another model starts without one.
          if (
            config.settings.lastProviderId !== selection.providerId ||
            config.settings.lastModel !== selection.model
          ) {
            delete config.settings.lastThinkingLevel;
          }
          config.settings.lastProviderId = selection.providerId;
          config.settings.lastModel = selection.model;
        } else if (operation.control === "appearance.theme") {
          const current =
            config.settings.appearance === undefined
              ? normalizeAppearanceConfig(undefined)
              : parseAppearanceConfig(config.settings.appearance);
          // The same replacement Settings → Appearance makes when a theme is picked.
          const preset = operation.value as ThemePresetId;
          config.settings.appearance = parseAppearanceConfig({
            ...current,
            light: getPresetVariant(preset, "light"),
            dark: getPresetVariant(preset, "dark"),
          });
        } else if (operation.control.startsWith("appearance.")) {
          const current =
            config.settings.appearance === undefined
              ? normalizeAppearanceConfig(undefined)
              : parseAppearanceConfig(config.settings.appearance);
          const rest = operation.control.slice("appearance.".length);
          if (rest.startsWith("light.") || rest.startsWith("dark.")) {
            const [scheme, prop] = rest.split(".") as ["light" | "dark", string];
            const existingVariant = current[scheme];
            const isColor = prop === "accent" || prop === "background" || prop === "foreground";
            const nextPropValue = prop === "contrast" ? Number(operation.value) : operation.value;
            config.settings.appearance = parseAppearanceConfig({
              ...current,
              [scheme]: {
                ...existingVariant,
                ...(isColor ? { preset: "custom" as const } : {}),
                [prop]: nextPropValue,
              },
            });
          } else {
            const nextValue =
              rest === "uiFontSize" || rest === "codeFontSize"
                ? Number(operation.value)
                : operation.value;
            config.settings.appearance = parseAppearanceConfig({
              ...current,
              [rest]: nextValue,
            });
          }
        } else if (operation.control === "webSearch.enabled") {
          const raw = config.settings.webSearch;
          const current = parseWebSearchSettings(raw);
          if (raw !== undefined && !current)
            throw new Error("Web Search settings need repair before changing them.");
          config.settings.webSearch = normalizeWebSearchSettings({
            ...(current ?? freshWebSearchSettings()),
            enabled: operation.value,
          });
        } else {
          config.settings[
            operation.control === "memory.enabled" ? "memoryEnabled" : "skillsEnabled"
          ] = operation.value as boolean;
        }
      }, isCurrent);
    },

    async setSettings(
      patch: Partial<AppSettings>,
      isCurrent: () => boolean = () => true,
    ): Promise<AppSettings> {
      if (patch.compactionEngine !== undefined && !isCompactionEngine(patch.compactionEngine)) {
        throw new Error("Invalid compaction engine.");
      }
      if (patch.cacheWarmingEnabled !== undefined && typeof patch.cacheWarmingEnabled !== "boolean")
        throw new Error("Invalid cache warming setting.");
      if (
        patch.longPromptCacheRetention !== undefined &&
        typeof patch.longPromptCacheRetention !== "boolean"
      )
        throw new Error("Invalid prompt cache lifetime setting.");
      if (
        patch.usageLimitWaitHours !== undefined &&
        !isUsageLimitWaitHours(patch.usageLimitWaitHours)
      )
        throw new Error("Invalid usage limit wait setting.");
      if (patch.botMessaging !== undefined && typeof patch.botMessaging !== "boolean")
        throw new Error("Invalid Bot messaging setting.");
      if (patch.childChats !== undefined && typeof patch.childChats !== "boolean")
        throw new Error("Invalid started chats setting.");
      if (patch.botRoutinesGoAhead !== undefined && typeof patch.botRoutinesGoAhead !== "boolean")
        throw new Error("Invalid Bot routines setting.");
      if (patch.approvalMode !== undefined && parseApprovalMode(patch.approvalMode) === undefined)
        throw new Error("Invalid approval mode.");
      if (patch.spendingLimits !== undefined) {
        const spendingLimits = parseSpendingLimitsSettings(patch.spendingLimits);
        if (spendingLimits === undefined) throw new Error("Invalid spending limits.");
        patch = { ...patch, spendingLimits };
      }
      if (patch.compactionModelOverrides !== undefined) {
        patch = {
          ...patch,
          compactionModelOverrides: parseCompactionModelOverrides(patch.compactionModelOverrides),
        };
      }
      if (
        patch.lastThinkingLevel !== undefined &&
        !isGenerationThinkingLevel(patch.lastThinkingLevel)
      ) {
        throw new Error("Invalid thinking level.");
      }
      if (Object.prototype.hasOwnProperty.call(patch, "agentSlider")) {
        throw new Error("The Agent Slider changes only through its own settings call.");
      }
      if (Object.prototype.hasOwnProperty.call(patch, "subagentModels")) {
        throw new Error("Subagent model settings change only through their own settings call.");
      }
      if (Object.prototype.hasOwnProperty.call(patch, "subagentWatchdog")) {
        throw new Error("Subagent watchdog settings change only through their own settings call.");
      }
      // Aliases live in the portable store, so the alias lookup and the settings
      // write are no longer one transaction. Safe: providerIdAliases is an
      // append-only migration record that a settings change never rewrites. Do
      // not "fix" this by folding settings back into the portable file.
      const providerIdAliases = (await readPortable()).providerIdAliases;
      let approvalModeChanged = false;
      const saved = await mutateSettings((config) => {
        // Web Search has its own versioned mutation seam. A generic settings
        // write may preserve an unsupported raw document, but it must not use
        // this broad patch API to replace that document (or introduce a new
        // unvalidated one) while an older build cannot interpret it.
        if (Object.prototype.hasOwnProperty.call(patch, "webSearch")) {
          const currentHasWebSearch = Object.prototype.hasOwnProperty.call(
            config.settings,
            "webSearch",
          );
          if (currentHasWebSearch && !parseWebSearchSettings(config.settings.webSearch)) {
            throw new Error(
              "Web Search settings are invalid or from a newer version; repair settings.json before changing them.",
            );
          }
          if (!parseWebSearchSettings(patch.webSearch)) {
            throw new Error("Web Search settings must be a supported version 2 document.");
          }
        }
        // web_fetch has its own seam too; the broad patch API never writes it.
        if (Object.prototype.hasOwnProperty.call(patch, "webFetch")) {
          throw new Error("Web page settings change only through their own settings call.");
        }
        approvalModeChanged =
          patch.approvalMode !== undefined && patch.approvalMode !== config.settings.approvalMode;
        const lastProviderId =
          typeof patch.lastProviderId === "string"
            ? (resolveProviderAlias(providerIdAliases, patch.lastProviderId) ??
              migrateLegacyPiProviderId(patch.lastProviderId))
            : patch.lastProviderId;
        // A level belongs to its model: a new-chat model sent without one starts without one.
        const newChatModelChanged =
          (lastProviderId !== undefined && lastProviderId !== config.settings.lastProviderId) ||
          (patch.lastModel !== undefined && patch.lastModel !== config.settings.lastModel);
        const clearsLevel =
          newChatModelChanged && !Object.prototype.hasOwnProperty.call(patch, "lastThinkingLevel");
        config.settings = {
          ...config.settings,
          ...patch,
          ...(patch.assistant
            ? { assistant: { ...config.settings.assistant, ...patch.assistant } }
            : {}),
          ...(lastProviderId !== undefined ? { lastProviderId } : {}),
        };
        if (clearsLevel) delete config.settings.lastThinkingLevel;
        return structuredClone(config.settings);
      }, isCurrent);
      // Every workspace that follows the global mode now reads differently
      // (its Remote access tier among them), so workspace observers refresh.
      if (approvalModeChanged) notifyListeners(workspaceListeners);
      return publicSettings(saved);
    },

    /**
     * Replace (or, with null, remove) the Agent Slider in the portable
     * config.json, its only durable home. Stop providers are resolved through
     * the aliases in the same write, as `lastProviderId` is.
     */
    async setAgentSlider(
      value: unknown,
      isCurrent: () => boolean = () => true,
    ): Promise<AppSettings> {
      const slider = value === null ? null : parseAgentSliderPatch(value);
      await mutatePortable((config) => {
        if (slider === null) {
          delete config.agentSlider;
          return;
        }
        const resolveId = (id: string): string =>
          resolveProviderAlias(config.providerIdAliases, id) ?? migrateLegacyPiProviderId(id) ?? id;
        config.agentSlider = withResolvedStopProviders(slider, resolveId);
      }, isCurrent);
      return publicSettings((await settingsStore.load()).settings);
    },

    /**
     * Replace (or, with null/empty, remove) `subagentModels` in machine-local
     * settings.json after strict host-side validation (Slice C3).
     */
    async setSubagentModels(
      value: unknown,
      isCurrent: () => boolean = () => true,
    ): Promise<AppSettings> {
      const validated = value === null ? undefined : parseSubagentModelSettingsStrict(value);
      const saved = await mutateSettings((config) => {
        if (!validated || Object.keys(validated).length === 0) {
          delete config.settings.subagentModels;
        } else {
          config.settings = {
            ...config.settings,
            subagentModels: validated,
          };
        }
        return structuredClone(config.settings);
      }, isCurrent);
      return publicSettings(saved);
    },

    /**
     * Replace (or, with null/empty, remove) `subagentWatchdog` in machine-local
     * settings.json after strict host-side validation (Slice B4).
     */
    async setSubagentWatchdog(
      value: unknown,
      isCurrent: () => boolean = () => true,
    ): Promise<AppSettings> {
      const validated = value === null ? undefined : parseSubagentWatchdogSettingsStrict(value);
      const saved = await mutateSettings((config) => {
        if (!validated || Object.keys(validated).length === 0) {
          delete config.settings.subagentWatchdog;
        } else {
          config.settings = {
            ...config.settings,
            subagentWatchdog: validated,
          };
        }
        return structuredClone(config.settings);
      }, isCurrent);
      return publicSettings(saved);
    },

    /**
     * Save a first-run slider only while config.json holds none at all. The
     * check runs inside the same portable update as the write, so two windows
     * seeding at once leave one slider, and a malformed hand edit (which
     * reads back as no slider) is never overwritten. Returns the current
     * settings either way.
     */
    async seedAgentSlider(
      value: unknown,
      isCurrent: () => boolean = () => true,
    ): Promise<AppSettings> {
      const slider = parseAgentSliderPatch(value);
      await mutatePortable((config) => {
        if (config.agentSlider !== undefined) return;
        const resolveId = (id: string): string =>
          resolveProviderAlias(config.providerIdAliases, id) ?? migrateLegacyPiProviderId(id) ?? id;
        config.agentSlider = withResolvedStopProviders(slider, resolveId);
      }, isCurrent);
      return publicSettings((await settingsStore.load()).settings);
    },

    /**
     * Commit Gemini's purpose and Voice selection together. The visibility
     * sentinel hides future Google chat models too, without making a model
     * pinned by an existing chat unexecutable.
     */
    async setGeminiVoiceSetup(
      scope: import("./types.js").GeminiUsageScope,
      voiceModel: string,
    ): Promise<AppSettings> {
      return updateSettings((config) => {
        config.settings.geminiUsageScope = scope;
        config.settings.voiceProvider = "gemini";
        config.settings.voiceModel = voiceModel;
        config.settings.hiddenModelsByProvider = hiddenModelsForGeminiScope(
          config.settings.hiddenModelsByProvider,
          GOOGLE_PROVIDER_ID,
          scope,
        );
      });
    },

    /**
     * Update Gemini's allowed purpose without changing the active Voice
     * provider. Provider credential management uses this path so rotating a
     * Google key cannot silently move transcription away from local or OpenAI.
     */
    async setGeminiUsageScope(scope: import("./types.js").GeminiUsageScope): Promise<AppSettings> {
      return updateSettings((config) => {
        config.settings.geminiUsageScope = scope;
        config.settings.hiddenModelsByProvider = hiddenModelsForGeminiScope(
          config.settings.hiddenModelsByProvider,
          GOOGLE_PROVIDER_ID,
          scope,
        );
      });
    },

    /** Atomically update one presentation-only model visibility preference. */
    async setModelVisibility(
      providerId: string,
      modelId: string,
      hidden: boolean,
    ): Promise<AppSettings> {
      return updateSettings((config) => {
        if (
          providerId === GOOGLE_PROVIDER_ID &&
          config.settings.geminiUsageScope === "transcription_only" &&
          !hidden
        ) {
          return;
        }
        config.settings.hiddenModelsByProvider = withModelVisibility(
          config.settings.hiddenModelsByProvider,
          providerId,
          modelId,
          hidden,
        );
      });
    },

    /** Atomically restore every model for one provider to picker visibility. */
    async showAllProviderModels(providerId: string): Promise<AppSettings> {
      return updateSettings((config) => {
        if (
          providerId === GOOGLE_PROVIDER_ID &&
          config.settings.geminiUsageScope === "transcription_only"
        ) {
          return;
        }
        config.settings.hiddenModelsByProvider = withoutProviderVisibility(
          config.settings.hiddenModelsByProvider,
          providerId,
        );
      });
    },

    /**
     * Atomically hide every model the provider lists now (`modelIds`, read by
     * main from the provider itself). Models it adds later start shown.
     */
    async hideAllProviderModels(
      providerId: string,
      modelIds: readonly string[],
    ): Promise<AppSettings> {
      return updateSettings((config) => {
        config.settings.hiddenModelsByProvider = hideAllProviderModels(
          config.settings.hiddenModelsByProvider,
          providerId,
          modelIds,
        );
      });
    },

    /** Whether an earlier Hide all still hides models a provider adds later. */
    async hidesFutureModels(): Promise<boolean> {
      await ensureSeeded();
      return hidesFutureModels((await settingsStore.load()).settings.hiddenModelsByProvider);
    },

    /**
     * One-time move off "hidden by default": each such rule becomes the list
     * of models it hides today, so later models show. True when it saved.
     */
    async revealFutureProviderModels(
      modelsByProvider: ReadonlyMap<string, readonly string[]>,
    ): Promise<boolean> {
      return mutateSettings((config) => {
        const next = revealFutureProviderModels(
          config.settings.hiddenModelsByProvider,
          modelsByProvider,
        );
        if (!next) return false;
        config.settings.hiddenModelsByProvider = next;
        return true;
      });
    },

    /** Atomically merge one validated native-Google preference into current settings. */
    async setGoogleThinkingLevel(
      modelId: string,
      level: GoogleThinkingLevel,
    ): Promise<AppSettings> {
      return updateSettings((config) => {
        config.settings.googleThinkingByModel = mergeGoogleThinkingPreference(
          config.settings.googleThinkingByModel,
          modelId,
          level,
        );
      });
    },

    /** Atomically merge one validated ChatGPT/Codex preference into current settings. */
    async setCodexThinkingLevel(modelId: string, level: CodexThinkingLevel): Promise<AppSettings> {
      return updateSettings((config) => {
        config.settings.codexThinkingByModel = mergeCodexThinkingPreference(
          config.settings.codexThinkingByModel,
          modelId,
          level,
        );
      });
    },

    /**
     * Atomically set or clear one model's compaction budget against the stored
     * overrides, so concurrent edits to other models are never lost. Stored
     * overrides that no longer validate are left for the user to repair.
     */
    async setCompactionModelBudget(
      modelKey: string,
      budget: CompactionModelBudget | undefined,
    ): Promise<AppSettings> {
      return updateSettings((config) => {
        const stored = config.settings.compactionModelOverrides;
        let current: CompactionModelOverrides = {};
        if (stored !== undefined) {
          try {
            current = parseCompactionModelOverrides(stored);
          } catch {
            throw new Error(
              "Model compaction budgets are invalid; repair settings.json before changing them.",
            );
          }
        }
        const next: Record<string, CompactionModelBudget> = { ...current };
        if (budget === undefined || Object.keys(budget).length === 0) delete next[modelKey];
        else next[modelKey] = budget;
        const parsed = parseCompactionModelOverrides(next);
        if (Object.keys(parsed).length === 0) delete config.settings.compactionModelOverrides;
        else config.settings.compactionModelOverrides = parsed;
      });
    },

    /** Atomically merge one validated Anthropic preference into current settings. */
    async setAnthropicThinkingLevel(
      modelId: string,
      level: AnthropicThinkingLevel,
    ): Promise<AppSettings> {
      return updateSettings((config) => {
        config.settings.anthropicThinkingByModel = mergeAnthropicThinkingPreference(
          config.settings.anthropicThinkingByModel,
          modelId,
          level,
        );
      });
    },

    /** Atomically persist a Pi-native thinking preference for any other provider. */
    async setProviderThinkingLevel(
      providerId: string,
      modelId: string,
      level: GenerationThinkingLevel,
    ): Promise<AppSettings> {
      return updateSettings((config) => {
        config.settings.providerThinkingByModel = mergeProviderThinkingPreference(
          config.settings.providerThinkingByModel,
          providerId,
          modelId,
          level,
        );
      });
    },

    // ── MCP servers ──────────────────────────────────────────────────────
    async listMcpServers(): Promise<McpServer[]> {
      return [...(await readPortable()).mcpServers];
    },

    async saveMcpServer(
      server: McpServer,
      isCurrent: () => boolean = () => true,
    ): Promise<McpServer> {
      return mutatePortable((config) => {
        const idx = config.mcpServers.findIndex((s) => s.id === server.id);
        if (idx >= 0) config.mcpServers[idx] = { ...config.mcpServers[idx], ...server };
        else config.mcpServers.push(server);
        return structuredClone(server);
      }, isCurrent);
    },

    async removeMcpServer(id: string, isCurrent: () => boolean = () => true): Promise<void> {
      await mutatePortable((config) => {
        config.mcpServers = config.mcpServers.filter((s) => s.id !== id);
      }, isCurrent);
    },

    // ── Skills ───────────────────────────────────────────────────────────
    async listSkills(): Promise<Skill[]> {
      return [...(await readPortable()).skills];
    },

    async saveSkill(skill: Skill): Promise<Skill> {
      return mutatePortable((config) => {
        const idx = config.skills.findIndex((s) => s.id === skill.id);
        if (idx >= 0) config.skills[idx] = { ...config.skills[idx], ...skill };
        else config.skills.push(skill);
        return structuredClone(skill);
      });
    },

    async removeSkill(id: string): Promise<void> {
      await mutatePortable((config) => {
        config.skills = config.skills.filter((s) => s.id !== id);
      });
    },

    // ── Workspaces ───────────────────────────────────────────────────────
    // Machine-local: folderPath and managedWorktree name absolute paths and git
    // identities that only resolve on this machine, so they are not portable.
    async listWorkspaces(): Promise<Workspace[]> {
      await ensureSeeded();
      return (await localStore.load()).workspaces;
    },

    async getWorkspace(id: string): Promise<Workspace | undefined> {
      await ensureSeeded();
      return (await localStore.load()).workspaces.find((w) => w.id === id);
    },

    /** Insert or update a workspace (upsert by id). */
    async saveWorkspace(
      workspace: Workspace,
      assertCurrent?: (current: Workspace | undefined) => void | Promise<void>,
    ): Promise<Workspace> {
      // The Aiden assistant's threads live under this reserved id and it must
      // never resolve to a real folder: a workspace claiming it would hand the
      // assistant that folder's path and permission, and would cross-link its
      // threads into the main sidebar.
      if (workspace.id === ASSISTANT_WORKSPACE_ID) {
        throw new Error(`"${ASSISTANT_WORKSPACE_ID}" is reserved and cannot be a workspace id.`);
      }
      const next = normalizeWorkspace({ ...workspace, updatedAt: Date.now() });
      await requireSeededForWrite();
      const saved = await localStore.update(async (config) => {
        await assertCurrent?.(config.workspaces.find((w) => w.id === next.id));
        const idx = config.workspaces.findIndex((w) => w.id === next.id);
        if (idx >= 0) {
          const merged = { ...config.workspaces[idx], ...next };
          // An emptied off-list is omitted from `next`; don't let the merge keep the old one.
          if (!next.disabledSkills) delete merged.disabledSkills;
          if (!next.disabledMcpServerIds) delete merged.disabledMcpServerIds;
          if (!next.approvalMode) delete merged.approvalMode;
          if (!next.macGrants) delete merged.macGrants;
          config.workspaces[idx] = merged;
        } else config.workspaces.push(next);
        return structuredClone(config.workspaces.find((w) => w.id === next.id)!);
      });
      notifyListeners(workspaceListeners);
      return saved;
    },

    async removeWorkspace(id: string): Promise<void> {
      await requireSeededForWrite();
      await localStore.update((config) => {
        config.workspaces = config.workspaces.filter((w) => w.id !== id);
        // Never leave the app without a workspace.
        if (config.workspaces.length === 0) config.workspaces = [defaultWorkspace()];
      });
      notifyListeners(workspaceListeners);
    },

    /** Observe committed workspace saves and removals (the Remote host feed). */
    onWorkspacesChanged(listener: () => void): () => void {
      workspaceListeners.add(listener);
      return () => workspaceListeners.delete(listener);
    },
  };
}
