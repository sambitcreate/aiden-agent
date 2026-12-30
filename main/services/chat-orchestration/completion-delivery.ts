// Tells a lead chat when the chats it started finish (docs/plans/proactive-aiden-plan.md,
// Phase 5, D4). A turn the lead started that ends (done, stopped, failed or
// interrupted) is recorded on its link as owed, then posted to the lead as a
// `chat` notice through `NoticeDelivery`: queued into a running lead, or
// waking an idle one within the hourly wake budget. Chats that end within 10
// seconds of each other share one notice. A run the lead already got back
// from `wait`, or stopped itself, is never told again. Waiting for an approval
// or an answer never ends a turn, so it never wakes the lead.
//
// After the person presses Stop in the lead, notices are only recorded, never
// waking it, until the person next sends there.
//
// A Bot's conversation as lead (docs/bots-start-chats.md) is told with a turn
// of its own instead of a chat notice: `toBot` sends it under a `routine:`
// request id, so it runs as an unattended turn, and the id is derived from the
// endings it reports, so a repeat delivers nothing twice. A Bot told nothing
// yet is told every ending still owed to it. After the person stops or pauses
// a Bot, the endings of the chats that stopped with it are not reported.

import { createHash } from "node:crypto";
import {
  agentNotice,
  fenceAsData,
  type AgentNoticeTone,
} from "../../../renderer/shared/agent-notices.js";
import {
  BOT_CHAT_ENDING_REQUEST_PREFIX,
  BOT_WORKSPACE_CHATS_TOOL_NAME,
} from "../../../renderer/shared/bot-workspace-chats.js";
import {
  MAX_WAKES_PER_CHAT_PER_HOUR,
  type AgentNoticeOutcome,
  type AgentNoticePost,
} from "../follow-through/notice-delivery.js";
import type { ChildChatRunEnded } from "./child-chats.js";
import type { ChatLink, ChatLinkRunEnd, ChatLinkStore } from "./links.js";

/** Chats that end within this long of the first share one notice. */
export const CHILD_COMPLETION_GROUP_MS = 10_000;
/** The most of a reply a notice carries; the lead reads the rest with `child_chats read`. */
export const CHILD_COMPLETION_REPLY_CHARS = 4_000;

/** One turn telling a Bot that chats it started ended. */
export interface BotChatEndingDelivery {
  botId: string;
  /** The Bot's conversation, which leads them. */
  leadChatId: string;
  /** Derived from the endings, so sending it again is a no-op. */
  requestId: string;
  /** The turn's label, such as "“Fix the footer” finished". */
  label: string;
  text: string;
}

export interface ChildChatCompletionDeps {
  links: Pick<ChatLinkStore, "restore" | "get" | "update" | "all">;
  post(post: AgentNoticePost): Promise<AgentNoticeOutcome>;
  /**
   * Tells a Bot with a turn. `dropped` keeps the endings owed (the Bot is
   * paused, busy past its queue, out of budget); `dropped` with `gone` ends
   * them (the Bot is deleted). Without it, a Bot's endings stay owed.
   */
  toBot?(delivery: BotChatEndingDelivery): Promise<AgentNoticeOutcome>;
  /** The started chat's newest assistant reply, if any. */
  lastReply(chatId: string): Promise<string | undefined>;
  setTimer(run: () => void, ms: number): unknown;
  clearTimer(handle: unknown): void;
  now(): number;
  onError?(error: unknown): void;
}

const BOT_TURN_WINDOW_MS = 60 * 60 * 1000;

type OwedLink = ChatLink & { owed: NonNullable<ChatLink["owed"]> };

const END_WORDS: Readonly<Record<ChatLinkRunEnd, string>> = {
  done: "finished",
  stopped: "was stopped",
  failed: "stopped with an error",
  interrupted: "was interrupted",
};

export class ChildChatCompletions {
  private readonly groups = new Map<string, { timer: unknown; chats: Set<string> }>();
  private readonly quiet = new Set<string>();
  /** When each Bot conversation was last given an ending turn, newest last. */
  private readonly botTurns = new Map<string, number[]>();
  /** The ending turn being told in each Bot conversation, so they go one at a time. */
  private readonly botTells = new Map<string, Promise<AgentNoticeOutcome>>();

  constructor(private readonly deps: ChildChatCompletionDeps) {}

  /** A lead-started turn in a started chat ended. Never rejects. */
  async runEnded(event: ChildChatRunEnded): Promise<void> {
    try {
      await this.deps.links.restore();
      const link = this.deps.links.get(event.chatId);
      if (!link || link.leadChatId !== event.leadChatId || link.runId !== event.runId) return;
      if (link.delivered?.includes(event.runId)) return;
      let alreadyDelivered = false;
      await this.deps.links.update(event.chatId, (draft) => {
        if (draft.delivered?.includes(event.runId)) {
          alreadyDelivered = true;
          return;
        }
        draft.owed = { runId: event.runId, end: event.end, at: this.deps.now() };
      });
      if (alreadyDelivered) return;
      if (link.leadBotId !== undefined && !this.deps.toBot) return;
      const group = this.groups.get(event.leadChatId);
      if (group) {
        group.chats.add(event.chatId);
        return;
      }
      const chats = new Set([event.chatId]);
      const timer = this.deps.setTimer(
        () => void this.flush(event.leadChatId),
        CHILD_COMPLETION_GROUP_MS,
      );
      this.groups.set(event.leadChatId, { timer, chats });
    } catch (error) {
      this.deps.onError?.(error);
    }
  }

  /** The person pressed Stop in the lead: its notices only record until they next send. */
  quietLead(leadChatId: string): void {
    this.quiet.add(leadChatId);
  }

  /** The person sent in the lead: notices may wake it again. */
  resumeLead(leadChatId: string): void {
    this.quiet.delete(leadChatId);
  }

  /**
   * At startup: endings recorded as owed whose notice never went out (Aiden
   * quit inside the 10-second group, before an idle lead woke, or a notice
   * failed for a reason other than the lead being gone) are posted now as one
   * notice per lead that records without waking it. A lead that already has a
   * group waiting takes them into it instead. Never rejects.
   */
  async recoverOwed(): Promise<void> {
    try {
      await this.deps.links.restore();
      const byLead = new Map<string, string[]>();
      for (const link of this.deps.links.all()) {
        if (!link.owed || link.delivered?.includes(link.owed.runId)) continue;
        if (link.leadBotId !== undefined && !this.deps.toBot) continue;
        const group = this.groups.get(link.leadChatId);
        if (group) {
          group.chats.add(link.childChatId);
          continue;
        }
        byLead.set(link.leadChatId, [...(byLead.get(link.leadChatId) ?? []), link.childChatId]);
      }
      for (const [leadChatId, chatIds] of byLead) {
        try {
          // Each lead's post awaits the one before; a resumed lead's `wait`
          // may have returned some of these meanwhile, so read them again.
          const owed = this.stillOwed(chatIds, leadChatId);
          if (owed.length === 0) continue;
          if (owed[0]!.leadBotId !== undefined) {
            await this.tellBot(leadChatId);
            continue;
          }
          const replies = await Promise.all(
            owed.map((link) => this.deps.lastReply(link.childChatId).catch(() => undefined)),
          );
          const outcome = await this.deps.post({
            chatId: leadChatId,
            notice: noticeFor(owed),
            text: noticeText(owed, replies),
            wake: false,
          });
          await this.settle(owed, outcome);
        } catch (error) {
          this.deps.onError?.(error);
        }
      }
    } catch (error) {
      this.deps.onError?.(error);
    }
  }

  /** Every ending still owed to this lead. */
  private owedTo(leadChatId: string): OwedLink[] {
    return this.stillOwed(
      this.deps.links
        .all()
        .filter((link) => link.leadChatId === leadChatId)
        .map((link) => link.childChatId),
      leadChatId,
    );
  }

  /**
   * One turn in the Bot's conversation for these endings. After the person
   * stopped the Bot, they count as told without one: those chats stopped
   * with it. A conversation gets at most MAX_WAKES_PER_CHAT_PER_HOUR such
   * turns an hour, like a chat lead's wakes, so a Bot that answers each
   * ending by sending more work can't loop unattended; past that the endings
   * stay owed and a timer tells them once the hour has room again.
   */
  private tellBot(leadChatId: string): Promise<AgentNoticeOutcome> {
    // One at a time per conversation, each reading what is still owed when its
    // turn comes: two flushes can't both pass the hourly cap or tell an ending twice.
    const previous = this.botTells.get(leadChatId) ?? Promise.resolve();
    const next = previous.catch(() => undefined).then(() => this.tellBotNow(leadChatId));
    this.botTells.set(leadChatId, next);
    void next
      .finally(() => {
        if (this.botTells.get(leadChatId) === next) this.botTells.delete(leadChatId);
      })
      .catch(() => undefined);
    return next;
  }

  private async tellBotNow(leadChatId: string): Promise<AgentNoticeOutcome> {
    const owed = this.owedTo(leadChatId);
    if (owed.length === 0) return { kind: "recorded", messageId: "", reason: "not-waking" };
    if (this.quiet.has(leadChatId)) {
      const outcome: AgentNoticeOutcome = { kind: "recorded", messageId: "", reason: "not-waking" };
      await this.settle(owed, outcome);
      return outcome;
    }
    const since = this.deps.now() - BOT_TURN_WINDOW_MS;
    const recent = (this.botTurns.get(leadChatId) ?? []).filter((at) => at > since);
    if (recent.length >= MAX_WAKES_PER_CHAT_PER_HOUR) {
      this.botTurns.set(leadChatId, recent);
      // Tell them once the oldest counted turn leaves the window.
      if (!this.groups.has(leadChatId)) {
        const timer = this.deps.setTimer(
          () => void this.flush(leadChatId),
          recent[0]! + BOT_TURN_WINDOW_MS - this.deps.now(),
        );
        this.groups.set(leadChatId, {
          timer,
          chats: new Set(owed.map((link) => link.childChatId)),
        });
      }
      return { kind: "dropped", reason: "wake-budget" };
    }
    const replies = await Promise.all(
      owed.map((link) => this.deps.lastReply(link.childChatId).catch(() => undefined)),
    );
    const runs = owed.map((link) => `${link.childChatId}:${link.owed.runId}`).sort();
    const outcome = await this.deps.toBot!({
      botId: owed[0]!.leadBotId!,
      leadChatId,
      requestId: `${BOT_CHAT_ENDING_REQUEST_PREFIX}${createHash("sha256").update(runs.join("\n")).digest("hex").slice(0, 32)}`,
      label: noticeFor(owed).title,
      text: noticeText(owed, replies, BOT_VOICE),
    });
    if (outcome.kind !== "dropped") this.botTurns.set(leadChatId, [...recent, this.deps.now()]);
    await this.settle(owed, outcome);
    return outcome;
  }

  /** The chats whose ending is still owed to this lead and not yet told. */
  private stillOwed(chatIds: Iterable<string>, leadChatId: string): OwedLink[] {
    const owed: OwedLink[] = [];
    for (const chatId of chatIds) {
      const link = this.deps.links.get(chatId);
      if (
        link?.leadChatId === leadChatId &&
        link.owed &&
        !link.delivered?.includes(link.owed.runId)
      )
        owed.push(link as OwedLink);
    }
    return owed;
  }

  /**
   * Clears the owed endings a post handled; ones it delivered count as told.
   * Only a lead that is gone ends what is owed without telling it. A notice
   * dropped for any other reason (the chat stayed busy, an error) stays owed,
   * so the next start's `recoverOwed` posts it again.
   */
  private async settle(owed: readonly OwedLink[], outcome: AgentNoticeOutcome): Promise<void> {
    const delivered = outcome.kind !== "dropped";
    if (!delivered && outcome.gone !== true) return;
    for (const link of owed) {
      await this.deps.links.update(link.childChatId, (draft) => {
        if (delivered && !draft.delivered?.includes(link.owed.runId))
          draft.delivered = [...(draft.delivered ?? []), link.owed.runId];
        if (draft.owed?.runId === link.owed.runId) delete draft.owed;
      });
    }
  }

  /** Posts the lead's grouped notice now. The timer calls this; tests may too. */
  async flush(leadChatId: string): Promise<AgentNoticeOutcome | undefined> {
    const group = this.groups.get(leadChatId);
    if (!group) return undefined;
    this.groups.delete(leadChatId);
    this.deps.clearTimer(group.timer);
    try {
      // `wait` may have returned some in the meantime.
      const owed = this.stillOwed(group.chats, leadChatId);
      if (owed.length === 0) return undefined;
      // A Bot is told everything still owed to it, so one held back earlier goes too.
      if (owed[0]!.leadBotId !== undefined) return await this.tellBot(leadChatId);
      const replies = await Promise.all(
        owed.map((link) => this.deps.lastReply(link.childChatId).catch(() => undefined)),
      );
      const outcome = await this.deps.post({
        chatId: leadChatId,
        notice: noticeFor(owed),
        text: noticeText(owed, replies),
        wake: !this.quiet.has(leadChatId),
      });
      await this.settle(owed, outcome);
      return outcome;
    } catch (error) {
      this.deps.onError?.(error);
      return undefined;
    }
  }
}

function noticeFor(links: readonly OwedLink[]) {
  const troubled = links.some(
    (link) => link.owed.end === "failed" || link.owed.end === "interrupted",
  );
  const tone: AgentNoticeTone = troubled
    ? "failure"
    : links.every((link) => link.owed.end === "done")
      ? "success"
      : "info";
  const title =
    links.length === 1
      ? `“${links[0]!.title}” ${END_WORDS[links[0]!.owed.end]}`
      : `${links.length} started chats ${troubled ? "ended" : "finished"}`;
  const summary =
    links.length === 1
      ? ""
      : links.map((link) => `${link.title}: ${END_WORDS[link.owed.end]}`).join(" · ");
  // A chat whose run held outside content may quote it in its reply or result.
  const outside = links.some((link) => link.childTainted === true);
  return agentNotice({
    source: "chat",
    tone,
    title,
    summary,
    ...(outside ? { outside: true as const } : {}),
  });
}

interface NoticeVoice {
  one: string;
  many: string;
  tool: string;
}

const CHAT_VOICE: NoticeVoice = {
  one: "A chat this chat started has ended.",
  many: "Chats this chat started have ended.",
  tool: "child_chats",
};
const BOT_VOICE: NoticeVoice = {
  one: "A chat you started has ended.",
  many: "Chats you started have ended.",
  tool: BOT_WORKSPACE_CHATS_TOOL_NAME,
};

function noticeText(
  links: readonly OwedLink[],
  replies: ReadonlyArray<string | undefined>,
  voice: NoticeVoice = CHAT_VOICE,
): string {
  const parts = [links.length === 1 ? voice.one : voice.many];
  links.forEach((link, index) => {
    parts.push(`“${link.title}” (chat_id ${link.childChatId}) ${END_WORDS[link.owed.end]}.`);
    if (link.result) {
      const json = JSON.stringify(link.result.value, null, 2);
      const cut = [...json].length > CHILD_COMPLETION_REPLY_CHARS;
      const text = cut ? [...json].slice(0, CHILD_COMPLETION_REPLY_CHARS).join("") : json;
      parts.push(
        fenceAsData(
          `Its submitted result (JSON${cut ? `; cut, use ${voice.tool} wait or read for all of it` : ""})`,
          text,
        ),
      );
    } else if (link.resultSchema) parts.push("It hasn't submitted a result yet.");
    const reply = replies[index];
    if (reply) {
      const cut = [...reply].length > CHILD_COMPLETION_REPLY_CHARS;
      const text = cut ? [...reply].slice(0, CHILD_COMPLETION_REPLY_CHARS).join("") : reply;
      parts.push(
        fenceAsData(
          `Its last reply${cut ? ` (cut; use ${voice.tool} read for the rest)` : ""}`,
          text,
        ),
      );
    }
  });
  parts.push(
    `Carry on with your task: read or send to these chats with ${voice.tool}, or tell the person what they found.`,
  );
  return parts.join("\n\n");
}
