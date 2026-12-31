import * as React from "react";
import { AppWindow, ChevronDown, Folder, Terminal } from "lucide-react";
import {
  Button,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
  toast,
} from "./ui";
import {
  persistPreferredEditorId,
  readPreferredEditorId,
  resolvePreferredEditorId,
} from "../lib/editor-preference";
import { workspacesApi } from "../lib/ipc";
import type { ExternalEditor } from "../lib/types";
import { useCommandActions, useCommandHandler } from "../lib/command-system";
import { ariaKeyShortcut, prettyAccelerator } from "../shared/keybindings";
import { ToolbarPresence } from "./toolbar-presence";

interface OpenInEditorPickerProps {
  workspaceId?: string;
  folderPath?: string;
}

const TERMINAL_EDITOR_IDS = new Set([
  "terminal",
  "foot",
  "ghostty",
  "alacritty",
  "kitty",
  "wezterm",
]);

function EditorIcon({ editor, className }: { editor: ExternalEditor; className: string }) {
  if (editor.iconDataUrl) {
    return (
      <img
        src={editor.iconDataUrl}
        alt=""
        aria-hidden="true"
        draggable={false}
        className={className}
      />
    );
  }
  const Icon =
    editor.id === "finder" || editor.id === "file-manager"
      ? Folder
      : TERMINAL_EDITOR_IDS.has(editor.id)
        ? Terminal
        : AppWindow;
  return <Icon aria-hidden="true" className={className} />;
}

/**
 * The last editor list this window discovered. A picker that mounts again (back
 * from Settings, another chat pane) starts from it instead of an empty list, so
 * Open is there at once rather than sliding in after a fresh discovery.
 */
let lastDiscoveredEditors: ExternalEditor[] | null = null;

/**
 * Installed-editor discovery plus the remembered preferred editor for a workspace folder.
 * Shared by the toolbar picker and the Quick View Folder row; only the picker registers
 * the `workspace.openPreferredEditor` command so it is never bound twice.
 */
export function usePreferredEditor(
  workspaceId: string | undefined,
  folderPath: string | undefined,
  /** Skip the toast when discovery fails; the toolbar picker already reports it. */
  { silentDiscoveryErrors = false }: { silentDiscoveryErrors?: boolean } = {},
) {
  const [editors, setEditors] = React.useState<ExternalEditor[]>(() => lastDiscoveredEditors ?? []);
  const [storedEditorId, setStoredEditorId] = React.useState<string | null>(readPreferredEditorId);
  const [isLoading, setIsLoading] = React.useState(lastDiscoveredEditors === null);
  const mountedRef = React.useRef(false);

  const refreshEditors = React.useCallback(
    async (forceRefresh: boolean): Promise<ExternalEditor[] | null> => {
      if (mountedRef.current) setIsLoading(true);
      try {
        const discovered = await workspacesApi.externalEditors(forceRefresh);
        lastDiscoveredEditors = discovered;
        if (mountedRef.current) setEditors(discovered);
        return discovered;
      } catch (error) {
        if (mountedRef.current && !silentDiscoveryErrors) {
          toast.error(error instanceof Error ? error.message : "Couldn't find installed editors.");
        }
        return null;
      } finally {
        if (mountedRef.current) setIsLoading(false);
      }
    },
    [silentDiscoveryErrors],
  );

  React.useEffect(() => {
    mountedRef.current = true;
    void refreshEditors(false);
    return () => {
      mountedRef.current = false;
    };
  }, [refreshEditors]);

  const preferredEditorId = React.useMemo(
    () => resolvePreferredEditorId(editors, storedEditorId),
    [editors, storedEditorId],
  );
  const preferredEditor = editors.find((editor) => editor.id === preferredEditorId);

  const rememberEditor = React.useCallback((editorId: string) => {
    setStoredEditorId(editorId);
    persistPreferredEditorId(editorId);
  }, []);

  React.useEffect(() => {
    if (preferredEditorId && preferredEditorId !== storedEditorId)
      rememberEditor(preferredEditorId);
  }, [preferredEditorId, rememberEditor, storedEditorId]);

  const openInEditor = React.useCallback(
    async (editor: ExternalEditor) => {
      if (!workspaceId || !folderPath) return;
      rememberEditor(editor.id);
      try {
        await workspacesApi.openInEditor(workspaceId, editor.id);
      } catch (error) {
        toast.error(
          error instanceof Error
            ? error.message
            : `Couldn't open this workspace in ${editor.label}.`,
        );
        const refreshed = await refreshEditors(true);
        if (!refreshed) return;
        const fallbackId = resolvePreferredEditorId(refreshed, editor.id);
        if (fallbackId && fallbackId !== editor.id) rememberEditor(fallbackId);
      }
    },
    [folderPath, refreshEditors, rememberEditor, workspaceId],
  );

  const openPreferredEditor = React.useCallback(async () => {
    let editor = preferredEditor;
    if (!editor) {
      const refreshed = await refreshEditors(true);
      const resolvedId = refreshed ? resolvePreferredEditorId(refreshed, storedEditorId) : null;
      editor = refreshed?.find((candidate) => candidate.id === resolvedId);
    }
    if (editor) await openInEditor(editor);
  }, [openInEditor, preferredEditor, refreshEditors, storedEditorId]);

  return {
    editors,
    isLoading,
    preferredEditorId,
    preferredEditor,
    refreshEditors,
    openInEditor,
    openPreferredEditor,
  };
}

export function OpenInEditorPicker({ workspaceId, folderPath }: OpenInEditorPickerProps) {
  const { binding } = useCommandActions();
  const shortcutBinding = binding("workspace.openPreferredEditor");
  const shortcut = prettyAccelerator(shortcutBinding);
  const {
    editors,
    preferredEditorId,
    preferredEditor,
    refreshEditors,
    openInEditor,
    openPreferredEditor,
  } = usePreferredEditor(workspaceId, folderPath);
  useCommandHandler(
    "workspace.openPreferredEditor",
    openPreferredEditor,
    Boolean(workspaceId && folderPath && preferredEditor),
  );

  // Left out, with its divider, until there is a folder and an editor to open it in;
  // it slides in when the first discovery finishes.
  const ready = Boolean(workspaceId && folderPath && preferredEditor);
  const disabled = !preferredEditor;

  return (
    <ToolbarPresence present={ready}>
      <span className="flex items-center">
        <span aria-hidden="true" className="mx-1 h-4 w-px shrink-0 bg-separator" />
        <div
          role="group"
          aria-label="Open workspace in editor"
          className="open-in-editor-picker squircle-control squircle-action-group flex h-7 shrink-0"
        >
          <Button
            variant="bar"
            size="small"
            disabled={disabled}
            onClick={() => void openPreferredEditor()}
            aria-keyshortcuts={ariaKeyShortcut(shortcutBinding)}
            aria-label={
              preferredEditor
                ? `Open workspace in ${preferredEditor.label}`
                : "Open workspace in preferred editor"
            }
            className="h-7 border-0 px-2 text-small"
          >
            {preferredEditor ? (
              <EditorIcon editor={preferredEditor} className="size-4 shrink-0 rounded-xs" />
            ) : (
              <span
                aria-hidden="true"
                className="size-4 shrink-0 rounded-xs bg-control motion-safe:animate-pulse"
              />
            )}
            <span className="open-in-editor-label">Open</span>
          </Button>
          <span aria-hidden="true" className="my-1.5 w-px shrink-0 bg-separator/70" />
          <DropdownMenu
            onOpenChange={(open) => {
              if (open) void refreshEditors(true);
            }}
          >
            <DropdownMenuTrigger asChild>
              <Button
                iconOnly
                variant="bar"
                size="small"
                disabled={disabled}
                aria-label="Choose editor"
                className="h-7 w-6 border-0 [&_svg]:size-3.5"
              >
                <ChevronDown aria-hidden="true" />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="min-w-56">
              {editors.map((editor) => (
                <DropdownMenuItem key={editor.id} onSelect={() => void openInEditor(editor)}>
                  <EditorIcon editor={editor} className="size-4 shrink-0 rounded-[3px]" />
                  <span className="min-w-0 flex-1 truncate">{editor.label}</span>
                  {editor.id === preferredEditorId ? (
                    <span
                      className="ml-5 text-small opacity-55"
                      aria-label={
                        shortcutBinding
                          ? `Shortcut ${ariaKeyShortcut(shortcutBinding)}`
                          : "No shortcut assigned"
                      }
                    >
                      {shortcut}
                    </span>
                  ) : null}
                </DropdownMenuItem>
              ))}
            </DropdownMenuContent>
          </DropdownMenu>
        </div>
      </span>
    </ToolbarPresence>
  );
}
