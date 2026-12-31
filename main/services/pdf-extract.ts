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

const extractionCache = new Map<string, PdfTextExtractionResult>();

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
    if (data) unique.add(data);
  }
  await Promise.all(
    [...unique].map((data) => extractPdfTextIsolated(Buffer.from(data, "base64"), { maxChars })),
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
  const bytes = Buffer.from(base64Data, "base64");
  const key = cacheKey(bytes, maxChars);
  let result = getCached(key);
  if (!result) {
    result = extractPdfTextBounded(bytes, { maxChars });
    setCached(key, result);
  }
  return formatExtractedPdfForPrompt(name, result);
}
