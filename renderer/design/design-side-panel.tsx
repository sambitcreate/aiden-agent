// The side panel at the canvas's right edge: Properties of the selected item,
// the page's Layers, the Code of a selected page or artifact (read only, with
// Copy), and its Tweaks (the Dark switch and the page's own controls). It
// opens with the panel button at the top right or the I key.

import { observeResize } from "../lib/observe-resize";
import {
  AppWindow,
  ArrowRight,
  Circle,
  Component,
  Eye,
  EyeOff,
  File,
  Frame,
  GitPullRequest,
  GripVertical,
  Group,
  Image as ImageIcon,
  Lock,
  LockOpen,
  Minus,
  Palette,
  PanelRight,
  PenLine,
  RectangleHorizontal,
  Sparkles,
  StickyNote,
  Trash2,
  Type,
  type LucideIcon,
} from "lucide-react";
import * as React from "react";
import { CopyButton } from "../components/copy-button";
import {
  Button,
  Input,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "../components/ui";
import { Segmented } from "../components/ui-primitives";
import {
  highlightCode,
  highlightLanguagesVersion,
  loadHighlightLanguage,
  subscribeHighlightLanguages,
} from "../lib/syntax-highlight";
import { cn } from "../lib/ui-utils";
import { useTrailingWindowControlsClearance } from "../lib/window-chrome";
import { useAppCapabilities } from "../lib/app-capabilities";
import {
  canDesignGuide,
  DESIGN_CANVAS_LIMITS,
  DESIGN_COLORS,
  DESIGN_WIDTHS,
  designMinBox,
  isDesignContainer,
  isDesignLine,
  isDesignPrintable,
  withoutStylesFrames,
  type DesignCanvas,
  type DesignColor,
  type DesignFrame,
  type DesignGuide,
  type DesignWidth,
} from "../shared/design-canvas/schema";
import {
  DesignTweakDark,
  DesignTweaksEditor,
  useDesignTweakControls,
  type DesignTweakOps,
} from "./design-tweaks-panel";
import { useFrameFeedback } from "./app-frame-feedback";
import { useFrameSource, type DesignReadSource } from "./frame-source";
import { designLayers, type DesignLayer, type DesignLayerPlace } from "./layers-core";
import { designColorVar, designFillVar, DESIGN_COLOR_NAMES } from "./nodes/draw-style";
import { DESIGN_DEFAULT_WIDTH, type DesignFramePatch } from "./nodes/design-node-context";
import { ReadyForDevBadge } from "./nodes/ready-for-dev-badge";
import {
  canMarkReadyForDev,
  latestSaveEpochMs,
  readyForDevStaleSummary,
  readyForDevStatus,
} from "../shared/design-canvas/ready-for-dev";
import { isEscapeKey } from "../lib/dismiss-key";
import { hasOpenLayer, isOverlayLayer } from "../lib/layer-stack";
import { isEditableTarget } from "../canvas/canvas-keys";
import { isMacPlatform } from "../lib/ghostty-terminal/host-platform";
import { designItemName, designKindName } from "./item-names";
import { canKeepMeasures, measureDistances, measureLabel } from "../shared/design-canvas/measures";
import {
  arrangeByDraft,
  ReorderAnnouncer,
  scrollParentOf,
  usePointerReorder,
  useReorderDraft,
} from "../lib/reorder-draft";

export type DesignPanelTab = "properties" | "layers" | "code" | "tweaks" | "consistency";

/** The height of the top bar Aiden's own window buttons sit in (h-13). */
const WINDOW_CONTROLS_HEIGHT = 52;

const TABS = [
  { value: "properties", label: "Properties" },
  { value: "layers", label: "Layers" },
  { value: "code", label: "Code" },
  { value: "tweaks", label: "Tweaks" },
] as const satisfies readonly { value: DesignPanelTab; label: string }[];

/** 5a (S262): the fifth option, with live design on only; short enough for five in w-88. */
const LIVE_TABS = [...TABS, { value: "consistency", label: "Checks" }] as const satisfies readonly {
  value: DesignPanelTab;
  label: string;
}[];

/**
 * Every tab, in order; a tab remembered from last time is kept only if it is
 * one of these. Checks is kept too, and shown as Properties while the panel
 * has no Checks tab (flag off, S262).
 */
export const DESIGN_PANEL_TABS: readonly DesignPanelTab[] = LIVE_TABS.map((entry) => entry.value);

/** Each kind of item's icon. */
function kindIcon(frame: DesignFrame): LucideIcon {
  switch (frame.kind) {
    case "file":
      return File;
    case "artifact":
      return Sparkles;
    case "image":
      return ImageIcon;
    case "note":
      return StickyNote;
    case "group":
      return Group;
    case "text":
      return Type;
    case "shape":
      return frame.shape === "oval" ? Circle : RectangleHorizontal;
    case "connector":
      return frame.arrow ? ArrowRight : Minus;
    case "stroke":
      return PenLine;
    case "frame":
      return Frame;
    case "app":
      return AppWindow;
    case "styles":
      return Palette;
    case "component":
      return Component;
  }
}

export { designItemName, designKindName } from "./item-names";
export type { DesignFrameSourceResult } from "./frame-source";

export type DesignSidePanelProps = {
  /** Reads a page's file or an artifact's HTML; the canvas saves first, since main reads the stored frame. */
  readSource: DesignReadSource;
  doc: DesignCanvas;
  /** The page on screen, from the chat's view. */
  pageId: string;
  selection: ReadonlySet<string>;
  tab: DesignPanelTab;
  onTab(tab: DesignPanelTab): void;
  /** Closes the panel from a key pressed inside it, and puts focus back on the canvas (S279). */
  onClose(): void;
  /** How many times a workspace file changed since the canvas opened, so the Code tab reloads. */
  versionOf(path: string | undefined): number;
  onSelect(ids: string[]): void;
  update(id: string, patch: DesignFramePatch, options: { record: boolean }): void;
  moveTo(id: string, x: number, y: number): void;
  resizeTo(id: string, w: number, h: number): void;
  reorder(id: string, targetId: string, place: DesignLayerPlace): void;
  step(id: string, direction: "forward" | "backward"): void;
  /** What the Tweaks tab asks of the canvas. */
  tweaks: DesignTweakOps;
  /** The Properties tab's Arrange section (4c, when live apps are enabled). */
  arrange?: DesignArrangeActions;
  /** H7 + H8: Ready for Dev toggle/re-confirm and one-click Implement & Open PR handoff. */
  handoff?: DesignHandoffActions;
  /** 5a (S225, S262): the Checks tab's content; left out when AIDEN_DESIGN_LIVE=0, so there is no Checks tab. */
  checks?: React.ReactNode;
};

/** Ready for Dev & PR handoff controls offered in the Properties tab (H7 + H8). */
export type DesignHandoffActions = {
  onToggleReady(frameId: string): void;
  onReconfirmReady(frameId: string): void;
  onHandoffPr(frameId: string): void;
  lastSavedAtMs?(frame: DesignFrame): number | null;
  unresolvedComments?(frameId: string): number;
};

/** The canvas's board tools the Properties tab offers (S197). */
export type DesignArrangeActions = {
  onTidy(): void;
  onCopyImage?(): void;
  /** Removes one of the selected frame's kept measurements (S197). */
  onRemoveMeasure?(frameId: string, id: string): void;
};

export function DesignSidePanel(given: DesignSidePanelProps) {
  // 5b (S235): with design live off, a stored Styles frame is neither listed nor selectable here.
  const { designLive } = useAppCapabilities();
  const shownDoc = React.useMemo(
    () => (designLive ? given.doc : withoutStylesFrames(given.doc)),
    [designLive, given.doc],
  );
  const props = shownDoc === given.doc ? given : { ...given, doc: shownDoc };
  const { doc, pageId, selection, onTab, onClose, checks } = props;
  // A stored Checks tab opens Properties while there is no Checks tab (S262).
  const tab = props.tab === "consistency" && checks === undefined ? "properties" : props.tab;
  const selected = doc.frames.filter((frame) => selection.has(frame.id) && frame.pageId === pageId);
  // On Linux without a desktop title bar, Aiden's window buttons sit at the top
  // right; the panel starts below them instead of under them.
  const asideRef = React.useRef<HTMLElement>(null);
  const underControls = useTrailingWindowControlsClearance(asideRef) > 0;
  return (
    <aside
      ref={asideRef}
      aria-label="Side panel"
      className="flex h-full w-88 shrink-0 flex-col border-l border-separator bg-background"
      style={underControls ? { paddingTop: WINDOW_CONTROLS_HEIGHT } : undefined}
      data-typing-surface="canvas"
      onKeyDown={(event) => {
        // I closes the panel from inside it too (S279), as it does on the canvas: never
        // while typing, with a modifier (⌥⌘I is the developer tools) or under a menu.
        if (
          event.defaultPrevented ||
          event.code !== "KeyI" ||
          event.repeat ||
          event.nativeEvent.isComposing
        )
          return;
        if (event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return;
        if (
          isEditableTarget(event.target) ||
          typesAhead(event.target) ||
          hasOpenLayer(isOverlayLayer)
        )
          return;
        event.preventDefault();
        onClose();
      }}
    >
      {/* The canvas's Hide side panel button and I close it (S277, S279): the row is the switcher's. */}
      <div className="flex shrink-0 items-center p-2">
        <PanelSwitcher tab={tab} onTab={onTab} options={checks === undefined ? TABS : LIVE_TABS} />
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto px-3 pb-4">
        {tab === "properties" ? (
          <PropertiesTab {...props} selected={selected} />
        ) : tab === "layers" ? (
          <LayersTab {...props} />
        ) : tab === "code" ? (
          <CodeTab {...props} selected={selected} />
        ) : tab === "consistency" ? (
          checks
        ) : (
          <TweaksTab {...props} selected={selected} />
        )}
      </div>
    </aside>
  );
}

const SWITCHER_FADE_PX = 16;

/** Controls whose letters pick a choice (a closed Select's typeahead, a list or menu): i is theirs (S279). */
const TYPEAHEAD =
  '[role="combobox"], [role="listbox"], [role="menu"], [role="menubar"], [role="tree"], [role="treegrid"], [role="grid"], [aria-haspopup]:not([aria-haspopup="false"])';
function typesAhead(target: EventTarget | null): boolean {
  return (
    typeof Element !== "undefined" &&
    target instanceof Element &&
    target.closest(TYPEAHEAD) !== null
  );
}

/**
 * The panel switcher. Every label stays whole (5a: a fifth tab, Checks, cut
 * them all short at the panel's width, so the row is the switcher's alone):
 * the segments share the row's width, and when they outgrow it (a larger UI
 * font size) the strip scrolls, its
 * scrolled-past edges fade, and the chosen tab is kept clear of the fade.
 */
function PanelSwitcher({
  tab,
  onTab,
  options,
}: {
  tab: DesignPanelTab;
  onTab(tab: DesignPanelTab): void;
  options: readonly { value: DesignPanelTab; label: string }[];
}) {
  const strip = React.useRef<HTMLDivElement>(null);
  const [fade, setFade] = React.useState({ start: false, end: false });
  const measure = React.useCallback(() => {
    const list = strip.current;
    if (!list) return;
    const start = list.scrollLeft > 1;
    const end = list.scrollLeft + list.clientWidth < list.scrollWidth - 1;
    setFade((current) =>
      current.start === start && current.end === end ? current : { start, end },
    );
  }, []);
  React.useLayoutEffect(() => {
    const list = strip.current;
    const chosen = list?.querySelector<HTMLElement>('[role="radio"][data-state="checked"]');
    if (list && chosen) {
      const box = list.getBoundingClientRect();
      const item = chosen.getBoundingClientRect();
      if (item.left < box.left + SWITCHER_FADE_PX)
        list.scrollLeft -= box.left + SWITCHER_FADE_PX - item.left;
      else if (item.right > box.right - SWITCHER_FADE_PX)
        list.scrollLeft += item.right - (box.right - SWITCHER_FADE_PX);
    }
    measure();
  }, [tab, options.length, measure]);
  React.useEffect(() => {
    const list = strip.current;
    if (!list) return;
    const unsubscribes = [observeResize(list, measure)];
    // The tabs grow inside a strip of fixed width when the UI font size changes.
    if (list.firstElementChild) {
      unsubscribes.push(observeResize(list.firstElementChild, measure));
    }
    return () => {
      for (const unsubscribe of unsubscribes) unsubscribe();
    };
  }, [measure]);
  const mask =
    fade.start || fade.end
      ? `linear-gradient(to right, ${fade.start ? "transparent" : "black"} 0, black ${SWITCHER_FADE_PX}px, black calc(100% - ${SWITCHER_FADE_PX}px), ${fade.end ? "transparent" : "black"} 100%)`
      : undefined;
  return (
    <div
      ref={strip}
      onScroll={measure}
      data-fade-start={fade.start || undefined}
      data-fade-end={fade.end || undefined}
      className="scrollbar-hidden -m-1 flex min-w-0 flex-1 overflow-x-auto p-1"
      style={mask ? { maskImage: mask, WebkitMaskImage: mask } : undefined}
    >
      <Segmented
        whole
        value={tab}
        onValueChange={onTab}
        options={options}
        aria-label="Side panel"
        className="min-w-full [&>*]:flex-auto"
      />
    </div>
  );
}

function PanelNote({ children }: { children: React.ReactNode }) {
  return <p className="px-1 py-6 text-center text-small text-secondary">{children}</p>;
}

function PanelSection({ title, children }: { title: string; children: React.ReactNode }) {
  const id = React.useId();
  return (
    <section
      aria-labelledby={id}
      className="flex flex-col gap-2 border-t border-separator py-3 first:border-t-0"
    >
      <h3 id={id} className="text-small-strong text-secondary">
        {title}
      </h3>
      {children}
    </section>
  );
}

/** The canvas's top-right button that shows or hides the panel. */
export function DesignPanelButton({ open, onToggle }: { open: boolean; onToggle(): void }) {
  return (
    <Button
      iconOnly
      variant="bar"
      size="small"
      aria-label={open ? "Hide side panel" : "Show side panel"}
      aria-pressed={open}
      aria-keyshortcuts="I"
      title="Side panel (I)"
      onClick={onToggle}
    >
      <PanelRight aria-hidden />
    </Button>
  );
}

// ---- Properties -----------------------------------------------------------

function PropertiesTab(props: DesignSidePanelProps & { selected: DesignFrame[] }) {
  const { arrange } = props;
  return (
    <>
      <FrameProperties {...props} />
      {arrange ? <ArrangeSection actions={arrange} selected={props.selected} /> : null}
    </>
  );
}

/** Tidy up and Copy as image, for the selection or, with none, the page or the view. */
function ArrangeSection({
  actions,
  selected,
}: {
  actions: DesignArrangeActions;
  selected: DesignFrame[];
}) {
  const [only] = selected;
  const measures =
    selected.length === 1 && only && canKeepMeasures(only.kind) ? (only.measures ?? []) : [];
  const tidyRef = React.useRef<HTMLButtonElement | null>(null);
  const listRef = React.useRef<HTMLUListElement | null>(null);
  const mac = isMacPlatform();
  /** Removes one, and gives focus to the next Remove, the one before, or Tidy up, so it never falls to the page. */
  const remove = (frameId: string, id: string, button: HTMLElement) => {
    const buttons = [
      ...(listRef.current?.querySelectorAll<HTMLElement>("[data-remove-measure]") ?? []),
    ];
    const index = buttons.indexOf(button);
    const next =
      (index >= 0 ? (buttons[index + 1] ?? buttons[index - 1]) : undefined) ?? tidyRef.current;
    actions.onRemoveMeasure?.(frameId, id);
    if (button.contains(document.activeElement)) next?.focus();
  };
  return (
    <PanelSection title="Arrange">
      <div className="flex flex-wrap gap-2">
        <Button
          ref={tidyRef}
          variant="muted"
          size="small"
          title={`Tidy up (${mac ? "⇧T" : "Shift+T"})`}
          aria-keyshortcuts="Shift+T"
          onClick={actions.onTidy}
        >
          Tidy up
        </Button>
        {actions.onCopyImage ? (
          <Button
            variant="muted"
            size="small"
            title={`Copy as image (${mac ? "⇧⌘C" : "Ctrl+Shift+C"})`}
            aria-keyshortcuts={mac ? "Meta+Shift+C" : "Control+Shift+C"}
            onClick={actions.onCopyImage}
          >
            Copy as image
          </Button>
        ) : null}
      </div>
      {measures.length > 0 && only && actions.onRemoveMeasure ? (
        <ul ref={listRef} aria-label="Kept measurements" className="mt-3 flex flex-col gap-1">
          {measures.map((measure) => (
            <li key={measure.id} className="flex min-h-8 items-center gap-2">
              <span className="min-w-0 flex-1 truncate text-small text-primary">
                {measureDistances(measure)}
                {measure.state === "stale" ? (
                  <span className="text-tertiary"> · not found</span>
                ) : null}
              </span>
              <Button
                variant="transparent"
                size="small"
                iconOnly
                aria-label={`Remove ${measureLabel(measure).replace(/^Measurement: /u, "measurement: ")}`}
                title="Remove"
                data-remove-measure=""
                onClick={(event) => remove(only.id, measure.id, event.currentTarget)}
              >
                <Trash2 aria-hidden />
              </Button>
            </li>
          ))}
        </ul>
      ) : null}
    </PanelSection>
  );
}

function HandoffSection({
  frame,
  doc,
  handoff,
  locked,
}: {
  frame: DesignFrame;
  doc: DesignCanvas;
  handoff: DesignHandoffActions;
  locked: boolean;
}) {
  const feedback = useFrameFeedback(frame.id);
  const lastSavedAtMs =
    frame.kind === "file"
      ? (handoff.lastSavedAtMs?.(frame) ?? null)
      : latestSaveEpochMs(feedback.lastChangedEpochMs, handoff.lastSavedAtMs?.(frame));
  const openComments =
    handoff.unresolvedComments?.(frame.id) ??
    (doc.comments ?? []).filter(
      (comment) => comment.frameId === frame.id && comment.state !== "resolved",
    ).length;
  const status = readyForDevStatus(frame, { lastSavedAtMs, openComments });
  const staleSummary =
    status.state === "stale" ? readyForDevStaleSummary(status.reasons, openComments) : "";

  return (
    <PanelSection title="Handoff">
      <div className="flex flex-wrap items-center gap-2">
        {status.state === "none" ? (
          <span className="text-small text-secondary">Draft</span>
        ) : (
          <>
            <ReadyForDevBadge
              frame={frame}
              lastSavedAtMs={lastSavedAtMs}
              openComments={openComments}
              verbose
            />
            <span className="text-small text-secondary">
              {status.markedBy === "aiden" ? "Marked by Aiden" : "Marked by you"}
            </span>
          </>
        )}
      </div>
      {status.state === "stale" && staleSummary ? (
        <p className="text-small text-secondary">{`Changed since approval: ${staleSummary}.`}</p>
      ) : null}
      <div className="flex flex-wrap gap-2">
        {status.state === "none" ? (
          <Button
            type="button"
            size="small"
            variant="muted"
            disabled={locked}
            onClick={() => handoff.onToggleReady(frame.id)}
          >
            Mark ready for dev
          </Button>
        ) : status.state === "stale" ? (
          <>
            <Button
              type="button"
              size="small"
              variant="muted"
              disabled={locked}
              onClick={() => handoff.onReconfirmReady(frame.id)}
            >
              Re-confirm ready
            </Button>
            <Button
              type="button"
              size="small"
              variant="transparent"
              disabled={locked}
              onClick={() => handoff.onToggleReady(frame.id)}
            >
              Clear
            </Button>
          </>
        ) : (
          <Button
            type="button"
            size="small"
            variant="muted"
            disabled={locked}
            onClick={() => handoff.onToggleReady(frame.id)}
          >
            Clear ready
          </Button>
        )}
        <Button
          type="button"
          size="small"
          variant="filled"
          onClick={() => handoff.onHandoffPr(frame.id)}
        >
          <GitPullRequest aria-hidden className="size-3.5" />
          Implement &amp; open PR
        </Button>
      </div>
    </PanelSection>
  );
}

function FrameProperties({
  doc,
  pageId,
  selected,
  update,
  moveTo,
  resizeTo,
  handoff,
}: DesignSidePanelProps & { selected: DesignFrame[] }) {
  if (selected.length === 0) {
    const page = doc.pages.find((entry) => entry.id === pageId);
    const count = doc.frames.filter((frame) => frame.pageId === pageId).length;
    return (
      <PanelNote>
        {page?.name ?? "This page"} has {count === 1 ? "1 item" : `${count} items`}. Select one to
        see its properties.
      </PanelNote>
    );
  }
  if (selected.length > 1)
    return <PanelNote>{selected.length} items selected. Select one to change it.</PanelNote>;
  const frame = selected[0]!;
  const locked = frame.locked === true;
  const set = (patch: DesignFramePatch) => update(frame.id, patch, { record: true });
  const line = isDesignLine(frame.kind);
  return (
    <div className="flex flex-col">
      <div className="flex items-center gap-2 py-2">
        <span className="min-w-0 flex-1 truncate text-strong text-primary">
          {designItemName(frame)}
        </span>
        {designItemName(frame).toLowerCase() !== designKindName(frame).toLowerCase() ? (
          <span className="shrink-0 text-small text-secondary">{designKindName(frame)}</span>
        ) : null}
      </div>
      {locked ? (
        <p className="pb-2 text-small text-secondary">Locked. Unlock it in Layers to change it.</p>
      ) : null}

      {handoff && canMarkReadyForDev(frame.kind) ? (
        <HandoffSection frame={frame} doc={doc} handoff={handoff} locked={locked} />
      ) : null}

      <PanelSection title={frame.kind === "connector" ? "Position" : "Position and size"}>
        <div className="grid grid-cols-2 gap-2">
          <NumberField
            label="X"
            value={frame.x}
            disabled={locked}
            onCommit={(x) => moveTo(frame.id, x, frame.y)}
          />
          <NumberField
            label="Y"
            value={frame.y}
            disabled={locked}
            onCommit={(y) => moveTo(frame.id, frame.x, y)}
          />
          {frame.kind === "connector" ? null : (
            <>
              <NumberField
                label="W"
                title="Width"
                value={frame.w}
                min={designMinBox(frame.kind).w}
                disabled={locked}
                onCommit={(w) => resizeTo(frame.id, w, frame.h)}
              />
              <NumberField
                label="H"
                title="Height"
                value={frame.h}
                min={designMinBox(frame.kind).h}
                disabled={locked}
                onCommit={(h) => resizeTo(frame.id, frame.w, h)}
              />
            </>
          )}
        </div>
      </PanelSection>

      {frame.kind === "file" ? (
        <PanelSection title="Design width">
          <Segmented
            value={String(frame.designWidth ?? DESIGN_DEFAULT_WIDTH)}
            onValueChange={(value) => {
              const width = Number(value) as DesignWidth;
              const from = frame.designWidth ?? DESIGN_DEFAULT_WIDTH;
              // The page keeps its scale on the canvas, so a phone width makes a narrower frame.
              set({
                designWidth: width,
                w: Math.max(DESIGN_CANVAS_LIMITS.minSize, Math.round((frame.w * width) / from)),
              });
            }}
            options={DESIGN_WIDTHS.map((width) => ({ value: String(width), label: String(width) }))}
            aria-label="Design width"
            disabled={locked}
            className="w-full [&>*]:flex-1"
          />
        </PanelSection>
      ) : null}

      {frame.kind === "frame" || (frame.kind === "shape" && frame.shape === "rect") ? (
        <PanelSection title={frame.kind === "frame" ? "Background" : "Corners"}>
          {frame.kind === "frame" ? (
            <ColorField
              label="Background"
              value={frame.fill}
              swatch={designFillVar}
              allowNone
              noneLabel="Plain"
              disabled={locked}
              onChange={(fill) => set({ fill })}
            />
          ) : null}
          <NumberField
            label="Radius"
            value={frame.radius ?? (frame.kind === "frame" ? 4 : 8)}
            min={0}
            max={DESIGN_CANVAS_LIMITS.maxRadius}
            disabled={locked}
            onCommit={(radius) => set({ radius })}
          />
        </PanelSection>
      ) : null}

      {frame.kind === "shape" || line ? (
        <PanelSection title={frame.kind === "shape" ? "Fill and outline" : "Stroke"}>
          {frame.kind === "shape" ? (
            <ColorField
              label="Fill"
              value={frame.fill}
              swatch={designFillVar}
              allowNone
              noneLabel="None"
              disabled={locked}
              onChange={(fill) => set({ fill })}
            />
          ) : null}
          <ColorField
            label={frame.kind === "shape" ? "Outline" : "Colour"}
            value={frame.color}
            swatch={designColorVar}
            allowNone={frame.kind === "shape"}
            noneLabel="None"
            disabled={locked}
            onChange={(color) => set({ color })}
          />
          <NumberField
            label="Width"
            title="Stroke width"
            value={frame.strokeWidth ?? 2}
            min={DESIGN_CANVAS_LIMITS.minStrokeWidth}
            max={DESIGN_CANVAS_LIMITS.maxStrokeWidth}
            disabled={locked}
            onCommit={(strokeWidth) => set({ strokeWidth })}
          />
        </PanelSection>
      ) : null}

      {isDesignPrintable(frame.kind) ? (
        <PanelSection title="PDF">
          <Segmented
            value={frame.paper ?? "letter"}
            onValueChange={(paper) => set({ paper: paper === "a4" ? "a4" : undefined })}
            options={[
              { value: "letter", label: "Letter" },
              { value: "a4", label: "A4" },
            ]}
            aria-label="PDF paper"
            disabled={locked}
            className="w-full [&>*]:flex-1"
          />
          <Segmented
            value={frame.printMode ?? "flow"}
            onValueChange={(mode) => set({ printMode: mode === "fixed" ? "fixed" : undefined })}
            options={[
              { value: "flow", label: "Flow" },
              { value: "fixed", label: "Fixed" },
            ]}
            aria-label="PDF layout"
            disabled={locked}
            className="w-full [&>*]:flex-1"
          />
          <p className="text-small text-secondary">
            {frame.printMode === "fixed"
              ? "Laid out at its design width and scaled to fit the paper."
              : "Laid out again to the paper's width."}
          </p>
        </PanelSection>
      ) : null}

      {canDesignGuide(frame.kind) ? (
        <PanelSection title="Layout guide">
          <GuideField value={frame.guide} disabled={locked} onChange={(guide) => set({ guide })} />
        </PanelSection>
      ) : null}
    </div>
  );
}

function NumberField({
  label,
  title,
  value,
  min,
  max,
  disabled,
  onCommit,
}: {
  label: string;
  title?: string;
  value: number;
  min?: number;
  max?: number;
  disabled?: boolean;
  onCommit(value: number): void;
}) {
  const id = React.useId();
  const shown = String(Math.round(value));
  const [draft, setDraft] = React.useState(shown);
  React.useEffect(() => setDraft(shown), [shown]);
  const commit = () => {
    const parsed = Number(draft.trim());
    if (draft.trim() === "" || !Number.isFinite(parsed)) {
      setDraft(shown);
      return;
    }
    const next = Math.round(Math.min(max ?? Infinity, Math.max(min ?? -Infinity, parsed)));
    setDraft(String(next));
    if (next !== Math.round(value)) onCommit(next);
  };
  return (
    <label htmlFor={id} className="flex min-w-0 items-center gap-2" title={title ?? label}>
      <span className="w-10 shrink-0 text-small text-secondary">{label}</span>
      <Input
        id={id}
        inputMode="numeric"
        aria-label={title ?? label}
        value={draft}
        disabled={disabled}
        className="h-7 min-w-0 px-2 tabular-nums"
        onChange={(event) => setDraft(event.target.value)}
        onBlur={commit}
        onKeyDown={(event) => {
          if (event.key === "Enter") {
            event.preventDefault();
            commit();
          } else if (isEscapeKey(event)) {
            event.preventDefault();
            setDraft(shown);
          }
        }}
      />
    </label>
  );
}

function ColorField({
  label,
  value,
  swatch,
  allowNone,
  noneLabel,
  disabled,
  onChange,
}: {
  label: string;
  value: DesignColor | undefined;
  swatch(color: DesignColor): string;
  allowNone: boolean;
  noneLabel: string;
  disabled?: boolean;
  onChange(color: DesignColor | undefined): void;
}) {
  const id = React.useId();
  return (
    <div className="flex min-w-0 items-center gap-2">
      <span id={id} className="w-10 shrink-0 text-small text-secondary">
        {label}
      </span>
      <Select
        value={value ?? "none"}
        disabled={disabled}
        onValueChange={(next) => onChange(next === "none" ? undefined : (next as DesignColor))}
      >
        <SelectTrigger size="small" aria-labelledby={id} className="min-w-0 flex-1">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {allowNone ? (
            <SelectItem value="none">
              <span className="flex items-center gap-2">
                <span aria-hidden className="size-3.5 rounded-full bg-popover shadow-control" />
                {noneLabel}
              </span>
            </SelectItem>
          ) : null}
          {DESIGN_COLORS.map((color) => (
            <SelectItem key={color} value={color}>
              <span className="flex items-center gap-2">
                <span
                  aria-hidden
                  className="size-3.5 rounded-full"
                  style={{ background: swatch(color) }}
                />
                {DESIGN_COLOR_NAMES[color]}
              </span>
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </div>
  );
}

const GUIDE_LABELS: Readonly<Record<DesignGuide | "none", string>> = {
  none: "None",
  "columns-4": "4 columns",
  "columns-8": "8 columns",
  "columns-12": "12 columns",
  "grid-8": "8 px grid",
};

function GuideField({
  value,
  disabled,
  onChange,
}: {
  value: DesignGuide | undefined;
  disabled?: boolean;
  onChange(guide: DesignGuide | undefined): void;
}) {
  return (
    <Select
      value={value ?? "none"}
      disabled={disabled}
      onValueChange={(next) => onChange(next === "none" ? undefined : (next as DesignGuide))}
    >
      <SelectTrigger size="small" aria-label="Layout guide">
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {(Object.keys(GUIDE_LABELS) as (DesignGuide | "none")[]).map((guide) => (
          <SelectItem key={guide} value={guide}>
            {GUIDE_LABELS[guide]}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

// ---- Layers ---------------------------------------------------------------

/** Each layer's siblings, the rows it trades places with, in list order. */
function layerGroups(layers: readonly DesignLayer[]): Map<string, string[]> {
  const groups = new Map<string, string[]>();
  const visit = (list: readonly DesignLayer[]) => {
    for (const container of [false, true]) {
      const ids = list
        .filter((layer) => isDesignContainer(layer.frame.kind) === container)
        .map((layer) => layer.frame.id);
      for (const id of ids) groups.set(id, ids);
    }
    for (const layer of list) visit(layer.children);
  };
  visit(layers);
  return groups;
}

function LayersTab({
  doc,
  pageId,
  selection,
  onSelect,
  update,
  reorder,
  step,
}: DesignSidePanelProps) {
  const layers = React.useMemo(() => designLayers(doc, pageId), [doc, pageId]);
  const groups = React.useMemo(() => layerGroups(layers), [layers]);
  const [renaming, setRenaming] = React.useState<string | null>(null);
  const listRef = React.useRef<HTMLUListElement>(null);
  const rowsById = () =>
    new Map(
      [...(listRef.current?.querySelectorAll<HTMLElement>("[data-layer-id]") ?? [])].map((row) => [
        row.dataset.layerId,
        row,
      ]),
    );
  const keyboard = useReorderDraft({
    groupOf: (id) => groups.get(id) ?? [],
    label: (id) => {
      const frame = doc.frames.find((entry) => entry.id === id);
      return frame ? designItemName(frame) : id;
    },
    handle: (id) => rowsById().get(id)?.querySelector<HTMLElement>("[data-layer-grip]"),
    // One drop is one reorder, so one undo step: behind the row now above it, or in front of the one below.
    onCommit: (order, id) => {
      const at = order.indexOf(id);
      if (at > 0) reorder(id, order[at - 1]!, "below");
      else if (order[1]) reorder(id, order[1], "above");
    },
  });
  const pointer = usePointerReorder({
    targets: (id) => {
      const rows = rowsById();
      return (groups.get(id) ?? []).flatMap((target) => {
        const element = rows.get(target);
        return element ? [{ id: target, element }] : [];
      });
    },
    onDrop: (id, target) => reorder(id, target.id, target.place === "before" ? "above" : "below"),
    scroller: () => scrollParentOf(listRef.current),
  });
  if (layers.length === 0) return <PanelNote>Nothing on this page yet.</PanelNote>;
  const drop = pointer.drag?.over ?? null;

  const row = (layer: DesignLayer, depth: number): React.ReactNode => {
    const { frame } = layer;
    const name = designItemName(frame);
    const Icon = kindIcon(frame);
    const active = selection.has(frame.id);
    return (
      <li key={frame.id}>
        <div
          data-layer-id={frame.id}
          data-dragging={pointer.drag?.id === frame.id ? "" : undefined}
          onPointerDown={(event) => {
            if (renaming === frame.id || (event.target as Element).closest("input")) return;
            pointer.onPointerDown(frame.id, event);
          }}
          className={cn(
            "group/layer relative flex h-8 items-center gap-1 rounded-control pr-1 text-regular data-dragging:opacity-50",
            active ? "bg-list-selection" : "hover:bg-list-hover",
            frame.hidden && "text-secondary",
          )}
          style={{ paddingLeft: 4 + depth * 16 }}
        >
          {drop?.id === frame.id ? (
            <span
              aria-hidden
              className={cn(
                "pointer-events-none absolute inset-x-1 h-0.5 rounded-full bg-fill-accent",
                drop.place === "before" ? "top-0" : "bottom-0",
              )}
            />
          ) : null}
          <Icon aria-hidden className="size-4 shrink-0 text-secondary" />
          {renaming === frame.id ? (
            <LayerNameInput
              name={frame.title}
              onDone={(title) => {
                setRenaming(null);
                if (title !== null && title !== frame.title)
                  update(frame.id, { title }, { record: true });
              }}
            />
          ) : (
            <button
              type="button"
              data-layer-name
              aria-pressed={active}
              aria-keyshortcuts="Alt+ArrowUp Alt+ArrowDown"
              title="Double-click to rename. Drag, or ⌥↑ and ⌥↓, to bring forward or send back."
              className="min-w-0 flex-1 cursor-default truncate rounded-control px-1 py-1 text-left outline-none focus-visible:ring-2 focus-visible:ring-focus-ring"
              onClick={(event) => {
                if (event.shiftKey || event.metaKey || event.ctrlKey) {
                  const next = new Set(selection);
                  if (next.has(frame.id)) next.delete(frame.id);
                  else next.add(frame.id);
                  onSelect([...next]);
                } else onSelect([frame.id]);
              }}
              onDoubleClick={() => setRenaming(frame.id)}
              onKeyDown={(event) => {
                if (event.altKey && (event.key === "ArrowUp" || event.key === "ArrowDown")) {
                  event.preventDefault();
                  step(frame.id, event.key === "ArrowUp" ? "forward" : "backward");
                } else if (event.key === "F2") {
                  event.preventDefault();
                  setRenaming(frame.id);
                }
              }}
            >
              {name}
            </button>
          )}
          <Button
            iconOnly
            size="small"
            variant="transparent"
            aria-label={`${frame.hidden ? "Show" : "Hide"} ${name}`}
            aria-pressed={frame.hidden === true}
            title={frame.hidden ? "Show" : "Hide"}
            className={cn(
              !frame.hidden && "opacity-0 group-hover/layer:opacity-100 focus-visible:opacity-100",
            )}
            onClick={() =>
              update(frame.id, { hidden: frame.hidden ? undefined : true }, { record: true })
            }
          >
            {frame.hidden ? <EyeOff aria-hidden /> : <Eye aria-hidden />}
          </Button>
          <Button
            iconOnly
            size="small"
            variant="transparent"
            aria-label={`${frame.locked ? "Unlock" : "Lock"} ${name}`}
            aria-pressed={frame.locked === true}
            title={frame.locked ? "Unlock" : "Lock"}
            className={cn(
              !frame.locked && "opacity-0 group-hover/layer:opacity-100 focus-visible:opacity-100",
            )}
            onClick={() =>
              update(frame.id, { locked: frame.locked ? undefined : true }, { record: true })
            }
          >
            {frame.locked ? <Lock aria-hidden /> : <LockOpen aria-hidden />}
          </Button>
          <Button
            iconOnly
            size="small"
            variant="transparent"
            data-layer-grip
            aria-label={`Move ${name}`}
            aria-keyshortcuts="Space ArrowUp ArrowDown Home End Escape"
            title="Drag, or press Space and the arrow keys, to reorder"
            className="cursor-grab opacity-0 group-hover/layer:opacity-100 focus-visible:opacity-100 data-reorder-held:bg-list-selection data-reorder-held:opacity-100"
            {...keyboard.handleProps(frame.id)}
          >
            <GripVertical aria-hidden />
          </Button>
        </div>
        {layer.children.length > 0 ? (
          <ul aria-label={`In ${name}`}>
            {arrangeByDraft(layer.children, byFrame, keyboard.draft).map((child) =>
              row(child, depth + 1),
            )}
          </ul>
        ) : null}
      </li>
    );
  };

  return (
    <>
      <ul ref={listRef} aria-label="Layers" className="flex flex-col py-1 select-none">
        {arrangeByDraft(layers, byFrame, keyboard.draft).map((layer) => row(layer, 0))}
      </ul>
      <ReorderAnnouncer message={keyboard.announcement} />
    </>
  );
}

const byFrame = (layer: DesignLayer) => layer.frame.id;

function LayerNameInput({ name, onDone }: { name: string; onDone(title: string | null): void }) {
  const [draft, setDraft] = React.useState(name);
  const done = React.useRef(false);
  const finish = (title: string | null) => {
    if (done.current) return;
    done.current = true;
    onDone(title === null ? null : title.slice(0, DESIGN_CANVAS_LIMITS.titleChars));
  };
  return (
    <Input
      autoFocus
      aria-label="Name"
      value={draft}
      className="h-7 min-w-0 flex-1 px-1.5"
      onChange={(event) => setDraft(event.target.value)}
      onFocus={(event) => event.currentTarget.select()}
      onBlur={() => finish(draft)}
      onKeyDown={(event) => {
        if (event.key === "Enter") {
          event.preventDefault();
          finish(draft);
        } else if (isEscapeKey(event)) {
          event.preventDefault();
          finish(null);
        }
      }}
    />
  );
}

// ---- Code -----------------------------------------------------------------

function codeLanguage(frame: DesignFrame): string {
  if (frame.kind === "artifact") return "xml";
  if (frame.kind === "component") {
    return frame.componentFile?.endsWith(".jsx") ? "javascript" : "typescript";
  }
  const extension = frame.path?.split(".").pop()?.toLowerCase() ?? "";
  if (extension === "css") return "css";
  if (extension === "js" || extension === "mjs") return "javascript";
  return "xml";
}

/** The one selected page or artifact, the frames Tweaks is about. */
function selectedPage(selected: DesignFrame[]): DesignFrame | null {
  return selected.length === 1 && isDesignPrintable(selected[0]!.kind) ? selected[0]! : null;
}

/** 6a (m11): Code tab also shows `*.canvas.{tsx,jsx}` for a selected component card frame. */
function selectedCodeFrame(selected: DesignFrame[]): DesignFrame | null {
  return selected.length === 1 &&
    (isDesignPrintable(selected[0]!.kind) || selected[0]!.kind === "component")
    ? selected[0]!
    : null;
}

function CodeTab({
  readSource,
  selected,
  versionOf,
}: DesignSidePanelProps & { selected: DesignFrame[] }) {
  const frame = selectedCodeFrame(selected);
  const current = useFrameSource(readSource, frame, versionOf);
  if (!frame)
    return <PanelNote>Select a page, component card, or artifact to see its code.</PanelNote>;
  return (
    <div className="flex flex-col gap-2 pt-1">
      <div className="flex items-center gap-2">
        <span className="min-w-0 flex-1 truncate font-mono text-small text-secondary">
          {frame.componentFile ?? frame.path ?? designItemName(frame)}
        </span>
        {current && "text" in current ? <CopyButton text={current.text} label="Copy code" /> : null}
      </div>
      <p className="text-small text-secondary">
        Read only. Ask Aiden for changes, or open the file in your editor.
      </p>
      {current === null ? (
        <PanelNote>Loading…</PanelNote>
      ) : "error" in current ? (
        <PanelNote>{current.error}</PanelNote>
      ) : (
        <>
          {current.truncated ? (
            <p className="text-small text-secondary">Showing the first 512 KB.</p>
          ) : null}
          <HighlightedCode code={current.text} language={codeLanguage(frame)} />
        </>
      )}
    </div>
  );
}

function HighlightedCode({ code, language }: { code: string; language: string }) {
  const grammars = React.useSyncExternalStore(
    subscribeHighlightLanguages,
    highlightLanguagesVersion,
    highlightLanguagesVersion,
  );
  React.useEffect(() => {
    void loadHighlightLanguage(language);
  }, [language]);
  const html = React.useMemo(() => {
    void grammars;
    return highlightCode(code, language);
  }, [code, language, grammars]);
  return (
    <pre
      aria-label="Code"
      tabIndex={0}
      className="overflow-x-auto rounded-lg bg-well p-3 leading-relaxed outline-none focus-visible:ring-2 focus-visible:ring-focus-ring"
    >
      {html ? (
        <code className="hljs font-mono text-small" dangerouslySetInnerHTML={{ __html: html }} />
      ) : (
        <code className="hljs font-mono text-small">{code}</code>
      )}
    </pre>
  );
}

// ---- Tweaks ---------------------------------------------------------------

function TweaksTab({
  readSource,
  selected,
  versionOf,
  tweaks,
}: DesignSidePanelProps & { selected: DesignFrame[] }) {
  const frame = selectedPage(selected);
  const { source, controls } = useDesignTweakControls(readSource, frame, versionOf);
  if (!frame) return <PanelNote>Select a page or an artifact to change how it looks.</PanelNote>;
  return (
    <div className="flex flex-col">
      <PanelSection title="Appearance">
        <DesignTweakDark frame={frame} ops={tweaks} />
        <p className="text-small text-secondary">
          {frame.kind === "artifact"
            ? "Off, it follows Aiden's appearance."
            : "Works on pages that style a dark look, as the pages Aiden makes do."}
        </p>
      </PanelSection>
      {frame.kind === "file" ? (
        <PanelSection title="This page's tweaks">
          {source === null ? (
            <PanelNote>Loading…</PanelNote>
          ) : "error" in source ? (
            <PanelNote>{source.error}</PanelNote>
          ) : controls.length === 0 ? (
            <p className="text-small text-secondary">
              This page has no tweaks. Ask Aiden to add some, like an accent colour or a density
              switch.
            </p>
          ) : (
            <DesignTweaksEditor frame={frame} controls={controls} ops={tweaks} />
          )}
        </PanelSection>
      ) : null}
    </div>
  );
}
