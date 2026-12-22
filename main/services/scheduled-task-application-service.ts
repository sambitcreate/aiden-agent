import { createHash, randomUUID } from "node:crypto";
import type { AgentTool, AgentToolCall, AgentToolCallOutcome } from "@earendil-works/pi-agent-core";
import { mcpServerOffersTools } from "../../renderer/shared/mcp-exposure.js";
import type { ScheduledTaskCodemodeTestResult } from "../../renderer/shared/scheduled-task-trigger.js";
import {
  listMcpPushEvents,
  type McpLiveClientLike,
  type McpPushEventDescriptor,
} from "./mcp-push-events.js";
import { validateScheduledMcpServerIds } from "./schedule-guard.js";
import type { ListRunsFinishedSinceOptions } from "./schedule-run-ledger.js";
import { assertScheduledMcpServerBindings } from "./schedule-mcp-binding.js";
import { assertScheduledScriptBinding, bindScheduledScript } from "./schedule-script.js";
import {
  scheduledTaskScriptName,
  SCRIPT_REVIEW_REQUIRED,
  scriptLocationLabel,
  type ScheduledScriptBinding,
} from "./schedule-script-policy.js";
import {
  createScheduledCodemodeBinding,
  FORBIDDEN_SCHEDULED_CODEMODE_TOOLS,
  scanScheduledCodemodeAst,
  testScheduledCodemodeCheck,
  type ScheduledCodemodeEventInput,
} from "./scheduled-codemode.js";
import type {
  ScheduledNotificationAppSettings,
  ScheduledSettingsPatch,
} from "./scheduled-settings-core.js";
import type {
  AppSettings,
  McpServer,
  ScheduledMcpServerBinding,
  ScheduledRun,
  ScheduledTask,
  ScheduledTaskInput,
  ScheduledTaskPermission,
  ScheduledTaskSettings,
  Workspace,
} from "./types.js";

export interface ScheduledTaskTestCodemodeInput {
  code: string;
  args?: unknown;
  state?: unknown;
  workspaceId?: string;
  mcpServerIds?: string[];
  mcpServerBindings?: ScheduledMcpServerBinding[];
  permission?: ScheduledTaskPermission;
  event?: ScheduledCodemodeEventInput;
  signal?: AbortSignal;
}

export interface ScheduledTaskApplicationDependencies {
  store: {
    list(): Promise<ScheduledTask[]>;
    get(id: string): Promise<ScheduledTask | undefined>;
    runs(id: string): Promise<ScheduledRun[]>;
    runsFinishedSince?(options: ListRunsFinishedSinceOptions): Promise<ScheduledRun[]>;
    /** Drop the task's chat binding; undefined when it had none. */
    clearOriginChat(
      id: string,
      options?: { expectedChatId?: string; expectedUpdatedAt?: number },
    ): Promise<ScheduledTask | undefined>;
  };
  service: {
    save(
      input: ScheduledTaskInput,
      options?: { expectedUpdatedAt?: number; signal?: AbortSignal },
    ): Promise<ScheduledTask>;
    remove(
      id: string,
      options?: { signal?: AbortSignal; expectedUpdatedAt?: number },
    ): Promise<void>;
    pause(
      id: string,
      options?: { signal?: AbortSignal; expectedUpdatedAt?: number },
    ): Promise<ScheduledTask>;
    resume(
      id: string,
      options?: { signal?: AbortSignal; expectedUpdatedAt?: number },
    ): Promise<ScheduledTask>;
    runNow(
      id: string,
      options?: { signal?: AbortSignal; runId?: string; expectedUpdatedAt?: number },
    ): Promise<ScheduledRun>;
    setGlobalEnabled(enabled: boolean): Promise<void>;
    isRunning(id: string): boolean;
  };
  getSettings(): Promise<AppSettings & ScheduledNotificationAppSettings>;
  setSettings(
    patch: ScheduledSettingsPatch,
  ): Promise<AppSettings & ScheduledNotificationAppSettings>;
  getWorkspace(id: string): Promise<Workspace | undefined>;
  listMcpServers(): Promise<McpServer[]>;
  validateMcpSelection(
    configured: readonly McpServer[],
    selected: readonly string[],
    workspaceId?: string,
  ): void;
  listScripts(input: { workspaceRoot?: string }): Promise<string[]>;
  nextRuns(cron: string, timezone: string, count: number): number[];
  systemTimezone(): string;
  validateTimezone(value: string): string;
  settingsPatch(input: Record<string, unknown>): ScheduledSettingsPatch;
  notifyChanged(payload: Record<string, unknown>): void;
  /** "Let chats check back later" changed; off cancels every pending check-back. */
  chatCheckBacksChanged?(enabled: boolean): void | Promise<void>;
  /** Optional seam for assembling read-only workspace tools for codemode dry-runs. */
  buildWorkspaceTools?(workspace: Workspace): Promise<AgentTool[]> | AgentTool[];
  /** Optional seam for collecting bound MCP tools for codemode dry-runs. */
  collectMcpTools?(servers: McpServer[]): Promise<AgentTool[]>;
  /** Optional seam for inspecting an already-connected MCP client (never connects). */
  getLiveMcpClient?(serverId: string): McpLiveClientLike | undefined;
}

export interface RevisionedScheduledTaskSettings {
  revision: string;
  value: ScheduledTaskSettings;
}

function settingsValue(
  input: AppSettings & ScheduledNotificationAppSettings,
  dependencies: Pick<ScheduledTaskApplicationDependencies, "systemTimezone" | "validateTimezone">,
): ScheduledTaskSettings {
  return {
    enabled: input.scheduledTasksEnabled !== false,
    defaultMode: input.scheduledDefaultMode === "script" ? "script" : "llm",
    defaultPermission: input.scheduledDefaultPermission === "full" ? "full" : "read-only",
    defaultMcpEnabled: input.scheduledDefaultMcpEnabled === true,
    defaultNotify: input.scheduledDefaultNotify !== false,
    keepAwakeWhileWorking: input.keepAwakeWhileWorking !== false,
    ...(input.keepAwakeForBotRoutines === true ? { keepAwakeForBotRoutines: true } : {}),
    defaultTimezone: dependencies.validateTimezone(
      input.scheduledDefaultTimezone ?? dependencies.systemTimezone(),
    ),
    chatCheckBacks: input.chatCheckBacks !== false,
    ...(input.scheduledQuietHours !== undefined ? { quietHours: input.scheduledQuietHours } : {}),
    ...(input.scheduledDailyNotificationLimit !== undefined
      ? { dailyNotificationLimit: input.scheduledDailyNotificationLimit }
      : {}),
  };
}

export function scheduledTaskRevision(task: ScheduledTask): string {
  return `rev_${createHash("sha256")
    .update(JSON.stringify({ id: task.id, updatedAt: task.updatedAt }))
    .digest("base64url")}`;
}

export function scheduledSettingsRevision(settings: object): string {
  return `rev_${createHash("sha256").update(JSON.stringify(settings)).digest("base64url")}`;
}

function expectedTaskRevision(task: ScheduledTask, expected?: string): number | undefined {
  if (expected === undefined) return undefined;
  if (scheduledTaskRevision(task) !== expected) {
    throw new Error("This automation changed. Refresh it before trying again.");
  }
  return task.updatedAt;
}

/** Shared main-process schedule orchestration for Electron and Aiden Remote. */
export function createScheduledTaskApplicationService(
  dependencies: ScheduledTaskApplicationDependencies,
) {
  let settingsTail: Promise<void> = Promise.resolve();
  const scriptSelections = new Map<
    string,
    { script: string; workspaceId?: string; binding?: ScheduledScriptBinding; expiresAt: number }
  >();
  const rememberScript = (
    script: string,
    workspaceId: string | undefined,
    binding?: ScheduledScriptBinding,
  ): { selection: string; label: string } => {
    const now = Date.now();
    for (const [token, item] of scriptSelections) {
      if (item.expiresAt <= now) scriptSelections.delete(token);
    }
    if (scriptSelections.size >= 1024) {
      scriptSelections.delete(scriptSelections.keys().next().value!);
    }
    const selection = randomUUID();
    scriptSelections.set(selection, {
      script,
      workspaceId,
      binding: binding && structuredClone(binding),
      expiresAt: now + 10 * 60_000,
    });
    return {
      selection,
      label: binding
        ? `${script} · ${scriptLocationLabel(binding)}`
        : `${script} · Review required`,
    };
  };
  const prepareScript = async (script: string, workspaceId?: string) => {
    const workspace = workspaceId ? await dependencies.getWorkspace(workspaceId) : undefined;
    if (workspaceId && (!workspace || workspace.permission === "none")) {
      throw new Error("Choose an available workspace.");
    }
    return rememberScript(
      script,
      workspaceId,
      await bindScheduledScript({ script, workspaceRoot: workspace?.folderPath }),
    );
  };

  const validateInput = async (
    input: ScheduledTaskInput,
    scriptName: string | undefined,
  ): Promise<void> => {
    if (input.workspaceId && (input.mcpServerIds?.length ?? 0) > 0) {
      throw new Error("Scheduled tasks must choose either one project or MCP servers, not both.");
    }
    if (input.workspaceId) {
      const workspace = await dependencies.getWorkspace(input.workspaceId);
      if (!workspace) throw new Error(`Workspace ${input.workspaceId} not found.`);
      if (workspace.permission === "none") {
        throw new Error("Scheduled tasks require a workspace with local access.");
      }
    }
    if ((input.mcpServerIds?.length ?? 0) > 0) {
      dependencies.validateMcpSelection(await dependencies.listMcpServers(), input.mcpServerIds!);
    }
    if (scriptName !== undefined) {
      const workspace = input.workspaceId
        ? await dependencies.getWorkspace(input.workspaceId)
        : undefined;
      const scripts = await dependencies.listScripts({
        workspaceRoot: workspace?.folderPath,
      });
      if (!scriptName || !scripts.includes(scriptName)) {
        throw new Error("Select a script from Aiden's current script inventory.");
      }
    }
  };

  // Bot routines belong to their Bot's profile (bots:routines:*). They never
  // appear in, or can be changed through, the generic automation surfaces
  // shared by Electron and Aiden Remote.
  const get = async (id: string): Promise<ScheduledTask> => {
    const task = await dependencies.store.get(id);
    if (!task || task.botId !== undefined) throw new Error(`Scheduled task ${id} not found.`);
    return task;
  };

  const save = async (
    input: ScheduledTaskInput,
    options: { expectedRevision?: string; signal?: AbortSignal } = {},
  ): Promise<ScheduledTask> => {
    input = structuredClone(input);
    const existing = input.id ? await get(input.id) : undefined;
    const effectiveTrigger =
      input.trigger === null ? undefined : (input.trigger ?? existing?.trigger);
    const scriptName = scheduledTaskScriptName({
      mode: input.mode,
      script: input.script,
      trigger: effectiveTrigger,
    });
    await validateInput(input, scriptName);
    if (effectiveTrigger?.kind === "mcp_event") {
      dependencies.validateMcpSelection(
        await dependencies.listMcpServers(),
        [effectiveTrigger.serverId],
        input.workspaceId,
      );
    }
    if (scriptName !== undefined) {
      const selected = input.scriptSelection
        ? scriptSelections.get(input.scriptSelection)
        : undefined;
      if (
        !selected?.binding ||
        selected.expiresAt <= Date.now() ||
        selected.script !== scriptName ||
        selected.workspaceId !== input.workspaceId
      ) {
        throw new Error(SCRIPT_REVIEW_REQUIRED);
      }
      const workspace = input.workspaceId
        ? await dependencies.getWorkspace(input.workspaceId)
        : undefined;
      await assertScheduledScriptBinding(
        selected.binding,
        workspace ? workspace.folderPath : null,
        scriptName,
      );
      input.scriptBinding = structuredClone(selected.binding);
      delete input.scriptSelection;
    } else {
      delete input.scriptBinding;
      delete input.scriptSelection;
    }
    const triggerCodemodeCode =
      effectiveTrigger?.kind === "watch" && effectiveTrigger.source.type === "codemode"
        ? effectiveTrigger.source.code
        : effectiveTrigger?.kind === "mcp_event"
          ? effectiveTrigger.code
          : undefined;
    if (triggerCodemodeCode !== undefined) {
      input.codemodeBinding = createScheduledCodemodeBinding(triggerCodemodeCode);
    } else {
      delete input.codemodeBinding;
    }
    const effectivePrecheck =
      input.precheck === null ? undefined : (input.precheck ?? existing?.precheck);
    if (effectivePrecheck !== undefined) {
      input.precheckBinding = createScheduledCodemodeBinding(effectivePrecheck.code);
    } else {
      delete input.precheckBinding;
    }
    const task = await dependencies.service.save(input, {
      ...(existing
        ? { expectedUpdatedAt: expectedTaskRevision(existing, options.expectedRevision) }
        : {}),
      ...(options.signal ? { signal: options.signal } : {}),
    });
    dependencies.notifyChanged({ taskId: task.id });
    return task;
  };

  const testCodemode = async (
    input: ScheduledTaskTestCodemodeInput,
  ): Promise<ScheduledTaskCodemodeTestResult> => {
    const startedAt = Date.now();
    const scan = scanScheduledCodemodeAst(input.code);
    if (!scan.ok) {
      return {
        ok: false,
        wouldWake: false,
        logs: [],
        toolCalls: [],
        approvedTools: [],
        durationMs: Math.max(0, Date.now() - startedAt),
        error: scan.error,
      };
    }
    const workspaceId = input.workspaceId?.trim() || undefined;
    const mcpServerIds =
      input.mcpServerIds !== undefined
        ? (validateScheduledMcpServerIds(input.mcpServerIds) ?? [])
        : [];
    if (workspaceId && mcpServerIds.length > 0) {
      throw new Error("Scheduled tasks must choose either one project or MCP servers, not both.");
    }
    let tools: AgentTool[] = [];
    if (workspaceId) {
      const workspace = await dependencies.getWorkspace(workspaceId);
      if (!workspace) throw new Error(`Workspace ${workspaceId} not found.`);
      if (workspace.permission === "none") {
        throw new Error("Scheduled tasks require a workspace with local access.");
      }
      if (dependencies.buildWorkspaceTools) {
        const { APPROVAL_TOOL_NAMES } = await import("./coding-tools.js");
        tools = (await dependencies.buildWorkspaceTools(workspace)).filter(
          (tool) => !APPROVAL_TOOL_NAMES.has(tool.name),
        );
      } else if (workspace.folderPath) {
        const { APPROVAL_TOOL_NAMES, buildCodingTools } = await import("./coding-tools.js");
        tools = buildCodingTools(workspace.folderPath).filter(
          (tool) => !APPROVAL_TOOL_NAMES.has(tool.name),
        );
      }
    } else if (mcpServerIds.length > 0) {
      if (input.permission === "read-only") {
        throw new Error("MCP-enabled scheduled tasks require Full permission.");
      }
      const configured = await dependencies.listMcpServers();
      dependencies.validateMcpSelection(configured, mcpServerIds);
      const selectedIds = new Set(mcpServerIds);
      const servers = configured.filter(
        (server) =>
          selectedIds.has(server.id) &&
          server.enabled &&
          mcpServerOffersTools(server) &&
          !server.allowedWorkspaceIds?.length,
      );
      if (input.mcpServerBindings) {
        assertScheduledMcpServerBindings(servers, input.mcpServerBindings);
      }
      if (dependencies.collectMcpTools) {
        tools = await dependencies.collectMcpTools(servers);
      } else {
        const { collectMcpAgentTools } = await import("./mcp.js");
        tools = await collectMcpAgentTools(servers, { strict: true });
      }
    }
    const permittedTools = tools.filter(
      (tool) => !FORBIDDEN_SCHEDULED_CODEMODE_TOOLS.has(tool.name),
    );
    const toolByName = new Map(permittedTools.map((tool) => [tool.name, tool]));
    let callSeq = 0;
    const executeTool = async (
      name: string,
      args: unknown,
      signal: AbortSignal,
    ): Promise<AgentToolCallOutcome> => {
      callSeq += 1;
      const callId = `codemode-test-${callSeq}`;
      const normalizedArgs =
        args && typeof args === "object" && !Array.isArray(args)
          ? (args as AgentToolCall["arguments"])
          : {};
      const toolCall: AgentToolCall = {
        type: "toolCall",
        id: callId,
        name,
        arguments: normalizedArgs,
      };
      const tool = toolByName.get(name);
      if (!tool) {
        return {
          toolCall,
          isError: true,
          result: {
            content: [{ type: "text", text: `Tool ${name} is not permitted.` }],
            details: null,
          },
        };
      }
      try {
        const toolResult = await tool.execute(callId, normalizedArgs, signal);
        return { toolCall, isError: false, result: toolResult };
      } catch (error) {
        return {
          toolCall,
          isError: true,
          result: {
            content: [
              { type: "text", text: error instanceof Error ? error.message : String(error) },
            ],
            details: null,
          },
        };
      }
    };
    return testScheduledCodemodeCheck({
      code: input.code,
      args: input.args,
      state: input.state,
      now: Date.now(),
      runs: 0,
      ...(input.event ? { event: input.event } : {}),
      tools: permittedTools,
      executeTool,
      signal: input.signal,
    });
  };

  const listMcpEvents = async (
    serverId: string,
    signal?: AbortSignal,
  ): Promise<McpPushEventDescriptor[]> => {
    const id = serverId.trim();
    if (!id) throw new Error('Expected a non-empty string for "serverId".');
    const configured = await dependencies.listMcpServers();
    const server = configured.find((entry) => entry.id === id);
    if (!server || !server.enabled || !mcpServerOffersTools(server)) return [];
    let client: McpLiveClientLike | undefined;
    if (dependencies.getLiveMcpClient) {
      client = dependencies.getLiveMcpClient(id);
    } else {
      const { mcpManager } = await import("./mcp.js");
      if (!mcpManager.hasExistingConnector(id)) return [];
      const manager = mcpManager as unknown as {
        peekConnectedClient?: (targetId: string) => McpLiveClientLike | undefined;
        clients?: { peekConnected?: (targetId: string) => McpLiveClientLike | undefined };
      };
      client = manager.peekConnectedClient?.(id) ?? manager.clients?.peekConnected?.(id);
    }
    if (!client) return [];
    return listMcpPushEvents(id, client, signal);
  };

  const mutateExisting = async <T>(
    id: string,
    expectedRevision: string | undefined,
    operation: (expectedUpdatedAt: number | undefined) => Promise<T>,
  ): Promise<T> => {
    const expectedUpdatedAt = expectedTaskRevision(await get(id), expectedRevision);
    const result = await operation(expectedUpdatedAt);
    dependencies.notifyChanged({ taskId: id });
    return result;
  };

  const settings = async (): Promise<RevisionedScheduledTaskSettings> => {
    const value = settingsValue(await dependencies.getSettings(), dependencies);
    return { revision: scheduledSettingsRevision(value), value };
  };

  /**
   * `revisionOf` lets a caller that sees only some fields (a phone) check and
   * return a revision of just those, so a desktop-only change it can't see
   * doesn't make its save fail as "changed".
   */
  const updateSettings = async (
    expectedRevision: string,
    patch: Record<string, unknown>,
    options: { revisionOf?: (value: ScheduledTaskSettings) => string } = {},
  ): Promise<RevisionedScheduledTaskSettings> => {
    const revisionOf = options.revisionOf ?? scheduledSettingsRevision;
    const previous = settingsTail;
    let release!: () => void;
    settingsTail = new Promise<void>((resolve) => {
      release = resolve;
    });
    await previous.catch(() => undefined);
    try {
      const current = await settings();
      if (revisionOf(current.value) !== expectedRevision) {
        throw new Error("Scheduled-task settings changed. Refresh them before trying again.");
      }
      const parsed = dependencies.settingsPatch(patch);
      if (Object.keys(parsed).length === 0) {
        throw new Error("At least one scheduled-task setting must change.");
      }
      const saved = await dependencies.setSettings(parsed);
      const next = settingsValue(saved, dependencies);
      if (next.enabled !== current.value.enabled) {
        await dependencies.service.setGlobalEnabled(next.enabled);
      }
      if (next.chatCheckBacks !== current.value.chatCheckBacks) {
        await dependencies.chatCheckBacksChanged?.(next.chatCheckBacks);
      }
      dependencies.notifyChanged({ settings: true });
      return { revision: revisionOf(next), value: next };
    } finally {
      release();
    }
  };

  return {
    prepareScript,
    existingScriptSelection: (task: ScheduledTask) =>
      rememberScript(scheduledTaskScriptName(task) ?? "", task.workspaceId, task.scriptBinding),
    list: async () => (await dependencies.store.list()).filter((task) => task.botId === undefined),
    get,
    save,
    remove: (id: string, revision?: string, signal?: AbortSignal) =>
      mutateExisting(id, revision, (expectedUpdatedAt) =>
        dependencies.service.remove(id, { signal, expectedUpdatedAt }),
      ),
    pause: (id: string, revision?: string, signal?: AbortSignal) =>
      mutateExisting(id, revision, (expectedUpdatedAt) =>
        dependencies.service.pause(id, { signal, expectedUpdatedAt }),
      ),
    resume: (id: string, revision?: string, signal?: AbortSignal) =>
      mutateExisting(id, revision, (expectedUpdatedAt) =>
        dependencies.service.resume(id, { signal, expectedUpdatedAt }),
      ),
    /** "Use its own chat": later runs post into the task's own chat instead of the chat that made it. */
    useOwnChat: (id: string, revision?: string) =>
      mutateExisting(
        id,
        revision,
        async (expectedUpdatedAt) =>
          (await dependencies.store.clearOriginChat(id, { expectedUpdatedAt })) ?? (await get(id)),
      ),
    runNow: async (id: string, runId?: string, revision?: string) => {
      const expectedUpdatedAt = expectedTaskRevision(await get(id), revision);
      const run = dependencies.service.runNow(id, { runId, expectedUpdatedAt });
      if (runId) {
        void run.catch(() => undefined);
        return undefined;
      }
      return run;
    },
    runs: async (id: string) => {
      await get(id);
      return dependencies.store.runs(id);
    },
    runsFinishedSince: async (options: ListRunsFinishedSinceOptions) => {
      const allowedTaskIds = new Set(
        (await dependencies.store.list())
          .filter((task) => task.botId === undefined)
          .map((task) => task.id),
      );
      const requestedTaskIds =
        options.taskIds === undefined
          ? allowedTaskIds
          : new Set([...options.taskIds].filter((id) => allowedTaskIds.has(id)));
      const limit = Math.floor(options.limit);
      if (requestedTaskIds.size === 0 || !Number.isFinite(limit) || limit <= 0) return [];
      if (typeof dependencies.store.runsFinishedSince === "function") {
        return dependencies.store.runsFinishedSince({
          ...options,
          taskIds: requestedTaskIds,
          limit,
        });
      }
      const excluded = options.excludeResults ? new Set(options.excludeResults) : undefined;
      const matched: ScheduledRun[] = [];
      for (const taskId of requestedTaskIds) {
        const taskRuns = await dependencies.store.runs(taskId);
        for (const run of taskRuns) {
          if (options.since !== undefined && run.finishedAt < options.since) continue;
          if (excluded?.has(run.result)) continue;
          matched.push(run);
        }
      }
      matched.sort(
        (a, b) =>
          a.finishedAt - b.finishedAt ||
          a.result.localeCompare(b.result) ||
          a.taskId.localeCompare(b.taskId) ||
          a.id.localeCompare(b.id),
      );
      return matched.slice(0, limit);
    },
    preview: (cron: string, timezone: string, count = 3) =>
      dependencies.nextRuns(cron, timezone, count),
    scripts: async (workspaceId?: string) => {
      const workspace = workspaceId ? await dependencies.getWorkspace(workspaceId) : undefined;
      if (workspaceId && !workspace) throw new Error(`Workspace ${workspaceId} not found.`);
      if (workspace?.permission === "none") {
        throw new Error("This workspace does not allow script inventory access.");
      }
      return dependencies.listScripts({ workspaceRoot: workspace?.folderPath });
    },
    // Servers switched off for the model cannot be chosen for a schedule.
    mcpServers: async () =>
      (await dependencies.listMcpServers())
        .filter((server) => server.enabled && mcpServerOffersTools(server))
        .map((server) => ({ id: server.id, name: server.name })),
    testCodemode,
    listMcpEvents,
    settings,
    updateSettings,
    isRunning: (id: string) => dependencies.service.isRunning(id),
  };
}

export type ScheduledTaskApplicationService = ReturnType<
  typeof createScheduledTaskApplicationService
>;
