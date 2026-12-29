// Main-thread facade for syntax highlighting.
//
// All highlight.js core and 39 lazy grammar loaders run inside the dedicated
// Vite module worker (`syntax-highlight.worker.ts`) managed by the
// reference-counted worker pool in `highlight-worker-pool.ts`.

export {
  SUPPORTED_HIGHLIGHT_LANGUAGES,
  resolveHighlightLanguage,
  resolveHighlightLanguageForPath,
  type HighlightLanguage,
} from "./syntax-highlight-languages";

export {
  HIGHLIGHT_CACHE_LIMIT,
  HIGHLIGHT_WORKER_IDLE_TTL_MS,
  MAX_TOKENIZE_LINE_LENGTH,
  type HighlightContinuationState,
  type HighlightWorkerRequest,
  type HighlightWorkerResponse,
} from "./syntax-highlight-protocol";

export {
  HighlightWorkerPool,
  computeHighlightWorkerPoolSize,
  getHighlightWorkerPool,
  setHighlightWorkerPoolForTests,
  type HighlightWorkerFactory,
  type HighlightWorkerLike,
  type HighlightWorkerPoolOptions,
} from "./highlight-worker-pool";

export {
  useHighlightCode,
  useHighlightLines,
  useIncrementalHighlight,
  type IncrementalHighlightResult,
} from "./syntax-highlight-hooks";
