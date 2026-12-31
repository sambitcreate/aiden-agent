import type { FrameScheduler } from "./frame-scheduler";
import { isGenerationTimelineCompacting } from "../live-turn-store";
import type { HostChatAdapter, HostChatError, HostChatStatus } from "./host-chat-adapter";
import {
  emptyRemoteTranscript,
  mergeNewestWindow,
  mergeOlderWindow,
  type RemoteTranscript,
} from "./remote-chat-mapper";
import {
  applyRemoteRunEvent,
  applyRemoteRunStreamState,
  applyRemoteRunSubscription,
  handOffRemoteRun,
  initialRemoteRunView,
  type RemoteRunStep,
  type RemoteRunView,
} from "./remote-stream-translator";

/**
 * One open remote chat: its paged transcript, the live run translated from
 * the host's stream, and the host's availability. Framework-free; the view
 * reads it through `useSyncExternalStore`.
 *
 * Window reads are serialized. Live frames apply immediately, including while
 * the host is still returning a refreshed page.
 *
 * With a `frame` scheduler, run-stream updates notify the view once per
 * frame however many tokens arrive in it; any other change notifies at once
 * and carries the pending run with it.
 */

export interface RemoteChatSnapshot {
  hostId: string;
  chatId: string;
  status: HostChatStatus;
  transcript: RemoteTranscript;
  /** A window was applied (or seeded from the last-known cache). */
  loaded: boolean;
  /** The newest window is being read. */
  loading: boolean;
  loadingOlder: boolean;
  /** The host is not connected: the transcript is last-known and read-only. */
  stale: boolean;
  /** The last read failure, for display; cleared by the next successful read. */
  error: string | null;
  run: RemoteRunView;
}

/** Where the last-known transcript survives the view (the host query cache). */
export interface RemoteTranscriptCache {
  read(): RemoteTranscript | undefined;
  write(transcript: RemoteTranscript): void;
}

export interface RemoteChatSessionOptions {
  adapter: HostChatAdapter;
  chatId: string;
  cache?: RemoteTranscriptCache;
  /** Batches run-stream notifications per frame; without it every update notifies at once. */
  frame?: FrameScheduler;
}

function isRevisionConflict(error: HostChatError): boolean {
  return error.remoteCode === "revision_conflict" || error.status === 409;
}

function isCommittedRemoteRunEquivalent(a: RemoteRunView, b: RemoteRunView): boolean {
  if (a === b) return true;
  return (
    a.runId === b.runId &&
    a.chatId === b.chatId &&
    a.status === b.status &&
    a.ended === b.ended &&
    a.handedOff === b.handedOff &&
    a.doneMessageId === b.doneMessageId &&
    a.incomplete === b.incomplete &&
    a.reasoningIncomplete === b.reasoningIncomplete &&
    a.text.length > 0 === b.text.length > 0 &&
    a.reasoning.length > 0 === b.reasoning.length > 0 &&
    a.errorMessage === b.errorMessage &&
    a.approvals === b.approvals &&
    a.questions === b.questions &&
    (a.timeline !== null) === (b.timeline !== null) &&
    isGenerationTimelineCompacting(a.timeline) === isGenerationTimelineCompacting(b.timeline)
  );
}

function isCommittedRemoteSnapshotEquivalent(
  a: RemoteChatSnapshot,
  b: RemoteChatSnapshot,
): boolean {
  if (a === b) return true;
  return (
    a.hostId === b.hostId &&
    a.chatId === b.chatId &&
    a.status === b.status &&
    a.transcript === b.transcript &&
    a.loaded === b.loaded &&
    a.loading === b.loading &&
    a.loadingOlder === b.loadingOlder &&
    a.stale === b.stale &&
    a.error === b.error &&
    isCommittedRemoteRunEquivalent(a.run, b.run)
  );
}

export class RemoteChatSession {
  private readonly adapter: HostChatAdapter;
  private readonly chatId: string;
  private readonly cache: RemoteTranscriptCache | undefined;
  private snapshot: RemoteChatSnapshot;
  private committedSnapshot: RemoteChatSnapshot;
  private lastNotifiedRun: RemoteRunView;
  private readonly listeners = new Set<() => void>();
  private readonly committedListeners = new Set<() => void>();
  private readonly runListeners = new Set<() => void>();
  private queue: Promise<void> = Promise.resolve();
  private disposed = false;
  private started = false;
  private refreshQueued = false;
  private lastMarked: string | null = null;
  private readonly cleanups: (() => void)[] = [];
  private readonly frame: FrameScheduler | undefined;
  private framePending = false;
  private cancelFrame: (() => void) | null = null;

  constructor({ adapter, chatId, cache, frame }: RemoteChatSessionOptions) {
    this.adapter = adapter;
    this.chatId = chatId;
    this.cache = cache;
    this.frame = frame;
    const cached = cache?.read();
    const status = adapter.status();
    this.snapshot = {
      hostId: adapter.hostId,
      chatId,
      status,
      transcript: cached && cached.chatId === chatId ? cached : emptyRemoteTranscript(chatId),
      loaded: Boolean(cached && cached.chatId === chatId),
      loading: false,
      loadingOlder: false,
      stale: status.availability !== "online",
      error: null,
      run: initialRemoteRunView(null, chatId),
    };
    this.committedSnapshot = this.snapshot;
    this.lastNotifiedRun = this.snapshot.run;
  }

  readonly subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  readonly getSnapshot = (): RemoteChatSnapshot => this.snapshot;

  /**
   * Subscribes to committed chat changes (transcript, host status, run phase,
   * approvals, questions, errors, and timeline compaction), ignoring repeated
   * non-empty `run.text` and `run.reasoning` deltas.
   */
  readonly subscribeCommitted = (listener: () => void): (() => void) => {
    this.committedListeners.add(listener);
    return () => this.committedListeners.delete(listener);
  };

  readonly getCommittedSnapshot = (): RemoteChatSnapshot => this.committedSnapshot;

  /** Subscribes to live `RemoteRunView` updates for leaf streaming rows. */
  readonly subscribeRun = (listener: () => void): (() => void) => {
    this.runListeners.add(listener);
    return () => this.runListeners.delete(listener);
  };

  readonly getRunSnapshot = (): RemoteRunView => this.snapshot.run;

  /** Starts the saved window read and live observation independently. Idempotent. */
  start(): void {
    if (this.started || this.disposed) return;
    this.started = true;
    this.cleanups.push(this.adapter.onStatus((status) => this.acceptStatus(status)));
    this.cleanups.push(
      this.adapter.onChatChanged((chatId) => {
        // Reread rather than adopt a revision: the window's revision must match the messages shown.
        if (chatId === this.chatId) this.requestRefresh();
      }),
    );
    this.requestRefresh();
    if (this.adapter.capabilities().has("observe")) {
      this.cleanups.push(
        this.adapter.observe(this.chatId, {
          onSubscription: (subscription) =>
            this.applyRun((run) => applyRemoteRunSubscription(run, subscription)),
          onEvent: (event) => this.applyRun((run) => applyRemoteRunEvent(run, event)),
          onState: (state) => this.applyRun((run) => applyRemoteRunStreamState(run, state)),
          onError: (error) => this.update({ error: error.message }),
        }),
      );
    }
  }

  /** Reads the page before the oldest loaded message. */
  loadOlder(): Promise<void> {
    return this.enqueue(async () => {
      const first = this.snapshot.transcript.messages[0];
      if (!first || !this.snapshot.transcript.hasOlder || this.snapshot.loadingOlder) return;
      this.update({ loadingOlder: true });
      const result = await this.adapter.getMessagesWindow(this.chatId, { before: first.id });
      if (this.disposed) return;
      this.update({ loadingOlder: false });
      if (result.ok) {
        this.setTranscript(mergeOlderWindow(this.snapshot.transcript, result.value));
        return;
      }
      if (result.error.code === "fenced") return;
      if (isRevisionConflict(result.error)) {
        // The anchor left the host's chat; start again from the newest window.
        this.setTranscript(emptyRemoteTranscript(this.chatId));
        await this.refreshNewest();
        return;
      }
      this.update({ error: result.error.message });
    });
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.unscheduleFrame();
    for (const cleanup of this.cleanups.splice(0)) cleanup();
    this.listeners.clear();
    this.committedListeners.clear();
    this.runListeners.clear();
  }

  /** Resolves once everything queued so far has run (tests and callers awaiting a load). */
  idle(): Promise<void> {
    return this.queue;
  }

  private enqueue(task: () => Promise<void> | void): Promise<void> {
    this.queue = this.queue
      .then(() => (this.disposed ? undefined : task()))
      .catch((error: unknown) => {
        if (!this.disposed)
          this.update({
            error: error instanceof Error ? error.message : "The request to that computer failed.",
          });
      });
    return this.queue;
  }

  private requestRefresh(): void {
    if (this.disposed || this.refreshQueued) return;
    this.refreshQueued = true;
    void this.enqueue(async () => {
      await this.adapter.ready();
      this.refreshQueued = false;
      if (this.disposed) return;
      const status = this.adapter.status();
      this.update({ status, stale: status.availability !== "online" });
      await this.refreshNewest();
    });
  }

  private applyRun(step: (run: RemoteRunView) => RemoteRunStep): void {
    if (this.disposed) return;
    const next = step(this.snapshot.run);
    if (next.view !== this.snapshot.run) this.update({ run: next.view }, "frame");
    if (next.refetch) this.requestRefresh();
  }

  private acceptStatus(status: HostChatStatus): void {
    if (this.disposed) return;
    const previous = this.snapshot.status;
    this.update({ status, stale: status.availability !== "online" });
    // A reconnect may have missed turns: reread the newest window. The first
    // known status is not a reconnect; `start` reads the window after it.
    if (
      previous.generation >= 0 &&
      previous.availability !== "online" &&
      status.availability === "online"
    )
      this.requestRefresh();
  }

  private async refreshNewest(): Promise<void> {
    if (!this.adapter.capabilities().has("messagesWindow")) {
      this.update({ error: "That computer does not share chat transcripts with this one." });
      return;
    }
    const atRequest = this.snapshot.run;
    this.update({ loading: true });
    const result = await this.adapter.getMessagesWindow(this.chatId);
    if (this.disposed) return;
    this.update({ loading: false });
    if (!result.ok) {
      // A fenced read is redone when the host settles into its new connection.
      if (result.error.code !== "fenced") this.update({ error: result.error.message });
      return;
    }
    this.setTranscript(mergeNewestWindow(this.snapshot.transcript, result.value));
    // Only a read started after settlement can own the completed reply.
    const current = this.snapshot.run;
    if (current.runId === atRequest.runId && current.status === atRequest.status) {
      const run = handOffRemoteRun(current);
      if (run !== current) this.update({ run });
    }
    this.markNewestRead();
  }

  private setTranscript(transcript: RemoteTranscript): void {
    this.update({ transcript, loaded: true, error: null });
    this.cache?.write(transcript);
  }

  private markNewestRead(): void {
    const { messages } = this.snapshot.transcript;
    const newest = messages[messages.length - 1];
    if (
      !newest ||
      newest.id === this.lastMarked ||
      this.snapshot.status.availability !== "online" ||
      !this.adapter.capabilities().has("markRead")
    )
      return;
    this.lastMarked = newest.id;
    // Best effort: the host's unread marker is a convenience and the next read retries.
    void this.adapter.markRead(this.chatId, newest.id).then((result) => {
      if (!result.ok && this.lastMarked === newest.id) this.lastMarked = null;
    });
  }

  private update(patch: Partial<RemoteChatSnapshot>, timing: "now" | "frame" = "now"): void {
    if (this.disposed) return;
    this.snapshot = { ...this.snapshot, ...patch };
    if (timing === "frame" && this.frame) {
      if (this.framePending) return;
      this.framePending = true;
      const cancel = this.frame(() => {
        this.framePending = false;
        this.cancelFrame = null;
        this.notify();
      });
      // A scheduler may flush at once; only a frame still pending can be cancelled.
      if (this.framePending) this.cancelFrame = cancel;
      return;
    }
    // This notification shows the pending run too.
    this.unscheduleFrame();
    this.notify();
  }

  private unscheduleFrame(): void {
    this.framePending = false;
    this.cancelFrame?.();
    this.cancelFrame = null;
  }

  private notify(): void {
    if (this.disposed) return;
    const committedChanged = !isCommittedRemoteSnapshotEquivalent(
      this.committedSnapshot,
      this.snapshot,
    );
    if (committedChanged) {
      this.committedSnapshot = this.snapshot;
      for (const listener of [...this.committedListeners]) listener();
    }
    if (this.lastNotifiedRun !== this.snapshot.run) {
      this.lastNotifiedRun = this.snapshot.run;
      for (const listener of [...this.runListeners]) listener();
    }
    for (const listener of [...this.listeners]) listener();
  }
}
