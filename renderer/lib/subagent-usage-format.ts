// Pure formatters for per-run subagent token, cache-read %, and estimated cost
// summaries (Slice C3). Uses tabular numerals in UI consumers.

import {
  subagentRunUsageTotalTokens,
  type SubagentRunUsageSummaryV2,
} from "../shared/subagent-runs.js";

export function formatSubagentTokensCompact(tokens: number): string {
  if (!Number.isFinite(tokens) || tokens <= 0) return "0";
  if (tokens >= 1_000_000) return `${(tokens / 1_000_000).toFixed(1)}M`;
  if (tokens >= 10_000) return `${Math.round(tokens / 1_000)}k`;
  if (tokens >= 1_000) return `${(tokens / 1_000).toFixed(1)}k`;
  return String(Math.round(tokens));
}

export function formatSubagentCostUsd(usd: number): string {
  if (!Number.isFinite(usd) || usd < 0) return "$0.00";
  if (usd === 0) return "$0.00";
  if (usd < 0.001) return "<$0.001";
  if (usd < 0.1) return `$${usd.toFixed(4)}`;
  return `$${usd.toFixed(2)}`;
}

export function subagentCacheReadPercent(
  usage: SubagentRunUsageSummaryV2,
): number | undefined {
  const denom = usage.inputTokens + usage.cacheReadTokens;
  if (denom <= 0 || usage.cacheReadTokens <= 0) return undefined;
  return Math.min(100, Math.max(0, Math.round((usage.cacheReadTokens / denom) * 100)));
}

export function formatSubagentUsageSummaryLine(
  usage: SubagentRunUsageSummaryV2,
): string {
  const parts: string[] = [
    `${formatSubagentTokensCompact(subagentRunUsageTotalTokens(usage))} tokens`,
  ];
  const cachePct = subagentCacheReadPercent(usage);
  if (cachePct !== undefined) {
    parts.push(`${cachePct}% cached`);
  }
  if (usage.estimatedCostUsd !== undefined && usage.estimatedCostUsd > 0) {
    parts.push(formatSubagentCostUsd(usage.estimatedCostUsd));
  }
  return parts.join(" · ");
}

export function formatSubagentUsageDetailBreakdown(
  usage: SubagentRunUsageSummaryV2,
): string {
  const parts: string[] = [
    `${formatSubagentTokensCompact(usage.inputTokens)} in`,
    `${formatSubagentTokensCompact(usage.outputTokens)} out`,
  ];
  const cachePct = subagentCacheReadPercent(usage);
  if (usage.cacheReadTokens > 0) {
    parts.push(
      `${formatSubagentTokensCompact(usage.cacheReadTokens)} cache read${cachePct !== undefined ? ` (${cachePct}%)` : ""}`,
    );
  }
  if (usage.cacheWriteTokens > 0) {
    parts.push(`${formatSubagentTokensCompact(usage.cacheWriteTokens)} cache write`);
  }
  if (usage.estimatedCostUsd !== undefined && usage.estimatedCostUsd > 0) {
    parts.push(formatSubagentCostUsd(usage.estimatedCostUsd));
  }
  return parts.join(" · ");
}
