// Production wiring of Bot issues: the durable per-Bot file, the Bot
// conversation entry the card is projected from, the one delivery funnel and
// the host actions a card can offer.
//
// `main/services` may import electron only from `*-main.ts` modules (the CLI
// bundles the others), so `app.getPath` and the renderer navigation seam live
// here. The Bot runtime and routine service are imported lazily: the Bot
// session imports this module for its "Needs you" wiring, so a static import
// back would be a cycle.

import type { JsonValue } from "@earendil-works/chord/json";
import { app, logger } from "../../platform.js";
import { requestAppPath } from "../app-navigation.js";
import { botDeliveryFunnel } from "../bot-delivery/funnel-main.js";
import {
  createBotIssueService,
  isBotIssueHeadsUp,
  resolveDeletedRoutineIssues,
  type BotIssueService,
} from "./service.js";
import { createBotIssueStore } from "./store.js";

const store = createBotIssueStore({ profileDir: () => app.getPath("userData") });

/**
 * Where an issue's Open settings goes. Model, access and connections are the
 * Bot's own Advanced page; providers is the app's Providers settings.
 */
export function botIssueSettingsPath(botId: string, section: string): string {
  const advanced = `/bots/${encodeURIComponent(botId)}?page=advanced`;
  return section === "providers" ? "/settings?section=providers" : advanced;
}

const rawBotIssues = createBotIssueService({
  store,
  appendEntry: async (botId, kind, data) => {
    const { botSessionRuntime } = await import("../bot-runtime/bot-session-main.js");
    await (await botSessionRuntime()).appendEntry(botId, kind, data as JsonValue);
  },
  funnel: { deliver: (input) => botDeliveryFunnel().deliver(input) },
  actions: {
    allowFolder: async (botId, access, operationId) => {
      const [{ botApplicationService }, { BOT_DESKTOP_AUDIENCE_ID }] = await Promise.all([
        import("../bot-application-service-main.js"),
        import("../bot-runtime-authority-main.js"),
      ]);
      const auth = access.authorization;
      if (
        auth.target !== "folder" ||
        !auth.identity ||
        !auth.choices.includes("always") ||
        auth.root !== access.folderPath ||
        auth.rootId !== access.rootId
      )
        throw new Error("This folder request is no longer valid.");
      const outcome = await botApplicationService.grantBotFolder({
        audienceId: BOT_DESKTOP_AUDIENCE_ID,
        botId,
        folderPath: auth.root,
        ...(auth.rootId ? { rootId: auth.rootId } : {}),
        expectedRevision: auth.policyRevision,
        expectedIdentity: auth.identity,
        ...(auth.inventoryRevision ? { expectedInventoryRevision: auth.inventoryRevision } : {}),
        operationId,
      });
      (await import("../../platform.js")).ipcMain.broadcast("bots:changed", { botId });
      return outcome;
    },
    // The routine service's own enable path: read the revision, then turn it
    // back on. Already enabled stays as it is (no needless next-run rewrite).
    // A routine deleted since the card was raised is reported, not thrown: the
    // card settles instead of failing every time the person presses Resume.
    resumeRoutine: async (botId, id) => {
      const { botRoutineService } = await import("../scheduled-bot-routines-main.js");
      const routine = (await botRoutineService.list(botId)).find(
        (candidate) => candidate.id === id,
      );
      if (!routine) return "missing";
      if (routine.enabled) return "resumed";
      await botRoutineService.update({
        botId,
        id,
        expectedUpdatedAt: routine.updatedAt,
        enabled: true,
      });
      return "resumed";
    },
    stopRun: async (botId) => {
      const [{ botSessionRuntime }, { stopWithIntents }, { botTurnIntents }] = await Promise.all([
        import("../bot-runtime/bot-session-main.js"),
        import("../bot-runtime/bot-turn-intents.js"),
        import("../bot-runtime/bot-turn-intents-main.js"),
      ]);
      // Same path as the Stop button, so every open chat says "Stopping" too.
      await stopWithIntents(botTurnIntents, botId, async () =>
        (await botSessionRuntime()).stop(botId),
      );
    },
    // Keep waiting on a stuck-run card: the watchdog waits another window.
    snoozeStall: (botId) => {
      void import("../bot-runtime/bot-session-main.js").then(({ snoozeBotRunWatchdog }) =>
        snoozeBotRunWatchdog(botId),
      );
    },
    openSettings: (botId, section) => {
      void requestAppPath(botIssueSettingsPath(botId, section)).catch((error: unknown) =>
        logger.warn("bots", `Bot ${botId} issue settings navigation failed.`, error),
      );
    },
  },
  now: Date.now,
  onError: (error) =>
    logger.warn("bots", "A Bot issue transcript status could not be repaired.", error),
});

export const botIssues: BotIssueService = {
  ...rawBotIssues,
  async raise(input) {
    const issue = await rawBotIssues.raise(input);
    if (remindersStarted && issue.resolvedAt === undefined && !isBotIssueHeadsUp(issue)) {
      raisedSinceSweep = true;
      ensureReminderInterval();
    }
    return issue;
  },
};

/**
 * Deleting a routine settles the cards that asked about it: nothing can answer
 * them any more, so they leave the person's list instead of waiting forever.
 * Called from the routine-delete fan-out beside `botRoutineNotes.clear`.
 */
export function settleBotIssuesForRoutine(botId: string, routineId: string): Promise<number> {
  return resolveDeletedRoutineIssues(botIssues, botId, routineId);
}

/** How often Aiden looks for asks that are due their one reminder. */
const REMINDER_SWEEP_MS = 5 * 60_000;
let reminderInterval: ReturnType<typeof setInterval> | undefined;
let sweeping: Promise<void> | undefined;
let remindersStarted = false;
let raisedSinceSweep = false;

function ensureReminderInterval(): void {
  if (!remindersStarted || reminderInterval) return;
  reminderInterval = setInterval(sweep, REMINDER_SWEEP_MS);
  reminderInterval.unref?.();
}

function disarmReminderInterval(): void {
  if (reminderInterval) clearInterval(reminderInterval);
  reminderInterval = undefined;
}

async function runReminderSweep(): Promise<boolean> {
  const { botStore } = await import("../bot-store.js");
  let hasPending = false;
  for (const bot of await botStore.list()) {
    try {
      await botIssues.remind(bot.id);
      const issues = await store.read(bot.id);
      if (
        issues.some(
          (issue) =>
            issue.resolvedAt === undefined && !isBotIssueHeadsUp(issue) && issue.reminded !== true,
        )
      ) {
        hasPending = true;
      }
    } catch (error) {
      hasPending = true;
      logger.warn("bots", `Bot ${bot.id} reminder could not be sent.`, error);
    }
  }
  return hasPending;
}

/**
 * The one reminder for every Bot's asks still waiting on the person after
 * hours. A Bot that fails is skipped and tried again on the next sweep.
 */
export async function remindWaitingBotIssues(): Promise<void> {
  await runReminderSweep();
}

function sweep(): void {
  if (sweeping) return;
  raisedSinceSweep = false;
  sweeping = runReminderSweep()
    .then(
      (hasPending) => {
        if (!remindersStarted) {
          disarmReminderInterval();
          return;
        }
        if (hasPending || raisedSinceSweep) {
          ensureReminderInterval();
        } else {
          disarmReminderInterval();
        }
      },
      (error: unknown) => {
        logger.warn("bots", "Bot reminders could not be sent.", error);
        if (remindersStarted) ensureReminderInterval();
      },
    )
    .finally(() => {
      sweeping = undefined;
    });
}

/** Started with the other Bot background services; arms the sweep only while issues await reminders. */
export function startBotIssueReminders(): void {
  if (remindersStarted) return;
  remindersStarted = true;
  sweep();
}

/** Stops the sweep; resolves once a sweep already sending has finished. */
export async function stopBotIssueReminders(): Promise<void> {
  remindersStarted = false;
  disarmReminderInterval();
  await sweeping;
}
