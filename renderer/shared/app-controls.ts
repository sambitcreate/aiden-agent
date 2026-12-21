import { THEME_PRESETS } from "./appearance.js";

const HEX_COLOR_RE = /^#[0-9a-f]{6}$/iu;

/** Portable, inert conversation descriptors. Values and authority are always read from the host. */
export const APP_CONTROL_IDS = [
  "appearance.mode",
  "appearance.chatWidth",
  "appearance.reduceMotion",
  "memory.enabled",
  "memory.workspace",
  "webSearch.enabled",
  "skills.enabled",
  "appearance.theme",
  "models.newChat",
  // Full desktop Appearance Studio controls (desktop-only; omitted from REMOTE_APP_CONTROL_IDS on rev 74).
  "appearance.uiFontSize",
  "appearance.codeFontSize",
  "appearance.light.accent",
  "appearance.light.background",
  "appearance.light.foreground",
  "appearance.dark.accent",
  "appearance.dark.background",
  "appearance.dark.foreground",
  "appearance.light.uiFont",
  "appearance.dark.uiFont",
  "appearance.light.codeFont",
  "appearance.dark.codeFont",
  "appearance.light.contrast",
  "appearance.dark.contrast",
  "appearance.light.translucentSidebar",
  "appearance.dark.translucentSidebar",
  "appearance.dockIcon",
  "appearance.diffMarkers",
  "appearance.inlineVisuals",
  "appearance.workDetails",
  "appearance.workDetailsCollapseTiming",
  "appearance.workspacePathFormat",
  "appearance.busySendBehavior",
  "appearance.pointerCursors",
  "appearance.fontSmoothing",
  "appearance.showWorkspacePaths",
  "appearance.autoHideComposerContext",
  "appearance.showComposerContextUsage",
] as const;
export type AppControlId = (typeof APP_CONTROL_IDS)[number];
const APP_CONTROL_ID_SET: ReadonlySet<string> = new Set<string>(APP_CONTROL_IDS);
const THEME_PRESET_ID_SET: ReadonlySet<string> = new Set<string>(
  THEME_PRESETS.map((preset) => preset.id),
);
export const APP_CONTROL_TOPICS = [
  "appearance",
  "appearance-details",
  "memory",
  "web-search",
  "skills",
  "models",
] as const;
export type AppControlTopic = (typeof APP_CONTROL_TOPICS)[number];
/**
 * The vocabulary paired phones understand (Remote `chat-ui-panels-v1`). They
 * reject a whole card that carries an unknown row or topic, so newer desktop
 * controls stay off the Remote surface until a protocol revision adds them.
 */
export const REMOTE_APP_CONTROL_IDS: ReadonlySet<AppControlId> = new Set<AppControlId>([
  "appearance.mode",
  "appearance.chatWidth",
  "appearance.reduceMotion",
  "memory.enabled",
  "memory.workspace",
  "webSearch.enabled",
  "skills.enabled",
]);
export const REMOTE_APP_CONTROL_TOPICS: ReadonlySet<AppControlTopic> = new Set([
  "appearance",
  "memory",
  "web-search",
  "skills",
]);

export const APPEARANCE_COLOR_CONTROL_IDS: ReadonlySet<AppControlId> = new Set<AppControlId>([
  "appearance.light.accent",
  "appearance.light.background",
  "appearance.light.foreground",
  "appearance.dark.accent",
  "appearance.dark.background",
  "appearance.dark.foreground",
]);

export const APPEARANCE_BOOLEAN_CONTROL_IDS: ReadonlySet<AppControlId> = new Set<AppControlId>([
  "appearance.light.translucentSidebar",
  "appearance.dark.translucentSidebar",
  "appearance.pointerCursors",
  "appearance.fontSmoothing",
  "appearance.showWorkspacePaths",
  "appearance.autoHideComposerContext",
  "appearance.showComposerContextUsage",
]);

const APPEARANCE_STRING_OPTIONS: Partial<Record<AppControlId, readonly string[]>> = {
  "appearance.mode": ["light", "dark", "system"],
  "appearance.chatWidth": ["narrow", "default", "wide", "full"],
  "appearance.reduceMotion": ["on", "off", "system"],
  "appearance.light.uiFont": ["system", "rounded", "humanist"],
  "appearance.dark.uiFont": ["system", "rounded", "humanist"],
  "appearance.light.codeFont": ["sf-mono", "menlo", "monaco"],
  "appearance.dark.codeFont": ["sf-mono", "menlo", "monaco"],
  "appearance.dockIcon": ["aiden", "monochrome"],
  "appearance.diffMarkers": ["color", "symbols"],
  "appearance.inlineVisuals": ["automatic", "on_request", "off"],
  "appearance.workDetails": ["compact", "standard", "detailed", "verbose"],
  "appearance.workDetailsCollapseTiming": ["completion", "next-input"],
  "appearance.workspacePathFormat": ["middle", "end", "start"],
  "appearance.busySendBehavior": ["queue", "steer"],
};

const APPEARANCE_INTEGER_RANGES: Partial<Record<AppControlId, { min: number; max: number }>> = {
  "appearance.uiFontSize": { min: 12, max: 18 },
  "appearance.codeFontSize": { min: 10, max: 18 },
  "appearance.light.contrast": { min: 0, max: 100 },
  "appearance.dark.contrast": { min: 0, max: 100 },
};

/** Maps any control ID to the settings topic card that displays it. */
export function topicForAppControl(control: AppControlId): AppControlTopic {
  if (control === "models.newChat") return "models";
  if (control === "memory.enabled" || control === "memory.workspace") return "memory";
  if (control === "webSearch.enabled") return "web-search";
  if (control === "skills.enabled") return "skills";
  if (
    control === "appearance.mode" ||
    control === "appearance.theme" ||
    control === "appearance.chatWidth" ||
    control === "appearance.reduceMotion" ||
    control === "appearance.uiFontSize" ||
    control === "appearance.codeFontSize" ||
    APPEARANCE_COLOR_CONTROL_IDS.has(control)
  ) {
    return "appearance";
  }
  return "appearance-details";
}

/** A new-chat model value: `provider::model`. */
export function newChatModelValue(providerId: string, model: string): string {
  return `${providerId}::${model}`;
}
export function parseNewChatModelValue(
  value: string,
): { providerId: string; model: string } | undefined {
  const split = value.indexOf("::");
  if (split <= 0 || split + 2 >= value.length) return undefined;
  return { providerId: value.slice(0, split), model: value.slice(split + 2) };
}
export type AppControlValue = boolean | string;
export type AppControlPolicy = "disabled" | "ask" | "safe";
/** Preserve explicit legacy denial and fail closed for unsupported policy values. */
export function resolveAppControlPolicy(settings: {
  appControlPolicy?: unknown;
  assistant?: { settingsPermission?: unknown };
}): AppControlPolicy {
  if (settings.appControlPolicy === undefined && settings.assistant?.settingsPermission === "none")
    return "disabled";
  return settings.appControlPolicy === undefined || settings.appControlPolicy === "safe"
    ? "safe"
    : settings.appControlPolicy === "ask"
      ? "ask"
      : "disabled";
}
/**
 * Why an agent may not act under this policy, or undefined when it may. "Ask every
 * time" leaves opening and reading alone, but a change needs the person's own click.
 */
export function appControlRefusal(
  policy: AppControlPolicy,
  action: "open" | "change",
): string | undefined {
  if (policy === "disabled")
    return "App control is turned off in Settings. Ask the user to make this change directly.";
  if (policy === "ask" && action === "change")
    return 'App control is set to "Ask every time" in Settings. Ask the user to make this change directly.';
  return undefined;
}
export interface AppControlPanel {
  version: 1;
  id: string;
  topic: AppControlTopic;
  fallback: string;
  workspaceId?: string;
}
export interface AppControlRow {
  id: AppControlId;
  label: string;
  description: string;
  scope: string;
  value: AppControlValue;
  revision: string;
  kind?: "color";
  options?: { value: string; label: string }[];
  disabledReason?: string;
}
export interface AppControlSnapshot {
  version: 1;
  title: string;
  target: string;
  policy: AppControlPolicy;
  rows: AppControlRow[];
}
export interface AppControlOperation {
  control: AppControlId;
  value: AppControlValue;
  expectedRevision: string;
  operationId: string;
}
export interface AppControlReceipt {
  status: "applied" | "already_set" | "outcome_unknown";
  operationId: string;
  control: AppControlId;
  value: AppControlValue;
  scope: string;
  effective: "now" | "next_turn" | "next_session" | "after_preview";
  warning?: string;
}
export function isAppControlId(value: unknown): value is AppControlId {
  return typeof value === "string" && APP_CONTROL_ID_SET.has(value);
}
export function isAppControlTopic(value: unknown): value is AppControlTopic {
  return APP_CONTROL_TOPICS.includes(value as AppControlTopic);
}
export function parseAppControlOperation(value: unknown): AppControlOperation {
  if (!value || typeof value !== "object" || Array.isArray(value))
    throw new Error("Invalid control operation.");
  const p = value as Record<string, unknown>;
  if (
    Object.keys(p).length !== 4 ||
    !isAppControlId(p.control) ||
    (typeof p.value !== "boolean" && typeof p.value !== "string") ||
    typeof p.expectedRevision !== "string" ||
    !/^[a-zA-Z0-9_-]{1,128}$/u.test(p.expectedRevision) ||
    typeof p.operationId !== "string" ||
    !/^[a-zA-Z0-9_-]{1,128}$/u.test(p.operationId)
  ) {
    throw new Error("Invalid control operation.");
  }
  let normalizedValue: AppControlValue = p.value;
  if (p.control === "models.newChat") {
    if (
      typeof p.value !== "string" ||
      p.value.length > 300 ||
      [...p.value].some((c) => c.charCodeAt(0) < 0x20) ||
      !parseNewChatModelValue(p.value)
    )
      throw new Error("Unsupported model.");
  } else if (p.control === "appearance.theme") {
    if (typeof p.value !== "string" || !THEME_PRESET_ID_SET.has(p.value))
      throw new Error("Unsupported color theme.");
  } else if (APPEARANCE_COLOR_CONTROL_IDS.has(p.control)) {
    if (typeof p.value !== "string" || !HEX_COLOR_RE.test(p.value.trim()))
      throw new Error("Unsupported color value. Use a 6-digit hex color like #3b82f6.");
    normalizedValue = p.value.trim().toLowerCase();
  } else if (APPEARANCE_INTEGER_RANGES[p.control]) {
    const range = APPEARANCE_INTEGER_RANGES[p.control]!;
    if (typeof p.value !== "string" || !/^\d{1,3}$/u.test(p.value.trim()))
      throw new Error(
        `Unsupported numeric value. Expected an integer from ${range.min} to ${range.max}.`,
      );
    const parsed = Number.parseInt(p.value.trim(), 10);
    if (!Number.isInteger(parsed) || parsed < range.min || parsed > range.max)
      throw new Error(
        `Unsupported numeric value. Expected an integer from ${range.min} to ${range.max}.`,
      );
    normalizedValue = String(parsed);
  } else if (APPEARANCE_BOOLEAN_CONTROL_IDS.has(p.control)) {
    if (typeof p.value !== "boolean") throw new Error("A switch requires a boolean value.");
  } else if (APPEARANCE_STRING_OPTIONS[p.control]) {
    const options = APPEARANCE_STRING_OPTIONS[p.control]!;
    if (typeof p.value !== "string" || !options.includes(p.value))
      throw new Error("Unsupported preference value.");
  } else if (typeof p.value !== "boolean") throw new Error("A switch requires a boolean value.");
  return {
    control: p.control,
    value: normalizedValue,
    expectedRevision: p.expectedRevision,
    operationId: p.operationId,
  };
}
export function parseAppControlPanels(value: unknown): AppControlPanel[] | undefined {
  if (!Array.isArray(value) || value.length > 4) return undefined;
  const ids = new Set<string>();
  const panels: AppControlPanel[] = [];
  for (const entry of value) {
    if (!entry || typeof entry !== "object" || Array.isArray(entry)) return undefined;
    const p = entry as Record<string, unknown>;
    if (
      p.version !== 1 ||
      typeof p.id !== "string" ||
      !/^[a-zA-Z0-9_-]{1,128}$/u.test(p.id) ||
      ids.has(p.id) ||
      !isAppControlTopic(p.topic) ||
      typeof p.fallback !== "string" ||
      p.fallback.length > 500 ||
      (p.workspaceId !== undefined &&
        (typeof p.workspaceId !== "string" || !/^[a-zA-Z0-9_-]{1,128}$/u.test(p.workspaceId))) ||
      Object.keys(p).some(
        (key) => !["version", "id", "topic", "fallback", "workspaceId"].includes(key),
      )
    )
      return undefined;
    ids.add(p.id);
    panels.push({
      version: 1,
      id: p.id,
      topic: p.topic,
      fallback: p.fallback,
      ...(p.workspaceId ? { workspaceId: p.workspaceId as string } : {}),
    });
  }
  return panels.length ? panels : undefined;
}
