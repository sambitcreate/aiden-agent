// What a closed head shows about its Bot: the photo or face, whether it is
// working, whether it needs the person, how many replies they haven't seen, and
// the latest line for the hover peek. The rules are the Bots sidebar's: the
// live summary decides working and Needs you, and a reply newer than the
// seen-reply watermark (shared across windows through localStorage) is unread.

import { useMemo } from "react";
import { useBot } from "../lib/queries-bots";
import { useBotLiveCommitted } from "../lib/use-bot-live";
import {
  botRecentReplyTimes,
  botTranscriptPreview,
  type BotLiveSnapshot,
} from "../shared/bot-live";
import type { BotDefinition } from "../shared/bots";
import { botRowLine, useBotLiveSummary } from "../main/bots/bot-sidebar-rows";
import { useBotSidebarPreferences } from "../main/bots/use-bot-sidebar-preferences";

export interface BotHeadStatus {
  bot: BotDefinition | null;
  /** The Bot's definition is still being read for the first time. */
  loading: boolean;
  name: string;
  working: boolean;
  needsYou: boolean;
  /** Replies newer than the seen watermark; null when unread is known but not how many (an older summary without reply times). */
  unreadCount: number | null;
  unread: boolean;
  /** One line for the peek: waiting, working, a status, or the latest message. */
  line: string | null;
}

/**
 * How many replies the person hasn't seen, from person-facing reply times
 * (newest first, as `botRecentReplyTimes` and the summary's `recentReplyAt`
 * give them), so floating and in-window heads count by one rule. Counted only
 * when the newest reply is newer than the watermark, so the count and the
 * sidebar's dot agree; at most BOT_RECENT_REPLY_LIMIT.
 */
export function botUnreadReplyCount(replyTimes: readonly number[], seenAt: number): number {
  const newest = replyTimes[0];
  if (newest === undefined || newest <= seenAt) return 0;
  return Math.max(1, replyTimes.filter((at) => at > seenAt).length);
}

/** Needs you, from what the live feed itself shows (the summary adds tool approvals and issues). */
function snapshotNeedsYou(snapshot: BotLiveSnapshot, openIssue: boolean): boolean {
  return Boolean(
    snapshot.question ||
    snapshot.handoff ||
    snapshot.accessRequest ||
    snapshot.plan?.status === "pending" ||
    openIssue,
  );
}

interface EntryFacts {
  openIssue: boolean;
  replyTimes: number[];
  preview: string | null;
}

/** What the head reads from the transcript. Partial-token and state frames keep `entries`, so this reruns only when an entry lands. */
function entryFacts(entries: BotLiveSnapshot["entries"]): EntryFacts {
  return {
    openIssue: entries.some((entry) => entry.type === "issue" && entry.status === "open"),
    replyTimes: botRecentReplyTimes(entries),
    preview: botTranscriptPreview(entries)?.text ?? null,
  };
}

/**
 * One head's status. `live` subscribes to the Bot's feed; leave it off where a
 * subscription would make main think the chat is on screen (the Aiden window,
 * whose focus counts for every Bot it subscribes to). Without it the unread
 * count comes from the summary's recent reply times.
 * `viewing` is set while this Bot's mini chat is open: it has nothing unread.
 */
export function useBotHeadStatus(
  botId: string,
  { live, viewing }: { live: boolean; viewing: boolean },
): BotHeadStatus {
  const bot = useBot(botId);
  const summary = useBotLiveSummary(botId);
  const feed = useBotLiveCommitted(live ? botId : undefined);
  const { preferences } = useBotSidebarPreferences();
  const snapshot = feed.snapshot;
  const entries = snapshot?.entries;
  const facts = useMemo(() => (entries ? entryFacts(entries) : null), [entries]);
  const state = snapshot?.state ?? summary.data?.state;
  const needsYou =
    (summary.data?.needsYou ?? false) ||
    (snapshot && facts ? snapshotNeedsYou(snapshot, facts.openIssue) : false);
  const seenAt = preferences.seenReplyAt[botId] ?? preferences.since;
  let unreadCount: number | null = 0;
  if (!viewing) {
    if (facts) unreadCount = botUnreadReplyCount(facts.replyTimes, seenAt);
    else {
      // No feed (heads in the Aiden window): count from the summary's reply times.
      const lastReplyAt = summary.data?.lastReplyAt ?? null;
      const recent = summary.data?.recentReplyAt;
      unreadCount =
        lastReplyAt === null || lastReplyAt <= seenAt
          ? 0
          : recent
            ? botUnreadReplyCount(recent, seenAt)
            : null;
    }
  }
  const preview = facts ? facts.preview : (summary.data?.preview ?? null);
  const definition = bot.data ?? null;
  const line = definition
    ? (botRowLine({
        bot: definition,
        ...(state ? { state } : {}),
        ...(preview ? { preview } : {}),
        activityAt: 0,
        needsYou,
        lastReplyAt: null,
      })?.text ?? null)
    : null;
  return {
    bot: definition,
    loading: bot.isLoading,
    name: definition?.name ?? "Bot",
    working: state?.kind === "running",
    needsYou,
    unreadCount,
    unread: unreadCount === null || unreadCount > 0,
    line,
  };
}

/** The head's accessible name, e.g. "Penny, 2 unread, needs you. Enter opens, Delete closes." */
export function botHeadLabel(
  status: Pick<BotHeadStatus, "name" | "unread" | "unreadCount" | "needsYou" | "working">,
): string {
  const parts = [status.name];
  if (status.unread)
    parts.push(
      status.unreadCount === null ? "unread" : `${botUnreadBadge(status.unreadCount)} unread`,
    );
  if (status.needsYou) parts.push("needs you");
  if (status.working) parts.push("working");
  return `${parts.join(", ")}. Enter opens, Delete closes.`;
}

/** The count as the badge and the head's name say it: "99+" past 99. */
export function botUnreadBadge(count: number): string {
  return count > 99 ? "99+" : String(count);
}
