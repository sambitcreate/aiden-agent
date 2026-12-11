import { configStore } from "./config-store.js";
import { ipcMain } from "../platform.js";
import {
  discoverSkillCandidates,
  discoverSkillCandidatesWithCachedGlobals,
  invalidateSkillDiscoveryCache,
} from "./skills-discovery.js";
import { SkillRegistry } from "./skill-registry.js";
import { AIDEN_APP_SKILL } from "./aiden-app-knowledge.js";
import { AIDEN_ARTIFACTS_SKILL, AIDEN_ARTIFACTS_SKILL_ID } from "./workspace-artifacts/skill.js";
import { AIDEN_HOOKS_SKILL, AIDEN_HOOKS_SKILL_ID } from "./hooks-skill.js";
import { designCanvasSkills } from "./design-canvas/skill.js";
import { designModeEnabled } from "./studio/feature-flags.js";

/** Process-owned registry. Its invocation key is generated once and never leaves main. */
export const skillRegistry = new SkillRegistry({
  listBuiltin: async () => [
    { ...AIDEN_APP_SKILL, stableId: "builtin:aiden-app", source: "builtin", enabled: true },
    {
      ...AIDEN_ARTIFACTS_SKILL,
      stableId: AIDEN_ARTIFACTS_SKILL_ID,
      source: "builtin",
      enabled: true,
    },
    { ...AIDEN_HOOKS_SKILL, stableId: AIDEN_HOOKS_SKILL_ID, source: "builtin", enabled: true },
    // Gone only while AIDEN_DESIGN_MODE=0 turns design mode off.
    ...designCanvasSkills({ designMode: designModeEnabled() }),
  ],
  isEnabled: async () => (await configStore.getSettings()).skillsEnabled !== false,
  getWorkspace: (id) => configStore.getWorkspace(id),
  listConfigured: () => configStore.listSkills(),
  discover: (workspaceRoot) => discoverSkillCandidates(workspaceRoot),
  discoverWithCachedGlobals: (workspaceRoot) =>
    discoverSkillCandidatesWithCachedGlobals(workspaceRoot),
  onInvalidate: invalidateSkillDiscoveryCache,
});

/** Broadcast explicit skill mutations to renderer windows (never called on disabled read paths). */
export function publishSkillsChanged(): void {
  ipcMain.broadcast("skills:changed", {});
}

import { registerLoadedSubsystem } from "../loaded-subsystems.js";
registerLoadedSubsystem("skillRegistry", skillRegistry);
