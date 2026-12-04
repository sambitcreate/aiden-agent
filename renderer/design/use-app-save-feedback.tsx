// A save in a running app, told once (design mode v2 Phase 4b, S153, S154,
// S170, S176). Main's `designCanvas:appSaved` names the app root, how long
// before the broadcast the save landed, and Aiden's own file when it wrote
// it. The canvas then counts each frame on this page, of that app, in the
// live set and showing a page, whose page changed in the save's window:
//
// - the window runs from `elapsedMs + 200` ms before the broadcast (at most
//   2 500 ms) to 5 s after it;
// - the signals are `hmr`, a reload's `ready` and `settled {changed: true}`,
//   the bridge's answer to the `expect-update` posted to every frame not
//   already counted;
// - a frame showing an error, or one that reported an error in the window,
//   never counts; one signal counts for one save only.
//
// 600 ms after the first frame counts, one toast per workspace says how many
// frames updated; **Show** fits them. A counted frame gets a dot, which
// `AppFrame` clears once it has been seen. Nothing here is stored.
//
// 5c round 1 (M1): a save broadcast inside a page action's write window for
// that app (`notePageActionWrite`, as Adopt notes it) still counts its frames
// and gives them their dots, but shows no toast. The action's own toast says
// what changed, and this one would stack over it and hide its Undo.

import * as React from "react";
import { toast } from "../components/ui";
import { useAppCapabilities } from "../lib/app-capabilities";
import { designAppApi, designCanvasApi } from "../lib/ipc-design";
import type { DesignAppSaved, DesignAppSaveWatchOff } from "../shared/design-canvas/app-saved";
import type { DesignAppStatus } from "../shared/design-app";
import type { DesignFrame } from "../shared/design-canvas/schema";
import {
  clearFrameUpdated,
  forgetFrameFeedback,
  frameFeedback,
  markFrameCounted,
  markFrameUpdated,
  noteFrameSignal,
  onFrameSignal,
  pageActionWrote,
} from "./app-frame-feedback";
import { useDesignAppsSnapshot } from "./design-app-chip";
import { frameProbe, requestFromFrame } from "./frame-probe";

/** The toast waits this long after the first frame counts, so the frames of one HMR gather (S154). */
export const APP_SAVE_TOAST_DELAY_MS = 600;
/** Signals count up to this long after the broadcast (S153). */
export const APP_SAVE_WINDOW_MS = 5000;
const LOOK_BACK_EXTRA_MS = 200;
const LOOK_BACK_MAX_MS = 2500;
const EXPECT_TIMEOUT_MS = 5500;

type Save = {
  frames: ReadonlySet<string>;
  /** When the broadcast came, on this hook's clock. */
  at: number;
  from: number;
  until: number;
  counted: string[];
  /** When the first counted frame signal landed, so an earlier save window that picks up a page action's HMR stays quiet too. */
  countedAt: number | null;
  saved: DesignAppSaved;
  toast: ReturnType<typeof setTimeout> | null;
  done: ReturnType<typeof setTimeout> | null;
};

/** S314: the save-watch notices already shown, one per app run, so a remount or a late read doesn't repeat one. */
const shownWatchOff = new Set<string>();

export function resetSaveWatchNoticesForTests(): void {
  shownWatchOff.clear();
}

/**
 * S325: a notice is told only for the run the canvas sees running now, named by
 * its `since`. A later `since` for the app means that run ended (a stop, a
 * restart): its notice is dropped. A status that hasn't caught up yet (no
 * status, an older `since`, still starting) waits.
 */
function watchOffVerdict(
  off: DesignAppSaveWatchOff,
  apps: readonly DesignAppStatus[] | undefined,
): "show" | "drop" | "wait" {
  const app = apps?.find((entry) => entry.appRoot === off.appRoot);
  if (!app) return "wait";
  if (app.since > off.since) return "drop";
  return app.phase === "running" && app.since === off.since ? "show" : "wait";
}

/** S312/S314: once per app run, that this run's saves won't be told, with the way back. */
function showSaveWatchOff(off: DesignAppSaveWatchOff): void {
  const key = `${off.workspaceId}\u0000${off.appRoot}\u0000${off.since}`;
  if (shownWatchOff.has(key)) return;
  shownWatchOff.add(key);
  const app = off.appRoot === "." ? "this app" : off.appRoot;
  toast.info(
    `Save updates are off for ${app}: Aiden couldn't watch its files. Restart the app to turn them back on.`,
    {
      id: `design-app-save-watch-off:${off.workspaceId}:${off.appRoot}`,
    },
  );
}

/** Toast id for a workspace's app-save feedback notice, so page actions (e.g. Adopt) can clear a stale one before showing Undo. */
export const appSavedToastId = (workspaceId: string): string => `design-app-saved:${workspaceId}`;

const plural = (count: number, one: string, many: string) => `${count} ${count === 1 ? one : many}`;

function SavedToast({ saved, frames }: { saved: DesignAppSaved; frames: number }) {
  const updated = plural(frames, "frame", "frames");
  if (saved.own && saved.own.count === 1) {
    return (
      <span>
        <code className="font-mono">{saved.own.name}</code> saved · {updated} updated
      </span>
    );
  }
  if (saved.own)
    return <span>{`${plural(saved.own.count, "file", "files")} saved · ${updated} updated`}</span>;
  return <span>{`Updated ${updated}`}</span>;
}

export function useAppSaveFeedback(input: {
  chatId: string;
  workspaceId: string;
  /** The frames on the page on screen. */
  pageFrames: readonly DesignFrame[];
  live: ReadonlySet<string>;
  /** Fits these frames into view (no motion under Reduce Motion) and focuses the canvas. */
  fit(frameIds: readonly string[]): void;
  now?: () => number;
}): void {
  const { designLive } = useAppCapabilities();
  const latest = React.useRef(input);
  latest.current = input;
  const { workspaceId } = input;
  // S325: the app runs as the status stream says them now, to check a notice against.
  const snapshot = useDesignAppsSnapshot(input.chatId, designLive);
  const apps = snapshot && snapshot.workspaceId === workspaceId ? snapshot.apps : undefined;
  const runs = React.useRef(apps);
  runs.current = apps;
  const settleWatchOff = React.useRef<(() => void) | null>(null);

  React.useEffect(() => {
    if (!designLive) return;
    const saves = new Set<Save>();
    const clock = () => (latest.current.now ?? (() => performance.now()))();
    let requests = 0;

    const showToast = (save: Save) => {
      save.toast = null;
      // The save's window and replies are over: nothing of it is left to cancel.
      if (save.done === null) saves.delete(save);
      // An error that came after the frame's signal still keeps it out (S170).
      const counted = save.counted.filter((frameId) => {
        const feedback = frameFeedback(frameId);
        const failed =
          feedback.error !== null ||
          (feedback.lastErrorAt !== null && feedback.lastErrorAt >= save.from);
        if (failed) clearFrameUpdated(frameId);
        return !failed;
      });
      if (counted.length === 0) return;
      // M1: a page action's own write keeps its dots, not the toast — including when an earlier
      // save's 5 s window (e.g. from writing direction files right before Adopt) picks up the action's HMR.
      const suppressed =
        pageActionWrote(save.saved.workspaceId, save.saved.appRoot, save.at) ||
        (save.countedAt !== null &&
          pageActionWrote(save.saved.workspaceId, save.saved.appRoot, save.countedAt)) ||
        pageActionWrote(save.saved.workspaceId, save.saved.appRoot, clock());
      if (suppressed) return;
      toast(<SavedToast saved={save.saved} frames={counted.length} />, {
        id: appSavedToastId(save.saved.workspaceId),
        action: { label: "Show", onClick: () => latest.current.fit(counted) },
      });
    };

    const tryCount = (save: Save, frameId: string, at: number) => {
      if (!save.frames.has(frameId) || save.counted.includes(frameId)) return;
      if (at < save.from || at > save.until) return;
      const feedback = frameFeedback(frameId);
      if (feedback.lastCountedAt !== null && at <= feedback.lastCountedAt) return;
      if (feedback.error !== null) return;
      if (feedback.lastErrorAt !== null && feedback.lastErrorAt >= save.from) return;
      save.counted.push(frameId);
      markFrameCounted(frameId, at);
      markFrameUpdated(frameId);
      if (save.counted.length === 1) {
        save.countedAt = at;
        save.toast = setTimeout(() => showToast(save), APP_SAVE_TOAST_DELAY_MS);
      }
    };

    const offSignal = onFrameSignal((frameId, at) => {
      for (const save of saves) tryCount(save, frameId, at);
    });

    const offSaved = designCanvasApi.onDesignAppSaved((saved) => {
      const current = latest.current;
      if (saved.workspaceId !== current.workspaceId) return;
      const at = clock();
      const lookBack = Math.min(saved.elapsedMs + LOOK_BACK_EXTRA_MS, LOOK_BACK_MAX_MS);
      const frames = new Set(
        current.pageFrames
          .filter(
            (frame) =>
              (frame.kind === "app" || frame.kind === "component") &&
              (frame.appRoot ?? ".") === saved.appRoot &&
              current.live.has(frame.id),
          )
          .filter((frame) => frameProbe(frame.id)?.kind === "app")
          .map((frame) => frame.id),
      );
      if (frames.size === 0) return;
      const save: Save = {
        frames,
        at,
        from: at - lookBack,
        until: at + APP_SAVE_WINDOW_MS,
        counted: [],
        countedAt: null,
        saved,
        toast: null,
        done: null,
      };
      saves.add(save);
      // The save stays until its frames' replies are in, and its toast, if one is waiting, has shown.
      save.done = setTimeout(() => {
        save.done = null;
        if (save.toast === null) saves.delete(save);
      }, EXPECT_TIMEOUT_MS);
      // A signal that came before the broadcast, inside the look-back.
      for (const frameId of frames) {
        const signal = frameFeedback(frameId).lastSignalAt;
        if (signal !== null) tryCount(save, frameId, signal);
      }
      for (const frameId of frames) {
        if (save.counted.includes(frameId)) continue;
        requests += 1;
        const requestId = `save-${requests}-${Math.random().toString(36).slice(2, 10)}`;
        void requestFromFrame(
          frameId,
          { type: "expect-update", requestId, sinceMs: lookBack },
          EXPECT_TIMEOUT_MS,
        ).then((reply) => {
          if (!saves.has(save) || !reply || reply.type !== "settled" || !reply.changed) return;
          // The bridge answers a page that never went quiet at its own 5 s (S153), which
          // reaches here just after the window: the answer is about the window, so it counts at its end.
          noteFrameSignal(frameId, "settled", Math.min(clock(), save.until));
        });
      }
    });

    // S312: this run's saves won't be told; say so once, with the way back. S314: a canvas
    // that opens after the watch gave up asks main, so the notice isn't lost while it was closed.
    // S325: each notice waits for, and is checked against, the run the canvas sees running.
    const waiting = new Set<DesignAppSaveWatchOff>();
    const settle = () => {
      for (const off of [...waiting]) {
        const verdict = watchOffVerdict(off, runs.current);
        if (verdict === "wait") continue;
        waiting.delete(off);
        if (verdict === "show") showSaveWatchOff(off);
      }
    };
    settleWatchOff.current = settle;
    const told = (off: DesignAppSaveWatchOff) => {
      if (off.workspaceId !== workspaceId) return;
      waiting.add(off);
      settle();
    };
    const offWatch = designCanvasApi.onDesignAppSaveWatchOff(told);
    // The read's ticket is this effect: a canvas that closed or moved to another workspace
    // before the answer came has ended it, and the answer is dropped.
    let alive = true;
    void designAppApi
      .saveWatchOff(latest.current.chatId, workspaceId)
      .then((list) => {
        if (alive) for (const off of list) told(off);
      })
      .catch(() => undefined);

    return () => {
      alive = false;
      waiting.clear();
      if (settleWatchOff.current === settle) settleWatchOff.current = null;
      offSaved();
      offWatch();
      offSignal();
      for (const save of saves) {
        if (save.toast !== null) clearTimeout(save.toast);
        if (save.done !== null) clearTimeout(save.done);
      }
      saves.clear();
    };
  }, [designLive, workspaceId]);

  // S325: a new status can show a waiting notice's run, or that it ended.
  React.useEffect(() => {
    settleWatchOff.current?.();
  }, [apps]);
}

/**
 * S181: an app frame removed from this chat's canvas forgets its error and
 * mark. Another chat's canvas coming in isn't a removal: those entries stay
 * for when the chat comes back.
 */
export function useForgetRemovedFrames(chatId: string, frames: readonly DesignFrame[]): void {
  const previous = React.useRef<{ chatId: string; ids: ReadonlySet<string> } | null>(null);
  React.useEffect(() => {
    const ids = new Set(
      frames
        .filter((frame) => frame.kind === "app" || frame.kind === "component")
        .map((frame) => frame.id),
    );
    const last = previous.current;
    previous.current = { chatId, ids };
    if (!last || last.chatId !== chatId) return;
    for (const id of last.ids) if (!ids.has(id)) forgetFrameFeedback(id);
  }, [chatId, frames]);
}
