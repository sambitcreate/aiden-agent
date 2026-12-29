// React hooks for off-main-thread syntax highlighting.
//
// Keeps HighlightWorkerPool behind a dynamic import so the main window initial
// JS closure does not eagerly bundle the worker pool class.

import * as React from "react";
import type { HighlightWorkerPool } from "./highlight-worker-pool";
import { resolveHighlightLanguage, type HighlightLanguage } from "./syntax-highlight-languages";
import {
  getLoadedHighlightWorkerPool,
  loadHighlightWorkerPool,
} from "./syntax-highlight-pool-loader";
import type { HighlightContinuationState } from "./syntax-highlight-protocol";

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
    let active = true;
    let activePool: HighlightWorkerPool | null = null;
    let release: (() => void) | null = null;
    let requestId: number | null = null;
    const generation = ++generationRef.current;

    const run = (pool: HighlightWorkerPool) => {
      if (!active || generation !== generationRef.current) return;
      activePool = pool;
      release = pool.acquire();
      requestId = pool.allocateRequestId();
      void pool.highlightBlock(code, language, requestId).then((html) => {
        requestId = null;
        if (!active || generation !== generationRef.current) return;
        if (html !== null) {
          setResult({ code, language, html });
        }
      });
    };

    const existing = getLoadedHighlightWorkerPool();
    if (existing) {
      run(existing);
    } else {
      void loadHighlightWorkerPool()
        .then(run)
        .catch(() => {
          // Stay on plain-text fallback when the lazy pool chunk fails to load.
        });
    }

    return () => {
      active = false;
      generationRef.current += 1;
      if (activePool && requestId !== null) {
        activePool.cancelRequest(requestId);
      }
      release?.();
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
    let active = true;
    let activePool: HighlightWorkerPool | null = null;
    let release: (() => void) | null = null;
    let requestId: number | null = null;
    const generation = ++generationRef.current;

    const run = (pool: HighlightWorkerPool) => {
      if (!active || generation !== generationRef.current) return;
      activePool = pool;
      release = pool.acquire();
      requestId = pool.allocateRequestId();
      void pool.highlightLines(lines, language, requestId).then((htmlLines) => {
        requestId = null;
        if (!active || generation !== generationRef.current) return;
        if (htmlLines !== null) {
          setResult({ linesKey, language, htmlLines });
        }
      });
    };

    const existing = getLoadedHighlightWorkerPool();
    if (existing) {
      run(existing);
    } else {
      void loadHighlightWorkerPool()
        .then(run)
        .catch(() => {
          // Stay on plain-text fallback when the lazy pool chunk fails to load.
        });
    }

    return () => {
      active = false;
      generationRef.current += 1;
      if (activePool && requestId !== null) {
        activePool.cancelRequest(requestId);
      }
      release?.();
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

  const poolRef = React.useRef<HighlightWorkerPool | null>(null);
  const committedTextsRef = React.useRef<string[]>([]);
  const continuationRef = React.useRef<HighlightContinuationState | null>(null);
  const languageRef = React.useRef<HighlightLanguage | undefined>(language);
  const inFlightRef = React.useRef(false);
  const generationRef = React.useRef(0);
  const activeRequestIdRef = React.useRef<number | null>(null);

  // Acquire a worker pool lease for the lifetime of this incremental consumer.
  React.useEffect(() => {
    if (!language) return;
    let active = true;
    let release: (() => void) | null = null;

    const attach = (pool: HighlightWorkerPool) => {
      if (!active) return;
      poolRef.current = pool;
      release = pool.acquire();
      setDispatchTick((tick) => tick + 1);
    };

    const existing = getLoadedHighlightWorkerPool();
    if (existing) {
      poolRef.current = existing;
      release = existing.acquire();
    } else {
      void loadHighlightWorkerPool()
        .then(attach)
        .catch(() => {
          // Stay on plain-text fallback when the lazy pool chunk fails to load.
        });
    }

    return () => {
      active = false;
      generationRef.current += 1;
      const pool = poolRef.current;
      if (pool && activeRequestIdRef.current !== null) {
        pool.cancelRequest(activeRequestIdRef.current);
        activeRequestIdRef.current = null;
      }
      inFlightRef.current = false;
      release?.();
    };
  }, [language]);

  React.useEffect(() => {
    const pool = poolRef.current ?? getLoadedHighlightWorkerPool();

    if (!language) {
      if (committedTextsRef.current.length > 0 || activeRequestIdRef.current !== null) {
        generationRef.current += 1;
        if (pool && activeRequestIdRef.current !== null) {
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

    if (!pool) return;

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
