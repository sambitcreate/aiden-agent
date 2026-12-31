// Inline images in a model request, trimmed in batches.
//
// A prompt cache reuses only a byte-identical prefix. Dropping the oldest
// image on every step (a fixed window) edits an earlier message on every
// request, so the cache misses from that message on, every time. Instead a
// request carries every inline image until the kept ones pass a high-water
// mark (`maxImages` or `maxBytes`), and then the oldest are cut in one go,
// down to `keepImages` and `keepBytes`. Between cuts earlier messages stay
// byte-identical and only new ones are appended.
//
// The cut is a pure function of the transcript and active limits, simulated in
// order: replaying the same history under the same limits always cuts at the
// same image, so a retried or resumed request renders the same bytes. A cut
// image leaves a deterministic note in its place, so the replacement is the
// same bytes every time too.
//
// The workspace chat projection (`generation-context.ts`) and the Bot runtime
// (`bot-runtime/bot-extension.ts`, on the desktop and under `aiden serve`) both
// trim through this module, with the same thresholds across user attachments
// and every tool result, counted together: one request limit covers them all.
// Only the outbound request is trimmed; the stored transcript keeps every image.

import { BOT_COMPUTER_TOOL_NAME } from "./bot-computers/types.js";
import { COMPUTER_USE_TOOL_NAME } from "./computer-use/tool.js";

/** The batch thresholds, shared by workspace chats and Bots. */
export interface ScreenshotTrimLimits {
  /** A cut happens once more than this many images are kept. */
  readonly maxImages: number;
  /** ...or once the kept images pass this many bytes (base64, as sent). */
  readonly maxBytes: number;
  /** A cut leaves at most this many images... */
  readonly keepImages: number;
  /** ...and at most this many bytes. */
  readonly keepBytes: number;
  /**
   * When true, a cut may also drop the newest (last) image if it alone
   * exceeds `maxBytes` (used only after a provider 413 proved even a single
   * image does not fit). An image that fits `maxImages`/`maxBytes` is never
   * dropped. Defaults to false so rolling limits always keep the newest image.
   */
  readonly allowDropAll?: boolean;
}

/** Measured inline image count and total base64 bytes in a request. */
export interface InlineMediaMeasurement {
  readonly imageCount: number;
  readonly totalBytes: number;
}

const MIB = 1024 * 1024;

/**
 * The byte marks stay below the smallest whole-request inline image limit of
 * the providers that take images (Gemini's is about 20 MB), so a cut comes
 * before a provider refuses the request. One default rule for every provider
 * keeps the cut a function of the transcript alone until a tighter route or
 * session bound is learned.
 */
export const SCREENSHOT_TRIM_LIMITS: ScreenshotTrimLimits = Object.freeze({
  maxImages: 8,
  maxBytes: 15 * MIB,
  keepImages: 3,
  keepBytes: 8 * MIB,
});

/** What a cut browser screenshot leaves in a request, so the model knows to look again. */
export const OLDER_BROWSER_SCREENSHOT_NOTE =
  "An older screenshot was left out of this request. Take a new snapshot to see the page now.";

/** What a cut screen capture leaves in a request. */
export const OLDER_COMPUTER_SCREENSHOT_NOTE =
  "An older screenshot was left out of this request. Take a new capture to see the screen now.";

/** What a cut user-attached image leaves in a request. */
export const OLDER_USER_IMAGE_NOTE =
  "An older attached image was left out of this request to stay within the media budget. Ask the person to re-attach it if you need to see it again.";

/** What a cut image from any other tool result leaves in a request. */
export const OLDER_TOOL_IMAGE_NOTE =
  "An older tool image was left out of this request to stay within the media budget.";

/**
 * Tool-specific notes for cut screenshots: Computer Use on this Mac, a Bot's
 * own computer, and the browser. Images from other tools use
 * `OLDER_TOOL_IMAGE_NOTE`, and user attachments use `OLDER_USER_IMAGE_NOTE`.
 */
export const SCREENSHOT_TOOL_NOTES: Readonly<Record<string, string>> = Object.freeze({
  [COMPUTER_USE_TOOL_NAME]: OLDER_COMPUTER_SCREENSHOT_NOTE,
  [BOT_COMPUTER_TOOL_NAME]: OLDER_COMPUTER_SCREENSHOT_NOTE,
  browser_snapshot: OLDER_BROWSER_SCREENSHOT_NOTE,
});

/**
 * How many of the oldest images a request leaves out, given every image's size
 * in transcript order. Cuts only ever drop the oldest kept images, so the
 * answer for a longer history never un-drops one that a shorter history dropped.
 */
export function screenshotsLeftOut(
  sizes: readonly number[],
  limits: ScreenshotTrimLimits = SCREENSHOT_TRIM_LIMITS,
): number {
  const dropAllAllowed =
    limits.allowDropAll === true || limits.maxImages <= 0 || limits.keepImages <= 0;
  let first = 0;
  let bytes = 0;
  for (let index = 0; index < sizes.length; index += 1) {
    bytes += sizes[index]!;
    const kept = index + 1 - first;
    if (kept <= limits.maxImages && bytes <= limits.maxBytes) continue;
    while (index + 1 - first > 0) {
      const remaining = index + 1 - first;
      if (remaining <= limits.keepImages && bytes <= limits.keepBytes) break;
      if (remaining === 1) {
        const only = sizes[index]!;
        const fitsTrigger = limits.maxImages >= 1 && only <= limits.maxBytes;
        if (fitsTrigger || !dropAllAllowed) break;
        bytes -= sizes[first]!;
        first += 1;
        break;
      }
      bytes -= sizes[first]!;
      first += 1;
    }
  }
  return first;
}

type TrimmablePart = { type: string; data?: unknown; mimeType?: unknown };
type TrimmableMessage = { role?: unknown; toolName?: unknown; content?: unknown };

function isTrimmableImagePart(part: TrimmablePart | undefined): boolean {
  return part?.type === "image" && part.mimeType !== "application/pdf";
}

function isTrimmableImageMessage(
  candidate: TrimmableMessage,
): candidate is TrimmableMessage & { role: "user" | "toolResult"; content: TrimmablePart[] } {
  return (
    (candidate.role === "user" || candidate.role === "toolResult") &&
    Array.isArray(candidate.content)
  );
}

function omittedImageNote(
  candidate: TrimmableMessage & { role: "user" | "toolResult" },
  notes: Readonly<Record<string, string>>,
): string {
  if (candidate.role === "user") return OLDER_USER_IMAGE_NOTE;
  if (
    typeof candidate.toolName === "string" &&
    Object.prototype.hasOwnProperty.call(notes, candidate.toolName)
  ) {
    return notes[candidate.toolName]!;
  }
  return OLDER_TOOL_IMAGE_NOTE;
}

/** Count all inline images and total base64 bytes across `user` and `toolResult` messages. */
export function measureInlineMedia<M>(messages: readonly M[]): InlineMediaMeasurement {
  let imageCount = 0;
  let totalBytes = 0;
  for (const value of messages) {
    const candidate = value as TrimmableMessage;
    if (!isTrimmableImageMessage(candidate)) continue;
    for (const part of candidate.content) {
      if (!isTrimmableImagePart(part)) continue;
      imageCount += 1;
      totalBytes += typeof part.data === "string" ? part.data.length : 0;
    }
  }
  return { imageCount, totalBytes };
}

/**
 * The request's messages with any inline images left out by a batch cut
 * replaced by deterministic placeholder text notes. `notes` maps specific tool
 * names to custom notes; other tool results use `OLDER_TOOL_IMAGE_NOTE` and
 * user attachments use `OLDER_USER_IMAGE_NOTE`. Returns `messages` itself when
 * nothing is cut.
 */
export function trimScreenshots<M>(
  messages: readonly M[],
  notes: Readonly<Record<string, string>> = SCREENSHOT_TOOL_NOTES,
  limits: ScreenshotTrimLimits = SCREENSHOT_TRIM_LIMITS,
): readonly M[] {
  const positions: Array<{ message: number; part: number }> = [];
  const sizes: number[] = [];
  messages.forEach((value, message) => {
    const candidate = value as TrimmableMessage;
    if (!isTrimmableImageMessage(candidate)) return;
    candidate.content.forEach((part, index) => {
      if (!isTrimmableImagePart(part)) return;
      positions.push({ message, part: index });
      sizes.push(typeof part.data === "string" ? part.data.length : 0);
    });
  });
  const leftOut = screenshotsLeftOut(sizes, limits);
  if (leftOut === 0) return messages;
  const cut = new Map<number, Set<number>>();
  for (const { message, part } of positions.slice(0, leftOut)) {
    const parts = cut.get(message) ?? new Set<number>();
    parts.add(part);
    cut.set(message, parts);
  }
  return messages.map((value, message) => {
    const parts = cut.get(message);
    if (!parts) return value;
    const candidate = value as TrimmableMessage & {
      role: "user" | "toolResult";
      content: TrimmablePart[];
    };
    const note = omittedImageNote(candidate, notes);
    return {
      ...candidate,
      content: candidate.content.map((part, index) =>
        parts.has(index) ? { type: "text", text: note } : part,
      ),
    } as M;
  });
}
