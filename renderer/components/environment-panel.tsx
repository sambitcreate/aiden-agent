import * as React from "react";
import { PanelRightClose, PanelRightOpen, Plus } from "lucide-react";
import { Button, toast } from "./ui";
import { ChatContextPanel, type ChatContextDetails } from "./chat-context-panel";
import {
  WorkspaceToolLauncher,
  WORKSPACE_TOOLS,
  workspaceToolLabel,
} from "./workspace-tool-launcher";
import {
  useWorkspaceArtifacts,
  type WorkspaceArtifactsState,
} from "../lib/use-workspace-artifacts";
import { useContainerWidth } from "../lib/use-container-width";
import {
  revealsWorkspaceArtifact,
  workspaceArtifactChangeRequest,
} from "../lib/workspace-artifacts-view";
import { stageComposerText } from "../lib/composer-draft-store";
import type {
  WorkspaceArtifactsChangedEvent,
  WorkspaceArtifactView,
} from "../shared/workspace-artifacts";
import { sendPromptToChat } from "../lib/chat-prompt-bridge";
import {
  TerminalSideTarget,
  useWorkspaceTerminal,
  TERMINAL_PANEL_EVENT,
} from "./workspace-terminal-provider";
import { chatBrowserState, type BrowserState } from "../shared/browser";
import { acceptBrowserState } from "../lib/browser-ui-state";
import { cn } from "../lib/ui-utils";
import { setRendererLifecycleGuard } from "../lib/lifecycle-guard";
import { useActiveWorkspace } from "../lib/workspace-context";
import { LinkOpenerProvider, useBrowserSurface } from "../lib/link-opener";
import type { FilesEditorState, FilesEditorStateChangeOptions } from "./files-panel";
import {
  ChangesRows,
  EnvironmentRows,
  QuickViewUnavailable,
  useChangesSummary,
  useChangesVisibility,
  useEnvironmentSummary,
  useShowWorkspaceFolder,
} from "./environment-overview";
import { ContextBreakdown, contextApproaching } from "./context-breakdown";
import { ContextPips, contextPercentLabel } from "./context-tiles";
import { QuickViewSection, type QuickViewSectionProps } from "./quick-view-section";
import { subagentRunTranscriptTarget } from "./subagent-chips";
import { SubagentStatusGroups } from "./subagent-status-groups";
import {
  DEFAULT_QUICK_VIEW_LAYOUT,
  QUICK_VIEW_LAYOUT_STORAGE_KEY,
  moveSection,
  parseQuickViewLayout,
  quickViewVisibleSections,
  serializeQuickViewLayout,
  toggleSectionExpanded,
  type QuickViewLayout,
  type QuickViewSectionId,
} from "../lib/quick-view-layout";
import { contextPressurePercent, type ChatContextPressureV1 } from "../shared/context-pressure";
import type { Workspace } from "../lib/types";
import type { SubagentsPanelHelperChat, SubagentsPanelProps } from "./subagents-panel";
import {
  askMainChatToRetrySubagent,
  createSubagentHelperChatStore,
  subagentHelperChatTranscript,
  subagentHelperTranscriptsRecovered,
  SubagentHelperChatStoreContext,
  useSubagentHelperChatSelector,
  useSubagentHelperChatStore,
} from "../lib/subagent-helper-chat-store";
import {
  subagentHelperApprovalFor,
  subagentHelperHasActiveHelpers,
  subagentHelperIsActive,
  subagentHelperRefetchAwaitsFinal,
  subagentHelperRefetchSkipRevision,
  subagentTranscriptIsFinal,
  withSubagentApprovalWaitViews,
} from "../lib/subagent-helper-chat-state";
import { createSubagentTranscriptReader } from "../lib/subagent-transcript-reader";
import { mergeSubagentTranscript } from "../shared/subagent-transcript";
import {
  resolveEnvironmentPanelLayout,
  resolveChatCardInset,
  resolveQuickViewLayout,
} from "../lib/environment-panel-layout";
import { useShortcutBinding, useShortcutLabel } from "../lib/command-system";
import { ariaKeyShortcut } from "../shared/keybindings";
import {
  browserApi,
  devicesApi,
  onNotification,
  subagentsApi,
  type SubagentWorktreeDiffResult,
} from "../lib/ipc";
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
import {
  subagentOverviewSummary,
  subagentPanelOwnerKey,
  subagentPanelSelectionState,
} from "../lib/subagent-panel-state";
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
  environmentPanelViewOrder,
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
import { prefersReducedMotion } from "../lib/appearance-runtime";
import { usePresence } from "../lib/use-presence";
import { useLayer } from "../lib/layer-stack";
import {
  arrangeByDraft,
  ReorderAnnouncer,
  reorderMessage,
  useReorderDraft,
} from "../lib/reorder-draft";
import { useDelayedFlag } from "../lib/use-delayed-flag";
import { DeviceTabContextMenu, DeviceTabRenameInput, useDeviceTabs } from "./device-workspace-tabs";
import {
  WorkbenchPanel,
  focusStripTabNextFrame,
  useWorkbenchWidth,
  type WorkbenchTab,
  type WorkbenchView,
  type WorkbenchWidthState,
} from "./workbench-panel";

// Heavy workspace tool tabs carry their own dependencies (diff viewers, file
// editors, subagent transcripts, artifact previews, browser, and simulator) and
// load when their tab activates instead of at startup.
const ArtifactsPanel = React.lazy(() =>
  import("./artifacts-panel").then((module) => ({ default: module.ArtifactsPanel })),
);
const FilesPanel = React.lazy(() =>
  import("./files-panel").then((module) => ({ default: module.FilesPanel })),
);
const ReviewPanel = React.lazy(() =>
  import("./review-panel").then((module) => ({ default: module.ReviewPanel })),
);
const SubagentsPanel = React.lazy(() =>
  import("./subagents-panel").then((module) => ({ default: module.SubagentsPanel })),
);
const DefaultBrowserPanel = React.lazy(() =>
  import("./browser-panel").then((module) => ({ default: module.BrowserPanel })),
);
const DefaultDevicesPanel = React.lazy(() =>
  import("./devices-panel").then((module) => ({ default: module.DevicesPanel })),
);
const DeviceMiniPlayerHost = React.lazy(() =>
  import("./device-mini-player").then((module) => ({ default: module.DeviceMiniPlayerHost })),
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
export type EnvironmentReviewMode = "changes" | "compare";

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
   * The active workspace's artifacts. The launcher offers the tab once the list
   * has loaded; with no pages it shows how to start one, and it closes when the
   * last page is deleted or the workspace changes.
   */
  artifacts: WorkspaceArtifactsState;
  /** The Artifacts tab is offered (launcher, ⌘K): the active workspace's list has loaded. */
  artifactsOffered: boolean;
  selectedArtifactId: string | null;
  selectArtifact: (artifactId: string | null) => void;
  reviewMode: EnvironmentReviewMode;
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
  openReview: (mode: EnvironmentReviewMode) => void;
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
  const artifacts = useWorkspaceArtifacts(activeId ?? null, onArtifactsChanged);
  // The launcher and ⌘K offer the tab once this workspace's list has loaded, pages or not.
  const artifactsOffered =
    artifacts.loaded && artifacts.workspaceId !== null && artifacts.workspaceId === activeId;
  const artifactsSeenRef = React.useRef<{ workspaceId: string | null; count: number } | null>(null);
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
    // The tab closes when the last page is deleted, or on a workspace that has
    // none. Opened from the launcher on an empty workspace, it stays to show
    // how to start a page.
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
    (mode: EnvironmentReviewMode) => {
      setReviewMode(mode);
      const owner = navigationOwnerRef.current;
      if (owner) localStorage.setItem(`${REVIEW_MODE_STORAGE_KEY}.${owner}`, mode);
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
        return {
          chatId,
          workspaceId,
          references,
          backgroundSnapshots: changedOwner ? [] : current.backgroundSnapshots,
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
    subagentEscalationsState.chatId === subagents.chatId ? subagentEscalationsState.items : [];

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
      : [];
  const subagentStopPendingRunIds =
    subagentStopPending.ownerKey === subagentOwnerKey ? subagentStopPending.runIds : [];
  const subagentStopErrorsByRunId =
    subagentStopPending.ownerKey === subagentOwnerKey ? subagentStopPending.errors : {};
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
      fileRequest,
    }),
    [
      activeChat,
      devicesEnabled,
      fileRequest,
      openTabs,
      reviewMode,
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
function SubagentsPanelReadyBeacon({
  onReady,
  children,
}: {
  onReady?: () => void;
  children: React.ReactNode;
}) {
  React.useLayoutEffect(() => {
    onReady?.();
  }, [onReady]);
  return <>{children}</>;
}

function HelperAwareSubagentsPanel({
  onClosePanel,
  onTranscriptIncomplete,
  transcriptRefetchFailures,
  onRetryTranscript,
  onMounted,
  ...props
}: Omit<SubagentsPanelProps, "helperChat"> & {
  onClosePanel: () => void;
  onTranscriptIncomplete?: (runId: string, reason: string) => void;
  transcriptRefetchFailures: Readonly<Record<string, string>>;
  onRetryTranscript: (runId: string) => void;
  onMounted?: () => void;
}) {
  const store = useSubagentHelperChatStore();
  const chatId = props.chatId;
  const runId = props.selectedRunId ?? null;
  const scoped = useSubagentHelperChatSelector(
    (state) => Boolean(chatId) && state.chatId === chatId,
  );
  const saved = useSubagentHelperChatSelector((state) =>
    runId ? state.saved.get(runId) : undefined,
  );
  const live = useSubagentHelperChatSelector((state) =>
    runId ? state.live.get(runId) : undefined,
  );
  const approvals = useSubagentHelperChatSelector((state) => state.approvals);
  const decidingApprovalId = useSubagentHelperChatSelector((state) => state.decidingApprovalId);
  const expandedRunId = useSubagentHelperChatSelector((state) => state.expandedRunId);
  // A running helper that waits on one of your approvals reads as waiting on you.
  const runs = React.useMemo(
    () =>
      scoped
        ? withSubagentApprovalWaitViews(props.runs, approvals, props.pendingEscalations)
        : props.runs,
    [approvals, props.pendingEscalations, props.runs, scoped],
  );
  const selectedRunSnapshot =
    runs === props.runs
      ? props.selectedRunSnapshot
      : (runs.find((run) => run.runId === runId)?.snapshot ?? props.selectedRunSnapshot);
  const selectedTranscript = React.useMemo(
    () => mergeSubagentTranscript(saved, live),
    [live, saved],
  );
  const helperChat = React.useMemo<SubagentsPanelHelperChat | undefined>(() => {
    if (!store || !chatId || !scoped) return undefined;
    return {
      transcriptFor: (id) =>
        id === runId ? selectedTranscript : subagentHelperChatTranscript(store.getState(), id),
      approvalFor: (run) => {
        const prompt = subagentHelperApprovalFor(run, approvals, runs);
        return prompt
          ? {
              prompt,
              deciding: decidingApprovalId === prompt.approvalId,
              onDecide: (decision, options) => store.decide(prompt, decision, options),
              ahead: Math.max(0, approvals.indexOf(prompt)),
            }
          : null;
      },
      onAskRetry: (text) => askMainChatToRetrySubagent(store, chatId, text),
      onExpand: (id, opener) => store.expand(id, opener),
      onClose: () => {
        store.collapse({ restoreFocus: false });
        onClosePanel();
      },
      expandedRunId,
      onCollapse: () => store.collapse({ restoreFocus: false }),
      streamingHere: (id) => (id === runId ? Boolean(live) : store.getState().live.has(id)),
      ...(onTranscriptIncomplete ? { onTranscriptIncomplete } : {}),
      transcriptRefreshFailed: (id) => id in transcriptRefetchFailures,
      onRetryTranscript,
      onFocusMainApproval: () => store.focusMainWaiting("approval"),
      hasActiveHelpers: (id) => subagentHelperHasActiveHelpers(id, runs),
    };
  }, [
    approvals,
    chatId,
    decidingApprovalId,
    expandedRunId,
    live,
    onClosePanel,
    onRetryTranscript,
    onTranscriptIncomplete,
    runId,
    runs,
    scoped,
    selectedTranscript,
    store,
    transcriptRefetchFailures,
  ]);
  const [panelMounted, setPanelMounted] = React.useState(false);
  const handleReady = React.useCallback(() => {
    setPanelMounted(true);
    onMounted?.();
  }, [onMounted]);
  return (
    <React.Suspense fallback={null}>
      <SubagentsPanelReadyBeacon onReady={handleReady}>
        <SubagentsPanel
          {...props}
          detailRequestVersion={panelMounted ? props.detailRequestVersion : 0}
          runs={runs}
          selectedRunSnapshot={selectedRunSnapshot}
          helperChat={helperChat}
        />
      </SubagentsPanelReadyBeacon>
    </React.Suspense>
  );
}

export function useEnvironmentPanel(): EnvironmentPanelContextValue {
  const context = React.useContext(EnvironmentPanelContext);
  const artifactsContext = React.useContext(EnvironmentArtifactsContext);
  if (!context)
    throw new Error("useEnvironmentPanel must be used inside EnvironmentPanelProvider.");
  return React.useMemo(
    () => (artifactsContext ? { ...context, ...artifactsContext } : context),
    [context, artifactsContext],
  );
}

function ActiveEnvironmentContextPanel() {
  const contextDetails = useEnvironmentContextDetails();
  return <ChatContextPanel details={contextDetails} active />;
}

function EnvironmentContextPanelTab({ active }: { active: boolean }) {
  return active ? <ActiveEnvironmentContextPanel /> : null;
}

function EnvironmentSubagentsPanelTab({
  compact,
  active,
  onMounted,
  activeTabRef,
}: {
  compact: boolean;
  active: boolean;
  onMounted: () => void;
  activeTabRef: React.RefObject<HTMLButtonElement | null>;
}) {
  const panel = useEnvironmentActions();
  const subagents = useEnvironmentSubagents();
  return (
    <HelperAwareSubagentsPanel
      onClosePanel={panel.closeTools}
      onTranscriptIncomplete={panel.refetchSubagentTranscript}
      transcriptRefetchFailures={subagents.subagentTranscriptRefetchFailures}
      onRetryTranscript={panel.retrySubagentTranscript}
      onMounted={onMounted}
      chatId={subagents.subagents.chatId}
      workspaceId={subagents.subagents.workspaceId}
      runs={subagents.subagentViews}
      handoffSnapshots={subagents.subagents.handoffSnapshots}
      selectedRunId={subagents.selectedSubagentRunId}
      selectedRunSnapshot={
        subagents.subagentViews.find((run) => run.runId === subagents.selectedSubagentRunId)
          ?.snapshot
      }
      detailLoading={subagents.subagentDetailLoading}
      detailError={subagents.subagentDetailError}
      effectActivity={subagents.subagentDetailEffects}
      onSelectedRunChange={panel.selectSubagent}
      onRetryDetail={panel.retrySubagentDetail}
      onStopRun={panel.stopSubagent}
      onSteerRun={panel.steerSubagent}
      onDetachRun={panel.detachSubagent}
      onRetryRun={panel.retrySubagent}
      onResumeWorkflow={
        subagents.subagents.chatId
          ? async (workflowId) => {
              const targetChatId = subagents.subagents.chatId;
              if (!targetChatId) return;
              await subagentsApi.resumeWorkflow(targetChatId, workflowId);
            }
          : undefined
      }
      onDiscardWorktree={panel.discardSubagentWorktree}
      onReadWorktreeDiff={panel.readSubagentWorktreeDiff}
      pendingEscalations={subagents.subagentEscalations}
      onAnswerEscalation={panel.answerSubagentEscalation}
      stopPendingRunIds={subagents.subagentStopPendingRunIds}
      stopErrorsByRunId={subagents.subagentStopErrorsByRunId}
      onDetailAnnouncement={panel.announceSubagentDetail}
      detailRequestVersion={subagents.subagentFocusDetailVersion}
      compact={compact}
      active={active}
      ownerReplacementFallbackFocusTarget={() => activeTabRef.current}
    />
  );
}

function SubagentsTabFocusWatcher({
  surfaceRef,
  activeTabRef,
  handledVersionRef,
  subagentsLoaded,
}: {
  surfaceRef: React.RefObject<HTMLElement | null>;
  activeTabRef: React.RefObject<HTMLButtonElement | null>;
  handledVersionRef: React.RefObject<number>;
  subagentsLoaded: boolean;
}) {
  const { subagentFocusDetailVersion } = useEnvironmentSubagents();
  React.useLayoutEffect(() => {
    if (subagentFocusDetailVersion > handledVersionRef.current) {
      if (subagentsLoaded) {
        handledVersionRef.current = subagentFocusDetailVersion;
      }
      const frame = window.requestAnimationFrame(() => {
        const heading = surfaceRef.current?.querySelector<HTMLElement>(
          "[data-subagent-detail-heading]",
        );
        if (heading) handledVersionRef.current = subagentFocusDetailVersion;
        (heading ?? activeTabRef.current)?.focus();
      });
      return () => window.cancelAnimationFrame(frame);
    }
    activeTabRef.current?.focus();
  }, [activeTabRef, handledVersionRef, subagentFocusDetailVersion, subagentsLoaded, surfaceRef]);
  return null;
}

function EnvironmentPanelSurface({
  width,
  containerWidth,
  inline,
  presented,
  resizing,
  setResizing,
  setWidth,
  persistWidth,
}: {
  width: number;
  containerWidth: number;
  inline: boolean;
  presented: boolean;
  resizing: boolean;
  setResizing: (value: boolean) => void;
  setWidth: (value: number) => void;
  /** Stores an already-clamped width under the workbench width key. */
  persistWidth: (value: number) => void;
}) {
  const actions = useEnvironmentActions();
  const surface = useEnvironmentSurface();
  const guards = useEnvironmentGuards();
  const artifactsContext = useEnvironmentArtifacts();
  const { BrowserPanel, DevicesPanel } = React.useContext(EnvironmentPanelLazyViewsContext);
  const { active } = useActiveWorkspace();
  const fullOpen = surface.toolsOpen;
  const terminal = useWorkspaceTerminal();
  const chatId = surface.activeChat.workspaceId === active?.id ? surface.activeChat.chatId : null;
  const [browserState, setBrowserState] = React.useState<BrowserState | null>(null);
  const browserStateRef = React.useRef<BrowserState | null>(null);
  const browser = browserState?.workspaceId === active?.id ? browserState : null;
  const workspaceRef = React.useRef(active?.id);
  const browserChatRef = React.useRef(chatId);
  React.useLayoutEffect(() => {
    workspaceRef.current = active?.id;
    browserChatRef.current = chatId;
    browserStateRef.current = null;
    setBrowserState(null);
  }, [active?.id, chatId]);
  const commitBrowserState = React.useCallback(
    (next: BrowserState | null) => {
      if (!next || browserChatRef.current !== chatId) return false;
      const accepted = acceptBrowserState(
        browserStateRef.current,
        next,
        workspaceRef.current ?? "",
      );
      if (accepted !== next) return false;
      browserStateRef.current = accepted;
      setBrowserState(accepted);
      return true;
    },
    [chatId],
  );
  const surfaceRef = React.useRef<HTMLElement | null>(null);
  const activeTabRef = React.useRef<HTMLButtonElement | null>(null);
  const [browserFocusRequest, setBrowserFocusRequest] = React.useState<string | null>(null);
  const navigationIntentRef = React.useRef(0);
  React.useLayoutEffect(() => {
    navigationIntentRef.current++;
    setBrowserFocusRequest(null);
  }, [active?.id, chatId, fullOpen, surface.tab, surface.frontSurface, presented]);
  const handledSubagentFocusRef = React.useRef(0);
  const [subagentsLoaded, setSubagentsLoaded] = React.useState(false);
  const markSubagentsLoaded = React.useCallback(() => setSubagentsLoaded(true), []);
  const activeFileRequest =
    surface.fileRequest?.workspaceId === active?.id ? surface.fileRequest : null;
  const mountedLazyTabsRef = React.useRef<Set<EnvironmentPanelTab>>(new Set());
  if (fullOpen) mountedLazyTabsRef.current.add(surface.tab);
  if (activeFileRequest) mountedLazyTabsRef.current.add("files");
  if (artifactsContext.selectedArtifactId) mountedLazyTabsRef.current.add("artifacts");
  const availableTabs = availableEnvironmentPanelTabs(
    surface.subagentsEnabled,
    surface.devicesEnabled,
  );
  const panelTabs = [
    ...new Set([...surface.openTabs.filter((tab) => availableTabs.includes(tab)), surface.tab]),
  ];
  const runBrowser = async (command: Parameters<typeof browserApi.command>[1]) => {
    const owner = active?.id;
    if (!owner) return;
    const result = await browserApi.command(owner, command, chatId);
    if (workspaceRef.current !== owner || browserChatRef.current !== chatId) return;
    // Keep snapshots monotonic while preserving the command's completion signal.
    // Callers validate navigation against this latest state and their own intent.
    commitBrowserState(chatBrowserState(result.state, chatId));
    const current = browserStateRef.current;
    if (current?.workspaceId !== owner) return;
    return { ...result, state: current };
  };
  const devices = useDeviceTabs(
    chatId,
    surface.devicesEnabled && fullOpen && panelTabs.includes("devices"),
  );
  const [renamingDevice, setRenamingDevice] = React.useState<string | null>(null);
  const openTool = (tool: EnvironmentPanelTab) => {
    navigationIntentRef.current++;
    setBrowserFocusRequest(null);
    if (tool === "terminal") terminal.moveTo("side");
    else {
      // "+ → Device" opens the picker; choosing a device there adds its tab.
      if (tool === "devices") devices.openPicker();
      actions.setTab(tool);
    }
  };
  type StripTab = WorkbenchTab & { kind: EnvironmentPanelTab; deviceKey?: string | null };
  const toolIcon = (kind: EnvironmentPanelTab) =>
    WORKSPACE_TOOLS.find((tool) => tool.id === kind)?.icon ?? Plus;
  const stripTabs = panelTabs.flatMap<StripTab>((kind) =>
    kind === "browser" && browser?.tabs.length
      ? browser.tabs.map((page) => ({
          id: page.id,
          viewId: kind,
          kind,
          icon: toolIcon(kind),
          label: page.title || "Browser",
          selected: surface.tab === "browser" && browser.activeTabId === page.id,
        }))
      : kind === "devices"
        ? devices.entries.map((entry) => ({
            id: entry.key ? `device:${entry.key}` : "devices",
            viewId: kind,
            kind,
            icon: toolIcon(kind),
            label: entry.label,
            selected: surface.tab === "devices" && entry.selected,
            deviceKey: entry.key,
          }))
        : [
            {
              id: kind,
              viewId: kind,
              kind,
              icon: toolIcon(kind),
              label: workspaceToolLabel(kind),
              selected: surface.tab === kind,
            },
          ],
  );
  const selectStripTab = (entry: StripTab) => {
    if (entry.deviceKey !== undefined) {
      navigationIntentRef.current++;
      devices.select(entry.deviceKey);
      actions.setTab("devices");
    } else if (entry.kind === "browser" && entry.id !== "browser") {
      const intent = ++navigationIntentRef.current;
      void runBrowser({ action: "select", tabId: entry.id })
        .then((result) => {
          if (
            !result ||
            intent !== navigationIntentRef.current ||
            result.state.activeTabId !== entry.id ||
            !result.state.tabs.some((page) => page.id === entry.id)
          )
            return;
          actions.setTab("browser");
          setBrowserFocusRequest(entry.id);
        })
        .catch(() => toast.error("Could not select browser tab."));
    } else openTool(entry.kind);
  };
  const closeStripTab = (entry: StripTab) => {
    const intent = ++navigationIntentRef.current;
    focusStripTabNextFrame(activeTabRef);
    if (entry.deviceKey !== undefined) {
      // Closing a device tab ends its viewer session; the simulator keeps running.
      if (devices.close(entry.deviceKey)) actions.closeTab("devices");
    } else if (entry.kind === "browser" && entry.id !== "browser") {
      void runBrowser({ action: "close", tabId: entry.id })
        .then((result) => {
          if (
            !result ||
            intent !== navigationIntentRef.current ||
            result.state.tabs.some((page) => page.id === entry.id)
          )
            return;
          if (!result.state.tabs.length) actions.closeTab("browser");
          else if (surface.tab === "browser") setBrowserFocusRequest(result.state.activeTabId);
        })
        .catch(() => toast.error("Could not close browser tab."));
    } else actions.closeTab(entry.kind);
  };
  const finishRename = () => {
    setRenamingDevice(null);
    focusStripTabNextFrame(activeTabRef);
  };
  const decoratedTabs = stripTabs.map<StripTab>((entry) => {
    const deviceKey = entry.deviceKey;
    if (!deviceKey) return entry;
    return {
      ...entry,
      title: `${entry.label} — double-click to rename`,
      onRename: () => setRenamingDevice(deviceKey),
      dataAttributes: { "data-device-tab": deviceKey },
      editor:
        renamingDevice === deviceKey ? (
          <DeviceTabRenameInput
            title={entry.label}
            onCommit={(title) => {
              devices.rename(deviceKey, title);
              finishRename();
            }}
            onCancel={finishRename}
          />
        ) : undefined,
      wrap: (tabButton) => (
        <DeviceTabContextMenu
          floating={devices.floating === deviceKey}
          onRename={() => setRenamingDevice(deviceKey)}
          onFloat={() => {
            devices.float(deviceKey);
            actions.closeTools();
          }}
          onClose={() => closeStripTab(entry)}
        >
          {tabButton}
        </DeviceTabContextMenu>
      ),
    };
  });
  const openBrowserUrl = async (url: string) => {
    const intent = ++navigationIntentRef.current;
    const result = await runBrowser({ action: "create", url, show: false });
    if (
      !result ||
      intent !== navigationIntentRef.current ||
      !result.tabId ||
      !result.state.tabs.some((page) => page.id === result.tabId)
    )
      return;
    // A hidden create deliberately preserves the previous active page. Select it
    // only while this request still owns navigation, then reveal the presenter.
    const selected = await runBrowser({ action: "select", tabId: result.tabId });
    if (
      !selected ||
      intent !== navigationIntentRef.current ||
      selected.state.activeTabId !== result.tabId ||
      !selected.state.tabs.some((page) => page.id === result.tabId)
    )
      return;
    actions.setTab("browser");
  };

  const watchSubagentFocus =
    fullOpen && presented && surface.frontSurface === "tools" && surface.tab === "subagents";
  React.useLayoutEffect(() => {
    if (!fullOpen || !presented || surface.frontSurface !== "tools") return;
    if (surface.tab === "subagents") return;
    activeTabRef.current?.focus();
  }, [fullOpen, surface.frontSurface, surface.tab, presented]);

  // Only a strip interaction requests this handoff. Wait for React to commit the
  // authoritative selection; a RAF after IPC can run before the new tab's ref.
  React.useLayoutEffect(() => {
    if (!browserFocusRequest || !presented || surface.tab !== "browser") return;
    if (browser?.activeTabId === browserFocusRequest) {
      activeTabRef.current?.focus();
      setBrowserFocusRequest(null);
    } else if (!browser?.tabs.some((page) => page.id === browserFocusRequest)) {
      setBrowserFocusRequest(null);
    }
  }, [browserFocusRequest, browser, surface.tab, presented]);

  /** The chat beside the Artifacts tab, when it belongs to the page's workspace. */
  const artifactChat = (view: WorkspaceArtifactView): string | null => {
    const targetChatId =
      surface.activeChat.workspaceId === view.artifact.workspaceId
        ? surface.activeChat.chatId
        : null;
    if (!targetChatId) toast.error("Open a chat in this workspace first.");
    return targetChatId;
  };
  // New page drafts into the chat beside the tab, which must belong to this workspace.
  const newPageChatId =
    active && surface.activeChat.workspaceId === active.id ? surface.activeChat.chatId : null;
  const viewBodies: Record<EnvironmentPanelTab, () => React.ReactNode> = {
    "new-tab": () => (
      <WorkspaceToolLauncher
        hasWorkspace={Boolean(active)}
        hasFolderAccess={Boolean(active?.folderPath && active.permission !== "none")}
        canOpenTerminal={terminal.canOpen}
        subagents={surface.subagentsEnabled}
        devices={surface.devicesEnabled}
        artifacts={artifactsContext.artifactsOffered}
        busy={guards.gitOperationBusy}
        onOpen={openTool}
        onQuickView={actions.showQuickView}
        onUrl={openBrowserUrl}
      />
    ),
    context: () => <EnvironmentContextPanelTab active={presented && surface.tab === "context"} />,
    artifacts: () =>
      mountedLazyTabsRef.current.has("artifacts") ? (
        <React.Suspense fallback={null}>
          <ArtifactsPanel
            workspace={active ?? null}
            active={presented && surface.tab === "artifacts"}
            artifacts={artifactsContext.artifacts}
            selectedId={artifactsContext.selectedArtifactId}
            onSelect={artifactsContext.selectArtifact}
            onAskAiden={(view) => {
              const targetChatId = artifactChat(view);
              if (targetChatId)
                stageComposerText(targetChatId, workspaceArtifactChangeRequest(view), {
                  notice: null,
                });
            }}
            onAction={(view, action) => {
              if (action.kind !== "send" && action.kind !== "compose") return;
              const targetChatId = artifactChat(view);
              if (!targetChatId) return;
              // A confirmed follow-up sends through the chat's own path; compose only fills its composer.
              if (action.kind === "compose" || !sendPromptToChat(targetChatId, action.text))
                stageComposerText(targetChatId, action.text);
            }}
            onDraftNewPage={(request) => {
              // Only ever staged: the person reads the request and sends it.
              if (newPageChatId) stageComposerText(newPageChatId, request, { notice: null });
            }}
            newPageUnavailable={
              newPageChatId
                ? null
                : "Open a chat in this workspace first, then draft the page there."
            }
          />
        </React.Suspense>
      ) : null,
    terminal: () => <TerminalSideTarget presented={presented && surface.tab === "terminal"} />,
    review: () =>
      mountedLazyTabsRef.current.has("review") ? (
        <React.Suspense fallback={null}>
          <ReviewPanel
            workspace={active}
            chatId={surface.activeChat.chatId ?? undefined}
            active={presented && surface.tab === "review"}
            mode={surface.reviewMode}
            onModeChange={actions.openReview}
            onOpenFile={actions.openFile}
          />
        </React.Suspense>
      ) : null,
    subagents: () =>
      mountedLazyTabsRef.current.has("subagents") ? (
        <EnvironmentSubagentsPanelTab
          compact={width < 620}
          active={presented && surface.tab === "subagents"}
          onMounted={markSubagentsLoaded}
          activeTabRef={activeTabRef}
        />
      ) : null,
    files: () =>
      mountedLazyTabsRef.current.has("files") ? (
        <React.Suspense fallback={null}>
          <FilesPanel
            presentationChatId={chatId}
            workspace={active}
            active={presented && surface.tab === "files"}
            requestedPath={activeFileRequest?.path ?? null}
            requestedPathKey={activeFileRequest?.id ?? 0}
            compact={width < 540}
            interactionBlockedReason={
              guards.gitOperationBusy ? "Wait for the current Git operation to finish." : null
            }
            onEditorStateChange={actions.reportEditorState}
          />
        </React.Suspense>
      ) : null,
    browser: () =>
      active && mountedLazyTabsRef.current.has("browser") ? (
        <React.Suspense fallback={null}>
          <BrowserPanel
            key={JSON.stringify([active.id, chatId])}
            presentationChatId={chatId}
            workspaceId={active.id}
            integratedTabs
            onStateChange={commitBrowserState}
            active={presented && surface.tab === "browser"}
            onDock={() => actions.showTools("browser")}
          />
        </React.Suspense>
      ) : null,
    devices: () =>
      active && mountedLazyTabsRef.current.has("devices") ? (
        <React.Suspense fallback={null}>
          <DevicesPanel
            workspaceId={active.id}
            chatId={surface.activeChat.chatId ?? undefined}
            active={presented && surface.tab === "devices"}
            compact={width < 540}
            selected={devices.selected}
            floating={devices.floating}
            onOpened={(session) => devices.opened(session)}
            onClosed={(session) => devices.dismiss(deviceTabKey(session))}
            onFloat={(session) => {
              devices.float(deviceTabKey(session));
              actions.closeTools();
            }}
            onDock={(session) => {
              if (chatId) deviceWorkspace.setFloating(chatId, null);
              devices.select(deviceTabKey(session));
            }}
          />
        </React.Suspense>
      ) : null,
  };
  const views: WorkbenchView[] = environmentPanelViewOrder(
    surface.subagentsEnabled,
    surface.devicesEnabled,
  ).map((id) => ({ id, render: viewBodies[id] }));

  return (
    <>
      {watchSubagentFocus ? (
        <SubagentsTabFocusWatcher
          surfaceRef={surfaceRef}
          activeTabRef={activeTabRef}
          handledVersionRef={handledSubagentFocusRef}
          subagentsLoaded={subagentsLoaded}
        />
      ) : null}
      <WorkbenchPanel
        id="environment-panel"
        label="Environment work surface"
        resizeLabel="Resize environment panel"
        open={fullOpen}
        presented={presented}
        inline={inline}
        width={width}
        containerWidth={containerWidth}
        resizing={resizing}
        onResizingChange={setResizing}
        onWidthChange={setWidth}
        onWidthCommit={persistWidth}
        onActivate={() => actions.activateSurface("tools")}
        surfaceRef={surfaceRef}
        activeTabRef={activeTabRef}
        views={views}
        selectedViewId={surface.tab}
        tabs={decoratedTabs}
        idPrefix="environment"
        tabListLabel="Environment views"
        busy={guards.gitOperationBusy}
        onSelectTab={selectStripTab}
        onCloseTab={closeStripTab}
        newTab={{ label: "New workspace tab", onOpen: () => openTool("new-tab") }}
        closeLabel="Close environment panel"
        closeTitle="Close workspace panel"
        onClose={actions.closeTools}
      />
    </>
  );
}

const QUICK_VIEW_SECTION_TITLES: Record<QuickViewSectionId, string> = {
  environment: "Environment",
  changes: "Changes",
  context: "Context",
  subagents: "Subagents",
};

/** Gap between Quick View cards (`gap-2`), added to the dragged card's height when siblings shift. */
const QUICK_VIEW_CARD_GAP_PX = 8;

function readQuickViewLayout(): QuickViewLayout {
  try {
    return parseQuickViewLayout(localStorage.getItem(QUICK_VIEW_LAYOUT_STORAGE_KEY));
  } catch {
    return DEFAULT_QUICK_VIEW_LAYOUT;
  }
}

function writeQuickViewLayout(layout: QuickViewLayout): void {
  try {
    localStorage.setItem(QUICK_VIEW_LAYOUT_STORAGE_KEY, serializeQuickViewLayout(layout));
  } catch {
    // Storage can be unavailable; the layout still applies for this session.
  }
}

function ContextSummaryMeter({
  pressure,
  compacting,
}: {
  pressure: ChatContextPressureV1;
  compacting: boolean;
}) {
  const percent = contextPressurePercent(pressure);
  const approaching = contextApproaching(pressure, compacting);
  return (
    <>
      <span>{contextPercentLabel(percent, pressure.contextTokens)}</span>
      <ContextPips percent={percent} warning={approaching} used={pressure.contextTokens > 0} />
    </>
  );
}

interface QuickViewDragPreview {
  id: QuickViewSectionId;
  to: number;
  offset: number;
}

/** A Quick View card's reorder grip. */
function gripOf(id: QuickViewSectionId): HTMLElement | null {
  return document.querySelector<HTMLElement>(
    `[data-quick-view-section="${id}"] [aria-label^="Move "]`,
  );
}

/**
 * Quick View's cards for a workspace with a readable folder. Environment always shows; the
 * others appear once they have something to say, and every card starts collapsed.
 */
export function QuickViewCards({ workspace, live }: { workspace: Workspace; live: boolean }) {
  const actions = useEnvironmentActions();
  const surface = useEnvironmentSurface();
  const guards = useEnvironmentGuards();
  const contextDetails = useEnvironmentContextDetails();
  const subagents = useEnvironmentSubagents();
  const chatId = surface.activeChat.chatId ?? undefined;
  const [layout, setLayout] = React.useState(readQuickViewLayout);
  const [dragPreview, setDragPreview] = React.useState<QuickViewDragPreview | null>(null);
  const [changesDialogOpen, setChangesDialogOpen] = React.useState(false);
  const [entering, setEntering] = React.useState<ReadonlySet<QuickViewSectionId>>(() => new Set());
  const [changesWasShown, setChangesWasShown] = React.useState(false);
  const cardRefs = React.useRef(new Map<QuickViewSectionId, HTMLDivElement>());
  const previousVisibleRef = React.useRef<ReadonlySet<QuickViewSectionId> | null>(null);
  const focusGripRef = React.useRef<QuickViewSectionId | null>(null);

  const changesVisible = useChangesVisibility(workspace.id, chatId, live);
  const changesSummary = useChangesSummary(workspace.id, live);
  const environmentSummary = useEnvironmentSummary(workspace);
  const showFolder = useShowWorkspaceFolder(workspace);
  const pressure = contextDetails?.pressure ?? null;
  const compacting = Boolean(contextDetails?.compacting);
  const subagentSummary = subagentOverviewSummary(subagents.subagentViews);

  const visible = quickViewVisibleSections(layout.order, {
    changesVisible,
    // An open commit or push dialog, or the Git operation it started, keeps the card that owns it.
    changesHeld: changesDialogOpen || guards.gitOperationBusy,
    changesWasShown,
    hasContextPressure: Boolean(pressure),
    subagentsEnabled: subagents.subagentsEnabled,
    subagentRunCount: subagents.subagentViews.length,
  });
  const visibleKey = visible.join(" ");

  React.useLayoutEffect(() => {
    const previous = previousVisibleRef.current;
    const ids = visibleKey.split(" ") as QuickViewSectionId[];
    const current = new Set(ids);
    previousVisibleRef.current = current;
    setChangesWasShown(current.has("changes"));
    // A card that leaves mid-drag takes its drag preview with it.
    setDragPreview((preview) => (preview && !current.has(preview.id) ? null : preview));
    if (!previous) return;
    const removed = [...previous].some((id) => !current.has(id));
    // A removed card that held focus drops it to the body; hand it to the first remaining card.
    const focusLost = !document.activeElement || document.activeElement === document.body;
    if (removed && focusLost && live) {
      cardRefs.current.get(ids[0])?.querySelector<HTMLElement>("button[aria-expanded]")?.focus();
    }
    // Cards present when Quick View opens arrive with the surface; only later ones animate.
    if (prefersReducedMotion()) return;
    const added = ids.filter((id) => !previous.has(id));
    if (added.length > 0) setEntering((animating) => new Set([...animating, ...added]));
  }, [live, visibleKey]);

  React.useLayoutEffect(() => {
    const id = focusGripRef.current;
    if (!id) return;
    focusGripRef.current = null;
    gripOf(id)?.focus();
  }, [layout.order]);

  const commitLayout = (next: QuickViewLayout) => {
    setLayout(next);
    writeQuickViewLayout(next);
  };

  const reorder = useReorderDraft({
    groupOf: () => visible,
    label: (id) => QUICK_VIEW_SECTION_TITLES[id as QuickViewSectionId],
    handle: (id) => gripOf(id as QuickViewSectionId),
    onCommit: (order, id) =>
      commitLayout(moveSection(layout, id as QuickViewSectionId, order.indexOf(id), visible)),
  });
  const shown = arrangeByDraft(visible, (id) => id, reorder.draft);

  /** A pointer drag dropped a card. */
  const onMove = (id: QuickViewSectionId, toIndex: number) => {
    const card = cardRefs.current.get(id);
    // Reordering moves the card's DOM node, which drops focus; put it back on the grip.
    if (card?.contains(document.activeElement)) focusGripRef.current = id;
    commitLayout(moveSection(layout, id, toIndex, visible));
    const position = Math.max(0, Math.min(visible.length - 1, toIndex)) + 1;
    reorder.setAnnouncement(
      reorderMessage("drop", QUICK_VIEW_SECTION_TITLES[id], position, visible.length),
    );
  };

  const onDragPreview = (id: QuickViewSectionId, to: number | null) => {
    if (to === null) {
      setDragPreview(null);
      return;
    }
    const height = cardRefs.current.get(id)?.getBoundingClientRect().height ?? 0;
    setDragPreview({ id, to, offset: height + QUICK_VIEW_CARD_GAP_PX });
  };

  const measureSiblings = () =>
    visible.flatMap((id) => {
      const card = cardRefs.current.get(id);
      return card ? [card.getBoundingClientRect()] : [];
    });

  const siblingShift = (index: number): number => {
    if (!dragPreview) return 0;
    const from = visible.indexOf(dragPreview.id);
    if (from < 0 || index === from) return 0;
    if (from < dragPreview.to && index > from && index <= dragPreview.to)
      return -dragPreview.offset;
    if (dragPreview.to < from && index >= dragPreview.to && index < from) return dragPreview.offset;
    return 0;
  };

  const toolsBlocked = guards.gitOperationBusy;
  const sections: Record<
    QuickViewSectionId,
    Pick<
      QuickViewSectionProps,
      "summary" | "summaryLabel" | "headerAction" | "bodyWhileOpen" | "children"
    >
  > = {
    environment: {
      summary: environmentSummary?.node,
      summaryLabel: environmentSummary?.label,
      headerAction: { kind: "external", label: showFolder.label, onSelect: showFolder.show },
      children: (
        <EnvironmentRows
          workspace={workspace}
          active={live}
          mutationBlockedReason={guards.gitMutationBlockedReason}
          onGitOperationBusyChange={actions.setGitOperationBusy}
          onCreateWorktree={guards.createWorktree}
          onBrowseFiles={() => actions.showTools("files")}
          toolsDisabled={toolsBlocked}
        />
      ),
    },
    changes: {
      summary: changesSummary?.node,
      summaryLabel: changesSummary?.label,
      headerAction: {
        kind: "sidebar",
        label: "Open Changes in sidebar",
        onSelect: () => actions.openReview("changes"),
        disabled: toolsBlocked,
      },
      children: (
        <ChangesRows
          workspace={workspace}
          chatId={chatId}
          active={live}
          mutationBlockedReason={guards.gitMutationBlockedReason}
          onGitOperationBusyChange={actions.setGitOperationBusy}
          onOpenReview={actions.openReview}
          toolsDisabled={toolsBlocked}
          onDialogOpenChange={setChangesDialogOpen}
        />
      ),
    },
    context: {
      summary: pressure ? (
        <ContextSummaryMeter pressure={pressure} compacting={compacting} />
      ) : undefined,
      summaryLabel: pressure ? `${contextPressurePercent(pressure)} percent used` : undefined,
      headerAction: {
        kind: "sidebar",
        label: "Open Context in sidebar",
        onSelect: () => actions.showTools("context"),
        disabled: toolsBlocked,
      },
      children: pressure ? (
        <ContextBreakdown
          pressure={pressure}
          compacting={compacting}
          active={live && Boolean(layout.expanded.context)}
        />
      ) : null,
    },
    subagents: {
      summary: subagentSummary.secondary,
      summaryLabel: subagentSummary.ariaLabel,
      headerAction: {
        kind: "sidebar",
        label: "Open Subagents in sidebar",
        onSelect: () => actions.showTools("subagents"),
        disabled: toolsBlocked,
      },
      // The run list ticks elapsed time, so it only exists while the card is open.
      bodyWhileOpen: true,
      children: (
        <SubagentStatusGroups
          runs={subagents.subagentViews}
          stopPendingRunIds={subagents.subagentStopPendingRunIds}
          stopErrors={subagents.subagentStopErrorsByRunId}
          onOpen={actions.openSubagent}
          onStop={actions.stopSubagent}
        />
      ),
    },
  };

  return (
    <>
      {shown.map((id, index) => {
        const shift = siblingShift(index);
        return (
          <div
            key={id}
            ref={(element) => {
              if (element) cardRefs.current.set(id, element);
              else cardRefs.current.delete(id);
            }}
            data-entering={entering.has(id) ? "" : undefined}
            onAnimationEnd={(event) => {
              if (event.target !== event.currentTarget) return;
              setEntering((ids) => {
                const next = new Set(ids);
                next.delete(id);
                return next;
              });
            }}
            className={cn(
              "quick-view-card-slot shrink-0",
              dragPreview &&
                "transition-[translate] duration-(--motion-large-duration) ease-standard motion-reduce:transition-none",
            )}
            style={shift ? { translate: `0 ${shift}px` } : undefined}
          >
            <QuickViewSection
              id={id}
              title={QUICK_VIEW_SECTION_TITLES[id]}
              collapsed={!layout.expanded[id]}
              onToggle={() => commitLayout(toggleSectionExpanded(layout, id))}
              index={index}
              onMove={onMove}
              gripProps={reorder.handleProps(id)}
              measureSiblings={measureSiblings}
              onDragPreview={onDragPreview}
              {...sections[id]}
            />
          </div>
        );
      })}
      <ReorderAnnouncer message={reorder.announcement} />
    </>
  );
}

/** Matches `-m-1.5` on the Quick View stack: how far its padded scroller extends past the cards' old box. */
const QUICK_VIEW_STACK_BLEED_PX = 6;

function QuickViewCard({
  width,
  right,
  presented,
}: {
  width: number;
  right: number;
  presented: boolean;
}) {
  const surface = useEnvironmentSurface();
  const actions = useEnvironmentActions();
  const { active } = useActiveWorkspace();
  const open = surface.quickViewOpen;
  const stackRef = React.useRef<HTMLElement | null>(null);
  const { rendered: present } = usePresence(open, stackRef);
  const available = Boolean(active?.folderPath) && active?.permission !== "none";

  React.useLayoutEffect(() => {
    if (open && present && presented && surface.frontSurface === "quick-view") {
      // Keep focus that is already inside Quick View (a card the user just pressed).
      if (stackRef.current?.contains(document.activeElement)) return;
      stackRef.current
        ?.querySelector<HTMLButtonElement>("[data-quick-view-section] button[aria-expanded]")
        ?.focus();
    }
  }, [open, surface.frontSurface, present, presented]);

  return (
    <aside
      ref={stackRef}
      id="quick-view-card"
      data-environment-surface="quick-view"
      data-surface-mode="quick-view"
      hidden={!present}
      inert={!open || !presented ? true : undefined}
      aria-hidden={!open || !presented ? true : undefined}
      data-state={open ? (presented ? "open" : "covered") : "closed"}
      aria-label="Quick View"
      onFocusCapture={() => actions.activateSurface("quick-view")}
      onPointerDownCapture={() => actions.activateSurface("quick-view")}
      className={cn(
        "quick-view-card no-drag absolute top-14 z-30 -m-1.5 flex max-h-[calc(100%-3.5rem)] flex-col gap-2 overflow-y-auto p-2 text-primary transition-[right,width,opacity,transform] duration-(--motion-large-duration) ease-emphasized motion-reduce:transition-none",
        (!open || !presented) && "translate-x-[calc(100%+0.75rem)] opacity-0",
      )}
      style={{
        // The scroller pads out beyond the cards so card shadows, a dragged card's lift and
        // its overshoot aren't clipped; the negative margin keeps the cards where they were.
        width: width + 2 * QUICK_VIEW_STACK_BLEED_PX,
        right,
        pointerEvents: open && presented ? "auto" : "none",
      }}
    >
      {present ? (
        active && available ? (
          <QuickViewCards workspace={active} live={open && presented} />
        ) : (
          <div className="shrink-0 rounded-dialog bg-popover shadow-popover">
            <QuickViewUnavailable workspace={active} />
          </div>
        )
      ) : null}
    </aside>
  );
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
  const { tab, activeChat, navigationOwner, toolsOpen, quickViewOpen } = surface;
  const { openTools, showTools, closeTools, showQuickView, closeQuickView } = actions;
  const { preferredWidth, commitPreferredWidth } = panelWidth;
  const currentChatId = chatId ?? activeChat.chatId;
  React.useLayoutEffect(() => {
    if (design === "pending") return;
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
  const dockDevice = React.useCallback(
    (deviceChatId: string, key: string) => {
      deviceWorkspace.setFloating(deviceChatId, null);
      deviceWorkspace.updateTabs(deviceChatId, (tabs) => selectDeviceTab(tabs, key));
      actions.showTools("devices");
    },
    [actions.showTools],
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
      <QuickViewCard
        width={quickViewLayout.width}
        right={quickViewLayout.right}
        presented={quickViewPresented}
      />
      <div
        aria-hidden="true"
        className={cn(
          "h-full shrink-0 transition-[width] duration-(--motion-large-duration) ease-emphasized motion-reduce:transition-none",
          resizing && "transition-none",
        )}
        style={{ width: fullOpen && inline ? renderedWidth : 0 }}
      />
      <EnvironmentPanelSurface
        width={renderedWidth}
        containerWidth={containerWidth}
        inline={inline}
        presented={toolsPresented}
        resizing={resizing}
        setResizing={panelWidth.setResizing}
        setWidth={panelWidth.setPreferredWidth}
        persistWidth={panelWidth.commitPreferredWidth}
      />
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
      aria-controls="environment-panel"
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
      aria-controls="quick-view-card"
      title="Toggle Quick View"
      data-quick-view-toggle
    >
      <QuickViewIcon />
    </Button>
  );
}
