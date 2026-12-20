import * as fs from "node:fs/promises";
import * as path from "node:path";
import { app, ipcMain, logger } from "../platform.js";
import {
  BOT_ROUTINES_DIR,
  botDirectoryName,
  routineDirectoryName,
} from "./bot-runtime/harness-host.js";
import { botApplicationService } from "./bot-application-service-main.js";
import { botRoutineNoUpdateTracker } from "./bot-routine-no-update.js";
import { createBotRoutineNotesStore } from "./bot-routine-notes.js";
import { scheduleService } from "./schedule-service.js";
import { scheduleStore, systemTimezone } from "./schedule-store.js";
import { botRunStalls } from "./bot-runtime/bot-run-watchdog.js";
import { createBotRoutineOriginSender } from "./bot-open-work-host-origin.js";
import {
  botConnectorExecutionRestriction,
  botConnectorInventoryServer,
} from "./bot-connector-inventory-scope.js";
import { issueBotRoutineInputOrigin } from "./bot-runtime/bot-input-entry.js";
import { parseBotRoutineTiming } from "./bot-routines-port.js";
import {
  createBotRoutineCatchUp,
  createBotRoutineCatchUpTrigger,
  createBotRoutineService,
  botRoutineExecutionInput,
  type BotRoutineExecutorPorts,
} from "./scheduled-bot-routines.js";
import type { ScheduledTask } from "./types.js";
import type { ScheduledRunTrigger } from "./schedule-service-core.js";

async function resolveRetry(botId: string, requestId: string, retryOf: string): Promise<boolean> {
  const task = await scheduleStore.get(
    (await import("./scheduled-bot-routines.js")).botRoutineTaskIdOf(requestId) ?? "",
  );
  return (
    task?.botId === botId &&
    task.pendingRoutineFires?.some(
      (fire) => fire.requestId === requestId && fire.retry?.failedRunId === retryOf,
    ) === true
  );
}

/** No host/runtime opening: mint or reuse the protected choice for this exact input. */
export async function claimBotRoutineExecution(
  task: ScheduledTask,
  trigger: ScheduledRunTrigger,
  expectedChoiceHash?: string,
): Promise<{ claimId: string }> {
  if (!task.botId || task.wakeUp)
    throw new Error("This task is not a person-accepted Bot routine.");
  return claimBotRoutineInputExecution(
    task.botId,
    botRoutineExecutionInput(task, trigger),
    expectedChoiceHash,
  );
}

async function claimBotRoutineInputExecution(
  botId: string,
  input: Parameters<NonNullable<BotRoutineExecutorPorts["claimExecution"]>>[1],
  expectedChoiceHash?: string,
): Promise<{ claimId: string }> {
  const resolveOrigin = (await import("./bot-open-work/service-main.js"))
    .resolveBotOpenWorkRoutineOrigin;
  if (
    input.routineOrigin.botId !== botId ||
    input.routineOrigin.runId !== input.requestId ||
    !(await resolveOrigin(botId, input.requestId, "1", input.routineOrigin))
  )
    throw new Error("This input is not an accepted Bot routine.");
  if (
    input.routineOrigin.kind === "retry"
      ? !input.retryOf || !(await resolveRetry(botId, input.requestId, input.retryOf))
      : input.retryOf !== undefined
  )
    throw new Error("This input is not a verified routine retry.");
  const { botRoutineModels } = await import("./bot-routine-models-main.js");
  const claim = await botRoutineModels.claim(botId, {
    ...(expectedChoiceHash ? { expectedChoiceHash } : {}),
    requestId: input.requestId,
    routineOrigin: issueBotRoutineInputOrigin(input.routineOrigin),
    ...(input.routineTiming ? parseBotRoutineTiming(input.routineTiming) : {}),
    ...(input.retryOf ? { retryOf: input.retryOf } : {}),
    ...(botConnectorInventoryServer() ? { connectorServerId: botConnectorInventoryServer() } : {}),
    ...(botConnectorExecutionRestriction()
      ? { connectorRestriction: botConnectorExecutionRestriction() }
      : {}),
  });
  return { claimId: claim.id };
}

/** Each routine's notepad, next to its Bot's session (`routine_notes`). */
export const botRoutineNotes = createBotRoutineNotesStore({
  profileDir: () => app.getPath("userData"),
});

/**
 * The durable Bot session the scheduler submits routines to, plus the
 * routine's notes. A routine's result leaves through the delivery funnel, not
 * through these ports.
 */
export async function botRoutinePorts(): Promise<BotRoutineExecutorPorts> {
  const { BOT_NOTICE_ENTRY_KIND, botSessionRuntime, botSpendingStop } =
    await import("./bot-runtime/bot-session-main.js");
  const runtime = await botSessionRuntime();
  return {
    wakeUpAllowed: async (botId, generation) => {
      const { botStore } = await import("./bot-store.js");
      return (await botStore.wakeUpGeneration(botId)) === (generation ?? "");
    },
    canRetryRoutineRequest: (botId, requestId, routineId) =>
      runtime.canRetryRoutineRequest(botId, requestId, routineId),
    submissionForRequest: (botId, requestId, routineId) =>
      runtime.submissionForRequest(botId, requestId, routineId),
    claimExecution: claimBotRoutineInputExecution,
    send: createBotRoutineOriginSender({
      send: (botId, input) => runtime.send(botId, input),
      resolveRetry,
      resolveOrigin: async (...args) =>
        (await import("./bot-open-work/service-main.js")).resolveBotOpenWorkRoutineOrigin(...args),
    }),
    state: (botId, routineId) => runtime.routineState(botId, routineId),
    awaitReply: (botId, submissionId, signal, routineId) =>
      runtime.awaitReply(botId, submissionId, signal, routineId),
    markSilent: (botId, submissionId, routineId) =>
      runtime.markSilent(botId, submissionId, routineId),
    appendRoutineReport: async (botId, report) => {
      await runtime.appendEntry(botId, BOT_NOTICE_ENTRY_KIND, {
        notice: "routine_report",
        effectId: `routine-report:${report.runId}`,
        routineId: report.routineId,
        routineName: report.routineName,
        runId: report.runId,
        text: report.text,
        ...(report.truncated ? { truncated: true } : {}),
        ...(report.unverifiedTools?.length ? { unverifiedTools: report.unverifiedTools } : {}),
        at: report.at,
      });
    },
    // Notes, lessons, and open continuation waits for this routine.
    routineNotes: async (botId, taskId) => {
      const [{ botLessons }, { renderRoutineLessons }, { botWaits }, { renderActiveBotWaits }] =
        await Promise.all([
          import("./bot-learning/learning-main.js"),
          import("./bot-lessons/prompt.js"),
          import("./bot-waits/service-main.js"),
          import("./bot-waits/store.js"),
        ]);
      const [lessonsList, matchingWaits] = await Promise.all([
        botLessons.list(botId, {
          scope: { kind: "routine", routineId: taskId },
          status: "active",
        }),
        botWaits.matchingForRoutine(botId, taskId).catch(() => []),
      ]);
      const lessons = renderRoutineLessons(lessonsList);
      const waits = renderActiveBotWaits(matchingWaits);
      return [await botRoutineNotes.render(botId, taskId), lessons, waits]
        .filter(Boolean)
        .join("\n\n");
    },
    consumeNoUpdate: async (botId, requestId, routineId) => {
      const inMemory = botRoutineNoUpdateTracker.consume(botId, requestId);
      const persisted = await runtime
        .consumeRoutineNoUpdate(botId, requestId, routineId)
        .catch(() => false);
      return inMemory || persisted;
    },
    fingerprint: async (botId) =>
      (await import("./bot-learning/learning-main.js")).botFingerprint(botId),
    consumeStall: (botId, submissionId) => botRunStalls.consume(botId, submissionId),
    checkClaims: async (botId, routineId) =>
      (await import("./bot-runtime/bot-session-main.js")).botTurnClaims(botId, routineId),
    spendingStop: (_botId, requestId) => botSpendingStop(requestId),
    // RoutineRun / RoutineFailed hooks run in the Bot's folder.
    hookCwd: async (botId) =>
      (await (await import("./bot-capability-services-main.js")).botManagedWorkspace.resolve(botId))
        .homePath,
    hookReport: (botId, lines) =>
      logger.info("hooks", `Bot ${botId} routine hook messages.`, lines),
  };
}

export const botRoutineService = createBotRoutineService({
  store: scheduleStore,
  service: scheduleService,
  botExists: async (botId) => {
    const bot = await botApplicationService.get(botId);
    return bot !== null && bot.id === botId;
  },
  isPaused: async (botId) => (await import("./bot-pause-main.js")).isBotPaused(botId),
  defaultTimezone: systemTimezone,
  // Routine changes ride the existing Bot invalidation channel so Bot views refresh.
  notifyChanged: (payload) => {
    ipcMain.broadcast("bots:changed", payload);
    void import("./bot-health/health-main.js")
      .then(({ rearmBotHealth }) => rearmBotHealth())
      .catch(() => undefined);
  },
  routineResumed: async (botId, routineId) =>
    (await import("./bot-routine-recovery-main.js")).botRoutineRecovery().resumed(botId, routineId),
  routineDeleted: async (botId, routineId) => {
    await import("./bot-learning/learning-main.js")
      .then(({ botLessons }) => botLessons.forgetRoutine(botId, routineId))
      .catch(() => undefined);
    await botRoutineNotes.clear(botId, routineId);
    await import("./bot-waits/service-main.js")
      .then(({ botWaits }) => botWaits.clearForRoutine(botId, routineId))
      .catch(() => undefined);
    try {
      const { botSessionRuntime } = await import("./bot-runtime/bot-session-main.js");
      await (await botSessionRuntime()).destroyRoutine(botId, routineId);
    } catch (error) {
      // Fallback if runtime is unavailable: remove the isolated routine directory directly.
      try {
        const dir = path.join(
          app.getPath("userData"),
          "bots",
          botDirectoryName(botId),
          BOT_ROUTINES_DIR,
          routineDirectoryName(routineId),
        );
        await fs.rm(dir, { recursive: true, force: true });
      } catch {
        logger.warn(
          "bots",
          `Bot ${botId} routine ${routineId} harness could not be removed.`,
          error,
        );
      }
    }
    try {
      const { settleBotIssuesForRoutine } = await import("./bot-issues/service-main.js");
      await settleBotIssuesForRoutine(botId, routineId);
    } catch (error) {
      logger.warn("bots", `Bot ${botId} routine ${routineId} issues could not be settled.`, error);
    }
  },
});

const catchUp = createBotRoutineCatchUp({ store: scheduleStore, scheduler: scheduleService });

/**
 * A Bot leaving its paused state runs, once, the newest routine fire it
 * skipped (§11.2). Installed with the Bot runtime's state bridge.
 */
const catchUpOnResume = createBotRoutineCatchUpTrigger((botId) => {
  void catchUp
    .catchUp(botId)
    .then((runs) => Promise.all(runs.map(({ completion }) => completion)))
    .catch((error: unknown) => logger.warn("bots", `Bot ${botId} routine catch-up failed.`, error));
});

void import("./bot-runtime/bot-session-main.js")
  .then(({ onBotSessionStateChange }) => onBotSessionStateChange(catchUpOnResume))
  .catch((error: unknown) => logger.warn("bots", "Bot routine catch-up is unavailable.", error));
