// The set of followed pull requests: starting and stopping a follow, the
// polling loop that reads due follows with bounded concurrency, and turning
// each read's news into chat notices. Up to four due follows run at once,
// while GitHubApi reserves transport slots and priority for interactive reads.
//
// Besides the timed sweep, a nudge asks for a follow to be read soon because
// something Aiden did or saw may have changed it: a push, a `gh` command, the
// person opening the follow, or the app coming back to the foreground or the
// network. Nudges are debounced and coalesced per follow, so a burst of them
// costs one read, and they never read a follow more often than its minimum
// interval or before a rate limit lifts.

import {
  MAX_PULL_REQUEST_FOLLOWS_PER_CHAT,
  type PullRequestFollowView,
} from "../../../renderer/shared/follow-through.js";
import {
  FOLLOW_POLL_SETTLED_MS,
  checksNeedingLogs,
  evaluateFollow,
  followKey,
  followMayAskForChanges,
  followMayProbe,
  followReadFailed,
  followStayedQuiet,
  followUnavailable,
  followUnchanged,
  followView,
  newFollowRecord,
  stopFollow,
  type FollowNotice,
  type PullRequestFollowRecord,
} from "./pull-request-follow.js";
import type { FollowReadResult, PullRequestFollowReader } from "./pull-request-follow-github.js";

/** Followed pull requests across every chat. */
export const MAX_PULL_REQUEST_FOLLOWS = 20;
/** Due follows polled side by side to bound background fan-out; GitHubApi reserves interactive slots. */
export const MAX_CONCURRENT_FOLLOW_POLLS = 4;
/** Ended follows each chat keeps showing. */
const MAX_ENDED_PER_CHAT = 3;
const TICK_MS = 30_000;
/** A nudge waits this long for more to arrive and for GitHub to catch up. */
export const FOLLOW_NUDGE_DEBOUNCE_MS = 5_000;
/** A stream of nudges still reads within this long of the first. */
export const FOLLOW_NUDGE_MAX_WAIT_MS = 30_000;
/** After Aiden's own push or comment, or the person opening the follow: no sooner than this after the last read. */
export const FOLLOW_NUDGE_ACTION_INTERVAL_MS = 30_000;
/**
 * After the app regains focus, wakes or comes back online: no sooner than
 * this after the last read, the settled sweep's own cadence, so switching
 * windows never reads a quiet pull request more often than the sweep did.
 */
export const FOLLOW_NUDGE_AMBIENT_INTERVAL_MS = FOLLOW_POLL_SETTLED_MS;

/** Why a follow should be read soon. `ambient` nudges come from focus, wake and network, not from a change Aiden made. */
export type FollowNudgeKind = "action" | "ambient";

interface PendingNudge {
  first: number;
  last: number;
  interval: number;
}

export interface FollowTimers {
  set(run: () => void, ms: number): unknown;
  clear(handle: unknown): void;
}

const systemTimers: FollowTimers = {
  set(run, ms) {
    const handle = setTimeout(run, ms);
    handle.unref?.();
    return handle;
  },
  clear(handle) {
    clearTimeout(handle as ReturnType<typeof setTimeout>);
  },
};

export interface PullRequestFollowsDeps {
  reader: Pick<PullRequestFollowReader, "read" | "jobLogTail">;
  post(chatId: string, notice: FollowNotice): void;
  persist(records: PullRequestFollowRecord[]): void;
  onChange?(chatId: string): void;
  /** Whether this chat's agent was mid-answer at `at`, so a comment then is its own. */
  chatWasAnswering(chatId: string, at: number): boolean;
  now(): number;
  log?(message: string, error?: unknown): void;
  /** One-shot timers for nudges; the system's by default. */
  timers?: FollowTimers;
}

export interface StartFollowInput {
  chatId: string;
  host: string;
  repository: string;
  number: number;
  url: string;
  title?: string;
  startedBy: "agent" | "person";
}

export class PullRequestFollows {
  private readonly records = new Map<string, PullRequestFollowRecord>();
  private timer: ReturnType<typeof setInterval> | undefined;
  private ticking: Promise<void> | undefined;
  private tickingActive = false;
  private kickRequested = false;
  private wakeTick: (() => void) | undefined;
  private started = false;
  private closed = false;
  private readonly pausedChats = new Set<string>();
  private readonly pollsInFlight = new Map<string, AbortController>();
  private readonly nudges = new Map<string, PendingNudge>();
  private nudgeTimer: { handle: unknown; at: number } | undefined;

  constructor(private readonly deps: PullRequestFollowsDeps) {}

  private get timers(): FollowTimers {
    return this.deps.timers ?? systemTimers;
  }

  private static id(chatId: string, key: string): string {
    return `${chatId}\u0000${key}`;
  }

  restore(records: readonly PullRequestFollowRecord[]): void {
    for (const record of records) {
      if (
        record?.version !== 1 ||
        typeof record.chatId !== "string" ||
        typeof record.repository !== "string"
      )
        continue;
      this.records.set(PullRequestFollows.id(record.chatId, followKey(record)), { ...record });
    }
    this.syncPollingTimer();
  }

  list(chatId: string): PullRequestFollowView[] {
    return [...this.records.values()]
      .filter((record) => record.chatId === chatId)
      .sort((left, right) => right.startedAt - left.startedAt)
      .map(followView);
  }

  all(): PullRequestFollowRecord[] {
    return [...this.records.values()].map((record) => ({ ...record }));
  }

  /** Start following, or keep following if this chat already does. Reads it right away. */
  follow(input: StartFollowInput): PullRequestFollowView {
    if (this.closed) throw new Error("Aiden is closing.");
    const key = followKey(input);
    const id = PullRequestFollows.id(input.chatId, key);
    const existing = this.records.get(id);
    if (existing?.state === "following") return followView(existing);
    const active = [...this.records.values()].filter((record) => record.state === "following");
    if (
      active.filter((record) => record.chatId === input.chatId).length >=
      MAX_PULL_REQUEST_FOLLOWS_PER_CHAT
    ) {
      throw new Error(
        `This chat already follows ${MAX_PULL_REQUEST_FOLLOWS_PER_CHAT} pull requests. Stop one first.`,
      );
    }
    if (active.length >= MAX_PULL_REQUEST_FOLLOWS) {
      throw new Error(
        `Aiden already follows ${MAX_PULL_REQUEST_FOLLOWS} pull requests. Stop one first.`,
      );
    }
    const record = newFollowRecord({ ...input, now: this.deps.now() });
    this.records.set(id, record);
    this.pruneEnded(input.chatId);
    this.changed(input.chatId);
    this.syncPollingTimer();
    this.kick();
    return followView(record);
  }

  stop(
    chatId: string,
    key: { host: string; repository: string; number: number },
    reason: "person" | "agent" | "access-changed",
  ): boolean {
    const id = PullRequestFollows.id(chatId, followKey(key));
    const record = this.records.get(id);
    if (!record || record.state !== "following") return false;
    this.pollsInFlight.get(id)?.abort();
    this.records.set(id, stopFollow(record, reason, this.deps.now()));
    this.nudges.delete(id);
    this.armNudgeTimer();
    this.syncPollingTimer();
    this.changed(chatId);
    return true;
  }

  /** Suspend polling across a workspace mutation without losing its saved follows. */
  pauseChats(chatIds: readonly string[]): () => void {
    for (const chatId of chatIds) this.pausedChats.add(chatId);
    for (const [id, controller] of this.pollsInFlight) {
      const current = this.records.get(id);
      if (current && this.pausedChats.has(current.chatId)) controller.abort();
    }
    return () => {
      for (const chatId of chatIds) this.pausedChats.delete(chatId);
      void this.kick();
    };
  }

  deleteChat(chatId: string): void {
    let removed = false;
    for (const [id, record] of this.records) {
      if (record.chatId === chatId) {
        this.pollsInFlight.get(id)?.abort();
        this.records.delete(id);
        this.nudges.delete(id);
        removed = true;
      }
    }
    if (!removed) return;
    this.armNudgeTimer();
    this.syncPollingTimer();
    this.changed(chatId);
  }

  private hasFollowing(): boolean {
    for (const record of this.records.values()) {
      if (record.state === "following") return true;
    }
    return false;
  }

  private syncPollingTimer(): void {
    if (this.started && !this.closed && this.hasFollowing()) {
      if (!this.timer) {
        this.timer = setInterval(() => this.kick(), TICK_MS);
        this.timer.unref?.();
      }
      return;
    }
    if (this.timer) {
      clearInterval(this.timer);
      this.timer = undefined;
    }
  }

  start(): void {
    if (this.closed) return;
    this.started = true;
    this.syncPollingTimer();
    if (this.hasFollowing()) {
      this.kick();
    }
  }

  shutdown(): void {
    this.closed = true;
    this.started = false;
    for (const controller of this.pollsInFlight.values()) controller.abort();
    this.wakeTick?.();
    this.syncPollingTimer();
    this.nudges.clear();
    this.armNudgeTimer();
  }

  /**
   * Read this chat's followed pull requests soon: all of them, or the ones
   * `which` picks. Returns how many were nudged.
   */
  nudge(
    chatId: string,
    kind: FollowNudgeKind,
    which: (
      follow: Pick<PullRequestFollowRecord, "host" | "repository" | "number">,
    ) => boolean = () => true,
  ): number {
    return this.nudgeWhere((record) => record.chatId === chatId && which(record), kind);
  }

  /** Read every followed pull request soon, e.g. when the app is back in front or online. */
  nudgeAll(kind: FollowNudgeKind): number {
    return this.nudgeWhere(() => true, kind);
  }

  private nudgeWhere(
    match: (record: PullRequestFollowRecord) => boolean,
    kind: FollowNudgeKind,
  ): number {
    if (this.closed) return 0;
    const now = this.deps.now();
    const interval =
      kind === "action" ? FOLLOW_NUDGE_ACTION_INTERVAL_MS : FOLLOW_NUDGE_AMBIENT_INTERVAL_MS;
    let count = 0;
    for (const [id, record] of this.records) {
      if (record.state !== "following" || !match(record)) continue;
      const pending = this.nudges.get(id);
      this.nudges.set(
        id,
        pending
          ? { first: pending.first, last: now, interval: Math.min(pending.interval, interval) }
          : { first: now, last: now, interval },
      );
      count += 1;
    }
    if (count) this.armNudgeTimer();
    return count;
  }

  /** When a nudge reads this follow: after its debounce, its minimum interval and any rate-limit hold. */
  private nudgeDueAt(record: PullRequestFollowRecord, nudge: PendingNudge): number {
    return Math.max(
      Math.min(nudge.last + FOLLOW_NUDGE_DEBOUNCE_MS, nudge.first + FOLLOW_NUDGE_MAX_WAIT_MS),
      (record.lastCheckedAt ?? Number.NEGATIVE_INFINITY) + nudge.interval,
      record.holdUntil ?? Number.NEGATIVE_INFINITY,
    );
  }

  /** When this follow is next due: its timed read, or a nudge, whichever is first. */
  private dueAt(id: string, record: PullRequestFollowRecord): number {
    const nudge = this.nudges.get(id);
    return nudge
      ? Math.min(record.nextCheckAt, this.nudgeDueAt(record, nudge))
      : record.nextCheckAt;
  }

  /** One timer for the soonest nudge; nudges for ended or forgotten follows are dropped. */
  private armNudgeTimer(): void {
    let soonest = Number.POSITIVE_INFINITY;
    if (!this.closed) {
      for (const [id, nudge] of this.nudges) {
        const record = this.records.get(id);
        if (record?.state !== "following") {
          this.nudges.delete(id);
          continue;
        }
        if (this.pausedChats.has(record.chatId)) continue;
        soonest = Math.min(soonest, this.nudgeDueAt(record, nudge));
      }
    }
    if (this.nudgeTimer && this.nudgeTimer.at === soonest) return;
    if (this.nudgeTimer) this.timers.clear(this.nudgeTimer.handle);
    this.nudgeTimer = undefined;
    if (!Number.isFinite(soonest)) return;
    const handle = this.timers.set(
      () => {
        if (this.nudgeTimer?.handle === handle) this.nudgeTimer = undefined;
        void this.kick();
      },
      Math.max(0, soonest - this.deps.now()),
    );
    this.nudgeTimer = { handle, at: soonest };
  }

  /** Read every follow that is due, up to `MAX_CONCURRENT_FOLLOW_POLLS` at once. */
  kick(): Promise<void> {
    if (this.closed) return Promise.resolve();
    if (this.tickingActive) {
      this.kickRequested = true;
      this.wakeTick?.();
      return this.ticking ?? Promise.resolve();
    }
    this.tickingActive = true;
    this.kickRequested = false;
    this.ticking = this.tick().finally(() => {
      this.tickingActive = false;
      this.ticking = undefined;
      this.wakeTick = undefined;
      this.armNudgeTimer();
    });
    return this.ticking;
  }

  private async tick(): Promise<void> {
    const active = new Set<Promise<void>>();
    for (;;) {
      this.kickRequested = false;
      if (!this.closed) {
        const now = this.deps.now();
        const available = MAX_CONCURRENT_FOLLOW_POLLS - this.pollsInFlight.size;
        if (available > 0) {
          const due = [...this.records.entries()]
            .filter(
              ([id, record]) =>
                !this.pollsInFlight.has(id) &&
                record.state === "following" &&
                !this.pausedChats.has(record.chatId) &&
                this.dueAt(id, record) <= now,
            )
            .sort(
              ([leftId, left], [rightId, right]) =>
                this.dueAt(leftId, left) - this.dueAt(rightId, right),
            )
            .slice(0, available);
          for (const [id, record] of due) {
            if (this.closed) break;
            const controller = new AbortController();
            this.pollsInFlight.set(id, controller);
            const task = this.runPoll(id, record, controller, now).finally(() => {
              active.delete(task);
            });
            active.add(task);
          }
        }
      }
      if (
        this.kickRequested &&
        !this.closed &&
        this.pollsInFlight.size < MAX_CONCURRENT_FOLLOW_POLLS
      ) {
        continue;
      }
      if (active.size === 0) return;
      const wake = new Promise<void>((resolve) => {
        this.wakeTick = resolve;
      });
      await Promise.race([...active, wake]);
      this.wakeTick = undefined;
    }
  }

  private async runPoll(
    id: string,
    record: PullRequestFollowRecord,
    controller: AbortController,
    startedAt: number,
  ): Promise<void> {
    // A nudge that arrives while this read runs is not served by it, and
    // neither is one still inside its debounce: a timed read that came due
    // first may be too early to see the change the nudge is about.
    const pending = this.nudges.get(id);
    const served = pending && this.nudgeDueAt(record, pending) <= startedAt ? pending : undefined;
    try {
      await this.poll(id, record, controller.signal);
      if (served && this.nudges.get(id) === served) this.nudges.delete(id);
    } catch (error) {
      if (served && this.nudges.get(id) === served) this.nudges.delete(id);
      if (controller.signal.aborted || this.closed) return;
      this.deps.log?.("A followed pull request could not be read.", error);
      const current = this.records.get(id);
      if (current === record) {
        this.records.set(
          id,
          followReadFailed(record, "Aiden could not read this pull request.", this.deps.now()),
        );
        this.changed(record.chatId);
      }
    } finally {
      if (this.pollsInFlight.get(id) === controller) {
        this.pollsInFlight.delete(id);
      }
      this.armNudgeTimer();
      this.syncPollingTimer();
    }
  }

  private async poll(
    id: string,
    record: PullRequestFollowRecord,
    signal: AbortSignal,
  ): Promise<void> {
    // While a check fails and a failure card may still be due, every read must
    // be a full one (the failure clock decides, not a change), so skip the
    // probe and its requests entirely. After the still-failing card, probe.
    const probe = followMayAskForChanges(record)
      ? {
          ...(record.etags ? { etags: record.etags } : {}),
          skipIfUnchanged: followMayProbe(record, this.deps.now()),
        }
      : undefined;
    const read: FollowReadResult = await this.deps.reader.read(record, signal, probe);
    // Stopped or deleted while the read was in flight.
    if (signal.aborted || this.records.get(id) !== record) return;
    if (read.kind === "unchanged") {
      // GitHub said nothing moved: no logs, no evaluation, no notices.
      this.records.set(
        id,
        followUnchanged(record, this.deps.now(), probe?.skipIfUnchanged === true),
      );
      this.changed(record.chatId);
      return;
    }
    if (read.kind === "gone") {
      this.records.set(id, followUnavailable(record, read.message, this.deps.now()));
      this.changed(record.chatId);
      return;
    }
    if (read.kind === "retry") {
      this.records.set(id, followReadFailed(record, read.message, this.deps.now(), read.retryAt));
      this.changed(record.chatId);
      return;
    }
    const observation = {
      ...read.observation,
      comments: read.observation.comments.map((comment) =>
        comment.byViewer && this.deps.chatWasAnswering(record.chatId, comment.createdAt)
          ? { ...comment, ownEcho: true }
          : comment,
      ),
    };
    const fetchedLogs = await Promise.all(
      checksNeedingLogs(record, observation).map(async (check) => {
        if (signal.aborted) return undefined;
        const tail = await this.deps.reader
          .jobLogTail(record, check, signal)
          .catch(() => undefined);
        return tail ? ([check.name, tail] as const) : undefined;
      }),
    );
    if (signal.aborted || this.records.get(id) !== record) return;
    const logs = new Map<string, string>();
    for (const entry of fetchedLogs) {
      if (entry) logs.set(entry[0], entry[1]);
    }
    const now = this.deps.now();
    const evaluation = evaluateFollow(record, observation, logs, now);
    // The probe said nothing moved and the full read agreed: still quiet.
    let next = (read.probedUnchanged ? followStayedQuiet(record, evaluation, now) : evaluation)
      .record;
    if (next.state === "following" && read.etags && Object.keys(read.etags).length) {
      next = { ...next, etags: read.etags, etagsAt: now };
    } else if (next.etags || next.etagsAt !== undefined) {
      next = { ...next };
      delete next.etags;
      delete next.etagsAt;
    }
    this.records.set(id, next);
    if (next.state === "ended") this.pruneEnded(record.chatId);
    this.changed(record.chatId);
    for (const notice of evaluation.notices) this.deps.post(record.chatId, notice);
  }

  private pruneEnded(chatId: string): void {
    const ended = [...this.records.entries()]
      .filter(([, record]) => record.chatId === chatId && record.state === "ended")
      .sort(([, left], [, right]) => (right.endedAt ?? 0) - (left.endedAt ?? 0));
    for (const [id] of ended.slice(MAX_ENDED_PER_CHAT)) this.records.delete(id);
  }

  private changed(chatId: string): void {
    this.deps.persist(this.all());
    this.deps.onChange?.(chatId);
  }
}
