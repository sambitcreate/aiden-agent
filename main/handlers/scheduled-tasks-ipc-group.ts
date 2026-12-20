// Typed IPC endpoint map and group descriptor for scheduled-task channels.
// Type-only domain imports keep startup lazy loading untouched.

import type { ScheduledTaskTestCodemodeInput } from "../services/scheduled-task-application-service.js";
import type { ScheduledTaskInput } from "../services/types.js";
import { defineIpcGroup } from "./define-ipc-group.js";

export type ScheduledTaskEndpoints = {
  "schedule:list": { readonly args: readonly []; readonly result: unknown };
  "schedule:save": {
    readonly args: readonly [input: ScheduledTaskInput, updatedAt: number | undefined];
    readonly result: unknown;
  };
  "schedule:remove": {
    readonly args: readonly [id: string, updatedAt: number];
    readonly result: unknown;
  };
  "schedule:pause": {
    readonly args: readonly [id: string, updatedAt: number];
    readonly result: unknown;
  };
  "schedule:resume": {
    readonly args: readonly [id: string, updatedAt: number];
    readonly result: unknown;
  };
  "schedule:trigger-link:rotate": {
    readonly args: readonly [id: string];
    readonly result: unknown;
  };
  "schedule:trigger-connector:find-sources": {
    readonly args: readonly [];
    readonly result: unknown;
  };
  "schedule:trigger-link:state": {
    readonly args: readonly [id: string];
    readonly result: unknown;
  };
  "schedule:use-own-chat": {
    readonly args: readonly [id: string, updatedAt: number];
    readonly result: unknown;
  };
  "schedule:runNow": {
    readonly args: readonly [id: string, updatedAt: number];
    readonly result: unknown;
  };
  "schedule:preview": {
    readonly args: readonly [cron: string, timezone: string | undefined, count: number];
    readonly result: unknown;
  };
  "schedule:prepareScript": {
    readonly args: readonly [script: string, workspaceId: string | undefined];
    readonly result: unknown;
  };
  "schedule:scripts": {
    readonly args: readonly [workspaceId: string | undefined];
    readonly result: unknown;
  };
  "schedule:testCodemode": {
    readonly args: readonly [input: ScheduledTaskTestCodemodeInput];
    readonly result: unknown;
  };
  "schedule:mcpEvents": {
    readonly args: readonly [serverId: string];
    readonly result: unknown;
  };
  "schedule:keepAwakeStatus": {
    readonly args: readonly [];
    readonly result: unknown;
  };
  "schedule:settings": {
    readonly args: readonly [patch: Record<string, unknown> | undefined];
    readonly result: unknown;
  };
};

export const SCHEDULED_TASK_IPC_GROUP = defineIpcGroup<ScheduledTaskEndpoints, "scheduled-tasks">(
  "scheduled-tasks",
  {
    "schedule:list": "main-window",
    "schedule:save": "main-window",
    "schedule:remove": "main-window",
    "schedule:pause": "main-window",
    "schedule:resume": "main-window",
    "schedule:trigger-link:rotate": "main-window",
    "schedule:trigger-connector:find-sources": "main-window",
    "schedule:trigger-link:state": "main-window",
    "schedule:use-own-chat": "main-window",
    "schedule:runNow": "main-window",
    "schedule:preview": "main-window",
    "schedule:prepareScript": "main-window",
    "schedule:scripts": "main-window",
    "schedule:testCodemode": "main-window",
    "schedule:mcpEvents": "main-window",
    "schedule:keepAwakeStatus": "main-window",
    "schedule:settings": "main-window",
  },
);

export const SCHEDULED_TASK_CHANNELS = SCHEDULED_TASK_IPC_GROUP.channels;
