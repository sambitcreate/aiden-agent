import { Type, type TSchema } from "typebox";
import { ExactObject, SchemaRef, StringEnum, RawSchema } from "../schema-primitives.js";

export const BotSessionStateSchema = RawSchema({
  description: "A Bot session's state on its own, as Resume, Dismiss and Stop return it.",
  allOf: [
    {
      $ref: "#/components/schemas/BotSessionStateFields",
    },
  ],
  unevaluatedProperties: false,
});

export const BotSessionStateFieldsSchema = Type.Object({
  state: RawSchema({
    description:
      "interrupted is a turn that stopped part-way and waits for Resume or Dismiss. Contract revision 37: paused (the person paused the Bot) reaches only devices holding bot:handoffs; every other device sees unavailable.",
    enum: ["idle", "running", "interrupted", "needs_model", "unavailable", "paused"],
  }),
  interrupted: Type.Boolean(),
  blocked: Type.Optional(
    RawSchema({
      enum: ["access_changed", "bot_missing"],
    }),
  ),
});

export const BotSessionEntrySchema = RawSchema({
  oneOf: [
    {
      type: "object",
      required: ["type", "id", "role", "text"],
      properties: {
        type: {
          const: "message",
        },
        id: {
          type: "string",
          minLength: 1,
          maxLength: 128,
        },
        role: {
          enum: ["user", "assistant"],
        },
        text: {
          type: "string",
          maxLength: 100000,
        },
        createdAt: {
          type: "string",
          format: "date-time",
        },
        label: {
          type: "string",
          maxLength: 80,
        },
        interrupted: {
          const: true,
        },
        submissionId: {
          description:
            "Contract revision 30, only for devices holding bot:activity, and only on the person's own message (role user): the submission it was sent as, the same id as the send receipt and the queued list, so a phone settles its optimistic bubble exactly. Never on a routine's input (never together with label) or a question answer, and omitted when the Mac no longer knows it; a device without bot:activity never receives the key.",
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,64}$",
        },
      },
      additionalProperties: false,
    },
    {
      type: "object",
      required: ["type", "id", "pluginId", "name", "iconId", "reason", "status"],
      properties: {
        type: {
          const: "connect_card",
        },
        id: {
          type: "string",
          minLength: 1,
          maxLength: 128,
        },
        pluginId: {
          type: "string",
          minLength: 1,
          maxLength: 64,
        },
        name: {
          type: "string",
          maxLength: 80,
        },
        iconId: {
          type: "string",
          maxLength: 64,
        },
        reason: {
          type: "string",
          maxLength: 280,
        },
        status: {
          enum: ["pending", "connected", "dismissed"],
        },
      },
      additionalProperties: false,
    },
    {
      type: "object",
      required: ["type", "id", "notice"],
      properties: {
        type: {
          const: "notice",
        },
        id: {
          type: "string",
          minLength: 1,
          maxLength: 128,
        },
        notice: {
          const: "session_reset",
        },
      },
      additionalProperties: false,
    },
    {
      type: "object",
      description:
        'A reply that failed. Clients show "I couldn\'t finish that reply."; on the newest entry, Retry posts retryText to POST /bots/{botId}/messages with a new Idempotency-Key. retryText is omitted when there is nothing to resend.',
      required: ["type", "id"],
      properties: {
        type: {
          const: "failed_turn",
        },
        id: {
          type: "string",
          minLength: 1,
          maxLength: 128,
        },
        createdAt: {
          type: "string",
          format: "date-time",
        },
        retryText: {
          type: "string",
          minLength: 1,
          maxLength: 100000,
        },
      },
      additionalProperties: false,
    },
    {
      type: "object",
      description:
        "Contract revision 27, only for devices holding bot:cards: the Bot saved something to its memory. Clients show a quiet Memory updated line.",
      required: ["type", "id"],
      properties: {
        type: {
          const: "memory_update",
        },
        id: {
          type: "string",
          minLength: 1,
          maxLength: 128,
        },
        createdAt: {
          type: "string",
          format: "date-time",
        },
        text: {
          type: "string",
          minLength: 1,
          maxLength: 500,
          description:
            "Contract revision 71, only for devices holding bot:cards and bot:memory-text: what the Bot wrote to its memory in that save.",
        },
      },
      additionalProperties: false,
    },
    {
      type: "object",
      description:
        "Contract revision 27, only for devices holding bot:cards: a routine the Bot suggested. Pending cards are answered through POST /bots/{botId}/routine-proposals/{proposalId}/respond.",
      required: ["type", "id", "proposalId", "name", "prompt", "label", "status"],
      properties: {
        type: {
          const: "routine_proposal",
        },
        id: {
          type: "string",
          minLength: 1,
          maxLength: 128,
        },
        proposalId: {
          type: "string",
          pattern: "^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$",
        },
        name: {
          type: "string",
          minLength: 1,
          maxLength: 120,
        },
        prompt: {
          type: "string",
          minLength: 1,
          maxLength: 100000,
        },
        label: {
          type: "string",
          minLength: 1,
          maxLength: 120,
          description:
            'When the routine runs, ready to show: a schedule with its timezone ("Every day at 9:00 AM · Pacific Time"), or what starts an event routine ("When this routine\'s link is called"). A card the Bot replaced with a revised one is omitted; the revised card follows as a new entry.',
        },
        status: {
          enum: ["pending", "accepted", "dismissed"],
        },
        routineId: {
          type: "string",
          minLength: 1,
          maxLength: 160,
          description: "Only when accepted.",
        },
        createdAt: {
          type: "string",
          format: "date-time",
        },
      },
      additionalProperties: false,
    },
    {
      type: "object",
      description:
        "Contract revision 45, only for devices holding bot:images: an image the Bot shared. The bytes are read from GET /bots/{botId}/session/images/{id}; devices without bot:images get an assistant message with the same id that names the image and points to the Mac.",
      required: ["type", "id", "name", "mimeType", "size"],
      properties: {
        type: {
          const: "shared_image",
        },
        id: {
          type: "string",
          minLength: 1,
          maxLength: 128,
        },
        name: {
          type: "string",
          minLength: 1,
          maxLength: 255,
        },
        mimeType: {
          enum: ["image/png", "image/jpeg"],
        },
        size: {
          type: "integer",
          minimum: 1,
          maximum: 8388608,
        },
      },
      additionalProperties: false,
    },
    {
      $ref: "#/components/schemas/BotPeerSessionEntry",
    },
  ],
});

export const BotSessionSchema = RawSchema({
  allOf: [
    {
      $ref: "#/components/schemas/BotSessionStateFields",
    },
  ],
  type: "object",
  required: [
    "botId",
    "epoch",
    "seq",
    "state",
    "interrupted",
    "entries",
    "hasOlder",
    "question",
    "approval",
  ],
  properties: {
    botId: {
      type: "string",
      minLength: 1,
      maxLength: 160,
      pattern: "^[A-Za-z0-9._:-]+$",
    },
    epoch: {
      type: "string",
      minLength: 1,
      maxLength: 128,
    },
    seq: {
      type: "integer",
      minimum: 0,
      maximum: 9007199254740991,
    },
    partial: {
      type: "string",
      maxLength: 100000,
    },
    entries: {
      type: "array",
      maxItems: 200,
      items: {
        $ref: "#/components/schemas/BotSessionEntry",
      },
    },
    hasOlder: {
      type: "boolean",
    },
    question: {
      oneOf: [
        {
          $ref: "#/components/schemas/BotQuestion",
        },
        {
          type: "null",
        },
      ],
    },
    approval: {
      oneOf: [
        {
          $ref: "#/components/schemas/BotApproval",
        },
        {
          type: "null",
        },
      ],
    },
    activity: {
      description:
        "Contract revision 30, only for devices holding bot:activity: what the Bot is doing in its running turn, or null.",
      oneOf: [
        {
          $ref: "#/components/schemas/BotSessionActivity",
        },
        {
          type: "null",
        },
      ],
    },
    queued: {
      description:
        "Contract revision 30, only for devices holding bot:activity: the person's messages waiting for the running turn.",
      type: "array",
      maxItems: 20,
      items: {
        $ref: "#/components/schemas/BotQueuedMessage",
      },
    },
    handoff: {
      description:
        "Contract revision 37, always present for devices holding bot:handoffs and never for others: the hand-off the Bot is waiting on, or null. Other devices get an assistant message with id handoff-notice:<waitId> as the newest entry instead.",
      oneOf: [
        {
          $ref: "#/components/schemas/BotHandoff",
        },
        {
          type: "null",
        },
      ],
    },
    issues: {
      description:
        "Contract revision 42, present only for devices holding bot:issues: the Bot's issue cards, oldest first. A card that only the Mac can answer carries no actions.",
      type: "array",
      maxItems: 58,
      items: {
        $ref: "#/components/schemas/BotIssue",
      },
    },
    accessRequest: {
      oneOf: [
        {
          $ref: "#/components/schemas/BotAccessRequest",
        },
        {
          type: "null",
        },
      ],
      description: "Revision 55. Present only for bot:access-requests holders.",
    },
    plan: {
      description:
        "Revision 56. Present only for bot:plans holders. null clears the current plan; absence means the capability is not negotiated.",
      oneOf: [
        {
          $ref: "#/components/schemas/BotPlan",
        },
        {
          type: "null",
        },
      ],
    },
  },
  unevaluatedProperties: false,
});

export const BotSessionActivitySchema = ExactObject(
  {
    phase: Type.String({
      pattern: "^[a-z][a-z_]{0,31}$",
    }),
    app: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 40,
      }),
    ),
    startedAt: Type.Integer({
      minimum: 0,
      maximum: 9007199254740991,
    }),
  },
  {
    description:
      "Contract revision 30 (bot-activity-v1). Exactly these keys: never a step, detail, path, command, query or thinking. Clients render an unknown phase as working.",
  },
);

export const BotQueuedMessageSchema = ExactObject({
  submissionId: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,64}$",
  }),
  mode: RawSchema({
    enum: ["steer", "queue"],
  }),
  text: Type.String({
    minLength: 1,
    maxLength: 32000,
  }),
});

export const BotSessionEventSchema = ExactObject(
  {
    protocolVersion: Type.Literal(1),
    botId: Type.String({
      minLength: 1,
      maxLength: 160,
      pattern: "^[A-Za-z0-9._:-]+$",
    }),
    epoch: Type.String({
      minLength: 1,
      maxLength: 128,
    }),
    seq: Type.Integer({
      minimum: 0,
      maximum: 9007199254740991,
    }),
    type: RawSchema({
      enum: [
        "snapshot",
        "partial",
        "entry",
        "state",
        "question",
        "approval",
        "activity",
        "queued",
        "handoff",
        "issues",
        "closed",
        "access_request",
        "plan",
      ],
    }),
    payload: RawSchema({
      description:
        "handoff (contract revision 37, only for devices holding bot:handoffs) carries { handoff: BotHandoff | null }. issues (contract revision 42, only for devices holding bot:issues) carries { issues: BotIssue[] }. At the same seq, other devices get a state frame, so their sequence still advances. Revision 55 access_request carries {accessRequest: BotAccessRequest | null} only for bot:access-requests holders. Legacy phones and paired desktops receive an assistant access-notice entry, removed by an authoritative snapshot on settlement or replacement. Revision 56 plan carries {plan: BotPlan | null} only for bot:plans holders. Other devices receive a state frame at the same sequence.",
      type: "object",
    }),
  },
  {
    allOf: [
      {
        if: {
          properties: {
            type: {
              const: "plan",
            },
          },
        },
        then: {
          properties: {
            payload: {
              type: "object",
              required: ["plan"],
              properties: {
                plan: {
                  oneOf: [
                    {
                      $ref: "#/components/schemas/BotPlan",
                    },
                    {
                      type: "null",
                    },
                  ],
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
    ],
  },
);

export const BotMessageRequestSchema = ExactObject(
  {
    text: Type.String({
      maxLength: 32000,
    }),
    whenBusy: Type.Optional(
      RawSchema({
        description:
          "Contract revision 30, only on hosts announcing bot-activity-v1: steer joins the running turn; queue (or no value) runs after it.",
        enum: ["steer", "queue"],
      }),
    ),
    attachmentIds: Type.Optional(
      Type.Array(
        Type.String({
          pattern: "^att_[A-Za-z0-9_-]{43}$",
        }),
        {
          description:
            "Contract revision 33, only on hosts announcing bot-attachments-v1: references from POST /bots/{botId}/attachments, spent by this message. With them the text may be empty.",
          minItems: 1,
          maxItems: 10,
          uniqueItems: true,
        },
      ),
    ),
  },
  {
    anyOf: [
      {
        properties: {
          text: {
            minLength: 1,
          },
        },
      },
      {
        required: ["attachmentIds"],
      },
    ],
  },
);

export const BotMessageReceiptSchema = RawSchema({
  allOf: [
    {
      $ref: "#/components/schemas/BotSessionStateFields",
    },
  ],
  type: "object",
  required: ["submissionId", "deduped", "state", "interrupted"],
  properties: {
    submissionId: {
      type: "string",
      minLength: 1,
      maxLength: 128,
    },
    deduped: {
      type: "boolean",
    },
  },
  unevaluatedProperties: false,
});

export const BotRoutineProposalRespondRequestSchema = ExactObject({
  decision: RawSchema({
    enum: ["accept", "dismiss"],
  }),
});

export const BotRoutineProposalRespondResultSchema = ExactObject({
  status: RawSchema({
    enum: ["accepted", "dismissed"],
  }),
  routineId: Type.Optional(
    Type.String({
      minLength: 1,
      maxLength: 160,
      description: "Present exactly when accepted.",
    }),
  ),
});

export const BotRoutineSuggestionListSchema = ExactObject({
  suggestions: Type.Array(
    ExactObject({
      id: RawSchema({
        enum: ["daily-check-in"],
      }),
      name: Type.String({
        minLength: 1,
        maxLength: 120,
      }),
      prompt: Type.String({
        minLength: 1,
        maxLength: 32000,
      }),
      schedule: SchemaRef("BotRoutineSchedule"),
      label: Type.String({
        minLength: 1,
        maxLength: 120,
      }),
    }),
    {
      maxItems: 8,
    },
  ),
});

export const BotRoutineNotificationListSchema = ExactObject({
  notifications: Type.Array(
    ExactObject(
      {
        id: Type.String({
          minLength: 1,
          maxLength: 160,
        }),
        kind: Type.Optional(
          RawSchema({
            description:
              "Absent means routine. Issue, peer and message items carry neither routineId nor status; routine items require them.",
            enum: ["routine", "issue", "peer", "message"],
          }),
        ),
        botId: Type.String({
          minLength: 1,
          maxLength: 160,
          pattern: "^[A-Za-z0-9._:-]+$",
        }),
        botName: Type.String({
          minLength: 1,
          maxLength: 80,
        }),
        routineId: Type.Optional(
          Type.String({
            minLength: 1,
            maxLength: 160,
          }),
        ),
        routineName: Type.String({
          minLength: 1,
          maxLength: 120,
        }),
        status: Type.Optional(
          RawSchema({
            enum: ["succeeded", "failed"],
          }),
        ),
        finishedAt: Type.String({
          format: "date-time",
        }),
        preview: Type.String({
          minLength: 1,
          maxLength: 160,
        }),
      },
      {
        allOf: [
          {
            if: {
              properties: {
                kind: {
                  enum: ["issue", "peer", "message"],
                },
              },
              required: ["kind"],
            },
            then: {
              not: {
                anyOf: [
                  {
                    required: ["routineId"],
                  },
                  {
                    required: ["status"],
                  },
                ],
              },
            },
            else: {
              required: ["routineId", "status"],
            },
          },
        ],
      },
    ),
    {
      maxItems: 100,
    },
  ),
  now: Type.String({
    format: "date-time",
  }),
});

export const BotRoutineScheduleSchema = RawSchema({
  oneOf: [
    {
      type: "object",
      required: ["kind", "date", "time"],
      properties: {
        kind: {
          const: "once",
        },
        date: {
          type: "string",
        },
        time: {
          type: "string",
        },
      },
      additionalProperties: false,
    },
    {
      type: "object",
      required: ["kind", "time"],
      properties: {
        kind: {
          const: "daily",
        },
        time: {
          type: "string",
        },
      },
      additionalProperties: false,
    },
    {
      type: "object",
      required: ["kind", "time"],
      properties: {
        kind: {
          const: "weekdays",
        },
        time: {
          type: "string",
        },
      },
      additionalProperties: false,
    },
    {
      type: "object",
      required: ["kind", "days", "time"],
      properties: {
        kind: {
          const: "weekly",
        },
        days: {
          type: "array",
          minItems: 1,
          maxItems: 7,
          uniqueItems: true,
          items: {
            type: "integer",
            minimum: 0,
            maximum: 6,
          },
        },
        time: {
          type: "string",
        },
      },
      additionalProperties: false,
    },
    {
      type: "object",
      required: ["kind", "day", "time"],
      properties: {
        kind: {
          const: "monthly",
        },
        day: {
          type: "integer",
          minimum: 1,
          maximum: 28,
        },
        time: {
          type: "string",
        },
      },
      additionalProperties: false,
    },
  ],
});

export const BotRoutineSchema = ExactObject({
  id: Type.String({
    minLength: 1,
    maxLength: 160,
    pattern: "^[A-Za-z0-9._:-]+$",
  }),
  botId: Type.String({
    minLength: 1,
    maxLength: 160,
    pattern: "^[A-Za-z0-9._:-]+$",
  }),
  name: Type.String({
    minLength: 1,
    maxLength: 80,
  }),
  message: Type.String({
    minLength: 1,
    maxLength: 32000,
  }),
  schedule: RawSchema({
    anyOf: [
      {
        $ref: "#/components/schemas/BotRoutineSchedule",
      },
      {
        type: "null",
      },
    ],
  }),
  timezone: Type.String({
    maxLength: 80,
  }),
  label: Type.String({
    maxLength: 120,
  }),
  enabled: Type.Boolean(),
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
      enum: ["success", "error", "silent", "blocked", "skipped"],
    }),
  ),
  lastError: Type.Optional(
    Type.String({
      maxLength: 500,
    }),
  ),
  updatedAt: Type.String({
    format: "date-time",
  }),
  revision: Type.String({
    minLength: 1,
    maxLength: 128,
  }),
});

export const BotRoutineListSchema = ExactObject({
  routines: Type.Array(SchemaRef("BotRoutine"), {
    maxItems: 64,
  }),
});

export const BotRoutineCreateRequestSchema = ExactObject({
  name: Type.String({
    minLength: 1,
    maxLength: 80,
  }),
  schedule: SchemaRef("BotRoutineSchedule"),
  message: Type.String({
    minLength: 1,
    maxLength: 32000,
  }),
  timezone: Type.Optional(
    Type.String({
      maxLength: 80,
    }),
  ),
});

export const BotRoutineUpdateRequestSchema = ExactObject(
  {
    name: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 80,
      }),
    ),
    schedule: Type.Optional(SchemaRef("BotRoutineSchedule")),
    message: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 32000,
      }),
    ),
    timezone: Type.Optional(
      Type.String({
        maxLength: 80,
      }),
    ),
    enabled: Type.Optional(Type.Boolean()),
  },
  {
    minProperties: 1,
  },
);

export const BotQuestionSchema = ExactObject(
  {
    waitId: Type.String({
      minLength: 1,
      maxLength: 64,
      pattern: "^[A-Za-z0-9-]+$",
    }),
    toolCallId: Type.String({
      minLength: 1,
      maxLength: 128,
    }),
    questions: Type.Array(SchemaRef("PendingQuestionItem"), {
      minItems: 1,
      maxItems: 4,
    }),
  },
  {
    description: "A question the Bot is waiting on. Answered by waitId, once.",
  },
);

export const BotApprovalSchema = ExactObject(
  {
    waitId: Type.String({
      minLength: 1,
      maxLength: 64,
      pattern: "^[A-Za-z0-9-]+$",
    }),
    toolCallId: Type.String({
      minLength: 1,
      maxLength: 128,
    }),
    toolName: Type.String({
      minLength: 1,
      maxLength: 120,
    }),
    summary: Type.String({
      minLength: 1,
      maxLength: 2000,
    }),
    canAllow: Type.Boolean(),
    alwaysCount: Type.Optional(
      Type.Integer({
        minimum: 3,
        maximum: 20,
        description:
          "Revision 57, only bot:allowed holders on an offered card. No private class key.",
      }),
    ),
  },
  {
    description:
      "A tool call the Bot is waiting to have approved. Answered once, by waitId, through POST /approvals/{approvalId}/respond, which needs approval:respond, bot:read and bot:write. canAllow false: a phone may only deny it. An offered Always answer also requires bot:allowed and scope always; other Bot cards remain once-only. The receipt acknowledges the choice, not durable grant publication.",
    allOf: [
      {
        if: {
          required: ["alwaysCount"],
        },
        then: {
          properties: {
            canAllow: {
              const: true,
            },
          },
        },
      },
    ],
  },
);

export const BotQuestionAnswerReceiptSchema = ExactObject({
  waitId: Type.String({
    minLength: 1,
    maxLength: 64,
    pattern: "^[A-Za-z0-9-]+$",
  }),
});

export const BotHandoffSchema = ExactObject(
  {
    waitId: Type.String({
      minLength: 1,
      maxLength: 64,
      pattern: "^[A-Za-z0-9-]+$",
    }),
    kind: RawSchema({
      enum: ["action", "sign_in"],
    }),
    action: Type.String({
      minLength: 1,
      maxLength: 160,
    }),
    why: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 400,
      }),
    ),
    open: Type.Optional(
      ExactObject({
        url: Type.String({
          description: "An absolute https URL with a host and no user name or password.",
          minLength: 9,
          maxLength: 2048,
          pattern: "^https://",
        }),
      }),
    ),
    takesNote: Type.Optional(
      Type.Literal(false, {
        description:
          "Contract revision 40, only for devices that also hold bot:handoff-notes: present, and false, only on a card whose answer may carry no note (one the Bot's password-or-code rule opened). Clients hide the note box for it; a note with its answer is 400 invalid_request whether or not the device was told.",
      }),
    ),
    onMac: Type.Optional(
      Type.Literal(true, {
        description:
          "Contract revision 43, only for devices that also hold bot:handoff-on-mac: present, and true, only on an action card whose step is on the Bot's own browser or computer. Such a card never carries open for any device; clients offer Finish on your Mac (POST /bots/{botId}/handoffs/{waitId}/open-on-mac), which brings the Bot's chat and its browser or computer forward on the Mac, beside Skip and Done.",
      }),
    ),
  },
  {
    description:
      "Contract revision 37, only for devices holding bot:handoffs: a step the Bot hands back to the person (Your turn: <action>), answered once by waitId with done or skipped. A sign_in hand-off is finished on the Mac; a phone may only skip it or open it on the Mac.",
  },
);

export const BotHandoffAnswerRequestSchema = ExactObject({
  outcome: RawSchema({
    enum: ["done", "skipped"],
  }),
  note: Type.Optional(
    Type.String({
      description: "What the person adds with their answer. Not blank.",
      minLength: 1,
      maxLength: 4000,
    }),
  ),
});

export const BotHandoffAnswerReceiptSchema = ExactObject({
  waitId: Type.String({
    minLength: 1,
    maxLength: 64,
    pattern: "^[A-Za-z0-9-]+$",
  }),
});

export const BotHandoffOpenOnMacReceiptSchema = ExactObject({
  waitId: Type.String({
    minLength: 1,
    maxLength: 64,
    pattern: "^[A-Za-z0-9-]+$",
  }),
  opened: Type.Boolean({
    description:
      "Whether the Mac brought the hand-off forward: the Bot's chat, and for a sign-in the Bot's own browser when it has one.",
  }),
});

export const BotRoutineModelChoiceSchema = ExactObject({
  providerId: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  modelId: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  thinkingLevel: StringEnum(["off", "minimal", "low", "medium", "high", "xhigh", "max"] as const),
});

export const BotRoutineModelSelectionSchema = RawSchema({
  oneOf: [
    {
      type: "object",
      additionalProperties: false,
      properties: {
        mode: {
          const: "inherit",
        },
      },
      required: ["mode"],
    },
    {
      type: "object",
      additionalProperties: false,
      properties: {
        mode: {
          const: "selected",
        },
        primary: {
          $ref: "#/components/schemas/BotRoutineModelChoice",
        },
        fallback: {
          $ref: "#/components/schemas/BotRoutineModelChoice",
        },
      },
      required: ["mode", "primary"],
    },
  ],
});

export const BotRoutineModelSettingsSchema = ExactObject({
  botId: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  routineId: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  revision: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  selection: SchemaRef("BotRoutineModelSelection"),
  updatedAt: Type.Integer({
    minimum: 0,
    maximum: 9007199254740991,
  }),
  lastMutationId: Type.Optional(
    Type.String({
      pattern:
        "^[a-fA-F0-9]{8}-[a-fA-F0-9]{4}-[1-8][a-fA-F0-9]{3}-[89abAB][a-fA-F0-9]{3}-[a-fA-F0-9]{12}$",
      minLength: 36,
      maxLength: 36,
    }),
  ),
});

export const BotRoutineModelSaveSchema = ExactObject({
  botId: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  routineId: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  mutationId: Type.String({
    pattern:
      "^[a-fA-F0-9]{8}-[a-fA-F0-9]{4}-[1-8][a-fA-F0-9]{3}-[89abAB][a-fA-F0-9]{3}-[a-fA-F0-9]{12}$",
    minLength: 36,
    maxLength: 36,
  }),
  expectedRevision: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  catalogRevision: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  selection: SchemaRef("BotRoutineModelSelection"),
});

export const BotRoutineModelOptionSchema = ExactObject({
  id: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  label: Type.String({
    minLength: 1,
    maxLength: 160,
    "x-aiden-max-utf8-bytes": 640,
  }),
  available: Type.Boolean(),
  supportsImages: Type.Boolean(),
  thinkingLevels: Type.Array(
    StringEnum(["off", "minimal", "low", "medium", "high", "xhigh", "max"] as const),
    {
      maxItems: 7,
      uniqueItems: true,
    },
  ),
});

export const BotRoutineModelProviderSchema = ExactObject({
  id: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  label: Type.String({
    minLength: 1,
    maxLength: 160,
    "x-aiden-max-utf8-bytes": 640,
  }),
  available: Type.Boolean(),
  models: Type.Array(SchemaRef("BotRoutineModelOption"), {
    maxItems: 512,
  }),
});

export const BotRoutineModelCatalogSchema = ExactObject({
  revision: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  providers: Type.Array(SchemaRef("BotRoutineModelProvider"), {
    maxItems: 64,
  }),
});

export const BotRoutineRunModelSchema = ExactObject({
  chosen: SchemaRef("BotRoutineModelChoice"),
  actual: SchemaRef("BotRoutineModelChoice"),
  providerLabel: Type.String({
    minLength: 1,
    maxLength: 160,
    "x-aiden-max-utf8-bytes": 640,
  }),
  modelLabel: Type.String({
    minLength: 1,
    maxLength: 160,
    "x-aiden-max-utf8-bytes": 640,
  }),
  chosenProviderLabel: Type.String({
    minLength: 1,
    maxLength: 160,
    "x-aiden-max-utf8-bytes": 640,
  }),
  chosenModelLabel: Type.String({
    minLength: 1,
    maxLength: 160,
    "x-aiden-max-utf8-bytes": 640,
  }),
  fallbackReason: Type.Optional(
    RawSchema({
      enum: ["model_unavailable", "credentials_unavailable"],
    }),
  ),
});

export const BotRoutineModelRunSchema = ExactObject(
  {
    runId: Type.String({
      pattern: "^[A-Za-z0-9._:-]{1,160}$",
      minLength: 1,
      maxLength: 160,
    }),
    submissionId: Type.Optional(
      Type.String({
        pattern: "^[1-9][0-9]{0,31}$",
        maxLength: 32,
      }),
    ),
    admittedAt: Type.Integer({
      minimum: 0,
      maximum: 9007199254740991,
    }),
    startedAt: Type.Optional(
      Type.Integer({
        minimum: 0,
        maximum: 9007199254740991,
      }),
    ),
    scheduledFor: Type.Optional(
      Type.Integer({
        minimum: 0,
        maximum: 9007199254740991,
      }),
    ),
    timezone: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 160,
        "x-aiden-max-utf8-bytes": 640,
      }),
    ),
    triggerKind: RawSchema({
      enum: ["scheduled", "manual", "event", "retry", "catch_up"],
    }),
    model: SchemaRef("BotRoutineRunModel"),
  },
  {
    allOf: [
      {
        if: {
          required: ["scheduledFor"],
        },
        then: {
          required: ["timezone"],
        },
      },
    ],
  },
);

export const BotRoutineModelRunsSchema = Type.Array(SchemaRef("BotRoutineModelRun"), {
  maxItems: 64,
});

export const BotRoutineModelResultSchema = RawSchema({
  oneOf: [
    {
      type: "object",
      additionalProperties: false,
      properties: {
        ok: {
          const: true,
        },
        settings: {
          $ref: "#/components/schemas/BotRoutineModelSettings",
        },
        mutationId: {
          type: "string",
          pattern:
            "^[a-fA-F0-9]{8}-[a-fA-F0-9]{4}-[1-8][a-fA-F0-9]{3}-[89abAB][a-fA-F0-9]{3}-[a-fA-F0-9]{12}$",
          minLength: 36,
          maxLength: 36,
        },
        replayed: {
          type: "boolean",
        },
      },
      required: ["ok", "settings", "mutationId", "replayed"],
    },
    {
      type: "object",
      additionalProperties: false,
      properties: {
        ok: {
          const: false,
        },
        code: {
          enum: ["conflict", "invalid", "unavailable", "not_found", "history_full"],
        },
        error: {
          type: "string",
          minLength: 1,
          maxLength: 160,
          "x-aiden-max-utf8-bytes": 640,
        },
        settings: {
          $ref: "#/components/schemas/BotRoutineModelSettings",
        },
      },
      required: ["ok", "code", "error"],
    },
  ],
});

export const BotRoutineModelDirectorySchema = ExactObject({
  botId: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  routines: Type.Array(
    ExactObject({
      id: Type.String({
        pattern: "^[A-Za-z0-9._:-]{1,160}$",
        minLength: 1,
        maxLength: 160,
      }),
      name: Type.String({
        minLength: 1,
        maxLength: 160,
        "x-aiden-max-utf8-bytes": 640,
      }),
      kind: RawSchema({
        enum: ["scheduled", "event", "watch"],
      }),
    }),
    {
      maxItems: 1024,
    },
  ),
});

export const BotPlanSchema = ExactObject(
  {
    planId: Type.String({
      minLength: 1,
      maxLength: 64,
      pattern: "^[A-Za-z0-9-]+$",
    }),
    status: RawSchema({
      enum: ["pending", "active", "finished", "stopped", "expired"],
    }),
    title: Type.String({
      minLength: 1,
      maxLength: 80,
      pattern:
        "^(?!\\s*$)[^\\u0000-\\u0008\\u000e-\\u001f\\u007f-\\u009f\\u00ad\\u061c\\u180e\\u200b\\u200e\\u200f\\u2028\\u2029\\u202a-\\u202e\\u2060-\\u2064\\u2066-\\u206f\\ufeff\\ufff9-\\ufffb]+$",
    }),
    why: Type.String({
      minLength: 1,
      maxLength: 300,
      pattern:
        "^(?!\\s*$)[^\\u0000-\\u0008\\u000e-\\u001f\\u007f-\\u009f\\u00ad\\u061c\\u180e\\u200b\\u200e\\u200f\\u2028\\u2029\\u202a-\\u202e\\u2060-\\u2064\\u2066-\\u206f\\ufeff\\ufff9-\\ufffb]+$",
    }),
    steps: Type.Array(
      ExactObject({
        text: Type.String({
          minLength: 1,
          maxLength: 200,
          pattern:
            "^(?!\\s*$)[^\\u0000-\\u0008\\u000e-\\u001f\\u007f-\\u009f\\u00ad\\u061c\\u180e\\u200b\\u200e\\u200f\\u2028\\u2029\\u202a-\\u202e\\u2060-\\u2064\\u2066-\\u206f\\ufeff\\ufff9-\\ufffb]+$",
        }),
        status: RawSchema({
          enum: ["pending", "done", "skipped"],
        }),
      }),
      {
        minItems: 1,
        maxItems: 10,
      },
    ),
    items: Type.Array(
      ExactObject(
        {
          line: Type.String({
            minLength: 1,
            maxLength: 120,
            pattern:
              "^(?!\\s*$)[^\\u0000-\\u0008\\u000e-\\u001f\\u007f-\\u009f\\u00ad\\u061c\\u180e\\u200b\\u200e\\u200f\\u2028\\u2029\\u202a-\\u202e\\u2060-\\u2064\\u2066-\\u206f\\ufeff\\ufff9-\\ufffb]+$",
          }),
          details: Type.Array(
            Type.String({
              minLength: 1,
              maxLength: 160,
              pattern:
                "^(?!\\s*$)[^\\u0000-\\u0008\\u000e-\\u001f\\u007f-\\u009f\\u00ad\\u061c\\u180e\\u200b\\u200e\\u200f\\u2028\\u2029\\u202a-\\u202e\\u2060-\\u2064\\u2066-\\u206f\\ufeff\\ufff9-\\ufffb]+$",
            }),
            {
              maxItems: 6,
            },
          ),
          used: Type.Optional(
            Type.Integer({
              minimum: 0,
              maximum: 25,
            }),
          ),
          max: Type.Optional(
            Type.Integer({
              minimum: 1,
              maximum: 25,
            }),
          ),
        },
        {
          dependentRequired: {
            used: ["max"],
            max: ["used"],
          },
          allOf: [
            {
              if: {
                properties: {
                  max: {
                    const: 1,
                  },
                },
                required: ["max"],
              },
              then: {
                properties: {
                  used: {
                    maximum: 1,
                  },
                },
              },
            },
            {
              if: {
                properties: {
                  max: {
                    const: 2,
                  },
                },
                required: ["max"],
              },
              then: {
                properties: {
                  used: {
                    maximum: 2,
                  },
                },
              },
            },
            {
              if: {
                properties: {
                  max: {
                    const: 3,
                  },
                },
                required: ["max"],
              },
              then: {
                properties: {
                  used: {
                    maximum: 3,
                  },
                },
              },
            },
            {
              if: {
                properties: {
                  max: {
                    const: 4,
                  },
                },
                required: ["max"],
              },
              then: {
                properties: {
                  used: {
                    maximum: 4,
                  },
                },
              },
            },
            {
              if: {
                properties: {
                  max: {
                    const: 5,
                  },
                },
                required: ["max"],
              },
              then: {
                properties: {
                  used: {
                    maximum: 5,
                  },
                },
              },
            },
            {
              if: {
                properties: {
                  max: {
                    const: 6,
                  },
                },
                required: ["max"],
              },
              then: {
                properties: {
                  used: {
                    maximum: 6,
                  },
                },
              },
            },
            {
              if: {
                properties: {
                  max: {
                    const: 7,
                  },
                },
                required: ["max"],
              },
              then: {
                properties: {
                  used: {
                    maximum: 7,
                  },
                },
              },
            },
            {
              if: {
                properties: {
                  max: {
                    const: 8,
                  },
                },
                required: ["max"],
              },
              then: {
                properties: {
                  used: {
                    maximum: 8,
                  },
                },
              },
            },
            {
              if: {
                properties: {
                  max: {
                    const: 9,
                  },
                },
                required: ["max"],
              },
              then: {
                properties: {
                  used: {
                    maximum: 9,
                  },
                },
              },
            },
            {
              if: {
                properties: {
                  max: {
                    const: 10,
                  },
                },
                required: ["max"],
              },
              then: {
                properties: {
                  used: {
                    maximum: 10,
                  },
                },
              },
            },
            {
              if: {
                properties: {
                  max: {
                    const: 11,
                  },
                },
                required: ["max"],
              },
              then: {
                properties: {
                  used: {
                    maximum: 11,
                  },
                },
              },
            },
            {
              if: {
                properties: {
                  max: {
                    const: 12,
                  },
                },
                required: ["max"],
              },
              then: {
                properties: {
                  used: {
                    maximum: 12,
                  },
                },
              },
            },
            {
              if: {
                properties: {
                  max: {
                    const: 13,
                  },
                },
                required: ["max"],
              },
              then: {
                properties: {
                  used: {
                    maximum: 13,
                  },
                },
              },
            },
            {
              if: {
                properties: {
                  max: {
                    const: 14,
                  },
                },
                required: ["max"],
              },
              then: {
                properties: {
                  used: {
                    maximum: 14,
                  },
                },
              },
            },
            {
              if: {
                properties: {
                  max: {
                    const: 15,
                  },
                },
                required: ["max"],
              },
              then: {
                properties: {
                  used: {
                    maximum: 15,
                  },
                },
              },
            },
            {
              if: {
                properties: {
                  max: {
                    const: 16,
                  },
                },
                required: ["max"],
              },
              then: {
                properties: {
                  used: {
                    maximum: 16,
                  },
                },
              },
            },
            {
              if: {
                properties: {
                  max: {
                    const: 17,
                  },
                },
                required: ["max"],
              },
              then: {
                properties: {
                  used: {
                    maximum: 17,
                  },
                },
              },
            },
            {
              if: {
                properties: {
                  max: {
                    const: 18,
                  },
                },
                required: ["max"],
              },
              then: {
                properties: {
                  used: {
                    maximum: 18,
                  },
                },
              },
            },
            {
              if: {
                properties: {
                  max: {
                    const: 19,
                  },
                },
                required: ["max"],
              },
              then: {
                properties: {
                  used: {
                    maximum: 19,
                  },
                },
              },
            },
            {
              if: {
                properties: {
                  max: {
                    const: 20,
                  },
                },
                required: ["max"],
              },
              then: {
                properties: {
                  used: {
                    maximum: 20,
                  },
                },
              },
            },
            {
              if: {
                properties: {
                  max: {
                    const: 21,
                  },
                },
                required: ["max"],
              },
              then: {
                properties: {
                  used: {
                    maximum: 21,
                  },
                },
              },
            },
            {
              if: {
                properties: {
                  max: {
                    const: 22,
                  },
                },
                required: ["max"],
              },
              then: {
                properties: {
                  used: {
                    maximum: 22,
                  },
                },
              },
            },
            {
              if: {
                properties: {
                  max: {
                    const: 23,
                  },
                },
                required: ["max"],
              },
              then: {
                properties: {
                  used: {
                    maximum: 23,
                  },
                },
              },
            },
            {
              if: {
                properties: {
                  max: {
                    const: 24,
                  },
                },
                required: ["max"],
              },
              then: {
                properties: {
                  used: {
                    maximum: 24,
                  },
                },
              },
            },
          ],
        },
      ),
      {
        minItems: 1,
        maxItems: 8,
      },
    ),
    expiresAt: Type.Optional(
      Type.String({
        format: "date-time",
      }),
    ),
    from: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 120,
        pattern:
          "^(?!\\s*$)[^\\u0000-\\u0008\\u000e-\\u001f\\u007f-\\u009f\\u00ad\\u061c\\u180e\\u200b\\u200e\\u200f\\u2028\\u2029\\u202a-\\u202e\\u2060-\\u2064\\u2066-\\u206f\\ufeff\\ufff9-\\ufffb]+$",
      }),
    ),
  },
  {
    description:
      "Revision 56, bot:plans holders only. Display-only plan with bounded text. Bot-written text is redacted; host-formatted file items disclose the enforced folder location, access mode and temporary-grant lifetime. No Bot/item IDs, authorization, runtime request identities, raw proposal, binding, model tool names or revision. Counted items carry both used and max, with used <= max.",
  },
);

export const BotPlanRespondRequestSchema = ExactObject({
  decision: RawSchema({
    enum: ["approve", "not_now", "stop"],
  }),
});

export const BotPlanRespondReceiptSchema = ExactObject({
  planId: Type.String({
    minLength: 1,
    maxLength: 64,
    pattern: "^[A-Za-z0-9-]+$",
  }),
  status: RawSchema({
    enum: ["active", "finished", "stopped", "expired"],
  }),
});

export const BotAccessRequestSchema = ExactObject(
  {
    waitId: Type.String({
      pattern: "^[A-Za-z0-9-]{1,64}$",
    }),
    target: StringEnum(["folder", "whole_mac"] as const),
    label: Type.String({
      minLength: 1,
      maxLength: 120,
      allOf: [
        {
          pattern: "\\S",
        },
        {
          not: {
            pattern: "[\\u0000-\\u001f\\u007f-\\u009f]",
          },
        },
      ],
    }),
    place: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 512,
        pattern: "^(~/|/)",
      }),
    ),
    why: Type.String({
      minLength: 1,
      maxLength: 400,
      allOf: [
        {
          pattern: "\\S",
        },
        {
          not: {
            pattern: "[\\u0000-\\u001f\\u007f-\\u009f]",
          },
        },
      ],
    }),
    choices: Type.Array(StringEnum(["not_now", "always", "once"] as const), {
      minItems: 2,
      maxItems: 3,
      uniqueItems: true,
      enum: [
        ["not_now", "once"],
        ["not_now", "always", "once"],
      ],
    }),
    approvalCount: Type.Optional(
      Type.Integer({
        minimum: 3,
        maximum: 20,
        description:
          "Revision 57. Only bot:allowed plus bot:access-requests holders, for a folder offering Always.",
      }),
    ),
  },
  {
    description:
      "Revision 55, bot:access-requests holders only. Public display card; no authorization, root identity, tool call or logical request id. Exact choices in order are [not_now, once] or, for a persistable folder, [not_now, always, once]. Whole Mac has label 'your whole Mac' and no place or always. Nonblank text, no control characters. place is a bounded display path, never an API identifier.",
    allOf: [
      {
        if: {
          properties: {
            target: {
              const: "whole_mac",
            },
          },
        },
        then: {
          properties: {
            label: {
              const: "your whole Mac",
            },
            choices: {
              const: ["not_now", "once"],
            },
          },
          not: {
            required: ["place"],
          },
        },
      },
      {
        if: {
          required: ["approvalCount"],
        },
        then: {
          properties: {
            target: {
              const: "folder",
            },
            choices: {
              const: ["not_now", "always", "once"],
            },
          },
        },
      },
    ],
  },
);

export const BotSessionEntriesPageSchema = ExactObject(
  {
    botId: Type.String({
      minLength: 1,
      maxLength: 160,
      pattern: "^[A-Za-z0-9._:-]+$",
    }),
    epoch: Type.String({
      minLength: 1,
      maxLength: 128,
      description:
        "The session the page belongs to. A page from another epoch does not join the transcript the device holds.",
    }),
    entries: Type.Array(SchemaRef("BotSessionEntry"), {
      maxItems: 200,
    }),
    hasOlder: Type.Boolean(),
  },
  {
    description: "Revision 67: one page of a Bot session's older entries.",
  },
);

export const BotQueuedWithdrawReceiptSchema = ExactObject(
  {
    submissionId: Type.String({
      pattern: "^[A-Za-z0-9._:-]{1,64}$",
    }),
    outcome: RawSchema({
      enum: ["withdrawn", "started", "gone"],
    }),
  },
  {
    description: "Revision 67: what became of a queued message.",
  },
);

export const BotSessionsSchemas: Record<string, TSchema> = {
  BotSessionState: BotSessionStateSchema,
  BotSessionStateFields: BotSessionStateFieldsSchema,
  BotSessionEntry: BotSessionEntrySchema,
  BotSession: BotSessionSchema,
  BotSessionActivity: BotSessionActivitySchema,
  BotQueuedMessage: BotQueuedMessageSchema,
  BotSessionEvent: BotSessionEventSchema,
  BotMessageRequest: BotMessageRequestSchema,
  BotMessageReceipt: BotMessageReceiptSchema,
  BotRoutineProposalRespondRequest: BotRoutineProposalRespondRequestSchema,
  BotRoutineProposalRespondResult: BotRoutineProposalRespondResultSchema,
  BotRoutineSuggestionList: BotRoutineSuggestionListSchema,
  BotRoutineNotificationList: BotRoutineNotificationListSchema,
  BotRoutineSchedule: BotRoutineScheduleSchema,
  BotRoutine: BotRoutineSchema,
  BotRoutineList: BotRoutineListSchema,
  BotRoutineCreateRequest: BotRoutineCreateRequestSchema,
  BotRoutineUpdateRequest: BotRoutineUpdateRequestSchema,
  BotQuestion: BotQuestionSchema,
  BotApproval: BotApprovalSchema,
  BotQuestionAnswerReceipt: BotQuestionAnswerReceiptSchema,
  BotHandoff: BotHandoffSchema,
  BotHandoffAnswerRequest: BotHandoffAnswerRequestSchema,
  BotHandoffAnswerReceipt: BotHandoffAnswerReceiptSchema,
  BotHandoffOpenOnMacReceipt: BotHandoffOpenOnMacReceiptSchema,
  BotRoutineModelChoice: BotRoutineModelChoiceSchema,
  BotRoutineModelSelection: BotRoutineModelSelectionSchema,
  BotRoutineModelSettings: BotRoutineModelSettingsSchema,
  BotRoutineModelSave: BotRoutineModelSaveSchema,
  BotRoutineModelOption: BotRoutineModelOptionSchema,
  BotRoutineModelProvider: BotRoutineModelProviderSchema,
  BotRoutineModelCatalog: BotRoutineModelCatalogSchema,
  BotRoutineRunModel: BotRoutineRunModelSchema,
  BotRoutineModelRun: BotRoutineModelRunSchema,
  BotRoutineModelRuns: BotRoutineModelRunsSchema,
  BotRoutineModelResult: BotRoutineModelResultSchema,
  BotRoutineModelDirectory: BotRoutineModelDirectorySchema,
  BotPlan: BotPlanSchema,
  BotPlanRespondRequest: BotPlanRespondRequestSchema,
  BotPlanRespondReceipt: BotPlanRespondReceiptSchema,
  BotAccessRequest: BotAccessRequestSchema,
  BotSessionEntriesPage: BotSessionEntriesPageSchema,
  BotQueuedWithdrawReceipt: BotQueuedWithdrawReceiptSchema,
};
