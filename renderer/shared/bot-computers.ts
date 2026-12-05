/**
 * Bot computers: a Linux desktop VM (Debian 13 + XFCE) per Bot in Lume, on
 * Apple silicon Macs only.
 *
 * These are the renderer-safe shapes main projects over IPC. Main owns every
 * decision (what is downloaded, which VM runs, when it stops); the renderer
 * only parses these and asks for the person's explicit actions.
 */

import { formatHarnessBytes } from "./acp-harness.js";
import { DEVICE_ID_PATTERN, parseDeviceStreamGrant, type DeviceStreamGrant } from "./devices.js";

export type BotComputerBuildStep = "create" | "provision" | "guest_driver";

export type BotComputerSetupState =
  | { kind: "unsupported"; reason: "platform" | "host_os" }
  | { kind: "not_set_up" }
  | { kind: "downloading"; receivedBytes: number; totalBytes: number }
  | { kind: "verifying" }
  | { kind: "building_base"; step: BotComputerBuildStep }
  | {
      kind: "ready";
      baseVersion: string;
      baseBuild: string;
      updateAvailable: boolean;
      /** The base's guest driver passed its probe: Bots can act on screen elements, not only pixels. */
      elementControl?: boolean;
    }
  | { kind: "failed"; message: string; resumable: boolean };

export type BotComputerRunState =
  | "stopped"
  | "starting"
  | "running"
  | "stopping"
  | "waiting_for_slot"
  | "stale";

export type BotComputerDefaultMode = "shared" | "dedicated";
export type BotComputerKind = "shared" | "dedicated";

/** Stable id and default display name of the canonical shared Linux computer. */
export const BOT_COMPUTER_SHARED_ID = "shared";
export const BOT_COMPUTER_SHARED_DEFAULT_NAME = "Shared computer";

/** Target for assigning a Bot to a Linux computer. */
export type BotComputerAssignTarget =
  | { kind: "shared" }
  | { kind: "existing"; computerId: string }
  | { kind: "new"; name?: string };

/** First-class Linux computer (shared or dedicated) managed by the host. */
export interface BotComputerVmStatus {
  id: string;
  name: string;
  kind: BotComputerKind;
  vmName: string;
  state: BotComputerRunState;
  baseBuild: string;
  outdated: boolean;
  assignedBotIds: string[];
  /** Bot currently holding the FIFO turn lease on this computer, if busy. */
  activeBotId?: string;
  /** Bots waiting in FIFO order behind `activeBotId`. */
  queuedBotIds: string[];
  diskUsedBytes?: number;
  lastUsedAt?: number;
  controller: "bot" | "person";
  activity?: string;
}

export interface BotComputerStatus {
  botId: string;
  vmName: string;
  /** ID of the Linux computer this Bot is assigned to (`"shared"` or a dedicated id). */
  computerId: string;
  /** Display name of that Linux computer. */
  computerName: string;
  /** True when assigned to the shared computer (or a VM shared by multiple Bots). */
  shared: boolean;
  state: BotComputerRunState;
  baseBuild: string;
  outdated: boolean;
  lastUsedAt?: number;
  controller: "bot" | "person";
  activity?: string;
  /** Bot currently holding the FIFO lease on this computer, when busy. */
  activeBotId?: string;
  /** 1-based position in the FIFO queue if this Bot is waiting for its turn. */
  queuePosition?: number;
}

export type BotComputerMaxRunning = 1 | 2 | 3 | 4;

export interface BotComputersSettings {
  maxRunning: BotComputerMaxRunning;
  idleStopMinutes: number;
  defaultComputerMode: BotComputerDefaultMode;
}

/** What Set up and each start need, stated up front on the Settings page. */
export interface BotComputersRequirements {
  /** The pinned Debian OS image download. */
  downloadBytes: number;
  /** About how much disk the finished base computer takes. */
  baseDiskBytes: number;
  /** Free disk Set up checks for before it downloads: the download plus the base and headroom. */
  setupFreeBytes: number;
  /** Free memory each running computer needs. */
  memoryPerComputerBytes: number;
  /** The Debian version the pinned base installs. */
  baseVersion: string;
  /** Upper bound on "Computers running at once" allowed by host memory (1–4). */
  maxRunningLimit: BotComputerMaxRunning;
}

/** One-time Settings notice shown after legacy macOS Bot computers are removed on upgrade. */
export interface BotComputersMigrationNotice {
  freedBytes: number;
}

export interface BotComputersStatus {
  setup: BotComputerSetupState;
  settings: BotComputersSettings;
  diskUsedBytes: number;
  freeDiskBytes?: number;
  /** First-class Linux computers (shared + dedicated). */
  vms: BotComputerVmStatus[];
  computers: BotComputerStatus[];
  requirements: BotComputersRequirements;
  /** Present until Set up finishes, Remove everything runs, or the person dismisses it. */
  migrationNotice?: BotComputersMigrationNotice;
}

/** Every Bot-computer IPC channel. Invoke channels share the `botComputers:` prefix. */
export const BOT_COMPUTER_CHANNELS = {
  status: "botComputers:status", // invoke() → BotComputersStatus
  // Set up and Update base start the work and reply with the status at once;
  // progress, the result and any failure arrive as `botComputers:changed`.
  setUp: "botComputers:setUp", // invoke() → BotComputersStatus
  cancelSetUp: "botComputers:cancelSetUp", // invoke() → void
  updateBase: "botComputers:updateBase", // invoke() → BotComputersStatus
  removeEverything: "botComputers:removeEverything", // invoke() → BotComputersStatus
  updateSettings: "botComputers:updateSettings", // invoke(Partial<BotComputersSettings>) → BotComputersSettings
  dismissMigrationNotice: "botComputers:dismissMigrationNotice", // invoke() → BotComputersStatus
  give: "botComputers:give", // invoke(botId) → BotComputerStatus
  reset: "botComputers:reset", // invoke(botId) → BotComputerStatus
  remove: "botComputers:remove", // invoke(botId) → void
  stop: "botComputers:stop", // invoke(botId) → void
  // First-class Linux computer management (shared & selectable VMs).
  assignComputer: "botComputers:assignComputer", // invoke(botId, BotComputerAssignTarget) → BotComputerStatus
  createComputer: "botComputers:createComputer", // invoke(name?) → BotComputerVmStatus
  renameComputer: "botComputers:renameComputer", // invoke(computerId, name) → BotComputerVmStatus
  deleteComputer: "botComputers:deleteComputer", // invoke(computerId, { force? }) → void
  resetComputer: "botComputers:resetComputer", // invoke(computerId) → BotComputerVmStatus
  // The Computer tab. A grant with `start: true` starts the computer (the
  // person opened the tab); without it a stopped computer is refused.
  viewerGrant: "botComputers:viewerGrant", // invoke(botId, { start }) → BotComputerViewerGrant
  takeOver: "botComputers:takeOver", // invoke(botId) → BotComputerStatus; refused unless the computer is running
  giveBack: "botComputers:giveBack", // invoke(botId) → BotComputerStatus
  pointer: "botComputers:pointer", // invoke(botId) → BotComputerPointer | null
} as const;

/** The host id the Computer tab's device stream uses; main's viewer proxy serves nothing else. */
export const BOT_COMPUTER_VIEWER_HOST_ID = "bot-computers";

/**
 * Aiden's scroll packet on the viewer's input socket: `{ x, y, dx, dy }`, a
 * point normalized like a touch and the wheel's pixel deltas. serve-sim has
 * no scroll packet, so only the Bot computer viewer hub reads it.
 */
export const BOT_COMPUTER_VIEWER_SCROLL_TAG = 0x20;

/** Where the Computer tab connects: the device stream target for this computer's current run. */
export interface BotComputerViewerGrant {
  hostId: typeof BOT_COMPUTER_VIEWER_HOST_ID;
  /** The computer's VM name, which the viewer hub serves as its device id. */
  deviceId: string;
  grant: DeviceStreamGrant;
}

/** The Bot's last action point, in framebuffer pixels of a `width` × `height` screen. */
export interface BotComputerPointer {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** Broadcast with the whole `BotComputersStatus` whenever anything changes. */
export const BOT_COMPUTERS_CHANGED_CHANNEL = "botComputers:changed";

export const BOT_COMPUTER_MAX_RUNNING_CHOICES = [1, 2, 3, 4] as const;
export const BOT_COMPUTER_IDLE_STOP_CHOICES = [5, 10, 15, 30, 60] as const;
export const BOT_COMPUTER_DEFAULT_MODE_CHOICES = ["shared", "dedicated"] as const;
export const DEFAULT_BOT_COMPUTERS_SETTINGS: BotComputersSettings = Object.freeze({
  maxRunning: 2,
  idleStopMinutes: 10,
  defaultComputerMode: "shared",
});

/** Offered "Computers running at once" values up to the host's limit (1–4). */
export function botComputerMaxRunningChoices(
  limit: BotComputerMaxRunning = 4,
): readonly BotComputerMaxRunning[] {
  return BOT_COMPUTER_MAX_RUNNING_CHOICES.slice(0, limit);
}

const COMPUTER_ID_PATTERN = /^[a-z0-9][a-z0-9_-]{0,63}$/u;
const RESERVED_COMPUTER_IDS = new Set([
  "__proto__",
  "constructor",
  "prototype",
  "tostring",
  "tolocalestring",
  "valueof",
  "hasownproperty",
  "isprototypeof",
  "propertyisenumerable",
]);
const UNICODE_FORMAT_CHAR = /\p{Cf}/u;

export function parseBotComputerId(value: unknown): string {
  if (
    typeof value !== "string" ||
    !COMPUTER_ID_PATTERN.test(value) ||
    RESERVED_COMPUTER_IDS.has(value.toLowerCase())
  ) {
    throw new Error("Invalid computer id.");
  }
  return value;
}

export function parseBotComputerName(value: unknown): string {
  if (typeof value !== "string") throw new Error("Computer name must be a string.");
  const trimmed = value.trim();
  if (trimmed.length === 0 || trimmed.length > 64) {
    throw new Error("Computer name must be 1–64 characters.");
  }
  if (UNICODE_FORMAT_CHAR.test(trimmed)) {
    throw new Error("Computer name cannot contain formatting characters.");
  }
  for (const ch of trimmed) {
    const code = ch.codePointAt(0)!;
    if (code < 0x20 || code === 0x7f)
      throw new Error("Computer name cannot contain control characters.");
  }
  return trimmed;
}

export function parseBotComputerAssignTarget(value: unknown): BotComputerAssignTarget {
  const input = record(value);
  if (!input) throw new Error("Computer target must be an object.");
  const keys = Object.keys(input);
  switch (input.kind) {
    case "shared":
      if (keys.some((key) => key !== "kind"))
        throw new Error("Shared computer target accepts no extra fields.");
      return { kind: "shared" };
    case "existing":
      if (keys.some((key) => key !== "kind" && key !== "computerId")) {
        throw new Error("Existing computer target accepts only kind and computerId.");
      }
      return { kind: "existing", computerId: parseBotComputerId(input.computerId) };
    case "new":
      if (keys.some((key) => key !== "kind" && key !== "name")) {
        throw new Error("New computer target accepts only kind and optional name.");
      }
      return input.name === undefined
        ? { kind: "new" }
        : { kind: "new", name: parseBotComputerName(input.name) };
    default:
      throw new Error('Computer target kind must be "shared", "existing", or "new".');
  }
}

export function parseBotComputerDeleteOptions(value: unknown): { force: boolean } {
  if (value === undefined) return { force: false };
  const input = record(value);
  if (
    !input ||
    Object.keys(input).some((key) => key !== "force") ||
    (input.force !== undefined && typeof input.force !== "boolean")
  ) {
    throw new Error("Delete computer options must be { force?: boolean }.");
  }
  return { force: input.force === true };
}

export function parseBotComputerResetOptions(value: unknown): { force: boolean } {
  if (value === undefined) return { force: false };
  const input = record(value);
  if (
    !input ||
    Object.keys(input).some((key) => key !== "force") ||
    (input.force !== undefined && typeof input.force !== "boolean")
  ) {
    throw new Error("Reset computer options must be { force?: boolean }.");
  }
  return { force: input.force === true };
}

/**
 * Validate a settings change from the renderer. Unknown keys and values
 * outside the offered choices throw rather than being clamped.
 */
export function parseBotComputersSettingsPatch(
  value: unknown,
  maxRunningLimit: BotComputerMaxRunning = 4,
): Partial<BotComputersSettings> {
  const input = record(value);
  if (!input) throw new Error("Bot computer settings must be an object.");
  const patch: Partial<BotComputersSettings> = {};
  for (const [key, entry] of Object.entries(input)) {
    if (key === "maxRunning") {
      if (
        typeof entry !== "number" ||
        !Number.isSafeInteger(entry) ||
        entry < 1 ||
        entry > maxRunningLimit
      ) {
        if (maxRunningLimit === 1)
          throw new Error("At most one Bot computer can run at once on this Mac.");
        throw new Error(`At most ${maxRunningLimit} Bot computers can run at once on this Mac.`);
      }
      patch.maxRunning = entry as BotComputerMaxRunning;
    } else if (key === "idleStopMinutes") {
      if (!(BOT_COMPUTER_IDLE_STOP_CHOICES as readonly unknown[]).includes(entry)) {
        throw new Error("Choose one of the offered idle stop times.");
      }
      patch.idleStopMinutes = entry as number;
    } else if (key === "defaultComputerMode") {
      if (entry !== "shared" && entry !== "dedicated") {
        throw new Error('Default computer mode must be "shared" or "dedicated".');
      }
      patch.defaultComputerMode = entry;
    } else {
      throw new Error(`Unknown Bot computer setting: ${key}`);
    }
  }
  return patch;
}

const RUN_STATES: ReadonlySet<string> = new Set([
  "stopped",
  "starting",
  "running",
  "stopping",
  "waiting_for_slot",
  "stale",
]);
const BUILD_STEPS: ReadonlySet<string> = new Set(["create", "provision", "guest_driver"]);

function record(value: unknown): Record<string, unknown> | undefined {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : undefined;
}

function count(value: unknown): number | undefined {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : undefined;
}

function text(value: unknown, limit: number): string | undefined {
  return typeof value === "string" && value.length > 0 && value.length <= limit ? value : undefined;
}

function parseSetup(value: unknown): BotComputerSetupState | undefined {
  const input = record(value);
  switch (input?.kind) {
    case "unsupported":
      return input.reason === "platform" || input.reason === "host_os"
        ? { kind: "unsupported", reason: input.reason }
        : undefined;
    case "not_set_up":
      return { kind: "not_set_up" };
    case "downloading": {
      const receivedBytes = count(input.receivedBytes);
      const totalBytes = count(input.totalBytes);
      return receivedBytes !== undefined && totalBytes !== undefined
        ? { kind: "downloading", receivedBytes, totalBytes }
        : undefined;
    }
    case "verifying":
      return { kind: "verifying" };
    case "building_base": {
      if (typeof input.step !== "string" || !BUILD_STEPS.has(input.step)) return undefined;
      return { kind: "building_base", step: input.step as BotComputerBuildStep };
    }
    case "ready": {
      const baseVersion = text(input.baseVersion, 32);
      const baseBuild = text(input.baseBuild, 32);
      if (!baseVersion || !baseBuild || typeof input.updateAvailable !== "boolean")
        return undefined;
      return {
        kind: "ready",
        baseVersion,
        baseBuild,
        updateAvailable: input.updateAvailable,
        ...(typeof input.elementControl === "boolean"
          ? { elementControl: input.elementControl }
          : {}),
      };
    }
    case "failed": {
      const message = text(input.message, 600);
      return message && typeof input.resumable === "boolean"
        ? { kind: "failed", message, resumable: input.resumable }
        : undefined;
    }
    default:
      return undefined;
  }
}

function stringArray(value: unknown, limit: number): string[] | undefined {
  if (!Array.isArray(value)) return undefined;
  const out: string[] = [];
  for (const item of value) {
    const parsed = text(item, limit);
    if (!parsed) return undefined;
    out.push(parsed);
  }
  return out;
}

export function parseBotComputerVmStatus(value: unknown): BotComputerVmStatus | undefined {
  const input = record(value);
  const id = text(input?.id, 64);
  const name = text(input?.name, 64);
  const vmName = text(input?.vmName, 64);
  const baseBuild =
    typeof input?.baseBuild === "string" && input.baseBuild.length <= 32
      ? input.baseBuild
      : undefined;
  if (!input || !id || !name || !vmName || baseBuild === undefined) return undefined;
  if (input.kind !== "shared" && input.kind !== "dedicated") return undefined;
  if (typeof input.state !== "string" || !RUN_STATES.has(input.state)) return undefined;
  if (typeof input.outdated !== "boolean") return undefined;
  if (input.controller !== "bot" && input.controller !== "person") return undefined;
  const assignedBotIds = stringArray(input.assignedBotIds, 200);
  const queuedBotIds = stringArray(input.queuedBotIds, 200);
  if (!assignedBotIds || !queuedBotIds) return undefined;
  const activeBotId = input.activeBotId === undefined ? undefined : text(input.activeBotId, 200);
  const diskUsedBytes = count(input.diskUsedBytes);
  const lastUsedAt = count(input.lastUsedAt);
  const activity = text(input.activity, 200);
  return {
    id,
    name,
    kind: input.kind,
    vmName,
    state: input.state as BotComputerRunState,
    baseBuild,
    outdated: input.outdated,
    assignedBotIds,
    ...(activeBotId ? { activeBotId } : {}),
    queuedBotIds,
    ...(diskUsedBytes !== undefined ? { diskUsedBytes } : {}),
    ...(lastUsedAt !== undefined ? { lastUsedAt } : {}),
    controller: input.controller,
    ...(activity ? { activity } : {}),
  };
}

export function parseBotComputerStatus(value: unknown): BotComputerStatus | undefined {
  const input = record(value);
  const botId = text(input?.botId, 200);
  const vmName = text(input?.vmName, 64);
  const baseBuild =
    typeof input?.baseBuild === "string" && input.baseBuild.length <= 32
      ? input.baseBuild
      : undefined;
  if (!input || !botId || !vmName || baseBuild === undefined) return undefined;
  if (typeof input.state !== "string" || !RUN_STATES.has(input.state)) return undefined;
  if (typeof input.outdated !== "boolean") return undefined;
  if (input.controller !== "bot" && input.controller !== "person") return undefined;
  const computerId = text(input.computerId, 64) ?? vmName;
  const computerName =
    text(input.computerName, 64) ??
    (computerId === BOT_COMPUTER_SHARED_ID
      ? BOT_COMPUTER_SHARED_DEFAULT_NAME
      : "Dedicated computer");
  const shared =
    typeof input.shared === "boolean" ? input.shared : computerId === BOT_COMPUTER_SHARED_ID;
  const lastUsedAt = count(input.lastUsedAt);
  const activity = text(input.activity, 200);
  const activeBotId = input.activeBotId === undefined ? undefined : text(input.activeBotId, 200);
  const queuePosition =
    typeof input.queuePosition === "number" &&
    Number.isSafeInteger(input.queuePosition) &&
    input.queuePosition >= 1
      ? input.queuePosition
      : undefined;
  return {
    botId,
    vmName,
    computerId,
    computerName,
    shared,
    state: input.state as BotComputerRunState,
    baseBuild,
    outdated: input.outdated,
    ...(lastUsedAt !== undefined ? { lastUsedAt } : {}),
    controller: input.controller,
    ...(activity ? { activity } : {}),
    ...(activeBotId ? { activeBotId } : {}),
    ...(queuePosition !== undefined ? { queuePosition } : {}),
  };
}

/** The renderer accepts only this shape from main; anything else is dropped. */
export function parseBotComputersStatus(value: unknown): BotComputersStatus | undefined {
  const input = record(value);
  const setup = parseSetup(input?.setup);
  const settings = record(input?.settings);
  const requirements = record(input?.requirements);
  if (!input || !setup || !settings || !requirements || !Array.isArray(input.computers))
    return undefined;
  const maxRunningLimit =
    requirements.maxRunningLimit === undefined
      ? 4
      : requirements.maxRunningLimit === 1 ||
          requirements.maxRunningLimit === 2 ||
          requirements.maxRunningLimit === 3 ||
          requirements.maxRunningLimit === 4
        ? requirements.maxRunningLimit
        : null;
  if (maxRunningLimit === null) return undefined;
  if (
    typeof settings.maxRunning !== "number" ||
    !Number.isSafeInteger(settings.maxRunning) ||
    settings.maxRunning < 1 ||
    settings.maxRunning > 4
  ) {
    return undefined;
  }
  const defaultComputerMode: BotComputerDefaultMode | null =
    settings.defaultComputerMode === undefined
      ? "shared"
      : settings.defaultComputerMode === "shared" || settings.defaultComputerMode === "dedicated"
        ? settings.defaultComputerMode
        : null;
  if (defaultComputerMode === null) return undefined;
  const idleStopMinutes = count(settings.idleStopMinutes);
  const diskUsedBytes = count(input.diskUsedBytes);
  const freeDiskBytes = count(input.freeDiskBytes);
  const downloadBytes = count(requirements.downloadBytes);
  const baseDiskBytes = count(requirements.baseDiskBytes);
  const setupFreeBytes = count(requirements.setupFreeBytes);
  const memoryPerComputerBytes = count(requirements.memoryPerComputerBytes);
  const baseVersion = text(requirements.baseVersion, 32);
  if (
    idleStopMinutes === undefined ||
    diskUsedBytes === undefined ||
    downloadBytes === undefined ||
    baseDiskBytes === undefined ||
    setupFreeBytes === undefined ||
    memoryPerComputerBytes === undefined ||
    !baseVersion
  ) {
    return undefined;
  }
  let migrationNotice: BotComputersMigrationNotice | undefined;
  if (input.migrationNotice !== undefined) {
    const notice = record(input.migrationNotice);
    const freedBytes = count(notice?.freedBytes);
    if (freedBytes === undefined) return undefined;
    migrationNotice = { freedBytes };
  }
  const computers: BotComputerStatus[] = [];
  for (const entry of input.computers) {
    const computer = parseBotComputerStatus(entry);
    if (computer) computers.push(computer);
  }
  const vms: BotComputerVmStatus[] = [];
  if (input.vms !== undefined) {
    if (!Array.isArray(input.vms)) return undefined;
    for (const entry of input.vms) {
      const vm = parseBotComputerVmStatus(entry);
      if (vm) vms.push(vm);
    }
  }
  return {
    setup,
    settings: {
      maxRunning: settings.maxRunning as BotComputerMaxRunning,
      idleStopMinutes,
      defaultComputerMode,
    },
    diskUsedBytes,
    ...(freeDiskBytes !== undefined ? { freeDiskBytes } : {}),
    vms,
    computers,
    requirements: {
      downloadBytes,
      baseDiskBytes,
      setupFreeBytes,
      memoryPerComputerBytes,
      baseVersion,
      maxRunningLimit,
    },
    ...(migrationNotice ? { migrationNotice } : {}),
  };
}

/** "8 GB", "3.2 GB". Decimal units, as download pages and Finder show them. */
export function formatBotComputerBytes(bytes: number): string {
  if (bytes >= 1_000_000_000 && bytes % 1_000_000_000 < 50_000_000)
    return `${Math.round(bytes / 1_000_000_000)} GB`;
  return formatHarnessBytes(bytes);
}

/** "about 8 GB": sizes stated before anything is downloaded are approximate. */
export function approximateBotComputerBytes(bytes: number): string {
  if (bytes >= 1_000_000_000) return `about ${Math.round(bytes / 1_000_000_000)} GB`;
  return `about ${formatHarnessBytes(bytes)}`;
}

/** Freed space in whole GB when >= 1 GB, or formatted bytes otherwise ("54 GB", "0 GB"). */
export function formatBotComputerFreedSpace(bytes: number): string {
  if (bytes <= 0) return "0 GB";
  if (bytes >= 1_000_000_000) return `${Math.round(bytes / 1_000_000_000)} GB`;
  return formatBotComputerBytes(bytes);
}

/** One-time Settings notice shown after legacy macOS Bot computers are removed on upgrade. */
export function botComputersMigrationNoticeText(freedBytes: number): string {
  if (freedBytes <= 0) {
    return "Bot computers now run Linux. Your Mac computers were removed. Set up to continue.";
  }
  return `Bot computers now run Linux. Your Mac computers were removed and freed ${formatBotComputerFreedSpace(freedBytes)}. Set up to continue.`;
}

const BUILD_STEP_COPY: Record<BotComputerBuildStep, string> = {
  create: "Setting up Debian Linux on the base computer",
  provision: "Preparing the base computer",
  guest_driver: "Installing Aiden's helper in the base computer",
};

/** One line describing setup, for the Settings row and screen readers. */
export function botComputerSetupSummary(setup: BotComputerSetupState): string {
  switch (setup.kind) {
    case "unsupported":
      return setup.reason === "host_os"
        ? "Bot computers need macOS 14 or later on this Mac."
        : "Bot computers need a Mac with Apple silicon.";
    case "not_set_up":
      return "Not set up.";
    case "downloading":
      return setup.totalBytes > 0
        ? `Downloading Debian Linux ${formatHarnessBytes(setup.receivedBytes)} of ${formatHarnessBytes(setup.totalBytes)}…`
        : "Downloading Debian Linux…";
    case "verifying":
      return "Checking the download…";
    case "building_base":
      return `${BUILD_STEP_COPY[setup.step]}…`;
    case "ready": {
      const osLabel = `Debian ${setup.baseVersion}`;
      return setup.updateAvailable
        ? `Ready. A newer base (${osLabel}) is available.`
        : `Ready (${osLabel}).`;
    }
    case "failed":
      return setup.message;
  }
}

/** Download progress as a whole percentage, or null outside the download. */
export function botComputerSetupPercent(setup: BotComputerSetupState): number | null {
  if (setup.kind !== "downloading" || setup.totalBytes <= 0) return null;
  return Math.min(100, Math.floor((setup.receivedBytes / setup.totalBytes) * 100));
}

export function botComputerSetupBusy(setup: BotComputerSetupState): boolean {
  return (
    setup.kind === "downloading" || setup.kind === "verifying" || setup.kind === "building_base"
  );
}

/** The computer's state in plain words, naming the Bot ("Ada's computer is running."). */
export function botComputerStateLabel(state: BotComputerRunState, botName: string): string {
  const owner = `${botName}'s computer`;
  switch (state) {
    case "stopped":
      return `${owner} is off. It starts when ${botName} needs it.`;
    case "starting":
      return `Starting ${owner}…`;
    case "running":
      return `${owner} is running.`;
    case "stopping":
      return `Stopping ${owner}…`;
    case "waiting_for_slot":
      return "Waiting for another Bot's computer";
    case "stale":
      return `${owner} didn't finish being made. Reset it to start again.`;
  }
}

export function parseBotComputerViewerGrant(
  value: unknown,
  now = Date.now(),
): BotComputerViewerGrant | undefined {
  const input = record(value);
  if (!input || input.hostId !== BOT_COMPUTER_VIEWER_HOST_ID) return undefined;
  if (typeof input.deviceId !== "string" || !DEVICE_ID_PATTERN.test(input.deviceId))
    return undefined;
  const grant = parseDeviceStreamGrant(input.grant, now);
  return grant
    ? { hostId: BOT_COMPUTER_VIEWER_HOST_ID, deviceId: input.deviceId, grant }
    : undefined;
}

/** The viewer grant's options from the renderer. Anything but `{ start: boolean }` throws. */
export function parseBotComputerViewerRequest(value: unknown): { start: boolean } {
  if (value === undefined) return { start: false };
  const input = record(value);
  if (
    !input ||
    Object.keys(input).some((key) => key !== "start") ||
    (input.start !== undefined && typeof input.start !== "boolean")
  ) {
    throw new Error("The viewer request must be { start: boolean }.");
  }
  return { start: input.start === true };
}

/** A pointer inside its screen, or null for none. */
export function parseBotComputerPointer(value: unknown): BotComputerPointer | null {
  const input = record(value);
  if (!input) return null;
  const { x, y, width, height } = input;
  if (![x, y, width, height].every((entry) => typeof entry === "number" && Number.isFinite(entry)))
    return null;
  const pointer = {
    x: x as number,
    y: y as number,
    width: width as number,
    height: height as number,
  };
  if (pointer.width <= 0 || pointer.height <= 0 || pointer.width > 8192 || pointer.height > 8192)
    return null;
  if (pointer.x < 0 || pointer.y < 0 || pointer.x > pointer.width || pointer.y > pointer.height)
    return null;
  return pointer;
}
