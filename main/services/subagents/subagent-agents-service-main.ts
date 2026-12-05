// Electron main singleton owning the custom Markdown subagent service (Slice C1).

import { app } from "electron";
import { workspaceApplicationService } from "../workspace-application-service-main.js";
import {
  createSubagentAgentsService,
  type SubagentAgentsService,
} from "./subagent-agents-service.js";

let service: SubagentAgentsService | undefined;

export function getSubagentAgentsService(): SubagentAgentsService {
  if (!service) {
    service = createSubagentAgentsService({
      profileRoot: () => app.getPath("userData"),
      homeDir: () => app.getPath("home"),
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

export async function initializeSubagentAgentsService(): Promise<SubagentAgentsService> {
  const current = getSubagentAgentsService();
  try {
    await current.load();
  } catch {
    // Fail-closed: trustStore.hasReadError blocks custom agent execution until repaired.
  }
  return current;
}
