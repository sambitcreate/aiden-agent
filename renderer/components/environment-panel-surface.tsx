import * as React from "react";
import { Plus } from "lucide-react";
import { toast } from "./ui-toast";
import { ChatContextPanel } from "./chat-context-panel";
import { WorkspaceToolLauncher } from "./workspace-tool-launcher";
import { WORKSPACE_TOOLS, workspaceToolLabel } from "../lib/workspace-tools";
import { workspaceArtifactChangeRequest } from "../lib/workspace-artifacts-view";
import type { WorkspaceArtifactView } from "../shared/workspace-artifacts";
import { stageComposerText } from "../lib/composer-draft-store";
import { sendPromptToChat } from "../lib/chat-prompt-bridge";
import { useWorkspaceTerminal, TerminalSideTarget } from "./workspace-terminal-provider";
import { chatBrowserState, type BrowserState } from "../shared/browser";
import { acceptBrowserState } from "../lib/browser-ui-state";
import { cn } from "../lib/ui-utils";
import { useActiveWorkspace } from "../lib/workspace-context";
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
  subagentHelperChatTranscript,
  useSubagentHelperChatSelector,
  useSubagentHelperChatStore,
} from "../lib/subagent-helper-chat-store";
import {
  subagentHelperApprovalFor,
  subagentHelperHasActiveHelpers,
  withSubagentApprovalWaitViews,
} from "../lib/subagent-helper-chat-state";
import { mergeSubagentTranscript } from "../shared/subagent-transcript";
import { browserApi } from "../lib/ipc";
import { subagentsApi } from "../lib/ipc-subagents";
import { subagentOverviewSummary } from "../lib/subagent-panel-state";
import {
  availableEnvironmentPanelTabs,
  environmentPanelViewOrder,
  type EnvironmentPanelTab,
} from "../lib/environment-panel-state";
import { deviceTabKey } from "../lib/device-tabs";
import { deviceWorkspace } from "../lib/device-workspace-store";
import { prefersReducedMotion } from "../lib/appearance-runtime";
import { usePresence } from "../lib/use-presence";
import {
  arrangeByDraft,
  ReorderAnnouncer,
  reorderMessage,
  useReorderDraft,
} from "../lib/reorder-draft";
import { DeviceTabContextMenu, DeviceTabRenameInput, useDeviceTabs } from "./device-workspace-tabs";
import {
  WorkbenchPanel,
  focusStripTabNextFrame,
  type WorkbenchTab,
  type WorkbenchView,
} from "./workbench-panel";
import {
  EnvironmentPanelLazyViewsContext,
  useEnvironmentActions,
  useEnvironmentArtifacts,
  useEnvironmentContextDetails,
  useEnvironmentGuards,
  useEnvironmentSubagents,
  useEnvironmentSurface,
} from "./environment-panel";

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

export function EnvironmentPanelSurface({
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
  const activeReviewRequest =
    surface.reviewRequest?.workspaceId === active?.id ? surface.reviewRequest : null;
  const mountedLazyTabsRef = React.useRef<Set<EnvironmentPanelTab>>(new Set());
  if (fullOpen) mountedLazyTabsRef.current.add(surface.tab);
  if (activeFileRequest) mountedLazyTabsRef.current.add("files");
  if (activeReviewRequest) mountedLazyTabsRef.current.add("review");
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
            selectedTurnId={surface.selectedReviewTurnId}
            onSelectTurnId={actions.selectReviewTurn}
            reviewRequest={activeReviewRequest}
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

export function QuickViewCard({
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
