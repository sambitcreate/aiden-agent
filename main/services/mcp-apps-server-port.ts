// What an MCP App's own requests reach on its server: the tool as the server
// lists it now, its name as the model sees it (for hooks and approval rules),
// and calls and reads guarded like the model's. `McpManager.withMcpAppServer`
// builds one over the cached connection.
import type { McpCallOptions, McpRequester } from "./mcp-client.js";
import { readMcpResource } from "./mcp-resources.js";
import { MCP_TOOL_CALL_TIMEOUT_MS } from "./mcp-tool-discovery-core.js";
import { mcpAgentToolName, type McpToolNamingServer } from "./mcp-tool-identity.js";
import { guardedMcpToolCall, type McpToolCallGuard } from "./mcp-tool-inventory.js";

const APP_READ_TIMEOUT_MS = 10_000;

export interface McpAppListedTool {
  name: string;
  title?: string;
  description?: string;
  /** The schemas and execution facts a Bot's grant fingerprints (`botMcpLiveToolMatchesGrant`). */
  inputSchema?: unknown;
  outputSchema?: unknown;
  execution?: unknown;
  annotations?: unknown;
  _meta?: unknown;
}

export interface McpAppServerPortLike {
  /** The tool as the server lists it now, or undefined when it no longer offers it. */
  tool(name: string): McpAppListedTool | undefined;
  /** The tool's name as the model sees it: what hooks and approval rules match. */
  agentToolName(name: string): string;
  call(name: string, args: Record<string, unknown>): Promise<unknown>;
  read(uri: string): Promise<unknown>;
}

export function createMcpAppServerPort(input: {
  server: McpToolNamingServer;
  configured: readonly McpToolNamingServer[];
  tools: readonly McpAppListedTool[];
  guard: McpToolCallGuard;
  /** Runs `use` on the connection that is live now. */
  withLive<R>(use: (live: McpRequester) => Promise<R>): Promise<R>;
  signal: AbortSignal;
  /** Throws once the server's configuration changed. */
  assertCurrent?: () => void;
}): McpAppServerPortLike {
  const inventory = input.tools.map(({ name }) => name);
  const options = (timeoutMs: number): McpCallOptions => ({ signal: input.signal, timeoutMs });
  return {
    tool: (name) => input.tools.find((tool) => tool.name === name),
    agentToolName: (name) =>
      mcpAgentToolName(input.server, name, { configured: input.configured, inventory }),
    call: async (name, args) =>
      input.withLive(async (live) => {
        input.assertCurrent?.();
        return guardedMcpToolCall(
          input.guard,
          live,
          { name, arguments: args },
          { ...options(MCP_TOOL_CALL_TIMEOUT_MS), outputSchema: "advisory" },
        );
      }),
    read: async (uri) =>
      input.withLive(async (live) => {
        input.assertCurrent?.();
        return readMcpResource(live, { uri }, options(APP_READ_TIMEOUT_MS));
      }),
  };
}
