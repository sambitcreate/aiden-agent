// The Styles frame (design mode v2 Phase 5b, S236, S239, S242): one app's
// DESIGN.md drawn on the canvas, read through main's `designCanvas:designSystem`
// and redrawn when main's watch says the file changed. Without a DESIGN.md it
// shows the running app's root CSS variables and a Draft DESIGN.md button.
//
// It works like an app frame (S75): a click selects it and a drag moves it;
// a double-click or Enter enters it, and Esc or a click outside leaves. Only
// while entered does its body scroll with the wheel and its items take the
// pointer and the keyboard. Each item is then a button with a full name that
// adds a `token` chip for Aiden; Draft DESIGN.md adds a `draft` chip whose
// target comes from main's reply, never from a page.
//
// Everything drawn here is the file's or the page's content (S11, S149): it is
// text only. A font family reaches CSS only as `safeStylesFontFamily` wrote
// it (through the view model), and the frame never loads a font.

import { useStore, type NodeProps } from "@xyflow/react";
import { Ellipsis } from "lucide-react";
import * as React from "react";
import { CanvasNodeChrome } from "../../canvas";
import {
  Button,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
  toast,
} from "../../components/ui";
import { useAppCapabilities } from "../../lib/app-capabilities";
import { focusRegionEntry } from "../../lib/focus-regions";
import { cn } from "../../lib/ui-utils";
import { designMdStatusWords } from "../../shared/design-canvas/design-md-status";
import type { AppCssVar } from "../../shared/design-canvas/design-tokens";
import { designChipLabel, type DesignChip } from "../../shared/design-canvas/element-chips";
import { designMinBox, type DesignFrame } from "../../shared/design-canvas/schema";
import {
  cssVarSnapshot,
  stylesModel,
  type CssVarSnapshot,
  type StylesColor,
  type StylesComponentRef,
  type StylesModel,
  type StylesProseBlock,
} from "../../shared/design-canvas/styles-frame";
import { readPageTokens } from "../app-tokens";
import { useDesignAppsSnapshot } from "../design-app-chip";
import type { DesignNode } from "../canvas-adapter-core";
import { addDesignElementChip, designElementChipTicket } from "../element-chip-store";
import { fontAvailable, type FontMeasurer } from "../font-availability";
import { onFrameEvent } from "../frame-probe";
import { DESIGN_LIVE_MIN_ZOOM } from "../live-set-core";
import { useDesignSystemRead, type DesignSystemRead } from "../styles-frame-data";
import {
  useDesignNodeActions,
  useDesignNodeComponentCardFrameIds,
  useDesignNodeEntered,
  useDesignNodeFirstLiveAppFrame,
  useDesignNodeStylesWatchFailed,
} from "./design-node-context";
import { DesignNodeResizer, FrameSkeleton } from "./frame-parts";
import { FrameTitle } from "./frame-title";

const SAMPLE = "The quick brown fox jumps over the lazy dog";
const ALREADY = "Already in your message";
const FULL_MESSAGE = "Your message already has 8 elements. Remove one to add another.";
const REOPEN = "Changes to DESIGN.md show when you reopen this canvas.";
const CANT_SHOW = "This DESIGN.md can't be shown right now.";
const NOT_INSTALLED = "Not installed here";
const REFUSED_FAMILY = "Can't show this font family";

type LiveVars = { vars: AppCssVar[]; rootFontSize: number };

/**
 * The first live app frame of `appRoot` on `pageId`, in reading order (top,
 * then left), from the canvas document and the live set (S239).
 */
export function firstLiveAppFrame(
  frames: readonly DesignFrame[],
  pageId: string,
  live: ReadonlySet<string>,
  appRoot: string,
): { frameId: string; title: string } | null {
  let best: DesignFrame | null = null;
  for (const frame of frames) {
    if (
      frame.kind !== "app" ||
      frame.pageId !== pageId ||
      frame.appRoot !== appRoot ||
      frame.hidden ||
      !live.has(frame.id)
    )
      continue;
    if (!best || frame.y < best.y || (frame.y === best.y && frame.x < best.x)) best = frame;
  }
  return best ? { frameId: best.id, title: best.title } : null;
}

async function readLiveVars(frameId: string): Promise<LiveVars | null> {
  const reply = await readPageTokens(frameId);
  return reply ? { vars: reply.vars, rootFontSize: reply.rootFontSize } : null;
}

export type StylesFrameProps = {
  frame: DesignFrame;
  chatId: string;
  workspaceId: string;
  selected: boolean;
  entered: boolean;
  /** Below 25 % zoom only the header and the section counts are drawn (S236). */
  zoomedOut: boolean;
  read: DesignSystemRead;
  /** Main's watch for this app root didn't start or stopped (S238). */
  watchFailed: boolean;
  /** For a missing DESIGN.md: the live app frame whose variables are shown (S239). */
  liveFrame: { frameId: string; title: string } | null;
  onEnter(): void;
  onLeave(): void;
  onRemove(): void;
  titleSlot?: React.ReactNode;
  /** Tests: the font measurer; the shared canvas measurer otherwise. */
  measure?: FontMeasurer;
  /** Tests: the page's root variables; the bridge's `tokens-read` otherwise. */
  readVars?(frameId: string): Promise<LiveVars | null>;
  /** 6b (S397, m4): component card presence lookup & place-or-focus action for DESIGN.md links. */
  componentCards?: {
    frameIds(file: string, exportName?: string): string[];
    activate(file: string, exportName?: string): Promise<void>;
  };
  /** 6b (M6): triggers an in-place DESIGN.md re-read on enter transition and after link actions. */
  onRefreshRead?(): void;
};

type ChipTarget = { chatId: string; workspaceId: string; announce(text: string): void };

/** Adds one chip, its ticket taken now, at the gesture (S168). */
function addChip(target: ChipTarget, chip: DesignChip): "added" | "already" | "full" | "stale" {
  const ticket = designElementChipTicket(target.chatId);
  const added = addDesignElementChip(target.chatId, target.workspaceId, chip, undefined, ticket);
  if (added === "stale") return "stale";
  if (added === "already") {
    target.announce(ALREADY);
    return "already";
  }
  if (added === "full") {
    // The person sees the refusal as well as hears it.
    target.announce(FULL_MESSAGE);
    toast.info(FULL_MESSAGE);
    return "full";
  }
  target.announce(`Added ${designChipLabel(chip)} to your message`);
  return "added";
}

function countWords(
  summary: { errors: number; warnings: number; infos: number } | undefined,
): string | null {
  if (!summary) return null;
  const parts: string[] = [];
  const add = (count: number, one: string, many: string) => {
    if (Number.isFinite(count) && count > 0) parts.push(`${count} ${count === 1 ? one : many}`);
  };
  add(summary.errors, "error", "errors");
  add(summary.warnings, "warning", "warnings");
  add(summary.infos, "info", "info");
  return parts.length > 0 ? parts.join(", ") : "No findings";
}

/**
 * The page's root variables for a missing DESIGN.md, read again on each page
 * load, hot update and change of the frame's colour scheme. With no frame
 * (the app stopped) they're forgotten, so a restarted app never shows the
 * last run's values while its page answers.
 */
/** S316: after a page load, a read that finds no variables is tried again at these delays. */
const LIVE_VARS_FOLLOW_UP_MS = [1000, 3000] as const;

function useLiveVars(
  frameId: string | null,
  read: (frameId: string) => Promise<LiveVars | null>,
): CssVarSnapshot | "loading" | null {
  const [state, setState] = React.useState<{
    frameId: string | null;
    snapshot: CssVarSnapshot | "loading" | null;
  }>({ frameId, snapshot: "loading" });
  const readRef = React.useRef(read);
  React.useLayoutEffect(() => {
    readRef.current = read;
  }, [read]);
  // The page's events are bound to this mount, so they are subscribed in a layout effect.
  React.useLayoutEffect(() => {
    if (frameId === null) {
      setState((current) =>
        current.frameId === null ? current : { frameId: null, snapshot: null },
      );
      return;
    }
    let active = true;
    let generation = 0;
    let followUps = 0;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const once = (fromEvent: boolean) => {
      if (timer !== null) clearTimeout(timer);
      timer = null;
      if (fromEvent) followUps = 0;
      const mine = (generation += 1);
      void Promise.resolve()
        .then(() => readRef.current(frameId))
        .catch(() => null)
        .then((vars) => {
          // A late answer for another frame, an older read or an unmounted frame is dropped.
          if (!active || mine !== generation) return;
          setState({
            frameId,
            snapshot: vars ? cssVarSnapshot(vars.vars, vars.rootFontSize) : null,
          });
          // S316: no event says a lazily loaded stylesheet has landed, so a read that finds nothing is
          // tried again a bounded number of times after the load.
          const delay = LIVE_VARS_FOLLOW_UP_MS[followUps];
          if ((!vars || vars.vars.length === 0) && delay !== undefined) {
            followUps += 1;
            timer = setTimeout(() => once(false), delay);
          }
        });
    };
    setState((current) =>
      current.frameId === frameId ? current : { frameId, snapshot: "loading" },
    );
    const stop = onFrameEvent(frameId, (event) => {
      if (event.type === "ready" || event.type === "hmr" || event.type === "scheme") once(true);
    });
    once(true);
    return () => {
      active = false;
      if (timer !== null) clearTimeout(timer);
      stop();
    };
  }, [frameId]);
  if (frameId === null) return null;
  return state.frameId === frameId ? state.snapshot : "loading";
}

// ── Sections and their roving tab stop ──

type SectionStops = { entered: boolean; stop: string | null; setStop(key: string): void };
const SectionContext = React.createContext<SectionStops>({
  entered: false,
  stop: null,
  setStop: () => undefined,
});

const ROVING_KEYS = new Set(["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End"]);

/** A heading and its body. Within it the arrow keys move between items, with one Tab stop (S242). */
function Section({
  title,
  keys,
  entered,
  children,
}: {
  title: string;
  keys: readonly string[];
  entered: boolean;
  children: React.ReactNode;
}) {
  const id = React.useId();
  const [stop, setStop] = React.useState<string | null>(null);
  const current = stop !== null && keys.includes(stop) ? stop : (keys[0] ?? null);
  const value = React.useMemo(() => ({ entered, stop: current, setStop }), [entered, current]);
  const onKeyDown = (event: React.KeyboardEvent<HTMLElement>) => {
    if (!entered || !ROVING_KEYS.has(event.key) || event.altKey || event.metaKey || event.ctrlKey)
      return;
    const items = Array.from(
      event.currentTarget.querySelectorAll<HTMLElement>("[data-styles-item]"),
    );
    const from = items.indexOf(event.target as HTMLElement);
    if (from < 0) return;
    const back = event.key === "ArrowLeft" || event.key === "ArrowUp";
    const next =
      event.key === "Home"
        ? 0
        : event.key === "End"
          ? items.length - 1
          : Math.min(items.length - 1, Math.max(0, from + (back ? -1 : 1)));
    // Neither the canvas nor xyflow's node (which nudges a selected node) sees a key the frame used.
    event.preventDefault();
    event.stopPropagation();
    items[next]?.focus();
  };
  return (
    <section aria-labelledby={id} className="flex flex-col gap-2" onKeyDown={onKeyDown}>
      <h3 id={id} className="px-1 text-small-strong text-secondary">
        {title}
      </h3>
      <SectionContext.Provider value={value}>{children}</SectionContext.Provider>
    </section>
  );
}

/** The quiet line a section with nothing to show is (S236). */
function Empty({ children }: { children: React.ReactNode }) {
  return <p className="px-1 text-small text-tertiary">{children}</p>;
}

/** One swatch, type level, radius, spacing bar or component property: a button only while entered. */
function Item({
  itemKey,
  label,
  onActivate,
  className,
  children,
}: {
  itemKey: string;
  label: string;
  onActivate(): void;
  className?: string;
  children: React.ReactNode;
}) {
  const section = React.useContext(SectionContext);
  const base = cn(
    "flex min-w-0 items-center gap-2 rounded-button px-2 py-1.5 text-left",
    className,
  );
  if (!section.entered) return <div className={base}>{children}</div>;
  return (
    <button
      type="button"
      data-styles-item=""
      aria-label={label}
      tabIndex={section.stop === itemKey ? 0 : -1}
      onFocus={() => section.setStop(itemKey)}
      onClick={onActivate}
      className={cn(
        base,
        "transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover",
      )}
    >
      {children}
    </button>
  );
}

/** A colour, drawn over the checker when it has alpha. No border or outline: `shadow-control` shows a white swatch on white. */
function Swatch({ hex, alpha, small = false }: { hex: string; alpha: boolean; small?: boolean }) {
  return (
    <span
      aria-hidden
      data-swatch=""
      className={cn(
        "relative inline-block shrink-0 overflow-hidden shadow-control",
        small ? "size-3 rounded-[3px]" : "size-8 rounded-menu",
        alpha && "design-alpha-checker",
      )}
    >
      <span data-swatch-colour="" className="absolute inset-0" style={{ backgroundColor: hex }} />
    </span>
  );
}

function ColorText({ color }: { color: StylesColor }) {
  return (
    <span className="flex min-w-0 flex-col">
      <span className="min-w-0 truncate font-mono text-small text-primary">{color.token}</span>{" "}
      <span className="min-w-0 truncate font-mono text-small text-secondary">
        {color.hex}
        {color.alpha ? <span className="font-sans text-tertiary"> with alpha</span> : null}
      </span>
    </span>
  );
}

const colorLabel = (color: StylesColor) =>
  `Change ${color.token}, ${color.hex}${color.alpha ? ", with alpha" : ""}`;

function colorKeys(model: StylesModel): string[] {
  const keys = model.colors.base.map((color) => color.token);
  for (const row of model.colors.schemes) {
    if (row.light) keys.push(row.light.token);
    if (row.dark) keys.push(row.dark.token);
  }
  return keys;
}

function colorCount(model: StylesModel): number {
  return colorKeys(model).length;
}

function ColorsSection({
  model,
  entered,
  add,
}: {
  model: StylesModel;
  entered: boolean;
  add(token: string, value: string): void;
}) {
  const keys = colorKeys(model);
  const item = (color: StylesColor) => (
    <Item
      key={color.token}
      itemKey={color.token}
      label={colorLabel(color)}
      onActivate={() => add(color.token, color.hex)}
    >
      <Swatch hex={color.hex} alpha={color.alpha} />
      <ColorText color={color} />
    </Item>
  );
  return (
    <Section title="Colors" keys={keys} entered={entered}>
      {keys.length === 0 ? <Empty>No color tokens in DESIGN.md.</Empty> : null}
      {model.colors.base.length > 0 ? (
        <div className="grid grid-cols-[repeat(auto-fill,minmax(180px,1fr))] gap-1 rounded-lg bg-well p-2">
          {model.colors.base.map(item)}
        </div>
      ) : null}
      {model.colors.schemes.length > 0 ? (
        <div className="flex flex-col gap-1 rounded-lg bg-well p-2">
          <div className="grid grid-cols-[minmax(0,1fr)_minmax(0,1fr)] gap-1 px-2 text-small text-tertiary">
            <span>Light</span>
            <span>Dark</span>
          </div>
          {model.colors.schemes.map((row) => (
            <div
              key={row.name}
              data-scheme-row=""
              className="grid grid-cols-[minmax(0,1fr)_minmax(0,1fr)] gap-1"
            >
              {row.light ? item(row.light) : <span />}
              {row.dark ? item(row.dark) : <span />}
            </div>
          ))}
        </div>
      ) : null}
    </Section>
  );
}

function TypeSection({
  model,
  entered,
  measure,
  add,
}: {
  model: StylesModel;
  entered: boolean;
  measure?: FontMeasurer;
  add(token: string, value: string): void;
}) {
  return (
    <Section title="Typography" keys={model.type.map((level) => level.token)} entered={entered}>
      {model.type.length === 0 ? (
        <Empty>No typography tokens in DESIGN.md.</Empty>
      ) : (
        <div className="flex flex-col gap-1 rounded-lg bg-well p-2">
          {model.type.map((level) => {
            const note =
              level.family.status === "refused"
                ? REFUSED_FAMILY
                : level.family.status === "ok" && !fontAvailable(level.family.first, measure)
                  ? NOT_INSTALLED
                  : null;
            const style: React.CSSProperties = {};
            if (level.family.status === "ok") style.fontFamily = level.family.css;
            if (level.px.size !== undefined) style.fontSize = `${level.px.size}px`;
            if (level.px.lineHeight !== undefined) style.lineHeight = `${level.px.lineHeight}px`;
            if (level.px.letterSpacing !== undefined)
              style.letterSpacing = `${level.px.letterSpacing}px`;
            if (level.weight !== undefined) style.fontWeight = level.weight;
            return (
              <div key={level.token} data-type-level="">
                <Item
                  itemKey={level.token}
                  label={`Change ${level.token}, ${level.text}${note ? `, ${note}` : ""}`}
                  onActivate={() => add(level.token, level.text)}
                  className="flex-col items-start gap-1"
                >
                  <span className="font-mono text-small text-secondary">{level.token}</span>{" "}
                  <span className="flex flex-wrap gap-x-2 text-small text-tertiary">
                    <span className="font-mono">{level.text}</span>
                    {note ? " " : null}
                    {note ? <span>{note}</span> : null}
                  </span>
                </Item>
                {/* The sample is a picture of the level, outside the item, whose name is its words alone (WCAG 2.5.3). */}
                <span
                  aria-hidden
                  data-type-sample=""
                  className="block max-w-full truncate px-2 pb-1.5 text-primary"
                  style={style}
                >
                  {SAMPLE}
                </span>
              </div>
            );
          })}
        </div>
      )}
    </Section>
  );
}

function LengthSection({
  title,
  empty,
  rows,
  kind,
  entered,
  add,
}: {
  title: string;
  empty: string;
  rows: StylesModel["rounded"];
  kind: "radius" | "spacing";
  entered: boolean;
  add(token: string, value: string): void;
}) {
  return (
    <Section title={title} keys={rows.map((row) => row.token)} entered={entered}>
      {rows.length === 0 ? (
        <Empty>{empty}</Empty>
      ) : (
        <div
          className={cn(
            "gap-1 rounded-lg bg-well p-2",
            kind === "radius"
              ? "grid grid-cols-[repeat(auto-fill,minmax(140px,1fr))]"
              : "flex flex-col",
          )}
        >
          {rows.map((row) => (
            <Item
              key={row.token}
              itemKey={row.token}
              label={`Change ${row.token}, ${row.text}`}
              onActivate={() => add(row.token, row.text)}
            >
              {kind === "radius" ? (
                <span
                  aria-hidden
                  className="size-12 shrink-0 bg-control"
                  style={row.px === null ? undefined : { borderRadius: `${row.px}px` }}
                />
              ) : null}
              {/* Spacing: the label in a fixed column, then the bar, so every bar starts at one edge right of its label. */}
              <span className={cn("flex min-w-0 flex-col", kind === "spacing" && "w-44 shrink-0")}>
                <span className="min-w-0 truncate font-mono text-small text-primary">
                  {row.token}
                </span>{" "}
                <span className="min-w-0 truncate font-mono text-small text-secondary">
                  {row.text}
                </span>
              </span>
              {kind === "spacing" ? (
                <span aria-hidden className="flex h-8 min-w-0 flex-1 items-center overflow-hidden">
                  <span
                    className="h-2 shrink-0 rounded-pill bg-accent"
                    style={{ width: `${row.px ?? 0}px` }}
                  />
                </span>
              ) : null}
            </Item>
          ))}
        </div>
      )}
    </Section>
  );
}

const componentRefKey = (ref: StylesComponentRef) =>
  `componentRef:${ref.file}#${ref.exportName ?? ""}`;

function ComponentRefRow({
  refItem,
  showComponentName,
  componentCards,
  busy,
  onActivate,
}: {
  refItem: StylesComponentRef;
  showComponentName: boolean;
  componentCards?: StylesFrameProps["componentCards"];
  busy: boolean;
  onActivate(refItem: StylesComponentRef): void;
}) {
  const section = React.useContext(SectionContext);
  const itemKey = componentRefKey(refItem);
  const displayPath = refItem.exportName ? `${refItem.file}#${refItem.exportName}` : refItem.file;
  const displayName =
    showComponentName && refItem.componentName
      ? `${refItem.componentName} (${displayPath})`
      : displayPath;

  let trailing: React.ReactNode;
  if (refItem.status === "missing") {
    trailing = <span className="shrink-0 text-small text-tertiary">File not found</span>;
  } else if (refItem.status === "unreadable") {
    trailing = <span className="shrink-0 text-small text-tertiary">Can&apos;t read file</span>;
  } else {
    const existingIds = componentCards?.frameIds(refItem.file, refItem.exportName) ?? [];
    const label = existingIds.length > 0 ? "Focus cards" : "Show cards";
    trailing = section.entered ? (
      <Button
        size="small"
        variant="muted"
        className="nodrag nopan"
        data-styles-item=""
        tabIndex={section.stop === itemKey ? 0 : -1}
        onFocus={() => section.setStop(itemKey)}
        aria-disabled={busy || undefined}
        aria-label={`${label} for ${displayName}`}
        onPointerDown={(e) => e.stopPropagation()}
        onMouseDown={(e) => e.stopPropagation()}
        onClick={(e) => {
          e.stopPropagation();
          onActivate(refItem);
        }}
      >
        {label}
      </Button>
    ) : (
      <Button asChild size="small" variant="muted">
        <span>{label}</span>
      </Button>
    );
  }

  return (
    <div
      data-component-ref=""
      className="flex min-w-0 items-center justify-between gap-2 px-2 py-1"
    >
      <span className="flex min-w-0 flex-col">
        {showComponentName && refItem.componentName ? (
          <span className="min-w-0 truncate text-small font-medium text-primary">
            {refItem.componentName}
          </span>
        ) : null}
        <span className="min-w-0 truncate font-mono text-small text-secondary">{displayPath}</span>
      </span>
      {trailing}
    </div>
  );
}

function ComponentsSection({
  model,
  entered,
  add,
  componentCards,
  busyRefs,
  onActivateRef,
}: {
  model: StylesModel;
  entered: boolean;
  add(token: string, value: string): void;
  componentCards?: StylesFrameProps["componentCards"];
  busyRefs: ReadonlySet<string>;
  onActivateRef(refItem: StylesComponentRef): void;
}) {
  // Match refs whose componentName matches a YAML component group; keep the rest in a Component cards list.
  const refsByComponent = new Map<string, StylesComponentRef[]>();
  const componentLookup = new Map<string, string>();
  for (const component of model.components) {
    componentLookup.set(component.name.toLowerCase(), component.name);
  }
  const unmatchedRefs: StylesComponentRef[] = [];
  for (const refItem of model.componentRefs) {
    const matched = refItem.componentName
      ? componentLookup.get(refItem.componentName.toLowerCase())
      : undefined;
    if (matched) {
      const list = refsByComponent.get(matched) ?? [];
      list.push(refItem);
      refsByComponent.set(matched, list);
    } else {
      unmatchedRefs.push(refItem);
    }
  }

  // Exact DOM order of interactive items so ArrowUp/ArrowDown and single Tab stop match visual order (m3).
  const keys: string[] = [];
  for (const component of model.components) {
    for (const refItem of refsByComponent.get(component.name) ?? []) {
      if (refItem.status === "ok") keys.push(componentRefKey(refItem));
    }
    for (const property of component.properties) {
      keys.push(`components.${component.name}.${property.name}`);
    }
  }
  for (const refItem of unmatchedRefs) {
    if (refItem.status === "ok") keys.push(componentRefKey(refItem));
  }

  return (
    <Section title="Components" keys={keys} entered={entered}>
      {model.components.length === 0 && model.componentRefs.length === 0 ? (
        <Empty>No component tokens in DESIGN.md.</Empty>
      ) : (
        <>
          {model.components.map((component) => {
            const matchedRefs = refsByComponent.get(component.name) ?? [];
            return (
              <div key={component.name} className="flex flex-col gap-1">
                <h4 className="px-1 font-mono text-small text-tertiary">{component.name}</h4>
                {matchedRefs.length > 0 ? (
                  <div className="flex flex-col gap-1 rounded-lg bg-well p-1.5">
                    {matchedRefs.map((refItem) => (
                      <ComponentRefRow
                        key={componentRefKey(refItem)}
                        refItem={refItem}
                        showComponentName={false}
                        componentCards={componentCards}
                        busy={busyRefs.has(componentRefKey(refItem))}
                        onActivate={onActivateRef}
                      />
                    ))}
                  </div>
                ) : null}
                {component.properties.length === 0 ? (
                  matchedRefs.length === 0 ? (
                    <Empty>No properties.</Empty>
                  ) : null
                ) : (
                  <div className="flex flex-col gap-1 rounded-lg bg-well p-2">
                    {component.properties.map((property) => {
                      const token = `components.${component.name}.${property.name}`;
                      const unresolved = property.kind === "unresolved";
                      return (
                        <Item
                          key={token}
                          itemKey={token}
                          label={`Change ${token}, ${property.value}${unresolved ? ", not found" : ""}`}
                          onActivate={() => add(token, property.value)}
                        >
                          {property.hex ? (
                            <Swatch hex={property.hex} alpha={property.hex.length === 9} small />
                          ) : null}
                          <span className="min-w-0 flex-1 truncate font-mono text-small text-primary">
                            {property.name}
                          </span>{" "}
                          <span className="min-w-0 truncate font-mono text-small text-secondary">
                            {property.value}
                          </span>
                          {unresolved ? " " : null}
                          {unresolved ? (
                            <span className="shrink-0 text-small text-tertiary">not found</span>
                          ) : null}
                        </Item>
                      );
                    })}
                  </div>
                )}
              </div>
            );
          })}
          {unmatchedRefs.length > 0 ? (
            <div className="flex flex-col gap-1">
              <h4 className="px-1 text-small text-tertiary">Component cards</h4>
              <div className="flex flex-col gap-1 rounded-lg bg-well p-1.5">
                {unmatchedRefs.map((refItem) => (
                  <ComponentRefRow
                    key={componentRefKey(refItem)}
                    refItem={refItem}
                    showComponentName
                    componentCards={componentCards}
                    busy={busyRefs.has(componentRefKey(refItem))}
                    onActivate={onActivateRef}
                  />
                ))}
              </div>
            </div>
          ) : null}
        </>
      )}
    </Section>
  );
}

/** Prose blocks as text: paragraphs, and runs of list items as one list. */
function Prose({ blocks }: { blocks: readonly StylesProseBlock[] }) {
  const out: React.ReactNode[] = [];
  let list: string[] = [];
  const flush = (key: number) => {
    if (list.length === 0) return;
    const items = list;
    list = [];
    out.push(
      <ul key={`l${key}`} className="flex list-disc flex-col gap-1 pl-5">
        {items.map((text, index) => (
          <li key={index}>{text}</li>
        ))}
      </ul>,
    );
  };
  blocks.forEach((block, index) => {
    if (block.type === "li") {
      list.push(block.text);
      return;
    }
    flush(index);
    out.push(<p key={`p${index}`}>{block.text}</p>);
  });
  flush(blocks.length);
  return <div className="flex flex-col gap-2 text-regular text-primary">{out}</div>;
}

function GuidanceSection({ model }: { model: StylesModel }) {
  const { overview, dosAndDonts } = model.prose;
  return (
    <Section title="Guidance" keys={[]} entered={false}>
      {overview.length === 0 && dosAndDonts.length === 0 ? (
        <Empty>No Overview or Do&apos;s and Don&apos;ts in DESIGN.md.</Empty>
      ) : null}
      {overview.length > 0 ? (
        <div className="flex flex-col gap-1 rounded-lg bg-well p-3">
          <h4 className="text-small-strong text-secondary">Overview</h4>
          <Prose blocks={overview} />
        </div>
      ) : null}
      {dosAndDonts.length > 0 ? (
        <div className="flex flex-col gap-1 rounded-lg bg-well p-3">
          <h4 className="text-small-strong text-secondary">Do&apos;s and Don&apos;ts</h4>
          <Prose blocks={dosAndDonts} />
        </div>
      ) : null}
    </Section>
  );
}

const SEVERITY: Record<
  StylesModel["findings"][number]["severity"],
  { word: string; className: string }
> = {
  error: { word: "Error", className: "bg-status-red-surface text-status-red" },
  warning: { word: "Warning", className: "bg-status-warning-surface text-status-warning" },
  info: { word: "Info", className: "bg-status-accent-surface text-status-accent" },
};

function FindingsSection({ findings }: { findings: StylesModel["findings"] }) {
  return (
    <Section title="Findings" keys={[]} entered={false}>
      {findings.length === 0 ? (
        <Empty>No findings.</Empty>
      ) : (
        <ul className="flex flex-col rounded-lg bg-well">
          {findings.map((finding, index) => (
            <li key={index} className="group px-3">
              <div className="flex min-w-0 items-start gap-2 border-t border-separator py-2 group-first:border-t-0">
                {/* Severity in a soft fill and in words, never colour alone. */}
                <span
                  className={cn(
                    "shrink-0 rounded-[4px] px-1 text-mini",
                    SEVERITY[finding.severity].className,
                  )}
                >
                  {SEVERITY[finding.severity].word}
                </span>
                <span className="flex min-w-0 flex-col gap-0.5">
                  <span className="text-small text-primary">{finding.message}</span>
                  {finding.rule || finding.path ? (
                    <span className="flex flex-wrap gap-x-2 font-mono text-small text-tertiary">
                      {finding.rule ? <span>{finding.rule}</span> : null}
                      {finding.path ? <span>{finding.path}</span> : null}
                    </span>
                  ) : null}
                </span>
              </div>
            </li>
          ))}
        </ul>
      )}
    </Section>
  );
}

/** Below 25 % zoom: the section names and their counts only (S236). */
function SectionCounts({ model }: { model: StylesModel }) {
  const componentNames = new Set(model.components.map((component) => component.name.toLowerCase()));
  const unmatchedRefCount = model.componentRefs.filter(
    (refItem) => !refItem.componentName || !componentNames.has(refItem.componentName.toLowerCase()),
  ).length;
  const rows: [string, number][] = [
    ["Colors", colorCount(model)],
    ["Typography", model.type.length],
    ["Rounded", model.rounded.length],
    ["Spacing", model.spacing.length],
    ["Components", model.components.length + unmatchedRefCount],
    ["Guidance", model.prose.overview.length + model.prose.dosAndDonts.length],
    ["Findings", model.findings.length],
  ];
  return (
    <ul className="flex flex-col gap-2">
      {rows.map(([name, count]) => (
        <li
          key={name}
          className="flex items-baseline justify-between gap-4 text-heading1 text-primary"
        >
          <span>{name}</span>
          <span className="tabular-nums text-secondary">{count}</span>
        </li>
      ))}
    </ul>
  );
}

/** S239: the running app's root variables, as text and swatches; never applied, so nothing here sets a font. */
function LiveVariables({ snapshot }: { snapshot: CssVarSnapshot }) {
  if (
    snapshot.colors.length === 0 &&
    snapshot.lengths.length === 0 &&
    snapshot.fonts.length === 0 &&
    snapshot.other === 0
  ) {
    return <Empty>No CSS variables on this page.</Empty>;
  }
  return (
    <div className="flex flex-col gap-3">
      {snapshot.colors.length > 0 ? (
        <div className="grid grid-cols-[repeat(auto-fill,minmax(180px,1fr))] gap-1 rounded-lg bg-well p-2">
          {snapshot.colors.map((color) => (
            <div key={color.token} className="flex min-w-0 items-center gap-2 px-2 py-1.5">
              <Swatch hex={color.hex} alpha={color.alpha} />
              <ColorText color={color} />
            </div>
          ))}
        </div>
      ) : null}
      {snapshot.lengths.length > 0 ? (
        <ul className="flex flex-col rounded-lg bg-well px-3 py-1">
          {snapshot.lengths.map((length) => (
            <li
              key={`${length.class}\u0000${length.name}`}
              className="flex min-w-0 items-center justify-between gap-2 py-1 font-mono text-small"
            >
              <span className="min-w-0 truncate text-primary">{length.name}</span>
              <span className="shrink-0 text-secondary">{`${length.px}px`}</span>
            </li>
          ))}
        </ul>
      ) : null}
      {snapshot.fonts.length > 0 ? (
        <ul className="flex flex-col rounded-lg bg-well px-3 py-1">
          {snapshot.fonts.map((font) => (
            <li
              key={font.name}
              className="py-1 font-mono text-small text-primary"
            >{`${font.name}: ${font.text}`}</li>
          ))}
        </ul>
      ) : null}
      {snapshot.other > 0 ? (
        <p className="px-1 text-small text-tertiary">{`and ${snapshot.other} other ${snapshot.other === 1 ? "variable" : "variables"}`}</p>
      ) : null}
    </div>
  );
}

function MissingBody({
  reply,
  liveFrame,
  vars,
  entered,
  onDraft,
}: {
  reply: Extract<DesignSystemRead, { status: "ready" }>["reply"];
  liveFrame: StylesFrameProps["liveFrame"];
  vars: CssVarSnapshot | "loading" | null;
  entered: boolean;
  onDraft(target: string): void;
}) {
  // The draft's target is main's (S242); without one there's nothing to offer.
  const target = typeof reply.target === "string" && reply.target.length > 0 ? reply.target : null;
  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg bg-well p-3">
        <p className="text-regular text-primary">This app has no DESIGN.md yet.</p>
        {target === null ? null : entered ? (
          <Button size="small" variant="muted" data-styles-entry="" onClick={() => onDraft(target)}>
            Draft DESIGN.md
          </Button>
        ) : (
          // Like an item, it's a button only while the frame is entered (S242): drawn, but nothing can press it.
          <Button asChild size="small" variant="muted">
            <span>Draft DESIGN.md</span>
          </Button>
        )}
      </div>
      {liveFrame === null ? (
        <Empty>Start the app and show one of its pages to see its CSS variables.</Empty>
      ) : vars === "loading" ? (
        <FrameSkeleton title={`Reading ${liveFrame.title}'s CSS variables`} />
      ) : vars === null ? (
        <Empty>The app&apos;s CSS variables couldn&apos;t be read.</Empty>
      ) : (
        <LiveVariables snapshot={vars} />
      )}
    </div>
  );
}

/** The frame's More menu: Remove from canvas only (S236). */
function StylesMoreMenu({ frame, onRemove }: { frame: DesignFrame; onRemove(): void }) {
  const name = frame.title || "frame";
  const stop = (event: React.SyntheticEvent) => event.stopPropagation();
  return (
    <div className="flex items-center" onDoubleClick={stop} onPointerDown={stop}>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button
            iconOnly
            size="small"
            variant="transparent"
            aria-label={`More actions for ${name}`}
            title="More"
          >
            <Ellipsis aria-hidden />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" className="min-w-48">
          <DropdownMenuItem disabled={frame.locked === true} onSelect={onRemove}>
            Remove from canvas
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
    </div>
  );
}

export function StylesFrame({
  frame,
  chatId,
  workspaceId,
  selected,
  entered,
  zoomedOut,
  read,
  watchFailed,
  liveFrame,
  onEnter,
  onLeave,
  onRemove,
  titleSlot,
  measure,
  readVars = readLiveVars,
  componentCards,
  onRefreshRead,
}: StylesFrameProps) {
  const appRoot = frame.appRoot ?? ".";
  const label = frame.title || appRoot;
  const reply = read.status === "ready" ? read.reply : null;
  const model = React.useMemo(() => (reply ? stylesModel(reply) : null), [reply]);
  const missing = reply?.status === "missing";
  const vars = useLiveVars(missing && liveFrame ? liveFrame.frameId : null, readVars);
  const bodyRef = React.useRef<HTMLDivElement | null>(null);
  const busyRefsRef = React.useRef<Set<string>>(new Set());
  const [busyRefs, setBusyRefs] = React.useState<ReadonlySet<string>>(() => new Set());

  const [said, setSaid] = React.useState("");
  // The same words twice still change the live region, so a second refusal is heard.
  const announce = React.useCallback(
    (text: string) => setSaid((previous) => (previous === text ? `${text}\u00a0` : text)),
    [],
  );

  const activateRef = React.useCallback(
    (refItem: StylesComponentRef) => {
      const key = componentRefKey(refItem);
      if (busyRefsRef.current.has(key)) {
        announce("Already adding those cards.");
        return;
      }
      busyRefsRef.current.add(key);
      setBusyRefs(new Set(busyRefsRef.current));
      // Move focus to the frame node before leaving so unmounting the entered button never drops focus to <body>.
      bodyRef.current?.closest<HTMLElement>(".react-flow__node")?.focus({ preventScroll: true });
      onLeave();
      void Promise.resolve(componentCards?.activate(refItem.file, refItem.exportName)).finally(
        () => {
          busyRefsRef.current.delete(key);
          setBusyRefs(new Set(busyRefsRef.current));
          onRefreshRead?.();
        },
      );
    },
    [announce, componentCards, onLeave, onRefreshRead],
  );

  // The gesture's chat and workspace are the ones drawn now; the chip ticket is taken in `addChip`, before anything waits.
  const target: ChipTarget = { chatId, workspaceId, announce };
  const addToken = (token: string, value: string) => {
    if (reply?.status !== "ok" || typeof reply.path !== "string") return;
    addChip(target, {
      kind: "token",
      id: crypto.randomUUID(),
      appRoot,
      token,
      value,
      designMdPath: reply.path,
    });
  };
  const draft = (draftTarget: string) => {
    const added = addChip(target, {
      kind: "draft",
      id: crypto.randomUUID(),
      appRoot,
      target: draftTarget,
    });
    if (added !== "added" && added !== "already") return;
    // It doesn't send: the person finishes the message in the composer (S239).
    onLeave();
    focusRegionEntry("composer")?.focus();
  };

  // Entering moves focus to the first section's stop (S242) and refreshes DESIGN.md ref status (M6).
  const wasEntered = React.useRef(entered);
  React.useLayoutEffect(() => {
    const before = wasEntered.current;
    wasEntered.current = entered;
    if (!entered || before) return;
    onRefreshRead?.();
    const body = bodyRef.current;
    if (!body) return;
    const first = body.querySelector<HTMLElement>(
      '[data-styles-item][tabindex="0"], [data-styles-entry]',
    );
    (first ?? body).focus({ preventScroll: true });
  }, [entered, onRefreshRead]);

  const onKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if (!entered) return;
    if (event.key !== "Escape" || event.nativeEvent.isComposing) {
      // Entered, the frame's keys are its own (S319): a key without ⌘, Ctrl or ⌥ (Backspace, a letter, an
      // arrow, Enter) never reaches xyflow's node or the canvas's shortcuts, which would move, select
      // or delete the frame. Nothing is prevented, so Tab, Enter and Space keep their native work.
      if (!event.metaKey && !event.ctrlKey && !event.altKey) event.stopPropagation();
      return;
    }
    // The frame's own Esc leaves it, and focus goes to the frame's node so a second Esc reaches the canvas.
    event.preventDefault();
    event.stopPropagation();
    event.currentTarget.closest<HTMLElement>(".react-flow__node")?.focus({ preventScroll: true });
    onLeave();
  };

  let status: React.ReactNode = null;
  if (reply?.status === "missing") {
    status = liveFrame ? (
      <span className="truncate">{`From the running app's CSS variables (${liveFrame.title})`}</span>
    ) : null;
  } else if (reply) {
    const counts = reply.status === "ok" ? countWords(reply.summary) : null;
    const text = [typeof reply.path === "string" ? reply.path : null, counts]
      .filter(Boolean)
      .join(" · ");
    status = text ? <span className="truncate">{text}</span> : null;
  }

  let body: React.ReactNode;
  if (read.status === "loading") body = <FrameSkeleton title={label} />;
  else if (!reply || !model) body = <Empty>{CANT_SHOW}</Empty>;
  else if (reply.status === "ok") {
    body = zoomedOut ? (
      <SectionCounts model={model} />
    ) : (
      <>
        <ColorsSection model={model} entered={entered} add={addToken} />
        <TypeSection model={model} entered={entered} measure={measure} add={addToken} />
        <LengthSection
          title="Rounded"
          empty="No rounded tokens in DESIGN.md."
          rows={model.rounded}
          kind="radius"
          entered={entered}
          add={addToken}
        />
        <LengthSection
          title="Spacing"
          empty="No spacing tokens in DESIGN.md."
          rows={model.spacing}
          kind="spacing"
          entered={entered}
          add={addToken}
        />
        <ComponentsSection
          model={model}
          entered={entered}
          add={addToken}
          componentCards={componentCards}
          busyRefs={busyRefs}
          onActivateRef={activateRef}
        />
        <GuidanceSection model={model} />
        <FindingsSection findings={model.findings} />
      </>
    );
  } else if (reply.status === "missing") {
    body = (
      <MissingBody
        reply={reply}
        liveFrame={liveFrame}
        vars={vars}
        entered={entered}
        onDraft={draft}
      />
    );
  } else {
    body = (
      <>
        <p className="px-1 text-regular text-primary">
          {designMdStatusWords(reply.status) ?? CANT_SHOW}
        </p>
        {model.componentRefs.length > 0 && !zoomedOut ? (
          <ComponentsSection
            model={model}
            entered={entered}
            add={addToken}
            componentCards={componentCards}
            busyRefs={busyRefs}
            onActivateRef={activateRef}
          />
        ) : null}
        {model.findings.length > 0 && !zoomedOut ? (
          <FindingsSection findings={model.findings} />
        ) : null}
      </>
    );
  }

  return (
    <div className="h-full w-full" onDoubleClick={entered ? undefined : onEnter}>
      <CanvasNodeChrome
        title={label}
        titleSlot={titleSlot}
        selected={selected}
        flush
        status={status}
        toolbar={<StylesMoreMenu frame={frame} onRemove={onRemove} />}
      >
        {/* The body keeps the card's own surface, so a selection's tint stays on the header (as app and file frames do). */}
        <div className="relative h-full w-full overflow-hidden rounded-b-button bg-popover">
          <div
            ref={bodyRef}
            role="region"
            aria-label={`Styles for ${label}`}
            tabIndex={-1}
            onKeyDown={onKeyDown}
            // Not entered, the frame takes the click (select) and the drag (move); entered, the body takes the
            // pointer and the wheel (`nodrag`, `nowheel` are xyflow's opt-outs).
            className={cn(
              "flex h-full w-full flex-col gap-4 p-4 outline-none",
              entered && "nodrag nowheel",
            )}
            style={{
              overflowY: entered ? "auto" : "hidden",
              pointerEvents: entered ? undefined : "none",
            }}
          >
            {watchFailed ? <p className="px-1 text-small text-tertiary">{REOPEN}</p> : null}
            {body}
          </div>
        </div>
      </CanvasNodeChrome>
      <span role="status" aria-live="polite" className="sr-only">
        {said}
      </span>
    </div>
  );
}

const STYLES_MIN_BOX = designMinBox("styles");

export const StylesNode = React.memo(function StylesNode({
  id,
  data,
  selected,
}: NodeProps<DesignNode>) {
  const { chatId, workspaceId, activateComponentCards, enter, leave, remove } =
    useDesignNodeActions();
  const { designLive } = useAppCapabilities();
  const { frame } = data;
  const appRoot = frame.appRoot ?? ".";
  const [refreshTrigger, setRefreshTrigger] = React.useState(0);
  const onRefreshRead = React.useCallback(() => setRefreshTrigger((n) => n + 1), []);
  const read = useDesignSystemRead(chatId, workspaceId, appRoot, designLive, refreshTrigger);
  const zoomedOut = useStore((state) => (state.transform[2] || 1) < DESIGN_LIVE_MIN_ZOOM);
  const missing = read.status === "ready" && read.reply.status === "missing";
  // A frame stays live (drawn) while its app is stopped, so the variables come only from an app main says is running.
  const apps = useDesignAppsSnapshot(chatId, designLive);
  const running =
    apps?.apps.some((app) => app.appRoot === appRoot && app.phase === "running") === true;
  const componentCardFrameIds = useDesignNodeComponentCardFrameIds();
  const componentCards = React.useMemo(
    () =>
      componentCardFrameIds && activateComponentCards
        ? {
            frameIds: (file: string, exportName?: string) =>
              componentCardFrameIds(appRoot, file, exportName),
            activate: (file: string, exportName?: string) =>
              activateComponentCards(appRoot, file, exportName),
          }
        : undefined,
    [appRoot, componentCardFrameIds, activateComponentCards],
  );
  const entered = useDesignNodeEntered(id);
  const watchFailed = useDesignNodeStylesWatchFailed(appRoot);
  const liveFrame = useDesignNodeFirstLiveAppFrame(missing && running ? appRoot : null);
  return (
    <>
      <DesignNodeResizer
        selected={selected}
        minWidth={STYLES_MIN_BOX.w}
        minHeight={STYLES_MIN_BOX.h}
      />
      <StylesFrame
        frame={frame}
        chatId={chatId}
        workspaceId={workspaceId}
        selected={selected}
        entered={entered}
        zoomedOut={zoomedOut}
        read={read}
        watchFailed={watchFailed}
        liveFrame={liveFrame}
        onEnter={() => enter(id)}
        onLeave={() => leave(id)}
        onRemove={() => remove(id)}
        titleSlot={<FrameTitle frame={frame} />}
        componentCards={componentCards}
        onRefreshRead={onRefreshRead}
      />
    </>
  );
});
