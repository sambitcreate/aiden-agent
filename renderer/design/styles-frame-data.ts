// What a Styles frame reads, and the DESIGN.md watch behind it (design mode
// v2 Phase 5b, S237, S238).
//
// - `useDesignSystemRead` asks main's `designCanvas:designSystem` for one app
//   root once it mounts, and again on each `designCanvas:designSystemChanged`
//   for that workspace and app root (a watch failure included). Main reads
//   with `report: false`, so a re-read sends no analytics. A reply for a read
//   that a newer one, another key or an unmount replaced is dropped.
// - `useStylesWatch` sends main the app roots of the Styles frames mounted on
//   the page on screen, whenever that set changes, and `[]` when the canvas
//   hides or unmounts. Every list carries a `seq` taken before the call, so a
//   late list never brings a watch back; an answer for an older list is
//   dropped. `failed` holds the roots whose watch didn't start or failed later.
//
// Which app roots are watched comes from the canvas document and main's own
// checks, never from a page. Nothing here polls or retries.

import * as React from "react";
import { type DesignSystemChanged, type DesignSystemReply } from "../lib/ipc";
import { designCanvasApi } from "../lib/ipc-design";
import type { DesignFrame } from "../shared/design-canvas/schema";

export type DesignSystemRead =
  | { status: "loading" }
  | { status: "ready"; reply: Extract<DesignSystemReply, { status: string }> }
  | { status: "unavailable" };

const LOADING: DesignSystemRead = Object.freeze({ status: "loading" });
const UNAVAILABLE: DesignSystemRead = Object.freeze({ status: "unavailable" });

/** The app roots of the shown page's Styles frames that are drawn (not hidden), once each, in document order. */
export function stylesFrameRoots(frames: readonly DesignFrame[], pageId: string): string[] {
  const roots: string[] = [];
  for (const frame of frames) {
    if (
      frame.kind !== "styles" ||
      frame.pageId !== pageId ||
      frame.hidden ||
      typeof frame.appRoot !== "string"
    )
      continue;
    if (!roots.includes(frame.appRoot)) roots.push(frame.appRoot);
  }
  return roots;
}

/**
 * One app root's DESIGN.md for a Styles frame, while `enabled` (the live
 * design flag); unavailable otherwise, with nothing asked. A re-read keeps
 * the last reply on screen until its answer lands.
 */
export function useDesignSystemRead(
  chatId: string,
  workspaceId: string,
  appRoot: string,
  enabled: boolean,
  refreshTrigger = 0,
): DesignSystemRead {
  const key = `${chatId}\u0000${workspaceId}\u0000${appRoot}`;
  const [state, setState] = React.useState<{ key: string; read: DesignSystemRead }>({
    key,
    read: enabled ? LOADING : UNAVAILABLE,
  });
  const readFnRef = React.useRef<(() => void) | null>(null);

  React.useLayoutEffect(() => {
    if (!enabled) {
      readFnRef.current = null;
      setState({ key, read: UNAVAILABLE });
      return;
    }
    // Each read's ticket is taken before its call; only the newest one lands, and only while mounted.
    let generation = 0;
    let active = true;
    const read = () => {
      const mine = (generation += 1);
      void Promise.resolve()
        .then(() => designCanvasApi.designSystem(chatId, appRoot))
        .then(
          (reply): DesignSystemRead =>
            "error" in reply ? UNAVAILABLE : { status: "ready", reply },
          (): DesignSystemRead => UNAVAILABLE,
        )
        .then((next) => {
          if (active && mine === generation) setState({ key, read: next });
        });
    };
    readFnRef.current = read;
    setState((current) =>
      current.key === key && current.read.status === "ready" ? current : { key, read: LOADING },
    );
    const stop = designCanvasApi.onDesignSystemChanged((event) => {
      if (event.workspaceId === workspaceId && event.appRoot === appRoot) read();
    });
    read();
    return () => {
      active = false;
      if (readFnRef.current === read) readFnRef.current = null;
      stop();
    };
  }, [enabled, key, chatId, workspaceId, appRoot]);

  React.useEffect(() => {
    if (!enabled || refreshTrigger <= 0) return;
    readFnRef.current?.();
  }, [enabled, refreshTrigger]);

  if (!enabled) return UNAVAILABLE;
  // A reply for the key this hook showed before is never this key's.
  return state.key === key ? state.read : LOADING;
}

/** Every list from this window grows the seq, across mounts and reloads, so main never takes an older one (S238). */
let lastSeq = 0;
function nextStylesWatchSeq(): number {
  lastSeq = Math.max(lastSeq + 1, Date.now());
  return lastSeq;
}

const NONE: ReadonlySet<string> = Object.freeze(new Set<string>()) as ReadonlySet<string>;

/** Sends one list; its seq is taken now, before any await. */
function sendStylesWatch(chatId: string, appRoots: string[]) {
  const seq = nextStylesWatchSeq();
  return Promise.resolve().then(() => designCanvasApi.stylesWatch(chatId, { seq, appRoots }));
}

/**
 * Keeps main's DESIGN.md watch on `appRoots` (the shown page's Styles
 * frames) while `shown` (live apps enabled and the canvas on screen).
 * A list that only changes sends the new list; `[]` goes when it empties,
 * the hook moves to another chat, or it unmounts.
 */
export function useStylesWatch(
  chatId: string,
  workspaceId: string,
  appRoots: readonly string[],
  shown: boolean,
): { failed: ReadonlySet<string> } {
  const roots = React.useMemo(() => (shown ? [...new Set(appRoots)] : []), [shown, appRoots]);
  const rootsKey = roots.join("\u0000");
  const watchKey = `${chatId}\u0000${workspaceId}\u0000${rootsKey}`;
  const [failed, setFailed] = React.useState<{ key: string; roots: ReadonlySet<string> }>({
    key: "",
    roots: NONE,
  });
  /** The chat this hook last sent a list for, and whether that list held anything. */
  const sent = React.useRef<{ chatId: string; any: boolean } | null>(null);

  const rootsRef = React.useRef(roots);
  React.useInsertionEffect(() => {
    rootsRef.current = roots;
  }, [roots]);

  React.useLayoutEffect(() => {
    const currentRoots = rootsRef.current;
    const before = sent.current;
    if (before?.any && before.chatId !== chatId)
      void sendStylesWatch(before.chatId, []).catch(() => undefined);
    if (currentRoots.length === 0) {
      if (before?.any && before.chatId === chatId)
        void sendStylesWatch(chatId, []).catch(() => undefined);
      sent.current = { chatId, any: false };
      // Nothing is watched, so no failure is either: the same roots shown again wait for their new answer.
      setFailed((current) => (current.key === "" ? current : { key: "", roots: NONE }));
      return;
    }
    sent.current = { chatId, any: true };
    let active = true;
    const listed = new Set(currentRoots);
    // Failures broadcast while this list's answer is out still count once it lands.
    const told = new Set<string>();
    let fromAnswer: ReadonlySet<string> | null = null;
    const show = () => {
      if (fromAnswer === null) return;
      const next = new Set<string>([...fromAnswer, ...told]);
      setFailed({ key: watchKey, roots: next.size === 0 ? NONE : next });
    };
    const stop = designCanvasApi.onDesignSystemChanged((event: DesignSystemChanged) => {
      if (!event.watchFailed || event.workspaceId !== workspaceId || !listed.has(event.appRoot))
        return;
      told.add(event.appRoot);
      show();
    });
    void sendStylesWatch(chatId, [...currentRoots])
      .then(
        (answer): ReadonlySet<string> =>
          "failed" in answer && Array.isArray(answer.failed)
            ? new Set(answer.failed.filter((root) => listed.has(root)))
            : listed,
        // An unavailable answer or a failed call: no root of this list is watched.
        (): ReadonlySet<string> => listed,
      )
      .then((next) => {
        if (!active) return;
        fromAnswer = next;
        show();
      });
    return () => {
      active = false;
      stop();
    };
    // `roots` is followed through `rootsKey`, so a new array with the same roots sends nothing.
  }, [chatId, workspaceId, rootsKey, watchKey]);

  React.useLayoutEffect(
    () => () => {
      const last = sent.current;
      sent.current = null;
      if (last?.any) void sendStylesWatch(last.chatId, []).catch(() => undefined);
    },
    [],
  );

  return { failed: failed.key === watchKey ? failed.roots : NONE };
}
