import {
  app,
  BrowserWindow,
  WebContentsView,
  session,
  shell,
  dialog,
  nativeImage,
  type Session,
} from "electron";
import { BrowserPrivateSession } from "./private-session.js";
import { showItemInFolderWithFallback } from "../reveal-in-folder.js";
import { BrowserBackgroundThrottling } from "./background-throttling.js";
import {
  BROWSER_IDLE_PROBE_WORLD_ID,
  BROWSER_IDLE_UNSENT_PROBE_TIMEOUT_MS,
  BROWSER_IDLE_UNSENT_TEXT_EXPRESSION,
  BrowserIdleLifecycle,
  evaluateIdleTabEligibility,
  type IdleTabEligibility,
} from "./idle-lifecycle.js";
import { PIP_FRAME_INTERVAL_MS, PIP_SCREENCAST, PipFeed, PipSchedulingLease } from "./pip-feed.js";
import { randomUUID } from "node:crypto";
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { readFileSync } from "node:fs";
import {
  buildBrowserAnnotationPreviewApplyExpression,
  buildBrowserAnnotationPreviewResetExpression,
} from "./annotation-preview.js";
import type { RendererDocumentOwner } from "../renderer-document-owner.js";
import type {
  BrowserAnnotation,
  BrowserAgentAccessOverride,
  BrowserBounds,
  BrowserCommand,
  BrowserCommandResult,
  BrowserDefaults,
  BrowserDiagnostic,
  BrowserElement,
  BrowserEvent,
  BrowserGrabEndReason,
  BrowserGrabSource,
  BrowserImage,
  BrowserProfile,
  BrowserServer,
  BrowserRecording,
  BrowserSnapshot,
  BrowserStylePreview,
  BrowserState,
  BrowserTab,
  BrowserLinkOpening,
  BrowserHoldReason,
} from "../../../renderer/shared/browser.js";
import {
  BUILT_IN_BROWSER_PROFILES,
  DEFAULT_BROWSER_SETTINGS,
  resolveBrowserAgentAccess,
  chatBrowserState,
  isBrowserLinkOpening,
} from "../../../renderer/shared/browser.js";
import {
  browserAbort,
  browserBoundedNumber,
  browserDeadline,
  browserPartition,
  browserResult,
  browserUrl,
  browserDisplayUrl,
  browserRedactPreviewUrls,
  browserPageCaptureBounds,
  browserCropBounds,
  browserCaptureCssViewport,
  BrowserFillMeasurements,
  applyBrowserGuestIdentityHeaders,
  browserGuestUserAgent,
  browserLocalServers,
  mergeBrowserServers,
  BrowserActionQueue,
  BROWSER_MAX_TABS,
  sameBrowserPage,
} from "./core.js";
import {
  advanceBrowserPresentationIntent,
  BROWSER_POPUP_WINDOW_TITLE,
  canAdmitRestoreSelection,
  keepBrowserPopupWindowTitle,
  findReusableBrowserTab,
  planBrowserTabActivation,
  pruneRememberedBrowserTab,
  resolveBrowserPopupPresentation,
  resolveBrowserShowChatId,
  type BrowserPresentationIntent,
  type BrowserTabActivationPlan,
} from "./chat-presentation.js";
import {
  browserProfileName,
  parseBrowserPreferences,
  validBrowserDefaults,
  validBrowserViewport,
} from "./preferences.js";
import { playwrightInjectedSource } from "./playwright-source.generated.js";
import { browserGrabRuntimeSource } from "./grab-runtime.generated.js";
import {
  BROWSER_GRAB_CALL_TIMEOUT_MS,
  BROWSER_GRAB_IDLE_TIMEOUT_MS,
  BROWSER_GRAB_WORLD_ID,
  BrowserGrabBudget,
  browserGrabInspectorScript,
  browserGrabRuntimeScript,
  browserGrabStartScript,
} from "./grab-world.js";
import { sanitizeRawGrabPayload } from "./grab-sanitize.js";
import {
  computeGrabCropPlan,
  finalizeGrabThumbnail,
  captureMaskedGrabThumbnail,
} from "./grab-thumbnail.js";
import {
  resolveGrabAccent,
  type GrabbedElementAccent,
  type GrabbedElementBoundingBox,
  type GrabbedElementThumbnail,
} from "../../../renderer/shared/browser-element-grab.js";
import { browserImportSources, importBrowserCookies } from "./import.js";
import {
  browserFileService,
  browserPreviewRequestHeaders,
  type BrowserFileReservation,
  type PreparedBrowserFile,
} from "./files.js";
import type { BrowserApprovalTarget } from "./approval.js";
import {
  botBrowserPartition,
  botBrowserProfileId,
  botIdOfBrowserProfile,
  isBotBrowserProfileId,
} from "./bot-profile.js";
import {
  botIdForBrowserWorkspace,
  browserWorkspacesOfBot,
  forgetBotBrowserWorkspace,
} from "./bot-workspaces.js";
import {
  assertBoundarySelector,
  boundaryRefusalOf,
  BROWSER_BOUNDARY_ACTION_REFUSED,
  BROWSER_BOUNDARY_NAME_SOURCE,
  BROWSER_COVERED_OR_MOVED_TARGET,
  BROWSER_COVERED_TARGET,
  BROWSER_HELD_TAB_REFUSED,
  BROWSER_IMAGE_MASKED_NOTE,
  BROWSER_RECALL_FIELD_FUNCTION,
  BROWSER_SENSITIVE_FIELD_SOURCE,
  BROWSER_SENSITIVE_TYPING_REFUSED,
  browserBoundaryLocatorExpression,
  browserBoundarySelectorsExpression,
  browserKeyInsertsText,
  browserTypingGuardSource,
  maskBrowserSnapshotImage,
  scrubBrowserSnapshot,
  type BoundaryViewport,
} from "./credential-boundary.js";
import {
  scanSensitiveFieldReach,
  scanSensitiveFields,
  sensitiveFieldBoxes,
  SensitiveFieldMemory,
  type CssRect,
  type SensitiveFieldReach,
} from "./credential-fields.js";
import { configureBrowserPermissionHandlers } from "./permission-policy.js";
import { loadBrowserUrl } from "./navigation-load.js";
import { configStore } from "../config-store.js";
import {
  browserRecordingBytesMatch,
  browserRecordingsFolder,
  findBrowserRecording,
} from "./recordings.js";
import { browserRecordingExtension } from "../../../renderer/shared/browser-recording.js";
import { reportAnalyticsEvent } from "../analytics/analytics-report.js";
import { writeFileAtomic } from "../durable-fs.js";
import { projectDiagnosticError } from "../diagnostics-contract.js";
import { writeDiagnosticEvent } from "../diagnostic-journal.js";

type CommandContext = {
  presentationChatId?: string;
  owner?: RendererDocumentOwner;
  signal?: AbortSignal;
  source: "user" | "agent";
  supportsImages?: boolean;
  preparedFile?: PreparedBrowserFile;
  beforeEffect?: () => void;
  /**
   * A Bot's own browser port (main only): no page scripts, recording or local
   * files, masked snapshots and no typing into secret fields.
   */
  credentialBoundary?: true;
};
export type BrowserCommandContext = CommandContext;
/** What `probeAgentTarget` reads about the element an agent action targets. */
export interface BrowserFieldProbe {
  tag?: string;
  type?: string;
  autocomplete?: string;
  role?: string;
  accessibleName?: string;
  formActionHost?: string;
}
export interface BrowserProbeTarget {
  ref?: string;
  selector?: string;
  locator?: string;
  x?: number;
  y?: number;
  /** The element that has focus (typing without a target, key presses). */
  focused?: boolean;
  /** A click: read the control around the pressed element. */
  click?: boolean;
}
/** The person is using a Bot's tab: the Bot can't read or drive it until it is released. */
export interface BrowserHold {
  holdId: string;
  reason: BrowserHoldReason;
}
/** How often a held tab's fields are read while the person uses it, at the least (milliseconds). */
const HELD_FIELD_SCAN_MS = 500;
/** Actions a Bot's browser port never runs. */
const BOUNDARY_REFUSED_ACTIONS: ReadonlySet<string> = new Set([
  "evaluate",
  "record_start",
  "record_stop",
  "open_file",
  "annotate",
  "grab",
  "annotation_preview",
  "annotation_reset",
  "annotation_submit",
  "screenshot",
  "devtools",
]);
interface WorkspaceBrowser {
  state: BrowserState;
  owner?: RendererDocumentOwner;
  removeOwner?: () => void;
  /** Latest foreground chat presentation intent reported by the owning renderer. */
  presentationIntent?: BrowserPresentationIntent;
}
interface RecordingSession {
  id: string;
  started: number;
  recorder: BrowserWindow;
  release: () => void;
  stopTimer: ReturnType<typeof setTimeout>;
  pending: Promise<unknown>;
  failed?: string;
  busy?: boolean;
}
interface LiveTab {
  state: BrowserTab;
  view: WebContentsView;
  queue: BrowserActionQueue;
  backgroundThrottling: BrowserBackgroundThrottling;
  diagnostics: BrowserDiagnostic[];
  network: Array<Record<string, unknown>>;
  networkEnabled: boolean;
  timeline: Array<Record<string, unknown>>;
  contextId?: number;
  refs: Map<string, string>;
  referenceGeneration: number;
  attached?: BrowserWindow;
  floatingViewport?: BrowserTab["viewport"];
  pip?: BrowserWindow;
  /** Only while the screencast is unavailable (DevTools is open). */
  pipTimer?: ReturnType<typeof setInterval>;
  pipFeed?: PipFeed;
  /** The throttling lease and window hosting that keep the page rendering while the preview is visible. */
  pipLease?: () => void;
  recording?: RecordingSession;
  /**
   * A recording the five-minute limit stopped. The next stop returns it (or its
   * error) instead of refusing, so the caller still gets the video it asked for.
   */
  autoStopped?: Promise<BrowserRecording>;
  pendingRecorder?: BrowserWindow;
  visible: boolean;
  /** Chat whose renderer surface is currently presenting this visible guest. */
  presentedByChatId?: string;
  /** Actions and captures running on this tab; while any is, a hidden tab stays in its window. */
  activeHosts: number;
  bounds?: BrowserBounds;
  closing: boolean;
  expectedInputs: Array<{
    type: string;
    key?: string;
    button?: string;
    modifiers?: number;
    expires: number;
  }>;
  picking?: boolean;
  /** `pageUrl` is the page's URL when the grab started; payloads are judged against it. */
  grab?: {
    token: symbol;
    accent: GrabbedElementAccent;
    source: BrowserGrabSource;
    pageUrl: string;
    /** Aborted when the session ends, releasing any call still waiting on the page. */
    ended: AbortController;
    budget: BrowserGrabBudget;
  };
  crashTimes: number[];
  crashTimer?: ReturnType<typeof setTimeout>;
  pendingNavigationUrl?: string;
  pendingNavigationRequest?: { id: number; sequence: number };
  navigationSequence: number;
  navigationCommand?: { url: string; epoch: number; sequence?: number };
  committedNavigation: number;
  lastCursor?: { x: number; y: number };
  previewNavigation?: BrowserFileReservation;
  initialLoad?: Promise<void>;
  hold?: BrowserHold;
  /** Fields this tab has shown as sensitive, so a "show password" toggle can't uncover one. */
  sensitiveFields: SensitiveFieldMemory;
  fillMeasurements: BrowserFillMeasurements;
  /** Reads the fields of a held tab while the person uses it (`watchHeldFields`). */
  heldFieldWatch?: {
    timer?: ReturnType<typeof setTimeout>;
    revision: number;
    observedDocument?: string;
    read(): void;
    invalidate(): void;
  };
  /** A released document was never inspected. Later plaintext reads cannot recover its history. */
  heldFieldObservationLost?: true;
  /** Epoch timestamp (ms) of the last user or agent activity on this tab. */
  lastActiveAt: number;
  /** Whether Chromium's page lifecycle is currently frozen via CDP. */
  frozen: boolean;
  /** In-flight CDP freeze transition, awaited by `thawTab` so commands never race ahead of it. */
  freezePromise?: Promise<void>;
  /** In-flight CDP thaw transition, shared by concurrent callers until Chromium is active. */
  thawPromise?: Promise<void>;
  /** WebContents IDs of open child popups spawned by this tab via `did-create-window`. */
  openPopups: Set<number>;
}
interface SleepingTab {
  state: BrowserTab;
  queue: BrowserActionQueue;
  bounds?: BrowserBounds;
  floatingViewport?: BrowserTab["viewport"];
  navigationSequence: number;
  committedNavigation: number;
  referenceGeneration: number;
  heldFieldObservationLost?: true;
  lastActiveAt: number;
}

const ACTIONS_AGENT = new Set([
  "create",
  "open_file",
  "select",
  "navigate",
  "viewport",
  "appearance",
  "snapshot",
  "click",
  "type",
  "press",
  "scroll",
  "evaluate",
  "wait",
  "record_start",
  "record_stop",
]);
const MAX_CAPTURE_BYTES = 32 * 1024 * 1024;
const HELD_FIELDS_UNOBSERVED =
  "This tab's password protection was not ready when it was released. Ask the person to close it and open the page in a new tab.";
const RECORDING_MAX_BYTES = 128 * 1024 * 1024;
const PLAYWRIGHT_OPTIONS = {
  isUnderTest: false,
  sdkLanguage: "javascript",
  testIdAttributeName: "data-testid",
  stableRafCount: 1,
  browserName: "chromium",
  shouldPrependErrorPrefix: false,
  isUtilityWorld: true,
  customEngines: [],
};

function clone<T>(value: T): T {
  return structuredClone(value);
}
function redactBrowserData<T>(value: T): T {
  const imagePaths = new Set([
    "image.data",
    "snapshot.image.data",
    "annotation.image.data",
    "capture.thumbnail.data",
  ]);
  const visit = (item: unknown, at: string): unknown => {
    if (typeof item === "string")
      return imagePaths.has(at) ? item : browserFileService.redactText(item);
    if (Array.isArray(item)) return item.map((entry, index) => visit(entry, `${at}.${index}`));
    if (item && typeof item === "object") {
      const keys = new Set<string>();
      return Object.fromEntries(
        Object.entries(item).map(([key, entry]) => {
          const base = browserFileService.redactText(key);
          let safeKey = base;
          for (let suffix = 2; keys.has(safeKey); suffix += 1) safeKey = `${base} (${suffix})`;
          keys.add(safeKey);
          return [safeKey, visit(entry, at ? `${at}.${key}` : key)];
        }),
      );
    }
    return item;
  };
  return visit(value, "") as T;
}
function text(value: unknown, label: string, max = 64_000): string {
  if (typeof value !== "string" || value.length > max) throw new Error(`Invalid ${label}.`);
  return value;
}
function boundedBounds(value: BrowserBounds): BrowserBounds {
  return {
    x: Math.round(browserBoundedNumber(value.x, -20_000, 20_000, "X")),
    y: Math.round(browserBoundedNumber(value.y, -20_000, 20_000, "Y")),
    width: Math.round(browserBoundedNumber(value.width, 1, 8_192, "Width")),
    height: Math.round(browserBoundedNumber(value.height, 1, 8_192, "Height")),
  };
}

/** Main owns every guest. Untrusted websites never receive Aiden's preload or IPC. */
export class BrowserService {
  private readonly workspaces = new Map<string, WorkspaceBrowser>();
  private readonly tabs = new Map<string, LiveTab>();
  private readonly sleepingTabs = new Map<string, SleepingTab>();
  private readonly idleLifecycle: BrowserIdleLifecycle;
  private readonly popupOwners = new Map<
    number,
    { workspaceId: string; ownerDocumentId: string }
  >();
  private readonly sessions = new Map<string, Session>();
  private readonly terminalTails = new Map<string, string>();
  /** What each workspace's terminal printed, newest first; merged after its design-mode apps (D12). */
  private readonly terminalServers = new Map<string, BrowserServer[]>();
  /** Each workspace's running design-mode apps, from `DesignAppServers` in main. */
  private readonly designServers = new Map<string, BrowserServer[]>();
  private readonly agentFileAcquisitions = new Map<string, Set<AbortController>>();
  private profiles: BrowserProfile[] = clone(BUILT_IN_BROWSER_PROFILES);
  private readonly deletingProfiles = new Set<string>();
  private defaults: BrowserDefaults = clone(DEFAULT_BROWSER_SETTINGS);
  private readonly workspaceAccess = new Map<string, BrowserAgentAccessOverride>();
  private loaded = false;
  private readonly privateSession = new BrowserPrivateSession(() =>
    this.browserSession("incognito"),
  );
  private persistence: Promise<unknown> = Promise.resolve();

  constructor() {
    this.idleLifecycle = new BrowserIdleLifecycle({
      listTabs: () =>
        [...this.tabs.values()].map((tab) => {
          const eligibility = this.idleEligibility(tab);
          return {
            id: tab.state.id,
            lastActiveAt: tab.lastActiveAt,
            frozen: tab.frozen,
            canFreeze: eligibility.canFreeze,
            canUnload: eligibility.canUnload,
          };
        }),
      canFreeze: (tabId) => {
        const tab = this.tabs.get(tabId);
        return tab ? this.idleEligibility(tab).canFreeze : false;
      },
      canUnload: (tabId) => {
        const tab = this.tabs.get(tabId);
        return tab ? this.idleEligibility(tab).canUnload : false;
      },
      hasUnsentText: async (tabId) => {
        const tab = this.tabs.get(tabId);
        return tab ? this.hasUnsentText(tab) : false;
      },
      freezeTab: async (tabId) => {
        const tab = this.tabs.get(tabId);
        if (tab) await this.freezeTab(tab);
      },
      unloadTab: async (tabId) => {
        const tab = this.tabs.get(tabId);
        if (tab) this.unloadTab(tab);
      },
    });
    this.idleLifecycle.start();
  }

  private storagePath(): string {
    return path.join(app.getPath("userData"), "browser", "state.json");
  }
  private load(): void {
    if (this.loaded) return;
    this.loaded = true;
    let saved: unknown;
    try {
      saved = JSON.parse(readFileSync(this.storagePath(), "utf8"));
    } catch {
      /* A corrupt or absent browser preference file does not block browsing. */
      return;
    }
    const preferences = parseBrowserPreferences(saved);
    this.profiles.push(...preferences.profiles);
    this.defaults = preferences.defaults;
    for (const [id, access] of preferences.workspaceAccess) this.workspaceAccess.set(id, access);
  }
  private save(): void {
    const target = this.storagePath();
    const json = JSON.stringify({
      profiles: this.profiles.filter((p) => p.id.startsWith("profile-")),
      defaults: this.defaults,
      workspaceAccess: Object.fromEntries(this.workspaceAccess),
    });
    this.persistence = this.persistence
      .catch(() => {})
      .then(async () => {
        await writeFileAtomic(target, json, { mode: 0o600, mkdirMode: 0o700 });
      })
      .catch((error: unknown) => {
        // Preferences stay in memory and the next change retries the save,
        // but the failure is recorded instead of vanishing.
        const projected = projectDiagnosticError(error);
        writeDiagnosticEvent({
          level: "warn",
          area: "persistence",
          event: "store-write-failed",
          outcome: "degraded",
          code: projected.code,
          fields: { store: "browser-preferences", errorType: projected.errorType },
        });
      });
  }
  private workspace(id: string): WorkspaceBrowser {
    this.load();
    text(id, "workspace ID", 200);
    if (!id) throw new Error("A workspace is required for the browser.");
    let workspace = this.workspaces.get(id);
    if (!workspace) {
      workspace = {
        state: {
          workspaceId: id,
          revision: 0,
          tabs: [],
          activeTabId: null,
          profiles: this.profiles,
          defaults: this.defaults,
          agentAccessOverride: this.workspaceAccess.get(id) ?? "inherit",
          agentAccessAllowed: resolveBrowserAgentAccess(
            this.defaults.agentAccess,
            this.workspaceAccess.get(id) ?? "inherit",
          ),
          history: [],
          servers: mergeBrowserServers(
            this.designServers.get(id) ?? [],
            this.terminalServers.get(id) ?? [],
          ),
        },
      };
      this.workspaces.set(id, workspace);
    }
    return workspace;
  }
  attachOwner(workspaceId: string, owner: RendererDocumentOwner): void {
    const workspace = this.workspace(workspaceId);
    if (owner.isDestroyed())
      throw new Error("The browser's application document is no longer active.");
    if (workspace.owner?.documentId === owner.documentId && workspace.owner.id === owner.id) return;
    if (workspace.owner && !workspace.owner.isDestroyed())
      throw new Error("This workspace browser belongs to another application window.");
    workspace.removeOwner?.();
    workspace.owner = owner;
    workspace.presentationIntent = undefined;
    workspace.removeOwner = owner.onInvalidated(() => this.closeForWebContents(owner.id));
  }
  /** Whether a live application document shows this workspace's browser. */
  hasOwner(workspaceId: string): boolean {
    const owner = this.workspaces.get(workspaceId)?.owner;
    return Boolean(owner && !owner.isDestroyed());
  }
  /**
   * Move a Bot's browser to the application document now showing that Bot,
   * keeping its tabs. Each tab is hidden until the new document presents it.
   */
  transferOwner(workspaceId: string, owner: RendererDocumentOwner): void {
    if (!botIdForBrowserWorkspace(workspaceId))
      throw new Error("Only a Bot's browser can move between windows.");
    const workspace = this.workspace(workspaceId);
    if (owner.isDestroyed())
      throw new Error("The browser's application document is no longer active.");
    if (workspace.owner?.documentId === owner.documentId && workspace.owner.id === owner.id) return;
    workspace.removeOwner?.();
    workspace.removeOwner = undefined;
    workspace.owner = undefined;
    const tabs = [...this.tabs.values()].filter(
      (tab) => tab.state.workspaceId === workspaceId && !tab.closing,
    );
    for (const tab of tabs) this.detach(tab);
    this.attachOwner(workspaceId, owner);
    for (const tab of tabs) this.hide(tab);
    this.emit(workspaceId);
  }
  /**
   * Hold a Bot's tab for the person (a sign-in or hand-off card, or a
   * takeover). Whatever the Bot had queued or approved on it stops.
   */
  hold(workspaceId: string, tabId: string, hold: BrowserHold, show = false): void {
    if (!botIdForBrowserWorkspace(workspaceId))
      throw new Error("Only a Bot's tab can be held for the person.");
    if (
      !hold ||
      typeof hold.holdId !== "string" ||
      !hold.holdId ||
      !["sign_in", "handoff", "takeover"].includes(hold.reason)
    )
      throw new Error("Invalid browser hold.");
    const { tab } = this.ensureLiveTab(workspaceId, tabId);
    tab.lastActiveAt = Date.now();
    void this.thawTab(tab).catch(() => {});
    tab.hold = { holdId: hold.holdId, reason: hold.reason };
    tab.state.heldForPerson = { reason: hold.reason };
    tab.queue.interrupt();
    this.watchHeldFields(tab);
    if (show) this.activateTab(tab);
    this.emit(workspaceId);
    if (show && !tab.state.floating) this.emit(workspaceId, { type: "show", workspaceId, tabId });
  }
  /** Release a hold. Anything the Bot had approved before it is stale. Unknown holds are ignored. */
  release(workspaceId: string, holdId: string): void {
    for (const tab of this.tabs.values()) {
      if (tab.state.workspaceId !== workspaceId || tab.hold?.holdId !== holdId) continue;
      // Once the person has shown a field, a later scan cannot establish what
      // it used to be. Keep this tab closed to Bot reads instead of guessing.
      if (
        tab.pendingNavigationUrl !== undefined ||
        tab.view.webContents.isLoading() ||
        tab.heldFieldWatch?.observedDocument !== this.heldFieldDocument(tab)
      )
        tab.heldFieldObservationLost = true;
      tab.hold = undefined;
      delete tab.state.heldForPerson;
      tab.lastActiveAt = Date.now();
      this.unwatchHeldFields(tab);
      tab.queue.interrupt();
      this.emit(workspaceId);
    }
  }
  /**
   * Delete a Bot's browser data: close its tabs (in its managed workspace and
   * anywhere else its profile is open), then clear the partition's storage,
   * cache and HTTP auth. Idempotent, and works after a restart with no tabs.
   */
  async clearBotProfile(botId: string, managedWorkspaceId: string): Promise<void> {
    const profileId = botBrowserProfileId(botId);
    this.deletingProfiles.add(profileId);
    try {
      for (const workspaceId of new Set([managedWorkspaceId, ...browserWorkspacesOfBot(botId)]))
        if (this.workspaces.has(workspaceId)) this.closeForWorkspace(workspaceId);
      for (const tab of [...this.tabs.values()])
        if (tab.state.profileId === profileId) this.close(tab);
      for (const sleeping of [...this.sleepingTabs.values()])
        if (sleeping.state.profileId === profileId) this.closeSleepingTab(sleeping);
      const partition = botBrowserPartition(botId);
      const botSession = this.sessions.get(partition) ?? session.fromPartition(partition);
      await botSession.clearStorageData();
      await botSession.clearCache();
      await botSession.clearAuthCache();
      await botSession.cookies.flushStore();
      forgetBotBrowserWorkspace(botId);
    } finally {
      this.deletingProfiles.delete(profileId);
    }
  }
  /**
   * Settings → Storage → Clear cache: empty cached pages, compiled scripts and
   * GPU shaders in every saved browser profile and the given Bots' profiles.
   * Cookies, sign-ins and site data stay, and open tabs keep working.
   */
  async clearCaches(botIds: readonly string[]): Promise<void> {
    this.load();
    const partitions = new Set<string>();
    for (const profile of this.profiles)
      if (profile.kind !== "incognito") partitions.add(browserPartition(profile.id, false));
    for (const botId of botIds) partitions.add(botBrowserPartition(botId));
    for (const partition of partitions) {
      const target = this.sessions.get(partition) ?? session.fromPartition(partition);
      await target.clearCache();
      await target.clearCodeCaches({});
      await target.clearStorageData({ storages: ["shadercache"] });
    }
  }
  /** Close a Bot's tabs and forget its workspace, keeping its sign-ins (the Bot runtime let go of it). */
  closeBotTabs(botId: string): void {
    const profileId = botBrowserProfileId(botId);
    for (const workspaceId of browserWorkspacesOfBot(botId))
      if (this.workspaces.has(workspaceId)) this.closeForWorkspace(workspaceId);
    for (const tab of [...this.tabs.values()])
      if (tab.state.profileId === profileId) this.close(tab);
    for (const sleeping of [...this.sleepingTabs.values()])
      if (sleeping.state.profileId === profileId) this.closeSleepingTab(sleeping);
  }
  /** Whether Browser settings let agents use the browser (the global default; a Bot's browser follows it). */
  agentAccessDefaultAllowed(): boolean {
    this.load();
    return resolveBrowserAgentAccess(this.defaults.agentAccess, "inherit");
  }
  linkOpening(): BrowserLinkOpening {
    this.load();
    return this.defaults.linkOpening;
  }
  setLinkOpening(value: unknown): BrowserLinkOpening {
    this.load();
    if (!isBrowserLinkOpening(value)) throw new Error("Invalid link opening preference.");
    this.defaults = { ...this.defaults, linkOpening: value };
    this.save();
    this.emitAll();
    // emitAll() only reaches windows whose workspace already has an owner
    // (attachOwner has run). A window that owns no workspace yet — e.g. a
    // bare Settings window, or any window before its first browser-surface
    // mount — would otherwise miss this change until it next re-reads or
    // relaunches. Broadcast directly to every live window so all of them
    // learn the new preference immediately, regardless of workspace state.
    this.broadcastLinkOpening(value);
    return value;
  }
  private broadcastLinkOpening(linkOpening: BrowserLinkOpening): void {
    const event: BrowserEvent = { type: "link-preference", linkOpening };
    for (const window of BrowserWindow.getAllWindows()) {
      try {
        if (window.isDestroyed() || window.webContents.isDestroyed()) continue;
        window.webContents.send("browser:event", redactBrowserData(event));
      } catch {
        /* Document invalidation revokes delivery. */
      }
    }
  }
  getState(workspaceId: string, presentationChatId?: string): BrowserState {
    const workspace = this.workspace(workspaceId);
    workspace.state.profiles = this.profiles;
    workspace.state.defaults = this.defaults;
    workspace.state.agentAccessOverride = this.workspaceAccess.get(workspaceId) ?? "inherit";
    workspace.state.agentAccessAllowed = resolveBrowserAgentAccess(
      this.defaults.agentAccess,
      workspace.state.agentAccessOverride,
    );
    const state = presentationChatId
      ? chatBrowserState(workspace.state, presentationChatId)
      : workspace.state;
    return redactBrowserData(clone(state));
  }
  /** Bot state reads cannot reveal a page whose held-field coverage was lost. */
  getBotState(workspaceId: string): BrowserState {
    const state = this.getState(workspaceId);
    state.tabs = state.tabs.map((tab) => {
      if (!(this.tabs.get(tab.id) ?? this.sleepingTabs.get(tab.id))?.heldFieldObservationLost)
        return tab;
      const { favicon: _favicon, error: _error, ...rest } = tab;
      return {
        ...rest,
        url: "",
        title: "Password protection unavailable",
        canGoBack: false,
        canGoForward: false,
      };
    });
    return state;
  }
  getApprovalTarget(
    workspaceId: string,
    tabId?: string,
    presentationChatId?: string,
  ): BrowserApprovalTarget {
    this.mainWindow(workspaceId);
    const selected = tabId ?? this.workspace(workspaceId).state.activeTabId;
    if (!selected) throw new Error("Open a browser tab before reviewing this action.");
    const tab = this.tabOrSleeping(workspaceId, selected);
    if (
      presentationChatId &&
      tab.state.presentationChatId &&
      tab.state.presentationChatId !== presentationChatId
    )
      throw new Error("This browser tab belongs to another chat.");
    return {
      workspaceId,
      tabId: selected,
      url: tab.state.url,
      documentRevision: `${tab.navigationSequence}:${tab.committedNavigation}`,
      controlRevision: tab.queue.epoch,
    };
  }
  /**
   * What a Bot's pending click, typing or key press would touch, for its
   * approval and the rules classifier: the element's tag, type, autocomplete,
   * role, accessible name and form action host, never its value. Read in
   * Aiden's isolated world; `undefined` when nothing can be read.
   */
  async probeAgentTarget(
    workspaceId: string,
    tabId: string,
    target: BrowserProbeTarget,
    signal?: AbortSignal,
  ): Promise<BrowserFieldProbe | undefined> {
    const { tab, initialLoad } = this.ensureLiveTab(workspaceId, tabId);
    tab.lastActiveAt = Date.now();
    this.assertHeldFieldsObserved(tab);
    if (initialLoad) {
      try {
        await browserDeadline(initialLoad, 15_000, signal);
      } catch {
        this.assertHeldFieldsObserved(tab);
      }
    }
    await this.thawTab(tab, signal);
    let pick: string;
    if (target.focused) pick = "__aidenFocused().element";
    else if (target.x !== undefined && target.y !== undefined) {
      const x = browserBoundedNumber(target.x, 0, 8192, "Click X"),
        y = browserBoundedNumber(target.y, 0, 8192, "Click Y");
      pick = `(()=>{let e=document.elementFromPoint(${x},${y});for(let i=0;i<32&&e&&e.shadowRoot;i+=1){const inner=e.shadowRoot.elementFromPoint(${x},${y});if(!inner||inner===e)break;e=inner;}return e;})()`;
    } else {
      try {
        pick = this.target(tab, target, true);
      } catch {
        return undefined;
      }
    }
    // A click lands on the control around the pressed element (a label inside a button).
    const control = target.click
      ? "raw.closest('button,a[href],input,select,textarea,summary,label,[role=button],[role=link],[role=menuitem],[role=tab],[role=checkbox],[role=radio],[role=switch],[role=option]')||raw"
      : "raw";
    try {
      // A field that was a password field (a "show password" toggle) reads as one.
      await this.recallSensitiveFields(tab, signal);
      this.assertHeldFieldsObserved(tab);
      const probe = await this.evaluate(
        tab,
        `(()=>{${BROWSER_SENSITIVE_FIELD_SOURCE}${BROWSER_BOUNDARY_NAME_SOURCE}const raw=${pick};if(!raw||raw.nodeType!==1)return null;const e=${control};const u=globalThis.__aidenPlaywright.utils;const attr=n=>{const v=e.getAttribute(n);return v===null?undefined:v.slice(0,200);};const form=e.form||e.closest('form');let host;try{if(form)host=new URL(form.getAttribute('action')||location.href,location.href).hostname;}catch{host=undefined;}let name;try{name=String(__aidenBoundaryName(e)).slice(0,300)||undefined;}catch{name=undefined;}return{tag:String(e.localName||''),type:__aidenSensitive(e)&&!__aidenSensitiveNow(e)?'password':attr('type'),autocomplete:attr('autocomplete'),role:u.getAriaRole(e)||(e.isContentEditable?'textbox':undefined),accessibleName:name,formActionHost:host};})()`,
        signal,
        true,
      );
      this.assertHeldFieldsObserved(tab);
      if (!probe || typeof probe !== "object") return undefined;
      const field: BrowserFieldProbe = {};
      for (const key of [
        "tag",
        "type",
        "autocomplete",
        "role",
        "accessibleName",
        "formActionHost",
      ] as const) {
        const value = (probe as Record<string, unknown>)[key];
        if (typeof value === "string" && value.length > 0) field[key] = value.slice(0, 300);
      }
      return field;
    } catch (error) {
      this.assertHeldFieldsObserved(tab);
      // A locator the boundary refuses fails the call before any card asks.
      const refused = boundaryRefusalOf(error);
      if (refused !== error) throw refused;
      return undefined;
    }
  }
  private beginPreviewNavigation(tab: LiveTab, url: string): void {
    const next = browserFileService.reserveUrl(tab.state.workspaceId, url);
    tab.previewNavigation?.release();
    tab.previewNavigation = next;
  }
  private finishPreviewNavigation(tab: LiveTab): void {
    const pending = tab.previewNavigation;
    tab.previewNavigation = undefined;
    pending?.release();
  }
  private cancelCrashRecovery(tab: LiveTab): void {
    if (tab.crashTimer) clearTimeout(tab.crashTimer);
    tab.crashTimer = undefined;
  }
  private cancelFileAcquisitions(workspaceId: string): void {
    for (const controller of this.agentFileAcquisitions.get(workspaceId) ?? [])
      controller.abort(new Error("Agent browser file access was revoked."));
    this.agentFileAcquisitions.delete(workspaceId);
  }
  observeTerminalOutput(workspaceId: string, data: string): void {
    const tail = ((this.terminalTails.get(workspaceId) ?? "") + data).slice(-8_192);
    this.terminalTails.set(workspaceId, tail);
    if (this.terminalTails.size > 100)
      this.terminalTails.delete(this.terminalTails.keys().next().value!);
    // Only output near a URL scheme can announce a server; skip the regex scan
    // for the ordinary build and log chunks that dominate terminal traffic.
    if (!tail.slice(-(data.length + 256)).includes("://")) return;
    const servers = browserLocalServers(tail);
    if (!servers.length) return;
    const terminal = mergeBrowserServers(servers, this.terminalServers.get(workspaceId) ?? []);
    this.terminalServers.set(workspaceId, terminal);
    if (this.terminalServers.size > 100)
      this.terminalServers.delete(this.terminalServers.keys().next().value!);
    this.updateServers(workspaceId);
  }
  /**
   * Design mode's running apps for a workspace (2c, D12), listed before the
   * terminal's servers. Fed from main; nothing is probed. Emits only on a change.
   */
  setDesignServers(workspaceId: string, servers: readonly BrowserServer[]): void {
    const next = servers.map((server) => ({ url: server.url, label: server.label }));
    if (JSON.stringify(this.designServers.get(workspaceId) ?? []) === JSON.stringify(next)) return;
    if (next.length) this.designServers.set(workspaceId, next);
    else this.designServers.delete(workspaceId);
    // A workspace this window never opened gets its list when it is built.
    if (this.workspaces.has(workspaceId)) this.updateServers(workspaceId);
  }
  private updateServers(workspaceId: string): void {
    const workspace = this.workspace(workspaceId);
    const next = mergeBrowserServers(
      this.designServers.get(workspaceId) ?? [],
      this.terminalServers.get(workspaceId) ?? [],
    );
    if (JSON.stringify(workspace.state.servers) !== JSON.stringify(next)) {
      workspace.state.servers = next;
      this.emit(workspaceId);
    }
  }
  private emit(workspaceId: string, event?: BrowserEvent): void {
    const workspace = this.workspace(workspaceId);
    workspace.state.revision += 1;
    if (workspace.owner && !workspace.owner.isDestroyed()) {
      try {
        workspace.owner.send(
          "browser:event",
          redactBrowserData(event ?? { type: "state", state: this.getState(workspaceId) }),
        );
      } catch {
        /* Document invalidation revokes delivery. */
      }
    }
  }
  private emitAll(): void {
    for (const id of this.workspaces.keys()) this.emit(id);
  }
  private tabOrSleeping(workspaceId: string, id: string): LiveTab | SleepingTab {
    const tabId = text(id, "browser tab ID", 200);
    const live = this.tabs.get(tabId);
    if (
      live &&
      live.state.workspaceId === workspaceId &&
      !live.closing &&
      !live.view.webContents.isDestroyed()
    )
      return live;
    const sleeping = this.sleepingTabs.get(tabId);
    if (sleeping && sleeping.state.workspaceId === workspaceId) return sleeping;
    throw new Error("The requested browser tab is no longer available in this workspace.");
  }
  private ensureLiveTab(
    workspaceId: string,
    id: string,
    options?: { skipInitialLoad?: boolean },
  ): { tab: LiveTab; woken: boolean; initialLoad?: Promise<void> } {
    const tabId = text(id, "browser tab ID", 200);
    const live = this.tabs.get(tabId);
    if (
      live &&
      live.state.workspaceId === workspaceId &&
      !live.closing &&
      !live.view.webContents.isDestroyed()
    )
      return { tab: live, woken: false };
    const sleeping = this.sleepingTabs.get(tabId);
    if (sleeping && sleeping.state.workspaceId === workspaceId) {
      const woken = this.wakeTab(sleeping, options);
      return {
        tab: woken,
        woken: true,
        initialLoad: options?.skipInitialLoad ? undefined : woken.initialLoad,
      };
    }
    throw new Error("The requested browser tab is no longer available in this workspace.");
  }
  private idleEligibility(tab: LiveTab): IdleTabEligibility {
    const wc = tab.view.webContents;
    const destroyed = wc.isDestroyed();
    return evaluateIdleTabEligibility({
      visible: tab.visible,
      closing: tab.closing,
      destroyed,
      queueBusy: tab.queue.busy,
      activeHosts: tab.activeHosts,
      held: Boolean(tab.hold),
      recording: Boolean(tab.recording),
      pendingRecorder: Boolean(tab.pendingRecorder),
      pip: Boolean(tab.pip),
      grab: Boolean(tab.grab),
      picking: Boolean(tab.picking),
      audible: destroyed ? false : wc.isCurrentlyAudible(),
      muted: destroyed ? false : wc.isAudioMuted(),
      devToolsOpened: destroyed ? false : wc.isDevToolsOpened(),
      openPopupCount: tab.openPopups.size,
      url: (!destroyed && wc.getURL()) || tab.state.url,
      pendingNavigationUrl: tab.pendingNavigationUrl,
      hasPreviewReservation: Boolean(tab.previewNavigation),
      isPreviewUrl: (url) => browserFileService.isPreviewUrl(url),
    });
  }
  private async hasUnsentText(tab: LiveTab): Promise<boolean> {
    const wc = tab.view.webContents;
    if (tab.closing || wc.isDestroyed() || wc.isDevToolsOpened()) return false;
    try {
      const result = await browserDeadline(
        wc.executeJavaScriptInIsolatedWorld(
          BROWSER_IDLE_PROBE_WORLD_ID,
          [{ code: BROWSER_IDLE_UNSENT_TEXT_EXPRESSION }],
          false,
        ),
        BROWSER_IDLE_UNSENT_PROBE_TIMEOUT_MS,
      );
      return result === true;
    } catch {
      return false;
    }
  }
  private async freezeTab(tab: LiveTab): Promise<void> {
    if (tab.frozen || tab.freezePromise || tab.thawPromise || !this.idleEligibility(tab).canFreeze)
      return;
    const wc = tab.view.webContents;
    if (tab.closing || wc.isDestroyed() || wc.isDevToolsOpened()) return;
    const freezing = (async () => {
      try {
        if (!wc.debugger.isAttached()) {
          tab.networkEnabled = false;
          wc.debugger.attach("1.3");
        }
        await browserDeadline(
          wc.debugger.sendCommand("Page.setWebLifecycleState", { state: "frozen" }),
          2_000,
        );
      } catch {
        return;
      }
      tab.frozen = true;
      if (!this.idleEligibility(tab).canFreeze) {
        if (tab.closing || wc.isDestroyed() || wc.isDevToolsOpened()) {
          tab.frozen = false;
          return;
        }
        if (wc.debugger.isAttached()) {
          try {
            await browserDeadline(
              wc.debugger.sendCommand("Page.setWebLifecycleState", { state: "active" }),
              2_000,
            );
            tab.frozen = false;
          } catch {
            /* Leave `tab.frozen = true` so subsequent `thawTab` calls retry. */
          }
        }
      }
    })().finally(() => {
      if (tab.freezePromise === freezing) tab.freezePromise = undefined;
    });
    tab.freezePromise = freezing;
    await freezing;
  }
  private async thawTab(tab: LiveTab, signal?: AbortSignal): Promise<void> {
    if (tab.freezePromise) {
      await browserDeadline(
        tab.freezePromise.catch(() => {}),
        2_500,
        signal,
      ).catch(() => {});
    }
    if (tab.thawPromise) {
      await browserDeadline(
        tab.thawPromise.catch(() => {}),
        2_500,
        signal,
      ).catch(() => {});
      return;
    }
    if (!tab.frozen) return;
    const wc = tab.view.webContents;
    if (tab.closing || wc.isDestroyed() || wc.isDevToolsOpened()) {
      tab.frozen = false;
      return;
    }
    const thawing = (async () => {
      try {
        if (!wc.debugger.isAttached()) {
          tab.networkEnabled = false;
          wc.debugger.attach("1.3");
        }
        await browserDeadline(
          wc.debugger.sendCommand("Page.setWebLifecycleState", { state: "active" }),
          2_000,
        );
        tab.frozen = false;
      } catch {
        if (tab.closing || wc.isDestroyed() || wc.isDevToolsOpened()) tab.frozen = false;
      }
    })().finally(() => {
      if (tab.thawPromise === thawing) tab.thawPromise = undefined;
    });
    tab.thawPromise = thawing;
    await browserDeadline(thawing, 2_500, signal).catch(() => {});
  }
  private unloadTab(tab: LiveTab): void {
    if (!this.idleEligibility(tab).canUnload) return;
    const workspace = this.workspaces.get(tab.state.workspaceId);
    if (!workspace) return;
    const wc = tab.view.webContents;
    if (!wc.isDestroyed()) {
      const currentUrl = wc.getURL();
      if (currentUrl) tab.state.url = browserDisplayUrl(currentUrl);
      const currentTitle = wc.getTitle();
      if (currentTitle) tab.state.title = currentTitle;
    }
    Object.assign(tab.state, {
      loading: false,
      audible: false,
      visible: false,
      agentControlling: false,
      recording: false,
      grabbing: false,
      pictureInPicture: false,
      canGoBack: false,
      canGoForward: false,
    });
    const sleeping: SleepingTab = {
      state: tab.state,
      queue: tab.queue,
      bounds: tab.bounds,
      floatingViewport: tab.floatingViewport,
      navigationSequence: tab.navigationSequence + 1,
      committedNavigation: tab.committedNavigation + 1,
      referenceGeneration: tab.referenceGeneration,
      heldFieldObservationLost: tab.heldFieldObservationLost,
      lastActiveAt: tab.lastActiveAt,
    };
    this.sleepingTabs.set(tab.state.id, sleeping);
    tab.closing = true;
    tab.frozen = false;
    this.unwatchHeldFields(tab);
    this.finishPreviewNavigation(tab);
    browserFileService.releaseConsumer(tab.state.id);
    tab.backgroundThrottling.reset();
    this.detach(tab);
    this.cancelCrashRecovery(tab);
    tab.refs.clear();
    this.tabs.delete(tab.state.id);
    if (!wc.isDestroyed()) {
      tab.networkEnabled = false;
      if (wc.debugger.isAttached()) wc.debugger.detach();
      wc.close({ waitForBeforeUnload: false });
    }
    this.emit(tab.state.workspaceId);
  }
  private wakeTab(sleeping: SleepingTab, options?: { skipInitialLoad?: boolean }): LiveTab {
    const workspaceId = sleeping.state.workspaceId;
    const browserSession = this.browserSession(sleeping.state.profileId);
    const view = new WebContentsView({
      webPreferences: {
        session: browserSession,
        sandbox: true,
        contextIsolation: true,
        nodeIntegration: false,
        nodeIntegrationInSubFrames: false,
        webSecurity: true,
        backgroundThrottling: true,
      },
    });
    view.webContents.setUserAgent(browserSession.getUserAgent());
    sleeping.state.crashed = false;
    sleeping.state.error = undefined;
    const tab: LiveTab = {
      state: sleeping.state,
      view,
      queue: sleeping.queue,
      backgroundThrottling: new BrowserBackgroundThrottling(view.webContents),
      diagnostics: [],
      network: [],
      networkEnabled: false,
      timeline: [],
      refs: new Map(),
      referenceGeneration: sleeping.referenceGeneration + 1,
      bounds: sleeping.bounds,
      floatingViewport: sleeping.floatingViewport,
      visible: false,
      activeHosts: 0,
      closing: false,
      expectedInputs: [],
      crashTimes: [],
      navigationSequence: sleeping.navigationSequence + 1,
      committedNavigation: sleeping.committedNavigation + 1,
      sensitiveFields: new SensitiveFieldMemory(),
      fillMeasurements: new BrowserFillMeasurements(),
      heldFieldObservationLost: sleeping.heldFieldObservationLost,
      lastActiveAt: Date.now(),
      frozen: false,
      openPopups: new Set(),
    };
    this.sleepingTabs.delete(sleeping.state.id);
    this.tabs.set(sleeping.state.id, tab);
    view.setBounds(
      tab.bounds ?? {
        x: 0,
        y: 0,
        width: tab.state.viewport.width,
        height: tab.state.viewport.height,
      },
    );
    this.hide(tab);
    this.observe(tab);
    view.webContents.setZoomFactor(tab.state.zoom);
    if (tab.state.muted) view.webContents.setAudioMuted(true);
    if (!options?.skipInitialLoad) {
      let normalized = "about:blank";
      try {
        normalized = browserUrl(tab.state.url || "about:blank");
      } catch {
        normalized = "about:blank";
      }
      tab.initialLoad = view.webContents
        .loadURL(normalized)
        .then(() => {
          if (!tab.closing && view.webContents.getURL() === normalized)
            return this.applyEmulation(tab);
        })
        .catch((error) => {
          if (
            !tab.closing &&
            !String(error).includes("ERR_ABORTED") &&
            (view.webContents.getURL() === normalized || view.webContents.getURL() === "")
          ) {
            tab.state.error = String(error);
            this.emit(workspaceId);
          }
          throw error;
        });
      void tab.initialLoad.catch(() => {});
    }
    return tab;
  }
  private closeSleepingTab(sleeping: SleepingTab): void {
    if (!this.sleepingTabs.delete(sleeping.state.id)) return;
    sleeping.queue.interrupt();
    browserFileService.releaseConsumer(sleeping.state.id);
    const workspace = this.workspaces.get(sleeping.state.workspaceId);
    if (workspace) {
      workspace.state.tabs = workspace.state.tabs.filter((t) => t.id !== sleeping.state.id);
      const selectedByChat = pruneRememberedBrowserTab(
        workspace.state.selectedTabIdByChat,
        sleeping.state.id,
      );
      if (selectedByChat) workspace.state.selectedTabIdByChat = selectedByChat;
      else delete workspace.state.selectedTabIdByChat;
      if (workspace.state.activeTabId === sleeping.state.id) {
        workspace.state.activeTabId =
          workspace.state.tabs[workspace.state.tabs.length - 1]?.id ?? null;
        const replacement = workspace.state.activeTabId
          ? this.tabs.get(workspace.state.activeTabId)
          : undefined;
        const sleepingReplacement =
          !replacement && workspace.state.activeTabId
            ? this.sleepingTabs.get(workspace.state.activeTabId)
            : undefined;
        const target = replacement ?? sleepingReplacement;
        if (
          sleeping.state.floating &&
          target &&
          (!sleeping.state.presentationChatId ||
            !target.state.presentationChatId ||
            sleeping.state.presentationChatId === target.state.presentationChatId)
        ) {
          if (replacement) this.floating(replacement, true, false);
          else if (sleepingReplacement) sleepingReplacement.state.floating = true;
        }
      }
      this.emit(sleeping.state.workspaceId);
    }
    if (
      this.profiles.find((profile) => profile.id === sleeping.state.profileId)?.kind ===
        "incognito" &&
      ![...this.tabs.values(), ...this.sleepingTabs.values()].some(
        (t) => t.state.profileId === sleeping.state.profileId,
      )
    ) {
      this.privateSession.clear();
    }
  }
  private profile(id: string): BrowserProfile {
    if (this.deletingProfiles.has(id)) throw new Error("This browser profile is being deleted.");
    const profile = this.profiles.find((p) => p.id === id);
    if (!profile) throw new Error("This browser profile no longer exists.");
    return profile;
  }
  private browserSession(profileId: string): Session {
    let partition: string;
    const botId = botIdOfBrowserProfile(profileId);
    if (botId !== undefined) {
      // A Bot's own profile is outside the person's profile list.
      if (this.deletingProfiles.has(profileId))
        throw new Error("This Bot's browser is being deleted.");
      partition = botBrowserPartition(botId);
    } else {
      const profile = this.profile(profileId);
      partition = browserPartition(profile.id, profile.kind === "incognito");
    }
    let browserSession = this.sessions.get(partition);
    if (!browserSession) {
      browserSession = session.fromPartition(partition);
      const guestUserAgent = browserGuestUserAgent(browserSession.getUserAgent());
      browserSession.setUserAgent(guestUserAgent);
      configureBrowserPermissionHandlers(browserSession, (contents) => {
        if (!contents || contents.isDestroyed()) return undefined;
        const owned = [...this.tabs.values()].some(
          (tab) => !tab.closing && tab.view.webContents === contents,
        );
        return owned ? contents.getURL() : undefined;
      });
      const navigationTab = (details: { webContentsId?: number; resourceType: string }) =>
        details.resourceType === "mainFrame"
          ? [...this.tabs.values()].find(
              (tab) =>
                !tab.closing &&
                !tab.view.webContents.isDestroyed() &&
                tab.view.webContents.id === details.webContentsId,
            )
          : undefined;
      browserSession.webRequest.onBeforeRequest((details, callback) => {
        const tab = navigationTab(details);
        if (tab?.pendingNavigationUrl === details.url && !tab.pendingNavigationRequest) {
          tab.pendingNavigationRequest = { id: details.id, sequence: tab.navigationSequence };
        }
        callback({});
      });
      // A request-specific terminal signal owns this navigation; a global
      // did-stop-loading can race with an uncommitted replacement navigation.
      const finishNavigationRequest = (
        details: { webContentsId?: number; resourceType: string; id: number },
        answered: boolean,
      ) => {
        const tab = navigationTab(details);
        if (
          !tab ||
          tab.pendingNavigationRequest?.id !== details.id ||
          tab.pendingNavigationRequest.sequence !== tab.navigationSequence
        )
          return;
        const wc = tab.view.webContents;
        // Process death also aborts requests, so a request error preserves the
        // recovery target of a dead renderer. A server answer is never caused by
        // process death, so it settles the target whatever the renderer's state:
        // a replacement started on a crashed tab can be answered before Chromium
        // has launched its new renderer, while the process id still reads 0.
        if (!answered && (wc.isCrashed() || wc.getOSProcessId() === 0)) return;
        tab.pendingNavigationUrl = undefined;
        tab.pendingNavigationRequest = undefined;
      };
      browserSession.webRequest.onHeadersReceived((details, callback) => {
        // These responses definitively retain the current document. Handle them
        // before the global loading-stop notification, without a timer heuristic.
        if (details.statusCode === 204 || details.statusCode === 205)
          finishNavigationRequest(details, true);
        callback({});
      });
      browserSession.webRequest.onErrorOccurred((details) =>
        finishNavigationRequest(details, false),
      );
      browserSession.webRequest.onBeforeSendHeaders((details, callback) => {
        let authorization: string | undefined;
        try {
          const contents = details.webContents;
          if (contents && !contents.isDestroyed() && details.frame) {
            const tab = [...this.tabs.values()].find(
              (candidate) => !candidate.closing && candidate.view.webContents === contents,
            );
            const popup = this.popupOwners.get(contents.id);
            const workspaceId = tab?.state.workspaceId ?? popup?.workspaceId;
            const owner = workspaceId ? this.workspaces.get(workspaceId)?.owner : undefined;
            if (
              workspaceId &&
              owner &&
              !owner.isDestroyed() &&
              (tab || popup?.ownerDocumentId === owner.documentId)
            ) {
              // Use the committed frame's security origin, including inherited
              // about:blank origins; the destination URL never supplies authority.
              authorization = browserFileService.authorizationForRequest(
                workspaceId,
                details.url,
                details.frame.origin,
              );
            }
          }
        } catch {
          // Navigation/disposal can invalidate frame handles synchronously.
        }
        callback({
          requestHeaders: applyBrowserGuestIdentityHeaders(
            browserPreviewRequestHeaders(details.requestHeaders, authorization),
            guestUserAgent,
            details.url,
          ),
        });
      });
      browserSession.on("will-download", (_event, item, wc) => {
        if (![...this.tabs.values()].some((t) => t.view.webContents === wc)) {
          item.cancel();
          return;
        }
        // Chromium's native Save dialog remains the user authority for downloaded files.
        item.setSaveDialogOptions({
          defaultPath: path.join(app.getPath("downloads"), path.basename(item.getFilename())),
        });
      });
      this.sessions.set(partition, browserSession);
    }
    return browserSession;
  }
  private mainWindow(workspaceId: string): BrowserWindow {
    const owner = this.workspace(workspaceId).owner;
    if (!owner || owner.isDestroyed())
      throw new Error("Open this workspace in Aiden before using its browser.");
    const window = BrowserWindow.getAllWindows().find(
      (w) => !w.isDestroyed() && w.webContents.id === owner.id,
    );
    if (!window) throw new Error("The browser's application window is unavailable.");
    return window;
  }
  private observe(tab: LiveTab): void {
    const wc = tab.view.webContents;
    let navigationSupersededCrash = false;
    const publish = () => {
      if (tab.closing || wc.isDestroyed()) return;
      Object.assign(tab.state, {
        // Before the first navigation commits `getURL()` is empty; keep the requested URL so a
        // repeat link click during that load still finds and reuses this tab.
        url: wc.getURL() ? browserDisplayUrl(wc.getURL()) : tab.state.url,
        title: wc.getTitle() || "New tab",
        loading: wc.isLoading(),
        canGoBack: wc.navigationHistory.canGoBack(),
        canGoForward: wc.navigationHistory.canGoForward(),
        audible: wc.isCurrentlyAudible(),
        muted: wc.isAudioMuted(),
      });
      this.emit(tab.state.workspaceId);
    };
    wc.on("did-start-loading", publish);
    wc.on("did-stop-loading", publish);
    wc.on("did-stop-loading", () => this.finishPreviewNavigation(tab));
    wc.on("did-stop-loading", () => tab.heldFieldWatch?.read());
    // The pierced scan includes same-process child documents. A child can
    // replace its password form without changing the main document identity.
    // Use the watch's scalar revision for the whole frame tree, rather than
    // retaining an unbounded collection of frame identifiers.
    wc.on("did-frame-navigate", (_event, _url, _code, _status, isMainFrame) => {
      if (!isMainFrame) tab.heldFieldWatch?.invalidate();
    });
    wc.on("did-frame-finish-load", (_event, isMainFrame) => {
      if (!isMainFrame) {
        tab.heldFieldWatch?.invalidate();
        tab.heldFieldWatch?.read();
      }
    });
    wc.on("dom-ready", () => {
      tab.heldFieldWatch?.invalidate();
      tab.heldFieldWatch?.read();
    });
    wc.on("page-title-updated", publish);
    wc.on("media-started-playing", publish);
    wc.on("media-paused", publish);
    wc.on("audio-state-changed", publish);
    wc.on("frame-created", (_event, details) => {
      if (details.frame === wc.mainFrame) navigationSupersededCrash = false;
    });
    wc.on("did-navigate", () => {
      navigationSupersededCrash = false;
      tab.pendingNavigationUrl = undefined;
      this.cancelCrashRecovery(tab);
      browserFileService.commitConsumer(tab.state.workspaceId, tab.state.id, wc.getURL());
      this.finishPreviewNavigation(tab);
      tab.committedNavigation += 1;
      tab.contextId = undefined;
      tab.refs.clear();
      tab.referenceGeneration += 1;
      tab.state.error = undefined;
      tab.state.crashed = false;
      publish();
      if (
        !tab.closing &&
        this.profiles.find((profile) => profile.id === tab.state.profileId)?.kind !== "incognito" &&
        /^https?:/.test(wc.getURL()) &&
        !browserFileService.isPreviewUrl(wc.getURL())
      ) {
        const history = this.workspace(tab.state.workspaceId).state.history;
        this.workspace(tab.state.workspaceId).state.history = [
          { url: wc.getURL(), title: wc.getTitle() || wc.getURL(), visitedAt: Date.now() },
          ...history.filter((h) => h.url !== wc.getURL()),
        ].slice(0, 10);
        this.emit(tab.state.workspaceId);
      }
    });
    wc.on("did-navigate-in-page", () => {
      browserFileService.commitConsumer(tab.state.workspaceId, tab.state.id, wc.getURL());
      this.finishPreviewNavigation(tab);
      tab.committedNavigation += 1;
      publish();
    });
    wc.on("did-start-navigation", (details) => {
      if (!details.isSameDocument) tab.heldFieldWatch?.invalidate();
      if (details.isMainFrame && !details.isSameDocument) {
        if (tab.grab) void this.stopGrab(tab, "navigation");
        // Capture native state before Electron delivers its queued crash event.
        // Loading alone cannot distinguish a replacement from a current crash.
        navigationSupersededCrash = wc.isCrashed();
        tab.pendingNavigationUrl = details.url;
        tab.pendingNavigationRequest = undefined;
        this.cancelCrashRecovery(tab);
        try {
          this.beginPreviewNavigation(tab, details.url);
        } catch (error) {
          tab.pendingNavigationUrl = undefined;
          tab.pendingNavigationRequest = undefined;
          wc.stop();
          this.finishPreviewNavigation(tab);
          tab.state.error = String(error);
        }
        tab.navigationSequence += 1;
        const command = tab.navigationCommand;
        if (
          command &&
          command.sequence === undefined &&
          command.url === details.url &&
          command.epoch === tab.queue.epoch
        )
          command.sequence = tab.navigationSequence;
        else tab.navigationCommand = undefined;
        tab.contextId = undefined;
        tab.refs.clear();
      }
    });
    wc.on("will-navigate", (event) => {
      // Renderer-initiated starts (including the same URL) are not the pending
      // loadURL command. This event does not fire for programmatic loadURL.
      try {
        browserUrl(event.url);
        tab.navigationCommand = undefined;
      } catch {
        event.preventDefault();
      }
    });
    wc.on("will-redirect", (event) => {
      try {
        browserUrl(event.url);
      } catch {
        event.preventDefault();
      }
    });
    wc.on("did-fail-load", (_event, code, description, _url, isMainFrame) => {
      if (isMainFrame && code !== -3) {
        tab.state.error = description;
        tab.state.loading = false;
        this.emit(tab.state.workspaceId);
      }
    });
    wc.on("render-process-gone", (_event, details) => {
      if (tab.closing || wc.isDestroyed()) return;
      // Electron 43 posts this notification without a document identity. The
      // navigation that began after native process death supersedes that crash.
      // A crash after navigation started still needs recovery, even while the
      // main-frame response is pending. Renderer recreation resets ownership.
      if (!wc.isCrashed() || navigationSupersededCrash) return;
      // Reported once this handler returns: the only timer it starts is the
      // recovery below, and a diagnostic write arms the health file's save timer.
      // A report that fails must not stop the page recovering.
      queueMicrotask(() => {
        try {
          writeDiagnosticEvent({
            level: "error",
            area: "electron",
            event: "browser-tab-process-gone",
            outcome: "failed",
            code: "renderer-crashed",
            fields: { reason: details.reason, exitCode: details.exitCode },
          });
        } catch {
          /* Diagnostics never outrank recovery. */
        }
      });
      this.cancelCrashRecovery(tab);
      tab.frozen = false;
      if (tab.grab) void this.stopGrab(tab, "crash");
      tab.navigationCommand = undefined;
      tab.queue.interrupt();
      tab.backgroundThrottling.reset();
      // A crash also ends an open Picture in Picture: its screencast died with
      // the renderer, and the replacement starts hidden, where it paints nothing.
      if (tab.pip) {
        this.endPictureInPicture(tab);
        if (!tab.pip.isDestroyed()) tab.pip.destroy();
        tab.pip = undefined;
        tab.state.pictureInPicture = false;
      }
      // A crashed renderer cannot keep producing screencast frames. Finalize
      // the recorder instead of leaving it alive through an unrelated recovery.
      if (tab.recording) void this.stopRecording(tab).catch(() => {});
      tab.contextId = undefined;
      tab.state.crashed = true;
      tab.state.loading = false;
      tab.crashTimes = tab.crashTimes.filter((time) => Date.now() - time < 30_000);
      tab.crashTimes.push(Date.now());
      if (tab.crashTimes.length <= 3) {
        const recoveryUrl = tab.pendingNavigationUrl;
        tab.state.error = "The page crashed. Restoring it…";
        const timer = setTimeout(
          () => {
            if (tab.crashTimer !== timer) return;
            tab.crashTimer = undefined;
            if (!tab.closing && !wc.isDestroyed()) {
              tab.state.crashed = false;
              tab.state.error = undefined;
              // An initial navigation has no committed history entry to reload.
              // Preserve the interrupted target instead of reloading the old page.
              if (recoveryUrl) void wc.loadURL(recoveryUrl).catch(() => {});
              else wc.reload();
            }
          },
          [300, 1000, 2000][tab.crashTimes.length - 1],
        );
        tab.crashTimer = timer;
      } else tab.state.error = `Page process ${details.reason} repeatedly. Reload to recover.`;
      this.emit(tab.state.workspaceId);
    });
    wc.setIgnoreMenuShortcuts(true);
    const humanInput = (
      type: string,
      key?: string,
      modifiers?: number,
      button?: string,
      nativeModifiers?: number,
    ) => {
      if (tab.picking || tab.grab) return true;
      tab.expectedInputs = tab.expectedInputs.filter((expected) => expected.expires > Date.now());
      // Pinned Electron 43.1.1 keyboard/generic converter exposes _modifiers:
      // https://github.com/electron/electron/blob/v43.1.1/shell/common/gin_converters/blink_converter.cc
      // Blink's WebInputEvent::kFromDebugger = 1 << 23 identifies injected input:
      // https://github.com/chromium/chromium/blob/main/third_party/blink/public/common/input/web_input_event.h
      // Keyboard metadata must be present; missing flags fail closed on upgrade.
      // Electron's specialized mouse converter omits the flags, so those events
      // still require bounded matching and cannot identify an exact collision.
      const fromDebugger =
        Number.isSafeInteger(nativeModifiers) && (nativeModifiers! & (1 << 23)) !== 0;
      const mayMatch = fromDebugger || (key === undefined && nativeModifiers === undefined);
      const index = mayMatch
        ? tab.expectedInputs.findIndex(
            (expected) =>
              expected.type === type &&
              (expected.key === undefined || expected.key === key) &&
              (expected.modifiers === undefined || expected.modifiers === modifiers) &&
              (expected.button === undefined || expected.button === button),
          )
        : -1;
      if (index >= 0) {
        tab.expectedInputs.splice(index, 1);
        return true;
      }
      tab.queue.interruptForHumanInput();
      return false;
    };
    wc.on("before-input-event", (event, input) => {
      // Unstoppable Escape and Shift+Cmd+G while grabbing: page JS cannot hijack them.
      if (input.type === "keyDown" && tab.grab) {
        if (input.key === "Escape") {
          event.preventDefault();
          void this.stopGrab(tab, "escape");
          return;
        }
        if (
          (input.meta || input.control) &&
          input.shift &&
          !input.alt &&
          input.key.toLowerCase() === "g"
        ) {
          event.preventDefault();
          if (!input.isAutoRepeat) void this.stopGrab(tab, "cancelled");
          return;
        }
      }
      // A repeated physical key is still user control; only debugger-marked
      // echoes may consume expectations, regardless of auto-repeat.
      const modifiers =
        Number(input.alt) |
        (Number(input.control) << 1) |
        (Number(input.meta) << 2) |
        (Number(input.shift) << 3);
      const synthetic = humanInput(
        input.type,
        input.key,
        modifiers,
        undefined,
        (input as typeof input & { _modifiers?: number })._modifiers,
      );
      if (synthetic || input.type !== "keyDown" || !(input.meta || input.control) || input.alt)
        return;
      const key = input.key.toLowerCase();
      const shortcut =
        key === "."
          ? "annotate"
          : key === "g" && input.shift
            ? input.isAutoRepeat
              ? null
              : "grab"
            : key === "l"
              ? "focus_address"
              : key === "r"
                ? input.shift
                  ? "hard_reload"
                  : "reload"
                : null;
      if (shortcut) {
        event.preventDefault();
        this.emit(tab.state.workspaceId, {
          type: "shortcut",
          workspaceId: tab.state.workspaceId,
          tabId: tab.state.id,
          shortcut,
        });
      }
    });
    wc.on("before-mouse-event", (_event, input) => {
      if (input.type !== "mouseMove" && input.type !== "mouseEnter" && input.type !== "mouseLeave")
        humanInput(
          input.type,
          undefined,
          undefined,
          input.button,
          (input as typeof input & { _modifiers?: number })._modifiers,
        );
    });
    wc.on("console-message", (details) => {
      // What a page logs while the person holds the tab (signing in) is
      // theirs: the Bot's later snapshots never replay it.
      if (tab.hold) return;
      tab.diagnostics.push({
        level: details.level,
        message: browserFileService.redactText(details.message).slice(0, 4_000),
        timestamp: Date.now(),
      });
      tab.diagnostics = tab.diagnostics.slice(-200);
    });
    wc.on("page-favicon-updated", (_event, urls) => {
      const candidate = urls.find((url) => /^https?:\/\//.test(url) || /^data:image\//.test(url));
      if (candidate && candidate.length < 32_000) {
        tab.state.favicon = candidate;
        this.emit(tab.state.workspaceId);
      }
    });
    wc.setWindowOpenHandler(({ url, disposition }) => {
      try {
        browserUrl(url);
      } catch {
        return { action: "deny" };
      }
      // Feature-bearing windows are OAuth/popups: retain Chromium's opener and session.
      if (disposition === "new-window" && /^https?:/.test(url))
        return {
          action: "allow",
          overrideBrowserWindowOptions: {
            title: BROWSER_POPUP_WINDOW_TITLE,
            width: 640,
            height: 720,
            autoHideMenuBar: true,
            webPreferences: {
              session: wc.session,
              sandbox: true,
              contextIsolation: true,
              nodeIntegration: false,
              nodeIntegrationInSubFrames: false,
              webSecurity: true,
              preload: undefined,
            },
          },
        };
      if (this.defaults.linkOpening === "external") {
        void shell.openExternal(url);
        return { action: "deny" };
      }
      const workspaceId = tab.state.workspaceId;
      const popupPresentation = resolveBrowserPopupPresentation({
        presentationChatId: tab.state.presentationChatId,
        presentedByChatId: tab.presentedByChatId,
      });
      void this.create(
        workspaceId,
        url,
        tab.state.profileId,
        true,
        popupPresentation.presentationChatId,
        true,
        {
          initiatingChatId: popupPresentation.initiatingChatId,
          explicitInitiator: popupPresentation.explicitInitiator,
        },
      ).catch(() => {
        // At the tab limit (or with no owner window) load it in place, as before.
        tab.navigationCommand = undefined;
        void wc.loadURL(url).catch(() => {});
      });
      return { action: "deny" };
    });
    wc.on("did-create-window", (window, details) => {
      const consumerId = `browser-popup:${window.webContents.id}`;
      const owner = this.workspaces.get(tab.state.workspaceId)?.owner;
      if (!owner || owner.isDestroyed()) {
        window.destroy();
        return;
      }
      this.popupOwners.set(window.webContents.id, {
        workspaceId: tab.state.workspaceId,
        ownerDocumentId: owner.documentId,
      });
      keepBrowserPopupWindowTitle(window);
      const popupId = window.webContents.id;
      tab.openPopups.add(popupId);
      window.once("closed", () => {
        this.popupOwners.delete(popupId);
        tab.openPopups.delete(popupId);
      });
      let pending: BrowserFileReservation | undefined;
      try {
        pending = browserFileService.reserveUrl(tab.state.workspaceId, details.url);
      } catch {
        this.popupOwners.delete(popupId);
        tab.openPopups.delete(popupId);
        window.destroy();
        return;
      }
      const releasePending = () => {
        const value = pending;
        pending = undefined;
        value?.release();
      };
      window.webContents.on("did-start-navigation", (details) => {
        if (!details.isMainFrame || details.isSameDocument) return;
        try {
          const next = browserFileService.reserveUrl(tab.state.workspaceId, details.url);
          releasePending();
          pending = next;
        } catch {
          window.webContents.stop();
          releasePending();
        }
      });
      window.webContents.on("did-navigate", () => {
        browserFileService.commitConsumer(
          tab.state.workspaceId,
          consumerId,
          window.webContents.getURL(),
        );
        releasePending();
      });
      window.webContents.on("did-stop-loading", releasePending);
      window.once("closed", () => {
        releasePending();
        browserFileService.releaseConsumer(consumerId);
      });
      window.webContents.setWindowOpenHandler(() => ({ action: "deny" }));
      window.webContents.on("will-navigate", (event) => {
        try {
          browserUrl(event.url);
        } catch {
          event.preventDefault();
        }
      });
      window.webContents.on("will-redirect", (event) => {
        try {
          browserUrl(event.url);
        } catch {
          event.preventDefault();
        }
      });
      const destroyPopup = () => {
        if (!window.isDestroyed()) window.destroy();
      };
      wc.once("destroyed", destroyPopup);
      // A long-lived tab can open many popups; drop each one's parent listener when it closes.
      window.once("closed", () => wc.removeListener("destroyed", destroyPopup));
    });
    wc.debugger.on("message", (_event, method, params) => {
      // Nor the pages and requests a held tab loads (a sign-in's redirects).
      if (method === "Network.responseReceived" && !tab.hold) {
        const response = params.response;
        if (tab.network.length >= 200) tab.network.shift();
        tab.network.push({
          url: browserDisplayUrl(String(response?.url ?? "")).slice(0, 4_000),
          status: response?.status,
          mimeType: response?.mimeType,
          timestamp: Date.now(),
        });
      }
      if (method === "Page.screencastFrame") this.screencastFrame(tab, params);
    });
    // Opening DevTools detaches the debugger, which ends the screencast.
    wc.debugger.on("detach", () => {
      tab.networkEnabled = false;
      this.pipLostScreencast(tab);
    });
    wc.on("destroyed", () => {
      if (!tab.closing) this.close(tab);
    });
  }
  private async create(
    workspaceId: string,
    url = "about:blank",
    profileId = this.defaults.profileId,
    show = true,
    presentationChatId?: string,
    preserveForeground = false,
    options?: { initiatingChatId?: string; explicitInitiator?: boolean },
  ): Promise<LiveTab> {
    const initiatingChatId =
      options && "initiatingChatId" in options ? options.initiatingChatId : presentationChatId;
    const explicitInitiator = options?.explicitInitiator ?? false;
    const workspace = this.workspace(workspaceId);
    this.mainWindow(workspaceId);
    if (workspace.state.tabs.length >= BROWSER_MAX_TABS)
      throw new Error(`Close a browser tab before opening more than ${BROWSER_MAX_TABS}.`);
    // A Bot's tabs always use its own profile; no other workspace may open it.
    const botId = botIdForBrowserWorkspace(workspaceId);
    if (botId !== undefined) profileId = botBrowserProfileId(botId);
    else if (isBotBrowserProfileId(profileId))
      throw new Error("This browser profile belongs to a Bot.");
    const normalized = browserUrl(url);
    const owner = workspace.owner;
    const open = (browserSession: Session): LiveTab => {
      // Cleanup may have awaited while the window closed or other tabs opened.
      if (this.workspaces.get(workspaceId) !== workspace || workspace.owner !== owner)
        throw new Error("Open this workspace in Aiden before using its browser.");
      this.mainWindow(workspaceId);
      if (workspace.state.tabs.length >= BROWSER_MAX_TABS)
        throw new Error(`Close a browser tab before opening more than ${BROWSER_MAX_TABS}.`);
      const view = new WebContentsView({
        webPreferences: {
          session: browserSession,
          sandbox: true,
          contextIsolation: true,
          nodeIntegration: false,
          nodeIntegrationInSubFrames: false,
          webSecurity: true,
          backgroundThrottling: true,
        },
      });
      view.webContents.setUserAgent(browserSession.getUserAgent());
      const state: BrowserTab = {
        id: `browser-${randomUUID()}`,
        ...(presentationChatId ? { presentationChatId } : {}),
        workspaceId,
        profileId,
        url: browserDisplayUrl(normalized),
        title: "New tab",
        loading: false,
        canGoBack: false,
        canGoForward: false,
        crashed: false,
        audible: false,
        muted: false,
        viewport: clone(this.defaults.viewport),
        appearance: this.defaults.appearance,
        zoom: this.defaults.zoom,
        recording: false,
        agentControlling: false,
        floating: false,
      };
      const tab: LiveTab = {
        state,
        view,
        queue: new BrowserActionQueue(),
        backgroundThrottling: new BrowserBackgroundThrottling(view.webContents),
        diagnostics: [],
        network: [],
        networkEnabled: false,
        timeline: [],
        refs: new Map(),
        referenceGeneration: 0,
        visible: false,
        activeHosts: 0,
        closing: false,
        expectedInputs: [],
        crashTimes: [],
        navigationSequence: 0,
        committedNavigation: 0,
        sensitiveFields: new SensitiveFieldMemory(),
        fillMeasurements: new BrowserFillMeasurements(),
        lastActiveAt: Date.now(),
        frozen: false,
        openPopups: new Set(),
      };
      this.tabs.set(state.id, tab);
      workspace.state.tabs.push(state);
      const activation = show
        ? this.activateTab(tab, preserveForeground, initiatingChatId, explicitInitiator)
        : undefined;
      view.setBounds({ x: 0, y: 0, width: state.viewport.width, height: state.viewport.height });
      this.hide(tab);
      this.observe(tab);
      view.webContents.setZoomFactor(state.zoom);
      this.emit(workspaceId);
      const showChatId = resolveBrowserShowChatId(initiatingChatId, presentationChatId);
      if (show && !tab.state.floating && (!activation?.preserveForeground || showChatId)) {
        this.emit(workspaceId, {
          type: "show",
          workspaceId,
          tabId: state.id,
          presentationChatId: showChatId,
        });
      }
      try {
        this.beginPreviewNavigation(tab, normalized);
      } catch (error) {
        this.close(tab);
        throw error;
      }
      tab.initialLoad = view.webContents
        .loadURL(normalized)
        .then(() => {
          if (!tab.closing && view.webContents.getURL() === normalized)
            return this.applyEmulation(tab);
        })
        .catch((error) => {
          if (
            !tab.closing &&
            !String(error).includes("ERR_ABORTED") &&
            (view.webContents.getURL() === normalized || view.webContents.getURL() === "")
          ) {
            state.error = String(error);
            this.emit(workspaceId);
          }
          throw error;
        });
      void tab.initialLoad.catch(() => {});
      return tab;
    };
    return profileId === "incognito"
      ? this.privateSession.open(open)
      : open(this.browserSession(profileId));
  }

  private detach(tab: LiveTab): void {
    if (tab.attached && !tab.attached.isDestroyed()) {
      try {
        tab.attached.contentView.removeChildView(tab.view);
      } catch {
        /* Already removed. */
      }
    }
    tab.attached = undefined;
  }
  private hide(tab: LiveTab): void {
    if (tab.visible) tab.lastActiveAt = Date.now();
    tab.visible = false;
    tab.presentedByChatId = undefined;
    tab.state.visible = false;
    tab.view.setVisible(false);
    if (process.platform !== "linux" && tab.activeHosts === 0) {
      this.detach(tab);
      return;
    }
    // Linux capturePage needs a native host even for inactive tabs and overlays.
    // An invisible child keeps its capture surface without receiving user input.
    if (tab.attached && !tab.attached.isDestroyed()) return;
    this.detach(tab);
    let window: BrowserWindow;
    try {
      window = this.mainWindow(tab.state.workspaceId);
    } catch {
      // Closing the owning window must not turn a hide request into a new window.
      return;
    }
    window.contentView.addChildView(tab.view);
    tab.attached = window;
  }
  /**
   * macOS takes a hidden tab out of its window, where its page gets no frames:
   * an animation-frame wait never ends, and a page loaded there has nothing to
   * capture. While an action or capture runs, the tab is hosted as Linux always
   * hosts it, an invisible child of its window, and taken out again after.
   */
  private hostWhileActive(tab: LiveTab): () => void {
    if (process.platform === "linux") return () => {};
    tab.activeHosts += 1;
    if (!tab.visible && !tab.attached && !tab.closing) {
      try {
        const window = this.mainWindow(tab.state.workspaceId);
        window.contentView.addChildView(tab.view);
        tab.attached = window;
      } catch {
        // No window to host it: the action runs as it would have.
      }
    }
    let released = false;
    return () => {
      if (released) return;
      released = true;
      tab.activeHosts -= 1;
      if (tab.activeHosts === 0 && !tab.visible) this.detach(tab);
    };
  }
  private present(
    tab: LiveTab,
    visible: boolean,
    bounds?: BrowserBounds,
    presentingChatId?: string,
  ): void {
    if (bounds) tab.bounds = boundedBounds(bounds);
    if (!visible || !tab.bounds) {
      this.hide(tab);
      return;
    }
    const window = this.mainWindow(tab.state.workspaceId);
    if (tab.attached !== window) this.detach(tab);
    for (const candidate of this.tabs.values())
      if (candidate !== tab && candidate.visible && candidate.attached === window)
        this.hide(candidate);
    const scale = window.webContents.getZoomFactor();
    const area = window.getContentBounds();
    const b = tab.bounds;
    const x = Math.max(0, Math.round(b.x * scale));
    const y = Math.max(0, Math.round(b.y * scale));
    const width = Math.max(1, Math.min(Math.round(b.width * scale), area.width - x));
    const height = Math.max(1, Math.min(Math.round(b.height * scale), area.height - y));
    tab.view.setBounds({ x, y, width, height });
    tab.view.setVisible(true);
    // A bounds update on an already presented guest must preserve focus and its compositor.
    if (!tab.visible || tab.attached !== window) window.contentView.addChildView(tab.view);
    tab.attached = window;
    tab.visible = true;
    tab.presentedByChatId = presentingChatId;
    tab.state.visible = true;
    tab.lastActiveAt = Date.now();
    void this.thawTab(tab)
      .then(() => this.applyEmulation(tab))
      .catch(() => {});
  }
  private close(tab: LiveTab): void {
    if (tab.closing) return;
    if (tab.grab) void this.stopGrab(tab, "closed");
    tab.closing = true;
    this.unwatchHeldFields(tab);
    this.finishPreviewNavigation(tab);
    browserFileService.releaseConsumer(tab.state.id);
    tab.queue.interrupt();
    tab.backgroundThrottling.reset();
    this.detach(tab);
    this.endPictureInPicture(tab);
    this.cancelCrashRecovery(tab);
    if (tab.pip && !tab.pip.isDestroyed()) tab.pip.destroy();
    if (tab.recording) {
      clearTimeout(tab.recording.stopTimer);
      if (!tab.recording.recorder.isDestroyed()) tab.recording.recorder.destroy();
      tab.recording.release();
    }
    if (tab.pendingRecorder && !tab.pendingRecorder.isDestroyed()) tab.pendingRecorder.destroy();
    const wc = tab.view.webContents;
    if (!wc.isDestroyed()) {
      tab.networkEnabled = false;
      if (wc.debugger.isAttached()) wc.debugger.detach();
      wc.close({ waitForBeforeUnload: false });
    }
    this.tabs.delete(tab.state.id);
    const workspace = this.workspaces.get(tab.state.workspaceId);
    if (workspace) {
      workspace.state.tabs = workspace.state.tabs.filter((t) => t.id !== tab.state.id);
      const selectedByChat = pruneRememberedBrowserTab(
        workspace.state.selectedTabIdByChat,
        tab.state.id,
      );
      if (selectedByChat) workspace.state.selectedTabIdByChat = selectedByChat;
      else delete workspace.state.selectedTabIdByChat;
      if (workspace.state.activeTabId === tab.state.id) {
        workspace.state.activeTabId =
          workspace.state.tabs[workspace.state.tabs.length - 1]?.id ?? null;
        const replacement = workspace.state.activeTabId
          ? this.tabs.get(workspace.state.activeTabId)
          : undefined;
        const sleepingReplacement =
          !replacement && workspace.state.activeTabId
            ? this.sleepingTabs.get(workspace.state.activeTabId)
            : undefined;
        const target = replacement ?? sleepingReplacement;
        if (
          tab.state.floating &&
          target &&
          (!tab.state.presentationChatId ||
            !target.state.presentationChatId ||
            tab.state.presentationChatId === target.state.presentationChatId)
        ) {
          if (replacement) this.floating(replacement, true, false);
          else if (sleepingReplacement) sleepingReplacement.state.floating = true;
        }
      }
      this.emit(tab.state.workspaceId);
    }
    // A Bot's profile (or one being deleted) is not in the person's list.
    if (
      this.profiles.find((profile) => profile.id === tab.state.profileId)?.kind === "incognito" &&
      ![...this.tabs.values(), ...this.sleepingTabs.values()].some(
        (t) => t.state.profileId === tab.state.profileId,
      )
    ) {
      this.privateSession.clear();
    }
  }
  closeForWebContents(id: number): void {
    for (const [workspaceId, workspace] of this.workspaces)
      if (workspace.owner?.id === id) {
        this.cancelFileAcquisitions(workspaceId);
        for (const tab of [...this.tabs.values()])
          if (tab.state.workspaceId === workspaceId) this.close(tab);
        for (const sleeping of [...this.sleepingTabs.values()])
          if (sleeping.state.workspaceId === workspaceId) this.closeSleepingTab(sleeping);
        workspace.removeOwner?.();
        workspace.removeOwner = undefined;
        workspace.owner = undefined;
        workspace.presentationIntent = undefined;
        void browserFileService.closeForWorkspace(workspaceId).catch(() => {});
        // Nothing left to show a reopened window: the next use builds a fresh entry.
        if (
          !workspace.state.tabs.length &&
          !workspace.state.history.length &&
          !workspace.state.servers.length
        )
          this.workspaces.delete(workspaceId);
      }
  }
  closeForWorkspace(workspaceId: string): void {
    this.cancelFileAcquisitions(workspaceId);
    for (const tab of [...this.tabs.values()])
      if (tab.state.workspaceId === workspaceId) this.close(tab);
    for (const sleeping of [...this.sleepingTabs.values()])
      if (sleeping.state.workspaceId === workspaceId) this.closeSleepingTab(sleeping);
    const workspace = this.workspaces.get(workspaceId);
    workspace?.removeOwner?.();
    this.workspaces.delete(workspaceId);
    this.terminalTails.delete(workspaceId);
    this.terminalServers.delete(workspaceId);
    void browserFileService.closeForWorkspace(workspaceId).catch(() => {});
  }
  async shutdown(): Promise<void> {
    this.idleLifecycle.stop();
    for (const workspaceId of this.agentFileAcquisitions.keys())
      this.cancelFileAcquisitions(workspaceId);
    for (const tab of [...this.tabs.values()]) this.close(tab);
    for (const sleeping of [...this.sleepingTabs.values()]) this.closeSleepingTab(sleeping);
    await this.persistence;
    await browserFileService.shutdown();
  }

  private async send<T = Record<string, unknown>>(
    tab: LiveTab,
    method: string,
    params: Record<string, unknown> = {},
    signal?: AbortSignal,
  ): Promise<T> {
    const cleanup =
      (method === "Input.dispatchKeyEvent" && params.type === "keyUp") ||
      (method === "Input.dispatchMouseEvent" && params.type === "mouseReleased") ||
      method === "Page.stopScreencast";
    const signals = cleanup
      ? []
      : [signal, tab.queue.signal].filter((candidate): candidate is AbortSignal =>
          Boolean(candidate),
        );
    const effectiveSignal = signals.length ? AbortSignal.any(signals) : undefined;
    browserAbort(effectiveSignal);
    const wc = tab.view.webContents;
    if (wc.isDestroyed()) throw new Error("The browser tab was closed.");
    if (wc.isDevToolsOpened())
      throw new Error("Close this tab's DevTools before using browser automation.");
    if (!wc.debugger.isAttached()) {
      tab.networkEnabled = false;
      wc.debugger.attach("1.3");
    }
    // Keyboard/generic echoes require Blink's debugger marker; specialized
    // mouse events use bounded matching. No exemption outlives pending dispatch.
    const expected: LiveTab["expectedInputs"][number] | undefined =
      method === "Input.dispatchKeyEvent"
        ? {
            type: String(params.type),
            key: String(params.key),
            modifiers: Number(params.modifiers ?? 0),
            expires: Date.now() + 500,
          }
        : method === "Input.dispatchMouseEvent" && params.type !== "mouseMoved"
          ? {
              type:
                params.type === "mousePressed"
                  ? "mouseDown"
                  : params.type === "mouseReleased"
                    ? "mouseUp"
                    : String(params.type),
              ...(params.type === "mousePressed" || params.type === "mouseReleased"
                ? { button: String(params.button ?? "left") }
                : {}),
              expires: Date.now() + 500,
            }
          : undefined;
    if (expected) tab.expectedInputs.push(expected);
    try {
      return await browserDeadline(
        wc.debugger.sendCommand(method, params),
        15_000,
        effectiveSignal,
      );
    } catch (error) {
      if (
        (effectiveSignal?.aborted ||
          (error instanceof Error && /timed out/i.test(error.message))) &&
        method === "Runtime.evaluate" &&
        wc.debugger.isAttached()
      )
        void wc.debugger.sendCommand("Runtime.terminateExecution").catch(() => {});
      throw error;
    } finally {
      // Failed/no-echo dispatches must not leave a 500ms exemption for real input.
      if (expected) tab.expectedInputs = tab.expectedInputs.filter((entry) => entry !== expected);
    }
  }
  private async evaluate<T = unknown>(
    tab: LiveTab,
    expression: string,
    signal?: AbortSignal,
    isolated = false,
    awaitPromise = true,
    returnByValue = true,
  ): Promise<T> {
    let contextId: number | undefined;
    if (isolated) {
      contextId = tab.contextId;
      if (!contextId) {
        const tree = await this.send<{ frameTree: { frame: { id: string; loaderId?: string } } }>(
          tab,
          "Page.getFrameTree",
          {},
          signal,
        );
        const frame = tree.frameTree.frame;
        const world = await this.send<{ executionContextId?: unknown }>(
          tab,
          "Page.createIsolatedWorld",
          {
            frameId: frame.id,
            worldName: "aiden-browser",
            grantUniveralAccess: false,
          },
          signal,
        );
        if (
          typeof world.executionContextId !== "number" ||
          !Number.isSafeInteger(world.executionContextId) ||
          world.executionContextId <= 0
        )
          throw new Error("The browser isolated context is unavailable.");
        contextId = world.executionContextId;
        await this.send(
          tab,
          "Runtime.evaluate",
          {
            expression: `(() => { const module = {exports:{}}; ${playwrightInjectedSource}\n globalThis.__aidenPlaywright = new (module.exports.InjectedScript())(globalThis, ${JSON.stringify(PLAYWRIGHT_OPTIONS)}); })()`,
            contextId,
            returnByValue: true,
          },
          signal,
        );
        const current = (
          await this.send<{ frameTree: { frame: { id: string; loaderId?: string } } }>(
            tab,
            "Page.getFrameTree",
            {},
            signal,
          )
        ).frameTree.frame;
        // Native commit events may be delivered after getFrameTree already
        // observed that document. Compare Chromium's document identity itself.
        if (current.id !== frame.id || current.loaderId !== frame.loaderId)
          throw new Error("The browser page changed before isolated evaluation. Try again.");
        // Publish only a fully initialized context for this same document.
        // Never re-read a cache navigation may have cleared during an await.
        tab.contextId = contextId;
      }
    }
    const result = await this.send<{
      exceptionDetails?: { text?: string; exception?: { description?: string } };
      result?: { value?: T };
    }>(
      tab,
      "Runtime.evaluate",
      { expression, contextId, awaitPromise, returnByValue, userGesture: true },
      signal,
    );
    if (result.exceptionDetails)
      throw new Error(
        String(
          result.exceptionDetails.exception?.description ?? result.exceptionDetails.text,
        ).slice(0, 4_000),
      );
    return (returnByValue ? result.result?.value : result.result) as T;
  }
  private presentationViewport(tab: LiveTab): BrowserTab["viewport"] {
    return tab.state.floating && tab.state.viewport.mode === "fill" && tab.floatingViewport
      ? tab.floatingViewport
      : tab.state.viewport;
  }
  private async applyEmulation(tab: LiveTab): Promise<void> {
    // Taken before any await: a later pass or float transition supersedes this measurement.
    const pass = tab.fillMeasurements.begin();
    const viewport = this.presentationViewport(tab);
    if (viewport.mode === "responsive")
      await this.send(tab, "Emulation.setDeviceMetricsOverride", {
        width: viewport.width,
        height: viewport.height,
        deviceScaleFactor: 1,
        mobile: false,
        // The native slot owns the visible surface; emulation changes page layout
        // without resizing Chromium's compositor beyond the WebContentsView.
        dontSetVisibleSize: true,
        scale: Math.min(
          1,
          tab.view.getBounds().width / viewport.width,
          tab.view.getBounds().height / viewport.height,
        ),
      });
    else await this.send(tab, "Emulation.clearDeviceMetricsOverride");
    await this.send(tab, "Emulation.setEmulatedMedia", {
      features:
        tab.state.appearance === "system"
          ? []
          : [{ name: "prefers-color-scheme", value: tab.state.appearance }],
    });
    if (viewport.mode === "fill")
      tab.fillMeasurements.store(
        pass,
        tab.state.viewport,
        await this.evaluate(tab, "({width:innerWidth,height:innerHeight})", undefined, true),
      );
  }
  private async capture(
    tab: LiveTab,
    fullPage = false,
    bounds?: BrowserBounds,
    signal?: AbortSignal,
  ): Promise<BrowserImage> {
    await this.thawTab(tab, signal);
    const release = tab.backgroundThrottling.acquire(signal);
    const unhost = this.hostWhileActive(tab);
    try {
      return await this.capturePage(tab, fullPage, bounds, signal);
    } finally {
      unhost();
      release();
    }
  }
  private async capturePage(
    tab: LiveTab,
    fullPage: boolean,
    bounds?: BrowserBounds,
    signal?: AbortSignal,
  ): Promise<BrowserImage> {
    if (fullPage) {
      const metrics = await this.send<{
        cssContentSize?: { width: number; height: number };
        contentSize: { width: number; height: number };
      }>(tab, "Page.getLayoutMetrics", {}, signal);
      const size = metrics.cssContentSize ?? metrics.contentSize;
      if (size.width * size.height > 32_000_000)
        throw new Error("The full page is too large to capture. Capture the viewport or a region.");
      const screenshot = await this.send<{ data: string }>(
        tab,
        "Page.captureScreenshot",
        {
          format: "png",
          captureBeyondViewport: true,
          clip: { x: 0, y: 0, width: size.width, height: size.height, scale: 1 },
        },
        signal,
      );
      return {
        data: screenshot.data,
        mimeType: "image/png",
        width: size.width,
        height: size.height,
      };
    }
    let failure: unknown;
    const region = bounds && boundedBounds(bounds);
    // Read the size in Aiden's isolated world so page-defined viewport globals can't skew crops.
    const measured = region
      ? await this.evaluate(tab, "({width:innerWidth,height:innerHeight})", signal, true)
      : undefined;
    // Read the slot, viewport and zoom after that await so a resize during it cannot skew the crop.
    const viewport = this.presentationViewport(tab);
    const pageBounds = browserPageCaptureBounds(tab.view.getBounds(), viewport);
    const captureBounds = region
      ? browserCropBounds(
          region,
          pageBounds,
          viewport.mode,
          tab.view.webContents.getZoomFactor(),
          measured,
        )
      : pageBounds;
    for (let attempt = 0; attempt < 3; attempt += 1) {
      try {
        let image = await browserDeadline(
          tab.view.webContents.capturePage(captureBounds),
          1_200,
          signal,
        );
        if (image.isEmpty()) throw new Error("The browser page has not rendered yet.");
        if (!bounds && image.getSize().width > 1_280) image = image.resize({ width: 1_280 });
        const bytes = image.toPNG();
        if (bytes.length > MAX_CAPTURE_BYTES) throw new Error("Browser capture is too large.");
        return { data: bytes.toString("base64"), mimeType: "image/png", ...image.getSize() };
      } catch (error) {
        failure = error;
        browserAbort(signal);
        if (attempt < 2) await new Promise((resolve) => setTimeout(resolve, 120));
      }
    }
    throw failure;
  }
  private async ensureNetworkEnabled(tab: LiveTab, signal?: AbortSignal): Promise<void> {
    if (tab.networkEnabled) return;
    await this.send(tab, "Network.enable", {}, signal);
    tab.networkEnabled = true;
  }
  private async snapshot(
    tab: LiveTab,
    includeImage: boolean,
    signal?: AbortSignal,
    includeAllElements = false,
    preservedSelectors: BrowserStylePreview[] = [],
    credentialBoundary = false,
  ): Promise<BrowserSnapshot> {
    const generation = ++tab.referenceGeneration;
    await this.ensureNetworkEnabled(tab, signal);
    // A field the tab remembers as a password field is marked first, so the
    // element locators, generated in a Bot's view of the page, treat it as one.
    if (credentialBoundary) await this.recallSensitiveFields(tab, signal);
    const data = await this.evaluate<{
      text: string;
      elements: BrowserElement[];
      width: number;
      height: number;
    }>(
      tab,
      `(() => {
      const visible = e => { const r=e.getBoundingClientRect(); const s=getComputedStyle(e); return r.width>0&&r.height>0&&s.visibility!=="hidden"&&s.display!=="none"; };
      const all=[]; const walk=root=>{ for(const e of root.querySelectorAll("*")){ if((${includeAllElements ? "!e.matches('html,body,script,style,link,meta')" : "e.matches('a[href],button,input,textarea,select,[role],[tabindex]')"})&&visible(e)) all.push(e); if(e.shadowRoot) walk(e.shadowRoot); if(all.length>=200) break; } }; walk(document);
      globalThis.__aidenElements = all.slice(0,200);
      const preserved=${JSON.stringify(preservedSelectors.map(({ ref, selector }) => ({ ref, selector })))}.map(input=>({...input,element:globalThis.__aidenPlaywright.querySelector(globalThis.__aidenPlaywright.parseSelector(input.selector),document,false)}));
      const generated=${credentialBoundary ? browserBoundarySelectorsExpression("globalThis.__aidenElements") : "undefined"};
      const elements=globalThis.__aidenElements.map((e,i)=> { const r=e.getBoundingClientRect(); const original=preserved.find(input=>input.element===e);const selector=original?.selector??(generated?generated[i]:globalThis.__aidenPlaywright.generateSelectorSimple(e,{})); const attrs={}; for(const name of ['aria-label','placeholder','type','name','autocomplete','href','data-testid']) if(e.hasAttribute(name)) attrs[name]=e.getAttribute(name).slice(0,500); if(${includeAllElements}) {const style=getComputedStyle(e);for(const name of ['font-family','font-size','font-weight','line-height','color','background-color','opacity','border-radius','border-color','border-width','border-style','width','height','padding','margin','gap'])attrs['style:'+name]=style.getPropertyValue(name);} return {ref:original?.ref??${JSON.stringify(String(generation))}+'-'+i,tag:e.tagName.toLowerCase(),role:e.getAttribute('role')||undefined,text:(e.getAttribute('aria-label')||e.innerText||e.getAttribute('placeholder')||'').slice(0,500),selector,bounds:{x:r.x,y:r.y,width:r.width,height:r.height},attributes:attrs}; });
      return {text:(document.body?.innerText||'').slice(0,20000),elements,width:innerWidth,height:innerHeight};
    })()`,
      signal,
      true,
    );
    tab.refs = new Map(
      (data.elements as BrowserElement[]).map((element, index) => [
        element.ref,
        `globalThis.__aidenElements?.[${index}]`,
      ]),
    );
    const snapshot: BrowserSnapshot = {
      tab: clone(tab.state),
      text: data.text,
      elements: data.elements,
      diagnostics: clone(tab.diagnostics),
    };
    snapshot.tab.viewport.width = data.width;
    snapshot.tab.viewport.height = data.height;
    let sensitive = new Set<number>();
    const processId = tab.view.webContents.getProcessId();
    const remembered = tab.sensitiveFields.of(processId);
    if (includeImage && credentialBoundary) {
      const masked = await this.maskedCapture(tab, signal, remembered);
      sensitive = new Set(masked.sensitive);
      if ("image" in masked) {
        snapshot.image = masked.image;
        if (masked.masked > 0) snapshot.imageNote = BROWSER_IMAGE_MASKED_NOTE;
      } else snapshot.imageNote = masked.omitted;
    } else if (includeImage) snapshot.image = await this.capture(tab, false, undefined, signal);
    const accessibilityTree = await this.send<{ nodes?: unknown[] }>(
      tab,
      "Accessibility.getFullAXTree",
      {},
      signal,
    );
    Object.assign(snapshot, {
      accessibilityTree: { nodes: accessibilityTree.nodes?.slice(0, 1_000) },
      networkEntries: clone(tab.network),
      actionTimeline: clone(tab.timeline),
    });
    if (!credentialBoundary) return browserRedactPreviewUrls(snapshot);
    // Fields read after the accessibility tree cover any that appeared during
    // capture, and the same read says which names could include what they hold.
    let reach: SensitiveFieldReach;
    try {
      reach = await scanSensitiveFieldReach(this.cdpPort(tab, signal), remembered, sensitive);
    } finally {
      await this.send(tab, "DOM.disable", {}, signal).catch(() => {});
    }
    this.rememberSensitiveFields(tab, processId, reach.sensitive);
    return browserRedactPreviewUrls(scrubBrowserSnapshot(snapshot, reach));
  }
  /** Remember fields read in renderer process `processId`, unless the tab has moved to another since. */
  private rememberSensitiveFields(tab: LiveTab, processId: number, ids: Iterable<number>): void {
    const wc = tab.view.webContents;
    if (!wc.isDestroyed() && wc.getProcessId() === processId)
      tab.sensitiveFields.remember(processId, ids);
  }
  private heldFieldDocument(tab: LiveTab): string {
    const wc = tab.view.webContents;
    return `${tab.navigationSequence}:${tab.committedNavigation}:${wc.isDestroyed() ? "closed" : wc.getProcessId()}`;
  }
  private assertHeldFieldsObserved(tab: LiveTab): void {
    if (tab.heldFieldObservationLost) throw new Error(HELD_FIELDS_UNOBSERVED);
  }
  /**
   * Read the page's sensitive fields into the tab's memory. With `mark`, a
   * field only memory knows (a password field the page turned into plain
   * text) is marked in Aiden's isolated world, so the typing guard, the field
   * probe and a Bot's locators (a wait, a click, type or scroll target, the
   * snapshot's generated locators) treat it as what it was. Called before
   * each of them.
   */
  private async recallSensitiveFields(
    tab: LiveTab,
    signal?: AbortSignal,
    mark = true,
  ): Promise<void> {
    if (mark) this.assertHeldFieldsObserved(tab);
    const wc = tab.view.webContents;
    if (wc.isDestroyed()) return;
    const processId = wc.getProcessId();
    try {
      const scan = await scanSensitiveFields(
        this.cdpPort(tab, signal),
        tab.sensitiveFields.of(processId),
      );
      if (mark) this.assertHeldFieldsObserved(tab);
      this.rememberSensitiveFields(tab, processId, scan.sensitive);
      if (!mark || scan.recalled.length === 0) return;
      await this.evaluate(tab, "0", signal, true);
      const executionContextId = tab.contextId;
      for (const backendNodeId of scan.recalled) {
        // A field that left the page since has nothing to mark.
        const resolved = await this.send<{ object?: { objectId?: string } }>(
          tab,
          "DOM.resolveNode",
          { backendNodeId, executionContextId, objectGroup: "aiden-recall" },
          signal,
        ).catch(() => undefined);
        const objectId = resolved?.object?.objectId;
        if (typeof objectId === "string")
          await this.send(
            tab,
            "Runtime.callFunctionOn",
            { objectId, functionDeclaration: BROWSER_RECALL_FIELD_FUNCTION, returnByValue: true },
            signal,
          );
      }
      await this.send(
        tab,
        "Runtime.releaseObjectGroup",
        { objectGroup: "aiden-recall" },
        signal,
      ).catch(() => {});
    } finally {
      await this.send(tab, "DOM.disable", {}, signal).catch(() => {});
    }
  }
  /**
   * While the person holds a tab, read its fields every so often, so a field
   * they turn into plain text ("show password") after it loaded stays covered
   * once the Bot has the tab back. A slow read waits longer before the next,
   * so each page the person opens is also read as soon as it is ready: a page
   * that loads during that wait would otherwise have its field shown unseen.
   */
  private watchHeldFields(tab: LiveTab): void {
    if (tab.heldFieldWatch) return;
    let reading = false,
      readAgain = false;
    const read = async () => {
      if (reading) {
        readAgain = true;
        return;
      }
      reading = true;
      clearTimeout(watch.timer);
      const started = Date.now();
      const revision = watch.revision,
        document = this.heldFieldDocument(tab);
      try {
        await this.recallSensitiveFields(tab, undefined, false);
        if (
          tab.heldFieldWatch === watch &&
          revision === watch.revision &&
          !tab.view.webContents.isDestroyed() &&
          !tab.view.webContents.isLoading() &&
          document === this.heldFieldDocument(tab)
        )
          watch.observedDocument = document;
      } catch {
        /* An unread document remains unobserved. */
      }
      reading = false;
      if (tab.heldFieldWatch !== watch) return;
      if (!tab.hold || tab.closing || tab.view.webContents.isDestroyed()) {
        tab.heldFieldWatch = undefined;
        return;
      }
      if (readAgain) {
        readAgain = false;
        void read();
        return;
      }
      watch.timer = setTimeout(
        () => void read(),
        Math.max(HELD_FIELD_SCAN_MS, 20 * (Date.now() - started)),
      );
    };
    const watch: NonNullable<LiveTab["heldFieldWatch"]> = {
      revision: 0,
      read: () => void read(),
      invalidate() {
        watch.revision += 1;
        watch.observedDocument = undefined;
      },
    };
    tab.heldFieldWatch = watch;
    watch.read();
  }
  private unwatchHeldFields(tab: LiveTab): void {
    if (tab.heldFieldWatch?.timer) clearTimeout(tab.heldFieldWatch.timer);
    tab.heldFieldWatch = undefined;
  }
  private cdpPort(tab: LiveTab, signal?: AbortSignal) {
    return {
      call: (method: string, params?: Record<string, unknown>) =>
        this.send(tab, method, params ?? {}, signal),
    };
  }
  /** A capture with every password, code and card field painted over, or why there is none. */
  private async maskedCapture(
    tab: LiveTab,
    signal: AbortSignal | undefined,
    remembered: ReadonlySet<number>,
  ) {
    return maskBrowserSnapshotImage({
      cdp: this.cdpPort(tab, signal),
      remembered,
      viewport: async (): Promise<BoundaryViewport> => {
        const measured = await this.evaluate<{
          width?: unknown;
          height?: unknown;
          scale?: unknown;
          scrollX?: unknown;
          scrollY?: unknown;
        }>(
          tab,
          "({width:innerWidth,height:innerHeight,scale:globalThis.visualViewport?visualViewport.scale:1,scrollX,scrollY})",
          signal,
          true,
        );
        return {
          width: Number(measured?.width),
          height: Number(measured?.height),
          scale: Number(measured?.scale),
          scrollX: Number(measured?.scrollX),
          scrollY: Number(measured?.scrollY),
        };
      },
      documentRevision: () => `${tab.navigationSequence}:${tab.committedNavigation}`,
      capture: () => this.capture(tab, false, undefined, signal),
      decode: (image) => {
        const decoded = nativeImage.createFromBuffer(Buffer.from(image.data, "base64"));
        const size = decoded.getSize();
        return { width: size.width, height: size.height, data: decoded.toBitmap() };
      },
      encode: (bitmap) => {
        const painted = nativeImage.createFromBitmap(
          Buffer.from(bitmap.data.buffer, bitmap.data.byteOffset, bitmap.data.byteLength),
          {
            width: bitmap.width,
            height: bitmap.height,
          },
        );
        return {
          data: painted.toPNG().toString("base64"),
          mimeType: "image/png",
          width: bitmap.width,
          height: bitmap.height,
        };
      },
    });
  }
  /** `boundary`: a Bot's locator, resolved so password, code and card fields' text can't decide the match. */
  private target(
    tab: LiveTab,
    command: { ref?: string; selector?: string; locator?: string },
    boundary = false,
  ): string {
    if ([command.ref, command.selector, command.locator].filter((v) => v !== undefined).length > 1)
      throw new Error("Provide exactly one element reference, selector, or locator.");
    if (command.ref) {
      const ref = tab.refs.get(command.ref);
      if (!ref) throw new Error("This element reference is stale. Take a new snapshot.");
      return ref;
    }
    const locator = command.locator ?? command.selector;
    if (locator && boundary)
      return browserBoundaryLocatorExpression(text(locator, "selector", 4_000));
    if (locator)
      return `globalThis.__aidenPlaywright.querySelector(globalThis.__aidenPlaywright.parseSelector(${JSON.stringify(text(locator, "selector", 4_000))}),document,true)`;
    return "document.activeElement";
  }
  private async elementPoint(
    tab: LiveTab,
    command: { ref?: string; selector?: string; locator?: string; timeoutMs?: number },
    signal?: AbortSignal,
    pinClickTarget = false,
    boundary = false,
  ): Promise<{ x: number; y: number }> {
    const target = this.target(tab, command, boundary);
    // Before a Bot's locator runs, as before it types: see `recallSensitiveFields`.
    if (boundary && !command.ref) await this.recallSensitiveFields(tab, signal);
    const end =
      Date.now() + browserBoundedNumber(command.timeoutMs ?? 15000, 1, 60000, "Action timeout");
    let failure: unknown;
    while (Date.now() < end) {
      browserAbort(signal);
      browserAbort(tab.queue.signal);
      try {
        return await this.evaluate(
          tab,
          `(() => { const e=${target}; if(!e||!e.isConnected) throw new Error('Element no longer exists; take a new snapshot.'); const injected=globalThis.__aidenPlaywright; if(!injected.elementState(e,'visible').matches||!injected.elementState(e,'enabled').matches) throw new Error('Element is hidden or disabled.'); e.scrollIntoView({block:'center',inline:'center'}); const r=e.getBoundingClientRect(); const x=r.x+r.width/2,y=r.y+r.height/2; const hit=injected.expectHitTarget({x,y},e); if(hit!=='done') throw new Error(${boundary ? JSON.stringify(BROWSER_COVERED_TARGET) : "'Another element covers the target: '+(hit.hitTargetDescription||'')"}); ${pinClickTarget ? "globalThis.__aidenClickTarget=e;" : ""} return {x,y}; })()`,
          signal,
          true,
        );
      } catch (error) {
        failure = error;
        browserAbort(signal);
        browserAbort(tab.queue.signal);
        const refused = boundaryRefusalOf(error);
        if (refused !== error) throw refused;
        if (
          error instanceof Error &&
          (/strict mode violation|parsing selector|unknown engine|invalid selector/i.test(
            error.message,
          ) ||
            command.ref)
        )
          throw error;
        await new Promise((resolve) => setTimeout(resolve, 100));
      }
    }
    throw failure ?? new Error("Browser target did not become actionable before timeout.");
  }
  private async showAgentCursor(
    tab: LiveTab,
    point: { x: number; y: number },
    signal?: AbortSignal,
  ): Promise<void> {
    if (!tab.state.agentControlling) return;
    browserBoundedNumber(point.x, 0, 8192, "Cursor X");
    browserBoundedNumber(point.y, 0, 8192, "Cursor Y");
    const previous = tab.lastCursor ?? point;
    tab.lastCursor = point;
    const animate = await this.evaluate(
      tab,
      `(()=>{
      globalThis.__aidenCursorElement?.remove();const cursor=document.createElement('div');cursor.setAttribute('aria-hidden','true');cursor.setAttribute('data-aiden-browser-cursor','');
      Object.assign(cursor.style,{position:'fixed',left:'0',top:'0',width:'22px',height:'28px',pointerEvents:'none',zIndex:'2147483647',transform:'translate(${previous.x}px,${previous.y}px)',filter:'drop-shadow(0 1px 2px rgba(0,0,0,.25))'});
      const svg=document.createElementNS('http://www.w3.org/2000/svg','svg');svg.setAttribute('viewBox','0 0 22 28');svg.setAttribute('width','22');svg.setAttribute('height','28');const shape=document.createElementNS('http://www.w3.org/2000/svg','path');shape.setAttribute('d','M2 1 L2 21 L7 16 L11 25 L15 23 L11 14 L19 14 Z');shape.setAttribute('fill','white');shape.setAttribute('stroke','#222');shape.setAttribute('stroke-width','1.5');svg.append(shape);cursor.append(svg);document.documentElement.append(cursor);globalThis.__aidenCursorElement=cursor;
      const animate=!matchMedia('(prefers-reduced-motion: reduce)').matches;cursor.style.transition=animate?'transform 120ms ease-out':'none';requestAnimationFrame(()=>{cursor.style.transform='translate(${point.x}px,${point.y}px)';});return animate;
    })()`,
      signal,
      true,
    );
    if (animate)
      await browserDeadline(new Promise((resolve) => setTimeout(resolve, 120)), 300, signal);
  }
  private async removeAgentCursor(tab: LiveTab): Promise<void> {
    const wc = tab.view.webContents;
    if (!tab.contextId || wc.isDestroyed() || !wc.debugger.isAttached()) return;
    // Cleanup bypasses an interrupted action's signal so user takeover never leaves an overlay behind.
    await browserDeadline(
      wc.debugger.sendCommand("Runtime.evaluate", {
        // Match the isolated world where showAgentCursor stores its element.
        expression:
          "globalThis.__aidenCursorElement?.remove();delete globalThis.__aidenCursorElement;",
        contextId: tab.contextId,
        returnByValue: true,
      }),
      1000,
    ).catch(() => {});
  }

  private async stopClickInterceptor(
    tab: LiveTab,
    contextId: number | undefined,
  ): Promise<unknown> {
    const wc = tab.view.webContents;
    if (!contextId || wc.isDestroyed() || !wc.debugger.isAttached()) return undefined;
    // A cancelled click must never leave an interceptor blocking the person's next input.
    const result = await browserDeadline(
      wc.debugger.sendCommand("Runtime.evaluate", {
        contextId,
        expression:
          "(() => { const guard=globalThis.__aidenClickGuard;delete globalThis.__aidenClickGuard;delete globalThis.__aidenClickTarget;return guard?.stop()??'done'; })()",
        returnByValue: true,
      }),
      1000,
    ).catch(() => undefined);
    return result?.result?.value;
  }

  private validDefaults(input: Partial<BrowserDefaults>): BrowserDefaults {
    return validBrowserDefaults(this.defaults, input, (profileId) => this.profile(profileId));
  }
  private activateTab(
    tab: LiveTab,
    preserveForeground = false,
    initiatingChatId?: string,
    explicitInitiator = false,
  ): BrowserTabActivationPlan {
    tab.lastActiveAt = Date.now();
    const workspace = this.workspace(tab.state.workspaceId);
    const previous = workspace.state.activeTabId
      ? this.tabs.get(workspace.state.activeTabId)
      : undefined;
    const previousSleeping =
      !previous && workspace.state.activeTabId
        ? this.sleepingTabs.get(workspace.state.activeTabId)
        : undefined;
    const plan = planBrowserTabActivation({
      target: { id: tab.state.id, presentationChatId: tab.state.presentationChatId },
      previous: previous
        ? {
            id: previous.state.id,
            visible: previous.visible,
            floating: previous.state.floating,
            presentationChatId: previous.state.presentationChatId,
            presentedByChatId: previous.presentedByChatId,
          }
        : previousSleeping
          ? {
              id: previousSleeping.state.id,
              visible: false,
              floating: previousSleeping.state.floating,
              presentationChatId: previousSleeping.state.presentationChatId,
              presentedByChatId: undefined,
            }
          : undefined,
      initiatingChatId,
      explicitInitiator,
      foregroundIntent: workspace.presentationIntent,
      preserveForeground,
    });
    if (plan.rememberChatSelection) {
      const { chatId, tabId } = plan.rememberChatSelection;
      workspace.state.selectedTabIdByChat = {
        ...workspace.state.selectedTabIdByChat,
        [chatId]: tabId,
      };
      for (const page of workspace.state.tabs) {
        if (page.presentationChatId === chatId) page.selectedInChat = page.id === tabId;
      }
    }
    // The show event tells the initiating chat which page to reveal. A
    // background chat cannot replace the currently visible foreground guest,
    // including an ownerless page or an ownerless reuse target.
    if (plan.preserveForeground) return plan;
    if (previous && previous !== tab) {
      if (previous.grab) void this.stopGrab(previous, "cancelled");
      if (plan.transferFloating) {
        this.floating(previous, false, false);
        this.floating(tab, true, false);
      } else if (plan.hidePrevious) this.hide(previous);
    } else if (previousSleeping && plan.transferFloating) {
      previousSleeping.state.floating = false;
      this.floating(tab, true, false);
    }
    workspace.state.activeTabId = tab.state.id;
    return plan;
  }
  private floating(tab: LiveTab, enabled: boolean, publish = true): void {
    if (tab.state.floating === enabled) return;
    // The renderer supplies bounds for either its sidebar slot or draggable chat overlay.
    // Keep the same sandboxed guest hidden until the destination slot is measured.
    this.hide(tab);
    tab.fillMeasurements.invalidate();
    tab.floatingViewport =
      enabled && tab.state.viewport.mode === "fill"
        ? { ...tab.state.viewport, mode: "responsive" }
        : undefined;
    tab.state.floating = enabled;
    if (publish) this.emit(tab.state.workspaceId);
  }
  /** Stops feeding the Picture in Picture window; the window itself is the caller's. */
  private endPictureInPicture(tab: LiveTab): void {
    if (tab.pipTimer) clearInterval(tab.pipTimer);
    tab.pipTimer = undefined;
    const feed = tab.pipFeed;
    tab.pipFeed = undefined;
    feed?.dispose();
    tab.pipLease?.();
    tab.pipLease = undefined;
    // A recording keeps its own screencast running.
    if (feed && !tab.recording && !tab.closing)
      void this.send(tab, "Page.stopScreencast").catch(() => {});
  }
  private ackScreencastFrame(tab: LiveTab, sessionId: unknown): void {
    const wc = tab.view.webContents;
    if (!wc.isDestroyed() && wc.debugger.isAttached())
      void wc.debugger.sendCommand("Page.screencastFrameAck", { sessionId }).catch(() => {});
  }
  private screencastFrame(tab: LiveTab, params: Record<string, unknown>): void {
    const feed = tab.pipFeed;
    // Picture in Picture alone paces the screencast by holding the ack until
    // it paints; a recording needs every frame, so it acknowledges at once.
    const pipPaces = Boolean(feed) && !tab.recording;
    if (!pipPaces) this.ackScreencastFrame(tab, params.sessionId);
    this.recordFrame(tab, params);
    feed?.push(params.data, params.sessionId as number, pipPaces);
  }
  /**
   * The capture loop Picture in Picture uses on Linux, and falls back to when
   * the tab's debugger is unavailable (DevTools is open): a PNG capture every 250 ms.
   */
  private pipCaptureLoop(
    tab: LiveTab,
    pip: BrowserWindow,
    paint: (source: string) => Promise<unknown>,
  ): void {
    const current = () => tab.pip === pip && !pip.isDestroyed() && !tab.closing;
    let pending = false;
    let lastFrame = "";
    const frame = async () => {
      if (pending || !current()) return;
      // A hidden or minimized preview has no viewer; skip the capture.
      if (lastFrame && (!pip.isVisible() || pip.isMinimized())) return;
      pending = true;
      try {
        const image = await this.capture(tab);
        const source = `data:${image.mimeType};base64,${image.data}`;
        // A static page re-encodes to the same frame; skip the repaint.
        if (current() && source !== lastFrame) {
          await paint(source);
          lastFrame = source;
        }
      } catch {
        /* A cold or navigating page retries on the next frame. */
      } finally {
        pending = false;
      }
    };
    if (tab.pipTimer) clearInterval(tab.pipTimer);
    tab.pipTimer = setInterval(() => void frame(), PIP_FRAME_INTERVAL_MS);
  }
  /** The debugger went away (DevTools opened): keep the preview alive by capturing instead. */
  private pipLostScreencast(tab: LiveTab): void {
    const pip = tab.pip;
    const feed = tab.pipFeed;
    if (!pip || pip.isDestroyed() || !feed || tab.closing) return;
    tab.pipFeed = undefined;
    feed.dispose();
    tab.pipLease?.();
    tab.pipLease = undefined;
    this.pipCaptureLoop(tab, pip, (source) =>
      pip.webContents.executeJavaScript(
        `document.querySelector('img').src=${JSON.stringify(source)}`,
      ),
    );
  }
  private async pictureInPicture(tab: LiveTab, enabled: boolean): Promise<void> {
    this.endPictureInPicture(tab);
    if (tab.pip && !tab.pip.isDestroyed()) tab.pip.destroy();
    tab.pip = undefined;
    tab.state.pictureInPicture = enabled;
    if (!enabled) return;
    const pip = new BrowserWindow({
      width: 480,
      height: 320,
      minWidth: 240,
      minHeight: 160,
      alwaysOnTop: true,
      title: "Browser Picture in Picture",
      autoHideMenuBar: true,
      webPreferences: {
        sandbox: true,
        contextIsolation: true,
        nodeIntegration: false,
        backgroundThrottling: false,
      },
    });
    tab.pip = pip;
    const current = () => tab.pip === pip && !pip.isDestroyed() && !tab.closing;
    pip.once("closed", () => {
      if (tab.pip !== pip) return;
      this.endPictureInPicture(tab);
      tab.pip = undefined;
      tab.state.pictureInPicture = false;
      this.emit(tab.state.workspaceId);
    });
    try {
      await pip.loadURL(
        `data:text/html,${encodeURIComponent('<!doctype html><meta http-equiv="Content-Security-Policy" content="default-src \'none\'; img-src data:; style-src \'unsafe-inline\'"><style>html,body{margin:0;width:100%;height:100%;background:#111}img{width:100%;height:100%;object-fit:contain}</style><img alt="Live browser preview">')}`,
      );
    } catch (error) {
      if (!current()) return;
      pip.destroy();
      throw error;
    }
    if (!current()) return;
    const paint = (source: string) =>
      pip.webContents.executeJavaScript(
        `document.querySelector('img').src=${JSON.stringify(source)}`,
      );
    // A still page sends no screencast frame until it changes; show it now.
    try {
      const image = await this.capture(tab);
      if (current()) await paint(`data:${image.mimeType};base64,${image.data}`);
    } catch {
      /* A cold page shows its first screencast frame instead. */
    }
    if (!current()) return;
    const setPipWindowThrottling = (allowed: boolean) => {
      if (!pip.isDestroyed() && !pip.webContents.isDestroyed()) {
        pip.webContents.setBackgroundThrottling(allowed);
      }
    };
    const syncPipWindowThrottling = () => {
      setPipWindowThrottling(!(current() && pip.isVisible() && !pip.isMinimized()));
    };
    // Linux hosts every tab invisibly for capture; its screencast behind a
    // hidden host window is unverified, so it keeps the capture loop.
    if (process.platform === "linux") {
      pip.on("show", syncPipWindowThrottling);
      pip.on("restore", syncPipWindowThrottling);
      pip.on("hide", syncPipWindowThrottling);
      pip.on("minimize", syncPipWindowThrottling);
      syncPipWindowThrottling();
      this.pipCaptureLoop(tab, pip, paint);
      return;
    }
    // Chromium encodes changed frames off the main thread; this only paints them.
    const feed = new PipFeed({
      paint: async (data) => {
        if (current()) await paint(`data:image/jpeg;base64,${data}`);
      },
      ack: (sessionId) => this.ackScreencastFrame(tab, sessionId),
      viewing: () => current() && pip.isVisible() && !pip.isMinimized(),
    });
    // Keep the page rendering only while the preview is visible and not minimized:
    // releasing both when minimized/hidden lets Electron restore host throttling.
    const lease = new PipSchedulingLease({
      isViewing: () => current() && pip.isVisible() && !pip.isMinimized(),
      acquireTab: () => tab.backgroundThrottling.acquire(),
      acquireHost: () => this.hostWhileActive(tab),
      setWindowBackgroundThrottling: setPipWindowThrottling,
      onResume: () => feed.resume(),
    });
    tab.pipFeed = feed;
    tab.pipLease = () => lease.dispose();
    lease.sync();
    const syncViewing = () => {
      if (tab.pipFeed === feed) lease.sync();
      else syncPipWindowThrottling();
    };
    pip.on("show", syncViewing);
    pip.on("restore", syncViewing);
    pip.on("hide", syncViewing);
    pip.on("minimize", syncViewing);
    // A recording's screencast already feeds the preview.
    if (tab.recording) return;
    try {
      await this.send(tab, "Page.startScreencast", { ...PIP_SCREENCAST });
    } catch {
      if (tab.pipFeed === feed) this.pipLostScreencast(tab);
    }
  }
  private async startRecording(tab: LiveTab, fps: number, signal?: AbortSignal): Promise<void> {
    if (tab.recording) throw new Error("This browser tab is already recording.");
    browserBoundedNumber(fps, 1, 60, "Recording frame rate");
    // A new recording supersedes an unclaimed automatic stop; its file stays on disk.
    tab.autoStopped = undefined;
    const recorder = new BrowserWindow({
      show: false,
      width: 32,
      height: 32,
      webPreferences: {
        sandbox: true,
        contextIsolation: true,
        nodeIntegration: false,
        backgroundThrottling: false,
      },
    });
    // Recording outlives its start command; the recorder owns both leases.
    const releaseThrottling = tab.backgroundThrottling.acquire();
    const releaseHost = this.hostWhileActive(tab);
    const release = () => {
      releaseHost();
      releaseThrottling();
    };
    recorder.once("closed", release);
    tab.pendingRecorder = recorder;
    try {
      await browserDeadline(
        recorder.loadURL(
          `data:text/html,${encodeURIComponent('<!doctype html><meta http-equiv="Content-Security-Policy" content="default-src \'none\'; img-src data: blob:"><canvas></canvas>')}`,
        ),
        15_000,
        signal,
      );
      browserAbort(signal);
      const bounds = tab.view.getBounds();
      let initialImage: BrowserImage | undefined;
      try {
        initialImage = await this.capture(tab, false, undefined, signal);
      } catch {
        browserAbort(signal);
      }
      await browserDeadline(
        recorder.webContents.executeJavaScript(
          `(async () => {
            const canvas=document.querySelector('canvas');
            canvas.width=${Math.max(1, Math.min(1920, bounds.width))};
            canvas.height=${Math.max(1, Math.min(1080, bounds.height))};
            const context=canvas.getContext('2d');
            const stream=canvas.captureStream(${fps});
            const mime=['video/mp4;codecs=avc1.42E01E','video/webm;codecs=vp9','video/webm'].find(type=>MediaRecorder.isTypeSupported(type))||'video/webm';
            const media=new MediaRecorder(stream,{mimeType:mime,videoBitsPerSecond:4000000,...(mime.startsWith('video/mp4')?{videoKeyFrameIntervalDuration:1000}:{})});
            const state=globalThis.__aidenRecording={canvas,media,chunks:[],stream,bytes:0,error:null,type:mime.startsWith('video/mp4')?'video/mp4':'video/webm'};
            media.ondataavailable=e=>{
              if(!e.data.size)return;
              state.bytes+=e.data.size;
              if(state.bytes>${RECORDING_MAX_BYTES}){
                state.error='Recording reached its size limit.';
                if(media.state!=='inactive')media.stop();
              }else state.chunks.push(e.data);
            };
            media.onerror=e=>{state.error=e.error?.message||'The video encoder failed.';};
            state.publish=()=>{
              if(media.state!=='recording')return;
              context.drawImage(canvas,0,0);
              stream.getVideoTracks()[0].requestFrame?.();
            };
            media.start(100);
            context.fillStyle='white';context.fillRect(0,0,canvas.width,canvas.height);
            ${initialImage ? `const initialImage=new Image();initialImage.src=${JSON.stringify(`data:${initialImage.mimeType};base64,${initialImage.data}`)};await initialImage.decode();context.drawImage(initialImage,0,0,canvas.width,canvas.height);` : ""}
            state.publish();
          })()`,
        ),
        5_000,
        signal,
      );
      // Hidden renderers may not composite a changed canvas until explicitly captured.
      // The MP4 muxer writes nothing until a keyframe, so MP4 asks for one each
      // second: the first frame shows up as bytes and the size limit keeps working.
      // Readiness is encoded data, not elapsed time: immediate Stop must yield a video.
      const firstFrameDeadline = Date.now() + 5_000;
      while (true) {
        browserAbort(signal);
        const status = await browserDeadline(
          recorder.webContents.executeJavaScript(
            "(() => { const state=globalThis.__aidenRecording; state.publish(); return {bytes:state.bytes,error:state.error}; })()",
          ),
          1_000,
          signal,
        );
        if (status.error) throw new Error(status.error);
        if (status.bytes > 0) break;
        if (Date.now() >= firstFrameDeadline)
          throw new Error("The browser video encoder did not produce its first frame.");
        await browserDeadline(
          recorder.webContents.capturePage(undefined, { stayHidden: true }),
          1_000,
          signal,
        );
        await browserDeadline(
          new Promise((resolve) => setTimeout(resolve, Math.min(100, 1000 / fps))),
          1_000,
          signal,
        );
      }
      const recording: RecordingSession = {
        id: `recording-${randomUUID()}`,
        started: Date.now(),
        recorder,
        release,
        pending: Promise.resolve(),
        stopTimer: setTimeout(() => {
          const stopped = this.stopRecording(tab);
          stopped.catch(() => {});
          tab.autoStopped = stopped;
        }, 5 * 60_000),
      };
      tab.recording = recording;
      tab.state.recording = true;
      // The recording acknowledges every frame; give back any the preview held.
      tab.pipFeed?.releaseAcks();
      try {
        await this.send(
          tab,
          "Page.startScreencast",
          { format: "jpeg", quality: 80, maxWidth: 1920, maxHeight: 1080, everyNthFrame: 1 },
          signal,
        );
      } catch (error) {
        clearTimeout(recording.stopTimer);
        tab.recording = undefined;
        tab.state.recording = false;
        if (!recorder.isDestroyed()) recorder.destroy();
        release();
        throw error;
      }
      tab.pendingRecorder = undefined;
      this.emit(tab.state.workspaceId);
    } catch (error) {
      tab.pendingRecorder = undefined;
      if (!recorder.isDestroyed()) recorder.destroy();
      release();
      throw error;
    }
  }
  private recordFrame(tab: LiveTab, params: Record<string, unknown>): void {
    const recording = tab.recording;
    if (
      !recording ||
      recording.busy ||
      typeof params.data !== "string" ||
      params.data.length > 8_000_000
    )
      return;
    recording.busy = true;
    recording.pending = recording.pending
      .then(async () => {
        if (recording.recorder.isDestroyed()) return;
        await browserDeadline(
          recording.recorder.webContents.executeJavaScript(
            `(async () => { const state=globalThis.__aidenRecording; const image=new Image(); image.src=${JSON.stringify(`data:image/jpeg;base64,${params.data}`)}; await image.decode(); state.canvas.getContext('2d').drawImage(image,0,0,state.canvas.width,state.canvas.height); state.publish(); })()`,
          ),
          3_000,
        );
      })
      .catch((error) => {
        recording.failed = String(error).slice(0, 200);
      })
      .finally(() => {
        recording.busy = false;
      });
  }
  private async stopRecording(tab: LiveTab): Promise<BrowserRecording> {
    const recording = tab.recording;
    if (!recording) {
      const autoStopped = tab.autoStopped;
      tab.autoStopped = undefined;
      if (autoStopped) return autoStopped;
      throw new Error("This browser tab is not recording.");
    }
    tab.recording = undefined;
    tab.state.recording = false;
    clearTimeout(recording.stopTimer);
    try {
      // An open Picture in Picture keeps the screencast; it paces it from here on.
      if (!tab.pipFeed) await this.send(tab, "Page.stopScreencast").catch(() => {});
      await recording.pending;
      if (recording.failed) throw new Error(recording.failed);
      const encoded: unknown = await browserDeadline(
        recording.recorder.webContents.executeJavaScript(
          `(async () => { const state=globalThis.__aidenRecording; if(state.media.state!=='inactive') await new Promise(resolve=>{state.media.onstop=resolve;state.media.stop();}); for(const track of state.stream.getTracks())track.stop(); if(state.error)throw new Error(state.error); const blob=new Blob(state.chunks,{type:state.type}); const data=await new Promise(resolve=>{const reader=new FileReader();reader.onload=()=>resolve(String(reader.result).split(',')[1]);reader.readAsDataURL(blob);}); return {type:state.type,data}; })()`,
        ),
        15_000,
      );
      const output = (encoded ?? {}) as { type?: unknown; data?: unknown };
      const mimeType =
        output.type === "video/mp4"
          ? "video/mp4"
          : output.type === "video/webm"
            ? "video/webm"
            : undefined;
      const base64 = output.data;
      if (!mimeType || typeof base64 !== "string" || base64.length > RECORDING_MAX_BYTES * 1.4)
        throw new Error("Recording output is invalid or too large.");
      const bytes = Buffer.from(base64, "base64");
      if (bytes.length < 16 || !browserRecordingBytesMatch(bytes, mimeType))
        throw new Error(
          "The browser did not produce a video frame. Wait for the page to render and record again.",
        );
      const folder = browserRecordingsFolder(app.getPath("userData"));
      await fs.mkdir(folder, { recursive: true, mode: 0o700 });
      const target = path.join(folder, `${recording.id}.${browserRecordingExtension(mimeType)}`);
      await fs.writeFile(target, bytes, { mode: 0o600 });
      const result = {
        id: recording.id,
        path: target,
        mimeType,
        durationMs: Date.now() - recording.started,
        sizeBytes: bytes.length,
      };
      return result;
    } finally {
      if (!recording.recorder.isDestroyed()) recording.recorder.destroy();
      recording.release();
      this.emit(tab.state.workspaceId);
    }
  }
  private async startGrab(
    tab: LiveTab,
    accent?: GrabbedElementAccent,
    source: BrowserGrabSource = "toolbar",
  ): Promise<void> {
    const wc = tab.view.webContents;
    if (tab.closing || wc.isDestroyed()) return;
    await this.thawTab(tab);
    // Mutual exclusion with Annotate picker on this tab.
    if (tab.picking) {
      void wc.executeJavaScript("globalThis.__aidenPickerCancel?.()", true).catch(() => {});
    }
    // End any active grab session on this workspace's tabs first.
    for (const candidate of this.tabs.values()) {
      if (candidate.state.workspaceId === tab.state.workspaceId && candidate.grab) {
        await this.stopGrab(candidate, "cancelled");
      }
    }
    const resolvedAccent = resolveGrabAccent(accent);
    const token = Symbol("browser-grab");
    const grabSource: BrowserGrabSource = source === "shortcut" ? "shortcut" : "toolbar";
    const ended = new AbortController();
    tab.grab = {
      token,
      accent: resolvedAccent,
      source: grabSource,
      pageUrl: wc.getURL(),
      ended,
      budget: new BrowserGrabBudget(),
    };

    try {
      // The runtime lives in Grab's isolated world, where the page can't
      // predefine or replace it; only the person's own click produces a grab.
      await this.grabCall(
        tab,
        browserGrabRuntimeScript(browserGrabRuntimeSource),
        BROWSER_GRAB_CALL_TIMEOUT_MS,
        ended.signal,
      );
      if (tab.grab?.token !== token) return;
      // Component names and sources come from the page's own world. They are
      // page-controlled hints, and Grab still works on the DOM without them.
      const inspectorChannel = `aiden-grab-${randomUUID()}`;
      await browserDeadline(
        wc.executeJavaScript(
          browserGrabInspectorScript(browserGrabRuntimeSource, inspectorChannel),
          true,
        ),
        BROWSER_GRAB_CALL_TIMEOUT_MS,
        ended.signal,
      ).catch(() => undefined);
      if (tab.grab?.token !== token) return;
      await this.grabCall(
        tab,
        browserGrabStartScript({ accent: resolvedAccent, inspectorChannel }),
        BROWSER_GRAB_CALL_TIMEOUT_MS,
        ended.signal,
      );
      if (tab.grab?.token !== token) return;
      // Report the session only once the runtime takes clicks. Main reaches the
      // isolated world over its own channel, so page scripts and input sent after
      // `grabbing` turns on can otherwise arrive before the runtime has started.
      tab.state.grabbing = true;
      this.emit(tab.state.workspaceId);
      wc.focus();
      void this.runGrabLoop(tab, token);
    } catch {
      if (tab.grab?.token === token) {
        await this.stopGrab(tab, "cancelled");
      }
    }
  }

  /** Runs `code` in Grab's isolated world, bounded so a page that never answers can't hold a session. */
  private grabCall(
    tab: LiveTab,
    code: string,
    milliseconds: number,
    signal?: AbortSignal,
  ): Promise<unknown> {
    return browserDeadline(
      tab.view.webContents.executeJavaScriptInIsolatedWorld(
        BROWSER_GRAB_WORLD_ID,
        [{ code }],
        false,
      ),
      milliseconds,
      signal,
    );
  }

  private async stopGrab(tab: LiveTab, reason: BrowserGrabEndReason): Promise<void> {
    if (!tab.grab) return;
    tab.grab.ended.abort();
    tab.grab = undefined;
    tab.state.grabbing = false;
    const wc = tab.view.webContents;
    if (!tab.closing && !wc.isDestroyed()) {
      void this.grabCall(tab, "globalThis.__aidenGrabStop?.()", BROWSER_GRAB_CALL_TIMEOUT_MS).catch(
        () => {},
      );
      if ((reason === "picked" || reason === "escape") && wc.isFocused()) {
        const owner = this.workspaces.get(tab.state.workspaceId)?.owner;
        if (owner && !owner.isDestroyed()) {
          const hostWindow = BrowserWindow.getAllWindows().find(
            (w) => !w.isDestroyed() && w.webContents.id === owner.id,
          );
          hostWindow?.webContents.focus();
        }
      }
    }
    this.emit(tab.state.workspaceId);
    this.emit(tab.state.workspaceId, {
      type: "grab-ended",
      workspaceId: tab.state.workspaceId,
      tabId: tab.state.id,
      reason,
    });
  }

  private async captureGrabThumbnail(
    tab: LiveTab,
    boundingBox: GrabbedElementBoundingBox,
    measuredViewport: { width: number; height: number } | undefined,
    domSensitiveRects: readonly CssRect[],
  ): Promise<GrabbedElementThumbnail | undefined> {
    const wc = tab.view.webContents;
    if (tab.closing || wc.isDestroyed()) return undefined;
    const measured =
      measuredViewport ??
      (await wc
        .executeJavaScript("({width:Math.round(innerWidth),height:Math.round(innerHeight)})", true)
        .catch(() => undefined));
    // Read the slot, viewport and zoom after that await so a resize during it cannot skew the crop.
    const presented = this.presentationViewport(tab);
    const pageBounds = browserPageCaptureBounds(tab.view.getBounds(), presented);
    const viewport = browserCaptureCssViewport(
      pageBounds,
      presented.mode,
      wc.getZoomFactor(),
      measured,
    );
    if (!viewport) return undefined;
    const plan = computeGrabCropPlan(boundingBox, viewport, pageBounds);
    if (!plan) return undefined;

    // Fail closed like agent screenshots: no thumbnail unless the protocol scan
    // ran before and after the capture, the document and viewport held still,
    // and every visible frame could be inspected.
    const release = tab.backgroundThrottling.acquire();
    const unhost = this.hostWhileActive(tab);
    try {
      const captured = await captureMaskedGrabThumbnail({
        pageRects: domSensitiveRects,
        devToolsOpen: wc.isDevToolsOpened(),
        scan: () => {
          const pid = wc.mainFrame?.processId;
          const remembered = typeof pid === "number" ? tab.sensitiveFields.of(pid) : undefined;
          return sensitiveFieldBoxes(this.cdpPort(tab), viewport, remembered);
        },
        fence: async () => {
          const measured = (await wc.executeJavaScript(
            "[Math.round(innerWidth),Math.round(innerHeight),globalThis.visualViewport?visualViewport.scale:1,scrollX,scrollY]",
            true,
          )) as unknown;
          // The crop and the field boxes are mapped through `viewport` at scale 1:
          // a page resized or pinch-zoomed since the grab would put them in the
          // wrong place, so refuse it like the screenshot masking boundary does.
          if (
            !Array.isArray(measured) ||
            measured[0] !== viewport.width ||
            measured[1] !== viewport.height ||
            measured[2] !== 1
          ) {
            throw new Error("The page's viewport changed since the grab.");
          }
          return `${tab.navigationSequence}:${tab.committedNavigation}:${JSON.stringify(measured)}`;
        },
        capture: () => browserDeadline(wc.capturePage(plan.captureRect), 1_200),
      });
      if (!captured) return undefined;
      return finalizeGrabThumbnail(captured.image, nativeImage, captured.maskRects, plan.cssCrop);
    } finally {
      unhost();
      release();
    }
  }

  private async runGrabLoop(tab: LiveTab, token: symbol): Promise<void> {
    const wc = tab.view.webContents;
    while (tab.grab?.token === token && !tab.closing && !wc.isDestroyed()) {
      const session = tab.grab;
      let raw: unknown;
      try {
        // Waits for the person's click, but never forever: navigation can drop
        // the pending call, and an idle session ends on its own.
        raw = await this.grabCall(
          tab,
          "globalThis.__aidenGrabNext?.()",
          BROWSER_GRAB_IDLE_TIMEOUT_MS,
          session.ended.signal,
        );
      } catch {
        if (tab.grab?.token === token) await this.stopGrab(tab, "cancelled");
        return;
      }
      if (tab.grab?.token !== token) return;
      if (!raw || typeof raw !== "object" || (raw as { cancelled?: unknown }).cancelled === true) {
        await this.stopGrab(tab, "cancelled");
        return;
      }
      const admission = session.budget.admit();
      const grabPageUrl = tab.grab.pageUrl;

      try {
        const workspace = await configStore
          .getWorkspace(tab.state.workspaceId)
          .catch(() => undefined);
        const sanitized = await sanitizeRawGrabPayload(raw, {
          pageUrl: wc.getURL(),
          grabPageUrl,
          pageTitle: wc.getTitle(),
          workspaceRoot: workspace?.folderPath,
          zoomFactor: tab.state.zoom,
        });
        if (tab.grab?.token !== token) return;

        const thumbnail = await this.captureGrabThumbnail(
          tab,
          sanitized.element.boundingBox,
          sanitized.measuredViewport,
          sanitized.sensitiveRects,
        ).catch(() => undefined);
        if (tab.grab?.token !== token) return;

        const grabSource = tab.grab.source;
        const keepGoing = sanitized.keepActive && admission !== "end";
        // Take clicks again before the chip appears, so a click made as soon as
        // the person sees it is not dropped while the runtime is still paused.
        if (keepGoing) {
          await this.grabCall(
            tab,
            "globalThis.__aidenGrabResume?.()",
            BROWSER_GRAB_CALL_TIMEOUT_MS,
            session.ended.signal,
          );
          if (tab.grab?.token !== token) return;
        }
        reportAnalyticsEvent("browser_element_grabbed", {
          kind: sanitized.element.framework === "dom" ? "dom" : "react",
          source: grabSource,
        });

        this.emit(tab.state.workspaceId, {
          type: "grab",
          workspaceId: tab.state.workspaceId,
          tabId: tab.state.id,
          capture: {
            element: sanitized.element,
            ...(thumbnail ? { thumbnail } : {}),
            keepActive: sanitized.keepActive,
          },
        });

        if (!keepGoing) {
          await this.stopGrab(tab, "picked");
          return;
        }
      } catch {
        if (tab.grab?.token === token) await this.stopGrab(tab, "cancelled");
        return;
      }
    }
  }

  private async pick(tab: LiveTab, signal?: AbortSignal): Promise<BrowserAnnotation | undefined> {
    if (tab.grab) await this.stopGrab(tab, "cancelled");
    tab.picking = true;
    try {
      const picked = await browserDeadline(
        tab.view.webContents.executeJavaScript(
          `new Promise((resolve,reject)=>{
      globalThis.__aidenPickerCancel?.(); const overlay=document.createElement('div'); Object.assign(overlay.style,{position:'fixed',pointerEvents:'none',zIndex:'2147483647',outline:'2px solid #888',background:'rgba(128,128,128,.12)',borderRadius:'4px'}); document.documentElement.append(overlay);
      let timer; const suppress=e=>{e.preventDefault();e.stopImmediatePropagation();};const pointerEvents=['pointerdown','mousedown','pointerup','mouseup'];const cleanup=()=>{clearTimeout(timer);overlay.remove();document.removeEventListener('pointermove',move,true);document.removeEventListener('click',click,true);document.removeEventListener('keydown',key,true);for(const name of pointerEvents)document.removeEventListener(name,suppress,true);delete globalThis.__aidenPickerCancel;};
      const cancel=()=>{cleanup();resolve(null);}; globalThis.__aidenPickerCancel=cancel;
      const move=e=>{const target=e.composedPath().find(node=>node instanceof Element)||e.target;const r=target.getBoundingClientRect();Object.assign(overlay.style,{left:r.x+'px',top:r.y+'px',width:r.width+'px',height:r.height+'px'});};
      const key=e=>{if(e.key==='Escape'||e.key==='.'&&(e.metaKey||e.ctrlKey)){e.preventDefault();e.stopImmediatePropagation();cancel();}};
      const selectorFor=element=>{const sections=[];let target=element;while(target){const root=target.getRootNode();const pieces=[];for(let current=target;current;current=current.parentElement){if(current.id&&root.querySelectorAll('#'+CSS.escape(current.id)).length===1){pieces.unshift('#'+CSS.escape(current.id));break;}const siblings=current.parentElement?[...current.parentElement.children].filter(sibling=>sibling.localName===current.localName):[current];pieces.unshift(CSS.escape(current.localName)+':nth-of-type('+(siblings.indexOf(current)+1)+')');}sections.unshift(pieces.join(' > '));target=root instanceof ShadowRoot?root.host:null;}return sections.join(' >> ');};
      const click=e=>{e.preventDefault();e.stopImmediatePropagation();const el=e.composedPath().find(node=>node instanceof Element)||e.target,r=el.getBoundingClientRect();const attrs={};for(const a of [...el.attributes].slice(0,20)){if(!/^on/i.test(a.name)&&a.name!=='value')attrs[a.name]=a.value.slice(0,500);} const style=getComputedStyle(el);for(const name of ['font-family','font-size','font-weight','line-height','color','background-color','opacity','border-radius','border-color','border-width','border-style','width','height','padding','margin','gap','display'])attrs['style:'+name]=style.getPropertyValue(name);let source=[];try{let fiber=el[Object.keys(el).find(k=>k.startsWith('__reactFiber$'))];for(let i=0;fiber&&i<8;i++,fiber=fiber.return){const t=fiber.type;const name=typeof t==='function'?(t.displayName||t.name):typeof t==='string'?t:'';const debug=fiber._debugSource||fiber._debugOwner?._debugSource;const stack=fiber._debugStack?.stack;if(name||debug||stack)source.push({component:name,file:debug?.fileName,line:debug?.lineNumber,stack:typeof stack==='string'?stack.slice(0,1500):undefined});}}catch{}const selector=selectorFor(el);const value={url:location.href,selectedText:(window.getSelection()?.toString()||'').slice(0,10000),elements:[{ref:'pick',tag:el.tagName.toLowerCase(),role:el.getAttribute('role')||undefined,text:(el.getAttribute('aria-label')||el.innerText||'').slice(0,2000),selector,bounds:{x:r.x,y:r.y,width:r.width,height:r.height},attributes:attrs,source:JSON.stringify(source)}],regions:[],strokes:[],comment:''};cleanup();resolve(value);};
      document.addEventListener('pointermove',move,true);document.addEventListener('click',click,true);document.addEventListener('keydown',key,true);for(const name of pointerEvents)document.addEventListener(name,suppress,true);timer=setTimeout(cancel,60000);
    })`,
          true,
        ),
        61_000,
        signal,
      );
      if (!picked) return undefined;
      // Page context is evidence, never the person's comment, edits or drawing.
      // The picker runs alongside page scripts to retain framework source hints.
      const annotation = this.sanitizeAnnotation({
        url: browserDisplayUrl(tab.view.webContents.getURL()),
        elements: picked.elements,
        selectedText: picked.selectedText,
        comment: "",
        regions: [],
        strokes: [],
      });
      try {
        annotation.image = await this.capture(tab, false, undefined, signal);
      } catch {
        browserAbort(
          signal,
        ); /* Selected text and element context remain useful when capture is unavailable. */
      }
      return annotation;
    } finally {
      tab.picking = false;
      if (signal?.aborted && !tab.view.webContents.isDestroyed())
        void tab.view.webContents
          .executeJavaScript("globalThis.__aidenPickerCancel?.()")
          .catch(() => {});
    }
  }
  private sanitizeAnnotation(value: BrowserAnnotation): BrowserAnnotation {
    if (!value || typeof value !== "object") throw new Error("Invalid browser annotation.");
    if (JSON.stringify(value).length > 12_000_000)
      throw new Error("Browser annotation is too large.");
    const elements = (Array.isArray(value.elements) ? value.elements : [])
      .slice(0, 50)
      .map((element) => ({
        ref: text(element.ref, "element ref", 100),
        tag: text(element.tag, "element tag", 100),
        text: text(element.text, "element text", 10_000),
        selector: text(element.selector, "element selector", 4_000),
        bounds: boundedBounds(element.bounds),
        ...(typeof element.role === "string" ? { role: element.role.slice(0, 100) } : {}),
        ...(typeof element.source === "string" ? { source: element.source.slice(0, 8_000) } : {}),
        attributes: Object.fromEntries(
          Object.entries(element.attributes ?? {})
            .slice(0, 40)
            .map(([key, val]) => [key.slice(0, 100), text(val, "element attribute", 2_000)]),
        ),
      }));
    const annotation: BrowserAnnotation = {
      url: browserDisplayUrl(browserUrl(value.url)),
      elements,
      regions: (Array.isArray(value.regions) ? value.regions : []).slice(0, 50).map(boundedBounds),
      strokes: (Array.isArray(value.strokes) ? value.strokes : []).slice(0, 100).map((stroke) =>
        stroke.slice(0, 2_000).map((point) => ({
          x: browserBoundedNumber(point.x, -20_000, 20_000, "Stroke X"),
          y: browserBoundedNumber(point.y, -20_000, 20_000, "Stroke Y"),
        })),
      ),
      comment: text(value.comment, "annotation comment", 10_000),
    };
    const selectedText = (value as BrowserAnnotation & { selectedText?: string }).selectedText;
    if (typeof selectedText === "string")
      Object.assign(annotation, { selectedText: selectedText.slice(0, 10_000) });
    if (value.styleChanges)
      annotation.styleChanges = Object.fromEntries(
        Object.entries(value.styleChanges)
          .slice(0, 40)
          .map(([key, val]) => [key.slice(0, 100), text(val, "style change", 2_000)]),
      );
    if (value.elementStyleChanges) {
      if (!Array.isArray(value.elementStyleChanges))
        throw new Error("Invalid element style changes.");
      annotation.elementStyleChanges = value.elementStyleChanges.slice(0, 50).map((element) => ({
        ref: text(element.ref, "style element reference", 100),
        selector: text(element.selector, "style element selector", 4_000),
        changes: Object.fromEntries(
          Object.entries(element.changes ?? {})
            .slice(0, 40)
            .map(([property, change]) => [
              text(property, "CSS property", 100),
              {
                previous: text(change.previous, "previous CSS value", 2_000),
                current: text(change.current, "current CSS value", 2_000),
              },
            ]),
        ),
      }));
    }
    if (value.image) annotation.image = this.validImage(value.image);
    if (value.imageBounds) annotation.imageBounds = boundedBounds(value.imageBounds);
    return annotation;
  }
  private validImage(image: BrowserImage): BrowserImage {
    if (!image || (image.mimeType !== "image/png" && image.mimeType !== "image/jpeg"))
      throw new Error("Invalid browser image type.");
    if (
      typeof image.data !== "string" ||
      image.data.length > MAX_CAPTURE_BYTES * 1.4 ||
      !/^[A-Za-z\d+/]*={0,2}$/.test(image.data)
    )
      throw new Error("Invalid browser image data.");
    const decoded = nativeImage.createFromBuffer(Buffer.from(image.data, "base64"));
    if (decoded.isEmpty()) throw new Error("Browser image cannot be decoded.");
    const size = decoded.getSize();
    if (size.width * size.height > 32_000_000) throw new Error("Browser image is too large.");
    return { data: decoded.toPNG().toString("base64"), mimeType: "image/png", ...size };
  }

  async command(
    workspaceId: string,
    command: BrowserCommand,
    context: CommandContext,
  ): Promise<BrowserCommandResult> {
    try {
      return await this.runCommand(workspaceId, command, context);
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      const redacted = browserFileService.redactText(message);
      if (message === redacted) throw error;
      throw new Error(redacted);
    }
  }
  private async runCommand(
    workspaceId: string,
    command: BrowserCommand,
    context: CommandContext,
  ): Promise<BrowserCommandResult> {
    browserAbort(context.signal);
    if (!command || typeof command !== "object" || typeof command.action !== "string")
      throw new Error("Invalid browser command.");
    // Record newer foreground-chat presentation intent before awaiting workspace
    // lookup so an already-in-flight restore from an earlier chat cannot slip past
    // an A -> B -> A switch while this command yields.
    if (command.action === "presentation_intent" && context.source === "user") {
      const existing = this.workspaces.get(workspaceId);
      const sameOwner =
        !existing?.owner ||
        !context.owner ||
        (existing.owner.id === context.owner.id &&
          existing.owner.documentId === context.owner.documentId);
      if (existing && sameOwner) {
        existing.presentationIntent = advanceBrowserPresentationIntent(
          existing.presentationIntent,
          command.intent,
          context.presentationChatId,
        );
      }
    }
    // A Bot's managed workspace is admitted once main registered it; it is
    // never one of the person's configured workspaces.
    const botWorkspace = botIdForBrowserWorkspace(workspaceId) !== undefined;
    if (!botWorkspace && !(await configStore.getWorkspace(workspaceId)))
      throw new Error("This workspace no longer exists.");
    if (context.credentialBoundary) {
      if (!botWorkspace || context.source !== "agent")
        throw new Error("This browser port belongs to a Bot.");
      if (BOUNDARY_REFUSED_ACTIONS.has(command.action))
        throw new Error(BROWSER_BOUNDARY_ACTION_REFUSED);
      const fields = command as { selector?: unknown; locator?: unknown };
      for (const selector of [fields.selector, fields.locator])
        if (typeof selector === "string") assertBoundarySelector(selector);
    } else if (botWorkspace && context.source === "agent") {
      throw new Error("This browser belongs to a Bot.");
    }
    browserAbort(context.signal);
    if (context.owner && botWorkspace) {
      // A Bot's browser follows the window the person uses it from. Another
      // window's panel layout (a stale hide) never pulls it back.
      const current = this.workspaces.get(workspaceId)?.owner;
      const owned = current && !current.isDestroyed();
      const same =
        owned && current.id === context.owner.id && current.documentId === context.owner.documentId;
      if (owned && !same && command.action === "present")
        return { state: this.getState(workspaceId) };
      this.transferOwner(workspaceId, context.owner);
    } else if (context.owner) this.attachOwner(workspaceId, context.owner);
    const workspace = this.workspace(workspaceId);
    this.mainWindow(workspaceId);
    if (context.source === "agent") {
      if (!this.getState(workspaceId).agentAccessAllowed)
        throw new Error("Agent browser access is disabled in Browser settings.");
      if (!ACTIONS_AGENT.has(command.action))
        throw new Error("This browser command is available only to the user.");
    }
    const result: BrowserCommandResult = { state: this.getState(workspaceId) };
    const signal = context.signal;
    const input = command as BrowserCommand & Record<string, unknown>;
    switch (command.action) {
      case "open_file": {
        const controller = context.source === "agent" ? new AbortController() : undefined;
        if (controller) {
          const acquisitions =
            this.agentFileAcquisitions.get(workspaceId) ?? new Set<AbortController>();
          acquisitions.add(controller);
          this.agentFileAcquisitions.set(workspaceId, acquisitions);
        }
        const acquisitionSignal = controller
          ? AbortSignal.any([controller.signal, ...(signal ? [signal] : [])])
          : signal;
        let reservation: BrowserFileReservation | undefined;
        let created: LiveTab | undefined;
        try {
          // Only a direct user open may discover static local dependencies. The
          // agent's approved descriptor and explicit asset list remain unchanged.
          const userPreview =
            context.source === "user" && command.assetPaths === undefined && !context.preparedFile
              ? await browserFileService.prepareUserPreview(workspaceId, command.path, {
                  signal: acquisitionSignal,
                })
              : undefined;
          reservation = await browserFileService.open(workspaceId, command.path, {
            preparedFile: userPreview?.preparedFile ?? context.preparedFile,
            assetPaths: userPreview?.preparedFile.assetPaths ?? command.assetPaths,
            signal: acquisitionSignal,
          });
          browserAbort(acquisitionSignal);
          const show = command.show ?? (context.source === "user" || this.defaults.autoShow);
          if (command.tabId) {
            await this.command(
              workspaceId,
              {
                action: "navigate",
                tabId: command.tabId,
                url: reservation.url,
                readiness: command.readiness,
                timeoutMs: command.timeoutMs,
              },
              { ...context, signal: acquisitionSignal },
            );
            result.tabId = command.tabId;
            if (show)
              await this.command(workspaceId, { action: "select", tabId: command.tabId }, context);
          } else {
            created = await this.create(
              workspaceId,
              reservation.url,
              undefined,
              show,
              context.presentationChatId,
              true,
            );
            result.tabId = created.state.id;
            if (command.readiness !== "none")
              await browserDeadline(
                created.initialLoad!,
                command.timeoutMs ?? 15000,
                acquisitionSignal,
              );
          }
          browserAbort(acquisitionSignal);
          const openedTab = result.tabId ? this.tabs.get(result.tabId) : undefined;
          if (openedTab && userPreview?.warnings.length) {
            openedTab.diagnostics.push(
              ...userPreview.warnings.map((message) => ({
                level: "warning",
                message: browserFileService.redactText(message).slice(0, 4_000),
                timestamp: Date.now(),
              })),
            );
            openedTab.diagnostics = openedTab.diagnostics.slice(-200);
          }
        } catch (error) {
          if (created) this.close(created);
          throw error;
        } finally {
          reservation?.release();
          if (controller) {
            const acquisitions = this.agentFileAcquisitions.get(workspaceId);
            acquisitions?.delete(controller);
            if (!acquisitions?.size) this.agentFileAcquisitions.delete(workspaceId);
          }
        }
        break;
      }
      case "presentation_intent": {
        workspace.presentationIntent = advanceBrowserPresentationIntent(
          workspace.presentationIntent,
          command.intent,
          context.presentationChatId,
        );
        break;
      }
      case "open_link": {
        const url = browserUrl(command.url);
        const existing = findReusableBrowserTab(
          this.workspace(workspaceId).state.tabs,
          url,
          context.presentationChatId,
          sameBrowserPage,
        );
        const live = existing
          ? (this.tabs.get(existing.id) ??
            (this.sleepingTabs.has(existing.id)
              ? this.wakeTab(this.sleepingTabs.get(existing.id)!)
              : undefined))
          : undefined;
        if (live) {
          this.activateTab(live, true, context.presentationChatId);
          this.emit(workspaceId);
          // `select` only emits `show` for agents; a user's link click must bring the panel forward.
          if (!live.state.floating)
            this.emit(workspaceId, {
              type: "show",
              workspaceId,
              tabId: live.state.id,
              presentationChatId: resolveBrowserShowChatId(
                context.presentationChatId,
                live.state.presentationChatId,
              ),
            });
          result.tabId = live.state.id;
        } else {
          const created = await this.create(
            workspaceId,
            url,
            undefined,
            true,
            context.presentationChatId,
            true,
          );
          result.tabId = created.state.id;
        }
        break;
      }
      case "create": {
        const created = await this.create(
          workspaceId,
          command.url,
          command.profileId,
          typeof input.show === "boolean"
            ? input.show
            : context.source === "user" || this.defaults.autoShow,
          context.presentationChatId,
          true,
        );
        result.tabId = created.state.id;
        break;
      }
      case "agent_access":
        if (!["inherit", "allow", "off"].includes(command.access))
          throw new Error("Invalid workspace browser access.");
        if (command.access === "inherit") this.workspaceAccess.delete(workspaceId);
        else this.workspaceAccess.set(workspaceId, command.access);
        if (!this.getState(workspaceId).agentAccessAllowed)
          this.cancelFileAcquisitions(workspaceId);
        if (!this.getState(workspaceId).agentAccessAllowed)
          for (const tab of this.tabs.values())
            if (tab.state.workspaceId === workspaceId) tab.queue.interrupt();
        this.save();
        this.emit(workspaceId);
        break;
      case "defaults":
        this.defaults = this.validDefaults(command.defaults);
        for (const workspaceId of this.agentFileAcquisitions.keys())
          if (!this.getState(workspaceId).agentAccessAllowed)
            this.cancelFileAcquisitions(workspaceId);
        for (const tab of this.tabs.values())
          if (!this.getState(tab.state.workspaceId).agentAccessAllowed) tab.queue.interrupt();
        this.save();
        this.emitAll();
        break;
      case "profile_create":
        if (this.profiles.filter((p) => p.id.startsWith("profile-")).length >= 24)
          throw new Error("The browser profile limit has been reached.");
        this.profiles.push({
          id: `profile-${randomUUID()}`,
          name: browserProfileName(command.name),
          kind: "persistent",
        });
        this.save();
        this.emitAll();
        break;
      case "profile_rename": {
        const profile = this.profile(command.profileId);
        if (!profile.id.startsWith("profile-"))
          throw new Error("Built-in profiles cannot be renamed.");
        profile.name = browserProfileName(command.name);
        this.save();
        this.emitAll();
        break;
      }
      case "profile_delete": {
        const profile = this.profile(command.profileId);
        if (!profile.id.startsWith("profile-"))
          throw new Error("Built-in profiles cannot be deleted.");
        const browserSession = this.browserSession(profile.id);
        for (const tab of [...this.tabs.values()])
          if (tab.state.profileId === profile.id) this.close(tab);
        for (const sleeping of [...this.sleepingTabs.values()])
          if (sleeping.state.profileId === profile.id) this.closeSleepingTab(sleeping);
        this.deletingProfiles.add(profile.id);
        try {
          await browserSession.clearStorageData();
          await browserSession.clearCache();
          this.profiles = this.profiles.filter((p) => p.id !== profile.id);
          if (this.defaults.profileId === profile.id) this.defaults.profileId = "default";
          this.save();
          this.emitAll();
        } finally {
          this.deletingProfiles.delete(profile.id);
        }
        break;
      }
      case "clear_cookies":
        await this.browserSession(command.profileId).clearStorageData({
          storages: ["cookies", "localstorage", "indexdb", "serviceworkers"],
        });
        break;
      case "clear_cache":
        await this.browserSession(command.profileId).clearCache();
        break;
      case "history_remove":
        workspace.state.history = workspace.state.history.filter((h) => h.url !== command.url);
        this.emit(workspaceId);
        break;
      case "import_sources":
        result.importSources = await browserImportSources();
        break;
      case "import_cookies":
        // The person's cookies never move into a Bot's browser.
        if (isBotBrowserProfileId(command.profileId))
          throw new Error(
            "A Bot's browser keeps its own sign-ins. Sign in from its Browser view instead.",
          );
        result.importResult = await importBrowserCookies(
          command.sourceId,
          this.browserSession(command.profileId),
        );
        break;
      case "save_image": {
        const image = this.validImage(command.image);
        const saved = await dialog.showSaveDialog(this.mainWindow(workspaceId), {
          defaultPath: "browser-screenshot.png",
          filters: [{ name: "PNG image", extensions: ["png"] }],
        });
        if (!saved.canceled && saved.filePath) {
          await fs.writeFile(saved.filePath, Buffer.from(image.data, "base64"));
          result.value = { path: saved.filePath };
        }
        break;
      }
      case "reveal_recording": {
        // Every finished recording is on disk under its id, from this launch or an earlier one.
        const recording = await findBrowserRecording(app.getPath("userData"), command.recordingId);
        if (!recording) throw new Error("This recording is no longer available.");
        await showItemInFolderWithFallback(recording.path);
        break;
      }
      default: {
        if (!("tabId" in command)) throw new Error("This browser command requires a tab.");
        const targetEntry = this.tabOrSleeping(workspaceId, command.tabId);
        const sleepingEntry = this.tabs.has(targetEntry.state.id)
          ? undefined
          : (targetEntry as SleepingTab);
        result.tabId = targetEntry.state.id;
        // While the person uses a held tab the agent can't read or drive it,
        // snapshots included; it may still open and use other tabs.
        if (context.source === "agent" && !sleepingEntry && (targetEntry as LiveTab).hold)
          throw new Error(BROWSER_HELD_TAB_REFUSED);
        if (context.source === "agent" && !sleepingEntry && (targetEntry as LiveTab).grab)
          throw new Error("The user is currently selecting an element in this tab.");
        if (context.source === "agent" && targetEntry.heldFieldObservationLost)
          throw new Error(HELD_FIELDS_UNOBSERVED);
        if (botWorkspace && command.action === "grab")
          throw new Error("Element grab is unavailable in a Bot browser.");
        // Panel cleanup can cancel an already inactive picker or grab session. Hiding
        // browser chrome must not interrupt automation or invalidate pending approval.
        if (
          command.action === "annotate" &&
          !command.enabled &&
          (sleepingEntry || !(targetEntry as LiveTab).picking)
        )
          break;
        if (
          command.action === "grab" &&
          !command.enabled &&
          (sleepingEntry || !(targetEntry as LiveTab).grab)
        )
          break;
        if (command.action === "picture_in_picture" && !command.enabled && sleepingEntry) break;
        if (command.action === "close" && sleepingEntry) {
          this.closeSleepingTab(sleepingEntry);
          break;
        }
        if (command.action === "present" && sleepingEntry) {
          if (command.visible && command.intent !== undefined && context.source === "user") {
            workspace.presentationIntent = advanceBrowserPresentationIntent(
              workspace.presentationIntent,
              command.intent,
              context.presentationChatId,
            );
          }
          if (!command.visible) {
            if (command.bounds) sleepingEntry.bounds = boundedBounds(command.bounds);
            sleepingEntry.state.visible = false;
            break;
          }
          // A delayed layout report from an inactive sleeping tab must not wake it.
          if (workspace.state.activeTabId !== sleepingEntry.state.id) break;
        }
        if (command.action === "restore_selection" && sleepingEntry) {
          if (
            canAdmitRestoreSelection({
              activeTabId: workspace.state.activeTabId,
              previousTabId: command.previousTabId,
              targetPresentationChatId: sleepingEntry.state.presentationChatId,
              contextPresentationChatId: context.presentationChatId,
              intent: command.intent,
              currentIntent: workspace.presentationIntent,
            })
          ) {
            if (command.intent !== undefined) {
              workspace.presentationIntent = advanceBrowserPresentationIntent(
                workspace.presentationIntent,
                command.intent,
                context.presentationChatId,
              );
            }
            const previous = workspace.state.activeTabId
              ? this.tabs.get(workspace.state.activeTabId)
              : undefined;
            const previousSleeping =
              !previous && workspace.state.activeTabId
                ? this.sleepingTabs.get(workspace.state.activeTabId)
                : undefined;
            const plan = planBrowserTabActivation({
              target: {
                id: sleepingEntry.state.id,
                presentationChatId: sleepingEntry.state.presentationChatId,
              },
              previous: previous
                ? {
                    id: previous.state.id,
                    visible: previous.visible,
                    floating: previous.state.floating,
                    presentationChatId: previous.state.presentationChatId,
                    presentedByChatId: previous.presentedByChatId,
                  }
                : previousSleeping
                  ? {
                      id: previousSleeping.state.id,
                      visible: false,
                      floating: previousSleeping.state.floating,
                      presentationChatId: previousSleeping.state.presentationChatId,
                      presentedByChatId: undefined,
                    }
                  : undefined,
              initiatingChatId: context.presentationChatId,
              explicitInitiator: false,
              foregroundIntent: workspace.presentationIntent,
              preserveForeground: false,
            });
            if (plan.rememberChatSelection) {
              const { chatId, tabId: rememberedId } = plan.rememberChatSelection;
              workspace.state.selectedTabIdByChat = {
                ...workspace.state.selectedTabIdByChat,
                [chatId]: rememberedId,
              };
              for (const page of workspace.state.tabs) {
                if (page.presentationChatId === chatId)
                  page.selectedInChat = page.id === rememberedId;
              }
            }
            if (!plan.preserveForeground) {
              if (previous) {
                if (previous.grab) void this.stopGrab(previous, "cancelled");
                if (plan.transferFloating) {
                  this.floating(previous, false, false);
                  sleepingEntry.state.floating = true;
                } else if (plan.hidePrevious) this.hide(previous);
              } else if (previousSleeping && plan.transferFloating) {
                previousSleeping.state.floating = false;
                sleepingEntry.state.floating = true;
              }
              workspace.state.activeTabId = sleepingEntry.state.id;
            }
            this.emit(workspaceId);
          }
          break;
        }
        const {
          tab,
          woken,
          initialLoad: wokenInitialLoad,
        } = this.ensureLiveTab(workspaceId, command.tabId, {
          skipInitialLoad: command.action === "navigate",
        });
        const wc = tab.view.webContents;
        if (command.action === "restore_selection") {
          if (
            canAdmitRestoreSelection({
              activeTabId: workspace.state.activeTabId,
              previousTabId: command.previousTabId,
              targetPresentationChatId: tab.state.presentationChatId,
              contextPresentationChatId: context.presentationChatId,
              intent: command.intent,
              currentIntent: workspace.presentationIntent,
            })
          ) {
            if (command.intent !== undefined) {
              workspace.presentationIntent = advanceBrowserPresentationIntent(
                workspace.presentationIntent,
                command.intent,
                context.presentationChatId,
              );
            }
            this.activateTab(tab, false, context.presentationChatId);
            this.emit(workspaceId);
          }
          break;
        }
        if (context.source === "user" && command.action !== "present") tab.queue.interrupt();
        if (command.action === "present") {
          if (command.visible && command.intent !== undefined && context.source === "user") {
            workspace.presentationIntent = advanceBrowserPresentationIntent(
              workspace.presentationIntent,
              command.intent,
              context.presentationChatId,
            );
          }
          // A delayed layout report from the old tab must never cover the selected page.
          if (!command.visible || workspace.state.activeTabId === tab.state.id)
            this.present(tab, command.visible, command.bounds, context.presentationChatId);
          break;
        }
        if (command.action === "select") {
          this.activateTab(tab, Boolean(context.presentationChatId), context.presentationChatId);
          this.emit(workspaceId);
          if (context.source === "agent" && !tab.state.floating)
            this.emit(workspaceId, {
              type: "show",
              workspaceId,
              tabId: tab.state.id,
              presentationChatId: resolveBrowserShowChatId(
                context.presentationChatId,
                tab.state.presentationChatId,
              ),
            });
          break;
        }
        if (command.action === "close") {
          this.close(tab);
          break;
        }
        if (command.action === "grab") {
          if (command.enabled) {
            if (wokenInitialLoad)
              await browserDeadline(wokenInitialLoad, 15_000, signal).catch(() => {});
            await this.startGrab(tab, command.accent, command.source);
          } else await this.stopGrab(tab, "cancelled");
          break;
        }
        if (command.action === "annotate" && !command.enabled) {
          await wc.executeJavaScript("globalThis.__aidenPickerCancel?.()");
          break;
        }
        const actionEvent: Record<string, unknown> = {
          id: randomUUID(),
          action: command.action,
          status: "running",
          startedAt: Date.now(),
        };
        if (context.source === "agent") {
          tab.timeline.push(actionEvent);
          tab.timeline = tab.timeline.slice(-200);
        }
        await tab.queue.run(
          async (queueCheck) => {
            const check = () => {
              queueCheck();
              if (context.source === "agent") this.assertHeldFieldsObserved(tab);
            };
            const signals = [context.signal, tab.queue.signal].filter(
              (candidate): candidate is AbortSignal => Boolean(candidate),
            );
            const signal = signals.length ? AbortSignal.any(signals) : undefined;
            tab.lastActiveAt = Date.now();
            // Playwright actionability waits use animation frames, including user
            // initiated automation. Acquire only after the action leaves the queue.
            const release = tab.backgroundThrottling.acquire(signal);
            const unhost = this.hostWhileActive(tab);
            tab.state.agentControlling = context.source === "agent";
            this.emit(workspaceId);
            try {
              check();
              await this.thawTab(tab, signal);
              if (wokenInitialLoad) {
                await browserDeadline(wokenInitialLoad, 15_000, signal);
                check();
              }
              context.beforeEffect?.();
              switch (command.action) {
                case "navigate": {
                  const url = browserUrl(command.url);
                  this.beginPreviewNavigation(tab, url);
                  const sequence = tab.committedNavigation;
                  const navigation = {
                    url,
                    epoch: tab.queue.epoch,
                    sequence: undefined as number | undefined,
                  };
                  tab.navigationCommand = navigation;
                  try {
                    // Settles on this page's own load, never on a still-loading page it replaced.
                    const loading = loadBrowserUrl(wc, url);
                    if (input.readiness === "none") void loading.catch(() => {});
                    else if (input.readiness === "domContentLoaded") {
                      void loading.catch(() => {});
                      await this.wait(
                        tab,
                        {
                          text: "",
                          timeoutMs: (input.timeoutMs as number | undefined) ?? 15000,
                          readiness: true,
                          navigationAfter: sequence,
                        },
                        signal,
                        check,
                      );
                    } else
                      await browserDeadline(
                        loading,
                        (input.timeoutMs as number | undefined) ?? 15000,
                        signal,
                      );
                    if (woken && !tab.closing) void this.applyEmulation(tab).catch(() => {});
                  } catch (error) {
                    if (
                      !wc.isDestroyed() &&
                      tab.navigationCommand === navigation &&
                      navigation.sequence !== undefined &&
                      tab.navigationSequence === navigation.sequence &&
                      tab.queue.epoch === navigation.epoch
                    ) {
                      tab.pendingNavigationUrl = undefined;
                      tab.pendingNavigationRequest = undefined;
                      wc.stop();
                      this.finishPreviewNavigation(tab);
                    }
                    throw error;
                  } finally {
                    if (tab.navigationCommand === navigation) tab.navigationCommand = undefined;
                  }
                  break;
                }
                case "back":
                  if (wc.navigationHistory.canGoBack()) wc.navigationHistory.goBack();
                  break;
                case "forward":
                  if (wc.navigationHistory.canGoForward()) wc.navigationHistory.goForward();
                  break;
                case "stop":
                  this.cancelCrashRecovery(tab);
                  tab.pendingNavigationUrl = undefined;
                  tab.pendingNavigationRequest = undefined;
                  if (tab.state.crashed) tab.state.error = "The page crashed. Reload to recover.";
                  wc.stop();
                  break;
                case "focus":
                  wc.focus();
                  break;
                case "reload":
                  if (woken && !command.ignoreCache) break;
                  this.cancelCrashRecovery(tab);
                  tab.state.crashed = false;
                  tab.state.error = undefined;
                  if (command.ignoreCache) wc.reloadIgnoringCache();
                  else wc.reload();
                  break;
                case "devtools":
                  tab.networkEnabled = false;
                  if (wc.debugger.isAttached()) wc.debugger.detach();
                  wc.openDevTools({ mode: "detach" });
                  break;
                case "open_external":
                  await shell.openExternal(browserUrl(wc.getURL()));
                  break;
                case "viewport":
                  tab.state.viewport = validBrowserViewport(command.viewport);
                  await this.applyEmulation(tab);
                  break;
                case "appearance":
                  if (!["system", "light", "dark"].includes(command.appearance))
                    throw new Error("Invalid browser appearance.");
                  tab.state.appearance = command.appearance;
                  await this.applyEmulation(tab);
                  break;
                case "zoom":
                  tab.state.zoom = browserBoundedNumber(command.zoom, 0.25, 5, "Zoom");
                  wc.setZoomFactor(tab.state.zoom);
                  break;
                case "mute":
                  if (typeof command.muted !== "boolean")
                    throw new Error("Invalid audio mute state.");
                  wc.setAudioMuted(command.muted);
                  tab.state.muted = command.muted;
                  break;
                case "float":
                  this.floating(tab, command.floating);
                  break;
                case "picture_in_picture":
                  await this.pictureInPicture(tab, command.enabled);
                  break;
                case "screenshot":
                  result.image = await this.capture(tab, command.fullPage, command.bounds, signal);
                  break;
                case "snapshot":
                  result.snapshot = await this.snapshot(
                    tab,
                    command.includeImage !== false && context.supportsImages !== false,
                    signal,
                    context.source === "user" && input.includeAllElements === true,
                    [],
                    context.credentialBoundary === true,
                  );
                  break;
                case "click": {
                  const hasTarget = Boolean(command.ref || command.selector || command.locator);
                  if (hasTarget && (command.x !== undefined || command.y !== undefined))
                    throw new Error("Provide one click target.");
                  const point = hasTarget
                    ? await this.elementPoint(
                        tab,
                        command,
                        signal,
                        true,
                        context.credentialBoundary === true,
                      )
                    : {
                        x: browserBoundedNumber(command.x, 0, 8192, "Click X"),
                        y: browserBoundedNumber(command.y, 0, 8192, "Click Y"),
                      };
                  check();
                  const button = command.button ?? "left";
                  if (!["left", "right", "middle"].includes(button))
                    throw new Error("Invalid mouse button.");
                  const clickCount = browserBoundedNumber(
                    command.clickCount ?? 1,
                    1,
                    3,
                    "Click count",
                  );
                  const clickContextId = hasTarget ? tab.contextId : undefined;
                  let hit: unknown;
                  try {
                    await this.showAgentCursor(tab, point, signal);
                    check();
                    await this.send(
                      tab,
                      "Input.dispatchMouseEvent",
                      { type: "mouseMoved", ...point },
                      signal,
                    );
                    check();
                    if (hasTarget) {
                      if (tab.contextId !== clickContextId)
                        throw new Error(
                          "The browser page changed before the click. Take a fresh snapshot.",
                        );
                      // Hover can move the target or open an overlay. Recheck the pinned
                      // element after mouseMoved, then guard the actual trusted input events.
                      await this.evaluate(
                        tab,
                        `(() => {
                      const node=globalThis.__aidenClickTarget;
                      globalThis.__aidenClickGuard?.stop();
                      const guard=globalThis.__aidenPlaywright.setupHitTargetInterceptor(node,'mouse',${JSON.stringify(point)},false);
                      if(typeof guard==='string')throw new Error(${context.credentialBoundary ? JSON.stringify(BROWSER_COVERED_OR_MOVED_TARGET) : "'Another element covers the target or it moved: '+guard"});
                      globalThis.__aidenClickGuard=guard;
                    })()`,
                        signal,
                        true,
                      );
                      check();
                      if (tab.contextId !== clickContextId)
                        throw new Error(
                          "The browser page changed before the click. Take a fresh snapshot.",
                        );
                    }
                    context.beforeEffect?.();
                    try {
                      await this.send(
                        tab,
                        "Input.dispatchMouseEvent",
                        { type: "mousePressed", button, clickCount, ...point },
                        signal,
                      );
                      check();
                    } finally {
                      await this.send(tab, "Input.dispatchMouseEvent", {
                        type: "mouseReleased",
                        button,
                        clickCount,
                        ...point,
                      });
                    }
                  } finally {
                    hit = await this.stopClickInterceptor(tab, clickContextId);
                  }
                  if (hit !== undefined && hit !== "done")
                    throw new Error(
                      "Another element covered the target during the click. Take a fresh snapshot.",
                    );
                  break;
                }
                case "type": {
                  text(command.text, "browser input");
                  if (command.ref || command.selector || command.locator) {
                    const point = await this.elementPoint(
                      tab,
                      command,
                      signal,
                      false,
                      context.credentialBoundary === true,
                    );
                    await this.showAgentCursor(tab, point, signal);
                  }
                  check();
                  const target = this.target(tab, command, context.credentialBoundary === true);
                  if (context.credentialBoundary) {
                    await this.recallSensitiveFields(tab, signal);
                    check();
                  }
                  // A Bot never types into a secret field, whether named or focused.
                  const guard = context.credentialBoundary
                    ? `${BROWSER_SENSITIVE_FIELD_SOURCE}if(__aidenSensitive(e))throw new Error(${JSON.stringify(BROWSER_SENSITIVE_TYPING_REFUSED)});`
                    : "";
                  const focusedGuard = context.credentialBoundary
                    ? browserTypingGuardSource("e")
                    : "";
                  context.beforeEffect?.();
                  await this.evaluate(
                    tab,
                    `(()=>{const e=${target};if(!e)throw new Error('Input not found');${guard}if(!globalThis.__aidenPlaywright.elementState(e,'editable').matches)throw new Error('Target is not editable or is read-only');e.focus();${focusedGuard}${command.clear ? "if('select' in e)e.select();else {const range=document.createRange();range.selectNodeContents(e);const selection=getSelection();selection.removeAllRanges();selection.addRange(range);}" : ""}})()`,
                    signal,
                    true,
                  ).catch((error: unknown) => {
                    throw boundaryRefusalOf(error);
                  });
                  check();
                  context.beforeEffect?.();
                  if (command.clear && command.text === "")
                    await this.press(
                      tab,
                      "Backspace",
                      undefined,
                      signal,
                      check,
                      context.beforeEffect,
                    );
                  else await this.send(tab, "Input.insertText", { text: command.text }, signal);
                  break;
                }
                case "press":
                  if (
                    context.credentialBoundary &&
                    browserKeyInsertsText(
                      text(command.key, "keyboard key", 100),
                      command.modifiers ?? [],
                    )
                  ) {
                    await this.recallSensitiveFields(tab, signal);
                    check();
                    await this.evaluate(
                      tab,
                      `(()=>{${BROWSER_SENSITIVE_FIELD_SOURCE}${browserTypingGuardSource("null")}})()`,
                      signal,
                      true,
                    ).catch((error: unknown) => {
                      throw boundaryRefusalOf(error);
                    });
                    check();
                  }
                  await this.press(
                    tab,
                    command.key,
                    command.modifiers,
                    signal,
                    check,
                    context.beforeEffect,
                  );
                  break;
                case "scroll": {
                  const point =
                    input.selector || input.locator
                      ? await this.elementPoint(
                          tab,
                          {
                            selector: input.selector as string | undefined,
                            locator: input.locator as string | undefined,
                          },
                          signal,
                          false,
                          context.credentialBoundary === true,
                        )
                      : { x: command.x ?? 200, y: command.y ?? 200 };
                  check();
                  await this.showAgentCursor(tab, point, signal);
                  check();
                  context.beforeEffect?.();
                  await this.send(
                    tab,
                    "Input.dispatchMouseEvent",
                    {
                      type: "mouseWheel",
                      x: browserBoundedNumber(point.x, 0, 8192, "Scroll X"),
                      y: browserBoundedNumber(point.y, 0, 8192, "Scroll Y"),
                      deltaX: browserBoundedNumber(
                        command.deltaX,
                        -100000,
                        100000,
                        "Horizontal scroll",
                      ),
                      deltaY: browserBoundedNumber(
                        command.deltaY,
                        -100000,
                        100000,
                        "Vertical scroll",
                      ),
                    },
                    signal,
                  );
                  break;
                }
                case "evaluate":
                  context.beforeEffect?.();
                  result.value = browserResult(
                    await this.evaluate(
                      tab,
                      text(command.expression, "JavaScript expression"),
                      signal,
                      false,
                      input.awaitPromise !== false,
                      input.returnByValue !== false,
                    ),
                  );
                  break;
                case "annotation_preview":
                  result.elementStyleChanges = await this.evaluate(
                    tab,
                    buildBrowserAnnotationPreviewApplyExpression(command.changes),
                    signal,
                    true,
                  );
                  result.snapshot = await this.snapshot(tab, true, signal, true, command.changes);
                  break;
                case "annotation_reset":
                  await this.evaluate(
                    tab,
                    buildBrowserAnnotationPreviewResetExpression(),
                    signal,
                    true,
                  );
                  break;
                case "wait":
                  await this.wait(
                    tab,
                    input as Parameters<BrowserService["wait"]>[1],
                    signal,
                    check,
                    context.credentialBoundary === true,
                  );
                  break;
                case "record_start":
                  await this.startRecording(tab, command.fps ?? this.defaults.recordingFps, signal);
                  break;
                case "record_stop":
                  result.recording = await this.stopRecording(tab);
                  break;
                case "annotate":
                  Object.assign(result, { annotation: await this.pick(tab, signal) });
                  break;
                case "annotation_submit": {
                  const annotation = this.sanitizeAnnotation(command.annotation);
                  result.annotation = annotation;
                  if (command.delivery !== "renderer") {
                    this.emit(workspaceId, {
                      type: "annotation",
                      workspaceId,
                      tabId: tab.state.id,
                      annotation,
                    });
                  }
                  break;
                }
                default:
                  throw new Error("Unknown browser command.");
              }
              check();
              actionEvent.status = "succeeded";
            } catch (error) {
              actionEvent.status = "failed";
              actionEvent.error = error instanceof Error ? error.message : "Browser action failed.";
              throw error;
            } finally {
              tab.lastActiveAt = Date.now();
              release();
              unhost();
              await this.removeAgentCursor(tab);
              actionEvent.completedAt = Date.now();
              tab.state.agentControlling = false;
              this.emit(workspaceId);
            }
          },
          signal,
          context.source,
        );
      }
    }
    result.state = this.getState(
      workspaceId,
      context.source === "agent" ? context.presentationChatId : undefined,
    );
    return redactBrowserData(result);
  }
  private async press(
    tab: LiveTab,
    keyInput: string,
    modifiersInput: Array<"Alt" | "Control" | "Meta" | "Shift"> | undefined,
    signal?: AbortSignal,
    check = () => {},
    beforeEffect?: () => void,
  ): Promise<void> {
    const parts = text(keyInput, "keyboard key", 100).split("+");
    const key = parts.pop()!;
    const names = [...parts, ...(modifiersInput ?? [])];
    const bits: Record<string, number> = {
      Alt: 1,
      Control: 2,
      Meta: 4,
      Shift: 8,
      Ctrl: 2,
      Command: 4,
    };
    let modifiers = 0;
    for (const name of names) {
      if (!bits[name]) throw new Error("Unsupported keyboard modifier.");
      modifiers |= bits[name];
    }
    const codes: Record<string, number> = {
      Enter: 13,
      Tab: 9,
      Escape: 27,
      Backspace: 8,
      Delete: 46,
      ArrowLeft: 37,
      ArrowUp: 38,
      ArrowRight: 39,
      ArrowDown: 40,
      Home: 36,
      End: 35,
      PageUp: 33,
      PageDown: 34,
      Space: 32,
    };
    const code = codes[key] ?? (key.length === 1 ? key.toUpperCase().charCodeAt(0) : undefined);
    if (code === undefined) throw new Error("Unsupported keyboard key.");
    const event = {
      key: key === "Space" ? " " : key,
      windowsVirtualKeyCode: code,
      nativeVirtualKeyCode: code,
      modifiers,
    };
    beforeEffect?.();
    try {
      await this.send(
        tab,
        "Input.dispatchKeyEvent",
        {
          type: "keyDown",
          ...event,
          ...(key.length === 1 && !modifiers
            ? { text: key }
            : key === "Enter"
              ? { text: "\r" }
              : {}),
        },
        signal,
      );
      check();
    } finally {
      await this.send(tab, "Input.dispatchKeyEvent", { type: "keyUp", ...event });
    }
  }
  private async wait(
    tab: LiveTab,
    input: {
      timeoutMs?: number;
      selector?: string;
      locator?: string;
      text?: string;
      urlIncludes?: string;
      readiness?: boolean;
      navigationAfter?: number;
    },
    signal?: AbortSignal,
    check = () => {},
    boundary = false,
  ): Promise<void> {
    const timeout = browserBoundedNumber(input.timeoutMs ?? 15000, 1, 60000, "Wait timeout");
    if (
      !input.selector &&
      !input.locator &&
      input.text === undefined &&
      !input.urlIncludes &&
      !input.readiness
    )
      throw new Error("Provide at least one browser wait condition.");
    const target = input.selector || input.locator ? this.target(tab, input, boundary) : undefined;
    // Before a Bot's locator runs, as before it types: see `recallSensitiveFields`.
    if (target && boundary) await this.recallSensitiveFields(tab, signal);
    // The wait starts after that read, or a slow read would use up a short
    // wait before its condition was tried once.
    const end = Date.now() + timeout;
    while (Date.now() < end) {
      check();
      browserAbort(signal);
      if (input.navigationAfter !== undefined && tab.committedNavigation <= input.navigationAfter) {
        await new Promise((resolve) => setTimeout(resolve, 50));
        continue;
      }
      try {
        const ready = await this.evaluate(
          tab,
          `(()=>{return ${target ? `Boolean(${target})` : "true"} && ${input.text !== undefined ? `(document.body?.innerText||'').includes(${JSON.stringify(text(input.text, "wait text", 4000))})` : "true"} && ${input.urlIncludes ? `location.href.includes(${JSON.stringify(text(input.urlIncludes, "wait URL", 4000))})` : "true"} && ${input.readiness ? "document.readyState!=='loading'" : "true"};})()`,
          signal,
          true,
        );
        if (ready) return;
      } catch (error) {
        check();
        browserAbort(signal);
        browserAbort(tab.queue.signal);
        const refused = boundaryRefusalOf(error);
        if (refused !== error) throw refused;
        if (error instanceof Error && /selector/i.test(error.message)) throw error;
      }
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
    throw new Error("Browser wait timed out before all conditions matched.");
  }
}

export const browserService = new BrowserService();

import { registerLoadedSubsystem } from "../../loaded-subsystems.js";
registerLoadedSubsystem("browserService", browserService);
