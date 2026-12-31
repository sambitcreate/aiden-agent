import type { StreamFn } from "@earendil-works/pi-agent-core";
import type { Api, CacheRetention, Model } from "@earendil-works/pi-ai";
import {
  chatPromptCacheRetention,
  LONG_PROMPT_CACHE_TTL_MS,
  supportsLongPromptCacheRetention,
} from "../../renderer/shared/prompt-cache-retention.js";

type PromptCacheModel = Pick<Model<Api>, "provider" | "id" | "api" | "promptCache"> & {
  name?: string;
  compat?: unknown;
};

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;

/**
 * How long the provider keeps an unused prompt cache for Aiden's chat
 * requests, in milliseconds, or 0 when no concrete lifetime is documented.
 *
 * The lifetimes below are the defaults for Pi's "short" retention, which
 * Aiden sends unless the person keeps caches for an hour; "long" is the
 * declared long lifetime or the hour of the allowlisted providers in
 * `prompt-cache-retention.ts`, and "none" never caches. Only providers that publish a fixed idle
 * lifetime that each cache read restarts are listed; best-effort ranges
 * ("5 to 10 minutes", "a few hours") and undocumented caches return 0 so no
 * guessed countdown is shown. Documented lifetimes are guarantees, so a
 * cache may outlive the countdown. Sources were checked on 2026-10-19:
 * - Claude: https://platform.claude.com/docs/en/build-with-claude/prompt-caching
 *   (5 min, measured from request start, refreshed on each read; the same on
 *   Bedrock, Google Cloud and gateways that pass cache_control through, per
 *   https://openrouter.ai/docs/guides/best-practices/prompt-caching).
 * - Bedrock: https://docs.aws.amazon.com/bedrock/latest/userguide/prompt-caching.html
 *   (5 min for Claude and Nova, reset by each hit).
 * - OpenAI GPT-5.6 and later: https://developers.openai.com/api/docs/guides/prompt-caching
 *   (30 min after the latest write or reuse); Azure OpenAI keeps them at
 *   least 30 min: https://learn.microsoft.com/en-us/azure/ai-foundry/openai/how-to/prompt-caching
 * - Moonshot Kimi K3: https://platform.kimi.ai/docs/guide/use-context-caching-feature-of-kimi-api
 *   (5 min default, each hit renews it; K2.6 and K2.7 do not write caches).
 * - MiniMax M2 series, explicit caching: https://platform.minimax.io/docs/api-reference/text-prompt-caching
 *   (5 min, renewed with continued use; automatic caching varies with load).
 * - GitHub Copilot: https://docs.github.com/en/enterprise-cloud@latest/copilot/tutorials/optimize-ai-usage
 *   (24 h idle for OpenAI models; Pi 1.7+ declares 5 min short / 1 h long on
 *   Copilot Claude models, falling back to 1 h when undeclared).
 */
export function promptCacheTtlMs(
  model: PromptCacheModel,
  retention: CacheRetention = "short",
): number {
  if (retention === "none") return 0;
  if (retention === "long") {
    // Pi sends Anthropic's default lifetime when the endpoint refuses the long one.
    if (refusesLongRetention(model)) return promptCacheTtlMs(model, "short");
    const declaredLong = model.promptCache?.long;
    if (declaredLong !== undefined)
      return Number.isFinite(declaredLong) && declaredLong > 0 ? declaredLong * 1000 : 0;
    return supportsLongPromptCacheRetention(model) ? LONG_PROMPT_CACHE_TTL_MS : 0;
  }
  const declared = model.promptCache?.short;
  if (declared !== undefined)
    return Number.isFinite(declared) && declared > 0 ? declared * 1000 : 0;
  const id = model.id.toLowerCase();
  if (model.provider === "github-copilot") {
    if (isClaude(model)) return HOUR;
    if (/^(gpt-|o\d)/u.test(id)) return 24 * HOUR;
    return 0;
  }
  if (model.api === "bedrock-converse-stream") {
    return bedrockCaches(model) ? 5 * MINUTE : 0;
  }
  if (
    isClaude(model) &&
    (model.api === "anthropic-messages" || cacheControlFormat(model) === "anthropic")
  ) {
    return 5 * MINUTE;
  }
  // Explicit caching, which Pi's cache_control markers request, covers M2-series models only.
  if (
    (model.provider === "minimax" || model.provider === "minimax-cn") &&
    model.api === "anthropic-messages" &&
    /^minimax-m2(?:[.-]|$)/u.test(id)
  ) {
    return 5 * MINUTE;
  }
  // Kimi documents cache writes, and so a lifetime, only for K3.
  if (
    (model.provider === "moonshotai" || model.provider === "moonshotai-cn") &&
    /^kimi-k3(?:[.-]|$)/u.test(id)
  )
    return 5 * MINUTE;
  if (
    (model.provider === "openai" || model.provider === "azure") &&
    isThirtyMinuteOpenAiModel(model)
  ) {
    return 30 * MINUTE;
  }
  return 0;
}

function refusesLongRetention(model: PromptCacheModel): boolean {
  return (
    model.api === "anthropic-messages" &&
    !!model.compat &&
    typeof model.compat === "object" &&
    (model.compat as { supportsLongCacheRetention?: unknown }).supportsLongCacheRetention === false
  );
}

function isClaude(model: PromptCacheModel): boolean {
  return (
    model.id.toLowerCase().includes("claude") || (model.name ?? "").toLowerCase().includes("claude")
  );
}

function cacheControlFormat(model: PromptCacheModel): unknown {
  return model.compat && typeof model.compat === "object"
    ? (model.compat as { cacheControlFormat?: unknown }).cacheControlFormat
    : undefined;
}

/** Mirrors where Pi adds Bedrock cache points; Nova caches on its own. */
function bedrockCaches(model: PromptCacheModel): boolean {
  const candidates = [model.id, model.name ?? ""].map((value) => value.toLowerCase());
  if (candidates.some((value) => value.includes("amazon.nova"))) return true;
  if (!candidates.some((value) => value.includes("claude"))) return false;
  return candidates.some((value) =>
    /fable-5|opus-5|sonnet-5|haiku-5|-4-|claude-3-7-sonnet|claude-3-5-haiku/u.test(value),
  );
}

/** GPT-5.6 and later use OpenAI's fixed 30-minute cache. */
function isThirtyMinuteOpenAiModel(model: PromptCacheModel): boolean {
  const compat = model.compat as { supportsExplicitPromptCacheMode?: unknown } | undefined;
  if (compat?.supportsExplicitPromptCacheMode === true) return true;
  const match = /^gpt-(\d+)(?:\.(\d+))?(?:-|$)/u.exec(model.id.toLowerCase());
  if (!match) return false;
  const major = Number(match[1]);
  const minor = Number(match[2] ?? 0);
  return major > 5 || (major === 5 && minor >= 6);
}

/**
 * Ask for an hour-long prompt cache on each request whose model Pi sends one
 * for (see `supportsLongPromptCacheRetention`). A request that already names a
 * retention keeps it. Wrap it outermost, so telemetry, the side-call ledger
 * and cache warming all see the retention the provider is asked for.
 */
export function withLongPromptCacheRetention(streamFn: StreamFn): StreamFn {
  return (model, context, options) =>
    options?.cacheRetention === undefined && supportsLongPromptCacheRetention(model)
      ? streamFn(model, context, { ...options, cacheRetention: "long" })
      : streamFn(model, context, options);
}

/** What decides whether a chat turn may keep its cache for an hour. */
export interface ChatTurnCacheScope {
  /** The person's "Keep chat caches for an hour" setting. */
  longPromptCacheRetention: boolean;
  /** The turn runs on an agent harness (ACP) rather than a Pi provider. */
  agentHarness: boolean;
  /** The turn speaks as a Bot. */
  bot: boolean;
  /** The request source the turn's usage is recorded under; undefined is a plain chat. */
  usageSource?: string;
  /** The chat mode the turn runs in. */
  mode?: string;
  /** Who started the turn: a paired device's turn is "remote". */
  ownerKind?: "remote";
}

/**
 * Whether a turn's requests may ask for an hour-long cache. It is the
 * person's choice for chats they attend on this desktop: Bot runs,
 * automations, subagents, agent harnesses and turns a paired device starts
 * keep the default lifetime, and side calls and compaction name their own
 * retention, which the wrapper keeps.
 */
export function keepsLongPromptCache(turn: ChatTurnCacheScope): boolean {
  return (
    turn.longPromptCacheRetention &&
    !turn.agentHarness &&
    !turn.bot &&
    (turn.usageSource === undefined || turn.usageSource === "chat") &&
    turn.mode !== "assistant-automation" &&
    turn.ownerKind !== "remote"
  );
}

/**
 * The stream a chat turn's requests go through, and the retention its main
 * requests use on `model`: "long" only for a turn that keeps the hour and a
 * model Pi sends one for.
 */
export function chatTurnPromptCache(
  turn: ChatTurnCacheScope,
  streamFn: StreamFn,
  model: PromptCacheModel,
): { streamFn: StreamFn; retention: "short" | "long" } {
  return keepsLongPromptCache(turn)
    ? {
        streamFn: withLongPromptCacheRetention(streamFn),
        retention: chatPromptCacheRetention({ longPromptCacheRetention: true }, model),
      }
    : { streamFn, retention: "short" };
}
