import { Type, type TSchema } from "typebox";
import { ExactObject, SchemaRef, StringEnum, RawSchema } from "../schema-primitives.js";

export const BotSemanticAvatarSchema = ExactObject({
  version: Type.Literal(1),
  shape: RawSchema({
    enum: ["wisp", "orb", "drop", "hex", "cloud", "peak", "squircle", "capsule"],
  }),
  color: RawSchema({
    enum: [
      "lilac",
      "sky",
      "mint",
      "sun",
      "periwinkle",
      "coral",
      "peach",
      "aqua",
      "rose",
      "lime",
      "plum",
      "graphite",
    ],
  }),
  eyes: Type.Optional(
    RawSchema({
      enum: ["dots", "wide", "happy", "sleepy", "focus", "wink"],
      description: "Retired in revision 25: accepted and ignored on input, never emitted.",
    }),
  ),
  detail: Type.Optional(
    RawSchema({
      enum: ["none", "halo", "orbit", "sparkles", "antenna", "bolts"],
      description: "Retired in revision 25: accepted and ignored on input, never emitted.",
    }),
  ),
});

export const BotAvatarAssetSchema = ExactObject({
  assetRevision: Type.String({
    minLength: 1,
    maxLength: 128,
    pattern: "^[A-Za-z0-9._:-]+$",
  }),
  mimeType: Type.Literal("image/png"),
  width: Type.Literal(512),
  height: Type.Literal(512),
  byteSize: Type.Integer({
    minimum: 1,
    maximum: 4194304,
  }),
});

export const BotAvatarViewSchema = ExactObject({
  semantic: SchemaRef("BotSemanticAvatar"),
  asset: Type.Optional(SchemaRef("BotAvatarAsset")),
});

export const BotHealthSchema = RawSchema({
  enum: ["ready", "degraded", "unavailable"],
});

export const BotSummarySchema = ExactObject(
  {
    id: Type.String({
      minLength: 1,
      maxLength: 160,
      pattern: "^[A-Za-z0-9._:-]+$",
    }),
    name: Type.String({
      minLength: 1,
      maxLength: 80,
    }),
    purpose: Type.String({
      maxLength: 280,
    }),
    avatar: SchemaRef("BotAvatarView"),
    health: SchemaRef("BotHealth"),
    createdAt: Type.String({
      format: "date-time",
    }),
    updatedAt: Type.String({
      format: "date-time",
    }),
    revision: Type.String({
      minLength: 1,
      maxLength: 128,
    }),
    sessionState: Type.Optional(
      RawSchema({
        description:
          "Contract revision 37: paused reaches only devices holding bot:handoffs; every other device sees a paused Bot as unavailable.",
        enum: ["idle", "running", "interrupted", "needs_model", "unavailable", "paused"],
      }),
    ),
    paused: Type.Optional(
      Type.Literal(true, {
        description:
          "Contract revision 37, only for devices holding bot:handoffs and only while the person paused the Bot (sessionState is then paused).",
      }),
    ),
    issueCount: Type.Optional(
      Type.Integer({
        description:
          "Contract revision 42, only for devices holding bot:issues and only while it is above zero: how many open Bot issues the Bot holds.",
        minimum: 1,
        maximum: 8,
      }),
    ),
    needsYou: Type.Optional(
      Type.Literal(true, {
        description:
          "Contract revision 68, only on GET /bots for devices holding bot:needs-you: an approval, a question, a hand-off or an open issue waits on the person. Sent only as true.",
      }),
    ),
    lastActiveAt: Type.Optional(
      Type.String({
        format: "date-time",
        description:
          "Contract revision 71, only on GET /bots for devices holding bot:last-active: when the Bot last did something.",
      }),
    ),
    lastTurnEnd: Type.Optional(
      RawSchema({
        enum: ["failed", "stopped"],
        description:
          "Contract revision 71, only on GET /bots for devices holding bot:last-active: how the Bot's last turn ended when it did not finish cleanly.",
      }),
    ),
  },
  {
    "x-aiden-updated-at-not-before-created-at": true,
  },
);

export const BotListSchema = ExactObject({
  bots: Type.Array(SchemaRef("BotSummary"), {
    maxItems: 256,
  }),
  maxBots: Type.Literal(256),
  messaging: Type.Optional(SchemaRef("BotMessagingSettings")),
});

export const BotCapabilityOptionSchema = ExactObject({
  id: Type.String({
    minLength: 1,
    maxLength: 128,
    pattern: "^[A-Za-z0-9._:-]+$",
  }),
  label: Type.String({
    minLength: 1,
    maxLength: 120,
  }),
  available: Type.Boolean(),
  description: Type.Optional(
    Type.String({
      maxLength: 280,
    }),
  ),
});

export const BotFileScopeOptionSchema = ExactObject({
  id: Type.String({
    minLength: 1,
    maxLength: 128,
    pattern: "^[A-Za-z0-9._:-]+$",
  }),
  label: Type.String({
    minLength: 1,
    maxLength: 120,
  }),
  available: Type.Boolean(),
  kind: RawSchema({
    enum: ["full_mac", "bot_home", "approved_location"],
  }),
  description: Type.Optional(
    Type.String({
      maxLength: 280,
    }),
  ),
});

export const BotProviderModelOptionSchema = ExactObject({
  id: Type.String({
    minLength: 1,
    maxLength: 512,
  }),
  label: Type.String({
    minLength: 1,
    maxLength: 160,
  }),
  available: Type.Boolean(),
  supportsImages: Type.Boolean(),
});

export const BotProviderOptionSchema = ExactObject({
  id: Type.String({
    minLength: 1,
    maxLength: 256,
  }),
  label: Type.String({
    minLength: 1,
    maxLength: 120,
  }),
  available: Type.Boolean(),
  models: Type.Array(SchemaRef("BotProviderModelOption"), {
    maxItems: 256,
  }),
});

export const BotCapabilityCatalogSchema = ExactObject({
  revision: Type.String({
    minLength: 1,
    maxLength: 128,
  }),
  providers: Type.Array(SchemaRef("BotProviderOption"), {
    maxItems: 64,
    "x-aiden-max-total-models": 512,
  }),
  fileScopes: Type.Array(SchemaRef("BotFileScopeOption"), {
    maxItems: 64,
  }),
  shellAvailable: Type.Boolean(),
  connections: Type.Array(SchemaRef("BotCapabilityOption"), {
    maxItems: 128,
  }),
  skillsEnabled: Type.Optional(
    Type.Boolean({
      default: true,
      description:
        "Optional global Skills gate; omission means enabled. When false, skill choices are unavailable and only authenticated retained selections may be preserved or reduced. This flag never grants runtime skill authority.",
    }),
  ),
  skills: Type.Array(SchemaRef("BotCapabilityOption"), {
    maxItems: 256,
  }),
  otherCapabilities: Type.Array(SchemaRef("BotCapabilityOption"), {
    maxItems: 128,
  }),
});

export const BotCustomSelectionSchema = ExactObject({
  providerId: Type.String({
    minLength: 1,
    maxLength: 256,
  }),
  modelId: Type.String({
    minLength: 1,
    maxLength: 512,
  }),
  fileScopeIds: Type.Array(
    Type.String({
      minLength: 1,
      maxLength: 128,
      pattern: "^[A-Za-z0-9._:-]+$",
    }),
    {
      maxItems: 64,
      uniqueItems: true,
    },
  ),
  shellEnabled: Type.Boolean(),
  connectionIds: Type.Array(
    Type.String({
      minLength: 1,
      maxLength: 128,
      pattern: "^[A-Za-z0-9._:-]+$",
    }),
    {
      maxItems: 128,
      uniqueItems: true,
    },
  ),
  skillIds: Type.Array(
    Type.String({
      minLength: 1,
      maxLength: 128,
      pattern: "^[A-Za-z0-9._:-]+$",
    }),
    {
      maxItems: 256,
      uniqueItems: true,
    },
  ),
  otherCapabilityIds: Type.Array(
    Type.String({
      minLength: 1,
      maxLength: 128,
      pattern: "^[A-Za-z0-9._:-]+$",
    }),
    {
      maxItems: 128,
      uniqueItems: true,
    },
  ),
});

export const BotAccessViewSchema = RawSchema({
  oneOf: [
    {
      type: "object",
      required: ["botId", "accessMode", "revision", "policyEpoch", "summary"],
      properties: {
        botId: {
          type: "string",
          minLength: 1,
          maxLength: 160,
          pattern: "^[A-Za-z0-9._:-]+$",
        },
        accessMode: {
          const: "full",
        },
        revision: {
          type: "string",
          minLength: 1,
          maxLength: 128,
        },
        policyEpoch: {
          type: "string",
          minLength: 1,
          maxLength: 128,
        },
        summary: {
          type: "string",
          minLength: 1,
          maxLength: 280,
        },
      },
      additionalProperties: false,
    },
    {
      type: "object",
      required: ["botId", "accessMode", "revision", "policyEpoch", "summary", "custom"],
      properties: {
        botId: {
          type: "string",
          minLength: 1,
          maxLength: 160,
          pattern: "^[A-Za-z0-9._:-]+$",
        },
        accessMode: {
          const: "custom",
        },
        revision: {
          type: "string",
          minLength: 1,
          maxLength: 128,
        },
        policyEpoch: {
          type: "string",
          minLength: 1,
          maxLength: 128,
        },
        summary: {
          type: "string",
          minLength: 1,
          maxLength: 280,
        },
        custom: {
          $ref: "#/components/schemas/BotCustomSelection",
        },
      },
      additionalProperties: false,
    },
  ],
});

export const BotAccessUpdateRequestSchema = RawSchema({
  oneOf: [
    {
      type: "object",
      required: ["accessMode", "catalogRevision", "confirmedForeground"],
      properties: {
        accessMode: {
          const: "full",
        },
        catalogRevision: {
          type: "string",
          minLength: 1,
          maxLength: 128,
        },
        confirmedForeground: {
          const: true,
        },
        providerId: {
          type: "string",
          minLength: 1,
          maxLength: 128,
        },
        modelId: {
          type: "string",
          minLength: 1,
          maxLength: 512,
        },
        visionModel: {
          oneOf: [
            {
              $ref: "#/components/schemas/BotModelSelection",
            },
            {
              type: "null",
            },
          ],
        },
      },
      dependentRequired: {
        providerId: ["modelId"],
        modelId: ["providerId"],
      },
      additionalProperties: false,
    },
    {
      type: "object",
      required: ["accessMode", "catalogRevision", "custom"],
      properties: {
        accessMode: {
          const: "custom",
        },
        catalogRevision: {
          type: "string",
          minLength: 1,
          maxLength: 128,
        },
        custom: {
          $ref: "#/components/schemas/BotCustomSelection",
        },
        visionModel: {
          oneOf: [
            {
              $ref: "#/components/schemas/BotModelSelection",
            },
            {
              type: "null",
            },
          ],
        },
      },
      additionalProperties: false,
    },
  ],
});

export const BotDetailSchema = ExactObject(
  {
    id: Type.String({
      minLength: 1,
      maxLength: 160,
      pattern: "^[A-Za-z0-9._:-]+$",
    }),
    name: Type.String({
      minLength: 1,
      maxLength: 80,
    }),
    purpose: Type.String({
      maxLength: 280,
    }),
    instructions: Type.String({
      minLength: 1,
      maxLength: 32000,
    }),
    avatar: SchemaRef("BotAvatarView"),
    health: SchemaRef("BotHealth"),
    access: SchemaRef("BotAccessView"),
    modelSelection: Type.Optional(
      ExactObject({
        providerId: Type.String({
          minLength: 1,
          maxLength: 256,
        }),
        modelId: Type.String({
          minLength: 1,
          maxLength: 512,
        }),
      }),
    ),
    visionModelSelection: Type.Optional(SchemaRef("BotModelSelection")),
    chatActivity: Type.Optional(
      SchemaRef("BotChatActivity", {
        description: "Contract revision 30, only for devices holding bot:activity.",
      }),
    ),
    sessionState: Type.Optional(
      RawSchema({
        description:
          "Present when the host advertises bot-durable-session-v1. Contract revision 37: paused reaches only devices holding bot:handoffs; every other device sees a paused Bot as unavailable.",
        enum: ["idle", "running", "interrupted", "needs_model", "unavailable", "paused"],
      }),
    ),
    paused: Type.Optional(
      Type.Boolean({
        description:
          "Contract revision 37, always present for devices holding bot:handoffs and never for others: whether the person paused the Bot.",
      }),
    ),
    createdAt: Type.String({
      format: "date-time",
    }),
    updatedAt: Type.String({
      format: "date-time",
    }),
    revision: Type.String({
      minLength: 1,
      maxLength: 128,
    }),
    botMessaging: Type.Optional(
      SchemaRef("BotMessaging", {
        description:
          "Revision 54, only for devices holding bot:messaging. Absent switches default on.",
      }),
    ),
  },
  {
    "x-aiden-updated-at-not-before-created-at": true,
  },
);

export const BotModelSelectionSchema = ExactObject({
  providerId: Type.String({
    minLength: 1,
    maxLength: 256,
  }),
  modelId: Type.String({
    minLength: 1,
    maxLength: 512,
  }),
});

export const BotCreateRequestSchema = ExactObject(
  {
    name: Type.String({
      minLength: 1,
      maxLength: 80,
    }),
    purpose: Type.Optional(
      Type.String({
        maxLength: 280,
        description:
          "Optional from contract revision 61 for a device holding bot:templates; absent means empty. Other devices must send it.",
      }),
    ),
    openingGreeting: Type.Optional(
      Type.String({
        maxLength: 2000,
        deprecated: true,
        description:
          "Retired in contract revision 27. Accepted and ignored so older clients keep working; never emitted.",
      }),
    ),
    instructions: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 32000,
        description:
          "Optional from contract revision 61 for a device holding bot:templates; absent means the starter instructions. Other devices must send it, and an empty string is still refused.",
      }),
    ),
    avatar: SchemaRef("BotSemanticAvatar"),
    access: Type.Optional(
      SchemaRef("BotAccessUpdateRequest", {
        description: "Optional.",
      }),
    ),
  },
  {
    "x-aiden-provider-model-must-be-currently-available": true,
  },
);

export const BotIdentityPatchSchema = ExactObject(
  {
    name: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 80,
      }),
    ),
    purpose: Type.Optional(
      Type.String({
        maxLength: 280,
      }),
    ),
    openingGreeting: Type.Optional(
      Type.String({
        maxLength: 2000,
        deprecated: true,
        description:
          "Retired in contract revision 27. Accepted and ignored so older clients keep working; never emitted.",
      }),
    ),
    instructions: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 32000,
      }),
    ),
    avatar: Type.Optional(SchemaRef("BotSemanticAvatar")),
    chatActivity: Type.Optional(
      SchemaRef("BotChatActivity", {
        description:
          "Contract revision 30, only on hosts announcing bot-activity-v1. Absent keeps the saved choice.",
      }),
    ),
    botMessaging: Type.Optional(SchemaRef("BotMessagingPatch")),
  },
  {
    minProperties: 1,
  },
);

export const BotConversationItemSchema = ExactObject(
  {
    chatId: Type.String({
      minLength: 1,
      maxLength: 128,
    }),
    botId: Type.String({
      minLength: 1,
      maxLength: 160,
      pattern: "^[A-Za-z0-9._:-]+$",
    }),
    title: Type.String({
      maxLength: 1024,
    }),
    preview: Type.Optional(
      Type.String({
        maxLength: 500,
      }),
    ),
    activityState: RawSchema({
      enum: ["idle", "queued", "running", "waiting_for_approval", "reconciling"],
    }),
    canRespondToApproval: Type.Boolean(),
    createdAt: Type.String({
      format: "date-time",
    }),
    updatedAt: Type.String({
      format: "date-time",
    }),
    revision: Type.String({
      minLength: 1,
      maxLength: 128,
    }),
  },
  {
    "x-aiden-updated-at-not-before-created-at": true,
    allOf: [
      {
        if: {
          required: ["canRespondToApproval"],
          properties: {
            canRespondToApproval: {
              const: true,
            },
          },
        },
        then: {
          properties: {
            activityState: {
              const: "waiting_for_approval",
            },
          },
        },
      },
    ],
  },
);

export const BotConversationPageSchema = ExactObject({
  conversations: Type.Array(SchemaRef("BotConversationItem"), {
    maxItems: 50,
  }),
  nextCursor: Type.Optional(
    Type.String({
      minLength: 1,
      maxLength: 128,
    }),
  ),
});

export const BotChatCreateRequestSchema = RawSchema({
  "x-aiden-provider-model-must-be-currently-available": true,
  oneOf: [
    {
      type: "object",
      maxProperties: 0,
      additionalProperties: false,
    },
    {
      type: "object",
      required: ["providerId", "modelId"],
      properties: {
        providerId: {
          type: "string",
          minLength: 1,
          maxLength: 256,
        },
        modelId: {
          type: "string",
          minLength: 1,
          maxLength: 512,
        },
      },
      additionalProperties: false,
    },
  ],
});

export const BotChatCreateResponseSchema = RawSchema({
  allOf: [
    {
      $ref: "#/components/schemas/Chat",
    },
    {
      type: "object",
      required: ["botId"],
    },
  ],
});

export const BotAvatarUploadRequestSchema = ExactObject({
  mimeType: RawSchema({
    enum: ["image/png", "image/jpeg"],
  }),
  data: Type.String({
    contentEncoding: "base64",
    minLength: 4,
    maxLength: 5592408,
    pattern: "^[A-Za-z0-9+/]+={0,2}$",
  }),
});

export const HostFeedBotSchema = ExactObject(
  {
    id: Type.String({
      minLength: 1,
      maxLength: 160,
      pattern: "^[A-Za-z0-9._:-]+$",
    }),
    name: Type.String({
      minLength: 1,
      maxLength: 80,
    }),
    purpose: Type.String({
      maxLength: 280,
    }),
    avatar: SchemaRef("BotAvatarView"),
    health: SchemaRef("BotHealth"),
    createdAt: Type.String({
      format: "date-time",
    }),
    updatedAt: Type.String({
      format: "date-time",
    }),
    revision: Type.String({
      minLength: 1,
      maxLength: 128,
    }),
    sessionState: Type.Optional(
      RawSchema({
        description:
          "Contract revision 37: paused reaches only devices holding bot:handoffs; every other device sees a paused Bot as unavailable.",
        enum: ["idle", "running", "interrupted", "needs_model", "unavailable", "paused"],
      }),
    ),
    paused: Type.Optional(
      Type.Literal(true, {
        description:
          "Contract revision 37, only for devices holding bot:handoffs and only while the person paused the Bot (sessionState is then paused).",
      }),
    ),
    needsYou: Type.Optional(
      Type.Literal(true, {
        description:
          "Contract revision 52: an approval, a question, a hand-off or an open issue waits on the person.",
      }),
    ),
    failed: Type.Optional(
      Type.Literal(true, {
        description:
          "Contract revision 52: the Bot's last turn was cut short, or its model cannot be used.",
      }),
    ),
    lastReplyAt: Type.Optional(
      Type.String({
        description:
          "Contract revision 52: when the Bot's newest reply with visible text arrived. Since revision 66 a host sends it for every Bot, not only Bots whose chat is open there.",
        format: "date-time",
      }),
    ),
    preview: Type.Optional(
      Type.String({
        description:
          "Contract revision 66: the one plain line the host's own Bots list shows under the Bot's name (its newest reply, else the person's newest message). No line breaks or control characters.",
        minLength: 1,
        maxLength: 140,
      }),
    ),
    summarized: Type.Optional(
      Type.Literal(true, {
        description:
          "Contract revision 66: the row's preview and lastReplyAt come from the Bot's summary, so a row with this and neither of them is a Bot with no message yet. Absent when the host could not read the summary, and on hosts before revision 66.",
      }),
    ),
  },
  {
    description:
      "A host feed Bot row: a BotSummary (without issueCount, which only phones read) plus the Inbox signals of contract revision 52 and the preview of revision 66. Each optional field is present only when it holds.",
    "x-aiden-updated-at-not-before-created-at": true,
  },
);

export const BotIssueSchema = ExactObject(
  {
    id: Type.String({
      minLength: 1,
      maxLength: 160,
      pattern: "^[A-Za-z0-9._:-]+$",
    }),
    kind: RawSchema({
      enum: [
        "preflight_failed",
        "routine_failed",
        "routine_paused",
        "run_stalled",
        "access_needed",
      ],
    }),
    title: Type.String({
      minLength: 1,
      maxLength: 80,
    }),
    body: Type.String({
      maxLength: 280,
    }),
    routineId: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 160,
        pattern: "^[A-Za-z0-9._:-]+$",
      }),
    ),
    actions: Type.Array(SchemaRef("BotIssueAction"), {
      maxItems: 2,
    }),
    createdAt: Type.String({
      format: "date-time",
    }),
    resolved: Type.Boolean({
      description: "A settled card offers no action.",
    }),
  },
  {
    description:
      'Contract revision 42 (bot:issues): one host-owned "Needs you" card. open_settings is desktop-only and never sent as an action.',
    allOf: [
      {
        if: {
          required: ["resolved"],
          properties: {
            resolved: {
              const: true,
            },
          },
        },
        then: {
          properties: {
            actions: {
              maxItems: 0,
            },
          },
        },
      },
    ],
  },
);

export const BotIssueActionSchema = ExactObject(
  {
    kind: RawSchema({
      enum: [
        "open_chat",
        "resume_routine",
        "stop_run",
        "keep_waiting",
        "allow_folder",
        "dismiss_access",
      ],
    }),
    routineId: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 160,
        pattern: "^[A-Za-z0-9._:-]+$",
        description: "Present exactly on resume_routine.",
      }),
    ),
  },
  {
    description:
      "allow_folder and dismiss_access require bot:access-requests beside bot:issues. dismiss_access is offered only on access_needed issues.",
  },
);

export const BotIssueActRequestSchema = ExactObject({
  action: SchemaRef("BotIssueAction"),
});

export const BotIssueActReceiptSchema = ExactObject({
  result: RawSchema({
    enum: ["done", "not_open"],
  }),
});

export const BotChatActivitySchema = ExactObject({
  level: RawSchema({
    enum: ["quiet", "summary", "detailed"],
  }),
  wording: RawSchema({
    enum: ["follows", "thinking"],
  }),
});

export const BotMemoryEntrySchema = ExactObject({
  id: Type.String({
    pattern: "^[0-9a-f]{16}$",
    description:
      "First 16 hex of sha256(target + NUL + text): a stale id never overwrites newer text.",
  }),
  text: Type.String({
    minLength: 1,
    maxLength: 500,
  }),
});

export const BotMemoryStoreSchema = ExactObject({
  entries: Type.Array(SchemaRef("BotMemoryEntry"), {
    maxItems: 64,
  }),
  usedChars: Type.Integer({
    minimum: 0,
  }),
  limitChars: Type.Integer({
    minimum: 1,
  }),
  overBudget: Type.Boolean(),
});

export const BotMemorySchema = ExactObject({
  botId: Type.String({
    minLength: 1,
    maxLength: 160,
    pattern: "^[A-Za-z0-9._:-]+$",
  }),
  revision: Type.String({
    pattern: "^[0-9a-f]{16}$",
  }),
  readable: Type.Boolean(),
  memory: SchemaRef("BotMemoryStore"),
  user: SchemaRef("BotMemoryStore"),
  updatedAt: RawSchema({
    type: ["string", "null"],
    format: "date-time",
  }),
});

export const BotMemoryEditRequestSchema = ExactObject({
  edit: RawSchema({
    oneOf: [
      {
        type: "object",
        required: ["kind", "target", "entryId", "text"],
        properties: {
          kind: {
            const: "replace",
          },
          target: {
            enum: ["memory", "user"],
          },
          entryId: {
            type: "string",
            pattern: "^[0-9a-f]{16}$",
          },
          text: {
            type: "string",
            minLength: 1,
            maxLength: 500,
          },
        },
        additionalProperties: false,
      },
      {
        type: "object",
        required: ["kind", "target", "entryId"],
        properties: {
          kind: {
            const: "remove",
          },
          target: {
            enum: ["memory", "user"],
          },
          entryId: {
            type: "string",
            pattern: "^[0-9a-f]{16}$",
          },
        },
        additionalProperties: false,
      },
      {
        type: "object",
        required: ["kind"],
        properties: {
          kind: {
            const: "clear",
          },
        },
        additionalProperties: false,
      },
    ],
  }),
});

export const BotMemoryEditResponseSchema = ExactObject({
  ok: Type.Literal(true),
  view: SchemaRef("BotMemory"),
});

export const BotConnectionRequestSchema = ExactObject({
  pluginId: Type.String({
    minLength: 1,
    maxLength: 64,
  }),
});

export const BotConnectionRequestReceiptSchema = ExactObject({
  pluginId: Type.String({
    minLength: 1,
    maxLength: 64,
  }),
  name: Type.String({
    maxLength: 80,
  }),
  status: Type.Literal("sent"),
});

export const BotConnectionChipSchema = ExactObject({
  pluginId: Type.String({
    minLength: 1,
    maxLength: 64,
  }),
  name: Type.String({
    maxLength: 80,
  }),
  iconId: Type.String({
    maxLength: 64,
  }),
});

export const BotPresetSchema = ExactObject({
  id: Type.String({
    minLength: 1,
    maxLength: 64,
  }),
  name: Type.String({
    maxLength: 80,
  }),
  subtitle: Type.String({
    maxLength: 120,
  }),
  avatar: ExactObject({
    version: Type.Literal(1),
    shape: RawSchema({
      enum: ["wisp", "orb", "drop", "hex", "cloud", "peak", "squircle", "capsule"],
    }),
    color: RawSchema({
      enum: [
        "lilac",
        "sky",
        "mint",
        "sun",
        "periwinkle",
        "coral",
        "peach",
        "aqua",
        "rose",
        "lime",
        "plum",
        "graphite",
      ],
    }),
  }),
  suggestedConnections: Type.Array(SchemaRef("BotConnectionChip"), {
    maxItems: 8,
  }),
  suggestedRoutine: Type.Optional(
    ExactObject({
      name: Type.String({
        maxLength: 80,
      }),
      label: Type.String({
        maxLength: 120,
      }),
    }),
  ),
});

export const BotPresetListSchema = ExactObject({
  presets: Type.Array(SchemaRef("BotPreset"), {
    maxItems: 8,
  }),
});

export const BotPresetCreateRequestSchema = ExactObject({
  presetId: Type.String({
    minLength: 1,
    maxLength: 64,
  }),
});

export const BotPresetCreateResultSchema = ExactObject({
  created: Type.Boolean(),
  bot: SchemaRef("BotSummary"),
});

export const BotConnectorWatchConditionSchema = RawSchema({
  oneOf: [
    {
      type: "object",
      additionalProperties: false,
      properties: {
        kind: {
          const: "email",
        },
        sender: {
          type: "string",
          minLength: 1,
          maxLength: 200,
          "x-aiden-utf16-max": 200,
        },
        subject: {
          type: "string",
          minLength: 1,
          maxLength: 200,
          "x-aiden-utf16-max": 200,
        },
        unreadOnly: {
          type: "boolean",
        },
      },
      required: ["kind", "unreadOnly"],
    },
    {
      type: "object",
      additionalProperties: false,
      properties: {
        kind: {
          const: "calendar",
        },
        lookAheadMinutes: {
          type: "integer",
          minimum: 15,
          maximum: 1440,
        },
        timezone: {
          type: "string",
          minLength: 1,
          maxLength: 100,
          "x-aiden-utf16-max": 100,
        },
      },
      required: ["kind", "lookAheadMinutes", "timezone"],
    },
  ],
});

export const BotConnectorWatchSourceSchema = ExactObject({
  providerLabel: Type.String({
    minLength: 1,
    maxLength: 500,
    "x-aiden-utf16-max": 500,
  }),
  accountLabel: Type.String({
    minLength: 1,
    maxLength: 500,
    "x-aiden-utf16-max": 500,
  }),
  resourceLabel: Type.String({
    minLength: 1,
    maxLength: 500,
    "x-aiden-utf16-max": 500,
  }),
});

export const BotOpenWorkSourceSchema = RawSchema({
  oneOf: [
    {
      type: "object",
      additionalProperties: false,
      properties: {
        kind: {
          const: "person",
        },
      },
      required: ["kind"],
    },
    {
      type: "object",
      additionalProperties: false,
      properties: {
        kind: {
          const: "person",
        },
        submissionId: {
          type: "string",
          pattern: "^[1-9][0-9]{0,31}$",
          maxLength: 32,
        },
        entryId: {
          type: "string",
          pattern: "^[1-9][0-9]{0,31}$",
          maxLength: 32,
        },
      },
      required: ["kind", "submissionId", "entryId"],
    },
    {
      type: "object",
      additionalProperties: false,
      properties: {
        kind: {
          const: "routine",
        },
        submissionId: {
          type: "string",
          pattern: "^[1-9][0-9]{0,31}$",
          maxLength: 32,
        },
        entryId: {
          type: "string",
          pattern: "^[1-9][0-9]{0,31}$",
          maxLength: 32,
        },
        routineId: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
        runId: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
      },
      required: ["kind", "submissionId", "entryId", "routineId", "runId"],
    },
    {
      type: "object",
      additionalProperties: false,
      properties: {
        kind: {
          const: "peer",
        },
        exchangeId: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
        role: {
          enum: ["incoming", "outgoing"],
        },
        peerBotId: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
      },
      required: ["kind", "exchangeId", "role", "peerBotId"],
    },
    {
      type: "object",
      additionalProperties: false,
      properties: {
        kind: {
          const: "peer",
        },
        exchangeId: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
        role: {
          enum: ["incoming", "outgoing"],
        },
        peerBotId: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
        submissionId: {
          type: "string",
          pattern: "^[1-9][0-9]{0,31}$",
          maxLength: 32,
        },
        entryId: {
          type: "string",
          pattern: "^[1-9][0-9]{0,31}$",
          maxLength: 32,
        },
      },
      required: ["kind", "exchangeId", "role", "peerBotId", "submissionId", "entryId"],
    },
  ],
});

export const BotOpenWorkLinkSchema = RawSchema({
  oneOf: [
    {
      type: "object",
      additionalProperties: false,
      properties: {
        kind: {
          type: "string",
          enum: ["source", "result"],
        },
        submissionId: {
          type: "string",
          pattern: "^[1-9][0-9]{0,31}$",
          maxLength: 32,
        },
        entryId: {
          type: "string",
          pattern: "^[1-9][0-9]{0,31}$",
          maxLength: 32,
        },
      },
      required: ["kind", "submissionId", "entryId"],
    },
    {
      type: "object",
      additionalProperties: false,
      properties: {
        kind: {
          const: "routine",
        },
        routineId: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
        runId: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
      },
      required: ["kind", "routineId", "runId"],
    },
    {
      type: "object",
      additionalProperties: false,
      properties: {
        kind: {
          const: "issue",
        },
        issueId: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
      },
      required: ["kind", "issueId"],
    },
    {
      type: "object",
      additionalProperties: false,
      properties: {
        kind: {
          const: "peer",
        },
        exchangeId: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
        peerBotId: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
      },
      required: ["kind", "exchangeId", "peerBotId"],
    },
  ],
});

export const BotOpenWorkExecutionSchema = ExactObject({
  state: StringEnum(["idle", "queued", "running", "interrupted", "stopping"] as const),
  canStop: Type.Boolean(),
  blockedReason: Type.Optional(
    StringEnum(["mixed_inputs", "not_linked", "host_unavailable"] as const),
  ),
});

export const BotOpenWorkStopReceiptSchema = ExactObject({
  mutationId: Type.String({
    pattern:
      "^[a-fA-F0-9]{8}-[a-fA-F0-9]{4}-[1-8][a-fA-F0-9]{3}-[89abAB][a-fA-F0-9]{3}-[a-fA-F0-9]{12}$",
    minLength: 36,
    maxLength: 36,
  }),
  state: StringEnum([
    "requested",
    "stopped",
    "already_finished",
    "not_running",
    "uncertain",
    "blocked",
  ] as const),
  requestedAt: Type.Integer({
    minimum: 0,
    maximum: 9007199254740991,
  }),
  finishedAt: Type.Optional(
    Type.Integer({
      minimum: 0,
      maximum: 9007199254740991,
    }),
  ),
  reason: Type.Optional(
    StringEnum(["mixed_inputs", "host_unavailable", "deadline", "source_missing"] as const),
  ),
});

export const BotOpenWorkUndoOptionSchema = ExactObject({
  mutationId: Type.String({
    pattern:
      "^[a-fA-F0-9]{8}-[a-fA-F0-9]{4}-[1-8][a-fA-F0-9]{3}-[89abAB][a-fA-F0-9]{3}-[a-fA-F0-9]{12}$",
    minLength: 36,
    maxLength: 36,
  }),
  itemId: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  expectedRevision: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  expiresAt: Type.Integer({
    minimum: 0,
    maximum: 9007199254740991,
  }),
});

export const BotOpenWorkItemSchema = ExactObject(
  {
    id: Type.String({
      pattern: "^[A-Za-z0-9._:-]{1,160}$",
      minLength: 1,
      maxLength: 160,
    }),
    revision: Type.String({
      pattern: "^[A-Za-z0-9._:-]{1,160}$",
      minLength: 1,
      maxLength: 160,
    }),
    title: Type.String({
      minLength: 1,
      maxLength: 160,
      description: "At most160 Unicode scalars and640 UTF-8 bytes; well-formed Unicode.",
    }),
    note: Type.String({
      maxLength: 1000,
      description: "At most1000 Unicode scalars and2048 UTF-8 bytes; may be empty.",
    }),
    state: StringEnum(["open", "waiting", "done", "dismissed"] as const),
    waitingReason: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 160,
        description: "At most160 Unicode scalars and640 UTF-8 bytes; well-formed Unicode.",
      }),
    ),
    createdAt: Type.Integer({
      minimum: 0,
      maximum: 9007199254740991,
    }),
    updatedAt: Type.Integer({
      minimum: 0,
      maximum: 9007199254740991,
    }),
    source: SchemaRef("BotOpenWorkSource"),
    links: Type.Array(SchemaRef("BotOpenWorkLink"), {
      maxItems: 4,
    }),
    completion: Type.Optional(
      ExactObject({
        by: StringEnum(["person", "bot"] as const),
        at: Type.Integer({
          minimum: 0,
          maximum: 9007199254740991,
        }),
        result: Type.Optional(
          ExactObject({
            submissionId: Type.String({
              pattern: "^[1-9][0-9]{0,31}$",
              maxLength: 32,
            }),
            entryId: Type.String({
              pattern: "^[1-9][0-9]{0,31}$",
              maxLength: 32,
            }),
          }),
        ),
      }),
    ),
    execution: SchemaRef("BotOpenWorkExecution"),
    lastStop: Type.Optional(SchemaRef("BotOpenWorkStopReceipt")),
  },
  {
    allOf: [
      {
        if: {
          properties: {
            state: {
              const: "waiting",
            },
          },
        },
        then: {
          required: ["waitingReason"],
        },
        else: {
          not: {
            required: ["waitingReason"],
          },
        },
      },
    ],
  },
);

export const BotOpenWorkSnapshotSchema = ExactObject(
  {
    botId: Type.String({
      pattern: "^[A-Za-z0-9._:-]{1,160}$",
      minLength: 1,
      maxLength: 160,
    }),
    revision: Type.String({
      pattern: "^[A-Za-z0-9._:-]{1,160}$",
      minLength: 1,
      maxLength: 160,
    }),
    items: Type.Array(SchemaRef("BotOpenWorkItem"), {
      maxItems: 192,
    }),
    undo: Type.Array(SchemaRef("BotOpenWorkUndoOption"), {
      maxItems: 192,
    }),
  },
  {
    description:
      "Complete serialized response is at most900 KiB. At most64 active and128 terminal items; revisions are opaque strings and live execution may change at equal revision.",
  },
);

export const BotOpenWorkMutationSchema = RawSchema({
  oneOf: [
    {
      type: "object",
      additionalProperties: false,
      properties: {
        mutationId: {
          type: "string",
          pattern:
            "^[a-fA-F0-9]{8}-[a-fA-F0-9]{4}-[1-8][a-fA-F0-9]{3}-[89abAB][a-fA-F0-9]{3}-[a-fA-F0-9]{12}$",
          minLength: 36,
          maxLength: 36,
        },
        expectedRevision: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
        action: {
          const: "add",
        },
        title: {
          type: "string",
          minLength: 1,
          maxLength: 160,
          description: "At most160 Unicode scalars and640 UTF-8 bytes; well-formed Unicode.",
        },
        note: {
          type: "string",
          maxLength: 1000,
          description: "At most1000 Unicode scalars and2048 UTF-8 bytes; may be empty.",
        },
      },
      required: ["mutationId", "expectedRevision", "action", "title"],
    },
    {
      type: "object",
      additionalProperties: false,
      properties: {
        mutationId: {
          type: "string",
          pattern:
            "^[a-fA-F0-9]{8}-[a-fA-F0-9]{4}-[1-8][a-fA-F0-9]{3}-[89abAB][a-fA-F0-9]{3}-[a-fA-F0-9]{12}$",
          minLength: 36,
          maxLength: 36,
        },
        expectedRevision: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
        action: {
          const: "edit",
        },
        id: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
        patch: {
          type: "object",
          additionalProperties: false,
          properties: {
            title: {
              type: "string",
              minLength: 1,
              maxLength: 160,
              description: "At most160 Unicode scalars and640 UTF-8 bytes; well-formed Unicode.",
            },
            note: {
              type: "string",
              maxLength: 1000,
              description: "At most1000 Unicode scalars and2048 UTF-8 bytes; may be empty.",
            },
            state: {
              type: "string",
              enum: ["open", "waiting", "done", "dismissed"],
            },
            waitingReason: {
              type: "string",
              minLength: 1,
              maxLength: 160,
              description: "At most160 Unicode scalars and640 UTF-8 bytes; well-formed Unicode.",
            },
          },
          required: [],
          minProperties: 1,
          allOf: [
            {
              if: {
                required: ["state"],
                properties: {
                  state: {
                    const: "waiting",
                  },
                },
              },
              then: {
                required: ["waitingReason"],
              },
            },
            {
              if: {
                required: ["state"],
                properties: {
                  state: {
                    enum: ["open", "done", "dismissed"],
                  },
                },
              },
              then: {
                not: {
                  required: ["waitingReason"],
                },
              },
            },
          ],
        },
      },
      required: ["mutationId", "expectedRevision", "action", "id", "patch"],
    },
    {
      type: "object",
      additionalProperties: false,
      properties: {
        mutationId: {
          type: "string",
          pattern:
            "^[a-fA-F0-9]{8}-[a-fA-F0-9]{4}-[1-8][a-fA-F0-9]{3}-[89abAB][a-fA-F0-9]{3}-[a-fA-F0-9]{12}$",
          minLength: 36,
          maxLength: 36,
        },
        expectedRevision: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
        action: {
          type: "string",
          enum: ["dismiss", "stop", "stop_and_dismiss"],
        },
        id: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
      },
      required: ["mutationId", "expectedRevision", "action", "id"],
    },
    {
      type: "object",
      additionalProperties: false,
      properties: {
        mutationId: {
          type: "string",
          pattern:
            "^[a-fA-F0-9]{8}-[a-fA-F0-9]{4}-[1-8][a-fA-F0-9]{3}-[89abAB][a-fA-F0-9]{3}-[a-fA-F0-9]{12}$",
          minLength: 36,
          maxLength: 36,
        },
        expectedRevision: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
        action: {
          const: "undo",
        },
        undoOf: {
          type: "string",
          pattern:
            "^[a-fA-F0-9]{8}-[a-fA-F0-9]{4}-[1-8][a-fA-F0-9]{3}-[89abAB][a-fA-F0-9]{3}-[a-fA-F0-9]{12}$",
          minLength: 36,
          maxLength: 36,
        },
      },
      required: ["mutationId", "expectedRevision", "action", "undoOf"],
    },
  ],
});

export const BotOpenWorkResultSchema = RawSchema({
  oneOf: [
    {
      type: "object",
      additionalProperties: false,
      properties: {
        ok: {
          const: true,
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
        itemId: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
        snapshot: {
          $ref: "#/components/schemas/BotOpenWorkSnapshot",
        },
        undo: {
          $ref: "#/components/schemas/BotOpenWorkUndoOption",
        },
        stop: {
          $ref: "#/components/schemas/BotOpenWorkStopReceipt",
        },
      },
      required: ["ok", "mutationId", "replayed", "snapshot"],
    },
    {
      type: "object",
      additionalProperties: false,
      properties: {
        ok: {
          const: false,
        },
        code: {
          type: "string",
          enum: [
            "invalid",
            "not_found",
            "stale",
            "active_full",
            "history_full",
            "receipts_full",
            "mutation_conflict",
            "undo_conflict",
            "undo_expired",
            "mixed_inputs",
            "unavailable",
            "deleted",
          ],
        },
        error: {
          type: "string",
          minLength: 1,
          maxLength: 280,
        },
        snapshot: {
          $ref: "#/components/schemas/BotOpenWorkSnapshot",
        },
      },
      required: ["ok", "code", "error"],
    },
  ],
});

export const BotOpenWorkEvidenceSchema = ExactObject({
  itemId: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  kind: StringEnum(["source", "result"] as const),
  submissionId: Type.String({
    pattern: "^[1-9][0-9]{0,31}$",
    maxLength: 32,
  }),
  entryId: Type.String({
    pattern: "^[1-9][0-9]{0,31}$",
    maxLength: 32,
  }),
  title: Type.String({
    minLength: 1,
    maxLength: 160,
    description: "At most160 Unicode scalars and640 UTF-8 bytes; well-formed Unicode.",
  }),
  text: Type.String({
    maxLength: 32768,
    description: "At most32768 UTF-8 bytes; truncated explicitly identifies an excerpt.",
  }),
  truncated: Type.Boolean(),
  createdAt: Type.Optional(
    Type.Integer({
      minimum: 0,
      maximum: 9007199254740991,
    }),
  ),
});

export const BotConnectorWatchSchema = ExactObject({
  id: Type.String({
    format: "uuid",
    pattern: "^[0-9a-fA-F-]{36}$",
    maxLength: 36,
  }),
  botId: Type.String({
    minLength: 1,
    maxLength: 160,
    "x-aiden-utf16-max": 160,
  }),
  revision: Type.String({
    pattern: "^[0-9]{1,32}$",
  }),
  name: Type.String({
    minLength: 1,
    maxLength: 120,
    "x-aiden-utf16-max": 120,
  }),
  prompt: Type.String({
    minLength: 1,
    maxLength: 32768,
    "x-aiden-utf16-max": 32768,
  }),
  templateId: RawSchema({
    enum: ["mail_messages", "calendar_upcoming"],
  }),
  condition: SchemaRef("BotConnectorWatchCondition"),
  everyMinutes: RawSchema({
    enum: [15, 30, 60],
  }),
  source: SchemaRef("BotConnectorWatchSource"),
  enabled: Type.Boolean(),
  state: RawSchema({
    enum: ["waiting", "empty", "unchanged", "changed", "error", "paused"],
  }),
  lastCheckAt: Type.Optional(
    Type.Integer({
      minimum: 0,
    }),
  ),
  nextCheckAt: Type.Optional(
    Type.Integer({
      minimum: 0,
    }),
  ),
  lastRunAt: Type.Optional(
    Type.Integer({
      minimum: 0,
    }),
  ),
  lastError: Type.Optional(
    Type.String({
      minLength: 1,
      maxLength: 200,
      "x-aiden-utf16-max": 200,
    }),
  ),
});

export const BotConnectorWatchListSchema = ExactObject({
  supported: Type.Boolean(),
  unavailableReason: Type.Optional(
    Type.String({
      minLength: 1,
      maxLength: 200,
      "x-aiden-utf16-max": 200,
    }),
  ),
  templates: Type.Array(
    ExactObject({
      id: RawSchema({
        enum: ["mail_messages", "calendar_upcoming"],
      }),
      kind: RawSchema({
        enum: ["email", "calendar"],
      }),
      title: Type.String({
        minLength: 1,
        maxLength: 500,
        "x-aiden-utf16-max": 500,
      }),
      description: Type.String({
        minLength: 1,
        maxLength: 500,
        "x-aiden-utf16-max": 500,
      }),
      available: Type.Boolean(),
      unavailableReason: Type.Optional(
        Type.String({
          minLength: 1,
          maxLength: 200,
          "x-aiden-utf16-max": 200,
        }),
      ),
      intervals: Type.Array(
        RawSchema({
          enum: [15, 30, 60],
        }),
        {
          maxItems: 3,
        },
      ),
    }),
    {
      maxItems: 2,
    },
  ),
  watches: Type.Array(SchemaRef("BotConnectorWatch"), {
    maxItems: 16,
  }),
});

export const BotConnectorWatchSourceListSchema = ExactObject({
  choices: Type.Array(
    ExactObject({
      id: Type.String({
        format: "uuid",
        pattern: "^[0-9a-fA-F-]{36}$",
        maxLength: 36,
      }),
      templateId: RawSchema({
        enum: ["mail_messages", "calendar_upcoming"],
      }),
      providerLabel: Type.String({
        minLength: 1,
        maxLength: 500,
        "x-aiden-utf16-max": 500,
      }),
      accountLabel: Type.String({
        minLength: 1,
        maxLength: 500,
        "x-aiden-utf16-max": 500,
      }),
      resourceLabel: Type.String({
        minLength: 1,
        maxLength: 500,
        "x-aiden-utf16-max": 500,
      }),
      available: Type.Boolean(),
      unavailableReason: Type.Optional(
        Type.String({
          minLength: 1,
          maxLength: 200,
          "x-aiden-utf16-max": 200,
        }),
      ),
    }),
    {
      maxItems: 500,
    },
  ),
  unavailableReasons: Type.Array(
    Type.String({
      minLength: 1,
      maxLength: 200,
      "x-aiden-utf16-max": 200,
    }),
    {
      maxItems: 16,
    },
  ),
});

export const BotConnectorWatchTestResultSchema = ExactObject({
  checkedAt: Type.Integer({
    minimum: 0,
  }),
  result: RawSchema({
    enum: ["baseline", "empty", "unchanged", "changed"],
  }),
  itemCount: Type.Integer({
    minimum: 0,
    maximum: 250,
  }),
  changeCount: Type.Integer({
    minimum: 0,
    maximum: 250,
  }),
  preview: Type.Array(
    Type.String({
      minLength: 1,
      maxLength: 500,
      "x-aiden-utf16-max": 500,
    }),
    {
      maxItems: 8,
    },
  ),
});

export const BotConnectorWatchRemovalSchema = ExactObject({
  id: Type.String({
    format: "uuid",
    pattern: "^[0-9a-fA-F-]{36}$",
    maxLength: 36,
  }),
  revision: Type.String({
    pattern: "^deleted:[0-9]{1,32}$",
  }),
  removed: Type.Boolean(),
});

export const BotConnectorWatchRunResultSchema = ExactObject({
  id: Type.String({
    format: "uuid",
    pattern: "^[0-9a-fA-F-]{36}$",
    maxLength: 36,
  }),
  revision: Type.String({
    pattern: "^[0-9]{1,32}$",
  }),
  admitted: Type.Boolean(),
});

export const BotConnectorWatchCreateRequestSchema = ExactObject({
  name: Type.String({
    minLength: 1,
    maxLength: 120,
    "x-aiden-utf16-max": 120,
  }),
  prompt: Type.String({
    minLength: 1,
    maxLength: 32768,
    "x-aiden-utf16-max": 32768,
  }),
  condition: SchemaRef("BotConnectorWatchCondition"),
  everyMinutes: RawSchema({
    enum: [15, 30, 60],
  }),
  sourceChoiceId: Type.String({
    format: "uuid",
    pattern: "^[0-9a-fA-F-]{36}$",
    maxLength: 36,
  }),
  mutationId: Type.String({
    format: "uuid",
    pattern: "^[0-9a-fA-F-]{36}$",
    maxLength: 36,
  }),
});

export const BotConnectorWatchUpdateRequestSchema = ExactObject({
  name: Type.String({
    minLength: 1,
    maxLength: 120,
    "x-aiden-utf16-max": 120,
  }),
  prompt: Type.String({
    minLength: 1,
    maxLength: 32768,
    "x-aiden-utf16-max": 32768,
  }),
  condition: SchemaRef("BotConnectorWatchCondition"),
  everyMinutes: RawSchema({
    enum: [15, 30, 60],
  }),
  sourceChoiceId: Type.Optional(
    Type.String({
      format: "uuid",
      pattern: "^[0-9a-fA-F-]{36}$",
      maxLength: 36,
    }),
  ),
  mutationId: Type.String({
    format: "uuid",
    pattern: "^[0-9a-fA-F-]{36}$",
    maxLength: 36,
  }),
  expectedRevision: Type.String({
    pattern: "^[0-9]{1,32}$",
  }),
});

export const BotConnectorWatchIdentityRequestSchema = ExactObject({
  mutationId: Type.String({
    format: "uuid",
    pattern: "^[0-9a-fA-F-]{36}$",
    maxLength: 36,
  }),
  expectedRevision: Type.String({
    pattern: "^[0-9]{1,32}$",
  }),
});

export const BotConnectorWatchEnableRequestSchema = ExactObject({
  mutationId: Type.String({
    format: "uuid",
    pattern: "^[0-9a-fA-F-]{36}$",
    maxLength: 36,
  }),
  expectedRevision: Type.String({
    pattern: "^[0-9]{1,32}$",
  }),
  enabled: Type.Boolean(),
});

export const BotConnectorWatchTestRequestSchema = RawSchema({
  oneOf: [
    {
      type: "object",
      additionalProperties: false,
      properties: {
        id: {
          type: "string",
          format: "uuid",
          pattern: "^[0-9a-fA-F-]{36}$",
          maxLength: 36,
        },
        expectedRevision: {
          type: "string",
          pattern: "^[0-9]{1,32}$",
        },
      },
      required: ["id", "expectedRevision"],
    },
    {
      type: "object",
      additionalProperties: false,
      properties: {
        sourceChoiceId: {
          type: "string",
          format: "uuid",
          pattern: "^[0-9a-fA-F-]{36}$",
          maxLength: 36,
        },
        condition: {
          $ref: "#/components/schemas/BotConnectorWatchCondition",
        },
      },
      required: ["sourceChoiceId", "condition"],
    },
  ],
});

export const BotExecutionResumeStatusSchema = ExactObject(
  {
    requiresUnknownCostAcknowledgement: Type.Boolean(),
    interruptedSubmissionId: Type.Optional(
      Type.String({
        pattern: "^[1-9][0-9]{0,31}$",
        minLength: 1,
        maxLength: 32,
      }),
    ),
    costReceiptId: Type.Optional(
      Type.String({
        pattern: "^cost_[a-f0-9]{64}$",
        minLength: 69,
        maxLength: 69,
      }),
    ),
  },
  {
    allOf: [
      {
        if: {
          properties: {
            requiresUnknownCostAcknowledgement: {
              const: true,
            },
          },
          required: ["requiresUnknownCostAcknowledgement"],
        },
        then: {
          required: ["interruptedSubmissionId", "costReceiptId"],
        },
        else: {
          not: {
            required: ["costReceiptId"],
          },
        },
      },
    ],
  },
);

export const BotResumeRequestSchema = RawSchema({
  oneOf: [
    {
      type: "object",
      additionalProperties: false,
      maxProperties: 0,
    },
    {
      type: "object",
      additionalProperties: false,
      required: ["acknowledgeUnknownCost", "expectedSubmissionId", "expectedCostReceiptId"],
      properties: {
        acknowledgeUnknownCost: {
          const: true,
        },
        expectedSubmissionId: {
          type: "string",
          pattern: "^[1-9][0-9]{0,31}$",
          minLength: 1,
          maxLength: 32,
        },
        expectedCostReceiptId: {
          type: "string",
          pattern: "^cost_[a-f0-9]{64}$",
          minLength: 69,
          maxLength: 69,
        },
      },
    },
  ],
  description:
    "Confirmed unknown-cost Resume requires bot:routine-models, the exact interrupted input and opaque cost receipt returned by status. Ordinary Resume keeps an empty body. A stale token cannot acknowledge a later receipt, including on the same input.",
});

export const BotPeerIdentitySchema = ExactObject({
  botId: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  name: Type.String({
    minLength: 1,
    maxLength: 160,
  }),
});

export const BotPeerPairSchema = ExactObject({
  id: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  revision: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  peer: SchemaRef("BotPeerIdentity"),
  approvedAt: Type.Integer({
    minimum: 0,
    maximum: 9007199254740991,
  }),
});

export const BotPeerSettingsSchema = ExactObject({
  botId: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  revision: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  routingDescription: Type.String({
    minLength: 0,
    maxLength: 1000,
  }),
  pairs: Type.Array(SchemaRef("BotPeerPair"), {
    maxItems: 128,
  }),
  updatedAt: Type.Integer({
    minimum: 0,
    maximum: 9007199254740991,
  }),
  lastMutationId: Type.Optional(
    Type.String({
      pattern:
        "^[a-fA-F0-9]{8}-[a-fA-F0-9]{4}-[1-8][a-fA-F0-9]{3}-[89abAB][a-fA-F0-9]{3}-[a-fA-F0-9]{12}$",
    }),
  ),
});

export const BotPeerCatalogSchema = ExactObject({
  botId: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  revision: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  bots: Type.Array(
    ExactObject({
      botId: Type.String({
        pattern: "^[A-Za-z0-9._:-]{1,160}$",
        minLength: 1,
        maxLength: 160,
      }),
      name: Type.String({
        minLength: 1,
        maxLength: 160,
      }),
      available: Type.Boolean(),
    }),
    {
      maxItems: 128,
    },
  ),
});

export const BotPeerMutationSchema = RawSchema({
  oneOf: [
    {
      type: "object",
      additionalProperties: false,
      properties: {
        botId: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
        mutationId: {
          type: "string",
          pattern:
            "^[a-fA-F0-9]{8}-[a-fA-F0-9]{4}-[1-8][a-fA-F0-9]{3}-[89abAB][a-fA-F0-9]{3}-[a-fA-F0-9]{12}$",
        },
        expectedRevision: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
        action: {
          const: "describe",
        },
        routingDescription: {
          type: "string",
          minLength: 0,
          maxLength: 1000,
        },
      },
      required: ["botId", "mutationId", "expectedRevision", "action", "routingDescription"],
    },
    {
      type: "object",
      additionalProperties: false,
      properties: {
        botId: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
        mutationId: {
          type: "string",
          pattern:
            "^[a-fA-F0-9]{8}-[a-fA-F0-9]{4}-[1-8][a-fA-F0-9]{3}-[89abAB][a-fA-F0-9]{3}-[a-fA-F0-9]{12}$",
        },
        expectedRevision: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
        action: {
          const: "approve",
        },
        catalogRevision: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
        peerBotId: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
      },
      required: [
        "botId",
        "mutationId",
        "expectedRevision",
        "action",
        "catalogRevision",
        "peerBotId",
      ],
    },
    {
      type: "object",
      additionalProperties: false,
      properties: {
        botId: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
        mutationId: {
          type: "string",
          pattern:
            "^[a-fA-F0-9]{8}-[a-fA-F0-9]{4}-[1-8][a-fA-F0-9]{3}-[89abAB][a-fA-F0-9]{3}-[a-fA-F0-9]{12}$",
        },
        expectedRevision: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
        action: {
          const: "revoke",
        },
        pairId: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
        pairRevision: {
          type: "string",
          pattern: "^[A-Za-z0-9._:-]{1,160}$",
          minLength: 1,
          maxLength: 160,
        },
      },
      required: ["botId", "mutationId", "expectedRevision", "action", "pairId", "pairRevision"],
    },
  ],
});

export const BotPeerMutationResultSchema = RawSchema({
  oneOf: [
    {
      type: "object",
      additionalProperties: false,
      properties: {
        ok: {
          const: true,
        },
        mutationId: {
          type: "string",
          pattern:
            "^[a-fA-F0-9]{8}-[a-fA-F0-9]{4}-[1-8][a-fA-F0-9]{3}-[89abAB][a-fA-F0-9]{3}-[a-fA-F0-9]{12}$",
        },
        replayed: {
          type: "boolean",
        },
        snapshot: {
          $ref: "#/components/schemas/BotPeerSettings",
        },
      },
      required: ["ok", "mutationId", "replayed", "snapshot"],
    },
    {
      type: "object",
      additionalProperties: false,
      properties: {
        ok: {
          const: false,
        },
        code: {
          enum: [
            "invalid",
            "conflict",
            "unavailable",
            "history_full",
            "access_changed",
            "not_found",
          ],
        },
        error: {
          type: "string",
          minLength: 1,
          maxLength: 1000,
        },
        snapshot: {
          $ref: "#/components/schemas/BotPeerSettings",
        },
      },
      required: ["ok", "code", "error"],
    },
  ],
});

export const BotPeerStopReceiptSchema = ExactObject({
  mutationId: Type.String({
    pattern:
      "^[a-fA-F0-9]{8}-[a-fA-F0-9]{4}-[1-8][a-fA-F0-9]{3}-[89abAB][a-fA-F0-9]{3}-[a-fA-F0-9]{12}$",
  }),
  state: RawSchema({
    enum: ["requested", "uncertain", "stopped", "not_running", "blocked"],
  }),
  at: Type.Integer({
    minimum: 0,
    maximum: 9007199254740991,
  }),
  reason: Type.Optional(
    RawSchema({
      enum: ["mixed_inputs", "host_unavailable", "stale_source"],
    }),
  ),
});

export const BotPeerExchangeSummarySchema = ExactObject({
  id: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  revision: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  pairId: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  sender: SchemaRef("BotPeerIdentity"),
  recipient: SchemaRef("BotPeerIdentity"),
  direction: RawSchema({
    enum: ["sent", "received"],
  }),
  kind: RawSchema({
    enum: ["request", "question", "status", "fyi"],
  }),
  title: Type.String({
    minLength: 1,
    maxLength: 160,
  }),
  state: RawSchema({
    enum: [
      "waiting",
      "queued",
      "running",
      "interrupted",
      "stopping",
      "completed",
      "failed",
      "cancelled",
      "expired",
      "uncertain",
    ],
  }),
  createdAt: Type.Integer({
    minimum: 0,
    maximum: 9007199254740991,
  }),
  updatedAt: Type.Integer({
    minimum: 0,
    maximum: 9007199254740991,
  }),
  expiresAt: Type.Integer({
    minimum: 0,
    maximum: 9007199254740991,
  }),
  canStop: Type.Boolean(),
  returnState: RawSchema({
    enum: ["reserved", "waiting", "queued", "delivered", "not_applicable"],
  }),
  parentExchangeId: Type.Optional(
    Type.String({
      pattern: "^[A-Za-z0-9._:-]{1,160}$",
      minLength: 1,
      maxLength: 160,
    }),
  ),
  rootExchangeId: Type.Optional(
    Type.String({
      pattern: "^[A-Za-z0-9._:-]{1,160}$",
      minLength: 1,
      maxLength: 160,
    }),
  ),
  blockedReason: Type.Optional(
    Type.String({
      minLength: 1,
      maxLength: 1000,
    }),
  ),
  lastStop: Type.Optional(SchemaRef("BotPeerStopReceipt")),
});

export const BotPeerExchangeDetailSchema = ExactObject({
  id: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  revision: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  pairId: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  sender: SchemaRef("BotPeerIdentity"),
  recipient: SchemaRef("BotPeerIdentity"),
  direction: RawSchema({
    enum: ["sent", "received"],
  }),
  kind: RawSchema({
    enum: ["request", "question", "status", "fyi"],
  }),
  title: Type.String({
    minLength: 1,
    maxLength: 160,
  }),
  state: RawSchema({
    enum: [
      "waiting",
      "queued",
      "running",
      "interrupted",
      "stopping",
      "completed",
      "failed",
      "cancelled",
      "expired",
      "uncertain",
    ],
  }),
  createdAt: Type.Integer({
    minimum: 0,
    maximum: 9007199254740991,
  }),
  updatedAt: Type.Integer({
    minimum: 0,
    maximum: 9007199254740991,
  }),
  expiresAt: Type.Integer({
    minimum: 0,
    maximum: 9007199254740991,
  }),
  canStop: Type.Boolean(),
  returnState: RawSchema({
    enum: ["reserved", "waiting", "queued", "delivered", "not_applicable"],
  }),
  parentExchangeId: Type.Optional(
    Type.String({
      pattern: "^[A-Za-z0-9._:-]{1,160}$",
      minLength: 1,
      maxLength: 160,
    }),
  ),
  rootExchangeId: Type.Optional(
    Type.String({
      pattern: "^[A-Za-z0-9._:-]{1,160}$",
      minLength: 1,
      maxLength: 160,
    }),
  ),
  blockedReason: Type.Optional(
    Type.String({
      minLength: 1,
      maxLength: 1000,
    }),
  ),
  lastStop: Type.Optional(SchemaRef("BotPeerStopReceipt")),
  request: ExactObject({
    text: Type.String({
      minLength: 1,
      maxLength: 8192,
    }),
  }),
  result: Type.Optional(
    ExactObject({
      outcome: RawSchema({
        enum: ["completed", "failed", "cancelled", "expired"],
      }),
      text: Type.String({
        minLength: 0,
        maxLength: 16384,
      }),
      truncated: Type.Boolean(),
      createdAt: Type.Integer({
        minimum: 0,
        maximum: 9007199254740991,
      }),
    }),
  ),
});

export const BotPeerExchangeListSchema = ExactObject({
  botId: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  revision: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  exchanges: Type.Array(SchemaRef("BotPeerExchangeSummary"), {
    maxItems: 128,
  }),
});

export const BotPeerStopMutationSchema = ExactObject({
  botId: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  mutationId: Type.String({
    pattern:
      "^[a-fA-F0-9]{8}-[a-fA-F0-9]{4}-[1-8][a-fA-F0-9]{3}-[89abAB][a-fA-F0-9]{3}-[a-fA-F0-9]{12}$",
  }),
  expectedRevision: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  exchangeId: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
});

export const BotPeerStopResultSchema = RawSchema({
  oneOf: [
    {
      type: "object",
      additionalProperties: false,
      properties: {
        ok: {
          const: true,
        },
        mutationId: {
          type: "string",
          pattern:
            "^[a-fA-F0-9]{8}-[a-fA-F0-9]{4}-[1-8][a-fA-F0-9]{3}-[89abAB][a-fA-F0-9]{3}-[a-fA-F0-9]{12}$",
        },
        replayed: {
          type: "boolean",
        },
        exchange: {
          $ref: "#/components/schemas/BotPeerExchangeDetail",
        },
      },
      required: ["ok", "mutationId", "replayed", "exchange"],
    },
    {
      type: "object",
      additionalProperties: false,
      properties: {
        ok: {
          const: false,
        },
        code: {
          enum: [
            "invalid",
            "conflict",
            "unavailable",
            "history_full",
            "access_changed",
            "not_found",
          ],
        },
        error: {
          type: "string",
          minLength: 1,
          maxLength: 1000,
        },
        exchange: {
          $ref: "#/components/schemas/BotPeerExchangeDetail",
        },
      },
      required: ["ok", "code", "error"],
    },
  ],
});

export const BotPeerEvidenceSchema = ExactObject({
  exchangeId: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  kind: RawSchema({
    enum: ["source", "result"],
  }),
  botId: Type.String({
    pattern: "^[A-Za-z0-9._:-]{1,160}$",
    minLength: 1,
    maxLength: 160,
  }),
  submissionId: Type.String({
    pattern: "^[1-9][0-9]{0,31}$",
    maxLength: 32,
  }),
  entryId: Type.String({
    pattern: "^[1-9][0-9]{0,31}$",
    maxLength: 32,
  }),
  title: Type.String({
    minLength: 1,
    maxLength: 160,
  }),
  text: Type.String({
    minLength: 0,
    maxLength: 32768,
  }),
  truncated: Type.Boolean(),
  createdAt: Type.Optional(
    Type.Integer({
      minimum: 0,
      maximum: 9007199254740991,
    }),
  ),
});

export const BotPeerSessionEntrySchema = ExactObject(
  {
    id: Type.String({
      minLength: 1,
      maxLength: 128,
    }),
    type: Type.Literal("peer"),
    exchangeId: Type.String({
      pattern: "^[A-Za-z0-9._:-]{1,160}$",
      minLength: 1,
      maxLength: 160,
    }),
    direction: RawSchema({
      enum: ["sent", "received"],
    }),
    peerBotId: Type.String({
      pattern: "^[A-Za-z0-9._:-]{1,160}$",
      minLength: 1,
      maxLength: 160,
    }),
    peerName: Type.String({
      minLength: 1,
      maxLength: 160,
    }),
    messageKind: RawSchema({
      enum: ["request", "question", "status", "fyi", "result"],
    }),
    createdAt: Type.Optional(
      Type.String({
        format: "date-time",
      }),
    ),
    final: Type.Optional(Type.Literal(true)),
  },
  {
    allOf: [
      {
        if: {
          required: ["final"],
        },
        then: {
          properties: {
            messageKind: {
              const: "result",
            },
          },
        },
      },
    ],
  },
);

export const BotAllowedEntrySchema = RawSchema({
  oneOf: [
    {
      type: "object",
      properties: {
        id: {
          type: "string",
          minLength: 1,
          maxLength: 80,
          pattern: "^[A-Za-z0-9_-]+$",
        },
        kind: {
          const: "rule",
        },
        what: {
          type: "string",
          minLength: 1,
          maxLength: 200,
          pattern:
            "^(?!\\s*$)[^\\u0000-\\u0008\\u000e-\\u001f\\u007f-\\u009f\\u00ad\\u061c\\u180e\\u200b\\u200e\\u200f\\u2028\\u2029\\u202a-\\u202e\\u2060-\\u2064\\u2066-\\u206f\\ufeff\\ufff9-\\ufffb]+$",
        },
        addedAt: {
          type: "string",
          format: "date-time",
        },
        uses: {
          type: "integer",
          minimum: 0,
          maximum: 9007199254740991,
        },
        lastUsedAt: {
          type: "string",
          format: "date-time",
        },
      },
      required: ["id", "kind", "what", "addedAt", "uses"],
      additionalProperties: false,
      allOf: [
        {
          if: {
            properties: {
              uses: {
                const: 0,
              },
            },
          },
          then: {
            not: {
              required: ["lastUsedAt"],
            },
          },
        },
      ],
    },
    {
      type: "object",
      properties: {
        id: {
          type: "string",
          minLength: 1,
          maxLength: 80,
          pattern: "^[A-Za-z0-9_-]+$",
        },
        kind: {
          const: "folder",
        },
        what: {
          type: "string",
          minLength: 1,
          maxLength: 200,
          pattern:
            "^(?!\\s*$)[^\\u0000-\\u0008\\u000e-\\u001f\\u007f-\\u009f\\u00ad\\u061c\\u180e\\u200b\\u200e\\u200f\\u2028\\u2029\\u202a-\\u202e\\u2060-\\u2064\\u2066-\\u206f\\ufeff\\ufff9-\\ufffb]+$",
        },
        addedAt: {
          type: "string",
          format: "date-time",
        },
      },
      required: ["id", "kind", "what", "addedAt"],
      additionalProperties: false,
    },
  ],
});

export const BotAllowedListSchema = ExactObject({
  botId: Type.String({
    minLength: 1,
    maxLength: 160,
    pattern: "^[A-Za-z0-9._:-]+$",
  }),
  entries: Type.Array(SchemaRef("BotAllowedEntry"), {
    maxItems: 50,
    uniqueItems: true,
  }),
  nextCursor: Type.Optional(
    Type.String({
      pattern: "^cur_[A-Za-z0-9_-]{43}$",
    }),
  ),
});

export const BotMessagingSettingsSchema = ExactObject({
  enabled: Type.Boolean(),
});

export const BotMessagingSchema = ExactObject({
  receive: Type.Boolean(),
  send: Type.Boolean(),
});

export const BotMessagingPatchSchema = ExactObject(
  {
    receive: Type.Optional(Type.Boolean()),
    send: Type.Optional(Type.Boolean()),
  },
  {
    minProperties: 1,
  },
);

export const BotAccessAnswerRequestSchema = ExactObject({
  choice: StringEnum(["once", "always", "not_now"] as const),
});

export const BotAccessAnswerReceiptSchema = ExactObject({
  answered: RawSchema({
    type: "boolean",
    const: true,
  }),
  savedForFuture: Type.Optional(
    RawSchema({
      type: "boolean",
      const: true,
      description:
        "Records the exact earlier durable folder approval, including a replay after removal. It does not confirm current saved access or issue temporary run access.",
    }),
  ),
});

export const BotSpendingListSchema = ExactObject(
  {
    periodStart: Type.Optional(
      Type.String({
        format: "date-time",
      }),
    ),
    bots: Type.Array(
      ExactObject({
        botId: Type.String({
          minLength: 1,
          maxLength: 128,
        }),
        spentUsd: Type.Number({
          exclusiveMinimum: 0,
          maximum: 1000000000,
        }),
        periodStart: Type.String({
          format: "date-time",
        }),
        periodEnd: Type.String({
          format: "date-time",
        }),
        limitUsd: RawSchema({
          oneOf: [
            {
              type: "null",
            },
            {
              type: "number",
              minimum: 0,
              maximum: 1000000000,
            },
          ],
        }),
      }),
      {
        maxItems: 500,
      },
    ),
  },
  {
    description:
      "Contract revision 71: this spending period's spend for each Bot, from the spending ledger, whether or not a limit applies. Bots with no spend are left out.",
  },
);

export const BotsSchemas: Record<string, TSchema> = {
  BotSemanticAvatar: BotSemanticAvatarSchema,
  BotAvatarAsset: BotAvatarAssetSchema,
  BotAvatarView: BotAvatarViewSchema,
  BotHealth: BotHealthSchema,
  BotSummary: BotSummarySchema,
  BotList: BotListSchema,
  BotCapabilityOption: BotCapabilityOptionSchema,
  BotFileScopeOption: BotFileScopeOptionSchema,
  BotProviderModelOption: BotProviderModelOptionSchema,
  BotProviderOption: BotProviderOptionSchema,
  BotCapabilityCatalog: BotCapabilityCatalogSchema,
  BotCustomSelection: BotCustomSelectionSchema,
  BotAccessView: BotAccessViewSchema,
  BotAccessUpdateRequest: BotAccessUpdateRequestSchema,
  BotDetail: BotDetailSchema,
  BotModelSelection: BotModelSelectionSchema,
  BotCreateRequest: BotCreateRequestSchema,
  BotIdentityPatch: BotIdentityPatchSchema,
  BotConversationItem: BotConversationItemSchema,
  BotConversationPage: BotConversationPageSchema,
  BotChatCreateRequest: BotChatCreateRequestSchema,
  BotChatCreateResponse: BotChatCreateResponseSchema,
  BotAvatarUploadRequest: BotAvatarUploadRequestSchema,
  HostFeedBot: HostFeedBotSchema,
  BotIssue: BotIssueSchema,
  BotIssueAction: BotIssueActionSchema,
  BotIssueActRequest: BotIssueActRequestSchema,
  BotIssueActReceipt: BotIssueActReceiptSchema,
  BotChatActivity: BotChatActivitySchema,
  BotMemoryEntry: BotMemoryEntrySchema,
  BotMemoryStore: BotMemoryStoreSchema,
  BotMemory: BotMemorySchema,
  BotMemoryEditRequest: BotMemoryEditRequestSchema,
  BotMemoryEditResponse: BotMemoryEditResponseSchema,
  BotConnectionRequest: BotConnectionRequestSchema,
  BotConnectionRequestReceipt: BotConnectionRequestReceiptSchema,
  BotConnectionChip: BotConnectionChipSchema,
  BotPreset: BotPresetSchema,
  BotPresetList: BotPresetListSchema,
  BotPresetCreateRequest: BotPresetCreateRequestSchema,
  BotPresetCreateResult: BotPresetCreateResultSchema,
  BotConnectorWatchCondition: BotConnectorWatchConditionSchema,
  BotConnectorWatchSource: BotConnectorWatchSourceSchema,
  BotOpenWorkSource: BotOpenWorkSourceSchema,
  BotOpenWorkLink: BotOpenWorkLinkSchema,
  BotOpenWorkExecution: BotOpenWorkExecutionSchema,
  BotOpenWorkStopReceipt: BotOpenWorkStopReceiptSchema,
  BotOpenWorkUndoOption: BotOpenWorkUndoOptionSchema,
  BotOpenWorkItem: BotOpenWorkItemSchema,
  BotOpenWorkSnapshot: BotOpenWorkSnapshotSchema,
  BotOpenWorkMutation: BotOpenWorkMutationSchema,
  BotOpenWorkResult: BotOpenWorkResultSchema,
  BotOpenWorkEvidence: BotOpenWorkEvidenceSchema,
  BotConnectorWatch: BotConnectorWatchSchema,
  BotConnectorWatchList: BotConnectorWatchListSchema,
  BotConnectorWatchSourceList: BotConnectorWatchSourceListSchema,
  BotConnectorWatchTestResult: BotConnectorWatchTestResultSchema,
  BotConnectorWatchRemoval: BotConnectorWatchRemovalSchema,
  BotConnectorWatchRunResult: BotConnectorWatchRunResultSchema,
  BotConnectorWatchCreateRequest: BotConnectorWatchCreateRequestSchema,
  BotConnectorWatchUpdateRequest: BotConnectorWatchUpdateRequestSchema,
  BotConnectorWatchIdentityRequest: BotConnectorWatchIdentityRequestSchema,
  BotConnectorWatchEnableRequest: BotConnectorWatchEnableRequestSchema,
  BotConnectorWatchTestRequest: BotConnectorWatchTestRequestSchema,
  BotExecutionResumeStatus: BotExecutionResumeStatusSchema,
  BotResumeRequest: BotResumeRequestSchema,
  BotPeerIdentity: BotPeerIdentitySchema,
  BotPeerPair: BotPeerPairSchema,
  BotPeerSettings: BotPeerSettingsSchema,
  BotPeerCatalog: BotPeerCatalogSchema,
  BotPeerMutation: BotPeerMutationSchema,
  BotPeerMutationResult: BotPeerMutationResultSchema,
  BotPeerStopReceipt: BotPeerStopReceiptSchema,
  BotPeerExchangeSummary: BotPeerExchangeSummarySchema,
  BotPeerExchangeDetail: BotPeerExchangeDetailSchema,
  BotPeerExchangeList: BotPeerExchangeListSchema,
  BotPeerStopMutation: BotPeerStopMutationSchema,
  BotPeerStopResult: BotPeerStopResultSchema,
  BotPeerEvidence: BotPeerEvidenceSchema,
  BotPeerSessionEntry: BotPeerSessionEntrySchema,
  BotAllowedEntry: BotAllowedEntrySchema,
  BotAllowedList: BotAllowedListSchema,
  BotMessagingSettings: BotMessagingSettingsSchema,
  BotMessaging: BotMessagingSchema,
  BotMessagingPatch: BotMessagingPatchSchema,
  BotAccessAnswerRequest: BotAccessAnswerRequestSchema,
  BotAccessAnswerReceipt: BotAccessAnswerReceiptSchema,
  BotSpendingList: BotSpendingListSchema,
};
