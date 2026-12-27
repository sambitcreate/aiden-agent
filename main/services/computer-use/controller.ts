import { CallToolResultSchema } from "@modelcontextprotocol/sdk/types.js";
import type { AgentToolResult } from "@earendil-works/pi-agent-core";
import type { ImageContent, TextContent } from "@earendil-works/pi-ai";
import {
  CUA_DRIVER_ELEMENT_TOKEN_PATTERN,
  CUA_DRIVER_TYPED_TARGET_TOOLS,
  CuaDriverError,
  type CuaDriverToolInfo,
} from "./contract.js";
import type { CuaDriverCallOptions } from "./session.js";
import type { ComputerUseArgs, ComputerUseMode } from "./schema.js";
import {
  ComputerUseGrantLedger,
  ComputerUseSafetyError,
  type ComputerUseBoundTarget,
  type ComputerUseGrantPrepared,
  computerUseNeedsApproval,
  normalizeComputerUseArgs,
  parseComputerUseKeyChord,
  summarizeComputerUseApproval,
} from "./safety.js";
import type {
  FormFillBatchPlan,
  FormFillBatchResult,
  FormFillRowResult,
} from "../form-fill/batch-core.js";
import { FORM_FILL_UNAVAILABLE_MESSAGE } from "../../../renderer/shared/form-fill-availability.js";
import { COMPUTER_USE_SETUP_REASON } from "./access-gate.js";
import {
  INITIAL_TARGET_STATE,
  applyCapture,
  applyChangesOnly,
  bindWindow,
  clearTarget,
  invalidateSnapshot,
  readyKeyRepeat,
  recordKeyPressFailure,
  recordKeyPressSuccess,
  shouldSkipPostActionWait,
  startKeyRepeat,
  targetPreferences,
  targetWindow,
  type Bounds,
  type ComputerUseActionCommit,
  type ComputerUseDriverEffect,
  type DriverActionOutcome,
  type ElementRecord,
  type KeyRepeatState,
  type TargetPlatform,
  type TargetSnapshotState,
  type WindowRecord,
} from "./state-machine.js";

export type { ComputerUseActionCommit, ComputerUseDriverEffect, TargetPlatform };

const ACTION_TIMEOUT_MS = 30_000;
export const COMPUTER_USE_DISCOVERY_TIMEOUT_MS = 120_000;
const CAPTURE_TIMEOUT_MS = 60_000;
const MAX_DRIVER_TEXT_CHARS = 96_000;
const REFUSAL_DETAIL_MAX_CHARS = 1_000;
const DRIVER_REJECTED_PREFIX = "cua-driver rejected the action: ";
const MAX_IMAGE_BASE64_CHARS = 60 * 1024 * 1024;
const DESKTOP_NAMES = new Set(["screen", "desktop"]);
/** get_window_state's own default AX walk cap (`get_window_state.rs`). */
const AX_WALK_CEILING = 2_000;
const AX_WALK_FLOOR = 500;

/**
 * The driver's max_elements caps AX nodes walked, including the structural
 * rows it never returns, so the model's element budget alone would truncate
 * the tree early. Walk generously; the returned list is capped locally.
 */
function axWalkBudget(maximumElements: number): number {
  return Math.min(AX_WALK_CEILING, Math.max(AX_WALK_FLOOR, maximumElements * 5));
}

export interface CuaDriverSessionLike {
  readonly ready: boolean;
  readonly toolCatalog: ReadonlyMap<string, CuaDriverToolInfo>;
  readonly platform?: TargetPlatform;
  supports(tool: string, capability: string): boolean;
  callTool(
    name: string,
    args?: Record<string, unknown>,
    options?: CuaDriverCallOptions,
  ): Promise<unknown>;
  close(): Promise<void>;
}

export interface CuaDriverHostLike {
  createSession(signal?: AbortSignal): Promise<CuaDriverSessionLike>;
  shutdown(): Promise<void>;
}

export type CuaDriverHostFactory = (signal: AbortSignal) => Promise<CuaDriverHostLike>;

export interface ComputerUseTargetDetails {
  pid: number;
  windowId: number;
  app?: string;
  title?: string;
}

export interface ComputerUseResultDetails {
  action: ComputerUseArgs["action"];
  mode?: ComputerUseMode;
  requestedMode?: ComputerUseMode;
  target?: ComputerUseTargetDetails;
  width?: number;
  height?: number;
  elementCount?: number;
  degradedToAccessibility?: boolean;
  /** cua-driver's account of the action (`ActionResult.effect`), never `refused`. */
  driverEffect?: ComputerUseDriverEffect;
  /** Route the driver used (`ActionResult.route`). */
  driverRoute?: string;
  /** Delivery the driver reports (`ActionResult.delivery.mode`). */
  deliveryMode?: string;
  /** Delivered unit count, present for a `partial` effect. */
  deliveredCount?: number;
  /** Evidence kinds behind a `confirmed` effect. */
  evidence?: string[];
  /** Driver advice for the next rung; the harness decides whether to follow it. */
  escalation?: { target: string; reason: string };
  /** End-of-edit commit verdict reported by 0.84.1 text actions, when valid. */
  committed?: ComputerUseActionCommit;
  capturedAfter?: boolean;
  /** capture only: a `changes_only` read that returned the driver's diff. */
  changesOnly?: boolean;
  /** verify only: the aggregate verify_state status. */
  verifyStatus?: ComputerUseVerifyStatus;
}

export type ComputerUseVerifyStatus = "satisfied" | "unsatisfied" | "unknown";

/** An element as an approval describes it: its role and label only, never its value. */
export interface ComputerUseApprovalElement {
  role?: string;
  label?: string;
}

export interface ComputerUseApprovalDescriptor {
  toolName: "computer_use";
  summary: string;
  target: ComputerUseTargetDetails;
  grant: ComputerUseGrantPrepared;
  /** The element the action targets in the latest capture (by number, or under its pixel). */
  element?: ComputerUseApprovalElement;
  /** type and key: the element an earlier action in this window last put focus on. */
  focusedElement?: ComputerUseApprovalElement;
  /** The window's latest full capture showed a secure text field. */
  secureFieldInCapture?: boolean;
  menuPath?: readonly string[];
}

interface AppRecord {
  pid?: number;
  name?: string;
  bundleId?: string;
  running?: boolean;
  active?: boolean;
}

type ActiveTargetState = Extract<TargetSnapshotState, { kind: "bound" | "captured" }>;

/**
 * What the rules classifier may know about one window between captures:
 * every action invalidates the element map, so the element a click or
 * set_value focused, and whether the last full capture showed a secure text
 * field, are kept here until another window is targeted.
 */
interface WindowFacts {
  pid: number;
  windowId: number;
  focused?: ComputerUseApprovalElement;
  secureField: boolean;
}

interface DriverImage {
  data: string;
  mimeType: "image/png" | "image/jpeg";
  width: number;
  height: number;
}

interface ParsedDriverResult {
  text: string;
  image?: DriverImage;
  structured: Record<string, unknown> | null;
}

interface DriverCall {
  tool: string;
  args: Record<string, unknown>;
}

const ACTION_EFFECTS = new Set([
  "confirmed",
  "partial",
  "unverifiable",
  "suspected_noop",
  "refused",
]);
const ACTION_COMMITS = new Set(["committed", "not_committed", "unproven"]);
const ACTION_HINT_MAX_CHARS = 400;
const MAX_OBSERVATIONS = 200;
const JPEG_DEFAULT_QUALITY = 80;
const ACTION_ROUTES = new Set([
  "accessibility",
  "synthetic_events",
  "global_input",
  "system_api",
  "dom",
  "trusted_input",
]);
const DELIVERY_MODES = new Set(["background", "foreground", "not_applicable", "unknown"]);
const EVIDENCE_KINDS = new Set(["value_readback", "window_change"]);
const ESCALATION_TARGETS = new Set(["pixel", "foreground", "page", "session"]);
const ESCALATION_REASONS = new Set([
  "route_unavailable",
  "delivery_failed",
  "effect_unconfirmed",
  "suspected_noop",
  "permission_required",
]);
/** Refusal codes meaning the exact (pid, window_id) target no longer resolves. */
const WINDOW_TARGET_REFUSALS = new Set([
  "ambiguous_window_target",
  "window_target_not_found",
  "window_target_mismatch",
  "window_id_not_found",
  "window_owner_pid_mismatch",
  "desktop_coordinate_scope_required",
  "element_bounds_unavailable",
]);
/**
 * Refusals proving the target lacked keyboard focus or document menu context;
 * nothing was sent. macOS 0.84.1 sends both `window_not_key` (including
 * sibling-window `invoke_menu`) and `target_focus_unconfirmed` (`press_key`).
 */
const FOCUS_REFUSALS = new Set(["window_not_key", "target_focus_unconfirmed"]);
/**
 * Refusals only macOS setup can clear. The macOS 0.84.1 driver reports
 * `windowserver_connection_invalid` as a `reason` under `background_unavailable`
 * (handled in refusalError) and `automation_consent_required` on Apple Events
 * save/rename paths; the other direct codes stay mapped forward-compatibly.
 */
const READINESS_REFUSALS = new Set([
  "windowserver_connection_invalid",
  "permission_required",
  "direct_capture_consent_required",
  "automation_consent_required",
]);
/**
 * Refusals a visible foreground retry can satisfy. The macOS 0.84.1 driver
 * sends `background_unavailable`; `electron_main_process_unavailable` is a
 * forward-compatible mapping.
 */
const FOREGROUND_REFUSALS = new Set([
  "background_unavailable",
  "electron_main_process_unavailable",
]);

class ComputerUseDriverActionError extends Error {
  constructor(
    message: string,
    readonly poisonsSession = false,
    /** Machine-readable refusal code from the driver's error envelope. */
    readonly code?: string,
    /** The driver could not account for input it may already have delivered. */
    readonly executionUnknown = false,
    /**
     * The envelope's `effect` and `reason` (`delivery.rs`
     * background_unavailable_result): an effect other than `refused` means
     * input was already posted before the driver stopped.
     */
    readonly envelope: { effect?: string; reason?: string } = {},
  ) {
    super(message);
    this.name = "ComputerUseDriverActionError";
  }
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function safeString(value: unknown, maximum = 1_000): string | undefined {
  if (typeof value !== "string") return undefined;
  return value.replace(/\0/gu, "").slice(0, maximum);
}

function safeNumber(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) ? value : undefined;
}

function safeInteger(value: unknown, minimum = 0): number | undefined {
  return Number.isSafeInteger(value) && (value as number) >= minimum
    ? (value as number)
    : undefined;
}

function parseBounds(value: unknown): Bounds | undefined {
  const bounds = asRecord(value);
  if (!bounds) return undefined;
  const x = safeNumber(bounds.x);
  const y = safeNumber(bounds.y);
  const width = safeNumber(bounds.width ?? bounds.w);
  const height = safeNumber(bounds.height ?? bounds.h);
  if (x === undefined || y === undefined || width === undefined || height === undefined) return;
  if (width <= 0 || height <= 0) return;
  return { x, y, width, height };
}

function desktopShellPriority(window: WindowRecord): number | null {
  const app = window.appName.trim().toLowerCase();
  const title = window.title.trim().toLowerCase();
  if (app === "finder" && (title === "desktop" || title === "")) return 0;
  if (["progman", "workerw", "program manager"].includes(app)) return 0;
  if (
    ["explorer", "explorer.exe"].includes(app) &&
    ["desktop", "program manager", "taskbar", "shell_traywnd", ""].includes(title)
  ) {
    return title === "taskbar" || title === "shell_traywnd" ? 1 : 0;
  }
  if (
    ["gnome-shell", "plasmashell", "xfdesktop"].includes(app) &&
    (title === "desktop" || title === "")
  ) {
    return 0;
  }
  if (app === "dock" && (title === "dock" || title === "")) return 1;
  return null;
}

function parsePngDimensions(bytes: Buffer): [number, number] | null {
  if (
    bytes.length < 24 ||
    !bytes.subarray(0, 8).equals(Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]))
  ) {
    return null;
  }
  const width = bytes.readUInt32BE(16);
  const height = bytes.readUInt32BE(20);
  return width > 0 && height > 0 ? [width, height] : null;
}

function parseJpegDimensions(bytes: Buffer): [number, number] | null {
  if (bytes.length < 4 || bytes[0] !== 0xff || bytes[1] !== 0xd8) return null;
  let offset = 2;
  while (offset + 9 < bytes.length) {
    if (bytes[offset] !== 0xff) {
      offset += 1;
      continue;
    }
    const marker = bytes[offset + 1];
    offset += 2;
    if (marker === 0xd8 || marker === 0xd9) continue;
    if (marker === 0xda || offset + 2 > bytes.length) break;
    const length = bytes.readUInt16BE(offset);
    if (length < 2 || offset + length > bytes.length) break;
    if (
      [0xc0, 0xc1, 0xc2, 0xc3, 0xc5, 0xc6, 0xc7, 0xc9, 0xca, 0xcb, 0xcd, 0xce, 0xcf].includes(
        marker,
      )
    ) {
      const height = bytes.readUInt16BE(offset + 3);
      const width = bytes.readUInt16BE(offset + 5);
      return width > 0 && height > 0 ? [width, height] : null;
    }
    offset += length;
  }
  return null;
}

function parseDriverImage(data: string, mimeType: string): DriverImage {
  if (
    data.length === 0 ||
    data.length > MAX_IMAGE_BASE64_CHARS ||
    data.startsWith("data:") ||
    data.length % 4 !== 0 ||
    !/^[A-Za-z0-9+/]*={0,2}$/u.test(data)
  ) {
    throw new ComputerUseDriverActionError("Computer Use returned an invalid screenshot.", true);
  }
  if (mimeType !== "image/png" && mimeType !== "image/jpeg") {
    throw new ComputerUseDriverActionError(
      "Computer Use returned an unsupported screenshot type.",
      true,
    );
  }
  const bytes = Buffer.from(data, "base64");
  const dimensions =
    mimeType === "image/png" ? parsePngDimensions(bytes) : parseJpegDimensions(bytes);
  if (!dimensions || dimensions[0] < 8 || dimensions[1] < 8) {
    throw new ComputerUseDriverActionError("Computer Use returned an unusable screenshot.", true);
  }
  return { data, mimeType, width: dimensions[0], height: dimensions[1] };
}

function parseDriverResult(raw: unknown): ParsedDriverResult {
  let parsed: ReturnType<typeof CallToolResultSchema.parse>;
  try {
    parsed = CallToolResultSchema.parse(raw);
  } catch {
    throw new ComputerUseDriverActionError("Computer Use returned a malformed tool result.", true);
  }
  const textParts: string[] = [];
  let image: DriverImage | undefined;
  for (const part of parsed.content) {
    if (part.type === "text") {
      textParts.push(part.text);
    } else if (part.type === "image") {
      if (image)
        throw new ComputerUseDriverActionError("Computer Use returned multiple screenshots.", true);
      image = parseDriverImage(part.data, part.mimeType);
    } else {
      throw new ComputerUseDriverActionError(
        "Computer Use returned unsupported result content.",
        true,
      );
    }
  }
  const text = textParts
    .join("\n")
    .replace(/\0/gu, "")
    .replace(/data:image\/[a-z0-9.+-]+;base64,[a-z0-9+/=]+/giu, "[screenshot omitted]")
    .replace(/[a-z0-9+/]{256,}={0,2}/giu, "[encoded data omitted]")
    .slice(0, MAX_DRIVER_TEXT_CHARS);
  if (parsed.isError === true) {
    const structured = asRecord(parsed.structuredContent);
    const effect = identifier(structured?.effect);
    const reason = identifier(structured?.reason);
    const hint = refusalHint(structured);
    const rawText = text.trim();
    const maxDetailChars = REFUSAL_DETAIL_MAX_CHARS - DRIVER_REJECTED_PREFIX.length;
    let detail: string | undefined;
    if (hint) {
      const separator = " — ";
      const cappedText = rawText.slice(0, maxDetailChars);
      if (cappedText.includes(hint)) {
        detail = cappedText;
      } else {
        const textBudget = maxDetailChars - hint.length - separator.length;
        const boundedText = textBudget > 0 ? rawText.slice(0, textBudget).trimEnd() : "";
        detail = boundedText ? `${boundedText}${separator}${hint}` : hint.slice(0, maxDetailChars);
      }
    } else {
      detail = rawText.slice(0, 2_000) || undefined;
    }
    throw new ComputerUseDriverActionError(
      detail ? `${DRIVER_REJECTED_PREFIX}${detail}` : "cua-driver rejected the action.",
      false,
      refusalCode(structured),
      // tool.rs / mcp_result.rs: output-contract failures after dispatch.
      structured?.execution_state === "unknown",
      { ...(effect ? { effect } : {}), ...(reason ? { reason } : {}) },
    );
  }
  return { text, image, structured: asRecord(parsed.structuredContent) };
}

/**
 * The refusal code from either 0.34 error envelope:
 * `{status:"refused", refusal:{code}}` (element-token and dispatch paths) or
 * `{code, effect:"refused"}` (window-target and delivery paths).
 */
function refusalCode(structured: Record<string, unknown> | null): string | undefined {
  if (!structured) return undefined;
  return identifier(
    structured.code ?? asRecord(structured.refusal)?.code ?? asRecord(structured.error)?.code,
  );
}

/** Bounded recovery hint from `error.hint`, `refusal.hint`, or top-level 0.38 `hint`. */
function refusalHint(structured: Record<string, unknown> | null): string | undefined {
  if (!structured) return undefined;
  const raw =
    safeString(asRecord(structured.error)?.hint, 1_000)?.trim() ||
    safeString(asRecord(structured.refusal)?.hint, 1_000)?.trim() ||
    safeString(structured.hint, 1_000)?.trim();
  return raw || undefined;
}

/** A driver machine identifier (`code`, `effect`, `reason`), or undefined. */
function identifier(value: unknown): string | undefined {
  return typeof value === "string" && /^[a-z][a-z0-9_]{0,63}$/u.test(value) ? value : undefined;
}

function enumString(value: unknown, allowed: ReadonlySet<string>): string | undefined {
  return typeof value === "string" && allowed.has(value) ? value : undefined;
}

/**
 * Parse the closed 0.34 action result. A successful action tool always
 * answers with it, so anything else is contract drift and poisons the session.
 * A `refused` effect carries `error.code` and is raised as that refusal.
 */
function parseActionResult(structured: Record<string, unknown> | null): DriverActionOutcome {
  const effect = enumString(structured?.effect, ACTION_EFFECTS);
  const route = enumString(structured?.route, ACTION_ROUTES);
  if (!structured || !effect || !route) {
    throw new ComputerUseDriverActionError(
      "Computer Use returned an action result outside the pinned contract.",
      true,
    );
  }
  if (effect === "refused") {
    const hint = refusalHint(structured);
    throw new ComputerUseDriverActionError(
      hint ? `cua-driver refused the action: ${hint}` : "cua-driver refused the action.",
      false,
      refusalCode(structured),
    );
  }
  const delivery = asRecord(structured.delivery);
  const deliveryMode = enumString(delivery?.mode, DELIVERY_MODES);
  const deliveredCount = safeInteger(delivery?.delivered_count, 0);
  const evidence = Array.isArray(structured.evidence)
    ? structured.evidence.slice(0, 16).flatMap((value) => {
        const item = asRecord(value);
        const kind = enumString(item?.kind, EVIDENCE_KINDS);
        if (!kind) return [];
        const detail = safeString(item?.detail, 1_000);
        return [{ kind, ...(detail ? { detail } : {}) }];
      })
    : undefined;
  const escalationRecord = asRecord(structured.escalation);
  const escalationTarget = enumString(escalationRecord?.target, ESCALATION_TARGETS);
  const escalationReason = enumString(escalationRecord?.reason, ESCALATION_REASONS);
  const committed = enumString(structured.committed, ACTION_COMMITS) as
    | ComputerUseActionCommit
    | undefined;
  const hint = safeString(structured.hint, ACTION_HINT_MAX_CHARS)?.trim() || undefined;
  return {
    effect: effect as ComputerUseDriverEffect,
    route,
    ...(deliveryMode
      ? {
          delivery: {
            mode: deliveryMode,
            ...(deliveredCount !== undefined ? { delivered_count: deliveredCount } : {}),
          },
        }
      : {}),
    ...(evidence?.length ? { evidence } : {}),
    ...(escalationTarget && escalationReason
      ? { escalation: { target: escalationTarget, reason: escalationReason } }
      : {}),
    ...(committed ? { committed } : {}),
    ...(hint ? { hint } : {}),
  };
}

function outcomeDetails(outcome: DriverActionOutcome): Partial<ComputerUseResultDetails> {
  return {
    driverEffect: outcome.effect,
    driverRoute: outcome.route,
    ...(outcome.delivery ? { deliveryMode: outcome.delivery.mode } : {}),
    ...(outcome.delivery?.delivered_count !== undefined
      ? { deliveredCount: outcome.delivery.delivered_count }
      : {}),
    ...(outcome.evidence ? { evidence: outcome.evidence.map((item) => item.kind) } : {}),
    ...(outcome.escalation ? { escalation: outcome.escalation } : {}),
    ...(outcome.committed ? { committed: outcome.committed } : {}),
  };
}

function normalizeWindows(result: ParsedDriverResult): WindowRecord[] {
  const raw = result.structured?.windows;
  if (!Array.isArray(raw)) return [];
  const windows: WindowRecord[] = [];
  for (const value of raw.slice(0, 2_000)) {
    const window = asRecord(value);
    if (!window) continue;
    // 0.84.1 list_windows tags macOS's window-sharing indicator overlay so
    // callers never mistake it for one of the application's own windows.
    if (window.kind === "window_sharing_indicator") continue;
    const pid = safeInteger(window.pid, 1);
    const windowId = safeInteger(window.window_id ?? window.windowId, 1);
    if (pid === undefined || windowId === undefined) continue;
    windows.push({
      pid,
      windowId,
      appName: safeString(window.app_name ?? window.appName, 512) ?? "",
      title: safeString(window.title, 1_000) ?? "",
      bounds: parseBounds(window.bounds),
      zIndex: safeNumber(window.z_index ?? window.zIndex) ?? 0,
      isOnScreen:
        typeof window.is_on_screen === "boolean"
          ? window.is_on_screen
          : typeof window.on_screen === "boolean"
            ? window.on_screen
            : window.off_screen !== true,
    });
  }
  return windows.sort((left, right) => {
    if (left.isOnScreen !== right.isOnScreen) return left.isOnScreen ? -1 : 1;
    return right.zIndex - left.zIndex;
  });
}

function normalizeApps(result: ParsedDriverResult): AppRecord[] {
  const raw = result.structured?.apps;
  if (!Array.isArray(raw)) return [];
  const apps: AppRecord[] = [];
  for (const value of raw.slice(0, 2_000)) {
    const app = asRecord(value);
    if (!app) continue;
    const normalized: AppRecord = {
      pid: safeInteger(app.pid, 1),
      name: safeString(app.name ?? app.app_name ?? app.display_name, 512),
      bundleId: safeString(app.bundle_id ?? app.bundleId, 512),
      running: typeof app.running === "boolean" ? app.running : undefined,
      active: typeof app.active === "boolean" ? app.active : undefined,
    };
    if (normalized.pid !== undefined || normalized.name || normalized.bundleId)
      apps.push(normalized);
  }
  return apps;
}

/** `AXSecureTextField` (macOS) or AT-SPI `password text` (Linux), as a role or subrole. */
function isSecureTextRole(role: string | undefined): boolean {
  if (role === undefined) return false;
  const normalized = role.replace(/^AX/u, "");
  return /secure\s*text\s*field/iu.test(normalized) || /password[\s_-]*text/iu.test(normalized);
}

/** The innermost captured element whose screenshot frame contains the pixel. */
function elementAt(
  target: ActiveTargetState,
  coordinate: readonly number[],
): ElementRecord | undefined {
  if (target.kind !== "captured") return undefined;
  const [x, y] = coordinate;
  if (x === undefined || y === undefined) return undefined;
  let best: ElementRecord | undefined;
  let bestArea = Number.POSITIVE_INFINITY;
  for (const element of target.elements.values()) {
    const frame = element.screenshotFrame;
    if (
      !frame ||
      x < frame.x ||
      y < frame.y ||
      x >= frame.x + frame.width ||
      y >= frame.y + frame.height
    )
      continue;
    const area = frame.width * frame.height;
    if (area < bestArea) {
      best = element;
      bestArea = area;
    }
  }
  return best;
}

function normalizeObservations(result: ParsedDriverResult): {
  observations?: Array<string | Record<string, unknown>>;
  truncated: boolean;
} {
  const raw = result.structured?.observations;
  if (!Array.isArray(raw)) {
    return { truncated: result.structured?.observations_truncated === true };
  }
  const observations: Array<string | Record<string, unknown>> = [];
  for (const item of raw.slice(0, MAX_OBSERVATIONS)) {
    if (typeof item === "string") {
      const text = safeString(item, 500)?.trim();
      if (text) observations.push(text);
      continue;
    }
    const record = asRecord(item);
    if (!record) continue;
    const role = safeString(record.role, 128);
    const label = safeString(record.label, 500);
    const value = safeString(record.value, 500);
    if (!role && !label && !value) continue;
    const depth = safeInteger(record.depth, 0);
    const parentIndex = safeInteger(record.parent_index, 0);
    const frame = parseBounds(record.frame);
    const automationId = safeString(record.automation_id, 256);
    const inWebContent =
      typeof record.in_web_content === "boolean" ? record.in_web_content : undefined;
    observations.push({
      ...(role ? { role } : {}),
      ...(label ? { label } : {}),
      ...(value ? { value } : {}),
      ...(depth !== undefined ? { depth } : {}),
      ...(parentIndex !== undefined ? { parent_index: parentIndex } : {}),
      ...(frame ? { frame } : {}),
      ...(automationId ? { automation_id: automationId } : {}),
      ...(inWebContent !== undefined ? { in_web_content: inWebContent } : {}),
    });
  }
  const truncated =
    result.structured?.observations_truncated === true || raw.length > MAX_OBSERVATIONS;
  return { ...(observations.length ? { observations } : {}), truncated };
}

function normalizeElements(result: ParsedDriverResult, maximum: number): ElementRecord[] {
  const raw = result.structured?.elements;
  if (!Array.isArray(raw)) return [];
  const elements: ElementRecord[] = [];
  for (const value of raw.slice(0, maximum)) {
    const element = asRecord(value);
    if (!element) continue;
    const index = safeInteger(element.element_index ?? element.index, 0);
    if (index === undefined) continue;
    const rawActions = Array.isArray(element.actions) ? element.actions : undefined;
    const role = safeString(element.role, 256);
    const selected = typeof element.selected === "boolean" ? element.selected : undefined;
    const toggle = role !== undefined && /checkbox|radiobutton/iu.test(role);
    const token = safeString(element.element_token, 512);
    const normalized: ElementRecord = {
      index,
      token: token && CUA_DRIVER_ELEMENT_TOKEN_PATTERN.test(token) ? token : undefined,
      role,
      label: safeString(element.label, 1_000),
      value: safeString(element.value, 1_000),
      checked: toggle ? selected : undefined,
      selected,
      enabled: typeof element.enabled === "boolean" ? element.enabled : undefined,
      actions: rawActions
        ?.map((action) => safeString(action, 128))
        .filter((action): action is string => action !== undefined)
        .slice(0, 32),
      frame: parseBounds(element.frame),
      screenshotFrame: parseBounds(element.screenshot_frame),
      parentIndex: safeInteger(element.parent_index, 0),
      depth: safeInteger(element.depth, 0),
    };
    elements.push(normalized);
  }
  return elements;
}

function publicWindow(window: WindowRecord): Record<string, unknown> {
  return {
    pid: window.pid,
    window_id: window.windowId,
    app_name: window.appName,
    title: window.title,
    ...(window.bounds ? { bounds: window.bounds } : {}),
    z_index: window.zIndex,
    is_on_screen: window.isOnScreen,
  };
}

function publicApp(app: AppRecord): Record<string, unknown> {
  return {
    ...(app.pid !== undefined ? { pid: app.pid } : {}),
    ...(app.name ? { name: app.name } : {}),
    ...(app.bundleId ? { bundle_id: app.bundleId } : {}),
    ...(app.running !== undefined ? { running: app.running } : {}),
    ...(app.active !== undefined ? { active: app.active } : {}),
  };
}

function publicElement(element: ElementRecord): Record<string, unknown> {
  return {
    element_index: element.index,
    ...(element.role ? { role: element.role } : {}),
    ...(element.label ? { label: element.label } : {}),
    ...(element.value ? { value: element.value } : {}),
    ...(typeof element.selected === "boolean" ? { selected: element.selected } : {}),
    ...(element.enabled === false ? { enabled: false } : {}),
    ...(element.actions?.length ? { actions: element.actions } : {}),
    ...(element.frame ? { frame: element.frame } : {}),
    ...(element.parentIndex !== undefined ? { parent_index: element.parentIndex } : {}),
    ...(element.depth !== undefined ? { depth: element.depth } : {}),
  };
}

function textResult(
  payload: Record<string, unknown>,
  details: ComputerUseResultDetails,
  image?: DriverImage,
): AgentToolResult<ComputerUseResultDetails> {
  const content: (TextContent | ImageContent)[] = [{ type: "text", text: JSON.stringify(payload) }];
  if (image) content.push({ type: "image", data: image.data, mimeType: image.mimeType });
  return { content, details };
}

/** Adds a `note` to a capture result's JSON text block. */
function withCaptureNote(
  result: AgentToolResult<ComputerUseResultDetails>,
  note: string,
): AgentToolResult<ComputerUseResultDetails> {
  const [first, ...rest] = result.content;
  if (first?.type !== "text") return result;
  const payload = JSON.parse(first.text) as Record<string, unknown>;
  return {
    ...result,
    content: [{ type: "text", text: JSON.stringify({ ...payload, note }) }, ...rest],
  };
}

function abortError(signal?: AbortSignal): ComputerUseSafetyError {
  return signal?.reason instanceof ComputerUseSafetyError
    ? signal.reason
    : new ComputerUseSafetyError("cancelled", "Computer Use was cancelled.");
}

function waitFor(milliseconds: number, signal: AbortSignal): Promise<void> {
  if (signal.aborted) return Promise.reject(abortError(signal));
  return new Promise((resolve, reject) => {
    const finish = (error?: Error) => {
      clearTimeout(timer);
      signal.removeEventListener("abort", aborted);
      if (error) reject(error);
      else resolve();
    };
    const aborted = () => finish(abortError(signal));
    const timer = setTimeout(() => finish(), milliseconds);
    signal.addEventListener("abort", aborted, { once: true });
    if (signal.aborted) aborted();
  });
}

const VERIFY_STATUSES = new Set(["satisfied", "unsatisfied", "unknown"]);
const UNKNOWN_REASONS = new Set([
  "invalid_predicate",
  "unsupported_predicate",
  "untrusted_source",
  "multi_match",
  "target_missing",
  "observation_unavailable",
  "stability_unproven",
]);

/** Aiden's flat element predicate becomes verify_state's `{selector, ...}` shape. */
function driverPredicate(
  predicate: NonNullable<ComputerUseArgs["expect"]>[number],
): Record<string, unknown> {
  if (predicate.window) return { window: { ...predicate.window } };
  const element = predicate.element ?? {};
  const { role, label_contains: labelContains, ...state } = element;
  return {
    element: {
      selector: {
        ...(role !== undefined ? { role } : {}),
        ...(labelContains !== undefined ? { label_contains: labelContains } : {}),
      },
      exists: true,
      ...state,
    },
  };
}

/** `VerifyStateOutput` (`cua-driver-contract/src/verification.rs`). */
function parseVerification(structured: Record<string, unknown> | null): {
  status: ComputerUseVerifyStatus;
  stable: boolean;
  samples?: number;
  elapsed_ms?: number;
  predicates: Array<{
    index: number;
    status: ComputerUseVerifyStatus;
    unknown_reason?: string;
    observed?: string;
  }>;
} {
  const status = enumString(structured?.status, VERIFY_STATUSES);
  if (!structured || !status || !Array.isArray(structured.predicates)) {
    throw new ComputerUseDriverActionError(
      "Computer Use returned a verification result outside the pinned contract.",
      true,
    );
  }
  return {
    status: status as ComputerUseVerifyStatus,
    stable: structured.stable === true,
    ...(safeInteger(structured.samples, 0) !== undefined
      ? { samples: safeInteger(structured.samples, 0) }
      : {}),
    ...(safeInteger(structured.elapsed_ms, 0) !== undefined
      ? { elapsed_ms: safeInteger(structured.elapsed_ms, 0) }
      : {}),
    predicates: structured.predicates.slice(0, 8).flatMap((value) => {
      const predicate = asRecord(value);
      const index = safeInteger(predicate?.index, 0);
      const predicateStatus = enumString(predicate?.status, VERIFY_STATUSES);
      if (index === undefined || !predicateStatus) return [];
      const reason = enumString(predicate?.unknown_reason, UNKNOWN_REASONS);
      // Matched application state is untrusted content; keep it bounded.
      const observed = safeString(predicate?.observed_json, 1_000);
      return [
        {
          index,
          status: predicateStatus as ComputerUseVerifyStatus,
          ...(reason ? { unknown_reason: reason } : {}),
          ...(observed ? { observed } : {}),
        },
      ];
    }),
  };
}

function schemaAcceptsProperty(tool: CuaDriverToolInfo | undefined, key: string): boolean {
  const properties = asRecord(asRecord(tool?.inputSchema)?.properties);
  return Boolean(properties && Object.prototype.hasOwnProperty.call(properties, key));
}

/**
 * The pinned schemas are closed: the driver refuses any undeclared argument
 * as invalid_arguments. Refuse locally first, before approval or dispatch.
 */
function assertSchemaAccepts(
  tool: CuaDriverToolInfo | undefined,
  name: string,
  args: Record<string, unknown>,
): void {
  const properties = asRecord(asRecord(tool?.inputSchema)?.properties);
  const undeclared = Object.keys(args).find(
    (key) => !properties || !Object.prototype.hasOwnProperty.call(properties, key),
  );
  if (undeclared !== undefined) {
    throw new ComputerUseSafetyError(
      "unsupported_arguments",
      `The pinned cua-driver ${name} schema does not accept ${undeclared}.`,
    );
  }
}

export class ComputerUseController {
  private state: "new" | "starting" | "ready" | "poisoned" | "closed" = "new";
  private host: CuaDriverHostLike | null = null;
  private session: CuaDriverSessionLike | null = null;
  private startup: Promise<CuaDriverSessionLike> | null = null;
  private closePromise: Promise<void> | null = null;
  private closeFailed = false;
  private readonly driverCalls = new Set<Promise<unknown>>();
  private readonly lifecycle = new AbortController();
  private targetState: TargetSnapshotState = INITIAL_TARGET_STATE;
  /**
   * The driver snapshot of this generation's latest tree read: the `since`
   * baseline for a `changes_only` capture of the same window. It outlives
   * element-map invalidation, since actions do not replace driver snapshots.
   */
  private lastTreeSnapshot: { pid: number; windowId: number; snapshotId: string } | null = null;
  private windowFacts: WindowFacts | null = null;
  private revision = 0;
  private readonly grants: ComputerUseGrantLedger;

  constructor(
    readonly generationId: string,
    private readonly supportsImages: boolean,
    private readonly hostFactory: CuaDriverHostFactory,
    private readonly options: { platform?: TargetPlatform } = {},
  ) {
    this.grants = new ComputerUseGrantLedger(generationId, () => this.revision);
  }

  get lifecycleState(): "new" | "starting" | "ready" | "poisoned" | "closed" {
    return this.state;
  }

  get targetRevision(): number {
    return this.revision;
  }

  async approvalFor(
    args: ComputerUseArgs,
    callerSignal?: AbortSignal,
  ): Promise<ComputerUseApprovalDescriptor | null> {
    const normalized = normalizeComputerUseArgs(args);
    if (!computerUseNeedsApproval(normalized)) return null;
    const signal = this.signalFor(callerSignal);
    // focus_app only previews the resolved window. Committing setTarget here
    // would wipe a prior capture when the user denies the prompt.
    if (normalized.action === "focus_app") {
      const preview = await this.resolveTarget({ app: normalized.app }, signal);
      const boundTarget: ComputerUseBoundTarget = {
        pid: preview.pid,
        windowId: preview.windowId,
      };
      return {
        toolName: "computer_use",
        summary: `${summarizeComputerUseApproval(normalized)} — ${this.approvalTargetSummary(preview)}`,
        target: this.targetDetails(preview)!,
        grant: this.grants.prepare(normalized, boundTarget),
      };
    }
    const target = this.requireTarget();
    this.validateApprovalTarget(normalized, target);
    return {
      toolName: "computer_use",
      summary: `${summarizeComputerUseApproval(normalized)} — ${this.approvalTargetSummary(target.window)}`,
      target: this.targetDetails(target.window)!,
      grant: this.grants.prepare(normalized),
      ...this.approvalFacts(normalized, target),
    };
  }

  /** The role and label of what the action touches, for the Bot rules classifier. */
  private approvalFacts(
    args: ComputerUseArgs,
    target: ActiveTargetState,
  ): Pick<
    ComputerUseApprovalDescriptor,
    "element" | "focusedElement" | "secureFieldInCapture" | "menuPath"
  > {
    const facts = this.factsFor(target.window);
    const element = this.actedElement(args, target);
    const typing = args.action === "type" || args.action === "key";
    return {
      ...(element ? { element } : {}),
      ...(typing && facts?.focused ? { focusedElement: { ...facts.focused } } : {}),
      ...(facts?.secureField ? { secureFieldInCapture: true } : {}),
      ...(args.action === "menu" && args.menu_path ? { menuPath: [...args.menu_path] } : {}),
    };
  }

  private factsFor(target: Pick<WindowRecord, "pid" | "windowId">): WindowFacts | undefined {
    const facts = this.windowFacts;
    return facts && facts.pid === target.pid && facts.windowId === target.windowId
      ? facts
      : undefined;
  }

  /** The captured element an action addresses: by number, or the innermost one under its pixel. */
  private actedElement(
    args: ComputerUseArgs,
    target: ActiveTargetState,
  ): ComputerUseApprovalElement | undefined {
    if (target.kind !== "captured") return undefined;
    let record: ElementRecord | undefined;
    if (args.action === "drag") {
      record =
        args.from_element !== undefined
          ? target.elements.get(args.from_element)
          : args.from_coordinate
            ? elementAt(target, args.from_coordinate)
            : undefined;
    } else if (args.element !== undefined) {
      record = target.elements.get(args.element);
    } else if (args.coordinate) {
      record = elementAt(target, args.coordinate);
    }
    if (!record || (record.role === undefined && record.label === undefined)) return undefined;
    return {
      ...(record.role !== undefined ? { role: record.role } : {}),
      ...(record.label !== undefined ? { label: record.label } : {}),
    };
  }

  /** After a successful action: where focus went, as far as Aiden can tell. */
  private recordFocus(
    args: ComputerUseArgs,
    window: WindowRecord,
    acted: ComputerUseApprovalElement | undefined,
  ): void {
    const facts: WindowFacts = this.factsFor(window) ?? {
      pid: window.pid,
      windowId: window.windowId,
      secureField: false,
    };
    switch (args.action) {
      case "click":
      case "double_click":
      case "right_click":
      case "middle_click":
      case "set_value":
        facts.focused = acted;
        break;
      case "key": {
        // Typing a character keeps focus; Tab, Return and shortcuts may move it.
        const typed = [...(args.keys ?? "")].length === 1;
        if (!typed) facts.focused = undefined;
        break;
      }
      case "type":
      case "scroll":
        break;
      default:
        facts.focused = undefined;
    }
    this.windowFacts = facts;
  }

  authorize(
    toolCallId: string,
    args: ComputerUseArgs,
    approval: ComputerUseApprovalDescriptor,
  ): void {
    this.assertUsable();
    this.grants.authorize(toolCallId, args, approval.grant);
  }

  async execute(
    toolCallId: string,
    rawArgs: ComputerUseArgs,
    callerSignal?: AbortSignal,
  ): Promise<AgentToolResult<ComputerUseResultDetails>> {
    this.assertUsable();
    const args = normalizeComputerUseArgs(rawArgs);
    const { boundTarget: focusBinding } = this.grants.consume(toolCallId, args);
    const signal = this.signalFor(callerSignal);
    try {
      switch (args.action) {
        case "capture":
          return await this.capture(args, signal);
        case "wait":
          await waitFor((args.seconds ?? 1) * 1_000, signal);
          return textResult(
            { ok: true, action: "wait", seconds: args.seconds ?? 1 },
            { action: "wait" },
          );
        case "list_apps":
          return await this.listAppsResult(args, signal);
        case "list_windows":
          return await this.listWindowsResult(args, signal);
        case "focus_app":
          return await this.focusApp(args, signal, focusBinding);
        case "verify":
          return await this.verify(args, signal);
        default:
          return await this.mutate(args, signal);
      }
    } catch (error) {
      if (signal.aborted) this.poison();
      throw error;
    }
  }

  close(): Promise<void> {
    this.closePromise ??= this.closeInternal();
    return this.closePromise;
  }

  async closeAndSettle(): Promise<void> {
    await this.close();
    if (this.closeFailed) throw new Error("Computer Use teardown failed.");
  }

  private assertUsable(): void {
    if (this.state === "closed")
      throw new ComputerUseSafetyError("controller_closed", "Computer Use has closed.");
    if (this.state === "poisoned")
      throw new ComputerUseSafetyError(
        "controller_poisoned",
        "Computer Use stopped after an earlier failure and will not restart in this response.",
      );
  }

  private signalFor(caller?: AbortSignal): AbortSignal {
    return caller ? AbortSignal.any([caller, this.lifecycle.signal]) : this.lifecycle.signal;
  }

  private async getSession(signal: AbortSignal): Promise<CuaDriverSessionLike> {
    this.assertUsable();
    if (signal.aborted) throw abortError(signal);
    if (this.session?.ready && this.state === "ready") return this.session;
    if (!this.startup) {
      this.state = "starting";
      this.startup = (async () => {
        const host = await this.hostFactory(signal);
        this.host = host;
        const session = await host.createSession(signal);
        if (this.state === "closed" || signal.aborted) {
          await session.close().catch(() => {});
          throw abortError(signal);
        }
        this.session = session;
        this.state = "ready";
        return session;
      })().catch(async (error: unknown) => {
        if (this.state !== "closed") this.state = "poisoned";
        await this.host?.shutdown().catch(() => {});
        throw error;
      });
    }
    return this.startup;
  }

  private async callDriver(
    name: string,
    args: Record<string, unknown>,
    signal: AbortSignal,
    timeoutMs = ACTION_TIMEOUT_MS,
  ): Promise<ParsedDriverResult> {
    try {
      const session = await this.getSession(signal);
      signal.throwIfAborted();
      const call = session.callTool(name, args, { signal, timeoutMs });
      this.driverCalls.add(call);
      try {
        return parseDriverResult(await call);
      } finally {
        this.driverCalls.delete(call);
      }
    } catch (error) {
      if (error instanceof ComputerUseDriverActionError) {
        if (error.poisonsSession) this.poison();
        throw this.refusalError(error);
      }
      if (error instanceof CuaDriverError && error.code === "request_too_large") throw error;
      this.poison();
      throw error;
    }
  }

  /**
   * Translate the driver's machine-readable refusals into Aiden's recovery
   * instructions, and drop local state the refusal proves stale. The session
   * stays usable. Most refusals deliver nothing; execution_unknown and a
   * background_unavailable whose effect is not `refused` (a drag that started
   * a drag-and-drop session) may already have changed the window, so they
   * invalidate the capture and ask for a fresh look before any retry.
   */
  private refusalError(error: ComputerUseDriverActionError): Error {
    const detail = error.message.slice(0, REFUSAL_DETAIL_MAX_CHARS);
    const { effect, reason } = error.envelope;
    // foreground_partial_unknown / save_indeterminate: the action may already have taken effect.
    if (
      error.executionUnknown ||
      error.code === "foreground_partial_unknown" ||
      error.code === "save_indeterminate"
    ) {
      // The UI may already have changed; nothing captured before can be trusted.
      if (this.targetState.kind !== "none") this.invalidateTargetSnapshot();
      return new ComputerUseSafetyError(
        "execution_unknown",
        `cua-driver could not report whether this action ran${error.code ? ` (${error.code})` : ""}; it may already have taken effect. Capture the window again and check before any retry, and never repeat it blindly. (${detail})`,
      );
    }
    if (error.code === "input_interrupted") {
      // Focus left the target window mid-input; partial input may already have run.
      if (this.targetState.kind !== "none") this.invalidateTargetSnapshot();
      return new ComputerUseSafetyError(
        "input_interrupted",
        `Focus left the target window while input was being delivered, so partial input may already have taken effect. Capture the window again and check before any retry, and never repeat it blindly. (${detail})`,
      );
    }
    if (error.code === "stale_element_token" || error.code === "invalid_element_token") {
      if (this.targetState.kind !== "none") this.invalidateTargetSnapshot();
      return new ComputerUseSafetyError(
        "stale_element",
        `The element token from the latest capture is no longer valid. Capture the window again before acting. (${detail})`,
      );
    }
    if (error.code === "stale_revision") {
      if (this.targetState.kind !== "none") this.invalidateTargetSnapshot();
      return new ComputerUseSafetyError(
        "stale_revision",
        `The window's UI tree changed since the previous capture, so cua-driver sent nothing. Capture the window again before acting. (${detail})`,
      );
    }
    if (error.code === "screenshot_context_missing") {
      if (this.targetState.kind !== "none") this.invalidateTargetSnapshot();
      return new ComputerUseSafetyError(
        "snapshot_required",
        `cua-driver holds no screenshot of this window from this session. Capture it again with a screenshot before using pixel coordinates. (${detail})`,
      );
    }
    if (error.code && WINDOW_TARGET_REFUSALS.has(error.code)) {
      this.clearTarget();
      return new ComputerUseSafetyError(
        "target_unavailable",
        `The captured window no longer resolves to one exact target (${error.code}). Call list_windows, then capture the intended pid and window_id again. (${detail})`,
      );
    }
    if (error.code === "write_not_applied") {
      if (this.targetState.kind !== "none") this.invalidateTargetSnapshot();
      return new ComputerUseSafetyError(
        "write_not_applied",
        `cua-driver read the control back and the value did not change. Capture the window again and choose another route (an element click or the key action) instead of repeating set_value. (${detail})`,
      );
    }
    if (error.code === "screen_locked") {
      // background_input.rs: display sleep, screen saver, or lock hides every
      // app's AX windows and foreground input would reach the lock screen, so
      // never suggest a foreground retry.
      if (this.targetState.kind !== "none") this.invalidateTargetSnapshot();
      return new ComputerUseSafetyError(
        "screen_locked",
        `The screen is locked or showing the screen saver, so cua-driver refused to send input. Wake and unlock the Mac, then capture the window again before acting; do not retry in the foreground while locked. (${detail})`,
      );
    }
    if (error.code === "app_unresponsive") {
      // background_input.rs (0.84.1): the app's main thread did not answer AX
      // in time; nothing was sent, and fronting would not unblock it.
      if (this.targetState.kind !== "none") this.invalidateTargetSnapshot();
      return new ComputerUseSafetyError(
        "app_unresponsive",
        `The target app did not respond in time, so cua-driver sent nothing. Wait briefly until it responds, then capture the window again before retrying. (${detail})`,
      );
    }
    if (error.code === "security_prompt_protected") {
      // security_prompt.rs (0.84.1): system security or consent prompt; the
      // user must answer it directly.
      return new ComputerUseSafetyError(
        "security_prompt_protected",
        `That target is a system security or consent prompt, so cua-driver sent nothing. Do not click, type into, or work around it; tell the user what it asks and wait. (${detail})`,
      );
    }
    if (error.code === "user_busy") {
      // user_activity.rs / menu_raise.rs (0.84.1): the user is actively typing
      // or dragging and the action would briefly raise a window; nothing sent.
      return new ComputerUseSafetyError(
        "user_busy",
        `The user is currently typing or dragging, so cua-driver sent nothing to avoid flashing a window over theirs. Wait a few seconds and retry the same action. (${detail})`,
      );
    }
    if (error.code === "primary_target_busy") {
      return new ComputerUseSafetyError(
        "primary_target_busy",
        `The target is currently busy with another input operation, so cua-driver sent nothing. Wait briefly and retry the action. (${detail})`,
      );
    }
    if (error.code === "element_disabled") {
      // platform-macos/src/tools/mod.rs (0.84.1): control is disabled; nothing sent.
      return new ComputerUseSafetyError(
        "element_disabled",
        `The app currently disables this control, so cua-driver sent nothing. Capture the window again (it may enable after selecting a row or filling a required field), or use a menu item or shortcut instead. (${detail})`,
      );
    }
    if (error.code === "target_occluded") {
      // platform-macos/src/tools/mod.rs (0.84.1): another window or sheet of
      // the same app covers the target point; nothing sent.
      if (this.targetState.kind !== "none") this.invalidateTargetSnapshot();
      return new ComputerUseSafetyError(
        "target_occluded",
        `Another window or sheet of the same app covers that target, so cua-driver sent nothing. Capture the window again and handle the covering dialog or sheet first. (${detail})`,
      );
    }
    if (error.code === "foreground_unavailable") {
      if (this.targetState.kind !== "none") this.invalidateTargetSnapshot();
      return new ComputerUseSafetyError(
        "foreground_unavailable",
        `cua-driver could not confirm foreground delivery for this window, so nothing was sent. Capture the window again (or call list_windows) and check its state before retrying. (${detail})`,
      );
    }
    if (error.code === "client_not_bound") {
      return new ComputerUseSafetyError(
        "client_not_bound",
        `The target window's client is not bound for input by cua-driver, so nothing was sent. Capture a different window or choose another route. (${detail})`,
      );
    }
    if (error.code === "select_menu_would_raise_window") {
      // click.rs / set_value.rs: clicking a background web <select> would raise
      // the browser window; nothing was sent, and set_value chooses an option
      // in the background.
      return new ComputerUseSafetyError(
        "select_menu_would_raise_window",
        `Opening a web <select> menu in the background would raise the window, so nothing was sent. Choose the option with action "set_value" on that element instead, or retry with delivery_mode "foreground" if you need to open the menu visibly. (${detail})`,
      );
    }
    if (error.code && FOCUS_REFUSALS.has(error.code)) {
      return new ComputerUseSafetyError(
        "focus_unconfirmed",
        `The target did not have keyboard focus, so nothing was sent. Click the element first or capture again. (${detail})`,
      );
    }
    // tools/mod.rs: the 0.84.1 driver reports an invalid WindowServer
    // connection as a reason under background_unavailable. Foreground input
    // would not fix the daemon, so it is setup, not a foreground retry.
    const readiness =
      error.code && READINESS_REFUSALS.has(error.code)
        ? error.code
        : error.code === "background_unavailable" && reason === "windowserver_connection_invalid"
          ? reason
          : undefined;
    if (readiness) {
      return new ComputerUseSafetyError(
        "permission_required",
        `macOS has not granted Aiden Computer Use what this action needs (${readiness}). ${COMPUTER_USE_SETUP_REASON} (${detail})`,
      );
    }
    if (
      error.code === "background_unavailable" &&
      (reason === "drag_and_drop_session" || (effect !== undefined && effect !== "refused"))
    ) {
      // drag.rs: the press and moves were posted before macOS started a
      // drag-and-drop session; the driver released at once (effect no_drop).
      // The window may have changed, so the old capture cannot be trusted.
      if (this.targetState.kind !== "none") this.invalidateTargetSnapshot();
      const dragAndDrop = reason === "drag_and_drop_session";
      return new ComputerUseSafetyError(
        dragAndDrop ? "drag_released" : "execution_unknown",
        dragAndDrop
          ? `The background drag started a macOS drag-and-drop session and was released at once, so the drop did not land at the requested point but the window may have changed. Capture the window again and check what changed. Prefer a route that is not a drag (a button, menu, or key action); only if nothing changed and the drag is the only route, retry it with delivery_mode "foreground", which visibly fronts the window and needs its own approval. (${detail})`
          : `cua-driver stopped this background action after some input was already sent${effect ? ` (effect ${effect})` : ""}, so it may already have taken effect. Capture the window again and check before any retry, and never repeat it blindly. (${detail})`,
      );
    }
    if (error.code && FOREGROUND_REFUSALS.has(error.code)) {
      return new ComputerUseSafetyError(
        "foreground_required",
        `cua-driver cannot deliver this action in the background. Retry it with delivery_mode "foreground", which visibly fronts the window and needs its own approval. (${detail})`,
      );
    }
    return error;
  }

  private driverPlatform(session?: CuaDriverSessionLike): TargetPlatform {
    if (this.options.platform) return this.options.platform;
    if (session?.platform) return session.platform;
    const captureTool = session?.toolCatalog.get("get_window_state");
    if (captureTool && !schemaAcceptsProperty(captureTool, "screenshot_format")) {
      return "linux";
    }
    return process.platform === "darwin" ? "darwin" : "linux";
  }

  private poison(): void {
    if (this.state === "closed" || this.state === "poisoned") return;
    this.state = "poisoned";
    this.grants.clear();
    this.clearTarget();
    this.lastTreeSnapshot = null;
    this.windowFacts = null;
    void this.session?.close().catch(() => {});
  }

  private clearTarget(): void {
    this.targetState = clearTarget();
    this.revision += 1;
  }

  private transitionTarget(next: TargetSnapshotState): void {
    this.revision += 1;
    const nextWindow = targetWindow(next);
    if (!nextWindow || !this.factsFor(nextWindow)) this.windowFacts = null;
    this.targetState = next;
  }

  private targetDetails(
    target: Pick<WindowRecord, "pid" | "windowId" | "appName" | "title"> | null = targetWindow(
      this.targetState,
    ),
  ): ComputerUseTargetDetails | undefined {
    return target
      ? {
          pid: target.pid,
          windowId: target.windowId,
          ...(target.appName ? { app: target.appName } : {}),
          ...(target.title ? { title: target.title } : {}),
        }
      : undefined;
  }

  private approvalTargetSummary(
    target: Pick<WindowRecord, "appName" | "title" | "pid" | "windowId">,
  ): string {
    const app = target.appName || "Unknown app";
    const title = target.title ? `, title ${JSON.stringify(target.title)}` : "";
    return `${JSON.stringify(app)}${title}, pid ${target.pid}, window ${target.windowId}`;
  }

  private invalidateTargetSnapshot(): void {
    this.targetState = invalidateSnapshot(this.targetState);
    this.revision += 1;
  }

  /** `app`, `pid`, and `on_screen_only` filter host-side (0.36+/0.84.1). */
  private async loadWindows(
    signal: AbortSignal,
    filter?: { app?: string; pid?: number; onScreenOnly?: boolean },
  ): Promise<WindowRecord[]> {
    const driverArgs: Record<string, unknown> = {};
    if (filter?.app !== undefined) driverArgs.app = filter.app;
    if (filter?.pid !== undefined) driverArgs.pid = filter.pid;
    if (filter?.onScreenOnly === true) driverArgs.on_screen_only = true;
    return normalizeWindows(
      await this.callDriver("list_windows", driverArgs, signal, COMPUTER_USE_DISCOVERY_TIMEOUT_MS),
    );
  }

  private async loadApps(signal: AbortSignal): Promise<AppRecord[]> {
    return normalizeApps(
      await this.callDriver("list_apps", {}, signal, COMPUTER_USE_DISCOVERY_TIMEOUT_MS),
    );
  }

  private async resolveTarget(
    input: { app?: string; pid?: number; window_id?: number },
    signal: AbortSignal,
  ): Promise<WindowRecord> {
    const exactWindow = input.pid !== undefined && input.window_id !== undefined;
    if (!exactWindow && !input.app) {
      throw new ComputerUseDriverActionError(
        "Capture requires app or exact pid and window_id. Call list_windows, then capture the intended target.",
      );
    }
    const windows = await this.loadWindows(
      signal,
      exactWindow ? undefined : { app: input.app?.trim() },
    );
    if (exactWindow) {
      const exact = windows.find(
        (window) => window.pid === input.pid && window.windowId === input.window_id,
      );
      if (!exact)
        throw new ComputerUseDriverActionError("The requested window is no longer available.");
      return exact;
    }
    const query = (input.app ?? "").trim().toLowerCase();
    const directExact = windows.filter((window) => window.appName.trim().toLowerCase() === query);
    if (directExact.length) return directExact[0];

    const apps = await this.loadApps(signal);
    const exactPids = new Set(
      apps
        .filter(
          (app) =>
            app.running !== false &&
            [app.name, app.bundleId].some((value) => value?.trim().toLowerCase() === query),
        )
        .map((app) => app.pid)
        .filter((pid): pid is number => pid !== undefined),
    );
    const metadataExact = windows.find((window) => exactPids.has(window.pid));
    if (metadataExact) return metadataExact;

    const directPartial = windows.filter((window) => window.appName.toLowerCase().includes(query));
    const partialPids = new Set(
      apps
        .filter(
          (app) =>
            app.running !== false &&
            [app.name, app.bundleId].some((value) => value?.toLowerCase().includes(query)),
        )
        .map((app) => app.pid)
        .filter((pid): pid is number => pid !== undefined),
    );
    const metadataPartial = windows.filter((window) => partialPids.has(window.pid));
    const partialMatches = new Map<string, WindowRecord>();
    for (const window of [...directPartial, ...metadataPartial]) {
      partialMatches.set(`${window.pid}:${window.windowId}`, window);
    }
    if (partialMatches.size === 1) return partialMatches.values().next().value as WindowRecord;
    if (partialMatches.size > 1) {
      throw new ComputerUseDriverActionError(
        `${JSON.stringify(input.app)} matched multiple windows. Call list_windows, then capture the intended pid and window_id exactly.`,
      );
    }
    throw new ComputerUseDriverActionError(`No window matched app ${JSON.stringify(input.app)}.`);
  }

  private async resolveDesktopWindow(signal: AbortSignal): Promise<WindowRecord> {
    const windows = await this.loadWindows(signal);
    const matches = windows
      .map((window) => ({ window, priority: desktopShellPriority(window) }))
      .filter(
        (candidate): candidate is { window: WindowRecord; priority: number } =>
          candidate.priority !== null && candidate.window.isOnScreen,
      );
    if (!matches.length) {
      throw new ComputerUseDriverActionError(
        "No exact desktop or OS shell window is available. Capture a specific app window instead.",
      );
    }
    matches.sort((left, right) => left.priority - right.priority);
    return matches[0].window;
  }

  private async capture(
    args: Extract<ComputerUseArgs, { action: "capture" }> | ComputerUseArgs,
    signal: AbortSignal,
  ): Promise<AgentToolResult<ComputerUseResultDetails>> {
    const requestedMode = args.mode ?? "som";
    const previousState = this.targetState;
    this.clearTarget();
    try {
      const target =
        args.app && DESKTOP_NAMES.has(args.app.trim().toLowerCase())
          ? await this.resolveDesktopWindow(signal)
          : await this.resolveTarget(args, signal);
      const baseline = this.lastTreeSnapshot;
      const changes =
        args.changes_only === true &&
        baseline?.pid === target.pid &&
        baseline.windowId === target.windowId
          ? { since: baseline.snapshotId }
          : undefined;
      const result = await this.captureWindow(
        target,
        requestedMode,
        args.max_elements ?? 100,
        signal,
        {
          maxImageDimension: args.max_image_dimension,
          query: args.query,
          maxDepth: args.max_depth,
          changes,
          previousState,
        },
      );
      if (args.changes_only === true && !changes) {
        return withCaptureNote(
          result,
          "changes_only: no previous capture of this window in this session to compare against, so this is a full capture.",
        );
      }
      return result;
    } catch (error) {
      this.clearTarget();
      throw error;
    }
  }

  private async captureWindow(
    window: WindowRecord,
    requestedMode: ComputerUseMode,
    maximumElements: number,
    signal: AbortSignal,
    options: {
      maxImageDimension?: number;
      query?: string;
      maxDepth?: number;
      changes?: { since: string };
      previousState?: TargetSnapshotState;
    } = {},
  ): Promise<AgentToolResult<ComputerUseResultDetails>> {
    const previousState = options.previousState ?? this.targetState;
    // A new snapshot invalidates every prior index/token even if the driver
    // subsequently reports an error, while keeping the window bound for capture_after.
    this.transitionTarget(bindWindow(previousState, window));
    const session = await this.getSession(signal);
    const captureTool = session.toolCatalog.get("get_window_state");
    const degraded = requestedMode === "vision" && !this.supportsImages;
    // A changes_only read is a tree diff: no screenshot, so an ax read.
    const effectiveMode: ComputerUseMode = degraded || options.changes ? "ax" : requestedMode;
    const includeScreenshot = this.supportsImages && effectiveMode !== "ax";
    // 0.34 ignores the deprecated capture_mode; the two include_* switches
    // select the work. Vision skips the AX walk entirely (its snapshot still
    // anchors pixel actions); ax and text-only models skip the screenshot.
    // Since 0.35 the read is lean: the structured `elements` rows Aiden numbers
    // arrive only with tree_format "elements", so som/ax ask for exactly that.
    const driverArgs: Record<string, unknown> =
      effectiveMode === "vision"
        ? {
            pid: window.pid,
            window_id: window.windowId,
            include_accessibility_tree: false,
            include_screenshot: true,
            tree_format: "markdown",
          }
        : {
            pid: window.pid,
            window_id: window.windowId,
            include_screenshot: includeScreenshot,
            max_elements: axWalkBudget(maximumElements),
            tree_format: "elements",
            ...(options.query !== undefined ? { query: options.query } : {}),
            ...(options.maxDepth !== undefined ? { max_depth: options.maxDepth } : {}),
            // 0.36 window_state_view.rs: rows changed since that snapshot, or
            // "no change"; a full read (since_status = reason) when it cannot diff.
            ...(options.changes ? { since: options.changes.since } : {}),
          };
    if (includeScreenshot) {
      if (schemaAcceptsProperty(captureTool, "screenshot_format")) {
        driverArgs.screenshot_format = "jpeg";
        if (schemaAcceptsProperty(captureTool, "screenshot_quality")) {
          driverArgs.screenshot_quality = JPEG_DEFAULT_QUALITY;
        }
      }
      if (options.maxImageDimension !== undefined) {
        driverArgs.max_image_dimension = options.maxImageDimension;
      }
    }
    assertSchemaAccepts(captureTool, "get_window_state", driverArgs);
    const result = await this.callDriver(
      "get_window_state",
      driverArgs,
      signal,
      CAPTURE_TIMEOUT_MS,
    );
    if (includeScreenshot && !result.image) {
      throw new ComputerUseDriverActionError("Window capture returned no screenshot.");
    }
    // Every get_window_state publishes a new driver snapshot (staling the
    // previous one's tokens); tree reads become the next `since` baseline.
    // A tree read without a snapshot_id leaves no baseline: the previous one
    // is already stale, so the next changes_only read takes a full capture.
    const snapshotId = safeString(result.structured?.snapshot_id, 128);
    if (effectiveMode !== "vision") {
      this.lastTreeSnapshot = snapshotId
        ? { pid: window.pid, windowId: window.windowId, snapshotId }
        : null;
    }
    const sinceStatus = options.changes
      ? safeString(result.structured?.since_status, 64)
      : undefined;
    if (options.changes && (sinceStatus === "no_change" || sinceStatus === "diff")) {
      return this.captureChangesResult(
        window,
        requestedMode,
        result,
        sinceStatus === "no_change",
        previousState,
      );
    }
    const elements = effectiveMode === "vision" ? [] : normalizeElements(result, maximumElements);
    const captured = applyCapture(previousState, {
      window,
      effectiveMode,
      elements,
      ...(result.image
        ? { screenshot: { width: result.image.width, height: result.image.height } }
        : {}),
      ...(options.maxImageDimension !== undefined
        ? { maxImageDimension: options.maxImageDimension }
        : {}),
      platform: this.driverPlatform(session),
    });
    this.transitionTarget(captured);
    // A vision capture reads no elements, so it can't rule a secure field out.
    if (effectiveMode !== "vision") {
      const facts = this.factsFor(window);
      this.windowFacts = {
        pid: window.pid,
        windowId: window.windowId,
        ...(facts?.focused ? { focused: facts.focused } : {}),
        secureField: elements.some((element) => isSecureTextRole(element.role)),
      };
    }
    const width = result.image?.width ?? safeInteger(result.structured?.screenshot_width, 1);
    const height = result.image?.height ?? safeInteger(result.structured?.screenshot_height, 1);
    const { observations, truncated: observationsTruncated } = normalizeObservations(result);
    const payload = {
      ok: true,
      action: "capture",
      mode: effectiveMode,
      requested_mode: requestedMode,
      target: this.targetDetails(window),
      ...(width !== undefined ? { width } : {}),
      ...(height !== undefined ? { height } : {}),
      elements: elements.map(publicElement),
      total_elements:
        safeInteger(result.structured?.total_element_count, 0) ??
        safeInteger(result.structured?.element_count, 0) ??
        elements.length,
      ...(observations ? { observations } : {}),
      ...(observationsTruncated ? { observations_truncated: true } : {}),
      ...(degraded
        ? { note: "Vision capture degraded to accessibility text for this model." }
        : {}),
      // e.g. ax_tree_empty: a non-AX surface the model should act on by pixels.
      ...(result.structured?.degraded === true && safeString(result.structured.degraded_reason)
        ? { capture_note: safeString(result.structured.degraded_reason, 1_000) }
        : {}),
      ...(options.changes
        ? {
            note: `changes_only: cua-driver could not diff against the previous capture (${sinceStatus ?? "no since_status"}), so this is a full accessibility capture without a screenshot.`,
          }
        : {}),
    };
    return textResult(
      payload,
      {
        action: "capture",
        mode: effectiveMode,
        requestedMode,
        target: this.targetDetails(window),
        width,
        height,
        elementCount: elements.length,
        degradedToAccessibility: degraded,
      },
      includeScreenshot ? result.image : undefined,
    );
  }

  /**
   * A `since` read the driver answered with a diff or "no change". It never
   * mints or keeps element numbers, so the element map stays empty until a
   * full capture. Even "no change" cannot vouch for indices: 0.36 diffs only
   * rendered rows keyed without their index (`window_state_view.rs`
   * `identity_of`), `DiffReport::is_empty` ignores reindexed rows, and
   * `tree.rs::prune_echo_text_rows` keeps indices for rows it never renders,
   * so an unrendered row vanishing shifts later indices under "no change".
   */
  private captureChangesResult(
    window: WindowRecord,
    requestedMode: ComputerUseMode,
    result: ParsedDriverResult,
    noChange: boolean,
    previousState: TargetSnapshotState,
  ): AgentToolResult<ComputerUseResultDetails> {
    this.transitionTarget(applyChangesOnly(previousState, window));
    const counts = asRecord(result.structured?.diff_counts);
    // window_state_view.rs: an unchanged read names the focused row, if any
    // (untrusted application text, like every row label).
    const focused = noChange ? safeString(result.structured?.focused_element, 500) : undefined;
    const payload: Record<string, unknown> = {
      ok: true,
      action: "capture",
      mode: "ax",
      requested_mode: requestedMode,
      changes_only: true,
      target: this.targetDetails(window),
      ...(noChange
        ? { no_change: true, ...(focused ? { focused_element: focused } : {}) }
        : {
            changes: safeString(result.structured?.tree_diff, 20_000) ?? "",
            diff_counts: {
              added: safeInteger(counts?.added, 0) ?? 0,
              changed: safeInteger(counts?.changed, 0) ?? 0,
              removed: safeInteger(counts?.removed, 0) ?? 0,
            },
          }),
      note: noChange
        ? "No visible rows changed since the previous capture, but element numbers may have shifted, so none are current. A changes_only read carries no element numbers; take a full capture before acting by element number or pixel."
        : "A changes_only read carries no element numbers; earlier element numbers are no longer valid. Take a full capture before acting by element number or pixel.",
    };
    return textResult(payload, {
      action: "capture",
      mode: "ax",
      requestedMode,
      target: this.targetDetails(window),
      elementCount: 0,
      changesOnly: true,
    });
  }

  private async listAppsResult(
    args: ComputerUseArgs,
    signal: AbortSignal,
  ): Promise<AgentToolResult<ComputerUseResultDetails>> {
    const allApps = await this.loadApps(signal);
    const apps =
      args.running_only === true ? allApps.filter((app) => app.running !== false) : allApps;
    return textResult(
      {
        ok: true,
        action: "list_apps",
        ...(args.running_only === true ? { running_only: true } : {}),
        count: apps.length,
        apps: apps.map(publicApp),
      },
      { action: "list_apps" },
    );
  }

  private async listWindowsResult(
    args: ComputerUseArgs,
    signal: AbortSignal,
  ): Promise<AgentToolResult<ComputerUseResultDetails>> {
    const filter =
      args.app !== undefined || args.pid !== undefined || args.on_screen_only === true
        ? {
            ...(args.app !== undefined ? { app: args.app } : {}),
            ...(args.pid !== undefined ? { pid: args.pid } : {}),
            ...(args.on_screen_only === true ? { onScreenOnly: true } : {}),
          }
        : undefined;
    const windows = await this.loadWindows(signal, filter);
    return textResult(
      {
        ok: true,
        action: "list_windows",
        ...(args.on_screen_only === true ? { on_screen_only: true } : {}),
        count: windows.length,
        windows: windows.map(publicWindow),
      },
      { action: "list_windows" },
    );
  }

  private async focusApp(
    args: ComputerUseArgs,
    signal: AbortSignal,
    approvedTarget?: { pid: number; windowId: number },
  ): Promise<AgentToolResult<ComputerUseResultDetails>> {
    // Bind the active target only after Allow-once consumed the grant.
    const resolved = await this.resolveTarget({ app: args.app }, signal);
    if (
      !approvedTarget ||
      resolved.pid !== approvedTarget.pid ||
      resolved.windowId !== approvedTarget.windowId
    ) {
      throw new ComputerUseSafetyError(
        "approval_expired",
        "The focus target changed after the approval prompt. Approve the exact window again.",
      );
    }
    this.transitionTarget(bindWindow(this.targetState, resolved));
    let effect = "targeted_background_window";
    // bring_to_front keeps its own typed result (not an ActionResult): its
    // success already means the exact window was verified frontmost.
    let activated: boolean | undefined;
    try {
      if (args.raise_window === true) {
        const result = await this.callDriver(
          "bring_to_front",
          { pid: resolved.pid, window_id: resolved.windowId },
          signal,
        );
        if (typeof result.structured?.activated === "boolean") {
          activated = result.structured.activated;
        }
        effect = "brought_to_front";
      }
    } catch (error) {
      this.clearTarget();
      throw error;
    }
    this.invalidateTargetSnapshot();
    const actionPayload: Record<string, unknown> = {
      ok: true,
      action: "focus_app",
      effect,
      target: this.targetDetails(resolved),
      ...(activated !== undefined ? { activated } : {}),
    };
    if (args.capture_after === true) {
      try {
        const prefs = targetPreferences(this.targetState);
        const capture = await this.captureWindow(resolved, prefs.preferredAfterMode, 100, signal, {
          maxImageDimension: prefs.maxImageDimension,
          previousState: this.targetState,
        });
        capture.details.action = "focus_app";
        capture.details.capturedAfter = true;
        capture.content[0] = {
          type: "text",
          text: JSON.stringify({
            ...actionPayload,
            capture: JSON.parse((capture.content[0] as TextContent).text),
          }),
        };
        return capture;
      } catch (error) {
        if (signal.aborted) throw error;
        return textResult(
          {
            ...actionPayload,
            capture_warning:
              "The focus action completed, but the follow-up capture failed. Do not repeat the action blindly.",
          },
          { action: "focus_app", target: this.targetDetails(resolved) },
        );
      }
    }
    return textResult(actionPayload, { action: "focus_app", target: this.targetDetails(resolved) });
  }

  /** Read-only verify_state on the active exact window; it never replaces the capture. */
  private async verify(
    args: ComputerUseArgs,
    signal: AbortSignal,
  ): Promise<AgentToolResult<ComputerUseResultDetails>> {
    const target = this.requireTarget();
    const session = await this.getSession(signal);
    const includeScreenshot = args.include_screenshot === true && this.supportsImages;
    const driverArgs: Record<string, unknown> = {
      pid: target.window.pid,
      window_id: target.window.windowId,
      expect: (args.expect ?? []).map(driverPredicate),
      ...(args.stable_samples !== undefined ? { stable_samples: args.stable_samples } : {}),
      ...(args.timeout_ms !== undefined ? { timeout_ms: args.timeout_ms } : {}),
      ...(includeScreenshot ? { include_screenshot: true } : {}),
    };
    assertSchemaAccepts(session.toolCatalog.get("verify_state"), "verify_state", driverArgs);
    const result = await this.callDriver("verify_state", driverArgs, signal);
    let verification: ReturnType<typeof parseVerification>;
    try {
      verification = parseVerification(result.structured);
    } catch (error) {
      if (error instanceof ComputerUseDriverActionError && error.poisonsSession) this.poison();
      throw error;
    }
    return textResult(
      {
        ok: true,
        action: "verify",
        target: this.targetDetails(target.window),
        ...verification,
        ...(args.include_screenshot === true && !this.supportsImages
          ? { note: "This model cannot read images, so no screenshot was requested." }
          : {}),
      },
      {
        action: "verify",
        target: this.targetDetails(target.window),
        verifyStatus: verification.status,
      },
      includeScreenshot ? result.image : undefined,
    );
  }

  private requireTarget(): ActiveTargetState {
    if (this.targetState.kind === "none") {
      throw new ComputerUseSafetyError(
        "target_required",
        "No active window. Capture or focus an app before this action.",
      );
    }
    return this.targetState;
  }

  private requireCapturedElement(target: ActiveTargetState, index: number): ElementRecord {
    const element = target.kind === "captured" ? target.elements.get(index) : undefined;
    if (!element) {
      throw new ComputerUseSafetyError(
        "stale_element",
        `Element ${index} is not present in the latest capture. Capture again before acting.`,
      );
    }
    return element;
  }

  /** Approval rehearses the exact driver call so a doomed action is never prompted. */
  private validateApprovalTarget(args: ComputerUseArgs, target: ActiveTargetState): void {
    this.buildDriverCall(args, target, this.session?.toolCatalog);
  }

  /**
   * Resolve one approved action into the single 0.84.1 driver call it makes.
   * Pure apart from validation: element indices resolve to the latest
   * capture's tokens, pixels are checked against its screenshot, and every
   * argument must be one the pinned closed schema declares.
   */
  private buildDriverCall(
    args: ComputerUseArgs,
    target: ActiveTargetState,
    catalog: ReadonlyMap<string, CuaDriverToolInfo> | undefined,
  ): DriverCall {
    let tool: string;
    let driverArgs: Record<string, unknown>;
    const windowArgs = (name: string): Record<string, unknown> =>
      CUA_DRIVER_TYPED_TARGET_TOOLS.has(name)
        ? { target: { kind: "window", pid: target.window.pid, window_id: target.window.windowId } }
        : { pid: target.window.pid, window_id: target.window.windowId };

    switch (args.action) {
      case "click":
      case "double_click":
      case "right_click":
      case "middle_click": {
        tool =
          args.action === "double_click"
            ? "double_click"
            : args.action === "right_click"
              ? "right_click"
              : "click";
        driverArgs = windowArgs(tool);
        if (args.element !== undefined) {
          Object.assign(driverArgs, this.elementArgs(catalog, tool, target, args.element));
        } else if (args.coordinate) {
          Object.assign(driverArgs, this.pointArgs(target, args.coordinate));
        }
        if (tool === "click") driverArgs.button = args.button ?? "left";
        if (args.modifiers?.length) driverArgs.modifier = args.modifiers;
        break;
      }
      case "drag": {
        // cua-driver drag has no element endpoints, so elements resolve to
        // screenshot-frame centres. It defaults to background delivery.
        tool = "drag";
        const from =
          args.from_element !== undefined
            ? this.elementScreenshotCenter(target, args.from_element)
            : args.from_coordinate;
        const to =
          args.to_element !== undefined
            ? this.elementScreenshotCenter(target, args.to_element)
            : args.to_coordinate;
        if (!from || !to) {
          throw new ComputerUseSafetyError("invalid_drag", "drag requires a source and a target.");
        }
        const start = this.pointArgs(target, from);
        const end = this.pointArgs(target, to);
        driverArgs = {
          ...windowArgs(tool),
          from_x: start.x,
          from_y: start.y,
          to_x: end.x,
          to_y: end.y,
          button: args.button ?? "left",
          ...(args.modifiers?.length ? { modifier: args.modifiers } : {}),
        };
        break;
      }
      case "scroll":
        tool = "scroll";
        driverArgs = { ...windowArgs(tool), direction: args.direction, amount: args.amount ?? 3 };
        if (args.element !== undefined) {
          Object.assign(driverArgs, this.elementArgs(catalog, tool, target, args.element));
        } else if (args.coordinate) {
          Object.assign(driverArgs, this.pointArgs(target, args.coordinate));
        }
        break;
      case "type":
        tool = "type_text";
        driverArgs = {
          ...windowArgs(tool),
          text: args.text,
          ...(schemaAcceptsProperty(catalog?.get(tool), "literal") ? { literal: true } : {}),
        };
        break;
      case "key": {
        const chord = parseComputerUseKeyChord(args.keys);
        tool = chord.modifiers.length ? "hotkey" : "press_key";
        driverArgs = windowArgs(tool);
        if (tool === "hotkey") driverArgs.keys = [...chord.modifiers, chord.key];
        else driverArgs.key = chord.key;
        break;
      }
      case "set_value":
        tool = "set_value";
        driverArgs = {
          ...windowArgs(tool),
          ...this.elementArgs(catalog, tool, target, args.element!),
          value: args.value,
        };
        break;
      case "menu":
        // In cua-driver 0.84.1 invoke_menu declares delivery_mode and avoids
        // activating a background app by default; Aiden keeps menu foreground-
        // approved and omits delivery_mode on the wire to use the driver's default.
        tool = "invoke_menu";
        driverArgs = { ...windowArgs(tool), path: [...(args.menu_path ?? [])] };
        break;
      case "set_window_frame":
        tool = "set_window_frame";
        driverArgs = {
          ...windowArgs(tool),
          x: args.x,
          y: args.y,
          width: args.width,
          height: args.height,
        };
        break;
      default:
        throw new ComputerUseSafetyError("invalid_action", `Unsupported mutation ${args.action}.`);
    }
    if (args.delivery_mode === "foreground" && tool !== "invoke_menu") {
      driverArgs.delivery_mode = "foreground";
    }
    if (catalog) assertSchemaAccepts(catalog.get(tool), tool, driverArgs);
    return { tool, args: driverArgs };
  }

  private elementArgs(
    catalog: ReadonlyMap<string, CuaDriverToolInfo> | undefined,
    tool: string,
    target: ActiveTargetState,
    index: number,
  ): Record<string, unknown> {
    const element = this.requireCapturedElement(target, index);
    if (catalog && !catalog.get(tool)?.capabilities.has("accessibility.element_tokens")) {
      throw new ComputerUseSafetyError(
        "element_unsupported",
        `The pinned cua-driver ${tool} tool does not accept element tokens. Use pixel coordinates instead.`,
      );
    }
    // 0.34 addresses elements only by the snapshot-bound token; Aiden's index
    // is a local handle into the latest capture.
    if (!element.token) {
      throw new ComputerUseSafetyError(
        "stale_element",
        `Element ${index} has no element token in the latest capture. Capture the window again before acting on it.`,
      );
    }
    return { element_token: element.token };
  }

  private pointArgs(
    target: ActiveTargetState,
    coordinate: readonly number[],
  ): { x: number; y: number } {
    const [x, y] = coordinate;
    const screenshot = target.kind === "captured" ? target.screenshot : undefined;
    if (!screenshot) {
      throw new ComputerUseSafetyError(
        "snapshot_required",
        "Pixel coordinates require a fresh screenshot of this exact window.",
      );
    }
    if (x >= screenshot.width || y >= screenshot.height) {
      throw new ComputerUseSafetyError(
        "coordinate_out_of_bounds",
        "The coordinate falls outside the latest captured window.",
      );
    }
    return { x, y };
  }

  /** Centre of an element in the latest capture's screenshot pixels. */
  private elementScreenshotCenter(target: ActiveTargetState, index: number): [number, number] {
    const element = this.requireCapturedElement(target, index);
    const frame = element.screenshotFrame;
    const screenshot = target.kind === "captured" ? target.screenshot : undefined;
    if (!frame || !screenshot) {
      throw new ComputerUseSafetyError(
        "drag_frame_unavailable",
        `Element ${index} has no screenshot frame in the latest capture. Capture with a screenshot, or drag by pixel coordinates.`,
      );
    }
    // screenshot_frame is unclipped (element_frame.rs): an element scrolled
    // out of view or overflowing the window has no pixel in this screenshot,
    // and pinning it to an edge would drag something unrelated.
    const center: [number, number] = [frame.x + frame.width / 2, frame.y + frame.height / 2];
    if (
      center[0] < 0 ||
      center[1] < 0 ||
      center[0] >= screenshot.width ||
      center[1] >= screenshot.height
    ) {
      throw new ComputerUseSafetyError(
        "drag_frame_unavailable",
        `Element ${index} lies outside the captured window. Scroll it into view and capture again, or drag by pixel coordinates.`,
      );
    }
    return center;
  }

  private async mutate(
    args: ComputerUseArgs,
    signal: AbortSignal,
  ): Promise<AgentToolResult<ComputerUseResultDetails>> {
    const target = this.requireTarget();
    const session = await this.getSession(signal);
    const call = this.buildDriverCall(args, target, session.toolCatalog);
    const acted = this.actedElement(args, target);
    if (args.delivery_mode === "foreground" && args.bring_to_front === true) {
      await this.callDriver(
        "bring_to_front",
        { pid: target.window.pid, window_id: target.window.windowId },
        signal,
      );
    }
    // invoke_menu presses earlier segments before it can refuse a later one,
    // and may leave a menu open, so a menu failure still changes the UI the
    // current snapshot describes.
    const invalidateAfterMenuFailure = () => {
      if (call.tool === "invoke_menu" && this.targetState.kind !== "none") {
        this.invalidateTargetSnapshot();
      }
    };
    const repeat = args.action === "key" ? (args.repeat ?? 1) : 1;
    const canSkipPostActionWait = schemaAcceptsProperty(
      session.toolCatalog.get(call.tool),
      "post_action_wait",
    );
    let repeatState: KeyRepeatState = startKeyRepeat(readyKeyRepeat(repeat));
    while (repeatState.kind === "running") {
      const running = repeatState;
      const step = running.completed;
      const stepArgs =
        canSkipPostActionWait &&
        shouldSkipPostActionWait({
          step,
          total: repeat,
          captureAfter: args.capture_after === true,
        })
          ? { ...call.args, post_action_wait: "none" }
          : call.args;
      let stepResult: ParsedDriverResult;
      try {
        stepResult = await this.callDriver(call.tool, stepArgs, signal);
      } catch (error) {
        repeatState = recordKeyPressFailure(running, error);
        break;
      }
      try {
        const stepOutcome = parseActionResult(stepResult.structured);
        repeatState = recordKeyPressSuccess(running, stepOutcome, stepResult.text);
      } catch (error) {
        let translated: unknown = error;
        if (error instanceof ComputerUseDriverActionError) {
          if (error.poisonsSession) this.poison();
          translated = this.refusalError(error);
        }
        repeatState = recordKeyPressFailure(running, translated);
        break;
      }
    }
    if (repeatState.kind === "failed_before_input") {
      invalidateAfterMenuFailure();
      throw repeatState.error;
    }
    if (repeatState.kind === "partial_failure") {
      if (this.targetState.kind !== "none") this.invalidateTargetSnapshot();
      if (this.state === "ready") this.recordFocus(args, target.window, acted);
      if (signal.aborted) throw repeatState.cause;
      const causeDetail =
        repeatState.cause instanceof Error
          ? repeatState.cause.message.slice(0, REFUSAL_DETAIL_MAX_CHARS)
          : String(repeatState.cause).slice(0, REFUSAL_DETAIL_MAX_CHARS);
      throw new ComputerUseSafetyError(
        "execution_unknown",
        `${repeatState.completed} of ${repeatState.total} key presses already ran before cua-driver stopped, so the window may already have changed. Capture the window again and check before retrying, and never repeat blindly. (${causeDetail})`,
      );
    }

    const { outcome, lastText, completed, stoppedEarly } = repeatState;
    // Driver tokens and screenshot coordinates describe the UI before this
    // mutation. Keep the immutable window identity, but make every later
    // element/pixel action acquire a fresh snapshot and a fresh approval.
    this.invalidateTargetSnapshot();
    this.recordFocus(args, target.window, acted);
    const details = outcomeDetails(outcome);
    const actionPayload: Record<string, unknown> = {
      ok: true,
      action: args.action,
      target: this.targetDetails(target.window),
      ...(lastText ? { message: lastText.slice(0, 8_000) } : {}),
      ...outcome,
      ...(repeat > 1
        ? {
            repeat,
            completed,
            ...(stoppedEarly
              ? {
                  stopped_early: {
                    reason: stoppedEarly.reason,
                    after_step: stoppedEarly.afterStep,
                  },
                }
              : {}),
          }
        : {}),
      ...(args.delivery_mode ? { delivery_mode: args.delivery_mode } : {}),
    };

    if (args.capture_after === true) {
      try {
        const prefs = targetPreferences(this.targetState);
        const capture = await this.captureWindow(
          target.window,
          prefs.preferredAfterMode,
          100,
          signal,
          {
            maxImageDimension: prefs.maxImageDimension,
            previousState: this.targetState,
          },
        );
        const captureText = capture.content[0] as TextContent;
        return {
          content: [
            {
              type: "text",
              text: JSON.stringify({ ...actionPayload, capture: JSON.parse(captureText.text) }),
            },
            ...capture.content.slice(1),
          ],
          details: {
            ...capture.details,
            action: args.action,
            ...details,
            capturedAfter: true,
          },
        };
      } catch (error) {
        if (signal.aborted) throw error;
        return textResult(
          {
            ...actionPayload,
            capture_warning:
              "The action completed, but the follow-up capture failed. Do not repeat the action blindly.",
          },
          { action: args.action, target: this.targetDetails(target.window), ...details },
        );
      }
    }
    return textResult(actionPayload, {
      action: args.action,
      target: this.targetDetails(target.window),
      ...details,
    });
  }

  /**
   * No capture may mint approval until the pinned driver supplies document
   * lifetime identity AND atomically checks it when applying each write.
   * Window metadata, AX structure and snapshot tokens are not such authority.
   */
  async formFillCapture(
    _input: { pid: number; windowId: number },
    _signal?: AbortSignal,
  ): Promise<{
    window: { pid: number; windowId: number; appName: string; title: string };
    elements: readonly ElementRecord[];
    revision: number;
  }> {
    throw new ComputerUseSafetyError("form_fill_unavailable", FORM_FILL_UNAVAILABLE_MESSAGE);
  }

  /** Reject stale/direct approvals too; tool omission alone is not a safety boundary. */
  async executeFormFillBatch(
    _plan: FormFillBatchPlan,
    _options: {
      signal?: AbortSignal;
      onRow?: (row: FormFillRowResult, completed: number, total: number) => void;
    } = {},
  ): Promise<FormFillBatchResult> {
    throw new ComputerUseSafetyError("form_fill_unavailable", FORM_FILL_UNAVAILABLE_MESSAGE);
  }

  private async closeInternal(): Promise<void> {
    if (this.state === "closed") return;
    this.state = "closed";
    this.lifecycle.abort(new ComputerUseSafetyError("cancelled", "Computer Use closed."));
    this.grants.clear();
    this.clearTarget();
    await this.startup?.catch(() => {});
    await this.session?.close().catch(() => {
      this.closeFailed = true;
    });
    await this.host?.shutdown().catch(() => {
      this.closeFailed = true;
    });
    await Promise.allSettled([...this.driverCalls]);
    this.session = null;
    this.host = null;
  }
}
