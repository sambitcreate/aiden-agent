import * as React from "react";
import { skipToken, useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { GitFork, Info, MessageCircleQuestion, MoreHorizontal, TriangleAlert } from "lucide-react";
import { AskUserQuestionComposer } from "../components/ask-user-question-composer";
import { ChatLineageLine } from "./chat-lineage-line";
import {
  ApprovalIcon,
  ChatApprovalCard,
  approvalHeadline,
  type ChatApprovalDecisionOptions,
} from "../components/chat-approval-card";
import { Composer, type ComposerSkillCatalog } from "../components/composer";
import {
  ComposerBanner,
  ComposerBannerActions,
  ComposerBannerContent,
  ComposerBannerIcon,
} from "../components/composer-banner";
import { ComposerBannerSlot, ComposerBannerStack } from "../components/composer-banner-stack";
import { ForkSummaryCard, ForkSummaryDialog } from "../components/fork-summary-card";
import { MessageList, type ProviderFailureActions } from "../components/message-list";
import { QueuedMessages } from "../components/queued-messages";
import { RemoteModelPicker } from "../components/remote-new-chat-pickers";
import { ThinkingControl } from "../components/thinking-control";
import { ContextMeter } from "../components/context-meter";
import { RemoteHostChip, RemoteHostStatusRow } from "../components/sidebar-remote";
import {
  AlertDialog,
  Button,
  Dialog,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
  EmptyState,
  Input,
  ScrollArea,
  ScrollAreaFooterStack,
  Text,
  toast,
} from "../components/ui";
import { createChatTurnId, type ApprovalPrompt } from "../lib/ipc";
import { peerHostsApi } from "../lib/ipc-remote";
import { useReportGoalView } from "../lib/use-report-goal-view";
import {
  committedRunInputNotice,
  steerQueuedMessage,
  steerRejectionMessage,
} from "../lib/chat-message-queue";
import { useChatMessageQueue } from "../lib/use-chat-message-queue";
import { forkedFromLabel } from "../lib/chat-copy-view";
import { composerHistoryFromMessages } from "../lib/composer-history";
import { saveComposerDraftText } from "../lib/composer-draft-store";
import {
  releaseAttachments,
  type ChatSessionControl,
  type ChatSessionSnapshot,
} from "../lib/hosts/chat-session-control";
import { composerSurfacesFor } from "../lib/hosts/composer-surfaces";
import { animationFrame } from "../lib/hosts/frame-scheduler";
import {
  HostChatControlError,
  hostResultValue,
  isOutcomeUnknown,
  type HostChatLineage,
  type HostChatTurnReceipt,
} from "../lib/hosts/host-chat-adapter";
import { prepareRemoteAttachmentUploads } from "../lib/hosts/remote-attachments";
import type { HostModelCatalog } from "../lib/hosts/host-resources";
import {
  REMOTE_QUEUE_FENCE_STALL_MS,
  remoteQueueFence,
  remoteQueueFenceHolds,
  sendFencedTurn,
  setRemoteQueueFence,
  useRemoteQueueFence,
} from "../lib/hosts/remote-queue-fence";
import {
  resolveRemoteTurnSelection,
  useRemoteTurnPick,
  type RemoteTurnSelection,
} from "../lib/hosts/remote-turn-selection";
import { hostQueryKeys } from "../lib/hosts/host-query-keys";
import { mapHostForkLineage, RemoteHostAdapter } from "../lib/hosts/remote-host-adapter";
import type { RemoteTranscript } from "../lib/hosts/remote-chat-mapper";
import { RemoteChatSession, type RemoteChatSnapshot } from "../lib/hosts/remote-chat-session";
import { remoteRunTranscript } from "../lib/hosts/remote-stream-translator";
import { useChatSession, type ChatSession } from "../lib/hosts/use-chat-session";
import { sidebarHosts, type SidebarHost } from "../lib/sidebar-remote-groups";
import type { Attachment, ChatMessage } from "../lib/types";
import type {
  AskUserQuestionPromptV1,
  AskUserQuestionResponseV1,
} from "../shared/ask-user-question";
import {
  FORK_SUMMARY_HOLD_MESSAGE,
  forkSummaryHoldsSend,
  type ChatForkLineageV1,
  type ChatForkPosition,
} from "../shared/chat-copy-contract";
import type { ChatRunInputMode, ChatRunInputRejectionReason } from "../shared/chat-run-input";
import {
  hostResourceKey,
  type PeerHostFeedSnapshot,
  type PeerHostStatus,
  type PeerHostView,
  type PeerRunState,
} from "../shared/peer-host";
import {
  PROVIDER_FAILURE_FOLLOW_UPS,
  type ProviderFailureAction,
} from "../shared/provider-failure";
import type { SkillInvocationV1 } from "../shared/slash-commands";
import { isToolStep } from "../shared/generation-timeline";
import { useChatFind } from "../components/use-chat-find";
import { useRemoteChatImages } from "../lib/hosts/remote-images";
import { settingsPathLabel } from "../lib/settings-section";

/**
 * `/host/$hostId/chat/$chatId`: a chat that lives on a paired host, read,
 * followed live and driven from this Mac. Every read and every control goes
 * through the host's adapter and the chat's session control, which bind each
 * operation to the host and chat it started on. Unsupported actions are
 * hidden or disabled with a reason and never fall back to this Mac; nothing
 * here touches this Mac's files, terminal, browser or screen, and an offline
 * host refuses every mutation instead of queueing it.
 */

const NO_SUBAGENTS: [] = [];
const NO_MESSAGES: ChatMessage[] = [];
const NO_HOST_RUNS: readonly PeerRunState[] = [];
const noop = () => {};
const subscribeNothing = () => noop;
const nothing = () => null;

const INPUT_REJECTION: Record<ChatRunInputRejectionReason, string> = {
  run_not_active: "That run already finished. Send this as a new message.",
  cancelled: "That run was stopped before your message arrived.",
  capacity: "Too many messages are already waiting on that run.",
  invalid: "That message can't be added to the run.",
};

export interface RemoteComposerActions {
  send(text: string, attachments?: Attachment[], skill?: SkillInvocationV1): Promise<void>;
  /** `send`, answering with the host's run for the turn, or null when the outcome is held unresolved. */
  sendTurn(
    text: string,
    attachments?: Attachment[],
    skill?: SkillInvocationV1,
  ): Promise<HostChatTurnReceipt | null>;
  submitInput(
    mode: ChatRunInputMode,
  ): (text: string, attachments?: Attachment[], skill?: SkillInvocationV1) => Promise<void>;
}

/**
 * The remote composer's submit callbacks. Resolving consumes the composer's
 * draft and rejecting restores it, so text is restored only when the host
 * certainly did not save it: an unknown outcome is held by the reconciliation
 * banner, and guidance the host saved after its run ended is consumed.
 */
export function remoteComposerActions(
  control: ChatSessionControl | null,
  runId: string | null,
  hostLabel: string,
  /** The model and effort a new turn sends, read when it is sent. */
  turnSelection: () => RemoteTurnSelection["extras"] = () => ({}),
): RemoteComposerActions {
  const sendTurn: RemoteComposerActions["sendTurn"] = async (text, attachments = [], skill) => {
    if (!control) throw new Error(`Connecting to ${hostLabel}…`);
    // Files are read on this Mac and uploaded to the chat's host before the turn starts.
    const uploads = await prepareRemoteAttachmentUploads(attachments);
    try {
      return await control.send(text, {
        ...(uploads.length > 0 ? { attachments: uploads } : {}),
        ...(skill ? { skill } : {}),
        ...turnSelection(),
      });
    } catch (error) {
      // The banner keeps the text and retries it with the same key; the composer clears.
      if (isOutcomeUnknown(error)) return null;
      throw error;
    }
  };
  return {
    sendTurn,
    async send(text, attachments, skill) {
      await sendTurn(text, attachments, skill);
    },
    submitInput:
      (mode) =>
      async (text, attachments = [], skill) => {
        if (!control) throw new Error(`Connecting to ${hostLabel}…`);
        // A running turn on the host takes text only; nothing is dropped silently.
        if (attachments.length > 0 || skill)
          throw new Error("Send attachments and skills as a new message after this run.");
        if (!runId) throw new Error(`Wait for the run to start on ${hostLabel}.`);
        try {
          const result = await control.submitInput(runId, mode, text);
          if (result.admitted) return;
          if (result.committed) {
            // The host saved it to the chat; restoring it would invite a duplicate send.
            toast.info("The run ended first, so your message was saved to the conversation.");
            return;
          }
          throw new Error(INPUT_REJECTION[result.reason ?? "invalid"]);
        } catch (error) {
          if (isOutcomeUnknown(error)) return;
          throw error;
        }
      },
  };
}

/**
 * True while a newly opened chat's composer must wait: a send or guidance
 * submitted from it before is still in flight, and its stored text must not
 * be offered as a fresh draft that could be sent again under a new key. The
 * submitting composer settles that draft (in the microtasks after the ledger
 * records the answer, before this render), so the composer mounts with the
 * text consumed, held by the reconciliation notice, or restored if refused.
 */
function useComposerWaiting(control: ChatSessionControl | null): boolean {
  // Captured once per control, before this pane's composer can submit anything.
  const inFlight = React.useMemo(() => control?.submissionsSettled() ?? null, [control]);
  const [settled, setSettled] = React.useState<Promise<void> | null>(null);
  React.useEffect(() => {
    if (!inFlight) return;
    let current = true;
    void inFlight.then(() => {
      if (current) setSettled(inFlight);
    });
    return () => {
      current = false;
    };
  }, [inFlight]);
  return inFlight !== null && settled !== inFlight;
}

/** Toasts a control failure, unless the reconciliation banner already explains it. */
function reportControlError(control: ChatSessionControl, error: unknown, fallback: string): void {
  if (isOutcomeUnknown(error) && control.getSnapshot().unresolved) return;
  toast.error(error instanceof Error ? error.message : fallback);
}

/** Why a fork on a paired Mac failed, worded like a local fork's failure. */
export function remoteForkErrorMessage(error: unknown, hostLabel: string): string {
  if (isOutcomeUnknown(error)) {
    return `${hostLabel} didn't confirm the fork. Fork again to check; it won't make a second copy.`;
  }
  if (error instanceof HostChatControlError) {
    // The source is mid-run or waiting on an approval on that Mac.
    if (error.remoteCode === "operation_in_progress" && error.retryable) {
      return "Finish the current response or approval before copying this chat.";
    }
    if (error.remoteCode === "revision_conflict")
      return `This chat changed on ${hostLabel}. Try forking again.`;
  }
  return error instanceof Error && error.message ? error.message : "Couldn't fork this chat.";
}

function ReadOnlyApprovalCard({ prompt, reason }: { prompt: ApprovalPrompt; reason: string }) {
  const titleId = `remote-approval-title-${prompt.approvalId}`;
  return (
    <section
      aria-labelledby={titleId}
      data-remote-approval={prompt.approvalId}
      className="approval-shell composer-shell bg-popover p-4 shadow-composer"
    >
      <div className="flex flex-col items-center text-center">
        <ApprovalIcon preview={undefined} command={false} />
        <Text variant="strong" as="p" id={titleId} className="mt-2.5 text-balance">
          {approvalHeadline(prompt)}
        </Text>
      </div>
      <Text
        variant="small"
        as="p"
        className="approval-well mt-3 break-words bg-well px-4 py-3 font-mono whitespace-pre-wrap"
      >
        {prompt.summary}
      </Text>
      <Text variant="small" color="secondary" as="p" className="mt-2.5 text-center text-pretty">
        {reason}
      </Text>
    </section>
  );
}

function ReadOnlyQuestionCard({
  prompt,
  reason,
}: {
  prompt: AskUserQuestionPromptV1;
  reason: string;
}) {
  const titleId = `remote-question-title-${prompt.promptId}`;
  return (
    <section
      aria-labelledby={titleId}
      data-remote-question={prompt.promptId}
      className="composer-shell bg-popover p-4 shadow-composer"
    >
      <div className="flex items-start gap-3">
        <span className="approval-icon-tile grid size-9 shrink-0 place-items-center bg-status-warning-surface text-status-warning">
          <MessageCircleQuestion className="size-4" aria-hidden="true" />
        </span>
        <div className="min-w-0 flex-1">
          <Text variant="small-strong" as="p" id={titleId}>
            Aiden is asking a question
          </Text>
          {prompt.questions.map((question, index) => (
            <Text
              key={index}
              variant="small"
              color="secondary"
              as="p"
              className="mt-0.5 break-words"
            >
              {question.question}
            </Text>
          ))}
          <Text variant="small" color="tertiary" as="p" className="mt-1.5">
            {reason}
          </Text>
        </div>
      </div>
    </section>
  );
}

/** A soft notice row above the composer: an icon, one message and its actions. */
function ControlNotice({
  tone,
  role,
  children,
  actions,
  ...rest
}: {
  tone: "info" | "warning";
  role?: "alert" | "status" | "group" | "region";
  children: React.ReactNode;
  actions?: React.ReactNode;
} & Omit<React.HTMLAttributes<HTMLDivElement>, "role">) {
  const Icon = tone === "warning" ? TriangleAlert : Info;
  const bannerTone = tone === "warning" ? "warning" : "neutral";
  return (
    <ComposerBanner {...rest} tone={bannerTone} role={role}>
      <ComposerBannerIcon tone={bannerTone}>
        <Icon className="size-4" aria-hidden="true" />
      </ComposerBannerIcon>
      <ComposerBannerContent>{children}</ComposerBannerContent>
      {actions ? <ComposerBannerActions>{actions}</ComposerBannerActions> : null}
    </ComposerBanner>
  );
}

export interface RemoteChatLiveRunSource {
  subscribeRun(listener: () => void): () => void;
  getRunSnapshot(): RemoteChatSnapshot["run"];
}

export interface RemoteChatPaneProps {
  title: string;
  host: SidebarHost;
  /** `null` until the session for this chat exists. */
  snapshot: RemoteChatSnapshot | null;
  /** Live run channel so streaming text deltas update only the leaf transcript. */
  liveRunSource?: RemoteChatLiveRunSource | null;
  /** Control for this chat on its host; `null` until the host's adapter exists. */
  chat: ChatSession | null;
  onLoadOlder(): void;
  onReconnect(hostId: string): Promise<void>;
  onManage(): void;
  /** The host deleted this chat; leave its view. */
  onRemoved(): void;
  /** The skills this chat's host offers after `$`; absent when it grants none. */
  hostSkills?: ComposerSkillCatalog;
  /**
   * True when the host's chat list includes this chat. Bot chats are never
   * listed and can't be forked on a paired Mac, so only listed chats fork.
   */
  forkable?: boolean;
  /** Where this chat was forked from, when it is a fork. */
  lineage?: RemoteChatLineage;
  /** Opens another chat on the same host: a new fork, or a fork's source. */
  onOpenChat?(chatId: string): void;
  /** Called as a summary action starts; the returned function takes the action's answer. */
  beginLineageChange?(): (lineage: HostChatLineage) => void;
  /** This chat's runs as the host feed reports them (`run.state`, keyed by run id). */
  hostRuns?: readonly PeerRunState[];
  /** The host's models, for this chat's model and effort controls. */
  models?: HostModelCatalog;
  modelsLoading?: boolean;
}

export interface RemoteChatLineage {
  forkedFrom: ChatForkLineageV1;
  /** The source chat's title, while the host still lists it. */
  sourceTitle?: string;
}

const RemoteChatMessageList = React.memo(function RemoteChatMessageList({
  liveRunSource,
  fallbackRun,
  chatId,
  messages,
  snapshotError,
  failureActions,
  onFork,
  forkDisabledReason,
  onForkWithSummary,
  forkBeforeFirstPrompt,
  forkSummary,
}: {
  liveRunSource: RemoteChatLiveRunSource | null | undefined;
  fallbackRun: RemoteChatSnapshot["run"];
  chatId: string;
  messages: ChatMessage[];
  snapshotError: string | null;
  failureActions: (ProviderFailureActions & { messageId: string }) | undefined;
  onFork: ((messageId: string, position: ChatForkPosition) => void) | undefined;
  forkDisabledReason: string | null;
  onForkWithSummary: ((messageId: string, position: ChatForkPosition) => void) | undefined;
  forkBeforeFirstPrompt: boolean;
  forkSummary: { afterMessageId: string; node: React.ReactNode } | undefined;
}) {
  const getFallbackRun = React.useCallback(() => fallbackRun, [fallbackRun]);
  const run = React.useSyncExternalStore(
    liveRunSource?.subscribeRun ?? subscribeNothing,
    liveRunSource?.getRunSnapshot ?? getFallbackRun,
    liveRunSource?.getRunSnapshot ?? getFallbackRun,
  );
  const row = remoteRunTranscript(run, messages);
  return (
    <MessageList
      chatId={chatId}
      messages={messages}
      // Save and Copy read this Mac's stored chats; this chat is stored on its host.
      storedImageActions={false}
      streamingText={row.streamingText}
      replayedTextLength={run.replayedTextLength}
      streamingReasoning={row.streamingReasoning}
      streamComplete={row.streamComplete}
      persistedHandoffMessageId={row.persistedHandoffMessageId}
      timeline={row.timeline}
      liveSubagents={NO_SUBAGENTS}
      subagentsEnabled={false}
      onOpenSubagent={noop}
      agentActivity={row.agentActivity}
      error={row.error ?? snapshotError}
      failureActions={failureActions}
      onFork={onFork}
      forkDisabledReason={forkDisabledReason}
      onForkWithSummary={onForkWithSummary}
      forkBeforeFirstPrompt={forkBeforeFirstPrompt}
      forkSummary={forkSummary}
    />
  );
});

/** The remote chat's presentation; all state arrives in `snapshot` and `chat`. */
export function RemoteChatPane({
  title,
  host,
  snapshot,
  liveRunSource,
  chat,
  onLoadOlder,
  onReconnect,
  onManage,
  onRemoved,
  hostSkills,
  forkable = false,
  lineage,
  onOpenChat,
  beginLineageChange,
  models,
  modelsLoading = false,
  hostRuns,
}: RemoteChatPaneProps) {
  const control = chat?.control ?? null;
  // The host lists images without their bytes; they draw once read from it.
  const messages = useRemoteChatImages(
    control?.adapter,
    snapshot?.chatId ?? "",
    snapshot?.transcript.messages ?? NO_MESSAGES,
    Boolean(snapshot) && host.availability === "online",
  );
  const composerHistory = React.useMemo(() => composerHistoryFromMessages(messages), [messages]);
  const run = snapshot?.run;
  const row = snapshot ? remoteRunTranscript(snapshot.run, messages) : null;
  const stale = host.availability !== "online";
  const unavailable = host.availability === "offline" || host.availability === "blocked";
  const hasLiveContent = Boolean(row?.streamingText || row?.streamingReasoning || row?.timeline);
  const loading = !snapshot || (!snapshot.loaded && !hasLiveContent && snapshot.error === null);
  const live = Boolean(run && !run.ended);
  const approvals = live && run ? run.approvals : [];
  const questions = live && run ? run.questions : [];
  const runId = live ? (run?.runId ?? null) : null;
  const findBar = useChatFind(
    snapshot ? `${snapshot.hostId}/${snapshot.chatId}` : `${host.id}/pending`,
  );

  const state: ChatSessionSnapshot | null = chat?.snapshot ?? null;
  const capabilities = control?.adapter.capabilities();
  // Until the session control exists every action waits for the host.
  const refusal = (capability: Parameters<ChatSessionControl["refusal"]>[0]): string | null =>
    control ? control.refusal(capability) : `Connecting to ${host.label}…`;
  const sendRefusal = refusal("send");
  const cancelRefusal = refusal("cancel");
  const steerRefusal = refusal("steer");
  const questionRefusal = refusal("answerQuestion");
  const renameRefusal = refusal("rename");
  const removeRefusal = refusal("remove");
  const unresolved = state?.unresolved ?? null;
  const elsewhere = state?.elsewhere ?? null;
  const revision = snapshot?.transcript.revision ?? undefined;

  const [renaming, setRenaming] = React.useState(false);
  const [renameValue, setRenameValue] = React.useState("");
  const [renameBusy, setRenameBusy] = React.useState(false);
  const [removing, setRemoving] = React.useState(false);
  const [removeBusy, setRemoveBusy] = React.useState(false);

  const decide = (
    prompt: ApprovalPrompt,
    decision: "allow" | "deny",
    options?: ChatApprovalDecisionOptions,
  ) => {
    if (!control || !runId) return;
    void control
      .respondApproval({
        runId,
        approvalId: prompt.approvalId,
        decision,
        ...(options?.scope ? { scope: options.scope } : {}),
        ...(options?.formFillExcludedOrders?.length
          ? { formFillExcludedOrders: options.formFillExcludedOrders }
          : {}),
      })
      .catch((error: unknown) =>
        reportControlError(control, error, "Aiden could not send that decision."),
      );
  };

  const answer = async (prompt: AskUserQuestionPromptV1, response: AskUserQuestionResponseV1) => {
    if (!control || !runId) return;
    try {
      await control.answerQuestion({ runId, promptId: prompt.promptId, response });
    } catch (error) {
      reportControlError(control, error, "Aiden could not send that answer.");
    }
  };

  // The model and effort the next turn runs on, as the host lists them.
  const turnKey = snapshot
    ? hostResourceKey({ hostId: snapshot.hostId, resourceId: snapshot.chatId })
    : null;
  const [pick, setPick] = useRemoteTurnPick(turnKey);
  const selection = resolveRemoteTurnSelection(models, snapshot?.transcript.model, pick);
  const [modelMenuOpen, setModelMenuOpen] = React.useState(false);
  const composerRef = React.useRef<HTMLTextAreaElement | null>(null);

  const { sendTurn, submitInput } = remoteComposerActions(
    control,
    runId,
    host.label,
    () => selection.extras,
  );
  // Typed sends, queued ones and Try again all fence the queue on their run.
  const send = (text: string, attachments?: Attachment[], skill?: SkillInvocationV1) =>
    sendFencedTurn(turnKey, () => sendTurn(text, attachments, skill));
  const generating = live && run?.status === "running";

  // A queued turn's run reaches this Mac over the run stream a moment after
  // the host accepts it, so the queue waits until that turn has finished.
  // The fence is kept per host and chat, so reopening the chat keeps it.
  const fence = useRemoteQueueFence(turnKey);
  const [fenceClock, setFenceClock] = React.useState(() => Date.now());
  const fenceHolds = remoteQueueFenceHolds(fence, {
    run: run ? { runId: run.runId, ended: run.ended } : null,
    hostRunState: fence ? hostRuns?.find((entry) => entry.runId === fence.runId)?.state : undefined,
    now: Math.max(fenceClock, fence?.since ?? 0),
  });
  React.useEffect(() => {
    if (fence && !fenceHolds && turnKey && remoteQueueFence(turnKey) === fence)
      setRemoteQueueFence(turnKey, null);
  }, [fence, fenceHolds, turnKey]);
  React.useEffect(() => {
    if (!fence) return;
    // Re-read when the stall fallback is due.
    const timer = setTimeout(
      () => setFenceClock(Date.now()),
      Math.max(0, fence.since + REMOTE_QUEUE_FENCE_STALL_MS - Date.now()),
    );
    return () => clearTimeout(timer);
  }, [fence]);

  // Queued follow-ups wait on this Mac, as in a local chat, and go to the host
  // one at a time as new turns once its run has settled. Steer still joins the
  // running turn on the host directly.
  const { queue: messageQueue, snapshot: queuedState } = useChatMessageQueue({
    chatId: turnKey ?? "remote-chat:pending",
    contextKey: JSON.stringify([selection.model?.providerId, selection.model?.modelId]),
    enabled:
      turnKey !== null &&
      !fenceHolds &&
      !unavailable &&
      !stale &&
      Boolean(capabilities?.has("send")) &&
      runId === null &&
      !state?.sending &&
      !state?.recovering &&
      !unresolved &&
      sendRefusal === null &&
      !forkSummaryHoldsSend(lineage?.forkedFrom),
    // `enabled` already waits for the host's run to end.
    waitUntilIdle: () => Promise.resolve(true),
    send: (message) => send(message.text, message.attachments, message.skillInvocation),
  });
  const queueMessage = async (
    text: string,
    attachments: Attachment[] = [],
    skill?: SkillInvocationV1,
  ) => {
    messageQueue.add({
      id: createChatTurnId(),
      text,
      attachments,
      ...(skill ? { skillInvocation: skill } : {}),
    });
  };
  const canSteerQueued = generating && runId !== null && steerRefusal === null && !state?.stopping;
  const steerQueued = async (id: string) => {
    if (!control || !runId) {
      toast.error("The current response has ended. The message stays queued.");
      return;
    }
    const outcome = await steerQueuedMessage({
      queue: messageQueue,
      id,
      admit: (text) => control.submitInput(runId, "steer", text),
    });
    if (outcome.kind === "admitted")
      toast.info("Guidance sent. Aiden will read it at the next step.");
    else if (outcome.kind === "committed") toast.info(committedRunInputNotice(outcome.reason));
    else if (outcome.kind === "rejected")
      toast.error(`${steerRejectionMessage(outcome.reason)} The message stays queued.`);
    else if (outcome.kind === "unknown") {
      messageQueue.pause();
      toast.error(
        `${host.label} didn't confirm the guidance. The queue is paused; check the conversation before resuming.`,
      );
    }
  };

  // The same next-request projection a local chat's meter shows, read from the
  // host when the chat opens, when a reply settles (the transcript revision
  // moves) and when a different model is picked. Never on a timer.
  const contextAdapter = control?.adapter;
  const contextRevision = snapshot?.transcript.revision ?? null;
  const contextGranted = Boolean(
    contextAdapter?.contextPressure && capabilities?.has("contextPressure"),
  );
  const contextPressure = useQuery({
    queryKey: hostQueryKeys.contextPressure(
      host.id,
      snapshot?.chatId ?? "",
      contextRevision ?? "",
      selection.extras.model,
    ),
    queryFn: async () =>
      hostResultValue(
        await contextAdapter!.contextPressure!(snapshot!.chatId, selection.extras.model),
      ),
    enabled:
      contextGranted &&
      Boolean(snapshot?.loaded) &&
      contextRevision !== null &&
      !stale &&
      runId === null,
    // While a reply runs the last reading stays up; the next one follows it.
    placeholderData: (previous) => previous,
    staleTime: Infinity,
    retry: false,
  });

  // The latest reply failed: offer the next step this Mac can take on the host.
  const [failureBusy, setFailureBusy] = React.useState(false);
  const last = messages[messages.length - 1];
  const failedReplyId =
    runId === null && last?.role === "assistant" && last.providerFailure ? last.id : undefined;
  const failureActions: (ProviderFailureActions & { messageId: string }) | undefined =
    failedReplyId && capabilities?.has("send")
      ? {
          messageId: failedReplyId,
          // A turn already sent from here owns the chat until it settles.
          busy: failureBusy || Boolean(state?.sending) || sendRefusal !== null || fenceHolds,
          // Compaction and provider sign-in happen on that Mac.
          supports: (action: ProviderFailureAction) =>
            action === "try_again" || action === "continue",
          onAction: (action: ProviderFailureAction) => {
            setFailureBusy(true);
            void send(
              action === "continue"
                ? PROVIDER_FAILURE_FOLLOW_UPS.continue
                : PROVIDER_FAILURE_FOLLOW_UPS.try_again,
            )
              .catch((error: unknown) =>
                toast.error(error instanceof Error ? error.message : "Couldn't try that again."),
              )
              .finally(() => setFailureBusy(false));
          },
          ...(models ? { onSwitchModel: () => setModelMenuOpen(true) } : {}),
        }
      : undefined;

  const stop = () => {
    // Stop ends this response only; queued follow-ups stay, paused, to resume or delete.
    messageQueue.pause();
    if (!control || !runId) return;
    void control
      .cancel(runId)
      .catch((error: unknown) =>
        reportControlError(control, error, "Aiden could not stop that run."),
      );
  };

  const retry = () => {
    if (!control) return;
    void control.retryUnresolved().catch((error: unknown) => {
      if (!isOutcomeUnknown(error))
        toast.error(error instanceof Error ? error.message : "The retry failed.");
    });
  };

  const commitRename = async () => {
    const next = renameValue.trim();
    if (!control || !next) return;
    setRenameBusy(true);
    try {
      await control.rename(next, revision);
      setRenaming(false);
    } catch (error) {
      reportControlError(control, error, "Aiden could not rename that chat.");
    } finally {
      setRenameBusy(false);
    }
  };

  const commitRemove = async () => {
    if (!control) return;
    setRemoveBusy(true);
    try {
      await control.remove(revision);
      setRemoving(false);
      onRemoved();
    } catch (error) {
      reportControlError(control, error, "Aiden could not delete that chat.");
    } finally {
      setRemoveBusy(false);
    }
  };

  const [forking, setForking] = React.useState(false);
  const [forkSummaryRequest, setForkSummaryRequest] = React.useState<{
    messageId: string;
    position: ChatForkPosition;
  } | null>(null);
  const [forkSummaryBusy, setForkSummaryBusy] = React.useState(false);
  const forkOffered = forkable && Boolean(capabilities?.has("fork"));
  const forkWithSummaryOffered = forkOffered && Boolean(capabilities?.has("forkSummary"));
  const forkDisabledReason =
    runId !== null || state?.sending
      ? "Finish the current response or approval before forking"
      : forking
        ? "A fork is already being made"
        : refusal("fork");

  /**
   * Forks on the host and opens the fork. `before` hands the prompt back as
   * the fork's draft. The composer can't show uploads already staged on the
   * host, so only the prompt's text comes back; its staged attachments are
   * released and the user is told to attach them again.
   */
  const forkAt = async (
    messageId: string,
    position: ChatForkPosition,
    summary?: { instructions?: string },
  ) => {
    if (!control) throw new Error(`Connecting to ${host.label}…`);
    if (forkDisabledReason) throw new Error(`${forkDisabledReason}.`);
    setForking(true);
    try {
      const forked = await control.fork(
        { messageId, position, ...(summary ? { summary } : {}) },
        revision,
      );
      if (forked.prefill) {
        saveComposerDraftText(
          hostResourceKey({ hostId: control.ref.hostId, resourceId: forked.id }),
          forked.prefill.text,
        );
        if (forked.prefill.attachmentIds.length > 0) {
          releaseAttachments(control.adapter, forked.id, forked.prefill.attachmentIds);
          toast.info(
            "The prompt's attachments weren't copied into the fork. Attach them again before you send.",
          );
        }
      }
      onOpenChat?.(forked.id);
    } catch (error) {
      throw new Error(remoteForkErrorMessage(error, host.label));
    } finally {
      setForking(false);
    }
  };

  const forkFromTranscript = (messageId: string, position: ChatForkPosition) => {
    void forkAt(messageId, position).then(
      () =>
        toast.success(
          position === "before" ? "Forked — edit your message and send" : "Chat forked",
        ),
      (error: unknown) =>
        toast.error(error instanceof Error ? error.message : "Couldn't fork this chat."),
    );
  };

  const forkWithSummary = async (instructions: string | undefined) => {
    if (!forkSummaryRequest) return;
    const { messageId, position } = forkSummaryRequest;
    try {
      await forkAt(messageId, position, instructions ? { instructions } : {});
      toast.success(
        position === "before"
          ? "Forked — Aiden is summarizing the original chat. Edit your message and send"
          : "Forked — Aiden is summarizing the original chat",
      );
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Couldn't fork this chat.");
      throw error;
    }
  };

  const forkSummary = lineage?.forkedFrom.summary;
  const runForkSummaryAction = async (action: "retry" | "cancel" | "skip") => {
    if (!control) return;
    setForkSummaryBusy(true);
    const applyLineage = beginLineageChange?.();
    try {
      if (action === "cancel") {
        // The host settles the summary as failed once the attempt stops.
        if (!(await control.cancelForkSummary())) toast.info("The summary already finished.");
        return;
      }
      const answered = await control.forkSummary(action);
      applyLineage?.(answered);
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Couldn't update the fork's summary.");
    } finally {
      setForkSummaryBusy(false);
    }
  };
  // The host refuses a turn until the fork's summary settles.
  const summaryHold = forkSummaryHoldsSend(lineage?.forkedFrom) ? FORK_SUMMARY_HOLD_MESSAGE : null;

  const canSend = Boolean(capabilities?.has("send"));
  const questionAnswerable = Boolean(capabilities?.has("answerQuestion"));
  const openQuestion =
    questionAnswerable && questionRefusal === null && runId ? questions[0] : undefined;
  const approvalAnswerable = Boolean(capabilities?.has("respondApproval"));
  // Decisions go out one at a time, so only the first approval takes input and
  // the rest wait behind it, the way a local chat queues them.
  const openApproval = approvalAnswerable ? approvals[0] : undefined;
  const showChatMenu = Boolean(capabilities?.has("rename") || capabilities?.has("remove"));
  const composerKey = snapshot
    ? hostResourceKey({ hostId: snapshot.hostId, resourceId: snapshot.chatId })
    : null;
  const composerWaiting = useComposerWaiting(control);

  return (
    <>
      <ScrollArea
        focusRegion="chat"
        overlay={findBar}
        className="h-full min-h-0"
        alignFooterToScrollContent
        title={
          <span className="block min-w-0">
            <span className="block truncate">{title}</span>
            {lineage ? (
              <ChatLineageLine
                icon={<GitFork aria-hidden="true" className="size-3 shrink-0" />}
                label={
                  lineage.sourceTitle !== undefined
                    ? forkedFromLabel(lineage.sourceTitle)
                    : "Forked from another chat"
                }
                onClick={
                  lineage.sourceTitle !== undefined && onOpenChat
                    ? () => onOpenChat(lineage.forkedFrom.chatId)
                    : undefined
                }
                forkLineage
              />
            ) : null}
          </span>
        }
        titleAccessory={<RemoteHostChip host={host} />}
        actions={
          showChatMenu ? (
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button iconOnly variant="bar" size="small" aria-label="Chat actions">
                  <MoreHorizontal />
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end">
                {capabilities?.has("rename") ? (
                  <DropdownMenuItem
                    disabled={renameRefusal !== null}
                    onSelect={() => {
                      setRenameValue(title);
                      setRenaming(true);
                    }}
                  >
                    Rename…
                  </DropdownMenuItem>
                ) : null}
                {capabilities?.has("remove") ? (
                  <DropdownMenuItem
                    disabled={removeRefusal !== null}
                    onSelect={() => setRemoving(true)}
                  >
                    Delete…
                  </DropdownMenuItem>
                ) : null}
              </DropdownMenuContent>
            </DropdownMenu>
          ) : null
        }
        autoScrollToBottom
        autoScrollResetKey={snapshot ? `${snapshot.hostId}/${snapshot.chatId}` : null}
        autoScrollDeps={[
          messages.length,
          Boolean(row?.streamingText),
          Boolean(row?.streamingReasoning),
          row?.timeline?.steps.length ?? 0,
          row?.agentActivity?.phase,
          approvals.length,
          questions.length,
        ]}
        showScrollToBottomButton
        streaming={generating}
        footer={
          <ScrollAreaFooterStack>
            {/* Cards and notices sit on the transcript column. The composers
                below carry that inset themselves, as in a local chat, so
                wrapping them here would narrow them by a second gutter. */}
            <ComposerBannerStack>
              {unavailable ? (
                <ComposerBannerSlot key="remote-host-unavailable" group="environment">
                  <div className="flex flex-col gap-1.5">
                    <RemoteHostStatusRow
                      host={host}
                      onReconnect={onReconnect}
                      onManage={onManage}
                    />
                    <Text
                      variant="small"
                      color="secondary"
                      as="p"
                      className="px-1"
                      data-remote-chat-stale="true"
                    >
                      {`Showing the last-known transcript. It updates when ${host.label} is back.`}
                    </Text>
                  </div>
                </ComposerBannerSlot>
              ) : null}
              {elsewhere ? (
                <ComposerBannerSlot key="remote-elsewhere" group="status">
                  <ControlNotice
                    tone="info"
                    role="status"
                    data-remote-elsewhere={elsewhere.kind}
                    actions={
                      <Button
                        variant="muted"
                        size="small"
                        onClick={() => control?.dismissElsewhere()}
                      >
                        Dismiss
                      </Button>
                    }
                  >
                    <Text variant="small-strong" as="p">
                      Already answered elsewhere
                    </Text>
                    <Text variant="small" color="secondary" as="p" className="mt-0.5">
                      {elsewhere.kind === "approval"
                        ? elsewhere.decision
                          ? `Another device ${elsewhere.decision === "allow" ? "allowed" : "denied"} it first. Your decision was not applied.`
                          : "Another device answered it first. Your decision was not applied."
                        : "Another device answered this question first. Your answer was not applied."}
                    </Text>
                  </ControlNotice>
                </ComposerBannerSlot>
              ) : null}
              {state?.unresolvedFork ? (
                <ComposerBannerSlot key="remote-unresolved-fork" group="status">
                  <ControlNotice
                    tone="warning"
                    role="alert"
                    actions={
                      <Button
                        size="small"
                        onClick={() => {
                          void control
                            ?.dismissFork()
                            .catch(() => toast.error("Couldn’t dismiss this saved fork."));
                        }}
                      >{`I checked ${host.label}`}</Button>
                    }
                  >
                    <Text
                      as="p"
                      variant="small"
                    >{`Couldn't confirm the earlier fork. Check the chat list on ${host.label} before creating another. Repeating the same fork can recover it within the safe retry window.`}</Text>
                  </ControlNotice>
                </ComposerBannerSlot>
              ) : null}
              {state?.recoveryError ? (
                <ComposerBannerSlot key="remote-recovery-error" group="status">
                  <ControlNotice
                    tone="warning"
                    role="alert"
                    actions={
                      <Button size="small" onClick={() => void control?.restore()}>
                        Retry recovery
                      </Button>
                    }
                  >
                    <Text as="p" variant="small">
                      {state.recoveryError}
                    </Text>
                  </ControlNotice>
                </ComposerBannerSlot>
              ) : null}
              {unresolved ? (
                <ComposerBannerSlot key="remote-unresolved" group="status">
                  <ControlNotice
                    tone="warning"
                    role="alert"
                    data-remote-unresolved={unresolved.kind}
                    actions={
                      <>
                        <Button
                          variant="muted"
                          size="small"
                          disabled={unresolved.retrying}
                          onClick={() => {
                            void control
                              ?.dismissUnresolved()
                              .catch(() =>
                                toast.error("Couldn’t dismiss this saved request. Try again."),
                              );
                          }}
                        >
                          Dismiss
                        </Button>
                        <Button
                          variant="accent"
                          size="small"
                          disabled={
                            !unresolved.retryAllowed ||
                            unresolved.retrying ||
                            refusal(
                              unresolved.kind === "submitInput" ? "steer" : unresolved.kind,
                            ) !== null
                          }
                          onClick={retry}
                        >
                          Retry
                        </Button>
                      </>
                    }
                  >
                    <Text variant="small-strong" as="p">
                      {unresolved.message}
                    </Text>
                    {unresolved.text ? (
                      <Text
                        variant="small"
                        color="secondary"
                        as="p"
                        className="mt-0.5 line-clamp-3 break-words"
                      >
                        {unresolved.text}
                      </Text>
                    ) : null}
                    <Text variant="small" color="tertiary" as="p" className="mt-1">
                      Retry uses the original request within its safe delivery window. Nothing is
                      resent automatically.
                    </Text>
                  </ControlNotice>
                </ComposerBannerSlot>
              ) : null}
              {openApproval ? (
                <ComposerBannerSlot key="remote-open-approval" group="attention">
                  <ChatApprovalCard
                    pending={openApproval}
                    deciding={state?.decidingApprovalId === openApproval.approvalId}
                    onDecide={(decision, options) => decide(openApproval, decision, options)}
                    disabledReason={
                      refusal("respondApproval") ??
                      (runId ? undefined : "Waiting for the run on that computer.")
                    }
                    pendingCount={approvals.length}
                    keyboardShortcuts
                    computerUseHost="remote"
                  />
                </ComposerBannerSlot>
              ) : null}
              {approvals
                .filter((prompt) => prompt !== openApproval)
                .map((prompt) => (
                  <ComposerBannerSlot key={prompt.approvalId} group="attention">
                    <ReadOnlyApprovalCard
                      prompt={prompt}
                      reason={
                        approvalAnswerable
                          ? "Answer the approval above first."
                          : `Approve or deny it on ${host.label}.`
                      }
                    />
                  </ComposerBannerSlot>
                ))}
              {questions
                .filter((prompt) => prompt !== openQuestion)
                .map((prompt) => (
                  <ComposerBannerSlot key={prompt.promptId} group="attention">
                    <ReadOnlyQuestionCard
                      prompt={prompt}
                      reason={
                        questionAnswerable
                          ? (questionRefusal ?? "Answer the question above first.")
                          : `Answer it on ${host.label}.`
                      }
                    />
                  </ComposerBannerSlot>
                ))}
            </ComposerBannerStack>
            {openQuestion && control ? (
              <AskUserQuestionComposer
                key={openQuestion.promptId}
                prompt={openQuestion}
                submitting={state?.answeringQuestionId === openQuestion.promptId}
                onRespond={(response) => answer(openQuestion, response)}
              />
            ) : canSend && composerKey && composerWaiting ? (
              <div className="aiden-dock-inset chat-content-column pb-4 pt-3 sm:pb-5">
                <Text
                  variant="small"
                  color="secondary"
                  as="p"
                  className="px-1 text-center"
                  data-remote-send-pending="true"
                >
                  {`Waiting for ${host.label} to confirm your last message.`}
                </Text>
              </div>
            ) : canSend && composerKey ? (
              <Composer
                // Keyed by host and chat, so drafts never cross hosts.
                key={composerKey}
                chatId={composerKey}
                surfaces={composerSurfacesFor(capabilities ?? new Set())}
                ready={sendRefusal === null && !state?.recovering && !unresolved && !summaryHold}
                readinessMessage={
                  sendRefusal ??
                  (unresolved
                    ? "Retry or dismiss the message above before sending another."
                    : (summaryHold ?? undefined))
                }
                hasMessages={messages.length > 0}
                historyEntries={composerHistory}
                onSend={send}
                hostSkills={capabilities?.has("skills") ? hostSkills : undefined}
                onQueue={queueMessage}
                onSteer={steerRefusal === null ? submitInput("steer") : undefined}
                hasQueuedMessages={queuedState.messages.length > 0}
                queuedMessages={
                  <QueuedMessages
                    key={composerKey}
                    queue={messageQueue}
                    canSteer={canSteerQueued}
                    onSteer={steerQueued}
                    returnFocus={() => composerRef.current}
                  />
                }
                // Images are refused only when the chat's model is known not to read them.
                visionSupported={
                  selection.hostModel ? selection.hostModel.supportsImages : undefined
                }
                modelPicker={
                  models || modelsLoading ? (
                    <RemoteModelPicker
                      hostLabel={host.label}
                      catalog={models}
                      loading={modelsLoading}
                      selected={selection.model}
                      disabled={generating || Boolean(state?.sending)}
                      onSelect={(model) => setPick({ ...pick, model })}
                      open={modelMenuOpen}
                      onOpenChange={setModelMenuOpen}
                    />
                  ) : undefined
                }
                thinkingControl={
                  selection.levels.length > 0 && selection.thinkingLevel ? (
                    <ThinkingControl
                      providerLabel={selection.hostModel?.label ?? "Model"}
                      level={selection.thinkingLevel}
                      levels={selection.levels}
                      canDisable={selection.canDisable}
                      disabled={generating || Boolean(state?.sending)}
                      disabledReason="Change the effort after this response finishes."
                      onChange={(thinkingLevel) => setPick({ ...pick, thinkingLevel })}
                    />
                  ) : undefined
                }
                contextMeter={
                  // A disabled query still answers from the cache: show only what this host grants.
                  contextGranted && contextPressure.data ? (
                    <ContextMeter
                      pressure={contextPressure.data}
                      // The host compacts during a run; its timeline says when.
                      compacting={
                        row?.timeline?.steps.some(
                          (step) =>
                            isToolStep(step) &&
                            step.toolName === "compact_context" &&
                            (step.status === "pending" || step.status === "running"),
                        ) ?? false
                      }
                    />
                  ) : undefined
                }
                onStop={stop}
                inputRef={composerRef}
                isGenerating={generating || Boolean(state?.sending)}
                canStopGeneration={
                  generating && Boolean(runId) && cancelRefusal === null && !state?.stopping
                }
                stoppingGeneration={Boolean(state?.stopping)}
              />
            ) : control ? (
              <div className="aiden-dock-inset chat-content-column pb-4 pt-3 sm:pb-5">
                <Text
                  variant="small"
                  color="secondary"
                  as="p"
                  className="px-1 text-center"
                  data-remote-send-unsupported="true"
                >
                  {`This chat runs on ${host.label}. ${sendRefusal ?? ""}`.trim()}
                </Text>
              </div>
            ) : null}
          </ScrollAreaFooterStack>
        }
      >
        {loading ? (
          <div
            role="status"
            className="aiden-dock-inset chat-content-column flex min-h-full flex-col justify-center gap-4 py-8"
            aria-label="Loading conversation"
          >
            <div className="ml-auto h-9 w-48 rounded-card bg-well motion-safe:animate-pulse" />
            <div className="h-16 w-72 max-w-full rounded-card bg-well motion-safe:animate-pulse" />
            <div className="ml-auto h-9 w-36 rounded-card bg-well motion-safe:animate-pulse" />
            <span className="sr-only">Loading…</span>
          </div>
        ) : !snapshot.loaded && !hasLiveContent ? (
          <div className="flex min-h-full items-center justify-center">
            <EmptyState
              title="This chat could not be opened"
              description={snapshot.error ?? undefined}
            />
          </div>
        ) : messages.length === 0 && row?.streamingText === null && !row.agentActivity ? (
          <div className="flex min-h-full items-center justify-center">
            <EmptyState title="No messages yet" />
          </div>
        ) : (
          <>
            {snapshot.transcript.hasOlder ? (
              <div className="chat-content-column flex justify-center pt-3">
                <Button
                  variant="muted"
                  size="small"
                  disabled={snapshot.loadingOlder || stale}
                  onClick={onLoadOlder}
                  data-remote-load-older="true"
                >
                  Load older messages
                </Button>
              </div>
            ) : null}
            <RemoteChatMessageList
              liveRunSource={liveRunSource}
              fallbackRun={snapshot.run}
              chatId={snapshot.chatId}
              messages={messages}
              snapshotError={snapshot.error}
              failureActions={failureActions}
              onFork={forkOffered ? forkFromTranscript : undefined}
              forkDisabledReason={forkDisabledReason}
              onForkWithSummary={
                forkWithSummaryOffered
                  ? (messageId, position) => setForkSummaryRequest({ messageId, position })
                  : undefined
              }
              // The host refuses to edit the chat's first prompt in a fork.
              forkBeforeFirstPrompt={snapshot.transcript.hasOlder}
              forkSummary={
                forkSummary
                  ? {
                      afterMessageId: forkSummary.afterMessageId,
                      node: (
                        <ForkSummaryCard
                          key={`${forkSummary.state}:${forkSummary.afterMessageId}`}
                          summary={forkSummary}
                          busy={forkSummaryBusy}
                          onCancel={() => void runForkSummaryAction("cancel")}
                          onRetry={() => void runForkSummaryAction("retry")}
                          onSkip={() => void runForkSummaryAction("skip")}
                        />
                      ),
                    }
                  : undefined
              }
            />
          </>
        )}
      </ScrollArea>

      <ForkSummaryDialog
        open={forkSummaryRequest !== null}
        kind={forkSummaryRequest?.position === "before" ? "edit" : "fork"}
        onOpenChange={(open) => {
          if (!open) setForkSummaryRequest(null);
        }}
        onConfirm={forkWithSummary}
      />

      <Dialog
        open={renaming}
        onOpenChange={(open) => !open && setRenaming(false)}
        title="Rename chat"
        description={`The new name is saved on ${host.label}.`}
        confirmLabel="Save"
        confirmDisabled={!renameValue.trim() || renameRefusal !== null}
        busy={renameBusy}
        onConfirm={commitRename}
      >
        <Input
          value={renameValue}
          onChange={(event) => setRenameValue(event.target.value)}
          placeholder="Chat name"
          aria-label="Chat name"
          autoFocus
        />
      </Dialog>

      <AlertDialog
        open={removing}
        onOpenChange={(open) => !open && setRemoving(false)}
        title="Delete this chat?"
        description={
          <Text variant="small" color="secondary">
            {`“${title}” and its messages will be permanently removed from ${host.label}.`}
          </Text>
        }
        confirmLabel={removeBusy ? "Deleting…" : "Delete"}
        confirmVariant="destructive"
        busy={removeBusy}
        keepOpenOnConfirm
        onConfirm={commitRemove}
      />
    </>
  );
}

interface RemoteChatBinding {
  session: RemoteChatSession;
  adapter: RemoteHostAdapter;
}

/**
 * Owns the adapter and session for one open chat. Both are rebuilt when the
 * host, its grants or the chat change, and disposed with the view, so a late
 * answer for a previous selection can never reach this one.
 */
function useRemoteChatSession(
  host: PeerHostView | undefined,
  chatId: string,
): RemoteChatBinding | null {
  const qc = useQueryClient();
  const [binding, setBinding] = React.useState<RemoteChatBinding | null>(null);
  const hostId = host?.id;
  const grants = host ? `${host.features.join(",")}|${host.capabilities.join(",")}` : "";
  const hostRef = React.useRef(host);
  hostRef.current = host;

  React.useEffect(() => {
    const view = hostRef.current;
    if (!view || view.id !== hostId) return;
    const key = hostQueryKeys.messagesWindow(view.id, chatId);
    const adapter = new RemoteHostAdapter(view);
    const session = new RemoteChatSession({
      adapter,
      chatId,
      frame: animationFrame,
      cache: {
        read: () => qc.getQueryData<RemoteTranscript>(key),
        write: (transcript) => qc.setQueryData(key, transcript),
      },
    });
    const next = { session, adapter };
    setBinding(next);
    session.start();
    return () => {
      session.dispose();
      adapter.dispose();
      setBinding((current) => (current === next ? null : current));
    };
  }, [qc, hostId, grants, chatId]);

  return binding?.adapter.hostId === hostId && binding?.session.getSnapshot().chatId === chatId
    ? binding
    : null;
}

type RemoteChatFrameProps = Omit<RemoteChatPaneProps, "chat">;

/**
 * The skills a remote chat may invoke, read from its host. This Mac's own
 * skill catalog is never read for a remote chat.
 */
export function useHostSkills(
  adapter: RemoteHostAdapter,
  chatId: string,
): ComposerSkillCatalog | undefined {
  const granted = adapter.capabilities().has("skills");
  const query = useQuery({
    queryKey: hostQueryKeys.skills(adapter.hostId, chatId),
    queryFn: async () => hostResultValue(await adapter.skills(chatId)),
    enabled: granted,
    staleTime: 30_000,
  });
  if (!granted) return undefined;
  return {
    // A skill picked for one chat is never sent with another host's or chat's turn.
    scopeId: hostResourceKey({ hostId: adapter.hostId, resourceId: chatId }),
    data: query.data,
    isError: query.isError,
    isFetching: query.isFetching,
    isLoading: query.isLoading,
    refetch: query.refetch,
  };
}

/** A fork's lineage, with the feed revision its row had when the read started. */
interface ForkLineageRead {
  lineage: HostChatLineage;
  feedRevision: string | undefined;
}

/**
 * A fork's lineage with its summary. Feed rows carry the lineage without the
 * summary, so a listed fork reads its chat once. While the summary is pending
 * or failed it can still change elsewhere (it settles, or another device
 * retries or skips it), and each such change moves the row's revision, so the
 * chat is read again whenever the row moved since the last read. A chat too
 * large for one read keeps the feed's lineage and shows no summary card.
 */
export function useRemoteForkLineage(
  adapter: Pick<RemoteHostAdapter, "hostId" | "capabilities" | "forkLineage">,
  chatId: string,
  listed: ChatForkLineageV1 | undefined,
  rowRevision: string | undefined,
): { forkedFrom?: ChatForkLineageV1; beginUpdate(): (lineage: HostChatLineage) => void } {
  const qc = useQueryClient();
  const key = React.useMemo(
    () => hostQueryKeys.forkLineage(adapter.hostId, chatId),
    [adapter.hostId, chatId],
  );
  const enabled = Boolean(listed) && adapter.capabilities().has("messagesWindow");
  // Read when a request starts, so a row that moves during the read triggers another.
  const currentRevision = React.useRef(rowRevision);
  currentRevision.current = rowRevision;
  const query = useQuery({
    queryKey: key,
    queryFn: async (): Promise<ForkLineageRead> => {
      const feedRevision = currentRevision.current;
      return { lineage: hostResultValue(await adapter.forkLineage(chatId)), feedRevision };
    },
    enabled,
    staleTime: Infinity,
    retry: false,
  });
  const read = query.data?.lineage;
  // Only the feed's own revisions are compared; the lineage's revision is a different token.
  const movedElsewhere =
    forkSummaryHoldsSend(read?.forkedFrom) &&
    rowRevision !== undefined &&
    rowRevision !== query.data?.feedRevision;
  React.useEffect(() => {
    if (movedElsewhere && rowRevision !== undefined) {
      void qc.invalidateQueries({ queryKey: key, exact: true });
    }
  }, [qc, movedElsewhere, key, rowRevision]);
  // An action's answer describes the host as of the row the action started from.
  const beginUpdate = React.useCallback(() => {
    const startRevision = currentRevision.current;
    return (lineage: HostChatLineage) => {
      const queryKey = hostQueryKeys.forkLineage(adapter.hostId, chatId);
      if (currentRevision.current === startRevision) {
        qc.setQueryData<ForkLineageRead>(queryKey, { lineage, feedRevision: startRevision });
      } else {
        // The row moved while the action ran, so the answer may be older than
        // what the pane already shows. Read the chat again instead.
        void qc.invalidateQueries({ queryKey, exact: true });
      }
    };
  }, [qc, adapter.hostId, chatId]);
  const forkedFrom = enabled && read?.forkedFrom ? read.forkedFrom : listed;
  return forkedFrom ? { forkedFrom, beginUpdate } : { beginUpdate };
}

/** Binds the pane's session control to this host's adapter and this chat. */
function ControlledRemoteChatPane({
  adapter,
  chatId,
  listedLineage,
  sourceTitle,
  rowRevision,
  ...props
}: RemoteChatFrameProps & {
  adapter: RemoteHostAdapter;
  chatId: string;
  listedLineage?: ChatForkLineageV1;
  sourceTitle?: string;
  rowRevision?: string;
}) {
  const chat = useChatSession(adapter, { hostId: adapter.hostId, chatId });
  const hostSkills = useHostSkills(adapter, chatId);
  // The same host query a new chat on this Mac reads, so both pickers agree.
  const models = useQuery({
    queryKey: hostQueryKeys.models(adapter.hostId),
    queryFn: async () => hostResultValue(await adapter.models()),
    enabled: adapter.capabilities().has("createChat") && props.host.availability === "online",
    staleTime: 60_000,
  });
  const fork = useRemoteForkLineage(adapter, chatId, listedLineage, rowRevision);
  const lineage: RemoteChatLineage | undefined = fork.forkedFrom
    ? { forkedFrom: fork.forkedFrom, ...(sourceTitle !== undefined ? { sourceTitle } : {}) }
    : undefined;
  return (
    <RemoteChatPane
      {...props}
      chat={chat}
      {...(models.data ? { models: models.data } : {})}
      modelsLoading={models.isFetching && !models.data}
      {...(hostSkills ? { hostSkills } : {})}
      {...(lineage ? { lineage } : {})}
      beginLineageChange={fork.beginUpdate}
    />
  );
}

/** A feed row's lineage, or nothing when the row carries none or a malformed one. */
function feedRowLineage(row: Record<string, unknown> | undefined): ChatForkLineageV1 | undefined {
  if (!row?.forkedFrom) return undefined;
  try {
    return mapHostForkLineage(row.forkedFrom);
  } catch {
    return undefined;
  }
}

export function RemoteChatView({ hostId, chatId }: { hostId: string; chatId: string }) {
  // A chat on a paired host is not a local workspace chat: a keep-going round this window owns stops.
  useReportGoalView(null);
  const navigate = useNavigate();
  const manage = React.useCallback(() => {
    void navigate({ to: "/settings", search: { section: "peerHosts" } });
  }, [navigate]);
  const removed = React.useCallback(() => {
    void navigate({ to: "/" });
  }, [navigate]);
  const openChat = React.useCallback(
    (next: string) => {
      void navigate({ to: "/host/$hostId/chat/$chatId", params: { hostId, chatId: next } });
    },
    [navigate, hostId],
  );
  return (
    <RemoteChatRoute
      hostId={hostId}
      chatId={chatId}
      onManage={manage}
      onRemoved={removed}
      onOpenChat={openChat}
    />
  );
}

export interface RemoteChatRouteProps {
  hostId: string;
  chatId: string;
  /** Opens Settings → Connections. */
  onManage(): void;
  /** Leaves the route after the open chat was deleted. */
  onRemoved(): void;
  /** Opens another chat on this host: a new fork, or a fork's source. */
  onOpenChat?(chatId: string): void;
}

/** The remote chat route, fed by the host queries the sidebar keeps current. */
export function RemoteChatRoute({
  hostId,
  chatId,
  onManage,
  onRemoved,
  onOpenChat,
}: RemoteChatRouteProps) {
  const list = useQuery<PeerHostView[]>({ queryKey: hostQueryKeys.list(), queryFn: skipToken });
  const statuses = useQuery<PeerHostStatus[]>({
    queryKey: hostQueryKeys.statuses(),
    queryFn: skipToken,
  });
  const feed = useQuery<PeerHostFeedSnapshot | null>({
    queryKey: hostQueryKeys.feed(hostId),
    queryFn: skipToken,
  });
  const view = list.data?.find((entry) => entry.id === hostId && entry.enabled);
  const binding = useRemoteChatSession(view, chatId);
  const session = binding?.session ?? null;
  const snapshot = React.useSyncExternalStore(
    session?.subscribeCommitted ?? subscribeNothing,
    session?.getCommittedSnapshot ?? nothing,
    session?.getCommittedSnapshot ?? nothing,
  );

  const reconnect = React.useCallback(async (id: string) => {
    try {
      await peerHostsApi.reconnect(id);
    } catch (error) {
      toast.error(
        error instanceof Error ? error.message : "Aiden could not reconnect to that computer.",
      );
    }
  }, []);
  const loadOlder = React.useCallback(() => {
    void session?.loadOlder();
  }, [session]);

  // A direct open or refresh mounts before the sidebar has read the paired hosts.
  if (list.isPending) {
    return (
      <div
        role="status"
        className="aiden-dock-inset chat-content-column flex h-full min-h-0 flex-col justify-center gap-4 py-8"
        aria-label="Loading conversation"
      >
        <div className="ml-auto h-9 w-48 rounded-card bg-well motion-safe:animate-pulse" />
        <div className="h-16 w-72 max-w-full rounded-card bg-well motion-safe:animate-pulse" />
        <span className="sr-only">Loading…</span>
      </div>
    );
  }
  if (!list.data) {
    return (
      <div className="flex h-full min-h-0 items-center justify-center">
        <EmptyState
          title="Paired computers could not be read"
          description={list.error instanceof Error ? list.error.message : "Try again in a moment."}
        />
      </div>
    );
  }
  // Until the host reports a status it reads as connecting, not as missing.
  const listed = sidebarHosts(list.data, statuses.data ?? []).find((entry) => entry.id === hostId);
  if (!view || !listed) {
    return (
      <div className="flex h-full min-h-0 items-center justify-center">
        <EmptyState
          title="That computer isn't connected"
          description={`Pair it again or turn it back on in ${settingsPathLabel("peerHosts")} to open its chats.`}
        />
      </div>
    );
  }
  // The session's status is fenced by generation; the sidebar's stands in until it knows one.
  const host: SidebarHost =
    snapshot && snapshot.status.generation >= 0
      ? { id: listed.id, label: listed.label, ...availabilityOf(snapshot) }
      : listed;
  const summary = feed.data?.summaries.find((row) => row.id === chatId);
  const title =
    typeof summary?.title === "string" && summary.title.trim() ? summary.title : "Remote chat";
  const listedLineage = feedRowLineage(summary);
  const source = listedLineage
    ? feed.data?.summaries.find((row) => row.id === listedLineage.chatId)
    : undefined;
  const sourceTitle =
    source === undefined
      ? undefined
      : typeof source.title === "string" && source.title.trim()
        ? source.title
        : "Remote chat";
  const rowRevision = typeof summary?.revision === "string" ? summary.revision : undefined;
  const frame: RemoteChatFrameProps = {
    title,
    host,
    snapshot,
    liveRunSource: session,
    onLoadOlder: loadOlder,
    onReconnect: reconnect,
    onManage,
    onRemoved,
    // Bot chats are never listed, and the host refuses to fork them.
    forkable: summary !== undefined,
    hostRuns: feed.data?.runs.filter((entry) => entry.chatId === chatId) ?? NO_HOST_RUNS,
    ...(onOpenChat ? { onOpenChat } : {}),
  };

  return binding ? (
    <ControlledRemoteChatPane
      {...frame}
      adapter={binding.adapter}
      chatId={chatId}
      {...(listedLineage ? { listedLineage } : {})}
      {...(sourceTitle !== undefined ? { sourceTitle } : {})}
      {...(rowRevision ? { rowRevision } : {})}
    />
  ) : (
    <RemoteChatPane {...frame} chat={null} />
  );
}

function availabilityOf(
  snapshot: RemoteChatSnapshot,
): Pick<SidebarHost, "availability" | "blockedReason"> {
  const { availability, blockedReason } = snapshot.status;
  return blockedReason ? { availability, blockedReason } : { availability };
}
