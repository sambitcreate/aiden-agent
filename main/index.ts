import {
  app,
  BrowserWindow,
  createTrustedIpc,
  dialog,
  ipcMain,
  logger,
  powerMonitor,
  registerBroadcastReceiver,
  registerNativeHandlers,
  screen,
  shell,
  webFrameMain,
} from "./platform.js";
import { singleArg, tupleArgs } from "./trusted-ipc-core.js";
import { bindTrustedIpcGroup } from "./handlers/define-ipc-group.js";
import {
  Menu,
  Tray,
  nativeImage,
  nativeTheme,
  net,
  session,
  type IpcMainInvokeEvent,
} from "electron";
import { claimDefaultSessionWebRequest } from "./services/default-session-web-request.js";
import { claimDefaultSessionPermissions } from "./services/default-session-permissions.js";
import { existsSync, readdirSync } from "node:fs";
import path from "node:path";

import {
  registerHandlers,
  registerLazyBrowserHandlers,
  startDeferredHandlerBackgroundServices,
} from "./handlers/index.js";
import {
  closeLazyIpcGroups,
  settleInFlightLazyIpcGroups,
  type LazyIpcGroup,
} from "./handlers/lazy-ipc.js";
import { createLazyModule } from "./lazy-module.js";
import { peekLoadedSubsystem } from "./loaded-subsystems.js";
import {
  commitProcessShutdownAfter,
  isShutdownCommitted,
  processQuitFence,
} from "./process-quit-fence.js";
import {
  PRE_SHUTDOWN_BUDGET_MS,
  SHUTDOWN_ABANDONED_STEP_WAIT_MS,
  SHUTDOWN_BUDGET_MS,
  SHUTDOWN_HARD_CEILING_MS,
} from "./shutdown-budgets.js";
import {
  processTeardownRegistry,
  TEARDOWN_ORDER,
  type TeardownRunResult,
  type TeardownStepInfo,
} from "./teardown-registry.js";
import { peekBotStartupDrain } from "./services/bot-startup-drain.js";
import { loadRemoteCompanionHandlerGroups } from "./handlers/remote-companion-groups.js";
import { aidenAppNavigation } from "./services/aiden-app-navigation.js";
import { shouldRestoreAidenRemoteAtStartup } from "./services/aiden-remote-startup-restore.js";
import { rendererDocumentOwner, windowDocumentOwner } from "./services/renderer-document-owner.js";
import { prepareLocalSpeechStorage } from "./services/local-speech-models.js";
import { chatTriage, startChatTriage, stopChatTriage } from "./services/chat-triage-main.js";
import {
  registerInboxDockBadgeIpc,
  startInboxDockBadge,
  stopInboxDockBadge,
} from "./services/inbox-dock-badge-main.js";
import { applyDockIcon } from "./services/dock-icon.js";
import {
  createLinuxBackgroundTrayController,
  shouldShowLinuxBackgroundTray,
} from "./services/linux-background-tray.js";
import { chatReadMarkers } from "./services/chat-read-markers-main.js";
import { browserLocalServers, externalUrl } from "./services/browser/core.js";
import { devicesEnabled } from "./services/devices/feature-flag.js";
import { forwardTrackpadScrollEnd } from "./services/devices/trackpad-scroll-end.js";
import { getPreloadPath, getWindowUrl, rendererOrigin } from "./windows/window-paths.js";
import { installMainWindowNavigation } from "./windows/main-window-navigation.js";
import type { AppFrameRegistry } from "./services/design-canvas/app-frames/app-frame-registry.js";
import type { AppNetwork } from "./services/design-canvas/app-frames/app-network-main.js";
import { aidenLoopbackPorts } from "./services/loopback-ports.js";
import { installMainWindowConsole } from "./windows/main-window-console.js";
import { installAppBridge } from "./services/design-canvas/app-frames/app-bridge-main.js";
import { url as inspectorUrl } from "node:inspector";
import {
  mainWindowOptions,
  resolveMainWindowBackdrop,
  resolveMainWindowOpaqueBackground,
  resolveMainWindowTranslucentSidebar,
  syncMainWindowBackdrop,
  type MainWindowBackdrop,
} from "./windows/main-window-options.js";
import {
  createWindowControlHandlers,
  trackWindowControlsState,
  WINDOW_CONTROL_IPC_GROUP,
  WINDOW_STATE_NOTIFICATION_CHANNEL,
} from "./handlers/window-controls.js";
import { resolveWindowChrome } from "../renderer/shared/window-chrome.js";
import {
  initShortcut,
  initDictationShortcut,
  initQuickChatShortcut,
  initAssistantShortcut,
  applyShortcutFromSettings,
  disposeShortcut,
  initShortcutBindingsChanged,
  isDictationShortcutActive,
} from "./services/shortcut.js";
import { configStore } from "./services/config-store.js";
import { registerPortableWriteObserver, reloadPortableConfig } from "./services/portable-config.js";
import { registerTerminalServiceLoader } from "./services/terminal-loader-main.js";
import {
  createLastSafeSnapshotReload,
  createPortableConfigWatcher,
  createThrottledTrigger,
} from "./services/portable-config-watch-core.js";
import { aidenConfigDir } from "./services/aiden-config-dir.js";
import { PORTABLE_CONFIG_FILENAME } from "./services/portable-config-core.js";
import { startPortableConfigFsWatch } from "./services/portable-config-fs-watch.js";
import { setPortableCredentialSnapshotListener } from "./services/portable-credential-snapshot.js";
import {
  normalizeAppearanceConfig,
  type AppearanceConfig,
  type DockIconPreference,
} from "../renderer/shared/appearance.js";
import { appearanceEvents, appearancePreview } from "./services/appearance-events-main.js";
import { usageStore } from "./services/usage-store.js";
import {
  closeRendererBeforeShutdown,
  type DeadlineOutcome,
  joinInFlight,
  requireWithinDeadline,
  withDeadline,
} from "./services/quit-barrier.js";
import { isPackagedRuntime } from "./runtime-mode.js";
import { configureLinuxMainStartup } from "./linux-wayland-vulkan-core.js";
import { currentRuntimeProfile } from "./runtime-profile.js";
import { appUpdateService } from "./services/app-updater.js";
import { listRegularDesktopChats } from "./services/chat-read-main.js";
import {
  AIDEN_PROTOCOL_SCHEME,
  createDeepLinkCoordinator,
  shouldRegisterDeepLinkProtocol,
} from "./services/deep-link.js";
import type {
  AppUpdateCheckResult,
  AppUpdateRestartResult,
} from "../renderer/shared/app-update.js";
import { devLogPath } from "./services/dev-log.js";
import {
  flushDiagnosticJournal,
  pruneExpiredDiagnosticJournal,
  writeDiagnosticEvent,
} from "./services/diagnostic-journal.js";
import { hasPersistedBotState, startBotApplication } from "./services/bot-startup-core.js";
import { openProcessStartupIpcAdmission } from "./services/startup-ipc-admission.js";
import { projectDiagnosticError } from "./services/diagnostics-contract.js";
import { flushDiagnosticHealth } from "./services/diagnostic-health.js";
import { pruneExpiredDiagnosticCrashDumps } from "./services/diagnostic-support.js";
import {
  analyticsService,
  installAnalyticsCrashCapture,
} from "./services/analytics/analytics-main.js";
import { registerAppPathOpener } from "./services/app-navigation.js";
import {
  effectiveBindings,
  migrateLegacyKeybindings,
  setUnavailableCommandCapabilities,
} from "../renderer/shared/keybindings.js";
import { applicationMenuTemplate, parseMenuCommandIds } from "./services/application-menu-core.js";
import type { NotificationChannel } from "../renderer/preload-channels.js";
import type { AppSettings } from "./services/types.js";
import { ONBOARDING_COMPLETE_STORAGE_KEY } from "../renderer/shared/onboarding.js";
import { createRendererReadinessGate } from "./services/renderer-readiness-core.js";
import { createSupersedingTaskGate } from "./services/superseding-task-core.js";
import {
  loadSubagentPackagedSoakSession,
  SUBAGENT_PACKAGED_SOAK_CHAT_ID,
  SUBAGENT_PACKAGED_SOAK_CHAT_PATH,
  requiresSubagentPackagedSoakFailureExit,
  subagentPackagedSoakAction,
  tryFinalizeSubagentPackagedSoakQuitReceipt,
  writeSubagentPackagedSoakReceipt,
  type SubagentPackagedSoakSession,
} from "./services/subagents/subagent-packaged-soak-core.js";
import { subagentsEnabled } from "./services/subagents/feature-flag.js";
import { piRuntimeEffectStore } from "./services/pi-runtime-effect-store.js";
import { memoryStore } from "./services/memory-store-main.js";
import { displayImageArtifactStore } from "./services/display-image-artifact-store.js";
import { toolOutputStore } from "./services/tool-output-store.js";
import { generativeUiArtifactStore } from "./services/generative-ui-artifact-store.js";
import { registerGenerativeUiProtocol } from "./services/generative-ui-protocol.js";
import { registerChatAttachmentProtocol } from "./services/chat-attachment-protocol.js";
import {
  disposeVisualSnapshots,
  installVisualSnapshotQueue,
} from "./services/visual-snapshot-service.js";
import { registerCustomSchemes } from "./services/custom-schemes.js";
import {
  createImagesEnabled,
  designLiveEnabled,
  designModeEnabled,
  studioAssetsEnabled,
  studioCapabilities,
} from "./services/studio/feature-flags.js";
import { applyDesignLiveSwitches } from "./services/design-canvas/app-frames/app-frame-switches.js";
import {
  closeGuardDiscardPrompt,
  closeGuardSavingPrompt,
  type CloseGuardSources,
} from "./services/close-guard-prompt.js";
import {
  DESIGN_VIEWS_SHUTDOWN_DRAIN_BUDGET_MS,
  designCanvasLoader,
} from "./services/design-canvas/lazy-main.js";
import {
  ImageQuitCoverage,
  imageRunsAllowQuit,
} from "./services/create-images/quit-confirm-core.js";
import { registerStudioAssetProtocol } from "./services/studio-assets/protocol.js";
import {
  installStudioAssetProtocol,
  startStudioAssets,
} from "./services/studio-assets/startup-core.js";
import { studioAssetGrants, studioAssetStore } from "./services/studio-assets/main.js";
import { addProtectedAgentConfigRoots } from "./services/protected-agent-config-paths.js";
import { flushSubagentRuntimeDiagnostics } from "./services/subagents/subagent-runtime-journal.js";
import { chatStore } from "./services/chat-store.js";
import { EmptyChatMigrationSnapshotError } from "./services/empty-chat-migration.js";
import { ensureUserDataDir } from "./services/data-store.js";
import { recoverStagedArtifactsAtStartup } from "./services/staged-artifact-startup-recovery.js";
import { cleanUpRetiredData } from "./services/retired-model-scoring-cleanup.js";
import { initializeAidenLiveService } from "./services/aiden-live-thread-recovery.js";
import { decideRendererRecovery } from "./services/renderer-crash-recovery.js";
import { mainWindowState } from "./services/main-window-state.js";
import {
  createLifecycleCheck,
  createShutdownReactivationController,
  createUpdateInstallIntent,
  hasShutdownBegun,
  isTerminalShutdownState,
  settleUpdateInstallQuit,
  shouldQuitAfterAllWindowsClose,
  shouldReleaseAuxiliaryWindows,
  whenLifecycleCheckFree,
  type ProtectedWindowAction,
} from "./application-lifecycle-core.js";
import { isAuxiliaryWindow } from "./windows/auxiliary-windows.js";
import { hostPlatformCapabilities } from "./services/host-platform-capabilities.js";
import { reconcileChatScopedStores } from "./services/startup-chat-reconciliation.js";
import {
  hasPendingWorktreeDeletionJournals,
  hasSubagentStartupState,
  isEmptyChatMigrationCompleted,
} from "./services/startup-fast-path-checks.js";
import { chatSurface } from "../renderer/shared/chat-visibility.js";
import { mcpServerOffersTools } from "../renderer/shared/mcp-exposure.js";
import { hasPlaintextMcpFields } from "./services/mcp-field-secrets-core.js";
import { goalTurnHooks, installGoalTurnHooks } from "./services/goal/goal-turn-hooks.js";

const terminalOutputTails = new Map<string, string>();
function observeTerminalOutputForBrowser(workspaceId: string, data: string): void {
  if (isTerminalShutdown()) return;
  const loadedBrowser = peekLoadedSubsystem("browserService");
  if (loadedBrowser) {
    loadedBrowser.observeTerminalOutput(workspaceId, data);
    return;
  }
  const tail = ((terminalOutputTails.get(workspaceId) ?? "") + data).slice(-8_192);
  terminalOutputTails.set(workspaceId, tail);
  if (terminalOutputTails.size > 100) {
    terminalOutputTails.delete(terminalOutputTails.keys().next().value!);
  }
  if (!tail.slice(-(data.length + 256)).includes("://")) return;
  if (browserLocalServers(tail).length === 0) return;
  if (isTerminalShutdown()) return;
  void browserModule
    .load()
    .then(({ browserService }) => {
      if (isTerminalShutdown()) return;
      browserService.observeTerminalOutput(workspaceId, tail);
    })
    .catch(() => undefined);
}

const browserModule = createLazyModule(() => import("./services/browser/service.js"));
const terminalModule = createLazyModule(async () => {
  const mod = await import("./services/terminal.js");
  mod.terminalService.setOutputObserver(observeTerminalOutputForBrowser);
  if (!shutdownHasBegun()) {
    try {
      const { OpencodePtyDaemon } = await import("./services/opencode-pty-daemon.js");
      const daemon = new OpencodePtyDaemon({
        runtimeRoot: path.join(app.getPath("userData"), "pty"),
        isPackaged: isPackagedRuntime(),
        log: {
          info: (message, details) => logger.info("terminal", message, details),
          warn: (message, details) => logger.warn("terminal", message, details),
        },
      });
      mod.terminalService.installDaemon(daemon, (error) => {
        logger.warn(
          "terminal",
          "Persistent terminal daemon unavailable; falling back to in-process node-pty.",
          error,
        );
      });
      await mod.terminalService.adoptHandoff();
    } catch (error) {
      logger.warn(
        "terminal",
        "Could not initialize persistent terminal daemon; terminals will use in-process node-pty.",
        error,
      );
    }
    try {
      const { terminalService } = mod;
      const { TerminalHistoryStore } = await import("./services/terminal-history.js");
      terminalService.installHistoryStore(await TerminalHistoryStore.create());
    } catch (error) {
      logger.warn(
        "terminal",
        "Persisted terminal history is unavailable; terminals will remain session-only.",
        error,
      );
    }
  }
  return mod;
});
const llmClientModule = createLazyModule(() => import("./services/llm-client.js"));
const subagentRuntimeModule = createLazyModule(
  () => import("./services/subagents/child-agent-runtime.js"),
);
const subagentHealthMetricsModule = createLazyModule(
  () => import("./services/subagents/subagent-health-metrics.js"),
  { allowLoadAfterShutdown: true },
);
const subagentRunStoreModule = createLazyModule(
  () => import("./services/subagents/subagent-run-store.js"),
);
const backgroundSubagentModule = createLazyModule(
  () => import("./services/subagents/background-subagent-main.js"),
);
const subagentAgentsServiceModule = createLazyModule(
  () => import("./services/subagents/subagent-agents-service-main.js"),
);
const subagentWatchdogServiceModule = createLazyModule(
  () => import("./services/subagents/watchdog/subagent-watchdog-service-main.js"),
);
const aidenRemoteModule = createLazyModule(() => import("./services/aiden-remote-service-main.js"));
const scheduleModule = createLazyModule(() => import("./services/schedule-service.js"));
const scheduledTaskTriggersModule = createLazyModule(
  () => import("./services/scheduled-task-triggers-main.js"),
);
const devicesHandlerModule = createLazyModule(() => import("./handlers/devices.js"));
const createImagesModule = createLazyModule(() => import("./services/create-images/main.js"));
const mcpModule = createLazyModule(() => import("./services/mcp.js"));
const mcpServerSaveModule = createLazyModule(() => import("./services/mcp-server-save.js"));
const mcpCredentialCleanupModule = createLazyModule(
  () => import("./services/mcp-credential-cleanup.js"),
);
const providerCredentialRotationModule = createLazyModule(
  () => import("./services/provider-credential-rotation.js"),
);
const foundationModelsModule = createLazyModule(
  () => import("./services/foundation-models-connection.js"),
);
const dictationModule = createLazyModule(() => import("./services/dictation.js"));
const quickChatModule = createLazyModule(() => import("./windows/quick-chat-window.js"));
const botBubblesModule = createLazyModule(() => import("./windows/bot-bubbles-window.js"));
const hookServiceModule = createLazyModule(() => import("./services/hooks/hook-service-main.js"));
const visualSnapshotMainModule = createLazyModule(
  () => import("./services/visual-snapshot-main.js"),
);
const followThroughModule = createLazyModule(
  () => import("./services/follow-through/follow-through-main.js"),
);
const goalModule = createLazyModule(() => import("./services/goal/goal-main.js"));
const keepAwakeModule = createLazyModule(() => import("./services/keep-awake/keep-awake-main.js"));
const piCompactionSessionStoreModule = createLazyModule(
  () => import("./services/pi-compaction-session-store.js"),
);
const chatApplicationModule = createLazyModule(
  () => import("./services/chat-application-service-main.js"),
);
const chatInboxForgetModule = createLazyModule(
  () => import("./services/chat-application-service.js"),
);
const workspaceApplicationModule = createLazyModule(
  () => import("./services/workspace-application-service-main.js"),
);
const emptyChatMigrationModule = createLazyModule(
  () => import("./services/empty-chat-migration-main.js"),
);
const workspaceArtifactsModule = createLazyModule(
  () => import("./services/workspace-artifacts/main.js"),
);
const onboardingResetModule = createLazyModule(() => import("./services/onboarding-reset.js"));
const onboardingStateModule = createLazyModule(() => import("./services/onboarding-state.js"));
const chatDeletionRecoveryModule = createLazyModule(
  () => import("./services/chat-deletion-reconciliation.js"),
);
const gitWorktreeRecoveryModule = createLazyModule(async () => {
  const [git, worktreeRecovery] = await Promise.all([
    import("./services/git.js"),
    import("./services/managed-worktree-deletion-recovery.js"),
  ]);
  return { ...git, ...worktreeRecovery };
});
const botStartupBundleModule = createLazyModule(async () => {
  const [appService, connectionSetup] = await Promise.all([
    import("./services/bot-application-service-main.js"),
    import("./services/bot-connection-setup.js"),
  ]);
  return { ...appService, ...connectionSetup };
});
const appNetworkModule = createLazyModule(
  () => import("./services/design-canvas/app-frames/app-network-main.js"),
);
const appServiceWorkerOriginsModule = createLazyModule(
  () => import("./services/design-canvas/app-frames/app-sw-origins.js"),
);
const designAppJobsBridgeModule = createLazyModule(
  () => import("./services/design-canvas/app-jobs-bridge.js"),
);

function isAidenRemoteKeepingAppAlive(): boolean {
  return peekLoadedSubsystem("aidenRemote")?.aidenRemoteServiceKeepsApplicationAlive() === true;
}

// Supporting Wayland compositors can register Electron global shortcuts
// through the desktop portal instead of relying on X11 key grabs, and
// packaged Linux builds pin their runtime desktop entry identity.
configureLinuxMainStartup(app, { isPackaged: isPackagedRuntime() });

// A page's <link rel="dns-prefetch"> asks the network service to resolve its
// host directly, ignoring the session's proxy, so a design page drawn in the
// offline export session could still leak a host name to the system resolver.
// This Blink setting is process-wide: it stops only those speculative hints,
// not the resolution a real request makes, and Aiden's own pages use none.
// Being process-wide, it also turns off DNS prefetch and preconnect hints for
// sites in the in-app browser, an accepted small cost in page-load speed.
app.commandLine.appendSwitch("blink-settings", "dnsPrefetchingEnabled=false");

// With live app frames on, a page's own focus() can't take the keys from Aiden
// until the person clicks into it (S75, K1; the iframes' policy asks for this).
applyDesignLiveSwitches(app.commandLine, designLiveEnabled());

registerCustomSchemes({
  studioAssets: studioAssetsEnabled(),
  designMode: designModeEnabled(),
});

// Commands behind a flag that is off claim no shortcut, so they never block a
// person's own binding or leave a saved `disabled` override behind.
const studio = studioCapabilities();
setUnavailableCommandCapabilities(
  (["createImages", "designMode", "designLive"] as const).filter(
    (capability) => !studio[capability],
  ),
);

const ownsSingleInstanceLock = app.requestSingleInstanceLock();

let mainWindow: BrowserWindow | null = null;
/** Live app frames (design mode v2 Phase 3a): set by the design wiring unless AIDEN_DESIGN_LIVE=0. */
let appFrameRegistry: AppFrameRegistry | null = null;
let appNetwork: AppNetwork | null = null;
const appFrameOwnPorts = (): ReadonlySet<number> =>
  appNetwork?.ownPorts() ?? aidenLoopbackPorts.snapshot();
let lastMainWindowAppearance: AppearanceConfig | null = null;
let lastMainWindowBackdrop: MainWindowBackdrop | undefined;

function applyMainWindowAppearance(appearance: AppearanceConfig): void {
  lastMainWindowAppearance = appearance;
  lastMainWindowBackdrop = syncMainWindowBackdrop(
    mainWindow,
    appearance,
    nativeTheme.shouldUseDarkColors,
    process.platform,
    lastMainWindowBackdrop,
  );
}
const mainWindowLoads = createSupersedingTaskGate();
const rendererReadiness = createRendererReadinessGate();
let resolveShortcutInitialization: (() => void) | null = null;
const shortcutInitializationPromise = new Promise<void>((resolve) => {
  resolveShortcutInitialization = resolve;
});
const EMPTY_CLOSE_GUARD = {
  dirty: false,
  gitBusy: false,
  path: undefined as string | undefined,
  saving: false,
  sources: undefined as CloseGuardSources | undefined,
};
let closeGuard = { ...EMPTY_CLOSE_GUARD };
let protectedAction: ProtectedWindowAction | null = null;
let forceAppQuit = false;
let cleanupStarted = false;
const lifecycleCheck = createLifecycleCheck((error) =>
  logger.error("main", "A window action queued after a lifecycle check failed.", error),
);
let shutdownStarted = false;
/** In-flight image requests a last-window close already got a "quit" answer for; the quit it triggers asks only about more. */
const imageQuitCoverage = new ImageQuitCoverage();
const updateInstall = createUpdateInstallIntent({
  shutdownStarted: () => shutdownStarted,
  onWithdrawn: () => appUpdateService.announceSnapshot(),
});
let pendingPackagedSubagentSoakReceipt: SubagentPackagedSoakSession | undefined;
const disposeAppUpdateStateSubscription = appUpdateService.subscribe((snapshot) => {
  ipcMain.broadcast("app:update-state", snapshot);
});

const SUBAGENT_PACKAGED_SOAK_WAIT_MS = 30_000;
const SUBAGENT_PACKAGED_SOAK_POLL_MS = 25;

// These scripts are fixed at build time. The strict one-shot control record
// selects only among their named actions; it never supplies a selector, route,
// prompt, or JavaScript source.
const SUBAGENT_PACKAGED_SOAK_SEND_SCRIPT = `(() => {
  const input = document.querySelector("textarea");
  const send = document.querySelector('button[aria-label="Send message"]');
  if (!(input instanceof HTMLTextAreaElement) || !(send instanceof HTMLButtonElement)) return false;
  const prompt = "Run the fixed subagent lifecycle probe.";
  // The composer starts with a disabled Send button. Fill it first, then let
  // React commit the input event before a later fixed poll performs the click.
  if (input.value !== prompt) {
    const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set;
    if (setter) setter.call(input, prompt);
    else input.value = prompt;
    input.dispatchEvent(new Event("input", { bubbles: true }));
    return false;
  }
  if (send.disabled) return false;
  send.click();
  return true;
})()`;

const SUBAGENT_PACKAGED_SOAK_STOP_SCRIPT = `(() => {
  const stop = document.querySelector('button[aria-label="Stop generating"]');
  if (!(stop instanceof HTMLButtonElement) || stop.disabled) return false;
  stop.click();
  return true;
})()`;

const SUBAGENT_PACKAGED_SOAK_SETTINGS_VISIBLE_SCRIPT =
  "Boolean(document.querySelector('nav[aria-label=\"Settings\"]'))";

// The failure callout is the renderer's own generation error. This fixed,
// test-only reader makes a failed packaged smoke actionable without exposing
// an automation surface or accepting any caller-controlled selector.
const SUBAGENT_PACKAGED_SOAK_GENERATION_ERROR_SCRIPT = `(() => {
  const prefix = "Generation failed";
  const error = Array.from(document.querySelectorAll("div"))
    .map((element) => element.textContent?.trim() ?? "")
    .filter((text) => text.startsWith(prefix) && text.length > prefix.length)
    .sort((left, right) => left.length - right.length)[0];
  return error ? error.slice(prefix.length).trim() : null;
})()`;

function resetRendererReadiness(): void {
  rendererReadiness.reset();
}

function hasCloseGuard(): boolean {
  return closeGuard.dirty || closeGuard.gitBusy || closeGuard.saving;
}

function confirmProtectedAction(window: BrowserWindow, action: "close" | "reload"): boolean {
  if (closeGuard.gitBusy) {
    dialog.showMessageBoxSync(window, {
      type: "info",
      title: "Git operation in progress",
      message: `Wait for the current Git operation to finish before ${action === "close" ? "closing Aiden" : "reloading"}.`,
      buttons: ["Keep Aiden Open"],
      defaultId: 0,
      cancelId: 0,
      noLink: true,
    });
    return false;
  }
  if (closeGuard.saving) {
    const prompt = closeGuardSavingPrompt(closeGuard.sources, action);
    dialog.showMessageBoxSync(window, {
      type: "info",
      title: prompt.title,
      message: prompt.message,
      buttons: prompt.buttons,
      defaultId: 0,
      cancelId: 0,
      noLink: true,
    });
    return false;
  }
  if (!closeGuard.dirty) return true;
  const prompt = closeGuardDiscardPrompt(closeGuard.sources, closeGuard.path, action);
  const response = dialog.showMessageBoxSync(window, {
    type: "warning",
    title: prompt.title,
    message: prompt.message,
    detail: prompt.detail,
    buttons: prompt.buttons,
    defaultId: 0,
    cancelId: 0,
    noLink: true,
  });
  return response === 1;
}

/**
 * Startup steps that run after a quit began would restart services the
 * shutdown already stopped, so each late step checks this first.
 */
function shutdownHasBegun(): boolean {
  return hasShutdownBegun({
    shutdownStarted,
    forceAppQuit,
    shutdownCommitted: isShutdownCommitted(),
    cleanupStarted,
  });
}

function terminalShutdownState() {
  return {
    forceAppQuit,
    shutdownCommitted: isShutdownCommitted(),
    cleanupStarted,
  };
}

function isTerminalShutdown(): boolean {
  return isTerminalShutdownState(terminalShutdownState());
}

let activeDeepLinkCoordinator: ReturnType<typeof createDeepLinkCoordinator> | null = null;
const shutdownReactivation = createShutdownReactivationController<BrowserWindow>({
  getTerminalShutdownState: terminalShutdownState,
  getProtectedAction: () => protectedAction,
  getMainWindow: () => mainWindow,
  refreshFoundationModelsStatus: () => refreshFoundationModelsStatus(),
  showMainWindow: () => showMainWindow(),
  handleIncomingUrl: (url) => activeDeepLinkCoordinator?.handleIncomingUrl(url) ?? "rejected",
  handleArgv: (argv) => activeDeepLinkCoordinator?.handleArgv(argv) ?? "none",
  requestWindowClose: (window) => {
    void requestWindowClose(window);
  },
  disposeRendererReadiness: () => rendererReadiness.dispose(),
});

let registeredLazyHandlerGroups: LazyIpcGroup[] = [];
let disposeScheduleResumeWake: (() => void) | undefined;
let disposePortableConfigWatchers: (() => void) | undefined;

function cleanupApplication(): void {
  if (cleanupStarted) return;
  cleanupStarted = true;
  rendererReadiness.dispose();
  disposeScheduleResumeWake?.();
  disposeScheduleResumeWake = undefined;
  disposePortableConfigWatchers?.();
  disposePortableConfigWatchers = undefined;
  closeLazyIpcGroups(registeredLazyHandlerGroups);
  disposeAppUpdateStateSubscription();
  appUpdateService.dispose();
  disposeShortcut();
  linuxBackgroundTray.dispose();
  peekLoadedSubsystem("dictation")?.disposeDictation();
  peekLoadedSubsystem("quickChatWindow")?.destroyQuickChat();
  peekLoadedSubsystem("botBubblesWindow")?.destroyBotBubbleOverlays();
  peekLoadedSubsystem("localSpeech")?.disposeLocalSpeech();
  peekLoadedSubsystem("foundationModels")?.disposeFoundationModelsConnection();
  peekLoadedSubsystem("formFillRuntime")?.dispose();
  peekLoadedSubsystem("computerUseStatus")?.invalidate();
  peekLoadedSubsystem("scheduleService")?.stop();
  // Synchronously, so no trigger timer fires once cleanup has begun.
  peekLoadedSubsystem("scheduledTaskTriggers")?.stopScheduledTaskTriggers();
  peekLoadedSubsystem("keepAwake")?.stopKeepAwake();
  stopChatTriage();
  stopInboxDockBadge();
  const llmClient = peekLoadedSubsystem("llmClient");
  if (llmClient) llmClient.abortAll();
  const geminiLive = peekLoadedSubsystem("geminiLiveService");
  if (geminiLive) void geminiLive.shutdown();
  const loadedBackgroundSubagent =
    peekLoadedSubsystem("backgroundSubagents") ?? backgroundSubagentModule.peek();
  if (loadedBackgroundSubagent) {
    loadedBackgroundSubagent.backgroundSubagentNoticesMain.dispose();
    loadedBackgroundSubagent.backgroundSubagentMain.abortAll();
  }
  const subagentRuntimeRegistry = peekLoadedSubsystem("subagentRuntimeRegistry");
  if (subagentRuntimeRegistry) subagentRuntimeRegistry.abortAll();
  peekLoadedSubsystem("botSkillContentWatcher")?.dispose();
  peekLoadedSubsystem("workspaceGitWatchers")?.disposeWorkspaceGitWatchers();
  const loadedDesignCanvas = peekLoadedSubsystem("designCanvas");
  if (loadedDesignCanvas) {
    loadedDesignCanvas.designFileWatcher.clearAll();
    // Design mode 4b (S181): no app save watch outlives quit.
    loadedDesignCanvas.designAppSaveWatcher.closeAll();
    // 6a/6c: no component board server timer or offscreen snapshot capture outlives quit.
    loadedDesignCanvas.designComponentSnapshots.dispose();
    loadedDesignCanvas.designBoardServers.dispose();
    // 5b (S238): nor a DESIGN.md watch.
    loadedDesignCanvas.designMdWatcher.closeAll();
  }
  peekLoadedSubsystem("geminiLiveTranscription")?.dispose();
  const mcp = peekLoadedSubsystem("mcpManager");
  if (mcp) void mcp.closeAll({ final: true });
}

interface PendingShutdownStep {
  readonly label: string;
}

const pendingShutdownSteps = new Set<PendingShutdownStep>();
const pendingStepByInfo = new WeakMap<TeardownStepInfo, PendingShutdownStep>();

/** Run one shutdown step within its budget; a miss or failure is logged, never fatal. */
async function settleShutdownStep<T>(
  scope: string,
  label: string,
  budgetMs: number,
  step: () => PromiseLike<T> | T,
): Promise<DeadlineOutcome<T>> {
  const pending: PendingShutdownStep = { label };
  pendingShutdownSteps.add(pending);
  try {
    const outcome = await withDeadline(step, budgetMs);
    if (outcome.status === "timed-out") {
      logger.warn(scope, `${label} did not finish within the shutdown budget.`);
    } else if (outcome.status === "rejected") {
      logger.warn(scope, `${label} did not finish cleanly.`, outcome.error);
    }
    return outcome;
  } finally {
    pendingShutdownSteps.delete(pending);
  }
}

function armShutdownCeiling(): () => void {
  const timer = setTimeout(() => {
    logger.error(
      "main",
      `Shutdown exceeded ${SHUTDOWN_HARD_CEILING_MS / 1000}s; exiting without waiting for: ${
        [...new Set([...pendingShutdownSteps].map((step) => step.label))].join(", ") ||
        "unknown work"
      }.`,
    );
    forceAppQuit = true;
    app.exit(1);
  }, SHUTDOWN_HARD_CEILING_MS);
  timer.unref();
  return () => clearTimeout(timer);
}

/**
 * Start the application shutdown, or join the one already running. A caller
 * that arrives while another path (for example `before-quit` after the last
 * window was destroyed) is shutting down waits for that shutdown, so it sees
 * whether Aiden actually quit or stayed open.
 */
const shutdownAndQuit = joinInFlight((settingsPrepared: boolean = false) =>
  runShutdownAndQuit(settingsPrepared),
);

async function runShutdownAndQuit(settingsPrepared: boolean): Promise<void> {
  if (shutdownStarted) return;
  shutdownStarted = true;
  // The one record that says a quit got past its confirmations, so a quit that
  // never finishes shows whether shutdown work or a prompt held it.
  logger.info("electron-lifecycle", "Application shutdown started", {
    settingsPrepared,
  });
  peekLoadedSubsystem("llmClient")?.setQuitInProgress(true);
  // Pre-shutdown durability gates succeeded; commit the terminal quit fence so
  // lazy subsystems and background Bot startup paths refuse new initialization.
  const quitGate = await commitProcessShutdownAfter(processQuitFence, () =>
    settingsPrepared ? undefined : prepareComputerUseForQuit(),
  );
  if (!quitGate.committed) {
    shutdownStarted = false;
    updateInstall.withdraw();
    peekLoadedSubsystem("llmClient")?.setQuitInProgress(false);
    peekLoadedSubsystem("computerUseSettings")?.resumeAfterCancelledShutdown();
    logger.error(
      "main",
      "Computer Use state was not durable; Aiden will stay open.",
      quitGate.error,
    );
    return;
  }
  shutdownReactivation.onTerminalShutdownCommitted();
  const disarmShutdownCeiling = armShutdownCeiling();
  processTeardownRegistry.setHooks({
    onStepStart: (step) => {
      const pending: PendingShutdownStep = { label: step.label };
      pendingStepByInfo.set(step, pending);
      pendingShutdownSteps.add(pending);
    },
    onStepFinish: (step, outcome) => {
      const pending = pendingStepByInfo.get(step);
      if (pending) {
        pendingStepByInfo.delete(step);
        pendingShutdownSteps.delete(pending);
      }
      if (outcome.status === "timed-out") {
        logger.warn(step.scope, `${step.label} did not finish within the shutdown budget.`);
      } else if (outcome.status === "rejected") {
        logger.warn(step.scope, `${step.label} did not finish cleanly.`, outcome.error);
      }
    },
  });

  let parentSettled = true;
  let backgroundSubagentsSettled = true;
  let subagentsSettled = true;

  // Close lazy IPC admission before peeking loaded subsystems so untouched
  // handler groups are never imported during quit, in-flight imports cannot
  // register or dispatch, and already-loaded groups refuse new invokes while
  // teardown runs.
  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.LISTENERS,
    scope: "handlers",
    label: "In-flight IPC module loads",
    budgetMs: SHUTDOWN_BUDGET_MS.lazyIpcLoads,
    run: async () => {
      closeLazyIpcGroups(registeredLazyHandlerGroups);
      if (registeredLazyHandlerGroups.some((group) => group.peekInFlight() !== null)) {
        await settleInFlightLazyIpcGroups(registeredLazyHandlerGroups);
      }
      // Quitting ends Aiden's work, so nothing is left to keep the computer awake for.
      peekLoadedSubsystem("keepAwake")?.stopKeepAwake();
      // No goal reviews or rounds start while generations stop: the quit's aborts aren't the person's Stop.
      peekLoadedSubsystem("goalLoop")?.shutdownGoalLoop();
    },
  });

  // First, so no further chat or worktree is deleted while the rest of the app stops.
  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.STORAGE_AND_VOICE,
    scope: "main",
    label: "Storage cleanup",
    budgetMs: SHUTDOWN_BUDGET_MS.storageCleanup,
    run: async () => {
      const loadedStorageUsage = peekLoadedSubsystem("storageUsageService");
      if (loadedStorageUsage) await loadedStorageUsage.shutdown();
    },
  });

  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.STORAGE_AND_VOICE,
    scope: "voice",
    label: "Gemini Live",
    budgetMs: SHUTDOWN_BUDGET_MS.geminiLive,
    run: async () => {
      const loadedGeminiLive = peekLoadedSubsystem("geminiLiveService");
      if (loadedGeminiLive) await loadedGeminiLive.shutdown();
    },
  });

  // Settle parent generations before registry teardown. A child can still be
  // constructing tools before it is registered, and its bounded drain must
  // record any cleanup miss before a packaged-soak receipt is written.
  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.GENERATIONS,
    scope: "main",
    label: "Parent generations",
    run: async () => {
      const llmClient =
        peekLoadedSubsystem("llmClient") ??
        (await llmClientModule.peekOrAwaitInFlight())?.llmClient;
      if (!llmClient) return;
      llmClient.abortAll();
      const parentShutdown = await settleShutdownStep(
        "main",
        "Parent generations",
        SHUTDOWN_BUDGET_MS.parentGenerations,
        () => llmClient.shutdown(),
      );
      parentSettled = parentShutdown.status === "fulfilled" && parentShutdown.value;
      if (parentShutdown.status === "fulfilled" && !parentSettled) {
        logger.warn(
          "main",
          "Parent generation did not settle before the shutdown deadline; forcing application shutdown.",
        );
      }
    },
  });

  // Best-effort drain of queued post-turn side effects (artifact cleanup,
  // canvas placement, helper transcripts) before design views and accounting
  // flush. Never folded into parentSettled / soak lifecycle status.
  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.BACKGROUND_WORK,
    scope: "main",
    label: "Post-turn settlement",
    budgetMs: SHUTDOWN_BUDGET_MS.postTurnSettlement,
    run: async () => {
      const loadedLlmClient = peekLoadedSubsystem("llmClient");
      if (!loadedLlmClient) return;
      const drained = await loadedLlmClient.flushPostTurnSettlement(
        SHUTDOWN_BUDGET_MS.postTurnSettlement,
      );
      if (!drained) {
        logger.warn(
          "main",
          "Post-turn settlement tasks did not finish before the shutdown deadline; continuing shutdown.",
        );
      }
    },
  });

  // Background jobs and goal checks stop with the app; follows and
  // goals are saved for the next launch. Bounded so a stuck job never holds quit.
  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.BACKGROUND_WORK,
    scope: "follow-through",
    label: "Background jobs",
    budgetMs: SHUTDOWN_BUDGET_MS.backgroundJobs,
    run: async () => {
      const loadedFollowThrough =
        peekLoadedSubsystem("followThrough") ?? (await followThroughModule.peekOrAwaitInFlight());
      if (loadedFollowThrough) await loadedFollowThrough.shutdownFollowThrough();
    },
  });

  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.BACKGROUND_WORK,
    scope: "subagents",
    label: "Background subagents",
    run: async () => {
      const loadedBackgroundSubagents =
        peekLoadedSubsystem("backgroundSubagents") ??
        (await backgroundSubagentModule.peekOrAwaitInFlight());
      if (!loadedBackgroundSubagents) return;
      const backgroundSubagentShutdown = await settleShutdownStep(
        "subagents",
        "Background subagents",
        SHUTDOWN_BUDGET_MS.backgroundSubagents,
        () => loadedBackgroundSubagents.backgroundSubagentMain.shutdown(2_000),
      );
      backgroundSubagentsSettled =
        backgroundSubagentShutdown.status === "fulfilled" && backgroundSubagentShutdown.value;
      if (!backgroundSubagentsSettled) {
        logger.warn(
          "main",
          "Background subagents did not settle before the shutdown deadline; forcing application shutdown.",
        );
      }
    },
  });

  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.BACKGROUND_WORK,
    scope: "design",
    label: "Design canvas views",
    budgetMs: SHUTDOWN_BUDGET_MS.designViews,
    run: async () => {
      if (!designCanvasLoader.beginShutdown()) return;
      // Each chat's canvas page and viewports, written at most once a second while running.
      await designCanvasLoader.flushForShutdown({
        drainBudgetMs: DESIGN_VIEWS_SHUTDOWN_DRAIN_BUDGET_MS,
      });
    },
  });

  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.SUBAGENTS,
    scope: "main",
    label: "Subagent runtime",
    run: async () => {
      const subagentRuntimeRegistry =
        peekLoadedSubsystem("subagentRuntimeRegistry") ??
        (await subagentRuntimeModule.peekOrAwaitInFlight())?.subagentRuntimeRegistry;
      subagentsSettled = backgroundSubagentsSettled;
      if (!subagentRuntimeRegistry) return;
      const subagentShutdown = await settleShutdownStep(
        "main",
        "Subagent runtime",
        SHUTDOWN_BUDGET_MS.subagentRuntime,
        () => subagentRuntimeRegistry.shutdown(),
      );
      const runtimeSettled = subagentShutdown.status === "fulfilled" && subagentShutdown.value;
      subagentsSettled = subagentsSettled && runtimeSettled;
      if (!runtimeSettled) {
        logger.warn(
          "main",
          "Subagent work did not settle before the shutdown deadline; forcing application shutdown.",
        );
      }
    },
  });

  // Stopped helpers save their conversations in the background; give those
  // saves a moment so a quit keeps the last of what each helper did.
  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.SUBAGENTS,
    scope: "subagents",
    label: "Helper conversations",
    budgetMs: SHUTDOWN_BUDGET_MS.subagentConversations,
    run: async () => {
      const loadedSubagentSupervisor = peekLoadedSubsystem("subagentSupervisor");
      if (loadedSubagentSupervisor) {
        await loadedSubagentSupervisor.flushPendingSubagentTranscripts();
      }
    },
  });

  // Every reply has settled: save the last spending, usage-limit, usage, and chat index changes.
  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.ACCOUNTING_AND_ANALYTICS,
    scope: "main",
    label: "Spending, usage limits and usage",
    budgetMs: SHUTDOWN_BUDGET_MS.spending,
    run: async () => {
      await Promise.all([
        chatStore.flushIndex(),
        peekLoadedSubsystem("spending")?.flush(),
        peekLoadedSubsystem("usageLimits")?.flush(),
        usageStore.flush(),
      ]);
    },
  });

  // Send queued usage data, bounded (the service caps itself at 1.5 s).
  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.ACCOUNTING_AND_ANALYTICS,
    scope: "main",
    label: "Usage data",
    budgetMs: SHUTDOWN_BUDGET_MS.analytics,
    run: () => analyticsService().shutdown(),
  });

  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.SOAK_RECEIPT,
    scope: "main",
    label: "Packaged subagent soak receipt",
    run: async () => {
      const session = pendingPackagedSubagentSoakReceipt;
      pendingPackagedSubagentSoakReceipt = undefined;
      const soakMetrics = session
        ? (peekLoadedSubsystem("subagentHealthMetrics") ??
          (await subagentHealthMetricsModule.load()).subagentHealthMetrics)
        : undefined;
      const quitReceiptFinalization = await tryFinalizeSubagentPackagedSoakQuitReceipt(
        session,
        parentSettled,
        subagentsSettled,
        {
          flushMetrics: () => (soakMetrics ? soakMetrics.flush() : Promise.resolve()),
          snapshotMetrics: () => {
            if (!soakMetrics) throw new Error("Subagent health metrics unavailable.");
            return soakMetrics.snapshotForPackagedSoak();
          },
          writeReceipt: writeSubagentPackagedSoakReceipt,
        },
      );
      if (quitReceiptFinalization.status === "lifecycle_unsettled") {
        logger.warn(
          "main",
          "Skipping packaged subagent soak quit receipt because lifecycle teardown was incomplete.",
        );
      } else if (quitReceiptFinalization.status === "timed_out") {
        logger.warn(
          "main",
          "Packaged subagent soak receipt finalization exceeded its shutdown budget; continuing without a receipt.",
        );
      } else if (quitReceiptFinalization.status === "failed") {
        logger.error(
          "main",
          "Packaged subagent soak metrics or receipt could not be finalized; continuing shutdown without a receipt.",
          quitReceiptFinalization.error,
        );
      }
      if (requiresSubagentPackagedSoakFailureExit(session, quitReceiptFinalization)) {
        logger.error(
          "main",
          "Packaged subagent soak finalization did not create a valid receipt; exiting with failure.",
        );
        // Do not let later asynchronous cleanup give a timed-out receipt writer
        // time to publish evidence after its lifecycle has already failed closed.
        await flushSubagentRuntimeDiagnostics(1_000);
        disarmShutdownCeiling();
        processTeardownRegistry.abort();
        app.exit(1);
        return;
      }
    },
  });

  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.REMOTE_ACCESS,
    scope: "aiden-remote",
    label: "Remote Access",
    budgetMs: SHUTDOWN_BUDGET_MS.remoteAccess,
    run: async () => {
      const loadedAidenRemote =
        peekLoadedSubsystem("aidenRemote") ?? (await aidenRemoteModule.peekOrAwaitInFlight());
      if (loadedAidenRemote) await loadedAidenRemote.stopAidenRemoteServiceAndSettle();
    },
  });

  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.SYNC_CLEANUP,
    scope: "main",
    label: "Application cleanup",
    run: () => {
      cleanupApplication();
    },
  });

  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.BOT_STARTUP_DRAIN,
    scope: "bots",
    label: "In-flight Bot startup",
    budgetMs: SHUTDOWN_BUDGET_MS.botStartupDrain,
    run: async () => {
      // Loading (or awaiting an in-flight load of) the startup bundle may
      // initialize the Bot lifecycle bridge; drain that before subsystem teardown.
      const loadedBotStartupBundle = await botStartupBundleModule.peekOrAwaitInFlight();
      loadedBotStartupBundle?.disposeConnectionSetupFocusTracking();
      const drain = loadedBotStartupBundle?.drainBotStartupForShutdown ?? peekBotStartupDrain();
      if (drain) await drain();
    },
  });

  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.PARALLEL_SUBSYSTEMS,
    parallelGroup: "subsystems",
    scope: "main",
    label: "Provider sign-in",
    budgetMs: SHUTDOWN_BUDGET_MS.providerSignIn,
    run: async () => {
      const providerAuth = peekLoadedSubsystem("providerAuthFlow");
      if (providerAuth) await providerAuth.shutdownProviderAuthFlow();
    },
  });

  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.PARALLEL_SUBSYSTEMS,
    parallelGroup: "subsystems",
    scope: "computer-use",
    label: "Computer Use status",
    budgetMs: SHUTDOWN_BUDGET_MS.computerUseStatus,
    run: async () => {
      const status = peekLoadedSubsystem("computerUseStatus");
      if (status) await status.shutdown();
    },
  });

  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.PARALLEL_SUBSYSTEMS,
    parallelGroup: "subsystems",
    scope: "bots",
    label: "Bot teardown",
    run: async () => {
      // Stop Bot ingress first so nothing reopens the runtime, then close
      // every Bot harness: a running turn is left interrupted (Resume on next
      // start) and the profile lock is released. In-flight Bot startup was
      // already drained at TEARDOWN_ORDER.BOT_STARTUP_DRAIN.
      const scheduleService =
        peekLoadedSubsystem("scheduleService") ??
        (await scheduleModule.peekOrAwaitInFlight())?.scheduleService;
      if (scheduleService) {
        await settleShutdownStep("bots", "Bot schedules", SHUTDOWN_BUDGET_MS.botIngress, () =>
          scheduleService.stopAndSettle(),
        );
      }
      const loadedBotSessionRuntime = peekLoadedSubsystem("botSessionRuntime");
      if (loadedBotSessionRuntime) {
        await settleShutdownStep("bots", "The Bot runtime", SHUTDOWN_BUDGET_MS.botRuntime, () =>
          loadedBotSessionRuntime.shutdownBotSessionRuntime(),
        );
      }
      // The Bots' stopped helpers save their conversations the same way.
      const botSubagentSupervisor = peekLoadedSubsystem("subagentSupervisor");
      if (botSubagentSupervisor) {
        await settleShutdownStep(
          "bots",
          "Bot helper conversations",
          SHUTDOWN_BUDGET_MS.subagentConversations,
          () => botSubagentSupervisor.flushPendingSubagentTranscripts(),
        );
      }
    },
  });

  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.PARALLEL_SUBSYSTEMS,
    parallelGroup: "subsystems",
    scope: "subagents",
    label: "Subagent run store",
    budgetMs: SHUTDOWN_BUDGET_MS.subagentRunStore,
    run: async () => {
      const loadedRunStore =
        peekLoadedSubsystem("subagentRunStore") ??
        (await subagentRunStoreModule.peekOrAwaitInFlight())?.subagentRunStore;
      if (!loadedRunStore) return;
      await loadedRunStore.flush();
      await loadedRunStore.close();
    },
  });

  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.PARALLEL_SUBSYSTEMS,
    parallelGroup: "subsystems",
    scope: "schedule",
    label: "Scheduled task triggers",
    budgetMs: SHUTDOWN_BUDGET_MS.scheduledTaskTriggers,
    run: async () => {
      const loadedTriggers =
        peekLoadedSubsystem("scheduledTaskTriggers") ??
        (await scheduledTaskTriggersModule.peekOrAwaitInFlight());
      if (loadedTriggers) await loadedTriggers.flushScheduledTaskTriggers();
    },
  });

  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.PARALLEL_SUBSYSTEMS,
    parallelGroup: "subsystems",
    scope: "terminal",
    label: "Terminal teardown",
    run: async () => {
      const terminalService =
        peekLoadedSubsystem("terminalService") ??
        (await terminalModule.peekOrAwaitInFlight())?.terminalService;
      if (!terminalService) return;
      await settleShutdownStep(
        "terminal",
        "Terminal history",
        SHUTDOWN_BUDGET_MS.terminalHistory,
        () => terminalService.flushHistory(),
      );
      if (updateInstall.armed) {
        await settleShutdownStep(
          "terminal",
          "Terminal restart handoff",
          SHUTDOWN_BUDGET_MS.terminalDaemon,
          () => terminalService.prepareRestartHandoff(),
        );
      } else {
        await settleShutdownStep(
          "terminal",
          "Terminal daemon",
          SHUTDOWN_BUDGET_MS.terminalDaemon,
          () => terminalService.shutdown(),
        );
      }
    },
  });

  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.PARALLEL_SUBSYSTEMS,
    parallelGroup: "subsystems",
    scope: "studio",
    label: "Image runs and Studio assets",
    run: async () => {
      // Image runs record their end (and close the run ledger) before the asset store closes.
      // A ledger that was never opened (flag off) resolves at once.
      const loadedCreateImages =
        peekLoadedSubsystem("createImagesRuntime") ??
        (await createImagesModule.peekOrAwaitInFlight())?.createImagesRuntime;
      if (loadedCreateImages) {
        await settleShutdownStep("create-images", "Image runs", SHUTDOWN_BUDGET_MS.imageRuns, () =>
          loadedCreateImages.shutdown("app-quit"),
        );
      }
      await settleShutdownStep(
        "studio",
        "Studio asset store",
        SHUTDOWN_BUDGET_MS.studioAssets,
        () => studioAssetStore.close(),
      );
    },
  });

  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.PARALLEL_SUBSYSTEMS,
    parallelGroup: "subsystems",
    scope: "pi",
    label: "Pi runtime effect journal",
    budgetMs: SHUTDOWN_BUDGET_MS.piRuntimeEffects,
    run: () => piRuntimeEffectStore.close(),
  });

  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.PARALLEL_SUBSYSTEMS,
    parallelGroup: "subsystems",
    scope: "memory",
    label: "Memory store",
    budgetMs: SHUTDOWN_BUDGET_MS.memoryStore,
    run: () => memoryStore.close(),
  });

  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.PARALLEL_SUBSYSTEMS,
    parallelGroup: "subsystems",
    scope: "browser",
    label: "The browser",
    budgetMs: SHUTDOWN_BUDGET_MS.browser,
    run: async () => {
      const loadedBrowser =
        peekLoadedSubsystem("browserService") ??
        (await browserModule.peekOrAwaitInFlight())?.browserService;
      if (loadedBrowser) await loadedBrowser.shutdown();
    },
  });

  // Every running Bot computer is asked to stop, then forced, inside the budget;
  // a computer that never started (or no Apple silicon) resolves at once.
  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.PARALLEL_SUBSYSTEMS,
    parallelGroup: "subsystems",
    scope: "bot-computers",
    label: "Bot computers",
    budgetMs: SHUTDOWN_BUDGET_MS.botComputers,
    run: async () => {
      const loadedBotComputers = peekLoadedSubsystem("botComputers");
      if (loadedBotComputers) await loadedBotComputers.shutdownBotComputers(4_000);
    },
  });

  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.PARALLEL_SUBSYSTEMS,
    parallelGroup: "subsystems",
    scope: "devices",
    label: "Devices",
    run: async () => {
      const loadedDevices =
        peekLoadedSubsystem("devices") ?? (await devicesHandlerModule.peekOrAwaitInFlight());
      if (!loadedDevices) return;
      const outcome = await settleShutdownStep(
        "devices",
        "Devices",
        SHUTDOWN_BUDGET_MS.devices,
        () => loadedDevices.shutdownDevices(),
      );
      // The helpers' own stop timeouts can outlast this budget; end any still running before quit.
      if (outcome.status === "timed-out") loadedDevices.terminateDeviceHelperCommands();
    },
  });

  // cleanupApplication() asked any running Foundation Models helper to stop; its
  // PID is checked asynchronously first, so wait (bounded) for the signal.
  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.PARALLEL_SUBSYSTEMS,
    parallelGroup: "subsystems",
    scope: "main",
    label: "Foundation Models helper",
    budgetMs: SHUTDOWN_BUDGET_MS.foundationModelsHelper,
    run: async () => {
      const loadedFoundationModels =
        peekLoadedSubsystem("foundationModels") ??
        (await foundationModelsModule.peekOrAwaitInFlight());
      if (!loadedFoundationModels) return;
      const settled = await loadedFoundationModels.settleFoundationModelsHelperStops(1_500);
      if (!settled) {
        logger.warn(
          "main",
          "Foundation Models helper stop did not settle within the shutdown budget.",
        );
      }
    },
  });

  // Stdio children that miss the budget are still signalled by their transports' close.
  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.PARALLEL_SUBSYSTEMS,
    parallelGroup: "subsystems",
    scope: "main",
    label: "MCP servers",
    budgetMs: SHUTDOWN_BUDGET_MS.mcpServers,
    run: async () => {
      const loadedMcp =
        peekLoadedSubsystem("mcpManager") ?? (await mcpModule.peekOrAwaitInFlight())?.mcpManager;
      if (!loadedMcp) return;
      const closed = await loadedMcp.closeAllWithin(2_000);
      if (!closed) logger.warn("main", "MCP servers did not close within the shutdown budget.");
    },
  });

  // Agent processes TERM, then KILL after their grace; anything left at exit is killed synchronously.
  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.PARALLEL_SUBSYSTEMS,
    parallelGroup: "subsystems",
    scope: "acp",
    label: "Agent harness processes",
    budgetMs: SHUTDOWN_BUDGET_MS.agentHarness,
    run: async () => {
      const loadedAntigravity = peekLoadedSubsystem("antigravity");
      if (loadedAntigravity) await loadedAntigravity.shutdownAntigravity();
    },
  });

  processTeardownRegistry.register({
    order: TEARDOWN_ORDER.FINAL_FLUSH,
    scope: "main",
    label: "Final diagnostic flush",
    afterAbandonedSteps: true,
    abandonedSettleMs: SHUTDOWN_ABANDONED_STEP_WAIT_MS,
    run: async () => {
      await flushSubagentRuntimeDiagnostics(1_000);
      await flushDiagnosticJournal(1_000);
      await flushDiagnosticHealth(1_000);
      peekLoadedSubsystem("piCredentialStore")?.clearCache();
    },
  });

  let teardownResult: TeardownRunResult;
  try {
    teardownResult = await processTeardownRegistry.runAll();
    if (!teardownResult.aborted) await processTeardownRegistry.whenDrained();
  } catch (error) {
    logger.error("main", "Application teardown failed unexpectedly; exiting with failure.", error);
    forceAppQuit = true;
    disarmShutdownCeiling();
    app.exit(1);
    return;
  }
  if (teardownResult.aborted) {
    // abort() is fail-closed: shutdown is already committed, so never return
    // to a running app without quitting or exiting.
    logger.error("main", "Application teardown aborted; exiting with failure.");
    forceAppQuit = true;
    disarmShutdownCeiling();
    app.exit(1);
    return;
  }
  forceAppQuit = true;
  if (updateInstall.take()) {
    if (appUpdateService.installDownloadedUpdateAndRestart()) {
      // The installer owns the exit from here; never cut it off mid-install.
      disarmShutdownCeiling();
      return;
    }
    logger.error(
      "updater",
      "The update installer did not start after shutdown; falling back to a normal quit.",
    );
    const terminalService = peekLoadedSubsystem("terminalService");
    if (terminalService) {
      await settleShutdownStep(
        "terminal",
        "Terminal daemon",
        SHUTDOWN_BUDGET_MS.terminalDaemon,
        () => terminalService.shutdown(),
      );
    }
  }
  app.quit();
}

/**
 * How long main waits for the renderer to answer a close-guard query. The
 * query itself spends up to 3 s flushing pending saves, so this leaves room
 * for that before treating the renderer as hung.
 */
const RENDERER_RESPONSE_DEADLINE_MS = 6_000;

class RendererUnresponsiveError extends Error {
  constructor() {
    super("The renderer did not answer within the lifecycle deadline.");
  }
}

/** executeJavaScript has no main-side timeout; a hung renderer never answers it. */
async function executeRendererScript(window: BrowserWindow, script: string): Promise<unknown> {
  const outcome = await withDeadline(
    () => window.webContents.executeJavaScript(script, true),
    RENDERER_RESPONSE_DEADLINE_MS,
  );
  if (outcome.status === "fulfilled") return outcome.value;
  if (outcome.status === "rejected") throw outcome.error;
  throw new RendererUnresponsiveError();
}

/**
 * Close and quit can go ahead without the renderer's answer when the person
 * chooses to; reload and onboarding reset never do.
 */
type ForceableProtectedAction = "close" | "quit";

function confirmForceUnresponsiveRenderer(
  window: BrowserWindow,
  force: ForceableProtectedAction,
): boolean {
  if (window.isDestroyed()) return true;
  const response = dialog.showMessageBoxSync(window, {
    type: "warning",
    title: "Aiden isn't responding",
    message:
      "This window didn't answer while Aiden checked for unsaved edits and running Git work.",
    detail:
      force === "quit"
        ? "Quit anyway to close it now. Edits that were not saved may be lost."
        : "Close anyway to close it now. Edits that were not saved may be lost.",
    buttons: ["Keep Aiden Open", force === "quit" ? "Quit Anyway" : "Close Anyway"],
    defaultId: 0,
    cancelId: 0,
    noLink: true,
  });
  return response === 1;
}

async function refreshCloseGuardFromRenderer(
  window: BrowserWindow,
  force: ForceableProtectedAction | null = null,
): Promise<number | null | "unresponsive"> {
  try {
    // Pending debounced saves (Create Images autosave) run first, bounded, so a quit right after an
    // edit saves it rather than stopping on the unsaved-changes prompt. A failed save stays dirty.
    const latest = (await executeRendererScript(
      window,
      `(async () => {
        const flush = window.__aidenFlushPendingSaves;
        if (typeof flush === "function") {
          await Promise.race([
            Promise.resolve().then(flush).catch(() => undefined),
            new Promise((resolve) => setTimeout(resolve, 3000)),
          ]);
        }
        return {
          dirty: document.documentElement.dataset.aidenDirty === "1",
          gitBusy: document.documentElement.dataset.aidenGitBusy === "1",
          revision: Number(document.documentElement.dataset.aidenGuardRevision || "0"),
          saving: document.documentElement.dataset.aidenSaving === "1",
          dirtySources: document.documentElement.dataset.aidenDirtySources ?? "",
          savingSources: document.documentElement.dataset.aidenSavingSources ?? "",
          imagesLabel: document.documentElement.dataset.aidenImagesLabel ?? ""
        };
      })()`,
    )) as {
      dirty?: unknown;
      gitBusy?: unknown;
      revision?: unknown;
      saving?: unknown;
      dirtySources?: unknown;
      savingSources?: unknown;
      imagesLabel?: unknown;
    };
    const sourceList = (value: unknown) =>
      typeof value === "string" && value.length <= 256 ? value.split(" ").filter(Boolean) : [];
    const imagesLabel =
      typeof latest?.imagesLabel === "string" &&
      latest.imagesLabel.length > 0 &&
      latest.imagesLabel.length <= 200
        ? latest.imagesLabel
        : undefined;
    closeGuard = {
      dirty: latest?.dirty === true,
      gitBusy: latest?.gitBusy === true,
      path: closeGuard.path,
      saving: latest?.saving === true,
      sources: {
        dirty: sourceList(latest?.dirtySources),
        saving: sourceList(latest?.savingSources),
        ...(imagesLabel ? { imagesLabel } : {}),
      },
    };
    return Number.isSafeInteger(latest?.revision) && Number(latest.revision) >= 0
      ? Number(latest.revision)
      : 0;
  } catch (error) {
    logger.warn("main", "Could not confirm the renderer close guard", error);
    if (error instanceof RendererUnresponsiveError && force) {
      return confirmForceUnresponsiveRenderer(window, force) ? "unresponsive" : null;
    }
    if (!window.isDestroyed()) {
      dialog.showMessageBoxSync(window, {
        type: "info",
        title: "Aiden is still checking this window",
        message:
          "Aiden could not confirm whether an editor or Git operation is still active. Keep the window open and try again.",
        buttons: ["Keep Aiden Open"],
        defaultId: 0,
        cancelId: 0,
        noLink: true,
      });
    }
    return null;
  }
}

/**
 * How long an armed unload approval stays valid after main stops waiting for
 * the arm call. The unload main starts right after arming lands well inside it.
 */
const RENDERER_UNLOAD_APPROVAL_GRACE_MS = 2_000;

/**
 * Close, quit and onboarding reset each run bounded steps between arming the
 * unload approval and closing the renderer. The approval stays valid for those
 * budgets too, so a confirmed action never finds it expired and re-vetoed. It
 * stays bound to the approved revision, and every cancel path withdraws it.
 */
const RENDERER_UNLOAD_HOLD_MS = {
  close: PRE_SHUTDOWN_BUDGET_MS.windowState,
  quit: PRE_SHUTDOWN_BUDGET_MS.windowState + PRE_SHUTDOWN_BUDGET_MS.computerUseSettings,
  onboardingReset:
    PRE_SHUTDOWN_BUDGET_MS.computerUseSettings +
    RENDERER_RESPONSE_DEADLINE_MS +
    PRE_SHUTDOWN_BUDGET_MS.windowState,
} as const;

async function armRendererUnload(
  window: BrowserWindow,
  revision: number,
  holdMs: number,
): Promise<boolean> {
  // The hook and the beforeunload guard both live in the app chunk. A page
  // without the hook (app chunk not loaded yet, or a failed load) has no guard
  // to arm, so the unload is approved rather than refused.
  // executeJavaScript cannot be cancelled, so the renderer refuses an arm call
  // that runs after main has given up on it (a second short of the deadline,
  // leaving room for the answer to arrive) and lets any approval expire.
  const startedAt = Date.now();
  const armBy = startedAt + RENDERER_RESPONSE_DEADLINE_MS - 1_000;
  const expiresAt =
    startedAt + RENDERER_RESPONSE_DEADLINE_MS + RENDERER_UNLOAD_APPROVAL_GRACE_MS + holdMs;
  try {
    return (
      (await executeRendererScript(
        window,
        `(() => {
        const arm = window.__aidenArmUnloadApproval;
        return typeof arm === "function" ? arm(${revision}, ${armBy}, ${expiresAt}) === true : true;
      })()`,
      )) === true
    );
  } catch (error) {
    logger.warn("main", "Could not arm the renderer unload guard", error);
    return false;
  }
}

/**
 * Withdraws any approval an earlier arm call of this action installed. Scripts
 * run in the order they were sent, so this lands after a late arm call too.
 */
function clearRendererUnloadApproval(window: BrowserWindow): void {
  if (window.isDestroyed()) return;
  window.webContents
    .executeJavaScript(`window.__aidenClearUnloadApproval?.()`, true)
    .catch(() => undefined);
}

/**
 * Honest quit copy while paid image requests are on the wire (ADR-CI §2.2). Every path that will quit
 * the app asks through here, with or without a window to attach the dialog to.
 */
function confirmImageRequestsBeforeQuit(
  window?: BrowserWindow | null,
  alreadyConfirmedRequests = 0,
): boolean {
  return imageRunsAllowQuit(
    peekLoadedSubsystem("createImagesRuntime")?.inFlightRequests() ?? 0,
    (prompt) => {
      const options = { type: "warning", noLink: true, ...prompt } as const;
      return window && !window.isDestroyed()
        ? dialog.showMessageBoxSync(window, options)
        : dialog.showMessageBoxSync(options);
    },
    alreadyConfirmedRequests,
  );
}

async function authorizeProtectedAction(
  window: BrowserWindow,
  action: "close" | "reload",
  holdMs: number = 0,
): Promise<boolean> {
  return (await authorizeProtectedActionOrForce(window, action, null, holdMs)) === "authorized";
}

/**
 * "unresponsive" means the renderer never answered and the person chose to
 * close or quit anyway: the caller must destroy the window, because a hung
 * renderer would never answer beforeunload either.
 */
async function authorizeProtectedActionOrForce(
  window: BrowserWindow,
  action: "close" | "reload",
  force: ForceableProtectedAction | null,
  holdMs: number = 0,
): Promise<"authorized" | "declined" | "unresponsive"> {
  const outcome = await authorizeProtectedActionAttempts(window, action, force, holdMs);
  if (outcome !== "authorized") clearRendererUnloadApproval(window);
  return outcome;
}

async function authorizeProtectedActionAttempts(
  window: BrowserWindow,
  action: "close" | "reload",
  force: ForceableProtectedAction | null,
  holdMs: number,
): Promise<"authorized" | "declined" | "unresponsive"> {
  for (let attempt = 0; attempt < 3; attempt += 1) {
    const revision = await refreshCloseGuardFromRenderer(window, force);
    if (revision === "unresponsive") return "unresponsive";
    if (revision === null) return "declined";
    if (hasCloseGuard() && !confirmProtectedAction(window, action)) return "declined";
    if (await armRendererUnload(window, revision, holdMs)) return "authorized";
  }
  if (!window.isDestroyed()) {
    dialog.showMessageBoxSync(window, {
      type: "info",
      title: "Aiden is still updating this window",
      message:
        "The editor or Git state changed while Aiden prepared this action. Keep the window open and try again.",
      buttons: ["Keep Aiden Open"],
      defaultId: 0,
      cancelId: 0,
      noLink: true,
    });
  }
  return "declined";
}

async function persistMainWindowState(window: BrowserWindow): Promise<void> {
  // Window placement is a convenience preference. A failed or stuck write
  // must never trap the user in the app during Close or Quit.
  const outcome = await withDeadline(
    () => mainWindowState.save(window),
    PRE_SHUTDOWN_BUDGET_MS.windowState,
  );
  if (outcome.status === "rejected") {
    logger.warn("main-window", "Could not save the main window state", outcome.error);
  } else if (outcome.status === "timed-out") {
    logger.warn("main-window", "The main window state did not save within the close budget.");
  }
}

/**
 * Seal Computer Use and make its disabled state durable before quit. A write
 * that fails or never settles cancels the quit (Aiden stays open, as for any
 * failed write) instead of hanging it before the shutdown ceiling is armed.
 */
async function prepareComputerUseForQuit(): Promise<void> {
  const settings = peekLoadedSubsystem("computerUseSettings");
  if (!settings) return;
  await requireWithinDeadline(
    () => settings.shutdown(),
    PRE_SHUTDOWN_BUDGET_MS.computerUseSettings,
    "Computer Use settings did not finish saving within the quit budget.",
  );
}

async function requestWindowClose(window: BrowserWindow): Promise<void> {
  if (isTerminalShutdown()) {
    if (!window.isDestroyed()) window.destroy();
    return;
  }
  if (window.isDestroyed() || !lifecycleCheck.tryBegin()) return;
  try {
    // Closing the last window quits on Linux and Windows. On macOS it does not, and runs continue.
    // Asked before the renderer unload is armed, so "Keep Aiden Open" leaves no approved revision behind.
    const closeQuitsApp = shouldQuitAfterAllWindowsClose(
      process.platform,
      isAidenRemoteKeepingAppAlive(),
    );
    // Any earlier confirmation belonged to a close that did not complete.
    imageQuitCoverage.clear();
    if (closeQuitsApp && !confirmImageRequestsBeforeQuit(window)) return;
    imageQuitCoverage.recordWindowCloseConfirmation(
      closeQuitsApp,
      peekLoadedSubsystem("createImagesRuntime")?.inFlightRequests() ?? 0,
    );
    const authorization = await authorizeProtectedActionOrForce(
      window,
      "close",
      "close",
      RENDERER_UNLOAD_HOLD_MS.close,
    );
    if (authorization === "declined") {
      imageQuitCoverage.clear();
      return;
    }
    await persistMainWindowState(window);
    protectedAction = "close";
    if (authorization === "unresponsive") {
      // destroy() fires window-all-closed and before-quit synchronously; run it
      // after the check is released so a last-window close still quits.
      lifecycleCheck.afterRelease(() => {
        if (!window.isDestroyed()) window.destroy();
      });
    } else if (!window.isDestroyed()) {
      window.close();
    }
  } finally {
    lifecycleCheck.release();
  }
}

async function requestWindowReload(
  window: BrowserWindow,
  options: { ignoreCache?: boolean } = {},
): Promise<void> {
  if (isTerminalShutdown() || window.isDestroyed() || !lifecycleCheck.tryBegin()) return;
  try {
    if (!(await authorizeProtectedAction(window, "reload"))) return;
    if (isTerminalShutdown() || window.isDestroyed()) return;
    closeGuard = { ...EMPTY_CLOSE_GUARD };
    protectedAction = "reload";
    if (options.ignoreCache) window.webContents.reloadIgnoringCache();
    else window.webContents.reload();
  } finally {
    lifecycleCheck.release();
  }
}

/** A quit that ends without shutting down says why, so a quit that never finishes can be traced. */
function quitNotStarted(reason: string): false {
  logger.info("electron-lifecycle", "Application quit was not started", {
    reason,
  });
  return false;
}

async function requestApplicationQuit(window: BrowserWindow): Promise<boolean> {
  if (window.isDestroyed()) return quitNotStarted("window-destroyed");
  if (!lifecycleCheck.tryBegin()) return quitNotStarted("lifecycle-check-in-flight");
  try {
    if (!confirmImageRequestsBeforeQuit(window)) return quitNotStarted("image-requests-kept");
    const authorization = await authorizeProtectedActionOrForce(
      window,
      "close",
      "quit",
      RENDERER_UNLOAD_HOLD_MS.quit,
    );
    if (authorization === "declined") return quitNotStarted("renderer-declined");
    await persistMainWindowState(window);
    try {
      await prepareComputerUseForQuit();
    } catch (error) {
      peekLoadedSubsystem("computerUseSettings")?.resumeAfterCancelledShutdown();
      clearRendererUnloadApproval(window);
      logger.error("main", "Computer Use state was not durable; quit was cancelled.", error);
      if (!window.isDestroyed()) {
        dialog.showMessageBoxSync(window, {
          type: "error",
          title: "Aiden couldn't save Computer Use",
          message: "Aiden will stay open because Computer Use could not be safely turned off.",
          detail: "Check that the app can write its settings, then try quitting again.",
          buttons: ["Keep Aiden Open"],
          defaultId: 0,
          noLink: true,
        });
      }
      return quitNotStarted("computer-use-not-durable");
    }
    protectedAction = "quit";
    // Set before the window closes, so a question or approval it withdraws stays saved for the next launch.
    peekLoadedSubsystem("llmClient")?.setQuitInProgress(true);
    if (authorization === "unresponsive") {
      // A hung renderer never answers beforeunload; destroy skips it.
      window.destroy();
    } else if (!(await closeRendererBeforeShutdown(window))) {
      protectedAction = null;
      clearRendererUnloadApproval(window);
      peekLoadedSubsystem("llmClient")?.setQuitInProgress(false);
      peekLoadedSubsystem("computerUseSettings")?.resumeAfterCancelledShutdown();
      return quitNotStarted("renderer-close-cancelled");
    }
    await shutdownAndQuit(true);
    return shutdownStarted;
  } finally {
    // Before the release, so work queued behind this quit sees the outcome.
    updateInstall.withdraw();
    lifecycleCheck.release();
  }
}

/** Start a quit once the check is free, if it is still wanted by then. */
function continueApplicationQuit(window: BrowserWindow, stillWanted: () => boolean): void {
  whenLifecycleCheckFree(lifecycleCheck, () => {
    if (!stillWanted() || shutdownHasBegun()) return;
    void settleUpdateInstallQuit(
      () => requestApplicationQuit(window),
      () => updateInstall.withdraw(),
      (error) => logger.error("main", "A deferred quit failed.", error),
    );
  });
}

async function clearRendererOnboardingCompletion(window: BrowserWindow): Promise<boolean> {
  try {
    return (
      (await executeRendererScript(
        window,
        `(() => {
          const key = ${JSON.stringify(ONBOARDING_COMPLETE_STORAGE_KEY)};
          const wasComplete = localStorage.getItem(key) === "true";
          localStorage.removeItem(key);
          return wasComplete;
        })()`,
      )) === true
    );
  } catch (error) {
    logger.error("main", "Could not clear the onboarding completion marker.", error);
    throw new Error("Aiden couldn’t prepare onboarding for restart. Try again.");
  }
}

async function restoreRendererOnboardingCompletion(
  window: BrowserWindow,
  wasComplete: boolean,
): Promise<void> {
  if (!wasComplete || window.isDestroyed()) return;
  try {
    await executeRendererScript(
      window,
      `localStorage.setItem(${JSON.stringify(ONBOARDING_COMPLETE_STORAGE_KEY)}, "true")`,
    );
  } catch (error) {
    logger.error("main", "Could not restore the onboarding completion marker.", error);
  }
}

async function requestOnboardingReset(window: BrowserWindow): Promise<boolean> {
  if (
    shutdownStarted ||
    updateInstall.armed ||
    isTerminalShutdown() ||
    window.isDestroyed() ||
    !lifecycleCheck.tryBegin()
  ) {
    return false;
  }
  let settingsPrepared = false;
  try {
    if (!(await authorizeProtectedAction(window, "close", RENDERER_UNLOAD_HOLD_MS.onboardingReset)))
      return false;
    try {
      await prepareComputerUseForQuit();
      settingsPrepared = true;
    } catch (error) {
      peekLoadedSubsystem("computerUseSettings")?.resumeAfterCancelledShutdown();
      clearRendererUnloadApproval(window);
      logger.error(
        "main",
        "Computer Use state was not durable; onboarding reset was cancelled.",
        error,
      );
      if (!window.isDestroyed()) {
        dialog.showMessageBoxSync(window, {
          type: "error",
          title: "Aiden couldn't save Computer Use",
          message: "Onboarding was not reset because Computer Use could not be safely turned off.",
          detail: "Check that the app can write its settings, then try again.",
          buttons: ["Keep Aiden Open"],
          defaultId: 0,
          noLink: true,
        });
      }
      return false;
    }

    const onboardingWasComplete = await clearRendererOnboardingCompletion(window);
    await persistMainWindowState(window);
    protectedAction = "onboarding-reset";
    if (!(await closeRendererBeforeShutdown(window))) {
      protectedAction = null;
      clearRendererUnloadApproval(window);
      await restoreRendererOnboardingCompletion(window, onboardingWasComplete);
      peekLoadedSubsystem("computerUseSettings")?.resumeAfterCancelledShutdown();
      return false;
    }

    try {
      const { resetOnboardingData } = await onboardingResetModule.load();
      await resetOnboardingData();
    } catch (error) {
      peekLoadedSubsystem("computerUseSettings")?.resumeAfterCancelledShutdown();
      settingsPrepared = false;
      protectedAction = null;
      logger.error("main", "Onboarding reset was incomplete after the renderer closed.", error);
      try {
        await createMainWindow();
      } catch (recoveryError) {
        logger.error(
          "main",
          "Could not reopen Aiden after an incomplete onboarding reset.",
          recoveryError,
        );
      }
      if (mainWindow && !mainWindow.isDestroyed()) {
        dialog.showMessageBoxSync(mainWindow, {
          type: "error",
          title: "Aiden couldn't finish the reset",
          message: "Some setup data could not be cleared. Retry Reset onboarding.",
          detail: "Aiden reopened without deleting your chats, projects, schedules, or skills.",
          buttons: ["Keep Aiden Open"],
          defaultId: 0,
          noLink: true,
        });
      } else {
        dialog.showErrorBox(
          "Aiden couldn't finish the reset",
          "Some setup data could not be cleared. Reopen Aiden and retry Reset onboarding.",
        );
      }
      return false;
    }

    app.relaunch();
    await shutdownAndQuit(true);
    return shutdownStarted;
  } catch (error) {
    if (settingsPrepared)
      peekLoadedSubsystem("computerUseSettings")?.resumeAfterCancelledShutdown();
    clearRendererUnloadApproval(window);
    throw error;
  } finally {
    lifecycleCheck.release();
  }
}

function mainWindowFor(event: Pick<IpcMainInvokeEvent, "sender">): BrowserWindow | null {
  return mainWindow && !mainWindow.isDestroyed() && event.sender.id === mainWindow.webContents.id
    ? mainWindow
    : null;
}

const mainTrustedIpc = createTrustedIpc();

function parseCloseGuardInput(value: unknown): {
  dirty: boolean;
  gitBusy: boolean;
  path: string | undefined;
  saving: boolean;
} {
  const input = (typeof value === "object" && value !== null ? value : {}) as Record<
    string,
    unknown
  >;
  return {
    dirty: input.dirty === true,
    gitBusy: input.gitBusy === true,
    path: typeof input.path === "string" && input.path.length <= 4_096 ? input.path : undefined,
    saving: input.saving === true,
  };
}

function parseOnboardingOutcome(raw: unknown): "incomplete" | "deferred" | "completed" {
  if (raw !== "incomplete" && raw !== "deferred" && raw !== "completed") {
    throw new Error("Invalid onboarding outcome.");
  }
  return raw;
}

function parseOnboardingStep(raw: unknown): "profile" | "provider" | "bots" {
  if (raw !== "profile" && raw !== "provider" && raw !== "bots") {
    throw new Error("Invalid onboarding step.");
  }
  return raw;
}

function parseOptionalOnboardingProviderId(raw: unknown): string | undefined {
  if (raw === undefined) return undefined;
  if (typeof raw !== "string" || raw.length === 0 || raw.length > 128) {
    throw new Error("Invalid onboarding provider selection.");
  }
  return raw;
}

mainTrustedIpc.handle("app:setCloseGuard", {
  policy: "main-window",
  decode: singleArg(parseCloseGuardInput),
  handle: (event, parsed: ReturnType<typeof parseCloseGuardInput>) => {
    if (!mainWindowFor(event)) return false;
    closeGuard = {
      ...parsed,
      // The renderer's own close-guard read (just before any prompt) supplies the sources.
      sources: closeGuard.sources,
    };
    return true;
  },
});

mainTrustedIpc.handle("app:resetOnboarding", {
  policy: "main-window",
  handle: async (event) => {
    const window = mainWindowFor(event);
    if (!window) return false;
    return requestOnboardingReset(window);
  },
});

mainTrustedIpc.handle("app:getOnboardingState", {
  policy: "main-window",
  decode: singleArg((raw) => raw === true),
  handle: async (event, legacyComplete: boolean) => {
    const owner = rendererDocumentOwner(
      event,
      () => new Error("Onboarding state is unavailable outside the active application document."),
    );
    const { getOnboardingSnapshot } = await onboardingStateModule.load();
    return getOnboardingSnapshot(legacyComplete, () => !owner.isDestroyed());
  },
});

mainTrustedIpc.handle("app:setOnboardingOutcome", {
  policy: "main-window",
  decode: tupleArgs(parseOnboardingOutcome, parseOptionalOnboardingProviderId),
  handle: async (
    event,
    outcome: ReturnType<typeof parseOnboardingOutcome>,
    selectedProviderId: string | undefined,
  ) => {
    const owner = rendererDocumentOwner(
      event,
      () => new Error("Onboarding can only be changed from the active application document."),
    );
    const { setOnboardingOutcome } = await onboardingStateModule.load();
    const result = await setOnboardingOutcome(
      outcome,
      selectedProviderId,
      () => !owner.isDestroyed(),
    );
    void analyticsService().onboardingFinished(outcome, selectedProviderId);
    return result;
  },
});

mainTrustedIpc.handle("app:setOnboardingProgress", {
  policy: "main-window",
  decode: tupleArgs(parseOnboardingStep, parseOptionalOnboardingProviderId),
  handle: async (
    event,
    step: ReturnType<typeof parseOnboardingStep>,
    selectedProviderId: string | undefined,
  ) => {
    const owner = rendererDocumentOwner(
      event,
      () => new Error("Onboarding can only be changed from the active application document."),
    );
    const { setOnboardingProgress } = await onboardingStateModule.load();
    return setOnboardingProgress(step, selectedProviderId, () => !owner.isDestroyed());
  },
});

mainTrustedIpc.handle("app:getUpdateState", {
  policy: "main-window",
  handle: (event) => {
    if (!mainWindowFor(event)) {
      return {
        status: "idle",
        version: null,
      };
    }
    return appUpdateService.snapshot();
  },
});

mainTrustedIpc.handle("app:checkForUpdates", {
  policy: "main-window",
  handle: async (event): Promise<AppUpdateCheckResult> => {
    if (isTerminalShutdown()) {
      return { outcome: "unavailable" };
    }
    if (!mainWindowFor(event)) {
      return { outcome: "unavailable" };
    }
    return appUpdateService.checkNow(false);
  },
});

function restartToUpdateBlocker(event: IpcMainInvokeEvent): AppUpdateRestartResult | null {
  if (!mainWindowFor(event)) {
    return {
      accepted: false,
      reason: "unavailable",
    };
  }
  if (lifecycleCheck.inFlight || shutdownHasBegun()) {
    return {
      accepted: false,
      reason: "busy",
    };
  }
  if (!appUpdateService.canInstallDownloadedUpdate()) {
    return {
      accepted: false,
      reason: "not-ready",
    };
  }
  return null;
}

mainTrustedIpc.handle("app:restartToUpdate", {
  policy: "main-window",
  handle: async (event): Promise<AppUpdateRestartResult> => {
    const blocked = restartToUpdateBlocker(event);
    if (blocked) return blocked;
    // A Linux DEB/RPM update installs (after the password prompt) before Aiden
    // quits, so a closed prompt or a failed install leaves Aiden open.
    const prepared = await appUpdateService.prepareDownloadedUpdateInstall();
    if (prepared !== "ready") {
      return {
        accepted: false,
        reason: prepared === "cancelled" ? "install-cancelled" : "install-failed",
      };
    }
    const blockedAfterInstall = restartToUpdateBlocker(event);
    if (blockedAfterInstall) return blockedAfterInstall;

    const window = mainWindow!;
    updateInstall.arm();
    setImmediate(() => continueApplicationQuit(window, () => updateInstall.armed));
    return {
      accepted: true,
    };
  },
});

void import("./services/app-update-restart-main.js")
  .then(({ registerProtectedUpdateRestart }) => {
    registerProtectedUpdateRestart(async (expectedVersion: string) => {
      const window = mainWindow;
      if (!window || window.isDestroyed()) {
        return { accepted: false, reason: "unavailable" };
      }
      if (lifecycleCheck.inFlight || shutdownHasBegun()) {
        return { accepted: false, reason: "busy" };
      }
      const snap = appUpdateService.snapshot();
      if (
        !appUpdateService.canInstallDownloadedUpdate() ||
        snap.status !== "ready" ||
        !expectedVersion ||
        snap.version !== expectedVersion
      ) {
        return { accepted: false, reason: "not-ready" };
      }
      const prepared = await appUpdateService.prepareDownloadedUpdateInstall();
      if (prepared !== "ready") {
        return {
          accepted: false,
          reason: prepared === "cancelled" ? "install-cancelled" : "install-failed",
        };
      }
      if (
        !mainWindow ||
        mainWindow.isDestroyed() ||
        lifecycleCheck.inFlight ||
        shutdownHasBegun()
      ) {
        return { accepted: false, reason: "busy" };
      }
      const snapAfter = appUpdateService.snapshot();
      if (!appUpdateService.canInstallDownloadedUpdate() || snapAfter.status !== "ready") {
        return { accepted: false, reason: "not-ready" };
      }
      updateInstall.arm();
      const targetWindow = mainWindow;
      setImmediate(() => continueApplicationQuit(targetWindow, () => updateInstall.armed));
      return { accepted: true };
    });
  })
  .catch((error: unknown) =>
    logger.warn("main", "Could not register the update restart handler", error),
  );

mainTrustedIpc.handle("app:renderer-ready", {
  policy: "main-window",
  handle: (event) => {
    if (!mainWindowFor(event)) return false;
    rendererReadiness.markReady();
    return true;
  },
});

async function applyDockIconPreference(preference: DockIconPreference): Promise<boolean> {
  if (process.platform !== "darwin" || !app.dock) return false;
  const iconPath = applicationIconPath(preference === "monochrome");
  const icon = nativeImage.createFromPath(iconPath);
  if (icon.isEmpty()) throw new Error(`Dock icon is unavailable: ${path.basename(iconPath)}`);
  await applyDockIcon(app.dock, icon);
  return true;
}

function applicationIconPath(monochrome = false): string {
  const fileName = monochrome ? "app-icon-monochrome.png" : "app-icon.png";
  return isPackagedRuntime()
    ? path.join(process.resourcesPath, fileName)
    : path.join(app.getAppPath(), "resources", fileName);
}

async function restoreDockIconPreference(preference: DockIconPreference): Promise<void> {
  try {
    await applyDockIconPreference(preference);
  } catch (error) {
    logger.warn("main", "Could not restore the saved Dock icon", error);
    if (preference === "aiden") return;
    try {
      await applyDockIconPreference("aiden");
    } catch (fallbackError) {
      logger.warn("main", "Could not restore the default Dock icon", fallbackError);
    }
  }
}

// The Inbox switch and view, reported by the main window only.
registerInboxDockBadgeIpc({
  isMainWindow: (event) => mainWindowFor(event) !== null,
});

function openExternalUrl(value: string): void {
  try {
    void shell.openExternal(externalUrl(value));
  } catch {
    logger.warn("main", "Blocked invalid external URL", { value });
  }
}

/**
 * Warm the Foundation Models status cache. Never forced: the cache's own
 * lifetime (shorter while the model prepares) limits how often a Dock click
 * or app switch spawns the native helper.
 */
function refreshFoundationModelsStatus(): void {
  if (isTerminalShutdown()) return;
  if (!hostPlatformCapabilities().appleFoundationModels) return;
  void foundationModelsModule
    .load()
    .then(({ foundationModelsConnection }) => {
      if (isTerminalShutdown()) return;
      return foundationModelsConnection.status();
    })
    .catch((error: unknown) => {
      if (isTerminalShutdown()) return;
      logger.warn("foundation-models", "Could not refresh Apple Foundation Models status.", error);
    });
}

/**
 * Show the existing main window once its load settles. A load that failed
 * (for example while the dev server restarted) is retried first; otherwise
 * the failure would reject every later Dock click and leave a blank window.
 */
async function revealExistingMainWindow(existingWindow: BrowserWindow): Promise<void> {
  if (isTerminalShutdown()) return;
  mainWindowLoads.retryFailed(() => existingWindow.loadURL(getWindowUrl("main-window.html")));
  await mainWindowLoads.wait();
  if (isTerminalShutdown() || existingWindow.isDestroyed() || mainWindow !== existingWindow) return;
  existingWindow.show();
  existingWindow.focus();
  linuxBackgroundTray.hide();
}

const linuxBackgroundTray = createLinuxBackgroundTrayController({
  createTray: () => {
    const rawIcon = nativeImage.createFromPath(applicationIconPath(false));
    const trayIcon = rawIcon.isEmpty()
      ? nativeImage.createEmpty()
      : rawIcon.resize({ width: 22, height: 22 });
    return new Tray(trayIcon);
  },
  buildMenu: (template) => Menu.buildFromTemplate(template),
  onOpen: () => {
    showMainWindow();
  },
  onQuit: () => {
    app.quit();
  },
  onError: (error) => {
    logger.warn("electron-lifecycle", "Linux background tray could not be updated.", error);
  },
});

function mainWindowDisplayWorkAreas() {
  const primaryDisplay = screen.getPrimaryDisplay();
  const displays = [
    primaryDisplay,
    ...screen.getAllDisplays().filter((display) => display.id !== primaryDisplay.id),
  ];
  return displays.map((display) => display.workArea);
}

async function createMainWindow(
  options: {
    startupAdmissionHeld?: boolean;
    preloadedSettings?: AppSettings;
    preloadedWindowState?: Awaited<ReturnType<typeof mainWindowState.restore>>;
  } = {},
): Promise<void> {
  if (isTerminalShutdown()) return;
  let rendererCrashTimes: number[] = [];
  // macOS activate, a second-instance event, or a newly registered global
  // shortcut can all arrive while whenReady is still initializing. Never let
  // those alternate paths expose a renderer to a partial shortcut snapshot.
  // The startup window may skip the wait: the startup IPC admission holds its
  // renderer's invokes until shortcuts and reconciliation have finished.
  if (!options.startupAdmissionHeld) await shortcutInitializationPromise;
  if (isTerminalShutdown()) return;
  if (mainWindow && !mainWindow.isDestroyed()) {
    await revealExistingMainWindow(mainWindow);
    return;
  }

  const restoredWindowState =
    options.preloadedWindowState ?? (await mainWindowState.restore(mainWindowDisplayWorkAreas()));
  if (isTerminalShutdown()) return;
  if (mainWindow && !mainWindow.isDestroyed()) {
    await revealExistingMainWindow(mainWindow);
    return;
  }

  const settings = options.preloadedSettings ?? (await configStore.getSettings());
  if (isTerminalShutdown()) return;
  const appearance = appearancePreview.effective(normalizeAppearanceConfig(settings.appearance));
  lastMainWindowAppearance = appearance;
  const windowChrome = resolveWindowChrome({
    platform: process.platform,
    preference: appearance.linuxTitleBar,
    env: process.env,
  });
  if (mainWindow && !mainWindow.isDestroyed()) {
    await revealExistingMainWindow(mainWindow);
    return;
  }

  mainWindow = new BrowserWindow({
    ...mainWindowOptions(
      getPreloadPath(),
      process.platform,
      nativeTheme.shouldUseDarkColors,
      windowChrome,
      resolveMainWindowTranslucentSidebar(appearance, nativeTheme.shouldUseDarkColors),
      process.env,
      resolveMainWindowOpaqueBackground(appearance, nativeTheme.shouldUseDarkColors),
    ),
    ...restoredWindowState.bounds,
    title: app.getName(),
    ...(process.platform === "linux"
      ? { icon: nativeImage.createFromPath(applicationIconPath()) }
      : {}),
  });
  lastMainWindowBackdrop =
    process.platform === "darwin"
      ? resolveMainWindowBackdrop(appearance, nativeTheme.shouldUseDarkColors)
      : undefined;
  resetRendererReadiness();

  const createdWindow = mainWindow;
  linuxBackgroundTray.hide();
  const windowGone = (): boolean =>
    isTerminalShutdown() || createdWindow.isDestroyed() || mainWindow !== createdWindow;
  // Aiden never uses WebRTC, but a live design canvas frame or a chat's
  // generated UI runs its own script here, and Electron ignores the guest CSP's
  // `webrtc 'block'`, so such a page could send STUN or TURN over UDP to a host
  // it names. This stops UDP; TURN over TCP still goes direct (design-mode spec §5.4).
  createdWindow.webContents.setWebRTCIPHandlingPolicy("disable_non_proxied_udp");
  registerBroadcastReceiver(createdWindow);
  imageQuitCoverage.clear();
  mainWindowState.track(createdWindow);
  if (windowChrome === "aiden") {
    // Aiden draws the window controls; keep their maximize/full-screen look current.
    const stopTracking = trackWindowControlsState(createdWindow, (state) => {
      if (!createdWindow.isDestroyed())
        createdWindow.webContents.send(WINDOW_STATE_NOTIFICATION_CHANNEL, state);
    });
    createdWindow.once("closed", stopTracking);
  }
  writeDiagnosticEvent({
    level: "info",
    area: "renderer",
    event: "main-window-created",
    outcome: "completed",
  });
  const createdWebContentsId = createdWindow.webContents.id;
  const mainWindowUrl = getWindowUrl("main-window.html");
  // The Simulator tab's 3D view settles a trackpad orbit when the fingers lift.
  forwardTrackpadScrollEnd(createdWindow.webContents);
  createdWindow.webContents.on("did-start-loading", () => {
    resetRendererReadiness();
    const terminalService = peekLoadedSubsystem("terminalService");
    if (terminalService) terminalService.detachForWebContents(createdWebContentsId);
    peekLoadedSubsystem("browserService")?.closeForWebContents(createdWebContentsId);
  });
  createdWindow.webContents.on("render-process-gone", (_event, details) => {
    void pruneExpiredDiagnosticCrashDumps(currentRuntimeProfile().crashDumpsPath).catch(
      () => undefined,
    );
    writeDiagnosticEvent(
      {
        level: "error",
        area: "renderer",
        event: "renderer-process-gone",
        outcome: "failed",
        code: "renderer-crashed",
        fields: { reason: details.reason, exitCode: details.exitCode },
      },
      { duringShutdown: shutdownHasBegun() },
    );
    logger.error("renderer-lifecycle", "Main renderer process exited", {
      webContentsId: createdWebContentsId,
      reason: details.reason,
      exitCode: details.exitCode,
      cleanupStarted,
      shutdownStarted,
    });
    if (isTerminalShutdown()) rendererReadiness.dispose();
    else rendererReadiness.reset();
    const terminalService = peekLoadedSubsystem("terminalService");
    if (terminalService) terminalService.detachForWebContents(createdWebContentsId);
    peekLoadedSubsystem("browserService")?.closeForWebContents(createdWebContentsId);
    if (windowGone()) return;
    const recoveryDecision = decideRendererRecovery(rendererCrashTimes, Date.now());
    rendererCrashTimes = recoveryDecision.recentCrashTimes;
    if (!recoveryDecision.retry) {
      writeDiagnosticEvent({
        level: "fatal",
        area: "renderer",
        event: "renderer-crash-loop",
        outcome: "failed",
        code: "crash-loop",
        fields: { crashCount: recoveryDecision.attempt },
      });
      createdWindow.destroy();
      return;
    }
    const recovery = mainWindowLoads.replace(
      new Promise<void>((resolve) => {
        setTimeout(resolve, recoveryDecision.backoffMs);
      }).then(async () => {
        if (windowGone()) return;
        await createdWindow.loadURL(mainWindowUrl);
      }),
    );
    writeDiagnosticEvent({
      level: "warn",
      area: "renderer",
      event: "renderer-recovery",
      outcome: "started",
      fields: {
        attempt: recoveryDecision.attempt,
        backoffMs: recoveryDecision.backoffMs,
      },
    });
    void recovery.promise.then(() => {
      if (!mainWindowLoads.isCurrent(recovery)) return;
      if (windowGone()) return;
      writeDiagnosticEvent({
        level: "info",
        area: "renderer",
        event: "renderer-recovery",
        outcome: "recovered",
      });
    });
    void recovery.promise.catch((error: unknown) => {
      if (!mainWindowLoads.isCurrent(recovery)) return;
      const projected = projectDiagnosticError(error);
      writeDiagnosticEvent({
        level: "error",
        area: "renderer",
        event: "renderer-recovery",
        outcome: "failed",
        code: projected.code,
        fields: {
          errorType: projected.errorType,
          fingerprint: projected.fingerprint ?? null,
        },
      });
      logger.error("main", "Could not recover the main renderer after it exited.", error);
      if (!createdWindow.isDestroyed()) createdWindow.destroy();
    });
  });
  createdWindow.webContents.on("unresponsive", () => {
    writeDiagnosticEvent({
      level: "warn",
      area: "renderer",
      event: "renderer-unresponsive",
      outcome: "degraded",
      code: "unresponsive",
    });
    logger.warn("renderer-lifecycle", "Main renderer became unresponsive", {
      webContentsId: createdWebContentsId,
      url: createdWindow.webContents.getURL(),
    });
  });
  createdWindow.webContents.on("responsive", () => {
    writeDiagnosticEvent({
      level: "info",
      area: "renderer",
      event: "renderer-responsive",
      outcome: "recovered",
    });
    logger.info("renderer-lifecycle", "Main renderer became responsive", {
      webContentsId: createdWebContentsId,
    });
  });
  createdWindow.webContents.on(
    "did-fail-load",
    (_event, errorCode, errorDescription, validatedURL, isMainFrame) => {
      writeDiagnosticEvent({
        level: "error",
        area: "renderer",
        event: "renderer-load-failed",
        outcome: "failed",
        code: "launch-failed",
        fields: { loadErrorCode: errorCode, isMainFrame },
      });
      logger.error("renderer-lifecycle", "Renderer load failed", {
        webContentsId: createdWebContentsId,
        errorCode,
        errorDescription,
        validatedURL,
        isMainFrame,
      });
    },
  );
  createdWindow.webContents.on("preload-error", (_event, preloadPath, error) => {
    const projected = projectDiagnosticError(error);
    writeDiagnosticEvent({
      level: "error",
      area: "renderer",
      event: "renderer-preload-failed",
      outcome: "failed",
      code: projected.code,
      fields: {
        errorType: projected.errorType,
        fingerprint: projected.fingerprint ?? null,
      },
    });
    logger.error(
      "renderer-lifecycle",
      "Renderer preload failed",
      { webContentsId: createdWebContentsId, preloadPath },
      error,
    );
  });
  createdWindow.once("ready-to-show", () => {
    if (windowGone()) return;
    writeDiagnosticEvent({
      level: "info",
      area: "renderer",
      event: "renderer-ready",
      outcome: "completed",
    });
    if (restoredWindowState.maximized) createdWindow.maximize();
    if (restoredWindowState.fullScreen) createdWindow.setFullScreen(true);
    createdWindow.show();
  });
  createdWindow.on("close", (event) => {
    shutdownReactivation.onWindowClose(createdWindow, event);
  });
  createdWindow.on("closed", () => {
    peekLoadedSubsystem("terminalService")?.detachForWebContents(createdWebContentsId);
    peekLoadedSubsystem("browserService")?.closeForWebContents(createdWebContentsId);
    if (mainWindow === createdWindow) {
      mainWindow = null;
      lastMainWindowBackdrop = undefined;
      mainWindowLoads.clear();
      rendererReadiness.dispose();
    }
    closeGuard = { ...EMPTY_CLOSE_GUARD };
    protectedAction = null;
  });

  createdWindow.webContents.on("will-prevent-unload", (event) => {
    shutdownReactivation.onWillPreventUnload(event, () => {
      // Never override a newer renderer veto. The approved lifecycle action is
      // retried against a fresh guard revision instead.
      const interruptedAction = protectedAction;
      protectedAction = null;
      // The renderer vetoed the unload: the close that was confirmed is retried and asks again.
      imageQuitCoverage.clear();
      if (interruptedAction === "onboarding-reset") {
        setImmediate(() => void requestOnboardingReset(createdWindow));
      } else if (interruptedAction === "quit") {
        forceAppQuit = false;
        shutdownStarted = false;
        updateInstall.retryScheduled();
        setImmediate(() =>
          continueApplicationQuit(createdWindow, () => {
            updateInstall.retryBegan();
            return true;
          }),
        );
      } else if (interruptedAction === "close") {
        setImmediate(() => void requestWindowClose(createdWindow));
      } else if (interruptedAction === "reload") {
        setImmediate(() => void requestWindowReload(createdWindow));
      } else {
        // No Aiden action was interrupted (for example a crash-recovery load or
        // a close outside the app's own paths). Keeping the window as it is
        // matches what the renderer asked for; turning it into a reload prompt
        // would ask about an action the person never took.
        logger.info(
          "main",
          "The renderer kept the window open during an unload Aiden did not start.",
        );
      }
    });
  });
  createdWindow.webContents.on("did-finish-load", () => {
    protectedAction = null;
  });
  // Only Gemini Live's fixed lifecycle markers, from the main frame, are
  // forwarded; with live apps on, sandboxed-dialog notices from app frames are
  // counted for the canvas (design mode v2 Phase 3a, D10).
  installMainWindowConsole(createdWindow.webContents, {
    liveMarker: (message) =>
      writeDiagnosticEvent({
        level: "info",
        area: "voice",
        event: "legacy-log",
        fields: { message },
      }),
    designLive: designLiveEnabled(),
    registry: () => appFrameRegistry,
  });

  // Navigation rules for every main window (design mode v2 Phase 3a, D9, D11,
  // S1): today's handlers, the loopback refusal in both flag states, and with
  // live apps on, admission and the app guard.
  installMainWindowNavigation(createdWindow.webContents, {
    openExternal: openExternalUrl,
    warn: (message) => logger.warn("design", message),
    designLive: designLiveEnabled(),
    registry: () => appFrameRegistry,
    rendererOrigin: rendererOrigin(),
    ownPorts: () => appFrameOwnPorts(),
    frameFromId: (processId, routingId) => webFrameMain.fromId(processId, routingId) ?? null,
  });
  // With live apps on, admitted app & component board frames get the canvas bridge (D12, S408).
  installAppBridge(createdWindow.webContents, {
    enabled: designLiveEnabled(),
    registry: () => appFrameRegistry,
    isAppOrigin: (origin) => {
      const dc = peekLoadedSubsystem("designCanvas");
      return dc
        ? dc.designAppServers.isAppOrigin(origin) || dc.designBoardServers.isBoardOrigin(origin)
        : false;
    },
    fromId: (processId, routingId) => webFrameMain.fromId(processId, routingId),
  });

  logger.info("main", "Loading renderer", { url: mainWindowUrl });
  mainWindowLoads.replace(createdWindow.loadURL(mainWindowUrl));
  await mainWindowLoads.wait();
  if (windowGone()) return;

  if (process.env.AIDEN_OPEN_DEVTOOLS === "1")
    createdWindow.webContents.openDevTools({ mode: "detach" });
}

/**
 * Upper bound on how long a shortcut or notification waits for the renderer
 * to report ready. Concurrent deliveries share one bounded wait, so a renderer
 * that never becomes ready cannot collect a waiter per keypress.
 */
const RENDERER_READY_DEADLINE_MS = 30_000;
let sharedRendererReadyWait: Promise<boolean> | null = null;

function waitForRendererReady(): Promise<boolean> {
  sharedRendererReadyWait ??= withDeadline(
    () => rendererReadiness.wait(),
    RENDERER_READY_DEADLINE_MS,
  )
    .then((outcome) => outcome.status === "fulfilled")
    .finally(() => {
      sharedRendererReadyWait = null;
    });
  return sharedRendererReadyWait;
}

function showAndFocus(window: BrowserWindow): void {
  if (window.isMinimized()) window.restore();
  window.show();
  window.focus();
}

async function deliverMainWindowNotification(
  channel: NotificationChannel,
  payload: Record<string, unknown>,
): Promise<void> {
  if (isTerminalShutdown()) return;
  await createMainWindow();
  if (isTerminalShutdown()) return;
  if (!(await waitForRendererReady())) {
    if (isTerminalShutdown()) return;
    throw new Error("The main window did not become ready in time.");
  }
  if (isTerminalShutdown() || !mainWindow || mainWindow.isDestroyed()) return;
  showAndFocus(mainWindow);
  switch (channel) {
    case "app:command":
      ipcMain.broadcast("app:command", payload);
      break;
    case "app:navigate":
      ipcMain.broadcast("app:navigate", payload);
      break;
    default:
      // Keep delivery intentionally closed over the two main-window channels
      // above. A new call site must add a literal branch so the IPC inventory
      // contract detects it and requires the preload allowlist in the same diff.
      throw new Error(`Unsupported queued renderer channel: ${channel}`);
  }
}

async function navigateMainWindowAndWait(path: string): Promise<void> {
  if (isTerminalShutdown()) {
    throw new Error("Aiden is shutting down.");
  }
  await createMainWindow();
  if (isTerminalShutdown()) {
    throw new Error("Aiden is shutting down.");
  }
  const ready = await waitForRendererReady();
  if (isTerminalShutdown()) {
    throw new Error("Aiden is shutting down.");
  }
  if (!ready) {
    throw new Error("The main window did not become ready in time.");
  }
  if (!mainWindow || mainWindow.isDestroyed()) {
    throw new Error("The main window is not available.");
  }
  showAndFocus(mainWindow);
  const owner = windowDocumentOwner(mainWindow.webContents);
  const status = await aidenAppNavigation.openPath(path, owner);
  if (status === "blocked") {
    throw new Error("Finish the current task in Aiden before expanding.");
  }
  if (status !== "opened") {
    throw new Error("Aiden's main window could not open this view.");
  }
}

function deliverMainWindowNotificationSafely(
  channel: NotificationChannel,
  payload: Record<string, unknown>,
): void {
  void deliverMainWindowNotification(channel, payload).catch((error: unknown) => {
    if (isTerminalShutdown()) return;
    logger.warn("main", `Could not deliver renderer command "${channel}".`, error);
  });
}

function showMainWindow(): void {
  if (isTerminalShutdown()) return;
  void createMainWindow().catch((error: unknown) => {
    if (isTerminalShutdown()) return;
    logger.warn("main", "Could not show the main window.", error);
  });
}

function pauseForPackagedSubagentSoak(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, SUBAGENT_PACKAGED_SOAK_POLL_MS));
}

async function waitForPackagedSubagentSoak(
  step: string,
  check: () => boolean | Promise<boolean>,
): Promise<void> {
  const deadline = Date.now() + SUBAGENT_PACKAGED_SOAK_WAIT_MS;
  while (Date.now() < deadline) {
    if (await check()) return;
    await pauseForPackagedSubagentSoak();
  }
  throw new Error(`Packaged subagent soak did not reach ${step}.`);
}

async function runPackagedSubagentSoakRendererScript(script: string): Promise<boolean> {
  const window = mainWindow;
  if (!window || window.isDestroyed()) {
    throw new Error("Packaged subagent soak lost its main window.");
  }
  return (await window.webContents.executeJavaScript(script, true)) === true;
}

async function packagedSubagentSoakGenerationError(): Promise<string | null> {
  const window = mainWindow;
  if (!window || window.isDestroyed()) {
    throw new Error("Packaged subagent soak lost its main window.");
  }
  const result = await window.webContents.executeJavaScript(
    SUBAGENT_PACKAGED_SOAK_GENERATION_ERROR_SCRIPT,
    true,
  );
  return typeof result === "string" && result ? result : null;
}

async function settlePackagedSubagentSoak(session: SubagentPackagedSoakSession): Promise<void> {
  const [{ llmClient }, { subagentRuntimeRegistry }, { subagentHealthMetrics }] = await Promise.all(
    [llmClientModule.load(), subagentRuntimeModule.load(), subagentHealthMetricsModule.load()],
  );
  if (!(await llmClient.waitForChatIdle(SUBAGENT_PACKAGED_SOAK_CHAT_ID))) {
    throw new Error("Packaged subagent soak did not settle its parent generation.");
  }
  await waitForPackagedSubagentSoak(
    "child settlement",
    () => !subagentRuntimeRegistry.hasChatChildren(SUBAGENT_PACKAGED_SOAK_CHAT_ID),
  );
  await subagentHealthMetrics.flush();
  await writeSubagentPackagedSoakReceipt(
    session,
    await subagentHealthMetrics.snapshotForPackagedSoak(),
  );
  app.quit();
}

/**
 * Drives exactly one verified, opt-in packaged lifecycle. This is intentionally
 * main-only and fixed-function: normal users have no new IPC, renderer API, or
 * automation endpoint.
 */
async function runPackagedSubagentSoak(session: SubagentPackagedSoakSession): Promise<void> {
  const [{ subagentRuntimeRegistry }, { subagentHealthMetrics }] = await Promise.all([
    subagentRuntimeModule.load(),
    subagentHealthMetricsModule.load(),
  ]);
  await deliverMainWindowNotification("app:navigate", {
    path: SUBAGENT_PACKAGED_SOAK_CHAT_PATH,
  });
  await waitForPackagedSubagentSoak("composer readiness", () =>
    runPackagedSubagentSoakRendererScript(SUBAGENT_PACKAGED_SOAK_SEND_SCRIPT),
  );
  await waitForPackagedSubagentSoak("child start", async () => {
    const generationError = await packagedSubagentSoakGenerationError();
    if (generationError) {
      throw new Error(`Packaged subagent soak parent generation failed: ${generationError}`);
    }
    return subagentRuntimeRegistry.hasChatChildren(SUBAGENT_PACKAGED_SOAK_CHAT_ID);
  });
  // Ownership alone is intentionally insufficient: a child is registered
  // before it acquires a slot and dispatches provider work. Wait for Pi's
  // response callback so the loopback child request is actually in flight.
  await waitForPackagedSubagentSoak("child provider response", () =>
    subagentRuntimeRegistry.hasChatProviderResponse(SUBAGENT_PACKAGED_SOAK_CHAT_ID),
  );
  await waitForPackagedSubagentSoak(
    "aggregate child start",
    async () => (await subagentHealthMetrics.snapshotForPackagedSoak()).starts === 1,
  );

  const action = subagentPackagedSoakAction(session.control.mode);
  switch (action.kind) {
    case "renderer_stop":
      await waitForPackagedSubagentSoak("user stop", () =>
        runPackagedSubagentSoakRendererScript(SUBAGENT_PACKAGED_SOAK_STOP_SCRIPT),
      );
      await settlePackagedSubagentSoak(session);
      return;
    case "main_navigate":
      await deliverMainWindowNotification("app:navigate", {
        path: action.path,
      });
      await waitForPackagedSubagentSoak("Settings navigation", () =>
        runPackagedSubagentSoakRendererScript(SUBAGENT_PACKAGED_SOAK_SETTINGS_VISIBLE_SCRIPT),
      );
      await settlePackagedSubagentSoak(session);
      return;
    case "normal_quit":
      pendingPackagedSubagentSoakReceipt = session;
      app.quit();
      return;
  }
}

registerAppPathOpener(async (path) => {
  await deliverMainWindowNotification("app:navigate", { path });
});

// The last settings the menu was built from, and the commands the renderer
// reports it can run now, so the menu can be rebuilt when either changes.
let applicationMenuInputs: {
  settings: AppSettings;
  acceleratorsEnabled: boolean;
} | null = null;
let applicationMenuAvailable: ReadonlySet<string> | null = null;

bindTrustedIpcGroup(
  WINDOW_CONTROL_IPC_GROUP,
  mainTrustedIpc,
  createWindowControlHandlers<BrowserWindow>({
    mainWindow: () => mainWindow,
    popupMenu: (window, point) => {
      const menu = Menu.getApplicationMenu();
      if (!menu) return false;
      // The renderer measures in CSS pixels; the menu wants window points.
      const zoom = window.webContents.getZoomFactor();
      menu.popup({
        window,
        x: Math.round(point.x * zoom),
        y: Math.round(point.y * zoom),
      });
      return true;
    },
  }),
);

mainTrustedIpc.handle("app:setMenuCommands", {
  policy: "main-window",
  decode: singleArg(parseMenuCommandIds),
  handle: (event, next: ReturnType<typeof parseMenuCommandIds>) => {
    if (!mainWindowFor(event)) return false;
    if (!next) return false;
    const current = applicationMenuAvailable;
    if (current && current.size === next.size && [...next].every((id) => current.has(id)))
      return true;
    applicationMenuAvailable = next;
    if (applicationMenuInputs)
      setupApplicationMenu(
        applicationMenuInputs.settings,
        applicationMenuInputs.acceleratorsEnabled,
      );
    return true;
  },
});

function setupApplicationMenu(settings: AppSettings, acceleratorsEnabled = true): void {
  applicationMenuInputs = { settings, acceleratorsEnabled };
  if (!acceleratorsEnabled) {
    Menu.setApplicationMenu(null);
    return;
  }
  const bindings = effectiveBindings(migrateLegacyKeybindings(settings.keybindings, settings));
  const menu = Menu.buildFromTemplate(
    applicationMenuTemplate({
      platform: process.platform,
      appName: app.getName(),
      bindings,
      available: applicationMenuAvailable,
      actions: {
        checkForUpdates: () => {
          if (isTerminalShutdown()) return;
          void appUpdateService.checkNow(true);
        },
        deliverCommand: (commandId) =>
          deliverMainWindowNotificationSafely("app:command", { commandId }),
        reload: (ignoreCache) => {
          if (mainWindow && !mainWindow.isDestroyed()) {
            void requestWindowReload(mainWindow, { ignoreCache });
          }
        },
      },
    }),
  );
  Menu.setApplicationMenu(menu);
}

if (!ownsSingleInstanceLock) {
  app.quit();
} else {
  // First, so a crash in the startup below is covered.
  installAnalyticsCrashCapture();
  registerNativeHandlers();
  let lastDockIconPreference: DockIconPreference | undefined;
  appearanceEvents.onChange((appearance) => {
    applyMainWindowAppearance(appearance);
    if (
      process.platform === "darwin" &&
      !shutdownHasBegun() &&
      lastDockIconPreference !== appearance.dockIcon
    ) {
      lastDockIconPreference = appearance.dockIcon;
      void restoreDockIconPreference(appearance.dockIcon);
    }
  });
  nativeTheme.on("updated", () => {
    if (lastMainWindowAppearance) applyMainWindowAppearance(lastMainWindowAppearance);
  });
  const lazyHandlerGroups = registerHandlers(
    (event) => !!mainWindow && !mainWindow.isDestroyed() && event.sender === mainWindow.webContents,
    {
      navigateMainWindow: (path) => navigateMainWindowAndWait(path),
      loadTerminal: () => terminalModule.load(),
    },
  );
  registerTerminalServiceLoader(() => terminalModule.load());
  registeredLazyHandlerGroups = [...lazyHandlerGroups, registerLazyBrowserHandlers()];

  app.on("child-process-gone", (_event, details) => {
    void pruneExpiredDiagnosticCrashDumps(currentRuntimeProfile().crashDumpsPath).catch(
      () => undefined,
    );
    writeDiagnosticEvent(
      {
        level: "error",
        area: "electron",
        event: "child-process-gone",
        outcome: "failed",
        code: "internal-error",
        fields: {
          processType: details.type,
          reason: details.reason,
          exitCode: details.exitCode,
        },
      },
      { duringShutdown: shutdownHasBegun() },
    );
    logger.error("electron-lifecycle", "Electron child process exited unexpectedly", details);
  });

  const deepLinkCoordinator = createDeepLinkCoordinator({
    listRegularChats: () => listRegularDesktopChats(),
    listWorkspaces: () => configStore.listWorkspaces(),
    navigateToPath: (targetPath) =>
      deliverMainWindowNotification("app:navigate", { path: targetPath }),
    logWarn: (message, details) => logger.warn("deep-link", message, details),
  });
  activeDeepLinkCoordinator = deepLinkCoordinator;

  if (shouldRegisterDeepLinkProtocol(isPackagedRuntime(), process.env)) {
    try {
      if (process.defaultApp && process.argv.length >= 2) {
        app.setAsDefaultProtocolClient(AIDEN_PROTOCOL_SCHEME, process.execPath, [
          path.resolve(process.argv[1]!),
        ]);
      } else {
        app.setAsDefaultProtocolClient(AIDEN_PROTOCOL_SCHEME);
      }
    } catch (error) {
      logger.warn("deep-link", "Could not register the aiden:// protocol handler.", error);
    }
  }

  app.on("open-url", (event, url) => {
    event.preventDefault();
    shutdownReactivation.onOpenUrl(url);
  });

  deepLinkCoordinator.handleArgv(process.argv.slice(1));

  app.on("second-instance", (_event, commandLine) => {
    // A dispatched deep link focuses the window through its navigation
    // delivery; a rejected/malformed link must still bring Aiden forward.
    shutdownReactivation.onSecondInstance(commandLine.slice(1));
  });
  // A hidden snapshot window must not keep a closing app alive.
  app.on("browser-window-created", (_event, created) => {
    created.on("closed", () => {
      if (isAuxiliaryWindow(created)) return;
      const remaining = BrowserWindow.getAllWindows()
        .filter((window) => !window.isDestroyed())
        .map((window) => ({ auxiliary: isAuxiliaryWindow(window) }));
      const backgroundServiceRunning = isAidenRemoteKeepingAppAlive();
      if (shouldReleaseAuxiliaryWindows(process.platform, backgroundServiceRunning, remaining)) {
        disposeVisualSnapshots();
        peekLoadedSubsystem("pillWindow")?.destroyPill();
        peekLoadedSubsystem("quickChatWindow")?.destroyQuickChat();
        peekLoadedSubsystem("botBubblesWindow")?.releaseBotBubbleOverlays();
      } else if (
        shouldShowLinuxBackgroundTray({
          platform: process.platform,
          backgroundServiceRunning,
          shuttingDown: shutdownHasBegun(),
          remainingWindows: remaining,
        })
      ) {
        linuxBackgroundTray.show();
      }
    });
  });

  app.on("window-all-closed", () => {
    const backgroundServiceRunning = isAidenRemoteKeepingAppAlive();
    logger.info("electron-lifecycle", "All application windows closed", {
      platform: process.platform,
      backgroundServiceRunning,
    });
    if (shouldQuitAfterAllWindowsClose(process.platform, backgroundServiceRunning)) {
      app.quit();
    } else if (
      shouldShowLinuxBackgroundTray({
        platform: process.platform,
        backgroundServiceRunning,
        shuttingDown: shutdownHasBegun(),
        remainingWindows: [],
      })
    ) {
      linuxBackgroundTray.show();
    }
  });

  app.on("activate", () => {
    shutdownReactivation.onActivate();
  });

  app.on("before-quit", (event) => {
    logger.info("electron-lifecycle", "Application before-quit", {
      forceAppQuit,
      shutdownStarted,
      lifecycleCheckInFlight: lifecycleCheck.inFlight,
      hasMainWindow: Boolean(mainWindow && !mainWindow.isDestroyed()),
    });
    if (forceAppQuit) return;
    event.preventDefault();
    if (shutdownHasBegun() || lifecycleCheck.inFlight) return;
    // The quit a last-window close confirmed takes its coverage here, once.
    const confirmedByWindowClose = imageQuitCoverage.consume();
    if (mainWindow && !mainWindow.isDestroyed()) {
      void requestApplicationQuit(mainWindow);
    } else if (confirmImageRequestsBeforeQuit(null, confirmedByWindowClose)) {
      // No window (macOS keeps running after the last one closes): runs may still be on the wire,
      // and any beyond what the close confirmed are asked about now.
      void shutdownAndQuit();
    } else {
      quitNotStarted("image-requests-kept");
    }
  });

  app.on("will-quit", () => {
    logger.info("electron-lifecycle", "Application will-quit");
    disposeVisualSnapshots();
    cleanupApplication();
    peekLoadedSubsystem("piCredentialStore")?.clearCache();
  });
  app.on("quit", (_event, exitCode) => {
    logger.info("electron-lifecycle", "Application quit", { exitCode });
    // Last, once the process is really exiting: a death during the awaited
    // shutdown work still counts as an unclean exit next launch.
    analyticsService().markCleanExit();
  });

  // Only a real content change reaches the renderer, and concurrent triggers
  // coalesce, which is what makes this affordable on every focus.
  async function portableCredentialSnapshot() {
    const [providers, mcpServers] = await Promise.all([
      configStore.listProviders(),
      configStore.listMcpServers(),
    ]);
    return { providers, mcpServers };
  }
  const reloadAndReconcilePortableConfig = createLastSafeSnapshotReload(
    () => configStore.cachedPortableConfigSafeForCredentialReconciliation(),
    portableCredentialSnapshot,
    reloadPortableConfig,
    async (previous, next) => {
      // Throw rather than returning cleanly if terminal shutdown committed: a
      // clean return would advance the last-safe snapshot without removing
      // retired keychain credentials. Pre-commit shutdown still runs normally
      // so a cancelled quit never skips credential cleanup.
      if (isTerminalShutdown()) {
        throw new Error("Portable credential reconciliation refused after shutdown committed.");
      }
      const [
        { reconcileExternalProviderCredentialChanges },
        { reconcileExternalMcpCredentialChanges },
      ] = await Promise.all([
        providerCredentialRotationModule.load(),
        mcpCredentialCleanupModule.load(),
      ]);
      if (isTerminalShutdown()) {
        throw new Error("Portable credential reconciliation refused after shutdown committed.");
      }
      await Promise.all([
        reconcileExternalProviderCredentialChanges(previous.providers, next.providers),
        reconcileExternalMcpCredentialChanges(
          previous.mcpServers,
          next.mcpServers,
          (serverId) =>
            peekLoadedSubsystem("mcpManager")?.disconnect(serverId) ?? Promise.resolve(),
        ),
      ]);
    },
  );
  setPortableCredentialSnapshotListener(() => reloadAndReconcilePortableConfig.syncCurrent());
  const portableConfigWatcher = createPortableConfigWatcher(
    reloadAndReconcilePortableConfig,
    () => {
      if (isTerminalShutdown()) return;
      peekLoadedSubsystem("skillRegistry")?.invalidate();
      // Values typed into config.json by hand move into the keychain before
      // Settings re-reads it, so the renderer never holds (and later re-saves)
      // the plain-text copy.
      void mcpServerSaveModule
        .load()
        .then(({ sealPlaintextMcpServerFields }) => {
          if (isTerminalShutdown()) return;
          return sealPlaintextMcpServerFields();
        })
        .catch((error: unknown) => {
          if (isTerminalShutdown()) return;
          logger.warn("mcp", "Could not move MCP env and header values into the keychain.", error);
        })
        .finally(() => {
          if (isTerminalShutdown()) return;
          // Covers initial repair from an unsafe config (when no prior safe
          // snapshot existed to diff) as well as post-seal external reloads.
          void peekLoadedSubsystem("botSessionRuntime")?.refreshConnectCards?.();
          ipcMain.broadcast("app:config-externally-changed", {});
          // Prewarm newly enabled, non-provider-auth HTTP MCP servers that are not
          // already connected, even on a cold start where mcpModule wasn't loaded yet.
          if (!isTerminalShutdown()) {
            void configStore
              .listMcpServers()
              .then(async (servers) => {
                if (isTerminalShutdown()) return;
                const httpCandidates = servers.filter(
                  (server) =>
                    server.enabled &&
                    server.transport === "http" &&
                    !server.authProvider &&
                    mcpServerOffersTools(server),
                );
                if (httpCandidates.length === 0 || isTerminalShutdown()) return;
                const { mcpManager, prewarmMcpServers } = await mcpModule.load();
                if (isTerminalShutdown()) return;
                const toPrewarm = httpCandidates.filter(
                  (server) => !mcpManager.hasExistingConnector(server.id),
                );
                if (toPrewarm.length > 0) prewarmMcpServers(toPrewarm);
              })
              .catch(() => undefined);
          }
          void configStore
            .getSettings()
            .then((settings) => {
              const appearance = appearancePreview.effective(
                normalizeAppearanceConfig(settings.appearance),
              );
              nativeTheme.themeSource = appearance.mode;
              applyMainWindowAppearance(appearance);
            })
            .catch(() => undefined);
        });
    },
    (error: unknown) => {
      if (isTerminalShutdown()) return;
      logger.warn("portable-config", "Failed to re-read the portable config", error);
    },
  );

  let initialMainWindow: Promise<void> = Promise.resolve();
  let startupIpcAdmitted = false;
  app
    .whenReady()
    .then(async () => {
      // One owner each for the default session's webRequest and its permission
      // handlers and session events (design mode v2 Phase 3a, D6, D8), claimed
      // synchronously before any window exists. Unpackaged builds also stub the
      // session's own setters, so nothing else can take them over.
      const defaultWebRequest = claimDefaultSessionWebRequest(session.defaultSession.webRequest, {
        guardSetters: !isPackagedRuntime(),
        log: (kind, fields) =>
          writeDiagnosticEvent({
            level: "warn",
            area: "electron",
            event: "electron-degraded",
            fields: {
              kind,
              subscriber: typeof fields.subscriber === "string" ? fields.subscriber : null,
            },
          }),
      });
      const defaultPermissions = claimDefaultSessionPermissions(session.defaultSession, {
        guardSetters: !isPackagedRuntime(),
      });
      // E2E observers subscribe through the dispatcher like any other owner,
      // because the stubbed setters refuse them (unpackaged builds only).
      if (!isPackagedRuntime() && process.env.AIDEN_E2E_WEB_REQUEST_OBSERVER === "1") {
        (globalThis as { __aidenE2eWebRequest?: typeof defaultWebRequest }).__aidenE2eWebRequest =
          defaultWebRequest;
      }
      // Live app frames' subscribers on both (D3–D8), before any window. With
      // live apps off nothing is subscribed; app service workers from earlier
      // runs are still cleared (S76) if any were recorded on disk.
      const appSwOriginsFile = path.join(app.getPath("userData"), "design", "app-sw-origins.json");
      if (designLiveEnabled()) {
        const [{ installAppNetwork }, { createAppServiceWorkerOrigins }] = await Promise.all([
          appNetworkModule.load(),
          appServiceWorkerOriginsModule.load(),
        ]);
        appNetwork = installAppNetwork({
          enabled: true,
          webRequest: defaultWebRequest,
          permissions: defaultPermissions,
          isAppOrigin: (origin) => {
            const dc = peekLoadedSubsystem("designCanvas");
            return dc
              ? dc.designAppServers.isAppOrigin(origin) ||
                  dc.designBoardServers.isBoardOrigin(origin)
              : false;
          },
          appForOrigin: (origin) => {
            const dc = peekLoadedSubsystem("designCanvas");
            return dc
              ? (dc.designAppServers.appForOrigin(origin) ??
                  dc.designBoardServers.boardForOrigin(origin))
              : undefined;
          },
          mainContents: () =>
            mainWindow && !mainWindow.isDestroyed() ? mainWindow.webContents : null,
          rendererOrigin: rendererOrigin(),
          loopbackPorts: aidenLoopbackPorts,
          commandLine: app.commandLine,
          inspectorUrl: () => inspectorUrl(),
          serviceWorkers: createAppServiceWorkerOrigins({
            file: appSwOriginsFile,
            session: session.defaultSession,
            log: (event) => logger.warn("design", event),
          }),
          log: (event, fields) => logger.warn("design", event, fields),
          recordFile: isPackagedRuntime()
            ? undefined
            : process.env.AIDEN_E2E_DESIGN_LIVE_RECORD || undefined,
        });
        appFrameRegistry = appNetwork?.registry ?? null;
      } else {
        appNetwork = null;
        appFrameRegistry = null;
        if (existsSync(appSwOriginsFile)) {
          void appServiceWorkerOriginsModule
            .load()
            .then(({ createAppServiceWorkerOrigins }) =>
              createAppServiceWorkerOrigins({
                file: appSwOriginsFile,
                session: session.defaultSession,
                log: (event) => logger.warn("design", event),
              }).clear(),
            )
            .catch(() => undefined);
        }
      }
      const runtimeProfile = currentRuntimeProfile();
      writeDiagnosticEvent({
        level: "info",
        area: "app",
        event: "electron-ready",
        outcome: "completed",
        fields: {
          runtimeProfile: runtimeProfile.id,
          appVersion: app.getVersion(),
          electronVersion: process.versions.electron,
        },
      });
      if (runtimeProfile.id === "development" && process.platform === "darwin") {
        app.dock?.setBadge("DEV");
      }
      // Claim any pending restart-handoff PTY daemon ticket immediately (well
      // inside the 120 s handoff window) or reap leftover daemon state from a
      // prior crash, SIGKILL, or expired handoff.
      const ptyRuntimeRoot = path.join(app.getPath("userData"), "pty");
      let hasPendingPtyState = false;
      try {
        hasPendingPtyState = existsSync(ptyRuntimeRoot) && readdirSync(ptyRuntimeRoot).length > 0;
      } catch {
        hasPendingPtyState = false;
      }
      if (hasPendingPtyState) {
        void terminalModule.load().catch((error: unknown) => {
          logger.warn("terminal", "Could not adopt or reap terminal daemon state.", error);
        });
      }
      // Inbox snoozes: one timer for the next wake, plus the early wake when
      // a run needs an approval, an answer, or fails. Local only.
      startChatTriage();
      // The Inbox's Needs you count on the Dock tile (or Linux launcher), from
      // local state and paired hosts' cached feeds. No polling, no network.
      startInboxDockBadge({ packaged: isPackagedRuntime() });
      // Local-only housekeeping for on-device speech storage; no network.
      void prepareLocalSpeechStorage().catch((error: unknown) => {
        logger.warn("local-speech", `Speech storage cleanup failed: ${String(error)}`);
      });
      // Delete-only: the retired benchmark, Artificial Analysis, pace and
      // Telegram leftovers. Local, never awaited, never rejects; retried next launch.
      void cleanUpRetiredData();
      // Delete-only: v1's design-system offer log and its key (3d, S114). Local, never rejects.
      void import("./services/design-canvas/retired-design-system-offers.js")
        .then(({ cleanUpRetiredDesignSystemOffers }) =>
          cleanUpRetiredDesignSystemOffers(undefined, {
            onFailure: (file) =>
              logger.debug(
                "design-mode",
                `Could not remove ${file}; it will be retried next launch.`,
              ),
          }),
        )
        .catch((error: unknown) =>
          logger.debug(
            "design-mode",
            `Could not load retired design-system offer cleanup: ${String(error)}`,
          ),
        );
      // Finish a workspace memory move that a busy database or a crash left
      // pending after Change folder. Local; reads one small file when idle.
      void import("./services/folder-memory-moves-main.js")
        .then(({ folderMemoryMoves }) => folderMemoryMoves.settle())
        .catch((error: unknown) =>
          logger.error("memory", "Could not load pending workspace memory moves.", error),
        );
      const packagedSubagentSoak = await loadSubagentPackagedSoakSession({
        isPackaged: isPackagedRuntime(),
      });
      if (packagedSubagentSoak && !subagentsEnabled()) {
        throw new Error("Packaged subagent soak requires the internal subagent opt-in.");
      }
      if (!isPackagedRuntime()) {
        logger.info("dev-log", `Writing dev log to ${devLogPath() ?? "unknown"}`);
        logger.info("electron-lifecycle", "Electron application ready", {
          appName: app.getName(),
          appVersion: app.getVersion(),
          electronVersion: process.versions.electron,
          chromeVersion: process.versions.chrome,
          pid: process.pid,
          userDataPath: runtimeProfile.userDataPath,
          crashDumpsPath: runtimeProfile.crashDumpsPath,
        });
      }
      // Hydrate learned route-level media bounds before any generation starts.
      // Loaded lazily so the startup graph does not pull the media/projection
      // modules and their tool dependencies into the main entry chunk.
      await import("./services/media-limit.js")
        .then(async ({ defaultMediaLimitStore }) => {
          const { createMediaLimitPersistence } =
            await import("./services/media-limit-persistence.js");
          await defaultMediaLimitStore.attachPersistence(
            createMediaLimitPersistence({ root: () => app.getPath("userData") }),
          );
        })
        .catch(() => undefined);
      // Start the main window now so the renderer bundle loads in parallel
      // with the reconcile chain below. The startup IPC admission (installed in
      // bootstrap.ts) holds every renderer invoke until that chain finishes,
      // so no renderer reads or writes state before reconciliation.
      const [preloadedSettings, preloadedWindowState] = await Promise.all([
        configStore.getSettings(),
        mainWindowState.restore(mainWindowDisplayWorkAreas()),
      ]);
      nativeTheme.themeSource = normalizeAppearanceConfig(preloadedSettings.appearance).mode;
      // Before the window loads: a document only gets the custom-scheme image
      // loaders that exist when it commits. The store itself opens below.
      installStudioAssetProtocol({
        enabled: studioAssetsEnabled(),
        store: studioAssetStore,
        grants: studioAssetGrants,
        registerProtocol: registerStudioAssetProtocol,
      });
      // Design mode frames workspace files only through granted aiden-design:// hosts. It is
      // registered before the window loads: a page only reaches the schemes handled when it
      // loaded, so the canvas's own <img> frames would otherwise fail with an unknown scheme.
      if (designModeEnabled()) {
        const { startDesignProtocol } = await import("./services/design-canvas/protocol-main.js");
        startDesignProtocol();
      }
      // Stored chat images load via aiden-attachment:// <img> tags in the main window, so the
      // handler must exist before the document commits (same Electron URLLoaderFactory rule).
      registerChatAttachmentProtocol();
      registerGenerativeUiProtocol();
      initialMainWindow = createMainWindow({
        startupAdmissionHeld: true,
        preloadedSettings,
        preloadedWindowState,
      });
      // Observed below after reconciliation; never an unhandled rejection.
      initialMainWindow.catch(() => undefined);
      // Independent: each owns its own userData folder (terminal-history,
      // aiden-live, hooks, subagent trust stores) and module state, and each failure only warns.
      // Each step is skipped once a quit has begun, so no service starts after shutdown.
      const userDataPath = app.getPath("userData");
      addProtectedAgentConfigRoots([
        path.join(userDataPath, "subagent-memory"),
        path.join(userDataPath, "subagent-refinements"),
        path.join(userDataPath, "subagent-forks"),
        path.join(userDataPath, "workflow-resources-trust.json"),
        path.join(userDataPath, "app-proposals.json"),
      ]);
      await Promise.all([
        (async () => {
          if (shutdownHasBegun()) return;
          try {
            await initializeAidenLiveService();
          } catch (error) {
            logger.warn(
              "aiden-live",
              "Aiden Live thread recovery is unavailable; Live starts will retry before writing session metadata.",
              error,
            );
          }
        })(),
        (async () => {
          if (shutdownHasBegun()) return;
          try {
            const [
              { initializeHookService },
              { initializeSubagentAgentsService },
              { initializeSubagentWatchdogService },
            ] = await Promise.all([
              hookServiceModule.load(),
              subagentAgentsServiceModule.load(),
              subagentWatchdogServiceModule.load(),
            ]);
            if (shutdownHasBegun()) return;
            await Promise.all([
              initializeHookService(),
              initializeSubagentAgentsService(),
              initializeSubagentWatchdogService(),
            ]);
          } catch (error) {
            logger.warn(
              "hooks",
              "Hook settings could not be loaded; tool calls are blocked until they load, and each event tries again.",
              error,
            );
          }
        })(),
      ]);
      // Reconcile every persisted active child at the actual restart boundary,
      // before a renderer can read or append run history.
      const [, , , , subagentStartupStatePresent] = await Promise.all([
        piRuntimeEffectStore.initialize(),
        displayImageArtifactStore.initialize(),
        generativeUiArtifactStore.initialize(),
        startStudioAssets({
          enabled: studioAssetsEnabled(),
          store: studioAssetStore,
          onError: (error) =>
            logger.warn(
              "studio",
              "Studio assets are unavailable; Images will report a storage error.",
              error,
            ),
        }),
        hasSubagentStartupState(userDataPath),
      ]);
      // Remove picture files left behind by chats deleted while Aiden was closed.
      chatStore.scheduleImageSweep();
      // Directly after the studio assets and before startup IPC admission: the ledger's restart sweep
      // runs here exactly once, before any run can start. With the flag off nothing is created.
      if (createImagesEnabled() && !shutdownHasBegun()) {
        const { createImagesRuntime } = await createImagesModule.load();
        if (!shutdownHasBegun())
          await createImagesRuntime.initialize({
            enabled: true,
            onError: (error) =>
              logger.warn(
                "create-images",
                "Create Images storage is unavailable; Images will report a storage error.",
                error,
              ),
          });
      }
      const quarantinedImageArtifactPath = displayImageArtifactStore.quarantinedPath();
      if (quarantinedImageArtifactPath) {
        logger.warn(
          "pi",
          `Invalid image artifact staging was preserved at ${quarantinedImageArtifactPath}; Aiden opened a clean staging store.`,
        );
      }
      const displayImageArtifactAvailability = displayImageArtifactStore.availability();
      if (!displayImageArtifactAvailability.available) {
        logger.warn(
          "pi",
          "Image artifact recovery is unavailable; chat mutations will remain blocked.",
          new Error(displayImageArtifactAvailability.reason),
        );
      }
      const generativeUiArtifactAvailability = generativeUiArtifactStore.availability();
      if (!generativeUiArtifactAvailability.available) {
        logger.warn(
          "pi",
          "Generative UI artifact recovery is unavailable; chat mutations will remain blocked.",
          new Error(generativeUiArtifactAvailability.reason),
        );
      }
      const loadedSubagents = subagentStartupStatePresent
        ? await (async () => {
            const [
              { subagentRunStore },
              {
                backgroundSubagentMain,
                backgroundSubagentNoticesMain,
                installBackgroundSubagentMainControls,
                noteBackgroundSubagentStartupReconciled,
                runDesktopStartupWorkflowAutoResume,
                subagentWorktreeManagerMain,
              },
            ] = await Promise.all([subagentRunStoreModule.load(), backgroundSubagentModule.load()]);
            await subagentRunStore.initialize();
            installBackgroundSubagentMainControls();
            await backgroundSubagentMain.reconcileStartup();
            noteBackgroundSubagentStartupReconciled();
            return {
              subagentRunStore,
              backgroundSubagentNoticesMain,
              runDesktopStartupWorkflowAutoResume,
              subagentWorktreeManagerMain,
            };
          })()
        : undefined;
      // Expiry cleanup is not part of reconciliation; let it run alongside
      // the rest of startup instead of delaying the first window.
      void toolOutputStore.pruneExpired().catch(() => {
        logger.warn("pi", "Expired tool output cleanup could not complete.");
      });
      const toolOutputCleanup = setInterval(
        () => {
          void toolOutputStore.pruneExpired().catch(() => {
            logger.warn("pi", "Expired tool output cleanup could not complete.");
          });
        },
        60 * 60 * 1_000,
      );
      toolOutputCleanup.unref();
      const [
        {
          backgroundJobs,
          checkBacks,
          onDesignJobChange,
          pullRequestFollows,
          reapFollowThroughProcesses,
          savedFollowThroughGoals,
          startFollowThrough,
        },
        { piCompactionSessionStore },
        { connectDesignAppJobs, designAppRecoveryDone },
      ] = await Promise.all([
        followThroughModule.load(),
        piCompactionSessionStoreModule.load(),
        designAppJobsBridgeModule.load(),
      ]);
      // Design mode's live apps run as background jobs; connect once follow-through loads.
      connectDesignAppJobs({
        jobs: backgroundJobs,
        onJobChange: onDesignJobChange,
        ownedPids: (rows) => backgroundJobs.ownedPids(rows),
        terminalShellPids: () => peekLoadedSubsystem("terminalService")?.shellPids() ?? [],
      });
      // Stop prior-session shells before startup removes chats or worktrees.
      const processRecoveryReady = await reapFollowThroughProcesses().then(
        () => true,
        (error: unknown) => {
          logger.warn(
            "background-jobs",
            "Could not finish recovery of prior-session processes.",
            error,
          );
          return false;
        },
      );
      // Design apps start only once the last session's leftovers are reaped.
      designAppRecoveryDone(processRecoveryReady);
      if (loadedSubagents) {
        const { reconcilePendingChatDeletions } = await chatDeletionRecoveryModule.load();
        await reconcilePendingChatDeletions(loadedSubagents.subagentRunStore, (chatId) =>
          designCanvasLoader.track(async () => {
            loadedSubagents.backgroundSubagentNoticesMain.chatDeleted(chatId);
            await loadedSubagents.subagentWorktreeManagerMain.tombstoneChatWorktrees(chatId);
            await toolOutputStore.deleteByChat(chatId);
            if (displayImageArtifactAvailability.available) {
              await displayImageArtifactStore.deleteChat(chatId);
            }
            if (generativeUiArtifactAvailability.available) {
              await generativeUiArtifactStore.deleteChat(chatId);
            }
            await piRuntimeEffectStore.deleteChat(chatId);
            await piCompactionSessionStore.deleteChat(chatId);
            // The chat's comments and view leave its workspace's canvas before the
            // remove, and its claim and artifact frames after it; the canvas stays.
            const [{ recoverDeletedChatCanvas }, { forgetChatInboxState }] = await Promise.all([
              import("./services/design-canvas/cleanup.js"),
              chatInboxForgetModule.load(),
            ]);
            await designCanvasLoader.run(
              ({ designCanvasChatCleanup, designWorkspaceCanvasStore }) =>
                recoverDeletedChatCanvas(
                  {
                    getMeta: (id) => chatStore.getMeta(id),
                    remove: (id) => chatStore.remove(id),
                    cleanup: designCanvasChatCleanup,
                    workspaceIds: () => designWorkspaceCanvasStore.workspaceIds(),
                    onError: (error) =>
                      logger.warn(
                        "design",
                        "Could not remove a deleted chat's page claim and artifacts from its design canvas.",
                        error,
                      ),
                  },
                  chatId,
                ),
            );
            // The same Inbox cleanup the live delete runs: no snooze or pin is left
            // behind for a chat whose delete a crash cut short.
            await forgetChatInboxState(
              { readMarkers: chatReadMarkers, triage: chatTriage },
              chatId,
              (area, message, error) => logger.warn(area, message, error),
            );
          }),
        );
      }
      // Sweep any temporary floating chats left over from a prior crash, then
      // prepare No workspace folders before any renderer draft exists.
      const [startupChats, startupWorkspaces] = await Promise.all([
        chatStore.list(),
        configStore.listWorkspaces(),
      ]);
      const needsEphemeralSweep = startupChats.some((meta) => chatSurface(meta) === "ephemeral");
      const chatWorkspaceIds = new Set(
        startupChats.map((meta) => meta.workspaceId).filter((id): id is string => Boolean(id)),
      );
      const needsNoWorkspacePrep = startupWorkspaces.some(
        (ws) =>
          (ws.id === "default" && !ws.folderPath && !ws.noWorkspace && !ws.managedWorktree) ||
          (Boolean(ws.noWorkspace) && ws.id !== "default" && !chatWorkspaceIds.has(ws.id)),
      );
      await Promise.all([
        needsEphemeralSweep
          ? chatApplicationModule
              .load()
              .then(({ chatApplicationService }) =>
                chatApplicationService.sweepOrphanedEphemeralChats(),
              )
              .catch((error: unknown) => {
                logger.warn("chats", "Could not sweep orphaned temporary chats at startup.", error);
              })
          : undefined,
        needsNoWorkspacePrep
          ? workspaceApplicationModule
              .load()
              .then(({ workspaceApplicationService }) =>
                workspaceApplicationService.prepareNoWorkspaceChats(),
              )
              .catch((error: unknown) => {
                logger.warn(
                  "workspace",
                  "No workspace chats could not be prepared; they keep their current folders.",
                  error,
                );
              })
          : undefined,
      ]);
      // 24h auto-resume for interrupted workflows on interactive attended desktop reopen (D6).
      // Suppressed automatically in CI, tests, E2E, smoke, soak, and headless launches.
      if (loadedSubagents) {
        void loadedSubagents.runDesktopStartupWorkflowAutoResume().catch((error: unknown) => {
          logger.warn("subagents", "Startup workflow auto-resume failed.", error);
        });
      }
      void import("./services/attachments.js")
        .then(({ sweepStaleClipboardTempImages }) => sweepStaleClipboardTempImages())
        .catch((error: unknown) => {
          logger.warn(
            "attachments",
            "Could not sweep stale staged clipboard images at startup.",
            error,
          );
        });
      await recoverStagedArtifactsAtStartup({
        available: displayImageArtifactAvailability.available,
        store: displayImageArtifactStore,
        payloadKey: "attachments",
        loadChat: (chatId) => chatStore.get(chatId),
        appendMessage: async (chatId, message) => {
          await chatStore.appendMessage(chatId, message);
        },
        onError: (error) =>
          logger.warn(
            "pi",
            "Could not recover staged image artifacts; affected chats remain blocked.",
            error,
          ),
      });
      await recoverStagedArtifactsAtStartup({
        available: generativeUiArtifactAvailability.available,
        store: generativeUiArtifactStore,
        payloadKey: "htmlArtifacts",
        loadChat: (chatId) => chatStore.get(chatId),
        appendMessage: async (chatId, message) => {
          await chatStore.appendMessage(chatId, message);
        },
        onError: (error) =>
          logger.warn(
            "pi",
            "Could not recover staged HTML artifacts; affected chats remain blocked.",
            error,
          ),
      });
      if (hostPlatformCapabilities().bots && !isShutdownCommitted()) {
        const [hasPersistedBots, chats] = await Promise.all([
          hasPersistedBotState(runtimeProfile.userDataPath),
          chatStore.list(),
        ]);
        const hasBotStateOrChats =
          hasPersistedBots || chats.some((chat) => chat.botId !== undefined);
        if (hasBotStateOrChats && !isShutdownCommitted()) {
          const [
            { installElectronConnectorWatchTransport },
            {
              initializeBotApplicationService,
              markBotApplicationStarted,
              trackConnectionSetupFocus,
            },
          ] = await Promise.all([
            import("./services/bot-routine-events/connector-watch-startup.js"),
            botStartupBundleModule.load(),
          ]);
          installElectronConnectorWatchTransport(true);
          if (!isShutdownCommitted()) {
            const outcome = await startBotApplication({
              supported: hostPlatformCapabilities().bots,
              initialize: initializeBotApplicationService,
              trackConnectionSetupFocus,
              isShutdownCommitted,
              logError: (message, error) => logger.error("bots", message, error),
            });
            if (outcome === "started") markBotApplicationStarted();
          }
        }
      }
      // Bot computers left running by an earlier launch stop, and interrupted ones are
      // marked for Reset. Apple silicon only; a Mac that never chose Set up runs no Lume.
      if (hostPlatformCapabilities().botComputers) {
        void import("./services/bot-computers/bot-computers-main.js")
          .then(({ reconcileBotComputers }) => reconcileBotComputers())
          .catch((error) =>
            logger.warn("bot-computers", "Bot computer startup check did not finish.", error),
          );
      }
      // One-time legacy cleanup runs after recoverable artifacts and Bot identity
      // restoration, but before renderers, schedules, or remote clients can write.
      try {
        if (!(await isEmptyChatMigrationCompleted(userDataPath))) {
          const { migrateLegacyEmptyWorkspaceChats } = await emptyChatMigrationModule.load();
          await migrateLegacyEmptyWorkspaceChats();
        }
      } catch (error) {
        // Do not admit new writers after an uncertain initial snapshot write:
        // otherwise a restart could mistake their new chats for legacy data.
        if (error instanceof EmptyChatMigrationSnapshotError) throw error;
        logger.warn(
          "chat",
          "Empty-chat migration is incomplete; it will resume on the next launch.",
          error,
        );
      }
      try {
        await reconcileChatScopedStores(chatStore, [
          piRuntimeEffectStore,
          piCompactionSessionStore,
        ]);
      } catch (error) {
        logger.warn(
          "chat",
          "Chat-scoped store reconciliation is incomplete; it will resume on the next launch.",
          error,
        );
      }
      if (await hasPendingWorktreeDeletionJournals(userDataPath, startupWorkspaces)) {
        const {
          gitDeleteManagedWorktree,
          gitFinalizeManagedWorktreeDeletion,
          gitFinalizeOrphanedManagedWorktreeDeletionJournals,
          gitManagedWorktreeDeletionPending,
          reconcilePendingManagedWorktreeDeletions,
        } = await gitWorktreeRecoveryModule.load();
        await reconcilePendingManagedWorktreeDeletions({
          listWorkspaces: () => configStore.listWorkspaces(),
          deletionPending: (workspace) => {
            const managed = workspace.managedWorktree;
            if (!managed?.worktreeGitDir || !managed.ownershipToken) return Promise.resolve(false);
            return gitManagedWorktreeDeletionPending(
              managed.worktreePath,
              managed.worktreeGitDir,
              managed.ownershipToken,
            );
          },
          blockWorkspace: async (workspaceId) => {
            const { scheduleService } = await scheduleModule.load();
            await scheduleService.cancelWorkspace(workspaceId);
            if (!processRecoveryReady)
              throw new Error("Background process recovery did not finish.");
            await backgroundJobs.stopWorkspace(workspaceId, "access-changed");
          },
          deleteWorktree: async (workspace) => {
            const managed = workspace.managedWorktree!;
            await gitDeleteManagedWorktree(
              managed.repositoryPath,
              managed.worktreePath,
              managed.branch,
              managed.createdFromHead,
              undefined,
              managed.worktreeGitDir,
              managed.ownershipToken,
              managed.worktreeDevice,
              managed.worktreeInode,
            );
          },
          removeWorkspaceRecord: (workspaceId) =>
            designCanvasLoader.track(async () => {
              await configStore.removeWorkspace(workspaceId);
              // Artifacts first, so a design-canvas load failure never leaves them behind.
              const { removeWorkspaceArtifacts } = await workspaceArtifactsModule.load();
              await removeWorkspaceArtifacts(workspaceId);
              await designCanvasLoader.run(({ removeDesignCanvasWorkspace }) =>
                removeDesignCanvasWorkspace(workspaceId),
              );
            }),
          finalizeDeletion: async (workspace) => {
            const managed = workspace.managedWorktree!;
            await gitFinalizeManagedWorktreeDeletion(
              managed.worktreePath,
              managed.worktreeGitDir!,
              managed.ownershipToken!,
            );
          },
          finalizeOrphanedDeletions: async (referencedOwnershipTokens) => {
            await gitFinalizeOrphanedManagedWorktreeDeletionJournals(
              await ensureUserDataDir("worktrees"),
              referencedOwnershipTokens,
              (error) => {
                logger.error(
                  "git",
                  "Could not finalize an orphaned managed worktree deletion journal; it was preserved.",
                  error,
                );
              },
            );
          },
          onError: (_workspaceId, error) => {
            logger.error(
              "git",
              "Could not reconcile an interrupted managed worktree deletion; its scheduled work remains blocked.",
              error,
            );
          },
        });
      }
      const settings = await configStore.getSettings();
      const [
        { reconcilePendingProviderCredentialRotation },
        { reconcilePendingMcpCredentialCleanup, cleanupRetiredMcpServerCredentials },
      ] = await Promise.all([
        providerCredentialRotationModule.load(),
        mcpCredentialCleanupModule.load(),
      ]);
      // Provider rotation and the MCP steps use separate queues and disjoint
      // credential ids, so they run together; the two MCP steps stay in order.
      await Promise.all([
        (async () => {
          try {
            await reconcilePendingProviderCredentialRotation();
          } catch (error) {
            logger.error(
              "providers",
              "Could not reconcile an interrupted provider credential rotation.",
              error,
            );
          }
        })(),
        (async () => {
          try {
            await reconcilePendingMcpCredentialCleanup();
          } catch (error) {
            logger.error(
              "mcp",
              "Could not reconcile an interrupted MCP credential cleanup.",
              error,
            );
          }
          try {
            await cleanupRetiredMcpServerCredentials();
          } catch (error) {
            logger.error("mcp", "Could not remove credentials of retired SSE MCP servers.", error);
          }
        })(),
      ]);
      let configuredMcpServers = await configStore.listMcpServers();
      if (configuredMcpServers.some(hasPlaintextMcpFields)) {
        // Env and header values still written in config.json move into the keychain.
        const { sealPlaintextMcpServerFields } = await mcpServerSaveModule.load();
        await sealPlaintextMcpServerFields().catch((error: unknown) =>
          logger.warn("mcp", "Could not move MCP env and header values into the keychain.", error),
        );
        configuredMcpServers = await configStore.listMcpServers();
      }
      // Connect enabled MCP servers in the background so the first turn finds
      // warm connections and cached inventories. Never blocks startup, and skips
      // loading the MCP runtime chunk completely when no MCP server is enabled.
      if (
        configuredMcpServers.some(
          (server) => server.enabled && !server.authProvider && mcpServerOffersTools(server),
        )
      ) {
        if (!shutdownHasBegun()) {
          // Checked again after the chunk loads: a quit that began meanwhile
          // has already closed MCP, so nothing may spawn a server after it.
          void mcpModule
            .load()
            .then(async ({ hydrateMcpCatalogFromCache, prewarmMcpServers }) => {
              if (shutdownHasBegun()) return;
              await hydrateMcpCatalogFromCache(configuredMcpServers);
              if (!shutdownHasBegun()) prewarmMcpServers();
            })
            .catch((error: unknown) =>
              logger.warn("mcp", "Could not prewarm MCP servers at startup.", error),
            );
        }
      }
      const appearance = normalizeAppearanceConfig(settings.appearance);
      nativeTheme.themeSource = appearance.mode;
      applyMainWindowAppearance(appearancePreview.effective(appearance));
      setupApplicationMenu(settings);
      initShortcutBindingsChanged(setupApplicationMenu);

      initShortcut(() => {
        if (isTerminalShutdown()) return;
        void deliverMainWindowNotification("app:command", {
          commandId: "composer.focus",
        }).catch((error: unknown) => {
          if (isTerminalShutdown()) return;
          logger.warn("shortcut", "Could not focus the composer from the global shortcut", error);
        });
      });
      initDictationShortcut(() => {
        if (isTerminalShutdown()) return;
        void dictationModule
          .load()
          .then(({ toggleDictation }) => {
            if (isTerminalShutdown()) return;
            return toggleDictation();
          })
          .catch((error: unknown) => {
            if (isTerminalShutdown()) return;
            logger.warn("dictation", "Could not toggle Dictation from the global shortcut", error);
          });
      });
      initQuickChatShortcut(() => {
        if (isTerminalShutdown()) return;
        void quickChatModule
          .load()
          .then(({ toggleQuickChat }) => {
            if (isTerminalShutdown()) return;
            return toggleQuickChat("hotkey");
          })
          .catch((error: unknown) => {
            if (isTerminalShutdown()) return;
            logger.warn(
              "quick-chat",
              "Could not toggle Quick Chat from the global shortcut",
              error,
            );
          });
      });
      initAssistantShortcut(() => {
        if (isTerminalShutdown()) return;
        void deliverMainWindowNotification("app:command", {
          commandId: "assistant.open",
        }).catch((error: unknown) => {
          if (isTerminalShutdown()) return;
          logger.warn("assistant", "Could not open Aiden from the global shortcut", error);
        });
      });
      try {
        await applyShortcutFromSettings();
      } catch (error) {
        logger.warn(
          "shortcut",
          "One or more saved global shortcuts could not be registered.",
          error,
        );
      }
      // Warm-ups deferred a few seconds after launch so they never compete with the
      // first window: Apple Foundation Models probe, hidden dictation pill, and
      // on-device voice model.
      setTimeout(() => {
        if (shutdownHasBegun()) return;
        refreshFoundationModelsStatus();
        if (isDictationShortcutActive()) {
          void dictationModule
            .load()
            .then(({ prepareDictationPill }) => {
              if (shutdownHasBegun()) return;
              return prepareDictationPill();
            })
            .catch(() => undefined);
        }
        void import("./services/local-voice-preload.js")
          .then(({ preloadLocalVoice }) => {
            if (shutdownHasBegun()) return;
            preloadLocalVoice();
          })
          .catch(() => undefined);
      }, 3_000).unref();
      resolveShortcutInitialization?.();
      resolveShortcutInitialization = null;

      // The active profile's portable config is user-editable, so pick
      // hand-edits up without a restart. Registered after whenReady because
      // powerMonitor is only usable once the app is ready.
      // Focus can fire repeatedly while switching windows; a throttle keeps
      // that to one re-read per interval plus one trailing pass.
      // Restore follows and checks before any local or
      // remote caller can start work and write this launch’s records.
      if (shutdownHasBegun()) return;
      const focusConfigRefresh = createThrottledTrigger(() => {
        if (isTerminalShutdown()) return;
        void portableConfigWatcher.refresh();
      }, 2_000);
      const onBrowserWindowFocusRefresh = () => {
        if (isTerminalShutdown()) return;
        focusConfigRefresh.trigger();
      };
      const onPowerResumeRefresh = () => {
        if (isTerminalShutdown()) return;
        void portableConfigWatcher.refresh();
      };
      app.on("browser-window-focus", onBrowserWindowFocusRefresh);
      powerMonitor.on("resume", onPowerResumeRefresh);
      const portableFsWatch = startPortableConfigFsWatch({
        filePath: path.join(aidenConfigDir(), PORTABLE_CONFIG_FILENAME),
        onChange: () => {
          if (isTerminalShutdown()) return;
          void portableConfigWatcher.refresh();
        },
        onError: (error) =>
          logger.warn("portable-config", "Could not watch portable config directory", error),
      });
      const stopWriteObserver = registerPortableWriteObserver(() => {
        void portableFsWatch.noteSelfWrite();
      });
      const disposeConfigWatchers = () => {
        app.removeListener("browser-window-focus", onBrowserWindowFocusRefresh);
        powerMonitor.removeListener("resume", onPowerResumeRefresh);
        stopWriteObserver();
        focusConfigRefresh.dispose();
        portableFsWatch.dispose();
      };
      disposePortableConfigWatchers = disposeConfigWatchers;
      // Not before-quit: a quit the person cancels fires that too.
      app.once("will-quit", disposeConfigWatchers);
      await startFollowThrough().catch((error: unknown) => {
        logger.warn(
          "follow-through",
          "Could not finish restoring checks and pull request follows.",
          error,
        );
      });
      // Goals live in follow-through's saved state; ones active at quit come back paused.
      if (!shutdownHasBegun()) {
        if (savedFollowThroughGoals().length > 0) {
          try {
            const { startGoalLoop } = await goalModule.load();
            startGoalLoop();
          } catch (error) {
            logger.warn("goal", "Could not restore keep-going goals.", error);
          }
        } else {
          installGoalTurnHooks({
            ...goalTurnHooks(),
            proposeGoal: async (chatId, objective) => {
              const { startGoalLoop } = await goalModule.load();
              startGoalLoop();
              return goalTurnHooks().proposeGoal(chatId, objective);
            },
          });
        }
      }
      // Started chats' endings that a quit kept from their lead are posted now, without waking it.
      if (!shutdownHasBegun()) {
        void import("./services/chat-orchestration/child-chats-main.js")
          .then(({ childChatCompletions }) => childChatCompletions.recoverOwed())
          .catch((error: unknown) =>
            logger.warn("chat-orchestration", "Could not post started chats' owed endings.", error),
          );
        if (loadedSubagents) {
          void loadedSubagents.backgroundSubagentNoticesMain
            .recoverUndelivered()
            .catch((error: unknown) =>
              logger.warn(
                "subagents",
                "Could not post undelivered background helper notices.",
                error,
              ),
            );
        }
      }
      // Back in front, awake or unlocked: followed pull requests may have
      // moved while nobody looked. These nudges are debounced and read a
      // follow at most every five minutes, so repeated focus costs nothing extra.
      const nudgeFollows = () => {
        if (isTerminalShutdown()) return;
        void pullRequestFollows.nudgeAll("ambient");
      };
      app.on("browser-window-focus", nudgeFollows);
      powerMonitor.on("resume", nudgeFollows);
      powerMonitor.on("unlock-screen", nudgeFollows);
      // A check-back due while the computer slept fires now (or leaves a
      // "Missed" card when it is over 2 hours late); the timer re-arms.
      const rearmCheckBacks = () => {
        if (isTerminalShutdown()) return;
        checkBacks.rearm();
      };
      powerMonitor.on("resume", rearmCheckBacks);
      powerMonitor.on("unlock-screen", rearmCheckBacks);
      try {
        if (
          !shutdownHasBegun() &&
          (await shouldRestoreAidenRemoteAtStartup(runtimeProfile.userDataPath))
        ) {
          await loadRemoteCompanionHandlerGroups(lazyHandlerGroups, {
            devicesEnabled: devicesEnabled(),
          });
          const { initializeAidenRemoteService } = await aidenRemoteModule.load();
          if (!shutdownHasBegun()) await initializeAidenRemoteService();
        }
      } catch (error) {
        logger.error(
          "aiden-remote",
          "Remote Access could not restore its saved listener state; the desktop app will remain available for repair.",
          error,
        );
      }

      openProcessStartupIpcAdmission();
      startupIpcAdmitted = true;
      void Promise.allSettled([
        shutdownHasBegun() ? Promise.resolve() : restoreDockIconPreference(appearance.dockIcon),
        // Phones and other clients that cannot draw a visual get its snapshot.
        shutdownHasBegun()
          ? Promise.resolve()
          : visualSnapshotMainModule.load().then(({ createMainVisualSnapshotQueue }) => {
              if (shutdownHasBegun()) return;
              installVisualSnapshotQueue(
                createMainVisualSnapshotQueue({
                  htmlFor: (chatId, mediaId) => generativeUiArtifactStore.htmlFor(chatId, mediaId),
                  addVisualSnapshots: (chatId, messageId, snapshots) =>
                    chatStore.addVisualSnapshots(chatId, messageId, snapshots),
                }),
              );
            }),
        // Bot bubbles: the saved heads come back on the same side and height.
        hostPlatformCapabilities().bots && !shutdownHasBegun()
          ? botBubblesModule.load().then(({ startBotBubbles }) => {
              if (shutdownHasBegun()) return;
              startBotBubbles({
                current: () => (mainWindow && !mainWindow.isDestroyed() ? mainWindow : null),
                reveal: async () => {
                  if (isTerminalShutdown()) return null;
                  await createMainWindow();
                  if (isTerminalShutdown() || !(await waitForRendererReady())) return null;
                  const window = mainWindow;
                  if (isTerminalShutdown() || !window || window.isDestroyed()) return null;
                  showAndFocus(window);
                  return window;
                },
                openExternal: openExternalUrl,
              });
            })
          : Promise.resolve(),
        // Watches runs, jobs and checks to keep the computer awake while Aiden works.
        shutdownHasBegun()
          ? Promise.resolve()
          : keepAwakeModule.load().then(async ({ startKeepAwake, stopKeepAwake }) => {
              if (shutdownHasBegun()) {
                stopKeepAwake();
                return;
              }
              await startKeepAwake().catch((error: unknown) => {
                logger.warn(
                  "keep-awake",
                  "Could not start keeping the computer awake while Aiden works.",
                  error,
                );
              });
              if (shutdownHasBegun()) {
                stopKeepAwake();
              }
            }),
      ]);
      void pruneExpiredDiagnosticJournal().catch(() => undefined);
      void analyticsService().start();
      writeDiagnosticEvent({
        level: "info",
        area: "app",
        event: "startup-reconciled",
        outcome: "completed",
      });
      await initialMainWindow;
      if (shutdownHasBegun()) return;
      void deepLinkCoordinator.markReadyAndFlush();
      void startDeferredHandlerBackgroundServices().catch((error: unknown) => {
        logger.warn(
          "handlers",
          "Could not initialize deferred handler background services.",
          error,
        );
      });
      if (packagedSubagentSoak) {
        await runPackagedSubagentSoak(packagedSubagentSoak);
        return;
      }
      try {
        const [{ scheduleService }, { startScheduledTaskTriggers }, { createScheduleResumeWake }] =
          await Promise.all([
            scheduleModule.load(),
            scheduledTaskTriggersModule.load(),
            import("./services/schedule-resume-wake.js"),
          ]);
        if (shutdownHasBegun()) return;
        // Pause timer arming across OS sleep, hold catch-up while the screen is
        // locked, and wait for connectivity before reconciling due tasks on wake or unlock.
        scheduleService.setCatchUpDeferPolicy(
          () => powerMonitor.getSystemIdleState(1) === "locked",
        );
        const resumeWake = createScheduleResumeWake({
          isOnline: () => net.isOnline(),
          onReady: () => {
            if (!shutdownHasBegun()) scheduleService.resume();
          },
        });
        const onSuspend = () => {
          if (shutdownHasBegun()) return;
          resumeWake.suspend();
          scheduleService.suspend();
        };
        const onResumeOrUnlock = () => {
          if (!shutdownHasBegun()) resumeWake.resume();
        };
        powerMonitor.on("suspend", onSuspend);
        powerMonitor.on("resume", onResumeOrUnlock);
        powerMonitor.on("unlock-screen", onResumeOrUnlock);
        disposeScheduleResumeWake = () => {
          resumeWake.dispose();
          powerMonitor.removeListener("suspend", onSuspend);
          powerMonitor.removeListener("resume", onResumeOrUnlock);
          powerMonitor.removeListener("unlock-screen", onResumeOrUnlock);
        };
        if (!shutdownHasBegun()) await scheduleService.start();
        // Chat tasks that run when something happens; never hold keep-awake.
        if (!shutdownHasBegun()) {
          await startScheduledTaskTriggers();
        }
      } catch (error) {
        logger.error(
          "scheduled-tasks",
          "Scheduled tasks could not restore their saved state; the desktop app will remain available for repair.",
          error,
        );
      }
      if (shutdownHasBegun()) return;
      if (!shutdownHasBegun()) appUpdateService.start();
    })
    .catch((error: unknown) => {
      logger.error("main", "Failed to start Aiden Agent", error);
      // A startup window whose renderer was never admitted holds no user
      // state, and its held invokes could never answer a close handshake.
      if (!startupIpcAdmitted && mainWindow && !mainWindow.isDestroyed()) mainWindow.destroy();
      void shutdownAndQuit().then(() => {
        // Destroying the last window may already have started the shutdown
        // from before-quit; this joins it. It returns without quitting when
        // Computer Use state cannot be saved. Startup already failed and no
        // window is left, so exit rather than idle with nothing to show.
        if (!shutdownStarted && (!mainWindow || mainWindow.isDestroyed())) app.exit(1);
      });
    });
}
