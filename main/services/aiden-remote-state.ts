import { createHash, createHmac, randomBytes, scrypt, timingSafeEqual } from "node:crypto";
import type { RuntimeProfileId } from "../runtime-profile-core.js";
import { hasExactKeys, isRecord } from "../shared/guards.js";
import path from "node:path";
import type {
  AidenRemoteCapability,
  AidenRemotePushRegistration,
} from "./aiden-remote-protocol.js";
import {
  AIDEN_REMOTE_CAPABILITIES,
  AIDEN_REMOTE_LEGACY_CAPABILITIES,
  AIDEN_REMOTE_PROGRESS_CAPABILITIES,
  AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES,
  AIDEN_REMOTE_SIMULATOR_CAPABILITIES,
  AIDEN_REMOTE_HOST_CAPABILITIES,
  AIDEN_REMOTE_PHONE_RUN_CAPABILITIES,
  AIDEN_REMOTE_MOBILE_SIMULATOR_CAPABILITIES,
  AIDEN_REMOTE_OPT_IN_CAPABILITIES,
  parseAidenRemotePushRegistration,
} from "./aiden-remote-protocol.js";
import {
  AIDEN_REMOTE_DEVELOPMENT_LAN_PORT,
  AIDEN_REMOTE_PRODUCTION_LAN_PORT,
  isAidenRemoteReservedLanPort,
} from "./aiden-remote-ports.js";
import type { AidenTailscaleOwnership } from "./aiden-remote-tailscale-route.js";
import type { AidenTailscalePendingRouteOutcome } from "./aiden-remote-tailscale.js";
import { AidenRemoteServiceError } from "./aiden-remote-errors.js";
import {
  MAX_AIDEN_REMOTE_APPROVED_ROOTS,
  boundedAidenRemoteString,
  parseAidenRemoteApprovedRoot,
  safeAidenRemoteTimestamp,
  type AidenRemoteApprovedRoot,
} from "./aiden-remote-approved-root-schema.js";

export type { AidenRemoteApprovedRoot };

const STATE_VERSION = 1 as const;
const MAX_DEVICES = 32;
const MAX_RETAINED_DEVICES = 128;
const MAX_APPROVED_ROOTS = MAX_AIDEN_REMOTE_APPROVED_ROOTS;
const LAST_SEEN_WRITE_INTERVAL_MS = 5 * 60_000;
export const MAX_AIDEN_REMOTE_DISPLAY_NAME_CHARACTERS = 80;
const FALLBACK_AIDEN_REMOTE_DISPLAY_NAME = "Aiden Agent";

/**
 * `agent` is an outside app (Claude Code, Codex, ...) connected to Aiden's
 * MCP server. It is never paired through `/api/aiden/v1` and never listed as a
 * phone or computer; see `docs/aiden-mcp-server.md`.
 */
export type AidenRemoteDeviceType = "iphone" | "ipad" | "android" | "mac" | "linux" | "agent";
/** The two access levels an outside app can be connected with. */
export type AidenRemoteAgentAccess = "read" | "supervised";
/** At most this many outside apps can be connected at once. */
export const MAX_AIDEN_REMOTE_AGENT_APPS = 16;
const PAIRED_DEVICE_TYPES = ["iphone", "ipad", "android", "mac", "linux"] as const;
const AGENT_CLIENT_VERSION = "mcp-1";
/**
 * The whole grant an outside app can ever hold. Approvals, questions, files,
 * git, Bots, schedules and settings are deliberately absent: an outside app
 * can read chats and, when Supervised, start and stop turns, nothing more.
 */
const AGENT_CAPABILITY_CEILING: Readonly<
  Record<AidenRemoteAgentAccess, readonly AidenRemoteCapability[]>
> = {
  read: ["server:read", "chat:read"],
  supervised: ["server:read", "chat:read", "chat:write"],
};

/** The capability set an outside app connected at `access` holds. */
export function aidenRemoteAgentCapabilities(
  access: AidenRemoteAgentAccess,
): AidenRemoteCapability[] {
  return [...AGENT_CAPABILITY_CEILING[access]];
}

function isPairedDeviceType(value: unknown): value is (typeof PAIRED_DEVICE_TYPES)[number] {
  return (PAIRED_DEVICE_TYPES as readonly unknown[]).includes(value);
}

function isDeviceType(value: unknown): value is AidenRemoteDeviceType {
  return value === "agent" || isPairedDeviceType(value);
}

function agentAccess(capabilities: readonly AidenRemoteCapability[]): AidenRemoteAgentAccess {
  return capabilities.includes("chat:write") ? "supervised" : "read";
}

/** A phone, tablet or computer paired through Remote Access. */
export type AidenRemotePairedDeviceType = Exclude<AidenRemoteDeviceType, "agent">;

/** True for a phone, tablet or computer; false for an outside app. */
export function isAidenRemotePairedDevice<T extends { type: AidenRemoteDeviceType }>(
  device: T,
): device is T & { type: AidenRemotePairedDeviceType } {
  return device.type !== "agent";
}

/**
 * A paired phone, tablet or computer that is still connected: revoked devices
 * stay in the document as tombstones (Settings lists them as removed), but
 * they neither count as paired nor tie this computer to its saved connection.
 */
export function isAidenRemoteLivePairedDevice<
  T extends { type: AidenRemoteDeviceType; revokedAt?: number },
>(device: T): device is T & { type: AidenRemotePairedDeviceType } {
  return isAidenRemotePairedDevice(device) && device.revokedAt === undefined;
}
export type AidenRemoteConnectionMode = "lan" | "tailscale" | "both";

export interface StoredAidenRemotePush extends AidenRemotePushRegistration {
  updatedAt: string;
}

interface StoredAidenRemoteDevice {
  id: string;
  name: string;
  type: AidenRemoteDeviceType;
  clientVersion: string;
  lookupDigest: string;
  credentialSalt: string;
  credentialDigest: string;
  capabilities: AidenRemoteCapability[];
  acceptsBotCapabilities: boolean;
  acceptsProgressCapabilities: boolean;
  createdAt: number;
  lastSeenAt: number;
  revokedAt?: number;
  push?: StoredAidenRemotePush;
}

export interface AidenRemoteStateDocument {
  version: typeof STATE_VERSION;
  instanceId: string;
  displayName: string;
  enabled: boolean;
  connectionMode: AidenRemoteConnectionMode;
  lanPort: number;
  lanPortCommitted: boolean;
  devices: StoredAidenRemoteDevice[];
  approvedRoots: AidenRemoteApprovedRoot[];
  tailscaleOwnership?: AidenTailscaleOwnership;
  tailscalePendingOutcome?: AidenTailscalePendingRouteOutcome;
  /** The loopback MCP server for outside apps. Absent means off and no port claimed yet. */
  mcpServer?: AidenMcpServerSettings;
}

export interface AidenMcpServerSettings {
  enabled: boolean;
  /** The stable loopback port, once one was claimed; kept across restarts so app configs keep working. */
  port?: number;
}

/** An outside app as the main process lists it. Credentials never leave the registry. */
export interface AidenRemoteAgentAppProjection {
  id: string;
  name: string;
  access: AidenRemoteAgentAccess;
  capabilities: AidenRemoteCapability[];
  createdAt: number;
  lastSeenAt: number;
  revokedAt?: number;
}

export interface AidenRemoteStateStorage {
  load(): Promise<unknown>;
  save(document: AidenRemoteStateDocument): Promise<void>;
  needsSaveAfterLoad?(): Promise<boolean>;
}

export interface AidenRemoteDeviceProjection {
  id: string;
  name: string;
  type: AidenRemoteDeviceType;
  clientVersion: string;
  capabilities: AidenRemoteCapability[];
  createdAt: number;
  lastSeenAt: number;
  revokedAt?: number;
}

export interface AidenRemoteDeviceReadProjection extends AidenRemoteDeviceProjection {
  acceptsBotCapabilities: boolean;
  acceptsProgressCapabilities: boolean;
}

export interface AidenRemoteHostIdentity {
  instanceId: string;
  displayName: string;
}

export interface AidenRemoteAuthenticatedDevice {
  id: string;
  name: string;
  type: AidenRemoteDeviceType;
  capabilities: ReadonlySet<AidenRemoteCapability>;
  acceptsBotCapabilities: boolean;
  acceptsProgressCapabilities: boolean;
  revoked: boolean;
}

export interface AidenRemoteIssuedCredential {
  credential: string;
  device: AidenRemoteDeviceProjection;
}

export interface AidenRemoteStateDependencies {
  now(): number;
  randomBytes(size: number): Buffer;
  deriveCredentialDigest(credential: string, salt: Buffer): Promise<Buffer>;
}

export interface AidenRemoteStateHostPolicy {
  botCapabilitiesSupported(): boolean;
}

const boundedString = boundedAidenRemoteString;

export function normalizeAidenRemoteDisplayName(value: unknown): string {
  if (typeof value !== "string") {
    throw new Error("Aiden Remote display name must be text.");
  }
  const normalized = value.trim().replace(/\s+/gu, " ");
  if (
    !boundedString(normalized, MAX_AIDEN_REMOTE_DISPLAY_NAME_CHARACTERS) ||
    /[\p{Cc}\p{Cf}]/u.test(normalized)
  ) {
    throw new Error(
      `Aiden Remote display name must be 1–${MAX_AIDEN_REMOTE_DISPLAY_NAME_CHARACTERS} visible characters.`,
    );
  }
  return normalized;
}

export function defaultAidenRemoteDisplayName(computerName: string): string {
  const withoutLocalSuffix = computerName.trim().replace(/\.local\.?$/iu, "");
  try {
    return normalizeAidenRemoteDisplayName(withoutLocalSuffix);
  } catch {
    return FALLBACK_AIDEN_REMOTE_DISPLAY_NAME;
  }
}

function digestString(value: unknown): value is string {
  return typeof value === "string" && /^[A-Za-z0-9_-]{43}$/u.test(value);
}

const safeTimestamp = safeAidenRemoteTimestamp;

function parseCapabilities(value: unknown): AidenRemoteCapability[] | null {
  if (!Array.isArray(value) || value.length > AIDEN_REMOTE_CAPABILITIES.length) {
    return null;
  }
  const capabilities = new Set<AidenRemoteCapability>();
  for (const capability of value) {
    if (
      typeof capability !== "string" ||
      !(AIDEN_REMOTE_CAPABILITIES as readonly string[]).includes(capability) ||
      capabilities.has(capability as AidenRemoteCapability)
    ) {
      return null;
    }
    capabilities.add(capability as AidenRemoteCapability);
  }
  const parsed = [...capabilities];
  if (parsed.includes("bot:write") && !parsed.includes("bot:read")) {
    return null;
  }
  return parsed;
}

function isBotCapability(value: unknown): value is "bot:read" | "bot:write" {
  return value === "bot:read" || value === "bot:write";
}

function capabilityGuard<const V extends string>(
  vocabulary: readonly V[],
): (value: unknown) => value is V {
  const allowed: readonly string[] = vocabulary;
  return (value: unknown): value is V => typeof value === "string" && allowed.includes(value);
}

const isProgressCapability = capabilityGuard(AIDEN_REMOTE_PROGRESS_CAPABILITIES);
const isSimulatorCapability = capabilityGuard(AIDEN_REMOTE_SIMULATOR_CAPABILITIES);
const isHostCapability = capabilityGuard(AIDEN_REMOTE_HOST_CAPABILITIES);
const isPhoneRunCapability = capabilityGuard(AIDEN_REMOTE_PHONE_RUN_CAPABILITIES);

/**
 * Host authority a device type may hold: desktops hold the full host
 * vocabulary; phones only the phone-scoped run subset (contract revision 24).
 */
function mayHoldHostCapability(type: unknown, capability: unknown): boolean {
  return type === "mac" || type === "linux" || isPhoneRunCapability(capability);
}

/** Simulator control is a desktop-to-desktop grant; phones and tablets never hold it. */
export function mayHoldSimulatorCapabilities(type: AidenRemoteDeviceType): boolean {
  return type === "mac" || type === "linux";
}

const isMobileSimulatorCapability = capabilityGuard(AIDEN_REMOTE_MOBILE_SIMULATOR_CAPABILITIES);

/**
 * Opt-ins negotiated after pairing (`bot:cards`, `bot:activity`,
 * `bot:handoffs`, `bot:plans`, `bot:allowed`, `schedule:cards`, `chat:jobs`, `chat:new-worktree`,
 * `chat:continue-in-new-chat`, `stream:snapshot-reasons`, `chat:agent-slider`,
 * `live:voice`): any device type (the router still refuses Live to desktops), and never more authority than the device's own grants already
 * carry.
 */
const isOptInCapability = capabilityGuard(AIDEN_REMOTE_OPT_IN_CAPABILITIES);

/**
 * The phone simulator viewer grant (contract revision 26) belongs to phones
 * and tablets only (`android` since revision 31); desktops use `simulators:control`.
 */
export function mayHoldMobileSimulatorCapabilities(type: unknown): boolean {
  return type === "iphone" || type === "ipad" || type === "android";
}

function parsePersistedCapabilities(
  value: unknown,
  acceptsBotCapabilities: boolean,
  acceptsProgressCapabilities: boolean,
  type: unknown,
): AidenRemoteCapability[] | null {
  // Opt-in vocabularies are stripped before validation so an older or corrupt
  // persisted record can never hold grants it could not have negotiated.
  const desktop = type === "mac" || type === "linux";
  if (type === "agent") {
    // An outside app holds only its ceiling; anything else on disk is dropped,
    // so no edit to the state file can widen it.
    const ceiling: readonly unknown[] = AGENT_CAPABILITY_CEILING.supervised;
    return Array.isArray(value)
      ? parseCapabilities(value.filter((capability) => ceiling.includes(capability)))
      : null;
  }
  const negotiatedValue = Array.isArray(value)
    ? value.filter(
        (capability) =>
          (acceptsBotCapabilities || !isBotCapability(capability)) &&
          (acceptsProgressCapabilities || !isProgressCapability(capability)) &&
          (desktop || !isSimulatorCapability(capability)) &&
          (!isMobileSimulatorCapability(capability) || mayHoldMobileSimulatorCapabilities(type)) &&
          (!isHostCapability(capability) || mayHoldHostCapability(type, capability)),
      )
    : value;
  return parseCapabilities(negotiatedValue);
}

function parseStoredPush(value: unknown): StoredAidenRemotePush | null {
  if (!isRecord(value)) return null;
  const { updatedAt, ...rest } = value;
  if (typeof updatedAt !== "string" || !Number.isFinite(Date.parse(updatedAt))) return null;
  try {
    const parsed = parseAidenRemotePushRegistration(rest);
    return { ...parsed, updatedAt };
  } catch {
    return null;
  }
}

function parseDevice(value: unknown): StoredAidenRemoteDevice | null {
  const record = isRecord(value) ? value : null;
  const required = [
    "id",
    "name",
    "type",
    "clientVersion",
    "lookupDigest",
    "credentialSalt",
    "credentialDigest",
    "capabilities",
    "createdAt",
    "lastSeenAt",
  ] as const;
  if (
    !record ||
    !hasExactKeys(record, required, [
      "acceptsBotCapabilities",
      "acceptsProgressCapabilities",
      "revokedAt",
      "push",
    ])
  )
    return null;
  let push: StoredAidenRemotePush | undefined;
  if (record.push !== undefined) {
    const parsedPush = parseStoredPush(record.push);
    if (!parsedPush) return null;
    push = parsedPush;
  }
  const acceptsBotCapabilities = record.acceptsBotCapabilities === true;
  const acceptsProgressCapabilities = record.acceptsProgressCapabilities === true;
  const capabilities = parsePersistedCapabilities(
    record.capabilities,
    acceptsBotCapabilities,
    acceptsProgressCapabilities,
    record.type,
  );
  if (
    !boundedString(record.id, 128) ||
    !boundedString(record.name, 80) ||
    !isDeviceType(record.type) ||
    !boundedString(record.clientVersion, 40) ||
    !digestString(record.lookupDigest) ||
    !digestString(record.credentialSalt) ||
    !digestString(record.credentialDigest) ||
    !capabilities ||
    (record.acceptsBotCapabilities !== undefined &&
      typeof record.acceptsBotCapabilities !== "boolean") ||
    (record.acceptsProgressCapabilities !== undefined &&
      typeof record.acceptsProgressCapabilities !== "boolean") ||
    !safeTimestamp(record.createdAt) ||
    !safeTimestamp(record.lastSeenAt) ||
    (record.revokedAt !== undefined && !safeTimestamp(record.revokedAt))
  ) {
    return null;
  }
  return {
    id: record.id,
    name: record.name,
    type: record.type,
    clientVersion: record.clientVersion,
    lookupDigest: record.lookupDigest,
    credentialSalt: record.credentialSalt,
    credentialDigest: record.credentialDigest,
    capabilities,
    // An outside app never opts into Bot or progress vocabularies.
    acceptsBotCapabilities: record.type !== "agent" && acceptsBotCapabilities,
    acceptsProgressCapabilities: record.type !== "agent" && acceptsProgressCapabilities,
    createdAt: record.createdAt,
    lastSeenAt: record.lastSeenAt,
    ...(record.revokedAt === undefined ? {} : { revokedAt: record.revokedAt }),
    ...(push === undefined ? {} : { push }),
  };
}

const parseApprovedRoot = parseAidenRemoteApprovedRoot;

function parseOwnership(value: unknown): AidenTailscaleOwnership | undefined {
  if (value === undefined) return undefined;
  const record = isRecord(value) ? value : null;
  if (
    !record ||
    !hasExactKeys(record, ["path", "target"]) ||
    record.path !== "/api/aiden/v1" ||
    !boundedString(record.target, 2_048)
  ) {
    throw new Error("Aiden Remote state has an invalid Tailscale ownership record.");
  }
  return { path: record.path, target: record.target };
}

function parsePendingOutcome(value: unknown): AidenTailscalePendingRouteOutcome | undefined {
  if (value === undefined) return undefined;
  const record = isRecord(value) ? value : null;
  if (
    !record ||
    !hasExactKeys(
      record,
      [
        "operation",
        "target",
        "beforeFingerprint",
        "preservedFingerprint",
        "normalizeListenerScaffolding",
        "createdAt",
      ],
      ["previousTarget"],
    ) ||
    !["connect", "takeover", "disconnect"].includes(String(record.operation)) ||
    !boundedString(record.target, 2_048) ||
    (record.previousTarget !== undefined && !boundedString(record.previousTarget, 2_048)) ||
    typeof record.beforeFingerprint !== "string" ||
    !/^[a-f0-9]{64}$/u.test(record.beforeFingerprint) ||
    typeof record.preservedFingerprint !== "string" ||
    !/^[a-f0-9]{64}$/u.test(record.preservedFingerprint) ||
    typeof record.normalizeListenerScaffolding !== "boolean" ||
    !safeTimestamp(record.createdAt)
  ) {
    throw new Error("Aiden Remote state has an invalid pending Tailscale outcome.");
  }
  return record as unknown as AidenTailscalePendingRouteOutcome;
}

export function createDefaultAidenRemoteState(
  random: (size: number) => Buffer = randomBytes,
  displayName = FALLBACK_AIDEN_REMOTE_DISPLAY_NAME,
  lanPort = AIDEN_REMOTE_PRODUCTION_LAN_PORT,
): AidenRemoteStateDocument {
  if (!Number.isInteger(lanPort) || lanPort < 1 || lanPort >= 65_535 || lanPort % 2 !== 0) {
    throw new Error("Invalid default Aiden Remote listener port.");
  }
  return {
    version: STATE_VERSION,
    instanceId: `instance_${random(24).toString("base64url")}`,
    displayName: normalizeAidenRemoteDisplayName(displayName),
    enabled: false,
    connectionMode: "lan",
    lanPort,
    lanPortCommitted: false,
    devices: [],
    approvedRoots: [],
  };
}

/**
 * Development historically inherited production's listener range. Migrate
 * only ports in that reserved range, and never rewrite custom ports or an
 * unresolved route mutation whose persisted fingerprints must remain intact.
 * Retain any previous Serve ownership target so connect/disconnect can first
 * reconcile the exact route that may still be live in the Tailscale daemon.
 */
export function normalizeAidenRemoteStateForRuntimeProfile(
  document: AidenRemoteStateDocument,
  profile: RuntimeProfileId,
): AidenRemoteStateDocument {
  if (
    profile !== "development" ||
    !isAidenRemoteReservedLanPort(document.lanPort, "production") ||
    document.tailscalePendingOutcome !== undefined
  ) {
    return document;
  }
  const migrated = structuredClone(document);
  migrated.lanPort =
    AIDEN_REMOTE_DEVELOPMENT_LAN_PORT + (document.lanPort - AIDEN_REMOTE_PRODUCTION_LAN_PORT);
  return migrated;
}

export function parseAidenRemoteStateDocument(
  value: unknown,
  legacyDisplayName = FALLBACK_AIDEN_REMOTE_DISPLAY_NAME,
): AidenRemoteStateDocument {
  const record = isRecord(value) ? value : null;
  if (
    !record ||
    !hasExactKeys(
      record,
      ["version", "instanceId", "enabled", "connectionMode", "lanPort", "devices", "approvedRoots"],
      [
        "displayName",
        "lanPortCommitted",
        "tailscaleOwnership",
        "tailscalePendingOutcome",
        "mcpServer",
      ],
    ) ||
    record.version !== STATE_VERSION ||
    !boundedString(record.instanceId, 128) ||
    typeof record.enabled !== "boolean" ||
    !["lan", "tailscale", "both"].includes(String(record.connectionMode)) ||
    !Number.isInteger(record.lanPort) ||
    Number(record.lanPort) < 1 ||
    Number(record.lanPort) > 65_535 ||
    (record.lanPortCommitted !== undefined && typeof record.lanPortCommitted !== "boolean") ||
    !Array.isArray(record.devices) ||
    record.devices.length > MAX_RETAINED_DEVICES ||
    !Array.isArray(record.approvedRoots) ||
    record.approvedRoots.length > MAX_APPROVED_ROOTS
  ) {
    throw new Error("Aiden Remote state is invalid.");
  }
  const devices = record.devices.map(parseDevice);
  const approvedRoots = record.approvedRoots.map(parseApprovedRoot);
  if (devices.some((device) => device === null)) {
    throw new Error("Aiden Remote state contains an invalid device.");
  }
  if (approvedRoots.some((root) => root === null)) {
    throw new Error("Aiden Remote state contains an invalid approved root.");
  }
  const deviceIds = new Set(devices.map((device) => device!.id));
  const lookupDigests = new Set(devices.map((device) => device!.lookupDigest));
  const rootIds = new Set(approvedRoots.map((root) => root!.id));
  if (deviceIds.size !== devices.length || lookupDigests.size !== devices.length) {
    throw new Error("Aiden Remote state contains duplicate device identity.");
  }
  if (rootIds.size !== approvedRoots.length) {
    throw new Error("Aiden Remote state contains duplicate approved-root identity.");
  }
  const tailscaleOwnership = parseOwnership(record.tailscaleOwnership);
  const tailscalePendingOutcome = parsePendingOutcome(record.tailscalePendingOutcome);
  const mcpServer = parseMcpServerSettings(record.mcpServer);
  return {
    version: STATE_VERSION,
    instanceId: record.instanceId,
    displayName:
      record.displayName === undefined
        ? defaultAidenRemoteDisplayName(legacyDisplayName)
        : normalizeAidenRemoteDisplayName(record.displayName),
    enabled: record.enabled,
    connectionMode: record.connectionMode as AidenRemoteConnectionMode,
    lanPort: Number(record.lanPort),
    lanPortCommitted:
      record.lanPortCommitted === undefined
        ? Boolean(record.enabled || devices.length > 0 || tailscaleOwnership)
        : record.lanPortCommitted,
    devices: devices as StoredAidenRemoteDevice[],
    approvedRoots: approvedRoots as AidenRemoteApprovedRoot[],
    ...(tailscaleOwnership ? { tailscaleOwnership } : {}),
    ...(tailscalePendingOutcome ? { tailscalePendingOutcome } : {}),
    ...(mcpServer ? { mcpServer } : {}),
  };
}

function parseMcpServerSettings(value: unknown): AidenMcpServerSettings | undefined {
  if (value === undefined) return undefined;
  const record = isRecord(value) ? value : null;
  if (
    !record ||
    !hasExactKeys(record, ["enabled"], ["port"]) ||
    typeof record.enabled !== "boolean" ||
    (record.port !== undefined && !isValidMcpServerPort(record.port))
  ) {
    throw new Error("Aiden Remote state contains invalid MCP server settings.");
  }
  return {
    enabled: record.enabled,
    ...(record.port === undefined ? {} : { port: record.port as number }),
  };
}

/** An unprivileged TCP port the loopback MCP listener may claim. */
export function isValidMcpServerPort(value: unknown): value is number {
  return Number.isInteger(value) && Number(value) >= 1_024 && Number(value) <= 65_535;
}

function projectAgentApp(device: StoredAidenRemoteDevice): AidenRemoteAgentAppProjection {
  return {
    id: device.id,
    name: device.name,
    access: agentAccess(device.capabilities),
    capabilities: [...device.capabilities],
    createdAt: device.createdAt,
    lastSeenAt: device.lastSeenAt,
    ...(device.revokedAt === undefined ? {} : { revokedAt: device.revokedAt }),
  };
}

function fastLookupDigest(credential: string): string {
  return createHash("sha256").update(credential).digest("base64url");
}

function decodeDigest(value: string): Buffer | null {
  try {
    const decoded = Buffer.from(value, "base64url");
    return decoded.length === 32 ? decoded : null;
  } catch {
    return null;
  }
}

function safeEqual(left: Buffer | null, right: Buffer): boolean {
  return Boolean(left && left.length === right.length && timingSafeEqual(left, right));
}

function projectDevice<T extends AidenRemoteDeviceType>(
  device: StoredAidenRemoteDevice & { type: T },
): AidenRemoteDeviceProjection & { type: T } {
  return {
    id: device.id,
    name: device.name,
    type: device.type,
    clientVersion: device.clientVersion,
    capabilities: [...device.capabilities],
    createdAt: device.createdAt,
    lastSeenAt: device.lastSeenAt,
    ...(device.revokedAt === undefined ? {} : { revokedAt: device.revokedAt }),
  };
}

function projectDeviceRead(device: StoredAidenRemoteDevice): AidenRemoteDeviceReadProjection {
  return {
    id: device.id,
    name: device.name,
    type: device.type,
    clientVersion: device.clientVersion,
    capabilities: [...device.capabilities],
    acceptsBotCapabilities: device.acceptsBotCapabilities === true,
    acceptsProgressCapabilities: device.acceptsProgressCapabilities === true,
    createdAt: device.createdAt,
    lastSeenAt: device.lastSeenAt,
    ...(device.revokedAt === undefined ? {} : { revokedAt: device.revokedAt }),
  };
}

export function defaultAidenRemoteStateDependencies(): AidenRemoteStateDependencies {
  return {
    now: Date.now,
    randomBytes,
    deriveCredentialDigest: (credential, salt) =>
      new Promise<Buffer>((resolve, reject) => {
        scrypt(
          credential,
          salt,
          32,
          { N: 32_768, r: 8, p: 1, maxmem: 64 * 1_024 * 1_024 },
          (error, derived) => {
            if (error) reject(error);
            else resolve(derived as Buffer);
          },
        );
      }),
  };
}

export class AidenRemoteStateRegistry {
  private document: AidenRemoteStateDocument | null = null;
  private mutationTail: Promise<void> = Promise.resolve();
  private readonly credentialCacheKey: Buffer;
  private readonly verifiedCredentials = new Map<
    string,
    { credentialSalt: string; credentialDigest: string; tag: Buffer }
  >();
  private readonly inFlightDerivations = new Map<string, Promise<Buffer>>();
  private readonly blockedDeviceAuthorizations = new Set<string>();
  private readonly activeDeviceAuthorizations = new Map<string, number>();
  private readonly authorizationWaiters = new Map<string, Set<() => void>>();
  private readonly pendingRevocations = new Map<string, Promise<boolean>>();

  constructor(
    private readonly storage: AidenRemoteStateStorage,
    private readonly dependencies: AidenRemoteStateDependencies = defaultAidenRemoteStateDependencies(),
    private readonly hostPolicy: AidenRemoteStateHostPolicy = {
      botCapabilitiesSupported: () => true,
    },
  ) {
    this.credentialCacheKey = dependencies.randomBytes(32);
  }

  // The document is the only device index: every lookup resolves against the
  // live document, so a stale secondary index can never fail open and admit a
  // device that the document no longer contains (or that has since been revoked).
  private setDocument(document: AidenRemoteStateDocument): void {
    this.document = document;
    const devicesById = new Map(document.devices.map((device) => [device.id, device]));
    for (const [deviceId, cached] of this.verifiedCredentials) {
      const live = devicesById.get(deviceId);
      if (
        !live ||
        live.revokedAt !== undefined ||
        this.blockedDeviceAuthorizations.has(deviceId) ||
        live.credentialSalt !== cached.credentialSalt ||
        live.credentialDigest !== cached.credentialDigest
      ) {
        this.verifiedCredentials.delete(deviceId);
      }
    }
  }

  private computeCredentialTag(
    credential: string,
    deviceId: string,
    credentialSalt: string,
    credentialDigest: string,
  ): Buffer {
    return createHmac("sha256", this.credentialCacheKey)
      .update(deviceId)
      .update("\0")
      .update(credentialSalt)
      .update("\0")
      .update(credentialDigest)
      .update("\0")
      .update(credential)
      .digest();
  }

  private cacheVerifiedCredential(device: StoredAidenRemoteDevice, credential: string): void {
    if (device.revokedAt !== undefined || this.blockedDeviceAuthorizations.has(device.id)) return;
    if (
      !this.verifiedCredentials.has(device.id) &&
      this.verifiedCredentials.size >= MAX_RETAINED_DEVICES
    ) {
      const oldestKey = this.verifiedCredentials.keys().next().value;
      if (oldestKey !== undefined) this.verifiedCredentials.delete(oldestKey);
    }
    this.verifiedCredentials.set(device.id, {
      credentialSalt: device.credentialSalt,
      credentialDigest: device.credentialDigest,
      tag: this.computeCredentialTag(
        credential,
        device.id,
        device.credentialSalt,
        device.credentialDigest,
      ),
    });
  }

  private deriveCredentialDigestCoalesced(
    credential: string,
    salt: Buffer,
    saltKey: string,
  ): Promise<Buffer> {
    const key = createHmac("sha256", this.credentialCacheKey)
      .update("derive\0")
      .update(saltKey)
      .update("\0")
      .update(credential)
      .digest("base64url");
    const existing = this.inFlightDerivations.get(key);
    if (existing) return existing;
    const pending = Promise.resolve()
      .then(() => this.dependencies.deriveCredentialDigest(credential, salt))
      .finally(() => {
        if (this.inFlightDerivations.get(key) === pending) {
          this.inFlightDerivations.delete(key);
        }
      });
    this.inFlightDerivations.set(key, pending);
    return pending;
  }

  private buildAuthenticatedDevice(
    device: StoredAidenRemoteDevice,
  ): AidenRemoteAuthenticatedDevice | null {
    const acceptsBotCapabilities =
      this.hostPolicy.botCapabilitiesSupported() && device.acceptsBotCapabilities === true;
    const capabilities = parsePersistedCapabilities(
      device.capabilities,
      acceptsBotCapabilities,
      device.acceptsProgressCapabilities === true,
      device.type,
    );
    if (!capabilities) return null;
    return {
      id: device.id,
      name: device.name,
      type: device.type,
      capabilities: new Set(capabilities),
      acceptsBotCapabilities,
      acceptsProgressCapabilities: device.acceptsProgressCapabilities === true,
      revoked: device.revokedAt !== undefined || this.blockedDeviceAuthorizations.has(device.id),
    };
  }

  private serialized<T>(operation: () => Promise<T>): Promise<T> {
    const result = this.mutationTail.then(operation, operation);
    this.mutationTail = result.then(
      () => undefined,
      () => undefined,
    );
    return result;
  }

  async initialize(): Promise<AidenRemoteStateDocument> {
    return this.serialized(async () => {
      if (this.document) return structuredClone(this.document);
      this.verifiedCredentials.clear();
      const raw = await this.storage.load();
      const loaded = parseAidenRemoteStateDocument(raw);
      const botCapabilitiesSupported = this.hostPolicy.botCapabilitiesSupported();
      const devicesNeedHostPolicyMigration =
        !botCapabilitiesSupported &&
        loaded.devices.some(
          (device) => device.acceptsBotCapabilities || device.capabilities.some(isBotCapability),
        );
      if (devicesNeedHostPolicyMigration) {
        for (const device of loaded.devices) {
          device.acceptsBotCapabilities = false;
          device.capabilities = device.capabilities.filter(
            (capability) => !isBotCapability(capability),
          );
        }
      }
      const rawRecord = isRecord(raw) ? raw : null;
      const storageNeedsSave = this.storage.needsSaveAfterLoad
        ? await this.storage.needsSaveAfterLoad()
        : rawRecord?.displayName === undefined || rawRecord?.lanPortCommitted === undefined;
      const devicesNeedVocabularyMigration =
        Array.isArray(rawRecord?.devices) &&
        rawRecord.devices.some((device) => {
          const record = isRecord(device) ? device : null;
          return (
            record !== null &&
            (!Object.prototype.hasOwnProperty.call(record, "acceptsBotCapabilities") ||
              (record.acceptsBotCapabilities !== true &&
                Array.isArray(record.capabilities) &&
                record.capabilities.some(isBotCapability)) ||
              !Object.prototype.hasOwnProperty.call(record, "acceptsProgressCapabilities") ||
              (record.acceptsProgressCapabilities !== true &&
                Array.isArray(record.capabilities) &&
                record.capabilities.some(isProgressCapability)))
          );
        });
      if (storageNeedsSave || devicesNeedVocabularyMigration || devicesNeedHostPolicyMigration) {
        await this.storage.save(loaded);
      }
      this.setDocument(loaded);
      return structuredClone(loaded);
    });
  }

  private async current(): Promise<AidenRemoteStateDocument> {
    if (!this.document) await this.initialize();
    return this.document!;
  }

  private async mutate<T>(
    operation: (draft: AidenRemoteStateDocument) => Promise<T> | T,
  ): Promise<T> {
    // Initialize before joining the mutation queue. Calling initialize from
    // inside a queued mutation would enqueue behind itself and deadlock.
    if (!this.document) await this.initialize();
    return this.serialized(async () => {
      const draft = structuredClone(await this.current());
      const result = await operation(draft);
      const validated = parseAidenRemoteStateDocument(draft);
      await this.storage.save(validated);
      this.setDocument(validated);
      return result;
    });
  }

  private async mutateIfChanged<T>(
    operation: (
      draft: AidenRemoteStateDocument,
    ) => Promise<{ changed: boolean; value: T }> | { changed: boolean; value: T },
  ): Promise<T> {
    if (!this.document) await this.initialize();
    return this.serialized(async () => {
      const draft = structuredClone(await this.current());
      const result = await operation(draft);
      if (!result.changed) return result.value;
      const validated = parseAidenRemoteStateDocument(draft);
      await this.storage.save(validated);
      this.setDocument(validated);
      return result.value;
    });
  }

  async snapshot(): Promise<AidenRemoteStateDocument> {
    await this.mutationTail;
    return structuredClone(await this.current());
  }

  /** Clone-free projection of a single device's metadata and grants. */
  async getDevice(deviceId: string): Promise<AidenRemoteDeviceReadProjection | null> {
    if (!boundedString(deviceId, 128)) return null;
    await this.mutationTail;
    const document = await this.current();
    const device = document.devices.find((candidate) => candidate.id === deviceId);
    return device ? projectDeviceRead(device) : null;
  }

  /** Clone-free live authorization projection for an already-verified device id. */
  async getAuthenticatedDevice(deviceId: string): Promise<AidenRemoteAuthenticatedDevice | null> {
    if (!boundedString(deviceId, 128)) return null;
    await this.mutationTail;
    const document = await this.current();
    const device = document.devices.find((candidate) => candidate.id === deviceId);
    return device ? this.buildAuthenticatedDevice(device) : null;
  }

  /** Clone-free projection of this host's stable instance id and display name. */
  async hostIdentity(): Promise<AidenRemoteHostIdentity> {
    await this.mutationTail;
    const document = await this.current();
    return {
      instanceId: document.instanceId,
      displayName: document.displayName,
    };
  }

  async setEnabled(enabled: boolean): Promise<void> {
    await this.mutate((draft) => {
      draft.enabled = enabled;
    });
  }

  async setConnectionMode(connectionMode: AidenRemoteConnectionMode): Promise<void> {
    if (!["lan", "tailscale", "both"].includes(connectionMode)) {
      throw new Error("Invalid Aiden Remote connection mode.");
    }
    await this.mutate((draft) => {
      draft.connectionMode = connectionMode;
    });
  }

  async setDisplayName(displayName: string): Promise<void> {
    const normalized = normalizeAidenRemoteDisplayName(displayName);
    await this.mutateIfChanged((draft) => {
      if (draft.displayName === normalized) {
        return { changed: false, value: undefined };
      }
      draft.displayName = normalized;
      return { changed: true, value: undefined };
    });
  }

  async commitLanPort(lanPort: number): Promise<void> {
    if (!Number.isInteger(lanPort) || lanPort < 1 || lanPort >= 65_535 || lanPort % 2 !== 0) {
      throw new Error("Invalid Aiden Remote listener port.");
    }
    await this.mutateIfChanged((draft) => {
      if (draft.lanPort === lanPort && draft.lanPortCommitted) {
        return { changed: false, value: undefined };
      }
      draft.lanPort = lanPort;
      draft.lanPortCommitted = true;
      return { changed: true, value: undefined };
    });
  }

  /** Paired phones, tablets and computers. Outside apps are listed by `listAgentApps`. */
  async listDevices(): Promise<
    Array<AidenRemoteDeviceProjection & { type: AidenRemotePairedDeviceType }>
  > {
    const document = await this.snapshot();
    return document.devices.filter(isAidenRemotePairedDevice).map(projectDevice);
  }

  /** Outside apps connected to the MCP server, revoked ones included. */
  async listAgentApps(): Promise<AidenRemoteAgentAppProjection[]> {
    const document = await this.snapshot();
    return document.devices.filter((device) => device.type === "agent").map(projectAgentApp);
  }

  async mcpServerSettings(): Promise<AidenMcpServerSettings> {
    const document = await this.snapshot();
    return document.mcpServer ? { ...document.mcpServer } : { enabled: false };
  }

  async setMcpServerEnabled(enabled: boolean): Promise<void> {
    if (typeof enabled !== "boolean") throw new Error("Invalid MCP server setting.");
    await this.mutateIfChanged((draft) => {
      if ((draft.mcpServer?.enabled ?? false) === enabled)
        return { changed: false, value: undefined };
      draft.mcpServer = { ...draft.mcpServer, enabled };
      return { changed: true, value: undefined };
    });
  }

  /** Keeps the port the MCP listener bound so outside apps' saved URLs stay valid. */
  async commitMcpServerPort(port: number): Promise<void> {
    if (!isValidMcpServerPort(port)) throw new Error("Invalid MCP server port.");
    await this.mutateIfChanged((draft) => {
      if (draft.mcpServer?.port === port) return { changed: false, value: undefined };
      draft.mcpServer = { enabled: draft.mcpServer?.enabled ?? false, port };
      return { changed: true, value: undefined };
    });
  }

  /**
   * Connects one outside app. Its credential is returned once and only its
   * digest is kept. The capability set comes from `access` alone.
   */
  async issueAgentApp(input: {
    name: string;
    access: AidenRemoteAgentAccess;
  }): Promise<{ credential: string; app: AidenRemoteAgentAppProjection }> {
    if (
      !boundedString(input?.name, 80) ||
      (input.access !== "read" && input.access !== "supervised")
    ) {
      throw new Error("Invalid outside app metadata.");
    }
    const { credential, device } = await this.createCredential({
      name: normalizeAidenRemoteDisplayName(input.name),
      type: "agent",
      clientVersion: AGENT_CLIENT_VERSION,
      capabilities: aidenRemoteAgentCapabilities(input.access),
      acceptsBotCapabilities: false,
      acceptsProgressCapabilities: false,
    });
    return { credential, app: projectAgentApp(device) };
  }

  async updateDeviceName(
    deviceId: string,
    name: string,
  ): Promise<AidenRemoteDeviceProjection | null> {
    if (!boundedString(deviceId, 128)) return null;
    const normalizedName = normalizeAidenRemoteDisplayName(name);
    return this.mutateIfChanged((draft) => {
      const device = draft.devices.find((candidate) => candidate.id === deviceId);
      if (!device || device.revokedAt !== undefined) {
        return { changed: false, value: null };
      }
      if (device.name === normalizedName) {
        return { changed: false, value: projectDevice(device) };
      }
      device.name = normalizedName;
      return { changed: true, value: projectDevice(device) };
    });
  }

  /**
   * Additive post-pairing capability negotiation. Only members of the
   * progress, simulator and host vocabularies are upgradable (the latter two
   * on desktops only); legacy and Bot grants remain pairing-bound. Negotiating any progress capability marks the device as
   * progress-aware so new projections may be delivered to it.
   */
  async upgradeDeviceCapabilities(
    deviceId: string,
    accepts: readonly string[],
  ): Promise<AidenRemoteDeviceProjection | null> {
    if (
      !boundedString(deviceId, 128) ||
      !Array.isArray(accepts) ||
      accepts.length < 1 ||
      accepts.length > AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES.length ||
      new Set(accepts).size !== accepts.length ||
      accepts.some(
        (capability) =>
          !isProgressCapability(capability) &&
          !isSimulatorCapability(capability) &&
          !isMobileSimulatorCapability(capability) &&
          !isHostCapability(capability) &&
          !isOptInCapability(capability),
      )
    ) {
      return null;
    }
    return this.mutateIfChanged((draft) => {
      const device = draft.devices.find((candidate) => candidate.id === deviceId);
      if (!device || device.revokedAt !== undefined || device.type === "agent") {
        return { changed: false, value: null };
      }
      // Callers check the device type first; a phone can never be granted
      // simulator control or the host feed, only the phone-scoped run subset.
      if (
        (accepts.some(isSimulatorCapability) && !mayHoldSimulatorCapabilities(device.type)) ||
        (accepts.some(isMobileSimulatorCapability) &&
          !mayHoldMobileSimulatorCapabilities(device.type)) ||
        accepts.some(
          (capability) =>
            isHostCapability(capability) && !mayHoldHostCapability(device.type, capability),
        )
      ) {
        return { changed: false, value: null };
      }
      const granted = new Set(device.capabilities);
      const additions = accepts.filter(
        (capability): capability is AidenRemoteCapability =>
          (isProgressCapability(capability) ||
            isSimulatorCapability(capability) ||
            isMobileSimulatorCapability(capability) ||
            isHostCapability(capability) ||
            isOptInCapability(capability)) &&
          !granted.has(capability as AidenRemoteCapability),
      );
      const acceptsProgress = accepts.some(isProgressCapability);
      if (additions.length === 0 && (!acceptsProgress || device.acceptsProgressCapabilities)) {
        return { changed: false, value: projectDevice(device) };
      }
      for (const capability of additions) {
        device.capabilities.push(capability);
      }
      if (acceptsProgress) device.acceptsProgressCapabilities = true;
      return { changed: true, value: projectDevice(device) };
    });
  }

  async setDevicePush(
    deviceId: string,
    push: AidenRemotePushRegistration,
  ): Promise<StoredAidenRemotePush> {
    if (!boundedString(deviceId, 128)) {
      throw new AidenRemoteServiceError("invalid_request", "Invalid device id.", 400);
    }
    const validated = parseAidenRemotePushRegistration(push);
    const updatedAt = new Date(this.dependencies.now()).toISOString();
    const stored: StoredAidenRemotePush = { ...validated, updatedAt };
    const result = await this.mutate((draft) => {
      const device = draft.devices.find((candidate) => candidate.id === deviceId);
      if (
        !device ||
        device.revokedAt !== undefined ||
        device.type === "agent" ||
        device.type === "mac" ||
        device.type === "linux"
      ) {
        return null;
      }
      device.push = stored;
      return stored;
    });
    if (!result) {
      throw new AidenRemoteServiceError(
        "capability_denied",
        "Push alerts are only available to active paired phones.",
        403,
      );
    }
    return structuredClone(result);
  }

  async clearDevicePush(deviceId: string, expectedToken?: string): Promise<boolean> {
    if (!boundedString(deviceId, 128)) return false;
    return this.mutateIfChanged((draft) => {
      const device = draft.devices.find((candidate) => candidate.id === deviceId);
      if (!device || device.push === undefined) return { changed: false, value: false };
      if (expectedToken !== undefined && device.push.token !== expectedToken) {
        return { changed: false, value: false };
      }
      delete device.push;
      return { changed: true, value: true };
    });
  }

  async listPushDevices(): Promise<
    Array<{
      deviceId: string;
      capabilities: readonly AidenRemoteCapability[];
      push: StoredAidenRemotePush;
    }>
  > {
    const document = await this.current();
    return document.devices
      .filter(
        (device): device is StoredAidenRemoteDevice & { push: StoredAidenRemotePush } =>
          device.revokedAt === undefined &&
          device.type !== "agent" &&
          device.type !== "mac" &&
          device.type !== "linux" &&
          device.push !== undefined,
      )
      .map((device) => ({
        deviceId: device.id,
        capabilities: [...device.capabilities],
        push: structuredClone(device.push),
      }));
  }

  async issueDevice(input: {
    name: string;
    type: AidenRemoteDeviceType;
    clientVersion: string;
    capabilities?: readonly AidenRemoteCapability[];
    acceptsBotCapabilities?: boolean;
    acceptsProgressCapabilities?: boolean;
    authorizeCommit?: () => boolean;
  }): Promise<AidenRemoteIssuedCredential> {
    if (
      !boundedString(input.name, 80) ||
      // Outside apps are connected through `issueAgentApp`, never paired.
      !isPairedDeviceType(input.type) ||
      !boundedString(input.clientVersion, 40) ||
      (input.acceptsBotCapabilities !== undefined &&
        typeof input.acceptsBotCapabilities !== "boolean") ||
      (input.acceptsProgressCapabilities !== undefined &&
        typeof input.acceptsProgressCapabilities !== "boolean")
    ) {
      throw new Error("Invalid pairing device metadata.");
    }
    const capabilities = parseCapabilities(input.capabilities ?? AIDEN_REMOTE_LEGACY_CAPABILITIES);
    if (
      !capabilities ||
      (input.acceptsBotCapabilities !== true && capabilities.some(isBotCapability)) ||
      (input.acceptsProgressCapabilities !== true && capabilities.some(isProgressCapability)) ||
      (!mayHoldSimulatorCapabilities(input.type) &&
        (capabilities.some(isSimulatorCapability) || capabilities.some(isHostCapability))) ||
      // The phone simulator grant is negotiated after pairing, never issued by it.
      capabilities.some(isMobileSimulatorCapability) ||
      (!this.hostPolicy.botCapabilitiesSupported() &&
        (input.acceptsBotCapabilities === true || capabilities.some(isBotCapability)))
    ) {
      throw new Error("Invalid device capabilities.");
    }
    const issued = await this.createCredential({
      name: input.name,
      type: input.type,
      clientVersion: input.clientVersion,
      capabilities,
      acceptsBotCapabilities: input.acceptsBotCapabilities === true,
      acceptsProgressCapabilities: input.acceptsProgressCapabilities === true,
      ...(input.authorizeCommit ? { authorizeCommit: input.authorizeCommit } : {}),
    });
    return { credential: issued.credential, device: projectDevice(issued.device) };
  }

  private async createCredential(input: {
    name: string;
    type: AidenRemoteDeviceType;
    clientVersion: string;
    capabilities: AidenRemoteCapability[];
    acceptsBotCapabilities: boolean;
    acceptsProgressCapabilities: boolean;
    authorizeCommit?: () => boolean;
  }): Promise<{ credential: string; device: StoredAidenRemoteDevice }> {
    const capabilities = input.capabilities;
    const credential = this.dependencies.randomBytes(32).toString("base64url");
    const salt = this.dependencies.randomBytes(32);
    const credentialDigest = await this.dependencies.deriveCredentialDigest(credential, salt);
    if (credentialDigest.length !== 32) {
      throw new Error("Aiden Remote credential derivation failed.");
    }
    const now = this.dependencies.now();
    const device: StoredAidenRemoteDevice = {
      id: `device_${this.dependencies.randomBytes(24).toString("base64url")}`,
      name: input.name,
      type: input.type,
      clientVersion: input.clientVersion,
      lookupDigest: fastLookupDigest(credential),
      credentialSalt: salt.toString("base64url"),
      credentialDigest: credentialDigest.toString("base64url"),
      capabilities,
      acceptsBotCapabilities: input.acceptsBotCapabilities,
      acceptsProgressCapabilities: input.acceptsProgressCapabilities,
      createdAt: now,
      // Credential issuance is not proof that the client persisted the
      // credential and successfully authenticated back to this Mac.
      lastSeenAt: 0,
    };
    await this.mutate((draft) => {
      if (input.authorizeCommit && !input.authorizeCommit()) {
        throw new AidenRemoteServiceError(
          "pairing_closed",
          "This pairing window was closed before the device was created.",
          403,
        );
      }
      // Paired devices and outside apps have separate quotas, so connecting
      // apps can never crowd out a phone.
      const agent = input.type === "agent";
      const active = draft.devices.filter(
        (entry) => entry.revokedAt === undefined && (entry.type === "agent") === agent,
      ).length;
      if (active >= (agent ? MAX_AIDEN_REMOTE_AGENT_APPS : MAX_DEVICES)) {
        throw new Error(
          agent ? "Aiden outside app capacity reached." : "Aiden Remote device capacity reached.",
        );
      }
      if (draft.devices.length >= MAX_RETAINED_DEVICES) {
        const revokedIndex = draft.devices.findIndex((entry) => entry.revokedAt !== undefined);
        if (revokedIndex < 0) throw new Error("Aiden Remote device capacity reached.");
        draft.devices.splice(revokedIndex, 1);
      }
      draft.devices.push(device);
    });
    return { credential, device };
  }

  async authenticate(credential: string): Promise<AidenRemoteAuthenticatedDevice | null> {
    if (!digestString(credential)) return null;
    await this.mutationTail;
    const document = await this.current();
    const lookupDigest = fastLookupDigest(credential);
    const device = document.devices.find((candidate) => candidate.lookupDigest === lookupDigest);
    if (!device) return null;

    const cached = this.verifiedCredentials.get(device.id);
    let verifiedFromCache = false;
    if (
      cached &&
      cached.credentialSalt === device.credentialSalt &&
      cached.credentialDigest === device.credentialDigest &&
      device.revokedAt === undefined &&
      !this.blockedDeviceAuthorizations.has(device.id)
    ) {
      const expectedTag = this.computeCredentialTag(
        credential,
        device.id,
        device.credentialSalt,
        device.credentialDigest,
      );
      verifiedFromCache = safeEqual(cached.tag, expectedTag);
    }

    if (!verifiedFromCache) {
      const salt = decodeDigest(device.credentialSalt);
      const stored = decodeDigest(device.credentialDigest);
      if (!salt || !stored) return null;
      const actual = await this.deriveCredentialDigestCoalesced(
        credential,
        salt,
        device.credentialSalt,
      );
      if (!safeEqual(stored, actual)) return null;
      // Wait for any revocation or mutation that raced the cold derivation.
      await this.mutationTail;
    }

    const liveDocument = await this.current();
    const live = liveDocument.devices.find((candidate) => candidate.id === device.id);
    if (
      !live ||
      live.credentialSalt !== device.credentialSalt ||
      live.credentialDigest !== device.credentialDigest
    ) {
      return null;
    }

    const now = this.dependencies.now();
    const needsLastSeenPersist =
      live.revokedAt === undefined &&
      !this.blockedDeviceAuthorizations.has(live.id) &&
      (live.lastSeenAt === 0 || now - live.lastSeenAt >= LAST_SEEN_WRITE_INTERVAL_MS);

    let authenticated: AidenRemoteAuthenticatedDevice | null;
    if (needsLastSeenPersist) {
      authenticated = await this.mutateIfChanged((draft) => {
        // Re-resolve inside the mutation queue. Revocation or retention may have
        // changed while the credential was being verified or waiting to persist.
        const current = draft.devices.find((candidate) => candidate.id === device.id);
        if (
          !current ||
          current.credentialSalt !== device.credentialSalt ||
          current.credentialDigest !== device.credentialDigest
        ) {
          return { changed: false, value: null };
        }
        const projected = this.buildAuthenticatedDevice(current);
        if (!projected) return { changed: false, value: null };
        const shouldPersistLastSeen =
          !projected.revoked &&
          (current.lastSeenAt === 0 || now - current.lastSeenAt >= LAST_SEEN_WRITE_INTERVAL_MS);
        if (shouldPersistLastSeen) current.lastSeenAt = now;
        return { changed: shouldPersistLastSeen, value: projected };
      });
    } else {
      authenticated = this.buildAuthenticatedDevice(live);
    }

    if (!authenticated) return null;
    if (!verifiedFromCache && !authenticated.revoked) {
      const latestDocument = await this.current();
      const latest = latestDocument.devices.find((candidate) => candidate.id === device.id);
      if (
        latest &&
        latest.credentialSalt === device.credentialSalt &&
        latest.credentialDigest === device.credentialDigest
      ) {
        this.cacheVerifiedCredential(latest, credential);
      }
    }
    return authenticated;
  }

  acquireDeviceAuthorization(deviceId: string, tracksMutationDrain = true): () => void {
    if (this.blockedDeviceAuthorizations.has(deviceId)) {
      throw new AidenRemoteServiceError(
        "credential_revoked",
        "This device was revoked in Aiden Settings.",
        403,
      );
    }
    if (tracksMutationDrain) {
      this.activeDeviceAuthorizations.set(
        deviceId,
        (this.activeDeviceAuthorizations.get(deviceId) ?? 0) + 1,
      );
    }
    let released = false;
    return () => {
      if (released) return;
      released = true;
      if (!tracksMutationDrain) return;
      const remaining = (this.activeDeviceAuthorizations.get(deviceId) ?? 1) - 1;
      if (remaining > 0) {
        this.activeDeviceAuthorizations.set(deviceId, remaining);
        return;
      }
      this.activeDeviceAuthorizations.delete(deviceId);
      const waiters = this.authorizationWaiters.get(deviceId);
      this.authorizationWaiters.delete(deviceId);
      for (const resolve of waiters ?? []) resolve();
    };
  }

  private waitForDeviceAuthorizations(deviceId: string): Promise<void> {
    if ((this.activeDeviceAuthorizations.get(deviceId) ?? 0) === 0) {
      return Promise.resolve();
    }
    return new Promise((resolve) => {
      const waiters = this.authorizationWaiters.get(deviceId) ?? new Set<() => void>();
      waiters.add(resolve);
      this.authorizationWaiters.set(deviceId, waiters);
    });
  }

  async revokeDevice(deviceId: string): Promise<boolean> {
    if (!boundedString(deviceId, 128)) return false;
    const inFlight = this.pendingRevocations.get(deviceId);
    if (inFlight) return inFlight;
    const pending = (async () => {
      this.blockedDeviceAuthorizations.add(deviceId);
      this.verifiedCredentials.delete(deviceId);
      let status: "revoked" | "already_revoked" | "missing";
      try {
        status = await this.mutate((draft) => {
          const device = draft.devices.find((candidate) => candidate.id === deviceId);
          if (!device) return "missing" as const;
          if (device.revokedAt !== undefined) return "already_revoked" as const;
          device.revokedAt = this.dependencies.now();
          delete device.push;
          return "revoked" as const;
        });
      } catch (error) {
        this.blockedDeviceAuthorizations.delete(deviceId);
        throw error;
      }
      if (status === "missing") this.blockedDeviceAuthorizations.delete(deviceId);
      // Revocation is durable before waiting for already-admitted mutations.
      // A stalled application operation may delay cleanup, but it can never
      // make the credential valid again after a restart.
      if (status !== "missing") await this.waitForDeviceAuthorizations(deviceId);
      return status === "revoked";
    })();
    this.pendingRevocations.set(deviceId, pending);
    try {
      return await pending;
    } finally {
      if (this.pendingRevocations.get(deviceId) === pending) {
        this.pendingRevocations.delete(deviceId);
      }
    }
  }

  async beginTailscalePendingOutcome(outcome: AidenTailscalePendingRouteOutcome): Promise<void> {
    const validated = parsePendingOutcome(outcome);
    if (!validated) throw new Error("Invalid pending Tailscale outcome.");
    await this.mutate((draft) => {
      if (draft.tailscalePendingOutcome) {
        throw new Error("tailscale_reconciliation_required");
      }
      draft.tailscalePendingOutcome = validated;
    });
  }

  async clearTailscalePendingOutcome(): Promise<void> {
    await this.mutate((draft) => {
      delete draft.tailscalePendingOutcome;
    });
  }

  async commitTailscaleOutcome(ownership: AidenTailscaleOwnership | undefined): Promise<void> {
    await this.mutate((draft) => {
      if (ownership) draft.tailscaleOwnership = ownership;
      else delete draft.tailscaleOwnership;
      delete draft.tailscalePendingOutcome;
    });
  }

  async addApprovedRoot(
    root: AidenRemoteApprovedRoot,
    assertCurrent: () => void = () => {},
  ): Promise<void> {
    if (!parseApprovedRoot(root)) throw new Error("Invalid approved root.");
    await this.mutate((draft) => {
      assertCurrent();
      if (draft.approvedRoots.length >= MAX_APPROVED_ROOTS) {
        throw new Error("Aiden Remote approved-root capacity reached.");
      }
      if (draft.approvedRoots.some((candidate) => candidate.id === root.id)) {
        throw new Error("This approved root already exists.");
      }
      if (
        draft.approvedRoots.some((candidate) => {
          // An explicit phone approval may overlap a separate hidden Bot root.
          // Keep exact paths unique and keep Bot-created roots from widening scope.
          if (!root.botsOnly && candidate.botsOnly && candidate.folderPath !== root.folderPath)
            return false;
          const a = path.relative(candidate.folderPath, root.folderPath),
            b = path.relative(root.folderPath, candidate.folderPath);
          const contains = (relative: string) =>
            relative === "" ||
            (relative !== ".." &&
              !relative.startsWith(`..${path.sep}`) &&
              !path.isAbsolute(relative));
          return contains(a) || contains(b);
        })
      )
        throw new Error("This folder would overlap an existing approved root.");
      draft.approvedRoots.push(root);
    });
  }

  async approveRootForPhones(rootId: string): Promise<AidenRemoteApprovedRoot> {
    return this.mutate((draft) => {
      const root = draft.approvedRoots.find((entry) => entry.id === rootId);
      if (!root) throw new Error("This approved root is no longer available.");
      delete root.botsOnly;
      delete root.botGrantOperationId;
      return structuredClone(root);
    });
  }

  async removeApprovedRoot(rootId: string, ownedBy?: string): Promise<boolean> {
    if (!boundedString(rootId, 128)) return false;
    return this.mutate((draft) => {
      const index = draft.approvedRoots.findIndex((root) => root.id === rootId);
      if (index < 0) return false;
      if (
        ownedBy !== undefined &&
        (draft.approvedRoots[index]!.botGrantOperationId !== ownedBy ||
          !draft.approvedRoots[index]!.botsOnly)
      )
        return false;
      draft.approvedRoots.splice(index, 1);
      return true;
    });
  }
}
