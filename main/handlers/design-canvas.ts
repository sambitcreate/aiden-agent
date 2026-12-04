// IPC for the design canvas. A canvas belongs to a workspace and is shared by
// its chats, but every handler takes the asking chat's id: that chat is the
// authority check (an attended chat, and design mode where a handler needs
// it), and the workspace is the one that chat is in. Registered only while
// design mode is on (it is, unless AIDEN_DESIGN_MODE=0), and every handler
// re-checks it the way `chats:setDesignMode` does.

import { resolveElementSource } from "../services/design-canvas/app-frames/element-source.js";
import type { DesignRefusedWorkspaces } from "../services/design-canvas/refused-workspaces.js";
import type { DesignAppFrameErrors } from "../services/design-canvas/app-frames/app-frame-errors.js";
import { parseAppFrameErrorReport } from "../../renderer/shared/design-canvas/app-frame-errors.js";
import {
  runningAppOrigin,
  runningBoardOrigin,
} from "../services/design-canvas/app-frames/running-app-origin.js";
import { createHash, randomUUID } from "node:crypto";
import { constants as fsConstants } from "node:fs";
import path from "node:path";
import * as fs from "node:fs/promises";
import {
  COMPONENT_DEFAULT_VIEWPORT,
  COMPONENT_FRAME_LIMITS,
  componentCardKey,
  componentCardPath,
  isComponentCanvasFile,
  isComponentCardKey,
  isComponentExportName,
  isComponentViewportHeight,
  isComponentViewportWidth,
} from "../../renderer/shared/design-canvas/component-frame.js";
import type {
  ComponentSnapshotQueue,
  ComponentSnapshotResult,
} from "../services/design-canvas/components/component-snapshot-queue.js";
import type {
  DesignBoardSnapshot,
  DesignComponentDiscovery,
} from "../../renderer/shared/design-app.js";
import {
  appRouteKey,
  DESIGN_CANVAS_LIMITS,
  isAppRouteKey,
  isDesignRelativePath,
  type DesignCanvas,
  type DesignFrame,
  type DesignPaper,
  type DesignPrintMode,
} from "../../renderer/shared/design-canvas/schema.js";
import {
  DESIGN_EXPORT_FORMATS,
  designExportFileName,
  designExportFormats,
  designExportWidth,
  type DesignExportFormat,
} from "../../renderer/shared/design-canvas/frame-export.js";
import { designUrl } from "../../renderer/shared/design-canvas/url.js";
import {
  bakeDesignTweakDefaults,
  designTweakState,
  parseDesignTweakValues,
  withDesignTweakQuery,
} from "../../renderer/shared/design-canvas/tweaks.js";
import {
  DESIGN_TEXT_EDIT_LIMITS,
  planDesignTextEdit,
  type DesignTextChange,
} from "../../renderer/shared/design-canvas/text-edit.js";
import {
  canvasView,
  parseDesignViewState,
} from "../../renderer/shared/design-canvas/canvas-summary.js";
import {
  parseDesignChatView,
  type DesignChatView,
} from "../../renderer/shared/design-canvas/view.js";
import { placeFrame, refitGroups } from "../../renderer/shared/design-canvas/placement.js";
import { placeComponentCardGrid } from "../services/design-canvas/components/place-component-cards.js";
import { designAppLabel, designPickerApps } from "../services/design-canvas/app-labels.js";
import { placeStylesFrame } from "../services/design-canvas/styles-frames.js";
import { isHtmlArtifactMediaId } from "../../renderer/shared/generative-ui.js";
import { isWorkspaceArtifactWorkspaceId } from "../../renderer/shared/workspace-artifacts.js";
import { ARTIFACT_FRAME_BOX } from "../services/design-canvas/artifact-frames.js";
import type { DesignGrantRegistry } from "../services/design-canvas/grants.js";
import { readCanvasConfig } from "../services/design-canvas/canvas-config.js";
import { locateDesignMd, type DesignAppRoots } from "../services/design-canvas/design-md/locate.js";
import type { DesignMdComponent } from "../services/design-canvas/design-md/lint-client.js";
import type { DesignMdProse } from "../services/design-canvas/design-md/prose.js";
import type {
  DesignMdReader,
  DesignMdSummary,
  DesignMdToken,
} from "../services/design-canvas/design-md/reader.js";
import { checkedAppRoot, draftTarget } from "../services/design-canvas/design-md/tool.js";
import type { DesignMdWatcher } from "../services/design-canvas/design-md/watcher.js";
import { countBucket } from "../services/analytics/analytics-sanitize.js";
import type { COUNT_BUCKETS } from "../services/analytics/analytics-events.js";
import { designTurnPages, type DesignCanvasViews } from "../services/design-canvas/views.js";
import { validateGenerativeUiHtml } from "../services/generative-ui-html.js";
import { replaceWorkspaceText } from "../services/design-canvas/text-write.js";
import { resolveDesignFile } from "../services/design-canvas/resolve-core.js";
import type { DesignFileWatcher } from "../services/design-canvas/watch.js";
import { isPlainObject } from "../shared/guards.js";
import { isPathInside } from "../shared/path-containment.js";
import {
  assertDesignCanvasChatId,
  DESIGN_CANVAS_UPDATED_CHANNEL,
  type DesignCanvasSaveResult,
  type DesignCanvasUpdated,
  type DesignChatCanvases,
} from "../services/design-canvas/store.js";
import { persistedChatWorkspaceId } from "../../renderer/shared/chat-workspace.js";
import { appFrameName } from "../../renderer/shared/design-canvas/app-frame.js";
import {
  DESIGN_APP_FRAME_MOUNT_CHANNEL,
  type DesignAppFrameMountResult,
} from "../../renderer/shared/design-canvas/app-frame-events.js";
import type { DesignAppsSnapshot } from "../../renderer/shared/design-app.js";
import {
  APP_DEFAULT_SCALE,
  APP_DEFAULT_VIEWPORT,
  appFrameBox,
  fitAppScale,
  isAppRoot,
  isAppViewportSide,
} from "../../renderer/shared/design-canvas/app-frame.js";
import { APP_DEVICES, isAppDevice } from "../../renderer/shared/design-canvas/app-devices.js";
import {
  placeAppVariant,
  variantRootOf,
} from "../../renderer/shared/design-canvas/app-variants.js";
import {
  adoptCanvasChange,
  adoptLockedFrames,
  directionOf,
  setDirections,
} from "../../renderer/shared/design-canvas/app-directions.js";
import {
  isConcreteRoute,
  type AppRouteList,
} from "../../renderer/shared/design-canvas/app-routes.js";
import type { DesignAppRoutesResult } from "../services/design-canvas/app-server/app-server-main.js";
import type { AppFrameRegistry } from "../services/design-canvas/app-frames/app-frame-registry.js";
import type { ChatMeta, WorkspacePermission } from "../services/types.js";
import { realpath, rmdir } from "node:fs/promises";
import { commentsWithoutFrames } from "../../renderer/shared/design-canvas/comments.js";
import { syncConnectors } from "../../renderer/shared/design-canvas/connectors.js";
import {
  ownerOf,
  pagePath,
  relativeImportsMoved,
  rewriteTanstackLiteral,
  specialFilesLost,
  tanstackRouteId,
  variantBase,
  variantPathCandidates,
  workspaceRelPath,
  type AppPageRefusal,
  type OwnerFile,
} from "../services/design-canvas/app-server/app-page-files-core.js";
import {
  checkAbsent,
  confinedTarget,
  readRegularFileBytes,
  rewriteConfinedFile,
  routeFiles,
  writeConfinedFile,
  type PageFileFs,
  type PositionalWrite,
  type RewriteRace,
  type RewriteRefusal,
  type RouteFileWalk,
} from "../services/design-canvas/app-server/app-page-files.js";
import {
  ADOPT_LIMITS,
  adoptedBytes,
  adoptOwners,
  adoptSpecialFilesLost,
  type AdoptRefusal,
} from "../services/design-canvas/app-server/app-adopt-core.js";
import { routeFromFile } from "../services/design-canvas/app-server/app-routes-core.js";
import { routeFs } from "../services/design-canvas/app-server/app-routes.js";
import {
  PageFileLedger,
  lockAllWith,
  pageDigest,
  rollbackWhileLocked,
  type AdoptProgress,
  type PageFileOutcome,
} from "../services/design-canvas/app-page-ledger.js";
import type { FrameworkId } from "../../renderer/shared/design-app.js";

export { DESIGN_CANVAS_UPDATED_CHANNEL, type DesignCanvasUpdated };
export {
  DESIGN_SYSTEM_CHANGED_CHANNEL,
  type DesignSystemChanged,
} from "../services/design-canvas/design-md/watcher.js";

/** The chat fields the canvas handlers decide on. */
export type DesignCanvasChat = Pick<
  ChatMeta,
  "id" | "workspaceId" | "designMode" | "botId" | "owner"
>;

/**
 * `designCanvas:placeArtifact` reply. `already` names the frame that shows the
 * visual and, when it was on another page, that page's name (the canvas now
 * shows that page); `missing` means the chat no longer has it, `unsafe` that
 * its HTML no longer passes the visual checks, and `full` that the canvas
 * holds no more frames.
 */
export type DesignCanvasPlaceArtifactResult =
  | { status: "placed"; frameId: string }
  | { status: "already"; frameId: string; page?: string }
  | { error: "missing" | "unsafe" | "full" };

/** `designCanvas:appRoutes` reply (3b, S87): the workspace's apps and one app's routes. */
export type DesignCanvasAppRoutesResult =
  | { apps: { appRoot: string; label: string }[]; appRoot: string; list: AppRouteList }
  | { error: "unavailable" | "no-app" };

/** `designCanvas:placeAppRoute` reply (3b, S87). */
export type DesignCanvasPlaceAppRouteResult =
  | { placed: string; pageId: string }
  | { already: string; pageId: string }
  | { error: "unavailable" | "bad-route" | "unknown-root" | "full" };

/** `designCanvas:placeComponents` reply (6a, S398, M7, m7). */
export type DesignCanvasPlaceComponentsResult =
  | { placed: string[]; already: string[]; pageId: string; truncated?: boolean }
  | { error: "unavailable" | "no-app" | "bad-component" | "not-found" | "full" };

/** `designCanvas:placeStyles` reply (5b, S235): the Styles frame placed, or the one already on the page. */
export type DesignCanvasPlaceStylesResult =
  | { placed: string; pageId: string }
  | { already: string; pageId: string }
  | { error: "unavailable" | "unknown-root" | "full" };

/** `designCanvas:stylesWatch` reply (5b, S238): the app roots main couldn't watch, of those it kept. */
export type DesignCanvasStylesWatchResult = { failed: string[] } | { error: "unavailable" };

/** At most this many app roots are read from one list; the watcher keeps 8 of the known ones (S238). */
const STYLES_WATCH_MAX_LISTED = 256;

/** `{seq, appRoots}`: a positive safe integer and an array, else null. Roots that aren't strings are dropped. */
function parseStylesWatchRequest(request: unknown): { seq: number; appRoots: string[] } | null {
  if (typeof request !== "object" || request === null || Array.isArray(request)) return null;
  const { seq, appRoots } = request as { seq?: unknown; appRoots?: unknown };
  if (typeof seq !== "number" || !Number.isSafeInteger(seq) || seq <= 0 || !Array.isArray(appRoots))
    return null;
  const roots = appRoots
    .slice(0, STYLES_WATCH_MAX_LISTED)
    .filter((root): root is string => typeof root === "string");
  return { seq, appRoots: [...new Set(roots)] };
}

/** `designCanvas:addAppView` reply (3c, S93): the new view of a page, beside its set. */
export type DesignCanvasAddAppViewResult =
  | { placed: string; pageId: string }
  | { error: "unavailable" | "not-found" | "locked" | "full" | "bad-size" };

/**
 * `designCanvas:appPageVariant` reply (3c, S95). Aiden removes nothing it wrote (Pullfrog r4724929189): `kept` names a
 * complete copy left on disk because the canvas couldn't be saved after it, and `empty` an empty file left where a copy
 * failed part-way.
 */
export type DesignCanvasAppPageVariantResult =
  | { placed: string; pageId: string; route: string; file: string }
  | {
      error: "unavailable" | "not-found" | "locked" | "full" | "io" | AppPageRefusal;
      kept?: string;
      empty?: string;
    };

/** `designCanvas:appPageTrash` reply (3c, S96). `restore: "failed"` means the file is in the Trash though the canvas kept its frames. */
export type DesignCanvasAppPageTrashResult =
  | { trashed: string; route: string; removed: string[]; revision: number }
  | { error: "unavailable" | "not-found" | "locked" | "io" | AppPageRefusal; restore?: "failed" };

/** 5c (S331): main's Adopt file plan. The renderer only shows it and sends its files back as `expect`. */
export type DesignCanvasAdoptPlan = {
  n: number;
  original: { frameId: string; route: string; file: string };
  direction: { frameId: string; route: string; file: string };
  /** Every direction file of the set, the adopted one first, then by `n`. */
  trashed: { route: string; file: string }[];
  /** Direction frames that leave the canvas, on every page. */
  frames: number;
  /** Other frames of the original's route in its set, which stay. */
  views: number;
};

/** `designCanvas:appAdoptPlan` reply (5c, S331, S355). */
/** 5c round 1 (UI m5): the page path (`route`) or workspace file (`file`) a refusal is about, when main knows; display-only. */
export type AdoptRefusalAt = { route?: string; file?: string };

export type DesignCanvasAppAdoptPlanResult =
  | { plan: DesignCanvasAdoptPlan }
  | ({ error: AdoptRefusal } & AdoptRefusalAt);

/**
 * `designCanvas:appAdopt` reply (5c, S247). `changed` always carries the plan
 * main computed again (S346). `unrestored` names every file a rollback
 * couldn't put back (S340): a direction file is then in the Trash, and the
 * original is as it was left.
 */
export type DesignCanvasAppAdoptResult =
  | {
      adopted: { original: string; trashed: string[] };
      originalFrameId: string;
      removed: string[];
      revision: number;
      n: number;
    }
  | ({
      error: AdoptRefusal | "moved";
      plan?: DesignCanvasAdoptPlan;
      unrestored?: string[];
    } & AdoptRefusalAt);

/** 3c (S97): the ledger's outcomes, broadcast to every window; each shows only its own chat's. */
export const DESIGN_PAGE_FILE_CHANNEL = "designCanvas:pageFile";
export type { PageFileOutcome };

/** `designCanvas:grant` reply: an `aiden-design://<grant>/` host (plus one-time pre-v3 backup path if moved), or no access. */
export type DesignCanvasGrantResult =
  | { grant: string; v2BackupDir?: string }
  | { error: "unavailable" };

/** The parts of Electron's NativeImage a frame snapshot uses. */
export interface DesignCanvasCaptureImage {
  isEmpty(): boolean;
  getSize(): { width: number; height: number };
  resize(options: {
    width: number;
    height: number;
    quality?: "good" | "better" | "best";
  }): DesignCanvasCaptureImage;
  /** A `data:image/png;base64,` URL. */
  toDataURL(): string;
}

/** The asking window's page, as `designCanvas:capture` sees it. */
export interface DesignCanvasCaptureWindow {
  /** Content width and height in window points (device-independent pixels). */
  getContentSize(): number[];
  /** The page's zoom; a CSS pixel covers this many window points. */
  getZoomFactor?(): number;
  capturePage(rect: {
    x: number;
    y: number;
    width: number;
    height: number;
  }): Promise<DesignCanvasCaptureImage>;
}

/** `designCanvas:capture` reply. */
export type DesignCanvasCaptureResult = { dataUrl: string } | { error: "unavailable" };

/** `designCanvas:copyImage` reply (4c, S194): the size of the picture written to the clipboard. */
export type DesignCanvasCopyImageResult =
  | { ok: true; width: number; height: number }
  | { error: "unavailable" };

/** What `designCanvas:pickFile` may add: a page or an image. */
export type DesignCanvasPickKind = "file" | "image";

/** How the open dialog is shown: in the workspace folder, for one kind of file. */
export type DesignCanvasPickOptions = {
  defaultPath: string;
  kind: DesignCanvasPickKind;
  filters: Array<{ name: string; extensions: string[] }>;
};

/** `designCanvas:pickFile` reply: a workspace-relative path, or why there is none. */
export type DesignCanvasPickResult =
  | { path: string }
  | { cancelled: true }
  | { error: "outside-workspace" | "unsupported" | "unavailable" };

const PICK_EXTENSIONS: Readonly<Record<DesignCanvasPickKind, readonly string[]>> = {
  file: ["html", "htm"],
  image: ["png", "jpg", "jpeg", "gif", "webp", "svg"],
};
const PICK_FILTER_NAMES: Readonly<Record<DesignCanvasPickKind, string>> = {
  file: "Web pages",
  image: "Images",
};

/**
 * `designCanvas:designSystem` reply (S41, R9): the app's DESIGN.md state with
 * at most 50 findings, or `unavailable`. Read only; it sends no event.
 */
export type DesignCanvasDesignSystemResult =
  | {
      status: string;
      appRoot: string;
      path?: string;
      /** Phase 5a (S228): the content hash and the reader's (at most 300) tokens, on `ok` only. */
      hash?: string;
      tokens?: DesignMdToken[];
      /** Phase 5b (S237): components (at most 40 × 20) and the guidance prose, on `ok` only. */
      components?: DesignMdComponent[];
      prose?: DesignMdProse;
      /** Phase 6b (S397): live confined component card links (`@*.canvas.tsx`), on `ok` and lint-failure states. */
      componentRefs?: Array<{
        file: string;
        exportName?: string;
        componentName?: string;
        status: "ok" | "missing" | "unreadable";
      }>;
      /** Phase 5b (S242): where `design_system draft` would aim, on `missing` only. */
      target?: string;
      summary?: DesignMdSummary;
      sections?: string[];
      findings?: { severity: string; rule?: string; path?: string; message: string }[];
    }
  | { error: "unavailable" };

const DESIGN_SYSTEM_MAX_FINDINGS = 50;

/** `designCanvas:export` reply. */
export type DesignCanvasExportResult =
  | { saved: true }
  | { canceled: true }
  /** `app-not-running` and `live-off` are a live app frame's (design mode v2 Phase 3a, D18). */
  | { error: "unavailable" | "missing" | "failed" | "app-not-running" | "live-off" };

/**
 * What a live app frame's Download draws (D18): main's own address for it
 * (the running app's origin plus the frame's route), at its viewport.
 */
export type DesignAppRenderRequest = {
  url: string;
  origin: string;
  width: number;
  height: number;
  format: "png" | "pdf";
  colorScheme?: "light" | "dark";
};

/** `designCanvas:source` reply: a page's or artifact's code, for the side panel's Code tab. */
export type DesignCanvasSourceResult =
  | { text: string; truncated: boolean }
  | { error: "unavailable" | "missing" };

/** Phase 4a (S120): a page-reported source as a workspace-relative file, null when it doesn't resolve. */
export type DesignCanvasElementSourceResult =
  | { path: string; line?: number }
  | null
  | { error: "unavailable" };

/** The most of a file the Code tab shows. */
export const DESIGN_SOURCE_MAX_BYTES = 512 * 1024;

/** `designCanvas:editText` reply: the words were written into the page's file, or why not. */
/** Runs one task per file at a time, in the order they arrive. */
const fileLocks = new Map<string, Promise<unknown>>();
function withFileLock<T>(file: string, task: () => Promise<T>): Promise<T> {
  const before = fileLocks.get(file) ?? Promise.resolve();
  const run = before.then(task, task);
  const settled = run.catch(() => undefined);
  fileLocks.set(file, settled);
  void settled.then(() => {
    if (fileLocks.get(file) === settled) fileLocks.delete(file);
  });
  return run;
}

export type DesignCanvasFileRewriteFailure =
  | "unavailable"
  | "missing"
  | "not-found"
  | "ambiguous"
  | "unchanged"
  | "too-long"
  | "changed"
  | "words";

export type DesignCanvasEditTextResult =
  | { ok: true }
  | { ok: false; reason: DesignCanvasFileRewriteFailure };

/**
 * `designCanvas:bakeTweaks` reply: `kept` names the targets whose words couldn't be placed in the page,
 * and `undoId` names this Make default, so its Undo can't undo a later one.
 */
export type DesignCanvasBakeTweaksResult =
  | {
      ok: true;
      written: Record<string, string>;
      previous: Record<string, string>;
      kept: string[];
      undoId: string;
    }
  | { ok: false; reason: DesignCanvasFileRewriteFailure };

/** What the hidden export window draws: a page at its width, as a picture or a PDF. */
export type DesignFrameRenderRequest = {
  url: string;
  width: number;
  format: "png" | "pdf";
  paper?: DesignPaper;
  printMode?: DesignPrintMode;
};

/** How the save dialog is shown for an export. */
export type DesignCanvasSaveOptions = {
  defaultPath: string;
  filters: Array<{ name: string; extensions: string[] }>;
};

const EXPORT_FILTERS: Readonly<Record<"png" | "pdf", { name: string; extensions: string[] }>> = {
  png: { name: "PNG image", extensions: ["png"] },
  pdf: { name: "PDF", extensions: ["pdf"] },
};

/** A frame snapshot's longest side, in pixels. */
export const DESIGN_CAPTURE_MAX_SIDE = 1024;
/** Copy as image's longest side, in device pixels; a 6K or 8K screen's copy is shrunk to it (S194). */
export const DESIGN_COPY_IMAGE_MAX_SIDE = 8192;

const UNAVAILABLE = "Design mode is not available.";

/** A frame id as the page-file requests take it. */
const isRequestFrameId = (value: unknown): value is string =>
  typeof value === "string" && value.length > 0 && value.length <= 128;
/** The most characters of a workspace-relative file name an Adopt request may carry in `expect`. */
const ADOPT_EXPECT_FILE_CHARS = 4096;
const isExpectFile = (value: unknown): value is string =>
  typeof value === "string" && value.length > 0 && value.length <= ADOPT_EXPECT_FILE_CHARS;

/** `designCanvas:appAdoptPlan`'s `{frameId}` (S344); anything else throws, as `saveOptions` does. */
function parseAdoptPlanRequest(value: unknown): { frameId: string } {
  if (!isPlainObject(value) || !isRequestFrameId(value.frameId))
    throw new Error("Invalid Adopt request.");
  return { frameId: value.frameId };
}

/**
 * `designCanvas:appAdopt`'s request (S344), checked before anything is read:
 * a frame id, the workspace the renderer's canvas is on, and the plan's files
 * as the person saw them, which main only compares, in order. Anything else
 * throws, as `saveOptions` does.
 */
function parseAdoptRequest(value: unknown): {
  frameId: string;
  workspaceId: string;
  expect: { original: string; trashed: string[] };
} {
  if (!isPlainObject(value)) throw new Error("Invalid Adopt request.");
  const { frameId, workspaceId, expect } = value;
  if (
    !isRequestFrameId(frameId) ||
    !isWorkspaceArtifactWorkspaceId(workspaceId) ||
    !isPlainObject(expect)
  )
    throw new Error("Invalid Adopt request.");
  const { original, trashed } = expect;
  if (
    !isExpectFile(original) ||
    !Array.isArray(trashed) ||
    trashed.length < 1 ||
    trashed.length > ADOPT_LIMITS.directions ||
    !trashed.every(isExpectFile)
  ) {
    throw new Error("Invalid Adopt request.");
  }
  return { frameId, workspaceId, expect: { original, trashed: [...trashed] } };
}

const sameList = (a: readonly string[], b: readonly string[]): boolean =>
  a.length === b.length && a.every((entry, index) => entry === b[index]);

function isKeyList(
  value: unknown,
  isKey: (entry: string) => boolean,
): value is string[] | undefined {
  return (
    value === undefined ||
    (Array.isArray(value) &&
      value.length <= DESIGN_CANVAS_LIMITS.frames &&
      value.every((entry) => typeof entry === "string" && isKey(entry)))
  );
}

/**
 * A save's options: the app routes it says the person's undo took off, the app
 * routes their redo took off (5c, S330), and the workspace whose canvas the
 * renderer is saving. Anything malformed is refused.
 */
function saveOptions(options: unknown): {
  undoneRoutes: string[];
  redoneRoutes: string[];
  undoneCards: string[];
  workspaceId: string;
} {
  // The workspace is required: without it a stale canvas from a workspace the
  // chat has left could replace the new one whenever their revisions match.
  if (typeof options !== "object" || options === null || Array.isArray(options))
    throw new Error("Invalid canvas save options.");
  const { undoneRoutes, redoneRoutes, undoneCards, workspaceId } = options as {
    undoneRoutes?: unknown;
    redoneRoutes?: unknown;
    undoneCards?: unknown;
    workspaceId?: unknown;
  };
  if (
    !isKeyList(undoneRoutes, isAppRouteKey) ||
    !isKeyList(redoneRoutes, isAppRouteKey) ||
    !isKeyList(undoneCards, isComponentCardKey)
  ) {
    throw new Error("Invalid canvas save options.");
  }
  if (!isWorkspaceArtifactWorkspaceId(workspaceId)) {
    throw new Error("Invalid canvas save options.");
  }
  return {
    undoneRoutes: undoneRoutes ?? [],
    redoneRoutes: redoneRoutes ?? [],
    undoneCards: undoneCards ?? [],
    workspaceId,
  };
}

/** The workspace whose canvas a chat works on. */
/** A `designCanvas:view` report, checked; anything malformed is refused. */
function parseViewReport(
  value: unknown,
): "unmounted" | { workspaceId: string; view: DesignChatView; focusId: number; visible: boolean } {
  if (typeof value !== "object" || value === null || Array.isArray(value))
    throw new Error("Invalid canvas view.");
  const raw = value as Record<string, unknown>;
  if (raw.mounted === false && Object.keys(raw).length === 1) return "unmounted";
  const { workspaceId, focusId } = raw;
  if (!isWorkspaceArtifactWorkspaceId(workspaceId)) throw new Error("Invalid canvas view.");
  if (typeof focusId !== "number" || !Number.isSafeInteger(focusId) || focusId < 0)
    throw new Error("Invalid canvas view.");
  const view = parseDesignChatView(raw.view);
  if (!view) throw new Error("Invalid canvas view.");
  // A report without `visible` (an older renderer) is a hidden canvas, so it never keeps a live app running.
  if (raw.visible !== undefined && typeof raw.visible !== "boolean")
    throw new Error("Invalid canvas view.");
  return { workspaceId, view, focusId, visible: raw.visible === true };
}

export function designCanvasWorkspaceOf(chat: Pick<DesignCanvasChat, "workspaceId">): string {
  return persistedChatWorkspaceId(chat.workspaceId);
}

/** What design_point_used counts (S127). */
export const DESIGN_POINT_ACTIONS = ["inspect", "ask", "comment"] as const;
export type DesignPointAction = (typeof DESIGN_POINT_ACTIONS)[number];

export function registerDesignCanvasHandlers<Event>(deps: {
  enabled: () => boolean;
  handle(channel: string, handler: (event: Event, ...args: unknown[]) => unknown): void;
  store: Pick<DesignChatCanvases, "get" | "save" | "update"> &
    Partial<Pick<DesignChatCanvases, "consumeV2BackupNotice">>;
  broadcast(update: DesignCanvasUpdated): void;
  getChat(chatId: string): Promise<DesignCanvasChat | null>;
  grants: Pick<DesignGrantRegistry, "issue" | "revokeChat">;
  /** Each chat's view of its canvas, as the renderer reports it. */
  views: Pick<
    DesignCanvasViews,
    | "report"
    | "unmount"
    | "kept"
    | "unmountAll"
    | "get"
    | "viewports"
    | "showPage"
    | "windowChanged"
  >;
  /**
   * Calls `reset` whenever the window that sent `event` reloads, crashes or is
   * destroyed, since every canvas in it is then gone. One callback per `key`
   * per window: registering a key again replaces its callback (5b, S238), so
   * the view reports, which register on every pan, never pile up.
   */
  whenSenderResets?(event: Event, key: string, reset: () => void): void;
  /** The window behind `event` (its `sender`), to know which chats a reset clears; null when unknown. */
  senderOf?(event: Event): object | null;
  /** Main-process tracker of workspaces whose canvas save was refused in an active window. */
  refusedWorkspaces?: Pick<
    DesignRefusedWorkspaces,
    "mark" | "clear" | "clearSender" | "isMoveCommitting" | "waitForMoveCommit"
  >;
  /**
   * 5b (S238): the DESIGN.md watcher, gated by `appFrames.enabled` (unless AIDEN_DESIGN_LIVE=0).
   * Left out, `designCanvas:stylesWatch` answers unavailable.
   */
  stylesWatch?: Pick<DesignMdWatcher, "set" | "clearChat">;
  /**
   * Whether the sender's window is shown (not minimized or hidden), for 2b's
   * presence; `changed` runs whenever that may have changed.
   */
  senderWindowShown?(event: Event, changed: () => void): () => boolean;
  /** Sends `designCanvas:focus` to the window that sent `event`, if it is still there. */
  sendFocus?(
    event: Event,
    request: { chatId: string; pageId: string; frameIds: string[]; focusId: number; own?: true },
  ): void;
  /** The chat's workspace folder, or null when the chat has no folder to frame. */
  workspaceRoot(chat: DesignCanvasChat): Promise<string | null>;
  /** The window that sent `event`, or null when it has none (or it is gone). */
  windowFor(event: Event): DesignCanvasCaptureWindow | null;
  /**
   * Writes a captured picture to the system clipboard (Copy as image, 4c).
   * Left out, `designCanvas:copyImage` answers unavailable.
   */
  writeClipboardImage?(image: DesignCanvasCaptureImage): void;
  watcher: Pick<DesignFileWatcher, "set" | "clear" | "ownWrite">;
  /** Shows the open dialog over the asking window; the chosen absolute path, or null. */
  pickFile(event: Event, options: DesignCanvasPickOptions): Promise<string | null>;
  /** Shows the save dialog over the asking window; the chosen absolute path, or null. */
  saveFile(event: Event, options: DesignCanvasSaveOptions): Promise<string | null>;
  /** Draws a page in a hidden window and returns the PNG or PDF bytes. */
  renderFrame(request: DesignFrameRenderRequest): Promise<Uint8Array>;
  /** An artifact's preview address, or undefined when it is gone. */
  artifactPreview(
    chatId: string,
    mediaId: string,
    theme?: unknown,
  ): Promise<{ src: string } | undefined>;
  /** Saves an artifact as a standalone HTML file through its own save dialog. */
  exportArtifactSource(
    event: Event,
    chatId: string,
    mediaId: string,
  ): Promise<{ saved: boolean; canceled: boolean }>;
  /** An artifact's own HTML, or undefined when it is gone. */
  artifactHtml(chatId: string, mediaId: string): Promise<string | undefined>;
  /** An artifact's title, or undefined when this chat has no such artifact. */
  artifactTitle(chatId: string, mediaId: string): Promise<string | undefined>;
  /** New frame ids; tests pin them. */
  newId?: () => string;
  /**
   * DESIGN.md reads for `designCanvas:designSystem`, gated by `enabled`
   * (unless AIDEN_DESIGN_LIVE=0). Left out, the channel answers `unavailable`.
   */
  designMd?: {
    enabled(): boolean;
    reader: Pick<DesignMdReader, "read">;
    appRoots: DesignAppRoots;
  };
  /**
   * Live app frames (design mode v2 Phase 3a, D2, D16), unless AIDEN_DESIGN_LIVE=0.
   * Left out, or off, `designCanvas:appFrameMount` answers `live-off`.
   */
  appFrames?: {
    enabled(): boolean;
    /** The frame registry, or null before the design subscribers are installed. */
    registry(): Pick<AppFrameRegistry, "expectPlacement"> | null;
    /**
     * Resolves once no service-worker clear of `origin` is queued or running
     * (S76): a frame is told its origin only after, so its page never loads
     * mid-clear. Left out, there's nothing to wait for.
     */
    clearSettled?(origin: string): Promise<void>;
    /** Draws a live app frame on the default session (app-export.ts); left out, Download answers unavailable. */
    renderApp?(request: DesignAppRenderRequest): Promise<Uint8Array>;
    apps: {
      snapshot(workspaceId: string): Promise<DesignAppsSnapshot>;
      /** 2b/2c's exact-address lookup; undefined while a holder is lost. */
      appForOrigin(origin: string): { workspaceId: string; appRoot: string } | undefined;
      /** 3b (S81): an app root's routes, for Add ▸ Page from app…. Left out, the picker is unavailable. */
      routes?(workspaceId: string, appRoot?: string): Promise<DesignAppRoutesResult>;
    };
    /** 6a (S408, M5): kind-strict component board servers, distinct from app servers. */
    boards?: {
      snapshot(workspaceId: string): Promise<DesignBoardSnapshot>;
      boardForOrigin(
        origin: string,
      ): { workspaceId: string; appRoot: string; server: "board" } | undefined;
    };
    /** 6c (S443, S444): sequential offscreen component snapshot queue. */
    componentSnapshots?: Pick<ComponentSnapshotQueue, "enqueue" | "cancelFrames" | "cancelSender">;
    /** 6c (B1): authoritative effective Aiden appearance scheme ("light" | "dark"). */
    effectiveAppScheme?(): Promise<"light" | "dark">;
    /** 6a: confined static `*.canvas.{tsx,jsx}` discovery. */
    discoverComponents?(workspaceRoot: string, appRoot?: string): Promise<DesignComponentDiscovery>;
    /** 3b (S88, call site 4): each app frame the person's Add placed. */
    onAppFrameAdded?(viewportWidth: number): void;
    /** 4a (S127): the person used Inspect, added a chip, or saved a comment from the inspector. */
    onPointUsed?(action: DesignPointAction): void;
    /** 5a (S227): a consistency check the person started completed; the off-scale groups plus drifts, bucketed. */
    onDriftChecked?(countBucket: (typeof COUNT_BUCKETS)[number]): void;
    /** 4b (S162): live app frames' errors for canvas_read. Left out, `designCanvas:appFrameError` answers unavailable. */
    errors?: Pick<DesignAppFrameErrors, "report" | "runOf"> &
      Partial<Pick<DesignAppFrameErrors, "boardRunOf">>;
    /** 3c (S96): moves a file to the Trash. Left out, Duplicate page as variant and Move page file to Trash are unavailable. */
    trash?(absolute: string): Promise<void>;
    /** 3c (S97): sends a page-file outcome on `designCanvas:pageFile`. */
    broadcastPageFile?(outcome: PageFileOutcome): void;
    /** 5c (S252): an Adopt the person confirmed finished: its code change, Trash moves and canvas change. */
    onDirectionAdopted?(): void;
  };
  /**
   * 3c (S99): the chat's workspace folder and its permission, for the page-file
   * actions. Left out, they are unavailable.
   */
  workspaceAccess?(
    chat: DesignCanvasChat,
  ): Promise<{ root: string; permission: WorkspacePermission | "read-only" } | null>;
  /**
   * 3c/5c: tracks background page-file ledger reconciliation (undo/redo of
   * variant copies, Trash moves, and Adopt) across shutdown so quit drains
   * in-flight file/view work before flushing.
   */
  trackBackgroundWork?<T>(work: () => Promise<T>): Promise<T>;
  /** 3c: parts of the page-file writes a test replaces (a case-insensitive volume). */
  pageFs?: Partial<PageFileFs>;
  /** 5c, tests only: `rewriteConfinedFile`'s race hooks and write wrapper, for Adopt and the ledger's undo and redo. */
  pageRewrite?: { race?: RewriteRace; handleWrite?(real: PositionalWrite): PositionalWrite };
}): void {
  if (!deps.enabled()) return;

  // Only an attended desktop chat has a canvas: Bot and routine chats never
  // enter design mode, so they never get a canvas file either.
  const attended = (chat: DesignCanvasChat): boolean => !chat.botId && !chat.owner;
  /**
   * Each frame's last Make default, by chat and frame, for its Undo: the file
   * before, and a hash of what was written to tell whether it changed since.
   * Only the most recent few are kept; an older Undo finds nothing to put back.
   */
  const tweakDefaultsUndo = new Map<string, { id: string; before: string; after: string }>();
  const TWEAK_UNDO_LIMIT = 16;
  const digest = (text: string) => createHash("sha256").update(text).digest("hex");

  // Reading and saving do not require design mode to still be on: turning it
  // off unmounts the canvas, and the edit that unmount flushes may land after
  // the flag has cleared. Framing workspace files (`canFrame`) does require it.
  const requireChat = async (chatId: unknown): Promise<DesignCanvasChat> => {
    if (!deps.enabled()) throw new Error(UNAVAILABLE);
    assertDesignCanvasChatId(chatId);
    const chat = await deps.getChat(chatId);
    if (!chat) throw new Error("This chat is no longer available.");
    if (!attended(chat)) throw new Error(UNAVAILABLE);
    return chat;
  };

  // ── 3c (S95–S97, S99): the person's page-file actions ──

  /** A workspace permission that lets the person's actions write files. */
  const writable = (permission: WorkspacePermission | "read-only"): boolean =>
    permission !== "none" && permission !== "read-only";

  /**
   * The chat's workspace folder as its real path, when it may still be written:
   * `read-only` for a permission that can't, null when there's no folder.
   */
  const writableWorkspace = async (
    chat: DesignCanvasChat,
  ): Promise<{ real: string } | "read-only" | null> => {
    const access = await deps.workspaceAccess?.(chat);
    if (!access) return null;
    if (!writable(access.permission)) return "read-only";
    try {
      return { real: await realpath(access.root) };
    } catch {
      return null;
    }
  };

  /**
   * The ledger, when this build can trash files. Its gate is the person's own:
   * an attended chat in design mode, in the same workspace, whose folder is
   * still that real path and still writable.
   */
  const pageTrash = deps.appFrames?.trash;
  /** 5c (S334): every file of an adopt at once, sorted and de-duplicated; nothing inside takes them again. */
  const lockAll = <T>(absolutes: readonly string[], task: () => Promise<T>): Promise<T> =>
    lockAllWith(withFileLock, absolutes, task);
  /** 5c (S333, S340): the in-place rewrite and the `wx` write-back, shared by Adopt and the ledger's undo and redo. */
  const pageIo = {
    rewrite: (workspaceRoot: string, file: string) =>
      rewriteConfinedFile(workspaceRoot, file, DESIGN_SOURCE_MAX_BYTES, {
        ...(deps.pageFs ? { fs: deps.pageFs } : {}),
        ...deps.pageRewrite,
      }),
    write: (workspaceRoot: string, file: string, bytes: Buffer, mode: number, create: boolean) =>
      writeConfinedFile(workspaceRoot, file, bytes, mode, {
        create,
        ...(deps.pageFs ? { fs: deps.pageFs } : {}),
      }),
  };
  const pageLedger = pageTrash
    ? new PageFileLedger({
        lock: (absolute, task) => withFileLock(absolute, task),
        lockAll: (absolutes, task) => lockAll(absolutes, task),
        canAct: async (chatId, workspaceId, workspaceRoot) => {
          if (!deps.appFrames?.enabled()) return false;
          const chat = await deps.getChat(chatId);
          if (!canFrame(chat) || designCanvasWorkspaceOf(chat) !== workspaceId) return false;
          const folder = await writableWorkspace(chat);
          return typeof folder === "object" && folder !== null && folder.real === workspaceRoot;
        },
        target: (workspaceRoot, file) =>
          confinedTarget(workspaceRoot, file, {
            create: false,
            ...(deps.pageFs ? { fs: deps.pageFs } : {}),
          }),
        read: (absolute) => readRegularFileBytes(absolute, DESIGN_SOURCE_MAX_BYTES),
        readSingle: (absolute) =>
          readRegularFileBytes(absolute, DESIGN_SOURCE_MAX_BYTES, { singleLink: true }),
        rewrite: pageIo.rewrite,
        checkAbsent: (workspaceRoot, file) =>
          checkAbsent(workspaceRoot, file, deps.pageFs ? { fs: deps.pageFs } : {}),
        trash: (absolute) => pageTrash(absolute),
        write: pageIo.write,
        removeEmptyFolder: async (dir) => {
          await (deps.pageFs?.rmdir ?? rmdir)(dir);
        },
        notify: (outcome) => {
          try {
            deps.appFrames?.broadcastPageFile?.(outcome);
          } catch {
            // A lost notice never changes what was done.
          }
        },
      })
    : undefined;

  deps.handle("designCanvas:get", async (_event, chatId) => {
    const chat = await requireChat(chatId);
    return (await deps.store.get(chat.id, { workspaceId: designCanvasWorkspaceOf(chat) })).doc;
  });

  // The canvas's view as the person moves around it: the workspace it shows,
  // the page on screen, where it looks and how big it is, with the highest
  // Aiden page change it has seen (`focusId`). `{mounted: false}` says the
  // canvas unmounted; that needs only a well-formed chat id, so an unmount
  // after the chat is deleted still lands. A report naming a workspace the
  // chat has left is dropped: it comes from a canvas about to remount.
  // A chat's reports are handled in the order they were sent, so the unmount
  // that follows a last report is never overtaken by it (which would leave the
  // canvas counted as open).
  const viewQueues = new Map<string, Promise<void>>();
  const inViewOrder = (chatId: string, run: () => Promise<void>): Promise<void> => {
    const next = (viewQueues.get(chatId) ?? Promise.resolve()).then(run, run);
    const tail = next.catch(() => undefined);
    viewQueues.set(chatId, tail);
    void tail.then(() => {
      if (viewQueues.get(chatId) === tail) viewQueues.delete(chatId);
    });
    return next;
  };
  deps.handle("designCanvas:view", async (event, chatId, report) => {
    if (!deps.enabled()) throw new Error(UNAVAILABLE);
    assertDesignCanvasChatId(chatId);
    const parsed = parseViewReport(report);
    if (parsed === "unmounted") {
      return inViewOrder(chatId, async () => deps.views.unmount(chatId));
    }
    return inViewOrder(chatId, async () => {
      const chat = await requireChat(chatId);
      deps.whenSenderResets?.(event, "views", () => deps.views.unmountAll());
      if (parsed.workspaceId !== designCanvasWorkspaceOf(chat)) return;
      const windowShown = deps.senderWindowShown?.(event, () => deps.views.windowChanged());
      await deps.views.report(
        chat.id,
        parsed.workspaceId,
        parsed.view,
        parsed.focusId,
        parsed.visible,
        windowShown,
      );
    });
  });

  // The view main kept for the chat, for a canvas that is mounting: its page,
  // where it last looked there, and the latest Aiden page change. Null when
  // main has none, and the canvas opens the first page.
  deps.handle("designCanvas:view:get", async (_event, chatId) => {
    const chat = await requireChat(chatId);
    return (await deps.views.kept(chat.id, designCanvasWorkspaceOf(chat))) ?? null;
  });

  const defaultRefusalSender = {};
  const refusalSenderEpochs = new WeakMap<object, number>();
  const refusalSenderOf = (event: Event): object =>
    deps.senderOf?.(event) ??
    (event && typeof event === "object" ? (event as object) : defaultRefusalSender);
  const trackRefusalSender = (event: Event, sender: object): (() => boolean) => {
    const isDestroyed = () => {
      const maybe = sender as { isDestroyed?: () => boolean };
      return typeof maybe.isDestroyed === "function" && maybe.isDestroyed();
    };
    if (isDestroyed()) return () => false;
    const epoch = refusalSenderEpochs.get(sender) ?? 0;
    deps.whenSenderResets?.(event, "refused-workspaces", () => {
      refusalSenderEpochs.set(sender, (refusalSenderEpochs.get(sender) ?? 0) + 1);
      deps.refusedWorkspaces?.clearSender(sender);
    });
    return () => !isDestroyed() && (refusalSenderEpochs.get(sender) ?? 0) === epoch;
  };

  deps.handle("designCanvas:save", async (event, chatId, doc, baseRevision, options) => {
    if (
      typeof baseRevision !== "number" ||
      !Number.isSafeInteger(baseRevision) ||
      baseRevision < 0
    ) {
      throw new Error("Invalid canvas revision.");
    }
    const sender = refusalSenderOf(event);
    // Register reset cleanup and capture the document epoch BEFORE any await so a reload,
    // crash, or destruction while `save` is in flight can never leave a stale refusal mark.
    const senderStillCurrent = trackRefusalSender(event, sender);
    const { undoneRoutes, redoneRoutes, undoneCards, workspaceId: expected } = saveOptions(options);
    const chat = await requireChat(chatId);
    // One workspace for the whole save: the one this chat is in now.
    const workspaceId = designCanvasWorkspaceOf(chat);
    // The canvas the renderer is saving belongs to a workspace the chat has
    // since left: nothing is written, and the renderer drops those edits and
    // opens the canvas of the workspace the chat is in now.
    if (expected !== workspaceId) {
      if (expected) deps.refusedWorkspaces?.clear(sender, expected);
      return { ok: false, reason: "moved", workspaceId } satisfies DesignCanvasSaveResult;
    }
    const { result } = await deps.store.save(chat.id, doc as DesignCanvas, baseRevision, {
      undoneRoutes,
      undoneCards,
      workspaceId,
      // 3c (S97): the page-file ledger reads each committed save on its own queue; the reply never waits for it.
      // 5c (S330): with the app routes the person's redo took off, so an Adopt record can tell its redo from a hand removal.
      ...(pageLedger
        ? {
            onCommitted: (committed: DesignCanvas) => {
              const run = () =>
                pageLedger.reconcile(workspaceId, chat.id, committed, undoneRoutes, redoneRoutes);
              void (deps.trackBackgroundWork ? deps.trackBackgroundWork(run) : run());
            },
          }
        : {}),
    });
    if (result.ok) {
      deps.refusedWorkspaces?.clear(sender, workspaceId);
      deps.broadcast({ workspaceId, chatId: chat.id, revision: result.revision });
    } else if (result.reason === "invalid" && deps.refusedWorkspaces) {
      // Linearize against any concurrent chat move committing out of `workspaceId`:
      // wait for the move commit barrier, re-read the chat's authoritative workspace,
      // and only mark `workspaceId` if the chat stayed there and this sender is still current.
      while (true) {
        if (deps.refusedWorkspaces.isMoveCommitting(workspaceId)) {
          await deps.refusedWorkspaces.waitForMoveCommit(workspaceId);
        }
        const liveChat = await deps.getChat(chat.id);
        if (!liveChat) return result;
        const liveWorkspaceId = designCanvasWorkspaceOf(liveChat);
        if (liveWorkspaceId !== workspaceId) {
          deps.refusedWorkspaces.clear(sender, workspaceId);
          return {
            ok: false,
            reason: "moved",
            workspaceId: liveWorkspaceId,
          } satisfies DesignCanvasSaveResult;
        }
        if (deps.refusedWorkspaces.isMoveCommitting(workspaceId)) continue;
        if (senderStillCurrent()) {
          deps.refusedWorkspaces.mark(sender, workspaceId);
        }
        break;
      }
    }
    return result;
  });

  // Releases this window's refused-canvas workspace lock once the person discards or resolves it.
  deps.handle("designCanvas:clearRefused", (event, workspaceId) => {
    if (typeof workspaceId !== "string" || workspaceId.length === 0 || workspaceId.length > 200) {
      throw new Error("Invalid workspace.");
    }
    deps.refusedWorkspaces?.clear(refusalSenderOf(event), workspaceId);
  });

  // The person's Send to canvas on a visual in the chat: puts that visual on
  // the chat's page as a frame of their own, beside the frames in view, the
  // way Add would. It needs no design mode (the renderer turns it on after),
  // only an attended chat that still holds the visual and HTML that still
  // passes the visual checks. `options.viewSize` is the canvas's size on
  // screen, when the renderer knows it; a size that does not parse is ignored.
  const UNCHANGED = Symbol("unchanged");
  deps.handle(
    "designCanvas:placeArtifact",
    async (event, chatId, mediaId, options): Promise<DesignCanvasPlaceArtifactResult> => {
      const chat = await requireChat(chatId);
      if (!isHtmlArtifactMediaId(mediaId)) throw new Error("Invalid visual.");
      const viewSize =
        typeof options === "object" && options !== null && "viewSize" in options
          ? parseDesignViewState({
              selection: [],
              viewSize: (options as { viewSize: unknown }).viewSize,
            })?.viewSize
          : undefined;
      const [title, html] = await Promise.all([
        deps.artifactTitle(chat.id, mediaId),
        deps.artifactHtml(chat.id, mediaId),
      ]);
      if (title === undefined || html === undefined) return { error: "missing" };
      try {
        validateGenerativeUiHtml(html);
      } catch {
        return { error: "unsafe" };
      }
      const frameTitle = title.trim().slice(0, DESIGN_CANVAS_LIMITS.titleChars) || "Visual";
      let outcome: DesignCanvasPlaceArtifactResult = { error: "full" };
      const workspaceId = designCanvasWorkspaceOf(chat);
      const pages = designTurnPages({
        views: deps.views,
        chatId: chat.id,
        ...(viewSize ? { message: { selection: [], viewSize } } : {}),
      });
      const viewOf = await pages.resolver(workspaceId);
      // A visual already placed on another page: that page is shown instead.
      let elsewhere: { pageId: string; frameId: string } | undefined;
      try {
        const saved = await deps.store.update(
          chat.id,
          (doc) => {
            const view = viewOf(doc);
            const existing = doc.frames.find(
              (frame) =>
                frame.kind === "artifact" &&
                frame.mediaId === mediaId &&
                (frame.chatId ?? chat.id) === chat.id,
            );
            if (existing) {
              const page =
                existing.pageId === view.pageId
                  ? undefined
                  : doc.pages.find((entry) => entry.id === existing.pageId)?.name;
              outcome = { status: "already", frameId: existing.id, ...(page ? { page } : {}) };
              if (page) elsewhere = { pageId: existing.pageId, frameId: existing.id };
              throw UNCHANGED;
            }
            const placed = placeFrame(
              doc,
              {
                kind: "artifact",
                title: frameTitle,
                mediaId,
                chatId: chat.id,
                pageId: view.pageId,
                createdBy: "person",
                ...ARTIFACT_FRAME_BOX,
              },
              canvasView(doc, view),
              deps.newId ?? randomUUID,
            );
            if ("error" in placed) {
              outcome = { error: "full" };
              throw UNCHANGED;
            }
            outcome = { status: "placed", frameId: placed.id };
            return placed.doc;
          },
          { workspaceId },
        );
        // A placed frame is the person's undo step.
        deps.broadcast({
          workspaceId,
          chatId: chat.id,
          revision: saved.doc.revision,
          step: `send-to-canvas:${saved.doc.revision}`,
        });
      } catch (error) {
        if (error !== UNCHANGED) throw error;
      }
      if (elsewhere) {
        // Only this chat's view moves; the shared document is unchanged.
        const focusId = await pages.show(workspaceId, elsewhere.pageId);
        if (focusId !== undefined) {
          deps.sendFocus?.(event, {
            chatId: chat.id,
            pageId: elsewhere.pageId,
            frameIds: [elsewhere.frameId],
            focusId,
          });
        }
      }
      return outcome;
    },
  );

  // A visual on the shared canvas belongs to the chat that made it (a frame
  // from before chats shared canvases, to the chat asking). It is read
  // through that chat, and only while it still exists and shares the asking
  // chat's workspace; otherwise null.
  const artifactOwner = async (
    chat: DesignCanvasChat,
    frame: { chatId?: string },
  ): Promise<string | null> => {
    const ownerId = frame.chatId ?? chat.id;
    if (ownerId === chat.id) return chat.id;
    const owner = await deps.getChat(ownerId);
    // Only an attended chat's visuals: a Bot or routine chat's never show on a canvas.
    return owner &&
      attended(owner) &&
      designCanvasWorkspaceOf(owner) === designCanvasWorkspaceOf(chat)
      ? owner.id
      : null;
  };

  // Only an attended desktop chat in design mode may frame its own workspace
  // folder; Bot and routine chats never get a grant.
  const canFrame = (chat: DesignCanvasChat | null): chat is DesignCanvasChat =>
    chat !== null && chat.designMode === true && attended(chat);

  deps.handle("designCanvas:grant", async (_event, chatId): Promise<DesignCanvasGrantResult> => {
    if (!deps.enabled()) throw new Error(UNAVAILABLE);
    assertDesignCanvasChatId(chatId);
    const chat = await deps.getChat(chatId);
    if (!canFrame(chat)) return { error: "unavailable" };
    const root = await deps.workspaceRoot(chat);
    if (!root) return { error: "unavailable" };
    const grant = deps.grants.issue(chat.id, root);
    // Design mode may have turned off, the chat moved, or its workspace was
    // removed or re-pointed while we awaited.
    const current = await deps.getChat(chat.id);
    if (
      !canFrame(current) ||
      current.workspaceId !== chat.workspaceId ||
      (await deps.workspaceRoot(current)) !== root
    ) {
      deps.grants.revokeChat(chat.id);
      return { error: "unavailable" };
    }
    const stillValid = async (): Promise<boolean> => {
      if (!deps.enabled()) return false;
      const latest = await deps.getChat(chat.id);
      return (
        canFrame(latest) &&
        latest.workspaceId === chat.workspaceId &&
        (await deps.workspaceRoot(latest)) === root
      );
    };
    let delivered = true;
    const v2BackupDir = deps.store.consumeV2BackupNotice
      ? await deps.store
          .consumeV2BackupNotice(async () => {
            delivered = await stillValid();
            return delivered;
          })
          .catch(() => null)
      : null;
    if (!delivered || (v2BackupDir === null && !(await stillValid()))) {
      deps.grants.revokeChat(chat.id);
      return { error: "unavailable" };
    }
    return v2BackupDir ? { grant, v2BackupDir } : { grant };
  });

  // The app's DESIGN.md for a workspace chat, read only (S41, R9). Like
  // designCanvas:get it doesn't need design mode on; it never writes, and it
  // reads with report: false, so it sends no event.
  // Main decides the origin an app frame shows (D2, D16): the renderer names
  // the frame and a fresh token, never a URL. A running app in the chat's own
  // workspace, tied to its origin by 2b/2c's exact address check, gets a
  // one-use placement record the registry admits on the first navigation.
  deps.handle(
    DESIGN_APP_FRAME_MOUNT_CHANNEL,
    async (_event, chatId, request): Promise<DesignAppFrameMountResult> => {
      const live = deps.appFrames;
      if (!live || !live.enabled()) return { error: "live-off" };
      const chat = await requireChat(chatId);
      // Like a workspace file's grant, a live app needs design mode on (D2).
      if (!canFrame(chat)) return { error: "unavailable" };
      if (typeof request !== "object" || request === null) return { error: "unavailable" };
      const { frameId, mountToken } = request as { frameId?: unknown; mountToken?: unknown };
      if (typeof frameId !== "string" || typeof mountToken !== "string")
        return { error: "unavailable" };
      try {
        appFrameName(frameId, mountToken);
      } catch {
        return { error: "unavailable" };
      }
      const workspaceId = designCanvasWorkspaceOf(chat);
      const { doc } = await deps.store.get(chat.id, { workspaceId });
      const frame = doc.frames.find((entry) => entry.id === frameId);
      if (!frame || typeof frame.appRoot !== "string") return { error: "unavailable" };
      // 6a (S408, M5): kind-strict mount — app frames use runningAppOrigin only; component frames use runningBoardOrigin + cardPath only.
      let origin: string | null = null;
      let cardPath: string | undefined;
      if (frame.kind === "app") {
        origin = await runningAppOrigin(live, workspaceId, frame.appRoot);
      } else if (
        frame.kind === "component" &&
        typeof frame.componentFile === "string" &&
        typeof frame.exportName === "string"
      ) {
        origin = await runningBoardOrigin(live, workspaceId, frame.appRoot);
        if (origin) cardPath = componentCardPath(frame.componentFile, frame.exportName);
      } else {
        return { error: "unavailable" };
      }
      if (!origin) return { error: "app-not-running" };
      // A page that loaded while its origin's workers were being cleared could lose its own (S76).
      await live.clearSettled?.(origin).catch(() => undefined);
      // Design mode may have turned off, or the chat moved, while we awaited.
      const current = await deps.getChat(chat.id);
      if (!canFrame(current) || designCanvasWorkspaceOf(current) !== workspaceId)
        return { error: "unavailable" };
      const registry = live.registry();
      if (!registry) return { error: "unavailable" };
      if (registry.expectPlacement({ frameId, mountToken, expectedOrigin: origin }) !== "ok")
        return { error: "too-many-frames" };
      return cardPath ? { origin, cardPath } : { origin };
    },
  );

  // ── 3b (S87): Add ▸ Page from app… ──

  /** The workspace's app roots for the picker: candidates, then started or attached apps, then canvas.json's choices. */
  const pickerApps = (snapshot: DesignAppsSnapshot): { appRoot: string; label: string }[] =>
    designPickerApps(snapshot);

  /** A live-flag, design-mode, attended chat and its workspace, or null. A Bot or routine chat is refused outright. */
  const liveChat = async (
    chatId: unknown,
  ): Promise<{
    chat: DesignCanvasChat;
    workspaceId: string;
    live: NonNullable<typeof deps.appFrames>;
  } | null> => {
    const live = deps.appFrames;
    if (!live || !live.enabled()) return null;
    const chat = await requireChat(chatId);
    if (!canFrame(chat)) return null;
    return { chat, workspaceId: designCanvasWorkspaceOf(chat), live };
  };

  /** `liveChat`, for Add ▸ Page from app…, which also needs route discovery. */
  const pickerChat = async (chatId: unknown) =>
    deps.appFrames?.apps.routes ? liveChat(chatId) : null;

  /** Whether the chat is still framing in `workspaceId`: design mode on and not moved while main awaited. */
  const stillFraming = async (chatId: string, workspaceId: string): Promise<boolean> => {
    const current = await deps.getChat(chatId);
    return canFrame(current) && designCanvasWorkspaceOf(current) === workspaceId;
  };

  deps.handle(
    "designCanvas:appRoutes",
    async (_event, chatId, request): Promise<DesignCanvasAppRoutesResult> => {
      if (!deps.enabled()) throw new Error(UNAVAILABLE);
      const asked = await pickerChat(chatId);
      if (!asked) return { error: "unavailable" };
      const appRoot =
        typeof request === "object" && request !== null
          ? (request as { appRoot?: unknown }).appRoot
          : undefined;
      if (appRoot !== undefined && (typeof appRoot !== "string" || !isAppRoot(appRoot)))
        return { error: "no-app" };
      const snapshot = await asked.live.apps.snapshot(asked.workspaceId);
      if (snapshot.target === "unavailable") return { error: "unavailable" };
      if (!(await stillFraming(asked.chat.id, asked.workspaceId))) return { error: "unavailable" };
      const apps = pickerApps(snapshot);
      const root = appRoot ?? apps[0]?.appRoot;
      if (root === undefined || !apps.some((app) => app.appRoot === root))
        return { error: "no-app" };
      const list = await asked.live.apps.routes!(asked.workspaceId, root);
      if ("error" in list)
        return list.error === "unavailable" ? { error: "unavailable" } : { error: "no-app" };
      if (!(await stillFraming(asked.chat.id, asked.workspaceId))) return { error: "unavailable" };
      return { apps, appRoot: root, list };
    },
  );

  deps.handle(
    "designCanvas:placeAppRoute",
    async (event, chatId, request): Promise<DesignCanvasPlaceAppRouteResult> => {
      if (!deps.enabled()) throw new Error(UNAVAILABLE);
      const asked = await pickerChat(chatId);
      if (!asked) return { error: "unavailable" };
      if (typeof request !== "object" || request === null || Array.isArray(request))
        return { error: "bad-route" };
      const {
        appRoot,
        route,
        pageId,
        viewSize: rawSize,
      } = request as { appRoot?: unknown; route?: unknown; pageId?: unknown; viewSize?: unknown };
      if (typeof appRoot !== "string" || !isAppRoot(appRoot)) return { error: "unknown-root" };
      if (typeof route !== "string" || !isConcreteRoute(route)) return { error: "bad-route" };
      const { chat, workspaceId, live } = asked;
      const snapshot = await live.apps.snapshot(workspaceId);
      if (snapshot.target === "unavailable") return { error: "unavailable" };
      if (!(await stillFraming(chat.id, workspaceId))) return { error: "unavailable" };
      if (!pickerApps(snapshot).some((app) => app.appRoot === appRoot))
        return { error: "unknown-root" };
      const viewSize =
        rawSize === undefined
          ? undefined
          : parseDesignViewState({ selection: [], viewSize: rawSize })?.viewSize;
      const pages = designTurnPages({
        views: deps.views,
        chatId: chat.id,
        message: {
          selection: [],
          ...(typeof pageId === "string" && pageId.length > 0 && pageId.length <= 128
            ? { pageId }
            : {}),
          ...(viewSize ? { viewSize } : {}),
        },
      });
      const viewOf = await pages.resolver(workspaceId);
      const viewport = { ...APP_DEFAULT_VIEWPORT };
      const scale = fitAppScale(viewport, 0.5, DESIGN_CANVAS_LIMITS.maxSize);
      let outcome: DesignCanvasPlaceAppRouteResult = { error: "full" };
      try {
        const saved = await deps.store.update(
          chat.id,
          (doc) => {
            const view = viewOf(doc);
            const existing = doc.frames.find(
              (frame) =>
                frame.kind === "app" &&
                frame.pageId === view.pageId &&
                (frame.appRoot ?? ".") === appRoot &&
                (frame.route ?? "/") === route,
            );
            if (existing) {
              outcome = { already: existing.id, pageId: view.pageId };
              throw UNCHANGED;
            }
            const placed = placeFrame(
              doc,
              {
                kind: "app",
                title: route.slice(0, DESIGN_CANVAS_LIMITS.titleChars),
                appRoot,
                route,
                viewport,
                scale,
                pageId: view.pageId,
                createdBy: "person",
                ...appFrameBox(viewport, scale),
              },
              canvasView(doc, view),
              deps.newId ?? randomUUID,
            );
            if ("error" in placed) {
              outcome = { error: "full" };
              throw UNCHANGED;
            }
            outcome = { placed: placed.id, pageId: view.pageId };
            return placed.doc;
          },
          {
            workspaceId,
            // Leaving design mode, deleting the chat or moving it while this waited writes nothing.
            beforeWrite: async () => {
              if (!(await stillFraming(chat.id, workspaceId))) {
                outcome = { error: "unavailable" };
                throw UNCHANGED;
              }
            },
          },
        );
        // The person's own undo step.
        deps.broadcast({
          workspaceId,
          chatId: chat.id,
          revision: saved.doc.revision,
          step: `add-app-route:${saved.doc.revision}`,
        });
      } catch (error) {
        if (error !== UNCHANGED) throw error;
      }
      const result = outcome as DesignCanvasPlaceAppRouteResult;
      if (
        ("placed" in result || "already" in result) &&
        (await stillFraming(chat.id, workspaceId))
      ) {
        const frameId = "placed" in result ? result.placed : result.already;
        // Unlike a visual, the frame is focused on its own page too, so the person sees what Add did.
        // The view is kept only while the chat still frames this workspace, checked again after the show's own load.
        const focusId = await pages.show(workspaceId, result.pageId, () =>
          stillFraming(chat.id, workspaceId),
        );
        // The person's own focus: the canvas shows it even though they just clicked there.
        if (focusId !== undefined && (await stillFraming(chat.id, workspaceId))) {
          deps.sendFocus?.(event, {
            chatId: chat.id,
            pageId: result.pageId,
            frameIds: [frameId],
            focusId,
            own: true,
          });
        }
      }
      if ("placed" in result) {
        try {
          live.onAppFrameAdded?.(viewport.width);
        } catch {
          // Reporting never changes the placement.
        }
      }
      return result;
    },
  );

  // ── 6a (S398, M7, m7): Add ▸ Component cards… ──
  const PLACE_COMPONENTS_MAX = 24;
  deps.handle(
    "designCanvas:placeComponents",
    async (event, chatId, request): Promise<DesignCanvasPlaceComponentsResult> => {
      if (!deps.enabled()) throw new Error(UNAVAILABLE);
      const asked = await liveChat(chatId);
      if (!asked || !asked.live.discoverComponents) return { error: "unavailable" };
      if (typeof request !== "object" || request === null || Array.isArray(request))
        return { error: "bad-component" };
      const {
        appRoot,
        componentFile,
        exportName,
        pageId,
        viewSize: rawSize,
        evenIfRemoved,
      } = request as {
        appRoot?: unknown;
        componentFile?: unknown;
        exportName?: unknown;
        pageId?: unknown;
        viewSize?: unknown;
        evenIfRemoved?: unknown;
      };
      if (typeof appRoot !== "string" || !isAppRoot(appRoot)) return { error: "no-app" };
      if (typeof componentFile !== "string" || !isComponentCanvasFile(componentFile))
        return { error: "bad-component" };
      if (
        exportName !== undefined &&
        (typeof exportName !== "string" || !isComponentExportName(exportName))
      ) {
        return { error: "bad-component" };
      }
      const { chat, workspaceId, live } = asked;
      const discoverComponents = live.discoverComponents;
      if (!discoverComponents) return { error: "unavailable" };
      const workspaceRoot = await deps.workspaceRoot(chat);
      if (!workspaceRoot) return { error: "unavailable" };
      const discovered = await discoverComponents(workspaceRoot, appRoot);
      if (!(await stillFraming(chat.id, workspaceId))) return { error: "unavailable" };
      if (discovered.status !== "ok")
        return { error: discovered.status === "unavailable" ? "unavailable" : "no-app" };
      const fileEntry = discovered.files.find((file) => file.file === componentFile);
      if (!fileEntry || fileEntry.problem) return { error: "not-found" };
      const matchingCards =
        exportName !== undefined
          ? fileEntry.cards.filter((c) => c.exportName === exportName)
          : fileEntry.cards;
      if (matchingCards.length === 0) return { error: "not-found" };
      const truncated = matchingCards.length > PLACE_COMPONENTS_MAX;
      const cardsToPlace = matchingCards.slice(0, PLACE_COMPONENTS_MAX);

      const viewSize =
        rawSize === undefined
          ? undefined
          : parseDesignViewState({ selection: [], viewSize: rawSize })?.viewSize;
      const pages = designTurnPages({
        views: deps.views,
        chatId: chat.id,
        message: {
          selection: [],
          ...(typeof pageId === "string" && pageId.length > 0 && pageId.length <= 128
            ? { pageId }
            : {}),
          ...(viewSize ? { viewSize } : {}),
        },
      });
      const viewOf = await pages.resolver(workspaceId);
      const makeId = deps.newId ?? randomUUID;

      let outcome: DesignCanvasPlaceComponentsResult = { error: "full" };
      try {
        const saved = await deps.store.update(
          chat.id,
          (doc) => {
            const view = viewOf(doc);
            const already: string[] = [];
            let nextDoc = doc;

            // Clear removedComponentCards entries explicitly when evenIfRemoved is requested (M7).
            if (evenIfRemoved === true && nextDoc.removedComponentCards) {
              const clearing = new Set(
                cardsToPlace.map((card) =>
                  componentCardKey(appRoot, componentFile, card.exportName),
                ),
              );
              const remaining = nextDoc.removedComponentCards.filter((k) => !clearing.has(k));
              nextDoc = {
                ...nextDoc,
                ...(remaining.length > 0
                  ? { removedComponentCards: remaining }
                  : { removedComponentCards: undefined }),
              };
            }

            const toCreate: typeof cardsToPlace = [];
            for (const card of cardsToPlace) {
              const existing = nextDoc.frames.find(
                (f) =>
                  f.kind === "component" &&
                  f.pageId === view.pageId &&
                  (f.appRoot ?? ".") === appRoot &&
                  f.componentFile === componentFile &&
                  f.exportName === card.exportName,
              );
              if (existing) {
                already.push(existing.id);
              } else {
                toCreate.push(card);
              }
            }

            if (toCreate.length === 0) {
              outcome = {
                placed: [],
                already,
                pageId: view.pageId,
                ...(truncated ? { truncated: true } : {}),
              };
              if (nextDoc === doc) throw UNCHANGED;
              return nextDoc;
            }

            const groupTitle =
              toCreate.length > 1
                ? fileEntry.title ||
                  componentFile
                    .split("/")
                    .pop()
                    ?.replace(/\.canvas\.[tj]sx$/iu, "") ||
                  "Components"
                : undefined;
            const specs = toCreate.map((card) => {
              const viewport = {
                width: card.width ?? COMPONENT_DEFAULT_VIEWPORT.width,
                height: card.height ?? COMPONENT_DEFAULT_VIEWPORT.height,
              };
              const scale = fitAppScale(
                viewport,
                COMPONENT_FRAME_LIMITS.defaultScale,
                DESIGN_CANVAS_LIMITS.maxSize,
              );
              return {
                appRoot,
                componentFile,
                exportName: card.exportName,
                title: card.title ?? card.exportName,
                viewport,
                scale,
              };
            });

            const gridRes = placeComponentCardGrid(nextDoc, {
              cards: specs,
              pageId: view.pageId,
              view: canvasView(nextDoc, view),
              createdBy: "person",
              ...(groupTitle ? { groupTitle } : {}),
              newId: makeId,
            });
            if ("error" in gridRes) {
              outcome = { error: "full" };
              throw UNCHANGED;
            }
            outcome = {
              placed: gridRes.placedIds,
              already,
              pageId: view.pageId,
              ...(truncated || gridRes.truncated ? { truncated: true } : {}),
            };
            return gridRes.doc;
          },
          {
            workspaceId,
            beforeWrite: async () => {
              if (!(await stillFraming(chat.id, workspaceId))) {
                outcome = { error: "unavailable" };
                throw UNCHANGED;
              }
            },
          },
        );
        deps.broadcast({
          workspaceId,
          chatId: chat.id,
          revision: saved.doc.revision,
          step: `add-components:${saved.doc.revision}`,
        });
      } catch (error) {
        if (error !== UNCHANGED) throw error;
      }

      const result = outcome as DesignCanvasPlaceComponentsResult;
      if ("placed" in result && (await stillFraming(chat.id, workspaceId))) {
        const frameIds = result.placed.length > 0 ? result.placed : result.already;
        if (frameIds.length > 0) {
          const focusId = await pages.show(workspaceId, result.pageId, () =>
            stillFraming(chat.id, workspaceId),
          );
          if (focusId !== undefined && (await stillFraming(chat.id, workspaceId))) {
            deps.sendFocus?.(event, {
              chatId: chat.id,
              pageId: result.pageId,
              frameIds,
              focusId,
              own: true,
            });
          }
        }
      }
      // 6a (m7): deliberately emits ZERO `design_app_frame_added` analytics!
      return result;
    },
  );

  // ── 5b (S238): DESIGN.md watches for the Styles frames on screen ──

  /**
   * Each window's chats that asked for watches, so its reload clears those and no others, and how many
   * times it has reset, so an ask that was waiting when it did opens nothing.
   */
  const stylesSenders = new WeakMap<object, { chats: Set<string>; resets: number }>();

  deps.handle(
    "designCanvas:stylesWatch",
    async (event, chatId, request): Promise<DesignCanvasStylesWatchResult> => {
      if (!deps.enabled()) throw new Error(UNAVAILABLE);
      assertDesignCanvasChatId(chatId);
      const parsed = parseStylesWatchRequest(request);
      if (!parsed) throw new Error("Invalid Styles watch list.");
      const watch = deps.stylesWatch;
      if (!watch) return { error: "unavailable" };
      // Before any await, so a reload while this waits still clears what it opens.
      const sender = deps.senderOf?.(event) ?? null;
      let sameWindow = () => true;
      if (sender) {
        let entry = stylesSenders.get(sender);
        if (!entry) {
          entry = { chats: new Set(), resets: 0 };
          stylesSenders.set(sender, entry);
        }
        entry.chats.add(chatId);
        const held = entry;
        const resets = held.resets;
        sameWindow = () => held.resets === resets;
        deps.whenSenderResets?.(event, "stylesWatch", () => {
          held.resets += 1;
          for (const id of held.chats) watch.clearChat(id);
          held.chats.clear();
        });
      }
      // A window that reset while this waited has already cleared the chat, and its reloaded page may have
      // opened a watch since: only an ask from the window as it is now may clear the chat's watch.
      const unavailable = (id: string): DesignCanvasStylesWatchResult => {
        if (sameWindow()) watch.clearChat(id);
        return { error: "unavailable" };
      };
      const asked = await liveChat(chatId).catch(() => null);
      if (!asked) return unavailable(chatId);
      const { chat, workspaceId, live } = asked;
      let roots: string[] = [];
      if (parsed.appRoots.length > 0) {
        // Which app roots may be watched comes from main's snapshot, never from the page; the rest are dropped.
        const snapshot = await live.apps.snapshot(workspaceId);
        if (snapshot.target === "unavailable") return unavailable(chat.id);
        const known = new Set(pickerApps(snapshot).map((app) => app.appRoot));
        roots = parsed.appRoots.filter((root) => isAppRoot(root) && known.has(root));
      }
      if (!(await stillFraming(chat.id, workspaceId))) return unavailable(chat.id);
      // A window that reset while this waited has already cleared the chat, and nothing would clear a watch
      // opened now. Nothing is cleared here either: the reloaded window may have asked again since.
      if (!sameWindow()) return { error: "unavailable" };
      // The watcher takes the list before its first await, so a reset from here on clears it.
      const answer = await watch.set(chat.id, workspaceId, parsed.seq, roots);
      if (!sameWindow()) return { error: "unavailable" };
      // A chat that left design mode or its workspace while the watch opened keeps none.
      if (!(await stillFraming(chat.id, workspaceId))) return unavailable(chat.id);
      return answer;
    },
  );

  // ── 5b (S235): Add ▸ Styles frame ──

  deps.handle(
    "designCanvas:placeStyles",
    async (event, chatId, request): Promise<DesignCanvasPlaceStylesResult> => {
      if (!deps.enabled()) throw new Error(UNAVAILABLE);
      // No route discovery is needed, so any live chat may ask; a Bot's or a routine's is refused in words.
      const asked = await liveChat(chatId).catch(() => null);
      if (!asked) return { error: "unavailable" };
      if (typeof request !== "object" || request === null || Array.isArray(request))
        return { error: "unknown-root" };
      const { appRoot, pageId } = request as { appRoot?: unknown; pageId?: unknown };
      if (typeof appRoot !== "string" || !isAppRoot(appRoot)) return { error: "unknown-root" };
      const { chat, workspaceId, live } = asked;
      // Which app it is for comes from main's snapshot, never from the page.
      const snapshot = await live.apps.snapshot(workspaceId);
      if (snapshot.target === "unavailable") return { error: "unavailable" };
      if (!(await stillFraming(chat.id, workspaceId))) return { error: "unavailable" };
      if (!pickerApps(snapshot).some((app) => app.appRoot === appRoot))
        return { error: "unknown-root" };
      const title = designAppLabel(snapshot, appRoot).slice(0, DESIGN_CANVAS_LIMITS.titleChars);
      const pages = designTurnPages({
        views: deps.views,
        chatId: chat.id,
        message: {
          selection: [],
          ...(typeof pageId === "string" && pageId.length > 0 && pageId.length <= 128
            ? { pageId }
            : {}),
        },
      });
      const viewOf = await pages.resolver(workspaceId);
      let outcome: DesignCanvasPlaceStylesResult = { error: "full" };
      try {
        const saved = await deps.store.update(
          chat.id,
          (doc) => {
            const view = viewOf(doc);
            const placed = placeStylesFrame(doc, {
              appRoot,
              title,
              pageId: view.pageId,
              createdBy: "person",
              view: canvasView(doc, view),
              newId: deps.newId ?? randomUUID,
            });
            outcome = placed.result;
            if (!("placed" in placed.result)) throw UNCHANGED;
            return placed.doc;
          },
          {
            workspaceId,
            // Leaving design mode, deleting the chat or moving it while this waited writes nothing.
            beforeWrite: async () => {
              if (!(await stillFraming(chat.id, workspaceId))) {
                outcome = { error: "unavailable" };
                throw UNCHANGED;
              }
            },
          },
        );
        // The person's own undo step.
        deps.broadcast({
          workspaceId,
          chatId: chat.id,
          revision: saved.doc.revision,
          step: `add-styles:${saved.doc.revision}`,
        });
      } catch (error) {
        if (error !== UNCHANGED) throw error;
      }
      const result = outcome as DesignCanvasPlaceStylesResult;
      if (
        ("placed" in result || "already" in result) &&
        (await stillFraming(chat.id, workspaceId))
      ) {
        const frameId = "placed" in result ? result.placed : result.already;
        const focusId = await pages.show(workspaceId, result.pageId, () =>
          stillFraming(chat.id, workspaceId),
        );
        if (focusId !== undefined && (await stillFraming(chat.id, workspaceId))) {
          deps.sendFocus?.(event, {
            chatId: chat.id,
            pageId: result.pageId,
            frameIds: [frameId],
            focusId,
            own: true,
          });
        }
      }
      return result;
    },
  );

  /** An Add view at width request's size: a device, or a whole width and height in range, never both. */
  const viewSizeOf = (
    request: unknown,
  ): { frameId: string; viewport: { width: number; height: number }; label: string } | null => {
    if (typeof request !== "object" || request === null || Array.isArray(request)) return null;
    const { frameId, device, width, height } = request as {
      frameId?: unknown;
      device?: unknown;
      width?: unknown;
      height?: unknown;
    };
    if (typeof frameId !== "string" || frameId.length === 0 || frameId.length > 128) return null;
    if (device !== undefined) {
      if (!isAppDevice(device) || width !== undefined || height !== undefined) return null;
      const { label, width: w, height: h } = APP_DEVICES[device];
      return { frameId, viewport: { width: w, height: h }, label };
    }
    if (!isAppViewportSide(width) || !isAppViewportSide(height)) return null;
    return { frameId, viewport: { width, height }, label: `${width} px` };
  };

  deps.handle(
    "designCanvas:addAppView",
    async (event, chatId, request): Promise<DesignCanvasAddAppViewResult> => {
      if (!deps.enabled()) throw new Error(UNAVAILABLE);
      const asked = await liveChat(chatId);
      if (!asked) return { error: "unavailable" };
      const size = viewSizeOf(request);
      if (!size) return { error: "bad-size" };
      const { chat, workspaceId, live } = asked;
      const newId = deps.newId ?? randomUUID;
      let outcome: DesignCanvasAddAppViewResult = { error: "not-found" };
      try {
        const saved = await deps.store.update(
          chat.id,
          (doc) => {
            const frame = doc.frames.find((entry) => entry.id === size.frameId);
            if (!frame || frame.kind !== "app") {
              outcome = { error: "not-found" };
              throw UNCHANGED;
            }
            // The view joins the root's set, but shows the chosen frame's own page (a page variant's is not the root's).
            const original = variantRootOf(doc, frame);
            const scale = fitAppScale(
              size.viewport,
              frame.scale ?? original.scale ?? APP_DEFAULT_SCALE,
              DESIGN_CANVAS_LIMITS.maxSize,
            );
            const placed = placeAppVariant(doc, original, {
              id: newId(),
              groupId: newId(),
              title: frame.title,
              route: frame.route ?? "/",
              viewport: size.viewport,
              scale,
              label: size.label,
              createdBy: "person",
            });
            if ("error" in placed) {
              outcome = {
                error:
                  placed.error === "locked" || placed.error === "locked-group" ? "locked" : "full",
              };
              throw UNCHANGED;
            }
            outcome = { placed: placed.frameId, pageId: original.pageId };
            return placed.doc;
          },
          {
            workspaceId,
            beforeWrite: async () => {
              if (!(await stillFraming(chat.id, workspaceId))) {
                outcome = { error: "unavailable" };
                throw UNCHANGED;
              }
            },
          },
        );
        // The person's own undo step.
        deps.broadcast({
          workspaceId,
          chatId: chat.id,
          revision: saved.doc.revision,
          step: `add-app-view:${saved.doc.revision}`,
        });
      } catch (error) {
        if (error !== UNCHANGED) throw error;
      }
      const result = outcome as DesignCanvasAddAppViewResult;
      if (!("placed" in result)) return result;
      if (await stillFraming(chat.id, workspaceId)) {
        const pages = designTurnPages({
          views: deps.views,
          chatId: chat.id,
          message: { selection: [], pageId: result.pageId },
        });
        const focusId = await pages.show(workspaceId, result.pageId, () =>
          stillFraming(chat.id, workspaceId),
        );
        if (focusId !== undefined && (await stillFraming(chat.id, workspaceId))) {
          deps.sendFocus?.(event, {
            chatId: chat.id,
            pageId: result.pageId,
            frameIds: [result.placed],
            focusId,
            own: true,
          });
        }
      }
      try {
        live.onAppFrameAdded?.(size.viewport.width);
      } catch {
        // Reporting never changes the placement.
      }
      return result;
    },
  );

  /** A request naming one frame, or null. */
  const frameIdOf = (request: unknown): string | null => {
    if (typeof request !== "object" || request === null || Array.isArray(request)) return null;
    const { frameId } = request as { frameId?: unknown };
    return typeof frameId === "string" && frameId.length > 0 && frameId.length <= 128
      ? frameId
      : null;
  };

  /**
   * What a page-file action needs before it touches anything: the chat, its
   * workspace's real path, the app frame, its app's framework, the owner walk
   * and the page's one owning file. Every S95 refusal that applies to both
   * actions is answered here.
   */
  const pageFileContext = async (
    chatId: unknown,
    request: unknown,
  ): Promise<
    | {
        chat: DesignCanvasChat;
        workspaceId: string;
        live: NonNullable<typeof deps.appFrames>;
        trash: (absolute: string) => Promise<void>;
        real: string;
        doc: DesignCanvas;
        frame: DesignFrame;
        appRoot: string;
        page: { path: string; query: string };
        framework: FrameworkId | undefined;
        walk: RouteFileWalk;
        owner: OwnerFile;
      }
    | { error: "unavailable" | "not-found" | AppPageRefusal }
  > => {
    const asked = await liveChat(chatId);
    if (!asked || !asked.live.trash || !pageLedger) return { error: "unavailable" };
    const frameId = frameIdOf(request);
    if (!frameId) return { error: "not-found" };
    const { chat, workspaceId, live } = asked;
    const folder = await writableWorkspace(chat);
    if (folder === null) return { error: "unavailable" };
    if (folder === "read-only") return { error: "read-only" };
    const { doc } = await deps.store.get(chat.id, { workspaceId });
    const frame = doc.frames.find((entry) => entry.id === frameId);
    if (!frame || frame.kind !== "app" || frame.route === undefined) return { error: "not-found" };
    const appRoot = frame.appRoot ?? ".";
    const snapshot = await live.apps.snapshot(workspaceId);
    if (snapshot.target === "unavailable") return { error: "unavailable" };
    const known = [...snapshot.candidates, ...snapshot.apps].filter(
      (app) => app.appRoot === appRoot,
    );
    const framework = known.find((app) => app.framework)?.framework;
    // 3d (S108): a design app's pages follow TanStack's flat-file rules.
    const mock = known.some((app) => app.mock === true);
    const walk = await routeFiles(routeFs(), folder.real, appRoot, {
      ...(framework ? { framework } : {}),
      ...(mock ? { mock: true as const } : {}),
    });
    if (!(await stillFraming(chat.id, workspaceId))) return { error: "unavailable" };
    if (!walk) return { error: "no-file" };
    if (walk.configRouter) return { error: "config-router" };
    if (walk.truncated) return { error: "truncated" };
    const page = pagePath(frame.route);
    const owned = ownerOf(page.path, walk);
    if ("refused" in owned) return { error: owned.refused };
    return {
      chat,
      workspaceId,
      live,
      trash: asked.live.trash,
      real: folder.real,
      doc,
      frame,
      appRoot,
      page,
      framework,
      walk,
      owner: owned.owner,
    };
  };

  /** Whether `current` still shows the page `pageFileContext` read: the same app root and page path (Pullfrog r4724521921). */
  const showsSamePage = (
    current: DesignFrame | undefined,
    appRoot: string,
    page: { path: string },
  ): boolean =>
    current?.kind === "app" &&
    current.route !== undefined &&
    (current.appRoot ?? ".") === appRoot &&
    pagePath(current.route).path === page.path;

  /** The owner's bytes through a confined, no-follow read; with `singleLink` (5c, S341), a hard-linked file is `not-regular`. */
  const ownerBytes = async (
    real: string,
    file: string,
    options: { singleLink?: boolean } = {},
  ): Promise<
    { bytes: Buffer; mode: number; absolute: string } | { error: AppPageRefusal | "io" }
  > => {
    const target = await confinedTarget(real, file, {
      create: false,
      ...(deps.pageFs ? { fs: deps.pageFs } : {}),
    });
    if (!target.ok) return { error: target.reason === "io" ? "io" : "not-regular" };
    const read = await readRegularFileBytes(target.absolute, DESIGN_SOURCE_MAX_BYTES, options);
    if (!read.ok) return { error: read.reason === "missing" ? "no-file" : read.reason };
    return { bytes: read.bytes, mode: read.mode, absolute: target.absolute };
  };

  const placeVariantRefusal = (
    error: "locked" | "locked-group" | "page-full" | "canvas-full",
  ): "locked" | "full" => (error === "locked" || error === "locked-group" ? "locked" : "full");

  deps.handle(
    "designCanvas:appPageVariant",
    async (event, chatId, request): Promise<DesignCanvasAppPageVariantResult> => {
      if (!deps.enabled()) throw new Error(UNAVAILABLE);
      const context = await pageFileContext(chatId, request);
      if ("error" in context) return { error: context.error };
      const { chat, workspaceId, live, real, doc, frame, appRoot, page, walk, owner } = context;
      const newId = deps.newId ?? randomUUID;
      const viewport = frame.viewport ?? APP_DEFAULT_VIEWPORT;
      const scale = frame.scale ?? APP_DEFAULT_SCALE;
      const variantInput = (route: string, n: number) => ({
        id: newId(),
        groupId: newId(),
        title: route.slice(0, DESIGN_CANVAS_LIMITS.titleChars),
        route,
        viewport,
        scale,
        label: `v${n}`,
        createdBy: "person" as const,
      });
      // The canvas is checked before the disk: a locked or full canvas writes nothing.
      const dry = placeAppVariant(doc, variantRootOf(doc, frame), {
        ...variantInput(frame.route ?? "/", 2),
        id: "dry-run",
        groupId: "dry-run-group",
      });
      if ("error" in dry) return { error: placeVariantRefusal(dry.error) };

      const source = workspaceRelPath(appRoot, owner.appRelPath);
      const read = await ownerBytes(real, source);
      if ("error" in read) return { error: read.error };
      const tanstack = owner.convention === "tanstack";
      const kind = owner.appRelPath.endsWith(".astro") ? "astro" : "ts";
      const text = read.bytes.toString("utf8");
      const siblings = await walk.siblings(owner.appRelPath);
      const base = variantBase(page.path);

      // The copy is written inside the canvas update, once its mutator has seen the frame as it is now (Pullfrog
      // r4724600701): a frame another save retargeted or locked meanwhile gets nothing written. Only a canvas write that
      // fails after the copy leaves a file to take back.
      const state: {
        copy?: {
          n: number;
          route: string;
          file: string;
          absolute: string;
          bytes: Buffer;
          createdFolder?: string;
        };
      } = {};
      let outcome: DesignCanvasAppPageVariantResult = { error: "too-many" };
      let saved: DesignCanvas | undefined;
      for (let n = 2; n <= 9; n += 1) {
        const wanted = `${base}-v${n}`;
        if (walk.files.has(wanted) || walk.layouts.has(wanted)) continue;
        const candidate = variantPathCandidates(owner, n).find(
          (entry) => routeFromFile(owner.convention, entry.appRelPath) === wanted,
        );
        if (!candidate) return { error: "no-file" };
        if (specialFilesLost(owner, candidate, siblings)) return { error: "special-files" };
        if (
          relativeImportsMoved(
            text,
            path.posix.dirname(owner.appRelPath),
            path.posix.dirname(candidate.appRelPath),
            kind,
          )
        )
          return { error: "relative-imports" };
        let bytes = read.bytes;
        if (tanstack) {
          const from = tanstackRouteId(owner.appRelPath);
          const to = tanstackRouteId(candidate.appRelPath);
          if (from === null || to === null) return { error: "route-literal" };
          const rewritten = rewriteTanstackLiteral(read.bytes, from, to);
          if ("refused" in rewritten) return { error: "route-literal" };
          bytes = rewritten.bytes;
          // A longer literal can take the copy past what its own undo may read back.
          if (bytes.length > DESIGN_SOURCE_MAX_BYTES) return { error: "too-large" };
        }
        const file = workspaceRelPath(appRoot, candidate.appRelPath);
        const absolute = path.resolve(real, file);
        const route = `${wanted}${page.query}`;
        let taken = false;
        try {
          const update = await deps.store.update(
            chat.id,
            (latest) => {
              const current = latest.frames.find((entry) => entry.id === frame.id);
              // Another save may have pointed the frame at another page since the file was chosen.
              if (!current || !showsSamePage(current, appRoot, page)) {
                outcome = { error: "not-found" };
                throw UNCHANGED;
              }
              const placed = placeAppVariant(
                latest,
                variantRootOf(latest, current),
                variantInput(route, n),
              );
              if ("error" in placed) {
                outcome = { error: placeVariantRefusal(placed.error) };
                throw UNCHANGED;
              }
              outcome = { placed: placed.frameId, pageId: current.pageId, route, file };
              return placed.doc;
            },
            {
              workspaceId,
              // Every gate again under the file's lock, as the Trash does: the walk and read above took time.
              beforeWrite: () =>
                withFileLock(absolute, async () => {
                  if (!(await stillFraming(chat.id, workspaceId))) {
                    outcome = { error: "unavailable" };
                    throw UNCHANGED;
                  }
                  const folder = await writableWorkspace(chat);
                  if (folder === "read-only" || folder === null || folder.real !== real) {
                    outcome = { error: folder === "read-only" ? "read-only" : "unavailable" };
                    throw UNCHANGED;
                  }
                  const written = await writeConfinedFile(real, file, bytes, read.mode, {
                    create: candidate.newFolder !== undefined,
                    ...(deps.pageFs ? { fs: deps.pageFs } : {}),
                  });
                  if (!written.ok) {
                    // Taken on disk (a case-insensitive clash, or a concurrent copy): the next number.
                    taken = written.reason === "exists";
                    outcome = {
                      error: written.reason === "io" ? "io" : "not-regular",
                      ...(written.empty ? { empty: written.empty } : {}),
                    };
                    throw UNCHANGED;
                  }
                  state.copy = {
                    n,
                    route,
                    file,
                    absolute,
                    bytes,
                    ...(written.createdFolder ? { createdFolder: written.createdFolder } : {}),
                  };
                }),
            },
          );
          saved = update.doc;
        } catch (error) {
          if (error !== UNCHANGED) outcome = { error: "io" };
        }
        if (!taken) break;
        outcome = { error: "too-many" };
      }
      const result = outcome as DesignCanvasAppPageVariantResult;
      const copy = state.copy;
      if (!copy) return result;
      if (!saved || !("placed" in result)) {
        // The canvas write failed after the copy landed. The copy is a complete, valid copy of the page, and Aiden removes
        // nothing it wrote: POSIX has no unlink bound to an inode, so any check before a removal (or a Trash by path) could
        // be raced into taking someone else's file (Pullfrog r4724929189). The reply names where it is.
        return { error: "error" in result ? result.error : "io", kept: copy.file };
      }
      deps.broadcast({
        workspaceId,
        chatId: chat.id,
        revision: saved.revision,
        step: `app-page-variant:${saved.revision}`,
      });
      pageLedger!.record({
        kind: "copy",
        chatId: chat.id,
        workspaceId,
        workspaceRoot: real,
        appRoot,
        route: copy.route,
        file: copy.file,
        bytes: copy.bytes,
        mode: read.mode,
        digest: pageDigest(copy.bytes),
        frameId: result.placed,
        state: "present",
        revision: saved.revision,
        ...(copy.createdFolder ? { newFolder: true as const } : {}),
      });
      if (await stillFraming(chat.id, workspaceId)) {
        const pages = designTurnPages({
          views: deps.views,
          chatId: chat.id,
          message: { selection: [], pageId: result.pageId },
        });
        const focusId = await pages.show(workspaceId, result.pageId, () =>
          stillFraming(chat.id, workspaceId),
        );
        if (focusId !== undefined && (await stillFraming(chat.id, workspaceId))) {
          deps.sendFocus?.(event, {
            chatId: chat.id,
            pageId: result.pageId,
            frameIds: [result.placed],
            focusId,
            own: true,
          });
        }
      }
      try {
        live.onAppFrameAdded?.(viewport.width);
      } catch {
        // Reporting never changes the placement.
      }
      return result;
    },
  );

  deps.handle(
    "designCanvas:appPageTrash",
    async (_event, chatId, request): Promise<DesignCanvasAppPageTrashResult> => {
      if (!deps.enabled()) throw new Error(UNAVAILABLE);
      const context = await pageFileContext(chatId, request);
      if ("error" in context) return { error: context.error };
      const { chat, workspaceId, real, frame, appRoot, page, owner, trash } = context;
      const file = workspaceRelPath(appRoot, owner.appRelPath);
      // Fail fast on what the lock would refuse anyway; nothing is kept from this read.
      const first = await ownerBytes(real, file);
      if ("error" in first) return { error: first.error };
      const absolute = path.resolve(real, file);
      const ofPage = (entry: DesignFrame) =>
        entry.kind === "app" &&
        (entry.appRoot ?? ".") === appRoot &&
        entry.route !== undefined &&
        pagePath(entry.route).path === page.path;

      let outcome: DesignCanvasAppPageTrashResult = { error: "io" };
      let removed: string[] = [];
      let taken: { bytes: Buffer; mode: number } | undefined;
      let saved: DesignCanvas | undefined;
      try {
        const update = await deps.store.update(
          chat.id,
          (latest) => {
            // The frame asked about must still show the page whose file was chosen; another save may have moved it.
            if (
              !showsSamePage(
                latest.frames.find((entry) => entry.id === frame.id),
                appRoot,
                page,
              )
            ) {
              outcome = { error: "not-found" };
              throw UNCHANGED;
            }
            const frames = latest.frames.filter(ofPage);
            if (frames.length === 0) {
              outcome = { error: "not-found" };
              throw UNCHANGED;
            }
            if (frames.some((entry) => entry.locked)) {
              outcome = { error: "locked" };
              throw UNCHANGED;
            }
            removed = frames.map((entry) => entry.id);
            const gone = new Set(removed);
            // A set's group is fitted to what is left, as canvas_remove does.
            return refitGroups(
              syncConnectors({
                ...latest,
                frames: latest.frames.filter((entry) => !gone.has(entry.id)),
                comments: commentsWithoutFrames(latest.comments, gone),
              }),
              frames.map((entry) => entry.groupId),
            );
          },
          {
            workspaceId,
            byPerson: true,
            // The file goes only once the canvas is ready to write, under the file's lock, with every gate checked again.
            beforeWrite: () =>
              withFileLock(absolute, async () => {
                if (!(await stillFraming(chat.id, workspaceId))) {
                  outcome = { error: "unavailable" };
                  throw UNCHANGED;
                }
                const folder = await writableWorkspace(chat);
                if (folder === "read-only" || folder === null || folder.real !== real) {
                  outcome = { error: folder === "read-only" ? "read-only" : "unavailable" };
                  throw UNCHANGED;
                }
                const now = await ownerBytes(real, file);
                if ("error" in now) {
                  outcome = { error: now.error };
                  throw UNCHANGED;
                }
                try {
                  await trash(now.absolute);
                } catch {
                  outcome = { error: "io" };
                  throw UNCHANGED;
                }
                taken = { bytes: now.bytes, mode: now.mode };
              }),
          },
        );
        saved = update.doc;
      } catch (error) {
        if (error !== UNCHANGED) outcome = { error: "io" };
      }
      if (!saved) {
        const kept = taken;
        if (!kept) return outcome;
        // The file went but the canvas didn't change: it is written back where it was.
        const back = await withFileLock(absolute, () =>
          writeConfinedFile(real, file, kept.bytes, kept.mode, {
            create: false,
            ...(deps.pageFs ? { fs: deps.pageFs } : {}),
          }),
        );
        return back.ok ? { error: "io" } : { error: "io", restore: "failed" };
      }
      const bytes = taken!;
      deps.broadcast({
        workspaceId,
        chatId: chat.id,
        revision: saved.revision,
        step: `app-page-trash:${saved.revision}`,
      });
      pageLedger!.record({
        kind: "trash",
        chatId: chat.id,
        workspaceId,
        workspaceRoot: real,
        appRoot,
        route: frame.route ?? "/",
        file,
        bytes: bytes.bytes,
        mode: bytes.mode,
        digest: pageDigest(bytes.bytes),
        frameIds: removed,
        state: "trashed",
        revision: saved.revision,
      });
      return { trashed: file, route: frame.route ?? "/", removed, revision: saved.revision };
    },
  );

  // ── 5c (S247, S249, S331, S340, S344, S346, S352, S355): Adopt a direction ──

  /** The platforms with a race-safe in-place rewrite (S333). */
  const adoptPlatform = (): boolean =>
    process.platform === "darwin" || process.platform === "linux";

  /** `rewriteConfinedFile`'s refusal in Adopt's words, as `ownerBytes` maps a read's (S349). */
  const adoptRewriteRefusal = (reason: RewriteRefusal["reason"]): AdoptRefusal =>
    reason === "link" || reason === "outside"
      ? "not-regular"
      : reason === "missing"
        ? "no-file"
        : reason;

  /** Everything one Adopt plan decided, and the bytes it read (under every file's lock) to decide it. */
  type AdoptContext = {
    chat: DesignCanvasChat;
    workspaceId: string;
    live: NonNullable<typeof deps.appFrames>;
    trash: (absolute: string) => Promise<void>;
    real: string;
    plan: DesignCanvasAdoptPlan;
    appRoot: string;
    originalPage: { path: string };
    directionPage: { path: string };
    /** `setDirections`' page paths, by `n`: what the mutator must find again. */
    directionPaths: string[];
    /** The original and every direction file, absolute, for `lockAll`. */
    absolutes: string[];
    original: { bytes: Buffer };
    /** In plan order, the adopted one first. */
    directions: { route: string; file: string; digest: string }[];
    after: Buffer;
  };

  /**
   * The Adopt plan (S331, S355), shared by `designCanvas:appAdoptPlan`,
   * Adopt's own step 2 and its re-plan. It decides everything from the stored
   * canvas and one owner walk, and refuses in S249's order as S347 reorders it:
   * the gates (with `moved`, before anything is read, when the caller names
   * the workspace it expects), the frame, the direction, locks, the walk-only
   * checks, the reads, `adoptedBytes`, then the size totals. Every file is read
   * with one link, under every file's lock but outside the store's chain, so a
   * plan never reads a file in the middle of another Adopt, undo or redo.
   */
  const planAdopt = async (
    chatId: unknown,
    frameId: string,
    options: { expectedWorkspaceId?: string } = {},
  ): Promise<AdoptContext | ({ error: AdoptRefusal | "moved" } & AdoptRefusalAt)> => {
    const asked = await liveChat(chatId);
    const trash = asked?.live.trash;
    if (!asked || !trash || !pageLedger || !adoptPlatform()) return { error: "unavailable" };
    const { chat, workspaceId, live } = asked;
    if (options.expectedWorkspaceId !== undefined && options.expectedWorkspaceId !== workspaceId)
      return { error: "moved" };
    const folder = await writableWorkspace(chat);
    if (folder === null) return { error: "unavailable" };
    if (folder === "read-only") return { error: "read-only" };
    const { doc } = await deps.store.get(chat.id, { workspaceId });
    const asks = doc.frames.find((entry) => entry.id === frameId);
    if (!asks || asks.kind !== "app" || asks.route === undefined) return { error: "not-found" };
    const found = directionOf(doc, frameId);
    const originalRoute = found?.original.route;
    const directionRoute = found?.direction.route;
    if (!found || originalRoute === undefined || directionRoute === undefined)
      return { error: "not-direction" };
    const { original, direction, n } = found;
    const appRoot = original.appRoot ?? ".";
    const set = setDirections(doc, original);
    const canvasInput = { originalId: original.id, appRoot, directionPaths: set.paths };
    if (adoptLockedFrames(doc, canvasInput).length > 0) return { error: "locked" };

    // The walk-only checks (S249's 5–7).
    const snapshot = await live.apps.snapshot(workspaceId);
    if (snapshot.target === "unavailable") return { error: "unavailable" };
    const known = [...snapshot.candidates, ...snapshot.apps].filter(
      (app) => app.appRoot === appRoot,
    );
    const framework = known.find((app) => app.framework)?.framework;
    const mock = known.some((app) => app.mock === true);
    const walk = await routeFiles(routeFs(), folder.real, appRoot, {
      ...(framework ? { framework } : {}),
      ...(mock ? { mock: true as const } : {}),
    });
    if (!(await stillFraming(chat.id, workspaceId))) return { error: "unavailable" };
    const originalPage = pagePath(originalRoute);
    const directionPage = pagePath(directionRoute);
    const owners = adoptOwners(walk, {
      originalPath: originalPage.path,
      adoptedPath: directionPage.path,
      // setDirections' paths all end in -v2…-v9.
      directionPaths: set.paths.map((page) => ({
        path: page,
        n: Number(page.slice(page.lastIndexOf("-v") + 2)),
      })),
    });
    if ("refused" in owners)
      return { error: owners.refused, ...(owners.at !== undefined ? { route: owners.at } : {}) };
    if (
      walk &&
      adoptSpecialFilesLost(
        owners.original,
        owners.adopted.owner,
        await walk.siblings(owners.adopted.owner.appRelPath),
      )
    ) {
      return { error: "special-files" };
    }

    // The reads (S249's 8th step), under every file's lock.
    const routeOf = (page: string): string =>
      page === directionPage.path
        ? directionRoute
        : (doc.frames.find(
            (entry) =>
              entry.pageId === original.pageId &&
              entry.variantOf === original.id &&
              entry.kind === "app" &&
              (entry.appRoot ?? ".") === appRoot &&
              entry.route !== undefined &&
              pagePath(entry.route).path === page,
          )?.route ?? page);
    const originalFile = workspaceRelPath(appRoot, owners.original.appRelPath);
    const directionFiles = owners.directions.map((entry) => ({
      route: routeOf(entry.path),
      file: workspaceRelPath(appRoot, entry.owner.appRelPath),
    }));
    const absolutes = [originalFile, ...directionFiles.map((entry) => entry.file)].map((file) =>
      path.resolve(folder.real, file),
    );
    type Reads = { original: Buffer; directions: Buffer[] } | { error: AdoptRefusal; file: string };
    const reads = await lockAll(absolutes, async (): Promise<Reads> => {
      const first = await ownerBytes(folder.real, originalFile, { singleLink: true });
      if ("error" in first) return { error: first.error, file: originalFile };
      const each: Buffer[] = [];
      for (const entry of directionFiles) {
        const read = await ownerBytes(folder.real, entry.file, { singleLink: true });
        if ("error" in read) return { error: read.error, file: entry.file };
        each.push(read.bytes);
      }
      return { original: first.bytes, directions: each };
    });
    if ("error" in reads) {
      // A file gone under the locks: when its frame went too (another window's Adopt or Trash), there's nothing to adopt.
      if (reads.error === "no-file") {
        const { doc: now } = await deps.store.get(chat.id, { workspaceId });
        if (!now.frames.some((entry) => entry.id === frameId)) return { error: "not-found" };
      }
      return { error: reads.error, file: reads.file };
    }

    // The bytes (S249's 9th and 10th steps).
    const adoptedRead = reads.directions[0];
    const adopted = adoptedBytes({
      original: owners.original,
      direction: owners.adopted.owner,
      bytes: adoptedRead,
      text: adoptedRead.toString("utf8"),
    });
    if ("refused" in adopted) return { error: adopted.refused };
    const after = adopted.bytes;
    const kept =
      reads.original.length +
      after.length +
      reads.directions.reduce((sum, bytes) => sum + bytes.length, 0);
    if (after.length > DESIGN_SOURCE_MAX_BYTES)
      return { error: "too-large", file: directionFiles[0].file };
    if (kept > ADOPT_LIMITS.keptBytes) return { error: "too-large" };

    return {
      chat,
      workspaceId,
      live,
      trash,
      real: folder.real,
      plan: {
        n,
        original: { frameId: original.id, route: originalRoute, file: originalFile },
        direction: { frameId: direction.id, route: directionRoute, file: directionFiles[0].file },
        trashed: directionFiles,
        frames: set.frameIds.length,
        views: set.views.length,
      },
      appRoot,
      originalPage,
      directionPage,
      directionPaths: set.paths,
      absolutes,
      original: { bytes: reads.original },
      directions: directionFiles.map((entry, index) => ({
        ...entry,
        digest: pageDigest(reads.directions[index]),
      })),
      after,
    };
  };

  deps.handle(
    "designCanvas:appAdoptPlan",
    async (_event, chatId, request): Promise<DesignCanvasAppAdoptPlanResult> => {
      if (!deps.enabled()) throw new Error(UNAVAILABLE);
      const { frameId } = parseAdoptPlanRequest(request);
      const context = await planAdopt(chatId, frameId);
      // Without an expected workspace the plan never answers moved.
      if ("error" in context)
        return { ...context, error: context.error === "moved" ? "unavailable" : context.error };
      return { plan: context.plan };
    },
  );

  deps.handle(
    "designCanvas:appAdopt",
    async (event, chatId, request): Promise<DesignCanvasAppAdoptResult> => {
      if (!deps.enabled()) throw new Error(UNAVAILABLE);
      const { frameId, workspaceId: expectedWorkspaceId, expect } = parseAdoptRequest(request);
      const context = await planAdopt(chatId, frameId, { expectedWorkspaceId });
      if ("error" in context) return context;
      const { chat, workspaceId, live, trash, real, plan, appRoot, after } = context;
      // What the person read is what happens, or nothing does (S331, S344).
      if (
        expect.original !== plan.original.file ||
        !sameList(
          expect.trashed,
          plan.trashed.map((entry) => entry.file),
        )
      ) {
        return { error: "changed", plan };
      }
      const canvasInput = {
        originalId: plan.original.frameId,
        appRoot,
        directionPaths: context.directionPaths,
      };
      const afterDigest = pageDigest(after);
      const progress: AdoptProgress = {
        originalFile: plan.original.file,
        workspaceRoot: real,
        before: context.original.bytes,
        afterDigest,
        touched: false,
        handle: null,
        trashed: [],
      };
      const rolledBack = (unrestored: string[]): DesignCanvasAppAdoptResult => ({
        error: "io",
        ...(unrestored.length > 0 ? { unrestored } : {}),
      });

      let outcome: DesignCanvasAppAdoptResult | undefined;
      // Set inside the store's chain or the locks; the re-plan runs only once the update settles (S352).
      let replan = false;
      let removedFrames: DesignFrame[] = [];
      let found: { before: Buffer; mode: number } | undefined;
      let moved: { file: string; route: string; bytes: Buffer; mode: number; digest: string }[] =
        [];
      let saved: DesignCanvas | undefined;
      try {
        const update = await deps.store.update(
          chat.id,
          (latest) => {
            // The pair, the set and the locks again against the latest canvas (S247's step 4).
            const original = latest.frames.find((entry) => entry.id === plan.original.frameId);
            const direction = latest.frames.find((entry) => entry.id === frameId);
            const now = directionOf(latest, frameId);
            if (
              !showsSamePage(original, appRoot, context.originalPage) ||
              !showsSamePage(direction, appRoot, context.directionPage) ||
              !now ||
              now.original.id !== plan.original.frameId ||
              now.n !== plan.n ||
              !sameList(setDirections(latest, now.original).paths, context.directionPaths)
            ) {
              replan = true;
              throw UNCHANGED;
            }
            if (adoptLockedFrames(latest, canvasInput).length > 0) {
              outcome = { error: "locked" };
              throw UNCHANGED;
            }
            const change = adoptCanvasChange(latest, canvasInput);
            const gone = new Set(change.removed);
            removedFrames = latest.frames.filter((entry) => gone.has(entry.id));
            return change.doc;
          },
          {
            workspaceId,
            byPerson: true,
            // Every file changes only once the canvas is ready to write, under every file's lock, with every gate checked again.
            beforeWrite: () =>
              lockAll(context.absolutes, async () => {
                try {
                  if (
                    !deps.enabled() ||
                    !deps.appFrames?.enabled() ||
                    !(await stillFraming(chat.id, workspaceId))
                  ) {
                    outcome = { error: "unavailable" };
                    throw UNCHANGED;
                  }
                  const folder = await writableWorkspace(chat);
                  if (folder === "read-only" || folder === null || folder.real !== real) {
                    outcome = { error: folder === "read-only" ? "read-only" : "unavailable" };
                    throw UNCHANGED;
                  }
                  // 1. Every direction file again, each as the plan read it.
                  const now: typeof moved = [];
                  for (const entry of context.directions) {
                    const read = await ownerBytes(real, entry.file, { singleLink: true });
                    if ("error" in read || pageDigest(read.bytes) !== entry.digest) {
                      replan = true;
                      throw UNCHANGED;
                    }
                    now.push({
                      file: entry.file,
                      route: entry.route,
                      bytes: read.bytes,
                      mode: read.mode,
                      digest: entry.digest,
                    });
                  }
                  // 2. The original, through one handle. Its bytes now are what undo puts back, even if an editor saved meanwhile.
                  const handle = await pageIo.rewrite(real, plan.original.file);
                  if (!handle.ok) {
                    outcome = { error: adoptRewriteRefusal(handle.reason) };
                    throw UNCHANGED;
                  }
                  try {
                    if (
                      handle.before.length +
                        after.length +
                        now.reduce((sum, entry) => sum + entry.bytes.length, 0) >
                      ADOPT_LIMITS.keptBytes
                    ) {
                      outcome = { error: "too-large" };
                      throw UNCHANGED;
                    }
                    progress.before = handle.before;
                    progress.handle = handle;
                    // 3. `after`, in place.
                    const written = await handle.write(after);
                    if (!written.ok) {
                      if (!written.touched) {
                        outcome = { error: written.reason === "io" ? "io" : "not-regular" };
                        throw UNCHANGED;
                      }
                      // Half-written: `before` again through the same handle, under the same locks (S340).
                      progress.touched = true;
                      outcome = rolledBack(await rollbackWhileLocked(progress, pageIo));
                      throw UNCHANGED;
                    }
                    progress.touched = true;
                    found = { before: handle.before, mode: handle.mode };
                  } finally {
                    progress.handle = null;
                    await handle.close();
                  }
                  // 4. Every direction file to the Trash, by path, in plan order.
                  for (const entry of now) {
                    try {
                      await trash(path.resolve(real, entry.file));
                    } catch {
                      outcome = rolledBack(await rollbackWhileLocked(progress, pageIo));
                      throw UNCHANGED;
                    }
                    progress.trashed.push({
                      file: entry.file,
                      bytes: entry.bytes,
                      mode: entry.mode,
                    });
                  }
                  moved = now;
                } catch (error) {
                  if (error === UNCHANGED) throw error;
                  // Anything unexpected under the locks: put back what changed while they are still held.
                  outcome = rolledBack(
                    progress.touched || progress.trashed.length > 0
                      ? await rollbackWhileLocked(progress, pageIo)
                      : [],
                  );
                  throw UNCHANGED;
                }
              }),
          },
        );
        saved = update.doc;
      } catch (error) {
        if (error !== UNCHANGED) {
          // The canvas write failed after beforeWrite returned and released the locks: put everything back under new ones.
          outcome =
            progress.touched || progress.trashed.length > 0
              ? rolledBack(
                  await lockAll(context.absolutes, () =>
                    rollbackWhileLocked(progress, pageIo),
                  ).catch(() => [
                    plan.original.file,
                    ...progress.trashed.map((entry) => entry.file),
                  ]),
                )
              : { error: "io" };
        }
      }
      if (replan) {
        // Outside the store's chain and every lock (S352): the latest canvas and a new walk decide the answer.
        const again = await planAdopt(chatId, frameId, { expectedWorkspaceId });
        return "error" in again ? again : { error: "changed", plan: again.plan };
      }
      if (!saved || !found) return outcome ?? { error: "io" };

      deps.broadcast({
        workspaceId,
        chatId: chat.id,
        revision: saved.revision,
        step: `app-adopt:${saved.revision}`,
      });
      pageLedger!.record({
        kind: "adopt",
        chatId: chat.id,
        workspaceId,
        workspaceRoot: real,
        appRoot,
        revision: saved.revision,
        n: plan.n,
        state: "adopted",
        original: {
          file: plan.original.file,
          route: plan.original.route,
          before: found.before,
          after,
          mode: found.mode,
          beforeDigest: pageDigest(found.before),
          afterDigest,
        },
        trashed: moved,
        frameIds: removedFrames.map((entry) => entry.id),
        // Exactly the keys `shownAppRoutes` and a redo's `redoneRoutes` carry (S248).
        routeKeys: [
          ...new Set(
            removedFrames.flatMap((entry) =>
              entry.appRoot !== undefined && entry.route !== undefined
                ? [appRouteKey(entry.appRoot, entry.route)]
                : [],
            ),
          ),
        ],
      });
      try {
        live.onDirectionAdopted?.();
      } catch {
        // Reporting never changes the Adopt.
      }
      // As ⌘D does: the original's page on screen, and the view fitted to it.
      const pageId = saved.frames.find((entry) => entry.id === plan.original.frameId)?.pageId;
      if (pageId && (await stillFraming(chat.id, workspaceId))) {
        const pages = designTurnPages({
          views: deps.views,
          chatId: chat.id,
          message: { selection: [], pageId },
        });
        const focusId = await pages.show(workspaceId, pageId, () =>
          stillFraming(chat.id, workspaceId),
        );
        if (focusId !== undefined && (await stillFraming(chat.id, workspaceId))) {
          deps.sendFocus?.(event, {
            chatId: chat.id,
            pageId,
            frameIds: [plan.original.frameId],
            focusId,
            own: true,
          });
        }
      }
      return {
        adopted: { original: plan.original.file, trashed: moved.map((entry) => entry.file) },
        originalFrameId: plan.original.frameId,
        removed: removedFrames.map((entry) => entry.id),
        revision: saved.revision,
        n: plan.n,
      };
    },
  );

  deps.handle(
    "designCanvas:designSystem",
    async (_event, request): Promise<DesignCanvasDesignSystemResult> => {
      if (!deps.enabled()) throw new Error(UNAVAILABLE);
      if (typeof request !== "object" || request === null || Array.isArray(request)) {
        throw new Error("Invalid design system request.");
      }
      const { chatId, appRoot } = request as { chatId?: unknown; appRoot?: unknown };
      assertDesignCanvasChatId(chatId);
      const unavailable = { error: "unavailable" } as const;
      const designMd = deps.designMd;
      if (!designMd?.enabled()) return unavailable;
      const chat = await deps.getChat(chatId);
      if (!chat || !attended(chat)) return unavailable;
      const root = await deps.workspaceRoot(chat);
      if (!root) return unavailable;
      const config = await readCanvasConfig(root);
      let app: string;
      try {
        app = await checkedAppRoot(
          root,
          appRoot === undefined
            ? ((await designMd.appRoots(root, { config })).roots[0] ?? ".")
            : appRoot,
        );
      } catch {
        return unavailable;
      }
      const state = await designMd.reader.read(root, await locateDesignMd(root, app, config), {
        report: false,
        componentRefs: { appRoot: app },
      });
      const componentRefsField =
        "componentRefs" in state && Array.isArray(state.componentRefs)
          ? { componentRefs: state.componentRefs }
          : {};
      if (state.status !== "ok") {
        return {
          status: state.status,
          appRoot: app,
          ...("path" in state ? { path: state.path } : {}),
          ...(state.status === "missing" ? { target: draftTarget(config, app) } : {}),
          ...componentRefsField,
        };
      }
      return {
        status: "ok",
        appRoot: app,
        path: state.path,
        hash: state.hash,
        tokens: state.tokens,
        components: state.components,
        prose: state.prose,
        ...componentRefsField,
        summary: state.summary,
        sections: state.sections,
        findings: state.findings.slice(0, DESIGN_SYSTEM_MAX_FINDINGS).map((finding) => ({
          severity: finding.severity,
          ...(finding.rule ? { rule: finding.rule } : {}),
          ...(finding.path ? { path: finding.path } : {}),
          message: finding.message,
        })),
      };
    },
  );

  // Replaces the set of workspace files whose changes reload this chat's frames.
  deps.handle("designCanvas:watch", async (_event, chatId, paths): Promise<void> => {
    if (!deps.enabled()) throw new Error(UNAVAILABLE);
    assertDesignCanvasChatId(chatId);
    if (!Array.isArray(paths) || !paths.every((entry) => typeof entry === "string")) {
      throw new Error("Invalid design file list.");
    }
    const chat = await deps.getChat(chatId);
    const root = canFrame(chat) ? await deps.workspaceRoot(chat) : null;
    if (!root) {
      deps.watcher.clear(chatId);
      return;
    }
    await deps.watcher.set(chatId, root, paths as string[]);
  });

  // Lets the person add a page or image from the chat's workspace. Only the
  // workspace-relative path comes back; the frame loads it through its grant.
  deps.handle(
    "designCanvas:pickFile",
    async (event, chatId, kind): Promise<DesignCanvasPickResult> => {
      if (!deps.enabled()) throw new Error(UNAVAILABLE);
      assertDesignCanvasChatId(chatId);
      if (kind !== "file" && kind !== "image") throw new Error("Invalid design file kind.");
      const chat = await deps.getChat(chatId);
      const root = canFrame(chat) ? await deps.workspaceRoot(chat) : null;
      if (!root) return { error: "unavailable" };
      const chosen = await deps.pickFile(event, {
        defaultPath: root,
        kind,
        filters: [{ name: PICK_FILTER_NAMES[kind], extensions: [...PICK_EXTENSIONS[kind]] }],
      });
      if (chosen === null) return { cancelled: true };
      return validatePickedFile(root, chosen, kind);
    },
  );

  // Saves one frame as a picture, a PDF or its original file, wherever the
  // person chooses. The frame is read from the stored canvas, never from the
  // renderer, so only a page this chat really shows can be exported.
  deps.handle(
    "designCanvas:export",
    async (event, chatId, frameId, format, theme): Promise<DesignCanvasExportResult> => {
      if (!deps.enabled()) throw new Error(UNAVAILABLE);
      assertDesignCanvasChatId(chatId);
      if (typeof frameId !== "string" || frameId.length === 0 || frameId.length > 128) {
        throw new Error("Invalid design frame.");
      }
      if (!(DESIGN_EXPORT_FORMATS as readonly unknown[]).includes(format))
        throw new Error("Invalid export format.");
      const kind = format as DesignExportFormat;
      const chat = await deps.getChat(chatId);
      if (!chat || !attended(chat)) return { error: "unavailable" };
      const { doc } = await deps.store.get(chat.id, { workspaceId: designCanvasWorkspaceOf(chat) });
      const frame = doc.frames.find((entry) => entry.id === frameId);
      if (!frame || !designExportFormats(frame).includes(kind)) return { error: "unavailable" };

      // A live app or component card frame is drawn from its running server, on the default session
      // (D18, S396). Everything is checked before the Save dialog opens, and the
      // address is main's own: the renderer never names a URL.
      if (frame.kind === "app" || frame.kind === "component") {
        const live = deps.appFrames;
        if (!live || !live.enabled()) return { error: "live-off" };
        if (
          !live.renderApp ||
          (kind !== "png" && kind !== "pdf") ||
          typeof frame.appRoot !== "string" ||
          !frame.viewport
        ) {
          return { error: "unavailable" };
        }
        if (
          frame.kind === "component" &&
          (typeof frame.componentFile !== "string" || typeof frame.exportName !== "string")
        ) {
          return { error: "unavailable" };
        }
        const resolveOrigin = (wsId: string) =>
          frame.kind === "component"
            ? runningBoardOrigin(live, wsId, frame.appRoot!)
            : runningAppOrigin(live, wsId, frame.appRoot!);
        const framePath =
          frame.kind === "component"
            ? componentCardPath(frame.componentFile!, frame.exportName!)
            : (frame.route ?? "/");
        const origin = await resolveOrigin(designCanvasWorkspaceOf(chat));
        if (!origin) return { error: "app-not-running" };
        const destination = await deps.saveFile(event, {
          defaultPath: designExportFileName(frame, kind),
          filters: [EXPORT_FILTERS[kind]],
        });
        if (destination === null) return { canceled: true };
        // The dialog can stay open a long time: the server may have stopped, or
        // another server taken its port. Only the same server, still running here, is drawn.
        const current = await deps.getChat(chat.id);
        if (!current || !attended(current) || !live.enabled()) return { error: "unavailable" };
        const stillRunning = await resolveOrigin(designCanvasWorkspaceOf(current));
        if (stillRunning !== origin) return { error: "app-not-running" };
        try {
          const bytes = await live.renderApp({
            url: `${origin}${framePath}`,
            origin,
            width: frame.viewport.width,
            height: frame.viewport.height,
            format: kind,
            ...(frame.colorScheme ? { colorScheme: frame.colorScheme } : {}),
          });
          await fs.writeFile(destination, bytes);
        } catch {
          return { error: "failed" };
        }
        return { saved: true };
      }

      let url: string;
      let source: string | null = null;
      if (frame.kind === "artifact") {
        const owner = await artifactOwner(chat, frame);
        if (!frame.mediaId || owner === null) return { error: "unavailable" };
        if (kind === "source") {
          try {
            const result = await deps.exportArtifactSource(event, owner, frame.mediaId);
            return result.saved ? { saved: true } : { canceled: true };
          } catch {
            return { error: "failed" };
          }
        }
        // The theme is the renderer's and untrusted; the preview reads only what it knows, and only for a dark frame.
        const preview = await deps.artifactPreview(
          owner,
          frame.mediaId,
          frame.dark ? theme : undefined,
        );
        if (!preview) return { error: "missing" };
        url = preview.src;
      } else {
        // Workspace files go out only while the chat may still frame its folder.
        const root = canFrame(chat) ? await deps.workspaceRoot(chat) : null;
        if (!root || !frame.path) return { error: "unavailable" };
        const resolved = await resolveDesignFile(
          root,
          frame.path.split("/").map(encodeURIComponent).join("/"),
        );
        if (!resolved.ok) return { error: "missing" };
        source = resolved.absolute;
        url = withDesignTweakQuery(
          designUrl(deps.grants.issue(chat.id, root), frame.path),
          designTweakState(frame),
        );
      }

      const name = designExportFileName(frame, kind);
      const extension = path.extname(name).slice(1).toLowerCase();
      const destination = await deps.saveFile(event, {
        defaultPath: name,
        filters:
          kind === "source"
            ? [{ name: "Original file", extensions: extension ? [extension] : [] }]
            : [EXPORT_FILTERS[kind]],
      });
      if (destination === null) return { canceled: true };
      try {
        if (kind === "source") {
          await fs.copyFile(source!, destination);
        } else {
          const bytes = await deps.renderFrame({
            url,
            width: designExportWidth(frame),
            format: kind,
            ...(frame.paper ? { paper: frame.paper } : {}),
            ...(frame.printMode ? { printMode: frame.printMode } : {}),
          });
          await fs.writeFile(destination, bytes);
        }
      } catch {
        return { error: "failed" };
      }
      return { saved: true };
    },
  );

  // The Code tab: a page's file (read, never written) or an artifact's HTML,
  // cut at 512 KiB. Like export, a workspace file is read only while the
  // chat may still frame its folder.
  deps.handle(
    "designCanvas:source",
    async (_event, chatId, frameId): Promise<DesignCanvasSourceResult> => {
      if (!deps.enabled()) throw new Error(UNAVAILABLE);
      assertDesignCanvasChatId(chatId);
      if (typeof frameId !== "string" || frameId.length === 0 || frameId.length > 128) {
        throw new Error("Invalid design frame.");
      }
      const chat = await deps.getChat(chatId);
      if (!chat || !attended(chat)) return { error: "unavailable" };
      const { doc } = await deps.store.get(chat.id, { workspaceId: designCanvasWorkspaceOf(chat) });
      const frame = doc.frames.find((entry) => entry.id === frameId);
      if (frame?.kind === "artifact" && frame.mediaId) {
        const owner = await artifactOwner(chat, frame);
        if (owner === null) return { error: "unavailable" };
        const html = await deps.artifactHtml(owner, frame.mediaId).catch(() => undefined);
        if (html === undefined) return { error: "missing" };
        const bytes = Buffer.from(html, "utf8");
        const truncated = bytes.length > DESIGN_SOURCE_MAX_BYTES;
        return {
          text: truncated ? bytes.subarray(0, DESIGN_SOURCE_MAX_BYTES).toString("utf8") : html,
          truncated,
        };
      }
      if (
        frame?.kind === "component" &&
        typeof frame.appRoot === "string" &&
        typeof frame.componentFile === "string"
      ) {
        if (!isAppRoot(frame.appRoot) || !isComponentCanvasFile(frame.componentFile))
          return { error: "unavailable" };
        const root = canFrame(chat) ? await deps.workspaceRoot(chat) : null;
        if (!root) return { error: "unavailable" };
        try {
          const wsReal = await fs.realpath(root);
          const relSegments = [
            ...(frame.appRoot === "." ? [] : frame.appRoot.split("/")),
            ...frame.componentFile.split("/"),
          ];
          let cursor = wsReal;
          for (const seg of relSegments) {
            cursor = path.join(cursor, seg);
            const st = await fs.lstat(cursor);
            if (st.isSymbolicLink()) return { error: "missing" };
          }
          const fileReal = await fs.realpath(cursor);
          if (!isPathInside(wsReal, fileReal) || fileReal === wsReal) return { error: "missing" };
          // macOS `O_NOFOLLOW_ANY` (0x20000000 from <sys/fcntl.h>) refuses symlinks on any path segment; Linux falls back to `O_NOFOLLOW` after per-segment lstat above.
          const DARWIN_O_NOFOLLOW_ANY = 0x20000000;
          const noFollow =
            process.platform === "darwin" ? DARWIN_O_NOFOLLOW_ANY : (fsConstants.O_NOFOLLOW ?? 0);
          const handle = await fs.open(fileReal, fsConstants.O_RDONLY | noFollow);
          try {
            const stat = await handle.stat();
            if (!stat.isFile()) return { error: "missing" };
            const buffer = Buffer.alloc(DESIGN_SOURCE_MAX_BYTES + 1);
            const { bytesRead } = await handle.read(buffer, 0, buffer.length, 0);
            const truncated = bytesRead > DESIGN_SOURCE_MAX_BYTES;
            return {
              text: buffer
                .subarray(0, Math.min(bytesRead, DESIGN_SOURCE_MAX_BYTES))
                .toString("utf8"),
              truncated,
            };
          } finally {
            await handle.close();
          }
        } catch {
          return { error: "missing" };
        }
      }
      if (frame?.kind !== "file" || !frame.path) return { error: "unavailable" };
      const root = canFrame(chat) ? await deps.workspaceRoot(chat) : null;
      if (!root) return { error: "unavailable" };
      const resolved = await resolveDesignFile(
        root,
        frame.path.split("/").map(encodeURIComponent).join("/"),
      );
      if (!resolved.ok) return { error: "missing" };
      try {
        const handle = await fs.open(resolved.absolute, "r");
        try {
          const buffer = Buffer.alloc(DESIGN_SOURCE_MAX_BYTES + 1);
          const { bytesRead } = await handle.read(buffer, 0, buffer.length, 0);
          const truncated = bytesRead > DESIGN_SOURCE_MAX_BYTES;
          return {
            text: buffer.subarray(0, Math.min(bytesRead, DESIGN_SOURCE_MAX_BYTES)).toString("utf8"),
            truncated,
          };
        } finally {
          await handle.close();
        }
      } catch {
        return { error: "missing" };
      }
    },
  );

  // Phase 4a (S120, S143): a page-reported source, resolved inside the frame's
  // app root (or the workspace, for a `ws:` stamp or a design page's stamp).
  // Flag-gated, for an attended chat in design mode, and only for an app or
  // file frame of the chat's own canvas.
  deps.handle(
    "designCanvas:elementSource",
    async (_event, chatId, request): Promise<DesignCanvasElementSourceResult> => {
      if (!deps.enabled()) throw new Error(UNAVAILABLE);
      const unavailable = { error: "unavailable" } as const;
      const asked = await liveChat(chatId);
      if (!asked) return unavailable;
      const raw =
        typeof request === "object" && request !== null
          ? (request as Record<string, unknown>)
          : null;
      if (
        !raw ||
        typeof raw.frameId !== "string" ||
        raw.frameId.length === 0 ||
        raw.frameId.length > 128
      )
        return unavailable;
      if (typeof raw.path !== "string" || raw.path.length === 0 || raw.path.length > 1024)
        return unavailable;
      if (raw.line !== undefined && typeof raw.line !== "number") return unavailable;
      const { doc } = await deps.store.get(asked.chat.id, { workspaceId: asked.workspaceId });
      const frame = doc.frames.find((entry) => entry.id === raw.frameId);
      if (!frame || (frame.kind !== "app" && frame.kind !== "component" && frame.kind !== "file"))
        return unavailable;
      if ((frame.kind === "app" || frame.kind === "component") && frame.appRoot === undefined)
        return unavailable;
      const root = await deps.workspaceRoot(asked.chat);
      if (!root) return unavailable;
      // A design page's stamp is relative to the workspace, which is its root.
      // An app or component frame's page may claim a workspace base, which counts only for a
      // design app main finds on disk (S166): resolveElementSource decides.
      return resolveElementSource(root, {
        appRoot: frame.kind === "app" || frame.kind === "component" ? frame.appRoot! : ".",
        path: raw.path,
        ...(typeof raw.line === "number" ? { line: raw.line } : {}),
        ...((frame.kind === "app" || frame.kind === "component") && raw.base === "workspace"
          ? { base: "workspace" as const }
          : {}),
      });
    },
  );

  // Phase 4b (S162, S181): a live app frame's page or load error, for
  // canvas_read. Flag-gated, for an app frame of the chat's own canvas on the
  // route it reports. Main resolves the page's `at` itself and keeps only what
  // it found; a run that changed while it looked drops the report.
  // Each frame's reports are numbered as they arrive, before any await, so a
  // report still resolving its source never lands over a newer one (a clear included).
  const frameErrorTurns = new Map<string, number>();
  let frameErrorTurn = 0;
  deps.handle(
    "designCanvas:appFrameError",
    async (_event, chatId, request): Promise<"ok" | { error: "unavailable" }> => {
      if (!deps.enabled()) throw new Error(UNAVAILABLE);
      const unavailable = { error: "unavailable" } as const;
      const report = parseAppFrameErrorReport(request);
      if (!report) return unavailable;
      const turnKey = `${typeof chatId === "string" ? chatId : ""}\u0000${report.frameId}`;
      const turn = ++frameErrorTurn;
      frameErrorTurns.set(turnKey, turn);
      try {
        return await recordFrameError(chatId, report, () => frameErrorTurns.get(turnKey) === turn);
      } finally {
        if (frameErrorTurns.get(turnKey) === turn) frameErrorTurns.delete(turnKey);
      }
    },
  );
  async function recordFrameError(
    chatId: unknown,
    report: NonNullable<ReturnType<typeof parseAppFrameErrorReport>>,
    latest: () => boolean,
  ): Promise<"ok" | { error: "unavailable" }> {
    const unavailable = { error: "unavailable" } as const;
    const asked = await liveChat(chatId);
    const errors = asked?.live.errors;
    if (!asked || !errors) return unavailable;
    const { workspaceId } = asked;
    const { doc } = await deps.store.get(asked.chat.id, { workspaceId });
    const frame = doc.frames.find((entry) => entry.id === report.frameId);
    const frameRouteOf = (f: DesignFrame | undefined): string | null => {
      if (!f || f.appRoot === undefined) return null;
      if (f.kind === "app") return f.route ?? "/";
      if (f.kind === "component" && f.componentFile && f.exportName)
        return componentCardPath(f.componentFile, f.exportName);
      return null;
    };
    const expectedRoute = frameRouteOf(frame);
    if (!frame || expectedRoute === null || expectedRoute !== report.route) return unavailable;
    const isBoard = frame.kind === "component";
    const appRoot = frame.appRoot!;
    if (!latest()) return "ok";
    if (report.error === null) {
      errors.report(workspaceId, frame.id, {
        route: report.route,
        server: isBoard ? "board" : "app",
        error: null,
      });
      return "ok";
    }
    const { origin, message, at, more } = report.error;
    const readRun = () =>
      isBoard
        ? (errors.boardRunOf?.(workspaceId, appRoot) ?? null)
        : errors.runOf(workspaceId, appRoot);
    const run = readRun();
    let source: string | undefined;
    if (at) {
      const root = await deps.workspaceRoot(asked.chat);
      const found = root
        ? await resolveElementSource(root, {
            appRoot,
            path: at.path,
            ...(at.line !== undefined ? { line: at.line } : {}),
          }).catch(() => null)
        : null;
      if (found) source = found.line !== undefined ? `${found.path}:${found.line}` : found.path;
    }
    if (run === null) return "ok";
    // The canvas may have moved or removed the frame while the source resolved (PR #1015 review).
    const now = (await deps.store.get(asked.chat.id, { workspaceId })).doc.frames.find(
      (entry) => entry.id === frame.id,
    );
    if (
      !now ||
      now.kind !== frame.kind ||
      now.appRoot !== appRoot ||
      frameRouteOf(now) !== report.route
    )
      return "ok";
    if (readRun() !== run || !latest()) return "ok";
    errors.report(workspaceId, frame.id, {
      route: report.route,
      server: isBoard ? "board" : "app",
      error: {
        origin,
        message,
        ...(source ? { source } : {}),
        ...(more !== undefined && more > 0 ? { more } : {}),
        appRoot,
      },
    });
    return "ok";
  }

  // Phase 4a (S127): design_point_used, after the action happened. Flag-gated,
  // for an attended chat in design mode, with nothing but a named action.
  // Anything else is dropped silently, and it never answers.
  deps.handle("designCanvas:pointUsed", async (_event, chatId, request): Promise<void> => {
    const raw =
      typeof request === "object" && request !== null && !Array.isArray(request)
        ? (request as Record<string, unknown>)
        : null;
    if (
      !raw ||
      Object.keys(raw).length !== 1 ||
      !DESIGN_POINT_ACTIONS.includes(raw.action as DesignPointAction)
    )
      return;
    const asked = await liveChat(chatId).catch(() => null);
    asked?.live.onPointUsed?.(raw.action as DesignPointAction);
  });

  // Phase 5a (S227, N4): design_drift_checked, once per completed check the
  // person started. Flag-gated, for an attended design-mode chat in a
  // workspace folder, with nothing but a whole count from 0 to 10 000, which
  // leaves main only as its bucket. Anything else answers unavailable.
  deps.handle(
    "designCanvas:driftChecked",
    async (_event, chatId, request): Promise<void | { error: "unavailable" }> => {
      const unavailable = { error: "unavailable" } as const;
      const raw =
        typeof request === "object" && request !== null && !Array.isArray(request)
          ? (request as Record<string, unknown>)
          : null;
      const count = raw?.count;
      if (
        !raw ||
        Object.keys(raw).length !== 1 ||
        typeof count !== "number" ||
        !Number.isInteger(count) ||
        count < 0 ||
        count > 10_000
      ) {
        return unavailable;
      }
      const asked = await liveChat(chatId).catch(() => null);
      if (!asked || !asked.live.onDriftChecked) return unavailable;
      if (!(await deps.workspaceRoot(asked.chat))) return unavailable;
      asked.live.onDriftChecked(countBucket(count));
    },
  );

  // Editing a page's words in place: a plain text change is written into the
  // page's own file, only where its old words are found exactly once (see
  // text-edit.ts). Like export, the frame comes from the stored canvas and the
  // file is written only while the chat may still frame its folder. The canvas
  // already shows the new words, or reloads the page itself, so the watcher
  // does not report this write back to it.
  /**
   * Rewrites a page frame's file with `plan`, one write per file at a time.
   * Like export, the frame comes from the stored canvas and the file is
   * written only while the chat may still frame its folder. The canvas
   * already shows the change, or reloads the page itself, so the watcher does
   * not report this write back to it.
   */
  async function rewriteFrameFile<T extends { ok: true; source: string }>(
    chatId: string,
    frameId: string,
    plan: (
      source: string,
      framePath: string,
    ) => T | { ok: false; reason: DesignCanvasFileRewriteFailure },
  ): Promise<T | { ok: false; reason: DesignCanvasFileRewriteFailure }> {
    const chat = await deps.getChat(chatId);
    if (!chat || !attended(chat)) return { ok: false, reason: "unavailable" };
    const { doc } = await deps.store.get(chat.id, { workspaceId: designCanvasWorkspaceOf(chat) });
    const frame = doc.frames.find((entry) => entry.id === frameId);
    if (frame?.kind !== "file" || !frame.path) return { ok: false, reason: "unavailable" };
    const root = canFrame(chat) ? await deps.workspaceRoot(chat) : null;
    if (!root) return { ok: false, reason: "unavailable" };
    const resolved = await resolveDesignFile(
      root,
      frame.path.split("/").map(encodeURIComponent).join("/"),
    );
    if (!resolved.ok) return { ok: false, reason: "missing" };
    if (!resolved.mimeType.startsWith("text/html")) return { ok: false, reason: "unavailable" };
    const framePath = frame.path;
    // One edit of a file at a time, so two quick edits each plan from what the other wrote.
    return withFileLock(resolved.absolute, async () => {
      let source: string;
      try {
        source = await fs.readFile(resolved.absolute, "utf8");
      } catch {
        return { ok: false as const, reason: "missing" as const };
      }
      const planned = plan(source, framePath);
      if (!planned.ok) return planned;
      const next = planned.source;
      // Another writer (an editor, Aiden) may have changed the file since it was read.
      const current = await fs.readFile(resolved.absolute, "utf8").catch(() => null);
      if (current === null) return { ok: false as const, reason: "missing" as const };
      if (current !== source) return { ok: false as const, reason: "changed" as const };
      const settle = deps.watcher.ownWrite(chat.id, framePath, next);
      let written: Awaited<ReturnType<typeof replaceWorkspaceText>> = "failed";
      try {
        written = await replaceWorkspaceText(resolved.absolute, next, source);
      } finally {
        settle(written === "written");
      }
      if (written === "written") {
        tweakDefaultsUndo.delete(`${chat.id}\n${frameId}`);
        return planned;
      }
      return {
        ok: false as const,
        reason: written === "changed" ? ("changed" as const) : ("missing" as const),
      };
    });
  }

  // Editing a page's words in place: a plain text change is written into the
  // page's own file, only where its old words are found exactly once (see
  // text-edit.ts).
  deps.handle(
    "designCanvas:editText",
    async (_event, chatId, frameId, changes, stamp): Promise<DesignCanvasEditTextResult> => {
      if (!deps.enabled()) throw new Error(UNAVAILABLE);
      assertDesignCanvasChatId(chatId);
      if (typeof frameId !== "string" || frameId.length === 0 || frameId.length > 128) {
        throw new Error("Invalid design frame.");
      }
      const parsed = parseTextChanges(changes);
      if (!parsed) throw new Error("Invalid text change.");
      if (stamp !== undefined && (typeof stamp !== "string" || stamp.length > 1024))
        throw new Error("Invalid stamp.");
      const result = await rewriteFrameFile(chatId, frameId, (source, framePath) => {
        const plan = planDesignTextEdit(source, parsed, {
          stamp: stamp as string | undefined,
          path: framePath,
        });
        return plan.ok ? { ok: true as const, source: plan.source } : plan;
      });
      return result.ok ? { ok: true } : (result as DesignCanvasEditTextResult);
    },
  );

  // Tweaks' Make default: the frame's values become the page's defaults in
  // its file (see bakeDesignTweakDefaults). A text control's words change in
  // its marked elements, or where they stand once in the page; any that
  // can't be placed are listed in `kept` and left as they were, for the
  // frame to keep. Undo puts back the file as it was, while nothing else
  // has changed it since.
  deps.handle(
    "designCanvas:bakeTweaks",
    async (_event, chatId, frameId, values): Promise<DesignCanvasBakeTweaksResult> => {
      if (!deps.enabled()) throw new Error(UNAVAILABLE);
      assertDesignCanvasChatId(chatId);
      if (typeof frameId !== "string" || frameId.length === 0 || frameId.length > 128) {
        throw new Error("Invalid design frame.");
      }
      const tweaks = parseDesignTweakValues(values);
      if (values !== undefined && values !== null && !tweaks)
        throw new Error("Invalid tweak values.");
      let before = "";
      const result = await rewriteFrameFile<{
        ok: true;
        source: string;
        written: Record<string, string>;
        previous: Record<string, string>;
        kept: string[];
      }>(chatId, frameId, (source) => {
        const baked = bakeDesignTweakDefaults(source, tweaks);
        if (baked.ok) before = source;
        return baked;
      });
      if (!result.ok) return result;
      const undoId = randomUUID();
      const key = `${chatId}\n${frameId}`;
      tweakDefaultsUndo.delete(key);
      tweakDefaultsUndo.set(key, { id: undoId, before, after: digest(result.source) });
      while (tweakDefaultsUndo.size > TWEAK_UNDO_LIMIT)
        tweakDefaultsUndo.delete(tweakDefaultsUndo.keys().next().value as string);
      return {
        ok: true,
        written: result.written,
        previous: result.previous,
        kept: result.kept,
        undoId,
      };
    },
  );

  deps.handle(
    "designCanvas:undoBakeTweaks",
    async (_event, chatId, frameId, undoId): Promise<DesignCanvasEditTextResult> => {
      if (!deps.enabled()) throw new Error(UNAVAILABLE);
      assertDesignCanvasChatId(chatId);
      if (typeof frameId !== "string" || frameId.length === 0 || frameId.length > 128) {
        throw new Error("Invalid design frame.");
      }
      if (typeof undoId !== "string" || undoId.length === 0 || undoId.length > 64)
        throw new Error("Invalid undo.");
      const key = `${chatId}\n${frameId}`;
      const saved = tweakDefaultsUndo.get(key);
      if (!saved) return { ok: false, reason: "unchanged" };
      // An older Make default's Undo: a later one has changed the file since.
      if (saved.id !== undoId) return { ok: false, reason: "changed" };
      const result = await rewriteFrameFile(chatId, frameId, (source) =>
        digest(source) === saved.after
          ? { ok: true as const, source: saved.before }
          : { ok: false as const, reason: "changed" as const },
      );
      return result.ok ? { ok: true } : (result as DesignCanvasEditTextResult);
    },
  );

  // Snapshots a frame's rectangle of the asking window's own page, so a frame
  // that leaves the live set keeps a picture instead of going blank. A window
  // can only ever capture itself.
  deps.handle("designCanvas:capture", async (event, rect): Promise<DesignCanvasCaptureResult> => {
    if (!deps.enabled()) throw new Error(UNAVAILABLE);
    const area = clampCaptureRect(rect, deps.windowFor(event));
    if (!area) return { error: "unavailable" };
    try {
      let image = await area.window.capturePage(area.rect);
      if (image.isEmpty()) return { error: "unavailable" };
      const { width, height } = image.getSize();
      const longest = Math.max(width, height);
      if (longest > DESIGN_CAPTURE_MAX_SIDE) {
        const ratio = DESIGN_CAPTURE_MAX_SIDE / longest;
        image = image.resize({
          width: Math.max(1, Math.round(width * ratio)),
          height: Math.max(1, Math.round(height * ratio)),
          quality: "good",
        });
      }
      return { dataUrl: image.toDataURL() };
    } catch {
      // The window closed or the page navigated mid-capture: the frame keeps its old picture.
      return { error: "unavailable" };
    }
  });

  // Copy as image (4c, S194): the asking window's own page inside `rect`
  // (CSS pixels) goes to the clipboard. The picture never comes back to the
  // renderer and nothing is written to disk.
  deps.handle(
    "designCanvas:copyImage",
    async (event, rect): Promise<DesignCanvasCopyImageResult> => {
      if (!deps.enabled()) throw new Error(UNAVAILABLE);
      const write = deps.writeClipboardImage;
      if (!write || !deps.appFrames?.enabled()) return { error: "unavailable" };
      const area = clampCaptureRect(rect, deps.windowFor(event));
      if (!area) return { error: "unavailable" };
      try {
        const captured = await area.window.capturePage(area.rect);
        if (captured.isEmpty()) return { error: "unavailable" };
        const image = shrinkTo(captured, DESIGN_COPY_IMAGE_MAX_SIDE);
        const { width, height } = image.getSize();
        write(image);
        return { ok: true, width, height };
      } catch {
        // The window closed or the page navigated mid-capture.
        return { error: "unavailable" };
      }
    },
  );

  // ── 6c (S443, S444, B1, M4, M5, m1, m2): offscreen component card snapshots ──
  const snapshotSenders = new WeakMap<object, { id: number; resets: number }>();
  let nextSnapshotSenderId = 1;
  const registerSnapshotSender = (
    event: Event,
  ): { senderId: number; sameWindow: () => boolean } => {
    const sender = deps.senderOf?.(event);
    if (!sender || typeof sender !== "object") {
      return { senderId: 0, sameWindow: () => true };
    }
    let entry = snapshotSenders.get(sender);
    if (!entry) {
      entry = { id: nextSnapshotSenderId, resets: 0 };
      nextSnapshotSenderId += 1;
      snapshotSenders.set(sender, entry);
    }
    const held = entry;
    const resets = held.resets;
    // `createSenderResets` replaces the same key per sender idempotently.
    deps.whenSenderResets?.(event, "componentSnapshots", () => {
      held.resets += 1;
      deps.appFrames?.componentSnapshots?.cancelSender(held.id);
    });
    return { senderId: held.id, sameWindow: () => held.resets === resets };
  };

  deps.handle(
    "designCanvas:captureComponentSnapshot",
    async (event, chatId, frameId): Promise<ComponentSnapshotResult> => {
      if (!deps.enabled()) throw new Error(UNAVAILABLE);
      if (typeof frameId !== "string" || frameId.length === 0 || frameId.length > 128) {
        throw new Error("Invalid design frame.");
      }
      if (!deps.appFrames || !deps.appFrames.enabled()) return { error: "live-off" };
      // Capture sender and reset counter before the first await (matching stylesWatch),
      // so a reload/navigation during any await never enqueues an orphaned capture.
      const { senderId, sameWindow } = registerSnapshotSender(event);
      const asked = await liveChat(chatId);
      if (!sameWindow()) return { error: "canceled" };
      if (!asked) return { error: "unavailable" };
      const queue = asked.live.componentSnapshots;
      if (!queue) return { error: "unavailable" };

      const { doc } = await deps.store.get(asked.chat.id, { workspaceId: asked.workspaceId });
      if (!sameWindow()) return { error: "canceled" };
      const frame = doc.frames.find((entry) => entry.id === frameId);
      if (
        !frame ||
        frame.kind !== "component" ||
        !isAppRoot(frame.appRoot) ||
        !isComponentCanvasFile(frame.componentFile) ||
        !isComponentExportName(frame.exportName) ||
        !frame.viewport ||
        !isComponentViewportWidth(frame.viewport.width) ||
        !isComponentViewportHeight(frame.viewport.height)
      ) {
        return { error: "unavailable" };
      }

      const appRoot = frame.appRoot;
      const viewport = { width: frame.viewport.width, height: frame.viewport.height };
      const origin = await runningBoardOrigin(asked.live, asked.workspaceId, appRoot);
      if (!sameWindow()) return { error: "canceled" };
      if (!origin) return { error: "app-not-running" };
      const appScheme = (await asked.live.effectiveAppScheme?.()) ?? "light";
      if (!sameWindow()) return { error: "canceled" };
      if (!(await stillFraming(asked.chat.id, asked.workspaceId))) return { error: "unavailable" };
      if (!sameWindow()) return { error: "canceled" };

      const cardPath = componentCardPath(frame.componentFile, frame.exportName);
      return queue.enqueue({
        workspaceId: asked.workspaceId,
        appRoot,
        frameId: frame.id,
        senderId,
        origin,
        url: `${origin}${cardPath}`,
        width: viewport.width,
        height: viewport.height,
        appScheme,
        ...(frame.colorScheme ? { colorScheme: frame.colorScheme } : {}),
        verifyRunning: async () => {
          if (!asked.live.enabled()) return "unavailable";
          if (!(await stillFraming(asked.chat.id, asked.workspaceId))) return "unavailable";
          return (await runningBoardOrigin(asked.live, asked.workspaceId, appRoot)) === origin
            ? "ok"
            : "app-not-running";
        },
        beforeRender: async () => {
          await asked.live.clearSettled?.(origin).catch(() => undefined);
        },
      });
    },
  );

  deps.handle(
    "designCanvas:cancelComponentSnapshots",
    async (event, chatId, frameIds): Promise<boolean> => {
      if (!deps.enabled()) throw new Error(UNAVAILABLE);
      let ids: ReadonlySet<string> | undefined;
      if (frameIds !== undefined) {
        if (
          !Array.isArray(frameIds) ||
          frameIds.length > 64 ||
          !frameIds.every(
            (id): id is string => typeof id === "string" && id.length > 0 && id.length <= 128,
          )
        ) {
          throw new Error("Invalid design frame.");
        }
        ids = new Set(frameIds);
      }
      if (!deps.appFrames?.enabled() || !deps.appFrames.componentSnapshots) return false;
      const { senderId, sameWindow } = registerSnapshotSender(event);
      const asked = await liveChat(chatId);
      if (!sameWindow() || !asked || !asked.live.componentSnapshots) return false;
      asked.live.componentSnapshots.cancelFrames(asked.workspaceId, senderId, ids);
      return true;
    },
  );
}

function shrinkTo(image: DesignCanvasCaptureImage, maxSide: number): DesignCanvasCaptureImage {
  const { width, height } = image.getSize();
  const longest = Math.max(width, height);
  if (longest <= maxSide) return image;
  const ratio = maxSide / longest;
  return image.resize({
    width: Math.max(1, Math.round(width * ratio)),
    height: Math.max(1, Math.round(height * ratio)),
    quality: "good",
  });
}

function clampCaptureRect(
  rect: unknown,
  window: DesignCanvasCaptureWindow | null,
): {
  window: DesignCanvasCaptureWindow;
  rect: { x: number; y: number; width: number; height: number };
} | null {
  if (!window || !rect || typeof rect !== "object") return null;
  const { x, y, width, height } = rect as Record<string, unknown>;
  const numbers = [x, y, width, height];
  if (!numbers.every((value) => typeof value === "number" && Number.isFinite(value))) return null;
  // The page measures in CSS pixels; the capture takes window points.
  const zoom = window.getZoomFactor?.() ?? 1;
  const scale = Number.isFinite(zoom) && zoom > 0 ? zoom : 1;
  const [left, top, w, h] = (numbers as number[]).map((value) => value * scale);
  if (w! <= 0 || h! <= 0) return null;
  const [contentWidth = 0, contentHeight = 0] = window.getContentSize();
  const x0 = Math.max(0, Math.floor(left!));
  const y0 = Math.max(0, Math.floor(top!));
  const x1 = Math.min(contentWidth, Math.ceil(left! + w!));
  const y1 = Math.min(contentHeight, Math.ceil(top! + h!));
  if (x1 <= x0 || y1 <= y0) return null;
  return { window, rect: { x: x0, y: y0, width: x1 - x0, height: y1 - y0 } };
}

async function validatePickedFile(
  root: string,
  chosen: string,
  kind: DesignCanvasPickKind,
): Promise<DesignCanvasPickResult> {
  const extension = path.extname(chosen).slice(1).toLowerCase();
  if (!PICK_EXTENSIONS[kind].includes(extension)) return { error: "unsupported" };
  let realRoot: string;
  let realChosen: string;
  try {
    realRoot = await fs.realpath(root);
    realChosen = await fs.realpath(chosen);
  } catch {
    return { error: "outside-workspace" };
  }
  if (!isPathInside(realRoot, realChosen, { allowRoot: false }))
    return { error: "outside-workspace" };
  // A link inside the folder may name a file of another type.
  if (!PICK_EXTENSIONS[kind].includes(path.extname(realChosen).slice(1).toLowerCase())) {
    return { error: "unsupported" };
  }
  const relative = path.relative(realRoot, realChosen).split(path.sep).join("/");
  // Hidden folders are never served, so a frame there could never load.
  if (!isDesignRelativePath(relative)) return { error: "outside-workspace" };
  const resolved = await resolveDesignFile(
    realRoot,
    relative.split("/").map(encodeURIComponent).join("/"),
  );
  if (resolved.ok) return { path: relative };
  return resolved.status === 413 ? { error: "unsupported" } : { error: "outside-workspace" };
}

function parseTextChanges(value: unknown): DesignTextChange[] | null {
  if (!Array.isArray(value) || value.length === 0 || value.length > DESIGN_TEXT_EDIT_LIMITS.changes)
    return null;
  const changes: DesignTextChange[] = [];
  for (const entry of value) {
    if (!entry || typeof entry !== "object") return null;
    const { before, after } = entry as Record<string, unknown>;
    if (typeof before !== "string" || typeof after !== "string") return null;
    if (
      before.length > DESIGN_TEXT_EDIT_LIMITS.chars ||
      after.length > DESIGN_TEXT_EDIT_LIMITS.chars
    )
      return null;
    changes.push({ before, after });
  }
  return changes;
}
