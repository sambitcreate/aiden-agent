// Inspect (design mode v2 Phase 4a, S118–S122, S146, S148): a canvas tool
// that asks a live frame's page about the element under the pointer and
// shows what it reads, the source main resolved, and ways to hand the
// element to Aiden.
//
// The page runs first and can say anything (S11): its answers come through
// the frame's own listener and the probe (`frame-probe.ts`), are parsed by
// `parseInspectedElement`, and are shown as text. A path is shown only once
// main resolved it.

import { useStore, type Node } from "@xyflow/react";
import { ArrowDown, ArrowLeft, ArrowRight, ArrowUp, Copy } from "lucide-react";
import * as React from "react";
import { createPortal } from "react-dom";
import { Button, Popover, PopoverAnchor, PopoverContent, toast } from "../components/ui";
import { designCanvasApi } from "../lib/ipc";
import { cn } from "../lib/ui-utils";
import { APP_DEFAULT_VIEWPORT } from "../shared/design-canvas/app-frame";
import { elementChipLabel, type DesignElementChip } from "../shared/design-canvas/element-chips";
import {
  elementReference,
  type DesignInspectedElement,
  type InspectCommand,
  type InspectPx,
  type InspectReply,
  type InspectStep,
} from "../shared/design-canvas/inspect-values";
import type { DesignCanvas, DesignFrame } from "../shared/design-canvas/schema";
import type { DesignNode } from "./canvas-adapter-core";
import { addDesignElementChip } from "./element-chip-store";
import { frameProbe, onFrameEvent, requestFromFrame } from "./frame-probe";
import { rectOf } from "./frame-geometry";

/** How long a page has to answer before the popover says so (S148). */
export const INSPECT_REPLY_TIMEOUT_MS = 2000;

const NOT_LIVE = "This frame isn't live. Zoom in to 25% or more, or bring it into view.";
const NOT_RUNNING = "Start the app to inspect this frame.";
const NO_ANSWER = "The page didn't answer.";
const NO_SOURCE = "Source not found in the app's files.";
const STEP_ENDS: Record<InspectStep, string> = {
  parent: "No parent",
  child: "No children",
  previous: "No previous element",
  next: "No next element",
};
const STEP_KEYS: Record<string, InspectStep> = { ArrowUp: "parent", ArrowDown: "child", ArrowLeft: "previous", ArrowRight: "next" };
const STEPS: { step: InspectStep; label: string; key: string; Icon: typeof ArrowUp }[] = [
  { step: "parent", label: "Parent", key: "ArrowUp", Icon: ArrowUp },
  { step: "child", label: "First child", key: "ArrowDown", Icon: ArrowDown },
  { step: "previous", label: "Previous element", key: "ArrowLeft", Icon: ArrowLeft },
  { step: "next", label: "Next element", key: "ArrowRight", Icon: ArrowRight },
];

export type ResolvedSource = { path: string; line?: number };

/** What the popover shows. `source` is undefined while main is asked, null when it couldn't be named. */
type Inspector = {
  frameId: string;
  notLive?: string;
  element: DesignInspectedElement | null;
  source?: ResolvedSource | null;
  pending: boolean;
  error: boolean;
};

type CloseReason = "comment" | "plain";
/** What the popover asks a page; the request id is added per request. */
type InspectAsk = { type: "inspect-at"; x: number; y: number } | { type: "inspect-root" } | { type: "inspect-step"; step: InspectStep };

function notLiveText(frame: DesignFrame, live: ReadonlySet<string>): string {
  // An app frame in the live set with no page on it is a stopped app.
  return frame.kind === "app" && live.has(frame.id) ? NOT_RUNNING : NOT_LIVE;
}

export type DesignInspectInput = {
  chatId: string;
  workspaceId: string;
  doc: DesignCanvas;
  wrapper: React.RefObject<HTMLDivElement | null>;
  live: ReadonlySet<string>;
  /** Comment on this element: the canvas switches to the Comment tool with a draft on it (S125). */
  onComment(frameId: string, element: DesignInspectedElement): void;
  /** Puts focus back on the canvas region (S148). */
  focusCanvas(options: { onlyIfLost: true; from: HTMLElement | null }): void;
};

function nextFrame(): Promise<void> {
  return new Promise((resolve) => requestAnimationFrame(() => resolve()));
}

function inspectable(frame: DesignFrame | undefined): frame is DesignFrame & { kind: "app" | "file" } {
  return frame?.kind === "app" || frame?.kind === "file";
}

export function sourceText(source: ResolvedSource | null | undefined): string | undefined {
  return source ? (source.line !== undefined ? `${source.path}:${source.line}` : source.path) : undefined;
}

/** The popover's name for an element: its component, else its tag. */
export function inspectedLabel(element: DesignInspectedElement): string {
  return element.source?.component ?? element.tag;
}

function chipOf(frame: DesignFrame, element: DesignInspectedElement, source: ResolvedSource | null | undefined): DesignElementChip {
  const chip: DesignElementChip = {
    id: crypto.randomUUID(),
    frameId: frame.id,
    frameTitle: frame.title,
    frameKind: frame.kind === "app" ? "app" : "file",
    look: (frame.kind === "app" ? frame.colorScheme === "dark" : frame.dark === true) ? "dark" : "light",
    owners: element.source?.owners ?? [],
    selector: element.selector,
    tag: element.tag,
    text: element.text,
  };
  if (frame.kind === "app") {
    chip.route = frame.route ?? "/";
    chip.viewport = { ...(frame.viewport ?? APP_DEFAULT_VIEWPORT) };
  } else {
    if (frame.path !== undefined) chip.file = frame.path;
    if (frame.designWidth !== undefined) chip.designWidth = frame.designWidth;
  }
  if (element.source?.component) chip.component = element.source.component;
  const resolved = sourceText(source);
  if (resolved) chip.source = resolved;
  return chip;
}

export function useDesignInspect({ chatId, workspaceId, doc, wrapper, live, onComment, focusCanvas }: DesignInspectInput) {
  const [active, setActiveState] = React.useState(false);
  const [inspector, setInspectorState] = React.useState<Inspector | null>(null);
  const [announcement, setAnnouncement] = React.useState("");
  const [capturing, setCapturing] = React.useState(false);
  const [tick, setTick] = React.useState(0);
  // Read synchronously by late answers: state lags a render behind.
  const inspectorRef = React.useRef<Inspector | null>(null);
  const closeReason = React.useRef<CloseReason>("plain");
  const current = React.useRef<string | null>(null);
  const retry = React.useRef<(() => void) | null>(null);
  const sources = React.useRef(new Map<string, Promise<ResolvedSource | null>>());
  const docRef = React.useRef(doc);
  const liveRef = React.useRef(live);
  React.useLayoutEffect(() => {
    docRef.current = doc;
    liveRef.current = live;
  });

  const setInspector = React.useCallback((next: Inspector | null | ((previous: Inspector | null) => Inspector | null)) => {
    const value = typeof next === "function" ? next(inspectorRef.current) : next;
    inspectorRef.current = value;
    setInspectorState(value);
  }, []);
  const announce = React.useCallback((text: string) => {
    // The same words twice are still said twice.
    setAnnouncement((previous) => (previous === text ? `${text}\u00a0` : text));
  }, []);

  const hovered = React.useRef<string | null>(null);
  const hoverFrame = React.useRef<number | null>(null);
  const clearHover = React.useCallback(() => {
    if (hoverFrame.current !== null) cancelAnimationFrame(hoverFrame.current);
    hoverFrame.current = null;
    if (hovered.current === null) return;
    frameProbe(hovered.current)?.post({ type: "hover-at", clear: true });
    hovered.current = null;
  }, []);

  const close = React.useCallback(
    (reason: CloseReason = "plain") => {
      const open = inspectorRef.current;
      if (!open) return;
      closeReason.current = reason;
      current.current = null;
      retry.current = null;
      frameProbe(open.frameId)?.post({ type: "inspect-clear" });
      setInspector(null);
    },
    [setInspector],
  );

  const setActive = React.useCallback(
    (next: boolean) => {
      setActiveState(next);
      if (!next) {
        close();
        clearHover();
      }
    },
    [close, clearHover],
  );

  /** Main's name for the element's source, cached per frame, page and path until the page changes (S120). */
  const resolveSource = React.useCallback(
    (frameId: string, element: DesignInspectedElement): Promise<ResolvedSource | null> => {
      const source = element.source;
      if (!source?.path) return Promise.resolve(null);
      const pageKey = frameProbe(frameId)?.pageKey ?? "";
      const key = [frameId, pageKey, source.path, source.line ?? "", source.base ?? ""].join("\n");
      let answer = sources.current.get(key);
      if (!answer) {
        answer = designCanvasApi
          .designElementSource(chatId, {
            frameId,
            path: source.path,
            ...(source.line !== undefined ? { line: source.line } : {}),
            ...(source.base ? { base: source.base } : {}),
          })
          .then(
            (result) => (result && "path" in result ? result : null),
            () => null,
          );
        sources.current.set(key, answer);
      }
      return answer;
    },
    [chatId],
  );

  /** Asks the page and shows its answer, or says it didn't answer, keeping the element shown. */
  const run = React.useCallback(
    (frameId: string, command: InspectAsk) => {
      const requestId = crypto.randomUUID();
      current.current = requestId;
      retry.current = () => run(frameId, command);
      setInspector((previous) => (previous?.frameId === frameId ? { ...previous, pending: true, error: false } : previous));
      void requestFromFrame<InspectReply>(frameId, { ...command, requestId } as InspectCommand & { requestId: string }, INSPECT_REPLY_TIMEOUT_MS).then(
        (reply) => {
          if (current.current !== requestId || inspectorRef.current?.frameId !== frameId) return;
          if (!reply || reply.type !== "inspected") {
            setInspector((previous) => (previous ? { ...previous, pending: false, error: true } : previous));
            announce(NO_ANSWER);
            return;
          }
          const element = reply.element;
          if (!element) {
            if (inspectorRef.current.element) {
              setInspector((previous) => (previous ? { ...previous, pending: false } : previous));
            } else {
              close();
              announce("Nothing to inspect there.");
            }
            return;
          }
          setInspector({ frameId, element, source: element.source?.path ? undefined : null, pending: false, error: false });
          announce(`Inspecting ${inspectedLabel(element)}`);
          if (!element.source?.path) return;
          void resolveSource(frameId, element).then((source) => {
            if (current.current !== requestId || inspectorRef.current?.element !== element) return;
            setInspector((previous) => (previous ? { ...previous, source } : previous));
          });
        },
      );
    },
    [announce, close, resolveSource, setInspector],
  );

  const openOn = React.useCallback(
    (frame: DesignFrame, command: InspectAsk) => {
      if (!liveRef.current.has(frame.id) || !frameProbe(frame.id)) {
        current.current = null;
        setInspector({ frameId: frame.id, notLive: notLiveText(frame, liveRef.current), element: null, pending: false, error: false });
        return;
      }
      if (inspectorRef.current && inspectorRef.current.frameId !== frame.id) frameProbe(inspectorRef.current.frameId)?.post({ type: "inspect-clear" });
      setInspector((previous) =>
        previous?.frameId === frame.id && !previous.notLive ? { ...previous, pending: true, error: false } : { frameId: frame.id, element: null, pending: true, error: false },
      );
      run(frame.id, command);
    },
    [run, setInspector],
  );

  // ── Handing the element to Aiden ──
  const crop = async (frameId: string, element: DesignInspectedElement): Promise<string | undefined> => {
    const region = wrapper.current?.getBoundingClientRect();
    if (!region || region.width < 1 || region.height < 1 || document.visibilityState === "hidden") return undefined;
    setCapturing(true);
    try {
      await nextFrame();
      await nextFrame();
      const rect = frameProbe(frameId)?.screenRect(element.rect);
      if (!rect) return undefined;
      const pad = 8;
      const x = Math.max(region.left, rect.left - pad);
      const y = Math.max(region.top, rect.top - pad);
      const width = Math.min(region.right, rect.right + pad) - x;
      const height = Math.min(region.bottom, rect.bottom + pad) - y;
      if (width < 4 || height < 4) return undefined;
      const shot = await designCanvasApi.captureDesignFrame({ x, y, width, height });
      return "dataUrl" in shot ? shot.dataUrl : undefined;
    } catch {
      return undefined;
    } finally {
      setCapturing(false);
    }
  };
  const cropRef = React.useRef(crop);
  cropRef.current = crop;

  const addChip = React.useCallback(
    async (frameId: string, element: DesignInspectedElement, source: ResolvedSource | null | undefined) => {
      const frame = docRef.current.frames.find((entry) => entry.id === frameId);
      if (!frame) return;
      const resolved = source === undefined ? await resolveSource(frameId, element) : source;
      const chip = chipOf(frame, element, resolved);
      const picture = await cropRef.current(frameId, element);
      const added = addDesignElementChip(chatId, workspaceId, chip, picture);
      const label = elementChipLabel(chip);
      announce(
        added === "added"
          ? `Added ${label} to your message`
          : added === "already"
            ? "Already in your message"
            : "Your message already has 8 elements. Remove one to add another.",
      );
    },
    [announce, chatId, resolveSource, workspaceId],
  );

  // ── Pointer and keys on the canvas ──
  const onNodeClick = (event: React.MouseEvent, node: Node): boolean => {
    if (!active) return false;
    const frame = (node as DesignNode).data.frame;
    if (!inspectable(frame)) {
      close();
      return true;
    }
    const probe = liveRef.current.has(frame.id) ? frameProbe(frame.id) : null;
    const point = probe?.pagePoint(event.clientX, event.clientY) ?? null;
    if (event.shiftKey) {
      // ⇧-click: a chip at once, with no popover (S122).
      if (!probe || !point) {
        announce(notLiveText(frame, liveRef.current));
        return true;
      }
      void requestFromFrame<InspectReply>(frame.id, { type: "inspect-at", requestId: crypto.randomUUID(), x: point[0], y: point[1] }, INSPECT_REPLY_TIMEOUT_MS).then((reply) => {
        if (reply?.type === "inspected" && reply.element) void addChip(frame.id, reply.element, undefined);
        else announce(NO_ANSWER);
      });
      return true;
    }
    if (probe && !point) return true;
    openOn(frame, point ? { type: "inspect-at", x: point[0], y: point[1] } : { type: "inspect-root" });
    return true;
  };

  const onPaneClick = (): boolean => {
    if (!active) return false;
    close();
    return true;
  };

  const onNodeMouseMove = (event: React.MouseEvent, node: Node) => {
    if (!active) return;
    const frame = (node as DesignNode).data.frame;
    const probe = inspectable(frame) && liveRef.current.has(frame.id) ? frameProbe(frame.id) : null;
    if (!probe) {
      clearHover();
      return;
    }
    const { clientX, clientY } = event;
    if (hoverFrame.current !== null) cancelAnimationFrame(hoverFrame.current);
    hoverFrame.current = requestAnimationFrame(() => {
      hoverFrame.current = null;
      const point = probe.pagePoint(clientX, clientY);
      if (hovered.current !== null && hovered.current !== probe.frameId) {
        frameProbe(hovered.current)?.post({ type: "hover-at", clear: true });
      }
      hovered.current = probe.frameId;
      if (point) probe.post({ type: "hover-at", x: point[0], y: point[1] });
      else probe.post({ type: "hover-at", clear: true });
    });
  };
  React.useEffect(() => () => clearHover(), [clearHover]);

  /** Enter while inspecting (S146): one selected frame inspects its first element, or says why it can't. */
  const enter = (selection: ReadonlySet<string>): true => {
    if (selection.size !== 1) return true;
    const [id] = selection;
    const frame = docRef.current.frames.find((entry) => entry.id === id);
    if (inspectable(frame)) openOn(frame, { type: "inspect-root" });
    return true;
  };

  const escape = (): boolean => {
    if (inspectorRef.current) {
      close();
      return true;
    }
    if (active) {
      setActive(false);
      return true;
    }
    return false;
  };

  const step = (direction: InspectStep) => {
    const open = inspectorRef.current;
    if (!open?.element) return;
    if (!open.element.steps?.[direction]) {
      announce(STEP_ENDS[direction]);
      return;
    }
    run(open.frameId, { type: "inspect-step", step: direction });
  };

  // The page went away under the popover: a reload, or the frame left.
  const openFrameId = inspector?.frameId ?? null;
  React.useEffect(() => {
    if (openFrameId === null) return;
    return onFrameEvent(openFrameId, (event) => {
      if (event.type === "ready") close();
      else if (event.type === "scroll") setTick((value) => value + 1);
    });
  }, [openFrameId, close]);
  React.useEffect(() => {
    if (openFrameId !== null && !doc.frames.some((frame) => frame.id === openFrameId)) close();
  }, [doc, openFrameId, close]);

  const layer = (
    <InspectLayer
      inspector={inspector}
      doc={doc}
      tick={tick}
      wrapper={wrapper}
      capturing={capturing}
      announcement={announcement}
      onClose={() => close()}
      onCloseAutoFocus={(from) => {
        const reason = closeReason.current;
        closeReason.current = "plain";
        if (reason !== "comment") focusCanvas({ onlyIfLost: true, from });
      }}
      onStep={step}
      onRetry={() => retry.current?.()}
      onAsk={() => {
        const open = inspectorRef.current;
        if (open?.element) void addChip(open.frameId, open.element, open.source);
      }}
      onComment={() => {
        const open = inspectorRef.current;
        if (!open?.element) return;
        const { frameId, element } = open;
        close("comment");
        onComment(frameId, element);
      }}
      onCopy={(text, what) => {
        void navigator.clipboard?.writeText(text).then(
          () => announce(`Copied ${what}`),
          () => toast.error("Couldn't copy that."),
        );
      }}
    />
  );

  return { active, setActive, open: inspector !== null, onNodeClick, onPaneClick, onNodeMouseMove, onNodeMouseLeave: clearHover, enter, escape, layer };
}

// ── The popover ──

function px(value: InspectPx | "normal"): string {
  if (value === "normal") return "normal";
  return value === null ? "—" : `${Math.round(value * 100) / 100}px`;
}

function sides(values: readonly InspectPx[]): string {
  return values.every((value) => value === values[0]) ? px(values[0]!) : values.map((value) => (value === null ? "—" : `${Math.round(value)}`)).join(" ");
}

function Row({ name, children }: { name: string; children: React.ReactNode }) {
  return (
    <>
      <dt className="text-small text-secondary">{name}</dt>
      <dd className="min-w-0 truncate font-mono text-small text-primary">{children}</dd>
    </>
  );
}

function Colour({ value, other }: { value: string | null; other?: boolean }) {
  if (other) return <span className="font-sans text-secondary">Other colour space</span>;
  if (value === null) return <>—</>;
  return (
    <span className="inline-flex items-center gap-1.5">
      {/* The swatch is the colour itself, a data encoding, not decoration. */}
      <span aria-hidden className="inline-block size-3 shrink-0 rounded-[3px] shadow-control" style={{ background: value }} />
      {value}
    </span>
  );
}

function InspectLayer({
  inspector,
  doc,
  tick,
  wrapper,
  capturing,
  announcement,
  onClose,
  onCloseAutoFocus,
  onStep,
  onRetry,
  onAsk,
  onComment,
  onCopy,
}: {
  inspector: Inspector | null;
  doc: DesignCanvas;
  tick: number;
  wrapper: React.RefObject<HTMLDivElement | null>;
  capturing: boolean;
  announcement: string;
  onClose(): void;
  onCloseAutoFocus(from: HTMLElement | null): void;
  onStep(step: InspectStep): void;
  onRetry(): void;
  onAsk(): void;
  onComment(): void;
  onCopy(text: string, what: string): void;
}) {
  // Re-placed on every pan and zoom.
  const transform = useStore((state) => state.transform);
  const contentRef = React.useRef<HTMLDivElement | null>(null);
  const summaryRef = React.useRef<HTMLHeadingElement | null>(null);
  const frame = inspector ? doc.frames.find((entry) => entry.id === inspector.frameId) : undefined;
  const element = inspector?.element ?? null;

  /** The element's box on screen, or the frame's when there is no element yet. */
  const anchorRect = React.useCallback((): DOMRect | null => {
    if (!inspector) return null;
    if (element) {
      const rect = frameProbe(inspector.frameId)?.screenRect(element.rect);
      if (rect) return rect;
    }
    const node = Array.from(wrapper.current?.querySelectorAll<HTMLElement>(".react-flow__node") ?? []).find((entry) => entry.dataset.id === inspector.frameId);
    return node?.getBoundingClientRect() ?? null;
  }, [inspector, element, wrapper]);
  const virtualRef = React.useMemo(
    () => ({ current: { getBoundingClientRect: () => anchorRect() ?? rectOf(0, 0, 0, 0) } }),
    // A new reference re-places the popover: tick, transform and doc move the anchor.
    [anchorRect, tick, transform, doc],
  );

  const outline = element && !capturing ? anchorRect() : null;
  const region = wrapper.current?.getBoundingClientRect();
  const clipped =
    outline && region
      ? {
          left: Math.max(outline.left, region.left),
          top: Math.max(outline.top, region.top),
          right: Math.min(outline.right, region.right),
          bottom: Math.min(outline.bottom, region.bottom),
        }
      : null;

  const label = element ? inspectedLabel(element) : (frame?.title ?? "Frame");
  const source = sourceText(inspector?.source);
  const values = element?.values;
  const owners = element?.source?.owners ?? [];
  const reference =
    element && frame
      ? elementReference({
          ...(element.source?.component ? { component: element.source.component } : {}),
          ...(source ? { source } : {}),
          selector: element.selector,
          place: frame.kind === "app" ? (frame.route ?? "/") : (frame.path ?? frame.title),
          ...(frame.kind === "app" ? { viewport: frame.viewport ?? APP_DEFAULT_VIEWPORT } : {}),
        })
      : "";

  return (
    <>
      <span className="sr-only" role="status" aria-live="polite">
        {announcement}
      </span>
      {clipped && clipped.right > clipped.left && clipped.bottom > clipped.top
        ? createPortal(
            <div
              aria-hidden
              data-design-inspect-outline=""
              className="pointer-events-none fixed z-40 rounded-[2px] ring-2 ring-focus-ring"
              style={{ left: clipped.left, top: clipped.top, width: clipped.right - clipped.left, height: clipped.bottom - clipped.top }}
            />,
            document.body,
          )
        : null}
      <Popover open={inspector !== null} onOpenChange={(open) => (open ? undefined : onClose())} modal={false}>
        <PopoverAnchor virtualRef={virtualRef} />
        {inspector ? (
          <PopoverContent
            ref={contentRef}
            role="dialog"
            aria-label={`Inspector, ${label}`}
            side="right"
            align="start"
            collisionPadding={12}
            className={cn("nodrag nopan nowheel flex max-h-[min(36rem,80vh)] w-80 flex-col gap-2 overflow-y-auto p-3", capturing && "invisible")}
            onOpenAutoFocus={(event) => {
              event.preventDefault();
              summaryRef.current?.focus({ preventScroll: true });
            }}
            onCloseAutoFocus={(event) => {
              event.preventDefault();
              onCloseAutoFocus((event.currentTarget as HTMLElement | null) ?? contentRef.current);
            }}
            onInteractOutside={(event) => {
              // A click on the canvas inspects again or closes it itself.
              const target = event.target as Element | null;
              if (target?.closest?.(".react-flow__renderer") && wrapper.current?.contains(target)) event.preventDefault();
            }}
            onKeyDown={(event) => {
              const direction = STEP_KEYS[event.key];
              if (!direction || event.altKey || event.metaKey || event.ctrlKey || event.shiftKey) return;
              event.preventDefault();
              event.stopPropagation();
              onStep(direction);
            }}
          >
            <h2 ref={summaryRef} tabIndex={-1} className="flex min-w-0 flex-col gap-0.5 rounded-control outline-none focus-visible:ring-2 focus-visible:ring-focus-ring">
              <span className="truncate text-strong text-primary">{inspector.notLive ? frame?.title : element ? label : "Inspecting…"}</span>
              {element && element.source?.component && element.source.component !== element.tag ? (
                <span className="truncate font-mono text-small text-secondary">{element.tag}</span>
              ) : null}
            </h2>
            {inspector.notLive ? <p className="text-regular text-secondary">{inspector.notLive}</p> : null}
            {!inspector.notLive && !element && inspector.pending ? (
              <div aria-hidden className="flex flex-col gap-1.5">
                <div className="h-3 w-3/4 animate-pulse rounded-control bg-control motion-reduce:animate-none" />
                <div className="h-3 w-1/2 animate-pulse rounded-control bg-control motion-reduce:animate-none" />
              </div>
            ) : null}
            {element ? (
              <>
                {element.source?.path || element.source?.component ? (
                  <div className="flex min-w-0 flex-col gap-0.5">
                    {source ? (
                      <Button variant="transparent" size="small" className="-mx-2 justify-start font-mono" title="Copy" onClick={() => onCopy(source, source)}>
                        <span className="min-w-0 truncate">{source}</span>
                        <Copy aria-hidden className="text-secondary" />
                      </Button>
                    ) : inspector.source === null ? (
                      <span className="text-small text-secondary">{NO_SOURCE}</span>
                    ) : (
                      <span className="text-small text-tertiary">Finding the source…</span>
                    )}
                    {owners.length > 0 ? <span className="truncate text-small text-secondary">in {owners.join(" › ")}</span> : null}
                  </div>
                ) : null}
                {element.crumbs.length > 0 ? (
                  <ol aria-label="Breadcrumb" className="flex min-w-0 flex-wrap gap-x-1 text-small text-tertiary">
                    {element.crumbs.map((crumb, index) => (
                      <li key={`${index}-${crumb}`} className="max-w-full truncate font-mono">
                        {index > 0 ? <span aria-hidden>› </span> : null}
                        {crumb}
                      </li>
                    ))}
                  </ol>
                ) : null}
                {values ? (
                  <dl className="grid grid-cols-[6.5rem_minmax(0,1fr)] gap-x-2 gap-y-1">
                    <Row name="Size">{`${Math.round(values.size.width)} × ${Math.round(values.size.height)}`}</Row>
                    <Row name="Font">{values.font.family ?? "—"}</Row>
                    <Row name="Text">{`${px(values.font.size)} · ${values.font.weight ?? "—"}`}</Row>
                    <Row name="Line height">{px(values.font.lineHeight)}</Row>
                    <Row name="Letter spacing">{px(values.font.tracking)}</Row>
                    <Row name="Padding">{sides(values.box.padding)}</Row>
                    <Row name="Display">{values.box.display ?? "—"}</Row>
                    <Row name="Gap">{`${px(values.box.gap.row)} ${px(values.box.gap.column)}`}</Row>
                    <Row name="Align">{`${values.box.align ?? "—"} · ${values.box.justify ?? "—"}`}</Row>
                    <Row name="Radius">{sides(values.radius)}</Row>
                    <Row name="Colour">
                      <Colour value={values.color} other={values.otherSpace?.color} />
                    </Row>
                    <Row name="Background">
                      <Colour value={values.background} other={values.otherSpace?.background} />
                    </Row>
                  </dl>
                ) : null}
              </>
            ) : null}
            {inspector.error ? (
              <div className="flex items-center gap-2 rounded-control bg-status-warning-surface px-2 py-1.5">
                <span className="min-w-0 flex-1 text-small text-primary">{NO_ANSWER}</span>
                <Button variant="muted" size="small" onClick={onRetry}>
                  Try again
                </Button>
              </div>
            ) : null}
            {element ? (
              <>
                <div role="group" aria-label="Step" className="flex items-center gap-0.5">
                  {STEPS.map(({ step, label: name, key, Icon }) => {
                    const can = element.steps?.[step] === true;
                    return (
                      <Button
                        key={step}
                        variant="transparent"
                        size="small"
                        iconOnly
                        aria-label={name}
                        title={name}
                        aria-keyshortcuts={key}
                        aria-disabled={can ? undefined : "true"}
                        className={cn(!can && "opacity-50")}
                        onClick={() => onStep(step)}
                      >
                        <Icon />
                      </Button>
                    );
                  })}
                </div>
                <div className="flex flex-wrap items-center gap-1">
                  <Button variant="accent" size="small" onClick={onAsk}>
                    Ask Aiden
                  </Button>
                  <Button variant="muted" size="small" onClick={onComment}>
                    Comment
                  </Button>
                  <Button variant="muted" size="small" onClick={() => onCopy(reference, "the reference")}>
                    Copy reference
                  </Button>
                </div>
              </>
            ) : null}
          </PopoverContent>
        ) : null}
      </Popover>
    </>
  );
}
