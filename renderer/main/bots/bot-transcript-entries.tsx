// A Bot chat's transcript rows (bubbles, recaps, chips and cards), shared by
// the Bot chat, a paired Mac's Bot chat and the bubble mini chat. Every action
// a row offers is an optional callback: a surface that can't do it leaves the
// callback out and the row hides that action (or the row itself).

import * as React from "react";
import {
  CircleAlert,
  CircleCheck,
  CircleSlash,
  Clock,
  FileText,
  LogIn,
  RotateCcw,
} from "lucide-react";
import { ConnectCard } from "../../components/bots/connect-card";
import { RoutinesSkippedCard } from "../../components/bots/routines-skipped-card";
import { RoutineProposalCard } from "../../components/bots/routine-proposal-card";
import { SkillProposalCard } from "../../components/bots/skill-proposal-card";
import { LearnedLine, LessonProposalCard } from "../../components/bots/lesson-cards";
import { SettingsChangeReceipt } from "../../components/bots/settings-change-cards";
import { BotNoticeCard } from "../../components/bots/bot-notice-card";
import { WakeUpChip } from "../../components/bots/wake-up-chip";
import { ReceiptLine } from "../../components/bots/receipt-line";
import { FoldedSuggestion } from "../../components/bots/suggestion-card";
import { MemoryCardIcon } from "../../components/memory-card-icon";
import { SafeMessageBubble } from "../../components/message-bubble";
import { MessageAttachments } from "../../components/message-attachments";
import { McpBotAppSlot } from "../../components/mcp-app-slot";
import { Button, Text } from "../../components/ui-core";
import { useAppearancePreference } from "../../lib/use-appearance-preference";
import { useBotLivePartial } from "../../lib/use-bot-live";
import type { BotSettingsChangeStatus } from "../../shared/bot-settings-changes";
import type { BotChatActivityLevel } from "../../shared/bots";
import {
  BOT_FAILED_TURN_TEXT,
  type BotQueuedMessage,
  type BotTranscriptEntry,
} from "../../shared/bot-live";
import type { BotHandoffOutcome } from "../../shared/bot-handoffs";
import type {
  BotRoutineProposalDecision,
  BotRoutineProposalDeclineReason,
  BotRoutineProposalRespondResult,
} from "../../shared/bot-routine-proposals";
import { BotActivityRecap } from "./bot-activity-recap";
import type { BotRecapStep } from "./bot-activity-steps";
import { BotMessageActions } from "./bot-message-actions";
import { botTranscriptRows, type BotTranscriptRow } from "./bot-transcript-rows";

const LazyAppProposalCard = React.lazy(() =>
  import("../../components/app-proposal-card").then((module) => ({
    default: module.AppProposalCard,
  })),
);

export const BOT_INTERRUPTED_TEXT = "I got interrupted while working on this.";

/** "I couldn't finish that reply." with Retry, which resends the message as a new submission. */
export function BotFailedTurnCard({
  name,
  retryable,
  busy,
  errorMessage,
  onRetry,
}: {
  name: string;
  retryable: boolean;
  busy: boolean;
  errorMessage?: string;
  onRetry(): void;
}) {
  return (
    <BotNoticeCard
      label={`${name} couldn’t finish a reply`}
      icon={<CircleAlert />}
      iconTone="red"
      title={BOT_FAILED_TURN_TEXT}
      actions={
        retryable ? (
          <Button variant="filled" size="small" disabled={busy} onClick={onRetry}>
            <RotateCcw /> Retry
          </Button>
        ) : undefined
      }
    >
      {errorMessage ? <p className="whitespace-pre-wrap">{errorMessage}</p> : null}
    </BotNoticeCard>
  );
}

/** A file the Bot wrote: a chip that opens the panel's Files tab at that file. */
function BotFileChip({
  path,
  operation,
  onOpen,
}: {
  path: string;
  operation: "written" | "edited";
  onOpen(): void;
}) {
  const name = path.split("/").pop() || path;
  return (
    <div>
      <Button
        variant="filled"
        size="medium"
        className="max-w-full gap-2"
        aria-label={`Open ${name}`}
        title={path}
        onClick={onOpen}
      >
        <FileText aria-hidden="true" />
        <span className="truncate">{name}</span>
        <span className="text-secondary">{operation === "edited" ? "Edited" : "Created"}</span>
      </Button>
    </div>
  );
}

/** "Memory updated · Open": a receipt line that opens the panel's Memory tab. */
function BotMemoryUpdatedCaption({ onOpen }: { onOpen(): void }) {
  return (
    <ReceiptLine
      icon={<MemoryCardIcon />}
      text="Memory updated"
      actions={[{ label: "Open", ariaLabel: "Memory updated. Open Memory", onClick: onOpen }]}
    />
  );
}

/** The person's answer to a hand-off card, on their side of the chat: what they did, then their note. */
function BotHandoffResultBubble({
  outcome,
  signedIn,
  text,
  note,
}: {
  outcome: BotHandoffOutcome;
  signedIn: boolean;
  text: string;
  note?: string;
}) {
  const Icon = outcome === "skipped" ? CircleSlash : signedIn ? LogIn : CircleCheck;
  return (
    <div className="flex justify-end" data-bot-handoff-result={outcome}>
      <div className="flex max-w-[80%] select-text items-start gap-2 rounded-2xl bg-control px-4 py-2.5">
        <Icon aria-hidden="true" className="mt-0.5 size-4 shrink-0 text-secondary" />
        <div className="min-w-0 [overflow-wrap:anywhere]">
          <p className="text-regular text-primary">{text}</p>
          {note ? (
            <p className="mt-0.5 whitespace-pre-wrap text-small text-secondary">{note}</p>
          ) : null}
        </div>
      </div>
    </div>
  );
}

const QUEUED_PREVIEW_CHARS = 40;

/** A follow-up waiting for the running turn: a faded bubble surface, "Queued", and Remove when it can be withdrawn. */
export function BotQueuedBubble({
  text,
  removing,
  onRemove,
}: {
  text: string;
  removing: boolean;
  onRemove?(button: HTMLButtonElement): void;
}) {
  const oneLine = text.replace(/\s+/gu, " ").trim();
  const preview =
    oneLine.length > QUEUED_PREVIEW_CHARS
      ? `${oneLine.slice(0, QUEUED_PREVIEW_CHARS).trimEnd()}…`
      : oneLine;
  return (
    <div className="flex flex-col items-end gap-1" data-bot-queued>
      <div className="max-w-full [&_.bg-control]:bg-[color-mix(in_srgb,var(--color-control)_55%,transparent)]">
        <SafeMessageBubble role="user" content={text} showCopy={false} />
      </div>
      <div className="flex items-center gap-2 text-small text-tertiary">
        <span>Queued</span>
        {onRemove ? (
          <Button
            variant="transparent"
            size="small"
            disabled={removing}
            aria-label={`Remove queued message: ${preview}`}
            data-bot-queued-remove
            onClick={(event) => onRemove(event.currentTarget)}
          >
            Remove
          </Button>
        ) : null}
      </div>
    </div>
  );
}

/**
 * Chat transcript rows: bubbles, recaps, chips, cards. A paired host's Bot
 * chat leaves out the actions its host does not offer remotely.
 */
const BOT_SETTLED_RECENT_WINDOW = 32;

function recapStepsEqual(a: readonly BotRecapStep[], b: readonly BotRecapStep[]): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let index = 0; index < a.length; index += 1) {
    const left = a[index]!;
    const right = b[index]!;
    if (
      left.id !== right.id ||
      left.kind !== right.kind ||
      left.label !== right.label ||
      left.detail !== right.detail ||
      left.app !== right.app ||
      left.status !== right.status ||
      left.count !== right.count
    ) {
      return false;
    }
  }
  return true;
}

function areBotTranscriptRowsEqual(a: BotTranscriptRow, b: BotTranscriptRow): boolean {
  if (a === b) return true;
  if (a.kind !== b.kind || a.id !== b.id) return false;
  switch (a.kind) {
    case "user":
      return b.kind === "user" && a.text === b.text;
    case "handoff_result":
      return (
        b.kind === "handoff_result" &&
        a.outcome === b.outcome &&
        a.signedIn === b.signedIn &&
        a.text === b.text &&
        a.note === b.note
      );
    case "bot_message":
      return (
        b.kind === "bot_message" &&
        a.label === b.label &&
        a.botName === b.botName &&
        a.text === b.text
      );
    case "bot_message_status":
      return b.kind === "bot_message_status" && a.label === b.label && a.text === b.text;
    case "routine":
      return b.kind === "routine" && a.label === b.label && a.text === b.text;
    case "peer":
      return (
        b.kind === "peer" &&
        a.exchangeId === b.exchangeId &&
        a.direction === b.direction &&
        a.peerName === b.peerName &&
        a.messageKind === b.messageKind
      );
    case "assistant":
      return b.kind === "assistant" && a.text === b.text && a.streaming === b.streaming;
    case "recap":
      return (
        b.kind === "recap" &&
        a.durationMs === b.durationMs &&
        a.live === b.live &&
        recapStepsEqual(a.steps, b.steps)
      );
    case "mcp_apps":
      return (
        b.kind === "mcp_apps" &&
        a.calls.length === b.calls.length &&
        a.calls.every(
          (call, index) =>
            call.id === b.calls[index]!.id &&
            call.since === b.calls[index]!.since &&
            call.until === b.calls[index]!.until,
        )
      );
    case "queued":
      return b.kind === "queued" && a.submissionId === b.submissionId && a.text === b.text;
    case "stopped":
    case "memory_update":
      return true;
    case "file":
      return b.kind === "file" && a.path === b.path && a.operation === b.operation;
    case "image":
      return (
        b.kind === "image" &&
        a.name === b.name &&
        a.mimeType === b.mimeType &&
        a.size === b.size &&
        a.data === b.data
      );
    case "notice":
      return b.kind === "notice" && a.notice === b.notice;
    case "connect":
      return (
        b.kind === "connect" &&
        a.card.pluginId === b.card.pluginId &&
        a.card.status === b.card.status &&
        a.card.reason === b.card.reason
      );
    case "failed":
      return (
        b.kind === "failed" && a.retryText === b.retryText && a.errorMessage === b.errorMessage
      );
    case "routine_proposal":
      return (
        b.kind === "routine_proposal" &&
        a.proposal === b.proposal &&
        a.status === b.status &&
        a.routineId === b.routineId &&
        a.supersededBy === b.supersededBy
      );
    case "settings_change":
      return b.kind === "settings_change" && a.change === b.change && a.status === b.status;
    case "skill_proposal":
      return b.kind === "skill_proposal" && a.proposal === b.proposal && a.status === b.status;
    case "lesson_proposal":
    case "lesson_learned":
      return (
        (b.kind === "lesson_proposal" || b.kind === "lesson_learned") &&
        a.lesson === b.lesson &&
        a.status === b.status
      );
    case "memory_tidy":
      return b.kind === "memory_tidy" && a.changeId === b.changeId;
    case "wake_up":
      return b.kind === "wake_up" && a.wakeUpId === b.wakeUpId && a.fireAt === b.fireAt;
    case "routines_skipped":
      return b.kind === "routines_skipped" && a.since === b.since && a.routines === b.routines;
    case "routine_report":
      return (
        b.kind === "routine_report" &&
        a.routineId === b.routineId &&
        a.routineName === b.routineName &&
        a.runId === b.runId &&
        a.text === b.text &&
        a.truncated === b.truncated &&
        a.at === b.at &&
        a.unverifiedTools === b.unverifiedTools
      );
    case "app_proposal":
      return (
        b.kind === "app_proposal" &&
        a.chatId === b.chatId &&
        a.proposal.id === b.proposal.id &&
        a.proposal.kind === b.proposal.kind &&
        a.proposal.title === b.proposal.title &&
        a.proposal.summary === b.proposal.summary
      );
  }
}

interface BotTranscriptRowItemProps {
  row: BotTranscriptRow;
  name: string;
  level: BotChatActivityLevel;
  workDetails: ReturnType<typeof useAppearancePreference<"workDetails">>;
  retainDetails: boolean;
  removingRow: boolean;
  rowRetrying: boolean;
  folded: boolean;
  proposalDeclineReasons: boolean;
  rowConnecting: boolean;
  connectLabel: string | undefined;
  wakeUpIsPending: boolean | undefined;
  settledContained: boolean;
  allowAppProposals: boolean;
  onShowFolded: (id: string) => void;
  onRemoveQueued: ((submissionId: string, button: HTMLButtonElement) => void) | undefined;
  onConnect: (pluginId: string) => void;
  onDismissConnection: ((pluginId: string) => void) | undefined;
  onAddConnection: ((pluginId: string) => void) | undefined;
  onOpenFile: ((path: string) => void) | undefined;
  onReply: (text: string) => void;
  onRetry: (failedId: string, text: string) => void;
  onOpenMemory: (() => void) | undefined;
  onViewExchange: ((exchangeId: string) => void) | undefined;
  onRunRoutine: ((routineId: string) => Promise<void>) | undefined;
  onOpenRoutine: ((routineId: string) => void) | undefined;
  onRespondToProposal:
    | ((
        proposalId: string,
        decision: BotRoutineProposalDecision,
        reason?: BotRoutineProposalDeclineReason,
      ) => Promise<BotRoutineProposalRespondResult | null>)
    | undefined;
  onNewRoutineLink: ((routineId: string) => Promise<string | null>) | undefined;
  onRespondToSkill:
    | ((proposalId: string, decision: "add" | "dismiss") => Promise<"added" | "dismissed" | null>)
    | undefined;
  onRespondToLesson:
    | ((lessonId: string, decision: "keep" | "dismiss") => Promise<"active" | "dismissed" | null>)
    | undefined;
  onUndoLearning:
    | ((
        target: { kind: "lesson"; lessonId: string } | { kind: "change"; changeId: string },
      ) => Promise<void>)
    | undefined;
  onUndoSettings: ((changeId: string) => Promise<BotSettingsChangeStatus>) | undefined;
  onCancelWakeUp: ((wakeUpId: string) => Promise<void>) | undefined;
}

function areBotTranscriptRowPropsEqual(
  prev: BotTranscriptRowItemProps,
  next: BotTranscriptRowItemProps,
): boolean {
  return (
    areBotTranscriptRowsEqual(prev.row, next.row) &&
    prev.name === next.name &&
    prev.level === next.level &&
    prev.workDetails === next.workDetails &&
    prev.retainDetails === next.retainDetails &&
    prev.removingRow === next.removingRow &&
    prev.rowRetrying === next.rowRetrying &&
    prev.folded === next.folded &&
    prev.proposalDeclineReasons === next.proposalDeclineReasons &&
    prev.rowConnecting === next.rowConnecting &&
    prev.connectLabel === next.connectLabel &&
    prev.wakeUpIsPending === next.wakeUpIsPending &&
    prev.settledContained === next.settledContained &&
    prev.allowAppProposals === next.allowAppProposals &&
    prev.onShowFolded === next.onShowFolded &&
    prev.onRemoveQueued === next.onRemoveQueued &&
    prev.onConnect === next.onConnect &&
    prev.onDismissConnection === next.onDismissConnection &&
    prev.onAddConnection === next.onAddConnection &&
    prev.onOpenFile === next.onOpenFile &&
    prev.onReply === next.onReply &&
    prev.onRetry === next.onRetry &&
    prev.onOpenMemory === next.onOpenMemory &&
    prev.onViewExchange === next.onViewExchange &&
    prev.onRunRoutine === next.onRunRoutine &&
    prev.onOpenRoutine === next.onOpenRoutine &&
    prev.onRespondToProposal === next.onRespondToProposal &&
    prev.onNewRoutineLink === next.onNewRoutineLink &&
    prev.onRespondToSkill === next.onRespondToSkill &&
    prev.onRespondToLesson === next.onRespondToLesson &&
    prev.onUndoLearning === next.onUndoLearning &&
    prev.onUndoSettings === next.onUndoSettings &&
    prev.onCancelWakeUp === next.onCancelWakeUp
  );
}

const BotTranscriptRowItem = React.memo(function BotTranscriptRowItem({
  row,
  name,
  level,
  workDetails,
  retainDetails,
  removingRow,
  rowRetrying,
  folded,
  proposalDeclineReasons,
  rowConnecting,
  connectLabel,
  wakeUpIsPending,
  settledContained,
  allowAppProposals,
  onShowFolded,
  onRemoveQueued,
  onConnect,
  onDismissConnection,
  onAddConnection,
  onOpenFile,
  onReply,
  onRetry,
  onOpenMemory,
  onViewExchange,
  onRunRoutine,
  onOpenRoutine,
  onRespondToProposal,
  onNewRoutineLink,
  onRespondToSkill,
  onRespondToLesson,
  onUndoLearning,
  onUndoSettings,
  onCancelWakeUp,
}: BotTranscriptRowItemProps) {
  let content: React.ReactNode = null;
  switch (row.kind) {
    case "user":
      content = (
        <BotMessageActions text={row.text} from="You" align="end" onReply={onReply}>
          <SafeMessageBubble role="user" content={row.text} showCopy={false} />
        </BotMessageActions>
      );
      break;
    case "handoff_result":
      content = (
        <BotMessageActions
          text={row.note ? `${row.text}\n${row.note}` : row.text}
          from="You"
          align="end"
          onReply={onReply}
        >
          <BotHandoffResultBubble
            outcome={row.outcome}
            signedIn={row.signedIn}
            text={row.text}
            {...(row.note ? { note: row.note } : {})}
          />
        </BotMessageActions>
      );
      break;
    case "bot_message":
      content = (
        <div className="flex flex-col items-end gap-1">
          <Text as="p" variant="small" color="secondary">
            {row.label}
          </Text>
          <div className="w-full min-w-0">
            <BotMessageActions text={row.text} from={row.botName} align="end" onReply={onReply}>
              <SafeMessageBubble role="user" content={row.text} showCopy={false} />
            </BotMessageActions>
          </div>
        </div>
      );
      break;
    case "bot_message_status":
      content = (
        <div>
          <Text as="p" variant="small" color="secondary" role="note">
            {row.label}
          </Text>
          {row.text ? (
            <SafeMessageBubble role="assistant" content={row.text} showCopy={false} />
          ) : null}
        </div>
      );
      break;
    case "routine":
      content = (
        <>
          <Text as="p" variant="small" color="secondary" data-bot-routine-label>
            {row.label}
          </Text>
          <BotMessageActions text={row.text} from="You" align="end" onReply={onReply}>
            <SafeMessageBubble role="user" content={row.text} showCopy={false} />
          </BotMessageActions>
        </>
      );
      break;
    case "peer":
      content = (
        <div className="flex flex-wrap items-center gap-2 py-1" role="note">
          <Text variant="small" color="secondary">
            {row.messageKind === "result"
              ? "Exchange update"
              : row.messageKind === "fyi"
                ? "FYI"
                : row.messageKind[0]!.toUpperCase() + row.messageKind.slice(1)}{" "}
            {row.direction === "sent" ? "to" : "from"} {row.peerName}
          </Text>
          {onViewExchange && (
            <Button
              size="small"
              variant="transparent"
              onClick={() => onViewExchange(row.exchangeId)}
            >
              View exchange
            </Button>
          )}
        </div>
      );
      break;
    case "assistant":
      content = (
        <BotMessageActions text={row.text} from={name} align="start" onReply={onReply}>
          <SafeMessageBubble
            imageScope={row.id}
            role="assistant"
            content={row.text}
            showCopy={false}
            streaming={row.streaming}
          />
        </BotMessageActions>
      );
      break;
    case "recap":
      content = (
        <BotActivityRecap
          steps={row.steps}
          durationMs={row.durationMs}
          live={row.live}
          level={level}
          mode={workDetails}
          retainDetails={retainDetails}
        />
      );
      break;
    case "mcp_apps":
      content = <McpBotAppSlot calls={row.calls} />;
      break;
    case "queued":
      content = (
        <BotQueuedBubble
          text={row.text}
          removing={removingRow}
          {...(onRemoveQueued
            ? {
                onRemove: (button: HTMLButtonElement) => onRemoveQueued(row.submissionId, button),
              }
            : {})}
        />
      );
      break;
    case "stopped":
      content = (
        <Text as="p" variant="small" color="tertiary" role="note" className="py-1 text-center">
          You stopped this reply.
        </Text>
      );
      break;
    case "file":
      content = onOpenFile ? (
        <BotFileChip
          path={row.path}
          operation={row.operation}
          onOpen={() => onOpenFile(row.path)}
        />
      ) : null;
      break;
    case "image":
      content = (
        <MessageAttachments
          role="assistant"
          attachments={[
            {
              id: row.id,
              name: row.name,
              mimeType: row.mimeType,
              kind: "image",
              size: row.size,
              data: row.data,
            },
          ]}
        />
      );
      break;
    case "notice":
      content = (
        <Text as="p" variant="small" color="tertiary" role="note" className="py-1 text-center">
          {row.notice === "session_reset" ? "This conversation was reset." : BOT_INTERRUPTED_TEXT}
        </Text>
      );
      break;
    case "connect":
      content = (
        <ConnectCard
          card={row.card}
          onConnect={onConnect}
          {...(onDismissConnection ? { onDismiss: onDismissConnection } : {})}
          {...(onAddConnection ? { onAddToBot: onAddConnection } : {})}
          {...(connectLabel ? { connectLabel } : {})}
          busy={rowConnecting}
        />
      );
      break;
    case "failed":
      content = (
        <BotFailedTurnCard
          name={name}
          retryable={row.retryText !== null}
          busy={rowRetrying}
          {...(row.errorMessage ? { errorMessage: row.errorMessage } : {})}
          onRetry={() => row.retryText !== null && onRetry(row.id, row.retryText)}
        />
      );
      break;
    case "memory_update":
      content = onOpenMemory ? <BotMemoryUpdatedCaption onOpen={onOpenMemory} /> : null;
      break;
    case "routines_skipped":
      content = onRunRoutine ? (
        <RoutinesSkippedCard routines={row.routines} onRunNow={onRunRoutine} />
      ) : null;
      break;
    case "routine_report":
      content = (
        <BotNoticeCard
          label={`Routine report: ${row.routineName}`}
          icon={row.unverifiedTools?.length ? <CircleAlert /> : <Clock />}
          iconTone={row.unverifiedTools?.length ? "warning" : undefined}
          title={row.routineName}
          actions={
            onOpenRoutine ? (
              <Button
                variant="transparent"
                size="small"
                onClick={() => onOpenRoutine(row.routineId)}
              >
                Routines
              </Button>
            ) : undefined
          }
        >
          <p className="whitespace-pre-wrap">{row.text}</p>
          {row.unverifiedTools?.length ? (
            <p className="mt-1 text-status-warning">
              Unverified claim: {row.unverifiedTools.join(", ")} failed during this run.
            </p>
          ) : null}
        </BotNoticeCard>
      );
      break;
    case "routine_proposal":
      content = folded ? (
        <FoldedSuggestion
          label={`Routine suggestion: ${row.proposal.name}`}
          onShow={() => onShowFolded(row.id)}
        />
      ) : onRespondToProposal ? (
        <RoutineProposalCard
          proposal={row.proposal}
          status={row.status}
          {...(row.routineId ? { routineId: row.routineId } : {})}
          {...(row.supersededBy ? { supersededBy: row.supersededBy } : {})}
          onRespond={(decision, reason) =>
            onRespondToProposal(row.proposal.proposalId, decision, reason)
          }
          {...(onNewRoutineLink ? { onNewLink: onNewRoutineLink } : {})}
          declineReasons={proposalDeclineReasons}
        />
      ) : null;
      break;
    case "lesson_proposal":
      content = folded ? (
        <FoldedSuggestion
          label={`Lesson: ${row.lesson.lesson}`}
          onShow={() => onShowFolded(row.id)}
        />
      ) : onRespondToLesson ? (
        <LessonProposalCard
          lesson={row.lesson}
          status={row.status}
          onRespond={(decision) => onRespondToLesson(row.lesson.lessonId, decision)}
        />
      ) : null;
      break;
    case "lesson_learned":
      content = onUndoLearning ? (
        <LearnedLine
          text={`Learned: ${row.lesson.lesson}`}
          undone={row.status === "retired"}
          onUndo={() => onUndoLearning({ kind: "lesson", lessonId: row.lesson.lessonId })}
        />
      ) : null;
      break;
    case "memory_tidy":
      content =
        onUndoLearning && row.changeId ? (
          <LearnedLine
            text="Tidied memory"
            undone={false}
            onUndo={() => onUndoLearning({ kind: "change", changeId: row.changeId! })}
          />
        ) : null;
      break;
    case "wake_up":
      content = (
        <WakeUpChip
          fireAt={row.fireAt}
          pending={wakeUpIsPending}
          {...(onCancelWakeUp ? { onCancel: () => onCancelWakeUp(row.wakeUpId) } : {})}
        />
      );
      break;
    case "skill_proposal":
      content = folded ? (
        <FoldedSuggestion
          label={`Skill: ${row.proposal.name}`}
          onShow={() => onShowFolded(row.id)}
        />
      ) : onRespondToSkill ? (
        <SkillProposalCard
          proposal={row.proposal}
          status={row.status}
          onRespond={(decision) => onRespondToSkill(row.proposal.proposalId, decision)}
        />
      ) : null;
      break;
    case "settings_change":
      content = (
        <SettingsChangeReceipt
          change={row.change}
          status={
            row.change.mode === "applied"
              ? row.status
              : row.status === "pending"
                ? "applied"
                : row.status
          }
          onUndo={onUndoSettings ? () => onUndoSettings(row.change.changeId) : undefined}
        />
      );
      break;
    case "app_proposal":
      content = allowAppProposals ? (
        <React.Suspense fallback={null}>
          <LazyAppProposalCard proposalRef={row.proposal} chatId={row.chatId} />
        </React.Suspense>
      ) : (
        <ReceiptLine text={row.proposal.fallback} />
      );
      break;
  }
  if (!content) return null;
  if (settledContained) {
    return (
      <div className="transcript-settled-contained flex min-w-0 flex-col gap-3">{content}</div>
    );
  }
  return content;
}, areBotTranscriptRowPropsEqual);

export interface BotLivePartialSource {
  subscribe(listener: () => void): () => void;
  getSnapshot(): string | null;
}

/** Isolated leaf subscriber so live partial delta frames skip settled transcript rows. */
const BotLivePartialRow = React.memo(function BotLivePartialRow({
  botId,
  name,
  running,
  onReply,
}: {
  botId: string;
  name: string;
  running: boolean;
  onReply: (text: string) => void;
}) {
  const partial = useBotLivePartial(botId);
  if (partial === null || !partial.trim()) return null;
  return (
    <BotMessageActions text={partial} from={name} align="start" onReply={onReply}>
      <SafeMessageBubble
        imageScope="partial"
        role="assistant"
        content={partial}
        showCopy={false}
        streaming={running}
      />
    </BotMessageActions>
  );
});

/** Isolated leaf subscriber for remote Bot partial text streams. */
const RemoteBotLivePartialRow = React.memo(function RemoteBotLivePartialRow({
  source,
  name,
  running,
  onReply,
}: {
  source: BotLivePartialSource;
  name: string;
  running: boolean;
  onReply: (text: string) => void;
}) {
  const partial = React.useSyncExternalStore(
    source.subscribe,
    source.getSnapshot,
    source.getSnapshot,
  );
  if (partial === null || !partial.trim()) return null;
  return (
    <BotMessageActions text={partial} from={name} align="start" onReply={onReply}>
      <SafeMessageBubble
        imageScope="partial"
        role="assistant"
        content={partial}
        showCopy={false}
        streaming={running}
      />
    </BotMessageActions>
  );
});

export const TranscriptEntries = React.memo(function TranscriptEntries({
  name,
  entries,
  partial,
  liveBotId,
  livePartialSource,
  running,
  level,
  queued,
  removing,
  retrying,
  onRemoveQueued,
  onConnect,
  onDismissConnection,
  onAddConnection,
  onOpenFile,
  onReply,
  onRetry,
  onOpenMemory,
  onViewExchange,
  onRunRoutine,
  onOpenRoutine,
  onRespondToProposal,
  onNewRoutineLink,
  proposalDeclineReasons = true,
  onRespondToSkill,
  onRespondToLesson,
  onUndoLearning,
  onUndoSettings,
  wakeUpPending,
  onCancelWakeUp,
  connectLabel,
  connecting,
  allowAppProposals = false,
}: {
  name: string;
  entries: readonly BotTranscriptEntry[];
  partial: string | null;
  /** Live Bot id whose partial bubble streams via `useBotLivePartial` when `partial` is omitted (`null`). */
  liveBotId?: string;
  /** External partial-text source (e.g. remote Bot session) streamed in an isolated leaf row when `partial` is `null`. */
  livePartialSource?: BotLivePartialSource | null;
  running: boolean;
  level: BotChatActivityLevel;
  queued: readonly BotQueuedMessage[];
  removing: ReadonlySet<string>;
  retrying: boolean;
  onRemoveQueued?(submissionId: string, button: HTMLButtonElement): void;
  onConnect(pluginId: string): void;
  onDismissConnection?(pluginId: string): void;
  /** Connect on an app connected in Aiden but left out of the Bot's access. */
  onAddConnection?(pluginId: string): void;
  onOpenFile?(path: string): void;
  onReply(text: string): void;
  onRetry(failedId: string, text: string): void;
  onOpenMemory?(): void;
  onViewExchange?(exchangeId: string): void;
  /** Run now on a routine skipped while paused; rejects when it didn't start. Absent where routines can't run. */
  onRunRoutine?(routineId: string): Promise<void>;
  /** Open the Routines view from a routine report card. */
  onOpenRoutine?(routineId: string): void;
  onRespondToProposal?(
    proposalId: string,
    decision: BotRoutineProposalDecision,
    reason?: BotRoutineProposalDeclineReason,
  ): Promise<BotRoutineProposalRespondResult | null>;
  /** A new link for a link routine a card added; the old one stops working. */
  onNewRoutineLink?(routineId: string): Promise<string | null>;
  /** Whether a routine suggestion's Not now offers "Why not?"; off where the reason can't be recorded. */
  proposalDeclineReasons?: boolean;
  /** One action on a "Needs you" issue card. */
  /** Undo on a "Settings updated" receipt; resolves to its settled status. */
  onUndoSettings?(changeId: string): Promise<BotSettingsChangeStatus>;
  /** Keep or decline a lesson from a routine's runs. */
  onRespondToLesson?(
    lessonId: string,
    decision: "keep" | "dismiss",
  ): Promise<"active" | "dismissed" | null>;
  /** Undo a correction lesson or the newest memory tidy. */
  onUndoLearning?(
    target: { kind: "lesson"; lessonId: string } | { kind: "change"; changeId: string },
  ): Promise<void>;
  /** Add or decline a proposed (or found) skill. */
  onRespondToSkill?(
    proposalId: string,
    decision: "add" | "dismiss",
  ): Promise<"added" | "dismissed" | null>;
  /** Whether a wake-up the Bot set still waits; `undefined` while that is unknown. */
  wakeUpPending?(wakeUpId: string): boolean | undefined;
  /** Cancel on a wake-up chip; rejects (after saying why) when it couldn't. */
  onCancelWakeUp?(wakeUpId: string): Promise<void>;
  /** Connect cards' button text, e.g. where the connection is finished. */
  connectLabel?: string;
  /** A connection request is being sent. */
  connecting?: boolean;
  /** Main-window Bot chat enables interactive App Proposal cards; mini-chat and paired views show fallback text. */
  allowAppProposals?: boolean;
}) {
  const rows = React.useMemo(
    () => botTranscriptRows(entries, partial, { running, level, queued }),
    [entries, level, partial, queued, running],
  );
  // One suggestion in full per chat (§4.7): the newest one waiting, or the one
  // the person chose to see; earlier ones fold to a line with Show.
  const [chosenSuggestion, setChosenSuggestion] = React.useState<string | null>(null);
  const waitingSuggestions = React.useMemo(
    () =>
      rows
        .filter(
          (row) =>
            (row.kind === "routine_proposal" &&
              row.status === "pending" &&
              !row.supersededBy &&
              onRespondToProposal !== undefined) ||
            (row.kind === "skill_proposal" &&
              row.status === "pending" &&
              onRespondToSkill !== undefined) ||
            (row.kind === "lesson_proposal" &&
              row.status === "pending" &&
              onRespondToLesson !== undefined),
        )
        .map((row) => row.id),
    [rows, onRespondToProposal, onRespondToSkill, onRespondToLesson],
  );
  const waitingSuggestionSet = React.useMemo(
    () => new Set(waitingSuggestions),
    [waitingSuggestions],
  );
  const shownSuggestion =
    chosenSuggestion !== null && waitingSuggestionSet.has(chosenSuggestion)
      ? chosenSuggestion
      : waitingSuggestions[waitingSuggestions.length - 1];
  const workDetails = useAppearancePreference("workDetails");
  const collapseTiming = useAppearancePreference("workDetailsCollapseTiming");
  const retainedRecaps = React.useMemo(() => {
    let latestUserIndex = 0;
    entries.forEach((entry, index) => {
      if (entry.type === "user" || entry.type === "bot_message") latestUserIndex = index;
    });
    return new Set(entries.slice(latestUserIndex).map((entry) => `${entry.id}:recap`));
  }, [entries]);

  const showLivePartial =
    (liveBotId !== undefined || Boolean(livePartialSource)) && partial === null;
  const splitIndex = React.useMemo(() => {
    if (!showLivePartial) return rows.length;
    const queuedIndex = rows.findIndex((row) => row.id.startsWith("queued:"));
    return queuedIndex >= 0 ? queuedIndex : rows.length;
  }, [rows, showLivePartial]);

  const renderRow = (row: BotTranscriptRow, index: number) => {
    const settledContained =
      index < rows.length - BOT_SETTLED_RECENT_WINDOW &&
      row.kind !== "image" &&
      row.kind !== "queued" &&
      row.id !== "partial" &&
      !(row.kind === "recap" && row.live);
    return (
      <BotTranscriptRowItem
        key={row.id}
        row={row}
        name={name}
        level={level}
        workDetails={workDetails}
        retainDetails={collapseTiming === "next-input" && retainedRecaps.has(row.id)}
        removingRow={row.kind === "queued" && removing.has(row.submissionId)}
        rowRetrying={row.kind === "failed" && row.retryText !== null ? retrying : false}
        folded={waitingSuggestionSet.has(row.id) && row.id !== shownSuggestion}
        proposalDeclineReasons={proposalDeclineReasons}
        rowConnecting={row.kind === "connect" ? (connecting ?? false) : false}
        connectLabel={connectLabel}
        wakeUpIsPending={row.kind === "wake_up" ? wakeUpPending?.(row.wakeUpId) : undefined}
        settledContained={settledContained}
        allowAppProposals={allowAppProposals}
        onShowFolded={setChosenSuggestion}
        onRemoveQueued={onRemoveQueued}
        onConnect={onConnect}
        onDismissConnection={onDismissConnection}
        onAddConnection={onAddConnection}
        onOpenFile={onOpenFile}
        onReply={onReply}
        onRetry={onRetry}
        onOpenMemory={onOpenMemory}
        onViewExchange={onViewExchange}
        onRunRoutine={onRunRoutine}
        onOpenRoutine={onOpenRoutine}
        onRespondToProposal={onRespondToProposal}
        onNewRoutineLink={onNewRoutineLink}
        onRespondToSkill={onRespondToSkill}
        onRespondToLesson={onRespondToLesson}
        onUndoLearning={onUndoLearning}
        onUndoSettings={onUndoSettings}
        onCancelWakeUp={onCancelWakeUp}
      />
    );
  };

  return (
    <>
      {rows.slice(0, splitIndex).map((row, index) => renderRow(row, index))}
      {showLivePartial && liveBotId !== undefined ? (
        <BotLivePartialRow
          key="bot-live-partial"
          botId={liveBotId}
          name={name}
          running={running}
          onReply={onReply}
        />
      ) : showLivePartial && livePartialSource ? (
        <RemoteBotLivePartialRow
          key="remote-bot-live-partial"
          source={livePartialSource}
          name={name}
          running={running}
          onReply={onReply}
        />
      ) : null}
      {splitIndex < rows.length
        ? rows.slice(splitIndex).map((row, offset) => renderRow(row, splitIndex + offset))
        : null}
    </>
  );
});
