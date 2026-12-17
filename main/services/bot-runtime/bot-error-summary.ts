import type { AssistantMessage } from "@earendil-works/pi-ai";
import { BOT_ISSUE_LIMITS } from "../../../renderer/shared/bot-issues.js";
import { providerFailureFromTerminalOutcome } from "../provider-failure.js";

export type BotProviderErrorCategory =
  | "authentication"
  | "quota"
  | "rate_limit"
  | "model_unavailable"
  | "context_window"
  | "invalid_request"
  | "timeout"
  | "service_unavailable"
  | "network"
  | "interrupted"
  | "unknown";

export type BotProviderErrorSettingsSection = "providers" | "model";

export interface BotProviderErrorClassification {
  category: BotProviderErrorCategory;
  /** True only for synchronous pre-execution rejections that produced no content or usage. */
  unbilledPreExecution: boolean;
  settingsSection?: BotProviderErrorSettingsSection;
  issueTitle: string;
}

const MODEL_UNAVAILABLE =
  /(?:(?:model|models)[^\r\n]{0,120}(?:not found|does not exist|unknown|unavailable|not available|no longer available|shut down|retired|deprecated)|(?:not found|unavailable|not available)[^\r\n]{0,120}(?:model|models))/iu;

const UNBILLED_PRE_EXECUTION_CATEGORIES = new Set<BotProviderErrorCategory>([
  "authentication",
  "quota",
  "rate_limit",
  "model_unavailable",
  "context_window",
  "invalid_request",
]);

const ISSUE_TITLE_BY_CATEGORY: Record<BotProviderErrorCategory, string> = {
  authentication: "Provider sign-in or API key failed",
  quota: "Provider quota or billing error",
  model_unavailable: "Selected AI model is unavailable",
  rate_limit: "Provider rate limit reached",
  context_window: "Message exceeded model context limit",
  invalid_request: "Provider rejected the request",
  timeout: "Provider request timed out",
  service_unavailable: "AI provider is temporarily unavailable",
  network: "Could not reach AI provider",
  interrupted: "Reply was interrupted",
  unknown: "Reply failed",
};

const SECRET_PATTERNS: readonly RegExp[] = [
  /\bBearer\s+[A-Za-z0-9._~+/=-]{12,}/gu,
  /\bsk-(?:proj-|ant-|or-v1-)?[A-Za-z0-9_-]{12,}/gu,
  /\bAIza[0-9A-Za-z_-]{20,}/gu,
  /\bgh[pousr]_[A-Za-z0-9]{16,}/gu,
  /\bxox[baprs]-[A-Za-z0-9-]{12,}/gu,
  /\bAKIA[0-9A-Z]{16}\b/gu,
];

function boundCodePoints(text: string, limit: number): string {
  const trimmed = text.trim();
  if (limit <= 0) return "";
  const points = [...trimmed];
  if (points.length <= limit) return trimmed;
  if (limit === 1) return "…";
  return `${points
    .slice(0, limit - 1)
    .join("")
    .trimEnd()}…`;
}

function scrubSecrets(text: string): string {
  let scrubbed = text;
  for (const pattern of SECRET_PATTERNS) {
    scrubbed = scrubbed.replace(pattern, (match) =>
      match.startsWith("Bearer ") ? "Bearer [redacted]" : "[redacted]",
    );
  }
  return scrubbed;
}

function extractJsonMessage(rawJson: string): string | undefined {
  let parsed: unknown;
  try {
    parsed = JSON.parse(rawJson);
  } catch {
    return undefined;
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return undefined;
  const record = parsed as Record<string, unknown>;
  const candidates: unknown[] = [
    record.message,
    record.detail,
    typeof record.error === "string" ? record.error : undefined,
    record.error && typeof record.error === "object" && !Array.isArray(record.error)
      ? (record.error as Record<string, unknown>).message
      : undefined,
  ];
  for (const candidate of candidates) {
    if (typeof candidate === "string" && candidate.trim()) return candidate.trim();
  }
  return undefined;
}

/**
 * Turn a raw provider or runtime error string into a concise, readable summary
 * suitable for Bot cards, transcripts, and notifications.
 */
export function formatBotProviderError(raw: string, options?: { maxChars?: number }): string {
  const maxChars = options?.maxChars ?? 200;
  const trimmed = raw.trim();
  if (!trimmed) return "";

  let formatted = trimmed;
  // Unwrap "<status>: {...}" or raw "{...}" JSON payloads while preserving the HTTP status code.
  const prefixedJson = /^(\d{3})\s*[:-]\s*(\{[\s\S]*\})$/u.exec(trimmed);
  if (prefixedJson) {
    const [, status, jsonBody] = prefixedJson;
    const inner = extractJsonMessage(jsonBody!);
    if (inner) {
      formatted = inner.startsWith(`${status}`) ? inner : `${status}: ${inner}`;
    }
  } else if (trimmed.startsWith("{") && trimmed.endsWith("}")) {
    const inner = extractJsonMessage(trimmed);
    if (inner) formatted = inner;
  }

  const collapsed = scrubSecrets(formatted).replace(/\s+/gu, " ").trim();
  return boundCodePoints(collapsed, maxChars);
}

/** Classify a provider error message to determine unbilled rejections and actionable settings. */
export function classifyBotProviderError(
  message: Pick<AssistantMessage, "stopReason" | "content" | "usage" | "errorMessage">,
): BotProviderErrorClassification {
  const errorMessage = typeof message.errorMessage === "string" ? message.errorMessage.trim() : "";
  const base = providerFailureFromTerminalOutcome({
    kind: "provider_failed",
    reason: message.stopReason === "aborted" ? "interrupted" : "request-failed",
    attempts: 1,
    finalMessage: {
      stopReason: message.stopReason,
      ...(errorMessage ? { errorMessage } : {}),
    },
  });

  let category: BotProviderErrorCategory;
  if (base.category === "invalid_request" && errorMessage && MODEL_UNAVAILABLE.test(errorMessage)) {
    category = "model_unavailable";
  } else if (base.category === "context_management" || base.category === "output_limit") {
    category = "unknown";
  } else {
    category = base.category;
  }

  const hasEmittedContent =
    Array.isArray(message.content) &&
    message.content.some((part) => {
      if (!part || typeof part !== "object") return false;
      if (part.type === "text") return part.text.trim().length > 0;
      if (part.type === "thinking") return part.thinking.trim().length > 0;
      return true;
    });
  const usage = message.usage;
  const hasPositiveUsage = [
    usage?.input,
    usage?.output,
    usage?.cacheRead,
    usage?.cacheWrite,
    usage?.cost?.total,
  ].some((amount) => typeof amount === "number" && Number.isFinite(amount) && amount > 0);

  const unbilledPreExecution =
    message.stopReason === "error" &&
    !hasEmittedContent &&
    !hasPositiveUsage &&
    errorMessage.length > 0 &&
    UNBILLED_PRE_EXECUTION_CATEGORIES.has(category);

  const settingsSection: BotProviderErrorSettingsSection | undefined =
    category === "authentication" || category === "quota"
      ? "providers"
      : category === "model_unavailable"
        ? "model"
        : undefined;

  return {
    category,
    unbilledPreExecution,
    ...(settingsSection ? { settingsSection } : {}),
    issueTitle: ISSUE_TITLE_BY_CATEGORY[category],
  };
}

/**
 * Combine an underlying provider failure summary with a base blocked/cost message
 * so the user sees both what failed and why the run is paused, bounded to issue card limits.
 */
export function composeBotBlockedMessage(
  baseMessage: string,
  causeMessage?: string,
  maxChars: number = BOT_ISSUE_LIMITS.bodyChars,
): string {
  const base = baseMessage.trim();
  const cause = causeMessage ? formatBotProviderError(causeMessage, { maxChars }) : "";
  if (!cause) return boundCodePoints(base, maxChars);
  if (!base) return cause;
  if (base.toLowerCase().includes(cause.toLowerCase())) return boundCodePoints(base, maxChars);

  const separator = " — ";
  const full = `${cause}${separator}${base}`;
  if ([...full].length <= maxChars) return full;

  const baseLength = [...base].length;
  const availableForCause = maxChars - baseLength - separator.length;
  if (availableForCause >= 24) {
    return `${boundCodePoints(cause, availableForCause)}${separator}${base}`;
  }
  return boundCodePoints(full, maxChars);
}
