import * as React from "react";
import { useQueryClient } from "@tanstack/react-query";
import type { useNavigate } from "@tanstack/react-router";
import { persistedChatWorkspaceId } from "../../shared/chat-workspace";
import { localComputerNoun } from "../../shared/computer-noun";
import {
  discardRefusedDesignCanvas,
  hasRefusedDesignCanvas,
} from "../../design/design-refused-store";
import { useAppCapabilities } from "../../lib/app-capabilities";
import { bulkFailureMessage, runInOrder } from "../../lib/bulk-delete";
import { removeDeletedChatFromCache } from "../../lib/chat-deletion-cache";
import { focusAfterRemoval } from "../../lib/focus-recovery";
import { environmentWorkBlockedReason } from "../../lib/history-navigation";
import { isRevisionConflict } from "../../lib/hosts/host-chat-adapter";
import type { PeerHostSidebarData } from "../../lib/hosts/use-peer-host-sidebar";
import { chatsApi, gitApi, workspacesApi } from "../../lib/ipc";
import { userFacingErrorMessage } from "../../lib/ipc-error";
import { useScheduledTasks } from "../../lib/queries-schedule";
import { queryKeys } from "../../lib/query-keys";
import { rovingItems } from "../../lib/roving-rows";
import type { remoteSidebarRows } from "../../lib/sidebar-remote-groups";
import type { ChatMeta, Workspace } from "../../lib/types";
import { chatDeleteTaskNote } from "../chat-task-chips";
import type { FilesEditorState } from "../files-panel";
import { Input, Text } from "../ui-core";
import { AlertDialog, Dialog } from "../ui-overlays";
import { toast } from "../ui-toast";

export interface RemoteRenameTarget {
  hostId: string;
  chatId: string;
  hostLabel: string;
}

export interface SidebarModalsContext {
  activeId: string | null | undefined;
  activeChatId: string | undefined;
  agentBusy: boolean;
  cancelAgent: (() => void) | undefined;
  gitOperationBusy: boolean;
  setGitOperationBusy: (busy: boolean) => void;
  editorState: FilesEditorState;
  workspaces: Workspace[];
  clearRowSelection: () => void;
  rovingRef: React.RefObject<HTMLDivElement | null>;
  enterWorkspace: (id: string, allowDirtyDiscard?: boolean) => Promise<boolean>;
  workspaceHiddenWithoutRemainingChats: (
    workspaceId: string,
    excludingChatIds: ReadonlySet<string>,
  ) => boolean;
  peerHostViews: PeerHostSidebarData["views"];
  remoteRowsRef: React.RefObject<ReturnType<typeof remoteSidebarRows>[]>;
  platform: ReturnType<typeof useAppCapabilities>["platform"];
  renamingWithAppleId: string | null;
  navigate: ReturnType<typeof useNavigate>;
}

export interface SidebarModalsHandle {
  openRename: (chat: ChatMeta) => void;
  openRemoteRename: (target: RemoteRenameTarget, initialTitle: string) => void;
  openDelete: (chat: ChatMeta, returnTo: HTMLElement | null) => void;
  openBulkDelete: (targets: ChatMeta[]) => void;
  openDeleteWorktree: (workspace: Workspace) => void;
  openRemoveWorkspace: (workspace: Workspace) => void;
}

export type SidebarModalCommand =
  | { seq: number; kind: "rename"; chat: ChatMeta }
  | { seq: number; kind: "remoteRename"; target: RemoteRenameTarget; initialTitle: string }
  | { seq: number; kind: "delete"; chat: ChatMeta; returnTo: HTMLElement | null }
  | { seq: number; kind: "bulkDelete"; targets: ChatMeta[] }
  | { seq: number; kind: "deleteWorktree"; workspace: Workspace }
  | { seq: number; kind: "removeWorkspace"; workspace: Workspace };

function SidebarRenameChatDialog({
  renaming,
  onClose,
}: {
  renaming: ChatMeta | null;
  onClose: () => void;
}) {
  const qc = useQueryClient();
  const [renameValue, setRenameValue] = React.useState("");

  React.useEffect(() => {
    if (renaming) setRenameValue(renaming.title);
  }, [renaming]);

  const commitRename = async () => {
    if (!renaming) return;
    const title = renameValue.trim();
    if (!title) return;
    await chatsApi.rename(renaming.id, title);
    await qc.invalidateQueries({ queryKey: queryKeys.chats });
    await qc.invalidateQueries({ queryKey: queryKeys.chat(renaming.id) });
    onClose();
  };

  return (
    <Dialog
      open={renaming !== null}
      onOpenChange={(open) => !open && onClose()}
      title="Rename chat"
      description="Choose the name shown for this conversation in the sidebar."
      confirmLabel="Save"
      confirmDisabled={!renameValue.trim()}
      onConfirm={commitRename}
    >
      <Input
        value={renameValue}
        onChange={(e) => setRenameValue(e.target.value)}
        placeholder="Chat name"
        autoFocus
      />
    </Dialog>
  );
}

function SidebarRemoteRenameChatDialog({
  state,
  contextRef,
  onClose,
}: {
  state: { target: RemoteRenameTarget; initialTitle: string } | null;
  contextRef: React.RefObject<SidebarModalsContext>;
  onClose: () => void;
}) {
  const [renameValue, setRenameValue] = React.useState("");
  const [remoteRenameBusy, setRemoteRenameBusy] = React.useState(false);

  React.useEffect(() => {
    if (state) setRenameValue(state.initialTitle);
  }, [state]);

  const commitRemoteRename = async () => {
    const target = state?.target;
    const title = renameValue.trim();
    if (!target || !title) return;
    const ctx = contextRef.current;
    const view = ctx.peerHostViews.get(target.hostId);
    if (!view) {
      onClose();
      toast.error(
        `${target.hostLabel} is no longer paired with this ${localComputerNoun(ctx.platform)}.`,
      );
      return;
    }
    const currentRevision = () =>
      ctx.remoteRowsRef.current
        .flatMap((rows) => rows.chats)
        .find((chat) => chat.hostId === target.hostId && chat.chatId === target.chatId)?.revision;
    const revision = currentRevision();
    if (!revision) {
      onClose();
      toast.error(`That chat is no longer on ${target.hostLabel}.`);
      return;
    }
    setRemoteRenameBusy(true);
    const { RemoteHostAdapter } = await import("../../lib/hosts/remote-host-adapter");
    const adapter = new RemoteHostAdapter(view);
    try {
      await adapter.ready();
      try {
        // The host's feed broadcasts the new title; the row updates from it.
        await adapter.rename(target.chatId, { title, revision });
      } catch (error) {
        // The chat moved on the host since the row was read; one retry against its newer row.
        const newer = isRevisionConflict(error) ? currentRevision() : undefined;
        if (!newer || newer === revision) throw error;
        await adapter.rename(target.chatId, { title, revision: newer });
      }
      onClose();
    } catch (error) {
      toast.error(
        isRevisionConflict(error)
          ? `This chat changed on ${target.hostLabel}. Try again.`
          : error instanceof Error
            ? error.message
            : "Aiden could not rename that chat.",
      );
    } finally {
      adapter.dispose();
      setRemoteRenameBusy(false);
    }
  };

  return (
    <Dialog
      open={state !== null}
      onOpenChange={(open) => !open && !remoteRenameBusy && onClose()}
      title="Rename chat"
      description={
        state
          ? `Choose the name shown for this conversation on ${state.target.hostLabel}.`
          : undefined
      }
      confirmLabel="Save"
      confirmDisabled={!renameValue.trim() || remoteRenameBusy}
      busy={remoteRenameBusy}
      onConfirm={commitRemoteRename}
    >
      <Input
        value={renameValue}
        onChange={(e) => setRenameValue(e.target.value)}
        placeholder="Chat name"
        autoFocus
      />
    </Dialog>
  );
}

function SidebarDeleteChatDialog({
  deleting,
  deleteTaskNote,
  deleteRefusedDesignNote,
  deleteReturnRef,
  contextRef,
  onClose,
}: {
  deleting: ChatMeta | null;
  deleteTaskNote: string;
  deleteRefusedDesignNote: string | null;
  deleteReturnRef: React.RefObject<HTMLElement | null>;
  contextRef: React.RefObject<SidebarModalsContext>;
  onClose: () => void;
}) {
  const qc = useQueryClient();

  const commitDelete = async () => {
    if (!deleting) return;
    const ctx = contextRef.current;
    if (deleting.id === ctx.activeChatId && ctx.agentBusy) {
      ctx.cancelAgent?.();
    }
    const deletingWorkspaceId = persistedChatWorkspaceId(deleting.workspaceId);
    await chatsApi.remove(deleting.id);
    if (ctx.workspaceHiddenWithoutRemainingChats(deletingWorkspaceId, new Set([deleting.id]))) {
      discardRefusedDesignCanvas(deletingWorkspaceId);
    }
    await removeDeletedChatFromCache(qc, deleting.id);
    await qc.invalidateQueries({ queryKey: queryKeys.chats });
    if (deleting.id === ctx.activeChatId) void ctx.navigate({ to: "/" });
    onClose();
  };

  return (
    <AlertDialog
      open={deleting !== null}
      onOpenChange={(open) => !open && onClose()}
      title="Delete this chat?"
      description={
        deleting ? (
          <Text variant="small" color="secondary">
            “{deleting.title}” and its messages will be permanently removed.
            {deleteTaskNote ? ` ${deleteTaskNote}` : null}
            {deleteRefusedDesignNote ? ` ${deleteRefusedDesignNote}` : null}
          </Text>
        ) : null
      }
      confirmLabel="Delete"
      confirmVariant="destructive"
      returnFocus={() => deleteReturnRef.current}
      onConfirm={commitDelete}
    />
  );
}

function SidebarBulkDeleteChatsDialog({
  bulkDeleting,
  bulkDeleteTaskNote,
  bulkDeleteRefusedDesignNote,
  contextRef,
  onClose,
}: {
  bulkDeleting: ChatMeta[] | null;
  bulkDeleteTaskNote: string;
  bulkDeleteRefusedDesignNote: string | null;
  contextRef: React.RefObject<SidebarModalsContext>;
  onClose: () => void;
}) {
  const qc = useQueryClient();
  const [bulkDeleteBusy, setBulkDeleteBusy] = React.useState(false);
  const bulkDeleteReturnRef = React.useRef<HTMLElement | null>(null);

  // Deletes one by one with the same calls as a single Delete; a failure stops
  // there and leaves the rest selected. Focus goes to the row after the
  // selection once the dialog closes.
  const commitBulkDelete = async () => {
    const targets = bulkDeleting;
    if (!targets || bulkDeleteBusy) return;
    const ctx = contextRef.current;
    const ordered = targets.filter((chat) => chat.id !== ctx.renamingWithAppleId);
    const ids = new Set(ordered.map((chat) => chat.id));
    const container = ctx.rovingRef.current;
    if (container) {
      const rows = rovingItems(container);
      const removed = new Set(rows.filter((row) => ids.has(row.dataset.selectId ?? "")));
      bulkDeleteReturnRef.current = focusAfterRemoval(rows, removed, () => true);
    }
    setBulkDeleteBusy(true);
    const orderedById = new Map(ordered.map((chat) => [chat.id, chat] as const));
    const deletedIds = new Set<string>();
    const result = await runInOrder(
      ordered.map((chat) => chat.id),
      async (id) => {
        if (id === ctx.activeChatId && ctx.agentBusy) ctx.cancelAgent?.();
        await chatsApi.remove(id);
        deletedIds.add(id);
        const removedChat = orderedById.get(id);
        if (removedChat) {
          const wsId = persistedChatWorkspaceId(removedChat.workspaceId);
          if (ctx.workspaceHiddenWithoutRemainingChats(wsId, deletedIds)) {
            discardRefusedDesignCanvas(wsId);
          }
        }
        await removeDeletedChatFromCache(qc, id);
      },
    );
    if (result.error === null) ctx.clearRowSelection();
    else {
      toast.error(
        bulkFailureMessage(
          "Deleted",
          result,
          ordered.length,
          userFacingErrorMessage(result.error, "Aiden couldn't delete the rest."),
        ),
      );
    }
    await qc.invalidateQueries({ queryKey: queryKeys.chats });
    if (ctx.activeChatId && result.done.includes(ctx.activeChatId)) void ctx.navigate({ to: "/" });
    setBulkDeleteBusy(false);
    onClose();
  };

  return (
    <AlertDialog
      open={bulkDeleting !== null}
      onOpenChange={(open) => !open && !bulkDeleteBusy && onClose()}
      title={`Delete ${bulkDeleting?.length ?? 0} chats?`}
      description={
        <Text variant="small" color="secondary">
          These chats and their messages will be permanently removed.
          {bulkDeleteTaskNote ? ` ${bulkDeleteTaskNote}` : null}
          {bulkDeleteRefusedDesignNote ? ` ${bulkDeleteRefusedDesignNote}` : null}
        </Text>
      }
      confirmLabel={bulkDeleteBusy ? "Deleting…" : "Delete"}
      confirmVariant="destructive"
      busy={bulkDeleteBusy}
      keepOpenOnConfirm
      returnFocus={() => bulkDeleteReturnRef.current}
      onConfirm={commitBulkDelete}
    >
      <ul className="flex flex-col gap-1">
        {bulkDeleting?.map((chat) => (
          <li key={chat.id} className="truncate">
            {chat.title}
          </li>
        ))}
      </ul>
    </AlertDialog>
  );
}

export function SidebarModals({
  contextRef,
  editorState,
  refusedDesignVersion,
  command,
}: {
  contextRef: React.RefObject<SidebarModalsContext>;
  editorState: FilesEditorState;
  refusedDesignVersion: number;
  command: SidebarModalCommand | null;
}) {
  const qc = useQueryClient();
  const [renaming, setRenaming] = React.useState<ChatMeta | null>(null);
  const [remoteRenameState, setRemoteRenameState] = React.useState<{
    target: RemoteRenameTarget;
    initialTitle: string;
  } | null>(null);
  const [deleting, setDeleting] = React.useState<ChatMeta | null>(null);
  const [bulkDeleting, setBulkDeleting] = React.useState<ChatMeta[] | null>(null);
  const [deletingWorktree, setDeletingWorktree] = React.useState<Workspace | null>(null);
  const [deletingWorktreeBusy, setDeletingWorktreeBusy] = React.useState(false);
  const [removingWorkspace, setRemovingWorkspace] = React.useState<Workspace | null>(null);
  const [removingWorkspaceBusy, setRemovingWorkspaceBusy] = React.useState(false);
  // The row a Delete from its menu returns focus to; it leaves once the chat
  // is gone and focus recovery moves on to the next row.
  const deleteReturnRef = React.useRef<HTMLElement | null>(null);
  const scheduledTasks = useScheduledTasks(Boolean(deleting || bulkDeleting));
  const lastCommandSeqRef = React.useRef<number | null>(null);

  React.useEffect(() => {
    if (!command || command.seq === lastCommandSeqRef.current) return;
    lastCommandSeqRef.current = command.seq;
    switch (command.kind) {
      case "rename":
        setRenaming(command.chat);
        break;
      case "remoteRename":
        setRemoteRenameState({ target: command.target, initialTitle: command.initialTitle });
        break;
      case "delete":
        deleteReturnRef.current = command.returnTo;
        setDeleting(command.chat);
        break;
      case "bulkDelete":
        setBulkDeleting(command.targets);
        break;
      case "deleteWorktree":
        setDeletingWorktree(command.workspace);
        break;
      case "removeWorkspace":
        setRemovingWorkspace(command.workspace);
        break;
    }
  }, [command]);

  const deleteTaskNote = deleting ? chatDeleteTaskNote(scheduledTasks.data, [deleting.id]) : "";
  const bulkDeleteTaskNote = bulkDeleting
    ? chatDeleteTaskNote(
        scheduledTasks.data,
        bulkDeleting.map((chat) => chat.id),
      )
    : "";

  const deleteRefusedDesignNote = React.useMemo(() => {
    void refusedDesignVersion;
    if (!deleting) return null;
    const wsId = persistedChatWorkspaceId(deleting.workspaceId);
    if (
      !hasRefusedDesignCanvas(wsId) ||
      !contextRef.current.workspaceHiddenWithoutRemainingChats(wsId, new Set([deleting.id]))
    ) {
      return null;
    }
    return "Unsaved Design canvas edits that couldn't be saved will be discarded.";
  }, [contextRef, deleting, refusedDesignVersion]);

  const bulkDeleteRefusedDesignNote = React.useMemo(() => {
    void refusedDesignVersion;
    if (!bulkDeleting || bulkDeleting.length === 0) return null;
    const excluded = new Set(bulkDeleting.map((chat) => chat.id));
    const discards = bulkDeleting.some((chat) => {
      const wsId = persistedChatWorkspaceId(chat.workspaceId);
      return (
        hasRefusedDesignCanvas(wsId) &&
        contextRef.current.workspaceHiddenWithoutRemainingChats(wsId, excluded)
      );
    });
    return discards
      ? "Unsaved Design canvas edits that couldn't be saved will be discarded."
      : null;
  }, [bulkDeleting, contextRef, refusedDesignVersion]);

  const commitRemoveWorkspace = async () => {
    if (!removingWorkspace || removingWorkspaceBusy) return;
    const ctx = contextRef.current;
    const blocked = environmentWorkBlockedReason(
      { gitBusy: ctx.gitOperationBusy, saving: ctx.editorState.saving },
      "removing this workspace",
    );
    if (blocked) {
      toast.info(blocked);
      return;
    }
    const remaining = ctx.workspaces.filter((w) => w.id !== removingWorkspace.id);
    if (!remaining[0]) return;
    setRemovingWorkspaceBusy(true);
    try {
      if (removingWorkspace.id === ctx.activeId) {
        const switched = await ctx.enterWorkspace(remaining[0].id, true);
        if (!switched) return;
      }
      await workspacesApi.remove(removingWorkspace.id);
      discardRefusedDesignCanvas(removingWorkspace.id);
      await qc.invalidateQueries({ queryKey: queryKeys.workspaces });
      setRemovingWorkspace(null);
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Couldn't remove that workspace.");
    } finally {
      setRemovingWorkspaceBusy(false);
    }
  };

  const commitDeleteWorktree = async () => {
    const target = deletingWorktree;
    if (!target || deletingWorktreeBusy) return;
    const ctx = contextRef.current;
    const blocked = environmentWorkBlockedReason(
      { gitBusy: ctx.gitOperationBusy, saving: ctx.editorState.saving },
      "deleting this worktree",
    );
    if (blocked) {
      toast.info(blocked);
      return;
    }
    const remaining = ctx.workspaces.filter((workspace) => workspace.id !== target.id);
    if (!remaining[0]) return;
    setDeletingWorktreeBusy(true);
    let gitBusy = false;
    try {
      if (target.id === ctx.activeId) {
        if (ctx.agentBusy) ctx.cancelAgent?.();
        const switched = await ctx.enterWorkspace(remaining[0].id, true);
        if (!switched) return;
      }
      ctx.setGitOperationBusy(true);
      gitBusy = true;
      const result = await gitApi.deleteManagedWorktree(target.id);
      discardRefusedDesignCanvas(target.id);
      await qc.invalidateQueries({ queryKey: queryKeys.workspaces });
      setDeletingWorktree(null);
      toast.success(
        result.branchDeleted
          ? "Worktree and unchanged branch deleted."
          : "Worktree deleted; branch kept.",
      );
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Couldn't delete that worktree.");
    } finally {
      if (gitBusy) ctx.setGitOperationBusy(false);
      setDeletingWorktreeBusy(false);
    }
  };

  return (
    <>
      <SidebarRenameChatDialog renaming={renaming} onClose={() => setRenaming(null)} />
      <SidebarRemoteRenameChatDialog
        state={remoteRenameState}
        contextRef={contextRef}
        onClose={() => setRemoteRenameState(null)}
      />
      <SidebarDeleteChatDialog
        deleting={deleting}
        deleteTaskNote={deleteTaskNote}
        deleteRefusedDesignNote={deleteRefusedDesignNote}
        deleteReturnRef={deleteReturnRef}
        contextRef={contextRef}
        onClose={() => setDeleting(null)}
      />
      <SidebarBulkDeleteChatsDialog
        bulkDeleting={bulkDeleting}
        bulkDeleteTaskNote={bulkDeleteTaskNote}
        bulkDeleteRefusedDesignNote={bulkDeleteRefusedDesignNote}
        contextRef={contextRef}
        onClose={() => setBulkDeleting(null)}
      />

      <AlertDialog
        open={deletingWorktree !== null}
        onOpenChange={(open) => !open && !deletingWorktreeBusy && setDeletingWorktree(null)}
        title="Delete this worktree?"
        description={
          deletingWorktree ? (
            <Text variant="small" color="secondary">
              The clean checkout for “{deletingWorktree.name}” will be removed. Its branch is
              deleted only if it has no commits beyond where Aiden created it. Chats stay on disk.
              Dirty worktrees are refused. Target:{" "}
              {deletingWorktree.folderPath ?? deletingWorktree.name}.
              {editorState.workspaceId === deletingWorktree.id && editorState.dirty
                ? ` The unsaved edit to ${editorState.path ?? "the open file"} will be discarded.`
                : ""}
              {refusedDesignVersion >= 0 && hasRefusedDesignCanvas(deletingWorktree.id)
                ? " Unsaved Design canvas edits that couldn't be saved will be discarded."
                : ""}
            </Text>
          ) : null
        }
        confirmLabel={deletingWorktreeBusy ? "Deleting…" : "Delete worktree"}
        confirmVariant="destructive"
        busy={deletingWorktreeBusy}
        keepOpenOnConfirm
        onConfirm={commitDeleteWorktree}
      />

      <AlertDialog
        open={removingWorkspace !== null}
        onOpenChange={(open) => !open && !removingWorkspaceBusy && setRemovingWorkspace(null)}
        title="Remove this workspace?"
        description={
          removingWorkspace ? (
            <Text variant="small" color="secondary">
              “{removingWorkspace.name}” will be removed. Its chats stay on disk but won’t be
              listed. The folder itself is not touched. Target:{" "}
              {removingWorkspace.folderPath ?? removingWorkspace.name}.
              {editorState.workspaceId === removingWorkspace.id && editorState.dirty
                ? ` The unsaved edit to ${editorState.path ?? "the open file"} will be discarded.`
                : ""}
              {refusedDesignVersion >= 0 && hasRefusedDesignCanvas(removingWorkspace.id)
                ? " Unsaved Design canvas edits that couldn't be saved will be discarded."
                : ""}
            </Text>
          ) : null
        }
        confirmLabel={removingWorkspaceBusy ? "Removing…" : "Remove"}
        confirmVariant="destructive"
        busy={removingWorkspaceBusy}
        keepOpenOnConfirm
        onConfirm={commitRemoveWorkspace}
      />
    </>
  );
}
