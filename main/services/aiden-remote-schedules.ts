import { createHash, randomBytes } from "node:crypto";
import { hasExactKeys, isRecord } from "../shared/guards.js";
import { redactCredentialTokens } from "../shared/redaction.js";
import { executeAidenDurableOperation } from "./aiden-remote-durable-operation.js";
import { AidenRemoteServiceError } from "./aiden-remote-errors.js";
import type { AidenRemoteModelService } from "./aiden-remote-models.js";
import type { AidenRemoteKeepAwakeStatus } from "./aiden-remote-protocol.js";
import {
  AidenIdempotencyLedger,
  AidenOperationContractError,
  type AidenIdempotencySnapshot,
} from "./aiden-remote-operation-contract.js";
import type { ScheduledTaskApplicationService } from "./scheduled-task-application-service.js";
import {
  scheduledSettingsRevision,
  scheduledTaskRevision,
} from "./scheduled-task-application-service.js";
import { assertAssistantScheduleExecutionBoundary } from "./schedule-guard.js";
import { validateScriptName } from "./schedule-store-core.js";
import {
  formatScheduledTaskTriggerLabel,
  type ScheduledTaskCodemodePrecheck,
  type ScheduledTaskCodemodeTestResult,
  type ScheduledTaskTrigger,
} from "../../renderer/shared/scheduled-task-trigger.js";
import type { ScheduledTaskQuietHours } from "../../renderer/shared/ipc-chat-schedule-contracts.js";
import type {
  ScheduledRun,
  ScheduledTask,
  ScheduledTaskInput,
  ScheduledTaskMode,
  ScheduledTaskPermission,
  ScheduledTaskSettings,
} from "./types.js";

const IDEMPOTENCY_KEY_PATTERN = /^[\x21-\x7e]{16,128}$/u;
const TASK_ID_PATTERN = /^[A-Za-z0-9._:-]{1,160}$/u;
const SCRIPT_ID_PATTERN = /^script_[A-Za-z0-9_-]{43}$/u;
const SCRIPT_CLAIM_TTL_MS = 10 * 60_000;
const MAX_SCRIPT_CLAIMS = 4_096;

interface ScriptClaim {
  deviceId: string;
  workspaceId?: string;
  name: string;
  selection?: string;
  expiresAt: number;
}

export interface AidenRemoteScheduledTaskProjection {
  id: string;
  revision: string;
  name: string;
  enabled: boolean;
  schedule: string;
  timezone: string;
  mode: ScheduledTaskMode;
  permission: ScheduledTaskPermission;
  workspaceId?: string;
  providerId?: string;
  modelId?: string;
  mcpServerIds?: string[];
  scriptId?: string;
  prompt?: string;
  notify: boolean;
  running: boolean;
  nextRunAt?: string;
  lastRunAt?: string;
  lastResult?: string;
  createdAt: string;
  updatedAt: string;
  /** Emitted only when the caller opts in with `includeTriggers: true`. */
  trigger?: ScheduledTaskTrigger;
  /** Emitted only when the caller opts in with `includeTriggers: true`. */
  triggerLabel?: string;
  /** Emitted only when the caller opts in with `includeTriggers: true`. */
  runAt?: string;
  /** Emitted only when the caller opts in with `includeTriggers: true`. */
  expiresAt?: string;
  /** Emitted only when the caller opts in with `includeTriggers: true`. */
  completedAt?: string;
  /** Emitted only when the caller opts in with `includeTriggers: true`. */
  precheck?: ScheduledTaskCodemodePrecheck;
}

export interface AidenRemoteScheduleQueryOptions {
  includeTriggers?: boolean;
}

export interface AidenRemoteCodemodeTestInput {
  code: string;
  args?: unknown;
  state?: unknown;
  workspaceId?: string;
  mcpServerIds?: string[];
  mcpServerBindings?: ScheduledTask["mcpServerBindings"];
  permission?: ScheduledTaskPermission;
}

export interface AidenRemoteSchedulesOptions {
  application: Pick<
    ScheduledTaskApplicationService,
    | "list"
    | "get"
    | "save"
    | "remove"
    | "pause"
    | "resume"
    | "runNow"
    | "runs"
    | "preview"
    | "scripts"
    | "mcpServers"
    | "settings"
    | "updateSettings"
    | "isRunning"
    | "prepareScript"
    | "existingScriptSelection"
  > &
    Partial<Pick<ScheduledTaskApplicationService, "runsFinishedSince">>;
  models: Pick<AidenRemoteModelService, "resolve">;
  idempotency?: AidenIdempotencyLedger;
  persistIdempotency?: (snapshot: AidenIdempotencySnapshot) => Promise<void>;
  now?: () => number;
  /**
   * Contract revision 71: keep-awake on phones. `supported` is this host's
   * platform policy (`hostPlatformCapabilities().keepAwake`); `holding`
   * says whether a power-save hold is on right now. Absent (the headless
   * server): `GET|PATCH /server/keep-awake` are `not_found`.
   */
  /**
   * `apply` hands a saved switch to the keep-awake controller at once, so
   * the PATCH answer's `active` is what the computer does after the change.
   */
  keepAwake?: {
    supported: boolean;
    holding?: () => boolean;
    apply?: (enabled: boolean) => void;
  };
  /**
   * Dry-run a zero-token codemode watch check, MCP event filter, or cron
   * pre-check without advancing state or calling a model.
   */
  testCodemode?: (input: AidenRemoteCodemodeTestInput) => Promise<ScheduledTaskCodemodeTestResult>;
}

function boundedString(value: unknown, maximum: number): value is string {
  return typeof value === "string" && value.trim().length > 0 && [...value].length <= maximum;
}

function boundedIds(value: unknown): string[] | undefined {
  if (value === undefined) return undefined;
  if (!Array.isArray(value) || value.length > 64) return undefined;
  const ids = value.map((item) => (boundedString(item, 256) ? item : ""));
  if (ids.some((id) => !id) || new Set(ids).size !== ids.length) return undefined;
  return ids;
}

function safeTaskId(value: string): string {
  if (!TASK_ID_PATTERN.test(value)) {
    throw new AidenRemoteServiceError(
      "invalid_request",
      "The scheduled-task identifier is invalid.",
      400,
    );
  }
  return value;
}

const HH_MM_PATTERN = /^(?:[01]\d|2[0-3]):[0-5]\d$/u;

function isValidQuietHours(value: unknown): value is ScheduledTaskQuietHours {
  return (
    isRecord(value) &&
    hasExactKeys(value, ["enabled", "start", "end"]) &&
    typeof value.enabled === "boolean" &&
    typeof value.start === "string" &&
    typeof value.end === "string" &&
    HH_MM_PATTERN.test(value.start) &&
    HH_MM_PATTERN.test(value.end)
  );
}

function isValidDailyNotificationLimit(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 0 && value <= 50;
}

function projectTrigger(trigger: ScheduledTaskTrigger): ScheduledTaskTrigger {
  if (trigger.kind === "webhook") {
    return {
      kind: "webhook",
      gapMinutes: trigger.gapMinutes,
      ...(trigger.signatureHeader ? { signatureHeader: trigger.signatureHeader } : {}),
      ...(trigger.filters
        ? {
            filters: trigger.filters.map((filter) => ({
              path: filter.path,
              equals: filter.equals,
            })),
          }
        : {}),
      ...(trigger.dedupePath ? { dedupePath: trigger.dedupePath } : {}),
      ...(trigger.includeFields ? { includeFields: [...trigger.includeFields] } : {}),
    };
  }
  if (trigger.kind === "connector") {
    return {
      kind: "connector",
      everyMinutes: trigger.everyMinutes,
      condition: structuredClone(trigger.condition),
      source: {
        providerLabel: trigger.source.providerLabel,
        accountLabel: trigger.source.accountLabel,
        resourceLabel: trigger.source.resourceLabel,
      },
    };
  }
  if (trigger.kind === "mcp_event") {
    return {
      kind: "mcp_event",
      serverId: trigger.serverId,
      event: trigger.event,
      ...(trigger.resourceUri ? { resourceUri: redactSummary(trigger.resourceUri, 500) } : {}),
      ...(trigger.args !== undefined
        ? { args: redactJsonValue(trigger.args) as Record<string, unknown> }
        : {}),
      ...(trigger.code !== undefined ? { code: redactSummary(trigger.code, 32_000) } : {}),
    };
  }
  if (trigger.source.type === "codemode") {
    return {
      kind: "watch",
      source: {
        type: "codemode",
        code: redactSummary(trigger.source.code, 32_000),
        ...(trigger.source.args !== undefined
          ? { args: redactJsonValue(trigger.source.args) }
          : {}),
      },
      everyMinutes: trigger.everyMinutes,
      ...(trigger.everySeconds !== undefined ? { everySeconds: trigger.everySeconds } : {}),
    };
  }
  if (trigger.source.type === "url") {
    return {
      kind: "watch",
      source: { type: "url", url: trigger.source.url },
      everyMinutes: trigger.everyMinutes,
      ...(trigger.agentProposed ? { agentProposed: true as const } : {}),
    };
  }
  return {
    kind: "watch",
    source: { type: "script", script: trigger.source.script },
    everyMinutes: trigger.everyMinutes,
  };
}

function projectPrecheck(precheck: ScheduledTaskCodemodePrecheck): ScheduledTaskCodemodePrecheck {
  return {
    code: redactSummary(precheck.code, 32_000),
    ...(precheck.args !== undefined ? { args: redactJsonValue(precheck.args) } : {}),
  };
}

function timestamp(value: number | undefined): string | undefined {
  if (value === undefined || !Number.isFinite(value) || Math.abs(value) > ISO_EPOCH_MAX) {
    return undefined;
  }
  return new Date(value).toISOString();
}

function redactJsonValue(value: unknown, depth = 0): unknown {
  if (depth > 8) return "[truncated]";
  if (typeof value === "string") return redactSummary(value, 4_000);
  if (value === null || typeof value !== "object") return value;
  if (Array.isArray(value)) {
    return value.slice(0, 200).map((item) => redactJsonValue(item, depth + 1));
  }
  const out: Record<string, unknown> = {};
  for (const [key, entry] of Object.entries(value).slice(0, 200)) {
    out[key] = redactJsonValue(entry, depth + 1);
  }
  return out;
}

function redactSummary(value: string, limit = 20_000): string {
  const withoutPaths = value
    .replace(/\/(?:Users|home|private|var|opt|srv|mnt)\/[^\s"'`]+/gu, "[local path]")
    .replace(/\b[A-Za-z]:\\Users\\[^\s"'`]+/gu, "[local path]")
    .replace(/file:\/\/[^\s"'`]+/gu, "[local path]");
  return [
    ...redactCredentialTokens(withoutPaths, "[redacted]")
      // Remote summaries also mask long values that follow a credential-like word.
      .replace(
        /\b(?:sk|key|token|secret|bearer|api[_-]?key|password)[-_:=\s]*[A-Za-z0-9._~+/-]{12,}\b/giu,
        "[redacted]",
      ),
  ]
    .slice(0, limit)
    .join("");
}

/** toISOString throws past ±8.64e15 ms — a finite-but-corrupt row still poisons. */
const ISO_EPOCH_MAX = 8.64e15;

function isWellFormedRun(run: ScheduledRun): boolean {
  return (
    Number.isFinite(run.startedAt) &&
    Number.isFinite(run.finishedAt) &&
    Math.abs(run.startedAt) <= ISO_EPOCH_MAX &&
    Math.abs(run.finishedAt) <= ISO_EPOCH_MAX &&
    run.finishedAt >= run.startedAt
  );
}

function mapRun(run: ScheduledRun, summaryLimit = 20_000) {
  const failed = run.result === "error" || run.result === "blocked";
  const summary = redactSummary(run.error ?? run.output, summaryLimit);
  return {
    id: run.id,
    taskId: run.taskId,
    status: failed ? ("failed" as const) : ("succeeded" as const),
    startedAt: new Date(run.startedAt).toISOString(),
    finishedAt: new Date(run.finishedAt).toISOString(),
    ...(summary ? { summary } : {}),
    ...(failed ? { errorCode: run.result === "blocked" ? "blocked" : "execution_failed" } : {}),
  };
}

/**
 * The scheduled-task settings phones know about. Desktop-only rows in the same
 * store (Keep this computer awake, Let chats check back later) stay off the
 * wire, so the contract is unchanged.
 */
function remoteScheduledSettings(value: ScheduledTaskSettings) {
  return {
    enabled: value.enabled,
    defaultMode: value.defaultMode,
    defaultPermission: value.defaultPermission,
    defaultMcpEnabled: value.defaultMcpEnabled,
    defaultNotify: value.defaultNotify,
    defaultTimezone: value.defaultTimezone,
    ...(value.quietHours !== undefined
      ? {
          quietHours: {
            enabled: value.quietHours.enabled,
            start: value.quietHours.start,
            end: value.quietHours.end,
          },
        }
      : {}),
    ...(value.dailyNotificationLimit !== undefined
      ? { dailyNotificationLimit: value.dailyNotificationLimit }
      : {}),
  };
}

/** The revision a phone sees: of the fields it knows, so a desktop-only toggle doesn't invalidate its edit. */
export function remoteScheduledSettingsRevision(value: ScheduledTaskSettings): string {
  return scheduledSettingsRevision(remoteScheduledSettings(value));
}

export type { AidenRemoteKeepAwakeStatus };

/** The keep-awake revision: of this one setting, so other settings changing don't invalidate it. */
export function remoteKeepAwakeRevision(value: ScheduledTaskSettings): string {
  return `ka_${scheduledSettingsRevision({ keepAwakeWhileWorking: value.keepAwakeWhileWorking })}`;
}

function keepAwakeView(
  value: ScheduledTaskSettings,
  keepAwake: { supported: boolean; holding?: () => boolean },
): AidenRemoteKeepAwakeStatus {
  return {
    revision: remoteKeepAwakeRevision(value),
    supported: keepAwake.supported,
    enabled: keepAwake.supported && value.keepAwakeWhileWorking,
    ...(keepAwake.supported && keepAwake.holding ? { active: keepAwake.holding() === true } : {}),
  };
}

function mapError(error: unknown): never {
  if (error instanceof AidenRemoteServiceError) throw error;
  if (error instanceof AidenOperationContractError) {
    switch (error.code) {
      case "idempotency_conflict":
        throw new AidenRemoteServiceError(
          error.code,
          "This scheduled-task request reused an idempotency key for a different operation.",
          409,
        );
      case "idempotency_in_flight":
        throw new AidenRemoteServiceError(
          error.code,
          "This scheduled-task request is still being reconciled.",
          409,
          true,
        );
      case "idempotency_capacity":
        throw new AidenRemoteServiceError(
          error.code,
          "Aiden is handling too many scheduled-task requests. Try again shortly.",
          429,
          true,
        );
      case "revision_conflict":
        throw new AidenRemoteServiceError(
          error.code,
          "This scheduled task changed. Refresh it before trying again.",
          409,
        );
      case "capability_denied":
        throw new AidenRemoteServiceError(
          error.code,
          "Schedule access changed. Refresh the connection before trying again.",
          403,
        );
      case "internal_error":
        throw new AidenRemoteServiceError(
          error.code,
          "Aiden could not safely complete this scheduled-task request.",
          500,
        );
    }
  }
  const message = error instanceof Error ? error.message : "";
  if (/not found/iu.test(message)) {
    throw new AidenRemoteServiceError("not_found", "This scheduled task no longer exists.", 404);
  }
  if (/changed|revision/iu.test(message)) {
    throw new AidenRemoteServiceError(
      "revision_conflict",
      "This scheduled task changed. Refresh it before trying again.",
      409,
    );
  }
  if (/already running/iu.test(message)) {
    throw new AidenRemoteServiceError(
      "operation_in_progress",
      "This scheduled task is already running.",
      409,
      true,
    );
  }
  if (
    /workspace|script|provider|model|MCP|cron|schedule|timezone|permission|prompt|codemode|precheck|trigger|quietHours|dailyNotificationLimit|one-shot|expiry|sub-minute|in the future|one year/iu.test(
      message,
    )
  ) {
    throw new AidenRemoteServiceError("invalid_request", redactSummary(message, 500), 400);
  }
  throw new AidenRemoteServiceError(
    "internal_error",
    "Aiden could not complete this scheduled-task request.",
    500,
  );
}

export class AidenRemoteScheduleService {
  private readonly idempotency: AidenIdempotencyLedger;
  private readonly scriptClaims = new Map<string, ScriptClaim>();
  private readonly activeTestChecks = new Set<string>();
  private readonly lastTestCheckAt = new Map<string, number>();

  constructor(private readonly options: AidenRemoteSchedulesOptions) {
    this.idempotency = options.idempotency ?? new AidenIdempotencyLedger();
  }

  private now(): number {
    return this.options.now?.() ?? Date.now();
  }

  private pruneScripts(): void {
    const now = this.now();
    for (const [digest, claim] of this.scriptClaims) {
      if (claim.expiresAt <= now) this.scriptClaims.delete(digest);
    }
  }

  private issueScript(
    deviceId: string,
    workspaceId: string | undefined,
    name: string,
    selection?: string,
  ): string {
    this.pruneScripts();
    if (this.scriptClaims.size >= MAX_SCRIPT_CLAIMS) {
      const oldest = this.scriptClaims.keys().next().value as string | undefined;
      if (oldest) this.scriptClaims.delete(oldest);
    }
    const token = `script_${randomBytes(32).toString("base64url")}`;
    this.scriptClaims.set(createHash("sha256").update(token).digest("base64url"), {
      deviceId,
      ...(workspaceId ? { workspaceId } : {}),
      name,
      selection,
      expiresAt: this.now() + SCRIPT_CLAIM_TTL_MS,
    });
    return token;
  }

  private consumeScript(
    deviceId: string,
    workspaceId: string | undefined,
    token: string,
  ): { script: string; scriptSelection?: string } {
    this.pruneScripts();
    if (!SCRIPT_ID_PATTERN.test(token)) {
      throw new AidenRemoteServiceError("handle_invalid", "This script selection is invalid.", 400);
    }
    const claim = this.scriptClaims.get(createHash("sha256").update(token).digest("base64url"));
    if (!claim)
      throw new AidenRemoteServiceError(
        "handle_expired",
        "This script selection expired. Refresh the inventory.",
        410,
      );
    if (claim.deviceId !== deviceId)
      throw new AidenRemoteServiceError(
        "handle_wrong_device",
        "This script selection belongs to another device.",
        403,
      );
    if (claim.workspaceId !== workspaceId)
      throw new AidenRemoteServiceError(
        "operation_stale",
        "This script selection belongs to another workspace.",
        409,
      );
    return { script: claim.name, scriptSelection: claim.selection };
  }

  private project(
    deviceId: string,
    task: ScheduledTask,
    includeTriggers = false,
  ): AidenRemoteScheduledTaskProjection {
    const projected: AidenRemoteScheduledTaskProjection = {
      id: task.id,
      revision: scheduledTaskRevision(task),
      name: [...task.name].slice(0, 120).join(""),
      enabled: task.enabled,
      schedule: task.cron,
      timezone: task.timezone,
      mode: task.mode,
      permission: task.permission,
      ...(task.workspaceId ? { workspaceId: task.workspaceId } : {}),
      ...(task.providerId ? { providerId: task.providerId } : {}),
      ...(task.model ? { modelId: task.model } : {}),
      ...(task.mcpServerIds ? { mcpServerIds: [...task.mcpServerIds] } : {}),
      ...(task.script
        ? {
            scriptId: this.issueScript(
              deviceId,
              task.workspaceId,
              task.script,
              this.options.application.existingScriptSelection(task).selection,
            ),
          }
        : {}),
      ...(task.prompt ? { prompt: task.prompt } : {}),
      notify: task.notify,
      running: this.options.application.isRunning(task.id),
      ...(timestamp(task.nextRunAt) ? { nextRunAt: timestamp(task.nextRunAt)! } : {}),
      ...(timestamp(task.lastRunAt) ? { lastRunAt: timestamp(task.lastRunAt)! } : {}),
      ...(task.lastResult ? { lastResult: task.lastResult } : {}),
      createdAt: new Date(task.createdAt).toISOString(),
      updatedAt: new Date(task.updatedAt).toISOString(),
    };
    if (includeTriggers) {
      if (task.trigger) {
        projected.trigger = projectTrigger(task.trigger);
        projected.triggerLabel = formatScheduledTaskTriggerLabel(task.trigger);
      }
      const runAt = timestamp(task.runAt);
      if (runAt) projected.runAt = runAt;
      const expiresAt = timestamp(task.expiresAt);
      if (expiresAt) projected.expiresAt = expiresAt;
      const completedAt = timestamp(task.completedAt);
      if (completedAt) projected.completedAt = completedAt;
      if (task.precheck) projected.precheck = projectPrecheck(task.precheck);
    }
    return projected;
  }

  /**
   * Until phones opt into triggers (`includeTriggers: true`), tasks that have
   * no cron expression (trigger tasks and one-shot `runAt` tasks) are excluded
   * so legacy rev-74 iOS/Android clients never see an empty `schedule: ""`.
   */
  private async resolveTask(id: string, includeTriggers = false): Promise<ScheduledTask> {
    const task = await this.options.application.get(id);
    if (!includeTriggers && (task.trigger || task.runAt !== undefined)) {
      throw new Error(`Scheduled task ${id} not found.`);
    }
    return task;
  }

  private async mutation(deviceId: string, value: unknown): Promise<ScheduledTaskInput> {
    const record = isRecord(value) ? value : null;
    if (
      !record ||
      !hasExactKeys(
        record,
        ["name", "schedule", "timezone", "mode", "permission", "confirmedForeground"],
        ["workspaceId", "providerId", "modelId", "mcpServerIds", "scriptId", "prompt", "notify"],
      ) ||
      record.confirmedForeground !== true ||
      !boundedString(record.name, 120) ||
      !boundedString(record.schedule, 500) ||
      !boundedString(record.timezone, 120) ||
      (record.mode !== "llm" && record.mode !== "script") ||
      (record.permission !== "full" && record.permission !== "read-only") ||
      (record.workspaceId !== undefined && !boundedString(record.workspaceId, 128)) ||
      (record.notify !== undefined && typeof record.notify !== "boolean")
    ) {
      throw new AidenRemoteServiceError(
        "permission_confirmation_required",
        "Creating or editing unattended work requires final foreground review.",
        409,
      );
    }
    const workspaceId = typeof record.workspaceId === "string" ? record.workspaceId : undefined;
    const ids = boundedIds(record.mcpServerIds);
    if (record.mcpServerIds !== undefined && ids === undefined) {
      throw new AidenRemoteServiceError(
        "invalid_request",
        "The selected MCP scope is invalid.",
        400,
      );
    }
    if (record.mode === "llm") {
      if (!boundedString(record.prompt, 32 * 1_024)) {
        throw new AidenRemoteServiceError(
          "invalid_request",
          "Ask Aiden tasks require a bounded prompt.",
          400,
        );
      }
      const resolved = await this.options.models.resolve(
        typeof record.providerId === "string" ? record.providerId : undefined,
        typeof record.modelId === "string" ? record.modelId : undefined,
      );
      return {
        name: record.name.trim(),
        mode: "llm",
        cron: record.schedule.trim(),
        timezone: record.timezone.trim(),
        permission: record.permission,
        prompt: record.prompt,
        providerId: resolved.providerId,
        model: resolved.modelId,
        ...(workspaceId ? { workspaceId } : {}),
        ...(ids ? { mcpServerIds: ids } : {}),
        ...(typeof record.notify === "boolean" ? { notify: record.notify } : {}),
      };
    }
    if (record.permission !== "full" || typeof record.scriptId !== "string") {
      throw new AidenRemoteServiceError(
        "invalid_request",
        "Script tasks require Full permission and a current script selection.",
        400,
      );
    }
    return {
      name: record.name.trim(),
      mode: "script",
      cron: record.schedule.trim(),
      timezone: record.timezone.trim(),
      permission: "full",
      ...this.consumeScript(deviceId, workspaceId, record.scriptId),
      ...(workspaceId ? { workspaceId } : {}),
      ...(typeof record.notify === "boolean" ? { notify: record.notify } : {}),
    };
  }

  private async executeIdempotent<T>(
    scope: { deviceId: string; route: string; resourceId: string; key: string },
    input: unknown,
    action: () => Promise<T>,
  ): Promise<T> {
    if (!IDEMPOTENCY_KEY_PATTERN.test(scope.key)) {
      throw new AidenRemoteServiceError("invalid_request", "Idempotency-Key is invalid.", 400);
    }
    return executeAidenDurableOperation(
      {
        ledger: this.idempotency,
        persist: this.options.persistIdempotency,
        notPreparedMessage: "Aiden could not durably prepare this scheduled-task request.",
        outcomeUnrecordedMessage:
          "The scheduled-task change may have completed, but Aiden could not record its outcome.",
      },
      scope,
      input,
      action,
    );
  }

  async list(deviceId: string, options?: AidenRemoteScheduleQueryOptions) {
    const includeTriggers = options?.includeTriggers === true;
    const tasks = await this.options.application.list();
    return {
      tasks: (includeTriggers
        ? tasks
        : tasks.filter((task) => !task.trigger && task.runAt === undefined)
      ).map((task) => this.project(deviceId, task, includeTriggers)),
    };
  }

  async get(deviceId: string, taskId: string, options?: AidenRemoteScheduleQueryOptions) {
    const includeTriggers = options?.includeTriggers === true;
    try {
      return this.project(
        deviceId,
        await this.resolveTask(safeTaskId(taskId), includeTriggers),
        includeTriggers,
      );
    } catch (error) {
      mapError(error);
    }
  }

  async create(deviceId: string, key: string, value: unknown) {
    const input = await this.mutation(deviceId, value);
    try {
      return await this.executeIdempotent(
        { deviceId, route: "POST /scheduled-tasks", resourceId: "scheduled-tasks", key },
        value,
        async () => this.project(deviceId, await this.options.application.save(input)),
      );
    } catch (error) {
      mapError(error);
    }
  }

  async update(deviceId: string, taskId: string, revision: string, value: unknown) {
    const id = safeTaskId(taskId);
    const input = { ...(await this.mutation(deviceId, value)), id };
    try {
      await this.resolveTask(id, false);
      return this.project(
        deviceId,
        await this.options.application.save(input, { expectedRevision: revision }),
      );
    } catch (error) {
      mapError(error);
    }
  }

  async remove(
    taskId: string,
    revision: string,
    options?: AidenRemoteScheduleQueryOptions,
  ): Promise<void> {
    const id = safeTaskId(taskId);
    try {
      await this.resolveTask(id, options?.includeTriggers === true);
      await this.options.application.remove(id, revision);
    } catch (error) {
      mapError(error);
    }
  }

  async pause(
    deviceId: string,
    taskId: string,
    revision: string,
    key: string,
    options?: AidenRemoteScheduleQueryOptions,
  ) {
    const id = safeTaskId(taskId);
    const includeTriggers = options?.includeTriggers === true;
    try {
      await this.resolveTask(id, includeTriggers);
      return await this.executeIdempotent(
        { deviceId, route: `POST /scheduled-tasks/${id}/pause`, resourceId: id, key },
        { revision, ...(includeTriggers ? { includeTriggers: true } : {}) },
        async () =>
          this.project(
            deviceId,
            await this.options.application.pause(id, revision),
            includeTriggers,
          ),
      );
    } catch (error) {
      mapError(error);
    }
  }

  async resume(
    deviceId: string,
    taskId: string,
    revision: string,
    key: string,
    options?: AidenRemoteScheduleQueryOptions,
  ) {
    const id = safeTaskId(taskId);
    const includeTriggers = options?.includeTriggers === true;
    try {
      await this.resolveTask(id, includeTriggers);
      return await this.executeIdempotent(
        { deviceId, route: `POST /scheduled-tasks/${id}/resume`, resourceId: id, key },
        { revision, ...(includeTriggers ? { includeTriggers: true } : {}) },
        async () =>
          this.project(
            deviceId,
            await this.options.application.resume(id, revision),
            includeTriggers,
          ),
      );
    } catch (error) {
      mapError(error);
    }
  }

  async run(
    deviceId: string,
    taskId: string,
    revision: string,
    key: string,
    options?: AidenRemoteScheduleQueryOptions,
  ) {
    const id = safeTaskId(taskId);
    const includeTriggers = options?.includeTriggers === true;
    const runId = `run_${randomBytes(24).toString("base64url")}`;
    try {
      await this.resolveTask(id, includeTriggers);
      return await this.executeIdempotent(
        { deviceId, route: `POST /scheduled-tasks/${id}/run`, resourceId: id, key },
        { revision, ...(includeTriggers ? { includeTriggers: true } : {}) },
        async () => {
          await this.options.application.runNow(id, runId, revision);
          return {
            taskId: id,
            runId,
            status: "accepted" as const,
            acceptedAt: new Date(this.now()).toISOString(),
          };
        },
      );
    } catch (error) {
      mapError(error);
    }
  }

  async testCheck(_deviceId: string, taskId: string): Promise<ScheduledTaskCodemodeTestResult> {
    const testCodemode = this.options.testCodemode;
    if (!testCodemode) {
      throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
    }
    const id = safeTaskId(taskId);
    const now = this.now();
    if (this.activeTestChecks.has(id)) {
      throw new AidenRemoteServiceError(
        "operation_in_progress",
        "A test check for this scheduled task is already running.",
        409,
        true,
      );
    }
    const lastRun = this.lastTestCheckAt.get(id);
    if (lastRun !== undefined && now - lastRun < 5_000) {
      throw new AidenRemoteServiceError(
        "rate_limited",
        "Wait a few seconds before testing this scheduled task again.",
        429,
        true,
      );
    }
    this.activeTestChecks.add(id);
    this.lastTestCheckAt.set(id, now);
    try {
      const task = await this.options.application.get(id);
      assertAssistantScheduleExecutionBoundary(task);
      let code: string | undefined;
      let args: unknown;
      if (task.trigger?.kind === "watch" && task.trigger.source.type === "codemode") {
        code = task.trigger.source.code;
        args = task.trigger.source.args;
      } else if (task.trigger?.kind === "mcp_event" && task.trigger.code) {
        code = task.trigger.code;
        args = task.trigger.args;
      } else if (task.precheck) {
        code = task.precheck.code;
        args = task.precheck.args;
      } else {
        throw new AidenRemoteServiceError(
          "invalid_request",
          "This scheduled task does not have a codemode check or pre-check.",
          400,
        );
      }
      const result = await testCodemode({
        code,
        ...(args !== undefined ? { args } : {}),
        ...(task.workspaceId ? { workspaceId: task.workspaceId } : {}),
        ...(task.mcpServerIds ? { mcpServerIds: [...task.mcpServerIds] } : {}),
        ...(task.mcpServerBindings ? { mcpServerBindings: task.mcpServerBindings } : {}),
        permission: task.permission,
      });
      return {
        ok: result.ok,
        wouldWake: result.wouldWake,
        ...(result.wakePrompt !== undefined
          ? { wakePrompt: redactSummary(result.wakePrompt, 24_000) }
          : {}),
        ...(result.wakeSummary !== undefined
          ? { wakeSummary: redactSummary(result.wakeSummary, 500) }
          : {}),
        ...(result.nextState !== undefined ? { nextState: redactJsonValue(result.nextState) } : {}),
        ...(result.done !== undefined ? { done: result.done } : {}),
        logs: result.logs.slice(0, 100).map((line) => redactSummary(line, 2_000)),
        toolCalls: [...result.toolCalls],
        approvedTools: [...result.approvedTools],
        ...(result.digest !== undefined ? { digest: result.digest } : {}),
        durationMs: result.durationMs,
        ...(result.error !== undefined ? { error: redactSummary(result.error, 2_000) } : {}),
      };
    } catch (error) {
      mapError(error);
    } finally {
      this.activeTestChecks.delete(id);
    }
  }

  async runs(taskId: string, options?: AidenRemoteScheduleQueryOptions) {
    const id = safeTaskId(taskId);
    try {
      await this.resolveTask(id, options?.includeTriggers === true);
      const stored = await this.options.application.runs(id);
      // A corrupt row (non-finite/out-of-range timestamps, finished before it
      // started) must not poison the whole endpoint.
      const valid = stored.filter(isWellFormedRun);
      // Bound the aggregate so 50 worst-case UTF-8 summaries cannot cross the
      // router's 1 MB response cap (up to 4 bytes per code point).
      const perRun = Math.min(
        20_000,
        Math.max(500, Math.floor(200_000 / Math.max(1, valid.length))),
      );
      return { runs: valid.map((run) => mapRun(run, perRun)) };
    } catch (error) {
      mapError(error);
    }
  }

  /**
   * Completed runs across every task at or after an epoch-ms cursor — the
   * polling feed paired devices turn into local notifications. The cursor is
   * inclusive so sibling runs sharing a millisecond are never skipped; clients
   * dedupe by run id, so boundary redelivery is harmless. When the window
   * overflows the 100-item cap the OLDEST runs are kept (returned
   * newest-first for display): the client cursor then only advances past
   * delivered items and the remainder arrives on the next poll rather than
   * being silently dropped. `now` lets clients baseline without trusting the
   * phone clock. Summaries are bounded per-item so the feed stays under the
   * router's 1 MB response cap.
   */
  async notifications(since?: number) {
    const tasks = await this.options.application.list();
    const taskById = new Map<string, { taskName: string; notify: boolean }>();
    for (const task of tasks) {
      if (task.trigger) continue;
      try {
        taskById.set(task.id, {
          taskName: [...task.name].slice(0, 120).join(""),
          notify: task.notify,
        });
      } catch {
        // A corrupt task record must not poison the feed.
        continue;
      }
    }
    if (taskById.size === 0) {
      return { notifications: [], now: this.now() };
    }

    const notifications: Array<ReturnType<typeof mapRun> & { taskName: string; notify: boolean }> =
      [];
    if (typeof this.options.application.runsFinishedSince === "function") {
      const runs = await this.options.application.runsFinishedSince({
        since,
        excludeResults: ["silent", "skipped"],
        taskIds: new Set(taskById.keys()),
        limit: 100,
      });
      for (const run of runs) {
        if (since !== undefined && run.finishedAt < since) continue;
        // Quiet and skipped runs (a busy chat, a chat's hourly share) never notify,
        // as on the desktop.
        if (run.result === "silent" || run.result === "skipped") continue;
        // A corrupt stored row must not poison the whole feed.
        if (!isWellFormedRun(run)) continue;
        const task = taskById.get(run.taskId);
        if (!task) continue;
        notifications.push({ ...mapRun(run, 2_000), taskName: task.taskName, notify: task.notify });
      }
    } else {
      for (const [taskId, task] of taskById) {
        let runs: ScheduledRun[];
        try {
          runs = await this.options.application.runs(taskId);
        } catch {
          // A task deleted/corrupt between list() and here must not poison the feed.
          continue;
        }
        for (const run of runs) {
          if (since !== undefined && run.finishedAt < since) continue;
          // Quiet and skipped runs (a busy chat, a chat's hourly share) never notify,
          // as on the desktop.
          if (run.result === "silent" || run.result === "skipped") continue;
          // A corrupt stored row must not poison the whole feed.
          if (!isWellFormedRun(run)) continue;
          notifications.push({
            ...mapRun(run, 2_000),
            taskName: task.taskName,
            notify: task.notify,
          });
        }
      }
    }
    notifications.sort((a, b) => Date.parse(a.finishedAt) - Date.parse(b.finishedAt));
    return { notifications: notifications.slice(0, 100).reverse(), now: this.now() };
  }

  preview(value: unknown) {
    const record = isRecord(value) ? value : null;
    if (
      !record ||
      !hasExactKeys(record, ["cron", "timezone"], ["count"]) ||
      !boundedString(record.cron, 500) ||
      !boundedString(record.timezone, 120) ||
      (record.count !== undefined &&
        (!Number.isInteger(record.count) ||
          (record.count as number) < 1 ||
          (record.count as number) > 20))
    ) {
      throw new AidenRemoteServiceError(
        "invalid_request",
        "The schedule preview request is invalid.",
        400,
      );
    }
    try {
      return {
        dates: this.options.application
          .preview(
            record.cron,
            record.timezone,
            typeof record.count === "number" ? record.count : 3,
          )
          .map((date) => new Date(date).toISOString()),
      };
    } catch (error) {
      mapError(error);
    }
  }

  async scripts(deviceId: string, workspaceId?: string) {
    try {
      const selections = await Promise.allSettled(
        (await this.options.application.scripts(workspaceId)).map(async (name) => {
          validateScriptName(name);
          const selected = await this.options.application.prepareScript(name, workspaceId);
          return {
            id: this.issueScript(deviceId, workspaceId, name, selected.selection),
            name: selected.label,
          };
        }),
      );
      return {
        scripts: selections.flatMap((selection) =>
          selection.status === "fulfilled" ? [selection.value] : [],
        ),
      };
    } catch (error) {
      mapError(error);
    }
  }

  async mcpServers() {
    try {
      const servers = await this.options.application.mcpServers();
      return {
        servers: servers.slice(0, 4_000).map((server) => {
          if (!boundedString(server.id, 256) || !boundedString(server.name, 256)) {
            throw new Error("MCP inventory contains an invalid entry.");
          }
          return { id: server.id, name: server.name };
        }),
      };
    } catch (error) {
      mapError(error);
    }
  }

  async settings() {
    const current = await this.options.application.settings();
    return {
      revision: remoteScheduledSettingsRevision(current.value),
      ...remoteScheduledSettings(current.value),
    };
  }

  /** Revision 71: whether this host serves `GET|PATCH /server/keep-awake`. */
  get supportsKeepAwake(): boolean {
    return this.options.keepAwake !== undefined;
  }

  /** Revision 71: Settings → Scheduled tasks → Keep this computer awake while Aiden works. */
  async keepAwake(): Promise<AidenRemoteKeepAwakeStatus> {
    const keepAwake = this.options.keepAwake;
    if (!keepAwake)
      throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
    try {
      return keepAwakeView((await this.options.application.settings()).value, keepAwake);
    } catch (error) {
      mapError(error);
    }
  }

  /**
   * Revision 71: turns keep-awake on or off, with the same posture as the
   * scheduled-task settings: `If-Match` names the keep-awake revision and the
   * body carries `confirmedForeground: true`. Only this one setting changes.
   */
  async updateKeepAwake(revision: string, value: unknown): Promise<AidenRemoteKeepAwakeStatus> {
    const keepAwake = this.options.keepAwake;
    if (!keepAwake)
      throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
    const record = isRecord(value) ? value : null;
    if (
      !record ||
      record.confirmedForeground !== true ||
      !hasExactKeys(record, ["confirmedForeground"], ["enabled"])
    ) {
      throw new AidenRemoteServiceError(
        "permission_confirmation_required",
        "Keep-awake requires explicit foreground confirmation.",
        409,
      );
    }
    if (typeof record.enabled !== "boolean") {
      throw new AidenRemoteServiceError(
        "invalid_request",
        "Keep-awake must be turned on or off.",
        400,
      );
    }
    if (!keepAwake.supported) {
      throw new AidenRemoteServiceError(
        "invalid_request",
        "This computer can't keep itself awake.",
        400,
      );
    }
    try {
      const saved = await this.options.application.updateSettings(
        revision,
        { keepAwakeWhileWorking: record.enabled },
        {
          revisionOf: remoteKeepAwakeRevision,
        },
      );
      keepAwake.apply?.(saved.value.keepAwakeWhileWorking);
      return keepAwakeView(saved.value, keepAwake);
    } catch (error) {
      mapError(error);
    }
  }

  async updateSettings(revision: string, value: unknown) {
    const record = isRecord(value) ? value : null;
    if (
      !record ||
      record.confirmedForeground !== true ||
      !hasExactKeys(
        record,
        ["confirmedForeground"],
        [
          "enabled",
          "defaultMode",
          "defaultPermission",
          "defaultMcpEnabled",
          "defaultNotify",
          "defaultTimezone",
          "quietHours",
          "dailyNotificationLimit",
        ],
      ) ||
      Object.keys(record).length < 2
    ) {
      throw new AidenRemoteServiceError(
        "permission_confirmation_required",
        "Scheduled-task settings require explicit foreground confirmation.",
        409,
      );
    }
    if (
      (record.enabled !== undefined && typeof record.enabled !== "boolean") ||
      (record.defaultMode !== undefined &&
        record.defaultMode !== "llm" &&
        record.defaultMode !== "script") ||
      (record.defaultPermission !== undefined &&
        record.defaultPermission !== "read-only" &&
        record.defaultPermission !== "full") ||
      (record.defaultMcpEnabled !== undefined && typeof record.defaultMcpEnabled !== "boolean") ||
      (record.defaultNotify !== undefined && typeof record.defaultNotify !== "boolean") ||
      (record.defaultTimezone !== undefined && !boundedString(record.defaultTimezone, 120)) ||
      (record.quietHours !== undefined && !isValidQuietHours(record.quietHours)) ||
      (record.dailyNotificationLimit !== undefined &&
        !isValidDailyNotificationLimit(record.dailyNotificationLimit))
    ) {
      throw new AidenRemoteServiceError(
        "invalid_request",
        "One or more scheduled-task settings are invalid.",
        400,
      );
    }
    const { confirmedForeground: _confirmed, ...patch } = record;
    try {
      const saved = await this.options.application.updateSettings(revision, patch, {
        revisionOf: remoteScheduledSettingsRevision,
      });
      return {
        revision: remoteScheduledSettingsRevision(saved.value),
        ...remoteScheduledSettings(saved.value),
      };
    } catch (error) {
      mapError(error);
    }
  }
}
