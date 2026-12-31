import {
  Background,
  BackgroundVariant,
  MiniMap,
  ReactFlow,
  ReactFlowProvider,
  useReactFlow,
  useStore,
  type Edge,
  type Node,
  type ReactFlowProps,
} from "@xyflow/react";
import { isEditableTarget } from "./canvas-keys";
import * as React from "react";
import { CanvasToolRail } from "./canvas-tool-rail";
import { CanvasZoomControls } from "./canvas-zoom-controls";
import { resolveCanvasKey, type CanvasKeyEvent, type CanvasTool } from "./canvas-keymap-core";
import { CANVAS_MAX_ZOOM, CANVAS_MIN_ZOOM } from "./canvas-viewport-core";
import { useTrailingWindowControlsClearance } from "../lib/window-chrome";
import { hasOpenLayer, isOverlayLayer } from "../lib/layer-stack";

export type StudioCanvasProps<N extends Node = Node, E extends Edge = Edge> = Omit<
  ReactFlowProps<N, E>,
  "panOnDrag" | "selectionOnDrag" | "minZoom" | "maxZoom" | "proOptions"
> & {
  label: string;
  tool: CanvasTool;
  onToolChange(tool: CanvasTool): void;
  minimap: boolean;
  onMinimapChange(visible: boolean): void;
  /** A class for a node's shape in the minimap (design mode's error tint); left out, every node is drawn alike. */
  minimapNodeClassName?(node: N): string;
  emptyState?: React.ReactNode;
  /**
   * Runs before the shared keymap. Return true when the key was handled; the
   * canvas then prevents its default and the shared keymap does not run.
   */
  resolveKey?(event: CanvasKeyEvent, context: { editable: boolean }): boolean;
  /**
   * Replaces the default vertical Select/Hand rail with the caller's own
   * toolbar, drawn at the top left.
   */
  toolbar?: React.ReactNode;
  /** Controls drawn at the top right, after the toolbar. */
  actions?: React.ReactNode;
  /**
   * Presenting: the view is the caller's alone. Nothing pans, zooms, drags or
   * selects, and the toolbar, actions and zoom controls step aside for `overlay`.
   */
  presenting?: boolean;
  /** Drawn over the canvas inside its keyboard region, such as presentation controls. */
  overlay?: React.ReactNode;
};

const PRESSABLE_ROLES = new Set([
  "button",
  "link",
  "menuitem",
  "menuitemcheckbox",
  "menuitemradio",
  "checkbox",
  "radio",
  "switch",
  "tab",
  "option",
]);

/** A control that Enter or Space presses (a node itself is a `group`, not a control). */
function isPressableTarget(target: EventTarget | null, region: EventTarget): boolean {
  if (!(target instanceof HTMLElement) || target === region) return false;
  if (
    target.tagName === "BUTTON" ||
    target.tagName === "SUMMARY" ||
    (target.tagName === "A" && target.hasAttribute("href"))
  )
    return true;
  const role = target.getAttribute("role");
  return role !== null && PRESSABLE_ROLES.has(role);
}

export function StudioCanvas<N extends Node = Node, E extends Edge = Edge>(
  props: StudioCanvasProps<N, E>,
) {
  return (
    <ReactFlowProvider>
      <StudioCanvasInner {...props} />
    </ReactFlowProvider>
  );
}

function StudioCanvasInner<N extends Node, E extends Edge>({
  label,
  tool,
  onToolChange,
  minimap,
  onMinimapChange,
  minimapNodeClassName,
  emptyState,
  resolveKey,
  toolbar,
  actions,
  presenting = false,
  overlay,
  children,
  nodes,
  nodesDraggable,
  elementsSelectable,
  ...flowProps
}: StudioCanvasProps<N, E>) {
  const flow = useReactFlow<N, E>();
  const hand = tool === "hand";
  // When the canvas reaches the window's top right corner, its top row stops
  // short of Aiden's own window buttons (Linux without a desktop title bar).
  const regionRef = React.useRef<HTMLDivElement>(null);
  const trailingClearance = useTrailingWindowControlsClearance(regionRef);

  const zoomIn = React.useCallback(() => {
    void flow.zoomIn({ duration: 0 });
  }, [flow]);
  const zoomOut = React.useCallback(() => {
    void flow.zoomOut({ duration: 0 });
  }, [flow]);
  const resetZoom = React.useCallback(() => {
    void flow.zoomTo(1, { duration: 0 });
  }, [flow]);
  const fitView = React.useCallback(() => {
    void flow.fitView({ duration: 0, padding: 0.2 });
  }, [flow]);
  const toggleMinimap = React.useCallback(() => {
    onMinimapChange(!minimap);
  }, [minimap, onMinimapChange]);

  const onKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if (event.defaultPrevented) return;
    // A menu, popover or dialog owns the keyboard while open (docs/design-guide.md): its keys,
    // which reach here through React's portal bubbling, never run a canvas command.
    if (hasOpenLayer(isOverlayLayer)) return;
    // Enter or Space on a focused button (Reload, a frame's actions) is that button's press.
    if (
      (event.key === "Enter" || event.key === " ") &&
      isPressableTarget(event.target, event.currentTarget)
    )
      return;
    const key: CanvasKeyEvent = {
      key: event.key,
      code: event.code,
      metaKey: event.metaKey,
      ctrlKey: event.ctrlKey,
      altKey: event.altKey,
      shiftKey: event.shiftKey,
      repeat: event.repeat,
      isComposing: event.nativeEvent.isComposing,
    };
    const editable = isEditableTarget(event.target);
    if (resolveKey?.(key, { editable })) {
      event.preventDefault();
      return;
    }
    const command = resolveCanvasKey(key, { editable });
    if (!command) return;
    event.preventDefault();
    if (command.type === "tool") onToolChange(command.tool);
    else if (command.type === "zoomIn") zoomIn();
    else if (command.type === "zoomOut") zoomOut();
    else if (command.type === "zoomReset") resetZoom();
    else if (command.type === "fitView") fitView();
    else toggleMinimap();
  };

  return (
    <div
      ref={regionRef}
      role="region"
      aria-label={label}
      tabIndex={0}
      data-tool={tool}
      className="studio-canvas relative h-full min-h-0 w-full"
      onKeyDown={onKeyDown}
    >
      <ReactFlow<N, E>
        {...flowProps}
        nodes={nodes}
        panOnDrag={presenting ? false : hand ? true : [1, 2]}
        selectionOnDrag={!hand && !presenting}
        panOnScroll={!presenting}
        zoomOnScroll={!presenting}
        zoomOnPinch={!presenting}
        nodesDraggable={!hand && !presenting && nodesDraggable !== false}
        elementsSelectable={!hand && !presenting && elementsSelectable !== false}
        minZoom={CANVAS_MIN_ZOOM}
        maxZoom={CANVAS_MAX_ZOOM}
        proOptions={{ hideAttribution: true }}
      >
        <Background variant={BackgroundVariant.Dots} gap={24} size={1} />
        {minimap && !presenting ? (
          <MiniMap
            pannable
            zoomable
            ariaLabel="Canvas overview"
            {...(minimapNodeClassName ? { nodeClassName: minimapNodeClassName } : {})}
          />
        ) : null}
        {children}
      </ReactFlow>
      {(nodes?.length ?? 0) === 0 && emptyState ? (
        <div className="pointer-events-none absolute inset-0 flex items-center justify-center">
          {emptyState}
        </div>
      ) : null}
      {presenting ? null : toolbar === undefined ? (
        <div data-design-chrome="" className="absolute left-3 top-1/2 -translate-y-1/2">
          <CanvasToolRail tool={tool} onToolChange={onToolChange} />
        </div>
      ) : (
        <div
          data-design-chrome=""
          className="@container pointer-events-none absolute inset-x-3 top-2 flex items-start gap-2"
          style={trailingClearance ? { right: trailingClearance } : undefined}
        >
          <div className="pointer-events-auto min-w-0">{toolbar}</div>
          {actions ? (
            <div className="pointer-events-auto ml-auto flex shrink-0 items-center gap-1">
              {actions}
            </div>
          ) : null}
        </div>
      )}
      {presenting ? null : (
        <StudioZoomControls
          minimapVisible={minimap}
          onZoomIn={zoomIn}
          onZoomOut={zoomOut}
          onResetZoom={resetZoom}
          onFitView={fitView}
          onToggleMinimap={toggleMinimap}
        />
      )}
      {overlay ? (
        <div data-design-chrome="" className="contents">
          {overlay}
        </div>
      ) : null}
    </div>
  );
}

const StudioZoomControls = React.memo(function StudioZoomControls({
  minimapVisible,
  onZoomIn,
  onZoomOut,
  onResetZoom,
  onFitView,
  onToggleMinimap,
}: {
  minimapVisible: boolean;
  onZoomIn(): void;
  onZoomOut(): void;
  onResetZoom(): void;
  onFitView(): void;
  onToggleMinimap(): void;
}) {
  // Read only zoom (transform[2]) so x/y panning never re-renders StudioCanvasInner or controls.
  const zoom = useStore((state) => state.transform[2]);
  return (
    <div data-design-chrome="" className="absolute bottom-3 right-3">
      <CanvasZoomControls
        zoom={zoom}
        minimapVisible={minimapVisible}
        onZoomIn={onZoomIn}
        onZoomOut={onZoomOut}
        onResetZoom={onResetZoom}
        onFitView={onFitView}
        onToggleMinimap={onToggleMinimap}
      />
    </div>
  );
});
