import { createLazyModule } from "../lazy-module.js";
import * as loadedSubsystems from "../loaded-subsystems.js";
import { ipcMain, logger } from "../platform.js";
import { configStore } from "./config-store.js";
import type { ScheduleExecution } from "./schedule-execution.js";
import { scheduledTaskScriptName } from "./schedule-script-policy.js";
import { createScheduleServiceCore } from "./schedule-service-core.js";
import { scheduleStore, type ScheduleStore } from "./schedule-store.js";

const scheduleExecutionModule = createLazyModule(() => import("./schedule-execution.js"));

const lazyDefaultScheduleExecution: ScheduleExecution = {
  deliverTaskRunToChat: async (task, options) =>
    (await scheduleExecutionModule.load()).scheduleExecution.deliverTaskRunToChat(task, options),
  taskWorkspaceFolder: async (task) =>
    (await scheduleExecutionModule.load()).scheduleExecution.taskWorkspaceFolder(task),
  claimRoutineExecution: async (task, trigger) =>
    (await scheduleExecutionModule.load()).scheduleExecution.claimRoutineExecution(task, trigger),
  recordInLandingChat: async (task, card, options) =>
    (await scheduleExecutionModule.load()).scheduleExecution.recordInLandingChat(
      task,
      card,
      options,
    ),
  run: async (task, runId, trigger) =>
    (await scheduleExecutionModule.load()).scheduleExecution.run(task, runId, trigger),
  cancel: (taskId) => scheduleExecutionModule.peek()?.scheduleExecution.cancel(taskId) ?? false,
  cancelAll: () => {
    scheduleExecutionModule.peek()?.scheduleExecution.cancelAll();
  },
};

export function createScheduleService(
  store: ScheduleStore = scheduleStore,
  execution: ScheduleExecution = lazyDefaultScheduleExecution,
) {
  return createScheduleServiceCore({
    store,
    execution,
    globallyEnabled: async () => (await configStore.getSettings()).scheduledTasksEnabled !== false,
    broadcast: (payload) => {
      ipcMain.broadcast("schedule:updated", payload);
      // A saved, removed or switched task may start or stop a trigger's watch.
      void import("./scheduled-task-triggers-main.js")
        .then(({ rearmScheduledTaskTriggers }) => rearmScheduledTaskTriggers(payload))
        .catch((error: unknown) =>
          logger.warn("schedule", "Could not re-arm task triggers.", error),
        );
    },
    pausedAfterFailures: async (task, error) => {
      await execution.recordInLandingChat(task, {
        tone: "failure",
        summary: "Paused after 3 failed runs",
        text: `Scheduled task "${task.name}" was paused: it failed 3 times in a row${error ? ` (${error})` : ""}. Fix what's failing, then turn the task back on.`,
      });
    },
    verifyScriptBinding: async (task) => {
      // Same checks as a run: the task's project folder, then the reviewed root, file and workspace identities.
      const folder = await execution.taskWorkspaceFolder(task);
      const { assertScheduledScriptBinding } = await import("./schedule-script.js");
      await assertScheduledScriptBinding(
        task.scriptBinding,
        folder ?? null,
        scheduledTaskScriptName(task),
      );
    },
    warn: (message) => logger.warn("schedule", message),
    error: (message, cause) => logger.error("schedule", message, cause),
  });
}

const rawScheduleService = createScheduleService();
const ensureSchedulesReady = (): Promise<void> =>
  loadedSubsystems.runSubsystemStartupHook?.("scheduleService") ?? Promise.resolve();

export const scheduleService: ReturnType<typeof createScheduleService> = {
  ...rawScheduleService,
  async save(...args) {
    await ensureSchedulesReady();
    return rawScheduleService.save(...args);
  },
  resume: ((id?: string, options?: { signal?: AbortSignal; expectedUpdatedAt?: number }) => {
    if (id === undefined) {
      rawScheduleService.resume();
      return;
    }
    return ensureSchedulesReady().then(() => rawScheduleService.resume(id, options));
  }) as ReturnType<typeof createScheduleService>["resume"],
  async runNow(...args) {
    await ensureSchedulesReady();
    return rawScheduleService.runNow(...args);
  },
  async runEvent(...args) {
    await ensureSchedulesReady();
    return rawScheduleService.runEvent(...args);
  },
  async setGlobalEnabled(...args) {
    await ensureSchedulesReady();
    return rawScheduleService.setGlobalEnabled(...args);
  },
};
loadedSubsystems.registerLoadedSubsystem?.("scheduleService", scheduleService);
