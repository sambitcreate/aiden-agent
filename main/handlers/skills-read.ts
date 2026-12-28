import { createTrustedIpc } from "../platform.js";
import { skillRegistry } from "../services/skill-registry-main.js";
import { asString } from "../shared/guards.js";
import { singleArg } from "../trusted-ipc-core.js";
import { SKILLS_READ_IPC_GROUP } from "./core-lazy-groups.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";

/**
 * Read-only `skills:catalog` handler so opening the skill palette never pulls
 * `phase2.ts` (+2.27 MB: MCP presets/OAuth/Composio, web search pool).
 */
export function registerSkillsReadHandlers(): void {
  bindTrustedIpcGroup(SKILLS_READ_IPC_GROUP, createTrustedIpc(), {
    "skills:catalog": {
      decode: singleArg((workspaceId) => asString(workspaceId, "workspaceId")),
      handle: async (_event, workspaceId) => skillRegistry.catalog(workspaceId),
    },
  });
}
