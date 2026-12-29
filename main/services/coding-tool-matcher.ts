import { Worker } from "node:worker_threads";
import { closeForegroundResource } from "./foreground-read-scope.js";
import { createRequire } from "node:module";
import {
  CODING_GLOB_ENGINE_SOURCE,
  type CodingGlobRequest,
  type CodingGlobReply,
  type CodingGlobTask,
} from "./coding-tool-glob-worker.js";

// Fixed code, with all model input passed as data. Keeping this self-contained
// also works in the packaged Electron main bundle without a worker asset loader.
const POOL_WORKER_SOURCE = `
const { parentPort, workerData } = require('node:worker_threads');
${CODING_GLOB_ENGINE_SOURCE}
let activeKind = null;
let activeRegex = null;
let activeGlobStep = null;

parentPort.on('message', (msg) => {
  try {
    if (msg.type === 'reset') {
      activeKind = null;
      activeRegex = null;
      activeGlobStep = null;
      return;
    }
    if (msg.type === 'init') {
      activeKind = null;
      activeRegex = null;
      activeGlobStep = null;
      if (msg.kind === 'glob') {
        const session = __createCodingGlobSession(msg.pattern);
        activeGlobStep = session.globStep;
        activeKind = 'glob';
        parentPort.postMessage({ id: msg.id, result: session.seeds });
      } else {
        activeRegex = new RegExp(msg.pattern, msg.flags || "");
        activeKind = 'grep';
        parentPort.postMessage({ id: msg.id, result: [] });
      }
      return;
    }
    if (msg.type === 'step') {
      if (activeKind === 'glob') {
        parentPort.postMessage({ id: msg.id, result: activeGlobStep(msg.request) });
      } else if (activeKind === 'grep') {
        const { texts, limit } = msg.request;
        let found = 0;
        for (let text = 0; text < texts.length && found < limit; text++) {
          const hits = [];
          const lines = texts[text].split('\\n');
          // A final newline ends the last line; it does not start another.
          if (lines[lines.length - 1] === '') lines.pop();
          for (let i = 0; i < lines.length && found < limit; i++) {
            if (activeRegex.test(lines[i])) {
              found++;
              hits.push({ text, line: i + 1, preview: lines[i].trim().slice(0, 200) });
            }
          }
          // Sent per text, so they survive if a later text runs out of time.
          if (hits.length) parentPort.postMessage({ id: msg.id, hits });
        }
        parentPort.postMessage({ id: msg.id });
      } else {
        parentPort.postMessage({ id: msg.id, error: 'Matcher is not initialized.' });
      }
    }
  } catch (error) {
    activeKind = null;
    activeRegex = null;
    activeGlobStep = null;
    parentPort.postMessage({
      id: msg.id,
      error: error && error.message ? error.message : String(error),
    });
  }
});
`;

export interface CodingGrepHit {
  /** Index into the texts of this step. */
  text: number;
  /** 1-based. */
  line: number;
  preview: string;
}

/**
 * Whole texts go to the worker: copying one string is far cheaper than copying
 * its lines. `hits` fills up text by text and is also the result; pass one in to
 * keep what was found when the search is cut off.
 */
export function withCodingToolMatcher<T>(
  kind: "grep",
  pattern: string,
  deadline: number,
  signal: AbortSignal | undefined,
  run: (
    match: (texts: string[], limit: number, hits?: CodingGrepHit[]) => Promise<CodingGrepHit[]>,
  ) => Promise<T>,
  flags = "",
): Promise<T> {
  return withWorker(
    kind,
    pattern,
    deadline,
    signal,
    (send) =>
      run(async (texts, limit, hits = []) => {
        await send({ texts, limit }, hits);
        return hits;
      }),
    flags,
  );
}

export function withCodingToolGlob<T>(
  pattern: string,
  deadline: number,
  signal: AbortSignal | undefined,
  run: (
    seeds: CodingGlobTask[],
    step: (request: CodingGlobRequest) => Promise<CodingGlobReply>,
  ) => Promise<T>,
): Promise<T> {
  return withWorker("glob", pattern, deadline, signal, (send, ready) =>
    run(ready as CodingGlobTask[], (request) => send(request) as Promise<CodingGlobReply>),
  );
}

export class CodingToolMatchTimeout extends Error {}

const MAX_ACTIVE_MATCHERS = 4;
const MAX_WARM_WORKERS = 2;
const WORKER_IDLE_REAP_MS = 30_000;

interface PooledWorker {
  worker: Worker;
  idleTimer: NodeJS.Timeout | undefined;
  broken: boolean;
  onError?: (error: Error) => void;
  onExit?: () => void;
}

let activeMatchers = 0;
let nextRequestId = 0;
let minimatchPath: string | undefined;
const idlePool: PooledWorker[] = [];

function resolveMinimatchPath(): string {
  return (minimatchPath ??= createRequire(import.meta.url).resolve("minimatch"));
}

function removeFromPool(entry: PooledWorker): void {
  const index = idlePool.indexOf(entry);
  if (index !== -1) idlePool.splice(index, 1);
  if (entry.idleTimer) {
    clearTimeout(entry.idleTimer);
    entry.idleTimer = undefined;
  }
}

function createPooledWorker(): PooledWorker {
  const worker = new Worker(POOL_WORKER_SOURCE, {
    eval: true,
    execArgv: [],
    workerData: { minimatchPath: resolveMinimatchPath() },
    resourceLimits: { maxOldGenerationSizeMb: 32 },
  });
  const entry: PooledWorker = { worker, idleTimer: undefined, broken: false };
  worker.on("error", (error) => {
    entry.broken = true;
    removeFromPool(entry);
    entry.onError?.(error);
  });
  worker.on("exit", () => {
    entry.broken = true;
    removeFromPool(entry);
    entry.onExit?.();
  });
  return entry;
}

function acquireWorker(): PooledWorker {
  while (idlePool.length > 0) {
    const entry = idlePool.pop()!;
    if (entry.idleTimer) {
      clearTimeout(entry.idleTimer);
      entry.idleTimer = undefined;
    }
    if (entry.broken) continue;
    entry.worker.ref();
    return entry;
  }
  return createPooledWorker();
}

function releaseIdleWorker(entry: PooledWorker): void {
  if (entry.broken || idlePool.length >= MAX_WARM_WORKERS) return;
  entry.worker.postMessage({ type: "reset" });
  entry.worker.unref();
  idlePool.push(entry);
  entry.idleTimer = setTimeout(() => {
    entry.idleTimer = undefined;
    removeFromPool(entry);
    entry.broken = true;
    void entry.worker.terminate().catch(() => undefined);
  }, WORKER_IDLE_REAP_MS);
  entry.idleTimer.unref();
}

/** Terminate any idle pooled search workers immediately (for shutdown or tests). */
export async function disposeCodingToolMatcherPool(): Promise<void> {
  const entries = idlePool.splice(0, idlePool.length);
  await Promise.allSettled(
    entries.map(async (entry) => {
      if (entry.idleTimer) {
        clearTimeout(entry.idleTimer);
        entry.idleTimer = undefined;
      }
      entry.broken = true;
      await entry.worker.terminate();
    }),
  );
}

/** One sequential matcher per search; tainted workers terminate before capacity is released. */
async function withWorker<T>(
  kind: "grep" | "glob",
  pattern: string,
  deadline: number,
  signal: AbortSignal | undefined,
  run: (
    send: (request: unknown, hits?: CodingGrepHit[]) => Promise<unknown>,
    ready: unknown,
  ) => Promise<T>,
  flags = "",
): Promise<T> {
  signal?.throwIfAborted();
  if (activeMatchers >= MAX_ACTIVE_MATCHERS) {
    throw new Error("File searches are busy; try again shortly.");
  }
  activeMatchers++;
  let entry: PooledWorker;
  try {
    entry = acquireWorker();
  } catch (error) {
    activeMatchers--;
    throw error;
  }
  const { worker } = entry;
  let failure: Error | undefined;
  let tainted = false;
  let inFlight = false;
  let rejectPending: ((error: Error) => void) | undefined;
  const failed = (error: Error) => {
    failure = error;
    rejectPending?.(error);
  };
  let termination: Promise<number> | undefined;
  const terminate = () => {
    tainted = true;
    entry.broken = true;
    return (termination ??= worker.terminate());
  };
  const abortWorker = () => {
    failed(signal?.reason ?? new Error("File search cancelled."));
    void terminate().catch(failed);
  };
  signal?.addEventListener("abort", abortWorker, { once: true });
  const lifetimeTimer = setTimeout(
    () => {
      failed(new CodingToolMatchTimeout());
      void terminate().catch(failed);
    },
    Math.max(0, deadline - Date.now()),
  );
  entry.onError = (error) => {
    tainted = true;
    failed(error);
  };
  entry.onExit = () => {
    tainted = true;
    failed(new Error("File search matcher exited."));
  };
  const sendRequest = (
    payload:
      | { type: "init"; kind: "grep" | "glob"; pattern: string; flags?: string }
      | { type: "step"; request: unknown },
    hits?: CodingGrepHit[],
  ) =>
    new Promise<unknown>((resolve, reject) => {
      if (failure) return reject(failure);
      if (signal?.aborted) return reject(signal.reason ?? new Error("File search cancelled."));
      const remaining = deadline - Date.now();
      if (remaining <= 0) return reject(new CodingToolMatchTimeout());
      const requestId = ++nextRequestId;
      inFlight = true;
      const finish = (error?: Error, result?: unknown) => {
        clearTimeout(timer);
        worker.off("message", message);
        signal?.removeEventListener("abort", abort);
        rejectPending = undefined;
        inFlight = false;
        if (error) reject(error);
        else resolve(result);
      };
      const abort = () => {
        tainted = true;
        finish(signal?.reason ?? new Error("File search cancelled."));
      };
      const message = (reply: {
        id?: number;
        error?: string;
        hits?: CodingGrepHit[];
        result?: unknown;
      }) => {
        if (reply.id !== requestId) return;
        if (reply.hits) {
          hits?.push(...reply.hits);
          return;
        }
        finish(
          reply.error
            ? new Error(
                `Invalid ${kind === "grep" ? "regular expression" : "glob"}: ${reply.error}`,
              )
            : undefined,
          reply.result,
        );
      };
      const timer = setTimeout(() => {
        void terminate().catch(() => undefined);
        finish(new CodingToolMatchTimeout());
      }, remaining);
      rejectPending = (error) => finish(error);
      worker.on("message", message);
      signal?.addEventListener("abort", abort, { once: true });
      worker.postMessage({ ...payload, id: requestId });
    });
  try {
    const ready = await sendRequest({ type: "init", kind, pattern, ...(flags ? { flags } : {}) });
    return await run((request, hits) => sendRequest({ type: "step", request }, hits), ready);
  } finally {
    clearTimeout(lifetimeTimer);
    signal?.removeEventListener("abort", abortWorker);
    entry.onError = undefined;
    entry.onExit = undefined;
    try {
      if (inFlight || tainted || entry.broken || idlePool.length >= MAX_WARM_WORKERS) {
        await closeForegroundResource({
          close: async () => {
            await terminate();
          },
        });
      } else {
        releaseIdleWorker(entry);
      }
    } finally {
      activeMatchers--;
    }
  }
}
