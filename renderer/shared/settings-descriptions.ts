import {
  localComputerNoun,
  runtimeComputerPlatform,
  type LocalComputerNoun,
} from "./computer-noun";
import type { SettingsSection } from "./settings-section";

/**
 * Each section's description; `computer` names this one ("Mac" on macOS).
 * Defaults to the platform this code runs on so the catalog matches the
 * sidebar and heading copy without every caller passing the host noun.
 */
export const settingsDescriptions = (
  computer: LocalComputerNoun = localComputerNoun(runtimeComputerPlatform()),
): Record<SettingsSection, string> => ({
  providers: "Choose which AI services Aiden can use for chat.",
  agentSlider:
    "Choose the model and effort behind each stop of the composer’s slider. Changes save as you make them.",
  limits:
    "Choose how long chats stay manageable, how replies wait out usage limits, and how much chats and Bots may spend.",
  subagentModels:
    "Choose default models for subagent roles, constrain allowed models, and verify response model IDs.",
  subagents: "Review built-in subagent roles and approve custom Markdown agents by digest.",
  subagentWatchdog:
    "Configure local LSP verification, the opt-in second-model subagent watchdog, and digest-approved WATCHDOG.md rules.",
  skills: "Reusable instruction sets the assistant can invoke as tools when a task matches.",
  mcp: "Connect apps and tool servers the assistant can use.",
  hooks:
    "Run your own shell commands at points in a chat, such as before a tool runs. Each one runs only after you approve it.",
  remoteAccess: `Use Aiden on this ${computer} from your phone or another computer.`,
  peerHosts: "Pair the other computers you control from here, and manage them.",
  otherApps:
    "Let apps on this computer, such as Claude Code and Codex, read your chats and work in them.",
  websearch:
    "Search current information in attended conversations. No startup or background search occurs.",
  imageGeneration: "Connect image providers and choose the models Aiden uses to make images.",
  approvals: "Choose when Aiden asks before acting, and review what it may repeat without asking.",
  appControls:
    "Ask Aiden how a feature works or to show its settings. Chat controls use the same settings and permissions as the app.",
  computerUse: "Manage Aiden’s access to native apps and your screen.",
  bots: "Manage floating Bot bubbles, Bot-to-Bot messaging, and global Bot defaults.",
  botComputers: "Give Bots a shared or dedicated Linux computer to work in, apart from yours.",
  botBubbles: "Choose whether Bot chats can shrink into floating bubbles, and where they float.",
  simulator: "Control iOS Simulator streaming, agent access, and the helper tools on this Mac.",
  memory: "Control what Aiden remembers across chats and Workspaces.",
  scheduledTasks: "Manage when Aiden works in the background.",
  geminiLive: "Set up Aiden’s real-time voice, screen context, and approved actions.",
  voice: "Set up voice input, transcription, and dictation.",
  tts: "Read Aiden’s latest response aloud with Google Gemini.",
  links: "Choose where links you click open.",
  shortcut:
    "One command map powers the app, command palette, menus, and these controls. Global shortcuts work while Aiden is in the background.",
  appearance:
    "Pick a theme, choose when Aiden uses its light or dark look, and set how wide conversations read.",
  notifications:
    "Control what desktop notification banners show when Aiden runs in the background.",
  storage: `See how much disk Aiden uses on this ${computer}, and clear out what you no longer need.`,
  chatBubbles: "Show one prompt and reply per magnetic card instead of the classic chat stream.",
  about: "App information, updates, and diagnostics.",
});

/** The shared catalog for this host, including the noun-aware `storage` and `remoteAccess` rows. */
export const SETTINGS_DESCRIPTIONS: Readonly<Record<SettingsSection, string>> =
  settingsDescriptions();
