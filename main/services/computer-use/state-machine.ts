import type { ComputerUseMode } from "./schema.js";

export type TargetPlatform = "darwin" | "linux";

export interface Bounds {
  readonly x: number;
  readonly y: number;
  readonly width: number;
  readonly height: number;
}

export interface WindowSize {
  readonly width: number;
  readonly height: number;
}

export interface WindowRecord {
  readonly pid: number;
  readonly windowId: number;
  readonly appName: string;
  readonly title: string;
  readonly bounds?: Bounds;
  readonly zIndex: number;
  readonly isOnScreen: boolean;
}

export interface ElementRecord {
  readonly index: number;
  readonly token?: string;
  readonly role?: string;
  readonly label?: string;
  readonly value?: string;
  /** Known toggle state for checkbox-like controls (absent = unknown). */
  readonly checked?: boolean;
  /** AXSelected (or a checkbox/radio value) when the driver reports it. */
  readonly selected?: boolean;
  readonly enabled?: boolean;
  /** Actions the control advertises (e.g. AXPress). */
  readonly actions?: string[];
  /** Screen-point rectangle. */
  readonly frame?: Bounds;
  /** The same rectangle in pixels of this capture's screenshot. */
  readonly screenshotFrame?: Bounds;
  readonly parentIndex?: number;
  readonly depth?: number;
}

export interface CapturePreferences {
  readonly preferredAfterMode: "som" | "vision";
  readonly maxImageDimension?: number;
}

export interface ScreenshotFrame {
  readonly width: number;
  readonly height: number;
  readonly windowSize?: WindowSize;
}

export type TargetSnapshotState =
  | { readonly kind: "none" }
  | {
      readonly kind: "bound";
      readonly window: WindowRecord;
      readonly prefs: CapturePreferences;
    }
  | {
      readonly kind: "captured";
      readonly window: WindowRecord;
      readonly prefs: CapturePreferences;
      readonly elements: ReadonlyMap<number, ElementRecord>;
      readonly screenshot?: ScreenshotFrame;
    };

export const INITIAL_TARGET_STATE: Extract<TargetSnapshotState, { kind: "none" }> = {
  kind: "none",
};

export function defaultCapturePreferences(): CapturePreferences {
  return { preferredAfterMode: "som" };
}

export function sameWindowIdentity(
  left: Pick<WindowRecord, "pid" | "windowId">,
  right: Pick<WindowRecord, "pid" | "windowId">,
): boolean {
  return left.pid === right.pid && left.windowId === right.windowId;
}

/**
 * Matches cua-driver 0.84.1 `snapshot_store.rs` size tolerance: sub-pixel
 * rounding under 0.5 pt counts as the same window size.
 */
export function sameWindowSize(left?: WindowSize, right?: WindowSize): boolean {
  return (
    left !== undefined &&
    right !== undefined &&
    Math.abs(left.width - right.width) < 0.5 &&
    Math.abs(left.height - right.height) < 0.5
  );
}

export function targetWindow(state: TargetSnapshotState): WindowRecord | null {
  return state.kind === "none" ? null : state.window;
}

export function targetPreferences(state: TargetSnapshotState): CapturePreferences {
  return state.kind === "none" ? defaultCapturePreferences() : state.prefs;
}

/**
 * Bind an active window without elements or screenshot (e.g. `focus_app` or
 * before an in-flight capture). Retains prior preferences when re-binding the
 * exact same `(pid, windowId)`.
 */
export function bindWindow(
  state: TargetSnapshotState,
  window: WindowRecord,
): Extract<TargetSnapshotState, { kind: "bound" }> {
  const sameWindow = state.kind !== "none" && sameWindowIdentity(state.window, window);
  const prefs: CapturePreferences = sameWindow
    ? {
        preferredAfterMode: state.prefs.preferredAfterMode,
        ...(state.prefs.maxImageDimension !== undefined
          ? { maxImageDimension: state.prefs.maxImageDimension }
          : {}),
      }
    : defaultCapturePreferences();
  return { kind: "bound", window, prefs };
}

export interface ApplyCaptureInput {
  readonly window: WindowRecord;
  /** Effective capture mode after any text-only degradation. */
  readonly effectiveMode: ComputerUseMode;
  readonly elements: readonly ElementRecord[];
  /** Exact dimensions of the image returned by this capture, if any. */
  readonly screenshot?: { readonly width: number; readonly height: number };
  /** Explicit `max_image_dimension` passed to this capture call, if any. */
  readonly maxImageDimension?: number;
  /** Platform running `cua-driver` (`"darwin"` preserves same-size `ax` frames). */
  readonly platform: TargetPlatform;
}

/**
 * Transition to `captured` after a full `get_window_state` read.
 *
 * - `mode: "ax"` preserves `prefs.preferredAfterMode` and `prefs.maxImageDimension`
 *   when re-reading the same window.
 * - `mode: "ax"` preserves the prior `screenshot` ONLY when `platform === "darwin"`,
 *   the prior state was `captured` with a screenshot, same `(pid, windowId)`, and
 *   `sameWindowSize(prev, next)`. On Linux (`platform !== "darwin"`), `ax` retires
 *   the screenshot frame (matching upstream Linux `publish_for_session` with
 *   `window_size = None`).
 */
export function applyCapture(
  state: TargetSnapshotState,
  input: ApplyCaptureInput,
): Extract<TargetSnapshotState, { kind: "captured" }> {
  const sameWindow = state.kind !== "none" && sameWindowIdentity(state.window, input.window);

  let preferredAfterMode: "som" | "vision";
  let maxImageDimension: number | undefined;
  if (input.effectiveMode === "vision") {
    preferredAfterMode = "vision";
    maxImageDimension = input.maxImageDimension;
  } else if (input.effectiveMode === "som") {
    preferredAfterMode = "som";
    maxImageDimension = input.maxImageDimension;
  } else {
    preferredAfterMode = sameWindow ? state.prefs.preferredAfterMode : "som";
    maxImageDimension =
      input.maxImageDimension ?? (sameWindow ? state.prefs.maxImageDimension : undefined);
  }

  const prefs: CapturePreferences = {
    preferredAfterMode,
    ...(maxImageDimension !== undefined ? { maxImageDimension } : {}),
  };

  let screenshot: ScreenshotFrame | undefined;
  if (input.screenshot) {
    screenshot = {
      width: input.screenshot.width,
      height: input.screenshot.height,
      ...(input.window.bounds
        ? {
            windowSize: {
              width: input.window.bounds.width,
              height: input.window.bounds.height,
            },
          }
        : {}),
    };
  } else if (
    input.effectiveMode === "ax" &&
    input.platform === "darwin" &&
    state.kind === "captured" &&
    state.screenshot !== undefined &&
    sameWindow &&
    sameWindowSize(state.screenshot.windowSize ?? state.window.bounds, input.window.bounds)
  ) {
    screenshot = state.screenshot;
  }

  const elements = new Map<number, ElementRecord>();
  for (const element of input.elements) {
    elements.set(element.index, element);
  }

  return {
    kind: "captured",
    window: input.window,
    prefs,
    elements,
    ...(screenshot ? { screenshot } : {}),
  };
}

/**
 * Transition after a `changes_only` diff/`no_change` read: clears elements and
 * screenshot (since indices may have shifted under `no_change`) while keeping
 * the active window bound and preserving `prefs` for a subsequent `capture_after`.
 */
export function applyChangesOnly(
  state: TargetSnapshotState,
  window: WindowRecord,
): Extract<TargetSnapshotState, { kind: "bound" }> {
  return bindWindow(state, window);
}

/**
 * Invalidate element tokens and screenshot coordinates after a mutation or
 * state-changing refusal, while retaining the bound window and capture preferences.
 */
export function invalidateSnapshot(
  state: TargetSnapshotState,
): Extract<TargetSnapshotState, { kind: "none" | "bound" }> {
  if (state.kind === "none") return state;
  if (state.kind === "bound") return state;
  return {
    kind: "bound",
    window: state.window,
    prefs: state.prefs,
  };
}

export function clearTarget(): Extract<TargetSnapshotState, { kind: "none" }> {
  return INITIAL_TARGET_STATE;
}

// ── Key Repeat Execution State Machine ────────────────────────────────────────

export type ComputerUseDriverEffect = "confirmed" | "partial" | "unverifiable" | "suspected_noop";

export type ComputerUseActionCommit = "committed" | "not_committed" | "unproven";

/** The closed 0.84.1 `ActionResult` (`cua-driver-contract/src/outputs.rs`). */
export interface DriverActionOutcome {
  readonly effect: ComputerUseDriverEffect;
  readonly route: string;
  readonly delivery?: { readonly mode: string; readonly delivered_count?: number };
  readonly evidence?: ReadonlyArray<{ readonly kind: string; readonly detail?: string }>;
  readonly escalation?: { readonly target: string; readonly reason: string };
  readonly committed?: ComputerUseActionCommit;
  readonly hint?: string;
}

export interface KeyRepeatEarlyStop {
  readonly reason: "suspected_noop" | "partial";
  readonly afterStep: number;
}

export type KeyRepeatState =
  | { readonly kind: "ready"; readonly total: number }
  | {
      readonly kind: "running";
      readonly completed: number;
      readonly total: number;
      readonly lastOutcome?: DriverActionOutcome;
      readonly lastText?: string;
    }
  | {
      readonly kind: "completed";
      readonly completed: number;
      readonly total: number;
      readonly outcome: DriverActionOutcome;
      readonly lastText?: string;
      readonly stoppedEarly?: KeyRepeatEarlyStop;
    }
  | { readonly kind: "failed_before_input"; readonly error: unknown }
  | {
      readonly kind: "partial_failure";
      readonly completed: number;
      readonly total: number;
      readonly cause: unknown;
    };

export function readyKeyRepeat(total: number): Extract<KeyRepeatState, { kind: "ready" }> {
  if (!Number.isSafeInteger(total) || total < 1) {
    throw new RangeError(`Key repeat total must be a positive integer, got ${String(total)}.`);
  }
  return { kind: "ready", total };
}

export function startKeyRepeat(
  stateOrTotal: Extract<KeyRepeatState, { kind: "ready" }> | number,
): Extract<KeyRepeatState, { kind: "running" }> {
  const ready = typeof stateOrTotal === "number" ? readyKeyRepeat(stateOrTotal) : stateOrTotal;
  return { kind: "running", completed: 0, total: ready.total };
}

/**
 * Record a successful key press. Stops early when `outcome.effect` is
 * `"suspected_noop"` or `"partial"` and more steps remain, so later presses
 * never mask an earlier degraded outcome.
 */
export function recordKeyPressSuccess(
  state: Extract<KeyRepeatState, { kind: "running" }>,
  outcome: DriverActionOutcome,
  lastText?: string,
): Extract<KeyRepeatState, { kind: "running" | "completed" }> {
  const completed = state.completed + 1;
  const textField = lastText ? { lastText } : {};
  if (
    (outcome.effect === "suspected_noop" || outcome.effect === "partial") &&
    completed < state.total
  ) {
    return {
      kind: "completed",
      completed,
      total: state.total,
      outcome,
      ...textField,
      stoppedEarly: { reason: outcome.effect, afterStep: completed },
    };
  }
  if (completed >= state.total) {
    return {
      kind: "completed",
      completed,
      total: state.total,
      outcome,
      ...textField,
    };
  }
  return {
    kind: "running",
    completed,
    total: state.total,
    lastOutcome: outcome,
    ...textField,
  };
}

/**
 * Record a failed key press. Zero completed presses yields `failed_before_input`;
 * one or more completed presses yields `partial_failure` so the caller never
 * misreports "nothing was sent".
 */
export function recordKeyPressFailure(
  state: Extract<KeyRepeatState, { kind: "running" }>,
  error: unknown,
): Extract<KeyRepeatState, { kind: "failed_before_input" | "partial_failure" }> {
  if (state.completed === 0) {
    return { kind: "failed_before_input", error };
  }
  return {
    kind: "partial_failure",
    completed: state.completed,
    total: state.total,
    cause: error,
  };
}

/**
 * Skip cua-driver's post-action wait on intermediate repeat presses (`step < total - 1`)
 * and on any mutation followed immediately by `capture_after`.
 */
export function shouldSkipPostActionWait(options: {
  readonly step: number;
  readonly total: number;
  readonly captureAfter: boolean;
}): boolean {
  return options.step < options.total - 1 || options.captureAfter;
}
