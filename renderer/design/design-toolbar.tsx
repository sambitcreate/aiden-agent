// The design canvas's toolbar, at its top left: the page picker, the Select
// and Hand tools, the drawing tools (Text, Frame, a Shape menu and a Draw
// menu), the Comment tool, a sticky note, and the Add menu for groups,
// workspace pages and images.

import {
  ChevronDown,
  Circle,
  Frame,
  Hand,
  MessageCircle,
  ScanSearch,
  Minus,
  MousePointer2,
  MoveUpRight,
  Pencil,
  PenTool,
  Plus,
  Square,
  StickyNote,
  Type,
} from "lucide-react";
import * as React from "react";
import { CANVAS_TOOL_SHORTCUTS, type CanvasTool } from "../canvas/canvas-keymap-core";
import {
  Button,
  Dialog,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
  Input,
} from "../components/ui";
import {
  designAppRootClass,
  designAppRootText,
  type DesignAppsSnapshot,
  type FrameworkId,
} from "../shared/design-app";
import { chatsOnPage } from "../shared/design-canvas/chat-pages";
import { canAddPage } from "../shared/design-canvas/pages";
import { prettyAccelerator } from "../shared/keybindings";
import { DESIGN_DRAW_SHORTCUTS } from "./canvas-keymap-core";
import { ComponentCardPicker, type ComponentCardSource } from "./component-card-picker";
import { DesignCommentsPanel } from "./design-comments-panel";
import type { DesignDrawTool } from "./design-drawing";
import { DESIGN_CANVAS_LIMITS, type DesignCanvas } from "../shared/design-canvas/schema";
import { useAppCapabilities } from "../lib/app-capabilities";
import { AppRoutePicker, type AppRouteSource } from "./app-route-picker";
import { useDesignAppsSnapshot } from "./design-app-chip";

export type DesignAddKind = "note" | "group" | "file" | "image";

export type DesignPageAction =
  | { type: "show"; id: string }
  | { type: "add" }
  | { type: "rename"; id: string; name: string }
  | { type: "duplicate"; id: string }
  | { type: "delete"; id: string }
  | { type: "move"; id: string; step: -1 | 1 };

export const DESIGN_NOTE_SHORTCUT = "N";
export const DESIGN_COMMENT_SHORTCUT = "C";
export const DESIGN_INSPECT_SHORTCUT = "X";

const TOOLS = [
  { tool: "select", label: "Select", Icon: MousePointer2 },
  { tool: "hand", label: "Hand", Icon: Hand },
] as const satisfies readonly { tool: CanvasTool; label: string; Icon: typeof Hand }[];

type DrawEntry = { tool: DesignDrawTool; label: string; Icon: typeof Hand };

const DRAW_TOOLS = {
  text: { tool: "text", label: "Text", Icon: Type },
  frame: { tool: "frame", label: "Frame", Icon: Frame },
  rect: { tool: "rect", label: "Rectangle", Icon: Square },
  oval: { tool: "oval", label: "Oval", Icon: Circle },
  arrow: { tool: "arrow", label: "Arrow", Icon: MoveUpRight },
  line: { tool: "line", label: "Line", Icon: Minus },
  pencil: { tool: "pencil", label: "Pencil", Icon: Pencil },
  pen: { tool: "pen", label: "Pen", Icon: PenTool },
} as const satisfies Record<DesignDrawTool, DrawEntry>;

const SHAPE_MENU: readonly DesignDrawTool[] = ["rect", "oval", "arrow", "line"];
const DRAW_MENU: readonly DesignDrawTool[] = ["pencil", "pen"];

export function DesignToolbar({
  doc,
  chatId,
  pageId,
  tool,
  onToolChange,
  commenting,
  onComment,
  inspecting = false,
  onInspect,
  onOpenComment,
  canAddFiles,
  onAdd,
  onPage,
  drawTool,
  onDraw,
  appRoutes,
  componentCards,
  onCheckConsistency,
  onAddStyles,
}: {
  doc: DesignCanvas;
  /** The chat whose canvas this is; the page picker marks its own page. */
  chatId: string;
  /** The page on screen, from the chat's view. */
  pageId: string;
  tool: CanvasTool;
  onToolChange(tool: CanvasTool): void;
  /** The drawing tool in use; it replaces the Select tool while it is. */
  drawTool: DesignDrawTool | null;
  onDraw(tool: DesignDrawTool): void;
  /** The comment tool is on; it replaces the Select tool while it is. */
  commenting: boolean;
  onComment(): void;
  /** 4a (S118): Inspect is on; like Comment, it replaces the Select tool while it is. */
  inspecting?: boolean;
  /** Shown only with live frames on. */
  onInspect?(): void;
  /** Brings a comment on screen and opens it. */
  onOpenComment(id: string): void;
  /** False while the chat's grant loads, or when its workspace cannot be framed. */
  canAddFiles: boolean;
  onAdd(kind: DesignAddKind): void;
  onPage(action: DesignPageAction): void;
  /** 3b (S87): Add ▸ Page from app…, shown with live app frames on. */
  appRoutes?: AppRouteSource;
  /** 6a (S398): Add ▸ Component cards…, shown with live app frames on. */
  componentCards?: ComponentCardSource;
  /** 5a (S224): Check consistency on this page, in the page menu; left out with live design off. */
  onCheckConsistency?(): void;
  /** 5b (S235): Add ▸ Styles frame for one of the workspace's apps; left out with live design off. */
  onAddStyles?(appRoot: string): void;
}) {
  const { designLive } = useAppCapabilities();
  const snapshot = useDesignAppsSnapshot(
    chatId,
    designLive &&
      (appRoutes !== undefined || componentCards !== undefined || onAddStyles !== undefined),
  );
  const stylesApps = designLive && onAddStyles ? styleableApps(snapshot) : [];
  // An attached server or a canvas.json url app counts, whatever the target says (M6.4).
  const hasApp =
    !!snapshot &&
    snapshot.target !== "unavailable" &&
    (snapshot.apps.length > 0 || snapshot.candidates.length > 0);
  const hasBoardApp = hasComponentBoardApp(snapshot);
  const [picking, setPicking] = React.useState(false);
  const [pickingComponents, setPickingComponents] = React.useState(false);
  const addRef = React.useRef<HTMLButtonElement | null>(null);
  return (
    <div
      role="toolbar"
      aria-label="Canvas tools"
      className="glass-surface nodrag flex max-w-full flex-wrap items-center gap-0.5 rounded-button p-1 shadow-control"
    >
      <DesignPageMenu
        doc={doc}
        chatId={chatId}
        pageId={pageId}
        onPage={onPage}
        {...(onCheckConsistency ? { onCheckConsistency } : {})}
      />
      <div aria-hidden className="mx-1 h-4 w-px shrink-0 bg-separator" />
      {TOOLS.map(({ tool: item, label, Icon }) => {
        const shortcut = CANVAS_TOOL_SHORTCUTS[item];
        const on = tool === item && !commenting && !inspecting && drawTool === null;
        return (
          <Button
            key={item}
            variant="bar"
            size="small"
            iconOnly
            aria-label={label}
            aria-pressed={on}
            aria-keyshortcuts={shortcut}
            title={`${label} (${shortcut})`}
            onClick={() => onToolChange(item)}
          >
            <Icon />
          </Button>
        );
      })}
      <div aria-hidden className="mx-1 h-4 w-px shrink-0 bg-separator" />
      <DrawToolButton entry={DRAW_TOOLS.text} drawTool={drawTool} onDraw={onDraw} />
      <DrawToolButton entry={DRAW_TOOLS.frame} drawTool={drawTool} onDraw={onDraw} />
      <DrawToolMenu label="Shapes" tools={SHAPE_MENU} drawTool={drawTool} onDraw={onDraw} />
      <DrawToolMenu label="Draw" tools={DRAW_MENU} drawTool={drawTool} onDraw={onDraw} />
      <div aria-hidden className="mx-1 h-4 w-px shrink-0 bg-separator" />
      <Button
        variant="bar"
        size="small"
        iconOnly
        aria-label="Comment"
        aria-pressed={commenting}
        aria-keyshortcuts={DESIGN_COMMENT_SHORTCUT}
        title={`Comment (${DESIGN_COMMENT_SHORTCUT})`}
        onClick={onComment}
      >
        <MessageCircle />
      </Button>
      {onInspect ? (
        <Button
          variant="bar"
          size="small"
          iconOnly
          aria-label="Inspect"
          aria-pressed={inspecting}
          aria-keyshortcuts={DESIGN_INSPECT_SHORTCUT}
          title={`Inspect (${DESIGN_INSPECT_SHORTCUT})`}
          onClick={onInspect}
        >
          <ScanSearch />
        </Button>
      ) : null}
      <DesignCommentsPanel doc={doc} onOpen={onOpenComment} />
      <div aria-hidden className="mx-1 h-4 w-px shrink-0 bg-separator" />
      <Button
        variant="bar"
        size="small"
        iconOnly
        aria-label="Note"
        aria-keyshortcuts={DESIGN_NOTE_SHORTCUT}
        title={`Note (${DESIGN_NOTE_SHORTCUT})`}
        onClick={() => onAdd("note")}
      >
        <StickyNote />
      </Button>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button ref={addRef} variant="bar" size="small" iconOnly aria-label="Add" title="Add">
            <Plus />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="start">
          <DropdownMenuItem onSelect={() => onAdd("group")}>Group</DropdownMenuItem>
          <DropdownMenuItem disabled={!canAddFiles} onSelect={() => onAdd("file")}>
            File…
          </DropdownMenuItem>
          <DropdownMenuItem disabled={!canAddFiles} onSelect={() => onAdd("image")}>
            Image…
          </DropdownMenuItem>
          {designLive && appRoutes ? (
            <DropdownMenuItem disabled={!hasApp} onSelect={() => setPicking(true)}>
              <span className="flex flex-col">
                <span>Page from app…</span>
                {hasApp ? null : (
                  <span className="text-small text-tertiary">No web app in this workspace</span>
                )}
              </span>
            </DropdownMenuItem>
          ) : null}
          {designLive && componentCards ? (
            <DropdownMenuItem
              aria-disabled={!hasBoardApp || undefined}
              className={!hasBoardApp ? "opacity-50" : undefined}
              onSelect={(event) => {
                if (!hasBoardApp) {
                  event.preventDefault();
                  return;
                }
                setPickingComponents(true);
              }}
            >
              <span className="flex flex-col">
                <span>Component cards…</span>
                {hasBoardApp ? null : (
                  <span className="text-small text-tertiary">
                    No Vite or Next.js React app in this workspace
                  </span>
                )}
              </span>
            </DropdownMenuItem>
          ) : null}
          {designLive && onAddStyles ? (
            stylesApps.length === 1 ? (
              <DropdownMenuItem onSelect={() => onAddStyles(stylesApps[0]!.appRoot)}>
                Styles frame
              </DropdownMenuItem>
            ) : stylesApps.length > 1 ? (
              <DropdownMenuSub>
                <DropdownMenuSubTrigger>Styles frame</DropdownMenuSubTrigger>
                <DropdownMenuSubContent>
                  {stylesApps.map((app) => (
                    <DropdownMenuItem key={app.appRoot} onSelect={() => onAddStyles(app.appRoot)}>
                      <span>
                        {app.framework ? `${app.framework} · ` : null}
                        <span className={designAppRootClass(app.appRoot)}>
                          {designAppRootText(app.appRoot)}
                        </span>
                      </span>
                    </DropdownMenuItem>
                  ))}
                </DropdownMenuSubContent>
              </DropdownMenuSub>
            ) : (
              <DropdownMenuItem disabled>
                <span className="flex flex-col">
                  <span>Styles frame</span>
                  <span className="text-small text-tertiary">No web app in this workspace</span>
                </span>
              </DropdownMenuItem>
            )
          ) : null}
        </DropdownMenuContent>
      </DropdownMenu>
      {designLive && appRoutes ? (
        <AppRoutePicker
          open={picking}
          onOpenChange={setPicking}
          source={appRoutes}
          returnFocus={() => addRef.current}
        />
      ) : null}
      {designLive && componentCards ? (
        <ComponentCardPicker
          open={pickingComponents}
          onOpenChange={setPickingComponents}
          source={componentCards}
          returnFocus={() => addRef.current}
        />
      ) : null}
    </div>
  );
}

const COMPONENT_BOARD_FRAMEWORKS: ReadonlySet<FrameworkId> = new Set([
  "vite",
  "tanstack-router",
  "react-router",
  "remix",
  "tanstack-start",
  "next",
]);

function hasComponentBoardApp(snapshot: DesignAppsSnapshot | null | undefined): boolean {
  if (!snapshot || snapshot.target === "unavailable") return false;
  for (const app of snapshot.apps) {
    if (app.mock || (app.framework && COMPONENT_BOARD_FRAMEWORKS.has(app.framework))) return true;
  }
  for (const candidate of snapshot.candidates) {
    if (
      candidate.mock ||
      (candidate.framework && COMPONENT_BOARD_FRAMEWORKS.has(candidate.framework))
    )
      return true;
  }
  return false;
}

/**
 * 5b (S235): the apps a Styles frame can be placed for, in the picker's order:
 * detected candidates, then started or attached apps, then canvas.json's
 * choices. None while the snapshot loads or the target is unavailable.
 */
function styleableApps(
  snapshot: DesignAppsSnapshot | null | undefined,
): { appRoot: string; framework?: string }[] {
  if (!snapshot || snapshot.target === "unavailable") return [];
  const apps = new Map<string, string | undefined>();
  for (const candidate of snapshot.candidates)
    if (!apps.has(candidate.appRoot)) apps.set(candidate.appRoot, candidate.frameworkLabel);
  for (const app of snapshot.apps)
    if (!apps.has(app.appRoot)) apps.set(app.appRoot, app.frameworkLabel);
  for (const root of snapshot.chosen) if (!apps.has(root)) apps.set(root, undefined);
  return [...apps].map(([appRoot, framework]) =>
    framework ? { appRoot, framework } : { appRoot },
  );
}

function DrawToolButton({
  entry,
  drawTool,
  onDraw,
}: {
  entry: DrawEntry;
  drawTool: DesignDrawTool | null;
  onDraw(tool: DesignDrawTool): void;
}) {
  const shortcut = DESIGN_DRAW_SHORTCUTS[entry.tool];
  const on = drawTool === entry.tool;
  const { Icon } = entry;
  return (
    <Button
      variant="bar"
      size="small"
      iconOnly
      aria-label={entry.label}
      aria-pressed={on}
      aria-keyshortcuts={shortcut}
      title={`${entry.label} (${prettyAccelerator(shortcut)})`}
      onClick={() => onDraw(entry.tool)}
    >
      <Icon />
    </Button>
  );
}

/**
 * A menu of drawing tools behind one button. The button shows the tool last
 * picked from it, and reads as pressed while any of its tools is in use.
 */
function DrawToolMenu({
  label,
  tools,
  drawTool,
  onDraw,
}: {
  label: string;
  tools: readonly DesignDrawTool[];
  drawTool: DesignDrawTool | null;
  onDraw(tool: DesignDrawTool): void;
}) {
  const [last, setLast] = React.useState<DesignDrawTool>(tools[0]!);
  const active = drawTool !== null && tools.includes(drawTool);
  // A tool picked by its key counts as picked from the menu too.
  if (active && drawTool !== last) setLast(drawTool);
  const shown = DRAW_TOOLS[active ? drawTool : last];
  const { Icon } = shown;
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button
          variant="bar"
          size="small"
          aria-label={active ? `${label}: ${shown.label}` : label}
          aria-pressed={active}
          title={label}
          className="shrink-0 gap-0.5 px-1.5"
        >
          <Icon />
          <ChevronDown aria-hidden className="size-3 text-secondary" />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" className="min-w-44">
        {tools.map((item) => {
          const entry = DRAW_TOOLS[item];
          const shortcut = DESIGN_DRAW_SHORTCUTS[item];
          const { Icon: ItemIcon } = entry;
          return (
            <DropdownMenuItem
              key={item}
              aria-keyshortcuts={shortcut}
              onSelect={() => {
                setLast(item);
                onDraw(item);
              }}
            >
              <ItemIcon aria-hidden className="size-4 text-secondary" />
              <span className="min-w-0 flex-1">{entry.label}</span>
              <span aria-hidden className="text-tertiary">
                {prettyAccelerator(shortcut)}
              </span>
            </DropdownMenuItem>
          );
        })}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

/**
 * Which chats use a page as their own, by count only (never a title or id):
 * "This chat", "This chat · N more", "1 chat", "N chats", or nothing.
 */
function pageChatsLabel(doc: DesignCanvas, pageId: string, chatId: string): string | undefined {
  const chats = chatsOnPage(doc, pageId);
  const mine = chats.includes(chatId);
  const others = chats.length - (mine ? 1 : 0);
  if (mine) return others > 0 ? `This chat · ${others} more` : "This chat";
  if (others === 0) return undefined;
  return others === 1 ? "1 chat" : `${others} chats`;
}

/** The page picker: every page with the chats that use it, and what can be done to the one on screen. */
function DesignPageMenu({
  doc,
  chatId,
  pageId,
  onPage,
  onCheckConsistency,
}: {
  doc: DesignCanvas;
  chatId: string;
  pageId: string;
  onPage(action: DesignPageAction): void;
  onCheckConsistency?(): void;
}) {
  const page = doc.pages.find((entry) => entry.id === pageId) ?? doc.pages[0]!;
  const at = doc.pages.indexOf(page);
  const [renaming, setRenaming] = React.useState(false);
  const trigger = React.useRef<HTMLButtonElement | null>(null);
  // Rename opens its dialog once the menu has closed, so the menu does not take focus back from it.
  const pendingRename = React.useRef(false);

  return (
    <>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button
            ref={trigger}
            variant="bar"
            size="small"
            aria-label={`Page: ${page.name}`}
            className="max-w-48 shrink-0"
          >
            <span className="min-w-0 truncate">{page.name}</span>
            <ChevronDown aria-hidden />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent
          align="start"
          className="max-h-[min(28rem,70vh)] min-w-56"
          onCloseAutoFocus={(event) => {
            if (!pendingRename.current) return;
            pendingRename.current = false;
            event.preventDefault();
            setRenaming(true);
          }}
        >
          <DropdownMenuLabel>Pages</DropdownMenuLabel>
          <DropdownMenuRadioGroup
            value={page.id}
            onValueChange={(id) => onPage({ type: "show", id })}
          >
            {doc.pages.map((entry) => {
              const chats = pageChatsLabel(doc, entry.id, chatId);
              return (
                <DropdownMenuRadioItem
                  key={entry.id}
                  value={entry.id}
                  textValue={entry.name}
                  aria-label={chats === undefined ? undefined : `${entry.name}, ${chats}`}
                >
                  <span className="min-w-0 flex-1 truncate">{entry.name}</span>
                  {chats === undefined ? null : (
                    <span aria-hidden className="ml-4 shrink-0 text-small text-tertiary">
                      {chats}
                    </span>
                  )}
                </DropdownMenuRadioItem>
              );
            })}
          </DropdownMenuRadioGroup>
          <DropdownMenuSeparator />
          <DropdownMenuItem disabled={!canAddPage(doc)} onSelect={() => onPage({ type: "add" })}>
            New page
          </DropdownMenuItem>
          <DropdownMenuItem
            onSelect={() => {
              pendingRename.current = true;
            }}
          >
            Rename page…
          </DropdownMenuItem>
          <DropdownMenuItem
            disabled={!canAddPage(doc)}
            onSelect={() => onPage({ type: "duplicate", id: page.id })}
          >
            Duplicate page
          </DropdownMenuItem>
          <DropdownMenuItem
            disabled={at <= 0}
            onSelect={() => onPage({ type: "move", id: page.id, step: -1 })}
          >
            Move up
          </DropdownMenuItem>
          <DropdownMenuItem
            disabled={at >= doc.pages.length - 1}
            onSelect={() => onPage({ type: "move", id: page.id, step: 1 })}
          >
            Move down
          </DropdownMenuItem>
          {onCheckConsistency ? (
            <>
              <DropdownMenuSeparator />
              <DropdownMenuItem onSelect={onCheckConsistency}>
                Check consistency on this page
              </DropdownMenuItem>
            </>
          ) : null}
          <DropdownMenuSeparator />
          <DropdownMenuItem
            color="red"
            disabled={doc.pages.length <= 1}
            onSelect={() => onPage({ type: "delete", id: page.id })}
          >
            Delete page
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      {renaming ? (
        <RenamePageDialog
          name={page.name}
          onClose={() => setRenaming(false)}
          onRename={(name) => onPage({ type: "rename", id: page.id, name })}
          returnFocus={() => trigger.current}
        />
      ) : null}
    </>
  );
}

function RenamePageDialog({
  name,
  onClose,
  onRename,
  returnFocus,
}: {
  name: string;
  onClose(): void;
  onRename(name: string): void;
  returnFocus(): HTMLElement | null;
}) {
  const [value, setValue] = React.useState(name);
  const clean = value.trim();
  const save = () => {
    if (!clean) return;
    if (clean !== name) onRename(clean);
    onClose();
  };
  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
      title="Rename page"
      confirmLabel="Rename"
      confirmDisabled={!clean}
      onConfirm={save}
      submitOnEnter
      returnFocus={returnFocus}
    >
      <Input
        aria-label="Page name"
        value={value}
        maxLength={DESIGN_CANVAS_LIMITS.pageNameChars}
        autoFocus
        onFocus={(event) => event.currentTarget.select()}
        onChange={(event) => setValue(event.target.value)}
      />
    </Dialog>
  );
}
