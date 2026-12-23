// What every design node reads from its canvas. Node data stays `{ frame }`,
// so React Flow only re-renders a node when its own frame changes; the rest
// (grant, live set, versions) arrives through this context.

import * as React from "react";
import type { DesignPoint } from "../../shared/design-canvas/connectors";
import type {
  DesignBridgeMessage,
  DesignTextCommand,
} from "../../shared/design-canvas/bridge-messages";
import type { AppResizeMode } from "../../shared/design-canvas/app-frame";
import type { AppDirectionInfo, AppMoreAdopt, AppViewSize } from "../app-frame-menus";
import type { AdoptOpener } from "../app-adopt";
import type { DesignPageElement } from "../../shared/design-canvas/comments";
import type { DesignExportFormat } from "../../shared/design-canvas/frame-export";
import type { DesignFrame } from "../../shared/design-canvas/schema";
import type { DesignBoardSnapshot } from "../../shared/design-app";

/** Height of a frame's title bar; a page frame's content box is the rest. */
export { DESIGN_FRAME_HEADER_PX } from "../../shared/design-canvas/app-frame";
/** A page frame drawn without a design width is laid out at this width. */
export const DESIGN_DEFAULT_WIDTH = 1280;

/** The fields one edit can change; a key set to undefined is taken off. */
export type DesignFramePatch = Partial<
  Pick<
    DesignFrame,
    | "text"
    | "title"
    | "w"
    | "h"
    | "size"
    | "color"
    | "fill"
    | "paper"
    | "printMode"
    | "designWidth"
    | "strokeWidth"
    | "radius"
    | "guide"
    | "hidden"
    | "locked"
    | "dark"
    | "tweaks"
    | "tweakVersions"
    | "colorScheme"
    | "readyForDev"
  >
>;

export type DesignNodeContextValue = {
  chatId: string;
  /** 5b (S238, S242): the canvas's workspace, so a node's reads and chips are for it. */
  workspaceId: string;
  /** 5b (S238): main's DESIGN.md watch for this app root didn't start, or stopped. */
  stylesWatchFailed(appRoot: string): boolean;
  /**
   * 5b (S239): the first live app frame of `appRoot` on the page on screen, in
   * reading order (top, then left), from the canvas document; null when none.
   */
  firstLiveAppFrame(appRoot: string): { frameId: string; title: string } | null;
  /** The chat's aiden-design grant, or null while it loads or when the chat cannot frame files. */
  grant: string | null;
  live: ReadonlySet<string>;
  /** False while the canvas region is hidden (e.g. stacked narrow Chat tab). */
  visible: boolean;
  entered: string | null;
  /** How many times the file at this workspace path changed since the canvas opened. */
  versionOf(path: string | undefined): number;
  /** The version a frame's page loads at: its file's, unless the frame already shows its own latest edit. */
  frameVersionOf(frame: { id: string; path?: string | undefined }): number;
  /** The frame to focus once it mounts (a note the person just added). */
  autoFocusId: string | null;
  enter(id: string): void;
  /** Leaves `id` if it is the entered frame (a live app's Esc), and gives the keys back to the canvas. */
  leave(id: string): void;
  /** Opens a link a live app frame tried to follow in Aiden's browser panel (S53). */
  openInBrowser(url: string): void;
  markMissing(id: string, version: number): void;
  remove(id: string): void;
  /** Edits one frame; a key set to undefined is taken off. `record` adds an undo step. */
  update(id: string, patch: DesignFramePatch, options: { record: boolean }): void;
  /** Shows one frame alone, filling the window, until the person closes it. */
  openFullWindow(id: string): void;
  /** Saves a frame as a PNG, a PDF or its original file, through the save dialog. */
  download(id: string, format: DesignExportFormat): void;
  /** Opens a new comment on a frame, as the Comment tool would. */
  comment(id: string): void;
  /** Puts one end of an arrow or line at `point`, on the frame there if there is one. */
  moveEnd(id: string, index: 0 | 1, point: DesignPoint): void;
  /** The text item or shape whose words are being edited. */
  editing: string | null;
  /** Starts editing a text item's or shape's words, or stops (null). */
  edit(id: string | null): void;
  /** The frame took the focus it was asked to; it is not focused again on a later mount. */
  autoFocusDone(id: string): void;
  /** The page whose words are being edited, and the element. */
  pageEditing: { frameId: string; element: DesignPageElement } | null;
  /** What a page's bridge reported about editing its words. */
  onPageEdit(
    frameId: string,
    message: Extract<DesignBridgeMessage, { type: "edit-start" | "edit-end" }>,
  ): void;
  /** A command from the page text bar, for the element being edited. */
  pageEditCommand(command: DesignTextCommand, value?: string): void;
  /** Keeps (or throws away) the edit in progress. */
  pageEditFinish(cancel: boolean): void;
  /** Keeps the edit and opens a comment on the element. */
  pageEditComment(): void;
  /** The frame whose title is being edited. */
  renaming: string | null;
  /** Starts editing a frame's title, or stops (null). */
  rename(id: string | null): void;
  /** 3c (S89): a resize of a live app frame started on this control; an entered frame is left first. */
  resizeStart(id: string, mode: AppResizeMode): void;
  /** The live app frame being resized, and by which control, until the resize ends. */
  activeResize: { frameId: string; side: AppResizeMode } | null;
  /** 3c (S92): shows a live app frame at another viewport, keeping its scale; one undo step. */
  setViewport(id: string, viewport: { width: number; height: number }): void;
  /** 3c (S93): places the frame's page again at a device's size or a typed one, beside its set (main places it). */
  addAppView(id: string, size: AppViewSize): void;
  /** 3c (S95): Duplicate page as variant: main copies the page's file as name-vN and places it. */
  duplicateAppPage(id: string): void;
  /** 6a (S396): Canvas-only duplicate of a component card frame (never copies files on disk). */
  duplicateComponentCard?(id: string): void;
  /** 6b (S397, m4): Component card frame IDs currently on the shown page matching appRoot + componentFile (+ optional exportName). */
  componentCardFrameIds?(appRoot: string, componentFile: string, exportName?: string): string[];
  /** 6b (S397, m4): Unified place-or-focus action for DESIGN.md component card links. */
  activateComponentCards?(
    appRoot: string,
    componentFile: string,
    exportName?: string,
  ): Promise<void>;
  /** 6a (UI m6): single workspace-level board snapshot shared across all mounted component cards. */
  boardSnapshot?: DesignBoardSnapshot | null;
  /** 6c (S445): monotonic save generation per appRoot for component snapshot cache keys. */
  boardSaveGen?(appRoot: string): number;
  /** 6c (S444, B1): applied Aiden appearance scheme for component snapshot parity. */
  appScheme?: "light" | "dark";
  /** 6c (S446): true when offscreen snapshot capture was skipped for this (frameId, key). */
  componentSnapshotSkipped?(frameId: string, key: string): boolean;
  /** 5a (S224): Check consistency in an app frame's More menu; left out with live design off. */
  checkConsistency?(id: string): void;
  /** 3c (S96): Move page file to Trash, already confirmed: every frame of the route dims until main answers. */
  trashAppPage(id: string): void;
  /** The frames dimmed while their page's file goes to the Trash, or while an Adopt runs (5c, S345). */
  trashing: ReadonlySet<string>;
  /**
   * 5c (S244): Explore 3 directions: a directions chip for the frame's set
   * original; true when the composer should take focus (the chip is there).
   * Left out with live design off.
   */
  exploreDirections?(id: string): boolean;
  /** 5c (S246): opens Adopt for a direction, from More or the header's Adopt button; left out with live design off. */
  adoptDirection?(id: string, opener: AdoptOpener): boolean;
  /**
   * 5c (S345): the frame as a direction of a page on this canvas, from the
   * latest document; null when it isn't one. Left out (with the two below)
   * where no canvas offers Adopt, such as a node rendered on its own.
   */
  directionInfo?(frameId: string): AppDirectionInfo | null;
  /** 5c (S343): the Adopt dialog, which belongs to one frame at a time. */
  adoptState?: AppMoreAdopt["state"];
  adoptActions?: Omit<AppMoreAdopt, "state">;
  /** H7: toggles Ready for Dev on an eligible frame (marks ready if unmarked, clears if marked). */
  toggleReadyForDev?(id: string): void;
  /** H7: refreshes Ready for Dev timestamp & fingerprint after review on a stale frame. */
  reconfirmReadyForDev?(id: string): void;
  /** H8: adds or updates an "Implement & open PR" handoff chip for this frame; returns true when composer should take focus. */
  handoffToPr?(id: string): boolean;
  /** H7: count of unresolved (open or sent) comments anchored to `frameId`. */
  unresolvedCommentCount?(frameId: string): number;
  /** H7: wall-clock epoch ms when a watched workspace file last changed on disk. */
  fileLastChangedAt?(path: string | undefined): number | null;
  /** H7: session-level wall-clock epoch ms when an app root last saved (survives canvas unmount). */
  appLastSavedAt?(appRoot: string | undefined): number | null;
  /**
   * Saves the canvas's pending edits now. A live app frame waits for it before
   * asking main for its origin, since main finds the frame on the saved canvas:
   * one an undo or redo brought back is otherwise not saved yet.
   */
  flushCanvas(): Promise<boolean>;
};

export type DesignNodeActions = Pick<
  DesignNodeContextValue,
  | "chatId"
  | "workspaceId"
  | "enter"
  | "leave"
  | "openInBrowser"
  | "markMissing"
  | "remove"
  | "update"
  | "openFullWindow"
  | "download"
  | "comment"
  | "moveEnd"
  | "edit"
  | "autoFocusDone"
  | "onPageEdit"
  | "pageEditCommand"
  | "pageEditFinish"
  | "pageEditComment"
  | "rename"
  | "resizeStart"
  | "setViewport"
  | "addAppView"
  | "duplicateAppPage"
  | "duplicateComponentCard"
  | "activateComponentCards"
  | "checkConsistency"
  | "trashAppPage"
  | "exploreDirections"
  | "adoptDirection"
  | "adoptActions"
  | "toggleReadyForDev"
  | "reconfirmReadyForDev"
  | "handoffToPr"
  | "flushCanvas"
>;

export type DesignNodeReactiveState = Pick<
  DesignNodeContextValue,
  | "grant"
  | "live"
  | "visible"
  | "entered"
  | "autoFocusId"
  | "editing"
  | "pageEditing"
  | "renaming"
  | "activeResize"
  | "trashing"
  | "stylesWatchFailed"
  | "firstLiveAppFrame"
  | "versionOf"
  | "frameVersionOf"
  | "componentCardFrameIds"
  | "boardSnapshot"
  | "boardSaveGen"
  | "appScheme"
  | "componentSnapshotSkipped"
  | "directionInfo"
  | "adoptState"
  | "unresolvedCommentCount"
  | "fileLastChangedAt"
  | "appLastSavedAt"
>;

class DesignNodeStore {
  private state: DesignNodeReactiveState;
  private readonly listeners = new Set<() => void>();

  constructor(initialState: DesignNodeReactiveState) {
    this.state = initialState;
  }

  getSnapshot = (): DesignNodeReactiveState => this.state;

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  };

  setState(next: DesignNodeReactiveState): void {
    if (this.state === next) return;
    this.state = next;
    for (const listener of this.listeners) {
      listener();
    }
  }
}

export const DesignNodeContext = React.createContext<DesignNodeContextValue | null>(null);
const DesignNodeActionsContext = React.createContext<DesignNodeActions | null>(null);
const DesignNodeStoreContext = React.createContext<DesignNodeStore | null>(null);

const useIsomorphicLayoutEffect =
  typeof window !== "undefined" ? React.useLayoutEffect : React.useEffect;

export function DesignNodeProvider({
  actions,
  state,
  children,
}: {
  actions: DesignNodeActions;
  state: DesignNodeReactiveState;
  children: React.ReactNode;
}): React.ReactElement {
  const storeRef = React.useRef<DesignNodeStore | null>(null);
  if (storeRef.current === null) {
    storeRef.current = new DesignNodeStore(state);
  }
  const store = storeRef.current;

  useIsomorphicLayoutEffect(() => {
    store.setState(state);
  }, [store, state]);

  return React.createElement(
    DesignNodeActionsContext.Provider,
    { value: actions },
    React.createElement(DesignNodeStoreContext.Provider, { value: store }, children),
  );
}

const noopSubscribe = () => () => {};

export function useDesignNodeActions(): DesignNodeActions {
  const actions = React.useContext(DesignNodeActionsContext);
  const legacy = React.useContext(DesignNodeContext);
  const resolved = actions ?? legacy;
  if (!resolved) throw new Error("Design nodes render inside the design canvas.");
  return resolved;
}

export function useDesignNodeSelector<T>(
  selector: (state: DesignNodeReactiveState) => T,
  isEqual: (a: T, b: T) => boolean = Object.is,
): T {
  const store = React.useContext(DesignNodeStoreContext);
  const legacy = React.useContext(DesignNodeContext);
  const cachedRef = React.useRef<{ hasValue: boolean; value: T }>({
    hasValue: false,
    value: undefined as T,
  });
  const getSnapshot = () => {
    if (!store && !legacy) return undefined as T;
    const state: DesignNodeReactiveState = store ? store.getSnapshot() : legacy!;
    const next = selector(state);
    if (cachedRef.current.hasValue && isEqual(cachedRef.current.value, next)) {
      return cachedRef.current.value;
    }
    cachedRef.current = { hasValue: true, value: next };
    return next;
  };
  const selected = React.useSyncExternalStore(
    store ? store.subscribe : noopSubscribe,
    getSnapshot,
    getSnapshot,
  );
  if (!store && !legacy) {
    throw new Error("Design nodes render inside the design canvas.");
  }
  return selected;
}

function firstLiveAppEqual(
  a: { frameId: string; title: string } | null,
  b: { frameId: string; title: string } | null,
): boolean {
  return a === b || (a !== null && b !== null && a.frameId === b.frameId && a.title === b.title);
}

function directionInfoEqual(a: AppDirectionInfo | null, b: AppDirectionInfo | null): boolean {
  return (
    a === b ||
    (a !== null &&
      b !== null &&
      a.n === b.n &&
      a.originalRoute === b.originalRoute &&
      a.locked === b.locked)
  );
}

export function useDesignNodeGrant(): string | null {
  return useDesignNodeSelector((state) => state.grant);
}

export function useDesignNodeVisible(): boolean {
  return useDesignNodeSelector((state) => state.visible);
}

export function useDesignNodeLive(frameId: string): boolean {
  return useDesignNodeSelector((state) => state.live.has(frameId));
}

export function useDesignNodeEntered(frameId: string): boolean {
  return useDesignNodeSelector((state) => state.entered === frameId);
}

export function useDesignNodeAutoFocus(frameId: string): boolean {
  return useDesignNodeSelector((state) => state.autoFocusId === frameId);
}

export function useDesignNodeEditing(frameId: string): boolean {
  return useDesignNodeSelector((state) => state.editing === frameId);
}

export function useDesignNodeRenaming(frameId: string): boolean {
  return useDesignNodeSelector((state) => state.renaming === frameId);
}

export function useDesignNodeTrashing(frameId: string): boolean {
  return useDesignNodeSelector((state) => state.trashing.has(frameId));
}

export function useDesignNodeActiveResize(frameId: string): AppResizeMode | null {
  return useDesignNodeSelector((state) =>
    state.activeResize?.frameId === frameId ? state.activeResize.side : null,
  );
}

export function useDesignNodePageEditing(frameId: string): DesignPageElement | null {
  return useDesignNodeSelector((state) =>
    state.pageEditing?.frameId === frameId ? state.pageEditing.element : null,
  );
}

export function useDesignNodePathVersion(path: string | undefined): number {
  return useDesignNodeSelector((state) => state.versionOf(path));
}

export function useDesignNodeFrameVersion(frame: {
  id: string;
  path?: string | undefined;
}): number {
  return useDesignNodeSelector((state) => state.frameVersionOf(frame));
}

export function useDesignNodeStylesWatchFailed(appRoot: string): boolean {
  return useDesignNodeSelector((state) => state.stylesWatchFailed(appRoot));
}

export function useDesignNodeFirstLiveAppFrame(
  appRoot: string | null,
): { frameId: string; title: string } | null {
  return useDesignNodeSelector(
    (state) => (appRoot === null ? null : state.firstLiveAppFrame(appRoot)),
    firstLiveAppEqual,
  );
}

export function useDesignNodeComponentCardFrameIds():
  | DesignNodeReactiveState["componentCardFrameIds"]
  | undefined {
  return useDesignNodeSelector((state) => state.componentCardFrameIds);
}

export function useDesignNodeBoardSnapshot(): DesignBoardSnapshot | null | undefined {
  return useDesignNodeSelector((state) => state.boardSnapshot);
}

export function useDesignNodeBoardSaveGen(appRoot: string): number {
  return useDesignNodeSelector((state) => state.boardSaveGen?.(appRoot) ?? 0);
}

export function useDesignNodeAppScheme(): "light" | "dark" {
  return useDesignNodeSelector((state) => state.appScheme ?? "light");
}

export function useDesignNodeComponentSnapshotSkipped(
  frameId: string,
  snapshotKey: string | null,
): boolean {
  return useDesignNodeSelector((state) =>
    snapshotKey !== null
      ? (state.componentSnapshotSkipped?.(frameId, snapshotKey) ?? false)
      : false,
  );
}

export function useDesignNodeDirectionInfo(
  frameId: string,
  enabled = true,
): AppDirectionInfo | null {
  return useDesignNodeSelector(
    (state) => (enabled ? (state.directionInfo?.(frameId) ?? null) : null),
    directionInfoEqual,
  );
}

export function useDesignNodeAdoptState(enabled = true): AppMoreAdopt["state"] | undefined {
  return useDesignNodeSelector((state) => (enabled ? state.adoptState : undefined));
}

export function useDesignNodeUnresolvedCommentCount(frameId: string): number {
  return useDesignNodeSelector((state) => state.unresolvedCommentCount?.(frameId) ?? 0);
}

export function useDesignNodeFileLastChangedAt(path: string | undefined): number | null {
  return useDesignNodeSelector((state) => state.fileLastChangedAt?.(path) ?? null);
}

export function useDesignNodeAppLastSavedAt(appRoot: string | undefined): number | null {
  return useDesignNodeSelector((state) => state.appLastSavedAt?.(appRoot) ?? null);
}

export function useDesignNodeContext(): DesignNodeContextValue {
  const actions = React.useContext(DesignNodeActionsContext);
  const store = React.useContext(DesignNodeStoreContext);
  const legacy = React.useContext(DesignNodeContext);
  const state = React.useSyncExternalStore(
    store ? store.subscribe : noopSubscribe,
    () => (store ? store.getSnapshot() : legacy),
    () => (store ? store.getSnapshot() : legacy),
  );
  if (actions && state) {
    return { ...actions, ...state };
  }
  if (!legacy) throw new Error("Design nodes render inside the design canvas.");
  return legacy;
}

/** `aiden-design` addresses carry the file's version so a changed file reloads in place. */
export function withVersion(url: string, version: number): string {
  return version > 0 ? `${url}?v=${version}` : url;
}
