// Production wiring for the design canvas IPC; the handlers live in
// design-canvas.ts and are tested there.
import {
  BrowserWindow,
  clipboard,
  createTrustedIpc,
  dialog,
  ipcMain,
  nativeTheme,
  shell,
} from "../platform.js";
import { bindTrustedIpcGroup, collectHandlersForGroup } from "./define-ipc-group.js";
import { DESIGN_CANVAS_IPC_GROUP } from "./feature-lazy-groups.js";
import { normalizeAppearanceConfig } from "../../renderer/shared/appearance.js";
import { persistedChatWorkspaceId } from "../../renderer/shared/chat-workspace.js";
import { chatStore } from "../services/chat-store.js";
import { configStore } from "../services/config-store.js";
import { appearancePreview } from "../services/settings-application-effects.js";
import {
  broadcastDesignCanvasUpdate,
  designCanvasStore,
  designCanvasViews,
  designFileWatcher,
  designGrants,
  designCanvasSnapshots,
  designModeConsent,
  designAppRoots,
  designMdReader,
  designAppConsent,
  designAppFrameErrors,
  designAppServers,
  designBoardServers,
  designComponentSnapshots,
  designAppSaveWatcher,
  designMdWatcher,
  discoverWorkspaceComponents,
} from "../services/design-canvas/main.js";
import {
  designCanvasLoader,
  trackDesignCanvasViewHandlers,
} from "../services/design-canvas/lazy-main.js";
import { designRefusedWorkspaces } from "../services/design-canvas/refused-workspaces.js";
import { chatApplicationService } from "../services/chat-application-service-main.js";
import { renderDesignFrame } from "../services/design-canvas/frame-render.js";
import {
  exportStoredHtmlArtifact,
  wrapStoredHtmlArtifact,
} from "../services/gui-artifact-recovery.js";
import { generativeUiArtifactStore } from "../services/generative-ui-artifact-store.js";
import { rendererDocumentOwner } from "../services/renderer-document-owner.js";
import { designLiveEnabled, designModeEnabled } from "../services/studio/feature-flags.js";
import { installedAppNetwork } from "../services/design-canvas/app-frames/app-network-main.js";
import { renderAppFrame } from "../services/design-canvas/app-frames/app-export.js";
import { reportAnalyticsEvent } from "../services/analytics/analytics-report.js";
import { deviceBucket } from "../../renderer/shared/design-canvas/app-devices.js";
import { DESIGN_PAGE_FILE_CHANNEL, registerDesignCanvasHandlers } from "./design-canvas.js";
import { createDesignModeCardEnter, registerDesignAppHandlers } from "./design-app.js";
import { createSenderResets } from "./design-canvas-sender-resets.js";

/** Each window's reset callbacks, one per key: its reload, crash or destruction runs them (5b, S238). */
const senderResets = createSenderResets();
/** Windows whose minimize, restore, hide and show already re-count canvas presence. */
const watchedWindows = new WeakSet<Electron.BrowserWindow>();

export function registerDesignCanvasIpc(): void {
  bindTrustedIpcGroup(
    DESIGN_CANVAS_IPC_GROUP,
    createTrustedIpc(),
    collectHandlersForGroup(DESIGN_CANVAS_IPC_GROUP, (handle) => {
      // The canvas picture Aiden asked for with canvas_read {snapshot: true}.
      handle(
        "designCanvas:snapshotAnswer",
        (event, requestId: unknown, dataUrl: unknown) =>
          designModeEnabled() &&
          designCanvasSnapshots.answer(
            requestId,
            dataUrl,
            rendererDocumentOwner(event, () => new Error("Active renderer required.")),
          ),
      );
      // The person's answer on Aiden's "Enter design mode?" card. Enter turns
      // design mode on the way the Design toggle does, then tells every window;
      // when live apps are enabled it also starts the workspace's app for this window.
      const cardEnter = createDesignModeCardEnter({
        // Waits for the chat's page, so Aiden's first placement after "entered" lands there.
        setDesignMode: (chatId) =>
          chatApplicationService.setDesignMode(chatId, true, {
            rejectFeatureOwned: true,
            awaitEntry: true,
          }),
        broadcastEntered: (chatId) =>
          ipcMain.broadcast("chats:design-mode-changed", { chatId, designMode: true }),
        designApp: {
          enabled: () => designLiveEnabled(),
          entered: (input) => designAppServers.designModeEntered(input),
        },
      });
      handle("designCanvas:consentAnswer", async (event, requestId: unknown, answer: unknown) => {
        if (!designModeEnabled()) return false;
        const owner = rendererDocumentOwner(event, () => new Error("Active renderer required."));
        return designModeConsent.answer(requestId, answer, owner, cardEnter(owner));
      });
      const trackedHandle = trackDesignCanvasViewHandlers<Electron.IpcMainInvokeEvent>(handle);
      // Design mode's live apps: the person's controls and the run-app card's answer.
      registerDesignAppHandlers<Electron.IpcMainInvokeEvent>({
        enabled: () => designLiveEnabled(),
        handle: trackedHandle,
        owner: (event) =>
          rendererDocumentOwner(event, () => new Error("Active renderer required.")),
        // Index metadata only: these checks never need the transcript.
        getChat: (chatId) => chatStore.getMeta(chatId),
        workspace: (workspaceId) => configStore.getWorkspace(workspaceId),
        servers: designAppServers,
        boards: designBoardServers,
        discoverComponents: discoverWorkspaceComponents,
        // 3d (S112): the page on screen must be this chat's authoritative current page
        // (when DesignCanvasViews has one) and must exist in the chat's canvas document.
        pageOnScreen: async (chatId, pageId) => {
          const chat = await chatStore.getMeta(chatId);
          if (chat?.workspaceId) {
            const kept = await designCanvasViews.get(chatId, chat.workspaceId);
            if (kept?.pageId && kept.pageId !== pageId) return false;
          }
          const { doc } = await designCanvasStore.get(chatId);
          return doc.pages.some((page) => page.id === pageId);
        },
        consent: designAppConsent,
        saveWatchOff: (workspaceId) => designAppSaveWatcher.stoppedApps(workspaceId),
      });
      registerDesignCanvasHandlers<Electron.IpcMainInvokeEvent>({
        enabled: () => designModeEnabled(),
        designMd: {
          enabled: () => designLiveEnabled(),
          reader: designMdReader,
          appRoots: designAppRoots,
        },
        appFrames: {
          enabled: () => designLiveEnabled(),
          registry: () => installedAppNetwork()?.registry ?? null,
          clearSettled: async (origin) => {
            await installedAppNetwork()?.clearSettled(origin);
          },
          // Download draws the running app on the default session, as an export window (D18).
          renderApp: (request) =>
            renderAppFrame(request, () => installedAppNetwork()?.registry ?? null),
          apps: designAppServers,
          boards: designBoardServers,
          componentSnapshots: designComponentSnapshots,
          // 6c (B1, n3): authoritative effective appearance scheme (covers saved, previewed & system modes).
          effectiveAppScheme: async () => {
            const settings = await configStore.getSettings();
            const effective = appearancePreview.effective(
              normalizeAppearanceConfig(settings.appearance),
            );
            if (effective.mode === "dark") return "dark";
            if (effective.mode === "light") return "light";
            return nativeTheme.shouldUseDarkColors ? "dark" : "light";
          },
          discoverComponents: discoverWorkspaceComponents,
          // 3b (S88, call site 4): the person's Add ▸ Page from app…; 3c (S93, S95, call sites 5 and 6): their Add view
          // at width and Duplicate page as variant, each after the store commit.
          onAppFrameAdded: (viewportWidth) =>
            reportAnalyticsEvent("design_app_frame_added", {
              source: "person",
              device_bucket: deviceBucket(viewportWidth),
            }),
          // 4a (S127): Inspect, a chip or a comment from the inspector, after it happened.
          onPointUsed: (action) => reportAnalyticsEvent("design_point_used", { action }),
          // 5a (S227): a completed consistency check the person started, as its bucket only.
          onDriftChecked: (bucket) =>
            reportAnalyticsEvent("design_drift_checked", { count_bucket: bucket }),
          // 5c (S252): an Adopt the person confirmed, once its code change, Trash moves and canvas change all finished.
          onDirectionAdopted: () => reportAnalyticsEvent("design_direction_adopted", {}),
          // 4b (S162): each live frame's page or load error, for canvas_read.
          errors: designAppFrameErrors,
          // 3c (S96): Move page file to Trash, and the ledger's undo of a copy. Electron has no restore from the Trash.
          trash: (absolute) => shell.trashItem(absolute),
          broadcastPageFile: (outcome) => {
            try {
              ipcMain.broadcast(DESIGN_PAGE_FILE_CHANNEL, outcome);
            } catch {
              // A lost notice never changes what was done.
            }
          },
        },
        // 3c (S99): the page-file actions need the workspace's folder and a permission that lets them write.
        workspaceAccess: async (chat) => {
          const workspace = await configStore.getWorkspace(
            persistedChatWorkspaceId(chat.workspaceId),
          );
          return workspace?.folderPath
            ? { root: workspace.folderPath, permission: workspace.permission }
            : null;
        },
        handle: trackedHandle,
        trackBackgroundWork: (work) => designCanvasLoader.track(work),
        store: designCanvasStore,
        broadcast: broadcastDesignCanvasUpdate,
        // Index metadata only: these checks never need the transcript.
        getChat: (chatId) => chatStore.getMeta(chatId),
        grants: designGrants,
        views: designCanvasViews,
        senderWindowShown: (event, changed) => {
          const window = BrowserWindow.fromWebContents(event.sender);
          if (!window) return () => false;
          if (!watchedWindows.has(window)) {
            watchedWindows.add(window);
            window.on("minimize", changed);
            window.on("restore", changed);
            window.on("hide", changed);
            window.on("show", changed);
          }
          // Electron's own state, not the document's: macOS can report an occluded window's document hidden.
          return () => !window.isDestroyed() && window.isVisible() && !window.isMinimized();
        },
        // A main-frame navigation is a reload: every canvas in the window is gone.
        whenSenderResets: (event, key, reset) => senderResets(event.sender, key, reset),
        senderOf: (event) => event.sender,
        stylesWatch: designMdWatcher,
        sendFocus: (event, request) => {
          if (!event.sender.isDestroyed()) event.sender.send("designCanvas:focus", request);
        },
        workspaceRoot: async (chat) =>
          (await configStore.getWorkspace(persistedChatWorkspaceId(chat.workspaceId)))
            ?.folderPath ?? null,
        windowFor: (event) => {
          const window = BrowserWindow.fromWebContents(event.sender);
          if (!window || window.isDestroyed()) return null;
          return {
            getContentSize: () => window.getContentSize(),
            getZoomFactor: () => window.webContents.getZoomFactor(),
            capturePage: (rect) => window.webContents.capturePage(rect),
          };
        },
        // Copy as image (4c): main writes the picture, so no renderer clipboard permission is involved.
        writeClipboardImage: (image) => clipboard.writeImage(image as Electron.NativeImage),
        watcher: designFileWatcher,
        refusedWorkspaces: designRefusedWorkspaces,
        pickFile: async (event, options) => {
          const window = BrowserWindow.fromWebContents(event.sender);
          const dialogOptions: Electron.OpenDialogOptions = {
            defaultPath: options.defaultPath,
            properties: ["openFile"],
            filters: options.filters,
          };
          const result =
            window && !window.isDestroyed()
              ? await dialog.showOpenDialog(window, dialogOptions)
              : await dialog.showOpenDialog(dialogOptions);
          return result.canceled ? null : (result.filePaths[0] ?? null);
        },
        saveFile: async (event, options) => {
          const window = BrowserWindow.fromWebContents(event.sender);
          const dialogOptions: Electron.SaveDialogOptions = {
            defaultPath: options.defaultPath,
            filters: options.filters,
            properties: ["createDirectory", "showOverwriteConfirmation"],
          };
          const result =
            window && !window.isDestroyed()
              ? await dialog.showSaveDialog(window, dialogOptions)
              : await dialog.showSaveDialog(dialogOptions);
          return result.canceled || !result.filePath ? null : result.filePath;
        },
        renderFrame: renderDesignFrame,
        artifactPreview: (chatId, mediaId, theme) =>
          wrapStoredHtmlArtifact({ chatId, mediaId, theme }),
        artifactHtml: (chatId, mediaId) => generativeUiArtifactStore.htmlFor(chatId, mediaId),
        artifactTitle: async (chatId, mediaId) =>
          (await generativeUiArtifactStore.artifactFor(chatId, mediaId))?.title,
        exportArtifactSource: async (event, chatId, mediaId) => {
          const parent = BrowserWindow.fromWebContents(event.sender);
          if (!parent || parent.isDestroyed()) throw new Error("The export window is unavailable.");
          return exportStoredHtmlArtifact({ chatId, mediaId, parent });
        },
      });
    }),
  );
}
