// Plain-TypeScript background queue that serializes non-critical post-turn
// settlement tasks per chatId with bounded retries and exponential backoff.

export const DEFAULT_POST_TURN_MAX_RETRIES = 5;
export const DEFAULT_POST_TURN_BASE_DELAY_MS = 100;
export const DEFAULT_POST_TURN_MAX_DELAY_MS = 5_000;
export const DEFAULT_POST_TURN_DRAIN_TIMEOUT_MS = 5_000;

export interface PostTurnSettlementTaskOptions {
  /** Maximum number of retry attempts after an initial failure (default: 5). */
  maxRetries?: number;
}

export interface PostTurnSettlementQueueOptions {
  /** Default retry limit per task (default: 5). */
  maxRetries?: number;
  /** Initial exponential backoff delay in milliseconds (default: 100). */
  baseDelayMs?: number;
  /** Maximum backoff delay cap in milliseconds (default: 5_000). */
  maxDelayMs?: number;
  /**
   * Injectable sleep for deterministic testing. When an AbortSignal is aborted
   * (e.g. during drain/shutdown), the sleep should resolve promptly.
   */
  sleep?: (ms: number, signal?: AbortSignal) => Promise<void>;
  /** Called when a task attempt fails and will be retried. */
  onRetry?: (info: {
    chatId: string;
    label: string;
    attempt: number;
    maxRetries: number;
    delayMs: number;
    error: unknown;
  }) => void;
  /** Called when a task exhausts all retries and is dropped. */
  onExhausted?: (info: { chatId: string; label: string; attempts: number; error: unknown }) => void;
}

interface QueuedTask {
  readonly label: string;
  readonly run: () => Promise<void> | void;
  readonly maxRetries: number;
}

interface ChatQueueState {
  readonly tasks: QueuedTask[];
  running: boolean;
  activeDrains: number;
  wakeController: AbortController | null;
  drainWaiters: Array<() => void>;
}

/** Exponential backoff for 1-based retry `attempt`: base * 2^(attempt - 1), capped. */
export function postTurnRetryDelayMs(
  attempt: number,
  baseDelayMs = DEFAULT_POST_TURN_BASE_DELAY_MS,
  maxDelayMs = DEFAULT_POST_TURN_MAX_DELAY_MS,
): number {
  const exponent = Math.max(0, Math.min(16, Math.floor(attempt) - 1));
  return Math.min(maxDelayMs, Math.max(0, baseDelayMs) * 2 ** exponent);
}

function defaultSleep(ms: number, signal?: AbortSignal): Promise<void> {
  if (ms <= 0 || signal?.aborted) return Promise.resolve();
  return new Promise<void>((resolve) => {
    let settled = false;
    const finish = () => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      signal?.removeEventListener("abort", finish);
      resolve();
    };
    const timer = setTimeout(finish, ms);
    timer.unref?.();
    signal?.addEventListener("abort", finish, { once: true });
  });
}

export interface PostTurnSettlementQueue {
  enqueue(
    chatId: string,
    label: string,
    task: () => Promise<void> | void,
    options?: PostTurnSettlementTaskOptions,
  ): void;
  drainChat(chatId: string, timeoutMs?: number): Promise<boolean>;
  flushAll(timeoutMs?: number): Promise<boolean>;
  pendingCount(chatId?: string): number;
}

export function createPostTurnSettlementQueue(
  options: PostTurnSettlementQueueOptions = {},
): PostTurnSettlementQueue {
  const defaultMaxRetries = Math.max(
    0,
    Math.floor(options.maxRetries ?? DEFAULT_POST_TURN_MAX_RETRIES),
  );
  const baseDelayMs = options.baseDelayMs ?? DEFAULT_POST_TURN_BASE_DELAY_MS;
  const maxDelayMs = options.maxDelayMs ?? DEFAULT_POST_TURN_MAX_DELAY_MS;
  const sleep = options.sleep ?? defaultSleep;
  const queues = new Map<string, ChatQueueState>();

  function notifyDrained(chatId: string, state: ChatQueueState): void {
    const waiters = state.drainWaiters;
    state.drainWaiters = [];
    if (queues.get(chatId) === state && !state.running && state.tasks.length === 0) {
      queues.delete(chatId);
    }
    for (const wake of waiters) wake();
  }

  async function executeWithRetry(
    chatId: string,
    state: ChatQueueState,
    task: QueuedTask,
  ): Promise<void> {
    let retriesUsed = 0;
    for (;;) {
      try {
        await task.run();
        return;
      } catch (error) {
        if (retriesUsed >= task.maxRetries) {
          try {
            options.onExhausted?.({
              chatId,
              label: task.label,
              attempts: retriesUsed + 1,
              error,
            });
          } catch {
            // Diagnostics callbacks must never break the queue worker.
          }
          return;
        }
        retriesUsed += 1;
        const delayMs = postTurnRetryDelayMs(retriesUsed, baseDelayMs, maxDelayMs);
        try {
          options.onRetry?.({
            chatId,
            label: task.label,
            attempt: retriesUsed,
            maxRetries: task.maxRetries,
            delayMs,
            error,
          });
        } catch {
          // Diagnostics callbacks must never break the queue worker.
        }
        const wakeController = new AbortController();
        state.wakeController = wakeController;
        if (state.activeDrains > 0) {
          // A caller is actively draining this chat: signal immediate wake so
          // retry backoff does not stall deletion, transfer, or shutdown.
          wakeController.abort();
        }
        try {
          await sleep(delayMs, wakeController.signal);
        } finally {
          if (state.wakeController === wakeController) {
            state.wakeController = null;
          }
        }
      }
    }
  }

  function pump(chatId: string, state: ChatQueueState): void {
    if (state.running) return;
    state.running = true;
    void (async () => {
      try {
        while (state.tasks.length > 0) {
          const next = state.tasks.shift()!;
          await executeWithRetry(chatId, state, next);
        }
      } finally {
        state.running = false;
        if (state.tasks.length > 0) {
          pump(chatId, state);
        } else {
          notifyDrained(chatId, state);
        }
      }
    })();
  }

  async function waitForStateDrain(
    chatId: string,
    timeoutMs: number | undefined,
  ): Promise<boolean> {
    const state = queues.get(chatId);
    if (!state || (!state.running && state.tasks.length === 0)) {
      return true;
    }
    state.activeDrains += 1;
    // Expedite any pending backoff sleep so deletion, transfer, or shutdown drains promptly.
    state.wakeController?.abort();
    let wake!: () => void;
    const drainPromise = new Promise<void>((resolve) => {
      wake = resolve;
      state.drainWaiters.push(wake);
    });
    try {
      return await withTimeout(drainPromise, timeoutMs);
    } finally {
      state.activeDrains = Math.max(0, state.activeDrains - 1);
      const index = state.drainWaiters.indexOf(wake);
      if (index >= 0) state.drainWaiters.splice(index, 1);
    }
  }

  async function withTimeout(
    promise: Promise<void>,
    timeoutMs: number | undefined,
  ): Promise<boolean> {
    if (timeoutMs === undefined) {
      await promise;
      return true;
    }
    let timer: ReturnType<typeof setTimeout> | undefined;
    const settled = await Promise.race([
      promise.then(() => true),
      new Promise<boolean>((resolve) => {
        timer = setTimeout(() => resolve(false), Math.max(0, timeoutMs));
      }),
    ]);
    if (timer !== undefined) clearTimeout(timer);
    return settled;
  }

  return {
    enqueue(chatId, label, task, taskOptions) {
      let state = queues.get(chatId);
      if (!state) {
        state = {
          tasks: [],
          running: false,
          activeDrains: 0,
          wakeController: null,
          drainWaiters: [],
        };
        queues.set(chatId, state);
      }
      state.tasks.push({
        label,
        run: task,
        maxRetries: Math.max(0, Math.floor(taskOptions?.maxRetries ?? defaultMaxRetries)),
      });
      pump(chatId, state);
    },

    async drainChat(chatId, timeoutMs = DEFAULT_POST_TURN_DRAIN_TIMEOUT_MS) {
      return waitForStateDrain(chatId, timeoutMs);
    },

    async flushAll(timeoutMs) {
      const deadline = timeoutMs === undefined ? undefined : Date.now() + Math.max(0, timeoutMs);
      while (queues.size > 0) {
        const remaining = deadline === undefined ? undefined : Math.max(0, deadline - Date.now());
        if (remaining !== undefined && remaining <= 0) {
          return false;
        }
        const snapshot = [...queues.keys()];
        const results = await Promise.all(
          snapshot.map((chatId) => waitForStateDrain(chatId, remaining)),
        );
        if (results.some((settled) => !settled)) {
          return false;
        }
      }
      return true;
    },

    pendingCount(chatId) {
      if (chatId !== undefined) {
        const state = queues.get(chatId);
        if (!state) return 0;
        return state.tasks.length + (state.running ? 1 : 0);
      }
      let total = 0;
      for (const state of queues.values()) {
        total += state.tasks.length + (state.running ? 1 : 0);
      }
      return total;
    },
  };
}
