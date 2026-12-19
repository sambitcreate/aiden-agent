// Reference-counted highlight.js Web Worker pool with bounded LRU caching,
// 120-second idle worker teardown, monotonic stale-request cancellation, and
// React hooks for block, chunked-line, and line-stable incremental highlighting.

import * as React from "react";
import { resolveHighlightLanguage, type HighlightLanguage } from "./syntax-highlight-languages";
import {
  HIGHLIGHT_CACHE_LIMIT,
  HIGHLIGHT_WORKER_IDLE_TTL_MS,
  type HighlightContinuationState,
  type HighlightWorkerRequest,
  type HighlightWorkerResponse,
} from "./syntax-highlight-protocol";

export interface HighlightWorkerLike {
  postMessage: (message: HighlightWorkerRequest) => void;
  terminate: () => void;
  onmessage: ((event: { data: HighlightWorkerResponse }) => void) | null;
  onerror: ((event: unknown) => void) | null;
}

export type HighlightWorkerFactory = () =>
  | HighlightWorkerLike
  | null
  | Promise<HighlightWorkerLike | null>;

export interface HighlightWorkerPoolOptions {
  hardwareConcurrency?: number;
  idleTtlMs?: number;
  cacheLimit?: number;
  workerFactory?: HighlightWorkerFactory;
  setTimeoutFn?: (callback: () => void, ms: number) => ReturnType<typeof setTimeout>;
  clearTimeoutFn?: (handle: ReturnType<typeof setTimeout>) => void;
}

interface PendingRequest {
  workerIndex: number;
  resolve: (response: HighlightWorkerResponse | null) => void;
}

interface WorkerSlot {
  worker: HighlightWorkerLike | null;
  creating: Promise<HighlightWorkerLike | null> | null;
}

/**
 * Compute worker pool size from logical CPU cores, clamped between 2 and 6:
 * `Math.max(2, Math.min(6, Math.floor(cores / 2)))`.
 */
export function computeHighlightWorkerPoolSize(hardwareConcurrency?: number): number {
  const detected =
    typeof hardwareConcurrency === "number" &&
    Number.isFinite(hardwareConcurrency) &&
    hardwareConcurrency > 0
      ? hardwareConcurrency
      : typeof navigator !== "undefined" &&
          typeof navigator.hardwareConcurrency === "number" &&
          Number.isFinite(navigator.hardwareConcurrency) &&
          navigator.hardwareConcurrency > 0
        ? navigator.hardwareConcurrency
        : 4;
  return Math.max(2, Math.min(6, Math.floor(detected / 2)));
}

async function createDefaultHighlightWorker(): Promise<HighlightWorkerLike | null> {
  if (typeof Worker === "undefined") return null;
  try {
    // Dynamic import inside a function keeps the worker entry and all 39 lazy
    // highlight.js grammar chunks outside MAIN_WINDOW_INITIAL_JS_BUDGET.
    const module = await import("./syntax-highlight.worker?worker");
    const WorkerCtor = module.default;
    return new WorkerCtor() as unknown as HighlightWorkerLike;
  } catch {
    return null;
  }
}

export class HighlightWorkerPool {
  readonly poolSize: number;
  readonly idleTtlMs: number;
  readonly cacheLimit: number;

  private readonly workerFactory: HighlightWorkerFactory;
  private readonly setTimeoutFn: (
    callback: () => void,
    ms: number,
  ) => ReturnType<typeof setTimeout>;
  private readonly clearTimeoutFn: (handle: ReturnType<typeof setTimeout>) => void;

  private readonly slots: WorkerSlot[] = [];
  private readonly pending = new Map<number, PendingRequest>();
  private readonly cancelled = new Set<number>();
  private readonly cache = new Map<string, string | readonly string[]>();

  private consumerCount = 0;
  private nextRequestId = 0;
  private nextWorkerIndex = 0;
  private idleTimer: ReturnType<typeof setTimeout> | null = null;
  private workerCreationFailed = false;
  private poolEpoch = 0;

  constructor(options: HighlightWorkerPoolOptions = {}) {
    this.poolSize = computeHighlightWorkerPoolSize(options.hardwareConcurrency);
    this.idleTtlMs = options.idleTtlMs ?? HIGHLIGHT_WORKER_IDLE_TTL_MS;
    this.cacheLimit = options.cacheLimit ?? HIGHLIGHT_CACHE_LIMIT;
    this.workerFactory = options.workerFactory ?? createDefaultHighlightWorker;
    this.setTimeoutFn = options.setTimeoutFn ?? ((cb, ms) => globalThis.setTimeout(cb, ms));
    this.clearTimeoutFn = options.clearTimeoutFn ?? ((handle) => globalThis.clearTimeout(handle));
  }

  getConsumerCount(): number {
    return this.consumerCount;
  }

  getWorkerCount(): number {
    let count = 0;
    for (const slot of this.slots) {
      if (slot.worker !== null) count += 1;
    }
    return count;
  }

  getCacheSize(): number {
    return this.cache.size;
  }

  /**
   * Register an active consumer. Cancels any pending idle teardown timer.
   * Returns an idempotent release function; when active consumers reach 0,
   * pooled workers are scheduled for termination after `idleTtlMs` (120s).
   */
  acquire(): () => void {
    this.consumerCount += 1;
    this.cancelIdleTimer();
    let released = false;
    return () => {
      if (released) return;
      released = true;
      this.consumerCount = Math.max(0, this.consumerCount - 1);
      if (this.consumerCount === 0) {
        this.scheduleIdleTeardown();
      }
    };
  }

  /** Cancel an in-flight request by ID so any delayed worker reply is ignored. */
  cancelRequest(requestId: number): void {
    const entry = this.pending.get(requestId);
    if (entry) {
      this.pending.delete(requestId);
      entry.resolve(null);
      return;
    }
    this.cancelled.add(requestId);
  }

  /** Immediately terminate all live workers and reject/nullify pending work. */
  terminateAll(): void {
    this.cancelIdleTimer();
    this.poolEpoch += 1;
    for (const slot of this.slots) {
      if (slot.worker) {
        slot.worker.onmessage = null;
        slot.worker.onerror = null;
        try {
          slot.worker.terminate();
        } catch {
          // Ignore termination errors during teardown.
        }
      }
    }
    this.slots.length = 0;
    this.nextWorkerIndex = 0;
    const pendingEntries = [...this.pending.values()];
    this.pending.clear();
    this.cancelled.clear();
    for (const entry of pendingEntries) {
      entry.resolve(null);
    }
  }

  /** Allocate a monotonic request ID for caller-side cancellation tracking. */
  allocateRequestId(): number {
    this.nextRequestId += 1;
    return this.nextRequestId;
  }

  async highlightBlock(
    code: string,
    label: string | undefined,
    requestId = this.allocateRequestId(),
  ): Promise<string | null> {
    const language = resolveHighlightLanguage(label);
    if (!language) return null;

    const cacheKey = `b\0${language}\0${code}`;
    const cached = this.getCached(cacheKey);
    if (typeof cached === "string") return cached;

    const response = await this.dispatch({ id: requestId, kind: "block", code, language });
    if (!response || !response.ok || response.kind !== "block") return null;
    this.setCached(cacheKey, response.html);
    return response.html;
  }

  async highlightLines(
    lines: readonly string[],
    label: string | undefined,
    requestId = this.allocateRequestId(),
  ): Promise<readonly string[] | null> {
    const language = resolveHighlightLanguage(label);
    if (!language) return null;
    if (lines.length === 0) return [];

    const cacheKey = `l\0${language}\0${lines.join("\0")}`;
    const cached = this.getCached(cacheKey);
    if (Array.isArray(cached)) return cached;

    const response = await this.dispatch({ id: requestId, kind: "lines", lines, language });
    if (!response || !response.ok || response.kind !== "lines") return null;
    this.setCached(cacheKey, response.htmlLines);
    return response.htmlLines;
  }

  async highlightIncremental(
    lines: readonly string[],
    label: string | undefined,
    continuation: HighlightContinuationState | null,
    requestId = this.allocateRequestId(),
  ): Promise<{
    htmlLines: string[];
    continuation: HighlightContinuationState | null;
  } | null> {
    const language = resolveHighlightLanguage(label);
    if (!language) return null;
    if (lines.length === 0) return { htmlLines: [], continuation };

    const response = await this.dispatch({
      id: requestId,
      kind: "incremental",
      lines,
      language,
      continuation,
    });
    if (!response || !response.ok || response.kind !== "incremental") return null;
    return { htmlLines: response.htmlLines, continuation: response.continuation };
  }

  private getCached(key: string): string | readonly string[] | undefined {
    const existing = this.cache.get(key);
    if (existing === undefined) return undefined;
    // Refresh recency for LRU ordering.
    this.cache.delete(key);
    this.cache.set(key, existing);
    return existing;
  }

  private setCached(key: string, value: string | readonly string[]): void {
    if (this.cacheLimit <= 0) return;
    if (this.cache.has(key)) {
      this.cache.delete(key);
    } else if (this.cache.size >= this.cacheLimit) {
      const oldestKey = this.cache.keys().next().value;
      if (oldestKey !== undefined) this.cache.delete(oldestKey);
    }
    this.cache.set(key, value);
  }

  private cancelIdleTimer(): void {
    if (this.idleTimer !== null) {
      this.clearTimeoutFn(this.idleTimer);
      this.idleTimer = null;
    }
  }

  private scheduleIdleTeardown(): void {
    if (this.consumerCount > 0 || this.slots.length === 0) return;
    this.cancelIdleTimer();
    this.idleTimer = this.setTimeoutFn(() => {
      this.idleTimer = null;
      if (this.consumerCount === 0 && this.pending.size === 0) {
        this.terminateAll();
      } else if (this.consumerCount === 0) {
        this.scheduleIdleTeardown();
      }
    }, this.idleTtlMs);
  }

  private async ensureWorkerAt(slotIndex: number): Promise<HighlightWorkerLike | null> {
    if (this.workerCreationFailed) return null;
    while (this.slots.length <= slotIndex) {
      this.slots.push({ worker: null, creating: null });
    }
    const slot = this.slots[slotIndex]!;
    if (slot.worker) return slot.worker;
    if (slot.creating) return slot.creating;

    const epoch = this.poolEpoch;
    slot.creating = Promise.resolve()
      .then(() => this.workerFactory())
      .then(
        (worker) => {
          slot.creating = null;
          if (!worker) {
            this.workerCreationFailed = true;
            return null;
          }
          if (epoch !== this.poolEpoch) {
            try {
              worker.terminate();
            } catch {
              // Ignore teardown races.
            }
            return null;
          }
          worker.onmessage = (event) => {
            this.handleWorkerMessage(event.data);
          };
          worker.onerror = () => {
            this.handleWorkerError(slotIndex);
          };
          slot.worker = worker;
          return worker;
        },
        () => {
          slot.creating = null;
          this.workerCreationFailed = true;
          return null;
        },
      );

    return slot.creating;
  }

  private handleWorkerMessage(response: HighlightWorkerResponse): void {
    const entry = this.pending.get(response.id);
    if (!entry) return;
    this.pending.delete(response.id);
    entry.resolve(response);
    if (this.consumerCount === 0 && this.pending.size === 0) {
      this.scheduleIdleTeardown();
    }
  }

  private handleWorkerError(slotIndex: number): void {
    const slot = this.slots[slotIndex];
    if (slot?.worker) {
      slot.worker.onmessage = null;
      slot.worker.onerror = null;
      try {
        slot.worker.terminate();
      } catch {
        // Ignore termination errors on a broken worker.
      }
      slot.worker = null;
    }
    for (const [id, entry] of [...this.pending.entries()]) {
      if (entry.workerIndex === slotIndex) {
        this.pending.delete(id);
        entry.resolve(null);
      }
    }
    if (this.consumerCount === 0 && this.pending.size === 0) {
      this.scheduleIdleTeardown();
    }
  }

  private async dispatch(request: HighlightWorkerRequest): Promise<HighlightWorkerResponse | null> {
    if (this.cancelled.delete(request.id)) return null;
    this.cancelIdleTimer();
    const slotIndex = this.nextWorkerIndex % this.poolSize;
    this.nextWorkerIndex = (this.nextWorkerIndex + 1) % this.poolSize;

    const worker = await this.ensureWorkerAt(slotIndex);
    if (!worker || this.cancelled.delete(request.id)) return null;

    return new Promise<HighlightWorkerResponse | null>((resolve) => {
      this.pending.set(request.id, { workerIndex: slotIndex, resolve });
      try {
        worker.postMessage(request);
      } catch {
        this.pending.delete(request.id);
        resolve(null);
      }
    });
  }
}

let sharedPool: HighlightWorkerPool | null = null;

export function getHighlightWorkerPool(): HighlightWorkerPool {
  sharedPool ??= new HighlightWorkerPool();
  return sharedPool;
}

/** Test-only helper to swap the singleton worker pool (pass `null` to restore default). */
export function setHighlightWorkerPoolForTests(pool: HighlightWorkerPool | null): void {
  sharedPool?.terminateAll();
  sharedPool = pool;
}

/**
 * Asynchronously highlight a complete code block off the main thread.
 * Returns `null` when disabled, unsupported, cancelled, or while pending.
 */
export function useHighlightCode(
  code: string,
  label: string | undefined,
  enabled = true,
): string | null {
  const language = enabled ? resolveHighlightLanguage(label) : undefined;
  const [result, setResult] = React.useState<{
    code: string;
    language: HighlightLanguage;
    html: string;
  } | null>(null);
  const generationRef = React.useRef(0);

  React.useEffect(() => {
    if (!language) return;
    const pool = getHighlightWorkerPool();
    const release = pool.acquire();
    const generation = ++generationRef.current;
    const requestId = pool.allocateRequestId();

    void pool.highlightBlock(code, language, requestId).then((html) => {
      if (generation !== generationRef.current) return;
      if (html !== null) {
        setResult({ code, language, html });
      }
    });

    return () => {
      generationRef.current += 1;
      pool.cancelRequest(requestId);
      release();
    };
  }, [code, language]);

  if (!language || !result || result.code !== code || result.language !== language) {
    return null;
  }
  return result.html;
}

/**
 * Asynchronously highlight an array of lines (e.g. a 50-line diff chunk) off
 * the main thread. Returns `null` while pending or on plain-text fallback.
 */
export function useHighlightLines(
  lines: readonly string[],
  label: string | undefined,
  enabled = true,
): readonly string[] | null {
  const language = enabled ? resolveHighlightLanguage(label) : undefined;
  const linesKey = React.useMemo(() => lines.join("\0"), [lines]);
  const [result, setResult] = React.useState<{
    linesKey: string;
    language: HighlightLanguage;
    htmlLines: readonly string[];
  } | null>(null);
  const generationRef = React.useRef(0);

  React.useEffect(() => {
    if (!language || lines.length === 0) return;
    const pool = getHighlightWorkerPool();
    const release = pool.acquire();
    const generation = ++generationRef.current;
    const requestId = pool.allocateRequestId();

    void pool.highlightLines(lines, language, requestId).then((htmlLines) => {
      if (generation !== generationRef.current) return;
      if (htmlLines !== null) {
        setResult({ linesKey, language, htmlLines });
      }
    });

    return () => {
      generationRef.current += 1;
      pool.cancelRequest(requestId);
      release();
    };
  }, [language, lines, linesKey]);

  if (!language || !result || result.linesKey !== linesKey || result.language !== language) {
    return null;
  }
  return result.htmlLines;
}

export interface IncrementalHighlightResult {
  /** Completed lines with stable per-line HTML (or `null` while awaiting worker). */
  completedLines: readonly { text: string; html: string | null }[];
  /** Incomplete trailing line (no newline received yet), or `null` when closed/empty. */
  trailingLine: string | null;
}

function sharePrefix(existing: readonly string[], next: readonly string[]): boolean {
  if (next.length < existing.length) return false;
  for (let i = 0; i < existing.length; i += 1) {
    if (existing[i] !== next[i]) return false;
  }
  return true;
}

/**
 * Line-stable incremental syntax highlighting for streaming code fences.
 *
 * Sends only newly completed lines plus the previous continuation state to the
 * worker pool so completed line elements retain stable React identity as more
 * text streams in.
 */
export function useIncrementalHighlight(
  code: string,
  label: string | undefined,
  streaming: boolean,
  enabled = true,
): IncrementalHighlightResult {
  const language = enabled ? resolveHighlightLanguage(label) : undefined;

  const { targetCompleted, trailingLine } = React.useMemo(() => {
    const display = code.replace(/\n$/u, "");
    if (streaming) {
      const rawLines = display.split("\n");
      const completed = rawLines.slice(0, -1);
      const trailing = rawLines[rawLines.length - 1] ?? "";
      return {
        targetCompleted: completed,
        trailingLine: trailing.length > 0 ? trailing : null,
      };
    }
    return {
      targetCompleted: display.length > 0 ? display.split("\n") : [],
      trailingLine: null,
    };
  }, [code, streaming]);

  const [highlightedState, setHighlightedState] = React.useState<{
    language: HighlightLanguage;
    texts: readonly string[];
    lines: readonly (string | null)[];
  } | null>(null);
  const [dispatchTick, setDispatchTick] = React.useState(0);

  const committedTextsRef = React.useRef<string[]>([]);
  const continuationRef = React.useRef<HighlightContinuationState | null>(null);
  const languageRef = React.useRef<HighlightLanguage | undefined>(language);
  const inFlightRef = React.useRef(false);
  const generationRef = React.useRef(0);
  const activeRequestIdRef = React.useRef<number | null>(null);

  // Acquire a worker pool lease for the lifetime of this incremental consumer.
  React.useEffect(() => {
    if (!language) return;
    const pool = getHighlightWorkerPool();
    const release = pool.acquire();
    return () => {
      generationRef.current += 1;
      if (activeRequestIdRef.current !== null) {
        pool.cancelRequest(activeRequestIdRef.current);
        activeRequestIdRef.current = null;
      }
      inFlightRef.current = false;
      release();
    };
  }, [language]);

  React.useEffect(() => {
    const pool = getHighlightWorkerPool();

    if (!language) {
      if (committedTextsRef.current.length > 0 || activeRequestIdRef.current !== null) {
        generationRef.current += 1;
        if (activeRequestIdRef.current !== null) {
          pool.cancelRequest(activeRequestIdRef.current);
          activeRequestIdRef.current = null;
        }
        inFlightRef.current = false;
        committedTextsRef.current = [];
        continuationRef.current = null;
        languageRef.current = undefined;
      }
      return;
    }

    const prefixMatches =
      languageRef.current === language && sharePrefix(committedTextsRef.current, targetCompleted);

    if (!prefixMatches) {
      generationRef.current += 1;
      if (activeRequestIdRef.current !== null) {
        pool.cancelRequest(activeRequestIdRef.current);
        activeRequestIdRef.current = null;
      }
      inFlightRef.current = false;
      committedTextsRef.current = [];
      continuationRef.current = null;
      languageRef.current = language;
    }

    if (inFlightRef.current) return;
    const alreadyCommitted = committedTextsRef.current.length;
    if (targetCompleted.length <= alreadyCommitted) return;

    const delta = targetCompleted.slice(alreadyCommitted);
    const generation = generationRef.current;
    const requestId = pool.allocateRequestId();
    activeRequestIdRef.current = requestId;
    inFlightRef.current = true;

    void pool
      .highlightIncremental(delta, language, continuationRef.current, requestId)
      .then((response) => {
        if (generation !== generationRef.current) return;
        activeRequestIdRef.current = null;
        inFlightRef.current = false;
        const nextTexts = [...committedTextsRef.current, ...delta];
        committedTextsRef.current = nextTexts;
        const appendedHtml = response ? response.htmlLines : delta.map(() => null);
        if (response) {
          continuationRef.current = response.continuation;
        }
        setHighlightedState((prev) => {
          const baseLines =
            prev && prev.language === language && sharePrefix(prev.texts, nextTexts)
              ? prev.lines
              : [];
          return {
            language,
            texts: nextTexts,
            lines: [...baseLines, ...appendedHtml],
          };
        });
        setDispatchTick((tick) => tick + 1);
      });
  }, [language, targetCompleted, dispatchTick]);

  const activeHighlightedLines = React.useMemo(() => {
    if (
      !language ||
      !highlightedState ||
      highlightedState.language !== language ||
      !sharePrefix(highlightedState.texts, targetCompleted)
    ) {
      return [];
    }
    return highlightedState.lines;
  }, [highlightedState, language, targetCompleted]);

  const completedLines = React.useMemo(
    () =>
      targetCompleted.map((text, index) => ({
        text,
        html: activeHighlightedLines[index] ?? null,
      })),
    [activeHighlightedLines, targetCompleted],
  );

  return { completedLines, trailingLine };
}
