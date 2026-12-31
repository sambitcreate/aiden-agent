// MCP Push Events (E8): inspect already-connected MCP servers for subscribable
// resources, list_changed notifications, and experimental push event streams,
// and maintain live subscriptions normalized into bounded event envelopes.
//
// 100% Electron-free: never opens new MCP connections or spawns transports.

import { randomUUID } from "node:crypto";
import { Type } from "typebox";
import type { AgentTool, AgentToolResult } from "@earendil-works/pi-agent-core";
import {
  JSON_RPC_ERROR_CODES,
  type ListResourcesResult,
  type McpRequestOptions,
  type Resource,
  type ServerCapabilities,
} from "@earendil-works/pi-mcp";
import type { ScheduledTaskMcpEventTrigger } from "../../renderer/shared/scheduled-task-trigger.js";
import { mapWithConcurrency } from "../shared/concurrency.js";
import { isRecord } from "../shared/guards.js";

/** Maximum UTF-8 JSON bytes allowed for `McpPushEventEnvelope.data`. */
export const MCP_PUSH_EVENT_MAX_DATA_BYTES = 32 * 1024;

/** Maximum concrete resources enumerated when a server supports `resources/subscribe`. */
export const MCP_PUSH_EVENTS_MAX_RESOURCES = 50;

/** Maximum custom events enumerated from experimental `events/list`. */
export const MCP_PUSH_EVENTS_MAX_CUSTOM = 50;

const MCP_PUSH_REQUEST_TIMEOUT_MS = 10_000;
const MCP_PUSH_UNSUBSCRIBE_TIMEOUT_MS = 5_000;
const MCP_PUSH_MAX_RESOURCE_PAGES = 4;
const MCP_EVENTS_LIST_CONCURRENCY = 4;
const MAX_CURSOR_CHARS = 512;
const MAX_EVENT_ID_CHARS = 180;

export const LIST_MCP_EVENTS_TOOL_NAME = "list_mcp_events";

const RESOURCE_UPDATED_NOTIFICATION = "notifications/resources/updated";
const CUSTOM_EVENT_DELIVER_NOTIFICATION = "notifications/events/deliver";

const LIST_CHANGED_NOTIFICATIONS = new Set<string>([
  "notifications/tools/list_changed",
  "notifications/resources/list_changed",
  "notifications/prompts/list_changed",
]);

export type McpPushEventKind = "resource_updated" | "list_changed" | "custom";

/** One push event or subscribable resource advertised by an already-connected MCP server. */
export interface McpPushEventDescriptor {
  serverId: string;
  /** Notification method or custom event name (e.g. `notifications/resources/updated`). */
  event: string;
  kind: McpPushEventKind;
  description?: string;
  /** Specific resource URI discovered via `resources/list`. */
  resourceUri?: string;
  /** Display name of the resource, when available. */
  resourceName?: string;
  /** Optional JSON Schema for subscription `args` from experimental `events/list`. */
  argsSchema?: Record<string, unknown>;
  /** True when subscribing requires a concrete `resourceUri`. */
  requiresResourceUri?: boolean;
}

/** Normalized, bounded push event delivered to triggers and codemode filters. */
export interface McpPushEventEnvelope {
  id: string;
  serverId: string;
  method: string;
  timestamp: number;
  cursor?: string;
  resourceUri?: string;
  /** JSON-safe payload capped at 32 KiB UTF-8 serialized bytes. */
  data: unknown;
  /** True when `data` was summarized/truncated to respect the 32 KiB bound. */
  truncated?: boolean;
}

/** Narrow structural interface matching an already-connected `@earendil-works/pi-mcp` `McpClient`. */
export interface McpLiveClientLike {
  readonly connectionState?: "idle" | "connecting" | "connected" | "closed";
  readonly serverCapabilities?: ServerCapabilities;
  request<Result = unknown>(
    method: string,
    params?: Record<string, unknown>,
    options?: McpRequestOptions,
  ): Promise<Result>;
  onNotification(method: string, listener: (params: unknown) => void): () => void;
  onClose(listener: () => void): () => void;
  listResourcesPage?(cursor?: string, options?: McpRequestOptions): Promise<ListResourcesResult>;
}

export interface SubscribeMcpPushEventOptions {
  taskId: string;
  trigger: ScheduledTaskMcpEventTrigger;
  client: McpLiveClientLike;
  cursor?: string | null;
  onEvent: (envelope: McpPushEventEnvelope) => void | Promise<void>;
  onClosed?: (reason?: string) => void;
  signal?: AbortSignal;
  now?: () => number;
}

export interface McpPushEventSubscription {
  unsubscribe(): Promise<void>;
}

export interface McpLiveServerEntry {
  serverId: string;
  name?: string;
  client: McpLiveClientLike;
}

export interface ListMcpEventsToolDependencies {
  /** Returns currently connected MCP servers only; never opens new connections. */
  listConnectedServers(): Promise<readonly McpLiveServerEntry[]> | readonly McpLiveServerEntry[];
}

function isConnected(client: McpLiveClientLike): boolean {
  return client.connectionState === undefined || client.connectionState === "connected";
}

function isMethodNotFoundError(error: unknown): boolean {
  if (!error || typeof error !== "object") return false;
  const code = (error as { code?: unknown }).code;
  if (code === JSON_RPC_ERROR_CODES.methodNotFound) return true;
  const message = error instanceof Error ? error.message : String(error);
  return /method not found|not implemented|unknown method|unsupported method/iu.test(message);
}

function throwIfAborted(signal: AbortSignal | undefined): void {
  if (signal?.aborted) {
    throw signal.reason instanceof Error
      ? signal.reason
      : new Error("MCP push event operation was aborted.");
  }
}

function requestOptions(signal: AbortSignal | undefined, timeoutMs = MCP_PUSH_REQUEST_TIMEOUT_MS) {
  return {
    timeoutMs,
    ...(signal ? { signal } : {}),
  } satisfies McpRequestOptions;
}

function truncateUtf8(text: string, maxBytes: number): string {
  if (maxBytes <= 0) return "";
  if (Buffer.byteLength(text, "utf8") <= maxBytes) return text;
  let end = Math.min(text.length, maxBytes);
  while (end > 0 && Buffer.byteLength(text.slice(0, end), "utf8") > maxBytes) {
    end = Math.floor(end * 0.85);
  }
  while (end < text.length) {
    const code = text.charCodeAt(end);
    const step = code >= 0xd800 && code <= 0xdbff && end + 1 < text.length ? 2 : 1;
    if (Buffer.byteLength(text.slice(0, end + step), "utf8") > maxBytes) break;
    end += step;
  }
  return text.slice(0, end);
}

/** Bounds arbitrary notification payload data to a JSON-safe value <= 32 KiB UTF-8. */
function boundEventData(value: unknown): { data: unknown; truncated: boolean } {
  if (value === undefined) return { data: {}, truncated: false };
  let serialized: string | undefined;
  try {
    serialized = JSON.stringify(value);
  } catch {
    const fallback = String(value);
    serialized = JSON.stringify(fallback);
  }
  if (serialized === undefined) return { data: {}, truncated: false };
  const originalBytes = Buffer.byteLength(serialized, "utf8");
  if (originalBytes <= MCP_PUSH_EVENT_MAX_DATA_BYTES) {
    return { data: JSON.parse(serialized), truncated: false };
  }

  // Wrap in a compact JSON object whose total serialized size never exceeds 32 KiB.
  let previewBudget = MCP_PUSH_EVENT_MAX_DATA_BYTES - 256;
  while (previewBudget >= 0) {
    const wrapped = {
      _truncated: true,
      originalBytes,
      preview: truncateUtf8(serialized, previewBudget),
    };
    const encoded = JSON.stringify(wrapped);
    if (Buffer.byteLength(encoded, "utf8") <= MCP_PUSH_EVENT_MAX_DATA_BYTES) {
      return { data: wrapped, truncated: true };
    }
    previewBudget = Math.floor(previewBudget * 0.8) - 64;
  }
  return { data: { _truncated: true, originalBytes }, truncated: true };
}

async function fetchBoundedResources(
  client: McpLiveClientLike,
  signal: AbortSignal | undefined,
): Promise<Resource[]> {
  const resources: Resource[] = [];
  const seenCursors = new Set<string>();
  let cursor: string | undefined;

  for (let page = 0; page < MCP_PUSH_MAX_RESOURCE_PAGES; page += 1) {
    throwIfAborted(signal);
    const opts = requestOptions(signal);
    const result = client.listResourcesPage
      ? await client.listResourcesPage(cursor, opts)
      : await client.request<ListResourcesResult>(
          "resources/list",
          cursor ? { cursor } : undefined,
          opts,
        );
    const entries = isRecord(result) && Array.isArray(result.resources) ? result.resources : [];
    for (const entry of entries) {
      if (!isRecord(entry) || typeof entry.uri !== "string" || !entry.uri.trim()) continue;
      resources.push({
        ...(entry as unknown as Resource),
        uri: entry.uri,
        name: typeof entry.name === "string" && entry.name.trim() ? entry.name : entry.uri,
      });
      if (resources.length >= MCP_PUSH_EVENTS_MAX_RESOURCES) {
        return resources;
      }
    }
    const nextCursor =
      isRecord(result) && typeof result.nextCursor === "string" && result.nextCursor.length > 0
        ? result.nextCursor
        : undefined;
    if (!nextCursor || seenCursors.has(nextCursor)) break;
    seenCursors.add(nextCursor);
    cursor = nextCursor;
  }

  return resources;
}

/**
 * Lists push events and subscribable resources advertised by an ALREADY-CONNECTED
 * MCP client. Never opens new connections.
 */
export async function listMcpPushEvents(
  serverId: string,
  client: McpLiveClientLike,
  signal?: AbortSignal,
): Promise<McpPushEventDescriptor[]> {
  throwIfAborted(signal);
  if (!isConnected(client)) return [];

  const descriptors: McpPushEventDescriptor[] = [];
  const seenKeys = new Set<string>();
  const add = (descriptor: McpPushEventDescriptor): void => {
    const key = `${descriptor.kind}:${descriptor.event}:${descriptor.resourceUri ?? ""}`;
    if (seenKeys.has(key)) return;
    seenKeys.add(key);
    descriptors.push(descriptor);
  };

  const caps = client.serverCapabilities;

  // 1. Subscribable resources (`resources/subscribe` -> `notifications/resources/updated`).
  if (caps?.resources?.subscribe) {
    let resources: Resource[] = [];
    try {
      resources = await fetchBoundedResources(client, signal);
    } catch (error) {
      if (signal?.aborted) throw error;
      resources = [];
    }
    if (resources.length > 0) {
      for (const resource of resources) {
        add({
          serverId,
          event: RESOURCE_UPDATED_NOTIFICATION,
          kind: "resource_updated",
          resourceUri: resource.uri,
          resourceName: resource.name,
          requiresResourceUri: true,
          ...(typeof resource.description === "string" && resource.description.trim()
            ? { description: resource.description.trim() }
            : { description: `Resource update notification for ${resource.name}.` }),
        });
      }
    } else {
      add({
        serverId,
        event: RESOURCE_UPDATED_NOTIFICATION,
        kind: "resource_updated",
        requiresResourceUri: true,
        description: "Notifies when a subscribed MCP resource changes.",
      });
    }
  }

  // 2. Standard MCP `listChanged` notifications.
  if (caps?.tools?.listChanged) {
    add({
      serverId,
      event: "notifications/tools/list_changed",
      kind: "list_changed",
      description: "Notifies when this server's available tools change.",
    });
  }
  if (caps?.resources?.listChanged) {
    add({
      serverId,
      event: "notifications/resources/list_changed",
      kind: "list_changed",
      description: "Notifies when this server's available resources change.",
    });
  }
  if (caps?.prompts?.listChanged) {
    add({
      serverId,
      event: "notifications/prompts/list_changed",
      kind: "list_changed",
      description: "Notifies when this server's available prompts change.",
    });
  }

  // 3. Experimental `events/list` (silently ignore method-not-found).
  throwIfAborted(signal);
  try {
    const result = await client.request<unknown>("events/list", {}, requestOptions(signal));
    const list = isRecord(result) && Array.isArray(result.events) ? result.events : [];
    let count = 0;
    for (const item of list) {
      if (count >= MCP_PUSH_EVENTS_MAX_CUSTOM) break;
      if (!isRecord(item)) continue;
      const eventName =
        typeof item.event === "string" && item.event.trim()
          ? item.event.trim()
          : typeof item.name === "string" && item.name.trim()
            ? item.name.trim()
            : undefined;
      if (!eventName) continue;
      const description =
        typeof item.description === "string" && item.description.trim()
          ? item.description.trim()
          : undefined;
      const argsSchema = isRecord(item.argsSchema)
        ? item.argsSchema
        : isRecord(item.inputSchema)
          ? item.inputSchema
          : undefined;
      add({
        serverId,
        event: eventName,
        kind: "custom",
        ...(description ? { description } : {}),
        ...(argsSchema ? { argsSchema } : {}),
      });
      count += 1;
    }
  } catch (error) {
    if (signal?.aborted) throw error;
    if (!isMethodNotFoundError(error)) {
      // Non-method-not-found failures from experimental `events/list` do not hide
      // standard resource or listChanged capabilities already discovered above.
    }
  }

  return descriptors;
}

/**
 * Subscribes to a push event stream on an ALREADY-CONNECTED MCP client.
 * Attaches notification listeners before issuing subscribe RPCs, normalizes
 * incoming payloads into bounded `McpPushEventEnvelope` records (<= 32 KiB),
 * watches connection close, and returns an idempotent `{ unsubscribe() }`.
 */
export async function subscribeMcpPushEvent(
  options: SubscribeMcpPushEventOptions,
): Promise<McpPushEventSubscription> {
  const { taskId, trigger, client, cursor, onEvent, onClosed, signal } = options;
  const now = options.now ?? Date.now;

  throwIfAborted(signal);
  if (!isConnected(client)) {
    throw new Error(`MCP server "${trigger.serverId}" is not connected.`);
  }

  let active = true;
  let seq = 0;
  let subscriptionId: string | undefined;
  let subscribedMode: "resource" | "custom" | "passive" = "passive";
  const disposers: Array<() => void> = [];

  const detachListeners = (): void => {
    while (disposers.length > 0) {
      const dispose = disposers.pop();
      try {
        dispose?.();
      } catch {
        // Ignore cleanup listener errors.
      }
    }
  };

  const emitEnvelope = (method: string, params: unknown, payloadOverride?: unknown): void => {
    if (!active) return;
    const record = isRecord(params) ? params : undefined;
    const nextCursor =
      typeof record?.cursor === "string" &&
      record.cursor.length > 0 &&
      record.cursor.length <= MAX_CURSOR_CHARS
        ? record.cursor
        : undefined;
    const resourceUri =
      typeof record?.uri === "string" && record.uri.length > 0 ? record.uri : trigger.resourceUri;
    const timestamp =
      typeof record?.timestamp === "number" &&
      Number.isFinite(record.timestamp) &&
      record.timestamp > 0
        ? Math.floor(record.timestamp)
        : now();

    seq += 1;
    const explicitId =
      typeof record?.id === "string" && record.id.trim()
        ? record.id.trim()
        : typeof record?.eventId === "string" && record.eventId.trim()
          ? record.eventId.trim()
          : undefined;
    const id = (
      explicitId ??
      (nextCursor
        ? `cursor:${nextCursor}`
        : `${taskId}:${seq}:${now().toString(36)}:${randomUUID().slice(0, 8)}`)
    ).slice(0, MAX_EVENT_ID_CHARS);

    const rawData = payloadOverride !== undefined ? payloadOverride : params;
    const bounded = boundEventData(rawData);
    const envelope: McpPushEventEnvelope = {
      id,
      serverId: trigger.serverId,
      method,
      timestamp,
      ...(nextCursor ? { cursor: nextCursor } : {}),
      ...(resourceUri ? { resourceUri } : {}),
      data: bounded.data,
      ...(bounded.truncated ? { truncated: true } : {}),
    };

    try {
      const maybePromise = onEvent(envelope);
      if (maybePromise && typeof (maybePromise as Promise<void>).catch === "function") {
        void (maybePromise as Promise<void>).catch(() => undefined);
      }
    } catch {
      // Listener errors never tear down the client transport.
    }
  };

  const unsubscribe = async (): Promise<void> => {
    if (!active) return;
    active = false;
    detachListeners();
    if (!isConnected(client)) return;
    try {
      if (subscribedMode === "resource" && trigger.resourceUri) {
        await client.request(
          "resources/unsubscribe",
          { uri: trigger.resourceUri },
          { timeoutMs: MCP_PUSH_UNSUBSCRIBE_TIMEOUT_MS },
        );
      } else if (subscribedMode === "custom") {
        await client.request(
          "events/unsubscribe",
          {
            event: trigger.event,
            ...(subscriptionId ? { subscriptionId } : {}),
          },
          { timeoutMs: MCP_PUSH_UNSUBSCRIBE_TIMEOUT_MS },
        );
      }
    } catch {
      // Best-effort remote unsubscribe.
    }
  };

  try {
    // Attach close listener first so transport teardown during subscribe is observed.
    disposers.push(
      client.onClose(() => {
        if (!active) return;
        active = false;
        detachListeners();
        onClosed?.("MCP server connection closed.");
      }),
    );

    if (signal) {
      const onAbort = () => {
        void unsubscribe();
      };
      signal.addEventListener("abort", onAbort, { once: true });
      disposers.push(() => signal.removeEventListener("abort", onAbort));
    }

    const isResourceSubscription =
      trigger.resourceUri !== undefined || trigger.event === RESOURCE_UPDATED_NOTIFICATION;

    if (isResourceSubscription) {
      disposers.push(
        client.onNotification(RESOURCE_UPDATED_NOTIFICATION, (params) => {
          if (!active) return;
          if (trigger.resourceUri !== undefined) {
            const uri = isRecord(params) && typeof params.uri === "string" ? params.uri : undefined;
            if (uri !== trigger.resourceUri) return;
          }
          emitEnvelope(RESOURCE_UPDATED_NOTIFICATION, params);
        }),
      );

      if (trigger.resourceUri !== undefined) {
        await client.request(
          "resources/subscribe",
          { uri: trigger.resourceUri },
          requestOptions(signal),
        );
        subscribedMode = "resource";
      } else {
        subscribedMode = "passive";
      }
    } else if (LIST_CHANGED_NOTIFICATIONS.has(trigger.event)) {
      disposers.push(
        client.onNotification(trigger.event, (params) => {
          if (!active) return;
          emitEnvelope(trigger.event, params);
        }),
      );
      subscribedMode = "passive";
    } else {
      // Custom push event: attach listeners before sending `events/subscribe`.
      disposers.push(
        client.onNotification(trigger.event, (params) => {
          if (!active) return;
          const record = isRecord(params) ? params : undefined;
          if (
            subscriptionId &&
            typeof record?.subscriptionId === "string" &&
            record.subscriptionId !== subscriptionId
          ) {
            return;
          }
          emitEnvelope(trigger.event, params);
        }),
      );

      if (trigger.event !== CUSTOM_EVENT_DELIVER_NOTIFICATION) {
        disposers.push(
          client.onNotification(CUSTOM_EVENT_DELIVER_NOTIFICATION, (params) => {
            if (!active || !isRecord(params)) return;
            const matchesSub =
              subscriptionId !== undefined &&
              typeof params.subscriptionId === "string" &&
              params.subscriptionId === subscriptionId;
            const matchesEvent = typeof params.event === "string" && params.event === trigger.event;
            if (!matchesSub && !matchesEvent) return;
            if (
              subscriptionId !== undefined &&
              typeof params.subscriptionId === "string" &&
              params.subscriptionId !== subscriptionId
            ) {
              return;
            }
            const method = typeof params.event === "string" ? params.event : trigger.event;
            const payloadOverride = "data" in params ? params.data : params;
            emitEnvelope(method, params, payloadOverride);
          }),
        );
      }

      const subscribeParams: Record<string, unknown> = {
        event: trigger.event,
        ...(trigger.args ? { args: trigger.args } : {}),
        ...(cursor ? { cursor } : {}),
      };

      try {
        const result = await client.request<unknown>(
          "events/subscribe",
          subscribeParams,
          requestOptions(signal),
        );
        if (
          isRecord(result) &&
          typeof result.subscriptionId === "string" &&
          result.subscriptionId
        ) {
          subscriptionId = result.subscriptionId;
        }
        subscribedMode = "custom";
      } catch (error) {
        if (
          !signal?.aborted &&
          isMethodNotFoundError(error) &&
          trigger.event.startsWith("notifications/")
        ) {
          subscribedMode = "passive";
        } else {
          throw error;
        }
      }
    }

    if (!active) {
      // Aborted or closed while the subscribe request was in flight: send best-effort
      // remote unsubscribe too so the server does not keep an orphaned subscription.
      const hadRemote = subscribedMode !== "passive";
      if (hadRemote) {
        active = true;
        await unsubscribe();
      } else {
        detachListeners();
      }
    }

    return { unsubscribe };
  } catch (error) {
    active = false;
    detachListeners();
    throw error;
  }
}

/**
 * Agent tool `list_mcp_events`: lists push events and subscribable resources
 * from already-connected MCP servers without opening any new connections.
 */
export function createListMcpEventsTool(deps: ListMcpEventsToolDependencies): AgentTool {
  return {
    name: LIST_MCP_EVENTS_TOOL_NAME,
    label: "List MCP Events",
    description:
      "List push events, list_changed notifications, and subscribable resources advertised by currently connected MCP servers. Inspects only already-connected servers and never opens new connections.",
    parameters: Type.Object(
      {
        serverId: Type.Optional(
          Type.String({
            description:
              "Optional configured MCP server ID to inspect. Omit to inspect all currently connected MCP servers.",
          }),
        ),
      },
      { additionalProperties: false },
    ),
    execute: async (_toolCallId, rawParams, signal): Promise<AgentToolResult<null>> => {
      throwIfAborted(signal);
      const requestedServerId =
        isRecord(rawParams) && typeof rawParams.serverId === "string" && rawParams.serverId.trim()
          ? rawParams.serverId.trim()
          : undefined;

      const connected = await deps.listConnectedServers();
      const targets = requestedServerId
        ? connected.filter((entry) => entry.serverId === requestedServerId)
        : connected;

      if (requestedServerId && targets.length === 0) {
        const text = JSON.stringify(
          {
            serverId: requestedServerId,
            connected: false,
            events: [],
            message: `MCP server "${requestedServerId}" is not currently connected. Connect it first to inspect its push events.`,
          },
          null,
          2,
        );
        return { content: [{ type: "text", text }], details: null };
      }

      type ListedServerOutcome =
        | { ok: true; events: McpPushEventDescriptor[] }
        | { ok: false; error: { serverId: string; error: string } };

      const outcomes = await mapWithConcurrency(
        targets,
        MCP_EVENTS_LIST_CONCURRENCY,
        async (entry): Promise<ListedServerOutcome> => {
          throwIfAborted(signal);
          try {
            const listed = await listMcpPushEvents(entry.serverId, entry.client, signal);
            return { ok: true, events: listed };
          } catch (error) {
            if (signal?.aborted) throw error;
            return {
              ok: false,
              error: {
                serverId: entry.serverId,
                error: error instanceof Error ? error.message : String(error),
              },
            };
          }
        },
        { signal },
      );

      throwIfAborted(signal);

      const events: McpPushEventDescriptor[] = [];
      const errors: Array<{ serverId: string; error: string }> = [];

      for (const outcome of outcomes) {
        if (!outcome) continue;
        if (outcome.ok) {
          events.push(...outcome.events);
        } else {
          errors.push(outcome.error);
        }
      }

      const payload = {
        servers: targets.map((entry) => ({
          serverId: entry.serverId,
          ...(entry.name ? { name: entry.name } : {}),
        })),
        events,
        ...(errors.length > 0 ? { errors } : {}),
      };

      return {
        content: [{ type: "text", text: JSON.stringify(payload, null, 2) }],
        details: null,
      };
    },
  };
}
