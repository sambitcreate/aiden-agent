import type { AgentTool, AgentToolCallOutcome } from "@earendil-works/pi-agent-core";
import { loadQuickJSWasm, type CodemodeSandboxOptions } from "@earendil-works/pi-codemode";
import { createHash, randomBytes } from "node:crypto";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { fenceAsData } from "../../../renderer/shared/agent-notices.js";
import { mcpServerOffersTools } from "../../../renderer/shared/mcp-exposure.js";
import {
  parseScheduledTaskPrecheck,
  parseScheduledTaskTrigger,
  SCHEDULED_TASK_TIME_LIMITS,
  SCHEDULED_TASK_TRIGGER_LIMITS,
  type ScheduledTaskCodemodeTestResult,
} from "../../../renderer/shared/scheduled-task-trigger.js";
import {
  createScheduledCodemodeBinding,
  runScheduledCodemodeCheck,
  scanScheduledCodemodeAst,
  testScheduledCodemodeCheck,
} from "../../../main/services/scheduled-codemode.js";
import {
  createBotRoutineExecutor,
  type BotRoutineExecutorPorts,
} from "../../../main/services/scheduled-bot-routines.js";
import type { BotDeliveryFunnel } from "../../../main/services/bot-delivery/funnel.js";
import { addProtectedAgentConfigRoots } from "../../../main/services/protected-agent-config-paths.js";
import {
  assertScheduledMcpServerBindings,
  scheduledMcpServerBinding,
} from "../../../main/services/schedule-mcp-binding.js";
import {
  createScheduleStore,
  nextScheduledRuns,
  normalizeStoredRun,
  RUNS_PER_TASK,
} from "../../../main/services/schedule-store-core.js";
import { SqliteScheduleRunLedger } from "../../../main/services/schedule-run-ledger.js";
import {
  SCHEDULE_TASKS_MAX_BYTES,
  SCHEDULE_TASKS_SCHEMA_VERSION,
  createScheduleTasksPersistenceAdapter,
  defaultScheduleTasksEnvelope,
  extractScheduleTasksVersion,
  isSafeScheduleTasksPayload,
  normalizeScheduleTasksEnvelope,
  type ScheduleTasksEnvelope,
} from "../../../main/services/schedule-store-envelope.js";
import { createScheduleServiceCore } from "../../../main/services/schedule-service-core.js";
import { scheduledTaskScriptName } from "../../../main/services/schedule-script-policy.js";
import {
  assertScheduledScriptBinding,
  bindScheduledScript,
  runBoundScheduledScript,
} from "../../../main/services/schedule-script.js";
import type {
  ScheduledRun,
  ScheduledTask,
  ScheduledTaskInput,
} from "../../../main/services/types.js";
import { remoteDaemonCommand } from "./daemon-control.ts";
import { cliHooksRoot } from "./hooks.ts";
import { createCliMcpPool, storeFor } from "./mcp.ts";
import { createCliModelRuntime } from "./providers.ts";
import { runScheduledInference } from "./scheduled-inference.ts";
import { JsonStore, acquireLease, readJsonAsync } from "./state.ts";
import { cliWorkspaceCodingTools } from "./workspace-coding-tools.ts";
import { accessForAsync, assertCliWorkspaceFolderPresent, workspaceStore } from "./workspaces.ts";

export interface CodemodeStateEntry {
  state?: unknown;
  runs: number;
  updatedAt: number;
  dayKey?: string;
  runsToday?: number;
  lastWakeAt?: number;
}

export type CodemodeStateMap = Record<string, CodemodeStateEntry>;

export const CODEMODE_STATE_SCHEMA_VERSION = 1 as const;
export const CODEMODE_STATE_MAX_BYTES = 4 * 1024 * 1024;

export interface CodemodeStateEnvelope {
  version: typeof CODEMODE_STATE_SCHEMA_VERSION;
  entries: CodemodeStateMap;
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

export function extractCodemodeStateVersion(value: unknown): number | null {
  if (!isPlainRecord(value)) return null;
  const version = value.version;
  return typeof version === "number" && Number.isSafeInteger(version) ? version : null;
}

export function isSafeCodemodeStatePayload(value: unknown): boolean {
  if (!isPlainRecord(value)) return false;
  if ("version" in value) {
    return value.version === CODEMODE_STATE_SCHEMA_VERSION && isPlainRecord(value.entries);
  }
  // Legacy unversioned CodemodeStateMap: every entry value must be a plain object.
  return Object.values(value).every((entry) => isPlainRecord(entry));
}

export function normalizeCodemodeStateEnvelope(value: unknown): CodemodeStateEnvelope {
  if (!isPlainRecord(value)) {
    return { version: CODEMODE_STATE_SCHEMA_VERSION, entries: {} };
  }
  if ("version" in value) {
    if (value.version === CODEMODE_STATE_SCHEMA_VERSION && isPlainRecord(value.entries)) {
      return {
        version: CODEMODE_STATE_SCHEMA_VERSION,
        entries: value.entries as CodemodeStateMap,
      };
    }
    return { version: CODEMODE_STATE_SCHEMA_VERSION, entries: {} };
  }
  const entries: CodemodeStateMap = {};
  for (const [taskId, entry] of Object.entries(value)) {
    if (isPlainRecord(entry)) {
      entries[taskId] = entry as unknown as CodemodeStateEntry;
    }
  }
  return { version: CODEMODE_STATE_SCHEMA_VERSION, entries };
}

export function createCliCodemodeStateStore(file: string): JsonStore<CodemodeStateEnvelope> {
  return new JsonStore<CodemodeStateEnvelope>(
    file,
    { version: CODEMODE_STATE_SCHEMA_VERSION, entries: {} },
    {
      maxBytes: CODEMODE_STATE_MAX_BYTES,
      preserveCorruptFile: true,
      normalize: normalizeCodemodeStateEnvelope,
      isSafe: isSafeCodemodeStatePayload,
      rejectCorruptWrite: true,
      rejectUnsafeWrite: true,
      lastGoodBackup: true,
      schemaVersion: CODEMODE_STATE_SCHEMA_VERSION,
      getSchemaVersion: extractCodemodeStateVersion,
      onFallbackIsolated: ({ primaryPath, isolatedPath, detectedVersion, supportedVersion }) => {
        process.stderr.write(
          `aiden: detected newer codemode state schema v${detectedVersion} at ${primaryPath} (supports v${supportedVersion}); isolating reads and writes to ${isolatedPath}\n`,
        );
      },
    },
  );
}

function isCodemodeStateEnvelope(value: unknown): value is CodemodeStateEnvelope {
  return (
    isPlainRecord(value) &&
    value.version === CODEMODE_STATE_SCHEMA_VERSION &&
    isPlainRecord(value.entries)
  );
}

export interface CliCodemodeWakeReservation {
  admitted: true;
  dayKey: string;
  now: number;
  nextRunsToday: number;
  prevDayKey?: string;
  prevRunsToday?: number;
  prevLastWakeAt?: number;
}

/**
 * Durable per-task codemode wake rate limiter backed by `schedule-codemode-state.json`.
 * Reserves the 5-minute gap and 48/day slot BEFORE delivery so a crash during or right
 * after delivery cannot admit duplicate wakes on restart; refunds only known failures.
 */
export function createCliCodemodeWakeLimiter(
  stateStore: JsonStore<CodemodeStateEnvelope> | JsonStore<CodemodeStateMap>,
) {
  const updateEntries = <R>(mutation: (entries: CodemodeStateMap) => R): Promise<R> =>
    (stateStore as JsonStore<CodemodeStateEnvelope | CodemodeStateMap>).update((draft) => {
      if (isCodemodeStateEnvelope(draft)) {
        return mutation(draft.entries);
      }
      return mutation(draft as CodemodeStateMap);
    });

  return {
    async reserve(
      taskId: string,
      now: number,
    ): Promise<{ admitted: false } | CliCodemodeWakeReservation> {
      const dayKey = localDayKey(now);
      return updateEntries((draft) => {
        const current = draft[taskId];
        const prevDayKey = current?.dayKey;
        const prevRunsToday = current?.runsToday;
        const prevLastWakeAt =
          typeof current?.lastWakeAt === "number" ? current.lastWakeAt : undefined;
        const currentRunsToday =
          prevDayKey === dayKey && typeof prevRunsToday === "number" ? prevRunsToday : 0;
        if (
          prevLastWakeAt !== undefined &&
          now - prevLastWakeAt < SCHEDULED_TASK_TRIGGER_LIMITS.minGapMs
        ) {
          return { admitted: false as const };
        }
        if (currentRunsToday >= SCHEDULED_TASK_TRIGGER_LIMITS.perDay) {
          return { admitted: false as const };
        }
        const nextRunsToday = currentRunsToday + 1;
        draft[taskId] = {
          ...(current ?? { runs: 0, updatedAt: now }),
          dayKey,
          runsToday: nextRunsToday,
          lastWakeAt: now,
        };
        return {
          admitted: true as const,
          dayKey,
          now,
          nextRunsToday,
          ...(prevDayKey !== undefined ? { prevDayKey } : {}),
          ...(prevRunsToday !== undefined ? { prevRunsToday } : {}),
          ...(prevLastWakeAt !== undefined ? { prevLastWakeAt } : {}),
        };
      });
    },

    async refund(taskId: string, reservation: CliCodemodeWakeReservation): Promise<void> {
      await updateEntries((draft) => {
        const current = draft[taskId];
        if (!current || current.lastWakeAt !== reservation.now) return;
        const next: CodemodeStateEntry = {
          ...("state" in current ? { state: current.state } : {}),
          runs: current.runs,
          updatedAt: current.updatedAt,
          ...(reservation.prevDayKey !== undefined ? { dayKey: reservation.prevDayKey } : {}),
          ...(reservation.prevRunsToday !== undefined
            ? { runsToday: reservation.prevRunsToday }
            : {}),
          ...(reservation.prevLastWakeAt !== undefined
            ? { lastWakeAt: reservation.prevLastWakeAt }
            : {}),
        };
        draft[taskId] = next;
      });
    },

    async commitState(
      taskId: string,
      outcome: { hasState: boolean; state?: unknown },
    ): Promise<void> {
      await updateEntries((draft) => {
        const current = draft[taskId];
        draft[taskId] = {
          ...(outcome.hasState
            ? { state: outcome.state }
            : current && "state" in current
              ? { state: current.state }
              : {}),
          runs: (current?.runs ?? 0) + 1,
          updatedAt: Date.now(),
          ...(current?.dayKey !== undefined ? { dayKey: current.dayKey } : {}),
          ...(current?.runsToday !== undefined ? { runsToday: current.runsToday } : {}),
          ...(current?.lastWakeAt !== undefined ? { lastWakeAt: current.lastWakeAt } : {}),
        };
      });
    },
  };
}

type CliSandboxOptions = Pick<CodemodeSandboxOptions, "workerUrl" | "wasm">;

let cachedCliSandboxOptions: CliSandboxOptions | undefined;

/**
 * Resolve the bundled CLI's QuickJS worker and wasm when running from `dist/app/cli.js`.
 * Outside the bundled CLI (e.g. direct `tsx` tests), return `{}` so pi-codemode resolves normally.
 */
function cliCodemodeSandboxOptions(): CliSandboxOptions {
  if (cachedCliSandboxOptions) return cachedCliSandboxOptions;
  const cliEntry = process.env.AIDEN_CLI_ENTRY;
  if (!cliEntry) {
    const empty: CliSandboxOptions = {};
    cachedCliSandboxOptions = empty;
    return empty;
  }
  const worker = join(dirname(cliEntry), "chunks", "codemode-worker.js");
  const resolved: CliSandboxOptions = {
    workerUrl: new URL(`data:text/javascript;base64,${readFileSync(worker).toString("base64")}`),
    wasm: loadQuickJSWasm(createRequire(import.meta.url).resolve("quickjs-wasi/quickjs.wasm")),
  };
  cachedCliSandboxOptions = resolved;
  return resolved;
}

function localDayKey(nowMs: number): string {
  return new Intl.DateTimeFormat("en-CA", {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
  }).format(new Date(nowMs));
}

export interface CliScheduleValidationResult {
  valid: boolean;
  approvedTools?: string[];
  digest?: string;
  error?: string;
}

const DESKTOP_ONLY_TRIGGER_ERROR =
  "Tasks that run when a page or script changes, from a link or from a connected app run in the desktop app only.";

const WATCH_FAILURES_TO_PAUSE = 3;

async function providerFingerprint(
  agentDir: string,
  providerId?: string,
  modelId?: string,
): Promise<string> {
  if (!providerId || !modelId)
    throw new Error("Select an explicit provider and model for unattended inference.");
  const runtime = await createCliModelRuntime(agentDir);
  const model = runtime.getModel(providerId, modelId);
  if (!model)
    throw new Error("The scheduled model is unavailable. Review the task's provider selection.");
  return createHash("sha256")
    .update(
      JSON.stringify({
        providerId,
        modelId,
        api: model.api,
        baseUrl: model.baseUrl,
        headers: model.headers ?? {},
      }),
    )
    .digest("hex");
}

function isCodemodeWatchTrigger(trigger: ScheduledTask["trigger"]): trigger is Extract<
  NonNullable<ScheduledTask["trigger"]>,
  { kind: "watch" }
> & {
  source: { type: "codemode"; code: string; args?: unknown };
} {
  return trigger?.kind === "watch" && trigger.source.type === "codemode";
}

function codemodeWatchIntervalMs(
  trigger: Extract<NonNullable<ScheduledTask["trigger"]>, { kind: "watch" }>,
): number {
  return trigger.everySeconds !== undefined
    ? trigger.everySeconds * 1_000
    : trigger.everyMinutes * 60_000;
}

function extractTaskCodemodeSource(
  task: ScheduledTask,
): { code: string; args?: unknown; binding?: ScheduledTask["codemodeBinding"] } | undefined {
  if (isCodemodeWatchTrigger(task.trigger)) {
    return {
      code: task.trigger.source.code,
      args: task.trigger.source.args,
      binding: task.codemodeBinding,
    };
  }
  if (task.trigger?.kind === "mcp_event" && task.trigger.code) {
    return {
      code: task.trigger.code,
      args: task.trigger.args,
      binding: task.codemodeBinding,
    };
  }
  if (task.precheck) {
    return {
      code: task.precheck.code,
      args: task.precheck.args,
      binding: task.precheckBinding,
    };
  }
  return undefined;
}

async function executeCodemodeTool(
  tools: readonly AgentTool[],
  name: string,
  args: unknown,
  signal: AbortSignal,
): Promise<AgentToolCallOutcome> {
  const tool = tools.find((entry) => entry.name === name);
  const callId = `codemode_${randomBytes(8).toString("hex")}`;
  const safeArgs =
    args && typeof args === "object" && !Array.isArray(args)
      ? (args as AgentToolCallOutcome["toolCall"]["arguments"])
      : ({} as AgentToolCallOutcome["toolCall"]["arguments"]);
  const toolCall: AgentToolCallOutcome["toolCall"] = {
    type: "toolCall",
    id: callId,
    name,
    arguments: safeArgs,
  };
  if (!tool) {
    return {
      toolCall,
      result: {
        content: [{ type: "text", text: `Tool "${name}" is not available.` }],
        details: null,
        isError: true,
      },
      isError: true,
    };
  }
  const startedAt = Date.now();
  try {
    const prepared = tool.prepareArguments ? tool.prepareArguments(safeArgs) : safeArgs;
    const result = await tool.execute(callId, prepared, signal);
    return {
      toolCall,
      result,
      isError: result.isError === true,
      durationMs: Math.max(0, Date.now() - startedAt),
    };
  } catch (error) {
    return {
      toolCall,
      result: {
        content: [{ type: "text", text: error instanceof Error ? error.message : String(error) }],
        details: null,
        isError: true,
      },
      isError: true,
      durationMs: Math.max(0, Date.now() - startedAt),
    };
  }
}

async function withCodemodeTools<T>(
  agentDir: string,
  task: Pick<ScheduledTask, "workspaceId" | "mcpServerIds" | "mcpServerBindings">,
  options: { strictLive: boolean; signal?: AbortSignal },
  run: (tools: AgentTool[]) => Promise<T>,
): Promise<T> {
  const pool = createCliMcpPool(agentDir);
  try {
    const tools: AgentTool[] = [];
    if (task.workspaceId) {
      const workspace = (await workspaceStore(agentDir).load()).find(
        (entry) => entry.id === task.workspaceId,
      );
      if (!workspace) {
        throw new Error("Register and select a workspace before running a schedule.");
      }
      await assertCliWorkspaceFolderPresent(workspace, "scheduled");
      const currentAccess = await accessForAsync(agentDir, workspace.folderPath);
      if (options.strictLive) {
        if (workspace.access !== "full" || currentAccess !== "full") {
          throw new Error("Unattended work requires the workspace's explicit full access tier.");
        }
      } else if (workspace.access === "none" || currentAccess === "none") {
        throw new Error("This workspace has No Access enabled.");
      }
      tools.push(...cliWorkspaceCodingTools(workspace.folderPath, true));
    }
    const mcpServerIds = task.mcpServerIds ?? [];
    if (mcpServerIds.length > 0) {
      const servers = await pool.listServers();
      const selected = mcpServerIds.map((id) => {
        const server = servers.find(
          (item) =>
            item.enabled &&
            mcpServerOffersTools(item) &&
            item.id === id &&
            (!item.allowedWorkspaceIds?.length ||
              (task.workspaceId !== undefined &&
                item.allowedWorkspaceIds.includes(task.workspaceId))),
        );
        if (!server) throw new Error("An approved scheduled MCP connection is unavailable.");
        return server;
      });
      if (options.strictLive) {
        assertScheduledMcpServerBindings(selected, task.mcpServerBindings ?? []);
      }
      const mcpTools = (
        await Promise.all(selected.map((server) => pool.agentTools(server, options.signal)))
      ).flat();
      tools.push(...mcpTools);
    }
    return await run(tools);
  } finally {
    await pool.close();
  }
}

function validateCliTaskFile(filePath: string): CliScheduleValidationResult {
  let raw: unknown;
  try {
    raw = JSON.parse(readFileSync(filePath, "utf8"));
  } catch (error) {
    return { valid: false, error: error instanceof Error ? error.message : String(error) };
  }
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return { valid: false, error: "Task file must contain a JSON object." };
  }
  const input = raw as Record<string, unknown>;
  try {
    const now = Date.now();
    const hasTrigger = input.trigger !== undefined && input.trigger !== null;
    const hasPrecheck = input.precheck !== undefined && input.precheck !== null;
    const hasRunAt = input.runAt !== undefined && input.runAt !== null;
    const hasExpiresAt = input.expiresAt !== undefined && input.expiresAt !== null;

    if (input.mode !== undefined && input.mode !== "llm" && input.mode !== "script") {
      return { valid: false, error: 'Task mode must be "llm" or "script".' };
    }
    if (hasRunAt) {
      if (typeof input.runAt !== "number" || !Number.isSafeInteger(input.runAt)) {
        return { valid: false, error: "runAt must be a finite epoch-millisecond integer." };
      }
      if (hasTrigger) {
        return { valid: false, error: "runAt cannot be combined with a trigger." };
      }
      if (input.enabled !== false && input.runAt <= now) {
        return { valid: false, error: "runAt must be in the future." };
      }
      if (input.runAt > now + SCHEDULED_TASK_TIME_LIMITS.maxHorizonMs) {
        return { valid: false, error: "runAt cannot be more than one year ahead." };
      }
    }
    if (hasExpiresAt) {
      if (typeof input.expiresAt !== "number" || !Number.isSafeInteger(input.expiresAt)) {
        return { valid: false, error: "expiresAt must be a finite epoch-millisecond integer." };
      }
      if (input.enabled !== false && input.expiresAt <= now) {
        return { valid: false, error: "expiresAt must be in the future." };
      }
      if (input.expiresAt > now + SCHEDULED_TASK_TIME_LIMITS.maxHorizonMs) {
        return { valid: false, error: "expiresAt cannot be more than one year ahead." };
      }
      if (hasRunAt && input.expiresAt < (input.runAt as number)) {
        return { valid: false, error: "expiresAt must be at or after runAt." };
      }
    }

    let approvedTools: string[] | undefined;
    let digest: string | undefined;

    if (hasTrigger) {
      const trigger = parseScheduledTaskTrigger(input.trigger);
      if (!isCodemodeWatchTrigger(trigger)) {
        return { valid: false, error: DESKTOP_ONLY_TRIGGER_ERROR };
      }
      if (input.mode !== undefined && input.mode !== "llm") {
        return { valid: false, error: "Codemode watches require Ask Aiden (llm) mode." };
      }
      if (trigger.everySeconds !== undefined && trigger.everySeconds < 60 && !hasExpiresAt) {
        return {
          valid: false,
          error: "Sub-minute codemode watches require an expiration time (expiresAt).",
        };
      }
      const scan = scanScheduledCodemodeAst(trigger.source.code);
      if (!scan.ok) {
        return { valid: false, error: scan.error };
      }
      approvedTools = scan.tools;
      digest = scan.digest;
    }

    if (hasPrecheck) {
      if (hasTrigger) {
        return { valid: false, error: "Pre-checks cannot be combined with a trigger." };
      }
      if (input.mode !== undefined && input.mode !== "llm") {
        return { valid: false, error: "Pre-checks require Ask Aiden (llm) mode." };
      }
      const precheck = parseScheduledTaskPrecheck(input.precheck);
      const scan = scanScheduledCodemodeAst(precheck.code);
      if (!scan.ok) {
        return { valid: false, error: scan.error };
      }
      approvedTools = scan.tools;
      digest = scan.digest;
    }

    if (!hasTrigger && !hasRunAt) {
      if (typeof input.cron !== "string" || !input.cron.trim()) {
        return { valid: false, error: "Provide a cron expression, runAt timestamp, or trigger." };
      }
      const timezone =
        typeof input.timezone === "string" && input.timezone.trim()
          ? input.timezone.trim()
          : Intl.DateTimeFormat().resolvedOptions().timeZone;
      nextScheduledRuns(input.cron.trim(), timezone, 1);
    }

    return {
      valid: true,
      ...(approvedTools !== undefined ? { approvedTools } : {}),
      ...(digest !== undefined ? { digest } : {}),
    };
  } catch (error) {
    return { valid: false, error: error instanceof Error ? error.message : String(error) };
  }
}

const SCHEDULE_USAGE =
  "Usage: schedule list|status | save <json-file> | validate <json-file> | preview <cron> [timezone] | runs|notifications [since-ms]|test|run|pause|resume|remove <id>";

export function createCliScheduler(agentDir: string) {
  addProtectedAgentConfigRoots([cliHooksRoot(agentDir)]);
  const persistence = new JsonStore<ScheduleTasksEnvelope>(
    join(agentDir, "schedules.json"),
    defaultScheduleTasksEnvelope(),
    {
      maxBytes: SCHEDULE_TASKS_MAX_BYTES,
      preserveCorruptFile: true,
      normalize: normalizeScheduleTasksEnvelope,
      isSafe: isSafeScheduleTasksPayload,
      rejectCorruptWrite: true,
      rejectUnsafeWrite: true,
      lastGoodBackup: true,
      schemaVersion: SCHEDULE_TASKS_SCHEMA_VERSION,
      getSchemaVersion: extractScheduleTasksVersion,
      onFallbackIsolated: ({ primaryPath, isolatedPath, detectedVersion, supportedVersion }) => {
        process.stderr.write(
          `aiden: detected newer schedules schema v${detectedVersion} at ${primaryPath} (supports v${supportedVersion}); isolating reads and writes to ${isolatedPath}\n`,
        );
      },
    },
  );
  const codemodeStateStore = createCliCodemodeStateStore(
    join(agentDir, "schedule-codemode-state.json"),
  );
  const tasks = createScheduleTasksPersistenceAdapter(persistence);
  const runLedger = new SqliteScheduleRunLedger({
    root: () => agentDir,
    normalizeRun: normalizeStoredRun,
    runsPerTask: RUNS_PER_TASK,
    onWarning: (message, error) =>
      process.stderr.write(`aiden: ${message}${error ? ` (${String(error)})` : ""}\n`),
  });
  const store = createScheduleStore(tasks, runLedger, Date.now, undefined, (message, error) =>
    process.stderr.write(`aiden: ${message} (${String(error)})\n`),
  );
  const active = new Map<string, AbortController>();
  let botPorts: BotRoutineExecutorPorts | undefined;
  let botDeliver: BotDeliveryFunnel["deliver"] | undefined;
  let onBotRoutineRemoved: ((botId: string, routineId: string) => Promise<void>) | undefined;
  const routineExecutor = createBotRoutineExecutor({
    store,
    ports: () => {
      if (!botPorts) throw new Error("Durable Bot routines are not available on this computer.");
      return botPorts;
    },
    deliver: async (input) => (botDeliver ? botDeliver(input) : "suppressed"),
    broadcast: () => {},
    onRecordRunError: (taskId, error) =>
      process.stderr.write(
        `aiden: failed to record Bot routine run for task ${taskId}: ${String(error)}\n`,
      ),
  });

  const wakeLimiter = createCliCodemodeWakeLimiter(codemodeStateStore);

  async function persistCodemodeState(
    taskId: string,
    outcome: { hasState: boolean; state?: unknown },
  ): Promise<void> {
    await wakeLimiter.commitState(taskId, outcome);
  }

  async function markTaskCompleted(taskId: string, reason?: string): Promise<void> {
    const maybeComplete = (
      baseService as typeof baseService & {
        completeTask?: (id: string, reason?: string) => Promise<void>;
      }
    ).completeTask;
    if (maybeComplete) {
      await maybeComplete(taskId, reason);
      return;
    }
    await baseService.pause(taskId);
  }

  const baseService = createScheduleServiceCore({
    store,
    globallyEnabled: async () =>
      (await readJsonAsync<{ scheduledTasksEnabled?: boolean }>(join(agentDir, "aiden.json"), {}))
        .scheduledTasksEnabled !== false,
    broadcast: () => {},
    warn: (message) => process.stderr.write(message + "\n"),
    error: (message, error) => process.stderr.write(`${message} ${String(error)}\n`),
    // Resume rechecks the reviewed script's root, file and workspace identities; a replaced file stays paused.
    async verifyScriptBinding(task) {
      const workspace = (await workspaceStore(agentDir).load()).find(
        (entry) => entry.id === task.workspaceId,
      );
      await assertScheduledScriptBinding(
        task.scriptBinding,
        workspace?.folderPath ?? null,
        scheduledTaskScriptName(task),
      );
    },
    execution: {
      cancel(id) {
        const controller = active.get(id);
        controller?.abort();
        return !!controller;
      },
      cancelAll() {
        for (const controller of active.values()) controller.abort();
      },
      async run(task, runId, trigger): Promise<ScheduledRun> {
        const startedAt = Date.now();
        const controller = new AbortController();
        active.set(task.id, controller);
        let output = "",
          error: string | undefined;
        let completeAfterRun = false;
        let pendingPrecheckState: { hasState: boolean; state?: unknown } | undefined;
        try {
          if (task.botId)
            return await routineExecutor.run(task, { runId, trigger, signal: controller.signal });
          const workspace = (await workspaceStore(agentDir).load()).find(
            (entry) => entry.id === task.workspaceId,
          );
          if (!workspace)
            throw new Error("Register and select a workspace before running a schedule.");
          await assertCliWorkspaceFolderPresent(workspace, "scheduled");
          // The presence check skips No Access workspaces, so refuse a persisted tier other than full before
          // `accessForAsync` resolves a folder that may be gone and would surface its path in a raw ENOENT.
          if (
            workspace.access !== "full" ||
            (await accessForAsync(agentDir, workspace.folderPath)) !== "full"
          )
            throw new Error("Unattended work requires the workspace's explicit full access tier.");
          if (task.mode === "script") {
            if (task.permission !== "full")
              throw new Error("Script schedules require explicit full permission.");
            await assertScheduledScriptBinding(
              task.scriptBinding,
              workspace.folderPath,
              task.script,
            );
            const result = await runBoundScheduledScript(task.scriptBinding, {
              cwd: workspace.folderPath,
              signal: controller.signal,
            });
            if (
              result.exitCode !== 0 ||
              result.timedOut ||
              result.aborted ||
              result.outputLimitExceeded
            )
              throw new Error(
                `Scheduled script failed: ${result.stderr || "cancelled, timed out, or exceeded output budget"}`,
              );
            output = result.stdout;
          } else {
            let effectivePrompt = task.prompt ?? "";
            if (task.precheck) {
              const savedEntry = (await codemodeStateStore.load()).entries[task.id];
              const outcome = await withCodemodeTools(
                agentDir,
                task,
                { strictLive: true, signal: controller.signal },
                (tools) =>
                  runScheduledCodemodeCheck({
                    code: task.precheck!.code,
                    binding: task.precheckBinding,
                    args: task.precheck!.args,
                    state: savedEntry?.state,
                    now: Date.now(),
                    runs: savedEntry?.runs ?? 0,
                    tools,
                    executeTool: (name, args, signal) =>
                      executeCodemodeTool(tools, name, args, signal),
                    signal: controller.signal,
                    ...cliCodemodeSandboxOptions(),
                  }),
              );
              if (!outcome.ok) {
                return store.recordRun({
                  taskId: task.id,
                  startedAt,
                  finishedAt: Date.now(),
                  result: outcome.unavailable ? "skipped" : "error",
                  output: outcome.unavailable ? outcome.error : "",
                  error: outcome.error,
                  ...(trigger?.kind === "manual" ? { byHand: true as const } : {}),
                });
              }
              if (!outcome.woke) {
                await persistCodemodeState(task.id, outcome);
                if (outcome.done) await markTaskCompleted(task.id, "done");
                return store.recordRun({
                  taskId: task.id,
                  startedAt,
                  finishedAt: Date.now(),
                  result: "silent",
                  reason: "precheck_silent",
                  output: "",
                  ...(trigger?.kind === "manual" ? { byHand: true as const } : {}),
                });
              }
              pendingPrecheckState = outcome;
              effectivePrompt = [
                effectivePrompt,
                fenceAsData("Pre-check output", outcome.wakePrompt!),
              ]
                .filter(Boolean)
                .join("\n\n");
              completeAfterRun = outcome.done;
            } else if (trigger?.kind === "event" && trigger.payload) {
              effectivePrompt = [effectivePrompt, fenceAsData("Trigger event", trigger.payload)]
                .filter(Boolean)
                .join("\n\n");
            }
            if (
              !task.providerFingerprint ||
              (await providerFingerprint(agentDir, task.providerId, task.model)) !==
                task.providerFingerprint
            )
              throw new Error(
                "The scheduled provider connection changed. Save the task again to approve its current connection.",
              );
            output = await runScheduledInference(
              agentDir,
              workspace.folderPath,
              { ...task, prompt: effectivePrompt },
              controller.signal,
              async () => {
                const current = (await workspaceStore(agentDir).load()).find(
                  (entry) => entry.id === workspace.id,
                );
                if (
                  current?.folderPath !== workspace.folderPath ||
                  (await accessForAsync(agentDir, workspace.folderPath)) !== "full" ||
                  (await providerFingerprint(agentDir, task.providerId, task.model)) !==
                    task.providerFingerprint
                )
                  throw new Error("The scheduled workspace or provider authority changed.");
              },
            );
          }
        } catch (cause) {
          error = cause instanceof Error ? cause.message : String(cause);
        } finally {
          active.delete(task.id);
        }
        const runInput: Omit<ScheduledRun, "id"> = {
          taskId: task.id,
          startedAt,
          finishedAt: Date.now(),
          result: error ? "error" : "success",
          output,
          error,
          // A run started by hand never counts toward pausing the task.
          ...(trigger?.kind === "manual" ? { byHand: true as const } : {}),
        };
        let recorded: ScheduledRun;
        try {
          recorded = await store.recordRun(runInput);
        } catch (recordError) {
          process.stderr.write(
            `aiden: failed to record scheduled run for task ${task.id}: ${String(recordError)}\n`,
          );
          recorded = { ...runInput, id: `unrecorded-${task.id}-${startedAt}` };
        }
        if (!error) {
          if (pendingPrecheckState) {
            await persistCodemodeState(task.id, pendingPrecheckState).catch(() => {});
          }
          if (completeAfterRun) {
            await markTaskCompleted(task.id, "done").catch(() => {});
          }
        }
        return recorded;
      },
    },
  });

  interface WatchEntry {
    intervalMs: number;
    timer?: ReturnType<typeof setTimeout>;
    controller?: AbortController;
    inFlight?: Promise<void>;
    failures: number;
    dayKey: string;
    runsToday: number;
    lastWakeAt?: number;
  }

  let watchesRunning = false;
  const watchEntries = new Map<string, WatchEntry>();

  function clearWatchTimer(entry: WatchEntry): void {
    if (entry.timer) {
      clearTimeout(entry.timer);
      entry.timer = undefined;
    }
  }

  function armWatch(taskId: string, entry: WatchEntry): void {
    clearWatchTimer(entry);
    if (!watchesRunning || !baseService.isActive()) return;
    const timer = setTimeout(() => {
      entry.timer = undefined;
      void tickWatch(taskId, entry);
    }, entry.intervalMs);
    timer.unref?.();
    entry.timer = timer;
  }

  async function tickWatch(taskId: string, entry: WatchEntry): Promise<void> {
    if (!watchesRunning || !baseService.isActive() || entry.inFlight) return;
    const controller = new AbortController();
    entry.controller = controller;
    const work = (async () => {
      try {
        const task = await store.get(taskId);
        const trigger = task?.trigger;
        if (!task || !task.enabled || !isCodemodeWatchTrigger(trigger)) {
          watchEntries.delete(taskId);
          return;
        }
        const now = Date.now();
        if (task.expiresAt !== undefined && now >= task.expiresAt) {
          await store
            .recordRun({
              taskId: task.id,
              startedAt: now,
              finishedAt: now,
              result: "skipped",
              reason: "expired",
              output: "Skipped: this task reached its expiration time.",
            })
            .catch((recordError: unknown) =>
              process.stderr.write(
                `aiden: failed to record expired run for task ${task.id}: ${String(recordError)}\n`,
              ),
            );
          await markTaskCompleted(task.id, "expired");
          watchEntries.delete(taskId);
          return;
        }
        const savedEntry = (await codemodeStateStore.load()).entries[task.id];
        const outcome = await withCodemodeTools(
          agentDir,
          task,
          { strictLive: true, signal: controller.signal },
          (tools) =>
            runScheduledCodemodeCheck({
              code: trigger.source.code,
              binding: task.codemodeBinding,
              args: trigger.source.args,
              state: savedEntry?.state,
              now,
              runs: savedEntry?.runs ?? 0,
              tools,
              executeTool: (name, args, signal) => executeCodemodeTool(tools, name, args, signal),
              signal: controller.signal,
              ...cliCodemodeSandboxOptions(),
            }),
        );
        if (!watchesRunning || controller.signal.aborted) return;
        if (!outcome.ok) {
          if (outcome.unavailable) {
            process.stderr.write(`aiden: codemode watch ${task.id} skipped: ${outcome.error}\n`);
            return;
          }
          entry.failures += 1;
          await store
            .recordRun({
              taskId: task.id,
              startedAt: now,
              finishedAt: Date.now(),
              result: "error",
              output: "",
              error: outcome.error,
            })
            .catch((recordError: unknown) =>
              process.stderr.write(
                `aiden: failed to record watch error for task ${task.id}: ${String(recordError)}\n`,
              ),
            );
          if (entry.failures >= WATCH_FAILURES_TO_PAUSE) {
            await baseService.pause(task.id).catch(() => {});
            watchEntries.delete(taskId);
          }
          return;
        }
        entry.failures = 0;
        if (!outcome.woke) {
          await persistCodemodeState(task.id, outcome);
          if (outcome.done) {
            await markTaskCompleted(task.id, "done");
            watchEntries.delete(taskId);
          }
          return;
        }
        const reservation = await wakeLimiter.reserve(task.id, now);
        if (!reservation.admitted) return;
        entry.dayKey = reservation.dayKey;
        entry.runsToday = reservation.nextRunsToday;
        entry.lastWakeAt = reservation.now;

        const restoreEntry = () => {
          entry.dayKey = reservation.prevDayKey ?? localDayKey(now);
          entry.runsToday =
            reservation.prevDayKey === entry.dayKey && typeof reservation.prevRunsToday === "number"
              ? reservation.prevRunsToday
              : 0;
          entry.lastWakeAt = reservation.prevLastWakeAt;
        };

        const eventId = `watch_${randomBytes(12).toString("base64url")}`;
        const runId = `run_${randomBytes(16).toString("base64url")}`;
        let delivered = false;
        try {
          const run = await baseService.runEvent(
            task.id,
            {
              kind: "event",
              eventId,
              source: "watch",
              payload: outcome.wakePrompt!,
            },
            runId,
          );
          delivered = run.result === "success" || run.result === "silent";
        } catch (error) {
          restoreEntry();
          await wakeLimiter.refund(task.id, reservation).catch(() => {});
          throw error;
        }
        if (!delivered) {
          restoreEntry();
          await wakeLimiter.refund(task.id, reservation).catch(() => {});
          return;
        }
        await persistCodemodeState(task.id, outcome);
        if (outcome.done) {
          await markTaskCompleted(task.id, "done");
          watchEntries.delete(taskId);
        }
      } catch (error) {
        if (!controller.signal.aborted) {
          process.stderr.write(`aiden: codemode watch ${taskId} failed: ${String(error)}\n`);
        }
      } finally {
        if (entry.controller === controller) entry.controller = undefined;
        entry.inFlight = undefined;
        if (watchesRunning && watchEntries.get(taskId) === entry) {
          const latest = await store.get(taskId).catch(() => undefined);
          if (latest?.enabled && isCodemodeWatchTrigger(latest.trigger)) {
            entry.intervalMs = codemodeWatchIntervalMs(latest.trigger);
            armWatch(taskId, entry);
          } else {
            watchEntries.delete(taskId);
          }
        }
      }
    })();
    entry.inFlight = work;
    await work;
  }

  async function syncCodemodeWatches(): Promise<void> {
    if (!watchesRunning || !baseService.isActive()) {
      for (const entry of watchEntries.values()) {
        clearWatchTimer(entry);
        entry.controller?.abort();
      }
      watchEntries.clear();
      return;
    }
    const allTasks = await store.list();
    const persistedCodemode = await codemodeStateStore
      .load()
      .then((envelope) => envelope.entries)
      .catch(() => ({}) as CodemodeStateMap);
    const activeIds = new Set<string>();
    const now = Date.now();
    const todayKey = localDayKey(now);
    for (const task of allTasks) {
      if (!task.enabled || !isCodemodeWatchTrigger(task.trigger)) continue;
      if (task.expiresAt !== undefined && now >= task.expiresAt) {
        await store
          .recordRun({
            taskId: task.id,
            startedAt: now,
            finishedAt: now,
            result: "skipped",
            reason: "expired",
            output: "Skipped: this task reached its expiration time.",
          })
          .catch((recordError: unknown) =>
            process.stderr.write(
              `aiden: failed to record expired run for task ${task.id}: ${String(recordError)}\n`,
            ),
          );
        await markTaskCompleted(task.id, "expired").catch(() => {});
        continue;
      }
      activeIds.add(task.id);
      const intervalMs = codemodeWatchIntervalMs(task.trigger);
      const existing = watchEntries.get(task.id);
      if (!existing) {
        const saved = persistedCodemode[task.id];
        const hydratedRunsToday =
          saved?.dayKey === todayKey && typeof saved.runsToday === "number" ? saved.runsToday : 0;
        const entry: WatchEntry = {
          intervalMs,
          failures: 0,
          dayKey: todayKey,
          runsToday: hydratedRunsToday,
          ...(typeof saved?.lastWakeAt === "number" ? { lastWakeAt: saved.lastWakeAt } : {}),
        };
        watchEntries.set(task.id, entry);
        armWatch(task.id, entry);
      } else if (existing.intervalMs !== intervalMs) {
        existing.intervalMs = intervalMs;
        if (!existing.inFlight) armWatch(task.id, existing);
      }
    }
    for (const [id, entry] of watchEntries) {
      if (!activeIds.has(id)) {
        clearWatchTimer(entry);
        entry.controller?.abort();
        watchEntries.delete(id);
      }
    }
  }

  async function stopCodemodeWatches(): Promise<void> {
    watchesRunning = false;
    const inflight: Promise<void>[] = [];
    for (const entry of watchEntries.values()) {
      clearWatchTimer(entry);
      entry.controller?.abort();
      if (entry.inFlight) inflight.push(entry.inFlight);
    }
    watchEntries.clear();
    if (inflight.length > 0) await Promise.allSettled(inflight);
  }

  async function testTaskCodemode(taskId: string): Promise<ScheduledTaskCodemodeTestResult> {
    const task = await store.get(taskId);
    if (!task) throw new Error(`Scheduled task ${taskId} not found.`);
    const source = extractTaskCodemodeSource(task);
    if (!source) {
      throw new Error("This scheduled task does not have a codemode check or pre-check.");
    }
    const savedEntry = (await codemodeStateStore.load()).entries[task.id];
    return withCodemodeTools(agentDir, task, { strictLive: false }, (tools) =>
      testScheduledCodemodeCheck({
        code: source.code,
        args: source.args,
        state: savedEntry?.state,
        now: Date.now(),
        runs: savedEntry?.runs ?? 0,
        tools,
        executeTool: (name, args, signal) => executeCodemodeTool(tools, name, args, signal),
        ...cliCodemodeSandboxOptions(),
      }),
    );
  }

  async function saveInput(
    input: ScheduledTaskInput,
    options?: { expectedUpdatedAt?: number; signal?: AbortSignal; bindFromDisk?: boolean },
  ) {
    input = structuredClone(input);
    const now = Date.now();
    if (input.trigger !== undefined && input.trigger !== null) {
      const trigger = parseScheduledTaskTrigger(input.trigger);
      // The server runs zero-token codemode watches; desktop-only url, script, link and connector triggers stay refused.
      if (!isCodemodeWatchTrigger(trigger)) {
        throw new Error(DESKTOP_ONLY_TRIGGER_ERROR);
      }
      if (input.mode !== "llm") {
        throw new Error("Codemode watches require Ask Aiden (llm) mode.");
      }
      if (
        trigger.everySeconds !== undefined &&
        trigger.everySeconds < 60 &&
        (input.expiresAt === undefined || input.expiresAt === null)
      ) {
        throw new Error("Sub-minute codemode watches require an expiration time (expiresAt).");
      }
      input.trigger = trigger;
      input.codemodeBinding = createScheduledCodemodeBinding(trigger.source.code, now);
    } else if (input.trigger === null) {
      delete input.codemodeBinding;
    }

    if (input.precheck !== undefined && input.precheck !== null) {
      if (input.mode !== "llm") {
        throw new Error("Pre-checks require Ask Aiden (llm) mode.");
      }
      if (input.trigger !== undefined && input.trigger !== null) {
        throw new Error("Pre-checks cannot be combined with a trigger.");
      }
      const precheck = parseScheduledTaskPrecheck(input.precheck);
      input.precheck = precheck;
      input.precheckBinding = createScheduledCodemodeBinding(precheck.code, now);
    } else if (input.precheck === null) {
      delete input.precheckBinding;
    }

    if (input.runAt !== undefined && input.runAt !== null) {
      if (typeof input.runAt !== "number" || !Number.isSafeInteger(input.runAt)) {
        throw new Error("runAt must be a finite epoch-millisecond integer.");
      }
      if (input.trigger !== undefined && input.trigger !== null) {
        throw new Error("runAt cannot be combined with a trigger.");
      }
      if (input.runAt > now + SCHEDULED_TASK_TIME_LIMITS.maxHorizonMs) {
        throw new Error("runAt cannot be more than one year ahead.");
      }
    }

    if (input.expiresAt !== undefined && input.expiresAt !== null) {
      if (typeof input.expiresAt !== "number" || !Number.isSafeInteger(input.expiresAt)) {
        throw new Error("expiresAt must be a finite epoch-millisecond integer.");
      }
      if (input.expiresAt > now + SCHEDULED_TASK_TIME_LIMITS.maxHorizonMs) {
        throw new Error("expiresAt cannot be more than one year ahead.");
      }
      if (input.runAt !== undefined && input.runAt !== null && input.expiresAt < input.runAt) {
        throw new Error("expiresAt must be at or after runAt.");
      }
    }

    if (input.botId) return baseService.save(input, options);
    if (input.mode === "script") {
      if (input.permission !== "full")
        throw new Error("Script schedules require explicit full permission.");
      const workspace = (await workspaceStore(agentDir).load()).find(
        (entry) => entry.id === input.workspaceId,
      );
      if (
        !workspace ||
        workspace.access !== "full" ||
        (await accessForAsync(agentDir, workspace.folderPath)) !== "full"
      ) {
        throw new Error("Script tasks require a registered workspace with Full access.");
      }
      if (options?.bindFromDisk) {
        input.scriptBinding = await bindScheduledScript({
          script: input.script ?? "",
          workspaceRoot: workspace.folderPath,
        });
      } else {
        await assertScheduledScriptBinding(input.scriptBinding, workspace.folderPath, input.script);
      }
    }
    const servers = await storeFor(agentDir).load();
    input.mcpServerBindings = (input.mcpServerIds ?? []).map((id) => {
      const server = servers.find((item) => item.id === id && item.enabled);
      if (!server) throw new Error("Choose an enabled scheduled MCP connection.");
      return scheduledMcpServerBinding(server);
    });
    if (input.mode === "llm" && input.providerId && input.model)
      input.providerFingerprint = await providerFingerprint(
        agentDir,
        input.providerId,
        input.model,
      );
    else {
      delete input.providerFingerprint;
      if (input.mode === "llm" && input.enabled !== false)
        throw new Error("Enabled LLM schedules require an explicit provider and model.");
    }
    const saved = await baseService.save(input, options);
    await syncCodemodeWatches();
    return saved;
  }

  const service = {
    ...baseService,
    async start() {
      await baseService.start();
      watchesRunning = true;
      await syncCodemodeWatches();
    },
    stop() {
      watchesRunning = false;
      for (const entry of watchEntries.values()) {
        clearWatchTimer(entry);
        entry.controller?.abort();
      }
      watchEntries.clear();
      baseService.stop();
    },
    async stopAndSettle() {
      await stopCodemodeWatches();
      await baseService.stopAndSettle();
      runLedger.close();
    },
    save: saveInput,
    async pause(...args: Parameters<typeof baseService.pause>) {
      const paused = await baseService.pause(...args);
      await syncCodemodeWatches();
      return paused;
    },
    async resume(...args: Parameters<typeof baseService.resume>) {
      const resumed = await baseService.resume(...args);
      await syncCodemodeWatches();
      return resumed;
    },
    async remove(...args: Parameters<typeof baseService.remove>) {
      const [id] = args;
      const existing = await store.get(id).catch(() => undefined);
      await baseService.remove(...args);
      if (existing?.botId && onBotRoutineRemoved) {
        await onBotRoutineRemoved(existing.botId, id).catch(() => undefined);
      }
      await codemodeStateStore.update((draft) => {
        delete draft.entries[id];
      });
      await syncCodemodeWatches();
    },
    async setGlobalEnabled(enabled: boolean) {
      await baseService.setGlobalEnabled(enabled);
      await syncCodemodeWatches();
    },
    async cancelWorkspace(workspaceId: string) {
      await baseService.cancelWorkspace(workspaceId);
      await syncCodemodeWatches();
    },
    async resumeWorkspace(workspaceId: string) {
      await baseService.resumeWorkspace(workspaceId);
      await syncCodemodeWatches();
    },
  };

  async function command(args: string[]): Promise<unknown> {
    const [action = "list", value, timezone] = args;
    // Only `preview` takes a third argument; extra words are a mistake, not something to ignore.
    const maxArgs = action === "preview" ? 3 : action === "list" || action === "status" ? 1 : 2;
    if (args.length > maxArgs) throw new Error(SCHEDULE_USAGE);
    switch (action) {
      case "list":
        return store.list();
      case "status": {
        const now = Date.now();
        const tasks = (await store.list()).filter(
          (task) => task.enabled || task.pendingRoutineFires?.length,
        );
        const nextRunAt = tasks
          .flatMap((task) => (task.enabled && task.nextRunAt !== undefined ? [task.nextRunAt] : []))
          .sort((a, b) => a - b)[0];
        return {
          checkedAt: now,
          nextRunAt: nextRunAt ?? null,
          overdueTaskIds: tasks
            .filter(
              (task) =>
                task.enabled && task.nextRunAt !== undefined && task.nextRunAt < now - 15 * 60_000,
            )
            .map((task) => task.id),
          pendingRoutineFires: tasks.reduce(
            (count, task) => count + (task.pendingRoutineFires?.length ?? 0),
            0,
          ),
        };
      }
      case "runs":
        if (!value) throw new Error("Provide a task id.");
        return store.runs(value);
      case "notifications": {
        const since = value === undefined ? undefined : Number(value);
        if (
          value !== undefined &&
          (!/^(?:0|[1-9]\d{0,15})$/.test(value) || !Number.isSafeInteger(since))
        )
          throw new Error("Provide an epoch-milliseconds cursor.");
        const tasks = await store.list();
        const taskById = new Map<string, { taskName: string; notify: boolean }>();
        for (const task of tasks) {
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
          return { notifications: [], now: Date.now() };
        }
        const runs = await store.runsFinishedSince({
          since,
          excludeResults: ["silent"],
          taskIds: new Set(taskById.keys()),
          limit: 100,
        });
        const items: Array<Record<string, unknown>> = [];
        for (const run of runs) {
          // Inclusive cursor matches the remote contract; consumers dedupe by run id.
          if ((since !== undefined && run.finishedAt < since) || run.result === "silent") continue;
          // A corrupt stored row must not poison the whole feed; |x| > 8.64e15
          // is finite but still throws inside toISOString.
          if (
            !Number.isFinite(run.startedAt) ||
            !Number.isFinite(run.finishedAt) ||
            Math.abs(run.startedAt) > 8.64e15 ||
            Math.abs(run.finishedAt) > 8.64e15 ||
            run.finishedAt < run.startedAt
          )
            continue;
          const task = taskById.get(run.taskId);
          if (!task) continue;
          const failed = run.result === "error" || run.result === "blocked";
          const text = run.error ?? run.output;
          const summary = text === undefined ? undefined : [...text].slice(0, 2_000).join("");
          items.push({
            id: run.id,
            taskId: run.taskId,
            taskName: task.taskName,
            status: failed ? "failed" : "succeeded",
            startedAt: new Date(run.startedAt).toISOString(),
            finishedAt: new Date(run.finishedAt).toISOString(),
            notify: task.notify,
            ...(summary ? { summary } : {}),
            ...(failed
              ? { errorCode: run.result === "blocked" ? "blocked" : "execution_failed" }
              : {}),
          });
        }
        // Oldest 100 kept (returned newest-first): a consumer's cursor only
        // advances past delivered items, so overflow arrives on the next poll.
        items.sort((a, b) => String(a.finishedAt).localeCompare(String(b.finishedAt)));
        return { notifications: items.slice(0, 100).reverse(), now: Date.now() };
      }
      case "preview":
        if (!value) throw new Error("Provide a quoted cron expression.");
        return nextScheduledRuns(
          value,
          timezone ?? Intl.DateTimeFormat().resolvedOptions().timeZone,
          5,
        );
      case "save": {
        if (!value) throw new Error("Provide a JSON file containing ScheduledTaskInput.");
        const parsed = JSON.parse(readFileSync(value, "utf8")) as ScheduledTaskInput;
        delete parsed.scriptBinding;
        delete parsed.codemodeBinding;
        delete parsed.precheckBinding;
        return saveInput(parsed, { bindFromDisk: true });
      }
      case "validate": {
        if (!value) throw new Error("Provide a JSON file containing ScheduledTaskInput.");
        return validateCliTaskFile(value);
      }
      case "test": {
        if (!value) throw new Error("Provide a task id.");
        return testTaskCodemode(value);
      }
      case "remove":
        await service.remove(value);
        return { removed: value };
      case "pause":
        return service.pause(value);
      case "resume":
        return service.resume(value);
      case "run":
        return service.runNow(value);
      default:
        throw new Error(SCHEDULE_USAGE);
    }
  }
  return {
    store,
    service,
    command,
    setBotPorts(ports: BotRoutineExecutorPorts) {
      botPorts = ports;
    },
    setBotDelivery(deliver: BotDeliveryFunnel["deliver"]) {
      botDeliver = deliver;
    },
    setOnBotRoutineRemoved(handler: (botId: string, routineId: string) => Promise<void>) {
      onBotRoutineRemoved = handler;
    },
  };
}

export { daemonSocket, remoteDaemonCommand } from "./daemon-control.ts";

export async function scheduleCommand(agentDir: string, args: string[]) {
  try {
    return await remoteDaemonCommand(agentDir, "schedule", args);
  } catch (error) {
    if (!["ENOENT", "ECONNREFUSED"].includes((error as NodeJS.ErrnoException).code ?? ""))
      throw error;
  }
  const release = acquireLease(join(agentDir, "serve"));
  const runtime = createCliScheduler(agentDir);
  try {
    return await runtime.command(args);
  } finally {
    await runtime.service.stopAndSettle();
    release();
  }
}
