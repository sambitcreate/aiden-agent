import { Type, type TSchema } from "typebox";
import { ExactObject, SchemaRef, StringEnum, RawSchema } from "../schema-primitives.js";

export const ChatTaskSchema = ExactObject({
  id: Type.Integer({
    minimum: 1,
    maximum: 9007199254740991,
  }),
  subject: Type.String({
    minLength: 1,
    maxLength: 512,
  }),
  status: RawSchema({
    enum: ["pending", "in_progress", "completed", "deleted"],
  }),
  activeForm: Type.Optional(
    Type.String({
      minLength: 1,
      maxLength: 512,
    }),
  ),
  blockedBy: Type.Optional(
    Type.Array(
      Type.Integer({
        minimum: 1,
        maximum: 9007199254740991,
      }),
      {
        maxItems: 256,
        uniqueItems: true,
      },
    ),
  ),
});

export const ChatTaskProgressSchema = ExactObject(
  {
    version: Type.Literal(1),
    chatId: Type.String({
      minLength: 1,
      maxLength: 128,
      pattern: "^[A-Za-z0-9._:-]+$",
    }),
    availability: RawSchema({
      enum: ["ready", "unavailable"],
    }),
    unavailableReason: Type.Optional(
      RawSchema({
        enum: ["storage_not_enabled", "invalid_snapshot", "unsupported"],
      }),
    ),
    epoch: Type.String({
      minLength: 1,
      maxLength: 64,
      pattern: "^[A-Za-z0-9._:-]+$",
      description:
        "Opaque projection-authority epoch. Clients reset revision comparisons whenever it changes.",
    }),
    revision: Type.Integer({
      minimum: 1,
      maximum: 9007199254740991,
    }),
    updatedAt: Type.String({
      format: "date-time",
    }),
    tasks: Type.Array(SchemaRef("ChatTask"), {
      maxItems: 256,
    }),
  },
  {
    description:
      "Bounded renderer-safe projection of the Mac-owned durable todo view for one chat. Never a transcript, private journal, or child-history channel. Task ids must be unique, at most one task may be in_progress, and blockedBy entries must reference distinct listed task ids whose dependency graph is acyclic.",
    allOf: [
      {
        if: {
          properties: {
            availability: {
              const: "ready",
            },
          },
          required: ["availability"],
        },
        then: {
          not: {
            required: ["unavailableReason"],
          },
        },
      },
      {
        if: {
          properties: {
            availability: {
              const: "unavailable",
            },
          },
          required: ["availability"],
        },
        then: {
          required: ["unavailableReason"],
          properties: {
            tasks: {
              maxItems: 0,
            },
          },
        },
      },
    ],
  },
);

export const ChatAgentWorktreeSchema = ExactObject(
  {
    branch: Type.String({
      minLength: 1,
      maxLength: 120,
    }),
    disposition: RawSchema({
      enum: ["active", "cleaned", "retained_dirty", "retained_commits", "discarded"],
    }),
    changedFileCount: Type.Integer({
      minimum: 0,
      maximum: 9007199254740991,
    }),
    aheadCommitCount: Type.Integer({
      minimum: 0,
      maximum: 9007199254740991,
    }),
    changedFiles: Type.Array(
      Type.String({
        minLength: 1,
        maxLength: 240,
      }),
      {
        maxItems: 50,
        uniqueItems: true,
      },
    ),
    truncated: Type.Boolean(),
    statLine: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 160,
      }),
    ),
  },
  {
    description:
      "Contract revision 71 (agents:worktrees): sanitized, host-path-free summary of a delegated agent's isolated Git worktree. Emitted only when the device holds both agents:read and agents:worktrees.",
  },
);

export const ChatAgentQuestionSchema = ExactObject(
  {
    questionId: Type.String({
      minLength: 1,
      maxLength: 128,
      pattern: "^[A-Za-z0-9._:-]+$",
    }),
    kind: RawSchema({
      enum: ["need_decision", "interview_request"],
    }),
    summary: Type.String({
      minLength: 1,
      maxLength: 500,
    }),
    options: Type.Optional(
      Type.Array(
        Type.String({
          minLength: 1,
          maxLength: 120,
        }),
        {
          minItems: 2,
          maxItems: 5,
          uniqueItems: true,
        },
      ),
    ),
    askedAt: Type.String({
      format: "date-time",
    }),
    expiresAt: Type.String({
      format: "date-time",
    }),
  },
  {
    description:
      "Contract revision 74 (agents:questions-v1): pending blocking contact_supervisor question from a delegated agent. questionId is a projection-minted opaque public identifier.",
  },
);

export const ChatAgentSchema = ExactObject(
  {
    agentId: Type.String({
      minLength: 1,
      maxLength: 128,
      pattern: "^[A-Za-z0-9._:-]+$",
    }),
    parentAgentId: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 128,
        pattern: "^[A-Za-z0-9._:-]+$",
      }),
    ),
    depth: Type.Integer({
      minimum: 1,
      maximum: 8,
    }),
    revision: Type.Integer({
      minimum: 1,
      maximum: 9007199254740991,
    }),
    role: RawSchema({
      enum: ["scout", "planner", "reviewer", "implementer"],
    }),
    label: Type.String({
      minLength: 1,
      maxLength: 120,
    }),
    taskPreview: Type.String({
      minLength: 1,
      maxLength: 240,
    }),
    state: RawSchema({
      enum: [
        "queued",
        "starting",
        "running",
        "needs_attention",
        "completed",
        "failed",
        "timed_out",
        "interrupted",
        "stopped",
        "unknown",
      ],
    }),
    activity: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 160,
      }),
    ),
    startedAt: Type.String({
      format: "date-time",
    }),
    updatedAt: Type.String({
      format: "date-time",
    }),
    finishedAt: Type.Optional(
      Type.String({
        format: "date-time",
      }),
    ),
    modelId: Type.String({
      minLength: 1,
      maxLength: 160,
    }),
    turns: Type.Integer({
      minimum: 0,
      maximum: 9007199254740991,
    }),
    tools: Type.Integer({
      minimum: 0,
      maximum: 9007199254740991,
    }),
    tokens: Type.Integer({
      minimum: 0,
      maximum: 9007199254740991,
    }),
    milestones: Type.Optional(
      Type.Array(
        RawSchema({
          enum: [
            "reading",
            "listing",
            "matching",
            "searching",
            "inspecting",
            "composing",
            "verifying",
            "workflow_started",
            "stage_completed",
            "lane_blocked",
            "stage_skipped",
            "stage_reused",
          ],
        }),
        {
          maxItems: 12,
          uniqueItems: true,
        },
      ),
    ),
    notices: Type.Optional(
      Type.Array(
        RawSchema({
          enum: ["task_truncated", "report_truncated", "display_filtered"],
        }),
        {
          maxItems: 3,
          uniqueItems: true,
        },
      ),
    ),
    error: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 240,
      }),
    ),
    warnings: Type.Optional(
      Type.Array(
        Type.String({
          minLength: 1,
          maxLength: 240,
        }),
        {
          maxItems: 5,
        },
      ),
    ),
    worktree: Type.Optional(SchemaRef("ChatAgentWorktree")),
    execution: Type.Optional(
      RawSchema({
        enum: ["foreground", "background"],
        description:
          "Contract revision 72 (agents:background-v1): execution lane for delegated V2 agents. Emitted only when the device holds both agents:read and agents:background-v1.",
      }),
    ),
    pendingQuestion: Type.Optional(SchemaRef("ChatAgentQuestion")),
    acceptanceStatus: Type.Optional(
      RawSchema({
        enum: ["pending", "pending_review", "accepted", "rejected"],
        description:
          "Contract revision 75 (agents:acceptance-v1): closed-enum host acceptance gate status. Emitted only when the device holds both agents:read and agents:acceptance-v1.",
      }),
    ),
    agentName: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 64,
        pattern: "^[a-z0-9][a-z0-9_-]{0,63}$",
        description:
          "Contract revision 76 (agents:custom-v1): sanitized custom Markdown agent slug. Emitted only when the device holds both agents:read and agents:custom-v1; never contains host paths or prompt bodies.",
      }),
    ),
    modelLabel: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 120,
        description:
          "Contract revision 77 (agents:usage-v1): sanitized single-line model display label. Emitted only when the device holds both agents:read and agents:usage-v1.",
      }),
    ),
    effort: Type.Optional(
      StringEnum(["off", "low", "medium", "high", "xhigh", "max"] as const, {
        description:
          "Contract revision 77 (agents:usage-v1): reasoning effort level for the delegated agent. Emitted only when the device holds both agents:read and agents:usage-v1.",
      }),
    ),
    usage: Type.Optional(
      ExactObject(
        {
          inputTokens: Type.Integer({
            minimum: 0,
          }),
          outputTokens: Type.Integer({
            minimum: 0,
          }),
          cacheReadTokens: Type.Integer({
            minimum: 0,
          }),
          cacheWriteTokens: Type.Integer({
            minimum: 0,
          }),
          turns: Type.Integer({
            minimum: 0,
          }),
          estimatedCostUsd: Type.Optional(
            Type.Number({
              minimum: 0,
            }),
          ),
        },
        {
          description:
            "Contract revision 77 (agents:usage-v1): cumulative numeric token, cache, turn, and optional estimated USD cost summary for the delegated agent. Emitted only when the device holds both agents:read and agents:usage-v1.",
        },
      ),
    ),
    watchdogStatus: Type.Optional(
      StringEnum(["passed", "concern", "blocked", "unavailable"] as const, {
        description:
          "Contract revision 78 (agents:watchdog-v1): closed opt-in second-model watchdog status for the delegated agent. Emitted only when the device holds both agents:read and agents:watchdog-v1. Never carries WATCHDOG.md text, digests, finding details, or file paths.",
      }),
    ),
    workflow: Type.Optional(
      ExactObject(
        {
          workflowId: Type.String({
            minLength: 1,
            maxLength: 64,
          }),
          workflowLabel: Type.Optional(
            Type.String({
              minLength: 1,
              maxLength: 120,
            }),
          ),
          laneId: Type.String({
            minLength: 1,
            maxLength: 64,
          }),
          laneLabel: Type.Optional(
            Type.String({
              minLength: 1,
              maxLength: 120,
            }),
          ),
          laneIndex: Type.Integer({
            minimum: 0,
            maximum: 7,
          }),
          stageKey: Type.String({
            minLength: 1,
            maxLength: 64,
          }),
          stageIndex: Type.Integer({
            minimum: 0,
            maximum: 7,
          }),
          stageCount: Type.Integer({
            minimum: 1,
            maximum: 8,
          }),
          laneStatus: StringEnum(["running", "completed", "blocked", "failed", "skipped"] as const),
          blockedByStageKey: Type.Optional(
            Type.String({
              minLength: 1,
              maxLength: 64,
            }),
          ),
          isolation: Type.Optional(StringEnum(["shared", "lane-worktree"] as const)),
        },
        {
          description:
            "Contract revision 79 (agents:workflows-v1): closed declarative workflow lane/stage progress metadata for the delegated agent. Emitted only when the device holds both agents:read and agents:workflows-v1. Never carries handoff text, prompts, outputSchema, file paths, or skipReason free text.",
        },
      ),
    ),
    canResumeWorkflow: Type.Optional(
      Type.Boolean({
        description:
          "Contract revision 80 (agents:workflow-resume-v1): true when the workflow owning this stage may be resumed explicitly via POST /chats/{chatId}/workflows/{workflowId}/resume. Emitted only when the device holds agents:read, agents:workflows-v1, and agents:workflow-resume-v1.",
      }),
    ),
  },
  {
    description:
      "One delegated-agent record in the public roster. agentId is a projection-minted public identifier; private run/session/group/generation/child/workspace identifiers never cross this boundary. parentAgentId is required exactly when depth is at least 2, and finishedAt exactly for terminal states.",
    allOf: [
      {
        if: {
          properties: {
            state: {
              enum: ["completed", "failed", "timed_out", "interrupted", "stopped", "unknown"],
            },
          },
          required: ["state"],
        },
        then: {
          required: ["finishedAt"],
          not: {
            required: ["pendingQuestion"],
          },
        },
      },
      {
        if: {
          properties: {
            state: {
              enum: ["queued", "starting", "running", "needs_attention"],
            },
          },
          required: ["state"],
        },
        then: {
          not: {
            anyOf: [
              {
                required: ["finishedAt"],
              },
              {
                required: ["error"],
              },
            ],
          },
          properties: {
            warnings: {
              type: "array",
              maxItems: 0,
            },
            notices: {
              type: "array",
              not: {
                contains: {
                  const: "report_truncated",
                },
              },
            },
          },
        },
      },
      {
        if: {
          properties: {
            depth: {
              const: 1,
            },
          },
          required: ["depth"],
        },
        then: {
          not: {
            required: ["parentAgentId"],
          },
        },
      },
      {
        if: {
          properties: {
            depth: {
              minimum: 2,
            },
          },
          required: ["depth"],
        },
        then: {
          required: ["parentAgentId"],
        },
      },
    ],
  },
);

export const ChatAgentRosterSchema = ExactObject(
  {
    version: Type.Literal(1),
    chatId: Type.String({
      minLength: 1,
      maxLength: 128,
      pattern: "^[A-Za-z0-9._:-]+$",
    }),
    turnId: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 128,
        pattern: "^[A-Za-z0-9._:-]+$",
        description:
          "Public identity of the turn the roster is bound to. Required while agents are listed.",
      }),
    ),
    previousTurns: Type.Optional(
      Type.Array(SchemaRef("ChatPreviousTurn"), {
        maxItems: 16,
        description:
          "Optional newest-first list of historical public turns whose rosters can be requested with GET /chats/{chatId}/agents?turnId=...; entries are unique and exclude the current turnId.",
      }),
    ),
    availability: RawSchema({
      enum: ["ready", "unavailable"],
    }),
    unavailableReason: Type.Optional(
      RawSchema({
        enum: ["unsupported", "invalid_snapshot"],
      }),
    ),
    epoch: Type.String({
      minLength: 1,
      maxLength: 64,
      pattern: "^[A-Za-z0-9._:-]+$",
    }),
    revision: Type.Integer({
      minimum: 1,
      maximum: 9007199254740991,
    }),
    updatedAt: Type.String({
      format: "date-time",
    }),
    agents: Type.Array(SchemaRef("ChatAgent"), {
      maxItems: 64,
    }),
  },
  {
    description:
      "Bounded projection of renderer-safe delegated-agent state for one chat's active or most recent turn. Agent ids must be unique, parentAgentId must reference an agent in the same roster, a non-empty roster requires turnId, and previousTurns is a newest-first bounded list of selectable historical public turns excluding turnId.",
    allOf: [
      {
        if: {
          properties: {
            availability: {
              const: "ready",
            },
          },
          required: ["availability"],
        },
        then: {
          not: {
            required: ["unavailableReason"],
          },
        },
      },
      {
        if: {
          properties: {
            availability: {
              const: "unavailable",
            },
          },
          required: ["availability"],
        },
        then: {
          required: ["unavailableReason"],
          properties: {
            agents: {
              maxItems: 0,
            },
          },
        },
      },
      {
        if: {
          properties: {
            agents: {
              minItems: 1,
            },
          },
          required: ["agents"],
        },
        then: {
          required: ["turnId"],
        },
      },
    ],
  },
);

export const AgentSliderSchema = ExactObject(
  {
    stops: Type.Array(SchemaRef("AgentSliderStop"), {
      minItems: 3,
      maxItems: 7,
    }),
    homeStopId: Type.String({
      pattern: "^[A-Za-z0-9_-]{1,64}$",
    }),
  },
  {
    description:
      "Contract revision 70: the host's Agent Slider, absent when the host has none or cannot read it. Stops run left to right; homeStopId names the stop Reset to home returns to. A stop is never substituted: availability is ready, the first reason it cannot run, or computer-only for a stop that runs on the computer but whose provider or model this device's catalog leaves out. Clients decode tolerantly: a stop with an unknown availability or an unknown thinkingLevel keeps its id and label but cannot be chosen, and the rest of the slider stays.",
  },
);

export const AgentSliderStopSchema = ExactObject(
  {
    id: Type.String({
      pattern: "^[A-Za-z0-9_-]{1,64}$",
    }),
    label: Type.String({
      minLength: 1,
      maxLength: 24,
    }),
    providerLabel: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 256,
        description:
          "The configured provider's label, on every stop whose provider is configured except computer-only. Never an id.",
      }),
    ),
    modelLabel: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 256,
        description:
          "The model's human name: its catalog label on a ready stop, its name on a not-signed-in or hidden stop. Absent when only the id is known, and on unassigned, provider-missing, model-missing and computer-only stops.",
      }),
    ),
    providerId: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 256,
      }),
    ),
    modelId: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 512,
      }),
    ),
    thinkingLevel: Type.Optional(
      StringEnum(["off", "low", "medium", "high", "xhigh", "max"] as const, {
        description:
          "The level a turn on this stop runs with on this host: the stop's own level fitted to its model's levels. Absent when the stop has none or the model has no levels.",
      }),
    ),
    availability: StringEnum(
      [
        "ready",
        "unassigned",
        "provider-missing",
        "not-signed-in",
        "model-missing",
        "hidden",
        "computer-only",
      ] as const,
      {
        description:
          "computer-only: the stop runs on the computer, but its provider or model is one the phone catalog deliberately leaves out (an agent harness, an id past the length limit, an embedding model, or one past the size budget). Such a stop carries no ids, labels or level. providerId, modelId and thinkingLevel are sent only on ready stops.",
      },
    ),
  },
  {
    dependentRequired: {
      providerId: ["modelId"],
      modelId: ["providerId"],
      thinkingLevel: ["modelId"],
    },
    if: {
      properties: {
        availability: {
          const: "ready",
        },
      },
    },
    then: {
      required: ["providerId", "modelId"],
    },
    else: {
      not: {
        anyOf: [
          {
            required: ["providerId"],
          },
          {
            required: ["modelId"],
          },
          {
            required: ["thinkingLevel"],
          },
        ],
      },
    },
  },
);

export const ChatAgentsSchemas: Record<string, TSchema> = {
  ChatTask: ChatTaskSchema,
  ChatTaskProgress: ChatTaskProgressSchema,
  ChatAgentWorktree: ChatAgentWorktreeSchema,
  ChatAgentQuestion: ChatAgentQuestionSchema,
  ChatAgent: ChatAgentSchema,
  ChatAgentRoster: ChatAgentRosterSchema,
  AgentSlider: AgentSliderSchema,
  AgentSliderStop: AgentSliderStopSchema,
};
