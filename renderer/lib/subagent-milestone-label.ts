import type { SubagentMilestoneKind } from "../shared/subagent-runs";

const SUBAGENT_MILESTONE_LABELS: Record<SubagentMilestoneKind, string> = {
  reading: "Read a file",
  listing: "Looked in a folder",
  matching: "Found files by name",
  searching: "Searched the files",
  inspecting: "Used a tool",
  composing: "Wrote its report",
  verifying: "Verified the work",
  workflow_started: "Started workflow lane",
  stage_completed: "Completed stage",
  lane_blocked: "Blocked lane",
  stage_skipped: "Skipped stage",
  stage_reused: "Reused verified stage",
};

/**
 * What a step says in a helper's list of what it did. `inProgress` marks the
 * newest step of a helper that is still working: its report is still being written.
 */
export function subagentMilestoneLabel(
  milestone: SubagentMilestoneKind,
  options: { inProgress?: boolean } = {},
): string {
  if (milestone === "composing" && options.inProgress) return "Writing its report";
  if (milestone === "verifying" && options.inProgress) return "Verifying the work";
  return SUBAGENT_MILESTONE_LABELS[milestone];
}
