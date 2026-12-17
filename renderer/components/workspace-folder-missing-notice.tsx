import { ArrowRightLeft, ChevronDown, Folder, FolderX, MessageCircle } from "lucide-react";
import {
  ComposerBanner,
  ComposerBannerActions,
  ComposerBannerContent,
  ComposerBannerIcon,
} from "./composer-banner";
import {
  Button,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "./ui";
import {
  managedWorktreeMissingMessage,
  workspaceFolderMissingMessage,
  type MissingWorktreeOptions,
} from "../shared/workspace-folder-presence";

/** A place the conversation can continue: a workspace, or No workspace. */
export interface ContinueInNewChatChoice {
  workspaceId: string;
  name: string;
  noWorkspace?: boolean;
}

/**
 * Above the composer while the chat's workspace folder is gone. Sends are
 * refused until the folder is back, so the draft stays in the composer.
 * Change folder points the workspace at another folder (every chat in it
 * follows); Move chat moves just this chat, with its history, to another
 * workspace or No workspace. For a deleted Aiden-managed worktree it also
 * offers Restore worktree and a new chat in the main checkout that takes the
 * unsent message along. Continue in a new chat forks the conversation into
 * another workspace, or No workspace; this chat stays as it is.
 */
export function WorkspaceFolderMissingNotice({
  workspaceName,
  folder,
  worktree,
  checking,
  restoring,
  continuing,
  changingFolder,
  continueChoices,
  onCheckAgain,
  onRestore,
  onNewChatInMain,
  onContinueIn,
  onChangeFolder,
  onMoveChat,
}: {
  workspaceName: string;
  folder?: string;
  worktree?: MissingWorktreeOptions;
  checking?: boolean;
  restoring?: boolean;
  continuing?: boolean;
  changingFolder?: boolean;
  /** Where Continue in a new chat can go, most relevant first. */
  continueChoices?: readonly ContinueInNewChatChoice[];
  onCheckAgain(): void;
  onRestore?(): void;
  onNewChatInMain?(): void;
  onContinueIn?(workspaceId: string): void;
  /** Not offered for a worktree: Aiden chose its folder, so Restore puts it back. */
  onChangeFolder?(): void;
  onMoveChat?(): void;
}) {
  // Aiden chose a worktree's folder, so its long path would only be noise here.
  const message = worktree
    ? managedWorktreeMissingMessage(workspaceName, undefined, worktree)
    : workspaceFolderMissingMessage(workspaceName, folder);
  const canRestore = Boolean(worktree?.restorable && onRestore);
  const canStartInMain = Boolean(worktree?.mainWorkspaceId && onNewChatInMain);
  const busy = Boolean(restoring || continuing || changingFolder);
  const canChangeFolder = Boolean(!worktree && onChangeFolder);
  // One accent action: the worktree's own fixes first, then Change folder.
  const accentTaken = canRestore || canStartInMain || canChangeFolder;
  const workspaceChoices = continueChoices?.filter((choice) => !choice.noWorkspace) ?? [];
  const noWorkspaceChoice = continueChoices?.find((choice) => choice.noWorkspace);
  const canContinue = Boolean(onContinueIn && (workspaceChoices.length > 0 || noWorkspaceChoice));
  return (
    <ComposerBanner
      tone="neutral"
      role="status"
      aria-label={worktree ? "Worktree folder missing" : "Workspace folder missing"}
    >
      <ComposerBannerIcon tone="neutral">
        <FolderX className="size-3.5" aria-hidden="true" />
      </ComposerBannerIcon>
      <ComposerBannerContent>
        <p className="text-small text-secondary">{message}</p>
      </ComposerBannerContent>
      <ComposerBannerActions>
        {/* Putting the folder back from the Trash keeps uncommitted work, so Check again stays. */}
        <Button
          variant="transparent"
          size="small"
          disabled={checking || busy}
          onClick={onCheckAgain}
        >
          {checking ? "Checking…" : "Check again"}
        </Button>
        {canContinue ? (
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button variant={accentTaken ? "transparent" : "accent"} size="small" disabled={busy}>
                {continuing ? "Continuing…" : "Continue in a new chat"}
                <ChevronDown className="size-3.5 shrink-0" aria-hidden="true" />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="max-h-80 min-w-56 overflow-y-auto">
              <DropdownMenuLabel>Continue in</DropdownMenuLabel>
              {noWorkspaceChoice ? (
                <DropdownMenuItem onSelect={() => onContinueIn!(noWorkspaceChoice.workspaceId)}>
                  <MessageCircle className="size-3.5 shrink-0 text-secondary" aria-hidden="true" />
                  <span className="truncate">{noWorkspaceChoice.name}</span>
                </DropdownMenuItem>
              ) : null}
              {noWorkspaceChoice && workspaceChoices.length > 0 ? <DropdownMenuSeparator /> : null}
              {workspaceChoices.map((choice) => (
                <DropdownMenuItem
                  key={choice.workspaceId}
                  onSelect={() => onContinueIn!(choice.workspaceId)}
                >
                  <Folder className="size-3.5 shrink-0 text-secondary" aria-hidden="true" />
                  <span className="truncate">{choice.name}</span>
                </DropdownMenuItem>
              ))}
            </DropdownMenuContent>
          </DropdownMenu>
        ) : null}
        {onMoveChat ? (
          <Button variant="transparent" size="small" disabled={busy} onClick={onMoveChat}>
            <ArrowRightLeft className="size-3.5 shrink-0" aria-hidden="true" />
            Move chat…
          </Button>
        ) : null}
        {canChangeFolder ? (
          <Button
            variant="accent"
            size="small"
            disabled={busy || checking}
            onClick={onChangeFolder}
          >
            {changingFolder ? "Changing folder…" : "Change folder…"}
          </Button>
        ) : null}
        {canStartInMain ? (
          <Button
            variant={canRestore ? "transparent" : "accent"}
            size="small"
            disabled={busy}
            onClick={onNewChatInMain}
            title={
              worktree?.mainWorkspaceName ? `New chat in ${worktree.mainWorkspaceName}` : undefined
            }
          >
            New chat in main checkout
          </Button>
        ) : null}
        {canRestore ? (
          <Button variant="accent" size="small" disabled={busy} onClick={onRestore}>
            {restoring ? "Restoring…" : "Restore worktree"}
          </Button>
        ) : null}
      </ComposerBannerActions>
    </ComposerBanner>
  );
}
