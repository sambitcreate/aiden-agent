import {
  REMOTE_PRIVATE_BOT_WIRE_KEYS,
  normalizePrivateWireKey,
  AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS,
} from "../../shared/private-wire-keys.js";
import { isRecord, hasExactKeys } from "../../shared/guards.js";
import { isValidJsonString, scanStrictJson } from "../../shared/strict-json.js";
import { withoutBotHandoffControls } from "../../../renderer/shared/bot-handoffs.js";
import {
  AIDEN_REMOTE_PRIVATE_CHILD_PROJECTION_BASES,
  AIDEN_REMOTE_PRIVATE_CHILD_PROJECTION_PARTS,
  AIDEN_REMOTE_PRIVATE_CHAT_SUMMARY_KEYS,
  AIDEN_REMOTE_MAX_JSON_NESTING_DEPTH,
  AIDEN_REMOTE_MAX_JSON_OBJECT_KEYS,
  AIDEN_REMOTE_CAPABILITIES,
  AIDEN_REMOTE_BOT_AVATAR_COLOR_VALUES,
  AIDEN_REMOTE_MAX_ENDPOINT_PORT,
  AIDEN_REMOTE_MAX_ENDPOINT_UTF8_BYTES,
  AIDEN_REMOTE_BASE_PATH,
} from "./revisions.js";
import {
  type AidenRemoteCapability,
  type AidenRemoteEventType,
  type AidenRemoteBotSemanticAvatar,
  type AidenRemoteBotAvatarAsset,
  type AidenRemoteBotAvatarView,
  type AidenRemoteBotConversationItem,
  type AidenRemoteBotConversationItemBase,
} from "./types.js";

export function isPrivateBotWireKey(key: string): boolean {
  return REMOTE_PRIVATE_BOT_WIRE_KEYS.has(normalizePrivateWireKey(key));
}

function isPrivateChildProjectionKey(key: string): boolean {
  const normalized = normalizePrivateWireKey(key);
  // A subagent run is never a public mobile resource. Reject all of its
  // obvious flattened variants without turning generic "agent" substrings
  // into a privacy signal.
  if (normalized.startsWith("subagentrun")) return true;
  for (const base of AIDEN_REMOTE_PRIVATE_CHILD_PROJECTION_BASES) {
    if (normalized === base) return true;
    if (!normalized.startsWith(base)) continue;
    const remainder = normalized.slice(base.length);
    const reachable = new Set([0]);
    for (let offset = 0; offset < remainder.length; offset += 1) {
      if (!reachable.has(offset)) continue;
      for (const part of AIDEN_REMOTE_PRIVATE_CHILD_PROJECTION_PARTS) {
        if (remainder.startsWith(part, offset)) {
          reachable.add(offset + part.length);
        }
      }
    }
    if (reachable.has(remainder.length)) return true;
  }
  return false;
}

export function walkJsonEntries(
  value: unknown,
  visit: (key: string, path: readonly string[]) => void,
  path: readonly string[] = [],
): void {
  if (Array.isArray(value)) {
    for (const entry of value) walkJsonEntries(entry, visit, [...path, "[]"]);
    return;
  }
  if (!isRecord(value)) return;
  for (const [key, child] of Object.entries(value)) {
    const childPath = [...path, key];
    visit(key, childPath);
    walkJsonEntries(child, visit, childPath);
  }
}

export function assertNoPrivateChildProjectionFields(value: unknown, label: string): void {
  walkJsonEntries(value, (key, childPath) => {
    if (isPrivateChildProjectionKey(key)) {
      throw new Error(`${label} contains private child field ${childPath.join(".")}.`);
    }
  });
}

export function assertNoPrivateSummaryProjectionFields(value: unknown, label: string): void {
  walkJsonEntries(value, (key, childPath) => {
    if (
      AIDEN_REMOTE_PRIVATE_CHAT_SUMMARY_KEYS.has(normalizePrivateWireKey(key)) ||
      isPrivateBotWireKey(key) ||
      isPrivateChildProjectionKey(key)
    ) {
      throw new Error(`${label} contains private field ${childPath.join(".")}.`);
    }
  });
}

function assertAidenRemoteJsonValue(value: unknown, location: string): void {
  let objectKeyCount = 0;
  const activeObjects = new WeakSet<object>();

  function fail(message: string): never {
    throw new Error(`Invalid Aiden Remote JSON value at ${location}: ${message}`);
  }

  function visit(current: unknown, depth: number, currentLocation: string): void {
    if (depth > AIDEN_REMOTE_MAX_JSON_NESTING_DEPTH) {
      fail(`maximum nesting depth is ${AIDEN_REMOTE_MAX_JSON_NESTING_DEPTH}.`);
    }
    if (current === null) return;
    if (typeof current === "string") {
      if (!isValidJsonString(current)) fail("strings must not contain unpaired UTF-16 surrogates.");
      return;
    }
    if (typeof current === "boolean") return;
    if (typeof current === "number") {
      if (!Number.isFinite(current)) fail("numbers must be finite.");
      return;
    }
    if (typeof current !== "object") {
      fail("value must be a JSON-compatible primitive, array, or plain object.");
    }

    if (activeObjects.has(current)) fail("cycles are not supported.");
    activeObjects.add(current);

    try {
      if (Array.isArray(current)) {
        const ownKeys = Reflect.ownKeys(current);
        const arrayIndexes = new Set<number>();
        for (const ownKey of ownKeys) {
          if (ownKey === "length") {
            const descriptor = Object.getOwnPropertyDescriptor(current, ownKey);
            if (
              !descriptor ||
              descriptor.enumerable ||
              !Object.prototype.hasOwnProperty.call(descriptor, "value") ||
              descriptor.value !== current.length
            ) {
              fail("arrays must have the standard length property.");
            }
            continue;
          }
          if (typeof ownKey !== "string") fail("symbol array properties are not supported.");
          const descriptor = Object.getOwnPropertyDescriptor(current, ownKey);
          const index = Number(ownKey);
          if (
            !descriptor ||
            !descriptor.enumerable ||
            !Object.prototype.hasOwnProperty.call(descriptor, "value") ||
            !Number.isSafeInteger(index) ||
            index < 0 ||
            index >= current.length ||
            String(index) !== ownKey ||
            arrayIndexes.has(index)
          ) {
            fail("arrays must contain only dense numeric JSON elements.");
          }
          arrayIndexes.add(index);
        }
        if (arrayIndexes.size !== current.length) {
          fail("arrays must contain only dense numeric JSON elements.");
        }
        for (let index = 0; index < current.length; index += 1) {
          visit(current[index], depth + 1, `${currentLocation}[${index}]`);
        }
        return;
      }

      const prototype = Object.getPrototypeOf(current);
      if (prototype !== Object.prototype && prototype !== null) {
        fail("objects must use the plain JSON object prototype.");
      }
      const ownKeys = Reflect.ownKeys(current);
      const objectEntries: Array<[string, unknown]> = [];
      for (const ownKey of ownKeys) {
        if (typeof ownKey !== "string") fail("symbol object properties are not supported.");
        const descriptor = Object.getOwnPropertyDescriptor(current, ownKey);
        if (
          !descriptor ||
          !descriptor.enumerable ||
          !Object.prototype.hasOwnProperty.call(descriptor, "value")
        ) {
          fail(`object property ${ownKey} must be an enumerable data property.`);
        }
        if (!isValidJsonString(ownKey))
          fail("object keys must not contain unpaired UTF-16 surrogates.");
        if (AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS.has(ownKey)) {
          throw new Error(`Forbidden Aiden Remote wire key ${ownKey} at ${currentLocation}.`);
        }
        objectKeyCount += 1;
        if (objectKeyCount > AIDEN_REMOTE_MAX_JSON_OBJECT_KEYS) {
          fail(`maximum object-key count is ${AIDEN_REMOTE_MAX_JSON_OBJECT_KEYS}.`);
        }
        objectEntries.push([ownKey, descriptor.value]);
      }
      for (const [key, child] of objectEntries) {
        visit(child, depth + 1, `${currentLocation}.${key}`);
      }
    } finally {
      activeObjects.delete(current);
    }
  }

  visit(value, 0, location);
}

export function requiredString(
  record: Record<string, unknown>,
  key: string,
  allowEmpty = false,
): string {
  const value = record[key];
  if (typeof value !== "string" || (!allowEmpty && value.length === 0)) {
    throw new Error(
      `Aiden Remote fixture field ${key} must be a ${allowEmpty ? "" : "non-empty "}string.`,
    );
  }
  return value;
}

export function requiredInteger(record: Record<string, unknown>, key: string): number {
  const value = record[key];
  if (!Number.isSafeInteger(value)) {
    throw new Error(`Aiden Remote fixture field ${key} must be a safe integer.`);
  }
  return value as number;
}

export function parseCapabilityList(value: unknown, label: string): AidenRemoteCapability[] {
  if (!Array.isArray(value) || value.length > AIDEN_REMOTE_CAPABILITIES.length) {
    throw new Error(`${label} capabilities must be an array.`);
  }
  const capabilities = value.map((entry) => {
    if (
      typeof entry !== "string" ||
      !(AIDEN_REMOTE_CAPABILITIES as readonly string[]).includes(entry)
    ) {
      throw new Error(`Unknown ${label} capability ${String(entry)}.`);
    }
    return entry as AidenRemoteCapability;
  });
  if (new Set(capabilities).size !== capabilities.length) {
    throw new Error(`${label} capabilities must be unique.`);
  }
  if (capabilities.includes("bot:write") && !capabilities.includes("bot:read")) {
    throw new Error(`${label} bot:write capability requires bot:read.`);
  }
  return capabilities;
}

export function characterLength(value: string): number {
  let length = 0;
  for (const _character of value) length += 1;
  return length;
}

export function assertNoForbiddenWireKeys(value: unknown, location = "fixture"): void {
  assertAidenRemoteJsonValue(value, location);
}

export const EVENT_PAYLOAD_KEYS: Record<AidenRemoteEventType, readonly string[]> = {
  snapshot: ["chatId", "turnId", "nextSequence"],
  status: ["state"],
  text_delta: ["text"],
  reasoning_delta: ["text"],
  tool_started: ["toolId", "name"],
  tool_finished: ["toolId", "status"],
  timeline: ["timeline"],
  approval_required: ["approvalId", "summary", "expiresAt"],
  question_required: ["promptId", "questions", "expiresAt"],
  task_update: [],
  agents_update: [],
  app_controls_changed: ["revision"],
  done: ["messageId"],
  error: ["code", "message"],
  cancelled: ["source"],
  heartbeat: [],
};

export const TERMINAL_EVENT_TYPES = new Set<AidenRemoteEventType>(["done", "error", "cancelled"]);

export function assertExactKeys(
  record: Record<string, unknown>,
  allowed: readonly string[],
  label: string,
): void {
  if (!hasExactKeys(record, [], allowed)) {
    const key = Object.keys(record).find((candidate) => !allowed.includes(candidate))!;
    throw new Error(`${label} contains unsupported field ${key}.`);
  }
}

export function assertBoundedString(
  record: Record<string, unknown>,
  key: string,
  maxLength: number,
  allowEmpty = false,
): string {
  const value = requiredString(record, key, allowEmpty);
  if (characterLength(value) > maxLength)
    throw new Error(`Aiden Remote field ${key} exceeds ${maxLength} characters.`);
  return value;
}

function parseStrictRfc3339Parts(
  value: string,
  label: string,
): { epochSecond: number; fractionDigits: string; milliseconds: number } {
  const match =
    /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(\.\d+)?(Z|[+-]\d{2}:\d{2})$/u.exec(value);
  if (!match) throw new Error(`${label} must be a strict RFC 3339 date-time.`);

  const year = Number(match[1]);
  const month = Number(match[2]);
  const day = Number(match[3]);
  const hour = Number(match[4]);
  const minute = Number(match[5]);
  const second = Number(match[6]);
  const fraction = match[7] ?? "";
  const offset = match[8]!;
  const leapYear = year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0);
  const daysInMonth = [31, leapYear ? 29 : 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][month - 1];
  if (
    !Number.isInteger(daysInMonth) ||
    day < 1 ||
    day > daysInMonth ||
    hour > 23 ||
    minute > 59 ||
    second > 59
  ) {
    throw new Error(`${label} must be a valid strict RFC 3339 date-time.`);
  }

  const offsetHours = offset === "Z" ? 0 : Number(offset.slice(1, 3));
  const offsetMinutes = offset === "Z" ? 0 : Number(offset.slice(4, 6));
  if (offsetHours > 23 || offsetMinutes > 59) {
    throw new Error(`${label} must have a valid RFC 3339 UTC offset.`);
  }
  const fractionDigits = fraction.slice(1);
  const millisecondsWithinSecond = Number(fractionDigits.padEnd(3, "0").slice(0, 3) || "0");
  const date = new Date(Date.UTC(2000, month - 1, day, hour, minute, second, 0));
  date.setUTCFullYear(year);
  const signedOffsetMinutes =
    offset === "Z" ? 0 : (offset[0] === "+" ? 1 : -1) * (offsetHours * 60 + offsetMinutes);
  const wholeSecondMilliseconds = date.getTime() - signedOffsetMinutes * 60_000;
  return {
    epochSecond: wholeSecondMilliseconds / 1_000,
    fractionDigits,
    milliseconds: wholeSecondMilliseconds + millisecondsWithinSecond,
  };
}

export function parseStrictRfc3339(value: string, label: string): number {
  return parseStrictRfc3339Parts(value, label).milliseconds;
}

export function compareStrictRfc3339(
  left: string,
  leftLabel: string,
  right: string,
  rightLabel: string,
): number {
  const leftValue = parseStrictRfc3339Parts(left, leftLabel);
  const rightValue = parseStrictRfc3339Parts(right, rightLabel);
  if (leftValue.epochSecond !== rightValue.epochSecond) {
    return leftValue.epochSecond < rightValue.epochSecond ? -1 : 1;
  }
  const fractionLength = Math.max(
    leftValue.fractionDigits.length,
    rightValue.fractionDigits.length,
  );
  const leftFraction = leftValue.fractionDigits.padEnd(fractionLength, "0");
  const rightFraction = rightValue.fractionDigits.padEnd(fractionLength, "0");
  return leftFraction < rightFraction ? -1 : leftFraction > rightFraction ? 1 : 0;
}

export const AIDEN_REMOTE_BOT_MAX_AVATAR_BYTES = 4 * 1_048_576;

export const AIDEN_REMOTE_BOT_ID = /^[A-Za-z0-9._:-]+$/u;

const AIDEN_REMOTE_BOT_AVATAR_SHAPES = [
  "wisp",
  "orb",
  "drop",
  "hex",
  "cloud",
  "peak",
  "squircle",
  "capsule",
] as const;

const AIDEN_REMOTE_BOT_AVATAR_COLORS = AIDEN_REMOTE_BOT_AVATAR_COLOR_VALUES;

export function hasOwn(record: Record<string, unknown>, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(record, key);
}

export function boundedText(
  value: unknown,
  label: string,
  maximum: number,
  allowEmpty = false,
): string {
  if (
    typeof value !== "string" ||
    (!allowEmpty && value.length === 0) ||
    !isValidJsonString(value) ||
    characterLength(value) > maximum
  ) {
    throw new Error(`${label} must be ${allowEmpty ? "at most" : "1–"} ${maximum} characters.`);
  }
  return value;
}

export function boundedBotId(value: unknown, label: string): string {
  const id = boundedText(value, label, 160);
  if (!AIDEN_REMOTE_BOT_ID.test(id)) {
    throw new Error(`${label} must use the canonical Bot identifier grammar.`);
  }
  return id;
}

export function boundedRevision(value: unknown, label: string): string {
  return boundedText(value, label, 128);
}

export function enumMember<const Values extends readonly string[]>(
  value: unknown,
  values: Values,
  label: string,
): Values[number] {
  if (typeof value !== "string" || !(values as readonly string[]).includes(value)) {
    throw new Error(`${label} is invalid.`);
  }
  return value as Values[number];
}

export function requiredBooleanValue(value: unknown, label: string): boolean {
  if (typeof value !== "boolean") throw new Error(`${label} must be boolean.`);
  return value;
}

export function boundedIntegerValue(
  value: unknown,
  label: string,
  minimum: number,
  maximum: number,
): number {
  if (!Number.isSafeInteger(value) || Number(value) < minimum || Number(value) > maximum) {
    throw new Error(`${label} must be an integer from ${minimum} through ${maximum}.`);
  }
  return Number(value);
}

export function dateTimeValue(value: unknown, label: string): string {
  const timestamp = boundedText(value, label, 80);
  parseStrictRfc3339(timestamp, label);
  return timestamp;
}

export function parseBotSemanticAvatar(
  value: unknown,
  exactRequest: boolean,
): AidenRemoteBotSemanticAvatar {
  if (!isRecord(value)) throw new Error("Bot semantic avatar is invalid.");
  if (exactRequest) {
    // `eyes` and `detail` are retired (contract revision 25): accepted from
    // older senders and ignored.
    assertExactKeys(value, ["version", "shape", "color", "eyes", "detail"], "Bot semantic avatar");
  }
  for (const retired of ["eyes", "detail"] as const) {
    if (hasOwn(value, retired)) boundedText(value[retired], `Bot avatar ${retired}`, 32);
  }
  if (value.version !== 1) throw new Error("Bot semantic avatar version must be 1.");
  return {
    version: 1,
    shape: enumMember(value.shape, AIDEN_REMOTE_BOT_AVATAR_SHAPES, "Bot avatar shape"),
    color: enumMember(value.color, AIDEN_REMOTE_BOT_AVATAR_COLORS, "Bot avatar color"),
  };
}

export function parseBotAvatarAsset(value: unknown): AidenRemoteBotAvatarAsset {
  if (!isRecord(value)) throw new Error("Bot avatar asset metadata must be an object.");
  if (value.width !== 512 || value.height !== 512) {
    throw new Error("Canonical Bot avatars must be 512 × 512 pixels.");
  }
  return {
    assetRevision: (() => {
      const revision = boundedRevision(value.assetRevision, "Bot avatar asset revision");
      if (!AIDEN_REMOTE_BOT_ID.test(revision)) {
        throw new Error("Bot avatar asset revision has invalid characters.");
      }
      return revision;
    })(),
    mimeType: enumMember(value.mimeType, ["image/png"] as const, "Bot avatar MIME type"),
    width: 512,
    height: 512,
    byteSize: boundedIntegerValue(
      value.byteSize,
      "Bot avatar byte size",
      1,
      AIDEN_REMOTE_BOT_MAX_AVATAR_BYTES,
    ),
  };
}

export function parseBotAvatarView(value: unknown): AidenRemoteBotAvatarView {
  if (!isRecord(value)) throw new Error("Bot avatar view must be an object.");
  return {
    semantic: parseBotSemanticAvatar(value.semantic, false),
    ...(value.asset === undefined ? {} : { asset: parseBotAvatarAsset(value.asset) }),
  };
}

export function parseBotConversationItem(value: unknown): AidenRemoteBotConversationItem {
  if (!isRecord(value)) throw new Error("Bot conversation item must be an object.");
  const activityState = enumMember(
    value.activityState,
    ["idle", "queued", "running", "waiting_for_approval", "reconciling"] as const,
    "Bot conversation activity state",
  );
  const createdAt = dateTimeValue(value.createdAt, "Bot conversation createdAt");
  const updatedAt = dateTimeValue(value.updatedAt, "Bot conversation updatedAt");
  if (
    compareStrictRfc3339(
      updatedAt,
      "Bot conversation updatedAt",
      createdAt,
      "Bot conversation createdAt",
    ) < 0
  ) {
    throw new Error("Bot conversation updatedAt must not precede createdAt.");
  }
  const canRespondToApproval = requiredBooleanValue(
    value.canRespondToApproval,
    "Bot conversation canRespondToApproval",
  );
  if (canRespondToApproval && activityState !== "waiting_for_approval") {
    throw new Error("Bot conversation approval responses require waiting_for_approval state.");
  }
  const base: AidenRemoteBotConversationItemBase = {
    chatId: boundedText(value.chatId, "Bot conversation chatId", 128),
    botId: boundedBotId(value.botId, "Bot conversation botId"),
    title: boundedText(value.title, "Bot conversation title", 1_024, true),
    createdAt,
    updatedAt,
    revision: boundedRevision(value.revision, "Bot conversation revision"),
    ...(hasOwn(value, "preview")
      ? { preview: boundedText(value.preview, "Bot conversation preview", 500, true) }
      : {}),
  };
  return activityState === "waiting_for_approval"
    ? { ...base, activityState, canRespondToApproval }
    : { ...base, activityState, canRespondToApproval: false };
}

function isCanonicalAidenIPv4(value: string): boolean {
  const octets = value.split(".");
  return (
    octets.length === 4 &&
    octets.every((octet) => {
      if (!/^(?:0|[1-9][0-9]{0,2})$/u.test(octet)) return false;
      const number = Number(octet);
      return number >= 0 && number <= 255;
    })
  );
}

function parseAidenIPv6Side(value: string): number | null {
  if (!value) return 0;
  const groups = value.split(":");
  if (groups.some((group) => group.length === 0)) return null;
  let count = 0;
  for (const [index, group] of groups.entries()) {
    if (group.includes(".")) {
      if (index !== groups.length - 1 || !isCanonicalAidenIPv4(group)) return null;
      count += 2;
    } else {
      if (!/^[0-9A-Fa-f]{1,4}$/u.test(group)) return null;
      count += 1;
    }
  }
  return count;
}

function isCanonicalAidenIPv6(value: string): boolean {
  if (!value || !/^[0-9A-Fa-f:.]+$/u.test(value)) return false;
  const sides = value.split("::");
  if (sides.length > 2) return false;
  if (sides.length === 2) {
    if (sides[0]!.includes(".")) return false;
    const left = parseAidenIPv6Side(sides[0]!);
    const right = parseAidenIPv6Side(sides[1]!);
    return left !== null && right !== null && left + right < 8;
  }
  return parseAidenIPv6Side(value) === 8;
}

function isCanonicalAidenDnsHost(value: string): boolean {
  if (!value || value.length > 253) return false;
  const labels = value.split(".");
  if (labels.some((label) => label.length === 0 || label.length > 63)) return false;
  if (labels.every((label) => /^[0-9]+$/u.test(label))) {
    // Numeric-only authorities are ambiguous under WHATWG URL parsing. Keep
    // only canonical dotted-decimal IPv4 rather than letting `123` become
    // `0.0.0.123` on one platform and a DNS name on another.
    return isCanonicalAidenIPv4(value);
  }
  // A DNS authority must not end in a numeric-only label. This keeps
  // `aiden.123` distinct from canonical IPv4 while retaining numeric labels
  // in non-terminal positions.
  if (/^[0-9]+$/u.test(labels[labels.length - 1]!)) return false;
  return labels.every((label) => /^[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?$/u.test(label));
}

function isCanonicalAidenPort(value: string): boolean {
  if (!/^[1-9][0-9]{0,4}$/u.test(value)) return false;
  const port = Number(value);
  return Number.isInteger(port) && port >= 1 && port <= AIDEN_REMOTE_MAX_ENDPOINT_PORT;
}

function isCanonicalAidenAuthority(value: string): boolean {
  // Keep the raw grammar ASCII-only. This rejects C0/DEL, all Unicode
  // whitespace and normalization-sensitive host spellings before either URL
  // implementation can decode or normalize them.
  for (const character of value) {
    const codePoint = character.codePointAt(0)!;
    if (codePoint > 0x7f || codePoint <= 0x20 || codePoint === 0x7f) return false;
  }

  let host: string;
  let rawPort: string | undefined;
  if (value.startsWith("[")) {
    const closingBracket = value.indexOf("]");
    if (
      closingBracket <= 1 ||
      value.indexOf("[", 1) >= 0 ||
      value.indexOf("]", closingBracket + 1) >= 0
    )
      return false;
    host = value.slice(1, closingBracket);
    const suffix = value.slice(closingBracket + 1);
    if (suffix) {
      if (!suffix.startsWith(":")) return false;
      rawPort = suffix.slice(1);
    }
    if (!isCanonicalAidenIPv6(host)) return false;
  } else {
    if (value.includes("[") || value.includes("]")) return false;
    const firstColon = value.indexOf(":");
    if (firstColon >= 0) {
      if (firstColon !== value.lastIndexOf(":")) return false;
      host = value.slice(0, firstColon);
      rawPort = value.slice(firstColon + 1);
    } else {
      host = value;
    }
    if (!isCanonicalAidenDnsHost(host)) return false;
  }

  return rawPort === undefined || isCanonicalAidenPort(rawPort);
}

function hasCanonicalRawEndpointSyntax(value: string): boolean {
  // WHATWG URL parsing removes raw and percent-encoded dot segments and
  // normalizes empty trailing query/fragment markers. Match the complete wire
  // syntax first so only one exact HTTPS endpoint spelling reaches URL parsing.
  const match = /^https:\/\/([^/?#]+)\/api\/aiden\/v1$/u.exec(value);
  if (!match) return false;

  const authority = match[1]!;
  return isCanonicalAidenAuthority(authority);
}

export function assertAidenRemoteEndpoint(value: string): void {
  if (Buffer.byteLength(value, "utf8") > AIDEN_REMOTE_MAX_ENDPOINT_UTF8_BYTES) {
    throw new Error(
      `Pairing endpoint exceeds ${AIDEN_REMOTE_MAX_ENDPOINT_UTF8_BYTES} UTF-8 bytes.`,
    );
  }
  if (!hasCanonicalRawEndpointSyntax(value)) {
    throw new Error("Pairing endpoint must be the canonical HTTPS Aiden v1 URL.");
  }
  let endpoint: URL;
  try {
    endpoint = new URL(value);
  } catch {
    throw new Error("Pairing endpoint must be the canonical HTTPS Aiden v1 URL.");
  }
  if (
    endpoint.protocol !== "https:" ||
    endpoint.username ||
    endpoint.password ||
    endpoint.search ||
    endpoint.hash ||
    endpoint.pathname !== AIDEN_REMOTE_BASE_PATH
  )
    throw new Error("Pairing endpoint must be the canonical HTTPS Aiden v1 URL.");
}

export function boundedPluginId(value: unknown, label: string): string {
  const id = boundedText(value, label, 80);
  if (!/^[a-z0-9][a-z0-9._-]*$/u.test(id)) throw new Error(`${label} is invalid.`);
  return id;
}

export function planDisplayText(value: unknown, maximum: number): string {
  const text = boundedText(value, "Bot plan text", maximum);
  if (!text.trim() || withoutBotHandoffControls(text) !== text)
    throw new Error("Bot plan text is invalid.");
  return text;
}

export function requiredFixtureRecord(
  value: unknown,
  label: string,
  required: readonly string[],
  optional: readonly string[] = [],
): Record<string, unknown> {
  if (!isRecord(value)) throw new Error(`${label} is invalid.`);
  assertExactKeys(value, [...required, ...optional], label);
  for (const key of required) {
    if (!(key in value)) throw new Error(`${label} is missing ${key}.`);
  }
  return value;
}

/**
 * JSON.parse keeps only the last occurrence of a duplicate object key. Scan
 * the raw JSON first so that no duplicate can hide an SSE envelope field.
 * Keys are decoded while scanning, which also catches escaped-equivalent
 * spellings such as "a" and "\\u0061" at every nesting level.
 */
export function parseAidenRemoteJson(serialized: string, label = "JSON data"): unknown {
  scanStrictJson(serialized, {
    maxDepth: AIDEN_REMOTE_MAX_JSON_NESTING_DEPTH,
    maxObjectKeys: AIDEN_REMOTE_MAX_JSON_OBJECT_KEYS,
    rejectLoneSurrogates: true,
    rejectNonFiniteNumbers: true,
    onInvalid: () => {
      throw new Error(`Malformed Aiden ${label}.`);
    },
  });
  let parsed: unknown;
  try {
    parsed = JSON.parse(serialized) as unknown;
  } catch {
    throw new Error(`Malformed Aiden Remote ${label}.`);
  }
  assertNoForbiddenWireKeys(parsed, label);
  return parsed;
}
