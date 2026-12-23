// The one calm line a working Bot shows (spec §5, §6, §14): an activity mark
// and a word, a hover/focus peek at the current step on the Mac, elapsed time
// after 20 seconds, and a still-going note after 2 minutes. When nothing has
// moved for 10 minutes the note says so instead, with no card or banner: the
// person decides whether to stop, and nothing asks them to. Stop lives only in
// the composer, beside Queue, as it does on phones. Screen
// readers hear it through `BotStatusAnnouncer`, a live region the chat keeps
// mounted while the line comes and goes, at most once every 2 seconds.

import * as React from "react";
import { useNowSecond } from "../../lib/second-clock";
import { AidenActivityMark } from "../../components/aiden-activity-mark";
import { Text } from "../../components/ui-core";
import {
  BOT_STILL_GOING_AFTER_MS,
  BOT_TAKING_LONGER_AFTER_MS,
  botActivityDisplay,
  botElapsedLabel,
  nextBotAnnouncement,
  type BotAnnouncement,
} from "../../shared/bot-activity";
import type { BotActiveRoutine, BotLiveActivity } from "../../shared/bot-live";
import type { BotChatActivityWording } from "../../shared/bots";
import { pauseWhenUnseen } from "../../lib/offscreen-pause";
import { getBotLastProgressAt, subscribeBotLiveProgress } from "../../lib/use-bot-live";

export const BOT_STILL_GOING_TEXT = "Still going. I'll message you when it's done.";
export const BOT_TAKING_LONGER_TEXT =
  "This is taking longer than usual. You can stop it from the message box.";

const SILENT: BotAnnouncement = { text: "", at: Number.NEGATIVE_INFINITY };

/** Clearing is immediate and keeps the last announcement's time, so the gap still holds after it. */
function settleAnnouncement(
  shown: BotAnnouncement,
  text: string,
  now: number,
): { shown: BotAnnouncement; retryInMs?: number } {
  if (text === "") return { shown: shown.text === "" ? shown : { text: "", at: shown.at } };
  return nextBotAnnouncement(shown, text, now);
}

/**
 * The text screen readers hear: the newest wording, at most once per gap.
 * A change inside the gap keeps the last text until a timer releases the newest.
 * The first commit is always empty, so a live region mounted with the text still announces it.
 */
function useAnnouncement(text: string): string {
  const [armed, setArmed] = React.useState(false);
  React.useEffect(() => setArmed(true), []);
  const wanted = armed ? text : "";
  const [shown, setShown] = React.useState<BotAnnouncement>(SILENT);
  if (shown.text !== wanted) {
    const next = settleAnnouncement(shown, wanted, Date.now());
    if (next.shown !== shown) setShown(next.shown);
  }
  React.useEffect(() => {
    if (shown.text === wanted) return;
    const wait = settleAnnouncement(shown, wanted, Date.now()).retryInMs ?? 0;
    const timer = setTimeout(() => setShown({ text: wanted, at: Date.now() }), wait);
    return () => clearTimeout(timer);
  }, [wanted, shown]);
  return shown.text;
}

/** The line's word and mark, plus the step's detail on the Mac with Follows the work. */
function botStatusParts(activity: BotLiveActivity, wording: BotChatActivityWording) {
  const display = botActivityDisplay(activity.phase, wording, activity.app);
  const detail =
    wording === "follows" && display.phase !== "thinking" ? activity.step?.detail : undefined;
  return { display, detail };
}

/** What the line says to a screen reader: the word, plus the step on the Mac with Follows the work. */
export function botStatusSpeech(
  activity: BotLiveActivity,
  wording: BotChatActivityWording,
): string {
  const { display, detail } = botStatusParts(activity, wording);
  return detail ? `${display.word}, ${detail}` : display.word;
}

/**
 * The status line's live region. Keep it mounted for the whole chat and pass ""
 * while no line shows: a region that mounts together with its text may stay silent.
 */
export function BotStatusAnnouncer({ text }: { text: string }) {
  const announced = useAnnouncement(text);
  return (
    <div role="status" className="sr-only" data-bot-status-announcement>
      {announced}
    </div>
  );
}

export function BotStatusLine({
  activity,
  wording,
  now: fixedNow,
  quietSince,
  liveProgressBotId,
  onLayoutChange,
}: {
  activity: BotLiveActivity;
  wording: BotChatActivityWording;
  /** When the turn last showed any progress (an entry, streamed text, a step). Defaults to its start. */
  quietSince?: number;
  /** Live Bot ID whose progress clock arms `BOT_TAKING_LONGER_AFTER_MS` locally via a ref + timer. */
  liveProgressBotId?: string;
  /** A fixed clock (tests and previews); otherwise the line ticks each second. */
  now?: number;
  /** Reports which optional parts are showing, so a pinned scroll view can follow the height change. */
  onLayoutChange?(key: string): void;
}) {
  const { display, detail } = botStatusParts(activity, wording);
  const clockNow = useNowSecond(fixedNow === undefined);
  const now = fixedNow ?? clockNow;
  const elapsed = botElapsedLabel(activity.startedAt, now);
  // Waiting on the person, or already stopping: "I'll message you when it's done" would mislead.
  const working = display.phase !== "waiting" && display.phase !== "stopping";
  const lastProgressAtRef = React.useRef(activity.startedAt);
  const [takingLongerElapsed, setTakingLongerElapsed] = React.useState(false);
  React.useEffect(() => {
    if (!liveProgressBotId || fixedNow !== undefined || !working) {
      setTakingLongerElapsed(false);
      return;
    }
    let timer: ReturnType<typeof setTimeout> | undefined;
    const schedule = () => {
      clearTimeout(timer);
      const base = Math.max(lastProgressAtRef.current, activity.startedAt);
      const remaining = base + BOT_TAKING_LONGER_AFTER_MS - Date.now();
      if (remaining <= 0) {
        setTakingLongerElapsed(true);
      } else {
        setTakingLongerElapsed(false);
        timer = setTimeout(() => setTakingLongerElapsed(true), remaining);
      }
    };
    lastProgressAtRef.current = Math.max(
      getBotLastProgressAt(liveProgressBotId),
      activity.startedAt,
    );
    schedule();
    const unsubscribe = subscribeBotLiveProgress(liveProgressBotId, (at) => {
      lastProgressAtRef.current = Math.max(at, activity.startedAt);
      schedule();
    });
    return () => {
      clearTimeout(timer);
      unsubscribe();
    };
  }, [activity.startedAt, fixedNow, liveProgressBotId, working]);
  const stillGoing = working && now - activity.startedAt >= BOT_STILL_GOING_AFTER_MS;
  const takingLonger =
    stillGoing &&
    (liveProgressBotId && fixedNow === undefined
      ? takingLongerElapsed
      : now - Math.max(quietSince ?? activity.startedAt, activity.startedAt) >=
        BOT_TAKING_LONGER_AFTER_MS);
  const layoutKey = `${elapsed ? "e" : ""}${stillGoing ? "s" : ""}${takingLonger ? "l" : ""}`;
  React.useEffect(() => {
    onLayoutChange?.(layoutKey);
    return () => onLayoutChange?.("");
  }, [layoutKey, onLayoutChange]);
  const shimmer = display.phase !== "waiting" && display.phase !== "stopping";
  return (
    <div className="flex min-w-0 flex-col gap-1">
      <div
        role="group"
        aria-label={botStatusSpeech(activity, wording)}
        tabIndex={wording === "follows" ? 0 : undefined}
        data-bot-status-phase={display.phase}
        className="group/status flex min-h-6 min-w-0 self-start max-w-full items-center gap-2 rounded-control outline-none"
      >
        <AidenActivityMark mark={display.mark} size={20} className="shrink-0 text-primary" />
        <span
          aria-hidden="true"
          className="flex min-w-0 items-center gap-1 text-small text-secondary"
        >
          <span
            ref={shimmer ? pauseWhenUnseen : undefined}
            className={`shrink-0 ${shimmer ? "agent-thinking-shimmer" : ""}`}
          >
            {display.word}
          </span>
          {detail ? (
            <span className="hidden min-w-0 truncate text-tertiary group-hover/status:inline group-focus-visible/status:inline">
              · {detail}
            </span>
          ) : null}
          {elapsed ? (
            <span className="shrink-0 tabular-nums text-tertiary">· {elapsed}</span>
          ) : null}
        </span>
      </div>
      {stillGoing ? (
        <Text as="p" variant="small" color="tertiary" role="note" className="py-1 text-center">
          {takingLonger ? BOT_TAKING_LONGER_TEXT : BOT_STILL_GOING_TEXT}
        </Text>
      ) : null}
    </div>
  );
}

/** Subtle indicator for isolated routines running in the background, with per-run Stop. */
export function BotActiveRoutinesLine({
  activeRoutines,
  stoppingIds,
  onStopRoutine,
}: {
  activeRoutines: readonly BotActiveRoutine[];
  stoppingIds?: ReadonlySet<string>;
  onStopRoutine?(routineId: string): void;
}) {
  if (activeRoutines.length === 0) return null;
  return (
    <div
      role="status"
      aria-label="Running routines"
      data-bot-active-routines
      className="flex flex-wrap items-center gap-2 py-1"
    >
      {activeRoutines.map((routine) => {
        const label = routine.name || "Routine";
        const stopping = stoppingIds?.has(routine.routineId) === true;
        return (
          <div
            key={routine.routineId}
            className="flex min-w-0 items-center gap-1.5 rounded-pill bg-well px-2.5 py-1 text-small text-secondary"
          >
            <AidenActivityMark mark="helix-calm" size={14} className="shrink-0 text-primary" />
            <span className="truncate">{label}</span>
            {onStopRoutine ? (
              <button
                type="button"
                disabled={stopping}
                aria-label={`Stop ${label}`}
                onClick={() => onStopRoutine(routine.routineId)}
                className="ml-0.5 text-small font-medium text-primary hover:underline disabled:opacity-50"
              >
                {stopping ? "Stopping…" : "Stop"}
              </button>
            ) : null}
          </div>
        );
      })}
    </div>
  );
}
