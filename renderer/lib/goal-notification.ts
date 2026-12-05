// The one desktop notification a keep-going goal gives: when it settles on its
// own (Done, Needs you, or paused by the loop), and only if no focused window
// shows that chat. The person's own Pause or Clear says nothing. Main shows it
// from the goal loop, so it arrives even when no window is open.

import type { GoalView } from "../shared/goal";

const BODY_MAX_CHARS = 120;

export interface GoalNotification {
  title: string;
  body: string;
}

/** What to say for a goal that has just left active, or undefined for nothing. */
export function settledGoalNotification(goal: GoalView): GoalNotification | undefined {
  if (goal.status === "active") return undefined;
  if (goal.status === "paused" && goal.cause === "person") return undefined;
  const title =
    goal.status === "done"
      ? "Goal done"
      : goal.status === "needs-you"
        ? "Goal needs you"
        : "Goal paused";
  const detail = (
    goal.reason && goal.reason !== "Done" && goal.reason !== "Needs you"
      ? goal.reason
      : goal.objective
  )
    .replace(/\s+/gu, " ")
    .trim();
  const body =
    [...detail].length > BODY_MAX_CHARS
      ? `${[...detail].slice(0, BODY_MAX_CHARS - 1).join("")}…`
      : detail;
  return { title, body };
}
