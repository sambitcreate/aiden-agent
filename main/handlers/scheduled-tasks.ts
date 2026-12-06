import { ipcMain } from "../platform.js";
import {
  optionalString,
  parseScheduledTaskInput,
  requiredString,
} from "./scheduled-tasks-parse.js";
import { scheduledTaskApplicationService } from "../services/scheduled-task-application-service-main.js";
import {
  scheduledTaskRevision,
  type ScheduledTaskTestCodemodeInput,
} from "../services/scheduled-task-application-service.js";
import { validateScheduledMcpServerIds } from "../services/schedule-guard.js";
import { systemTimezone } from "../services/schedule-store.js";
import { saveConnectorTask } from "../services/scheduled-task-connector-trigger.js";
import { keepAwakeStatus } from "../services/keep-awake/keep-awake-main.js";
import {
  parseScheduledDailyNotificationLimit,
  parseScheduledQuietHours,
} from "../services/scheduled-settings-core.js";
import {
  parseScheduledTaskPrecheck,
  SCHEDULED_TASK_CODEMODE_LIMITS,
  type ScheduledTaskCodemodePrecheck,
} from "../../renderer/shared/scheduled-task-trigger.js";
import type { ScheduledTaskInput, ScheduledTaskPermission } from "../services/types.js";

function parseSafeTimestamp(value: unknown, name: string): number {
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 0) {
    throw new Error(`Expected a valid timestamp for "${name}".`);
  }
  return value;
}

function parseBoundedJson(value: unknown, maxBytes: number, label: string): unknown {
  if (value === undefined) return undefined;
  let encoded: string | undefined;
  try {
    encoded = JSON.stringify(value);
  } catch {
    throw new Error(`${label} must be JSON-serializable.`);
  }
  if (encoded === undefined || Buffer.byteLength(encoded, "utf8") > maxBytes) {
    throw new Error(`${label} exceeds the ${maxBytes}-byte limit.`);
  }
  return JSON.parse(encoded);
}

function parseScheduledTaskSaveInput(value: unknown): ScheduledTaskInput {
  const record = (
    value && typeof value === "object" && !Array.isArray(value) ? value : {}
  ) as Record<string, unknown>;

  let runAt: number | null | undefined;
  if (Object.prototype.hasOwnProperty.call(record, "runAt") && record.runAt !== undefined) {
    runAt = record.runAt === null ? null : parseSafeTimestamp(record.runAt, "runAt");
  }

  let expiresAt: number | null | undefined;
  if (Object.prototype.hasOwnProperty.call(record, "expiresAt") && record.expiresAt !== undefined) {
    expiresAt =
      record.expiresAt === null ? null : parseSafeTimestamp(record.expiresAt, "expiresAt");
  }

  let precheck: ScheduledTaskCodemodePrecheck | null | undefined;
  if (Object.prototype.hasOwnProperty.call(record, "precheck") && record.precheck !== undefined) {
    precheck = record.precheck === null ? null : parseScheduledTaskPrecheck(record.precheck);
  }

  const hasTrigger =
    Object.prototype.hasOwnProperty.call(record, "trigger") &&
    record.trigger !== undefined &&
    record.trigger !== null;
  const needsOneShotCronBypass =
    typeof runAt === "number" &&
    !hasTrigger &&
    (typeof record.cron !== "string" || !record.cron.trim());
  const parsed = needsOneShotCronBypass
    ? { ...parseScheduledTaskInput({ ...record, cron: "0 0 1 1 *" }), cron: "" }
    : parseScheduledTaskInput(value);

  return {
    ...parsed,
    ...(runAt !== undefined ? { runAt } : {}),
    ...(expiresAt !== undefined ? { expiresAt } : {}),
    ...(precheck !== undefined ? { precheck } : {}),
  };
}

function parseTestCodemodeInput(value: unknown): ScheduledTaskTestCodemodeInput {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    throw new Error("Expected an object for codemode test input.");
  }
  const record = value as Record<string, unknown>;
  const code = requiredString(record.code, "code");
  const args = parseBoundedJson(
    record.args,
    SCHEDULED_TASK_CODEMODE_LIMITS.maxArgsBytes,
    "Check arguments",
  );
  const state = parseBoundedJson(
    record.state,
    SCHEDULED_TASK_CODEMODE_LIMITS.maxStateBytes,
    "Check state",
  );
  const workspaceId = optionalString(record.workspaceId);
  const mcpServerIds = validateScheduledMcpServerIds(record.mcpServerIds);
  let permission: ScheduledTaskPermission | undefined;
  if (record.permission !== undefined) {
    if (record.permission !== "read-only" && record.permission !== "full") {
      throw new Error("Invalid scheduled task permission.");
    }
    permission = record.permission;
  }
  return {
    code,
    ...(args !== undefined ? { args } : {}),
    ...(state !== undefined ? { state } : {}),
    ...(workspaceId !== undefined ? { workspaceId } : {}),
    ...(mcpServerIds !== undefined ? { mcpServerIds } : {}),
    ...(permission !== undefined ? { permission } : {}),
  };
}

function requiredUpdatedAt(value: unknown): number {
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 0) {
    throw new Error('Expected an exact task revision for "updatedAt".');
  }
  return value;
}

async function revisionFor(id: string, updatedAt: unknown): Promise<string> {
  const task = await scheduledTaskApplicationService.get(id);
  if (task.updatedAt !== requiredUpdatedAt(updatedAt)) {
    throw new Error("This automation changed. Refresh it before trying again.");
  }
  return scheduledTaskRevision(task);
}

async function idWithRevision(
  rawId: unknown,
  updatedAt: unknown,
): Promise<{ id: string; revision: string }> {
  const id = requiredString(rawId, "id");
  return { id, revision: await revisionFor(id, updatedAt) };
}

export function registerScheduledTaskHandlers(): void {
  ipcMain.handle("schedule:list", () => scheduledTaskApplicationService.list());
  ipcMain.handle("schedule:save", async (_event, input: unknown, updatedAt?: unknown) => {
    const parsed = parseScheduledTaskSaveInput(input);
    const revision = parsed.id ? await revisionFor(parsed.id, updatedAt) : undefined;
    if (parsed.trigger?.kind !== "connector")
      return scheduledTaskApplicationService.save(parsed, { expectedRevision: revision });
    // A connected-app task: its Find sources choice becomes its exact source,
    // which stays in main and is bound once the task is saved.
    const triggers = await import("../services/scheduled-task-triggers-main.js");
    const existing = parsed.id
      ? (await scheduledTaskApplicationService.get(parsed.id)).trigger
      : undefined;
    return saveConnectorTask(parsed.trigger, existing, {
      connector: triggers.taskConnectorChoices,
      save: (trigger) =>
        scheduledTaskApplicationService.save(
          { ...parsed, trigger },
          { expectedRevision: revision },
        ),
      bind: triggers.bindTaskConnectorSource,
      needsSource: triggers.markTaskNeedsSource,
    });
  });
  ipcMain.handle("schedule:remove", async (_event, rawId: unknown, updatedAt: unknown) => {
    const { id, revision } = await idWithRevision(rawId, updatedAt);
    return scheduledTaskApplicationService.remove(id, revision);
  });
  ipcMain.handle("schedule:pause", async (_event, rawId: unknown, updatedAt: unknown) => {
    const { id, revision } = await idWithRevision(rawId, updatedAt);
    return scheduledTaskApplicationService.pause(id, revision);
  });
  ipcMain.handle("schedule:resume", async (_event, rawId: unknown, updatedAt: unknown) => {
    const { id, revision } = await idWithRevision(rawId, updatedAt);
    return scheduledTaskApplicationService.resume(id, revision);
  });
  // A link task's link is shown once, when made or rotated; reads never include it.
  ipcMain.handle("schedule:trigger-link:rotate", async (_event, id: unknown) =>
    (await import("../services/scheduled-task-triggers-main.js")).rotateTaskTriggerLink(
      requiredString(id, "id"),
    ),
  );
  // Find sources for a connected-app task: foreground, through connections that are already open.
  ipcMain.handle("schedule:trigger-connector:find-sources", async () =>
    (await import("../services/scheduled-task-triggers-main.js")).findTaskConnectorSources(
      AbortSignal.timeout(60_000),
    ),
  );
  ipcMain.handle("schedule:trigger-link:state", async (_event, id: unknown) =>
    (await import("../services/scheduled-task-triggers-main.js")).taskTriggerLinkState(
      requiredString(id, "id"),
    ),
  );
  ipcMain.handle("schedule:use-own-chat", async (_event, rawId: unknown, updatedAt: unknown) => {
    const { id, revision } = await idWithRevision(rawId, updatedAt);
    return scheduledTaskApplicationService.useOwnChat(id, revision);
  });
  ipcMain.handle("schedule:runNow", async (_event, rawId: unknown, updatedAt: unknown) => {
    const { id, revision } = await idWithRevision(rawId, updatedAt);
    return scheduledTaskApplicationService.runNow(id, undefined, revision);
  });
  ipcMain.handle("schedule:preview", (_event, cron: unknown, timezone: unknown, count: unknown) =>
    scheduledTaskApplicationService.preview(
      requiredString(cron, "cron"),
      optionalString(timezone) ?? systemTimezone(),
      typeof count === "number" ? count : 3,
    ),
  );
  ipcMain.handle("schedule:prepareScript", (_event, script: unknown, workspaceId?: unknown) =>
    scheduledTaskApplicationService.prepareScript(
      requiredString(script, "script"),
      optionalString(workspaceId),
    ),
  );
  ipcMain.handle("schedule:scripts", (_event, workspaceId?: unknown) =>
    scheduledTaskApplicationService.scripts(optionalString(workspaceId)),
  );
  ipcMain.handle("schedule:testCodemode", async (_event, rawInput: unknown) =>
    scheduledTaskApplicationService.testCodemode({
      ...parseTestCodemodeInput(rawInput),
      signal: AbortSignal.timeout(35_000),
    }),
  );
  ipcMain.handle("schedule:mcpEvents", async (_event, serverId: unknown) =>
    scheduledTaskApplicationService.listMcpEvents(
      requiredString(serverId, "serverId"),
      AbortSignal.timeout(15_000),
    ),
  );
  ipcMain.handle("schedule:keepAwakeStatus", () => keepAwakeStatus());
  ipcMain.handle("schedule:settings", async (_event, patch?: unknown) => {
    const current = await scheduledTaskApplicationService.settings();
    if (patch === undefined) return current.value;
    const raw = (
      patch && typeof patch === "object" && !Array.isArray(patch) ? patch : {}
    ) as Record<string, unknown>;
    const input: Record<string, unknown> = { ...raw };
    if (input.quietHours !== undefined) {
      input.quietHours = parseScheduledQuietHours(input.quietHours);
    }
    if (input.dailyNotificationLimit !== undefined) {
      input.dailyNotificationLimit = parseScheduledDailyNotificationLimit(
        input.dailyNotificationLimit,
      );
    }
    return (await scheduledTaskApplicationService.updateSettings(current.revision, input)).value;
  });
}
