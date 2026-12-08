/**
 * Inline visuals for agent harnesses: an ACP agent reaches render_artifact,
 * render_ui and visualize_guide through Aiden's MCP bridge, with Aiden's
 * guidance, limits and On request rule, the same as a Pi turn.
 */
import assert from "node:assert/strict";
import { request as httpRequest } from "node:http";
import path from "node:path";
import test from "node:test";
import type { AgentTool } from "@earendil-works/pi-agent-core";
import type { AssistantMessage, Message, Tool, ToolResultMessage } from "@earendil-works/pi-ai";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StreamableHTTPClientTransport } from "@modelcontextprotocol/sdk/client/streamableHttp.js";
import { Type } from "typebox";

import type { ChatHtmlArtifactV1 } from "../../../renderer/shared/chat-artifacts.js";
import type { ChatUiVisualV1 } from "../../../renderer/shared/aiden-ui/types.js";
import {
  MAX_HTML_ARTIFACT_BYTES,
  VISUAL_TOOL_NAMES_WITH_GUIDE,
} from "../../../renderer/shared/generative-ui.js";
import { preloadedVisualToolNames } from "../chat-turn-tool-policy.js";
import { createGenerativeUiExtensionRuntime } from "../generative-ui-extension.js";
import { createOnDemandTools } from "../on-demand-tools.js";
import type { PreviewVisualToolOptions } from "../preview-visual-tool.js";
import { AcpHostRegistry } from "./host.js";
import { AcpMcpBridge, BRIDGE_TOOL_NAMING_NOTE } from "./mcp-bridge.js";
import { AcpHarnessRuntime } from "./runtime.js";
import { AcpSessionStore } from "./session-store.js";
import {
  FAKE_FLASH,
  FakeLauncher,
  RecordingHost,
  fakeAgentEnv,
  fakeDefinition,
  readAgentLog,
  tempDir,
  transcript,
  userMessage,
} from "./test-support.js";

interface Chat {
  runtime: AcpHarnessRuntime;
  env: ReturnType<typeof fakeAgentEnv>;
  artifacts: ChatHtmlArtifactV1[];
  uiVisuals: ChatUiVisualV1[];
  /** What this turn executes, by Pi name. */
  executable: Map<string, AgentTool>;
  /** What this turn declares to the model (and so offers on the bridge). */
  declared: Tool[];
  systemPrompt: string;
}

/**
 * A desktop chat whose agent lists the bridge's tools once, when its session
 * starts. `agentHarness` false declares the tools as a Pi turn would.
 */
function chat(
  t: test.TestContext,
  options: {
    agentHarness?: boolean;
    onRequest?: boolean;
    visualize?: boolean;
    capturePreview?: PreviewVisualToolOptions["capture"];
  } = {},
): Chat {
  const dir = tempDir();
  const env = { ...fakeAgentEnv(dir), extra: { FAKE_AGENT_DISCOVER_TOOLS: "1" } };
  const hosts = new AcpHostRegistry();
  hosts.register(new RecordingHost("chat-1", dir));
  const runtime = new AcpHarnessRuntime(
    fakeDefinition,
    new FakeLauncher(env),
    hosts,
    new AcpSessionStore(path.join(dir, "sessions.json")),
  );
  t.after(() => runtime.close());
  const artifacts: ChatHtmlArtifactV1[] = [];
  const uiVisuals: ChatUiVisualV1[] = [];
  const visuals = createGenerativeUiExtensionRuntime({
    artifactNamespace: "stream-1:html",
    onArtifact: (artifact) => {
      artifacts.push(artifact);
    },
    onUiVisual: (visual) => {
      uiVisuals.push(visual);
    },
    ...(options.onRequest ? { onRequest: true } : {}),
    ...(options.visualize ? { preferArtifactThisTurn: true } : {}),
    ...(options.capturePreview
      ? { capturePreview: options.capturePreview, supportsImages: true }
      : {}),
  });
  const everyday: AgentTool = {
    name: "todo",
    label: "To-do",
    description: "Track the steps of a task.",
    parameters: Type.Object({ item: Type.String() }),
    execute: async () => ({ content: [{ type: "text", text: "noted" }], details: null }),
  };
  const onDemand = createOnDemandTools([everyday, ...visuals.extension.tools!]);
  assert.ok(onDemand);
  const tools = onDemand.initialTools(
    [],
    preloadedVisualToolNames({
      visualize: options.visualize === true,
      designCanvas: false,
      agentHarness: options.agentHarness !== false,
    }),
  );
  return {
    runtime,
    env,
    artifacts,
    uiVisuals,
    executable: new Map(tools.map((tool) => [tool.name, tool])),
    declared: tools.map(({ name, description, parameters }) => ({ name, description, parameters })),
    systemPrompt: `You are Aiden.\n\n${visuals.extension.systemPrompt}`,
  };
}

function stream(chat: Chat, messages: Message[]): Promise<AssistantMessage> {
  return chat.runtime
    .stream(FAKE_FLASH, transcript(messages, chat.systemPrompt, chat.declared), {
      sessionId: "chat-1",
    })
    .result();
}

function text(message: AssistantMessage): string {
  return message.content
    .filter((block) => block.type === "text")
    .map((block) => (block as { text: string }).text)
    .join("");
}

/**
 * The agent calls one bridged tool; Aiden's loop runs it (here: the tool's own
 * execute, as Pi would) and the same ACP prompt resumes with its result.
 */
async function callThroughBridge(
  chat: Chat,
  name: string,
  args: Record<string, unknown>,
): Promise<{ reply: string; hostCall?: { name: string; arguments: unknown } }> {
  const prompt = userMessage(`bridge-call:${JSON.stringify({ name, arguments: args })}`);
  const first = await stream(chat, [prompt]);
  if (first.stopReason !== "toolUse") return { reply: text(first) };
  const call = first.content.find((block) => block.type === "toolCall");
  assert.ok(call && call.type === "toolCall");
  const tool = chat.executable.get(call.name);
  assert.ok(tool, `Aiden runs ${call.name}`);
  let result: ToolResultMessage;
  try {
    const output = await tool.execute(call.id, call.arguments as never);
    result = {
      role: "toolResult",
      toolCallId: call.id,
      toolName: call.name,
      content: output.content,
      isError: false,
      timestamp: Date.now(),
    };
  } catch (error) {
    result = {
      role: "toolResult",
      toolCallId: call.id,
      toolName: call.name,
      content: [{ type: "text", text: (error as Error).message }],
      isError: true,
      timestamp: Date.now(),
    };
  }
  const second = await stream(chat, [prompt, first, result]);
  assert.equal(second.stopReason, "stop");
  return { reply: text(second), hostCall: { name: call.name, arguments: call.arguments } };
}

function discovered(chat: Chat): string[] {
  const entry = readAgentLog(chat.env).find((logged) => logged.method === "discoveredTools");
  return (entry?.names as string[] | undefined) ?? [];
}

test("an agent harness draws an inline visual on an ordinary turn, with Aiden's visual guidance", async (t) => {
  const harness = chat(t);
  const html = "<div id='chart'>Revenue up 12%</div>";
  const { reply, hostCall } = await callThroughBridge(harness, "aiden_render_artifact", {
    title: "Revenue",
    html,
  });

  // The visual tools were on the bridge when the agent's session started.
  for (const name of VISUAL_TOOL_NAMES_WITH_GUIDE) {
    assert.ok(discovered(harness).includes(`aiden_${name}`), `aiden_${name} offered`);
  }
  // Aiden's own loop ran render_artifact with the agent's arguments.
  assert.deepEqual(hostCall, {
    name: "render_artifact",
    arguments: { title: "Revenue", html },
  });
  assert.equal(harness.artifacts.length, 1);
  assert.equal(harness.artifacts[0]?.title, "Revenue");
  assert.match(reply, /^ok:Rendered artifact "Revenue" inline/u);

  // The agent was told how to draw and what Aiden's tool names are called on the bridge.
  const context = readAgentLog(harness.env).find((entry) => entry.method === "prompt")
    ?.contextText as string;
  assert.ok(context.includes(BRIDGE_TOOL_NAMING_NOTE));
  assert.match(context, /Aiden can draw inline visuals in this chat/u);
});

test("an agent harness draws with Aiden's native components through render_ui", async (t) => {
  const harness = chat(t);
  const { reply, hostCall } = await callThroughBridge(harness, "aiden_render_ui", {
    title: "Plan",
    markup: "<Visual><Text>Draft, then review.</Text></Visual>",
  });
  assert.equal(hostCall?.name, "render_ui");
  assert.equal(harness.uiVisuals.length, 1);
  assert.match(reply, /^ok:/u);
});

test("an agent harness previews the visual it drew and gets the picture back through the bridge", async (t) => {
  const png = Buffer.from("fake png bytes");
  const captured: string[] = [];
  const harness = chat(t, {
    capturePreview: async (visual) => {
      captured.push(visual.title);
      return { status: "captured", image: { bytes: png, mimeType: "image/png", height: 240 } };
    },
  });
  const drawn = await callThroughBridge(harness, "aiden_render_artifact", {
    title: "Revenue",
    html: "<div>Revenue up 12%</div>",
  });
  assert.match(drawn.reply, /^ok:Rendered artifact/u);

  const { reply, hostCall } = await callThroughBridge(harness, "aiden_preview_visual", {
    title: "Revenue",
  });
  assert.deepEqual(hostCall, { name: "preview_visual", arguments: { title: "Revenue" } });
  assert.deepEqual(captured, ["Revenue"]);
  assert.match(reply, /^ok:.*240px tall/u);
  // The agent received the picture itself, not just the text around it.
  const result = readAgentLog(harness.env).find(
    (entry) => entry.method === "bridgeResult" && entry.name === "aiden_preview_visual",
  );
  const images = (result?.content as { type: string; data?: string; mimeType?: string }[]).filter(
    (block) => block.type === "image",
  );
  assert.deepEqual(images, [
    { type: "image", data: png.toString("base64"), mimeType: "image/png" },
  ]);
});

test("without the harness preload a visual tool only loaded later never reaches an agent that lists tools once", async (t) => {
  const pi = chat(t, { agentHarness: false });
  const { reply } = await callThroughBridge(pi, "aiden_render_artifact", {
    title: "Revenue",
    html: "<p>x</p>",
  });
  assert.ok(discovered(pi).includes("aiden_load_tools"));
  assert.ok(!discovered(pi).includes("aiden_render_artifact"));
  assert.equal(reply, "unknown tool aiden_render_artifact");
  assert.equal(pi.artifacts.length, 0);
});

test("with inline visuals On request, an agent harness turn without /visualize is refused the visual", async (t) => {
  const refused = chat(t, { onRequest: true });
  const { reply } = await callThroughBridge(refused, "aiden_render_artifact", {
    title: "Revenue",
    html: "<p>x</p>",
  });
  assert.match(reply, /^error:render_artifact is not available in this turn/u);
  assert.equal(refused.artifacts.length, 0);

  const requested = chat(t, { onRequest: true, visualize: true });
  const drawn = await callThroughBridge(requested, "aiden_render_artifact", {
    title: "Revenue",
    html: "<p>x</p>",
  });
  assert.match(drawn.reply, /^ok:Rendered artifact/u);
  assert.equal(requested.artifacts.length, 1);
});

async function startBridge(t: test.TestContext, tools: Tool[], calls: string[] = []) {
  const omissions: string[][] = [];
  const bridge = new AcpMcpBridge({
    tools,
    onCall: async (invocation) => {
      calls.push(invocation.name);
      return { content: [{ type: "text", text: "drawn" }] };
    },
    onOmissions: (left) => omissions.push([...left]),
  });
  const descriptor = (await bridge.start()) as {
    url: string;
    headers: { name: string; value: string }[];
  };
  t.after(() => bridge.close());
  const headers = Object.fromEntries(
    descriptor.headers.map((header) => [header.name, header.value]),
  );
  const client = new Client({ name: "test", version: "1.0.0" });
  await client.connect(
    new StreamableHTTPClientTransport(new URL(descriptor.url), { requestInit: { headers } }),
  );
  t.after(() => client.close());
  return { url: new URL(descriptor.url), headers, client, omissions };
}

/** POST a raw body in pieces, optionally without a declared length (chunked), and read the reply. */
function post(
  url: URL,
  headers: Record<string, string>,
  body: Buffer,
  chunked: boolean,
): Promise<{ status: number; body: string }> {
  return new Promise((resolve, reject) => {
    const request = httpRequest(
      url,
      {
        method: "POST",
        headers: {
          ...headers,
          "content-type": "application/json",
          accept: "application/json, text/event-stream",
          ...(chunked ? {} : { "content-length": body.byteLength }),
        },
      },
      (response) => {
        const chunks: Buffer[] = [];
        response.on("data", (chunk: Buffer) => chunks.push(chunk));
        response.on("end", () =>
          resolve({
            status: response.statusCode ?? 0,
            body: Buffer.concat(chunks).toString("utf8"),
          }),
        );
        response.on("error", reject);
      },
    );
    request.on("error", reject);
    for (let offset = 0; offset < body.byteLength; offset += 256 * 1024) {
      request.write(body.subarray(offset, offset + 256 * 1024));
    }
    request.end();
  });
}

test("the bridge accepts the largest inline visual and answers a body over its limit with a 413", async (t) => {
  const visuals = createGenerativeUiExtensionRuntime({ onArtifact: () => undefined });
  const renderArtifact = visuals.extension.tools!.find((tool) => tool.name === "render_artifact")!;
  const calls: string[] = [];
  const { url, headers, client } = await startBridge(t, [renderArtifact], calls);

  // The worst case for JSON: every byte a control character, escaped as \u00XX (six bytes).
  const html = "\u0001".repeat(MAX_HTML_ARTIFACT_BYTES);
  const drawn = await client.callTool({
    name: "aiden_render_artifact",
    arguments: { title: "Big", html },
  });
  assert.equal(drawn.isError, undefined);
  assert.deepEqual(calls, ["render_artifact"]);

  const oversized = Buffer.from(
    JSON.stringify({
      jsonrpc: "2.0",
      id: 1,
      method: "tools/call",
      params: {
        name: "aiden_render_artifact",
        arguments: { title: "Too big", html: "x".repeat(4 * 1024 * 1024) },
      },
    }),
  );
  for (const chunked of [false, true]) {
    const reply = await post(url, headers, oversized, chunked);
    assert.equal(reply.status, 413, chunked ? "chunked" : "with a declared length");
    const parsed = JSON.parse(reply.body) as { error: { message: string } };
    assert.match(parsed.error.message, /larger than Aiden accepts \(3\.5 MiB\)/u);
  }
  assert.deepEqual(calls, ["render_artifact"]);
});

test("past the bridge's 64-tool cap, the visual tools are still offered and the rest are reported", async (t) => {
  const visuals = createGenerativeUiExtensionRuntime({
    onArtifact: () => undefined,
    onUiVisual: () => undefined,
  });
  const filler: Tool[] = Array.from({ length: 70 }, (_, index) => ({
    name: `tool_${index}`,
    description: "Filler",
    parameters: Type.Object({ value: Type.String() }),
  }));
  // A harness turn declares the preloaded visual tools after everything else.
  const { client, omissions } = await startBridge(t, [...filler, ...visuals.extension.tools!]);
  const listed = (await client.listTools()).tools.map((tool) => tool.name);
  assert.equal(listed.length, 64);
  for (const name of VISUAL_TOOL_NAMES_WITH_GUIDE) {
    assert.ok(listed.includes(`aiden_${name}`), `aiden_${name} offered`);
  }
  assert.equal(omissions.length, 1);
  // The reserved visual tools come first, so the filler keeps the slots left.
  const kept = 64 - VISUAL_TOOL_NAMES_WITH_GUIDE.length;
  assert.match(
    omissions[0]![0]!,
    new RegExp(`Tool limit 64 reached; left out: tool_${kept}, .*tool_69$`, "u"),
  );
});
