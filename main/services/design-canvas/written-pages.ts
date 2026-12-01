// Route files Aiden writes in a workspace web app (`app/pricing/page.tsx`) or
// design app (`design-app/src/routes/pricing.tsx`) land on the canvas by
// themselves as `app` frames: read by path alone, with one app snapshot and
// canvas.json read per turn and no disk walk, at most 12 a turn, never a route
// the person took off the canvas (3b, S83; Phase 7, S382).
//
// v1's automatic placement of `design/*.html` pages was deleted in Phase 7
// (S114, S382). Static `file` frames placed manually (`Add ▸ File…` or
// `canvas_place_frame kind: "file"`) still get edit-time check reports via
// `writtenPagePath` and `routeWrittenFile({ inspectPage })`.

import type { DesignAppsSnapshot, FrameworkId } from "../../../renderer/shared/design-app.js";
import { APP_DEFAULT_VIEWPORT, appFrameBox, fitAppScale } from "../../../renderer/shared/design-canvas/app-frame.js";
import { fillRoute, isConcreteRoute, patternParams } from "../../../renderer/shared/design-canvas/app-routes.js";
import { canvasView } from "../../../renderer/shared/design-canvas/canvas-summary.js";
import { directionPathOf, isOriginalPath, pagePath } from "../../../renderer/shared/design-canvas/app-directions.js";
import { placeAppVariant, variantRootOf } from "../../../renderer/shared/design-canvas/app-variants.js";
import { placeFrame, refitGroups } from "../../../renderer/shared/design-canvas/placement.js";
import {
  COMPONENT_DEFAULT_VIEWPORT,
  COMPONENT_FRAME_LIMITS,
  componentCardKey,
  componentFrameBox,
  isComponentCanvasFile,
} from "../../../renderer/shared/design-canvas/component-frame.js";
import { parseProducedFile } from "../../../renderer/shared/produced-file.js";
import { deletePage } from "../../../renderer/shared/design-canvas/pages.js";
import {
  addChatPage,
  chatsOnPage,
  ChatPagesFullError,
  claimPage,
  landedPageId,
  withLazyClaim,
  chatsOnCanvas,
  withoutGoneClaims,
  type IsChatLive,
} from "../../../renderer/shared/design-canvas/chat-pages.js";
import {
  appRouteKey,
  DESIGN_CANVAS_LIMITS,
  framesOnPage,
  isDesignRelativePath,
  type DesignCanvas,
  type DesignFrame,
} from "../../../renderer/shared/design-canvas/schema.js";
import { DESIGN_FRESH_VIEWPORT, type DesignChatView } from "../../../renderer/shared/design-canvas/view.js";
import { routeForWrittenFile } from "./app-server/app-routes.js";
import type { CanvasConfig } from "./canvas-config.js";
import { claimWithRoom } from "./lazy-claim.js";
import type { DesignCanvasUpdated, DesignChatCanvases } from "./store.js";
import type { DesignTurnPages } from "./views.js";

/** At most this many earlier routes are put on a canvas when design mode opens or per turn. */
export const EARLIER_PAGES_LIMIT = 12;

/** Per-chat in-memory cap on recently written files. */
export const RECENT_WRITTEN_PAGES_LIMIT = 50;

/** The workspace folder for static design HTML pages (manually placed `file` frames). */
export const DESIGN_PAGES_FOLDER = "design";

const PAGE_EXTENSION = /\.html?$/iu;

/**
 * A `design/*.html` path outside hidden folders and `node_modules` (S382).
 * Used for edit-time check reports on manually placed `file` frames and so
 * route placement never mistakes a static HTML page for an app route.
 */
export function isDesignHtmlPath(relativePath: string): boolean {
  if (!PAGE_EXTENSION.test(relativePath) || !isDesignRelativePath(relativePath)) return false;
  const segments = relativePath.split("/");
  if (segments[0] !== DESIGN_PAGES_FOLDER || segments.length < 2) return false;
  return !segments.some((segment) => segment.startsWith(".") || segment === "node_modules");
}

/**
 * The workspace-relative page a completed file tool call wrote, or undefined
 * when the call was not a first-party write or edit of an HTML file under
 * design/, outside hidden folders and `node_modules`.
 */
export function writtenPagePath(toolName: string, details: unknown): string | undefined {
  const produced = parseProducedFile(
    details && typeof details === "object" ? (details as { producedFile?: unknown }).producedFile : undefined,
    toolName,
  );
  if (!produced) return undefined;
  return isDesignHtmlPath(produced.relativePath) ? produced.relativePath : undefined;
}

/**
 * Where a completed write or edit goes (3d, S114; Phase 7, S382). A `design/`
 * HTML page goes only to `inspectPage` (checking manually placed `file`
 * frames); any other file is a route candidate for `placeRoute`.
 */
export function routeWrittenFile(
  toolName: string,
  details: unknown,
  sinks: {
    inspectPage?: (relativePath: string) => void;
    placeRoute?: (relativePath: string) => void;
    placeComponent?: (relativePath: string) => void;
  },
): void {
  const page = writtenPagePath(toolName, details);
  if (page !== undefined) {
    sinks.inspectPage?.(page);
    return;
  }
  const file = writtenFilePath(toolName, details);
  if (file === undefined) return;
  if (sinks.placeComponent && isComponentCanvasFile(file)) {
    sinks.placeComponent(file);
    return;
  }
  sinks.placeRoute?.(file);
}

/** The workspace-relative file a completed first-party write or edit produced, whatever it is (3b: route files). */
export function writtenFilePath(toolName: string, details: unknown): string | undefined {
  return parseProducedFile(
    details && typeof details === "object" ? (details as { producedFile?: unknown }).producedFile : undefined,
    toolName,
  )?.relativePath;
}

/**
 * One app route to place. `evenIfRemoved` (3d, S113: a new design app's `/`)
 * places it although the person took that route off the canvas before: the
 * route named an earlier app in the same folder, and the person just asked
 * for this one.
 */
export type WrittenAppRoute = { appRoot: string; route: string; evenIfRemoved?: true };

/** What a turn resolves written route files against (S83), read once per turn. */
export type WrittenRouteData = {
  /** Every app root the workspace knows, with its framework when one is known, and (3d) whether it's a design app. */
  owners: readonly { appRoot: string; framework?: FrameworkId; mock?: true }[];
  /** canvas.json's `params`, by app root. */
  params: ReadonlyMap<string, Readonly<Record<string, readonly string[]>>>;
};

/** The roots of the snapshot's candidates and apps, and canvas.json's described roots, each with its framework. */
export function writtenRouteData(snapshot: Pick<DesignAppsSnapshot, "apps" | "candidates"> | null, config: CanvasConfig | null): WrittenRouteData {
  const frameworks = new Map<string, FrameworkId | undefined>();
  const mocks = new Set<string>();
  const add = (appRoot: string, framework: FrameworkId | undefined, mock?: true) => {
    if (!frameworks.has(appRoot) || (frameworks.get(appRoot) === undefined && framework !== undefined)) frameworks.set(appRoot, framework);
    if (mock) mocks.add(appRoot);
  };
  for (const candidate of snapshot?.candidates ?? []) add(candidate.appRoot, candidate.framework, candidate.mock);
  for (const app of snapshot?.apps ?? []) add(app.appRoot, app.framework, app.mock);
  const params = new Map<string, Record<string, readonly string[]>>();
  for (const app of config?.apps ?? []) {
    add(app.root, undefined);
    if (app.params) params.set(app.root, app.params);
  }
  return {
    owners: [...frameworks].map(([appRoot, framework]) => ({
      appRoot,
      ...(framework ? { framework } : {}),
      ...(mocks.has(appRoot) ? { mock: true as const } : {}),
    })),
    params,
  };
}

/** The deepest known root holding `relativePath`, or undefined. */
function routeOwner(relativePath: string, data: WrittenRouteData): WrittenRouteData["owners"][number] | undefined {
  let best: WrittenRouteData["owners"][number] | undefined;
  for (const owner of data.owners) {
    const holds = owner.appRoot === "." || relativePath.startsWith(`${owner.appRoot}/`);
    if (!holds) continue;
    const depth = owner.appRoot === "." ? 0 : owner.appRoot.split("/").length;
    const bestDepth = best === undefined ? -1 : best.appRoot === "." ? 0 : best.appRoot.split("/").length;
    if (depth > bestDepth) best = owner;
  }
  return best;
}

/** The route pattern a written file declares under its root, by its path alone; null for any other file. */
export function writtenRoutePattern(relativePath: string, data: WrittenRouteData): { appRoot: string; pattern: string } | null {
  const owner = routeOwner(relativePath, data);
  if (!owner) return null;
  const pattern = routeForWrittenFile(owner.appRoot, owner, relativePath);
  return pattern === null ? null : { appRoot: owner.appRoot, pattern };
}

/**
 * The route a written file shows (S83): its pattern when concrete; a
 * single-parameter pattern filled with canvas.json's first value for it; null
 * otherwise (no root, no convention, not a route file, or a pattern nothing fills).
 */
export function writtenAppRoute(relativePath: string, data: WrittenRouteData): WrittenAppRoute | null {
  const found = writtenRoutePattern(relativePath, data);
  if (!found) return null;
  if (isConcreteRoute(found.pattern)) return { appRoot: found.appRoot, route: found.pattern };
  const params = patternParams(found.pattern);
  if (params.length !== 1) return null;
  const values = data.params.get(found.appRoot);
  const first = values && Object.prototype.hasOwnProperty.call(values, found.pattern) ? values[found.pattern]?.[0] : undefined;
  if (first === undefined) return null;
  const route = fillRoute(found.pattern, { [params[0]!.name]: first });
  return route === null ? null : { appRoot: found.appRoot, route };
}

/**
 * A turn's written routes (S83): the first route candidate starts the turn's
 * one data read, which every later write shares, and the turn places at most
 * `limit` app frames.
 */
export function createWrittenRouteTurn(deps: { load(): Promise<WrittenRouteData>; limit?: number }): {
  routeFor(relativePath: string): Promise<WrittenAppRoute | null>;
  room(): number;
  placed(count: number): void;
  /** 3d (S113): forgets the turn's read, so a design app written this turn is found by the next write. */
  reset(): void;
} {
  const limit = deps.limit ?? EARLIER_PAGES_LIMIT;
  let data: Promise<WrittenRouteData> | undefined;
  let placed = 0;
  return {
    async routeFor(relativePath) {
      // design/ HTML files are never app route files.
      if (isDesignHtmlPath(relativePath) || !isDesignRelativePath(relativePath)) return null;
      data ??= deps.load();
      return writtenAppRoute(relativePath, await data);
    },
    room: () => Math.max(0, limit - placed),
    placed(count) {
      placed += count;
    },
    reset() {
      data = undefined;
    },
  };
}

/**
 * Puts each route not on the view's page yet beside what is in view there, as
 * an `app` frame at 1280 × 800 and scale 0.5. A route the person took off the
 * canvas (`removedAppRoutes`) is not put back. `added` lists each new frame's
 * viewport width.
 */
export function placeWrittenAppRoutes(
  doc: DesignCanvas,
  routes: readonly WrittenAppRoute[],
  newId: () => string,
  view: DesignChatView,
): { doc: DesignCanvas; placedIds: string[]; added: number[] } {
  let next = doc;
  const placedIds: string[] = [];
  const added: number[] = [];
  const takenOff = new Set(doc.removedAppRoutes ?? []);
  for (const { appRoot, route, evenIfRemoved } of routes) {
    const shown = next.frames.some(
      (frame) => frame.kind === "app" && frame.pageId === view.pageId && (frame.appRoot ?? ".") === appRoot && (frame.route ?? "/") === route,
    );
    const key = appRouteKey(appRoot, route);
    if (shown || (takenOff.has(key) && !evenIfRemoved)) continue;
    const viewport = { ...APP_DEFAULT_VIEWPORT };
    const scale = fitAppScale(viewport, 0.5, DESIGN_CANVAS_LIMITS.maxSize);
    const title = route.slice(0, DESIGN_CANVAS_LIMITS.titleChars);
    // 5c (S332): a direction route joins its original's set when the original is here and unlocked; anything else lands plainly.
    const set = directionSetOf(next, appRoot, route, view.pageId);
    const id = set ? newId() : undefined;
    const variant =
      set && id !== undefined
        ? placeAppVariant(next, set.root, { id, groupId: newId(), title, route, viewport, scale, label: `v${set.n}`, createdBy: "aiden" })
        : undefined;
    const placed =
      variant && !("error" in variant)
        ? variant
        : placeFrame(
            next,
            {
              kind: "app",
              title,
              appRoot,
              route,
              viewport,
              scale,
              pageId: view.pageId,
              createdBy: "aiden",
              ...appFrameBox(viewport, scale),
            },
            canvasView(next, view),
            id !== undefined ? () => id : newId,
          );
    if ("error" in placed) break;
    next = placed.doc;
    // A route a frame shows again is no longer taken off.
    if (takenOff.has(key)) {
      const kept = (next.removedAppRoutes ?? []).filter((entry) => entry !== key);
      const { removedAppRoutes: _gone, ...rest } = next;
      next = kept.length > 0 ? { ...rest, removedAppRoutes: kept } : rest;
    }
    placedIds.push("frameId" in placed ? placed.frameId : placed.id);
    added.push(viewport.width);
  }
  return { doc: next, placedIds, added };
}

/**
 * The set a written route joins (5c, S332): when its page path is direction
 * `n` of a page path `p` that is itself an original's (S245), and an
 * unlocked app frame of `p` and the same app root is on `pageId`, the root of
 * that frame's set. So a written `/pricing-v3` never hangs off a `/pricing-v2`
 * frame. Null for any other route.
 */
function directionSetOf(doc: DesignCanvas, appRoot: string, route: string, pageId: string): { root: DesignFrame; n: number } | null {
  const page = pagePath(route).path;
  const match = /-v([2-9])$/u.exec(page);
  if (!match) return null;
  const n = Number(match[1]);
  for (const frame of doc.frames) {
    if (frame.kind !== "app" || frame.pageId !== pageId || frame.locked || frame.route === undefined || (frame.appRoot ?? ".") !== appRoot) continue;
    const original = pagePath(frame.route).path;
    if (!isOriginalPath(original) || directionPathOf(original, n) !== page) continue;
    const root = variantRootOf(doc, frame);
    // The set's root must show the same original page; a frame hung off another page's set doesn't count.
    if (root.locked || root.route === undefined || pagePath(root.route).path !== original) continue;
    return { root, n };
  }
  return null;
}

/**
 * The route files this chat's earlier replies wrote or edited, newest last,
 * read from the saved activity of its messages. `design/*.html` files are
 * always excluded; each path appears once (S83, S382).
 */
export function pagesWrittenInChat(
  messages: readonly { timeline?: { steps?: readonly unknown[] } | null }[],
  isRouteFile: (relativePath: string) => boolean,
): string[] {
  const seen = new Set<string>();
  const ordered: string[] = [];
  for (const message of messages) {
    for (const step of message.timeline?.steps ?? []) {
      if (!step || typeof step !== "object") continue;
      const tool = step as { kind?: unknown; toolName?: unknown; status?: unknown; producedFile?: unknown };
      if (tool.kind !== "tool" || tool.status !== "completed" || typeof tool.toolName !== "string") continue;
      const relativePath = writtenFilePath(tool.toolName, { producedFile: tool.producedFile });
      if (!relativePath || isDesignHtmlPath(relativePath) || !isRouteFile(relativePath)) continue;
      // A file edited again moves to the end, so the newest files are kept.
      if (seen.has(relativePath)) ordered.splice(ordered.indexOf(relativePath), 1);
      seen.add(relativePath);
      ordered.push(relativePath);
    }
  }
  return ordered;
}

/**
 * The route files each chat's replies wrote in this app run, newest last. A
 * reply's activity is saved only when it ends, so this is how opening design
 * mode in the middle of a reply still finds the files that reply wrote before.
 * Memory only, and bounded per chat.
 */
export class RecentWrittenPages {
  private readonly byChat = new Map<string, string[]>();

  note(chatId: string, relativePath: string): void {
    const paths = (this.byChat.get(chatId) ?? []).filter((entry) => entry !== relativePath);
    paths.push(relativePath);
    this.byChat.set(chatId, paths.slice(-RECENT_WRITTEN_PAGES_LIMIT));
  }

  /** The chat's files from saved history, then from this run, each once, newest last. */
  merged(chatId: string, saved: readonly string[]): string[] {
    const recent = this.byChat.get(chatId);
    if (!recent || recent.length === 0) return [...saved];
    const recentSet = new Set(recent);
    return [...saved.filter((entry) => !recentSet.has(entry)), ...recent];
  }

  forget(chatId: string): void {
    this.byChat.delete(chatId);
  }
}

/**
 * The design-mode entry running for each chat, so a design turn's first
 * canvas write waits for entry's claim instead of claiming a page first.
 * Memory only.
 */
export class PendingEntries {
  private readonly byChat = new Map<string, Promise<unknown>>();

  /** Remembers `entry` until it settles, and returns it. */
  track<T>(chatId: string, entry: Promise<T>): Promise<T> {
    this.byChat.set(chatId, entry);
    const clear = () => {
      if (this.byChat.get(chatId) === entry) this.byChat.delete(chatId);
    };
    entry.then(clear, clear);
    return entry;
  }

  /** Settles once the chat's running entry has, whether or not it failed. */
  async wait(chatId: string): Promise<void> {
    await this.byChat.get(chatId)?.catch(() => undefined);
  }
}

const UNCHANGED = Symbol("unchanged");

/** What design mode's entry decides the chat's page by, read before the canvas update. */
type EntryRules = {
  chatId: string;
  /** Names a page made for the chat. */
  pageName: string;
  /** The pages other chats' kept views are on. */
  otherViews: ReadonlySet<string>;
  isLive: IsChatLive;
};

/** The claim, or undefined when the canvas has no room for another chat's page. */
function tryClaim(claim: () => DesignCanvas): DesignCanvas | undefined {
  try {
    return claim();
  } catch (error) {
    if (error instanceof ChatPagesFullError) return undefined;
    throw error;
  }
}

/**
 * Which page design mode's entry makes the chat's own. In order:
 * 1. the chat's claim, when it has one, stays;
 * 2. else the resolved page as it is, when it is not named for another chat,
 *    no other live chat claims it, and it holds no frames or no other chat's
 *    kept view is on it;
 * 3. else a new page named after the chat, right after the resolved page. At
 *    the page limit the resolved page is shared instead.
 * Claims and `namedFor` marks of chats that are gone are dropped first, so a
 * gone chat's mark does not keep rule 2 off a page.
 */
function entryPlacement(
  doc: DesignCanvas,
  view: DesignChatView,
  rules: EntryRules,
  newId: () => string,
): { doc: DesignCanvas; view: DesignChatView; added?: string } {
  const base = withoutGoneClaims(doc, rules.isLive);
  const lookAt = (pageId: string): DesignChatView => ({
    ...view,
    pageId,
    viewport: { ...(pageId === view.pageId ? view.viewport : DESIGN_FRESH_VIEWPORT) },
  });
  const own = base.chatPages[rules.chatId];
  let pageId: string;
  if (Object.prototype.hasOwnProperty.call(base.chatPages, rules.chatId) && base.pages.some((page) => page.id === own)) {
    pageId = own!;
  } else if (takeAsItIs(base, view.pageId, rules)) {
    pageId = view.pageId;
  } else {
    const id = newId();
    const added = tryClaim(() => addChatPage(base, rules.chatId, rules.pageName, id, view.pageId, rules.isLive));
    if (added && added !== base) return { doc: added, view: lookAt(id), added: id };
    pageId = view.pageId;
  }
  const claimed = tryClaim(() => claimPage(base, rules.chatId, pageId, rules.isLive)) ?? base;
  return { doc: claimed, view: lookAt(pageId) };
}

/** Whether another live chat claims the page. */
function claimedByOther(doc: DesignCanvas, pageId: string, rules: EntryRules): boolean {
  return chatsOnPage(doc, pageId, rules.isLive).some((chatId) => chatId !== rules.chatId);
}

/** Rule 2: the resolved page is not another chat's, by name, claim or what it is looking at. */
function takeAsItIs(doc: DesignCanvas, pageId: string, rules: EntryRules): boolean {
  const page = doc.pages.find((entry) => entry.id === pageId)!;
  if (page.namedFor !== undefined && page.namedFor !== rules.chatId) return false;
  if (claimedByOther(doc, pageId, rules)) return false;
  return framesOnPage(doc, pageId).length === 0 || !rules.otherViews.has(pageId);
}

/**
 * Places written app routes in the chat's workspace canvas, on the page its
 * turn works on, and tells open canvases. Saves and announces nothing when
 * every route is already there. Returns the new frames' ids and the page they
 * are on. Entry also claims and returns the chat's page and main's `focusId`
 * for showing it.
 */
export async function placeWrittenPagesOnCanvas(input: {
  chatId: string;
  store: Pick<DesignChatCanvases, "get" | "update" | "workspaceIdOf">;
  /** The turn's page resolver (`designTurnPages`); entry without a message or turn. */
  pages: Pick<DesignTurnPages, "resolver" | "show">;
  broadcast(update: DesignCanvasUpdated): void;
  newId(): string;
  /**
   * Design mode opening: the chat claims its page (`entryPlacement`) and its
   * earlier routes go there, even when there are none. `pageName` names a page
   * made for the chat; `otherViews` lists the pages other chats' kept views
   * are on; `isLive` says which of the claimed chats are live in the workspace.
   */
  entry?: {
    pageName: string;
    otherViews(workspaceId: string): Promise<Set<string>>;
    isLive(chatIds: string[], workspaceId: string): Promise<Set<string>>;
  };
  /** Checked on the canvas's own chain just before the save, so a deleted chat or exited mode is not saved. */
  shouldSave?: () => Promise<boolean> | boolean;
  /**
   * Settles once a design-mode entry running for this chat has claimed its
   * page. A turn's placement waits for it, then claims the turn's page for
   * a chat with none, in the same write. Not used with `entry`.
   */
  pendingEntry?(): Promise<void>;
  /** Which claimed chats are live, asked only when a turn's lazy claim finds `chatPages` full. */
  isLive?(chatIds: string[], workspaceId: string): Promise<Set<string>>;
  /** App routes to show as live frames on the target page (S83). */
  routes?: readonly WrittenAppRoute[];
  /**
   * Entry fallback: placed only when the target page is still empty after
   * `routes`, and the person hasn't taken it off the canvas.
   */
  fallbackRoute?: WrittenAppRoute;
  /**
   * The workspace the routes were read from. A chat that is in another one
   * now places nothing: its routes and roots belong to the canvas it left.
   */
  workspaceId?: string;
}): Promise<{ frameIds: string[]; pageId?: string; focusId?: number; added: number[] }> {
  // A chat deleted meanwhile has no canvas to put them on.
  const workspaceId = await input.store.workspaceIdOf(input.chatId);
  if (workspaceId === null) return { frameIds: [], added: [] };
  if (input.workspaceId !== undefined && input.workspaceId !== workspaceId) return { frameIds: [], added: [] };
  const routes = input.routes ?? [];
  let rules: EntryRules | undefined;
  if (input.entry) {
    const otherViews = await input.entry.otherViews(workspaceId);
    const { doc: current } = await input.store.get(input.chatId, { workspaceId });
    const checked = new Set(chatsOnCanvas(current).filter((chatId) => chatId !== input.chatId));
    const live = await input.entry.isLive([...checked], workspaceId);
    // A claim made after this check is a live chat's.
    const isLive: IsChatLive = (chatId) => !checked.has(chatId) || live.has(chatId);
    rules = { chatId: input.chatId, pageName: input.entry.pageName, otherViews, isLive };
  }
  // Entry claims a page even when the chat wrote no routes.
  if (!rules && routes.length === 0) return { frameIds: [], added: [] };
  if (!rules) await input.pendingEntry?.();
  const viewOf = await input.pages.resolver(workspaceId);
  // Asked on the canvas's chain before the write, and again after it: the
  // chat must still be in design mode, if the caller asks that, and still in
  // this workspace. A chat that moved while this ran writes nothing back to the
  // canvas it left, whose cleanup may already have run.
  const callerAllows = input.shouldSave;
  const shouldSave = async (): Promise<boolean> =>
    (await input.store.workspaceIdOf(input.chatId)) === workspaceId && (!callerAllows || (await callerAllows()));
  let placedIds: string[] = [];
  let routeWidths: number[] = [];
  let pageId: string | undefined;
  // The page entry added in the save that landed, so taking the frames back also takes it.
  let addedPageId: string | undefined;
  let refused = false;
  let landed: string | undefined;
  // Entry always shows the chat's page, so the view and the open canvas move to it,
  // kept only while the chat still owns this workspace right before the change.
  const show = async (): Promise<number | undefined> =>
    rules && pageId !== undefined ? await input.pages.show(workspaceId, pageId, shouldSave) : undefined;
  // After the save, every step that changes the canvas, the view or the focus
  // is fenced by `shouldSave` right before it: a chat that left meanwhile gets
  // no claim, view, page or focus there (the frames already saved stay).
  try {
    const { doc: saved } = await input.store.update(
      input.chatId,
      (doc) => {
        let view = viewOf(doc);
        let base = doc;
        addedPageId = undefined;
        if (rules) {
          const placement = entryPlacement(doc, view, rules, input.newId);
          base = placement.doc;
          view = placement.view;
          addedPageId = placement.added;
        }
        pageId = view.pageId;
        let routesPlaced = placeWrittenAppRoutes(base, routes, input.newId, view);
        if (input.fallbackRoute && framesOnPage(routesPlaced.doc, view.pageId).length === 0) {
          routesPlaced = placeWrittenAppRoutes(routesPlaced.doc, [input.fallbackRoute], input.newId, view);
        }
        routeWidths = [];
        if (routesPlaced.doc === doc) throw UNCHANGED;
        placedIds = routesPlaced.placedIds;
        routeWidths = routesPlaced.added;
        // A turn's placement claims the page it landed on for a chat with none; entry has claimed already.
        if (rules) return routesPlaced.doc;
        landed = landedPageId(doc, routesPlaced.doc, view.pageId);
        return withLazyClaim(routesPlaced.doc, input.chatId, landed);
      },
      {
        workspaceId,
        // Leaving design mode, deleting the chat or moving it while this waited keeps the frames off the stored canvas.
        beforeWrite: async () => {
          if (!(await shouldSave())) {
            refused = true;
            throw UNCHANGED;
          }
        },
      },
    );
    // The mode can still turn off while the file is being written. Then the
    // frames are taken back off, unless the person changed the canvas since
    // or design mode is on again by the time that runs.
    if (!(await shouldSave())) {
      if (placedIds.length > 0 || addedPageId !== undefined) {
        await retractPlacedFrames(input, workspaceId, saved.revision, placedIds, shouldSave, addedPageId);
      }
      return { frameIds: [], added: [] };
    }
    input.broadcast({ workspaceId, chatId: input.chatId, revision: saved.revision });
    await claimWithRoom({
      chatId: input.chatId,
      workspaceId,
      pageId: landed,
      saved,
      store: input.store,
      isLive: input.isLive,
      broadcast: input.broadcast,
      stillOwned: shouldSave,
    });
    if (!(await shouldSave())) return { frameIds: [], added: routeWidths };
    const focusId = await show();
    // The show awaited too: the focus goes back only while the chat is still here.
    if (!(await shouldSave())) return { frameIds: [], added: routeWidths };
    return { frameIds: placedIds, ...(pageId ? { pageId } : {}), ...(focusId !== undefined ? { focusId } : {}), added: routeWidths };
  } catch (error) {
    if (error === UNCHANGED) {
      if (!rules || refused || !(await shouldSave())) return { frameIds: [], added: [] };
      const focusId = await show();
      if (!(await shouldSave())) return { frameIds: [], added: [] };
      return { frameIds: [], ...(pageId ? { pageId } : {}), ...(focusId !== undefined ? { focusId } : {}), added: [] };
    }
    throw error;
  }
}

async function retractPlacedFrames(
  input: { chatId: string; store: Pick<DesignChatCanvases, "update">; broadcast(update: DesignCanvasUpdated): void },
  workspaceId: string,
  savedRevision: number,
  placedIds: readonly string[],
  shouldSave: () => Promise<boolean> | boolean,
  /** A page the same save added; it goes too once nothing is left on it. */
  addedPageId?: string,
): Promise<void> {
  const placed = new Set(placedIds);
  try {
    const { doc: retracted } = await input.store.update(
      input.chatId,
      (doc) => {
        if (doc.revision !== savedRevision) throw UNCHANGED;
        const frames = doc.frames.filter((frame) => !placed.has(frame.id));
        const dropPage =
          addedPageId !== undefined && doc.pages.length > 1 && !frames.some((frame) => frame.pageId === addedPageId);
        if (!dropPage) return { ...doc, frames };
        // The claim on the added page goes with it, rather than moving to the first page.
        const chatPages = Object.fromEntries(
          Object.entries(doc.chatPages).filter(([chatId, pageId]) => chatId !== input.chatId || pageId !== addedPageId),
        );
        return deletePage({ ...doc, frames, chatPages }, addedPageId);
      },
      {
        workspaceId,
        beforeWrite: async () => {
          if (await shouldSave()) throw UNCHANGED;
        },
      },
    );
    input.broadcast({ workspaceId, chatId: input.chatId, revision: retracted.revision });
  } catch (error) {
    if (error !== UNCHANGED) throw error;
  }
}

// ── 6a (S399, S410, M7): Auto-placement of written `*.canvas.{tsx,jsx}` component cards ──

export type WrittenComponentCard = {
  appRoot: string;
  componentFile: string;
  exportName: string;
  title?: string;
  groupTitle?: string;
  width?: number;
  height?: number;
  evenIfRemoved?: true;
};

/**
 * Pure placement of newly written component cards onto `doc` (6a, S399, S410, M7):
 * skips cards already on the canvas and cards the person previously removed
 * (`removedComponentCards`), unless `evenIfRemoved` is set.
 */
export function placeWrittenComponentCards(
  doc: DesignCanvas,
  cards: readonly WrittenComponentCard[],
  newId: () => string,
  view?: DesignChatView,
): { doc: DesignCanvas; placedIds: string[] } {
  const pageId = view?.pageId && doc.pages.some((p) => p.id === view.pageId) ? view.pageId : doc.pages[0]!.id;
  const shown = new Set<string>();
  for (const frame of doc.frames) {
    if (frame.kind === "component" && frame.appRoot && frame.componentFile && frame.exportName) {
      shown.add(componentCardKey(frame.appRoot, frame.componentFile, frame.exportName));
    }
  }
  const removed = new Set(doc.removedComponentCards ?? []);
  const pending: WrittenComponentCard[] = [];
  for (const card of cards) {
    const key = componentCardKey(card.appRoot, card.componentFile, card.exportName);
    if (shown.has(key)) continue;
    if (!card.evenIfRemoved && removed.has(key)) continue;
    shown.add(key);
    pending.push(card);
  }
  if (pending.length === 0) return { doc, placedIds: [] };

  let next = doc;
  const placedIds: string[] = [];
  let maxW = 0;
  let maxH = 0;
  for (const card of pending) {
    const vp = { width: card.width ?? COMPONENT_DEFAULT_VIEWPORT.width, height: card.height ?? COMPONENT_DEFAULT_VIEWPORT.height };
    const sc = fitAppScale(vp, COMPONENT_FRAME_LIMITS.defaultScale, DESIGN_CANVAS_LIMITS.maxSize);
    const bx = componentFrameBox(vp, sc);
    if (bx.w > maxW) maxW = bx.w;
    if (bx.h > maxH) maxH = bx.h;
  }

  const cols = pending.length > 4 ? 4 : Math.max(1, pending.length);
  const GAP = 32;
  let anchorX = 0;
  let anchorY = 0;
  let groupId: string | undefined;
  if (pending.length > 1) {
    const sameFile = pending.every((c) => c.componentFile === pending[0]!.componentFile && c.appRoot === pending[0]!.appRoot);
    if (sameFile) {
      const title = (pending[0]!.groupTitle ?? pending[0]!.componentFile.split("/").pop()?.replace(/\.canvas\.[tj]sx$/iu, "") ?? "Components").slice(
        0,
        DESIGN_CANVAS_LIMITS.titleChars,
      );
      const rows = Math.ceil(pending.length / cols);
      const groupW = cols * maxW + Math.max(0, cols - 1) * GAP + 64;
      const groupH = rows * maxH + Math.max(0, rows - 1) * GAP + 80;
      const groupPlaced = placeFrame(
        next,
        { kind: "group", title, w: groupW, h: groupH, pageId, createdBy: "aiden" },
        canvasView(next, view ?? { pageId, viewport: DESIGN_FRESH_VIEWPORT }),
        newId,
      );
      if (!("error" in groupPlaced)) {
        next = groupPlaced.doc;
        groupId = groupPlaced.id;
        const gf = next.frames.find((f) => f.id === groupId)!;
        anchorX = gf.x + 32;
        anchorY = gf.y + 48;
      }
    }
  }

  for (let i = 0; i < pending.length; i += 1) {
    const card = pending[i]!;
    const vp = { width: card.width ?? COMPONENT_DEFAULT_VIEWPORT.width, height: card.height ?? COMPONENT_DEFAULT_VIEWPORT.height };
    const sc = fitAppScale(vp, COMPONENT_FRAME_LIMITS.defaultScale, DESIGN_CANVAS_LIMITS.maxSize);
    const bx = componentFrameBox(vp, sc);
    const title = (card.title ?? card.exportName).slice(0, DESIGN_CANVAS_LIMITS.titleChars);

    if (i === 0 && !groupId) {
      const placed = placeFrame(
        next,
        {
          kind: "component",
          title,
          appRoot: card.appRoot,
          componentFile: card.componentFile,
          exportName: card.exportName,
          viewport: vp,
          scale: sc,
          pageId,
          createdBy: "aiden",
          ...bx,
        },
        canvasView(next, view ?? { pageId, viewport: DESIGN_FRESH_VIEWPORT }),
        newId,
      );
      if ("error" in placed) break;
      next = placed.doc;
      placedIds.push(placed.id);
      const first = next.frames.find((f) => f.id === placed.id)!;
      anchorX = first.x;
      anchorY = first.y;
    } else {
      if (next.frames.length >= DESIGN_CANVAS_LIMITS.frames) break;
      const col = i % cols;
      const row = Math.floor(i / cols);
      const id = newId();
      next = {
        ...next,
        frames: [
          ...next.frames,
          {
            id,
            kind: "component",
            title,
            appRoot: card.appRoot,
            componentFile: card.componentFile,
            exportName: card.exportName,
            viewport: vp,
            scale: sc,
            pageId,
            ...(groupId ? { groupId } : {}),
            createdBy: "aiden",
            x: anchorX + col * (maxW + GAP),
            y: anchorY + row * (maxH + GAP),
            ...bx,
          },
        ],
      };
      placedIds.push(id);
    }
  }

  if (placedIds.length === 0) return { doc, placedIds: [] };
  if (groupId) next = refitGroups(next, [groupId]);
  return { doc: next, placedIds };
}

/** Places written component cards on the chat's canvas page, honoring `removedComponentCards` and turn cap (6a, S399, M7). */
export async function placeWrittenComponentsOnCanvas(input: {
  chatId: string;
  cards: readonly WrittenComponentCard[];
  workspaceId?: string;
  shouldSave?: () => Promise<boolean> | boolean;
  store: Pick<DesignChatCanvases, "update" | "workspaceIdOf">;
  pages: Pick<DesignTurnPages, "resolver" | "show">;
  broadcast(update: DesignCanvasUpdated): void;
  newId: () => string;
  pendingEntry?(): Promise<void>;
  isLive?(chatIds: string[], workspaceId: string): Promise<Set<string>>;
}): Promise<{ frameIds: string[]; pageId?: string; focusId?: number }> {
  await input.pendingEntry?.();
  if (input.cards.length === 0) return { frameIds: [] };
  const shouldSave = async (): Promise<boolean> => Boolean(await (input.shouldSave ? input.shouldSave() : true));
  if (!(await shouldSave())) return { frameIds: [] };
  const workspaceId = input.workspaceId ?? (await input.store.workspaceIdOf(input.chatId));
  if (workspaceId === null) return { frameIds: [] };
  const viewOf = await input.pages.resolver(workspaceId);
  let placedIds: string[] = [];
  let pageId: string | undefined;
  let landed: string | undefined;
  try {
    const { doc: saved } = await input.store.update(
      input.chatId,
      (doc) => {
        const view = viewOf(doc);
        pageId = view.pageId;
        const result = placeWrittenComponentCards(doc, input.cards, input.newId, view);
        if (result.doc === doc) throw UNCHANGED;
        placedIds = result.placedIds;
        landed = landedPageId(doc, result.doc, view.pageId);
        return withLazyClaim(result.doc, input.chatId, landed);
      },
      {
        workspaceId,
        beforeWrite: async () => {
          if (!(await shouldSave())) throw UNCHANGED;
        },
      },
    );
    if (!(await shouldSave())) {
      if (placedIds.length > 0) await retractPlacedFrames(input, workspaceId, saved.revision, placedIds, shouldSave);
      return { frameIds: [] };
    }
    input.broadcast({ workspaceId, chatId: input.chatId, revision: saved.revision });
    await claimWithRoom({
      chatId: input.chatId,
      workspaceId,
      pageId: landed,
      saved,
      store: input.store,
      isLive: input.isLive,
      broadcast: input.broadcast,
      stillOwned: shouldSave,
    });
    if (!(await shouldSave())) return { frameIds: placedIds, ...(pageId ? { pageId } : {}) };
    const focusId = pageId ? await input.pages.show(workspaceId, pageId, shouldSave) : undefined;
    if (!(await shouldSave())) return { frameIds: placedIds, ...(pageId ? { pageId } : {}) };
    return { frameIds: placedIds, ...(pageId ? { pageId } : {}), ...(focusId !== undefined ? { focusId } : {}) };
  } catch (error) {
    if (error === UNCHANGED) return { frameIds: [] };
    throw error;
  }
}
