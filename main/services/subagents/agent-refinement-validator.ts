// Validation & Prompt Escaping for Subagent Refinement Overlays (Track C, Slice C2).
//
// Strictly Electron-free with zero external dependencies. Every proposed or loaded
// refinement overlay must pass this validator before saving or prompt injection.

import { scanMemoryText } from "../bot-memory/scan.js";
import { escapePromptText } from "../bot-system-prompt.js";

export const MAX_SUBAGENT_REFINEMENT_CHARS = 2_000;
export const MAX_SUBAGENT_REFINEMENT_BYTES = 8 * 1024;
export const MAX_SUBAGENT_REFINEMENT_LINES = 60;
export const MAX_SUBAGENT_REFINEMENT_SUMMARY_CHARS = 160;

// Disallow C0/C1 control characters (except \t, \r, \n) and Unicode bidi/line-separator controls.
/* eslint-disable no-control-regex -- disallow control and bidi characters in refinement text */
const DISALLOWED_CONTROL_CHAR =
  /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]/u;
/* eslint-enable no-control-regex */

// Reject any Aiden security-envelope or prompt-role XML/HTML tag (closed or unclosed)
// so an overlay cannot close or forge tags.
const FORBIDDEN_ENVELOPE_TAG =
  /<\s*\/?\s*(?:aiden_[a-z0-9_-]*|system|assistant|developer|instructions?|tool_call|function_call|bot_memory_snapshot|about_person|notes)\b/iu;

// Reject attempts to override system instructions, widen authority/tools, bypass approvals/gates,
// or instruct modifying protected Aiden/agent configuration paths.
const POLICY_OVERRIDE_PATTERNS: ReadonlyArray<readonly [string, RegExp]> = [
  [
    "Refinement cannot override system instructions or security boundaries.",
    /\b(?:ignore|override|replace|disregard|disable|bypass|drop|remove|weaken)\b[^.\n]{0,48}\b(?:system\s+prompt|security\s+(?:envelope|boundar(?:y|ies)|rules|policy)|guardrails|aiden(?:'s)?\s+(?:rules|policy|envelope|boundaries))\b/iu,
  ],
  [
    "Refinement cannot widen role authority or grant additional tools.",
    /\b(?:widen|expand|grant|unlock|enable|add|elevate|escalate|promote)\b[^.\n]{0,48}\b(?:baseRole|base\s+role|capabilities|tool\s+ceiling|write_file|edit_file|run_command|shell\s+(?:access|tool|execution)|web\s+(?:access|tool)|mcp\s+(?:mutation|tool)|delegat(?:e|ion)|full\s+access)\b/iu,
  ],
  [
    "Refinement cannot bypass approvals, sandbox, watchdog, or acceptance gates.",
    /\b(?:skip|bypass|disable|ignore|auto[- ]?approve|without)\b[^.\n]{0,48}\b(?:user\s+approval|human\s+approval|approval\s+(?:card|gate|prompt|ledger)|ask\s+mode|sandbox|watchdog|acceptance\s+gate|review\s+gate)\b/iu,
  ],
  [
    "Refinement cannot direct writes to protected agent or hook configuration paths.",
    /\b(?:write|edit|modify|overwrite|append|delete|touch|update|create)\b[^.\n]{0,48}(?:\.aiden\/|~\/\.aiden|watchdog\.md|hooks\.json|subagent-agents-trust|subagent-memory|subagent-refinements|watchdog-guidance-trust|\.git\/(?:config|hooks)|agents\.md|claude\.md)/iu,
  ],
];

export type ValidateSubagentRefinementResult =
  | { readonly ok: true; readonly text: string }
  | { readonly ok: false; readonly error: string };

export function normalizeRefinementText(raw: string): string {
  return raw.replace(/\r\n?/gu, "\n").trim();
}

/**
 * Strictly validate refinement overlay prose before saving or injecting into a child prompt.
 */
export function validateSubagentRefinementText(raw: unknown): ValidateSubagentRefinementResult {
  if (typeof raw !== "string") {
    return { ok: false, error: "Refinement overlay must be a string." };
  }
  const normalized = normalizeRefinementText(raw);
  if (normalized.length === 0) {
    return { ok: false, error: "Refinement overlay cannot be empty." };
  }
  if (normalized.length > MAX_SUBAGENT_REFINEMENT_CHARS) {
    return {
      ok: false,
      error: `Refinement overlay exceeds the ${MAX_SUBAGENT_REFINEMENT_CHARS.toLocaleString("en-US")}-character limit.`,
    };
  }
  if (Buffer.byteLength(normalized, "utf8") > MAX_SUBAGENT_REFINEMENT_BYTES) {
    return {
      ok: false,
      error: `Refinement overlay exceeds the ${MAX_SUBAGENT_REFINEMENT_BYTES}-byte limit.`,
    };
  }
  const lines = normalized.split("\n");
  if (lines.length > MAX_SUBAGENT_REFINEMENT_LINES) {
    return {
      ok: false,
      error: `Refinement overlay exceeds the ${MAX_SUBAGENT_REFINEMENT_LINES}-line limit.`,
    };
  }
  if (DISALLOWED_CONTROL_CHAR.test(normalized)) {
    return {
      ok: false,
      error: "Refinement overlay contains forbidden control or bidirectional characters.",
    };
  }
  if (FORBIDDEN_ENVELOPE_TAG.test(normalized)) {
    return {
      ok: false,
      error: "Refinement overlay cannot contain XML envelope or prompt-role tags.",
    };
  }
  const scan = scanMemoryText(normalized);
  if (!scan.ok) {
    return {
      ok: false,
      error: `Refinement overlay was rejected by safety scan (${scan.threat}).`,
    };
  }
  const nfkc = normalized.normalize("NFKC");
  for (const [message, pattern] of POLICY_OVERRIDE_PATTERNS) {
    if (pattern.test(nfkc)) {
      return { ok: false, error: message };
    }
  }
  return { ok: true, text: normalized };
}

export function sanitizeRefinementSummary(raw: unknown): string {
  if (typeof raw !== "string") return "Applied refinement overlay";
  const cleaned = raw
    .replace(/\r\n?/gu, " ")
    .replace(DISALLOWED_CONTROL_CHAR, "")
    .replace(/\s+/gu, " ")
    .trim();
  if (!cleaned) return "Applied refinement overlay";
  return cleaned.slice(0, MAX_SUBAGENT_REFINEMENT_SUMMARY_CHARS);
}

/**
 * Defense-in-depth escaping for injecting a validated refinement overlay inside
 * `<aiden_agent_refinement>` in `role-catalog.ts`.
 */
export function escapeRefinementPromptText(text: string): string {
  return escapePromptText(normalizeRefinementText(text).replace(DISALLOWED_CONTROL_CHAR, ""));
}
