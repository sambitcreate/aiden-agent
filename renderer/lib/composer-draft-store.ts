import type { Attachment } from "./types";
import type { GrabbedElementContextV1 } from "../shared/browser-element-grab";
import type { ChatInputSourceV1 } from "../shared/chat-input-source";
import type { ReviewCommentContext } from "./review-comment-context";
import type { SelectedSkillInvocation } from "./slash-command-core";
import type { TextQuote } from "./text-quote";

/** Device-local text drafts. Attachment bytes stay in the attachment picker. */
interface StoredComposerDraft {
  version: 1;
  text: string;
  unresolvedText?: string;
}

const prefix = "aiden:composer-draft:";

function key(chatId: string): string {
  return `${prefix}${chatId}`;
}

function readStored(chatId: string): StoredComposerDraft {
  try {
    const value = JSON.parse(
      localStorage.getItem(key(chatId)) ?? "null",
    ) as Partial<StoredComposerDraft> | null;
    if (
      value?.version === 1 &&
      typeof value.text === "string" &&
      (value.unresolvedText === undefined || typeof value.unresolvedText === "string")
    ) {
      return { version: 1, text: value.text, unresolvedText: value.unresolvedText };
    }
  } catch {
    /* Corrupt or unavailable storage is treated as an empty draft. */
  }
  return { version: 1, text: "" };
}

function requestStorageFlush(): void {
  if (typeof window === "undefined") return;
  void window.aidenAPI?.storage?.flush?.().catch(() => undefined);
}

function writeStored(chatId: string, record: StoredComposerDraft): boolean {
  try {
    if (!record.text && !record.unresolvedText) localStorage.removeItem(key(chatId));
    else localStorage.setItem(key(chatId), JSON.stringify(record));
    return true;
  } catch {
    /* Sending remains available when browser storage is unavailable. */
    return false;
  }
}

/**
 * Typing changes the draft on every keystroke. Those edits wait here until the
 * user pauses for COMPOSER_DRAFT_WRITE_DELAY_MS (or at most
 * COMPOSER_DRAFT_WRITE_MAX_WAIT_MS during sustained typing), and flush
 * immediately on blur, pagehide, beforeunload, a chat switch, or any other
 * draft write.
 */
export const COMPOSER_DRAFT_WRITE_DELAY_MS = 400;
export const COMPOSER_DRAFT_WRITE_MAX_WAIT_MS = 2_000;
const pendingDrafts = new Map<string, StoredComposerDraft>();
const draftRevisions = new Map<string, number>();
let pendingTimer: ReturnType<typeof setTimeout> | null = null;

/** Current monotonic edit revision for a chat's composer draft. */
export function getComposerDraftRevision(chatId: string): number {
  return draftRevisions.get(chatId) ?? 0;
}

/** Record a draft mutation (text, attachment, grabbed element, mention, or skill). */
export function bumpComposerDraftRevision(chatId: string): number {
  const next = (draftRevisions.get(chatId) ?? 0) + 1;
  draftRevisions.set(chatId, next);
  return next;
}
let pendingMaxWaitTimer: ReturnType<typeof setTimeout> | null = null;
let unloadListenersInstalled = false;

function clearPendingTimers(): void {
  if (pendingTimer !== null) {
    clearTimeout(pendingTimer);
    pendingTimer = null;
  }
  if (pendingMaxWaitTimer !== null) {
    clearTimeout(pendingMaxWaitTimer);
    pendingMaxWaitTimer = null;
  }
}

function installUnloadFlush(): void {
  if (unloadListenersInstalled || typeof window === "undefined") return;
  unloadListenersInstalled = true;
  const flush = () => flushComposerDrafts();
  window.addEventListener("pagehide", flush);
  window.addEventListener("beforeunload", flush);
}

/** Write every pending typed draft to localStorage now. */
export function flushComposerDrafts(): void {
  clearPendingTimers();
  const entries = [...pendingDrafts];
  pendingDrafts.clear();
  let wrote = false;
  for (const [chatId, record] of entries) {
    if (writeStored(chatId, record)) wrote = true;
  }
  if (wrote) requestStorageFlush();
}

/** Write one chat's pending typed draft now, for example when the composer leaves it. */
export function flushComposerDraft(chatId: string): void {
  const record = pendingDrafts.get(chatId);
  if (!record) return;
  pendingDrafts.delete(chatId);
  const wrote = writeStored(chatId, record);
  if (pendingDrafts.size === 0) clearPendingTimers();
  if (wrote) requestStorageFlush();
}

function read(chatId: string): StoredComposerDraft {
  const pending = pendingDrafts.get(chatId);
  return pending ? { ...pending } : readStored(chatId);
}

function write(chatId: string, record: StoredComposerDraft): void {
  pendingDrafts.delete(chatId);
  if (pendingDrafts.size === 0) clearPendingTimers();
  if (writeStored(chatId, record)) requestStorageFlush();
}

export function loadComposerDraft(chatId: string): StoredComposerDraft {
  const record = read(chatId);
  return { ...record, text: record.text || record.unresolvedText || "" };
}

export function saveComposerDraftText(chatId: string, text: string): void {
  const current = pendingDrafts.get(chatId) ?? readStored(chatId);
  if (pendingDrafts.has(chatId) && current.text === text) return;
  bumpComposerDraftRevision(chatId);
  pendingDrafts.set(chatId, { ...current, text });
  installUnloadFlush();
  if (pendingTimer !== null) {
    clearTimeout(pendingTimer);
  }
  pendingTimer = setTimeout(() => {
    flushComposerDrafts();
  }, COMPOSER_DRAFT_WRITE_DELAY_MS);
  if (pendingMaxWaitTimer === null) {
    pendingMaxWaitTimer = setTimeout(() => {
      flushComposerDrafts();
    }, COMPOSER_DRAFT_WRITE_MAX_WAIT_MS);
  }
}

export function markComposerSubmission(chatId: string, text: string): void {
  try {
    localStorage.setItem(key(chatId), JSON.stringify({ version: 1, text, unresolvedText: text }));
    pendingDrafts.delete(chatId);
    if (pendingDrafts.size === 0) clearPendingTimers();
  } catch {
    throw new Error("Aiden could not save this draft here. Free local storage before sending.");
  }
  requestStorageFlush();
}

export function settleComposerSubmission(
  chatId: string,
  accepted: boolean,
  currentText: string,
): void {
  const record = read(chatId);
  write(chatId, {
    version: 1,
    text: accepted && currentText === record.unresolvedText ? "" : currentText,
  });
}

export function discardComposerDraft(chatId: string): void {
  bumpComposerDraftRevision(chatId);
  attachmentSeeds.delete(chatId);
  grabbedElementDrafts.delete(chatId);
  reviewCommentDrafts.delete(chatId);
  textQuoteDrafts.delete(chatId);
  skillSeeds.delete(chatId);
  inputSourceSeeds.delete(chatId);
  pendingDrafts.delete(chatId);
  if (pendingDrafts.size === 0) clearPendingTimers();
  try {
    localStorage.removeItem(key(chatId));
    requestStorageFlush();
  } catch {
    /* Deletion still proceeds. */
  }
}

// One-shot, in-memory attachment seeds for a composer that is about to open
// (Edit in fork). Never persisted: attachment bytes stay out of storage.
const attachmentSeeds = new Map<string, Attachment[]>();
const skillSeeds = new Map<string, SelectedSkillInvocation>();
const inputSourceSeeds = new Map<string, ChatInputSourceV1>();

// Per-chat in-memory grabbed browser element drafts (and their linked cropped
// thumbnails). Never persisted to localStorage.
const grabbedElementDrafts = new Map<
  string,
  { elements: GrabbedElementContextV1[]; thumbnails: Attachment[] }
>();

const cloneDraftItems = <T>(items: readonly T[]): T[] => items.map((item) => structuredClone(item));

// Per-chat in-memory inline review comment drafts from Review and Files panels.
// Never persisted to localStorage so raw code excerpts stay in memory only.
const reviewCommentDrafts = new Map<string, ReviewCommentContext[]>();

export function saveComposerDraftReviewComments(
  chatId: string,
  comments: readonly ReviewCommentContext[],
): void {
  bumpComposerDraftRevision(chatId);
  if (comments.length === 0) {
    reviewCommentDrafts.delete(chatId);
    return;
  }
  reviewCommentDrafts.set(chatId, cloneDraftItems(comments));
}

export function loadComposerDraftReviewComments(chatId: string): ReviewCommentContext[] {
  const entry = reviewCommentDrafts.get(chatId);
  return entry ? cloneDraftItems(entry) : [];
}

// Per-chat in-memory quoted text excerpts staged above the composer input.
const textQuoteDrafts = new Map<string, TextQuote[]>();

export function saveComposerDraftQuotes(chatId: string, quotes: readonly TextQuote[]): void {
  bumpComposerDraftRevision(chatId);
  if (quotes.length === 0) {
    textQuoteDrafts.delete(chatId);
    return;
  }
  textQuoteDrafts.set(
    chatId,
    quotes.map((quote) => ({
      ...quote,
      source: { ...quote.source },
    })),
  );
}

export function loadComposerDraftQuotes(chatId: string): TextQuote[] {
  const saved = textQuoteDrafts.get(chatId);
  return saved
    ? saved.map((quote) => ({
        ...quote,
        source: { ...quote.source },
      }))
    : [];
}

// In-memory grabbed elements attached to an in-flight worktree first-send so
// DraftWorktreeSendView keeps showing them if the user leaves and returns.
const activeWorktreeGrabbedElements = new Map<string, GrabbedElementContextV1[]>();

export function saveComposerDraftGrabbedElements(
  chatId: string,
  elements: readonly GrabbedElementContextV1[],
  thumbnails: readonly Attachment[] = [],
): void {
  bumpComposerDraftRevision(chatId);
  if (elements.length === 0) {
    grabbedElementDrafts.delete(chatId);
    return;
  }
  const thumbnailIds = new Set(
    elements
      .map((element) => element.thumbnailAttachmentId)
      .filter((id): id is string => Boolean(id)),
  );
  const matchingThumbnails = thumbnails
    .filter((attachment) => thumbnailIds.has(attachment.id) && Boolean(attachment.data))
    .map((attachment) => ({ ...attachment }));
  grabbedElementDrafts.set(chatId, {
    elements: elements.map((element) => structuredClone(element)),
    thumbnails: matchingThumbnails,
  });
}

export function loadComposerDraftGrabbedElements(chatId: string): GrabbedElementContextV1[] {
  const entry = grabbedElementDrafts.get(chatId);
  return entry ? entry.elements.map((element) => structuredClone(element)) : [];
}

export function loadComposerDraftGrabbedThumbnails(chatId: string): Attachment[] {
  const entry = grabbedElementDrafts.get(chatId);
  return entry ? entry.thumbnails.map((attachment) => ({ ...attachment })) : [];
}

export function seedComposerGrabbedElements(
  chatId: string,
  elements: readonly GrabbedElementContextV1[] | undefined,
  thumbnails?: readonly Attachment[],
): void {
  if (!elements || elements.length === 0) {
    grabbedElementDrafts.delete(chatId);
    return;
  }
  const existingThumbnails = grabbedElementDrafts.get(chatId)?.thumbnails ?? [];
  saveComposerDraftGrabbedElements(chatId, elements, thumbnails ?? existingThumbnails);
}

export function setActiveWorktreeGrabbedElements(
  draftId: string,
  elements: readonly GrabbedElementContextV1[] | undefined,
): void {
  if (!elements || elements.length === 0) activeWorktreeGrabbedElements.delete(draftId);
  else
    activeWorktreeGrabbedElements.set(
      draftId,
      elements.map((element) => structuredClone(element)),
    );
}

export function getActiveWorktreeGrabbedElements(
  draftId: string,
): GrabbedElementContextV1[] | undefined {
  const saved = activeWorktreeGrabbedElements.get(draftId);
  return saved ? saved.map((element) => structuredClone(element)) : undefined;
}

export function seedComposerAttachments(chatId: string, attachments: readonly Attachment[]): void {
  bumpComposerDraftRevision(chatId);
  const usable = attachments.filter((attachment) =>
    attachment.kind === "image" || attachment.kind === "document"
      ? Boolean(attachment.data)
      : attachment.text !== undefined,
  );
  if (usable.length > 0)
    attachmentSeeds.set(
      chatId,
      usable.map((attachment) => ({ ...attachment })),
    );
  else attachmentSeeds.delete(chatId);
}

export function takeComposerAttachmentSeed(chatId: string): Attachment[] | undefined {
  const seed = attachmentSeeds.get(chatId);
  attachmentSeeds.delete(chatId);
  return seed;
}

export function seedComposerSkill(chatId: string, selectedSkill: SelectedSkillInvocation): void {
  bumpComposerDraftRevision(chatId);
  skillSeeds.set(chatId, structuredClone(selectedSkill));
}

export function takeComposerSkillSeed(chatId: string): SelectedSkillInvocation | undefined {
  const seed = skillSeeds.get(chatId);
  skillSeeds.delete(chatId);
  return seed;
}

export function seedComposerInputSource(chatId: string, inputSource: ChatInputSourceV1): void {
  inputSourceSeeds.set(chatId, inputSource);
}

export function takeComposerInputSourceSeed(chatId: string): ChatInputSourceV1 | undefined {
  const seed = inputSourceSeeds.get(chatId);
  inputSourceSeeds.delete(chatId);
  return seed;
}

type GuidanceRestoreListener = (guidance: readonly string[]) => void;
const restoreListeners = new Map<string, Set<GuidanceRestoreListener>>();
const MAX_RESTORED_GUIDANCE = 32;

/** Accepted Steer text that the Mac reports was never read into the chat. */
export function undeliveredGuidanceFromTerminal(payload: unknown): string[] {
  const value = (payload as { undeliveredGuidance?: unknown } | null | undefined)
    ?.undeliveredGuidance;
  if (!Array.isArray(value)) return [];
  return value
    .filter((text): text is string => typeof text === "string" && text.trim().length > 0)
    .slice(0, MAX_RESTORED_GUIDANCE);
}

/**
 * Guidance returned after its stream's terminal: Stop stopped waiting for its
 * visible save and that save then failed. Routed by chat, not by stream.
 */
export function subscribeLateReturnedGuidance(
  subscribe: (channel: "chat:guidance-returned", handler: (payload: unknown) => void) => () => void,
): () => void {
  return subscribe("chat:guidance-returned", (payload) => {
    const chatId = (payload as { chatId?: unknown } | null | undefined)?.chatId;
    if (typeof chatId !== "string" || chatId.length === 0) return;
    restoreUndeliveredGuidance(chatId, undeliveredGuidanceFromTerminal(payload));
  });
}

export function mergeRestoredGuidance(current: string, guidance: readonly string[]): string {
  return [current, ...guidance].filter((part) => part.trim().length > 0).join("\n\n");
}

/**
 * Return undelivered guidance to the chat's draft. A mounted composer merges
 * it with its live text (and persists that); otherwise the device-local draft
 * is updated so the text is there when the chat is reopened.
 */
export function restoreUndeliveredGuidance(chatId: string, guidance: readonly string[]): void {
  if (guidance.length === 0) return;
  bumpComposerDraftRevision(chatId);
  const listeners = restoreListeners.get(chatId);
  if (listeners?.size) {
    for (const listener of [...listeners]) listener(guidance);
    return;
  }
  const record = read(chatId);
  const current = record.text || record.unresolvedText || "";
  write(chatId, { ...record, text: mergeRestoredGuidance(current, guidance) });
}

export interface StageComposerTextOptions {
  /**
   * What a mounted composer says when the text arrives. Left out, it says a
   * visual added a follow-up; `null` says nothing, for a person's own action
   * that already moves them to the message box.
   */
  notice?: string | null;
  /** Leave the draft alone when it already holds this text, so a repeated action adds it once. */
  once?: boolean;
}

/** The draft with staged text added after it, or unchanged when `once` finds it already there. */
export function mergeStagedComposerText(current: string, staged: string, once = false): string {
  if (once && current.includes(staged.trim())) return current;
  return mergeRestoredGuidance(current, [staged]);
}

type StagedTextListener = (text: string, options: StageComposerTextOptions) => void;
const stagedTextListeners = new Map<string, Set<StagedTextListener>>();

/**
 * Put text in the chat's draft for the user to review and send, for example a
 * follow-up an inline visual asked for while a reply was still running. A
 * mounted composer merges it into its live text; otherwise the saved draft is
 * extended so the text is there when the chat is reopened.
 */
export function stageComposerText(
  chatId: string,
  text: string,
  options: StageComposerTextOptions = {},
): void {
  if (!text.trim()) return;
  bumpComposerDraftRevision(chatId);
  const listeners = stagedTextListeners.get(chatId);
  if (listeners?.size) {
    for (const listener of [...listeners]) listener(text, options);
    return;
  }
  const record = read(chatId);
  const current = record.text || record.unresolvedText || "";
  write(chatId, { ...record, text: mergeStagedComposerText(current, text, options.once) });
}

export function subscribeStagedComposerText(
  chatId: string,
  listener: StagedTextListener,
): () => void {
  let listeners = stagedTextListeners.get(chatId);
  if (!listeners) {
    listeners = new Set();
    stagedTextListeners.set(chatId, listeners);
  }
  const current = listeners;
  current.add(listener);
  return () => {
    current.delete(listener);
    if (current.size === 0 && stagedTextListeners.get(chatId) === current) {
      stagedTextListeners.delete(chatId);
    }
  };
}

export function subscribeGuidanceRestore(
  chatId: string,
  listener: GuidanceRestoreListener,
): () => void {
  let listeners = restoreListeners.get(chatId);
  if (!listeners) {
    listeners = new Set();
    restoreListeners.set(chatId, listeners);
  }
  const current = listeners;
  current.add(listener);
  return () => {
    current.delete(listener);
    if (current.size === 0 && restoreListeners.get(chatId) === current) {
      restoreListeners.delete(chatId);
    }
  };
}

export interface RestoreUnsentMessageOptions {
  selectedSkill?: SelectedSkillInvocation;
  inputSource?: ChatInputSourceV1;
  reviewComments?: readonly ReviewCommentContext[];
}

type RestoredMessageListener = (restored: {
  text: string;
  attachments: Attachment[];
  grabbedElements?: GrabbedElementContextV1[];
  reviewComments?: ReviewCommentContext[];
  selectedSkill?: SelectedSkillInvocation;
  inputSource?: ChatInputSourceV1;
}) => void;
const restoredMessageListeners = new Map<string, Set<RestoredMessageListener>>();

/**
 * Give an unsent message back to its draft: text, attachments, grabbed browser
 * elements, review comments, selected skill, and input source. A mounted composer
 * takes all now and flushes text to storage immediately; otherwise the text is
 * saved now and attachments / grabbed elements / review comments / skill / input
 * source are seeded in memory for the composer that opens next.
 */
export function restoreUnsentMessage(
  chatId: string,
  text: string,
  attachments: readonly Attachment[],
  grabbedElements: readonly GrabbedElementContextV1[] = [],
  options?: RestoreUnsentMessageOptions,
): void {
  bumpComposerDraftRevision(chatId);
  const copy = attachments.map((attachment) => ({ ...attachment }));
  const elementsCopy = cloneDraftItems(grabbedElements);
  const reviewCommentsCopy = cloneDraftItems(options?.reviewComments ?? []);
  const skillCopy = options?.selectedSkill ? structuredClone(options.selectedSkill) : undefined;
  const inputSource = options?.inputSource;
  const listeners = restoredMessageListeners.get(chatId);
  if (listeners?.size) {
    for (const listener of [...listeners]) {
      listener({
        text,
        attachments: copy,
        ...(elementsCopy.length > 0 ? { grabbedElements: elementsCopy } : {}),
        ...(reviewCommentsCopy.length > 0 ? { reviewComments: reviewCommentsCopy } : {}),
        ...(skillCopy ? { selectedSkill: skillCopy } : {}),
        ...(inputSource ? { inputSource } : {}),
      });
    }
    flushComposerDraft(chatId);
    return;
  }
  if (text.trim()) {
    const record = read(chatId);
    const current = record.text || record.unresolvedText || "";
    write(chatId, { ...record, text: mergeRestoredGuidance(current, [text]) });
  }
  if (copy.length > 0) seedComposerAttachments(chatId, copy);
  if (elementsCopy.length > 0) saveComposerDraftGrabbedElements(chatId, elementsCopy, copy);
  if (reviewCommentsCopy.length > 0) saveComposerDraftReviewComments(chatId, reviewCommentsCopy);
  if (skillCopy) seedComposerSkill(chatId, skillCopy);
  if (inputSource) seedComposerInputSource(chatId, inputSource);
}

export function subscribeRestoredUnsentMessage(
  chatId: string,
  listener: RestoredMessageListener,
): () => void {
  let listeners = restoredMessageListeners.get(chatId);
  if (!listeners) {
    listeners = new Set();
    restoredMessageListeners.set(chatId, listeners);
  }
  const current = listeners;
  current.add(listener);
  return () => {
    current.delete(listener);
    if (current.size === 0 && restoredMessageListeners.get(chatId) === current) {
      restoredMessageListeners.delete(chatId);
    }
  };
}
