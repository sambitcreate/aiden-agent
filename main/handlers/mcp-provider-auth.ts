import { tupleArgs } from "../trusted-ipc-core.js";
import { parseMcpServer } from "./phase2-parse.js";
import { assertMcpPresetServer } from "../services/mcp-presets.js";
import { mcpProviderGrantBinding } from "../services/mcp-provider-auth-core.js";
import type { McpServer } from "../services/types.js";
import type { GroupHandlers } from "./define-ipc-group.js";
import type { McpProviderAuthEndpoints, ProviderKeySharingEndpoints } from "./core-lazy-groups.js";

export function createMcpProviderAuthHandlers<Event = Electron.IpcMainInvokeEvent>(dependencies: {
  owner(event: Event): { isDestroyed(): boolean };
  publish(server: McpServer, allowed: boolean, isCurrent: () => boolean): Promise<void>;
}): GroupHandlers<McpProviderAuthEndpoints, Event> {
  return {
    "mcp:providerAuth": {
      decode: tupleArgs(
        (value) => {
          const parsed = parseMcpServer(value);
          assertMcpPresetServer(parsed);
          mcpProviderGrantBinding(parsed);
          return parsed;
        },
        (allowed) => {
          if (typeof allowed !== "boolean")
            throw new Error("Choose whether to allow the provider credential.");
          return allowed;
        },
      ),
      handle: async (event, parsed, allowed) => {
        const owner = dependencies.owner(event);
        const isCurrent = () => !owner.isDestroyed();
        if (!isCurrent())
          throw new Error("MCP credential approval requires the active application document.");
        await dependencies.publish(parsed, allowed, isCurrent);
        if (!isCurrent())
          throw new Error("MCP credential approval requires the active application document.");
        return { authorized: allowed };
      },
    },
  };
}

/** A separate active-document action; ordinary config saves and imports never grant credentials. */
export function registerMcpProviderAuthHandler<Event>(dependencies: {
  handle(channel: string, handler: (event: Event, ...args: unknown[]) => unknown): void;
  owner(event: Event): { isDestroyed(): boolean };
  publish(server: McpServer, allowed: boolean, isCurrent: () => boolean): Promise<void>;
}): void {
  const entry = createMcpProviderAuthHandlers(dependencies)["mcp:providerAuth"];
  dependencies.handle("mcp:providerAuth", async (event, ...rawArgs: unknown[]) => {
    const owner = dependencies.owner(event);
    if (owner.isDestroyed())
      throw new Error("MCP credential approval requires the active application document.");
    const args = entry.decode(...rawArgs);
    return entry.handle(event, ...args);
  });
}

export function createProviderKeySharingHandlers<
  Event = Electron.IpcMainInvokeEvent,
>(dependencies: {
  owner(event: Event): { isDestroyed(): boolean };
  set(providerId: string, allowed: boolean, isCurrent: () => boolean): Promise<void>;
}): GroupHandlers<ProviderKeySharingEndpoints, Event> {
  return {
    "providers:setConnectorKeySharing": {
      decode: tupleArgs(
        (providerId) => {
          if (typeof providerId !== "string" || !providerId || providerId.length > 200)
            throw new Error("Choose a provider.");
          return providerId;
        },
        (allowed) => {
          if (typeof allowed !== "boolean")
            throw new Error("Choose whether custom connectors may use this key.");
          return allowed;
        },
      ),
      handle: async (event, providerId, allowed) => {
        const owner = dependencies.owner(event);
        const isCurrent = () => !owner.isDestroyed();
        await dependencies.set(providerId, allowed, isCurrent);
        return { connectorKeySharing: allowed };
      },
    },
  };
}

/**
 * Settings → Providers' "Let custom connectors use this key". The trust
 * decision lives with the provider; main refuses anything but a saved API key.
 */
export function registerProviderKeySharingHandler<Event>(dependencies: {
  handle(channel: string, handler: (event: Event, ...args: unknown[]) => unknown): void;
  owner(event: Event): { isDestroyed(): boolean };
  set(providerId: string, allowed: boolean, isCurrent: () => boolean): Promise<void>;
}): void {
  const entry = createProviderKeySharingHandlers(dependencies)["providers:setConnectorKeySharing"];
  dependencies.handle("providers:setConnectorKeySharing", async (event, ...rawArgs: unknown[]) => {
    dependencies.owner(event);
    const args = entry.decode(...rawArgs);
    return entry.handle(event, ...args);
  });
}
