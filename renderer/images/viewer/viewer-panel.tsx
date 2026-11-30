import { Check, Copy, Download, FolderOpen, MessageSquarePlus } from "lucide-react";
import * as React from "react";
import { Button, Text, toast } from "../../components/ui";
import type { GalleryItem } from "../../shared/images/ipc-types";
import type { ImageModelOption } from "../../shared/images/port";
import { galleryEntryKeys } from "../gallery-core";
import { detailRows, filmstripWindow, positionLabel, promptLikelyClamped } from "./viewer-core";

/** An extra action the host offers on the viewed image, such as Use as Input. */
export interface ViewerAction {
  id: string;
  label: string;
  icon?: React.ReactNode;
  /** Whether the action is unavailable for this image, such as Open Workflow once its workflow is gone. */
  disabled?(item: GalleryItem): boolean;
  onSelect(item: GalleryItem): void;
}

const FILMSTRIP_SIZE = 11;

const timeFormat = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });
export const formatViewerTime = (timestamp: number) => timeFormat.format(timestamp);

/** The prompt, four lines at rest; a longer one opens in place behind "Show full prompt". */
function ViewerPrompt({ prompt }: { prompt: string }) {
  const id = React.useId();
  const text = React.useRef<HTMLParagraphElement>(null);
  const [expanded, setExpanded] = React.useState(false);
  const [clamped, setClamped] = React.useState(() => promptLikelyClamped(prompt));
  React.useEffect(() => {
    const element = text.current;
    if (!element || expanded) return;
    setClamped(element.scrollHeight > element.clientHeight + 1);
  }, [prompt, expanded]);

  const copyPrompt = async () => {
    try {
      await navigator.clipboard.writeText(prompt);
      toast("Prompt copied");
    } catch {
      toast.error("Aiden couldn't copy the prompt.");
    }
  };

  return (
    <section aria-label="Prompt" className="flex flex-col items-start gap-1">
      <div className="flex w-full items-center justify-between gap-2">
        <Text variant="small" color="secondary">Prompt</Text>
        <Button size="small" variant="transparent" onClick={() => void copyPrompt()}>
          <Copy aria-hidden="true" />
          Copy Prompt
        </Button>
      </div>
      <p ref={text} id={id} className="image-viewer-prompt" data-expanded={expanded ? "true" : undefined}>
        {prompt}
      </p>
      {clamped || expanded ? (
        <Button size="small" variant="transparent" className="-ml-3" aria-expanded={expanded} aria-controls={id} onClick={() => setExpanded((open) => !open)}>
          {expanded ? "Show less" : "Show full prompt"}
        </Button>
      ) : null}
    </section>
  );
}

/** The side panel: where the image sits in the set, its prompt, what to do with it and what made it. */
export function ViewerPanel({
  item,
  entryKey,
  index,
  count,
  models = [],
  saveFolderLabel,
  revealLabel,
  actions = [],
  onSave,
  onCopy,
  onReveal,
  onSendToChat,
  formatTime = formatViewerTime,
}: {
  item: GalleryItem;
  entryKey?: string;
  index: number;
  count: number;
  models?: readonly ImageModelOption[];
  saveFolderLabel?: string;
  revealLabel: string;
  actions?: readonly ViewerAction[];
  onSave(): void;
  onCopy(): void;
  onReveal(): void;
  onSendToChat?: () => void;
  formatTime?: (timestamp: number) => string;
}) {
  const rows = detailRows(item, models, formatTime);
  return (
    <aside aria-label="Image details" className="image-viewer-panel flex flex-col gap-4">
      <Text variant="small-strong" color="secondary">{positionLabel(index, count)}</Text>
      {item.prompt ? <ViewerPrompt key={entryKey ?? `${item.assetId}:${index}`} prompt={item.prompt} /> : null}
      <div className="flex flex-wrap gap-2">
        {actions.map((action) => (
          <Button key={action.id} size="small" variant="filled" disabled={action.disabled?.(item) ?? false} onClick={() => action.onSelect(item)}>
            {action.icon}
            {action.label}
          </Button>
        ))}
        {onSendToChat ? (
          <Button size="small" variant="muted" onClick={onSendToChat}>
            <MessageSquarePlus aria-hidden="true" />
            Send to Chat
          </Button>
        ) : null}
        <Button size="small" variant="muted" onClick={onSave}>
          <Download aria-hidden="true" />
          Save…
        </Button>
        <Button size="small" variant="muted" onClick={onCopy}>
          <Copy aria-hidden="true" />
          Copy Image
        </Button>
        <Button size="small" variant="muted" onClick={onReveal}>
          <FolderOpen aria-hidden="true" />
          {revealLabel}
        </Button>
      </div>
      <Text variant="small" color="secondary" className="flex items-start gap-1.5">
        {item.saved ? <Check aria-hidden="true" className="mt-0.5 size-3.5 shrink-0" /> : null}
        {item.saved
          ? saveFolderLabel ? `Saved to ${saveFolderLabel}` : "Saved"
          : "Not saved to your images folder yet"}
      </Text>
      <section aria-label="Details" className="flex flex-col gap-1">
        <Text variant="small" color="secondary">Details</Text>
        <dl className="image-viewer-details">
          {rows.map((row) => (
            <React.Fragment key={row.label}>
              <dt>{row.label}</dt>
              <dd>{row.value}</dd>
            </React.Fragment>
          ))}
        </dl>
      </section>
    </aside>
  );
}

/**
 * The strip of thumbnails under the stage, centred on the active image. One tab stop: the
 * active thumbnail; ← and → (handled by the viewer) move it, and focus follows.
 */
export function ViewerFilmstrip({
  items,
  index,
  onSelect,
  compareIndex = null,
  onSelectCompare,
}: {
  items: readonly GalleryItem[];
  index: number;
  onSelect(index: number): void;
  /** When comparing, highlights the second image and lets clicks pick the compare target. */
  compareIndex?: number | null;
  onSelectCompare?: (index: number) => void;
}) {
  const list = React.useRef<HTMLUListElement>(null);
  const keys = React.useMemo(() => galleryEntryKeys(items), [items]);
  const { start, end } = filmstripWindow(index, items.length, FILMSTRIP_SIZE);
  // Whether a thumbnail has focus, read before this render commits: a jump (Home, End) can
  // slide the window past the focused thumbnail and remove it, which drops focus to the body.
  const focusInStrip = React.useRef(false);
  focusInStrip.current = typeof document !== "undefined" && Boolean(list.current?.contains(document.activeElement));
  React.useEffect(() => {
    const active = list.current?.querySelector<HTMLButtonElement>('[aria-current="true"]');
    if (!active) return;
    // A strip wider than the window scrolls; keep the active thumbnail in view.
    active.scrollIntoView?.({ block: "nearest", inline: "nearest" });
    if (focusInStrip.current) active.focus();
  }, [index]);
  if (items.length < 2) return null;
  const comparing = compareIndex !== null && Boolean(onSelectCompare);
  return (
    <ul ref={list} aria-label="Images" className="image-viewer-filmstrip">
      {items.slice(start, end).map((item, offset) => {
        const position = start + offset;
        const active = position === index;
        const isCompareTarget = comparing && position === compareIndex;
        return (
          <li key={keys[position] ?? `${item.assetId}:${position}`}>
            <button
              type="button"
              aria-label={`Image ${positionLabel(position, items.length)}`}
              aria-current={active ? "true" : undefined}
              data-compare-target={isCompareTarget ? "true" : undefined}
              tabIndex={active ? 0 : -1}
              onClick={() => {
                if (comparing && !active) onSelectCompare!(position);
                else onSelect(position);
              }}
            >
              {item.thumbUrl ? (
                <img src={item.thumbUrl} alt="" draggable={false} />
              ) : (
                <div className="image-gallery-placeholder" aria-hidden="true" />
              )}
              {comparing && isCompareTarget ? <span className="image-viewer-filmstrip-tag" aria-hidden="true">A</span> : null}
              {comparing && active ? <span className="image-viewer-filmstrip-tag" aria-hidden="true">B</span> : null}
            </button>
          </li>
        );
      })}
    </ul>
  );
}
