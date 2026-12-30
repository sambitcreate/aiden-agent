// Shared protocol types and constants for the highlight.js Web Worker pool.

import type { HighlightLanguage } from "./syntax-highlight-languages";

/** Maximum line length tokenized by highlight.js; longer lines stay escaped plain text. */
export const MAX_TOKENIZE_LINE_LENGTH = 1_000;

/** Maximum number of highlighted entries retained in the main-thread LRU cache. */
export const HIGHLIGHT_CACHE_LIMIT = 512;

/** Idle duration before terminating pooled workers once active consumers reach zero. */
export const HIGHLIGHT_WORKER_IDLE_TTL_MS = 120_000;

/**
 * Serializable continuation context carried between incremental streaming batches.
 * `carryPrefix` holds the minimal opener line(s) needed to re-enter an unclosed
 * multi-line highlight.js mode (e.g. block comment, template literal, heredoc).
 */
export interface HighlightContinuationState {
  carryPrefix: string;
  stackSignature: string;
}

export type HighlightWorkerRequest =
  | {
      id: number;
      kind: "block";
      code: string;
      language: HighlightLanguage;
    }
  | {
      id: number;
      kind: "lines";
      lines: readonly string[];
      language: HighlightLanguage;
    }
  | {
      id: number;
      kind: "incremental";
      lines: readonly string[];
      language: HighlightLanguage;
      continuation: HighlightContinuationState | null;
    };

export type HighlightWorkerResponse =
  | {
      id: number;
      ok: true;
      kind: "block";
      html: string;
    }
  | {
      id: number;
      ok: true;
      kind: "lines";
      htmlLines: string[];
    }
  | {
      id: number;
      ok: true;
      kind: "incremental";
      htmlLines: string[];
      continuation: HighlightContinuationState | null;
    }
  | {
      id: number;
      ok: false;
      error: string;
    };
