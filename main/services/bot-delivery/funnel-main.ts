// Main-process wiring for the one Bot delivery funnel: the real per-Bot
// delivery log, the interruption gate and the Mac banner.
//
// `main/services` may import electron only from `*-main.ts` modules (the CLI
// bundles the others), so this file owns the `app`, `Notification` and
// navigation seams. Plan B swaps `ALWAYS_NOW_GATE` for the real gate and
// starts the deferred flush.

import { Notification, app, logger } from "../../platform.js";
import { isAidenAppWindowFocused } from "../../windows/bot-bubbles-overlay-registry.js";
import { requestAppPath } from "../app-navigation.js";
import { showScheduledNotification } from "../schedule-notification.js";
import { createBotDeliveryFunnel, type BotDeliveryFunnel } from "./funnel.js";
import type { BotDeliveryClass } from "./log.js";
import { countedToday, createBotDeliveryGate } from "./gate.js";
import { botStore } from "../bot-store.js";
import { resolveBotInterruptions } from "../../../renderer/shared/bots.js";
import { createBotDeliveryLog } from "./log.js";
import { botChatInFront } from "./in-front.js";

/** Every Bot's delivery rows, beside that Bot's session (`bots/<dir>/deliveries.json`). */
export const botDeliveryLog = createBotDeliveryLog({ profileDir: () => app.getPath("userData") });

/** The Mac banner's one line, at most 120 characters. */
function bannerLine(text: string): string {
  const line = [...text.replace(/\s+/gu, " ").trim()];
  return line.length > 120 ? `${line.slice(0, 119).join("").trimEnd()}…` : line.join("");
}

let liveFunnel: BotDeliveryFunnel | undefined;
export type BotDeliveryPushRow = {
  id: string;
  botId: string;
  class: BotDeliveryClass;
  title: string;
  body: string;
  status?: "succeeded" | "failed" | "info";
  dedupeKey: string;
  routineId?: string;
  requestId?: string;
  requiredCapability?: string;
  quiet?: boolean;
};
let pushSink: ((row: BotDeliveryPushRow) => void) | undefined;

export function setBotDeliveryPushSink(
  sink: ((row: BotDeliveryPushRow) => void) | undefined,
): void {
  pushSink = sink;
}
let flushTimer: ReturnType<typeof setTimeout> | undefined;
let flushInterval: ReturnType<typeof setInterval> | undefined;
let flushStarted = false;
/** Flushes still sending, so a stop can wait for them before the stores close. */
const flushing = new Set<Promise<void>>();

/** The process-wide funnel every Bot message goes through. */
export function botDeliveryFunnel(): BotDeliveryFunnel {
  if (liveFunnel) return liveFunnel;
  const created = createBotDeliveryFunnel({
    log: botDeliveryLog,
    ownsPeerFinal: async (botId, requestId) =>
      (await import("../bot-peers/host-main.js")).botPeerHost.ownsFinal(botId, requestId),
    peerPublication: async (botId, rootId) =>
      (await import("../bot-peers/host-main.js")).botPeerHost.finalPublication(botId, rootId),
    peerSettled: async (botId, rootId) =>
      (await import("../bot-peers/host-main.js")).botPeerHost.settleFinalPublication(botId, rootId),
    peerPending: async (botId, rootId) =>
      (await import("../bot-peers/host-main.js")).botPeerHost.retainFinalPublication(botId, rootId),
    gate: createBotDeliveryGate({
      settings: async (botId) =>
        resolveBotInterruptions((await botStore.get(botId))?.interruptions),
      // Proactive notifications that reached the person today count; held
      // rows count once released, suppressed ones never do.
      sentToday: async (botId, dayStart, now) =>
        countedToday(await botDeliveryLog.list(botId), dayStart, now),
      timeZone: () => Intl.DateTimeFormat().resolvedOptions().timeZone,
    }),
    botName: async (botId) => (await botStore.get(botId))?.name,
    inFront: botChatInFront,
    push: (input) => {
      try {
        pushSink?.({
          id: input.requestId ?? input.dedupeKey,
          botId: input.botId,
          class: input.class,
          title: input.title,
          body: input.body,
          ...(input.status ? { status: input.status } : {}),
          dedupeKey: input.dedupeKey,
          ...(input.routineTask?.id ? { routineId: input.routineTask.id } : {}),
          ...(input.requestId ? { requestId: input.requestId } : {}),
          ...(input.requiredCapability ? { requiredCapability: input.requiredCapability } : {}),
          ...(input.quiet ? { quiet: true } : {}),
        });
      } catch {
        // Push fan-out is best-effort and never blocks local delivery.
      }
    },
    mac: async (input) => {
      // An issue, a digest, or a held routine result sent from the log is the
      // funnel's own banner, following the hand-off notifier: only while no
      // Aiden window has focus, and clicking it opens the Bot's chat. A throw
      // is reported, never raised: the row is already durable.
      if (input.class !== "routine_result" || input.routineTask === undefined) {
        try {
          // A focused bubble mini chat isn't the app in front.
          if (isAidenAppWindowFocused()) return;
          if (!Notification.isSupported()) return;
          const notification = new Notification({
            title: input.title,
            body: bannerLine(input.body),
          });
          notification.on("click", () => {
            void Promise.resolve()
              .then(() => requestAppPath(`/bots/${encodeURIComponent(input.botId)}/chat`))
              .catch((error: unknown) =>
                logger.warn("bots", "Bot issue notification navigation failed.", error),
              );
          });
          notification.show();
        } catch (error) {
          logger.warn("bots", "Bot notification failed.", error);
        }
        return;
      }
      // A routine result keeps the routine's own banner.
      showScheduledNotification(input.routineTask, input.body, input.botId, {
        isSupported: () => Notification.isSupported(),
        create: (options) => new Notification(options),
        openChat: async (botId) => {
          // The routine posted into the Bot's chat, not its Profile.
          await requestAppPath(`/bots/${encodeURIComponent(botId)}/chat`);
        },
        onError: (stage) => logger.warn("bots", `Bot delivery notification ${stage} failed.`),
      });
    },
    now: Date.now,
  });
  liveFunnel = {
    flush: (at) => created.flush(at),
    async deliver(input) {
      const outcome = await created.deliver(input);
      if (flushStarted && outcome === "deferred") {
        void flushHeld();
      }
      return outcome;
    },
  };
  return liveFunnel;
}

const FLUSH_INTERVAL_MS = 5 * 60_000;

function flushHeld(): Promise<void> {
  const work = flushHeldOnce().finally(() => flushing.delete(work));
  flushing.add(work);
  return work;
}

/** Send what quiet hours held back once it is due; re-arms only while held rows remain. */
async function flushHeldOnce(): Promise<void> {
  let flushFailed = false;
  const next = await botDeliveryFunnel()
    .flush(Date.now())
    .catch((error: unknown) => {
      flushFailed = true;
      logger.warn("bots", "Held Bot messages could not be sent.", error);
      return undefined;
    });
  if (flushTimer) clearTimeout(flushTimer);
  flushTimer = undefined;
  if (!flushStarted) return;
  if (next !== undefined || flushFailed) {
    if (!flushInterval) {
      flushInterval = setInterval(() => void flushHeld(), FLUSH_INTERVAL_MS);
      flushInterval.unref?.();
    }
    if (next !== undefined) {
      flushTimer = setTimeout(() => void flushHeld(), Math.max(1_000, next - Date.now()));
      flushTimer.unref?.();
    }
  } else if (flushInterval) {
    clearInterval(flushInterval);
    flushInterval = undefined;
  }
}

/** Started once Bots are open; reads only the local delivery logs. */
export function startBotDeliveryFlush(): void {
  if (flushStarted) return;
  flushStarted = true;
  void flushHeld();
}

/** Stops the flush; resolves once a flush already sending has finished. */
export async function stopBotDeliveryFlush(): Promise<void> {
  flushStarted = false;
  if (flushInterval) clearInterval(flushInterval);
  if (flushTimer) clearTimeout(flushTimer);
  flushInterval = undefined;
  flushTimer = undefined;
  while (flushing.size) await Promise.allSettled([...flushing]);
}
