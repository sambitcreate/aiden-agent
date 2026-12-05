/**
 * Wire shapes for Live voice on a paired phone (Aiden Remote contract
 * revision 72, `live:voice`). The computer holds the Live session with its own
 * Google credential; the phone only sends microphone audio (and, when the
 * person turns the camera on, still frames) and plays back what the host
 * relays. Nothing here names a provider model, and nothing a phone sends can
 * choose one.
 */

export const AIDEN_REMOTE_LIVE_VOICE_INPUT_SAMPLE_RATE = 16_000 as const;
export const AIDEN_REMOTE_LIVE_VOICE_OUTPUT_SAMPLE_RATE = 24_000 as const;
/** Each posted body is a whole number of these 40 ms, 1,280-byte chunks. */
export const AIDEN_REMOTE_LIVE_VOICE_CHUNK_MS = 40 as const;
export const AIDEN_REMOTE_LIVE_VOICE_CHUNK_BYTES = 1_280 as const;
/** At most 400 ms of microphone audio in one post. */
export const AIDEN_REMOTE_LIVE_VOICE_MAX_AUDIO_POST_BYTES = 12_800 as const;
/** A camera still: one bounded JPEG, at most one a second reaches the provider. */
export const AIDEN_REMOTE_LIVE_VOICE_MAX_FRAME_BYTES = 1_000_000 as const;
/** A call ends by itself after this long. */
export const AIDEN_REMOTE_LIVE_VOICE_MAX_DURATION_SECONDS = 900 as const;
/** One caption line holds at most this many characters; older text is trimmed. */
export const AIDEN_REMOTE_LIVE_VOICE_MAX_CAPTION_CHARACTERS = 2_000 as const;
/** One relayed reply chunk holds at most this many PCM bytes before base64. */
export const AIDEN_REMOTE_LIVE_VOICE_MAX_AUDIO_EVENT_BYTES = 96_000 as const;

export const AIDEN_REMOTE_LIVE_VOICE_UNAVAILABLE_REASONS = [
  "disabled",
  "missing_google_credential",
  "google_oauth_unsupported",
  "google_api_key_invalid",
  "unavailable",
] as const;
export type AidenRemoteLiveVoiceUnavailableReason =
  (typeof AIDEN_REMOTE_LIVE_VOICE_UNAVAILABLE_REASONS)[number];

export const AIDEN_REMOTE_LIVE_VOICE_END_REASONS = [
  "user",
  "replaced",
  "time_limit",
  "idle",
  "revoked",
  "host_stopped",
  "failed",
] as const;
export type AidenRemoteLiveVoiceEndReason = (typeof AIDEN_REMOTE_LIVE_VOICE_END_REASONS)[number];

/** `GET /live`: whether this computer can hold a call for this phone now. */
export type AidenRemoteLiveVoiceStatus =
  | { available: true; camera: boolean; maxDurationSeconds: number }
  | { available: false; reason: AidenRemoteLiveVoiceUnavailableReason; message: string };

export interface AidenRemoteLiveVoiceAudioFormat {
  encoding: "pcm_s16le";
  sampleRate: number;
  channels: 1;
}

/** `POST /live/sessions` answer (201). */
export interface AidenRemoteLiveVoiceStartResponse {
  sessionId: string;
  input: AidenRemoteLiveVoiceAudioFormat & { chunkMs: number; maxBytesPerPost: number };
  output: AidenRemoteLiveVoiceAudioFormat;
  camera: boolean;
  maxDurationSeconds: number;
}

/**
 * One frame of `GET /live/sessions/{sessionId}/events`. Captions arrive as
 * whole lines: `line` counts from 1 within the call, and a later frame with the
 * same `line` replaces that line's text. `final` says the line's text will not
 * change again. `interrupted` means the person spoke over the reply: drop any
 * reply audio not yet played.
 */
export type AidenRemoteLiveVoiceEvent =
  | { type: "ready" }
  | { type: "audio"; data: string }
  | { type: "caption"; line: number; role: "user" | "model"; text: string; final: boolean }
  | { type: "interrupted" }
  | { type: "turn_complete" }
  | { type: "ended"; reason: AidenRemoteLiveVoiceEndReason; message?: string };

const SESSION_ID = /^live_[A-Za-z0-9_-]{16,64}$/u;
const BASE64 = /^[A-Za-z0-9+/]*={0,2}$/u;
const MAX_MESSAGE = 240;

function record(value: unknown, label: string): Record<string, unknown> {
  if (typeof value !== "object" || value === null || Array.isArray(value))
    throw new Error(`${label} must be an object.`);
  return value as Record<string, unknown>;
}

function onlyKeys(value: Record<string, unknown>, keys: readonly string[], label: string): void {
  for (const key of Object.keys(value)) {
    if (!keys.includes(key))
      throw new Error(`${label} has an unknown field ${JSON.stringify(key)}.`);
  }
}

function boundedText(value: unknown, max: number, label: string, allowEmpty = false): string {
  if (typeof value !== "string" || (!allowEmpty && value.length === 0) || value.length > max) {
    throw new Error(`${label} must be text of at most ${max} characters.`);
  }
  return value;
}

function positiveInteger(value: unknown, label: string): number {
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value <= 0)
    throw new Error(`${label} must be a positive integer.`);
  return value;
}

function member<const T extends readonly string[]>(
  value: unknown,
  values: T,
  label: string,
): T[number] {
  if (typeof value !== "string" || !(values as readonly string[]).includes(value))
    throw new Error(`${label} is not recognised.`);
  return value as T[number];
}

export function isAidenRemoteLiveVoiceSessionId(value: string): boolean {
  return SESSION_ID.test(value);
}

/** The start body is an empty object: the host picks the model, voice and limits. */
export function parseAidenRemoteLiveVoiceStartRequest(value: unknown): Record<string, never> {
  const body = record(value, "Live voice start");
  onlyKeys(body, [], "Live voice start");
  return {};
}

export function parseAidenRemoteLiveVoiceStatus(value: unknown): AidenRemoteLiveVoiceStatus {
  const body = record(value, "Live voice status");
  if (body.available === true) {
    onlyKeys(body, ["available", "camera", "maxDurationSeconds"], "Live voice status");
    if (typeof body.camera !== "boolean")
      throw new Error("Live voice status camera must be a boolean.");
    return {
      available: true,
      camera: body.camera,
      maxDurationSeconds: positiveInteger(
        body.maxDurationSeconds,
        "Live voice status maxDurationSeconds",
      ),
    };
  }
  if (body.available !== false) throw new Error("Live voice status available must be a boolean.");
  onlyKeys(body, ["available", "reason", "message"], "Live voice status");
  return {
    available: false,
    reason: member(
      body.reason,
      AIDEN_REMOTE_LIVE_VOICE_UNAVAILABLE_REASONS,
      "Live voice status reason",
    ),
    message: boundedText(body.message, MAX_MESSAGE, "Live voice status message"),
  };
}

function audioFormat(
  value: unknown,
  label: string,
  sampleRate: number,
  extra: readonly string[],
): Record<string, unknown> {
  const format = record(value, label);
  onlyKeys(format, ["encoding", "sampleRate", "channels", ...extra], label);
  if (
    format.encoding !== "pcm_s16le" ||
    format.sampleRate !== sampleRate ||
    format.channels !== 1
  ) {
    throw new Error(`${label} must be mono 16-bit PCM at ${sampleRate} Hz.`);
  }
  return format;
}

export function parseAidenRemoteLiveVoiceStartResponse(
  value: unknown,
): AidenRemoteLiveVoiceStartResponse {
  const body = record(value, "Live voice session");
  onlyKeys(
    body,
    ["sessionId", "input", "output", "camera", "maxDurationSeconds"],
    "Live voice session",
  );
  const sessionId = boundedText(body.sessionId, 80, "Live voice sessionId");
  if (!isAidenRemoteLiveVoiceSessionId(sessionId))
    throw new Error("Live voice sessionId is malformed.");
  const input = audioFormat(
    body.input,
    "Live voice input",
    AIDEN_REMOTE_LIVE_VOICE_INPUT_SAMPLE_RATE,
    ["chunkMs", "maxBytesPerPost"],
  );
  const chunkMs = positiveInteger(input.chunkMs, "Live voice input chunkMs");
  const maxBytesPerPost = positiveInteger(
    input.maxBytesPerPost,
    "Live voice input maxBytesPerPost",
  );
  if (maxBytesPerPost % (chunkMs * 32) !== 0)
    throw new Error("Live voice maxBytesPerPost must hold whole chunks.");
  audioFormat(body.output, "Live voice output", AIDEN_REMOTE_LIVE_VOICE_OUTPUT_SAMPLE_RATE, []);
  if (typeof body.camera !== "boolean")
    throw new Error("Live voice session camera must be a boolean.");
  return {
    sessionId,
    input: {
      encoding: "pcm_s16le",
      sampleRate: AIDEN_REMOTE_LIVE_VOICE_INPUT_SAMPLE_RATE,
      channels: 1,
      chunkMs,
      maxBytesPerPost,
    },
    output: {
      encoding: "pcm_s16le",
      sampleRate: AIDEN_REMOTE_LIVE_VOICE_OUTPUT_SAMPLE_RATE,
      channels: 1,
    },
    camera: body.camera,
    maxDurationSeconds: positiveInteger(
      body.maxDurationSeconds,
      "Live voice session maxDurationSeconds",
    ),
  };
}

export function parseAidenRemoteLiveVoiceEvent(value: unknown): AidenRemoteLiveVoiceEvent {
  const body = record(value, "Live voice event");
  switch (body.type) {
    case "ready":
    case "interrupted":
    case "turn_complete":
      onlyKeys(body, ["type"], "Live voice event");
      return { type: body.type };
    case "audio": {
      onlyKeys(body, ["type", "data"], "Live voice audio");
      const data = boundedText(
        body.data,
        Math.ceil(AIDEN_REMOTE_LIVE_VOICE_MAX_AUDIO_EVENT_BYTES / 3) * 4,
        "Live voice audio data",
      );
      if (!BASE64.test(data) || data.length % 4 !== 0)
        throw new Error("Live voice audio data must be base64.");
      return { type: "audio", data };
    }
    case "caption": {
      onlyKeys(body, ["type", "line", "role", "text", "final"], "Live voice caption");
      if (typeof body.final !== "boolean")
        throw new Error("Live voice caption final must be a boolean.");
      return {
        type: "caption",
        line: positiveInteger(body.line, "Live voice caption line"),
        role: member(body.role, ["user", "model"] as const, "Live voice caption role"),
        text: boundedText(
          body.text,
          AIDEN_REMOTE_LIVE_VOICE_MAX_CAPTION_CHARACTERS,
          "Live voice caption text",
        ),
        final: body.final,
      };
    }
    case "ended": {
      onlyKeys(body, ["type", "reason", "message"], "Live voice ended");
      const reason = member(
        body.reason,
        AIDEN_REMOTE_LIVE_VOICE_END_REASONS,
        "Live voice ended reason",
      );
      return body.message === undefined
        ? { type: "ended", reason }
        : {
            type: "ended",
            reason,
            message: boundedText(body.message, MAX_MESSAGE, "Live voice ended message"),
          };
    }
    default:
      throw new Error("Live voice event type is not recognised.");
  }
}
