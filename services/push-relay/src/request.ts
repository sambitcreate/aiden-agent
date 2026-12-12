// Strict request validator for POST /v1/send on the stateless push relay.

import {
  PUSH_ALERT_KINDS,
  PUSH_RELAY_MAX_CATEGORY_CHARS,
  PUSH_RELAY_MAX_SEALED_CHARS,
  PUSH_RELAY_MAX_THREAD_CHARS,
  PUSH_RELAY_MAX_TOKEN_CHARS,
  type PushAlertKind,
  type RelaySendRequest,
} from "../../../main/services/push/push-relay-contract.js";

const ALERT_KIND_SET = new Set<string>(PUSH_ALERT_KINDS);
const IOS_HEX_TOKEN = /^[0-9a-fA-F]{32,512}$/u;
const PAIRING_TAG = /^[0-9a-f]{16}$/u;
const BASE64_SEALED = /^[A-Za-z0-9+/]+={0,2}$/u;

const IOS_ALERT_KEYS = new Set([
  "platform",
  "environment",
  "token",
  "kind",
  "thread",
  "pairing",
  "sealed",
  "category",
  "timeSensitive",
]);

const IOS_LIVE_ACTIVITY_KEYS = new Set([
  "platform",
  "environment",
  "token",
  "kind",
  "event",
  "contentState",
  "staleDate",
  "dismissalDate",
  "alertKind",
  "priority",
]);

const ANDROID_ALERT_KEYS = new Set([
  "platform",
  "token",
  "kind",
  "thread",
  "pairing",
  "sealed",
  "highPriority",
]);

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function hasOnlyKeys(record: Record<string, unknown>, allowed: ReadonlySet<string>): boolean {
  return Object.keys(record).every((key) => allowed.has(key));
}

function isNonEmptyString(value: unknown, maxLen: number): value is string {
  return typeof value === "string" && value.length > 0 && value.length <= maxLen;
}

function isValidSealed(value: unknown): value is string {
  return (
    isNonEmptyString(value, PUSH_RELAY_MAX_SEALED_CHARS) &&
    value.length % 4 === 0 &&
    BASE64_SEALED.test(value)
  );
}

const LIVE_ACTIVITY_STATUSES = new Set([
  "working",
  "needs_approval",
  "needs_input",
  "done",
  "failed",
  "cancelled",
]);

const LIVE_ACTIVITY_STATE_KEYS = new Set([
  "v",
  "status",
  "approval_id",
  "question_id",
  "run_id",
  "started_at",
  "updated_at",
  "final",
]);

function isValidLiveActivityContentState(value: unknown): value is Record<string, unknown> {
  if (!isPlainObject(value) || !hasOnlyKeys(value, LIVE_ACTIVITY_STATE_KEYS)) return false;
  if (value.v !== 1) return false;
  if (typeof value.status !== "string" || !LIVE_ACTIVITY_STATUSES.has(value.status)) return false;
  if (
    value.started_at !== undefined &&
    (typeof value.started_at !== "number" ||
      !Number.isSafeInteger(value.started_at) ||
      value.started_at < 0)
  ) {
    return false;
  }
  if (
    value.updated_at !== undefined &&
    (typeof value.updated_at !== "number" ||
      !Number.isSafeInteger(value.updated_at) ||
      value.updated_at < 0)
  ) {
    return false;
  }
  if (value.approval_id !== undefined && !isNonEmptyString(value.approval_id, 128)) return false;
  if (value.question_id !== undefined && !isNonEmptyString(value.question_id, 128)) return false;
  if (value.run_id !== undefined && !isNonEmptyString(value.run_id, 128)) return false;
  if (value.final !== undefined && typeof value.final !== "boolean") return false;
  return true;
}

export function parseRelaySendRequest(body: unknown): RelaySendRequest | null {
  if (!isPlainObject(body)) return null;
  const platform = body.platform;

  if (platform === "ios") {
    const environment = body.environment;
    if (environment !== "production" && environment !== "development") return null;
    if (typeof body.token !== "string" || !IOS_HEX_TOKEN.test(body.token)) return null;

    if (body.kind === "live_activity") {
      if (!hasOnlyKeys(body, IOS_LIVE_ACTIVITY_KEYS)) return null;
      if (body.event !== "update" && body.event !== "end") return null;
      if (!isValidLiveActivityContentState(body.contentState)) return null;
      if (body.priority !== 5 && body.priority !== 10) return null;
      if (
        body.staleDate !== undefined &&
        (typeof body.staleDate !== "number" ||
          !Number.isSafeInteger(body.staleDate) ||
          body.staleDate < 0)
      ) {
        return null;
      }
      if (
        body.dismissalDate !== undefined &&
        (typeof body.dismissalDate !== "number" ||
          !Number.isSafeInteger(body.dismissalDate) ||
          body.dismissalDate < 0)
      ) {
        return null;
      }
      if (
        body.alertKind !== undefined &&
        body.alertKind !== "completed" &&
        body.alertKind !== "failed"
      ) {
        return null;
      }
      return {
        platform: "ios",
        environment,
        token: body.token,
        kind: "live_activity",
        event: body.event,
        contentState: body.contentState,
        ...(body.staleDate !== undefined ? { staleDate: body.staleDate } : {}),
        ...(body.dismissalDate !== undefined ? { dismissalDate: body.dismissalDate } : {}),
        ...(body.alertKind !== undefined ? { alertKind: body.alertKind } : {}),
        priority: body.priority,
      };
    }

    if (!hasOnlyKeys(body, IOS_ALERT_KEYS)) return null;
    if (typeof body.kind !== "string" || !ALERT_KIND_SET.has(body.kind)) return null;
    if (!isNonEmptyString(body.thread, PUSH_RELAY_MAX_THREAD_CHARS)) return null;
    if (typeof body.pairing !== "string" || !PAIRING_TAG.test(body.pairing)) return null;
    if (!isValidSealed(body.sealed)) return null;
    if (
      body.category !== undefined &&
      !isNonEmptyString(body.category, PUSH_RELAY_MAX_CATEGORY_CHARS)
    ) {
      return null;
    }
    if (body.timeSensitive !== undefined && typeof body.timeSensitive !== "boolean") return null;

    return {
      platform: "ios",
      environment,
      token: body.token,
      kind: body.kind as PushAlertKind,
      thread: body.thread,
      pairing: body.pairing,
      sealed: body.sealed,
      ...(body.category !== undefined ? { category: body.category } : {}),
      ...(body.timeSensitive !== undefined ? { timeSensitive: body.timeSensitive } : {}),
    };
  }

  if (platform === "android") {
    if (!hasOnlyKeys(body, ANDROID_ALERT_KEYS)) return null;
    if (!isNonEmptyString(body.token, PUSH_RELAY_MAX_TOKEN_CHARS)) return null;
    if (typeof body.kind !== "string" || !ALERT_KIND_SET.has(body.kind)) return null;
    if (!isNonEmptyString(body.thread, PUSH_RELAY_MAX_THREAD_CHARS)) return null;
    if (typeof body.pairing !== "string" || !PAIRING_TAG.test(body.pairing)) return null;
    if (!isValidSealed(body.sealed)) return null;
    if (typeof body.highPriority !== "boolean") return null;

    return {
      platform: "android",
      token: body.token,
      kind: body.kind as PushAlertKind,
      thread: body.thread,
      pairing: body.pairing,
      sealed: body.sealed,
      highPriority: body.highPriority,
    };
  }

  return null;
}
