import * as React from "react";
import { PanelRightClose, PanelRightOpen } from "lucide-react";
import { Button } from "./ui-core";
import { toast } from "./ui-toast";
import type { ChatContextDetails } from "./chat-context-panel";
import {
  useWorkspaceArtifacts,
  type WorkspaceArtifactsState,
} from "../lib/use-workspace-artifacts";
import { useContainerWidth } from "../lib/use-container-width";
import { normalizeWorkspaceRelativePath } from "../lib/workspace-relative-path";
import { revealsWorkspaceArtifact } from "../lib/workspace-artifact-reveal";
import type { WorkspaceArtifactsChangedEvent } from "../shared/workspace-artifacts";
import { useWorkspaceTerminal, TERMINAL_PANEL_EVENT } from "./workspace-terminal-provider";
import { cn } from "../lib/ui-utils";
import { setRendererLifecycleGuard } from "../lib/lifecycle-guard";
import { useActiveWorkspace } from "../lib/workspace-context";
import { LinkOpenerProvider, useBrowserSurface } from "../lib/link-opener";
import type { FilesEditorState, FilesEditorStateChangeOptions } from "./files-panel";
import { subagentRunTranscriptTarget } from "./subagent-chips";
import {
  createSubagentHelperChatStore,
  subagentHelperTranscriptsRecovered,
  SubagentHelperChatStoreContext,
} from "../lib/subagent-helper-chat-store";
import {
  subagentHelperIsActive,
  subagentHelperRefetchAwaitsFinal,
  subagentHelperRefetchSkipRevision,
  subagentTranscriptIsFinal,
} from "../lib/subagent-helper-chat-state";
import { createSubagentTranscriptReader } from "../lib/subagent-transcript-reader";
import {
  resolveEnvironmentPanelLayout,
  resolveChatCardInset,
  resolveQuickViewLayout,
} from "../lib/environment-panel-layout";
import { useShortcutBinding, useShortcutLabel } from "../lib/command-system";
import { ariaKeyShortcut } from "../shared/keybindings";
import { browserApi, onNotification, workspacesApi } from "../lib/ipc";
import { userFacingErrorMessage } from "../lib/ipc-error";
import { devicesApi } from "../lib/ipc-devices";
import { subagentsApi, type SubagentWorktreeDiffResult } from "../lib/ipc-subagents";
import {
  parseSubagentRunSnapshot,
  type SubagentEffectActivityV1,
  type SubagentRunSnapshot,
} from "../shared/subagent-runs";
import {
  parseSubagentPendingEscalationView,
  type SubagentPendingEscalationView,
} from "../shared/subagent-escalations";
import {
  buildSubagentRunViews,
  captureSubagentDetailRequest,
  isSubagentRunSnapshotTerminal,
  isSubagentSelectionValid,
  mergeSubagentHistorySnapshot,
  mergeSubagentSnapshots,
  reconcileSubagentPersistenceHandoff,
  resolveSubagentDetailResult,
  resolveSubagentSelection,
  type SubagentDetailRequest,
  type SubagentReferenceMessage,
  type SubagentRunView,
} from "../lib/subagent-view-state";
import { subagentPanelOwnerKey, subagentPanelSelectionState } from "../lib/subagent-panel-state";
import {
  SubagentLiveAnnouncer,
  type SubagentDetailAnnouncementRequest,
} from "./subagent-live-announcer";
import { useAppCapabilities } from "../lib/app-capabilities";
import {
  availableEnvironmentPanelTabs,
  ENVIRONMENT_REVIEW_MODE_STORAGE_KEY,
  ENVIRONMENT_TAB_STORAGE_KEY,
  ENVIRONMENT_TABS_STORAGE_KEY,
  parseEnvironmentOpenTabs,
  openEnvironmentTab,
  normalizeEnvironmentPanelTab,
  parseEnvironmentPanelTab,
  reduceEnvironmentSurfaceState,
  restoreEnvironmentChatNavigation,
  shouldRestoreEnvironmentFocus,
  type EnvironmentSurfaceMode,
  type EnvironmentSurface,
  type EnvironmentSurfaceState,
  type EnvironmentPanelTab,
} from "../lib/environment-panel-state";
import {
  EMPTY_SUBAGENT_STOP_PENDING_STATE,
  beginSubagentStopPending,
  clearSubagentStopPending,
  failSubagentStopPending,
  replaceSubagentStopPendingOwner,
  type SubagentStopPendingState,
} from "../lib/subagent-stop-pending";
import {
  deviceRevealAction,
  deviceTabKey,
  openDeviceTab,
  selectDeviceTab,
} from "../lib/device-tabs";
import { deviceWorkspace, useFloatingDevice } from "../lib/device-workspace-store";
import { useLayer } from "../lib/layer-stack";
import { useDelayedFlag } from "../lib/use-delayed-flag";
import { useWorkbenchWidth, type WorkbenchWidthState } from "../lib/workbench-width";

// Heavy workspace tool views load dynamically when activated instead of at startup.
const DefaultBrowserPanel = React.lazy(() =>
  import("./browser-panel").then((module) => ({ default: module.BrowserPanel })),
);
const DefaultDevicesPanel = React.lazy(() =>
  import("./devices-panel").then((module) => ({ default: module.DevicesPanel })),
);
const DeviceMiniPlayerHost = React.lazy(() =>
  import("./device-mini-player").then((module) => ({ default: module.DeviceMiniPlayerHost })),
);
const LazyQuickViewCard = React.lazy(() =>
  import("./environment-panel-surface").then((module) => ({ default: module.QuickViewCard })),
);
const LazyEnvironmentPanelSurface = React.lazy(() =>
  import("./environment-panel-surface").then((module) => ({
    default: module.EnvironmentPanelSurface,
  })),
);

export interface EnvironmentPanelLazyViews {
  BrowserPanel: React.ComponentType<React.ComponentProps<typeof DefaultBrowserPanel>>;
  DevicesPanel: React.ComponentType<React.ComponentProps<typeof DefaultDevicesPanel>>;
}

export const EnvironmentPanelLazyViewsContext = React.createContext<EnvironmentPanelLazyViews>({
  BrowserPanel: DefaultBrowserPanel,
  DevicesPanel: DefaultDevicesPanel,
});

export type { EnvironmentPanelTab } from "../lib/environment-panel-state";
export type EnvironmentReviewMode = "changes" | "compare" | "turn";

interface EnvironmentSubagentContext {
  chatId: string | null;
  workspaceId: string | null;
  references: SubagentReferenceMessage[];
  liveSnapshots: SubagentRunSnapshot[];
  backgroundSnapshots: SubagentRunSnapshot[];
  handoffSnapshots: SubagentRunSnapshot[];
  loadedSnapshots: SubagentRunSnapshot[];
}

interface EnvironmentFileRequest {
  id: number;
  path: string;
  workspaceId: string;
}

export interface OpenReviewOptions {
  focusPath?: string;
  highlightPaths?: readonly string[];
  turnId?: string;
}

export interface EnvironmentReviewRequest {
  id: number;
  mode: EnvironmentReviewMode;
  focusPath?: string;
  highlightPaths?: readonly string[];
  turnId?: string;
  workspaceId: string;
}

interface EnvironmentActiveChat {
  chatId: string | null;
  workspaceId: string | null;
}

export interface EnvironmentPanelContextValue {
  toolsOpen: boolean;
  openTabs: EnvironmentPanelTab[];
  closeTab: (tab: EnvironmentPanelTab) => void;
  contextDetails: ChatContextDetails | null;
  setContextDetails: (details: ChatContextDetails | null) => void;
  /** Chat currently presented in the main pane; drives chat-scoped PR actions. */
  activeChat: EnvironmentActiveChat;
  /** Navigation owner whose tabs are currently loaded into the surface state. */
  navigationOwner: string | null;
  setActiveChat: (chatId: string | null, workspaceId: string | null) => void;
  quickViewOpen: boolean;
  frontSurface: EnvironmentSurface | null;
  surfaceMode: EnvironmentSurfaceMode;
  dockRightInset: number;
  tab: EnvironmentPanelTab;
  subagentsEnabled: boolean;
  devicesEnabled: boolean;
  /**
   * The active workspace's artifacts. The launcher offers the tab for any active
   * workspace; with no pages it shows how to start one, and it closes when the
   * last page is deleted or the workspace changes.
   */
  artifacts: WorkspaceArtifactsState;
  /** The Artifacts tab is offered (launcher, ⌘K): a workspace is active. */
  artifactsOffered: boolean;
  selectedArtifactId: string | null;
  selectArtifact: (artifactId: string | null) => void;
  reviewMode: EnvironmentReviewMode;
  reviewRequest: EnvironmentReviewRequest | null;
  fileRequest: EnvironmentFileRequest | null;
  closeAll: () => void;
  openTools: () => void;
  closeTools: () => void;
  closeQuickView: () => void;
  /** Tools are open and visible: open, and not hidden behind a stacked Quick View. */
  toolsPresented: boolean;
  reportSurfaceLayout: (
    layout: { inline: boolean; width: number; stacked?: boolean } | null,
  ) => void;
  /**
   * How far from the right edge design mode wants the Live pill, or null when
   * design mode is not showing its canvas. Split, this is the canvas width, so
   * the pill sits at the chat column's edge clear of the canvas controls.
   */
  reportDesignDockInset: (inset: number | null) => void;
  setTab: (tab: EnvironmentPanelTab) => void;
  /** `returnTarget` is where focus goes when the panel closes, for callers whose own control is about to unmount. */
  showTools: (tab?: EnvironmentPanelTab, returnTarget?: HTMLElement | null) => void;
  showQuickView: () => void;
  activateSurface: (surface: EnvironmentSurface) => void;
  toggleTools: () => void;
  toggleQuickView: () => void;
  openFile: (path: string) => void;
  revealFile?: (path: string) => Promise<void>;
  openReview: (mode: EnvironmentReviewMode, options?: OpenReviewOptions) => void;
  subagents: EnvironmentSubagentContext;
  subagentViews: SubagentRunView[];
  selectedSubagentRunId: string | null;
  subagentFocusDetailVersion: number;
  subagentDetailLoading: boolean;
  subagentDetailError: string | null;
  subagentDetailEffects: SubagentEffectActivityV1[];
  subagentStopPendingRunIds: readonly string[];
  subagentStopErrorsByRunId: Readonly<Record<string, string>>;
  announceSubagentDetail: (ownerKey: string, message: string) => void;
  syncSubagents: (
    chatId: string,
    workspaceId: string,
    references: SubagentReferenceMessage[],
    liveSnapshots: SubagentRunSnapshot[],
  ) => void;
  releaseSubagents: (chatId: string, workspaceId: string) => void;
  openSubagent: (runId: string, returnTarget?: HTMLElement | null) => void;
  openSubagentForChat: (chatId: string, runId: string) => void;
  selectSubagent: (runId: string | null) => void;
  retrySubagentDetail: () => void;
  /**
   * Read a helper's saved conversation again, once per `reason` (see
   * `subagentHelperTranscriptRefetchReason`).
   */
  refetchSubagentTranscript?: (runId: string, reason: string) => void;
  /** Helpers whose last saved-conversation read failed, by run, with the reason it was for. */
  subagentTranscriptRefetchFailures: Readonly<Record<string, string>>;
  /** Try a failed saved-conversation read again. */
  retrySubagentTranscript: (runId: string) => void;
  stopSubagent: (run: SubagentRunSnapshot) => Promise<void>;
  steerSubagent: (run: SubagentRunSnapshot, instruction: string) => Promise<void>;
  detachSubagent: (run: SubagentRunSnapshot) => Promise<void>;
  retrySubagent: (run: SubagentRunSnapshot) => Promise<void>;
  discardSubagentWorktree: (run: SubagentRunSnapshot) => Promise<void>;
  readSubagentWorktreeDiff: (run: SubagentRunSnapshot) => Promise<SubagentWorktreeDiffResult>;
  subagentEscalations: readonly SubagentPendingEscalationView[];
  answerSubagentEscalation: (
    escalation: SubagentPendingEscalationView,
    reply: string,
  ) => Promise<void>;
  editorState: FilesEditorState;
  agentBusy: boolean;
  /** A Git operation started from Aiden is running; panel and tool changes wait for it. */
  gitOperationBusy: boolean;
  /**
   * The same operation once it has run for `GIT_BUSY_DIM_DELAY_MS`. Header buttons
   * dim only then, so a quick commit doesn't flash the bar; until then the panel
   * still refuses their changes.
   */
  gitOperationDimmed: boolean;
  gitMutationBlockedReason: string | null;
  reportEditorState: (state: FilesEditorState, options?: FilesEditorStateChangeOptions) => void;
  setAgentBusy: (busy: boolean) => void;
  cancelAgent?: () => void;
  setCancelAgentHandler: (handler: (() => void) | null) => void;
  setGitOperationBusy: (busy: boolean) => void;
  createWorktree?: (branchName: string) => Promise<void>;
  setCreateWorktreeHandler: (handler: ((branchName: string) => Promise<void>) | null) => void;
}

/** Exported so component tests can render a single surface against a stub panel. */
/**
 * How long a Git operation runs before the header buttons dim. A commit or push
 * that finishes sooner leaves the bar looking as it was.
 */
export const GIT_BUSY_DIM_DELAY_MS = 300;

export const EnvironmentPanelContext = React.createContext<EnvironmentPanelContextValue | null>(
  null,
);

export type EnvironmentActionsContextValue = Pick<
  EnvironmentPanelContextValue,
  | "subagentsEnabled"
  | "devicesEnabled"
  | "closeTab"
  | "setContextDetails"
  | "setActiveChat"
  | "closeAll"
  | "openTools"
  | "closeTools"
  | "closeQuickView"
  | "reportSurfaceLayout"
  | "reportDesignDockInset"
  | "setTab"
  | "showTools"
  | "showQuickView"
  | "activateSurface"
  | "toggleTools"
  | "toggleQuickView"
  | "openFile"
  | "revealFile"
  | "openReview"
  | "announceSubagentDetail"
  | "syncSubagents"
  | "releaseSubagents"
  | "openSubagent"
  | "openSubagentForChat"
  | "selectSubagent"
  | "retrySubagentDetail"
  | "refetchSubagentTranscript"
  | "retrySubagentTranscript"
  | "stopSubagent"
  | "steerSubagent"
  | "detachSubagent"
  | "retrySubagent"
  | "discardSubagentWorktree"
  | "readSubagentWorktreeDiff"
  | "answerSubagentEscalation"
  | "reportEditorState"
  | "setAgentBusy"
  | "setCancelAgentHandler"
  | "setGitOperationBusy"
  | "setCreateWorktreeHandler"
>;

export type EnvironmentGuardsContextValue = Pick<
  EnvironmentPanelContextValue,
  | "editorState"
  | "agentBusy"
  | "gitOperationBusy"
  | "gitOperationDimmed"
  | "gitMutationBlockedReason"
  | "cancelAgent"
  | "createWorktree"
>;

export type EnvironmentSurfaceContextValue = Pick<
  EnvironmentPanelContextValue,
  | "toolsOpen"
  | "toolsPresented"
  | "openTabs"
  | "activeChat"
  | "navigationOwner"
  | "quickViewOpen"
  | "frontSurface"
  | "surfaceMode"
  | "tab"
  | "subagentsEnabled"
  | "devicesEnabled"
  | "reviewMode"
  | "reviewRequest"
  | "fileRequest"
>;

export type EnvironmentSubagentsContextValue = Pick<
  EnvironmentPanelContextValue,
  | "subagentsEnabled"
  | "subagents"
  | "subagentViews"
  | "selectedSubagentRunId"
  | "subagentFocusDetailVersion"
  | "subagentDetailLoading"
  | "subagentDetailError"
  | "subagentDetailEffects"
  | "subagentStopPendingRunIds"
  | "subagentStopErrorsByRunId"
  | "subagentTranscriptRefetchFailures"
  | "subagentEscalations"
>;

function sameArrayElements<T>(left: readonly T[], right: readonly T[]): boolean {
  if (left === right) return true;
  if (left.length !== right.length) return false;
  for (let index = 0; index < left.length; index += 1) {
    if (left[index] !== right[index]) return false;
  }
  return true;
}

const EnvironmentActionsContext = React.createContext<EnvironmentActionsContextValue | undefined>(
  undefined,
);
const EnvironmentGuardsContext = React.createContext<EnvironmentGuardsContextValue | undefined>(
  undefined,
);
const EnvironmentDockInsetContext = React.createContext<number | undefined>(undefined);
const EnvironmentSurfaceContext = React.createContext<EnvironmentSurfaceContextValue | undefined>(
  undefined,
);
const EnvironmentSubagentsContext = React.createContext<
  EnvironmentSubagentsContextValue | undefined
>(undefined);
const EnvironmentContextDetailsContext = React.createContext<ChatContextDetails | null | undefined>(
  undefined,
);
const EnvironmentArtifactsOfferedContext = React.createContext<boolean | undefined>(undefined);

interface EnvironmentArtifactsContextValue {
  artifacts: WorkspaceArtifactsState;
  artifactsOffered: boolean;
  selectedArtifactId: string | null;
  selectArtifact: (artifactId: string | null) => void;
}

const EnvironmentArtifactsContext = React.createContext<EnvironmentArtifactsContextValue | null>(
  null,
);
const EMPTY_ARTIFACTS_STATE: WorkspaceArtifactsState = {
  workspaceId: null,
  views: [],
  loaded: false,
  error: null,
  reload: () => undefined,
  rememberState: () => undefined,
};
const NOOP_SELECT_ARTIFACT = () => undefined;

function EnvironmentArtifactsProvider({
  activeId,
  activeChat,
  artifactsTabOpen,
  showTools,
  closeArtifactsTab,
  children,
}: {
  activeId: string | undefined;
  activeChat: EnvironmentActiveChat;
  artifactsTabOpen: boolean;
  showTools: (tab?: EnvironmentPanelTab, returnTarget?: HTMLElement | null) => void;
  closeArtifactsTab: () => void;
  children: React.ReactNode;
}) {
  const [selectedArtifactId, setSelectedArtifactId] = React.useState<string | null>(null);
  const showToolsRef = React.useRef(showTools);
  const activeChatRef = React.useRef(activeChat);
  const activeWorkspaceRef = React.useRef(activeId);
  React.useLayoutEffect(() => {
    showToolsRef.current = showTools;
    activeChatRef.current = activeChat;
    activeWorkspaceRef.current = activeId;
  }, [activeChat, activeId, showTools]);
  const onArtifactsChanged = React.useCallback((event: WorkspaceArtifactsChangedEvent) => {
    // The chat that made a page shows it; every other window just updates its list.
    if (event.workspaceId !== activeWorkspaceRef.current) return;
    if (!revealsWorkspaceArtifact(event, activeChatRef.current)) return;
    setSelectedArtifactId(event.artifactId);
    showToolsRef.current("artifacts");
  }, []);
  const artifacts = useWorkspaceArtifacts(activeId ?? null, onArtifactsChanged, artifactsTabOpen);
  // The launcher and ⌘K offer Artifacts for any active workspace without
  // eagerly fetching its list while the tab is closed.
  const artifactsOffered = activeId !== undefined;
  const artifactsSeenRef = React.useRef<{ workspaceId: string | null; count: number } | null>(null);
  const prevTabStateRef = React.useRef<{ activeId: string | undefined; open: boolean }>({
    activeId,
    open: artifactsTabOpen,
  });
  const openedOnActiveWorkspaceRef = React.useRef<string | null>(null);
  React.useEffect(() => {
    const previous = prevTabStateRef.current;
    prevTabStateRef.current = { activeId, open: artifactsTabOpen };
    if (
      activeId !== undefined &&
      previous.activeId === activeId &&
      !previous.open &&
      artifactsTabOpen
    ) {
      openedOnActiveWorkspaceRef.current = activeId;
    } else if (!artifactsTabOpen || previous.activeId !== activeId) {
      openedOnActiveWorkspaceRef.current = null;
    }
  }, [activeId, artifactsTabOpen]);
  React.useEffect(() => {
    // Wait for a workspace and a list that actually loaded: a restored tab must
    // survive startup, and a failed read is not an empty workspace.
    if (artifacts.workspaceId === null || artifacts.workspaceId !== activeId) return;
    if (!artifacts.loaded) return;
    const previous = artifactsSeenRef.current;
    if (artifacts.error) {
      // Remember the workspace, so a tab opened on the failure isn't taken as
      // a workspace switch when Try again then finds no pages.
      const sameWorkspace = previous?.workspaceId === artifacts.workspaceId;
      artifactsSeenRef.current = {
        workspaceId: artifacts.workspaceId,
        count: sameWorkspace ? previous.count : 0,
      };
      return;
    }
    const count = artifacts.views.length;
    artifactsSeenRef.current = { workspaceId: artifacts.workspaceId, count };
    // Opened from the launcher on an empty workspace, the tab stays to show
    // how to start a page.
    if (openedOnActiveWorkspaceRef.current === artifacts.workspaceId) {
      openedOnActiveWorkspaceRef.current = null;
      return;
    }
    // The tab closes when the last page is deleted, or on a workspace that has
    // none.
    const emptied = previous?.workspaceId !== artifacts.workspaceId || previous.count > 0;
    if (count === 0 && emptied && artifactsTabOpen) closeArtifactsTab();
  }, [
    activeId,
    artifacts.error,
    artifacts.loaded,
    artifacts.views.length,
    artifacts.workspaceId,
    artifactsTabOpen,
    closeArtifactsTab,
  ]);
  const value = React.useMemo<EnvironmentArtifactsContextValue>(
    () => ({
      artifacts,
      artifactsOffered,
      selectedArtifactId,
      selectArtifact: setSelectedArtifactId,
    }),
    [artifacts, artifactsOffered, selectedArtifactId],
  );
  return (
    <EnvironmentArtifactsOfferedContext.Provider value={artifactsOffered}>
      <EnvironmentArtifactsContext.Provider value={value}>
        {children}
      </EnvironmentArtifactsContext.Provider>
    </EnvironmentArtifactsOfferedContext.Provider>
  );
}
const TABS_STORAGE_KEY = ENVIRONMENT_TABS_STORAGE_KEY;
const OPEN_STORAGE_KEY = "aiden-agent.environment.open";
const QUICK_VIEW_OPEN_STORAGE_KEY = "aiden-agent.quick-view.open";
const FRONT_SURFACE_STORAGE_KEY = "aiden-agent.environment.front-surface";
const SURFACE_STORAGE_VERSION_KEY = "aiden-agent.environment.surface-state-version";
const TAB_STORAGE_KEY = ENVIRONMENT_TAB_STORAGE_KEY;
const REVIEW_MODE_STORAGE_KEY = ENVIRONMENT_REVIEW_MODE_STORAGE_KEY;
const LAST_TOOLS_TAB_STORAGE_KEY = "aiden-agent.environment.last-tools-tab";
const WIDTH_STORAGE_KEY = "aiden-agent.environment.width";
const EMPTY_EDITOR_STATE: FilesEditorState = {
  workspaceId: undefined,
  path: null,
  dirty: false,
  saving: false,
};
const EMPTY_ACTIVE_CHAT: EnvironmentActiveChat = { chatId: null, workspaceId: null };
const NO_TRANSCRIPT_REFETCH_FAILURES: Readonly<Record<string, string>> = {};
const NO_SUBAGENT_EFFECTS: SubagentEffectActivityV1[] = [];
const NO_SUBAGENT_STOP_PENDING_RUN_IDS: readonly string[] = [];
const NO_SUBAGENT_ESCALATIONS: readonly SubagentPendingEscalationView[] = [];
const EMPTY_TRANSCRIPT_REFETCH_FAILURES = {
  chatId: null,
  byRunId: NO_TRANSCRIPT_REFETCH_FAILURES,
};

const EMPTY_SUBAGENT_CONTEXT: EnvironmentSubagentContext = {
  chatId: null,
  workspaceId: null,
  references: [],
  liveSnapshots: [],
  backgroundSnapshots: [],
  handoffSnapshots: [],
  loadedSnapshots: [],
};

interface EnvironmentTabCapabilities {
  subagentsEnabled: boolean;
  devicesEnabled: boolean;
}

function storedLastToolsTab(
  currentTab: EnvironmentPanelTab,
  { subagentsEnabled, devicesEnabled }: EnvironmentTabCapabilities,
) {
  const stored = parseEnvironmentPanelTab(localStorage.getItem(LAST_TOOLS_TAB_STORAGE_KEY));
  if (stored && normalizeEnvironmentPanelTab(stored, subagentsEnabled, devicesEnabled) === stored) {
    return stored;
  }
  return normalizeEnvironmentPanelTab(currentTab, subagentsEnabled, devicesEnabled);
}

function initialEnvironmentSurfaceState(
  capabilities: EnvironmentTabCapabilities,
): EnvironmentSurfaceState {
  const rawTab = localStorage.getItem(TAB_STORAGE_KEY);
  const storedTab: EnvironmentPanelTab =
    parseEnvironmentPanelTab(rawTab) ?? storedLastToolsTab("new-tab", capabilities);
  const migrated = localStorage.getItem(SURFACE_STORAGE_VERSION_KEY) === "2";
  if (!migrated) {
    const legacyOpen = localStorage.getItem(OPEN_STORAGE_KEY) === "1";
    const quickViewOpen = legacyOpen && rawTab === "overview";
    const toolsOpen = legacyOpen && rawTab !== "overview";
    localStorage.setItem(QUICK_VIEW_OPEN_STORAGE_KEY, quickViewOpen ? "1" : "0");
    localStorage.setItem(OPEN_STORAGE_KEY, toolsOpen ? "1" : "0");
    localStorage.setItem(SURFACE_STORAGE_VERSION_KEY, "2");
    return {
      quickViewOpen,
      toolsOpen,
      toolsTab: "new-tab",
      openTabs: [
        ...new Set([
          ...parseEnvironmentOpenTabs(localStorage.getItem(TABS_STORAGE_KEY), storedTab),
          "new-tab" as const,
        ]),
      ],
      frontSurface: quickViewOpen ? "quick-view" : toolsOpen ? "tools" : null,
    };
  }
  const quickViewOpen = localStorage.getItem(QUICK_VIEW_OPEN_STORAGE_KEY) === "1";
  const toolsOpen = localStorage.getItem(OPEN_STORAGE_KEY) === "1";
  const storedFront = localStorage.getItem(FRONT_SURFACE_STORAGE_KEY);
  const frontSurface =
    storedFront === "quick-view" && quickViewOpen
      ? "quick-view"
      : storedFront === "tools" && toolsOpen
        ? "tools"
        : toolsOpen
          ? "tools"
          : quickViewOpen
            ? "quick-view"
            : null;
  return {
    quickViewOpen,
    toolsOpen,
    toolsTab: "new-tab",
    openTabs: [
      ...new Set([
        ...parseEnvironmentOpenTabs(localStorage.getItem(TABS_STORAGE_KEY), storedTab),
        "new-tab" as const,
      ]),
    ],
    frontSurface,
  };
}

export function EnvironmentPanelProvider({ children }: React.PropsWithChildren) {
  const { activeId, active: activeWorkspace } = useActiveWorkspace();
  const terminal = useWorkspaceTerminal();
  const [contextDetails, setContextDetails] = React.useState<ChatContextDetails | null>(null);
  const { subagents: subagentsEnabled, devices: devicesEnabled } = useAppCapabilities();
  const [surfaceState, dispatchSurface] = React.useReducer(
    reduceEnvironmentSurfaceState,
    { subagentsEnabled, devicesEnabled },
    initialEnvironmentSurfaceState,
  );
  const [surfaceLayout, setSurfaceLayout] = React.useState({
    inline: false,
    width: 0,
    stacked: false,
  });
  const availableToolsTabs = availableEnvironmentPanelTabs(subagentsEnabled, devicesEnabled);
  const availableOpenTabs =
    surfaceState.openTabs?.filter((item) => availableToolsTabs.includes(item)) ?? [];
  const fallbackToolsTab = availableOpenTabs[availableOpenTabs.length - 1] ?? "new-tab";
  const tab = normalizeEnvironmentPanelTab(
    surfaceState.toolsTab,
    subagentsEnabled,
    devicesEnabled,
    fallbackToolsTab,
  );
  const [reviewMode, setReviewMode] = React.useState<EnvironmentReviewMode>("changes");
  const [reviewRequest, setReviewRequest] = React.useState<EnvironmentReviewRequest | null>(null);
  const [fileRequest, setFileRequest] = React.useState<EnvironmentFileRequest | null>(null);
  const [editorState, setEditorState] = React.useState<FilesEditorState>(EMPTY_EDITOR_STATE);
  const [agentBusy, setAgentBusy] = React.useState(false);
  const [subagents, setRenderedSubagents] =
    React.useState<EnvironmentSubagentContext>(EMPTY_SUBAGENT_CONTEXT);
  const [activeChat, setActiveChatState] = React.useState<EnvironmentActiveChat>(EMPTY_ACTIVE_CHAT);
  const navigationOwner =
    activeChat.chatId && JSON.stringify([activeChat.workspaceId, activeChat.chatId]);
  const setActiveChat = React.useCallback((chatId: string | null, workspaceId: string | null) => {
    setActiveChatState((current) =>
      current.chatId === chatId && current.workspaceId === workspaceId
        ? current
        : { chatId, workspaceId },
    );
  }, []);
  React.useLayoutEffect(() => {
    if ((surfaceState.navigationOwner ?? null) === navigationOwner) return;
    const restored = restoreEnvironmentChatNavigation(localStorage, {
      owner: navigationOwner,
      terminalSideOpen: terminal.placement === "side" && terminal.requestedOpen,
    });
    setReviewMode(restored.reviewMode);
    setReviewRequest(null);
    dispatchSurface({
      type: "restore-navigation",
      owner: navigationOwner,
      toolsTab: restored.toolsTab,
      openTabs: restored.openTabs,
    });
  }, [navigationOwner, surfaceState.navigationOwner, terminal.placement, terminal.requestedOpen]);
  const subagentsRef = React.useRef<EnvironmentSubagentContext>(EMPTY_SUBAGENT_CONTEXT);
  const commitSubagents = React.useCallback(
    (
      update:
        | EnvironmentSubagentContext
        | ((current: EnvironmentSubagentContext) => EnvironmentSubagentContext | undefined),
    ): boolean => {
      const current = subagentsRef.current;
      const next = typeof update === "function" ? update(current) : update;
      if (!next) return false;
      subagentsRef.current = next;
      setRenderedSubagents(next);
      return true;
    },
    [],
  );
  const [selectedSubagentRunId, setSelectedSubagentRunId] = React.useState<string | null>(null);
  const [subagentFocusDetailVersion, setSubagentFocusDetailVersion] = React.useState(0);
  const [subagentDetailLoading, setSubagentDetailLoading] = React.useState(false);
  const [subagentDetailError, setSubagentDetailError] = React.useState<string | null>(null);
  const [subagentStopPending, setSubagentStopPending] = React.useState<SubagentStopPendingState>(
    EMPTY_SUBAGENT_STOP_PENDING_STATE,
  );
  const [subagentEffectDetail, setSubagentEffectDetail] = React.useState<{
    ownerKey: string;
    runId: string;
    generationId: string;
    revision: number;
    effects: SubagentEffectActivityV1[];
  } | null>(null);
  const [subagentDetailRequestVersion, setSubagentDetailRequestVersion] = React.useState(0);
  const [helperChatStore] = React.useState(createSubagentHelperChatStore);
  const [transcriptRefetchFailures, setTranscriptRefetchFailures] = React.useState<{
    chatId: string | null;
    byRunId: Readonly<Record<string, string>>;
  }>(EMPTY_TRANSCRIPT_REFETCH_FAILURES);
  // Whether a refresh failure may be recorded: set as soon as one is, so the
  // store subscription below never misses one that is not yet committed, and
  // otherwise taken from each update's result (`withFailureFlag`), never from
  // an effect that could run after a newer failure.
  const transcriptRefetchMayHaveFailedRef = React.useRef(false);
  const withFailureFlag = React.useCallback(
    (next: { chatId: string | null; byRunId: Readonly<Record<string, string>> }) => {
      transcriptRefetchMayHaveFailedRef.current = Object.keys(next.byRunId).length > 0;
      return next;
    },
    [],
  );
  const [subagentDetailAnnouncement, setSubagentDetailAnnouncement] =
    React.useState<SubagentDetailAnnouncementRequest | null>(null);
  const [gitOperationBusy, setGitOperationBusyState] = React.useState(false);
  const gitOperationDimmed = useDelayedFlag(gitOperationBusy, GIT_BUSY_DIM_DELAY_MS);
  const [createWorktree, setCreateWorktree] = React.useState<
    ((branchName: string) => Promise<void>) | undefined
  >();
  const [cancelAgent, setCancelAgent] = React.useState<(() => void) | undefined>();
  const fileRequestIdRef = React.useRef(0);
  const reviewRequestIdRef = React.useRef(0);
  const gitBusyCountRef = React.useRef(0);
  const toolsReturnFocusRef = React.useRef<HTMLElement | null>(null);
  const quickViewReturnFocusRef = React.useRef<HTMLElement | null>(null);
  const returnSubagentRunIdRef = React.useRef<string | null>(null);
  const pendingSubagentDeepLinkRef = React.useRef<{ chatId: string; runId: string } | null>(null);
  const subagentChatIdRef = React.useRef<string | null>(null);
  const subagentWorkspaceIdRef = React.useRef<string | null>(null);
  const subagentDetailRequestRef = React.useRef<SubagentDetailRequest | undefined>(undefined);
  const subagentDetailAnnouncementIdRef = React.useRef(0);
  const subagentStopPendingRef = React.useRef<SubagentStopPendingState>(
    EMPTY_SUBAGENT_STOP_PENDING_STATE,
  );
  const commitSubagentStopPending = React.useCallback((next: SubagentStopPendingState) => {
    if (next === subagentStopPendingRef.current) return;
    subagentStopPendingRef.current = next;
    setSubagentStopPending(next);
  }, []);
  const subagentViews = React.useMemo(
    () =>
      subagentsEnabled && subagents.chatId && subagents.workspaceId
        ? buildSubagentRunViews(
            subagents.chatId,
            subagents.references,
            [
              ...subagents.loadedSnapshots,
              ...subagents.handoffSnapshots,
              ...subagents.backgroundSnapshots,
              ...subagents.liveSnapshots,
            ],
            subagents.workspaceId,
          )
        : [],
    [
      subagents.backgroundSnapshots,
      subagents.chatId,
      subagents.handoffSnapshots,
      subagents.liveSnapshots,
      subagents.loadedSnapshots,
      subagents.references,
      subagents.workspaceId,
      subagentsEnabled,
    ],
  );
  const selectedSubagentView = subagentViews.find((entry) => entry.runId === selectedSubagentRunId);
  const selectedSubagentGenerationId = selectedSubagentView?.generationId;
  const selectedSubagentReferenceMessageId = selectedSubagentView?.referenceMessageId;

  const surfaceStateRef = React.useRef(surfaceState);
  const surfaceLayoutRef = React.useRef(surfaceLayout);
  const navigationOwnerRef = React.useRef(navigationOwner);
  const activeIdRef = React.useRef(activeId);
  const activeChatRef = React.useRef(activeChat);
  const terminalHideRef = React.useRef(terminal.hide);
  const subagentViewsRef = React.useRef(subagentViews);
  const selectedSubagentRunIdRef = React.useRef(selectedSubagentRunId);
  const selectedSubagentReferenceMessageIdRef = React.useRef(selectedSubagentReferenceMessageId);
  const transcriptRefetchFailuresRef = React.useRef(transcriptRefetchFailures);
  React.useLayoutEffect(() => {
    surfaceStateRef.current = surfaceState;
    surfaceLayoutRef.current = surfaceLayout;
    navigationOwnerRef.current = navigationOwner;
    activeIdRef.current = activeId;
    activeChatRef.current = activeChat;
    terminalHideRef.current = terminal.hide;
    subagentViewsRef.current = subagentViews;
    selectedSubagentRunIdRef.current = selectedSubagentRunId;
    selectedSubagentReferenceMessageIdRef.current = selectedSubagentReferenceMessageId;
    transcriptRefetchFailuresRef.current = transcriptRefetchFailures;
  });

  const rememberFocus = React.useCallback((surface: EnvironmentSurface) => {
    if (!(document.activeElement instanceof HTMLElement)) return;
    const target = surface === "tools" ? toolsReturnFocusRef : quickViewReturnFocusRef;
    target.current = document.activeElement;
  }, []);

  const [designDockInset, setDesignDockInset] = React.useState<number | null>(null);
  const reportDesignDockInset = React.useCallback((inset: number | null) => {
    setDesignDockInset(
      inset !== null && Number.isFinite(inset) && inset >= 0 ? Math.round(inset) : null,
    );
  }, []);

  const reportSurfaceLayout = React.useCallback(
    (layout: { inline: boolean; width: number; stacked?: boolean } | null) => {
      const next = {
        inline: layout?.inline ?? false,
        width: layout?.width ?? 0,
        stacked: layout?.stacked ?? false,
      };
      setSurfaceLayout((current) =>
        current.inline === next.inline &&
        current.width === next.width &&
        current.stacked === next.stacked
          ? current
          : next,
      );
    },
    [],
  );

  const showTools = React.useCallback(
    (nextTab?: EnvironmentPanelTab, returnTarget?: HTMLElement | null) => {
      const resolvedTab = nextTab
        ? normalizeEnvironmentPanelTab(nextTab, subagentsEnabled, devicesEnabled)
        : "new-tab";
      const activeElement = document.activeElement;
      const focusOutsideSurface =
        activeElement instanceof HTMLElement &&
        !shouldRestoreEnvironmentFocus(activeElement, "tools");
      if (returnTarget?.isConnected) toolsReturnFocusRef.current = returnTarget;
      else if (!surfaceStateRef.current.toolsOpen || focusOutsideSurface) rememberFocus("tools");
      dispatchSurface({ type: "show-tools", tab: resolvedTab });
    },
    [devicesEnabled, rememberFocus, subagentsEnabled],
  );

  const restoreSurfaceFocus = React.useCallback((surface: EnvironmentSurface) => {
    const activeElement = document.activeElement;
    const focusInsideClosingSurface =
      activeElement instanceof HTMLElement && shouldRestoreEnvironmentFocus(activeElement, surface);
    if (!focusInsideClosingSurface) return;
    const returnRef = surface === "tools" ? toolsReturnFocusRef : quickViewReturnFocusRef;
    const replacementChip =
      surface === "tools" && returnSubagentRunIdRef.current
        ? subagentRunTranscriptTarget(returnSubagentRunIdRef.current)
        : null;
    const storedTarget = returnRef.current;
    const fallbackSelector =
      surface === "tools" ? "[data-environment-toggle]" : "[data-quick-view-toggle]";
    // Decide after the close has rendered: a target in a surface this close uncovers (a Quick
    // View row under stacked tools) is inert now but usable by the next frame.
    requestAnimationFrame(() => {
      const storedTargetAvailable =
        storedTarget?.isConnected &&
        !storedTarget.closest("[inert]") &&
        !storedTarget.closest('[aria-hidden="true"]');
      const returnTarget = storedTargetAvailable
        ? storedTarget
        : (replacementChip ??
          document.querySelector<HTMLElement>(fallbackSelector) ??
          document.querySelector<HTMLElement>("[data-app-focus-root]"));
      if (returnTarget?.isConnected) returnTarget.focus();
    });
  }, []);

  const openTools = React.useCallback(() => {
    dispatchSurface({ type: "open-tools" });
  }, []);

  const closeTools = React.useCallback(() => {
    if (gitBusyCountRef.current > 0) return;
    restoreSurfaceFocus("tools");
    dispatchSurface({ type: "close-tools" });
  }, [restoreSurfaceFocus]);

  const closeQuickView = React.useCallback(() => {
    if (gitBusyCountRef.current > 0) return;
    restoreSurfaceFocus("quick-view");
    dispatchSurface({ type: "close-quick-view" });
  }, [restoreSurfaceFocus]);

  const closeAll = React.useCallback(() => {
    if (gitBusyCountRef.current > 0) return;
    dispatchSurface({ type: "close-all" });
  }, []);

  const showQuickView = React.useCallback(() => {
    const activeElement = document.activeElement;
    const focusOutsideSurface =
      activeElement instanceof HTMLElement &&
      !shouldRestoreEnvironmentFocus(activeElement, "quick-view");
    if (!surfaceStateRef.current.quickViewOpen || focusOutsideSurface) {
      rememberFocus("quick-view");
    }
    dispatchSurface({ type: "show-quick-view" });
  }, [rememberFocus]);

  const activateSurface = React.useCallback((surface: EnvironmentSurface) => {
    dispatchSurface({ type: "activate", surface });
  }, []);

  const setTab = React.useCallback(
    (nextTab: EnvironmentPanelTab) => {
      const resolvedTab = normalizeEnvironmentPanelTab(nextTab, subagentsEnabled, devicesEnabled);
      dispatchSurface({ type: "show-tools", tab: resolvedTab });
    },
    [devicesEnabled, subagentsEnabled],
  );

  const toggleTools = React.useCallback(() => {
    if (gitBusyCountRef.current > 0) return;
    if (surfaceStateRef.current.toolsOpen) {
      restoreSurfaceFocus("tools");
    } else {
      rememberFocus("tools");
    }
    dispatchSurface({ type: "toggle-tools", tab: "new-tab" });
  }, [rememberFocus, restoreSurfaceFocus]);

  const closeTab = React.useCallback((closing: EnvironmentPanelTab) => {
    if (gitBusyCountRef.current > 0) return;
    // Closing this navigation tab hides the editor; its mounted owner retains unsaved edits.
    if (closing === "terminal") terminalHideRef.current();
    if (closing === "review") setReviewRequest(null);
    dispatchSurface({ type: "close-tab", tab: closing });
  }, []);

  React.useEffect(() => {
    const onTerminal = (event: Event) => {
      const action = (event as CustomEvent<string>).detail;
      if (action === "show") showTools("terminal");
      else {
        dispatchSurface({ type: "close-tab", tab: "terminal" });
        if (action === "bottom" && !surfaceLayoutRef.current.inline) closeTools();
      }
    };
    window.addEventListener(TERMINAL_PANEL_EVENT, onTerminal);
    return () => window.removeEventListener(TERMINAL_PANEL_EVENT, onTerminal);
  }, [showTools, closeTools]);

  const toggleQuickView = React.useCallback(() => {
    if (gitBusyCountRef.current > 0) return;
    if (surfaceStateRef.current.quickViewOpen) {
      restoreSurfaceFocus("quick-view");
    } else {
      rememberFocus("quick-view");
    }
    dispatchSurface({ type: "toggle-quick-view" });
  }, [rememberFocus, restoreSurfaceFocus]);

  const openFile = React.useCallback(
    (path: string) => {
      const ownerId = activeIdRef.current;
      if (ownerId && path) {
        setFileRequest({
          id: ++fileRequestIdRef.current,
          path,
          workspaceId: ownerId,
        });
      }
      showTools("files");
    },
    [showTools],
  );

  const hasLocalWorkspaceFolder = Boolean(activeWorkspace?.folderPath);
  const revealFile = React.useMemo<((path: string) => Promise<void>) | undefined>(() => {
    if (!hasLocalWorkspaceFolder) return undefined;
    return async (path: string) => {
      const ownerId = activeIdRef.current;
      if (!ownerId || !path) return;
      try {
        await workspacesApi.revealFile(ownerId, path);
      } catch (error: unknown) {
        toast.info(userFacingErrorMessage(error, "This file could not be revealed in its folder."));
      }
    };
  }, [hasLocalWorkspaceFolder]);

  React.useLayoutEffect(
    () =>
      browserApi.onEvent((event) => {
        if (event.type !== "show") return;
        if (
          event.presentationChatId &&
          (event.presentationChatId !== activeChat.chatId ||
            event.workspaceId !== activeChat.workspaceId)
        ) {
          // A background generation can open a page while a different chat is on
          // screen. Remember its destination without opening the foreground panel.
          const suffix = `.${JSON.stringify([event.workspaceId, event.presentationChatId])}`;
          const previous =
            parseEnvironmentPanelTab(localStorage.getItem(TAB_STORAGE_KEY + suffix)) ?? "new-tab";
          const tabs = openEnvironmentTab(
            parseEnvironmentOpenTabs(localStorage.getItem(TABS_STORAGE_KEY + suffix), previous),
            "browser",
          );
          localStorage.setItem(TABS_STORAGE_KEY + suffix, JSON.stringify({ version: 1, tabs }));
          localStorage.setItem(TAB_STORAGE_KEY + suffix, "browser");
        } else if (event.workspaceId === (activeId ?? "default")) {
          showTools("browser");
        }
      }),
    [activeId, activeChat, showTools],
  );

  const revealChatId = activeChat.chatId;
  React.useEffect(() => {
    if (!devicesEnabled) return undefined;
    // An agent-opened device gets its tab back and floats over the chat, or
    // brings its tab forward when auto-show is off.
    return devicesApi.onReveal((chatId, target) => {
      const action = deviceRevealAction({
        chatId,
        activeChatId: revealChatId,
        target: target ?? null,
        autoFloat: deviceWorkspace.autoFloat(),
        canFloat: true,
      });
      if (action === "ignore") return;
      if (target)
        deviceWorkspace.updateTabs(chatId, (tabs) => openDeviceTab(tabs, deviceTabKey(target)));
      if (action === "float" && target) deviceWorkspace.setFloating(chatId, deviceTabKey(target));
      else showTools("devices");
    });
  }, [devicesEnabled, revealChatId, showTools]);

  const artifactsTabOpen = (surfaceState.openTabs ?? [surfaceState.toolsTab]).includes("artifacts");
  const closeArtifactsTab = React.useCallback(() => {
    dispatchSurface({ type: "close-tab", tab: "artifacts" });
  }, []);

  const openReview = React.useCallback(
    (mode: EnvironmentReviewMode, options?: OpenReviewOptions) => {
      setReviewMode(mode);
      const ownerId = activeIdRef.current;
      const focusPath = normalizeWorkspaceRelativePath(options?.focusPath);
      const normalizedHighlights = (options?.highlightPaths ?? [])
        .map((path) => normalizeWorkspaceRelativePath(path))
        .filter((path): path is string => Boolean(path));
      const highlightPaths = normalizedHighlights.length
        ? [...new Set(normalizedHighlights)]
        : undefined;
      const turnId = options?.turnId;
      if (ownerId && (focusPath || highlightPaths || turnId)) {
        setReviewRequest({
          id: ++reviewRequestIdRef.current,
          mode,
          focusPath,
          highlightPaths,
          turnId,
          workspaceId: ownerId,
        });
      } else {
        setReviewRequest(null);
      }
      const owner = navigationOwnerRef.current;
      if (owner && (mode === "changes" || mode === "compare")) {
        localStorage.setItem(`${REVIEW_MODE_STORAGE_KEY}.${owner}`, mode);
      }
      showTools("review");
    },
    [showTools],
  );

  const syncSubagents = React.useCallback(
    (
      chatId: string,
      workspaceId: string,
      references: SubagentReferenceMessage[],
      liveSnapshots: SubagentRunSnapshot[],
    ) => {
      if (!subagentsEnabled) return;
      const ownedLiveSnapshots = mergeSubagentSnapshots([], liveSnapshots, {
        chatId,
        workspaceId,
      });
      const changedOwner =
        subagentChatIdRef.current !== chatId || subagentWorkspaceIdRef.current !== workspaceId;
      subagentChatIdRef.current = chatId;
      subagentWorkspaceIdRef.current = workspaceId;
      const ownerKey = subagentPanelOwnerKey(chatId, workspaceId);
      const pendingDeepLink = pendingSubagentDeepLinkRef.current;
      const matchesPendingDeepLink = pendingDeepLink?.chatId === chatId;
      if (changedOwner) {
        commitSubagentStopPending(
          replaceSubagentStopPendingOwner(subagentStopPendingRef.current, ownerKey),
        );
        subagentDetailRequestRef.current = undefined;
        setSubagentEffectDetail(null);
        setSelectedSubagentRunId(matchesPendingDeepLink ? pendingDeepLink.runId : null);
        setSubagentDetailLoading(false);
        setSubagentDetailError(null);
        if (pendingDeepLink && !matchesPendingDeepLink) {
          pendingSubagentDeepLinkRef.current = null;
        }
      }
      if (matchesPendingDeepLink) {
        returnSubagentRunIdRef.current = pendingDeepLink.runId;
        setSubagentFocusDetailVersion((version) => version + 1);
        setSubagentDetailRequestVersion((version) => version + 1);
        showTools("subagents");
      }
      const terminalRunIds = new Set(
        ownedLiveSnapshots.filter(isSubagentRunSnapshotTerminal).map((snapshot) => snapshot.runId),
      );
      commitSubagentStopPending(
        clearSubagentStopPending(subagentStopPendingRef.current, ownerKey, terminalRunIds),
      );
      commitSubagents((current) => {
        const handoff = reconcileSubagentPersistenceHandoff(
          changedOwner ? [] : current.loadedSnapshots,
          changedOwner ? [] : current.handoffSnapshots,
          changedOwner ? [] : current.liveSnapshots,
          ownedLiveSnapshots,
          references,
          { chatId, workspaceId },
        );
        const nextBackgroundSnapshots = changedOwner ? [] : current.backgroundSnapshots;
        if (
          !changedOwner &&
          current.chatId === chatId &&
          current.workspaceId === workspaceId &&
          sameArrayElements(current.references, references) &&
          sameArrayElements(current.backgroundSnapshots, nextBackgroundSnapshots) &&
          sameArrayElements(current.loadedSnapshots, handoff.loadedSnapshots) &&
          sameArrayElements(current.handoffSnapshots, handoff.handoffSnapshots) &&
          sameArrayElements(current.liveSnapshots, handoff.liveSnapshots)
        ) {
          return undefined;
        }
        return {
          chatId,
          workspaceId,
          references,
          backgroundSnapshots: nextBackgroundSnapshots,
          ...handoff,
        };
      });
    },
    [commitSubagentStopPending, commitSubagents, showTools, subagentsEnabled],
  );

  const releaseSubagents = React.useCallback(
    (chatId: string, workspaceId: string) => {
      if (subagentChatIdRef.current !== chatId || subagentWorkspaceIdRef.current !== workspaceId) {
        return;
      }
      subagentChatIdRef.current = null;
      subagentWorkspaceIdRef.current = null;
      subagentDetailRequestRef.current = undefined;
      setSubagentEffectDetail(null);
      commitSubagentStopPending(
        replaceSubagentStopPendingOwner(subagentStopPendingRef.current, null),
      );
      returnSubagentRunIdRef.current = null;
      commitSubagents(EMPTY_SUBAGENT_CONTEXT);
      setSelectedSubagentRunId(null);
      setSubagentDetailLoading(false);
      setSubagentDetailError(null);
    },
    [commitSubagentStopPending, commitSubagents],
  );

  const openSubagent = React.useCallback(
    (runId: string, returnTarget?: HTMLElement | null) => {
      if (!subagentsEnabled) return;
      pendingSubagentDeepLinkRef.current = null;
      returnSubagentRunIdRef.current = runId;
      subagentDetailRequestRef.current = undefined;
      setSelectedSubagentRunId(runId);
      setSubagentDetailLoading(
        Boolean(
          subagentViewsRef.current.find(
            (entry) => entry.runId === runId && entry.referenceMessageId && !entry.snapshot,
          ),
        ),
      );
      setSubagentFocusDetailVersion((version) => version + 1);
      setSubagentDetailRequestVersion((version) => version + 1);
      setSubagentDetailError(null);
      showTools("subagents", returnTarget);
    },
    [showTools, subagentsEnabled],
  );

  const openSubagentForChat = React.useCallback(
    (chatId: string, runId: string) => {
      if (!subagentsEnabled) return;
      if (subagentChatIdRef.current === chatId) {
        if (isSubagentSelectionValid(runId, subagentViewsRef.current)) {
          openSubagent(runId);
          return;
        }
        // Keep the deep-link pending while background runs hydrate for this chat.
        pendingSubagentDeepLinkRef.current = { chatId, runId };
        returnSubagentRunIdRef.current = runId;
        setSelectedSubagentRunId(runId);
        setSubagentFocusDetailVersion((version) => version + 1);
        setSubagentDetailRequestVersion((version) => version + 1);
        setSubagentDetailError(null);
        showTools("subagents");
        return;
      }
      pendingSubagentDeepLinkRef.current = { chatId, runId };
    },
    [openSubagent, showTools, subagentsEnabled],
  );

  const selectSubagent = React.useCallback(
    (runId: string | null) => {
      if (!subagentsEnabled) return;
      pendingSubagentDeepLinkRef.current = null;
      subagentDetailRequestRef.current = undefined;
      setSelectedSubagentRunId(runId);
      setSubagentDetailLoading(
        Boolean(
          runId &&
          subagentViewsRef.current.find(
            (entry) => entry.runId === runId && entry.referenceMessageId && !entry.snapshot,
          ),
        ),
      );
      setSubagentDetailRequestVersion((version) => version + 1);
      setSubagentDetailError(null);
    },
    [subagentsEnabled],
  );

  // A helper chat reads its saved copy again once per reason: a gap in its
  // streamed updates, a helper that started before this window opened, or a
  // run that moved while its updates stream to another window. The reader
  // keeps one read in flight per run and at most one a second. Only the
  // transcript is taken from the answer; the run record keeps its own
  // refresh. Only a rejected read is kept, so the helper chat can offer Try
  // again; an empty answer means nothing is saved yet.
  const settleTranscriptRead = React.useCallback(
    (chatId: string, runId: string, failedReason: string | null) => {
      if (failedReason !== null) transcriptRefetchMayHaveFailedRef.current = true;
      setTranscriptRefetchFailures((current) => {
        if (current.chatId !== chatId) {
          return withFailureFlag(
            failedReason ? { chatId, byRunId: { [runId]: failedReason } } : current,
          );
        }
        if (failedReason === null) {
          if (!(runId in current.byRunId)) return withFailureFlag(current);
          const { [runId]: _cleared, ...rest } = current.byRunId;
          return withFailureFlag({ chatId, byRunId: rest });
        }
        if (current.byRunId[runId] === failedReason) return withFailureFlag(current);
        return withFailureFlag({ chatId, byRunId: { ...current.byRunId, [runId]: failedReason } });
      });
    },
    [withFailureFlag],
  );
  const [transcriptReader] = React.useState(() =>
    createSubagentTranscriptReader({
      read: async (chatId, runId) => (await subagentsApi.get(chatId, runId))?.transcript ?? null,
      onTranscript: (chatId, transcript) => {
        if (subagentChatIdRef.current === chatId) helperChatStore.rememberSaved(chatId, transcript);
      },
      onSettled: (chatId, runId, failedReason) => {
        if (subagentChatIdRef.current === chatId) settleTranscriptRead(chatId, runId, failedReason);
      },
      isFinal: subagentTranscriptIsFinal,
    }),
  );
  const refetchSubagentTranscript = React.useCallback(
    (runId: string, reason: string) => {
      const chatId = subagentChatIdRef.current;
      if (!subagentsEnabled || !chatId) return;
      const skipIfLoadedAt = subagentHelperRefetchSkipRevision(reason);
      transcriptReader.request(chatId, runId, {
        reason,
        ...(skipIfLoadedAt === undefined ? {} : { skipIfLoadedAt }),
        final: subagentHelperRefetchAwaitsFinal(reason),
      });
    },
    [subagentsEnabled, transcriptReader],
  );

  const retrySubagentTranscript = React.useCallback(
    (runId: string) => {
      const chatId = subagentChatIdRef.current;
      const failures = transcriptRefetchFailuresRef.current;
      if (!subagentsEnabled || !chatId || failures.chatId !== chatId) return;
      const reason = failures.byRunId[runId];
      if (reason) {
        transcriptReader.retry(chatId, runId, reason, {
          final: subagentHelperRefetchAwaitsFinal(reason),
        });
      }
    },
    [subagentsEnabled, transcriptReader],
  );

  // Reads and failures belong to one chat. A read already started for the new
  // chat in this commit is kept; unmounting drops any read still waiting.
  React.useEffect(() => {
    transcriptReader.switchChat(subagents.chatId);
    setTranscriptRefetchFailures(() => withFailureFlag(EMPTY_TRANSCRIPT_REFETCH_FAILURES));
    return () => transcriptReader.reset(null);
  }, [subagents.chatId, transcriptReader, withFailureFlag]);

  // A finished helper's reasons are forgotten once its reads settle.
  React.useEffect(() => {
    for (const view of subagentViews) if (view.terminal) transcriptReader.finish(view.runId);
  }, [subagentViews, transcriptReader]);

  // A failure clears once the helper's conversation arrives by another way:
  // the live stream, or the saved run's own detail read. With no failure to
  // clear, a store change (every streamed token) leaves this state alone.
  React.useEffect(() => {
    let previous = helperChatStore.getState();
    return helperChatStore.subscribe(() => {
      const next = helperChatStore.getState();
      const before = previous;
      previous = next;
      if (!transcriptRefetchMayHaveFailedRef.current) return;
      setTranscriptRefetchFailures((current) => {
        if (current.chatId !== next.chatId) return withFailureFlag(current);
        const recovered = subagentHelperTranscriptsRecovered(
          before,
          next,
          Object.keys(current.byRunId),
        );
        if (recovered.length === 0) return withFailureFlag(current);
        const byRunId = { ...current.byRunId };
        for (const runId of recovered) delete byRunId[runId];
        return withFailureFlag({ chatId: current.chatId, byRunId });
      });
    });
  }, [helperChatStore, withFailureFlag]);

  const retrySubagentDetail = React.useCallback(() => {
    if (
      !subagentsEnabled ||
      !selectedSubagentRunIdRef.current ||
      !selectedSubagentReferenceMessageIdRef.current
    ) {
      return;
    }
    subagentDetailRequestRef.current = undefined;
    setSubagentDetailLoading(true);
    setSubagentDetailError(null);
    setSubagentDetailRequestVersion((version) => version + 1);
  }, [subagentsEnabled]);

  // Hydrate persisted/active background subagent runs on chat open or window
  // reload, and stay subscribed to cross-turn `chat:subagents` broadcasts for
  // the open chat (strictly chat- and workspace-scoped).
  React.useEffect(() => {
    const activeChatId = subagents.chatId;
    const activeWorkspaceId = subagents.workspaceId;
    if (!subagentsEnabled || !activeChatId || !activeWorkspaceId) return;
    let disposed = false;

    const applyBackgroundSnapshot = (snapshot: SubagentRunSnapshot) => {
      if (
        snapshot.version !== 2 ||
        snapshot.execution !== "background" ||
        snapshot.chatId !== activeChatId ||
        snapshot.workspaceId !== activeWorkspaceId
      ) {
        return;
      }
      commitSubagents((current) => {
        if (current.chatId !== activeChatId || current.workspaceId !== activeWorkspaceId) {
          return undefined;
        }
        return {
          ...current,
          backgroundSnapshots: mergeSubagentSnapshots(current.backgroundSnapshots, [snapshot], {
            chatId: activeChatId,
            workspaceId: activeWorkspaceId,
          }),
        };
      });
    };

    const unsubscribe = onNotification<{ snapshot?: unknown }>("chat:subagents", (payload) => {
      const parsed = parseSubagentRunSnapshot(payload?.snapshot);
      if (parsed) applyBackgroundSnapshot(parsed);
    });

    void subagentsApi
      .list(activeChatId)
      .then((snapshots) => {
        if (disposed) return;
        const pending = pendingSubagentDeepLinkRef.current;
        if (snapshots.length === 0) {
          if (pending?.chatId === activeChatId) {
            pendingSubagentDeepLinkRef.current = null;
          }
          return;
        }
        commitSubagents((current) => {
          if (current.chatId !== activeChatId || current.workspaceId !== activeWorkspaceId) {
            return undefined;
          }
          return {
            ...current,
            backgroundSnapshots: mergeSubagentSnapshots(current.backgroundSnapshots, snapshots, {
              chatId: activeChatId,
              workspaceId: activeWorkspaceId,
            }),
          };
        });
        if (
          pending?.chatId === activeChatId &&
          !snapshots.some((snapshot) => snapshot.runId === pending.runId)
        ) {
          pendingSubagentDeepLinkRef.current = null;
        }
      })
      .catch(() => {
        if (!disposed && pendingSubagentDeepLinkRef.current?.chatId === activeChatId) {
          pendingSubagentDeepLinkRef.current = null;
        }
      });

    return () => {
      disposed = true;
      unsubscribe();
    };
  }, [commitSubagents, subagents.chatId, subagents.workspaceId, subagentsEnabled]);

  const applyManagedSnapshot = React.useCallback(
    (chatId: string, workspaceId: string, snapshot: SubagentRunSnapshot) => {
      commitSubagents((current) => {
        if (current.chatId !== chatId || current.workspaceId !== workspaceId) return undefined;
        if (snapshot.version === 2 && snapshot.execution === "background") {
          return {
            ...current,
            backgroundSnapshots: mergeSubagentSnapshots(current.backgroundSnapshots, [snapshot], {
              chatId,
              workspaceId,
            }),
          };
        }
        return {
          ...current,
          liveSnapshots: mergeSubagentSnapshots(current.liveSnapshots, [snapshot], {
            chatId,
            workspaceId,
          }),
        };
      });
    },
    [commitSubagents],
  );

  const stopSubagent = React.useCallback(
    async (run: SubagentRunSnapshot) => {
      const chatId = subagentChatIdRef.current;
      const workspaceId = subagentWorkspaceIdRef.current;
      if (
        !subagentsEnabled ||
        run.version !== 2 ||
        !chatId ||
        !workspaceId ||
        run.chatId !== chatId ||
        run.workspaceId !== workspaceId
      ) {
        throw new Error("This subagent is no longer available to stop.");
      }
      const ownerKey = subagentPanelOwnerKey(chatId, workspaceId);
      const pending = beginSubagentStopPending(subagentStopPendingRef.current, ownerKey, run.runId);
      commitSubagentStopPending(pending.state);
      if (!pending.accepted) return;
      try {
        const result = await subagentsApi.stop(chatId, run.runId);
        if (result.action !== "stop") {
          throw new Error("Aiden returned an invalid Stop result.");
        }
        if (isSubagentRunSnapshotTerminal(result.snapshot)) {
          commitSubagentStopPending(
            clearSubagentStopPending(
              subagentStopPendingRef.current,
              ownerKey,
              new Set([run.runId]),
            ),
          );
        }
        applyManagedSnapshot(chatId, workspaceId, result.snapshot);
      } catch (error) {
        const failure = failSubagentStopPending(
          subagentStopPendingRef.current,
          ownerKey,
          run.runId,
          error instanceof Error ? error.message : "Aiden could not stop this subagent.",
        );
        if (failure.accepted) commitSubagentStopPending(failure.state);
      }
    },
    [applyManagedSnapshot, commitSubagentStopPending, subagentsEnabled],
  );

  const steerSubagent = React.useCallback(
    async (run: SubagentRunSnapshot, instruction: string) => {
      const chatId = subagentChatIdRef.current;
      const workspaceId = subagentWorkspaceIdRef.current;
      if (
        !subagentsEnabled ||
        run.version !== 2 ||
        !chatId ||
        !workspaceId ||
        run.chatId !== chatId ||
        run.workspaceId !== workspaceId
      ) {
        throw new Error("This subagent is no longer available to steer.");
      }
      const result = await subagentsApi.steer(chatId, run.runId, instruction);
      if (result.action !== "steer") {
        throw new Error("Aiden returned an invalid Steer result.");
      }
      applyManagedSnapshot(chatId, workspaceId, result.snapshot);
    },
    [applyManagedSnapshot, subagentsEnabled],
  );

  const detachSubagent = React.useCallback(
    async (run: SubagentRunSnapshot) => {
      const chatId = subagentChatIdRef.current;
      const workspaceId = subagentWorkspaceIdRef.current;
      if (
        !subagentsEnabled ||
        run.version !== 2 ||
        run.execution !== "foreground" ||
        !chatId ||
        !workspaceId ||
        run.chatId !== chatId ||
        run.workspaceId !== workspaceId
      ) {
        throw new Error("This subagent cannot be detached to the background.");
      }
      const result = await subagentsApi.detach(chatId, run.runId);
      if (result.action !== "detach") {
        throw new Error("Aiden returned an invalid Detach result.");
      }
      applyManagedSnapshot(chatId, workspaceId, result.snapshot);
      setSelectedSubagentRunId(result.snapshot.runId);
    },
    [applyManagedSnapshot, subagentsEnabled],
  );

  const retrySubagent = React.useCallback(
    async (run: SubagentRunSnapshot) => {
      const chatId = subagentChatIdRef.current;
      const workspaceId = subagentWorkspaceIdRef.current;
      if (
        !subagentsEnabled ||
        run.version !== 2 ||
        !chatId ||
        !workspaceId ||
        run.chatId !== chatId ||
        run.workspaceId !== workspaceId
      ) {
        throw new Error("This subagent cannot be run again.");
      }
      const result = await subagentsApi.retry(chatId, run.runId);
      if (result.action !== "retry") {
        throw new Error("Aiden returned an invalid Retry result.");
      }
      applyManagedSnapshot(chatId, workspaceId, result.snapshot);
      setSelectedSubagentRunId(result.snapshot.runId);
    },
    [applyManagedSnapshot, subagentsEnabled],
  );

  const discardSubagentWorktree = React.useCallback(
    async (run: SubagentRunSnapshot) => {
      const chatId = subagentChatIdRef.current;
      const workspaceId = subagentWorkspaceIdRef.current;
      if (
        !subagentsEnabled ||
        run.version !== 2 ||
        !chatId ||
        !workspaceId ||
        run.chatId !== chatId ||
        run.workspaceId !== workspaceId
      ) {
        throw new Error("This subagent worktree is no longer available to discard.");
      }
      const result = await subagentsApi.discardWorktree(chatId, run.runId);
      if (result.action !== "discard_worktree") {
        throw new Error("Aiden returned an invalid Discard worktree result.");
      }
      applyManagedSnapshot(chatId, workspaceId, result.snapshot);
    },
    [applyManagedSnapshot, subagentsEnabled],
  );

  const readSubagentWorktreeDiff = React.useCallback(
    async (run: SubagentRunSnapshot): Promise<SubagentWorktreeDiffResult> => {
      const chatId = subagentChatIdRef.current;
      const workspaceId = subagentWorkspaceIdRef.current;
      if (
        !subagentsEnabled ||
        run.version !== 2 ||
        !chatId ||
        !workspaceId ||
        run.chatId !== chatId ||
        run.workspaceId !== workspaceId
      ) {
        throw new Error("This subagent worktree diff is unavailable.");
      }
      return subagentsApi.worktreeDiff(chatId, run.runId);
    },
    [subagentsEnabled],
  );

  const [subagentEscalationsState, setSubagentEscalationsState] = React.useState<{
    chatId: string | null;
    items: SubagentPendingEscalationView[];
  }>({ chatId: null, items: [] });

  React.useEffect(() => {
    const activeChatId = subagents.chatId;
    const activeWorkspaceId = subagents.workspaceId;
    if (!subagentsEnabled || !activeChatId || !activeWorkspaceId) {
      setSubagentEscalationsState({ chatId: null, items: [] });
      return;
    }

    let disposed = false;
    const applyEscalations = (rawList: unknown) => {
      if (disposed || !Array.isArray(rawList)) return;
      const next: SubagentPendingEscalationView[] = [];
      for (const item of rawList) {
        const parsed = parseSubagentPendingEscalationView(item);
        if (parsed && parsed.chatId === activeChatId && parsed.workspaceId === activeWorkspaceId) {
          next.push(parsed);
        }
      }
      setSubagentEscalationsState({ chatId: activeChatId, items: next });
    };

    const unsubscribe = onNotification<{ chatId?: unknown; escalations?: unknown }>(
      "chat:subagent-escalations",
      (payload) => {
        if (payload?.chatId !== activeChatId) return;
        if (Array.isArray(payload.escalations)) {
          applyEscalations(payload.escalations);
        } else {
          void subagentsApi
            .escalations(activeChatId)
            .then(applyEscalations)
            .catch(() => undefined);
        }
      },
    );

    void subagentsApi
      .escalations(activeChatId)
      .then((list) => {
        applyEscalations(list);
      })
      .catch(() => {
        if (!disposed) {
          setSubagentEscalationsState({ chatId: activeChatId, items: [] });
        }
      });

    return () => {
      disposed = true;
      unsubscribe();
    };
  }, [subagents.chatId, subagents.workspaceId, subagentsEnabled]);

  const answerSubagentEscalation = React.useCallback(
    async (escalation: SubagentPendingEscalationView, reply: string) => {
      const chatId = subagentChatIdRef.current;
      const workspaceId = subagentWorkspaceIdRef.current;
      if (
        !subagentsEnabled ||
        !chatId ||
        !workspaceId ||
        escalation.chatId !== chatId ||
        escalation.workspaceId !== workspaceId
      ) {
        throw new Error("This helper question is no longer available.");
      }
      const result = await subagentsApi.answerEscalation({
        chatId,
        runId: escalation.runId,
        escalationId: escalation.escalationId,
        reply,
      });
      if (!result.answered) {
        setSubagentEscalationsState((current) =>
          current.chatId === chatId
            ? {
                chatId,
                items: current.items.filter(
                  (entry) => entry.escalationId !== escalation.escalationId,
                ),
              }
            : current,
        );
        throw new Error("This helper question is no longer waiting for a reply.");
      }
      setSubagentEscalationsState((current) =>
        current.chatId === chatId
          ? {
              chatId,
              items: current.items.filter(
                (entry) => entry.escalationId !== escalation.escalationId,
              ),
            }
          : current,
      );
    },
    [subagentsEnabled],
  );

  const visibleSubagentEscalations =
    subagentEscalationsState.chatId === subagents.chatId
      ? subagentEscalationsState.items
      : NO_SUBAGENT_ESCALATIONS;

  React.useEffect(() => {
    if (!subagents.chatId || !subagents.workspaceId) return;
    const ownerKey = subagentPanelOwnerKey(subagents.chatId, subagents.workspaceId);
    const terminalRunIds = new Set<string>();
    for (const view of subagentViews) {
      const state = view.snapshot?.state;
      if (
        state === "completed" ||
        state === "failed" ||
        state === "timed_out" ||
        state === "interrupted" ||
        state === "stopped" ||
        state === "unknown"
      ) {
        terminalRunIds.add(view.runId);
      }
    }
    commitSubagentStopPending(
      clearSubagentStopPending(subagentStopPendingRef.current, ownerKey, terminalRunIds),
    );
  }, [commitSubagentStopPending, subagentViews, subagents.chatId, subagents.workspaceId]);

  const announceSubagentDetail = React.useCallback(
    (ownerKey: string, message: string) => {
      if (
        !subagentsEnabled ||
        !message ||
        ownerKey !==
          subagentPanelOwnerKey(subagentChatIdRef.current, subagentWorkspaceIdRef.current)
      ) {
        return;
      }
      setSubagentDetailAnnouncement({
        id: ++subagentDetailAnnouncementIdRef.current,
        ownerKey,
        message,
      });
    },
    [subagentsEnabled],
  );

  React.useEffect(() => {
    if (!subagentsEnabled) return;
    const pending = pendingSubagentDeepLinkRef.current;
    if (pending && subagents.chatId === pending.chatId) {
      if (isSubagentSelectionValid(pending.runId, subagentViews)) {
        pendingSubagentDeepLinkRef.current = null;
        if (selectedSubagentRunId !== pending.runId) {
          setSelectedSubagentRunId(pending.runId);
        }
        return;
      }
      // Preserve pending deep-linked selection until hydration resolves for this chat.
      if (selectedSubagentRunId === pending.runId) {
        return;
      }
    }
    const resolved = resolveSubagentSelection(selectedSubagentRunId ?? undefined, subagentViews);
    if (selectedSubagentRunId && !isSubagentSelectionValid(selectedSubagentRunId, subagentViews)) {
      subagentDetailRequestRef.current = undefined;
      setSelectedSubagentRunId(resolved ?? null);
      return;
    }
    if (surfaceState.toolsOpen && tab === "subagents" && !selectedSubagentRunId && resolved) {
      setSelectedSubagentRunId(resolved);
      setSubagentDetailLoading(
        Boolean(
          subagentViews.find(
            (entry) => entry.runId === resolved && entry.referenceMessageId && !entry.snapshot,
          ),
        ),
      );
    }
  }, [
    selectedSubagentRunId,
    subagents.chatId,
    subagentViews,
    subagentsEnabled,
    surfaceState.toolsOpen,
    tab,
  ]);

  React.useEffect(() => {
    if (!subagentsEnabled) return;
    const chatId = subagents.chatId;
    const workspaceId = subagents.workspaceId;
    const runId = selectedSubagentRunId;
    subagentDetailRequestRef.current = undefined;
    if (
      !chatId ||
      !workspaceId ||
      !runId ||
      !selectedSubagentGenerationId ||
      !selectedSubagentReferenceMessageId
    ) {
      setSubagentDetailLoading(false);
      setSubagentDetailError(null);
      return;
    }
    const request = captureSubagentDetailRequest(
      chatId,
      {
        runId,
        generationId: selectedSubagentGenerationId,
      },
      workspaceId,
    );
    const requestBaselineSnapshot = mergeSubagentSnapshots(
      [],
      [
        ...subagentsRef.current.loadedSnapshots,
        ...subagentsRef.current.handoffSnapshots,
        ...subagentsRef.current.liveSnapshots,
      ],
      { chatId, workspaceId },
    ).find(
      (snapshot) =>
        snapshot.runId === runId && snapshot.generationId === selectedSubagentGenerationId,
    );
    subagentDetailRequestRef.current = request;
    setSubagentDetailLoading(true);
    setSubagentDetailError(null);
    void subagentsApi
      .get(chatId, runId)
      .then((detail) => {
        const safeSnapshot = resolveSubagentDetailResult(
          request,
          subagentDetailRequestRef.current,
          subagentChatIdRef.current ?? "",
          selectedSubagentRunId ?? undefined,
          detail?.snapshot,
          requestBaselineSnapshot,
        );
        const requestIsCurrent =
          request === subagentDetailRequestRef.current &&
          subagentChatIdRef.current === chatId &&
          subagentWorkspaceIdRef.current === workspaceId &&
          selectedSubagentRunId === runId;
        if (!requestIsCurrent) return;
        if (!safeSnapshot) {
          setSubagentDetailError("Aiden could not refresh this saved subagent.");
          return;
        }
        const accepted = commitSubagents((current) => {
          if (current.chatId !== chatId || current.workspaceId !== workspaceId) return undefined;
          const merged = mergeSubagentHistorySnapshot(
            current.loadedSnapshots,
            current.handoffSnapshots,
            current.liveSnapshots,
            safeSnapshot,
            { chatId, workspaceId },
          );
          if (!merged.accepted) return undefined;
          return {
            ...current,
            loadedSnapshots: merged.loadedSnapshots,
          };
        });
        if (!accepted) {
          setSubagentDetailError("Aiden could not refresh this saved subagent.");
          return;
        }
        if (detail?.transcript) {
          helperChatStore.rememberSaved(chatId, detail.transcript);
          // A finished helper's copy saved before it ended does not count as
          // read: its final save is still on its way.
          if (
            subagentHelperIsActive(safeSnapshot.state) ||
            subagentTranscriptIsFinal(detail.transcript)
          ) {
            transcriptReader.noteLoaded(chatId, runId, safeSnapshot.revision);
          }
        }
        setSubagentEffectDetail({
          ownerKey: subagentPanelOwnerKey(chatId, workspaceId),
          runId,
          generationId: safeSnapshot.generationId,
          revision: safeSnapshot.revision,
          effects: detail?.effects ?? [],
        });
      })
      .catch((error: unknown) => {
        if (
          request === subagentDetailRequestRef.current &&
          subagentChatIdRef.current === chatId &&
          subagentWorkspaceIdRef.current === workspaceId
        ) {
          setSubagentDetailError(
            error instanceof Error ? error.message : "Aiden could not load this subagent.",
          );
        }
      })
      .finally(() => {
        if (
          request === subagentDetailRequestRef.current &&
          subagentChatIdRef.current === chatId &&
          subagentWorkspaceIdRef.current === workspaceId
        ) {
          setSubagentDetailLoading(false);
        }
      });
  }, [
    selectedSubagentRunId,
    selectedSubagentGenerationId,
    selectedSubagentReferenceMessageId,
    subagents.chatId,
    subagents.workspaceId,
    subagentDetailRequestVersion,
    subagentsEnabled,
    commitSubagents,
    helperChatStore,
    transcriptReader,
  ]);

  React.useEffect(() => {
    setRendererLifecycleGuard({ dirty: false, saving: false });
    setEditorState({ ...EMPTY_EDITOR_STATE, workspaceId: activeId });
  }, [activeId]);

  const reportEditorState = React.useCallback(
    (next: FilesEditorState, options?: FilesEditorStateChangeOptions) => {
      setRendererLifecycleGuard(
        { dirty: next.dirty, saving: next.saving },
        { touch: options?.touch },
      );
      setEditorState((current) =>
        current.workspaceId === next.workspaceId &&
        current.path === next.path &&
        current.dirty === next.dirty &&
        current.saving === next.saving
          ? current
          : next,
      );
    },
    [],
  );

  const setGitOperationBusy = React.useCallback((busy: boolean) => {
    gitBusyCountRef.current = Math.max(0, gitBusyCountRef.current + (busy ? 1 : -1));
    const nextBusy = gitBusyCountRef.current > 0;
    setRendererLifecycleGuard({ gitBusy: nextBusy });
    setGitOperationBusyState(nextBusy);
  }, []);

  React.useEffect(
    () => () => {
      gitBusyCountRef.current = 0;
      setRendererLifecycleGuard({
        dirty: false,
        gitBusy: false,
        saving: false,
      });
    },
    [],
  );

  const setCreateWorktreeHandler = React.useCallback(
    (handler: ((branchName: string) => Promise<void>) | null) => {
      setCreateWorktree(() => handler ?? undefined);
    },
    [],
  );
  const setCancelAgentHandler = React.useCallback((handler: (() => void) | null) => {
    setCancelAgent(() => handler ?? undefined);
  }, []);

  React.useLayoutEffect(() => {
    // A switch commits the previous surface once before the restored
    // navigation renders. Persist tab navigation only when an explicit chat
    // owns it so non-chat mounts and transitions (e.g. Bots, Settings, initial
    // mount before a chat activates) neither clobber unmigrated legacy keys nor
    // recreate the retired unsuffixed keys.
    if ((surfaceState.navigationOwner ?? null) !== navigationOwner) return;
    if (navigationOwner) {
      const suffix = `.${navigationOwner}`;
      localStorage.setItem(
        TABS_STORAGE_KEY + suffix,
        JSON.stringify({ version: 1, tabs: surfaceState.openTabs ?? [surfaceState.toolsTab] }),
      );
      localStorage.setItem(TAB_STORAGE_KEY + suffix, surfaceState.toolsTab);
    }
    localStorage.setItem(OPEN_STORAGE_KEY, surfaceState.toolsOpen ? "1" : "0");
    localStorage.setItem(QUICK_VIEW_OPEN_STORAGE_KEY, surfaceState.quickViewOpen ? "1" : "0");
    if (surfaceState.frontSurface) {
      localStorage.setItem(FRONT_SURFACE_STORAGE_KEY, surfaceState.frontSurface);
    } else {
      localStorage.removeItem(FRONT_SURFACE_STORAGE_KEY);
    }
  }, [surfaceState, navigationOwner]);

  const activeEditorState = editorState.workspaceId === activeId ? editorState : EMPTY_EDITOR_STATE;
  const displayedSubagentSelection = subagentPanelSelectionState(
    subagentViews,
    selectedSubagentRunId,
    surfaceState.toolsOpen && tab === "subagents",
    subagentDetailLoading,
    subagentDetailError,
  );
  const displayedSubagentView = subagentViews.find(
    (view) => view.runId === displayedSubagentSelection.runId,
  );
  const gitMutationBlockedReason = gitOperationBusy
    ? "Wait for the current Git operation to finish."
    : agentBusy
      ? "Stop the current response before changing Git state."
      : activeEditorState.saving
        ? "Wait for the open file to finish saving before changing Git state."
        : activeEditorState.dirty
          ? "Save or discard the open file's edits before changing Git state."
          : null;
  const surfaceMode: EnvironmentSurfaceMode = !surfaceState.toolsOpen
    ? "closed"
    : surfaceLayout.inline
      ? "tools-pinned"
      : "tools-floating";
  // Floating layouts do not have enough guaranteed room for both the tools
  // surface and Assistant. Let Assistant layer at the normal chat edge there.
  // Design mode keeps the pill clear of its canvas controls.
  const dockRightInset =
    designDockInset ?? (surfaceState.toolsOpen && surfaceLayout.inline ? surfaceLayout.width : 0);
  const toolsPresented =
    surfaceState.toolsOpen && (!surfaceLayout.stacked || surfaceState.frontSurface === "tools");

  const activeContextDetails =
    contextDetails?.chat.id === activeChat.chatId ? contextDetails : null;
  const openTabs = React.useMemo(
    () => surfaceState.openTabs ?? [surfaceState.toolsTab],
    [surfaceState.openTabs, surfaceState.toolsTab],
  );
  const subagentOwnerKey = subagentPanelOwnerKey(subagents.chatId, subagents.workspaceId);
  const subagentDetailEffects =
    subagentEffectDetail?.ownerKey === subagentOwnerKey &&
    subagentEffectDetail.runId === displayedSubagentSelection.runId &&
    subagentEffectDetail.generationId === displayedSubagentView?.generationId &&
    subagentEffectDetail.revision === displayedSubagentView?.snapshot?.revision
      ? subagentEffectDetail.effects
      : NO_SUBAGENT_EFFECTS;
  const subagentStopPendingRunIds =
    subagentStopPending.ownerKey === subagentOwnerKey
      ? subagentStopPending.runIds
      : NO_SUBAGENT_STOP_PENDING_RUN_IDS;
  const subagentStopErrorsByRunId =
    subagentStopPending.ownerKey === subagentOwnerKey
      ? subagentStopPending.errors
      : NO_TRANSCRIPT_REFETCH_FAILURES;
  const subagentTranscriptRefetchFailures =
    transcriptRefetchFailures.chatId === subagents.chatId
      ? transcriptRefetchFailures.byRunId
      : NO_TRANSCRIPT_REFETCH_FAILURES;

  const actionsValue = React.useMemo<EnvironmentActionsContextValue>(
    () => ({
      subagentsEnabled,
      devicesEnabled,
      closeTab,
      setContextDetails,
      setActiveChat,
      closeAll,
      openTools,
      closeTools,
      closeQuickView,
      reportSurfaceLayout,
      reportDesignDockInset,
      setTab,
      showTools,
      showQuickView,
      activateSurface,
      toggleTools,
      toggleQuickView,
      openFile,
      revealFile,
      openReview,
      announceSubagentDetail,
      syncSubagents,
      releaseSubagents,
      openSubagent,
      openSubagentForChat,
      selectSubagent,
      retrySubagentDetail,
      refetchSubagentTranscript,
      retrySubagentTranscript,
      stopSubagent,
      steerSubagent,
      detachSubagent,
      retrySubagent,
      discardSubagentWorktree,
      readSubagentWorktreeDiff,
      answerSubagentEscalation,
      reportEditorState,
      setAgentBusy,
      setCancelAgentHandler,
      setGitOperationBusy,
      setCreateWorktreeHandler,
    }),
    [
      activateSurface,
      announceSubagentDetail,
      answerSubagentEscalation,
      closeAll,
      closeQuickView,
      closeTab,
      closeTools,
      detachSubagent,
      devicesEnabled,
      discardSubagentWorktree,
      openFile,
      openReview,
      openSubagent,
      openSubagentForChat,
      openTools,
      readSubagentWorktreeDiff,
      refetchSubagentTranscript,
      releaseSubagents,
      reportDesignDockInset,
      reportEditorState,
      reportSurfaceLayout,
      retrySubagent,
      retrySubagentDetail,
      retrySubagentTranscript,
      revealFile,
      selectSubagent,
      setActiveChat,
      setAgentBusy,
      setCancelAgentHandler,
      setCreateWorktreeHandler,
      setGitOperationBusy,
      setTab,
      showQuickView,
      showTools,
      steerSubagent,
      stopSubagent,
      subagentsEnabled,
      syncSubagents,
      toggleQuickView,
      toggleTools,
    ],
  );

  const guardsValue = React.useMemo<EnvironmentGuardsContextValue>(
    () => ({
      editorState: activeEditorState,
      agentBusy,
      gitOperationBusy,
      gitOperationDimmed,
      gitMutationBlockedReason,
      cancelAgent,
      createWorktree,
    }),
    [
      activeEditorState,
      agentBusy,
      cancelAgent,
      createWorktree,
      gitMutationBlockedReason,
      gitOperationBusy,
      gitOperationDimmed,
    ],
  );

  const surfaceValue = React.useMemo<EnvironmentSurfaceContextValue>(
    () => ({
      toolsOpen: surfaceState.toolsOpen,
      toolsPresented,
      openTabs,
      activeChat,
      navigationOwner: surfaceState.navigationOwner ?? null,
      quickViewOpen: surfaceState.quickViewOpen,
      frontSurface: surfaceState.frontSurface,
      surfaceMode,
      tab,
      subagentsEnabled,
      devicesEnabled,
      reviewMode,
      reviewRequest,
      fileRequest,
    }),
    [
      activeChat,
      devicesEnabled,
      fileRequest,
      openTabs,
      reviewMode,
      reviewRequest,
      subagentsEnabled,
      surfaceMode,
      surfaceState.frontSurface,
      surfaceState.navigationOwner,
      surfaceState.quickViewOpen,
      surfaceState.toolsOpen,
      tab,
      toolsPresented,
    ],
  );

  const subagentsValue = React.useMemo<EnvironmentSubagentsContextValue>(
    () => ({
      subagentsEnabled,
      subagents,
      subagentViews,
      selectedSubagentRunId: displayedSubagentSelection.runId,
      subagentFocusDetailVersion,
      subagentDetailLoading: displayedSubagentSelection.loading,
      subagentDetailError,
      subagentDetailEffects,
      subagentStopPendingRunIds,
      subagentStopErrorsByRunId,
      subagentTranscriptRefetchFailures,
      subagentEscalations: visibleSubagentEscalations,
    }),
    [
      displayedSubagentSelection.loading,
      displayedSubagentSelection.runId,
      subagentDetailEffects,
      subagentDetailError,
      subagentFocusDetailVersion,
      subagentStopErrorsByRunId,
      subagentStopPendingRunIds,
      subagentTranscriptRefetchFailures,
      subagentViews,
      subagents,
      subagentsEnabled,
      visibleSubagentEscalations,
    ],
  );

  const value = React.useMemo<EnvironmentPanelContextValue>(
    () => ({
      ...surfaceValue,
      ...subagentsValue,
      ...guardsValue,
      ...actionsValue,
      contextDetails: activeContextDetails,
      dockRightInset,
      artifacts: EMPTY_ARTIFACTS_STATE,
      artifactsOffered: false,
      selectedArtifactId: null,
      selectArtifact: NOOP_SELECT_ARTIFACT,
    }),
    [actionsValue, activeContextDetails, dockRightInset, guardsValue, subagentsValue, surfaceValue],
  );
  return (
    <EnvironmentActionsContext.Provider value={actionsValue}>
      <EnvironmentGuardsContext.Provider value={guardsValue}>
        <EnvironmentDockInsetContext.Provider value={dockRightInset}>
          <EnvironmentSurfaceContext.Provider value={surfaceValue}>
            <EnvironmentSubagentsContext.Provider value={subagentsValue}>
              <EnvironmentContextDetailsContext.Provider value={activeContextDetails}>
                <EnvironmentPanelContext.Provider value={value}>
                  <SubagentHelperChatStoreContext.Provider value={helperChatStore}>
                    <LinkOpenerProvider
                      workspaceId={activeId ?? null}
                      presentationChatId={
                        activeChat.workspaceId === activeId ? activeChat.chatId : null
                      }
                      workspaceFolder={activeWorkspace?.folderPath ?? null}
                      onOpenWorkspaceFile={openFile}
                    >
                      {subagentsEnabled ? (
                        <SubagentLiveAnnouncer
                          ownerKey={subagentPanelOwnerKey(subagents.chatId, subagents.workspaceId)}
                          runs={subagents.liveSnapshots}
                          detailRequest={subagentDetailAnnouncement}
                        />
                      ) : null}
                      <EnvironmentArtifactsProvider
                        activeId={activeId}
                        activeChat={activeChat}
                        artifactsTabOpen={artifactsTabOpen}
                        showTools={showTools}
                        closeArtifactsTab={closeArtifactsTab}
                      >
                        {children}
                      </EnvironmentArtifactsProvider>
                    </LinkOpenerProvider>
                  </SubagentHelperChatStoreContext.Provider>
                </EnvironmentPanelContext.Provider>
              </EnvironmentContextDetailsContext.Provider>
            </EnvironmentSubagentsContext.Provider>
          </EnvironmentSurfaceContext.Provider>
        </EnvironmentDockInsetContext.Provider>
      </EnvironmentGuardsContext.Provider>
    </EnvironmentActionsContext.Provider>
  );
}

/**
 * Environment panel state without subscribing to volatile workspace artifact
 * loads. Use in layout/chat surfaces that do not read `artifacts`,
 * `artifactsOffered`, or `selectedArtifactId` so switching workspaces does not
 * re-render them twice when `workspaceArtifacts:list` settles.
 */
export function useEnvironmentPanelCore(): EnvironmentPanelContextValue {
  const context = React.useContext(EnvironmentPanelContext);
  if (!context)
    throw new Error("useEnvironmentPanelCore must be used inside EnvironmentPanelProvider.");
  return context;
}

function useEnvironmentSlice<T>(
  context: React.Context<T | undefined>,
  hookName: string,
  pickLegacy: (panel: EnvironmentPanelContextValue) => T,
): T {
  const slice = React.useContext(context);
  if (slice !== undefined) return slice;
  const legacy = React.use(EnvironmentPanelContext);
  if (!legacy) throw new Error(`${hookName} must be used inside EnvironmentPanelProvider.`);
  return pickLegacy(legacy);
}

export function useEnvironmentActions(): EnvironmentActionsContextValue {
  return useEnvironmentSlice(
    EnvironmentActionsContext,
    "useEnvironmentActions",
    (legacy) => legacy,
  );
}

export function useEnvironmentGuards(): EnvironmentGuardsContextValue {
  return useEnvironmentSlice(EnvironmentGuardsContext, "useEnvironmentGuards", (legacy) => legacy);
}

export function useEnvironmentDockInset(): number {
  return useEnvironmentSlice(
    EnvironmentDockInsetContext,
    "useEnvironmentDockInset",
    (legacy) => legacy.dockRightInset,
  );
}

export function useEnvironmentSurface(): EnvironmentSurfaceContextValue {
  return useEnvironmentSlice(
    EnvironmentSurfaceContext,
    "useEnvironmentSurface",
    (legacy) => legacy,
  );
}

export function useEnvironmentSubagents(): EnvironmentSubagentsContextValue {
  return useEnvironmentSlice(
    EnvironmentSubagentsContext,
    "useEnvironmentSubagents",
    (legacy) => legacy,
  );
}

export function useEnvironmentContextDetails(): ChatContextDetails | null {
  return useEnvironmentSlice(
    EnvironmentContextDetailsContext,
    "useEnvironmentContextDetails",
    (legacy) => legacy.contextDetails,
  );
}

export function useEnvironmentArtifacts(): EnvironmentArtifactsContextValue {
  const artifacts = React.useContext(EnvironmentArtifactsContext);
  if (artifacts !== null) return artifacts;
  const legacy = React.use(EnvironmentPanelContext);
  if (!legacy) {
    throw new Error("useEnvironmentArtifacts must be used inside EnvironmentPanelProvider.");
  }
  return legacy;
}

export function useEnvironmentArtifactsOffered(): boolean {
  const offered = React.useContext(EnvironmentArtifactsOfferedContext);
  if (offered !== undefined) return offered;
  const legacy = React.use(EnvironmentPanelContext);
  if (!legacy) {
    throw new Error("useEnvironmentArtifactsOffered must be used inside EnvironmentPanelProvider.");
  }
  return legacy.artifactsOffered;
}

export function useOptionalEnvironmentActions(): EnvironmentActionsContextValue | null {
  const actions = React.useContext(EnvironmentActionsContext);
  if (actions !== undefined) return actions;
  return React.use(EnvironmentPanelContext);
}

export function useOptionalEnvironmentSubagents(): EnvironmentSubagentsContextValue | null {
  const subagents = React.useContext(EnvironmentSubagentsContext);
  if (subagents !== undefined) return subagents;
  return React.use(EnvironmentPanelContext);
}

/**
 * The helpers panel with the helper chat wired in. It reads only the selected
 * helper's slices of the helper chat state, so another helper's streamed
 * tokens do not redraw the panel.
 */
export function useEnvironmentPanel(): EnvironmentPanelContextValue {
  const context = React.useContext(EnvironmentPanelContext);
  const artifactsContext = React.useContext(EnvironmentArtifactsContext);
  const merged = React.useMemo(
    () => (context && artifactsContext ? { ...context, ...artifactsContext } : context),
    [context, artifactsContext],
  );
  if (!merged) throw new Error("useEnvironmentPanel must be used inside EnvironmentPanelProvider.");
  return merged;
}

/** CSS lengths in px or rem, as the chat column tokens are written; `none` is unbounded. */
function cssLength(value: string, rootFontSize: number, fallback: number): number {
  if (value.trim() === "none") return Number.POSITIVE_INFINITY;
  const amount = Number.parseFloat(value);
  if (!Number.isFinite(amount)) return fallback;
  return value.trim().endsWith("rem") ? amount * rootFontSize : amount;
}

/** The chat column's maximum width and inner gutter, read from its CSS tokens as Appearance sets them. */
function useChatColumnMetrics(): { maxWidth: number; gutter: number } {
  const [metrics, setMetrics] = React.useState({ maxWidth: 832, gutter: 96 });
  React.useLayoutEffect(() => {
    const root = document.documentElement;
    const read = () => {
      const style = getComputedStyle(root);
      const rootFontSize = Number.parseFloat(style.fontSize) || 16;
      const next = {
        maxWidth: cssLength(style.getPropertyValue("--chat-content-max-width"), rootFontSize, 832),
        gutter: cssLength(style.getPropertyValue("--aiden-dock-gutter"), rootFontSize, 96),
      };
      setMetrics((current) =>
        current.maxWidth === next.maxWidth && current.gutter === next.gutter ? current : next,
      );
    };
    read();
    const observer = new MutationObserver(read);
    observer.observe(root, { attributes: true, attributeFilter: ["style", "data-chat-width"] });
    return () => observer.disconnect();
  }, []);
  return metrics;
}

/** Where the panel stood when design mode began, kept so a reload mid-design still restores it. */
const DESIGN_SAVED_WORKBENCH_STORAGE_KEY = "aiden-agent.design.saved-workbench";

interface SavedWorkbench {
  version: 1;
  tab: EnvironmentPanelTab;
  /** Chat whose `tab` was captured, or null when no local chat owned navigation. */
  tabOwner?: string | null;
  toolsOpen: boolean;
  quickViewOpen: boolean;
  width: number;
}

function readSavedWorkbench(): SavedWorkbench | null {
  try {
    const raw = localStorage.getItem(DESIGN_SAVED_WORKBENCH_STORAGE_KEY);
    if (!raw) return null;
    const value = JSON.parse(raw) as Partial<SavedWorkbench> | null;
    const tab = parseEnvironmentPanelTab(typeof value?.tab === "string" ? value.tab : null);
    if (
      value?.version !== 1 ||
      !tab ||
      typeof value.width !== "number" ||
      !Number.isFinite(value.width)
    ) {
      return null;
    }
    const tabOwner = typeof value.tabOwner === "string" ? value.tabOwner : null;
    return {
      version: 1,
      tab,
      tabOwner,
      toolsOpen: value.toolsOpen === true,
      quickViewOpen: value.quickViewOpen === true,
      width: value.width,
    };
  } catch {
    return null;
  }
}

/** Whether a design-mode chat is showing, and so owns the space the panel would take. */
export type WorkbenchDesignState = "active" | "inactive" | "pending";

/**
 * Always closes the panel and Quick View when design mode begins and puts
 * their tab, width and open state back when it ends. It reacts to the current state, not
 * to a transition, so switching between a design chat and a normal chat (or a
 * reload in design mode) lands in the right place. It runs before paint, so
 * the wrong layout never shows.
 */
function useDesignWorkbenchSuspension(
  design: WorkbenchDesignState,
  chatId: string | undefined,
  surface: EnvironmentSurfaceContextValue,
  actions: EnvironmentActionsContextValue,
  panelWidth: WorkbenchWidthState,
): void {
  const workbench = { surface, actions, panelWidth, chatId };
  const workbenchRef = React.useRef(workbench);
  React.useInsertionEffect(() => {
    workbenchRef.current = workbench;
  });
  React.useLayoutEffect(() => {
    if (design === "pending") return;
    const {
      surface: wbSurface,
      actions: wbActions,
      panelWidth: wbPanelWidth,
      chatId: wbChatId,
    } = workbenchRef.current;
    const { tab, activeChat, navigationOwner, toolsOpen, quickViewOpen } = wbSurface;
    const { openTools, showTools, closeTools, showQuickView, closeQuickView } = wbActions;
    const { preferredWidth, commitPreferredWidth } = wbPanelWidth;
    const currentChatId = wbChatId ?? activeChat.chatId;
    const saved = readSavedWorkbench();
    if (design === "active") {
      // A saved snapshot outlives a reload (or crash) mid-design; it still holds
      // what the person had before entry only while both surfaces are still
      // closed. An open surface means it is stale, so the current state wins.
      if (!saved || toolsOpen || quickViewOpen) {
        const snapshot: SavedWorkbench = {
          version: 1,
          tab,
          tabOwner: navigationOwner,
          toolsOpen,
          quickViewOpen,
          width: preferredWidth,
        };
        try {
          localStorage.setItem(DESIGN_SAVED_WORKBENCH_STORAGE_KEY, JSON.stringify(snapshot));
        } catch {
          // Without storage the panel still closes; it reopens as it was only in this window.
        }
      }
      if (toolsOpen) closeTools();
      if (quickViewOpen) closeQuickView();
      return;
    }
    if (!saved) return;
    localStorage.removeItem(DESIGN_SAVED_WORKBENCH_STORAGE_KEY);
    if (Math.round(saved.width) !== Math.round(preferredWidth)) commitPreferredWidth(saved.width);
    // Only apply `saved.tab` when the saved tab belonged to this same chat (or
    // there is no chat-scoped navigation, e.g. reload into an isolated shell).
    // Otherwise open/close the panel without overwriting per-chat navigation.
    const expectedOwner = currentChatId
      ? JSON.stringify([activeChat.workspaceId, currentChatId])
      : null;
    const sameTabOwner = !saved.tabOwner || !expectedOwner || saved.tabOwner === expectedOwner;
    if (sameTabOwner) {
      if (saved.toolsOpen) {
        if (!toolsOpen || tab !== saved.tab) showTools(saved.tab);
      } else if (tab !== saved.tab) {
        // Select the saved tab without leaving the panel open.
        showTools(saved.tab);
        closeTools();
      } else if (toolsOpen) {
        closeTools();
      }
    } else if (saved.toolsOpen) {
      if (!toolsOpen) openTools();
    } else if (toolsOpen) {
      closeTools();
    }
    if (saved.quickViewOpen && !quickViewOpen) showQuickView();
    else if (!saved.quickViewOpen && quickViewOpen) closeQuickView();
    // Only a change of design state acts; the panel values are read as they are then.
  }, [design]);
}

export function EnvironmentWorkbench({
  children,
  suppressed = false,
  design = "inactive",
  chatId,
}: React.PropsWithChildren<{
  /**
   * Hides the Environment and Quick View surfaces without changing whether
   * they are open, for content that is not on this Mac (a paired host's chat)
   * and for Bots pages, which have their own panel.
   */
  suppressed?: boolean;
  /**
   * While design mode is active the canvas takes the panel's place: the panel
   * closes on entry, is restored on exit and, if opened meanwhile, floats over
   * the canvas instead of squeezing it. `pending` waits for the chat to load.
   */
  design?: WorkbenchDesignState;
  /** Active local chat ID so design-mode suspension preserves per-chat tabs. */
  chatId?: string;
}>) {
  const surface = useEnvironmentSurface();
  const actions = useEnvironmentActions();
  const guards = useEnvironmentGuards();
  useBrowserSurface(!suppressed);
  const toolsOpen = surface.toolsOpen && !suppressed;
  const quickViewOpen = surface.quickViewOpen && !suppressed;
  const [quickViewMounted, setQuickViewMounted] = React.useState(quickViewOpen);
  const [toolsMounted, setToolsMounted] = React.useState(toolsOpen);
  React.useEffect(() => {
    if (quickViewOpen) setQuickViewMounted(true);
  }, [quickViewOpen]);
  React.useEffect(() => {
    if (toolsOpen) setToolsMounted(true);
  }, [toolsOpen]);
  const containerRef = React.useRef<HTMLDivElement>(null);
  const panelWidth = useWorkbenchWidth(WIDTH_STORAGE_KEY);
  useDesignWorkbenchSuspension(design, chatId, surface, actions, panelWidth);
  const containerWidth = useContainerWidth(containerRef);
  const resizing = panelWidth.resizing;
  const fullOpen = toolsOpen;
  const layout = resolveEnvironmentPanelLayout(panelWidth.preferredWidth, containerWidth);
  const renderedWidth = layout.width;
  const inline = layout.inline && design !== "active";
  const quickViewLayout = resolveQuickViewLayout(containerWidth, toolsOpen, renderedWidth, inline);
  const stacked = quickViewOpen && toolsOpen && !quickViewLayout.alongsideTools;
  const toolsPresented = toolsOpen && (!stacked || surface.frontSurface === "tools");
  const quickViewPresented = quickViewOpen && (!stacked || surface.frontSurface === "quick-view");
  const inlineToolsWidth = fullOpen && inline ? renderedWidth : 0;
  const chatColumn = useChatColumnMetrics();
  // Quick View docks beside the chat when it is the visible card and no floating
  // tools surface already covers the chat. In design mode it floats over the canvas.
  const chatCardInset =
    design !== "active" && quickViewPresented && (inline || !toolsPresented)
      ? resolveChatCardInset({
          chatWidth: containerWidth - inlineToolsWidth,
          maxColumnWidth: chatColumn.maxWidth,
          cardInset: quickViewLayout.right + quickViewLayout.width - inlineToolsWidth,
          contentGutter: chatColumn.gutter,
        })
      : 0;
  const floatingDevice = useFloatingDevice(surface.activeChat.chatId);
  const { showTools: showEnvironmentTools } = actions;
  const dockDevice = React.useCallback(
    (deviceChatId: string, key: string) => {
      deviceWorkspace.setFloating(deviceChatId, null);
      deviceWorkspace.updateTabs(deviceChatId, (tabs) => selectDeviceTab(tabs, key));
      showEnvironmentTools("devices");
    },
    [showEnvironmentTools],
  );

  // A dialog, menu or the compact sidebar above the panel takes Escape first.
  useLayer(toolsOpen || quickViewOpen, "panel", {
    onEscape: (event) => {
      if (guards.gitOperationBusy) return;
      const activeElement = document.activeElement;
      const focusedSurface =
        activeElement instanceof HTMLElement &&
        shouldRestoreEnvironmentFocus(activeElement, "quick-view")
          ? "quick-view"
          : activeElement instanceof HTMLElement &&
              shouldRestoreEnvironmentFocus(activeElement, "tools")
            ? "tools"
            : surface.frontSurface;
      if (!focusedSurface) return;
      event.preventDefault();
      if (focusedSurface === "quick-view") actions.closeQuickView();
      else actions.closeTools();
    },
  });

  const reportSurfaceLayout = actions.reportSurfaceLayout;
  React.useLayoutEffect(() => {
    reportSurfaceLayout(fullOpen ? { inline, width: renderedWidth, stacked } : null);
    return () => reportSurfaceLayout(null);
  }, [fullOpen, inline, renderedWidth, stacked, reportSurfaceLayout]);

  return (
    <div
      ref={containerRef}
      data-environment-surface-mode={surface.surfaceMode}
      data-quick-view-open={quickViewOpen ? "true" : "false"}
      data-environment-stacked={stacked ? "true" : "false"}
      // Offscreen panels are clipped at the workbench boundary. A scrollport
      // here lets focus/scrollIntoView pan the entire chat beneath the sidebar.
      className="relative flex h-full min-h-0 w-full flex-1 overflow-clip"
    >
      <div
        data-browser-floating-container
        data-chat-card-inset={quickViewOpen ? chatCardInset : undefined}
        style={
          quickViewOpen
            ? ({
                "--chat-card-inset-end": `${chatCardInset}px`,
                // Full-width chat has no max; the docked column then fills what the card leaves.
                "--chat-card-max-width": Number.isFinite(chatColumn.maxWidth)
                  ? `${chatColumn.maxWidth}px`
                  : "100000px",
              } as React.CSSProperties)
            : undefined
        }
        className="h-full min-h-0 min-w-0 flex-1"
      >
        {children}
      </div>
      {surface.devicesEnabled && floatingDevice && !suppressed ? (
        <React.Suspense fallback={null}>
          <DeviceMiniPlayerHost chatId={surface.activeChat.chatId} enabled onDock={dockDevice} />
        </React.Suspense>
      ) : null}
      {quickViewMounted || quickViewOpen ? (
        <React.Suspense fallback={null}>
          <LazyQuickViewCard
            width={quickViewLayout.width}
            right={quickViewLayout.right}
            presented={quickViewPresented}
          />
        </React.Suspense>
      ) : null}
      <div
        aria-hidden="true"
        className={cn(
          "h-full shrink-0 transition-[width] duration-(--motion-large-duration) ease-emphasized motion-reduce:transition-none",
          resizing && "transition-none",
        )}
        style={{ width: fullOpen && inline ? renderedWidth : 0 }}
      />
      {toolsMounted || toolsOpen ? (
        <React.Suspense fallback={null}>
          <LazyEnvironmentPanelSurface
            width={renderedWidth}
            containerWidth={containerWidth}
            inline={inline}
            presented={toolsPresented}
            resizing={resizing}
            setResizing={panelWidth.setResizing}
            setWidth={panelWidth.setPreferredWidth}
            persistWidth={panelWidth.commitPreferredWidth}
          />
        </React.Suspense>
      ) : null}
    </div>
  );
}

export function EnvironmentPanelToggle({ disabled = false }: { disabled?: boolean }) {
  const surface = useEnvironmentSurface();
  const guards = useEnvironmentGuards();
  const panel = useEnvironmentActions();
  const toggleShortcut = useShortcutLabel("environment.toggle");
  const toggleShortcutBinding = useShortcutBinding("environment.toggle");
  const active = surface.toolsOpen;
  return (
    <Button
      iconOnly
      variant="bar"
      size="small"
      onClick={panel.toggleTools}
      disabled={disabled || guards.gitOperationDimmed}
      aria-label={active ? "Hide Environment" : "Show Environment"}
      aria-keyshortcuts={ariaKeyShortcut(toggleShortcutBinding)}
      aria-pressed={active}
      aria-controls={active ? "environment-panel" : undefined}
      title={`Toggle Environment (${toggleShortcut})`}
      data-environment-toggle
    >
      {active ? <PanelRightClose /> : <PanelRightOpen />}
    </Button>
  );
}

export function QuickViewIcon({ className }: { className?: string }) {
  return (
    <svg
      className={className}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={2}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <circle cx="7" cy="7" r="2.5" />
      <path d="M12 7h7" />
      <circle cx="7" cy="17" r="2.5" />
      <path d="M12 17h7" />
    </svg>
  );
}

export function QuickViewToggle({ disabled = false }: { disabled?: boolean }) {
  const surface = useEnvironmentSurface();
  const guards = useEnvironmentGuards();
  const panel = useEnvironmentActions();
  const active = surface.quickViewOpen;
  return (
    <Button
      iconOnly
      variant="bar"
      size="small"
      onClick={panel.toggleQuickView}
      disabled={disabled || guards.gitOperationDimmed}
      aria-label={active ? "Hide Quick View" : "Show Quick View"}
      aria-pressed={active}
      aria-controls={active ? "quick-view-card" : undefined}
      title="Toggle Quick View"
      data-quick-view-toggle
    >
      <QuickViewIcon />
    </Button>
  );
}
