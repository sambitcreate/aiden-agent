export interface SqliteMigration {
  readonly version: number;
  readonly name: string;
  readonly statements: readonly string[];
}

/**
 * Frozen migration v1 for `schedule-runs-v1.sqlite`.
 * Never modify this file after release; add a new numbered migration instead.
 */
export const MIGRATION_0001_INITIAL: SqliteMigration = {
  version: 1,
  name: "0001_initial",
  statements: [
    `CREATE TABLE schedule_runs (
      task_id TEXT NOT NULL,
      run_id TEXT NOT NULL,
      started_at INTEGER NOT NULL,
      finished_at INTEGER NOT NULL,
      result TEXT NOT NULL,
      chat_id TEXT,
      payload_bytes INTEGER NOT NULL,
      payload TEXT NOT NULL,
      PRIMARY KEY (task_id, run_id)
    ) STRICT`,
    `CREATE INDEX idx_schedule_runs_task_started
      ON schedule_runs (task_id, started_at DESC, run_id DESC)`,
    `CREATE INDEX idx_schedule_runs_started
      ON schedule_runs (started_at ASC, task_id ASC, run_id ASC)`,
    `CREATE INDEX idx_schedule_runs_chat
      ON schedule_runs (chat_id) WHERE chat_id IS NOT NULL`,
    `CREATE TABLE ledger_metadata (
      singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
      legacy_migrated_at INTEGER
    ) STRICT`,
    `INSERT INTO ledger_metadata (singleton, legacy_migrated_at) VALUES (1, NULL)`,
  ],
};
