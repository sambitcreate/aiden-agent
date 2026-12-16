/**
 * Process-wide terminal quit fence.
 *
 * Activated only after pre-shutdown durability gates (such as
 * `prepareComputerUseForQuit`) succeed. Once committed, the fence never resets
 * for the lifetime of the process so lazy subsystems and background startup
 * paths refuse new initialization during teardown.
 */

export interface ProcessQuitFence {
  /** True once application shutdown has committed and can no longer be cancelled. */
  isShutdownCommitted(): boolean;
  /** Permanently marks shutdown as committed. Idempotent. */
  commitProcessShutdown(): void;
}

export function createProcessQuitFence(): ProcessQuitFence {
  let committed = false;
  return {
    isShutdownCommitted(): boolean {
      return committed;
    },
    commitProcessShutdown(): void {
      committed = true;
    },
  };
}

export const processQuitFence = createProcessQuitFence();

export function isShutdownCommitted(): boolean {
  return processQuitFence.isShutdownCommitted();
}

export function commitProcessShutdown(): void {
  processQuitFence.commitProcessShutdown();
}

export type ProcessQuitGateOutcome = { committed: true } | { committed: false; error: unknown };

/**
 * Run the cancellable pre-shutdown durability gate and only then commit the
 * terminal quit fence. A rejected prepare leaves the fence uncommitted so the
 * application and its lazy subsystems remain fully operational.
 */
export async function commitProcessShutdownAfter(
  fence: ProcessQuitFence,
  prepare: () => PromiseLike<void> | void,
): Promise<ProcessQuitGateOutcome> {
  try {
    await prepare();
  } catch (error) {
    return { committed: false, error };
  }
  fence.commitProcessShutdown();
  return { committed: true };
}
