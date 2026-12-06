import { invoke, onNotification } from "./ipc-bridge";
import type * as ConnectorWatch from "../shared/bot-connector-watches";
import {
  KEEP_AWAKE_CHANGED_CHANNEL,
  parseKeepAwakeStatus,
  type KeepAwakeStatus,
} from "../shared/keep-awake";
import type {
  ScheduledRun,
  ScheduledTask,
  ScheduledTaskInput,
  ScheduledTaskSettings,
} from "./types";

export const scheduleApi = {
  list: () => invoke<ScheduledTask[]>("schedule:list"),
  save: (task: ScheduledTaskInput, expectedUpdatedAt?: number) =>
    invoke<ScheduledTask>("schedule:save", task, expectedUpdatedAt),
  remove: (id: string, expectedUpdatedAt: number) =>
    invoke<void>("schedule:remove", id, expectedUpdatedAt),
  pause: (id: string, expectedUpdatedAt: number) =>
    invoke<ScheduledTask>("schedule:pause", id, expectedUpdatedAt),
  resume: (id: string, expectedUpdatedAt: number) =>
    invoke<ScheduledTask>("schedule:resume", id, expectedUpdatedAt),
  runNow: (id: string, expectedUpdatedAt: number) =>
    invoke<ScheduledRun>("schedule:runNow", id, expectedUpdatedAt),
  /** Later runs post into the task's own chat instead of the chat that made it. */
  useOwnChat: (id: string, expectedUpdatedAt: number) =>
    invoke<ScheduledTask>("schedule:use-own-chat", id, expectedUpdatedAt),
  /** A new link for a link task (the old one stops working), shown once. */
  rotateTriggerLink: (id: string) =>
    invoke<{ url: string; secret?: string }>("schedule:trigger-link:rotate", id),
  /** Whether the task has a link and its recent calls; never the link itself. */
  triggerLinkState: (id: string) =>
    invoke<{
      hasLink: boolean;
      needsNewLink?: boolean;
      listenerOn: boolean;
      log: Array<{ at: number; outcome: string; preview: string; repeats?: number }>;
    }>("schedule:trigger-link:state", id),
  /** Find sources for a task that runs when a connected app has news: opaque choices, valid for 15 minutes. */
  findTriggerConnectorSources: () =>
    invoke<ConnectorWatch.BotConnectorWatchSourceList>("schedule:trigger-connector:find-sources"),
  preview: (cron: string, timezone: string, count = 3) =>
    invoke<number[]>("schedule:preview", cron, timezone, count),
  scripts: (workspaceId?: string) => invoke<string[]>("schedule:scripts", workspaceId),
  prepareScript: (script: string, workspaceId?: string) =>
    invoke<{ selection: string; label: string }>("schedule:prepareScript", script, workspaceId),
  /** Dry-run a zero-token codemode check or pre-check without advancing state or waking a model. */
  testCodemode: (input: {
    code: string;
    args?: unknown;
    state?: unknown;
    workspaceId?: string;
    mcpServerIds?: string[];
    permission?: "read-only" | "full";
  }) =>
    invoke<import("../shared/scheduled-task-trigger.js").ScheduledTaskCodemodeTestResult>(
      "schedule:testCodemode",
      input,
    ),
  /** List push-capable events advertised by a connected MCP server. */
  mcpEvents: (serverId: string) =>
    invoke<
      Array<{
        serverId: string;
        event: string;
        description?: string;
        resourceUri?: string;
      }>
    >("schedule:mcpEvents", serverId),
  settings: (patch?: Partial<ScheduledTaskSettings>) =>
    invoke<ScheduledTaskSettings>("schedule:settings", patch),
  /** What keeps this computer awake right now (Settings → Scheduled tasks → While you're away). */
  keepAwakeStatus: async () =>
    parseKeepAwakeStatus(await invoke<unknown>("schedule:keepAwakeStatus")),
  onKeepAwakeChanged: (handler: (status: KeepAwakeStatus) => void) =>
    onNotification<unknown>(KEEP_AWAKE_CHANGED_CHANNEL, (status) =>
      handler(parseKeepAwakeStatus(status)),
    ),
};
