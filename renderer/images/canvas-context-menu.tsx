import {
  Check,
  ClipboardPaste,
  Copy,
  CopyPlus,
  FolderPlus,
  FolderMinus,
  Grid2x2,
  LayoutGrid,
  Lock,
  Maximize,
  Pencil,
  Play,
  Plus,
  RotateCcw,
  Scan,
  Scissors,
  Sparkles,
  SquareDashedMousePointer,
  Trash2,
  Ungroup,
  Unlink,
  Unlock,
} from "lucide-react";
import * as React from "react";
import { LiveGuard } from "../components/live-guard";
import { useLayer } from "../lib/layer-stack";
import { cn } from "../lib/ui-utils";
import type { ImageNodeType, WorkflowPosition } from "../shared/images/schema";
import type { EdgeInsertOption } from "./graph-fragment-core";
import { MORE_ADDABLE_NODES, PRIMARY_ADDABLE_NODES } from "./nodes/registry";
import { QUICK_ADD_NODE_SHORTCUTS } from "./quick-add-menu";

export type CanvasContextMenuTarget =
  | { kind: "pane"; x: number; y: number; flowPosition: WorkflowPosition }
  | { kind: "node"; x: number; y: number; nodeId: string }
  | { kind: "edge"; x: number; y: number; edgeId: string; flowPosition: WorkflowPosition };

export interface CanvasContextMenuProps {
  target: CanvasContextMenuTarget;
  paneSize: { width: number; height: number };
  onClose(): void;
  // Pane state & actions
  canPaste: boolean;
  snapToGrid: boolean;
  hasNodes: boolean;
  onAddNode(type: ImageNodeType, at: WorkflowPosition): void;
  onPasteAt(at: WorkflowPosition): void;
  onSelectAll(): void;
  onAutoArrange(): void;
  onFitView(): void;
  onResetZoom(): void;
  onToggleSnapToGrid(): void;
  // Node state & actions
  nodeInfo?: {
    id: string;
    type: ImageNodeType;
    hasParent: boolean;
    hasDimensions: boolean;
    edgeCount: number;
    canGroupSelected: boolean;
    running: boolean;
    locked?: boolean;
  };
  onRenameNode(nodeId: string): void;
  onRunFromHere(nodeId: string): void;
  onRunNodeOnly(nodeId: string): void;
  onRunGroup(groupId: string): void;
  onToggleGroupLock?(groupId: string): void;
  onDuplicateNode(): void;
  onCopyNode(): void;
  onGroupSelected(): void;
  onUngroupNode(groupId: string): void;
  onRemoveFromGroup(nodeId: string): void;
  onDisconnectNode(nodeId: string): void;
  onResetNodeSize(nodeId: string): void;
  onDeleteNode(nodeId: string): void;
  // Edge state & actions
  edgeInsertOptions?: readonly EdgeInsertOption[];
  onInsertOnEdge(edgeId: string, option: EdgeInsertOption, at: WorkflowPosition): void;
  onDeleteEdge(edgeId: string): void;
}

const MENU_MARGIN = 8;

/** Clamps a floating context menu inside the canvas pane so it never clips off-screen. */
export function clampContextMenuPosition(
  point: { x: number; y: number },
  pane: { width: number; height: number },
  menu: { width: number; height: number },
): { x: number; y: number } {
  const maxX = Math.max(MENU_MARGIN, pane.width - menu.width - MENU_MARGIN);
  const maxY = Math.max(MENU_MARGIN, pane.height - menu.height - MENU_MARGIN);
  return {
    x: Math.round(Math.max(MENU_MARGIN, Math.min(maxX, point.x))),
    y: Math.round(Math.max(MENU_MARGIN, Math.min(maxY, point.y))),
  };
}

const ALL_MENU_NODES = [...PRIMARY_ADDABLE_NODES, ...MORE_ADDABLE_NODES] as const;

function MenuItem({
  icon,
  label,
  shortcut,
  checked,
  disabled,
  destructive,
  onSelect,
}: {
  icon?: React.ReactNode;
  label: string;
  shortcut?: string;
  checked?: boolean;
  disabled?: boolean;
  destructive?: boolean;
  onSelect(): void;
}) {
  return (
    <button
      type="button"
      role="menuitem"
      disabled={disabled}
      aria-keyshortcuts={shortcut}
      className={cn(
        "image-menu-item flex min-h-7 w-full cursor-default select-none items-center justify-between gap-3 px-2 py-1 text-left text-regular outline-none transition-colors duration-(--motion-duration) ease-standard motion-reduce:transition-none disabled:pointer-events-none disabled:opacity-45",
        destructive
          ? "text-status-red hover:bg-fill-danger hover:text-fill-danger-foreground hover:**:text-current focus-visible:bg-fill-danger focus-visible:text-fill-danger-foreground focus-visible:**:text-current"
          : "text-primary hover:bg-fill-accent hover:text-fill-accent-foreground hover:**:text-current focus-visible:bg-fill-accent focus-visible:text-fill-accent-foreground focus-visible:**:text-current",
      )}
      onClick={onSelect}
    >
      <span className="flex min-w-0 items-center gap-2">
        {icon ? <span className="inline-flex size-3.5 shrink-0 items-center justify-center text-secondary" aria-hidden="true">{icon}</span> : null}
        <span className="truncate">{label}</span>
      </span>
      <span className="flex shrink-0 items-center gap-1.5" aria-hidden="true">
        {checked ? <Check className="size-3.5 text-primary" /> : null}
        {shortcut ? <span className="text-mini text-tertiary">{shortcut}</span> : null}
      </span>
    </button>
  );
}

function MenuSeparator() {
  return <div role="separator" className="my-1 h-px bg-separator" />;
}

function MenuHeading({ children }: { children: React.ReactNode }) {
  return <div className="px-2 py-1 text-mini font-medium text-tertiary">{children}</div>;
}

export function CanvasContextMenu({
  target,
  paneSize,
  onClose,
  canPaste,
  snapToGrid,
  hasNodes,
  onAddNode,
  onPasteAt,
  onSelectAll,
  onAutoArrange,
  onFitView,
  onResetZoom,
  onToggleSnapToGrid,
  nodeInfo,
  onRenameNode,
  onRunFromHere,
  onRunNodeOnly,
  onRunGroup,
  onToggleGroupLock,
  onDuplicateNode,
  onCopyNode,
  onGroupSelected,
  onUngroupNode,
  onRemoveFromGroup,
  onDisconnectNode,
  onResetNodeSize,
  onDeleteNode,
  edgeInsertOptions = [],
  onInsertOnEdge,
  onDeleteEdge,
}: CanvasContextMenuProps) {
  const menuRef = React.useRef<HTMLDivElement>(null);
  const [measuredSize, setMeasuredSize] = React.useState<{ width: number; height: number }>(() => ({
    width: 232,
    height: target.kind === "pane" ? 440 : target.kind === "node" ? 320 : 132,
  }));

  React.useLayoutEffect(() => {
    const el = menuRef.current;
    if (!el) return;
    const rect = el.getBoundingClientRect();
    if (rect.width > 0 && rect.height > 0) {
      setMeasuredSize((prev) =>
        Math.abs(prev.width - rect.width) > 1 || Math.abs(prev.height - rect.height) > 1
          ? { width: rect.width, height: rect.height }
          : prev,
      );
    }
  }, [target]);

  // Register on Aiden's unified layer stack so Escape dismisses only when uncovered.
  useLayer(true, "menu", {
    onEscape: (event) => {
      event.preventDefault();
      onClose();
    },
  });

  // Focus first enabled item when opened, and dismiss on outside pointerdown.
  React.useEffect(() => {
    const el = menuRef.current;
    const firstItem = el?.querySelector<HTMLButtonElement>('[role="menuitem"]:not(:disabled)');
    firstItem?.focus();

    const onPointerDown = (event: PointerEvent) => {
      const node = event.target as HTMLElement | null;
      if (!node?.closest("[data-canvas-context-menu]")) onClose();
    };
    document.addEventListener("pointerdown", onPointerDown, true);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown, true);
    };
  }, [onClose]);

  const onMenuKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    const el = menuRef.current;
    if (!el) return;
    if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) return;
    const items = Array.from(el.querySelectorAll<HTMLButtonElement>('[role="menuitem"]:not(:disabled)'));
    if (items.length === 0) return;
    event.preventDefault();
    event.stopPropagation();
    const currentIndex = items.indexOf(document.activeElement as HTMLButtonElement);
    if (event.key === "Home") {
      items[0]?.focus();
    } else if (event.key === "End") {
      items[items.length - 1]?.focus();
    } else if (event.key === "ArrowDown") {
      const next = currentIndex < 0 ? 0 : (currentIndex + 1) % items.length;
      items[next]?.focus();
    } else if (event.key === "ArrowUp") {
      const prev = currentIndex <= 0 ? items.length - 1 : currentIndex - 1;
      items[prev]?.focus();
    }
  };

  const pos = clampContextMenuPosition({ x: target.x, y: target.y }, paneSize, measuredSize);
  const runAction = (action: () => void) => () => {
    onClose();
    action();
  };

  const label =
    target.kind === "pane"
      ? "Canvas actions"
      : target.kind === "node"
        ? "Node actions"
        : "Wire actions";

  return (
    <div
      ref={menuRef}
      data-canvas-context-menu=""
      role="menu"
      aria-label={label}
      className="absolute z-40 max-h-[min(520px,calc(100%-16px))] min-w-56 overflow-y-auto rounded-popover bg-popover p-1 shadow-popover"
      style={{ left: pos.x, top: pos.y }}
      onKeyDown={onMenuKeyDown}
      onContextMenu={(event) => event.preventDefault()}
    >
      {target.kind === "pane" ? (
        <>
          <MenuHeading>Add Node</MenuHeading>
          {ALL_MENU_NODES.map((entry) => (
            <MenuItem
              key={entry.type}
              icon={<Plus className="size-3.5" />}
              label={entry.label}
              shortcut={QUICK_ADD_NODE_SHORTCUTS[entry.type].label}
              onSelect={runAction(() => onAddNode(entry.type, target.flowPosition))}
            />
          ))}
          <MenuSeparator />
          {canPaste ? (
            <MenuItem
              icon={<ClipboardPaste className="size-3.5" />}
              label="Paste"
              onSelect={runAction(() => onPasteAt(target.flowPosition))}
            />
          ) : null}
          <MenuItem
            icon={<SquareDashedMousePointer className="size-3.5" />}
            label="Select All"
            disabled={!hasNodes}
            onSelect={runAction(onSelectAll)}
          />
          <MenuItem
            icon={<LayoutGrid className="size-3.5" />}
            label="Auto-arrange"
            disabled={!hasNodes}
            onSelect={runAction(onAutoArrange)}
          />
          <MenuSeparator />
          <MenuItem
            icon={<Maximize className="size-3.5" />}
            label="Fit View"
            shortcut="⇧1"
            onSelect={runAction(onFitView)}
          />
          <MenuItem
            icon={<Scan className="size-3.5" />}
            label="Reset Zoom (100%)"
            shortcut="⇧0"
            onSelect={runAction(onResetZoom)}
          />
          <MenuItem
            icon={<Grid2x2 className="size-3.5" />}
            label="Snap to Grid"
            checked={snapToGrid}
            onSelect={runAction(onToggleSnapToGrid)}
          />
        </>
      ) : null}

      {target.kind === "node" && nodeInfo ? (
        <>
          <MenuItem
            icon={<Pencil className="size-3.5" />}
            label="Rename node…"
            onSelect={runAction(() => onRenameNode(nodeInfo.id))}
          />

          {nodeInfo.type === "generate-image" || nodeInfo.type === "llm-prompt" ? (
            <>
              <MenuSeparator />
              <LiveGuard guard="you">
                <MenuItem
                  icon={<Play className="size-3.5" />}
                  label="Run from Here"
                  disabled={nodeInfo.running}
                  onSelect={runAction(() => onRunFromHere(nodeInfo.id))}
                />
                <MenuItem
                  icon={<Play className="size-3.5" />}
                  label="Run this node only"
                  disabled={nodeInfo.running}
                  onSelect={runAction(() => onRunNodeOnly(nodeInfo.id))}
                />
              </LiveGuard>
            </>
          ) : null}

          {nodeInfo.type === "group" ? (
            <>
              <MenuSeparator />
              {onToggleGroupLock ? (
                <MenuItem
                  icon={nodeInfo.locked ? <Unlock className="size-3.5" /> : <Lock className="size-3.5" />}
                  label={nodeInfo.locked ? "Unlock group" : "Lock group"}
                  onSelect={runAction(() => onToggleGroupLock(nodeInfo.id))}
                />
              ) : null}
              <LiveGuard guard="you">
                <MenuItem
                  icon={<Play className="size-3.5" />}
                  label="Run Group"
                  disabled={nodeInfo.running}
                  onSelect={runAction(() => onRunGroup(nodeInfo.id))}
                />
              </LiveGuard>
            </>
          ) : null}

          <MenuSeparator />
          <MenuItem
            icon={<CopyPlus className="size-3.5" />}
            label="Duplicate"
            onSelect={runAction(onDuplicateNode)}
          />
          <MenuItem
            icon={<Copy className="size-3.5" />}
            label="Copy"
            onSelect={runAction(onCopyNode)}
          />

          {nodeInfo.canGroupSelected || nodeInfo.type === "group" || nodeInfo.hasParent ? (
            <>
              <MenuSeparator />
              {nodeInfo.canGroupSelected ? (
                <MenuItem
                  icon={<FolderPlus className="size-3.5" />}
                  label="Group selected"
                  onSelect={runAction(onGroupSelected)}
                />
              ) : null}
              {nodeInfo.type === "group" ? (
                <MenuItem
                  icon={<Ungroup className="size-3.5" />}
                  label="Ungroup"
                  onSelect={runAction(() => onUngroupNode(nodeInfo.id))}
                />
              ) : null}
              {nodeInfo.hasParent ? (
                <MenuItem
                  icon={<FolderMinus className="size-3.5" />}
                  label="Remove from group"
                  onSelect={runAction(() => onRemoveFromGroup(nodeInfo.id))}
                />
              ) : null}
            </>
          ) : null}

          {nodeInfo.edgeCount > 0 || nodeInfo.hasDimensions ? (
            <>
              <MenuSeparator />
              {nodeInfo.edgeCount > 0 ? (
                <MenuItem
                  icon={<Unlink className="size-3.5" />}
                  label="Disconnect all wires"
                  onSelect={runAction(() => onDisconnectNode(nodeInfo.id))}
                />
              ) : null}
              {nodeInfo.hasDimensions ? (
                <MenuItem
                  icon={<RotateCcw className="size-3.5" />}
                  label="Reset size"
                  onSelect={runAction(() => onResetNodeSize(nodeInfo.id))}
                />
              ) : null}
            </>
          ) : null}

          <MenuSeparator />
          <MenuItem
            icon={<Trash2 className="size-3.5 text-status-red" />}
            label="Delete"
            destructive
            onSelect={runAction(() => onDeleteNode(nodeInfo.id))}
          />
        </>
      ) : null}

      {target.kind === "edge" ? (
        <>
          {edgeInsertOptions.map((option) => (
            <MenuItem
              key={option.nodeType}
              icon={option.nodeType === "llm-prompt" ? <Sparkles className="size-3.5" /> : <Scissors className="size-3.5" />}
              label={option.label}
              onSelect={runAction(() => onInsertOnEdge(target.edgeId, option, target.flowPosition))}
            />
          ))}
          {edgeInsertOptions.length > 0 ? <MenuSeparator /> : null}
          <MenuItem
            icon={<Trash2 className="size-3.5 text-status-red" />}
            label="Delete wire"
            destructive
            onSelect={runAction(() => onDeleteEdge(target.edgeId))}
          />
        </>
      ) : null}
    </div>
  );
}
