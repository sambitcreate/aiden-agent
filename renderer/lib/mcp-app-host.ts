// The MCP Apps host bridge: one app frame's JSON-RPC session. The caller has
// already checked that a message came from this frame's window; everything
// else (shape, method, parameters, how many requests are in flight) is
// checked here, and every effect goes through an option the frame component
// gates with Aiden's own UI.
import {
  MCP_APP_HOST_DISPLAY_MODES,
  MCP_APP_LIMITS,
  MCP_APP_PROTOCOL_VERSION,
  parseMcpAppDisplayMode,
  parseMcpAppMessage,
  parseMcpAppOpenLink,
  parseMcpAppResourceRead,
  parseMcpAppToolCall,
  parseMcpAppUserMessage,
  type McpAppDisplayMode,
  type McpAppViewV1,
} from "../shared/mcp-apps";

const TEARDOWN_TIMEOUT_MS = 2_000;

/** JSON-RPC error codes the host answers with. */
export const MCP_APP_ERROR = Object.freeze({
  invalidRequest: -32600,
  methodNotFound: -32601,
  invalidParams: -32602,
  refused: -32000,
});

/** An error whose message the app may see as is. */
export class McpAppRefusal extends Error {}

export interface McpAppHostOptions {
  view: Pick<McpAppViewV1, "toolInput" | "toolResult" | "csp">;
  hostVersion: string;
  post(message: unknown): void;
  hostContext(): Record<string, unknown>;
  callTool(name: string, args: Record<string, unknown>): Promise<Record<string, unknown>>;
  readResource(uri: string): Promise<unknown>;
  openLink(url: string): Promise<void>;
  sendMessage(text: string): Promise<void>;
  updateModelContext(params: Record<string, unknown>): Promise<void>;
  requestDisplayMode(mode: McpAppDisplayMode): Promise<McpAppDisplayMode>;
  downloadFile(params: Record<string, unknown>): Promise<void>;
  onSize(size: { width?: number; height?: number }): void;
  onRequestTeardown(): void;
  /** Milliseconds for the `tools/call` rate limit; tests pass a fake clock. */
  now?(): number;
}

export interface McpAppHost {
  receive(data: unknown): void;
  /** Send host-context fields that changed since the app last heard. */
  updateHostContext(): void;
  /** `ui/resource-teardown`, then dispose once the app answers or the wait ends. */
  teardown(): Promise<void>;
  dispose(): void;
  readonly initialized: boolean;
}

function errorText(error: unknown): string {
  if (error instanceof McpAppRefusal) return error.message;
  if (error instanceof Error && error.message.trim()) return error.message.slice(0, 300);
  return "Request failed.";
}

export function createMcpAppHost(options: McpAppHostOptions): McpAppHost {
  let initialized = false;
  let disposed = false;
  let inFlight = 0;
  let sentContext: Record<string, unknown> | undefined;
  let appDisplayModes: readonly string[] | undefined;
  let nextHostId = 0;
  const hostRequests = new Map<string, () => void>();
  const now = options.now ?? (() => performance.now());
  /** A sliding window: an app can't flood its server, the store or the person. */
  const slidingWindow = () => {
    const times: number[] = [];
    return (): boolean => {
      const at = now();
      while (times.length && at - times[0]! >= MCP_APP_LIMITS.toolCallWindowMs) times.shift();
      if (times.length >= MCP_APP_LIMITS.toolCalls) return false;
      times.push(at);
      return true;
    };
  };
  const admitToolCall = slidingWindow();
  const admitContextUpdate = slidingWindow();

  // Model context writes go one at a time; updates sent meanwhile collapse
  // into the latest, which settles them all.
  let contextWriting: Promise<void> | undefined;
  let contextNext:
    | { params: Record<string, unknown>; waiters: Array<[() => void, (error: unknown) => void]> }
    | undefined;
  const startContextWrite = (params: Record<string, unknown>): Promise<void> => {
    const writing = Promise.resolve()
      .then(() => options.updateModelContext(params))
      .finally(() => {
        contextWriting = undefined;
        const next = contextNext;
        contextNext = undefined;
        if (next)
          startContextWrite(next.params).then(
            () => next.waiters.forEach(([resolve]) => resolve()),
            (error: unknown) => next.waiters.forEach(([, reject]) => reject(error)),
          );
      });
    contextWriting = writing;
    return writing;
  };
  const writeModelContext = (params: Record<string, unknown>): Promise<void> => {
    if (!contextWriting) return startContextWrite(params);
    return new Promise<void>((resolve, reject) => {
      contextNext ??= { params, waiters: [] };
      contextNext.params = params;
      contextNext.waiters.push([resolve, reject]);
    });
  };

  const post = (message: unknown) => {
    if (!disposed) options.post(message);
  };
  const notify = (method: string, params: unknown) => post({ jsonrpc: "2.0", method, params });
  const respond = (id: string | number, result: unknown) => post({ jsonrpc: "2.0", id, result });
  const fail = (id: string | number, code: number, message: string) =>
    post({ jsonrpc: "2.0", id, error: { code, message } });

  const answer = (id: string | number, run: () => Promise<unknown>) => {
    if (inFlight >= MCP_APP_LIMITS.pendingRequests) {
      fail(id, MCP_APP_ERROR.refused, "Too many requests in flight.");
      return;
    }
    inFlight += 1;
    let pending: Promise<unknown>;
    try {
      pending = run();
    } catch (error) {
      pending = Promise.reject(error);
    }
    pending.then(
      (result) => {
        inFlight -= 1;
        respond(id, result ?? {});
      },
      (error: unknown) => {
        inFlight -= 1;
        fail(id, MCP_APP_ERROR.refused, errorText(error));
      },
    );
  };

  const handleRequest = (id: string | number, method: string, params: Record<string, unknown>) => {
    // Until the handshake, only the handshake and pings are answered.
    if (!initialized && method !== "ui/initialize" && method !== "ping") {
      fail(id, MCP_APP_ERROR.invalidRequest, "Send ui/initialize first.");
      return;
    }
    switch (method) {
      case "ui/initialize": {
        const capabilities = params.appCapabilities;
        const declared =
          capabilities && typeof capabilities === "object" && !Array.isArray(capabilities)
            ? (capabilities as Record<string, unknown>).availableDisplayModes
            : undefined;
        appDisplayModes = Array.isArray(declared)
          ? declared.filter((mode): mode is string => typeof mode === "string").slice(0, 8)
          : undefined;
        sentContext = options.hostContext();
        respond(id, {
          protocolVersion: MCP_APP_PROTOCOL_VERSION,
          hostInfo: { name: "aiden-agent", version: options.hostVersion },
          hostCapabilities: {
            openLinks: {},
            serverTools: {},
            serverResources: {},
            logging: {},
            message: { text: {} },
            updateModelContext: { text: {}, structuredContent: {} },
            downloadFile: {},
            // What Aiden applied: declared connect and resource origins, nothing else.
            sandbox: {
              csp: {
                connectDomains: [...options.view.csp.connectDomains],
                resourceDomains: [...options.view.csp.resourceDomains],
              },
              permissions: {},
            },
          },
          hostContext: sentContext,
        });
        return;
      }
      case "ping":
        respond(id, {});
        return;
      case "tools/call": {
        const call = parseMcpAppToolCall(params);
        if (!call) {
          fail(
            id,
            MCP_APP_ERROR.invalidParams,
            "tools/call needs a tool name and object arguments.",
          );
          return;
        }
        if (!admitToolCall()) {
          fail(id, MCP_APP_ERROR.refused, "Too many tool calls; wait a moment.");
          return;
        }
        answer(id, () => options.callTool(call.name, call.arguments));
        return;
      }
      case "resources/read": {
        const uri = parseMcpAppResourceRead(params);
        if (!uri) {
          fail(id, MCP_APP_ERROR.invalidParams, "resources/read needs a uri.");
          return;
        }
        answer(id, () => options.readResource(uri));
        return;
      }
      case "ui/open-link": {
        const url = parseMcpAppOpenLink(params);
        if (!url) {
          fail(id, MCP_APP_ERROR.invalidParams, "Only https links can be opened.");
          return;
        }
        answer(id, () => options.openLink(url));
        return;
      }
      case "ui/message": {
        const text = parseMcpAppUserMessage(params);
        if (!text) {
          fail(
            id,
            MCP_APP_ERROR.invalidParams,
            `Only user-role text messages up to ${MCP_APP_LIMITS.messageChars} characters are supported.`,
          );
          return;
        }
        answer(id, () => options.sendMessage(text));
        return;
      }
      case "ui/request-display-mode": {
        const mode = parseMcpAppDisplayMode(params);
        const current = sentContext?.displayMode ?? "inline";
        const allowed =
          (MCP_APP_HOST_DISPLAY_MODES as readonly string[]).includes(mode ?? "") &&
          (appDisplayModes === undefined || appDisplayModes.includes(mode!));
        if (!allowed || mode === current) {
          respond(id, { mode: current });
          return;
        }
        answer(id, async () => ({
          mode: await options.requestDisplayMode(mode as McpAppDisplayMode),
        }));
        return;
      }
      case "ui/update-model-context":
        if (!admitContextUpdate()) {
          fail(id, MCP_APP_ERROR.refused, "Too many context updates; wait a moment.");
          return;
        }
        answer(id, () => writeModelContext(params));
        return;
      case "ui/download-file":
        answer(id, () => options.downloadFile(params));
        return;
      default:
        fail(id, MCP_APP_ERROR.methodNotFound, `Method not found: ${method.slice(0, 64)}`);
    }
  };

  const handleNotification = (method: string, params: Record<string, unknown>) => {
    switch (method) {
      case "ui/notifications/initialized": {
        if (initialized || sentContext === undefined) return;
        initialized = true;
        // The call is complete before an app is ever shown, so input and result go together.
        notify("ui/notifications/tool-input", { arguments: options.view.toolInput });
        notify("ui/notifications/tool-result", options.view.toolResult);
        host.updateHostContext();
        return;
      }
      case "ui/notifications/size-changed": {
        const width = typeof params.width === "number" ? params.width : undefined;
        const height = typeof params.height === "number" ? params.height : undefined;
        if (width !== undefined || height !== undefined)
          options.onSize({
            ...(width === undefined ? {} : { width }),
            ...(height === undefined ? {} : { height }),
          });
        return;
      }
      case "ui/notifications/request-teardown":
        options.onRequestTeardown();
        return;
      default:
      // `notifications/message` (logs) and anything unknown are ignored.
    }
  };

  const host: McpAppHost = {
    get initialized() {
      return initialized;
    },
    receive(data) {
      if (disposed) return;
      const message = parseMcpAppMessage(data);
      if (!message) return;
      if (message.kind === "request") handleRequest(message.id, message.method, message.params);
      else if (message.kind === "notification") handleNotification(message.method, message.params);
      else {
        const settle = hostRequests.get(String(message.id));
        hostRequests.delete(String(message.id));
        settle?.();
      }
    },
    updateHostContext() {
      if (!initialized || !sentContext) return;
      const next = options.hostContext();
      const changes: Record<string, unknown> = {};
      for (const key of Object.keys(next))
        if (JSON.stringify(next[key]) !== JSON.stringify(sentContext[key]))
          changes[key] = next[key];
      sentContext = next;
      if (Object.keys(changes).length) notify("ui/notifications/host-context-changed", changes);
    },
    teardown() {
      return new Promise<void>((resolve) => {
        const finish = () => {
          clearTimeout(timer);
          disposed = true;
          resolve();
        };
        if (disposed || !initialized) {
          disposed = true;
          resolve();
          return;
        }
        const id = `aiden-host-${nextHostId++}`;
        hostRequests.set(id, finish);
        const timer = setTimeout(() => {
          hostRequests.delete(id);
          finish();
        }, TEARDOWN_TIMEOUT_MS);
        post({ jsonrpc: "2.0", id, method: "ui/resource-teardown", params: { reason: "closed" } });
      });
    },
    dispose() {
      disposed = true;
    },
  };
  return host;
}
