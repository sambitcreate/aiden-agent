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

const processQuitFence = createProcessQuitFence();

export function isShutdownCommitted(): boolean {
  return processQuitFence.isShutdownCommitted();
}

export function commitProcessShutdown(): void {
  processQuitFence.commitProcessShutdown();
}
