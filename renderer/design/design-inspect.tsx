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
import { ArrowDown, ArrowLeft, ArrowRight, ArrowUp, Copy, Pin } from "lucide-react";
import * as React from "react";
import { createPortal } from "react-dom";
import { Button, Popover, PopoverAnchor, PopoverContent, toast } from "../components/ui";
import { Tooltip } from "../components/ui-primitives";
import { designCanvasApi } from "../lib/ipc-design";
import { cn } from "../lib/ui-utils";
import { APP_DEFAULT_VIEWPORT } from "../shared/design-canvas/app-frame";
import { elementChipLabel, type DesignElementChip } from "../shared/design-canvas/element-chips";
import {
  elementReference,
  measureGaps,
  toParentGaps,
  type DesignElementBrief,
  type DesignGaps,
  type DesignInspectedElement,
  type InspectCommand,
  type InspectPx,
  type InspectReply,
  type InspectStep,
} from "../shared/design-canvas/inspect-values";
import type { DesignCanvas, DesignFrame, DesignRect } from "../shared/design-canvas/schema";
import {
  judgeInspectValues,
  offScaleDescription,
  tokenSourcesLine,
  type InspectRowJudgement,
} from "../shared/design-canvas/design-tokens";
import { designMdNote, useFrameTokenSet, type FrameTokenState } from "./app-tokens";
import type { DesignMeasureInput, KeepMeasureResult } from "../shared/design-canvas/measures";
import { isEditableTarget } from "../canvas/canvas-keys";
import { hasOpenLayer } from "../lib/layer-stack";
import type { DesignNode } from "./canvas-adapter-core";
import {
  addDesignElementChip,
  designElementChipRoom,
  designElementChipTicket,
  type DesignElementChipTicket,
} from "./element-chip-store";
import { startAppTextEdit } from "./app-text-edits";
import {
  frameProbe,
  onAnyFrameEvent,
  onFrameEvent,
  onFrameProbeGone,
  requestFromFrame,
} from "./frame-probe";
import { clipSegment, measureSegments } from "./measure-geometry";
import { rectOf } from "./frame-geometry";

/** How long a page has to answer before the popover says so (S148). */
export const INSPECT_REPLY_TIMEOUT_MS = 2000;

const NOTHING_THERE = "Nothing to inspect there.";
const FULL_MESSAGE = "Your message already has 8 elements. Remove one to add another.";
const NOT_LIVE = "This frame isn't live. Zoom in to 25% or more, or bring it into view.";
const NOT_RUNNING = "Start the app to inspect this frame.";
const NO_ANSWER = "The page didn't answer.";
const NO_SOURCE = "Source not found in the app's files.";
// 4c (S197): what keeping a measurement says.
const KEEP_HINT = "Hold ⌥ over another element to measure it first.";
const KEPT: Record<KeepMeasureResult, string> = {
  kept: "Kept the measurement",
  already: "That measurement is already kept",
  "full-frame": "This frame has 20 measurements. Remove one first.",
  "full-page": "This page has 100 measurements. Remove one first.",
  gone: "That frame can't keep measurements now.",
};
const STEP_ENDS: Record<InspectStep, string> = {
  parent: "No parent",
  child: "No children",
  previous: "No previous element",
  next: "No next element",
};
const STEP_KEYS: Record<string, InspectStep> = {
  ArrowUp: "parent",
  ArrowDown: "child",
  ArrowLeft: "previous",
  ArrowRight: "next",
};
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

/** `edit` (S171): Edit text took over, so the page keeps its selection and focus goes to the frame. */
type CloseReason = "comment" | "edit" | "plain";
/** A chip add's ticket, taken at the gesture; `stale` once a clear or workspace move overtook it. */
type ChipGesture = {
  chatId: string;
  workspaceId: string;
  ticket: DesignElementChipTicket;
  stale(): boolean;
};
/** What ⌥ measures from the selected element (S121), in the page's document px. */
type Measure = {
  frameId: string;
  target: DesignRect;
  gaps: DesignGaps;
  contains: boolean;
  element?: DesignElementBrief;
};
/** What the popover asks a page; the request id is added per request. */
type InspectAsk =
  | { type: "inspect-at"; x: number; y: number }
  | { type: "inspect-root" }
  | { type: "inspect-step"; step: InspectStep };

function notLiveText(frame: DesignFrame, live: ReadonlySet<string>): string {
  // An app or component frame in the live set with no page on it is a stopped server.
  return (frame.kind === "app" || frame.kind === "component") && live.has(frame.id)
    ? NOT_RUNNING
    : NOT_LIVE;
}

export type DesignInspectInput = {
  chatId: string;
  workspaceId: string;
  /** The canvas is hidden behind the stacked Chat pane: nothing of Inspect may show over Chat. */
  hidden?: boolean;
  doc: DesignCanvas;
  wrapper: React.RefObject<HTMLDivElement | null>;
  live: ReadonlySet<string>;
  /** Comment on this element: the canvas switches to the Comment tool with a draft on it (S125). */
  /** `source` is main's name for the element's file, when it resolved. */
  onComment(frameId: string, element: DesignInspectedElement, source: ResolvedSource | null): void;
  /** Puts focus back on the canvas region (S148). */
  focusCanvas(options: { onlyIfLost: true; from: HTMLElement | null }): void;
  /** 4b (S171): Edit text enters this app frame; the edit's end leaves it through `leaveFrame`. Left out, no Edit text. */
  onEditText?(frameId: string): void;
  leaveFrame?(frameId: string): void;
  /** 4c (S197): keeps a measurement on its frame and says how it went. Left out, no ⌥S and no Keep. */
  onKeepMeasure?(frameId: string, input: DesignMeasureInput): KeepMeasureResult;
  /** 5a (S221): the live design flag; on, an app frame's values gain token names and Off scale labels. */
  designLive?: boolean;
};

function nextFrame(): Promise<void> {
  return new Promise((resolve) => requestAnimationFrame(() => resolve()));
}

function inspectable(
  frame: DesignFrame | undefined,
): frame is DesignFrame & { kind: "app" | "component" | "file" } {
  return frame?.kind === "app" || frame?.kind === "component" || frame?.kind === "file";
}

export function sourceText(source: ResolvedSource | null | undefined): string | undefined {
  return source
    ? source.line !== undefined
      ? `${source.path}:${source.line}`
      : source.path
    : undefined;
}

/** The popover's name for an element: its component, else its tag. */
export function inspectedLabel(element: DesignInspectedElement): string {
  return element.source?.component ?? element.tag;
}

function chipOf(
  frame: DesignFrame,
  element: DesignInspectedElement,
  source: ResolvedSource | null | undefined,
): DesignElementChip {
  const liveLike = frame.kind === "app" || frame.kind === "component";
  const chip: DesignElementChip = {
    kind: "element",
    id: crypto.randomUUID(),
    frameId: frame.id,
    frameTitle: frame.title,
    frameKind: liveLike ? "app" : "file",
    look: (liveLike ? frame.colorScheme === "dark" : frame.dark === true) ? "dark" : "light",
    owners: element.source?.owners ?? [],
    selector: element.selector,
    tag: element.tag,
    text: element.text,
  };
  if (frame.kind === "app") {
    chip.route = frame.route ?? "/";
    chip.viewport = { ...(frame.viewport ?? APP_DEFAULT_VIEWPORT) };
  } else if (frame.kind === "component") {
    if (frame.componentFile !== undefined) chip.componentFile = frame.componentFile;
    if (frame.exportName !== undefined) chip.exportName = frame.exportName;
    if (frame.viewport !== undefined) chip.viewport = { ...frame.viewport };
  } else {
    if (frame.path !== undefined) chip.file = frame.path;
    if (frame.designWidth !== undefined) chip.designWidth = frame.designWidth;
  }
  if (element.source?.component) chip.component = element.source.component;
  const resolved = sourceText(source);
  if (resolved) chip.source = resolved;
  return chip;
}

export function useDesignInspect({
  chatId,
  workspaceId,
  hidden = false,
  doc,
  wrapper,
  live,
  onComment,
  focusCanvas,
  onEditText,
  leaveFrame,
  onKeepMeasure,
  designLive = false,
}: DesignInspectInput) {
  const [active, setActiveState] = React.useState(false);
  const [inspector, setInspectorState] = React.useState<Inspector | null>(null);
  // 5a (S221): the inspected app frame's token set, with one lazy scan per page load for the frequency scale.
  const inspectedFrame = inspector
    ? doc.frames.find((entry) => entry.id === inspector.frameId)
    : undefined;
  const tokens = useFrameTokenSet({
    chatId,
    frame: inspectedFrame,
    enabled: designLive,
    live: inspector !== null && !inspector.notLive && live.has(inspector.frameId),
    withFrequency: true,
  });
  const [announcement, setAnnouncement] = React.useState("");
  const [capturing, setCapturing] = React.useState(false);
  // Overlapping adds each take a picture: the overlay stays hidden until the last is done.
  const captures = React.useRef(0);
  const [tick, setTick] = React.useState(0);
  const [measure, setMeasure] = React.useState<Measure | null>(null);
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

  const setInspector = React.useCallback(
    (next: Inspector | null | ((previous: Inspector | null) => Inspector | null)) => {
      const value = typeof next === "function" ? next(inspectorRef.current) : next;
      inspectorRef.current = value;
      setInspectorState(value);
    },
    [],
  );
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
      // Edit text edits the page's selected element: its selection stays for edit-begin (S171).
      if (reason !== "edit") frameProbe(open.frameId)?.post({ type: "inspect-clear" });
      setInspector(null);
    },
    [setInspector],
  );

  /** design_point_used (S127): sent after the action happened, never awaited. */
  const pointUsed = React.useCallback(
    (action: "inspect" | "ask" | "comment") => {
      void designCanvasApi.designPointUsed(chatId, action).catch(() => undefined);
    },
    [chatId],
  );
  /** Whether this Inspect activation already counted as a use: a burst of clicks is one. */
  const usedThisActivation = React.useRef(false);

  const setActive = React.useCallback(
    (next: boolean) => {
      setActiveState(next);
      if (!next) {
        usedThisActivation.current = false;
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
        const asked = answer;
        sources.current.set(key, asked);
        // Only a name is kept: a miss or a failure may be right after the next edit.
        void asked.then((resolved) => {
          if (resolved === null && sources.current.get(key) === asked) sources.current.delete(key);
        });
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
      setInspector((previous) =>
        previous?.frameId === frameId ? { ...previous, pending: true, error: false } : previous,
      );
      void requestFromFrame<InspectReply>(
        frameId,
        { ...command, requestId } as InspectCommand & { requestId: string },
        INSPECT_REPLY_TIMEOUT_MS,
      ).then((reply) => {
        if (current.current !== requestId || inspectorRef.current?.frameId !== frameId) return;
        if (!reply || reply.type !== "inspected") {
          setInspector((previous) =>
            previous ? { ...previous, pending: false, error: true } : previous,
          );
          announce(NO_ANSWER);
          return;
        }
        const element = reply.element;
        if (!element) {
          if (inspectorRef.current.element) {
            setInspector((previous) => (previous ? { ...previous, pending: false } : previous));
          } else {
            close();
            announce(NOTHING_THERE);
          }
          return;
        }
        setInspector({
          frameId,
          element,
          source: element.source?.path ? undefined : null,
          pending: false,
          error: false,
        });
        announce(`Inspecting ${inspectedLabel(element)}`);
        if (!usedThisActivation.current) {
          usedThisActivation.current = true;
          pointUsed("inspect");
        }
        if (!element.source?.path) return;
        void resolveSource(frameId, element).then((source) => {
          if (current.current !== requestId || inspectorRef.current?.element !== element) return;
          setInspector((previous) => (previous ? { ...previous, source } : previous));
        });
      });
    },
    [announce, close, pointUsed, resolveSource, setInspector],
  );

  const openOn = React.useCallback(
    (frame: DesignFrame, command: InspectAsk) => {
      if (!liveRef.current.has(frame.id) || !frameProbe(frame.id)) {
        current.current = null;
        setInspector({
          frameId: frame.id,
          notLive: notLiveText(frame, liveRef.current),
          element: null,
          pending: false,
          error: false,
        });
        return;
      }
      if (inspectorRef.current && inspectorRef.current.frameId !== frame.id)
        frameProbe(inspectorRef.current.frameId)?.post({ type: "inspect-clear" });
      setInspector((previous) =>
        previous?.frameId === frame.id && !previous.notLive
          ? { ...previous, pending: true, error: false }
          : { frameId: frame.id, element: null, pending: true, error: false },
      );
      run(frame.id, command);
    },
    [run, setInspector],
  );

  // ── Handing the element to Aiden ──
  const crop = async (
    frameId: string,
    element: DesignInspectedElement,
  ): Promise<string | undefined> => {
    const region = wrapper.current?.getBoundingClientRect();
    if (!region || region.width < 1 || region.height < 1 || document.visibilityState === "hidden")
      return undefined;
    captures.current += 1;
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
      captures.current -= 1;
      if (captures.current === 0) setCapturing(false);
    }
  };
  const cropRef = React.useRef(crop);
  cropRef.current = crop;

  const workspaceRef = React.useRef(workspaceId);
  workspaceRef.current = workspaceId;

  /**
   * Every chip add starts here, synchronously at the gesture (⇧-click or Ask
   * Aiden), before anything is awaited (S168). A clear (design mode off) or a
   * workspace move after that point makes the add stale: it then adds nothing
   * and says and counts nothing, however late its page reply, source or
   * picture comes back.
   */
  const startChip = React.useCallback((): ChipGesture => {
    const ticket = designElementChipTicket(chatId);
    const stale = () =>
      workspaceRef.current !== workspaceId ||
      designElementChipTicket(chatId).generation !== ticket.generation;
    return { chatId, workspaceId, ticket, stale };
  }, [chatId, workspaceId]);

  const addChip = React.useCallback(
    async (
      gesture: ChipGesture,
      frameId: string,
      element: DesignInspectedElement,
      source: ResolvedSource | null | undefined,
    ) => {
      const { chatId, workspaceId, ticket, stale } = gesture;
      if (stale()) return;
      const frame = docRef.current.frames.find((entry) => entry.id === frameId);
      if (!frame) return;
      const resolved = source === undefined ? await resolveSource(frameId, element) : source;
      if (stale()) return;
      const chip = chipOf(frame, element, resolved);
      // Element chips never replace (N3): "replace" and "replaced" are text edits' answers.
      const refused = (answer: "already" | "full" | "replace" | "replaced") => {
        if (answer === "already" || answer === "replace" || answer === "replaced") {
          announce("Already in your message");
          return;
        }
        // S123: a 9th chip is refused with a toast, which the person sees as well as hears.
        announce(FULL_MESSAGE);
        toast.info(FULL_MESSAGE);
      };
      // A refusal takes no picture; the add checks again after the capture.
      const room = designElementChipRoom(chatId, workspaceId, chip);
      if (room !== "room") {
        refused(room);
        return;
      }
      const picture = await cropRef.current(frameId, element);
      if (stale()) return;
      const added = addDesignElementChip(chatId, workspaceId, chip, picture, ticket);
      if (added === "stale") return;
      if (added !== "added") {
        refused(added);
        return;
      }
      pointUsed("ask");
      announce(`Added ${elementChipLabel(chip)} to your message`);
    },
    [announce, pointUsed, resolveSource],
  );

  // ── Measure with ⌥ (S121) ──
  const altHeld = React.useRef(false);
  const measureFrame = React.useRef<number | null>(null);
  const measureRequest = React.useRef<string | null>(null);
  /** The pointer's last place over a frame, so pressing ⌥ measures without a move. */
  const pointer = React.useRef<{ frameId: string; clientX: number; clientY: number } | null>(null);
  const stopMeasuring = React.useCallback(() => {
    if (measureFrame.current !== null) cancelAnimationFrame(measureFrame.current);
    measureFrame.current = null;
    measureRequest.current = null;
    setMeasure(null);
  }, []);
  const releaseAlt = React.useCallback(() => {
    altHeld.current = false;
    stopMeasuring();
  }, [stopMeasuring]);
  const measureAt = React.useCallback(
    (frameId: string, clientX: number, clientY: number) => {
      const open = inspectorRef.current;
      const probe = frameProbe(frameId);
      // Measure stays inside the selected element's page: another frame shows nothing and is asked nothing.
      if (!altHeld.current || !open?.element || open.frameId !== frameId || !probe) {
        stopMeasuring();
        return;
      }
      if (measureFrame.current !== null) cancelAnimationFrame(measureFrame.current);
      measureFrame.current = requestAnimationFrame(() => {
        measureFrame.current = null;
        const point = probe.pagePoint(clientX, clientY);
        if (!point) {
          stopMeasuring();
          return;
        }
        const requestId = crypto.randomUUID();
        measureRequest.current = requestId;
        void requestFromFrame<InspectReply>(
          frameId,
          { type: "measure-at", requestId, x: point[0], y: point[1] },
          INSPECT_REPLY_TIMEOUT_MS,
        ).then((reply) => {
          if (measureRequest.current !== requestId || !altHeld.current) return;
          const now = inspectorRef.current;
          if (
            reply?.type !== "measured" ||
            !reply.target ||
            !now?.element ||
            now.frameId !== frameId
          ) {
            setMeasure(null);
            return;
          }
          setMeasure({
            frameId,
            target: reply.target,
            gaps: measureGaps(now.element.rect, reply.target, reply.contains),
            contains: reply.contains,
            ...(reply.element ? { element: reply.element } : {}),
          });
        });
      });
    },
    [stopMeasuring],
  );

  // 4c (S197): keeping. Read through refs, so the window listener below needn't be rebuilt.
  const measureNow = React.useRef<Measure | null>(null);
  measureNow.current = measure;
  const keepRef = React.useRef(onKeepMeasure);
  keepRef.current = onKeepMeasure;
  const keep = React.useCallback(
    (frameId: string, input: DesignMeasureInput) => {
      const result = keepRef.current?.(frameId, input);
      if (result) announce(KEPT[result]);
    },
    [announce],
  );
  /** ⌥S: the measurement on screen, from the selected element to the one ⌥ points at. */
  const keepShown = React.useCallback(() => {
    const open = inspectorRef.current;
    const shown = measureNow.current;
    if (!open?.element || !shown?.element || shown.frameId !== open.frameId) {
      announce(KEEP_HINT);
      return;
    }
    const { selector, tag, text, rect } = open.element;
    keep(open.frameId, {
      from: { selector, tag, text, rect },
      to: { ...shown.element, rect: shown.target },
      relation: shown.contains ? "inside" : "apart",
      gaps: shown.gaps,
    });
  }, [announce, keep]);
  /** Keep on the To parent row: the selected element inside its parent. */
  const keepToParent = React.useCallback(() => {
    const open = inspectorRef.current;
    const element = open?.element;
    const gaps = element ? toParentGaps(element) : null;
    if (!open || !element?.parent || !element.parentRect || !gaps) return;
    const { selector, tag, text, rect } = element;
    keep(open.frameId, {
      from: { selector, tag, text, rect },
      to: { ...element.parent, rect: element.parentRect },
      relation: "inside",
      gaps,
    });
  }, [keep]);

  // While the popover is open, ⌥ is tracked on window: the popover's portal sits
  // outside the canvas, and its layer keeps the canvas's own key handler out.
  const popoverOpen = active && inspector !== null;
  React.useEffect(() => {
    if (!popoverOpen) return;
    const guarded = (event: KeyboardEvent) =>
      isEditableTarget(event.target) ||
      wrapper.current?.closest("[inert]") != null ||
      hasOpenLayer((layer) => layer.kind === "modal" || layer.kind === "menu");
    const bareAlt = (event: KeyboardEvent) =>
      event.key === "Alt" && !event.ctrlKey && !event.metaKey && !event.shiftKey;
    const onKeyDown = (event: KeyboardEvent) => {
      // ⌥S keeps the measurement on screen (S197). The code, not the key: macOS reports "ß".
      if (event.code === "KeyS" && event.altKey) {
        if (
          !keepRef.current ||
          event.ctrlKey ||
          event.metaKey ||
          event.shiftKey ||
          event.repeat ||
          event.isComposing ||
          guarded(event)
        )
          return;
        event.preventDefault();
        keepShown();
        return;
      }
      if (!bareAlt(event) || event.isComposing || guarded(event)) return;
      // Releasing a bare Alt would focus the window's menu bar on Linux and Windows.
      event.preventDefault();
      if (altHeld.current) return;
      altHeld.current = true;
      const last = pointer.current;
      if (last) measureAt(last.frameId, last.clientX, last.clientY);
    };
    const onKeyUp = (event: KeyboardEvent) => {
      if (event.key !== "Alt") return;
      // Always let go, wherever the keyup lands, so ⌥ never sticks.
      releaseAlt();
      if (bareAlt(event) && !guarded(event)) event.preventDefault();
    };
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("keyup", onKeyUp);
    window.addEventListener("blur", releaseAlt);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("keyup", onKeyUp);
      window.removeEventListener("blur", releaseAlt);
      releaseAlt();
    };
  }, [popoverOpen, wrapper, measureAt, releaseAlt, keepShown]);
  // A new selected element measures afresh.
  const selectedElement = inspector?.element ?? null;
  React.useEffect(() => stopMeasuring(), [selectedElement, stopMeasuring]);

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
    // A live frame's header, outside its page: nothing to inspect, with or without ⇧.
    if (probe && !point) return true;
    if (event.shiftKey) {
      // ⇧-click: a chip at once, with no popover (S122).
      if (!probe || !point) {
        announce(notLiveText(frame, liveRef.current));
        return true;
      }
      const gesture = startChip();
      void requestFromFrame<InspectReply>(
        frame.id,
        { type: "inspect-at", requestId: crypto.randomUUID(), x: point[0], y: point[1] },
        INSPECT_REPLY_TIMEOUT_MS,
      ).then((reply) => {
        if (gesture.stale()) return;
        if (reply?.type === "inspected" && reply.element)
          void addChip(gesture, frame.id, reply.element, undefined);
        else announce(reply?.type === "inspected" ? NOTHING_THERE : NO_ANSWER);
      });
      return true;
    }
    openOn(
      frame,
      point ? { type: "inspect-at", x: point[0], y: point[1] } : { type: "inspect-root" },
    );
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
      pointer.current = null;
      clearHover();
      stopMeasuring();
      return;
    }
    const { clientX, clientY } = event;
    pointer.current = { frameId: frame.id, clientX, clientY };
    if (altHeld.current && !event.altKey) releaseAlt();
    else if (altHeld.current) measureAt(frame.id, clientX, clientY);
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

  // A hot update can move a file's lines, and a new page its files: their names are asked again.
  React.useEffect(
    () =>
      onAnyFrameEvent((frameId, event) => {
        if (event.type !== "hmr" && event.type !== "ready") return;
        for (const key of [...sources.current.keys()])
          if (key.startsWith(`${frameId}\n`)) sources.current.delete(key);
      }),
    [],
  );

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
  // The page stopped being live (zoomed out, scrolled away, the app stopped):
  // the outline, steps and Try again would point at nothing.
  // Any inspect of a live page: one still waiting, or one that timed out, would
  // otherwise keep a Try again that can't reach the page. A not-live popover stays.
  const openOnLive = inspector !== null && !inspector.notLive;
  React.useEffect(() => {
    if (openFrameId === null || !openOnLive) return;
    if (!live.has(openFrameId) || !frameProbe(openFrameId)) {
      close();
      return;
    }
    return onFrameProbeGone(openFrameId, () => close());
  }, [openFrameId, openOnLive, live, close]);

  // The popover, outline and measure are portalled outside the region, so its
  // inert and invisible don't reach them: hiding the canvas closes them (Inspect stays on).
  React.useEffect(() => {
    if (!hidden) return;
    close();
    clearHover();
    releaseAlt();
  }, [hidden, close, clearHover, releaseAlt]);

  // ── Edit text (S163, S171) ──
  const editTextRef = React.useRef(onEditText);
  editTextRef.current = onEditText;
  const leaveFrameRef = React.useRef(leaveFrame);
  leaveFrameRef.current = leaveFrame;
  const editText = () => {
    const open = inspectorRef.current;
    const frame = open
      ? docRef.current.frames.find((entry) => entry.id === open.frameId)
      : undefined;
    const pageKey = open ? frameProbe(open.frameId)?.pageKey : undefined;
    if (
      !open?.element ||
      open.element.editable !== true ||
      (frame?.kind !== "app" && frame?.kind !== "component") ||
      !pageKey
    )
      return;
    const { frameId, element } = open;
    // The chip's ticket is the press's (N3); its source is the inspector's, resolved now or when the edit ends.
    const gesture = startChip();
    const source = open.source;
    close("edit");
    setActive(false);
    startAppTextEdit({
      frameId,
      pageKey,
      chatId: gesture.chatId,
      workspaceId: gesture.workspaceId,
      ticket: gesture.ticket,
      stale: gesture.stale,
      element: async () => {
        const resolved = source === undefined ? await resolveSource(frameId, element) : source;
        const current = docRef.current.frames.find((entry) => entry.id === frameId);
        return current ? chipOf(current, element, resolved) : null;
      },
      crop: () => cropRef.current(frameId, element),
      leave: () => leaveFrameRef.current?.(frameId),
      announce,
      pointUsed: () => pointUsed("ask"),
    });
    editTextRef.current?.(frameId);
  };

  const onNodeMouseLeave = () => {
    pointer.current = null;
    clearHover();
    stopMeasuring();
  };

  const layer = (
    <InspectLayer
      inspector={hidden ? null : inspector}
      measure={hidden ? null : measure}
      doc={doc}
      tick={tick}
      wrapper={wrapper}
      capturing={capturing}
      announcement={announcement}
      tokens={tokens}
      onClose={() => close()}
      onCloseAutoFocus={(from) => {
        const reason = closeReason.current;
        closeReason.current = "plain";
        if (reason !== "comment" && reason !== "edit") focusCanvas({ onlyIfLost: true, from });
      }}
      onStep={step}
      onKeep={onKeepMeasure ? keepToParent : undefined}
      onRetry={() => retry.current?.()}
      onAsk={() => {
        const open = inspectorRef.current;
        if (open?.element) void addChip(startChip(), open.frameId, open.element, open.source);
      }}
      onComment={() => {
        const open = inspectorRef.current;
        if (!open?.element) return;
        const { frameId, element } = open;
        close("comment");
        onComment(frameId, element, open.source ?? null);
      }}
      {...(onEditText ? { onEditText: editText } : {})}
      onCopy={(text, what) => {
        void navigator.clipboard?.writeText(text).then(
          () => announce(`Copied ${what}`),
          () => toast.error("Couldn't copy that."),
        );
      }}
    />
  );

  return {
    active,
    setActive,
    open: inspector !== null,
    // 4c (S198): the frame ⌥ is measuring on, whose kept measurements step aside.
    measuringFrameId: measure?.frameId ?? null,
    onNodeClick,
    onPaneClick,
    onNodeMouseMove,
    onNodeMouseLeave,
    enter,
    escape,
    layer,
  };
}

// ── The popover ──

function px(value: InspectPx | "normal"): string {
  if (value === "normal") return "normal";
  return value === null ? "—" : `${Math.round(value * 100) / 100}px`;
}

function sides(values: readonly InspectPx[]): string {
  return values.every((value) => value === values[0])
    ? px(values[0]!)
    : values.map((value) => (value === null ? "—" : `${Math.round(value)}`)).join(" ");
}

/** A distance as text, with a real minus sign for a child overflowing its parent. */
function signedPx(value: number): string {
  return value < 0 ? `\u2212${-value} px` : `${value} px`;
}

/** Decorative: the popover has the distances to the parent as text (S121). Drawn inside the canvas region only, as the outline is. */
function MeasureOverlay({
  selected,
  target,
  gaps,
  region,
}: {
  selected: DOMRect;
  target: DOMRect;
  gaps: DesignGaps;
  region: Clipped;
}) {
  const tint = clipBox(target, region);
  const segments = measureSegments(selected, target, gaps).flatMap(
    (segment) => clipSegment(segment, region) ?? [],
  );
  return (
    <div
      aria-hidden="true"
      data-design-measure=""
      data-design-chrome=""
      className="pointer-events-none fixed inset-0 z-40"
    >
      {tint ? (
        <div
          className="absolute rounded-[2px] bg-accent/10"
          style={{
            left: tint.left,
            top: tint.top,
            width: tint.right - tint.left,
            height: tint.bottom - tint.top,
          }}
        />
      ) : null}
      {segments.map((segment, index) => (
        <div
          key={index}
          className="absolute bg-accent"
          style={
            segment.vertical
              ? { left: segment.x, top: segment.y, width: 1, height: segment.length }
              : { left: segment.x, top: segment.y, width: segment.length, height: 1 }
          }
        >
          <span
            data-measure-label=""
            className="absolute left-1/2 top-1/2 -translate-x-1/2 -translate-y-1/2 rounded-[4px] bg-fill-accent px-1 font-mono text-mini text-fill-accent-foreground tabular-nums"
          >
            {segment.value}
          </span>
        </div>
      ))}
    </div>
  );
}

/**
 * A value row; `wrap` for one whose whole text matters (To parent), which would otherwise be cut short.
 * `note` (5a, S221) follows the value: its token names and an Off scale label.
 * The value keeps its width; a note that doesn't fit beside it wraps under it.
 */
function Row({
  name,
  wrap = false,
  note,
  children,
}: {
  name: string;
  wrap?: boolean;
  note?: React.ReactNode;
  children: React.ReactNode;
}) {
  if (note) {
    return (
      <>
        <dt className="text-small text-secondary">{name}</dt>
        <dd className="flex min-w-0 flex-wrap items-center gap-x-1.5 gap-y-0.5 font-mono text-small text-primary">
          <span className="min-w-0 max-w-full truncate">{children}</span> {note}
        </dd>
      </>
    );
  }
  return (
    <>
      <dt className="text-small text-secondary">{name}</dt>
      <dd
        className={cn(
          "min-w-0 font-mono text-small text-primary",
          wrap ? "whitespace-normal break-words" : "truncate",
        )}
      >
        {children}
      </dd>
    </>
  );
}

/**
 * A row's token names and, when a value is off its scale, the Off scale label
 * (5a, S221): text in the soft warning fill, no border, with the nearest token
 * in its tooltip and accessible description. Null when there is nothing to say.
 */
function TokenNote({ judgements }: { judgements: readonly InspectRowJudgement[] }) {
  const id = React.useId();
  const names = [...new Set(judgements.flatMap((entry) => (entry.token ? [entry.token] : [])))];
  const off = judgements.flatMap((entry) => (entry.offScale ? [entry.offScale] : []));
  const descriptions = [...new Set(off.map((entry) => offScaleDescription(entry)))];
  if (names.length === 0 && descriptions.length === 0) return null;
  return (
    <>
      {names.length > 0 ? (
        <span
          title={names.join(", ")}
          className="min-w-0 max-w-full truncate font-sans text-secondary"
        >{`· ${names.join(", ")}`}</span>
      ) : null}
      {descriptions.length > 0 ? (
        <Tooltip content={descriptions.join(" ")}>
          <span
            tabIndex={0}
            aria-describedby={id}
            className="shrink-0 rounded-pill bg-status-warning-surface px-1.5 font-sans text-mini text-status-warning"
          >
            Off scale
          </span>
        </Tooltip>
      ) : null}
      {descriptions.length > 0 ? (
        <span id={id} className="sr-only">
          {descriptions.join(" ")}
        </span>
      ) : null}
    </>
  );
}

function Colour({ value, other }: { value: string | null; other?: boolean }) {
  if (other) return <span className="font-sans text-secondary">Other colour space</span>;
  if (value === null) return <>—</>;
  return (
    <span className="inline-flex items-center gap-1.5">
      {/* The swatch is the colour itself, a data encoding, not decoration. */}
      <span
        aria-hidden
        className="inline-block size-3 shrink-0 rounded-[3px] shadow-[inset_0_0_0_1px_var(--border-separator)]"
        style={{ background: value }}
      />
      {value}
    </span>
  );
}

type Clipped = { left: number; top: number; right: number; bottom: number };
type Placed = {
  clipped: Clipped | null;
  measured: { selected: DOMRect; target: DOMRect; gaps: DesignGaps; region: Clipped } | null;
};

/** A box cut to the canvas region, or null when none of it is inside. */
function clipBox(box: Clipped | DOMRect, region: Clipped): Clipped | null {
  const left = Math.max(box.left, region.left);
  const top = Math.max(box.top, region.top);
  const right = Math.min(box.right, region.right);
  const bottom = Math.min(box.bottom, region.bottom);
  return right > left && bottom > top ? { left, top, right, bottom } : null;
}
const NOTHING_PLACED: Placed = { clipped: null, measured: null };

function sameBox(
  a: Clipped | DOMRect | null | undefined,
  b: Clipped | DOMRect | null | undefined,
): boolean {
  if (!a || !b) return a === b || (!a && !b);
  return a.left === b.left && a.top === b.top && a.right === b.right && a.bottom === b.bottom;
}

/** Whether a re-measure changed nothing on screen, so the layout effect settles. */
function samePlaced(a: Placed, b: Placed): boolean {
  if (!sameBox(a.clipped, b.clipped)) return false;
  if (!a.measured || !b.measured) return a.measured === b.measured;
  return (
    sameBox(a.measured.selected, b.measured.selected) &&
    sameBox(a.measured.target, b.measured.target) &&
    sameBox(a.measured.region, b.measured.region) &&
    a.measured.gaps === b.measured.gaps
  );
}

function InspectLayer({
  inspector,
  measure,
  doc,
  tick,
  wrapper,
  capturing,
  announcement,
  tokens,
  onClose,
  onCloseAutoFocus,
  onStep,
  onKeep,
  onRetry,
  onAsk,
  onComment,
  onCopy,
  onEditText,
}: {
  inspector: Inspector | null;
  measure: Measure | null;
  doc: DesignCanvas;
  tick: number;
  wrapper: React.RefObject<HTMLDivElement | null>;
  capturing: boolean;
  announcement: string;
  /** 5a (S221): the inspected frame's token set; `unavailable` for a file frame or when AIDEN_DESIGN_LIVE=0. */
  tokens: FrameTokenState;
  onClose(): void;
  onCloseAutoFocus(from: HTMLElement | null): void;
  onStep(step: InspectStep): void;
  /** 4c (S197): Keep on the To parent row; left out, no button. */
  onKeep?(): void;
  onRetry(): void;
  onAsk(): void;
  onComment(): void;
  onCopy(text: string, what: string): void;
  /** 4b (S189): only for an editable element of an app frame. */
  onEditText?(): void;
}) {
  // Re-placed on every pan and zoom.
  const transform = useStore((state) => state.transform);
  const contentRef = React.useRef<HTMLDivElement | null>(null);
  const summaryRef = React.useRef<HTMLHeadingElement | null>(null);
  const frame = inspector ? doc.frames.find((entry) => entry.id === inspector.frameId) : undefined;
  const element = inspector?.element ?? null;

  // The canvas can move with no pan, zoom or doc change (a window resize, the
  // chat divider): each re-measures.
  const [moved, setMoved] = React.useState(0);
  const watching = inspector !== null;
  React.useEffect(() => {
    if (!watching) return;
    const bump = () => setMoved((value) => value + 1);
    window.addEventListener("resize", bump);
    const node = wrapper.current;
    const observer = node && typeof ResizeObserver === "function" ? new ResizeObserver(bump) : null;
    if (node) observer?.observe(node);
    return () => {
      window.removeEventListener("resize", bump);
      observer?.disconnect();
    };
  }, [watching, wrapper]);

  /** The element's box on screen, or the frame's when there is no element yet. */
  const anchorRect = React.useCallback((): DOMRect | null => {
    if (!inspector) return null;
    if (element) {
      const rect = frameProbe(inspector.frameId)?.screenRect(element.rect);
      if (rect) return rect;
    }
    const node = Array.from(
      wrapper.current?.querySelectorAll<HTMLElement>(".react-flow__node") ?? [],
    ).find((entry) => entry.dataset.id === inspector.frameId);
    return node?.getBoundingClientRect() ?? null;
  }, [inspector, element, wrapper]);
  const virtualRef = React.useMemo(() => {
    void tick;
    void transform;
    void doc;
    void moved;
    return { current: { getBoundingClientRect: () => anchorRect() ?? rectOf(0, 0, 0, 0) } };
    // A new reference re-places the popover: tick, transform, doc and a resize move the anchor.
  }, [anchorRect, tick, transform, doc, moved]);

  // Measured after React (and React Flow's transform) is committed, never during
  // render, which would read the DOM a frame behind.
  const [placed, setPlaced] = React.useState<Placed>(NOTHING_PLACED);
  React.useLayoutEffect(() => {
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
    const measured = (() => {
      if (!measure || !element || capturing || measure.frameId !== inspector?.frameId) return null;
      const probe = frameProbe(measure.frameId);
      const selected = probe?.screenRect(element.rect);
      const target = probe?.screenRect(measure.target);
      return selected && target && region
        ? {
            selected,
            target,
            gaps: measure.gaps,
            region: {
              left: region.left,
              top: region.top,
              right: region.right,
              bottom: region.bottom,
            },
          }
        : null;
    })();
    const next: Placed = { clipped, measured };
    setPlaced((previous) => (samePlaced(previous, next) ? previous : next));
  }, [anchorRect, element, capturing, measure, inspector, wrapper, tick, transform, doc, moved]);
  const { clipped, measured } = placed;
  const toParent = element ? toParentGaps(element) : null;

  const label = element ? inspectedLabel(element) : (frame?.title ?? "Frame");
  const source = sourceText(inspector?.source);
  const values = element?.values;
  // 5a (S221): labels for this element from the set of the frame it's in; none while the set loads.
  const judged =
    tokens.status === "ready" &&
    element &&
    values &&
    (frame?.kind === "app" || frame?.kind === "component") &&
    tokens.frameId === frame.id
      ? judgeInspectValues(values, tokens.set, {
          ownText: element.ownText,
          display: values.box.display,
        })
      : null;
  const note = (...rows: string[]) =>
    judged ? <TokenNote judgements={judged.filter((entry) => rows.includes(entry.row))} /> : null;
  const sourcesLine =
    tokens.status === "ready" && judged
      ? [tokenSourcesLine(tokens.set), designMdNote(tokens.designMd)].filter(Boolean).join(". ")
      : null;
  const owners = element?.source?.owners ?? [];
  const reference =
    element && frame
      ? elementReference({
          ...(element.source?.component ? { component: element.source.component } : {}),
          ...(source ? { source } : {}),
          selector: element.selector,
          place:
            frame.kind === "app"
              ? (frame.route ?? "/")
              : frame.kind === "component" && frame.componentFile && frame.exportName
                ? `${frame.componentFile} · ${frame.exportName}`
                : (frame.path ?? frame.title),
          ...(frame.kind === "app" || frame.kind === "component"
            ? { viewport: frame.viewport ?? APP_DEFAULT_VIEWPORT }
            : {}),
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
              data-design-chrome=""
              className="pointer-events-none fixed z-40 rounded-[2px] ring-2 ring-focus-ring"
              style={{
                left: clipped.left,
                top: clipped.top,
                width: clipped.right - clipped.left,
                height: clipped.bottom - clipped.top,
              }}
            />,
            document.body,
          )
        : null}
      {measured ? createPortal(<MeasureOverlay {...measured} />, document.body) : null}
      <Popover
        open={inspector !== null}
        onOpenChange={(open) => (open ? undefined : onClose())}
        modal={false}
      >
        <PopoverAnchor virtualRef={virtualRef} />
        {inspector ? (
          <PopoverContent
            ref={contentRef}
            role="dialog"
            aria-label={`Inspector, ${label}`}
            // Portalled to body: ⌘F in here is still the canvas's Find a frame (S202).
            data-command-scope="designCanvas"
            data-design-chrome=""
            side="right"
            align="start"
            collisionPadding={12}
            className={cn(
              "nodrag nopan nowheel flex max-h-[min(36rem,80vh)] w-80 flex-col gap-2 overflow-y-auto p-3",
              capturing && "invisible",
            )}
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
              if (target?.closest?.(".react-flow__renderer") && wrapper.current?.contains(target))
                event.preventDefault();
            }}
            onKeyDown={(event) => {
              const direction = STEP_KEYS[event.key];
              if (!direction || event.altKey || event.metaKey || event.ctrlKey || event.shiftKey)
                return;
              event.preventDefault();
              event.stopPropagation();
              onStep(direction);
            }}
          >
            <h2
              ref={summaryRef}
              tabIndex={-1}
              className="flex min-w-0 flex-col gap-0.5 rounded-control outline-none focus-visible:ring-2 focus-visible:ring-focus-ring"
            >
              <span className="truncate text-strong text-primary">
                {inspector.notLive || (!element && !inspector.pending)
                  ? (frame?.title ?? "Frame")
                  : element
                    ? label
                    : "Inspecting…"}
              </span>
              {element && element.source?.component && element.source.component !== element.tag ? (
                <span className="truncate font-mono text-small text-secondary">{element.tag}</span>
              ) : null}
            </h2>
            {inspector.notLive ? (
              <p className="text-regular text-secondary">{inspector.notLive}</p>
            ) : null}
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
                      <Button
                        variant="transparent"
                        size="small"
                        className="-mx-2 justify-start font-mono"
                        title="Copy"
                        onClick={() => onCopy(source, source)}
                      >
                        <span className="min-w-0 truncate">{source}</span>
                        <Copy aria-hidden className="text-secondary" />
                      </Button>
                    ) : inspector.source === null ? (
                      <span className="text-small text-secondary">{NO_SOURCE}</span>
                    ) : (
                      <span className="text-small text-tertiary">Finding the source…</span>
                    )}
                    {owners.length > 0 ? (
                      <span className="truncate text-small text-secondary">
                        in {owners.join(" › ")}
                      </span>
                    ) : null}
                  </div>
                ) : null}
                {element.crumbs.length > 0 ? (
                  <ol
                    aria-label="Breadcrumb"
                    className="flex min-w-0 flex-wrap gap-x-1 text-small text-tertiary"
                  >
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
                    <Row name="Font" note={note("fontFamily")}>
                      {values.font.family ?? "—"}
                    </Row>
                    <Row
                      name="Text"
                      note={note("fontSize", "fontWeight")}
                    >{`${px(values.font.size)} · ${values.font.weight ?? "—"}`}</Row>
                    <Row name="Line height" note={note("lineHeight")}>
                      {px(values.font.lineHeight)}
                    </Row>
                    <Row name="Letter spacing">{px(values.font.tracking)}</Row>
                    <Row
                      name="Padding"
                      note={note("padding.0", "padding.1", "padding.2", "padding.3")}
                    >
                      {sides(values.box.padding)}
                    </Row>
                    <Row name="Display">{values.box.display ?? "—"}</Row>
                    <Row
                      name="Gap"
                      note={note("gap.row", "gap.column")}
                    >{`${px(values.box.gap.row)} ${px(values.box.gap.column)}`}</Row>
                    <Row name="Align">{`${values.box.align ?? "—"} · ${values.box.justify ?? "—"}`}</Row>
                    <Row name="Radius" note={note("radius.0", "radius.1", "radius.2", "radius.3")}>
                      {sides(values.radius)}
                    </Row>
                    {toParent?.kind === "inside" ? (
                      <Row name="To parent" wrap>
                        {`top ${signedPx(toParent.top)}, right ${signedPx(toParent.right)}, bottom ${signedPx(toParent.bottom)}, left ${signedPx(toParent.left)}`}
                        {onKeep ? (
                          // No aria-keyshortcuts: ⌥S keeps the hovered measurement, not this one (S207).
                          <Button
                            variant="transparent"
                            size="small"
                            iconOnly
                            aria-label="Keep this measurement"
                            title="Keep this measurement"
                            aria-disabled={element?.parent ? undefined : "true"}
                            className={cn("ml-1 align-middle", !element?.parent && "opacity-50")}
                            onClick={() => (element?.parent ? onKeep() : undefined)}
                          >
                            <Pin />
                          </Button>
                        ) : null}
                      </Row>
                    ) : null}
                    <Row name="Colour" note={note("color")}>
                      <Colour value={values.color} other={values.otherSpace?.color} />
                    </Row>
                    <Row name="Background" note={note("background")}>
                      <Colour value={values.background} other={values.otherSpace?.background} />
                    </Row>
                  </dl>
                ) : null}
                {sourcesLine ? <p className="text-small text-tertiary">{sourcesLine}</p> : null}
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
                  {onEditText &&
                  (frame?.kind === "app" || frame?.kind === "component") &&
                  element.editable === true ? (
                    <Button variant="muted" size="small" onClick={onEditText}>
                      Edit text
                    </Button>
                  ) : null}
                  <Button
                    variant="muted"
                    size="small"
                    onClick={() => onCopy(reference, "the reference")}
                  >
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
