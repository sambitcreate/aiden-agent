// Host callback bridge so App Proposals (`system.update_restart`) reuse the exact
// protected shutdown/update-restart path registered by `main/index.ts` (unsaved-edit
// flush, active-task dialogs, graceful drain, and Linux DEB/RPM password preparation).

import type { AppUpdateRestartResult } from "../../renderer/shared/app-update.js";

export type ProtectedUpdateRestartHandler = (
  expectedVersion: string,
) => Promise<AppUpdateRestartResult>;

let handler: ProtectedUpdateRestartHandler | null = null;

export function registerProtectedUpdateRestart(fn: ProtectedUpdateRestartHandler): void {
  handler = fn;
}

export async function requestProtectedUpdateRestart(
  expectedVersion: string,
): Promise<AppUpdateRestartResult> {
  if (!handler) {
    return { accepted: false, reason: "unavailable" };
  }
  return handler(expectedVersion);
}
