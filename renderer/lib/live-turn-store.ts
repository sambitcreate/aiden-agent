import * as React from "react";
import type { ChatUiVisualV1 } from "../shared/aiden-ui/types";
import {
  isChatHtmlArtifact,
  isChatImageArtifact,
  type ChatArtifactV1,
} from "../shared/chat-artifacts";
import { isToolStep, type GenerationTimeline } from "../shared/generation-timeline";
import type { ModelCallRetryView } from "../shared/model-call-retry";
import type { LiveSubagentTranscripts } from "../shared/subagent-transcript";
import type { SubagentRunSnapshot } from "../shared/subagent-runs";
import type { VisualDrafts } from "./html-artifact-transcript";
import type { UiDrafts } from "./ui-visual-transcript";

/**
 * How long after the last text delta the activity row may keep saying
 * "Responding…". Beyond this the model is reasoning or writing tool-call
 * arguments, and the row should shimmer instead of going static; wide enough
 * that bursty providers do not flap the label mid-prose.
 */
export const TEXT_STREAMING_IDLE_MS = 2_000;

export const NO_STREAMING_ARTIFACTS: readonly ChatArtifactV1[] = [];
export const NO_UI_VISUALS: readonly ChatUiVisualV1[] = [];
export const NO_LIVE_SUBAGENTS: readonly SubagentRunSnapshot[] = [];
export const NO_LIVE_SUBAGENT_TRANSCRIPTS: LiveSubagentTranscripts = new Map();
export const NO_UI_DRAFTS: UiDrafts = new Map();
export const NO_VISUAL_DRAFTS: VisualDrafts = new Map();
export const NO_ARTIFACT_PLACEMENTS: ReadonlyMap<string, string> = new Map();
export const NO_WIDE_VISUALS: ReadonlySet<string> = new Set();

export interface LiveTurnState {
  readonly streamingText: string | null;
  readonly streamingReasoning: string | null;
  readonly streamingArtifacts: readonly ChatArtifactV1[];
  readonly streamingArtifactPlacements: ReadonlyMap<string, string>;
  readonly streamingWideVisuals: ReadonlySet<string>;
  readonly visualDrafts: VisualDrafts;
  readonly streamingUiVisuals: readonly ChatUiVisualV1[];
  readonly uiDrafts: UiDrafts;
  readonly streamComplete: boolean;
  readonly persistedHandoffMessageId: string | null;
  readonly isStartingGeneration: boolean;
  readonly isStoppingGeneration: boolean;
  readonly isModelLoading: boolean;
  readonly modelCallRetry: ModelCallRetryView | null;
  readonly canStopGeneration: boolean;
  readonly hasUnpersistedResponse: boolean;
  readonly settlementResyncPending: boolean;
  readonly generationTimeline: GenerationTimeline | null;
  readonly liveSubagents: readonly SubagentRunSnapshot[];
  readonly liveSubagentTranscripts: LiveSubagentTranscripts;
  readonly error: string | null;
  readonly textStreaming: boolean;
}

export interface LiveTurnPhaseSnapshot {
  readonly hasStreamingText: boolean;
  readonly hasUnpersistedResponse: boolean;
  readonly settlementResyncPending: boolean;
  readonly isStartingGeneration: boolean;
  readonly isStoppingGeneration: boolean;
  readonly canStopGeneration: boolean;
  readonly timelineCompacting: boolean;
}

export interface LiveTurnListLayoutSnapshot {
  readonly hasStreamingText: boolean;
  readonly streamingRowVisibleBase: boolean;
  readonly persistedHandoffMessageId: string | null;
  readonly liveHtmlArtifactIdsKey: string;
  readonly liveImageArtifactIdsKey: string;
  readonly liveUiVisualIdsKey: string;
  readonly hasUiDrafts: boolean;
  readonly hasVisualDrafts: boolean;
  readonly liveSubagentRunIdsKey: string;
}

export interface LiveTurnSubagentsSnapshot {
  readonly liveSubagents: readonly SubagentRunSnapshot[];
  readonly liveSubagentTranscripts: LiveSubagentTranscripts;
}

const INITIAL_LIVE_TURN_STATE: LiveTurnState = {
  streamingText: null,
  streamingReasoning: null,
  streamingArtifacts: NO_STREAMING_ARTIFACTS,
  streamingArtifactPlacements: NO_ARTIFACT_PLACEMENTS,
  streamingWideVisuals: NO_WIDE_VISUALS,
  visualDrafts: NO_VISUAL_DRAFTS,
  streamingUiVisuals: NO_UI_VISUALS,
  uiDrafts: NO_UI_DRAFTS,
  streamComplete: false,
  persistedHandoffMessageId: null,
  isStartingGeneration: false,
  isStoppingGeneration: false,
  isModelLoading: false,
  modelCallRetry: null,
  canStopGeneration: false,
  hasUnpersistedResponse: false,
  settlementResyncPending: false,
  generationTimeline: null,
  liveSubagents: NO_LIVE_SUBAGENTS,
  liveSubagentTranscripts: NO_LIVE_SUBAGENT_TRANSCRIPTS,
  error: null,
  textStreaming: false,
};

export function isGenerationTimelineCompacting(timeline: GenerationTimeline | null): boolean {
  return (
    timeline?.steps.some(
      (step) =>
        isToolStep(step) &&
        step.toolName === "compact_context" &&
        (step.status === "pending" || step.status === "running"),
    ) ?? false
  );
}

function computePhaseSnapshot(state: LiveTurnState): LiveTurnPhaseSnapshot {
  return {
    hasStreamingText: state.streamingText !== null,
    hasUnpersistedResponse: state.hasUnpersistedResponse,
    settlementResyncPending: state.settlementResyncPending,
    isStartingGeneration: state.isStartingGeneration,
    isStoppingGeneration: state.isStoppingGeneration,
    canStopGeneration: state.canStopGeneration,
    timelineCompacting: isGenerationTimelineCompacting(state.generationTimeline),
  };
}

function phaseSnapshotsEqual(a: LiveTurnPhaseSnapshot, b: LiveTurnPhaseSnapshot): boolean {
  return (
    a.hasStreamingText === b.hasStreamingText &&
    a.hasUnpersistedResponse === b.hasUnpersistedResponse &&
    a.settlementResyncPending === b.settlementResyncPending &&
    a.isStartingGeneration === b.isStartingGeneration &&
    a.isStoppingGeneration === b.isStoppingGeneration &&
    a.canStopGeneration === b.canStopGeneration &&
    a.timelineCompacting === b.timelineCompacting
  );
}

function computeListLayoutSnapshot(state: LiveTurnState): LiveTurnListLayoutSnapshot {
  const htmlIds: string[] = [];
  const imageIds: string[] = [];
  for (const artifact of state.streamingArtifacts) {
    if (isChatHtmlArtifact(artifact)) htmlIds.push(artifact.mediaId);
    else if (isChatImageArtifact(artifact)) imageIds.push(artifact.attachment.id);
  }
  const uiIds: string[] = [];
  for (const visual of state.streamingUiVisuals) uiIds.push(visual.id);
  const subagentIds: string[] = [];
  for (const run of state.liveSubagents) subagentIds.push(run.runId);
  return {
    hasStreamingText: state.streamingText !== null,
    streamingRowVisibleBase: Boolean(
      state.generationTimeline ||
      state.liveSubagents.length > 0 ||
      state.streamingReasoning ||
      state.streamingText ||
      htmlIds.length > 0 ||
      state.streamingUiVisuals.length > 0 ||
      state.uiDrafts.size > 0,
    ),
    persistedHandoffMessageId: state.persistedHandoffMessageId,
    liveHtmlArtifactIdsKey: htmlIds.join("\0"),
    liveImageArtifactIdsKey: imageIds.join("\0"),
    liveUiVisualIdsKey: uiIds.join("\0"),
    hasUiDrafts: state.uiDrafts.size > 0,
    hasVisualDrafts: state.visualDrafts.size > 0,
    liveSubagentRunIdsKey: subagentIds.join("\0"),
  };
}

function listLayoutSnapshotsEqual(
  a: LiveTurnListLayoutSnapshot,
  b: LiveTurnListLayoutSnapshot,
): boolean {
  return (
    a.hasStreamingText === b.hasStreamingText &&
    a.streamingRowVisibleBase === b.streamingRowVisibleBase &&
    a.persistedHandoffMessageId === b.persistedHandoffMessageId &&
    a.liveHtmlArtifactIdsKey === b.liveHtmlArtifactIdsKey &&
    a.liveImageArtifactIdsKey === b.liveImageArtifactIdsKey &&
    a.liveUiVisualIdsKey === b.liveUiVisualIdsKey &&
    a.hasUiDrafts === b.hasUiDrafts &&
    a.hasVisualDrafts === b.hasVisualDrafts &&
    a.liveSubagentRunIdsKey === b.liveSubagentRunIdsKey
  );
}

/**
 * Per-pane external store isolating high-frequency live-turn streaming fields
 * (`streamingText`, `streamingReasoning`, `generationTimeline`, artifacts,
 * drafts, live subagents, retry ticks) from `ChatPane`, Header, `Composer`,
 * `AgentModelPopover`, and settled transcript rows.
 */
export class LiveTurnStore {
  private state: LiveTurnState = INITIAL_LIVE_TURN_STATE;
  private phaseSnapshot: LiveTurnPhaseSnapshot = computePhaseSnapshot(INITIAL_LIVE_TURN_STATE);
  private listLayoutSnapshot: LiveTurnListLayoutSnapshot =
    computeListLayoutSnapshot(INITIAL_LIVE_TURN_STATE);
  private subagentsSnapshot: LiveTurnSubagentsSnapshot = {
    liveSubagents: NO_LIVE_SUBAGENTS,
    liveSubagentTranscripts: NO_LIVE_SUBAGENT_TRANSCRIPTS,
  };

  private readonly liveListeners = new Set<() => void>();
  private readonly phaseListeners = new Set<() => void>();
  private readonly listLayoutListeners = new Set<() => void>();
  private readonly subagentListeners = new Set<() => void>();
  private textStreamingTimer: number | null = null;

  getSnapshot = (): LiveTurnState => this.state;

  getPhaseSnapshot = (): LiveTurnPhaseSnapshot => this.phaseSnapshot;

  getListLayoutSnapshot = (): LiveTurnListLayoutSnapshot => this.listLayoutSnapshot;

  getSubagentsSnapshot = (): LiveTurnSubagentsSnapshot => this.subagentsSnapshot;

  subscribeLive = (listener: () => void): (() => void) => {
    this.liveListeners.add(listener);
    return () => {
      this.liveListeners.delete(listener);
    };
  };

  subscribePhase = (listener: () => void): (() => void) => {
    this.phaseListeners.add(listener);
    return () => {
      this.phaseListeners.delete(listener);
    };
  };

  subscribeListLayout = (listener: () => void): (() => void) => {
    this.listLayoutListeners.add(listener);
    return () => {
      this.listLayoutListeners.delete(listener);
    };
  };

  subscribeSubagents = (listener: () => void): (() => void) => {
    this.subagentListeners.add(listener);
    return () => {
      this.subagentListeners.delete(listener);
    };
  };

  update(patch: Partial<LiveTurnState> | ((prev: LiveTurnState) => Partial<LiveTurnState>)): void {
    const partial = typeof patch === "function" ? patch(this.state) : patch;
    let changed = false;
    for (const key of Object.keys(partial) as Array<keyof LiveTurnState>) {
      if (!Object.is(partial[key], this.state[key])) {
        changed = true;
        break;
      }
    }
    if (!changed) return;
    const prev = this.state;
    const next: LiveTurnState = { ...prev, ...partial };
    this.state = next;

    // Fast path: pure streamingText / streamingReasoning / textStreaming growth
    // (when non-empty -> non-empty) never alters phase or list-layout snapshots;
    // skip 4 array + string-join allocations on every 60Hz token tick.
    const phaseInputsChanged =
      (prev.streamingText !== null) !== (next.streamingText !== null) ||
      prev.hasUnpersistedResponse !== next.hasUnpersistedResponse ||
      prev.isStartingGeneration !== next.isStartingGeneration ||
      prev.isStoppingGeneration !== next.isStoppingGeneration ||
      prev.canStopGeneration !== next.canStopGeneration ||
      prev.generationTimeline !== next.generationTimeline;
    let phaseChanged = false;
    if (phaseInputsChanged) {
      const nextPhase = computePhaseSnapshot(next);
      phaseChanged = !phaseSnapshotsEqual(this.phaseSnapshot, nextPhase);
      if (phaseChanged) this.phaseSnapshot = nextPhase;
    }

    const listLayoutInputsChanged =
      (prev.streamingText !== null) !== (next.streamingText !== null) ||
      Boolean(prev.streamingText) !== Boolean(next.streamingText) ||
      Boolean(prev.streamingReasoning) !== Boolean(next.streamingReasoning) ||
      prev.generationTimeline !== next.generationTimeline ||
      prev.liveSubagents !== next.liveSubagents ||
      prev.persistedHandoffMessageId !== next.persistedHandoffMessageId ||
      prev.streamingArtifacts !== next.streamingArtifacts ||
      prev.streamingUiVisuals !== next.streamingUiVisuals ||
      prev.uiDrafts !== next.uiDrafts ||
      prev.visualDrafts !== next.visualDrafts;
    let listLayoutChanged = false;
    if (listLayoutInputsChanged) {
      const nextListLayout = computeListLayoutSnapshot(next);
      listLayoutChanged = !listLayoutSnapshotsEqual(this.listLayoutSnapshot, nextListLayout);
      if (listLayoutChanged) this.listLayoutSnapshot = nextListLayout;
    }

    const subagentsChanged =
      prev.liveSubagents !== next.liveSubagents ||
      prev.liveSubagentTranscripts !== next.liveSubagentTranscripts;
    if (subagentsChanged) {
      this.subagentsSnapshot = {
        liveSubagents: next.liveSubagents,
        liveSubagentTranscripts: next.liveSubagentTranscripts,
      };
    }

    for (const listener of [...this.liveListeners]) listener();
    if (phaseChanged) {
      for (const listener of [...this.phaseListeners]) listener();
    }
    if (listLayoutChanged) {
      for (const listener of [...this.listLayoutListeners]) listener();
    }
    if (subagentsChanged) {
      for (const listener of [...this.subagentListeners]) listener();
    }
  }

  markTextStreaming(): void {
    if (this.textStreamingTimer !== null) {
      window.clearTimeout(this.textStreamingTimer);
    }
    this.textStreamingTimer = window.setTimeout(() => {
      this.textStreamingTimer = null;
      this.update({ textStreaming: false });
    }, TEXT_STREAMING_IDLE_MS);
    if (!this.state.textStreaming) {
      this.update({ textStreaming: true });
    }
  }

  flushStreamFrame(nextText: string | null, nextReasoning: string | null, markText: boolean): void {
    if (markText) {
      if (this.textStreamingTimer !== null) {
        window.clearTimeout(this.textStreamingTimer);
      }
      this.textStreamingTimer = window.setTimeout(() => {
        this.textStreamingTimer = null;
        this.update({ textStreaming: false });
      }, TEXT_STREAMING_IDLE_MS);
    }
    this.update({
      ...(nextText !== null ? { streamingText: nextText } : {}),
      ...(nextReasoning !== null ? { streamingReasoning: nextReasoning } : {}),
      ...(markText ? { textStreaming: true } : {}),
    });
  }

  clearTextStreamingTimer(): void {
    if (this.textStreamingTimer !== null) {
      window.clearTimeout(this.textStreamingTimer);
      this.textStreamingTimer = null;
    }
  }

  clearTextStreaming(): void {
    this.clearTextStreamingTimer();
    this.update({ textStreaming: false });
  }

  scheduleTextStreamingExpiry(remainingMs: number): void {
    this.clearTextStreamingTimer();
    if (remainingMs <= 0) {
      this.update({ textStreaming: false });
      return;
    }
    this.update({ textStreaming: true });
    this.textStreamingTimer = window.setTimeout(() => {
      this.textStreamingTimer = null;
      this.update({ textStreaming: false });
    }, remainingMs);
  }

  resetLiveTurnCore(nextStreamingText: string | null): void {
    this.update({
      streamingText: nextStreamingText,
      streamingReasoning: null,
      streamingArtifacts: NO_STREAMING_ARTIFACTS,
      visualDrafts: NO_VISUAL_DRAFTS,
      streamingUiVisuals: NO_UI_VISUALS,
      uiDrafts: NO_UI_DRAFTS,
      streamComplete: false,
      isStoppingGeneration: false,
      isModelLoading: false,
      modelCallRetry: null,
      generationTimeline: null,
      liveSubagents: NO_LIVE_SUBAGENTS,
      liveSubagentTranscripts: NO_LIVE_SUBAGENT_TRANSCRIPTS,
    });
  }

  resetForChat(): void {
    this.clearTextStreamingTimer();
    this.update({
      ...INITIAL_LIVE_TURN_STATE,
    });
  }

  dispose(): void {
    this.clearTextStreamingTimer();
    this.liveListeners.clear();
    this.phaseListeners.clear();
    this.listLayoutListeners.clear();
    this.subagentListeners.clear();
  }
}

const NOOP_SUBSCRIBE = () => () => {};
const getNull = () => null;

export function useLiveTurnPhase(store: LiveTurnStore): LiveTurnPhaseSnapshot {
  return React.useSyncExternalStore(
    store.subscribePhase,
    store.getPhaseSnapshot,
    store.getPhaseSnapshot,
  );
}

export function useLiveTurnListLayout(
  store: LiveTurnStore | undefined,
): LiveTurnListLayoutSnapshot | null {
  const getSnapshot = store ? store.getListLayoutSnapshot : getNull;
  return React.useSyncExternalStore(
    store ? store.subscribeListLayout : NOOP_SUBSCRIBE,
    getSnapshot,
    getSnapshot,
  );
}

export function useLiveTurnSnapshot(store: LiveTurnStore | undefined): LiveTurnState | null {
  const getSnapshot = store ? store.getSnapshot : getNull;
  return React.useSyncExternalStore(
    store ? store.subscribeLive : NOOP_SUBSCRIBE,
    getSnapshot,
    getSnapshot,
  );
}

export function useLiveTurnSubagents(store: LiveTurnStore): LiveTurnSubagentsSnapshot {
  return React.useSyncExternalStore(
    store.subscribeSubagents,
    store.getSubagentsSnapshot,
    store.getSubagentsSnapshot,
  );
}
