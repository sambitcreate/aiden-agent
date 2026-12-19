import { DataStore } from "./data-store.js";
import { SqliteScheduleRunLedger } from "./schedule-run-ledger.js";
import { createScheduleStore, normalizeStoredRun, RUNS_PER_TASK } from "./schedule-store-core.js";
import {
  SCHEDULE_TASKS_MAX_BYTES,
  SCHEDULE_TASKS_SCHEMA_VERSION,
  createScheduleTasksPersistenceAdapter,
  defaultScheduleTasksEnvelope,
  extractScheduleTasksVersion,
  isSafeScheduleTasksPayload,
  normalizeScheduleTasksEnvelope,
  type ScheduleTasksEnvelope,
} from "./schedule-store-envelope.js";
export * from "./schedule-store-core.js";

function logScheduleStoreWarning(message: string, error?: unknown): void {
  void import("../platform.js")
    .then(({ logger }) => logger.warn("schedule", message, error))
    .catch(() => undefined);
}

const taskEnvelopeStore = new DataStore<ScheduleTasksEnvelope>(
  "schedules.json",
  defaultScheduleTasksEnvelope(),
  undefined,
  {
    compact: true,
    fileMode: 0o600,
    maxBytes: SCHEDULE_TASKS_MAX_BYTES,
    preserveCorruptFile: true,
    normalize: normalizeScheduleTasksEnvelope,
    isSafe: isSafeScheduleTasksPayload,
    rejectCorruptWrite: true,
    rejectUnsafeWrite: true,
    lastGoodBackup: true,
    schemaVersion: SCHEDULE_TASKS_SCHEMA_VERSION,
    getSchemaVersion: extractScheduleTasksVersion,
    onFallbackIsolated: ({ primaryPath, isolatedPath, detectedVersion, supportedVersion }) => {
      logScheduleStoreWarning(
        `Detected newer schedules schema v${detectedVersion} at ${primaryPath} (this build supports v${supportedVersion}); isolating reads and writes to ${isolatedPath}.`,
      );
    },
  },
);

const taskPersistence = createScheduleTasksPersistenceAdapter(taskEnvelopeStore);

const runLedger = new SqliteScheduleRunLedger({
  root: async () => (await import("../platform.js")).app.getPath("userData"),
  normalizeRun: normalizeStoredRun,
  runsPerTask: RUNS_PER_TASK,
  onWarning: (message, error) => logScheduleStoreWarning(message, error),
});

// Imported lazily to keep the pure schedule-store factory free from config I/O in tests.
const resolvePersistedProviderId = async (providerId: string | undefined) => {
  const { configStore } = await import("./config-store.js");
  return configStore.resolveProviderId(providerId);
};

export const scheduleStore = createScheduleStore(
  taskPersistence,
  runLedger,
  Date.now,
  resolvePersistedProviderId,
  (message, error) => logScheduleStoreWarning(message, error),
);
