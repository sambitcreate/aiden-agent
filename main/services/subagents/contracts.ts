import {
  GENERATION_THINKING_LEVELS,
  isGenerationThinkingLevel,
  type GenerationThinkingLevel,
} from "../../../renderer/shared/generation-thinking.js";
import {
  isSafeSubagentIdentifier,
  type SubagentAcceptanceStatus,
  type SubagentRunUsageSummaryV2,
} from "../../../renderer/shared/subagent-runs.js";
import { isSubagentRole, type SubagentRole } from "./capability-profile.js";
import { isSubagentModelKey } from "./subagent-model-selection.js";
import type { SubagentContextMode } from "./forked-context.js";
import { normalizeSubagentModelText } from "./model-text.js";
import { snapshotExactPlainRecord } from "../../shared/plain-record.js";
import {
  subagentAcceptanceGatesEnabled,
  subagentCustomAgentsEnabled,
  subagentForkModeV2Enabled,
  subagentStructuredOutputEnabled,
} from "./feature-flag.js";
import { isValidCustomAgentName } from "./agent-definition-core.js";
import {
  validateAndFreezeSubagentOutputSchema,
  type SubagentStructuredOutputStatus,
} from "./subagent-structured-output.js";
import {
  parseSubagentAcceptanceInput,
  type SubagentAcceptanceSpec,
  type SubagentStructuredOutputSource,
} from "./subagent-acceptance-core.js";

export const MAX_SUBAGENT_TASKS_PER_CALL = 4;
export const MAX_SUBAGENT_LAUNCHES_PER_GENERATION = 8;
export const MAX_SUBAGENT_LABEL_CHARS = 120;
export const MAX_SUBAGENT_TASK_CHARS = 8_000;
export const MAX_SUBAGENT_SUMMARY_CHARS = 8_000;
export const MAX_SUBAGENT_TOOL_RESULT_CHARS = 24_000;
export const MAX_SUBAGENT_REQUESTED_TURNS = 128;
export const MAX_SUBAGENT_REQUESTED_MCP_SERVERS = 16;
export const MAX_SUBAGENT_REQUESTED_MCP_TOOLS_PER_SERVER = 32;
export const MAX_SUBAGENT_WAIT_TIMEOUT_MS = 30_000;
export const MAX_SUBAGENT_STEER_INSTRUCTION_CHARS = 8_000;
export const SUBAGENT_SAFE_LABEL_PATTERN =
  "^(?!\\s)(?![\\s\\S]*\\s$)(?![\\s\\S]*[\\u0000-\\u001f\\u007f-\\u009f\\u061c\\u200e\\u200f\\u2028-\\u202e\\u2066-\\u2069])[\\s\\S]+$";

export type SubagentExecutionMode = "foreground" | "background";

export type SubagentForkMode = "auto" | "full" | "pruned";
export const SUBAGENT_FORK_MODES = ["auto", "full", "pruned"] as const;

export type SubagentManagementToolAction =
  | { readonly action: "status"; readonly runId?: string; readonly groupId?: string }
  | {
      readonly action: "wait";
      readonly runId?: string;
      readonly groupId?: string;
      readonly timeoutMs: number;
    }
  | { readonly action: "stop"; readonly runId: string }
  | { readonly action: "steer"; readonly runId: string; readonly instruction: string }
  | { readonly action: "retry"; readonly runId: string }
  | { readonly action: "resume"; readonly runId: string; readonly instruction: string }
  | { readonly action: "detach"; readonly runId: string };

export const SUBAGENT_MANAGEMENT_TOOL_ACTIONS = [
  "status",
  "wait",
  "stop",
  "steer",
  "retry",
  "resume",
  "detach",
] as const;

export type SubagentManagementToolActionName = (typeof SUBAGENT_MANAGEMENT_TOOL_ACTIONS)[number];

export interface SubagentRequestedMcpScope {
  serverId: string;
  tools: string[];
}

/** Model-facing positive requests only. Host fingerprints/effects never enter this shape. */
export interface SubagentRequestedCapabilities {
  workspaceRead: boolean;
  workspaceWrite: boolean;
  /** Positive full-host shell request. Omission grants no shell authority. */
  shell?: boolean;
  /** Positive child-delegation request. Omission grants no nesting authority. */
  delegate?: boolean;
  web: boolean;
  mcp: SubagentRequestedMcpScope[];
  /** Separate positive mutating lane. Omission grants no mutation authority. */
  mcpMutations?: SubagentRequestedMcpScope[];
}

export type SubagentWorktreeModeRequest = "auto" | "isolated" | "none";

export interface SubagentWorktreeRequest {
  mode: SubagentWorktreeModeRequest;
}

export interface SubagentTaskRequest {
  /** The saved conversation this helper continues. */
  previousRunId?: string;
  role: SubagentRole;
  label: string;
  task: string;
  /** Explicit budget for a read-only investigation; omission keeps the default. */
  maxTurns?: number;
  /** Optional strict subset of the root request; omission inherits the root request. */
  capabilities?: SubagentRequestedCapabilities;
  /** Optional `providerId/modelId`; the host validates it against the offered models. */
  model?: string;
  /** Optional reasoning effort; the host validates it against the chosen model. */
  effort?: GenerationThinkingLevel;
  /** Optional managed Git worktree isolation hint (`auto` default per D4). */
  worktree?: SubagentWorktreeRequest;
  /** Optional ReDoS-safe JSON Schema (<= 16 KiB) requiring the child to call `submit_result`. */
  outputSchema?: Readonly<Record<string, unknown>>;
  /** Optional tiered acceptance gate specification (`acceptance` or normalized `gate`). */
  acceptance?: SubagentAcceptanceSpec;
  /** Optional approved Aiden-native custom Markdown agent name from `action: "list"`. */
  agent?: string;
}

export interface SubagentToolRequest {
  context: SubagentContextMode;
  /** Optional smart fork strategy (valid only when `context === "fork"`). Defaults to `"auto"` when V2 fork mode is enabled. */
  forkMode?: SubagentForkMode;
  /** Optional execution mode when host declares background execution (`"background"` default in workspace chats). */
  execution?: SubagentExecutionMode;
  /** Omission uses the union of role-owned task defaults. */
  capabilities?: SubagentRequestedCapabilities;
  tasks: SubagentTaskRequest[];
}

export interface ParseSubagentToolRequestOptions {
  /** Permit explicit `execution: "foreground" | "background"`. Defaults to false. */
  readonly allowExecution?: boolean;
  /** Default execution mode when `execution` is omitted and `allowExecution` is true. */
  readonly defaultExecution?: SubagentExecutionMode;
  /** Permit per-task `outputSchema`. Defaults to `subagentStructuredOutputEnabled()`. */
  readonly allowStructuredOutput?: boolean;
  /** Permit per-task `acceptance` / `gate`. Defaults to `subagentAcceptanceGatesEnabled()`. */
  readonly allowAcceptanceGates?: boolean;
  /** Permit per-task `agent` custom Markdown agent selection. Defaults to `subagentCustomAgentsEnabled()`. */
  readonly allowCustomAgents?: boolean;
  /** Permit optional `forkMode` (`"auto" | "full" | "pruned"`) on `context: "fork"`. Defaults to `subagentForkModeV2Enabled()`. */
  readonly allowForkMode?: boolean;
}

export type SubagentTaskStatus = "completed" | "failed" | "timed_out" | "interrupted";

export interface SubagentTaskResult {
  role: SubagentRole;
  label: string;
  status: SubagentTaskStatus;
  summary: string;
  /** Present when the runner shortened a completed report or failed turn-limit partial findings. */
  summaryTruncated?: true;
  warning?: string;
  /** Schema-validated, secret-redacted structured result submitted via `submit_result` or `host_gate`. */
  structuredOutput?: unknown;
  /** Structured output compliance outcome when `outputSchema` or JSON host gate was requested. */
  structuredOutputStatus?: SubagentStructuredOutputStatus;
  /** Provenance of `structuredOutput`; `host_gate` is unforgeable by child prose/tools. */
  structuredOutputSource?: SubagentStructuredOutputSource;
  /** Canonical SHA-256 hex digest of the task's `outputSchema` or JSON gate schema. */
  outputSchemaDigest?: string;
  /** Closed acceptance outcome after host verification / independent review. */
  acceptanceStatus?: SubagentAcceptanceStatus;
  /** Bounded redacted blockers reported when an acceptance gate or reviewer rejects. */
  acceptanceBlockers?: readonly string[];
  /** Count of newly introduced workspace LSP blocker diagnostics (Slice B3). */
  lspBlockerCount?: number;
  /** Bounded redacted workspace LSP blocker lines (never persisted to snapshots or Remote). */
  lspBlockers?: readonly string[];
  /** Bounded numeric-only per-run token, cache, turn, and cost breakdown (Slice C3). */
  usage?: SubagentRunUsageSummaryV2;
  /** Closed opt-in second-model watchdog status (Slice B4). */
  watchdogStatus?: import("../../../renderer/shared/subagent-runs.js").SubagentWatchdogStatus;
  /** Committed changed workspace-relative file paths observed during child execution (internal, never persisted to Remote). */
  changedFiles?: readonly string[];
}

function hasDisallowedLabelCharacter(value: string): boolean {
  return Array.from(value).some((character) => {
    const codePoint = character.codePointAt(0) ?? 0;
    return (
      codePoint <= 0x1f ||
      (codePoint >= 0x7f && codePoint <= 0x9f) ||
      codePoint === 0x061c ||
      codePoint === 0x200e ||
      codePoint === 0x200f ||
      (codePoint >= 0x2028 && codePoint <= 0x202e) ||
      (codePoint >= 0x2066 && codePoint <= 0x2069)
    );
  });
}

function boundedText(value: unknown, field: "label" | "task", maximum: number): string {
  if (typeof value !== "string" || value.length === 0 || value.length > maximum) {
    throw new Error(`Subagent ${field} must contain between 1 and ${maximum} characters.`);
  }
  if (
    value.trim().length === 0 ||
    value.includes("\0") ||
    (field === "label" && value.trim() !== value)
  ) {
    throw new Error(`Subagent ${field} must contain visible text without NUL characters.`);
  }
  if (field === "label" && hasDisallowedLabelCharacter(value)) {
    throw new Error("Subagent label must be a single line without control characters.");
  }
  const normalized = normalizeSubagentModelText(value);
  if (normalized.trim().length === 0) {
    throw new Error(`Subagent ${field} must contain visible text.`);
  }
  return normalized;
}

function boundedIdentifier(value: unknown, field: string): string {
  if (
    typeof value !== "string" ||
    value.length < 1 ||
    value.length > 128 ||
    !/^[A-Za-z0-9][A-Za-z0-9._:-]*$/u.test(value)
  ) {
    throw new Error(`Invalid subagent ${field}.`);
  }
  return value;
}

export function parseSubagentRequestedCapabilities(value: unknown): SubagentRequestedCapabilities {
  return parseRequestedCapabilities(value);
}

export function assertSubagentCapabilitiesNarrowRoot(
  root: SubagentRequestedCapabilities,
  task: SubagentRequestedCapabilities,
): void {
  assertTaskCapabilitiesNarrowRoot(root, task);
}

function parseRequestedCapabilities(value: unknown): SubagentRequestedCapabilities {
  const input = snapshotExactPlainRecord(
    value,
    ["workspaceRead"],
    ["web", "mcp", "workspaceWrite", "shell", "delegate", "mcpMutations"],
  );
  if (
    !input ||
    typeof input.workspaceRead !== "boolean" ||
    (Object.prototype.hasOwnProperty.call(input, "workspaceWrite") &&
      typeof input.workspaceWrite !== "boolean") ||
    (Object.prototype.hasOwnProperty.call(input, "shell") && typeof input.shell !== "boolean") ||
    (Object.prototype.hasOwnProperty.call(input, "delegate") &&
      typeof input.delegate !== "boolean") ||
    (input.web !== undefined && typeof input.web !== "boolean") ||
    (input.mcp !== undefined &&
      (!Array.isArray(input.mcp) || input.mcp.length > MAX_SUBAGENT_REQUESTED_MCP_SERVERS)) ||
    (input.mcpMutations !== undefined &&
      (!Array.isArray(input.mcpMutations) ||
        input.mcpMutations.length > MAX_SUBAGENT_REQUESTED_MCP_SERVERS))
  ) {
    throw new Error("Invalid subagent capability request.");
  }
  const parseLane = (lane: readonly unknown[], label: string) => {
    const serverIds = new Set<string>();
    return lane.map((entry) => {
      const scope = snapshotExactPlainRecord(entry, ["serverId", "tools"]);
      if (
        !scope ||
        !Array.isArray(scope.tools) ||
        scope.tools.length < 1 ||
        scope.tools.length > MAX_SUBAGENT_REQUESTED_MCP_TOOLS_PER_SERVER
      ) {
        throw new Error(`Invalid subagent ${label} request.`);
      }
      const serverId = boundedIdentifier(scope.serverId, `${label} server request`);
      if (serverIds.has(serverId)) {
        throw new Error(`Duplicate subagent ${label} server request.`);
      }
      serverIds.add(serverId);
      const tools = scope.tools.map((tool) => boundedIdentifier(tool, `${label} tool request`));
      if (new Set(tools).size !== tools.length) {
        throw new Error(`Duplicate subagent ${label} tool request.`);
      }
      return { serverId, tools };
    });
  };
  const mcp = parseLane(input.mcp ?? [], "MCP read");
  const mcpMutations = parseLane(input.mcpMutations ?? [], "MCP mutation");
  const readPairs = new Set(
    mcp.flatMap((scope) => scope.tools.map((tool) => `${scope.serverId}\0${tool}`)),
  );
  if (
    mcpMutations.some((scope) =>
      scope.tools.some((tool) => readPairs.has(`${scope.serverId}\0${tool}`)),
    )
  ) {
    throw new Error("Subagent MCP read and mutation requests must be disjoint.");
  }
  return {
    workspaceRead: input.workspaceRead,
    workspaceWrite: input.workspaceWrite === true,
    ...(input.shell === undefined ? {} : { shell: input.shell === true }),
    ...(input.delegate === undefined ? {} : { delegate: input.delegate === true }),
    web: input.web === true,
    mcp,
    ...(input.mcpMutations === undefined ? {} : { mcpMutations }),
  };
}

function requestedMcpPairs(
  value: SubagentRequestedCapabilities,
  lane: "mcp" | "mcpMutations",
): Set<string> {
  return new Set(
    (value[lane] ?? []).flatMap((scope) => scope.tools.map((tool) => `${scope.serverId}\0${tool}`)),
  );
}

function assertTaskCapabilitiesNarrowRoot(
  root: SubagentRequestedCapabilities,
  task: SubagentRequestedCapabilities,
): void {
  if (
    (task.workspaceRead && !root.workspaceRead) ||
    (task.workspaceWrite && !root.workspaceWrite) ||
    (task.shell === true && root.shell !== true) ||
    (task.delegate === true && root.delegate !== true) ||
    (task.web && !root.web)
  ) {
    throw new Error("A subagent task capability request cannot widen its root request.");
  }
  for (const lane of ["mcp", "mcpMutations"] as const) {
    const rootMcp = requestedMcpPairs(root, lane);
    if ([...requestedMcpPairs(task, lane)].some((pair) => !rootMcp.has(pair))) {
      throw new Error("A subagent task MCP request cannot widen its root lane.");
    }
  }
}

const LEGACY_SUBAGENT_CAPABILITIES: SubagentRequestedCapabilities = {
  workspaceRead: true,
  workspaceWrite: false,
  shell: false,
  delegate: false,
  web: false,
  mcp: [],
};

function roleDefaultCapabilities(role: SubagentRole): SubagentRequestedCapabilities {
  return {
    ...LEGACY_SUBAGENT_CAPABILITIES,
    workspaceWrite: role === "implementer",
    shell: role === "implementer",
    mcp: [],
  };
}

function narrowToRoot(
  task: SubagentRequestedCapabilities,
  root: SubagentRequestedCapabilities,
): SubagentRequestedCapabilities {
  const narrowLane = (lane: "mcp" | "mcpMutations") => {
    const allowed = requestedMcpPairs(root, lane);
    return (task[lane] ?? []).flatMap((scope) => {
      const tools = scope.tools.filter((tool) => allowed.has(`${scope.serverId}\0${tool}`));
      return tools.length ? [{ serverId: scope.serverId, tools }] : [];
    });
  };
  return {
    workspaceRead: task.workspaceRead && root.workspaceRead,
    workspaceWrite: task.workspaceWrite && root.workspaceWrite,
    shell: task.shell === true && root.shell === true,
    delegate: task.delegate === true && root.delegate === true,
    web: task.web && root.web,
    mcp: narrowLane("mcp"),
    ...(task.mcpMutations === undefined ? {} : { mcpMutations: narrowLane("mcpMutations") }),
  };
}

function mergeRequestedMcpScopes(
  values: readonly SubagentRequestedCapabilities[],
  lane: "mcp" | "mcpMutations",
): SubagentRequestedMcpScope[] {
  const servers = new Map<string, string[]>();
  for (const value of values) {
    for (const scope of value[lane] ?? []) {
      const tools = servers.get(scope.serverId) ?? [];
      for (const tool of scope.tools) {
        if (!tools.includes(tool)) tools.push(tool);
      }
      servers.set(scope.serverId, tools);
    }
  }
  return [...servers].map(([serverId, tools]) => ({ serverId, tools }));
}

/**
 * A task-level positive request is already explicit model intent. When the
 * optional batch root is omitted, infer only the union needed to contain those
 * exact lanes. Omitted tasks use role defaults within that root; ordinary
 * read roles never inherit a sibling implementer's write or shell request.
 */
function inferRootCapabilities(
  tasks: readonly Pick<SubagentTaskRequest, "role" | "capabilities">[],
): SubagentRequestedCapabilities | undefined {
  const requested = tasks.map((task) => task.capabilities ?? roleDefaultCapabilities(task.role));
  if (tasks.every((task) => task.capabilities === undefined && task.role !== "implementer")) {
    return undefined;
  }
  const mcp = mergeRequestedMcpScopes(requested, "mcp");
  const mcpMutations = mergeRequestedMcpScopes(requested, "mcpMutations");
  const readPairs = requestedMcpPairs({ ...LEGACY_SUBAGENT_CAPABILITIES, mcp }, "mcp");
  if (
    mcpMutations.some((scope) =>
      scope.tools.some((tool) => readPairs.has(`${scope.serverId}\0${tool}`)),
    )
  ) {
    throw new Error("Subagent MCP read and mutation requests must be disjoint across the batch.");
  }
  return {
    workspaceRead: requested.some((value) => value.workspaceRead),
    workspaceWrite: requested.some((value) => value.workspaceWrite),
    shell: requested.some((value) => value.shell === true),
    delegate: requested.some((value) => value.delegate === true),
    web: requested.some((value) => value.web),
    mcp,
    ...(mcpMutations.length > 0 ? { mcpMutations } : {}),
  };
}

function parseSubagentWorktreeRequest(value: unknown): SubagentWorktreeRequest {
  const input = snapshotExactPlainRecord(value, ["mode"]);
  if (!input || (input.mode !== "auto" && input.mode !== "isolated" && input.mode !== "none")) {
    throw new Error('Invalid subagent worktree request. Use mode "auto", "isolated", or "none".');
  }
  return { mode: input.mode };
}

function boundedInstructionText(value: unknown, maxChars: number): string {
  if (typeof value !== "string" || value.length === 0 || value.length > maxChars) {
    throw new Error(`Subagent instruction must contain between 1 and ${maxChars} characters.`);
  }
  if (
    value.trim().length === 0 ||
    value.includes("\0") ||
    value.length !== normalizeSubagentModelText(value).length
  ) {
    throw new Error("Invalid subagent instruction.");
  }
  return value.trim();
}

export function isSubagentManagementToolActionName(
  value: unknown,
): value is SubagentManagementToolActionName {
  return (
    typeof value === "string" &&
    (SUBAGENT_MANAGEMENT_TOOL_ACTIONS as readonly string[]).includes(value)
  );
}

/** Validate model arguments for subagent management actions (`status|wait|stop|steer|retry|resume|detach`). */
export function parseSubagentManagementToolAction(input: unknown): SubagentManagementToolAction {
  const probe = snapshotExactPlainRecord(
    input,
    ["action"],
    ["runId", "groupId", "timeoutMs", "instruction"],
  );
  if (!probe || !isSubagentManagementToolActionName(probe.action)) {
    throw new Error("Invalid subagent management action.");
  }
  const parseOptionalId = (raw: unknown, field: "runId" | "groupId"): string | undefined => {
    if (raw === undefined) return undefined;
    if (typeof raw !== "string" || !isSafeSubagentIdentifier(raw)) {
      throw new Error(`Invalid subagent ${field}.`);
    }
    return raw;
  };
  const parseRequiredId = (raw: unknown): string => {
    if (typeof raw !== "string" || !isSafeSubagentIdentifier(raw)) {
      throw new Error("A valid subagent runId is required.");
    }
    return raw;
  };
  switch (probe.action) {
    case "status": {
      if (probe.timeoutMs !== undefined || probe.instruction !== undefined) {
        throw new Error('Action "status" accepts only optional runId or groupId.');
      }
      const runId = parseOptionalId(probe.runId, "runId");
      const groupId = parseOptionalId(probe.groupId, "groupId");
      if (runId && groupId) {
        throw new Error('Action "status" accepts either runId or groupId, not both.');
      }
      return { action: "status", ...(runId ? { runId } : {}), ...(groupId ? { groupId } : {}) };
    }
    case "wait": {
      if (probe.instruction !== undefined) {
        throw new Error('Action "wait" does not accept instruction.');
      }
      const runId = parseOptionalId(probe.runId, "runId");
      const groupId = parseOptionalId(probe.groupId, "groupId");
      if ((!runId && !groupId) || (runId && groupId)) {
        throw new Error('Action "wait" requires exactly one of runId or groupId.');
      }
      let timeoutMs = MAX_SUBAGENT_WAIT_TIMEOUT_MS;
      if (probe.timeoutMs !== undefined) {
        if (
          typeof probe.timeoutMs !== "number" ||
          !Number.isInteger(probe.timeoutMs) ||
          probe.timeoutMs < 1 ||
          probe.timeoutMs > MAX_SUBAGENT_WAIT_TIMEOUT_MS
        ) {
          throw new Error(
            `Subagent wait timeoutMs must be an integer between 1 and ${MAX_SUBAGENT_WAIT_TIMEOUT_MS}.`,
          );
        }
        timeoutMs = probe.timeoutMs;
      }
      return {
        action: "wait",
        ...(runId ? { runId } : {}),
        ...(groupId ? { groupId } : {}),
        timeoutMs,
      };
    }
    case "stop":
    case "retry":
    case "detach": {
      if (
        probe.groupId !== undefined ||
        probe.timeoutMs !== undefined ||
        probe.instruction !== undefined
      ) {
        throw new Error(`Action "${probe.action}" accepts only runId.`);
      }
      return { action: probe.action, runId: parseRequiredId(probe.runId) };
    }
    case "steer":
    case "resume": {
      if (probe.groupId !== undefined || probe.timeoutMs !== undefined) {
        throw new Error(`Action "${probe.action}" accepts only runId and instruction.`);
      }
      return {
        action: probe.action,
        runId: parseRequiredId(probe.runId),
        instruction: boundedInstructionText(
          probe.instruction,
          MAX_SUBAGENT_STEER_INSTRUCTION_CHARS,
        ),
      };
    }
  }
}

/** Revalidate model arguments independently of TypeBox/provider schema enforcement. */
export function parseSubagentToolRequest(
  input: unknown,
  options?: ParseSubagentToolRequestOptions,
): SubagentToolRequest {
  const allowExecution = options?.allowExecution === true;
  const allowStructuredOutput =
    (options?.allowStructuredOutput ?? true) && subagentStructuredOutputEnabled();
  const allowAcceptanceGates =
    (options?.allowAcceptanceGates ?? true) && subagentAcceptanceGatesEnabled();
  const allowCustomAgents = (options?.allowCustomAgents ?? true) && subagentCustomAgentsEnabled();
  const allowForkMode = (options?.allowForkMode ?? true) && subagentForkModeV2Enabled();
  const optionalKeys = [
    "action",
    "context",
    "capabilities",
    ...(allowExecution ? (["execution"] as const) : []),
    ...(allowForkMode ? (["forkMode"] as const) : []),
  ] as const;
  // `action: "run"` is the declared default; "list" and management actions never reach here.
  const request = snapshotExactPlainRecord(input, ["tasks"], optionalKeys);
  if (
    !request ||
    (request.action !== undefined && request.action !== "run") ||
    !Array.isArray(request.tasks) ||
    (request.context !== undefined && request.context !== "fresh" && request.context !== "fork") ||
    (allowExecution &&
      request.execution !== undefined &&
      request.execution !== "foreground" &&
      request.execution !== "background")
  ) {
    throw new Error("Invalid subagent request.");
  }
  const resolvedContext: SubagentContextMode = request.context === "fork" ? "fork" : "fresh";
  let resolvedForkMode: SubagentForkMode | undefined;
  if (allowForkMode) {
    if (request.forkMode !== undefined) {
      if (
        request.forkMode !== "auto" &&
        request.forkMode !== "full" &&
        request.forkMode !== "pruned"
      ) {
        throw new Error('Invalid subagent forkMode. Use "auto", "full", or "pruned".');
      }
      if (resolvedContext !== "fork") {
        throw new Error('Subagent forkMode is only valid when context is "fork".');
      }
      resolvedForkMode = request.forkMode;
    } else if (resolvedContext === "fork") {
      resolvedForkMode = "auto";
    }
  }
  const explicitExecution = allowExecution
    ? (request.execution as SubagentExecutionMode | undefined)
    : undefined;
  let resolvedExecution: SubagentExecutionMode | undefined =
    explicitExecution ?? options?.defaultExecution;
  if (request.tasks.length < 1 || request.tasks.length > MAX_SUBAGENT_TASKS_PER_CALL) {
    throw new Error(`A subagent request must contain 1 to ${MAX_SUBAGENT_TASKS_PER_CALL} tasks.`);
  }
  const suppliedCapabilities =
    request.capabilities === undefined
      ? undefined
      : parseRequestedCapabilities(request.capabilities);
  const parsedTasks = request.tasks.map((entry) => {
    const task = snapshotExactPlainRecord(
      entry,
      ["role", "label", "task"],
      [
        "capabilities",
        "maxTurns",
        "model",
        "effort",
        "worktree",
        "outputSchema",
        "acceptance",
        "gate",
        "agent",
        "previousRunId",
      ],
    );
    if (!task) throw new Error("Invalid subagent task fields.");
    if (typeof task.role !== "string" || !isSubagentRole(task.role)) {
      throw new Error("Unknown subagent role.");
    }
    let agent: string | undefined;
    if (Object.prototype.hasOwnProperty.call(task, "agent") && task.agent !== undefined) {
      if (!allowCustomAgents) {
        throw new Error("Custom subagents are unavailable for this run.");
      }
      if (!isValidCustomAgentName(task.agent)) {
        throw new Error(
          'Invalid subagent agent name. Use an approved agent name from action "list".',
        );
      }
      agent = task.agent;
    }
    if (task.model !== undefined && !isSubagentModelKey(task.model)) {
      throw new Error('Invalid subagent model. Use a model value from action "list".');
    }
    if (task.effort !== undefined && !isGenerationThinkingLevel(task.effort)) {
      throw new Error(
        `Invalid subagent effort. Use one of: ${GENERATION_THINKING_LEVELS.join(", ")}.`,
      );
    }
    if (
      task.maxTurns !== undefined &&
      (!Number.isInteger(task.maxTurns) ||
        (task.maxTurns as number) < 1 ||
        (task.maxTurns as number) > MAX_SUBAGENT_REQUESTED_TURNS)
    ) {
      throw new Error("Invalid subagent turn budget.");
    }
    let outputSchema: Readonly<Record<string, unknown>> | undefined;
    if (
      Object.prototype.hasOwnProperty.call(task, "outputSchema") &&
      task.outputSchema !== undefined
    ) {
      if (!allowStructuredOutput) {
        throw new Error("Subagent structured output (outputSchema) is unavailable.");
      }
      outputSchema = validateAndFreezeSubagentOutputSchema(task.outputSchema).schema;
    }
    const acceptance = parseSubagentAcceptanceInput(
      Object.prototype.hasOwnProperty.call(task, "acceptance") ? task.acceptance : undefined,
      Object.prototype.hasOwnProperty.call(task, "gate") ? task.gate : undefined,
      { allowAcceptanceGates },
    );
    return {
      role: task.role,
      previousRunId:
        task.previousRunId === undefined
          ? undefined
          : boundedIdentifier(task.previousRunId, "previous run ID"),
      label: boundedText(task.label, "label", MAX_SUBAGENT_LABEL_CHARS),
      task: boundedText(task.task, "task", MAX_SUBAGENT_TASK_CHARS),
      maxTurns: task.maxTurns as number | undefined,
      capabilities:
        task.capabilities === undefined ? undefined : parseRequestedCapabilities(task.capabilities),
      model: task.model as string | undefined,
      effort: task.effort as GenerationThinkingLevel | undefined,
      worktree:
        task.worktree === undefined ? undefined : parseSubagentWorktreeRequest(task.worktree),
      outputSchema,
      acceptance,
      agent,
    };
  });
  // A helper follow-up needs its saved conversation, which only the
  // foreground path loads and validates. A background default never applies to
  // it; an explicit background request is refused instead of silently starting
  // a fresh helper.
  if (
    parsedTasks.some((task) => task.previousRunId !== undefined) &&
    resolvedExecution === "background"
  ) {
    if (explicitExecution === "background") {
      throw new Error(
        'A helper follow-up (previousRunId) runs in the foreground. Omit execution or use "foreground".',
      );
    }
    resolvedExecution = "foreground";
  }
  const inferredCapabilities = suppliedCapabilities
    ? undefined
    : inferRootCapabilities(parsedTasks);
  const rootCapabilities =
    suppliedCapabilities ?? inferredCapabilities ?? LEGACY_SUBAGENT_CAPABILITIES;
  return {
    context: resolvedContext,
    ...(resolvedForkMode !== undefined ? { forkMode: resolvedForkMode } : {}),
    ...(resolvedExecution !== undefined ? { execution: resolvedExecution } : {}),
    ...(suppliedCapabilities || inferredCapabilities
      ? { capabilities: suppliedCapabilities ?? inferredCapabilities }
      : {}),
    tasks: parsedTasks.map((task) => {
      const taskCapabilities =
        task.capabilities ??
        (task.role !== "implementer" && inferredCapabilities
          ? narrowToRoot(roleDefaultCapabilities(task.role), rootCapabilities)
          : undefined);
      if (task.capabilities) {
        assertTaskCapabilitiesNarrowRoot(rootCapabilities, task.capabilities);
      }
      const effective =
        taskCapabilities ??
        (task.role === "implementer"
          ? narrowToRoot(roleDefaultCapabilities(task.role), rootCapabilities)
          : rootCapabilities);
      if (
        task.maxTurns !== undefined &&
        (effective.workspaceWrite ||
          effective.shell === true ||
          effective.delegate === true ||
          (effective.mcpMutations?.length ?? 0) > 0)
      ) {
        throw new Error("An explicit subagent turn budget requires read-only capabilities.");
      }
      return {
        role: task.role,
        label: task.label,
        task: task.task,
        ...(task.previousRunId ? { previousRunId: task.previousRunId } : {}),
        ...(task.maxTurns === undefined ? {} : { maxTurns: task.maxTurns }),
        ...(taskCapabilities ? { capabilities: taskCapabilities } : {}),
        ...(task.model === undefined ? {} : { model: task.model }),
        ...(task.effort === undefined ? {} : { effort: task.effort }),
        ...(task.worktree === undefined ? {} : { worktree: task.worktree }),
        ...(task.outputSchema === undefined ? {} : { outputSchema: task.outputSchema }),
        ...(task.acceptance === undefined ? {} : { acceptance: task.acceptance }),
        ...(task.agent === undefined ? {} : { agent: task.agent }),
      };
    }),
  };
}

export function effectiveSubagentTaskCapabilities(
  request: Pick<SubagentToolRequest, "capabilities">,
  task: Pick<SubagentTaskRequest, "role" | "capabilities">,
): SubagentRequestedCapabilities {
  const root = request.capabilities ?? roleDefaultCapabilities(task.role);
  const effective = structuredClone(
    task.capabilities ??
      (task.role === "implementer" ? narrowToRoot(roleDefaultCapabilities(task.role), root) : root),
  );
  return { ...effective, delegate: effective.delegate === true };
}
