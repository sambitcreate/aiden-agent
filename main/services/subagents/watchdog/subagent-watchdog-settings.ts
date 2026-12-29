// Pure, dependency-free strict/lenient parsers for Subagent Watchdog settings.
// Kept free of markdown/DOM sanitizers so config persistence never pulls heavy
// markdown dependencies into the initial main startup bundle.

import { isGenerationThinkingLevel } from "../../../../renderer/shared/generation-thinking.js";
import type { SubagentWatchdogSettings } from "../../../../renderer/shared/ipc-settings-usage-contracts.js";
import { hasExactKeys, isRecord } from "../../../shared/guards.js";

export const DEFAULT_WATCHDOG_MID_RUN_EVERY_TOOL_CALLS = 8;
export const MIN_WATCHDOG_MID_RUN_EVERY_TOOL_CALLS = 1;
export const MAX_WATCHDOG_MID_RUN_EVERY_TOOL_CALLS = 64;

const MAX_MODEL_REF_CHARS = 256;
/* eslint-disable no-control-regex -- reject control and bidi characters in watchdog settings */
export const CONTROL_OR_BIDI =
  /[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]/gu;
/* eslint-enable no-control-regex */
const FORBIDDEN_SETTINGS_KEYS = new Set(["__proto__", "constructor", "prototype"]);
const SETTINGS_OPTIONAL_KEYS = new Set([
  "enabled",
  "model",
  "effort",
  "cadence",
  "midRunEveryToolCalls",
  "lspPrepass",
  "failClosedOnError",
]);

function isValidProviderModelRef(value: unknown): value is string {
  if (typeof value !== "string") return false;
  const trimmed = value.trim();
  if (!trimmed || trimmed !== value || trimmed.length > MAX_MODEL_REF_CHARS) return false;
  if (CONTROL_OR_BIDI.test(trimmed) || /\s/u.test(trimmed)) {
    CONTROL_OR_BIDI.lastIndex = 0;
    return false;
  }
  CONTROL_OR_BIDI.lastIndex = 0;
  const slash = trimmed.indexOf("/");
  if (slash <= 0 || slash >= trimmed.length - 1) return false;
  return true;
}

/**
 * Strictly parse & validate a `settings:setSubagentWatchdog` payload.
 * Rejects unknown keys, prototype keys, out-of-range cadence counts, and malformed models.
 */
export function parseSubagentWatchdogSettingsStrict(
  raw: unknown,
): SubagentWatchdogSettings | undefined {
  if (raw === null || raw === undefined) return undefined;
  if (!isRecord(raw) || Array.isArray(raw)) {
    throw new Error("Invalid subagentWatchdog settings payload.");
  }
  for (const key of Object.getOwnPropertyNames(raw)) {
    if (FORBIDDEN_SETTINGS_KEYS.has(key) || !SETTINGS_OPTIONAL_KEYS.has(key)) {
      throw new Error(`Invalid subagentWatchdog settings key: ${key}`);
    }
  }
  if (!hasExactKeys(raw, [], SETTINGS_OPTIONAL_KEYS)) {
    throw new Error("subagentWatchdog settings payload contains unknown keys.");
  }

  const next: SubagentWatchdogSettings = {};
  if (raw.enabled !== undefined) {
    if (typeof raw.enabled !== "boolean") {
      throw new Error("subagentWatchdog.enabled must be a boolean.");
    }
    if (raw.enabled) next.enabled = true;
  }
  if (raw.model !== undefined) {
    if (!isValidProviderModelRef(raw.model)) {
      throw new Error("subagentWatchdog.model must be a valid providerId/modelId string.");
    }
    next.model = raw.model;
  }
  if (raw.effort !== undefined) {
    if (!isGenerationThinkingLevel(raw.effort)) {
      throw new Error("subagentWatchdog.effort must be a valid reasoning effort level.");
    }
    next.effort = raw.effort;
  }
  if (raw.cadence !== undefined) {
    if (raw.cadence !== "boundary" && raw.cadence !== "mid_run") {
      throw new Error('subagentWatchdog.cadence must be "boundary" or "mid_run".');
    }
    if (raw.cadence !== "boundary") next.cadence = raw.cadence;
  }
  if (raw.midRunEveryToolCalls !== undefined) {
    if (
      typeof raw.midRunEveryToolCalls !== "number" ||
      !Number.isSafeInteger(raw.midRunEveryToolCalls) ||
      raw.midRunEveryToolCalls < MIN_WATCHDOG_MID_RUN_EVERY_TOOL_CALLS ||
      raw.midRunEveryToolCalls > MAX_WATCHDOG_MID_RUN_EVERY_TOOL_CALLS
    ) {
      throw new Error(
        `subagentWatchdog.midRunEveryToolCalls must be an integer between ${MIN_WATCHDOG_MID_RUN_EVERY_TOOL_CALLS} and ${MAX_WATCHDOG_MID_RUN_EVERY_TOOL_CALLS}.`,
      );
    }
    if (raw.midRunEveryToolCalls !== DEFAULT_WATCHDOG_MID_RUN_EVERY_TOOL_CALLS) {
      next.midRunEveryToolCalls = raw.midRunEveryToolCalls;
    }
  }
  if (raw.lspPrepass !== undefined) {
    if (typeof raw.lspPrepass !== "boolean") {
      throw new Error("subagentWatchdog.lspPrepass must be a boolean.");
    }
    if (!raw.lspPrepass) next.lspPrepass = false;
  }
  if (raw.failClosedOnError !== undefined) {
    if (typeof raw.failClosedOnError !== "boolean") {
      throw new Error("subagentWatchdog.failClosedOnError must be a boolean.");
    }
    if (raw.failClosedOnError) next.failClosedOnError = true;
  }

  return Object.keys(next).length > 0 ? next : undefined;
}

/** Lenient reader for persisted config files; ignores malformed individual fields safely. */
export function parseSubagentWatchdogSettings(raw: unknown): SubagentWatchdogSettings | undefined {
  if (!isRecord(raw) || Array.isArray(raw)) return undefined;
  const next: SubagentWatchdogSettings = {};
  if (raw.enabled === true) next.enabled = true;
  if (isValidProviderModelRef(raw.model)) next.model = raw.model;
  if (isGenerationThinkingLevel(raw.effort)) next.effort = raw.effort;
  if (raw.cadence === "mid_run") next.cadence = "mid_run";
  if (
    typeof raw.midRunEveryToolCalls === "number" &&
    Number.isSafeInteger(raw.midRunEveryToolCalls) &&
    raw.midRunEveryToolCalls >= MIN_WATCHDOG_MID_RUN_EVERY_TOOL_CALLS &&
    raw.midRunEveryToolCalls <= MAX_WATCHDOG_MID_RUN_EVERY_TOOL_CALLS &&
    raw.midRunEveryToolCalls !== DEFAULT_WATCHDOG_MID_RUN_EVERY_TOOL_CALLS
  ) {
    next.midRunEveryToolCalls = raw.midRunEveryToolCalls;
  }
  if (raw.lspPrepass === false) next.lspPrepass = false;
  if (raw.failClosedOnError === true) next.failClosedOnError = true;
  return Object.keys(next).length > 0 ? next : undefined;
}
