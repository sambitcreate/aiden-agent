import { ipcMain } from "../platform.js";
import { configStore } from "./config-store.js";
import { assertManagedWorktreeAdmission } from "./managed-worktree-admission.js";
import { selectedMcpServers } from "./mcp-selection.js";
import { listScheduledScripts } from "./schedule-script.js";
import { scheduleService } from "./schedule-service.js";
import {
  nextScheduledRuns,
  scheduleStore,
  systemTimezone,
  validateTimezone,
} from "./schedule-store.js";
import { scheduledSettingsPatch } from "./scheduled-settings-core.js";
import { createScheduledTaskApplicationService } from "./scheduled-task-application-service.js";
import { webSearchService } from "./web-search-main.js";
import { assertWorkspaceFolderPresent } from "./workspace-folder-presence.js";

export const scheduledTaskApplicationService = createScheduledTaskApplicationService({
  store: scheduleStore,
  service: scheduleService,
  getSettings: () => configStore.getSettings(),
  setSettings: (patch) => configStore.setSettings(patch),
  getWorkspace: (id) => configStore.getWorkspace(id),
  assertWorkspaceReady: async (workspace) => {
    await assertWorkspaceFolderPresent(workspace);
    await assertManagedWorktreeAdmission(workspace);
  },
  listMcpServers: () => configStore.listMcpServers(),
  webSearchAvailability: () => webSearchService.availability(),
  validateMcpSelection: (configured, selected, workspaceId) => {
    selectedMcpServers(configured, selected, { workspaceId });
  },
  listScripts: listScheduledScripts,
  nextRuns: nextScheduledRuns,
  systemTimezone,
  validateTimezone,
  settingsPatch: (input) => scheduledSettingsPatch(input, validateTimezone),
  notifyChanged: (payload) => ipcMain.broadcast("schedule:updated", payload),
  // Loaded on use: follow-through reaches the chat runtime.
  chatCheckBacksChanged: async (enabled) =>
    (await import("./follow-through/follow-through-main.js")).chatCheckBacksSwitched(enabled),
});
