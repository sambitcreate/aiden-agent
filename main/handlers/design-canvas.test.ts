import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import test, { type TestContext } from "node:test";
import { DesignAppFrameErrors } from "../services/design-canvas/app-frames/app-frame-errors.js";
import {
  appRouteKey,
  DESIGN_CANVAS_LIMITS,
  emptyDesignCanvas,
  type DesignCanvas,
  type DesignFrame,
} from "../../renderer/shared/design-canvas/schema.js";
import { AppFrameRegistry } from "../services/design-canvas/app-frames/app-frame-registry.js";
import { DesignGrantRegistry } from "../services/design-canvas/grants.js";
import { DesignMdReader } from "../services/design-canvas/design-md/reader.js";
import { DesignCanvasStore, DesignChatCanvases } from "../services/design-canvas/store.js";
import { writeJsonAtomic } from "../services/durable-fs.js";
import { createDesignCanvasLoader } from "../services/design-canvas/lazy-main.js";
import { DesignCanvasViews } from "../services/design-canvas/views.js";
import {
  PageFileLedger,
  pageDigest,
  type PageAdoptRecord,
} from "../services/design-canvas/app-page-ledger.js";
import { createSenderResets } from "./design-canvas-sender-resets.js";
import { persistedChatWorkspaceId } from "../../renderer/shared/chat-workspace.js";
import type { DesignAppStatus, DesignAppsSnapshot } from "../../renderer/shared/design-app.js";
import {
  DESIGN_COPY_IMAGE_MAX_SIDE,
  DESIGN_CAPTURE_MAX_SIDE,
  DESIGN_SOURCE_MAX_BYTES,
  registerDesignCanvasHandlers,
  type DesignCanvasCaptureImage,
  type DesignCanvasCaptureWindow,
  type DesignCanvasChat,
  type DesignCanvasPickOptions,
  type DesignCanvasPlaceArtifactResult,
  type DesignCanvasSaveOptions,
  type DesignCanvasUpdated,
  type DesignAppRenderRequest,
  type DesignFrameRenderRequest,
} from "./design-canvas.js";

type Handler = (event: unknown, ...args: unknown[]) => unknown;

const note: DesignCanvas = {
  ...emptyDesignCanvas(),
  frames: [
    {
      id: "n",
      kind: "note",
      title: "Note",
      x: 0,
      y: 0,
      w: 200,
      h: 120,
      text: "hi",
      pageId: "page-1",
      createdBy: "person",
    },
  ],
};

async function fixture(
  t: TestContext,
  options: {
    enabled?: boolean;
    chats?: Record<string, DesignCanvasChat>;
    roots?: Record<string, string | null>;
    workspaceRoot?: (chat: DesignCanvasChat) => Promise<string | null>;
    windowFor?: (event: unknown) => DesignCanvasCaptureWindow | null;
    pickFile?: (event: unknown, options: DesignCanvasPickOptions) => Promise<string | null>;
    saveFile?: (options: DesignCanvasSaveOptions) => string | null;
    renderFrame?: (request: DesignFrameRenderRequest) => Promise<Uint8Array>;
    artifacts?: Record<string, string>;
    artifactHtml?: Record<string, string>;
    artifactTitles?: Record<string, string>;
    designMd?: Parameters<typeof registerDesignCanvasHandlers>[0]["designMd"];
    senderWindowShown?: Parameters<typeof registerDesignCanvasHandlers>[0]["senderWindowShown"];
    appFrames?: Parameters<typeof registerDesignCanvasHandlers>[0]["appFrames"];
    workspaceAccess?: Parameters<typeof registerDesignCanvasHandlers>[0]["workspaceAccess"];
    pageFs?: Parameters<typeof registerDesignCanvasHandlers>[0]["pageFs"];
    writeClipboardImage?: Parameters<typeof registerDesignCanvasHandlers>[0]["writeClipboardImage"];
    /** Deps laid over the defaults (5b: the real sender resets, `senderOf`, the Styles watcher). */
    extraDeps?: Partial<Parameters<typeof registerDesignCanvasHandlers>[0]>;
  } = {},
) {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-design-canvas-handlers-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  let enabled = options.enabled ?? true;
  const handlers = new Map<string, Handler>();
  const broadcasts: DesignCanvasUpdated[] = [];
  const chats = options.chats ?? {
    "chat-1": { id: "chat-1", workspaceId: "workspace-1", designMode: true },
  };
  const workspaceStore = new DesignCanvasStore({ root: () => root });
  const store = new DesignChatCanvases({
    store: workspaceStore,
    workspaceIdOf: async (chatId) =>
      chats[chatId] ? persistedChatWorkspaceId(chats[chatId].workspaceId) : null,
  });
  const grants = new DesignGrantRegistry();
  const views = new DesignCanvasViews();
  const senderWatches: Array<{ event: unknown; key: string; reset: () => void }> = [];
  const focusSent: Array<{ event: unknown; request: unknown }> = [];
  const issued: string[] = [];
  const issuedGrants: string[] = [];
  const issue = grants.issue.bind(grants);
  grants.issue = (chatId, workspaceRoot) => {
    issued.push(chatId);
    const grant = issue(chatId, workspaceRoot);
    issuedGrants.push(grant);
    return grant;
  };
  const roots = options.roots ?? { "workspace-1": "/work/site" };
  const watched: Array<[string, string, string[]] | ["clear", string]> = [];
  const dialogs: DesignCanvasPickOptions[] = [];
  const saveDialogs: DesignCanvasSaveOptions[] = [];
  const renders: DesignFrameRenderRequest[] = [];
  const artifactExports: string[] = [];
  const artifactReads: string[] = [];
  const artifactThemes: unknown[] = [];
  registerDesignCanvasHandlers({
    enabled: () => enabled,
    handle: (channel, handler) => {
      assert.equal(handlers.has(channel), false, `${channel} registered twice`);
      handlers.set(channel, handler as Handler);
    },
    store,
    broadcast: (update) => broadcasts.push(update),
    getChat: async (chatId) => chats[chatId] ?? null,
    grants,
    views,
    whenSenderResets: (event, key, reset) => senderWatches.push({ event, key, reset }),
    ...(options.senderWindowShown ? { senderWindowShown: options.senderWindowShown } : {}),
    sendFocus: (event, request) => focusSent.push({ event, request }),
    workspaceRoot: options.workspaceRoot ?? (async (chat) => roots[chat.workspaceId ?? ""] ?? null),
    windowFor: options.windowFor ?? (() => null),
    watcher: {
      set: async (chatId, workspaceRoot, paths) => {
        watched.push([chatId, workspaceRoot, [...paths]]);
      },
      clear: (chatId) => {
        watched.push(["clear", chatId]);
      },
      ownWrite: () => () => undefined,
    },
    pickFile: async (event, pickOptions) => {
      dialogs.push(pickOptions);
      return options.pickFile ? options.pickFile(event, pickOptions) : null;
    },
    saveFile: async (_event, saveOptions) => {
      saveDialogs.push(saveOptions);
      return options.saveFile ? options.saveFile(saveOptions) : null;
    },
    renderFrame: async (request) => {
      renders.push(request);
      return options.renderFrame
        ? options.renderFrame(request)
        : new TextEncoder().encode(`${request.format}:${request.url}`);
    },
    artifactPreview: async (chatId, mediaId, theme) => {
      artifactReads.push(`preview ${chatId}/${mediaId}`);
      artifactThemes.push(theme);
      const src = options.artifacts?.[mediaId];
      return src ? { src } : undefined;
    },
    artifactHtml: async (chatId, mediaId) => {
      artifactReads.push(`html ${chatId}/${mediaId}`);
      return options.artifactHtml?.[mediaId];
    },
    artifactTitle: async (_chatId, mediaId) => options.artifactTitles?.[mediaId],
    newId: (() => {
      let next = 0;
      return () => `placed-${++next}`;
    })(),
    exportArtifactSource: async (_event, chatId, mediaId) => {
      artifactExports.push(`${chatId}/${mediaId}`);
      return { saved: true, canceled: false };
    },
    ...(options.designMd ? { designMd: options.designMd } : {}),
    ...(options.appFrames ? { appFrames: options.appFrames } : {}),
    ...(options.workspaceAccess ? { workspaceAccess: options.workspaceAccess } : {}),
    ...(options.pageFs ? { pageFs: options.pageFs } : {}),
    ...(options.writeClipboardImage ? { writeClipboardImage: options.writeClipboardImage } : {}),
    ...options.extraDeps,
  });
  const invokeFrom = async (event: unknown, channel: string, ...args: unknown[]) => {
    const handler = handlers.get(channel);
    if (!handler) throw new Error(`${channel} is not registered`);
    return handler(event, ...args);
  };
  // A save names the workspace whose canvas the renderer is on. Tests that
  // save from the chat's current workspace leave it out and it is filled in
  // here; `invokeFrom` sends exactly what it is given.
  const invoke = (channel: string, ...args: unknown[]) => {
    const [chatId, , , saveOptions] = args;
    if (
      channel === "designCanvas:save" &&
      typeof chatId === "string" &&
      chats[chatId] &&
      (saveOptions === undefined ||
        (typeof saveOptions === "object" &&
          saveOptions !== null &&
          !("workspaceId" in saveOptions)))
    ) {
      args[3] = {
        ...(saveOptions as object | undefined),
        workspaceId: persistedChatWorkspaceId(chats[chatId]!.workspaceId),
      };
    }
    return invokeFrom({}, channel, ...args);
  };
  return {
    root,
    store,
    workspaceStore,
    views,
    senderWatches,
    focusSent,
    grants,
    issued,
    issuedGrants,
    chats,
    handlers,
    broadcasts,
    invoke,
    invokeFrom,
    watched,
    dialogs,
    saveDialogs,
    renders,
    artifactExports,
    artifactReads,
    artifactThemes,
    disable: () => (enabled = false),
  };
}

test("with the flag off no designCanvas channel is registered", async (t) => {
  const { handlers } = await fixture(t, { enabled: false });
  assert.deepEqual(
    [...handlers.keys()].filter((channel) => channel.startsWith("designCanvas:")),
    [],
  );
});

test("a successful save broadcasts the new revision and get reads it back", async (t) => {
  const { invoke, broadcasts } = await fixture(t);
  assert.equal(((await invoke("designCanvas:get", "chat-1")) as DesignCanvas).revision, 0);
  assert.deepEqual(await invoke("designCanvas:save", "chat-1", note, 0), { ok: true, revision: 1 });
  assert.deepEqual(broadcasts, [{ workspaceId: "workspace-1", chatId: "chat-1", revision: 1 }]);
  const stored = (await invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  assert.deepEqual(
    stored.frames.map((frame) => frame.id),
    ["n"],
  );
});

test("a save broadcasts the chat's workspace id", async (t) => {
  const { invoke, broadcasts } = await fixture(t, {
    chats: {
      "chat-a": { id: "chat-a", workspaceId: "ws-1", designMode: true },
      "chat-b": { id: "chat-b", workspaceId: "ws-1", designMode: true },
      legacy: { id: "legacy", designMode: true },
    },
  });
  await invoke("designCanvas:save", "chat-a", note, 0);
  assert.deepEqual(broadcasts, [{ workspaceId: "ws-1", chatId: "chat-a", revision: 1 }]);
  // Chat B is on the same workspace, so it reads chat A's save.
  assert.deepEqual(
    ((await invoke("designCanvas:get", "chat-b")) as DesignCanvas).frames.map((frame) => frame.id),
    ["n"],
  );
  // A chat from before workspaces were explicit is on the default workspace.
  await invoke("designCanvas:save", "legacy", note, 0, { workspaceId: "default" });
  assert.deepEqual(broadcasts[1], { workspaceId: "default", chatId: "legacy", revision: 1 });
});

test("a save that names another workspace than the chat's is answered moved, and writes nothing", async (t) => {
  const { invoke, invokeFrom, broadcasts, workspaceStore } = await fixture(t, {
    chats: { "chat-1": { id: "chat-1", workspaceId: "ws-2", designMode: true } },
  });
  await workspaceStore.save("ws-2", { ...note, frames: [] }, 0);
  // The canvas was opened while the chat was in ws-1; the chat has since moved to ws-2.
  assert.deepEqual(await invoke("designCanvas:save", "chat-1", note, 1, { workspaceId: "ws-1" }), {
    ok: false,
    reason: "moved",
    workspaceId: "ws-2",
  });
  assert.equal((await workspaceStore.get("ws-2")).revision, 1, "ws-2 is unchanged");
  assert.deepEqual((await workspaceStore.get("ws-1")).revision, 0, "ws-1 is untouched too");
  assert.deepEqual(broadcasts, []);
  await assert.rejects(
    invoke("designCanvas:save", "chat-1", note, 1, { workspaceId: "../ws" }),
    /save options/u,
  );
  // A save that does not say which workspace's canvas it is cannot replace any.
  await assert.rejects(invokeFrom({}, "designCanvas:save", "chat-1", note, 1), /save options/u);
  await assert.rejects(
    invokeFrom({}, "designCanvas:save", "chat-1", note, 1, { undoneRoutes: [] }),
    /save options/u,
  );
});

test("designCanvas:view stores a parsed view and refuses a malformed one", async (t) => {
  const { invoke, views } = await fixture(t);
  const report = (view: unknown, focusId: unknown = 0, workspaceId: unknown = "workspace-1") => ({
    workspaceId,
    view,
    focusId,
  });
  await invoke(
    "designCanvas:view",
    "chat-1",
    report({ pageId: "p2", viewport: { x: 10, y: 20, zoom: 9 }, size: { w: 800, h: 600 } }),
  );
  assert.deepEqual(await views.get("chat-1", "workspace-1"), {
    pageId: "p2",
    viewport: { x: 10, y: 20, zoom: 4 },
    size: { w: 800, h: 600 },
  });
  assert.equal(views.mounted("workspace-1"), 1);
  const good = { pageId: "p2", viewport: { x: 0, y: 0, zoom: 1 } };
  for (const bad of [
    report({ pageId: "p2" }),
    report({ pageId: "", viewport: { x: 0, y: 0, zoom: 1 } }),
    report(good, -1),
    report(good, 1.5),
    report(good, "1"),
    report(good, 0, "../ws"),
    { view: good, focusId: 0 },
    { mounted: true },
    "p2",
    null,
  ]) {
    await assert.rejects(
      invoke("designCanvas:view", "chat-1", bad),
      /Invalid canvas view/u,
      JSON.stringify(bad),
    );
  }
  assert.equal(
    (await views.get("chat-1", "workspace-1"))?.viewport.x,
    10,
    "a refused report changes nothing",
  );
  // The canvas reads the kept view back when it mounts.
  await invoke("designCanvas:view", "chat-1", { mounted: false });
  assert.equal(views.mounted("workspace-1"), 0);
  assert.deepEqual(await invoke("designCanvas:view:get", "chat-1"), {
    pageId: "p2",
    viewport: { x: 10, y: 20, zoom: 4 },
    focusId: 0,
    viewports: { p2: { x: 10, y: 20, zoom: 4 } },
  });
});

test("designCanvas:view accepts visible true and false, treats a missing visible as false, and refuses a non-boolean", async (t) => {
  const { invoke, views } = await fixture(t);
  const report = (visible?: unknown) => ({
    workspaceId: "workspace-1",
    view: { pageId: "p2", viewport: { x: 0, y: 0, zoom: 1 } },
    focusId: 0,
    ...(visible === undefined ? {} : { visible }),
  });
  await invoke("designCanvas:view", "chat-1", report(true));
  assert.equal(views.visible("workspace-1"), 1);
  await invoke("designCanvas:view", "chat-1", report(false));
  assert.equal(views.visible("workspace-1"), 0);
  await invoke("designCanvas:view", "chat-1", report(true));
  await invoke("designCanvas:view", "chat-1", report());
  assert.equal(views.visible("workspace-1"), 0, "an older renderer never keeps a server alive");
  for (const bad of ["true", 1, null, {}]) {
    await assert.rejects(
      invoke("designCanvas:view", "chat-1", report(bad)),
      /Invalid canvas view/u,
      JSON.stringify(bad),
    );
  }
  assert.equal(views.mounted("workspace-1"), 1);
});

test("a shown canvas in a minimized window isn't present, and restoring the window makes it present again", async (t) => {
  const window = { minimized: false, changed: () => undefined as void };
  const { invoke, views } = await fixture(t, {
    senderWindowShown: (_event, changed) => {
      window.changed = changed;
      return () => !window.minimized;
    },
  });
  const counts: number[] = [];
  views.onPresence((_workspaceId, count) => counts.push(count));
  await invoke("designCanvas:view", "chat-1", {
    workspaceId: "workspace-1",
    view: { pageId: "p2", viewport: { x: 0, y: 0, zoom: 1 } },
    focusId: 0,
    visible: true,
  });
  assert.equal(views.visible("workspace-1"), 1);
  window.minimized = true;
  window.changed();
  assert.equal(views.visible("workspace-1"), 0);
  window.minimized = false;
  window.changed();
  assert.deepEqual(counts, [1, 0, 1]);
});

test("a canvas's last report and its unmount, sent back to back, leave it counted as closed", async (t) => {
  const { invoke, views } = await fixture(t);
  const last = invoke("designCanvas:view", "chat-1", {
    workspaceId: "workspace-1",
    view: { pageId: "p2", viewport: { x: 3, y: 0, zoom: 1 } },
    focusId: 0,
  });
  const closed = invoke("designCanvas:view", "chat-1", { mounted: false });
  await Promise.all([last, closed]);
  assert.equal(views.mounted("workspace-1"), 0);
  assert.equal(
    (await views.get("chat-1", "workspace-1"))?.viewport.x,
    3,
    "the last report still counts",
  );
});

test("designCanvas:view:get answers null for a chat with no kept view", async (t) => {
  const { invoke } = await fixture(t);
  assert.equal(await invoke("designCanvas:view:get", "chat-1"), null);
});

test("a view report naming the chat's old workspace is dropped", async (t) => {
  const { invoke, views, chats } = await fixture(t);
  await invoke("designCanvas:view", "chat-1", {
    workspaceId: "workspace-1",
    view: { pageId: "p1", viewport: { x: 0, y: 0, zoom: 1 } },
    focusId: 0,
  });
  chats["chat-1"]!.workspaceId = "workspace-2";
  await invoke("designCanvas:view", "chat-1", {
    workspaceId: "workspace-2",
    view: { pageId: "w2-page", viewport: { x: 7, y: 0, zoom: 1 } },
    focusId: 0,
  });
  // A canvas still showing W1 reports late; W2's view stays as it was.
  await invoke("designCanvas:view", "chat-1", {
    workspaceId: "workspace-1",
    view: { pageId: "p1", viewport: { x: 99, y: 0, zoom: 1 } },
    focusId: 0,
  });
  assert.deepEqual(await views.get("chat-1", "workspace-2"), {
    pageId: "w2-page",
    viewport: { x: 7, y: 0, zoom: 1 },
  });
  assert.equal((await views.get("chat-1", "workspace-1"))?.viewport.x, 0);
});

test("designCanvas:view refuses a Bot chat, but an unmount needs only a well-formed chat id", async (t) => {
  const { invoke, views, chats } = await fixture(t, {
    chats: {
      "chat-1": { id: "chat-1", workspaceId: "workspace-1", designMode: true },
      bot: { id: "bot", workspaceId: "workspace-1", botId: "b1" },
    },
  });
  const report = {
    workspaceId: "workspace-1",
    view: { pageId: "page-1", viewport: { x: 0, y: 0, zoom: 1 } },
    focusId: 0,
  };
  await assert.rejects(invoke("designCanvas:view", "bot", report), /not available/u);
  await assert.rejects(invoke("designCanvas:view:get", "bot"), /not available/u);
  await assert.rejects(invoke("designCanvas:view", "missing", report), /no longer available/u);
  assert.equal(await views.get("bot", "workspace-1"), undefined);
  // The chat is deleted while its canvas is open; the unmount that follows still lands.
  await invoke("designCanvas:view", "chat-1", report);
  delete chats["chat-1"];
  await invoke("designCanvas:view", "chat-1", { mounted: false });
  assert.equal(views.mounted("workspace-1"), 0);
  await assert.rejects(invoke("designCanvas:view", "../x", { mounted: false }), /Invalid chat id/u);
});

test("when the window that reports views reloads, crashes or goes away, every canvas counts as closed", async (t) => {
  const { invokeFrom, views, senderWatches } = await fixture(t);
  const sender = { id: "window" };
  const report = {
    workspaceId: "workspace-1",
    view: { pageId: "page-1", viewport: { x: 0, y: 0, zoom: 1 } },
    focusId: 0,
  };
  await invokeFrom(sender, "designCanvas:view", "chat-1", report);
  assert.equal(views.mounted("workspace-1"), 1);
  senderWatches.find((watch) => watch.event === sender)!.reset();
  assert.equal(views.mounted("workspace-1"), 0);
  assert.equal((await views.get("chat-1", "workspace-1"))?.pageId, "page-1", "the page is kept");
});

test("3b: an app route a save takes off is remembered, unless the save says the person's undo took it off", async (t) => {
  const { invoke } = await fixture(t);
  const app = (id: string, route: string) => ({
    id,
    kind: "app" as const,
    title: route,
    appRoot: ".",
    route,
    viewport: { width: 1280, height: 800 },
    scale: 0.5,
    x: 0,
    y: 0,
    w: 640,
    h: 436,
    pageId: "page-1",
    createdBy: "aiden" as const,
  });
  await invoke(
    "designCanvas:save",
    "chat-1",
    { ...note, frames: [...note.frames, app("a", "/pricing"), app("b", "/about")] },
    0,
  );
  await invoke(
    "designCanvas:save",
    "chat-1",
    { ...note, frames: [...note.frames, app("b", "/about")] },
    1,
    { undoneRoutes: [appRouteKey(".", "/pricing")] },
  );
  assert.equal(
    ((await invoke("designCanvas:get", "chat-1")) as DesignCanvas).removedAppRoutes,
    undefined,
  );
  await invoke("designCanvas:save", "chat-1", note, 2);
  assert.deepEqual(
    ((await invoke("designCanvas:get", "chat-1")) as DesignCanvas).removedAppRoutes,
    [appRouteKey(".", "/about")],
  );
});

test("a conflicting or invalid save broadcasts nothing", async (t) => {
  const { invoke, broadcasts } = await fixture(t);
  await invoke("designCanvas:save", "chat-1", note, 0);
  const conflict = (await invoke("designCanvas:save", "chat-1", note, 0)) as {
    ok: boolean;
    reason?: string;
  };
  assert.equal(conflict.reason, "conflict");
  const invalid = (await invoke("designCanvas:save", "chat-1", { version: 9 }, 1)) as {
    reason?: string;
  };
  assert.equal(invalid.reason, "invalid");
  assert.equal(broadcasts.length, 1);
});

test("malformed parameters are rejected before the store is used", async (t) => {
  const { invoke, root, broadcasts } = await fixture(t);
  await assert.rejects(invoke("designCanvas:get", 42));
  await assert.rejects(invoke("designCanvas:get", "../escape"));
  await assert.rejects(invoke("designCanvas:save", "chat-1", note, -1));
  await assert.rejects(invoke("designCanvas:save", "chat-1", note, 1.5));
  await assert.rejects(invoke("designCanvas:save", "chat-1", note, "0"));
  await assert.rejects(invoke("designCanvas:save", undefined, note, 0));
  await assert.rejects(
    invoke("designCanvas:save", "chat-1", note, 0, { undoneRoutes: appRouteKey(".", "/a") }),
    /save options/u,
  );
  await assert.rejects(
    invoke("designCanvas:save", "chat-1", note, 0, { undoneRoutes: ["design/a.html"] }),
    /save options/u,
  );
  await assert.rejects(
    invoke("designCanvas:save", "chat-1", note, 0, { undoneRoutes: [appRouteKey("../x", "/")] }),
    /save options/u,
  );
  assert.deepEqual(await fs.readdir(root), []);
  assert.deepEqual(broadcasts, []);
});

test("a chat that does not exist has no canvas to read or write", async (t) => {
  const { invoke, root } = await fixture(t);
  await assert.rejects(invoke("designCanvas:get", "missing"), /no longer available/u);
  await assert.rejects(
    invoke("designCanvas:save", "missing", note, 0, { workspaceId: "workspace-1" }),
    /no longer available/u,
  );
  assert.deepEqual(await fs.readdir(root), []);
});

test("a Bot or feature-owned chat has no canvas to read or write", async (t) => {
  const { invoke, root, broadcasts } = await fixture(t, {
    chats: {
      bot: { id: "bot", workspaceId: "workspace-1", designMode: true, botId: "bot-1" },
      owned: {
        id: "owned",
        workspaceId: "workspace-1",
        owner: { kind: "routine" } as unknown as DesignCanvasChat["owner"],
      },
    },
  });
  for (const chatId of ["bot", "owned"]) {
    await assert.rejects(invoke("designCanvas:get", chatId), /Design mode is not available/u);
    await assert.rejects(
      invoke("designCanvas:save", chatId, note, 0),
      /Design mode is not available/u,
    );
  }
  assert.deepEqual(await fs.readdir(root), []);
  assert.deepEqual(broadcasts, []);
});

test("a regular chat's last edit still saves after design mode turns off", async (t) => {
  // Turning design mode off unmounts the canvas, which flushes its pending edit;
  // that save may land after the chat's flag has already cleared.
  const { invoke } = await fixture(t, {
    chats: { "chat-1": { id: "chat-1", workspaceId: "workspace-1" } },
  });
  assert.deepEqual(await invoke("designCanvas:save", "chat-1", note, 0), { ok: true, revision: 1 });
  assert.equal(((await invoke("designCanvas:get", "chat-1")) as DesignCanvas).revision, 1);
});

test("every handler refuses once the flag turns off", async (t) => {
  const { invoke, disable, root } = await fixture(t);
  disable();
  await assert.rejects(invoke("designCanvas:get", "chat-1"), /Design mode is not available/u);
  await assert.rejects(
    invoke("designCanvas:save", "chat-1", note, 0),
    /Design mode is not available/u,
  );
  assert.deepEqual(await fs.readdir(root), []);
});

test("a design-mode chat in a folder workspace gets one stable grant for that folder", async (t) => {
  const { invoke, grants } = await fixture(t);
  const first = (await invoke("designCanvas:grant", "chat-1")) as { grant: string };
  assert.match(first.grant, /^[a-z2-7]{52}$/u);
  assert.deepEqual(await invoke("designCanvas:grant", "chat-1"), first);
  assert.deepEqual(grants.resolve(first.grant), { chatId: "chat-1", workspaceRoot: "/work/site" });
});

test("designCanvas:grant returns v2BackupDir once when pre-v3 canvases were backed up", async (t) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-design-grant-backup-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const canvasesDir = path.join(root, "design-canvases");
  await fs.mkdir(canvasesDir, { recursive: true });
  await fs.writeFile(
    path.join(canvasesDir, "legacy-chat.json"),
    JSON.stringify({ version: 2, frames: [] }),
  );
  const { invoke } = await fixture(t, {
    extraDeps: {
      store: new DesignChatCanvases({
        store: new DesignCanvasStore({ root: () => canvasesDir }),
        workspaceIdOf: async () => "workspace-1",
      }),
    },
  });
  const first = (await invoke("designCanvas:grant", "chat-1")) as {
    grant: string;
    v2BackupDir?: string;
  };
  assert.match(first.grant, /^[a-z2-7]{52}$/u);
  assert.equal(first.v2BackupDir, `${canvasesDir}-v2-backup`);
  const second = (await invoke("designCanvas:grant", "chat-1")) as {
    grant: string;
    v2BackupDir?: string;
  };
  assert.deepEqual(second, { grant: first.grant });
});

test("designCanvas:grant preserves v2BackupDir notice if design mode turns off before delivery", async (t) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-design-grant-keep-notice-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const canvasesDir = path.join(root, "design-canvases");
  await fs.mkdir(canvasesDir, { recursive: true });
  await fs.writeFile(
    path.join(canvasesDir, "legacy-chat.json"),
    JSON.stringify({ version: 2, frames: [] }),
  );
  const chatCanvases = new DesignChatCanvases({
    store: new DesignCanvasStore({ root: () => canvasesDir }),
    workspaceIdOf: async () => "workspace-1",
  });
  let getChatCalls = 0;
  let designOn = true;
  const { invoke } = await fixture(t, {
    extraDeps: {
      store: chatCanvases,
      getChat: async (id) => {
        if (id !== "chat-1") return null;
        getChatCalls += 1;
        // Turn design mode off right after the initial check, while consumeV2BackupNotice runs.
        if (getChatCalls === 3) designOn = false;
        return {
          id: "chat-1",
          workspaceId: "workspace-1",
          ...(designOn ? { designMode: true as const } : {}),
        };
      },
    },
  });
  assert.deepEqual(await invoke("designCanvas:grant", "chat-1"), { error: "unavailable" });
  // Turning design mode back on later still delivers the preserved one-time notice.
  designOn = true;
  const next = (await invoke("designCanvas:grant", "chat-1")) as {
    grant: string;
    v2BackupDir?: string;
  };
  assert.equal(next.v2BackupDir, `${canvasesDir}-v2-backup`);
});

test("designCanvas:grant restores v2BackupDir notice and revokes grant if chat becomes invalid while marker write is in flight", async (t) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-design-grant-race-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const canvasesDir = path.join(root, "design-canvases");
  await fs.mkdir(canvasesDir, { recursive: true });
  await fs.writeFile(
    path.join(canvasesDir, "legacy-chat.json"),
    JSON.stringify({ version: 2, frames: [] }),
  );

  let designOn = true;
  let releaseMarkerWrite: (() => void) | undefined;
  let markerWriteStarted!: () => void;
  const markerWriteReady = new Promise<void>((resolve) => {
    markerWriteStarted = resolve;
  });
  let intercepted = false;
  const store = new DesignCanvasStore({
    root: () => canvasesDir,
    writeMarkerJson: async (target, value, options) => {
      if (
        !intercepted &&
        typeof value === "object" &&
        value !== null &&
        (value as { noticePending?: unknown }).noticePending === false
      ) {
        intercepted = true;
        markerWriteStarted();
        await new Promise<void>((resolve) => {
          releaseMarkerWrite = resolve;
        });
      }
      await writeJsonAtomic(target, value, options);
    },
  });
  const chatCanvases = new DesignChatCanvases({ store, workspaceIdOf: async () => "workspace-1" });
  const { invoke, grants } = await fixture(t, {
    extraDeps: {
      store: chatCanvases,
      getChat: async (id) =>
        id === "chat-1"
          ? {
              id: "chat-1",
              workspaceId: "workspace-1",
              ...(designOn ? { designMode: true as const } : {}),
            }
          : null,
    },
  });

  const firstPromise = invoke("designCanvas:grant", "chat-1");
  await markerWriteReady;
  // Invalidate design mode AFTER the initial canDeliver() passed, while noticePending: false is writing.
  designOn = false;
  releaseMarkerWrite!();
  assert.deepEqual(await firstPromise, { error: "unavailable" });
  assert.equal(grants.holds("chat-1", "/work/site"), false, "stale grant is revoked");

  // Re-enabling design mode later must still receive the restored one-time notice.
  designOn = true;
  const second = (await invoke("designCanvas:grant", "chat-1")) as {
    grant: string;
    v2BackupDir?: string;
  };
  assert.match(second.grant, /^[a-z2-7]{52}$/u);
  assert.equal(second.v2BackupDir, `${canvasesDir}-v2-backup`);
});

test("a chat that cannot frame workspace files gets no grant", async (t) => {
  const { invoke, issued } = await fixture(t, {
    chats: {
      off: { id: "off", workspaceId: "workspace-1" },
      bot: { id: "bot", workspaceId: "workspace-1", designMode: true, botId: "bot-1" },
      owned: {
        id: "owned",
        workspaceId: "workspace-1",
        designMode: true,
        owner: { kind: "routine" } as unknown as DesignCanvasChat["owner"],
      },
      loose: { id: "loose", workspaceId: "no-folder", designMode: true },
    },
    roots: { "workspace-1": "/work/site", "no-folder": null },
  });
  for (const chatId of ["off", "bot", "owned", "loose", "missing"]) {
    assert.deepEqual(await invoke("designCanvas:grant", chatId), { error: "unavailable" }, chatId);
  }
  assert.deepEqual(issued, []);
});

test("turning design mode off before the grant lands leaves no live grant", async (t) => {
  const { invoke, grants, chats } = await fixture(t);
  const issue = grants.issue.bind(grants);
  let issued = "";
  grants.issue = (chatId, root) => {
    issued = issue(chatId, root);
    chats["chat-1"] = { id: "chat-1", workspaceId: "workspace-1" };
    return issued;
  };
  assert.deepEqual(await invoke("designCanvas:grant", "chat-1"), { error: "unavailable" });
  assert.equal(grants.resolve(issued), null);
});

test("the grant handler refuses with the flag off and rejects malformed chat ids", async (t) => {
  const { invoke, disable, issued } = await fixture(t);
  await assert.rejects(invoke("designCanvas:grant", "../escape"), /Invalid chat id/u);
  await assert.rejects(invoke("designCanvas:grant", 7), /Invalid chat id/u);
  disable();
  await assert.rejects(invoke("designCanvas:grant", "chat-1"), /Design mode is not available/u);
  assert.deepEqual(issued, []);
});

test("a workspace removed or re-pointed while the grant is issued leaves no live grant", async (t) => {
  for (const later of [null, "/work/elsewhere"]) {
    const answers: Array<string | null> = ["/work/site", later];
    const { invoke, grants, issuedGrants } = await fixture(t, {
      workspaceRoot: async () => (answers.length > 1 ? answers.shift()! : answers[0]!),
    });
    assert.deepEqual(await invoke("designCanvas:grant", "chat-1"), { error: "unavailable" });
    assert.equal(issuedGrants.length, 1);
    assert.equal(grants.resolve(issuedGrants[0]!), null, String(later));
  }
});

/** A stand-in for a window's page: records captures and reports pixel sizes like Electron. */
function fakeWindow(content: { width: number; height: number }, scale = 1, zoom = 1) {
  const captured: Array<{ x: number; y: number; width: number; height: number }> = [];
  const image = (width: number, height: number): DesignCanvasCaptureImage => ({
    isEmpty: () => width === 0 || height === 0,
    getSize: () => ({ width, height }),
    resize: (size) => {
      const ratio = size.width / width;
      return image(size.width, size.height ?? Math.round(height * ratio));
    },
    toDataURL: () => `data:image/png;base64,${width}x${height}`,
  });
  const window: DesignCanvasCaptureWindow = {
    getContentSize: () => [content.width, content.height],
    getZoomFactor: () => zoom,
    capturePage: async (rect) => {
      captured.push(rect);
      return image(Math.round(rect.width * scale), Math.round(rect.height * scale));
    },
  };
  return { window, captured };
}

test("a capture comes from the asking window, clamped to its content", async (t) => {
  const mine = fakeWindow({ width: 1200, height: 800 });
  const other = fakeWindow({ width: 1200, height: 800 });
  const sender = { sender: "main window" };
  const { invokeFrom } = await fixture(t, {
    windowFor: (event) => (event === sender ? mine.window : other.window),
  });
  const result = await invokeFrom(sender, "designCanvas:capture", {
    x: -40,
    y: 700,
    width: 400.6,
    height: 300,
  });
  assert.deepEqual(mine.captured, [{ x: 0, y: 700, width: 361, height: 100 }]);
  assert.deepEqual(other.captured, []);
  assert.deepEqual(result, { dataUrl: "data:image/png;base64,361x100" });
});

test("a zoomed-in page captures the frame it shows, not the area its page coordinates name", async (t) => {
  // The page's rectangles are CSS pixels; at 125% zoom each one covers 1.25 window points.
  const page = fakeWindow({ width: 1000, height: 800 }, 1, 1.25);
  const { invoke } = await fixture(t, { windowFor: () => page.window });
  await invoke("designCanvas:capture", { x: 100, y: 100, width: 200, height: 100 });
  await invoke("designCanvas:capture", { x: 700, y: 600, width: 200, height: 100 });
  assert.deepEqual(page.captured, [
    { x: 125, y: 125, width: 250, height: 125 },
    { x: 875, y: 750, width: 125, height: 50 },
  ]);
});

test("a capture is a PNG no larger than 1024 px on its longest side", async (t) => {
  const retina = fakeWindow({ width: 2000, height: 1200 }, 2);
  const { invoke } = await fixture(t, { windowFor: () => retina.window });
  const result = (await invoke("designCanvas:capture", {
    x: 0,
    y: 0,
    width: 1600,
    height: 400,
  })) as {
    dataUrl: string;
  };
  assert.equal(DESIGN_CAPTURE_MAX_SIDE, 1024);
  assert.equal(result.dataUrl, "data:image/png;base64,1024x256");
  const small = (await invoke("designCanvas:capture", { x: 0, y: 0, width: 300, height: 200 })) as {
    dataUrl: string;
  };
  assert.equal(
    small.dataUrl,
    "data:image/png;base64,600x400",
    "a small capture is not scaled up or down",
  );
});

test("an empty, off-window or malformed rectangle captures nothing", async (t) => {
  const page = fakeWindow({ width: 1000, height: 800 });
  const { invoke } = await fixture(t, { windowFor: () => page.window });
  for (const rect of [
    { x: 0, y: 0, width: 0, height: 100 },
    { x: 1200, y: 0, width: 100, height: 100 },
    { x: 0, y: -500, width: 100, height: 100 },
    { x: Number.NaN, y: 0, width: 100, height: 100 },
    { x: 0, y: 0, width: Infinity, height: 100 },
    "0,0,100,100",
    null,
  ]) {
    assert.deepEqual(
      await invoke("designCanvas:capture", rect),
      { error: "unavailable" },
      JSON.stringify(rect),
    );
  }
  assert.deepEqual(page.captured, []);
});

test("a capture with no window behind the sender, or with the flag off, is refused", async (t) => {
  const { invoke } = await fixture(t);
  assert.deepEqual(await invoke("designCanvas:capture", { x: 0, y: 0, width: 10, height: 10 }), {
    error: "unavailable",
  });
  const page = fakeWindow({ width: 1000, height: 800 });
  const later = await fixture(t, { windowFor: () => page.window });
  later.disable();
  await assert.rejects(
    later.invoke("designCanvas:capture", { x: 0, y: 0, width: 10, height: 10 }),
    /Design mode is not available/u,
  );
  assert.deepEqual(page.captured, []);
});

test("watching replaces the chat's watched set under its own workspace folder", async (t) => {
  const { invoke, watched } = await fixture(t);
  await invoke("designCanvas:watch", "chat-1", ["design/hero.html", "design/about.html"]);
  await invoke("designCanvas:watch", "chat-1", []);
  assert.deepEqual(watched, [
    ["chat-1", "/work/site", ["design/hero.html", "design/about.html"]],
    ["chat-1", "/work/site", []],
  ]);
});

test("a chat that cannot frame workspace files stops being watched", async (t) => {
  const { invoke, watched } = await fixture(t, {
    chats: {
      off: { id: "off", workspaceId: "workspace-1" },
      bot: { id: "bot", workspaceId: "workspace-1", designMode: true, botId: "bot-1" },
      loose: { id: "loose", workspaceId: "nowhere", designMode: true },
    },
  });
  for (const chatId of ["off", "bot", "loose"]) {
    await invoke("designCanvas:watch", chatId, ["design/hero.html"]);
  }
  assert.deepEqual(watched, [
    ["clear", "off"],
    ["clear", "bot"],
    ["clear", "loose"],
  ]);
});

test("watching rejects malformed arguments and refuses with the flag off", async (t) => {
  const { invoke, watched, disable } = await fixture(t);
  await assert.rejects(invoke("designCanvas:watch", "chat-1", "design/hero.html"));
  await assert.rejects(invoke("designCanvas:watch", "chat-1", [42]));
  await assert.rejects(invoke("designCanvas:watch", "../chat", []));
  disable();
  await assert.rejects(invoke("designCanvas:watch", "chat-1", []), /Design mode is not available/u);
  assert.deepEqual(watched, []);
});

async function pickWorkspace(t: TestContext) {
  const site = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-design-pick-"));
  const outside = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-design-outside-"));
  t.after(() => fs.rm(site, { recursive: true, force: true }));
  t.after(() => fs.rm(outside, { recursive: true, force: true }));
  await fs.mkdir(path.join(site, "design", "img"), { recursive: true });
  await fs.writeFile(path.join(site, "design", "hero page.html"), "<p>hi</p>");
  await fs.writeFile(path.join(site, "design", "img", "logo.png"), "png");
  await fs.writeFile(path.join(site, "notes.md"), "# notes");
  await fs.writeFile(path.join(outside, "secret.html"), "<p>secret</p>");
  await fs.symlink(path.join(outside, "secret.html"), path.join(site, "design", "link.html"));
  return { site, outside };
}

test("picking a file opens the dialog in the workspace and returns its relative path", async (t) => {
  const { site } = await pickWorkspace(t);
  let choice: string | null = path.join(site, "design", "hero page.html");
  const { invoke, dialogs } = await fixture(t, {
    roots: { "workspace-1": site },
    pickFile: async () => choice,
  });
  assert.deepEqual(await invoke("designCanvas:pickFile", "chat-1", "file"), {
    path: "design/hero page.html",
  });
  assert.equal(dialogs[0]?.defaultPath, site);
  assert.equal(dialogs[0]?.kind, "file");
  choice = path.join(site, "design", "img", "logo.png");
  assert.deepEqual(await invoke("designCanvas:pickFile", "chat-1", "image"), {
    path: "design/img/logo.png",
  });
  choice = null;
  assert.deepEqual(await invoke("designCanvas:pickFile", "chat-1", "file"), { cancelled: true });
});

test("a picked file of the wrong type is unsupported", async (t) => {
  const { site } = await pickWorkspace(t);
  let choice = path.join(site, "design", "img", "logo.png");
  const { invoke } = await fixture(t, {
    roots: { "workspace-1": site },
    pickFile: async () => choice,
  });
  assert.deepEqual(await invoke("designCanvas:pickFile", "chat-1", "file"), {
    error: "unsupported",
  });
  choice = path.join(site, "notes.md");
  assert.deepEqual(await invoke("designCanvas:pickFile", "chat-1", "image"), {
    error: "unsupported",
  });
  choice = path.join(site, "design", "hero page.html");
  assert.deepEqual(await invoke("designCanvas:pickFile", "chat-1", "image"), {
    error: "unsupported",
  });
});

test("a picked file outside the workspace, or linked from outside it, is refused", async (t) => {
  const { site, outside } = await pickWorkspace(t);
  let choice = path.join(outside, "secret.html");
  const { invoke } = await fixture(t, {
    roots: { "workspace-1": site },
    pickFile: async () => choice,
  });
  assert.deepEqual(await invoke("designCanvas:pickFile", "chat-1", "file"), {
    error: "outside-workspace",
  });
  choice = path.join(site, "design", "link.html");
  assert.deepEqual(await invoke("designCanvas:pickFile", "chat-1", "file"), {
    error: "outside-workspace",
  });
});

test("a chat that cannot frame workspace files never opens the dialog", async (t) => {
  const { invoke, dialogs } = await fixture(t, {
    chats: { off: { id: "off", workspaceId: "workspace-1" } },
    pickFile: async () => "/work/site/a.html",
  });
  assert.deepEqual(await invoke("designCanvas:pickFile", "off", "file"), { error: "unavailable" });
  await assert.rejects(invoke("designCanvas:pickFile", "off", "video"));
  assert.deepEqual(dialogs, []);
});

/** A canvas with a workspace page, an image, an artifact and a note, saved for chat-1. */
async function exportCanvas(
  t: TestContext,
  options: Parameters<typeof fixture>[1] = {},
): Promise<Awaited<ReturnType<typeof fixture>> & { site: string; out: string }> {
  const { site } = await pickWorkspace(t);
  const out = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-design-export-"));
  t.after(() => fs.rm(out, { recursive: true, force: true }));
  const harness = await fixture(t, { roots: { "workspace-1": site }, ...options });
  const frame = { x: 0, y: 0, w: 640, h: 436, pageId: "page-1", createdBy: "person" as const };
  const doc: DesignCanvas = {
    ...emptyDesignCanvas(),
    frames: [
      {
        ...frame,
        id: "page",
        kind: "file",
        title: "Hero: Pricing",
        path: "design/hero page.html",
        designWidth: 768,
        paper: "a4",
        printMode: "fixed",
      },
      { ...frame, id: "logo", kind: "image", title: "logo.png", path: "design/img/logo.png" },
      { ...frame, id: "chart", kind: "artifact", title: "Sales chart", mediaId: "media-1" },
      { ...frame, id: "gone", kind: "file", title: "Gone", path: "design/missing.html" },
      { ...frame, id: "n", kind: "note", title: "Note", text: "hi" },
    ],
  };
  assert.deepEqual(await harness.invoke("designCanvas:save", "chat-1", doc, 0), {
    ok: true,
    revision: 1,
  });
  return { ...harness, site, out };
}

test("a page downloads as a PNG or a PDF drawn from its own address, with its paper and layout", async (t) => {
  let destination = "";
  const harness = await exportCanvas(t, { saveFile: () => destination });
  const { invoke, out, renders, saveDialogs, issuedGrants } = harness;
  destination = path.join(out, "hero.png");
  assert.deepEqual(await invoke("designCanvas:export", "chat-1", "page", "png"), { saved: true });
  assert.equal(saveDialogs[0]?.defaultPath, "Hero-Pricing.png");
  assert.deepEqual(saveDialogs[0]?.filters, [{ name: "PNG image", extensions: ["png"] }]);
  const grant = issuedGrants[issuedGrants.length - 1];
  assert.deepEqual(renders[0], {
    url: `aiden-design://${grant}/design/hero%20page.html`,
    width: 768,
    format: "png",
    paper: "a4",
    printMode: "fixed",
  });
  assert.equal(
    await fs.readFile(destination, "utf8"),
    `png:aiden-design://${grant}/design/hero%20page.html`,
  );

  destination = path.join(out, "hero.pdf");
  assert.deepEqual(await invoke("designCanvas:export", "chat-1", "page", "pdf"), { saved: true });
  assert.equal(renders[1]?.format, "pdf");
  assert.ok((await fs.readFile(destination, "utf8")).startsWith("pdf:"));
});

test("the original file of a page or an image is copied as it is on disk", async (t) => {
  let destination = "";
  const { invoke, out, site, renders, saveDialogs } = await exportCanvas(t, {
    saveFile: () => destination,
  });
  destination = path.join(out, "copy.html");
  assert.deepEqual(await invoke("designCanvas:export", "chat-1", "page", "source"), {
    saved: true,
  });
  assert.equal(saveDialogs[0]?.defaultPath, "hero page.html");
  assert.deepEqual(
    await fs.readFile(destination),
    await fs.readFile(path.join(site, "design", "hero page.html")),
  );
  destination = path.join(out, "logo.png");
  assert.deepEqual(await invoke("designCanvas:export", "chat-1", "logo", "source"), {
    saved: true,
  });
  assert.deepEqual(
    await fs.readFile(destination),
    await fs.readFile(path.join(site, "design", "img", "logo.png")),
  );
  assert.deepEqual(renders, [], "copying never draws the page");
});

test("an artifact downloads from its preview, and its original goes through the artifact export", async (t) => {
  let destination = "";
  const { invoke, out, renders, artifactExports, saveDialogs } = await exportCanvas(t, {
    saveFile: () => destination,
    artifacts: { "media-1": "aiden-genui://preview/abc" },
  });
  destination = path.join(out, "chart.png");
  assert.deepEqual(await invoke("designCanvas:export", "chat-1", "chart", "png"), { saved: true });
  assert.deepEqual(renders[0], { url: "aiden-genui://preview/abc", width: 640, format: "png" });
  assert.deepEqual(await invoke("designCanvas:export", "chat-1", "chart", "source"), {
    saved: true,
  });
  assert.deepEqual(artifactExports, ["chat-1/media-1"]);
  assert.equal(saveDialogs.length, 1, "the artifact export shows its own dialog");
});

test("a dark, tweaked page exports with its tweaks on its address, and only a dark artifact takes the canvas's theme", async (t) => {
  let destination = "";
  const harness = await exportCanvas(t, {
    saveFile: () => destination,
    artifacts: { "media-1": "aiden-genui://preview/abc" },
  });
  const { invoke, out, renders, artifactThemes, issuedGrants } = harness;
  destination = path.join(out, "x.png");
  const theme = { colorScheme: "dark", vars: {} };
  assert.deepEqual(await invoke("designCanvas:export", "chat-1", "chart", "png", theme), {
    saved: true,
  });
  assert.deepEqual(artifactThemes, [undefined], "a light artifact keeps the default theme");

  const stored = (await invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  const doc: DesignCanvas = {
    ...stored,
    frames: stored.frames.map((frame) =>
      frame.id === "page"
        ? { ...frame, dark: true, tweaks: { "--accent": "#ff0055", "data-density": "compact" } }
        : frame.id === "chart"
          ? { ...frame, dark: true }
          : frame,
    ),
  };
  assert.deepEqual(await invoke("designCanvas:save", "chat-1", doc, stored.revision), {
    ok: true,
    revision: stored.revision + 1,
  });
  assert.deepEqual(await invoke("designCanvas:export", "chat-1", "chart", "png", theme), {
    saved: true,
  });
  assert.deepEqual(artifactThemes[1], theme);
  assert.deepEqual(await invoke("designCanvas:export", "chat-1", "page", "png"), { saved: true });
  const url = new URL(renders[renders.length - 1]!.url.replace(/^aiden-design:/u, "https:"));
  assert.equal(
    renders[renders.length - 1]!.url.startsWith(
      `aiden-design://${issuedGrants[issuedGrants.length - 1]}/design/hero%20page.html?`,
    ),
    true,
  );
  assert.equal(url.searchParams.get("aiden-dark"), "1");
  assert.deepEqual(JSON.parse(url.searchParams.get("aiden-tweaks")!), {
    vars: { "--accent": "#ff0055" },
    attrs: { "data-density": "compact" },
  });
});

test("a plain text change is written into the page's file only where it is found once, and never through a link out", async (t) => {
  const { invoke, site } = await exportCanvas(t);
  const file = path.join(site, "design", "hero page.html");
  await fs.writeFile(file, "<h1>Hi</h1>\n<p>Hi</p>\n<p>Plan &amp; ship</p>\n");
  assert.deepEqual(
    await invoke("designCanvas:editText", "chat-1", "page", [
      { before: "Plan & ship", after: "Plan, build & ship" },
    ]),
    { ok: true },
  );
  assert.equal(
    // check-aiden-rules: allow no-source-grep-test reads a page file the handler wrote in a temp workspace, not Aiden source
    await fs.readFile(file, "utf8"),
    "<h1>Hi</h1>\n<p>Hi</p>\n<p>Plan, build &amp; ship</p>\n",
  );
  assert.deepEqual(
    await invoke("designCanvas:editText", "chat-1", "page", [{ before: "Hi", after: "Hey" }]),
    {
      ok: false,
      reason: "ambiguous",
    },
  );
  assert.deepEqual(
    await invoke(
      "designCanvas:editText",
      "chat-1",
      "page",
      [{ before: "Hi", after: "Hey" }],
      "design/hero page.html:2",
    ),
    { ok: true },
    "the element's stamp picks the line",
  );
  assert.equal(
    await fs.readFile(file, "utf8"),
    "<h1>Hi</h1>\n<p>Hey</p>\n<p>Plan, build &amp; ship</p>\n",
  );

  assert.deepEqual(
    await invoke("designCanvas:editText", "chat-1", "n", [{ before: "hi", after: "yo" }]),
    {
      ok: false,
      reason: "unavailable",
    },
  );
  await assert.rejects(
    invoke("designCanvas:editText", "chat-1", "page", [{ before: 1, after: "x" }]),
  );
  await assert.rejects(invoke("designCanvas:editText", "chat-1", "page", []));

  // A frame whose file is a link out of the workspace is never written.
  const stored = (await invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  const linked: DesignCanvas = {
    ...stored,
    frames: [...stored.frames, { ...stored.frames[0]!, id: "link", path: "design/link.html" }],
  };
  assert.deepEqual(await invoke("designCanvas:save", "chat-1", linked, stored.revision), {
    ok: true,
    revision: stored.revision + 1,
  });
  assert.deepEqual(
    await invoke("designCanvas:editText", "chat-1", "link", [{ before: "secret", after: "mine" }]),
    {
      ok: false,
      reason: "missing",
    },
  );
});

test("make default writes a frame's values into its page, keeps words it can't place, and undoes only an untouched file", async (t) => {
  const { invoke, site } = await exportCanvas(t);
  const file = path.join(site, "design", "hero page.html");
  const page = `<html><head><script type="application/aiden-tweaks">[
  { "id": "radius", "type": "number", "min": 0, "max": 24, "unit": "px", "default": 8, "var": "--radius" },
  { "id": "title", "type": "text", "default": "Hi", "attr": "data-title" },
  { "id": "cta", "type": "text", "default": "Go", "attr": "data-cta" }
]</script></head><body><h1 data-aiden-text="title">Hi</h1><a data-aiden-text="cta"><i>Go</i></a><b>Go</b></body></html>`;
  await fs.writeFile(file, page);
  const values = { "--radius": "16px", "data-title": "Hello", "data-cta": "Start" };
  const bake = async (next: Record<string, string> | undefined) => {
    const answer = (await invoke("designCanvas:bakeTweaks", "chat-1", "page", next)) as {
      ok: boolean;
      written?: Record<string, string>;
      kept?: string[];
      undoId?: string;
    };
    if (answer.ok) assert.equal(typeof answer.undoId, "string");
    return answer;
  };
  const first = await bake(values);
  assert.deepEqual(first.kept, ["data-cta"]);
  assert.deepEqual(first.written, { "--radius": "16px", "data-title": "Hello" });
  const baked = await fs.readFile(file, "utf8");
  assert.match(baked, /<style data-aiden-tweaks>\n:root:root:root \{ --radius: 16px; \}/u);
  assert.match(baked, /<h1 data-aiden-text="title">Hello<\/h1>/u);
  assert.match(
    baked,
    /<a data-aiden-text="cta"><i>Go<\/i><\/a><b>Go<\/b>/u,
    "words that can't be placed stay for the frame to keep",
  );
  assert.match(baked, /"default": "Go"/u, "and the file still says its old words");
  assert.doesNotMatch(baked, /data-cta=/u);
  assert.match(baked, /"default": 16/u);

  assert.deepEqual(await invoke("designCanvas:undoBakeTweaks", "chat-1", "page", first.undoId), {
    ok: true,
  });
  assert.equal(await fs.readFile(file, "utf8"), page);
  assert.deepEqual(
    await invoke("designCanvas:undoBakeTweaks", "chat-1", "page", first.undoId),
    { ok: false, reason: "unchanged" },
    "one undo per make default",
  );

  // An older Make default's Undo leaves a later one alone; the later one's Undo still works.
  const older = await bake(values);
  const newer = await bake({ "--radius": "20px" });
  assert.match(await fs.readFile(file, "utf8"), /--radius: 20px;/u);
  assert.deepEqual(await invoke("designCanvas:undoBakeTweaks", "chat-1", "page", older.undoId), {
    ok: false,
    reason: "changed",
  });
  assert.match(await fs.readFile(file, "utf8"), /--radius: 20px;/u);
  assert.deepEqual(await invoke("designCanvas:undoBakeTweaks", "chat-1", "page", newer.undoId), {
    ok: true,
  });
  assert.match(await fs.readFile(file, "utf8"), /--radius: 16px;/u);

  const again = await bake({ "--radius": "12px" });
  await fs.writeFile(file, `${await fs.readFile(file, "utf8")}<!-- edited -->`);
  assert.deepEqual(
    await invoke("designCanvas:undoBakeTweaks", "chat-1", "page", again.undoId),
    { ok: false, reason: "changed" },
    "a file changed since is left alone",
  );

  assert.deepEqual(await invoke("designCanvas:bakeTweaks", "chat-1", "page", undefined), {
    ok: false,
    reason: "unchanged",
  });
  await fs.writeFile(file, "<p>No tweaks here</p>");
  assert.deepEqual(await invoke("designCanvas:bakeTweaks", "chat-1", "page", values), {
    ok: false,
    reason: "not-found",
  });
  await assert.rejects(invoke("designCanvas:bakeTweaks", "chat-1", "page", { color: "red" }));
});

test("text edits of one page made at once all land in its file", async (t) => {
  const { invoke, site } = await exportCanvas(t);
  const file = path.join(site, "design", "hero page.html");
  const lines = Array.from({ length: 8 }, (_, index) => `<p>Line ${index} old</p>`);
  await fs.writeFile(file, `${lines.join("\n")}\n`);
  const results = await Promise.all(
    lines.map((_, index) =>
      invoke("designCanvas:editText", "chat-1", "page", [
        { before: `Line ${index} old`, after: `Line ${index} new` },
      ]),
    ),
  );
  assert.deepEqual(
    results,
    lines.map(() => ({ ok: true })),
  );
  assert.equal(
    await fs.readFile(file, "utf8"),
    `${lines.map((_, index) => `<p>Line ${index} new</p>`).join("\n")}\n`,
    "no edit overwrote another",
  );
});

test("nothing is saved when the dialog is cancelled, the file is gone, or drawing fails", async (t) => {
  let destination: string | null = null;
  const { invoke, out, renders } = await exportCanvas(t, {
    saveFile: () => destination,
    renderFrame: async () => {
      throw new Error("crashed");
    },
  });
  assert.deepEqual(await invoke("designCanvas:export", "chat-1", "page", "png"), {
    canceled: true,
  });
  assert.deepEqual(renders, [], "a cancelled dialog draws nothing");
  destination = path.join(out, "x.png");
  assert.deepEqual(await invoke("designCanvas:export", "chat-1", "gone", "png"), {
    error: "missing",
  });
  assert.deepEqual(await invoke("designCanvas:export", "chat-1", "chart", "pdf"), {
    error: "missing",
  });
  assert.deepEqual(await invoke("designCanvas:export", "chat-1", "page", "png"), {
    error: "failed",
  });
  await assert.rejects(fs.access(destination));
});

test("only a frame the stored canvas holds exports, and only in the formats its kind has", async (t) => {
  const { invoke, saveDialogs, chats } = await exportCanvas(t, { saveFile: () => "/nowhere" });
  assert.deepEqual(await invoke("designCanvas:export", "chat-1", "n", "png"), {
    error: "unavailable",
  });
  assert.deepEqual(await invoke("designCanvas:export", "chat-1", "logo", "pdf"), {
    error: "unavailable",
  });
  assert.deepEqual(await invoke("designCanvas:export", "chat-1", "nope", "png"), {
    error: "unavailable",
  });
  await assert.rejects(invoke("designCanvas:export", "chat-1", "page", "svg"));
  await assert.rejects(invoke("designCanvas:export", "chat-1", 7, "png"));
  // Out of design mode the workspace may no longer be framed, so its files stay put.
  chats["chat-1"] = { id: "chat-1", workspaceId: "workspace-1" };
  assert.deepEqual(await invoke("designCanvas:export", "chat-1", "page", "source"), {
    error: "unavailable",
  });
  assert.deepEqual(saveDialogs, []);
});

test("another chat's visual on the shared canvas previews, exports and shows its code through that chat, while it shares the workspace", async (t) => {
  let destination = "";
  const harness = await exportCanvas(t, {
    chats: {
      "chat-1": { id: "chat-1", workspaceId: "workspace-1", designMode: true },
      "chat-a": { id: "chat-a", workspaceId: "workspace-1" },
      "chat-x": { id: "chat-x", workspaceId: "workspace-2" },
      routine: {
        id: "routine",
        workspaceId: "workspace-1",
        owner: { kind: "routine", id: "r1" } as never,
      },
    },
    saveFile: () => destination,
    artifacts: { "media-1": "aiden-genui://preview/abc" },
    artifactHtml: { "media-1": "<svg>chart</svg>" },
  });
  const { invoke, out, store, artifactReads, artifactExports } = harness;
  destination = path.join(out, "chart.png");
  const box = {
    x: 0,
    y: 0,
    w: 640,
    h: 436,
    pageId: "page-1",
    createdBy: "aiden" as const,
    kind: "artifact" as const,
    mediaId: "media-1",
  };
  await store.update("chat-1", (doc) => ({
    ...doc,
    frames: [
      ...doc.frames,
      { ...box, id: "a-chart", title: "A's chart", chatId: "chat-a" },
      { ...box, id: "x-chart", title: "Moved chat's chart", chatId: "chat-x" },
      { ...box, id: "gone-chart", title: "Deleted chat's chart", chatId: "chat-deleted" },
      { ...box, id: "routine-chart", title: "A routine's chart", chatId: "routine" },
    ],
  }));

  assert.deepEqual(await invoke("designCanvas:export", "chat-1", "a-chart", "png"), {
    saved: true,
  });
  assert.deepEqual(await invoke("designCanvas:export", "chat-1", "a-chart", "source"), {
    saved: true,
  });
  assert.deepEqual(await invoke("designCanvas:source", "chat-1", "a-chart"), {
    text: "<svg>chart</svg>",
    truncated: false,
  });
  assert.deepEqual(artifactReads, ["preview chat-a/media-1", "html chat-a/media-1"]);
  assert.deepEqual(artifactExports, ["chat-a/media-1"]);

  // A chat now in another workspace, or deleted, no longer lends its visuals to this canvas,
  // and a routine's never does, even in the same workspace.
  for (const frameId of ["x-chart", "gone-chart", "routine-chart"]) {
    assert.deepEqual(await invoke("designCanvas:export", "chat-1", frameId, "png"), {
      error: "unavailable",
    });
    assert.deepEqual(await invoke("designCanvas:export", "chat-1", frameId, "source"), {
      error: "unavailable",
    });
    assert.deepEqual(await invoke("designCanvas:source", "chat-1", frameId), {
      error: "unavailable",
    });
  }
  assert.equal(artifactReads.length, 2, "nothing was read for them");
  assert.equal(artifactExports.length, 1);
});

test("the Code tab reads a page's file or an artifact's HTML, cut at 512 KiB, and nothing else", async (t) => {
  const harness = await exportCanvas(t, { artifactHtml: { "media-1": "<svg>chart</svg>" } });
  const { invoke, site } = harness;
  const page = path.join(site, "design/hero page.html");
  assert.deepEqual(await invoke("designCanvas:source", "chat-1", "page"), {
    text: await fs.readFile(page, "utf8"),
    truncated: false,
  });
  assert.deepEqual(await invoke("designCanvas:source", "chat-1", "chart"), {
    text: "<svg>chart</svg>",
    truncated: false,
  });
  assert.deepEqual(await invoke("designCanvas:source", "chat-1", "gone"), { error: "missing" });
  assert.deepEqual(await invoke("designCanvas:source", "chat-1", "n"), { error: "unavailable" });
  assert.deepEqual(await invoke("designCanvas:source", "chat-1", "nowhere"), {
    error: "unavailable",
  });
  await assert.rejects(invoke("designCanvas:source", "chat-1", ""), /Invalid design frame/);

  await fs.writeFile(page, "a".repeat(DESIGN_SOURCE_MAX_BYTES + 10));
  const big = (await invoke("designCanvas:source", "chat-1", "page")) as {
    text: string;
    truncated: boolean;
  };
  assert.equal(big.truncated, true);
  assert.equal(big.text.length, DESIGN_SOURCE_MAX_BYTES);
});

test("Send to canvas puts a chat visual on the chat's page as the person's frame, once", async (t) => {
  const { invoke, broadcasts, focusSent } = await fixture(t, {
    // Not in design mode yet: the person's action turns it on after the frame lands.
    chats: { "chat-1": { id: "chat-1", workspaceId: "workspace-1" } },
    artifactTitles: { "media-1": "  Revenue mockup  " },
    artifactHtml: { "media-1": "<main><h1>Revenue</h1></main>" },
  });
  const placed = (await invoke(
    "designCanvas:placeArtifact",
    "chat-1",
    "media-1",
  )) as DesignCanvasPlaceArtifactResult;
  assert.deepEqual(placed, { status: "placed", frameId: "placed-1" });
  // Announced as the person's own step, so an open canvas can undo it.
  assert.deepEqual(broadcasts, [
    { workspaceId: "workspace-1", chatId: "chat-1", revision: 1, step: "send-to-canvas:1" },
  ]);
  const doc = (await invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  const frame = doc.frames.find((entry) => entry.id === "placed-1");
  assert.ok(frame);
  assert.equal(frame.kind, "artifact");
  assert.equal(frame.title, "Revenue mockup");
  assert.equal(frame.createdBy, "person");
  assert.equal(frame.pageId, "page-1");
  assert.equal(frame.chatId, "chat-1", "the frame names the chat whose visual it shows");
  assert.ok(frame.kind === "artifact" && frame.mediaId === "media-1");

  // Sending it again shows the frame already there and changes nothing.
  assert.deepEqual(await invoke("designCanvas:placeArtifact", "chat-1", "media-1"), {
    status: "already",
    frameId: "placed-1",
  });
  assert.equal(broadcasts.length, 1);
  assert.equal(((await invoke("designCanvas:get", "chat-1")) as DesignCanvas).revision, 1);
  assert.deepEqual(
    focusSent.map((sent) => sent.request),
    [],
    "the frame is already on the page on screen",
  );
});

test("Send to canvas lands on the chat's view page", async (t) => {
  const { invoke, store, views } = await fixture(t, {
    chats: { "chat-1": { id: "chat-1", workspaceId: "workspace-1" } },
    artifactTitles: { "media-1": "Chart" },
    artifactHtml: { "media-1": "<p>chart</p>" },
  });
  await store.update("chat-1", (current) => ({
    ...current,
    pages: [...current.pages, { id: "page-2", name: "Ideas" }],
  }));
  await views.report(
    "chat-1",
    "workspace-1",
    { pageId: "page-2", viewport: { x: 0, y: 0, zoom: 1 } },
    0,
  );
  await invoke("designCanvas:placeArtifact", "chat-1", "media-1");
  const doc = (await invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  assert.equal(doc.frames[0]?.pageId, "page-2");
});

test("Send to canvas centres a visual in the canvas the person sees, and focuses the page a sent visual is already on without changing the document", async (t) => {
  const marker = { id: "window" };
  const { invoke, invokeFrom, store, views, broadcasts, focusSent } = await fixture(t, {
    chats: { "chat-1": { id: "chat-1", workspaceId: "workspace-1" } },
    artifactTitles: { "media-1": "Wide", "media-2": "Default" },
    artifactHtml: { "media-1": "<p>wide</p>", "media-2": "<p>default</p>" },
  });
  // A 3000 x 2000 canvas on screen at zoom 1: the frame lands in its middle.
  await invoke("designCanvas:placeArtifact", "chat-1", "media-1", {
    viewSize: { w: 3000, h: 2000 },
  });
  // A size that does not parse is ignored, not refused.
  await invoke("designCanvas:placeArtifact", "chat-1", "media-2", {
    viewSize: { w: -5, h: "tall" },
  });
  let doc = (await invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  const wide = doc.frames.find((frame) => frame.kind === "artifact" && frame.mediaId === "media-1");
  assert.ok(wide);
  assert.deepEqual([wide.x + wide.w / 2, wide.y + wide.h / 2], [1500, 1000]);
  assert.ok(doc.frames.some((frame) => frame.kind === "artifact" && frame.mediaId === "media-2"));

  // The person moves to another page; sending the visual again takes them back to it.
  await store.update("chat-1", (current) => ({
    ...current,
    pages: [...current.pages, { id: "page-2", name: "Ideas" }],
  }));
  await views.report(
    "chat-1",
    "workspace-1",
    { pageId: "page-2", viewport: { x: 0, y: 0, zoom: 1 } },
    0,
  );
  const revision = ((await invoke("designCanvas:get", "chat-1")) as DesignCanvas).revision;
  const before = broadcasts.length;
  assert.deepEqual(await invokeFrom(marker, "designCanvas:placeArtifact", "chat-1", "media-1"), {
    status: "already",
    frameId: wide.id,
    page: "Page 1",
  });
  doc = (await invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  assert.equal(doc.revision, revision, "the shared document is not changed");
  assert.equal(doc.frames.length, 2, "nothing new is placed");
  assert.equal(broadcasts.length, before, "nothing to announce");
  assert.deepEqual(focusSent, [
    {
      event: marker,
      request: { chatId: "chat-1", pageId: "page-1", frameIds: [wide.id], focusId: 1 },
    },
  ]);
  assert.equal(
    (await views.get("chat-1", "workspace-1"))?.pageId,
    "page-1",
    "the chat's view is on that page at once",
  );
});

test("Send to canvas refuses a visual the chat no longer has, or HTML that fails the visual checks", async (t) => {
  const { invoke, broadcasts } = await fixture(t, {
    artifactTitles: { "media-1": "Gone", "media-2": "Remote image" },
    artifactHtml: { "media-2": '<img src="https://evil.test/x.png">' },
  });
  assert.deepEqual(await invoke("designCanvas:placeArtifact", "chat-1", "media-1"), {
    error: "missing",
  });
  assert.deepEqual(await invoke("designCanvas:placeArtifact", "chat-1", "media-9"), {
    error: "missing",
  });
  assert.deepEqual(await invoke("designCanvas:placeArtifact", "chat-1", "media-2"), {
    error: "unsafe",
  });
  await assert.rejects(
    invoke("designCanvas:placeArtifact", "chat-1", "../media"),
    /Invalid visual/u,
  );
  await assert.rejects(invoke("designCanvas:placeArtifact", "chat-1", 7), /Invalid visual/u);
  assert.deepEqual(broadcasts, []);
  assert.deepEqual(((await invoke("designCanvas:get", "chat-1")) as DesignCanvas).frames, []);
});

test("Send to canvas is refused in a Bot or routine chat and reports a full canvas", async (t) => {
  const { invoke, store } = await fixture(t, {
    chats: {
      "chat-1": { id: "chat-1", workspaceId: "workspace-1", designMode: true },
      bot: { id: "bot", workspaceId: "workspace-1", designMode: true, botId: "bot-1" },
      routine: {
        id: "routine",
        workspaceId: "workspace-1",
        designMode: true,
        owner: { kind: "routine" } as unknown as DesignCanvasChat["owner"],
      },
    },
    artifactTitles: { "media-1": "Chart" },
    artifactHtml: { "media-1": "<p>chart</p>" },
  });
  await assert.rejects(invoke("designCanvas:placeArtifact", "bot", "media-1"), /not available/u);
  await assert.rejects(
    invoke("designCanvas:placeArtifact", "routine", "media-1"),
    /not available/u,
  );
  await assert.rejects(
    invoke("designCanvas:placeArtifact", "missing-chat", "media-1"),
    /no longer available/u,
  );

  await store.update("chat-1", (doc) => ({
    ...doc,
    frames: Array.from({ length: 400 }, (_, index) => ({
      id: `n${index}`,
      kind: "note" as const,
      title: "Note",
      x: index * 10,
      y: 0,
      w: 200,
      h: 120,
      text: "",
      pageId: doc.pages[0]!.id,
      createdBy: "person" as const,
    })),
  }));
  assert.deepEqual(await invoke("designCanvas:placeArtifact", "chat-1", "media-1"), {
    error: "full",
  });
});

/** A workspace folder holding the linter's valid fixture as its DESIGN.md, with an `apps/web` folder. */
async function designMdWorkspace(t: TestContext): Promise<string> {
  const workspace = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-design-md-ipc-"));
  t.after(() => fs.rm(workspace, { recursive: true, force: true }));
  const valid = await fs.readFile(
    new URL("../services/design-canvas/design-md/fixtures/valid.md", import.meta.url),
    "utf8",
  );
  await fs.writeFile(path.join(workspace, "DESIGN.md"), valid);
  await fs.mkdir(path.join(workspace, "apps", "web"), { recursive: true });
  return workspace;
}

/** A listing of every file under `folder` with its size and mtime, to show nothing was written. */
async function listing(folder: string): Promise<string[]> {
  const entries = await fs.readdir(folder, { recursive: true, withFileTypes: true });
  return Promise.all(
    entries.map(async (entry) => {
      const full = path.join(entry.parentPath, entry.name);
      const info = await fs.stat(full);
      return `${path.relative(folder, full)} ${info.size} ${info.mtimeMs}`;
    }),
  ).then((rows) => rows.sort());
}

function designMdDeps(options: { live?: () => boolean; events?: unknown[] } = {}) {
  return {
    enabled: options.live ?? (() => true),
    reader: new DesignMdReader({
      report: (event, props) => options.events?.push({ event, props }),
    }),
    appRoots: async () => ({ roots: ["."], more: 0 }),
  };
}

type DesignSystemReply = {
  status: string;
  path?: string;
  appRoot?: string;
  target?: string;
  hash?: string;
  summary?: { errors: number; warnings: number; infos: number };
  sections?: string[];
  findings?: Array<Record<string, unknown>>;
  tokens?: Array<{ path: string; kind: string; value: unknown; parts?: unknown }>;
  components?: unknown[];
  prose?: unknown;
};

test("designSystem answers for an attended workspace chat with the flag on", async (t) => {
  const workspace = await designMdWorkspace(t);
  const { invoke } = await fixture(t, {
    roots: { "workspace-1": workspace },
    designMd: designMdDeps(),
  });
  const answer = (await invoke("designCanvas:designSystem", {
    chatId: "chat-1",
  })) as DesignSystemReply;
  assert.equal(answer.status, "ok");
  assert.equal(answer.path, "DESIGN.md");
  assert.equal(answer.appRoot, ".");
  assert.equal(answer.summary?.errors, 0);
  assert.equal(answer.sections?.[0], "Overview");
  assert.ok(Array.isArray(answer.findings) && answer.findings.length <= 50);
  const nested = (await invoke("designCanvas:designSystem", {
    chatId: "chat-1",
    appRoot: "apps/web",
  })) as DesignSystemReply;
  assert.equal(nested.status, "ok");
  assert.equal(nested.appRoot, "apps/web");
  assert.equal(nested.path, "DESIGN.md", "an app without its own DESIGN.md uses the workspace's");
});

test("designSystem answers ok with hash and tokens, at most 300, with typography parts", async (t) => {
  const workspace = await designMdWorkspace(t);
  const { invoke } = await fixture(t, {
    roots: { "workspace-1": workspace },
    designMd: designMdDeps(),
  });
  const answer = (await invoke("designCanvas:designSystem", {
    chatId: "chat-1",
  })) as DesignSystemReply;
  assert.equal(answer.status, "ok");
  assert.match(answer.hash ?? "", /^[0-9a-f]{64}$/u);
  assert.ok(
    Array.isArray(answer.tokens) && answer.tokens.length > 0 && answer.tokens.length <= 300,
  );
  assert.deepEqual(
    answer.tokens.find((token) => token.path === "colors.primary"),
    { path: "colors.primary", kind: "color", value: "#1a1c1e" },
  );
  assert.deepEqual(answer.tokens.find((token) => token.path === "typography.body")?.parts, {
    fontFamily: "Inter",
    fontSize: "16px",
    fontWeight: "400",
  });
  // The packaged acceptance script reads these fields (N5).
  for (const field of ["status", "path", "summary", "sections", "findings"])
    assert.ok(field in answer, field);

  const many = Array.from(
    { length: 320 },
    (_, index) => `  c${String(index).padStart(3, "0")}: "#${index.toString(16).padStart(6, "0")}"`,
  );
  await fs.writeFile(
    path.join(workspace, "DESIGN.md"),
    `---\nname: Many\ncolors:\n${many.join("\n")}\n---\n\n## Overview\n`,
  );
  const capped = (await invoke("designCanvas:designSystem", {
    chatId: "chat-1",
  })) as DesignSystemReply;
  assert.equal(capped.tokens?.length, 300);
});

test("a missing or too-large DESIGN.md answers its status without tokens", async (t) => {
  const workspace = await designMdWorkspace(t);
  const { invoke } = await fixture(t, {
    roots: { "workspace-1": workspace },
    designMd: designMdDeps(),
  });
  await fs.writeFile(path.join(workspace, "DESIGN.md"), "x".repeat(70_000));
  const large = (await invoke("designCanvas:designSystem", {
    chatId: "chat-1",
  })) as DesignSystemReply;
  assert.deepEqual(large, { status: "too-large", appRoot: ".", path: "DESIGN.md" });
  await fs.rm(path.join(workspace, "DESIGN.md"));
  const missing = (await invoke("designCanvas:designSystem", {
    chatId: "chat-1",
  })) as DesignSystemReply;
  assert.deepEqual(missing, { status: "missing", appRoot: ".", target: "DESIGN.md" });
});

test("designSystem's ok reply has components and prose", async (t) => {
  const workspace = await designMdWorkspace(t);
  const { invoke } = await fixture(t, {
    roots: { "workspace-1": workspace },
    designMd: designMdDeps(),
  });
  const answer = (await invoke("designCanvas:designSystem", {
    chatId: "chat-1",
  })) as DesignSystemReply;
  assert.equal(answer.status, "ok");
  assert.deepEqual(answer.components, [
    {
      name: "button-primary",
      properties: [
        { name: "backgroundColor", kind: "color", value: "#1a1c1e" },
        { name: "textColor", kind: "color", value: "#ffffff" },
        { name: "rounded", kind: "dimension", value: "8px" },
        { name: "padding", kind: "dimension", value: "12px" },
      ],
    },
  ]);
  assert.deepEqual(answer.prose, {
    overview: [{ type: "p", text: "Calm and legible, with one strong accent." }],
    dosAndDonts: [{ type: "p", text: "Do keep one accent per screen." }],
  });
  // The ok reply names no draft target; there's a file already.
  assert.ok(!("target" in answer));
});

test("a missing reply names the draft target: the canvas.json override, else <appRoot>/DESIGN.md", async (t) => {
  const workspace = await designMdWorkspace(t);
  await fs.rm(path.join(workspace, "DESIGN.md"));
  const { invoke } = await fixture(t, {
    roots: { "workspace-1": workspace },
    designMd: designMdDeps(),
  });
  const web = (await invoke("designCanvas:designSystem", {
    chatId: "chat-1",
    appRoot: "apps/web",
  })) as DesignSystemReply;
  assert.deepEqual(web, { status: "missing", appRoot: "apps/web", target: "apps/web/DESIGN.md" });
  await fs.mkdir(path.join(workspace, ".aiden"));
  await fs.writeFile(
    path.join(workspace, ".aiden", "canvas.json"),
    JSON.stringify({
      version: 1,
      apps: [{ root: "apps/web", designMd: "apps/web/design/SYSTEM.md" }],
    }),
  );
  const overridden = (await invoke("designCanvas:designSystem", {
    chatId: "chat-1",
    appRoot: "apps/web",
  })) as DesignSystemReply;
  assert.deepEqual(overridden, {
    status: "missing",
    appRoot: "apps/web",
    target: "apps/web/design/SYSTEM.md",
  });
  // An unsafe override is never read from canvas.json, so the target falls back.
  await fs.writeFile(
    path.join(workspace, ".aiden", "canvas.json"),
    JSON.stringify({ version: 1, apps: [{ root: "apps/web", designMd: "../outside.md" }] }),
  );
  const fallback = (await invoke("designCanvas:designSystem", {
    chatId: "chat-1",
    appRoot: "apps/web",
  })) as DesignSystemReply;
  assert.deepEqual(fallback, {
    status: "missing",
    appRoot: "apps/web",
    target: "apps/web/DESIGN.md",
  });
});

test("designSystem's acceptance fields are unchanged, and flag off answers unavailable with no components or prose", async (t) => {
  const workspace = await designMdWorkspace(t);
  let live = true;
  const { invoke } = await fixture(t, {
    roots: { "workspace-1": workspace },
    designMd: designMdDeps({ live: () => live }),
  });
  const answer = (await invoke("designCanvas:designSystem", {
    chatId: "chat-1",
  })) as DesignSystemReply;
  // The packaged acceptance script reads these fields with these shapes (N5).
  assert.equal(answer.status, "ok");
  assert.equal(answer.path, "DESIGN.md");
  assert.deepEqual(Object.keys(answer.summary ?? {}).sort(), ["errors", "infos", "warnings"]);
  assert.ok(
    Array.isArray(answer.sections) &&
      answer.sections.every((section: unknown) => typeof section === "string"),
  );
  assert.ok(
    answer.findings?.every(
      (finding: Record<string, unknown>) =>
        typeof finding.severity === "string" && typeof finding.message === "string",
    ),
  );
  live = false;
  assert.deepEqual(await invoke("designCanvas:designSystem", { chatId: "chat-1" }), {
    error: "unavailable",
  });
});

test("designSystem refuses with the flag off, for an unknown, Bot, owner or folderless chat, and for an unsafe appRoot", async (t) => {
  const workspace = await designMdWorkspace(t);
  let live = false;
  const { invoke } = await fixture(t, {
    chats: {
      "chat-1": { id: "chat-1", workspaceId: "workspace-1", designMode: true },
      bot: { id: "bot", workspaceId: "workspace-1", designMode: true, botId: "bot-1" },
      owned: {
        id: "owned",
        workspaceId: "workspace-1",
        owner: { kind: "routine" } as unknown as DesignCanvasChat["owner"],
      },
      folderless: { id: "folderless", workspaceId: "workspace-2", designMode: true },
    },
    roots: { "workspace-1": workspace, "workspace-2": null },
    designMd: designMdDeps({ live: () => live }),
  });
  const unavailable = { error: "unavailable" };
  assert.deepEqual(
    await invoke("designCanvas:designSystem", { chatId: "chat-1" }),
    unavailable,
    "the live flag is off",
  );
  live = true;
  for (const chatId of ["missing", "bot", "owned", "folderless"]) {
    assert.deepEqual(await invoke("designCanvas:designSystem", { chatId }), unavailable, chatId);
  }
  for (const appRoot of ["../outside", "/etc", "apps/missing", "DESIGN.md", 'a"b', 7]) {
    assert.deepEqual(
      await invoke("designCanvas:designSystem", { chatId: "chat-1", appRoot }),
      unavailable,
      String(appRoot),
    );
  }
  for (const request of [null, "chat-1", [], { chatId: 3 }]) {
    await assert.rejects(
      Promise.resolve().then(() => invoke("designCanvas:designSystem", request)),
      /Invalid|chat/iu,
    );
  }
});

test("designSystem works with design mode off, writes nothing, and sends no analytics event", async (t) => {
  const workspace = await designMdWorkspace(t);
  const events: unknown[] = [];
  const { invoke } = await fixture(t, {
    chats: { "chat-1": { id: "chat-1", workspaceId: "workspace-1" } },
    roots: { "workspace-1": workspace },
    designMd: designMdDeps({ events }),
  });
  const before = await listing(workspace);
  const answer = (await invoke("designCanvas:designSystem", {
    chatId: "chat-1",
  })) as DesignSystemReply;
  assert.equal(answer.status, "ok");
  assert.deepEqual(await listing(workspace), before);
  assert.deepEqual(events, []);
});

// ---- designCanvas:appFrameMount (design mode v2 Phase 3a, D2, D16) ----

const MOUNT_TOKEN = "abcdefghijklmnop";
const appPage: DesignCanvas = {
  ...emptyDesignCanvas(),
  frames: [
    ...note.frames,
    {
      id: "app-1",
      kind: "app",
      title: "Pricing",
      appRoot: "web",
      route: "/pricing",
      viewport: { width: 1280, height: 800 },
      scale: 0.5,
      x: 0,
      y: 0,
      w: 640,
      h: 436,
      pageId: "page-1",
      createdBy: "aiden",
    },
  ],
};

function appStatus(
  workspaceId: string,
  appRoot: string,
  phase: DesignAppStatus["phase"],
  origin?: string,
): DesignAppStatus {
  return {
    workspaceId,
    appRoot,
    source: "started",
    frameworkLabel: "Vite",
    phase,
    since: 0,
    revision: 1,
    ...(origin ? { origin, port: Number(new URL(origin).port) } : {}),
  };
}

async function mountFixture(
  t: TestContext,
  options: {
    live?: boolean;
    apps?: DesignAppStatus[];
    owners?: Record<string, { workspaceId: string; appRoot: string }>;
    cap?: number;
    saveFile?: (options: DesignCanvasSaveOptions) => string | null;
    page?: DesignCanvas;
    chats?: Record<string, DesignCanvasChat>;
    /** Runs while main awaits the app snapshot. */
    onSnapshot?: () => void;
    /** Main's wait for a pending service-worker clear of an origin (S76). */
    clearSettled?: (origin: string) => Promise<void>;
  } = {},
) {
  const registry = new AppFrameRegistry({
    mainContents: () => ({}),
    liveIds: () => new Set<number>(),
    cap: options.cap,
  });
  const snapshots: string[] = [];
  const appRenders: DesignAppRenderRequest[] = [];
  const result = await fixture(t, {
    ...(options.saveFile ? { saveFile: options.saveFile } : {}),
    ...(options.chats ? { chats: options.chats } : {}),
    appFrames: {
      renderApp: async (request) => {
        appRenders.push(request);
        return new TextEncoder().encode(`${request.format}:${request.url}`);
      },
      enabled: () => options.live ?? true,
      registry: () => registry,
      ...(options.clearSettled ? { clearSettled: options.clearSettled } : {}),
      apps: {
        snapshot: async (workspaceId): Promise<DesignAppsSnapshot> => {
          snapshots.push(workspaceId);
          options.onSnapshot?.();
          return {
            workspaceId,
            target: "single",
            apps: (options.apps ?? []).filter((app) => app.workspaceId === workspaceId),
            candidates: [],
            chosen: [],
          };
        },
        appForOrigin: (origin) => options.owners?.[origin],
      },
    },
  });
  await result.invoke("designCanvas:save", "chat-1", options.page ?? appPage, 0);
  return { ...result, registry, snapshots, appRenders };
}

const RUNNING = "http://127.0.0.1:5173";

test("appFrameMount with live apps off answers live-off and records nothing", async (t) => {
  const { invoke, snapshots } = await mountFixture(t, {
    live: false,
    apps: [appStatus("workspace-1", "web", "running", RUNNING)],
  });
  assert.deepEqual(
    await invoke("designCanvas:appFrameMount", "chat-1", {
      frameId: "app-1",
      mountToken: MOUNT_TOKEN,
    }),
    { error: "live-off" },
  );
  assert.deepEqual(snapshots, []);
});

test("appFrameMount for a frame that isn't an app frame, or a bad token, is unavailable", async (t) => {
  const { invoke } = await mountFixture(t, {
    apps: [appStatus("workspace-1", "web", "running", RUNNING)],
  });
  assert.deepEqual(
    await invoke("designCanvas:appFrameMount", "chat-1", { frameId: "n", mountToken: MOUNT_TOKEN }),
    { error: "unavailable" },
  );
  assert.deepEqual(
    await invoke("designCanvas:appFrameMount", "chat-1", {
      frameId: "gone",
      mountToken: MOUNT_TOKEN,
    }),
    { error: "unavailable" },
  );
  assert.deepEqual(
    await invoke("designCanvas:appFrameMount", "chat-1", { frameId: "app-1", mountToken: "short" }),
    { error: "unavailable" },
  );
  assert.deepEqual(await invoke("designCanvas:appFrameMount", "chat-1", null), {
    error: "unavailable",
  });
});

test("appFrameMount needs the frame's app root running in the chat's own workspace", async (t) => {
  const stopped = await mountFixture(t, { apps: [appStatus("workspace-1", "web", "starting")] });
  assert.deepEqual(
    await stopped.invoke("designCanvas:appFrameMount", "chat-1", {
      frameId: "app-1",
      mountToken: MOUNT_TOKEN,
    }),
    { error: "app-not-running" },
  );

  const elsewhere = await mountFixture(t, {
    apps: [
      appStatus("workspace-2", "web", "running", RUNNING),
      appStatus("workspace-1", "site", "running", "http://127.0.0.1:5174"),
    ],
    owners: { [RUNNING]: { workspaceId: "workspace-2", appRoot: "web" } },
  });
  assert.deepEqual(
    await elsewhere.invoke("designCanvas:appFrameMount", "chat-1", {
      frameId: "app-1",
      mountToken: MOUNT_TOKEN,
    }),
    { error: "app-not-running" },
  );
  assert.deepEqual(elsewhere.snapshots, ["workspace-1"]);
});

test("appFrameMount waits for a pending service-worker clear of the app's origin before the frame may load", async (t) => {
  let release!: () => void;
  const clearing = new Promise<void>((resolve) => (release = resolve));
  const asked: string[] = [];
  let waited!: () => void;
  const waiting = new Promise<void>((resolve) => (waited = resolve));
  const { invoke, registry } = await mountFixture(t, {
    apps: [appStatus("workspace-1", "web", "running", RUNNING)],
    owners: { [RUNNING]: { workspaceId: "workspace-1", appRoot: "web" } },
    clearSettled: (origin) => {
      asked.push(origin);
      waited();
      return clearing;
    },
  });
  let reply: unknown;
  const mounting = invoke("designCanvas:appFrameMount", "chat-1", {
    frameId: "app-1",
    mountToken: MOUNT_TOKEN,
  }).then((value) => (reply = value));
  await Promise.race([waiting, mounting]);
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(asked, [RUNNING]);
  assert.equal(
    reply,
    undefined,
    "the renderer gets no origin while the clear runs, so the iframe doesn't load",
  );
  const navigation = {
    frame: { frameTreeNodeId: 7, name: `aiden-app:app-1:${MOUNT_TOKEN}`, url: "about:blank" },
    targetUrl: `${RUNNING}/pricing`,
    isDirectChild: true,
    initiator: "main-frame" as const,
    designFrame: false,
  };
  assert.equal(registry.admit(navigation), "refused", "and no placement is waiting to admit it");
  release();
  await mounting;
  assert.deepEqual(reply, { origin: RUNNING });
  assert.equal(registry.admit(navigation), "app");
});

test("appFrameMount refuses a running entry whose origin main can't tie to that app (a lost holder)", async (t) => {
  const { invoke } = await mountFixture(t, {
    apps: [appStatus("workspace-1", "web", "running", RUNNING)],
    owners: {},
  });
  assert.deepEqual(
    await invoke("designCanvas:appFrameMount", "chat-1", {
      frameId: "app-1",
      mountToken: MOUNT_TOKEN,
    }),
    { error: "app-not-running" },
  );
});

test("appFrameMount answers the app's origin and leaves a record the registry admits once, ignoring any url in the payload", async (t) => {
  const { invoke, registry } = await mountFixture(t, {
    apps: [appStatus("workspace-1", "web", "running", RUNNING)],
    owners: { [RUNNING]: { workspaceId: "workspace-1", appRoot: "web" } },
  });
  const reply = await invoke("designCanvas:appFrameMount", "chat-1", {
    frameId: "app-1",
    mountToken: MOUNT_TOKEN,
    url: "http://127.0.0.1:9999/",
    origin: "http://127.0.0.1:9999",
  });
  assert.deepEqual(reply, { origin: RUNNING });
  const navigation = (targetUrl: string) => ({
    frame: { frameTreeNodeId: 7, name: `aiden-app:app-1:${MOUNT_TOKEN}`, url: "about:blank" },
    targetUrl,
    isDirectChild: true,
    initiator: "main-frame" as const,
    designFrame: false,
  });
  assert.equal(
    registry.admit(navigation("http://127.0.0.1:9999/")),
    "refused",
    "the payload's origin is never the expected one",
  );
  await invoke("designCanvas:appFrameMount", "chat-1", {
    frameId: "app-1",
    mountToken: MOUNT_TOKEN,
  });
  assert.equal(registry.admit(navigation(`${RUNNING}/pricing`)), "app");
});

test("appFrameMount needs design mode on, before and after it looks for the app", async (t) => {
  const admitted = (registry: AppFrameRegistry) =>
    registry.admit({
      frame: { frameTreeNodeId: 7, name: `aiden-app:app-1:${MOUNT_TOKEN}`, url: "about:blank" },
      targetUrl: `${RUNNING}/pricing`,
      isDirectChild: true,
      initiator: "main-frame",
      designFrame: false,
    });
  const apps = [appStatus("workspace-1", "web", "running", RUNNING)];
  const off = await mountFixture(t, {
    apps,
    owners: WEB_OWNER,
    chats: { "chat-1": { id: "chat-1", workspaceId: "workspace-1" } },
  });
  assert.deepEqual(
    await off.invoke("designCanvas:appFrameMount", "chat-1", {
      frameId: "app-1",
      mountToken: MOUNT_TOKEN,
    }),
    { error: "unavailable" },
  );
  assert.equal(admitted(off.registry), "refused", "no placement was recorded");

  const chats: Record<string, DesignCanvasChat> = {
    "chat-1": { id: "chat-1", workspaceId: "workspace-1", designMode: true },
  };
  const turnedOff = await mountFixture(t, {
    apps,
    owners: WEB_OWNER,
    chats,
    onSnapshot: () => {
      chats["chat-1"] = { id: "chat-1", workspaceId: "workspace-1" };
    },
  });
  assert.deepEqual(
    await turnedOff.invoke("designCanvas:appFrameMount", "chat-1", {
      frameId: "app-1",
      mountToken: MOUNT_TOKEN,
    }),
    { error: "unavailable" },
  );
  assert.equal(
    admitted(turnedOff.registry),
    "refused",
    "turned off while main looked: no placement",
  );

  const moved = await mountFixture(t, {
    apps,
    owners: WEB_OWNER,
    chats,
    onSnapshot: () => {
      chats["chat-1"] = { id: "chat-1", workspaceId: "workspace-2", designMode: true };
    },
  });
  chats["chat-1"] = { id: "chat-1", workspaceId: "workspace-1", designMode: true };
  assert.deepEqual(
    await moved.invoke("designCanvas:appFrameMount", "chat-1", {
      frameId: "app-1",
      mountToken: MOUNT_TOKEN,
    }),
    { error: "unavailable" },
  );
  assert.equal(
    admitted(moved.registry),
    "refused",
    "the chat moved to another workspace while main looked",
  );
});

test("appFrameMount with a full registry answers too-many-frames", async (t) => {
  const { invoke, registry } = await mountFixture(t, {
    apps: [appStatus("workspace-1", "web", "running", RUNNING)],
    owners: { [RUNNING]: { workspaceId: "workspace-1", appRoot: "web" } },
    cap: 0,
  });
  assert.equal(
    registry.expectPlacement({ frameId: "x", mountToken: MOUNT_TOKEN, expectedOrigin: RUNNING }),
    "too-many-frames",
  );
  assert.deepEqual(
    await invoke("designCanvas:appFrameMount", "chat-1", {
      frameId: "app-1",
      mountToken: MOUNT_TOKEN,
    }),
    { error: "too-many-frames" },
  );
});

// ---- Export of live app frames (design mode v2 Phase 3a, D18, S73) ----------

const WEB_OWNER = { [RUNNING]: { workspaceId: "workspace-1", appRoot: "web" } };

test("an app frame's PNG is drawn from its running app at its viewport and scheme, then written where the person chose", async (t) => {
  const darkPage: DesignCanvas = {
    ...appPage,
    frames: appPage.frames.map((frame) =>
      frame.id === "app-1" ? { ...frame, colorScheme: "dark" as const } : frame,
    ),
  };
  let target = "";
  const s = await mountFixture(t, {
    apps: [appStatus("workspace-1", "web", "running", RUNNING)],
    owners: WEB_OWNER,
    saveFile: () => target,
    page: darkPage,
  });
  target = path.join(s.root, "pricing.png");
  assert.deepEqual(await s.invoke("designCanvas:export", "chat-1", "app-1", "png"), {
    saved: true,
  });
  assert.deepEqual(s.appRenders, [
    {
      url: `${RUNNING}/pricing`,
      origin: RUNNING,
      width: 1280,
      height: 800,
      format: "png",
      colorScheme: "dark",
    },
  ]);
  assert.equal(
    await fs.readFile(path.join(s.root, "pricing.png"), "utf8"),
    `png:${RUNNING}/pricing`,
  );
  assert.deepEqual(s.renders, [], "file and artifact rendering isn't used");
  assert.equal(s.saveDialogs.length, 1);
  target = path.join(s.root, "pricing.pdf");
  assert.deepEqual(await s.invoke("designCanvas:export", "chat-1", "app-1", "pdf"), {
    saved: true,
  });
  assert.equal(s.appRenders[1]?.format, "pdf");
  assert.equal(await fs.readFile(target, "utf8"), `pdf:${RUNNING}/pricing`);
});

test("an app frame whose app isn't running here answers app-not-running before any Save dialog", async (t) => {
  const elsewhere = await mountFixture(t, {
    apps: [appStatus("workspace-2", "web", "running", RUNNING)],
    owners: { [RUNNING]: { workspaceId: "workspace-2", appRoot: "web" } },
    saveFile: () => "/never",
  });
  assert.deepEqual(await elsewhere.invoke("designCanvas:export", "chat-1", "app-1", "png"), {
    error: "app-not-running",
  });
  const stopped = await mountFixture(t, {
    apps: [appStatus("workspace-1", "web", "starting")],
    saveFile: () => "/never",
  });
  assert.deepEqual(await stopped.invoke("designCanvas:export", "chat-1", "app-1", "pdf"), {
    error: "app-not-running",
  });
  const lost = await mountFixture(t, {
    apps: [appStatus("workspace-1", "web", "running", RUNNING)],
    owners: {},
    saveFile: () => "/never",
  });
  assert.deepEqual(await lost.invoke("designCanvas:export", "chat-1", "app-1", "png"), {
    error: "app-not-running",
  });
  for (const s of [elsewhere, stopped, lost]) {
    assert.deepEqual(s.saveDialogs, [], "saveFile was never called");
    assert.deepEqual(s.appRenders, []);
  }
});

test("an app that stops while the Save dialog is open is never drawn", async (t) => {
  const apps = [appStatus("workspace-1", "web", "running", RUNNING)];
  const s = await mountFixture(t, {
    apps,
    owners: WEB_OWNER,
    saveFile: () => {
      // The person takes a while to choose; meanwhile the app stops.
      apps.length = 0;
      return path.join(s.root, "pricing.png");
    },
  });
  assert.deepEqual(await s.invoke("designCanvas:export", "chat-1", "app-1", "png"), {
    error: "app-not-running",
  });
  assert.deepEqual(s.appRenders, []);
  await assert.rejects(fs.access(path.join(s.root, "pricing.png")), "nothing was written");
});

test("with live apps off an app frame answers live-off, and its source is unavailable either way", async (t) => {
  const off = await mountFixture(t, {
    live: false,
    apps: [appStatus("workspace-1", "web", "running", RUNNING)],
    owners: WEB_OWNER,
    saveFile: () => "/never",
  });
  assert.deepEqual(await off.invoke("designCanvas:export", "chat-1", "app-1", "png"), {
    error: "live-off",
  });
  assert.deepEqual(off.saveDialogs, []);
  const on = await mountFixture(t, {
    apps: [appStatus("workspace-1", "web", "running", RUNNING)],
    owners: WEB_OWNER,
    saveFile: () => "/never",
  });
  assert.deepEqual(await on.invoke("designCanvas:export", "chat-1", "app-1", "source"), {
    error: "unavailable",
  });
  assert.deepEqual(await on.invoke("designCanvas:source", "chat-1", "app-1"), {
    error: "unavailable",
  });
  assert.deepEqual(on.saveDialogs, []);
});

// ── 3b (S87): Add ▸ Page from app… ──

async function pickerFixture(
  t: TestContext,
  options: {
    live?: boolean;
    target?: DesignAppsSnapshot["target"];
    candidates?: DesignAppsSnapshot["candidates"];
    apps?: DesignAppsSnapshot["apps"];
    chats?: Record<string, DesignCanvasChat>;
    /** Runs while main reads the apps snapshot, as a person acting meanwhile; the read waits for its promise. */
    onSnapshot?: () => void | Promise<void>;
    /** Leaves route discovery out, as a build without it. */
    noRoutes?: boolean;
    extraDeps?: Partial<Parameters<typeof registerDesignCanvasHandlers>[0]>;
  } = {},
) {
  const reported: number[] = [];
  const routeCalls: Array<string | undefined> = [];
  const result = await fixture(t, {
    ...(options.chats ? { chats: options.chats } : {}),
    ...(options.extraDeps ? { extraDeps: options.extraDeps } : {}),
    appFrames: {
      enabled: () => options.live ?? true,
      registry: () => null,
      apps: {
        snapshot: async (workspaceId) => {
          await options.onSnapshot?.();
          return {
            workspaceId,
            target: options.target ?? "single",
            apps: options.apps ?? [],
            candidates: options.candidates ?? [
              { appRoot: ".", framework: "next", frameworkLabel: "Next.js" },
            ],
            chosen: [],
          };
        },
        appForOrigin: () => undefined,
        ...(options.noRoutes
          ? {}
          : {
              routes: async (_workspaceId: string, appRoot?: string) => {
                routeCalls.push(appRoot);
                return {
                  appRoot: appRoot ?? ".",
                  framework: "next",
                  source: "discovered",
                  truncated: false,
                  routes: [
                    { route: "/", source: "discovered" },
                    { route: "/pricing", source: "discovered" },
                  ],
                } as const;
              },
            }),
      },
      onAppFrameAdded: (width) => reported.push(width),
    },
  });
  return { ...result, reported, routeCalls };
}

const appFramesIn = (doc: DesignCanvas) => doc.frames.filter((frame) => frame.kind === "app");

test("3b: with live frames off, both picker channels answer unavailable", async (t) => {
  const { invoke } = await pickerFixture(t, { live: false });
  assert.deepEqual(await invoke("designCanvas:appRoutes", "chat-1", {}), { error: "unavailable" });
  assert.deepEqual(
    await invoke("designCanvas:placeAppRoute", "chat-1", { appRoot: ".", route: "/" }),
    { error: "unavailable" },
  );
});

test("3b: appRoutes lists the app's routes; a Bot chat gets nothing; an attached-only app is listed", async (t) => {
  const { invoke } = await pickerFixture(t, {
    chats: {
      "chat-1": { id: "chat-1", workspaceId: "workspace-1", designMode: true },
      "bot-chat": { id: "bot-chat", workspaceId: "workspace-1", designMode: true, botId: "bot-1" },
    },
  });
  const listed = (await invoke("designCanvas:appRoutes", "chat-1", {})) as {
    apps: unknown;
    appRoot: string;
    list: { framework?: string; routes: { route: string }[] };
  };
  assert.deepEqual(listed.apps, [{ appRoot: ".", label: "Next.js" }]);
  assert.equal(listed.list.framework, "next");
  assert.deepEqual(
    listed.list.routes.map((entry) => entry.route),
    ["/", "/pricing"],
  );
  await assert.rejects(invoke("designCanvas:appRoutes", "bot-chat", {}), /not available/u);

  const attached = await pickerFixture(t, {
    target: "none",
    candidates: [],
    apps: [
      {
        workspaceId: "workspace-1",
        appRoot: "web",
        source: "attached",
        frameworkLabel: "App",
        phase: "running",
        since: 0,
        revision: 1,
      },
    ],
  });
  const answer = (await attached.invoke("designCanvas:appRoutes", "chat-1", {})) as {
    appRoot: string;
  };
  assert.equal(answer.appRoot, "web");
  assert.deepEqual(attached.routeCalls, ["web"]);
});

test("3b: placeAppRoute puts the person's frame centred on the page on screen, as their undo step, and focuses it", async (t) => {
  const { invoke, store, views, broadcasts, focusSent, reported } = await pickerFixture(t);
  await store.update("chat-1", (doc) => ({
    ...doc,
    pages: [...doc.pages, { id: "page-2", name: "Two" }],
  }));
  await views.report(
    "chat-1",
    "workspace-1",
    { pageId: "page-1", viewport: { x: 0, y: 0, zoom: 1 } },
    0,
  );
  const placed = (await invoke("designCanvas:placeAppRoute", "chat-1", {
    appRoot: ".",
    route: "/pricing",
    pageId: "page-2",
    viewSize: { w: 3000, h: 2000 },
  })) as {
    placed: string;
    pageId: string;
  };
  assert.equal(placed.pageId, "page-2");
  const doc = (await invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  const frame = appFramesIn(doc)[0]!;
  assert.deepEqual(
    [frame.id, frame.pageId, frame.createdBy, frame.route, frame.appRoot],
    [placed.placed, "page-2", "person", "/pricing", "."],
  );
  assert.deepEqual(
    [frame.x + frame.w / 2, frame.y + frame.h / 2],
    [1500, 1000],
    "centred in the reported view",
  );
  assert.match(broadcasts[broadcasts.length - 1]?.step ?? "", /^add-app-route:/u);
  assert.deepEqual((focusSent[focusSent.length - 1]?.request as { frameIds: string[] }).frameIds, [
    placed.placed,
  ]);
  assert.equal(
    (focusSent[focusSent.length - 1]?.request as { own?: boolean }).own,
    true,
    "the person's own Add, which the canvas doesn't hold back",
  );
  assert.deepEqual(reported, [1280]);

  const again = (await invoke("designCanvas:placeAppRoute", "chat-1", {
    appRoot: ".",
    route: "/pricing",
    pageId: "page-2",
  })) as { already: string };
  assert.equal(again.already, placed.placed);
  assert.equal(focusSent.length, 2, "an already-there frame is focused too");
  assert.deepEqual(reported, [1280], "already isn't reported");

  // The Add showed page-2; the person goes back to page-1.
  const seen = (focusSent[focusSent.length - 1]?.request as { focusId: number }).focusId;
  await views.report(
    "chat-1",
    "workspace-1",
    { pageId: "page-1", viewport: { x: 0, y: 0, zoom: 1 } },
    seen,
  );
  const fallback = (await invoke("designCanvas:placeAppRoute", "chat-1", {
    appRoot: ".",
    route: "/",
    pageId: "no-such-page",
    viewSize: { w: -5, h: "tall" },
  })) as { pageId: string };
  assert.equal(
    fallback.pageId,
    "page-1",
    "an unknown page falls back to the chat's view page; a bad size is ignored",
  );
});

test("3b: placeAppRoute refuses a bad route or root, and a full page writes nothing", async (t) => {
  const { invoke, store, reported } = await pickerFixture(t);
  assert.deepEqual(
    await invoke("designCanvas:placeAppRoute", "chat-1", { appRoot: ".", route: "https://evil" }),
    { error: "bad-route" },
  );
  assert.deepEqual(
    await invoke("designCanvas:placeAppRoute", "chat-1", { appRoot: ".", route: "/blog/[slug]" }),
    { error: "bad-route" },
  );
  assert.deepEqual(
    await invoke("designCanvas:placeAppRoute", "chat-1", { appRoot: "../x", route: "/" }),
    { error: "unknown-root" },
  );
  assert.deepEqual(
    await invoke("designCanvas:placeAppRoute", "chat-1", { appRoot: "other", route: "/" }),
    { error: "unknown-root" },
  );

  await store.update("chat-1", (doc) => ({
    ...doc,
    frames: Array.from({ length: DESIGN_CANVAS_LIMITS.framesPerPage }, (_, index) => ({
      id: `n${index}`,
      kind: "note" as const,
      title: "n",
      text: "n",
      x: index * 10,
      y: 0,
      w: 10,
      h: 10,
      pageId: "page-1",
      createdBy: "person" as const,
    })),
  }));
  const before = ((await invoke("designCanvas:get", "chat-1")) as DesignCanvas).revision;
  assert.deepEqual(
    await invoke("designCanvas:placeAppRoute", "chat-1", {
      appRoot: ".",
      route: "/",
      pageId: "page-1",
    }),
    { error: "full" },
  );
  assert.equal(((await invoke("designCanvas:get", "chat-1")) as DesignCanvas).revision, before);
  assert.deepEqual(reported, []);
});

test("3b: the person can place a route they removed, which forgets the removal", async (t) => {
  const { invoke } = await pickerFixture(t);
  await invoke("designCanvas:placeAppRoute", "chat-1", { appRoot: ".", route: "/pricing" });
  const placed = (await invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  await invoke("designCanvas:save", "chat-1", { ...placed, frames: [] }, placed.revision);
  assert.deepEqual(
    ((await invoke("designCanvas:get", "chat-1")) as DesignCanvas).removedAppRoutes,
    [appRouteKey(".", "/pricing")],
  );
  assert.ok(
    "placed" in
      ((await invoke("designCanvas:placeAppRoute", "chat-1", {
        appRoot: ".",
        route: "/pricing",
      })) as object),
  );
  assert.equal(
    ((await invoke("designCanvas:get", "chat-1")) as DesignCanvas).removedAppRoutes,
    undefined,
  );
});

test("3b: a chat that leaves design mode or moves while main reads its apps gets unavailable, and nothing is placed or listed", async (t) => {
  for (const change of [
    (chat: DesignCanvasChat): DesignCanvasChat => {
      const { designMode: _left, ...rest } = chat;
      return rest;
    },
    (chat: DesignCanvasChat): DesignCanvasChat => ({ ...chat, workspaceId: "workspace-2" }),
  ]) {
    const chats: Record<string, DesignCanvasChat> = {
      "chat-1": { id: "chat-1", workspaceId: "workspace-1", designMode: true },
    };
    const original = chats["chat-1"]!;
    let act = true;
    const { invoke, store, broadcasts, focusSent, reported, routeCalls } = await pickerFixture(t, {
      chats,
      onSnapshot: () => {
        if (act) chats["chat-1"] = change(original);
      },
    });
    assert.deepEqual(await invoke("designCanvas:appRoutes", "chat-1", {}), {
      error: "unavailable",
    });
    assert.deepEqual(routeCalls, [], "no routes were walked for a chat that left");
    chats["chat-1"] = original;
    assert.deepEqual(
      await invoke("designCanvas:placeAppRoute", "chat-1", { appRoot: ".", route: "/pricing" }),
      { error: "unavailable" },
    );
    act = false;
    chats["chat-1"] = original;
    const doc = (await store.get("chat-1", { workspaceId: "workspace-1" })).doc;
    assert.deepEqual(appFramesIn(doc), [], "nothing was written to the canvas it left");
    assert.deepEqual([broadcasts.length, focusSent.length, reported.length], [0, 0, 0]);
  }
});

test("3b: a chat that leaves or moves while main shows the placed frame's page keeps no view there and gets no focus", async (t) => {
  for (const change of [
    (chat: DesignCanvasChat): DesignCanvasChat => {
      const { designMode: _left, ...rest } = chat;
      return rest;
    },
    (chat: DesignCanvasChat): DesignCanvasChat => ({ ...chat, workspaceId: "workspace-2" }),
  ]) {
    const chats: Record<string, DesignCanvasChat> = {
      "chat-1": { id: "chat-1", workspaceId: "workspace-1", designMode: true },
    };
    const original = chats["chat-1"]!;
    const { invoke, views, broadcasts, focusSent } = await pickerFixture(t, { chats });
    // The views' own load is the await inside showing the page: once the frame is saved, the chat changes during it.
    const internals = views as unknown as { workspace(id: string): Promise<unknown> };
    const load = internals.workspace.bind(views);
    internals.workspace = async (id) => {
      if (broadcasts.length > 0) chats["chat-1"] = change(original);
      return load(id);
    };
    const answer = await invoke("designCanvas:placeAppRoute", "chat-1", {
      appRoot: ".",
      route: "/pricing",
    });
    assert.ok("placed" in (answer as object), "the frame was saved before the chat changed");
    internals.workspace = load;
    assert.equal(
      await views.get("chat-1", "workspace-1"),
      undefined,
      "no view was kept for the workspace the chat left",
    );
    assert.deepEqual(focusSent, [], "no focus reached the chat");
  }
});

test("3b: placeAppRoute in a workspace whose apps are unavailable answers unavailable", async (t) => {
  const { invoke } = await pickerFixture(t, { target: "unavailable" });
  assert.deepEqual(
    await invoke("designCanvas:placeAppRoute", "chat-1", { appRoot: ".", route: "/pricing" }),
    { error: "unavailable" },
  );
});

// ── 3c (S93): Add view at width ──

const seededApp = (overrides: Partial<DesignFrame> = {}): DesignFrame => ({
  id: "app-1",
  kind: "app",
  title: "/pricing",
  pageId: "page-1",
  x: 100,
  y: 200,
  w: 640,
  h: 436,
  createdBy: "aiden",
  appRoot: ".",
  route: "/pricing",
  viewport: { width: 1280, height: 800 },
  scale: 0.5,
  ...overrides,
});

async function seedFrames(
  store: {
    update: (chatId: string, change: (doc: DesignCanvas) => DesignCanvas) => Promise<unknown>;
  },
  ...frames: DesignFrame[]
) {
  await store.update("chat-1", (doc) => ({ ...doc, frames: [...doc.frames, ...frames] }));
}

test("3c: addAppView places the same route at the device width beside its set, as the person's undo step", async (t) => {
  const { invoke, store, broadcasts, focusSent, reported } = await pickerFixture(t);
  await seedFrames(store, seededApp());
  const answer = (await invoke("designCanvas:addAppView", "chat-1", {
    frameId: "app-1",
    device: "phone",
  })) as { placed: string; pageId: string };
  assert.equal(answer.pageId, "page-1");
  const doc = (await invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  const view = doc.frames.find((frame) => frame.id === answer.placed)!;
  assert.deepEqual(
    {
      viewport: view.viewport,
      scale: view.scale,
      label: view.label,
      variantOf: view.variantOf,
      createdBy: view.createdBy,
      route: view.route,
      appRoot: view.appRoot,
    },
    {
      viewport: { width: 390, height: 844 },
      scale: 0.5,
      label: "iPhone",
      variantOf: "app-1",
      createdBy: "person",
      route: "/pricing",
      appRoot: ".",
    },
  );
  assert.ok(view.x >= 100 + 640, "right of the original");
  assert.equal(view.y, 200, "top-aligned with it");
  const group = doc.frames.find((frame) => frame.id === view.groupId);
  assert.equal(group?.kind, "group", "a group is made around both");
  assert.equal(doc.frames.find((frame) => frame.id === "app-1")?.groupId, group?.id);
  assert.equal(broadcasts[broadcasts.length - 1]?.step, `add-app-view:${doc.revision}`);
  const focus = focusSent[focusSent.length - 1]?.request as {
    frameIds: string[];
    own?: boolean;
    pageId: string;
  };
  assert.deepEqual([focus.frameIds, focus.own, focus.pageId], [[answer.placed], true, "page-1"]);
  assert.deepEqual(reported, [390], "reported once, after the commit");

  // The same width again gives a second frame, further right.
  const twice = (await invoke("designCanvas:addAppView", "chat-1", {
    frameId: "app-1",
    device: "phone",
  })) as { placed: string };
  const after = (await invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  const second = after.frames.find((frame) => frame.id === twice.placed)!;
  assert.ok(second.x >= view.x + view.w, "beside the set's right edge");
  assert.deepEqual(reported, [390, 390]);
});

test("3c: addAppView works without route discovery", async (t) => {
  const { invoke, store } = await pickerFixture(t, { noRoutes: true });
  await seedFrames(store, seededApp());
  assert.ok(
    "placed" in
      ((await invoke("designCanvas:addAppView", "chat-1", {
        frameId: "app-1",
        device: "tablet",
      })) as object),
  );
});

test("3c: a custom view takes two whole numbers in range and refuses others", async (t) => {
  const { invoke, store, reported } = await pickerFixture(t);
  await seedFrames(store, seededApp());
  for (const bad of [
    { frameId: "app-1" },
    { frameId: "app-1", width: 500 },
    { frameId: "app-1", width: 150, height: 900 },
    { frameId: "app-1", width: 500.5, height: 900 },
    { frameId: "app-1", width: "500", height: 900 },
    { frameId: "app-1", device: "watch" },
    { frameId: "app-1", device: "phone", width: 500, height: 900 },
    "app-1",
  ]) {
    assert.deepEqual(
      await invoke("designCanvas:addAppView", "chat-1", bad),
      { error: "bad-size" },
      JSON.stringify(bad),
    );
  }
  assert.deepEqual(reported, []);
  const answer = (await invoke("designCanvas:addAppView", "chat-1", {
    frameId: "app-1",
    width: 500,
    height: 900,
  })) as { placed: string };
  const view = ((await invoke("designCanvas:get", "chat-1")) as DesignCanvas).frames.find(
    (frame) => frame.id === answer.placed,
  )!;
  assert.deepEqual([view.viewport, view.label], [{ width: 500, height: 900 }, "500 px"]);
});

test("3c: a view of a variant joins the root's set and group", async (t) => {
  const { invoke, store } = await pickerFixture(t);
  const group: DesignFrame = {
    id: "g",
    kind: "group",
    title: "/pricing",
    pageId: "page-1",
    x: 60,
    y: 160,
    w: 1200,
    h: 520,
    createdBy: "aiden",
  };
  await seedFrames(
    store,
    group,
    seededApp({ groupId: "g" }),
    seededApp({
      id: "app-2",
      x: 780,
      w: 195,
      h: 458,
      viewport: { width: 390, height: 844 },
      variantOf: "app-1",
      groupId: "g",
    }),
  );
  const answer = (await invoke("designCanvas:addAppView", "chat-1", {
    frameId: "app-2",
    device: "desktop",
  })) as { placed: string };
  const doc = (await invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  const view = doc.frames.find((frame) => frame.id === answer.placed)!;
  assert.deepEqual([view.variantOf, view.groupId, view.y], ["app-1", "g", 200]);
  assert.ok(view.x >= 780 + 195, "right of the whole set");
  const box = doc.frames.find((frame) => frame.id === "g")!;
  assert.ok(box.x + box.w >= view.x + view.w, "the group grew to hold it");
  assert.equal(doc.frames.filter((frame) => frame.kind === "group").length, 1, "no second group");
});

test("3c: a view of a page variant shows that variant's own page, in the root's set", async (t) => {
  const { invoke, store } = await pickerFixture(t);
  await seedFrames(
    store,
    seededApp(),
    seededApp({
      id: "app-2",
      x: 780,
      route: "/pricing-v2",
      title: "/pricing-v2",
      label: "v2",
      scale: 0.25,
      variantOf: "app-1",
    }),
  );
  const answer = (await invoke("designCanvas:addAppView", "chat-1", {
    frameId: "app-2",
    device: "phone",
  })) as { placed: string };
  const view = ((await invoke("designCanvas:get", "chat-1")) as DesignCanvas).frames.find(
    (frame) => frame.id === answer.placed,
  )!;
  assert.deepEqual(
    [view.route, view.title, view.variantOf, view.scale],
    ["/pricing-v2", "/pricing-v2", "app-1", 0.25],
  );
});

test("3c: a locked original or group answers locked, a gone or non-app frame not-found, a full page full", async (t) => {
  const { invoke, store, broadcasts, reported } = await pickerFixture(t);
  const note: DesignFrame = {
    id: "n",
    kind: "note",
    title: "n",
    text: "n",
    x: 0,
    y: 0,
    w: 10,
    h: 10,
    pageId: "page-1",
    createdBy: "person",
  };
  const lockedGroup: DesignFrame = {
    id: "g",
    kind: "group",
    title: "g",
    pageId: "page-1",
    x: 0,
    y: 0,
    w: 2000,
    h: 2000,
    createdBy: "person",
    locked: true,
  };
  await seedFrames(
    store,
    note,
    seededApp({ locked: true }),
    lockedGroup,
    seededApp({ id: "app-3", groupId: "g" }),
  );
  assert.deepEqual(
    await invoke("designCanvas:addAppView", "chat-1", { frameId: "app-1", device: "phone" }),
    { error: "locked" },
  );
  assert.deepEqual(
    await invoke("designCanvas:addAppView", "chat-1", { frameId: "app-3", device: "phone" }),
    { error: "locked" },
  );
  assert.deepEqual(
    await invoke("designCanvas:addAppView", "chat-1", { frameId: "gone", device: "phone" }),
    { error: "not-found" },
  );
  assert.deepEqual(
    await invoke("designCanvas:addAppView", "chat-1", { frameId: "n", device: "phone" }),
    { error: "not-found" },
  );

  await store.update("chat-1", (doc) => ({
    ...doc,
    frames: [
      seededApp({ id: "app-4" }),
      ...Array.from({ length: DESIGN_CANVAS_LIMITS.framesPerPage - 1 }, (_, index) => ({
        id: `f${index}`,
        kind: "note" as const,
        title: "n",
        text: "n",
        x: index * 10,
        y: 0,
        w: 10,
        h: 10,
        pageId: "page-1",
        createdBy: "person" as const,
      })),
    ],
  }));
  const before = ((await invoke("designCanvas:get", "chat-1")) as DesignCanvas).revision;
  assert.deepEqual(
    await invoke("designCanvas:addAppView", "chat-1", { frameId: "app-4", device: "phone" }),
    { error: "full" },
  );
  assert.equal(
    ((await invoke("designCanvas:get", "chat-1")) as DesignCanvas).revision,
    before,
    "nothing was written",
  );
  assert.deepEqual([broadcasts.length, reported.length], [0, 0]);
});

test("3c: addAppView with the live flag off, outside design mode or for a Bot chat is unavailable", async (t) => {
  const off = await pickerFixture(t, { live: false });
  await seedFrames(off.store, seededApp());
  assert.deepEqual(
    await off.invoke("designCanvas:addAppView", "chat-1", { frameId: "app-1", device: "phone" }),
    { error: "unavailable" },
  );

  const chats: Record<string, DesignCanvasChat> = {
    "chat-1": { id: "chat-1", workspaceId: "workspace-1" },
    "bot-chat": { id: "bot-chat", workspaceId: "workspace-1", designMode: true, botId: "bot-1" },
  };
  const outside = await pickerFixture(t, { chats });
  assert.deepEqual(
    await outside.invoke("designCanvas:addAppView", "chat-1", {
      frameId: "app-1",
      device: "phone",
    }),
    { error: "unavailable" },
  );
  await assert.rejects(
    outside.invoke("designCanvas:addAppView", "bot-chat", { frameId: "app-1", device: "phone" }),
    /not available/u,
  );
});

test("3c: a chat that leaves design mode while the view is placed writes nothing", async (t) => {
  const chats: Record<string, DesignCanvasChat> = {
    "chat-1": { id: "chat-1", workspaceId: "workspace-1", designMode: true },
  };
  const { invoke, store, broadcasts, reported } = await pickerFixture(t, { chats });
  await seedFrames(store, seededApp());
  const internals = store as unknown as { update: (...args: unknown[]) => Promise<unknown> };
  const update = internals.update.bind(store);
  internals.update = (chatId, change, options) => {
    chats["chat-1"] = { id: "chat-1", workspaceId: "workspace-1" };
    return update(chatId, change, options);
  };
  assert.deepEqual(
    await invoke("designCanvas:addAppView", "chat-1", { frameId: "app-1", device: "phone" }),
    { error: "unavailable" },
  );
  internals.update = update;
  const doc = (await store.get("chat-1", { workspaceId: "workspace-1" })).doc;
  assert.deepEqual(
    appFramesIn(doc).map((frame) => frame.id),
    ["app-1"],
  );
  assert.deepEqual([broadcasts.length, reported.length], [0, 0]);
});

// ── 3c (S95–S97, S99): Duplicate page as variant and Move page file to Trash ──

const PLAIN_PAGE = "export default function Pricing() {\n  return <h1>Pricing</h1>;\n}\n";

async function pageWorkspace(
  t: TestContext,
  files: Record<string, string | Buffer>,
): Promise<string> {
  const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "aiden-page-actions-")));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  for (const [relative, text] of Object.entries(files)) {
    await fs.mkdir(path.dirname(path.join(root, relative)), { recursive: true });
    await fs.writeFile(path.join(root, relative), text);
  }
  return root;
}

async function exists(probe: string): Promise<boolean> {
  return fs.lstat(probe).then(
    () => true,
    () => false,
  );
}

/** Waits for the ledger, which acts after the save's reply. */
async function eventually(check: () => Promise<boolean>, what: string): Promise<void> {
  for (let tries = 0; tries < 200; tries += 1) {
    if (await check()) return;
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
  assert.fail(`never happened: ${what}`);
}

async function pageFixture(
  t: TestContext,
  setup: {
    files: Record<string, string | Buffer>;
    framework?: DesignAppsSnapshot["candidates"][number]["framework"] | null;
    appRoot?: string;
    /** The candidate carries the design app marker (3d). */
    mock?: boolean;
    live?: boolean;
    trash?: boolean;
    chats?: Record<string, DesignCanvasChat>;
    pageFs?: Parameters<typeof registerDesignCanvasHandlers>[0]["pageFs"];
    /** Runs as the handler reads the app list, after its first permission check. */
    onSnapshot?: () => void;
    /** 5c: runs before the fake Trash moves its `count`th file (1-based); a throw fails that move. */
    trashHook?: (absolute: string, count: number) => Promise<void> | void;
    /** Deps laid over the defaults (5c: `pageRewrite`'s race and write hooks). */
    extraDeps?: Partial<Parameters<typeof registerDesignCanvasHandlers>[0]>;
  },
) {
  const workspace = await pageWorkspace(t, setup.files);
  const fixtureRoot = setup.appRoot ?? ".";
  const trashDir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-page-trash-"));
  t.after(() => fs.rm(trashDir, { recursive: true, force: true }));
  const trashed: string[] = [];
  const reported: number[] = [];
  const outcomes: unknown[] = [];
  const adoptedEvents: number[] = [];
  const snapshots: string[] = [];
  const access: { permission: "full" | "ask" | "none" | "read-only" } = { permission: "full" };
  const framework = setup.framework === null ? undefined : (setup.framework ?? "tanstack-router");
  const result = await fixture(t, {
    ...(setup.chats ? { chats: setup.chats } : {}),
    roots: { "workspace-1": workspace },
    workspaceAccess: async () => ({ root: workspace, permission: access.permission }),
    ...(setup.pageFs ? { pageFs: setup.pageFs } : {}),
    appFrames: {
      enabled: () => setup.live ?? true,
      registry: () => null,
      apps: {
        snapshot: async (workspaceId) => {
          snapshots.push(workspaceId);
          setup.onSnapshot?.();
          return snapshotOf(workspaceId);
        },
        appForOrigin: () => undefined,
      },
      onAppFrameAdded: (width) => reported.push(width),
      ...(setup.trash === false
        ? {}
        : {
            trash: async (absolute: string) => {
              await setup.trashHook?.(absolute, trashed.length + 1);
              trashed.push(absolute);
              await fs.rename(
                absolute,
                path.join(trashDir, `${trashed.length}-${path.basename(absolute)}`),
              );
            },
          }),
      broadcastPageFile: (outcome) => outcomes.push(outcome),
      onDirectionAdopted: () => adoptedEvents.push(1),
    },
    ...(setup.extraDeps ? { extraDeps: setup.extraDeps } : {}),
  });
  return {
    ...result,
    workspace,
    trashDir,
    trashed,
    reported,
    outcomes,
    access,
    adoptedEvents,
    snapshots,
  };

  function snapshotOf(workspaceId: string): DesignAppsSnapshot {
    return {
      workspaceId,
      target: "single",
      apps: [],
      candidates: [
        {
          appRoot: fixtureRoot,
          ...(framework ? { framework } : {}),
          frameworkLabel: "TanStack Router",
          ...(setup.mock ? { mock: true as const } : {}),
        },
      ],
      chosen: [],
    };
  }
}

const pageApp = (overrides: Partial<DesignFrame> = {}): DesignFrame =>
  seededApp({ x: 0, y: 0, ...overrides });

/** A page fs that records every write and folder it would make, and writes nothing. */
function refusingFs() {
  const touched: string[] = [];
  return {
    touched,
    pageFs: {
      writeFile: async (file: string) => {
        touched.push(`write ${file}`);
      },
      mkdir: async (dir: string) => {
        touched.push(`mkdir ${dir}`);
      },
    },
  };
}

test("3c: appPageVariant copies the route file and places it as a variant, as an undoable step", async (t) => {
  const { invoke, store, workspace, broadcasts, focusSent, reported } = await pageFixture(t, {
    files: { "src/routes/__root.tsx": "", "src/routes/pricing.tsx": PLAIN_PAGE },
  });
  await fs.chmod(path.join(workspace, "src/routes/pricing.tsx"), 0o600);
  await seedFrames(store, pageApp());
  const answer = (await invoke("designCanvas:appPageVariant", "chat-1", { frameId: "app-1" })) as {
    placed: string;
    route: string;
    file: string;
    pageId: string;
  };
  assert.deepEqual(
    [answer.route, answer.file, answer.pageId],
    ["/pricing-v2", "src/routes/pricing-v2.tsx", "page-1"],
  );
  const copy = path.join(workspace, "src/routes/pricing-v2.tsx");
  // check-aiden-rules: allow no-source-grep-test reads a page file the handler wrote in a temp workspace, not Aiden source
  assert.equal(
    await fs.readFile(copy, "utf8"),
    PLAIN_PAGE,
    "the same bytes: a plain default export has no literal",
  );
  assert.equal((await fs.stat(copy)).mode & 0o777, 0o600, "and the same mode");
  const doc = (await invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  const variant = doc.frames.find((frame) => frame.id === answer.placed)!;
  assert.deepEqual(
    [variant.route, variant.label, variant.variantOf, variant.createdBy],
    ["/pricing-v2", "v2", "app-1", "person"],
  );
  assert.equal(broadcasts[broadcasts.length - 1]?.step, `app-page-variant:${doc.revision}`);
  assert.equal((focusSent[focusSent.length - 1]?.request as { own?: boolean }).own, true);
  assert.deepEqual(reported, [1280]);

  // A second copy of the variant is -v3, of the same root.
  const again = (await invoke("designCanvas:appPageVariant", "chat-1", {
    frameId: answer.placed,
  })) as { route: string };
  assert.equal(again.route, "/pricing-v3");
});

test("3d: ⌘D's page-file context knows a mock app's routes: settings.tsx copies to settings-v3.tsx past a taken -v2", async (t) => {
  const files = {
    "design-app/src/routes/index.tsx": PLAIN_PAGE,
    "design-app/src/routes/settings.tsx": PLAIN_PAGE,
    "design-app/src/routes/settings-v2.tsx": PLAIN_PAGE,
  };
  // A design app runs Vite, which has no file router of its own: only the marker gives it TanStack's flat rule.
  const plain = await pageFixture(t, { appRoot: "design-app", framework: "vite", files });
  await seedFrames(plain.store, pageApp({ appRoot: "design-app", route: "/settings" }));
  assert.deepEqual(
    await plain.invoke("designCanvas:appPageVariant", "chat-1", { frameId: "app-1" }),
    { error: "config-router" },
  );

  const { invoke, store, workspace } = await pageFixture(t, {
    appRoot: "design-app",
    framework: "vite",
    mock: true,
    files,
  });
  await seedFrames(store, pageApp({ appRoot: "design-app", route: "/settings" }));
  const answer = (await invoke("designCanvas:appPageVariant", "chat-1", { frameId: "app-1" })) as {
    route: string;
    file: string;
  };
  assert.deepEqual(
    [answer.route, answer.file],
    ["/settings-v3", "design-app/src/routes/settings-v3.tsx"],
  );
  // check-aiden-rules: allow no-source-grep-test reads a page file the handler wrote in a temp workspace, not Aiden source
  assert.equal(
    await fs.readFile(path.join(workspace, "design-app/src/routes/settings-v3.tsx"), "utf8"),
    PLAIN_PAGE,
  );
});

test("3c: appPageVariant rewrites a TanStack createFileRoute literal and nothing else", async (t) => {
  const source = [
    "import { createFileRoute, Link } from '@tanstack/react-router'",
    "",
    "export const Route = createFileRoute('/pricing')({",
    "  component: Pricing,",
    "})",
    "",
    "function Pricing() {",
    '  return <Link to="/pricing">Pricing</Link>',
    "}",
    "",
  ].join("\n");
  const { invoke, store, workspace } = await pageFixture(t, {
    files: { "src/routes/pricing.tsx": source },
  });
  await seedFrames(store, pageApp());
  assert.equal(
    (
      (await invoke("designCanvas:appPageVariant", "chat-1", { frameId: "app-1" })) as {
        route: string;
      }
    ).route,
    "/pricing-v2",
  );
  // check-aiden-rules: allow no-source-grep-test reads a page file the handler wrote in a temp workspace, not Aiden source
  assert.equal(
    await fs.readFile(path.join(workspace, "src/routes/pricing-v2.tsx"), "utf8"),
    source.replace("createFileRoute('/pricing')", "createFileRoute('/pricing-v2')"),
  );
});

test("3c: appPageVariant on /pricing?plan=pro places /pricing-v2?plan=pro", async (t) => {
  const { invoke, store } = await pageFixture(t, {
    files: { "src/routes/pricing.tsx": PLAIN_PAGE },
  });
  await seedFrames(store, pageApp({ route: "/pricing?plan=pro" }));
  assert.equal(
    (
      (await invoke("designCanvas:appPageVariant", "chat-1", { frameId: "app-1" })) as {
        route: string;
      }
    ).route,
    "/pricing-v2?plan=pro",
  );
});

test("3c: appPageVariant skips a taken slot on EEXIST", async (t) => {
  // A case-insensitive volume: Pricing-v2.tsx is there, so pricing-v2.tsx can't be made.
  const { invoke, store, workspace } = await pageFixture(t, {
    files: { "src/routes/pricing.tsx": PLAIN_PAGE },
    pageFs: {
      writeFile: async (probe, bytes, mode) => {
        if (path.basename(probe) === "pricing-v2.tsx")
          throw Object.assign(new Error("exists"), { code: "EEXIST" });
        await fs.writeFile(probe, bytes, { flag: "wx", mode });
      },
    },
  });
  await seedFrames(store, pageApp());
  const answer = (await invoke("designCanvas:appPageVariant", "chat-1", { frameId: "app-1" })) as {
    route: string;
    file: string;
  };
  assert.deepEqual([answer.route, answer.file], ["/pricing-v3", "src/routes/pricing-v3.tsx"]);
  assert.ok(await exists(path.join(workspace, "src/routes/pricing-v3.tsx")));
});

test("3c: a monorepo app copies, trashes and restores under its app root", async (t) => {
  const { invoke, store, workspace, trashed } = await pageFixture(t, {
    appRoot: "apps/web",
    files: {
      "apps/web/src/routes/pricing.tsx": PLAIN_PAGE,
      "apps/web/src/routes/about.tsx": "export default () => null;\n",
    },
  });
  await seedFrames(
    store,
    pageApp({ appRoot: "apps/web" }),
    pageApp({ id: "about", appRoot: "apps/web", route: "/about", title: "/about", x: 2000 }),
  );
  const copied = (await invoke("designCanvas:appPageVariant", "chat-1", { frameId: "app-1" })) as {
    file: string;
  };
  assert.equal(copied.file, "apps/web/src/routes/pricing-v2.tsx");
  assert.ok(await exists(path.join(workspace, "apps/web/src/routes/pricing-v2.tsx")));

  const before = (await invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  const gone = (await invoke("designCanvas:appPageTrash", "chat-1", { frameId: "about" })) as {
    trashed: string;
    revision: number;
  };
  assert.equal(gone.trashed, "apps/web/src/routes/about.tsx");
  assert.deepEqual(trashed, [path.join(workspace, "apps/web/src/routes/about.tsx")]);
  // The person's undo brings the frame back, and the ledger the file.
  await invoke("designCanvas:save", "chat-1", before, gone.revision);
  await eventually(
    () => exists(path.join(workspace, "apps/web/src/routes/about.tsx")),
    "the about page restored",
  );
  assert.equal(
    await exists(path.join(workspace, "src")),
    false,
    "nothing under the workspace's own src/",
  );
});

test("3c: a locked or full canvas refuses before any file is written", async (t) => {
  const spy = refusingFs();
  const { invoke, store } = await pageFixture(t, {
    files: { "src/routes/pricing.tsx": PLAIN_PAGE },
    pageFs: spy.pageFs,
  });
  await seedFrames(store, pageApp({ locked: true }));
  assert.deepEqual(await invoke("designCanvas:appPageVariant", "chat-1", { frameId: "app-1" }), {
    error: "locked",
  });
  await store.update("chat-1", (doc) => ({
    ...doc,
    frames: [
      pageApp(),
      ...Array.from({ length: DESIGN_CANVAS_LIMITS.framesPerPage - 1 }, (_, index) => ({
        id: `f${index}`,
        kind: "note" as const,
        title: "n",
        text: "n",
        x: index * 10,
        y: 3000,
        w: 10,
        h: 10,
        pageId: "page-1",
        createdBy: "person" as const,
      })),
    ],
  }));
  assert.deepEqual(await invoke("designCanvas:appPageVariant", "chat-1", { frameId: "app-1" }), {
    error: "full",
  });
  assert.deepEqual(spy.touched, []);
});

/** Makes the handler's next canvas update fail once its `beforeWrite` has run, as a full disk would. */
function canvasWriteFails(store: unknown) {
  type Options = { beforeWrite?: () => Promise<void> | void } & Record<string, unknown>;
  const internals = store as {
    update: (chatId: unknown, mutate: unknown, options?: Options) => Promise<unknown>;
  };
  const update = internals.update.bind(store);
  internals.update = async (chatId, mutate, options) => {
    internals.update = update;
    return update(chatId, mutate, {
      ...options,
      beforeWrite: async () => {
        await options?.beforeWrite?.();
        throw new Error("The disk is full.");
      },
    });
  };
}

test("3c: a canvas write that fails after the copy leaves the copy where it is, removes nothing, and says where it is", async (t) => {
  // Aiden removes nothing it wrote (Pullfrog r4724929189): no unlink, no Trash, no folder removal.
  const { invoke, store, workspace, trashed } = await pageFixture(t, {
    files: { "src/routes/pricing/route.tsx": PLAIN_PAGE },
  });
  await seedFrames(store, pageApp());
  canvasWriteFails(store);
  assert.deepEqual(await invoke("designCanvas:appPageVariant", "chat-1", { frameId: "app-1" }), {
    error: "io",
    kept: "src/routes/pricing-v2/route.tsx",
  });
  // check-aiden-rules: allow no-source-grep-test reads a page file the handler wrote in a temp workspace, not Aiden source
  assert.equal(
    await fs.readFile(path.join(workspace, "src/routes/pricing-v2/route.tsx"), "utf8"),
    PLAIN_PAGE,
    "a complete copy of the page",
  );
  assert.deepEqual(trashed, []);
  assert.deepEqual(
    ((await invoke("designCanvas:get", "chat-1")) as DesignCanvas).frames.map((frame) => frame.id),
    ["app-1"],
    "no variant placed",
  );
});

test("3c: appPageVariant refuses and writes nothing", async (t) => {
  const big = Buffer.alloc(512 * 1024 + 1, 0x20);
  // At the size limit already: the TanStack rewrite's three more bytes would take the copy past it.
  const literal = Buffer.from("export const Route = createFileRoute('/pricing')({})\n");
  const atLimit = Buffer.concat([literal, Buffer.alloc(512 * 1024 - literal.length, 0x20)]);
  const cases: Array<{
    name: string;
    files: Record<string, string | Buffer>;
    frame?: Partial<DesignFrame>;
    framework?: null;
    permission?: "none" | "read-only";
    want: string;
  }> = [
    {
      name: "dynamic",
      files: { "src/routes/blog.$slug.tsx": PLAIN_PAGE },
      frame: { route: "/blog/hello" },
      want: "dynamic",
    },
    {
      name: "layout",
      files: { "src/routes/blog.tsx": PLAIN_PAGE, "src/routes/blog.$slug.tsx": PLAIN_PAGE },
      frame: { route: "/blog" },
      want: "layout",
    },
    {
      name: "relative-imports",
      files: {
        "src/routes/pricing/route.tsx": 'import Card from "./card";\nexport default Card;\n',
        "src/routes/pricing/-card.tsx": "",
      },
      want: "relative-imports",
    },
    {
      name: "route-literal",
      files: {
        "src/routes/pricing.tsx": "export const Route = createFileRoute('/elsewhere')({})\n",
      },
      want: "route-literal",
    },
    { name: "too-large", files: { "src/routes/pricing.tsx": big }, want: "too-large" },
    {
      name: "too-large after the rewrite",
      files: { "src/routes/pricing.tsx": atLimit },
      want: "too-large",
    },
    {
      name: "read-only",
      files: { "src/routes/pricing.tsx": PLAIN_PAGE },
      permission: "none",
      want: "read-only",
    },
    {
      name: "config-router",
      files: { "src/routes/pricing.tsx": PLAIN_PAGE },
      framework: null,
      want: "config-router",
    },
    { name: "no-file", files: { "src/routes/about.tsx": PLAIN_PAGE }, want: "no-file" },
    {
      name: "locked",
      files: { "src/routes/pricing.tsx": PLAIN_PAGE },
      frame: { locked: true },
      want: "locked",
    },
  ];
  for (const entry of cases) {
    const spy = refusingFs();
    const { invoke, store, access, reported } = await pageFixture(t, {
      files: entry.files,
      pageFs: spy.pageFs,
      ...(entry.framework === null ? { framework: null } : {}),
    });
    if (entry.permission) access.permission = entry.permission;
    await seedFrames(store, pageApp({ ...entry.frame, title: entry.frame?.route ?? "/pricing" }));
    assert.deepEqual(
      await invoke("designCanvas:appPageVariant", "chat-1", { frameId: "app-1" }),
      { error: entry.want },
      entry.name,
    );
    assert.deepEqual(spy.touched, [], `${entry.name}: nothing written`);
    assert.deepEqual(reported, [], entry.name);
  }
});

test("3c: appPageVariant checks the permission again inside the file's lock, and writes nothing once it is gone", async (t) => {
  for (const permission of ["none", "read-only"] as const) {
    const spy = refusingFs();
    const state: { flip?: () => void } = {};
    const { invoke, store, access, reported } = await pageFixture(t, {
      files: { "src/routes/pricing.tsx": PLAIN_PAGE },
      pageFs: spy.pageFs,
      onSnapshot: () => state.flip?.(),
    });
    // Taken away after the first check, while the owner walk and read are under way.
    state.flip = () => {
      access.permission = permission;
    };
    await seedFrames(store, pageApp());
    assert.deepEqual(
      await invoke("designCanvas:appPageVariant", "chat-1", { frameId: "app-1" }),
      { error: "read-only" },
      permission,
    );
    assert.deepEqual(spy.touched, [], `${permission}: nothing written`);
    assert.deepEqual(
      ((await invoke("designCanvas:get", "chat-1")) as DesignCanvas).frames.map(
        (frame) => frame.id,
      ),
      ["app-1"],
    );
    assert.deepEqual(reported, []);
  }
});

/** Runs `retarget` on the stored canvas just before the handler's own update, as another save landing first would. */
function saveLandsFirst(store: unknown, retarget: (frame: DesignFrame) => DesignFrame) {
  const internals = store as { update: (...args: unknown[]) => Promise<unknown> };
  const update = internals.update.bind(store);
  internals.update = async (chatId, ...rest) => {
    internals.update = update;
    await update(chatId, (doc: DesignCanvas) => ({
      ...doc,
      frames: doc.frames.map((frame) => (frame.id === "app-1" ? retarget(frame) : frame)),
    }));
    return update(chatId, ...rest);
  };
}

test("3c: a frame another save pointed at another page, or locked, meanwhile gets no copy and no Trash", async (t) => {
  const changes: Array<{ change: (frame: DesignFrame) => DesignFrame; want: string }> = [
    { change: (frame) => ({ ...frame, route: "/about" }), want: "not-found" },
    { change: (frame) => ({ ...frame, appRoot: "web" }), want: "not-found" },
    { change: (frame) => ({ ...frame, locked: true }), want: "locked" },
  ];
  for (const { change: retarget, want } of changes) {
    // Pullfrog r4724600701: the copy is written only once the canvas update has seen the frame as it is.
    const spy = refusingFs();
    const copy = await pageFixture(t, {
      files: { "src/routes/pricing.tsx": PLAIN_PAGE, "src/routes/about.tsx": PLAIN_PAGE },
      pageFs: spy.pageFs,
    });
    await seedFrames(copy.store, pageApp());
    saveLandsFirst(copy.store, retarget);
    assert.deepEqual(
      await copy.invoke("designCanvas:appPageVariant", "chat-1", { frameId: "app-1" }),
      { error: want },
    );
    const frames = ((await copy.invoke("designCanvas:get", "chat-1")) as DesignCanvas).frames;
    assert.deepEqual(
      frames.map((frame) => frame.id),
      ["app-1"],
      "no variant placed",
    );
    assert.deepEqual(spy.touched, [], "nothing written, so nothing to take back");
    assert.deepEqual(copy.trashed, []);

    const trash = await pageFixture(t, {
      files: { "src/routes/pricing.tsx": PLAIN_PAGE, "src/routes/about.tsx": PLAIN_PAGE },
    });
    await seedFrames(trash.store, pageApp());
    saveLandsFirst(trash.store, retarget);
    assert.deepEqual(
      await trash.invoke("designCanvas:appPageTrash", "chat-1", { frameId: "app-1" }),
      { error: want },
    );
    assert.deepEqual(trash.trashed, [], "no file trashed");
  }
});

test("3c: appPageTrash moves the single owning file to the Trash and removes its frames across the workspace", async (t) => {
  const { invoke, store, workspace, trashed, broadcasts } = await pageFixture(t, {
    files: { "src/routes/pricing.tsx": PLAIN_PAGE, "src/routes/about.tsx": PLAIN_PAGE },
  });
  await store.update("chat-1", (doc) => ({
    ...doc,
    pages: [...doc.pages, { id: "page-2", name: "Two" }],
  }));
  await seedFrames(
    store,
    pageApp(),
    pageApp({ id: "app-2", pageId: "page-2", route: "/pricing?plan=pro" }),
    pageApp({ id: "about", route: "/about", x: 3000 }),
  );
  const answer = (await invoke("designCanvas:appPageTrash", "chat-1", { frameId: "app-1" })) as {
    trashed: string;
    removed: string[];
    revision: number;
    route: string;
  };
  assert.deepEqual(
    [answer.trashed, answer.route, [...answer.removed].sort()],
    ["src/routes/pricing.tsx", "/pricing", ["app-1", "app-2"]],
  );
  assert.deepEqual(trashed, [path.join(workspace, "src/routes/pricing.tsx")]);
  const doc = (await invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  assert.equal(doc.revision, answer.revision);
  assert.deepEqual(
    doc.frames.map((frame) => frame.id),
    ["about"],
  );
  assert.deepEqual(
    [...(doc.removedAppRoutes ?? [])].sort(),
    [appRouteKey(".", "/pricing"), appRouteKey(".", "/pricing?plan=pro")].sort(),
  );
  assert.equal(broadcasts[broadcasts.length - 1]?.step, `app-page-trash:${answer.revision}`);
});

test("3c: appPageTrash fits a variant set's group to what is left", async (t) => {
  const { invoke, store } = await pageFixture(t, {
    files: { "src/routes/pricing.tsx": PLAIN_PAGE, "src/routes/pricing-v2.tsx": PLAIN_PAGE },
  });
  const group: DesignFrame = {
    id: "g",
    kind: "group",
    title: "/pricing",
    pageId: "page-1",
    x: -40,
    y: -40,
    w: 2000,
    h: 600,
    createdBy: "aiden",
  };
  await seedFrames(
    store,
    group,
    pageApp({ groupId: "g" }),
    pageApp({
      id: "app-2",
      x: 1300,
      route: "/pricing-v2",
      title: "/pricing-v2",
      variantOf: "app-1",
      groupId: "g",
    }),
  );
  assert.ok(
    "trashed" in
      ((await invoke("designCanvas:appPageTrash", "chat-1", { frameId: "app-2" })) as object),
  );
  const doc = (await invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  const app = doc.frames.find((frame) => frame.id === "app-1")!;
  const box = doc.frames.find((frame) => frame.id === "g")!;
  assert.ok(box.x + box.w < 1300, "no longer reaching over the trashed frame's place");
  assert.ok(box.x <= app.x && box.x + box.w >= app.x + app.w, "still around the root");
});

test("3c: appPageTrash refuses a locked frame on any page before trashing", async (t) => {
  const { invoke, store, trashed } = await pageFixture(t, {
    files: { "src/routes/pricing.tsx": PLAIN_PAGE },
  });
  await store.update("chat-1", (doc) => ({
    ...doc,
    pages: [...doc.pages, { id: "page-2", name: "Two" }],
  }));
  await seedFrames(store, pageApp(), pageApp({ id: "app-2", pageId: "page-2", locked: true }));
  assert.deepEqual(await invoke("designCanvas:appPageTrash", "chat-1", { frameId: "app-1" }), {
    error: "locked",
  });
  assert.deepEqual(trashed, []);
});

test("3c: a failed canvas write after the Trash writes the file back", async (t) => {
  const { invoke, store, workspace, trashed, workspaceStore } = await pageFixture(t, {
    files: { "src/routes/pricing.tsx": PLAIN_PAGE },
  });
  await seedFrames(store, pageApp());
  const internals = workspaceStore as unknown as { write: (...args: unknown[]) => Promise<void> };
  const write = internals.write.bind(workspaceStore);
  internals.write = async () => {
    throw new Error("disk full");
  };
  assert.deepEqual(await invoke("designCanvas:appPageTrash", "chat-1", { frameId: "app-1" }), {
    error: "io",
  });
  internals.write = write;
  assert.equal(trashed.length, 1);
  // check-aiden-rules: allow no-source-grep-test reads a page file the handler wrote in a temp workspace, not Aiden source
  assert.equal(
    await fs.readFile(path.join(workspace, "src/routes/pricing.tsx"), "utf8"),
    PLAIN_PAGE,
  );
  assert.deepEqual(
    ((await invoke("designCanvas:get", "chat-1")) as DesignCanvas).frames.map((frame) => frame.id),
    ["app-1"],
  );
});

test("3c: the Trash keeps the bytes it trashed, and re-checks the permission inside the lock", async (t) => {
  const { invoke, store, workspace } = await pageFixture(t, {
    files: { "src/routes/pricing.tsx": PLAIN_PAGE },
  });
  await seedFrames(store, pageApp());
  const before = (await invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  // The file changes after the owner walk, before the canvas write.
  const internals = store as unknown as { update: (...args: unknown[]) => Promise<unknown> };
  const update = internals.update.bind(store);
  internals.update = async (...args) => {
    await fs.writeFile(
      path.join(workspace, "src/routes/pricing.tsx"),
      "export default () => 'changed';\n",
    );
    return update(...args);
  };
  const gone = (await invoke("designCanvas:appPageTrash", "chat-1", { frameId: "app-1" })) as {
    revision: number;
  };
  internals.update = update;
  await invoke("designCanvas:save", "chat-1", before, gone.revision);
  await eventually(
    () => exists(path.join(workspace, "src/routes/pricing.tsx")),
    "the page restored",
  );
  // check-aiden-rules: allow no-source-grep-test reads a page file the handler wrote in a temp workspace, not Aiden source
  assert.equal(
    await fs.readFile(path.join(workspace, "src/routes/pricing.tsx"), "utf8"),
    "export default () => 'changed';\n",
  );

  const second = await pageFixture(t, { files: { "src/routes/pricing.tsx": PLAIN_PAGE } });
  await seedFrames(second.store, pageApp());
  const secondStore = second.store as unknown as {
    update: (...args: unknown[]) => Promise<unknown>;
  };
  const original = secondStore.update.bind(second.store);
  secondStore.update = async (...args) => {
    second.access.permission = "none";
    return original(...args);
  };
  assert.deepEqual(
    await second.invoke("designCanvas:appPageTrash", "chat-1", { frameId: "app-1" }),
    { error: "read-only" },
  );
  assert.deepEqual(second.trashed, []);
  assert.ok(await exists(path.join(second.workspace, "src/routes/pricing.tsx")));
});

test("3c: an undo of the Trash restores the file after the save's reply; one after leaving design mode touches no file", async (t) => {
  const { invoke, store, workspace, outcomes } = await pageFixture(t, {
    files: { "src/routes/pricing.tsx": PLAIN_PAGE },
  });
  await seedFrames(store, pageApp());
  const before = (await invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  const gone = (await invoke("designCanvas:appPageTrash", "chat-1", { frameId: "app-1" })) as {
    revision: number;
  };
  const reply = (await invoke("designCanvas:save", "chat-1", before, gone.revision)) as {
    ok: boolean;
  };
  assert.equal(reply.ok, true);
  await eventually(
    () => exists(path.join(workspace, "src/routes/pricing.tsx")),
    "the page restored",
  );
  // The ledger tells the chat just after the write lands.
  await eventually(async () => outcomes.length > 0, "the restore reported");
  assert.deepEqual(outcomes, [
    { chatId: "chat-1", file: "src/routes/pricing.tsx", done: "restore" },
  ]);

  const chats: Record<string, DesignCanvasChat> = {
    "chat-1": { id: "chat-1", workspaceId: "workspace-1", designMode: true },
  };
  const other = await pageFixture(t, { chats, files: { "src/routes/pricing.tsx": PLAIN_PAGE } });
  await seedFrames(other.store, pageApp());
  const kept = (await other.invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  const trashedNow = (await other.invoke("designCanvas:appPageTrash", "chat-1", {
    frameId: "app-1",
  })) as { revision: number };
  chats["chat-1"] = { id: "chat-1", workspaceId: "workspace-1" };
  assert.equal(
    (
      (await other.invoke("designCanvas:save", "chat-1", kept, trashedNow.revision)) as {
        ok: boolean;
      }
    ).ok,
    true,
  );
  await new Promise((resolve) => setTimeout(resolve, 100));
  assert.equal(await exists(path.join(other.workspace, "src/routes/pricing.tsx")), false);
  assert.deepEqual(other.outcomes, []);
});

test("3c: with the live flag off or no Trash, both page-file actions answer unavailable", async (t) => {
  for (const options of [{ live: false }, { trash: false }]) {
    const { invoke, store } = await pageFixture(t, {
      files: { "src/routes/pricing.tsx": PLAIN_PAGE },
      ...options,
    });
    await seedFrames(store, pageApp());
    assert.deepEqual(await invoke("designCanvas:appPageVariant", "chat-1", { frameId: "app-1" }), {
      error: "unavailable",
    });
    assert.deepEqual(await invoke("designCanvas:appPageTrash", "chat-1", { frameId: "app-1" }), {
      error: "unavailable",
    });
  }
});

// ---- 5c: the redo signal on save (S330) ----

test("5c: a malformed redoneRoutes (a non-key string, too many keys, a number) is refused", async (t) => {
  const { invoke, root, broadcasts } = await fixture(t);
  const tooMany = Array.from({ length: DESIGN_CANVAS_LIMITS.frames + 1 }, (_, index) =>
    appRouteKey(".", `/p${index}`),
  );
  for (const redoneRoutes of [
    appRouteKey(".", "/a"),
    ["design/a.html"],
    [appRouteKey("../x", "/")],
    tooMany,
    42,
    [42],
  ]) {
    await assert.rejects(
      invoke("designCanvas:save", "chat-1", note, 0, { redoneRoutes }),
      /save options/u,
      JSON.stringify(redoneRoutes).slice(0, 60),
    );
  }
  assert.deepEqual(await fs.readdir(root), []);
  assert.deepEqual(broadcasts, []);
  // A well-formed list (empty or not) saves.
  assert.equal(
    (
      (await invoke("designCanvas:save", "chat-1", note, 0, { redoneRoutes: [] })) as {
        ok: boolean;
      }
    ).ok,
    true,
  );
  assert.equal(
    (
      (await invoke("designCanvas:save", "chat-1", note, 1, {
        redoneRoutes: [appRouteKey(".", "/pricing-v2")],
      })) as { ok: boolean }
    ).ok,
    true,
  );
});

test("5c: a save's redoneRoutes reaches the ledger with the committed document, so an undone Adopt is adopted again", async (t) => {
  const before = Buffer.from(PLAIN_PAGE);
  const after = Buffer.from(
    "export default function Pricing() {\n  return <h1>Bolder pricing</h1>;\n}\n",
  );
  const direction = Buffer.from(
    "export default function PricingV2() {\n  return <h1>Bolder pricing</h1>;\n}\n",
  );
  // The handler's ledger is internal: catch it on its first reconcile, then keep a real adopt record in it.
  const ledgers = new Set<PageFileLedger>();
  const reconcile = PageFileLedger.prototype.reconcile;
  t.mock.method(
    PageFileLedger.prototype,
    "reconcile",
    function (this: PageFileLedger, ...args: Parameters<PageFileLedger["reconcile"]>) {
      ledgers.add(this);
      return reconcile.apply(this, args);
    },
  );
  const run = async (redone: boolean) => {
    const { invoke, store, workspace, trashed, outcomes } = await pageFixture(t, {
      files: { "src/routes/pricing.tsx": before, "src/routes/pricing-v2.tsx": direction },
    });
    ledgers.clear();
    await seedFrames(
      store,
      pageApp(),
      pageApp({
        id: "v2",
        route: "/pricing-v2",
        title: "/pricing-v2",
        variantOf: "app-1",
        label: "v2",
        x: 800,
      }),
    );
    const shown = (await invoke("designCanvas:get", "chat-1")) as DesignCanvas;
    assert.equal(
      ((await invoke("designCanvas:save", "chat-1", shown, shown.revision)) as { ok: boolean }).ok,
      true,
    );
    await eventually(async () => ledgers.size === 1, "the save reached the ledger");
    const [ledger] = [...ledgers];
    const record: PageAdoptRecord = {
      kind: "adopt",
      chatId: "chat-1",
      workspaceId: "workspace-1",
      workspaceRoot: workspace,
      appRoot: ".",
      revision: shown.revision + 1,
      n: 2,
      state: "undone",
      original: {
        file: "src/routes/pricing.tsx",
        route: "/pricing",
        before,
        after,
        mode: 0o644,
        beforeDigest: pageDigest(before),
        afterDigest: pageDigest(after),
      },
      trashed: [
        {
          file: "src/routes/pricing-v2.tsx",
          route: "/pricing-v2",
          bytes: direction,
          mode: 0o644,
          digest: pageDigest(direction),
        },
      ],
      frameIds: ["v2"],
      routeKeys: [appRouteKey(".", "/pricing-v2")],
    };
    ledger!.record(record);
    // The person's redo takes the direction frame off again.
    const latest = (await invoke("designCanvas:get", "chat-1")) as DesignCanvas;
    const redo = { ...latest, frames: latest.frames.filter((frame) => frame.id !== "v2") };
    const reply = (await invoke(
      "designCanvas:save",
      "chat-1",
      redo,
      latest.revision,
      redone ? { redoneRoutes: record.routeKeys } : {},
    )) as { ok: boolean };
    assert.equal(reply.ok, true);
    return { workspace, trashed, outcomes, ledger: ledger! };
  };

  const adopted = await run(true);
  await eventually(async () => adopted.outcomes.length > 0, "the redo reported");
  assert.deepEqual(adopted.outcomes, [
    { chatId: "chat-1", file: "src/routes/pricing.tsx", n: 2, done: "adopt-redo" },
  ]);
  assert.ok(
    (await fs.readFile(path.join(adopted.workspace, "src/routes/pricing.tsx"))).equals(after),
  );
  assert.deepEqual(adopted.trashed, [path.join(adopted.workspace, "src/routes/pricing-v2.tsx")]);
  assert.equal((adopted.ledger.list("workspace-1")[0] as PageAdoptRecord).state, "adopted");

  // Without the signal the same save is a hand removal: no file changes, and the record goes.
  const removed = await run(false);
  await eventually(
    async () => removed.ledger.list("workspace-1").length === 0,
    "the record dropped",
  );
  assert.ok(
    (await fs.readFile(path.join(removed.workspace, "src/routes/pricing.tsx"))).equals(before),
  );
  assert.ok(await exists(path.join(removed.workspace, "src/routes/pricing-v2.tsx")));
  assert.deepEqual([removed.trashed, removed.outcomes], [[], []]);
});

// ---- 5c: designCanvas:appAdoptPlan and designCanvas:appAdopt (S247, S249, S331, S340, S344, S352, S355) ----

const tanstackPage = (route: string, words: string, padding = 0) =>
  [
    "import { createFileRoute } from '@tanstack/react-router'",
    "",
    `export const Route = createFileRoute('${route}')({`,
    "  component: Page,",
    "})",
    "",
    "function Page() {",
    `  return <h1>${words}</h1>`,
    "}",
    ...(padding > 0 ? [`// ${"x".repeat(padding)}`] : []),
    "",
  ].join("\n");
const PRICING = tanstackPage("/pricing", "Pricing");
const PRICING_V2 = tanstackPage("/pricing-v2", "Bolder pricing");
const PRICING_V3 = tanstackPage("/pricing-v3", "Calmer pricing");
/** v2's code as the original's: only the route literal differs. */
const ADOPTED_V2 = PRICING_V2.replace(
  "createFileRoute('/pricing-v2')",
  "createFileRoute('/pricing')",
);
const ORIGINAL_FILE = "src/routes/pricing.tsx";
const V2_FILE = "src/routes/pricing-v2.tsx";
const V3_FILE = "src/routes/pricing-v3.tsx";
const ADOPT_FILES: Record<string, string | Buffer> = {
  [ORIGINAL_FILE]: PRICING,
  [V2_FILE]: PRICING_V2,
  [V3_FILE]: PRICING_V3,
};
const EXPECT_V2 = { original: ORIGINAL_FILE, trashed: [V2_FILE, V3_FILE] };

/**
 * The set: /pricing with v2 and v3 and a phone view, in a person's group on
 * page 1, and another frame of /pricing-v2 (with a query) on page 2.
 */
function adoptSet(): DesignFrame[] {
  return [
    {
      id: "g",
      kind: "group",
      title: "/pricing",
      pageId: "page-1",
      x: -40,
      y: -40,
      w: 2400,
      h: 560,
      createdBy: "person",
    },
    pageApp({ groupId: "g" }),
    pageApp({
      id: "v2",
      route: "/pricing-v2",
      title: "/pricing-v2",
      variantOf: "app-1",
      label: "v2",
      x: 700,
      groupId: "g",
    }),
    pageApp({
      id: "v3",
      route: "/pricing-v3",
      title: "/pricing-v3",
      variantOf: "app-1",
      label: "v3",
      x: 1400,
      groupId: "g",
    }),
    pageApp({
      id: "view",
      variantOf: "app-1",
      viewport: { width: 390, height: 844 },
      w: 195,
      h: 422,
      x: 2100,
      groupId: "g",
    }),
    pageApp({ id: "v2b", pageId: "page-2", route: "/pricing-v2?plan=pro", title: "/pricing-v2" }),
  ];
}

async function adoptFixture(
  t: TestContext,
  setup: Partial<Parameters<typeof pageFixture>[1]> & { frames?: DesignFrame[] } = {},
) {
  const { frames, ...rest } = setup;
  const fx = await pageFixture(t, { ...rest, files: setup.files ?? ADOPT_FILES });
  await fx.store.update("chat-1", (doc) => ({
    ...doc,
    pages: [...doc.pages, { id: "page-2", name: "Two" }],
  }));
  await seedFrames(fx.store, ...(frames ?? adoptSet()));
  const adopt = (request: Record<string, unknown> = {}) =>
    fx.invoke("designCanvas:appAdopt", "chat-1", {
      frameId: "v2",
      workspaceId: "workspace-1",
      expect: EXPECT_V2,
      ...request,
    });
  const plan = (frameId = "v2") => fx.invoke("designCanvas:appAdoptPlan", "chat-1", { frameId });
  const read = (file: string) =>
    fs.readFile(path.join(fx.workspace, file), "utf8").catch(() => null);
  const frameIds = async () =>
    ((await fx.invoke("designCanvas:get", "chat-1")) as DesignCanvas).frames
      .map((frame) => frame.id)
      .sort();
  return { ...fx, adopt, plan, read, frameIds };
}

/**
 * No file was deleted (S340): the original is on disk, and every direction
 * file is on disk or in the fake Trash, with the bytes it had.
 */
async function assertNothingDeleted(
  fx: { workspace: string; trashDir: string },
  directions: Record<string, string>,
  original = ORIGINAL_FILE,
) {
  assert.ok(await exists(path.join(fx.workspace, original)), `${original} is still on disk`);
  const inTrash = await Promise.all(
    (await fs.readdir(fx.trashDir)).map((name) =>
      fs.readFile(path.join(fx.trashDir, name), "utf8"),
    ),
  );
  for (const [file, bytes] of Object.entries(directions)) {
    const onDisk = await fs.readFile(path.join(fx.workspace, file), "utf8").catch(() => null);
    assert.ok(
      onDisk === bytes || inTrash.includes(bytes),
      `${file} is on disk or in the Trash with its bytes`,
    );
  }
}

/** A pageFs that counts every path confinedTarget looks at, and otherwise behaves as the real one. */
function countingFs() {
  const seen: string[] = [];
  return {
    seen,
    pageFs: {
      lstat: (target: string) => {
        seen.push(target);
        return fs.lstat(target);
      },
      realpath: (target: string) => {
        seen.push(target);
        return fs.realpath(target);
      },
    },
  };
}

/** Runs `before` just before the handler's next canvas update, as another save or an editor landing first would. */
function beforeNextUpdate(store: unknown, before: () => Promise<void>) {
  const internals = store as { update: (...args: unknown[]) => Promise<unknown> };
  const update = internals.update.bind(store);
  internals.update = async (...args) => {
    internals.update = update;
    await before();
    return update(...args);
  };
}

/** Settles with `value`, or "pending" after `ms`. */
function settledWithin<T>(promise: Promise<T>, ms: number): Promise<T | "pending"> {
  return Promise.race([
    promise,
    new Promise<"pending">((resolve) => setTimeout(() => resolve("pending"), ms)),
  ]);
}

const changeFrames = (
  store: Parameters<typeof seedFrames>[0],
  change: (frames: DesignFrame[]) => DesignFrame[],
) => store.update("chat-1", (doc) => ({ ...doc, frames: change(doc.frames) }));

test("5c: the plan for v2 names pricing.tsx, trashes v2 then v3, counts their frames on every page and the original's views", async (t) => {
  const { plan, trashed, snapshots } = await adoptFixture(t);
  assert.deepEqual(await plan(), {
    plan: {
      n: 2,
      original: { frameId: "app-1", route: "/pricing", file: ORIGINAL_FILE },
      direction: { frameId: "v2", route: "/pricing-v2", file: V2_FILE },
      trashed: [
        { route: "/pricing-v2", file: V2_FILE },
        { route: "/pricing-v3", file: V3_FILE },
      ],
      frames: 3,
      views: 1,
    },
  });
  // v3's plan lists it first, then v2.
  const v3 = (await plan("v3")) as { plan: { n: number; trashed: { file: string }[] } };
  assert.deepEqual(
    [v3.plan.n, v3.plan.trashed.map((entry) => entry.file)],
    [3, [V3_FILE, V2_FILE]],
  );
  assert.deepEqual(trashed, [], "a plan moves nothing");
  assert.ok(snapshots.length > 0);
});

test("5c: a frame that isn't a direction is not-direction; a missing frame is not-found", async (t) => {
  const { plan, adopt } = await adoptFixture(t);
  assert.deepEqual(await plan("app-1"), { error: "not-direction" });
  assert.deepEqual(
    await plan("view"),
    { error: "not-direction" },
    "a view of the original isn't a direction",
  );
  assert.deepEqual(
    await plan("v2b"),
    { error: "not-direction" },
    "a /pricing-v2 frame outside the set isn't one either",
  );
  assert.deepEqual(await plan("nope"), { error: "not-found" });
  assert.deepEqual(await adopt({ frameId: "nope" }), { error: "not-found" });
});

test("5c: each S249 refusal, in order, writes and trashes nothing", async (t) => {
  const big = Buffer.alloc(DESIGN_SOURCE_MAX_BYTES + 1, 0x20);
  const next = (route: string) =>
    `export default function Page() {\n  return <h1>${route}</h1>;\n}\n`;
  const nextSet = (frames: DesignFrame[]) => frames.filter((frame) => frame.id !== "v3");
  const eightBig = Object.fromEntries(
    [2, 3, 4, 5, 6, 7, 8, 9].map((n) => [
      `src/routes/pricing-v${n}.tsx`,
      tanstackPage(`/pricing-v${n}`, `v${n}`, 470 * 1024),
    ]),
  );
  const eightFrames = (frames: DesignFrame[]) => [
    ...frames.filter((frame) => frame.id !== "v3"),
    ...[3, 4, 5, 6, 7, 8, 9].map((n) =>
      pageApp({
        id: `v${n}`,
        route: `/pricing-v${n}`,
        title: `/pricing-v${n}`,
        variantOf: "app-1",
        x: 700 * n,
        y: 1000,
      }),
    ),
  ];
  const cases: Array<{
    name: string;
    files?: Record<string, string | Buffer>;
    frames?: (frames: DesignFrame[]) => DesignFrame[];
    framework?: DesignAppsSnapshot["candidates"][number]["framework"] | null;
    setup?: (workspace: string) => Promise<void>;
    want: string;
    /** UI m5: the page path or file the refusal names. */
    at?: { route?: string; file?: string };
  }> = [
    {
      name: "locked: a locked direction frame on another page",
      frames: (frames) =>
        frames.map((frame) => (frame.id === "v2b" ? { ...frame, locked: true } : frame)),
      want: "locked",
    },
    {
      name: "locked: the original",
      frames: (frames) =>
        frames.map((frame) => (frame.id === "app-1" ? { ...frame, locked: true } : frame)),
      want: "locked",
    },
    {
      name: "locked: the set's group",
      frames: (frames) =>
        frames.map((frame) => (frame.id === "g" ? { ...frame, locked: true } : frame)),
      want: "locked",
    },
    {
      name: "locked comes before a missing file",
      files: { [ORIGINAL_FILE]: PRICING, [V2_FILE]: PRICING_V2 },
      frames: (frames) =>
        frames.map((frame) => (frame.id === "v3" ? { ...frame, locked: true } : frame)),
      want: "locked",
    },
    { name: "config-router", framework: null, want: "config-router" },
    {
      name: "no-file: a direction page with no owner",
      files: { [ORIGINAL_FILE]: PRICING, [V2_FILE]: PRICING_V2 },
      want: "no-file",
      at: { route: "/pricing-v3" },
    },
    {
      name: "several-files: a direction page with two owners",
      files: { ...ADOPT_FILES, "src/routes/pricing-v3/route.tsx": PRICING_V3 },
      want: "several-files",
      at: { route: "/pricing-v3" },
    },
    {
      name: "convention: the adopted direction in another kind of route file",
      framework: "next",
      files: {
        "app/pricing/page.tsx": next("/pricing"),
        "pages/pricing-v2.tsx": next("/pricing-v2"),
      },
      frames: nextSet,
      want: "convention",
    },
    {
      name: "special-files: the direction's own folder has a layout",
      framework: "next",
      files: {
        "app/pricing/page.tsx": next("/pricing"),
        "app/pricing-v2/page.tsx": next("/pricing-v2"),
        "app/pricing-v2/layout.tsx": next("layout"),
      },
      frames: nextSet,
      want: "special-files",
    },
    {
      name: "not-regular: a hard-linked direction that isn't adopted",
      setup: (workspace) =>
        fs.link(path.join(workspace, V3_FILE), path.join(workspace, "linked.tsx")),
      want: "not-regular",
      at: { file: V3_FILE },
    },
    {
      name: "too-large: a direction over the cap",
      files: { ...ADOPT_FILES, [V3_FILE]: big },
      want: "too-large",
      at: { file: V3_FILE },
    },
    {
      name: "relative-imports: a folder direction importing its own sibling",
      files: {
        [ORIGINAL_FILE]: PRICING,
        "src/routes/pricing-v2/route.tsx": `import Card from "./-card";\n${PRICING_V2}`,
        "src/routes/pricing-v2/-card.tsx": "",
        [V3_FILE]: PRICING_V3,
      },
      want: "relative-imports",
    },
    {
      name: "not-regular comes before relative-imports: the read is before adoptedBytes",
      files: {
        [ORIGINAL_FILE]: PRICING,
        "src/routes/pricing-v2/route.tsx": `import Card from "./-card";\n${PRICING_V2}`,
        "src/routes/pricing-v2/-card.tsx": "",
        [V3_FILE]: PRICING_V3,
      },
      setup: (workspace) =>
        fs.link(
          path.join(workspace, "src/routes/pricing-v2/route.tsx"),
          path.join(workspace, "linked.tsx"),
        ),
      want: "not-regular",
      at: { file: "src/routes/pricing-v2/route.tsx" },
    },
    {
      name: "route-literal: a direction naming another route",
      files: { ...ADOPT_FILES, [V2_FILE]: PRICING_V2.replace("'/pricing-v2'", "'/blog'") },
      want: "route-literal",
    },
    {
      name: "too-large: the total kept past 4 MiB",
      files: { [ORIGINAL_FILE]: PRICING, ...eightBig },
      frames: eightFrames,
      want: "too-large",
    },
  ];
  for (const entry of cases) {
    const spy = refusingFs();
    const fx = await adoptFixture(t, {
      files: entry.files ?? ADOPT_FILES,
      pageFs: spy.pageFs,
      ...(entry.framework !== undefined ? { framework: entry.framework } : {}),
      ...(entry.frames ? { frames: entry.frames(adoptSet()) } : {}),
    });
    await entry.setup?.(fx.workspace);
    assert.deepEqual(
      await fx.plan(),
      { error: entry.want, ...entry.at },
      `${entry.name}: the plan`,
    );
    const expect = { original: ORIGINAL_FILE, trashed: [V2_FILE] };
    assert.deepEqual(
      await fx.adopt({ expect }),
      { error: entry.want, ...entry.at },
      `${entry.name}: Adopt`,
    );
    assert.deepEqual(
      [spy.touched, fx.trashed, fx.adoptedEvents],
      [[], [], []],
      `${entry.name}: nothing written or trashed`,
    );
    for (const [file, bytes] of Object.entries(entry.files ?? ADOPT_FILES)) {
      assert.ok(
        (await fs.readFile(path.join(fx.workspace, file))).equals(Buffer.from(bytes)),
        `${entry.name}: ${file} unchanged`,
      );
    }
  }
});

test("5c: flag off, a read-only workspace, a Bot chat and no Trash each answer unavailable or read-only and read no file", async (t) => {
  const chats: Record<string, DesignCanvasChat> = {
    "chat-1": { id: "chat-1", workspaceId: "workspace-1", designMode: true },
    "bot-chat": { id: "bot-chat", workspaceId: "workspace-1", designMode: true, botId: "bot-1" },
  };
  for (const entry of [
    { name: "flag off", options: { live: false }, want: "unavailable" },
    { name: "no Trash", options: { trash: false }, want: "unavailable" },
    { name: "read-only", options: {}, permission: "read-only" as const, want: "read-only" },
    { name: "no permission", options: {}, permission: "none" as const, want: "read-only" },
  ]) {
    const spy = countingFs();
    const fx = await adoptFixture(t, { ...entry.options, pageFs: spy.pageFs, chats });
    if (entry.permission) fx.access.permission = entry.permission;
    assert.deepEqual(await fx.plan(), { error: entry.want }, entry.name);
    assert.deepEqual(await fx.adopt(), { error: entry.want }, entry.name);
    assert.deepEqual(
      [spy.seen, fx.snapshots, fx.trashed, fx.adoptedEvents],
      [[], [], [], []],
      `${entry.name}: nothing read`,
    );
  }
  const spy = countingFs();
  const bot = await adoptFixture(t, { pageFs: spy.pageFs, chats });
  await assert.rejects(
    bot.invoke("designCanvas:appAdoptPlan", "bot-chat", { frameId: "v2" }),
    /not available/u,
  );
  await assert.rejects(
    bot.invoke("designCanvas:appAdopt", "bot-chat", {
      frameId: "v2",
      workspaceId: "workspace-1",
      expect: EXPECT_V2,
    }),
    /not available/u,
  );
  assert.deepEqual([spy.seen, bot.snapshots, bot.trashed], [[], [], []]);
});

test("5c: Adopt v2 puts v2's code in pricing.tsx in place, trashes v2 and v3, takes their frames off every page, and keeps the original and its view", async (t) => {
  const fx = await adoptFixture(t);
  const originalPath = path.join(fx.workspace, ORIGINAL_FILE);
  await fs.chmod(originalPath, 0o600);
  const inode = (await fs.stat(originalPath)).ino;
  const answer = (await fx.adopt()) as {
    adopted: { original: string; trashed: string[] };
    originalFrameId: string;
    removed: string[];
    revision: number;
    n: number;
  };
  assert.deepEqual(
    { ...answer, removed: [...answer.removed].sort() },
    {
      adopted: { original: ORIGINAL_FILE, trashed: [V2_FILE, V3_FILE] },
      originalFrameId: "app-1",
      removed: ["v2", "v2b", "v3"],
      revision: answer.revision,
      n: 2,
    },
  );
  assert.equal(
    await fx.read(ORIGINAL_FILE),
    ADOPTED_V2,
    "v2's bytes with the route literal rewritten",
  );
  const stat = await fs.stat(originalPath);
  assert.deepEqual(
    [stat.ino, stat.mode & 0o777],
    [inode, 0o600],
    "the same file, written in place, with its mode",
  );
  assert.deepEqual(
    fx.trashed,
    [path.join(fx.workspace, V2_FILE), path.join(fx.workspace, V3_FILE)],
    "in plan order",
  );
  assert.deepEqual([await fx.read(V2_FILE), await fx.read(V3_FILE)], [null, null]);
  await assertNothingDeleted(fx, { [V2_FILE]: PRICING_V2, [V3_FILE]: PRICING_V3 });

  const doc = (await fx.invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  assert.equal(doc.revision, answer.revision);
  assert.deepEqual(doc.frames.map((frame) => frame.id).sort(), ["app-1", "g", "view"]);
  const group = doc.frames.find((frame) => frame.id === "g")!;
  const view = doc.frames.find((frame) => frame.id === "view")!;
  assert.ok(
    group.x <= 0 && group.x + group.w >= view.x + view.w,
    "the set's group still holds the original and its view",
  );
  assert.ok(group.w < 2400, "and shrank to them, though the person made it");
  assert.deepEqual(fx.adoptedEvents, [1], "onDirectionAdopted ran once");
});

test("5c: Adopt broadcasts the person step app-adopt:<rev> and focuses the original", async (t) => {
  const fx = await adoptFixture(t);
  const answer = (await fx.adopt()) as { revision: number };
  assert.equal(fx.broadcasts[fx.broadcasts.length - 1]?.step, `app-adopt:${answer.revision}`);
  const focus = fx.focusSent[fx.focusSent.length - 1]?.request as {
    frameIds: string[];
    own?: boolean;
    pageId: string;
  };
  assert.deepEqual([focus.frameIds, focus.own, focus.pageId], [["app-1"], true, "page-1"]);
});

test("5c: expect that differs from main's plan, or lists the right files in another order, is changed with the new plan and touches nothing", async (t) => {
  const fx = await adoptFixture(t);
  const fresh = ((await fx.plan()) as { plan: unknown }).plan;
  for (const expect of [
    { original: ORIGINAL_FILE, trashed: [V3_FILE, V2_FILE] },
    { original: ORIGINAL_FILE, trashed: [V2_FILE] },
    { original: "src/routes/about.tsx", trashed: [V2_FILE, V3_FILE] },
  ]) {
    assert.deepEqual(
      await fx.adopt({ expect }),
      { error: "changed", plan: fresh },
      JSON.stringify(expect),
    );
  }
  assert.deepEqual([fx.trashed, fx.adoptedEvents], [[], []]);
  assert.equal(await fx.read(ORIGINAL_FILE), PRICING);
  assert.deepEqual(await fx.frameIds(), ["app-1", "g", "v2", "v2b", "v3", "view"]);
});

test("5c: a workspaceId the chat has left is moved, and reads nothing", async (t) => {
  const spy = countingFs();
  const fx = await adoptFixture(t, { pageFs: spy.pageFs });
  assert.deepEqual(await fx.adopt({ workspaceId: "workspace-2" }), { error: "moved" });
  assert.deepEqual([spy.seen, fx.snapshots, fx.trashed], [[], [], []]);
});

test("5c: v2 edited on disk between the plan and the lock is changed with a plan, and nothing moves", async (t) => {
  const fx = await adoptFixture(t);
  const edited = PRICING_V2.replace("Bolder", "Boldest");
  beforeNextUpdate(fx.store, () => fs.writeFile(path.join(fx.workspace, V2_FILE), edited));
  const answer = (await fx.adopt()) as { error: string; plan?: { trashed: { file: string }[] } };
  assert.equal(answer.error, "changed");
  assert.deepEqual(
    answer.plan?.trashed.map((entry) => entry.file),
    [V2_FILE, V3_FILE],
    "every changed carries a fresh plan",
  );
  assert.deepEqual([fx.trashed, fx.adoptedEvents], [[], []]);
  assert.deepEqual(
    [await fx.read(ORIGINAL_FILE), await fx.read(V2_FILE), await fx.read(V3_FILE)],
    [PRICING, edited, PRICING_V3],
  );
  assert.deepEqual(await fx.frameIds(), ["app-1", "g", "v2", "v2b", "v3", "view"]);
});

test("5c: a direction removed from the canvas, or a new /pricing-v4 joining the set, between the plan and the update is changed with the new plan, and no file moves", async (t) => {
  const removed = await adoptFixture(t);
  beforeNextUpdate(removed.store, () =>
    changeFrames(removed.store, (frames) => frames.filter((frame) => frame.id !== "v3")).then(
      () => undefined,
    ),
  );
  // The re-plan runs after the update settles, outside the store's chain: a deadlock would never answer.
  const answer = await settledWithin(
    removed.adopt() as Promise<{
      error: string;
      plan?: { trashed: { file: string }[]; frames: number };
    }>,
    5000,
  );
  assert.notEqual(answer, "pending", "the store didn't deadlock");
  const changed = answer as {
    error: string;
    plan?: { trashed: { file: string }[]; frames: number };
  };
  assert.deepEqual(
    [changed.error, changed.plan?.trashed.map((entry) => entry.file), changed.plan?.frames],
    ["changed", [V2_FILE], 2],
  );
  assert.deepEqual([removed.trashed, removed.adoptedEvents], [[], []]);
  assert.equal(await removed.read(ORIGINAL_FILE), PRICING);

  const joined = await adoptFixture(t, {
    files: { ...ADOPT_FILES, "src/routes/pricing-v4.tsx": tanstackPage("/pricing-v4", "v4") },
  });
  beforeNextUpdate(joined.store, () =>
    seedFrames(
      joined.store,
      pageApp({
        id: "v4",
        route: "/pricing-v4",
        title: "/pricing-v4",
        variantOf: "app-1",
        x: 2800,
        y: 1000,
      }),
    ),
  );
  const grown = (await joined.adopt()) as { error: string; plan?: { trashed: { file: string }[] } };
  assert.deepEqual(
    [grown.error, grown.plan?.trashed.map((entry) => entry.file)],
    ["changed", [V2_FILE, V3_FILE, "src/routes/pricing-v4.tsx"]],
  );
  assert.deepEqual([joined.trashed, joined.adoptedEvents], [[], []]);
  assert.equal(await joined.read(ORIGINAL_FILE), PRICING);
});

test("5c: a changed whose new state refuses (the direction frame was locked meanwhile) answers locked, not changed", async (t) => {
  const fx = await adoptFixture(t);
  beforeNextUpdate(fx.store, () =>
    changeFrames(fx.store, (frames) =>
      frames.map((frame) => (frame.id === "v2b" ? { ...frame, locked: true } : frame)),
    ).then(() => undefined),
  );
  assert.deepEqual(await fx.adopt(), { error: "locked" });
  // And through the re-plan: a direction retargeted away and v3 locked at once.
  const other = await adoptFixture(t);
  beforeNextUpdate(other.store, () =>
    changeFrames(other.store, (frames) =>
      frames.map((frame) =>
        frame.id === "v2"
          ? { ...frame, route: "/pricing-v3" }
          : frame.id === "v3"
            ? { ...frame, locked: true }
            : frame,
      ),
    ).then(() => undefined),
  );
  assert.deepEqual(await other.adopt(), { error: "locked" });
  assert.deepEqual([fx.trashed, other.trashed], [[], []]);
});

test("5c: a re-plan after the chat moved answers moved, and reads nothing", async (t) => {
  const chats: Record<string, DesignCanvasChat> = {
    "chat-1": { id: "chat-1", workspaceId: "workspace-1", designMode: true },
  };
  const spy = countingFs();
  const fx = await adoptFixture(t, { chats, pageFs: spy.pageFs });
  beforeNextUpdate(fx.store, async () => {
    await changeFrames(fx.store, (frames) => frames.filter((frame) => frame.id !== "v3"));
    chats["chat-1"] = { id: "chat-1", workspaceId: "workspace-2", designMode: true };
    spy.seen.length = 0;
  });
  assert.deepEqual(await fx.adopt(), { error: "moved" });
  assert.deepEqual(spy.seen, [], "the re-plan read nothing");
  assert.deepEqual(fx.trashed, []);
});

test("5c: an Adopt while design mode turns off between the plan and beforeWrite is unavailable and touches nothing", async (t) => {
  const chats: Record<string, DesignCanvasChat> = {
    "chat-1": { id: "chat-1", workspaceId: "workspace-1", designMode: true },
  };
  const fx = await adoptFixture(t, { chats });
  beforeNextUpdate(fx.store, async () => {
    chats["chat-1"] = { id: "chat-1", workspaceId: "workspace-1" };
  });
  assert.deepEqual(await fx.adopt(), { error: "unavailable" });
  assert.deepEqual([fx.trashed, fx.adoptedEvents], [[], []]);
  assert.equal(await fx.read(ORIGINAL_FILE), PRICING);
  assert.deepEqual(await fx.frameIds(), ["app-1", "g", "v2", "v2b", "v3", "view"]);
});

test("5c: the original grown past the 4 MiB total between the plan and the lock refuses too-large with nothing written", async (t) => {
  const numbers = [2, 3, 4, 5, 6, 7, 8];
  const files = Object.fromEntries([
    [ORIGINAL_FILE, PRICING],
    ...numbers.map((n) => [
      `src/routes/pricing-v${n}.tsx`,
      tanstackPage(`/pricing-v${n}`, `v${n}`, 450 * 1024),
    ]),
  ]);
  const frames = [
    ...adoptSet().filter((frame) => frame.id !== "v3"),
    ...numbers.slice(1).map((n) =>
      pageApp({
        id: `v${n}`,
        route: `/pricing-v${n}`,
        title: `/pricing-v${n}`,
        variantOf: "app-1",
        x: 700 * n,
        y: 1000,
      }),
    ),
  ];
  const fx = await adoptFixture(t, { files, frames });
  const expect = {
    original: ORIGINAL_FILE,
    trashed: numbers.map((n) => `src/routes/pricing-v${n}.tsx`),
  };
  assert.ok("plan" in ((await fx.plan()) as object), "within the total at the plan");
  const grown = tanstackPage("/pricing", "Pricing", 500 * 1024);
  beforeNextUpdate(fx.store, () => fs.writeFile(path.join(fx.workspace, ORIGINAL_FILE), grown));
  assert.deepEqual(await fx.adopt({ expect }), { error: "too-large" });
  assert.equal(await fx.read(ORIGINAL_FILE), grown);
  assert.deepEqual([fx.trashed, fx.adoptedEvents], [[], []]);
});

test("5c: the second Trash throwing rolls back: pricing.tsx has its old bytes, v2 is written back, v3 never moved, no event", async (t) => {
  const fx = await adoptFixture(t, {
    trashHook: (_absolute, count) => {
      if (count === 2) throw new Error("The Trash is full.");
    },
  });
  assert.deepEqual(await fx.adopt(), { error: "io" });
  assert.deepEqual(
    [await fx.read(ORIGINAL_FILE), await fx.read(V2_FILE), await fx.read(V3_FILE)],
    [PRICING, PRICING_V2, PRICING_V3],
  );
  assert.deepEqual(fx.trashed, [path.join(fx.workspace, V2_FILE)], "v3 never moved");
  await assertNothingDeleted(fx, { [V2_FILE]: PRICING_V2, [V3_FILE]: PRICING_V3 });
  assert.deepEqual(fx.adoptedEvents, []);
  assert.deepEqual(
    await fx.frameIds(),
    ["app-1", "g", "v2", "v2b", "v3", "view"],
    "the canvas is unchanged",
  );
});

test("5c: a direction file that can't be written back is named in unrestored", async (t) => {
  const stranger = "export default () => 'someone else';\n";
  const fx = await adoptFixture(t, {
    trashHook: async (_absolute, count) => {
      if (count !== 2) return;
      // Something new at v2's path, after v2 went to the Trash: the rollback's wx write must not replace it.
      await fs.writeFile(path.join(fx.workspace, V2_FILE), stranger);
      throw new Error("The Trash is full.");
    },
  });
  assert.deepEqual(await fx.adopt(), { error: "io", unrestored: [V2_FILE] });
  assert.deepEqual(
    [await fx.read(ORIGINAL_FILE), await fx.read(V2_FILE), await fx.read(V3_FILE)],
    [PRICING, stranger, PRICING_V3],
  );
  await assertNothingDeleted(fx, { [V2_FILE]: PRICING_V2, [V3_FILE]: PRICING_V3 });
  assert.deepEqual(fx.adoptedEvents, []);
});

test("5c: the canvas write failing after beforeWrite rolls back under new locks", async (t) => {
  const fx = await adoptFixture(t);
  canvasWriteFails(fx.store);
  const answer = await settledWithin(fx.adopt(), 5000);
  assert.deepEqual(answer, { error: "io" }, "answered, so no lock was waited on twice");
  assert.deepEqual(
    [await fx.read(ORIGINAL_FILE), await fx.read(V2_FILE), await fx.read(V3_FILE)],
    [PRICING, PRICING_V2, PRICING_V3],
  );
  assert.equal(fx.trashed.length, 2, "both had moved before the canvas write");
  await assertNothingDeleted(fx, { [V2_FILE]: PRICING_V2, [V3_FILE]: PRICING_V3 });
  assert.deepEqual(fx.adoptedEvents, []);
  assert.deepEqual(await fx.frameIds(), ["app-1", "g", "v2", "v2b", "v3", "view"]);
});

test("5c: a canvas write failing after beforeWrite leaves an original edited meanwhile alone, naming it in unrestored", async (t) => {
  const fx = await adoptFixture(t);
  const edited = "export default () => 'an editor saved this';\n";
  const internals = fx.store as unknown as {
    update: (
      chatId: unknown,
      mutate: unknown,
      options?: { beforeWrite?: () => Promise<void> },
    ) => Promise<unknown>;
  };
  const update = internals.update.bind(fx.store);
  internals.update = async (chatId, mutate, options) => {
    internals.update = update;
    return update(chatId, mutate, {
      ...options,
      beforeWrite: async () => {
        await options?.beforeWrite?.();
        await fs.writeFile(path.join(fx.workspace, ORIGINAL_FILE), edited);
        throw new Error("The disk is full.");
      },
    });
  };
  assert.deepEqual(await fx.adopt(), { error: "io", unrestored: [ORIGINAL_FILE] });
  assert.deepEqual(
    [await fx.read(ORIGINAL_FILE), await fx.read(V2_FILE), await fx.read(V3_FILE)],
    [edited, PRICING_V2, PRICING_V3],
  );
  await assertNothingDeleted(fx, { [V2_FILE]: PRICING_V2, [V3_FILE]: PRICING_V3 });
  assert.deepEqual(fx.adoptedEvents, []);
});

test("5c: the original's write throwing after its first byte restores before through the same handle; no lock is taken twice", async (t) => {
  const failing = { armed: true };
  const fx = await adoptFixture(t, {
    extraDeps: {
      pageRewrite: {
        handleWrite: (real) => async (buffer, offset, length, position) => {
          if (!failing.armed) return real(buffer, offset, length, position);
          failing.armed = false;
          // Some bytes reach the file (ones no page has, so a missing restore shows), then the disk fails.
          const torn = Buffer.alloc(length, 0x2a);
          await real(torn, 0, Math.max(1, Math.floor(length / 2)), position);
          throw Object.assign(new Error("The disk is full."), { code: "ENOSPC" });
        },
      },
    },
  });
  const answer = await settledWithin(fx.adopt(), 5000);
  assert.deepEqual(answer, { error: "io" }, "answered, so the restore didn't wait on its own lock");
  assert.equal(failing.armed, false, "the write did fail part-way");
  assert.equal(await fx.read(ORIGINAL_FILE), PRICING, "before, whole, with no tail of v2's bytes");
  assert.deepEqual([fx.trashed, fx.adoptedEvents], [[], []]);
  await assertNothingDeleted(fx, { [V2_FILE]: PRICING_V2, [V3_FILE]: PRICING_V3 });
});

test("5c: then ⌘Z, a save showing the frames, writes everything back; ⇧⌘Z with redoneRoutes adopts again; neither sends the event", async (t) => {
  const fx = await adoptFixture(t);
  const before = (await fx.invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  const adopted = (await fx.adopt()) as { revision: number };
  const after = (await fx.invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  assert.equal(
    ((await fx.invoke("designCanvas:save", "chat-1", before, adopted.revision)) as { ok: boolean })
      .ok,
    true,
  );
  await eventually(
    async () =>
      (await fx.read(ORIGINAL_FILE)) === PRICING && (await fx.read(V3_FILE)) === PRICING_V3,
    "the undo put every file back",
  );
  assert.equal(await fx.read(V2_FILE), PRICING_V2);
  await eventually(async () => fx.outcomes.length > 0, "the undo reported");
  assert.deepEqual(fx.outcomes, [
    { chatId: "chat-1", file: ORIGINAL_FILE, n: 2, done: "adopt-undo" },
  ]);

  const latest = (await fx.invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  const redoneRoutes = [
    appRouteKey(".", "/pricing-v2"),
    appRouteKey(".", "/pricing-v3"),
    appRouteKey(".", "/pricing-v2?plan=pro"),
  ];
  assert.equal(
    (
      (await fx.invoke("designCanvas:save", "chat-1", after, latest.revision, {
        redoneRoutes,
      })) as { ok: boolean }
    ).ok,
    true,
  );
  await eventually(
    async () => (await fx.read(ORIGINAL_FILE)) === ADOPTED_V2 && (await fx.read(V3_FILE)) === null,
    "the redo adopted again",
  );
  assert.equal(await fx.read(V2_FILE), null);
  await eventually(async () => fx.outcomes.length > 1, "the redo reported");
  assert.deepEqual(fx.outcomes[1], {
    chatId: "chat-1",
    file: ORIGINAL_FILE,
    n: 2,
    done: "adopt-redo",
  });
  assert.deepEqual(fx.adoptedEvents, [1], "only the Adopt itself was counted");
});

test("5c: an editor's save of the original between the plan and the lock is what Adopt records, so ⌘Z puts it back", async (t) => {
  const fx = await adoptFixture(t);
  const edited = PRICING.replace("Pricing</h1>", "Pricing, saved by an editor</h1>");
  beforeNextUpdate(fx.store, () => fs.writeFile(path.join(fx.workspace, ORIGINAL_FILE), edited));
  const before = (await fx.invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  const adopted = (await fx.adopt()) as { revision: number };
  assert.equal(await fx.read(ORIGINAL_FILE), ADOPTED_V2);
  await fx.invoke("designCanvas:save", "chat-1", before, adopted.revision);
  await eventually(
    async () => (await fx.read(ORIGINAL_FILE)) === edited,
    "the undo put the editor's bytes back",
  );
});

test("5c: malformed requests throw and read nothing", async (t) => {
  const spy = countingFs();
  const fx = await adoptFixture(t, { pageFs: spy.pageFs });
  const adoptRequests: unknown[] = [
    null,
    [],
    "v2",
    { frameId: "v2", workspaceId: "workspace-1" },
    { frameId: "v2", workspaceId: "workspace-1", expect: null },
    {
      frameId: "v2",
      workspaceId: "workspace-1",
      expect: { original: ORIGINAL_FILE, trashed: V2_FILE },
    },
    { frameId: "v2", workspaceId: "workspace-1", expect: { original: ORIGINAL_FILE, trashed: [] } },
    {
      frameId: "v2",
      workspaceId: "workspace-1",
      expect: { original: ORIGINAL_FILE, trashed: Array.from({ length: 9 }, () => V2_FILE) },
    },
    {
      frameId: "v2",
      workspaceId: "workspace-1",
      expect: { original: ORIGINAL_FILE, trashed: [V2_FILE, 3] },
    },
    { frameId: "v2", workspaceId: "workspace-1", expect: { original: 1, trashed: [V2_FILE] } },
    { frameId: "v2", workspaceId: "../escape", expect: EXPECT_V2 },
    { frameId: "v2", expect: EXPECT_V2 },
    { frameId: "", workspaceId: "workspace-1", expect: EXPECT_V2 },
    { frameId: "x".repeat(129), workspaceId: "workspace-1", expect: EXPECT_V2 },
  ];
  for (const request of adoptRequests) {
    await assert.rejects(
      fx.invoke("designCanvas:appAdopt", "chat-1", request),
      /Adopt request/u,
      JSON.stringify(request)?.slice(0, 80),
    );
  }
  for (const request of [null, [], {}, { frameId: 7 }, { frameId: "" }]) {
    await assert.rejects(
      fx.invoke("designCanvas:appAdoptPlan", "chat-1", request),
      /Adopt request/u,
      JSON.stringify(request),
    );
  }
  assert.deepEqual([spy.seen, fx.snapshots, fx.trashed], [[], [], []]);
});

test("5c: a plan read waits for another Adopt's locks, so it never sees a half-written original", async (t) => {
  // The ledger's undo of an Adopt holds every file's lock; it pauses just before it writes the original back.
  const pause: { armed: boolean; reached?: () => void; release?: () => void } = { armed: false };
  const fx = await adoptFixture(t, {
    extraDeps: {
      pageRewrite: {
        race: {
          beforeWrite: async () => {
            if (!pause.armed) return;
            pause.armed = false;
            await new Promise<void>((resolve) => {
              pause.release = resolve;
              pause.reached?.();
            });
          },
        },
      },
    },
  });
  const before = (await fx.invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  const adopted = (await fx.adopt()) as { revision: number };
  const reached = new Promise<void>((resolve) => (pause.reached = resolve));
  pause.armed = true;
  await fx.invoke("designCanvas:save", "chat-1", before, adopted.revision);
  await reached;
  // The undo has written v2 and v3 back, and the original still holds v2's code.
  assert.equal(await fx.read(ORIGINAL_FILE), ADOPTED_V2);
  const planned = fx.plan() as Promise<{ plan?: { trashed: { file: string }[] } }>;
  assert.equal(await settledWithin(planned, 200), "pending", "the plan waits for the undo's locks");
  pause.release!();
  const answer = await planned;
  assert.deepEqual(
    answer.plan?.trashed.map((entry) => entry.file),
    [V2_FILE, V3_FILE],
  );
  assert.equal(await fx.read(ORIGINAL_FILE), PRICING);
});

test("5c: adopt ledger background undo/redo runs inside trackBackgroundWork so shutdown drains it before flushing", async (t) => {
  const pause: { armed: boolean; reached?: () => void; release?: () => void } = { armed: false };
  const timeline: string[] = [];
  const views = new DesignCanvasViews();
  const flushSpy = {
    flush: async (options?: { drainBudgetMs?: number }) => {
      if (options?.drainBudgetMs !== 0) timeline.push("final-flush");
      await views.flush(options);
    },
  };
  const loader = createDesignCanvasLoader({
    loadModule: async () => ({ designCanvasViews: flushSpy }),
    peekRegistered: () => ({ designCanvasViews: flushSpy }),
  });

  const fx = await adoptFixture(t, {
    extraDeps: {
      trackBackgroundWork: (work) => loader.track(work),
      pageRewrite: {
        race: {
          beforeWrite: async () => {
            if (!pause.armed) return;
            pause.armed = false;
            await new Promise<void>((resolve) => {
              pause.release = resolve;
              pause.reached?.();
            });
          },
        },
      },
    },
  });

  const before = (await fx.invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  const adopted = (await fx.adopt()) as { revision: number };
  const reached = new Promise<void>((resolve) => (pause.reached = resolve));
  pause.armed = true;
  // designCanvas:save returns before background pageLedger.reconcile finishes restoring the original file.
  await fx.invoke("designCanvas:save", "chat-1", before, adopted.revision);
  await reached;

  assert.equal(loader.beginShutdown(), true);
  const shutdownPromise = loader.flushForShutdown({ drainBudgetMs: 1_000 });
  await new Promise<void>((resolve) => setImmediate(resolve));
  assert.deepEqual(
    [...timeline],
    [],
    "shutdown must wait for the background adopt undo ledger reconciliation before final flush",
  );

  timeline.push("released");
  pause.release!();
  assert.equal(await shutdownPromise, true);
  assert.deepEqual(timeline, ["released", "final-flush"]);
  assert.equal(await fx.read(ORIGINAL_FILE), PRICING);
  assert.equal(await fx.read(V2_FILE), PRICING_V2);
  assert.equal(await fx.read(V3_FILE), PRICING_V3);
});

test("5c: a plan whose direction file vanished under the locks answers not-found when its frame is gone too, else no-file", async (t) => {
  for (const frameGone of [true, false]) {
    const state: { armed: boolean; fx?: Awaited<ReturnType<typeof adoptFixture>> } = {
      armed: false,
    };
    const fx = await adoptFixture(t, {
      pageFs: {
        lstat: async (target: string) => {
          const current = state.fx;
          if (state.armed && current && target === path.join(current.workspace, V2_FILE)) {
            // Another window's Trash of v2 lands after the walk, while this plan reads under the locks.
            state.armed = false;
            await fs.rename(target, path.join(current.trashDir, "elsewhere.tsx"));
            if (frameGone)
              await changeFrames(current.store, (frames) =>
                frames.filter((frame) => frame.id !== "v2"),
              );
          }
          return fs.lstat(target);
        },
      },
    });
    state.fx = fx;
    state.armed = true;
    assert.deepEqual(
      await fx.plan(),
      frameGone ? { error: "not-found" } : { error: "no-file", file: V2_FILE },
      `frame gone: ${frameGone}`,
    );
  }
});

// ---- designCanvas:elementSource (design mode v2 Phase 4a, S120, S143) ----

async function elementSourceFixture(
  t: TestContext,
  options: {
    live?: boolean;
    chats?: Record<string, DesignCanvasChat>;
    errors?: DesignAppFrameErrors;
    beforeRoot?: { next: (() => Promise<void>) | null };
  } = {},
) {
  const workspace = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-element-source-handler-"));
  t.after(() => fs.rm(workspace, { recursive: true, force: true }));
  await fs.mkdir(path.join(workspace, "web", "src"), { recursive: true });
  await fs.writeFile(path.join(workspace, "web", "src", "Pricing.tsx"), "a\nb\nc\nd\n");
  await fs.mkdir(path.join(workspace, "design"), { recursive: true });
  await fs.writeFile(path.join(workspace, "design", "hero.html"), "<h1>Hero</h1>\n<p>x</p>\n");
  const page: DesignFrame = {
    id: "page-frame",
    kind: "file",
    title: "Hero",
    path: "design/hero.html",
    x: 0,
    y: 0,
    w: 100,
    h: 100,
    pageId: "page-1",
    createdBy: "person",
  };
  const hold = options.beforeRoot;
  const result = await fixture(t, {
    roots: { "workspace-1": workspace },
    ...(hold
      ? {
          workspaceRoot: async (chat: DesignCanvasChat) => {
            const next = hold.next;
            hold.next = null;
            if (next) await next();
            return chat.workspaceId === "workspace-1" ? workspace : null;
          },
        }
      : {}),
    ...(options.chats ? { chats: options.chats } : {}),
    appFrames: {
      enabled: () => options.live ?? true,
      registry: () => null,
      apps: {
        snapshot: async (workspaceId): Promise<DesignAppsSnapshot> => ({
          workspaceId,
          target: "single",
          apps: [],
          candidates: [],
          chosen: [],
        }),
        appForOrigin: () => undefined,
      },
      ...(options.errors ? { errors: options.errors } : {}),
    },
  });
  await result.invoke(
    "designCanvas:save",
    "chat-1",
    { ...appPage, frames: [...appPage.frames, page] },
    0,
  );
  return result;
}

test("elementSource resolves an app frame's path inside its app root", async (t) => {
  const { invoke } = await elementSourceFixture(t);
  assert.deepEqual(
    await invoke("designCanvas:elementSource", "chat-1", {
      frameId: "app-1",
      path: "src/Pricing.tsx",
      line: 3,
    }),
    { path: "web/src/Pricing.tsx", line: 3 },
  );
  assert.deepEqual(
    await invoke("designCanvas:elementSource", "chat-1", {
      frameId: "app-1",
      path: "src/Pricing.tsx",
      line: 99,
    }),
    { path: "web/src/Pricing.tsx" },
  );
  assert.equal(
    await invoke("designCanvas:elementSource", "chat-1", { frameId: "app-1", path: ".env" }),
    null,
  );
  assert.equal(
    await invoke("designCanvas:elementSource", "chat-1", {
      frameId: "app-1",
      path: "src/Missing.tsx",
    }),
    null,
  );
});

test("a file frame's stamp resolves from the workspace", async (t) => {
  const { invoke } = await elementSourceFixture(t);
  assert.deepEqual(
    await invoke("designCanvas:elementSource", "chat-1", {
      frameId: "page-frame",
      path: "design/hero.html",
      line: 2,
    }),
    { path: "design/hero.html", line: 2 },
  );
});

test("an ordinary app frame's page can't widen its reach with a workspace base; a design page's stamp still resolves", async (t) => {
  const { invoke } = await elementSourceFixture(t);
  // app-1's app root is web/, which isn't a design app: a forged base stays inside it.
  assert.equal(
    await invoke("designCanvas:elementSource", "chat-1", {
      frameId: "app-1",
      path: "design/hero.html",
      line: 1,
      base: "workspace",
    }),
    null,
  );
  assert.deepEqual(
    await invoke("designCanvas:elementSource", "chat-1", {
      frameId: "page-frame",
      path: "design/hero.html",
      line: 1,
      base: "workspace",
    }),
    { path: "design/hero.html", line: 1 },
  );
});

test("elementSource answers unavailable with the flag off", async (t) => {
  const { invoke } = await elementSourceFixture(t, { live: false });
  assert.deepEqual(
    await invoke("designCanvas:elementSource", "chat-1", {
      frameId: "app-1",
      path: "src/Pricing.tsx",
    }),
    { error: "unavailable" },
  );
});

test("a frame that isn't on the chat's canvas, a note, or a malformed request refuses", async (t) => {
  const { invoke } = await elementSourceFixture(t);
  assert.deepEqual(
    await invoke("designCanvas:elementSource", "chat-1", {
      frameId: "elsewhere",
      path: "src/Pricing.tsx",
    }),
    { error: "unavailable" },
  );
  assert.deepEqual(
    await invoke("designCanvas:elementSource", "chat-1", { frameId: "n", path: "src/Pricing.tsx" }),
    { error: "unavailable" },
  );
  for (const request of [
    null,
    "x",
    { frameId: "app-1" },
    { frameId: "app-1", path: 3 },
    { frameId: "app-1", path: "src/Pricing.tsx", line: "3" },
  ]) {
    assert.deepEqual(
      await invoke("designCanvas:elementSource", "chat-1", request),
      { error: "unavailable" },
      JSON.stringify(request),
    );
  }
});

test("elementSource refuses a Bot's chat and a chat out of design mode", async (t) => {
  const { invoke } = await elementSourceFixture(t, {
    chats: {
      "chat-1": { id: "chat-1", workspaceId: "workspace-1", designMode: true },
      "chat-2": { id: "chat-2", workspaceId: "workspace-1" },
      "chat-3": { id: "chat-3", workspaceId: "workspace-1", designMode: true, botId: "bot-1" },
    },
  });
  for (const chatId of ["chat-2", "chat-3"]) {
    const answer = await invoke("designCanvas:elementSource", chatId, {
      frameId: "app-1",
      path: "src/Pricing.tsx",
    }).catch(() => ({ error: "unavailable" }));
    assert.deepEqual(answer, { error: "unavailable" }, chatId);
  }
});

// ---- designCanvas:driftChecked (design mode v2 Phase 5a, S227, N4) ----

async function driftCheckedFixture(t: TestContext, options: { live?: boolean } = {}) {
  const buckets: string[] = [];
  const result = await fixture(t, {
    chats: {
      "chat-1": { id: "chat-1", workspaceId: "workspace-1", designMode: true },
      "chat-2": { id: "chat-2", workspaceId: "workspace-1" },
      "chat-3": { id: "chat-3", workspaceId: "workspace-1", designMode: true, botId: "bot-1" },
      folderless: { id: "folderless", workspaceId: "workspace-2", designMode: true },
    },
    roots: { "workspace-1": "/work/site", "workspace-2": null },
    appFrames: {
      enabled: () => options.live ?? true,
      registry: () => null,
      apps: {
        snapshot: async (workspaceId): Promise<DesignAppsSnapshot> => ({
          workspaceId,
          target: "single",
          apps: [],
          candidates: [],
          chosen: [],
        }),
        appForOrigin: () => undefined,
      },
      onDriftChecked: (bucket) => buckets.push(bucket),
    },
  });
  return { ...result, buckets };
}

test("driftChecked reports the bucket for 0, 1, 3, 7 and 40", async (t) => {
  const { invoke, buckets } = await driftCheckedFixture(t);
  for (const count of [0, 1, 3, 7, 40])
    assert.equal(await invoke("designCanvas:driftChecked", "chat-1", { count }), undefined);
  assert.deepEqual(buckets, ["0", "1", "2-3", "4-10", "11+"]);
});

test("a non-integer, negative or over-10 000 count answers unavailable and reports nothing", async (t) => {
  const { invoke, buckets } = await driftCheckedFixture(t);
  for (const request of [
    { count: 1.5 },
    { count: -1 },
    { count: 10_001 },
    { count: "3" },
    { count: Number.NaN },
    {},
    null,
    { count: 3, token: "colors.primary" },
  ]) {
    assert.deepEqual(
      await invoke("designCanvas:driftChecked", "chat-1", request),
      { error: "unavailable" },
      JSON.stringify(request),
    );
  }
  assert.equal(await invoke("designCanvas:driftChecked", "chat-1", { count: 10_000 }), undefined);
  assert.deepEqual(buckets, ["11+"]);
});

test("driftChecked with the flag off, for a Bot, folderless or missing chat, or a chat not in design mode answers unavailable", async (t) => {
  const off = await driftCheckedFixture(t, { live: false });
  assert.deepEqual(await off.invoke("designCanvas:driftChecked", "chat-1", { count: 1 }), {
    error: "unavailable",
  });
  assert.deepEqual(off.buckets, []);
  const { invoke, buckets } = await driftCheckedFixture(t);
  for (const chatId of ["chat-2", "chat-3", "folderless", "missing"]) {
    assert.deepEqual(
      await invoke("designCanvas:driftChecked", chatId, { count: 1 }),
      { error: "unavailable" },
      chatId,
    );
  }
  assert.deepEqual(buckets, []);
});

// ---- designCanvas:appFrameError (design mode v2 Phase 4b, S162, S181) ----

async function appFrameErrorFixture(
  t: TestContext,
  options: { live?: boolean; resolve?: Promise<void> } = {},
) {
  const errors = new DesignAppFrameErrors();
  errors.syncStatus({
    workspaceId: "workspace-1",
    apps: [{ appRoot: "web", phase: "running" } as DesignAppsSnapshot["apps"][number]],
  });
  const beforeRoot: { next: (() => Promise<void>) | null } = { next: null };
  const result = await elementSourceFixture(t, {
    ...(options.live === undefined ? {} : { live: options.live }),
    errors,
    beforeRoot,
  });
  return { ...result, errors, beforeRoot };
}

test("appFrameError stores a report for an app frame on the chat's canvas with its at resolved", async (t) => {
  const { invoke, errors } = await appFrameErrorFixture(t);
  const answer = await invoke("designCanvas:appFrameError", "chat-1", {
    frameId: "app-1",
    route: "/pricing",
    error: { origin: "page", message: "Boom", at: { path: "src/Pricing.tsx", line: 3 }, more: 2 },
  });
  assert.equal(answer, "ok");
  assert.deepEqual(errors.errorFor("workspace-1", { id: "app-1", route: "/pricing" }), {
    origin: "page",
    message: "Boom",
    source: "web/src/Pricing.tsx:3",
    more: 2,
    appRoot: "web",
  });
  assert.equal(
    await invoke("designCanvas:appFrameError", "chat-1", {
      frameId: "app-1",
      route: "/pricing",
      error: null,
    }),
    "ok",
  );
  assert.equal(
    errors.errorFor("workspace-1", { id: "app-1", route: "/pricing" }),
    undefined,
    "null clears",
  );
});

test("appFrameError stores an at that doesn't resolve without a source", async (t) => {
  const { invoke, errors } = await appFrameErrorFixture(t);
  for (const at of [
    { path: "src/Missing.tsx", line: 1 },
    { path: ".env", line: 1 },
  ]) {
    await invoke("designCanvas:appFrameError", "chat-1", {
      frameId: "app-1",
      route: "/pricing",
      error: { origin: "page", message: "Boom", at },
    });
    assert.deepEqual(
      errors.errorFor("workspace-1", { id: "app-1", route: "/pricing" }),
      { origin: "page", message: "Boom", appRoot: "web" },
      at.path,
    );
  }
});

test("appFrameError refuses a frame not on the canvas, a file frame, another route, a server origin or a 501-character message", async (t) => {
  const { invoke, errors } = await appFrameErrorFixture(t);
  const requests = [
    { frameId: "elsewhere", route: "/pricing", error: { origin: "page", message: "Boom" } },
    { frameId: "page-frame", route: "/pricing", error: { origin: "page", message: "Boom" } },
    { frameId: "app-1", route: "/about", error: { origin: "page", message: "Boom" } },
    { frameId: "app-1", route: "/pricing", error: { origin: "server", message: "Boom" } },
    { frameId: "app-1", route: "/pricing", error: { origin: "page", message: "x".repeat(501) } },
    { frameId: "app-1", route: "/pricing", error: { origin: "page", message: "Boom", more: -1 } },
    { frameId: "app-1", route: "/pricing" },
  ];
  for (const request of requests) {
    assert.deepEqual(
      await invoke("designCanvas:appFrameError", "chat-1", request),
      { error: "unavailable" },
      JSON.stringify(request).slice(0, 80),
    );
  }
  assert.equal(errors.errorFor("workspace-1", { id: "app-1", route: "/pricing" }), undefined);
  assert.equal(errors.errorFor("workspace-1", { id: "page-frame", route: "/pricing" }), undefined);
});

test("appFrameError drops a report whose app restarted while its source resolved", async (t) => {
  const { invoke, errors } = await appFrameErrorFixture(t);
  // The run ends and a new one starts right after the handler noted it, while the resolve runs.
  const runOf = errors.runOf.bind(errors);
  let noted = false;
  errors.runOf = (workspaceId, appRoot) => {
    const run = runOf(workspaceId, appRoot);
    if (!noted) {
      noted = true;
      errors.syncStatus({ workspaceId: "workspace-1", apps: [] });
      errors.syncStatus({
        workspaceId: "workspace-1",
        apps: [{ appRoot: "web", phase: "running" } as DesignAppsSnapshot["apps"][number]],
      });
    }
    return run;
  };
  const answer = await invoke("designCanvas:appFrameError", "chat-1", {
    frameId: "app-1",
    route: "/pricing",
    error: { origin: "page", message: "Boom", at: { path: "src/Pricing.tsx", line: 3 } },
  });
  assert.equal(answer, "ok");
  assert.equal(errors.errorFor("workspace-1", { id: "app-1", route: "/pricing" }), undefined);
});

test("appFrameError keeps a clear that lands while an older report's source still resolves", async (t) => {
  const { invoke, errors } = await appFrameErrorFixture(t);
  // The page reports an error with an at, then clears it before main finishes resolving that at.
  const older = invoke("designCanvas:appFrameError", "chat-1", {
    frameId: "app-1",
    route: "/pricing",
    error: { origin: "page", message: "Boom", at: { path: "src/Pricing.tsx", line: 3 } },
  });
  assert.equal(
    await invoke("designCanvas:appFrameError", "chat-1", {
      frameId: "app-1",
      route: "/pricing",
      error: null,
    }),
    "ok",
  );
  assert.equal(await older, "ok");
  assert.equal(
    errors.errorFor("workspace-1", { id: "app-1", route: "/pricing" }),
    undefined,
    "the page's last word was a clear",
  );
  // A report after that still lands.
  await invoke("designCanvas:appFrameError", "chat-1", {
    frameId: "app-1",
    route: "/pricing",
    error: { origin: "page", message: "Again" },
  });
  assert.equal(
    errors.errorFor("workspace-1", { id: "app-1", route: "/pricing" })?.message,
    "Again",
  );
});

test("appFrameError stores nothing when the frame moved to another route, or left the canvas, while its source resolved", async (t) => {
  for (const change of ["route", "removed"] as const) {
    const { invoke, errors, beforeRoot } = await appFrameErrorFixture(t);
    const doc = (await invoke("designCanvas:get", "chat-1")) as DesignCanvas;
    // While main looks up the error's source, the canvas changes and the page sends nothing newer.
    beforeRoot.next = async () => {
      const frames = doc.frames
        .filter((frame) => change === "route" || frame.id !== "app-1")
        .map((frame) => (frame.id === "app-1" ? { ...frame, route: "/about" } : frame));
      await invoke("designCanvas:save", "chat-1", { ...doc, frames }, doc.revision);
    };
    assert.equal(
      await invoke("designCanvas:appFrameError", "chat-1", {
        frameId: "app-1",
        route: "/pricing",
        error: { origin: "page", message: "Boom", at: { path: "src/Pricing.tsx", line: 3 } },
      }),
      "ok",
    );
    assert.equal(beforeRoot.next, null, "the canvas changed mid-resolve");
    assert.equal(
      errors.errorFor("workspace-1", { id: "app-1", route: "/pricing" }),
      undefined,
      change,
    );
  }
});

test("appFrameError answers unavailable with the flag off and stores nothing", async (t) => {
  const { invoke, errors } = await appFrameErrorFixture(t, { live: false });
  assert.deepEqual(
    await invoke("designCanvas:appFrameError", "chat-1", {
      frameId: "app-1",
      route: "/pricing",
      error: { origin: "page", message: "Boom" },
    }),
    {
      error: "unavailable",
    },
  );
  assert.equal(errors.errorFor("workspace-1", { id: "app-1", route: "/pricing" }), undefined);
});

// ---- designCanvas:pointUsed (design mode v2 Phase 4a, S127) ----

async function pointUsedFixture(t: TestContext, options: { live?: boolean } = {}) {
  const used: string[] = [];
  const result = await fixture(t, {
    chats: {
      "chat-1": { id: "chat-1", workspaceId: "workspace-1", designMode: true },
      "chat-2": { id: "chat-2", workspaceId: "workspace-1" },
      "chat-3": { id: "chat-3", workspaceId: "workspace-1", designMode: true, botId: "bot-1" },
    },
    appFrames: {
      enabled: () => options.live ?? true,
      registry: () => null,
      apps: {
        snapshot: async (workspaceId): Promise<DesignAppsSnapshot> => ({
          workspaceId,
          target: "single",
          apps: [],
          candidates: [],
          chosen: [],
        }),
        appForOrigin: () => undefined,
      },
      onPointUsed: (action) => used.push(action),
    },
  });
  return { ...result, used };
}

test("pointUsed reports each named action for a design-mode chat and returns nothing", async (t) => {
  const { invoke, used } = await pointUsedFixture(t);
  for (const action of ["inspect", "ask", "comment"])
    assert.equal(await invoke("designCanvas:pointUsed", "chat-1", { action }), undefined);
  assert.deepEqual(used, ["inspect", "ask", "comment"]);
});

test("pointUsed drops the event with the flag off, for a chat out of design mode or a Bot's, and for a bad action", async (t) => {
  const off = await pointUsedFixture(t, { live: false });
  assert.equal(
    await off.invoke("designCanvas:pointUsed", "chat-1", { action: "inspect" }),
    undefined,
  );
  assert.deepEqual(off.used, []);
  const { invoke, used } = await pointUsedFixture(t);
  for (const chatId of ["chat-2", "chat-3", "missing"])
    assert.equal(
      await invoke("designCanvas:pointUsed", chatId, { action: "ask" }),
      undefined,
      chatId,
    );
  for (const request of [
    null,
    "ask",
    {},
    { action: "measure" },
    { action: "ask", selector: "h1" },
  ]) {
    assert.equal(
      await invoke("designCanvas:pointUsed", "chat-1", request),
      undefined,
      JSON.stringify(request),
    );
  }
  assert.deepEqual(used, []);
});

// ---- 4c: Copy as image --------------------------------------------------------

/** Copy as image's fixture: a window, a clipboard that records what it is given, and the live flag. */
async function copyFixture(
  t: TestContext,
  options: { window?: DesignCanvasCaptureWindow | null; live?: boolean; clipboard?: boolean } = {},
) {
  const written: Array<{ width: number; height: number }> = [];
  let live = options.live ?? true;
  const result = await fixture(t, {
    windowFor: () => (options.window === undefined ? null : options.window),
    // Copy as image reads only the live flag from the app frames' deps.
    appFrames: { enabled: () => live } as unknown as Parameters<
      typeof registerDesignCanvasHandlers
    >[0]["appFrames"],
    ...(options.clipboard === false
      ? {}
      : {
          writeClipboardImage: (image: DesignCanvasCaptureImage) =>
            void written.push(image.getSize()),
        }),
  });
  return { ...result, written, liveOff: () => (live = false) };
}

test("4c: copies the asking window's rect, scaled by its zoom, and writes it to the clipboard", async (t) => {
  const page = fakeWindow({ width: 1000, height: 800 }, 2, 1.25);
  const { invoke, written } = await copyFixture(t, { window: page.window });
  const result = await invoke("designCanvas:copyImage", {
    x: 100,
    y: 100,
    width: 200,
    height: 100,
  });
  assert.deepEqual(page.captured, [{ x: 125, y: 125, width: 250, height: 125 }]);
  assert.deepEqual(written, [{ width: 500, height: 250 }]);
  assert.deepEqual(result, { ok: true, width: 500, height: 250 });
});

test("4c: an image whose longest side is over 8192 is shrunk to 8192 before it is written, and the answer gives the shrunk size", async (t) => {
  const huge = fakeWindow({ width: 6000, height: 3000 }, 2);
  const { invoke, written } = await copyFixture(t, { window: huge.window });
  assert.equal(DESIGN_COPY_IMAGE_MAX_SIDE, 8192);
  const result = await invoke("designCanvas:copyImage", { x: 0, y: 0, width: 6000, height: 1500 });
  // 12000 x 3000 device pixels: 8192 wide, the height in proportion.
  assert.deepEqual(written, [{ width: 8192, height: 2048 }]);
  assert.deepEqual(result, { ok: true, width: 8192, height: 2048 });
});

test("4c: without a clipboard writer or app frames the handler answers unavailable", async (t) => {
  const page = fakeWindow({ width: 1000, height: 800 });
  const noWriter = await copyFixture(t, { window: page.window, clipboard: false });
  assert.deepEqual(
    await noWriter.invoke("designCanvas:copyImage", { x: 0, y: 0, width: 10, height: 10 }),
    { error: "unavailable" },
  );
  const plain = await fixture(t, {
    windowFor: () => page.window,
    writeClipboardImage: () => assert.fail("nothing is written"),
  });
  assert.deepEqual(
    await plain.invoke("designCanvas:copyImage", { x: 0, y: 0, width: 10, height: 10 }),
    { error: "unavailable" },
  );
  assert.deepEqual(page.captured, []);
});

test("4c: an empty capture, a thrown capture or a closed window answers unavailable and writes nothing", async (t) => {
  const empty = fakeWindow({ width: 1000, height: 800 }, 0);
  const a = await copyFixture(t, { window: empty.window });
  assert.deepEqual(
    await a.invoke("designCanvas:copyImage", { x: 0, y: 0, width: 10, height: 10 }),
    { error: "unavailable" },
  );
  const throwing: DesignCanvasCaptureWindow = {
    getContentSize: () => [1000, 800],
    capturePage: async () => {
      throw new Error("Object has been destroyed");
    },
  };
  const b = await copyFixture(t, { window: throwing });
  assert.deepEqual(
    await b.invoke("designCanvas:copyImage", { x: 0, y: 0, width: 10, height: 10 }),
    { error: "unavailable" },
  );
  const c = await copyFixture(t, { window: null });
  assert.deepEqual(
    await c.invoke("designCanvas:copyImage", { x: 0, y: 0, width: 10, height: 10 }),
    { error: "unavailable" },
  );
  assert.deepEqual([...a.written, ...b.written, ...c.written], []);
});

test("4c: a rect that isn't four finite numbers answers unavailable", async (t) => {
  const page = fakeWindow({ width: 1000, height: 800 });
  const { invoke, written } = await copyFixture(t, { window: page.window });
  for (const rect of [
    { x: 0, y: 0, width: Number.NaN, height: 10 },
    { x: 0, y: 0, width: 10 },
    "0,0,10,10",
    null,
    { x: 0, y: 0, width: 0, height: 10 },
  ]) {
    assert.deepEqual(
      await invoke("designCanvas:copyImage", rect),
      { error: "unavailable" },
      JSON.stringify(rect),
    );
  }
  assert.deepEqual([page.captured, written], [[], []]);
});

test("4c: flag off answers unavailable and doesn't capture", async (t) => {
  const page = fakeWindow({ width: 1000, height: 800 });
  const { invoke, written, liveOff } = await copyFixture(t, { window: page.window });
  liveOff();
  assert.deepEqual(await invoke("designCanvas:copyImage", { x: 0, y: 0, width: 10, height: 10 }), {
    error: "unavailable",
  });
  assert.deepEqual([page.captured, written], [[], []]);
});

test("4c: design mode off throws like the other handlers", async (t) => {
  const page = fakeWindow({ width: 1000, height: 800 });
  const { invoke, disable } = await copyFixture(t, { window: page.window });
  disable();
  await assert.rejects(
    invoke("designCanvas:copyImage", { x: 0, y: 0, width: 10, height: 10 }),
    /Design mode is not available/u,
  );
});

test("4c: the picture never comes back to the renderer", async (t) => {
  const page = fakeWindow({ width: 1000, height: 800 });
  const { invoke } = await copyFixture(t, { window: page.window });
  const result = await invoke("designCanvas:copyImage", { x: 0, y: 0, width: 300, height: 200 });
  assert.deepEqual(Object.keys(result as object).sort(), ["height", "ok", "width"]);
  assert.doesNotMatch(JSON.stringify(result), /data:/u);
});

// ── 5b (S235): Add ▸ Styles frame ──

const stylesFramesIn = (doc: DesignCanvas) => doc.frames.filter((frame) => frame.kind === "styles");

test("5b: placeStyles places for a known app root with createdBy person and the picker label as title, one save", async (t) => {
  const { invoke, broadcasts, focusSent } = await pickerFixture(t);
  const before = ((await invoke("designCanvas:get", "chat-1")) as DesignCanvas).revision;
  const placed = (await invoke("designCanvas:placeStyles", "chat-1", {
    appRoot: ".",
    pageId: "page-1",
  })) as { placed: string; pageId: string };
  assert.equal(placed.pageId, "page-1");
  const doc = (await invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  assert.equal(doc.revision, before + 1, "one save");
  const [frame] = stylesFramesIn(doc);
  assert.deepEqual(
    [frame?.id, frame?.title, frame?.appRoot, frame?.createdBy, frame?.w, frame?.h],
    [placed.placed, "Next.js", ".", "person", 960, 720],
  );
  assert.equal(broadcasts.length, 1);
  assert.match(broadcasts[0]?.step ?? "", /^add-styles:/u, "the person's own undo step");
  const lastFocus = focusSent[focusSent.length - 1]?.request as { frameIds: string[]; own?: true };
  assert.deepEqual(lastFocus.frameIds, [placed.placed]);
  assert.equal(lastFocus.own, true);

  const again = await invoke("designCanvas:placeStyles", "chat-1", {
    appRoot: ".",
    pageId: "page-1",
  });
  assert.deepEqual(again, { already: placed.placed, pageId: "page-1" });
  assert.equal(
    stylesFramesIn((await invoke("designCanvas:get", "chat-1")) as DesignCanvas).length,
    1,
  );
  assert.equal(focusSent.length, 2, "an already-there frame is shown too");
});

test("5b: placeStyles works with no route discovery dependency", async (t) => {
  const { invoke } = await pickerFixture(t, { noRoutes: true });
  const placed = await invoke("designCanvas:placeStyles", "chat-1", {
    appRoot: ".",
    pageId: "page-1",
  });
  assert.ok(typeof placed === "object" && placed !== null && "placed" in placed);
});

test("5b: an unsafe app root, or one not in the snapshot, answers unknown-root; flag off or a Bot chat answers unavailable", async (t) => {
  const { invoke, store } = await pickerFixture(t, {
    chats: {
      "chat-1": { id: "chat-1", workspaceId: "workspace-1", designMode: true },
      "bot-chat": { id: "bot-chat", workspaceId: "workspace-1", designMode: true, botId: "bot-1" },
    },
  });
  for (const appRoot of ["../x", "/abs", ".hidden", 7, undefined]) {
    assert.deepEqual(
      await invoke("designCanvas:placeStyles", "chat-1", { appRoot, pageId: "page-1" }),
      { error: "unknown-root" },
      String(appRoot),
    );
  }
  assert.deepEqual(
    await invoke("designCanvas:placeStyles", "chat-1", { appRoot: "apps/other", pageId: "page-1" }),
    { error: "unknown-root" },
  );
  assert.deepEqual(
    await invoke("designCanvas:placeStyles", "bot-chat", { appRoot: ".", pageId: "page-1" }),
    { error: "unavailable" },
  );
  const off = await pickerFixture(t, { live: false });
  assert.deepEqual(
    await off.invoke("designCanvas:placeStyles", "chat-1", { appRoot: ".", pageId: "page-1" }),
    { error: "unavailable" },
  );
  assert.deepEqual(
    stylesFramesIn((await store.get("chat-1", { workspaceId: "workspace-1" })).doc),
    [],
  );
});

test("5b: leaving design mode while placeStyles waits writes nothing", async (t) => {
  const chats: Record<string, DesignCanvasChat> = {
    "chat-1": { id: "chat-1", workspaceId: "workspace-1", designMode: true },
  };
  const { invoke, store, broadcasts, focusSent } = await pickerFixture(t, { chats });
  const update = store.update.bind(store);
  // The person leaves design mode once main has begun the write.
  store.update = (async (...args: Parameters<typeof store.update>) => {
    chats["chat-1"] = { id: "chat-1", workspaceId: "workspace-1" };
    return update(...args);
  }) as typeof store.update;
  assert.deepEqual(
    await invoke("designCanvas:placeStyles", "chat-1", { appRoot: ".", pageId: "page-1" }),
    { error: "unavailable" },
  );
  store.update = update;
  assert.deepEqual(
    stylesFramesIn((await store.get("chat-1", { workspaceId: "workspace-1" })).doc),
    [],
  );
  assert.deepEqual([broadcasts.length, focusSent.length], [0, 0]);
});

// ── 5b (S238): DESIGN.md watches ──

function recordingStylesWatch(onSet?: () => void, failed: string[] = []) {
  const calls: Array<[string, string, number, string[]] | ["clear", string]> = [];
  return {
    calls,
    watch: {
      set: async (
        chatId: string,
        workspaceId: string,
        seq: number,
        appRoots: readonly string[],
      ) => {
        calls.push([chatId, workspaceId, seq, [...appRoots]]);
        onSet?.();
        return { failed };
      },
      clearChat: (chatId: string) => void calls.push(["clear", chatId]),
    },
  };
}

const twoApps: DesignAppsSnapshot["candidates"] = [
  { appRoot: ".", framework: "next", frameworkLabel: "Next.js" },
  { appRoot: "apps/web", framework: "vite", frameworkLabel: "Vite" },
];

test("5b: stylesWatch passes a known app root list with its seq; an unsafe or unknown root is dropped; flag off answers unavailable and clears", async (t) => {
  const styles = recordingStylesWatch(undefined, ["apps/web"]);
  const { invoke } = await pickerFixture(t, {
    candidates: twoApps,
    extraDeps: { stylesWatch: styles.watch },
  });
  const seq = 1_764_000_000_123;
  assert.deepEqual(
    await invoke("designCanvas:stylesWatch", "chat-1", {
      seq,
      appRoots: [".", "../x", "apps/other", 7, "/abs", "apps/web", "."],
    }),
    {
      failed: ["apps/web"],
    },
  );
  assert.deepEqual(styles.calls, [["chat-1", "workspace-1", seq, [".", "apps/web"]]]);
  // An empty list still reaches the watcher, so its seq is taken.
  await invoke("designCanvas:stylesWatch", "chat-1", { seq: seq + 1, appRoots: [] });
  assert.deepEqual(styles.calls[1], ["chat-1", "workspace-1", seq + 1, []]);
  for (const bad of [
    { seq: 0, appRoots: [] },
    { seq: -1, appRoots: [] },
    { seq: 1.5, appRoots: [] },
    { seq: "2", appRoots: [] },
    { seq: 3 },
    null,
    [],
  ]) {
    await assert.rejects(
      invoke("designCanvas:stylesWatch", "chat-1", bad),
      /Invalid Styles watch list/u,
      JSON.stringify(bad),
    );
  }
  assert.equal(styles.calls.length, 2, "a malformed list reaches nothing");

  const off = recordingStylesWatch();
  const flagOff = await pickerFixture(t, { live: false, extraDeps: { stylesWatch: off.watch } });
  assert.deepEqual(
    await flagOff.invoke("designCanvas:stylesWatch", "chat-1", { seq: 5, appRoots: ["."] }),
    { error: "unavailable" },
  );
  assert.deepEqual(off.calls, [["clear", "chat-1"]]);
  const none = await pickerFixture(t);
  assert.deepEqual(
    await none.invoke("designCanvas:stylesWatch", "chat-1", { seq: 5, appRoots: ["."] }),
    { error: "unavailable" },
  );
});

test("5b: a Bot chat or one out of design mode gets no watch, and a chat that leaves design mode while its watch opens keeps none", async (t) => {
  const chats: Record<string, DesignCanvasChat> = {
    "chat-1": { id: "chat-1", workspaceId: "workspace-1", designMode: true },
    "bot-chat": { id: "bot-chat", workspaceId: "workspace-1", designMode: true, botId: "bot-1" },
    plain: { id: "plain", workspaceId: "workspace-1" },
  };
  const styles = recordingStylesWatch(() => {
    chats["chat-1"] = { id: "chat-1", workspaceId: "workspace-1" };
  });
  const { invoke } = await pickerFixture(t, { chats, extraDeps: { stylesWatch: styles.watch } });
  assert.deepEqual(
    await invoke("designCanvas:stylesWatch", "bot-chat", { seq: 1, appRoots: ["."] }),
    { error: "unavailable" },
  );
  assert.deepEqual(await invoke("designCanvas:stylesWatch", "plain", { seq: 1, appRoots: ["."] }), {
    error: "unavailable",
  });
  assert.deepEqual(
    await invoke("designCanvas:stylesWatch", "chat-1", { seq: 1, appRoots: ["."] }),
    { error: "unavailable" },
  );
  assert.deepEqual(styles.calls, [
    ["clear", "bot-chat"],
    ["clear", "plain"],
    ["chat-1", "workspace-1", 1, ["."]],
    ["clear", "chat-1"],
  ]);
});

test("5b: a reset sender clears the chats it asked for and no others, and designCanvas:view's unmount still runs once", async (t) => {
  const styles = recordingStylesWatch();
  const resets = createSenderResets();
  const { invokeFrom, views } = await pickerFixture(t, {
    chats: {
      "chat-1": { id: "chat-1", workspaceId: "workspace-1", designMode: true },
      "chat-2": { id: "chat-2", workspaceId: "workspace-1", designMode: true },
      "chat-3": { id: "chat-3", workspaceId: "workspace-1", designMode: true },
    },
    extraDeps: {
      stylesWatch: styles.watch,
      senderOf: (event) => (event as { sender?: object }).sender ?? null,
      whenSenderResets: (event, key, reset) =>
        resets((event as { sender: EventEmitter }).sender, key, reset),
    },
  });
  let unmounts = 0;
  const unmountAll = views.unmountAll.bind(views);
  views.unmountAll = () => {
    unmounts += 1;
    unmountAll();
  };
  const first = { sender: new EventEmitter() };
  const second = { sender: new EventEmitter() };
  const report = {
    workspaceId: "workspace-1",
    view: { pageId: "page-1", viewport: { x: 0, y: 0, zoom: 1 } },
    focusId: 0,
  };
  await invokeFrom(first, "designCanvas:view", "chat-1", report);
  await invokeFrom(first, "designCanvas:stylesWatch", "chat-1", { seq: 1, appRoots: ["."] });
  await invokeFrom(first, "designCanvas:stylesWatch", "chat-2", { seq: 1, appRoots: ["."] });
  await invokeFrom(second, "designCanvas:stylesWatch", "chat-3", { seq: 1, appRoots: ["."] });
  styles.calls.length = 0;
  first.sender.emit("did-navigate");
  assert.deepEqual(styles.calls, [
    ["clear", "chat-1"],
    ["clear", "chat-2"],
  ]);
  assert.equal(unmounts, 1);
  second.sender.emit("destroyed");
  assert.deepEqual(styles.calls.slice(2), [["clear", "chat-3"]]);
  assert.equal(unmounts, 1, "the second window reported no view");
});

test("5b: a window that resets while stylesWatch reads the snapshot keeps no watch, and its reloaded ask keeps its own", async (t) => {
  // The watcher's state, as held watches per chat.
  const watching = new Map<string, number>();
  const watch = {
    set: async (chatId: string, _workspaceId: string, seq: number) => {
      watching.set(chatId, seq);
      return { failed: [] };
    },
    clearChat: (chatId: string) => void watching.delete(chatId),
  };
  const resets = createSenderResets();
  let hold: Promise<void> | null = null;
  const options: NonNullable<Parameters<typeof pickerFixture>[1]> = {
    onSnapshot: () => hold ?? undefined,
    extraDeps: {
      stylesWatch: watch,
      senderOf: (event) => (event as { sender?: object }).sender ?? null,
      whenSenderResets: (event, key, reset) =>
        resets((event as { sender: EventEmitter }).sender, key, reset),
    },
  };
  const { invokeFrom } = await pickerFixture(t, options);

  for (const reset of ["destroyed", "did-navigate", "render-process-gone"]) {
    watching.clear();
    const window = { sender: new EventEmitter() };
    let release = () => undefined as void;
    hold = new Promise<void>((resolve) => {
      release = resolve;
    });
    const late = invokeFrom(window, "designCanvas:stylesWatch", "chat-1", {
      seq: 1,
      appRoots: ["."],
    });
    await new Promise((resolve) => setImmediate(resolve));
    window.sender.emit(reset);
    if (reset === "did-navigate") {
      // The reloaded page asks again, and its watch opens before the old ask's snapshot answers.
      hold = null;
      assert.deepEqual(
        await invokeFrom(window, "designCanvas:stylesWatch", "chat-1", { seq: 2, appRoots: ["."] }),
        { failed: [] },
      );
    }
    release();
    assert.deepEqual(await late, { error: "unavailable" }, reset);
    hold = null;
    if (reset === "did-navigate") {
      assert.deepEqual([...watching], [["chat-1", 2]], "the reloaded page's watch stays");
      window.sender.emit("did-navigate");
    }
    assert.deepEqual([...watching], [], reset);
  }

  // The old page's ask finds the app unavailable only after the reloaded page's watch is open: it answers
  // unavailable but clears nothing, since that chat's watch is now the new page's.
  watching.clear();
  const window = { sender: new EventEmitter() };
  let release = () => undefined as void;
  hold = new Promise<void>((resolve) => {
    release = resolve;
  });
  const late = invokeFrom(window, "designCanvas:stylesWatch", "chat-1", {
    seq: 3,
    appRoots: ["."],
  });
  await new Promise((resolve) => setImmediate(resolve));
  window.sender.emit("did-navigate");
  hold = null;
  assert.deepEqual(
    await invokeFrom(window, "designCanvas:stylesWatch", "chat-1", { seq: 4, appRoots: ["."] }),
    { failed: [] },
  );
  options.target = "unavailable";
  release();
  assert.deepEqual(await late, { error: "unavailable" });
  assert.deepEqual([...watching], [["chat-1", 4]], "the reloaded page's watch stays");
  // The current page's own ask that finds the app unavailable still clears it.
  assert.deepEqual(
    await invokeFrom(window, "designCanvas:stylesWatch", "chat-1", { seq: 5, appRoots: ["."] }),
    { error: "unavailable" },
  );
  assert.deepEqual([...watching], []);
});

test("5b: 200 designCanvas:view reports from one sender leave one views callback: a reset unmounts once", async (t) => {
  const resets = createSenderResets();
  const { invokeFrom, views } = await fixture(t, {
    extraDeps: {
      whenSenderResets: (event, key, reset) =>
        resets((event as { sender: EventEmitter }).sender, key, reset),
    },
  });
  let unmounts = 0;
  const unmountAll = views.unmountAll.bind(views);
  views.unmountAll = () => {
    unmounts += 1;
    unmountAll();
  };
  const window = { sender: new EventEmitter() };
  for (let index = 0; index < 200; index += 1) {
    await invokeFrom(window, "designCanvas:view", "chat-1", {
      workspaceId: "workspace-1",
      view: { pageId: "page-1", viewport: { x: index, y: 0, zoom: 1 } },
      focusId: 0,
    });
  }
  assert.equal(views.mounted("workspace-1"), 1);
  window.sender.emit("render-process-gone");
  assert.equal(unmounts, 1);
  assert.equal(views.mounted("workspace-1"), 0);
});

test("6a (S396, S398, S408, M5, M7, m7, n-B): kind-strict mount, placeComponents (zero analytics), source, export, and undoneCards", async (t) => {
  const { componentCardKey } =
    await import("../../renderer/shared/design-canvas/component-frame.js");
  const APP_ORIGIN = "http://127.0.0.1:5173";
  const BOARD_ORIGIN = "http://127.0.0.1:5174";
  let appRunning = true;
  let boardRunning = false;
  let liveEnabled = true;
  const appAddedEvents: number[] = [];
  const rendered: Array<{
    url: string;
    origin: string;
    width: number;
    height: number;
    format: string;
  }> = [];

  const workspaceDir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-dc-6a-"));
  const exportPath = path.join(workspaceDir, "card.png");
  t.after(() => fs.rm(workspaceDir, { recursive: true, force: true }));

  const fx = await fixture(t, {
    roots: { "workspace-1": workspaceDir },
    saveFile: () => exportPath,
    extraDeps: {
      appFrames: {
        enabled: () => liveEnabled,
        registry: () => ({ expectPlacement: () => "ok" as const }),
        renderApp: async (req) => {
          rendered.push({
            url: req.url,
            origin: req.origin,
            width: req.width,
            height: req.height,
            format: req.format,
          });
          return new Uint8Array([1, 2, 3]);
        },
        apps: {
          snapshot: async (workspaceId) => ({
            workspaceId,
            target: "single",
            apps: appRunning
              ? [
                  {
                    workspaceId,
                    appRoot: ".",
                    source: "started",
                    frameworkLabel: "Vite",
                    phase: "running",
                    since: 1,
                    revision: 1,
                    origin: APP_ORIGIN,
                    port: 5173,
                  },
                ]
              : [],
            candidates: [],
            chosen: [],
          }),
          appForOrigin: (origin) =>
            appRunning && origin === APP_ORIGIN
              ? { workspaceId: "workspace-1", appRoot: "." }
              : undefined,
        },
        boards: {
          snapshot: async (workspaceId) => ({
            workspaceId,
            boards: boardRunning
              ? [
                  {
                    workspaceId,
                    appRoot: ".",
                    frameworkLabel: "Vite",
                    phase: "running",
                    since: 2,
                    revision: 1,
                    runtime: "app-vite",
                    origin: BOARD_ORIGIN,
                    port: 5174,
                  },
                ]
              : [],
          }),
          boardForOrigin: (origin) =>
            boardRunning && origin === BOARD_ORIGIN
              ? { workspaceId: "workspace-1", appRoot: ".", server: "board" }
              : undefined,
        },
        discoverComponents: async () => ({
          status: "ok",
          appRoot: ".",
          files: [
            {
              file: "src/Button.canvas.tsx",
              title: "Buttons",
              cards: [
                { exportName: "Primary", width: 320, height: 180 },
                { exportName: "Secondary", width: 320, height: 180 },
              ],
            },
          ],
          truncated: false,
        }),
        onAppFrameAdded: (w) => appAddedEvents.push(w),
      },
    },
  });

  await fs.mkdir(path.join(workspaceDir, "src"), { recursive: true });
  await fs.writeFile(
    path.join(workspaceDir, "src/Button.canvas.tsx"),
    "export function Primary() { return <button>Hi</button>; }\n",
  );

  // Place all exports in Button.canvas.tsx -> grouped, zero design_app_frame_added analytics (m7)
  const placed = (await fx.invoke("designCanvas:placeComponents", "chat-1", {
    appRoot: ".",
    componentFile: "src/Button.canvas.tsx",
  })) as { placed: string[]; already: string[]; pageId: string };
  assert.equal(placed.placed.length, 2);
  assert.equal(placed.already.length, 0);
  assert.deepEqual(appAddedEvents, [], "placeComponents emits zero design_app_frame_added");

  // Also add an app frame to test cross-server mount isolation (M5)
  const docAfterPlace = (await fx.invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  const appId = "app-frame-1";
  const withBoth: DesignCanvas = {
    ...docAfterPlace,
    frames: [
      ...docAfterPlace.frames,
      {
        id: appId,
        kind: "app",
        title: "Home",
        x: 0,
        y: 0,
        w: 640,
        h: 436,
        appRoot: ".",
        route: "/",
        viewport: { width: 1280, height: 800 },
        scale: 0.5,
        pageId: "page-1",
        createdBy: "person",
      },
    ],
  };
  assert.equal(
    (
      (await fx.invoke("designCanvas:save", "chat-1", withBoth, docAfterPlace.revision)) as {
        ok: boolean;
      }
    ).ok,
    true,
  );

  const cardId = placed.placed[0]!;
  // Only app runs -> component frame mount refuses app-not-running; app frame succeeds
  assert.deepEqual(
    await fx.invoke("designCanvas:appFrameMount", "chat-1", {
      frameId: cardId,
      mountToken: "abcdefghijklmnop",
    }),
    { error: "app-not-running" },
  );
  assert.deepEqual(
    await fx.invoke("designCanvas:appFrameMount", "chat-1", {
      frameId: appId,
      mountToken: "abcdefghijklmnop",
    }),
    { origin: APP_ORIGIN },
  );

  // Only board runs -> app frame refuses app-not-running; component frame succeeds with origin + cardPath
  appRunning = false;
  boardRunning = true;
  assert.deepEqual(
    await fx.invoke("designCanvas:appFrameMount", "chat-1", {
      frameId: appId,
      mountToken: "abcdefghijklmnop",
    }),
    { error: "app-not-running" },
  );
  assert.deepEqual(
    await fx.invoke("designCanvas:appFrameMount", "chat-1", {
      frameId: cardId,
      mountToken: "abcdefghijklmnop",
    }),
    {
      origin: BOARD_ORIGIN,
      cardPath: "/__aiden/card?file=src%2FButton.canvas.tsx&export=Primary",
    },
  );

  // Source reads confined *.canvas.tsx
  const src = (await fx.invoke("designCanvas:source", "chat-1", cardId)) as {
    text: string;
    truncated: boolean;
  };
  assert.match(src.text, /export function Primary/);
  assert.equal(src.truncated, false);

  // Export uses runningBoardOrigin + cardPath
  const exported = (await fx.invoke("designCanvas:export", "chat-1", cardId, "png")) as {
    saved?: boolean;
  };
  assert.equal(exported.saved, true);
  assert.equal(
    rendered[0]!.url,
    `${BOARD_ORIGIN}/__aiden/card?file=src%2FButton.canvas.tsx&export=Primary`,
  );

  // Save validates undoneCards (rejects malformed, honors valid) (M7, n-B)
  const latest = (await fx.invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  await assert.rejects(
    Promise.resolve(
      fx.invoke("designCanvas:save", "chat-1", latest, latest.revision, {
        workspaceId: "workspace-1",
        undoneCards: ["not-a-card-key"],
      }),
    ),
    /Invalid canvas save options/u,
  );
  const key = componentCardKey(".", "src/Button.canvas.tsx", "Primary");
  const withoutPrimary = { ...latest, frames: latest.frames.filter((f) => f.id !== cardId) };
  // Undo removes Primary without recording it in removedComponentCards
  const undoSave = (await fx.invoke(
    "designCanvas:save",
    "chat-1",
    withoutPrimary,
    latest.revision,
    { workspaceId: "workspace-1", undoneCards: [key] },
  )) as { ok: boolean };
  assert.equal(undoSave.ok, true);
  assert.equal(
    ((await fx.invoke("designCanvas:get", "chat-1")) as DesignCanvas).removedComponentCards,
    undefined,
  );

  // Live off refuses placeComponents and mount
  liveEnabled = false;
  assert.deepEqual(
    await fx.invoke("designCanvas:placeComponents", "chat-1", {
      appRoot: ".",
      componentFile: "src/Button.canvas.tsx",
    }),
    { error: "unavailable" },
  );
  assert.deepEqual(
    await fx.invoke("designCanvas:appFrameMount", "chat-1", {
      frameId: cardId,
      mountToken: "abcdefghijklmnop",
    }),
    { error: "live-off" },
  );
});

test("6c: designCanvas:captureComponentSnapshot & cancelComponentSnapshots enforce liveChat auth, kind-strict board origin, scheme parity, clearSettled, and sender-scoped cancellation", async (t) => {
  const { createComponentSnapshotQueue } =
    await import("../services/design-canvas/components/component-snapshot-queue.ts");
  const APP_ORIGIN = "http://127.0.0.1:5173";
  const BOARD_ORIGIN = "http://127.0.0.1:5174";
  let liveEnabled = true;
  let boardRunning = false;
  let appScheme: "light" | "dark" = "dark";
  let schemeGate: { promise: Promise<void>; resolve: () => void } | null = null;
  let schemeStarted: (() => void) | null = null;
  const waitForCondition = async (
    predicate: () => boolean,
    label: string,
    maxIterations = 200,
  ): Promise<void> => {
    for (let i = 0; i < maxIterations; i += 1) {
      if (predicate()) return;
      await new Promise((r) => setTimeout(r, 5));
    }
    assert.fail(`Timed out waiting for ${label}`);
  };
  const settledOrigins: string[] = [];
  const renderRequests: Array<{
    url: string;
    width: number;
    height: number;
    appScheme: string;
    colorScheme?: string;
  }> = [];
  let nextRender:
    | (() => Promise<
        | { ok: true; dataUrl: string; width: number; height: number; bytes: number }
        | { ok: false; reason: "too-large" | "empty" | "timeout" | "failed" }
      >)
    | null = null;
  let activeAbort: AbortSignal | null = null;

  const queue = createComponentSnapshotQueue({
    render: async (req, signal) => {
      renderRequests.push({
        url: req.url,
        width: req.width,
        height: req.height,
        appScheme: req.appScheme,
        ...(req.colorScheme ? { colorScheme: req.colorScheme } : {}),
      });
      activeAbort = signal;
      onRenderStart?.();
      onRenderStart = null;
      if (nextRender) {
        const fn = nextRender;
        nextRender = null;
        return fn();
      }
      return {
        ok: true,
        dataUrl: "data:image/png;base64,SNAP",
        width: req.width,
        height: req.height,
        bytes: 4,
      };
    },
  });
  let onRenderStart: (() => void) | null = null;
  const waitForRenderStart = () =>
    new Promise<void>((resolve) => {
      onRenderStart = resolve;
    });

  const resetCallbacks = new Map<object, Map<string, () => void>>();
  const senderA = { id: "sender-a" };
  const senderB = { id: "sender-b" };

  const fx = await fixture(t, {
    chats: {
      "chat-1": { id: "chat-1", workspaceId: "workspace-1", designMode: true },
      "chat-off": { id: "chat-off", workspaceId: "workspace-1" },
      "chat-bot": { id: "chat-bot", workspaceId: "workspace-1", designMode: true, botId: "bot-1" },
    },
    extraDeps: {
      senderOf: (event: unknown) => (event as { sender?: object })?.sender ?? null,
      whenSenderResets: (event: unknown, key: string, reset: () => void) => {
        const sender = (event as { sender?: object })?.sender;
        if (!sender) return;
        const map = resetCallbacks.get(sender) ?? new Map<string, () => void>();
        map.set(key, reset);
        resetCallbacks.set(sender, map);
      },
      appFrames: {
        enabled: () => liveEnabled,
        registry: () => ({ expectPlacement: () => "ok" as const }),
        clearSettled: async (origin: string) => {
          settledOrigins.push(origin);
        },
        apps: {
          snapshot: async (wsId: string) => ({
            workspaceId: wsId,
            target: "single" as const,
            candidates: [],
            chosen: [],
            apps: [
              {
                workspaceId: wsId,
                appRoot: ".",
                source: "started" as const,
                frameworkLabel: "Vite",
                phase: "running" as const,
                since: 1,
                origin: APP_ORIGIN,
                port: 5173,
                revision: 1,
              },
            ],
          }),
          appForOrigin: (origin: string) =>
            origin === APP_ORIGIN ? { workspaceId: "workspace-1", appRoot: "." } : undefined,
        },
        boards: {
          snapshot: async (wsId: string) => ({
            workspaceId: wsId,
            boards: boardRunning
              ? [
                  {
                    workspaceId: wsId,
                    appRoot: ".",
                    frameworkLabel: "Vite",
                    phase: "running" as const,
                    since: 7,
                    origin: BOARD_ORIGIN,
                    port: 5174,
                    runtime: "app-vite" as const,
                    revision: 1,
                  },
                ]
              : [],
          }),
          boardForOrigin: (origin: string) =>
            boardRunning && origin === BOARD_ORIGIN
              ? { workspaceId: "workspace-1", appRoot: ".", server: "board" as const }
              : undefined,
        },
        componentSnapshots: queue,
        effectiveAppScheme: async () => {
          schemeStarted?.();
          if (schemeGate) await schemeGate.promise;
          return appScheme;
        },
      },
    },
  });

  // Seed a component card, an app frame, and a note on workspace-1
  const initial = (await fx.invoke("designCanvas:get", "chat-1")) as DesignCanvas;
  const seeded: DesignCanvas = {
    ...initial,
    frames: [
      {
        id: "comp-1",
        kind: "component",
        title: "Primary",
        x: 0,
        y: 0,
        w: 480,
        h: 236,
        appRoot: ".",
        componentFile: "src/Button.canvas.tsx",
        exportName: "Primary",
        viewport: { width: 480, height: 200 },
        scale: 1,
        colorScheme: "dark",
        pageId: "page-1",
        createdBy: "person",
      },
      {
        id: "app-1",
        kind: "app",
        title: "Home",
        x: 0,
        y: 0,
        w: 640,
        h: 436,
        appRoot: ".",
        route: "/",
        viewport: { width: 1280, height: 800 },
        scale: 0.5,
        pageId: "page-1",
        createdBy: "person",
      },
      {
        id: "note-1",
        kind: "note",
        title: "Note",
        x: 0,
        y: 0,
        w: 200,
        h: 120,
        text: "hi",
        pageId: "page-1",
        createdBy: "person",
      },
    ],
  };
  assert.equal(
    ((await fx.invoke("designCanvas:save", "chat-1", seeded, initial.revision)) as { ok: boolean })
      .ok,
    true,
  );

  // M5: design mode off is unavailable; Bot chats are refused outright by liveChat
  assert.deepEqual(
    await fx.invokeFrom(
      { sender: senderA },
      "designCanvas:captureComponentSnapshot",
      "chat-off",
      "comp-1",
    ),
    {
      error: "unavailable",
    },
  );
  await assert.rejects(
    fx.invokeFrom(
      { sender: senderA },
      "designCanvas:captureComponentSnapshot",
      "chat-bot",
      "comp-1",
    ),
    /not available/u,
  );
  assert.equal(
    await fx.invokeFrom({ sender: senderA }, "designCanvas:cancelComponentSnapshots", "chat-off"),
    false,
  );

  // Non-component frames are refused
  assert.deepEqual(
    await fx.invokeFrom(
      { sender: senderA },
      "designCanvas:captureComponentSnapshot",
      "chat-1",
      "app-1",
    ),
    {
      error: "unavailable",
    },
  );
  assert.deepEqual(
    await fx.invokeFrom(
      { sender: senderA },
      "designCanvas:captureComponentSnapshot",
      "chat-1",
      "note-1",
    ),
    {
      error: "unavailable",
    },
  );

  // Kind-strict board origin: app server running alone -> app-not-running
  assert.deepEqual(
    await fx.invokeFrom(
      { sender: senderA },
      "designCanvas:captureComponentSnapshot",
      "chat-1",
      "comp-1",
    ),
    {
      error: "app-not-running",
    },
  );
  assert.equal(renderRequests.length, 0);

  // Board running -> succeeds with main-derived URL, authoritative appScheme, clearSettled, and rendered metadata
  boardRunning = true;
  const snap = await fx.invokeFrom(
    { sender: senderA },
    "designCanvas:captureComponentSnapshot",
    "chat-1",
    "comp-1",
  );
  assert.deepEqual(snap, {
    dataUrl: "data:image/png;base64,SNAP",
    origin: BOARD_ORIGIN,
    viewport: { width: 480, height: 200 },
    appScheme: "dark",
    frameDark: true,
    width: 480,
    height: 200,
    bytes: 4,
  });
  assert.deepEqual(settledOrigins, [BOARD_ORIGIN]);
  assert.equal(
    renderRequests[0]!.url,
    `${BOARD_ORIGIN}/__aiden/card?file=src%2FButton.canvas.tsx&export=Primary`,
  );
  assert.equal(renderRequests[0]!.appScheme, "dark");
  assert.equal(renderRequests[0]!.colorScheme, "dark");

  // too-large & timeout error propagation
  nextRender = async () => ({ ok: false, reason: "too-large" });
  assert.deepEqual(
    await fx.invokeFrom(
      { sender: senderA },
      "designCanvas:captureComponentSnapshot",
      "chat-1",
      "comp-1",
    ),
    {
      error: "too-large",
    },
  );
  nextRender = async () => ({ ok: false, reason: "timeout" });
  assert.deepEqual(
    await fx.invokeFrom(
      { sender: senderA },
      "designCanvas:captureComponentSnapshot",
      "chat-1",
      "comp-1",
    ),
    {
      error: "timeout",
    },
  );

  // M4: sender-scoped cancelComponentSnapshots cancels senderA without touching senderB
  let releaseA!: () => void;
  let started = waitForRenderStart();
  nextRender = () =>
    new Promise((resolve) => {
      releaseA = () =>
        resolve({
          ok: true,
          dataUrl: "data:image/png;base64,A",
          width: 480,
          height: 200,
          bytes: 1,
        });
      activeAbort?.addEventListener("abort", () => resolve({ ok: false, reason: "empty" }), {
        once: true,
      });
    });
  appScheme = "light";
  const inFlightA = fx.invokeFrom(
    { sender: senderA },
    "designCanvas:captureComponentSnapshot",
    "chat-1",
    "comp-1",
  );
  await started;
  const queuedB = fx.invokeFrom(
    { sender: senderB },
    "designCanvas:captureComponentSnapshot",
    "chat-1",
    "comp-1",
  );
  await waitForCondition(() => queue.stats().queued >= 1, "senderB job queued");
  assert.equal(
    await fx.invokeFrom({ sender: senderA }, "designCanvas:cancelComponentSnapshots", "chat-1", [
      "comp-1",
    ]),
    true,
  );
  assert.deepEqual(await inFlightA, { error: "canceled" });
  const resB = (await queuedB) as { dataUrl?: string; appScheme?: string };
  assert.equal(resB.dataUrl, "data:image/png;base64,SNAP");
  assert.equal(resB.appScheme, "light");
  releaseA?.();

  // m1: fake sender reset cancels in-flight captures for that sender
  let releaseReset!: () => void;
  started = waitForRenderStart();
  nextRender = () =>
    new Promise((resolve) => {
      releaseReset = () =>
        resolve({
          ok: true,
          dataUrl: "data:image/png;base64,R",
          width: 480,
          height: 200,
          bytes: 1,
        });
      activeAbort?.addEventListener("abort", () => resolve({ ok: false, reason: "empty" }), {
        once: true,
      });
    });
  const resetPending = fx.invokeFrom(
    { sender: senderA },
    "designCanvas:captureComponentSnapshot",
    "chat-1",
    "comp-1",
  );
  await started;
  resetCallbacks.get(senderA)?.get("componentSnapshots")?.();
  assert.deepEqual(await resetPending, { error: "canceled" });
  releaseReset?.();

  // Main m1: sender reset firing DURING handler awaits (before queue.enqueue) cancels without rendering
  const rendersBeforeMidAwaitReset = renderRequests.length;
  let releaseScheme!: () => void;
  schemeGate = {
    promise: new Promise<void>((resolve) => {
      releaseScheme = resolve;
    }),
    resolve: () => releaseScheme(),
  };
  let schemeEntered!: () => void;
  const waitedScheme = new Promise<void>((resolve) => {
    schemeEntered = resolve;
  });
  schemeStarted = schemeEntered;
  const senderC = { id: "sender-c-mid-await" };
  const midAwaitPending = fx.invokeFrom(
    { sender: senderC },
    "designCanvas:captureComponentSnapshot",
    "chat-1",
    "comp-1",
  );
  await waitedScheme;
  schemeStarted = null;
  // Reset fires while effectiveAppScheme is pending — must already be registered before the first await!
  const resetC = resetCallbacks.get(senderC)?.get("componentSnapshots");
  assert.ok(resetC, "sender reset callback must be registered before the first await");
  resetC();
  releaseScheme();
  schemeGate = null;
  assert.deepEqual(await midAwaitPending, { error: "canceled" });
  assert.equal(
    renderRequests.length,
    rendersBeforeMidAwaitReset,
    "mid-await sender reset must never enqueue or render",
  );

  // M5: chat moves to another workspace while queued -> verifyRunning refuses unavailable without calling render
  let releaseBlocker!: () => void;
  started = waitForRenderStart();
  nextRender = () =>
    new Promise((resolve) => {
      releaseBlocker = () =>
        resolve({
          ok: true,
          dataUrl: "data:image/png;base64,BLK",
          width: 480,
          height: 200,
          bytes: 3,
        });
    });
  const blocker = fx.invokeFrom(
    { sender: senderB },
    "designCanvas:captureComponentSnapshot",
    "chat-1",
    "comp-1",
  );
  await started;
  const rendersBeforeMove = renderRequests.length;
  const queuedMove = fx.invokeFrom(
    { sender: senderA },
    "designCanvas:captureComponentSnapshot",
    "chat-1",
    "comp-1",
  );
  await waitForCondition(() => queue.stats().queued >= 1, "queuedMove job queued");
  fx.chats["chat-1"] = { ...fx.chats["chat-1"]!, workspaceId: "workspace-2" };
  releaseBlocker();
  await blocker;
  assert.deepEqual(await queuedMove, { error: "unavailable" });
  assert.equal(
    renderRequests.length,
    rendersBeforeMove,
    "render never called for chat that moved workspace while queued",
  );

  // Live off -> live-off / false
  liveEnabled = false;
  assert.deepEqual(
    await fx.invokeFrom(
      { sender: senderA },
      "designCanvas:captureComponentSnapshot",
      "chat-1",
      "comp-1",
    ),
    {
      error: "live-off",
    },
  );
  assert.equal(
    await fx.invokeFrom({ sender: senderA }, "designCanvas:cancelComponentSnapshots", "chat-1"),
    false,
  );
});

test("6c: cancelComponentSnapshots from an old renderer document never cancels a replacement document's snapshot after navigation", async (t) => {
  const { createComponentSnapshotQueue } =
    await import("../services/design-canvas/components/component-snapshot-queue.ts");
  const BOARD_ORIGIN = "http://127.0.0.1:5174";
  const resetCallbacks = new Map<object, Map<string, () => void>>();
  const sender = { id: "sender-nav" };

  let releaseOldGetChat: (() => void) | null = null;
  let blockNextGetChat = false;
  let onRenderStart: (() => void) | null = null;
  let releaseRender: (() => void) | null = null;

  const queue = createComponentSnapshotQueue({
    render: async (req) => {
      onRenderStart?.();
      onRenderStart = null;
      await new Promise<void>((resolve) => {
        releaseRender = resolve;
      });
      return {
        ok: true,
        dataUrl: "data:image/png;base64,NEWDOC",
        width: req.width,
        height: req.height,
        bytes: 6,
      };
    },
  });

  const fx = await fixture(t, {
    chats: { "chat-1": { id: "chat-1", workspaceId: "workspace-1", designMode: true } },
    extraDeps: {
      getChat: async (chatId: string) => {
        if (blockNextGetChat) {
          blockNextGetChat = false;
          await new Promise<void>((resolve) => {
            releaseOldGetChat = resolve;
          });
        }
        return fx.chats[chatId] ?? null;
      },
      senderOf: (event: unknown) => (event as { sender?: object })?.sender ?? null,
      whenSenderResets: (event: unknown, key: string, reset: () => void) => {
        const s = (event as { sender?: object })?.sender;
        if (!s) return;
        let map = resetCallbacks.get(s);
        if (!map) {
          map = new Map();
          resetCallbacks.set(s, map);
        }
        map.set(key, reset);
      },
      appFrames: {
        enabled: () => true,
        registry: () => ({ expectPlacement: () => "ok" as const }),
        apps: {
          snapshot: async (wsId: string) => ({
            workspaceId: wsId,
            target: "single" as const,
            candidates: [],
            chosen: [],
            apps: [],
          }),
          appForOrigin: () => undefined,
        },
        boards: {
          snapshot: async (wsId: string) => ({
            workspaceId: wsId,
            boards: [
              {
                workspaceId: wsId,
                appRoot: ".",
                frameworkLabel: "Vite",
                phase: "running" as const,
                since: 7,
                origin: BOARD_ORIGIN,
                port: 5174,
                runtime: "app-vite" as const,
                revision: 1,
              },
            ],
          }),
          boardForOrigin: (origin: string) =>
            origin === BOARD_ORIGIN
              ? { workspaceId: "workspace-1", appRoot: ".", server: "board" as const }
              : undefined,
        },
        componentSnapshots: queue,
        effectiveAppScheme: async () => "light",
      },
    },
  });

  const canvas = await fx.store.get("chat-1");
  const page = canvas.doc.pages[0]!;
  await fx.store.save(
    "chat-1",
    {
      ...canvas.doc,
      frames: [
        {
          id: "comp-1",
          kind: "component",
          title: "Primary",
          x: 0,
          y: 0,
          w: 260,
          h: 176,
          appRoot: ".",
          componentFile: "src/Button.canvas.tsx",
          exportName: "Primary",
          viewport: { width: 260, height: 140 },
          scale: 1,
          pageId: page.id,
          createdBy: "person",
        },
      ],
    },
    canvas.doc.revision,
  );

  // 1. Old document starts cancelComponentSnapshots; pause inside liveChat/getChat.
  blockNextGetChat = true;
  const oldCancel = fx.invokeFrom({ sender }, "designCanvas:cancelComponentSnapshots", "chat-1", [
    "comp-1",
  ]);
  for (let i = 0; i < 100 && !releaseOldGetChat; i += 1) await new Promise((r) => setTimeout(r, 5));
  assert.ok(releaseOldGetChat, "old cancel paused inside getChat");

  // 2. Renderer navigates/resets, firing the registered reset callback.
  const reset = resetCallbacks.get(sender)?.get("componentSnapshots");
  assert.ok(reset, "reset callback registered before getChat await");
  reset();

  // 3. Replacement document on the same WebContents queues a matching capture for comp-1.
  const started = new Promise<void>((resolve) => {
    onRenderStart = resolve;
  });
  const replacementCapture = fx.invokeFrom(
    { sender },
    "designCanvas:captureComponentSnapshot",
    "chat-1",
    "comp-1",
  );
  await started;

  // 4. Old document's cancel resumes — must see the reset epoch changed, return false, and leave replacementCapture running.
  releaseOldGetChat!();
  assert.equal(await oldCancel, false);

  releaseRender!();
  const res = (await replacementCapture) as { dataUrl?: string };
  assert.equal(res.dataUrl, "data:image/png;base64,NEWDOC");
});
