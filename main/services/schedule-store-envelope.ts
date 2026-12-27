import { isRecord as isPlainRecord } from "../shared/guards.js";

export const SCHEDULE_TASKS_SCHEMA_VERSION = 1 as const;

export interface ScheduleTasksEnvelope {
  version: typeof SCHEDULE_TASKS_SCHEMA_VERSION;
  tasks: unknown[];
}

export const SCHEDULE_TASKS_MAX_BYTES = 16 * 1024 * 1024;

/**
 * Extract an integer schema version from a `schedules.json` payload.
 * Returns `null` for legacy unversioned arrays (which migrate transparently to v1).
 */
export function extractScheduleTasksVersion(value: unknown): number | null {
  if (Array.isArray(value)) return null;
  if (!isPlainRecord(value)) return null;
  const version = value.version;
  return typeof version === "number" && Number.isSafeInteger(version) ? version : null;
}

/**
 * Accepts both legacy unversioned arrays and version 1 `{ version: 1, tasks: [...] }` envelopes.
 * Rejects malformed objects, non-arrays, and unsupported schema versions.
 */
export function isSafeScheduleTasksPayload(value: unknown): boolean {
  if (Array.isArray(value)) return true;
  if (!isPlainRecord(value)) return false;
  return value.version === SCHEDULE_TASKS_SCHEMA_VERSION && Array.isArray(value.tasks);
}

/**
 * Transparently normalizes legacy bare arrays or v1 envelopes into a `{ version: 1, tasks }` envelope.
 */
export function normalizeScheduleTasksEnvelope(value: unknown): ScheduleTasksEnvelope {
  if (Array.isArray(value)) {
    return { version: SCHEDULE_TASKS_SCHEMA_VERSION, tasks: value };
  }
  if (
    isPlainRecord(value) &&
    value.version === SCHEDULE_TASKS_SCHEMA_VERSION &&
    Array.isArray(value.tasks)
  ) {
    return { version: SCHEDULE_TASKS_SCHEMA_VERSION, tasks: value.tasks };
  }
  return { version: SCHEDULE_TASKS_SCHEMA_VERSION, tasks: [] };
}

export function defaultScheduleTasksEnvelope(): ScheduleTasksEnvelope {
  return { version: SCHEDULE_TASKS_SCHEMA_VERSION, tasks: [] };
}

export interface EnvelopePersistence<T> {
  load(): Promise<T>;
  update<R>(mutation: (draft: T) => R | Promise<R>, isCurrent?: () => boolean): Promise<R>;
}

/**
 * Adapts a versioned `ScheduleTasksEnvelope` store to the `unknown[]` persistence interface
 * consumed by `createScheduleStore`, ensuring every write persists the `{ version: 1, tasks }` envelope.
 */
export function createScheduleTasksPersistenceAdapter(
  envelopeStore: EnvelopePersistence<ScheduleTasksEnvelope>,
): EnvelopePersistence<unknown[]> {
  return {
    async load(): Promise<unknown[]> {
      const envelope = await envelopeStore.load();
      return envelope.tasks;
    },
    update<R>(
      mutation: (draft: unknown[]) => R | Promise<R>,
      isCurrent?: () => boolean,
    ): Promise<R> {
      return envelopeStore.update(async (draft) => {
        draft.version = SCHEDULE_TASKS_SCHEMA_VERSION;
        if (!Array.isArray(draft.tasks)) draft.tasks = [];
        return mutation(draft.tasks);
      }, isCurrent);
    },
  };
}

/**
 * Extract all string `id` and `chatId` values from either a legacy bare array or a version 1
 * `{ version: 1, tasks: [...] }` JSON document.
 * Throws if the document is not a recognized safe shape.
 */
export function extractScheduledTaskRefsFromJson(parsed: unknown): {
  taskIds: string[];
  chatIds: string[];
} {
  let records: unknown;
  if (Array.isArray(parsed)) {
    records = parsed;
  } else if (
    isPlainRecord(parsed) &&
    parsed.version === SCHEDULE_TASKS_SCHEMA_VERSION &&
    Array.isArray(parsed.tasks)
  ) {
    records = parsed.tasks;
  } else {
    throw new Error("Scheduled chat references could not be read safely.");
  }
  const taskIds: string[] = [];
  const chatIds: string[] = [];
  for (const record of records as unknown[]) {
    if (!isPlainRecord(record)) {
      throw new Error("Scheduled chat references could not be read safely.");
    }
    if (typeof record.id === "string" && record.id) {
      taskIds.push(record.id);
    }
    if (typeof record.chatId === "string") {
      chatIds.push(record.chatId);
    }
  }
  return { taskIds, chatIds };
}

/**
 * Extract all string `chatId` values from either a legacy bare array or a version 1
 * `{ version: 1, tasks: [...] }` / `{ version: 1, runs: [...] }` JSON document.
 * When `knownTaskIds` is supplied for `"runs"`, only runs belonging to those task IDs are included.
 * Throws if the document is not a recognized safe shape.
 */
export function extractScheduledChatIdsFromJson(
  parsed: unknown,
  envelopeKey: "tasks" | "runs",
  knownTaskIds?: ReadonlySet<string>,
): string[] {
  let records: unknown;
  if (Array.isArray(parsed)) {
    records = parsed;
  } else if (
    isPlainRecord(parsed) &&
    parsed.version === SCHEDULE_TASKS_SCHEMA_VERSION &&
    Array.isArray(parsed[envelopeKey])
  ) {
    records = parsed[envelopeKey];
  } else {
    throw new Error("Scheduled chat references could not be read safely.");
  }
  const chatIds: string[] = [];
  for (const record of records as unknown[]) {
    if (!isPlainRecord(record)) {
      throw new Error("Scheduled chat references could not be read safely.");
    }
    if (
      envelopeKey === "runs" &&
      knownTaskIds !== undefined &&
      (typeof record.taskId !== "string" || !knownTaskIds.has(record.taskId))
    ) {
      continue;
    }
    if (typeof record.chatId === "string") {
      chatIds.push(record.chatId);
    }
  }
  return chatIds;
}
