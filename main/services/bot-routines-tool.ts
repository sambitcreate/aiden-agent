// Electron-free Bot `routines` tool, shared by Electron desktop and `aiden serve`.

import type { AgentTool, AgentToolResult } from "@earendil-works/pi-agent-core";
import { Type } from "typebox";
import { localComputerNoun } from "../../renderer/shared/computer-noun.js";
import {
  BOT_ROUTINES_TOOL_NAME,
  BOT_ROUTINE_PROPOSAL_REASON_LIMIT,
  type BotRoutineProposalDecisionSummary,
} from "../../renderer/shared/bot-routine-proposals.js";
import {
  BOT_ROUTINE_MAX_MONTH_DAY,
  parseBotRoutineSchedule,
  type BotRoutineSchedule,
} from "../../renderer/shared/bot-routine-schedule.js";
import type { BotRoutine } from "./scheduled-bot-routines.js";
import { botWakeSourceLines } from "./bot-wake-sources.js";

function result(value: unknown): AgentToolResult<null> {
  return {
    content: [{ type: "text", text: JSON.stringify(value) }],
    details: null,
  };
}

function throwIfAborted(signal?: AbortSignal): void {
  if (signal?.aborted) throw new Error("Scheduled task action was cancelled.");
}

/** What the Bot asks a proposal or revision to show: a schedule or a trigger, exactly one. */
export interface BotRoutineProposalToolInput {
  name: string;
  prompt: string;
  schedule?: unknown;
  trigger?: unknown;
  reason?: string;
  requested?: boolean;
}

type BotRoutineProposalToolOutcome =
  | { ok: true; proposalId: string }
  | { ok: false; code: string; error: string; until?: number };

export interface BotRoutineDirectCreateInput {
  name: string;
  prompt: string;
  schedule: BotRoutineSchedule;
}

export interface BotRoutineDirectPatchInput {
  name?: string;
  prompt?: string;
  schedule?: BotRoutineSchedule;
  enabled?: boolean;
}

/**
 * What the Bot's `routines` tool may do. On direct person-started turns,
 * `create`, `enable`, and `update` activate or adjust scheduled routines
 * immediately; `propose` and `revise` show an approval card for unsolicited
 * suggestions, and `pause` turns one off.
 */
export interface BotRoutinesToolDependencies {
  list(botId: string): Promise<BotRoutine[]>;
  /** Turn one of this Bot's routines off. Throws when it is not this Bot's. */
  pause(botId: string, routineId: string): Promise<BotRoutine>;
  /** Whether the calling turn was started directly by the person (not a routine/peer/Bot message). */
  ownerStarted?(): Promise<boolean> | boolean;
  /** Whether the conversation has already read untrusted outside content (requires proposal card instead of direct mutation). */
  readOutside?(): Promise<boolean> | boolean;
  /** Create and immediately activate a scheduled routine on a person-started turn. */
  create?(botId: string, input: BotRoutineDirectCreateInput): Promise<BotRoutine>;
  /** Enable a paused routine (optionally updating it) on a person-started turn. */
  enable?(
    botId: string,
    routineId: string,
    patch?: Omit<BotRoutineDirectPatchInput, "enabled">,
  ): Promise<BotRoutine>;
  /** Update an existing routine on a person-started turn. */
  update?(botId: string, routineId: string, patch: BotRoutineDirectPatchInput): Promise<BotRoutine>;
  /** Store the proposal and show its card. */
  propose(
    botId: string,
    input: BotRoutineProposalToolInput,
  ): Promise<BotRoutineProposalToolOutcome>;
  /** Replace a card that still waits for an answer with a new one. */
  revise?(
    botId: string,
    proposalId: string,
    input: BotRoutineProposalToolInput,
  ): Promise<BotRoutineProposalToolOutcome | { ok: true; proposalId: string; replaced: string }>;
  /** Withdraw a card that still waits for an answer without counting as a person decline. */
  withdraw?(
    botId: string,
    proposalId: string,
  ): Promise<
    | { ok: true; proposalId: string }
    | { ok: false; code: "not_found" | "not_pending"; error: string }
  >;
  /** The suggestions still waiting for an answer. */
  pending?(botId: string): Promise<Array<{ proposalId: string; name: string; label: string }>>;
  /** This Bot's event routines (file change or link). Never includes a link or token. */
  eventRoutines?: {
    list(
      botId: string,
    ): Promise<Array<{ id: string; name: string; label: string; enabled: boolean }>>;
    /** Turn one off. Returns undefined when it is not this Bot's event routine. */
    pause(
      botId: string,
      routineId: string,
    ): Promise<{ id: string; name: string; label: string; enabled: boolean } | undefined>;
  };
  /** The newest answered suggestions, so the Bot learns what the person declined. */
  recentDecisions?(botId: string): Promise<BotRoutineProposalDecisionSummary[]>;
}

const BOT_ROUTINE_TIME = Type.String({
  pattern: "^([01][0-9]|2[0-3]):[0-5][0-9]$",
  description: 'Local 24-hour time, for example "08:41".',
});

const BOT_ROUTINE_SCHEDULE = Type.Union(
  [
    Type.Object(
      {
        kind: Type.Literal("once"),
        date: Type.String({ description: "YYYY-MM-DD" }),
        time: BOT_ROUTINE_TIME,
      },
      { additionalProperties: false },
    ),
    Type.Object(
      { kind: Type.Literal("daily"), time: BOT_ROUTINE_TIME },
      { additionalProperties: false },
    ),
    Type.Object(
      { kind: Type.Literal("weekdays"), time: BOT_ROUTINE_TIME },
      { additionalProperties: false },
    ),
    Type.Object(
      {
        kind: Type.Literal("weekly"),
        days: Type.Array(Type.Integer({ minimum: 0, maximum: 6 }), {
          minItems: 1,
          maxItems: 7,
          description: "Days of the week, 0 = Sunday … 6 = Saturday.",
        }),
        time: BOT_ROUTINE_TIME,
      },
      { additionalProperties: false },
    ),
    Type.Object(
      {
        kind: Type.Literal("monthly"),
        day: Type.Integer({ minimum: 1, maximum: BOT_ROUTINE_MAX_MONTH_DAY }),
        time: BOT_ROUTINE_TIME,
      },
      { additionalProperties: false },
    ),
  ],
  { description: "When the routine runs, in the person's local timezone." },
);

const BOT_ROUTINE_TRIGGER = Type.Object(
  {
    kind: Type.String({
      description:
        `"file_change" (a file in your folder changes), "webhook" (the routine gets its own link on this ${localComputerNoun(process.platform)}'s network) ` +
        'or "watch" (Aiden checks a page or a script on an interval and wakes you only when its output changes).',
    }),
    folder: Type.Optional(
      Type.String({
        description: 'file_change: a folder relative to your folder, for example "inbox".',
      }),
    ),
    pattern: Type.Optional(
      Type.String({ description: 'file_change: optional file pattern, for example "*.pdf".' }),
    ),
    source: Type.Optional(
      Type.Object(
        {
          type: Type.String({ description: '"url" or "script".' }),
          url: Type.Optional(
            Type.String({
              description:
                "url: an https address (http only for localhost), read with no sign-in and no redirects.",
            }),
          ),
          script: Type.Optional(
            Type.String({
              description:
                'script: a file relative to your folder, for example "scripts/ci-status.sh".',
            }),
          ),
        },
        { additionalProperties: true, description: "watch: what to check." },
      ),
    ),
    everyMinutes: Type.Optional(
      Type.Integer({
        minimum: 5,
        maximum: 1440,
        description: "watch: minutes between checks, 5 to 1440.",
      }),
    ),
  },
  { additionalProperties: true, description: "What starts the routine, instead of a schedule." },
);

const PROPOSAL_FIELDS = ["name", "schedule", "trigger", "prompt", "reason", "requested"] as const;
const DIRECT_CREATE_FIELDS = ["name", "schedule", "prompt"] as const;
const DIRECT_ENABLE_FIELDS = ["id", "name", "schedule", "prompt"] as const;
const DIRECT_UPDATE_FIELDS = ["id", "name", "schedule", "prompt", "enabled"] as const;

function parseDirectRoutineText(value: unknown, field: string, maxLength: number): string {
  if (typeof value !== "string") throw new Error(`Invalid routine ${field}.`);
  const trimmed = value.trim();
  if (!trimmed || trimmed.length > maxLength) throw new Error(`Invalid routine ${field}.`);
  return trimmed;
}

function parseDirectRoutinePatch(
  fields: Record<string, unknown>,
  allowEnabled: boolean,
): BotRoutineDirectPatchInput {
  const patch: BotRoutineDirectPatchInput = {};
  if (fields.name !== undefined) patch.name = parseDirectRoutineText(fields.name, "name", 120);
  if (fields.prompt !== undefined)
    patch.prompt = parseDirectRoutineText(fields.prompt, "prompt", 4000);
  if (fields.schedule !== undefined) patch.schedule = parseBotRoutineSchedule(fields.schedule);
  if (allowEnabled && fields.enabled !== undefined) {
    if (typeof fields.enabled !== "boolean") throw new Error("Invalid routine enabled flag.");
    patch.enabled = fields.enabled;
  }
  return patch;
}

function proposalInput(fields: Record<string, unknown>): BotRoutineProposalToolInput {
  return {
    name: typeof fields.name === "string" ? fields.name : "",
    prompt: typeof fields.prompt === "string" ? fields.prompt : "",
    ...(fields.schedule !== undefined ? { schedule: fields.schedule } : {}),
    ...(fields.trigger !== undefined ? { trigger: fields.trigger } : {}),
    ...(fields.reason !== undefined ? { reason: String(fields.reason) } : {}),
    ...(fields.requested === true ? { requested: true } : {}),
  };
}

function refused(outcome: { code: string; error: string; until?: number }): AgentToolResult<null> {
  return result({
    ok: false,
    code: outcome.code,
    error: outcome.error,
    ...(outcome.until !== undefined ? { until: new Date(outcome.until).toISOString() } : {}),
  });
}

function routinesRequest(fields: Record<string, unknown>, allowed: readonly string[]): void {
  for (const key of Object.keys(fields)) {
    if (!allowed.includes(key)) throw new Error("Invalid routine request.");
  }
}

export function createBotRoutinesTool(
  botId: string,
  routines: BotRoutinesToolDependencies,
): AgentTool {
  const canCreate = Boolean(routines.create);
  const canEnable = Boolean(routines.enable);
  const canUpdate = Boolean(routines.update);
  const actions = [
    "list",
    ...(canCreate ? ["create"] : []),
    ...(canEnable ? ["enable"] : []),
    ...(canUpdate ? ["update"] : []),
    "propose",
    "pause",
    ...(routines.revise ? ["revise"] : []),
    ...(routines.withdraw ? ["withdraw"] : []),
  ].map((action) => Type.Literal(action));
  const triggers = Boolean(routines.eventRoutines);
  return {
    name: BOT_ROUTINES_TOOL_NAME,
    label: "Routines",
    description:
      "This Bot's routines: future turns in this same conversation, at a time or when something happens. " +
      `Actions: list; ` +
      (canCreate
        ? "create (name, prompt, schedule) creates and immediately activates a scheduled routine when the person asks for one; "
        : "") +
      (canEnable
        ? "enable (id from list, optional name/prompt/schedule) activates a paused routine directly without creating a duplicate; "
        : "") +
      (canUpdate
        ? "update (id from list, optional name/prompt/schedule/enabled) updates an existing routine when the person asks; "
        : "") +
      `propose (name, prompt, and a schedule${triggers ? " or a trigger" : ""}, optional reason) shows the person an Add routine card to approve or decline; ` +
      (routines.revise
        ? "revise (proposalId from list or propose, plus the same fields) replaces a card that still waits for an answer, without taking another slot; "
        : "") +
      (routines.withdraw
        ? "withdraw (proposalId from list or propose) cancels a card still waiting for an answer; "
        : "") +
      "pause (id from list) turns a routine off. " +
      (canCreate
        ? "When the person explicitly asks for a scheduled routine, check-in, or reminder, list first to see if a matching paused routine already exists (use enable or update), otherwise call create directly so it starts right away. Use propose for unsolicited suggestions or event triggers. "
        : "When the person asks for a future wake-up, reminder, check-in, or recurring task, propose it directly. Suggest an unrequested routine only when it would clearly help and the person has not declined it. ") +
      "list also returns pendingSuggestions (cards still waiting) and recentDecisions: what the person accepted or declined, with why when they said. Don't suggest something like a declined routine, and when a reason was wrong_time, a different time may fit.\n" +
      botWakeSourceLines().join("\n"),
    parameters: Type.Object(
      {
        action: Type.Union(actions),
        id: Type.Optional(
          Type.String({
            description:
              canEnable || canUpdate
                ? "Exact routine id from list (pause, enable, or update)."
                : "Exact routine id from list (pause).",
          }),
        ),
        ...(routines.revise || routines.withdraw
          ? {
              proposalId: Type.Optional(
                Type.String({
                  description:
                    "Exact id of the waiting card to replace (revise) or cancel (withdraw).",
                }),
              ),
            }
          : {}),
        name: Type.Optional(
          Type.String({ description: 'Short routine name, for example "Weekly meal prep".' }),
        ),
        schedule: Type.Optional(BOT_ROUTINE_SCHEDULE),
        ...(triggers ? { trigger: Type.Optional(BOT_ROUTINE_TRIGGER) } : {}),
        prompt: Type.Optional(
          Type.String({ description: "What you should do each time the routine runs." }),
        ),
        ...(canUpdate
          ? {
              enabled: Type.Optional(
                Type.Boolean({ description: "Whether the routine is active (update)." }),
              ),
            }
          : {}),
        reason: Type.Optional(
          Type.String({
            maxLength: BOT_ROUTINE_PROPOSAL_REASON_LIMIT,
            description: "One line on why this would help them.",
          }),
        ),
        requested: Type.Optional(
          Type.Boolean({
            description: "true only when the person asked for this routine in this conversation.",
          }),
        ),
      },
      { additionalProperties: false },
    ),
    execute: async (_toolCallId, rawParams, signal): Promise<AgentToolResult<null>> => {
      throwIfAborted(signal);
      if (!rawParams || typeof rawParams !== "object" || Array.isArray(rawParams)) {
        throw new Error("Invalid routine request.");
      }
      const { action, ...fields } = rawParams as Record<string, unknown>;
      const proposalFields = triggers
        ? PROPOSAL_FIELDS
        : PROPOSAL_FIELDS.filter((key) => key !== "trigger");
      const requireDirectAllowed = async (): Promise<AgentToolResult<null> | undefined> => {
        if (!routines.ownerStarted || !(await routines.ownerStarted())) {
          return refused({
            code: "not_person_turn",
            error:
              "Only a turn the person started can create, enable, or update a routine directly.",
          });
        }
        if (!routines.readOutside || (await routines.readOutside())) {
          return refused({
            code: "outside_content_tainted",
            error:
              "This conversation has read outside content, so use routines with action propose so the person can confirm the routine on a card.",
          });
        }
        return undefined;
      };
      if (action === "list") {
        routinesRequest(fields, []);
        const eventRoutines = (await routines.eventRoutines?.list(botId)) ?? [];
        return result({
          routines: (await routines.list(botId)).map((routine) => ({
            id: routine.id,
            name: routine.name,
            label: routine.label,
            enabled: routine.enabled,
          })),
          ...(routines.eventRoutines
            ? {
                eventRoutines: eventRoutines.map((routine) => ({ ...routine, kind: "event" })),
              }
            : {}),
          ...(routines.pending ? { pendingSuggestions: await routines.pending(botId) } : {}),
          recentDecisions: (await routines.recentDecisions?.(botId)) ?? [],
        });
      }
      if (action === "create" && routines.create) {
        routinesRequest(fields, DIRECT_CREATE_FIELDS);
        const denied = await requireDirectAllowed();
        if (denied) return denied;
        const created = await routines.create(botId, {
          name: parseDirectRoutineText(fields.name, "name", 120),
          prompt: parseDirectRoutineText(fields.prompt, "prompt", 4000),
          schedule: parseBotRoutineSchedule(fields.schedule),
        });
        return result({
          ok: true,
          routine: {
            id: created.id,
            name: created.name,
            label: created.label,
            enabled: created.enabled,
          },
          message:
            "Routine created and active. The person can pause or edit it anytime in this Bot's Routines.",
        });
      }
      if (action === "enable" && routines.enable) {
        routinesRequest(fields, DIRECT_ENABLE_FIELDS);
        if (typeof fields.id !== "string" || !fields.id)
          throw new Error("Invalid routine request.");
        const denied = await requireDirectAllowed();
        if (denied) return denied;
        const patch = parseDirectRoutinePatch(fields, false);
        const enabled = await routines.enable(
          botId,
          fields.id,
          Object.keys(patch).length > 0 ? patch : undefined,
        );
        return result({
          ok: true,
          routine: {
            id: enabled.id,
            name: enabled.name,
            label: enabled.label,
            enabled: enabled.enabled,
          },
          message:
            "Routine enabled and active. The person can pause or edit it anytime in this Bot's Routines.",
        });
      }
      if (action === "update" && routines.update) {
        routinesRequest(fields, DIRECT_UPDATE_FIELDS);
        if (typeof fields.id !== "string" || !fields.id)
          throw new Error("Invalid routine request.");
        const denied = await requireDirectAllowed();
        if (denied) return denied;
        const patch = parseDirectRoutinePatch(fields, true);
        if (Object.keys(patch).length === 0) throw new Error("Invalid routine request.");
        const updated = await routines.update(botId, fields.id, patch);
        return result({
          ok: true,
          routine: {
            id: updated.id,
            name: updated.name,
            label: updated.label,
            enabled: updated.enabled,
          },
          message: "Routine updated.",
        });
      }
      if (action === "pause") {
        routinesRequest(fields, ["id"]);
        if (typeof fields.id !== "string" || !fields.id)
          throw new Error("Invalid routine request.");
        const event = await routines.eventRoutines?.pause(botId, fields.id);
        if (event) return result({ routine: { ...event, kind: "event" } });
        const paused = await routines.pause(botId, fields.id);
        return result({
          routine: {
            id: paused.id,
            name: paused.name,
            label: paused.label,
            enabled: paused.enabled,
          },
        });
      }
      if (action === "propose") {
        routinesRequest(fields, proposalFields);
        const outcome = await routines.propose(botId, proposalInput(fields));
        if (!outcome.ok) return refused(outcome);
        return result({
          ok: true,
          proposalId: outcome.proposalId,
          message:
            "I've shown the person an Add routine card. Don't ask again unless they bring it up; to change it before they answer, use revise.",
        });
      }
      if (action === "revise" && routines.revise) {
        const { proposalId, ...rest } = fields;
        routinesRequest(rest, proposalFields);
        if (typeof proposalId !== "string" || !proposalId)
          throw new Error("Invalid routine request.");
        const outcome = await routines.revise(botId, proposalId, proposalInput(rest));
        if (!outcome.ok) return refused(outcome);
        return result({
          ok: true,
          proposalId: outcome.proposalId,
          message: "I've replaced the card with the revised one. The person answers the new card.",
        });
      }
      if (action === "withdraw" && routines.withdraw) {
        routinesRequest(fields, ["proposalId"]);
        if (typeof fields.proposalId !== "string" || !fields.proposalId)
          throw new Error("Invalid routine request.");
        const outcome = await routines.withdraw(botId, fields.proposalId);
        if (!outcome.ok) return refused(outcome);
        return result({
          ok: true,
          proposalId: outcome.proposalId,
          message: "Withdrew the pending routine suggestion.",
        });
      }
      throw new Error("Invalid routine request.");
    },
  };
}
