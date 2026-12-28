import type { SqliteMigration } from "./0001_initial.js";

/**
 * Migration v2 for `schedule-runs-v1.sqlite`.
 * Indexes `schedule_runs` by `(finished_at ASC, result, task_id ASC, run_id ASC)` so
 * notification polling can fetch recent runs across tasks in a single indexed range scan.
 */
export const MIGRATION_0002_FINISHED_AT_INDEX: SqliteMigration = {
  version: 2,
  name: "0002_finished_at_index",
  statements: [
    `CREATE INDEX idx_schedule_runs_finished_result
      ON schedule_runs (finished_at ASC, result, task_id ASC, run_id ASC)`,
  ],
};
