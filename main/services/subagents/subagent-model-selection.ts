// Pure per-child model and reasoning-effort policy. The Mac host resolves the
// runtime for whatever this module chooses; renderers and phones only display
// the recorded outcome. Permissions, approvals, sandbox, and working directory
// are deliberately absent: a child's model never changes its run grant.

import {
  GENERATION_THINKING_LEVELS,
  isGenerationThinkingLevel,
  type GenerationThinkingLevel,
} from "../../../renderer/shared/generation-thinking.js";
import type {
  SubagentModelRoleSetting,
  SubagentModelScopeSetting,
  SubagentModelSettings,
} from "../../../renderer/shared/ipc-settings-usage-contracts.js";
import type { SubagentModelSelectionSource } from "../../../renderer/shared/subagent-runs.js";
import { hasExactKeys, isPlainObject } from "../../shared/guards.js";
import { isValidCustomAgentName } from "./agent-definition-core.js";
import { isSubagentRole, type SubagentRole } from "./capability-profile.js";
import { canDispatchSubagentModel } from "./eligibility.js";
import {
  parseSubagentModelResponseAliasesLenient,
  parseSubagentModelResponseAliasesStrict,
} from "./subagent-model-verification.js";
import { settingsPathLabel } from "../../../renderer/shared/settings-section.js";

/** The tool schema lists at most this many models, parent first. */
export const MAX_SUBAGENT_MODEL_CHOICES = 6;
export const MAX_MODEL_SCOPE_PATTERNS = 64;
export const MAX_ALLOWED_MODELS = 128;
export const MAX_CUSTOM_AGENT_MODEL_OVERRIDES = 64;
const MAX_MODEL_KEY_LENGTH = 320;
const SAFE_KEY = /^[^\p{Cc}\p{Cf}\p{Zl}\p{Zp}]+$/u;
const FORBIDDEN_RECORD_KEYS = new Set<string>(["__proto__", "constructor", "prototype"]);

export const MODEL_SCOPE_INHERIT_TOKEN = "inherit";
export const MODEL_SCOPE_SLIDER_TOKEN = "slider";

export type {
  SubagentModelRoleSetting,
  SubagentModelScopeSetting,
  SubagentModelSelectionSource,
  SubagentModelSettings,
};

export interface SubagentModelCandidate {
  providerId: string;
  providerLabel: string;
  modelId: string;
  modelLabel: string;
}

export interface SubagentModelPolicy {
  parent: SubagentModelCandidate & { effort: GenerationThinkingLevel };
  /** Every connected chat model, in preference order. */
  candidates: readonly SubagentModelCandidate[];
  /** False for bot and Assistant generations, whose runtime is bound by their grant. */
  overridesAllowed: boolean;
  settings?: SubagentModelSettings;
  /** Host-owned Agent Slider stop keys (`providerId/modelId`) used when `modelScope` includes `"slider"`. */
  sliderModels?: readonly string[];
}

export interface SubagentModelRequest {
  role: SubagentRole;
  /** Approved custom Markdown agent slug, when present, for `settings.customAgents` routing. */
  customAgentName?: string;
  model?: string;
  effort?: GenerationThinkingLevel;
}

export interface SubagentModelPlan {
  candidate: SubagentModelCandidate;
  modelSource: SubagentModelSelectionSource;
  /** Undefined means "use the chosen model's default effort". */
  effort?: GenerationThinkingLevel;
  effortSource: SubagentModelSelectionSource;
  /** Explicit agent picks are strict; configured values clamp with a warning. */
  strictEffort: boolean;
  warnings: string[];
}

export interface SubagentModelRuntimeFacts {
  supportedEfforts: readonly GenerationThinkingLevel[];
  defaultEffort: GenerationThinkingLevel;
  local: boolean;
  /** USD per million tokens; zero or absent means unknown or free. */
  cost?: { input: number; output: number };
}

export interface SubagentModelSelection {
  providerId: string;
  providerLabel: string;
  modelId: string;
  modelLabel: string;
  effort: GenerationThinkingLevel;
  modelSource: SubagentModelSelectionSource;
  effortSource: SubagentModelSelectionSource;
  warnings: string[];
}

export type SubagentModelResult<T> = { ok: true; value: T } | { ok: false; error: string };

export interface SubagentModelToolOptions {
  models: readonly SubagentModelCandidate[];
  efforts: readonly GenerationThinkingLevel[];
}

export function subagentModelKey(
  candidate: Pick<SubagentModelCandidate, "providerId" | "modelId">,
): string {
  return `${candidate.providerId}/${candidate.modelId}`;
}

export function isSubagentModelKey(value: unknown): value is string {
  return (
    typeof value === "string" &&
    value.length <= MAX_MODEL_KEY_LENGTH &&
    value.trim() === value &&
    SAFE_KEY.test(value) &&
    /^[^/]+\/.+$/u.test(value)
  );
}

export function isValidModelScopePattern(value: unknown): value is string {
  if (typeof value !== "string") return false;
  if (value === MODEL_SCOPE_INHERIT_TOKEN || value === MODEL_SCOPE_SLIDER_TOKEN) return true;
  return (
    value.length >= 1 &&
    value.length <= MAX_MODEL_KEY_LENGTH &&
    value.trim() === value &&
    SAFE_KEY.test(value) &&
    !value.includes("?") &&
    !value.includes("[") &&
    !value.includes("]")
  );
}

/**
 * Linear-time iterative `*`-only glob matcher (zero RegExp, zero backtracking,
 * zero ReDoS). Matches case-sensitively against `providerId/modelId`.
 */
export function matchesModelScopeGlob(pattern: string, candidateKey: string): boolean {
  let p = 0;
  let s = 0;
  let starIndex = -1;
  let matchIndex = 0;

  while (s < candidateKey.length) {
    if (p < pattern.length && pattern[p] === candidateKey[s]) {
      p += 1;
      s += 1;
    } else if (p < pattern.length && pattern[p] === "*") {
      starIndex = p;
      matchIndex = s;
      p += 1;
    } else if (starIndex !== -1) {
      p = starIndex + 1;
      matchIndex += 1;
      s = matchIndex;
    } else {
      return false;
    }
  }
  while (p < pattern.length && pattern[p] === "*") {
    p += 1;
  }
  return p === pattern.length;
}

function matchesModelScope(
  scope: SubagentModelScopeSetting,
  candidateKey: string,
  inheritKey: string,
  sliderKeys: ReadonlySet<string>,
): boolean {
  if (scope.mode !== "selected") return true;
  const patterns = scope.patterns ?? [];
  for (const pattern of patterns) {
    if (pattern === MODEL_SCOPE_INHERIT_TOKEN) {
      if (candidateKey === inheritKey) return true;
      continue;
    }
    if (pattern === MODEL_SCOPE_SLIDER_TOKEN) {
      if (sliderKeys.has(candidateKey)) return true;
      continue;
    }
    if (matchesModelScopeGlob(pattern, candidateKey)) return true;
  }
  return false;
}

function effortRank(level: GenerationThinkingLevel): number {
  return GENERATION_THINKING_LEVELS.indexOf(level);
}

function parseRoleSettingLenient(raw: unknown): SubagentModelRoleSetting | undefined {
  if (!isPlainObject(raw)) return undefined;
  const setting: SubagentModelRoleSetting = {};
  if (isSubagentModelKey(raw.model)) setting.model = raw.model;
  if (isGenerationThinkingLevel(raw.effort)) setting.effort = raw.effort;
  if (raw.locked === true) setting.locked = true;
  if (setting.model !== undefined || setting.effort !== undefined || setting.locked === true) {
    return setting;
  }
  return undefined;
}

function parseRoleSettingStrict(raw: unknown, label: string): SubagentModelRoleSetting | undefined {
  if (!isPlainObject(raw)) {
    throw new Error(`Invalid subagent model setting for ${label}.`);
  }
  if (!hasExactKeys(raw, [], ["model", "effort", "locked"])) {
    throw new Error(`Subagent model setting for ${label} contains unknown keys.`);
  }
  const setting: SubagentModelRoleSetting = {};
  if (raw.model !== undefined) {
    if (!isSubagentModelKey(raw.model)) {
      throw new Error(`Invalid model key for ${label}.`);
    }
    setting.model = raw.model;
  }
  if (raw.effort !== undefined) {
    if (!isGenerationThinkingLevel(raw.effort)) {
      throw new Error(`Invalid effort level for ${label}.`);
    }
    setting.effort = raw.effort;
  }
  if (raw.locked !== undefined) {
    if (typeof raw.locked !== "boolean") {
      throw new Error(`Invalid locked flag for ${label}.`);
    }
    if (raw.locked === true) setting.locked = true;
  }
  return setting.model !== undefined || setting.effort !== undefined || setting.locked === true
    ? setting
    : undefined;
}

function parseModelScopeLenient(raw: unknown): SubagentModelScopeSetting | undefined {
  if (!isPlainObject(raw)) return undefined;
  if (raw.mode !== "all" && raw.mode !== "selected") return undefined;
  const scope: SubagentModelScopeSetting = { mode: raw.mode };
  if (Array.isArray(raw.patterns)) {
    const patterns = [...new Set(raw.patterns.filter(isValidModelScopePattern))].slice(
      0,
      MAX_MODEL_SCOPE_PATTERNS,
    );
    if (patterns.length > 0 || raw.mode === "selected") {
      scope.patterns = patterns;
    }
  } else if (raw.mode === "selected") {
    scope.patterns = [];
  }
  if (typeof raw.strict === "boolean") {
    scope.strict = raw.strict;
  }
  return scope;
}

function parseModelScopeStrict(raw: unknown): SubagentModelScopeSetting {
  if (!isPlainObject(raw) || !hasExactKeys(raw, ["mode"], ["patterns", "strict"])) {
    throw new Error("Invalid subagent modelScope configuration.");
  }
  if (raw.mode !== "all" && raw.mode !== "selected") {
    throw new Error('modelScope.mode must be "all" or "selected".');
  }
  const scope: SubagentModelScopeSetting = { mode: raw.mode };
  if (raw.patterns !== undefined) {
    if (!Array.isArray(raw.patterns) || raw.patterns.length > MAX_MODEL_SCOPE_PATTERNS) {
      throw new Error(
        `modelScope.patterns must be a list of at most ${MAX_MODEL_SCOPE_PATTERNS} patterns.`,
      );
    }
    const deduped: string[] = [];
    const seen = new Set<string>();
    for (const pattern of raw.patterns) {
      if (!isValidModelScopePattern(pattern)) {
        throw new Error("modelScope.patterns contains an invalid pattern or token.");
      }
      if (!seen.has(pattern)) {
        seen.add(pattern);
        deduped.push(pattern);
      }
    }
    scope.patterns = deduped;
  } else if (raw.mode === "selected") {
    scope.patterns = [];
  }
  if (raw.strict !== undefined) {
    if (typeof raw.strict !== "boolean") {
      throw new Error("modelScope.strict must be a boolean.");
    }
    scope.strict = raw.strict;
  }
  return scope;
}

/** Lenient: an invalid field is dropped so a bad edit never blocks delegation. */
export function parseSubagentModelSettings(value: unknown): SubagentModelSettings | undefined {
  if (!isPlainObject(value)) return undefined;
  const input = value;
  const settings: SubagentModelSettings = {};
  if (isSubagentModelKey(input.defaultModel)) settings.defaultModel = input.defaultModel;
  if (isGenerationThinkingLevel(input.defaultEffort)) settings.defaultEffort = input.defaultEffort;
  if (isGenerationThinkingLevel(input.maxEffort)) settings.maxEffort = input.maxEffort;
  if (typeof input.allowCostlierModels === "boolean") {
    settings.allowCostlierModels = input.allowCostlierModels;
  }
  if (Array.isArray(input.allowedModels)) {
    settings.allowedModels = [...new Set(input.allowedModels.filter(isSubagentModelKey))].slice(
      0,
      MAX_ALLOWED_MODELS,
    );
  }
  const modelScope = parseModelScopeLenient(input.modelScope);
  if (modelScope) settings.modelScope = modelScope;
  if (typeof input.verifyResponseModel === "boolean") {
    settings.verifyResponseModel = input.verifyResponseModel;
  }
  if (typeof input.autoResumeOnReopen === "boolean") {
    settings.autoResumeOnReopen = input.autoResumeOnReopen;
  }
  const aliases = parseSubagentModelResponseAliasesLenient(input.modelResponseAliases);
  if (aliases) settings.modelResponseAliases = aliases;

  if (isPlainObject(input.roles)) {
    const parsed: Partial<Record<SubagentRole, SubagentModelRoleSetting>> = {};
    for (const [role, raw] of Object.entries(input.roles)) {
      if (!isSubagentRole(role)) continue;
      const setting = parseRoleSettingLenient(raw);
      if (setting) parsed[role] = setting;
    }
    if (Object.keys(parsed).length > 0) settings.roles = parsed;
  }
  if (isPlainObject(input.customAgents)) {
    const parsed: Record<string, SubagentModelRoleSetting> = {};
    let count = 0;
    for (const [name, raw] of Object.entries(input.customAgents)) {
      if (count >= MAX_CUSTOM_AGENT_MODEL_OVERRIDES) break;
      if (FORBIDDEN_RECORD_KEYS.has(name) || !isValidCustomAgentName(name)) continue;
      const setting = parseRoleSettingLenient(raw);
      if (setting) {
        parsed[name] = setting;
        count += 1;
      }
    }
    if (Object.keys(parsed).length > 0) settings.customAgents = parsed;
  }
  return Object.keys(settings).length > 0 ? settings : undefined;
}

/**
 * Strict server-side parser for `settings:setSubagentModels`.
 * Rejects unknown keys, prototype-pollution keys, invalid types, control/bidi
 * chars, and out-of-bounds arrays/maps. Returns `undefined` when empty or `null`.
 */
export function parseSubagentModelSettingsStrict(
  value: unknown,
): SubagentModelSettings | undefined {
  if (value === null || value === undefined) return undefined;
  if (!isPlainObject(value)) {
    throw new Error("Invalid subagentModels settings payload.");
  }
  if (
    !hasExactKeys(
      value,
      [],
      [
        "defaultModel",
        "defaultEffort",
        "roles",
        "customAgents",
        "allowedModels",
        "modelScope",
        "maxEffort",
        "allowCostlierModels",
        "verifyResponseModel",
        "modelResponseAliases",
        "autoResumeOnReopen",
      ],
    )
  ) {
    throw new Error("subagentModels settings payload contains unknown keys.");
  }

  const settings: SubagentModelSettings = {};
  if (value.defaultModel !== undefined) {
    if (!isSubagentModelKey(value.defaultModel)) {
      throw new Error("Invalid defaultModel key.");
    }
    settings.defaultModel = value.defaultModel;
  }
  if (value.defaultEffort !== undefined) {
    if (!isGenerationThinkingLevel(value.defaultEffort)) {
      throw new Error("Invalid defaultEffort level.");
    }
    settings.defaultEffort = value.defaultEffort;
  }
  if (value.maxEffort !== undefined) {
    if (!isGenerationThinkingLevel(value.maxEffort)) {
      throw new Error("Invalid maxEffort level.");
    }
    settings.maxEffort = value.maxEffort;
  }
  if (value.allowCostlierModels !== undefined) {
    if (typeof value.allowCostlierModels !== "boolean") {
      throw new Error("allowCostlierModels must be a boolean.");
    }
    settings.allowCostlierModels = value.allowCostlierModels;
  }
  if (value.allowedModels !== undefined) {
    if (!Array.isArray(value.allowedModels) || value.allowedModels.length > MAX_ALLOWED_MODELS) {
      throw new Error(`allowedModels must contain at most ${MAX_ALLOWED_MODELS} keys.`);
    }
    const deduped: string[] = [];
    const seen = new Set<string>();
    for (const key of value.allowedModels) {
      if (!isSubagentModelKey(key)) {
        throw new Error("allowedModels contains an invalid provider/model key.");
      }
      if (!seen.has(key)) {
        seen.add(key);
        deduped.push(key);
      }
    }
    settings.allowedModels = deduped;
  }
  if (value.modelScope !== undefined) {
    settings.modelScope = parseModelScopeStrict(value.modelScope);
  }
  if (value.verifyResponseModel !== undefined) {
    if (typeof value.verifyResponseModel !== "boolean") {
      throw new Error("verifyResponseModel must be a boolean.");
    }
    settings.verifyResponseModel = value.verifyResponseModel;
  }
  if (value.autoResumeOnReopen !== undefined) {
    if (typeof value.autoResumeOnReopen !== "boolean") {
      throw new Error("autoResumeOnReopen must be a boolean.");
    }
    settings.autoResumeOnReopen = value.autoResumeOnReopen;
  }
  if (value.modelResponseAliases !== undefined) {
    const parsedAliases = parseSubagentModelResponseAliasesStrict(value.modelResponseAliases);
    if (Object.keys(parsedAliases).length > 0) {
      settings.modelResponseAliases = parsedAliases;
    }
  }
  if (value.roles !== undefined) {
    if (!isPlainObject(value.roles)) {
      throw new Error("subagentModels.roles must be a plain object.");
    }
    const parsedRoles: Partial<Record<SubagentRole, SubagentModelRoleSetting>> = {};
    for (const [role, raw] of Object.entries(value.roles)) {
      if (!isSubagentRole(role)) {
        throw new Error(`Unknown subagent role "${role}".`);
      }
      const parsed = parseRoleSettingStrict(raw, `role "${role}"`);
      if (parsed) parsedRoles[role] = parsed;
    }
    if (Object.keys(parsedRoles).length > 0) settings.roles = parsedRoles;
  }
  if (value.customAgents !== undefined) {
    if (!isPlainObject(value.customAgents)) {
      throw new Error("subagentModels.customAgents must be a plain object.");
    }
    const entries = Object.entries(value.customAgents);
    if (entries.length > MAX_CUSTOM_AGENT_MODEL_OVERRIDES) {
      throw new Error(
        `subagentModels.customAgents supports at most ${MAX_CUSTOM_AGENT_MODEL_OVERRIDES} overrides.`,
      );
    }
    const parsedCustom: Record<string, SubagentModelRoleSetting> = {};
    for (const [name, raw] of entries) {
      if (FORBIDDEN_RECORD_KEYS.has(name) || !isValidCustomAgentName(name)) {
        throw new Error("Invalid custom agent name in subagentModels.customAgents.");
      }
      const parsed = parseRoleSettingStrict(raw, `custom agent "${name}"`);
      if (parsed) parsedCustom[name] = parsed;
    }
    if (Object.keys(parsedCustom).length > 0) settings.customAgents = parsedCustom;
  }
  return Object.keys(settings).length > 0 ? settings : undefined;
}

/** Configured keys that must stay resolvable even when discovery is capped. */
export function preferredSubagentModelKeys(
  settings?: SubagentModelSettings,
  sliderModels?: readonly string[],
): string[] {
  if (!settings) return [];
  const keys: string[] = [];
  if (settings.defaultModel) keys.push(settings.defaultModel);
  for (const role of Object.values(settings.roles ?? {})) {
    if (role?.model) keys.push(role.model);
  }
  for (const custom of Object.values(settings.customAgents ?? {})) {
    if (custom?.model) keys.push(custom.model);
  }
  if (settings.modelScope?.mode === "selected") {
    for (const pattern of settings.modelScope.patterns ?? []) {
      if (pattern === MODEL_SCOPE_SLIDER_TOKEN) {
        for (const sliderKey of sliderModels ?? []) {
          if (isSubagentModelKey(sliderKey)) keys.push(sliderKey);
        }
      } else if (!pattern.includes("*") && isSubagentModelKey(pattern)) {
        keys.push(pattern);
      }
    }
  }
  // Role and default models come before the optional allowlist so a 128-entry
  // allowlist cannot crowd a connected configured choice out of discovery.
  if (settings.allowedModels) keys.push(...settings.allowedModels);
  return [...new Set(keys)];
}

/** The exact models an agent may request: parent first (unless excluded by strict modelScope), bounded, never unconnected. */
export function requestableSubagentModels(policy: SubagentModelPolicy): SubagentModelCandidate[] {
  const parentKey = subagentModelKey(policy.parent);
  if (!policy.overridesAllowed) return [policy.parent];

  const byKey = new Map(
    policy.candidates
      .filter((candidate) => canDispatchSubagentModel(candidate.providerId))
      .map((candidate) => [subagentModelKey(candidate), candidate]),
  );
  const sliderKeys = new Set((policy.sliderModels ?? []).filter(isSubagentModelKey));
  const scope = policy.settings?.modelScope;
  const scopeStrict = scope?.mode === "selected" && scope.strict === true;

  const ordered: SubagentModelCandidate[] = [];
  const seen = new Set<string>();
  const add = (candidate: SubagentModelCandidate | undefined) => {
    if (!candidate || ordered.length >= MAX_SUBAGENT_MODEL_CHOICES) return;
    const key = subagentModelKey(candidate);
    if (seen.has(key)) return;
    seen.add(key);
    ordered.push(candidate);
  };

  if (scope?.mode === "selected") {
    if (!scopeStrict || matchesModelScope(scope, parentKey, parentKey, sliderKeys)) {
      add(policy.parent);
    }
    const matchingCandidates = policy.candidates.filter(
      (candidate) =>
        canDispatchSubagentModel(candidate.providerId) &&
        matchesModelScope(scope, subagentModelKey(candidate), parentKey, sliderKeys),
    );
    // Prefer exact keys & slider models first, then remaining glob matches in candidate order.
    for (const pattern of scope.patterns ?? []) {
      if (pattern === MODEL_SCOPE_INHERIT_TOKEN) {
        add(policy.parent);
      } else if (pattern === MODEL_SCOPE_SLIDER_TOKEN) {
        for (const sliderKey of sliderKeys) add(byKey.get(sliderKey));
      } else if (!pattern.includes("*")) {
        add(byKey.get(pattern));
      }
    }
    for (const candidate of matchingCandidates) add(candidate);
    return ordered;
  }

  add(policy.parent);
  const allowed = policy.settings?.allowedModels;
  if (allowed) {
    for (const key of allowed) add(byKey.get(key));
    return ordered;
  }
  // Without an allowlist, take models round-robin by provider (parent's
  // provider first), in discovery order, which lists each provider default first.
  const queues = new Map<string, SubagentModelCandidate[]>([[policy.parent.providerId, []]]);
  for (const candidate of policy.candidates) {
    if (!canDispatchSubagentModel(candidate.providerId)) continue;
    const queue = queues.get(candidate.providerId) ?? [];
    queue.push(candidate);
    queues.set(candidate.providerId, queue);
  }
  while (
    ordered.length < MAX_SUBAGENT_MODEL_CHOICES &&
    [...queues.values()].some((queue) => queue.length > 0)
  ) {
    for (const queue of queues.values()) add(queue.shift());
  }
  return ordered;
}

/** Undefined when only the parent model is allowed, so the schema hides both fields. */
export function subagentModelToolOptions(
  policy: SubagentModelPolicy,
): SubagentModelToolOptions | undefined {
  const models = requestableSubagentModels(policy);
  if (
    models.length === 0 ||
    (models.length === 1 && subagentModelKey(models[0]!) === subagentModelKey(policy.parent))
  ) {
    return undefined;
  }
  const ceiling = policy.settings?.maxEffort;
  return {
    models,
    efforts: GENERATION_THINKING_LEVELS.filter(
      (level) => ceiling === undefined || effortRank(level) <= effortRank(ceiling),
    ),
  };
}

function availableList(models: readonly SubagentModelCandidate[]): string {
  return models.map(subagentModelKey).join(", ");
}

/**
 * Phase one picks the model. Precedence: explicit spawn argument, then the
 * configured custom-agent override / role / global default, then the parent;
 * a locked role applies last. Under `modelScope.strict === true`, EVERY
 * effective selection (including inherited, configured, locked, and custom-agent)
 * must match `modelScope` or fail closed.
 */
export function planSubagentModel(
  policy: SubagentModelPolicy,
  request: SubagentModelRequest,
  /** A depth-2 child inherits from its depth-1 parent, not the root response. */
  inheritFrom: SubagentModelCandidate & { effort: GenerationThinkingLevel } = policy.parent,
): SubagentModelResult<SubagentModelPlan> {
  const requestable = requestableSubagentModels(policy);
  const warnings: string[] = [];
  const parentKey = subagentModelKey(inheritFrom);
  const connected = new Map<string, SubagentModelCandidate>([
    [subagentModelKey(policy.parent), policy.parent],
    [parentKey, inheritFrom],
    ...policy.candidates
      .filter((candidate) => canDispatchSubagentModel(candidate.providerId))
      .map((candidate) => [subagentModelKey(candidate), candidate] as const),
  ]);
  const sliderKeys = new Set((policy.sliderModels ?? []).filter(isSubagentModelKey));
  const scope = policy.overridesAllowed ? policy.settings?.modelScope : undefined;
  const scopeStrict = scope?.mode === "selected" && scope.strict === true;

  const customOverride =
    policy.overridesAllowed && request.customAgentName
      ? policy.settings?.customAgents?.[request.customAgentName]
      : undefined;
  const roleOverride = policy.overridesAllowed ? policy.settings?.roles?.[request.role] : undefined;
  const role: SubagentModelRoleSetting | undefined =
    customOverride || roleOverride
      ? {
          ...((customOverride?.model ?? roleOverride?.model)
            ? { model: customOverride?.model ?? roleOverride?.model }
            : {}),
          ...((customOverride?.effort ?? roleOverride?.effort)
            ? { effort: customOverride?.effort ?? roleOverride?.effort }
            : {}),
          ...(customOverride?.locked === true || roleOverride?.locked === true
            ? { locked: true }
            : {}),
        }
      : undefined;
  const roleLabel =
    customOverride && request.customAgentName
      ? `custom agent "${request.customAgentName}"`
      : request.role;
  const locked = role?.locked === true;

  if (request.model !== undefined && !locked) {
    const chosen = requestable.find((candidate) => subagentModelKey(candidate) === request.model);
    if (!chosen) {
      return {
        ok: false,
        error:
          requestable.length === 0
            ? "No connected models match the configured subagent model scope."
            : requestable.length < 2 &&
                subagentModelKey(requestable[0]!) === subagentModelKey(policy.parent)
              ? "Subagent model overrides are not available for this response; omit model to use the current model."
              : `Model ${request.model} is not available for subagents. Available models: ${availableList(requestable)}.`,
      };
    }
  }
  if (request.effort !== undefined && !policy.overridesAllowed) {
    return {
      ok: false,
      error:
        "Subagent effort overrides are not available for this response; omit effort to use the current setting.",
    };
  }
  if (request.effort !== undefined && !locked) {
    const ceiling = policy.settings?.maxEffort;
    if (ceiling !== undefined && effortRank(request.effort) > effortRank(ceiling)) {
      return {
        ok: false,
        error: `Effort ${request.effort} exceeds the subagent effort ceiling (${ceiling}).`,
      };
    }
  }

  const configured = (
    key: string | undefined,
    label: string,
  ): SubagentModelCandidate | undefined => {
    if (key === undefined) return undefined;
    const candidate = connected.get(key);
    if (!candidate) {
      const reason = canDispatchSubagentModel(key.split("/", 1)[0] ?? "")
        ? "is not connected"
        : "cannot run as a subagent";
      warnings.push(`${label} model ${key} ${reason}; using the current model.`);
    }
    return candidate;
  };

  let candidate: SubagentModelCandidate = inheritFrom;
  let modelSource: SubagentModelSelectionSource = "inherited";
  let effort: GenerationThinkingLevel | undefined;
  let effortSource: SubagentModelSelectionSource = "inherited";
  let strictEffort = false;

  if (locked) {
    const lockedModel = configured(role?.model, `Locked ${roleLabel}`);
    if (lockedModel) {
      candidate = lockedModel;
      modelSource = "role_locked";
    }
    if (role?.effort !== undefined) {
      effort = role.effort;
      effortSource = "role_locked";
    }
    if (request.model !== undefined || request.effort !== undefined) {
      warnings.push(
        `The ${roleLabel} role is locked by settings; requested model and effort were ignored.`,
      );
    }
  } else {
    const explicit =
      request.model === undefined
        ? undefined
        : requestable.find((entry) => subagentModelKey(entry) === request.model);
    const configuredModel = policy.overridesAllowed
      ? (configured(role?.model, `Configured ${roleLabel}`) ??
        (role?.model === undefined
          ? configured(policy.settings?.defaultModel, "Configured default")
          : undefined))
      : undefined;
    if (explicit) {
      candidate = explicit;
      modelSource = "requested";
    } else if (configuredModel) {
      candidate = configuredModel;
      modelSource = "configured";
    }
    const configuredEffort = policy.overridesAllowed
      ? (role?.effort ?? policy.settings?.defaultEffort)
      : undefined;
    if (request.effort !== undefined) {
      effort = request.effort;
      effortSource = "requested";
      strictEffort = true;
    } else if (configuredEffort !== undefined && modelSource !== "requested") {
      effort = configuredEffort;
      effortSource = "configured";
    }
  }

  // Strict modelScope invariant: EVERY effective selection (explicit, configured,
  // locked, custom-agent, AND inherited parent) must match modelScope or fail closed.
  if (scopeStrict && scope) {
    const chosenKey = subagentModelKey(candidate);
    if (!matchesModelScope(scope, chosenKey, parentKey, sliderKeys)) {
      return {
        ok: false,
        error: `Model ${chosenKey} is outside the strict subagent model scope. Update ${settingsPathLabel("subagentModels")} or allow "inherit".`,
      };
    }
  }

  if (effort === undefined && subagentModelKey(candidate) === parentKey) {
    effort = inheritFrom.effort;
    effortSource = "inherited";
  } else if (effort === undefined) {
    // A different model starts from its own default, never the parent's effort.
    effortSource = modelSource;
  }
  return {
    ok: true,
    value: { candidate, modelSource, effort, effortSource, strictEffort, warnings },
  };
}

/**
 * Phase two validates the effort against the chosen model's resolved runtime
 * and applies the effort ceiling and the no-costlier-than-parent guard.
 */
export function finalizeSubagentModel(
  policy: SubagentModelPolicy,
  plan: SubagentModelPlan,
  child: SubagentModelRuntimeFacts,
  parent: Pick<SubagentModelRuntimeFacts, "cost">,
): SubagentModelResult<SubagentModelSelection> {
  const warnings = [...plan.warnings];
  const label = subagentModelKey(plan.candidate);
  const ceiling = policy.settings?.maxEffort;
  const withinCeiling = (level: GenerationThinkingLevel) =>
    ceiling === undefined || effortRank(level) <= effortRank(ceiling);

  if (
    plan.modelSource === "requested" &&
    policy.settings?.allowCostlierModels !== true &&
    !child.local &&
    isCostlier(child.cost, parent.cost)
  ) {
    return {
      ok: false,
      error: `Model ${label} costs more than the current model. Choose the current model or a cheaper one, or allow costlier subagent models in settings.`,
    };
  }

  let effort = plan.effort ?? child.defaultEffort;
  if (!child.supportedEfforts.includes(effort)) {
    if (plan.strictEffort) {
      return {
        ok: false,
        error: `Effort ${effort} is not supported by ${label}. Supported efforts: ${child.supportedEfforts.join(", ") || "none"}.`,
      };
    }
    warnings.push(`Effort ${effort} is not supported by ${label}; using ${child.defaultEffort}.`);
    effort = child.defaultEffort;
  }
  if (!withinCeiling(effort)) {
    const capped = [...child.supportedEfforts]
      .filter(withinCeiling)
      .sort((left, right) => effortRank(right) - effortRank(left))[0];
    if (!capped) {
      return {
        ok: false,
        error: `${label} has no effort within the subagent ceiling (${ceiling}).`,
      };
    }
    warnings.push(`Effort ${effort} exceeds the subagent ceiling; using ${capped}.`);
    effort = capped;
  }
  return {
    ok: true,
    value: {
      providerId: plan.candidate.providerId,
      providerLabel: plan.candidate.providerLabel,
      modelId: plan.candidate.modelId,
      modelLabel: plan.candidate.modelLabel,
      effort,
      modelSource: plan.modelSource,
      effortSource: plan.effortSource,
      warnings,
    },
  };
}

function isCostlier(
  child: SubagentModelRuntimeFacts["cost"],
  parent: SubagentModelRuntimeFacts["cost"],
): boolean {
  if (!child || (child.input <= 0 && child.output <= 0)) return false;
  if (!parent || (parent.input <= 0 && parent.output <= 0)) return true;
  return child.input > parent.input || child.output > parent.output;
}
