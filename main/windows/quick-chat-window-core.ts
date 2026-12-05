// Pure geometry calculations for the Floating Chat Starter (Quick Chat) window.
// Keeping this dependency-free allows deterministic unit testing across
// displays, scale factors, small screens, and mode transitions.

import type { BrowserWindowConstructorOptions } from "electron";
import {
  QUICK_CHAT_COMPACT_STAGE_ARGUMENT,
  type QuickChatWindowMode,
} from "../../renderer/shared/quick-chat.js";
import { isTilingWindowManager } from "../../renderer/shared/window-chrome.js";
import { isWaylandSession } from "../linux-wayland-vulkan-core.js";

export interface RectBounds {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** Transparent outer shadow padding around the visible floating card (`px-14 pt-10 pb-[68px]`). */
export const QUICK_CHAT_SHADOW_MARGIN = 56;

export const QUICK_CHAT_STAGE_SIZES: Record<QuickChatWindowMode, { width: number; height: number }> = {
  // 512x132 visible starter bar + 56px L/R, 40px top, 68px bottom shadow gutter (zero shadow clip).
  starter: { width: 624, height: 240 },
  // Expands upward when ModelPicker / WorkspacePicker popover is open so nothing clips.
  "starter-popover": { width: 624, height: 600 },
  // 460x592 visible mini-modal + 56px L/R, 40px top, 68px bottom shadow gutter.
  modal: { width: 572, height: 700 },
};

/**
 * Tight stage dimensions for Wayland tiling compositors (e.g. Hyprland/Sway)
 * where an empty transparent shadow gutter would be bordered or blurred by the
 * compositor. Preserves the exact visible card dimensions and popover headroom.
 */
export const QUICK_CHAT_COMPACT_STAGE_SIZES: Record<QuickChatWindowMode, { width: number; height: number }> = {
  starter: { width: 512, height: 132 },
  "starter-popover": { width: 512, height: 492 },
  modal: { width: 460, height: 592 },
};

export const QUICK_CHAT_WINDOW_TITLE = "Aiden Quick Chat";

function ozoneSwitchFromArgv(argv: readonly string[], name: string): string | undefined {
  const prefix = `${name}=`;
  let value: string | undefined;
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--") break;
    if (arg.startsWith(prefix)) {
      const candidate = arg.slice(prefix.length).trim().toLowerCase();
      if (candidate) value = candidate;
    } else if (arg === name && i + 1 < argv.length) {
      const next = argv[i + 1];
      if (!next.startsWith("-")) {
        const candidate = next.trim().toLowerCase();
        if (candidate) value = candidate;
        i += 1;
      }
    }
  }
  return value;
}

function resolveOzoneOverride(
  env: Readonly<Record<string, string | undefined>>,
  argv: readonly string[],
): string | undefined {
  const candidates = [
    ozoneSwitchFromArgv(argv, "--ozone-platform"),
    ozoneSwitchFromArgv(argv, "--ozone-platform-hint"),
    env.OZONE_PLATFORM?.trim().toLowerCase(),
    env.ELECTRON_OZONE_PLATFORM_HINT?.trim().toLowerCase(),
  ];
  return candidates.find((candidate): candidate is string => Boolean(candidate));
}

export function isWaylandQuickChat(
  platform: NodeJS.Platform = process.platform,
  env: Readonly<Record<string, string | undefined>> = process.env,
  argv: readonly string[] = [],
): boolean {
  if (platform !== "linux") return false;
  const ozoneOverride = resolveOzoneOverride(env, argv);
  if (ozoneOverride === "x11") return false;
  if (ozoneOverride === "wayland") return true;
  return isWaylandSession(env);
}

export function shouldUseCompactQuickChatStage(
  platform: NodeJS.Platform = process.platform,
  env: Readonly<Record<string, string | undefined>> = process.env,
  argv: readonly string[] = [],
): boolean {
  return isWaylandQuickChat(platform, env, argv) && isTilingWindowManager(env);
}

export function quickChatStageSize(
  mode: QuickChatWindowMode,
  compactStage = false,
): { width: number; height: number } {
  return compactStage ? QUICK_CHAT_COMPACT_STAGE_SIZES[mode] : QUICK_CHAT_STAGE_SIZES[mode];
}

export interface QuickChatResizableWindow {
  setMinimumSize(width: number, height: number): void;
  setMaximumSize(width: number, height: number): void;
  setSize(width: number, height: number, animate?: boolean): void;
}

/**
 * Resize Quick Chat on Wayland without getting clamped by an earlier min==max
 * size lock: relax min/max bounds, apply the new stage size, then re-lock
 * min/max so tiling compositors keep treating it as a fixed-size floating view.
 */
export function applyQuickChatWaylandSize(
  window: QuickChatResizableWindow,
  size: { width: number; height: number },
): void {
  const width = Math.max(1, Math.round(size.width));
  const height = Math.max(1, Math.round(size.height));
  window.setMinimumSize(1, 1);
  window.setMaximumSize(0, 0);
  window.setSize(width, height, false);
  window.setMinimumSize(width, height);
  window.setMaximumSize(width, height);
}

export function quickChatWindowOptions(input: {
  preload: string;
  platform?: NodeJS.Platform;
  env?: Readonly<Record<string, string | undefined>>;
  argv?: readonly string[];
}): BrowserWindowConstructorOptions {
  const platform = input.platform ?? process.platform;
  const env = input.env ?? {};
  const argv = input.argv ?? [];
  const wayland = isWaylandQuickChat(platform, env, argv);
  const compactStage = shouldUseCompactQuickChatStage(platform, env, argv);
  const initial = quickChatStageSize("starter", compactStage);
  return {
    title: QUICK_CHAT_WINDOW_TITLE,
    width: initial.width,
    height: initial.height,
    ...(platform === "darwin" ? { type: "panel" as const } : {}),
    frame: false,
    transparent: true,
    hasShadow: false,
    alwaysOnTop: true,
    focusable: true,
    skipTaskbar: true,
    hiddenInMissionControl: true,
    fullscreenable: false,
    // On Wayland, `resizable: false` pins xdg_toplevel min==max to the initial
    // starter size and clamps later `setSize()` calls (starter-popover / modal).
    // Keep `resizable: true` with explicit min/max bounds updated around setSize().
    ...(wayland
      ? {
          resizable: true,
          minWidth: initial.width,
          minHeight: initial.height,
          maxWidth: initial.width,
          maxHeight: initial.height,
        }
      : { resizable: false }),
    minimizable: false,
    maximizable: false,
    show: false,
    webPreferences: {
      preload: input.preload,
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: true,
      // Throttle while pre-warmed/hidden; disabled dynamically when shown.
      backgroundThrottling: true,
      ...(compactStage ? { additionalArguments: [QUICK_CHAT_COMPACT_STAGE_ARGUMENT] } : {}),
    },
  };
}

/**
 * Clamp a floating stage to fit inside the display's usable workArea, shrinking
 * the stage gracefully on small displays while preserving integer coordinates.
 */
export function clampBoundsToWorkArea(
  desired: RectBounds,
  workArea: RectBounds,
): RectBounds {
  const width = Math.max(1, Math.min(Math.round(desired.width), Math.round(workArea.width)));
  const height = Math.max(1, Math.min(Math.round(desired.height), Math.round(workArea.height)));
  const minX = Math.round(workArea.x);
  const maxX = Math.round(workArea.x + workArea.width - width);
  const minY = Math.round(workArea.y);
  const maxY = Math.round(workArea.y + workArea.height - height);
  const x = Math.min(Math.max(Math.round(desired.x), minX), Math.max(minX, maxX));
  const y = Math.min(Math.max(Math.round(desired.y), minY), Math.max(minY, maxY));
  return { x, y, width, height };
}

/**
 * Compute initial centered placement on the cursor display. Places the starter
 * bar horizontally centered and in the lower-middle zone (~72% down) so upward
 * expansion to `starter-popover` or `modal` feels anchored and stays on-screen.
 */
export function computeQuickChatInitialBounds(
  workArea: RectBounds,
  mode: QuickChatWindowMode,
): RectBounds {
  const target = QUICK_CHAT_STAGE_SIZES[mode];
  const width = Math.min(target.width, workArea.width);
  const height = Math.min(target.height, workArea.height);
  const x = workArea.x + (workArea.width - width) / 2;
  const starterAnchorBottomY =
    workArea.y +
    Math.max(
      workArea.height * 0.72,
      Math.min(workArea.height, QUICK_CHAT_STAGE_SIZES["starter-popover"].height),
    );
  const anchorBottomY =
    mode === "modal"
      ? workArea.y + (workArea.height + height) / 2
      : starterAnchorBottomY;
  const y = anchorBottomY - height;
  return clampBoundsToWorkArea({ x, y, width, height }, workArea);
}

/**
 * Compute target bounds when transitioning between `starter`, `starter-popover`,
 * and `modal`. Anchors the bottom edge and horizontal center of the current
 * window so the composer bar stays visually anchored as the card grows upward.
 */
export function computeQuickChatTransitionBounds(
  current: RectBounds,
  workArea: RectBounds,
  nextMode: QuickChatWindowMode,
): RectBounds {
  const target = QUICK_CHAT_STAGE_SIZES[nextMode];
  const width = Math.min(target.width, workArea.width);
  const height = Math.min(target.height, workArea.height);
  const centerX = current.x + current.width / 2;
  const bottomY = current.y + current.height;
  return clampBoundsToWorkArea(
    {
      x: centerX - width / 2,
      y: bottomY - height,
      width,
      height,
    },
    workArea,
  );
}

export function shouldHideQuickChatOnBlur(input: {
  mode: QuickChatWindowMode;
  keepOpenOnBlur: boolean;
  now: number;
  suppressBlurUntil: number;
}): boolean {
  if (input.now < input.suppressBlurUntil) return false;
  if (input.mode === "modal") return !input.keepOpenOnBlur;
  return true;
}

/**
 * External hides (blur, global toggle, window close) dismiss transient starter
 * popovers so the next invocation restores the compact starter bar instead of
 * an oversized 600px stage, while preserving an active State 2 mini-modal.
 */
export function resolveQuickChatModeOnHide(
  mode: QuickChatWindowMode,
): QuickChatWindowMode {
  return mode === "starter-popover" ? "starter" : mode;
}

/**
 * Guard mode transitions so a stale in-flight `starter-popover` request cannot
 * expand a hidden window after blur or the global shortcut already hid it.
 */
export function resolveNextQuickChatMode(input: {
  currentMode: QuickChatWindowMode;
  requestedMode: QuickChatWindowMode;
  isVisible: boolean;
}): { mode: QuickChatWindowMode; applyResize: boolean } {
  if (input.requestedMode === "starter-popover" && !input.isVisible) {
    return {
      mode: resolveQuickChatModeOnHide(input.currentMode),
      applyResize: false,
    };
  }
  return { mode: input.requestedMode, applyResize: true };
}

/**
 * Tracks an in-flight `lastWorkspaceId` settings write so concurrent
 * `settings:get` reads from Quick Chat observe the latest active project
 * workspace immediately before durable persistence settles on disk.
 */
export function createPendingLastWorkspaceTracker() {
  let seq = 0;
  let pending: string | undefined;
  return {
    beginWrite(workspaceId: string): number {
      seq += 1;
      pending = workspaceId;
      return seq;
    },
    settleWrite(token: number): void {
      if (token === seq) pending = undefined;
    },
    overlay<T extends { lastWorkspaceId?: string }>(settings: T): T {
      return pending !== undefined ? { ...settings, lastWorkspaceId: pending } : settings;
    },
  };
}
