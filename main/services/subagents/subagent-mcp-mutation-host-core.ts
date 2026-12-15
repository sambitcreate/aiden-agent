import { isMcpToolHidden } from "../../../renderer/shared/mcp-exposure.js";
import type { SubagentMcpReadHost } from "./subagent-mcp-read.js";
import {
  normalizeSubagentMcpInventoryV2,
  subagentMcpConnectionFingerprint,
  type SubagentMcpClientPort,
} from "./subagent-mcp-read.js";
import type {
  SubagentMcpMutationBindingV2,
  SubagentMcpMutationHostV2,
  SubagentMcpMutationInspectionV2,
  SubagentMcpMutationRemoteSessionV2,
} from "./subagent-mcp-mutation.js";

const mutationHostReadHosts = new WeakMap<SubagentMcpMutationHostV2, SubagentMcpReadHost>();

/**
 * Exact object-identity gate for unified read/mutation inspection. A mutation
 * host registered by `createSubagentMcpMutationHost(readHost)` qualifies only
 * when assembly receives that same `readHost` reference. A wrapper/proxy host
 * that merely forwards `resolveServer`/`withClient` (or a method borrowed off
 * the host) is a different identity and returns false, safely forcing two
 * separate concurrent inspection waves instead of silently sharing a session.
 */
export function subagentMcpMutationHostSharesReadHost(
  mutationHost: SubagentMcpMutationHostV2,
  readHost: SubagentMcpReadHost,
): boolean {
  return mutationHostReadHosts.get(mutationHost) === readHost;
}

function abortReason(signal: AbortSignal): Error {
  return signal.reason instanceof Error ? signal.reason : new Error("MCP mutation cancelled.");
}

/**
 * Fresh remote-only production client held for exactly one inspection/call
 * lifecycle. The exact `readHost` reference is recorded so unified inspection
 * can verify both hosts share the same read-host identity.
 */
export function createSubagentMcpMutationHost(
  readHost: SubagentMcpReadHost,
): SubagentMcpMutationHostV2 {
  const host: SubagentMcpMutationHostV2 = Object.freeze({
    async openFreshSession(
      binding: SubagentMcpMutationBindingV2,
      signal: AbortSignal,
    ): Promise<SubagentMcpMutationRemoteSessionV2> {
      if (signal.aborted) throw abortReason(signal);
      const server = await readHost.resolveServer(binding.serverId, signal);
      if (!server?.enabled || server.transport === "stdio") {
        throw new Error("Subagent MCP mutation requires a configured remote server.");
      }
      if (isMcpToolHidden(server, binding.tool.toolName)) {
        throw new Error("MCP mutation binding changed.");
      }
      let release!: () => void;
      const held = new Promise<void>((resolve) => {
        release = resolve;
      });
      let resolveReady!: (client: SubagentMcpClientPort) => void;
      let rejectReady!: (error: unknown) => void;
      const ready = new Promise<SubagentMcpClientPort>((resolve, reject) => {
        resolveReady = resolve;
        rejectReady = reject;
      });
      const lifecycle = readHost
        .withClient(server, signal, async (client) => {
          resolveReady(client);
          await held;
        })
        .catch((error) => {
          rejectReady(error);
          throw error;
        });
      void lifecycle.catch(() => undefined);
      const client = await ready;
      let closed = false;
      let dispatched = false;
      const inspect: SubagentMcpMutationRemoteSessionV2["inspect"] = async (currentSignal) => {
        if (closed || currentSignal.aborted) throw abortReason(currentSignal);
        if (!(await client.credentialRevisionIsCurrent(currentSignal))) {
          throw new Error("MCP credential revision changed.");
        }
        const remote = await client.listTools(currentSignal);
        if (!(await client.credentialRevisionIsCurrent(currentSignal))) {
          throw new Error("MCP credential revision changed.");
        }
        const tools = normalizeSubagentMcpInventoryV2(remote, client.redactCredentialText);
        const tool = tools.find((candidate) => candidate.toolName === binding.tool.toolName);
        if (!tool || tool.effect !== "mutating") {
          throw new Error("MCP mutation binding changed.");
        }
        return {
          serverId: server.id,
          connectionFingerprint: subagentMcpConnectionFingerprint(
            server,
            client.credentialRevision,
          ),
          toolName: tool.toolName,
          schemaHash: tool.schemaHash,
          effectProfile: tool.effectProfile,
          inputSchema: tool.inputSchema,
        };
      };
      return {
        inspect,
        dispatchRaw(toolName, argumentsValue, currentSignal, beforeRawBytes, beforeRetry) {
          if (closed || dispatched || toolName !== binding.tool.toolName || !client.callToolRaw) {
            throw new Error("MCP mutation raw dispatch is unavailable.");
          }
          dispatched = true;
          return client.callToolRaw(
            toolName,
            argumentsValue,
            currentSignal,
            beforeRawBytes,
            beforeRetry,
          );
        },
        redactCredentialText: client.redactCredentialText,
        async close() {
          if (closed) return;
          closed = true;
          release();
          await lifecycle;
        },
      };
    },
    async inspectServerBindings(
      serverId: string,
      bindings: readonly SubagentMcpMutationBindingV2[],
      signal: AbortSignal,
    ): Promise<ReadonlyMap<string, SubagentMcpMutationInspectionV2>> {
      if (signal.aborted) throw abortReason(signal);
      const server = await readHost.resolveServer(serverId, signal);
      if (!server?.enabled || server.transport === "stdio") {
        throw new Error("Subagent MCP mutation requires a configured remote server.");
      }
      for (const binding of bindings) {
        if (binding.serverId !== serverId || isMcpToolHidden(server, binding.tool.toolName)) {
          throw new Error("MCP mutation binding changed.");
        }
      }
      return await readHost.withClient(server, signal, async (client) => {
        if (signal.aborted) throw abortReason(signal);
        if (!(await client.credentialRevisionIsCurrent(signal))) {
          throw new Error("MCP credential revision changed.");
        }
        const remote = await client.listTools(signal);
        if (!(await client.credentialRevisionIsCurrent(signal))) {
          throw new Error("MCP credential revision changed.");
        }
        const tools = normalizeSubagentMcpInventoryV2(remote, client.redactCredentialText);
        const connectionFingerprint = subagentMcpConnectionFingerprint(
          server,
          client.credentialRevision,
        );
        const inspections = new Map<string, SubagentMcpMutationInspectionV2>();
        for (const binding of bindings) {
          const tool = tools.find((candidate) => candidate.toolName === binding.tool.toolName);
          if (!tool || tool.effect !== "mutating") {
            throw new Error("MCP mutation binding changed.");
          }
          inspections.set(binding.tool.toolName, {
            serverId: server.id,
            connectionFingerprint,
            toolName: tool.toolName,
            schemaHash: tool.schemaHash,
            effectProfile: tool.effectProfile,
            inputSchema: tool.inputSchema,
          });
        }
        return inspections;
      });
    },
  });
  mutationHostReadHosts.set(host, readHost);
  return host;
}
