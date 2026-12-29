import { Button, Input, Text } from "./ui-core";
import { AlertDialog } from "./ui-overlays";
import {
  GEMINI_RECORDED_RETRY_DESCRIPTION,
  GEMINI_RECORDED_RETRY_TITLE,
} from "../lib/gemini-recorded-retry";
import type { Chat, Workspace } from "../lib/types";

export interface CompletedForkTurnItem {
  id: string;
  turnNumber: number;
  label: string;
  createdAt: number;
  userMessageId?: string;
}

export function ForkTurnDialogBody({
  forkQuery,
  maxForkQueryCodeUnits,
  visibleForkTurns,
  completedForkTurnsCount,
  sessionCommandBusy,
  forkSummaryTurnIds,
  onForkQueryChange,
  onForkFromTurn,
  onForkWithSummary,
}: {
  forkQuery: string;
  maxForkQueryCodeUnits: number;
  visibleForkTurns: readonly CompletedForkTurnItem[];
  completedForkTurnsCount: number;
  sessionCommandBusy: boolean;
  forkSummaryTurnIds?: ReadonlySet<string> | null;
  onForkQueryChange: (nextQuery: string) => void;
  onForkFromTurn: (messageId: string, mode?: "after" | "before") => void;
  onForkWithSummary: (turnId: string) => void;
}) {
  return (
    <>
      <Input
        value={forkQuery}
        onChange={(event) => onForkQueryChange(event.target.value.slice(0, maxForkQueryCodeUnits))}
        maxLength={maxForkQueryCodeUnits}
        placeholder="Search completed turns"
        aria-label="Search completed turns"
        autoFocus
      />
      <Text variant="small" color="tertiary" className="mb-2 mt-2" role="status" aria-live="polite">
        {visibleForkTurns.length === completedForkTurnsCount
          ? `${completedForkTurnsCount} completed ${completedForkTurnsCount === 1 ? "turn" : "turns"}`
          : `${visibleForkTurns.length} shown · search by text or turn number`}
      </Text>
      <ul className="flex flex-col gap-1" aria-label="Completed turns">
        {visibleForkTurns.length > 0 ? (
          visibleForkTurns.map((turn) => (
            <li key={turn.id} className="flex items-center gap-1">
              <Button
                variant="transparent"
                className="h-auto min-h-11 min-w-0 flex-1 justify-start px-3 py-2 text-left"
                disabled={sessionCommandBusy}
                onClick={() => onForkFromTurn(turn.id)}
              >
                <span className="min-w-0">
                  <span className="block truncate text-small-strong">
                    Turn {turn.turnNumber}: {turn.label}
                  </span>
                  <span className="block text-small text-tertiary">
                    Completed {new Date(turn.createdAt).toLocaleString()}
                  </span>
                </span>
              </Button>
              {turn.userMessageId ? (
                <Button
                  variant="transparent"
                  size="small"
                  className="shrink-0"
                  disabled={sessionCommandBusy}
                  aria-label={`Edit turn ${turn.turnNumber} prompt in a fork`}
                  onClick={() => onForkFromTurn(turn.userMessageId!, "before")}
                >
                  Edit in fork
                </Button>
              ) : null}
              {forkSummaryTurnIds?.has(turn.id) ? (
                <Button
                  variant="transparent"
                  size="small"
                  className="shrink-0"
                  disabled={sessionCommandBusy}
                  aria-label={`Fork from turn ${turn.turnNumber} with a summary of what followed`}
                  onClick={() => onForkWithSummary(turn.id)}
                >
                  With summary…
                </Button>
              ) : null}
            </li>
          ))
        ) : (
          <li>
            <Text variant="small" color="secondary">
              {forkQuery.trim()
                ? "No completed turns match that search."
                : "This chat does not have a completed assistant turn yet."}
            </Text>
          </li>
        )}
      </ul>
    </>
  );
}

export function SessionDetailsDialogBody({
  sessionChat,
  workspace,
}: {
  sessionChat: Chat;
  workspace?: Workspace;
}) {
  return (
    <dl className="grid grid-cols-[minmax(0,1fr)_minmax(0,1.4fr)] gap-x-4 gap-y-2 text-small">
      <dt className="text-tertiary">Title</dt>
      <dd className="min-w-0 break-words text-primary">{sessionChat.title}</dd>
      <dt className="text-tertiary">Workspace</dt>
      <dd className="min-w-0 break-words text-primary">
        {workspace?.name ?? sessionChat.workspaceId ?? "Default"}
      </dd>
      <dt className="text-tertiary">Provider</dt>
      <dd className="min-w-0 break-words text-primary">{sessionChat.providerId ?? "Not stored"}</dd>
      <dt className="text-tertiary">Model</dt>
      <dd className="min-w-0 break-words text-primary">{sessionChat.model ?? "Not stored"}</dd>
      <dt className="text-tertiary">Messages</dt>
      <dd className="text-primary">{sessionChat.messages.length}</dd>
      <dt className="text-tertiary">Attachments</dt>
      <dd className="text-primary">
        {sessionChat.messages.reduce(
          (count, message) => count + (message.attachments?.length ?? 0),
          0,
        )}
      </dd>
      <dt className="text-tertiary">Created</dt>
      <dd className="text-primary">{new Date(sessionChat.createdAt).toLocaleString()}</dd>
      <dt className="text-tertiary">Last updated</dt>
      <dd className="text-primary">{new Date(sessionChat.updatedAt).toLocaleString()}</dd>
    </dl>
  );
}

export function RecordedRetryConsentDialog({
  open,
  confirmLabel,
  onResolve,
  returnFocus,
}: {
  open: boolean;
  confirmLabel: string;
  onResolve: (approved: boolean) => void;
  returnFocus: () => HTMLElement | null;
}) {
  return (
    <AlertDialog
      open={open}
      onOpenChange={(nextOpen) => {
        if (!nextOpen) onResolve(false);
      }}
      title={GEMINI_RECORDED_RETRY_TITLE}
      description={GEMINI_RECORDED_RETRY_DESCRIPTION}
      confirmLabel={confirmLabel}
      returnFocus={returnFocus}
      onConfirm={() => onResolve(true)}
    />
  );
}

export function RenameChatDialogBody({
  renameTitle,
  onRenameTitleChange,
  onSaveRename,
}: {
  renameTitle: string;
  onRenameTitleChange: (nextTitle: string) => void;
  onSaveRename: () => void;
}) {
  return (
    <Input
      value={renameTitle}
      onChange={(event) => onRenameTitleChange(event.target.value)}
      onKeyDown={(event) => {
        if (event.key === "Enter" && !event.nativeEvent.isComposing) {
          event.preventDefault();
          onSaveRename();
        }
      }}
      maxLength={120}
      autoFocus
      aria-label="Chat title"
    />
  );
}
