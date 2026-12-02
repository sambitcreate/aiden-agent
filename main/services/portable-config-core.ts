import { validateLocalClassifierPreference } from "../../renderer/shared/local-classifier.js";
import { isRecord } from "../shared/guards.js";
import { validateMcpServerMetadata } from "../../renderer/shared/mcp-oauth-config.js";
import { withoutRetiredMcpServers } from "../../renderer/shared/mcp-retired-servers.js";
import { parseCustomModelOptions } from "../../renderer/shared/custom-model-options.js";
import {
  compactionEngineFrom,
  parseCompactionModelOverrides,
} from "../../renderer/shared/compaction.js";
import { parseDictationDictionary } from "../../renderer/shared/dictation-dictionary.js";
import { parseDictationVocabulary } from "../../renderer/shared/dictation-vocabulary.js";
import {
  DICTATION_LINUX_PASTE_METHODS,
  isLocalVoiceIdleUnloadMinutes,
} from "../../renderer/shared/dictation-preferences.js";
import {
  DICTATION_HISTORY_AUDIO_POLICIES,
  DICTATION_HISTORY_RETENTIONS,
} from "../../renderer/shared/dictation-history.js";
import { normalizeLanguageIntent } from "../../renderer/shared/voice-language.js";
import { parseQuickChatDefaultPersistence } from "../../renderer/shared/quick-chat.js";
// Splits Aiden's persisted configuration into a portable half and a
// machine-local half, and migrates existing installs into that layout once.
//
//   <portable root>/config.json          portable: provider intent, aliases,
//                                        MCP servers, skills. The user's to edit.
//   <local root>/settings.json           UI preferences for this machine.
//   <local root>/config.json             workspaces + seeding/migration markers.
//   <local root>/provider-model-cache.json  regenerable model discovery results.
//
// Secrets (provider-keys.json, pi-provider-credentials.json, mcp-oauth.json)
// are safeStorage-bound and never leave the local root, so a portable config
// carried to a second machine lists its providers with `hasKey: false` until the
// keys are re-entered there. That is intended, not a defect.
//
// Platform-independent by design: both roots are injected, so the whole
// migration is exercisable against temp directories without Electron.

import type { BigIntStats } from "node:fs";
import * as fs from "fs/promises";
import * as os from "node:os";
import * as path from "path";
import { randomUUID } from "node:crypto";
import {
  ensurePrivateDirectoryAsync,
  hardenPrivateFileAsync,
  type PrivateDirectoryResolution,
} from "./private-storage.js";
import { DataStore, DataStoreExternalChangeError, isDataStoreRecoveryFile } from "./data-store.js";
import {
  isGenerationThinkingLevel,
  type GenerationThinkingLevel,
} from "../../renderer/shared/generation-thinking.js";
import { assistantConfigFrom } from "../handlers/assistant-parse.js";
import { parseGoogleThinkingPreferences } from "../../renderer/shared/google-thinking.js";
import { parseCodexThinkingPreferences } from "../../renderer/shared/codex-thinking.js";
import { parseAnthropicThinkingPreferences } from "../../renderer/shared/anthropic-thinking.js";
import type {
  AppSettings,
  McpServer,
  ProviderModelMetadata,
  Skill,
  StoredProvider,
  Workspace,
} from "./types.js";
import { MAX_CONFIG_ID_LENGTH, MAX_PROVIDER_BASE_URL_LENGTH } from "./types.js";
import { decodeUtf8, readRegularFile } from "./regular-file-read.js";
import { isConfiguredSkill, isConfiguredSkillList } from "./skill-config-limits.js";
import { workspaceCapabilityFields } from "./workspace-capabilities.js";
import {
  normalizeHiddenModelsByProvider,
  withProviderPolicyHidden,
} from "../../renderer/shared/model-visibility.js";
import {
  normalizePinnedModels,
  normalizeRecentModels,
} from "../../renderer/shared/model-preferences.js";
import {
  normalizeAgentSlider,
  type AgentSliderSettings,
} from "../../renderer/shared/agent-slider.js";
import { GOOGLE_PROVIDER_ID } from "../../renderer/shared/google-provider.js";
import { normalizeProviderArtwork } from "../../renderer/shared/provider-artwork.js";
import { parseOnboardingState } from "../../renderer/shared/onboarding.js";
import { parseApprovalMode, parseApprovalModel } from "../../renderer/shared/approval-mode.js";
import { parseWebSearchSettings } from "./web-search-provider-registry-core.js";
import { parseWebFetchSettings } from "../../renderer/shared/web-fetch-settings.js";
import { parseTtsSettingsDocument } from "./tts/settings.js";
import { isUsageLimitWaitHours } from "../../renderer/shared/usage-limits.js";
import { parseSpendingLimitsSettings } from "../../renderer/shared/spending.js";

/** A provider minus the caches that model discovery refills. */
export type PortableProvider = Omit<StoredProvider, "models" | "modelMetadata">;

/** The hand-editable file. Keep every field here machine-independent. */
export interface PortableConfigShape {
  providers: PortableProvider[];
  /** Historic custom ID -> reserved custom ID. Never expose a Pi collision again. */
  providerIdAliases: Record<string, string>;
  mcpServers: McpServer[];
  skills: Skill[];
  /**
   * The Agent Slider's stops and home stop (`AgentSliderSettings` as written by
   * Aiden). Its only durable home: it travels with this file. Kept raw so a bad
   * hand edit is never rewritten; `portableAgentSlider` normalizes it on read
   * and `getSettings` projects it into `AppSettings.agentSlider`.
   */
  agentSlider?: unknown;
}

export interface SettingsShape {
  settings: AppSettings;
  /** Product-analytics consent state; parsed by `analytics-consent.ts`. */
  analytics?: unknown;
}

export interface LocalConfigShape {
  /** Absolute folder paths and git identities — meaningful only on this machine. */
  workspaces: Workspace[];
  /** True once the first-ever launch reset the provider list. Predates ~/.aiden. */
  seeded: boolean;
  /** Set once the ~/.aiden split has run. Deliberately not `seeded`. */
  aidenDirMigratedAt?: number;
  /** Durable discriminator for the first Web Search migration. */
  webSearchProfileKind?: "fresh" | "upgrade";
}

export interface ProviderModelCacheEntry {
  models?: string[];
  modelMetadata?: Record<string, ProviderModelMetadata>;
}

export interface ProviderModelCacheShape {
  byProvider: Record<string, ProviderModelCacheEntry>;
}

export const PORTABLE_CONFIG_MAX_BYTES = 32 * 1024 * 1024;

export function mergeProviderModelCacheEntries(
  fallback: ProviderModelCacheEntry | undefined,
  preferred: ProviderModelCacheEntry | undefined,
): ProviderModelCacheEntry {
  const merged: ProviderModelCacheEntry = {};
  if (fallback?.models !== undefined) merged.models = fallback.models;
  if (preferred?.models !== undefined) merged.models = preferred.models;
  if (fallback?.modelMetadata !== undefined || preferred?.modelMetadata !== undefined) {
    merged.modelMetadata = {
      ...fallback?.modelMetadata,
      ...preferred?.modelMetadata,
    };
  }
  return merged;
}

/** Shape of the pre-split config.json. Every field optional on read. */
interface LegacyConfigShape {
  providers?: StoredProvider[];
  providerIdAliases?: Record<string, string>;
  settings?: AppSettings;
  mcpServers?: McpServer[];
  skills?: Skill[];
  workspaces?: Workspace[];
  seeded?: boolean;
}

export const PORTABLE_CONFIG_FILENAME = "config.json";
export const SETTINGS_FILENAME = "settings.json";
export const LOCAL_CONFIG_FILENAME = "config.json";
export const PROVIDER_MODEL_CACHE_FILENAME = "provider-model-cache.json";
export const PORTABLE_README_FILENAME = "README.md";
/** Where the pre-split config.json is parked once its contents are consumed. */
export const LEGACY_CONFIG_ARCHIVE_SUFFIX = ".pre-aiden-dir";

export function emptyPortableConfig(): PortableConfigShape {
  return { providers: [], providerIdAliases: {}, mcpServers: [], skills: [] };
}

function isStringMap(value: unknown): value is Record<string, string> {
  return isRecord(value) && Object.values(value).every((entry) => typeof entry === "string");
}

function ownStringEntry(record: Readonly<Record<string, string>>, key: string): string | undefined {
  return Object.prototype.hasOwnProperty.call(record, key) ? record[key] : undefined;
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

function hasUniqueIds(values: ReadonlyArray<{ id: string }>): boolean {
  return new Set(values.map(({ id }) => id)).size === values.length;
}

export const MAX_PROVIDER_ALIAS_COUNT = 4_096;
export const MAX_PROVIDER_ALIAS_DEPTH = 256;

function providerAliasResolutions(
  aliases: Readonly<Record<string, string>>,
): Map<string, { terminal: string; depth: number }> | null {
  const resolved = new Map<string, { terminal: string; depth: number }>();
  const resolving = new Set<string>();
  const visit = (source: string, depth: number): { terminal: string; depth: number } | null => {
    const cached = resolved.get(source);
    if (cached) return cached;
    if (depth > MAX_PROVIDER_ALIAS_DEPTH || resolving.has(source)) return null;
    const target = ownStringEntry(aliases, source);
    if (target === undefined) return { terminal: source, depth: 0 };
    resolving.add(source);
    const downstream = visit(target, depth + 1);
    resolving.delete(source);
    if (!downstream || downstream.depth + 1 > MAX_PROVIDER_ALIAS_DEPTH) return null;
    const result = { terminal: downstream.terminal, depth: downstream.depth + 1 };
    resolved.set(source, result);
    return result;
  };

  for (const source of Object.keys(aliases)) {
    if (!visit(source, 0)) return null;
  }
  return resolved;
}

export function isProviderAliasMap(value: unknown): value is Record<string, string> {
  if (!isStringMap(value)) return false;
  const aliases = value;
  const entries = Object.entries(aliases);
  if (entries.length > MAX_PROVIDER_ALIAS_COUNT) return false;
  for (const [source, target] of entries) {
    if (
      !source.trim() ||
      !target.trim() ||
      source.length > MAX_CONFIG_ID_LENGTH ||
      target.length > MAX_CONFIG_ID_LENGTH ||
      source === target
    ) {
      return false;
    }
  }
  return providerAliasResolutions(aliases) !== null;
}

/** Resolve an accepted alias chain without consulting inherited object keys. */
export function resolveProviderAlias(
  aliases: Readonly<Record<string, string>>,
  providerId: string,
): string | undefined {
  let cursor = providerId;
  let target: string | undefined;
  let depth = 0;
  const visited = new Set<string>();
  while ((target = ownStringEntry(aliases, cursor)) !== undefined) {
    if (visited.has(cursor) || depth >= MAX_PROVIDER_ALIAS_DEPTH) return undefined;
    visited.add(cursor);
    cursor = target;
    depth += 1;
  }
  return cursor === providerId ? undefined : cursor;
}

export function resolvedProviderAliasRoutes(
  aliases: Readonly<Record<string, string>>,
): Array<readonly [source: string, target: string, depth: number]> {
  const resolutions = providerAliasResolutions(aliases);
  if (!resolutions) return [];
  return [...resolutions].map(([source, { terminal, depth }]) => [source, terminal, depth]);
}

export function providerAliasSourcesAreInactive(
  aliases: Readonly<Record<string, string>>,
  providers: ReadonlyArray<{ id: string }>,
): boolean {
  const active = new Set(providers.map(({ id }) => id));
  return Object.keys(aliases).every((source) => !active.has(source));
}

function isManagedWorktree(value: unknown): boolean {
  if (!isRecord(value)) return false;
  return (
    typeof value.repositoryPath === "string" &&
    path.isAbsolute(value.repositoryPath) &&
    typeof value.worktreePath === "string" &&
    path.isAbsolute(value.worktreePath) &&
    typeof value.branch === "string" &&
    typeof value.createdFromHead === "string" &&
    (value.worktreeGitDir === undefined ||
      (typeof value.worktreeGitDir === "string" && path.isAbsolute(value.worktreeGitDir))) &&
    (value.ownershipToken === undefined || typeof value.ownershipToken === "string") &&
    (value.worktreeDevice === undefined ||
      (typeof value.worktreeDevice === "number" &&
        Number.isSafeInteger(value.worktreeDevice) &&
        value.worktreeDevice >= 0)) &&
    (value.worktreeInode === undefined ||
      (typeof value.worktreeInode === "number" &&
        Number.isSafeInteger(value.worktreeInode) &&
        value.worktreeInode >= 0)) &&
    (value.provisionedFiles === undefined ||
      (Array.isArray(value.provisionedFiles) &&
        value.provisionedFiles.length <= 4_096 &&
        value.provisionedFiles.every(
          (entry) =>
            typeof entry === "string" &&
            entry.length > 0 &&
            entry.length <= 512 &&
            !path.isAbsolute(entry) &&
            !entry.includes("\\") &&
            !entry.includes("\u0000") &&
            path.posix.normalize(entry) === entry &&
            entry !== "." &&
            entry !== ".." &&
            !entry.startsWith("../"),
        )))
  );
}

function isWorkspace(value: unknown): value is Workspace {
  if (!isRecord(value)) return false;
  return (
    typeof value.id === "string" &&
    value.id.trim().length > 0 &&
    typeof value.name === "string" &&
    (value.permission === "full" || value.permission === "ask" || value.permission === "none") &&
    (value.memoryEnabled === undefined || typeof value.memoryEnabled === "boolean") &&
    typeof value.createdAt === "number" &&
    Number.isFinite(value.createdAt) &&
    typeof value.updatedAt === "number" &&
    Number.isFinite(value.updatedAt) &&
    (value.folderPath === undefined ||
      (typeof value.folderPath === "string" && path.isAbsolute(value.folderPath))) &&
    (value.managedWorktree === undefined || isManagedWorktree(value.managedWorktree))
  );
}

export function isMcpServer(value: unknown): value is McpServer {
  if (!isRecord(value)) return false;
  try {
    validateMcpServerMetadata(value);
  } catch {
    return false;
  }
  return (
    typeof value.id === "string" &&
    value.id.trim().length > 0 &&
    value.id.length <= MAX_CONFIG_ID_LENGTH &&
    typeof value.name === "string" &&
    (value.transport === "stdio" || value.transport === "http") &&
    typeof value.enabled === "boolean" &&
    (value.command === undefined || typeof value.command === "string") &&
    (value.args === undefined ||
      (Array.isArray(value.args) && value.args.every((entry) => typeof entry === "string"))) &&
    (value.env === undefined || isStringMap(value.env)) &&
    (value.url === undefined || typeof value.url === "string") &&
    (value.headers === undefined || isStringMap(value.headers)) &&
    (value.oauth === undefined || typeof value.oauth === "boolean") &&
    (value.presetId === undefined || typeof value.presetId === "string")
  );
}

export function isSkill(value: unknown): value is Skill {
  return isConfiguredSkill(value);
}

export {
  retiredMcpServerIds,
  withoutRetiredMcpServers,
} from "../../renderer/shared/mcp-retired-servers.js";

export function isMcpServerList(value: unknown): value is McpServer[] {
  return Array.isArray(value) && value.every(isMcpServer) && hasUniqueIds(value);
}

export function isSkillList(value: unknown): value is Skill[] {
  return isConfiguredSkillList(value);
}

function normalizePortableSkillBounds(value: unknown): PortableConfigShape {
  const normalized = isRecord(value) ? structuredClone(value) : {};
  if (
    Object.prototype.hasOwnProperty.call(normalized, "skills") &&
    !isSkillList(normalized.skills)
  ) {
    normalized.skills = [];
  }
  return normalized as unknown as PortableConfigShape;
}

function portableSkillBoundsAreSafe(value: unknown): boolean {
  return (
    isRecord(value) &&
    (!Object.prototype.hasOwnProperty.call(value, "skills") || isSkillList(value.skills))
  );
}

function isProviderBaseUrl(value: unknown): value is string {
  if (
    typeof value !== "string" ||
    value.trim().length === 0 ||
    value.length > MAX_PROVIDER_BASE_URL_LENGTH
  ) {
    return false;
  }
  try {
    const url = new URL(value);
    return (
      (url.protocol === "http:" || url.protocol === "https:") &&
      Boolean(url.hostname) &&
      !url.username &&
      !url.password &&
      !url.search &&
      !url.hash
    );
  } catch {
    return false;
  }
}

function hasSensitiveProviderUrl(value: unknown): boolean {
  if (!isRecord(value) || typeof value.baseUrl !== "string") return false;
  try {
    const url = new URL(value.baseUrl);
    return (
      (url.protocol === "http:" || url.protocol === "https:") &&
      Boolean(url.hostname) &&
      Boolean(url.username || url.password || url.search || url.hash)
    );
  } catch {
    return false;
  }
}

/** Runtime guard for the provider intent that crosses the portable-file boundary. */
export function isPortableProvider(value: unknown): value is PortableProvider {
  if (!isRecord(value)) return false;
  const provider = value as Partial<PortableProvider>;
  try {
    validateLocalClassifierPreference(provider);
  } catch {
    return false;
  }
  if (provider.customModelOptions !== undefined) {
    if (!isRecord(provider.customModelOptions)) return false;
    try {
      for (const [id, options] of Object.entries(provider.customModelOptions)) {
        if (!id.trim() || id.length > MAX_CONFIG_ID_LENGTH || !isRecord(options)) return false;
        if (options.manuallyAdded !== undefined && typeof options.manuallyAdded !== "boolean")
          return false;
        parseCustomModelOptions(options);
      }
    } catch {
      return false;
    }
  }
  return (
    typeof provider.id === "string" &&
    provider.id.trim().length > 0 &&
    provider.id.length <= MAX_CONFIG_ID_LENGTH &&
    (provider.kind === "openai" || provider.kind === "anthropic") &&
    typeof provider.label === "string" &&
    provider.label.trim().length > 0 &&
    (provider.artwork === undefined || normalizeProviderArtwork(provider.artwork) !== undefined) &&
    isProviderBaseUrl(provider.baseUrl) &&
    typeof provider.needsKey === "boolean" &&
    (provider.defaultModel === undefined || typeof provider.defaultModel === "string") &&
    (provider.deployment === undefined ||
      provider.deployment === "local" ||
      provider.deployment === "hosted") &&
    (provider.isPreset === undefined || typeof provider.isPreset === "boolean") &&
    (provider.isBuiltin === undefined || typeof provider.isBuiltin === "boolean")
  );
}

/** A provider list is only safe when every connection has one unambiguous identity. */
export function isPortableProviderList(value: unknown): value is PortableProvider[] {
  if (!Array.isArray(value) || !value.every(isPortableProvider)) return false;
  return hasUniqueIds(value);
}

function isProviderModelMetadata(value: unknown): value is ProviderModelMetadata {
  try {
    if (isRecord(value)) parseCustomModelOptions(value.overrides);
  } catch {
    return false;
  }
  if (!isRecord(value)) return false;
  return (
    (value.source === "lmstudio" || value.source === "ollama" || value.source === "provider") &&
    (value.manuallyAdded === undefined || typeof value.manuallyAdded === "boolean") &&
    (value.name === undefined || typeof value.name === "string") &&
    (value.type === undefined ||
      value.type === "llm" ||
      value.type === "embedding" ||
      value.type === "reranker" ||
      value.type === "image" ||
      value.type === "audio" ||
      value.type === "video") &&
    (value.vision === undefined || typeof value.vision === "boolean") &&
    (value.toolCall === undefined || typeof value.toolCall === "boolean") &&
    (value.reasoning === undefined || typeof value.reasoning === "boolean") &&
    (value.thinkingLevels === undefined ||
      (Array.isArray(value.thinkingLevels) &&
        value.thinkingLevels.every(isGenerationThinkingLevel))) &&
    (value.thinkingCanDisable === undefined || typeof value.thinkingCanDisable === "boolean") &&
    (value.contextLength === undefined ||
      (typeof value.contextLength === "number" &&
        Number.isFinite(value.contextLength) &&
        value.contextLength >= 0)) &&
    (value.parameterCount === undefined || typeof value.parameterCount === "string") &&
    (value.format === undefined || typeof value.format === "string")
  );
}

function normalizeProviderModelMetadataMap(
  value: unknown,
): Record<string, ProviderModelMetadata> | undefined {
  if (!isRecord(value)) return undefined;
  const entries = Object.entries(value);
  const safeEntries = entries.filter((entry): entry is [string, ProviderModelMetadata] =>
    isProviderModelMetadata(entry[1]),
  );
  if (entries.length > 0 && safeEntries.length === 0) return undefined;
  return Object.fromEntries(safeEntries);
}

function normalizeModelIds(value: unknown): string[] | undefined {
  if (!Array.isArray(value)) return undefined;
  return Array.from(
    new Set(
      value.filter(
        (model): model is string => typeof model === "string" && model.trim().length > 0,
      ),
    ),
  );
}

function runtimeAssistantSettings(settings: AppSettings): AppSettings["assistant"] {
  return Object.fromEntries(
    Object.entries(assistantConfigFrom(settings)).filter(([, entry]) => entry !== undefined),
  ) as AppSettings["assistant"];
}

function normalizeStoredProvider(value: unknown): StoredProvider | undefined {
  if (!isRecord(value) || !isPortableProvider(value)) return undefined;
  const raw = value as Record<string, unknown>;
  const models = normalizeModelIds(raw.models) ?? [];
  const modelMetadata = normalizeProviderModelMetadataMap(raw.modelMetadata);
  const { artwork: rawArtwork, modelMetadata: _metadata, models: _models, ...intent } = raw;
  const artwork = normalizeProviderArtwork(rawArtwork);
  return {
    ...(intent as PortableProvider),
    ...(artwork ? { artwork } : {}),
    models,
    ...(modelMetadata !== undefined ? { modelMetadata } : {}),
  };
}

function normalizeLegacyMcpServers(value: unknown): McpServer[] {
  if (!Array.isArray(value)) return [];
  const valid = value.filter(isMcpServer);
  const counts = new Map<string, number>();
  for (const server of valid) counts.set(server.id, (counts.get(server.id) ?? 0) + 1);
  return valid.filter((server) => counts.get(server.id) === 1);
}

function normalizeLegacySkills(value: unknown): Skill[] {
  if (!Array.isArray(value)) return [];
  const valid = value.filter(isSkill);
  const counts = new Map<string, number>();
  for (const skill of valid) counts.set(skill.id, (counts.get(skill.id) ?? 0) + 1);
  return valid.filter((skill) => counts.get(skill.id) === 1);
}

function normalizeTelegramProfiles(value: unknown): AppSettings["telegramProfiles"] {
  if (!isRecord(value)) return undefined;
  const result: NonNullable<AppSettings["telegramProfiles"]> = {};
  for (const [name, raw] of Object.entries(value).slice(0, 16)) {
    if (
      !/^[a-z0-9]{1,32}$/u.test(name) ||
      ["default", "main", "active"].includes(name) ||
      !isRecord(raw)
    )
      continue;
    const profile: NonNullable<AppSettings["telegramProfiles"]>[string] = {};
    if (typeof raw.enabled === "boolean") profile.enabled = raw.enabled;
    if (Number.isSafeInteger(raw.allowedUserId))
      profile.allowedUserId = raw.allowedUserId as number;
    if (typeof raw.providerId === "string" && raw.providerId.length <= 256)
      profile.providerId = raw.providerId;
    if (typeof raw.model === "string" && raw.model.length <= 256) profile.model = raw.model;
    if (isGenerationThinkingLevel(raw.thinkingLevel)) profile.thinkingLevel = raw.thinkingLevel;
    if (typeof raw.draftPreviews === "boolean") profile.draftPreviews = raw.draftPreviews;
    if (["quiet", "thinking", "tools", "verbose"].includes(String(raw.activity)))
      profile.activity = raw.activity as NonNullable<typeof profile.activity>;
    if (raw.rendering === "rich" || raw.rendering === "html") profile.rendering = raw.rendering;
    if (["hidden", "mirror", "always"].includes(String(raw.voiceMode)))
      profile.voiceMode = raw.voiceMode as NonNullable<typeof profile.voiceMode>;
    if (typeof raw.workspaceId === "string" && raw.workspaceId.length <= 256)
      profile.workspaceId = raw.workspaceId;
    if (typeof raw.threadedMode === "boolean") profile.threadedMode = raw.threadedMode;
    result[name] = profile;
  }
  return result;
}

/** Gemini usage scope is the sole authority for the Google policy gate. */
function normalizedSettingsVisibility(settings: {
  hiddenModelsByProvider?: unknown;
  geminiUsageScope?: unknown;
}) {
  return withProviderPolicyHidden(
    normalizeHiddenModelsByProvider(settings.hiddenModelsByProvider),
    GOOGLE_PROVIDER_ID,
    settings.geminiUsageScope === "transcription_only",
  );
}

type ModelPreferenceFields = {
  pinnedModels?: unknown;
  recentModels?: unknown;
};

/**
 * Settings keys of retired features. Pre-1.0 nothing migrates them: they are
 * dropped whenever settings.json is read, so the next save leaves them out.
 * `modelPadPlacements` and `modelPadMetric` belonged to the Model Pad, which
 * the Agent Slider replaced.
 */
const RETIRED_SETTINGS_KEYS = ["modelPadPlacements", "modelPadMetric"] as const;

/**
 * Model-list pins and recent models: invalid entries are dropped, wrong
 * shapes removed. Both live in machine-local settings.json, never in the
 * portable config.json. Retired keys go too.
 */
function applyModelPreferences(source: ModelPreferenceFields, target: ModelPreferenceFields): void {
  const pins = normalizePinnedModels(source.pinnedModels);
  if (pins) target.pinnedModels = pins;
  else delete target.pinnedModels;
  const recents = normalizeRecentModels(source.recentModels);
  if (recents) target.recentModels = recents;
  else delete target.recentModels;
  for (const key of RETIRED_SETTINGS_KEYS) delete (target as Record<string, unknown>)[key];
}

type AgentSliderFields = {
  agentSlider?: unknown;
  agentSliderUnreadable?: unknown;
  lastThinkingLevel?: unknown;
};

/**
 * The new-chat model's thinking level (anything but a known level removed).
 * The Agent Slider lives only in the portable config.json, so a stray copy in
 * settings.json is dropped and can never shadow it.
 */
function applyAgentSliderSettings(source: AgentSliderFields, target: AgentSliderFields): void {
  delete target.agentSlider;
  delete target.agentSliderUnreadable;
  if (!isGenerationThinkingLevel(source.lastThinkingLevel)) delete target.lastThinkingLevel;
}

/** The portable Agent Slider, normalized for reading; a malformed hand edit reads as absent. */
export function portableAgentSlider(config: {
  agentSlider?: unknown;
}): AgentSliderSettings | undefined {
  return normalizeAgentSlider(config.agentSlider);
}

function normalizeSettingsShape(value: unknown): SettingsShape {
  const root = isRecord(value) ? structuredClone(value) : {};
  const { settings, ...rest } = root;
  if (!isRecord(settings)) return { ...rest, settings: {} };

  const normalized = structuredClone(settings);
  const keepString = (key: keyof AppSettings): void => {
    if (typeof settings[key] !== "string") delete normalized[key];
  };
  const keepBoolean = (key: keyof AppSettings): void => {
    if (typeof settings[key] !== "boolean") delete normalized[key];
  };
  for (const key of [
    "lastProviderId",
    "lastModel",
    "lastWorkspaceId",
    "voiceModel",
    "localVoiceModel",
    "voiceLanguage",
    "shortcutAccelerator",
    "dictationAccelerator",
    "scheduledDefaultTimezone",
    "profileName",
    "telegramProviderId",
    "telegramModel",
    "compactionEngine",
    "telegramWorkspaceId",
    "telegramActiveProfile",
  ] as const) {
    keepString(key);
  }
  for (const key of [
    "exaEnabled",
    "telegramEnabled",
    "shortcutEnabled",
    "dictationEnabled",
    "dictationHoldToTalk",
    "dictationSilenceStop",
    "dictationCleanup",
    "dictationSounds",
    "voiceTranslateToEnglish",
    "voiceTrimSilence",
    "localVoicePreload",
    "showLocalModelReasoning",
    "memoryEnabled",
    "skillsEnabled",
    "remoteAppControlsEnabled",
    "computerUseEnabled",
    "computerUseAlwaysAllow",
    "aidenLiveEnabled",
    "aidenLiveButtonVisible",
    "quickChatKeepOpenOnBlur",
    "botBubblesEnabled",
    "botBubblesFloatOverApps",
    "aidenLiveChatAccess",
    "aidenLiveChatAccessNoticeShown",
    "aidenLiveVoiceApprovals",
    "aidenLiveAppControl",
    "scheduledTasksEnabled",
    "scheduledDefaultMcpEnabled",
    "scheduledDefaultNotify",
    "chatCheckBacks",
    "keepAwakeWhileWorking",
    "telegramDraftPreviews",
    "telegramThreadedMode",
  ] as const) {
    keepBoolean(key);
  }
  if (!Number.isSafeInteger(settings.telegramAllowedUserId))
    delete normalized.telegramAllowedUserId;
  const quickChatDefaultPersistence = parseQuickChatDefaultPersistence(
    settings.quickChatDefaultPersistence,
  );
  if (quickChatDefaultPersistence) {
    normalized.quickChatDefaultPersistence = quickChatDefaultPersistence;
  } else {
    delete normalized.quickChatDefaultPersistence;
  }
  if (!isGenerationThinkingLevel(settings.telegramThinkingLevel))
    delete normalized.telegramThinkingLevel;
  if (!["quiet", "thinking", "tools", "verbose"].includes(String(settings.telegramActivity)))
    delete normalized.telegramActivity;
  if (settings.telegramRendering !== "rich" && settings.telegramRendering !== "html")
    delete normalized.telegramRendering;
  if (!["hidden", "mirror", "always"].includes(String(settings.telegramVoiceMode)))
    delete normalized.telegramVoiceMode;
  const telegramProfiles = normalizeTelegramProfiles(settings.telegramProfiles);
  if (telegramProfiles) normalized.telegramProfiles = telegramProfiles;
  else delete normalized.telegramProfiles;
  for (const key of [
    "voiceProvider",
    "geminiUsageScope",
    "chatTitleProviderId",
    "scheduledDefaultMode",
    "scheduledDefaultPermission",
  ] as const) {
    if (settings[key] !== undefined && typeof settings[key] !== "string") {
      delete normalized[key];
    }
  }
  if (settings.appControlPolicy !== undefined) {
    normalized.appControlPolicy = ["disabled", "ask", "safe"].includes(
      settings.appControlPolicy as string,
    )
      ? settings.appControlPolicy
      : "disabled";
  }
  // Assistant, appearance, and keybindings are versioned/tolerant nested
  // documents. Runtime consumers project supported values separately; the
  // persistence normalizer must retain every raw property and future value.
  if (settings.assistant !== undefined) {
    if (isRecord(settings.assistant)) normalized.assistant = structuredClone(settings.assistant);
    else delete normalized.assistant;
  }
  if (Object.prototype.hasOwnProperty.call(settings, "webSearch")) {
    const webSearch = parseWebSearchSettings(settings.webSearch);
    // A future Web Search document is user-owned durable state. Keep the raw
    // value in the settings file so an older build cannot turn an unknown
    // provider/version into a fresh default during an unrelated write. Runtime
    // consumers project unsupported values away below and therefore never see
    // this raw document.
    normalized.webSearch = webSearch ?? structuredClone(settings.webSearch);
  }
  if (Object.prototype.hasOwnProperty.call(settings, "webFetch")) {
    // Like Web Search: a future document stays on disk for the build that wrote it.
    normalized.webFetch =
      parseWebFetchSettings(settings.webFetch) ?? structuredClone(settings.webFetch);
  }
  const onboarding = parseOnboardingState(settings.onboarding);
  if (onboarding) normalized.onboarding = onboarding;
  else delete normalized.onboarding;
  for (const key of [
    "googleThinkingByModel",
    "codexThinkingByModel",
    "anthropicThinkingByModel",
    "providerThinkingByModel",
  ] as const) {
    if (settings[key] !== undefined && !isRecord(settings[key])) delete normalized[key];
  }
  if (settings.botMessaging !== false) delete normalized.botMessaging;
  if (settings.childChats !== false) delete normalized.childChats;
  const hiddenModelsByProvider = normalizedSettingsVisibility(settings);
  if (hiddenModelsByProvider) normalized.hiddenModelsByProvider = hiddenModelsByProvider;
  else delete normalized.hiddenModelsByProvider;
  applyModelPreferences(settings, normalized);
  applyAgentSliderSettings(settings, normalized);
  return {
    ...rest,
    settings: normalized as AppSettings,
  };
}

/** Safe projection for consumers; persistence retains unknown nested future data. */
export function runtimeSettingsFrom(settings: AppSettings): AppSettings {
  const runtime = structuredClone(settings);
  if (settings.botMessaging !== false) delete runtime.botMessaging;
  if (settings.childChats !== false) delete runtime.childChats;
  runtime.compactionEngine = compactionEngineFrom(settings.compactionEngine);
  if (settings.cacheWarmingEnabled !== undefined)
    runtime.cacheWarmingEnabled = settings.cacheWarmingEnabled === true;
  // Only a literal true pays for hour-long caches; anything hand-edited reads as off.
  if (settings.longPromptCacheRetention !== undefined)
    runtime.longPromptCacheRetention = settings.longPromptCacheRetention === true;
  if (
    settings.usageLimitWaitHours !== undefined &&
    !isUsageLimitWaitHours(settings.usageLimitWaitHours)
  )
    delete runtime.usageLimitWaitHours;
  // Only a literal true lets routines go ahead; anything else hand-edited reads as off.
  if (settings.botRoutinesGoAhead !== undefined && settings.botRoutinesGoAhead !== true)
    delete runtime.botRoutinesGoAhead;
  // A hand-edited approval mode that isn't one of the three reads as Ask, never as unset (which may be Auto).
  if (settings.approvalMode !== undefined && parseApprovalMode(settings.approvalMode) === undefined)
    runtime.approvalMode = "ask";
  if (
    settings.approvalModel !== undefined &&
    parseApprovalModel(settings.approvalModel) === undefined
  )
    delete runtime.approvalModel;
  if (settings.spendingLimits !== undefined) {
    const spendingLimits = parseSpendingLimitsSettings(settings.spendingLimits);
    if (spendingLimits === undefined) delete runtime.spendingLimits;
    else runtime.spendingLimits = spendingLimits;
  }
  if (settings.compactionModelOverrides !== undefined) {
    try {
      runtime.compactionModelOverrides = parseCompactionModelOverrides(
        settings.compactionModelOverrides,
      );
    } catch {
      delete runtime.compactionModelOverrides;
    }
  }
  const onboarding = parseOnboardingState(settings.onboarding);
  if (onboarding) runtime.onboarding = onboarding;
  else delete runtime.onboarding;
  if (settings.quickChatDefaultPersistence !== undefined) {
    const parsedQuickChatMode = parseQuickChatDefaultPersistence(
      settings.quickChatDefaultPersistence,
    );
    if (parsedQuickChatMode) runtime.quickChatDefaultPersistence = parsedQuickChatMode;
    else delete runtime.quickChatDefaultPersistence;
  }
  if (
    settings.quickChatKeepOpenOnBlur !== undefined &&
    typeof settings.quickChatKeepOpenOnBlur !== "boolean"
  ) {
    delete runtime.quickChatKeepOpenOnBlur;
  }
  for (const key of ["botBubblesEnabled", "botBubblesFloatOverApps"] as const) {
    if (settings[key] !== undefined && typeof settings[key] !== "boolean") delete runtime[key];
  }
  if (settings.webSearch !== undefined) {
    const webSearch = parseWebSearchSettings(settings.webSearch);
    if (webSearch) runtime.webSearch = webSearch;
    else delete runtime.webSearch;
  }
  if (settings.webFetch !== undefined) {
    const webFetch = parseWebFetchSettings(settings.webFetch);
    if (webFetch) runtime.webFetch = webFetch;
    else delete runtime.webFetch;
  }
  if (settings.tts !== undefined) {
    const tts = parseTtsSettingsDocument(settings.tts);
    if (tts) runtime.tts = tts;
    else delete runtime.tts;
  }
  const hiddenModelsByProvider = normalizedSettingsVisibility(settings);
  if (hiddenModelsByProvider) runtime.hiddenModelsByProvider = hiddenModelsByProvider;
  else delete runtime.hiddenModelsByProvider;
  applyModelPreferences(settings, runtime);
  applyAgentSliderSettings(settings, runtime);
  const retainKnownValue = (key: keyof AppSettings, allowed: readonly string[]): void => {
    const value = settings[key];
    if (value !== undefined && (typeof value !== "string" || !allowed.includes(value))) {
      delete runtime[key];
    }
  };
  retainKnownValue("voiceProvider", ["openai", "gemini", "local"]);
  retainKnownValue("geminiUsageScope", ["transcription_only", "models_and_transcription"]);
  retainKnownValue("chatTitleProviderId", ["automatic", "apple-foundation-models", "chat-model"]);
  retainKnownValue("scheduledDefaultMode", ["llm", "script"]);
  retainKnownValue("scheduledDefaultPermission", ["read-only", "full"]);
  retainKnownValue("telegramActivity", ["quiet", "thinking", "tools", "verbose"]);
  retainKnownValue("telegramRendering", ["rich", "html"]);
  retainKnownValue("telegramVoiceMode", ["hidden", "mirror", "always"]);
  retainKnownValue("dictationActivationMode", ["toggle", "hold", "hybrid"]);
  retainKnownValue("dictationLinuxPasteMethod", DICTATION_LINUX_PASTE_METHODS);
  retainKnownValue("dictationHistoryRetention", DICTATION_HISTORY_RETENTIONS);
  retainKnownValue("dictationHistoryAudio", DICTATION_HISTORY_AUDIO_POLICIES);
  if (settings.dictationDictionary !== undefined) {
    runtime.dictationDictionary = parseDictationDictionary(settings.dictationDictionary);
  }
  if (settings.dictationVocabulary !== undefined) {
    runtime.dictationVocabulary = parseDictationVocabulary(settings.dictationVocabulary);
  }
  if (
    settings.localVoiceIdleUnloadMinutes !== undefined &&
    !isLocalVoiceIdleUnloadMinutes(settings.localVoiceIdleUnloadMinutes)
  ) {
    delete runtime.localVoiceIdleUnloadMinutes;
  }
  if (settings.voiceLanguage !== undefined) {
    const voiceLanguage = normalizeLanguageIntent(settings.voiceLanguage);
    if (voiceLanguage) runtime.voiceLanguage = voiceLanguage;
    else delete runtime.voiceLanguage;
  }
  if (!Number.isSafeInteger(settings.telegramAllowedUserId)) delete runtime.telegramAllowedUserId;
  if (!isGenerationThinkingLevel(settings.telegramThinkingLevel))
    delete runtime.telegramThinkingLevel;
  const telegramProfiles = normalizeTelegramProfiles(settings.telegramProfiles);
  if (telegramProfiles) runtime.telegramProfiles = telegramProfiles;
  else delete runtime.telegramProfiles;
  if (settings.assistant !== undefined) {
    runtime.assistant = runtimeAssistantSettings(settings);
  }
  const projectThinkingMap = (
    key: "googleThinkingByModel" | "codexThinkingByModel" | "anthropicThinkingByModel",
    parse: (input: unknown) => Record<string, string>,
  ): void => {
    if (settings[key] === undefined) return;
    if (!isRecord(settings[key])) {
      delete runtime[key];
      return;
    }
    const safeEntries = Object.entries(settings[key])
      .slice(0, 256)
      .flatMap(([modelId, value]) => {
        try {
          return [[modelId, parse({ [modelId]: value })[modelId]]] as const;
        } catch {
          return [];
        }
      });
    if (safeEntries.length === 0) {
      delete runtime[key];
    } else {
      runtime[key] = Object.fromEntries(safeEntries) as never;
    }
  };
  projectThinkingMap("googleThinkingByModel", parseGoogleThinkingPreferences);
  projectThinkingMap("codexThinkingByModel", parseCodexThinkingPreferences);
  projectThinkingMap("anthropicThinkingByModel", parseAnthropicThinkingPreferences);
  if (settings.providerThinkingByModel !== undefined) {
    if (!isRecord(settings.providerThinkingByModel)) {
      delete runtime.providerThinkingByModel;
    } else {
      const providers: Array<[string, Record<string, GenerationThinkingLevel>]> = [];
      let retainedModels = 0;
      for (const [providerId, rawModels] of Object.entries(settings.providerThinkingByModel).slice(
        0,
        128,
      )) {
        if (!providerId || providerId.length > 256 || !isRecord(rawModels)) continue;
        const models: Record<string, GenerationThinkingLevel> = {};
        for (const [modelId, level] of Object.entries(rawModels).slice(0, 256)) {
          if (retainedModels >= 512) break;
          if (!modelId || modelId.length > 256 || !isGenerationThinkingLevel(level)) continue;
          models[modelId] = level;
          retainedModels += 1;
        }
        if (Object.keys(models).length > 0) providers.push([providerId, models]);
      }
      if (providers.length > 0) runtime.providerThinkingByModel = Object.fromEntries(providers);
      else delete runtime.providerThinkingByModel;
    }
  }
  return runtime;
}

/** A malformed off-list is cleaned, never a reason to drop the workspace. */
function withCleanCapabilityLists(workspace: Workspace): Workspace {
  const { disabledSkills, disabledMcpServerIds, ...rest } = workspace;
  return { ...rest, ...workspaceCapabilityFields({ disabledSkills, disabledMcpServerIds }) };
}

function normalizeLocalConfigShape(value: unknown): LocalConfigShape {
  const root = isRecord(value) ? structuredClone(value) : {};
  const { workspaces, seeded, aidenDirMigratedAt, webSearchProfileKind, ...rest } = root;
  const validWorkspaces = Array.isArray(workspaces)
    ? workspaces.filter(isWorkspace).map(withCleanCapabilityLists)
    : [];
  const workspaceIdCounts = new Map<string, number>();
  for (const workspace of validWorkspaces) {
    workspaceIdCounts.set(workspace.id, (workspaceIdCounts.get(workspace.id) ?? 0) + 1);
  }
  return {
    ...rest,
    workspaces: validWorkspaces.filter((workspace) => workspaceIdCounts.get(workspace.id) === 1),
    seeded: seeded === true,
    ...(typeof aidenDirMigratedAt === "number" ? { aidenDirMigratedAt } : {}),
    ...(webSearchProfileKind === "fresh" || webSearchProfileKind === "upgrade"
      ? { webSearchProfileKind }
      : {}),
  };
}

function isLocalConfigShapeSafe(value: unknown): boolean {
  if (!isRecord(value) || value.workspaces === undefined) return true;
  return (
    Array.isArray(value.workspaces) &&
    value.workspaces.every(isWorkspace) &&
    hasUniqueIds(value.workspaces) &&
    (value.webSearchProfileKind === undefined ||
      value.webSearchProfileKind === "fresh" ||
      value.webSearchProfileKind === "upgrade")
  );
}

function normalizeProviderModelCacheShape(value: unknown): ProviderModelCacheShape {
  const root = isRecord(value) ? structuredClone(value) : {};
  const { byProvider, ...rest } = root;
  const safeByProviderEntries: Array<[string, ProviderModelCacheEntry]> = [];
  if (isRecord(byProvider)) {
    for (const [providerId, rawEntry] of Object.entries(byProvider)) {
      if (!isRecord(rawEntry)) continue;
      const entry: ProviderModelCacheEntry = {};
      const models = normalizeModelIds(rawEntry.models);
      if (models !== undefined) entry.models = models;
      const modelMetadata = normalizeProviderModelMetadataMap(rawEntry.modelMetadata);
      if (modelMetadata !== undefined) {
        entry.modelMetadata = modelMetadata;
      }
      if (entry.models !== undefined || entry.modelMetadata !== undefined) {
        safeByProviderEntries.push([providerId, entry]);
      }
    }
  }
  return { ...rest, byProvider: Object.fromEntries(safeByProviderEntries) };
}

function sameProviderConnection(left: PortableProvider, right: PortableProvider): boolean {
  return (
    left.id === right.id &&
    left.kind === right.kind &&
    left.baseUrl === right.baseUrl &&
    left.needsKey === right.needsKey &&
    left.deployment === right.deployment
  );
}

async function fileEqualsContents(contents: Buffer, target: string): Promise<boolean> {
  try {
    return contents.equals(await readRegularFile(target, PORTABLE_CONFIG_MAX_BYTES));
  } catch {
    return false;
  }
}

async function writeFileAtomicallyIfAbsent(
  contents: Buffer,
  destination: string,
  ownedPublicationPaths: Set<string>,
): Promise<boolean> {
  if (await exists(destination)) return false;
  const staged = path.join(
    path.dirname(destination),
    `.${path.basename(destination)}.${randomUUID()}.tmp`,
  );
  let published = false;
  ownedPublicationPaths.add(destination);
  ownedPublicationPaths.add(staged);
  try {
    await fs.writeFile(staged, contents, { flag: "wx", mode: 0o600 });
    const stagedHandle = await fs.open(staged, "r");
    try {
      await stagedHandle.sync();
    } finally {
      await stagedHandle.close();
    }
    try {
      // A hard link publishes the fully copied sibling in one no-overwrite
      // operation. A crash before this point leaves only a disposable temp;
      // after it, the final archive necessarily names the complete file.
      await fs.link(staged, destination);
      published = true;
      const directoryHandle = await fs.open(path.dirname(destination), "r");
      try {
        await directoryHandle.sync();
      } finally {
        await directoryHandle.close();
      }
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error;
    }
  } finally {
    await fs.rm(staged, { force: true }).catch(() => undefined);
    ownedPublicationPaths.delete(staged);
    ownedPublicationPaths.delete(destination);
  }
  return published;
}

async function ensureCompleteLegacyArchive(
  sourceContents: Buffer,
  destination: string,
  ownedPublicationPaths: Set<string>,
): Promise<string> {
  if (await fileEqualsContents(sourceContents, destination)) return destination;
  if (await writeFileAtomicallyIfAbsent(sourceContents, destination, ownedPublicationPaths))
    return destination;
  if (await fileEqualsContents(sourceContents, destination)) return destination;

  // An older non-atomic migration may already have left the canonical archive
  // truncated, empty, or replaced by a non-file. Never overwrite it; preserve
  // the current complete source under a second atomically published name.
  const directory = path.dirname(destination);
  const recoveryPrefix = `${path.basename(destination)}.recovery-`;
  for (const entry of await fs.readdir(directory, { withFileTypes: true })) {
    if (!entry.name.startsWith(recoveryPrefix)) continue;
    const candidate = path.join(directory, entry.name);
    if (await fileEqualsContents(sourceContents, candidate)) return candidate;
  }
  const recovery = `${destination}.recovery-${new Date()
    .toISOString()
    .replace(/[:.]/g, "-")}-${randomUUID()}`;
  if (!(await writeFileAtomicallyIfAbsent(sourceContents, recovery, ownedPublicationPaths))) {
    throw new Error("Could not preserve the legacy config recovery archive.");
  }
  return recovery;
}

async function legacyArchiveState(
  source: string,
  destination: string,
): Promise<{ hasUsableSnapshot: boolean; matchesSource: boolean }> {
  const candidates = [destination];
  const directory = path.dirname(destination);
  const recoveryPrefix = `${path.basename(destination)}.recovery-`;
  try {
    for (const entry of await fs.readdir(directory, { withFileTypes: true })) {
      if (entry.name.startsWith(recoveryPrefix)) {
        candidates.push(path.join(directory, entry.name));
      }
    }
  } catch {
    // The canonical candidate below still establishes the ordinary state.
  }
  let hasUsableSnapshot = false;
  let sourceBytes: Buffer;
  try {
    sourceBytes = await readRegularFile(source, PORTABLE_CONFIG_MAX_BYTES);
  } catch {
    return { hasUsableSnapshot: false, matchesSource: false };
  }
  for (const candidate of candidates) {
    try {
      const candidateBytes = await readRegularFile(candidate, PORTABLE_CONFIG_MAX_BYTES);
      if (sourceBytes.equals(candidateBytes)) {
        return { hasUsableSnapshot: true, matchesSource: true };
      }
      const parsed = JSON.parse(decodeUtf8(candidateBytes));
      if (isRecord(parsed)) hasUsableSnapshot = true;
    } catch {
      // Truncated, linked, and special candidates do not prove a prior
      // authoritative snapshot and therefore cannot justify resurrection.
    }
  }
  return { hasUsableSnapshot, matchesSource: false };
}

// ── Provider intent / cache split ─────────────────────────────────────────────

/**
 * Separate a provider into portable intent and regenerable cache, carrying only
 * the keys the caller actually supplied so an upsert keeps the merge semantics
 * it had when all of this lived in one object.
 */
export function splitStoredProvider(provider: StoredProvider): {
  intent: PortableProvider;
  cache: ProviderModelCacheEntry;
} {
  const { models, modelMetadata, ...intent } = provider;
  if (modelMetadata !== undefined) {
    const custom = Object.fromEntries(
      Object.entries(modelMetadata)
        .filter(([, metadata]) => metadata.overrides !== undefined || metadata.manuallyAdded)
        .map(([id, metadata]) => [
          id,
          { ...metadata.overrides, ...(metadata.manuallyAdded ? { manuallyAdded: true } : {}) },
        ]),
    );
    if (Object.keys(custom).length) intent.customModelOptions = custom;
    else delete intent.customModelOptions;
  }
  const cache: ProviderModelCacheEntry = {};
  if ("models" in provider) cache.models = models;
  if ("modelMetadata" in provider) cache.modelMetadata = modelMetadata;
  return { intent, cache };
}

/** Recombine portable intent with this machine's discovery cache. */
export function composeStoredProvider(
  intent: PortableProvider,
  cache: ProviderModelCacheEntry | undefined,
): StoredProvider {
  // Runtime objects can come from hand-authored JSON despite the compile-time
  // Omit above. Never let portable cache fields bypass the validated local cache.
  const {
    models: _portableModels,
    modelMetadata: _portableMetadata,
    ...safeIntent
  } = intent as PortableProvider & Partial<StoredProvider>;
  const composed: StoredProvider = { ...safeIntent, models: cache?.models ?? [] };
  if (cache?.modelMetadata)
    composed.modelMetadata = Object.fromEntries(
      Object.entries(cache.modelMetadata).map(([id, metadata]) => {
        const { overrides: _overrides, manuallyAdded: _manual, ...detected } = metadata;
        return [id, detected];
      }),
    );
  for (const [id, options] of Object.entries(safeIntent.customModelOptions ?? {})) {
    const { manuallyAdded, ...overrides } = options;
    composed.modelMetadata ??= {};
    const detected = Object.prototype.hasOwnProperty.call(composed.modelMetadata, id)
      ? composed.modelMetadata[id]
      : undefined;
    composed.modelMetadata = {
      ...composed.modelMetadata,
      [id]: {
        source: "provider",
        ...detected,
        ...(Object.keys(overrides).length ? { overrides } : {}),
        ...(manuallyAdded ? { manuallyAdded: true } : {}),
      },
    };
    if (manuallyAdded && !composed.models.includes(id)) composed.models = [...composed.models, id];
  }
  return composed;
}

// ── Seeded README ─────────────────────────────────────────────────────────────

/**
 * Written next to config.json on first run. A template here rather than a repo
 * file because it documents a folder the user owns.
 */
export function portableReadme(): string {
  return `# ~/.aiden

This folder is yours. Aiden creates it on first run and re-reads it whenever the
window regains focus, so you can edit anything here by hand and the app picks the
change up without a restart.

## config.json

Your portable configuration. Copy it to another computer to take your setup with
you.

| Field | What it holds |
| --- | --- |
| \`providers\` | Custom provider connections: \`id\`, \`kind\`, \`label\`, \`baseUrl\`, \`needsKey\`, \`defaultModel\`, \`deployment\`. |
| \`providerIdAliases\` | Append-only record of provider IDs Aiden has renamed. Leave it alone unless you know why it exists. |
| \`mcpServers\` | MCP server definitions. Environment and header values, and a custom server's OAuth client secret, are not stored here: each keeps an \`aiden-secret:v1:…\` marker and the value lives in the keychain. A value typed here by hand is moved to encrypted storage when Aiden ingests the file, even while launch is pending. If secure storage is unavailable, the local connector stays blocked. Local commands added by hand run only after explicit review and approval in Settings → Connectors. |
| \`skills\` | Inline skills: \`name\`, \`description\`, \`instructions\`, \`enabled\`. |
| \`agentSlider\` | The Agent Slider: \`version\` (1), \`stops\` (3 to 7, left to right, each with an \`id\`, a \`label\` of up to 24 characters, an optional \`providerId\` and \`model\` given together, and an optional \`thinkingLevel\`) and \`homeStopId\`. A stop with no model reads as "Choose a model". If the slider is malformed it is ignored until you fix it or change it in the app. |

Aiden rewrites this file when you change those settings in the UI, so it round
trips in both directions. Invalid JSON is ignored in favour of the built-in
defaults, and nothing is written back until you next change one of these settings
from the UI.

On macOS and Linux this directory is private (0700), and configuration and
migration/recovery files are owner-only (0600). The directory may be a symlink
(for example from a dotfile manager) when the link, the folder holding it and the
folder it points to all belong to you; that folder is then made private. A
symlinked or hard-linked config file, or foreign ownership, blocks access. Use a dedicated
owned directory for AIDEN_CONFIG_DIR, never your home or a shared directory.
Windows permissions depend on its ACLs; chmod is not an equivalent guarantee.

## What is deliberately not here

**API keys and OAuth tokens, plus MCP environment and header values.** They are
encrypted against this computer's keychain and stay in Aiden's application-support
folder. After copying \`config.json\` to a new computer your providers appear with no
key attached and MCP servers ask for their values again; re-enter them there.
The generic launch card keeps saved values masked. Review and approve opens the
exact command, arguments and stored environment overrides in a native confirmation;
Cancel is the default, and changed values require a fresh review.

**Model lists.** \`providers[].models\` is discovery output rather than
configuration, so it is cached per computer and refilled when you refresh a
provider's models.

**Workspaces, UI preferences, and chat history.** Workspaces point at absolute
folder paths and git worktrees that exist on one computer only, so they stay
on that computer along with your theme, sidebar, and window state.

## skill/ and skills/

Folder-based Agent Skills, one folder per skill with a \`SKILL.md\` inside:

\`\`\`
~/.aiden/skills/my-skill/SKILL.md
\`\`\`

These are separate from the \`skills\` array in \`config.json\`. The array holds
skills typed into Aiden's UI; these folders hold skills that live as files and can
be version-controlled. Both are offered to the agent.

## scripts/

Executables that scheduled tasks may run by name.
`;
}

// ── Store bundle ──────────────────────────────────────────────────────────────

export type PortableConfigStores = ReturnType<typeof createPortableConfigStores>;

async function exists(target: string): Promise<boolean> {
  try {
    await fs.lstat(target);
    return true;
  } catch {
    return false;
  }
}

function appendMissingById<T extends { id: string }>(current: T[], recovered: T[]): T[] {
  const ids = new Set(current.map((item) => item.id));
  return [...current, ...recovered.filter((item) => !ids.has(item.id))];
}

function appendMissingSettings(
  current: Record<string, unknown>,
  recovered: Record<string, unknown>,
): Record<string, unknown> {
  const merged = structuredClone(current);
  for (const [key, recoveredValue] of Object.entries(recovered)) {
    if (!Object.prototype.hasOwnProperty.call(current, key)) {
      setRecordEntry(merged, key, structuredClone(recoveredValue));
      continue;
    }
    const currentValue = current[key];
    if (isRecord(currentValue) && isRecord(recoveredValue)) {
      setRecordEntry(merged, key, appendMissingSettings(currentValue, recoveredValue));
    }
  }
  return merged;
}

/**
 * Build the four stores plus the one-time migration that fills them.
 *
 * `localRoot` is left undefined by the Electron binding so DataStore falls back
 * to `app.getPath("userData")`; tests pass a temp directory instead.
 */
export function createPortableConfigStores(
  portableRoot: () => string,
  localRoot?: () => string,
  testHooks: {
    beforeLocalProtectedPublish?: () => Promise<void>;
    beforeLegacyArchive?: () => Promise<void>;
    beforePortableExternalCacheCommit?: (
      previous: PortableConfigShape | null,
      next: PortableConfigShape,
    ) => void;
    beforePortableWritePublish?: (
      previous: PortableConfigShape | null,
      next: PortableConfigShape,
    ) => void;
    afterPortableWritePublish?: (
      previous: PortableConfigShape | null,
      next: PortableConfigShape,
    ) => void;
    beforeSettingsExternalCacheCommit?: (
      previous: SettingsShape | null,
      next: SettingsShape,
    ) => void;
    beforeSettingsWritePublish?: (previous: SettingsShape | null, next: SettingsShape) => void;
    afterSettingsWritePublish?: (previous: SettingsShape | null, next: SettingsShape) => void;
    beforeProviderModelExternalCacheCommit?: (
      previous: ProviderModelCacheShape | null,
      next: ProviderModelCacheShape,
    ) => void;
    beforeProviderModelWritePublish?: (
      previous: ProviderModelCacheShape | null,
      next: ProviderModelCacheShape,
    ) => void;
    afterProviderModelWritePublish?: (
      previous: ProviderModelCacheShape | null,
      next: ProviderModelCacheShape,
    ) => void;
  } = {},
) {
  const archivePublicationPaths = new Set<string>();

  interface ProtectAncestorSignature {
    path: string;
    dev: bigint;
    ino: bigint;
    mode: bigint;
    uid: bigint;
  }

  interface ProtectSymlinkHopSignature {
    path: string;
    target: string;
    requireCurrentUser: boolean;
    dev: bigint;
    ino: bigint;
    mode: bigint;
    uid: bigint;
    size: bigint;
    mtimeNs: bigint;
    ctimeNs: bigint;
    birthtimeNs: bigint;
  }

  interface ProtectTraversedDirSignature {
    path: string;
    dev: bigint;
    ino: bigint;
  }

  interface ProtectFileSignature {
    path: string;
    dev: bigint;
    ino: bigint;
    size: bigint;
    mtimeNs: bigint;
    ctimeNs: bigint;
  }

  interface ProtectSignature {
    root: string;
    canonical: string;
    homeDir: string;
    uid: bigint;
    ancestors: readonly ProtectAncestorSignature[];
    symlinkHops: readonly ProtectSymlinkHopSignature[];
    traversedDirectories: readonly ProtectTraversedDirSignature[];
    dir: ProtectFileSignature;
    configFile: { present: false; path: string } | ({ present: true } & ProtectFileSignature);
    secondaryFiles: readonly ProtectFileSignature[];
  }

  async function lstatMaybeMissing(targetPath: string): Promise<BigIntStats | null> {
    try {
      return await fs.lstat(targetPath, { bigint: true });
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return null;
      throw error;
    }
  }

  function isSafeAncestorStat(st: BigIntStats, uid: bigint): boolean {
    return (
      st.isDirectory() &&
      !st.isSymbolicLink() &&
      (st.uid === 0n || st.uid === uid) &&
      ((st.mode & 0o022n) === 0n || (st.mode & 0o1000n) !== 0n)
    );
  }

  function isValidSymlinkHopStat(
    st: BigIntStats,
    requireCurrentUser: boolean,
    uid: bigint,
  ): boolean {
    return (
      st.isSymbolicLink() && (requireCurrentUser ? st.uid === uid : st.uid === 0n || st.uid === uid)
    );
  }

  function isPrivateDirStat(st: BigIntStats, uid: bigint): boolean {
    return (
      st.isDirectory() && !st.isSymbolicLink() && st.uid === uid && (st.mode & 0o7777n) === 0o700n
    );
  }

  function isPrivateSingleLinkFileStat(st: BigIntStats, uid: bigint): boolean {
    return (
      st.isFile() &&
      !st.isSymbolicLink() &&
      st.uid === uid &&
      (st.mode & 0o7777n) === 0o600n &&
      st.nlink === 1n
    );
  }

  async function verifyProtectSignature(
    sig: ProtectSignature,
    root: string,
    uid: bigint,
  ): Promise<boolean> {
    if (sig.root !== root || sig.uid !== uid || sig.homeDir !== os.homedir()) {
      return false;
    }
    try {
      const [
        ancestorStats,
        symlinkStats,
        symlinkTargets,
        traversedStats,
        dirStat,
        configStat,
        secondaryStats,
      ] = await Promise.all([
        Promise.all(sig.ancestors.map((entry) => fs.lstat(entry.path, { bigint: true }))),
        Promise.all(sig.symlinkHops.map((entry) => fs.lstat(entry.path, { bigint: true }))),
        Promise.all(sig.symlinkHops.map((entry) => fs.readlink(entry.path))),
        Promise.all(
          sig.traversedDirectories.map((entry) => fs.lstat(entry.path, { bigint: true })),
        ),
        fs.lstat(sig.dir.path, { bigint: true }),
        lstatMaybeMissing(sig.configFile.path),
        Promise.all(sig.secondaryFiles.map((entry) => fs.lstat(entry.path, { bigint: true }))),
      ]);
      for (let i = 0; i < sig.ancestors.length; i += 1) {
        const expected = sig.ancestors[i]!;
        const actual = ancestorStats[i]!;
        if (
          !isSafeAncestorStat(actual, uid) ||
          actual.dev !== expected.dev ||
          actual.ino !== expected.ino ||
          actual.mode !== expected.mode ||
          actual.uid !== expected.uid
        ) {
          return false;
        }
      }
      for (let i = 0; i < sig.symlinkHops.length; i += 1) {
        const expected = sig.symlinkHops[i]!;
        const actual = symlinkStats[i]!;
        if (
          symlinkTargets[i] !== expected.target ||
          !isValidSymlinkHopStat(actual, expected.requireCurrentUser, uid) ||
          actual.dev !== expected.dev ||
          actual.ino !== expected.ino ||
          actual.mode !== expected.mode ||
          actual.uid !== expected.uid ||
          actual.size !== expected.size ||
          actual.mtimeNs !== expected.mtimeNs ||
          actual.ctimeNs !== expected.ctimeNs ||
          actual.birthtimeNs !== expected.birthtimeNs
        ) {
          return false;
        }
      }
      for (let i = 0; i < sig.traversedDirectories.length; i += 1) {
        const expected = sig.traversedDirectories[i]!;
        const actual = traversedStats[i]!;
        if (
          !actual.isDirectory() ||
          actual.isSymbolicLink() ||
          actual.dev !== expected.dev ||
          actual.ino !== expected.ino
        ) {
          return false;
        }
      }
      if (
        !isPrivateDirStat(dirStat, uid) ||
        dirStat.dev !== sig.dir.dev ||
        dirStat.ino !== sig.dir.ino ||
        dirStat.size !== sig.dir.size ||
        dirStat.mtimeNs !== sig.dir.mtimeNs ||
        dirStat.ctimeNs !== sig.dir.ctimeNs
      ) {
        return false;
      }
      if (!sig.configFile.present) {
        if (configStat !== null) return false;
      } else if (
        configStat === null ||
        !isPrivateSingleLinkFileStat(configStat, uid) ||
        configStat.dev !== sig.configFile.dev ||
        configStat.ino !== sig.configFile.ino ||
        configStat.size !== sig.configFile.size ||
        configStat.mtimeNs !== sig.configFile.mtimeNs ||
        configStat.ctimeNs !== sig.configFile.ctimeNs
      ) {
        return false;
      }
      for (let i = 0; i < sig.secondaryFiles.length; i += 1) {
        const expected = sig.secondaryFiles[i]!;
        const actual = secondaryStats[i]!;
        if (
          !isPrivateSingleLinkFileStat(actual, uid) ||
          actual.dev !== expected.dev ||
          actual.ino !== expected.ino ||
          actual.size !== expected.size ||
          actual.mtimeNs !== expected.mtimeNs ||
          actual.ctimeNs !== expected.ctimeNs
        ) {
          return false;
        }
      }
      return true;
    } catch {
      return false;
    }
  }

  function classifyManagedSecondaryEntry(
    entry: string,
    portableDirectory: boolean,
    configFilePath: string,
  ): { managed: boolean; isArchive: boolean } {
    const archive = `${LOCAL_CONFIG_FILENAME}${LEGACY_CONFIG_ARCHIVE_SUFFIX}`;
    const isArchive =
      !portableDirectory &&
      (entry === archive ||
        /^config\.json\.pre-aiden-dir\.recovery-\d{4}-\d{2}-\d{2}T\d{2}-\d{2}-\d{2}-\d{3}Z-[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/u.test(
          entry,
        ));
    const isCorrupt =
      /^config\.json\.invalid-\d{4}-\d{2}-\d{2}T\d{2}-\d{2}-\d{2}-\d{3}Z-[a-f0-9]{8}$/u.test(entry);
    const isConflict =
      /^config\.json\.conflict-[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/u.test(
        entry,
      );
    const isStaged =
      /^\.config\.json(?:\.pre-aiden-dir(?:\.recovery-\d{4}-\d{2}-\d{2}T\d{2}-\d{2}-\d{2}-\d{3}Z-[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12})?)?\.[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}\.tmp$/u.test(
        entry,
      );
    return {
      isArchive,
      managed:
        isArchive ||
        isCorrupt ||
        isConflict ||
        isStaged ||
        isDataStoreRecoveryFile(entry, configFilePath),
    };
  }

  function sameDirBaseline(left: BigIntStats, right: BigIntStats): boolean {
    return (
      left.dev === right.dev &&
      left.ino === right.ino &&
      left.size === right.size &&
      left.mtimeNs === right.mtimeNs &&
      left.ctimeNs === right.ctimeNs
    );
  }

  async function captureProtectSignature(
    root: string,
    portableDirectory: boolean,
    resolution: PrivateDirectoryResolution,
    dirBeforeScan: BigIntStats,
    secondaryPaths: readonly string[],
    uid: bigint,
  ): Promise<ProtectSignature | undefined> {
    if (!isPrivateDirStat(dirBeforeScan, uid)) return undefined;
    const configPath = path.join(root, PORTABLE_CONFIG_FILENAME);
    try {
      const [
        ancestorStats,
        symlinkStats,
        traversedStats,
        dirBeforeVerify,
        verifyEntries,
        configStat,
        secondaryStats,
      ] = await Promise.all([
        Promise.all(resolution.ancestors.map((entry) => fs.lstat(entry, { bigint: true }))),
        Promise.all(resolution.symlinkHops.map((entry) => fs.lstat(entry.path, { bigint: true }))),
        Promise.all(
          resolution.traversedDirectories.map((entry) => fs.lstat(entry, { bigint: true })),
        ),
        fs.lstat(resolution.canonical, { bigint: true }),
        fs.readdir(resolution.canonical),
        lstatMaybeMissing(configPath),
        Promise.all(secondaryPaths.map((entry) => fs.lstat(entry, { bigint: true }))),
      ]);
      const dirStat = await fs.lstat(resolution.canonical, { bigint: true });
      if (
        !isPrivateDirStat(dirBeforeVerify, uid) ||
        !isPrivateDirStat(dirStat, uid) ||
        !sameDirBaseline(dirBeforeScan, dirBeforeVerify) ||
        !sameDirBaseline(dirBeforeScan, dirStat)
      ) {
        return undefined;
      }
      const scannedSecondarySet = new Set(secondaryPaths);
      let verifiedManagedCount = 0;
      for (const entry of verifyEntries) {
        const { managed, isArchive } = classifyManagedSecondaryEntry(
          entry,
          portableDirectory,
          configPath,
        );
        if (!managed) continue;
        const candidatePath = path.join(root, entry);
        if (isArchive) {
          const archiveStat = await lstatMaybeMissing(candidatePath);
          if (!archiveStat || archiveStat.isDirectory()) continue;
        }
        if (!scannedSecondarySet.has(candidatePath)) return undefined;
        verifiedManagedCount += 1;
      }
      if (verifiedManagedCount !== scannedSecondarySet.size) return undefined;

      const ancestors: ProtectAncestorSignature[] = [];
      for (let i = 0; i < resolution.ancestors.length; i += 1) {
        const entryPath = resolution.ancestors[i]!;
        const st = ancestorStats[i]!;
        if (!isSafeAncestorStat(st, uid)) return undefined;
        ancestors.push({
          path: entryPath,
          dev: st.dev,
          ino: st.ino,
          mode: st.mode,
          uid: st.uid,
        });
      }
      const symlinkHops: ProtectSymlinkHopSignature[] = [];
      for (let i = 0; i < resolution.symlinkHops.length; i += 1) {
        const hop = resolution.symlinkHops[i]!;
        const st = symlinkStats[i]!;
        if (!isValidSymlinkHopStat(st, hop.requireCurrentUser, uid)) return undefined;
        symlinkHops.push({
          path: hop.path,
          target: hop.target,
          requireCurrentUser: hop.requireCurrentUser,
          dev: st.dev,
          ino: st.ino,
          mode: st.mode,
          uid: st.uid,
          size: st.size,
          mtimeNs: st.mtimeNs,
          ctimeNs: st.ctimeNs,
          birthtimeNs: st.birthtimeNs,
        });
      }
      const traversedDirectories: ProtectTraversedDirSignature[] = [];
      for (let i = 0; i < resolution.traversedDirectories.length; i += 1) {
        const entryPath = resolution.traversedDirectories[i]!;
        const st = traversedStats[i]!;
        if (!st.isDirectory() || st.isSymbolicLink()) return undefined;
        traversedDirectories.push({ path: entryPath, dev: st.dev, ino: st.ino });
      }
      let configFile: ProtectSignature["configFile"];
      if (configStat === null) {
        configFile = { present: false, path: configPath };
      } else {
        if (!isPrivateSingleLinkFileStat(configStat, uid)) return undefined;
        configFile = {
          present: true,
          path: configPath,
          dev: configStat.dev,
          ino: configStat.ino,
          size: configStat.size,
          mtimeNs: configStat.mtimeNs,
          ctimeNs: configStat.ctimeNs,
        };
      }
      const secondaryFiles: ProtectFileSignature[] = [];
      for (let i = 0; i < secondaryPaths.length; i += 1) {
        const entryPath = secondaryPaths[i]!;
        const st = secondaryStats[i]!;
        if (!isPrivateSingleLinkFileStat(st, uid)) return undefined;
        secondaryFiles.push({
          path: entryPath,
          dev: st.dev,
          ino: st.ino,
          size: st.size,
          mtimeNs: st.mtimeNs,
          ctimeNs: st.ctimeNs,
        });
      }
      return {
        root,
        canonical: resolution.canonical,
        homeDir: os.homedir(),
        uid,
        ancestors,
        symlinkHops,
        traversedDirectories,
        dir: {
          path: resolution.canonical,
          dev: dirStat.dev,
          ino: dirStat.ino,
          size: dirStat.size,
          mtimeNs: dirStat.mtimeNs,
          ctimeNs: dirStat.ctimeNs,
        },
        configFile,
        secondaryFiles,
      };
    } catch {
      return undefined;
    }
  }

  async function protectConfigDirectory(
    root: string,
    portableDirectory: boolean,
    ownedPublicationPaths: Iterable<string> = [],
  ): Promise<{
    resolution: PrivateDirectoryResolution;
    dirBeforeScan: BigIntStats;
    secondaryPaths: string[];
  }> {
    const liveOwnedPaths: Iterable<string> = {
      *[Symbol.iterator]() {
        yield* ownedPublicationPaths;
        yield* archivePublicationPaths;
      },
    };
    const resolution = await ensurePrivateDirectoryAsync(root);
    const file = path.join(root, PORTABLE_CONFIG_FILENAME);
    await hardenPrivateFileAsync(file, liveOwnedPaths);
    const dirBeforeScan = await fs.lstat(resolution.canonical, { bigint: true });
    const protectedSecondary: string[] = [];
    for (const entry of await fs.readdir(root)) {
      const { managed, isArchive } = classifyManagedSecondaryEntry(entry, portableDirectory, file);
      if (!managed) continue;
      const secondaryPath = path.join(root, entry);
      if (isArchive) {
        const archiveStat = await lstatMaybeMissing(secondaryPath);
        if (!archiveStat || archiveStat.isDirectory()) continue;
      }
      await hardenPrivateFileAsync(secondaryPath, liveOwnedPaths);
      protectedSecondary.push(secondaryPath);
    }
    return { resolution, dirBeforeScan, secondaryPaths: protectedSecondary };
  }

  function createCachedProtector(
    resolveRoot: () => Promise<string> | string,
    portableDirectory: boolean,
  ): (ownedPaths?: readonly string[]) => Promise<void> {
    let cachedSignature: ProtectSignature | undefined;
    let invalidationEpoch = 0;
    let storeOwnedPathsRef: readonly string[] | undefined;
    return async (ownedPaths?: readonly string[]): Promise<void> => {
      if (ownedPaths !== undefined) {
        storeOwnedPathsRef = ownedPaths;
      }
      const activeOwnedGetter = (): readonly string[] =>
        ownedPaths !== undefined ? ownedPaths : (storeOwnedPathsRef ?? []);
      const liveStoreOwned: Iterable<string> = {
        *[Symbol.iterator]() {
          yield* activeOwnedGetter();
        },
      };
      const hasActivePublications = (): boolean =>
        activeOwnedGetter().length > 0 || archivePublicationPaths.size > 0;

      const root = await resolveRoot();
      const uid = typeof process.getuid === "function" ? BigInt(process.getuid()) : undefined;
      const canUseCache =
        process.platform !== "win32" && uid !== undefined && !hasActivePublications();
      if (!canUseCache) {
        cachedSignature = undefined;
        invalidationEpoch += 1;
        await protectConfigDirectory(root, portableDirectory, liveStoreOwned);
        return;
      }
      if (
        cachedSignature &&
        !hasActivePublications() &&
        (await verifyProtectSignature(cachedSignature, root, uid))
      ) {
        return;
      }
      cachedSignature = undefined;
      const epochAtStart = invalidationEpoch;
      const { resolution, dirBeforeScan, secondaryPaths } = await protectConfigDirectory(
        root,
        portableDirectory,
        liveStoreOwned,
      );
      if (epochAtStart === invalidationEpoch && !hasActivePublications()) {
        const freshUid =
          typeof process.getuid === "function" ? BigInt(process.getuid()) : undefined;
        if (freshUid === uid) {
          const captured = await captureProtectSignature(
            root,
            portableDirectory,
            resolution,
            dirBeforeScan,
            secondaryPaths,
            uid,
          );
          if (epochAtStart === invalidationEpoch && !hasActivePublications()) {
            cachedSignature = captured;
          }
        }
      }
    };
  }

  const protectPortable = createCachedProtector(() => portableRoot(), true);
  const protectLocal = createCachedProtector(
    async () =>
      localRoot ? localRoot() : (await import("../platform.js")).app.getPath("userData"),
    false,
  );
  const portable = new DataStore<PortableConfigShape>(
    PORTABLE_CONFIG_FILENAME,
    emptyPortableConfig(),
    portableRoot,
    // This is the one file a person edits by hand, so a JSON typo must not be
    // silently overwritten with defaults the next time anything writes.
    {
      beforeAccess: protectPortable,
      fileMode: 0o600,
      maxBytes: PORTABLE_CONFIG_MAX_BYTES,
      normalize: normalizePortableSkillBounds,
      isSafe: portableSkillBoundsAreSafe,
      preserveCorruptFile: true,
      reloadBeforeWrite: true,
      rejectCorruptWrite: true,
      rejectUnsafeWrite: true,
      rejectExternalChanges: true,
      beforeExternalCacheCommit: testHooks.beforePortableExternalCacheCommit,
      beforeWritePublish: testHooks.beforePortableWritePublish,
      afterWritePublish: testHooks.afterPortableWritePublish,
    },
  );
  const settings = new DataStore<SettingsShape>(SETTINGS_FILENAME, { settings: {} }, localRoot, {
    normalize: normalizeSettingsShape,
    preserveCorruptFile: true,
    reloadBeforeWrite: true,
    rejectCorruptWrite: true,
    rejectExternalChanges: true,
    beforeExternalCacheCommit: testHooks.beforeSettingsExternalCacheCommit,
    beforeWritePublish: testHooks.beforeSettingsWritePublish,
    afterWritePublish: testHooks.afterSettingsWritePublish,
  });
  const local = new DataStore<LocalConfigShape>(
    LOCAL_CONFIG_FILENAME,
    { workspaces: [], seeded: false },
    localRoot,
    {
      beforeAccess: protectLocal,
      fileMode: 0o600,
      maxBytes: PORTABLE_CONFIG_MAX_BYTES,
      normalize: normalizeLocalConfigShape,
      isSafe: isLocalConfigShapeSafe,
      reloadBeforeWrite: true,
      rejectCorruptWrite: true,
      rejectUnsafeWrite: true,
      rejectExternalChanges: true,
      beforeProtectedPublish: testHooks.beforeLocalProtectedPublish,
    },
  );
  const modelCache = new DataStore<ProviderModelCacheShape>(
    PROVIDER_MODEL_CACHE_FILENAME,
    { byProvider: {} },
    localRoot,
    {
      normalize: normalizeProviderModelCacheShape,
      // Regenerated from provider model listings; a rescue copy would only litter.
      preserveCorruptFile: false,
      beforeExternalCacheCommit: testHooks.beforeProviderModelExternalCacheCommit,
      beforeWritePublish: testHooks.beforeProviderModelWritePublish,
      afterWritePublish: testHooks.afterProviderModelWritePublish,
    },
  );

  let migrationPromise: Promise<boolean> | null = null;

  /** Seed the README if absent. Never overwrites a copy the user has edited. */
  async function ensureReadme(): Promise<void> {
    const target = path.join(portableRoot(), PORTABLE_README_FILENAME);
    await protectPortable();
    try {
      await fs.writeFile(target, portableReadme(), { encoding: "utf-8", flag: "wx" });
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error;
    }
  }

  async function runMigration(): Promise<boolean> {
    const legacyPath = await local.path();
    const archivePath = `${legacyPath}${LEGACY_CONFIG_ARCHIVE_SUFFIX}`;
    // The legacy file *is* <localRoot>/config.json, so this read sees the
    // pre-split superset. The extra keys survive the cast and are picked off
    // below before the file is slimmed.
    const loaded = (await local.load()) as LocalConfigShape & LegacyConfigShape;
    if ((await local.loadedFromCorruptFile()) || (await local.loadedFromUnsafeFile())) {
      await ensureReadme();
      return false;
    }
    const loadedLegacyContents = await local.loadedDiskContents();
    if (typeof loaded.aidenDirMigratedAt === "number") return true;
    const legacy: LegacyConfigShape = loaded;

    const portablePath = await portable.path();
    const portableExists = await exists(portablePath);
    const loadedPortable = portableExists ? await portable.load() : {};
    if (portableExists && (await portable.loadedFromCorruptFile())) {
      await ensureReadme();
      return false;
    }
    if (portableExists && !isRecord(loadedPortable)) {
      await ensureReadme();
      return false;
    }
    const existingPortable = loadedPortable as Partial<PortableConfigShape>;
    const has = (key: string) => Object.prototype.hasOwnProperty.call(existingPortable, key);
    const existingProviders = existingPortable.providers;
    const validExistingProviders = isPortableProviderList(existingProviders)
      ? existingProviders
      : undefined;
    if (has("providers") && !validExistingProviders) {
      await ensureReadme();
      return false;
    }
    const existingAliases = existingPortable.providerIdAliases;
    const safeExistingAliases = isProviderAliasMap(existingAliases) ? existingAliases : undefined;
    if (has("providerIdAliases") && !safeExistingAliases) {
      await ensureReadme();
      return false;
    }
    if (
      safeExistingAliases &&
      validExistingProviders &&
      !providerAliasSourcesAreInactive(safeExistingAliases, validExistingProviders)
    ) {
      await ensureReadme();
      return false;
    }
    const existingMcpServers = withoutRetiredMcpServers(existingPortable.mcpServers);
    const safeExistingMcpServers = isMcpServerList(existingMcpServers)
      ? existingMcpServers
      : undefined;
    if (has("mcpServers") && !safeExistingMcpServers) {
      await ensureReadme();
      return false;
    }
    const safeExistingSkills = isSkillList(existingPortable.skills)
      ? existingPortable.skills
      : undefined;
    if (has("skills") && !safeExistingSkills) {
      await ensureReadme();
      return false;
    }

    // Do not archive a connection string containing embedded credentials or
    // URL-only state that the portable schema intentionally forbids.
    if (Array.isArray(legacy.providers) && legacy.providers.some(hasSensitiveProviderUrl)) {
      await ensureReadme();
      return false;
    }
    const structurallyValidLegacyProviders = Array.isArray(legacy.providers)
      ? legacy.providers.flatMap((candidate) => {
          const normalized = normalizeStoredProvider(candidate);
          return normalized ? [normalized] : [];
        })
      : [];
    const legacyProviderIdCounts = new Map<string, number>();
    for (const candidate of structurallyValidLegacyProviders) {
      legacyProviderIdCounts.set(candidate.id, (legacyProviderIdCounts.get(candidate.id) ?? 0) + 1);
    }
    const legacyProviders = structurallyValidLegacyProviders.filter(
      (candidate) => legacyProviderIdCounts.get(candidate.id) === 1,
    );
    const legacySplit = legacyProviders.map((provider) => splitStoredProvider(provider));
    // If an earlier attempt published the portable split and archived snapshot
    // A, but a descriptor edit changed the still-live legacy source to B before
    // slimming, the retry must surface B's non-conflicting additions instead of
    // merely filing them away in a recovery archive.
    const archiveState = await legacyArchiveState(legacyPath, archivePath);
    const recoveringLateLegacyEdit =
      portableExists && archiveState.hasUsableSnapshot && !archiveState.matchesSource;
    const recoveredProviderIntents = legacySplit.map(({ intent }) => intent);
    const portableProviders = validExistingProviders
      ? recoveringLateLegacyEdit
        ? appendMissingById(validExistingProviders, recoveredProviderIntents)
        : validExistingProviders
      : recoveredProviderIntents;
    if (
      safeExistingAliases &&
      !providerAliasSourcesAreInactive(safeExistingAliases, portableProviders)
    ) {
      await ensureReadme();
      return false;
    }
    const recoveredMcpServers = normalizeLegacyMcpServers(legacy.mcpServers);
    const recoveredSkills = normalizeLegacySkills(legacy.skills);
    const nextPortable: PortableConfigShape = {
      ...existingPortable,
      providers: portableProviders,
      providerIdAliases: safeExistingAliases
        ? safeExistingAliases
        : isProviderAliasMap(legacy.providerIdAliases) &&
            providerAliasSourcesAreInactive(legacy.providerIdAliases, portableProviders)
          ? legacy.providerIdAliases
          : {},
      mcpServers: safeExistingMcpServers
        ? recoveringLateLegacyEdit
          ? appendMissingById(safeExistingMcpServers, recoveredMcpServers)
          : safeExistingMcpServers
        : recoveredMcpServers,
      skills: safeExistingSkills
        ? recoveringLateLegacyEdit
          ? appendMissingById(safeExistingSkills, recoveredSkills)
          : safeExistingSkills
        : recoveredSkills,
    };
    if (JSON.stringify(nextPortable) !== JSON.stringify(existingPortable)) {
      await portable.save(nextPortable);
    }

    const portableProviderById = new Map(portableProviders.map((intent) => [intent.id, intent]));
    const cacheable = legacySplit.flatMap(({ intent, cache }, index) =>
      !portableProviderById.has(legacyProviders[index].id) ||
      !sameProviderConnection(portableProviderById.get(legacyProviders[index].id)!, intent) ||
      (cache.models === undefined && cache.modelMetadata === undefined)
        ? []
        : [[legacyProviders[index].id, cache] as const],
    );
    if (cacheable.length > 0)
      await modelCache.update((draft) => {
        for (const [id, cache] of cacheable) {
          setRecordEntry(
            draft.byProvider,
            id,
            mergeProviderModelCacheEntries(cache, ownRecordEntry(draft.byProvider, id)),
          );
        }
      });

    if (!(await exists(await settings.path()))) {
      await settings.save(normalizeSettingsShape({ settings: legacy.settings }));
    } else if (recoveringLateLegacyEdit && isRecord(legacy.settings)) {
      await settings.update((document) => {
        const recovered = normalizeSettingsShape({
          // The split settings file may have received a still-newer edit after
          // the interrupted migration. Recover only missing legacy fields;
          // the already-split value wins every conflict.
          settings: appendMissingSettings(
            document.settings as unknown as Record<string, unknown>,
            legacy.settings as unknown as Record<string, unknown>,
          ),
        });
        document.settings = recovered.settings;
      });
    }

    await ensureReadme();

    // Consume the legacy file. Archiving is not a courtesy copy: if the
    // pre-split superset stayed at config.json, then a user who deleted the
    // portable file to start clean would have every provider, MCP server, and
    // skill they had since removed resurrected from it. Retiring it is what
    // makes an absent portable file mean "use defaults".
    //
    // Copy-then-overwrite rather than rename, so no crash window leaves the
    // legacy fields existing in neither file. A rename that succeeded before the
    // slimmed write landed would lose the user's workspaces: the next launch
    // would find config.json missing, fall back to defaults, and only the
    // archive would still hold them. With a copy, an interrupted run finds the
    // original still in place and simply converges on the next attempt.
    // Never overwrite an archive that already exists: on a retry the file at
    // legacyPath may already be the slimmed version, and copying that over the
    // archive would destroy the only remaining copy of the legacy fields.
    if (await exists(legacyPath)) {
      if (loadedLegacyContents === null) {
        throw new Error("Cannot archive a legacy config that was not loaded from disk.");
      }
      await testHooks.beforeLegacyArchive?.();
      await ensureCompleteLegacyArchive(loadedLegacyContents, archivePath, archivePublicationPaths);
    }

    try {
      const nextLocal = structuredClone(loaded) as unknown as Record<string, unknown>;
      // Consume only fields that this split explicitly owns. Unknown local
      // fields may belong to a newer Aiden and must remain active, not merely
      // survive in the migration archive.
      delete nextLocal.providers;
      delete nextLocal.providerIdAliases;
      delete nextLocal.settings;
      delete nextLocal.mcpServers;
      delete nextLocal.skills;
      nextLocal.workspaces = Array.isArray(legacy.workspaces) ? legacy.workspaces : [];
      nextLocal.seeded = legacy.seeded === true;
      nextLocal.aidenDirMigratedAt = Date.now();
      // Preserve a durable fresh-vs-upgrade discriminator for the Web Search
      // migration. A missing pre-split file is the only unambiguous fresh
      // profile signal; an existing legacy file is an upgrade even when it
      // happens to contain no provider or settings values.
      nextLocal.webSearchProfileKind =
        loaded.webSearchProfileKind ?? (loadedLegacyContents === null ? "fresh" : "upgrade");
      await local.save(nextLocal as unknown as LocalConfigShape);
    } catch (error) {
      if (error instanceof DataStoreExternalChangeError) return false;
      throw error;
    }
    return true;
  }

  /** Migrate onto the split layout, exactly once per process. */
  function ensureMigrated(): Promise<boolean> {
    if (!migrationPromise) {
      migrationPromise = runMigration().then(
        (completed) => {
          if (!completed) migrationPromise = null;
          return completed;
        },
        () => {
          migrationPromise = null;
          // An unreadable/uncreatable portable root is a recoverable, read-only
          // startup state. The stores return defaults and all writes remain
          // protected until the filesystem is repaired.
          return false;
        },
      );
    }
    return migrationPromise;
  }

  return { portable, settings, local, modelCache, ensureMigrated, ensureReadme };
}
