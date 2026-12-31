import { readCachedAppearance } from "../lib/appearance-runtime";
import { useStableCallback } from "../lib/use-stable-callback";
import {
  compactionEngineFrom,
  compactionEngineLabel,
  type CompactionEngine,
} from "../shared/compaction";
import { formatContextTokenCount, type ChatContextPressureV1 } from "../shared/context-pressure";
// Message composer. On a new chat the top-row folder opens the workspace picker;
// established chats reveal that folder in the system file manager. Git workspaces also show the
// current branch. The input
// row carries a new-chat button, the approvals chip (only for a workspace with
// its own approval mode, or Chat only), the model picker, voice input, and send/stop.

import * as React from "react";
import { flushSync } from "react-dom";
import { Button, Text, Textarea } from "./ui-core";
import { AlertDialog, Dialog } from "./ui-overlays";
import { toast } from "./ui-toast";
import { ProviderIcon } from "./provider-icon";
import { cn } from "../lib/ui-utils";
import {
  ArrowUp,
  AudioLines,
  FileText,
  Folder,
  ListPlus,
  Loader2,
  Lock,
  MessageCircle,
  Mic,
  OctagonAlert,
  Paperclip,
  Plus,
  ShieldCheck,
  ShieldQuestion,
  SlidersHorizontal,
  Square,
  X,
} from "lucide-react";
import { AidenIcon } from "./aiden-icon";
import { BusySendButton, type BusySendMode } from "./busy-send-button";
import { useAppearancePreference } from "../lib/use-appearance-preference";
import { ComposerContextBar, useAutoHideComposerContext } from "./composer-context-bar";
import {
  commentCrop,
  designCommentAttachments,
  useDesignCommentTray,
  type DesignCommentSend,
} from "../design/comment-tray-store";
import {
  designElementAttachments,
  noteDesignElementChipsWorkspace,
  peekDesignElementChips,
  takeDesignElementChips,
  useDesignElementChips,
} from "../design/element-chip-store";
import { emptyDesignChipsSentence, type DesignChip } from "../shared/design-canvas/element-chips";

const DesignCommentTray = React.lazy(() =>
  import("../design/design-comment-tray").then((m) => ({ default: m.DesignCommentTray })),
);
const DesignElementChips = React.lazy(() =>
  import("../design/design-element-chips").then((m) => ({ default: m.DesignElementChips })),
);
const LazyFollowThroughChips = React.lazy(() =>
  import("./follow-through-chips").then((m) => ({ default: m.FollowThroughChips })),
);
const LazyChatPullRequestsChip = React.lazy(() =>
  import("./chat-pull-requests").then((m) => ({ default: m.ChatPullRequestsChip })),
);
const LazyReviewCommentChips = React.lazy(() =>
  import("./review-comment-chip").then((m) => ({ default: m.ReviewCommentChips })),
);
const LazyStartedChatsChip = React.lazy(() =>
  import("./started-chats-chip").then((m) => ({ default: m.StartedChatsChip })),
);
const loadSessionDialogBodies = () => import("./composer-session-dialog-bodies");
const lazySessionDialog = <
  K extends
    | "ForkTurnDialogBody"
    | "SessionDetailsDialogBody"
    | "RecordedRetryConsentDialog"
    | "RenameChatDialogBody",
>(
  key: K,
) => React.lazy(() => loadSessionDialogBodies().then((m) => ({ default: m[key] })));
const LazyForkTurnDialogBody = lazySessionDialog("ForkTurnDialogBody");
const LazySessionDetailsDialogBody = lazySessionDialog("SessionDetailsDialogBody");
const LazyRecordedRetryConsentDialog = lazySessionDialog("RecordedRetryConsentDialog");
const LazyRenameChatDialogBody = lazySessionDialog("RenameChatDialogBody");
import { useComposerContextChips } from "./use-composer-context-chips";
import { ChatTaskChip } from "./chat-task-chips";
import { GitBranchPicker, type GitBranchPickerDraft } from "./git-branch-picker";
import { isWorktreeSendCancelled } from "../lib/draft-worktree-send";
import { WorkspacePicker, type WorkspaceMenuRequest } from "./workspace-picker";
import { workspaceChangeBusyReason } from "../lib/workspace-busy";
import { useVoiceRecorder } from "../lib/use-voice-recorder";
import { dictationInsertion } from "../lib/dictation-insertion";
import { attachmentsApi, browserApi, chatsApi } from "../lib/ipc";
import {
  browserAnnotationAttachments,
  browserAnnotationContext,
} from "../lib/browser-annotation-context";
import {
  terminalContextAttachment,
  terminalContextDelivery,
  type TerminalContextSelection,
} from "../lib/terminal-context";
import { browserAnnotationDelivery } from "../lib/browser-annotation-delivery";
import {
  browserElementGrabDelivery,
  materializeGrabbedElementDraft,
} from "../lib/browser-element-grab-delivery";
import { composerImageAttach } from "../lib/composer-attach";
import type { BrowserAnnotation } from "../shared/browser";
import {
  grabbedElementDedupKey,
  grabbedElementThumbnailId,
  MAX_GRABBED_ELEMENTS_PER_MESSAGE,
  withoutGrabbedElementThumbnails,
  type GrabbedElementCapture,
  type GrabbedElementContextV1,
} from "../shared/browser-element-grab";
import { GrabbedElementChips } from "./grabbed-element-chip";
import {
  materializeReviewCommentDraft,
  MAX_REVIEW_COMMENTS_PER_MESSAGE,
  reviewCommentDelivery,
  reviewCommentFileName,
  type ReviewCommentContext,
} from "../lib/review-comment-delivery";
import { applyDictationDictionary, parseDictationDictionary } from "../shared/dictation-dictionary";
import {
  useDiscoveredSkills,
  useProviders,
  useSettings,
  useWorkspaceFileIndex,
} from "../lib/queries";
import {
  addMention,
  findMentionTrigger,
  messageWithMentions,
  rankMentionCandidates,
  removeMentionTrigger,
  type ComposerMention,
  type MentionCandidate,
} from "../lib/composer-mentions";
import { hasOpenLayer, isOverlayLayer, useLayer } from "../lib/layer-stack";
import {
  COMPOSER_MENTION_PICKER_ID,
  ComposerMentionChips,
  ComposerMentionPicker,
  mentionOptionId,
} from "./composer-mention-picker";
import {
  CLOSED_COMPOSER_HISTORY,
  composerHistoryFromMessages,
  detachComposerHistory,
  dismissComposerHistory,
  openComposerHistory,
  reconcileComposerHistory,
  resolveComposerHistoryIndex,
  selectComposerHistoryEntry,
  stepComposerHistoryDown,
  stepComposerHistoryUp,
  type ComposerHistoryEntry,
  type ComposerHistoryState,
} from "../lib/composer-history";
import {
  COMPOSER_HISTORY_POPOVER_ID,
  ComposerHistoryPopover,
  ComposerHistoryPopoverPresence,
  historyOptionId,
} from "./composer-history-popover";
import { isUsable } from "../lib/model-picker-data";
import { openWorkspaceSettings } from "../lib/workspace-settings-dialog-state";
import { aidenLivePreferences } from "../shared/aiden-live-settings";
import { parseGoalCommand } from "../shared/goal";
import { goalBarView } from "../lib/goal-bar-view";
import {
  APPROVAL_MODE_LABELS,
  APPROVAL_MODES,
  approvalModeHelp,
  effectiveApprovalMode,
  workspaceApprovalPolicy,
  type ApprovalMode,
} from "../shared/approval-mode";
import type { Attachment, Chat, GitInfo, Workspace } from "../lib/types";
import { composerSubmissionAllowed, effectiveBusySendMode } from "../lib/composer-submission";
import {
  ComposerAttachmentOperation,
  acceptComposerAttachments,
} from "../lib/composer-attachment-operation";
import { composerPlaceholder } from "../lib/composer-placeholder";
import { useCommandActions, useCommandHandler } from "../lib/command-system";
import {
  applyTextareaNewline,
  matchComposerKeyAction,
  resolveComposerShortcutBindings,
} from "../lib/composer-shortcuts";
import {
  consumeSlashToken,
  completeSlashCommandToken,
  deriveSlashSession,
  failedSendAttachments,
  failedSendDraft,
  moveSlashSelectionId,
  pageSlashSelectionId,
  parseSubmittedSlashCommand,
  rankSlashResults,
  slashActionCommitIsCurrent,
  slashActionDraftCommitIsCurrent,
  slashCommandWaitsForArgument,
  slashTabAcceptsSelection,
  updateSlashSessionTracker,
  type SelectedSkillInvocation,
  type SlashResult,
  type SlashSession,
  type SlashSessionTracker,
  selectedSkillComposerReducer,
  selectedSkillStatus,
} from "../lib/slash-command-core";
import {
  type SlashCommandActionHandlers,
  attemptSlashCommandAction,
  executeSlashCommandAction,
  slashCommandAvailability,
  validateSlashCommandArgument,
} from "../lib/slash-command-actions";
import { claimCompactionCommand } from "../lib/compaction-command-admission";
import { useDesignModeControls } from "../lib/design-mode";
import { useExpiredCacheReturn } from "../lib/use-expired-cache-return";
import {
  bumpComposerDraftRevision,
  flushComposerDraft,
  loadComposerDraft,
  loadComposerDraftGrabbedElements,
  loadComposerDraftGrabbedThumbnails,
  loadComposerDraftQuotes,
  loadComposerDraftReviewComments,
  markComposerSubmission,
  mergeRestoredGuidance,
  saveComposerDraftGrabbedElements,
  saveComposerDraftQuotes,
  saveComposerDraftReviewComments,
  saveComposerDraftText,
  settleComposerSubmission,
  subscribeGuidanceRestore,
  subscribeRestoredUnsentMessage,
  subscribeStagedComposerText,
  mergeStagedComposerText,
  takeComposerAttachmentSeed,
  takeComposerInputSourceSeed,
  takeComposerSkillSeed,
} from "../lib/composer-draft-store";
import type { ChatInputSourceV1 } from "../shared/chat-input-source";
import { textQuoteDelivery, type TextQuote, type TextQuoteInput } from "../lib/text-quote-delivery";
let textQuoteModulePromise: Promise<typeof import("../lib/text-quote")> | null = null;
function loadTextQuoteModule() {
  textQuoteModulePromise ??= import("../lib/text-quote");
  return textQuoteModulePromise;
}
const LazyQuoteChips = React.lazy(() =>
  import("./quote-chip").then((m) => ({ default: m.QuoteChips })),
);
import {
  COMPOSER_SLASH_PALETTE_ID,
  COMPOSER_SLASH_RETRY_ID,
  ComposerSlashPalette,
  ComposerSlashPalettePresence,
} from "./composer-slash-palette";
import type { SettingsSection } from "../shared/settings-section";
import {
  SLASH_COMMANDS,
  type SkillCatalogEntry,
  type SkillInvocationV1,
  type SkillSource,
} from "../shared/slash-commands";
import { ariaKeyShortcut, prettyAccelerator, type CommandId } from "../shared/keybindings";
import { filterForkTurnChoices, forkSummaryRows, forkTurnEligibility } from "../lib/chat-copy-view";
import { MAX_FORK_QUERY_CODE_UNITS, type ChatForkPosition } from "../shared/chat-copy-contract";
import {
  attachmentInlineBytesRemaining,
  attachmentSlotsRemaining,
  formatAttachmentSize,
  MAX_ATTACHMENTS_PER_MESSAGE,
} from "../shared/attachment-contract";
import { MAX_CHAT_MESSAGE_CONTENT_BYTES } from "../shared/chat-message-contract";
import { LOCAL_COMPOSER_SURFACES, type ComposerSurfaces } from "../lib/hosts/composer-surfaces";
import { CONNECT_PROVIDER_ACTION } from "../lib/provider-setup-copy";
import { escapeStopsGeneration } from "../lib/composer-type-focus";
import { isNoWorkspace, NO_WORKSPACE_LABEL } from "../lib/no-workspace";

import { useAppCapabilities } from "../lib/app-capabilities";
import { composerPrimaryAction, liveLauncher } from "../lib/live-launcher";
import {
  composerLiveLabel,
  pressComposerLive,
  useLiveLaunchState,
  useSettledPrimaryAction,
} from "./composer-live-button";
import { localComputerNoun } from "../shared/computer-noun";
import { isComposingKey } from "../lib/dismiss-key";

const CLIPBOARD_IMAGE_MIME_TYPES = new Set([
  "image/png",
  "image/jpeg",
  "image/gif",
  "image/webp",
  "image/bmp",
  "image/heic",
  "image/heif",
]);
const MAX_CLIPBOARD_IMAGE_BYTES = 8 * 1024 * 1024;
const NO_ELEMENT_CHIPS: readonly DesignChip[] = Object.freeze([]);

/** Palette commands that run the / command of the same name, so both stay one action. */
const PALETTE_SLASH_COMMANDS: Partial<Record<CommandId, string>> = {
  "chat.rename": "name",
  "chat.duplicate": "clone",
  "chat.export": "export",
  "chat.compact": "compact",
  "chat.fork": "fork",
  "chat.copyLatest": "copy",
  "chat.details": "session",
  "workspace.access": "access",
};

const SLASH_COMMANDS_BY_NAME = new Map(SLASH_COMMANDS.map((command) => [command.name, command]));

const EMPTY_RANKED_SLASH_RESULTS: ReturnType<typeof rankSlashResults> = {
  results: [],
  truncated: false,
};

const EMPTY_STRING_ARRAY: string[] = [];

interface ComposerProps {
  /** True when a provider + model are selected and a message can be sent. */
  ready: boolean;
  /** Actionable explanation for a disabled send state. */
  readinessMessage?: string;
  /** Offer a Connect provider action beside the readiness message. */
  readinessSettingsSection?: "providers";
  /** True once this chat has a persisted message. */
  hasMessages: boolean;
  /** Stable identifier used to select an empty-chat prompt. */
  chatId: string;
  /** Initial text for an explicitly seeded renderer-only chat draft. */
  initialText?: string;
  /** Overrides the prompt hint while the composer is ready (a Bot's "Message {name}"). */
  placeholder?: string;
  onSend: (
    text: string,
    attachments: Attachment[],
    skillInvocation?: SkillInvocationV1,
    /** `goal`: set this chat's keep-going goal once the message is saved, before its answer starts. */
    options?: {
      visualize?: boolean;
      btw?: boolean;
      goal?: string;
      grabbedElements?: GrabbedElementContextV1[];
      inputSource?: ChatInputSourceV1;
      hasDesignContext?: boolean;
    },
  ) => Promise<void>;
  onQueue?: ComposerProps["onSend"];
  onSteer?: ComposerProps["onSend"];
  queuedMessages?: React.ReactNode;
  hasQueuedMessages?: boolean;
  /**
   * An ordinary chat: with an empty draft, Send's place starts Aiden Live.
   * Bot, remote and feature chats leave it off, since Live can't use them.
   */
  offerLive?: boolean;
  /** Queue-owned compaction hold, retained across Composer remounts. */
  compactionHeld?: boolean;
  /** This fork's summary is pending or failed; sends queue until it settles. */
  forkSummaryHold?: "pending" | "failed";
  onStop: () => void;
  isGenerating: boolean;
  canStopGeneration?: boolean;
  /** Stop has been requested; no busy Queue or Steer may be admitted until it settles. */
  stoppingGeneration?: boolean;
  /** Blocks both click and Enter submission while a model-scoped option is being saved. */
  configurationBusy?: boolean;
  /** New-agent drafts cannot accept edits while their first message commits. */
  freezeWhileSending?: boolean;
  /** Survives navigating away and reopening a draft whose commit is pending. */
  firstMessageSaving?: boolean;
  /** Replaces "Sending…" while the first message waits on something else (a worktree choice). */
  firstSendStatus?: string;
  inputRef?: React.RefObject<HTMLTextAreaElement | null>;
  workspace?: Workspace;
  /** Current git branch of the workspace folder, or undefined if not a repo. */
  gitBranch?: string;
  gitDetached?: boolean;
  gitUnborn?: boolean;
  /** The workspace's Git status read: change count, upstream and remote for the context-bar chips. */
  gitStatus?: GitInfo;
  onOpenFolder?: () => void;
  /** Saves a choice from the approvals chip as a workspace patch. */
  onChangeApprovals?: (patch: ComposerApprovalsPatch) => void | Promise<void>;
  workspacePickerEnabled?: boolean;
  workspaces?: Workspace[];
  onSelectWorkspace?: (workspaceId: string) => Promise<void>;
  onCreateScratchWorkspace?: () => Promise<void>;
  /** Workspace menu's No workspace: the draft joins the Chats group (global settings, hidden folder). */
  onChooseNoWorkspace?: () => Promise<void>;
  /** Workspace menu's Open folder…: native picker, then move the draft there. */
  onOpenFolderAsWorkspace?: () => Promise<void>;
  /** Opens the draft's workspace menu from outside (the headline name, the palette's Clone row). */
  workspaceMenuRequest?: WorkspaceMenuRequest;
  onCreateGitWorktree?: (branchName: string) => Promise<void>;
  /** Drafts: Work in and New worktree settings for the branch menu. */
  draftGit?: GitBranchPickerDraft;
  /** Drafts: `/worktree [name]` chooses New worktree instead of creating one now. */
  onDraftNewWorktree?: (branchName?: string) => Promise<void>;
  onGitOperationBusyChange?: (busy: boolean) => void;
  gitOperationBusy?: boolean;
  workspaceChangeBlockedReason?: string;
  gitWorktreeDescription?: string;
  gitMutationBlockedReason?: string;
  /** Whether the selected model accepts image input. */
  visionSupported?: boolean;
  /** Whether the selected model accepts native PDF document input. */
  pdfSupported?: boolean;
  /** The model picker element, rendered in the input row. */
  modelPicker?: React.ReactNode;
  /** Native model reasoning effort control, rendered only for supported models. */
  thinkingControl?: React.ReactNode;
  /** Next-request context-pressure indicator, rendered next to the model picker. */
  contextMeter?: React.ReactNode;
  /**
   * This chat's context reading without the draft, when the surface compacts
   * on return to an expired prompt cache. Null while it loads.
   */
  contextHistoryPressure?: ChatContextPressureV1 | null;
  /** Draft text/attachment changes so ambient projections (context pressure) can refresh. */
  onDraftChange?: (
    text: string,
    attachments: Attachment[],
    grabbedElements?: GrabbedElementContextV1[],
    hasExtraDraft?: boolean,
  ) => void;
  currentChatTitle?: string;
  latestAssistantResponse?: string;
  slashNavigationBlockedReason?: string;
  slashSessionBlockedReason?: string;
  sideQuestionBlockedReason?: string;
  onOpenSettings?: (section?: SettingsSection) => void;
  onRenameChat?: (title: string) => void | Promise<void>;
  onOpenReview?: () => void;
  sessionChat?: Chat;
  authenticatedProviders?: Array<{ id: string; label: string; detail: string }>;
  onCloneChat?: () => Promise<void>;
  /** `after` keeps the reply; `before` cuts ahead of a prompt and pre-fills it for editing. */
  onForkChat?: (messageId: string, position: ChatForkPosition) => Promise<void>;
  /** Open the pane's "Fork with summary" confirmation for a turn. */
  onForkWithSummary?: (messageId: string, position: ChatForkPosition) => void;
  onExportChat?: () => Promise<"saved" | "cancelled">;
  onCompactChat?: (engine?: CompactionEngine) => Promise<
    | {
        compacted: true;
        engine?: CompactionEngine;
        durationMs?: number;
        tokensBefore?: number;
        estimatedTokensAfter?: number;
      }
    | {
        compacted: false;
        reason:
          | "already_compact"
          | "busy"
          | "archived"
          | "not_canonical"
          | "provider_unavailable"
          | "context_metadata_invalid"
          | "cancelled"
          | "compaction_failed";
      }
  >;
  onCancelCompact?: () => Promise<boolean>;
  onLogoutProvider?: (providerId: string) => Promise<{ remainingAuthenticated: boolean | null }>;
  slashPaletteBlocked?: boolean;
  slashActionBusy?: boolean;
  /** Affordances that act on this Mac; a remote chat turns them off. */
  surfaces?: ComposerSurfaces;
  /**
   * A remote chat's skills, read from its host. When set, `$` offers this
   * catalog instead of this Mac's, even while the slash palette is off.
   */
  hostSkills?: ComposerSkillCatalog;
  /** Which Mac a new chat will run on; omitted when no paired Mac can run it. */
  machinePicker?: React.ReactNode;
  /** The context bar for a chat whose project lives on another Mac. */
  remoteContext?: React.ReactNode;
  /**
   * Past user prompts paired with their replies (oldest → newest) for ↑ history.
   * When omitted, derived from `sessionChat.messages`.
   */
  historyEntries?: readonly ComposerHistoryEntry[];
}

/** A skill catalog the composer offers after `$`, scoped to one chat or project. */
export interface ComposerSkillCatalog {
  /** A selected skill stays valid only while this scope is unchanged. */
  scopeId: string;
  data?: SkillCatalogEntry[];
  isError: boolean;
  isFetching: boolean;
  isLoading: boolean;
  refetch(): unknown;
}
/**
 * A workspace patch from the approvals chip: a mode of its own, `null` to
 * follow Settings → Approvals, or (in a No workspace chat) Chat only.
 */
export interface ComposerApprovalsPatch {
  approvalMode?: ApprovalMode | null;
  permission?: "ask" | "none";
}

/** One choice in the approvals chip's menu. */
type ApprovalChoice = "settings" | ApprovalMode | "chat-only";

const APPROVAL_CHOICE_ICONS: Record<
  ApprovalChoice,
  { icon: React.ComponentType<{ className?: string }>; className: string }
> = {
  settings: { icon: SlidersHorizontal, className: "text-secondary" },
  auto: { icon: ShieldCheck, className: "text-secondary" },
  ask: { icon: ShieldQuestion, className: "text-secondary" },
  never: { icon: OctagonAlert, className: "text-support-warning" },
  "chat-only": { icon: Lock, className: "text-tertiary" },
};

function approvalChoicePatch(choice: ApprovalChoice, chatOnly: boolean): ComposerApprovalsPatch {
  if (choice === "chat-only") return { permission: "none" };
  // Leaving Chat only (a No workspace chat) turns folder work back on too.
  return {
    approvalMode: choice === "settings" ? null : choice,
    ...(chatOnly ? { permission: "ask" as const } : {}),
  };
}

function skillSourceLabel(source: SkillSource): string {
  if (source === "builtin") return "Built-in";
  return source === "configured" ? "Configured" : source === "workspace" ? "Workspace" : "Global";
}

function mergeFailedSendItems<T>(
  submitted: readonly T[],
  current: readonly T[],
  keyOf: (item: T) => string,
  max: number,
): T[] {
  if (submitted.length === 0) return [...current];
  if (current.length === 0) return [...submitted];
  const merged: T[] = [];
  const seen = new Set<string>();
  for (const item of [...submitted, ...current]) {
    const key = keyOf(item);
    if (seen.has(key)) continue;
    seen.add(key);
    merged.push(item);
    if (merged.length >= max) break;
  }
  return merged;
}

function mergeFailedSendGrabbedElements(
  submitted: readonly GrabbedElementContextV1[],
  current: readonly GrabbedElementContextV1[],
): GrabbedElementContextV1[] {
  return mergeFailedSendItems(
    submitted,
    current,
    grabbedElementDedupKey,
    MAX_GRABBED_ELEMENTS_PER_MESSAGE,
  );
}

function mergeFailedSendReviewComments(
  submitted: readonly ReviewCommentContext[],
  current: readonly ReviewCommentContext[],
): ReviewCommentContext[] {
  return mergeFailedSendItems(
    submitted,
    current,
    (comment) => comment.id,
    MAX_REVIEW_COMMENTS_PER_MESSAGE,
  );
}

interface ComposerDraftState {
  text: string;
  slashTracker: SlashSessionTracker;
}

type ComposerDraftAction =
  | { type: "update"; value: React.SetStateAction<string>; slashTracker?: SlashSessionTracker }
  | { type: "dismiss-slash" }
  | { type: "reset"; text: string };

function composerDraftReducer(
  state: ComposerDraftState,
  action: ComposerDraftAction,
): ComposerDraftState {
  if (action.type === "reset") {
    return {
      text: action.text,
      slashTracker: updateSlashSessionTracker({ epoch: 0, active: false }, action.text),
    };
  }
  if (action.type === "dismiss-slash") {
    return {
      ...state,
      slashTracker: {
        ...state.slashTracker,
        dismissedEpoch: state.slashTracker.epoch,
      },
    };
  }
  const text = typeof action.value === "function" ? action.value(state.text) : action.value;
  return {
    text,
    slashTracker: action.slashTracker ?? updateSlashSessionTracker(state.slashTracker, text),
  };
}

export const Composer = React.memo(function Composer({
  ready,
  readinessMessage,
  readinessSettingsSection,
  hasMessages,
  chatId,
  initialText = "",
  placeholder,
  onSend,
  onStop,
  onQueue,
  onSteer,
  queuedMessages,
  hasQueuedMessages = false,
  offerLive = false,
  compactionHeld = false,
  forkSummaryHold,
  isGenerating,
  canStopGeneration = isGenerating,
  stoppingGeneration = false,
  configurationBusy = false,
  freezeWhileSending = false,
  firstMessageSaving = false,
  firstSendStatus,
  inputRef,
  workspace,
  gitBranch,
  gitDetached,
  gitUnborn,
  gitStatus,
  onOpenFolder,
  onChangeApprovals,
  workspacePickerEnabled,
  workspaces = [],
  onSelectWorkspace,
  onCreateScratchWorkspace,
  onChooseNoWorkspace,
  onOpenFolderAsWorkspace,
  workspaceMenuRequest,
  onCreateGitWorktree,
  draftGit,
  onDraftNewWorktree,
  onGitOperationBusyChange,
  gitOperationBusy = false,
  workspaceChangeBlockedReason,
  gitWorktreeDescription = "Creates a separate workspace and keeps this checkout unchanged.",
  gitMutationBlockedReason,
  visionSupported,
  pdfSupported,
  modelPicker,
  thinkingControl,
  contextMeter,
  contextHistoryPressure,
  onDraftChange,
  currentChatTitle,
  latestAssistantResponse,
  slashNavigationBlockedReason,
  slashSessionBlockedReason,
  sideQuestionBlockedReason,
  onOpenSettings,
  onRenameChat,
  onOpenReview,
  sessionChat,
  authenticatedProviders = [],
  onCloneChat,
  onForkChat,
  onForkWithSummary,
  onExportChat,
  onCompactChat,
  onCancelCompact,
  onLogoutProvider,
  slashPaletteBlocked = false,
  slashActionBusy = false,
  surfaces = LOCAL_COMPOSER_SURFACES,
  hostSkills,
  machinePicker,
  remoteContext,
  historyEntries,
}: ComposerProps) {
  const { platform, designLive } = useAppCapabilities();
  const fallbackInputRef = React.useRef<HTMLTextAreaElement | null>(null);
  const resolvedInputRef = inputRef ?? fallbackInputRef;
  const restoredText = React.useMemo(
    () => initialText || loadComposerDraft(chatId).text,
    [chatId, initialText],
  );
  const [draft, dispatchDraft] = React.useReducer(composerDraftReducer, {
    text: restoredText,
    slashTracker: updateSlashSessionTracker({ epoch: 0, active: false }, restoredText),
  });
  const { text, slashTracker } = draft;
  const busyDefault = useAppearancePreference("busySendBehavior");
  const [busyChoice, setBusyMode] = React.useState<BusySendMode | null>(null);
  React.useEffect(() => {
    if (!isGenerating) setBusyMode(null);
  }, [isGenerating]);
  const draftRef = React.useRef(draft);
  React.useLayoutEffect(() => {
    draftRef.current = draft;
  }, [draft]);
  const firstSendPendingRef = React.useRef(false);
  const slashActionPendingRef = React.useRef(false);
  const sessionCommandBusyRef = React.useRef(false);
  const slashPaletteBlockedRef = React.useRef(slashPaletteBlocked);
  const slashInteractionRevisionRef = React.useRef(0);
  const textRevisionRef = React.useRef(0);
  const attachmentRevisionRef = React.useRef(0);
  const markSlashInteraction = React.useCallback(() => {
    slashInteractionRevisionRef.current += 1;
  }, []);
  const restoredInputSourceRef = React.useRef<ChatInputSourceV1 | undefined>(undefined);
  const setText = React.useCallback(
    (value: React.SetStateAction<string>, options?: { persist?: boolean }) => {
      const current = draftRef.current;
      const text = typeof value === "function" ? value(current.text) : value;
      restoredInputSourceRef.current = undefined;
      const slashTracker = updateSlashSessionTracker(current.slashTracker, text);
      draftRef.current = { text, slashTracker };
      slashInteractionRevisionRef.current += 1;
      textRevisionRef.current += 1;
      bumpComposerDraftRevision(chatId);
      dispatchDraft({ type: "update", value: text, slashTracker });
      if (options?.persist !== false) saveComposerDraftText(chatId, text);
    },
    [chatId],
  );
  // Typed drafts reach storage in batches; leaving this chat writes its last one now.
  React.useEffect(() => () => flushComposerDraft(chatId), [chatId]);
  const [historyState, setHistoryState] =
    React.useState<ComposerHistoryState>(CLOSED_COMPOSER_HISTORY);
  const historyStateRef = React.useRef<ComposerHistoryState>(CLOSED_COMPOSER_HISTORY);
  const historyCaretRafRef = React.useRef<number | null>(null);
  const cancelHistoryCaretRaf = React.useCallback(() => {
    if (historyCaretRafRef.current !== null) {
      cancelAnimationFrame(historyCaretRafRef.current);
      historyCaretRafRef.current = null;
    }
  }, []);
  React.useEffect(() => cancelHistoryCaretRaf, [cancelHistoryCaretRaf]);
  const updateHistoryState = React.useCallback((next: ComposerHistoryState) => {
    historyStateRef.current = next;
    setHistoryState(next);
  }, []);
  const closeHistoryForExternalUpdate = React.useCallback((): string | null => {
    if (!historyStateRef.current.open) return null;
    cancelHistoryCaretRaf();
    const restored = historyStateRef.current.savedDraft;
    updateHistoryState(CLOSED_COMPOSER_HISTORY);
    return restored;
  }, [cancelHistoryCaretRaf, updateHistoryState]);
  // The `@` whose picker Escape or a blur closed; typing on in that token keeps it closed.
  const [mentionDismissedAt, setMentionDismissedAt] = React.useState<number | null>(null);
  React.useEffect(
    () =>
      subscribeStagedComposerText(chatId, (staged, { notice, once }) => {
        const base = closeHistoryForExternalUpdate();
        setText((current) => mergeStagedComposerText(base ?? current, staged, once));
        const message = notice === undefined ? "A visual added a follow-up to your draft." : notice;
        if (message) toast.info(message);
      }),
    [chatId, closeHistoryForExternalUpdate, setText],
  );
  React.useEffect(
    () =>
      subscribeGuidanceRestore(chatId, (guidance) => {
        const base = closeHistoryForExternalUpdate();
        setText((draft) => {
          const current = base ?? draft;
          return mergeRestoredGuidance(current, guidance);
        });
        toast.info("The response ended before Aiden read your guidance. It's back in your draft.");
      }),
    [chatId, closeHistoryForExternalUpdate, setText],
  );
  const dismissSlash = React.useCallback(() => {
    slashInteractionRevisionRef.current += 1;
    dispatchDraft({ type: "dismiss-slash" });
  }, []);
  const dismissActiveTriggersFor = React.useCallback(
    (nextText: string, caret: number) => {
      dismissSlash();
      const trigger = findMentionTrigger(nextText, caret);
      if (trigger) setMentionDismissedAt(trigger.start);
    },
    [dismissSlash],
  );
  const [attachments, setAttachments] = React.useState<Attachment[]>([]);
  const [grabbedElements, setGrabbedElements] = React.useState<GrabbedElementContextV1[]>(() =>
    loadComposerDraftGrabbedElements(chatId),
  );
  const [reviewComments, setReviewComments] = React.useState<ReviewCommentContext[]>(() =>
    loadComposerDraftReviewComments(chatId),
  );
  const [quotes, setQuotes] = React.useState<TextQuote[]>(() => loadComposerDraftQuotes(chatId));
  // `@` mentions picked into chips above the text; send writes them first, as `@path`.
  const [mentions, setMentions] = React.useState<ComposerMention[]>([]);
  const attachmentsRef = React.useRef<Attachment[]>([]);
  const grabbedElementsRef = React.useRef<GrabbedElementContextV1[]>(grabbedElements);
  const grabbedElementsRevisionRef = React.useRef(0);
  const reviewCommentsRef = React.useRef<ReviewCommentContext[]>(reviewComments);
  const reviewCommentsRevisionRef = React.useRef(0);
  const quotesRef = React.useRef<TextQuote[]>(quotes);
  const quotesRevisionRef = React.useRef(0);
  const updateAttachments = React.useCallback((value: React.SetStateAction<Attachment[]>) => {
    const next = typeof value === "function" ? value(attachmentsRef.current) : value;
    attachmentsRef.current = next;
    setAttachments(next);
  }, []);
  const updateGrabbedElements = React.useCallback(
    (
      value: React.SetStateAction<GrabbedElementContextV1[]>,
      thumbnails?: readonly Attachment[],
    ) => {
      const next = typeof value === "function" ? value(grabbedElementsRef.current) : value;
      grabbedElementsRef.current = next;
      setGrabbedElements(next);
      saveComposerDraftGrabbedElements(chatId, next, thumbnails ?? attachmentsRef.current);
    },
    [chatId],
  );
  const updateReviewComments = React.useCallback(
    (value: React.SetStateAction<ReviewCommentContext[]>) => {
      const next = typeof value === "function" ? value(reviewCommentsRef.current) : value;
      reviewCommentsRef.current = next;
      setReviewComments(next);
      saveComposerDraftReviewComments(chatId, next);
    },
    [chatId],
  );
  const updateQuotes = React.useCallback(
    (value: React.SetStateAction<TextQuote[]>) => {
      const next = typeof value === "function" ? value(quotesRef.current) : value;
      quotesRef.current = next;
      setQuotes(next);
      saveComposerDraftQuotes(chatId, next);
    },
    [chatId],
  );
  const visibleAttachments = React.useMemo(
    () => withoutGrabbedElementThumbnails(attachments),
    [attachments],
  );
  const [skillSelection, dispatchSkillSelection] = React.useReducer(selectedSkillComposerReducer, {
    selected: undefined,
    revision: 0,
  });
  const selectedSkill = skillSelection.selected;
  // check-aiden-rules: allow no-unreasoned-state-sync consumes one-shot external draft-store attachment, skill, and input-source seeds when opening a chat
  React.useEffect(() => {
    const seed = takeComposerAttachmentSeed(chatId) ?? [];
    const savedThumbnails = loadComposerDraftGrabbedThumbnails(chatId);
    const seedIds = new Set(seed.map((attachment) => attachment.id));
    const merged = [
      ...seed,
      ...savedThumbnails.filter((attachment) => !seedIds.has(attachment.id)),
    ];
    if (merged.length > 0) {
      updateAttachments(merged);
      if (grabbedElementsRef.current.length > 0) {
        saveComposerDraftGrabbedElements(chatId, grabbedElementsRef.current, merged);
      }
    }
    const skillSeed = takeComposerSkillSeed(chatId);
    if (skillSeed) {
      dispatchSkillSelection({ type: "restore", selected: skillSeed });
    }
    restoredInputSourceRef.current = takeComposerInputSourceSeed(chatId);
  }, [chatId, updateAttachments]);
  // An unsent message handed back after this composer opened (a cancelled
  // worktree send or early-stop take-back): its text, attachments, grabbed
  // elements, selected skill, and input source.
  React.useEffect(
    () =>
      subscribeRestoredUnsentMessage(chatId, (restored) => {
        const base = closeHistoryForExternalUpdate();
        const hadExistingDraft = Boolean(
          (base ?? draftRef.current.text).trim() ||
          attachmentsRef.current.length > 0 ||
          grabbedElementsRef.current.length > 0 ||
          reviewCommentsRef.current.length > 0,
        );
        setText((current) => failedSendDraft(restored.text, base ?? current));
        flushComposerDraft(chatId);
        let nextAttachments = attachmentsRef.current;
        if (restored.attachments.length > 0) {
          attachmentRevisionRef.current += 1;
          bumpComposerDraftRevision(chatId);
          nextAttachments = failedSendAttachments(restored.attachments, attachmentsRef.current);
          updateAttachments(nextAttachments);
        }
        if (restored.grabbedElements && restored.grabbedElements.length > 0) {
          grabbedElementsRevisionRef.current += 1;
          bumpComposerDraftRevision(chatId);
          updateGrabbedElements(
            (current) => mergeFailedSendGrabbedElements(restored.grabbedElements!, current),
            nextAttachments,
          );
        }
        if (restored.reviewComments && restored.reviewComments.length > 0) {
          reviewCommentsRevisionRef.current += 1;
          bumpComposerDraftRevision(chatId);
          updateReviewComments((current) =>
            mergeFailedSendReviewComments(restored.reviewComments!, current),
          );
        }
        if (restored.selectedSkill) {
          bumpComposerDraftRevision(chatId);
          dispatchSkillSelection({ type: "restore", selected: restored.selectedSkill });
        }
        if (restored.inputSource && !hadExistingDraft) {
          restoredInputSourceRef.current = restored.inputSource;
        }
      }),
    [
      chatId,
      closeHistoryForExternalUpdate,
      setText,
      updateAttachments,
      updateGrabbedElements,
      updateReviewComments,
    ],
  );
  // Ambient projections (context pressure) follow the draft on a quiet cadence.
  const onDraftChangeRef = React.useRef(onDraftChange);
  React.useLayoutEffect(() => {
    onDraftChangeRef.current = onDraftChange;
  }, [onDraftChange]);
  const steerEligible =
    Boolean(onSteer) &&
    attachments.length === 0 &&
    grabbedElements.length === 0 &&
    reviewComments.length === 0 &&
    !selectedSkill;
  const busyMode = effectiveBusySendMode(busyChoice ?? busyDefault, steerEligible);
  // A blocked send explains itself beside the composer, not in a toast, and the
  // hint lasts only while the draft, attachments, grabbed elements, review comments, skill, and send mode are unchanged.
  const [blockedSend, setBlockedSend] = React.useState<{
    reason: string;
    text: string;
    attachments: Attachment[];
    grabbedElements: GrabbedElementContextV1[];
    reviewComments: ReviewCommentContext[];
    quotes: TextQuote[];
    skill: typeof selectedSkill;
    busyMode: typeof busyMode;
    generating: boolean;
    busy: boolean;
  } | null>(null);
  const [attaching, setAttaching] = React.useState(false);
  const [attachmentStatus, setAttachmentStatus] = React.useState("");
  const [fileDragActive, setFileDragActive] = React.useState(false);
  React.useLayoutEffect(() => {
    const available = () => {
      const input = inputRef?.current;
      return Boolean(
        input?.isConnected &&
        !input.disabled &&
        !input.readOnly &&
        input.getClientRects().length &&
        !input.closest('[aria-hidden="true"], [inert]'),
      );
    };
    const receiveTextQuote = (input: TextQuoteInput) => {
      if (
        firstSendPendingRef.current ||
        sendPendingRef.current ||
        !available() ||
        !input.text.trim()
      ) {
        return false;
      }
      const sourceChatEpoch = chatEpochRef.current;
      void loadTextQuoteModule().then(
        ({ materializeTextQuoteDraft, MAX_QUOTES_PER_MESSAGE, quoteSourceLabel }) => {
          if (chatEpochRef.current !== sourceChatEpoch) return;
          const result = materializeTextQuoteDraft(input, quotesRef.current, crypto.randomUUID());
          if (!result.accepted) {
            if (result.reason === "empty") return;
            const message =
              result.reason === "limit"
                ? `Up to ${MAX_QUOTES_PER_MESSAGE} quotes per message.`
                : "This message has reached the quoted text size limit.";
            setAttachmentStatus(message);
            toast.info(message);
            return;
          }
          if (!result.duplicate) {
            quotesRevisionRef.current += 1;
            updateQuotes(result.quotes);
          }
          const sourceLabel = quoteSourceLabel(result.quote.source);
          setAttachmentStatus(
            result.duplicate
              ? `Quote from ${sourceLabel} is already attached.`
              : result.quote.truncated
                ? `Added truncated quote from ${sourceLabel} to this message.`
                : `Added quote from ${sourceLabel} to this message.`,
          );
          inputRef?.current?.focus({ preventScroll: true });
        },
      );
      return true;
    };
    return textQuoteDelivery.register({
      workspaceId: workspace?.id,
      chatId,
      available,
      receive: receiveTextQuote,
    });
  }, [chatId, inputRef, updateQuotes, workspace?.id]);
  React.useLayoutEffect(() => {
    if (!workspace?.id) return;
    const available = () => {
      const input = inputRef?.current;
      return Boolean(
        input?.isConnected &&
        !input.disabled &&
        !input.readOnly &&
        input.getClientRects().length &&
        !input.closest('[aria-hidden="true"], [inert]'),
      );
    };
    const receive = (annotation: BrowserAnnotation) => {
      if (firstSendPendingRef.current || sendPendingRef.current || !available()) return false;
      const result = browserAnnotationAttachments(
        annotation,
        attachmentsRef.current,
        visionSupported !== false,
        crypto.randomUUID(),
      );
      const comment = annotation.comment.trim();
      const fallback = result.attachments.some((item) => item.kind === "text")
        ? ""
        : browserAnnotationContext(annotation);
      const addition = [comment || "Use this browser annotation as context.", fallback]
        .filter(Boolean)
        .join("\n\n");
      const base = closeHistoryForExternalUpdate();
      setText((current) => [(base ?? current).trimEnd(), addition].filter(Boolean).join("\n\n"));
      if (result.attachments.length) {
        attachmentRevisionRef.current += 1;
        bumpComposerDraftRevision(chatId);
        updateAttachments((current) => [...current, ...result.attachments]);
      }
      setAttachmentStatus(
        result.imageSkipped
          ? "Browser context added. The screenshot was skipped because of model support or attachment limits."
          : "Browser annotation added to this message.",
      );
      inputRef?.current?.focus({ preventScroll: true });
      return true;
    };
    const receiveTerminalContext = (selection: TerminalContextSelection) => {
      if (firstSendPendingRef.current || sendPendingRef.current || !available()) return false;
      const attachment = terminalContextAttachment(
        selection,
        attachmentsRef.current,
        crypto.randomUUID(),
      );
      if (!attachment) return false;
      attachmentRevisionRef.current += 1;
      bumpComposerDraftRevision(chatId);
      updateAttachments((current) => [...current, attachment]);
      setAttachmentStatus("Terminal selection added to this message.");
      inputRef?.current?.focus({ preventScroll: true });
      return true;
    };
    const receiveGrabbedElement = (capture: GrabbedElementCapture) => {
      if (firstSendPendingRef.current || sendPendingRef.current || !available()) return false;
      const result = materializeGrabbedElementDraft(
        capture,
        grabbedElementsRef.current,
        attachmentsRef.current,
      );
      if (!result.accepted) {
        const message =
          result.reason === "limit"
            ? `Up to ${MAX_GRABBED_ELEMENTS_PER_MESSAGE} browser elements per message.`
            : "This message has reached the browser element data limit.";
        setAttachmentStatus(message);
        toast.info(message);
        return true;
      }
      grabbedElementsRevisionRef.current += 1;
      attachmentRevisionRef.current += 1;
      bumpComposerDraftRevision(chatId);
      updateAttachments(result.attachments);
      updateGrabbedElements(result.elements, result.attachments);
      setAttachmentStatus(
        result.replaced
          ? `Updated ${result.element.label} in this message.`
          : result.thumbnailSkipped
            ? `Added ${result.element.label} without a screenshot because of attachment limits.`
            : `Added ${result.element.label} to this message.`,
      );
      if (!capture.keepActive) {
        inputRef?.current?.focus({ preventScroll: true });
      }
      return true;
    };
    const receiveReviewComment = (comment: ReviewCommentContext) => {
      if (firstSendPendingRef.current || sendPendingRef.current || !available()) return false;
      const result = materializeReviewCommentDraft(comment, reviewCommentsRef.current);
      if (!result.accepted) {
        const message =
          result.reason === "limit"
            ? `Up to ${MAX_REVIEW_COMMENTS_PER_MESSAGE} review comments per message.`
            : "This message has reached the review comment size limit.";
        setAttachmentStatus(message);
        toast.info(message);
        return true;
      }
      reviewCommentsRevisionRef.current += 1;
      bumpComposerDraftRevision(chatId);
      updateReviewComments(result.comments);
      setAttachmentStatus(
        `Added review comment for ${reviewCommentFileName(comment.filePath)} ${comment.rangeLabel}.`,
      );
      return true;
    };
    const registerDelivery = <T,>(
      registry: {
        register: (target: {
          workspaceId: string;
          chatId: string;
          available: () => boolean;
          receive: (item: T) => boolean;
        }) => () => void;
      },
      onReceive: (item: T) => boolean,
    ) => registry.register({ workspaceId: workspace.id, chatId, available, receive: onReceive });
    const unregisters = [
      registerDelivery(browserAnnotationDelivery, receive),
      registerDelivery(browserElementGrabDelivery, receiveGrabbedElement),
      registerDelivery(terminalContextDelivery, receiveTerminalContext),
      registerDelivery(reviewCommentDelivery, receiveReviewComment),
      browserApi.onEvent((event) => {
        if (event.type === "annotation" && event.workspaceId === workspace.id)
          receive(event.annotation);
      }),
    ];
    return () => {
      for (const cleanup of unregisters) cleanup();
    };
  }, [
    workspace?.id,
    chatId,
    inputRef,
    visionSupported,
    closeHistoryForExternalUpdate,
    setText,
    updateAttachments,
    updateGrabbedElements,
    updateReviewComments,
  ]);
  const attachmentOperationRef = React.useRef(new ComposerAttachmentOperation());
  const attachmentVisionRef = React.useRef(visionSupported);
  React.useLayoutEffect(() => {
    attachmentVisionRef.current = visionSupported;
  }, [visionSupported]);
  React.useLayoutEffect(() => {
    const operation = attachmentOperationRef.current;
    return () => operation.cancel();
  }, [chatId]);
  const attachmentDescriptionId = React.useId();
  const sendBlockedId = React.useId();
  const [sending, setSending] = React.useState(false);
  const sendPendingRef = React.useRef(false);
  /** Set while a send's design comments are being marked sent, before the send itself claims `sendPendingRef`. */
  const commentSendPendingRef = React.useRef(false);
  const firstSendPending = firstMessageSaving || (freezeWhileSending && sending);
  React.useInsertionEffect(() => {
    firstSendPendingRef.current = firstSendPending;
  }, [firstSendPending]);
  const [permissionSaving, setPermissionSaving] = React.useState(false);
  const [permissionMenuState, setPermissionMenuOpen] = React.useState(false);
  const permissionOptionsId = React.useId();
  const permissionControlRef = React.useRef<HTMLButtonElement>(null);
  const [renameDialogOpen, setRenameDialogOpen] = React.useState(false);
  const [renameTitle, setRenameTitle] = React.useState("");
  const [renaming, setRenaming] = React.useState(false);
  const [forkDialogOpen, setForkDialogOpen] = React.useState(false);
  const [forkQuery, setForkQuery] = React.useState("");
  const [sessionDialogOpen, setSessionDialogOpen] = React.useState(false);
  const [logoutChooserOpen, setLogoutChooserOpen] = React.useState(false);
  const [logoutConfirmOpen, setLogoutConfirmOpen] = React.useState(false);
  const [logoutProvider, setLogoutProvider] = React.useState<{
    id: string;
    label: string;
    detail: string;
  }>();
  const [sessionCommandStatus, setSessionCommandStatus] = React.useState<string | null>(null);
  const sessionCommandBusy = sessionCommandStatus !== null;
  const [compactionBusy, setCompactionBusy] = React.useState(false);
  const compactionActive = compactionBusy || compactionHeld;
  // Manual compaction keeps the draft editable when the chat can queue:
  // submissions wait behind compaction instead of locking the composer.
  const queueDuringCompaction = compactionActive && Boolean(onQueue);
  // A fork's sends wait for its summary the same way, in the queue.
  const queueForForkSummary = Boolean(forkSummaryHold) && Boolean(onQueue);
  const queueing = hasQueuedMessages || queueDuringCompaction || queueForForkSummary;
  const composerInputLocked = sessionCommandBusy && !queueDuringCompaction;
  const [worktreeRequest, setWorktreeRequest] = React.useState(0);
  const [selection, setSelection] = React.useState({ start: 0, end: 0 });
  const selectionRef = React.useRef({ start: 0, end: 0 });
  const [composing, setComposing] = React.useState(false);
  const [activeSlashId, setActiveSlashId] = React.useState<string>();
  const updateSelection = React.useCallback(
    (next: { start: number; end: number }, options?: { forceState?: boolean }) => {
      const prev = selectionRef.current;
      const unchanged = prev.start === next.start && prev.end === next.end;
      if (!unchanged) {
        selectionRef.current = next;
        markSlashInteraction();
      }
      const { text: currentText, slashTracker: currentTracker } = draftRef.current;
      const shouldUpdateState =
        options?.forceState ||
        (currentTracker.active && currentTracker.dismissedEpoch !== currentTracker.epoch) ||
        currentText.includes("@") ||
        currentText.includes("＠") ||
        dictationAnchorRef.current !== null;
      if (!shouldUpdateState) return;
      setSelection((current) =>
        current.start === next.start && current.end === next.end ? current : next,
      );
    },
    [markSlashInteraction],
  );
  React.useLayoutEffect(
    () => () => {
      slashInteractionRevisionRef.current += 1;
    },
    [],
  );
  const commandSystem = useCommandActions();
  const submissionAllowed =
    composerSubmissionAllowed({
      ready,
      isGenerating: isGenerating && !onQueue,
      sending,
      permissionSaving,
      gitOperationBusy,
      attaching,
    }) &&
    !configurationBusy &&
    !firstMessageSaving &&
    !composerInputLocked &&
    !(isGenerating && stoppingGeneration);
  const settings = useSettings();
  const liveChatAccess = aidenLivePreferences(settings.data).chatAccess;
  const providers = useProviders();
  const usableModel = (providers.data ?? []).some(isUsable);
  const globalApprovalMode = effectiveApprovalMode(settings.data, usableModel);
  const approvalPolicy = workspaceApprovalPolicy(workspace, globalApprovalMode);
  // A workspace that follows Settings → Approvals shows no chip; people
  // customize it in Workspace settings. Chat only stays visible so the person
  // can see why tools are off. A No workspace chat has no Workspace settings,
  // so its chip always shows.
  const approvalsChipShown =
    Boolean(workspace) &&
    (isNoWorkspace(workspace) || approvalPolicy.customized || approvalPolicy.chatOnly);
  const workspaceSettingsId = workspace && !isNoWorkspace(workspace) ? workspace.id : undefined;
  // A choice that hides the chip (Use Settings) also closes its menu.
  const permissionMenuOpen = permissionMenuState && approvalsChipShown;
  const permissionMenuContainerRef = React.useRef<HTMLDivElement>(null);
  const permissionFocusRafRef = React.useRef<number | null>(null);
  const cancelPermissionFocusRaf = React.useCallback(() => {
    if (permissionFocusRafRef.current !== null) {
      cancelAnimationFrame(permissionFocusRafRef.current);
      permissionFocusRafRef.current = null;
    }
  }, []);
  React.useEffect(() => {
    return () => {
      cancelPermissionFocusRaf();
    };
  }, [cancelPermissionFocusRaf]);
  React.useEffect(() => {
    if (!permissionMenuOpen) return;
    const handleOutsidePointerDown = (event: PointerEvent) => {
      if (
        permissionMenuContainerRef.current &&
        event.target instanceof Node &&
        !permissionMenuContainerRef.current.contains(event.target)
      ) {
        cancelPermissionFocusRaf();
        setPermissionMenuOpen(false);
      }
    };
    window.addEventListener("pointerdown", handleOutsidePointerDown, true);
    return () => window.removeEventListener("pointerdown", handleOutsidePointerDown, true);
  }, [cancelPermissionFocusRaf, permissionMenuOpen]);
  useLayer(permissionMenuOpen, "popover", {
    name: "composer-approvals",
    onEscape: (event) => {
      event.preventDefault();
      cancelPermissionFocusRaf();
      setPermissionMenuOpen(false);
      inputRef?.current?.focus();
    },
  });
  // Design comments waiting to go to Aiden; they go with the next send.
  const commentTray = useDesignCommentTray(chatId);
  // /design is offered only where this chat's design mode can be switched.
  const designControls = useDesignModeControls(chatId);
  // The elements the person pointed at (S123). They count, show and send only
  // while live apps are enabled (not `AIDEN_DESIGN_LIVE=0`) and this chat's
  // design mode is on, so an off still in flight hides them, and a failed off
  // shows them again (S145).
  const storedElementChips = useDesignElementChips(chatId);
  const elementChipsLive = designLive && designControls?.on === true;
  const elementChips = elementChipsLive ? storedElementChips : NO_ELEMENT_CHIPS;
  const designDraftStateRef = React.useRef<{
    chatId: string;
    hasCommentTray: boolean;
    elementChipCount: number;
  } | null>(null);
  React.useEffect(() => {
    const hasCommentTray = commentTray !== null;
    const elementChipCount = elementChips.length;
    const prev = designDraftStateRef.current;
    if (
      prev &&
      prev.chatId === chatId &&
      (prev.hasCommentTray !== hasCommentTray || prev.elementChipCount !== elementChipCount)
    ) {
      bumpComposerDraftRevision(chatId);
    }
    designDraftStateRef.current = { chatId, hasCommentTray, elementChipCount };
  }, [chatId, commentTray, elementChips.length]);
  React.useEffect(() => {
    onDraftChangeRef.current?.(
      text,
      attachments,
      grabbedElements,
      mentions.length > 0 ||
        reviewComments.length > 0 ||
        Boolean(selectedSkill) ||
        commentTray !== null ||
        elementChips.length > 0,
    );
  }, [
    text,
    attachments,
    grabbedElements,
    reviewComments,
    mentions,
    selectedSkill,
    commentTray,
    elementChips,
  ]);
  const workspaceIdForChips = workspace?.id;
  React.useLayoutEffect(() => {
    noteDesignElementChipsWorkspace(chatId, workspaceIdForChips);
  }, [chatId, workspaceIdForChips]);
  // Read at transcript time so dictionary edits apply to an in-flight recording.
  const dictationDictionaryRef = React.useRef<unknown>(undefined);
  React.useInsertionEffect(() => {
    dictationDictionaryRef.current = settings.data?.dictationDictionary;
  }, [settings.data?.dictationDictionary]);
  /**
   * Where dictation lands, fixed when recording starts. Live words show at this
   * spot in a read-only draft until the final text replaces them.
   */
  const [dictationAnchor, setDictationAnchor] = React.useState<{
    start: number;
    end: number;
  } | null>(null);
  const dictationAnchorRef = React.useRef(dictationAnchor);
  React.useInsertionEffect(() => {
    dictationAnchorRef.current = dictationAnchor;
  }, [dictationAnchor]);
  const insertDictation = React.useCallback(
    (transcript: string) => {
      const input = inputRef?.current;
      const anchor = dictationAnchorRef.current;
      // Take the live words out of the textarea first, so the insert edits the real draft.
      if (anchor) flushSync(() => setDictationAnchor(null));
      const selection =
        anchor ?? (input ? { start: input.selectionStart, end: input.selectionEnd } : null);
      const active = document.activeElement;
      const typingElsewhere =
        active instanceof HTMLElement &&
        active !== input &&
        (active instanceof HTMLInputElement ||
          active instanceof HTMLTextAreaElement ||
          active.isContentEditable);
      if (input?.isConnected && !input.readOnly && !input.disabled && !typingElsewhere) {
        const insertion = dictationInsertion(input.value, selection, transcript);
        input.focus({ preventScroll: true });
        input.setSelectionRange(insertion.start, insertion.end);
        // A native insert lands on the textarea's undo stack, so ⌘Z takes the dictation back out.
        if (document.execCommand("insertText", false, insertion.insert)) {
          input.setSelectionRange(insertion.caret, insertion.caret);
          updateSelection({ start: insertion.caret, end: insertion.caret });
          return;
        }
      }
      setText((current) => dictationInsertion(current, selection, transcript).text);
    },
    [inputRef, setText, updateSelection],
  );
  const voice = useVoiceRecorder(
    (heard) => {
      const transcript = applyDictationDictionary(
        heard,
        parseDictationDictionary(dictationDictionaryRef.current),
      );
      if (!firstSendPendingRef.current) insertDictation(transcript);
    },
    { model: settings.data?.voiceModel, resetKey: chatId },
  );
  // check-aiden-rules: allow no-unreasoned-state-sync reads DOM textarea selectionStart/selectionEnd when voice dictation begins
  React.useLayoutEffect(() => {
    if (!voice.recording) return;
    const input = inputRef?.current;
    setDictationAnchor(
      (current) =>
        current ??
        (input ? { start: input.selectionStart, end: input.selectionEnd } : selectionRef.current),
    );
  }, [inputRef, voice.recording]);
  React.useEffect(() => {
    if (!voice.recording && !voice.transcribing) setDictationAnchor(null);
  }, [voice.recording, voice.transcribing]);
  const liveDictation = [voice.liveTranscript.committed, voice.liveTranscript.tentative]
    .filter(Boolean)
    .join(" ");
  const dictationPreviewing =
    dictationAnchor !== null &&
    liveDictation.length > 0 &&
    !firstSendPending &&
    (voice.recording || voice.transcribing);
  const composerValue = dictationPreviewing
    ? dictationInsertion(text, dictationAnchor, liveDictation).text
    : text;

  // With an empty draft, Send's place starts Aiden Live; anything to send,
  // a running turn or dictation keeps Send (or Stop).
  const liveLaunch = useLiveLaunchState();
  const primaryAction = useSettledPrimaryAction(
    composerPrimaryAction({
      liveOffered: offerLive && liveLaunch.offered,
      liveSessionActive: liveLaunch.sessionActive,
      draftHasContent:
        text.trim().length > 0 ||
        attachments.length > 0 ||
        grabbedElements.length > 0 ||
        reviewComments.length > 0 ||
        quotes.length > 0 ||
        attaching ||
        commentTray !== null ||
        elementChips.length > 0 ||
        Boolean(selectedSkill) ||
        dictationPreviewing,
      running: isGenerating || sending || firstSendPending,
      dictating: voice.recording || voice.transcribing,
    }),
  );
  // Live and dictation never listen at once: starting Live (from here, the
  // shortcut or /assistant) finishes a recording first, keeping its words,
  // cancels one still opening the microphone, and waits for the release.
  const { releaseMicrophone } = voice;
  React.useEffect(() => liveLauncher.onBeforeStart(() => releaseMicrophone()), [releaseMicrophone]);

  React.useLayoutEffect(() => {
    slashPaletteBlockedRef.current = slashPaletteBlocked;
    if (slashPaletteBlocked) dismissSlash();
  }, [dismissSlash, slashPaletteBlocked]);

  const forkEligibility = React.useMemo(() => {
    if (!sessionChat) return { turns: [], cloneBlocked: false };
    // A Bot has one canonical chat, so its forks may only keep a reply.
    return forkTurnEligibility(sessionChat.messages, { editInFork: !sessionChat.botId });
  }, [sessionChat]);
  const completedForkTurns = forkEligibility.turns;
  const forkableUserIds = React.useMemo(() => {
    if (!onForkChat || !sessionChat) return undefined;
    const ids = new Set<string>();
    for (const turn of completedForkTurns) {
      if (turn.userMessageId) ids.add(turn.userMessageId);
    }
    return ids;
  }, [completedForkTurns, onForkChat, sessionChat]);
  const effectiveHistoryEntries = React.useMemo(
    () =>
      historyEntries ??
      (sessionChat ? composerHistoryFromMessages(sessionChat.messages, forkableUserIds) : []),
    [forkableUserIds, historyEntries, sessionChat],
  );
  const reconciledHistory = React.useMemo(
    () => reconcileComposerHistory(effectiveHistoryEntries, historyState),
    [effectiveHistoryEntries, historyState],
  );
  React.useLayoutEffect(() => {
    historyStateRef.current = reconciledHistory;
  }, [reconciledHistory]);
  const historyOpen = reconciledHistory.open;
  const activeHistoryIndex = resolveComposerHistoryIndex(
    effectiveHistoryEntries,
    reconciledHistory,
  );
  const activeHistoryEntry =
    activeHistoryIndex >= 0 ? effectiveHistoryEntries[activeHistoryIndex] : undefined;
  const canForkActiveHistory = Boolean(
    onForkChat &&
    !isGenerating &&
    !sending &&
    !sessionCommandBusy &&
    !attaching &&
    !forkEligibility.cloneBlocked &&
    !slashSessionBlockedReason &&
    activeHistoryEntry?.forkMessageId,
  );
  const applyHistoryText = React.useCallback(
    (nextText: string, options?: { persist?: boolean; focus?: boolean }) => {
      cancelHistoryCaretRaf();
      setText(nextText, { persist: options?.persist ?? false });
      const caret = nextText.length;
      updateSelection({ start: caret, end: caret }, { forceState: true });
      historyCaretRafRef.current = requestAnimationFrame(() => {
        historyCaretRafRef.current = null;
        const textarea = resolvedInputRef.current;
        if (!textarea) return;
        if (options?.focus) textarea.focus({ preventScroll: true });
        if (document.activeElement !== textarea) return;
        textarea.setSelectionRange(caret, caret);
      });
    },
    [cancelHistoryCaretRaf, resolvedInputRef, setText, updateSelection],
  );
  const detachHistory = React.useCallback(
    (caret: number, persistText = true) => {
      cancelHistoryCaretRaf();
      updateHistoryState(detachComposerHistory());
      const currentText = draftRef.current.text;
      if (persistText) saveComposerDraftText(chatId, currentText);
      dismissActiveTriggersFor(currentText, caret);
    },
    [cancelHistoryCaretRaf, chatId, dismissActiveTriggersFor, updateHistoryState],
  );
  React.useEffect(() => {
    if (!historyState.open) return;
    if (!reconciledHistory.open) {
      const dismissed = dismissComposerHistory(historyState);
      updateHistoryState(dismissed.state);
      applyHistoryText(dismissed.text, { persist: false });
      return;
    }
    if (reconciledHistory.activeId !== historyState.activeId) {
      updateHistoryState(reconciledHistory);
      const next = effectiveHistoryEntries.find((entry) => entry.id === reconciledHistory.activeId);
      if (next) applyHistoryText(next.prompt, { persist: false });
    }
  }, [
    applyHistoryText,
    effectiveHistoryEntries,
    historyState,
    reconciledHistory,
    updateHistoryState,
  ]);
  const historyBlocked =
    slashPaletteBlocked ||
    composerInputLocked ||
    firstSendPending ||
    dictationPreviewing ||
    voice.recording ||
    voice.transcribing ||
    renameDialogOpen ||
    forkDialogOpen ||
    sessionDialogOpen ||
    logoutChooserOpen ||
    logoutConfirmOpen ||
    permissionMenuOpen;
  React.useEffect(() => {
    if (historyState.open && historyBlocked) {
      const dismissed = dismissComposerHistory(reconciledHistory);
      updateHistoryState(dismissed.state);
      applyHistoryText(dismissed.text, { persist: false });
    }
  }, [applyHistoryText, historyBlocked, historyState.open, reconciledHistory, updateHistoryState]);
  useLayer(historyOpen, "popover", {
    name: "composer-history",
    onEscape: (event) => {
      if (!reconciledHistory.open) return;
      event.preventDefault();
      const dismissed = dismissComposerHistory(reconciledHistory);
      updateHistoryState(dismissed.state);
      applyHistoryText(dismissed.text, { persist: false });
    },
  });
  const forkDialogVisible = Boolean(forkDialogOpen && !slashSessionBlockedReason);
  const forkSummaryTurnIds = React.useMemo(
    () =>
      forkDialogVisible && sessionChat && onForkWithSummary
        ? forkSummaryRows(sessionChat.messages)
        : null,
    [forkDialogVisible, onForkWithSummary, sessionChat],
  );
  const visibleForkTurns = React.useMemo(() => {
    return forkDialogVisible ? filterForkTurnChoices(completedForkTurns, forkQuery) : [];
  }, [completedForkTurns, forkDialogVisible, forkQuery]);

  const skillsOffered = surfaces.slashCommands || Boolean(hostSkills);
  const slashSession = React.useMemo(() => {
    const session =
      !skillsOffered ||
      historyOpen ||
      slashPaletteBlocked ||
      renameDialogOpen ||
      forkDialogOpen ||
      sessionDialogOpen ||
      logoutChooserOpen ||
      logoutConfirmOpen ||
      permissionMenuOpen
        ? null
        : deriveSlashSession({
            draft: text,
            selectionStart: selection.start,
            selectionEnd: selection.end,
            composing,
            tracker: slashTracker,
          });
    // Without this Mac's palette only `$` skills from the chat's host remain.
    return session && !surfaces.slashCommands && session.kind !== "skill" ? null : session;
  }, [
    skillsOffered,
    surfaces.slashCommands,
    composing,
    forkDialogOpen,
    historyOpen,
    logoutChooserOpen,
    logoutConfirmOpen,
    permissionMenuOpen,
    renameDialogOpen,
    sessionDialogOpen,
    selection.end,
    selection.start,
    slashTracker,
    slashPaletteBlocked,
    text,
  ]);
  // A remote chat's skills come from its host; this Mac's catalog is never read for it.
  // Deferred until the slash/skill palette is open or a skill pill is active.
  const localSkillCatalog = useDiscoveredSkills(
    hostSkills ? undefined : workspace?.id,
    Boolean(slashSession) || Boolean(selectedSkill),
  );
  const skillCatalog: ComposerSkillCatalog | typeof localSkillCatalog =
    hostSkills ?? localSkillCatalog;
  const skillScopeId = hostSkills ? hostSkills.scopeId : workspace?.id;
  const selectedSkillState = React.useMemo(
    () =>
      selectedSkill
        ? selectedSkillStatus(
            selectedSkill,
            skillScopeId,
            skillCatalog.data,
            skillCatalog.isError ? "error" : skillCatalog.isFetching ? "loading" : "ready",
          )
        : undefined,
    [selectedSkill, skillCatalog.data, skillCatalog.isError, skillCatalog.isFetching, skillScopeId],
  );
  // While live words show, the draft on screen is not the draft that would be
  // sent, so sending waits for the final text.
  const canSend =
    (text.trim().length > 0 ||
      attachments.length > 0 ||
      grabbedElements.length > 0 ||
      reviewComments.length > 0 ||
      quotes.length > 0 ||
      mentions.length > 0 ||
      commentTray !== null ||
      elementChips.length > 0) &&
    submissionAllowed &&
    !composing &&
    !dictationPreviewing &&
    (!selectedSkillState || selectedSkillState.state === "valid");
  const slashSessionKind = slashSession?.kind;
  const slashSessionQuery = slashSession?.query;
  const designCommandOffered = designControls !== null;
  const slashCommands = React.useMemo(
    () =>
      designCommandOffered
        ? SLASH_COMMANDS
        : SLASH_COMMANDS.filter((command) => command.action.kind !== "design-mode"),
    [designCommandOffered],
  );
  const rankedSlashResults = React.useMemo(
    () =>
      slashSessionKind === undefined
        ? EMPTY_RANKED_SLASH_RESULTS
        : rankSlashResults(
            slashSessionQuery ?? "",
            skillCatalog.data ?? [],
            slashSessionKind,
            slashCommands,
          ),
    [skillCatalog.data, slashCommands, slashSessionKind, slashSessionQuery],
  );
  const hasAttachmentsOrSelectedSkill =
    attachments.length > 0 ||
    grabbedElements.length > 0 ||
    reviewComments.length > 0 ||
    Boolean(selectedSkill);
  const hasPayloadAfterSlashToken = slashSession
    ? Boolean(consumeSlashToken(text, slashSession).trim()) || hasAttachmentsOrSelectedSkill
    : false;
  const slashActionContext = React.useMemo(
    () => ({
      canExecuteCommand: commandSystem.canExecute,
      hasChat: Boolean(sessionChat),
      hasCompletedTurn: completedForkTurns.length > 0,
      hasLatestAssistantResponse: Boolean(latestAssistantResponse),
      hasAuthenticatedProvider: authenticatedProviders.length > 0,
      hasWorkspace: Boolean(workspace),
      inlineVisualsOff: readCachedAppearance()?.inlineVisuals === "off",
      hasManagedWorktreeFlow: Boolean(
        workspace?.folderPath && gitBranch && onCreateGitWorktree && !gitUnborn,
      ),
      idle:
        !slashActionBusy &&
        !isGenerating &&
        !sending &&
        !sessionCommandBusy &&
        !attaching &&
        !voice.recording &&
        !voice.transcribing,
      idleBlockedReason: attaching
        ? "Wait for the selected attachments to finish loading."
        : voice.recording || voice.transcribing
          ? "Finish voice input before changing this session."
          : undefined,
      navigationBlockedReason: slashNavigationBlockedReason,
      sessionActionBlockedReason: slashSessionBlockedReason,
      sideQuestionBlockedReason,
      followThroughBlockedReason: !surfaces.localContext
        ? `Available in workspace chats on this ${localComputerNoun(platform)}.`
        : !workspace?.folderPath
          ? "This chat has no folder."
          : workspace.permission === "none"
            ? "Turn on folder access for this chat first."
            : undefined,
      goalBlockedReason: surfaces.localContext
        ? undefined
        : `Available in chats on this ${localComputerNoun(platform)}.`,
      chatCloneBlockedReason: forkEligibility.cloneBlocked
        ? "This chat has too many messages to clone safely. Fork from an earlier turn instead."
        : undefined,
      worktreeBlockedReason:
        gitMutationBlockedReason ??
        workspaceChangeBlockedReason ??
        (gitOperationBusy ? "Wait for the current Git operation to finish." : undefined),
      composerControlBlockedReason: permissionSaving
        ? "Wait for approvals to finish updating."
        : workspaceChangeBlockedReason
          ? workspaceChangeBlockedReason
          : gitOperationBusy
            ? "Wait for the current Git operation to finish."
            : slashActionBusy || isGenerating || sending
              ? "Finish the current response first."
              : undefined,
      environmentBlockedReason: gitOperationBusy
        ? "Wait for the current Git operation to finish before changing panels."
        : undefined,
      payloadAfterToken: hasPayloadAfterSlashToken,
      hasAttachmentsOrSelectedSkill,
      designModeAvailable: designCommandOffered,
    }),
    [
      hasAttachmentsOrSelectedSkill,
      hasPayloadAfterSlashToken,
      designCommandOffered,
      attaching,
      commandSystem.canExecute,
      authenticatedProviders.length,
      completedForkTurns.length,
      sessionChat,
      isGenerating,
      gitBranch,
      forkEligibility.cloneBlocked,
      gitOperationBusy,
      gitMutationBlockedReason,
      gitUnborn,
      latestAssistantResponse,
      permissionSaving,
      platform,
      onCreateGitWorktree,
      sending,
      sessionCommandBusy,
      slashActionBusy,
      slashNavigationBlockedReason,
      slashSessionBlockedReason,
      sideQuestionBlockedReason,
      surfaces.localContext,
      voice.recording,
      voice.transcribing,
      workspace,
      workspaceChangeBlockedReason,
    ],
  );
  const commandAvailability = React.useCallback(
    (result: Extract<SlashResult, { kind: "command" }>) =>
      slashCommandAvailability(result.command, slashActionContext),
    [slashActionContext],
  );
  const slashResultSelectable = React.useCallback(
    (result: SlashResult) =>
      result.kind === "skill" ? result.skill.available : commandAvailability(result).available,
    [commandAvailability],
  );
  const selectableSlashIds = React.useMemo(() => {
    if (slashSessionKind === undefined) return EMPTY_STRING_ARRAY;
    const ids: string[] = [];
    for (const result of rankedSlashResults.results) {
      if (slashResultSelectable(result)) ids.push(result.id);
    }
    if (slashSession?.kind === "skill" && skillCatalog.isError) {
      ids.push(COMPOSER_SLASH_RETRY_ID);
    }
    return ids;
  }, [
    rankedSlashResults.results,
    skillCatalog.isError,
    slashResultSelectable,
    slashSessionKind,
    slashSession?.kind,
  ]);
  const effectiveActiveSlashId = slashSession
    ? selectableSlashIds.includes(activeSlashId ?? "")
      ? activeSlashId
      : selectableSlashIds[0]
    : undefined;

  // `@` lists this workspace's files; the folder must be readable, as it is for the Files panel.
  const mentionWorkspaceId =
    surfaces.localContext &&
    workspace?.folderPath &&
    !isNoWorkspace(workspace) &&
    workspace.permission !== "none"
      ? workspace.id
      : undefined;
  React.useEffect(() => {
    setMentions((current) => (current.length ? [] : current));
  }, [mentionWorkspaceId]);
  const [activeMentionIndex, setActiveMentionIndex] = React.useState(0);
  const [mentionAnnouncement, setMentionAnnouncement] = React.useState("");
  const [activeChatId, setActiveChatId] = React.useState(chatId);
  const committedChatIdRef = React.useRef(chatId);
  const chatEpochRef = React.useRef(0);
  const typedRef = React.useRef(false);
  if (activeChatId !== chatId) {
    setActiveChatId(chatId);
    dispatchDraft({ type: "reset", text: restoredText });
    setBusyMode(null);
    setHistoryState(CLOSED_COMPOSER_HISTORY);
    setMentionDismissedAt(null);
    setAttachments([]);
    setGrabbedElements(loadComposerDraftGrabbedElements(chatId));
    setReviewComments(loadComposerDraftReviewComments(chatId));
    setQuotes(loadComposerDraftQuotes(chatId));
    setMentions([]);
    dispatchSkillSelection({ type: "remove" });
    setBlockedSend(null);
    setAttaching(false);
    setAttachmentStatus("");
    setFileDragActive(false);
    setSending(false);
    setPermissionSaving(false);
    setPermissionMenuOpen(false);
    setRenameDialogOpen(false);
    setRenameTitle("");
    setRenaming(false);
    setForkDialogOpen(false);
    setForkQuery("");
    setSessionDialogOpen(false);
    setLogoutChooserOpen(false);
    setLogoutConfirmOpen(false);
    setLogoutProvider(undefined);
    setSessionCommandStatus(null);
    setCompactionBusy(false);
    setWorktreeRequest(0);
    setSelection({ start: 0, end: 0 });
    setComposing(false);
    setActiveSlashId(undefined);
    setDictationAnchor(null);
    setActiveMentionIndex(0);
    setMentionAnnouncement("");
  }
  React.useLayoutEffect(() => {
    if (committedChatIdRef.current === chatId) return;
    committedChatIdRef.current = chatId;
    chatEpochRef.current += 1;
    draftRef.current = {
      text: restoredText,
      slashTracker: updateSlashSessionTracker({ epoch: 0, active: false }, restoredText),
    };
    historyStateRef.current = CLOSED_COMPOSER_HISTORY;
    cancelHistoryCaretRaf();
    cancelPermissionFocusRaf();
    attachmentsRef.current = [];
    grabbedElementsRef.current = loadComposerDraftGrabbedElements(chatId);
    reviewCommentsRef.current = loadComposerDraftReviewComments(chatId);
    quotesRef.current = loadComposerDraftQuotes(chatId);
    selectionRef.current = { start: 0, end: 0 };
    dictationAnchorRef.current = null;
    sendPendingRef.current = false;
    commentSendPendingRef.current = false;
    firstSendPendingRef.current = false;
    slashActionPendingRef.current = false;
    sessionCommandBusyRef.current = false;
    typedRef.current = false;
    slashInteractionRevisionRef.current += 1;
    textRevisionRef.current += 1;
    attachmentRevisionRef.current += 1;
    grabbedElementsRevisionRef.current += 1;
    reviewCommentsRevisionRef.current += 1;
    quotesRevisionRef.current += 1;
  }, [cancelHistoryCaretRaf, cancelPermissionFocusRaf, chatId, restoredText]);
  const mentionTrigger = React.useMemo(() => {
    if (
      !mentionWorkspaceId ||
      historyOpen ||
      slashSession ||
      slashPaletteBlocked ||
      composing ||
      composerInputLocked ||
      dictationPreviewing ||
      selection.start !== selection.end ||
      // A slash command (/btw, /visualize, …) is sent without the chips, so `@` stays text there.
      (surfaces.slashCommands && parseSubmittedSlashCommand(text, slashCommands))
    )
      return null;
    const trigger = findMentionTrigger(text, selection.start);
    return trigger && trigger.start !== mentionDismissedAt ? trigger : null;
  }, [
    composerInputLocked,
    composing,
    dictationPreviewing,
    historyOpen,
    mentionDismissedAt,
    mentionWorkspaceId,
    selection.end,
    selection.start,
    slashCommands,
    slashPaletteBlocked,
    slashSession,
    surfaces.slashCommands,
    text,
  ]);
  // Deleting the `@` forgets its Escape, so a new one there opens the picker.
  React.useEffect(() => {
    if (
      mentionDismissedAt !== null &&
      findMentionTrigger(text, mentionDismissedAt + 1)?.start !== mentionDismissedAt
    ) {
      setMentionDismissedAt(null);
    }
  }, [mentionDismissedAt, text]);
  const mentionFiles = useWorkspaceFileIndex(mentionWorkspaceId, Boolean(mentionTrigger));
  const mentionQuery = mentionTrigger?.query;
  const mentionCandidates = React.useMemo(
    () =>
      mentionQuery !== undefined && mentionFiles.data
        ? rankMentionCandidates(
            mentionFiles.data.entries.filter(
              (entry) => !mentions.some((mention) => mention.path === entry.path),
            ),
            mentionQuery,
          )
        : [],
    [mentionFiles.data, mentionQuery, mentions],
  );
  React.useEffect(() => {
    setActiveMentionIndex(0);
  }, [mentionQuery, mentionTrigger?.start]);
  const effectiveMentionIndex = Math.min(activeMentionIndex, mentionCandidates.length - 1);
  const activeMention =
    effectiveMentionIndex >= 0 ? mentionCandidates[effectiveMentionIndex] : undefined;
  useLayer(Boolean(mentionTrigger), "popover", {
    name: "composer-mentions",
    onEscape: (event) => {
      if (!mentionTrigger) return;
      event.preventDefault();
      setMentionDismissedAt(mentionTrigger.start);
    },
  });
  // A pick takes the typed `@query` out of the text and becomes one chip.
  const pickMention = (candidate: MentionCandidate) => {
    if (!mentionTrigger) return;
    const next = removeMentionTrigger(text, mentionTrigger);
    setText(next.text);
    updateSelection({ start: next.caret, end: next.caret }, { forceState: true });
    setMentions((current) =>
      addMention(current, { path: candidate.entry.path, kind: candidate.entry.kind }),
    );
    bumpComposerDraftRevision(chatId);
    setMentionAnnouncement(`Mentioned ${candidate.entry.path}.`);
    requestAnimationFrame(() => {
      const textarea = inputRef?.current;
      if (!textarea) return;
      textarea.focus({ preventScroll: true });
      textarea.setSelectionRange(next.caret, next.caret);
    });
  };
  const removeMention = (path: string) => {
    setMentions((current) => current.filter((mention) => mention.path !== path));
    bumpComposerDraftRevision(chatId);
    setMentionAnnouncement(`Removed ${path}.`);
  };

  const requestRename = React.useCallback(
    (initialTitle?: string) => {
      setRenameTitle(initialTitle ?? currentChatTitle ?? "");
      setRenameDialogOpen(true);
    },
    [currentChatTitle],
  );

  const cloneChat = React.useCallback(async () => {
    if (!onCloneChat || sessionCommandBusy) return;
    const sourceChatEpoch = chatEpochRef.current;
    sessionCommandBusyRef.current = true;
    setSessionCommandStatus("Cloning chat…");
    try {
      await onCloneChat();
      toast.success("Chat cloned");
    } finally {
      if (chatEpochRef.current === sourceChatEpoch) {
        sessionCommandBusyRef.current = false;
        setSessionCommandStatus(null);
        requestAnimationFrame(() => inputRef?.current?.focus({ preventScroll: true }));
      }
    }
  }, [inputRef, onCloneChat, sessionCommandBusy]);

  const exportChat = React.useCallback(async () => {
    if (!onExportChat || sessionCommandBusy) return;
    const sourceChatEpoch = chatEpochRef.current;
    sessionCommandBusyRef.current = true;
    setSessionCommandStatus("Exporting chat…");
    try {
      const status = await onExportChat();
      if (status === "saved") toast.success("Aiden chat exported");
    } finally {
      if (chatEpochRef.current === sourceChatEpoch) {
        sessionCommandBusyRef.current = false;
        setSessionCommandStatus(null);
        requestAnimationFrame(() => inputRef?.current?.focus({ preventScroll: true }));
      }
    }
  }, [inputRef, onExportChat, sessionCommandBusy]);

  const settleExpiredCacheRef = React.useRef<() => void>(() => {});
  const compactChat = React.useCallback(
    async (engine?: CompactionEngine, options?: { cacheExpired?: boolean }) => {
      if (
        !onCompactChat ||
        !claimCompactionCommand(sessionCommandBusyRef, sessionCommandBusy, compactionActive)
      ) {
        return;
      }
      const sourceChatEpoch = chatEpochRef.current;
      setCompactionBusy(true);
      let ran = false;
      setSessionCommandStatus(
        options?.cacheExpired && engine
          ? `The prompt cache expired, so Aiden is compacting with ${compactionEngineLabel(engine)}…`
          : engine
            ? `Compacting with ${compactionEngineLabel(engine)}…`
            : "Compacting chat…",
      );
      try {
        const result = await onCompactChat(engine);
        ran = result.compacted || result.reason !== "busy";
        if (result.compacted) {
          const label = compactionEngineLabel(result.engine ?? engine ?? "llm");
          const size =
            result.tokensBefore !== undefined && result.estimatedTokensAfter !== undefined
              ? ` · about ${result.tokensBefore.toLocaleString()} → ${result.estimatedTokensAfter.toLocaleString()} tokens`
              : "";
          const duration =
            result.durationMs !== undefined ? ` · ${(result.durationMs / 1000).toFixed(1)}s` : "";
          toast.success(`${label} compaction complete${duration}${size}`);
        } else if (!options?.cacheExpired || result.reason === "compaction_failed") {
          // A compaction the user didn't ask for stays quiet unless it failed.
          const copy = {
            already_compact: "This chat is already compact enough.",
            busy: "Finish the current response or approval first.",
            archived: "This chat is archived or unavailable.",
            not_canonical: "This legacy Bot conversation is read-only.",
            provider_unavailable: "The saved provider is unavailable.",
            context_metadata_invalid: "The saved model context is invalid.",
            cancelled: "Compaction was cancelled.",
            compaction_failed: "Compaction failed.",
          } as const;
          toast.info(copy[result.reason]);
        }
      } finally {
        // Any compaction answers an expired cache window, so it is not offered again.
        if (chatEpochRef.current === sourceChatEpoch) {
          if (ran) settleExpiredCacheRef.current();
          sessionCommandBusyRef.current = false;
          setCompactionBusy(false);
          setSessionCommandStatus(null);
          // An automatic compaction never pulls focus from wherever the user went.
          if (!options?.cacheExpired)
            requestAnimationFrame(() => inputRef?.current?.focus({ preventScroll: true }));
        }
      }
    },
    [compactionActive, inputRef, onCompactChat, sessionCommandBusy],
  );

  // Returning to a large chat whose prompt cache expired: pi-vcc compacts on
  // its own, LLM compaction is offered as "Compact first?".
  const expiredCacheReturn = useExpiredCacheReturn({
    chatId,
    pressure: contextHistoryPressure,
    engine:
      contextHistoryPressure !== undefined && settings.data
        ? compactionEngineFrom(settings.data.compactionEngine)
        : undefined,
    idle:
      Boolean(onCompactChat) &&
      ready &&
      !isGenerating &&
      !hasQueuedMessages &&
      !compactionActive &&
      !sessionCommandBusy &&
      !forkSummaryHold &&
      !sending &&
      !firstSendPending &&
      !attaching &&
      !voice.recording &&
      !voice.transcribing &&
      !configurationBusy &&
      !permissionSaving &&
      !gitOperationBusy,
    compact: (engine, automatic) => {
      // The IPC failing outright leaves nothing to report for a compaction nobody asked for.
      void compactChat(engine, automatic ? { cacheExpired: true } : undefined).catch(() => {
        if (!automatic) toast.error("Compaction failed.");
      });
    },
  });
  React.useInsertionEffect(() => {
    settleExpiredCacheRef.current = expiredCacheReturn.settle;
  }, [expiredCacheReturn.settle]);
  const { markReturned: markExpiredCacheReturned } = expiredCacheReturn;
  React.useEffect(() => {
    // Starting to type is a return too, unless it is a slash command or transient history browsing.
    if (historyOpen) return;
    const typed = text.trim().length > 0;
    if (typed && !typedRef.current && !text.trimStart().startsWith("/")) markExpiredCacheReturned();
    typedRef.current = typed;
  }, [markExpiredCacheReturned, historyOpen, text]);

  const createWorktreeFromSlash = React.useCallback(
    async (branchName?: string) => {
      if (onDraftNewWorktree) {
        await onDraftNewWorktree(branchName);
        requestAnimationFrame(() => inputRef?.current?.focus({ preventScroll: true }));
        return;
      }
      if (!branchName) {
        setWorktreeRequest((request) => request + 1);
        return;
      }
      if (!onCreateGitWorktree || sessionCommandBusy) return;
      const sourceChatEpoch = chatEpochRef.current;
      sessionCommandBusyRef.current = true;
      setSessionCommandStatus("Creating worktree…");
      onGitOperationBusyChange?.(true);
      try {
        await onCreateGitWorktree(branchName);
        toast.success("Isolated worktree created");
      } finally {
        onGitOperationBusyChange?.(false);
        if (chatEpochRef.current === sourceChatEpoch) {
          sessionCommandBusyRef.current = false;
          setSessionCommandStatus(null);
          requestAnimationFrame(() => inputRef?.current?.focus({ preventScroll: true }));
        }
      }
    },
    [
      inputRef,
      onCreateGitWorktree,
      onDraftNewWorktree,
      onGitOperationBusyChange,
      sessionCommandBusy,
    ],
  );

  const forkFromTurn = React.useCallback(
    async (messageId: string, position: ChatForkPosition = "after") => {
      if (!onForkChat || sessionCommandBusy) return;
      const sourceChatEpoch = chatEpochRef.current;
      sessionCommandBusyRef.current = true;
      setSessionCommandStatus("Forking chat…");
      try {
        await onForkChat(messageId, position);
        if (chatEpochRef.current === sourceChatEpoch) setForkDialogOpen(false);
        toast.success(
          position === "before" ? "Forked — edit your message and send" : "Chat forked",
        );
      } catch (error) {
        toast.error(error instanceof Error ? error.message : "Couldn't fork this chat.");
      } finally {
        if (chatEpochRef.current === sourceChatEpoch) {
          sessionCommandBusyRef.current = false;
          setSessionCommandStatus(null);
        }
      }
    },
    [onForkChat, sessionCommandBusy],
  );

  const logoutSelectedProvider = React.useCallback(async () => {
    if (!logoutProvider || !onLogoutProvider || sessionCommandBusy) return;
    const sourceChatEpoch = chatEpochRef.current;
    sessionCommandBusyRef.current = true;
    setSessionCommandStatus("Signing out…");
    try {
      const result = await onLogoutProvider(logoutProvider.id);
      if (chatEpochRef.current === sourceChatEpoch) {
        setLogoutConfirmOpen(false);
        setLogoutProvider(undefined);
      }
      toast.success(
        result.remainingAuthenticated === true
          ? `Removed Aiden's saved ${logoutProvider.label} credential. Another system credential is still available.`
          : result.remainingAuthenticated === false
            ? `Signed out of ${logoutProvider.label} on this device.`
            : `Removed Aiden's saved ${logoutProvider.label} credential. Provider availability will refresh.`,
      );
    } catch (error) {
      toast.error(
        error instanceof Error ? error.message : "Provider sign-out did not complete. Try again.",
      );
    } finally {
      if (chatEpochRef.current === sourceChatEpoch) {
        sessionCommandBusyRef.current = false;
        setSessionCommandStatus(null);
      }
    }
  }, [logoutProvider, onLogoutProvider, sessionCommandBusy]);

  const sendComposerPayload = React.useCallback(
    async (payload: {
      draftText: string;
      sendText: string;
      attachments: Attachment[];
      /**
       * The draft's own attachments, when `attachments` adds ones that belong
       * to the send alone (design comments and elements): a failed send puts
       * back only these (S144).
       */
      draftAttachments?: Attachment[];
      grabbedElements?: GrabbedElementContextV1[];
      reviewComments?: ReviewCommentContext[];
      quotes?: TextQuote[];
      selectedSkill?: SelectedSkillInvocation;
      skillRevision: number;
      visualize?: boolean;
      btw?: boolean;
      /** The message is a goal's objective: the chat's goal is set before its answer starts. */
      goal?: string;
      mode?: BusySendMode;
      afterCompaction?: boolean;
      afterForkSummary?: boolean;
      /** Chips already written into `sendText`; they clear, and come back as chips if the send fails. */
      mentions?: readonly ComposerMention[];
      /** Design comment tray or element chips were attached and finalized for this send. */
      hasDesignContext?: boolean;
    }): Promise<boolean> => {
      // React state does not close the same-tick Enter + click window. Claim
      // the send synchronously before making any optimistic UI changes.
      if (sendPendingRef.current || firstSendPendingRef.current) return false;
      const sourceChatEpoch = chatEpochRef.current;
      sendPendingRef.current = true;
      firstSendPendingRef.current = freezeWhileSending;
      setSending(true);
      try {
        // Reload recovery has only text, so it keeps the mentions as `@path`.
        markComposerSubmission(
          chatId,
          messageWithMentions(payload.mentions ?? [], payload.draftText),
        );
      } catch (error) {
        sendPendingRef.current = false;
        firstSendPendingRef.current = false;
        setSending(false);
        throw error;
      }

      const submittedInputSource =
        payload.attachments.length === 0 &&
        (payload.grabbedElements?.length ?? 0) === 0 &&
        (payload.reviewComments?.length ?? 0) === 0 &&
        !payload.selectedSkill &&
        (payload.mentions?.length ?? 0) === 0 &&
        !payload.hasDesignContext
          ? restoredInputSourceRef.current
          : undefined;
      restoredInputSourceRef.current = undefined;
      setText("");
      const submittedMentions = payload.mentions ?? [];
      if (submittedMentions.length) {
        setMentions([]);
        bumpComposerDraftRevision(chatId);
      }
      const submittedGrabbedElements = payload.grabbedElements ?? [];
      const submittedReviewComments = payload.reviewComments ?? [];
      const submittedQuotes = payload.quotes ?? [];
      const optimisticTextRevision = textRevisionRef.current;
      attachmentRevisionRef.current += 1;
      const optimisticAttachmentRevision = attachmentRevisionRef.current;
      updateAttachments([]);
      grabbedElementsRevisionRef.current += 1;
      const optimisticGrabbedRevision = grabbedElementsRevisionRef.current;
      updateGrabbedElements([], []);
      reviewCommentsRevisionRef.current += 1;
      const optimisticReviewCommentsRevision = reviewCommentsRevisionRef.current;
      updateReviewComments([]);
      quotesRevisionRef.current += 1;
      const optimisticQuotesRevision = quotesRevisionRef.current;
      updateQuotes([]);
      const optimisticSkillRevision = payload.skillRevision + 1;
      dispatchSkillSelection({
        type: "send-started",
        submittedRevision: payload.skillRevision,
      });
      bumpComposerDraftRevision(chatId);

      try {
        let submit: ComposerProps["onSend"];
        if (payload.mode === "steer") {
          if (!onSteer) throw new Error("Steer is unavailable for this response.");
          submit = onSteer;
        } else if (payload.mode === "queue") {
          if (!onQueue) throw new Error("Queue is unavailable for this response.");
          submit = onQueue;
        } else {
          submit =
            onQueue &&
            (isGenerating || hasQueuedMessages || payload.afterCompaction) &&
            !payload.btw
              ? onQueue
              : onSend;
        }
        const sendOptions =
          payload.visualize ||
          payload.btw ||
          payload.goal ||
          submittedGrabbedElements.length > 0 ||
          submittedInputSource ||
          payload.hasDesignContext
            ? {
                ...(payload.visualize ? { visualize: payload.visualize } : {}),
                ...(payload.btw ? { btw: payload.btw } : {}),
                ...(payload.goal ? { goal: payload.goal } : {}),
                ...(submittedGrabbedElements.length > 0
                  ? { grabbedElements: submittedGrabbedElements }
                  : {}),
                ...(submittedInputSource ? { inputSource: submittedInputSource } : {}),
                ...(payload.hasDesignContext ? { hasDesignContext: true } : {}),
              }
            : undefined;
        await submit(
          payload.sendText,
          payload.attachments,
          payload.selectedSkill?.invocation,
          sendOptions,
        );
        if (payload.mode === "queue") {
          toast.info(
            payload.afterCompaction
              ? "Follow-up queued. It will send after compaction finishes."
              : payload.afterForkSummary
                ? "Message queued. It will send once the fork's summary is ready."
                : "Follow-up queued. It will run after the current response.",
          );
        }
        if (chatEpochRef.current === sourceChatEpoch) {
          settleComposerSubmission(chatId, true, draftRef.current.text);
        } else {
          settleComposerSubmission(chatId, true, loadComposerDraft(chatId).text);
        }
        return true;
      } catch (error) {
        if (chatEpochRef.current !== sourceChatEpoch) {
          saveComposerDraftText(
            chatId,
            failedSendDraft(payload.draftText, loadComposerDraft(chatId).text),
          );
          if (submittedReviewComments.length > 0) {
            saveComposerDraftReviewComments(
              chatId,
              mergeFailedSendReviewComments(
                submittedReviewComments,
                loadComposerDraftReviewComments(chatId),
              ),
            );
          }
          throw error;
        }
        // Keep the submitted text after a rejected or uncertain acknowledgment.
        // An uncertain append is reconciled by ChatPane; it is never replayed here.
        const currentDraft = draftRef.current.text;
        const restoredDraft = failedSendDraft(payload.draftText, currentDraft);
        if (textRevisionRef.current === optimisticTextRevision || restoredDraft !== currentDraft) {
          setText(restoredDraft);
          if (submittedInputSource && textRevisionRef.current === optimisticTextRevision + 1) {
            restoredInputSourceRef.current = submittedInputSource;
          }
        }

        const currentAttachments = attachmentsRef.current;
        const restoredAttachments = failedSendAttachments(
          payload.draftAttachments ?? payload.attachments,
          currentAttachments,
        );
        let finalAttachments = currentAttachments;
        if (
          attachmentRevisionRef.current === optimisticAttachmentRevision ||
          restoredAttachments.length !== currentAttachments.length
        ) {
          attachmentRevisionRef.current += 1;
          bumpComposerDraftRevision(chatId);
          finalAttachments = restoredAttachments;
          updateAttachments(restoredAttachments);
        }
        if (submittedGrabbedElements.length > 0) {
          const currentGrabbed = grabbedElementsRef.current;
          const restoredGrabbed = mergeFailedSendGrabbedElements(
            submittedGrabbedElements,
            currentGrabbed,
          );
          if (
            grabbedElementsRevisionRef.current === optimisticGrabbedRevision ||
            restoredGrabbed.length !== currentGrabbed.length
          ) {
            grabbedElementsRevisionRef.current += 1;
            bumpComposerDraftRevision(chatId);
            updateGrabbedElements(restoredGrabbed, finalAttachments);
          }
        }
        if (submittedReviewComments.length > 0) {
          const currentReviewComments = reviewCommentsRef.current;
          const restoredReviewComments = mergeFailedSendReviewComments(
            submittedReviewComments,
            currentReviewComments,
          );
          if (
            reviewCommentsRevisionRef.current === optimisticReviewCommentsRevision ||
            restoredReviewComments.length !== currentReviewComments.length
          ) {
            reviewCommentsRevisionRef.current += 1;
            bumpComposerDraftRevision(chatId);
            updateReviewComments(restoredReviewComments);
          }
        }
        if (submittedQuotes.length > 0) {
          const { mergeFailedSendQuotes } = await loadTextQuoteModule();
          const currentQuotes = quotesRef.current;
          const restoredQuotes = mergeFailedSendQuotes(submittedQuotes, currentQuotes);
          if (
            quotesRevisionRef.current === optimisticQuotesRevision ||
            restoredQuotes.length !== currentQuotes.length
          ) {
            quotesRevisionRef.current += 1;
            updateQuotes(restoredQuotes);
          }
        }
        // Chips, not `@path` text: as text the `@` would reopen the picker.
        if (submittedMentions.length) {
          setMentions((current) => current.reduce(addMention, [...submittedMentions]));
          bumpComposerDraftRevision(chatId);
        }
        dispatchSkillSelection({
          type: "send-failed",
          optimisticRevision: optimisticSkillRevision,
          submitted: payload.selectedSkill,
        });
        if (payload.selectedSkill) bumpComposerDraftRevision(chatId);
        // Any failed IPC acknowledgement may have an unknown delivery outcome.
        // Keep the marker until another deliberate submission settles it.
        throw error;
      } finally {
        if (chatEpochRef.current === sourceChatEpoch) {
          sendPendingRef.current = false;
          firstSendPendingRef.current = false;
          setSending(false);
        }
      }
    },
    [
      chatId,
      onSend,
      onQueue,
      onSteer,
      isGenerating,
      hasQueuedMessages,
      freezeWhileSending,
      setText,
      updateAttachments,
      updateGrabbedElements,
      updateReviewComments,
      updateQuotes,
    ],
  );

  const copyLatestResponse = React.useCallback(async () => {
    if (!latestAssistantResponse) return;
    await navigator.clipboard.writeText(latestAssistantResponse);
    toast.success("Latest response copied");
  }, [latestAssistantResponse]);
  const openAccessMenu = React.useCallback(() => {
    if (!approvalsChipShown) {
      // Without a chip, approvals are changed in Workspace settings.
      if (workspaceSettingsId) openWorkspaceSettings(workspaceSettingsId, "general");
      return;
    }
    setPermissionMenuOpen(true);
    requestAnimationFrame(() => permissionControlRef.current?.focus());
  }, [approvalsChipShown, workspaceSettingsId]);
  const openForkDialog = React.useCallback(() => {
    setForkQuery("");
    setForkDialogOpen(true);
  }, []);

  const selectSlashResult = React.useCallback(
    async (result: SlashResult, submittedSession?: SlashSession) => {
      // A palette pick uses the live slash session; Send passes the command it parsed.
      const session = submittedSession ?? slashSession;
      if (
        firstSendPendingRef.current ||
        slashActionPendingRef.current ||
        !session ||
        result.kind !== session.kind ||
        !slashResultSelectable(result)
      ) {
        return;
      }
      if (result.kind === "skill") {
        if (!skillScopeId) return;
        const nextText = consumeSlashToken(text, session);
        const nextCaret = session.tokenStart;
        dispatchSkillSelection({
          type: "select",
          selected: {
            workspaceId: skillScopeId,
            invocation: {
              version: 1,
              invocationId: result.skill.invocationId,
              displayName: result.skill.name,
              source: result.skill.source,
            },
          },
        });
        bumpComposerDraftRevision(chatId);
        setText(nextText);
        dismissSlash();
        setActiveSlashId(undefined);
        requestAnimationFrame(() => {
          const textarea = inputRef?.current;
          if (!textarea) return;
          textarea.focus({ preventScroll: true });
          textarea.setSelectionRange(nextCaret, nextCaret);
          updateSelection({ start: nextCaret, end: nextCaret }, { forceState: true });
        });
        return;
      }
      const argument = validateSlashCommandArgument(result.command, session.argument);
      if (!argument.valid) {
        toast.info(argument.reason ?? "That command argument is invalid.");
        return;
      }
      if (
        !submittedSession &&
        slashCommandWaitsForArgument(result.command) &&
        !session.argument.trim()
      ) {
        // Picking a command that reads text after it fills in "/name " and waits;
        // Send runs it with whatever follows.
        const completion = completeSlashCommandToken(text, session, result.command);
        setText(completion.text);
        updateSelection({ start: completion.caret, end: completion.caret }, { forceState: true });
        dismissSlash();
        setActiveSlashId(undefined);
        requestAnimationFrame(() => {
          const textarea = inputRef?.current;
          if (!textarea) return;
          textarea.focus({ preventScroll: true });
          textarea.setSelectionRange(completion.caret, completion.caret);
        });
        return;
      }
      const nextText =
        result.command.argument !== "none"
          ? text.slice(0, session.tokenStart)
          : consumeSlashToken(text, session);
      const nextCaret = session.tokenStart;
      const sourceChatEpoch = chatEpochRef.current;
      const expectedCommit = {
        draft: text,
        epoch: slashTracker.epoch,
        interactionRevision: slashInteractionRevisionRef.current,
        blocked: slashPaletteBlockedRef.current,
      };
      const attempted = attemptSlashCommandAction(result.command, argument.value ?? "", {
        executeCommand: commandSystem.execute,
        openSettings: (section) => onOpenSettings?.(section),
        requestRename,
        copyLatestResponse,
        openReview: () => onOpenReview?.(),
        openAccess: openAccessMenu,
        openFork: openForkDialog,
        cloneChat,
        exportChat,
        compactChat,
        openSessionDetails: () => setSessionDialogOpen(true),
        openLogout: () => setLogoutChooserOpen(true),
        openWorktree: createWorktreeFromSlash,
        setDesignMode: (on) => {
          if (!designControls) return false;
          designControls.set(on, "slash");
          return true;
        },
        followThrough: async (action, argument) => {
          try {
            if (action === "follow") {
              await chatsApi.followPullRequest(chatId);
              toast.success(
                "Following this pull request. The chat hears about failed checks, conflicts and reviews.",
              );
              return true;
            }
            if (!argument) {
              toast.info("Add the check after /until, for example /until npm test.");
              return false;
            }
            await chatsApi.setGoalCheck(chatId, argument);
            return true;
          } catch (error) {
            toast.error(error instanceof Error ? error.message : "That could not be set up.");
            return false;
          }
        },
        goal: async (argument) => {
          const command = parseGoalCommand(argument ? `/goal ${argument}` : "/goal");
          if (!command) return false;
          try {
            switch (command.kind) {
              case "invalid":
                toast.info(command.message);
                return false;
              case "show": {
                const goal = await chatsApi.goal(chatId);
                if (!goal)
                  toast.info("This chat has no goal. Type /goal and what Aiden should finish.");
                else {
                  const view = goalBarView(goal);
                  toast.info(`${view.title}: ${view.detail}`);
                }
                return true;
              }
              case "pause":
                if (!(await chatsApi.pauseGoal(chatId)))
                  toast.info("This chat has no goal to pause.");
                return true;
              case "resume":
                if (!(await chatsApi.resumeGoal(chatId)))
                  toast.info("This chat has no goal to resume.");
                return true;
              case "clear":
                await chatsApi.clearGoal(chatId);
                return true;
              case "set": {
                if (isGenerating || sending || hasQueuedMessages) {
                  toast.info("Finish the current answer first, then set the goal.");
                  return false;
                }
                // The objective is the person's message. The pane sets the goal once it is
                // saved (creating the chat first in a draft), before the answer starts, so
                // the kickoff note rides on that answer.
                return sendComposerPayload({
                  draftText: text,
                  sendText: command.objective,
                  attachments,
                  selectedSkill,
                  skillRevision: skillSelection.revision,
                  goal: command.objective,
                });
              }
            }
          } catch (error) {
            toast.error(error instanceof Error ? error.message : "The goal could not be changed.");
            return false;
          }
        },
        submitComposerInstruction: async (instruction, prompt) => {
          const nextPrompt = prompt.trim() || consumeSlashToken(text, session).trim();
          const missingPromptMessage =
            instruction === "btw"
              ? "Add a question after /btw, then send."
              : "Add what to visualize after /visualize, then send.";
          if (!nextPrompt) {
            toast.info(missingPromptMessage);
            return false;
          }
          if (
            instruction === "btw" &&
            (attachments.length > 0 ||
              grabbedElements.length > 0 ||
              reviewComments.length > 0 ||
              selectedSkill)
          ) {
            toast.info(
              "Remove attachments, review comments, browser elements, and the selected skill before asking a side question.",
            );
            return false;
          }
          if (selectedSkillState && selectedSkillState.state !== "valid") {
            toast.info(selectedSkillState.reason);
            return false;
          }
          const submittedAttachments = attachments;
          const submittedGrabbedElements = grabbedElements;
          const submittedSkillRevision = skillSelection.revision;
          if (instruction === "visualize") {
            return sendComposerPayload({
              draftText: text,
              sendText: nextPrompt,
              attachments: submittedAttachments,
              grabbedElements: submittedGrabbedElements,
              selectedSkill,
              skillRevision: submittedSkillRevision,
              visualize: true,
            });
          }
          return sendComposerPayload({
            draftText: text,
            sendText: nextPrompt,
            attachments: submittedAttachments,
            grabbedElements: submittedGrabbedElements,
            selectedSkill,
            skillRevision: submittedSkillRevision,
            btw: true,
          });
        },
      });
      const asyncAction = attempted.kind === "async";
      const compactAction =
        result.command.action.kind === "session" && result.command.action.action === "compact";
      if (asyncAction && compactAction) {
        // Start the compaction under the queue hold, then consume the command
        // token immediately so the editable composer can accept follow-ups.
        // The async result only owns its completion feedback, not this draft.
        setText(nextText);
        dismissSlash();
        setActiveSlashId(undefined);
        requestAnimationFrame(() => {
          const textarea = inputRef?.current;
          if (!textarea) return;
          textarea.focus({ preventScroll: true });
          textarea.setSelectionRange(nextCaret, nextCaret);
          updateSelection({ start: nextCaret, end: nextCaret }, { forceState: true });
        });
        void attempted.completion.then((attempt) => {
          if (attempt.error) {
            toast.error(
              attempt.error instanceof Error
                ? attempt.error.message
                : "That command could not be completed.",
            );
          } else if (!attempt.handled) {
            toast.info("That app action is unavailable right now.");
          }
        });
        return;
      }
      if (asyncAction) slashActionPendingRef.current = true;
      const attempt = asyncAction ? await attempted.completion : attempted;
      if (chatEpochRef.current !== sourceChatEpoch) return;
      if (asyncAction) slashActionPendingRef.current = false;
      if (attempt.error) {
        toast.error(
          attempt.error instanceof Error
            ? attempt.error.message
            : "That command could not be completed.",
        );
        return;
      }
      if (!attempt.handled) {
        // Composer instructions already explained why they did not send.
        if (result.command.action.kind !== "composer-instruction") {
          toast.info("That app action is unavailable right now.");
        }
        return;
      }
      // Composer instructions own their optimistic clear and guarded rollback.
      // A generic late slash-token commit would overwrite the next-turn draft.
      if (result.command.action.kind === "composer-instruction") return;
      const usesDraftOnlyCommit =
        result.command.action.kind === "follow-through" ||
        (result.command.action.kind === "session" &&
          (result.command.action.action === "clone" ||
            result.command.action.action === "export" ||
            result.command.action.action === "worktree"));
      if (
        asyncAction &&
        !(usesDraftOnlyCommit
          ? slashActionDraftCommitIsCurrent(expectedCommit, {
              draft: draftRef.current.text,
              epoch: draftRef.current.slashTracker.epoch,
            })
          : slashActionCommitIsCurrent(expectedCommit, {
              draft: draftRef.current.text,
              epoch: draftRef.current.slashTracker.epoch,
              interactionRevision: slashInteractionRevisionRef.current,
              blocked: slashPaletteBlockedRef.current,
            }))
      ) {
        toast.info("Command completed; your newer draft and slash session were left unchanged.");
        return;
      }
      setText(nextText);
      dismissSlash();
      setActiveSlashId(undefined);
      requestAnimationFrame(() => {
        const textarea = inputRef?.current;
        if (!textarea || document.activeElement !== textarea) return;
        textarea.setSelectionRange(nextCaret, nextCaret);
        updateSelection({ start: nextCaret, end: nextCaret }, { forceState: true });
      });
    },
    [
      chatId,
      commandSystem.execute,
      slashTracker.epoch,
      dismissSlash,
      hasQueuedMessages,
      inputRef,
      isGenerating,
      copyLatestResponse,
      openAccessMenu,
      openForkDialog,
      cloneChat,
      createWorktreeFromSlash,
      designControls,
      exportChat,
      compactChat,
      onOpenReview,
      onOpenSettings,
      sendComposerPayload,
      sending,
      setText,
      attachments,
      grabbedElements,
      reviewComments.length,
      selectedSkill,
      selectedSkillState,
      skillSelection.revision,
      requestRename,
      slashResultSelectable,
      slashSession,
      text,
      updateSelection,
      skillScopeId,
    ],
  );

  const saveRename = React.useCallback(async () => {
    const title = renameTitle.trim();
    if (!title || !onRenameChat || renaming) return;
    const sourceChatEpoch = chatEpochRef.current;
    setRenaming(true);
    try {
      await onRenameChat(title);
      if (chatEpochRef.current === sourceChatEpoch) setRenameDialogOpen(false);
      toast.success("Chat renamed");
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Couldn't rename this chat.");
    } finally {
      if (chatEpochRef.current === sourceChatEpoch) setRenaming(false);
    }
  }, [onRenameChat, renameTitle, renaming]);

  const beginAttachmentRead = (status: string): number | null => {
    if (firstSendPendingRef.current) return null;
    if (sendPendingRef.current) {
      toast.info("Wait for the current message to finish sending before attaching files.");
      return null;
    }
    if (gitOperationBusy) {
      toast.info("Wait for the current Git operation to finish before attaching files.");
      return null;
    }
    if (attachmentOperationRef.current.isBusy) {
      toast.info("Wait for the current attachments to finish loading.");
      return null;
    }
    const token = attachmentOperationRef.current.begin();
    setAttaching(true);
    setAttachmentStatus(status);
    return token;
  };

  const finishAttachmentRead = (token: number) => {
    if (!attachmentOperationRef.current.isCurrent(token)) return;
    attachmentOperationRef.current.finish(token);
    setAttaching(false);
    requestAnimationFrame(() => {
      if (attachmentOperationRef.current.isCurrent(token)) {
        inputRef?.current?.focus({ preventScroll: true });
      }
    });
  };

  const acceptReadAttachments = (added: Attachment[], emptyStatus: string): number => {
    const accepted = acceptComposerAttachments(
      attachmentsRef.current,
      added,
      attachmentVisionRef.current !== false,
    );
    added = accepted;
    if (added.length === 0) {
      setAttachmentStatus(emptyStatus);
      return 0;
    }
    attachmentRevisionRef.current += 1;
    bumpComposerDraftRevision(chatId);
    updateAttachments((current) => [...current, ...added]);
    setAttachmentStatus(
      `${added.length} ${added.length === 1 ? "attachment is" : "attachments are"} ready.`,
    );
    return added.length;
  };

  const handleAttach = async () => {
    const token = beginAttachmentRead(
      "Attachment picker open. Selected files will load before sending.",
    );
    if (token === null) return;
    try {
      const remainingSlots = attachmentSlotsRemaining(attachmentsRef.current.length);
      if (remainingSlots <= 0) {
        setAttachmentStatus("The attachment count limit has been reached.");
        toast.info(`Up to ${MAX_ATTACHMENTS_PER_MESSAGE} attachments per message.`);
        return;
      }
      const remainingInlineBytes = attachmentInlineBytesRemaining(attachmentsRef.current);
      if (remainingInlineBytes <= 0) {
        setAttachmentStatus("The attachment data limit has been reached.");
        toast.info("This message has reached the attachment data limit.");
        return;
      }
      const picked = await attachmentsApi.pickAndRead(
        remainingSlots,
        visionSupported !== false,
        remainingInlineBytes,
      );
      if (!attachmentOperationRef.current.isCurrent(token)) return;
      const accepted = acceptReadAttachments(
        picked.attachments,
        "No compatible attachments were added.",
      );
      const skipped = picked.skipped + picked.attachments.length - accepted;
      if (skipped > 0) {
        toast.info(
          `${skipped} selected ${skipped === 1 ? "file was" : "files were"} skipped because of the attachment limit or model support.`,
        );
      }
    } catch (error) {
      if (!attachmentOperationRef.current.isCurrent(token)) return;
      setAttachmentStatus("Attachments could not be loaded.");
      toast.error(error instanceof Error ? error.message : "Couldn't read that file.");
    } finally {
      finishAttachmentRead(token);
    }
  };

  // ⌘K and shortcuts reach the same chat actions as the / commands. The draft
  // stays as typed: a palette pick consumes no slash token, so draft rules don't apply.
  const paletteSlashContext = React.useMemo(
    () => ({ ...slashActionContext, payloadAfterToken: false }),
    [slashActionContext],
  );
  const paletteSlashHandlers: SlashCommandActionHandlers = {
    executeCommand: commandSystem.execute,
    openSettings: (section) => onOpenSettings?.(section),
    requestRename,
    copyLatestResponse,
    openReview: () => onOpenReview?.(),
    openAccess: openAccessMenu,
    openFork: openForkDialog,
    cloneChat,
    exportChat,
    compactChat,
    openSessionDetails: () => setSessionDialogOpen(true),
  };
  const paletteSlashCommand = (commandId: CommandId) => {
    const name = PALETTE_SLASH_COMMANDS[commandId];
    const command = name ? SLASH_COMMANDS_BY_NAME.get(name) : undefined;
    const available =
      surfaces.slashCommands &&
      command !== undefined &&
      slashCommandAvailability(command, paletteSlashContext).available;
    const run = () => {
      if (!command) return;
      const outcome = executeSlashCommandAction(command, "", paletteSlashHandlers);
      if (outcome instanceof Promise) {
        void outcome.catch((error: unknown) => {
          toast.error(
            error instanceof Error ? error.message : "That command could not be completed.",
          );
        });
      }
    };
    return [run, available] as const;
  };
  const [renameChat, renameAvailable] = paletteSlashCommand("chat.rename");
  useCommandHandler("chat.rename", renameChat, renameAvailable);
  const [duplicateChat, duplicateAvailable] = paletteSlashCommand("chat.duplicate");
  useCommandHandler("chat.duplicate", duplicateChat, duplicateAvailable);
  const [exportOpenChat, exportAvailable] = paletteSlashCommand("chat.export");
  useCommandHandler("chat.export", exportOpenChat, exportAvailable);
  const [compactOpenChat, compactAvailable] = paletteSlashCommand("chat.compact");
  useCommandHandler("chat.compact", compactOpenChat, compactAvailable);
  const [forkChat, forkAvailable] = paletteSlashCommand("chat.fork");
  useCommandHandler("chat.fork", forkChat, forkAvailable);
  const [copyLatest, copyAvailable] = paletteSlashCommand("chat.copyLatest");
  useCommandHandler("chat.copyLatest", copyLatest, copyAvailable);
  const [chatDetails, detailsAvailable] = paletteSlashCommand("chat.details");
  useCommandHandler("chat.details", chatDetails, detailsAvailable);
  const [changeAccess, accessAvailable] = paletteSlashCommand("workspace.access");
  useCommandHandler("workspace.access", changeAccess, accessAvailable);
  const attachDisabled =
    attaching || (isGenerating && !onQueue) || sending || gitOperationBusy || composerInputLocked;
  useCommandHandler(
    "composer.attach",
    () => void handleAttach(),
    surfaces.attachments && !attachDisabled,
  );
  useCommandHandler("chat.stop", onStop, isGenerating && canStopGeneration);
  const attachBinding = commandSystem.binding("composer.attach");
  const stopBinding = commandSystem.binding("chat.stop");
  const liveBinding = commandSystem.binding("assistant.open");

  const readDroppedAttachments = async (files: File[]) => {
    const token = beginAttachmentRead("Dropped files are loading before sending.");
    if (token === null) return;
    try {
      const remainingSlots = attachmentSlotsRemaining(attachmentsRef.current.length);
      const remainingInlineBytes = attachmentInlineBytesRemaining(attachmentsRef.current);
      if (remainingSlots <= 0 || remainingInlineBytes <= 0) {
        toast.info("This message has reached its attachment limit.");
        setAttachmentStatus("The attachment limit has been reached.");
        return;
      }
      const added = await attachmentsApi.readDroppedFiles(
        files,
        remainingSlots,
        visionSupported !== false,
        remainingInlineBytes,
      );
      if (!attachmentOperationRef.current.isCurrent(token)) return;
      const accepted = acceptReadAttachments(added, "No compatible dropped files were added.");
      if (accepted < files.length) {
        toast.info(
          `${files.length - accepted} dropped ${files.length - accepted === 1 ? "file was" : "files were"} skipped because of the attachment limit or model support.`,
        );
      }
    } catch (error) {
      if (!attachmentOperationRef.current.isCurrent(token)) return;
      setAttachmentStatus("Dropped files could not be loaded.");
      toast.error(error instanceof Error ? error.message : "Couldn't read that dropped file.");
    } finally {
      finishAttachmentRead(token);
    }
  };

  const readClipboardImages = async (files: File[]) => {
    const token = beginAttachmentRead("Clipboard images are loading before sending.");
    if (token === null) return;
    try {
      const remainingSlots = attachmentSlotsRemaining(attachmentsRef.current.length);
      const remainingInlineBytes = attachmentInlineBytesRemaining(attachmentsRef.current);
      const eligible: File[] = [];
      let plannedBytes = 0;
      for (const file of files) {
        if (
          eligible.length >= remainingSlots ||
          file.size <= 0 ||
          file.size > MAX_CLIPBOARD_IMAGE_BYTES ||
          !CLIPBOARD_IMAGE_MIME_TYPES.has(file.type.toLowerCase()) ||
          plannedBytes + file.size > remainingInlineBytes
        ) {
          continue;
        }
        plannedBytes += file.size;
        eligible.push(file);
      }
      if (eligible.length === 0 || remainingInlineBytes <= 0) {
        setAttachmentStatus("No compatible clipboard images were added.");
        toast.info("Clipboard images were empty, unsupported, or beyond the attachment limit.");
        return;
      }
      const payload = await Promise.all(
        eligible.map(async (file) => ({
          mimeType: file.type.toLowerCase(),
          bytes: new Uint8Array(await file.arrayBuffer()),
        })),
      );
      if (!attachmentOperationRef.current.isCurrent(token)) return;
      const added = await attachmentsApi.readClipboardImages(
        payload,
        remainingSlots,
        remainingInlineBytes,
        attachmentVisionRef.current !== false,
      );
      if (!attachmentOperationRef.current.isCurrent(token)) return;
      const accepted = acceptReadAttachments(added, "No clipboard images were added.");
      if (accepted < files.length) {
        toast.info(
          `${files.length - accepted} clipboard ${files.length - accepted === 1 ? "image was" : "images were"} skipped because of the attachment limit or model support.`,
        );
      }
    } catch (error) {
      if (!attachmentOperationRef.current.isCurrent(token)) return;
      setAttachmentStatus("Clipboard images could not be loaded.");
      toast.error(error instanceof Error ? error.message : "Couldn't read that clipboard image.");
    } finally {
      finishAttachmentRead(token);
    }
  };
  const stableReadClipboardImages = useStableCallback(readClipboardImages);
  React.useEffect(
    () =>
      composerImageAttach.register({
        chatId,
        available: () => {
          const input = inputRef?.current;
          return Boolean(
            input?.isConnected &&
            !input.disabled &&
            !input.closest('[aria-hidden="true"], [inert]') &&
            !firstSendPendingRef.current &&
            !sendPendingRef.current,
          );
        },
        receive: (files) => void stableReadClipboardImages(files),
      }),
    [chatId, inputRef, stableReadClipboardImages],
  );

  const handleDrop = (event: React.DragEvent<HTMLDivElement>) => {
    setFileDragActive(false);
    if (!surfaces.attachments) return;
    const files = Array.from(event.dataTransfer.files);
    if (files.length === 0) return;
    event.preventDefault();
    void readDroppedAttachments(files);
  };

  const handleDragOver = (event: React.DragEvent<HTMLDivElement>) => {
    // Not accepting the drag leaves the drop to the system, so nothing is read from this Mac.
    if (!surfaces.attachments) return;
    if (!event.dataTransfer.types.includes("Files")) return;
    event.preventDefault();
    setFileDragActive(true);
  };

  const handleDragLeave = (event: React.DragEvent<HTMLDivElement>) => {
    // Moving between children fires dragleave on the shell; only clear when the
    // pointer actually leaves it.
    const next = event.relatedTarget;
    if (next instanceof Node && event.currentTarget.contains(next)) return;
    setFileDragActive(false);
  };

  const handlePaste = (event: React.ClipboardEvent<HTMLTextAreaElement>) => {
    if (firstSendPendingRef.current) {
      event.preventDefault();
      return;
    }
    if (historyOpen) {
      detachHistory(event.currentTarget.selectionStart ?? text.length);
    }
    // Without attachments, a paste is plain text only.
    if (!surfaces.attachments) return;
    const images = Array.from(event.clipboardData.items).flatMap((item) => {
      if (item.kind !== "file" || !CLIPBOARD_IMAGE_MIME_TYPES.has(item.type.toLowerCase())) {
        return [];
      }
      const file = item.getAsFile();
      return file ? [file] : [];
    });
    if (images.length === 0) return;
    event.preventDefault();

    const pastedText = event.clipboardData.getData("text/plain");
    if (pastedText) {
      const target = event.currentTarget;
      const start = target.selectionStart;
      const end = target.selectionEnd;
      const cursor = start + pastedText.length;
      setText((current) => `${current.slice(0, start)}${pastedText}${current.slice(end)}`);
      requestAnimationFrame(() => {
        target.setSelectionRange(cursor, cursor);
        updateSelection({ start: cursor, end: cursor }, { forceState: true });
      });
    }
    void readClipboardImages(images);
  };

  const removeAttachment = (id: string) => {
    if (firstSendPendingRef.current) return;
    attachmentRevisionRef.current += 1;
    bumpComposerDraftRevision(chatId);
    updateAttachments((prev) => prev.filter((a) => a.id !== id));
  };

  const removeGrabbedElement = (id: string) => {
    if (firstSendPendingRef.current) return;
    const removed = grabbedElementsRef.current.find((element) => element.id === id);
    if (!removed) return;
    const thumbId = removed.thumbnailAttachmentId ?? grabbedElementThumbnailId(removed.id);
    attachmentRevisionRef.current += 1;
    grabbedElementsRevisionRef.current += 1;
    bumpComposerDraftRevision(chatId);
    const nextAttachments = attachmentsRef.current.filter(
      (attachment) => attachment.id !== thumbId,
    );
    const nextElements = grabbedElementsRef.current.filter((element) => element.id !== id);
    updateAttachments(nextAttachments);
    updateGrabbedElements(nextElements, nextAttachments);
    setAttachmentStatus(`Removed ${removed.label}.`);
  };

  const removeReviewComment = (id: string) => {
    if (firstSendPendingRef.current) return;
    const removed = reviewCommentsRef.current.find((comment) => comment.id === id);
    if (!removed) return;
    reviewCommentsRevisionRef.current += 1;
    bumpComposerDraftRevision(chatId);
    updateReviewComments((current) => current.filter((comment) => comment.id !== id));
    setAttachmentStatus(
      `Removed review comment for ${reviewCommentFileName(removed.filePath)} ${removed.rangeLabel}.`,
    );
  };

  const removeQuote = (id: string) => {
    if (firstSendPendingRef.current) return;
    const removed = quotesRef.current.find((quote) => quote.id === id);
    if (!removed) return;
    quotesRevisionRef.current += 1;
    updateQuotes(quotesRef.current.filter((quote) => quote.id !== id));
    setAttachmentStatus("Removed quote.");
  };

  const sendBlockedReason =
    blockedSend &&
    blockedSend.text === text &&
    blockedSend.attachments === attachments &&
    blockedSend.grabbedElements === grabbedElements &&
    blockedSend.reviewComments === reviewComments &&
    blockedSend.quotes === quotes &&
    blockedSend.skill === selectedSkill &&
    blockedSend.busyMode === busyMode &&
    blockedSend.generating === isGenerating &&
    blockedSend.busy === (gitOperationBusy || attaching)
      ? blockedSend.reason
      : null;
  const blockSend = (reason: string) =>
    setBlockedSend({
      reason,
      text,
      attachments,
      grabbedElements,
      reviewComments,
      quotes,
      skill: selectedSkill,
      busyMode,
      generating: isGenerating,
      busy: gitOperationBusy || attaching,
    });

  const submit = async (busyModeOverride?: BusySendMode) => {
    if (historyOpen) {
      cancelHistoryCaretRaf();
      updateHistoryState(detachComposerHistory());
    }
    if (sendPendingRef.current || commentSendPendingRef.current || composing) return;
    if (dictationPreviewing) {
      blockSend("Wait for dictation to finish before sending.");
      return;
    }
    if (attachmentOperationRef.current.isBusy || attaching) {
      blockSend("Wait for the selected attachments to finish loading before sending.");
      return;
    }
    if (gitOperationBusy) {
      blockSend("Wait for the current Git operation to finish before sending.");
      return;
    }
    const trimmed = messageWithMentions(mentions, text.trim());
    const quotedSendText =
      quotes.length > 0
        ? (await loadTextQuoteModule()).formatTextQuotesForPrompt(quotes, trimmed)
        : trimmed;
    if (new TextEncoder().encode(quotedSendText).byteLength > MAX_CHAT_MESSAGE_CONTENT_BYTES) {
      blockSend("Message text exceeds the 1 MB limit.");
      return;
    }
    if (
      (!quotedSendText &&
        attachments.length === 0 &&
        grabbedElements.length === 0 &&
        reviewComments.length === 0 &&
        !commentTray &&
        elementChips.length === 0) ||
      !submissionAllowed
    ) {
      return;
    }
    // Surfaces without Aiden's slash commands (remote hosts) send the text as written.
    const submittedCommand = surfaces.slashCommands
      ? parseSubmittedSlashCommand(text, slashCommands)
      : null;
    if (submittedCommand) {
      const submissionContext = slashSession
        ? slashActionContext
        : {
            ...slashActionContext,
            payloadAfterToken: Boolean(
              consumeSlashToken(text, submittedCommand.session).trim() ||
              hasAttachmentsOrSelectedSkill,
            ),
          };
      const availability = slashCommandAvailability(submittedCommand.command, submissionContext);
      if (!availability.available) {
        blockSend(availability.reason ?? "That command is unavailable right now.");
        return;
      }
      await selectSlashResult(
        {
          kind: "command",
          id: `slash-option-command-${submittedCommand.command.name}`,
          command: submittedCommand.command,
          score: 0,
        },
        submittedCommand.session,
      );
      return;
    }
    const mode = isGenerating ? (busyModeOverride ?? busyMode) : queueing ? "queue" : undefined;
    if (
      mode === "steer" &&
      (attachments.length > 0 ||
        grabbedElements.length > 0 ||
        reviewComments.length > 0 ||
        selectedSkill)
    ) {
      blockSend(
        "Steer accepts text only. Remove attachments, review comments, browser elements, and the selected skill first.",
      );
      return;
    }
    if (selectedSkillState && selectedSkillState.state !== "valid") {
      blockSend(selectedSkillState.reason);
      return;
    }
    if (
      visionSupported === false &&
      visibleAttachments.some((attachment) => attachment.kind === "image")
    ) {
      blockSend("Switch to a vision-capable model before sending these images.");
      return;
    }
    // Steer takes text only, so queued design comments and pointed-at
    // elements wait for the next send.
    const trayComments = commentTray && mode !== "steer" ? commentTray : null;
    const peekedChips =
      elementChipsLive && mode !== "steer" ? peekDesignElementChips(chatId) : null;
    let sendText = quotedSendText;
    let sendAttachments = attachments;
    if (trayComments) {
      const extra = designCommentAttachments({
        block: trayComments.block,
        comments: trayComments.comments.map((comment) => ({
          id: comment.id,
          picture: commentCrop(chatId, comment.id),
        })),
        existing: attachments,
        supportsImages: visionSupported !== false,
        id: crypto.randomUUID(),
      });
      if (!extra) {
        blockSend("Remove some attachments to send your design comments with this message.");
        return;
      }
      sendAttachments = [...attachments, ...extra];
      if (!sendText) {
        sendText =
          trayComments.comments.length === 1
            ? "Please make the change in my design comment."
            : "Please make the changes in my design comments.";
      }
    }
    // The elements fit in the room the comments left; nothing is taken or
    // marked until both fit (S123).
    if (peekedChips) {
      const extra = designElementAttachments({
        chips: peekedChips.chips,
        crops: peekedChips.crops,
        existing: sendAttachments,
        supportsImages: visionSupported !== false,
        id: crypto.randomUUID(),
      });
      if (!extra) {
        blockSend("Remove some attachments to send the design elements you pointed at.");
        return;
      }
      sendAttachments = [...sendAttachments, ...extra];
      if (!sendText) {
        sendText = emptyDesignChipsSentence(peekedChips.chips);
      }
    }
    if (reviewComments.length > 0) {
      const { appendReviewCommentsToPrompt } = await import("../lib/review-comment-context");
      sendText = appendReviewCommentsToPrompt(sendText, reviewComments);
      if (new TextEncoder().encode(sendText).byteLength > MAX_CHAT_MESSAGE_CONTENT_BYTES) {
        blockSend("Message text exceeds the 1 MB limit.");
        return;
      }
    }
    if (
      !trayComments &&
      !peekedChips &&
      !quotedSendText &&
      attachments.length === 0 &&
      grabbedElements.length === 0 &&
      reviewComments.length === 0
    ) {
      return;
    }
    // Marked sent and saved before the message goes, so Aiden's turn finds them sent.
    let commentSend: DesignCommentSend | null = null;
    if (trayComments) {
      commentSendPendingRef.current = true;
      try {
        commentSend = await trayComments.markSent(
          trayComments.comments.map((comment) => comment.id),
        );
      } finally {
        commentSendPendingRef.current = false;
      }
      if (!commentSend) {
        blockSend("Couldn't save your design comments, so nothing was sent. Try again.");
        return;
      }
    }
    // Exactly the chips that went into the attachments; one added while
    // markSent was pending stays for the next send.
    const chipSend = peekedChips
      ? takeDesignElementChips(
          chatId,
          peekedChips.chips.map((chip) => chip.id),
        )
      : null;
    try {
      const sent = await sendComposerPayload({
        draftText: text,
        sendText,
        attachments: sendAttachments,
        // The design attachments belong to this send, not the draft (S144).
        draftAttachments: attachments,
        grabbedElements,
        reviewComments,
        quotes,
        selectedSkill,
        skillRevision: skillSelection.revision,
        mode,
        afterCompaction: !isGenerating && queueDuringCompaction,
        afterForkSummary: !isGenerating && !queueDuringCompaction && queueForForkSummary,
        mentions,
        hasDesignContext: Boolean(trayComments || peekedChips),
      });
      if (sent) {
        commentSend?.done();
        chipSend?.done();
      } else {
        commentSend?.undo();
        chipSend?.undo();
      }
    } catch (error) {
      commentSend?.undo();
      chipSend?.undo();
      // Cancelling a worktree send puts the text back without an error.
      if (isWorktreeSendCancelled(error)) return;
      toast.error(error instanceof Error ? error.message : "Couldn't send this message.");
    }
  };

  const handleKeyDown = (event: React.KeyboardEvent<HTMLTextAreaElement>) => {
    const plainKey = !event.altKey && !event.metaKey && !event.ctrlKey && !event.shiftKey;
    // Backspace at the very start of the text takes the last chip, whole (mentions, grabbed elements, review comments, then quotes).
    if (
      event.key === "Backspace" &&
      plainKey &&
      (mentions.length > 0 ||
        grabbedElements.length > 0 ||
        reviewComments.length > 0 ||
        quotes.length > 0) &&
      !isComposingKey(event) &&
      !event.currentTarget.readOnly &&
      event.currentTarget.selectionStart === 0 &&
      event.currentTarget.selectionEnd === 0
    ) {
      event.preventDefault();
      if (mentions.length > 0) {
        removeMention(mentions[mentions.length - 1]!.path);
      } else if (grabbedElements.length > 0) {
        removeGrabbedElement(grabbedElements[grabbedElements.length - 1]!.id);
      } else if (reviewComments.length > 0) {
        removeReviewComment(reviewComments[reviewComments.length - 1]!.id);
      } else {
        removeQuote(quotes[quotes.length - 1]!.id);
      }
      return;
    }
    if (mentionTrigger && !isComposingKey(event)) {
      if ((event.key === "ArrowDown" || event.key === "ArrowUp") && mentionCandidates.length > 0) {
        event.preventDefault();
        const step = event.key === "ArrowDown" ? 1 : -1;
        const count = mentionCandidates.length;
        setActiveMentionIndex((Math.max(effectiveMentionIndex, 0) + step + count) % count);
        return;
      }
      if ((event.key === "Enter" || event.key === "Tab") && plainKey && activeMention) {
        event.preventDefault();
        event.stopPropagation();
        pickMention(activeMention);
        return;
      }
      // Until the files arrive, Enter waits rather than sending the half-typed `@query`.
      if (event.key === "Enter" && plainKey && !activeMention && mentionFiles.isLoading) {
        event.preventDefault();
        return;
      }
    }
    if (slashSession && !isComposingKey(event)) {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        dismissSlash();
        setActiveSlashId(undefined);
        return;
      }
      if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        event.preventDefault();
        markSlashInteraction();
        setActiveSlashId((current) =>
          moveSlashSelectionId(
            selectableSlashIds,
            selectableSlashIds.includes(current ?? "") ? current : effectiveActiveSlashId,
            event.key === "ArrowDown" ? 1 : -1,
          ),
        );
        return;
      }
      if (
        event.key === "PageDown" ||
        event.key === "PageUp" ||
        event.key === "Home" ||
        event.key === "End"
      ) {
        event.preventDefault();
        markSlashInteraction();
        setActiveSlashId((current) =>
          event.key === "Home" || event.key === "End"
            ? moveSlashSelectionId(selectableSlashIds, undefined, event.key === "Home" ? 1 : -1)
            : pageSlashSelectionId(
                selectableSlashIds,
                selectableSlashIds.includes(current ?? "") ? current : effectiveActiveSlashId,
                event.key === "PageDown" ? 1 : -1,
              ),
        );
        return;
      }
      const selectableCount = selectableSlashIds.length;
      const acceptsSelection =
        (event.key === "Enter" && !event.shiftKey) ||
        (event.key === "Tab" &&
          slashTabAcceptsSelection(selectableCount, slashActionPendingRef.current));
      if (acceptsSelection && effectiveActiveSlashId) {
        if (effectiveActiveSlashId === COMPOSER_SLASH_RETRY_ID) {
          event.preventDefault();
          event.stopPropagation();
          markSlashInteraction();
          void skillCatalog.refetch();
          return;
        }
        const active = rankedSlashResults.results.find(
          (result) => result.id === effectiveActiveSlashId,
        );
        if (active && slashResultSelectable(active)) {
          event.preventDefault();
          event.stopPropagation();
          void selectSlashResult(active);
          return;
        }
      }
    }
    // Active composer history: ↑/↓ browse & live-fill, ↩ commits to the box,
    // ⌥↩ edits the highlighted turn in a fork, caret-movement keys detach for editing.
    if (historyOpen && !isComposingKey(event)) {
      if (event.key === "ArrowUp" && plainKey) {
        event.preventDefault();
        const stepped = stepComposerHistoryUp(effectiveHistoryEntries, reconciledHistory);
        if (stepped) {
          updateHistoryState(stepped.state);
          applyHistoryText(stepped.text, { persist: false });
        }
        return;
      }
      if (event.key === "ArrowDown" && plainKey) {
        event.preventDefault();
        const stepped = stepComposerHistoryDown(effectiveHistoryEntries, reconciledHistory);
        if (stepped) {
          updateHistoryState(stepped.state);
          applyHistoryText(stepped.text, { persist: false });
        }
        return;
      }
      if (event.key === "Enter" && plainKey) {
        event.preventDefault();
        event.stopPropagation();
        const committedText = activeHistoryEntry ? activeHistoryEntry.prompt : text;
        cancelHistoryCaretRaf();
        updateHistoryState(detachComposerHistory());
        if (committedText !== text) {
          applyHistoryText(committedText, { persist: true });
        } else {
          saveComposerDraftText(chatId, committedText);
        }
        dismissActiveTriggersFor(committedText, committedText.length);
        return;
      }
      if (
        event.key === "Enter" &&
        event.altKey &&
        !event.metaKey &&
        !event.ctrlKey &&
        !event.shiftKey
      ) {
        event.preventDefault();
        event.stopPropagation();
        if (canForkActiveHistory && activeHistoryEntry?.forkMessageId) {
          const dismissed = dismissComposerHistory(reconciledHistory);
          updateHistoryState(dismissed.state);
          applyHistoryText(dismissed.text, { persist: false });
          void forkFromTurn(activeHistoryEntry.forkMessageId, "before");
        }
        return;
      }
      if (
        event.key === "ArrowLeft" ||
        event.key === "ArrowRight" ||
        event.key === "Home" ||
        event.key === "End" ||
        event.key === "PageUp" ||
        event.key === "PageDown" ||
        ((event.key === "ArrowUp" || event.key === "ArrowDown") && !plainKey)
      ) {
        detachHistory(event.currentTarget.selectionStart ?? text.length);
      }
    }
    // ↑ in an empty message box opens sent-message history and shows its paired reply.
    if (
      !historyOpen &&
      event.key === "ArrowUp" &&
      plainKey &&
      !event.repeat &&
      !isComposingKey(event) &&
      !event.currentTarget.readOnly &&
      !historyBlocked &&
      !hasOpenLayer(isOverlayLayer) &&
      text === "" &&
      attachments.length === 0 &&
      grabbedElements.length === 0 &&
      reviewComments.length === 0 &&
      quotes.length === 0 &&
      mentions.length === 0 &&
      !selectedSkill &&
      commentTray === null &&
      elementChips.length === 0 &&
      effectiveHistoryEntries.length > 0
    ) {
      event.preventDefault();
      const opened = openComposerHistory(effectiveHistoryEntries, text);
      if (opened) {
        updateHistoryState(opened.state);
        applyHistoryText(opened.text, { persist: false });
      }
      return;
    }
    if (
      escapeStopsGeneration({
        key: event.key,
        defaultPrevented: event.defaultPrevented,
        isComposing: event.nativeEvent.isComposing,
        repeat: event.repeat,
        canStop: isGenerating && canStopGeneration && !historyOpen,
        draftEmpty:
          !text.trim() &&
          attachments.length === 0 &&
          grabbedElements.length === 0 &&
          reviewComments.length === 0 &&
          quotes.length === 0 &&
          mentions.length === 0 &&
          !selectedSkill,
      })
    ) {
      event.preventDefault();
      event.stopPropagation();
      onStop();
      return;
    }
    const composerBindings = resolveComposerShortcutBindings(commandSystem.effectiveBindings);
    const composerAction = matchComposerKeyAction(event, composerBindings);
    if (composerAction === "submit") {
      event.preventDefault();
      void submit();
      return;
    }
    if (composerAction === "submitAlternate") {
      event.preventDefault();
      void submit(isGenerating ? (busyMode === "queue" ? "steer" : "queue") : undefined);
      return;
    }
    if (composerAction === "newline") {
      if (firstSendPendingRef.current) {
        event.preventDefault();
        return;
      }
      event.preventDefault();
      applyTextareaNewline(event.currentTarget, text, setText, (cursor) => {
        updateSelection({ start: cursor, end: cursor }, { forceState: true });
      });
    }
  };

  const noWorkspace = isNoWorkspace(workspace);
  const currentApprovalChoice: ApprovalChoice = approvalPolicy.chatOnly
    ? "chat-only"
    : approvalPolicy.customized
      ? approvalPolicy.mode
      : "settings";
  // A workspace's Chat only is changed in Workspace settings, so its chip offers
  // only that. A No workspace chat has no Workspace settings and offers Chat only here.
  const approvalChoices: readonly ApprovalChoice[] =
    approvalPolicy.chatOnly && !noWorkspace
      ? []
      : [
          "settings",
          ...APPROVAL_MODES.filter(
            (mode) => mode !== "auto" || usableModel || currentApprovalChoice === "auto",
          ),
          ...(noWorkspace ? (["chat-only"] as const) : []),
        ];
  const approvalChoiceLabel = (choice: ApprovalChoice) =>
    choice === "settings"
      ? `Use Settings (${APPROVAL_MODE_LABELS[globalApprovalMode]})`
      : choice === "chat-only"
        ? "Chat only"
        : APPROVAL_MODE_LABELS[choice];
  // A No workspace chat that follows Settings shows the mode it runs in.
  const chipChoice: ApprovalChoice =
    currentApprovalChoice === "settings" ? globalApprovalMode : currentApprovalChoice;
  const approvalsLabel = approvalChoiceLabel(chipChoice);
  const ApprovalsIcon = APPROVAL_CHOICE_ICONS[chipChoice].icon;
  const approvalsHelp =
    chipChoice === "chat-only"
      ? "The agent can't read or change this folder."
      : approvalModeHelp(chipChoice, localComputerNoun(platform));
  const neverAskDescriptionId = `${permissionOptionsId}-never-description`;
  const folderName = noWorkspace
    ? NO_WORKSPACE_LABEL
    : workspace?.folderPath
      ? workspace.folderPath.split("/").filter(Boolean).pop()
      : workspace?.name;
  // The chip's name starts with the name it shows (WCAG 2.5.3, Label in Name).
  const workspaceChipLabel = folderName ?? "Workspace";
  const WorkspaceChipIcon = noWorkspace ? MessageCircle : Folder;
  const workspaceChip = ({
    disabled,
    ariaLabel,
    onClick,
  }: {
    disabled: boolean;
    ariaLabel: string;
    onClick?: () => void;
  }) => (
    <Button
      variant="transparent"
      size="small"
      className="composer-workspace-trigger h-7 min-w-0 max-w-[16rem] flex-1 shrink gap-1.5 px-2 text-secondary max-[520px]:max-w-[9rem]"
      title={
        workspace?.folderPath
          ? `${workspaceChipLabel} — ${workspace.folderPath}`
          : workspaceChipLabel
      }
      {...(onClick ? { onClick } : {})}
      disabled={disabled}
      aria-label={ariaLabel}
    >
      <WorkspaceChipIcon className="size-4 shrink-0" />
      <span className="min-w-0 max-w-[16rem] truncate">{workspaceChipLabel}</span>
    </Button>
  );
  const hasUserMessages =
    sessionChat?.messages.some((message) => message.role === "user") ?? hasMessages;
  const {
    chips: contextChips,
    pullRequestAnnouncement,
    postingTasks,
    startedChats,
  } = useComposerContextChips({
    chatId,
    started: hasUserMessages,
    workspace,
    gitBranch,
    gitStatus,
    machinePicker: Boolean(machinePicker),
  });
  const autoHideContext = useAutoHideComposerContext();

  const chooseApprovals = async (choice: ApprovalChoice) => {
    if (workspaceChangeBlockedReason) {
      toast.info(workspaceChangeBlockedReason);
      return;
    }
    if (
      !onChangeApprovals ||
      choice === currentApprovalChoice ||
      permissionSaving ||
      isGenerating ||
      sending ||
      gitOperationBusy
    )
      return;
    if (choice === "settings" && !noWorkspace) {
      // Following Settings hides the chip, so focus goes back to the draft.
      setPermissionMenuOpen(false);
      inputRef?.current?.focus({ preventScroll: true });
    }
    setPermissionSaving(true);
    try {
      await onChangeApprovals(approvalChoicePatch(choice, approvalPolicy.chatOnly));
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Couldn't change approvals.");
    } finally {
      setPermissionSaving(false);
    }
  };

  return (
    <>
      <div
        data-browser-composer-inset="true"
        className="aiden-dock-inset chat-content-column pointer-events-none pb-4 pt-3 sm:pb-5"
      >
        {firstSendPending ? (
          <Text as="p" variant="small" color="secondary" role="status" className="px-4 pb-1">
            {firstSendStatus ?? "Sending…"}
          </Text>
        ) : null}
        <div
          data-focus-region="composer"
          // With "Let Live use the open chat" off, Aiden Live can't type or send here through the window either.
          data-live-guard={liveChatAccess ? undefined : "you"}
          className="composer-responsive pointer-events-auto relative isolate"
          inert={firstSendPending || undefined}
          aria-busy={firstSendPending || undefined}
        >
          <ComposerSlashPalettePresence
            present={Boolean(slashSession)}
            immediate={slashPaletteBlocked || renameDialogOpen || permissionMenuOpen}
          >
            {slashSession ? (
              <ComposerSlashPalette
                mode={slashSession.kind}
                query={slashSession.query}
                results={rankedSlashResults.results}
                activeId={effectiveActiveSlashId}
                skillsLoading={skillCatalog.isLoading}
                skillsError={skillCatalog.isError}
                truncated={rankedSlashResults.truncated}
                commandAvailability={commandAvailability}
                onActiveIdChange={(id) => {
                  markSlashInteraction();
                  setActiveSlashId(id);
                }}
                onSelect={(result) => void selectSlashResult(result)}
                onRetrySkills={() => {
                  markSlashInteraction();
                  void skillCatalog.refetch();
                }}
                skillSelectionEnabled
              />
            ) : null}
          </ComposerSlashPalettePresence>
          {mentionTrigger ? (
            <ComposerMentionPicker
              candidates={mentionCandidates}
              activeIndex={effectiveMentionIndex}
              loading={mentionFiles.isLoading}
              error={mentionFiles.isError}
              onActiveIndexChange={setActiveMentionIndex}
              onPick={pickMention}
            />
          ) : null}
          <ComposerHistoryPopoverPresence present={historyOpen} immediate={historyBlocked}>
            {historyOpen ? (
              <ComposerHistoryPopover
                entries={effectiveHistoryEntries}
                activeIndex={activeHistoryIndex}
                canForkActive={canForkActiveHistory}
                useShortcutLabel={prettyAccelerator("Return")}
                forkShortcutLabel={prettyAccelerator("Alt+Return")}
                onSelect={(entry) => {
                  const picked = selectComposerHistoryEntry(effectiveHistoryEntries, entry.id);
                  if (!picked) return;
                  updateHistoryState(picked.state);
                  applyHistoryText(picked.text, { persist: true, focus: true });
                  dismissActiveTriggersFor(picked.text, picked.text.length);
                }}
              />
            ) : null}
          </ComposerHistoryPopoverPresence>
          {queuedMessages}
          {commentTray ? (
            <React.Suspense fallback={null}>
              <DesignCommentTray
                tray={commentTray}
                disabled={sending || !submissionAllowed}
                onSend={() => void submit()}
              />
            </React.Suspense>
          ) : null}
          {/* Workspace context: folder (opens in the system file manager) · local execution · git branch. */}
          {surfaces.localContext ? (
            <ComposerContextBar mode={contextChips.barMode} inputRef={inputRef}>
              <div
                data-composer-eyebrow=""
                className={cn(
                  "relative z-0 mx-3 flex min-w-0 items-center gap-0.5 rounded-t-card bg-[color-mix(in_srgb,var(--theme-sidebar)_80%,var(--theme-canvas))] px-1.5 transition-[padding,min-height] duration-(--motion-duration) ease-standard",
                  contextChips.barMode === "summary"
                    ? "min-h-7 pb-1.5 pt-0.5"
                    : "min-h-8 pb-2 pt-1",
                )}
              >
                {!contextChips.workspace ? null : workspacePickerEnabled &&
                  onSelectWorkspace &&
                  onCreateScratchWorkspace ? (
                  <WorkspacePicker
                    key={workspaceChangeBlockedReason ? "blocked" : "available"}
                    workspaces={workspaces}
                    activeWorkspaceId={workspace?.id}
                    onSelectWorkspace={onSelectWorkspace}
                    onCreateScratchWorkspace={onCreateScratchWorkspace}
                    onChooseNoWorkspace={onChooseNoWorkspace}
                    onOpenFolder={onOpenFolderAsWorkspace}
                    busyReason={workspaceChangeBusyReason({
                      sending: sending || firstSendPending,
                      generating: isGenerating,
                      gitBusy: gitOperationBusy,
                    })}
                    openRequest={workspaceMenuRequest}
                    returnFocusRef={inputRef}
                    blockedReason={workspaceChangeBlockedReason}
                    trigger={workspaceChip({
                      disabled:
                        isGenerating ||
                        sending ||
                        gitOperationBusy ||
                        Boolean(workspaceChangeBlockedReason),
                      ariaLabel: workspaceChangeBlockedReason
                        ? `${workspaceChipLabel}. Workspace unavailable: ${workspaceChangeBlockedReason}`
                        : `${workspaceChipLabel}. Choose a workspace.`,
                    })}
                  />
                ) : (
                  workspaceChip({
                    onClick: onOpenFolder,
                    disabled: !workspace?.folderPath,
                    ariaLabel: workspace?.folderPath
                      ? `${workspaceChipLabel}. Open folder in file manager.`
                      : workspaceChipLabel,
                  })
                )}
                {/* Execution location: shown only when a paired Mac could run this new chat. */}
                {contextChips.machine ? machinePicker : null}
                {contextChips.branch && gitBranch && workspace?.folderPath ? (
                  <GitBranchPicker
                    key={`git-branch-picker-${worktreeRequest}`}
                    workspaceId={workspace.id}
                    branch={gitBranch}
                    detached={gitDetached}
                    unborn={gitUnborn}
                    disabled={
                      isGenerating ||
                      sending ||
                      attaching ||
                      permissionSaving ||
                      Boolean(gitMutationBlockedReason)
                    }
                    disabledReason={gitMutationBlockedReason}
                    onCreateWorktree={onCreateGitWorktree}
                    onBusyChange={onGitOperationBusyChange}
                    worktreeDescription={gitWorktreeDescription}
                    openWorktreeOnMount={worktreeRequest > 0}
                    programmaticReturnFocusRef={inputRef}
                    uncommitted={contextChips.changesBadge}
                    managedWorktree={Boolean(workspace.managedWorktree)}
                    draft={draftGit}
                  />
                ) : null}
                {contextChips.pullRequest ? (
                  <span className="composer-context-chip-enter flex shrink-0">
                    <React.Suspense fallback={null}>
                      <LazyChatPullRequestsChip chatId={chatId} />
                    </React.Suspense>
                  </span>
                ) : null}
                {contextChips.startedChats ? (
                  <span className="composer-context-chip-enter flex shrink-0">
                    <React.Suspense fallback={null}>
                      <LazyStartedChatsChip leadChatId={chatId} views={startedChats} />
                    </React.Suspense>
                  </span>
                ) : null}
                {contextChips.followThrough ? (
                  <React.Suspense fallback={null}>
                    <LazyFollowThroughChips chatId={chatId} />
                  </React.Suspense>
                ) : null}
                {contextChips.tasks ? (
                  <span className="composer-context-chip-enter flex shrink-0">
                    <ChatTaskChip tasks={postingTasks} />
                  </span>
                ) : null}
                {/* Polite, focus-free notice when the PR chip appears mid-chat. */}
                <span role="status" className="sr-only">
                  {pullRequestAnnouncement}
                </span>
              </div>
            </ComposerContextBar>
          ) : remoteContext ? (
            <ComposerContextBar
              mode={autoHideContext && hasMessages ? "hidden" : "full"}
              inputRef={inputRef}
            >
              <div
                data-composer-eyebrow=""
                className="relative z-0 mx-3 flex min-h-8 min-w-0 items-center gap-0.5 rounded-t-card bg-[color-mix(in_srgb,var(--theme-sidebar)_80%,var(--theme-canvas))] px-1.5 pb-2 pt-1"
              >
                {remoteContext}
              </div>
            </ComposerContextBar>
          ) : null}
          <div
            className="composer-shell relative z-10 -mt-1 bg-popover p-2.5 shadow-composer"
            onDragOver={handleDragOver}
            onDragLeave={handleDragLeave}
            onDrop={handleDrop}
          >
            {surfaces.attachments && fileDragActive ? (
              <div
                aria-hidden="true"
                data-composer-drop-target
                className="composer-drop-overlay pointer-events-none absolute inset-0 z-30 grid place-items-center bg-popover"
              >
                <span className="composer-drop-overlay absolute inset-0 bg-status-accent-surface" />
                <span className="relative flex items-center gap-2 text-small-strong font-medium text-accent-text">
                  <Paperclip className="size-4" aria-hidden="true" />
                  Drop to attach
                </span>
              </div>
            ) : null}
            {surfaces.attachments ? (
              <span id={attachmentDescriptionId} className="sr-only">
                Drag files here or paste an image to attach it. Use Attach files or images to choose
                files with the keyboard.
              </span>
            ) : null}
            {selectedSkill ? (
              <div className="mb-1.5 flex items-center px-1.5">
                <div
                  className={cn(
                    "flex min-w-0 max-w-full items-center gap-1.5 rounded-control px-2 py-1 text-small",
                    selectedSkillState?.state === "valid"
                      ? "bg-status-accent-surface text-primary"
                      : selectedSkillState?.state === "checking"
                        ? "bg-control text-secondary"
                        : "bg-status-warning-surface text-primary",
                  )}
                  title={
                    selectedSkillState?.state === "valid"
                      ? `${skillSourceLabel(selectedSkill.invocation.source)} skill`
                      : selectedSkillState?.reason
                  }
                >
                  {selectedSkillState?.state === "checking" ? (
                    <Loader2
                      aria-hidden="true"
                      className="size-3.5 shrink-0 motion-safe:animate-spin motion-reduce:animate-none"
                    />
                  ) : (
                    <AidenIcon aria-hidden="true" className="size-3.5 shrink-0 text-accent-text" />
                  )}
                  <span className="truncate font-medium">
                    {selectedSkill.invocation.displayName}
                  </span>
                  <span className="shrink-0 text-mini text-tertiary">
                    {selectedSkillState?.state === "valid"
                      ? skillSourceLabel(selectedSkill.invocation.source)
                      : selectedSkillState?.state === "checking"
                        ? "Checking"
                        : "Unavailable"}
                  </span>
                  <button
                    type="button"
                    disabled={composerInputLocked}
                    onClick={() => {
                      dispatchSkillSelection({ type: "remove" });
                      bumpComposerDraftRevision(chatId);
                      requestAnimationFrame(() =>
                        inputRef?.current?.focus({ preventScroll: true }),
                      );
                    }}
                    aria-label={`Remove ${selectedSkill.invocation.displayName} skill from message`}
                    className="grid size-10 shrink-0 place-items-center rounded-control text-tertiary transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover hover:text-primary focus-visible:bg-list-selection focus-visible:text-primary"
                  >
                    <X aria-hidden="true" className="size-3.5" />
                  </button>
                </div>
                <span className="sr-only" role="status" aria-live="polite">
                  {selectedSkillState?.state === "valid"
                    ? `${selectedSkill.invocation.displayName} skill selected.`
                    : selectedSkillState?.reason}
                </span>
              </div>
            ) : null}
            <ComposerMentionChips
              mentions={mentions}
              disabled={composerInputLocked}
              onRemove={(path) => {
                removeMention(path);
                requestAnimationFrame(() => inputRef?.current?.focus({ preventScroll: true }));
              }}
            />
            <span className="sr-only" role="status" aria-live="polite">
              {mentionAnnouncement}
            </span>
            {quotes.length > 0 ? (
              <React.Suspense fallback={null}>
                <LazyQuoteChips
                  quotes={quotes}
                  mode="composer"
                  disabled={composerInputLocked}
                  onRemove={(id) => {
                    removeQuote(id);
                    requestAnimationFrame(() => inputRef?.current?.focus({ preventScroll: true }));
                  }}
                />
              </React.Suspense>
            ) : null}
            <GrabbedElementChips
              elements={grabbedElements}
              attachments={attachments}
              mode="composer"
              disabled={composerInputLocked}
              textOnlyModel={visionSupported === false}
              onRemove={(id) => {
                removeGrabbedElement(id);
                requestAnimationFrame(() => inputRef?.current?.focus({ preventScroll: true }));
              }}
            />
            {reviewComments.length > 0 ? (
              <React.Suspense fallback={null}>
                <LazyReviewCommentChips
                  comments={reviewComments}
                  disabled={composerInputLocked}
                  onRemove={(id) => {
                    removeReviewComment(id);
                    requestAnimationFrame(() => inputRef?.current?.focus({ preventScroll: true }));
                  }}
                />
              </React.Suspense>
            ) : null}
            {elementChipsLive && elementChips.length > 0 ? (
              <React.Suspense fallback={null}>
                <DesignElementChips
                  chatId={chatId}
                  disabled={composerInputLocked}
                  onFocusComposer={() =>
                    requestAnimationFrame(() => inputRef?.current?.focus({ preventScroll: true }))
                  }
                />
              </React.Suspense>
            ) : null}
            {visibleAttachments.length > 0 ? (
              <div className="mb-1.5 flex flex-wrap gap-2 px-1.5">
                {visibleAttachments.map((a) => {
                  const isPdf = a.kind === "document";
                  return (
                    <div
                      key={a.id}
                      data-attachment-kind={a.kind}
                      className="group relative flex min-h-10 items-center gap-2 rounded-control bg-control pl-2 pr-0"
                    >
                      {a.kind === "image" && a.data ? (
                        <img
                          src={`data:${a.mimeType};base64,${a.data}`}
                          alt={a.name}
                          className="size-7 rounded object-cover"
                        />
                      ) : isPdf ? (
                        <span
                          aria-hidden="true"
                          className="grid size-7 shrink-0 place-items-center rounded bg-accent/15 text-accent-text"
                        >
                          <FileText className="size-4" />
                        </span>
                      ) : (
                        <FileText className="size-4 shrink-0 text-tertiary" />
                      )}
                      {isPdf ? (
                        <div className="min-w-0 py-1">
                          <div className="max-w-[10rem] truncate text-small font-medium leading-tight text-primary">
                            {a.name}
                          </div>
                          <div className="text-mini leading-tight text-tertiary">
                            {formatAttachmentSize(a.size)} ·{" "}
                            {pdfSupported === undefined
                              ? "PDF"
                              : pdfSupported
                                ? "Native PDF"
                                : "Text only"}
                          </div>
                        </div>
                      ) : (
                        <span className="max-w-[10rem] truncate text-small">{a.name}</span>
                      )}
                      <button
                        type="button"
                        disabled={composerInputLocked}
                        onClick={() => removeAttachment(a.id)}
                        aria-label={`Remove ${a.name}`}
                        className="grid size-10 shrink-0 place-items-center rounded-control text-tertiary outline-none transition-[background-color,box-shadow,color] duration-(--motion-duration) ease-standard hover:bg-list-hover hover:text-primary active:bg-list-selection focus-visible:bg-list-selection"
                      >
                        <X aria-hidden="true" className="size-3.5" />
                      </button>
                    </div>
                  );
                })}
              </div>
            ) : null}
            <Textarea
              ref={resolvedInputRef}
              // Approval keys stay off while this holds a draft, wherever focus is; the
              // value marks staged attachments or a skill that the text alone doesn't show.
              data-message-draft={
                attachments.length > 0 ||
                grabbedElements.length > 0 ||
                reviewComments.length > 0 ||
                quotes.length > 0 ||
                mentions.length > 0 ||
                selectedSkill
                  ? "attached"
                  : ""
              }
              data-focus-region-entry
              value={composerValue}
              readOnly={composerInputLocked || firstSendPending || dictationPreviewing}
              aria-busy={
                composerInputLocked || firstSendPending || dictationPreviewing || undefined
              }
              onChange={(event) => {
                if (firstSendPendingRef.current || dictationPreviewing) return;
                const detachingHistory = historyOpen;
                if (detachingHistory) {
                  cancelHistoryCaretRaf();
                  updateHistoryState(detachComposerHistory());
                }
                setText(event.target.value);
                updateSelection({
                  start: event.target.selectionStart,
                  end: event.target.selectionEnd,
                });
                // A recalled `/command`, `$skill` or `@mention` stays plain text on the first edit.
                if (detachingHistory)
                  dismissActiveTriggersFor(event.target.value, event.target.selectionStart);
                // Until live words appear, dictation follows the caret.
                if (dictationAnchorRef.current) {
                  setDictationAnchor({
                    start: event.target.selectionStart,
                    end: event.target.selectionEnd,
                  });
                }
              }}
              onPointerDown={(event) => {
                if (historyOpen) {
                  detachHistory(event.currentTarget.selectionStart ?? text.length);
                }
              }}
              onKeyDown={handleKeyDown}
              onPaste={handlePaste}
              onSelect={(event) => {
                // Positions inside live dictation words do not exist in the draft.
                if (dictationPreviewing) return;
                updateSelection({
                  start: event.currentTarget.selectionStart,
                  end: event.currentTarget.selectionEnd,
                });
                if (dictationAnchorRef.current) {
                  setDictationAnchor({
                    start: event.currentTarget.selectionStart,
                    end: event.currentTarget.selectionEnd,
                  });
                }
              }}
              onCompositionStart={(event) => {
                markSlashInteraction();
                if (historyOpen) {
                  detachHistory(event.currentTarget.selectionStart ?? text.length);
                }
                setComposing(true);
              }}
              onCompositionEnd={(event) => {
                markSlashInteraction();
                setComposing(false);
                updateSelection({
                  start: event.currentTarget.selectionStart,
                  end: event.currentTarget.selectionEnd,
                });
              }}
              onBlur={(event) => {
                flushComposerDraft(chatId);
                if (slashSession && !sessionCommandBusyRef.current) dismissSlash();
                if (mentionTrigger) setMentionDismissedAt(mentionTrigger.start);
                if (historyOpen) {
                  detachHistory(event.currentTarget.selectionStart ?? text.length);
                }
              }}
              onFocus={() => {
                markSlashInteraction();
                setMentionDismissedAt(null);
              }}
              aria-autocomplete={slashSession || mentionTrigger || historyOpen ? "list" : undefined}
              aria-describedby={
                [
                  surfaces.attachments ? attachmentDescriptionId : null,
                  sendBlockedReason ? sendBlockedId : null,
                ]
                  .filter(Boolean)
                  .join(" ") || undefined
              }
              aria-controls={
                slashSession
                  ? COMPOSER_SLASH_PALETTE_ID
                  : mentionTrigger
                    ? COMPOSER_MENTION_PICKER_ID
                    : historyOpen
                      ? COMPOSER_HISTORY_POPOVER_ID
                      : undefined
              }
              aria-activedescendant={
                slashSession
                  ? effectiveActiveSlashId
                  : mentionTrigger && activeMention
                    ? mentionOptionId(effectiveMentionIndex)
                    : historyOpen && activeHistoryIndex >= 0
                      ? historyOptionId(activeHistoryIndex)
                      : undefined
              }
              placeholder={
                ready && placeholder
                  ? placeholder
                  : composerPlaceholder({
                      ready,
                      readinessMessage,
                      hasMessages,
                      chatId,
                    })
              }
              className="max-h-48 border-0 bg-transparent px-1.5 outline-none focus:bg-transparent"
              rows={1}
            />
            {sessionCommandStatus || compactionActive ? (
              <div className="flex items-center justify-between gap-2 px-1.5 pb-1">
                <Text as="p" role="status" aria-live="polite" variant="small" color="tertiary">
                  {sessionCommandStatus ?? "Compacting chat…"}
                  {queueDuringCompaction ? " Messages you send now wait until it finishes." : null}
                </Text>
                {compactionActive && onCancelCompact ? (
                  <Button
                    type="button"
                    variant="transparent"
                    size="small"
                    onClick={() => void onCancelCompact()}
                  >
                    Cancel
                  </Button>
                ) : null}
              </div>
            ) : forkSummaryHold ? (
              <Text
                as="p"
                role="status"
                aria-live="polite"
                variant="small"
                color="tertiary"
                className="px-1.5 pb-1"
              >
                {forkSummaryHold === "pending"
                  ? "Summarizing the original chat…"
                  : "The fork's summary didn't finish. Retry it or continue without it."}
                {queueForForkSummary ? " Messages you send now wait until it's settled." : null}
              </Text>
            ) : expiredCacheReturn.offer ? (
              <div className="composer-context-chip-enter flex flex-wrap items-center justify-between gap-x-2 gap-y-1 px-1.5 pb-1">
                <Text as="p" variant="small" color="tertiary" className="min-w-0 text-pretty">
                  The prompt cache expired, so the next message resends ~
                  {formatContextTokenCount(expiredCacheReturn.offer.contextTokens)} tokens.
                </Text>
                <div className="flex shrink-0 items-center gap-1">
                  <Button
                    type="button"
                    variant="muted"
                    size="small"
                    onClick={expiredCacheReturn.accept}
                  >
                    Compact first?
                  </Button>
                  <Button
                    type="button"
                    variant="transparent"
                    size="small"
                    iconOnly
                    aria-label="Dismiss compaction suggestion"
                    onClick={expiredCacheReturn.dismiss}
                  >
                    <X className="size-4" />
                  </Button>
                </div>
              </div>
            ) : null}
            <Text
              as="p"
              id={sendBlockedId}
              role="status"
              variant="small"
              color="secondary"
              className={sendBlockedReason ? "px-1.5 pb-1" : "sr-only"}
            >
              {sendBlockedReason}
            </Text>
            {voice.lastError ? (
              <div role="alert" className="flex flex-wrap items-center gap-2 px-1.5 pb-1">
                <Text variant="small" color="secondary">
                  {voice.lastError} Your draft is still here.
                </Text>
                {onOpenSettings ? (
                  <Button
                    variant="transparent"
                    size="small"
                    onClick={() => onOpenSettings("voice")}
                  >
                    Open voice settings
                  </Button>
                ) : null}
                <Button variant="transparent" size="small" onClick={voice.dismissError}>
                  Dismiss
                </Button>
              </div>
            ) : null}
            {!ready && readinessMessage ? (
              <Text as="p" role="status" variant="small" color="tertiary" className="px-1.5 pb-1">
                {readinessMessage}
                {onOpenSettings && readinessSettingsSection ? (
                  <Button
                    variant="transparent"
                    size="small"
                    onClick={() => onOpenSettings(readinessSettingsSection)}
                  >
                    {CONNECT_PROVIDER_ACTION}
                  </Button>
                ) : null}
              </Text>
            ) : null}
            <div className="composer-footer-row mt-1.5 flex min-w-0 flex-nowrap items-center justify-between gap-x-1.5 gap-y-1">
              <div className="flex shrink-0 items-center gap-1">
                {surfaces.attachments ? (
                  <>
                    <Button
                      variant="transparent"
                      size="small"
                      iconOnly
                      onClick={handleAttach}
                      disabled={attachDisabled}
                      aria-label={
                        attaching ? "Choosing or loading attachments" : "Attach files or images"
                      }
                      aria-keyshortcuts={ariaKeyShortcut(attachBinding)}
                      title={
                        attachBinding
                          ? `Attach files or images (${prettyAccelerator(attachBinding)})`
                          : undefined
                      }
                      aria-busy={attaching || undefined}
                    >
                      {attaching ? (
                        <Loader2 className="motion-safe:animate-spin motion-reduce:animate-none" />
                      ) : (
                        <Plus />
                      )}
                    </Button>
                    <span className="sr-only" role="status" aria-live="polite">
                      {attachmentStatus}
                    </span>
                  </>
                ) : null}
                {surfaces.localContext && approvalsChipShown ? (
                  <div
                    ref={permissionMenuContainerRef}
                    // Approvals are the user's to change: Aiden Live never opens or picks them.
                    data-live-guard="you"
                    className="composer-permission-control group/access relative min-h-8 w-auto max-w-52 shrink-0"
                    data-open={permissionMenuOpen || undefined}
                    onBlur={(event) => {
                      if (!event.currentTarget.contains(event.relatedTarget)) {
                        cancelPermissionFocusRaf();
                        setPermissionMenuOpen(false);
                      }
                    }}
                  >
                    <button
                      type="button"
                      aria-label={`Approvals: ${approvalsLabel}. Show options.`}
                      aria-expanded={permissionMenuOpen}
                      aria-controls={permissionOptionsId}
                      title={approvalsHelp}
                      onClick={() => {
                        setPermissionMenuOpen((open) => {
                          const next = !open;
                          if (next) dismissSlash();
                          return next;
                        });
                      }}
                      onKeyDown={(event) => {
                        if (!["ArrowUp", "ArrowDown", "Enter", " "].includes(event.key)) return;
                        event.preventDefault();
                        dismissSlash();
                        setPermissionMenuOpen(true);
                        cancelPermissionFocusRaf();
                        permissionFocusRafRef.current = requestAnimationFrame(() => {
                          permissionFocusRafRef.current = null;
                          permissionControlRef.current?.focus();
                        });
                      }}
                      className="composer-permission-trigger relative flex min-h-8 w-full items-center gap-2 overflow-hidden whitespace-nowrap rounded-control bg-transparent px-3 py-1 text-regular outline-none transition-[background-color,opacity] duration-(--motion-duration) ease-standard hover:bg-list-hover active:bg-list-selection"
                    >
                      <ApprovalsIcon
                        className={cn(
                          "size-4 shrink-0",
                          APPROVAL_CHOICE_ICONS[chipChoice].className,
                        )}
                      />
                      <span className="composer-permission-label min-w-0 truncate">
                        {permissionSaving ? "Updating…" : approvalsLabel}
                      </span>
                    </button>
                    {approvalChoices.length === 0 ? (
                      <div
                        id={permissionOptionsId}
                        className="invisible pointer-events-none absolute bottom-full left-0 z-20 flex min-w-34 translate-y-1 flex-col items-stretch overflow-hidden rounded-popover bg-popover p-1 opacity-0 shadow-popover transition-[opacity,transform,visibility] duration-(--motion-duration) ease-standard group-data-[open=true]/access:visible group-data-[open=true]/access:pointer-events-auto group-data-[open=true]/access:translate-y-0 group-data-[open=true]/access:opacity-100"
                      >
                        {/* Chat only is a workspace setting, changed where it was set. */}
                        <button
                          ref={permissionControlRef}
                          type="button"
                          onClick={() => {
                            setPermissionMenuOpen(false);
                            if (workspaceSettingsId)
                              openWorkspaceSettings(workspaceSettingsId, "general");
                          }}
                          className="flex min-h-8 w-full items-center gap-2 overflow-hidden whitespace-nowrap rounded-control px-3 py-1 text-regular outline-none transition-[background-color,box-shadow,color] duration-(--motion-duration) ease-standard hover:bg-list-hover focus-visible:bg-list-selection active:bg-list-selection"
                        >
                          <SlidersHorizontal className="size-4 shrink-0 text-secondary" />
                          <span className="truncate">Workspace settings…</span>
                        </button>
                      </div>
                    ) : (
                      <div
                        id={permissionOptionsId}
                        role="radiogroup"
                        aria-label="Approvals"
                        aria-disabled={
                          !workspace ||
                          permissionSaving ||
                          isGenerating ||
                          sending ||
                          gitOperationBusy ||
                          Boolean(workspaceChangeBlockedReason) ||
                          undefined
                        }
                        className="invisible pointer-events-none absolute bottom-full left-0 z-20 flex min-w-34 translate-y-1 flex-col items-stretch overflow-hidden rounded-popover bg-popover p-1 opacity-0 shadow-popover transition-[opacity,transform,visibility] duration-(--motion-duration) ease-standard group-data-[open=true]/access:visible group-data-[open=true]/access:pointer-events-auto group-data-[open=true]/access:translate-y-0 group-data-[open=true]/access:opacity-100"
                      >
                        {approvalChoices.map((value, index) => {
                          const meta = APPROVAL_CHOICE_ICONS[value];
                          const Icon = meta.icon;
                          const label = approvalChoiceLabel(value);
                          const selected = value === currentApprovalChoice;
                          const disabled =
                            !workspace ||
                            permissionSaving ||
                            isGenerating ||
                            sending ||
                            gitOperationBusy ||
                            Boolean(workspaceChangeBlockedReason);
                          return (
                            <button
                              ref={selected ? permissionControlRef : undefined}
                              key={value}
                              type="button"
                              role="radio"
                              aria-checked={selected}
                              aria-label={
                                workspaceChangeBlockedReason
                                  ? `Approvals: ${label}. ${workspaceChangeBlockedReason}.`
                                  : isGenerating || sending
                                    ? `Approvals: ${label}. Finish or stop the current response to change approvals.`
                                    : `Approvals: ${label}`
                              }
                              aria-describedby={
                                value === "never" && !noWorkspace
                                  ? neverAskDescriptionId
                                  : undefined
                              }
                              title={
                                value === "settings" || value === "chat-only"
                                  ? undefined
                                  : approvalModeHelp(value, localComputerNoun(platform))
                              }
                              tabIndex={selected ? 0 : -1}
                              aria-disabled={disabled || undefined}
                              onClick={(event) => {
                                if (disabled) return;
                                void chooseApprovals(value);
                                if (event.detail > 0) {
                                  setPermissionMenuOpen(false);
                                  inputRef?.current?.focus({ preventScroll: true });
                                }
                              }}
                              onKeyDown={(event) => {
                                if (disabled) return;
                                if (event.key === "Enter" || event.key === " ") {
                                  event.preventDefault();
                                  if (value !== currentApprovalChoice) void chooseApprovals(value);
                                  return;
                                }
                                let nextIndex: number | undefined;
                                if (event.key === "ArrowDown" || event.key === "ArrowRight") {
                                  nextIndex = (index + 1) % approvalChoices.length;
                                }
                                if (event.key === "ArrowUp" || event.key === "ArrowLeft") {
                                  nextIndex =
                                    (index - 1 + approvalChoices.length) % approvalChoices.length;
                                }
                                if (event.key === "Home") nextIndex = 0;
                                if (event.key === "End") nextIndex = approvalChoices.length - 1;
                                if (nextIndex === undefined) return;
                                event.preventDefault();
                                const radios =
                                  event.currentTarget.parentElement?.querySelectorAll<HTMLButtonElement>(
                                    '[role="radio"]',
                                  );
                                radios?.[nextIndex]?.focus();
                              }}
                              className={cn(
                                "flex min-h-8 w-full flex-none items-start gap-2 rounded-control px-3 py-1.5 text-left text-regular outline-none transition-[background-color,box-shadow,color] duration-(--motion-duration) ease-standard [--keyboard-focus-offset:-2px] aria-disabled:cursor-default",
                                selected
                                  ? "bg-popover shadow-control"
                                  : "hover:bg-list-hover active:bg-list-selection focus-visible:bg-list-selection",
                              )}
                            >
                              <Icon className={cn("mt-0.5 size-4 shrink-0", meta.className)} />
                              <span className="min-w-0">
                                <span className="block truncate">{label}</span>
                                {value === "never" && !noWorkspace ? (
                                  <Text
                                    id={neverAskDescriptionId}
                                    as="span"
                                    variant="small"
                                    color="secondary"
                                    className="block w-44 text-pretty"
                                  >
                                    Runs commands, changes files and uses Computer Use without
                                    asking. Your block rules and hooks apply.
                                  </Text>
                                ) : null}
                              </span>
                            </button>
                          );
                        })}
                      </div>
                    )}
                  </div>
                ) : null}
              </div>
              <div className="composer-action-row ml-auto flex min-w-0 flex-1 items-center justify-end gap-1.5">
                {voice.transcribing && voice.loadingModel ? (
                  <span
                    className="max-w-56 truncate text-small text-secondary"
                    role="status"
                    aria-live="polite"
                  >
                    Loading model…
                  </span>
                ) : null}
                {/* The owner chose a quieter composer beside the design canvas, so design mode hides the context meter. */}
                {designControls?.on ? null : contextMeter}
                {thinkingControl}
                {modelPicker}
                <Button
                  variant={voice.recording ? "destructive" : "transparent"}
                  size="small"
                  iconOnly
                  disabled={
                    voice.transcribing ||
                    (isGenerating && !onQueue) ||
                    sending ||
                    composerInputLocked ||
                    (liveLaunch.sessionActive && !voice.recording)
                  }
                  title={
                    liveLaunch.sessionActive && !voice.recording
                      ? "Aiden Live is using the microphone"
                      : undefined
                  }
                  onClick={() => (voice.recording ? voice.stop() : voice.start())}
                  aria-label={voice.recording ? "Stop recording" : "Start voice input"}
                >
                  {voice.transcribing ? (
                    <Loader2 className="motion-safe:animate-spin motion-reduce:animate-none" />
                  ) : (
                    <Mic
                      className={cn(
                        voice.recording && "motion-safe:animate-pulse motion-reduce:animate-none",
                      )}
                    />
                  )}
                </Button>
                {onQueue && isGenerating ? (
                  <BusySendButton
                    mode={busyMode}
                    canSubmit={canSend}
                    steerAvailable={steerEligible}
                    onModeChange={setBusyMode}
                    onSubmit={(mode) => void submit(mode)}
                  />
                ) : null}
                {isGenerating ? (
                  <Button
                    variant="filled"
                    size="small"
                    iconOnly
                    onClick={onStop}
                    disabled={!canStopGeneration}
                    aria-label="Stop generating"
                    aria-keyshortcuts={["Escape", ariaKeyShortcut(stopBinding)]
                      .filter(Boolean)
                      .join(" ")}
                    title={
                      stopBinding
                        ? `Stop generating (${prettyAccelerator(stopBinding)}, or Esc from an empty message)`
                        : "Stop generating (Esc from an empty message)"
                    }
                  >
                    <Square className="fill-current" />
                  </Button>
                ) : primaryAction.action === "live" ? (
                  <Button
                    variant="filled"
                    size="small"
                    iconOnly
                    // A solid, inverted fill tells voice apart from the accent Send it replaces.
                    className="bg-primary text-background hover:bg-primary/85 active:bg-primary/75 focus-visible:bg-primary/85"
                    // Live never presses its own start button from inside a session.
                    data-live-guard="you"
                    aria-label={composerLiveLabel(liveLaunch.needsSetup)}
                    aria-haspopup={liveLaunch.needsSetup ? "dialog" : undefined}
                    aria-keyshortcuts={ariaKeyShortcut(liveBinding)}
                    title={
                      liveBinding
                        ? `${composerLiveLabel(liveLaunch.needsSetup)} (${prettyAccelerator(liveBinding)})`
                        : composerLiveLabel(liveLaunch.needsSetup)
                    }
                    onClick={() => void pressComposerLive(primaryAction.shownAt)}
                  >
                    <AudioLines />
                  </Button>
                ) : (
                  <Button
                    variant="accent"
                    size="small"
                    iconOnly
                    disabled={!canSend}
                    onClick={() => void submit()}
                    aria-label={queueing ? "Queue message" : "Send message"}
                  >
                    {queueing ? <ListPlus /> : <ArrowUp />}
                  </Button>
                )}
              </div>
            </div>
          </div>
        </div>
      </div>
      {voice.awaitingRecordedRetryConsent ? (
        <React.Suspense fallback={null}>
          <LazyRecordedRetryConsentDialog
            open={voice.awaitingRecordedRetryConsent}
            confirmLabel="Retry with recording"
            returnFocus={() => inputRef?.current ?? null}
            onResolve={(approved) => voice.resolveRecordedRetryConsent(approved)}
          />
        </React.Suspense>
      ) : null}
      <Dialog
        open={renameDialogOpen}
        onOpenChange={setRenameDialogOpen}
        title="Rename chat"
        description="Choose a concise title for this conversation."
        confirmLabel="Rename"
        confirmDisabled={!renameTitle.trim() || !onRenameChat}
        busy={renaming}
        returnFocus={() => inputRef?.current ?? null}
        onConfirm={saveRename}
      >
        {renameDialogOpen ? (
          <React.Suspense fallback={null}>
            <LazyRenameChatDialogBody
              renameTitle={renameTitle}
              onRenameTitleChange={setRenameTitle}
              onSaveRename={() => void saveRename()}
            />
          </React.Suspense>
        ) : null}
      </Dialog>
      <Dialog
        open={forkDialogVisible}
        onOpenChange={(open) => {
          setForkDialogOpen(open);
          if (!open) setForkQuery("");
        }}
        title="Fork from a completed turn"
        description={`Fork keeps visible messages and attachments through the selected response.${
          sessionChat?.botId
            ? ""
            : " Edit in fork keeps everything before that turn's prompt and puts the prompt in the composer."
        } Private reasoning, tool state, and subagent runtime records are omitted.`}
        confirmHidden
        busy={sessionCommandBusy}
        returnFocus={() => inputRef?.current ?? null}
      >
        {forkDialogVisible ? (
          <React.Suspense fallback={null}>
            <LazyForkTurnDialogBody
              forkQuery={forkQuery}
              maxForkQueryCodeUnits={MAX_FORK_QUERY_CODE_UNITS}
              visibleForkTurns={visibleForkTurns}
              completedForkTurnsCount={completedForkTurns.length}
              sessionCommandBusy={sessionCommandBusy}
              forkSummaryTurnIds={forkSummaryTurnIds}
              onForkQueryChange={setForkQuery}
              onForkFromTurn={(messageId, mode) => void forkFromTurn(messageId, mode)}
              onForkWithSummary={(turnId) => {
                setForkDialogOpen(false);
                setForkQuery("");
                onForkWithSummary?.(turnId, "after");
              }}
            />
          </React.Suspense>
        ) : null}
      </Dialog>
      <Dialog
        open={sessionDialogOpen}
        onOpenChange={setSessionDialogOpen}
        title="Session details"
        description="Stored Aiden chat information"
        confirmHidden
        returnFocus={() => inputRef?.current ?? null}
      >
        {sessionDialogOpen && sessionChat ? (
          <React.Suspense fallback={null}>
            <LazySessionDetailsDialogBody sessionChat={sessionChat} workspace={workspace} />
          </React.Suspense>
        ) : null}
      </Dialog>
      <Dialog
        open={logoutChooserOpen}
        onOpenChange={setLogoutChooserOpen}
        title="Sign out of a provider"
        description="Choose an authenticated provider on this device."
        confirmHidden
        returnFocus={() => inputRef?.current ?? null}
      >
        {logoutChooserOpen ? (
          authenticatedProviders.length > 0 ? (
            <div className="space-y-1">
              {authenticatedProviders.map((provider) => (
                <Button
                  key={provider.id}
                  variant="transparent"
                  className="h-auto min-h-11 w-full justify-start px-3 py-2 text-left"
                  onClick={() => {
                    setLogoutProvider(provider);
                    setLogoutChooserOpen(false);
                    setLogoutConfirmOpen(true);
                  }}
                >
                  <ProviderIcon
                    providerId={provider.id}
                    providerLabel={provider.label}
                    className="size-4 text-secondary"
                  />
                  <span>
                    <span className="block text-small-strong">{provider.label}</span>
                    <span className="block text-small text-tertiary">{provider.detail}</span>
                  </span>
                </Button>
              ))}
            </div>
          ) : (
            <Text variant="small" color="secondary">
              There is no authenticated provider to sign out.
            </Text>
          )
        ) : null}
      </Dialog>
      <AlertDialog
        open={logoutConfirmOpen}
        onOpenChange={(open) => {
          setLogoutConfirmOpen(open);
          if (!open && !sessionCommandBusy) setLogoutProvider(undefined);
        }}
        title={`Sign out of ${logoutProvider?.label ?? "this provider"}?`}
        description={
          <Text variant="small" color="secondary">
            This removes Aiden&apos;s encrypted {logoutProvider?.label ?? "provider"} credential
            from this device. Existing chats remain. If no system credential is available, those
            models cannot run until you sign in again.
          </Text>
        }
        confirmLabel="Sign out"
        confirmVariant="destructive"
        busy={sessionCommandBusy}
        keepOpenOnConfirm
        returnFocus={() => inputRef?.current ?? null}
        onConfirm={logoutSelectedProvider}
      />
    </>
  );
});
