import { ipcMain } from "../platform.js";
import { skillRegistry } from "../services/skill-registry-main.js";
import { asString } from "../shared/guards.js";

/**
 * Read-only `skills:catalog` handler so opening the skill palette never pulls
 * `phase2.ts` (+2.27 MB: MCP presets/OAuth/Composio, web search pool).
 */
export function registerSkillsReadHandlers(): void {
  ipcMain.handle("skills:catalog", async (_event, workspaceId: unknown) =>
    skillRegistry.catalog(asString(workspaceId, "workspaceId")),
  );
}
