/**
 * Electron-free ordered teardown registry for main-process shutdown.
 *
 * Executes registered cleanup steps in ascending numeric `order` phases,
 * supports parallel groups within a phase, enforces per-step deadlines via
 * `withDeadline`, absorbs late registrations during and after `runAll()`, and
 * lets final flush steps wait for any previously abandoned (timed-out) steps.
 */

import { type DeadlineOutcome, withDeadline } from "./services/quit-barrier.js";

export const TEARDOWN_ORDER = {
  /** Detach listeners, close lazy IPC admission, stop keep-awake/goals. */
  LISTENERS: 0,
  /** Stop storage cleanup and live voice sessions. */
  STORAGE_AND_VOICE: 10,
  /** Abort and settle parent LLM generations. */
  GENERATIONS: 20,
  /** Stop follow-through jobs, background subagents, and design canvas views. */
  BACKGROUND_WORK: 30,
  /** Tear down subagent runtime and flush helper transcripts. */
  SUBAGENTS: 40,
  /** Flush spending, usage limits, usage store, and analytics. */
  ACCOUNTING_AND_ANALYTICS: 50,
  /** Finalize packaged subagent soak quit receipt (may abort remaining phases). */
  SOAK_RECEIPT: 60,
  /** Stop Remote Access and settle active connections. */
  REMOTE_ACCESS: 70,
  /** Synchronous application cleanup. */
  SYNC_CLEANUP: 80,
  /** Drain lazy Bot startup registrations before parallel subsystem teardown. */
  BOT_STARTUP_DRAIN: 85,
  /** Parallel subsystem teardown (Bot runtime, browser, devices, MCP, etc.). */
  PARALLEL_SUBSYSTEMS: 90,
  /** Final diagnostic flushes after abandoned steps settle, plus cache clearing. */
  FINAL_FLUSH: 100,
} as const;

export interface TeardownStepInfo {
  readonly order: number;
  readonly scope: string;
  readonly label: string;
  readonly budgetMs?: number;
  readonly parallelGroup?: string;
  readonly afterAbandonedSteps?: boolean;
}

export interface TeardownStepOptions {
  /** Numeric phase; lower numbers run first. */
  order: number;
  /** Optional logging scope (defaults to `"main"`). */
  scope?: string;
  /** Human-readable step label for timeout/failure logs and ceiling reporting. */
  label: string;
  /** Optional per-step deadline in milliseconds (enforced via `withDeadline`). */
  budgetMs?: number;
  /**
   * Optional parallel group name within the same numeric `order` phase.
   * Steps sharing the same `order` and `parallelGroup` run concurrently via
   * `Promise.all`; steps without a `parallelGroup` run serially in registration order.
   */
  parallelGroup?: string;
  /**
   * Wait for any earlier timed-out (abandoned) steps to settle before executing
   * this step. Use `abandonedSettleMs` to cap that wait in production.
   */
  afterAbandonedSteps?: boolean;
  /** Optional cap in ms when waiting for abandoned steps before running this step. */
  abandonedSettleMs?: number;
  /** Optional callback invoked with the step's `DeadlineOutcome`. */
  onOutcome?: (outcome: DeadlineOutcome<void>) => void;
  /** The teardown work to execute. */
  run: () => PromiseLike<void> | void;
}

export interface TeardownRegistryHooks {
  onStepStart?: (step: TeardownStepInfo) => void;
  onStepFinish?: (step: TeardownStepInfo, outcome: DeadlineOutcome<void>) => void;
}

export interface TeardownRunResult {
  readonly completed: boolean;
  readonly aborted: boolean;
}

export interface TeardownRegistry {
  /**
   * Register a teardown step.
   * - Before `runAll()`: queued for ordered execution.
   * - During `runAll()`: inserted into the active queue so it runs before `runAll()` finishes.
   * - After `runAll()`: drained sequentially on the tail promise.
   * Returns an idempotent unregister function (no-op once the step has started).
   */
  register(step: TeardownStepOptions): () => void;
  /** Attach or replace lifecycle hooks for step start/finish reporting. */
  setHooks(hooks: TeardownRegistryHooks): void;
  /** Execute all registered teardown steps in ascending `order`. Idempotent / single-flight. */
  runAll(): Promise<TeardownRunResult>;
  /**
   * Wait for `runAll()` and any late-registered tail steps chained to it to
   * finish, including steps registered while this wait is already in progress.
   * Resolves immediately if `runAll()` has not started yet.
   */
  whenDrained(): Promise<void>;
  /** Stop executing further phases after the current step finishes (e.g. fail-closed exit). */
  abort(): void;
  /** Number of steps currently queued and not yet started. */
  pendingCount(): number;
}

interface InternalStep {
  readonly seq: number;
  readonly order: number;
  readonly scope: string;
  readonly label: string;
  readonly budgetMs?: number;
  readonly parallelGroup?: string;
  readonly afterAbandonedSteps: boolean;
  readonly abandonedSettleMs?: number;
  readonly onOutcome?: (outcome: DeadlineOutcome<void>) => void;
  readonly run: () => PromiseLike<void> | void;
}

function compareSteps(a: InternalStep, b: InternalStep): number {
  if (a.order !== b.order) return a.order - b.order;
  return a.seq - b.seq;
}

function invokeObserver(observer: (() => void) | undefined): void {
  if (!observer) return;
  try {
    observer();
  } catch {
    // Reporting hooks and outcome callbacks must never abort teardown.
  }
}

export function createTeardownRegistry(initialHooks: TeardownRegistryHooks = {}): TeardownRegistry {
  let hooks: TeardownRegistryHooks = { ...initialHooks };
  let nextSeq = 0;
  let state: "idle" | "running" | "done" = "idle";
  let aborted = false;
  const pendingQueue: InternalStep[] = [];
  const abandonedPromises = new Set<Promise<void>>();
  let runPromise: Promise<TeardownRunResult> | undefined;
  let tailPromise: Promise<void> = Promise.resolve();

  async function waitForAbandonedSteps(capMs?: number): Promise<void> {
    if (abandonedPromises.size === 0) return;
    const snapshot = [...abandonedPromises];
    if (capMs === undefined) {
      await Promise.allSettled(snapshot);
      return;
    }
    await withDeadline(() => Promise.allSettled(snapshot), capMs);
  }

  async function executeStep(step: InternalStep): Promise<void> {
    if (step.afterAbandonedSteps) {
      await waitForAbandonedSteps(step.abandonedSettleMs);
    }
    const info: TeardownStepInfo = {
      order: step.order,
      scope: step.scope,
      label: step.label,
      budgetMs: step.budgetMs,
      parallelGroup: step.parallelGroup,
      afterAbandonedSteps: step.afterAbandonedSteps,
    };
    invokeObserver(() => hooks.onStepStart?.(info));
    let outcome: DeadlineOutcome<void>;
    if (step.budgetMs === undefined) {
      try {
        await step.run();
        outcome = { status: "fulfilled", value: undefined };
      } catch (error) {
        outcome = { status: "rejected", error };
      }
    } else {
      let settled = false;
      const workPromise = Promise.resolve()
        .then(() => step.run())
        .then(
          () => {
            settled = true;
          },
          (error: unknown) => {
            settled = true;
            throw error;
          },
        );
      // Prevent unhandled rejection if the work rejects after its deadline expires.
      workPromise.catch(() => undefined);
      outcome = await withDeadline(() => workPromise, step.budgetMs);
      if (outcome.status === "timed-out" && !settled) {
        const tracked = workPromise.catch(() => undefined);
        abandonedPromises.add(tracked);
        void tracked.finally(() => {
          abandonedPromises.delete(tracked);
        });
      }
    }
    invokeObserver(() => hooks.onStepFinish?.(info, outcome));
    invokeObserver(() => step.onOutcome?.(outcome));
  }

  function insertPending(step: InternalStep): void {
    let index = pendingQueue.length;
    while (index > 0 && compareSteps(pendingQueue[index - 1]!, step) > 0) {
      index -= 1;
    }
    pendingQueue.splice(index, 0, step);
  }

  function takeNextBatch(): InternalStep[] {
    pendingQueue.sort(compareSteps);
    const first = pendingQueue.shift();
    if (!first) return [];
    if (first.parallelGroup === undefined) return [first];
    const batch: InternalStep[] = [first];
    for (let index = 0; index < pendingQueue.length; ) {
      const candidate = pendingQueue[index];
      if (
        candidate !== undefined &&
        candidate.order === first.order &&
        candidate.parallelGroup === first.parallelGroup
      ) {
        batch.push(candidate);
        pendingQueue.splice(index, 1);
      } else {
        index += 1;
      }
    }
    return batch;
  }

  async function drainActiveQueue(): Promise<TeardownRunResult> {
    while (!aborted && pendingQueue.length > 0) {
      const batch = takeNextBatch();
      if (batch.length === 1) {
        await executeStep(batch[0]!);
      } else if (batch.length > 1) {
        await Promise.all(batch.map((step) => executeStep(step)));
      }
    }
    state = "done";
    return { completed: !aborted, aborted };
  }

  return {
    register(step: TeardownStepOptions): () => void {
      const internal: InternalStep = {
        seq: nextSeq++,
        order: step.order,
        scope: step.scope ?? "main",
        label: step.label,
        budgetMs: step.budgetMs,
        parallelGroup: step.parallelGroup,
        afterAbandonedSteps: step.afterAbandonedSteps === true,
        abandonedSettleMs: step.abandonedSettleMs,
        onOutcome: step.onOutcome,
        run: step.run,
      };
      if (state === "done") {
        if (!aborted) {
          tailPromise = tailPromise.then(() => executeStep(internal));
        }
        return () => undefined;
      }
      // Insert by numeric order into the active queue; late registrations made
      // while a later phase is running execute in order before any remaining
      // queued phases, and FIFO within the same order.
      insertPending(internal);
      return () => {
        const index = pendingQueue.indexOf(internal);
        if (index >= 0) pendingQueue.splice(index, 1);
      };
    },
    setHooks(nextHooks: TeardownRegistryHooks): void {
      hooks = { ...nextHooks };
    },
    runAll(): Promise<TeardownRunResult> {
      if (runPromise) return runPromise;
      state = "running";
      const activeRun = drainActiveQueue();
      tailPromise = activeRun.then(() => undefined);
      runPromise = activeRun;
      return activeRun;
    },
    async whenDrained(): Promise<void> {
      // Loop until the tail promise stops changing, so steps registered while
      // the tail is draining are also awaited before quit.
      for (;;) {
        const tail = tailPromise;
        await tail;
        if (tail === tailPromise) return;
      }
    },
    abort(): void {
      aborted = true;
    },
    pendingCount(): number {
      return pendingQueue.length;
    },
  };
}

export const processTeardownRegistry = createTeardownRegistry();

export function registerTeardownStep(step: TeardownStepOptions): () => void {
  return processTeardownRegistry.register(step);
}
