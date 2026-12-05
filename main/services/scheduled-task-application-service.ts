import { createHash, randomUUID } from "node:crypto";
import { mcpServerOffersTools } from "../../renderer/shared/mcp-exposure.js";
import { assertScheduledScriptBinding, bindScheduledScript } from "./schedule-script.js";
import {
  scheduledTaskScriptName,
  SCRIPT_REVIEW_REQUIRED,
  scriptLocationLabel,
  type ScheduledScriptBinding,
} from "./schedule-script-policy.js";
import type {
  AppSettings,
  McpServer,
  ScheduledRun,
  ScheduledTask,
  ScheduledTaskInput,
  ScheduledTaskSettings,
  Workspace,
} from "./types.js";

export interface ScheduledTaskApplicationDependencies {
  store: {
    list(): Promise<ScheduledTask[]>;
    get(id: string): Promise<ScheduledTask | undefined>;
    runs(id: string): Promise<ScheduledRun[]>;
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
  getSettings(): Promise<AppSettings>;
  setSettings(patch: Partial<AppSettings>): Promise<AppSettings>;
  getWorkspace(id: string): Promise<Workspace | undefined>;
  listMcpServers(): Promise<McpServer[]>;
  validateMcpSelection(configured: readonly McpServer[], selected: readonly string[]): void;
  listScripts(input: { workspaceRoot?: string }): Promise<string[]>;
  nextRuns(cron: string, timezone: string, count: number): number[];
  systemTimezone(): string;
  validateTimezone(value: string): string;
  settingsPatch(input: Record<string, unknown>): Partial<AppSettings>;
  notifyChanged(payload: Record<string, unknown>): void;
  /** "Let chats check back later" changed; off cancels every pending check-back. */
  chatCheckBacksChanged?(enabled: boolean): void | Promise<void>;
}

export interface RevisionedScheduledTaskSettings {
  revision: string;
  value: ScheduledTaskSettings;
}

function settingsValue(
  input: AppSettings,
  dependencies: Pick<ScheduledTaskApplicationDependencies, "systemTimezone" | "validateTimezone">,
): ScheduledTaskSettings {
  return {
    enabled: input.scheduledTasksEnabled !== false,
    defaultMode: input.scheduledDefaultMode === "script" ? "script" : "llm",
    defaultPermission: input.scheduledDefaultPermission === "full" ? "full" : "read-only",
    defaultMcpEnabled: input.scheduledDefaultMcpEnabled === true,
    defaultNotify: input.scheduledDefaultNotify !== false,
    keepAwakeWhileWorking: input.keepAwakeWhileWorking !== false,
    defaultTimezone: dependencies.validateTimezone(
      input.scheduledDefaultTimezone ?? dependencies.systemTimezone(),
    ),
    chatCheckBacks: input.chatCheckBacks !== false,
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
    const task = await dependencies.service.save(input, {
      ...(existing
        ? { expectedUpdatedAt: expectedTaskRevision(existing, options.expectedRevision) }
        : {}),
      ...(options.signal ? { signal: options.signal } : {}),
    });
    dependencies.notifyChanged({ taskId: task.id });
    return task;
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
    settings,
    updateSettings,
    isRunning: (id: string) => dependencies.service.isRunning(id),
  };
}

export type ScheduledTaskApplicationService = ReturnType<
  typeof createScheduledTaskApplicationService
>;
