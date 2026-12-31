import * as React from "react";
import { useQueryClient } from "@tanstack/react-query";
import { appApi, onNotification, shortcutApi } from "./ipc";
import { queryKeys, useShortcuts } from "./queries";
import {
  COMMAND_BY_ID,
  COMMAND_IDS,
  prettyAccelerator,
  type CommandId,
} from "../shared/keybindings";
import { commandExecutionAllowed, resolveCommandForKeyEvent } from "./command-system-core";
import { toast } from "../components/ui-toast";
import { useAppCapabilities } from "./app-capabilities";
import { handleAreaFocusKey } from "./focus-regions";
import { hasOpenLayer, type Layer } from "./layer-stack";

export type CommandPaletteMode =
  | "root"
  | "chats"
  | "bots"
  | "newChatIn"
  | "models"
  | "providers"
  | "settings";
type CommandHandler = () => void | Promise<void>;

export interface CommandActionsValue {
  execute: (commandId: CommandId) => boolean;
  canExecute: (commandId: CommandId) => boolean;
  register: (commandId: CommandId, handler: CommandHandler) => () => void;
  setPaletteOpen: React.Dispatch<React.SetStateAction<boolean>>;
  openMode: (mode?: CommandPaletteMode) => void;
  binding: (commandId: CommandId) => string | null;
  /** Loaded effective keybindings map, or null before shortcuts have loaded. */
  effectiveBindings: Readonly<Record<CommandId, string | null>> | null;
}

export interface CommandPaletteValue {
  open: boolean;
  mode: CommandPaletteMode;
  setOpen: (open: boolean) => void;
  openMode: (mode?: CommandPaletteMode) => void;
}

export interface CommandAvailabilityValue {
  canExecute: (commandId: CommandId) => boolean;
  handlerRevision: number;
}

interface CommandSystemValue {
  execute: (commandId: CommandId) => boolean;
  canExecute: (commandId: CommandId) => boolean;
  register: (commandId: CommandId, handler: CommandHandler) => () => void;
  palette: CommandPaletteValue;
  binding: (commandId: CommandId) => string | null;
}

const CommandActionsContext = React.createContext<CommandActionsValue | null>(null);
const CommandPaletteContext = React.createContext<CommandPaletteValue | null>(null);
const CommandAvailabilityContext = React.createContext<CommandAvailabilityValue | null>(null);
const CommandSystemContext = React.createContext<CommandSystemValue | null>(null);

function isEditable(target: EventTarget | null): boolean {
  return (
    target instanceof HTMLElement &&
    (target.matches("input, textarea, select, [contenteditable='true']") ||
      Boolean(target.closest("[contenteditable='true']")))
  );
}

/**
 * Inside the design canvas region (or a popover portalled from it), on
 * something that isn't a text field; the canvas's own find field counts (S191).
 */
function inDesignCanvas(target: HTMLElement | null): boolean {
  if (!target?.closest("[data-command-scope='designCanvas']")) return false;
  return !isEditable(target) || Boolean(target.closest("[data-design-find]"));
}

/** The command palette's name on the layer stack. */
export const COMMAND_PALETTE_LAYER = "command-palette";

const isModalLayer = (layer: Layer) => layer.kind === "modal";

function openDialogState(): { any: boolean; foreign: boolean } {
  return {
    any: hasOpenLayer(isModalLayer),
    foreign: hasOpenLayer((layer) => isModalLayer(layer) && layer.name !== COMMAND_PALETTE_LAYER),
  };
}

export function CommandSystemProvider({
  children,
  applicationModal = false,
}: {
  children: React.ReactNode;
  applicationModal?: boolean;
}) {
  const queryClient = useQueryClient();
  const capabilities = useAppCapabilities();
  const shortcuts = useShortcuts();
  const handlers = React.useRef(new Map<CommandId, CommandHandler[]>());
  const [handlerRevision, setHandlerRevision] = React.useState(0);
  const [paletteOpen, setPaletteOpen] = React.useState(false);
  const [paletteMode, setPaletteMode] = React.useState<CommandPaletteMode>("root");
  const paletteOpenRef = React.useRef(paletteOpen);
  React.useLayoutEffect(() => {
    paletteOpenRef.current = paletteOpen;
  }, [paletteOpen]);
  const bindings = React.useMemo(
    () =>
      shortcuts.data?.effective ??
      (Object.fromEntries(COMMAND_IDS.map((id) => [id, null])) as Record<CommandId, string | null>),
    [shortcuts.data?.effective],
  );

  const register = React.useCallback((commandId: CommandId, handler: CommandHandler) => {
    const list = handlers.current.get(commandId) ?? [];
    list.push(handler);
    handlers.current.set(commandId, list);
    setHandlerRevision((current) => current + 1);
    return () => {
      const current = handlers.current.get(commandId);
      if (!current) return;
      const index = current.lastIndexOf(handler);
      if (index >= 0) current.splice(index, 1);
      if (current.length === 0) handlers.current.delete(commandId);
      setHandlerRevision((revision) => revision + 1);
    };
  }, []);

  const execute = React.useCallback(
    (commandId: CommandId) => {
      const dialog = openDialogState();
      if (
        !commandExecutionAllowed(commandId, {
          applicationModal,
          dialogOpen: dialog.any,
          foreignDialog: dialog.foreign,
          paletteOpen: paletteOpenRef.current,
        })
      ) {
        return false;
      }
      if (commandId === "commandPalette.toggle") {
        setPaletteMode("root");
        setPaletteOpen((open) => !open);
        return true;
      }
      const list = handlers.current.get(commandId);
      const handler = list?.[list.length - 1];
      if (!handler) return false;
      try {
        const result = handler();
        if (result && typeof result.then === "function") {
          void result.catch((error: unknown) => {
            toast.error(
              error instanceof Error ? error.message : "The command could not be completed.",
            );
          });
        }
      } catch (error) {
        toast.error(error instanceof Error ? error.message : "The command could not be completed.");
      }
      return true;
    },
    [applicationModal],
  );
  const canExecute = React.useCallback(
    (commandId: CommandId) =>
      !applicationModal &&
      (commandId === "commandPalette.toggle" || handlers.current.has(commandId)),
    [applicationModal],
  );

  const openMode = React.useCallback(
    (mode: CommandPaletteMode = "root") => {
      if (applicationModal) return;
      setPaletteMode(mode);
      setPaletteOpen(true);
    },
    [applicationModal],
  );

  React.useLayoutEffect(() => {
    if (applicationModal && paletteOpen) setPaletteOpen(false);
  }, [applicationModal, paletteOpen]);

  React.useEffect(() => {
    const unsubscribe = shortcutApi.onChanged((snapshot) => {
      queryClient.setQueryData(queryKeys.shortcuts, snapshot);
    });
    return unsubscribe;
  }, [queryClient]);

  React.useEffect(() => {
    return onNotification<{ commandId?: unknown }>("app:command", ({ commandId }) => {
      if (typeof commandId === "string" && commandId in COMMAND_BY_ID)
        execute(commandId as CommandId);
    });
  }, [execute]);

  // Grey out the menu bar items that can't run here (no chat open, nothing to stop).
  const sentMenuCommands = React.useRef<string | null>(null);
  React.useEffect(() => {
    const timer = setTimeout(() => {
      const ids = applicationModal
        ? []
        : ["commandPalette.toggle", ...handlers.current.keys()].sort();
      const key = ids.join(" ");
      if (key === sentMenuCommands.current) return;
      sentMenuCommands.current = key;
      void appApi.setMenuCommands(ids).catch(() => {
        sentMenuCommands.current = null;
      });
    }, 80);
    return () => clearTimeout(timer);
  }, [applicationModal, handlerRevision]);

  React.useEffect(() => {
    // This effect is deliberately declared after the native-command listener.
    // Main waits for this handshake before delivering queued menu actions.
    void appApi.rendererReady().catch(() => undefined);
  }, []);

  React.useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const target = event.target instanceof HTMLElement ? event.target : null;
      // The page checks are getters, read only once a key matches a binding:
      // ordinary typing never searches the page.
      const context = {
        get editable() {
          return isEditable(target);
        },
        get fileEditor() {
          return Boolean(target?.closest("[data-command-scope='fileEditor']"));
        },
        get terminal() {
          return Boolean(target?.closest("[data-command-scope='terminal'], .ghostty-screen"));
        },
        get modal() {
          return applicationModal || hasOpenLayer(isModalLayer);
        },
        paletteOpen,
        composing: event.isComposing || event.key === "Dead",
        repeat: event.repeat,
        defaultPrevented: event.defaultPrevented,
        recording: Boolean(target?.closest("[data-shortcut-recorder='true']")),
        get designCanvas() {
          return inDesignCanvas(target);
        },
      };
      let commandId = resolveCommandForKeyEvent(event, bindings, context, capabilities.platform);
      // A focus-area command with nothing to run it (the canvas presenting, or
      // between mounts) gives the key to the command it shares it with (S202).
      if (commandId && COMMAND_BY_ID[commandId].focusArea && !handlers.current.has(commandId)) {
        commandId = resolveCommandForKeyEvent(
          event,
          bindings,
          Object.defineProperty({ ...context }, "designCanvas", { value: false }),
          capabilities.platform,
        );
      }
      if (commandId && (commandId === "commandPalette.toggle" || handlers.current.has(commandId))) {
        event.preventDefault();
        event.stopPropagation();
        execute(commandId);
        return;
      }
      // F6 must precede device/terminal input handlers that consume bubbling
      // keys, while runnable saved shortcuts above always get first refusal.
      if (!applicationModal && !context.recording && !context.composing) handleAreaFocusKey(event);
    };
    document.addEventListener("keydown", onKeyDown, true);
    return () => document.removeEventListener("keydown", onKeyDown, true);
  }, [applicationModal, bindings, capabilities.platform, execute, paletteOpen]);

  const binding = React.useCallback((commandId: CommandId) => bindings[commandId], [bindings]);

  const actionsValue = React.useMemo<CommandActionsValue>(
    () => ({
      execute,
      canExecute,
      register,
      setPaletteOpen,
      openMode,
      binding,
      effectiveBindings: shortcuts.data?.effective ?? null,
    }),
    [binding, canExecute, execute, openMode, register, shortcuts.data?.effective],
  );

  const paletteValue = React.useMemo<CommandPaletteValue>(
    () => ({
      open: paletteOpen,
      mode: paletteMode,
      setOpen: setPaletteOpen,
      openMode,
    }),
    [openMode, paletteMode, paletteOpen],
  );

  const availabilityValue = React.useMemo<CommandAvailabilityValue>(
    () => ({
      canExecute,
      handlerRevision,
    }),
    [canExecute, handlerRevision],
  );

  const value = React.useMemo<CommandSystemValue>(
    () => ({
      execute: actionsValue.execute,
      canExecute: availabilityValue.canExecute,
      register: actionsValue.register,
      palette: paletteValue,
      binding: actionsValue.binding,
    }),
    [actionsValue, availabilityValue, paletteValue],
  );

  return (
    <CommandActionsContext.Provider value={actionsValue}>
      <CommandPaletteContext.Provider value={paletteValue}>
        <CommandAvailabilityContext.Provider value={availabilityValue}>
          <CommandSystemContext.Provider value={value}>{children}</CommandSystemContext.Provider>
        </CommandAvailabilityContext.Provider>
      </CommandPaletteContext.Provider>
    </CommandActionsContext.Provider>
  );
}

export function useCommandActions(): CommandActionsValue {
  const context = React.useContext(CommandActionsContext);
  if (!context) throw new Error("useCommandActions must be used inside CommandSystemProvider");
  return context;
}

export function useCommandPalette(): CommandPaletteValue {
  const context = React.useContext(CommandPaletteContext);
  if (!context) throw new Error("useCommandPalette must be used inside CommandSystemProvider");
  return context;
}

export function useCommandAvailability(enabled = true): CommandAvailabilityValue {
  const actions = React.useContext(CommandActionsContext);
  if (!actions) {
    throw new Error("useCommandAvailability must be used inside CommandSystemProvider");
  }
  const context = enabled ? React.use(CommandAvailabilityContext) : null;
  if (context) return context;
  if (enabled) {
    throw new Error("useCommandAvailability must be used inside CommandSystemProvider");
  }
  return { canExecute: actions.canExecute, handlerRevision: 0 };
}

export function useCommandSystem(): CommandSystemValue {
  const context = React.useContext(CommandSystemContext);
  if (!context) throw new Error("useCommandSystem must be used inside CommandSystemProvider");
  return context;
}

export function useCommandHandler(
  commandId: CommandId,
  handler: CommandHandler,
  enabled = true,
): void {
  const { register } = useCommandActions();
  const handlerRef = React.useRef(handler);
  React.useEffect(() => {
    handlerRef.current = handler;
  }, [handler]);
  React.useEffect(() => {
    if (!enabled) return;
    return register(commandId, () => handlerRef.current());
  }, [commandId, enabled, register]);
}

export function useShortcutLabel(commandId: CommandId): string {
  return prettyAccelerator(useShortcutBinding(commandId));
}

/** Safe shortcut label lookup for components rendered in secondary windows outside CommandSystemProvider. */
export function useOptionalShortcutLabel(commandId: CommandId): string {
  const context = React.useContext(CommandActionsContext);
  return context ? prettyAccelerator(context.binding(commandId)) : "";
}

export function useShortcutBinding(commandId: CommandId): string | null {
  const { binding } = useCommandActions();
  return binding(commandId);
}

/**
 * `useCommandHandler` for components that also render outside
 * CommandSystemProvider (the design canvas in its own tests and secondary
 * windows): without the provider it registers nothing.
 */
export function useOptionalCommandHandler(
  commandId: CommandId,
  handler: CommandHandler,
  enabled = true,
): void {
  const register = React.useContext(CommandActionsContext)?.register;
  const handlerRef = React.useRef(handler);
  React.useEffect(() => {
    handlerRef.current = handler;
  }, [handler]);
  React.useEffect(() => {
    if (!enabled || !register) return;
    return register(commandId, () => handlerRef.current());
  }, [commandId, enabled, register]);
}

/** `useShortcutBinding` that answers null outside CommandSystemProvider. */
export function useOptionalShortcutBinding(commandId: CommandId): string | null {
  const context = React.useContext(CommandActionsContext);
  return context ? context.binding(commandId) : null;
}

/** Loaded effective shortcut map inside CommandSystemProvider, or null outside / before load. */
export function useOptionalEffectiveBindings(): Readonly<Record<CommandId, string | null>> | null {
  const context = React.useContext(CommandActionsContext);
  return context?.effectiveBindings ?? null;
}
