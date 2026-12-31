// Editing words inside an entered page, on the canvas's side. The page's
// bridge does the editing and reports what changed; this decides where it
// goes. A plain text change is written into the page's file when its old
// words are found once there, and ⌘Z puts them back. A formatting change, or
// words that can't be placed, become a comment on that element queued for
// Aiden, as if the person had written it.
//
// Writes go one at a time, in the order they were made, and only once the
// canvas is saved: main finds the page's file in the saved canvas, so while
// the canvas can't be saved it isn't asked.
//
// The page being edited already shows its new words, so a written edit
// reloads only the other frames of the same file. ⌘Z and redo change the file
// under the page, so they reload it. Main's watcher leaves these writes to
// the canvas: the file system can report one write late, or twice, and that
// report would reload the page under the person's next edit.

import * as React from "react";
import { toast } from "../components/ui";
import { designCanvasApi } from "../lib/ipc-design";
import {
  postToDesignPage,
  type DesignBridgeMessage,
  type DesignTextCommand,
} from "../shared/design-canvas/bridge-messages";
import type { DesignPageElement } from "../shared/design-canvas/comments";
import type { DesignCanvas } from "../shared/design-canvas/schema";
import { reverseDesignTextChanges, type DesignTextChange } from "../shared/design-canvas/text-edit";

export type PageTextEditing = { frameId: string; element: DesignPageElement };

type EditMessage = Extract<DesignBridgeMessage, { type: "edit-start" | "edit-end" }>;
type FileEdit = { frameId: string; changes: DesignTextChange[]; stamp?: string };

const HAND_OFF_NOTES = {
  format: "Aiden will make this formatting change with your next message.",
  unplaced:
    "These words appear more than once in the file, so Aiden will make the change with your next message.",
  changed: "The file changed while saving, so Aiden will make this change with your next message.",
  unsaved:
    "The canvas couldn't be saved yet, so Aiden will make this change with your next message.",
} as const;

const squash = (text: string) => text.replace(/\s+/gu, " ").trim();

/** The note Aiden gets for an edit it has to make: what the element was and what the person wants. */
export function pageEditNote(message: Extract<EditMessage, { type: "edit-end" }>): string {
  if (message.plain && message.changes.length > 0) {
    const lines = message.changes.map(
      (change) => `"${squash(change.before)}" to "${squash(change.after)}"`,
    );
    return `Change the text ${lines.join(", and ")} in this element. Keep everything else as it is.`;
  }
  return `Change this element to match my edit, keeping the rest of the page as it is.\nIt was: ${message.beforeHtml}\nMake it: ${message.afterHtml}`;
}

export function usePageTextEdits({
  chatId,
  doc,
  pageWindow,
  queueComment,
  flush,
  reload,
}: {
  chatId: string;
  doc: DesignCanvas;
  /** Reloads every frame of this workspace file, except `keep`, a frame that already shows the change. */
  reload(path: string, keep?: string): void;
  /** Saves the canvas now: main finds the page's frame in the saved canvas. False when it couldn't. */
  flush(): Promise<boolean>;
  pageWindow(frameId: string): Window | null;
  /** Adds a queued comment for Aiden on an element; false when the canvas is full. */
  queueComment(frameId: string, element: DesignPageElement, note: string): boolean;
}) {
  const [editing, setEditing] = React.useState<PageTextEditing | null>(null);
  const history = React.useRef<{ undo: FileEdit[]; redo: FileEdit[] }>({ undo: [], redo: [] });
  /** The last file write on its way; the next one starts after it. */
  const writes = React.useRef<Promise<unknown>>(Promise.resolve());
  const inTurn = React.useCallback((task: () => Promise<void>) => {
    const run = writes.current.then(task, task);
    writes.current = run.catch(() => undefined);
    return run;
  }, []);
  const docRef = React.useRef(doc);
  React.useLayoutEffect(() => {
    docRef.current = doc;
  }, [doc]);

  const fileName = (frameId: string) => {
    const frame = docRef.current.frames.find((entry) => entry.id === frameId);
    return frame?.path?.split("/").pop() ?? frame?.title ?? "the page";
  };

  /** After a write to a frame's file: reloads the frames that don't already show it. */
  const showWritten = React.useCallback(
    (frameId: string, shownInPlace: boolean) => {
      const path = docRef.current.frames.find((entry) => entry.id === frameId)?.path;
      if (path) reload(path, shownInPlace ? frameId : undefined);
    },
    [reload],
  );

  const handToAiden = React.useCallback(
    (
      frameId: string,
      message: Extract<EditMessage, { type: "edit-end" }>,
      why: "format" | "unplaced" | "changed" | "unsaved",
    ) => {
      if (!message.element) {
        toast.error("This edit couldn't be placed. Comment on the element instead.");
        return;
      }
      if (!queueComment(frameId, message.element, pageEditNote(message))) {
        toast.error("This canvas has too many comments. Delete some to send this edit.");
        return;
      }
      toast(HAND_OFF_NOTES[why]);
    },
    [queueComment],
  );

  const onMessage = React.useCallback(
    (frameId: string, message: EditMessage) => {
      if (message.type === "edit-start") {
        setEditing({ frameId, element: message.element });
        return;
      }
      setEditing((current) => (current?.frameId === frameId ? null : current));
      if (message.cancelled) return;
      if (!message.plain) {
        handToAiden(frameId, message, "format");
        return;
      }
      if (message.changes.length === 0) return;
      const edit: FileEdit = {
        frameId,
        changes: message.changes,
        ...(message.element?.sourcePath ? { stamp: message.element.sourcePath } : {}),
      };
      void inTurn(async () => {
        if (!(await flush().catch(() => false))) {
          handToAiden(frameId, message, "unsaved");
          return;
        }
        const result = await designCanvasApi
          .editDesignText(chatId, frameId, edit.changes, edit.stamp)
          .catch(() => null);
        if (!result) {
          toast.error("The page's file couldn't be changed.");
        } else if (result.ok) {
          history.current = { undo: [...history.current.undo, edit].slice(-50), redo: [] };
          showWritten(frameId, true);
          toast.success(`Saved the words to ${fileName(frameId)}.`);
        } else if (
          result.reason === "ambiguous" ||
          result.reason === "not-found" ||
          result.reason === "too-long"
        ) {
          handToAiden(frameId, message, "unplaced");
        } else if (result.reason === "changed") {
          handToAiden(frameId, message, "changed");
        } else if (result.reason !== "unchanged") {
          toast.error("The page's file couldn't be changed.");
        }
      });
    },
    [chatId, flush, handToAiden, inTurn, showWritten],
  );

  const command = React.useCallback(
    (name: DesignTextCommand, value?: string) => {
      if (!editing) return;
      postToDesignPage(pageWindow(editing.frameId), {
        type: "edit-command",
        command: name,
        ...(value !== undefined ? { value } : {}),
      });
    },
    [editing, pageWindow],
  );

  const finish = React.useCallback(
    (cancel: boolean) => {
      if (!editing) return;
      postToDesignPage(pageWindow(editing.frameId), { type: "edit-finish", cancel });
    },
    [editing, pageWindow],
  );

  /** Undo and redo steps queued behind the writes and not yet finished, per direction. */
  const queuedSteps = React.useRef({ undo: 0, redo: 0 });
  /** Bumped when the history is forgotten, so a step already queued leaves the new history alone. */
  const historyGeneration = React.useRef(0);

  /**
   * Writes one file edit back the other way; true when there was one to take.
   * Steps run one at a time behind the writes. Each takes the edit on top of
   * its stack when its turn comes and moves it to the other stack only once the
   * file has it, so a step that can't save the canvas or reach main leaves the
   * edit where it was and the next ⌘Z tries the same one. A step pressed before
   * a canvas change forgot the history still writes the edit it was pressed for.
   */
  const step = React.useCallback(
    (from: "undo" | "redo"): boolean => {
      const stack = history.current[from];
      const pressedFor = stack[stack.length - 1 - queuedSteps.current[from]];
      if (!pressedFor) return false;
      const generation = historyGeneration.current;
      queuedSteps.current[from] += 1;
      const current = () => historyGeneration.current === generation;
      void inTurn(async () => {
        try {
          const latest = history.current[from];
          const edit = current() ? latest[latest.length - 1] : pressedFor;
          if (!edit) return;
          if (!(await flush().catch(() => false))) {
            toast.error(
              "The canvas couldn't be saved, so the file wasn't changed. Try again in a moment.",
            );
            return;
          }
          const changes = from === "undo" ? reverseDesignTextChanges(edit.changes) : edit.changes;
          const result = await designCanvasApi
            .editDesignText(chatId, edit.frameId, changes, edit.stamp)
            .catch(() => null);
          if (!result) {
            toast.error("The page's file couldn't be changed.");
            return;
          }
          const now = history.current[from];
          if (current() && now[now.length - 1] === edit) {
            const other = from === "undo" ? "redo" : "undo";
            history.current = {
              ...history.current,
              [from]: history.current[from].slice(0, -1),
              ...(result.ok ? { [other]: [...history.current[other], edit] } : {}),
            };
          }
          if (result.ok) {
            showWritten(edit.frameId, false);
            toast(
              from === "undo"
                ? `Put back the words in ${fileName(edit.frameId)}.`
                : `Saved the words to ${fileName(edit.frameId)} again.`,
            );
          } else {
            toast.error("The file changed since, so those words can't be put back.");
          }
        } finally {
          queuedSteps.current[from] -= 1;
        }
      });
      return true;
    },
    [chatId, flush, inTurn, showWritten],
  );

  /** A change on the canvas comes after the file edits, so ⌘Z goes to it first. */
  const forget = React.useCallback(() => {
    if (history.current.undo.length > 0 || history.current.redo.length > 0) {
      history.current = { undo: [], redo: [] };
      historyGeneration.current += 1;
    }
  }, []);

  return {
    editing,
    onMessage,
    command,
    finish,
    undo: React.useCallback(() => step("undo"), [step]),
    redo: React.useCallback(() => step("redo"), [step]),
    forget,
  };
}
