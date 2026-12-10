import { isRecord } from "../../main/shared/guards.js";
import { isLinuxTitleBarPreference, type LinuxTitleBarPreference } from "./window-chrome.js";

export type AppearanceMode = "system" | "light" | "dark";
export type AppearanceScheme = "light" | "dark";
export type ThemePresetId =
  | "aiden"
  | "slate"
  | "berry"
  | "moss"
  | "paper"
  | "calm"
  | "graphite"
  | "dusk"
  | "midnight"
  | "monochrome";
export type ThemeSelection = ThemePresetId | "custom";
export type UiFontId = "system" | "rounded" | "humanist";
export type CodeFontId = "sf-mono" | "menlo" | "monaco";
export type ReduceMotionPreference = "system" | "on" | "off";
export type DiffMarkerPreference = "color" | "symbols";
export type DockIconPreference = "aiden" | "monochrome";
export type ChatWidthPreference = "narrow" | "default" | "wide" | "full";
/** Classic continuous transcript scroll (default) or opt-in magnetic turn-by-turn card deck. */
export type ChatViewStyle = "cards" | "classic";
/** Whether the agent may draw inline visuals: on its own, only on /visualize, or never. */
export type InlineVisualsMode = "automatic" | "on_request" | "off";
export type WorkDetailsMode = "compact" | "standard" | "detailed" | "verbose";
export type WorkDetailsCollapseTiming = "completion" | "next-input";
export type BusySendPreference = "queue" | "steer";

export const WORK_DETAILS_LABELS: Record<WorkDetailsMode, string> = {
  compact: "Compact",
  standard: "Standard",
  detailed: "Detailed",
  verbose: "Verbose",
};
export const COLLAPSE_TIMING_LABELS: Record<WorkDetailsCollapseTiming, string> = {
  completion: "On completion",
  "next-input": "On next message",
};
export const BUSY_SEND_LABELS: Record<BusySendPreference, string> = {
  queue: "Queue",
  steer: "Steer",
};
export const CHAT_VIEW_STYLE_LABELS: Record<ChatViewStyle, string> = {
  cards: "Magnetic cards",
  classic: "Classic scroll",
};

export function isChatViewStyle(value: unknown): value is ChatViewStyle {
  return value === "cards" || value === "classic";
}

export function isWorkDetailsMode(value: unknown): value is WorkDetailsMode {
  return value === "compact" || value === "standard" || value === "detailed" || value === "verbose";
}
export function isWorkDetailsCollapseTiming(value: unknown): value is WorkDetailsCollapseTiming {
  return value === "completion" || value === "next-input";
}
export function isBusySendPreference(value: unknown): value is BusySendPreference {
  return value === "queue" || value === "steer";
}

export interface ThemeVariantConfig {
  preset: ThemeSelection;
  accent: string;
  background: string;
  foreground: string;
  uiFont: UiFontId;
  codeFont: CodeFontId;
  translucentSidebar: boolean;
  contrast: number;
}

export interface AppearanceConfig {
  version: 1;
  mode: AppearanceMode;
  light: ThemeVariantConfig;
  dark: ThemeVariantConfig;
  pointerCursors: boolean;
  autoHideComposerContext: boolean;
  showComposerContextUsage: boolean;
  showWorkspacePaths: boolean;
  workspacePathFormat: "middle" | "end" | "start";
  dockIcon: DockIconPreference;
  reduceMotion: ReduceMotionPreference;
  uiFontSize: number;
  codeFontSize: number;
  diffMarkers: DiffMarkerPreference;
  fontSmoothing: boolean;
  /** Maximum width of the shared transcript/composer column. */
  chatWidth: ChatWidthPreference;
  /** Magnetic turn-card view or classic continuous scroll. */
  chatViewStyle: ChatViewStyle;
  /** When the agent may draw inline visuals in desktop chats. */
  inlineVisuals: InlineVisualsMode;
  workDetails: WorkDetailsMode;
  workDetailsCollapseTiming: WorkDetailsCollapseTiming;
  /**
   * Bot chats on this device: show the Bot's tool activity while it works
   * (folded to one line when the run ends), or hide it. Unset until the
   * person chooses; see `showsBotToolActivity`.
   */
  showToolActivity?: boolean;
  busySendBehavior: BusySendPreference;
  /** Linux only: Aiden's own title bar, the desktop's, or Aiden's unless a tiling window manager runs. Applies on the next launch. */
  linuxTitleBar: LinuxTitleBarPreference;
}

export interface AppearancePreviewSnapshot {
  appearance: AppearanceConfig;
  pending: boolean;
}

interface ThemePalette {
  canvas: string;
  sidebar: string;
  raised: string;
  foreground: string;
  secondary: string;
  accent: string;
  success: string;
  warning: string;
  danger: string;
}

interface ThemePreset {
  id: ThemePresetId;
  label: string;
  light: ThemePalette;
  dark: ThemePalette;
}

const HEX_COLOR = /^#[0-9a-f]{6}$/i;
const APPEARANCE_VERSION = 1 as const;

/**
 * Chat column widths. `maxWidth` feeds `--chat-content-max-width`, which the
 * transcript, pending approvals, and composer all share so they stay aligned.
 * "Full" removes the cap; the dock inset still keeps the floating Aiden mark
 * clear on both sides.
 */
export const CHAT_WIDTH_OPTIONS: ReadonlyArray<{
  id: ChatWidthPreference;
  label: string;
  maxWidth: string;
}> = [
  { id: "narrow", label: "Narrow", maxWidth: "44rem" },
  { id: "default", label: "Default", maxWidth: "52rem" },
  { id: "wide", label: "Wide", maxWidth: "64rem" },
  { id: "full", label: "Full", maxWidth: "none" },
];

export function isInlineVisualsMode(value: unknown): value is InlineVisualsMode {
  return value === "automatic" || value === "on_request" || value === "off";
}

function isChatWidthPreference(value: unknown): value is ChatWidthPreference {
  return value === "narrow" || value === "default" || value === "wide" || value === "full";
}

export function chatContentMaxWidth(preference: ChatWidthPreference): string {
  return CHAT_WIDTH_OPTIONS.find((option) => option.id === preference)?.maxWidth ?? "52rem";
}

export const THEME_PRESETS: ReadonlyArray<ThemePreset> = [
  {
    id: "aiden",
    label: "Aiden",
    light: {
      canvas: "#F6F7F9",
      sidebar: "#EEF0F3",
      raised: "#FFFFFF",
      foreground: "#3D3F41",
      secondary: "#6B7280",
      accent: "#006AD6",
      success: "#30D158",
      warning: "#FF9F0A",
      danger: "#FF453A",
    },
    dark: {
      canvas: "#181B21",
      sidebar: "#20242C",
      raised: "#292E37",
      foreground: "#D1D4DA",
      secondary: "#9AA3AE",
      accent: "#3E97F6",
      success: "#32D17A",
      warning: "#FFB020",
      danger: "#FF5E57",
    },
  },
  {
    id: "slate",
    label: "Slate",
    light: {
      canvas: "#F2F5F9",
      sidebar: "#E6EBF2",
      raised: "#FFFFFF",
      foreground: "#3A434E",
      secondary: "#637083",
      accent: "#087581",
      success: "#2DB67D",
      warning: "#E0A72E",
      danger: "#E24D5B",
    },
    dark: {
      canvas: "#181E26",
      sidebar: "#202833",
      raised: "#29323E",
      foreground: "#D1D6DE",
      secondary: "#94A3BB",
      accent: "#21A9BE",
      success: "#35C08A",
      warning: "#D4A72C",
      danger: "#F87171",
    },
  },
  {
    id: "berry",
    label: "Berry",
    light: {
      canvas: "#FBF4F7",
      sidebar: "#F1E8EE",
      raised: "#FFFFFF",
      foreground: "#443F4A",
      secondary: "#6E6470",
      accent: "#B42C70",
      success: "#22C7A8",
      warning: "#E3A23C",
      danger: "#E24C5A",
    },
    dark: {
      canvas: "#1D1822",
      sidebar: "#251D2B",
      raised: "#2E2435",
      foreground: "#D5CFD6",
      secondary: "#A39AA6",
      accent: "#E8629F",
      success: "#32D1B2",
      warning: "#D9A441",
      danger: "#F0717A",
    },
  },
  {
    id: "moss",
    label: "Moss",
    light: {
      canvas: "#F3F6F4",
      sidebar: "#E7ECE8",
      raised: "#FFFFFF",
      foreground: "#3F4943",
      secondary: "#65736B",
      accent: "#157862",
      success: "#3DBF7D",
      warning: "#D4A22A",
      danger: "#E05353",
    },
    dark: {
      canvas: "#18201C",
      sidebar: "#202A25",
      raised: "#29342E",
      foreground: "#D1D6D3",
      secondary: "#95A39B",
      accent: "#42B596",
      success: "#47D18C",
      warning: "#D9B43A",
      danger: "#EB6B6B",
    },
  },
  {
    id: "paper",
    label: "Paper",
    light: {
      canvas: "#FBFBFA",
      sidebar: "#F5F4F1",
      raised: "#FFFFFF",
      foreground: "#373329",
      secondary: "#5A554A",
      accent: "#7E5E2A",
      success: "#3DBF7D",
      warning: "#D4A22A",
      danger: "#E05353",
    },
    dark: {
      canvas: "#242016",
      sidebar: "#2F2B21",
      raised: "#413D33",
      foreground: "#F5F4F1",
      secondary: "#B0AB9F",
      accent: "#C9A97C",
      success: "#47D18C",
      warning: "#D9B43A",
      danger: "#EB6B6B",
    },
  },
  {
    id: "calm",
    label: "Calm",
    light: {
      canvas: "#F5F4F1",
      sidebar: "#EAE7E1",
      raised: "#FBFBFA",
      foreground: "#373329",
      secondary: "#5A554A",
      accent: "#7E5B2C",
      success: "#3DBF7D",
      warning: "#D4A22A",
      danger: "#E05353",
    },
    dark: {
      canvas: "#2F2B21",
      sidebar: "#242016",
      raised: "#413D33",
      foreground: "#F5F4F1",
      secondary: "#B0AB9F",
      accent: "#D9A86C",
      success: "#47D18C",
      warning: "#D9B43A",
      danger: "#EB6B6B",
    },
  },
  {
    id: "graphite",
    label: "Graphite",
    light: {
      canvas: "#F4F4F5",
      sidebar: "#E9E9EB",
      raised: "#FFFFFF",
      foreground: "#38383B",
      secondary: "#64646A",
      accent: "#52525B",
      success: "#30D158",
      warning: "#FF9F0A",
      danger: "#FF453A",
    },
    dark: {
      canvas: "#151517",
      sidebar: "#1D1D20",
      raised: "#26262A",
      foreground: "#D4D4D8",
      secondary: "#9C9CA3",
      accent: "#A1A1AA",
      success: "#32D17A",
      warning: "#FFB020",
      danger: "#FF5E57",
    },
  },
  {
    id: "dusk",
    label: "Dusk",
    light: {
      canvas: "#EEF4F3",
      sidebar: "#E2EBEA",
      raised: "#FFFFFF",
      foreground: "#37423F",
      secondary: "#5F6E6A",
      accent: "#0F766E",
      success: "#2DB67D",
      warning: "#E0A72E",
      danger: "#E24D5B",
    },
    dark: {
      canvas: "#12201F",
      sidebar: "#18292A",
      raised: "#213335",
      foreground: "#CFE0DD",
      secondary: "#93ABA6",
      accent: "#2DD4BF",
      success: "#35C08A",
      warning: "#D4A72C",
      danger: "#F87171",
    },
  },
  {
    id: "midnight",
    label: "Midnight",
    light: {
      canvas: "#EFF2F8",
      sidebar: "#E3E8F2",
      raised: "#FFFFFF",
      foreground: "#38405A",
      secondary: "#5F6880",
      accent: "#3B5BA9",
      success: "#30D158",
      warning: "#FF9F0A",
      danger: "#FF453A",
    },
    dark: {
      canvas: "#141826",
      sidebar: "#1B2133",
      raised: "#262D42",
      foreground: "#D2D8E6",
      secondary: "#94A0BC",
      accent: "#7FA0F0",
      success: "#32D17A",
      warning: "#FFB020",
      danger: "#FF5E57",
    },
  },
  {
    id: "monochrome",
    label: "Monochrome",
    light: {
      canvas: "#FFFFFF",
      sidebar: "#F5F5F5",
      raised: "#FFFFFF",
      foreground: "#000000",
      secondary: "#525252",
      accent: "#000000",
      success: "#00906C",
      warning: "#B58A00",
      danger: "#D70022",
    },
    dark: {
      canvas: "#0A0A0A",
      sidebar: "#141414",
      raised: "#1F1F1F",
      foreground: "#FFFFFF",
      secondary: "#A3A3A3",
      accent: "#FFFFFF",
      success: "#2FBF8F",
      warning: "#FFD60A",
      danger: "#FF4D5E",
    },
  },
];

const PRESETS_BY_ID = Object.fromEntries(
  THEME_PRESETS.map((preset) => [preset.id, preset]),
) as Record<ThemePresetId, ThemePreset>;

function clamp(value: number, minimum: number, maximum: number): number {
  return Math.min(maximum, Math.max(minimum, value));
}

function cloneVariant(value: ThemeVariantConfig): ThemeVariantConfig {
  return { ...value };
}

export function getPresetVariant(id: ThemePresetId, scheme: AppearanceScheme): ThemeVariantConfig {
  const palette = PRESETS_BY_ID[id][scheme];
  return {
    preset: id,
    accent: palette.accent,
    background: palette.canvas,
    foreground: palette.foreground,
    uiFont: "system",
    codeFont: "sf-mono",
    translucentSidebar: true,
    contrast: scheme === "light" ? 45 : 60,
  };
}

const DEFAULT_APPEARANCE: AppearanceConfig = {
  version: APPEARANCE_VERSION,
  mode: "system",
  light: getPresetVariant("aiden", "light"),
  dark: getPresetVariant("aiden", "dark"),
  pointerCursors: false,
  autoHideComposerContext: true,
  showComposerContextUsage: true,
  showWorkspacePaths: false,
  workspacePathFormat: "middle",
  dockIcon: "aiden",
  reduceMotion: "system",
  uiFontSize: 14,
  codeFontSize: 12,
  diffMarkers: "symbols",
  fontSmoothing: true,
  chatWidth: "default",
  chatViewStyle: "classic",
  inlineVisuals: "automatic",
  workDetails: "standard",
  workDetailsCollapseTiming: "completion",
  busySendBehavior: "queue",
  linuxTitleBar: "auto",
};

export function createDefaultAppearanceConfig(): AppearanceConfig {
  return {
    ...DEFAULT_APPEARANCE,
    light: cloneVariant(DEFAULT_APPEARANCE.light),
    dark: cloneVariant(DEFAULT_APPEARANCE.dark),
  };
}

function isThemePresetId(value: unknown): value is ThemePresetId {
  return THEME_PRESETS.some((preset) => preset.id === value);
}

function isUiFontId(value: unknown): value is UiFontId {
  return value === "system" || value === "rounded" || value === "humanist";
}

function isCodeFontId(value: unknown): value is CodeFontId {
  return value === "sf-mono" || value === "menlo" || value === "monaco";
}

function normalizeVariant(value: unknown, fallback: ThemeVariantConfig): ThemeVariantConfig {
  if (!isRecord(value)) return cloneVariant(fallback);
  const preset =
    value.preset === "custom" || isThemePresetId(value.preset) ? value.preset : fallback.preset;
  return {
    preset,
    accent:
      typeof value.accent === "string" && HEX_COLOR.test(value.accent)
        ? value.accent.toUpperCase()
        : fallback.accent,
    background:
      typeof value.background === "string" && HEX_COLOR.test(value.background)
        ? value.background.toUpperCase()
        : fallback.background,
    foreground:
      typeof value.foreground === "string" && HEX_COLOR.test(value.foreground)
        ? value.foreground.toUpperCase()
        : fallback.foreground,
    uiFont: isUiFontId(value.uiFont) ? value.uiFont : fallback.uiFont,
    codeFont: isCodeFontId(value.codeFont) ? value.codeFont : fallback.codeFont,
    translucentSidebar:
      typeof value.translucentSidebar === "boolean"
        ? value.translucentSidebar
        : fallback.translucentSidebar,
    contrast:
      typeof value.contrast === "number" && Number.isFinite(value.contrast)
        ? clamp(Math.round(value.contrast), 0, 100)
        : fallback.contrast,
  };
}

function normalizeStoredVariant(
  value: unknown,
  fallback: ThemeVariantConfig,
  scheme: AppearanceScheme,
): ThemeVariantConfig {
  if (isRecord(value) && isThemePresetId(value.preset)) {
    return getPresetVariant(value.preset, scheme);
  }
  return normalizeVariant(value, fallback);
}

export function normalizeAppearanceConfig(value: unknown): AppearanceConfig {
  const fallback = createDefaultAppearanceConfig();
  if (!isRecord(value)) return fallback;
  return {
    version: APPEARANCE_VERSION,
    mode:
      value.mode === "light" || value.mode === "dark" || value.mode === "system"
        ? value.mode
        : fallback.mode,
    light: normalizeStoredVariant(value.light, fallback.light, "light"),
    dark: normalizeStoredVariant(value.dark, fallback.dark, "dark"),
    pointerCursors:
      typeof value.pointerCursors === "boolean" ? value.pointerCursors : fallback.pointerCursors,
    autoHideComposerContext:
      typeof value.autoHideComposerContext === "boolean"
        ? value.autoHideComposerContext
        : fallback.autoHideComposerContext,
    showComposerContextUsage:
      typeof value.showComposerContextUsage === "boolean" ? value.showComposerContextUsage : true,
    showWorkspacePaths:
      typeof value.showWorkspacePaths === "boolean"
        ? value.showWorkspacePaths
        : fallback.showWorkspacePaths,
    workspacePathFormat:
      value.workspacePathFormat === "middle" ||
      value.workspacePathFormat === "end" ||
      value.workspacePathFormat === "start"
        ? value.workspacePathFormat
        : fallback.workspacePathFormat,
    dockIcon:
      value.dockIcon === "monochrome" || value.dockIcon === "aiden"
        ? value.dockIcon
        : fallback.dockIcon,
    reduceMotion:
      value.reduceMotion === "on" || value.reduceMotion === "off" || value.reduceMotion === "system"
        ? value.reduceMotion
        : fallback.reduceMotion,
    uiFontSize:
      typeof value.uiFontSize === "number" && Number.isFinite(value.uiFontSize)
        ? clamp(Math.round(value.uiFontSize), 12, 18)
        : fallback.uiFontSize,
    codeFontSize:
      typeof value.codeFontSize === "number" && Number.isFinite(value.codeFontSize)
        ? clamp(Math.round(value.codeFontSize), 10, 18)
        : fallback.codeFontSize,
    diffMarkers:
      value.diffMarkers === "symbols" || value.diffMarkers === "color"
        ? value.diffMarkers
        : fallback.diffMarkers,
    fontSmoothing:
      typeof value.fontSmoothing === "boolean" ? value.fontSmoothing : fallback.fontSmoothing,
    chatWidth: isChatWidthPreference(value.chatWidth) ? value.chatWidth : fallback.chatWidth,
    chatViewStyle: isChatViewStyle(value.chatViewStyle)
      ? value.chatViewStyle
      : fallback.chatViewStyle,
    inlineVisuals: isInlineVisualsMode(value.inlineVisuals)
      ? value.inlineVisuals
      : fallback.inlineVisuals,
    workDetails: isWorkDetailsMode(value.workDetails) ? value.workDetails : fallback.workDetails,
    workDetailsCollapseTiming: isWorkDetailsCollapseTiming(value.workDetailsCollapseTiming)
      ? value.workDetailsCollapseTiming
      : fallback.workDetailsCollapseTiming,
    ...(typeof value.showToolActivity === "boolean"
      ? { showToolActivity: value.showToolActivity }
      : typeof fallback.showToolActivity === "boolean"
        ? { showToolActivity: fallback.showToolActivity }
        : {}),
    busySendBehavior: isBusySendPreference(value.busySendBehavior)
      ? value.busySendBehavior
      : fallback.busySendBehavior,
    linuxTitleBar: isLinuxTitleBarPreference(value.linuxTitleBar)
      ? value.linuxTitleBar
      : fallback.linuxTitleBar,
  };
}

export function parseAppearanceConfig(value: unknown): AppearanceConfig {
  if (!isRecord(value)) throw new Error("Appearance settings must be an object.");
  if (value.version !== undefined && value.version !== APPEARANCE_VERSION) {
    throw new Error("Appearance settings use an unsupported version.");
  }
  const required = [
    "mode",
    "light",
    "dark",
    "pointerCursors",
    "dockIcon",
    "reduceMotion",
    "uiFontSize",
    "codeFontSize",
    "diffMarkers",
    "fontSmoothing",
  ];
  if (required.some((key) => !(key in value))) {
    throw new Error("Appearance settings are incomplete.");
  }
  const normalized = normalizeAppearanceConfig(value);
  if (value.chatViewStyle !== undefined && !isChatViewStyle(value.chatViewStyle)) {
    throw new Error("Chat layout style is unsupported.");
  }
  if (value.workDetails !== undefined && !isWorkDetailsMode(value.workDetails)) {
    throw new Error("Work details mode is unsupported.");
  }
  if (
    value.workDetailsCollapseTiming !== undefined &&
    !isWorkDetailsCollapseTiming(value.workDetailsCollapseTiming)
  ) {
    throw new Error("Work details collapse timing is unsupported.");
  }
  if (value.busySendBehavior !== undefined && !isBusySendPreference(value.busySendBehavior)) {
    throw new Error("Busy send behavior is unsupported.");
  }
  if (value.showToolActivity !== undefined && typeof value.showToolActivity !== "boolean") {
    throw new Error("Show tool activity must be a boolean value.");
  }
  // Optional for older v1 exports; reject malformed explicitly supplied preferences.
  if (value.showWorkspacePaths !== undefined && typeof value.showWorkspacePaths !== "boolean") {
    throw new Error("Workspace path visibility must be a boolean value.");
  }
  if (
    value.workspacePathFormat !== undefined &&
    value.workspacePathFormat !== normalized.workspacePathFormat
  ) {
    throw new Error("Workspace path format is unsupported.");
  }
  // Older V1 settings did not contain this preference. Keep them loadable.
  if (
    value.autoHideComposerContext !== undefined &&
    typeof value.autoHideComposerContext !== "boolean"
  ) {
    throw new Error("Composer context preference must be a boolean value.");
  }
  if (
    value.showComposerContextUsage !== undefined &&
    typeof value.showComposerContextUsage !== "boolean"
  ) {
    throw new Error("Composer context usage visibility must be a boolean value.");
  }
  // Older V1 settings and exports predate the chat width preference.
  if (value.chatWidth !== undefined && !isChatWidthPreference(value.chatWidth)) {
    throw new Error("Chat width is unsupported.");
  }
  // Older settings and exports predate the inline visuals preference.
  if (value.inlineVisuals !== undefined && !isInlineVisualsMode(value.inlineVisuals)) {
    throw new Error("Inline visuals mode is unsupported.");
  }
  // Older settings and exports predate the Linux title bar preference.
  if (value.linuxTitleBar !== undefined && !isLinuxTitleBarPreference(value.linuxTitleBar)) {
    throw new Error("Linux title bar preference is unsupported.");
  }
  const verifyVariant = (variant: unknown, label: string) => {
    if (!isRecord(variant)) throw new Error(`${label} theme must be an object.`);
    for (const key of ["accent", "background", "foreground"]) {
      if (typeof variant[key] !== "string" || !HEX_COLOR.test(variant[key] as string)) {
        throw new Error(`${label} theme has an invalid ${key} color.`);
      }
    }
    if (variant.preset !== "custom" && !isThemePresetId(variant.preset)) {
      throw new Error(`${label} theme has an unsupported preset.`);
    }
    if (!isUiFontId(variant.uiFont) || !isCodeFontId(variant.codeFont)) {
      throw new Error(`${label} theme has an unsupported font selection.`);
    }
    if (typeof variant.translucentSidebar !== "boolean") {
      throw new Error(`${label} theme has an invalid sidebar preference.`);
    }
    if (
      typeof variant.contrast !== "number" ||
      !Number.isFinite(variant.contrast) ||
      variant.contrast < 0 ||
      variant.contrast > 100
    ) {
      throw new Error(`${label} theme contrast must be between 0 and 100.`);
    }
  };
  verifyVariant(value.light, "Light");
  verifyVariant(value.dark, "Dark");
  const lightSafetyIssues = themeVariantSafetyIssues(normalized.light, "light");
  const darkSafetyIssues = themeVariantSafetyIssues(normalized.dark, "dark");
  if (lightSafetyIssues.length > 0 || darkSafetyIssues.length > 0) {
    throw new Error([...lightSafetyIssues, ...darkSafetyIssues].join(" "));
  }
  if (typeof value.pointerCursors !== "boolean" || typeof value.fontSmoothing !== "boolean") {
    throw new Error("Appearance toggle preferences must be boolean values.");
  }
  if (
    normalized.mode !== value.mode ||
    normalized.dockIcon !== value.dockIcon ||
    normalized.reduceMotion !== value.reduceMotion ||
    normalized.diffMarkers !== value.diffMarkers
  ) {
    throw new Error("Appearance settings contain an unsupported option.");
  }
  if (
    normalized.uiFontSize !== value.uiFontSize ||
    normalized.codeFontSize !== value.codeFontSize
  ) {
    throw new Error("Appearance font sizes are outside the supported range.");
  }
  return normalized;
}

export function parseThemeVariantJson(text: string, scheme: AppearanceScheme): ThemeVariantConfig {
  let value: unknown;
  try {
    value = JSON.parse(text) as unknown;
  } catch {
    throw new Error("The selected file is not valid JSON.");
  }
  if (!isRecord(value)) throw new Error("The theme file must contain an object.");
  if (value.version !== undefined && value.version !== APPEARANCE_VERSION) {
    throw new Error("The theme file uses an unsupported version.");
  }
  if (value.scheme !== undefined && value.scheme !== scheme) {
    throw new Error(`This is a ${String(value.scheme)} theme, not a ${scheme} theme.`);
  }
  const candidate = isRecord(value.theme) ? value.theme : value;
  for (const key of ["accent", "background", "foreground"]) {
    if (typeof candidate[key] !== "string" || !HEX_COLOR.test(candidate[key] as string)) {
      throw new Error(`The theme has an invalid ${key} color.`);
    }
  }
  if (!isUiFontId(candidate.uiFont) || !isCodeFontId(candidate.codeFont)) {
    throw new Error("The theme has an unsupported font selection.");
  }
  if (typeof candidate.translucentSidebar !== "boolean") {
    throw new Error("The theme has an invalid sidebar preference.");
  }
  if (
    typeof candidate.contrast !== "number" ||
    !Number.isFinite(candidate.contrast) ||
    candidate.contrast < 0 ||
    candidate.contrast > 100
  ) {
    throw new Error("Theme contrast must be between 0 and 100.");
  }
  if (
    candidate.preset !== undefined &&
    candidate.preset !== "custom" &&
    !isThemePresetId(candidate.preset)
  ) {
    throw new Error("The theme has an unsupported preset.");
  }
  const normalized = normalizeVariant(candidate, getPresetVariant("aiden", scheme));
  const claimedPreset = isThemePresetId(candidate.preset) ? candidate.preset : null;
  const claimedPresetValues = claimedPreset ? getPresetVariant(claimedPreset, scheme) : null;
  const matchesClaimedPreset =
    claimedPresetValues !== null &&
    (
      [
        "accent",
        "background",
        "foreground",
        "uiFont",
        "codeFont",
        "translucentSidebar",
        "contrast",
      ] as const
    ).every((key) => normalized[key] === claimedPresetValues[key]);
  const result: ThemeVariantConfig = {
    ...normalized,
    preset: matchesClaimedPreset && claimedPreset ? claimedPreset : "custom",
  };
  const safetyIssues = themeVariantSafetyIssues(result, scheme);
  if (safetyIssues.length > 0) throw new Error(safetyIssues.join(" "));
  return result;
}

export function serializeThemeVariant(
  variant: ThemeVariantConfig,
  scheme: AppearanceScheme,
): string {
  return JSON.stringify(
    {
      version: APPEARANCE_VERSION,
      scheme,
      theme: variant,
    },
    null,
    2,
  );
}

interface Rgb {
  red: number;
  green: number;
  blue: number;
}

function hexToRgb(hex: string): Rgb {
  return {
    red: Number.parseInt(hex.slice(1, 3), 16),
    green: Number.parseInt(hex.slice(3, 5), 16),
    blue: Number.parseInt(hex.slice(5, 7), 16),
  };
}

function channelHex(value: number): string {
  return clamp(Math.round(value), 0, 255).toString(16).padStart(2, "0");
}

function rgbToHex(value: Rgb): string {
  return `#${channelHex(value.red)}${channelHex(value.green)}${channelHex(value.blue)}`.toUpperCase();
}

function mixHex(from: string, to: string, amount: number): string {
  const a = hexToRgb(from);
  const b = hexToRgb(to);
  const weight = clamp(amount, 0, 1);
  return rgbToHex({
    red: a.red + (b.red - a.red) * weight,
    green: a.green + (b.green - a.green) * weight,
    blue: a.blue + (b.blue - a.blue) * weight,
  });
}

function alphaHex(hex: string, alpha: number): string {
  const { red, green, blue } = hexToRgb(hex);
  return `rgb(${red} ${green} ${blue} / ${clamp(alpha, 0, 1).toFixed(3)})`;
}

function minimumContrastRatio(color: string, surfaces: readonly string[]): number {
  return Math.min(...surfaces.map((surface) => colorContrastRatio(color, surface)));
}

/**
 * Preserve the requested hue when possible, then move it only as far toward
 * black or white as needed to remain readable on every application surface.
 * Valid custom themes always provide at least one readable accent fallback,
 * so semantic roles can recover from a palette collision without rejecting
 * otherwise-safe user-selected primitives.
 */
function contrastCorrectColor(
  preferred: string,
  surfaces: readonly string[],
  minimum: number,
  fallbacks: readonly string[] = [],
): string {
  const normalized = mixHex(preferred, preferred, 0);
  if (minimumContrastRatio(normalized, surfaces) >= minimum) return normalized;

  const steps = 256;
  for (let index = 1; index <= steps; index += 1) {
    const amount = index / steps;
    const candidates = [
      mixHex(normalized, "#000000", amount),
      mixHex(normalized, "#FFFFFF", amount),
    ].filter((candidate) => minimumContrastRatio(candidate, surfaces) >= minimum);
    if (candidates.length > 0) {
      return candidates.sort(
        (left, right) =>
          minimumContrastRatio(right, surfaces) - minimumContrastRatio(left, surfaces),
      )[0];
    }
  }

  const fallbackCandidates = [
    ...fallbacks.map((candidate) => mixHex(candidate, candidate, 0)),
    "#000000",
    "#FFFFFF",
  ];
  const readableFallback = fallbackCandidates.find(
    (candidate) => minimumContrastRatio(candidate, surfaces) >= minimum,
  );
  if (readableFallback) return readableFallback;
  return fallbackCandidates.sort(
    (left, right) => minimumContrastRatio(right, surfaces) - minimumContrastRatio(left, surfaces),
  )[0];
}

function foregroundForFill(fill: string, scheme: AppearanceScheme): string {
  const preferred = scheme === "light" ? "#FFFFFF" : "#000000";
  const alternate = preferred === "#FFFFFF" ? "#000000" : "#FFFFFF";
  return colorContrastRatio(fill, preferred) >= 4.5 ? preferred : alternate;
}

interface SolidFill {
  fill: string;
  foreground: string;
  hover: string;
  active: string;
}

/** How far a fill may move toward black before the hue turns muddy. */
const MAX_FILL_DEEPENING = 0.45;

/**
 * A solid fill that carries a label or glyph: buttons, highlighted menu rows,
 * checked controls. White content on a deeper fill reads better than black on
 * a pastel, so the hue moves toward black only as far as WCAG AA (4.5:1)
 * needs, which keeps the fill as close as possible to the surface around it.
 * Light presets already pass with white, so they keep their color. Hues that
 * would turn muddy first (white, bright yellow) keep their own color and take
 * whichever of black or white reads better. iOS and Android use the same rule.
 */
function solidFill(base: string, scheme: AppearanceScheme): SolidFill {
  const color = mixHex(base, base, 0);
  let fill = color;
  let foreground =
    colorContrastRatio(color, "#FFFFFF") >= colorContrastRatio(color, "#000000")
      ? "#FFFFFF"
      : "#000000";
  for (let step = 0; step <= MAX_FILL_DEEPENING * 100; step += 1) {
    const candidate = mixHex(color, "#000000", step / 100);
    if (colorContrastRatio(candidate, "#FFFFFF") >= 4.5) {
      fill = candidate;
      foreground = "#FFFFFF";
      break;
    }
  }
  const light = scheme === "light";
  // Interaction states move away from the content color, unless the fill is
  // already at that extreme (pure black or white), where they reverse.
  const away = foreground === "#FFFFFF" ? "#000000" : "#FFFFFF";
  const toward = mixHex(fill, away, 0.01) === fill ? foreground : away;
  const amounts =
    foreground === "#FFFFFF" && !light ? [0.1, 0.18] : light ? [0.07, 0.14] : [0.14, 0.22];
  return {
    fill,
    foreground,
    hover: mixHex(fill, toward, amounts[0]),
    active: mixHex(fill, toward, amounts[1]),
  };
}

function selectedPalette(variant: ThemeVariantConfig, scheme: AppearanceScheme): ThemePalette {
  return variant.preset === "custom"
    ? PRESETS_BY_ID.aiden[scheme]
    : PRESETS_BY_ID[variant.preset][scheme];
}

export function uiFontStack(id: UiFontId): string {
  if (id === "rounded")
    return '"SF Pro Rounded", -apple-system, BlinkMacSystemFont, "Helvetica Neue", system-ui, sans-serif';
  if (id === "humanist")
    return '"Avenir Next", Avenir, -apple-system, BlinkMacSystemFont, system-ui, sans-serif';
  return '-apple-system, BlinkMacSystemFont, "SF Pro Text", "Helvetica Neue", system-ui, sans-serif';
}

export function codeFontStack(id: CodeFontId): string {
  if (id === "menlo") return 'Menlo, Monaco, "Courier New", monospace';
  if (id === "monaco") return 'Monaco, Menlo, "Courier New", monospace';
  return 'ui-monospace, "SFMono-Regular", Menlo, Monaco, Consolas, monospace';
}

export function resolveThemeTokens(
  variant: ThemeVariantConfig,
  scheme: AppearanceScheme,
  systemHighContrast = false,
): Record<string, string> {
  const palette = selectedPalette(variant, scheme);
  const contrast = clamp((variant.contrast + (systemHighContrast ? 20 : 0)) / 100, 0, 1);
  const foreground = variant.foreground;
  const background = variant.background;
  const light = scheme === "light";
  const raised =
    variant.preset === "custom"
      ? mixHex(background, light ? "#FFFFFF" : foreground, light ? 0.72 : 0.08 + contrast * 0.04)
      : palette.raised;
  const sidebar =
    variant.preset === "custom"
      ? mixHex(background, foreground, 0.025 + contrast * (light ? 0.025 : 0.045))
      : palette.sidebar;
  // Use the same rounded alphas for contrast correction and emitted CSS,
  // including the system Increase Contrast increment.
  const controlAlpha = Number((0.055 + contrast * 0.065).toFixed(3));
  const inputAlpha = Number((0.035 + contrast * 0.035).toFixed(3));
  const wellAlpha = Number((0.018 + contrast * 0.024).toFixed(3));
  const listHoverAlpha = Number((0.035 + contrast * 0.04).toFixed(3));
  const selectionAlpha = light ? 0.12 : 0.18;
  const controlTint = mixHex(background, foreground, controlAlpha);
  const selectionTint = mixHex(background, variant.accent, selectionAlpha);
  const wellTint = mixHex(raised, foreground, wellAlpha);
  const textSurfaces = [background, sidebar, raised, controlTint, selectionTint, wellTint] as const;
  // Hovered and selected rows also sit on the sidebar and on menus. Those
  // tints need WCAG AA (4.5:1 for text, 3:1 for icons) rather than the wider
  // margin the base surfaces keep, so the text hierarchy moves no further
  // than accessibility requires.
  const rowTints = [
    mixHex(sidebar, variant.accent, selectionAlpha),
    mixHex(raised, variant.accent, selectionAlpha),
    mixHex(sidebar, foreground, listHoverAlpha),
    mixHex(raised, foreground, listHoverAlpha),
  ] as const;
  const readable = (preferred: string, minimum: number, fallbacks: readonly string[]) =>
    contrastCorrectColor(
      contrastCorrectColor(preferred, textSurfaces, minimum, fallbacks),
      rowTints,
      Math.min(minimum, 4.5),
      fallbacks,
    );
  const toolbarIcon = readable(mixHex(foreground, "#FFFFFF", light ? 0.3 : 0.08), 3, [
    foreground,
    variant.accent,
  ]);
  const secondaryBase = readable(
    variant.preset === "custom"
      ? mixHex(background, foreground, light ? 0.64 : 0.7)
      : palette.secondary,
    4.75,
    [foreground, variant.accent],
  );
  const textSecondary = readable(mixHex(secondaryBase, foreground, 0.28), 4.75, [
    foreground,
    variant.accent,
  ]);
  const textTertiary = readable(mixHex(secondaryBase, foreground, 0.14), 4.75, [
    foreground,
    variant.accent,
  ]);
  const textQuaternary = readable(secondaryBase, 4.75, [foreground, variant.accent]);
  const borderAlpha = 0.09 + contrast * 0.12;
  const accentForeground =
    colorContrastRatio(variant.accent, "#FFFFFF") >= colorContrastRatio(variant.accent, "#000000")
      ? "#FFFFFF"
      : "#000000";
  const accentContrastTarget = accentForeground === "#FFFFFF" ? "#000000" : "#FFFFFF";
  const accentHover = mixHex(variant.accent, accentContrastTarget, light ? 0.07 : 0.14);
  const accentActive = mixHex(variant.accent, accentContrastTarget, light ? 0.14 : 0.22);
  const supportRed = readable(palette.danger, 4.75, [foreground, variant.accent]);
  // Accent used as text (links, inline actions, chips) keeps the chosen hue
  // but moves just far enough to stay readable on every surface and row tint.
  const accentText = readable(variant.accent, 4.5, [foreground]);
  // Solid fills for labelled controls. Light schemes reuse the readable
  // accent and support red; dark schemes deepen the raw hue for white content.
  const accentFill = solidFill(variant.accent, scheme);
  const dangerFill = solidFill(light ? supportRed : palette.danger, scheme);
  const supportGreen = readable(palette.success, 4.75, [foreground, variant.accent]);
  const supportWarning = readable(palette.warning, 4.75, [foreground, variant.accent]);
  const syntaxKeyword = contrastCorrectColor(light ? "#C83349" : "#FF7F8D", textSurfaces, 4.75, [
    foreground,
    variant.accent,
  ]);
  const syntaxString = contrastCorrectColor(
    light ? mixHex("#176B58", variant.accent, 0.12) : mixHex("#8CE0C6", variant.accent, 0.12),
    textSurfaces,
    4.75,
    [foreground, variant.accent],
  );
  const syntaxNumber = contrastCorrectColor(
    light ? mixHex("#2D5BA7", variant.accent, 0.22) : mixHex("#92BFFF", variant.accent, 0.24),
    textSurfaces,
    4.75,
    [foreground, variant.accent],
  );
  const syntaxTitle = contrastCorrectColor(
    light ? mixHex("#7546A8", variant.accent, 0.12) : mixHex("#D4A8FF", variant.accent, 0.12),
    textSurfaces,
    4.75,
    [foreground, variant.accent],
  );
  const syntaxVariable = contrastCorrectColor(light ? "#C45C19" : "#FFB06B", textSurfaces, 4.75, [
    foreground,
    variant.accent,
  ]);

  // Colored status text is corrected against its own translucent fill, not
  // just the canvas. Keep hue where possible without relying on an outline.
  const statusTokens: Record<string, string> = {};
  for (const [tone, color] of Object.entries({
    accent: variant.accent,
    red: supportRed,
    green: supportGreen,
    warning: supportWarning,
  })) {
    statusTokens[`--status-${tone}-surface`] = alphaHex(color, 0.08);
    statusTokens[`--status-${tone}`] = contrastCorrectColor(
      mixHex(color, foreground, 0.35),
      textSurfaces.map((surface) => mixHex(surface, color, 0.08)),
      4.75,
      [foreground],
    );
  }

  return {
    ...statusTokens,
    "--text-primary": foreground,
    "--toolbar-icon": toolbarIcon,
    "--text-secondary": textSecondary,
    "--text-tertiary": textTertiary,
    "--text-quaternary": textQuaternary,
    "--surface-background": alphaHex(background, 1),
    "--surface-sidebar": alphaHex(sidebar, variant.translucentSidebar ? 0.78 : 1),
    "--surface-popover": raised,
    "--surface-context-bar": alphaHex(sidebar, 0.8),
    "--surface-control": alphaHex(foreground, controlAlpha),
    "--surface-control-hover": alphaHex(foreground, controlAlpha + 0.045),
    "--surface-control-active": alphaHex(foreground, controlAlpha + 0.1),
    "--surface-input": alphaHex(foreground, inputAlpha),
    "--surface-well": alphaHex(foreground, wellAlpha),
    "--surface-list-hover": alphaHex(foreground, listHoverAlpha),
    "--surface-list-selection": alphaHex(variant.accent, selectionAlpha),
    "--border-field": alphaHex(foreground, borderAlpha),
    "--border-separator": alphaHex(foreground, 0.055 + contrast * 0.07),
    "--accent": variant.accent,
    "--accent-text": accentText,
    "--accent-foreground": accentForeground,
    "--accent-hover": accentHover,
    "--accent-active": accentActive,
    "--focus-ring": contrastCorrectColor(foreground, textSurfaces, 3, [foreground]),
    "--fill-accent": accentFill.fill,
    "--fill-accent-foreground": accentFill.foreground,
    "--fill-accent-hover": accentFill.hover,
    "--fill-accent-active": accentFill.active,
    "--fill-danger": dangerFill.fill,
    "--fill-danger-foreground": dangerFill.foreground,
    "--fill-danger-hover": dangerFill.hover,
    "--fill-danger-active": dangerFill.active,
    "--support-red": supportRed,
    "--support-red-foreground": foregroundForFill(supportRed, scheme),
    "--support-green": supportGreen,
    "--support-green-foreground": foregroundForFill(supportGreen, scheme),
    "--support-warning": supportWarning,
    "--support-warning-foreground": foregroundForFill(supportWarning, scheme),
    "--window-gradient-start": alphaHex(background, variant.translucentSidebar ? 0.98 : 1),
    "--window-gradient-end": alphaHex(
      mixHex(background, sidebar, 0.55),
      variant.translucentSidebar ? 0.94 : 1,
    ),
    "--glass-fill": alphaHex(sidebar, variant.translucentSidebar ? 0.68 : 0.96),
    "--syntax-comment": textTertiary,
    "--syntax-keyword": syntaxKeyword,
    "--syntax-string": syntaxString,
    "--syntax-number": syntaxNumber,
    "--syntax-title": syntaxTitle,
    "--syntax-variable": syntaxVariable,
    "--terminal-background": raised,
    "--terminal-foreground": foreground,
    "--terminal-cursor": variant.accent,
    "--terminal-selection": alphaHex(variant.accent, light ? 0.2 : 0.3),
    "--terminal-black": contrastCorrectColor(
      mixHex(background, foreground, light ? 0.18 : 0.1),
      textSurfaces,
      4.75,
      [foreground, variant.accent],
    ),
    "--terminal-red": supportRed,
    "--terminal-green": supportGreen,
    "--terminal-yellow": supportWarning,
    "--terminal-blue": contrastCorrectColor(
      mixHex(variant.accent, light ? "#233C75" : "#D8E7FF", 0.22),
      textSurfaces,
      4.75,
      [foreground, variant.accent],
    ),
    "--terminal-magenta": contrastCorrectColor(light ? "#895A9D" : "#DCBAFF", textSurfaces, 4.75, [
      foreground,
      variant.accent,
    ]),
    "--terminal-cyan": contrastCorrectColor(light ? "#367D8C" : "#91E9EE", textSurfaces, 4.75, [
      foreground,
      variant.accent,
    ]),
    "--terminal-white": contrastCorrectColor(light ? "#DDE2E8" : foreground, textSurfaces, 4.75, [
      foreground,
      variant.accent,
    ]),
    "--theme-canvas": background,
    "--theme-sidebar": sidebar,
  };
}

function relativeLuminanceChannel(channel: number): number {
  const value = channel / 255;
  return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
}

export function colorContrastRatio(first: string, second: string): number {
  if (!HEX_COLOR.test(first) || !HEX_COLOR.test(second)) return 0;
  const luminance = (hex: string) => {
    const rgb = hexToRgb(hex);
    return (
      0.2126 * relativeLuminanceChannel(rgb.red) +
      0.7152 * relativeLuminanceChannel(rgb.green) +
      0.0722 * relativeLuminanceChannel(rgb.blue)
    );
  };
  const a = luminance(first);
  const b = luminance(second);
  const lightest = Math.max(a, b);
  const darkest = Math.min(a, b);
  return (lightest + 0.05) / (darkest + 0.05);
}

export function themeVariantSafetyIssues(
  variant: ThemeVariantConfig,
  scheme: AppearanceScheme,
): string[] {
  const label = scheme === "light" ? "Light theme" : "Dark theme";
  const issues: string[] = [];
  const palette = selectedPalette(variant, scheme);
  const raised =
    variant.preset === "custom"
      ? mixHex(
          variant.background,
          scheme === "light" ? "#FFFFFF" : variant.foreground,
          scheme === "light" ? 0.72 : 0.12,
        )
      : palette.raised;
  const sidebar =
    variant.preset === "custom"
      ? mixHex(variant.background, variant.foreground, scheme === "light" ? 0.05 : 0.07)
      : palette.sidebar;
  const textRatio = Math.min(
    colorContrastRatio(variant.foreground, variant.background),
    colorContrastRatio(variant.foreground, sidebar),
    colorContrastRatio(variant.foreground, raised),
  );
  if (textRatio < 4.5) {
    issues.push(
      `${label} foreground needs at least 4.5:1 contrast against its surfaces (currently ${textRatio.toFixed(2)}:1).`,
    );
  }

  const weakestSurfaceRatio = Math.min(
    colorContrastRatio(variant.accent, variant.background),
    colorContrastRatio(variant.accent, sidebar),
    colorContrastRatio(variant.accent, raised),
  );
  if (weakestSurfaceRatio < 4.5) {
    issues.push(
      `${label} accent needs at least 4.5:1 contrast against its surfaces (currently ${weakestSurfaceRatio.toFixed(2)}:1).`,
    );
  }

  const onAccentRatio = Math.max(
    colorContrastRatio(variant.accent, "#FFFFFF"),
    colorContrastRatio(variant.accent, "#000000"),
  );
  if (onAccentRatio < 4.5) {
    issues.push(`${label} accent cannot provide readable control text.`);
  }
  return issues;
}
