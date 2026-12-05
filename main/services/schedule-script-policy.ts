import path from "node:path";
import type { ScheduledTaskTrigger } from "../../renderer/shared/scheduled-task-trigger.js";

export interface ScheduledScriptIdentity {
  path: string;
  device: string;
  inode: string;
}

/** Device-local consent. Contents and imported dependencies are deliberately not pinned. */
export interface ScheduledScriptBinding {
  version: 1;
  environment: "agent-shell-v1";
  location: "workspace" | "global";
  /** Lexical selection, rechecked against the canonical root and file. */
  selection: string;
  root: ScheduledScriptIdentity;
  file: ScheduledScriptIdentity;
  workspace?: ScheduledScriptIdentity;
}

export const SCRIPT_REVIEW_REQUIRED =
  "Review and save this script task again to approve its current file, location and environment. Atomic file replacement also requires review.";

function containsControls(value: string): boolean {
  return [...value].some(
    (character) => character.charCodeAt(0) < 32 || character.charCodeAt(0) === 127,
  );
}

function identity(value: unknown): value is ScheduledScriptIdentity {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const item = value as Record<string, unknown>;
  return (
    typeof item.path === "string" &&
    path.isAbsolute(item.path) &&
    item.path.length <= 4096 &&
    !containsControls(item.path) &&
    typeof item.device === "string" &&
    /^\d{1,30}$/u.test(item.device) &&
    typeof item.inode === "string" &&
    /^\d{1,30}$/u.test(item.inode)
  );
}

export function normalizeScheduledScriptBinding(
  value: unknown,
): ScheduledScriptBinding | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const item = value as Record<string, unknown>;
  if (
    item.version !== 1 ||
    item.environment !== "agent-shell-v1" ||
    (item.location !== "workspace" && item.location !== "global") ||
    typeof item.selection !== "string" ||
    !path.isAbsolute(item.selection) ||
    item.selection.length > 4096 ||
    containsControls(item.selection) ||
    !identity(item.root) ||
    !identity(item.file) ||
    (item.workspace !== undefined && !identity(item.workspace)) ||
    (item.location === "workspace" && item.workspace === undefined)
  ) {
    return undefined;
  }
  const relative = path.relative(item.root.path, item.file.path);
  if (
    !relative ||
    relative === ".." ||
    relative.startsWith(`..${path.sep}`) ||
    path.isAbsolute(relative)
  ) {
    return undefined;
  }
  return {
    version: 1,
    environment: "agent-shell-v1",
    location: item.location,
    selection: item.selection,
    root: { ...item.root },
    file: { ...item.file },
    ...(item.workspace ? { workspace: { ...item.workspace } } : {}),
  };
}

export function scriptLocationLabel(binding: ScheduledScriptBinding): string {
  return `${binding.location === "workspace" ? "Workspace" : "Global"} .aiden/scripts`;
}

/**
 * The script name a scheduled task executes, if any: either a `mode: "script"`
 * task's `script` or a script-watch trigger's `trigger.source.script`.
 */
export function scheduledTaskScriptName(task: {
  mode: string;
  script?: string;
  trigger?: ScheduledTaskTrigger | null;
}): string | undefined {
  if (task.mode === "script") return task.script ?? "";
  if (task.trigger?.kind === "watch" && task.trigger.source.type === "script") {
    return task.trigger.source.script;
  }
  return undefined;
}
