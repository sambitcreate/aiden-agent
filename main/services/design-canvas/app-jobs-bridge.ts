// Tiny bridge between main/index.ts (follow-through / startup process recovery)
// and main/services/design-canvas/main.ts so main/index.ts never eagerly imports
// the design-canvas subsystem at startup.
import type { DesignJobView } from "../follow-through/background-jobs.js";
import type { ProcessRow } from "../follow-through/listening-ports.js";
import type { DesignAppJobs } from "./app-server/app-server-main.js";

export interface DesignAppOwners {
  ownedPids(rows: readonly ProcessRow[]): ReadonlySet<number>;
  terminalShellPids(): readonly number[];
}

let connectedJobs: DesignAppJobs | undefined;
let connectedOwners: DesignAppOwners | undefined;
const designJobListeners = new Set<(view: DesignJobView) => void>();
let settleRecovery: (ready: boolean) => void = () => undefined;

export const designAppRecovery = new Promise<boolean>((resolve) => {
  settleRecovery = resolve;
});

export function connectDesignAppJobs(source: {
  jobs: DesignAppJobs;
  onJobChange(listener: (view: DesignJobView) => void): () => void;
  ownedPids(rows: readonly ProcessRow[]): ReadonlySet<number>;
  terminalShellPids(): readonly number[];
}): void {
  if (connectedJobs) return;
  connectedJobs = source.jobs;
  connectedOwners = {
    ownedPids: (rows) => source.ownedPids(rows),
    terminalShellPids: () => source.terminalShellPids(),
  };
  source.onJobChange((view) => {
    for (const listener of designJobListeners) listener(view);
  });
}

/** Startup reaped (or failed to reap) the last session's processes; apps start only after true. */
export function designAppRecoveryDone(ready: boolean): void {
  settleRecovery(ready);
}

export function getConnectedDesignAppJobs(): DesignAppJobs | undefined {
  return connectedJobs;
}

export function getConnectedDesignAppOwners(): DesignAppOwners | undefined {
  return connectedOwners;
}

export function subscribeDesignAppJobChanges(listener: (view: DesignJobView) => void): () => void {
  designJobListeners.add(listener);
  return () => designJobListeners.delete(listener);
}
