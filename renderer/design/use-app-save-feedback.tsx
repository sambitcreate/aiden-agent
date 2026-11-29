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

import * as React from "react";
import { toast } from "../components/ui";
import { useAppCapabilities } from "../lib/app-capabilities";
import { designAppApi, designCanvasApi } from "../lib/ipc";
import type { DesignAppSaved, DesignAppSaveWatchOff } from "../shared/design-canvas/app-saved";
import type { DesignFrame } from "../shared/design-canvas/schema";
import {
  clearFrameUpdated,
  forgetFrameFeedback,
  frameFeedback,
  markFrameCounted,
  markFrameUpdated,
  noteFrameSignal,
  onFrameSignal,
} from "./app-frame-feedback";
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
  from: number;
  until: number;
  counted: string[];
  saved: DesignAppSaved;
  toast: ReturnType<typeof setTimeout> | null;
  done: ReturnType<typeof setTimeout> | null;
};

/** S314: the save-watch notices already shown, one per app run, so a remount or a late read doesn't repeat one. */
const shownWatchOff = new Set<string>();

export function resetSaveWatchNoticesForTests(): void {
  shownWatchOff.clear();
}

/** S312/S314: once per app run, that this run's saves won't be told, with the way back. */
function showSaveWatchOff(off: DesignAppSaveWatchOff): void {
  const key = `${off.workspaceId}\u0000${off.appRoot}\u0000${off.run}`;
  if (shownWatchOff.has(key)) return;
  shownWatchOff.add(key);
  const app = off.appRoot === "." ? "this app" : off.appRoot;
  toast.info(`Save updates are off for ${app}: Aiden couldn't watch its files. Restart the app to turn them back on.`, {
    id: `design-app-save-watch-off:${off.workspaceId}:${off.appRoot}`,
  });
}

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
  if (saved.own) return <span>{`${plural(saved.own.count, "file", "files")} saved · ${updated} updated`}</span>;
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
        const failed = feedback.error !== null || (feedback.lastErrorAt !== null && feedback.lastErrorAt >= save.from);
        if (failed) clearFrameUpdated(frameId);
        return !failed;
      });
      if (counted.length === 0) return;
      toast(<SavedToast saved={save.saved} frames={counted.length} />, {
        id: `design-app-saved:${save.saved.workspaceId}`,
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
      if (save.counted.length === 1) save.toast = setTimeout(() => showToast(save), APP_SAVE_TOAST_DELAY_MS);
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
          .filter((frame) => frame.kind === "app" && (frame.appRoot ?? ".") === saved.appRoot && current.live.has(frame.id))
          .filter((frame) => frameProbe(frame.id)?.kind === "app")
          .map((frame) => frame.id),
      );
      if (frames.size === 0) return;
      const save: Save = { frames, from: at - lookBack, until: at + APP_SAVE_WINDOW_MS, counted: [], saved, toast: null, done: null };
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
        void requestFromFrame(frameId, { type: "expect-update", requestId, sinceMs: lookBack }, EXPECT_TIMEOUT_MS).then((reply) => {
          if (!saves.has(save) || !reply || reply.type !== "settled" || !reply.changed) return;
          // The bridge answers a page that never went quiet at its own 5 s (S153), which
          // reaches here just after the window: the answer is about the window, so it counts at its end.
          noteFrameSignal(frameId, "settled", Math.min(clock(), save.until));
        });
      }
    });

    // S312: this run's saves won't be told; say so once, with the way back. S314: a canvas
    // that opens after the watch gave up asks main, so the notice isn't lost while it was closed.
    let alive = true;
    const offWatch = designCanvasApi.onDesignAppSaveWatchOff((off) => {
      if (off.workspaceId === latest.current.workspaceId) showSaveWatchOff(off);
    });
    void designAppApi
      .saveWatchOff(latest.current.chatId, workspaceId)
      .then((list) => {
        if (alive && workspaceId === latest.current.workspaceId) for (const off of list) showSaveWatchOff(off);
      })
      .catch(() => undefined);

    return () => {
      alive = false;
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
}

/**
 * S181: an app frame removed from this chat's canvas forgets its error and
 * mark. Another chat's canvas coming in isn't a removal: those entries stay
 * for when the chat comes back.
 */
export function useForgetRemovedFrames(chatId: string, frames: readonly DesignFrame[]): void {
  const previous = React.useRef<{ chatId: string; ids: ReadonlySet<string> } | null>(null);
  React.useEffect(() => {
    const ids = new Set(frames.filter((frame) => frame.kind === "app").map((frame) => frame.id));
    const last = previous.current;
    previous.current = { chatId, ids };
    if (!last || last.chatId !== chatId) return;
    for (const id of last.ids) if (!ids.has(id)) forgetFrameFeedback(id);
  }, [chatId, frames]);
}
