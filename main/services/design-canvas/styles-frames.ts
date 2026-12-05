// 5b (S235, S241): placing a Styles frame, the one placer behind Add ▸ Styles
// frame (`designCanvas:placeStyles`), `canvas_place_frame {kind: "styles"}` and
// the frame Aiden places after a draft. Pure: each caller runs it inside
// `store.update`, so the person and Aiden placing at once can't make two.

import type { DesignAppsSnapshot } from "../../../renderer/shared/design-app.js";
import { isAppRoot } from "../../../renderer/shared/design-canvas/app-frame.js";
import {
  canvasView,
  type CanvasView,
} from "../../../renderer/shared/design-canvas/canvas-summary.js";
import { withLazyClaim } from "../../../renderer/shared/design-canvas/chat-pages.js";
import { placeFrame } from "../../../renderer/shared/design-canvas/placement.js";
import {
  DESIGN_CANVAS_LIMITS,
  STYLES_FRAME_BOX,
  stylesFrameOn,
  type DesignCanvas,
} from "../../../renderer/shared/design-canvas/schema.js";
import { designAppLabel } from "./app-labels.js";
import { claimWithRoom } from "./lazy-claim.js";
import type { DesignCanvasUpdated, DesignChatCanvases } from "./store.js";
import type { DesignTurnPages } from "./views.js";

export type PlaceStylesResult =
  | { placed: string; pageId: string }
  | { already: string; pageId: string }
  | { error: "full" | "unavailable" };

/**
 * A 960 × 720 Styles frame for `appRoot` on `pageId`, where any new frame goes
 * (`placeFrame`: right of the last frame in `view`, or centred in it). A page
 * that already has one for the app root answers `already` with its id and
 * changes nothing; a full page or canvas answers `full`. `doc` comes back
 * unchanged unless a frame was placed. `box` is canvas_place_frame's own
 * x, y, w and h, each clamped as any frame's are (480 × 360 at least).
 */
export function placeStylesFrame(
  doc: DesignCanvas,
  input: {
    appRoot: string;
    title: string;
    pageId: string;
    createdBy: "person" | "aiden";
    view: CanvasView;
    newId(): string;
    box?: { x?: number; y?: number; w?: number; h?: number };
  },
): { doc: DesignCanvas; result: PlaceStylesResult } {
  const pageId = doc.pages.some((page) => page.id === input.pageId)
    ? input.pageId
    : doc.pages[0]!.id;
  const existing = stylesFrameOn(doc, pageId, input.appRoot);
  if (existing) return { doc, result: { already: existing.id, pageId } };
  const placed = placeFrame(
    doc,
    {
      kind: "styles",
      title: input.title,
      appRoot: input.appRoot,
      pageId,
      w: input.box?.w ?? STYLES_FRAME_BOX.w,
      h: input.box?.h ?? STYLES_FRAME_BOX.h,
      ...(input.box?.x !== undefined && input.box.y !== undefined
        ? { x: input.box.x, y: input.box.y }
        : {}),
      createdBy: input.createdBy,
    },
    input.view,
    input.newId,
  );
  if ("error" in placed) return { doc, result: { error: "full" } };
  return { doc: placed.doc, result: { placed: placed.id, pageId } };
}

const UNCHANGED = Symbol("unchanged");

export type DraftedStylesOutcome =
  | { placed: string; pageId: string }
  | { already: string; pageId: string }
  | { skipped: "unavailable" | "full" };

/**
 * 5b (S241): the Styles frame Aiden places after a `design_system draft` the
 * turn wrote, run from the turn's settle once the reply is over. Like
 * `placeWrittenPagesOnCanvas`: it waits for a design-mode entry still claiming
 * the chat's page, resolves the turn's page (`designTurnPages`), places inside
 * `store.update` with `shouldSave` re-checked in `beforeWrite`, claims the page
 * for a chat with none, tells open canvases and focuses the chat on the frame.
 *
 * `workspaceId` is the turn's workspace, taken when the turn began: a chat
 * that has moved since, or that left design mode (`shouldSave`), gets nothing
 * written, claimed or focused. A page that already has one for the app root
 * focuses that one and saves nothing. The title is the app's label in main's
 * snapshot (`designAppLabel`), never anything a page said.
 */
export async function placeDraftedStylesFrame(input: {
  chatId: string;
  workspaceId: string;
  appRoot: string;
  store: Pick<DesignChatCanvases, "update" | "workspaceIdOf">;
  pages: Pick<DesignTurnPages, "resolver">;
  apps: {
    snapshot(
      workspaceId: string,
    ): Promise<Pick<DesignAppsSnapshot, "apps" | "candidates" | "chosen">>;
  };
  /** Design mode still on and the chat's folder unchanged (llm-client's written-page check). */
  shouldSave(): Promise<boolean>;
  pendingEntry?(): Promise<void>;
  isLive?(chatIds: string[], workspaceId: string): Promise<Set<string>>;
  broadcast(update: DesignCanvasUpdated): void;
  focus(request: { pageId: string; frameIds: readonly string[] }): void;
  newId(): string;
}): Promise<DraftedStylesOutcome> {
  if (!isAppRoot(input.appRoot)) return { skipped: "unavailable" };
  const stillHere = async () =>
    (await input.store.workspaceIdOf(input.chatId)) === input.workspaceId &&
    (await input.shouldSave());
  await input.pendingEntry?.();
  if (!(await stillHere())) return { skipped: "unavailable" };
  const title = designAppLabel(await input.apps.snapshot(input.workspaceId), input.appRoot).slice(
    0,
    DESIGN_CANVAS_LIMITS.titleChars,
  );
  const viewOf = await input.pages.resolver(input.workspaceId);
  let result: PlaceStylesResult = { error: "unavailable" };
  /** The page the saved frame landed on, for the lazy claim. */
  let landed: string | undefined;
  try {
    const { doc: saved } = await input.store.update(
      input.chatId,
      (doc) => {
        const view = viewOf(doc);
        const placed = placeStylesFrame(doc, {
          appRoot: input.appRoot,
          title,
          pageId: view.pageId,
          createdBy: "aiden",
          view: canvasView(doc, view),
          newId: input.newId,
        });
        result = placed.result;
        landed = undefined;
        if (!("placed" in placed.result)) throw UNCHANGED;
        landed = placed.result.pageId;
        return withLazyClaim(placed.doc, input.chatId, landed);
      },
      {
        workspaceId: input.workspaceId,
        // Leaving design mode, deleting the chat or moving it while this waited writes nothing.
        beforeWrite: async () => {
          if (!(await stillHere())) {
            result = { error: "unavailable" };
            throw UNCHANGED;
          }
        },
      },
    );
    input.broadcast({
      workspaceId: input.workspaceId,
      chatId: input.chatId,
      revision: saved.revision,
    });
    await claimWithRoom({
      chatId: input.chatId,
      workspaceId: input.workspaceId,
      pageId: landed,
      saved,
      store: input.store,
      ...(input.isLive ? { isLive: input.isLive } : {}),
      broadcast: input.broadcast,
      stillOwned: stillHere,
    });
  } catch (error) {
    if (error !== UNCHANGED) throw error;
  }
  const outcome = result as PlaceStylesResult;
  if ("error" in outcome) return { skipped: outcome.error };
  // The focus goes back only while the chat is still here; a frame already saved stays.
  if (await stillHere())
    input.focus({
      pageId: outcome.pageId,
      frameIds: ["placed" in outcome ? outcome.placed : outcome.already],
    });
  return outcome;
}
