import { hasExactKeys, isRecord } from "../../shared/guards.js";
import {
  AGENT_SLIDER_MIN_STOPS,
  AGENT_SLIDER_MAX_STOPS,
  agentSliderLabelProblem,
  AGENT_SLIDER_LABEL_MAX,
} from "../../../renderer/shared/agent-slider.js";
import { GENERATION_THINKING_LEVELS } from "../../../renderer/shared/generation-thinking.js";
import { assertHostComponentSchema } from "./ajv.js";
import {
  type AidenRemoteDeviceCapabilitiesUpdateRequest,
  type AidenRemoteNegotiableCapability,
  type AidenRemoteAgentSliderAvailability,
  type AidenRemoteAgentSlider,
  type AidenRemoteAgentSliderStop,
  type AidenRemoteSpendingStatus,
  type AidenRemoteServerHostKind,
  type AidenRemoteServerHost,
  type AidenRemoteKeepAwakeStatus,
  type AidenRemotePushRegistration,
  type AidenRemoteLiveActivityToken,
  type AidenRemoteEventLoopStall,
} from "./types.js";
import {
  assertExactKeys,
  requiredFixtureRecord,
  hasOwn,
  enumMember,
  boundedText,
  requiredString,
  characterLength,
  boundedRevision,
} from "./primitives.js";

export function parseAidenRemoteDeviceCapabilitiesUpdateRequest(
  value: unknown,
): AidenRemoteDeviceCapabilitiesUpdateRequest {
  const parsed = assertHostComponentSchema<{ accepts: AidenRemoteNegotiableCapability[] }>(
    "DeviceCapabilitiesUpdateRequest",
    value,
    "Device capabilities update request",
  );
  return { accepts: [...parsed.accepts] };
}

const AIDEN_REMOTE_AGENT_SLIDER_AVAILABILITIES = [
  "ready",
  "unassigned",
  "provider-missing",
  "not-signed-in",
  "model-missing",
  "hidden",
  "computer-only",
] as const satisfies readonly AidenRemoteAgentSliderAvailability[];

const AIDEN_REMOTE_AGENT_SLIDER_STOP_ID = /^[A-Za-z0-9_-]{1,64}$/u;

/**
 * Revision 70: the `agentSlider` of `GET /models`, as a host sends it. Strict:
 * 3 to 7 stops with unique ids, a home naming one of them, and provider and
 * model ids together and a level only on a `ready` stop. Labels name what a
 * stop is set to in words: never on an `unassigned` or `computer-only` stop,
 * no provider label when the provider is missing, and a model label only on
 * a ready, not-signed-in or hidden stop. Phones decode more tolerantly: an
 * unknown availability or level only makes that stop unavailable.
 */
export function parseAidenRemoteAgentSlider(
  value: unknown,
  label = "Agent Slider",
): AidenRemoteAgentSlider {
  const record = requiredFixtureRecord(value, label, ["stops", "homeStopId"]);
  if (
    !Array.isArray(record.stops) ||
    record.stops.length < AGENT_SLIDER_MIN_STOPS ||
    record.stops.length > AGENT_SLIDER_MAX_STOPS
  ) {
    throw new Error(
      `${label} must hold ${AGENT_SLIDER_MIN_STOPS} to ${AGENT_SLIDER_MAX_STOPS} stops.`,
    );
  }
  const ids = new Set<string>();
  const stops = record.stops.map((entry, index): AidenRemoteAgentSliderStop => {
    const stopLabel = `${label} stop ${index}`;
    const stop = requiredFixtureRecord(
      entry,
      stopLabel,
      ["id", "label", "availability"],
      ["providerId", "modelId", "providerLabel", "modelLabel", "thinkingLevel"],
    );
    if (
      typeof stop.id !== "string" ||
      !AIDEN_REMOTE_AGENT_SLIDER_STOP_ID.test(stop.id) ||
      ids.has(stop.id)
    ) {
      throw new Error(`${stopLabel} id is invalid or repeated.`);
    }
    ids.add(stop.id);
    if (
      typeof stop.label !== "string" ||
      stop.label.trim() !== stop.label ||
      agentSliderLabelProblem(stop.label)
    ) {
      throw new Error(
        `${stopLabel} label must be 1 to ${AGENT_SLIDER_LABEL_MAX} characters without controls.`,
      );
    }
    const hasProviderId = hasOwn(stop, "providerId");
    const hasModelId = hasOwn(stop, "modelId");
    if (hasProviderId !== hasModelId) {
      throw new Error(`${stopLabel} providerId and modelId must be supplied together.`);
    }
    const availability = enumMember(
      stop.availability,
      AIDEN_REMOTE_AGENT_SLIDER_AVAILABILITIES,
      `${stopLabel} availability`,
    );
    if (hasModelId !== (availability === "ready")) {
      throw new Error(`${stopLabel} names its provider and model exactly when it is ready.`);
    }
    if (hasOwn(stop, "thinkingLevel") && availability !== "ready") {
      throw new Error(`${stopLabel} thinkingLevel goes only with a ready stop.`);
    }
    const unnamed = availability === "unassigned" || availability === "computer-only";
    if (hasOwn(stop, "providerLabel") && (unnamed || availability === "provider-missing")) {
      throw new Error(`${stopLabel} providerLabel names only a configured provider.`);
    }
    if (
      hasOwn(stop, "modelLabel") &&
      !["ready", "not-signed-in", "hidden"].includes(availability)
    ) {
      throw new Error(`${stopLabel} modelLabel names only a ready, not-signed-in or hidden model.`);
    }
    return {
      id: stop.id,
      label: stop.label,
      ...(hasProviderId
        ? {
            providerId: boundedText(stop.providerId, `${stopLabel} providerId`, 256),
            modelId: boundedText(stop.modelId, `${stopLabel} modelId`, 512),
          }
        : {}),
      ...(hasOwn(stop, "providerLabel")
        ? { providerLabel: boundedText(stop.providerLabel, `${stopLabel} providerLabel`, 256) }
        : {}),
      ...(hasOwn(stop, "modelLabel")
        ? { modelLabel: boundedText(stop.modelLabel, `${stopLabel} modelLabel`, 256) }
        : {}),
      ...(hasOwn(stop, "thinkingLevel")
        ? {
            thinkingLevel: enumMember(
              stop.thinkingLevel,
              GENERATION_THINKING_LEVELS,
              `${stopLabel} thinkingLevel`,
            ),
          }
        : {}),
      availability,
    };
  });
  if (typeof record.homeStopId !== "string" || !ids.has(record.homeStopId)) {
    throw new Error(`${label} homeStopId must name one of its stops.`);
  }
  return { stops, homeStopId: record.homeStopId };
}

const AIDEN_REMOTE_SPENDING_PERIODS = ["chat", "month"] as const;

const AIDEN_REMOTE_SPENDING_STATES = ["under", "nearing", "reached"] as const;

function spendingAmount(record: Record<string, unknown>, key: string, positive: boolean): number {
  const value = record[key];
  if (
    typeof value !== "number" ||
    !Number.isFinite(value) ||
    value < 0 ||
    (positive && value === 0) ||
    value > 1e9
  ) {
    throw new Error(
      `Spending ${key} must be a ${positive ? "positive" : "non-negative"} dollar amount.`,
    );
  }
  return value;
}

/** Revision 47: `GET`/`POST …/spending` bodies. */
export function parseAidenRemoteSpendingStatus(value: unknown): AidenRemoteSpendingStatus {
  if (!isRecord(value)) throw new Error("Spending status must be an object.");
  assertExactKeys(value, ["spending"], "Spending status");
  if (value.spending === null) return { spending: null };
  if (!isRecord(value.spending)) throw new Error("Spending must be an object or null.");
  const spending = value.spending;
  assertExactKeys(
    spending,
    [
      "period",
      "state",
      "limitUsd",
      "allowedUsd",
      "spentUsd",
      "allowMoreUsd",
      "periodStart",
      "periodEnd",
      "revision",
    ],
    "Spending",
  );
  const period = enumMember(spending.period, AIDEN_REMOTE_SPENDING_PERIODS, "Spending period");
  const limitUsd = spendingAmount(spending, "limitUsd", true);
  const allowedUsd = spendingAmount(spending, "allowedUsd", true);
  if (allowedUsd < limitUsd) throw new Error("Spending allowedUsd cannot be below the limit.");
  const times: { periodStart?: string; periodEnd?: string } = {};
  for (const key of ["periodStart", "periodEnd"] as const) {
    if (spending[key] === undefined) continue;
    const text = requiredString(spending, key);
    if (!Number.isFinite(Date.parse(text))) throw new Error(`Spending ${key} must be a time.`);
    times[key] = text;
  }
  if ((period === "month") !== (times.periodStart !== undefined && times.periodEnd !== undefined)) {
    throw new Error("Only a month carries its start and end.");
  }
  const revision = requiredString(spending, "revision");
  if (characterLength(revision) > 128) throw new Error("Spending revision is too long.");
  return {
    spending: {
      period,
      state: enumMember(spending.state, AIDEN_REMOTE_SPENDING_STATES, "Spending state"),
      limitUsd,
      allowedUsd,
      spentUsd: spendingAmount(spending, "spentUsd", false),
      allowMoreUsd: spendingAmount(spending, "allowMoreUsd", true),
      ...times,
      revision,
    },
  };
}

export function aidenRemoteServerHost(
  platform: NodeJS.Platform,
  kind: AidenRemoteServerHostKind,
): AidenRemoteServerHost {
  return { platform: platform === "darwin" || platform === "linux" ? platform : "other", kind };
}

export function parseAidenRemoteServerHost(value: unknown): AidenRemoteServerHost {
  const parsed = assertHostComponentSchema<AidenRemoteServerHost>(
    "ServerHost",
    value,
    "Server host",
  );
  return {
    platform: parsed.platform,
    kind: parsed.kind,
  };
}

export function parseAidenRemoteKeepAwakeStatus(value: unknown): AidenRemoteKeepAwakeStatus {
  if (isRecord(value) && value.supported === false) {
    if (value.enabled === true) {
      throw new Error("Keep-awake can't be on where it is unsupported.");
    }
    if (hasOwn(value, "active")) {
      throw new Error("Keep-awake active needs a supported host.");
    }
  }
  const parsed = assertHostComponentSchema<AidenRemoteKeepAwakeStatus>(
    "KeepAwakeStatus",
    value,
    "Keep-awake status",
  );
  return {
    revision: boundedRevision(parsed.revision, "Keep-awake revision"),
    supported: parsed.supported,
    enabled: parsed.enabled,
    ...(parsed.active !== undefined ? { active: parsed.active } : {}),
  };
}

const PUSH_IOS_HEX_TOKEN = /^[0-9a-fA-F]{32,512}$/u;
const PUSH_PREVIEW_KEY_BASE64 = /^[A-Za-z0-9+/]{43}=$/u;
const PUSH_PREFERENCE_KEYS = [
  "needsAnswer",
  "responseReady",
  "runFailed",
  "botNeedsMe",
  "scheduledTasks",
  "showMessageText",
] as const;

export function parseAidenRemotePushRegistration(value: unknown): AidenRemotePushRegistration {
  const record = isRecord(value) ? value : null;
  if (!record) throw new Error("Push registration must be a JSON object.");
  const platform = record.platform;
  if (platform !== "ios" && platform !== "android") {
    throw new Error("Push registration platform must be ios or android.");
  }
  const required =
    platform === "ios"
      ? (["platform", "token", "apnsEnvironment", "previewKey", "preferences"] as const)
      : (["platform", "token", "previewKey", "preferences"] as const);
  if (!hasExactKeys(record, required)) {
    throw new Error("Push registration has missing or unexpected fields.");
  }
  const token = record.token;
  if (typeof token !== "string" || token.length < 16 || token.length > 4096) {
    throw new Error("Push token must be a string between 16 and 4096 characters.");
  }
  if (platform === "ios" && !PUSH_IOS_HEX_TOKEN.test(token)) {
    throw new Error("iOS push token must be a hexadecimal string.");
  }
  let apnsEnvironment: "production" | "development" | undefined;
  if (platform === "ios") {
    if (record.apnsEnvironment !== "production" && record.apnsEnvironment !== "development") {
      throw new Error("iOS push registration requires apnsEnvironment production or development.");
    }
    apnsEnvironment = record.apnsEnvironment;
  }
  const previewKey = record.previewKey;
  if (typeof previewKey !== "string" || !PUSH_PREVIEW_KEY_BASE64.test(previewKey)) {
    throw new Error("Push previewKey must be base64 encoding of 32 bytes.");
  }
  if (Buffer.from(previewKey, "base64").byteLength !== 32) {
    throw new Error("Push previewKey must decode to exactly 32 bytes.");
  }
  const prefsRecord = isRecord(record.preferences) ? record.preferences : null;
  if (!prefsRecord || !hasExactKeys(prefsRecord, PUSH_PREFERENCE_KEYS)) {
    throw new Error("Push preferences must contain the exact boolean flags.");
  }
  for (const key of PUSH_PREFERENCE_KEYS) {
    if (typeof prefsRecord[key] !== "boolean") {
      throw new Error(`Push preference ${key} must be a boolean.`);
    }
  }
  return {
    platform,
    token,
    ...(apnsEnvironment !== undefined ? { apnsEnvironment } : {}),
    previewKey,
    preferences: {
      needsAnswer: prefsRecord.needsAnswer as boolean,
      responseReady: prefsRecord.responseReady as boolean,
      runFailed: prefsRecord.runFailed as boolean,
      botNeedsMe: prefsRecord.botNeedsMe as boolean,
      scheduledTasks: prefsRecord.scheduledTasks as boolean,
      showMessageText: prefsRecord.showMessageText as boolean,
    },
  };
}

export function parseAidenRemoteLiveActivityToken(value: unknown): AidenRemoteLiveActivityToken {
  const record = isRecord(value) ? value : null;
  if (!record || !hasExactKeys(record, ["token"])) {
    throw new Error("Live Activity token payload must contain only token.");
  }
  if (typeof record.token !== "string" || !PUSH_IOS_HEX_TOKEN.test(record.token)) {
    throw new Error("Live Activity token must be a hexadecimal string.");
  }
  return { token: record.token };
}

/** Parse and validate an optional `lastEventLoopStall` payload; returns `undefined` if malformed. */
export function parseAidenRemoteEventLoopStall(
  value: unknown,
): AidenRemoteEventLoopStall | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const candidate = value as Record<string, unknown>;
  if (
    typeof candidate.detectedAt !== "string" ||
    candidate.detectedAt.length === 0 ||
    candidate.detectedAt.length > 64 ||
    !Number.isFinite(Date.parse(candidate.detectedAt))
  ) {
    return undefined;
  }
  if (
    typeof candidate.durationMs !== "number" ||
    !Number.isFinite(candidate.durationMs) ||
    candidate.durationMs <= 0
  ) {
    return undefined;
  }
  if (
    typeof candidate.cpuCount !== "number" ||
    !Number.isInteger(candidate.cpuCount) ||
    candidate.cpuCount <= 0
  ) {
    return undefined;
  }
  let loadAverage: number | undefined;
  if (candidate.loadAverage !== undefined) {
    if (
      typeof candidate.loadAverage !== "number" ||
      !Number.isFinite(candidate.loadAverage) ||
      candidate.loadAverage <= 0
    ) {
      return undefined;
    }
    loadAverage = candidate.loadAverage;
  }
  return {
    detectedAt: candidate.detectedAt,
    durationMs: Math.round(candidate.durationMs),
    ...(loadAverage === undefined ? {} : { loadAverage }),
    cpuCount: candidate.cpuCount,
  };
}
