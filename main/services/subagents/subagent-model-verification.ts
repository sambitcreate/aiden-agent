// Strict Response-Model ID Verification for Subagents (Track C, Slice C3).
//
// Strictly Electron-free with zero external dependencies so Electron main and
// `packages/cli` execute the exact same verification logic synchronously on
// assistant `message_end` BEFORE recording usage or executing any tool call.
//
// Rules:
// - Never uses regex, glob, substring, or case-folding on `modelResponseAliases`.
// - Missing/blank observed `message.model` fails closed on non-error/non-aborted turns.
// - Safe display copy sanitizes control/bidi chars and caps IDs to <= 160 chars;
//   never includes raw HTTP headers, URLs, credentials, or response payloads.

import { sanitizeSubagentText } from "../../../renderer/shared/subagent-safe-text.js";
import {
  isValidResponseAliasKey,
  isValidResponseAliasValue,
  MAX_MODEL_RESPONSE_ALIAS_KEYS,
  MAX_MODEL_RESPONSE_ALIASES_PER_KEY,
  MAX_MODEL_RESPONSE_ID_CHARS,
  parseSubagentModelResponseAliasesLenient,
  parseSubagentModelResponseAliasesStrict,
} from "./subagent-model-response-aliases.js";

export {
  isValidResponseAliasKey,
  isValidResponseAliasValue,
  MAX_MODEL_RESPONSE_ALIAS_KEYS,
  MAX_MODEL_RESPONSE_ALIASES_PER_KEY,
  MAX_MODEL_RESPONSE_ID_CHARS,
  parseSubagentModelResponseAliasesLenient,
  parseSubagentModelResponseAliasesStrict,
};

export const MAX_VERIFICATION_DISPLAY_ID_CHARS = 160;

export function sanitizeVerificationModelDisplay(value: unknown): string {
  if (typeof value !== "string") return "(missing)";
  const cleaned = sanitizeSubagentText(value).replace(/\s+/gu, " ").trim();
  if (!cleaned) return "(empty)";
  if (cleaned.length <= MAX_VERIFICATION_DISPLAY_ID_CHARS) return cleaned;
  return `${cleaned.slice(0, MAX_VERIFICATION_DISPLAY_ID_CHARS - 1)}…`;
}

export interface VerifySubagentResponseModelInput {
  readonly expectedProviderId: string;
  readonly expectedModelId: string;
  readonly observedModel: unknown;
  readonly aliases?: Readonly<Record<string, readonly string[]>>;
}

export type SubagentResponseModelVerificationResult =
  | { readonly ok: true }
  | {
      readonly ok: false;
      readonly code: "model_verification_failed";
      readonly expected: string;
      readonly observed: string;
      readonly message: string;
    };

export class SubagentModelVerificationError extends Error {
  readonly code = "model_verification_failed" as const;
  readonly expected: string;
  readonly observed: string;

  constructor(input: {
    readonly expected: string;
    readonly observed: string;
    readonly message: string;
  }) {
    super(input.message);
    this.name = "SubagentModelVerificationError";
    this.expected = input.expected;
    this.observed = input.observed;
  }
}

/**
 * Strictly verify the provider-reported `AssistantMessage.model` against the
 * host-resolved expected model.
 *
 * Allowed exact case-sensitive matches ONLY:
 * 1. `observed === expectedModelId`
 * 2. `observed === "${expectedProviderId}/${expectedModelId}"`
 * 3. If `expectedModelId` itself contains `/` (e.g. OpenRouter `anthropic/claude-sonnet-4-6`),
 *    exact leaf match `observed === expectedModelId.slice(expectedModelId.lastIndexOf("/") + 1)`
 * 4. Exact case-sensitive entry in `aliases["${expectedProviderId}/${expectedModelId}"]`
 *
 * Missing/blank observed IDs fail closed.
 */
export function verifySubagentResponseModel(
  input: VerifySubagentResponseModelInput,
): SubagentResponseModelVerificationResult {
  const expectedKey = `${input.expectedProviderId}/${input.expectedModelId}`;
  const expectedDisplay = sanitizeVerificationModelDisplay(expectedKey);
  if (typeof input.observedModel !== "string" || !input.observedModel.trim()) {
    const observedDisplay = sanitizeVerificationModelDisplay(input.observedModel);
    return {
      ok: false,
      code: "model_verification_failed",
      expected: expectedDisplay,
      observed: observedDisplay,
      message: `Subagent response model verification failed: expected ${expectedDisplay}, but provider returned ${observedDisplay}.`,
    };
  }

  const observed = input.observedModel.trim();
  const exactAllowed = new Set<string>([input.expectedModelId, expectedKey]);
  const slashIndex = input.expectedModelId.lastIndexOf("/");
  if (slashIndex > 0 && slashIndex < input.expectedModelId.length - 1) {
    exactAllowed.add(input.expectedModelId.slice(slashIndex + 1));
  }
  if (input.aliases && Object.prototype.hasOwnProperty.call(input.aliases, expectedKey)) {
    const configured = input.aliases[expectedKey];
    if (Array.isArray(configured)) {
      for (const alias of configured) {
        if (typeof alias === "string" && alias.length > 0) {
          exactAllowed.add(alias);
        }
      }
    }
  }

  if (exactAllowed.has(observed)) {
    return { ok: true };
  }

  const observedDisplay = sanitizeVerificationModelDisplay(observed);
  return {
    ok: false,
    code: "model_verification_failed",
    expected: expectedDisplay,
    observed: observedDisplay,
    message: `Subagent response model verification failed: expected ${expectedDisplay}, but provider returned ${observedDisplay}.`,
  };
}
