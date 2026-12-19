import { Type, type TSchema } from "typebox";
import { ExactObject, RawSchema } from "../schema-primitives.js";

export const SpeechStatusSchema = ExactObject({
  engine: ExactObject({
    ready: Type.Boolean(),
    error: RawSchema({
      type: ["string", "null"],
    }),
  }),
  selectedModelId: RawSchema({
    type: ["string", "null"],
  }),
  models: Type.Array(
    ExactObject({
      id: Type.String({
        pattern: "^[A-Za-z0-9._-]{1,64}$",
      }),
      name: Type.String({
        maxLength: 200,
      }),
      description: Type.String({
        maxLength: 1000,
      }),
      sizeLabel: Type.String({
        maxLength: 100,
      }),
      quant: Type.String({
        maxLength: 50,
      }),
      languagesLabel: Type.String({
        maxLength: 200,
      }),
      accuracy: Type.Number({
        minimum: 0,
        maximum: 1,
      }),
      speed: Type.Number({
        minimum: 0,
        maximum: 1,
      }),
      recommended: Type.Boolean(),
      installed: Type.Boolean(),
      languages: Type.Optional(
        Type.Array(
          Type.String({
            pattern: "^[a-z]{2,3}$",
          }),
          {
            maxItems: 128,
          },
        ),
      ),
      capabilities: Type.Optional(
        ExactObject({
          autoDetect: Type.Boolean(),
          languageHint: Type.Boolean(),
          translateToEnglish: Type.Boolean(),
          maxWindowSeconds: RawSchema({
            type: ["integer", "null"],
            minimum: 1,
          }),
        }),
      ),
      license: Type.Optional(
        ExactObject({
          name: Type.String({
            maxLength: 200,
          }),
          url: Type.String({
            format: "uri",
            maxLength: 1000,
          }),
          attribution: Type.Optional(
            Type.String({
              maxLength: 200,
            }),
          ),
        }),
      ),
      download: Type.Optional(
        ExactObject({
          id: Type.String(),
          percentage: Type.Integer({
            minimum: 0,
            maximum: 100,
          }),
          phase: RawSchema({
            enum: ["download", "verify", "extract"],
          }),
          status: RawSchema({
            enum: ["downloading", "failed"],
          }),
          error: Type.Optional(
            Type.String({
              maxLength: 1000,
            }),
          ),
        }),
      ),
    }),
    {
      maxItems: 16,
    },
  ),
  input: ExactObject({
    encoding: Type.Literal("pcm_s16le"),
    sampleRate: Type.Literal(16000),
    channels: Type.Literal(1),
    maximumSeconds: Type.Literal(60),
    partialResults: Type.Literal(false),
  }),
});

export const SpeechTranscriptionRequestSchema = ExactObject({
  encoding: Type.Literal("pcm_s16le"),
  sampleRate: Type.Literal(16000),
  channels: Type.Literal(1),
  pcmBase64: Type.String({
    contentEncoding: "base64",
    maxLength: 2560000,
  }),
  modelId: Type.String({
    pattern: "^[A-Za-z0-9._-]{1,64}$",
  }),
});

export const SpeechTranscriptionSchema = ExactObject({
  text: Type.String({
    maxLength: 200000,
  }),
  modelId: Type.String({
    pattern: "^[A-Za-z0-9._-]{1,64}$",
  }),
});

export const ScheduledTaskSchema = ExactObject({
  id: Type.String(),
  revision: Type.String(),
  name: Type.String(),
  enabled: Type.Boolean(),
  schedule: Type.String(),
  timezone: Type.String(),
  mode: RawSchema({
    enum: ["llm", "script"],
  }),
  permission: RawSchema({
    enum: ["full", "read-only"],
  }),
  workspaceId: Type.Optional(Type.String()),
  providerId: Type.Optional(Type.String()),
  modelId: Type.Optional(Type.String()),
  mcpServerIds: Type.Optional(Type.Array(Type.String())),
  scriptId: Type.Optional(Type.String()),
  prompt: Type.Optional(
    Type.String({
      maxLength: 32768,
    }),
  ),
  notify: Type.Boolean(),
  running: Type.Boolean(),
  nextRunAt: Type.Optional(
    Type.String({
      format: "date-time",
    }),
  ),
  lastRunAt: Type.Optional(
    Type.String({
      format: "date-time",
    }),
  ),
  lastResult: Type.Optional(
    RawSchema({
      enum: ["success", "error", "silent", "blocked"],
    }),
  ),
  createdAt: Type.String({
    format: "date-time",
  }),
  updatedAt: Type.String({
    format: "date-time",
  }),
});

export const ScheduledTaskMutationSchema = ExactObject({
  name: Type.String({
    minLength: 1,
    maxLength: 120,
  }),
  schedule: Type.String(),
  timezone: Type.String(),
  mode: RawSchema({
    enum: ["llm", "script"],
  }),
  permission: RawSchema({
    enum: ["full", "read-only"],
  }),
  workspaceId: Type.Optional(Type.String()),
  providerId: Type.Optional(Type.String()),
  modelId: Type.Optional(Type.String()),
  mcpServerIds: Type.Optional(Type.Array(Type.String())),
  scriptId: Type.Optional(Type.String()),
  prompt: Type.Optional(Type.String()),
  notify: Type.Optional(Type.Boolean()),
  confirmedForeground: Type.Literal(true),
});

export const ScheduleRunAcceptedSchema = ExactObject({
  taskId: Type.String(),
  runId: Type.String(),
  status: RawSchema({
    enum: ["accepted", "running"],
  }),
  acceptedAt: Type.String({
    format: "date-time",
  }),
});

export const ScheduleRunSchema = ExactObject({
  id: Type.String(),
  taskId: Type.String(),
  status: RawSchema({
    enum: ["accepted", "running", "succeeded", "failed", "cancelled"],
  }),
  startedAt: Type.String({
    format: "date-time",
  }),
  finishedAt: Type.Optional(
    Type.String({
      format: "date-time",
    }),
  ),
  summary: Type.Optional(
    Type.String({
      maxLength: 20000,
    }),
  ),
  errorCode: Type.Optional(Type.String()),
});

export const ScheduleRunNotificationSchema = ExactObject({
  id: Type.String(),
  taskId: Type.String(),
  taskName: Type.String({
    maxLength: 120,
  }),
  status: RawSchema({
    enum: ["succeeded", "failed"],
  }),
  startedAt: Type.String({
    format: "date-time",
  }),
  finishedAt: Type.String({
    format: "date-time",
  }),
  summary: Type.Optional(
    Type.String({
      maxLength: 20000,
    }),
  ),
  errorCode: Type.Optional(Type.String()),
  notify: Type.Boolean(),
});

export const ScheduleSettingsSchema = ExactObject({
  revision: Type.String(),
  enabled: Type.Boolean(),
  defaultMode: RawSchema({
    enum: ["llm", "script"],
  }),
  defaultPermission: RawSchema({
    enum: ["full", "read-only"],
  }),
  defaultMcpEnabled: Type.Boolean(),
  defaultNotify: Type.Boolean(),
  defaultTimezone: Type.String(),
});

export const ScheduleSettingsMutationSchema = ExactObject(
  {
    enabled: Type.Optional(Type.Boolean()),
    defaultMode: Type.Optional(
      RawSchema({
        enum: ["llm", "script"],
      }),
    ),
    defaultPermission: Type.Optional(
      RawSchema({
        enum: ["full", "read-only"],
      }),
    ),
    defaultMcpEnabled: Type.Optional(Type.Boolean()),
    defaultNotify: Type.Optional(Type.Boolean()),
    defaultTimezone: Type.Optional(
      Type.String({
        maxLength: 120,
      }),
    ),
    confirmedForeground: Type.Literal(true),
  },
  {
    minProperties: 2,
  },
);

export const LiveVoiceStatusSchema = RawSchema({
  oneOf: [
    {
      type: "object",
      additionalProperties: false,
      required: ["available", "camera", "maxDurationSeconds"],
      properties: {
        available: {
          const: true,
        },
        camera: {
          type: "boolean",
          description: "Whether camera stills may join a call on this computer.",
        },
        maxDurationSeconds: {
          type: "integer",
          minimum: 1,
        },
      },
    },
    {
      type: "object",
      additionalProperties: false,
      required: ["available", "reason", "message"],
      properties: {
        available: {
          const: false,
        },
        reason: {
          type: "string",
          enum: [
            "disabled",
            "missing_google_credential",
            "google_oauth_unsupported",
            "google_api_key_invalid",
            "unavailable",
          ],
        },
        message: {
          type: "string",
          minLength: 1,
          maxLength: 240,
        },
      },
    },
  ],
});

export const LiveVoiceStartRequestSchema = ExactObject(
  {},
  {
    description: "Always empty: the computer picks the model, voice and limits.",
  },
);

export const LiveVoiceSessionSchema = ExactObject({
  sessionId: Type.String({
    pattern: "^live_[A-Za-z0-9_-]{16,64}$",
  }),
  input: ExactObject({
    encoding: Type.Literal("pcm_s16le"),
    sampleRate: Type.Literal(16000),
    channels: Type.Literal(1),
    chunkMs: Type.Integer({
      minimum: 1,
    }),
    maxBytesPerPost: Type.Integer({
      minimum: 1,
    }),
  }),
  output: ExactObject({
    encoding: Type.Literal("pcm_s16le"),
    sampleRate: Type.Literal(24000),
    channels: Type.Literal(1),
  }),
  camera: Type.Boolean(),
  maxDurationSeconds: Type.Integer({
    minimum: 1,
  }),
});

export const LiveVoiceEventSchema = RawSchema({
  description:
    "Captions arrive as whole lines: line counts from 1 within the call, and a later caption with the same line replaces its text; final means the line will not change again. interrupted means the person spoke over the reply: drop reply audio not yet played.",
  oneOf: [
    {
      type: "object",
      additionalProperties: false,
      required: ["type"],
      properties: {
        type: {
          const: "ready",
        },
      },
    },
    {
      type: "object",
      additionalProperties: false,
      required: ["type", "data"],
      properties: {
        type: {
          const: "audio",
        },
        data: {
          type: "string",
          contentEncoding: "base64",
          maxLength: 128000,
          description: "Reply audio: mono 16-bit little-endian PCM at 24 kHz.",
        },
      },
    },
    {
      type: "object",
      additionalProperties: false,
      required: ["type", "line", "role", "text", "final"],
      properties: {
        type: {
          const: "caption",
        },
        line: {
          type: "integer",
          minimum: 1,
        },
        role: {
          type: "string",
          enum: ["user", "model"],
        },
        text: {
          type: "string",
          minLength: 1,
          maxLength: 2000,
        },
        final: {
          type: "boolean",
        },
      },
    },
    {
      type: "object",
      additionalProperties: false,
      required: ["type"],
      properties: {
        type: {
          const: "interrupted",
        },
      },
    },
    {
      type: "object",
      additionalProperties: false,
      required: ["type"],
      properties: {
        type: {
          const: "turn_complete",
        },
      },
    },
    {
      type: "object",
      additionalProperties: false,
      required: ["type", "reason"],
      properties: {
        type: {
          const: "ended",
        },
        reason: {
          type: "string",
          enum: ["user", "replaced", "time_limit", "idle", "revoked", "host_stopped", "failed"],
        },
        message: {
          type: "string",
          minLength: 1,
          maxLength: 240,
        },
      },
    },
  ],
});

export const SchedulesLiveSpeechSchemas: Record<string, TSchema> = {
  SpeechStatus: SpeechStatusSchema,
  SpeechTranscriptionRequest: SpeechTranscriptionRequestSchema,
  SpeechTranscription: SpeechTranscriptionSchema,
  ScheduledTask: ScheduledTaskSchema,
  ScheduledTaskMutation: ScheduledTaskMutationSchema,
  ScheduleRunAccepted: ScheduleRunAcceptedSchema,
  ScheduleRun: ScheduleRunSchema,
  ScheduleRunNotification: ScheduleRunNotificationSchema,
  ScheduleSettings: ScheduleSettingsSchema,
  ScheduleSettingsMutation: ScheduleSettingsMutationSchema,
  LiveVoiceStatus: LiveVoiceStatusSchema,
  LiveVoiceStartRequest: LiveVoiceStartRequestSchema,
  LiveVoiceSession: LiveVoiceSessionSchema,
  LiveVoiceEvent: LiveVoiceEventSchema,
};
