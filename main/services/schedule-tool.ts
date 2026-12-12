import { Type } from "typebox";
import {
  scheduledTaskScriptName,
  SCRIPT_REVIEW_REQUIRED,
  scriptLocationLabel,
  type ScheduledScriptBinding,
} from "./schedule-script-policy.js";
import {
  formatScheduledTaskTriggerLabel,
  isPrivateWatchAddress,
  parseScheduledTaskPrecheck,
  parseScheduledTaskTrigger,
  SCHEDULED_TASK_CODEMODE_LIMITS,
  SCHEDULED_TASK_TIME_LIMITS,
  type ScheduledTaskCodemodePrecheck,
  type ScheduledTaskTrigger,
} from "../../renderer/shared/scheduled-task-trigger.js";
import { createScheduledCodemodeBinding, scanScheduledCodemodeAst } from "./scheduled-codemode.js";
import { localComputerNoun } from "../../renderer/shared/computer-noun.js";
import type { AgentTool, AgentToolResult } from "@earendil-works/pi-agent-core";
import { mcpServerOffersTools } from "../../renderer/shared/mcp-exposure.js";
import {
  ASSISTANT_SCHEDULE_EXECUTION_PROFILE,
  assertSafeScheduledPrompt,
  recommendedScheduledPermission,
  validateScheduledMcpServerIds,
} from "./schedule-guard.js";
import {
  assertChatTaskCadence,
  nextScheduledRun,
  systemTimezone,
  validateTimezone,
} from "./schedule-store.js";
import type {
  AppSettings,
  McpServer,
  ScheduledCodemodeBinding,
  ScheduledRun,
  ScheduledMcpServerBinding,
  ScheduledTask,
  ScheduledTaskInput,
  StoredProvider,
  Workspace,
} from "./types.js";
import {
  assertScheduledMcpServerBindings,
  scheduledMcpServerBinding,
  validateScheduledMcpServerBindings,
} from "./schedule-mcp-binding.js";
import { SCHEDULED_PROVIDER_FINGERPRINT } from "./schedule-provider-binding.js";
import { declarePiRuntimeReplay } from "./pi-runtime-tool.js";
import {
  ASSISTANT_AUTOMATION_CRON_LIMIT,
  ASSISTANT_AUTOMATION_EDIT_TOOL_NAME,
  ASSISTANT_AUTOMATION_MCP_SERVER_ID_LIMIT,
  ASSISTANT_AUTOMATION_MCP_SERVER_NAME_LIMIT,
  ASSISTANT_AUTOMATION_MODEL_ID_LIMIT,
  ASSISTANT_AUTOMATION_MODEL_NAME_LIMIT,
  ASSISTANT_AUTOMATION_NAME_LIMIT,
  ASSISTANT_AUTOMATION_PROMPT_LIMIT,
  ASSISTANT_AUTOMATION_PROVIDER_ID_LIMIT,
  ASSISTANT_AUTOMATION_PROVIDER_NAME_LIMIT,
  ASSISTANT_AUTOMATION_TIMEZONE_LIMIT,
  ASSISTANT_AUTOMATION_TASK_ID_LIMIT,
  ASSISTANT_AUTOMATION_TOOL_NAME,
  ASSISTANT_AUTOMATION_WORKSPACE_ID_LIMIT,
  ASSISTANT_AUTOMATION_WORKSPACE_NAME_LIMIT,
  type AssistantAutomationApprovalDetails,
  type ScheduledTaskApprovalDetails,
} from "../../renderer/shared/assistant.js";
import { formatScheduledTaskCadence } from "../../renderer/shared/scheduled-task-presentation.js";
import {
  BOT_ROUTINE_MAX_MONTH_DAY,
  parseBotRoutineSchedule,
  type BotRoutineSchedule,
} from "../../renderer/shared/bot-routine-schedule.js";
import { unattendedFallbackProviderId } from "../../renderer/shared/acp-harness.js";
import {
  BOT_ROUTINE_PROPOSAL_REASON_LIMIT,
  BOT_ROUTINES_TOOL_NAME,
  type BotRoutineProposalDecisionSummary,
} from "../../renderer/shared/bot-routine-proposals.js";
import type { BotRoutine } from "./scheduled-bot-routines.js";
import { botWakeSourceLines } from "./bot-wake-sources.js";

export const SCHEDULE_TOOL_NAME = ASSISTANT_AUTOMATION_TOOL_NAME;
export const EDIT_AUTOMATION_TOOL_NAME = ASSISTANT_AUTOMATION_EDIT_TOOL_NAME;
export const LIST_SCHEDULED_TASKS_TOOL_NAME = "list_scheduled_tasks";

type ScheduleToolAction = "create" | "update" | "list" | "pause" | "resume" | "remove" | "run_now";

/** The `trigger` an Assistant create may carry instead of a cron (docs/scheduled-task-triggers.md). */
const SCHEDULE_TRIGGER_PARAMETER = Type.Unsafe<Record<string, unknown>>({
  type: "object",
  description:
    'Create only, instead of cron: run when something happens. Watch: {kind:"watch", source:{type:"url", url} or {type:"script", script}, everyMinutes 5-1440}; the task runs only when the page changes or the script prints something. Link: {kind:"webhook", gapMinutes 1-60, optional filters [{path, equals}], dedupePath, includeFields, signatureHeader}; the person creates the private link later from the task\'s details and you never see it, so tell them to do that. A task that runs when a connected app (Mail, Calendar) has news is set up by the person in the task editor, not here. What happened reaches the run as data.',
});

/** Extended `trigger` accepted in ordinary workspace chats (adds zero-token codemode watches and MCP push events). */
const STANDARD_SCHEDULE_TRIGGER_PARAMETER = Type.Unsafe<Record<string, unknown>>({
  type: "object",
  description:
    'Create only, instead of cron or run_at: run when something happens. Watch: {kind:"watch", source:{type:"url", url} | {type:"script", script} | {type:"codemode", code, args?}, everyMinutes 5-1440 (or 1-1440 for codemode; codemode also accepts every_seconds 15-3600, requiring expires_at when < 60)}. MCP push event: {kind:"mcp_event", server_id, event, resource_uri?, args?, code?}. Link: {kind:"webhook", gapMinutes 1-60, optional filters [{path, equals}], dedupePath, includeFields, signatureHeader}. What happened reaches the run as data.',
});

const SCHEDULE_PRECHECK_PARAMETER = Type.Unsafe<Record<string, unknown>>({
  type: "object",
  description:
    "Optional zero-token JS codemode pre-check for cron LLM tasks: {code, args?}. Runs in QuickJS before invoking the model; only wakes the LLM when it returns {wake:{prompt, summary?}}.",
});

function optionalScheduleText(description: string, maxLength?: number) {
  return Type.Optional(
    Type.String(maxLength === undefined ? { description } : { maxLength, description }),
  );
}

function optionalScheduleBoolean(description: string) {
  return Type.Optional(Type.Boolean({ description }));
}

function optionalSchedulePermission(description: string) {
  return Type.Optional(
    Type.Union([Type.Literal("read-only"), Type.Literal("full")], { description }),
  );
}

function optionalScheduleMcpIds(
  description: string,
  item?: { description: string; maxLength: number },
) {
  return Type.Optional(
    Type.Array(
      item
        ? Type.String({ maxLength: item.maxLength, description: item.description })
        : Type.String(),
      { maxItems: 16, description },
    ),
  );
}

interface ScheduleToolParams {
  action: ScheduleToolAction;
  id?: string;
  taskName?: string;
  expectedUpdatedAt?: number;
  name?: string;
  cron?: string;
  timezone?: string;
  mode?: "llm" | "script";
  prompt?: string;
  script?: string;
  workspaceId?: string;
  clearWorkspace?: boolean;
  permission?: "read-only" | "full";
  mcpServerIds?: string[];
  notify?: boolean;
  /** Create only: post each run into the chat that made the task. */
  post_in_chat?: boolean;
  /** Create only: run when a watch sees a change, an MCP event arrives, or a link is called, instead of on a cron. */
  trigger?: unknown;
  /** Optional one-shot execution time (ISO-8601 timestamp or relative like "in 20 minutes", up to 1 year ahead). */
  run_at?: string | number | null;
  /** Optional auto-stop deadline (ISO-8601 timestamp or relative like "in 2 hours", up to 1 year ahead). */
  expires_at?: string | number | null;
  /** Optional zero-token JS codemode pre-check for cron LLM tasks: { code, args? }. */
  precheck?: unknown;
}

interface EditAutomationToolParams {
  id: string;
  expectedUpdatedAt: number;
  name?: string;
  cron?: string;
  timezone?: string;
  prompt?: string;
  workspaceId?: string;
  clearWorkspace?: boolean;
  permission?: "read-only" | "full";
  mcpServerIds?: string[];
  notify?: boolean;
}

export interface AssistantScheduleModelSelection {
  providerId: string;
  providerName: string;
  model: string;
  modelName: string;
  providerFingerprint: string;
}

export type ScheduleToolAccess =
  | {
      kind: "standard";
      defaultWorkspaceId?: string;
      modelSelection?: AssistantScheduleModelSelection;
      /**
       * The ordinary workspace chat the tool runs in. A task created here
       * posts its runs into this chat unless `post_in_chat` is false.
       */
      originChatId?: string;
    }
  | {
      kind: "assistant-attended";
      modelSelection: AssistantScheduleModelSelection;
    };

export interface AssistantScheduleProposal {
  input: ScheduledTaskInput;
  expectedUpdatedAt?: number;
  details: Omit<
    AssistantAutomationApprovalDetails,
    "schedulerEnabled" | "workspaceName" | "mcpServerNames" | keyof AssistantScheduleModelSelection
  >;
}

// Approval state belongs to this invocation, not the model's JSON arguments.
// The runtime hashes those arguments after approval; hidden symbol properties
// make them invalid JSON and prevent an approved task from ever dispatching.
const approvedMcpByArguments = new WeakMap<object, ScheduledMcpServerBinding[]>();

export function attachAssistantScheduleMcpApproval(
  args: unknown,
  bindings: readonly ScheduledMcpServerBinding[],
): void {
  if (!args || typeof args !== "object" || Array.isArray(args)) {
    throw new Error("Automation approval arguments are invalid.");
  }
  approvedMcpByArguments.set(args, structuredClone([...bindings]));
}

function approvedMcpBindings(
  args: unknown,
  serverIds: readonly string[],
): ScheduledMcpServerBinding[] {
  if (serverIds.length === 0) return [];
  const bindings =
    args && typeof args === "object" && !Array.isArray(args)
      ? validateScheduledMcpServerBindings(approvedMcpByArguments.get(args))
      : undefined;
  if (
    bindings?.length !== serverIds.length ||
    serverIds.some((id, index) => bindings[index]?.id !== id)
  ) {
    throw new Error("The exact MCP approval expired before this automation could be saved.");
  }
  return bindings;
}

export function validateAssistantScheduleModelSelection(
  selection: AssistantScheduleModelSelection,
): AssistantScheduleModelSelection {
  const providerId = bounded(
    required(selection.providerId, "Provider ID"),
    "Provider ID",
    ASSISTANT_AUTOMATION_PROVIDER_ID_LIMIT,
  );
  const providerName = bounded(
    required(selection.providerName, "Provider name"),
    "Provider name",
    ASSISTANT_AUTOMATION_PROVIDER_NAME_LIMIT,
  );
  const model = bounded(
    required(selection.model, "Model ID"),
    "Model ID",
    ASSISTANT_AUTOMATION_MODEL_ID_LIMIT,
  );
  const modelName = bounded(
    required(selection.modelName, "Model name"),
    "Model name",
    ASSISTANT_AUTOMATION_MODEL_NAME_LIMIT,
  );
  if (!SCHEDULED_PROVIDER_FINGERPRINT.test(selection.providerFingerprint)) {
    throw new Error("Provider fingerprint is invalid.");
  }
  for (const [value, label] of [
    [providerId, "Provider ID"],
    [providerName, "Provider name"],
    [model, "Model ID"],
    [modelName, "Model name"],
  ] as const) {
    assertSafeDisplayText(value, label);
  }
  return {
    providerId,
    providerName,
    model,
    modelName,
    providerFingerprint: selection.providerFingerprint,
  };
}

function scheduleToolParams(value: unknown): Partial<ScheduleToolParams> {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Partial<ScheduleToolParams>)
    : {};
}

export function scheduleToolRequiresApproval(value: unknown): boolean {
  return scheduleToolParams(value).action !== "list";
}

function approvalDisplayValue(value: unknown, limit: number, fallback: string): string {
  const candidate =
    typeof value === "string" ? value.replace(/\s+/gu, " ").trim().replace(/"/gu, "″") : "";
  if (!candidate) return fallback;
  const safe = [...candidate]
    .filter((character) => {
      const codePoint = character.codePointAt(0) ?? 0;
      return !(
        codePoint <= 0x1f ||
        (codePoint >= 0x7f && codePoint <= 0x9f) ||
        codePoint === 0x061c ||
        codePoint === 0x200e ||
        codePoint === 0x200f ||
        (codePoint >= 0x202a && codePoint <= 0x202e) ||
        codePoint === 0x2028 ||
        codePoint === 0x2029 ||
        (codePoint >= 0x2066 && codePoint <= 0x2069)
      );
    })
    .join("")
    .slice(0, limit);
  return safe || fallback;
}

function approvalTaskLabel(params: Partial<ScheduleToolParams>): string {
  const name = approvalDisplayValue(params.taskName, ASSISTANT_AUTOMATION_NAME_LIMIT, "");
  if (name) return `"${name}"`;
  return approvalDisplayValue(params.id, ASSISTANT_AUTOMATION_TASK_ID_LIMIT, "?");
}

function approvalScheduleLabel(
  cron: string | undefined,
  timezone: string | undefined,
  keepsExistingTimezone = false,
): string {
  const explicitTimezone = approvalDisplayValue(timezone, ASSISTANT_AUTOMATION_TIMEZONE_LIMIT, "");
  const resolvedTimezone = explicitTimezone || systemTimezone();
  const cadence = formatScheduledTaskCadence(cron?.trim() || "", resolvedTimezone);
  if (keepsExistingTimezone && !explicitTimezone) {
    return cadence === "Custom schedule"
      ? "custom schedule in the existing timezone"
      : `${cadence} (existing timezone)`;
  }
  return cadence === "Custom schedule" ? `custom schedule in ${resolvedTimezone}` : cadence;
}

const RELATIVE_DURATION_TOKEN =
  /(\d+(?:\.\d+)?)\s*(seconds?|secs?|s|minutes?|mins?|m|hours?|hrs?|h|days?|d|weeks?|wks?|w)\b/giu;

const ISO_DATE_SPEC =
  /^\d{4}-\d{2}-\d{2}(?:[T ]\d{2}:\d{2}(?::\d{2}(?:\.\d{1,6})?)?(?:Z|[+-]\d{2}:?\d{2})?)?$/iu;

function durationUnitMs(unit: string): number {
  const normalized = unit.toLowerCase();
  if (normalized === "s" || normalized.startsWith("sec")) return 1_000;
  if (normalized === "m" || normalized.startsWith("min")) return 60_000;
  if (normalized === "h" || normalized.startsWith("hr") || normalized.startsWith("hour"))
    return 3_600_000;
  if (normalized === "d" || normalized.startsWith("day")) return 86_400_000;
  return 7 * 86_400_000;
}

/**
 * Parse an ISO-8601 timestamp, finite epoch ms number, or relative duration
 * like `"in 20 minutes"` / `"in 2 hours"` into an epoch ms timestamp in the
 * future (up to `SCHEDULED_TASK_TIME_LIMITS.maxHorizonMs` ahead).
 */
export function parseScheduleTimeSpec(value: unknown, label: string, from = new Date()): number {
  const nowMs = from.getTime();
  let timestamp: number | undefined;
  if (typeof value === "number") {
    if (!Number.isSafeInteger(value) || value < 0) {
      throw new Error(`${label} must be a valid timestamp.`);
    }
    timestamp = value;
  } else if (typeof value === "string") {
    const trimmed = value.trim();
    if (!trimmed) {
      throw new Error(
        `${label} must be an ISO timestamp or relative duration like "in 20 minutes".`,
      );
    }
    if (ISO_DATE_SPEC.test(trimmed)) {
      const parsed = Date.parse(trimmed);
      if (Number.isFinite(parsed)) timestamp = parsed;
    } else {
      const body = trimmed.replace(/^in\s+/iu, "").trim();
      let consumed = 0;
      let totalMs = 0;
      let matched = 0;
      const matches = [...body.matchAll(RELATIVE_DURATION_TOKEN)];
      for (const match of matches) {
        const index = match.index ?? 0;
        const gap = body.slice(consumed, index).trim();
        if (gap && gap !== "," && gap.toLowerCase() !== "and") {
          matched = 0;
          break;
        }
        const amount = Number(match[1]);
        if (!Number.isFinite(amount) || amount <= 0) {
          matched = 0;
          break;
        }
        totalMs += amount * durationUnitMs(match[2]!);
        consumed = index + match[0].length;
        matched += 1;
      }
      if (matched > 0 && body.slice(consumed).trim() === "") {
        timestamp = Math.round(nowMs + totalMs);
      }
    }
  }
  if (timestamp === undefined || !Number.isFinite(timestamp)) {
    throw new Error(
      `${label} must be an ISO-8601 timestamp or relative duration like "in 20 minutes" or "in 2 hours".`,
    );
  }
  if (timestamp <= nowMs) {
    throw new Error(`${label} must be in the future.`);
  }
  if (timestamp > nowMs + SCHEDULED_TASK_TIME_LIMITS.maxHorizonMs) {
    throw new Error(`${label} cannot be more than one year ahead.`);
  }
  return timestamp;
}

function formatApprovalTimestamp(timestamp: number, timezone: string): string {
  try {
    return new Intl.DateTimeFormat("en-US", {
      month: "short",
      day: "numeric",
      year: "numeric",
      hour: "numeric",
      minute: "2-digit",
      timeZone: timezone,
    })
      .format(new Date(timestamp))
      .replace(/[\u202f\u00a0]/gu, " ");
  } catch {
    return new Date(timestamp).toISOString();
  }
}

function safeApprovalMultilineText(value: string, limit: number): string {
  const safe = [...value]
    .filter((character) => {
      const codePoint = character.codePointAt(0) ?? 0;
      const allowedWhitespace = codePoint === 0x09 || codePoint === 0x0a || codePoint === 0x0d;
      return !(
        (!allowedWhitespace && codePoint <= 0x1f) ||
        (codePoint >= 0x7f && codePoint <= 0x9f) ||
        codePoint === 0x061c ||
        codePoint === 0x200e ||
        codePoint === 0x200f ||
        (codePoint >= 0x202a && codePoint <= 0x202e) ||
        codePoint === 0x2028 ||
        codePoint === 0x2029 ||
        (codePoint >= 0x2066 && codePoint <= 0x2069)
      );
    })
    .join("")
    .trim();
  if (safe.length <= limit) return safe;
  return `${safe.slice(0, Math.max(0, limit - 1)).trimEnd()}…`;
}

function normalizeToolTriggerInput(value: unknown): unknown {
  if (!value || typeof value !== "object" || Array.isArray(value)) return value;
  const record = value as Record<string, unknown>;
  if (record.kind === "watch") {
    const next: Record<string, unknown> = { ...record };
    if (next.everySeconds === undefined && "every_seconds" in next) {
      next.everySeconds = next.every_seconds;
      delete next.every_seconds;
    }
    if (next.everyMinutes === undefined && "every_minutes" in next) {
      next.everyMinutes = next.every_minutes;
      delete next.every_minutes;
    }
    const source =
      next.source && typeof next.source === "object" && !Array.isArray(next.source)
        ? (next.source as Record<string, unknown>)
        : undefined;
    if (
      source?.type === "codemode" &&
      typeof next.everySeconds === "number" &&
      Number.isInteger(next.everySeconds) &&
      next.everyMinutes === undefined
    ) {
      next.everyMinutes = Math.max(
        SCHEDULED_TASK_CODEMODE_LIMITS.minEveryMinutes,
        Math.ceil(next.everySeconds / 60),
      );
    }
    return next;
  }
  if (record.kind === "mcp_event") {
    const next: Record<string, unknown> = { ...record };
    if (next.serverId === undefined && "server_id" in next) {
      next.serverId = next.server_id;
      delete next.server_id;
    }
    if (next.resourceUri === undefined && "resource_uri" in next) {
      next.resourceUri = next.resource_uri;
      delete next.resource_uri;
    }
    return next;
  }
  return value;
}

/**
 * The trigger a create asks for, checked strictly. Aiden Assistant tasks may
 * watch an address or run from a link, never run a script unattended.
 */
function toolTrigger(value: unknown, assistant: boolean): ScheduledTaskTrigger | undefined {
  if (value === undefined) return undefined;
  const trigger = parseScheduledTaskTrigger(assistant ? value : normalizeToolTriggerInput(value));
  // A connected app's source is chosen by the person with Find sources in the task editor.
  if (trigger.kind === "connector") {
    throw new Error(
      "A task that runs when a connected app has news is set up in the task editor, where you choose its source with Find sources.",
    );
  }
  if (
    assistant &&
    trigger.kind === "watch" &&
    (trigger.source.type === "script" || trigger.source.type === "codemode")
  ) {
    throw new Error(
      "Aiden Assistant automations can watch a web address or run from a link, not run a script.",
    );
  }
  if (assistant && trigger.kind === "mcp_event") {
    throw new Error(
      "Aiden Assistant automations can watch a web address or run from a link, not subscribe to MCP push events.",
    );
  }
  // A proposed watch never points at this computer or a private network; the person can set one up in the editor.
  if (trigger.kind === "watch" && trigger.source.type === "url") {
    if (isPrivateWatchAddress(trigger.source.url)) {
      throw new Error(
        "A task Aiden proposes can't watch this computer or a private network address. The person can set that up in the task editor.",
      );
    }
    // Its checks connect only to public addresses, wherever the name resolves.
    return { ...trigger, agentProposed: true };
  }
  return trigger;
}

function triggerLabelForSummary(value: unknown): string | undefined {
  if (value === undefined) return undefined;
  try {
    return formatScheduledTaskTriggerLabel(
      parseScheduledTaskTrigger(normalizeToolTriggerInput(value)),
    );
  } catch {
    return "an invalid trigger";
  }
}

export function summarizeScheduleToolCall(value: unknown): string {
  const params = scheduleToolParams(value);
  switch (params.action) {
    case "create": {
      const when =
        triggerLabelForSummary(params.trigger) ??
        (params.run_at !== undefined && params.run_at !== null
          ? `once (${approvalDisplayValue(String(params.run_at), 64, "scheduled")})`
          : approvalScheduleLabel(params.cron, params.timezone));
      const precheckNote = params.precheck !== undefined ? " with JS pre-check" : "";
      return `Create scheduled task "${approvalDisplayValue(params.name, ASSISTANT_AUTOMATION_NAME_LIMIT, "Untitled")}" (${when}) with ${params.mode === "script" ? "Full" : params.permission === "full" || (params.mcpServerIds?.length ?? 0) > 0 ? "Full" : "read-only"} access${(params.mcpServerIds?.length ?? 0) > 0 ? " and MCP tools" : ""}${precheckNote}`;
    }
    case "update": {
      const changes = [
        params.name !== undefined ? "name" : undefined,
        params.cron !== undefined
          ? `schedule to ${approvalScheduleLabel(params.cron, params.timezone, true)}`
          : undefined,
        params.run_at !== undefined
          ? params.run_at === null
            ? "clear one-shot time"
            : `one-shot time to ${approvalDisplayValue(String(params.run_at), 64, "scheduled")}`
          : undefined,
        params.expires_at !== undefined
          ? params.expires_at === null
            ? "clear expiry"
            : `expiry to ${approvalDisplayValue(String(params.expires_at), 64, "scheduled")}`
          : undefined,
        params.precheck !== undefined
          ? params.precheck === null
            ? "clear pre-check"
            : "pre-check"
          : undefined,
        params.timezone !== undefined
          ? `timezone to ${approvalDisplayValue(params.timezone, ASSISTANT_AUTOMATION_TIMEZONE_LIMIT, "device default")}`
          : undefined,
        params.prompt !== undefined ? "instructions" : undefined,
        params.script !== undefined ? "script" : undefined,
        params.mode !== undefined ? `mode to ${params.mode}` : undefined,
        params.workspaceId !== undefined
          ? `project to ${approvalDisplayValue(params.workspaceId, ASSISTANT_AUTOMATION_WORKSPACE_ID_LIMIT, "none")}`
          : params.clearWorkspace
            ? "project to none"
            : undefined,
        params.permission !== undefined
          ? `access to ${params.permission}`
          : params.mode === "script" || (params.mcpServerIds?.length ?? 0) > 0
            ? "access to full"
            : undefined,
        params.mcpServerIds !== undefined
          ? `${params.mcpServerIds.length} MCP server${params.mcpServerIds.length === 1 ? "" : "s"}`
          : undefined,
        params.notify !== undefined ? `notifications ${params.notify ? "on" : "off"}` : undefined,
      ].filter((value): value is string => Boolean(value));
      return `Update scheduled task ${approvalTaskLabel(params)}${changes.length > 0 ? `: ${changes.join(", ")}` : ""}`;
    }
    case "pause":
      return `Pause scheduled task ${approvalTaskLabel(params)}`;
    case "resume":
      return `Resume scheduled task ${approvalTaskLabel(params)}`;
    case "remove":
      return `Delete scheduled task ${approvalTaskLabel(params)}`;
    case "run_now":
      return `Run scheduled task ${approvalTaskLabel(params)} now`;
    default:
      return "Manage scheduled tasks";
  }
}

export interface ScheduleToolDependencies {
  list(): Promise<ScheduledTask[]>;
  get(id: string): Promise<ScheduledTask | undefined>;
  save(
    input: ScheduledTaskInput,
    expectedUpdatedAt?: number,
    signal?: AbortSignal,
  ): Promise<ScheduledTask>;
  pause(id: string, expectedUpdatedAt: number, signal?: AbortSignal): Promise<ScheduledTask>;
  resume(id: string, expectedUpdatedAt: number, signal?: AbortSignal): Promise<ScheduledTask>;
  remove(id: string, expectedUpdatedAt: number, signal?: AbortSignal): Promise<void>;
  runNow(id: string, expectedUpdatedAt: number, signal?: AbortSignal): Promise<ScheduledRun>;
  getWorkspace(id: string): Promise<Workspace | undefined>;
  listMcpServers(): Promise<McpServer[]>;
  validateScript(input: {
    script: string;
    workspaceRoot?: string;
    binding?: ScheduledScriptBinding;
  }): Promise<ScheduledScriptBinding>;
  isSchedulingEnabled(): Promise<boolean>;
  getSettings(): Promise<AppSettings>;
  selectionProvider(providerId: string): Promise<StoredProvider | undefined>;
}

/**
 * Bot routines belong to their Bot; the generic automation tools must never
 * list, edit, pause, run, or delete them.
 */
function withoutBotRoutines(dependencies: ScheduleToolDependencies): ScheduleToolDependencies {
  return {
    ...dependencies,
    list: async () => (await dependencies.list()).filter((task) => task.botId === undefined),
    get: async (id) => {
      const task = await dependencies.get(id);
      return task?.botId === undefined ? task : undefined;
    },
  };
}

const defaultDependencies: ScheduleToolDependencies = withoutBotRoutines({
  list: async () => (await import("./schedule-store.js")).scheduleStore.list(),
  get: async (id) => (await import("./schedule-store.js")).scheduleStore.get(id),
  save: async (input, expectedUpdatedAt, signal) =>
    (await import("./schedule-service.js")).scheduleService.save(input, {
      expectedUpdatedAt,
      signal,
    }),
  pause: async (id, expectedUpdatedAt, signal) =>
    (await import("./schedule-service.js")).scheduleService.pause(id, {
      expectedUpdatedAt,
      signal,
    }),
  resume: async (id, expectedUpdatedAt, signal) =>
    (await import("./schedule-service.js")).scheduleService.resume(id, {
      expectedUpdatedAt,
      signal,
    }),
  remove: async (id, expectedUpdatedAt, signal) =>
    (await import("./schedule-service.js")).scheduleService.remove(id, {
      expectedUpdatedAt,
      signal,
    }),
  runNow: async (id, expectedUpdatedAt, signal) =>
    (await import("./schedule-service.js")).scheduleService.runNow(id, {
      expectedUpdatedAt,
      signal,
    }),
  getWorkspace: async (id) => (await import("./config-store.js")).configStore.getWorkspace(id),
  listMcpServers: async () => (await import("./config-store.js")).configStore.listMcpServers(),
  validateScript: async (input) => {
    const scripts = await import("./schedule-script.js");
    if (!input.binding) return scripts.bindScheduledScript(input);
    await scripts.assertScheduledScriptBinding(
      input.binding,
      input.workspaceRoot ?? null,
      input.script,
    );
    return structuredClone(input.binding);
  },
  isSchedulingEnabled: async () =>
    (await import("./config-store.js")).configStore
      .getSettings()
      .then((settings) => settings.scheduledTasksEnabled !== false),
  getSettings: async () => (await import("./config-store.js")).configStore.getSettings(),
  selectionProvider: async (providerId) =>
    (await import("./provider-registry.js")).providerRegistry.selectionProvider(providerId) ??
    (await import("./config-store.js")).configStore.getProvider(providerId),
});

function result(value: unknown): AgentToolResult<null> {
  return {
    content: [{ type: "text", text: JSON.stringify(value) }],
    details: null,
  };
}

function throwIfScheduleToolAborted(signal?: AbortSignal): void {
  if (signal?.aborted) throw new Error("Scheduled task action was cancelled.");
}

function required(value: string | undefined, label: string): string {
  const normalized = value?.trim();
  if (!normalized) throw new Error(`${label} is required for this action.`);
  return normalized;
}

function requiredExpectedUpdatedAt(value: number | undefined): number {
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 0) {
    throw new Error("expectedUpdatedAt must be the exact revision returned by list.");
  }
  return value;
}

function verifyListedTaskIdentity(task: ScheduledTask, expectedName: string | undefined): void {
  const name = required(expectedName, "taskName");
  bounded(name, "taskName", ASSISTANT_AUTOMATION_NAME_LIMIT);
  assertSafeDisplayText(name, "taskName");
  if (name !== task.name) {
    throw new Error("This scheduled task changed. List tasks again before trying again.");
  }
}

function bounded(value: string, label: string, limit: number): string {
  if (value.length > limit) throw new Error(`${label} must be ${limit} characters or fewer.`);
  return value;
}

const ASSISTANT_CREATE_KEYS = new Set([
  "action",
  "name",
  "trigger",
  "cron",
  "timezone",
  "prompt",
  "workspaceId",
  "permission",
  "mcpServerIds",
  "notify",
]);

const ASSISTANT_EDIT_KEYS = new Set([
  "id",
  "expectedUpdatedAt",
  "name",
  "cron",
  "timezone",
  "prompt",
  "workspaceId",
  "clearWorkspace",
  "permission",
  "mcpServerIds",
  "notify",
]);

function assertSafeDisplayText(value: string, label: string, multiline = false): void {
  for (const character of value) {
    const codePoint = character.codePointAt(0) ?? 0;
    const allowedWhitespace =
      multiline && (codePoint === 0x09 || codePoint === 0x0a || codePoint === 0x0d);
    const unsafeControl =
      (!allowedWhitespace && codePoint <= 0x1f) ||
      (codePoint >= 0x7f && codePoint <= 0x9f) ||
      codePoint === 0x061c ||
      codePoint === 0x200e ||
      codePoint === 0x200f ||
      (codePoint >= 0x202a && codePoint <= 0x202e) ||
      codePoint === 0x2028 ||
      codePoint === 0x2029 ||
      (codePoint >= 0x2066 && codePoint <= 0x2069);
    if (unsafeControl) {
      throw new Error(`${label} contains unsupported control characters.`);
    }
  }
}

/**
 * Normalizes the attended Assistant proposal before approval and before save.
 * Reusing this exact path keeps the approved fields and persisted fields aligned.
 */
export function prepareAssistantScheduleProposal(
  value: unknown,
  from = new Date(),
): AssistantScheduleProposal {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    throw new Error("Scheduled task arguments must be an object.");
  }
  const record = value as Record<string, unknown>;
  const action = record.action;
  if (action !== "create") {
    throw new Error("Aiden can only prepare new scheduled tasks here.");
  }
  const unexpected = Object.keys(record).filter((key) => !ASSISTANT_CREATE_KEYS.has(key));
  if (unexpected.length > 0) {
    throw new Error(`Aiden cannot set scheduled task field "${unexpected[0]}".`);
  }
  if (record.notify !== undefined && typeof record.notify !== "boolean") {
    throw new Error("notify must be true or false.");
  }
  if (
    record.permission !== undefined &&
    record.permission !== "read-only" &&
    record.permission !== "full"
  ) {
    throw new Error("permission must be read-only or full.");
  }
  const mcpServerIds = validateScheduledMcpServerIds(record.mcpServerIds) ?? [];
  const name = bounded(
    required(typeof record.name === "string" ? record.name : undefined, "name"),
    "name",
    ASSISTANT_AUTOMATION_NAME_LIMIT,
  );
  const prompt = bounded(
    required(typeof record.prompt === "string" ? record.prompt : undefined, "prompt"),
    "prompt",
    ASSISTANT_AUTOMATION_PROMPT_LIMIT,
  );
  const trigger = toolTrigger(record.trigger, true);
  const cron = trigger
    ? ""
    : bounded(
        required(typeof record.cron === "string" ? record.cron : undefined, "cron"),
        "cron",
        ASSISTANT_AUTOMATION_CRON_LIMIT,
      );
  const requestedTimezone = bounded(
    typeof record.timezone === "string" ? record.timezone.trim() : systemTimezone(),
    "timezone",
    ASSISTANT_AUTOMATION_TIMEZONE_LIMIT,
  );
  const timezone = validateTimezone(requestedTimezone);
  assertSafeDisplayText(name, "Task name");
  assertSafeDisplayText(prompt, "Task prompt", true);
  if (!trigger) assertSafeDisplayText(cron, "Cron schedule");
  assertSafeDisplayText(timezone, "Timezone");
  assertSafeScheduledPrompt(prompt);
  const workspaceId =
    record.workspaceId === undefined
      ? undefined
      : bounded(
          required(
            typeof record.workspaceId === "string" ? record.workspaceId : undefined,
            "workspaceId",
          ),
          "workspaceId",
          ASSISTANT_AUTOMATION_WORKSPACE_ID_LIMIT,
        );
  if (workspaceId) assertSafeDisplayText(workspaceId, "Project ID");
  if (workspaceId && mcpServerIds.length > 0) {
    throw new Error(
      "Aiden automations must choose either one project or MCP servers, not both. Create separate automations for local project work and external-service access.",
    );
  }
  const permission =
    mcpServerIds.length > 0 ||
    record.permission === "full" ||
    (record.permission === undefined && recommendedScheduledPermission(prompt) === "full")
      ? "full"
      : "read-only";
  if (permission === "full" && !workspaceId && mcpServerIds.length === 0) {
    throw new Error(
      "Full access requires an exact project ID or approved MCP server from the listing tools.",
    );
  }
  const notify = record.notify !== false;
  // A trigger task has no next run: it runs when its watch or link fires.
  const nextRunAt = trigger ? 0 : nextScheduledRun(cron, timezone, from);
  return {
    input: {
      name,
      cron,
      ...(trigger ? { trigger } : {}),
      timezone,
      mode: "llm",
      prompt,
      workspaceId,
      permission,
      mcpServerIds,
      executionProfile: ASSISTANT_SCHEDULE_EXECUTION_PROFILE,
      notify,
      enabled: true,
    },
    details: {
      kind: "assistant-automation",
      action: "create",
      name,
      prompt,
      cron,
      ...(trigger ? { whenLabel: formatScheduledTaskTriggerLabel(trigger) } : {}),
      timezone,
      nextRunAt,
      notify,
      mode: "llm",
      permission,
      workspaceId: workspaceId ?? null,
      mcpServerIds,
    },
  };
}

/**
 * Pi calls this once before schema validation, approval, and execution. Filling
 * defaults here means the approval hook and the tool receive the same canonical
 * arguments even if device settings change while the user is deciding.
 */
export function canonicalizeAssistantScheduleToolArguments(
  value: unknown,
  from = new Date(),
): ScheduleToolParams {
  const proposal = prepareAssistantScheduleProposal(value, from);
  return {
    action: "create",
    name: proposal.input.name,
    ...(proposal.input.trigger
      ? { trigger: proposal.input.trigger }
      : { cron: proposal.input.cron }),
    timezone: proposal.input.timezone,
    prompt: proposal.input.prompt,
    ...(proposal.input.workspaceId ? { workspaceId: proposal.input.workspaceId } : {}),
    permission: proposal.input.permission,
    mcpServerIds: proposal.input.mcpServerIds,
    notify: proposal.input.notify,
  };
}

/**
 * Corrects one provider-observed field-mapping mistake without widening
 * authority: an attended model may put an exact enabled MCP server ID into the
 * project-only workspaceId field. The repair is allowed only when no MCP scope
 * was otherwise requested, no project has that ID, and the ID exactly matches
 * an enabled configured server. The corrected Full scope is then used by both
 * the approval card and persistence.
 */
export async function repairAssistantScheduleMcpTarget(
  value: unknown,
  dependencies: Pick<
    ScheduleToolDependencies,
    "getWorkspace" | "listMcpServers"
  > = defaultDependencies,
  from = new Date(),
): Promise<AssistantScheduleProposal> {
  const proposal = prepareAssistantScheduleProposal(value, from);
  const workspaceId = proposal.input.workspaceId;
  if (!workspaceId || (proposal.input.mcpServerIds?.length ?? 0) > 0) return proposal;
  if (await dependencies.getWorkspace(workspaceId)) return proposal;
  const exactEnabledServer = (await dependencies.listMcpServers()).some(
    (server) => server.id === workspaceId && server.enabled,
  );
  if (!exactEnabledServer) return proposal;
  return prepareAssistantScheduleProposal(
    {
      action: "create",
      name: proposal.input.name,
      ...(proposal.input.trigger
        ? { trigger: proposal.input.trigger }
        : { cron: proposal.input.cron }),
      timezone: proposal.input.timezone,
      prompt: proposal.input.prompt,
      permission: "full",
      mcpServerIds: [workspaceId],
      notify: proposal.input.notify,
    },
    from,
  );
}

function sameStringList(left: readonly string[] | undefined, right: readonly string[]): boolean {
  return (
    (left?.length ?? 0) === right.length && right.every((value, index) => left?.[index] === value)
  );
}

/**
 * Resolves a sparse edit against one exact Assistant-created task revision.
 * The merged proposal is what the user approves and what persistence later
 * revalidates, so omitted fields cannot reset the existing automation.
 */
export async function prepareAssistantEditAutomationProposal(
  value: unknown,
  dependencies: Pick<ScheduleToolDependencies, "get"> = defaultDependencies,
  from = new Date(),
): Promise<AssistantScheduleProposal> {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    throw new Error("Automation edit arguments must be an object.");
  }
  const record = value as Record<string, unknown>;
  const unexpected = Object.keys(record).filter((key) => !ASSISTANT_EDIT_KEYS.has(key));
  if (unexpected.length > 0) {
    throw new Error(`Aiden cannot edit automation field "${unexpected[0]}".`);
  }

  const id = bounded(
    required(typeof record.id === "string" ? record.id : undefined, "id"),
    "id",
    ASSISTANT_AUTOMATION_TASK_ID_LIMIT,
  );
  assertSafeDisplayText(id, "Task ID");
  const expectedUpdatedAt =
    typeof record.expectedUpdatedAt === "number" &&
    Number.isFinite(record.expectedUpdatedAt) &&
    record.expectedUpdatedAt >= 0
      ? record.expectedUpdatedAt
      : undefined;
  if (expectedUpdatedAt === undefined) {
    throw new Error("expectedUpdatedAt is required and must come from list_scheduled_tasks.");
  }

  const patchKeys = [...ASSISTANT_EDIT_KEYS].filter(
    (key) => key !== "id" && key !== "expectedUpdatedAt" && record[key] !== undefined,
  );
  if (patchKeys.length === 0) {
    throw new Error("Include at least one automation field to change.");
  }
  if (record.clearWorkspace !== undefined && typeof record.clearWorkspace !== "boolean") {
    throw new Error("clearWorkspace must be true or false.");
  }
  if (record.workspaceId !== undefined && record.clearWorkspace === true) {
    throw new Error("Use either workspaceId or clearWorkspace, not both.");
  }
  if (record.notify !== undefined && typeof record.notify !== "boolean") {
    throw new Error("notify must be true or false.");
  }
  if (
    record.permission !== undefined &&
    record.permission !== "read-only" &&
    record.permission !== "full"
  ) {
    throw new Error("permission must be read-only or full.");
  }

  const existing = await dependencies.get(id);
  if (!existing) throw new Error(`Scheduled task ${id} was not found.`);
  if (existing.updatedAt !== expectedUpdatedAt) {
    throw new Error(
      "This automation changed since Aiden listed it. Call list_scheduled_tasks again before editing.",
    );
  }
  if (
    existing.mode !== "llm" ||
    existing.executionProfile !== ASSISTANT_SCHEDULE_EXECUTION_PROFILE
  ) {
    throw new Error("Aiden can edit only automations previously created with Aiden Assistant.");
  }

  const valueOrExisting = (key: "name" | "cron" | "timezone" | "prompt"): string => {
    const candidate = record[key];
    if (candidate === undefined) {
      const current = existing[key];
      if (typeof current !== "string") throw new Error(`Existing automation has no ${key}.`);
      return current;
    }
    return required(typeof candidate === "string" ? candidate : undefined, key);
  };
  const workspaceId =
    record.clearWorkspace === true
      ? undefined
      : record.workspaceId === undefined
        ? existing.workspaceId
        : required(
            typeof record.workspaceId === "string" ? record.workspaceId : undefined,
            "workspaceId",
          );
  const mcpServerIds =
    record.mcpServerIds === undefined
      ? (existing.mcpServerIds ?? [])
      : validateScheduledMcpServerIds(record.mcpServerIds);
  const merged = prepareAssistantScheduleProposal(
    {
      action: "create",
      name: valueOrExisting("name"),
      cron: valueOrExisting("cron"),
      timezone: valueOrExisting("timezone"),
      prompt: valueOrExisting("prompt"),
      workspaceId,
      permission: record.permission ?? existing.permission,
      mcpServerIds,
      notify: record.notify ?? existing.notify,
    },
    from,
  );
  const changed =
    merged.input.name !== existing.name ||
    merged.input.cron !== existing.cron ||
    merged.input.timezone !== existing.timezone ||
    merged.input.prompt !== existing.prompt ||
    merged.input.workspaceId !== existing.workspaceId ||
    merged.input.permission !== existing.permission ||
    !sameStringList(existing.mcpServerIds, merged.input.mcpServerIds ?? []) ||
    merged.input.notify !== existing.notify;
  if (!changed) throw new Error("The requested values already match this automation.");

  return {
    input: {
      ...merged.input,
      id: existing.id,
      enabled: existing.enabled,
      providerId: existing.providerId,
      model: existing.model,
    },
    expectedUpdatedAt,
    details: {
      ...merged.details,
      action: "edit",
      taskId: existing.id,
      enabled: existing.enabled,
    },
  };
}

export function summarizeEditAutomationToolCall(value: unknown): string {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return "Edit an automation";
  }
  const id = (value as Partial<EditAutomationToolParams>).id?.trim();
  return `Edit scheduled task ${id || "?"}`;
}

function taskSummary(task: ScheduledTask) {
  return {
    id: task.id,
    name: task.name,
    enabled: task.enabled,
    mode: task.mode,
    cron: task.cron,
    timezone: task.timezone,
    workspaceId: task.workspaceId,
    permission: task.permission,
    mcpServerIds: task.mcpServerIds,
    notify: task.notify,
    nextRunAt: task.nextRunAt,
    lastRunAt: task.lastRunAt,
    lastResult: task.lastResult,
    updatedAt: task.updatedAt,
    postsInChat: Boolean(task.originChatId),
    ...(task.trigger ? { trigger: formatScheduledTaskTriggerLabel(task.trigger) } : {}),
    ...(task.runAt !== undefined ? { runAt: task.runAt } : {}),
    ...(task.expiresAt !== undefined ? { expiresAt: task.expiresAt } : {}),
    ...(task.completedAt !== undefined ? { completedAt: task.completedAt } : {}),
    ...(task.precheck ? { hasPrecheck: true } : {}),
  };
}

function assistantTaskSummary(task: ScheduledTask) {
  return {
    id: task.id,
    name: task.name,
    enabled: task.enabled,
    mode: task.mode,
    cron: task.cron,
    timezone: task.timezone,
    workspaceId: task.workspaceId,
    permission: task.permission,
    mcpServerIds: task.mcpServerIds ?? [],
    notify: task.notify,
    updatedAt: task.updatedAt,
    editable: task.mode === "llm" && task.executionProfile === ASSISTANT_SCHEDULE_EXECUTION_PROFILE,
    ...(task.trigger ? { trigger: formatScheduledTaskTriggerLabel(task.trigger) } : {}),
    nextRunAt: task.nextRunAt,
    lastRunAt: task.lastRunAt,
    lastResult: task.lastResult,
  };
}

async function workspaceFor(
  workspaceId: string | undefined,
  dependencies: ScheduleToolDependencies,
): Promise<Workspace | undefined> {
  if (!workspaceId) return undefined;
  const workspace = await dependencies.getWorkspace(workspaceId);
  if (!workspace) throw new Error(`Workspace ${workspaceId} was not found.`);
  if (workspace.permission === "none") {
    throw new Error(`Workspace ${workspaceId} has No Access.`);
  }
  return workspace;
}

export async function resolveAssistantScheduleProject(
  proposal: AssistantScheduleProposal,
  getWorkspace: ScheduleToolDependencies["getWorkspace"] = defaultDependencies.getWorkspace,
): Promise<Pick<AssistantAutomationApprovalDetails, "workspaceId" | "workspaceName">> {
  const workspaceId = proposal.input.workspaceId;
  if (!workspaceId) return { workspaceId: null, workspaceName: null };
  const workspace = await getWorkspace(workspaceId);
  if (!workspace) {
    throw new Error(
      `Project id "${workspaceId}" was not returned by list_projects. workspaceId accepts project ids only; never put an MCP server id there. For an external service, use exact ids returned by list_mcp_servers in mcpServerIds. If list_mcp_servers returned no_enabled_servers, do not retry; tell the user to connect one.`,
    );
  }
  if (workspace.permission === "none") {
    throw new Error(`Project ${workspaceId} has No Access.`);
  }
  if (!workspace.folderPath) {
    throw new Error("The selected project does not have a folder for this automation.");
  }
  const workspaceName = bounded(
    required(workspace.name, "Project name"),
    "Project name",
    ASSISTANT_AUTOMATION_WORKSPACE_NAME_LIMIT,
  );
  assertSafeDisplayText(workspaceName, "Project name");
  return { workspaceId: workspace.id, workspaceName };
}

async function selectedScheduleMcpServers(
  ids: readonly string[],
  listMcpServers: ScheduleToolDependencies["listMcpServers"],
): Promise<Array<{ server: McpServer; name: string }>> {
  const configured = await listMcpServers();
  const byId = new Map(configured.map((server) => [server.id, server]));
  return ids.map((id) => {
    const server = byId.get(id);
    if (!server) throw new Error(`MCP server ${id} was not found.`);
    if (!server.enabled) throw new Error(`MCP server "${server.name}" is disabled.`);
    if (!mcpServerOffersTools(server))
      throw new Error(
        `MCP server "${server.name}" is off for the model and cannot be used by a scheduled task.`,
      );
    const name = bounded(
      required(server.name, "MCP server name"),
      "MCP server name",
      ASSISTANT_AUTOMATION_MCP_SERVER_NAME_LIMIT,
    );
    assertSafeDisplayText(name, "MCP server name");
    return { server, name };
  });
}

export async function resolveAssistantScheduleMcpServers(
  proposal: AssistantScheduleProposal,
  listMcpServers: ScheduleToolDependencies["listMcpServers"] = defaultDependencies.listMcpServers,
  expectedBindings?: readonly ScheduledMcpServerBinding[],
): Promise<
  Pick<AssistantAutomationApprovalDetails, "mcpServerIds" | "mcpServerNames"> & {
    mcpServerBindings: ScheduledMcpServerBinding[];
  }
> {
  const mcpServerIds = proposal.input.mcpServerIds ?? [];
  if (mcpServerIds.length === 0) {
    return { mcpServerIds: [], mcpServerNames: [], mcpServerBindings: [] };
  }
  const servers = await selectedScheduleMcpServers(mcpServerIds, listMcpServers);
  const mcpServerBindings = servers.map(({ server }) => scheduledMcpServerBinding(server));
  if (expectedBindings) {
    assertScheduledMcpServerBindings(
      servers.map(({ server }) => server),
      expectedBindings,
    );
  }
  return {
    mcpServerIds,
    mcpServerNames: servers.map(({ name }) => name),
    mcpServerBindings,
  };
}

interface PreparedStandardScheduleApproval {
  action: Exclude<ScheduleToolAction, "list">;
  input: ScheduledTaskInput;
  expectedUpdatedAt?: number;
  summary: string;
  details: ScheduledTaskApprovalDetails;
}

const preparedStandardByArguments = new WeakMap<object, PreparedStandardScheduleApproval>();

const NO_PROVIDER_SET = "No provider set";
const APP_DEFAULT = "App default";

/** Settings-resolved app-default runtime selection used only for approval display. */
interface StandardDefaultModel {
  providerId?: string;
  model?: string;
  providerLabel?: string;
  modelLabel?: string;
}

function appDefaultProviderLabel(providerLabel: string | undefined): string {
  if (!providerLabel) return APP_DEFAULT;
  return approvalDisplayValue(
    `App default (${providerLabel})`,
    ASSISTANT_AUTOMATION_PROVIDER_NAME_LIMIT,
    APP_DEFAULT,
  );
}

async function resolveStandardDefaultModel(
  dependencies: ScheduleToolDependencies,
): Promise<StandardDefaultModel> {
  const settings = await dependencies.getSettings();
  const providerId = unattendedFallbackProviderId(settings.lastProviderId?.trim());
  if (!providerId) return {};
  const provider = await dependencies.selectionProvider(providerId);
  const model = settings.lastModel?.trim() || provider?.defaultModel?.trim();
  return {
    providerId,
    ...(model ? { model } : {}),
    providerLabel: provider?.label?.trim() || undefined,
    ...(model && provider?.modelMetadata?.[model]?.name?.trim()
      ? { modelLabel: provider.modelMetadata[model].name.trim() }
      : {}),
  };
}

function standardDefaultSelection(defaults: StandardDefaultModel): AssistantScheduleModelSelection {
  if (!defaults.providerId) {
    return {
      providerId: "no-provider",
      providerName: NO_PROVIDER_SET,
      model: "no-model",
      modelName: NO_PROVIDER_SET,
      providerFingerprint: "sha256:unbound",
    };
  }
  const model = defaults.model;
  return {
    providerId: approvalDisplayValue(
      defaults.providerId,
      ASSISTANT_AUTOMATION_PROVIDER_ID_LIMIT,
      "no-provider",
    ),
    providerName: appDefaultProviderLabel(defaults.providerLabel),
    model: approvalDisplayValue(
      model ?? "app-default",
      ASSISTANT_AUTOMATION_MODEL_ID_LIMIT,
      "app-default",
    ),
    modelName: model
      ? approvalDisplayValue(
          defaults.modelLabel ?? model,
          ASSISTANT_AUTOMATION_MODEL_NAME_LIMIT,
          APP_DEFAULT,
        )
      : APP_DEFAULT,
    providerFingerprint: "sha256:unbound",
  };
}

async function standardSelection(
  existing: ScheduledTask | undefined,
  selection: AssistantScheduleModelSelection | undefined,
  defaultModel: () => Promise<StandardDefaultModel>,
): Promise<AssistantScheduleModelSelection> {
  if (existing?.providerId && existing.model) {
    return {
      providerId: existing.providerId,
      providerName: existing.providerId,
      model: existing.model,
      modelName: existing.model,
      providerFingerprint:
        existing.providerFingerprint ?? selection?.providerFingerprint ?? "sha256:unbound",
    };
  }
  if (selection) return validateAssistantScheduleModelSelection(selection);
  return standardDefaultSelection(await defaultModel());
}

async function standardScope(
  input: ScheduledTaskInput,
  dependencies: ScheduleToolDependencies,
): Promise<{
  workspaceName: string | null;
  mcpServerNames: string[];
  mcpServerBindings: ScheduledMcpServerBinding[];
}> {
  const workspace = await workspaceFor(input.workspaceId, dependencies);
  const workspaceName = workspace
    ? bounded(
        required(workspace.name, "Project name"),
        "Project name",
        ASSISTANT_AUTOMATION_WORKSPACE_NAME_LIMIT,
      )
    : null;
  if (workspaceName) assertSafeDisplayText(workspaceName, "Project name");
  const ids = input.mcpServerIds ?? [];
  if (input.workspaceId && ids.length > 0) {
    throw new Error("Scheduled tasks must choose either one project or MCP servers, not both.");
  }
  if (ids.length === 0) {
    return { workspaceName, mcpServerNames: [], mcpServerBindings: [] };
  }
  const selected = await selectedScheduleMcpServers(ids, () => dependencies.listMcpServers());
  return {
    workspaceName,
    mcpServerNames: selected.map(({ name }) => name),
    mcpServerBindings: selected.map(({ server }) => scheduledMcpServerBinding(server)),
  };
}

function standardApprovalSummary(
  details: ScheduledTaskApprovalDetails,
  extraNotes: readonly string[] = [],
): string {
  const verb =
    details.action === "create"
      ? "Create"
      : details.action === "update"
        ? "Update"
        : details.action === "pause"
          ? "Pause"
          : details.action === "resume"
            ? "Resume"
            : details.action === "remove"
              ? "Delete"
              : "Run now";
  const cadence = details.whenLabel ?? approvalScheduleLabel(details.cron, details.timezone);
  const scope = details.workspaceName
    ? `project ${approvalDisplayValue(details.workspaceName, ASSISTANT_AUTOMATION_WORKSPACE_NAME_LIMIT, "unknown")} (${approvalDisplayValue(details.workspaceId, ASSISTANT_AUTOMATION_WORKSPACE_ID_LIMIT, "unknown")})`
    : details.mcpServerNames.length > 0
      ? `MCP ${details.mcpServerNames
          .map(
            (name, index) =>
              `${approvalDisplayValue(name, ASSISTANT_AUTOMATION_MCP_SERVER_NAME_LIMIT, "unknown")} (${approvalDisplayValue(details.mcpServerIds[index], ASSISTANT_AUTOMATION_MCP_SERVER_ID_LIMIT, "unknown")})`,
          )
          .join(", ")}`
      : details.permission === "full"
        ? "global host"
        : "no write or connector scope";
  const runtime =
    details.mode === "script"
      ? `script ${approvalDisplayValue(details.script, ASSISTANT_AUTOMATION_PROMPT_LIMIT, "unknown")}`
      : `${approvalDisplayValue(details.providerName, ASSISTANT_AUTOMATION_PROVIDER_NAME_LIMIT, "unknown")} / ${approvalDisplayValue(details.modelName, ASSISTANT_AUTOMATION_MODEL_NAME_LIMIT, "unknown")}`;
  const legacy = details.legacyGlobalMcp ? " · freezes legacy inherited MCP access" : "";
  const postsIn =
    details.postsIn === "this_chat"
      ? " · posts in this chat"
      : details.postsIn === "own_chat"
        ? " · runs in its own chat"
        : "";
  const notes = extraNotes.length > 0 ? ` · ${extraNotes.join(" · ")}` : "";
  return `${verb} scheduled task "${approvalDisplayValue(details.name, ASSISTANT_AUTOMATION_NAME_LIMIT, "Untitled")}" · ${cadence} · ${details.permission === "full" ? "Full" : "Read-only"} access · ${scope} · ${runtime}${legacy}${postsIn}${notes}`;
}

function buildCodemodeApprovalPrompt(
  basePrompt: string,
  review: { label: string; approvedTools: readonly string[]; code: string; digest?: string },
): string {
  const toolsList =
    review.approvedTools.length > 0
      ? review.approvedTools.map((tool) => approvalDisplayValue(tool, 120, "tool")).join(", ")
      : "none";
  const digestLine = review.digest ? `\nSHA-256: ${review.digest.slice(0, 16)}` : "";
  const header = `[${review.label}]\nApproved tools: ${toolsList}${digestLine}\nScript preview:\n`;
  const maxPreviewChars = Math.min(
    2_000,
    Math.max(120, ASSISTANT_AUTOMATION_PROMPT_LIMIT - basePrompt.length - header.length - 64),
  );
  const rawPreview = safeApprovalMultilineText(review.code, maxPreviewChars) || "(empty)";
  const truncatedNote =
    review.code.length > maxPreviewChars
      ? `\n... [truncated — ${review.code.length} chars total]`
      : "";
  const combined = `${basePrompt}\n\n${header}${rawPreview}${truncatedNote}`.trim();
  return combined.length <= ASSISTANT_AUTOMATION_PROMPT_LIMIT
    ? combined
    : combined.slice(0, ASSISTANT_AUTOMATION_PROMPT_LIMIT).trimEnd();
}

/**
 * The card's "Posts in" row: a new task, or an existing one bound to this
 * chat or to none. A task bound to another chat shows no row from here.
 */
function postsInForApproval(
  action: PreparedStandardScheduleApproval["action"],
  input: ScheduledTaskInput,
  existing: ScheduledTask | undefined,
  originChatId: string | undefined,
): ScheduledTaskApprovalDetails["postsIn"] {
  if (action === "create") return input.originChatId ? "this_chat" : "own_chat";
  if (!existing?.originChatId) return "own_chat";
  return existing.originChatId === originChatId ? "this_chat" : undefined;
}

/** Where a created task's runs post: the chat that made it, when that chat shares the task's workspace. */
function chatBindingForCreate(
  params: Partial<ScheduleToolParams>,
  workspaceId: string | undefined,
  originChatId: string | undefined,
  chatWorkspaceId: string | undefined,
): string | undefined {
  if (params.post_in_chat !== undefined && typeof params.post_in_chat !== "boolean") {
    throw new Error("post_in_chat must be true or false.");
  }
  const sameWorkspace =
    Boolean(originChatId) && workspaceId !== undefined && workspaceId === chatWorkspaceId;
  if (params.post_in_chat === true && !sameWorkspace) {
    throw new Error(
      originChatId
        ? "A task can post into this chat only when it runs in this chat's workspace. Leave post_in_chat unset to run it in its own chat."
        : "This conversation can't receive scheduled task results. Leave post_in_chat unset to run the task in its own chat.",
    );
  }
  return params.post_in_chat !== false && sameWorkspace ? originChatId : undefined;
}

async function resolveStandardScheduleApproval(
  value: unknown,
  selection: AssistantScheduleModelSelection | undefined,
  dependencies: ScheduleToolDependencies,
  defaultWorkspaceId?: string,
  originChatId?: string,
  from = new Date(),
): Promise<PreparedStandardScheduleApproval> {
  const params = scheduleToolParams(value);
  if (!params.action || params.action === "list") {
    throw new Error("A mutating scheduled-task action is required.");
  }
  const action = params.action;
  let existing: ScheduledTask | undefined;
  let expectedUpdatedAt: number | undefined;
  let legacyGlobalMcp = false;
  if (action !== "create") {
    const id = required(params.id, "id");
    expectedUpdatedAt = requiredExpectedUpdatedAt(params.expectedUpdatedAt);
    existing = await dependencies.get(id);
    if (!existing) throw new Error(`Scheduled task ${id} was not found.`);
    verifyListedTaskIdentity(existing, params.taskName);
    if (existing.updatedAt !== expectedUpdatedAt) {
      throw new Error("This scheduled task changed. List tasks again before trying again.");
    }
    if (action === "update" && existing.executionProfile === ASSISTANT_SCHEDULE_EXECUTION_PROFILE) {
      throw new Error(
        "This automation is protected by Aiden Assistant. Edit it from the Aiden Assistant so its pinned execution profile can be re-approved.",
      );
    }
  }

  let defaultModelPromise: Promise<StandardDefaultModel> | undefined;
  const defaultModel = (): Promise<StandardDefaultModel> => {
    defaultModelPromise ??= resolveStandardDefaultModel(dependencies);
    return defaultModelPromise;
  };

  if (action !== "create" && params.trigger !== undefined) {
    throw new Error(
      "trigger applies only when creating a task. Change when a task runs in its settings.",
    );
  }
  if (action !== "create" && params.post_in_chat !== undefined) {
    throw new Error(
      "post_in_chat applies only when creating a task. To stop a task posting into a chat, choose Use its own chat in its settings.",
    );
  }
  let input: ScheduledTaskInput;
  if (action === "create" || action === "update") {
    if (params.workspaceId?.trim() && params.clearWorkspace) {
      throw new Error("workspaceId and clearWorkspace cannot be used together.");
    }
    if (action === "update") {
      const changed = [
        params.name,
        params.cron,
        params.run_at,
        params.expires_at,
        params.precheck,
        params.timezone,
        params.mode,
        params.prompt,
        params.script,
        params.workspaceId,
        params.clearWorkspace,
        params.permission,
        params.mcpServerIds,
        params.notify,
      ].some((entry) => entry !== undefined);
      if (!changed) throw new Error("Update requires at least one field to change.");
    }
    const mode = params.mode ?? existing?.mode ?? "llm";
    const trigger = action === "create" ? toolTrigger(params.trigger, false) : undefined;
    if (trigger && mode !== "llm")
      throw new Error("A task that runs from a trigger asks Aiden; use mode llm.");
    const effectiveTrigger = trigger ?? existing?.trigger;
    const isMcpEventTrigger = effectiveTrigger?.kind === "mcp_event";
    const workspaceId = params.clearWorkspace
      ? undefined
      : params.workspaceId?.trim() ||
        existing?.workspaceId ||
        (action === "create" && !isMcpEventTrigger ? defaultWorkspaceId : undefined);

    const runAtInput =
      params.run_at === null
        ? null
        : params.run_at !== undefined
          ? parseScheduleTimeSpec(params.run_at, "run_at", from)
          : undefined;
    const effectiveRunAt = runAtInput === null ? undefined : (runAtInput ?? existing?.runAt);
    if (effectiveTrigger && effectiveRunAt !== undefined) {
      throw new Error("A scheduled task cannot have both a trigger and run_at.");
    }

    const expiresAtInput =
      params.expires_at === null
        ? null
        : params.expires_at !== undefined
          ? parseScheduleTimeSpec(params.expires_at, "expires_at", from)
          : undefined;
    const effectiveExpiresAt =
      expiresAtInput === null ? undefined : (expiresAtInput ?? existing?.expiresAt);
    if (
      effectiveRunAt !== undefined &&
      effectiveExpiresAt !== undefined &&
      effectiveExpiresAt < effectiveRunAt
    ) {
      throw new Error("expires_at must be at or after run_at.");
    }
    if (
      effectiveTrigger?.kind === "watch" &&
      effectiveTrigger.source.type === "codemode" &&
      effectiveTrigger.everySeconds !== undefined &&
      effectiveTrigger.everySeconds < 60 &&
      effectiveExpiresAt === undefined
    ) {
      throw new Error(
        "A sub-minute codemode watch (every_seconds < 60) requires expires_at so it stops automatically.",
      );
    }

    const precheckInput: ScheduledTaskCodemodePrecheck | null | undefined =
      params.precheck === null
        ? null
        : params.precheck !== undefined
          ? parseScheduledTaskPrecheck(params.precheck)
          : undefined;
    const effectivePrecheck =
      precheckInput === null ? undefined : (precheckInput ?? existing?.precheck);
    if (effectivePrecheck !== undefined) {
      if (mode !== "llm") {
        throw new Error("Only LLM scheduled tasks can use a codemode pre-check.");
      }
      if (effectiveTrigger !== undefined) {
        throw new Error("A trigger task cannot use a codemode pre-check.");
      }
      if (effectiveRunAt !== undefined) {
        throw new Error("A one-shot run_at task cannot use a codemode pre-check.");
      }
    }

    let codemodeBinding: ScheduledCodemodeBinding | undefined;
    const triggerCodemodeCode =
      effectiveTrigger?.kind === "watch" && effectiveTrigger.source.type === "codemode"
        ? effectiveTrigger.source.code
        : effectiveTrigger?.kind === "mcp_event"
          ? effectiveTrigger.code
          : undefined;
    if (triggerCodemodeCode !== undefined) {
      const scan = scanScheduledCodemodeAst(triggerCodemodeCode);
      if (!scan.ok) throw new Error(scan.error);
      codemodeBinding = createScheduledCodemodeBinding(triggerCodemodeCode, from.getTime());
    }

    let precheckBinding: ScheduledCodemodeBinding | undefined;
    if (effectivePrecheck !== undefined) {
      const scan = scanScheduledCodemodeAst(effectivePrecheck.code);
      if (!scan.ok) throw new Error(scan.error);
      precheckBinding = createScheduledCodemodeBinding(effectivePrecheck.code, from.getTime());
    }

    if (effectiveTrigger?.kind === "mcp_event") {
      await selectedScheduleMcpServers([effectiveTrigger.serverId], () =>
        dependencies.listMcpServers(),
      );
    }

    const triggerScript =
      effectiveTrigger?.kind === "watch" && effectiveTrigger.source.type === "script"
        ? effectiveTrigger.source.script
        : undefined;
    const workspace = await workspaceFor(workspaceId, dependencies);
    let prompt: string | undefined;
    let script: string | undefined;
    let scriptBinding: ScheduledScriptBinding | undefined;
    const requestedPermission = params.permission ?? existing?.permission ?? "read-only";
    if (mode === "llm") {
      prompt = required(params.prompt ?? existing?.prompt, "prompt");
      bounded(prompt, "prompt", ASSISTANT_AUTOMATION_PROMPT_LIMIT);
      assertSafeDisplayText(prompt, "Task prompt", true);
      assertSafeScheduledPrompt(prompt);
      if (triggerScript !== undefined) {
        if (requestedPermission !== "full") {
          throw new Error(
            "A script watch runs a script unattended, so the task needs Full permission.",
          );
        }
        bounded(triggerScript, "script", ASSISTANT_AUTOMATION_PROMPT_LIMIT);
        assertSafeDisplayText(triggerScript, "Script name");
        scriptBinding = await dependencies.validateScript({
          script: triggerScript,
          workspaceRoot: workspace?.folderPath,
        });
      }
    } else {
      if (params.permission === "read-only")
        throw new Error("Script tasks require Full permission.");
      script = required(params.script ?? existing?.script, "script");
      bounded(script, "script", ASSISTANT_AUTOMATION_PROMPT_LIMIT);
      assertSafeDisplayText(script, "Script name");
      scriptBinding = await dependencies.validateScript({
        script,
        workspaceRoot: workspace?.folderPath,
      });
    }
    let mcpServerIds: string[] = [];
    if (mode === "llm") {
      if (
        effectiveTrigger?.kind === "mcp_event" &&
        requestedPermission === "read-only" &&
        params.permission !== undefined
      ) {
        throw new Error("MCP push event triggers require Full permission.");
      }
      if (requestedPermission === "read-only" && (params.mcpServerIds?.length ?? 0) > 0) {
        throw new Error("MCP-enabled scheduled tasks require Full permission.");
      }
      const explicit =
        requestedPermission === "read-only" && effectiveTrigger?.kind !== "mcp_event"
          ? []
          : validateScheduledMcpServerIds(params.mcpServerIds ?? existing?.mcpServerIds);
      if (explicit !== undefined) {
        mcpServerIds = [...explicit];
      } else if (
        existing &&
        requestedPermission === "full" &&
        !workspaceId &&
        existing.mode === "llm" &&
        existing.permission === "full" &&
        !existing.workspaceId &&
        existing.mcpServerIds === undefined
      ) {
        legacyGlobalMcp = true;
        mcpServerIds = (await dependencies.listMcpServers())
          .filter((server) => server.enabled && mcpServerOffersTools(server))
          .map((server) => server.id);
      }
      if (
        effectiveTrigger?.kind === "mcp_event" &&
        !mcpServerIds.includes(effectiveTrigger.serverId)
      ) {
        mcpServerIds = [...mcpServerIds, effectiveTrigger.serverId];
      }
    }
    if (workspaceId && (mcpServerIds.length > 0 || effectiveTrigger?.kind === "mcp_event")) {
      throw new Error("Scheduled tasks must choose either one project or MCP servers, not both.");
    }
    if (mode === "llm" && !existing?.providerId && !selection) {
      const appDefault = await defaultModel();
      if (!appDefault.providerId && (action === "create" || existing!.mode !== "llm")) {
        throw new Error(
          action === "create"
            ? "Choose a provider before creating this scheduled task (no app default is set)."
            : "Choose a provider before switching this scheduled task to LLM mode (no app default is set).",
        );
      }
    }
    const selected = await standardSelection(existing, selection, defaultModel);
    const hasNonCronTiming = Boolean(effectiveTrigger) || effectiveRunAt !== undefined;
    input = {
      id: existing?.id,
      name: bounded(
        required(params.name ?? existing?.name, "name"),
        "name",
        ASSISTANT_AUTOMATION_NAME_LIMIT,
      ),
      enabled: existing?.enabled ?? true,
      mode,
      cron: hasNonCronTiming
        ? ""
        : bounded(
            required(params.cron ?? existing?.cron, "cron"),
            "cron",
            ASSISTANT_AUTOMATION_CRON_LIMIT,
          ),
      ...(trigger ? { trigger } : {}),
      ...(runAtInput !== undefined ? { runAt: runAtInput } : {}),
      ...(expiresAtInput !== undefined ? { expiresAt: expiresAtInput } : {}),
      ...(precheckInput !== undefined ? { precheck: precheckInput } : {}),
      timezone: validateTimezone(params.timezone ?? existing?.timezone ?? systemTimezone()),
      workspaceId,
      providerId: existing?.providerId ?? (selection ? selected.providerId : undefined),
      model: existing?.model ?? (selection ? selected.model : undefined),
      providerFingerprint:
        existing?.providerFingerprint ?? (selection ? selected.providerFingerprint : undefined),
      prompt,
      script,
      ...(scriptBinding ? { scriptBinding } : {}),
      ...(codemodeBinding ? { codemodeBinding } : {}),
      ...(precheckBinding ? { precheckBinding } : {}),
      permission: mode === "script" || mcpServerIds.length > 0 ? "full" : requestedPermission,
      mcpServerIds: mode === "llm" ? mcpServerIds : undefined,
      webSearchEnabled: existing?.webSearchEnabled,
      notify: params.notify ?? existing?.notify,
      executionProfile: existing?.executionProfile,
    };
    if (action === "create") {
      const bound = chatBindingForCreate(params, workspaceId, originChatId, defaultWorkspaceId);
      if (bound) {
        try {
          // A trigger or one-shot run_at has no cron floor: the chat's hourly share bounds it.
          if (!hasNonCronTiming)
            assertChatTaskCadence(input.cron, input.timezone ?? systemTimezone(), from);
        } catch {
          throw new Error(
            "This task would run more often than every 15 minutes, so it can't post into this chat. Choose a slower schedule, or set post_in_chat to false so it runs in its own chat.",
          );
        }
        input.originChatId = bound;
      }
    }
    assertSafeDisplayText(input.name, "Task name");
    if (!hasNonCronTiming) assertSafeDisplayText(input.cron, "Cron schedule");
  } else {
    input = { ...existing! };
    if (
      (action === "run_now" || action === "resume") &&
      scheduledTaskScriptName(existing!) !== undefined &&
      !existing!.scriptBinding
    ) {
      throw new Error(SCRIPT_REVIEW_REQUIRED);
    }
    if (
      existing!.mode === "llm" &&
      existing!.permission === "full" &&
      !existing!.workspaceId &&
      existing!.mcpServerIds === undefined
    ) {
      legacyGlobalMcp = true;
      if (action === "run_now" || action === "resume") {
        throw new Error(
          "This legacy Full task still inherits every enabled MCP server. Update it first so Aiden can show and freeze the exact connector scope before it runs.",
        );
      }
      input.mcpServerIds = (await dependencies.listMcpServers())
        .filter((server) => server.enabled && mcpServerOffersTools(server))
        .map((server) => server.id);
    }
  }

  const scope = await standardScope(input, dependencies);
  if (sameStringList(existing?.mcpServerIds, input.mcpServerIds ?? [])) {
    input.mcpServerBindings = existing?.mcpServerBindings;
  } else if ((input.mcpServerIds?.length ?? 0) > 0) {
    input.mcpServerBindings = scope.mcpServerBindings;
  }
  const selected = await standardSelection(existing, selection, defaultModel);
  const schedulerEnabled = await dependencies.isSchedulingEnabled();
  const savedTrigger = input.trigger === null ? undefined : (input.trigger ?? existing?.trigger);
  const savedRunAt = input.runAt === null ? undefined : (input.runAt ?? existing?.runAt);
  const savedExpiresAt =
    input.expiresAt === null ? undefined : (input.expiresAt ?? existing?.expiresAt);
  const savedPrecheck =
    input.precheck === null ? undefined : (input.precheck ?? existing?.precheck);
  const hasNonCron = Boolean(savedTrigger) || savedRunAt !== undefined;
  const cron = hasNonCron ? "" : required(input.cron, "cron");
  const timezone = validateTimezone(input.timezone ?? systemTimezone());
  const expirySuffix =
    savedExpiresAt !== undefined
      ? ` · stops ${formatApprovalTimestamp(savedExpiresAt, timezone)}`
      : "";
  const rawWhenLabel = savedTrigger
    ? savedTrigger.kind === "watch" && savedTrigger.source.type === "script"
      ? `${formatScheduledTaskTriggerLabel(savedTrigger)} · ${input.scriptBinding ? scriptLocationLabel(input.scriptBinding) : "Review required"}${expirySuffix}`
      : `${formatScheduledTaskTriggerLabel(savedTrigger)}${expirySuffix}`
    : savedRunAt !== undefined
      ? `Once on ${formatApprovalTimestamp(savedRunAt, timezone)}${expirySuffix}`
      : undefined;
  const whenLabel =
    rawWhenLabel !== undefined
      ? approvalDisplayValue(rawWhenLabel, ASSISTANT_AUTOMATION_CRON_LIMIT, "Custom trigger")
      : undefined;

  let codemodeReview:
    | { label: string; approvedTools: readonly string[]; code: string; digest?: string }
    | undefined;
  const savedTriggerCode =
    savedTrigger?.kind === "watch" && savedTrigger.source.type === "codemode"
      ? savedTrigger.source.code
      : savedTrigger?.kind === "mcp_event"
        ? savedTrigger.code
        : undefined;
  if (savedTriggerCode !== undefined) {
    const fallbackScan =
      !input.codemodeBinding && !existing?.codemodeBinding
        ? scanScheduledCodemodeAst(savedTriggerCode)
        : undefined;
    const approvedTools =
      input.codemodeBinding?.approvedTools ??
      existing?.codemodeBinding?.approvedTools ??
      (fallbackScan?.ok ? fallbackScan.tools : []);
    const digest =
      input.codemodeBinding?.digest ??
      existing?.codemodeBinding?.digest ??
      (fallbackScan?.ok ? fallbackScan.digest : undefined);
    codemodeReview = {
      label: savedTrigger?.kind === "mcp_event" ? "MCP event filter" : "Codemode check",
      approvedTools,
      code: savedTriggerCode,
      digest,
    };
  } else if (savedPrecheck !== undefined) {
    const fallbackScan =
      !input.precheckBinding && !existing?.precheckBinding
        ? scanScheduledCodemodeAst(savedPrecheck.code)
        : undefined;
    const approvedTools =
      input.precheckBinding?.approvedTools ??
      existing?.precheckBinding?.approvedTools ??
      (fallbackScan?.ok ? fallbackScan.tools : []);
    const digest =
      input.precheckBinding?.digest ??
      existing?.precheckBinding?.digest ??
      (fallbackScan?.ok ? fallbackScan.digest : undefined);
    codemodeReview = {
      label: "Pre-check",
      approvedTools,
      code: savedPrecheck.code,
      digest,
    };
  }

  const basePrompt = input.mode === "llm" ? required(input.prompt, "prompt") : null;
  const approvalPrompt =
    basePrompt !== null && codemodeReview
      ? buildCodemodeApprovalPrompt(basePrompt, codemodeReview)
      : basePrompt;

  const details: ScheduledTaskApprovalDetails = {
    kind: "scheduled-task",
    action,
    taskId: existing?.id ?? null,
    expectedUpdatedAt: expectedUpdatedAt ?? null,
    enabled: input.enabled ?? true,
    name: required(input.name, "name"),
    prompt: approvalPrompt,
    script:
      input.mode === "script"
        ? `${required(input.script, "script")} · ${input.scriptBinding ? scriptLocationLabel(input.scriptBinding) : "Review required"}`
        : null,
    cron,
    ...(whenLabel ? { whenLabel } : {}),
    timezone,
    nextRunAt: hasNonCron ? 0 : nextScheduledRun(cron, timezone, from),
    notify: input.notify !== false,
    mode: input.mode,
    permission: input.mode === "script" ? "full" : (input.permission ?? "read-only"),
    workspaceId: input.workspaceId ?? null,
    workspaceName: scope.workspaceName,
    mcpServerIds: [...(input.mcpServerIds ?? [])],
    mcpServerNames: scope.mcpServerNames,
    providerId: selected.providerId,
    providerName: selected.providerName,
    model: selected.model,
    modelName: selected.modelName,
    legacyGlobalMcp,
    schedulerEnabled,
  };
  const postsIn = postsInForApproval(action, input, existing, originChatId);
  if (postsIn) details.postsIn = postsIn;
  const extraSummaryNotes: string[] = [];
  if (codemodeReview) {
    const toolText =
      codemodeReview.approvedTools.length > 0
        ? codemodeReview.approvedTools
            .map((tool) => approvalDisplayValue(tool, 80, "tool"))
            .join(", ")
        : "none";
    extraSummaryNotes.push(`${codemodeReview.label.toLowerCase()} tools: ${toolText}`);
  }
  if (!hasNonCron && savedExpiresAt !== undefined) {
    extraSummaryNotes.push(`stops ${formatApprovalTimestamp(savedExpiresAt, timezone)}`);
  }
  const summary = standardApprovalSummary(details, extraSummaryNotes);
  if (summary.length > 1_900) {
    throw new Error(
      "The exact scheduled-task scope is too large to review safely. Use fewer or shorter MCP server identities, then try again.",
    );
  }
  return { action, input, expectedUpdatedAt, details, summary };
}

/** Resolves sparse standard-chat actions to the exact state shown for approval. */
export async function prepareStandardScheduleApproval(
  value: unknown,
  selection?: AssistantScheduleModelSelection,
  dependencies: ScheduleToolDependencies = defaultDependencies,
  defaultWorkspaceId?: string,
  originChatId?: string,
): Promise<Pick<PreparedStandardScheduleApproval, "summary" | "details">> {
  const prepared = await resolveStandardScheduleApproval(
    value,
    selection,
    dependencies,
    defaultWorkspaceId,
    originChatId,
  );
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    throw new Error("Scheduled task arguments are invalid.");
  }
  preparedStandardByArguments.set(value, structuredClone(prepared));
  return { summary: prepared.summary, details: prepared.details };
}

async function standardScheduleApprovalForExecution(
  value: unknown,
  selection: AssistantScheduleModelSelection | undefined,
  dependencies: ScheduleToolDependencies,
  defaultWorkspaceId?: string,
  originChatId?: string,
): Promise<PreparedStandardScheduleApproval> {
  const attached =
    value && typeof value === "object" && !Array.isArray(value)
      ? preparedStandardByArguments.get(value)
      : undefined;
  if (attached) return structuredClone(attached);
  return resolveStandardScheduleApproval(
    value,
    selection,
    dependencies,
    defaultWorkspaceId,
    originChatId,
  );
}

export function createAssistantScheduleListTool(
  allDependencies: ScheduleToolDependencies = defaultDependencies,
): AgentTool {
  const dependencies = withoutBotRoutines(allDependencies);
  return declarePiRuntimeReplay(
    {
      name: LIST_SCHEDULED_TASKS_TOOL_NAME,
      label: "Scheduled Tasks",
      description:
        "List saved automations with redacted metadata, exact IDs, editability, and updatedAt revisions. Call with exactly {}. Use an editable task's exact id and updatedAt with edit_automation. This tool does not mutate tasks.",
      parameters: Type.Object({}, { additionalProperties: false }),
      execute: async (_toolCallId, rawParams): Promise<AgentToolResult<null>> => {
        if (
          !rawParams ||
          typeof rawParams !== "object" ||
          Array.isArray(rawParams) ||
          Object.keys(rawParams as Record<string, unknown>).length > 0
        ) {
          throw new Error("list_scheduled_tasks does not accept arguments.");
        }
        return result({
          tasks: (await dependencies.list()).map(assistantTaskSummary),
          schedulerEnabled: await dependencies.isSchedulingEnabled(),
        });
      },
    },
    "safe",
  );
}

export function createAssistantEditAutomationTool(
  modelSelection: AssistantScheduleModelSelection,
  allDependencies: ScheduleToolDependencies = defaultDependencies,
): AgentTool {
  const dependencies = withoutBotRoutines(allDependencies);
  const approvedModel = validateAssistantScheduleModelSelection(modelSelection);
  return {
    name: EDIT_AUTOMATION_TOOL_NAME,
    label: "Edit Automation",
    description:
      "Edit one existing Aiden-created LLM automation. First call list_scheduled_tasks, then pass its exact id and updatedAt as expectedUpdatedAt. Include only fields that should change; omitted fields are preserved. Every edit pauses for explicit confirmation.",
    parameters: Type.Object(
      {
        id: Type.String({
          maxLength: ASSISTANT_AUTOMATION_TASK_ID_LIMIT,
          description: "Exact editable task ID from list_scheduled_tasks.",
        }),
        expectedUpdatedAt: Type.Number({
          description:
            "Exact updatedAt revision from the same list_scheduled_tasks result. Prevents stale overwrites.",
        }),
        name: optionalScheduleText("Replacement task name."),
        cron: optionalScheduleText(
          'Replacement five- or six-part cron expression. For every day at 9 AM use "0 9 * * *".',
        ),
        timezone: optionalScheduleText("Replacement IANA timezone."),
        prompt: optionalScheduleText("Replacement automation instruction."),
        workspaceId: optionalScheduleText(
          "Replacement exact project ID from list_projects. Omit to preserve the current project.",
        ),
        clearWorkspace: optionalScheduleBoolean(
          "Set true to remove the current project. Do not combine with workspaceId.",
        ),
        permission: optionalSchedulePermission(
          "Replacement access level. Omit to preserve current access.",
        ),
        mcpServerIds: optionalScheduleMcpIds(
          "Replacement exact MCP scope. Pass [] to remove MCP access; omit to preserve it.",
          {
            maxLength: ASSISTANT_AUTOMATION_MCP_SERVER_ID_LIMIT,
            description: "Exact enabled MCP server ID from list_mcp_servers.",
          },
        ),
        notify: optionalScheduleBoolean("Replacement desktop notification preference."),
      },
      {
        additionalProperties: false,
        description:
          "Edit one exact automation revision. id and expectedUpdatedAt are required, plus at least one field to change.",
      },
    ),
    execute: async (_toolCallId, rawParams, signal): Promise<AgentToolResult<null>> => {
      const proposal = await prepareAssistantEditAutomationProposal(rawParams, {
        get: (id) => dependencies.get(id),
      });
      if (signal?.aborted) throw new Error("Automation edit was cancelled.");
      const mcpServerBindings = approvedMcpBindings(rawParams, proposal.input.mcpServerIds ?? []);
      await Promise.all([
        resolveAssistantScheduleProject(proposal, (id) => dependencies.getWorkspace(id)),
        resolveAssistantScheduleMcpServers(
          proposal,
          () => dependencies.listMcpServers(),
          mcpServerBindings,
        ),
      ]);
      if (signal?.aborted) throw new Error("Automation edit was cancelled.");
      const schedulerEnabled = await dependencies.isSchedulingEnabled();
      if (signal?.aborted) throw new Error("Automation edit was cancelled.");
      const task = await dependencies.save(
        {
          ...proposal.input,
          providerId: approvedModel.providerId,
          model: approvedModel.model,
          providerFingerprint: approvedModel.providerFingerprint,
          mcpServerBindings,
        },
        proposal.expectedUpdatedAt,
        signal,
      );
      return result({
        task: assistantTaskSummary(task),
        schedulerEnabled,
        status: !schedulerEnabled
          ? "updated_but_scheduling_off"
          : task.enabled
            ? "updated"
            : "updated_but_inactive",
      });
    },
  };
}

export function createScheduleTaskTool(
  access: ScheduleToolAccess = { kind: "standard" },
  allDependencies: ScheduleToolDependencies = defaultDependencies,
): AgentTool {
  const dependencies = withoutBotRoutines(allDependencies);
  if (access.kind === "assistant-attended") {
    const approvedModel = validateAssistantScheduleModelSelection(access.modelSelection);
    return {
      name: SCHEDULE_TOOL_NAME,
      label: "Scheduled Tasks",
      description:
        "Propose one new LLM automation. action, name, prompt and either cron or trigger (a URL watch or a link; never a script) are required. Creation always pauses for explicit confirmation. Full access requires an exact project ID from list_projects or exact enabled server IDs from list_mcp_servers. MCP-enabled automations run with Full access. Listing, scripts, run-now, pause, resume, and delete are unavailable.",
      parameters: Type.Object(
        {
          action: Type.Literal("create"),
          name: Type.String({ description: "Required task name." }),
          cron: optionalScheduleText(
            'Five- or six-part cron expression, required unless trigger is set. For every day at 9 AM use "0 9 * * *". The field name is cron, not schedule.',
          ),
          prompt: Type.String({
            description: "Required automation instruction.",
          }),
          timezone: optionalScheduleText("IANA timezone. Defaults to the device timezone."),
          workspaceId: optionalScheduleText(
            "Exact project ID from list_projects. Required for Full project access and optional for project-scoped read-only work.",
          ),
          permission: optionalSchedulePermission(
            "Defaults to read-only. Use Full only when the task must edit files, run commands, or call MCP tools.",
          ),
          mcpServerIds: optionalScheduleMcpIds(
            "Exact MCP servers this automation may call unattended. Any non-empty list requires Full access.",
            {
              maxLength: ASSISTANT_AUTOMATION_MCP_SERVER_ID_LIMIT,
              description: "Exact enabled MCP server ID from list_mcp_servers.",
            },
          ),
          notify: optionalScheduleBoolean("Show a desktop notification after non-silent runs."),
          trigger: Type.Optional(SCHEDULE_TRIGGER_PARAMETER),
        },
        {
          additionalProperties: false,
          description:
            "Propose one approval-gated automation. action, name, prompt and either cron or trigger are required.",
        },
      ),
      prepareArguments: (rawParams) => canonicalizeAssistantScheduleToolArguments(rawParams),
      execute: async (_toolCallId, rawParams, signal): Promise<AgentToolResult<null>> => {
        const proposal = await repairAssistantScheduleMcpTarget(rawParams, dependencies);
        const mcpServerBindings = approvedMcpBindings(rawParams, proposal.input.mcpServerIds ?? []);
        if (signal?.aborted) throw new Error("Scheduled task creation was cancelled.");
        await Promise.all([
          resolveAssistantScheduleProject(proposal, (id) => dependencies.getWorkspace(id)),
          resolveAssistantScheduleMcpServers(
            proposal,
            () => dependencies.listMcpServers(),
            mcpServerBindings,
          ),
        ]);
        if (signal?.aborted) throw new Error("Scheduled task creation was cancelled.");
        const schedulerEnabled = await dependencies.isSchedulingEnabled();
        if (signal?.aborted) throw new Error("Scheduled task creation was cancelled.");
        const task = await dependencies.save(
          {
            ...proposal.input,
            providerId: approvedModel.providerId,
            model: approvedModel.model,
            providerFingerprint: approvedModel.providerFingerprint,
            mcpServerBindings,
          },
          undefined,
          signal,
        );
        return result({
          task: assistantTaskSummary(task),
          schedulerEnabled,
          status: !schedulerEnabled
            ? "saved_but_scheduling_off"
            : task.enabled
              ? "saved"
              : "saved_but_inactive",
          ...(task.trigger?.kind === "webhook" ? { link: "person_creates_in_task_details" } : {}),
        });
      },
    };
  }

  return {
    name: SCHEDULE_TOOL_NAME,
    label: "Scheduled Tasks",
    description:
      "Manage Aiden scheduled tasks. Actions: create, update, list, pause, resume, remove, run_now. List tasks immediately before any existing-task action, then pass its exact id, taskName, and updatedAt revision so stale changes and runs fail closed. Create requires name and one of cron, run_at (one-shot ISO or relative time like 'in 20 minutes'), or trigger (a URL/script/codemode watch, an MCP push event, or a link) plus prompt for llm mode or script for script mode. Cron LLM tasks may also include a zero-token JS precheck, and any task may include expires_at (required for sub-minute codemode watches). Tasks default to read-only; use full only when the task clearly needs unattended writes or commands. Scheduled runs cannot call this tool.",
    parameters: Type.Object({
      action: Type.Union([
        Type.Literal("create"),
        Type.Literal("update"),
        Type.Literal("list"),
        Type.Literal("pause"),
        Type.Literal("resume"),
        Type.Literal("remove"),
        Type.Literal("run_now"),
      ]),
      id: optionalScheduleText("Exact task ID for update, pause, resume, remove, or run_now."),
      taskName: optionalScheduleText(
        "Exact task name returned by list. Required for update, pause, resume, remove, or run_now so the confirmation is understandable.",
        ASSISTANT_AUTOMATION_NAME_LIMIT,
      ),
      expectedUpdatedAt: Type.Optional(
        Type.Number({
          description:
            "Exact updatedAt revision returned by list. Required for update, pause, resume, remove, and run_now so stale changes fail closed.",
        }),
      ),
      name: optionalScheduleText("Task name. Required for create."),
      cron: optionalScheduleText(
        "Five- or six-part cron expression. Required for create unless run_at or trigger is set.",
      ),
      run_at: optionalScheduleText(
        'One-shot run time instead of cron or trigger: ISO-8601 timestamp or relative string like "in 20 minutes" or "in 2 hours" (up to 1 year ahead).',
      ),
      expires_at: optionalScheduleText(
        'Auto-stop deadline: ISO-8601 timestamp or relative string like "in 2 hours" (up to 1 year ahead). Required for sub-minute codemode watches (every_seconds < 60).',
      ),
      timezone: optionalScheduleText("IANA timezone. Defaults to the device timezone."),
      mode: Type.Optional(
        Type.Union([Type.Literal("llm"), Type.Literal("script")], {
          description: "Execution mode. Defaults to llm.",
        }),
      ),
      prompt: optionalScheduleText("LLM instruction. Required for llm mode."),
      script: optionalScheduleText("File name from the workspace or global .aiden/scripts folder."),
      workspaceId: optionalScheduleText(
        "Workspace ID. Defaults to the current chat workspace on create and preserves the current workspace on update.",
      ),
      clearWorkspace: optionalScheduleBoolean(
        "Set true to use global scope instead of the current/default workspace. Do not combine with workspaceId.",
      ),
      permission: optionalSchedulePermission("LLM task permission. Defaults to read-only."),
      mcpServerIds: optionalScheduleMcpIds(
        "Exact configured MCP server IDs approved for unattended use.",
      ),
      notify: optionalScheduleBoolean("Show a desktop notification after non-silent runs."),
      trigger: Type.Optional(STANDARD_SCHEDULE_TRIGGER_PARAMETER),
      precheck: Type.Optional(SCHEDULE_PRECHECK_PARAMETER),
      post_in_chat: optionalScheduleBoolean(
        "Create only. Post each run into the chat you are in (the default when the task uses this chat's workspace); such a task can run at most every 15 minutes. Set false to run it in its own chat.",
      ),
    }),
    execute: async (_toolCallId, rawParams, signal): Promise<AgentToolResult<null>> => {
      const params = rawParams as ScheduleToolParams;
      throwIfScheduleToolAborted(signal);
      if (params.action === "list") {
        return result({ tasks: (await dependencies.list()).map(taskSummary) });
      }

      if (params.action === "create" || params.action === "update") {
        const prepared = await standardScheduleApprovalForExecution(
          rawParams,
          access.modelSelection,
          dependencies,
          access.defaultWorkspaceId,
          access.originChatId,
        );
        throwIfScheduleToolAborted(signal);
        // Revalidate mutable inventories after approval. Persistence performs
        // the final revision compare-and-swap for updates.
        await standardScope(prepared.input, dependencies);
        const scriptName = scheduledTaskScriptName(prepared.input);
        if (scriptName !== undefined) {
          const workspace = await workspaceFor(prepared.input.workspaceId, dependencies);
          await dependencies.validateScript({
            script: required(scriptName, "script"),
            workspaceRoot: workspace?.folderPath,
            binding: prepared.input.scriptBinding,
          });
        }
        throwIfScheduleToolAborted(signal);
        const task = await dependencies.save(prepared.input, prepared.expectedUpdatedAt, signal);
        return result({
          task: taskSummary(task),
          // A link task's link goes to the person from the task's details; the agent never sees it.
          ...(task.trigger?.kind === "webhook"
            ? { status: "saved", link: "person_creates_in_task_details" }
            : {}),
          permissionRecommendation:
            params.action === "create" &&
            prepared.input.mode === "llm" &&
            (prepared.input.mcpServerIds?.length ?? 0) === 0 &&
            !params.permission &&
            recommendedScheduledPermission(required(prepared.input.prompt, "prompt")) === "full"
              ? "This prompt appears to need writes or commands. The task remains read-only; ask the user before changing it to full."
              : undefined,
        });
      }

      const id = required(params.id, "id");
      const existing = await dependencies.get(id);
      if (!existing) throw new Error(`Scheduled task ${id} was not found.`);
      verifyListedTaskIdentity(existing, params.taskName);
      const expectedUpdatedAt = requiredExpectedUpdatedAt(params.expectedUpdatedAt);
      if (existing.updatedAt !== expectedUpdatedAt) {
        throw new Error("This scheduled task changed. List tasks again before trying again.");
      }
      if (params.action === "pause")
        return result({
          task: taskSummary(await dependencies.pause(id, expectedUpdatedAt, signal)),
        });
      if (params.action === "resume")
        return result({
          task: taskSummary(await dependencies.resume(id, expectedUpdatedAt, signal)),
        });
      if (params.action === "remove") {
        await dependencies.remove(id, expectedUpdatedAt, signal);
        return result({ removed: id });
      }
      if (params.action === "run_now") {
        return result({ run: await dependencies.runNow(id, expectedUpdatedAt, signal) });
      }
      throw new Error(`Unsupported schedule action: ${String(params.action)}.`);
    },
  };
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

// Checked in full by the proposal service (parseBotRoutineTrigger); the schema
// only tells the model the shapes.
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

/**
 * The Bot's `routines` tool (spec 2026-10-09 §11.3): `list` reads this Bot's
 * routines, `propose` shows the person an Add routine card, `revise` replaces
 * a card still waiting for an answer, and `pause` turns one off. It is bound
 * to the current Bot and has no way to create, change or delete a routine
 * itself.
 */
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
        ...(routines.revise
          ? {
              proposalId: Type.Optional(
                Type.String({ description: "Exact id of the waiting card to replace (revise)." }),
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
      throwIfScheduleToolAborted(signal);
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
        if (routines.readOutside && (await routines.readOutside())) {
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
                // Marked so the Bot never mistakes one for a scheduled routine.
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
      throw new Error("Invalid routine request.");
    },
  };
}

export function scheduleTaskToolsForContext(context: {
  workspaceId?: string;
  /** The ordinary workspace chat the tools run in; tasks created here post into it. */
  originChatId?: string;
  allowScheduling?: boolean;
  mode?: "standard" | "assistant-attended";
  assistantModelSelection?: AssistantScheduleModelSelection;
}): AgentTool[] {
  // Bots use `createBotRoutinesTool`, built by the durable Bot runtime.
  if (context.allowScheduling === false) return [];
  if (context.mode === "assistant-attended") {
    if (!context.assistantModelSelection) {
      throw new Error("Assistant scheduling requires an exact provider and model selection.");
    }
    return [
      createAssistantScheduleListTool(),
      createScheduleTaskTool({
        kind: "assistant-attended",
        modelSelection: context.assistantModelSelection,
      }),
      createAssistantEditAutomationTool(context.assistantModelSelection),
    ];
  }
  return [
    createScheduleTaskTool({
      kind: "standard",
      defaultWorkspaceId: context.workspaceId,
      modelSelection: context.assistantModelSelection,
      ...(context.originChatId ? { originChatId: context.originChatId } : {}),
    }),
  ];
}
