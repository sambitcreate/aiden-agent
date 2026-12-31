import {
  DESIGN_APP_SAVE_WATCH_OFF_CHANNEL,
  DESIGN_APP_SAVED_CHANNEL,
  parseDesignAppSaved,
  parseDesignAppSaveWatchOff,
  type DesignAppSaved,
  type DesignAppSaveWatchOff,
} from "../shared/design-canvas/app-saved";
import type { ComponentSnapshotResult } from "../shared/design-canvas/component-frame";
import type {
  DesignAppConsentAnswer,
  DesignAppConsentClosed,
  DesignAppConsentRequest,
  DesignAppLogs,
  DesignAppRunningScan,
  DesignAppScaffoldResult,
  DesignAppsSnapshot,
  DesignAppStatus,
  DesignBoardSnapshot,
  DesignBoardStatus,
  DesignComponentDiscovery,
} from "../shared/design-app";
import type { DesignCanvas, DesignViewport } from "../shared/design-canvas/schema";
import {
  DESIGN_APP_FRAME_CHANNEL,
  DESIGN_APP_FRAME_MOUNT_CHANNEL,
  parseDesignAppFrameEvent,
  parseDesignAppFrameMountResult,
  type DesignAppFrameEvent,
  type DesignAppFrameMountResult,
} from "../shared/design-canvas/app-frame-events";
import type { DesignChatView } from "../shared/design-canvas/view";
import type { AppRouteList } from "../shared/design-canvas/app-routes";
import type { AppFrameErrorReport } from "../shared/design-canvas/app-frame-errors";
import type { AppDevice } from "../shared/design-canvas/app-devices";
import type { DesignMdTokenWire } from "../shared/design-canvas/design-tokens";
import { invoke, onNotification } from "./ipc-bridge";

/** 3c (S95): why a page can't be copied or trashed (main's `AppPageRefusal`). */
export type DesignAppPageRefusal =
  | "config-router"
  | "dynamic"
  | "layout"
  | "no-file"
  | "several-files"
  | "special-files"
  | "relative-imports"
  | "route-literal"
  | "too-many"
  | "too-large"
  | "not-regular"
  | "truncated"
  | "read-only";

/** 3c (S97): a page-file ledger outcome (main's `PageFileOutcome`). */
export type DesignPageFileOutcome =
  | {
      chatId: string;
      file: string;
      n?: number;
      done: "trash" | "restore" | "adopt-undo" | "adopt-redo";
    }
  | {
      chatId: string;
      file: string;
      n?: number;
      failed: "trash" | "restore" | "adopt-undo" | "adopt-redo";
      reason: "changed" | "exists" | "io";
      /** 5c (S248): an adopt undo's files already put back. */
      left?: string[];
      /** 5c round 2 (S377): that undo's direction files still in the Trash. */
      inTrash?: string[];
      /** 5c (S248, S340): files an adopt redo's rollback couldn't put back. */
      unrestored?: string[];
    };

/** 5c (S249, S347): why Adopt can't change these files itself. */
export type DesignAdoptRefusal =
  | DesignAppPageRefusal
  | "unavailable"
  | "not-found"
  | "not-direction"
  | "locked"
  | "convention"
  | "changed"
  | "io";

/** 5c (S331): main's Adopt file plan; the renderer only shows and compares it. */
export type DesignAdoptPlan = {
  n: number;
  original: { frameId: string; route: string; file: string };
  direction: { frameId: string; route: string; file: string };
  /** Every direction file of the set, the adopted one first, then by n. */
  trashed: { route: string; file: string }[];
  /** Direction frames that leave the canvas, on every page. */
  frames: number;
  /** Other frames of the original's route that stay, not counting the original. */
  views: number;
};

/**
 * 5c round 1 (UI m5): where a refusal is, when main knows. `route` is the page
 * path whose files refused (the original's or a direction's, such as
 * `/pricing-v3`); `file` is the workspace-relative file a read refused.
 * Both are display-only, from main's own walk.
 */
export type DesignAdoptRefusalAt = { route?: string; file?: string };

export type DesignAdoptPlanResult =
  | { plan: DesignAdoptPlan }
  | ({ error: DesignAdoptRefusal } & DesignAdoptRefusalAt);

export type DesignAdoptResult =
  | {
      adopted: { original: string; trashed: string[] };
      originalFrameId: string;
      removed: string[];
      revision: number;
      n: number;
    }
  | ({
      error: DesignAdoptRefusal | "moved";
      plan?: DesignAdoptPlan;
      unrestored?: string[];
    } & DesignAdoptRefusalAt);

/**
 * Result of `designCanvas:save`; mirrors main's `DesignCanvasSaveResult`.
 * `chatPages` and `namedFor` (page id to chat id) come only when the store
 * merged in its own chat pages: they are what was stored.
 */
export type DesignCanvasSaveResult =
  | {
      ok: true;
      revision: number;
      chatPages?: Record<string, string>;
      namedFor?: Record<string, string>;
    }
  | { ok: false; reason: "conflict"; doc: DesignCanvas }
  | { ok: false; reason: "moved"; workspaceId: string }
  | { ok: false; reason: "invalid"; issues: string[] };

/** `designCanvas:updated`: a workspace's canvas changed, through `chatId`'s action. */
export type DesignCanvasUpdate = {
  workspaceId: string;
  chatId: string;
  revision: number;
  aidenTurn?: string;
  step?: string;
};

/** `designCanvas:focus`: Aiden shows a page or frames to one chat. `focusId` orders Aiden's page changes; `own` marks the person's own placement. */
export type DesignCanvasFocusRequest = {
  chatId: string;
  frameIds: string[];
  pageId?: string;
  focusId?: number;
  own?: true;
};

/** `designCanvas:designSystem`'s reply (S41, S228). */
export type DesignSystemReply =
  | {
      status: string;
      appRoot: string;
      path?: string;
      hash?: string;
      tokens?: DesignMdTokenWire[];
      /** Phase 5b (S237), on `ok` only: at most 40 components of 20 properties (`kind` "unresolved" for a broken reference). */
      components?: { name: string; properties: { name: string; kind: string; value: string }[] }[];
      /** Phase 5b (S237), on `ok` only: the Overview and Do's and Don'ts prose, as plain text blocks. */
      prose?: {
        overview?: { type: "p" | "li"; text: string }[];
        dosAndDonts?: { type: "p" | "li"; text: string }[];
      };
      /** Phase 6b (S397), on `ok` and lint-failure states: live confined component card links (`@*.canvas.tsx`). */
      componentRefs?: {
        file: string;
        exportName?: string;
        componentName?: string;
        status: "ok" | "missing" | "unreadable";
      }[];
      /** Phase 5b (S242), on `missing` only: where a draft would be written, from main. */
      target?: string;
      summary?: { errors: number; warnings: number; infos: number };
      sections?: string[];
      findings?: { severity: string; rule?: string; path?: string; message: string }[];
    }
  | { error: "unavailable" };

/** `designCanvas:designSystemChanged` (5b, S238): no content, only which app's DESIGN.md to read again. */
export type DesignSystemChanged = { workspaceId: string; appRoot: string; watchFailed?: true };

function parseDesignSystemChanged(payload: unknown): DesignSystemChanged | null {
  if (!payload || typeof payload !== "object" || Array.isArray(payload)) return null;
  const { workspaceId, appRoot, watchFailed } = payload as Record<string, unknown>;
  if (typeof workspaceId !== "string" || workspaceId.length === 0 || workspaceId.length > 512)
    return null;
  if (typeof appRoot !== "string" || appRoot.length === 0 || appRoot.length > 1024) return null;
  return watchFailed === true
    ? { workspaceId, appRoot, watchFailed: true }
    : { workspaceId, appRoot };
}

/** The workspace design canvas, through one of its chats. Available only while design mode's flag is on. */
export const designCanvasApi = {
  getDesignCanvas: (chatId: string) => invoke<DesignCanvas>("designCanvas:get", chatId),
  /**
   * The app's DESIGN.md, read only: its status, counts, sections, at most 50
   * findings and, when `ok`, its content hash, (at most 300) tokens, components
   * and guidance prose; when `missing`, the draft's target. The inspector, the
   * consistency check (Phase 5a, S228) and the Styles frame (5b, S237) read it. `unavailable`
   * unless live apps are enabled and this is an attended chat in a
   * workspace folder.
   */
  designSystem: (chatId: string, appRoot?: string) =>
    invoke<DesignSystemReply>(
      "designCanvas:designSystem",
      appRoot === undefined ? { chatId } : { chatId, appRoot },
    ),
  /** A page's file or an artifact's HTML, for the side panel's Code and Tweaks tabs. */
  designFrameSource: (chatId: string, frameId: string) =>
    invoke<{ text: string; truncated: boolean } | { error: "unavailable" | "missing" }>(
      "designCanvas:source",
      chatId,
      frameId,
    ),
  /** Writes a plain text change into a page's file, where its old words are found once. */
  editDesignText: (
    chatId: string,
    frameId: string,
    changes: { before: string; after: string }[],
    stamp?: string,
  ) =>
    invoke<
      | { ok: true }
      | {
          ok: false;
          reason:
            | "unavailable"
            | "missing"
            | "not-found"
            | "ambiguous"
            | "unchanged"
            | "too-long"
            | "changed";
        }
    >("designCanvas:editText", chatId, frameId, changes, stamp),
  /** Tweaks' Make default: writes the frame's values into the page's file. `kept` lists targets the frame keeps. */
  bakeDesignTweaks: (chatId: string, frameId: string, values: Record<string, string> | undefined) =>
    invoke<
      | {
          ok: true;
          written: Record<string, string>;
          previous: Record<string, string>;
          kept: string[];
          undoId: string;
        }
      | {
          ok: false;
          reason:
            | "unavailable"
            | "missing"
            | "not-found"
            | "ambiguous"
            | "unchanged"
            | "too-long"
            | "changed";
        }
    >("designCanvas:bakeTweaks", chatId, frameId, values ?? null),
  /** Puts back the file as it was before the frame's last Make default, while nothing else changed it. */
  undoBakeDesignTweaks: (chatId: string, frameId: string, undoId: string) =>
    invoke<
      | { ok: true }
      | {
          ok: false;
          reason:
            | "unavailable"
            | "missing"
            | "not-found"
            | "ambiguous"
            | "unchanged"
            | "too-long"
            | "changed";
        }
    >("designCanvas:undoBakeTweaks", chatId, frameId, undoId),
  /** Saves one frame as a PNG, a PDF or its original file, through the save dialog. `theme` draws a dark artifact. */
  exportDesignFrame: (
    chatId: string,
    frameId: string,
    format: "png" | "pdf" | "source",
    theme?: unknown,
  ) =>
    invoke<
      | { saved: true }
      | { canceled: true }
      | { error: "unavailable" | "missing" | "failed" | "app-not-running" | "live-off" }
    >("designCanvas:export", chatId, frameId, format, theme),
  /**
   * Compare-and-swap: lands only if `baseRevision` is still the stored revision.
   * `undoneRoutes` names app routes (`appRouteKey`) the person's undo took off,
   * which are not remembered as removed. `workspaceId` is the workspace whose canvas this is; when the
   * chat has left it, the answer is `moved` and nothing is written.
   */
  saveDesignCanvas: (
    chatId: string,
    doc: DesignCanvas,
    baseRevision: number,
    options?: {
      undoneRoutes?: string[];
      redoneRoutes?: string[];
      undoneCards?: string[];
      workspaceId?: string;
    },
  ) =>
    options === undefined
      ? invoke<DesignCanvasSaveResult>("designCanvas:save", chatId, doc, baseRevision)
      : invoke<DesignCanvasSaveResult>("designCanvas:save", chatId, doc, baseRevision, options),
  /** Tells main this window has resolved or discarded its refused Design canvas edits for `workspaceId`. */
  clearRefusedDesignCanvas: (workspaceId: string) =>
    invoke<void>("designCanvas:clearRefused", workspaceId),
  /**
   * Tells main what this chat's canvas of `workspaceId` shows, so Aiden's tools
   * read the same page; `{ mounted: false }` when the canvas unmounts.
   * `focusId` is the newest Aiden page change the canvas has seen.
   */
  reportDesignCanvasView: (
    chatId: string,
    report:
      | { workspaceId: string; view: DesignChatView; focusId: number; visible: boolean }
      | { mounted: false },
  ) => invoke<void>("designCanvas:view", chatId, report),
  /** The view main keeps for the chat (its page, that page's viewport and newest `focusId`), if any. */
  getDesignCanvasView: (chatId: string) =>
    invoke<{
      pageId: string;
      viewport: DesignViewport;
      focusId: number;
      viewports: Record<string, DesignViewport>;
    } | null>("designCanvas:view:get", chatId),
  /**
   * Send to canvas: puts one of the chat's HTML visuals on the page on screen,
   * placed for a canvas of `viewSize` when known. A visual already there on
   * another page shows that page and names it.
   */
  placeDesignArtifact: (chatId: string, mediaId: string, viewSize?: { w: number; h: number }) =>
    invoke<
      | { status: "placed"; frameId: string }
      | { status: "already"; frameId: string; page?: string }
      | { error: "missing" | "unsafe" | "full" }
    >("designCanvas:placeArtifact", chatId, mediaId, ...(viewSize ? [{ viewSize }] : [])),
  /** 3b (S87): the workspace's apps for Add ▸ Page from app…, and one app's routes (the first, unless named). */
  getDesignAppRoutes: (chatId: string, request: { appRoot?: string } = {}) =>
    invoke<
      | { apps: { appRoot: string; label: string }[]; appRoot: string; list: AppRouteList }
      | { error: "unavailable" | "no-app" }
    >("designCanvas:appRoutes", chatId, request),
  /**
   * 3b (S87): the person's Add of one app route, on `pageId` (the page on
   * screen) and placed for a canvas of `viewSize`. Main resolves the app; a
   * frame for it already on the page answers `already` and is focused.
   */
  placeDesignAppRoute: (
    chatId: string,
    request: {
      appRoot: string;
      route: string;
      pageId?: string;
      viewSize?: { w: number; h: number };
    },
  ) =>
    invoke<
      | { placed: string; pageId: string }
      | { already: string; pageId: string }
      | { error: "unavailable" | "bad-route" | "unknown-root" | "full" }
    >("designCanvas:placeAppRoute", chatId, request),
  /** 6a (S398): places one component card or all discovered cards in a `*.canvas.{tsx,jsx}` file. */
  placeComponents: (
    chatId: string,
    request: {
      appRoot: string;
      componentFile: string;
      exportName?: string;
      pageId?: string;
      viewSize?: { w: number; h: number };
      evenIfRemoved?: boolean;
    },
  ) =>
    invoke<
      | { placed: string[]; already: string[]; pageId: string; truncated?: boolean }
      | { error: "unavailable" | "no-app" | "bad-component" | "not-found" | "full" }
    >("designCanvas:placeComponents", chatId, request),
  /**
   * 5b (S235): Add ▸ Styles frame, for one of the workspace's apps, on
   * `pageId` (the page on screen). Main checks the app root against its own
   * snapshot; a Styles frame for it already on the page answers `already`.
   * Either way main shows and focuses the frame.
   */
  placeStyles: (chatId: string, request: { appRoot: string; pageId: string }) =>
    invoke<
      | { placed: string; pageId: string }
      | { already: string; pageId: string }
      | { error: "unavailable" | "unknown-root" | "full" }
    >("designCanvas:placeStyles", chatId, request),
  /**
   * 5b (S238): the app roots of the Styles frames mounted on the page on
   * screen, so main watches their DESIGN.md; `[]` when the canvas hides or
   * unmounts. `seq` grows with every list a window sends; main ignores one
   * that isn't newer than the last it took for the chat. `failed` names the
   * roots whose watch couldn't start.
   */
  stylesWatch: (chatId: string, request: { seq: number; appRoots: string[] }) =>
    invoke<{ failed: string[] } | { error: "unavailable" }>(
      "designCanvas:stylesWatch",
      chatId,
      request,
    ),
  /**
   * 5b (S238): a watched DESIGN.md (or its `canvas.json` override) changed, or
   * its watch failed later (`watchFailed`). It carries no content: read again.
   * Malformed events are dropped.
   */
  onDesignSystemChanged: (listener: (event: DesignSystemChanged) => void) =>
    onNotification<unknown>("designCanvas:designSystemChanged", (payload) => {
      const event = parseDesignSystemChanged(payload);
      if (event) listener(event);
    }),
  /**
   * 3c (S93): the person's Add view at width: the app frame's page again, at a
   * device's size or a typed one, beside its variant set. Placed and focused by main.
   */
  addDesignAppView: (
    chatId: string,
    request: { frameId: string } & ({ device: AppDevice } | { width: number; height: number }),
  ) =>
    invoke<
      | { placed: string; pageId: string }
      | { error: "unavailable" | "not-found" | "locked" | "full" | "bad-size" }
    >("designCanvas:addAppView", chatId, request),
  /**
   * `aidenTurn` names the reply that made the change, when Aiden made it;
   * `step` marks the person's own change made through main (Send to canvas).
   */
  onDesignCanvasUpdated: (handler: (update: DesignCanvasUpdate) => void) =>
    onNotification<DesignCanvasUpdate>("designCanvas:updated", handler),
  /**
   * 3c (S95): the person's Duplicate page as variant: copies the page's one
   * route file as name-vN and places it beside its set. `kept` names a
   * complete copy left on disk because the canvas couldn't be saved after it,
   * and `empty` an empty file left where a copy failed part-way: Aiden
   * removes nothing it wrote.
   */
  duplicateDesignAppPage: (chatId: string, request: { frameId: string }) =>
    invoke<
      | { placed: string; pageId: string; route: string; file: string }
      | {
          error: "unavailable" | "not-found" | "locked" | "full" | "io" | DesignAppPageRefusal;
          kept?: string;
          empty?: string;
        }
    >("designCanvas:appPageVariant", chatId, request),
  /**
   * 3c (S96): Move page file to Trash: the page's one route file goes to the
   * Trash and every frame of its route leaves the canvas, as one undo step.
   */
  trashDesignAppPage: (chatId: string, request: { frameId: string }) =>
    invoke<
      | { trashed: string; route: string; removed: string[]; revision: number }
      | {
          error: "unavailable" | "not-found" | "locked" | "io" | DesignAppPageRefusal;
          restore?: "failed";
        }
    >("designCanvas:appPageTrash", chatId, request),
  /** 5c (S331, S355): main's Adopt plan for a direction frame; reads, never writes. */
  planDesignAppAdopt: (chatId: string, request: { frameId: string }) =>
    invoke<DesignAdoptPlanResult>("designCanvas:appAdoptPlan", chatId, request),
  /**
   * 5c (S247): Adopt a direction: the original route file gets its code in
   * place, every direction file of the set goes to the Trash and their frames
   * leave the canvas, as one undo step. `expect` is the plan the person read,
   * compared in order; a mismatch answers `changed` with the new plan.
   */
  adoptDesignAppDirection: (
    chatId: string,
    request: {
      frameId: string;
      workspaceId: string;
      expect: { original: string; trashed: string[] };
    },
  ) => invoke<DesignAdoptResult>("designCanvas:appAdopt", chatId, request),
  /** 3c (S97): what the page-file ledger did after an undo or redo, for every chat; show only your own. */
  onDesignPageFile: (handler: (outcome: DesignPageFileOutcome) => void) =>
    onNotification<DesignPageFileOutcome>("designCanvas:pageFile", handler),
  /** The chat's `aiden-design://<grant>/` host for framing its workspace files. */
  getDesignCanvasGrant: (chatId: string) =>
    invoke<{ grant: string; v2BackupDir?: string } | { error: "unavailable" }>(
      "designCanvas:grant",
      chatId,
    ),
  /**
   * Phase 4a (S120): a source a live frame's page reported, resolved by main to
   * a workspace-relative file, or null when it doesn't resolve.
   */
  designElementSource: (
    chatId: string,
    request: { frameId: string; path: string; line?: number; base?: "workspace" },
  ) =>
    invoke<{ path: string; line?: number } | null | { error: "unavailable" }>(
      "designCanvas:elementSource",
      chatId,
      request,
    ),
  /** Phase 4b (S162): a live app frame's page or load error for canvas_read, or null once it cleared. */
  reportAppFrameError: (chatId: string, report: AppFrameErrorReport) =>
    invoke<"ok" | { error: "unavailable" }>("designCanvas:appFrameError", chatId, report),
  /** Phase 4a (S127): counts Inspect, a chip or a comment from the inspector, after it happened. Never answers. */
  designPointUsed: (chatId: string, action: "inspect" | "ask" | "comment") =>
    invoke<void>("designCanvas:pointUsed", chatId, { action }),
  /** 5a (S227): a consistency check the person started completed with `count` off-scale values and drifts. Only its bucket is sent. */
  driftChecked: (chatId: string, count: number) =>
    invoke<void | { error: "unavailable" }>("designCanvas:driftChecked", chatId, { count }),
  /** A PNG of this window's own page inside `rect` (CSS pixels), at most 1024 px on a side. */
  captureDesignFrame: (rect: { x: number; y: number; width: number; height: number }) =>
    invoke<{ dataUrl: string } | { error: "unavailable" }>("designCanvas:capture", rect),
  /** 6c (S444): captures one off-live component card offscreen at its exact viewport and effective appearance scheme. */
  captureComponentSnapshot: (chatId: string, frameId: string) =>
    invoke<ComponentSnapshotResult>("designCanvas:captureComponentSnapshot", chatId, frameId),
  /** 6c (S444, M4): sender-scoped cancellation of queued/in-flight offscreen component snapshots. */
  cancelComponentSnapshots: (chatId: string, frameIds?: readonly string[]) =>
    invoke<boolean>("designCanvas:cancelComponentSnapshots", chatId, frameIds),
  /** 4c (S194): copies this window's own page inside `rect` (CSS pixels) to the clipboard; the picture stays in main. */
  copyDesignImage: (rect: { x: number; y: number; width: number; height: number }) =>
    invoke<{ ok: true; width: number; height: number } | { error: "unavailable" }>(
      "designCanvas:copyImage",
      rect,
    ),
  /** Replaces the workspace files whose changes reload this chat's frames (at most 50). */
  watchDesignFiles: (chatId: string, paths: string[]) =>
    invoke<void>("designCanvas:watch", chatId, paths),
  onDesignFilesChanged: (handler: (update: { chatId: string; paths: string[] }) => void) =>
    onNotification<{ chatId: string; paths: string[] }>("designCanvas:filesChanged", handler),
  /** Opens the file dialog in the chat's workspace folder. */
  pickDesignFile: (chatId: string, kind: "file" | "image") =>
    invoke<
      | { path: string }
      | { cancelled: true }
      | { error: "outside-workspace" | "unsupported" | "unavailable" }
    >("designCanvas:pickFile", chatId, kind),
  /** Aiden asked to enter design mode; this window shows the card. */
  onDesignModeConsent: (
    handler: (request: { requestId: string; chatId: string; reason: string }) => void,
  ) =>
    onNotification<{ requestId: string; chatId: string; reason: string }>(
      "designCanvas:consent",
      handler,
    ),
  /** A card stopped waiting: answered, the reply stopped, or it timed out. */
  onDesignModeConsentClosed: (handler: (closed: { requestId: string }) => void) =>
    onNotification<{ requestId: string }>("designCanvas:consentClosed", handler),
  /** The person's answer. Enter turns design mode on in main before Aiden hears it. False when the card expired. */
  answerDesignModeConsent: (requestId: string, answer: "enter" | "decline") =>
    invoke<boolean>("designCanvas:consentAnswer", requestId, answer),
  /** Aiden asks the canvas to show a page and fit these frames (all when empty). */
  onDesignCanvasFocus: (handler: (request: DesignCanvasFocusRequest) => void) =>
    onNotification<DesignCanvasFocusRequest>("designCanvas:focus", handler),
  /** Aiden asks for a picture of the canvas; answer with `answerDesignCanvasSnapshot`. */
  onDesignCanvasSnapshot: (handler: (request: { requestId: string; chatId: string }) => void) =>
    onNotification<{ requestId: string; chatId: string }>("designCanvas:snapshot", handler),
  /** A PNG data URL of the canvas region, or null when it is not on screen. */
  answerDesignCanvasSnapshot: (requestId: string, dataUrl: string | null) =>
    invoke<boolean>("designCanvas:snapshotAnswer", requestId, dataUrl),
  /**
   * Before a live app frame's iframe exists (Phase 3a, D2): main records the
   * frame and a fresh one-use token, and answers the origin to frame. The
   * renderer never names a URL; an unknown answer reads as `unavailable`.
   */
  mountDesignAppFrame: (
    chatId: string,
    frameId: string,
    mountToken: string,
  ): Promise<DesignAppFrameMountResult> =>
    invoke<unknown>(DESIGN_APP_FRAME_MOUNT_CHANNEL, chatId, { frameId, mountToken }).then(
      parseDesignAppFrameMountResult,
    ),
  /** 4b (S152): a burst of saves under a running app's root, from main's watcher. Malformed events are dropped. */
  onDesignAppSaved: (handler: (event: DesignAppSaved) => void) =>
    onNotification<unknown>(DESIGN_APP_SAVED_CHANNEL, (payload) => {
      const event = parseDesignAppSaved(payload);
      if (event) handler(event);
    }),
  /** 4b (S312): a running app's save watch gave up for this run. Malformed events are dropped. */
  onDesignAppSaveWatchOff: (handler: (event: DesignAppSaveWatchOff) => void) =>
    onNotification<unknown>(DESIGN_APP_SAVE_WATCH_OFF_CHANNEL, (payload) => {
      const event = parseDesignAppSaveWatchOff(payload);
      if (event) handler(event);
    }),
  /** A live app frame's blocked count, refused navigation or suppressed dialog, from main. Malformed events are dropped. */
  onDesignAppFrame: (handler: (event: DesignAppFrameEvent) => void) =>
    onNotification<unknown>(DESIGN_APP_FRAME_CHANNEL, (payload) => {
      const event = parseDesignAppFrameEvent(payload);
      if (event) handler(event);
    }),
};

/** Design mode's live apps (Phase 2b): the dev servers Aiden runs for a chat's workspace. */
export const designAppApi = {
  /** Every known server for the chat's workspace, plus its target apps and candidates. */
  status: (chatId: string) => invoke<DesignAppsSnapshot>("designApp:status:get", chatId),
  /** 4b (S314, S325): the workspace's running apps whose save watch is off this run, with the run's `since`; anything malformed is left out. */
  saveWatchOff: (chatId: string, workspaceId: string): Promise<DesignAppSaveWatchOff[]> =>
    invoke<unknown>("designApp:saveWatchOff:get", chatId).then((value) =>
      Array.isArray(value)
        ? value
            .slice(0, 64)
            .map((item) =>
              item && typeof item === "object" && !Array.isArray(item)
                ? parseDesignAppSaveWatchOff({ ...item, workspaceId })
                : null,
            )
            .filter((item): item is DesignAppSaveWatchOff => item !== null)
        : [],
    ),
  /** Start the target app, or this app root. The run-app card comes to this window first. */
  start: (chatId: string, appRoot?: string) =>
    invoke<DesignAppStatus>(
      "designApp:start",
      ...(appRoot === undefined ? [chatId] : [chatId, appRoot]),
    ),
  stop: (chatId: string, appRoot: string) =>
    invoke<DesignAppStatus>("designApp:stop", chatId, appRoot),
  restart: (chatId: string, appRoot: string, options: { install?: boolean } = {}) =>
    invoke<DesignAppStatus>("designApp:restart", chatId, appRoot, options),
  /** Choose an app root (and its script) in a multi-app workspace; Allow saves it to `.aiden/canvas.json`. */
  choose: (chatId: string, appRoot: string, script?: string) =>
    invoke<DesignAppStatus>(
      "designApp:choose",
      ...(script === undefined ? [chatId, appRoot] : [chatId, appRoot, script]),
    ),
  /** The server's own output from `after` in `run`, at most 64 KiB. Untrusted text. A stale run or cursor reads the latest run from its start. */
  logs: (chatId: string, appRoot: string, options: { after?: number; run?: string } = {}) =>
    invoke<DesignAppLogs>("designApp:logs", chatId, appRoot, options),
  /** 2c: the person's own running servers in the chat's workspace. Read only when asked. */
  running: (chatId: string) => invoke<DesignAppRunningScan>("designApp:running", chatId),
  /** 2c: connect to a row from `running`. Main checks the pick again before anything attaches. */
  connect: (chatId: string, pick: { port: number; pid: number }) =>
    invoke<DesignAppStatus>("designApp:connect", chatId, { port: pick.port, pid: pick.pid }),
  /** 2c: the right next step after a failure; main decides whether to reinstall or which script to run. */
  retry: (chatId: string, appRoot: string) =>
    invoke<DesignAppStatus>("designApp:retry", chatId, appRoot),
  /** 3d: Add design app… for a workspace with no web app; its `/` goes on this page. The card comes to this window first. */
  scaffold: (chatId: string, pageId: string) =>
    invoke<DesignAppScaffoldResult>("designApp:scaffold", chatId, { pageId }),
  /** The person's answer to a run-app card. False when the card no longer waits. */
  answerConsent: (requestId: string, answer: DesignAppConsentAnswer) =>
    invoke<boolean>("designApp:consentAnswer", requestId, answer),
  onStatus: (handler: (snapshot: DesignAppsSnapshot) => void) =>
    onNotification<DesignAppsSnapshot>("designApp:status", handler),
  onConsent: (handler: (request: DesignAppConsentRequest) => void) =>
    onNotification<DesignAppConsentRequest>("designApp:consent", handler),
  onConsentClosed: (handler: (closed: DesignAppConsentClosed) => void) =>
    onNotification<DesignAppConsentClosed>("designApp:consentClosed", handler),
  /** 6a (S393): component card board server status & lifecycle controls. */
  boardStatus: (chatId: string) => invoke<DesignBoardSnapshot>("designApp:boardStatus:get", chatId),
  boardStart: (chatId: string, appRoot?: string) =>
    invoke<DesignBoardStatus>(
      "designApp:boardStart",
      ...(appRoot === undefined ? [chatId] : [chatId, appRoot]),
    ),
  boardStop: (chatId: string, appRoot: string) =>
    invoke<DesignBoardStatus>("designApp:boardStop", chatId, appRoot),
  boardRestart: (chatId: string, appRoot: string) =>
    invoke<DesignBoardStatus>("designApp:boardRestart", chatId, appRoot),
  boardRetry: (chatId: string, appRoot: string) =>
    invoke<DesignBoardStatus>("designApp:boardRetry", chatId, appRoot),
  boardLogs: (chatId: string, appRoot: string, options: { after?: number } = {}) =>
    invoke<DesignAppLogs>("designApp:boardLogs", chatId, appRoot, options),
  components: (chatId: string, appRoot?: string) =>
    invoke<DesignComponentDiscovery>(
      "designApp:components",
      ...(appRoot === undefined ? [chatId] : [chatId, appRoot]),
    ),
  onBoardStatus: (handler: (snapshot: DesignBoardSnapshot) => void) =>
    onNotification<DesignBoardSnapshot>("designApp:boardStatus", handler),
};
