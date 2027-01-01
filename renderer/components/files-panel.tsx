import * as React from "react";
import { useQueryClient } from "@tanstack/react-query";
import {
  AlertCircle,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  Copy,
  Eye,
  File,
  FileCode2,
  Folder,
  FolderOpen,
  Globe,
  Link2,
  MessageSquarePlus,
  Pencil,
  Quote,
  RefreshCw,
  Save,
  WrapText,
} from "lucide-react";
import {
  AlertDialog,
  Button,
  Callout,
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuTrigger,
  EmptyState,
  Input,
  Text,
  toast,
} from "./ui";
import {
  buildFileReviewComment,
  formatReviewCommentRangeLabel,
  REVIEW_COMMENT_UNAVAILABLE,
  reviewCommentDelivery,
} from "../lib/review-comment-context";
import { ListSearchField } from "./list-search-field";
import { Markdown } from "./markdown";
import { SelectionQuoteToolbar } from "./selection-quote-toolbar";
import {
  TEXT_QUOTE_UNAVAILABLE,
  textQuoteDelivery,
  type TextQuoteInput,
  type TextQuoteSource,
} from "../lib/text-quote";
import { browserApi, onNotification, workspacesApi } from "../lib/ipc";
import { observeResize } from "../lib/observe-resize";
import { errorMessage } from "../lib/ipc-error";
import { queryKeys, useWorkspaceFileIndex } from "../lib/queries";
import { useHighlightCode } from "../lib/syntax-highlight-hooks";
import { resolveHighlightLanguageForPath } from "../lib/syntax-highlight-languages";
import { cn } from "../lib/ui-utils";
import { useCommandHandler, useShortcutBinding, useShortcutLabel } from "../lib/command-system";
import { ariaKeyShortcut } from "../shared/keybindings";
import { workspaceFileOpenErrorPresentation } from "../lib/workspace-file-open-error";
import type {
  Workspace,
  WorkspaceFileDocument,
  WorkspaceFileEntry,
  WorkspaceFileIndex,
} from "../lib/types";

interface LoadState<T> {
  data: T | null;
  error: string | null;
  loading: boolean;
}

interface SaveIssue {
  code: "changed_on_disk" | "io_error";
  message: string;
}

interface EditorSession {
  query: string;
  expanded: Set<string>;
  selectedPath: string | null;
  documentState: LoadState<WorkspaceFileDocument>;
  draft: string;
  saveError: SaveIssue | null;
  wrap: boolean;
}

export interface FilesEditorState {
  workspaceId?: string;
  path: string | null;
  dirty: boolean;
  saving: boolean;
}

export interface FilesEditorStateChangeOptions {
  /** Increment the lifecycle revision even when dirty/saving booleans stay the same. */
  touch?: boolean;
}

const TREE_ROW_HEIGHT = 28;
const TREE_OVERSCAN = 12;
const DEFAULT_TREE_VIEWPORT_HEIGHT = 600;
const GUTTER_LINE_HEIGHT = 20;
const GUTTER_OVERSCAN = 12;
const GUTTER_VERTICAL_PADDING = 12;
const DEFAULT_GUTTER_VIEWPORT_HEIGHT = 600;
const MAX_INTERACTIVE_GUTTER_LINES = 5_000;
const MAX_LINE_NUMBER_CACHE_ENTRIES = 64;
const lineNumbersCache = new Map<number, string>();

const GUTTER_BUTTON_BASE_CLASS =
  "absolute inset-x-0 block h-5 w-full cursor-pointer border-0 bg-transparent px-2 text-right font-mono leading-5 outline-none transition-colors hover:bg-list-hover hover:text-primary focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-focus-ring";
const GUTTER_BUTTON_SELECTED_CLASS = cn(
  GUTTER_BUTTON_BASE_CLASS,
  "bg-status-accent-surface font-medium text-status-accent",
);
const GUTTER_BUTTON_COMMENTED_CLASS = cn(
  GUTTER_BUTTON_BASE_CLASS,
  "bg-status-accent-surface/50 text-accent-text",
);

export interface FileEditorCommentRange {
  startLine: number;
  endLine: number;
}

export interface FileEditorGutterHandle {
  syncScrollTop: (scrollTop: number) => void;
}

const EMPTY_COMMENTED_RANGES: ReadonlyArray<FileEditorCommentRange> = [];

function readGutterLine(eventTarget: EventTarget | null): number | null {
  const target =
    eventTarget instanceof Element
      ? eventTarget.closest<HTMLButtonElement>("button[data-file-gutter-line]")
      : null;
  if (!target) return null;
  const rawLine = target.dataset.fileGutterLine;
  if (!rawLine) return null;
  const lineNumber = Number.parseInt(rawLine, 10);
  return Number.isFinite(lineNumber) && lineNumber >= 1 ? lineNumber : null;
}

export function isMarkdownPath(path: string | null): boolean {
  return Boolean(path && /\.(?:md|mdx|markdown)$/iu.test(path));
}

function selectedTextWithinElement(container: Element | null): string {
  if (!container || typeof window === "undefined" || typeof window.getSelection !== "function") {
    return "";
  }
  const selection = window.getSelection();
  if (!selection || selection.isCollapsed || selection.rangeCount === 0) return "";
  const range = selection.getRangeAt(0);
  return container.contains(range.startContainer) && container.contains(range.endContainer)
    ? selection.toString()
    : "";
}

/** Count 1-based line number at offset `end` without allocating a substring slice or array. */
export function countTextLinesUpTo(text: string, end: number): number {
  const limit = Math.max(0, Math.min(text.length, end));
  let count = 1;
  let pos = -1;
  while ((pos = text.indexOf("\n", pos + 1)) !== -1 && pos < limit) {
    count += 1;
  }
  return count;
}

/** Count lines without splitting the entire document into an intermediate string array. */
export function countTextLines(text: string): number {
  return countTextLinesUpTo(text, text.length);
}

/** Build or reuse a cached line-number column string for `lineCount` lines. */
export function formatLineNumbers(lineCount: number): string {
  const safeCount = Math.max(1, lineCount);
  const cached = lineNumbersCache.get(safeCount);
  if (cached !== undefined) return cached;
  const parts = new Array<string>(safeCount);
  for (let index = 0; index < safeCount; index += 1) parts[index] = String(index + 1);
  const formatted = parts.join("\n");
  if (lineNumbersCache.size >= MAX_LINE_NUMBER_CACHE_ENTRIES) {
    const oldestKey = lineNumbersCache.keys().next().value;
    if (oldestKey !== undefined) lineNumbersCache.delete(oldestKey);
  }
  lineNumbersCache.set(safeCount, formatted);
  return formatted;
}

function useFileIndex(workspaceId: string | undefined, active: boolean) {
  const query = useWorkspaceFileIndex(workspaceId, active);
  const { refetch } = query;
  const refresh = React.useCallback(async () => {
    if (!workspaceId) return;
    await refetch();
  }, [refetch, workspaceId]);
  return {
    data: workspaceId ? (query.data ?? null) : null,
    error:
      workspaceId && query.error
        ? errorMessage(query.error, "Aiden could not index this workspace.")
        : null,
    loading: workspaceId ? query.isFetching : false,
    refresh,
  };
}

function fileIcon(entry: WorkspaceFileEntry, expanded: boolean) {
  if (entry.kind === "directory") {
    return expanded ? <FolderOpen className="size-3.5" /> : <Folder className="size-3.5" />;
  }
  if (entry.symbolic) return <Link2 className="size-3.5" />;
  return <File className="size-3.5" />;
}

function expandAncestors(path: string, current: Set<string>): Set<string> {
  const next = new Set(current);
  const parts = path.split("/");
  parts.pop();
  let parent = "";
  for (const part of parts) {
    parent = parent ? `${parent}/${part}` : part;
    next.add(parent);
  }
  return next;
}

function FileIndexSkeleton() {
  return (
    <div className="space-y-1 p-2" aria-label="Loading workspace files">
      {[62, 78, 54, 84, 68, 58].map((width, index) => (
        <div
          key={index}
          className="flex h-7 items-center gap-2 px-2"
          style={{ paddingLeft: 8 + (index % 3) * 12 }}
        >
          <span className="size-3.5 rounded-xs bg-control motion-safe:animate-pulse motion-reduce:animate-none" />
          <span
            className="h-2 rounded-pill bg-control motion-safe:animate-pulse motion-reduce:animate-none"
            style={{ width: `${width}%` }}
          />
        </div>
      ))}
    </div>
  );
}

function EditorSkeleton() {
  return (
    <div className="space-y-2 p-4" aria-label="Loading file">
      {[88, 66, 94, 58, 74, 82, 52, 90].map((width, index) => (
        <div key={index} className="flex items-center gap-3">
          <span className="h-2 w-5 rounded-pill bg-control motion-safe:animate-pulse motion-reduce:animate-none" />
          <span
            className="h-2 rounded-pill bg-control motion-safe:animate-pulse motion-reduce:animate-none"
            style={{ width: `${width}%` }}
          />
        </div>
      ))}
    </div>
  );
}

interface EditorPaneSnapshot {
  documentState: LoadState<WorkspaceFileDocument>;
  draft: string;
  saveError: SaveIssue | null;
  wrap: boolean;
}

interface FilesEditorPaneHandle {
  refreshOpenFile: () => Promise<void>;
  promptDiscard: (nextPath: string, returnFocusTo: HTMLElement | null) => void;
  captureSnapshot: () => EditorPaneSnapshot;
  restoreWorkspace: (
    nextWorkspaceId: string | undefined,
    restored: EditorPaneSnapshot | null,
    nextPath: string | null,
  ) => void;
}

interface TreeScrollRequest {
  path: string;
  nonce: number;
}

const FilesTreePane = React.memo(function FilesTreePane({
  workspaceId,
  compact,
  showTree,
  query,
  onQueryChange,
  searchRef,
  expanded,
  selectedPath,
  indexData,
  indexError,
  indexLoading,
  onRefresh,
  onSelectEntry,
  interactionBlocked,
  interactionBlockedReason,
  fileButtonRefs,
  scrollRequest,
}: {
  workspaceId: string | undefined;
  compact: boolean;
  showTree: boolean;
  query: string;
  onQueryChange: (value: string) => void;
  searchRef: React.RefObject<HTMLInputElement | null>;
  expanded: Set<string>;
  selectedPath: string | null;
  indexData: WorkspaceFileIndex | null;
  indexError: string | null;
  indexLoading: boolean;
  onRefresh: () => void;
  onSelectEntry: (entry: WorkspaceFileEntry) => void;
  interactionBlocked: boolean;
  interactionBlockedReason?: string | null;
  fileButtonRefs: React.RefObject<Map<string, HTMLButtonElement>>;
  scrollRequest: TreeScrollRequest | null;
}) {
  const treeScrollRef = React.useRef<HTMLDivElement>(null);
  const [scrollTop, setScrollTop] = React.useState(0);
  const [viewportHeight, setViewportHeight] = React.useState(0);
  const handledScrollNonceRef = React.useRef(0);

  React.useEffect(() => {
    const container = treeScrollRef.current;
    if (!container) return;
    const updateHeight = () => setViewportHeight(container.clientHeight);
    updateHeight();
    return observeResize(container, updateHeight);
  }, [showTree, workspaceId]);

  const allEntries = React.useMemo(() => indexData?.entries ?? [], [indexData?.entries]);
  const normalizedQuery = query.trim().toLocaleLowerCase();
  const visibleEntries = React.useMemo(() => {
    if (normalizedQuery) {
      return allEntries.filter(
        (entry) =>
          entry.kind === "file" && entry.path.toLocaleLowerCase().includes(normalizedQuery),
      );
    }
    return allEntries.filter((entry) => {
      if (!entry.parentPath) return true;
      const ancestors = entry.parentPath.split("/");
      let current = "";
      for (const ancestor of ancestors) {
        current = current ? `${current}/${ancestor}` : ancestor;
        if (!expanded.has(current)) return false;
      }
      return true;
    });
  }, [allEntries, expanded, normalizedQuery]);

  React.useEffect(() => {
    if (treeScrollRef.current) treeScrollRef.current.scrollTop = 0;
    setScrollTop(0);
  }, [normalizedQuery, workspaceId]);

  React.useLayoutEffect(() => {
    if (!showTree || !scrollRequest || scrollRequest.nonce === handledScrollNonceRef.current)
      return;
    const index = visibleEntries.findIndex((entry) => entry.path === scrollRequest.path);
    if (index < 0) return;
    handledScrollNonceRef.current = scrollRequest.nonce;
    const container = treeScrollRef.current;
    const effectiveHeight = viewportHeight > 0 ? viewportHeight : DEFAULT_TREE_VIEWPORT_HEIGHT;
    const itemTop = index * TREE_ROW_HEIGHT;
    const currentTop = container?.scrollTop ?? scrollTop;
    if (itemTop < currentTop || itemTop + TREE_ROW_HEIGHT > currentTop + effectiveHeight) {
      const nextTop = Math.max(0, itemTop - Math.max(0, effectiveHeight - TREE_ROW_HEIGHT) / 2);
      if (container) container.scrollTop = nextTop;
      setScrollTop(nextTop);
    }
    const frame = window.requestAnimationFrame(() => {
      const button = fileButtonRefs.current.get(scrollRequest.path);
      button?.scrollIntoView({ block: "nearest" });
      button?.focus({ preventScroll: true });
    });
    return () => window.cancelAnimationFrame(frame);
  }, [fileButtonRefs, scrollRequest, scrollTop, showTree, viewportHeight, visibleEntries]);

  const effectiveViewportHeight =
    viewportHeight > 0 ? viewportHeight : DEFAULT_TREE_VIEWPORT_HEIGHT;
  const totalCount = visibleEntries.length;
  const startIndex = Math.max(0, Math.floor(scrollTop / TREE_ROW_HEIGHT) - TREE_OVERSCAN);
  const visibleCount = Math.ceil(effectiveViewportHeight / TREE_ROW_HEIGHT);
  const endIndex = Math.min(
    totalCount,
    Math.max(0, Math.floor(scrollTop / TREE_ROW_HEIGHT)) + visibleCount + TREE_OVERSCAN,
  );
  const slicedEntries = visibleEntries.slice(startIndex, endIndex);

  return (
    <section
      aria-label="Workspace files"
      className={cn(
        "flex min-h-0 w-[190px] shrink-0 flex-col border-r border-separator bg-sidebar",
        compact && "w-full border-r-0",
        !showTree && "hidden",
      )}
    >
      <div className="flex h-10 shrink-0 items-center gap-1.5 border-b border-separator px-2">
        <ListSearchField
          noun="workspace files"
          value={query}
          onChange={onQueryChange}
          placeholder="Search files"
          fullWidth
          inputRef={searchRef}
          className="h-7 min-w-0 flex-1"
        />
        <Button
          variant="transparent"
          size="small"
          iconOnly
          onClick={onRefresh}
          disabled={indexLoading || interactionBlocked}
          aria-label="Refresh files"
          title="Refresh files"
        >
          <RefreshCw className={cn(indexLoading && "opacity-60")} />
        </Button>
      </div>

      <div
        ref={treeScrollRef}
        onScroll={(event) => setScrollTop(event.currentTarget.scrollTop)}
        className="min-h-0 flex-1 overflow-y-auto p-1.5"
      >
        {indexLoading && !indexData ? (
          <FileIndexSkeleton />
        ) : indexError && !indexData ? (
          <div className="flex h-full flex-col items-center justify-center gap-2 px-4 text-center">
            <AlertCircle className="size-5 text-status-red" />
            <Text variant="small" color="secondary" as="p">
              {indexError}
            </Text>
            <Button size="small" onClick={onRefresh}>
              Try again
            </Button>
          </div>
        ) : allEntries.length === 0 ? (
          <EmptyState
            className="h-full px-3"
            title="Empty workspace"
            description="Files created in this folder will appear here after a refresh."
          />
        ) : visibleEntries.length === 0 ? (
          <EmptyState
            className="h-full px-3"
            title="No matching files"
            description="Try a shorter name or path."
          />
        ) : (
          <div style={{ height: totalCount * TREE_ROW_HEIGHT, position: "relative" }}>
            <div
              style={{
                position: "absolute",
                top: 0,
                left: 0,
                right: 0,
                transform: `translateY(${startIndex * TREE_ROW_HEIGHT}px)`,
              }}
            >
              {slicedEntries.map((entry) => {
                const isExpanded = expanded.has(entry.path);
                const selected = selectedPath === entry.path;
                return (
                  <button
                    key={entry.path}
                    ref={(element) => {
                      if (element) fileButtonRefs.current.set(entry.path, element);
                      else fileButtonRefs.current.delete(entry.path);
                    }}
                    type="button"
                    onClick={() => onSelectEntry(entry)}
                    disabled={entry.kind === "symlink" || interactionBlocked}
                    aria-expanded={entry.kind === "directory" ? isExpanded : undefined}
                    aria-current={selected ? "true" : undefined}
                    title={interactionBlockedReason ?? entry.path}
                    className={cn(
                      "flex h-7 w-full items-center gap-1 rounded-control pr-1.5 text-left text-small outline-none transition-colors duration-(--motion-duration) ease-standard focus-visible:bg-list-selection disabled:opacity-45",
                      selected
                        ? "bg-list-selection text-primary"
                        : "text-secondary hover:bg-list-hover hover:text-primary active:bg-list-selection",
                    )}
                    style={{ paddingLeft: 4 + (normalizedQuery ? 0 : entry.depth * 12) }}
                  >
                    <span className="grid size-4 shrink-0 place-items-center text-tertiary">
                      {entry.kind === "directory" ? (
                        isExpanded ? (
                          <ChevronDown className="size-3" />
                        ) : (
                          <ChevronRight className="size-3" />
                        )
                      ) : null}
                    </span>
                    <span className="shrink-0 text-tertiary">{fileIcon(entry, isExpanded)}</span>
                    <span className="min-w-0 flex-1 truncate">
                      {normalizedQuery ? entry.path : entry.name}
                    </span>
                  </button>
                );
              })}
            </div>
          </div>
        )}
      </div>
      {indexData?.truncated || indexError ? (
        <div className="shrink-0 border-t border-separator px-2.5 py-2 text-mini text-tertiary">
          {indexError
            ? indexData?.truncated
              ? "Refresh failed. Showing the last index, limited to 4,000 entries."
              : "Refresh failed. Showing the last file index."
            : "Large workspace: showing the first 4,000 entries. Search is limited to this index."}
        </div>
      ) : null}
    </section>
  );
});

export const FileEditorGutter = React.memo(function FileEditorGutter({
  handleRef,
  lineCount,
  hidden,
  selectedStartLine,
  selectedEndLine,
  commentedRanges,
  onLineClick,
}: {
  handleRef: React.Ref<FileEditorGutterHandle>;
  lineCount: number;
  hidden: boolean;
  selectedStartLine: number | null;
  selectedEndLine: number | null;
  commentedRanges: ReadonlyArray<FileEditorCommentRange>;
  onLineClick: (lineNumber: number, shiftKey: boolean) => void;
}) {
  const containerRef = React.useRef<HTMLDivElement>(null);
  const lastScrollTopRef = React.useRef(0);
  const [scrollTop, setScrollTop] = React.useState(0);
  const [viewportHeight, setViewportHeight] = React.useState(0);
  const [focusedLine, setFocusedLine] = React.useState<number | null>(null);

  const safeLineCount = Math.max(1, lineCount);
  const isInteractive = safeLineCount <= MAX_INTERACTIVE_GUTTER_LINES;
  const plainLineNumbers = React.useMemo(
    () => (isInteractive ? null : formatLineNumbers(safeLineCount)),
    [isInteractive, safeLineCount],
  );
  const effectiveViewportHeight =
    viewportHeight > 0 ? viewportHeight : DEFAULT_GUTTER_VIEWPORT_HEIGHT;
  const totalLinesHeight = safeLineCount * GUTTER_LINE_HEIGHT;
  const maxScrollTop = Math.max(
    0,
    totalLinesHeight + GUTTER_VERTICAL_PADDING * 2 - effectiveViewportHeight,
  );

  React.useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    if (!hidden && container.scrollTop !== lastScrollTopRef.current) {
      container.scrollTop = lastScrollTopRef.current;
    }
    const updateHeight = () => setViewportHeight(container.clientHeight);
    updateHeight();
    return observeResize(container, updateHeight);
  }, [hidden]);

  // check-aiden-rules: allow no-unreasoned-state-sync clamp virtualized scroll window and focused line pin to shrunk DOM scrollHeight
  React.useEffect(() => {
    const container = containerRef.current;
    if (lastScrollTopRef.current > maxScrollTop) {
      lastScrollTopRef.current = maxScrollTop;
    }
    if (container && container.scrollTop > maxScrollTop) {
      container.scrollTop = maxScrollTop;
    }
    if (scrollTop > maxScrollTop) {
      setScrollTop((current) => (current > maxScrollTop ? maxScrollTop : current));
    }
    if (focusedLine !== null && (!isInteractive || focusedLine > safeLineCount)) {
      setFocusedLine(null);
    }
  }, [focusedLine, isInteractive, maxScrollTop, safeLineCount, scrollTop]);

  React.useImperativeHandle(
    handleRef,
    () => ({
      syncScrollTop: (nextScrollTop: number) => {
        const clamped = Number.isFinite(nextScrollTop) ? Math.max(0, nextScrollTop) : 0;
        lastScrollTopRef.current = clamped;
        if (containerRef.current) {
          containerRef.current.scrollTop = clamped;
        }
        setScrollTop((current) => {
          const currentRow = Math.floor(current / GUTTER_LINE_HEIGHT);
          const nextRow = Math.floor(clamped / GUTTER_LINE_HEIGHT);
          return currentRow === nextRow ? current : clamped;
        });
      },
    }),
    [],
  );

  const handleClick = React.useCallback(
    (event: React.MouseEvent<HTMLDivElement>) => {
      const lineNumber = readGutterLine(event.target);
      if (lineNumber === null) return;
      onLineClick(lineNumber, event.shiftKey);
    },
    [onLineClick],
  );

  const handleFocus = React.useCallback((event: React.FocusEvent<HTMLDivElement>) => {
    const lineNumber = readGutterLine(event.target);
    if (lineNumber !== null) {
      setFocusedLine(lineNumber);
    }
  }, []);

  const handleBlur = React.useCallback((event: React.FocusEvent<HTMLDivElement>) => {
    const nextFocused = event.relatedTarget;
    if (nextFocused instanceof Node && event.currentTarget.contains(nextFocused)) {
      return;
    }
    setFocusedLine(null);
  }, []);

  const effectiveScrollTop = Math.min(scrollTop, maxScrollTop);
  const firstVisibleRow = Math.floor(effectiveScrollTop / GUTTER_LINE_HEIGHT);
  const lastVisibleRow = Math.ceil(
    (effectiveScrollTop + effectiveViewportHeight) / GUTTER_LINE_HEIGHT,
  );
  const startIndex = Math.max(0, firstVisibleRow - GUTTER_OVERSCAN);
  const endIndex = Math.min(safeLineCount, lastVisibleRow + GUTTER_OVERSCAN);
  const hasCommentedRanges = commentedRanges.length > 0;

  const renderLineButton = (lineNumber: number) => {
    const isSelected =
      selectedStartLine !== null &&
      selectedEndLine !== null &&
      lineNumber >= selectedStartLine &&
      lineNumber <= selectedEndLine;
    const isCommented =
      hasCommentedRanges &&
      commentedRanges.some((range) => lineNumber >= range.startLine && lineNumber <= range.endLine);
    return (
      <button
        key={lineNumber}
        type="button"
        data-file-gutter-line={lineNumber}
        data-file-gutter-selected={isSelected ? "true" : undefined}
        data-file-gutter-commented={isCommented ? "true" : undefined}
        aria-label={`Select line ${lineNumber}`}
        style={{ top: (lineNumber - 1) * GUTTER_LINE_HEIGHT }}
        className={
          isSelected
            ? GUTTER_BUTTON_SELECTED_CLASS
            : isCommented
              ? GUTTER_BUTTON_COMMENTED_CLASS
              : GUTTER_BUTTON_BASE_CLASS
        }
      >
        {lineNumber}
      </button>
    );
  };

  const buttons: React.ReactNode[] = [];
  if (isInteractive) {
    const pinnedFocusedLine =
      focusedLine !== null && focusedLine >= 1 && focusedLine <= safeLineCount ? focusedLine : null;
    if (pinnedFocusedLine !== null && pinnedFocusedLine - 1 < startIndex) {
      buttons.push(renderLineButton(pinnedFocusedLine));
    }
    for (let index = startIndex; index < endIndex; index += 1) {
      buttons.push(renderLineButton(index + 1));
    }
    if (pinnedFocusedLine !== null && pinnedFocusedLine - 1 >= endIndex) {
      buttons.push(renderLineButton(pinnedFocusedLine));
    }
  }

  return (
    <div
      ref={containerRef}
      data-file-editor-gutter=""
      onClick={isInteractive ? handleClick : undefined}
      onFocus={isInteractive ? handleFocus : undefined}
      onBlur={isInteractive ? handleBlur : undefined}
      className={cn(
        "min-w-10 overflow-hidden border-r border-separator bg-well py-3 text-right tabular-nums text-tertiary select-none",
        hidden && "hidden",
      )}
    >
      {isInteractive ? (
        <>
          <div
            aria-hidden="true"
            className="invisible h-0 overflow-hidden px-2 font-mono tabular-nums"
          >
            {safeLineCount}
          </div>
          <div style={{ height: totalLinesHeight, position: "relative" }}>{buttons}</div>
        </>
      ) : (
        <pre aria-hidden="true" className="m-0 px-2">
          {plainLineNumbers}
        </pre>
      )}
    </div>
  );
});

function FilesEditorPane({
  workspaceId,
  presentationChatId,
  active,
  compact,
  showEditor,
  selectedPath,
  interactionBlocked,
  interactionBlockedReason,
  fileButtonRefs,
  searchRef,
  backButtonRef,
  textareaRef,
  dirtyRef,
  savingRef,
  onRefreshIndex,
  onEditorStateChange,
  onSelectPathAfterDiscard,
  onBackToTree,
  ref,
}: {
  workspaceId: string | undefined;
  presentationChatId?: string | null;
  active: boolean;
  compact: boolean;
  showEditor: boolean;
  selectedPath: string | null;
  interactionBlocked: boolean;
  interactionBlockedReason?: string | null;
  fileButtonRefs: React.RefObject<Map<string, HTMLButtonElement>>;
  searchRef: React.RefObject<HTMLInputElement | null>;
  backButtonRef: React.RefObject<HTMLButtonElement | null>;
  textareaRef: React.RefObject<HTMLTextAreaElement | null>;
  dirtyRef: React.RefObject<boolean>;
  savingRef: React.RefObject<boolean>;
  onRefreshIndex: () => Promise<void>;
  onEditorStateChange?: (state: FilesEditorState, options?: FilesEditorStateChangeOptions) => void;
  onSelectPathAfterDiscard: (nextPath: string | null, previousSelectedPath: string | null) => void;
  onBackToTree: (previousSelectedPath: string) => void;
  ref: React.Ref<FilesEditorPaneHandle>;
}) {
  const queryClient = useQueryClient();
  const [reportedWorkspaceId, setReportedWorkspaceId] = React.useState(workspaceId);
  const [pendingPath, setPendingPath] = React.useState<string | null>(null);
  const [reloadConfirmOpen, setReloadConfirmOpen] = React.useState(false);
  const [documentState, setDocumentState] = React.useState<LoadState<WorkspaceFileDocument>>({
    data: null,
    error: null,
    loading: false,
  });
  const openErrorPresentation = documentState.error
    ? workspaceFileOpenErrorPresentation(documentState.error)
    : null;
  const [draft, setDraft] = React.useState("");
  const [saving, setSaving] = React.useState(false);
  const [saveError, setSaveError] = React.useState<SaveIssue | null>(null);
  const [saved, setSaved] = React.useState(false);
  const [openingBrowser, setOpeningBrowser] = React.useState(false);
  const [wrap, setWrap] = React.useState(false);
  const [commentDraft, setCommentDraft] = React.useState<{
    path: string;
    anchorLine: number;
    startLine: number;
    endLine: number;
    comment: string;
  } | null>(null);
  const [textSelectionRange, setTextSelectionRange] = React.useState<{
    path: string;
    startLine: number;
    endLine: number;
  } | null>(null);
  const [commentedRanges, setCommentedRanges] = React.useState<
    Array<{ path: string; startLine: number; endLine: number }>
  >([]);
  const [previewPath, setPreviewPath] = React.useState<string | null>(null);
  const [markdownMode, setMarkdownMode] = React.useState<"preview" | "edit">("edit");
  const [previewSelectedText, setPreviewSelectedText] = React.useState("");
  const gutterHandleRef = React.useRef<FileEditorGutterHandle>(null);
  const commentInputRef = React.useRef<HTMLInputElement>(null);
  const markdownPreviewRef = React.useRef<HTMLDivElement>(null);
  const isMarkdownFile = isMarkdownPath(selectedPath);
  const showingMarkdownPreview = isMarkdownFile && markdownMode === "preview";
  const previewMode =
    !showingMarkdownPreview && previewPath !== null && previewPath === selectedPath;
  const fileLanguage = React.useMemo(
    () => resolveHighlightLanguageForPath(selectedPath ?? undefined),
    [selectedPath],
  );
  const highlightedPreview = useHighlightCode(
    draft,
    fileLanguage,
    previewMode && Boolean(documentState.data),
  );
  const handleQuoteFromPreview = React.useCallback(
    (quote: TextQuoteInput) => {
      if (!workspaceId) {
        toast.info(TEXT_QUOTE_UNAVAILABLE);
        return;
      }
      const recipient = textQuoteDelivery.capture(workspaceId);
      if (!recipient?.deliver(quote)) {
        toast.info(TEXT_QUOTE_UNAVAILABLE);
      }
    },
    [workspaceId],
  );
  const resolvePreviewQuoteSource = React.useCallback((): TextQuoteSource | null => {
    if (!selectedPath) return null;
    return { kind: "file", path: selectedPath };
  }, [selectedPath]);
  const alertReturnFocusRef = React.useRef<HTMLElement | null>(null);
  const loadRequestRef = React.useRef(0);
  const saveRequestRef = React.useRef(0);
  const loadedPathRef = React.useRef<string | null>(null);
  const draftRef = React.useRef("");
  const dirty = Boolean(documentState.data && draft !== documentState.data.content);
  dirtyRef.current = dirty;
  savingRef.current = saving;

  const snapshotRef = React.useRef<EditorPaneSnapshot>({
    documentState,
    draft,
    saveError,
    wrap,
  });
  snapshotRef.current = { documentState, draft, saveError, wrap };

  React.useEffect(() => {
    onEditorStateChange?.({
      workspaceId: reportedWorkspaceId,
      path: selectedPath,
      dirty,
      saving,
    });
  }, [dirty, onEditorStateChange, reportedWorkspaceId, saving, selectedPath]);

  const loadFile = React.useCallback(async () => {
    if (!workspaceId || !selectedPath || !active || interactionBlocked) return;
    const request = ++loadRequestRef.current;
    setDocumentState({ data: null, error: null, loading: true });
    setSaveError(null);
    setSaved(false);
    try {
      const data = await workspacesApi.readFile(workspaceId, selectedPath);
      if (request !== loadRequestRef.current) return;
      loadedPathRef.current = selectedPath;
      setDocumentState({ data, error: null, loading: false });
      draftRef.current = data.content;
      setDraft(data.content);
    } catch (error) {
      if (request !== loadRequestRef.current) return;
      loadedPathRef.current = selectedPath;
      setDocumentState({
        data: null,
        error: errorMessage(error, "Aiden could not open this file."),
        loading: false,
      });
      draftRef.current = "";
      setDraft("");
    }
  }, [active, interactionBlocked, selectedPath, workspaceId]);

  // Re-read the open file after the agent may have changed it. A file with
  // unsaved edits is left alone; its save reports the change on disk. A file
  // that could not be opened (a link the agent wrote before the file) is read
  // again too, so it opens once the agent creates it.
  const refreshOpenFile = React.useCallback(async () => {
    const shown = documentState.data;
    if (!workspaceId || !selectedPath || !active || interactionBlocked || saving) return;
    if ((!shown && !documentState.error) || dirty || loadedPathRef.current !== selectedPath) return;
    const request = ++loadRequestRef.current;
    try {
      const data = await workspacesApi.readFile(workspaceId, selectedPath);
      if (request !== loadRequestRef.current || draftRef.current !== (shown?.content ?? "")) return;
      setDocumentState({ data, error: null, loading: false });
      draftRef.current = data.content;
      setDraft(data.content);
    } catch {
      // Keep showing what was loaded; opening the file again reports the error.
    }
  }, [
    active,
    dirty,
    documentState.data,
    documentState.error,
    interactionBlocked,
    saving,
    selectedPath,
    workspaceId,
  ]);

  React.useImperativeHandle(
    ref,
    () => ({
      refreshOpenFile,
      promptDiscard: (nextPath, returnFocusTo) => {
        alertReturnFocusRef.current = returnFocusTo;
        setPendingPath(nextPath);
      },
      captureSnapshot: () => ({
        ...snapshotRef.current,
        documentState: { ...snapshotRef.current.documentState, loading: false },
      }),
      restoreWorkspace: (nextWorkspaceId, restored, nextPath) => {
        setReportedWorkspaceId(nextWorkspaceId);
        loadRequestRef.current += 1;
        saveRequestRef.current += 1;
        setPendingPath(null);
        setDocumentState(
          restored ? restored.documentState : { data: null, error: null, loading: false },
        );
        draftRef.current = restored ? restored.draft : "";
        setDraft(draftRef.current);
        setSaveError(restored ? restored.saveError : null);
        setSaved(false);
        setSaving(false);
        setWrap(restored?.wrap ?? false);
        loadedPathRef.current = restored ? nextPath : null;
        gutterHandleRef.current?.syncScrollTop(0);
      },
    }),
    [refreshOpenFile],
  );

  React.useEffect(() => {
    if (active) return;
    loadRequestRef.current += 1;
    setDocumentState((current) => (current.loading ? { ...current, loading: false } : current));
  }, [active]);

  React.useEffect(() => {
    if (!interactionBlocked) return;
    loadRequestRef.current += 1;
    setDocumentState((current) => (current.loading ? { ...current, loading: false } : current));
    if (!dirty) loadedPathRef.current = null;
  }, [dirty, interactionBlocked]);

  React.useEffect(() => {
    if (loadedPathRef.current === selectedPath) return;
    if (!active || interactionBlocked || !selectedPath) return;
    loadRequestRef.current += 1;
    setDocumentState({ data: null, error: null, loading: false });
    draftRef.current = "";
    setDraft("");
    setSaveError(null);
    setSaved(false);
    void loadFile();
  }, [active, interactionBlocked, loadFile, selectedPath]);

  const alertReturnFocus = React.useCallback(() => {
    const preferred = alertReturnFocusRef.current;
    if (preferred?.isConnected && preferred.getClientRects().length > 0) return preferred;
    const fallback =
      backButtonRef.current ??
      (selectedPath ? fileButtonRefs.current.get(selectedPath) : undefined) ??
      searchRef.current ??
      document.querySelector<HTMLElement>("[data-app-focus-root]");
    return fallback?.isConnected ? fallback : null;
  }, [backButtonRef, fileButtonRefs, searchRef, selectedPath]);

  const saveFile = React.useCallback(async () => {
    if (interactionBlockedReason) {
      toast.info(interactionBlockedReason);
      return;
    }
    if (!workspaceId || !selectedPath || !documentState.data || !dirty || saving) return;
    const request = ++saveRequestRef.current;
    const submittedDraft = draftRef.current;
    let savedBaseline = documentState.data.content;
    onEditorStateChange?.({
      workspaceId: reportedWorkspaceId,
      path: selectedPath,
      dirty: true,
      saving: true,
    });
    setSaving(true);
    setSaveError(null);
    setSaved(false);
    try {
      const result = await workspacesApi.writeFile(
        workspaceId,
        selectedPath,
        submittedDraft,
        documentState.data.version,
      );
      if (request !== saveRequestRef.current) return;
      if (!result.ok) {
        setSaveError({ code: result.code, message: result.message });
        return;
      }
      const next = result.document;
      savedBaseline = next.content;
      const newerDraft = draftRef.current !== submittedDraft;
      setDocumentState({ data: next, error: null, loading: false });
      if (!newerDraft) {
        draftRef.current = next.content;
        setDraft(next.content);
      }
      setSaved(!newerDraft);
      toast.success(`Saved ${selectedPath}`);
      if (next.warning) toast.warning(next.warning);
      if (!newerDraft) window.setTimeout(() => setSaved(false), 1_600);
      void Promise.all([
        onRefreshIndex(),
        queryClient.invalidateQueries({ queryKey: queryKeys.gitReview(workspaceId) }),
        queryClient.invalidateQueries({ queryKey: queryKeys.git(workspaceId) }),
        queryClient.invalidateQueries({ queryKey: queryKeys.gitBranches(workspaceId) }),
      ]);
    } catch (error) {
      if (request !== saveRequestRef.current) return;
      setSaveError({
        code: "io_error",
        message: errorMessage(error, "Aiden could not save this file."),
      });
    } finally {
      if (request === saveRequestRef.current) {
        setSaving(false);
        onEditorStateChange?.({
          workspaceId: reportedWorkspaceId,
          path: selectedPath,
          dirty: draftRef.current !== savedBaseline,
          saving: false,
        });
      }
    }
  }, [
    dirty,
    documentState.data,
    interactionBlockedReason,
    onEditorStateChange,
    onRefreshIndex,
    queryClient,
    reportedWorkspaceId,
    saving,
    selectedPath,
    workspaceId,
  ]);

  useCommandHandler(
    "file.save",
    saveFile,
    Boolean(selectedPath && documentState.data && !saving && !interactionBlockedReason),
  );
  const saveShortcut = useShortcutLabel("file.save");
  const saveShortcutBinding = useShortcutBinding("file.save");

  const lineCount = countTextLines(draft);
  const fileCommentedRanges = React.useMemo(() => {
    if (!selectedPath || commentedRanges.length === 0) return EMPTY_COMMENTED_RANGES;
    const matching = commentedRanges.filter((range) => range.path === selectedPath);
    return matching.length > 0 ? matching : EMPTY_COMMENTED_RANGES;
  }, [commentedRanges, selectedPath]);
  const handleEditorScroll = React.useCallback((event: React.UIEvent<HTMLElement>) => {
    gutterHandleRef.current?.syncScrollTop(event.currentTarget.scrollTop);
  }, []);
  const activeComment = React.useMemo(
    () =>
      commentDraft && selectedPath && commentDraft.path === selectedPath
        ? {
            ...commentDraft,
            startLine: Math.max(1, Math.min(commentDraft.startLine, lineCount)),
            endLine: Math.max(
              Math.max(1, Math.min(commentDraft.startLine, lineCount)),
              Math.min(commentDraft.endLine, lineCount),
            ),
          }
        : null,
    [commentDraft, lineCount, selectedPath],
  );
  const activeCommentRangeLabel = activeComment
    ? formatReviewCommentRangeLabel(activeComment.startLine, activeComment.endLine)
    : "";
  const activeTextSelection =
    textSelectionRange && selectedPath && textSelectionRange.path === selectedPath
      ? textSelectionRange
      : null;

  const syncTextareaSelection = React.useCallback(
    (textarea: HTMLTextAreaElement) => {
      if (!selectedPath) return;
      const start = textarea.selectionStart ?? 0;
      const end = textarea.selectionEnd ?? start;
      if (start === end) {
        setTextSelectionRange((current) => (current ? null : current));
        return;
      }
      const normalizedStart = Math.min(start, end);
      const normalizedEnd = Math.max(start, end);
      const effectiveEnd =
        normalizedEnd > normalizedStart && textarea.value[normalizedEnd - 1] === "\n"
          ? normalizedEnd - 1
          : normalizedEnd;
      const startLine = countTextLinesUpTo(textarea.value, normalizedStart);
      const endLine = countTextLinesUpTo(textarea.value, effectiveEnd);
      setTextSelectionRange((current) =>
        current &&
        current.path === selectedPath &&
        current.startLine === startLine &&
        current.endLine === endLine
          ? current
          : { path: selectedPath, startLine, endLine },
      );
    },
    [selectedPath],
  );

  const handleGutterLineClick = React.useCallback(
    (lineNumber: number, shiftKey: boolean) => {
      if (!selectedPath || !documentState.data || interactionBlocked) return;
      setCommentDraft((current) => {
        if (shiftKey && current && current.path === selectedPath) {
          return {
            ...current,
            startLine: Math.min(current.anchorLine, lineNumber),
            endLine: Math.max(current.anchorLine, lineNumber),
          };
        }
        return {
          path: selectedPath,
          anchorLine: lineNumber,
          startLine: lineNumber,
          endLine: lineNumber,
          comment: current && current.path === selectedPath ? current.comment : "",
        };
      });
      requestAnimationFrame(() => commentInputRef.current?.focus({ preventScroll: true }));
    },
    [documentState.data, interactionBlocked, selectedPath],
  );

  const openCommentFromSelection = React.useCallback(() => {
    if (!selectedPath || !documentState.data || interactionBlocked) return;
    let range = activeTextSelection;
    if (!range && textareaRef.current) {
      const textarea = textareaRef.current;
      const start = textarea.selectionStart ?? 0;
      const end = textarea.selectionEnd ?? start;
      const normalizedStart = Math.min(start, end);
      const normalizedEnd = Math.max(start, end);
      const effectiveEnd =
        normalizedEnd > normalizedStart && textarea.value[normalizedEnd - 1] === "\n"
          ? normalizedEnd - 1
          : normalizedEnd;
      range = {
        path: selectedPath,
        startLine: countTextLinesUpTo(textarea.value, normalizedStart),
        endLine: countTextLinesUpTo(textarea.value, effectiveEnd),
      };
    }
    const startLine = range?.startLine ?? 1;
    const endLine = range?.endLine ?? startLine;
    setCommentDraft({
      path: selectedPath,
      anchorLine: startLine,
      startLine,
      endLine,
      comment: activeComment?.comment ?? "",
    });
    requestAnimationFrame(() => commentInputRef.current?.focus({ preventScroll: true }));
  }, [
    activeComment?.comment,
    activeTextSelection,
    documentState.data,
    interactionBlocked,
    selectedPath,
    textareaRef,
  ]);

  const handleCancelComment = React.useCallback(() => {
    setCommentDraft(null);
  }, []);

  const handleSubmitComment = React.useCallback(() => {
    if (!workspaceId || !selectedPath || !activeComment) return;
    const payload = buildFileReviewComment({
      id: crypto.randomUUID(),
      filePath: selectedPath,
      content: draftRef.current,
      startLine: activeComment.startLine,
      endLine: activeComment.endLine,
      comment: activeComment.comment,
    });
    const recipient = reviewCommentDelivery.capture(workspaceId);
    if (!recipient || !recipient.deliver(payload)) {
      toast.info(REVIEW_COMMENT_UNAVAILABLE);
      return;
    }
    setCommentedRanges((current) => [
      ...current,
      { path: selectedPath, startLine: activeComment.startLine, endLine: activeComment.endLine },
    ]);
    setCommentDraft(null);
  }, [activeComment, selectedPath, workspaceId]);

  return (
    <>
      <section
        aria-label="File editor"
        className={cn("min-w-0 flex-1 bg-background", !showEditor && "hidden")}
      >
        {!selectedPath ? (
          <EmptyState
            className="h-full"
            title="Choose a file"
            description="Select a UTF-8 text file to open the full editor. Saves are version-checked against the file on disk."
          />
        ) : (
          <div className="flex h-full min-h-0 flex-col">
            <div className="flex h-10 shrink-0 items-center gap-1.5 border-b border-separator px-2">
              {compact ? (
                <Button
                  ref={backButtonRef}
                  variant="transparent"
                  size="small"
                  iconOnly
                  disabled={saving || interactionBlocked}
                  onClick={(event) => {
                    if (dirty) {
                      alertReturnFocusRef.current = event.currentTarget;
                      setPendingPath("");
                    } else {
                      onBackToTree(selectedPath);
                    }
                  }}
                  aria-label="Back to files"
                >
                  <ChevronLeft />
                </Button>
              ) : null}
              <FileCode2 className="size-3.5 shrink-0 text-tertiary" />
              <Text variant="small-strong" truncate className="min-w-0 flex-1" title={selectedPath}>
                {selectedPath}
              </Text>
              <Text
                variant="small"
                color={saveError ? "red" : dirty ? "secondary" : "tertiary"}
                className="shrink-0"
                role="status"
              >
                {saving
                  ? "Saving…"
                  : interactionBlocked
                    ? "Git operation…"
                    : saveError
                      ? "Save failed"
                      : dirty
                        ? "Edited"
                        : saved
                          ? "Saved"
                          : ""}
              </Text>
              {isMarkdownFile ? (
                <div
                  role="group"
                  aria-label="Markdown view mode"
                  className="inline-flex shrink-0 items-center rounded-menu bg-well p-0.5"
                >
                  <button
                    type="button"
                    aria-pressed={showingMarkdownPreview}
                    data-markdown-mode="preview"
                    onClick={() => setMarkdownMode("preview")}
                    className={cn(
                      "cursor-default rounded-sm border-0 px-2 py-0.5 text-mini font-medium outline-none transition-colors duration-(--motion-duration) ease-standard focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus-ring",
                      showingMarkdownPreview
                        ? "bg-control text-primary shadow-control"
                        : "bg-transparent text-tertiary hover:text-primary",
                    )}
                  >
                    Preview
                  </button>
                  <button
                    type="button"
                    aria-pressed={!showingMarkdownPreview}
                    data-markdown-mode="edit"
                    onClick={() => setMarkdownMode("edit")}
                    className={cn(
                      "cursor-default rounded-sm border-0 px-2 py-0.5 text-mini font-medium outline-none transition-colors duration-(--motion-duration) ease-standard focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus-ring",
                      !showingMarkdownPreview
                        ? "bg-control text-primary shadow-control"
                        : "bg-transparent text-tertiary hover:text-primary",
                    )}
                  >
                    Edit
                  </button>
                </div>
              ) : null}
              {/\.(?:html?|pdf)$/iu.test(selectedPath) ? (
                <Button
                  variant="transparent"
                  size="small"
                  iconOnly
                  disabled={openingBrowser || saving || interactionBlocked || !workspaceId}
                  aria-label="Open in Browser"
                  title={dirty ? "Open the saved file in Browser" : "Open in Browser"}
                  onClick={() => {
                    if (!workspaceId) return;
                    setOpeningBrowser(true);
                    void browserApi
                      .command(
                        workspaceId,
                        { action: "open_file", path: selectedPath },
                        presentationChatId,
                      )
                      .catch((error) =>
                        toast.error(errorMessage(error, "Could not open this file in Browser.")),
                      )
                      .finally(() => setOpeningBrowser(false));
                  }}
                >
                  <Globe />
                </Button>
              ) : null}
              {!showingMarkdownPreview ? (
                <>
                  <Button
                    variant="transparent"
                    size="small"
                    onClick={openCommentFromSelection}
                    disabled={!documentState.data || interactionBlocked || !workspaceId}
                    aria-label="Comment on selection"
                    title={
                      activeTextSelection
                        ? `Comment on ${formatReviewCommentRangeLabel(activeTextSelection.startLine, activeTextSelection.endLine)}`
                        : "Comment on selected lines"
                    }
                  >
                    <MessageSquarePlus /> Comment on selection
                  </Button>
                  <Button
                    variant="transparent"
                    size="small"
                    iconOnly
                    disabled={!documentState.data}
                    onClick={() => {
                      setPreviewPath((current) => (current === selectedPath ? null : selectedPath));
                      gutterHandleRef.current?.syncScrollTop(0);
                    }}
                    aria-label={previewMode ? "Edit file" : "Preview syntax highlighting"}
                    aria-pressed={previewMode}
                    title={previewMode ? "Edit file" : "Preview syntax highlighting"}
                  >
                    {previewMode ? <Pencil /> : <Eye />}
                  </Button>
                  <Button
                    variant="transparent"
                    size="small"
                    iconOnly
                    onClick={() => setWrap((value) => !value)}
                    aria-label={wrap ? "Turn off line wrapping" : "Wrap long lines"}
                    aria-pressed={wrap}
                    title={wrap ? "Turn off line wrapping" : "Wrap long lines"}
                  >
                    <WrapText />
                  </Button>
                </>
              ) : null}
              <Button
                variant="filled"
                size="small"
                onClick={() => void saveFile()}
                aria-keyshortcuts={ariaKeyShortcut(saveShortcutBinding)}
                disabled={!dirty || saving || !documentState.data || interactionBlocked}
                title={interactionBlockedReason ?? `Save file (${saveShortcut})`}
              >
                <Save /> Save
              </Button>
            </div>

            {saveError ? (
              <Callout
                color="red"
                role="alert"
                className="shrink-0 flex-row items-start gap-2 rounded-none px-3 py-2"
              >
                <AlertCircle
                  className="mt-0.5 size-3.5 shrink-0 text-status-red"
                  aria-hidden="true"
                />
                <Text
                  variant="small"
                  color="status-red"
                  as="p"
                  className="min-w-0 flex-1 select-text"
                >
                  {saveError.message}
                </Text>
                <Button
                  variant="transparent"
                  size="small"
                  disabled={interactionBlocked}
                  onClick={(event) => {
                    if (saveError.code === "changed_on_disk") {
                      alertReturnFocusRef.current = event.currentTarget;
                      setReloadConfirmOpen(true);
                    } else void saveFile();
                  }}
                >
                  {saveError.code === "changed_on_disk" ? "Reload" : "Retry"}
                </Button>
              </Callout>
            ) : null}

            <div className="min-h-0 flex-1">
              {documentState.loading ? (
                <EditorSkeleton />
              ) : documentState.error ? (
                <div className="flex h-full flex-col items-center justify-center gap-3 px-6 text-center">
                  <AlertCircle className="size-5 text-tertiary" />
                  <div>
                    <Text variant="strong" as="p">
                      File unavailable
                    </Text>
                    <Text
                      variant="small"
                      color="secondary"
                      as="p"
                      className="mt-1 max-w-sm select-text"
                    >
                      {documentState.error}
                    </Text>
                    {openErrorPresentation?.guidance ? (
                      <Text variant="small" color="tertiary" as="p" className="mt-1 max-w-sm">
                        {openErrorPresentation.guidance}
                      </Text>
                    ) : null}
                  </div>
                  {openErrorPresentation?.retryable !== false ? (
                    <Button
                      size="small"
                      disabled={interactionBlocked}
                      onClick={() => void loadFile()}
                    >
                      Try again
                    </Button>
                  ) : null}
                </div>
              ) : documentState.data ? (
                showingMarkdownPreview ? (
                  <>
                    <ContextMenu>
                      <ContextMenuTrigger asChild>
                        <div
                          ref={markdownPreviewRef}
                          data-markdown-preview=""
                          data-markdown-path={selectedPath}
                          onContextMenu={(event) => {
                            const selected = selectedTextWithinElement(event.currentTarget);
                            if (!selected.trim()) {
                              event.preventDefault();
                              setPreviewSelectedText("");
                              return;
                            }
                            setPreviewSelectedText(selected);
                          }}
                          className="h-full min-h-0 overflow-y-auto bg-background px-5 py-4"
                        >
                          <Markdown content={draft} />
                        </div>
                      </ContextMenuTrigger>
                      {previewSelectedText.trim() ? (
                        <ContextMenuContent>
                          <ContextMenuItem
                            onSelect={() =>
                              void navigator.clipboard?.writeText(previewSelectedText)
                            }
                          >
                            <Copy aria-hidden="true" className="size-4 text-tertiary" />
                            Copy
                          </ContextMenuItem>
                          <ContextMenuItem
                            onSelect={() => {
                              if (!selectedPath) return;
                              handleQuoteFromPreview({
                                source: { kind: "file", path: selectedPath },
                                text: previewSelectedText,
                              });
                            }}
                          >
                            <Quote aria-hidden="true" className="size-4 text-accent-text" />
                            Quote
                          </ContextMenuItem>
                        </ContextMenuContent>
                      ) : null}
                    </ContextMenu>
                    <SelectionQuoteToolbar
                      containerRef={markdownPreviewRef}
                      resolveSource={resolvePreviewQuoteSource}
                      onQuote={handleQuoteFromPreview}
                    />
                  </>
                ) : (
                  <div className="flex h-full min-h-0 flex-col">
                    <div
                      className={cn(
                        "code-font-sized grid min-h-0 flex-1 overflow-hidden bg-background font-mono leading-5",
                        wrap ? "grid-cols-1" : "grid-cols-[auto_minmax(0,1fr)]",
                      )}
                    >
                      <FileEditorGutter
                        handleRef={gutterHandleRef}
                        lineCount={lineCount}
                        hidden={wrap}
                        selectedStartLine={activeComment?.startLine ?? null}
                        selectedEndLine={activeComment?.endLine ?? null}
                        commentedRanges={fileCommentedRanges}
                        onLineClick={handleGutterLineClick}
                      />
                      {previewMode ? (
                        <pre
                          role="region"
                          aria-label={`Preview ${selectedPath}`}
                          tabIndex={0}
                          onScroll={handleEditorScroll}
                          className={cn(
                            "m-0 h-full min-h-0 w-full overflow-auto bg-transparent p-3 text-primary outline-none select-text",
                            wrap ? "whitespace-pre-wrap break-words" : "whitespace-pre",
                          )}
                        >
                          {highlightedPreview !== null ? (
                            <code
                              className="hljs font-mono"
                              dangerouslySetInnerHTML={{ __html: highlightedPreview }}
                            />
                          ) : (
                            <code className="hljs font-mono">{draft}</code>
                          )}
                        </pre>
                      ) : (
                        <textarea
                          data-command-scope="fileEditor"
                          ref={textareaRef}
                          value={draft}
                          onChange={(event) => {
                            if (interactionBlocked) return;
                            const nextDraft = event.target.value;
                            draftRef.current = nextDraft;
                            onEditorStateChange?.(
                              {
                                workspaceId: reportedWorkspaceId,
                                path: selectedPath,
                                dirty: Boolean(
                                  documentState.data && nextDraft !== documentState.data.content,
                                ),
                                saving,
                              },
                              { touch: true },
                            );
                            setDraft(nextDraft);
                            setSaveError((current) =>
                              current?.code === "changed_on_disk" ? current : null,
                            );
                            setSaved(false);
                          }}
                          onSelect={(event) => syncTextareaSelection(event.currentTarget)}
                          onKeyUp={(event) => syncTextareaSelection(event.currentTarget)}
                          onMouseUp={(event) => syncTextareaSelection(event.currentTarget)}
                          onScroll={handleEditorScroll}
                          aria-label={`Edit ${selectedPath}`}
                          aria-readonly={saving || interactionBlocked}
                          readOnly={saving || interactionBlocked}
                          wrap={wrap ? "soft" : "off"}
                          spellCheck={false}
                          className="h-full min-h-0 w-full resize-none overflow-auto border-0 bg-transparent p-3 text-primary outline-none select-text"
                        />
                      )}
                    </div>
                    {activeComment ? (
                      <div
                        data-file-comment-inline-popover=""
                        className="shrink-0 border-t border-separator bg-well/70 px-3 py-2.5"
                      >
                        <div className="max-w-lg rounded-popover bg-popover p-3 shadow-popover">
                          <div className="mb-2 flex items-center justify-between gap-2">
                            <Text variant="small" color="secondary">
                              Comment on{" "}
                              <span className="font-mono font-medium text-accent-text">
                                {activeCommentRangeLabel}
                              </span>
                            </Text>
                          </div>
                          <Input
                            ref={commentInputRef}
                            value={activeComment.comment}
                            onChange={(event) =>
                              setCommentDraft((current) =>
                                current ? { ...current, comment: event.target.value } : current,
                              )
                            }
                            onKeyDown={(event) => {
                              if (event.key === "Enter" && !event.shiftKey) {
                                event.preventDefault();
                                handleSubmitComment();
                              } else if (event.key === "Escape") {
                                event.preventDefault();
                                handleCancelComment();
                              }
                            }}
                            placeholder="Add a comment for Aiden (optional)…"
                            aria-label={`Review comment for ${activeCommentRangeLabel}`}
                            className="w-full"
                          />
                          <div className="mt-2.5 flex items-center justify-end gap-2">
                            <Button
                              variant="transparent"
                              size="small"
                              onClick={handleCancelComment}
                            >
                              Cancel
                            </Button>
                            <Button variant="filled" size="small" onClick={handleSubmitComment}>
                              Add to chat
                            </Button>
                          </div>
                        </div>
                      </div>
                    ) : null}
                  </div>
                )
              ) : null}
            </div>
          </div>
        )}
      </section>

      <AlertDialog
        open={pendingPath !== null}
        onOpenChange={(open) => {
          if (!open) setPendingPath(null);
        }}
        title="Discard unsaved edits?"
        description="This file has changes that have not been saved. Discard them before opening another file?"
        confirmLabel="Discard edits"
        confirmVariant="destructive"
        returnFocus={alertReturnFocus}
        onConfirm={() => {
          const nextPath = pendingPath;
          loadRequestRef.current += 1;
          saveRequestRef.current += 1;
          loadedPathRef.current = null;
          draftRef.current = "";
          setPendingPath(null);
          setDocumentState({ data: null, error: null, loading: false });
          setDraft("");
          setSaveError(null);
          setSaved(false);
          onEditorStateChange?.(
            {
              workspaceId: reportedWorkspaceId,
              path: nextPath || null,
              dirty: false,
              saving: false,
            },
            { touch: true },
          );
          onSelectPathAfterDiscard(nextPath || null, selectedPath);
        }}
      />
      <AlertDialog
        open={reloadConfirmOpen}
        onOpenChange={setReloadConfirmOpen}
        title="Reload from disk?"
        description="Reloading replaces the unsaved editor contents with the current file on disk."
        confirmLabel="Reload file"
        confirmVariant="destructive"
        returnFocus={alertReturnFocus}
        onConfirm={() => {
          setReloadConfirmOpen(false);
          void loadFile();
        }}
      />
    </>
  );
}

export function FilesPanel({
  presentationChatId,
  workspace,
  active,
  requestedPath,
  requestedPathKey,
  compact,
  interactionBlockedReason,
  onEditorStateChange,
}: {
  workspace: Workspace | undefined;
  presentationChatId?: string | null;
  active: boolean;
  requestedPath: string | null;
  requestedPathKey: number;
  compact: boolean;
  interactionBlockedReason?: string | null;
  onEditorStateChange?: (state: FilesEditorState, options?: FilesEditorStateChangeOptions) => void;
}) {
  const available = Boolean(workspace?.folderPath) && workspace?.permission !== "none";
  const interactionBlocked = Boolean(interactionBlockedReason);
  const index = useFileIndex(workspace?.id, active && available && !interactionBlocked);
  const [query, setQuery] = React.useState("");
  const [expanded, setExpanded] = React.useState<Set<string>>(() => new Set());
  const [selectedPath, setSelectedPath] = React.useState<string | null>(null);
  const [scrollRequest, setScrollRequest] = React.useState<TreeScrollRequest | null>(null);
  const editorHandleRef = React.useRef<FilesEditorPaneHandle>(null);
  const textareaRef = React.useRef<HTMLTextAreaElement>(null);
  const searchRef = React.useRef<HTMLInputElement>(null);
  const backButtonRef = React.useRef<HTMLButtonElement>(null);
  const fileButtonRefs = React.useRef(new Map<string, HTMLButtonElement>());
  const focusDetailRef = React.useRef(false);
  const focusTreePathRef = React.useRef<string | null>(null);
  const scrollNonceRef = React.useRef(0);
  const consumedRequestKeyRef = React.useRef(0);
  const refreshedRequestKeyRef = React.useRef(0);
  const dirtyRef = React.useRef(false);
  const savingRef = React.useRef(false);
  const sessionCacheRef = React.useRef(new Map<string, EditorSession>());
  const sessionWorkspaceIdRef = React.useRef(workspace?.id);
  const treeSnapshotRef = React.useRef({ query, expanded, selectedPath });
  treeSnapshotRef.current = { query, expanded, selectedPath };

  React.useLayoutEffect(() => {
    const nextWorkspaceId = workspace?.id;
    const previousWorkspaceId = sessionWorkspaceIdRef.current;
    if (previousWorkspaceId === nextWorkspaceId) return;
    if (previousWorkspaceId && editorHandleRef.current) {
      const editorSnapshot = editorHandleRef.current.captureSnapshot();
      sessionCacheRef.current.set(previousWorkspaceId, {
        query: treeSnapshotRef.current.query,
        expanded: new Set(treeSnapshotRef.current.expanded),
        selectedPath: treeSnapshotRef.current.selectedPath,
        ...editorSnapshot,
      });
    }
    const restored = nextWorkspaceId ? sessionCacheRef.current.get(nextWorkspaceId) : undefined;
    const restoredDirty = Boolean(
      restored?.documentState.data && restored.draft !== restored.documentState.data.content,
    );
    sessionWorkspaceIdRef.current = nextWorkspaceId;
    setQuery(restored?.query ?? "");
    setExpanded(new Set(restored?.expanded ?? []));
    const nextPath = restored?.selectedPath ?? null;
    setSelectedPath(nextPath);
    setScrollRequest(null);
    editorHandleRef.current?.restoreWorkspace(
      nextWorkspaceId,
      restoredDirty && restored ? restored : null,
      nextPath,
    );
  }, [workspace?.id]);

  const {
    data: indexData,
    error: indexError,
    loading: indexLoading,
    refresh: refreshIndex,
  } = index;

  const chooseFile = React.useCallback(
    (path: string) => {
      if (path === selectedPath) {
        void editorHandleRef.current?.refreshOpenFile();
        return;
      }
      if (interactionBlockedReason) {
        toast.info(interactionBlockedReason);
        return;
      }
      if (savingRef.current) {
        toast.info("Wait for the current save to finish before opening another file.");
        return;
      }
      if (dirtyRef.current) {
        const returnFocusTo =
          document.activeElement instanceof HTMLElement
            ? document.activeElement
            : textareaRef.current;
        editorHandleRef.current?.promptDiscard(path, returnFocusTo);
        return;
      }
      if (compact) focusDetailRef.current = true;
      setSelectedPath(path);
      setExpanded((current) => expandAncestors(path, current));
    },
    [compact, interactionBlockedReason, selectedPath],
  );

  React.useLayoutEffect(() => {
    if (!compact || !selectedPath || !focusDetailRef.current) return;
    focusDetailRef.current = false;
    backButtonRef.current?.focus();
  }, [compact, selectedPath]);

  React.useLayoutEffect(() => {
    if (!compact || selectedPath || focusTreePathRef.current === null) return;
    const previousPath = focusTreePathRef.current;
    focusTreePathRef.current = null;
    const previousButton = fileButtonRefs.current.get(previousPath);
    if (previousButton) previousButton.focus();
    else if (previousPath) {
      setScrollRequest({ path: previousPath, nonce: ++scrollNonceRef.current });
    } else searchRef.current?.focus();
  }, [compact, selectedPath]);

  const revealFolder = React.useCallback(
    (path: string) => {
      setQuery("");
      setExpanded((current) => expandAncestors(path, current).add(path));
      if (compact && selectedPath && !dirtyRef.current) setSelectedPath(null);
      setScrollRequest({ path, nonce: ++scrollNonceRef.current });
    },
    [compact, selectedPath],
  );

  React.useEffect(() => {
    const workspaceId = workspace?.id;
    if (!active || !available || interactionBlocked || !workspaceId) return;
    return onNotification<{ workspaceId?: unknown }>("workspace:files-touched", (payload) => {
      if (payload?.workspaceId !== workspaceId) return;
      void refreshIndex();
      void editorHandleRef.current?.refreshOpenFile();
    });
  }, [active, available, interactionBlocked, refreshIndex, workspace?.id]);

  React.useEffect(() => {
    if (!requestedPath || consumedRequestKeyRef.current === requestedPathKey) return;
    // A request can name a folder (a chat link to one), so classify it from the
    // index. A path the index doesn't list may be newer than the index: refresh
    // once and decide on the fresh result.
    const entry = indexData?.entries.find((candidate) => candidate.path === requestedPath);
    if (!entry && available && !interactionBlocked) {
      if (indexLoading || (!indexData && !indexError)) return;
      if (refreshedRequestKeyRef.current !== requestedPathKey) {
        refreshedRequestKeyRef.current = requestedPathKey;
        void refreshIndex();
        return;
      }
    }
    consumedRequestKeyRef.current = requestedPathKey;
    if (entry?.kind === "directory") revealFolder(requestedPath);
    else chooseFile(requestedPath);
  }, [
    available,
    chooseFile,
    indexData,
    indexError,
    indexLoading,
    interactionBlocked,
    refreshIndex,
    requestedPath,
    requestedPathKey,
    revealFolder,
  ]);

  const selectEntry = React.useCallback(
    (entry: WorkspaceFileEntry) => {
      if (interactionBlockedReason) {
        toast.info(interactionBlockedReason);
        return;
      }
      if (entry.kind === "directory") {
        setExpanded((current) => {
          const next = new Set(current);
          if (next.has(entry.path)) next.delete(entry.path);
          else next.add(entry.path);
          return next;
        });
        return;
      }
      if (entry.kind === "file") chooseFile(entry.path);
    },
    [chooseFile, interactionBlockedReason],
  );

  const handleRefreshIndex = React.useCallback(() => {
    void refreshIndex();
  }, [refreshIndex]);

  const handleSelectPathAfterDiscard = React.useCallback(
    (nextPath: string | null, previousSelectedPath: string | null) => {
      if (nextPath) {
        if (compact) focusDetailRef.current = true;
        setSelectedPath(nextPath);
        setExpanded((current) => expandAncestors(nextPath, current));
      } else {
        focusTreePathRef.current = previousSelectedPath;
        setSelectedPath(null);
      }
    },
    [compact],
  );

  const handleBackToTree = React.useCallback((previousSelectedPath: string) => {
    focusTreePathRef.current = previousSelectedPath;
    setSelectedPath(null);
  }, []);

  if (!workspace?.folderPath) {
    return (
      <EmptyState
        className="h-full"
        title="No workspace folder"
        description="Choose a local workspace to browse and edit files beside the conversation."
      />
    );
  }
  if (workspace.permission === "none") {
    return (
      <EmptyState
        className="h-full"
        title="File access is off"
        description="Change this workspace from No Access before opening Review or Files."
      />
    );
  }

  const showTree = !compact || !selectedPath;
  const showEditor = !compact || Boolean(selectedPath);

  return (
    <div className="flex h-full min-h-0 w-full min-w-0 overflow-hidden">
      <FilesTreePane
        workspaceId={workspace?.id}
        compact={compact}
        showTree={showTree}
        query={query}
        onQueryChange={setQuery}
        searchRef={searchRef}
        expanded={expanded}
        selectedPath={selectedPath}
        indexData={indexData}
        indexError={indexError}
        indexLoading={indexLoading}
        onRefresh={handleRefreshIndex}
        onSelectEntry={selectEntry}
        interactionBlocked={interactionBlocked}
        interactionBlockedReason={interactionBlockedReason}
        fileButtonRefs={fileButtonRefs}
        scrollRequest={scrollRequest}
      />
      <FilesEditorPane
        ref={editorHandleRef}
        workspaceId={workspace?.id}
        presentationChatId={presentationChatId}
        active={active}
        compact={compact}
        showEditor={showEditor}
        selectedPath={selectedPath}
        interactionBlocked={interactionBlocked}
        interactionBlockedReason={interactionBlockedReason}
        fileButtonRefs={fileButtonRefs}
        searchRef={searchRef}
        backButtonRef={backButtonRef}
        textareaRef={textareaRef}
        dirtyRef={dirtyRef}
        savingRef={savingRef}
        onRefreshIndex={refreshIndex}
        onEditorStateChange={onEditorStateChange}
        onSelectPathAfterDiscard={handleSelectPathAfterDiscard}
        onBackToTree={handleBackToTree}
      />
    </div>
  );
}
