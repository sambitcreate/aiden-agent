import {
  COMMANDS,
  acceleratorFromKeyboardEvent,
  normalizeAccelerator,
  type CommandCapability,
  type CommandDefinition,
  type CommandId,
  type KeyboardEventLike,
  type KeyboardPlatform,
} from "../shared/keybindings";
import { isStudioPath } from "../shared/studio-routes";

export interface CommandDispatchContext {
  editable: boolean;
  fileEditor: boolean;
  terminal: boolean;
  modal: boolean;
  paletteOpen: boolean;
  composing: boolean;
  repeat: boolean;
  defaultPrevented: boolean;
  recording: boolean;
  /** Focus is in the design canvas region, on something that isn't a text field (or in its find field). */
  designCanvas: boolean;
}

export interface CommandExecutionContext {
  applicationModal: boolean;
  dialogOpen: boolean;
  foreignDialog: boolean;
  paletteOpen: boolean;
}

export function commandExecutionAllowed(
  commandId: CommandId,
  context: CommandExecutionContext,
): boolean {
  if (context.applicationModal) return false;
  if (!context.dialogOpen) return true;
  return commandId === "commandPalette.toggle" && context.paletteOpen && !context.foreignDialog;
}

export function workspaceCommandVisibility(pathname: string): {
  environment: boolean;
  terminal: boolean;
} {
  return {
    environment: pathname !== "/settings" && !isStudioPath(pathname),
    terminal:
      pathname === "/" ||
      pathname.startsWith("/chat/") ||
      /^\/bots\/[^/]+\/chat\/[^/]+$/u.test(pathname),
  };
}

export function resolveCommandForKeyEvent(
  event: KeyboardEventLike,
  bindings: Record<CommandId, string | null>,
  context: CommandDispatchContext,
  platform: KeyboardPlatform = "darwin",
): CommandId | null {
  if (context.defaultPrevented || context.composing || context.recording) return null;
  const pressed = acceleratorFromKeyboardEvent(event, platform);
  for (const definition of COMMANDS) {
    if (definition.global || definition.scope === "composer") continue;
    if (definition.focusArea === "designCanvas" && !context.designCanvas) continue;
    const binding = bindings[definition.id];
    if (!binding || pressed !== normalizeAccelerator(binding)) continue;
    if (context.repeat && !definition.allowRepeat) continue;
    if (context.modal && (definition.id !== "commandPalette.toggle" || !context.paletteOpen))
      continue;
    if (context.terminal && definition.id !== "terminal.toggle") continue;
    if (definition.scope === "fileEditor" && !context.fileEditor) continue;
    if (context.editable && !definition.allowInEditable) continue;
    return definition.id;
  }
  return null;
}

/**
 * Commands the palette may list for these capabilities; gated commands are absent, not disabled.
 * Commands that belong to what is on screen (the open chat, its folder) are absent while
 * nothing handles them, so the palette lists only what can run here.
 */
export function paletteCommands(
  capabilities: Readonly<Partial<Record<CommandCapability, boolean>>>,
  available: (commandId: CommandId) => boolean = () => true,
): CommandDefinition[] {
  return COMMANDS.filter(
    (definition) =>
      definition.showInPalette &&
      (definition.requiresCapability === undefined ||
        capabilities[definition.requiresCapability]) &&
      (!definition.paletteWhenAvailable || available(definition.id)),
  );
}
