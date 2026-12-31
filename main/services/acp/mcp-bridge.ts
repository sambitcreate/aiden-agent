/**
 * Loopback MCP server that offers Aiden's own tools to an ACP agent.
 *
 * Adapted from pi-antigravity-acp-provider src/mcp/bridge.ts @ 07e369b (MIT).
 * A tool call never runs here: it is parked and surfaced to Aiden's Pi agent
 * loop as an ordinary tool call, so approvals, hooks and the transcript treat
 * it exactly like a call the model made directly. The server binds 127.0.0.1
 * and requires an unguessable bearer token that only the agent receives.
 */
import type { McpServer } from "@agentclientprotocol/sdk";
import type { JsonObject, Tool } from "@earendil-works/pi-ai";
import { Server } from "@modelcontextprotocol/sdk/server/index.js";
import { StreamableHTTPServerTransport } from "@modelcontextprotocol/sdk/server/streamableHttp.js";
import {
  CallToolRequestSchema,
  ListToolsRequestSchema,
  type CallToolResult,
} from "@modelcontextprotocol/sdk/types.js";
import { randomUUID, timingSafeEqual } from "node:crypto";
import {
  createServer,
  type IncomingMessage,
  type Server as HttpServer,
  type ServerResponse,
} from "node:http";
import { Value } from "typebox/value";

import { VISUAL_TOOL_NAMES_WITH_GUIDE } from "../../../renderer/shared/generative-ui.js";
import { AcpHarnessError } from "./errors.js";
import { registerListeningPort } from "../loopback-ports.js";

/**
 * Room for the largest inline visual (MAX_HTML_ARTIFACT_BYTES, 512 KiB) after
 * JSON escaping in the worst case: every byte a control character written as
 * a six-byte `\u00XX` escape is 3 MiB, plus the request around it.
 */
const BODY_LIMIT = 3.5 * 1024 * 1024;
/**
 * A body over the limit is read and discarded up to this many bytes and for
 * this long, so the 413 that follows reaches a client still sending. Past
 * either, the reply is sent and the connection closed.
 */
const DRAIN_LIMIT = 16 * 1024 * 1024;
const DRAIN_MS = 5_000;
const SCHEMA_LIMIT = 64 * 1024;
const MAX_TOOLS = 64;
/**
 * Offered ahead of the tool cap: the inline-visual tools and their guide. A
 * harness turn declares them last, as preloads, so a cut from the end would
 * drop them first.
 */
const FIRST_TOOL_NAMES: ReadonlySet<string> = new Set(VISUAL_TOOL_NAMES_WITH_GUIDE);
export const BRIDGE_SERVER_NAME = "aiden";
export const BRIDGE_TOOL_PREFIX = "aiden_";

/**
 * Told to every agent that has the bridge. Aiden's instructions name its
 * tools without the prefix (render_artifact, visualize_guide), and an agent
 * would otherwise look for a built-in equivalent that does not exist.
 */
export const BRIDGE_TOOL_NAMING_NOTE =
  `Aiden's own tools come from its \`${BRIDGE_SERVER_NAME}\` MCP server, each named \`${BRIDGE_TOOL_PREFIX}\` followed by the name Aiden's instructions use: render_artifact is \`${BRIDGE_TOOL_PREFIX}render_artifact\`, and visualize_guide is \`${BRIDGE_TOOL_PREFIX}visualize_guide\`. ` +
  `When the instructions name a tool you have under that prefix, call it; for any other tool they name, use your own equivalent.`;

export interface BridgeInvocation {
  id: string;
  name: string;
  arguments: JsonObject;
}

interface BridgeTool {
  mcpName: string;
  hostName: string;
  description: string;
  inputSchema: Record<string, unknown>;
  originalSchema: Tool["parameters"];
}

export interface McpBridgeOptions {
  tools: readonly Tool[];
  onCall(invocation: BridgeInvocation, signal?: AbortSignal): Promise<CallToolResult>;
  /** Tools left off the catalog, reported when that list changes. */
  onOmissions?(omissions: readonly string[]): void;
}

export class AcpMcpBridge {
  omissions: string[] = [];
  private reportedOmissions = "";
  private readonly token = `${randomUUID()}${randomUUID()}`.replace(/-/gu, "");
  private tools: BridgeTool[];
  private server: HttpServer | undefined;
  private url: string | undefined;
  private unregisterPort: (() => void) | undefined;

  constructor(private readonly options: McpBridgeOptions) {
    this.tools = projectTools(options.tools, this.omissions);
    this.reportOmissions();
  }

  get fingerprint(): string {
    return JSON.stringify(this.tools.map((tool) => [tool.mcpName, tool.inputSchema]));
  }

  /**
   * Replace the offered tools in place. ACP fixes a session's MCP servers at
   * creation, so the server stays up and only its catalog changes; a call to
   * a tool that left the catalog is refused.
   */
  setTools(tools: readonly Tool[]): void {
    const omissions: string[] = [];
    this.tools = projectTools(tools, omissions);
    this.omissions = omissions;
    this.reportOmissions();
  }

  private reportOmissions(): void {
    const key = this.omissions.join("\n");
    if (key === this.reportedOmissions) return;
    this.reportedOmissions = key;
    if (this.omissions.length > 0) this.options.onOmissions?.(this.omissions);
  }

  get empty(): boolean {
    return this.tools.length === 0;
  }

  /** Start listening. The catalog may be empty and filled on later turns. */
  async start(): Promise<McpServer> {
    if (this.server && this.url) return this.descriptor();
    const server = createServer((request, response) => {
      void this.handle(request, response).catch(() => {
        if (isResponseClosed(response)) return;
        if (!response.headersSent) response.writeHead(500, { "content-type": "application/json" });
        response.end(
          JSON.stringify({
            jsonrpc: "2.0",
            id: null,
            error: { code: -32603, message: "Bridge error" },
          }),
        );
      });
    });
    server.maxConnections = 8;
    await new Promise<void>((resolve, reject) => {
      server.once("error", reject);
      server.listen(0, "127.0.0.1", () => {
        server.off("error", reject);
        resolve();
      });
    });
    const address = server.address();
    if (!address || typeof address === "string") {
      server.close();
      throw new AcpHarnessError("spawn", "The tool bridge could not start.");
    }
    this.server = server;
    this.unregisterPort = registerListeningPort(server);
    this.url = `http://127.0.0.1:${address.port}/mcp`;
    return this.descriptor();
  }

  async close(): Promise<void> {
    const server = this.server;
    this.server = undefined;
    this.url = undefined;
    this.unregisterPort?.();
    this.unregisterPort = undefined;
    if (!server) return;
    server.closeAllConnections?.();
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }

  private descriptor(): McpServer {
    if (!this.url) throw new AcpHarnessError("spawn", "The tool bridge is not listening.");
    return {
      type: "http",
      name: BRIDGE_SERVER_NAME,
      url: this.url,
      headers: [{ name: "Authorization", value: `Bearer ${this.token}` }],
    };
  }

  private async handle(request: IncomingMessage, response: ServerResponse): Promise<void> {
    if (isResponseClosed(response)) return;
    if (request.url !== "/mcp" || request.method !== "POST") {
      response.writeHead(405).end();
      return;
    }
    if (!validBearer(request.headers.authorization, this.token)) {
      response.writeHead(401).end();
      return;
    }
    const read = await readBody(request);
    if (isResponseClosed(response)) return;
    if (read.tooLarge) {
      // Say why, so the agent can send something smaller instead of retrying.
      const payload = JSON.stringify({
        jsonrpc: "2.0",
        id: null,
        error: {
          code: -32600,
          message: `The tool request is larger than Aiden accepts (${BODY_LIMIT / 1024 / 1024} MiB).`,
        },
      });
      response.writeHead(413, {
        "content-type": "application/json",
        "content-length": Buffer.byteLength(payload),
        connection: "close",
      });
      response.end(payload, () => request.destroy());
      return;
    }
    let body: unknown;
    try {
      body = JSON.parse(read.body.toString("utf8"));
    } catch {
      const payload = JSON.stringify({
        jsonrpc: "2.0",
        id: null,
        error: { code: -32700, message: "Parse error" },
      });
      response.writeHead(400, {
        "content-type": "application/json",
        "content-length": Buffer.byteLength(payload),
      });
      response.end(payload);
      return;
    }
    if (isResponseClosed(response)) return;
    const closed = new AbortController();
    const onClose = () => {
      if (!response.writableFinished) closed.abort();
    };
    response.once("close", onClose);
    const protocol = new Server(
      { name: "aiden-tools", version: "1.0.0" },
      { capabilities: { tools: {} } },
    );
    protocol.setRequestHandler(ListToolsRequestSchema, () => ({
      tools: this.tools.map((tool) => ({
        name: tool.mcpName,
        description: tool.description,
        inputSchema: tool.inputSchema as { type: "object"; properties?: Record<string, object> },
      })),
    }));
    protocol.setRequestHandler(CallToolRequestSchema, async (call) => {
      const tool = this.tools.find((candidate) => candidate.mcpName === call.params.name);
      if (!tool) return toolError("That Aiden tool is not available in this turn.");
      const args = (call.params.arguments ?? {}) as JsonObject;
      try {
        if (!Value.Check(tool.originalSchema, args)) {
          return toolError("The arguments do not match the tool's schema.");
        }
      } catch {
        return toolError("The tool's schema could not validate these arguments.");
      }
      return this.options.onCall(
        {
          id: `acp-${randomUUID()}`,
          name: tool.hostName,
          arguments: args,
        },
        closed.signal,
      );
    });
    const transport = new StreamableHTTPServerTransport({
      sessionIdGenerator: undefined,
      enableJsonResponse: true,
    });
    try {
      await protocol.connect(transport);
      await transport.handleRequest(request, response, body);
    } finally {
      response.off("close", onClose);
      await transport.close();
      await protocol.close();
    }
  }
}

function projectTools(tools: readonly Tool[], omissions: string[]): BridgeTool[] {
  const output: BridgeTool[] = [];
  const names = new Set<string>();
  const ordered = [
    ...tools.filter((tool) => FIRST_TOOL_NAMES.has(tool.name)),
    ...tools.filter((tool) => !FIRST_TOOL_NAMES.has(tool.name)),
  ];
  for (const [index, tool] of ordered.entries()) {
    if (output.length >= MAX_TOOLS) {
      omissions.push(
        `Tool limit ${MAX_TOOLS} reached; left out: ${ordered
          .slice(index)
          .map((left) => left.name)
          .join(", ")}`,
      );
      break;
    }
    const mcpName = `${BRIDGE_TOOL_PREFIX}${tool.name}`
      .replace(/[^a-zA-Z0-9_-]/gu, "_")
      .slice(0, 64);
    if (names.has(mcpName)) {
      omissions.push(`${tool.name}: duplicate projected name`);
      continue;
    }
    const inputSchema = sanitizeSchema(tool.parameters);
    if (
      !inputSchema ||
      inputSchema.type !== "object" ||
      JSON.stringify(inputSchema).length > SCHEMA_LIMIT
    ) {
      omissions.push(`${tool.name}: schema must be a bounded object`);
      continue;
    }
    names.add(mcpName);
    output.push({
      mcpName,
      hostName: tool.name,
      description: tool.description,
      inputSchema,
      originalSchema: tool.parameters,
    });
  }
  return output;
}

const SCALAR_KEYS = [
  "type",
  "title",
  "description",
  "format",
  "pattern",
  "minimum",
  "maximum",
  "minLength",
  "maxLength",
  "minItems",
  "maxItems",
] as const;

/** Reduce a TypeBox schema to the JSON-Schema subset Gemini-style function calling accepts. */
export function sanitizeSchema(value: unknown, depth = 0): Record<string, unknown> | undefined {
  if (depth > 16 || !value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const source = value as Record<string, unknown>;
  const output: Record<string, unknown> = {};
  for (const key of SCALAR_KEYS) {
    const candidate = source[key];
    if (["string", "number", "boolean"].includes(typeof candidate)) output[key] = candidate;
  }
  if (Array.isArray(source.required)) {
    output.required = source.required.filter((item): item is string => typeof item === "string");
  }
  if (Array.isArray(source.enum)) output.enum = source.enum.filter(jsonScalar);
  // TypeBox literals are `const`; a one-value enum keeps them in the subset that has no `const`.
  if (jsonScalar(source.const)) output.enum = [source.const];
  if (jsonValue(source.default)) output.default = source.default;
  if (typeof source.additionalProperties === "boolean") {
    output.additionalProperties = source.additionalProperties;
  } else if (source.additionalProperties && typeof source.additionalProperties === "object") {
    const additional = sanitizeSchema(source.additionalProperties, depth + 1);
    if (additional) output.additionalProperties = additional;
  }
  if (
    source.properties &&
    typeof source.properties === "object" &&
    !Array.isArray(source.properties)
  ) {
    const properties: Record<string, unknown> = {};
    for (const [name, schema] of Object.entries(source.properties as Record<string, unknown>)) {
      const sanitized = sanitizeSchema(schema, depth + 1);
      // An unconstrained property (Type.Unknown, Type.Any) stays described as "any value".
      if (sanitized) properties[name] = sanitized;
      else if (schema && typeof schema === "object" && !Array.isArray(schema))
        properties[name] = {};
    }
    output.properties = properties;
    // A required name must describe a property the agent can see.
    if (Array.isArray(output.required)) {
      output.required = (output.required as string[]).filter((name) =>
        Object.prototype.hasOwnProperty.call(properties, name),
      );
    }
  }
  if (source.items) {
    const items = sanitizeSchema(source.items, depth + 1);
    if (items) output.items = items;
  }
  for (const key of ["anyOf", "oneOf", "allOf"] as const) {
    const variants = source[key];
    if (!Array.isArray(variants)) continue;
    const sanitized = variants
      .map((item) => sanitizeSchema(item, depth + 1))
      .filter((item) => item !== undefined);
    if (sanitized.length) output[key] = sanitized;
  }
  if (output.type === undefined && output.properties !== undefined) output.type = "object";
  if (output.type === undefined && output.items !== undefined) output.type = "array";
  return Object.keys(output).length > 0 ? output : undefined;
}

type BodyRead = { tooLarge: false; body: Buffer } | { tooLarge: true };

/**
 * Read the request body up to BODY_LIMIT. A larger one (by its declared
 * length or as it arrives) is no longer kept: it is drained, within
 * DRAIN_LIMIT and DRAIN_MS, so the client finishes sending and can read the
 * 413. Event listeners, not `for await`, since leaving an async iterator
 * early destroys the socket before any reply could be written.
 */
function readBody(request: IncomingMessage): Promise<BodyRead> {
  const declared = Number(request.headers["content-length"]);
  const known = Number.isSafeInteger(declared) && declared >= 0;
  if (known && declared > DRAIN_LIMIT) return Promise.resolve({ tooLarge: true });
  return new Promise<BodyRead>((resolve, reject) => {
    const chunks: Buffer[] = [];
    let size = 0;
    let tooLarge = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const cleanup = () => {
      clearTimeout(timer);
      request.off("data", onData);
      request.off("end", onEnd);
      request.off("error", onError);
    };
    const giveUp = () => {
      cleanup();
      request.pause();
      resolve({ tooLarge: true });
    };
    const overLimit = () => {
      tooLarge = true;
      chunks.length = 0;
      timer = setTimeout(giveUp, DRAIN_MS);
      timer.unref?.();
    };
    function onData(chunk: Buffer | string) {
      size += typeof chunk === "string" ? Buffer.byteLength(chunk) : chunk.byteLength;
      if (!tooLarge && size > BODY_LIMIT) overLimit();
      if (tooLarge) {
        if (size > DRAIN_LIMIT) giveUp();
        return;
      }
      chunks.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk));
    }
    function onEnd() {
      cleanup();
      resolve(tooLarge ? { tooLarge: true } : { tooLarge: false, body: Buffer.concat(chunks) });
    }
    function onError(error: Error) {
      cleanup();
      reject(error);
    }
    if (known && declared > BODY_LIMIT) overLimit();
    request.on("data", onData);
    request.once("end", onEnd);
    request.once("error", onError);
  });
}

function isResponseClosed(response: ServerResponse): boolean {
  return response.destroyed || response.writableEnded || response.closed;
}

function validBearer(header: string | undefined, token: string): boolean {
  const actual = Buffer.from(header ?? "");
  const expected = Buffer.from(`Bearer ${token}`);
  return actual.byteLength === expected.byteLength && timingSafeEqual(actual, expected);
}

function toolError(text: string): CallToolResult {
  return { content: [{ type: "text", text }], isError: true };
}

function jsonScalar(value: unknown): value is null | string | number | boolean {
  return value === null || ["string", "number", "boolean"].includes(typeof value);
}

function jsonValue(value: unknown): boolean {
  if (jsonScalar(value)) return true;
  if (Array.isArray(value)) return value.every(jsonValue);
  return Boolean(
    value &&
    typeof value === "object" &&
    Object.values(value as Record<string, unknown>).every(jsonValue),
  );
}
