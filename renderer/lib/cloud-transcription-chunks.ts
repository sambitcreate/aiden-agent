// Long cloud recordings are cut at pauses into chunks of about a minute, each
// sent as its own request with at most three in flight, and their texts joined
// in order. One slow or failed request then costs one chunk, not the whole
// dictation, and no single upload outgrows a provider's limits. Pure: the
// caller decodes audio and sends each chunk.

export const CLOUD_CHUNK_SAMPLE_RATE = 16_000;
/** Recordings up to this length go as one request, as before. */
export const CLOUD_CHUNK_THRESHOLD_SECONDS = 60;
export const CLOUD_CHUNK_MIN_SECONDS = 45;
export const CLOUD_CHUNK_MAX_SECONDS = 90;
/** The quietest window of this length inside the search range is the cut. */
export const CLOUD_CHUNK_WINDOW_MS = 300;
const CLOUD_CHUNK_HOP_MS = 50;
/** A cut never leaves a final chunk shorter than this. */
const CLOUD_CHUNK_MIN_TAIL_SECONDS = 10;
export const CLOUD_CHUNK_CONCURRENCY = 3;
/** Cloud dictation stops at the same length as on-device dictation. */
export const CLOUD_MAX_RECORDING_MS = 30 * 60_000;

/** Base budget for one cloud transcription (a short recording). */
const CLOUD_BASE_BUDGET_MS = 45_000;
/** Extra wall-clock per second of audio past the single-request threshold. */
const CLOUD_BUDGET_MS_PER_EXTRA_SECOND = 500;
const CLOUD_MAX_BUDGET_MS = 10 * 60_000;

export interface CloudChunk {
  start: number;
  end: number;
}

/**
 * Where to cut `samples` (16 kHz mono, float or PCM16: only relative loudness
 * matters). Short audio is one chunk. Longer audio is cut at the quietest
 * window between 45 s and 90 s into each chunk, so cuts fall in pauses rather
 * than mid-word.
 */
export function planCloudChunks(
  samples: ArrayLike<number>,
  sampleRate: number = CLOUD_CHUNK_SAMPLE_RATE,
): CloudChunk[] {
  const total = samples.length;
  if (total <= CLOUD_CHUNK_THRESHOLD_SECONDS * sampleRate)
    return total > 0 ? [{ start: 0, end: total }] : [];
  // Energy is kept per hop (50 ms), not per sample: prefix sums over hops make
  // any window's energy O(1) while 30 minutes needs only ~36k entries.
  const hop = Math.max(1, Math.round((CLOUD_CHUNK_HOP_MS / 1_000) * sampleRate));
  const hops = Math.ceil(total / hop);
  const energy = new Float64Array(hops + 1);
  for (let block = 0; block < hops; block += 1) {
    let sum = 0;
    const end = Math.min(total, (block + 1) * hop);
    for (let index = block * hop; index < end; index += 1) {
      const sample = samples[index]!;
      sum += sample * sample;
    }
    energy[block + 1] = energy[block]! + sum;
  }
  const windowHops = Math.max(1, Math.round(CLOUD_CHUNK_WINDOW_MS / CLOUD_CHUNK_HOP_MS));
  const minLength = CLOUD_CHUNK_MIN_SECONDS * sampleRate;
  const maxLength = CLOUD_CHUNK_MAX_SECONDS * sampleRate;
  const minTail = CLOUD_CHUNK_MIN_TAIL_SECONDS * sampleRate;

  const chunks: CloudChunk[] = [];
  let start = 0;
  while (total - start > maxLength) {
    // Candidate windows start on hop boundaries inside [min, max] of this chunk.
    const fromHop = Math.ceil((start + minLength) / hop);
    const toHop = Math.floor(
      (Math.min(start + maxLength, total - minTail) - windowHops * hop) / hop,
    );
    let cut = start + maxLength;
    if (toHop >= fromHop) {
      let quietest = Number.POSITIVE_INFINITY;
      for (let at = fromHop; at <= toHop; at += 1) {
        const level = energy[at + windowHops]! - energy[at]!;
        if (level < quietest) {
          quietest = level;
          cut = at * hop + Math.floor((windowHops * hop) / 2);
        }
      }
    }
    chunks.push({ start, end: cut });
    start = cut;
  }
  chunks.push({ start, end: total });
  return chunks;
}

/** The pill and composer's outer budget for a cloud transcription of `audioSeconds`. */
export function cloudTranscriptionBudgetMs(audioSeconds?: number): number {
  const seconds =
    typeof audioSeconds === "number" && Number.isFinite(audioSeconds) ? audioSeconds : 0;
  const extra = Math.max(0, seconds - CLOUD_CHUNK_THRESHOLD_SECONDS);
  return Math.min(
    CLOUD_MAX_BUDGET_MS,
    CLOUD_BASE_BUDGET_MS + Math.ceil(extra * CLOUD_BUDGET_MS_PER_EXTRA_SECOND),
  );
}

/**
 * A failure worth one more try: rate limiting, a server error, or the request
 * never reaching the provider. Timeouts, cancellation and client errors are final.
 */
export function isRetryableCloudFailure(error: unknown): boolean {
  if (typeof error !== "object" || error === null) return false;
  const { name, message } = error as { name?: unknown; message?: unknown };
  if (name === "AbortError" || name === "TimeoutError") return false;
  const text = typeof message === "string" ? message : "";
  if (/timed out|cancel/iu.test(text)) return false;
  return (
    /Transcription failed: (429|5\d\d)\b/u.test(text) ||
    /fetch failed|network|ECONNRESET|ECONNREFUSED|ETIMEDOUT|EAI_AGAIN|socket hang up/iu.test(text)
  );
}

export interface ChunkRunOptions {
  signal?: AbortSignal;
  concurrency?: number;
  isRetryable?: (error: unknown) => boolean;
}

/**
 * Transcribe every chunk with bounded concurrency and one retry per chunk on
 * a retryable failure, then join the texts in order. The first final failure
 * aborts the rest and rejects.
 */
export async function transcribeCloudChunks(
  count: number,
  transcribeOne: (index: number, attempt: number, signal: AbortSignal) => Promise<string>,
  options: ChunkRunOptions = {},
): Promise<string> {
  const isRetryable = options.isRetryable ?? isRetryableCloudFailure;
  const controller = new AbortController();
  const signal = options.signal
    ? AbortSignal.any([options.signal, controller.signal])
    : controller.signal;
  const texts: string[] = new Array<string>(count).fill("");
  let next = 0;
  const worker = async () => {
    while (next < count) {
      const index = next;
      next += 1;
      for (let attempt = 0; ; attempt += 1) {
        signal.throwIfAborted();
        try {
          texts[index] = (await transcribeOne(index, attempt, signal)).trim();
          break;
        } catch (error) {
          if (attempt === 0 && !signal.aborted && isRetryable(error)) continue;
          throw error;
        }
      }
    }
  };
  const workers = Array.from(
    { length: Math.max(1, Math.min(options.concurrency ?? CLOUD_CHUNK_CONCURRENCY, count)) },
    () =>
      worker().catch((error: unknown) => {
        controller.abort(error);
        throw error;
      }),
  );
  const settled = await Promise.allSettled(workers);
  const failed = settled.find(
    (result): result is PromiseRejectedResult => result.status === "rejected",
  );
  if (failed) {
    // Report the failure that started the abort, not the aborts it caused.
    throw controller.signal.aborted && controller.signal.reason !== undefined
      ? controller.signal.reason
      : failed.reason;
  }
  return texts.filter((text) => text.length > 0).join(" ");
}
