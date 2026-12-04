// The design canvas controller: loads the workspace canvas through one of its
// chats, shows edits at once, saves them 800 ms after the last one with the
// revision they started from, and keeps undo history. Where the chat looks at
// the canvas (its page, pans and zooms) is not in the document: that is
// `useDesignView`'s, so none of it is saved here or undone. Follows Create Images' autosave
// (renderer/images/workflow-session-core.ts) for the debounce and revisions.
//
// Edits are kept as the functions that made them until a save lands, so a
// revision conflict (another chat of the workspace, or Aiden) can
// take the stored canvas and replay this window's edits on top: neither
// side's change is lost. That replay happens once; a second conflict in a row
// keeps the edits on top of the newest stored canvas and reports an error
// rather than looping. A save the app cannot deliver also reports an error.
// Either way the edits wait for the next edit to try again. Leaving the canvas
// saves at once, and edits that still cannot be saved keep trying a few times
// after the canvas has closed. Until they are saved they count as unsaved work:
// quitting, closing or reloading tries them once more and then asks the person
// before discarding them, as it does for the Files editor and Create Images.
//
// Undo and redo are saved as the frames they change, not as whole canvases.
// Taking in another writer's canvas keeps the history: Aiden's canvas changes
// from one of this chat's replies become one undo step (the person's own edit
// in between starts a new one), and any other writer's change, another chat's
// reply included, is carried into every kept step, so undo never takes back
// what was changed elsewhere. A fetch or
// a save's reply can bring a reply's revision before its announcement does;
// the history is then built again when the announcement arrives, unless the
// person has made a step of their own since. A change the person made
// through main (Send to canvas placing a visual) is announced as a step of
// its own and taken in the same way, so it undoes alone. An edit the person makes
// without a step of its own (a text frame growing to fit, say) is kept out of
// an Aiden reply's step, so undoing the reply leaves it.

import * as React from "react";
import { designCanvasApi } from "../lib/ipc-design";
import { registerLifecycleFlush, setRendererLifecycleGuard } from "../lib/lifecycle-guard";
import { applyStoredClaims } from "../shared/design-canvas/chat-pages";
import {
  isAppRouteKey,
  shownAppRoutes,
  shownComponentCards,
  type DesignCanvas,
} from "../shared/design-canvas/schema";
import {
  carryUnrecorded,
  changesBetween,
  keepUnchanged,
  record,
  redo,
  takeIn,
  undo,
  type CanvasHistory,
} from "./canvas-history-core";
import {
  hasRefusedDesignCanvas,
  registerRefusedDesignCanvas,
  resetRefusedDesignCanvasStoreForTests,
} from "./design-refused-store";

export const DESIGN_CANVAS_SAVE_DELAY_MS = 800;
/** How long a closed canvas waits before each further try at edits it could not save. */
export const DESIGN_CANVAS_CLOSED_RETRY_MS: readonly number[] = [2_000, 5_000, 15_000, 30_000];

const MAX_UNSETTLED_CHANGES = 50;
const MAX_REVISION_LOOKBACK = 1_000;

export type DesignCanvasMutation = (doc: DesignCanvas) => DesignCanvas;
export type DesignCanvasStatus = "loading" | "ready" | "saving" | "error";
export type DesignCanvasSaveError = "refused" | "error" | null;

export interface DesignCanvasSyncView {
  doc: DesignCanvas | undefined;
  status: DesignCanvasStatus;
  saveError: DesignCanvasSaveError;
  canUndo: boolean;
  canRedo: boolean;
  /**
   * 5c (S353): the newest entry of the undo history, or null. Compared by
   * identity only: it changes whenever a step is pushed, undone or carried.
   */
  historyTop: object | null;
}

export interface DesignCanvasGuardState {
  dirty: boolean;
  saving: boolean;
}

/**
 * `moved` is terminal: a save found the chat had left this workspace, so the
 * session dropped its edits and history, stopped listening and ignores
 * everything after. The flush is not complete (the edits never reached the
 * store), yet nothing is left that the close guard should ask about.
 */
export type DesignCanvasLifecycle = "open" | "closing" | "disposed" | "moved";

export type DesignCanvasTimer =
  | { readonly kind: "debounce"; readonly delayMs: number }
  | { readonly kind: "closed_retry"; readonly delayMs: number; readonly attemptIndex: number };

export interface DesignCanvasInFlightSave {
  readonly batch: readonly DesignCanvasMutation[];
  readonly doc: DesignCanvas;
  readonly baseRevision: number;
  readonly undone: readonly string[];
  /** 5c (S330): the app route keys a redo took off, sent as `redoneRoutes`. */
  readonly redone: readonly string[];
  /** 6a (S410, M7, n-B): component card keys an undo took off, sent as `undoneCards`. */
  readonly undoneCards: readonly string[];
  readonly replayed: boolean;
  readonly source: "open" | "close" | "flush";
}

export type DesignCanvasSavePhase =
  | { readonly kind: "idle" }
  | { readonly kind: "saving"; readonly save: DesignCanvasInFlightSave };

export interface DesignCanvasTakenIn {
  readonly before: DesignCanvas;
  readonly from: DesignCanvas;
  readonly to: DesignCanvas;
}

/**
 * What changed the history without a step of the person's: a stored canvas
 * taken in, which may turn out to be a reply's; what the store kept over this
 * window's own save (its chats' pages), which is never a reply's and so is
 * always carried into every step; or an unrecorded edit.
 */
export type DesignCanvasHistoryChange =
  | { readonly takenIn: DesignCanvasTakenIn }
  | { readonly carried: DesignCanvasTakenIn }
  | { readonly unrecorded: DesignCanvasMutation };

/**
 * The history before a take-in that may still turn out to be an Aiden reply's,
 * and every change to it since, so the history can be built again once the
 * late announcements say whose they were. The person's own step ends it.
 */
export interface DesignCanvasUnsettledHistory {
  readonly base: CanvasHistory;
  readonly changes: readonly DesignCanvasHistoryChange[];
}

export interface DesignCanvasSyncState {
  readonly lifecycle: DesignCanvasLifecycle;
  /** The last canvas the store confirmed: the base every save is made from. */
  readonly server: DesignCanvas | null;
  readonly local: DesignCanvas | null;
  /** Edits not yet confirmed, oldest first; replayed onto the stored canvas after a conflict. */
  readonly unsent: readonly DesignCanvasMutation[];
  readonly savePhase: DesignCanvasSavePhase;
  readonly timer: DesignCanvasTimer | null;
  readonly history: CanvasHistory;
  /**
   * App routes (`appRouteKey`, 3b) an undo took off the canvas. The save says
   * so, and the store does not remember them as removed by the person, so
   * Aiden writing or placing one again shows it. A later edit or redo that
   * takes one off makes it the person's removal again.
   */
  readonly undoneRoutes: ReadonlySet<string>;
  /**
   * 5c (S330): app route keys (`appRouteKey`) a redo took off, so main can
   * tell a redo of a main-side step (Adopt) from the person's own removal.
   * Follows `undoneRoutes`' rules with the roles swapped: any other edit that
   * takes a key off, or a canvas that shows it again, forgets it.
   */
  readonly redonePages: ReadonlySet<string>;
  /**
   * 6a (S410, M7, n-B): component card keys (`componentCardKey`) an undo took
   * off the canvas. Mirrors `undoneRoutes`: redo or a person edit forgets the
   * key so the removal records cleanly.
   */
  readonly undoneCards: ReadonlySet<string>;
  /**
   * 5c (S353): for each person step made through main (`person:<step>`), the
   * history entry it pushed, while the history still holds that very object.
   * A carried-over history holds new objects, so its entries are not these.
   */
  readonly personSteps: ReadonlyMap<string, DesignCanvas>;
  readonly failed: boolean;
  readonly failedReason: DesignCanvasSaveError;
  /** The newest revision another writer announced. */
  readonly announced: number;
  /**
   * The undo step each announced revision belongs to: the Aiden reply it came
   * from, or the person's own step made through main (Send to canvas), or
   * null when it is neither and so is carried into every step.
   */
  readonly aidenRevisions: ReadonlyMap<number, string | null>;
  readonly unsettled: DesignCanvasUnsettledHistory | null;
  /** Next index in `DESIGN_CANVAS_CLOSED_RETRY_MS` to wait after a failed closed save. */
  readonly closedRetryNextIndex: number;
  /** Whether a flush or close arrived while a save was already in flight. */
  readonly flushQueuedWhileSaving: boolean;
  /** Whether the 800 ms debounce elapsed for newer edits while a save was already in flight. */
  readonly debounceElapsedWhileSaving: boolean;
}

export type DesignCanvasSyncEvent =
  | { readonly type: "load_succeeded"; readonly doc: DesignCanvas }
  | { readonly type: "load_failed" }
  | {
      readonly type: "restore_refused";
      readonly server: DesignCanvas;
      readonly local: DesignCanvas;
      readonly history: CanvasHistory;
      readonly announced: number;
    }
  | {
      readonly type: "change";
      readonly mutate: DesignCanvasMutation;
      readonly recordHistory: boolean;
    }
  | { readonly type: "undo" }
  | { readonly type: "redo" }
  | { readonly type: "discard_local" }
  | { readonly type: "debounce_fired" }
  | { readonly type: "closed_retry_fired" }
  | { readonly type: "flush_requested" }
  | {
      readonly type: "save_succeeded";
      readonly revision: number;
      /** The store's own chats' pages and page marks, when its merge kept them over what was sent. */
      readonly storedClaims?: DesignCanvasStoredClaims;
    }
  | { readonly type: "save_conflicted"; readonly doc: DesignCanvas }
  | { readonly type: "save_refused" }
  /** The chat left this workspace: its edits belong to a canvas it no longer shows. */
  | { readonly type: "save_moved"; readonly workspaceId: string }
  | { readonly type: "save_failed" }
  | {
      readonly type: "announcement";
      readonly revision: number;
      readonly aidenTurn?: string;
      readonly step?: string;
    }
  | { readonly type: "refetch_succeeded"; readonly doc: DesignCanvas }
  | { readonly type: "dispose" };

/** The claims (chat id to page id) and `namedFor` marks (page id to chat id) a save stored. */
export interface DesignCanvasStoredClaims {
  readonly chatPages: Readonly<Record<string, string>>;
  readonly namedFor: Readonly<Record<string, string>>;
}

export type DesignCanvasSyncEffect =
  | { readonly type: "schedule_timer"; readonly timer: DesignCanvasTimer }
  | { readonly type: "cancel_timer" }
  | {
      readonly type: "start_save";
      readonly doc: DesignCanvas;
      readonly baseRevision: number;
      readonly undone: readonly string[];
      readonly redone: readonly string[];
      readonly undoneCards: readonly string[];
    }
  | { readonly type: "refetch" }
  | { readonly type: "unsubscribe" }
  /** Tells the hook the workspace the chat is in now, so that canvas opens instead. */
  | { readonly type: "moved"; readonly workspaceId: string }
  | { readonly type: "finish" };

export interface DesignCanvasTransition {
  readonly state: DesignCanvasSyncState;
  readonly effects: readonly DesignCanvasSyncEffect[];
}

interface CanvasSync {
  change(mutate: DesignCanvasMutation, recordHistory: boolean): void;
  undo(): void;
  redo(): void;
  /** Drops unpersisted local edits, restores the last stored server document, and refetches if newer revisions were announced. */
  discard(): void;
  /** Saves what is pending now; true when nothing is left unsaved. */
  flush(): Promise<boolean>;
  stepEntry(step: string): object | null;
  undoIfTop(entry: object): boolean;
  dispose(): void;
}

const EMPTY_HISTORY: CanvasHistory = { past: [], future: [] };

export function createInitialDesignCanvasSyncState(): DesignCanvasSyncState {
  return {
    lifecycle: "open",
    server: null,
    local: null,
    unsent: [],
    savePhase: { kind: "idle" },
    timer: null,
    history: EMPTY_HISTORY,
    undoneRoutes: new Set(),
    redonePages: new Set(),
    undoneCards: new Set(),
    personSteps: new Map(),
    failed: false,
    failedReason: null,
    announced: 0,
    aidenRevisions: new Map(),
    unsettled: null,
    closedRetryNextIndex: 0,
    flushQueuedWhileSaving: false,
    debounceElapsedWhileSaving: false,
  };
}

export function selectDesignCanvasView(state: DesignCanvasSyncState): DesignCanvasSyncView {
  return {
    doc: state.local ?? undefined,
    status:
      state.local === null
        ? state.failed
          ? "error"
          : "loading"
        : state.failed
          ? "error"
          : state.unsent.length > 0 || state.savePhase.kind === "saving"
            ? "saving"
            : "ready",
    saveError: state.local !== null && state.failed ? state.failedReason : null,
    canUndo: state.history.past.length > 0,
    canRedo: state.history.future.length > 0,
    historyTop: historyTopOf(state.history),
  };
}

function historyTopOf(history: CanvasHistory): DesignCanvas | null {
  return history.past[history.past.length - 1] ?? null;
}

export function selectDesignCanvasGuard(state: DesignCanvasSyncState): DesignCanvasGuardState {
  if (state.lifecycle === "disposed" || state.lifecycle === "moved")
    return { dirty: false, saving: false };
  return {
    dirty: state.unsent.length > 0 || (state.local !== null && state.failed),
    saving: state.savePhase.kind === "saving",
  };
}

export function isDesignCanvasFlushComplete(state: DesignCanvasSyncState): boolean {
  // A refused canvas is not kept as unsent edits, so `failed` says it too, and
  // edits a move dropped never reached the store either.
  return (
    state.lifecycle !== "moved" &&
    state.local !== null &&
    state.unsent.length === 0 &&
    !state.failed
  );
}

/** The one Aiden reply that made every revision after `from` up to `to`, if one did. */
function aidenTurnBetween(
  aidenRevisions: ReadonlyMap<number, string | null>,
  from: number,
  to: number,
): string | undefined {
  if (to <= from || to - from > MAX_REVISION_LOOKBACK) return undefined;
  const turn = aidenRevisions.get(to);
  if (typeof turn !== "string") return undefined;
  for (let revision = from + 1; revision < to; revision += 1) {
    if (aidenRevisions.get(revision) !== turn) return undefined;
  }
  return turn;
}

/**
 * Whether the revisions after `from` up to `to` may still turn out to be one
 * reply's: some are not announced yet, and every announced one is that reply's.
 * A fetch or a save's reply can bring a revision before its announcement does.
 */
function mayBeOneReply(
  aidenRevisions: ReadonlyMap<number, string | null>,
  from: number,
  to: number,
): boolean {
  if (to <= from || to - from > MAX_REVISION_LOOKBACK) return false;
  let turn: string | undefined;
  let unknown = false;
  for (let revision = from + 1; revision <= to; revision += 1) {
    const seen = aidenRevisions.get(revision);
    if (seen === undefined) unknown = true;
    else if (seen === null || (turn !== undefined && seen !== turn)) return false;
    else turn = seen;
  }
  return unknown;
}

const PERSON_STEP = "person:";

type HistoryWithSteps = { history: CanvasHistory; personSteps: ReadonlyMap<string, DesignCanvas> };

/** The person steps whose entry the history still holds (S353); the rest are forgotten. */
function keepHeldSteps(
  steps: ReadonlyMap<string, DesignCanvas>,
  history: CanvasHistory,
): ReadonlyMap<string, DesignCanvas> {
  if (steps.size === 0) return steps;
  const held = new Set(history.past);
  let all = true;
  for (const entry of steps.values()) {
    if (!held.has(entry)) {
      all = false;
      break;
    }
  }
  if (all) return steps;
  return new Map([...steps].filter(([, entry]) => held.has(entry)));
}

/**
 * Takes a stored canvas into the history (`takeIn`), and when the change is a
 * person step's, remembers the entry that step pushed or joined: the newest
 * one. Shared by a live take-in and the rebuild after a late announcement,
 * so both name the same entry (S353, round 5).
 */
function takeInNotingSteps(
  built: HistoryWithSteps,
  change: { before: DesignCanvas; from: DesignCanvas; to: DesignCanvas; aidenTurn?: string },
): HistoryWithSteps {
  const history = takeIn(built.history, change);
  let personSteps = built.personSteps;
  const turn = change.aidenTurn;
  const top = historyTopOf(history);
  if (
    turn !== undefined &&
    turn.startsWith(PERSON_STEP) &&
    history.aidenTurn === turn &&
    top &&
    personSteps.get(turn) !== top
  ) {
    personSteps = new Map(personSteps).set(turn, top);
  }
  return { history, personSteps: keepHeldSteps(personSteps, history) };
}

/**
 * An unrecorded edit made in every kept step (`carryUnrecorded`): it pushes
 * no step, so each remembered entry follows to its new object at the same
 * place (S357). Every other carry, another writer's change, forgets them.
 */
function carryUnrecordedNotingSteps(
  built: HistoryWithSteps,
  edit: DesignCanvasMutation,
): HistoryWithSteps {
  const history = carryUnrecorded(built.history, edit);
  if (history.past === built.history.past || built.personSteps.size === 0)
    return { history, personSteps: built.personSteps };
  const personSteps = new Map<string, DesignCanvas>();
  for (const [turn, entry] of built.personSteps) {
    const at = built.history.past.indexOf(entry);
    if (at >= 0 && history.past[at]) personSteps.set(turn, history.past[at]!);
  }
  return { history, personSteps };
}

function historyAfter(
  base: CanvasHistory,
  changes: readonly DesignCanvasHistoryChange[],
  aidenRevisions: ReadonlyMap<number, string | null>,
  personSteps: ReadonlyMap<string, DesignCanvas>,
): HistoryWithSteps {
  return changes.reduce<HistoryWithSteps>(
    (built, change) => {
      if ("unrecorded" in change) return carryUnrecordedNotingSteps(built, change.unrecorded);
      if ("carried" in change) return takeInNotingSteps(built, change.carried);
      const { from, to } = change.takenIn;
      return takeInNotingSteps(built, {
        ...change.takenIn,
        aidenTurn: aidenTurnBetween(aidenRevisions, from.revision, to.revision),
      });
    },
    // The rebuild starts from the base, so only the steps the base holds carry in.
    { history: base, personSteps: keepHeldSteps(personSteps, base) },
  );
}

function appendUnsettledChange(
  unsettled: DesignCanvasUnsettledHistory | null,
  change: DesignCanvasHistoryChange,
): DesignCanvasUnsettledHistory | null {
  if (!unsettled || unsettled.changes.length >= MAX_UNSETTLED_CHANGES) return null;
  return { base: unsettled.base, changes: [...unsettled.changes, change] };
}

function settleUnsettledIfKnown(
  unsettled: DesignCanvasUnsettledHistory | null,
  aidenRevisions: ReadonlyMap<number, string | null>,
): DesignCanvasUnsettledHistory | null {
  if (!unsettled) return null;
  const open = unsettled.changes.some(
    (change) =>
      "takenIn" in change &&
      mayBeOneReply(aidenRevisions, change.takenIn.from.revision, change.takenIn.to.revision),
  );
  return open ? unsettled : null;
}

/** Forgets announcements nothing can ask about any more. */
function forgetOldRevisions(
  aidenRevisions: ReadonlyMap<number, string | null>,
  unsettled: DesignCanvasUnsettledHistory | null,
  server: DesignCanvas | null,
): ReadonlyMap<number, string | null> {
  const first = unsettled?.changes.find((change) => "takenIn" in change);
  const floor =
    first && "takenIn" in first ? first.takenIn.from.revision : (server?.revision ?? -1);
  let hasOld = false;
  for (const revision of aidenRevisions.keys()) {
    if (revision <= floor) {
      hasOld = true;
      break;
    }
  }
  if (!hasOld) return aidenRevisions;
  const kept = new Map<number, string | null>();
  for (const [revision, value] of aidenRevisions) {
    if (revision > floor) kept.set(revision, value);
  }
  return kept;
}

/**
 * A route key a step took off that is shown again (a redo, an undo, Aiden,
 * another window) is no longer that step's: if it is taken off later, that
 * removal is someone's own.
 */
function pruneShownStepKeys(
  keys: ReadonlySet<string>,
  local: DesignCanvas | null,
  shownOf: (doc: DesignCanvas) => ReadonlySet<string> = shownAppRoutes,
): ReadonlySet<string> {
  if (keys.size === 0 || !local) return keys;
  const shown = shownOf(local);
  let changed = false;
  for (const key of keys) {
    if (shown.has(key)) {
      changed = true;
      break;
    }
  }
  if (!changed) return keys;
  const next = new Set<string>();
  for (const key of keys) {
    if (!shown.has(key)) next.add(key);
  }
  return next;
}

/** Tracks the route/card keys an edit takes off: the step that `adds` notes them, any other edit forgets them. */
function updateStepKeysForEdit(
  keys: ReadonlySet<string>,
  before: DesignCanvas,
  after: DesignCanvas,
  adds: boolean,
  shownOf: (doc: DesignCanvas) => ReadonlySet<string> = shownAppRoutes,
): ReadonlySet<string> {
  const shown = shownOf(after);
  let next: Set<string> | null = null;
  for (const key of shownOf(before)) {
    if (shown.has(key)) continue;
    if (adds) {
      if (!keys.has(key)) {
        next ??= new Set(keys);
        next.add(key);
      }
    } else if (keys.has(key)) {
      next ??= new Set(keys);
      next.delete(key);
    }
  }
  return pruneShownStepKeys(next ?? keys, after, shownOf);
}

type StepKeys = Pick<DesignCanvasSyncState, "undoneRoutes" | "redonePages" | "undoneCards">;

/** Step key sets pruned against `local`: `undoneRoutes`, `redonePages` (S330), and `undoneCards` (6a, M7, n-B). */
function pruneStepKeys(state: StepKeys, local: DesignCanvas | null): StepKeys {
  return {
    undoneRoutes: pruneShownStepKeys(state.undoneRoutes, local, shownAppRoutes),
    redonePages: pruneShownStepKeys(state.redonePages, local, shownAppRoutes),
    undoneCards: pruneShownStepKeys(state.undoneCards, local, shownComponentCards),
  };
}

function replayMutations(base: DesignCanvas, edits: readonly DesignCanvasMutation[]): DesignCanvas {
  return edits.reduce((doc, edit) => edit(doc), base);
}

/** Moves the stored canvas on to `stored`, keeping the history. */
function takeInStored(
  state: DesignCanvasSyncState,
  stored: DesignCanvas,
  before: DesignCanvas,
): {
  server: DesignCanvas;
  history: CanvasHistory;
  personSteps: ReadonlyMap<string, DesignCanvas>;
  unsettled: DesignCanvasUnsettledHistory | null;
  aidenRevisions: ReadonlyMap<number, string | null>;
} {
  const from = state.server!;
  const to = keepUnchanged(from, stored);
  const change: DesignCanvasTakenIn = { before, from, to };
  let unsettled = state.unsettled;
  if (!unsettled && mayBeOneReply(state.aidenRevisions, from.revision, to.revision)) {
    unsettled = { base: state.history, changes: [] };
  }
  if (unsettled) unsettled = appendUnsettledChange(unsettled, { takenIn: change });
  const { history, personSteps } = takeInNotingSteps(
    { history: state.history, personSteps: state.personSteps },
    { ...change, aidenTurn: aidenTurnBetween(state.aidenRevisions, from.revision, to.revision) },
  );
  unsettled = settleUnsettledIfKnown(unsettled, state.aidenRevisions);
  const aidenRevisions = forgetOldRevisions(state.aidenRevisions, unsettled, to);
  return { server: to, history, personSteps, unsettled, aidenRevisions };
}

function startSaveTransition(
  state: DesignCanvasSyncState,
  options: { replayed: boolean; source: "open" | "close" | "flush"; clearFlushQueue: boolean },
  effects: DesignCanvasSyncEffect[],
): DesignCanvasSyncState {
  if (
    !state.server ||
    !state.local ||
    state.unsent.length === 0 ||
    state.savePhase.kind === "saving"
  ) {
    return state;
  }
  const batch = state.unsent;
  const doc = state.local;
  const baseRevision = state.server.revision;
  const shown = shownAppRoutes(doc);
  const shownCards = shownComponentCards(doc);
  const undone = [...state.undoneRoutes].filter((key) => !shown.has(key));
  const redone = [...state.redonePages].filter((key) => isAppRouteKey(key) && !shown.has(key));
  const undoneCards = [...state.undoneCards].filter((key) => !shownCards.has(key));
  let timer = state.timer;
  if (timer !== null) {
    timer = null;
    effects.push({ type: "cancel_timer" });
  }
  effects.push({ type: "start_save", doc, baseRevision, undone, redone, undoneCards });
  return {
    ...state,
    unsent: [],
    timer,
    flushQueuedWhileSaving: options.clearFlushQueue ? false : state.flushQueuedWhileSaving,
    debounceElapsedWhileSaving: false,
    savePhase: {
      kind: "saving",
      save: {
        batch,
        doc,
        baseRevision,
        undone,
        redone,
        undoneCards,
        replayed: options.replayed,
        source: options.source,
      },
    },
  };
}

function scheduleClosedRetryIfRemaining(
  state: DesignCanvasSyncState,
  effects: DesignCanvasSyncEffect[],
): DesignCanvasSyncState {
  if (state.lifecycle !== "closing" || state.unsent.length === 0) return state;
  if (state.closedRetryNextIndex >= DESIGN_CANVAS_CLOSED_RETRY_MS.length) {
    return state;
  }
  const attemptIndex = state.closedRetryNextIndex;
  const delayMs = DESIGN_CANVAS_CLOSED_RETRY_MS[attemptIndex]!;
  const timer: DesignCanvasTimer = { kind: "closed_retry", delayMs, attemptIndex };
  effects.push({ type: "schedule_timer", timer });
  return {
    ...state,
    timer,
    closedRetryNextIndex: attemptIndex + 1,
  };
}

function finishClosedSession(
  state: DesignCanvasSyncState,
  effects: DesignCanvasSyncEffect[],
): DesignCanvasSyncState {
  if (state.lifecycle === "disposed") return state;
  if (state.timer !== null) effects.push({ type: "cancel_timer" });
  effects.push({ type: "finish" });
  return {
    ...state,
    lifecycle: "disposed",
    timer: null,
    flushQueuedWhileSaving: false,
    debounceElapsedWhileSaving: false,
  };
}

function applyLocalEdit(
  state: DesignCanvasSyncState,
  mutate: DesignCanvasMutation,
  step: (() => CanvasHistory) | null,
  /** Which history step made the edit: its keys are noted, the other step's forgotten (S330). */
  made: "undo" | "redo" | null,
): DesignCanvasTransition {
  if (state.lifecycle !== "open" || !state.local) return { state, effects: [] };
  const before = state.local;
  const next = mutate(before);
  if (next === before) return { state, effects: [] };

  let history: CanvasHistory;
  let personSteps = state.personSteps;
  let unsettled = state.unsettled;
  if (step) {
    history = step();
    personSteps = keepHeldSteps(personSteps, history);
    // The person's own step is built on what they saw; a late announcement no longer changes it.
    unsettled = null;
  } else {
    ({ history, personSteps } = carryUnrecordedNotingSteps(
      { history: state.history, personSteps },
      mutate,
    ));
    if (unsettled) unsettled = appendUnsettledChange(unsettled, { unrecorded: mutate });
  }

  const undoneRoutes = updateStepKeysForEdit(
    state.undoneRoutes,
    before,
    next,
    made === "undo",
    shownAppRoutes,
  );
  const redonePages = updateStepKeysForEdit(
    state.redonePages,
    before,
    next,
    made === "redo",
    shownAppRoutes,
  );
  const undoneCards = updateStepKeysForEdit(
    state.undoneCards,
    before,
    next,
    made === "undo",
    shownComponentCards,
  );
  const timer: DesignCanvasTimer = { kind: "debounce", delayMs: DESIGN_CANVAS_SAVE_DELAY_MS };
  return {
    state: {
      ...state,
      local: next,
      unsent: [...state.unsent, mutate],
      history,
      personSteps,
      unsettled,
      undoneRoutes,
      redonePages,
      undoneCards,
      timer,
      debounceElapsedWhileSaving: false,
    },
    effects: [{ type: "schedule_timer", timer }],
  };
}

/**
 * Pure transition reducer for the design canvas sync and mutation queue lifecycle.
 * Owns initial load, 800 ms debounced saves, conflict replay, unsettled late-announcement
 * history rebuilds, closed retry backoff (`[2_000, 5_000, 15_000, 30_000]`), and disposal.
 */
export function reduceDesignCanvasSync(
  state: DesignCanvasSyncState,
  event: DesignCanvasSyncEvent,
): DesignCanvasTransition {
  switch (event.type) {
    case "load_succeeded": {
      if (state.lifecycle !== "open") return { state, effects: [] };
      const effects: DesignCanvasSyncEffect[] = [];
      if (state.announced > event.doc.revision) effects.push({ type: "refetch" });
      return {
        state: {
          ...state,
          server: event.doc,
          local: event.doc,
          ...pruneStepKeys(state, event.doc),
        },
        effects,
      };
    }

    case "load_failed": {
      if (state.lifecycle !== "open") return { state, effects: [] };
      return { state: { ...state, failed: true }, effects: [] };
    }

    case "restore_refused": {
      if (state.lifecycle !== "open") return { state, effects: [] };
      return {
        state: {
          ...state,
          server: event.server,
          local: event.local,
          history: event.history,
          announced: Math.max(state.announced, event.announced),
          failed: true,
          failedReason: "refused",
        },
        effects: [],
      };
    }

    case "change": {
      if (state.lifecycle !== "open" || !state.local) return { state, effects: [] };
      const before = state.local;
      return applyLocalEdit(
        state,
        event.mutate,
        event.recordHistory ? () => record(state.history, before) : null,
        null,
      );
    }

    case "undo": {
      if (state.lifecycle !== "open" || !state.local) return { state, effects: [] };
      const step = undo(state.history, state.local);
      if (!step) return { state, effects: [] };
      return applyLocalEdit(
        state,
        changesBetween(state.local, step.doc),
        () => step.history,
        "undo",
      );
    }

    case "redo": {
      if (state.lifecycle !== "open" || !state.local) return { state, effects: [] };
      const step = redo(state.history, state.local);
      if (!step) return { state, effects: [] };
      return applyLocalEdit(
        state,
        changesBetween(state.local, step.doc),
        () => step.history,
        "redo",
      );
    }

    case "discard_local": {
      if (state.lifecycle !== "open" || !state.server || state.savePhase.kind === "saving") {
        return { state, effects: [] };
      }
      const effects: DesignCanvasSyncEffect[] = [];
      if (state.timer !== null) effects.push({ type: "cancel_timer" });
      if (state.announced > state.server.revision) effects.push({ type: "refetch" });
      return {
        state: {
          ...state,
          local: state.server,
          unsent: [],
          timer: null,
          history: EMPTY_HISTORY,
          personSteps: new Map(),
          undoneRoutes: new Set(),
          redonePages: new Set(),
          undoneCards: new Set(),
          unsettled: null,
          failed: false,
          failedReason: null,
          flushQueuedWhileSaving: false,
          debounceElapsedWhileSaving: false,
        },
        effects,
      };
    }

    case "debounce_fired": {
      if (state.lifecycle !== "open" || state.timer?.kind !== "debounce")
        return { state, effects: [] };
      const cleared: DesignCanvasSyncState = { ...state, timer: null };
      if (cleared.savePhase.kind === "saving") {
        if (cleared.unsent.length > 0 && cleared.server && cleared.local) {
          return { state: { ...cleared, debounceElapsedWhileSaving: true }, effects: [] };
        }
        return { state: cleared, effects: [] };
      }
      if (cleared.unsent.length === 0 || !cleared.server || !cleared.local) {
        return { state: cleared, effects: [] };
      }
      const effects: DesignCanvasSyncEffect[] = [];
      const next = startSaveTransition(
        cleared,
        { replayed: false, source: "open", clearFlushQueue: false },
        effects,
      );
      return { state: next, effects };
    }

    case "closed_retry_fired": {
      if (state.lifecycle !== "closing" || state.timer?.kind !== "closed_retry")
        return { state, effects: [] };
      const cleared: DesignCanvasSyncState = { ...state, timer: null };
      if (
        cleared.savePhase.kind === "saving" ||
        cleared.unsent.length === 0 ||
        !cleared.server ||
        !cleared.local
      ) {
        return { state: cleared, effects: [] };
      }
      const effects: DesignCanvasSyncEffect[] = [];
      const next = startSaveTransition(
        cleared,
        { replayed: false, source: "close", clearFlushQueue: false },
        effects,
      );
      return { state: next, effects };
    }

    case "flush_requested": {
      if (state.lifecycle === "disposed" || state.lifecycle === "moved")
        return { state, effects: [] };
      const effects: DesignCanvasSyncEffect[] = [];
      let next = state;
      if (next.timer !== null) {
        next = { ...next, timer: null };
        effects.push({ type: "cancel_timer" });
      }
      if (next.savePhase.kind === "saving") {
        return {
          state: { ...next, flushQueuedWhileSaving: true, debounceElapsedWhileSaving: false },
          effects,
        };
      }
      // `debounceElapsedWhileSaving` is only set while saving and every settlement clears it.
      if (next.unsent.length > 0 && next.server && next.local) {
        next = startSaveTransition(
          next,
          { replayed: false, source: "flush", clearFlushQueue: true },
          effects,
        );
      }
      return { state: next, effects };
    }

    case "save_succeeded": {
      if (state.savePhase.kind !== "saving") return { state, effects: [] };
      const { save } = state.savePhase;
      const nextUndone = new Set(state.undoneRoutes);
      for (const route of save.undone) nextUndone.delete(route);
      const nextRedone = new Set(state.redonePages);
      for (const key of save.redone) nextRedone.delete(key);
      const nextUndoneCards = new Set(state.undoneCards);
      for (const key of save.undoneCards) nextUndoneCards.delete(key);
      let nextServer: DesignCanvas = { ...save.doc, revision: event.revision };
      let nextLocal = state.local === save.doc ? nextServer : state.local;
      let history = state.history;
      let personSteps = state.personSteps;
      let unsettled = state.unsettled;
      if (event.storedClaims) {
        // The store kept its own chats' pages over what was sent: show those, and
        // carry them into every kept step, so no undo brings the sent ones back.
        // Newer edits take only what the store changed, so a later undo or rename stays.
        // This is this window's own save, never a reply's revision, so a rebuild
        // after a late announcement carries it too and never asks whose it was.
        const before = state.local ?? save.doc;
        nextServer = applyStoredClaims(
          nextServer,
          event.storedClaims.chatPages,
          event.storedClaims.namedFor,
        );
        nextLocal = changesBetween(save.doc, nextServer)(before);
        const change: DesignCanvasTakenIn = { before, from: save.doc, to: nextServer };
        if (unsettled) unsettled = appendUnsettledChange(unsettled, { carried: change });
        ({ history, personSteps } = takeInNotingSteps({ history, personSteps }, change));
      }
      const effects: DesignCanvasSyncEffect[] = [];
      let next: DesignCanvasSyncState = {
        ...state,
        server: nextServer,
        local: nextLocal,
        history,
        personSteps,
        unsettled,
        ...pruneStepKeys(
          { undoneRoutes: nextUndone, redonePages: nextRedone, undoneCards: nextUndoneCards },
          nextLocal,
        ),
        failed: false,
        failedReason: null,
        savePhase: { kind: "idle" },
      };

      if (next.lifecycle === "closing" && next.unsent.length === 0) {
        return { state: finishClosedSession(next, effects), effects };
      }

      if (next.unsent.length > 0) {
        if (next.flushQueuedWhileSaving || next.lifecycle === "closing") {
          const source = next.lifecycle === "closing" ? "close" : "flush";
          next = startSaveTransition(
            next,
            { replayed: false, source, clearFlushQueue: true },
            effects,
          );
          return { state: next, effects };
        }
        if (next.lifecycle === "open" && next.debounceElapsedWhileSaving) {
          next = startSaveTransition(
            next,
            { replayed: false, source: "open", clearFlushQueue: false },
            effects,
          );
          return { state: next, effects };
        }
        // Otherwise the newer edits' own debounce is still running: every edit
        // arms one, and one that fires during the save sets `debounceElapsedWhileSaving`.
        return { state: next, effects };
      }

      next = { ...next, flushQueuedWhileSaving: false, debounceElapsedWhileSaving: false };
      // Another writer saved while this save was on its way.
      if (
        next.lifecycle === "open" &&
        next.timer === null &&
        next.announced > nextServer.revision
      ) {
        effects.push({ type: "refetch" });
      }
      return { state: next, effects };
    }

    case "save_conflicted": {
      if (state.savePhase.kind !== "saving" || !state.server) return { state, effects: [] };
      const { save } = state.savePhase;
      const taken = takeInStored(state, event.doc, state.local ?? save.doc);
      const nextUnsent = [...save.batch, ...state.unsent];
      const nextLocal = replayMutations(taken.server, nextUnsent);
      const effects: DesignCanvasSyncEffect[] = [];
      let next: DesignCanvasSyncState = {
        ...state,
        server: taken.server,
        local: nextLocal,
        history: taken.history,
        personSteps: taken.personSteps,
        unsettled: taken.unsettled,
        aidenRevisions: taken.aidenRevisions,
        ...pruneStepKeys(state, nextLocal),
        unsent: nextUnsent,
        savePhase: { kind: "idle" },
      };

      if (!save.replayed) {
        next = startSaveTransition(
          next,
          { replayed: true, source: save.source, clearFlushQueue: false },
          effects,
        );
        return { state: next, effects };
      }

      // Conflicted again straight after a replay: keep the edits on the newest canvas,
      // report it, and leave the next try to the next edit (or closed retry) instead of looping.
      next = { ...next, failed: true };
      if (next.flushQueuedWhileSaving) {
        const source = next.lifecycle === "closing" ? "close" : "flush";
        next = startSaveTransition(
          next,
          { replayed: false, source, clearFlushQueue: true },
          effects,
        );
        return { state: next, effects };
      }
      if (next.lifecycle === "open" && next.debounceElapsedWhileSaving) {
        next = startSaveTransition(
          next,
          { replayed: false, source: "open", clearFlushQueue: false },
          effects,
        );
        return { state: next, effects };
      }
      next = { ...next, flushQueuedWhileSaving: false, debounceElapsedWhileSaving: false };
      if (next.lifecycle === "closing") {
        next = scheduleClosedRetryIfRemaining(next, effects);
      }
      return { state: next, effects };
    }

    case "save_refused": {
      if (state.savePhase.kind !== "saving") return { state, effects: [] };
      const effects: DesignCanvasSyncEffect[] = [];
      // The store refused the canvas itself; retrying the same edits cannot help,
      // but newer edits queued after the refused batch started still need their attempt.
      let next: DesignCanvasSyncState = {
        ...state,
        failed: true,
        failedReason: "refused",
        savePhase: { kind: "idle" },
      };
      if (next.unsent.length > 0) {
        if (next.flushQueuedWhileSaving || next.lifecycle === "closing") {
          const source = next.lifecycle === "closing" ? "close" : "flush";
          next = startSaveTransition(
            next,
            { replayed: false, source, clearFlushQueue: true },
            effects,
          );
          return { state: next, effects };
        }
        if (next.lifecycle === "open" && next.debounceElapsedWhileSaving) {
          next = startSaveTransition(
            next,
            { replayed: false, source: "open", clearFlushQueue: false },
            effects,
          );
          return { state: next, effects };
        }
        return {
          state: { ...next, flushQueuedWhileSaving: false, debounceElapsedWhileSaving: false },
          effects,
        };
      }
      next = { ...next, flushQueuedWhileSaving: false, debounceElapsedWhileSaving: false };
      // On `closing`, keep the session alive (do not dispose) so `selectDesignCanvasGuard`
      // stays dirty and the app close guard still protects the refused canvas work.
      return { state: next, effects };
    }

    case "save_moved": {
      if (state.savePhase.kind !== "saving") return { state, effects: [] };
      // The chat left this workspace: its edits belong to a canvas it no
      // longer shows, so they are dropped and the canvas of the workspace it
      // is in now opens instead. A session that is saving is open or closing.
      const effects: DesignCanvasSyncEffect[] = [];
      const dropped: DesignCanvasSyncState = {
        ...state,
        unsent: [],
        savePhase: { kind: "idle" },
        failed: false,
        failedReason: null,
        flushQueuedWhileSaving: false,
        debounceElapsedWhileSaving: false,
      };
      // Sealed either way: nothing here may save, fetch or undo into the
      // workspace the chat left, and a flush waiting on this save hears that
      // its edits were not kept. A closing canvas has already unsubscribed and
      // is gone from the screen, so it only finishes.
      if (state.timer !== null) effects.push({ type: "cancel_timer" });
      if (state.lifecycle === "closing") effects.push({ type: "finish" });
      else
        effects.push(
          { type: "unsubscribe" },
          { type: "finish" },
          { type: "moved", workspaceId: event.workspaceId },
        );
      return {
        state: {
          ...dropped,
          lifecycle: "moved",
          timer: null,
          history: EMPTY_HISTORY,
          personSteps: new Map(),
          undoneRoutes: new Set(),
          redonePages: new Set(),
          undoneCards: new Set(),
          unsettled: null,
        },
        effects,
      };
    }

    case "save_failed": {
      if (state.savePhase.kind !== "saving") return { state, effects: [] };
      const { save } = state.savePhase;
      const effects: DesignCanvasSyncEffect[] = [];
      let next: DesignCanvasSyncState = {
        ...state,
        unsent: [...save.batch, ...state.unsent],
        failed: true,
        failedReason: "error",
        savePhase: { kind: "idle" },
      };
      if (next.flushQueuedWhileSaving) {
        const source = next.lifecycle === "closing" ? "close" : "flush";
        next = startSaveTransition(
          next,
          { replayed: false, source, clearFlushQueue: true },
          effects,
        );
        return { state: next, effects };
      }
      if (next.lifecycle === "open" && next.debounceElapsedWhileSaving) {
        next = startSaveTransition(
          next,
          { replayed: false, source: "open", clearFlushQueue: false },
          effects,
        );
        return { state: next, effects };
      }
      if (next.lifecycle === "closing") {
        next = { ...next, flushQueuedWhileSaving: false, debounceElapsedWhileSaving: false };
        next = scheduleClosedRetryIfRemaining(next, effects);
        return { state: next, effects };
      }
      // After a failure while open, the edits wait for the next edit or explicit flush.
      return {
        state: { ...next, flushQueuedWhileSaving: false, debounceElapsedWhileSaving: false },
        effects,
      };
    }

    case "announcement": {
      if (state.lifecycle !== "open") return { state, effects: [] };
      const announced = Math.max(state.announced, event.revision);
      const step =
        typeof event.aidenTurn === "string"
          ? event.aidenTurn
          : typeof event.step === "string"
            ? `person:${event.step}`
            : null;
      const nextRevisions = new Map(state.aidenRevisions);
      nextRevisions.set(event.revision, step);

      if (state.server && event.revision <= state.server.revision) {
        // A canvas already taken in, announced late: now it may be known to be one reply's.
        let history = state.history;
        let personSteps = state.personSteps;
        let unsettled = state.unsettled;
        if (unsettled) {
          ({ history, personSteps } = historyAfter(
            unsettled.base,
            unsettled.changes,
            nextRevisions,
            state.personSteps,
          ));
          unsettled = settleUnsettledIfKnown(unsettled, nextRevisions);
        }
        return {
          state: {
            ...state,
            announced,
            history,
            personSteps,
            unsettled,
            aidenRevisions: forgetOldRevisions(nextRevisions, unsettled, state.server),
          },
          effects: [],
        };
      }

      const next: DesignCanvasSyncState = {
        ...state,
        announced,
        aidenRevisions: nextRevisions,
      };
      if (!next.server) return { state: next, effects: [] };
      // A pending or refused local edit stays protected: pending edits save first
      // (their conflict brings the newer canvas with it), and a refused edit must
      // not be silently clobbered by a background refetch until the user recovers.
      if (
        next.unsent.length > 0 ||
        next.savePhase.kind === "saving" ||
        next.timer !== null ||
        next.failed
      ) {
        return { state: next, effects: [] };
      }
      return { state: next, effects: [{ type: "refetch" }] };
    }

    case "refetch_succeeded": {
      if (
        state.lifecycle !== "open" ||
        !state.server ||
        event.doc.revision <= state.server.revision ||
        state.unsent.length > 0 ||
        state.savePhase.kind === "saving" ||
        state.failed
      ) {
        return { state, effects: [] };
      }
      const taken = takeInStored(state, event.doc, state.local ?? state.server);
      const effects: DesignCanvasSyncEffect[] = [];
      if (state.announced > event.doc.revision) effects.push({ type: "refetch" });
      return {
        state: {
          ...state,
          server: taken.server,
          local: taken.server,
          history: taken.history,
          personSteps: taken.personSteps,
          unsettled: taken.unsettled,
          aidenRevisions: taken.aidenRevisions,
          ...pruneStepKeys(state, taken.server),
        },
        effects,
      };
    }

    case "dispose": {
      if (state.lifecycle !== "open") return { state, effects: [] };
      const effects: DesignCanvasSyncEffect[] = [{ type: "unsubscribe" }];
      let next: DesignCanvasSyncState = { ...state, lifecycle: "closing" };
      if (next.timer !== null) {
        next = { ...next, timer: null };
        effects.push({ type: "cancel_timer" });
      }
      if (next.savePhase.kind === "saving") {
        return {
          state: { ...next, flushQueuedWhileSaving: true, debounceElapsedWhileSaving: false },
          effects,
        };
      }
      if (next.unsent.length === 0 || !next.server || !next.local) {
        if (next.local !== null && next.failed) {
          // Preserve a refused/failed unpersisted canvas on the close guard rather than silently disposing it.
          return { state: next, effects };
        }
        return { state: finishClosedSession(next, effects), effects };
      }
      // Leaving the canvas saves what is pending now, not after the debounce.
      next = startSaveTransition(
        next,
        { replayed: false, source: "close", clearFlushQueue: true },
        effects,
      );
      return { state: next, effects };
    }
  }
}

/**
 * The claims and marks a save's answer says were stored. The store sends both
 * together; a side it leaves out is taken as stored the way it was sent.
 */
function storedClaimsOf(
  result: { chatPages?: Record<string, string>; namedFor?: Record<string, string> },
  sent: DesignCanvas,
): DesignCanvasStoredClaims {
  return {
    chatPages: result.chatPages ?? sent.chatPages,
    namedFor:
      result.namedFor ??
      Object.fromEntries(
        sent.pages.flatMap((page) =>
          page.namedFor === undefined ? [] : [[page.id, page.namedFor]],
        ),
      ),
  };
}

/** Each canvas session's unsaved work; the app's close guard sees them as one "design" source. */
const guardStates = new Map<symbol, DesignCanvasGuardState>();
function publishDesignGuard() {
  const states = [...guardStates.values()];
  setRendererLifecycleGuard(
    { dirty: states.some((state) => state.dirty), saving: states.some((state) => state.saving) },
    { source: "design" },
  );
}

interface ClosedRefusedCanvas {
  readonly api: unknown;
  readonly server: DesignCanvas;
  readonly local: DesignCanvas;
  readonly history: CanvasHistory;
  readonly announced: number;
  release(): void;
}
function currentRendererApi(): unknown {
  return typeof window !== "undefined"
    ? (window as { aidenAPI?: { ipc?: unknown } }).aidenAPI?.ipc
    : undefined;
}
/**
 * Closed sessions that still hold unpersisted refused edits, keyed by workspace.
 * Design canvases are workspace-scoped, so any chat opening that workspace's canvas
 * adopts the refused state and releases the closed session's guard, keeping recovery
 * (Undo / Discard & reload / Download backup) reachable even if the original chat
 * was deleted or switched away.
 */
const closedRefusedSessions = new Map<string, ClosedRefusedCanvas>();

/** For tests: release any closed refused sessions left by an unmounted test canvas. */
export function resetClosedRefusedCanvasesForTests(): void {
  for (const entry of [...closedRefusedSessions.values()]) entry.release();
  closedRefusedSessions.clear();
  resetRefusedDesignCanvasStoreForTests();
}

function viewsEqual(a: DesignCanvasSyncView, b: DesignCanvasSyncView): boolean {
  return (
    a.doc === b.doc &&
    a.status === b.status &&
    a.saveError === b.saveError &&
    a.canUndo === b.canUndo &&
    a.canRedo === b.canRedo &&
    a.historyTop === b.historyTop
  );
}

function createCanvasSync(
  workspaceId: string,
  chatId: string,
  publish: (state: DesignCanvasSyncView) => void,
  onMoved: (workspaceId: string) => void,
): CanvasSync {
  let state = createInitialDesignCanvasSyncState();
  let lastView = selectDesignCanvasView(state);
  let timerHandle: ReturnType<typeof setTimeout> | null = null;
  let inFlightPromise: Promise<void> | null = null;
  const guardKey = Symbol(chatId);
  const refusalKey = workspaceId;
  const sessionApi = currentRendererApi();
  let unregisterRefused: (() => void) | null = null;

  const reportGuard = () => {
    const before = guardStates.get(guardKey);
    const next = selectDesignCanvasGuard(state);
    if (before?.dirty === next.dirty && before.saving === next.saving) return;
    if (next.dirty || next.saving) guardStates.set(guardKey, next);
    else guardStates.delete(guardKey);
    publishDesignGuard();
  };

  const clearScheduledTimer = () => {
    if (timerHandle === null) return;
    clearTimeout(timerHandle);
    timerHandle = null;
  };

  const scheduleTimer = (timer: DesignCanvasTimer) => {
    clearScheduledTimer();
    timerHandle = setTimeout(() => {
      timerHandle = null;
      dispatch(
        timer.kind === "debounce" ? { type: "debounce_fired" } : { type: "closed_retry_fired" },
      );
    }, timer.delayMs);
  };

  const startRefetch = () => {
    void designCanvasApi.getDesignCanvas(chatId).then(
      (fetched) => dispatch({ type: "refetch_succeeded", doc: fetched }),
      () => undefined,
    );
  };

  const startSave = (
    doc: DesignCanvas,
    baseRevision: number,
    undone: readonly string[],
    redone: readonly string[],
    undoneCards: readonly string[],
  ) => {
    let current: Promise<void> | null = null;
    current = (async () => {
      let event: DesignCanvasSyncEvent;
      try {
        const result = await designCanvasApi.saveDesignCanvas(chatId, doc, baseRevision, {
          workspaceId,
          ...(undone.length > 0 ? { undoneRoutes: [...undone] } : {}),
          ...(redone.length > 0 ? { redoneRoutes: [...redone] } : {}),
          ...(undoneCards.length > 0 ? { undoneCards: [...undoneCards] } : {}),
        });
        if (result.ok) {
          event = {
            type: "save_succeeded",
            revision: result.revision,
            ...(result.chatPages || result.namedFor
              ? { storedClaims: storedClaimsOf(result, doc) }
              : {}),
          };
        } else if (result.reason === "conflict")
          event = { type: "save_conflicted", doc: result.doc };
        else if (result.reason === "moved")
          event = { type: "save_moved", workspaceId: result.workspaceId };
        else event = { type: "save_refused" };
      } catch {
        event = { type: "save_failed" };
      }
      try {
        dispatch(event);
      } finally {
        if (inFlightPromise === current) inFlightPromise = null;
      }
    })();
    inFlightPromise = current;
  };

  // Quit, close and reload save pending edits first, including a closed canvas's still waiting.
  const flush = async (): Promise<boolean> => {
    dispatch({ type: "flush_requested" });
    while (inFlightPromise) await inFlightPromise;
    return isDesignCanvasFlushComplete(state);
  };

  const unregisterFlush = registerLifecycleFlush(async () => {
    await flush();
  });

  let unsubscribed = false;
  let unsubscribe = () => {};

  const clearRefusalEntry = () => {
    if (!unregisterRefused) return;
    unregisterRefused();
    unregisterRefused = null;
    if (!hasRefusedDesignCanvas(workspaceId)) {
      void designCanvasApi.clearRefusedDesignCanvas(workspaceId).catch(() => undefined);
    }
  };

  const runEffect = (effect: DesignCanvasSyncEffect) => {
    switch (effect.type) {
      case "schedule_timer":
        scheduleTimer(effect.timer);
        break;
      case "cancel_timer":
        clearScheduledTimer();
        break;
      case "start_save":
        startSave(
          effect.doc,
          effect.baseRevision,
          effect.undone,
          effect.redone,
          effect.undoneCards,
        );
        break;
      case "refetch":
        startRefetch();
        break;
      case "unsubscribe":
        if (!unsubscribed) {
          unsubscribed = true;
          unsubscribe();
        }
        break;
      case "moved":
        onMoved(effect.workspaceId);
        break;
      case "finish":
        clearScheduledTimer();
        unregisterFlush();
        clearRefusalEntry();
        guardStates.delete(guardKey);
        publishDesignGuard();
        break;
    }
  };

  const releaseClosedRefusal = () => {
    if (closedRefusedSessions.get(refusalKey)?.release === releaseClosedRefusal) {
      closedRefusedSessions.delete(refusalKey);
    }
    if (!unsubscribed) {
      unsubscribed = true;
      unsubscribe();
    }
    clearScheduledTimer();
    unregisterFlush();
    clearRefusalEntry();
    guardStates.delete(guardKey);
    publishDesignGuard();
    state = { ...state, lifecycle: "disposed" };
  };

  const syncRefusedRegistry = () => {
    const isRefused =
      state.lifecycle !== "disposed" &&
      state.lifecycle !== "moved" &&
      state.local !== null &&
      state.failed &&
      state.failedReason === "refused";
    if (isRefused) {
      if (!unregisterRefused) {
        unregisterRefused = registerRefusedDesignCanvas(
          workspaceId,
          guardKey,
          releaseClosedRefusal,
        );
      }
    } else if (unregisterRefused) {
      clearRefusalEntry();
    }
  };

  const dispatch = (event: DesignCanvasSyncEvent) => {
    const wasClosing = state.lifecycle === "closing";
    const transition = reduceDesignCanvasSync(state, event);
    state = transition.state;
    reportGuard();
    syncRefusedRegistry();
    if (
      state.lifecycle === "closing" &&
      state.server !== null &&
      state.local !== null &&
      state.failed &&
      state.failedReason === "refused" &&
      state.unsent.length === 0 &&
      state.savePhase.kind === "idle"
    ) {
      const previous = closedRefusedSessions.get(refusalKey);
      if (previous && previous.release !== releaseClosedRefusal) previous.release();
      closedRefusedSessions.set(refusalKey, {
        api: sessionApi,
        server: state.server,
        local: state.local,
        history: state.history,
        announced: state.announced,
        release: releaseClosedRefusal,
      });
    }
    // A canvas sealed while closing is no longer on screen to show it.
    if (state.lifecycle !== "disposed" && !(wasClosing && state.lifecycle === "moved")) {
      const nextView = selectDesignCanvasView(state);
      if (!viewsEqual(lastView, nextView)) {
        lastView = nextView;
        publish(nextView);
      }
    }
    for (const effect of transition.effects) {
      runEffect(effect);
    }
  };

  unsubscribe = designCanvasApi.onDesignCanvasUpdated((update) => {
    if (update.workspaceId !== workspaceId) return;
    // Only this chat's replies and steps are undo steps here; another chat's
    // change is carried into every step instead.
    const own = update.chatId === chatId;
    dispatch({
      type: "announcement",
      revision: update.revision,
      ...(own ? { aidenTurn: update.aidenTurn, step: update.step } : {}),
    });
  });

  const stashedRefusal = closedRefusedSessions.get(refusalKey);
  if (stashedRefusal && stashedRefusal.api !== sessionApi) {
    closedRefusedSessions.delete(refusalKey);
    stashedRefusal.release();
  }
  const activeRefusal =
    stashedRefusal && stashedRefusal.api === sessionApi ? stashedRefusal : undefined;
  if (activeRefusal) {
    closedRefusedSessions.delete(refusalKey);
    // Adopt first so the workspace's refused status and close guard never flicker to false across handoff.
    dispatch({
      type: "restore_refused",
      server: activeRefusal.server,
      local: activeRefusal.local,
      history: activeRefusal.history,
      announced: activeRefusal.announced,
    });
    activeRefusal.release();
    // Check in the background whether another writer advanced the stored revision while unmounted,
    // so Discard & reload fetches the newest server copy without clobbering the refused local edits.
    void designCanvasApi.getDesignCanvas(chatId).then(
      (latest) => {
        if (latest.revision > activeRefusal.server.revision) {
          dispatch({ type: "announcement", revision: latest.revision });
        }
      },
      () => undefined,
    );
  } else {
    void designCanvasApi.getDesignCanvas(chatId).then(
      (loaded) => dispatch({ type: "load_succeeded", doc: loaded }),
      () => dispatch({ type: "load_failed" }),
    );
  }

  return {
    change(mutate, recordHistory) {
      dispatch({ type: "change", mutate, recordHistory });
    },
    undo() {
      dispatch({ type: "undo" });
    },
    redo() {
      dispatch({ type: "redo" });
    },
    discard() {
      dispatch({ type: "discard_local" });
    },
    flush,
    stepEntry(step) {
      const entry = state.personSteps.get(`${PERSON_STEP}${step}`);
      return entry && state.history.past.includes(entry) ? entry : null;
    },
    undoIfTop(entry) {
      // Only this session's own entry, on top now: never by revision (S353).
      if (state.lifecycle !== "open" || historyTopOf(state.history) !== entry) return false;
      const before = state.history;
      dispatch({ type: "undo" });
      return state.history !== before;
    },
    dispose() {
      dispatch({ type: "dispose" });
    },
  };
}

/**
 * The canvas of `workspaceId`, through `chatId`. `onMoved` hears the workspace
 * the chat is in now when a save finds it has left this one.
 */
export function useDesignCanvas(
  workspaceId: string,
  chatId: string,
  options: { onMoved?(workspaceId: string): void } = {},
): {
  doc: DesignCanvas | undefined;
  status: DesignCanvasStatus;
  saveError: DesignCanvasSaveError;
  change(mutate: DesignCanvasMutation, opts?: { record?: boolean }): void;
  undo(): void;
  redo(): void;
  /** Drops unpersisted local edits, restores the last stored server document, and refetches if newer revisions were announced. */
  discard(): void;
  /**
   * Saves what is pending now, so main reads the canvas as the person sees it.
   * False when edits are still unsaved: main's copy is older than the screen.
   */
  flush(): Promise<boolean>;
  canUndo: boolean;
  canRedo: boolean;
  /** 5c (S353): the history's newest entry, by identity; keys a wait for a person step's entry. */
  historyTop: object | null;
  /** 5c (S353): the entry the person step `person:<step>` pushed, while this session's history still holds it. */
  stepEntry(step: string): object | null;
  /** 5c (S353): undoes only when the history's newest entry is `entry` itself; false, and nothing changes, otherwise. */
  undoIfTop(entry: object): boolean;
} {
  const [state, setState] = React.useState<DesignCanvasSyncView>({
    doc: undefined,
    status: "loading",
    saveError: null,
    canUndo: false,
    canRedo: false,
    historyTop: null,
  });
  const sync = React.useRef<CanvasSync | null>(null);
  const onMoved = React.useRef(options.onMoved);
  onMoved.current = options.onMoved;

  React.useEffect(() => {
    let mounted = true;
    setState({
      doc: undefined,
      status: "loading",
      saveError: null,
      canUndo: false,
      canRedo: false,
      historyTop: null,
    });
    const current = createCanvasSync(
      workspaceId,
      chatId,
      (next) => {
        if (mounted) setState(next);
      },
      (next) => {
        if (mounted) onMoved.current?.(next);
      },
    );
    sync.current = current;
    return () => {
      mounted = false;
      if (sync.current === current) sync.current = null;
      current.dispose();
    };
  }, [workspaceId, chatId]);

  const change = React.useCallback((mutate: DesignCanvasMutation, opts?: { record?: boolean }) => {
    sync.current?.change(mutate, opts?.record !== false);
  }, []);
  const undoEdit = React.useCallback(() => sync.current?.undo(), []);
  const redoEdit = React.useCallback(() => sync.current?.redo(), []);
  const discard = React.useCallback(() => sync.current?.discard(), []);
  /** Saves what is pending now, so main reads the canvas as the person sees it. */
  const flush = React.useCallback(async () => (sync.current ? sync.current.flush() : false), []);
  // Through the session that is current now, so another chat's or an ended session's history is never asked.
  const stepEntry = React.useCallback((step: string) => sync.current?.stepEntry(step) ?? null, []);
  const undoIfTop = React.useCallback(
    (entry: object) => sync.current?.undoIfTop(entry) ?? false,
    [],
  );

  return { ...state, change, undo: undoEdit, redo: redoEdit, discard, flush, stepEntry, undoIfTop };
}
