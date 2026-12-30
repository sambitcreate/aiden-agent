import type {
  PeerFeedRow,
  PeerHostFeedMessage,
  PeerHostFeedSnapshot,
  PeerHostStatus,
  PeerRunState,
} from "../../shared/peer-host";
import type { QueryClient } from "@tanstack/react-query";
import { hostQueryKeys } from "./host-query-keys";

/**
 * Pure renderer mirror of main's per-host feed cache. Main broadcasts every
 * change once with the cache's epoch and sequence after applying it, so a
 * renderer snapshot plus later messages reproduces main's rows.
 */

/** Returned when a message cannot follow the snapshot; read a fresh snapshot instead. */
export const FEED_RESYNC = "resync" as const;

function upsert(rows: readonly PeerFeedRow[], row: PeerFeedRow): PeerFeedRow[] {
  const index = rows.findIndex((candidate) => candidate.id === row.id);
  if (index < 0) return [...rows, row];
  const next = [...rows];
  next[index] = row;
  return next;
}

function without(rows: readonly PeerFeedRow[], id: string): PeerFeedRow[] {
  return rows.filter((candidate) => candidate.id !== id);
}

/** Keeps main's insertion order: the newest state for a run moves to the end. */
function withRun(runs: readonly PeerRunState[], run: PeerRunState): PeerRunState[] {
  return [...runs.filter((candidate) => candidate.runId !== run.runId), run];
}

export function applyPeerHostFeedMessage(
  snapshot: PeerHostFeedSnapshot,
  message: PeerHostFeedMessage,
): PeerHostFeedSnapshot | typeof FEED_RESYNC {
  if (message.hostId !== snapshot.hostId) return snapshot;
  const { change } = message;
  if (change.type === "reset") {
    return {
      hostId: snapshot.hostId,
      epoch: message.epoch,
      sequence: message.sequence,
      stale: snapshot.stale,
      summaries: change.summaries,
      workspaces: change.workspaces,
      bots: change.bots,
      runs: change.runs,
    };
  }
  if (change.type === "stale") {
    return change.stale === snapshot.stale ? snapshot : { ...snapshot, stale: change.stale };
  }
  // A different epoch means a reset this snapshot never saw.
  if (message.epoch !== snapshot.epoch) return FEED_RESYNC;
  // Already reflected in a snapshot read after it was sent.
  if (message.sequence < snapshot.sequence) return snapshot;
  const next = { ...snapshot, sequence: message.sequence };
  switch (change.type) {
    case "chat.upsert":
      return { ...next, summaries: upsert(snapshot.summaries, change.row) };
    case "workspace.upsert":
      return { ...next, workspaces: upsert(snapshot.workspaces, change.row) };
    case "bot.upsert":
      return { ...next, bots: upsert(snapshot.bots, change.row) };
    case "chat.remove":
      // As main's cache does, a chat that leaves takes its run states with it.
      return {
        ...next,
        summaries: without(snapshot.summaries, change.id),
        runs: snapshot.runs.filter((run) => run.chatId !== change.id),
      };
    case "workspace.remove":
      return { ...next, workspaces: without(snapshot.workspaces, change.id) };
    case "bot.remove":
      return { ...next, bots: without(snapshot.bots, change.id) };
    case "run.state":
      return { ...next, runs: withRun(snapshot.runs, change.run) };
    default:
      return next;
  }
}

function indexRows(rows: readonly PeerFeedRow[]): Map<string, PeerFeedRow> {
  const byId = new Map<string, PeerFeedRow>();
  for (let i = 0; i < rows.length; i += 1) {
    const item = rows[i];
    byId.set(item.id, item);
  }
  return byId;
}

function indexRuns(runs: readonly PeerRunState[]): Map<string, PeerRunState> {
  const byId = new Map<string, PeerRunState>();
  for (let i = 0; i < runs.length; i += 1) {
    const item = runs[i];
    byId.set(item.runId, item);
  }
  return byId;
}

function indexRunIdsByChat(runs: Iterable<PeerRunState>): Map<string, Set<string>> {
  const byChat = new Map<string, Set<string>>();
  for (const run of runs) {
    let ids = byChat.get(run.chatId);
    if (!ids) {
      ids = new Set();
      byChat.set(run.chatId, ids);
    }
    ids.add(run.runId);
  }
  return byChat;
}

/**
 * Applies a multi-message batch using lazily constructed Maps so large hosts
 * materialize each modified array at most once per batch instead of once per
 * message. When `recoverOnReset` is true, a later `reset` clears an earlier
 * epoch mismatch in the same batch.
 */
function applyPeerHostFeedBatch(
  snapshot: PeerHostFeedSnapshot,
  messages: readonly PeerHostFeedMessage[],
  recoverOnReset: boolean,
): PeerHostFeedSnapshot | typeof FEED_RESYNC {
  if (messages.length === 0) return snapshot;
  if (messages.length === 1) return applyPeerHostFeedMessage(snapshot, messages[0]);

  let epoch = snapshot.epoch;
  let sequence = snapshot.sequence;
  let stale = snapshot.stale;
  let summaries = snapshot.summaries;
  let workspaces = snapshot.workspaces;
  let bots = snapshot.bots;
  let runs = snapshot.runs;

  let summariesMap: Map<string, PeerFeedRow> | null = null;
  let workspacesMap: Map<string, PeerFeedRow> | null = null;
  let botsMap: Map<string, PeerFeedRow> | null = null;
  let runsMap: Map<string, PeerRunState> | null = null;
  let runIdsByChat: Map<string, Set<string>> | null = null;

  let changed = false;
  let behind = false;

  for (let i = 0; i < messages.length; i += 1) {
    const message = messages[i];
    if (message.hostId !== snapshot.hostId) continue;
    const { change } = message;
    if (change.type === "reset") {
      epoch = message.epoch;
      sequence = message.sequence;
      summaries = change.summaries;
      workspaces = change.workspaces;
      bots = change.bots;
      runs = change.runs;
      summariesMap = null;
      workspacesMap = null;
      botsMap = null;
      runsMap = null;
      runIdsByChat = null;
      changed = true;
      behind = false;
      continue;
    }
    if (change.type === "stale") {
      if (change.stale !== stale) {
        stale = change.stale;
        changed = true;
      }
      continue;
    }
    if (message.epoch !== epoch) {
      if (!recoverOnReset) return FEED_RESYNC;
      behind = true;
      continue;
    }
    if (message.sequence < sequence) continue;
    sequence = message.sequence;
    changed = true;
    switch (change.type) {
      case "chat.upsert":
        summariesMap ??= indexRows(summaries);
        summariesMap.set(change.row.id, change.row);
        break;
      case "workspace.upsert":
        workspacesMap ??= indexRows(workspaces);
        workspacesMap.set(change.row.id, change.row);
        break;
      case "bot.upsert":
        botsMap ??= indexRows(bots);
        botsMap.set(change.row.id, change.row);
        break;
      case "chat.remove":
        summariesMap ??= indexRows(summaries);
        summariesMap.delete(change.id);
        if (runsMap ? runsMap.size > 0 : runs.length > 0) {
          runsMap ??= indexRuns(runs);
          runIdsByChat ??= indexRunIdsByChat(runsMap.values());
          const ids = runIdsByChat.get(change.id);
          if (ids) {
            for (const runId of ids) runsMap.delete(runId);
            runIdsByChat.delete(change.id);
          }
        }
        break;
      case "workspace.remove":
        workspacesMap ??= indexRows(workspaces);
        workspacesMap.delete(change.id);
        break;
      case "bot.remove":
        botsMap ??= indexRows(bots);
        botsMap.delete(change.id);
        break;
      case "run.state": {
        runsMap ??= indexRuns(runs);
        if (runIdsByChat) {
          const previous = runsMap.get(change.run.runId);
          if (previous && previous.chatId !== change.run.chatId) {
            const oldIds = runIdsByChat.get(previous.chatId);
            if (oldIds) {
              oldIds.delete(change.run.runId);
              if (oldIds.size === 0) runIdsByChat.delete(previous.chatId);
            }
          }
          let ids = runIdsByChat.get(change.run.chatId);
          if (!ids) {
            ids = new Set();
            runIdsByChat.set(change.run.chatId, ids);
          }
          ids.add(change.run.runId);
        }
        runsMap.delete(change.run.runId);
        runsMap.set(change.run.runId, change.run);
        break;
      }
      default:
        break;
    }
  }

  if (behind) return FEED_RESYNC;
  if (!changed) return snapshot;
  return {
    hostId: snapshot.hostId,
    epoch,
    sequence,
    stale,
    summaries: summariesMap ? [...summariesMap.values()] : summaries,
    workspaces: workspacesMap ? [...workspacesMap.values()] : workspaces,
    bots: botsMap ? [...botsMap.values()] : bots,
    runs: runsMap ? [...runsMap.values()] : runs,
  };
}

/** Applies messages that arrived while a snapshot read was in flight. */
export function replayPeerHostFeedMessages(
  snapshot: PeerHostFeedSnapshot,
  messages: readonly PeerHostFeedMessage[],
): PeerHostFeedSnapshot | typeof FEED_RESYNC {
  return applyPeerHostFeedBatch(snapshot, messages, false);
}

/** Messages held for one host before the batch gives up and reads a fresh snapshot instead. */
export const PEER_FEED_BATCH_MAX_MESSAGES = 512;

export interface PeerHostFeedBatchTarget {
  /** The host's rows as last applied, or nothing while no snapshot is loaded. */
  read(hostId: string): PeerHostFeedSnapshot | null | undefined;
  /** Replaces the host's rows; called at most once per host per flush. */
  write(hostId: string, snapshot: PeerHostFeedSnapshot): void;
  /** The host's rows cannot follow the batch; read a fresh snapshot. */
  resync(hostId: string): void;
}

export interface PeerHostFeedBatcher {
  push(message: PeerHostFeedMessage): void;
  /** Drops anything held and cancels the scheduled frame. */
  dispose(): void;
}

/**
 * Coalesces feed broadcasts so each host's rows change at most once per
 * frame, however many messages arrive in it: the sidebar re-organizes once
 * per frame rather than once per message. A host that sends more than
 * `PEER_FEED_BATCH_MAX_MESSAGES` before a frame comes (a hidden window gets
 * none) stops holding them and reads one fresh snapshot instead, so a hidden
 * window's memory stays bounded.
 */
export function createPeerHostFeedBatcher(
  schedule: (flush: () => void) => () => void,
  target: PeerHostFeedBatchTarget,
): PeerHostFeedBatcher {
  const held = new Map<string, PeerHostFeedMessage[] | typeof FEED_RESYNC>();
  let scheduled = false;
  let cancel: (() => void) | null = null;
  const unschedule = () => {
    scheduled = false;
    cancel?.();
    cancel = null;
  };

  const applyHost = (hostId: string, messages: PeerHostFeedMessage[] | typeof FEED_RESYNC) => {
    const current = target.read(hostId);
    // No snapshot yet: the read in flight replays what it missed.
    if (!current) return;
    if (messages === FEED_RESYNC) {
      target.resync(hostId);
      return;
    }
    const next = applyPeerHostFeedBatch(current, messages, true);
    if (next === FEED_RESYNC) target.resync(hostId);
    else if (next !== current) target.write(hostId, next);
  };

  const flush = () => {
    unschedule();
    const batch = [...held];
    held.clear();
    for (const [hostId, messages] of batch) applyHost(hostId, messages);
  };

  return {
    push(message) {
      const messages = held.get(message.hostId);
      if (messages === FEED_RESYNC) return;
      if (!messages) held.set(message.hostId, [message]);
      else if (messages.length >= PEER_FEED_BATCH_MAX_MESSAGES)
        held.set(message.hostId, FEED_RESYNC);
      else messages.push(message);
      if (scheduled) return;
      scheduled = true;
      const cancelFrame = schedule(flush);
      // A scheduler may flush at once; only a frame still pending can be cancelled.
      if (scheduled) cancel = cancelFrame;
    },
    dispose() {
      unschedule();
      held.clear();
    },
  };
}

/**
 * Keeps the newest status per host by generation, so statuses only move
 * forward. A full list (`complete`) also drops hosts it no longer names.
 */
export function mergePeerHostStatuses(
  current: readonly PeerHostStatus[] | undefined,
  incoming: readonly PeerHostStatus[],
  complete = false,
): PeerHostStatus[] {
  const known = new Map((current ?? []).map((status) => [status.hostId, status]));
  const byHost = complete ? new Map<string, PeerHostStatus>() : new Map(known);
  for (const status of incoming) {
    const previous = known.get(status.hostId);
    byHost.set(
      status.hostId,
      previous && previous.generation > status.generation ? previous : status,
    );
  }
  return [...byHost.values()];
}

export interface PeerHostStatusSync {
  /** Applies one host's status broadcast. */
  receive(status: PeerHostStatus): void;
  /** Query function for every host's status. */
  read(): Promise<PeerHostStatus[]>;
}

/**
 * Keeps the status query in step with per-host broadcasts. A broadcast names
 * one host, so until a complete read has landed it is held aside rather than
 * cached: a cached partial list would look fresh and skip the complete read.
 * Every read merges against the cache as it is when the reply lands, so a
 * newer broadcast received during the read is kept.
 */
export function createPeerHostStatusSync(
  queryClient: QueryClient,
  readAll: () => Promise<readonly PeerHostStatus[]>,
): PeerHostStatusSync {
  const key = hostQueryKeys.statuses();
  const cached = () => queryClient.getQueryData<PeerHostStatus[]>(key);
  let early: PeerHostStatus[] = [];
  return {
    receive(status) {
      if (cached() === undefined) {
        early.push(status);
        return;
      }
      queryClient.setQueryData<PeerHostStatus[]>(key, (current) =>
        mergePeerHostStatuses(current, [status]),
      );
    },
    async read() {
      const incoming = await readAll();
      const merged = mergePeerHostStatuses(mergePeerHostStatuses(cached(), incoming, true), early);
      early = [];
      return merged;
    },
  };
}
