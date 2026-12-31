// The Bots sidebar's rows (spec §9): one per Bot, newest activity first, read
// from the same live summaries main projects for the chat. The window's one
// `useBotNotificationsSync` re-reads a single Bot's row on its `bots:attention`
// and on its session state change (`bots:changed`).

import * as React from "react";
import { useQueries, useQuery, useQueryClient, type QueryClient } from "@tanstack/react-query";
import { botsApi } from "../../lib/ipc-bots";
import { queryKeys } from "../../lib/queries";
import { useBots } from "../../lib/queries-bots";
import { matchesSearch } from "../../lib/search-fold";
import type { BotLiveSummary } from "../../shared/bot-live";
import type { BotDefinition } from "../../shared/bots";
import { botRowStatusLabel, type BotSessionState } from "./bot-session-state";

export interface BotSidebarRow {
  bot: BotDefinition;
  state?: BotSessionState;
  /** Last message preview, one line of plain text. */
  preview?: string;
  /** When the Bot's chat last changed, or the Bot itself when it has no messages. */
  activityAt: number;
  needsYou: boolean;
  lastReplyAt: number | null;
  /** How the newest turn ended, when it failed or the person stopped it. */
  lastTurnEnd?: "failed" | "stopped";
}

/** A Bot row's line while its turn runs; paired Macs' Bots use it too. */
export const BOT_WORKING_LINE = "Thinking…";
/** A Bot row's line while it waits on the person; paired Macs' Bots use it too. */
export const BOT_WAITING_LINE = "Waiting for you";

function botSidebarRows(
  bots: readonly BotDefinition[],
  summaries: ReadonlyArray<BotLiveSummary | undefined>,
): BotSidebarRow[] {
  return bots
    .map((bot, index): BotSidebarRow => {
      const summary = summaries[index];
      return {
        bot,
        ...(summary ? { state: summary.state } : {}),
        ...(summary?.preview ? { preview: summary.preview } : {}),
        activityAt: summary?.updatedAt ?? bot.updatedAt,
        needsYou: summary?.needsYou ?? false,
        lastReplyAt: summary?.lastReplyAt ?? null,
        ...(summary?.lastTurnEnd ? { lastTurnEnd: summary.lastTurnEnd } : {}),
      };
    })
    .sort(
      (left, right) =>
        right.activityAt - left.activityAt || left.bot.name.localeCompare(right.bot.name),
    );
}

export function matchesBotSearch(row: BotSidebarRow, query: string): boolean {
  return matchesSearch([row.bot.name, row.bot.description ?? "", row.preview ?? ""], query);
}

type BotRowLine = { kind: "working" | "waiting" | "status" | "preview"; text: string };

export function botRowLine(row: BotSidebarRow): BotRowLine | null {
  if (row.needsYou) return { kind: "waiting", text: BOT_WAITING_LINE };
  if (row.state?.kind === "running") return { kind: "working", text: BOT_WORKING_LINE };
  const status = botRowStatusLabel(row.state);
  if (status) return { kind: "status", text: status };
  return row.preview ? { kind: "preview", text: row.preview } : null;
}

// Reads of one Bot's summary can overlap (an attention event during a refresh);
// only the newest read may set the row, so a slow older answer never wins.
const latestSummaryRead = new Map<string, number>();
let summaryReads = 0;

async function readLiveSummary(queryClient: QueryClient, botId: string): Promise<BotLiveSummary> {
  const read = (summaryReads += 1);
  latestSummaryRead.set(botId, read);
  const summary = await botsApi.liveSummary(botId);
  if (latestSummaryRead.get(botId) === read) return summary;
  return queryClient.getQueryData<BotLiveSummary>(queryKeys.botLiveSummary(botId)) ?? summary;
}

/** One Bot's live summary, from the same cache (and the same newest-read rule) as its sidebar row. */
export function useBotLiveSummary(botId: string) {
  const queryClient = useQueryClient();
  return useQuery({
    queryKey: queryKeys.botLiveSummary(botId),
    queryFn: () => readLiveSummary(queryClient, botId),
    retry: false,
  });
}

const NO_BOTS: readonly BotDefinition[] = [];

type SummaryResult = { data?: BotLiveSummary; isPending: boolean };

// Kept at module level so useQueries can hand back the same object until a summary changes.
function combineSummaries(results: readonly SummaryResult[]) {
  return {
    data: results.map((result) => result.data),
    settled: results.every((result) => !result.isPending),
  };
}

/**
 * The Bot rows, in a new array only when a Bot or a summary changes, so a
 * surface that memoizes on them (the Inbox) doesn't redo its work every render.
 * `enabled: false` reads nothing: a surface that doesn't show Bots right now
 * (the Inbox in another view).
 */
export function useBotRows({ enabled = true }: { enabled?: boolean } = {}) {
  const queryClient = useQueryClient();
  const bots = useBots(false, enabled);
  const list = enabled ? (bots.data ?? NO_BOTS) : NO_BOTS;
  const summaries = useQueries({
    queries: list.map((bot) => ({
      queryKey: queryKeys.botLiveSummary(bot.id),
      queryFn: () => readLiveSummary(queryClient, bot.id),
      retry: false,
    })),
    combine: combineSummaries,
  });
  React.useEffect(() => {
    // Forget read numbers of Bots no longer listed, so the map tracks only live Bots.
    if (!bots.data) return;
    const live = new Set(bots.data.map((bot) => bot.id));
    for (const botId of latestSummaryRead.keys())
      if (!live.has(botId)) latestSummaryRead.delete(botId);
  }, [bots.data]);
  const rows = React.useMemo(() => botSidebarRows(list, summaries.data), [list, summaries.data]);
  return { bots, rows, summariesSettled: summaries.settled };
}
