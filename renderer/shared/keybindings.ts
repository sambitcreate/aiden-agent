// Canonical command and keybinding contracts shared by Electron and the renderer.
// Keep this module dependency-free so the main process, React, and node:test can
// all use the exact same normalization and conflict rules.

import type { StudioFeature } from "./studio-routes.js";

/** An app capability a command can depend on: a Studio, design mode, or design mode's live app frames. */
export type CommandCapability = StudioFeature | "designMode" | "designLive";

export const COMMAND_IDS = [
  "composer.focus",
  "quickChat.toggle",
  "dictation.toggle",
  "assistant.open",
  "commandPalette.toggle",
  "chat.new",
  "chat.search",
  "chat.newIn",
  "chat.previous",
  "chat.next",
  "chat.jump.1",
  "chat.jump.2",
  "chat.jump.3",
  "chat.jump.4",
  "chat.jump.5",
  "chat.jump.6",
  "chat.jump.7",
  "chat.jump.8",
  "chat.jump.9",
  "model.change",
  "agentSlider.previous",
  "agentSlider.next",
  "provider.manage",
  "settings.search",
  "settings.open",
  "images.open",
  "workspace.openPreferredEditor",
  "workspace.openFolder",
  "sidebar.toggle",
  "terminal.toggle",
  "environment.toggle",
  "quick-view.toggle",
  "design.toggle",
  "design.expand",
  "subagents.toggleTray",
  "file.save",
  "navigate.back",
  "navigate.forward",
  "bots.open",
  "bots.search",
  "bots.bubble",
  "scheduled.open",
  "profile.open",
  "focus.sidebar",
  "focus.chat",
  "focus.panel",
  "tools.review",
  "tools.files",
  "tools.browser",
  "tools.devices",
  "tools.context",
  "tools.subagents",
  "tools.artifacts",
  "chat.rename",
  "chat.duplicate",
  "chat.delete",
  "chat.export",
  "chat.compact",
  "chat.fork",
  "chat.moveToWorkspace",
  "chat.copyLatest",
  "chat.copyLink",
  "chat.details",
  "chat.stop",
  "designCanvas.find",
  "chat.find",
  "composer.attach",
  "composer.submit",
  "composer.newline",
  "composer.submitAlternate",
  "workspace.access",
  "workspace.settings",
  "shortcuts.show",
] as const;

export type CommandId = (typeof COMMAND_IDS)[number];
export type CommandCategory = "Aiden" | "Chat" | "Navigate" | "Tools" | "Settings";
export type CommandScope = "global" | "app" | "chat" | "fileEditor" | "composer";

export interface CommandDefinition {
  id: CommandId;
  title: string;
  description: string;
  category: CommandCategory;
  keywords: string[];
  defaultBinding: string | null;
  defaultEnabled?: boolean;
  scope: CommandScope;
  global: boolean;
  allowInEditable?: boolean;
  allowRepeat?: boolean;
  nativeMenu?: boolean;
  /** Hidden from the palette, and never handled, unless this capability is on. */
  requiresCapability?: CommandCapability;
  /**
   * Listed in the palette only while something on screen handles it, such as
   * the open chat's actions; other commands show as disabled instead.
   */
  paletteWhenAvailable?: boolean;
  /**
   * Resolved only while focus is in this area (the design canvas region and its
   * popovers). It sits before the command it shares a key with, which then runs
   * everywhere else, and when no handler is registered (S191, S202).
   */
  focusArea?: "designCanvas";
  showInPalette: boolean;
  showInSettings: boolean;
}

const command = (definition: CommandDefinition) => definition;

export const COMMANDS = [
  command({
    id: "composer.focus",
    title: "Focus composer",
    description: "Bring Aiden forward and focus the message composer.",
    category: "Aiden",
    keywords: ["write", "message", "input"],
    defaultBinding: "Command+Alt+Space",
    scope: "global",
    global: true,
    allowInEditable: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "quickChat.toggle",
    title: "Toggle Quick Chat",
    description: "Open or hide the floating chat starter from anywhere.",
    category: "Aiden",
    keywords: ["floating", "quick", "starter", "ask", "spotlight", "hotkey"],
    defaultBinding: "Command+Shift+Space",
    scope: "global",
    global: true,
    allowInEditable: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "dictation.toggle",
    title: "Start or stop dictation",
    description: "Dictate into the focused app.",
    category: "Aiden",
    keywords: ["voice", "microphone", "transcribe"],
    defaultBinding: "Command+Shift+D",
    defaultEnabled: false,
    scope: "global",
    global: true,
    allowInEditable: true,
    showInPalette: false,
    showInSettings: true,
  }),
  command({
    id: "assistant.open",
    title: "Open Aiden",
    description: "Open the docked Aiden assistant.",
    category: "Aiden",
    keywords: ["assistant", "companion", "dock"],
    defaultBinding: "Command+Alt+A",
    scope: "global",
    global: true,
    allowInEditable: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "commandPalette.toggle",
    title: "Open command palette",
    description: "Search commands, chats, models, providers, and settings.",
    category: "Navigate",
    keywords: ["search", "quick", "actions"],
    defaultBinding: "Command+K",
    scope: "app",
    global: false,
    allowInEditable: true,
    nativeMenu: true,
    showInPalette: false,
    showInSettings: true,
  }),
  command({
    id: "chat.new",
    title: "New chat",
    description: "Start a new chat in the active workspace.",
    category: "Chat",
    keywords: ["conversation", "compose"],
    defaultBinding: "Command+N",
    scope: "app",
    global: false,
    nativeMenu: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "chat.search",
    title: "Search chats",
    description: "Open the palette in chat search.",
    category: "Chat",
    keywords: ["history", "conversation", "find"],
    defaultBinding: "Command+Shift+F",
    scope: "app",
    global: false,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "chat.newIn",
    title: "New chat in…",
    description: "Choose a workspace, then start a new chat there.",
    category: "Chat",
    keywords: ["conversation", "compose", "workspace", "folder", "project"],
    defaultBinding: "Command+Shift+N",
    scope: "app",
    global: false,
    nativeMenu: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "chat.previous",
    title: "Previous chat",
    description: "Open the previous chat in the sidebar.",
    category: "Chat",
    keywords: ["back", "older"],
    defaultBinding: "Command+Shift+[",
    scope: "chat",
    global: false,
    allowInEditable: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "chat.next",
    title: "Next chat",
    description: "Open the next chat in the sidebar.",
    category: "Chat",
    keywords: ["forward", "newer"],
    defaultBinding: "Command+Shift+]",
    scope: "chat",
    global: false,
    allowInEditable: true,
    showInPalette: true,
    showInSettings: true,
  }),
  ...Array.from({ length: 9 }, (_, index) =>
    command({
      id: `chat.jump.${index + 1}` as CommandId,
      title: `Open chat ${index + 1}`,
      description: `Open chat ${index + 1} in the sidebar.`,
      category: "Chat",
      keywords: ["recent", "sidebar"],
      defaultBinding: `Command+${index + 1}`,
      scope: "chat",
      global: false,
      allowInEditable: true,
      showInPalette: false,
      showInSettings: true,
    }),
  ),
  command({
    id: "model.change",
    title: "Change model",
    description: "Choose the active provider and model.",
    category: "Navigate",
    keywords: ["llm", "provider", "select"],
    defaultBinding: "Command+Shift+M",
    scope: "app",
    global: false,
    allowInEditable: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "agentSlider.previous",
    title: "Previous Agent Slider stop",
    description:
      "Move the open chat to the Agent Slider's previous stop, skipping stops that can't run.",
    category: "Chat",
    keywords: ["model", "effort", "thinking", "slower", "faster", "agent"],
    defaultBinding: "Command+Alt+[",
    scope: "chat",
    global: false,
    allowInEditable: true,
    paletteWhenAvailable: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "agentSlider.next",
    title: "Next Agent Slider stop",
    description:
      "Move the open chat to the Agent Slider's next stop, skipping stops that can't run.",
    category: "Chat",
    keywords: ["model", "effort", "thinking", "smarter", "agent"],
    defaultBinding: "Command+Alt+]",
    scope: "chat",
    global: false,
    allowInEditable: true,
    paletteWhenAvailable: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "provider.manage",
    title: "Manage providers",
    description: "Review providers and refresh their model catalogs.",
    category: "Settings",
    keywords: ["api", "connection", "models"],
    defaultBinding: null,
    scope: "app",
    global: false,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "settings.search",
    title: "Search settings",
    description: "Open quick settings search.",
    category: "Settings",
    keywords: ["preferences", "configure"],
    defaultBinding: null,
    scope: "app",
    global: false,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "settings.open",
    title: "Open Settings",
    description: "Open Aiden settings.",
    category: "Settings",
    keywords: ["preferences", "configure"],
    defaultBinding: "Command+,",
    scope: "app",
    global: false,
    nativeMenu: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "images.open",
    title: "Open Create Images",
    description: "Open image generation workflows.",
    category: "Navigate",
    keywords: ["images", "generate", "workflow", "canvas"],
    defaultBinding: null,
    scope: "app",
    global: false,
    requiresCapability: "createImages",
    showInPalette: true,
    showInSettings: false,
  }),
  command({
    id: "workspace.openPreferredEditor",
    title: "Open workspace in preferred editor",
    description: "Open the active workspace in its preferred editor.",
    category: "Tools",
    keywords: ["vscode", "cursor", "finder", "folder"],
    defaultBinding: "Command+O",
    scope: "app",
    global: false,
    nativeMenu: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "workspace.openFolder",
    title: "Open folder…",
    description: "Choose a folder with the system dialog and start the new chat there.",
    category: "Chat",
    keywords: ["workspace", "folder", "project", "add", "directory"],
    // Command+O stays Open workspace in preferred editor.
    defaultBinding: "Command+Shift+O",
    scope: "app",
    global: false,
    nativeMenu: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "sidebar.toggle",
    title: "Toggle sidebar",
    description: "Show or hide the leading sidebar.",
    category: "Navigate",
    keywords: ["collapse", "navigation"],
    defaultBinding: "Command+B",
    scope: "app",
    global: false,
    allowInEditable: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "terminal.toggle",
    title: "Toggle terminal",
    description: "Show or hide the workspace terminal.",
    category: "Tools",
    keywords: ["shell", "console"],
    defaultBinding: "Command+J",
    scope: "app",
    global: false,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "environment.toggle",
    title: "Toggle Environment",
    description: "Open the workspace tools launcher or hide the panel.",
    category: "Tools",
    keywords: ["review", "subagents", "files", "git", "changes"],
    defaultBinding: "Command+Shift+E",
    scope: "app",
    global: false,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "quick-view.toggle",
    title: "Toggle Quick View",
    description: "Show or hide the compact workspace summary.",
    category: "Tools",
    keywords: ["summary", "preview", "status", "git", "changes"],
    defaultBinding: null,
    scope: "app",
    global: false,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "design.toggle",
    title: "Toggle design mode",
    description: "Put the chat on the left and a design canvas on the right.",
    category: "Tools",
    keywords: ["design", "canvas", "layout", "mockup"],
    defaultBinding: "Command+Shift+L",
    scope: "app",
    global: false,
    allowInEditable: true,
    requiresCapability: "designMode",
    paletteWhenAvailable: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "design.expand",
    title: "Expand design canvas",
    description:
      "Collapse the sidebar so the chat and canvas fill the window, or bring the sidebar back.",
    category: "Tools",
    keywords: ["design", "canvas", "expand", "minimize", "maximize", "full", "sidebar"],
    // Figma's "minimize UI" chord. Claimed only while design mode is on.
    defaultBinding: "Command+Shift+\\",
    scope: "app",
    global: false,
    allowInEditable: true,
    requiresCapability: "designMode",
    paletteWhenAvailable: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "subagents.toggleTray",
    title: "Show running subagents",
    description: "Open or close the subagent tray above the composer while subagents are shown.",
    category: "Tools",
    keywords: ["subagents", "agents", "pill", "tray", "running"],
    // A chord that types no character, so it can work from the composer. It is
    // only claimed while the pill is on screen.
    defaultBinding: "Command+Shift+S",
    scope: "app",
    global: false,
    allowInEditable: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "file.save",
    title: "Save file",
    description: "Save the active file editor.",
    category: "Tools",
    keywords: ["write", "editor"],
    defaultBinding: "Command+S",
    scope: "fileEditor",
    global: false,
    allowInEditable: true,
    showInPalette: false,
    showInSettings: true,
  }),
  command({
    id: "navigate.back",
    title: "Go back",
    description: "Return to the previous page in Aiden.",
    category: "Navigate",
    keywords: ["history", "previous", "return"],
    defaultBinding: "Command+[",
    scope: "app",
    global: false,
    allowInEditable: true,
    paletteWhenAvailable: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "navigate.forward",
    title: "Go forward",
    description: "Go forward again after going back.",
    category: "Navigate",
    keywords: ["history", "next"],
    defaultBinding: "Command+]",
    scope: "app",
    global: false,
    allowInEditable: true,
    paletteWhenAvailable: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "bots.open",
    title: "Go to Bots",
    description: "Open the Bots home.",
    category: "Navigate",
    keywords: ["bots", "agents", "assistants"],
    defaultBinding: null,
    scope: "app",
    global: false,
    allowInEditable: true,
    paletteWhenAvailable: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "bots.search",
    title: "Open a Bot…",
    description: "Search your Bots and open one's chat.",
    category: "Navigate",
    keywords: ["bots", "agents", "find", "switch"],
    defaultBinding: null,
    scope: "app",
    global: false,
    allowInEditable: true,
    paletteWhenAvailable: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "bots.bubble",
    title: "Bubble this Bot",
    description: "Shrink the open Bot's chat into a floating bubble.",
    category: "Navigate",
    keywords: ["bots", "bubble", "head", "float", "chat head", "minimize"],
    defaultBinding: "Command+Alt+B",
    scope: "app",
    global: false,
    allowInEditable: true,
    paletteWhenAvailable: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "scheduled.open",
    title: "Go to Scheduled",
    description: "Open scheduled tasks.",
    category: "Navigate",
    keywords: ["schedule", "tasks", "cron", "routines"],
    defaultBinding: null,
    scope: "app",
    global: false,
    allowInEditable: true,
    paletteWhenAvailable: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "profile.open",
    title: "Go to Profile",
    description: "Open your profile and usage.",
    category: "Navigate",
    keywords: ["profile", "usage", "account", "me"],
    defaultBinding: null,
    scope: "app",
    global: false,
    allowInEditable: true,
    paletteWhenAvailable: true,
    showInPalette: true,
    showInSettings: true,
  }),
  ...(
    [
      [
        "focus.sidebar",
        "Focus sidebar",
        "Move focus to the sidebar's current row.",
        ["sidebar", "list", "region", "f6"],
      ],
      [
        "focus.chat",
        "Focus conversation",
        "Move focus to the conversation so arrow keys scroll it.",
        ["conversation", "transcript", "messages", "region", "f6"],
      ],
      [
        "focus.panel",
        "Focus side panel",
        "Move focus into the open side panel.",
        ["panel", "environment", "region", "f6"],
      ],
    ] as const
  ).map(([id, title, description, keywords]) =>
    command({
      id,
      title,
      description,
      category: "Navigate",
      keywords: [...keywords],
      defaultBinding: null,
      scope: "app",
      global: false,
      allowInEditable: true,
      showInPalette: true,
      showInSettings: true,
    }),
  ),
  ...(
    [
      [
        "tools.review",
        "Open Changes",
        "Show this folder's Git changes in the Environment panel.",
        ["review", "diff", "git", "changes"],
      ],
      [
        "tools.files",
        "Open Files",
        "Browse and edit this folder's files in the Environment panel.",
        ["files", "editor", "folder"],
      ],
      [
        "tools.browser",
        "Open Browser",
        "Open the shared browser in the Environment panel.",
        ["web", "browser", "preview"],
      ],
      [
        "tools.devices",
        "Open Device",
        "Open a simulator or emulator in the Environment panel.",
        ["device", "simulator", "emulator", "phone"],
      ],
      [
        "tools.context",
        "Open Context",
        "See what fills this chat's context in the Environment panel.",
        ["context", "tokens", "usage"],
      ],
      [
        "tools.subagents",
        "Open Subagents",
        "Inspect this chat's subagents in the Environment panel.",
        ["subagents", "children", "delegate"],
      ],
      [
        "tools.artifacts",
        "Open Artifacts",
        "Open this folder's artifact pages in the Environment panel.",
        ["artifacts", "pages", "dashboard"],
      ],
    ] as const
  ).map(([id, title, description, keywords]) =>
    command({
      id,
      title,
      description,
      category: "Tools",
      keywords: [...keywords],
      defaultBinding: null,
      scope: "app",
      global: false,
      allowInEditable: true,
      paletteWhenAvailable: true,
      showInPalette: true,
      showInSettings: true,
    }),
  ),
  ...(
    [
      ["chat.rename", "Rename chat…", "Rename the open chat.", ["title", "name"]],
      [
        "chat.duplicate",
        "Duplicate chat",
        "Copy the open conversation into a new chat.",
        ["clone", "copy"],
      ],
      [
        "chat.delete",
        "Delete chat…",
        "Permanently delete the open chat after you confirm.",
        ["remove", "trash"],
      ],
      [
        "chat.export",
        "Export chat",
        "Save the open chat as an Aiden chat file.",
        ["save", "file", "download"],
      ],
      [
        "chat.compact",
        "Compact chat",
        "Summarize this chat's context with the engine chosen in Settings.",
        ["context", "summarize", "tokens"],
      ],
      [
        "chat.fork",
        "Fork chat…",
        "Start a new chat from a completed turn, with or without a summary.",
        ["branch", "fork", "turn"],
      ],
      [
        "chat.moveToWorkspace",
        "Move to workspace…",
        "Move the open chat, with its history, to another workspace or No workspace.",
        ["move", "project", "folder", "attach"],
      ],
      [
        "chat.copyLatest",
        "Copy last reply",
        "Copy Aiden's latest reply in this chat.",
        ["clipboard", "response", "answer"],
      ],
      [
        "chat.copyLink",
        "Copy chat link",
        "Copy an aiden:// deep link for the open chat.",
        ["deep link", "url", "share", "bookmark", "clipboard", "aiden"],
      ],
      [
        "chat.details",
        "Chat details",
        "Review stored details for the open chat.",
        ["session", "info", "details"],
      ],
      [
        "workspace.access",
        "Change folder access",
        "Choose how much this chat may do in its folder.",
        ["permission", "access", "approval", "full"],
      ],
    ] as const
  ).map(([id, title, description, keywords]) =>
    command({
      id,
      title,
      description,
      category: "Chat",
      keywords: [...keywords],
      defaultBinding: null,
      scope: "chat",
      global: false,
      allowInEditable: true,
      paletteWhenAvailable: true,
      showInPalette: true,
      showInSettings: true,
    }),
  ),
  command({
    id: "chat.stop",
    title: "Stop reply",
    description: "Stop the reply Aiden is writing in the open chat.",
    category: "Chat",
    keywords: ["cancel", "interrupt", "halt"],
    defaultBinding: "Command+.",
    scope: "chat",
    global: false,
    allowInEditable: true,
    paletteWhenAvailable: true,
    showInPalette: true,
    showInSettings: true,
  }),
  // Before chat.find: dispatch runs the first match, so ⌘F on the design canvas
  // finds frames and stays Find in chat everywhere else (S191).
  command({
    id: "designCanvas.find",
    title: "Find a frame",
    description: "On the design canvas, find a frame on any page by its title, route or file.",
    category: "Tools",
    keywords: ["search", "frame", "canvas", "route", "page"],
    defaultBinding: "Command+F",
    scope: "chat",
    global: false,
    allowInEditable: true,
    requiresCapability: "designLive",
    focusArea: "designCanvas",
    paletteWhenAvailable: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "chat.find",
    title: "Find in chat",
    description: "Search the open conversation's text.",
    category: "Chat",
    keywords: ["search", "find", "text", "match"],
    defaultBinding: "Command+F",
    scope: "chat",
    global: false,
    allowInEditable: true,
    paletteWhenAvailable: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "workspace.settings",
    title: "Workspace settings",
    description: "Rename this workspace and choose which skills and connectors its chats can use.",
    category: "Settings",
    keywords: ["project", "skills", "connectors", "mcp", "tools", "rename", "turn off"],
    defaultBinding: "Command+Shift+,",
    scope: "app",
    global: false,
    allowInEditable: true,
    paletteWhenAvailable: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "shortcuts.show",
    title: "Keyboard shortcuts",
    description: "See every key Aiden understands, including the built-in ones.",
    category: "Aiden",
    keywords: ["keys", "cheat sheet", "hotkeys", "help", "list"],
    defaultBinding: "Command+/",
    scope: "app",
    global: false,
    allowInEditable: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "composer.attach",
    title: "Attach files…",
    description: "Choose files or images to send with your next message.",
    category: "Chat",
    keywords: ["upload", "image", "file", "attachment"],
    defaultBinding: "Command+U",
    scope: "chat",
    global: false,
    allowInEditable: true,
    paletteWhenAvailable: true,
    showInPalette: true,
    showInSettings: true,
  }),
  command({
    id: "composer.submit",
    title: "Send message",
    description: "Submit your prompt from the chat composer, Quick Chat, or side questions.",
    category: "Chat",
    keywords: ["send", "submit", "enter", "return", "message", "prompt", "composer"],
    defaultBinding: "Return",
    scope: "composer",
    global: false,
    allowInEditable: true,
    showInPalette: false,
    showInSettings: true,
  }),
  command({
    id: "composer.newline",
    title: "Insert new line",
    description: "Add a line break in the message box without sending.",
    category: "Chat",
    keywords: ["newline", "new line", "line break", "enter", "return", "composer"],
    defaultBinding: "Shift+Return",
    scope: "composer",
    global: false,
    allowInEditable: true,
    allowRepeat: true,
    showInPalette: false,
    showInSettings: true,
  }),
  command({
    id: "composer.submitAlternate",
    title: "Alternate busy send",
    description: "Use the opposite queue or steer action while a reply is running.",
    category: "Chat",
    keywords: ["send", "busy", "queue", "steer", "alternate", "enter", "return", "composer"],
    defaultBinding: "Command+Return",
    scope: "composer",
    global: false,
    allowInEditable: true,
    showInPalette: false,
    showInSettings: true,
  }),
] satisfies CommandDefinition[];

export const COMMAND_BY_ID = Object.fromEntries(COMMANDS.map((item) => [item.id, item])) as Record<
  CommandId,
  CommandDefinition
>;

export interface KeybindingOverride {
  binding?: string | null;
  disabled?: boolean;
  [key: string]: unknown;
}

export interface KeybindingOverridesV1 {
  version: 1;
  commands: Partial<Record<CommandId, KeybindingOverride>>;
  [key: string]: unknown;
}

export interface LegacyGlobalKeybindings {
  shortcutEnabled?: boolean;
  shortcutAccelerator?: string;
  dictationEnabled?: boolean;
  dictationAccelerator?: string;
  assistant?: {
    hotkeyEnabled?: boolean;
    hotkeyAccelerator?: string;
  };
}

export type GlobalShortcutState = "active" | "disabled" | "unavailable";

export interface GlobalShortcutStatus {
  commandId: CommandId;
  binding: string | null;
  state: GlobalShortcutState;
  message?: string;
}

export interface KeybindingSnapshot {
  overrides: KeybindingOverridesV1;
  effective: Record<CommandId, string | null>;
  global: GlobalShortcutStatus[];
}

export type KeybindingMutation =
  | { commandId: CommandId; binding: string; replace?: boolean }
  | { commandId: CommandId; disabled: boolean }
  | { commandId: CommandId; reset: true };

export class KeybindingValidationError extends Error {
  constructor(
    message: string,
    readonly code: "invalid" | "reserved" | "conflict" | "registration" | "future-version",
    readonly commandId?: CommandId,
  ) {
    super(message);
    this.name = "KeybindingValidationError";
  }
}

const MODIFIER_ALIASES: Record<string, "Command" | "Control" | "Alt" | "Shift"> = {
  command: "Command",
  commandorcontrol: "Command",
  cmd: "Command",
  meta: "Command",
  control: "Control",
  ctrl: "Control",
  alt: "Alt",
  option: "Alt",
  shift: "Shift",
};

const KEY_ALIASES: Record<string, string> = {
  " ": "Space",
  space: "Space",
  return: "Return",
  enter: "Return",
  escape: "Escape",
  esc: "Escape",
  arrowup: "Up",
  up: "Up",
  arrowdown: "Down",
  down: "Down",
  arrowleft: "Left",
  left: "Left",
  arrowright: "Right",
  right: "Right",
  comma: ",",
  bracketleft: "[",
  bracketright: "]",
};

const MODIFIER_ORDER = ["Command", "Control", "Alt", "Shift"] as const;

function normalizeBaseKey(raw: string): string | null {
  const lower = raw.trim().toLocaleLowerCase();
  if (KEY_ALIASES[lower]) return KEY_ALIASES[lower];
  if (/^[a-z]$/.test(lower)) return lower.toUpperCase();
  if (/^[0-9]$/.test(lower)) return lower;
  if (/^f(?:[1-9]|1[0-9]|2[0-4])$/.test(lower)) return lower.toUpperCase();
  if ([",", ".", "/", ";", "'", "[", "]", "\\", "-", "=", "`"].includes(raw.trim()))
    return raw.trim();
  return null;
}

export interface AcceleratorNormalizationOptions {
  /** Allow bare `Return` without modifiers (used only for composer-scoped commands). */
  allowBareReturn?: boolean;
}

export function normalizeAccelerator(
  value: unknown,
  options?: AcceleratorNormalizationOptions,
): string | null {
  if (typeof value !== "string" || !value.trim()) return null;
  const tokens = value
    .split("+")
    .map((token) => token.trim())
    .filter(Boolean);
  if (tokens.length === 0) return null;
  const modifiers = new Set<(typeof MODIFIER_ORDER)[number]>();
  let key: string | null = null;
  for (const token of tokens) {
    const modifier = MODIFIER_ALIASES[token.toLocaleLowerCase()];
    if (modifier) {
      modifiers.add(modifier);
      continue;
    }
    if (key) return null;
    key = normalizeBaseKey(token);
    if (!key) return null;
  }
  if (!key) return null;
  if (modifiers.size === 0) {
    return options?.allowBareReturn && key === "Return" ? "Return" : null;
  }
  return [...MODIFIER_ORDER.filter((modifier) => modifiers.has(modifier)), key].join("+");
}

export function prettyAccelerator(value: string | null | undefined): string {
  return prettyAcceleratorForPlatform(value, detectedKeyboardPlatform());
}

export type KeyboardPlatform = "darwin" | "linux" | "other";

type NavigatorWithUserAgentData = Navigator & {
  readonly userAgentData?: {
    readonly platform?: string;
  };
};

export function detectedKeyboardPlatform(): KeyboardPlatform {
  if (typeof navigator === "undefined") return "darwin";
  const browser = navigator as NavigatorWithUserAgentData;
  const identity = browser.userAgentData?.platform?.trim() || browser.userAgent || "";
  if (/linux/iu.test(identity)) return "linux";
  if (/mac|ios|iphone|ipad/iu.test(identity)) return "darwin";
  return "other";
}

export function prettyAcceleratorForPlatform(
  value: string | null | undefined,
  platform: KeyboardPlatform,
): string {
  if (!value) return "Unassigned";
  const normalized = normalizeAccelerator(value, { allowBareReturn: true }) ?? value;
  if (platform !== "darwin") {
    const labels: Record<string, string> = {
      Command: "Ctrl",
      Control: "Super",
      Alt: "Alt",
      Shift: "Shift",
      Return: "Enter",
      Escape: "Esc",
      Up: "↑",
      Down: "↓",
      Left: "←",
      Right: "→",
    };
    return normalized
      .split("+")
      .map((part) => labels[part] ?? part)
      .join("+");
  }
  const symbols: Record<string, string> = {
    Command: "⌘",
    Control: "⌃",
    Alt: "⌥",
    Shift: "⇧",
    Space: "Space",
    Return: "↩",
    Backspace: "⌫",
    Escape: "Esc",
    Up: "↑",
    Down: "↓",
    Left: "←",
    Right: "→",
  };
  return normalized
    .split("+")
    .map((part) => symbols[part] ?? part)
    .join("");
}

export function ariaKeyShortcut(value: string | null | undefined): string | undefined {
  return ariaKeyShortcutForPlatform(value, detectedKeyboardPlatform());
}

export function ariaKeyShortcutForPlatform(
  value: string | null | undefined,
  platform: KeyboardPlatform,
): string | undefined {
  const normalized = value ? normalizeAccelerator(value, { allowBareReturn: true }) : null;
  if (!normalized) return undefined;
  const replacements: Record<string, string> = {
    Command: platform === "darwin" ? "Meta" : "Control",
    Control: platform === "darwin" ? "Control" : "Meta",
    Alt: "Alt",
    Shift: "Shift",
    Return: "Enter",
    Up: "ArrowUp",
    Down: "ArrowDown",
    Left: "ArrowLeft",
    Right: "ArrowRight",
  };
  return normalized
    .split("+")
    .map((part) => replacements[part] ?? part)
    .join("+");
}

export interface KeyboardEventLike {
  key: string;
  code?: string;
  metaKey: boolean;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
}

const PUNCTUATION_KEY_BY_CODE: Record<string, string | undefined> = {
  BracketLeft: "[",
  BracketRight: "]",
  Comma: ",",
  Period: ".",
  Slash: "/",
  Semicolon: ";",
  Quote: "'",
  Backslash: "\\",
  Minus: "-",
  Equal: "=",
  Backquote: "`",
};

export function acceleratorFromKeyboardEvent(
  event: KeyboardEventLike,
  platform: KeyboardPlatform = detectedKeyboardPlatform(),
  options?: AcceleratorNormalizationOptions,
): string | null {
  let key: string | null = null;
  if (event.code === "Space" || event.key === " ") key = "Space";
  else if (event.code?.startsWith("Key") && event.code.length === 4) key = event.code.slice(3);
  else if (event.code?.startsWith("Digit") && event.code.length === 6) key = event.code.slice(5);
  else if (event.code) {
    key = PUNCTUATION_KEY_BY_CODE[event.code] ?? null;
  }
  if (!key) key = normalizeBaseKey(event.key);
  if (!key) return null;
  const modifiers = [
    platform === "darwin" ? (event.metaKey ? "Command" : null) : event.ctrlKey ? "Command" : null,
    platform === "darwin" ? (event.ctrlKey ? "Control" : null) : event.metaKey ? "Control" : null,
    event.altKey ? "Alt" : null,
    event.shiftKey ? "Shift" : null,
  ].filter((part): part is string => Boolean(part));
  if (modifiers.length > 0) return [...modifiers, key].join("+");
  return options?.allowBareReturn && key === "Return" ? "Return" : null;
}

export function matchesAccelerator(
  event: KeyboardEventLike,
  accelerator: string,
  platform: KeyboardPlatform = detectedKeyboardPlatform(),
  options?: AcceleratorNormalizationOptions,
): boolean {
  const expected = normalizeAccelerator(accelerator, options);
  return expected !== null && acceleratorFromKeyboardEvent(event, platform, options) === expected;
}

export function electronAcceleratorForPlatform(value: string, platform: NodeJS.Platform): string {
  const normalized = normalizeAccelerator(value) ?? value;
  if (platform === "darwin") return normalized;
  return normalized
    .split("+")
    .map((part) => (part === "Command" ? "CommandOrControl" : part === "Control" ? "Super" : part))
    .join("+");
}

function futureKeybindingFields(
  item: Record<string, unknown> | undefined,
): Record<string, unknown> {
  return item
    ? Object.fromEntries(
        Object.entries(item)
          .filter(([key]) => key !== "binding" && key !== "disabled")
          .map(([key, entry]) => [key, structuredClone(entry)]),
      )
    : {};
}

function futureKeybindingRootFields(
  record: Record<string, unknown> | undefined,
): Record<string, unknown> {
  return record
    ? Object.fromEntries(
        Object.entries(record)
          .filter(([key]) => key !== "version" && key !== "commands")
          .map(([key, entry]) => [key, structuredClone(entry)]),
      )
    : {};
}

export function normalizeKeybindingOverrides(value: unknown): KeybindingOverridesV1 {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return { version: 1, commands: {} };
  }
  const record = value as Record<string, unknown>;
  const result: KeybindingOverridesV1 = {
    ...futureKeybindingRootFields(record),
    version: 1,
    commands: {},
  };
  if (
    record.version !== 1 ||
    !record.commands ||
    typeof record.commands !== "object" ||
    Array.isArray(record.commands)
  )
    return result;
  for (const [id, raw] of Object.entries(record.commands as Record<string, unknown>)) {
    // A newer build may have written a command this build does not know yet.
    // Preserve that JSON value byte-for-byte at the object-property level so a
    // routine edit in an older build cannot erase the future preference.
    if (!isCommandId(id)) {
      Object.defineProperty(result.commands, id, {
        value: raw,
        enumerable: true,
        configurable: true,
        writable: true,
      });
      continue;
    }
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) continue;
    const item = raw as Record<string, unknown>;
    const allowBareReturn = COMMAND_BY_ID[id].scope === "composer";
    const binding =
      item.binding === null ? null : normalizeAccelerator(item.binding, { allowBareReturn });
    const disabled = item.disabled === true;
    const futureFields = futureKeybindingFields(item);
    if (
      binding !== null ||
      item.binding === null ||
      disabled ||
      Object.keys(futureFields).length > 0
    ) {
      result.commands[id] = {
        ...futureFields,
        ...(binding !== null || item.binding === null ? { binding } : {}),
        ...(disabled ? { disabled: true } : {}),
      };
    }
  }
  return result;
}

function legacyBinding(
  commandId: CommandId,
  legacy: LegacyGlobalKeybindings | undefined,
): KeybindingOverride | undefined {
  if (!legacy) return undefined;
  if (commandId === "composer.focus") {
    const binding = normalizeAccelerator(legacy.shortcutAccelerator);
    return {
      ...(binding ? { binding } : {}),
      ...(legacy.shortcutEnabled === false ? { disabled: true } : {}),
    };
  }
  if (commandId === "dictation.toggle") {
    const binding = normalizeAccelerator(legacy.dictationAccelerator);
    return {
      ...(binding ? { binding } : {}),
      ...(legacy.dictationEnabled !== true ? { disabled: true } : {}),
    };
  }
  if (commandId === "assistant.open") {
    const binding = normalizeAccelerator(legacy.assistant?.hotkeyAccelerator);
    return {
      ...(binding ? { binding } : {}),
      ...(legacy.assistant?.hotkeyEnabled === false ? { disabled: true } : {}),
    };
  }
  return undefined;
}

export function hasCanonicalKeybindings(value: unknown): value is KeybindingOverridesV1 {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const record = value as Record<string, unknown>;
  return (
    record.version === 1 &&
    Boolean(record.commands) &&
    typeof record.commands === "object" &&
    !Array.isArray(record.commands)
  );
}

/** A document from a newer Aiden must remain owned byte-for-byte by that version. */
export function hasFutureKeybindings(value: unknown): boolean {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const version = (value as Record<string, unknown>).version;
  return typeof version === "number" && Number.isSafeInteger(version) && version > 1;
}

export function shouldPersistCanonicalKeybindings(
  stored: unknown,
  canonical: KeybindingOverridesV1,
): boolean {
  if (hasFutureKeybindings(stored)) return false;
  return (
    !hasCanonicalKeybindings(stored) ||
    JSON.stringify(normalizeKeybindingOverrides(stored)) !== JSON.stringify(canonical)
  );
}

let unavailableCapabilities: ReadonlySet<CommandCapability> = new Set();

/**
 * Tell binding resolution which capabilities this process lacks. A command
 * whose capability is unavailable has no effective binding: it never claims
 * an accelerator, never conflicts with one the person saves, and repair never
 * writes a `disabled` override for it. Call once at startup, before the first
 * snapshot or repair; pass nothing to make every capability available again.
 */
export function setUnavailableCommandCapabilities(
  capabilities: Iterable<CommandCapability> = [],
): void {
  unavailableCapabilities = new Set(capabilities);
}

function commandUnavailable(commandId: CommandId): boolean {
  const capability = COMMAND_BY_ID[commandId].requiresCapability;
  return capability !== undefined && unavailableCapabilities.has(capability);
}

function defaultBinding(commandId: CommandId): string | null {
  const definition = COMMAND_BY_ID[commandId];
  if (commandUnavailable(commandId)) return null;
  return definition.defaultEnabled === false ? null : definition.defaultBinding;
}

function effectiveBindingFromNormalized(
  commandId: CommandId,
  overrides: KeybindingOverridesV1 | undefined,
  legacy?: LegacyGlobalKeybindings,
): string | null {
  if (commandUnavailable(commandId)) return null;
  const override =
    overrides !== undefined ? overrides.commands[commandId] : legacyBinding(commandId, legacy);
  if (override?.disabled) return null;
  if (override && "binding" in override) return override.binding ?? null;
  if (override) return COMMAND_BY_ID[commandId].defaultBinding;
  return defaultBinding(commandId);
}

export function effectiveBinding(
  commandId: CommandId,
  overrides: unknown,
  legacy?: LegacyGlobalKeybindings,
): string | null {
  const normalized = hasCanonicalKeybindings(overrides)
    ? normalizeKeybindingOverrides(overrides)
    : undefined;
  return effectiveBindingFromNormalized(commandId, normalized, legacy);
}

export function effectiveBindings(
  overrides: unknown,
  legacy?: LegacyGlobalKeybindings,
): Record<CommandId, string | null> {
  const normalized = hasCanonicalKeybindings(overrides)
    ? normalizeKeybindingOverrides(overrides)
    : undefined;
  return Object.fromEntries(
    COMMAND_IDS.map((id) => [id, effectiveBindingFromNormalized(id, normalized, legacy)]),
  ) as Record<CommandId, string | null>;
}

const RESERVED_BINDINGS = new Set([
  "Command+A",
  "Command+C",
  "Command+Q",
  "Command+H",
  "Command+Alt+H",
  "Command+Alt+I",
  "Command+M",
  "Command+W",
  "Command+X",
  "Command+V",
  "Command+Shift+V",
  "Command+Alt+Shift+V",
  "Command+Z",
  "Command+Shift+Z",
  "Command+0",
  "Command+=",
  "Command+Shift+=",
  "Command+-",
  "Command+R",
  "Command+Shift+R",
  "Command+Control+F",
  "Command+`",
]);

const FOCUS_AREA_PAIRS: ReadonlyArray<readonly [CommandId, CommandId]> = [
  ["designCanvas.find", "chat.find"],
];

function focusAreaPair(left: CommandDefinition, right: CommandDefinition): boolean {
  return FOCUS_AREA_PAIRS.some(
    ([a, b]) => (left.id === a && right.id === b) || (left.id === b && right.id === a),
  );
}

export function commandScopesOverlap(left: CommandDefinition, right: CommandDefinition): boolean {
  if (left.global || right.global) return true;
  // Electron menu accelerators are resolved before the renderer sees the key.
  // They cannot participate in the renderer's editable/file-editor scoping.
  if (left.nativeMenu || right.nativeMenu) return true;
  // Find a frame takes ⌘F only inside the canvas, and Find in chat everywhere else (S191).
  if (focusAreaPair(left, right)) return false;
  if (left.scope === right.scope) return true;
  // Composer submit/newline keys only run inside focused chat composers and never
  // conflict with non-global, non-native-menu chat, terminal, or canvas shortcuts.
  if (left.scope === "composer" || right.scope === "composer") return false;

  const appCommand = left.scope === "app" ? left : right.scope === "app" ? right : null;
  const other = appCommand === left ? right : left;
  if (appCommand) {
    if (other.scope === "fileEditor") return appCommand.allowInEditable === true;
    return true;
  }

  const chatCommand = left.scope === "chat" ? left : right.scope === "chat" ? right : null;
  const fileCommand = chatCommand === left ? right : left;
  if (chatCommand && fileCommand.scope === "fileEditor")
    return chatCommand.allowInEditable === true;
  return false;
}

/**
 * Materialize the three legacy global preferences into the canonical V1 map.
 * Legacy values win over newly introduced local defaults; colliding local
 * commands are disabled so an upgrade cannot take every global registration
 * down. The result is idempotent and stops consulting legacy fields.
 */
export function migrateLegacyKeybindings(
  currentValue: unknown,
  legacy?: LegacyGlobalKeybindings,
): KeybindingOverridesV1 {
  if (hasCanonicalKeybindings(currentValue)) return repairKeybindingOverrides(currentValue);

  const next = normalizeKeybindingOverrides(currentValue);
  const claimed = new Map<string, CommandId>();
  const introducedGlobalIds = new Set<CommandId>(INTRODUCED_DEFAULT_COMMANDS);
  const globalCommands = [
    ...COMMANDS.filter((item) => item.global && !introducedGlobalIds.has(item.id)),
    ...COMMANDS.filter((item) => item.global && introducedGlobalIds.has(item.id)),
  ];
  for (const definition of globalCommands) {
    let binding = effectiveBindingFromNormalized(definition.id, undefined, legacy);
    if (binding && (RESERVED_BINDINGS.has(binding) || claimed.has(binding))) {
      const fallback = defaultBinding(definition.id);
      binding =
        fallback && !RESERVED_BINDINGS.has(fallback) && !claimed.has(fallback) ? fallback : null;
    }
    next.commands[definition.id] = binding ? { binding, disabled: false } : { disabled: true };
    if (binding) claimed.set(binding, definition.id);
  }

  for (const definition of COMMANDS.filter((item) => !item.global)) {
    const binding = defaultBinding(definition.id);
    if (binding && claimed.has(binding)) next.commands[definition.id] = { disabled: true };
  }
  validateEffectiveBindings(effectiveBindings(next));
  return next;
}

/**
 * Commands whose default shortcut arrived after users could already save
 * custom shortcuts. A saved custom binding that already uses one of these
 * defaults wins once: the new command is saved as disabled, as legacy values
 * win over newly introduced defaults in `migrateLegacyKeybindings`.
 */
const INTRODUCED_DEFAULT_COMMANDS: readonly CommandId[] = [
  "chat.newIn",
  "workspace.openFolder",
  "model.change",
  "navigate.back",
  "navigate.forward",
  "chat.stop",
  "chat.find",
  "composer.attach",
  "subagents.toggleTray",
  "shortcuts.show",
  "workspace.settings",
  "design.toggle",
  "design.expand",
  "quickChat.toggle",
  "agentSlider.previous",
  "agentSlider.next",
  "bots.bubble",
  "designCanvas.find",
  "composer.submit",
  "composer.newline",
  "composer.submitAlternate",
];

function yieldIntroducedDefaults(next: KeybindingOverridesV1): void {
  for (const introduced of INTRODUCED_DEFAULT_COMMANDS) {
    const binding = defaultBinding(introduced);
    if (!binding || next.commands[introduced] !== undefined) continue;
    const claimed = COMMAND_IDS.some((id) => {
      const override = next.commands[id];
      return (
        id !== introduced &&
        override !== undefined &&
        !override.disabled &&
        override.binding === binding &&
        commandScopesOverlap(COMMAND_BY_ID[introduced], COMMAND_BY_ID[id])
      );
    });
    if (claimed) next.commands[introduced] = { disabled: true };
  }
}

/**
 * Repair persisted V1 values whose semantics became unsafe as more command
 * consumers moved into Electron's context-free native menu. Defaults and
 * global commands win; a conflicting custom local binding resets to its
 * catalog default, while a conflicting default local command is disabled.
 */
export function repairKeybindingOverrides(value: unknown): KeybindingOverridesV1 {
  const next = normalizeKeybindingOverrides(value);
  yieldIntroducedDefaults(next);
  const resetOrDisable = (commandId: CommandId, binding: string): void => {
    if (binding !== defaultBinding(commandId)) {
      const futureFields = futureKeybindingFields(next.commands[commandId]);
      if (Object.keys(futureFields).length > 0) {
        next.commands[commandId] = futureFields;
      } else {
        delete next.commands[commandId];
      }
    } else {
      const previous = next.commands[commandId] ?? {};
      next.commands[commandId] = { ...previous, disabled: true };
    }
  };

  for (let pass = 0; pass < COMMAND_IDS.length * 2; pass += 1) {
    const bindings = effectiveBindings(next);
    const reserved = COMMAND_IDS.find((id) => {
      const binding = bindings[id];
      return binding !== null && RESERVED_BINDINGS.has(binding);
    });
    if (reserved) {
      resetOrDisable(reserved, bindings[reserved] as string);
      continue;
    }

    let conflict: [CommandId, CommandId] | null = null;
    for (let leftIndex = 0; leftIndex < COMMAND_IDS.length; leftIndex += 1) {
      const leftId = COMMAND_IDS[leftIndex];
      const leftBinding = bindings[leftId];
      if (!leftBinding) continue;
      for (let rightIndex = leftIndex + 1; rightIndex < COMMAND_IDS.length; rightIndex += 1) {
        const rightId = COMMAND_IDS[rightIndex];
        if (
          bindings[rightId] === leftBinding &&
          commandScopesOverlap(COMMAND_BY_ID[leftId], COMMAND_BY_ID[rightId])
        ) {
          conflict = [leftId, rightId];
          break;
        }
      }
      if (conflict) break;
    }
    if (!conflict) {
      validateEffectiveBindings(bindings);
      return next;
    }

    const [leftId, rightId] = conflict;
    const leftBinding = bindings[leftId] as string;
    const rightBinding = bindings[rightId] as string;
    const leftGlobal = COMMAND_BY_ID[leftId].global;
    const rightGlobal = COMMAND_BY_ID[rightId].global;
    const leftCustom = leftBinding !== defaultBinding(leftId);
    const rightCustom = rightBinding !== defaultBinding(rightId);
    const loser =
      leftGlobal !== rightGlobal
        ? leftGlobal
          ? rightId
          : leftId
        : leftCustom !== rightCustom
          ? leftCustom
            ? leftId
            : rightId
          : rightId;
    resetOrDisable(loser, bindings[loser] as string);
  }

  throw new KeybindingValidationError("Saved shortcuts could not be repaired safely.", "conflict");
}

export function validateEffectiveBindings(bindings: Record<CommandId, string | null>): void {
  const owners = new Map<string, CommandId[]>();
  for (const id of COMMAND_IDS) {
    const binding = bindings[id];
    if (!binding) continue;
    const allowBareReturn = COMMAND_BY_ID[id].scope === "composer";
    const normalized = normalizeAccelerator(binding, { allowBareReturn });
    if (!normalized) {
      throw new KeybindingValidationError(`“${binding}” is not a valid shortcut.`, "invalid", id);
    }
    if (RESERVED_BINDINGS.has(normalized)) {
      throw new KeybindingValidationError(
        `${prettyAccelerator(normalized)} is reserved by Aiden or the operating system.`,
        "reserved",
        id,
      );
    }
    const conflicting = (owners.get(normalized) ?? []).find((existing) =>
      commandScopesOverlap(COMMAND_BY_ID[id], COMMAND_BY_ID[existing]),
    );
    if (conflicting) {
      throw new KeybindingValidationError(
        `${prettyAccelerator(normalized)} is already used by ${COMMAND_BY_ID[conflicting].title}.`,
        "conflict",
        id,
      );
    }
    owners.set(normalized, [...(owners.get(normalized) ?? []), id]);
  }
}

export function applyKeybindingMutation(
  currentValue: unknown,
  mutation: KeybindingMutation,
  legacy?: LegacyGlobalKeybindings,
): KeybindingOverridesV1 {
  if (hasFutureKeybindings(currentValue)) {
    throw new KeybindingValidationError(
      "This shortcut document was created by a newer Aiden version and cannot be edited safely.",
      "future-version",
      mutation.commandId,
    );
  }
  const current = migrateLegacyKeybindings(currentValue, legacy);
  const next: KeybindingOverridesV1 = {
    ...current,
    version: 1,
    commands: { ...current.commands },
  };
  if ("reset" in mutation) {
    const futureFields = futureKeybindingFields(next.commands[mutation.commandId]);
    if (Object.keys(futureFields).length > 0) {
      next.commands[mutation.commandId] = futureFields;
    } else {
      delete next.commands[mutation.commandId];
    }
  } else if ("binding" in mutation) {
    const allowBareReturn = COMMAND_BY_ID[mutation.commandId].scope === "composer";
    const binding = normalizeAccelerator(mutation.binding, { allowBareReturn });
    if (!binding) {
      throw new KeybindingValidationError(
        allowBareReturn
          ? "Use Return, or at least one modifier and one letter, number, function key, arrow, Return, or Space."
          : "Use at least one modifier and one letter, number, function key, arrow, Return, or Space.",
        "invalid",
        mutation.commandId,
      );
    }
    if (mutation.replace) {
      for (const id of COMMAND_IDS) {
        if (
          id !== mutation.commandId &&
          effectiveBindingFromNormalized(id, next) === binding &&
          commandScopesOverlap(COMMAND_BY_ID[mutation.commandId], COMMAND_BY_ID[id])
        ) {
          const previous = next.commands[id] ?? {};
          next.commands[id] = { ...previous, disabled: true };
        }
      }
    }
    next.commands[mutation.commandId] = {
      ...(next.commands[mutation.commandId] ?? {}),
      binding,
      disabled: false,
    };
  } else {
    const previous = next.commands[mutation.commandId] ?? {};
    const definition = COMMAND_BY_ID[mutation.commandId];
    next.commands[mutation.commandId] = {
      ...previous,
      ...(mutation.disabled === false && previous.binding == null && definition.defaultBinding
        ? { binding: definition.defaultBinding }
        : {}),
      disabled: mutation.disabled,
    };
  }
  validateEffectiveBindings(effectiveBindings(next));
  return next;
}

export function isCommandId(value: unknown): value is CommandId {
  return typeof value === "string" && (COMMAND_IDS as readonly string[]).includes(value);
}
