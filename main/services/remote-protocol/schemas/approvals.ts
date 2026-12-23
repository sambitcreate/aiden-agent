import { Type, type TSchema } from "typebox";
import { ExactObject, SchemaRef, StringEnum, RawSchema } from "../schema-primitives.js";

export const ForegroundConfirmationSchema = ExactObject({
  confirmedForeground: Type.Literal(true),
});

export const ToolApprovalScopeSchema = StringEnum(["once", "chat", "always"] as const);

export const ApprovalScheduleSchema = ExactObject(
  {
    action: RawSchema({
      enum: ["create", "update", "pause", "resume", "remove", "run_now"],
    }),
    name: Type.String({
      minLength: 1,
      maxLength: 120,
    }),
    cadence: Type.String({
      minLength: 1,
      maxLength: 200,
      description:
        "Human cadence such as Weekdays at 9:00 AM, with the zone when it differs from the host's. Never cron syntax.",
    }),
    timezone: Type.String({
      minLength: 1,
      maxLength: 128,
      description: "IANA time zone the cadence is evaluated in.",
    }),
    nextRunAt: Type.Optional(
      Type.String({
        format: "date-time",
        maxLength: 40,
        pattern: "^\\d{4}-\\d{2}-\\d{2}T\\d{2}:\\d{2}:\\d{2}(\\.\\d{1,9})?Z$",
        description:
          "UTC next run. Present only while the task will run on its own: enabled, scheduling on, and not being removed.",
      }),
    ),
    mode: RawSchema({
      enum: ["llm", "script"],
    }),
    permission: RawSchema({
      enum: ["read-only", "full"],
    }),
    workspaceName: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 120,
        description: "Project the task runs in, when it has one.",
      }),
    ),
    connectors: Type.Array(
      Type.String({
        minLength: 1,
        maxLength: 120,
      }),
      {
        maxItems: 16,
        description: "Connector (MCP server) display names the task may use.",
      },
    ),
    providerName: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 120,
        description: "llm mode only.",
      }),
    ),
    modelName: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 256,
        description: "llm mode only.",
      }),
    ),
    notify: Type.Boolean(),
    enabled: Type.Boolean({
      description: "False when the task is saved paused.",
    }),
    schedulerEnabled: Type.Boolean({
      description:
        "False when scheduling is off on the host, so the task will not run automatically.",
    }),
    prompt: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 2000,
        description: "llm mode instructions, at most 2,000 characters.",
      }),
    ),
    script: Type.Optional(
      Type.String({
        minLength: 1,
        maxLength: 2000,
        description: "script mode command, at most 2,000 characters.",
      }),
    ),
    truncated: Type.Optional(
      Type.Literal(true, {
        description:
          "The prompt or script was shortened to fit. Present only with prompt or script.",
      }),
    ),
  },
  {
    description:
      "Contract revision 39. Display-only facts for a scheduled-task approval card, sent only to devices holding both schedule:cards and schedule:read. The host builds it from the validated scheduled-task details; it never changes canAllow and is never part of details. Text is trimmed and carries no control or bidirectional-override characters; prompt and script may contain line breaks. A client that cannot validate it drops it and shows the summary card.",
    allOf: [
      {
        if: {
          properties: {
            mode: {
              const: "llm",
            },
          },
          required: ["mode"],
        },
        then: {
          not: {
            required: ["script"],
          },
        },
      },
      {
        if: {
          properties: {
            mode: {
              const: "script",
            },
          },
          required: ["mode"],
        },
        then: {
          allOf: [
            {
              not: {
                required: ["prompt"],
              },
            },
            {
              not: {
                required: ["providerName"],
              },
            },
            {
              not: {
                required: ["modelName"],
              },
            },
          ],
        },
      },
      {
        if: {
          required: ["truncated"],
        },
        then: {
          anyOf: [
            {
              required: ["prompt"],
            },
            {
              required: ["script"],
            },
          ],
        },
      },
    ],
  },
);

export const PendingApprovalSchema = ExactObject({
  approvalId: Type.String(),
  streamId: Type.String(),
  chatId: Type.String(),
  summary: Type.String(),
  toolCallId: Type.String(),
  toolName: Type.String(),
  expiresAt: Type.String({
    format: "date-time",
  }),
  canAllow: Type.Boolean({
    description:
      "False when exact privileged details are intentionally host-only or the device lacks a capability required to allow this mutation; mobile clients must offer Deny only.",
  }),
  scopes: Type.Optional(
    Type.Array(SchemaRef("ToolApprovalScope"), {
      description:
        "Contract revision 17. Allow scopes this approval offers, always starting with once. Omitted when only a one-time allow is possible or canAllow is false; older clients that ignore it keep allowing once.",
      minItems: 2,
    }),
  ),
  schedule: Type.Optional(SchemaRef("ApprovalSchedule")),
});

export const ApprovalsSchemas: Record<string, TSchema> = {
  ForegroundConfirmation: ForegroundConfirmationSchema,
  ToolApprovalScope: ToolApprovalScopeSchema,
  ApprovalSchedule: ApprovalScheduleSchema,
  PendingApproval: PendingApprovalSchema,
};
