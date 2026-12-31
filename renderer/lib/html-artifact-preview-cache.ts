import type { ChatHtmlArtifactV1 } from "../shared/chat-artifacts";

/** Height before the guest first reports its content size. */
export const INITIAL_VISUAL_HEIGHT = 160;
/** Preview tokens live 30 minutes in main; refetch a little before that. */
const PREVIEW_REUSE_MS = 25 * 60 * 1000;
/** Enough for the visuals a session revisits; an evicted one is fetched again. */
const MAX_CACHED_PREVIEWS = 64;

/**
 * The user confirmed a visual's follow-up on Aiden's own chip. Called only
 * from a click on app UI; a visual's request alone never reaches this.
 */
export type GuestPromptHandler = (text: string, mediaId: string) => void;

export interface CachedPreview {
  id: string;
  src: string;
  height?: number;
  fetchedAt: number;
}

/**
 * Last preview URL and measured height per visual. The live response and the
 * settled message render a visual under different parents, so the iframe
 * remounts at stream handoff; this lets the remount reuse the same document
 * and height without another round trip or a layout jump.
 */
export const previewCache = new Map<string, CachedPreview>();

export function storePreview(key: string, preview: CachedPreview): void {
  previewCache.delete(key);
  previewCache.set(key, preview);
  if (previewCache.size > MAX_CACHED_PREVIEWS)
    previewCache.delete(previewCache.keys().next().value!);
}

export function cacheKey(chatId: string, mediaId: string): string {
  return `${chatId}\u0000${mediaId}`;
}

/** Last height each streaming draft reported, by its public toolCallId. */
export const draftHeights = new Map<string, number>();

/** One use only: call-N ids repeat across turns and chats. */
export function takeDraftHeight(toolCallId: string): number | undefined {
  const height = draftHeights.get(toolCallId);
  draftHeights.delete(toolCallId);
  return height;
}

export function rememberDraftHeight(toolCallId: string, height: number): void {
  draftHeights.set(toolCallId, height);
  if (draftHeights.size > 64) draftHeights.delete(draftHeights.keys().next().value!);
}

/**
 * Seed the preview main built when it presented this artifact, so the final
 * frame replaces its draft with a loaded document instead of a placeholder.
 */
export function primeInlineVisualPreview(
  chatId: string,
  artifact: ChatHtmlArtifactV1,
  src: string,
): void {
  const key = cacheKey(chatId, artifact.mediaId);
  const height = previewCache.get(key)?.height;
  storePreview(key, { id: artifact.id, src, fetchedAt: Date.now(), ...(height ? { height } : {}) });
}

export function cachedPreview(
  chatId: string,
  artifact: Pick<ChatHtmlArtifactV1, "id" | "mediaId">,
): CachedPreview | undefined {
  const key = cacheKey(chatId, artifact.mediaId);
  const cached = previewCache.get(key);
  if (!cached) return undefined;
  if (Date.now() - cached.fetchedAt > PREVIEW_REUSE_MS) {
    previewCache.delete(key);
    return undefined;
  }
  if (cached.id !== artifact.id) return undefined;
  // Most recently used last, so eviction drops the visual unseen the longest.
  previewCache.delete(key);
  previewCache.set(key, cached);
  return cached;
}
