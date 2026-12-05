// Electron main singleton owning the trusted WATCHDOG.md service (Slice B4).

import { app } from "electron";
import { workspaceApplicationService } from "../../workspace-application-service-main.js";
import {
  createSubagentWatchdogService,
  type SubagentWatchdogService,
} from "./subagent-watchdog-trust.js";

let service: SubagentWatchdogService | undefined;

export function getSubagentWatchdogService(): SubagentWatchdogService {
  if (!service) {
    service = createSubagentWatchdogService({
      profileRoot: () => app.getPath("userData"),
      listWorkspaces: async () =>
        (await workspaceApplicationService.list()).flatMap((ws) =>
          ws.folderPath && !ws.noWorkspace
            ? [{ id: ws.id, name: ws.name, folderPath: ws.folderPath }]
            : [],
        ),
    });
  }
  return service;
}

export async function initializeSubagentWatchdogService(): Promise<SubagentWatchdogService> {
  const current = getSubagentWatchdogService();
  try {
    await current.load();
  } catch {
    // Fail-closed: trustStore.hasReadError prevents untrusted WATCHDOG.md injection until repaired.
  }
  return current;
}
