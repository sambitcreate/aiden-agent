// Dialog for moving a chat in place. A No workspace or temporary chat
// attaches to a project workspace, with a scratch-file carry-over step when
// files exist. A project chat moves to another workspace or to No workspace;
// its files stay where they are.

import * as React from "react";
import { Folder, FolderOpen, FolderPlus, MessageCircle } from "lucide-react";
import { chatsApi, workspacesApi } from "../lib/ipc";
import type { Chat, Workspace } from "../lib/types";
import type {
  AttachFileAction,
  AttachToWorkspaceResult,
  InspectAttachFilesResult,
} from "../shared/chat-attach-workspace";
import { ASSISTANT_WORKSPACE_ID } from "../shared/assistant";
import { NO_WORKSPACE_LABEL } from "../lib/no-workspace";
import { hasRefusedDesignCanvas } from "../design/design-refused-store";
import { Button, Dialog, Input, toast } from "./ui";

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function attachableProjectWorkspaces(workspaces: readonly Workspace[]): Workspace[] {
  return workspaces
    .filter(
      (workspace) =>
        workspace.id !== ASSISTANT_WORKSPACE_ID &&
        workspace.noWorkspace !== true &&
        Boolean(workspace.folderPath),
    )
    .sort((a, b) => b.updatedAt - a.updatedAt);
}

export interface AttachWorkspaceDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  chatId: string;
  workspaces: readonly Workspace[];
  /**
   * The chat's workspace now. A project workspace makes this a move: it is
   * left off the list, No workspace is offered, and files stay where they
   * are. Absent or a No workspace record: attach, with the scratch-file step.
   */
  sourceWorkspace?: Workspace;
  /** Called right before IPC runs; throw to block (e.g. dirty editor / active run). */
  beforeAttach?: () => void;
  /** Called after a new workspace folder is added via the native picker. */
  onWorkspaceCreated?: (workspace: Workspace) => void;
  /** Called after the chat moved in main; the target is null for No workspace. */
  onAttached: (
    result: AttachToWorkspaceResult<Chat>,
    targetWorkspace: Workspace | null,
  ) => void | Promise<void>;
}

export function AttachWorkspaceDialog({
  open,
  onOpenChange,
  chatId,
  workspaces,
  sourceWorkspace,
  beforeAttach,
  onWorkspaceCreated,
  onAttached,
}: AttachWorkspaceDialogProps) {
  const moving = sourceWorkspace !== undefined && sourceWorkspace.noWorkspace !== true;
  const sourceWorkspaceId = sourceWorkspace?.id;
  const [query, setQuery] = React.useState("");
  const [busy, setBusy] = React.useState(false);
  const [errorText, setErrorText] = React.useState<string | null>(null);
  const [preflight, setPreflight] = React.useState<{
    target: Workspace;
    files: InspectAttachFilesResult;
  } | null>(null);
  const trashButtonRef = React.useRef<HTMLButtonElement | null>(null);

  React.useEffect(() => {
    setQuery("");
    setBusy(false);
    setErrorText(null);
    setPreflight(null);
  }, [open, chatId]);

  React.useEffect(() => {
    if (preflight) {
      trashButtonRef.current?.focus();
    }
  }, [preflight]);

  const trimmedQuery = query.trim().toLowerCase();
  const candidates = React.useMemo(() => {
    const list = attachableProjectWorkspaces(workspaces).filter(
      (workspace) => workspace.id !== sourceWorkspaceId,
    );
    if (!trimmedQuery) return list;
    return list.filter(
      (workspace) =>
        workspace.name.toLowerCase().includes(trimmedQuery) ||
        (workspace.folderPath?.toLowerCase().includes(trimmedQuery) ?? false),
    );
  }, [sourceWorkspaceId, trimmedQuery, workspaces]);
  const offerNoWorkspace =
    moving && (!trimmedQuery || NO_WORKSPACE_LABEL.toLowerCase().includes(trimmedQuery));

  const commitAttach = React.useCallback(
    async (target: Workspace | null, fileAction?: AttachFileAction) => {
      setBusy(true);
      setErrorText(null);
      try {
        beforeAttach?.();
        if (hasRefusedDesignCanvas(sourceWorkspaceId)) {
          throw new Error(
            "Resolve or discard the unsaved Design canvas error before moving this chat.",
          );
        }
        const result = await chatsApi.attachToWorkspace(
          target
            ? { chatId, targetWorkspaceId: target.id, ...(fileAction ? { fileAction } : {}) }
            : { chatId, toNoWorkspace: true },
        );
        await onAttached(result, target);
        onOpenChange(false);
        if (result.canvasCarried === false) toast("The canvas was too large to bring along.");
      } catch (error) {
        const message =
          error instanceof Error
            ? error.message
            : moving
              ? "Could not move this chat."
              : "Could not attach this chat to the workspace.";
        setErrorText(message);
        toast.error(message);
      } finally {
        setBusy(false);
      }
    },
    [beforeAttach, chatId, moving, onAttached, onOpenChange, sourceWorkspaceId],
  );

  const pickWorkspace = React.useCallback(
    async (target: Workspace) => {
      // A project chat's files stay in its folder, so there is nothing to inspect.
      if (moving) {
        await commitAttach(target);
        return;
      }
      setBusy(true);
      setErrorText(null);
      try {
        beforeAttach?.();
        const files = await chatsApi.inspectAttachFiles(chatId);
        if (files.hasFiles) {
          setPreflight({ target, files });
          setBusy(false);
          return;
        }
        await commitAttach(target);
      } catch (error) {
        const message = error instanceof Error ? error.message : "Could not inspect chat files.";
        setErrorText(message);
        toast.error(message);
        setBusy(false);
      }
    },
    [beforeAttach, chatId, commitAttach, moving],
  );

  const openFolderAndAttach = React.useCallback(async () => {
    setBusy(true);
    setErrorText(null);
    try {
      beforeAttach?.();
      const created = await workspacesApi.createFromFolder();
      if (!created) {
        setBusy(false);
        return;
      }
      onWorkspaceCreated?.(created);
      await pickWorkspace(created);
    } catch (error) {
      const message = error instanceof Error ? error.message : "Could not open folder.";
      setErrorText(message);
      toast.error(message);
      setBusy(false);
    }
  }, [beforeAttach, onWorkspaceCreated, pickWorkspace]);

  if (preflight) {
    const { target, files } = preflight;
    return (
      <Dialog
        open={open}
        onOpenChange={onOpenChange}
        title={`Attach to ${target.name}`}
        description="This chat created files in its temporary folder. Choose what to do with them before attaching."
        confirmLabel="Copy into workspace"
        onConfirm={() => void commitAttach(target, "copy")}
        cancelLabel="Back"
        cancelKeepsOpen
        onCancel={() => {
          setPreflight(null);
          setErrorText(null);
        }}
        busy={busy}
      >
        <div className="flex flex-col gap-3">
          <div className="max-h-44 overflow-y-auto rounded-card bg-well p-2.5">
            <ul className="flex flex-col gap-1.5 text-small">
              {files.entries.map((entry) => (
                <li
                  key={entry.relativePath}
                  className="flex items-center justify-between gap-2 font-mono text-primary"
                >
                  <span className="min-w-0 truncate">{entry.relativePath}</span>
                  <span className="shrink-0 text-tertiary">{formatBytes(entry.sizeBytes)}</span>
                </li>
              ))}
            </ul>
            {files.truncated ? (
              <p className="mt-1.5 text-mini text-tertiary">
                Showing first {files.entries.length} files ({formatBytes(files.totalBytes)} total).
              </p>
            ) : null}
          </div>
          {errorText ? (
            <p
              role="alert"
              className="rounded-control bg-status-red-surface px-3 py-2 text-small text-status-red"
            >
              {errorText}
            </p>
          ) : null}
          <div className="flex items-center justify-between gap-2">
            <span className="text-mini text-tertiary">
              Or leave these files in Trash and attach only the conversation.
            </span>
            <Button
              ref={trashButtonRef}
              variant="filled"
              size="small"
              disabled={busy}
              onClick={() => void commitAttach(target, "trash")}
            >
              Leave behind (Trash)
            </Button>
          </div>
        </div>
      </Dialog>
    );
  }

  return (
    <Dialog
      open={open}
      onOpenChange={onOpenChange}
      title={moving ? "Move to workspace" : "Attach to workspace"}
      description={
        moving
          ? "Move this conversation to another workspace. Future replies work in that folder; files stay where they are."
          : "Move this conversation into a project workspace so future replies work directly in that folder."
      }
      confirmHidden
      cancelLabel="Cancel"
      busy={busy}
    >
      <div className="flex flex-col gap-2.5">
        <Input
          value={query}
          onChange={(event) => setQuery(event.target.value)}
          placeholder="Filter workspaces…"
          aria-label="Filter workspaces"
          disabled={busy}
          autoFocus
        />
        <div className="max-h-56 overflow-y-auto rounded-card bg-well p-1.5">
          {candidates.length > 0 || offerNoWorkspace ? (
            <ul className="flex flex-col gap-0.5">
              {offerNoWorkspace ? (
                <li>
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => void commitAttach(null)}
                    className="flex w-full items-center gap-2.5 px-2.5 py-2 text-left text-regular text-primary transition-colors hover:bg-list-hover disabled:opacity-50"
                  >
                    <MessageCircle
                      aria-hidden="true"
                      className="size-4 shrink-0 text-toolbar-icon"
                    />
                    <span className="flex min-w-0 flex-1 flex-col">
                      <span className="truncate font-medium">{NO_WORKSPACE_LABEL}</span>
                      <span className="truncate text-mini text-tertiary">
                        A new, empty folder of its own
                      </span>
                    </span>
                  </button>
                </li>
              ) : null}
              {candidates.map((workspace) => (
                <li key={workspace.id}>
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => void pickWorkspace(workspace)}
                    className="flex w-full items-center gap-2.5 rounded-control px-2.5 py-2 text-left text-regular text-primary transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover disabled:opacity-45"
                  >
                    <Folder aria-hidden="true" className="size-4 shrink-0 text-toolbar-icon" />
                    <span className="flex min-w-0 flex-1 flex-col">
                      <span className="truncate font-medium">{workspace.name}</span>
                      {workspace.folderPath ? (
                        <span className="truncate text-mini text-tertiary">
                          {workspace.folderPath}
                        </span>
                      ) : null}
                    </span>
                  </button>
                </li>
              ))}
            </ul>
          ) : (
            <p className="px-3 py-4 text-center text-small text-secondary">
              {moving
                ? "No matching workspaces. Open a folder below to move this chat there."
                : "No matching workspaces. Open a folder below to attach this chat."}
            </p>
          )}
        </div>
        {errorText ? (
          <p
            role="alert"
            className="rounded-control bg-status-red-surface px-3 py-2 text-small text-status-red"
          >
            {errorText}
          </p>
        ) : null}
        <div className="flex items-center justify-between gap-2 pt-1">
          <Button
            variant="filled"
            size="small"
            disabled={busy}
            onClick={() => void openFolderAndAttach()}
          >
            <FolderOpen aria-hidden="true" className="size-4" />
            Open folder…
          </Button>
          <span className="flex items-center gap-1 text-mini text-tertiary">
            <FolderPlus aria-hidden="true" className="size-3.5" />
            History stays intact
          </span>
        </div>
      </div>
    </Dialog>
  );
}
