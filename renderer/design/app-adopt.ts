// Adopt a direction (design mode v2 Phase 5c, S246, S336, S339, S343, S350,
// S353): the dialog's states, the plan and the confirm, each reply judged by
// the ticket its gesture took, and the success toast's Undo.
//
// Every gesture (open, confirm, Ask Aiden) takes its ticket synchronously,
// before any await. A ticket is:
// - **dialog-current** while its scope epoch, chat, workspace, dialog
//   sequence and set all match: only it may fill or close the dialog, select
//   the original or offer Undo;
// - **scope-current** while only the scope matches (the dialog was cancelled
//   or replaced): its success only toasts;
// - **dead** once the chat or workspace changed or the hook unmounted: it
//   only toasts what main did.
// Main decides every file and frame; the renderer only shows the plan, sends
// it back as `expect`, and says what happened.

import * as React from "react";
import { toast } from "../components/ui";
import {
  type DesignAdoptPlan,
  type DesignAdoptRefusal,
  type DesignAdoptRefusalAt,
  type DesignAdoptResult,
} from "../lib/ipc";
import { designCanvasApi } from "../lib/ipc-design";
import { isMacPlatform } from "../lib/ghostty-terminal/host-platform";
import { focusRegionEntry } from "../lib/focus-regions";
import { directionOf, setDirections } from "../shared/design-canvas/app-directions";
import type { DesignCanvas } from "../shared/design-canvas/schema";
import { addAdoptChip } from "./direction-chips";
import {
  adoptUnrestoredMessage,
  pageActionMessage,
  quietPageActionWrites,
  TRASH_UNDO_WAIT_MS,
  UNSAVED,
  type PageActionError,
} from "./app-page-actions";
import { appSavedToastId } from "./use-app-save-feedback";

/** One Adopt gesture's ticket (S350). */
export type AdoptTicket = {
  scopeSeq: number;
  openSeq: number;
  chatId: string;
  workspaceId: string;
  /** The set original's frame id. */
  setId: string;
  frameId: string;
  appRoot: string;
  route: string;
};

export type AdoptOpener = "menu" | "header";

type Opened = {
  frameId: string;
  opener: AdoptOpener;
  /** Bumped to ask the open dialog to take focus (S336's busy rule). */ focus?: number;
};

export type AdoptState =
  | (Opened & { status: "checking" })
  | (Opened & { status: "ready"; plan: DesignAdoptPlan; changed?: boolean })
  | (Opened & { status: "adopting"; plan: DesignAdoptPlan })
  | (Opened & {
      status: "refused";
      error: DesignAdoptRefusal;
      /** Where main says the refusal is (round 1, m5). */ at?: DesignAdoptRefusalAt;
    })
  | null;

export type AppAdopt = {
  /**
   * Takes the ticket, flushes the pending save, then asks main for the plan
   * (S343). Answers whether a dialog opened, or the open one was asked to
   * take focus; false when nothing did (round 1, m1), as while the set's
   * Adopt is still finishing with its dialog closed, which a toast says.
   */
  openAdopt(frameId: string, opener: AdoptOpener): boolean;
  adoptState: AdoptState;
  /** Ticket at the click; `onConfirmed` runs only on a dialog-current success, just before the dialog closes (S351). */
  confirmAdopt(onConfirmed?: () => void): void;
  /** Adds an adopt chip for the refused direction and puts focus in the composer; never sends (S250). */
  askAidenToAdopt(): void;
  /** Cancel or Esc; an Adopt already sent still finishes in main, and its reply only toasts. */
  closeAdopt(): void;
  /** The direction frames an Adopt in flight dims (S345). */
  dimming: ReadonlySet<string>;
};

/** Said when Adopt is opened on a set whose Adopt is still running with its dialog closed (round 1, m1). */
export const ADOPT_STILL_FINISHING = "Adopt is still finishing for this page.";

/**
 * A locked direction's Adopt, pressed in its header or its More menu, says why
 * (round 2, mi3). One toast per frame: a second press replaces it rather than
 * stacking another the same.
 */
export function toastAdoptLocked(frameId: string): void {
  toast(adoptMessage("locked"), { id: `design-adopt-locked:${frameId}` });
}

/**
 * Why Adopt can't run, or why it stopped, in one plain line (S249). `at` names
 * the route or file main found the refusal at, when it knows (round 1, m5).
 */
export function adoptMessage(
  error: DesignAdoptRefusal | "moved",
  at: DesignAdoptRefusalAt = {},
): string {
  switch (error) {
    case "not-direction":
      return "This frame isn't a direction of a page on this canvas.";
    case "convention":
      return "This direction and its page are made by different kinds of route files.";
    case "changed":
      return "The page's files changed since you opened this. Check again.";
    case "moved":
      return "This chat moved to another workspace, so nothing was changed.";
    default:
      return pageActionMessage(error satisfies PageActionError, "adopt", at);
  }
}

/** Refusals Aiden can still carry out with its own file tools: S249's 5–10, except `io` (S250). */
const ASK_AIDEN: ReadonlySet<DesignAdoptRefusal> = new Set([
  "no-file",
  "config-router",
  "truncated",
  "dynamic",
  "layout",
  "several-files",
  "convention",
  "special-files",
  "not-regular",
  "too-large",
  "relative-imports",
  "route-literal",
]);

/** Whether the dialog offers Ask Aiden to adopt for this refusal. */
export function adoptAsksAiden(error: DesignAdoptRefusal): boolean {
  return ASK_AIDEN.has(error);
}

const NONE: ReadonlySet<string> = new Set();
/** Only what main says about where a refusal is, so a state or toast never carries the rest of a reply. */
function refusalAt(reply: object): DesignAdoptRefusalAt | undefined {
  const { route, file } = reply as DesignAdoptRefusalAt;
  const at: DesignAdoptRefusalAt = {
    ...(typeof route === "string" ? { route } : {}),
    ...(typeof file === "string" ? { file } : {}),
  };
  return at.route === undefined && at.file === undefined ? undefined : at;
}

type Dialog = { openSeq: number; setId: string; frameId: string; appRoot: string; route: string };
/** A success's toast in its three forms: with Undo, with the ⌘Z hint, and after its scope ended. */
type AdoptToastText = { undo: string; hint: string; dead: string };
type Pending = { text: AdoptToastText; workspaceId: string; timer: ReturnType<typeof setTimeout> };

function undoKey(): string {
  return isMacPlatform() ? "⌘Z" : "Ctrl+Z";
}

function filesCount(count: number): string {
  return count === 1 ? "1 file" : `${count} files`;
}

export function useAppAdopt(input: {
  chatId: string;
  workspaceId: string;
  latestDoc: React.RefObject<DesignCanvas>;
  /** doc.revision; keys the pending watch and the stale-dialog check (S336). */
  revision: number;
  /** Passed to addAdoptChip by Ask Aiden to adopt. */
  announce(text: string): void;
  /** The session's newest history entry, by identity; keys the pending watch (S353). */
  historyTop: object | null;
  stepEntry(step: string): object | null;
  undoIfTop(entry: object): boolean;
  flush(): Promise<boolean>;
  select(ids: string[]): void;
  focusCanvas(options?: { unlessMoved?: boolean }): void;
}): AppAdopt {
  const { chatId, workspaceId, revision, historyTop } = input;
  // Read late, so every callback below is stable and sees this render's values.
  const latest = React.useRef(input);
  latest.current = input;
  const scopeSeq = React.useRef(0);
  const scope = React.useRef({ chatId, workspaceId });
  const openSeq = React.useRef(0);
  const dialog = React.useRef<Dialog | null>(null);
  const [adoptState, setAdoptStateRaw] = React.useState<AdoptState>(null);
  const stateRef = React.useRef<AdoptState>(null);
  const setAdoptState = React.useCallback((next: AdoptState) => {
    stateRef.current = next;
    setAdoptStateRaw(next);
  }, []);
  const [dimming, setDimming] = React.useState<ReadonlySet<string>>(NONE);
  const busy = React.useRef(new Set<string>());
  const pending = React.useRef(new Map<number, Pending>());
  // A new wait asks the pending watch to look at once, against a committed history.
  const [waits, setWaits] = React.useState(0);

  const scopeCurrent = React.useCallback(
    (ticket: AdoptTicket) =>
      ticket.scopeSeq === scopeSeq.current &&
      ticket.chatId === scope.current.chatId &&
      ticket.workspaceId === scope.current.workspaceId,
    [],
  );
  const dialogCurrent = React.useCallback(
    (ticket: AdoptTicket) =>
      scopeCurrent(ticket) &&
      ticket.openSeq === openSeq.current &&
      dialog.current?.setId === ticket.setId,
    [scopeCurrent],
  );
  /** Whether the frame is still the same direction (same app root and route) on the latest canvas. */
  const stillDirection = React.useCallback(
    (target: { frameId: string; appRoot: string; route: string }) => {
      const found = directionOf(latest.current.latestDoc.current, target.frameId);
      return (
        found !== null &&
        (found.direction.appRoot ?? ".") === target.appRoot &&
        found.direction.route === target.route
      );
    },
    [],
  );

  const close = React.useCallback(() => {
    openSeq.current += 1;
    dialog.current = null;
    setAdoptState(null);
  }, [setAdoptState]);

  /** The toast for work main did; Undo only through `entry`, this session's own history entry for the step (S353). */
  const showToast = React.useCallback(
    (text: string, entry: object | null, originatingWorkspaceId: string) => {
      // Clear any lingering app-saved toast for the originating workspace so it never stacks with Adopt's toast.
      toast.dismiss(appSavedToastId(originatingWorkspaceId));
      if (!entry) {
        toast(text);
        return;
      }
      toast(text, {
        action: {
          label: "Undo",
          onClick: () => {
            if (!latest.current.undoIfTop(entry))
              toast(`Undo isn't available here. Press ${undoKey()} to undo the Adopt step.`);
          },
        },
      });
    },
    [],
  );

  const drain = React.useCallback(() => {
    for (const entry of pending.current.values()) {
      clearTimeout(entry.timer);
      // Another chat or workspace is on screen now: no Undo, and no ⌘Z hint for this canvas.
      showToast(entry.text.dead, null, entry.workspaceId);
    }
    pending.current.clear();
  }, [showToast]);

  // The scope reset (S336, S350): before the pending watch, so a switch drains
  // every wait before the new scope's history is looked at.
  React.useLayoutEffect(() => {
    scopeSeq.current += 1;
    scope.current = { chatId, workspaceId };
    openSeq.current += 1;
    dialog.current = null;
    // Round 1 (n8): nothing to reset on a first mount (or with design live off), so no extra render.
    if (stateRef.current !== null) setAdoptState(null);
    setDimming((current) => (current.size === 0 ? current : NONE));
    const busySet = busy.current;
    busySet.clear();
    return () => {
      scopeSeq.current += 1;
      openSeq.current += 1;
      dialog.current = null;
      busySet.clear();
      drain();
    };
  }, [chatId, workspaceId, setAdoptState, drain]);

  // The pending watch (S353): a dialog-current success waits for the canvas
  // history to hold Adopt's own step. On top now, it offers Undo; under a
  // newer edit, it says ⌘Z.
  React.useLayoutEffect(() => {
    for (const [step, entry] of [...pending.current]) {
      const held = latest.current.stepEntry(`app-adopt:${step}`);
      if (!held) continue;
      clearTimeout(entry.timer);
      pending.current.delete(step);
      if (held === historyTop) showToast(entry.text.undo, held, entry.workspaceId);
      else showToast(entry.text.hint, null, entry.workspaceId);
    }
  }, [revision, historyTop, waits, showToast]);

  // A dialog whose frame another writer removed or retargeted closes; a later
  // ⌘Z that brings the frame back can't pop it open again (S356). An adopting
  // dialog waits for its reply: Adopt's own step removes the frame.
  React.useLayoutEffect(() => {
    const shown = dialog.current;
    const status = stateRef.current?.status;
    if (!shown || status === undefined || status === "adopting") return;
    if (!stillDirection(shown)) close();
  }, [revision, historyTop, stillDirection, close]);

  const takeTicket = React.useCallback(
    (frameId: string, setId: string, appRoot: string, route: string): AdoptTicket => ({
      scopeSeq: scopeSeq.current,
      openSeq: openSeq.current,
      chatId: scope.current.chatId,
      workspaceId: scope.current.workspaceId,
      setId,
      frameId,
      appRoot,
      route,
    }),
    [],
  );

  const openAdopt = React.useCallback(
    (frameId: string, opener: AdoptOpener) => {
      const found = directionOf(latest.current.latestDoc.current, frameId);
      if (!found || found.direction.route === undefined) return false;
      const setId = found.original.id;
      const current = stateRef.current;
      const askFocus = (shown: NonNullable<AdoptState>) =>
        setAdoptState({ ...shown, focus: (shown.focus ?? 0) + 1 });
      // Round 1 (n6): this frame's dialog is open already: it only takes focus, with no new flush or plan.
      if (current && dialog.current?.frameId === frameId) {
        askFocus(current);
        return true;
      }
      if (busy.current.has(`${scopeSeq.current}:${setId}`)) {
        // One Adopt per set at a time: only the dialog already open for it takes focus.
        if (current && dialog.current?.setId === setId) {
          askFocus(current);
          return true;
        }
        // Round 1 (m1): its dialog was closed while Adopt runs; say so rather than nothing.
        toast(ADOPT_STILL_FINISHING);
        return false;
      }
      openSeq.current += 1;
      const appRoot = found.direction.appRoot ?? ".";
      const route = found.direction.route;
      const ticket = takeTicket(frameId, setId, appRoot, route);
      dialog.current = { openSeq: ticket.openSeq, setId, frameId, appRoot, route };
      setAdoptState({ frameId, opener, status: "checking" });
      void (async () => {
        const saved = await latest.current.flush().catch(() => false);
        if (!saved) {
          if (dialogCurrent(ticket)) {
            close();
            toast.error(UNSAVED);
          }
          return;
        }
        if (!dialogCurrent(ticket)) return;
        const reply = await designCanvasApi
          .planDesignAppAdopt(ticket.chatId, { frameId })
          .catch(() => ({ error: "io" as const }));
        // A reply that fills the dialog needs its dialog and its frame (S346).
        if (!dialogCurrent(ticket) || !stillDirection(ticket)) return;
        if ("plan" in reply) {
          setAdoptState({ frameId, opener, status: "ready", plan: reply.plan });
          return;
        }
        const at = refusalAt(reply);
        setAdoptState({
          frameId,
          opener,
          status: "refused",
          error: reply.error,
          ...(at ? { at } : {}),
        });
      })();
      return true;
    },
    [close, dialogCurrent, setAdoptState, stillDirection, takeTicket],
  );

  const confirmAdopt = React.useCallback(
    (onConfirmed?: () => void) => {
      const current = stateRef.current;
      const shown = dialog.current;
      if (!current || current.status !== "ready" || !shown) return;
      const ticket = takeTicket(shown.frameId, shown.setId, shown.appRoot, shown.route);
      const key = `${ticket.scopeSeq}:${ticket.setId}`;
      if (busy.current.has(key)) return;
      busy.current.add(key);
      const { plan } = current;
      const doc = latest.current.latestDoc.current;
      const original = doc.frames.find((frame) => frame.id === ticket.setId);
      const dimmed = original ? setDirections(doc, original).frameIds : [ticket.frameId];
      setDimming((now) => new Set([...now, ...dimmed]));
      setAdoptState({ frameId: current.frameId, opener: current.opener, status: "adopting", plan });
      // Round 1 (M1): from the click, this app's saves are Adopt's own and don't toast (4b); the reply sets the end.
      const quiet = quietPageActionWrites(ticket.workspaceId, ticket.appRoot);
      // Round 2 (mi1): once the invoke is sent, main may write (and roll back) whatever it answers.
      let sent = false;
      const texts = (result: Extract<DesignAdoptResult, { adopted: unknown }>): AdoptToastText => {
        // Round 1 (n1): the same count of files in every form, the adopted direction's own file included.
        const moved = `Adopted v${result.n} into ${result.adopted.original}. Moved ${filesCount(result.adopted.trashed.length)} to the Trash.`;
        return { undo: moved, hint: `${moved} Press ${undoKey()} to undo.`, dead: moved };
      };
      void (async () => {
        try {
          const saved = await latest.current.flush().catch(() => false);
          if (!saved) {
            if (dialogCurrent(ticket)) {
              close();
              toast.error(UNSAVED);
            }
            return;
          }
          // Cancelled or switched before anything was sent: nothing to send.
          if (!dialogCurrent(ticket)) return;
          sent = true;
          const reply: DesignAdoptResult = await designCanvasApi
            .adoptDesignAppDirection(ticket.chatId, {
              frameId: ticket.frameId,
              workspaceId: ticket.workspaceId,
              expect: {
                original: plan.original.file,
                trashed: plan.trashed.map((entry) => entry.file),
              },
            })
            .catch(() => ({ error: "io" as const }));
          if ("adopted" in reply) {
            const text = texts(reply);
            // The frame's existence isn't checked: main's step removed it before the invoke answered (S346).
            if (!dialogCurrent(ticket)) {
              showToast(scopeCurrent(ticket) ? text.hint : text.dead, null, ticket.workspaceId);
              return;
            }
            onConfirmed?.();
            close();
            latest.current.select([reply.originalFrameId]);
            latest.current.focusCanvas({ unlessMoved: true });
            const timer = setTimeout(() => {
              const waiting = pending.current.get(reply.revision);
              if (waiting?.timer !== timer) return;
              pending.current.delete(reply.revision);
              showToast(text.hint, null, ticket.workspaceId);
            }, TRASH_UNDO_WAIT_MS);
            pending.current.set(reply.revision, { text, workspaceId: ticket.workspaceId, timer });
            setWaits((count) => count + 1);
            return;
          }
          if (
            reply.error === "changed" &&
            reply.plan &&
            dialogCurrent(ticket) &&
            stillDirection(ticket)
          ) {
            setAdoptState({
              frameId: current.frameId,
              opener: current.opener,
              status: "ready",
              plan: reply.plan,
              changed: true,
            });
            return;
          }
          if (dialogCurrent(ticket)) close();
          // Round 1 (n4): `changed` for a frame that's no longer this direction has nothing left to check again.
          const error =
            reply.error === "changed" && !stillDirection(ticket)
              ? latest.current.latestDoc.current.frames.some((frame) => frame.id === ticket.frameId)
                ? "not-direction"
                : "not-found"
              : reply.error;
          const message = adoptMessage(error, refusalAt(reply));
          const unrestored = adoptUnrestoredMessage(reply.unrestored ?? [], plan.original.file);
          toast.error(unrestored ? `${message} ${unrestored}` : message);
        } finally {
          // Any reply ends the window its save window later, so a refusal's rollback saves don't toast over its error;
          // only a confirm that never sent forgets it at once.
          if (sent) quiet.replied();
          else quiet.unsent();
          // A scope change already cleared these, and the new scope's are its own.
          if (scopeCurrent(ticket)) {
            busy.current.delete(key);
            setDimming((now) => {
              const next = new Set(now);
              for (const id of dimmed) next.delete(id);
              return next.size === 0 ? NONE : next;
            });
          }
        }
      })();
    },
    [close, dialogCurrent, scopeCurrent, setAdoptState, showToast, stillDirection, takeTicket],
  );

  const askAidenToAdopt = React.useCallback(() => {
    const current = stateRef.current;
    if (!current || current.status !== "refused") return;
    const { chatId: chat, workspaceId: workspace } = scope.current;
    const answer = addAdoptChip({
      chatId: chat,
      workspaceId: workspace,
      doc: latest.current.latestDoc.current,
      frameId: current.frameId,
      reason: current.error,
      announce: latest.current.announce,
    });
    // It doesn't send: the person finishes the message in the composer. Focus
    // goes there first, so the dialog's close leaves it there (S354).
    if (answer === "added" || answer === "replaced") focusRegionEntry("composer")?.focus();
    close();
  }, [close]);

  return { openAdopt, adoptState, confirmAdopt, askAidenToAdopt, closeAdopt: close, dimming };
}
