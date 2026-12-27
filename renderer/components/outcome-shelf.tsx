import * as React from "react";
import {
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ChevronUp,
  FileImage,
  FileText,
  GitCompareArrows,
  LayoutDashboard,
  PanelRightOpen,
  Users,
  Video,
} from "lucide-react";
import { Button, Text } from "./ui-core";
import { cn } from "../lib/ui-utils";
import { useOptionalEnvironmentActions } from "./environment-panel";
import {
  hasInlineImageSource,
  inlineImageSource,
  useMessageAttachmentPreview,
  type MessageImageActions,
} from "./message-attachments";
import { useHorizontalScrollFade } from "../lib/use-horizontal-scroll-fade";
import { summarizeActivity } from "../lib/agent-steps";
import type { TurnOutcome } from "../lib/turn-outcomes";
import type { GenerationTimeline } from "../shared/generation-timeline";
import type { Attachment } from "../lib/types";

export interface OutcomeShelfProps {
  outcomes: readonly TurnOutcome[];
  /** Optional summary text shown only when expanded (e.g. "Edited 3 files · 11s"). */
  expandedSummary?: string;
  /** Optional timeline used to lazily compute the expanded summary only when expanded. */
  timeline?: GenerationTimeline | null;
  imageActions?: MessageImageActions;
  onOpenSubagent?: (runId: string, trigger: HTMLButtonElement) => void;
  onInspectWork?: () => void;
  onOpenRecording?: (recordingId: string) => void;
  /** Compact floating surfaces tighten expanded card widths slightly. */
  compact?: boolean;
  /** Optional lifted expanded state so live-to-settled handoff preserves shelf expansion. */
  expanded?: boolean;
  onExpandedChange?: (expanded: boolean) => void;
}

function formatFileSize(size: number): string {
  if (!Number.isFinite(size) || size < 0) return "";
  if (size < 1024) return `${Math.round(size)} B`;
  if (size < 1024 * 1024) return `${Math.round(size / 1024)} KB`;
  return `${(size / 1024 / 1024).toFixed(1)} MB`;
}

function fileBasename(path: string): string {
  return path.split("/").pop() || path;
}

function formatDurationShort(ms: number | undefined): string | undefined {
  if (ms === undefined || !Number.isFinite(ms) || ms < 0) return undefined;
  if (ms < 1000) return `${Math.round(ms)}ms`;
  const seconds = ms / 1000;
  return seconds < 10 ? `${seconds.toFixed(1)}s` : `${Math.round(seconds)}s`;
}

function DiffProportionBar({ additions, deletions }: { additions: number; deletions: number }) {
  const total = additions + deletions;
  if (total <= 0) return null;
  const maxGreen = deletions > 0 ? 4 : 5;
  const greenBlocks = Math.min(
    maxGreen,
    Math.max(additions > 0 ? 1 : 0, Math.round((additions / total) * 5)),
  );
  const redBlocks = Math.min(
    5 - greenBlocks,
    deletions > 0 ? Math.max(1, Math.round((deletions / total) * 5)) : 0,
  );
  const neutralBlocks = Math.max(0, 5 - greenBlocks - redBlocks);
  return (
    <span className="inline-flex items-center gap-0.5" aria-hidden="true">
      {Array.from({ length: greenBlocks }, (_, i) => (
        <span key={`g-${i}`} className="size-1.5 rounded-xs bg-support-green" />
      ))}
      {Array.from({ length: redBlocks }, (_, i) => (
        <span key={`r-${i}`} className="size-1.5 rounded-xs bg-support-red" />
      ))}
      {Array.from({ length: neutralBlocks }, (_, i) => (
        <span key={`n-${i}`} className="size-1.5 rounded-xs bg-control-hover" />
      ))}
    </span>
  );
}

/**
 * Horizontal turn outcome strip docked directly beneath an AI answer bubble.
 *
 * Starts **minimized by default** with bare-minimum micro-pills (and compact
 * image thumbs for visual media) so the conversation stays calm; the user can
 * expand to inspect rich diff/check/scout cards on demand, or click the
 * minimized `N files` pill directly to open the Changes sidebar in one click.
 */
export const OutcomeShelf = React.memo(function OutcomeShelf({
  outcomes,
  expandedSummary: expandedSummaryProp,
  timeline,
  imageActions,
  onOpenSubagent,
  onInspectWork,
  onOpenRecording,
  compact = false,
  expanded: controlledExpanded,
  onExpandedChange,
}: OutcomeShelfProps) {
  const [uncontrolledExpanded, setUncontrolledExpanded] = React.useState(false);
  const expanded = controlledExpanded ?? uncontrolledExpanded;
  const expandedSummary = React.useMemo(
    () =>
      expandedSummaryProp ??
      (expanded && timeline?.steps.length ? summarizeActivity(timeline) : undefined),
    [expanded, expandedSummaryProp, timeline],
  );
  const toggleRef = React.useRef<HTMLButtonElement | null>(null);
  const restoreToggleFocusRef = React.useRef(false);
  const envActions = useOptionalEnvironmentActions();
  const previewController = useMessageAttachmentPreview();

  const isRenderableImage = React.useCallback(
    (item: TurnOutcome): item is Extract<TurnOutcome, { kind: "image" }> =>
      item.kind === "image" &&
      !previewController?.failedImageIds.has(item.attachment.id) &&
      hasInlineImageSource(item.attachment),
    [previewController?.failedImageIds],
  );

  const visibleOutcomes = outcomes;

  const imageAttachments = React.useMemo<Attachment[]>(
    () => visibleOutcomes.filter(isRenderableImage).map((item) => item.attachment),
    [isRenderableImage, visibleOutcomes],
  );

  const mediaOnly = visibleOutcomes.length > 0 && visibleOutcomes.every(isRenderableImage);
  const scrollKey = `${expanded ? "open" : "min"}:${compact ? "c" : "d"}:${visibleOutcomes.map((o) => o.id).join(",")}`;
  const { ref, fade, onScroll, maskStyle, stepBy } = useHorizontalScrollFade(scrollKey);

  React.useLayoutEffect(() => {
    if (!restoreToggleFocusRef.current) return;
    restoreToggleFocusRef.current = false;
    toggleRef.current?.focus({ preventScroll: true });
  }, [expanded]);

  if (visibleOutcomes.length === 0) return null;

  const toggleExpanded = () => {
    restoreToggleFocusRef.current = true;
    const next = !expanded;
    if (onExpandedChange) {
      onExpandedChange(next);
    } else {
      setUncontrolledExpanded(next);
    }
  };

  const openDiff = (files: readonly { path: string }[]) => {
    if (files.length === 0) return;
    if (envActions) {
      const paths = files.map((file) => file.path);
      envActions.openReview("changes", {
        focusPath: paths[0],
        highlightPaths: paths,
      });
      return;
    }
    onInspectWork?.();
  };

  const openArtifact = () => {
    if (envActions) envActions.showTools("artifacts");
    else onInspectWork?.();
  };

  const openImage = (attachment: Attachment, trigger: HTMLButtonElement) => {
    previewController?.openPreview(attachment, trigger, imageAttachments, imageActions);
  };

  if (!expanded) {
    return (
      <div data-outcome-shelf="minimized" className="flex w-full min-w-0 items-center gap-1.5 pt-1">
        <div
          ref={ref}
          onScroll={onScroll}
          style={maskStyle}
          className="scrollbar-hidden -mx-1.5 flex min-w-0 flex-1 flex-nowrap items-center gap-1.5 overflow-x-auto px-1.5 py-1.5"
        >
          {visibleOutcomes.map((item) => {
            if (item.kind === "issue") {
              return (
                <button
                  key={item.id}
                  type="button"
                  data-outcome-pill="issue"
                  onClick={onInspectWork}
                  className="inline-flex min-h-7 shrink-0 items-center gap-1.5 rounded-button bg-status-warning-surface px-2.5 py-1 text-small font-medium text-status-warning outline-none transition-[background-color,opacity] duration-(--motion-fast-duration) ease-standard hover:opacity-85 active:opacity-75 motion-reduce:transition-none"
                >
                  <AlertTriangle aria-hidden="true" className="size-3.5 shrink-0" />
                  <span>{item.label}</span>
                </button>
              );
            }

            if (item.kind === "diff") {
              const label =
                item.files.length === 1
                  ? fileBasename(item.files[0]!.path)
                  : `${item.files.length} files`;
              return (
                <button
                  key={item.id}
                  type="button"
                  data-outcome-pill="diff"
                  onClick={() => openDiff(item.files)}
                  title={
                    item.files.length === 1
                      ? `${item.files[0]!.path} — Open Changes in sidebar`
                      : "Open Changes in sidebar"
                  }
                  className="inline-flex min-h-7 shrink-0 items-center gap-1.5 rounded-button bg-control px-2.5 py-1 text-small font-medium text-primary outline-none transition-[background-color,color] duration-(--motion-fast-duration) ease-standard hover:bg-control-hover active:bg-control-active motion-reduce:transition-none"
                >
                  <GitCompareArrows
                    aria-hidden="true"
                    className="size-3.5 shrink-0 text-accent-text"
                  />
                  <span className="max-w-[11rem] truncate">{label}</span>
                </button>
              );
            }

            if (item.kind === "image") {
              const renderable = isRenderableImage(item);
              const source = renderable ? inlineImageSource(item.attachment) : undefined;
              if (!source) {
                return (
                  <div
                    key={item.id}
                    data-outcome-pill="file"
                    title={item.attachment.name}
                    className="inline-flex min-h-7 shrink-0 items-center gap-1.5 rounded-control bg-control px-2.5 py-1 text-small text-secondary"
                  >
                    <FileImage aria-hidden="true" className="size-3.5 shrink-0 text-tertiary" />
                    <span className="max-w-[10rem] truncate">{item.attachment.name}</span>
                  </div>
                );
              }
              return (
                <button
                  key={item.id}
                  type="button"
                  data-outcome-pill="image"
                  data-attachment-preview-id={item.attachment.id}
                  aria-label={`Open ${item.attachment.name} preview`}
                  title={item.attachment.name}
                  onClick={(event) => openImage(item.attachment, event.currentTarget)}
                  className="h-11 w-16 shrink-0 overflow-hidden rounded-button bg-control outline-none transition-[opacity,transform] duration-(--motion-fast-duration) ease-standard hover:opacity-90 active:scale-[0.98] motion-reduce:transform-none motion-reduce:transition-none"
                >
                  <img
                    src={source}
                    alt={item.attachment.name}
                    loading="lazy"
                    decoding="async"
                    onError={() => previewController?.markDecodeFailed(item.attachment)}
                    className="block size-full object-cover"
                  />
                </button>
              );
            }

            if (item.kind === "file") {
              const Icon = item.attachment.kind === "image" ? FileImage : FileText;
              return (
                <div
                  key={item.id}
                  data-outcome-pill="file"
                  title={item.attachment.name}
                  className="inline-flex min-h-7 shrink-0 items-center gap-1.5 rounded-control bg-control px-2.5 py-1 text-small text-secondary"
                >
                  <Icon aria-hidden="true" className="size-3.5 shrink-0 text-tertiary" />
                  <span className="max-w-[10rem] truncate">{item.attachment.name}</span>
                </div>
              );
            }

            if (item.kind === "recording") {
              return (
                <button
                  key={item.id}
                  type="button"
                  data-outcome-pill="recording"
                  onClick={() =>
                    onOpenRecording ? onOpenRecording(item.recording.id) : onInspectWork?.()
                  }
                  className="inline-flex min-h-7 shrink-0 items-center gap-1.5 rounded-button bg-control px-2.5 py-1 text-small text-secondary outline-none transition-[background-color,color] duration-(--motion-fast-duration) ease-standard hover:bg-control-hover hover:text-primary motion-reduce:transition-none"
                >
                  <Video aria-hidden="true" className="size-3.5 shrink-0" />
                  <span>Recording</span>
                </button>
              );
            }

            if (item.kind === "artifact") {
              return (
                <button
                  key={item.id}
                  type="button"
                  data-outcome-pill="artifact"
                  title={item.title}
                  onClick={openArtifact}
                  className="inline-flex min-h-7 shrink-0 items-center gap-1.5 rounded-button bg-control px-2.5 py-1 text-small text-secondary outline-none transition-[background-color,color] duration-(--motion-fast-duration) ease-standard hover:bg-control-hover hover:text-primary motion-reduce:transition-none"
                >
                  <LayoutDashboard
                    aria-hidden="true"
                    className="size-3.5 shrink-0 text-accent-text"
                  />
                  <span className="max-w-[10rem] truncate">{item.title}</span>
                </button>
              );
            }

            if (item.kind === "subagent") {
              const warning = item.needsAttention > 0;
              const pillLabel = warning ? `${item.needsAttention} needs you` : item.label;
              return (
                <button
                  key={item.id}
                  type="button"
                  data-outcome-pill="subagent"
                  title={pillLabel}
                  onClick={(event) => {
                    const firstId = item.runIds[0];
                    if (firstId && onOpenSubagent) onOpenSubagent(firstId, event.currentTarget);
                    else onInspectWork?.();
                  }}
                  className={cn(
                    "inline-flex min-h-7 shrink-0 items-center gap-1.5 rounded-button px-2.5 py-1 text-small outline-none transition-[background-color,color,opacity] duration-(--motion-fast-duration) ease-standard motion-reduce:transition-none",
                    warning
                      ? "bg-status-warning-surface font-medium text-status-warning hover:opacity-85 active:opacity-75"
                      : "bg-control text-secondary hover:bg-control-hover hover:text-primary",
                  )}
                >
                  <Users aria-hidden="true" className="size-3.5 shrink-0" />
                  <span className="max-w-[9rem] truncate">{pillLabel}</span>
                </button>
              );
            }

            if (item.kind === "check") {
              return (
                <button
                  key={item.id}
                  type="button"
                  data-outcome-pill="check"
                  title={item.title}
                  onClick={onInspectWork}
                  className="inline-flex min-h-7 shrink-0 items-center gap-1.5 rounded-button bg-control px-2.5 py-1 text-small text-secondary outline-none transition-[background-color,color] duration-(--motion-fast-duration) ease-standard hover:bg-control-hover hover:text-primary motion-reduce:transition-none"
                >
                  <Check aria-hidden="true" className="size-3.5 shrink-0 text-support-green" />
                  <span>Checks</span>
                </button>
              );
            }

            return null;
          })}
        </div>

        <Button
          ref={toggleRef}
          variant="transparent"
          size="small"
          aria-expanded={false}
          data-outcome-shelf-toggle=""
          onClick={toggleExpanded}
          className="min-h-7 shrink-0 gap-1 px-2 text-small text-tertiary hover:text-primary"
        >
          <span>Details</span>
          <ChevronDown aria-hidden="true" className="size-3.5" />
        </Button>
      </div>
    );
  }

  const cardHeight = mediaOnly ? "min-h-[120px]" : "min-h-[84px]";
  const diffWidth = compact ? "w-[208px]" : "w-[244px]";
  const metaWidth = compact ? "w-[184px]" : "w-[208px]";

  return (
    <div data-outcome-shelf="expanded" className="group/shelf relative w-full min-w-0 pt-1.5">
      <div className="mb-1 flex items-center justify-between gap-2 px-0.5">
        <Text variant="mini" color="tertiary" truncate>
          {expandedSummary ?? "Outcomes"}
        </Text>
        <Button
          ref={toggleRef}
          variant="transparent"
          size="small"
          aria-expanded={true}
          data-outcome-shelf-toggle=""
          onClick={toggleExpanded}
          className="min-h-6 shrink-0 gap-1 px-2 text-mini text-tertiary hover:text-primary"
        >
          <span>Less</span>
          <ChevronUp aria-hidden="true" className="size-3.5" />
        </Button>
      </div>

      <div className="relative min-w-0">
        {fade.start ? (
          <Button
            variant="filled"
            size="small"
            iconOnly
            aria-label="Scroll outcomes left"
            onClick={() => stepBy(-220)}
            className="pointer-events-none absolute left-0 top-1/2 z-10 size-7 -translate-y-1/2 bg-popover opacity-0 shadow-popover transition-opacity duration-(--motion-fast-duration) ease-standard hover:bg-popover active:bg-popover group-hover/shelf:pointer-events-auto group-hover/shelf:opacity-100 focus-visible:pointer-events-auto focus-visible:opacity-100 motion-reduce:transition-none"
          >
            <ChevronLeft aria-hidden="true" className="size-3.5" />
          </Button>
        ) : null}

        <div
          ref={ref}
          onScroll={onScroll}
          style={maskStyle}
          className="scrollbar-hidden -mx-1.5 flex flex-nowrap items-stretch gap-2 overflow-x-auto px-1.5 py-1.5"
        >
          {visibleOutcomes.map((item) => {
            if (item.kind === "issue") {
              return (
                <button
                  key={item.id}
                  type="button"
                  data-outcome-card="issue"
                  onClick={onInspectWork}
                  className={cn(
                    "no-squircle flex shrink-0 flex-col justify-between gap-1 rounded-card bg-status-warning-surface p-2.5 text-left outline-none transition-opacity duration-(--motion-fast-duration) ease-standard hover:opacity-85 active:opacity-75 motion-reduce:transition-none",
                    metaWidth,
                    cardHeight,
                  )}
                >
                  <div className="flex min-w-0 items-center gap-2">
                    <AlertTriangle
                      aria-hidden="true"
                      className="size-4 shrink-0 text-status-warning"
                    />
                    <span className="truncate text-small-strong font-medium text-status-warning">
                      {item.label}
                    </span>
                  </div>
                  <span className="text-mini text-secondary">Inspect work trace</span>
                </button>
              );
            }

            if (item.kind === "diff") {
              const headline =
                item.files.length === 1
                  ? fileBasename(item.files[0]!.path)
                  : `${item.files.length} files changed`;
              const subtitle =
                item.files.length === 1
                  ? item.files[0]!.path
                  : `${item.files
                      .slice(0, 2)
                      .map((f) => fileBasename(f.path))
                      .join(", ")}${item.files.length > 2 ? ` +${item.files.length - 2}` : ""}`;
              return (
                <button
                  key={item.id}
                  type="button"
                  data-outcome-card="diff"
                  onClick={() => openDiff(item.files)}
                  className={cn(
                    "no-squircle group/card flex shrink-0 flex-col justify-between gap-1 rounded-card bg-well p-2.5 text-left outline-none transition-[background-color] duration-(--motion-fast-duration) ease-standard hover:bg-list-hover active:bg-list-selection motion-reduce:transition-none",
                    diffWidth,
                    cardHeight,
                  )}
                >
                  <div className="flex min-w-0 items-center justify-between gap-2">
                    <div className="flex min-w-0 items-center gap-1.5">
                      <GitCompareArrows
                        aria-hidden="true"
                        className="size-3.5 shrink-0 text-accent-text"
                      />
                      <span
                        className="truncate text-small-strong font-medium text-primary"
                        title={headline}
                      >
                        {headline}
                      </span>
                    </div>
                    <PanelRightOpen
                      aria-hidden="true"
                      className="size-3.5 shrink-0 text-tertiary transition-colors duration-(--motion-fast-duration) ease-standard group-hover/card:text-primary motion-reduce:transition-none"
                    />
                  </div>
                  <span className="truncate font-mono text-mini text-tertiary" title={subtitle}>
                    {subtitle}
                  </span>
                  <div className="flex items-center justify-between gap-2">
                    <span
                      className="inline-flex items-center gap-1.5 font-mono text-mini font-medium tabular-nums"
                      aria-label={`${item.totalAdditions} additions, ${item.totalDeletions} deletions`}
                    >
                      <span className="text-support-green">+{item.totalAdditions}</span>
                      <span className="text-support-red">−{item.totalDeletions}</span>
                      <DiffProportionBar
                        additions={item.totalAdditions}
                        deletions={item.totalDeletions}
                      />
                    </span>
                    <span className="text-mini text-tertiary group-hover/card:text-primary">
                      Review
                    </span>
                  </div>
                </button>
              );
            }

            if (item.kind === "image") {
              const renderable = isRenderableImage(item);
              const source = renderable ? inlineImageSource(item.attachment) : undefined;
              if (!source) {
                const sizeLabel = formatFileSize(item.attachment.size);
                return (
                  <div
                    key={item.id}
                    data-outcome-card="file"
                    className={cn(
                      "flex shrink-0 flex-col justify-between gap-1 rounded-card bg-well p-2.5 text-left",
                      metaWidth,
                      cardHeight,
                    )}
                  >
                    <div className="flex min-w-0 items-center gap-2">
                      <FileImage aria-hidden="true" className="size-4 shrink-0 text-tertiary" />
                      <span
                        className="truncate text-small-strong font-medium text-primary"
                        title={item.attachment.name}
                      >
                        {item.attachment.name}
                      </span>
                    </div>
                    <span className="text-mini text-tertiary">
                      {sizeLabel || "Image attachment"}
                    </span>
                  </div>
                );
              }
              return (
                <button
                  key={item.id}
                  type="button"
                  data-outcome-card="image"
                  data-attachment-preview-id={item.attachment.id}
                  aria-label={`Open ${item.attachment.name} preview`}
                  title={item.attachment.name}
                  onClick={(event) => openImage(item.attachment, event.currentTarget)}
                  className={cn(
                    "no-squircle shrink-0 overflow-hidden rounded-card bg-control outline-none transition-[opacity,transform] duration-(--motion-fast-duration) ease-standard hover:opacity-90 active:scale-[0.99] motion-reduce:transform-none motion-reduce:transition-none",
                    mediaOnly ? "h-[120px] w-[172px]" : "h-[84px] w-[120px]",
                  )}
                >
                  <img
                    src={source}
                    alt={item.attachment.name}
                    loading="lazy"
                    decoding="async"
                    onError={() => previewController?.markDecodeFailed(item.attachment)}
                    className="block size-full object-cover"
                  />
                </button>
              );
            }

            if (item.kind === "file") {
              const Icon = item.attachment.kind === "image" ? FileImage : FileText;
              const sizeLabel = formatFileSize(item.attachment.size);
              return (
                <div
                  key={item.id}
                  data-outcome-card="file"
                  className={cn(
                    "flex shrink-0 flex-col justify-between gap-1 rounded-card bg-well p-2.5 text-left",
                    metaWidth,
                    cardHeight,
                  )}
                >
                  <div className="flex min-w-0 items-center gap-2">
                    <Icon aria-hidden="true" className="size-4 shrink-0 text-tertiary" />
                    <span
                      className="truncate text-small-strong font-medium text-primary"
                      title={item.attachment.name}
                    >
                      {item.attachment.name}
                    </span>
                  </div>
                  <span className="text-mini text-tertiary">{sizeLabel || "Attachment"}</span>
                </div>
              );
            }

            if (item.kind === "recording") {
              const duration = formatDurationShort(item.recording.durationMs);
              const actionLabel = onOpenRecording ? "Open clip" : "Inspect";
              return (
                <button
                  key={item.id}
                  type="button"
                  data-outcome-card="recording"
                  onClick={() =>
                    onOpenRecording ? onOpenRecording(item.recording.id) : onInspectWork?.()
                  }
                  className={cn(
                    "no-squircle flex shrink-0 flex-col justify-between gap-1 rounded-card bg-well p-2.5 text-left outline-none transition-[background-color] duration-(--motion-fast-duration) ease-standard hover:bg-list-hover active:bg-list-selection motion-reduce:transition-none",
                    metaWidth,
                    cardHeight,
                  )}
                >
                  <div className="flex min-w-0 items-center gap-2">
                    <span className="grid size-6 shrink-0 place-items-center rounded-menu bg-status-accent-surface text-status-accent">
                      <Video aria-hidden="true" className="size-3.5" />
                    </span>
                    <span className="truncate text-small-strong font-medium text-primary">
                      Browser recording
                    </span>
                  </div>
                  <span className="font-mono text-mini tabular-nums text-tertiary">
                    {duration ? `${duration} · ${actionLabel}` : actionLabel}
                  </span>
                </button>
              );
            }

            if (item.kind === "artifact") {
              return (
                <button
                  key={item.id}
                  type="button"
                  data-outcome-card="artifact"
                  onClick={openArtifact}
                  className={cn(
                    "no-squircle flex shrink-0 flex-col justify-between gap-1 rounded-card bg-well p-2.5 text-left outline-none transition-[background-color] duration-(--motion-fast-duration) ease-standard hover:bg-list-hover active:bg-list-selection motion-reduce:transition-none",
                    metaWidth,
                    cardHeight,
                  )}
                >
                  <div className="flex min-w-0 items-center gap-2">
                    <span className="grid size-6 shrink-0 place-items-center rounded-menu bg-status-accent-surface text-status-accent">
                      <LayoutDashboard aria-hidden="true" className="size-3.5" />
                    </span>
                    <span
                      className="truncate text-small-strong font-medium text-primary"
                      title={item.title}
                    >
                      {item.title}
                    </span>
                  </div>
                  <span className="text-mini text-tertiary">Workspace artifact</span>
                </button>
              );
            }

            if (item.kind === "subagent") {
              const warning = item.needsAttention > 0;
              return (
                <button
                  key={item.id}
                  type="button"
                  data-outcome-card="subagent"
                  onClick={(event) => {
                    const firstId = item.runIds[0];
                    if (firstId && onOpenSubagent) onOpenSubagent(firstId, event.currentTarget);
                    else onInspectWork?.();
                  }}
                  className={cn(
                    "no-squircle flex shrink-0 flex-col justify-between gap-1 rounded-card bg-well p-2.5 text-left outline-none transition-[background-color] duration-(--motion-fast-duration) ease-standard hover:bg-list-hover active:bg-list-selection motion-reduce:transition-none",
                    metaWidth,
                    cardHeight,
                  )}
                >
                  <div className="flex min-w-0 items-center gap-2">
                    <span
                      className={cn(
                        "grid size-6 shrink-0 place-items-center rounded-menu",
                        warning
                          ? "bg-status-warning-surface text-status-warning"
                          : "bg-status-accent-surface text-status-accent",
                      )}
                    >
                      <Users aria-hidden="true" className="size-3.5" />
                    </span>
                    <span
                      className="truncate text-small-strong font-medium text-primary"
                      title={item.label}
                    >
                      {item.label}
                    </span>
                  </div>
                  <span
                    className={cn("text-mini", warning ? "text-status-warning" : "text-tertiary")}
                  >
                    {warning ? `${item.needsAttention} waiting on you` : "Open in sidebar"}
                  </span>
                </button>
              );
            }

            if (item.kind === "check") {
              const duration = formatDurationShort(item.durationMs);
              return (
                <button
                  key={item.id}
                  type="button"
                  data-outcome-card="check"
                  onClick={onInspectWork}
                  className={cn(
                    "no-squircle flex shrink-0 flex-col justify-between gap-1 rounded-card bg-well p-2.5 text-left outline-none transition-[background-color] duration-(--motion-fast-duration) ease-standard hover:bg-list-hover active:bg-list-selection motion-reduce:transition-none",
                    metaWidth,
                    cardHeight,
                  )}
                >
                  <div className="flex min-w-0 items-center gap-2">
                    <span className="grid size-6 shrink-0 place-items-center rounded-menu bg-status-green-surface text-status-green">
                      <Check aria-hidden="true" className="size-3.5" />
                    </span>
                    <span
                      className="truncate text-small-strong font-medium text-primary"
                      title={item.title}
                    >
                      {item.title}
                    </span>
                  </div>
                  <span className="font-mono text-mini tabular-nums text-tertiary">
                    {duration ? `Passed · ${duration}` : "Passed"}
                  </span>
                </button>
              );
            }

            return null;
          })}
        </div>

        {fade.end ? (
          <Button
            variant="filled"
            size="small"
            iconOnly
            aria-label="Scroll outcomes right"
            onClick={() => stepBy(220)}
            className="pointer-events-none absolute right-0 top-1/2 z-10 size-7 -translate-y-1/2 bg-popover opacity-0 shadow-popover transition-opacity duration-(--motion-fast-duration) ease-standard hover:bg-popover active:bg-popover group-hover/shelf:pointer-events-auto group-hover/shelf:opacity-100 focus-visible:pointer-events-auto focus-visible:opacity-100 motion-reduce:transition-none"
          >
            <ChevronRight aria-hidden="true" className="size-3.5" />
          </Button>
        ) : null}
      </div>
    </div>
  );
});
