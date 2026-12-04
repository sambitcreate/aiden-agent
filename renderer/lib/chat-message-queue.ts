import type { Attachment, ChatMessage } from "./types";
import type { GrabbedElementContextV1 } from "../shared/browser-element-grab";
import type { SkillInvocationV1 } from "../shared/slash-commands";
import { MAX_CHAT_MESSAGE_CONTENT_BYTES } from "../shared/chat-message-contract";
import {
  MAX_RUN_INPUT_TEXT,
  type ChatRunInputAdmissionResult,
  type ChatRunInputRejectionReason,
} from "../shared/chat-run-input";

export interface QueuedChatMessage {
  id: string;
  text: string;
  attachments: Attachment[];
  grabbedElements?: GrabbedElementContextV1[];
  skillInvocation?: SkillInvocationV1;
  /** inputSource is set only by Aiden Live's chat tools ("By voice"). */
  options?: {
    visualize?: boolean;
    inputSource?: import("../shared/chat-input-source").ChatInputSourceV1;
  };
}

interface QueueSnapshot {
  messages: readonly QueuedChatMessage[];
  paused: boolean;
  sendingId?: string;
  editingId?: string;
  /** Set while a chat-wide operation (manual compaction) must finish before delivery. */
  holdReason?: "compaction";
  /**
   * Set while this chat is a fork whose summary is pending or failed. Main
   * refuses its sends until the summary is ready or the user continues
   * without it, so queued follow-ups wait here in order.
   */
  forkSummaryHeld?: boolean;
}

/** The subset of a compaction result that decides whether held follow-ups may proceed. */
export type CompactionHoldOutcome = { compacted: true } | { compacted: false; reason: string };

/** Keeps a chat's queue in the module map only while a view watches it or it holds work. */
interface QueueRetention {
  observed(queue: ChatMessageQueue): void;
  /** No view watches the queue any more, or a change left an unwatched queue. */
  unobserved(queue: ChatMessageQueue): void;
}

const MAX_QUEUE_SERIALIZED_LENGTH = 32 * 1024 * 1024;

function serializedSize(message: QueuedChatMessage): number {
  return JSON.stringify(message).length;
}

/** Unsent, document-local drafts. Never write attachment contents to browser storage. */
export class ChatMessageQueue {
  private snapshot: QueueSnapshot = { messages: [], paused: false };
  private listeners = new Set<() => void>();
  /**
   * JSON length of each stored message, keyed by the stored object. Stored messages are
   * treated as immutable: every change goes through add/update, which re-measures. Callers
   * of getSnapshot/claim must not mutate the objects they receive.
   */
  private readonly sizes = new WeakMap<QueuedChatMessage, number>();
  private readonly retention: QueueRetention | undefined;
  constructor(retention?: QueueRetention) {
    this.retention = retention;
  }
  getSnapshot = (): QueueSnapshot => this.snapshot;
  get observed(): boolean {
    return this.listeners.size > 0;
  }
  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    this.retention?.observed(this);
    return () => {
      this.listeners.delete(listener);
      if (this.listeners.size === 0) this.retention?.unobserved(this);
    };
  };
  private publish(next: QueueSnapshot) {
    this.snapshot = next;
    for (const listener of this.listeners) listener();
    if (this.listeners.size === 0) this.retention?.unobserved(this);
  }
  private validate(message: QueuedChatMessage) {
    if (
      !message.text.trim() &&
      message.attachments.length === 0 &&
      !message.grabbedElements?.length
    ) {
      throw new Error("Add a message or an attachment before saving.");
    }
    if (new TextEncoder().encode(message.text).byteLength > MAX_CHAT_MESSAGE_CONTENT_BYTES) {
      throw new Error("Message text exceeds the 1 MB limit.");
    }
    const others = this.snapshot.messages.filter((item) => item.id !== message.id);
    if (others.length >= 20) throw new Error("The queue is full. Send or remove a message first.");
    // Bound retained inline attachment data across this chat, including base64 overhead:
    // the length of JSON.stringify([...others, message]), from per-message sizes
    // measured once, so base64 attachments already queued are not serialized again.
    let serializedLength = 2 + others.length + serializedSize(message);
    for (const item of others) serializedLength += this.storedSize(item);
    if (serializedLength > MAX_QUEUE_SERIALIZED_LENGTH) {
      throw new Error("The queue is full. Send or remove attachments before adding more.");
    }
  }
  /** Serialized length of a stored (never mutated) message, measured on first use. */
  private storedSize(message: QueuedChatMessage): number {
    let size = this.sizes.get(message);
    if (size === undefined) {
      size = serializedSize(message);
      this.sizes.set(message, size);
    }
    return size;
  }
  private store(message: QueuedChatMessage): QueuedChatMessage {
    this.sizes.set(message, serializedSize(message));
    return message;
  }
  add(message: QueuedChatMessage) {
    if (this.snapshot.messages.some((item) => item.id === message.id)) return;
    this.validate(message);
    this.publish({
      ...this.snapshot,
      messages: [...this.snapshot.messages, this.store(structuredClone(message))],
    });
  }
  edit(id: string): boolean {
    if (this.snapshot.sendingId || !this.snapshot.messages.some((item) => item.id === id))
      return false;
    this.publish({ ...this.snapshot, editingId: id });
    return true;
  }
  closeEditor() {
    this.publish({ ...this.snapshot, editingId: undefined });
  }
  update(message: QueuedChatMessage) {
    if (this.snapshot.editingId !== message.id || this.snapshot.sendingId) return;
    this.validate(message);
    // The person rewrote it, so it is no longer what Aiden Live sent: no "By voice".
    const edited = structuredClone(message);
    if (edited.options?.inputSource) {
      const { inputSource: _voice, ...options } = edited.options;
      if (Object.keys(options).length > 0) edited.options = options;
      else delete edited.options;
    }
    this.publish({
      ...this.snapshot,
      messages: this.snapshot.messages.map((item) =>
        item.id === message.id ? this.store(edited) : item,
      ),
      editingId: undefined,
    });
  }
  remove(id: string) {
    if (this.snapshot.sendingId === id) return;
    this.publish({
      ...this.snapshot,
      messages: this.snapshot.messages.filter((item) => item.id !== id),
      editingId: this.snapshot.editingId === id ? undefined : this.snapshot.editingId,
    });
  }
  move(id: string, to: number) {
    if (this.snapshot.sendingId) return;
    const messages = [...this.snapshot.messages];
    const from = messages.findIndex((item) => item.id === id);
    if (from < 0 || to < 0 || to >= messages.length) return;
    const [message] = messages.splice(from, 1);
    messages.splice(to, 0, message);
    this.publish({ ...this.snapshot, messages });
  }
  pause() {
    this.publish({ ...this.snapshot, paused: true });
  }
  resume() {
    this.publish({ ...this.snapshot, paused: false });
  }
  discard() {
    this.publish({
      messages: [],
      paused: true,
      holdReason: this.snapshot.holdReason,
      forkSummaryHeld: this.snapshot.forkSummaryHeld,
    });
  }
  /** Follow the fork's summary state; releasing lets the queue continue in order. */
  holdForForkSummary(held: boolean) {
    if (Boolean(this.snapshot.forkSummaryHeld) === held) return;
    this.publish({ ...this.snapshot, forkSummaryHeld: held || undefined });
  }
  /** Accept follow-ups while compaction runs, but deliver none until it settles. */
  holdForCompaction() {
    this.publish({ ...this.snapshot, holdReason: "compaction" });
  }
  /**
   * Release the compaction hold. A finished (or unnecessary) compaction lets
   * the queue continue in order; anything else keeps every queued message and
   * pauses delivery so the user decides whether to send into the old context.
   * Returns true when queued messages were paused by this release.
   */
  releaseCompactionHold(outcome: CompactionHoldOutcome | undefined): boolean {
    if (this.snapshot.holdReason !== "compaction") return false;
    const proceed =
      outcome !== undefined &&
      (outcome.compacted ||
        outcome.reason === "already_compact" ||
        // Compaction never started because another turn owns the chat; the
        // queue already waits for that turn through its normal gates.
        outcome.reason === "busy");
    const pause = !proceed && this.snapshot.messages.length > 0;
    this.publish({
      ...this.snapshot,
      holdReason: undefined,
      paused: pause || this.snapshot.paused,
    });
    return pause;
  }
  claim(): QueuedChatMessage | undefined {
    if (
      this.snapshot.paused ||
      this.snapshot.holdReason ||
      this.snapshot.forkSummaryHeld ||
      this.snapshot.sendingId ||
      this.snapshot.editingId
    )
      return;
    const message = this.snapshot.messages[0];
    if (!message) return;
    this.publish({ ...this.snapshot, sendingId: message.id });
    return message;
  }
  /**
   * Claim one specific message for an explicit user action (Steer). Unlike
   * `claim()`, a paused or compaction-held queue does not block it, because
   * the user chose this message; an open edit or another in-flight send does.
   */
  claimById(id: string): QueuedChatMessage | undefined {
    if (this.snapshot.sendingId || this.snapshot.editingId === id) return;
    const message = this.snapshot.messages.find((item) => item.id === id);
    if (!message) return;
    this.publish({ ...this.snapshot, sendingId: message.id });
    return message;
  }
  settle(id: string, outcome: "sent" | "failed" | "deferred") {
    if (this.snapshot.sendingId !== id) return;
    this.publish({
      ...this.snapshot,
      sendingId: undefined,
      messages:
        outcome === "sent"
          ? this.snapshot.messages.filter((item) => item.id !== id)
          : this.snapshot.messages,
      paused: outcome === "failed" || this.snapshot.paused,
    });
  }
}

/** Nothing queued, held, paused or in flight: a fresh queue would be identical. */
function holdsNothing(snapshot: QueueSnapshot): boolean {
  return (
    snapshot.messages.length === 0 &&
    !snapshot.paused &&
    !snapshot.sendingId &&
    !snapshot.editingId &&
    !snapshot.holdReason &&
    !snapshot.forkSummaryHeld
  );
}

const queues = new Map<string, ChatMessageQueue>();
export function chatMessageQueue(chatId: string): ChatMessageQueue {
  let queue = queues.get(chatId);
  if (!queue) {
    queue = new ChatMessageQueue({
      observed: (subscribed) => {
        if (!queues.has(chatId)) queues.set(chatId, subscribed);
      },
      // Every visited chat would otherwise leave a record behind. Wait a task
      // so an immediate resubscribe (a remount) keeps the same queue.
      // A mutation on an unwatched queue reruns the check, so a send that
      // settles after its view left does not strand an empty queue.
      unobserved: (released) => {
        if (!holdsNothing(released.getSnapshot())) return;
        setTimeout(() => {
          if (
            queues.get(chatId) === released &&
            !released.observed &&
            holdsNothing(released.getSnapshot())
          ) {
            queues.delete(chatId);
          }
        }, 0);
      },
    });
    queues.set(chatId, queue);
  }
  return queue;
}

export function discardChatMessageQueue(chatId: string) {
  queues.get(chatId)?.discard();
  queues.delete(chatId);
}

/** Claim synchronously, then recheck route/readiness after main's persistence barrier. */
export async function deliverQueuedMessage(input: {
  queue: ChatMessageQueue;
  isCurrent: () => boolean;
  waitUntilIdle: () => Promise<boolean>;
  send: (message: QueuedChatMessage) => Promise<void>;
  isUnknownAppend: (error: unknown) => boolean;
  onError: (error: unknown) => void;
}) {
  const message = input.queue.claim();
  if (!message) return;
  try {
    const idle = await input.waitUntilIdle();
    if (
      !input.isCurrent() ||
      input.queue.getSnapshot().paused ||
      input.queue.getSnapshot().holdReason ||
      input.queue.getSnapshot().forkSummaryHeld ||
      input.queue.getSnapshot().sendingId !== message.id
    ) {
      input.queue.settle(message.id, "deferred");
      return;
    }
    if (!idle)
      throw new Error("The previous response is still saving. Resume the queue to try again.");
    await input.send(message);
    input.queue.settle(message.id, "sent");
  } catch (error) {
    // An uncertain append may already be durable: never offer it for replay.
    if (input.isUnknownAppend(error)) {
      input.queue.pause();
      input.queue.settle(message.id, "sent");
    } else {
      input.queue.settle(message.id, "failed");
    }
    input.onError(error);
  }
}

/** Steering carries plain text only; attachments, grabbed elements, skills and visualize need a full turn. */
export function canSteerQueuedMessage(message: QueuedChatMessage): boolean {
  return (
    message.text.trim().length > 0 &&
    message.text.length <= MAX_RUN_INPUT_TEXT &&
    message.attachments.length === 0 &&
    !message.grabbedElements?.length &&
    !message.skillInvocation &&
    !message.options?.visualize
  );
}

/** Pauses between admission attempts while a run is still starting (about 8.5 s in all). */
export const RUN_INPUT_START_RETRY_MS: readonly number[] = [
  50, 100, 200, 400, 750, 1_000, 1_000, 1_000, 1_000, 1_000, 1_000, 1_000,
];

/**
 * Admits run input, waiting out the start of a run this window owns. Stop and
 * the Steer pill are live as soon as a send begins, but Pi takes input only
 * once its first turn has started; until then main answers `run_not_active`.
 * While the run is still this window's live run that answer means "not yet",
 * so admission is tried again. A run that ended, was stopped, or never starts
 * within the bound gets the rejection as before. Nothing is written to the
 * transcript by a rejected attempt, so retrying cannot duplicate guidance.
 */
export async function admitRunInputOnceStarted(input: {
  admit: () => Promise<ChatRunInputAdmissionResult>;
  /** The run is still this window's own, unsettled and not being stopped. */
  live: () => boolean;
  delay?: (ms: number) => Promise<void>;
  retryMs?: readonly number[];
}): Promise<ChatRunInputAdmissionResult> {
  const delay =
    input.delay ?? ((ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms)));
  const retryMs = input.retryMs ?? RUN_INPUT_START_RETRY_MS;
  for (let attempt = 0; ; attempt += 1) {
    const receipt = await input.admit();
    if (!unsavedRunNotActive(receipt) || attempt >= retryMs.length || !input.live()) return receipt;
    await delay(retryMs[attempt]!);
    if (!input.live()) return receipt;
  }
}

/** User-facing copy for a steer that main did not write to the transcript. */
export function steerRejectionMessage(reason: ChatRunInputRejectionReason | undefined): string {
  switch (reason) {
    case "cancelled":
      return "Aiden is stopping this response, so it can't take guidance.";
    case "capacity":
      return "This response already has the maximum pending guidance. Queue it instead.";
    case "invalid":
      return "Steer accepts plain text only.";
    default:
      return "The current response has ended. Send your message normally.";
  }
}

/**
 * User-facing copy for run input main saved to the transcript but the run
 * never took (it ended, was stopped, or was full). iOS and Android show the
 * same receipts for the same Remote outcomes, so keep the three in step.
 */
export function committedRunInputNotice(reason: ChatRunInputRejectionReason | undefined): string {
  switch (reason) {
    case "cancelled":
      return "Saved to the chat — the run was cancelled before it could use it";
    case "capacity":
      return "Saved to the chat — the run queue was full";
    case "invalid":
      // A UserPromptSubmit hook refused it; the chat shows the hook's reason.
      return "Saved to the chat — it wasn't sent to the run";
    default:
      return "Saved to the chat — the run ended before it could use it";
  }
}

export type SteerQueuedMessageOutcome =
  /** Pi accepted the guidance; the transcript already shows it. */
  | { kind: "admitted" }
  /** Saved as conversation history, but the run ended before Pi accepted it. */
  | { kind: "committed"; reason?: ChatRunInputRejectionReason }
  /** Nothing was written; the message stays queued. */
  | { kind: "rejected"; reason?: ChatRunInputRejectionReason }
  /** The outcome is unknown; the message stays queued and the queue pauses. */
  | { kind: "unknown"; error: unknown }
  /** The message cannot be steered, or the queue is busy with it. */
  | { kind: "unavailable" };

/**
 * Send one queued message into the active run through main's run-input
 * admission. A committed receipt always removes the row, because main already
 * holds the message as history. An uncommitted rejection keeps it queued for
 * the normal follow-up path. An unknown outcome keeps it but pauses the queue,
 * so it is never auto-sent as a possible duplicate turn. When `stopping` says
 * the person pressed Stop while admission waited, an uncommitted rejection is
 * reported as `cancelled`, as for a composer draft.
 */
export async function steerQueuedMessage(input: {
  queue: ChatMessageQueue;
  id: string;
  admit: (text: string) => Promise<ChatRunInputAdmissionResult>;
  stopping?: () => boolean;
}): Promise<SteerQueuedMessageOutcome> {
  const candidate = input.queue.getSnapshot().messages.find((item) => item.id === input.id);
  if (!candidate || !canSteerQueuedMessage(candidate)) return { kind: "unavailable" };
  const message = input.queue.claimById(input.id);
  if (!message) return { kind: "unavailable" };
  let receipt: ChatRunInputAdmissionResult;
  try {
    receipt = await input.admit(message.text);
  } catch (error) {
    input.queue.settle(message.id, "failed");
    return { kind: "unknown", error };
  }
  if (receipt.committed) {
    input.queue.settle(message.id, "sent");
    return receipt.admitted ? { kind: "admitted" } : { kind: "committed", reason: receipt.reason };
  }
  input.queue.settle(message.id, "deferred");
  return { kind: "rejected", reason: input.stopping?.() ? "cancelled" : receipt.reason };
}

/** An uncommitted `run_not_active`: the run is not taking input (not started yet, or past its end) and nothing was saved. */
function unsavedRunNotActive(receipt: ChatRunInputAdmissionResult): boolean {
  return !receipt.admitted && !receipt.committed && receipt.reason === "run_not_active";
}

export type SteerDraftOutcome =
  /** Pi accepted the guidance; the transcript already shows it. */
  | { kind: "admitted" }
  /** Saved as conversation history, but the run ended before Pi accepted it. */
  | { kind: "committed"; reason?: ChatRunInputRejectionReason }
  /**
   * The run ended before it could take the guidance and nothing was saved,
   * so the message joined the queue and sends as the next turn (unless the
   * queue is paused).
   */
  | { kind: "queued"; paused: boolean }
  /** Nothing was written or queued; the draft stays in the composer. */
  | { kind: "rejected"; reason?: ChatRunInputRejectionReason }
  /** The outcome is unknown; the draft stays so the person can check first. */
  | { kind: "unknown"; error: unknown };

/**
 * Steer a composer draft into the current run, falling back to the queue when
 * the run has already ended. After `agent_end` a run can stay open briefly
 * (Stop hooks, checkpoint recovery, saving) while Steer is still offered; a
 * steer there is refused as `run_not_active` without being saved, so it is
 * queued and sent as a new turn once the run settles. A run the person is
 * stopping never auto-sends: the draft is kept. A committed receipt is never
 * queued, because main already holds the message as history.
 */
export async function steerDraftOrQueue(input: {
  queue: ChatMessageQueue;
  /** A text-only message; its id becomes the queued row's id. */
  message: QueuedChatMessage;
  /** The run to steer, or undefined when it has already ended. */
  streamId: string | undefined;
  /** The person pressed Stop on this run (checked before and after admission). */
  stopping: () => boolean;
  admit: (streamId: string, text: string) => Promise<ChatRunInputAdmissionResult>;
}): Promise<SteerDraftOutcome> {
  if (input.stopping()) return { kind: "rejected", reason: "cancelled" };
  const queueLate = (): SteerDraftOutcome => {
    input.queue.add(input.message);
    return { kind: "queued", paused: input.queue.getSnapshot().paused };
  };
  if (!input.streamId) return queueLate();
  let receipt: ChatRunInputAdmissionResult;
  try {
    receipt = await input.admit(input.streamId, input.message.text);
  } catch (error) {
    return { kind: "unknown", error };
  }
  if (receipt.committed) {
    return receipt.admitted ? { kind: "admitted" } : { kind: "committed", reason: receipt.reason };
  }
  if (unsavedRunNotActive(receipt) && !input.stopping()) return queueLate();
  return { kind: "rejected", reason: input.stopping() ? "cancelled" : receipt.reason };
}

/**
 * Copy for a queued row whose Steer missed the run. An unsaved
 * `run_not_active` leaves the row queued and the queue running, so it sends
 * as the next turn once the run settles; a paused queue waits for Resume.
 */
export function lateSteerQueuedNotice(paused: boolean): string {
  return paused
    ? "The response ended before it could take the guidance. The message stays queued; resume the queue to send it."
    : "The response ended before it could take the guidance. It will send as your next message.";
}

/**
 * Show run input main already committed in the open chat right away, instead
 * of waiting for the running response to finish and reload the transcript.
 * Keyed by the committed message id, so a later reload never duplicates it.
 */
export function withCommittedRunInput<T extends { messages: ChatMessage[] }>(
  chat: T,
  committed: {
    messageId: string;
    text: string;
    createdAt: number;
    inputSource?: ChatMessage["inputSource"];
  },
): T {
  if (chat.messages.some((message) => message.id === committed.messageId)) return chat;
  return {
    ...chat,
    messages: [
      ...chat.messages,
      {
        id: committed.messageId,
        role: "user",
        content: committed.text,
        createdAt: committed.createdAt,
        ...(committed.inputSource ? { inputSource: committed.inputSource } : {}),
      },
    ],
  };
}
