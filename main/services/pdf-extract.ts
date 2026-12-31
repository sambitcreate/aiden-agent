// Isolated, bounded PDF text extraction runner with strict memory & timeout
// limits, plus a bounded SHA-256 LRU cache for synchronous prompt projection.

import { createHash } from "node:crypto";
import { Worker } from "node:worker_threads";
import {
  DEFAULT_MAX_PDF_TEXT_CHARS,
  extractPdfTextBounded,
  formatExtractedPdfForPrompt,
  type PdfTextExtractionOptions,
  type PdfTextExtractionResult,
} from "./pdf-extract-core.js";

export {
  DEFAULT_MAX_PDF_TEXT_CHARS,
  detectPdfEncryption,
  extractPdfTextBounded,
  formatExtractedPdfForPrompt,
  isPdfMagicBytes,
  type PdfEncryptionCheck,
  type PdfTextExtractionOptions,
  type PdfTextExtractionResult,
} from "./pdf-extract-core.js";

const DEFAULT_EXTRACTION_TIMEOUT_MS = 5_000;
const WORKER_MAX_OLD_GEN_MB = 128;
const MAX_EXTRACTION_CACHE_ENTRIES = 64;
const MAX_BASE64_CACHE_ENTRIES = 16;
const MAX_BASE64_CACHE_CHARS = 24 * 1024 * 1024;
const MAX_BASE64_VARIANTS_PER_ENTRY = 4;

const extractionCache = new Map<string, PdfTextExtractionResult>();

interface Base64CacheEntry {
  chars: number;
  byMaxChars: Map<number, PdfTextExtractionResult>;
}

const base64ExtractionCache = new Map<string, Base64CacheEntry>();
let base64CacheChars = 0;
let base64CacheHits = 0;
let base64CacheMisses = 0;

function cacheKey(bytes: Uint8Array, maxChars: number): string {
  const sha = createHash("sha256").update(bytes).digest("hex");
  return `${sha}:${maxChars}`;
}

function getCached(key: string): PdfTextExtractionResult | undefined {
  const hit = extractionCache.get(key);
  if (!hit) return undefined;
  extractionCache.delete(key);
  extractionCache.set(key, hit);
  return hit;
}

function setCached(key: string, result: PdfTextExtractionResult): void {
  extractionCache.delete(key);
  extractionCache.set(key, result);
  while (extractionCache.size > MAX_EXTRACTION_CACHE_ENTRIES) {
    const oldest = extractionCache.keys().next().value;
    if (oldest === undefined) break;
    extractionCache.delete(oldest);
  }
}

function getCachedByBase64(
  base64Data: string,
  maxChars: number,
): PdfTextExtractionResult | undefined {
  const entry = base64ExtractionCache.get(base64Data);
  const hit = entry?.byMaxChars.get(maxChars);
  if (!entry || !hit) {
    base64CacheMisses += 1;
    return undefined;
  }
  base64CacheHits += 1;
  base64ExtractionCache.delete(base64Data);
  base64ExtractionCache.set(base64Data, entry);
  entry.byMaxChars.delete(maxChars);
  entry.byMaxChars.set(maxChars, hit);
  return hit;
}

function setCachedByBase64(
  base64Data: string,
  maxChars: number,
  result: PdfTextExtractionResult,
): void {
  const chars = base64Data.length;
  if (chars === 0 || chars > MAX_BASE64_CACHE_CHARS) return;

  let entry = base64ExtractionCache.get(base64Data);
  if (entry) {
    base64ExtractionCache.delete(base64Data);
    base64ExtractionCache.set(base64Data, entry);
  } else {
    entry = { chars, byMaxChars: new Map() };
    base64ExtractionCache.set(base64Data, entry);
    base64CacheChars += chars;
  }

  entry.byMaxChars.delete(maxChars);
  entry.byMaxChars.set(maxChars, result);
  while (entry.byMaxChars.size > MAX_BASE64_VARIANTS_PER_ENTRY) {
    const oldestVariant = entry.byMaxChars.keys().next().value;
    if (oldestVariant === undefined) break;
    entry.byMaxChars.delete(oldestVariant);
  }

  while (
    base64ExtractionCache.size > MAX_BASE64_CACHE_ENTRIES ||
    base64CacheChars > MAX_BASE64_CACHE_CHARS
  ) {
    const oldest = base64ExtractionCache.entries().next().value;
    if (!oldest) break;
    const [oldestKey, oldestEntry] = oldest;
    base64ExtractionCache.delete(oldestKey);
    base64CacheChars -= oldestEntry.chars;
  }
}

export function getPdfBase64CacheStatsForTests(): {
  entries: number;
  totalChars: number;
  maxEntries: number;
  maxChars: number;
  hits: number;
  misses: number;
} {
  return {
    entries: base64ExtractionCache.size,
    totalChars: base64CacheChars,
    maxEntries: MAX_BASE64_CACHE_ENTRIES,
    maxChars: MAX_BASE64_CACHE_CHARS,
    hits: base64CacheHits,
    misses: base64CacheMisses,
  };
}

export function resetPdfExtractionCachesForTests(): void {
  extractionCache.clear();
  base64ExtractionCache.clear();
  base64CacheChars = 0;
  base64CacheHits = 0;
  base64CacheMisses = 0;
}

export interface IsolatedPdfExtractionOptions extends PdfTextExtractionOptions {
  timeoutMs?: number;
}

/**
 * Extract bounded UTF-8 text from a PDF inside a dedicated worker thread with
 * strict heap (`maxOldGenerationSizeMb`) and timeout limits so malformed or
 * pathological PDFs cannot freeze the Electron main process.
 */
export async function extractPdfTextIsolated(
  bytes: Uint8Array,
  options: IsolatedPdfExtractionOptions = {},
): Promise<PdfTextExtractionResult> {
  const maxChars = options.maxChars ?? DEFAULT_MAX_PDF_TEXT_CHARS;
  const timeoutMs = options.timeoutMs ?? DEFAULT_EXTRACTION_TIMEOUT_MS;
  const key = cacheKey(bytes, maxChars);
  const cached = getCached(key);
  if (cached) return cached;

  const coreUrl = new URL("./pdf-extract-core.js", import.meta.url).href;
  const workerScript = `
    const { parentPort, workerData } = require("node:worker_threads");
    (async () => {
      try {
        const mod = await import(workerData.coreUrl);
        const result = mod.extractPdfTextBounded(workerData.bytes, workerData.options);
        parentPort.postMessage({ ok: true, result });
      } catch (error) {
        parentPort.postMessage({
          ok: false,
          message: error instanceof Error ? error.message : "PDF extraction worker failed.",
        });
      }
    })();
  `;

  let result: PdfTextExtractionResult;
  try {
    result = await new Promise<PdfTextExtractionResult>((resolve) => {
      let settled = false;
      const finish = (value: PdfTextExtractionResult) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        resolve(value);
      };

      const worker = new Worker(workerScript, {
        eval: true,
        workerData: {
          coreUrl,
          bytes: Uint8Array.from(bytes),
          options: {
            maxChars,
            maxPages: options.maxPages,
            maxInflatedBytes: options.maxInflatedBytes,
          },
        },
        resourceLimits: {
          maxOldGenerationSizeMb: WORKER_MAX_OLD_GEN_MB,
          maxYoungGenerationSizeMb: 32,
        },
      });

      const timer = setTimeout(() => {
        void worker.terminate();
        finish({ status: "error", message: "PDF text extraction timed out." });
      }, timeoutMs);
      timer.unref();

      worker.once(
        "message",
        (msg: { ok: boolean; result?: PdfTextExtractionResult; message?: string }) => {
          void worker.terminate();
          if (msg?.ok && msg.result) {
            finish(msg.result);
          } else {
            // Under tsx or bundled environments where dynamic import of .js from
            // an eval worker cannot resolve TS modules, fall back to bounded in-process extraction.
            finish(extractPdfTextBounded(bytes, options));
          }
        },
      );

      worker.once("error", () => {
        void worker.terminate();
        finish(extractPdfTextBounded(bytes, options));
      });

      worker.once("exit", (code) => {
        if (!settled) {
          finish(
            code === 0
              ? { status: "error", message: "PDF extraction worker exited without a result." }
              : {
                  status: "error",
                  message: "PDF text extraction exceeded memory or execution limits.",
                },
          );
        }
      });
    });
  } catch {
    result = extractPdfTextBounded(bytes, options);
  }

  setCached(key, result);
  return result;
}

/**
 * Pre-warm the PDF extraction cache via the isolated worker thread for any
 * base64 PDFs that will be projected to text synchronously.
 */
export async function warmPdfTextCacheFromBase64(
  base64Payloads: Iterable<string>,
  maxChars = DEFAULT_MAX_PDF_TEXT_CHARS,
): Promise<void> {
  const unique = new Set<string>();
  for (const data of base64Payloads) {
    if (data && !unique.has(data) && !getCachedByBase64(data, maxChars)) unique.add(data);
  }
  if (unique.size === 0) return;
  await Promise.all(
    [...unique].map(async (data) => {
      const result = await extractPdfTextIsolated(Buffer.from(data, "base64"), { maxChars });
      setCachedByBase64(data, maxChars, result);
    }),
  );
}

/**
 * Synchronous cached helper for prompt projection (`generation-messages.ts` and
 * `generation-context.ts`). Reuses cached results populated by isolated extraction.
 */
export function extractPdfTextFromBase64ForPrompt(
  base64Data: string,
  name: string,
  maxChars = DEFAULT_MAX_PDF_TEXT_CHARS,
): string {
  const fastHit = getCachedByBase64(base64Data, maxChars);
  if (fastHit) return formatExtractedPdfForPrompt(name, fastHit);
  const bytes = Buffer.from(base64Data, "base64");
  const key = cacheKey(bytes, maxChars);
  let result = getCached(key);
  if (!result) {
    result = extractPdfTextBounded(bytes, { maxChars });
    setCached(key, result);
  }
  setCachedByBase64(base64Data, maxChars, result);
  return formatExtractedPdfForPrompt(name, result);
}
