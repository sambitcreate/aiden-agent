import * as fsp from "node:fs/promises";
import * as path from "node:path";
import { parseGoalRecords } from "../../../renderer/shared/goal.js";
import { peekLoadedSubsystem } from "../../loaded-subsystems.js";
import { isRecord } from "../../shared/guards.js";

const FOLLOW_THROUGH_STATE_FILE = "state.json";
const MAX_FOLLOW_THROUGH_BYTES = 16 * 1024 * 1024;

/**
 * Fail-closed check for whether persisted keep-going goals may exist on disk,
 * without loading `follow-through-main.ts` or `goal-main.ts`.
 * Returns `false` only when `goalLoop` is unloaded and `follow-through/state.json`
 * is absent (`ENOENT`) or readable JSON with zero saved goals.
 */
export async function hasPersistedGoals(userDataPath: string): Promise<boolean> {
  if (peekLoadedSubsystem("goalLoop") !== undefined) return true;
  const target = path.join(userDataPath, "follow-through", FOLLOW_THROUGH_STATE_FILE);
  try {
    const stat = await fsp.lstat(target);
    if (stat.isSymbolicLink() || !stat.isFile() || stat.size > MAX_FOLLOW_THROUGH_BYTES) {
      return true;
    }
    const raw = await fsp.readFile(target, "utf8");
    const parsed: unknown = JSON.parse(raw);
    if (!isRecord(parsed) || parsed.version !== 1) return true;
    return parseGoalRecords(parsed.goals).length > 0;
  } catch (error) {
    return (error as NodeJS.ErrnoException | undefined)?.code !== "ENOENT";
  }
}
