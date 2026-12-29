import { Type, type TSchema } from "typebox";
import { ExactObject, SchemaRef, RawSchema } from "../schema-primitives.js";

export const AskUserQuestionRecapSchema = ExactObject(
  {
    version: Type.Literal(1),
    outcome: RawSchema({
      enum: ["answered", "dismissed", "expired"],
    }),
    items: Type.Array(SchemaRef("AskUserQuestionRecapItem"), {
      minItems: 1,
      maxItems: 4,
    }),
  },
  {
    description:
      "Contract revision 29. Display-only recap of a settled ask_user_question card: each question and what the owner chose. Only on completed ask_user_question tool steps of a version 3 timeline. dismissed means the owner closed the card and expired means the agent stopped waiting; both leave every item skipped. Lengths count Unicode code points. Clients render it as text and never treat it as an answer to submit; older clients ignore it.",
    allOf: [
      {
        if: {
          required: ["outcome"],
          properties: {
            outcome: {
              enum: ["dismissed", "expired"],
            },
          },
        },
        then: {
          properties: {
            items: {
              items: {
                properties: {
                  kind: {
                    const: "skipped",
                  },
                },
              },
            },
          },
        },
      },
    ],
  },
);

export const AskUserQuestionRecapItemSchema = ExactObject(
  {
    question: Type.String({
      minLength: 1,
      maxLength: 1000,
      pattern: "^(?=[\\s\\S]*\\S)[^\\u0000-\\u0008\\u000B-\\u001F\\u007F]+$",
    }),
    header: Type.String({
      minLength: 1,
      maxLength: 16,
      pattern: "^(?=[\\s\\S]*\\S)[^\\u0000-\\u0008\\u000B-\\u001F\\u007F]+$",
    }),
    kind: RawSchema({
      enum: ["option", "multi", "custom", "skipped"],
    }),
    answers: Type.Array(
      Type.String({
        minLength: 1,
        maxLength: 1000,
        pattern: "^(?=[\\s\\S]*\\S)[^\\u0000-\\u0008\\u000B-\\u001F\\u007F]+$",
      }),
      {
        maxItems: 5,
      },
    ),
  },
  {
    description:
      "One question and its outcome. option carries the one chosen label, multi one to five distinct labels, custom the owner's own text (clipped to 1000 code points), and skipped no answers. Strings are non-blank and contain no C0 control characters other than tab and newline, and no DEL.",
    allOf: [
      {
        if: {
          required: ["kind"],
          properties: {
            kind: {
              const: "skipped",
            },
          },
        },
        then: {
          properties: {
            answers: {
              maxItems: 0,
            },
          },
        },
      },
      {
        if: {
          required: ["kind"],
          properties: {
            kind: {
              const: "option",
            },
          },
        },
        then: {
          properties: {
            answers: {
              minItems: 1,
              maxItems: 1,
              items: {
                maxLength: 60,
              },
            },
          },
        },
      },
      {
        if: {
          required: ["kind"],
          properties: {
            kind: {
              const: "multi",
            },
          },
        },
        then: {
          properties: {
            answers: {
              minItems: 1,
              maxItems: 5,
              uniqueItems: true,
              items: {
                maxLength: 60,
              },
            },
          },
        },
      },
      {
        if: {
          required: ["kind"],
          properties: {
            kind: {
              const: "custom",
            },
          },
        },
        then: {
          properties: {
            answers: {
              minItems: 1,
              maxItems: 1,
            },
          },
        },
      },
    ],
  },
);

export const TurnStartRequestSchema = ExactObject(
  {
    text: Type.String({
      maxLength: 200000,
    }),
    providerId: Type.Optional(Type.String()),
    modelId: Type.Optional(Type.String()),
    thinkingLevel: Type.Optional(Type.String()),
    saveSelection: Type.Optional(
      Type.Boolean({
        description:
          "Contract revision 70, for a device holding chat:agent-slider: true asks the host to keep this turn's selection as the chat's own, in the same write as the message. The level is saved only when the device holds chat:agent-slider, saveSelection is true, the turn names both providerId and modelId, the chat is not a Bot chat, and the host has a readable Agent Slider; otherwise the level applies to this turn only and the chat's saved level is untouched. For a chat:agent-slider device the host fits thinkingLevel to the model's levels instead of refusing it, runs that level and saves it; a model without levels runs with none and saves none, as does a saved turn that names no level. Other devices keep the strict check (a level the model does not offer is a 400) and never save.",
      }),
    ),
    attachmentIds: Type.Optional(
      Type.Array(
        Type.String({
          pattern: "^att_[A-Za-z0-9_-]{43}$",
        }),
        {
          minItems: 1,
          maxItems: 10,
          uniqueItems: true,
        },
      ),
    ),
    skill: Type.Optional(
      SchemaRef("SkillInvocation", {
        description:
          "Optional explicit skill invocation lease from GET /chats/{chatId}/skills. The Mac resolves, expands, and binds it to the appended user message exactly like a desktop slash selection; requires the negotiated skills:invoke grant.",
      }),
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
        properties: {
          attachmentIds: {
            minItems: 1,
          },
        },
      },
    ],
  },
);

export const TurnStartResponseSchema = ExactObject({
  turnId: Type.String(),
  streamId: Type.String(),
  status: Type.Literal("accepted"),
  message: SchemaRef("Message"),
});

export const StreamApprovalSnapshotSchema = ExactObject({
  approval: RawSchema({
    oneOf: [
      {
        $ref: "#/components/schemas/PendingApproval",
      },
      {
        type: "null",
      },
    ],
  }),
});

export const StreamStatusSchema = ExactObject({
  streamId: Type.String(),
  chatId: Type.String(),
  turnId: Type.String(),
  state: RawSchema({
    enum: [
      "queued",
      "running",
      "waiting_for_approval",
      "reconciling",
      "done",
      "error",
      "cancelled",
      "interrupted",
    ],
  }),
  lastSequence: Type.Integer({
    minimum: 0,
    maximum: 9007199254740991,
  }),
  updatedAt: Type.String({
    format: "date-time",
  }),
});

export const StreamInputRequestSchema = ExactObject({
  mode: RawSchema({
    enum: ["steer", "queue"],
    description:
      "steer injects guidance into the active turn; queue follows up after the current turn.",
  }),
  text: Type.String({
    minLength: 1,
    maxLength: 200000,
  }),
});

export const StreamInputResultSchema = ExactObject({
  streamId: Type.String(),
  chatId: Type.String(),
  turnId: Type.String(),
  mode: RawSchema({
    enum: ["steer", "queue"],
  }),
  status: RawSchema({
    enum: ["admitted", "rejected"],
  }),
  queue: Type.Optional(
    RawSchema({
      enum: ["steer", "follow-up"],
      description: "Runtime queue that accepted the input; present only when status=admitted.",
    }),
  ),
  reason: Type.Optional(
    RawSchema({
      enum: ["run_not_active", "cancelled", "capacity", "invalid"],
      description: "Rejection reason; present only when status=rejected.",
    }),
  ),
  committed: Type.Boolean({
    description:
      "True once the user message is durable in the chat transcript; a rejected-but-committed input must not be resent.",
  }),
  messageId: Type.Optional(
    Type.String({
      description: "Transcript identity of the committed user message.",
    }),
  ),
});

export const StreamEventSchema = Type.Object(
  {
    protocolVersion: Type.Literal(1),
    streamId: Type.String({
      minLength: 1,
      maxLength: 128,
    }),
    sequence: Type.Integer({
      minimum: 1,
      maximum: 9007199254740991,
    }),
    timestamp: Type.String({
      format: "date-time",
    }),
    type: Type.String({
      minLength: 1,
      maxLength: 80,
    }),
    terminal: Type.Boolean(),
    payload: RawSchema({
      type: "object",
      maxProperties: 32,
    }),
  },
  {
    description:
      "An ordinary parent-turn event or, for task_update, agents_update and app_controls_changed, an event on the dedicated chat-scoped progress channel. Progress event streamId values are chat IDs; they never appear on ordinary parent turn streams.",
    allOf: [
      {
        if: {
          properties: {
            type: {
              const: "snapshot",
            },
          },
          required: ["type"],
        },
        then: {
          properties: {
            terminal: {
              const: false,
            },
            payload: {
              type: "object",
              required: ["chatId", "turnId", "nextSequence"],
              properties: {
                chatId: {
                  type: "string",
                  maxLength: 128,
                },
                turnId: {
                  type: "string",
                  maxLength: 128,
                },
                reason: {
                  type: "string",
                  enum: ["gap", "reset"],
                  description:
                    "Contract revision 65, sent only to devices holding stream:snapshot-reasons: gap for a reader-local retention gap or aggregate-budget replacement, reset for a provider projection reset.",
                },
                nextSequence: {
                  type: "integer",
                  minimum: 1,
                  maximum: 9007199254740991,
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
      {
        if: {
          properties: {
            type: {
              const: "status",
            },
          },
          required: ["type"],
        },
        then: {
          properties: {
            terminal: {
              const: false,
            },
            payload: {
              type: "object",
              required: ["state"],
              properties: {
                state: {
                  enum: ["queued", "running", "waiting_for_approval", "reconciling"],
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
      {
        if: {
          properties: {
            type: {
              enum: ["text_delta", "reasoning_delta"],
            },
          },
          required: ["type"],
        },
        then: {
          properties: {
            terminal: {
              const: false,
            },
            payload: {
              type: "object",
              required: ["text"],
              properties: {
                text: {
                  type: "string",
                  maxLength: 200000,
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
      {
        if: {
          properties: {
            type: {
              const: "tool_started",
            },
          },
          required: ["type"],
        },
        then: {
          properties: {
            terminal: {
              const: false,
            },
            payload: {
              type: "object",
              required: ["toolId", "name"],
              properties: {
                toolId: {
                  type: "string",
                  maxLength: 128,
                },
                name: {
                  type: "string",
                  maxLength: 120,
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
      {
        if: {
          properties: {
            type: {
              const: "tool_finished",
            },
          },
          required: ["type"],
        },
        then: {
          properties: {
            terminal: {
              const: false,
            },
            payload: {
              type: "object",
              required: ["toolId", "status"],
              properties: {
                toolId: {
                  type: "string",
                  maxLength: 128,
                },
                status: {
                  enum: ["succeeded", "failed", "cancelled"],
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
      {
        if: {
          properties: {
            type: {
              const: "timeline",
            },
          },
          required: ["type"],
        },
        then: {
          properties: {
            terminal: {
              const: false,
            },
            payload: {
              type: "object",
              required: ["timeline"],
              properties: {
                timeline: {
                  $ref: "#/components/schemas/GenerationTimeline",
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
      {
        if: {
          properties: {
            type: {
              const: "approval_required",
            },
          },
          required: ["type"],
        },
        then: {
          properties: {
            terminal: {
              const: false,
            },
            payload: {
              type: "object",
              required: ["approvalId", "summary", "expiresAt"],
              properties: {
                approvalId: {
                  type: "string",
                  maxLength: 128,
                },
                summary: {
                  type: "string",
                  maxLength: 2000,
                },
                expiresAt: {
                  type: "string",
                  format: "date-time",
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
      {
        if: {
          properties: {
            type: {
              const: "question_required",
            },
          },
          required: ["type"],
        },
        then: {
          properties: {
            terminal: {
              const: false,
            },
            payload: {
              type: "object",
              required: ["promptId", "questions", "expiresAt"],
              properties: {
                promptId: {
                  type: "string",
                  maxLength: 128,
                },
                questions: {
                  type: "array",
                  minItems: 1,
                  maxItems: 4,
                  items: {
                    $ref: "#/components/schemas/PendingQuestionItem",
                  },
                },
                expiresAt: {
                  type: "string",
                  format: "date-time",
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
      {
        if: {
          properties: {
            type: {
              const: "done",
            },
          },
          required: ["type"],
        },
        then: {
          properties: {
            terminal: {
              const: true,
            },
            payload: {
              type: "object",
              required: ["messageId"],
              properties: {
                messageId: {
                  type: "string",
                  maxLength: 128,
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
      {
        if: {
          properties: {
            type: {
              const: "error",
            },
          },
          required: ["type"],
        },
        then: {
          properties: {
            terminal: {
              const: true,
            },
            payload: {
              type: "object",
              required: ["code", "message"],
              properties: {
                code: {
                  $ref: "#/components/schemas/ErrorCode",
                },
                message: {
                  type: "string",
                  maxLength: 2000,
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
      {
        if: {
          properties: {
            type: {
              const: "cancelled",
            },
          },
          required: ["type"],
        },
        then: {
          properties: {
            terminal: {
              const: true,
            },
            payload: {
              type: "object",
              required: ["source"],
              properties: {
                source: {
                  enum: ["device", "server"],
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
      {
        if: {
          properties: {
            type: {
              const: "heartbeat",
            },
          },
          required: ["type"],
        },
        then: {
          properties: {
            terminal: {
              const: false,
            },
            payload: {
              type: "object",
              maxProperties: 0,
              additionalProperties: false,
            },
          },
        },
      },
      {
        if: {
          properties: {
            type: {
              const: "task_update",
            },
          },
          required: ["type"],
        },
        then: {
          properties: {
            terminal: {
              const: false,
            },
            payload: {
              $ref: "#/components/schemas/ChatTaskProgress",
            },
          },
        },
      },
      {
        if: {
          properties: {
            type: {
              const: "agents_update",
            },
          },
          required: ["type"],
        },
        then: {
          properties: {
            terminal: {
              const: false,
            },
            payload: {
              $ref: "#/components/schemas/ChatAgentRoster",
            },
          },
        },
      },
      {
        if: {
          properties: {
            type: {
              const: "app_controls_changed",
            },
          },
          required: ["type"],
        },
        then: {
          properties: {
            terminal: {
              const: false,
            },
            payload: {
              type: "object",
              required: ["revision"],
              properties: {
                revision: {
                  type: "integer",
                  minimum: 0,
                  maximum: 9007199254740991,
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
      {
        if: {
          properties: {
            type: {
              not: {
                enum: [
                  "snapshot",
                  "status",
                  "text_delta",
                  "reasoning_delta",
                  "tool_started",
                  "tool_finished",
                  "timeline",
                  "approval_required",
                  "task_update",
                  "agents_update",
                  "app_controls_changed",
                  "done",
                  "error",
                  "cancelled",
                  "heartbeat",
                ],
              },
            },
          },
          required: ["type"],
        },
        then: {
          properties: {
            terminal: {
              const: false,
            },
          },
        },
      },
    ],
    additionalProperties: true,
  },
);

export const StreamQuestionSnapshotSchema = ExactObject({
  question: RawSchema({
    oneOf: [
      {
        $ref: "#/components/schemas/PendingQuestion",
      },
      {
        type: "null",
      },
    ],
  }),
});

export const QuestionAnswerSchema = ExactObject({
  questionIndex: Type.Integer({
    minimum: 0,
    maximum: 3,
  }),
  kind: RawSchema({
    enum: ["option", "custom", "multi"],
  }),
  answer: Type.Optional(
    Type.String({
      maxLength: 4000,
      description:
        "Required for option and custom kinds; option answers must equal one offered option label.",
    }),
  ),
  selected: Type.Optional(
    Type.Array(
      Type.String({
        maxLength: 60,
      }),
      {
        minItems: 1,
        maxItems: 4,
        description: "Required for the multi kind; every entry must equal an offered option label.",
      },
    ),
  ),
});

export const QuestionRespondRequestSchema = ExactObject({
  cancelled: Type.Boolean({
    description: "True when the user dismissed the prompt without answering.",
  }),
  answers: Type.Array(SchemaRef("QuestionAnswer"), {
    maxItems: 4,
  }),
});

export const QuestionRespondResponseSchema = ExactObject({
  promptId: Type.String(),
  resolvedAt: Type.String({
    format: "date-time",
  }),
});

export const HostFeedWorkspaceSchema = ExactObject(
  {
    id: Type.String(),
    name: Type.String(),
    permission: RawSchema({
      enum: ["full", "ask", "none"],
    }),
    memoryEnabled: Type.Boolean(),
    hasFolder: Type.Boolean(),
    isManagedWorktree: Type.Boolean(),
    noWorkspace: Type.Optional(
      RawSchema({
        type: "boolean",
        const: true,
        description:
          "Contract revision 51. Present only on a hidden folder Aiden made for one chat without a workspace. Clients list those chats under one Chats group instead of a workspace each.",
      }),
    ),
    branchName: Type.Optional(Type.String()),
    repositoryName: Type.Optional(Type.String()),
    git: Type.Optional(
      ExactObject({
        isRepo: Type.Boolean(),
        branch: Type.Optional(Type.String()),
        uncommitted: Type.Optional(
          Type.Integer({
            minimum: 0,
          }),
        ),
      }),
    ),
    createdAt: Type.String({
      format: "date-time",
    }),
    updatedAt: Type.String({
      format: "date-time",
    }),
    revision: Type.String(),
    repository: Type.Optional(SchemaRef("RepositoryIdentity")),
  },
  {
    description:
      "A Workspace as the host feed projects it: identical to Workspace plus an optional repository identity.",
  },
);

export const HostFeedSnapshotSchema = ExactObject({
  epoch: Type.String({
    pattern: "^[A-Za-z0-9_-]{1,64}$",
  }),
  sequence: Type.Integer({
    minimum: 0,
    maximum: 9007199254740991,
  }),
  summaries: Type.Array(SchemaRef("ChatSummary")),
  workspaces: Type.Array(SchemaRef("HostFeedWorkspace")),
  bots: Type.Array(SchemaRef("HostFeedBot"), {
    description: "Empty for devices without bot:read.",
  }),
  partial: Type.Optional(
    Type.Literal(true, {
      description:
        "Present only on a non-final chunk of a snapshot larger than 256 KiB. Such frames carry no SSE id. Clients append each chunk's arrays and replace their host state only when the final chunk (without partial, with the id) arrives.",
    }),
  ),
});

export const RunStateChangeSchema = ExactObject({
  chatId: Type.String({
    minLength: 1,
    maxLength: 128,
  }),
  runId: Type.String({
    minLength: 1,
    maxLength: 128,
  }),
  state: SchemaRef("RunState"),
  unread: Type.Boolean(),
});

export const RunStateSchema = RawSchema({
  enum: ["working", "needs_approval", "needs_input", "done", "failed", "cancelled"],
});

export const HostFeedEventSchema = ExactObject(
  {
    protocolVersion: Type.Literal(1),
    streamId: Type.Literal("host"),
    sequence: Type.Integer({
      minimum: 0,
      maximum: 9007199254740991,
    }),
    timestamp: Type.String({
      format: "date-time",
    }),
    type: RawSchema({
      enum: [
        "snapshot",
        "chat.upsert",
        "chat.remove",
        "workspace.upsert",
        "workspace.remove",
        "bot.upsert",
        "bot.remove",
        "run.state",
      ],
    }),
    terminal: Type.Literal(false),
    payload: RawSchema({
      type: "object",
    }),
  },
  {
    description:
      "One GET /host/events event. The SSE id is <epoch>:<sequence>, omitted only on a partial snapshot chunk; terminal is always false.",
    allOf: [
      {
        if: {
          properties: {
            type: {
              const: "snapshot",
            },
          },
          required: ["type"],
        },
        then: {
          properties: {
            payload: {
              $ref: "#/components/schemas/HostFeedSnapshot",
            },
          },
        },
      },
      {
        if: {
          properties: {
            type: {
              const: "chat.upsert",
            },
          },
          required: ["type"],
        },
        then: {
          properties: {
            payload: {
              $ref: "#/components/schemas/ChatSummary",
            },
          },
        },
      },
      {
        if: {
          properties: {
            type: {
              const: "workspace.upsert",
            },
          },
          required: ["type"],
        },
        then: {
          properties: {
            payload: {
              $ref: "#/components/schemas/HostFeedWorkspace",
            },
          },
        },
      },
      {
        if: {
          properties: {
            type: {
              const: "bot.upsert",
            },
          },
          required: ["type"],
        },
        then: {
          properties: {
            payload: {
              $ref: "#/components/schemas/HostFeedBot",
            },
          },
        },
      },
      {
        if: {
          properties: {
            type: {
              const: "run.state",
            },
          },
          required: ["type"],
        },
        then: {
          properties: {
            payload: {
              $ref: "#/components/schemas/RunStateChange",
            },
          },
        },
      },
      {
        if: {
          properties: {
            type: {
              enum: ["chat.remove", "workspace.remove", "bot.remove"],
            },
          },
          required: ["type"],
        },
        then: {
          properties: {
            payload: {
              type: "object",
              required: ["id"],
              properties: {
                id: {
                  type: "string",
                  minLength: 1,
                  maxLength: 160,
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

export const RunEventSchema = ExactObject(
  {
    protocolVersion: Type.Literal(1),
    streamId: Type.String({
      minLength: 1,
      maxLength: 128,
    }),
    sequence: Type.Integer({
      minimum: 0,
      maximum: 9007199254740991,
    }),
    timestamp: Type.String({
      format: "date-time",
    }),
    type: RawSchema({
      enum: [
        "snapshot",
        "run.started",
        "status",
        "text_delta",
        "reasoning_delta",
        "tool_started",
        "tool_finished",
        "timeline",
        "approval_required",
        "approval_resolved",
        "question_required",
        "question_resolved",
        "done",
        "error",
        "cancelled",
        "run.ended",
      ],
    }),
    terminal: Type.Boolean(),
    payload: RawSchema({
      type: "object",
    }),
  },
  {
    description:
      "One run-stream event. streamId is the run ID and the SSE id is the decimal sequence. Content events carry the /streams/{streamId}/events payloads.",
    allOf: [
      {
        if: {
          properties: {
            type: {
              const: "snapshot",
            },
          },
          required: ["type"],
        },
        then: {
          properties: {
            terminal: {
              const: false,
            },
            payload: {
              type: "object",
              required: ["runId", "chatId", "reason", "nextSequence"],
              properties: {
                runId: {
                  type: "string",
                  maxLength: 128,
                },
                chatId: {
                  type: "string",
                  maxLength: 128,
                },
                reason: {
                  enum: ["gap", "reset"],
                },
                epoch: {
                  type: "string",
                  maxLength: 128,
                },
                state: {
                  $ref: "#/components/schemas/RunState",
                },
                pendingApprovalIds: {
                  type: "array",
                  items: {
                    type: "string",
                    maxLength: 128,
                  },
                },
                pendingQuestionIds: {
                  type: "array",
                  items: {
                    type: "string",
                    maxLength: 128,
                  },
                },
                approvals: {
                  type: "array",
                  items: {
                    type: "object",
                  },
                },
                questions: {
                  type: "array",
                  items: {
                    type: "object",
                  },
                },
                replyText: {
                  description:
                    "Complete public text through this cursor, only on an opted-in live gap snapshot. Absent when unavailable.",
                  type: "string",
                  maxLength: 32768,
                },
                replyReasoning: {
                  description:
                    "Complete displayable parent reasoning through this cursor, only on an opted-in live gap snapshot.",
                  type: "string",
                  maxLength: 32768,
                },
                timeline: {
                  $ref: "#/components/schemas/GenerationTimeline",
                },
                nextSequence: {
                  type: "integer",
                  minimum: 1,
                  maximum: 9007199254740991,
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
      {
        if: {
          properties: {
            type: {
              const: "run.started",
            },
          },
          required: ["type"],
        },
        then: {
          properties: {
            terminal: {
              const: false,
            },
            payload: {
              type: "object",
              required: ["runId", "chatId", "origin"],
              properties: {
                runId: {
                  type: "string",
                  maxLength: 128,
                },
                chatId: {
                  type: "string",
                  maxLength: 128,
                },
                origin: {
                  enum: ["renderer", "remote", "headless"],
                },
              },
              additionalProperties: false,
            },
          },
        },
      },
      {
        if: {
          properties: {
            type: {
              const: "run.ended",
            },
          },
          required: ["type"],
        },
        then: {
          properties: {
            terminal: {
              const: true,
            },
            payload: {
              type: "object",
              required: ["runId", "chatId", "state"],
              properties: {
                runId: {
                  type: "string",
                  maxLength: 128,
                },
                chatId: {
                  type: "string",
                  maxLength: 128,
                },
                state: {
                  enum: ["done", "failed", "cancelled"],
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

export const RunApprovalRespondRequestSchema = ExactObject(
  {
    decision: RawSchema({
      enum: ["allow", "deny"],
    }),
    scope: Type.Optional(
      SchemaRef("ToolApprovalScope", {
        description:
          "Optional and valid only with decision allow; must be offered by the approval.",
      }),
    ),
  },
  {
    if: {
      required: ["scope"],
    },
    then: {
      properties: {
        decision: {
          const: "allow",
        },
      },
    },
  },
);

export const RunCancelResultSchema = ExactObject({
  runId: Type.String(),
  chatId: Type.String(),
  state: SchemaRef("RunState"),
  cancelRequested: Type.Boolean({
    description: "False when the run stopped before this request reached it.",
  }),
});

export const RunApprovalResultSchema = ExactObject({
  runId: Type.String(),
  approvalId: Type.String(),
  decision: RawSchema({
    enum: ["allow", "deny"],
  }),
  scope: Type.Optional(SchemaRef("ToolApprovalScope")),
  resolvedAt: Type.String({
    format: "date-time",
  }),
});

export const RunQuestionResultSchema = ExactObject({
  runId: Type.String(),
  promptId: Type.String(),
  outcome: RawSchema({
    enum: ["answered", "expired"],
  }),
  resolvedAt: Type.String({
    format: "date-time",
  }),
});

export const RunInputResultSchema = ExactObject({
  runId: Type.String(),
  chatId: Type.String(),
  mode: RawSchema({
    enum: ["steer", "queue"],
  }),
  status: RawSchema({
    enum: ["admitted", "rejected"],
  }),
  queue: Type.Optional(
    RawSchema({
      enum: ["steer", "follow-up"],
    }),
  ),
  reason: Type.Optional(
    RawSchema({
      enum: ["run_not_active", "cancelled", "capacity", "invalid"],
    }),
  ),
  committed: Type.Boolean(),
  messageId: Type.Optional(Type.String()),
});

export const StreamsRunsSchemas: Record<string, TSchema> = {
  AskUserQuestionRecap: AskUserQuestionRecapSchema,
  AskUserQuestionRecapItem: AskUserQuestionRecapItemSchema,
  TurnStartRequest: TurnStartRequestSchema,
  TurnStartResponse: TurnStartResponseSchema,
  StreamApprovalSnapshot: StreamApprovalSnapshotSchema,
  StreamStatus: StreamStatusSchema,
  StreamInputRequest: StreamInputRequestSchema,
  StreamInputResult: StreamInputResultSchema,
  StreamEvent: StreamEventSchema,
  StreamQuestionSnapshot: StreamQuestionSnapshotSchema,
  QuestionAnswer: QuestionAnswerSchema,
  QuestionRespondRequest: QuestionRespondRequestSchema,
  QuestionRespondResponse: QuestionRespondResponseSchema,
  HostFeedWorkspace: HostFeedWorkspaceSchema,
  HostFeedSnapshot: HostFeedSnapshotSchema,
  RunStateChange: RunStateChangeSchema,
  RunState: RunStateSchema,
  HostFeedEvent: HostFeedEventSchema,
  RunEvent: RunEventSchema,
  RunApprovalRespondRequest: RunApprovalRespondRequestSchema,
  RunCancelResult: RunCancelResultSchema,
  RunApprovalResult: RunApprovalResultSchema,
  RunQuestionResult: RunQuestionResultSchema,
  RunInputResult: RunInputResultSchema,
};
