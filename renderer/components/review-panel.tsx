import * as React from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertCircle,
  Binary,
  Check,
  Copy,
  FileCode2,
  GitBranch,
  GitCompareArrows,
  RefreshCw,
  RotateCcw,
} from "lucide-react";
import {
  Button,
  EmptyState,
  Input,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Text,
  toast,
} from "./ui";
import {
  buildDiffReviewComment,
  formatReviewCommentRangeLabel,
  REVIEW_COMMENT_UNAVAILABLE,
  reviewCommentDelivery,
} from "../lib/review-comment-context";
import { gitApi } from "../lib/ipc";
import { errorMessage } from "../lib/ipc-error";
import { turnCheckpointQueryKeys, turnCheckpointsApi } from "../lib/ipc-turn-checkpoints";
import { observeResize } from "../lib/observe-resize";
import { useGitBranches, useGitComparison, useGitReview } from "../lib/queries";
import { queryKeys } from "../lib/query-keys";
import { useHighlightLines } from "../lib/syntax-highlight-hooks";
import { resolveHighlightLanguageForPath } from "../lib/syntax-highlight-languages";
import { cn } from "../lib/ui-utils";
import { normalizeWorkspaceRelativePath } from "../lib/workspace-relative-path";
import type {
  CheckpointRestoreSafetyResult,
  GitComparison,
  GitFileDiff,
  GitReviewFile,
  Workspace,
} from "../lib/types";
import type { EnvironmentReviewMode, EnvironmentReviewRequest } from "./environment-panel";
import { ChatPullRequestReviewFooter } from "./chat-pull-requests";

const DIFF_CHUNK_SIZE = 50;
const DIFF_LINE_HEIGHT_PX = 18;
const DIFF_CHUNK_OVERSCAN = 2;
const DEFAULT_DIFF_VIEWPORT_HEIGHT = 720;
const MAX_PINNED_SELECTION_CHUNKS = 5;
const TURN_CHECKPOINT_STALE_MS = 5_000;
const EMPTY_REVIEW_FILES: GitReviewFile[] = [];

function useGitTurnCheckpoints(
  workspaceId: string | undefined,
  chatId: string | undefined,
  enabled = true,
) {
  return useQuery({
    queryKey: turnCheckpointQueryKeys.turnCheckpoints(workspaceId, chatId),
    queryFn: () => turnCheckpointsApi.turnCheckpoints(workspaceId as string, chatId as string),
    enabled: Boolean(workspaceId) && Boolean(chatId) && enabled,
    staleTime: TURN_CHECKPOINT_STALE_MS,
  });
}

function useGitTurnDiff(
  workspaceId: string | undefined,
  chatId: string | undefined,
  turnId: string | undefined,
  path: string | undefined,
  enabled = true,
) {
  return useQuery({
    queryKey: turnCheckpointQueryKeys.turnDiff(workspaceId, chatId, turnId, path ?? null),
    queryFn: () =>
      turnCheckpointsApi.turnDiff(workspaceId as string, {
        chatId: chatId as string,
        turnId: turnId as string,
        ...(path ? { path } : {}),
      }),
    enabled: Boolean(workspaceId) && Boolean(chatId) && Boolean(turnId) && enabled,
    staleTime: Number.POSITIVE_INFINITY,
  });
}

const STATUS_LABEL: Record<GitReviewFile["status"], string> = {
  added: "A",
  conflicted: "U",
  copied: "C",
  deleted: "D",
  modified: "M",
  renamed: "R",
  untracked: "?",
};

function fileName(value: string): string {
  return value.split("/").pop() || value;
}

function parentPath(value: string): string {
  const parts = value.split("/");
  parts.pop();
  return parts.join("/");
}

/** Split unified diff lines into fixed-size chunks for content-visibility skipping. */
export function chunkDiffLines<T>(lines: readonly T[], chunkSize = DIFF_CHUNK_SIZE): T[][] {
  const chunks: T[][] = [];
  for (let index = 0; index < lines.length; index += chunkSize) {
    chunks.push(lines.slice(index, index + chunkSize));
  }
  return chunks;
}

function useFileDiff(
  workspaceId: string | undefined,
  path: string | null,
  active: boolean,
  snapshotKey: string,
  expectedReviewSnapshot?: string,
  comparison?: GitComparison,
) {
  const hasSnapshot = Boolean(comparison || expectedReviewSnapshot);
  const query = useQuery({
    queryKey: ["git-diff", workspaceId ?? null, path, snapshotKey] as const,
    queryFn: () =>
      comparison
        ? gitApi.comparisonDiff(workspaceId as string, {
            expectedHead: comparison.expectedHead,
            expectedTarget: comparison.expectedTarget,
            mergeBase: comparison.mergeBase,
            path: path as string,
            targetRef: comparison.targetRef,
          })
        : gitApi.diff(workspaceId as string, {
            expectedSnapshot: expectedReviewSnapshot as string,
            path: path as string,
          }),
    enabled: Boolean(workspaceId && path && active && hasSnapshot),
    staleTime: Number.POSITIVE_INFINITY,
  });

  if (!workspaceId || !path || !active) {
    return { data: null, error: null, loading: false, refetch: query.refetch };
  }
  if (!hasSnapshot) {
    return {
      data: null,
      error:
        "This review is too large to freeze safely. Refresh changes or open the file directly.",
      loading: false,
      refetch: query.refetch,
    };
  }
  return {
    data: query.data ?? null,
    error: query.error ? errorMessage(query.error, "Aiden could not load this diff.") : null,
    loading: query.isPending || query.isFetching,
    refetch: query.refetch,
  };
}

type DiffLineKind = "addition" | "context" | "deletion" | "hunk" | "meta";

interface DiffLine {
  key: string;
  kind: DiffLineKind;
  oldLine?: number;
  newLine?: number;
  content: string;
}

export function parseUnifiedDiff(patch: string): DiffLine[] {
  const result: DiffLine[] = [];
  let oldLine = 0;
  let newLine = 0;
  patch.split("\n").forEach((line, index) => {
    if (line.startsWith("@@")) {
      const match = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(line);
      if (match) {
        oldLine = Number(match[1]);
        newLine = Number(match[2]);
      }
      result.push({ key: `${index}-hunk`, kind: "hunk", content: line });
      return;
    }
    if (
      line.startsWith("diff --git") ||
      line.startsWith("index ") ||
      line.startsWith("--- ") ||
      line.startsWith("+++ ") ||
      line.startsWith("new file ") ||
      line.startsWith("deleted file ") ||
      line.startsWith("similarity ") ||
      line.startsWith("rename ") ||
      line.startsWith("Binary ") ||
      line === "\\ No newline at end of file"
    ) {
      result.push({ key: `${index}-meta`, kind: "meta", content: line });
      return;
    }
    if (line.startsWith("+")) {
      result.push({ key: `${index}-add`, kind: "addition", newLine, content: line.slice(1) });
      newLine += 1;
      return;
    }
    if (line.startsWith("-")) {
      result.push({ key: `${index}-delete`, kind: "deletion", oldLine, content: line.slice(1) });
      oldLine += 1;
      return;
    }
    if (line.startsWith(" ")) {
      result.push({
        key: `${index}-context`,
        kind: "context",
        oldLine,
        newLine,
        content: line.slice(1),
      });
      oldLine += 1;
      newLine += 1;
      return;
    }
    if (line) result.push({ key: `${index}-meta`, kind: "meta", content: line });
  });
  return result;
}

function ReviewSkeleton() {
  return (
    <div className="space-y-2 p-3" aria-label="Loading workspace changes">
      {[72, 86, 64, 78].map((width, index) => (
        <div key={index} className="flex h-10 items-center gap-3 rounded-control bg-well px-3">
          <span className="size-5 rounded-sm bg-control motion-safe:animate-pulse" />
          <span
            className="h-2.5 rounded-pill bg-control motion-safe:animate-pulse"
            style={{ width: `${width}%` }}
          />
        </div>
      ))}
    </div>
  );
}

function isSelectableDiffLine(line: DiffLine | undefined): boolean {
  return Boolean(
    line && (line.kind === "addition" || line.kind === "deletion" || line.kind === "context"),
  );
}

function diffRangeLabel(lines: readonly DiffLine[], startIndex: number, endIndex: number): string {
  const newLines: number[] = [];
  const oldLines: number[] = [];
  for (let index = startIndex; index <= endIndex; index += 1) {
    const line = lines[index];
    if (!isSelectableDiffLine(line) || !line) continue;
    if (line.newLine !== undefined) newLines.push(line.newLine);
    if (line.oldLine !== undefined) oldLines.push(line.oldLine);
  }
  const source = newLines.length > 0 ? newLines : oldLines;
  if (source.length === 0) return formatReviewCommentRangeLabel(startIndex + 1, endIndex + 1);
  return formatReviewCommentRangeLabel(source[0]!, source[source.length - 1]!);
}

function diffExcerptLines(
  lines: readonly DiffLine[],
  startIndex: number,
  endIndex: number,
): string[] {
  const excerpt: string[] = [];
  for (let index = startIndex; index <= endIndex; index += 1) {
    const line = lines[index];
    if (!isSelectableDiffLine(line) || !line) continue;
    const prefix = line.kind === "addition" ? "+" : line.kind === "deletion" ? "-" : " ";
    excerpt.push(`${prefix}${line.content}`);
  }
  return excerpt;
}

const DiffChunk = React.memo(function DiffChunk({
  chunk,
  chunkIndex,
  language,
  selectedRange,
  commentedRanges,
  onLineSelect,
  popover,
}: {
  chunk: readonly DiffLine[];
  chunkIndex: number;
  language: string | undefined;
  selectedRange: { start: number; end: number } | null;
  commentedRanges: ReadonlyArray<{ startIndex: number; endIndex: number }>;
  onLineSelect: (lineIndex: number, shiftKey: boolean) => void;
  popover: React.ReactNode;
}) {
  const { codeLines, codeSlotByLineIndex } = React.useMemo(() => {
    const extracted: string[] = [];
    const slots = new Map<number, number>();
    chunk.forEach((line, index) => {
      if (line.kind === "addition" || line.kind === "deletion" || line.kind === "context") {
        slots.set(index, extracted.length);
        extracted.push(line.content);
      }
    });
    return { codeLines: extracted, codeSlotByLineIndex: slots };
  }, [chunk]);

  const highlightedLines = useHighlightLines(
    codeLines,
    language,
    Boolean(language && codeLines.length > 0),
  );

  return (
    <div
      data-diff-chunk={chunkIndex}
      className="diff-viewer-chunk"
      style={
        {
          "--diff-chunk-height": `${chunk.length * DIFF_LINE_HEIGHT_PX}px`,
        } as React.CSSProperties
      }
    >
      {chunk.map((line, offsetInChunk) => {
        const lineIndex = chunkIndex * DIFF_CHUNK_SIZE + offsetInChunk;
        const slot = codeSlotByLineIndex.get(offsetInChunk);
        const highlighted = slot !== undefined ? (highlightedLines?.[slot] ?? null) : null;
        const selectable = isSelectableDiffLine(line);
        const isSelected = Boolean(
          selectedRange &&
          selectable &&
          lineIndex >= selectedRange.start &&
          lineIndex <= selectedRange.end,
        );
        const isCommented = Boolean(
          selectable &&
          commentedRanges.some(
            (range) => lineIndex >= range.startIndex && lineIndex <= range.endIndex,
          ),
        );
        const showPopover = Boolean(selectedRange && lineIndex === selectedRange.end && popover);
        const lineLabel =
          line.newLine !== undefined
            ? `Select diff line ${line.newLine}`
            : line.oldLine !== undefined
              ? `Select removed diff line ${line.oldLine}`
              : `Select diff line ${lineIndex + 1}`;
        return (
          <React.Fragment key={line.key}>
            <div
              data-diff-line-kind={line.kind}
              data-diff-line-index={lineIndex}
              data-diff-line-selected={isSelected ? "true" : undefined}
              data-diff-line-commented={isCommented ? "true" : undefined}
              className={cn(
                "grid min-h-[18px] grid-cols-[42px_42px_minmax(320px,1fr)]",
                !isSelected && line.kind === "addition" && "bg-status-green-surface",
                !isSelected && line.kind === "deletion" && "bg-status-red-surface",
                line.kind === "hunk" && "my-1 bg-status-accent-surface text-status-accent",
                line.kind === "meta" && "text-tertiary",
                isSelected && "bg-status-accent-surface",
                !isSelected && isCommented && "bg-status-accent-surface/50",
              )}
            >
              {selectable ? (
                <>
                  <button
                    type="button"
                    data-diff-gutter-old={lineIndex}
                    aria-label={`${lineLabel} (old)`}
                    onClick={(event) => onLineSelect(lineIndex, event.shiftKey)}
                    className={cn(
                      "cursor-pointer border-0 border-r border-separator bg-transparent px-2 text-right font-mono tabular-nums outline-none transition-colors hover:bg-list-hover hover:text-primary focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-focus-ring",
                      isSelected ? "text-status-accent font-medium" : "text-tertiary",
                    )}
                  >
                    {line.oldLine ?? ""}
                  </button>
                  <button
                    type="button"
                    data-diff-gutter-new={lineIndex}
                    aria-label={lineLabel}
                    onClick={(event) => onLineSelect(lineIndex, event.shiftKey)}
                    className={cn(
                      "cursor-pointer border-0 border-r border-separator bg-transparent px-2 text-right font-mono tabular-nums outline-none transition-colors hover:bg-list-hover hover:text-primary focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-focus-ring",
                      isSelected ? "text-status-accent font-medium" : "text-tertiary",
                    )}
                  >
                    {line.newLine ?? ""}
                  </button>
                </>
              ) : (
                <>
                  <span className="border-r border-separator px-2 text-right tabular-nums text-tertiary">
                    {line.oldLine ?? ""}
                  </span>
                  <span className="border-r border-separator px-2 text-right tabular-nums text-tertiary">
                    {line.newLine ?? ""}
                  </span>
                </>
              )}
              <pre className="m-0 whitespace-pre px-3 text-primary">
                {line.kind === "addition" || line.kind === "deletion" ? (
                  <span className="sr-only">
                    {line.kind === "addition" ? "Added line: " : "Deleted line: "}
                  </span>
                ) : null}
                <span className="diff-line-marker" aria-hidden="true">
                  {line.kind === "addition" ? "+" : line.kind === "deletion" ? "−" : " "}
                </span>
                {highlighted !== null ? (
                  <span className="hljs" dangerouslySetInnerHTML={{ __html: highlighted }} />
                ) : (
                  <span className="hljs">{line.content}</span>
                )}
              </pre>
            </div>
            {showPopover ? popover : null}
          </React.Fragment>
        );
      })}
    </div>
  );
});

function computeVisibleDiffChunkRange(
  scrollTop: number,
  viewportHeight: number,
  chunkCount: number,
): { start: number; end: number } {
  if (chunkCount <= 0) return { start: 0, end: -1 };
  const chunkHeightPx = DIFF_CHUNK_SIZE * DIFF_LINE_HEIGHT_PX;
  const effectiveViewportHeight =
    Number.isFinite(viewportHeight) && viewportHeight > 0
      ? viewportHeight
      : DEFAULT_DIFF_VIEWPORT_HEIGHT;
  const clampedScrollTop = Number.isFinite(scrollTop) ? Math.max(0, scrollTop) : 0;
  const firstVisibleChunk = Math.min(chunkCount - 1, Math.floor(clampedScrollTop / chunkHeightPx));
  const lastVisibleChunk = Math.min(
    chunkCount - 1,
    Math.max(
      firstVisibleChunk,
      Math.ceil((clampedScrollTop + effectiveViewportHeight) / chunkHeightPx) - 1,
    ),
  );
  return {
    start: Math.max(0, firstVisibleChunk - DIFF_CHUNK_OVERSCAN),
    end: Math.min(chunkCount - 1, lastVisibleChunk + DIFF_CHUNK_OVERSCAN),
  };
}

function buildMountedDiffChunkIndices(
  chunkCount: number,
  visibleWindow: { start: number; end: number },
  selectedRange: { start: number; end: number } | null,
): number[] {
  if (chunkCount <= 0) return [];
  const start = Math.max(0, Math.min(chunkCount - 1, visibleWindow.start));
  const end = Math.max(start, Math.min(chunkCount - 1, visibleWindow.end));
  const indices = new Set<number>();
  for (let index = start; index <= end; index += 1) {
    indices.add(index);
  }
  if (selectedRange) {
    const selectedStartChunk = Math.max(
      0,
      Math.min(chunkCount - 1, Math.floor(selectedRange.start / DIFF_CHUNK_SIZE)),
    );
    const selectedEndChunk = Math.max(
      selectedStartChunk,
      Math.min(chunkCount - 1, Math.floor(selectedRange.end / DIFF_CHUNK_SIZE)),
    );
    if (selectedEndChunk - selectedStartChunk + 1 <= MAX_PINNED_SELECTION_CHUNKS) {
      for (let index = selectedStartChunk; index <= selectedEndChunk; index += 1) {
        indices.add(index);
      }
    } else {
      indices.add(selectedStartChunk);
      indices.add(selectedEndChunk);
    }
  }
  return [...indices].sort((a, b) => a - b);
}

function DiffViewer({
  diff,
  workspaceId,
  filePath,
}: {
  diff: GitFileDiff;
  workspaceId: string;
  filePath: string;
}) {
  const lines = React.useMemo(() => parseUnifiedDiff(diff.patch), [diff.patch]);
  const chunks = React.useMemo(() => chunkDiffLines(lines, DIFF_CHUNK_SIZE), [lines]);
  const language = React.useMemo(() => resolveHighlightLanguageForPath(diff.path), [diff.path]);
  const [selection, setSelection] = React.useState<{
    anchorIndex: number;
    endIndex: number;
  } | null>(null);
  const [commentText, setCommentText] = React.useState("");
  const [commentedRanges, setCommentedRanges] = React.useState<
    Array<{ startIndex: number; endIndex: number }>
  >([]);
  const commentInputRef = React.useRef<HTMLInputElement>(null);
  const scrollContainerRef = React.useRef<HTMLDivElement>(null);
  const [visibleWindow, setVisibleWindow] = React.useState<{ start: number; end: number }>(() =>
    computeVisibleDiffChunkRange(0, DEFAULT_DIFF_VIEWPORT_HEIGHT, chunks.length),
  );

  const chunkCount = chunks.length;
  const syncVisibleWindow = React.useCallback(() => {
    const container = scrollContainerRef.current;
    const scrollTop = container?.scrollTop ?? 0;
    const viewportHeight =
      container && container.clientHeight > 0
        ? container.clientHeight
        : DEFAULT_DIFF_VIEWPORT_HEIGHT;
    const next = computeVisibleDiffChunkRange(scrollTop, viewportHeight, chunkCount);
    setVisibleWindow((current) =>
      current.start === next.start && current.end === next.end ? current : next,
    );
  }, [chunkCount]);

  const hasScrollContainer = !diff.binary && lines.length > 0;
  React.useEffect(() => {
    if (!hasScrollContainer) return;
    const container = scrollContainerRef.current;
    if (!container) return;
    syncVisibleWindow();
    return observeResize(container, syncVisibleWindow);
  }, [hasScrollContainer, syncVisibleWindow]);

  const selectedRange = React.useMemo(
    () =>
      selection
        ? {
            start: Math.min(selection.anchorIndex, selection.endIndex),
            end: Math.max(selection.anchorIndex, selection.endIndex),
          }
        : null,
    [selection],
  );
  const selectedRangeLabel = selectedRange
    ? diffRangeLabel(lines, selectedRange.start, selectedRange.end)
    : "";

  const mountedChunkIndices = React.useMemo(
    () => buildMountedDiffChunkIndices(chunks.length, visibleWindow, selectedRange),
    [chunks.length, selectedRange, visibleWindow],
  );

  const handleLineSelect = React.useCallback(
    (lineIndex: number, shiftKey: boolean) => {
      if (diff.binary || lines.length === 0 || !isSelectableDiffLine(lines[lineIndex])) return;
      setSelection((current) => {
        if (shiftKey && current !== null) {
          return { anchorIndex: current.anchorIndex, endIndex: lineIndex };
        }
        return { anchorIndex: lineIndex, endIndex: lineIndex };
      });
      requestAnimationFrame(() => commentInputRef.current?.focus({ preventScroll: true }));
    },
    [diff.binary, lines],
  );

  const handleCancelComment = React.useCallback(() => {
    setSelection(null);
    setCommentText("");
  }, []);

  const handleSubmitComment = React.useCallback(() => {
    if (!selectedRange) return;
    const excerptLines = diffExcerptLines(lines, selectedRange.start, selectedRange.end);
    if (excerptLines.length === 0) return;
    const payload = buildDiffReviewComment({
      id: crypto.randomUUID(),
      filePath,
      rangeLabel: selectedRangeLabel,
      comment: commentText,
      diffLines: excerptLines,
    });
    const recipient = reviewCommentDelivery.capture(workspaceId);
    if (!recipient || !recipient.deliver(payload)) {
      toast.info(REVIEW_COMMENT_UNAVAILABLE);
      return;
    }
    setCommentedRanges((current) => [
      ...current,
      { startIndex: selectedRange.start, endIndex: selectedRange.end },
    ]);
    setSelection(null);
    setCommentText("");
  }, [commentText, filePath, lines, selectedRange, selectedRangeLabel, workspaceId]);
  if (diff.binary) {
    return (
      <EmptyState
        className="h-full"
        title="Binary change"
        description="Aiden can list this change, but there is no text diff to display."
      />
    );
  }
  if (lines.length === 0) {
    return (
      <EmptyState
        className="h-full"
        title="No textual changes"
        description="The file state changed without a line-level diff. Refresh if the workspace is still changing."
      />
    );
  }

  const renderedItems: React.ReactNode[] = [];
  let nextExpectedChunk = 0;
  for (const chunkIndex of mountedChunkIndices) {
    const chunk = chunks[chunkIndex];
    if (!chunk) continue;
    if (chunkIndex > nextExpectedChunk) {
      const unmountedLines = (chunkIndex - nextExpectedChunk) * DIFF_CHUNK_SIZE;
      renderedItems.push(
        <div
          key={`spacer-${nextExpectedChunk}-${chunkIndex}`}
          data-diff-spacer=""
          aria-hidden="true"
          style={{ height: unmountedLines * DIFF_LINE_HEIGHT_PX }}
        />,
      );
    }
    const chunkStart = chunkIndex * DIFF_CHUNK_SIZE;
    const chunkEnd = chunkStart + chunk.length - 1;
    const chunkSelectedRange =
      selectedRange && selectedRange.end >= chunkStart && selectedRange.start <= chunkEnd
        ? selectedRange
        : null;
    const showPopoverInChunk = Boolean(
      selectedRange && selectedRange.end >= chunkStart && selectedRange.end <= chunkEnd,
    );
    const popover = showPopoverInChunk ? (
      <div
        data-review-comment-inline-popover=""
        className="border-y border-separator bg-well/70 px-4 py-2.5 font-sans"
      >
        <div className="max-w-lg rounded-popover bg-popover p-3 shadow-popover">
          <div className="mb-2 flex items-center justify-between gap-2">
            <Text variant="small" color="secondary">
              Comment on{" "}
              <span className="font-mono font-medium text-accent-text">{selectedRangeLabel}</span>
            </Text>
          </div>
          <Input
            ref={commentInputRef}
            value={commentText}
            onChange={(event) => setCommentText(event.target.value)}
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
            aria-label={`Review comment for ${selectedRangeLabel}`}
            className="w-full"
          />
          <div className="mt-2.5 flex items-center justify-end gap-2">
            <Button variant="transparent" size="small" onClick={handleCancelComment}>
              Cancel
            </Button>
            <Button variant="filled" size="small" onClick={handleSubmitComment}>
              Add to chat
            </Button>
          </div>
        </div>
      </div>
    ) : null;
    renderedItems.push(
      <DiffChunk
        key={chunk[0]?.key ?? chunkIndex}
        chunk={chunk}
        chunkIndex={chunkIndex}
        language={language}
        selectedRange={chunkSelectedRange}
        commentedRanges={commentedRanges}
        onLineSelect={handleLineSelect}
        popover={popover}
      />,
    );
    nextExpectedChunk = chunkIndex + 1;
  }
  if (nextExpectedChunk < chunks.length) {
    const trailingLines = lines.length - nextExpectedChunk * DIFF_CHUNK_SIZE;
    if (trailingLines > 0) {
      renderedItems.push(
        <div
          key={`spacer-${nextExpectedChunk}-${chunks.length}`}
          data-diff-spacer=""
          aria-hidden="true"
          style={{ height: trailingLines * DIFF_LINE_HEIGHT_PX }}
        />,
      );
    }
  }

  return (
    <div
      ref={scrollContainerRef}
      data-diff-scroll-container=""
      onScroll={syncVisibleWindow}
      className="code-font-sized h-full overflow-auto bg-background font-mono leading-[18px] select-text"
    >
      {diff.truncated ? (
        <div className="sticky top-0 z-10 bg-status-warning-surface px-3 py-2 font-sans text-small text-status-warning">
          This large diff is truncated.
        </div>
      ) : null}
      <div className="min-w-max py-2">{renderedItems}</div>
    </div>
  );
}

function ReviewFileContent({
  workspaceId,
  active,
  files,
  fetching = false,
  awaitingRefetch = false,
  snapshotKey,
  expectedReviewSnapshot,
  comparison,
  reviewRequest,
  onOpenFile,
}: {
  workspaceId: string;
  active: boolean;
  files: GitReviewFile[];
  fetching?: boolean;
  awaitingRefetch?: boolean;
  snapshotKey: string;
  expectedReviewSnapshot?: string;
  comparison?: GitComparison;
  reviewRequest?: Pick<EnvironmentReviewRequest, "id" | "focusPath" | "highlightPaths"> | null;
  onOpenFile: (path: string) => void;
}) {
  const [selectedPath, setSelectedPath] = React.useState<string | null>(null);
  const [dismissedFilterId, setDismissedFilterId] = React.useState<number | null>(null);
  const handledRequestIdRef = React.useRef<number | null>(null);

  const highlightSet = React.useMemo(() => {
    const normalized = (reviewRequest?.highlightPaths ?? [])
      .map((path) => normalizeWorkspaceRelativePath(path))
      .filter((path): path is string => Boolean(path));
    return normalized.length > 0 ? new Set(normalized) : null;
  }, [reviewRequest?.highlightPaths]);
  const normalizedFocusPath = React.useMemo(
    () => normalizeWorkspaceRelativePath(reviewRequest?.focusPath),
    [reviewRequest?.focusPath],
  );
  const fallbackOpenPath = normalizedFocusPath ?? reviewRequest?.highlightPaths?.[0];
  const filterActive = Boolean(
    highlightSet && reviewRequest && dismissedFilterId !== reviewRequest.id,
  );
  const matchingFiles = React.useMemo(
    () =>
      filterActive && highlightSet
        ? files.filter((file) => {
            const normalized = normalizeWorkspaceRelativePath(file.path) ?? file.path;
            return highlightSet.has(normalized);
          })
        : files,
    [files, filterActive, highlightSet],
  );
  const visibleFiles = matchingFiles.length > 0 ? matchingFiles : files;
  const selectedFile = visibleFiles.find((file) => file.path === selectedPath) ?? null;

  React.useEffect(() => {
    setSelectedPath(null);
    handledRequestIdRef.current = null;
  }, [comparison?.targetRef, workspaceId]);

  // Single merged reconciliation effect so a new reviewRequest's focusPath is never
  // overwritten by fallback selection in the same commit flush, and stale cached
  // git:review snapshots wait until a refetch settles before giving up on a match.
  React.useEffect(() => {
    if (visibleFiles.length === 0) {
      setSelectedPath(null);
      return;
    }

    if (reviewRequest && handledRequestIdRef.current !== reviewRequest.id) {
      const requested =
        (normalizedFocusPath
          ? visibleFiles.find(
              (file) =>
                (normalizeWorkspaceRelativePath(file.path) ?? file.path) === normalizedFocusPath,
            )
          : undefined) ??
        (highlightSet
          ? visibleFiles.find((file) =>
              highlightSet.has(normalizeWorkspaceRelativePath(file.path) ?? file.path),
            )
          : undefined);
      if (requested) {
        handledRequestIdRef.current = reviewRequest.id;
        setSelectedPath(requested.path);
        return;
      }
      if (!fetching && !awaitingRefetch) {
        handledRequestIdRef.current = reviewRequest.id;
      }
    }

    if (!selectedPath || !visibleFiles.some((file) => file.path === selectedPath)) {
      setSelectedPath(visibleFiles[0].path);
    }
  }, [
    awaitingRefetch,
    fetching,
    highlightSet,
    normalizedFocusPath,
    reviewRequest,
    selectedPath,
    visibleFiles,
  ]);

  const diff = useFileDiff(
    workspaceId,
    selectedFile?.path ?? null,
    active,
    snapshotKey,
    expectedReviewSnapshot,
    comparison,
  );

  const filterBannerText =
    matchingFiles.length > 0
      ? `From this reply (${matchingFiles.length})`
      : "Changes from this reply are no longer in the working tree";

  return (
    <>
      {filterActive && reviewRequest ? (
        <div
          data-review-reply-filter=""
          className="flex shrink-0 items-center justify-between gap-2 border-b border-separator bg-status-accent-surface px-3 py-1.5 text-small"
        >
          <span className="min-w-0 truncate text-status-accent" title={filterBannerText}>
            {filterBannerText}
          </span>
          <div className="flex shrink-0 items-center gap-1">
            {matchingFiles.length === 0 && fallbackOpenPath ? (
              <Button
                variant="transparent"
                size="small"
                onClick={() => onOpenFile(fallbackOpenPath)}
              >
                Open file
              </Button>
            ) : null}
            <Button
              variant="transparent"
              size="small"
              onClick={() => setDismissedFilterId(reviewRequest.id)}
            >
              Show all
            </Button>
          </div>
        </div>
      ) : null}
      <div className="max-h-48 shrink-0 overflow-y-auto border-b border-separator p-1.5">
        {visibleFiles.map((file) => {
          const selected = selectedFile?.path === file.path;
          const stagedState = comparison
            ? "branch comparison"
            : file.staged && file.unstaged
              ? "staged and unstaged"
              : file.staged
                ? "staged"
                : "unstaged";
          return (
            <button
              key={file.path}
              type="button"
              onClick={() => setSelectedPath(file.path)}
              aria-current={selected ? "true" : undefined}
              aria-label={`${file.path}, ${file.status}, ${stagedState}${
                file.additions !== undefined || file.deletions !== undefined
                  ? `, ${file.additions ?? 0} additions, ${file.deletions ?? 0} deletions`
                  : ""
              }`}
              className={cn(
                "group flex min-h-10 w-full items-center gap-2 rounded-control px-2 text-left outline-none transition-colors duration-(--motion-duration) ease-standard focus-visible:bg-list-selection focus-visible:outline-none",
                selected ? "bg-list-selection" : "hover:bg-list-hover active:bg-list-selection",
              )}
            >
              <span
                className={cn(
                  "grid size-5 shrink-0 place-items-center rounded-md bg-control text-mini font-semibold",
                  (file.status === "added" || file.status === "untracked") && "text-support-green",
                  (file.status === "deleted" || file.status === "conflicted") && "text-support-red",
                )}
                aria-label={file.status}
              >
                {STATUS_LABEL[file.status]}
              </span>
              <span className="min-w-0 flex-1">
                <span className="block truncate text-small-strong text-primary">
                  {fileName(file.path)}
                </span>
                <span className="block truncate text-mini text-tertiary">
                  {file.previousPath ? `${file.previousPath} → ` : ""}
                  {parentPath(file.path) || "Workspace root"}
                </span>
              </span>
              {file.binary ? <Binary className="size-3.5 shrink-0 text-tertiary" /> : null}
              {file.additions !== undefined || file.deletions !== undefined ? (
                <span className="flex shrink-0 gap-1 font-mono text-mini tabular-nums">
                  <span className="text-support-green">+{file.additions ?? 0}</span>
                  <span className="text-support-red">−{file.deletions ?? 0}</span>
                </span>
              ) : null}
            </button>
          );
        })}
      </div>
      <div className="flex min-h-0 flex-1 flex-col">
        <div className="flex h-9 shrink-0 items-center gap-2 border-b border-separator px-3">
          <FileCode2 className="size-3.5 shrink-0 text-tertiary" />
          <Text variant="small-strong" truncate className="min-w-0 flex-1">
            {selectedFile?.path ?? "Diff"}
          </Text>
          <Button
            variant="transparent"
            size="small"
            onClick={() => selectedFile && onOpenFile(selectedFile.path)}
            disabled={!selectedFile || selectedFile.status === "deleted" || selectedFile.binary}
          >
            Open file
          </Button>
        </div>
        <div className="min-h-0 flex-1">
          {diff.loading && !diff.data ? (
            <div className="space-y-2 p-4" aria-label="Loading diff">
              {[88, 70, 92, 56, 76, 82].map((width, index) => (
                <div
                  key={index}
                  className="h-2 rounded-pill bg-control motion-safe:animate-pulse"
                  style={{ width: `${width}%` }}
                />
              ))}
            </div>
          ) : diff.error && !diff.data ? (
            <div className="flex h-full flex-col items-center justify-center gap-2 px-6 text-center">
              <GitCompareArrows className="size-5 text-tertiary" />
              <Text variant="small" color="secondary" as="p">
                {diff.error}
              </Text>
              <Button
                size="small"
                onClick={() => {
                  if (comparison || expectedReviewSnapshot) void diff.refetch();
                }}
              >
                Retry diff
              </Button>
            </div>
          ) : diff.data ? (
            <div className="flex h-full min-h-0 flex-col">
              {diff.error ? (
                <div className="shrink-0 bg-status-warning-surface px-3 py-2 text-small text-status-warning">
                  Diff refresh failed. Showing the last snapshot.
                </div>
              ) : null}
              <div className="min-h-0 flex-1">
                <DiffViewer
                  key={`${selectedFile?.path ?? diff.data.path}:${snapshotKey}`}
                  diff={diff.data}
                  workspaceId={workspaceId}
                  filePath={selectedFile?.path ?? diff.data.path}
                />
              </div>
            </div>
          ) : null}
        </div>
      </div>
    </>
  );
}

function WorkingChangesPanel({
  workspace,
  active,
  reviewRequest,
  onOpenFile,
}: {
  workspace: Workspace | undefined;
  active: boolean;
  reviewRequest?: Pick<EnvironmentReviewRequest, "id" | "focusPath" | "highlightPaths"> | null;
  onOpenFile: (path: string) => void;
}) {
  const review = useGitReview(
    workspace?.id,
    active && Boolean(workspace?.folderPath) && workspace?.permission !== "none",
  );
  const files = review.data?.files ?? EMPTY_REVIEW_FILES;
  const reviewSnapshotKey = review.data?.commit.snapshot ?? `review:${review.dataUpdatedAt}`;
  const { refetch } = review;
  const refresh = React.useCallback(() => {
    void refetch();
  }, [refetch]);
  const [refetchedRequestId, setRefetchedRequestId] = React.useState<number | null>(null);
  const fallbackOpenPath =
    normalizeWorkspaceRelativePath(reviewRequest?.focusPath) ??
    normalizeWorkspaceRelativePath(reviewRequest?.highlightPaths?.[0]);

  const hasMissingRequestedPath = React.useMemo(() => {
    if (!active || !reviewRequest || !review.data?.isRepo) return false;
    const requestedPaths = [
      ...(reviewRequest.focusPath ? [reviewRequest.focusPath] : []),
      ...(reviewRequest.highlightPaths ?? []),
    ]
      .map((path) => normalizeWorkspaceRelativePath(path))
      .filter((path): path is string => Boolean(path));
    if (requestedPaths.length === 0) return false;
    const present = new Set(
      files.map((file) => normalizeWorkspaceRelativePath(file.path) ?? file.path),
    );
    return requestedPaths.some((path) => !present.has(path));
  }, [active, files, review.data?.isRepo, reviewRequest]);

  const awaitingRefetch = Boolean(
    reviewRequest && refetchedRequestId !== reviewRequest.id && hasMissingRequestedPath,
  );

  // If a new reply diff request references paths missing from a cached git:review
  // snapshot, refetch once so newly edited files appear and get focused.
  // check-aiden-rules: allow no-unreasoned-state-sync triggers one-shot git:review refetch for newly requested paths and records the refetched request id
  React.useEffect(() => {
    if (!awaitingRefetch || !reviewRequest) return;
    setRefetchedRequestId(reviewRequest.id);
    void refetch();
  }, [awaitingRefetch, refetch, reviewRequest]);
  const reviewError = review.error
    ? errorMessage(review.error, "Aiden could not load workspace changes.")
    : null;

  if (!workspace?.folderPath) {
    return (
      <EmptyState
        className="h-full"
        title="No workspace folder"
        description="Choose a local workspace to review file changes beside the conversation."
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

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex h-10 shrink-0 items-center gap-2 border-b border-separator px-3">
        <GitBranch className="size-3.5 shrink-0 text-tertiary" />
        <Text variant="small-strong" truncate className="min-w-0 flex-1">
          {review.data?.branch ?? workspace.name}
        </Text>
        {review.data?.isRepo ? (
          <Text variant="small" color="tertiary" className="shrink-0 tabular-nums">
            {files.length} {files.length === 1 ? "file" : "files"}
          </Text>
        ) : null}
        <Button
          variant="transparent"
          size="small"
          iconOnly
          onClick={refresh}
          disabled={review.isFetching}
          aria-label="Refresh changes"
          title="Refresh changes"
        >
          <RefreshCw />
        </Button>
      </div>

      {review.isLoading && !review.data ? (
        <ReviewSkeleton />
      ) : reviewError && !review.data ? (
        <div className="flex h-full flex-col items-center justify-center gap-3 px-6 text-center">
          <AlertCircle className="size-5 text-status-red" />
          <div>
            <Text variant="strong" as="p">
              Review unavailable
            </Text>
            <Text variant="small" color="secondary" as="p" className="mt-1 max-w-sm">
              {reviewError}
            </Text>
          </div>
          <Button size="small" onClick={() => void review.refetch()}>
            Try again
          </Button>
        </div>
      ) : !review.data ? (
        <ReviewSkeleton />
      ) : !review.data.isRepo ? (
        <EmptyState
          className="h-full"
          title="Not a Git workspace"
          description="Review shows working-tree changes when the selected folder belongs to a Git repository. Files is still available."
          action={
            fallbackOpenPath ? (
              <Button size="small" onClick={() => onOpenFile(fallbackOpenPath)}>
                Open file
              </Button>
            ) : undefined
          }
        />
      ) : files.length === 0 ? (
        <div className="flex h-full flex-col items-center justify-center gap-2 px-6 text-center">
          <span className="grid size-9 place-items-center rounded-pill bg-status-green-surface text-status-green">
            <Check className="size-4.5" />
          </span>
          <Text variant="strong" as="p">
            Working tree is clean
          </Text>
          <Text variant="small" color="secondary" as="p" className="max-w-sm">
            {fallbackOpenPath
              ? "Changes from this reply have already been committed or cleared."
              : "New edits will appear here without moving you away from the conversation."}
          </Text>
          {fallbackOpenPath ? (
            <Button size="small" className="mt-1" onClick={() => onOpenFile(fallbackOpenPath)}>
              Open {fileName(fallbackOpenPath)}
            </Button>
          ) : null}
        </div>
      ) : (
        <>
          {reviewError ? (
            <div className="shrink-0 bg-status-warning-surface px-3 py-2 text-small text-status-warning">
              Refresh failed. Showing the last review snapshot.
            </div>
          ) : null}
          <ReviewFileContent
            workspaceId={workspace.id}
            active={active}
            files={files}
            fetching={review.isFetching}
            awaitingRefetch={awaitingRefetch}
            snapshotKey={reviewSnapshotKey}
            expectedReviewSnapshot={review.data?.commit.snapshot}
            reviewRequest={reviewRequest}
            onOpenFile={onOpenFile}
          />
        </>
      )}
    </div>
  );
}

interface ComparisonTarget {
  label: string;
  value: string;
  remote: boolean;
}

function comparisonTargets(
  branches: ReturnType<typeof useGitBranches>["data"],
): ComparisonTarget[] {
  if (!branches?.isRepo) return [];
  const local = branches.branches
    .filter((branch) => branch !== branches.current)
    .map((branch) => ({ label: branch, value: `refs/heads/${branch}`, remote: false }));
  const remote = branches.remoteBranches.map((branch) => ({
    label: branch,
    value: `refs/remotes/${branch}`,
    remote: true,
  }));
  return [...local, ...remote];
}

function suggestedComparisonTarget(
  targets: ComparisonTarget[],
  upstream: string | undefined,
  defaultBranch: string | undefined,
): string | undefined {
  const upstreamTarget = upstream ? `refs/remotes/${upstream}` : undefined;
  return (
    targets.find((target) => target.value === upstreamTarget)?.value ??
    targets.find((target) => !target.remote && target.label === defaultBranch)?.value ??
    targets.find((target) => target.remote && target.label.endsWith(`/${defaultBranch ?? ""}`))
      ?.value ??
    targets[0]?.value
  );
}

function CompareBranchPanel({
  workspace,
  active,
  onOpenFile,
}: {
  workspace: Workspace | undefined;
  active: boolean;
  onOpenFile: (path: string) => void;
}) {
  const available = Boolean(workspace?.folderPath) && workspace?.permission !== "none";
  const branches = useGitBranches(workspace?.id, active && available);
  const targets = React.useMemo(() => comparisonTargets(branches.data), [branches.data]);
  const [targetRef, setTargetRef] = React.useState<string | undefined>();

  React.useEffect(() => setTargetRef(undefined), [workspace?.id]);
  React.useEffect(() => {
    if (targetRef && targets.some((target) => target.value === targetRef)) return;
    setTargetRef(
      suggestedComparisonTarget(targets, branches.data?.upstream, branches.data?.defaultBranch),
    );
  }, [branches.data?.defaultBranch, branches.data?.upstream, targetRef, targets]);

  const comparison = useGitComparison(workspace?.id, targetRef, active && available);
  const branchesError = branches.error
    ? errorMessage(branches.error, "Aiden could not load comparison branches.")
    : null;
  const comparisonError = comparison.error
    ? errorMessage(comparison.error, "Aiden could not compare these branches.")
    : null;
  const refresh = () => {
    void branches.refetch();
    if (targetRef) void comparison.refetch();
  };

  if (!workspace?.folderPath) {
    return (
      <EmptyState
        className="h-full"
        title="No workspace folder"
        description="Choose a local workspace to compare branches."
      />
    );
  }
  if (workspace.permission === "none") {
    return (
      <EmptyState
        className="h-full"
        title="File access is off"
        description="Enable workspace access before comparing branches."
      />
    );
  }

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex min-h-11 shrink-0 items-center gap-2 border-b border-separator px-3">
        <GitBranch className="size-3.5 shrink-0 text-tertiary" aria-hidden="true" />
        <Text variant="small-strong" truncate className="min-w-0 max-w-[32%] shrink-0">
          {comparison.data
            ? (comparison.data.currentBranch ?? "Detached HEAD")
            : (branches.data?.current ?? workspace.name)}
        </Text>
        <span className="text-small text-tertiary" aria-hidden="true">
          with
        </span>
        <Select
          value={targetRef ?? ""}
          onValueChange={setTargetRef}
          disabled={targets.length === 0}
        >
          <SelectTrigger size="small" className="min-w-0 flex-1" aria-label="Comparison branch">
            <SelectValue placeholder="Choose branch" />
          </SelectTrigger>
          <SelectContent>
            {targets.map((target) => (
              <SelectItem key={target.value} value={target.value}>
                {target.remote ? `Last fetched · ${target.label}` : target.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Button
          variant="transparent"
          size="small"
          iconOnly
          onClick={refresh}
          disabled={branches.isFetching || comparison.isFetching}
          aria-label="Refresh branch comparison"
          title="Refresh local branch references"
        >
          <RefreshCw />
        </Button>
      </div>

      {comparison.data ? (
        <div className="flex h-8 shrink-0 items-center justify-between gap-2 border-b border-separator bg-well/50 px-3 text-small text-secondary">
          <span>Compared from merge base · no fetch</span>
          <span
            className="shrink-0 font-mono tabular-nums"
            aria-label={`${comparison.data.ahead} commits ahead, ${comparison.data.behind} commits behind`}
          >
            ↑{comparison.data.ahead} ↓{comparison.data.behind}
          </span>
        </div>
      ) : null}

      {branchesError && targets.length > 0 ? (
        <div className="shrink-0 bg-status-warning-surface px-3 py-2 text-small text-status-warning">
          Branch refresh failed. Showing the last local branch list.
        </div>
      ) : null}

      {branches.isLoading && !branches.data ? (
        <ReviewSkeleton />
      ) : branchesError && (!branches.data || targets.length === 0) ? (
        <div className="flex h-full flex-col items-center justify-center gap-3 px-6 text-center">
          <AlertCircle className="size-5 text-status-red" aria-hidden="true" />
          <div>
            <Text variant="strong" as="p">
              Branch list unavailable
            </Text>
            <Text variant="small" color="secondary" as="p" className="mt-1 max-w-sm">
              {branchesError}
            </Text>
          </div>
          <Button size="small" onClick={() => void branches.refetch()}>
            Try again
          </Button>
        </div>
      ) : branches.data && !branches.data.isRepo ? (
        <EmptyState
          className="h-full"
          title="Not a Git workspace"
          description="Branch comparison is available for Git workspaces. Files remains usable."
        />
      ) : targets.length === 0 ? (
        <EmptyState
          className="h-full"
          title="No branch to compare"
          description="Create another local branch or fetch one outside Aiden, then refresh. Aiden never fetches implicitly."
        />
      ) : comparison.isLoading && !comparison.data ? (
        <ReviewSkeleton />
      ) : comparisonError && !comparison.data ? (
        <div className="flex h-full flex-col items-center justify-center gap-3 px-6 text-center">
          <AlertCircle className="size-5 text-status-red" aria-hidden="true" />
          <div>
            <Text variant="strong" as="p">
              Comparison unavailable
            </Text>
            <Text variant="small" color="secondary" as="p" className="mt-1 max-w-sm">
              {comparisonError}
            </Text>
          </div>
          <Button size="small" onClick={() => void comparison.refetch()}>
            Try again
          </Button>
        </div>
      ) : comparison.data && comparison.data.files.length === 0 ? (
        <div className="flex h-full flex-col items-center justify-center gap-2 px-6 text-center">
          <span className="grid size-9 place-items-center rounded-pill bg-status-green-surface text-status-green">
            <Check className="size-4.5" aria-hidden="true" />
          </span>
          <Text variant="strong" as="p">
            {comparison.data.ahead === 0 && comparison.data.behind === 0
              ? "Branches are identical"
              : "No file differences"}
          </Text>
          <Text variant="small" color="secondary" as="p" className="max-w-sm">
            {comparison.data.ahead === 0 && comparison.data.behind === 0
              ? "Both references point to the same history."
              : "The histories differ, but the current branch has the same tree as their merge base."}
          </Text>
        </div>
      ) : comparison.data ? (
        <>
          {comparisonError ? (
            <div className="shrink-0 bg-status-warning-surface px-3 py-2 text-small text-status-warning">
              Refresh failed. Showing the last comparison snapshot.
            </div>
          ) : null}
          <ReviewFileContent
            workspaceId={workspace.id}
            active={active}
            files={comparison.data.files}
            snapshotKey={comparison.data.snapshot}
            comparison={comparison.data}
            onOpenFile={onOpenFile}
          />
        </>
      ) : null}
    </div>
  );
}

function TurnDiffPanel({
  workspace,
  chatId,
  active,
  selectedTurnId,
  onSelectTurnId,
  reviewRequest,
  onOpenFile,
}: {
  workspace: Workspace | undefined;
  chatId?: string;
  active: boolean;
  selectedTurnId?: string | null;
  onSelectTurnId?: (turnId: string | null) => void;
  reviewRequest?: Pick<
    EnvironmentReviewRequest,
    "id" | "focusPath" | "highlightPaths" | "turnId"
  > | null;
  onOpenFile: (path: string) => void;
}) {
  const queryClient = useQueryClient();
  const [userSelection, setUserSelection] = React.useState<{
    requestId: number | null;
    turnId: string;
  } | null>(null);
  const requestId = reviewRequest?.id ?? null;
  const preferredTurnId =
    selectedTurnId ??
    (userSelection?.requestId === requestId ? userSelection.turnId : null) ??
    reviewRequest?.turnId ??
    null;
  const checkpointsQuery = useGitTurnCheckpoints(workspace?.id, chatId, active);
  const checkpoints = React.useMemo(
    () => checkpointsQuery.data?.checkpoints ?? [],
    [checkpointsQuery.data?.checkpoints],
  );
  const effectiveTurnId = React.useMemo(() => {
    if (preferredTurnId && checkpoints.some((item) => item.checkpoint.turnId === preferredTurnId)) {
      return preferredTurnId;
    }
    return checkpoints.length > 0 ? checkpoints[checkpoints.length - 1]!.checkpoint.turnId : null;
  }, [checkpoints, preferredTurnId]);

  const activeItem = React.useMemo(
    () => checkpoints.find((item) => item.checkpoint.turnId === effectiveTurnId) ?? null,
    [checkpoints, effectiveTurnId],
  );

  const summaryDiffQuery = useGitTurnDiff(
    workspace?.id,
    chatId,
    effectiveTurnId ?? undefined,
    undefined,
    active && Boolean(effectiveTurnId),
  );

  const files = React.useMemo(
    () => summaryDiffQuery.data?.files ?? [],
    [summaryDiffQuery.data?.files],
  );
  const [selectedPath, setSelectedPath] = React.useState<string | null>(null);
  const effectivePath =
    selectedPath && files.some((file) => file.path === selectedPath)
      ? selectedPath
      : (files[0]?.path ?? null);

  const fileDiffQuery = useGitTurnDiff(
    workspace?.id,
    chatId,
    effectiveTurnId ?? undefined,
    effectivePath ?? undefined,
    active && Boolean(effectiveTurnId) && Boolean(effectivePath),
  );

  const [confirmRollback, setConfirmRollback] = React.useState(false);
  const [rollingBack, setRollingBack] = React.useState(false);
  const [blocked, setBlocked] = React.useState<CheckpointRestoreSafetyResult | null>(null);
  const [rollbackError, setRollbackError] = React.useState<string | null>(null);
  const [copiedPatch, setCopiedPatch] = React.useState(false);

  const handleCopyReversePatch = async () => {
    if (!workspace?.id || !chatId || !effectiveTurnId) return;
    try {
      const reverse = await turnCheckpointsApi.turnDiff(workspace.id, {
        chatId,
        turnId: effectiveTurnId,
        reverse: true,
      });
      await navigator.clipboard.writeText(reverse.patch);
      setCopiedPatch(true);
      setTimeout(() => setCopiedPatch(false), 2_000);
    } catch (error) {
      setRollbackError(errorMessage(error, "Aiden could not copy the reverse patch."));
    }
  };

  const handleRollback = async () => {
    if (!workspace?.id || !chatId || !effectiveTurnId || rollingBack) return;
    setRollingBack(true);
    setBlocked(null);
    setRollbackError(null);
    try {
      const result = await turnCheckpointsApi.rollbackTurn(workspace.id, {
        chatId,
        turnId: effectiveTurnId,
      });
      if (result.ok) {
        setConfirmRollback(false);
        await Promise.all([
          queryClient.invalidateQueries({ queryKey: queryKeys.gitReview(workspace.id) }),
          queryClient.invalidateQueries({
            queryKey: turnCheckpointQueryKeys.turnCheckpoints(workspace.id, chatId),
          }),
          queryClient.invalidateQueries({ queryKey: queryKeys.chat(chatId) }),
        ]);
      } else if (result.blocked) {
        setBlocked(result.blocked);
        setConfirmRollback(false);
      } else {
        setRollbackError(result.error ?? "Aiden could not roll back this turn.");
        setConfirmRollback(false);
      }
    } catch (error) {
      setRollbackError(errorMessage(error, "Aiden could not roll back this turn."));
      setConfirmRollback(false);
    } finally {
      setRollingBack(false);
    }
  };

  if (!workspace?.folderPath) {
    return (
      <EmptyState
        className="h-full"
        title="No workspace folder"
        description="Attach a Git folder to inspect per-turn checkpoints."
      />
    );
  }

  if (!chatId) {
    return (
      <EmptyState
        className="h-full"
        title="No active chat"
        description="Open a chat to inspect per-turn Git checkpoints."
      />
    );
  }

  if (checkpointsQuery.isPending) {
    return <ReviewSkeleton />;
  }

  if (checkpointsQuery.error) {
    return (
      <EmptyState
        className="h-full"
        title="Could not load turn checkpoints"
        description={errorMessage(checkpointsQuery.error, "Aiden could not read turn checkpoints.")}
      />
    );
  }

  if (checkpointsQuery.data && !checkpointsQuery.data.isRepo) {
    return (
      <EmptyState
        className="h-full"
        title="Not a Git repository"
        description="Per-turn checkpoints are recorded automatically for Git workspaces."
      />
    );
  }

  if (checkpoints.length === 0) {
    return (
      <EmptyState
        className="h-full"
        title="No turn checkpoints yet"
        description="Settled coding turns in this Git workspace will record per-turn checkpoints here."
      />
    );
  }

  const activeFileDiff: GitFileDiff | null = fileDiffQuery.data
    ? {
        path: effectivePath ?? "",
        patch: fileDiffQuery.data.patch,
        binary: fileDiffQuery.data.binary,
        truncated: fileDiffQuery.data.truncated,
      }
    : null;

  return (
    <div className="flex h-full min-h-0 flex-col" data-review-turn-panel="true">
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-separator px-3 py-2">
        <div className="flex min-w-0 items-center gap-2">
          <Select
            value={effectiveTurnId ?? ""}
            onValueChange={(nextTurnId) => {
              setSelectedPath(null);
              setBlocked(null);
              setRollbackError(null);
              setConfirmRollback(false);
              setUserSelection({ requestId, turnId: nextTurnId });
              onSelectTurnId?.(nextTurnId);
            }}
          >
            <SelectTrigger className="h-7 w-[220px] text-small" aria-label="Select turn checkpoint">
              <SelectValue placeholder="Select a turn" />
            </SelectTrigger>
            <SelectContent>
              {checkpoints.map((item, index) => (
                <SelectItem key={item.checkpoint.turnId} value={item.checkpoint.turnId}>
                  {`Turn ${index + 1} · ${item.checkpoint.fileCount} ${
                    item.checkpoint.fileCount === 1 ? "file" : "files"
                  }${item.checkpoint.rolledBackAt ? " (rolled back)" : ""}`}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          {summaryDiffQuery.data ? (
            <span className="text-mini text-tertiary tabular-nums">
              <span className="text-status-green">+{summaryDiffQuery.data.summary.additions}</span>{" "}
              <span className="text-status-red">−{summaryDiffQuery.data.summary.deletions}</span>
            </span>
          ) : null}
        </div>

        <div className="flex items-center gap-1.5">
          <Button
            variant="transparent"
            size="small"
            onClick={() => void handleCopyReversePatch()}
            disabled={!effectiveTurnId || files.length === 0}
          >
            {copiedPatch ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
            <span>{copiedPatch ? "Copied" : "Copy reverse patch"}</span>
          </Button>
          {activeItem?.checkpoint.rolledBackAt ? (
            <span className="inline-flex items-center gap-1 rounded-control bg-well px-2 py-1 text-mini text-secondary">
              <Check className="size-3" />
              Rolled back
            </span>
          ) : confirmRollback ? (
            <div className="flex items-center gap-1">
              <Button
                variant="destructive"
                size="small"
                disabled={rollingBack}
                onClick={() => void handleRollback()}
              >
                {rollingBack ? "Rolling back…" : "Confirm rollback"}
              </Button>
              <Button
                variant="transparent"
                size="small"
                disabled={rollingBack}
                onClick={() => setConfirmRollback(false)}
              >
                Cancel
              </Button>
            </div>
          ) : (
            <Button
              variant="filled"
              size="small"
              disabled={!effectiveTurnId || files.length === 0}
              onClick={() => {
                setBlocked(null);
                setRollbackError(null);
                setConfirmRollback(true);
              }}
            >
              <RotateCcw className="size-3.5" />
              <span>Rollback turn</span>
            </Button>
          )}
        </div>
      </div>

      {blocked ? (
        <div
          role="status"
          data-review-turn-rollback-blocked="true"
          className="flex flex-wrap items-center justify-between gap-2 border-b border-separator bg-status-warning-surface px-3 py-2 text-small text-status-warning"
        >
          <span className="min-w-0 flex-1">{blocked.message}</span>
          <Button variant="filled" size="small" onClick={() => void handleCopyReversePatch()}>
            <Copy className="size-3.5" />
            <span>{copiedPatch ? "Copied" : "Copy reverse patch"}</span>
          </Button>
        </div>
      ) : null}

      {rollbackError ? (
        <div
          role="alert"
          className="border-b border-separator bg-status-red-surface px-3 py-2 text-small text-status-red"
        >
          {rollbackError}
        </div>
      ) : null}

      {summaryDiffQuery.data && summaryDiffQuery.data.excludedImportFileCount > 0 ? (
        <div className="border-b border-separator bg-well px-3 py-1.5 text-mini text-secondary">
          {`Excluded ${summaryDiffQuery.data.excludedImportFileCount} unrelated ${
            summaryDiffQuery.data.excludedImportFileCount === 1 ? "file" : "files"
          } from a Git HEAD change during this turn.`}
        </div>
      ) : null}

      {summaryDiffQuery.isPending ? (
        <ReviewSkeleton />
      ) : summaryDiffQuery.error ? (
        <EmptyState
          className="h-full"
          title="Could not load turn diff"
          description={errorMessage(
            summaryDiffQuery.error,
            "Aiden could not compute this turn diff.",
          )}
        />
      ) : files.length === 0 ? (
        <EmptyState
          className="h-full"
          title="No file changes in this turn"
          description="The working tree matched the pre-turn baseline checkpoint."
        />
      ) : (
        <div className="grid min-h-0 flex-1 grid-cols-[minmax(160px,220px)_minmax(0,1fr)]">
          <div className="min-h-0 overflow-y-auto border-r border-separator p-1.5">
            {files.map((file) => {
              const selected = file.path === effectivePath;
              return (
                <button
                  key={file.path}
                  type="button"
                  data-turn-diff-file={file.path}
                  onClick={() => setSelectedPath(file.path)}
                  className={cn(
                    "flex w-full items-center gap-2 rounded-control px-2 py-1.5 text-left text-small transition-colors",
                    selected
                      ? "bg-list-selection text-primary"
                      : "text-secondary hover:bg-well hover:text-primary",
                  )}
                >
                  <span className="w-4 shrink-0 text-center font-mono text-mini text-tertiary">
                    {STATUS_LABEL[file.status]}
                  </span>
                  <span className="min-w-0 flex-1 truncate" title={file.path}>
                    <span className="block truncate text-primary">{fileName(file.path)}</span>
                    {parentPath(file.path) ? (
                      <span className="block truncate text-mini text-tertiary">
                        {parentPath(file.path)}
                      </span>
                    ) : null}
                  </span>
                  {file.additions !== undefined && file.deletions !== undefined ? (
                    <span className="shrink-0 font-mono text-mini tabular-nums">
                      <span className="text-status-green">+{file.additions}</span>{" "}
                      <span className="text-status-red">−{file.deletions}</span>
                    </span>
                  ) : null}
                </button>
              );
            })}
          </div>

          <div className="flex min-h-0 min-w-0 flex-col">
            {effectivePath ? (
              <div className="flex h-9 shrink-0 items-center justify-between gap-2 border-b border-separator px-3">
                <span className="min-w-0 truncate font-mono text-small text-primary">
                  {effectivePath}
                </span>
                <Button
                  variant="transparent"
                  size="small"
                  onClick={() => onOpenFile(effectivePath)}
                >
                  <FileCode2 className="size-3.5" />
                  <span>Open</span>
                </Button>
              </div>
            ) : null}
            <div className="min-h-0 flex-1">
              {fileDiffQuery.isPending ? (
                <ReviewSkeleton />
              ) : fileDiffQuery.error ? (
                <EmptyState
                  className="h-full"
                  title="Could not load file diff"
                  description={errorMessage(fileDiffQuery.error, "Aiden could not load this diff.")}
                />
              ) : activeFileDiff ? (
                <DiffViewer
                  key={`${effectiveTurnId ?? ""}:${effectivePath ?? activeFileDiff.path}`}
                  diff={activeFileDiff}
                  workspaceId={workspace.id}
                  filePath={effectivePath ?? activeFileDiff.path}
                />
              ) : null}
            </div>
          </div>
        </div>
      )}
    </div>
  );
}

export function ReviewPanel({
  workspace,
  chatId,
  active,
  mode,
  selectedTurnId,
  onSelectTurnId,
  reviewRequest,
  onModeChange,
  onOpenFile,
}: {
  workspace: Workspace | undefined;
  /** Chat presented for this workspace; enables the remote PR footer link and turn diffs. */
  chatId?: string;
  active: boolean;
  mode: EnvironmentReviewMode;
  selectedTurnId?: string | null;
  onSelectTurnId?: (turnId: string | null) => void;
  reviewRequest?: Pick<
    EnvironmentReviewRequest,
    "id" | "focusPath" | "highlightPaths" | "turnId"
  > | null;
  onModeChange: (mode: EnvironmentReviewMode) => void;
  onOpenFile: (path: string) => void;
}) {
  const availableModes: readonly EnvironmentReviewMode[] =
    chatId || mode === "turn"
      ? (["changes", "compare", "turn"] as const)
      : (["changes", "compare"] as const);

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex h-10 shrink-0 items-center border-b border-separator px-3">
        <div
          className="flex items-center rounded-control bg-well p-0.5"
          role="tablist"
          aria-label="Review source"
        >
          {availableModes.map((nextMode, index, modes) => (
            <button
              key={nextMode}
              id={`environment-review-${nextMode}-tab`}
              type="button"
              role="tab"
              aria-selected={mode === nextMode}
              aria-controls="environment-review-mode-panel"
              tabIndex={mode === nextMode ? 0 : -1}
              onClick={() => onModeChange(nextMode)}
              onKeyDown={(event) => {
                if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
                event.preventDefault();
                const nextIndex =
                  event.key === "Home"
                    ? 0
                    : event.key === "End"
                      ? modes.length - 1
                      : (index + (event.key === "ArrowRight" ? 1 : -1) + modes.length) %
                        modes.length;
                onModeChange(modes[nextIndex]);
                requestAnimationFrame(() =>
                  document
                    .querySelector<HTMLElement>(`#environment-review-${modes[nextIndex]}-tab`)
                    ?.focus(),
                );
              }}
              className={cn(
                "h-7 rounded-menu px-2.5 text-small-strong outline-none transition-colors focus-visible:outline-none",
                mode === nextMode
                  ? "bg-popover text-primary shadow-control focus-visible:bg-popover"
                  : "text-secondary hover:text-primary focus-visible:bg-list-selection",
              )}
            >
              {nextMode === "changes" ? "Changes" : nextMode === "compare" ? "Compare" : "Turn"}
            </button>
          ))}
        </div>
      </div>
      <div
        id="environment-review-mode-panel"
        className="min-h-0 flex-1"
        role="tabpanel"
        aria-labelledby={`environment-review-${mode}-tab`}
      >
        {mode === "changes" ? (
          <WorkingChangesPanel
            workspace={workspace}
            active={active}
            reviewRequest={reviewRequest}
            onOpenFile={onOpenFile}
          />
        ) : mode === "compare" ? (
          <CompareBranchPanel workspace={workspace} active={active} onOpenFile={onOpenFile} />
        ) : (
          <TurnDiffPanel
            workspace={workspace}
            chatId={chatId}
            active={active}
            selectedTurnId={selectedTurnId}
            onSelectTurnId={onSelectTurnId}
            reviewRequest={reviewRequest}
            onOpenFile={onOpenFile}
          />
        )}
      </div>
      {chatId ? <ChatPullRequestReviewFooter chatId={chatId} /> : null}
    </div>
  );
}
