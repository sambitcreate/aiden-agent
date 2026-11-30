// Keys that work everywhere and can't be changed in Settings: they don't use a
// modifier, or only act in one place (an approval card, Find in chat). The
// ⌘/ list and Settings → Keyboard shortcuts both show them from here; keep
// docs/keyboard.md in step.

import type { CommandCapability } from "./keybindings";

/**
 * Opens the model list from the composer's model popover. Not ⇧⌘M: that is
 * Change model (the command palette), which the app catches first.
 */
export const OTHER_MODELS_SHORTCUT = "Command+L";

export type BuiltInKeySection = "Moving around" | "In a chat" | "Design canvas" | "Create Images";

export interface BuiltInKey {
  id: string;
  title: string;
  description: string;
  /** Accelerator strings, shown with `prettyAccelerator` in order (alternatives or a pair). */
  keys: readonly string[];
  /** Another way to do the same, shown after "or". */
  alsoKeys?: readonly string[];
  section: BuiltInKeySection;
  /** Listed only while this capability is on (design mode is experimental). */
  requiresCapability?: CommandCapability;
}

export const BUILT_IN_KEYS: readonly BuiltInKey[] = [
  {
    id: "areas",
    title: "Next / previous area",
    description: "Sidebar, conversation, message box and side panel.",
    keys: ["F6", "Shift+F6"],
    section: "Moving around",
  },
  {
    id: "rows",
    title: "Move through the sidebar",
    description: "Chats or Bots; Home and End jump to the first and last. Type a title's first letters to go to it.",
    keys: ["Up", "Down"],
    section: "Moving around",
  },
  {
    id: "select-rows",
    title: "Select several chats",
    description: "In the sidebar, from the focused chat. ⌘-click (Ctrl-click on Linux) adds or removes one, Shift-click selects a run, Esc clears.",
    keys: ["Shift+Up", "Shift+Down"],
    section: "Moving around",
  },
  {
    id: "folders",
    title: "Close / open a project folder",
    description: "In the sidebar; ← on a chat goes to its folder.",
    keys: ["Left", "Right"],
    section: "Moving around",
  },
  {
    id: "row-menu",
    title: "Open a row's or message's menu",
    description: "The same menu as a right-click. The Menu key works too.",
    keys: ["Shift+F10"],
    section: "Moving around",
  },
  {
    id: "dismiss",
    title: "Close a menu, dialog or Find",
    description: "Focus goes back to where it was. In the message box, Esc stops the reply.",
    keys: ["Escape"],
    section: "Moving around",
  },
  {
    id: "send",
    title: "Send / new line",
    description: "In the message box.",
    keys: ["Return", "Shift+Return"],
    section: "In a chat",
  },
  {
    id: "slash",
    title: "Slash commands",
    description: "Type / at the start of the message box.",
    keys: ["/"],
    section: "In a chat",
  },
  {
    id: "mention",
    title: "Mention a workspace file",
    description: "Type @ in the message box; Return or Tab adds it as a chip, Backspace at the start removes the last one.",
    keys: ["@"],
    section: "In a chat",
  },
  {
    id: "edit-last",
    title: "Browse sent message history",
    description: "In an empty message box, shows earlier prompts with each paired reply; Down steps back, Return keeps the prompt, Esc restores the box, and Option+Return (Alt+Enter off macOS) edits a settled turn in a fork.",
    keys: ["Up", "Down"],
    section: "In a chat",
  },
  {
    id: "replies",
    title: "Previous / next reply",
    description: "From the conversation or an empty message box.",
    keys: ["Alt+Up", "Alt+Down"],
    section: "In a chat",
  },
  {
    id: "find-step",
    title: "Next / previous match",
    description: "While Find in chat is open.",
    keys: ["Return", "Shift+Return"],
    alsoKeys: ["Command+G", "Command+Shift+G"],
    section: "In a chat",
  },
  {
    id: "allow",
    title: "Allow once",
    description: "While an approval is waiting and the message box is empty.",
    keys: ["Command+Return"],
    section: "In a chat",
  },
  {
    id: "deny",
    title: "Deny",
    description: "Turn down the waiting approval, under the same conditions as Allow once.",
    keys: ["Command+Backspace"],
    section: "In a chat",
  },
  {
    id: "model-row-actions",
    title: "Pin a model",
    description: "On the highlighted model in a model list; pressed again, unpins it.",
    keys: ["Command+Shift+P"],
    section: "In a chat",
  },
  {
    id: "agent-slider",
    title: "Move the Agent Slider",
    description: "With the slider focused in the model popover; skips stops that can't run, and Home and End go to the first and last. Typing a letter opens the model list with it filled in.",
    keys: ["Left", "Right"],
    section: "In a chat",
  },
  {
    id: "agent-slider-other-models",
    title: "Other models",
    description: "In the model popover, opens the full model list.",
    keys: [OTHER_MODELS_SHORTCUT],
    section: "In a chat",
  },
  {
    id: "canvas-tools",
    title: "Select / Hand tool",
    description: "On the design canvas, with the canvas focused.",
    keys: ["V", "H"],
    section: "Design canvas",
    requiresCapability: "designMode",
  },
  {
    id: "canvas-note",
    title: "Add a note",
    description: "In the middle of the view, ready to type.",
    keys: ["N"],
    section: "Design canvas",
    requiresCapability: "designMode",
  },
  {
    id: "canvas-draw",
    title: "Text / Frame tool",
    description: "Click to place, or drag to size. Each drawing tool goes back to Select once it has made something.",
    keys: ["T", "F"],
    section: "Design canvas",
    requiresCapability: "designMode",
  },
  {
    id: "canvas-shapes",
    title: "Rectangle / Oval tool",
    description: "Drag to draw; Shift keeps it square or round.",
    keys: ["R", "O"],
    section: "Design canvas",
    requiresCapability: "designMode",
  },
  {
    id: "canvas-lines",
    title: "Line / Arrow tool",
    description: "Drag between two points; an end dropped on a frame stays joined to it. Shift keeps 45° steps.",
    keys: ["L", "Shift+L"],
    section: "Design canvas",
    requiresCapability: "designMode",
  },
  {
    id: "canvas-pencil",
    title: "Pencil / Pen tool",
    description: "The pen clicks corners and drags curves; Return, Esc or a double-click finishes.",
    keys: ["P", "Shift+P"],
    section: "Design canvas",
    requiresCapability: "designMode",
  },
  {
    id: "canvas-format",
    title: "Bold / Italic / Underline",
    description: "Formats the selected words in a note or text item; links, lists, size and colours are on its formatting bar.",
    keys: ["Command+B", "Command+I", "Command+U"],
    section: "Design canvas",
    requiresCapability: "designMode",
  },
  {
    id: "canvas-comment",
    title: "Comment tool",
    description: "Click an element of a page, a frame or the canvas to comment. Alt picks the element's parent; Esc leaves.",
    keys: ["C"],
    section: "Design canvas",
    requiresCapability: "designMode",
  },
  {
    id: "canvas-rename",
    title: "Rename the selected frame",
    description: "Or double-click its title. Return keeps the name, Esc cancels.",
    keys: ["F2"],
    section: "Design canvas",
    requiresCapability: "designMode",
  },
  {
    id: "canvas-side-panel",
    title: "Show / hide the side panel",
    description: "Properties, Layers and Code. In Layers, Option+Up and Option+Down reorder, or Space on a row's grip picks it up; F2 renames.",
    keys: ["I"],
    section: "Design canvas",
    requiresCapability: "designMode",
  },
  {
    id: "canvas-present",
    title: "Next / previous frame while presenting",
    description: "Space and Enter also go on, Home and End jump to the first and last frame, Esc stops presenting.",
    keys: ["Right", "Left"],
    section: "Design canvas",
    requiresCapability: "designMode",
  },
  {
    id: "canvas-undo",
    title: "Undo / redo on the canvas",
    description: "Moves, edits, pages and renames.",
    keys: ["Command+Z", "Command+Shift+Z"],
    section: "Design canvas",
    requiresCapability: "designMode",
  },
  {
    id: "canvas-duplicate",
    title: "Duplicate / remove the selection",
    description: "Delete works as well as Backspace.",
    keys: ["Command+D", "Backspace"],
    section: "Design canvas",
    requiresCapability: "designMode",
  },
  {
    id: "canvas-fit",
    title: "Fit everything / the selection",
    description: "⇧0 resets the zoom; + and - zoom in and out; M shows the minimap.",
    keys: ["Shift+1", "Shift+2"],
    section: "Design canvas",
    requiresCapability: "designMode",
  },
  {
    id: "canvas-enter",
    title: "Enter / leave a page frame",
    description: "Keys typed inside an entered page stay with that page. Return on text or a shape edits its words.",
    keys: ["Return", "Escape"],
    section: "Design canvas",
    requiresCapability: "designMode",
  },
  {
    id: "images-canvas-tools",
    title: "Select / Hand tool",
    description: "On the Create Images workflow canvas.",
    keys: ["V", "H"],
    section: "Create Images",
    requiresCapability: "createImages",
  },
  {
    id: "images-canvas-minimap",
    title: "Show / hide minimap",
    description: "Toggle the workflow overview minimap.",
    keys: ["M"],
    section: "Create Images",
    requiresCapability: "createImages",
  },
  {
    id: "images-canvas-zoom",
    title: "Zoom in / out",
    description: "Step the workflow canvas zoom in or out.",
    keys: ["=", "-"],
    section: "Create Images",
    requiresCapability: "createImages",
  },
  {
    id: "images-canvas-fit",
    title: "Reset zoom / fit workflow",
    description: "Reset zoom to 100%, or fit every node in view.",
    keys: ["Shift+0", "Shift+1"],
    section: "Create Images",
    requiresCapability: "createImages",
  },
  {
    id: "images-canvas-undo",
    title: "Undo / redo workflow edits",
    description: "Step backward or forward through node and edge changes.",
    keys: ["Command+Z", "Command+Shift+Z"],
    section: "Create Images",
    requiresCapability: "createImages",
  },
  {
    id: "images-canvas-clipboard",
    title: "Copy / paste / duplicate nodes",
    description: "Copy, paste, or duplicate the selected workflow nodes.",
    keys: ["Command+C", "Command+V", "Command+D"],
    section: "Create Images",
    requiresCapability: "createImages",
  },
  {
    id: "images-canvas-run",
    title: "Run workflow",
    description: "Run the open Create Images workflow from anywhere in the editor, including inside prompt text fields.",
    keys: ["Command+Return"],
    section: "Create Images",
    requiresCapability: "createImages",
  },
  {
    id: "images-canvas-quick-add",
    title: "Quick-add workflow nodes",
    description: "Spawn Prompt (P), Image (I), Generate (G), Output (O), LLM Prompt (L), Annotate (A), Prompt List (B), Compare (K), or Group (F) while the canvas is focused. Double-click empty canvas for searchable Quick Add.",
    keys: ["Shift+P", "Shift+I", "Shift+G", "Shift+O", "Shift+L", "Shift+A", "Shift+B", "Shift+K", "Shift+F"],
    section: "Create Images",
    requiresCapability: "createImages",
  },
  {
    id: "images-canvas-delete",
    title: "Delete selected nodes or edges",
    description: "Remove the current selection from the workflow canvas.",
    keys: ["Backspace", "Delete"],
    section: "Create Images",
    requiresCapability: "createImages",
  },
  {
    id: "images-viewer-step",
    title: "Previous / next image in viewer",
    description: "Step through gallery or node outputs while the image viewer is open. Esc closes it.",
    keys: ["Left", "Right"],
    section: "Create Images",
    requiresCapability: "createImages",
  },
];
