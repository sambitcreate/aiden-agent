import assert from "node:assert/strict";
import { promises as fs, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import type { ToolCallUpdate } from "@agentclientprotocol/sdk";
import {
  getCurrentSystemPrompt,
  type AssistantMessage,
  type Message,
  type ToolResultMessage,
} from "@earendil-works/pi-ai";
import { Type } from "typebox";

import { createAgentsInstructionRefresher } from "../agents-instructions.js";
import { replaceSecretGroup } from "../../shared/redaction.js";
import { captureRootIdentity } from "./client-files.js";
import { createAcpGenerationHost } from "./generation-host.js";
import { AcpHostRegistry } from "./host.js";
import { BRIDGE_TOOL_NAMING_NOTE } from "./mcp-bridge.js";
import { AcpProcess } from "./process.js";
import { AcpHarnessRuntime } from "./runtime.js";
import { AcpSessionStore } from "./session-store.js";
import { pagesWrittenInChat } from "../design-canvas/written-pages.js";
import { GenerationTimelineProjector } from "../generation-timeline.js";
import { AidenRemoteStreamService } from "../aiden-remote-streams.js";
import {
  FAKE_FLASH,
  FAKE_PRO,
  FakeLauncher,
  RecordingHost,
  fakeAgentEnv,
  fakeDefinition,
  readAgentLog,
  tempDir,
  waitForAgentLog,
  transcript,
  userMessage,
} from "./test-support.js";

interface Harness {
  runtime: AcpHarnessRuntime;
  hosts: AcpHostRegistry;
  launcher: FakeLauncher;
  env: ReturnType<typeof fakeAgentEnv>;
  store: AcpSessionStore;
  dir: string;
}

function harness(dir = tempDir(), env = fakeAgentEnv(dir), options = {}): Harness {
  const hosts = new AcpHostRegistry();
  const launcher = new FakeLauncher(env);
  const store = new AcpSessionStore(path.join(dir, "sessions.json"));
  const runtime = new AcpHarnessRuntime(fakeDefinition, launcher, hosts, store, options);
  return { runtime, hosts, launcher, env, store, dir };
}

async function turn(
  h: Harness,
  messages: Message[],
  options: {
    chatId?: string;
    signal?: AbortSignal;
    reasoning?: "low" | "high";
    model?: typeof FAKE_FLASH;
    tools?: Parameters<typeof transcript>[2];
    systemPrompt?: string;
  } = {},
): Promise<AssistantMessage> {
  const stream = h.runtime.stream(
    options.model ?? FAKE_FLASH,
    transcript(messages, options.systemPrompt ?? "Be helpful.", options.tools ?? []),
    {
      sessionId: options.chatId ?? "chat-1",
      ...(options.signal ? { signal: options.signal } : {}),
      ...(options.reasoning ? { reasoning: options.reasoning } : {}),
    },
  );
  return stream.result();
}

function text(message: AssistantMessage): string {
  return message.content
    .filter((block) => block.type === "text")
    .map((block) => (block as { text: string }).text)
    .join("");
}

/**
 * Aiden's instructions as a fresh session receives them: the fake agent takes
 * HTTP MCP servers, so the bridge's naming note comes before the system prompt.
 */
function hostInstructions(systemPrompt: string, atStart = false): RegExp {
  const escape = (value: string) => value.replace(/[.*+?^${}()|[\]\\]/gu, "\\$&");
  return new RegExp(
    `${atStart ? "^" : ""}# Instructions from Aiden\\n\\n${escape(BRIDGE_TOOL_NAMING_NOTE)}\\n\\n${escape(systemPrompt)}`,
    "u",
  );
}

/** One chat's secret: every generation of chat-1 derives the same AGENTS marker. */
const CHAT_SECRET = Buffer.alloc(32, 7);

async function refreshedAgentsPrompt(globalRoot: string, workspaceRoot: string): Promise<string> {
  const refresher = await createAgentsInstructionRefresher({
    chatSecret: CHAT_SECRET,
    globalRoot,
    workspaceRoot,
    revalidate: async () => {},
    read: (root) => fs.readFile(path.join(root.canonicalPath, "AGENTS.md"), "utf8"),
  });
  const prepared = await refresher.apply({
    messages: [{ role: "system", content: "HOST", timestamp: 0 }],
    tools: [],
  });
  return getCurrentSystemPrompt(prepared.messages);
}

test("300 growing diff updates keep timeline and Remote journal publications bounded and finish with the last line counts", async (t) => {
  const h = harness();
  t.after(() => h.runtime.close());
  const host = new RecordingHost("chat-1", h.dir);
  const remote = new AidenRemoteStreamService({
    now: Date.now,
    cancel: () => true,
    approve: () => true,
  });
  const owner = remote.create("device-1", "stream-1", "chat-1", "turn-1");
  let publishes = 0;
  let running = 0;
  const timeline = new GenerationTimelineProjector("stream-1", (snapshot) => {
    publishes += 1;
    owner.owner.send("chat:timeline", { streamId: "stream-1", timeline: snapshot });
  });
  host.activity = {
    started: (id, name, args) => timeline.toolStarted(id, name, args),
    running: (id) => {
      running += 1;
      timeline.toolRunning(id);
    },
    finished: (id, status, details) =>
      timeline.toolFinished(id, status as "completed" | "failed", details),
  };
  h.hosts.register(host);
  const result = await turn(h, [userMessage("stream-diff")]);
  assert.equal(result.stopReason, "stop");
  assert.equal(publishes, 3);
  assert.equal(running, 31, "initial running update plus 30 checkpoints");
  assert.equal(
    remote.snapshot().streams[0]?.events.filter((event) => event.type === "timeline").length,
    3,
  );
  const step = timeline.snapshot().steps[0];
  assert.ok(step?.kind === "tool");
  assert.equal(step.status, "completed");
  assert.deepEqual(step.lineChanges, { additions: 300, deletions: 1 });
});

type ScriptEntry =
  | (ToolCallUpdate & { sessionUpdate: "tool_call" | "tool_call_update" })
  | { permission: ToolCallUpdate }
  | { write: { path: string; content: string } };
function toolScript(entries: ScriptEntry[]): Message {
  return userMessage(`tool-updates:${JSON.stringify(entries)}`);
}

test("two interleaved tools checkpoint independently and never skip completed or failed after a silent chunk", async (t) => {
  const h = harness();
  t.after(() => h.runtime.close());
  const host = new RecordingHost("chat-1", h.dir);
  h.hosts.register(host);
  const entries: ScriptEntry[] = [
    {
      sessionUpdate: "tool_call",
      toolCallId: "a",
      title: "Edit A",
      kind: "edit",
      status: "in_progress",
    },
    {
      sessionUpdate: "tool_call",
      toolCallId: "b",
      title: "Edit B",
      kind: "edit",
      status: "in_progress",
    },
  ];
  for (let chunk = 1; chunk <= 11; chunk += 1) {
    for (const id of ["a", "b"])
      entries.push({ sessionUpdate: "tool_call_update", toolCallId: id, rawInput: { chunk } });
  }
  entries.push(
    { sessionUpdate: "tool_call_update", toolCallId: "a", status: "completed" },
    { sessionUpdate: "tool_call_update", toolCallId: "b", status: "failed" },
  );
  assert.equal((await turn(h, [toolScript(entries)])).stopReason, "stop");
  assert.deepEqual(
    host.activities
      .filter((event) => event.event === "running")
      .map((event) => event.id.split(":").pop()),
    ["a", "b", "a", "b"],
  );
  assert.deepEqual(
    host.activities.filter((event) => event.event === "finished").map((event) => event.status),
    ["completed", "failed"],
  );
});

test("status, title, text output, and raw output changes report before the next checkpoint", async (t) => {
  const h = harness();
  t.after(() => h.runtime.close());
  const host = new RecordingHost("chat-1", h.dir);
  h.hosts.register(host);
  const update = (fields: ToolCallUpdate): ScriptEntry => ({
    sessionUpdate: "tool_call_update",
    ...fields,
  });
  const message = toolScript([
    {
      sessionUpdate: "tool_call",
      toolCallId: "a",
      title: "Command",
      kind: "execute",
      status: "pending",
    },
    update({ toolCallId: "a", rawInput: { chunk: 1 } }),
    update({ toolCallId: "a", status: "in_progress" }),
    update({ toolCallId: "a", rawInput: { chunk: 2 } }),
    update({ toolCallId: "a", title: "Command progressing" }),
    update({
      toolCallId: "a",
      content: [{ type: "content", content: { type: "text", text: "stdout" } }],
    }),
    update({ toolCallId: "a", rawOutput: { stdout: "result" } }),
    update({ toolCallId: "a", status: "completed" }),
  ]);
  assert.equal((await turn(h, [message])).stopReason, "stop");
  assert.deepEqual(
    host.activities.map((event) => event.event),
    ["started", "running", "running", "running", "running", "finished"],
  );
});

test("a permission after a skipped update still presents its card; subagent and MCP classification are preserved", async (t) => {
  const h = harness();
  t.after(() => h.runtime.close());
  const host = new RecordingHost("chat-1", h.dir);
  h.hosts.register(host);
  const approval = toolScript([
    {
      sessionUpdate: "tool_call",
      toolCallId: "edit",
      title: "Edit",
      kind: "edit",
      status: "pending",
    },
    { sessionUpdate: "tool_call_update", toolCallId: "edit", rawInput: { text: "partial" } },
    {
      permission: {
        toolCallId: "edit",
        title: "Edit",
        kind: "edit",
        locations: [{ path: path.join(h.dir, "notes.txt") }],
      },
    },
    { sessionUpdate: "tool_call_update", toolCallId: "edit", status: "completed" },
  ]);
  const reply = await turn(h, [approval]);
  assert.equal(host.approvals.length, 1);
  assert.deepEqual(host.approvals[0]?.paths, ["notes.txt"]);
  assert.equal(host.approvals[0]?.activityId, host.activities[0]?.id);
  assert.equal(host.activities[host.activities.length - 1]?.status, "completed");
  // Reuse a tool id on the following turn. Its checkpoint counter starts fresh.
  const next = toolScript([
    {
      sessionUpdate: "tool_call",
      toolCallId: "edit",
      title: "Edit",
      kind: "edit",
      status: "in_progress",
    },
    ...Array.from(
      { length: 9 },
      (_, chunk): ScriptEntry => ({
        sessionUpdate: "tool_call_update",
        toolCallId: "edit",
        rawInput: { chunk },
      }),
    ),
    { sessionUpdate: "tool_call_update", toolCallId: "edit", status: "completed" },
  ]);
  const start = host.activities.length;
  await turn(h, [approval, reply, next]);
  assert.deepEqual(
    host.activities.slice(start).map((event) => event.event),
    ["started", "running", "finished"],
  );

  const definition = {
    ...fakeDefinition,
    isSubagentCall: (update: ToolCallUpdate) => update._meta?.subagent === true,
  };
  const runtime = new AcpHarnessRuntime(definition, h.launcher, h.hosts, h.store);
  t.after(() => runtime.close());
  const classified = toolScript([
    {
      sessionUpdate: "tool_call",
      toolCallId: "child",
      title: "Research",
      kind: "other",
      status: "in_progress",
      _meta: { subagent: true },
    },
    { sessionUpdate: "tool_call_update", toolCallId: "child", rawInput: { chunk: 1 } },
    { sessionUpdate: "tool_call_update", toolCallId: "child", status: "completed" },
    {
      sessionUpdate: "tool_call",
      toolCallId: "mcp",
      title: "MCP",
      kind: "other",
      status: "in_progress",
      _meta: { is_mcp_tool_call: true },
    },
    { sessionUpdate: "tool_call_update", toolCallId: "mcp", status: "failed" },
  ]);
  const boundary = host.activities.length;
  await turn({ ...h, runtime }, [classified]);
  const events = host.activities.slice(boundary);
  assert.equal(events[0]?.toolName, "agent_subagents");
  assert.deepEqual(
    events.map((event) => event.event),
    ["started", "running", "finished"],
  );
  assert.equal(events[2]?.status, "completed");
});

test("a turn without a registered host is refused instead of running an unsupervised agent", async () => {
  const h = harness();
  const result = await turn(h, [userMessage("echo:hi")]);
  assert.equal(result.stopReason, "error");
  assert.match(result.errorMessage ?? "", /only in ordinary chats in Aiden Agent/u);
  assert.equal(h.launcher.launches.length, 0);
  await h.runtime.close();
});

test("streams the agent's reply and thinking, and reuses one session per chat", async () => {
  const h = harness();
  const host = new RecordingHost("chat-1", h.dir);
  const unregister = h.hosts.register(host);
  const first = await turn(h, [userMessage("think:hello there")]);
  assert.equal(first.stopReason, "stop");
  assert.equal(text(first), "hello there");
  assert.ok(first.content.some((block) => block.type === "thinking"));
  assert.equal(first.usage.input, 10);
  assert.equal(first.usage.output, 5);

  const second = await turn(h, [userMessage("think:hello there"), first, userMessage("history")]);
  assert.equal(text(second), "prompts:2");
  assert.equal(h.launcher.launches.filter((launch) => launch.purpose === "chat").length, 1);
  unregister();
  await h.runtime.close();
});

test("host instructions reconcile on every turn, including A to B to A, while unchanged instructions reuse the warm session", async (t) => {
  const h = harness();
  t.after(() => h.runtime.close());
  const host = new RecordingHost("chat-1", h.dir);
  h.hosts.register(host);
  const first = await turn(h, [userMessage("echo:one")], { systemPrompt: "INSTRUCTION_A" });
  const unchanged = await turn(h, [userMessage("echo:one"), first, userMessage("prompt-dump")], {
    systemPrompt: "INSTRUCTION_A",
  });
  assert.deepEqual(JSON.parse(text(unchanged)), [{ type: "text", text: "prompt-dump" }]);
  assert.equal(readAgentLog(h.env).filter((entry) => entry.method === "newSession").length, 1);

  const changed = await turn(
    h,
    [
      userMessage("echo:one"),
      first,
      userMessage("prompt-dump"),
      unchanged,
      userMessage("prompt-dump"),
    ],
    { systemPrompt: "INSTRUCTION_B" },
  );
  const changedPrompt = JSON.parse(text(changed)) as Array<{ resource?: { text: string } }>;
  assert.match(changedPrompt[0]?.resource?.text ?? "", hostInstructions("INSTRUCTION_B", true));
  assert.doesNotMatch(changedPrompt[0]?.resource?.text ?? "", hostInstructions("INSTRUCTION_A"));
  assert.equal(readAgentLog(h.env).filter((entry) => entry.method === "newSession").length, 2);

  const reverted = await turn(
    h,
    [
      userMessage("echo:one"),
      first,
      userMessage("prompt-dump"),
      unchanged,
      userMessage("prompt-dump"),
      changed,
      userMessage("prompt-dump"),
    ],
    { systemPrompt: "INSTRUCTION_A" },
  );
  const revertedPrompt = JSON.parse(text(reverted)) as Array<{ resource?: { text: string } }>;
  assert.match(revertedPrompt[0]?.resource?.text ?? "", hostInstructions("INSTRUCTION_A", true));
  assert.equal(readAgentLog(h.env).filter((entry) => entry.method === "newSession").length, 3);
  assert.equal(host.notices.length, 2);
});

test("separate AGENTS refreshers reuse a warm ACP session for the same guidance and rebuild for A to B to A", async (t) => {
  const h = harness();
  t.after(() => h.runtime.close());
  const globalRoot = path.join(h.dir, "global");
  await fs.mkdir(globalRoot);
  const file = path.join(h.dir, "AGENTS.md");
  await fs.writeFile(file, "INSTRUCTION_A");
  const host = new RecordingHost("chat-1", h.dir);
  h.hosts.register(host);

  const firstPrompt = await refreshedAgentsPrompt(globalRoot, h.dir);
  const first = await turn(h, [userMessage("echo:one")], { systemPrompt: firstPrompt });
  const samePrompt = await refreshedAgentsPrompt(globalRoot, h.dir);
  assert.equal(samePrompt, firstPrompt, "a chat's generations send the same AGENTS block");
  const same = await turn(h, [userMessage("echo:one"), first, userMessage("prompt-dump")], {
    systemPrompt: samePrompt,
  });
  assert.deepEqual(JSON.parse(text(same)), [{ type: "text", text: "prompt-dump" }]);
  assert.equal(readAgentLog(h.env).filter((entry) => entry.method === "newSession").length, 1);
  assert.equal(host.notices.length, 0);

  await fs.writeFile(file, "INSTRUCTION_B");
  const changed = await turn(
    h,
    [userMessage("echo:one"), first, userMessage("prompt-dump"), same, userMessage("prompt-dump")],
    {
      systemPrompt: await refreshedAgentsPrompt(globalRoot, h.dir),
    },
  );
  const changedBlocks = JSON.parse(text(changed)) as Array<{ resource?: { text: string } }>;
  assert.match(changedBlocks[0]?.resource?.text ?? "", /INSTRUCTION_B/u);
  assert.equal(readAgentLog(h.env).filter((entry) => entry.method === "newSession").length, 2);

  await fs.writeFile(file, "INSTRUCTION_A");
  const reverted = await turn(
    h,
    [
      userMessage("echo:one"),
      first,
      userMessage("prompt-dump"),
      same,
      userMessage("prompt-dump"),
      changed,
      userMessage("prompt-dump"),
    ],
    {
      systemPrompt: await refreshedAgentsPrompt(globalRoot, h.dir),
    },
  );
  const revertedBlocks = JSON.parse(text(reverted)) as Array<{ resource?: { text: string } }>;
  assert.match(revertedBlocks[0]?.resource?.text ?? "", /INSTRUCTION_A/u);
  assert.equal(readAgentLog(h.env).filter((entry) => entry.method === "newSession").length, 3);
});

test("an AGENTS edit beyond the delivered instruction limit keeps the native ACP session", async (t) => {
  const h = harness();
  t.after(() => h.runtime.close());
  const globalRoot = path.join(h.dir, "global");
  await fs.mkdir(globalRoot);
  const file = path.join(h.dir, "AGENTS.md");
  const body = "x".repeat(4_000);
  await fs.writeFile(file, body);
  h.hosts.register(new RecordingHost("chat-1", h.dir));
  const refresher = await createAgentsInstructionRefresher({
    chatSecret: CHAT_SECRET,
    globalRoot,
    workspaceRoot: h.dir,
    revalidate: async () => {},
    read: (root) => fs.readFile(path.join(root.canonicalPath, "AGENTS.md"), "utf8"),
  });
  const base = {
    messages: [{ role: "system" as const, content: "H".repeat(63_000), timestamp: 0 }],
    tools: [],
  };
  const firstPrompt = getCurrentSystemPrompt((await refresher.apply(base)).messages);
  const first = await turn(h, [userMessage("echo:one")], { systemPrompt: firstPrompt });

  const target = 64_010;
  const bodyStart = firstPrompt.indexOf('"instructions":"') + '"instructions":"'.length;
  assert.ok(bodyStart >= 63_000 && target >= bodyStart && target < bodyStart + body.length);
  await fs.writeFile(
    file,
    `${body.slice(0, target - bodyStart)}y${body.slice(target - bodyStart + 1)}`,
  );
  const secondPrompt = getCurrentSystemPrompt((await refresher.apply(base)).messages);
  assert.equal(firstPrompt.slice(0, 64_000), secondPrompt.slice(0, 64_000));
  assert.equal(firstPrompt[target], "x");
  assert.equal(secondPrompt[target], "y");

  const next = await turn(h, [userMessage("echo:one"), first, userMessage("prompt-dump")], {
    systemPrompt: secondPrompt,
  });
  assert.deepEqual(JSON.parse(text(next)), [{ type: "text", text: "prompt-dump" }]);
  assert.equal(readAgentLog(h.env).filter((entry) => entry.method === "newSession").length, 1);

  await h.runtime.close();
  await h.store.flush();
  const editedBody = `${body.slice(0, target - bodyStart)}yz${body.slice(target - bodyStart + 2)}`;
  await fs.writeFile(file, editedBody);
  const thirdPrompt = getCurrentSystemPrompt((await refresher.apply(base)).messages);
  assert.equal(secondPrompt.slice(0, 64_000), thirdPrompt.slice(0, 64_000));
  const resumed = harness(h.dir, h.env);
  t.after(() => resumed.runtime.close());
  resumed.hosts.register(new RecordingHost("chat-1", h.dir));
  const afterRestart = await turn(
    resumed,
    [userMessage("echo:one"), first, userMessage("prompt-dump"), next, userMessage("prompt-dump")],
    {
      systemPrompt: thirdPrompt,
    },
  );
  assert.deepEqual(JSON.parse(text(afterRestart)), [{ type: "text", text: "prompt-dump" }]);
  assert.equal(
    readAgentLog(h.env).filter((entry) => entry.method === "resumeSession" && entry.known === true)
      .length,
    1,
  );
  assert.equal(readAgentLog(h.env).filter((entry) => entry.method === "newSession").length, 1);
});

test("a saved ACP session resumes across separate AGENTS refreshers when file guidance is unchanged", async (t) => {
  const dir = tempDir();
  const globalRoot = path.join(dir, "global");
  await fs.mkdir(globalRoot);
  await fs.writeFile(path.join(dir, "AGENTS.md"), "INSTRUCTION_A");
  const env = fakeAgentEnv(dir);
  const first = harness(dir, env);
  first.hosts.register(new RecordingHost("chat-1", dir));
  const reply = await turn(first, [userMessage("echo:one")], {
    systemPrompt: await refreshedAgentsPrompt(globalRoot, dir),
  });
  await first.runtime.close();
  await first.store.flush();

  const second = harness(dir, env);
  t.after(() => second.runtime.close());
  const host = new RecordingHost("chat-1", dir);
  second.hosts.register(host);
  const result = await turn(second, [userMessage("echo:one"), reply, userMessage("prompt-dump")], {
    systemPrompt: await refreshedAgentsPrompt(globalRoot, dir),
  });
  assert.deepEqual(JSON.parse(text(result)), [{ type: "text", text: "prompt-dump" }]);
  const log = readAgentLog(env);
  assert.equal(
    log.filter((entry) => entry.method === "resumeSession" && entry.known === true).length,
    1,
  );
  assert.equal(log.filter((entry) => entry.method === "newSession").length, 1);
  assert.equal(host.notices.length, 0);
});

test("a resumed ACP session rebuilds before prompting when saved host instructions changed", async (t) => {
  const dir = tempDir();
  const env = fakeAgentEnv(dir);
  const first = harness(dir, env);
  first.hosts.register(new RecordingHost("chat-1", dir));
  const reply = await turn(first, [userMessage("echo:one")], { systemPrompt: "INSTRUCTION_A" });
  await first.runtime.close();
  await first.store.flush();

  const second = harness(dir, env);
  t.after(() => second.runtime.close());
  second.hosts.register(new RecordingHost("chat-1", dir));
  const result = await turn(second, [userMessage("echo:one"), reply, userMessage("prompt-dump")], {
    systemPrompt: "INSTRUCTION_B",
  });
  const prompt = JSON.parse(text(result)) as Array<{ resource?: { text: string } }>;
  assert.match(prompt[0]?.resource?.text ?? "", hostInstructions("INSTRUCTION_B", true));
  const log = readAgentLog(env);
  assert.equal(log.filter((entry) => entry.method === "resumeSession").length, 1);
  assert.equal(log.filter((entry) => entry.method === "newSession").length, 2);
});

test("selects the native model for Aiden's model and reasoning level, and the mode for the permission", async () => {
  const h = harness();
  const host = new RecordingHost("chat-1", h.dir);
  host.currentPermission = "full";
  h.hosts.register(host);
  await turn(h, [userMessage("echo:a")], { reasoning: "high" });
  await turn(h, [userMessage("echo:a"), userMessage("echo:b")], { model: FAKE_PRO });
  const sets = readAgentLog(h.env).filter((entry) => entry.method === "setConfigOption");
  assert.deepEqual(
    sets.map((entry) => `${entry.configId}=${entry.value}`),
    ["mode=yolo", "model=fake-flash-high", "model=fake-pro"],
  );
  await h.runtime.close();
});

test("a rewound conversation starts a fresh session that receives a reconstruction", async () => {
  const h = harness();
  const host = new RecordingHost("chat-1", h.dir);
  h.hosts.register(host);
  const first = await turn(h, [userMessage("echo:one")]);
  await turn(h, [userMessage("echo:one"), first, userMessage("echo:two")]);
  // The user edits the first message: history no longer matches the session.
  const edited = await turn(h, [userMessage("echo:changed"), userMessage("prompt-dump")]);
  const dump = JSON.parse(text(edited)) as Array<{ type: string; resource?: { text: string } }>;
  assert.equal(dump[0]?.type, "resource");
  assert.match(dump[0]?.resource?.text ?? "", /echo:changed/u);
  assert.match(dump[0]?.resource?.text ?? "", hostInstructions("Be helpful."));
  assert.equal(host.notices.length, 1);
  assert.equal(readAgentLog(h.env).filter((entry) => entry.method === "newSession").length, 2);
  await h.runtime.close();
});

test("native edits go through Aiden's file callback, after Aiden's approval in Ask mode", async (t) => {
  const h = harness();
  t.after(() => h.runtime.close());
  const file = path.join(h.dir, "notes.txt");
  writeFileSync(file, "old line\n");
  const host = new RecordingHost("chat-1", h.dir);
  h.hosts.register(host);
  const result = await turn(h, [userMessage(`edit:${file}`)]);
  assert.equal(text(result), "edit applied");
  assert.equal(readFileSync(file, "utf8"), "new line\n");
  assert.equal(host.approvals.length, 1);
  assert.equal(host.approvals[0]?.kind, "file_change");
  assert.deepEqual(host.approvals[0]?.paths, ["notes.txt"]);
  assert.equal(host.approvals[0]?.warning, "Prompt injection risk");
  assert.equal(host.approvals[0]?.offersAlways, true);
  // The approval names the activity row it belongs to.
  assert.equal(
    host.approvals[0]?.activityId,
    host.activities.find((activity) => activity.event === "started")?.id,
  );
  assert.equal(host.writes.length, 1);
  const started = host.activities.find((activity) => activity.event === "started");
  assert.equal(started?.toolName, "edit_file");
  assert.deepEqual(started?.args, { path: "notes.txt" });
  const finished = host.activities.find((activity) => activity.event === "finished");
  assert.equal(finished?.status, "completed");
  assert.deepEqual(finished?.details, {
    kind: "file_line_changes",
    version: 1,
    additions: 1,
    deletions: 1,
    producedFile: { relativePath: "notes.txt", operation: "edited", bytes: 9 },
  });
});

test(
  "symlinked roots, multiple writes to the same file, diff-less creations, and failed edits preserve exact producedFile provenance",
  { skip: process.platform !== "darwin" && process.platform !== "linux" },
  async (t) => {
    const h = harness();
    t.after(() => h.runtime.close());
    const realWorkspace = path.join(h.dir, "real-workspace");
    const symlinkWorkspace = path.join(h.dir, "linked-workspace");
    await fs.mkdir(realWorkspace, { recursive: true });
    await fs.symlink(realWorkspace, symlinkWorkspace);
    const folderIdentity = await captureRootIdentity(symlinkWorkspace);
    const timeline = new GenerationTimelineProjector("stream-1", () => {});
    const liveWrites: Array<{ relativePath: string; operation: string; bytes: number }> = [];
    const host = createAcpGenerationHost({
      chatId: "chat-1",
      streamId: "stream-1",
      label: "Fake Agent",
      folderPath: symlinkWorkspace,
      folderIdentity,
      scratchDir: path.join(h.dir, "scratch"),
      permission: () => "full",
      timeline,
      requestApproval: async () => "allowed",
      takeApprovalScope: () => undefined,
      onFileWrite: (produced) => liveWrites.push(produced),
    });
    h.hosts.register(host);

    const home = path.join(symlinkWorkspace, "design", "home.html");
    const about = path.join(symlinkWorkspace, "design", "about.html");
    const draft = path.join(symlinkWorkspace, "design", "draft.html");
    const routeHome = path.join(symlinkWorkspace, "src", "routes", "home.tsx");
    const result = await turn(h, [
      toolScript([
        // Diff-less creation reported directly on completion promotes edit_file -> write_file.
        { write: { path: home, content: "<h1>Home</h1>\n" } },
        {
          sessionUpdate: "tool_call",
          toolCallId: "create-home",
          title: "Write home",
          kind: "edit",
          status: "completed",
          locations: [{ path: home }],
        },
        // Route file creation for pagesWrittenInChat (Phase 7, S382).
        {
          write: { path: routeHome, content: "export default function Home() { return null; }\n" },
        },
        {
          sessionUpdate: "tool_call",
          toolCallId: "create-route-home",
          title: "Write route home",
          kind: "edit",
          status: "completed",
          locations: [{ path: routeHome }],
        },
        // Two pipelined edits to the same file before the first completion keep both FIFO entries.
        {
          sessionUpdate: "tool_call",
          toolCallId: "edit-home-1",
          title: "Edit home 1",
          kind: "edit",
          status: "in_progress",
          locations: [{ path: home }],
        },
        {
          sessionUpdate: "tool_call",
          toolCallId: "edit-home-2",
          title: "Edit home 2",
          kind: "edit",
          status: "in_progress",
          locations: [{ path: home }],
        },
        { write: { path: home, content: "<h1>Home v2</h1>\n" } },
        { write: { path: home, content: "<h1>Home v3!</h1>\n" } },
        { sessionUpdate: "tool_call_update", toolCallId: "edit-home-1", status: "completed" },
        { sessionUpdate: "tool_call_update", toolCallId: "edit-home-2", status: "completed" },
        // A creation whose step already started as edit_file keeps parseProducedFile-valid provenance.
        {
          sessionUpdate: "tool_call",
          toolCallId: "create-about",
          title: "Create about",
          kind: "edit",
          status: "in_progress",
          locations: [{ path: about }],
        },
        { write: { path: about, content: "<h1>About</h1>\n" } },
        {
          sessionUpdate: "tool_call_update",
          toolCallId: "create-about",
          status: "completed",
          content: [{ type: "diff", path: about, newText: "<h1>About</h1>\n" }],
        },
        // A failed edit drops its queued write so a subsequent no-op edit cannot claim it.
        {
          sessionUpdate: "tool_call",
          toolCallId: "fail-draft",
          title: "Edit draft",
          kind: "edit",
          status: "in_progress",
          locations: [{ path: draft }],
        },
        { write: { path: draft, content: "<h1>Draft</h1>\n" } },
        { sessionUpdate: "tool_call_update", toolCallId: "fail-draft", status: "failed" },
        {
          sessionUpdate: "tool_call",
          toolCallId: "noop-draft",
          title: "No-op draft",
          kind: "edit",
          status: "completed",
          locations: [{ path: draft }],
          content: [{ type: "diff", path: draft, oldText: "a\n", newText: "b\n" }],
        },
      ]),
    ]);
    assert.equal(result.stopReason, "stop");
    assert.deepEqual(liveWrites, [
      { relativePath: "design/home.html", operation: "written", bytes: 14 },
      { relativePath: "src/routes/home.tsx", operation: "written", bytes: 48 },
      { relativePath: "design/home.html", operation: "edited", bytes: 17 },
      { relativePath: "design/home.html", operation: "edited", bytes: 18 },
      { relativePath: "design/about.html", operation: "written", bytes: 15 },
      { relativePath: "design/draft.html", operation: "written", bytes: 15 },
    ]);
    const finishedTimeline = timeline.finish("completed");
    const toolSteps = finishedTimeline.steps.filter((step) => step.kind === "tool");
    assert.deepEqual(
      toolSteps.map(
        (step) => step.kind === "tool" && [step.toolName, step.status, step.producedFile ?? null],
      ),
      [
        [
          "write_file",
          "completed",
          { relativePath: "design/home.html", operation: "written", bytes: 14 },
        ],
        [
          "write_file",
          "completed",
          { relativePath: "src/routes/home.tsx", operation: "written", bytes: 48 },
        ],
        [
          "edit_file",
          "completed",
          { relativePath: "design/home.html", operation: "edited", bytes: 17 },
        ],
        [
          "edit_file",
          "completed",
          { relativePath: "design/home.html", operation: "edited", bytes: 18 },
        ],
        [
          "edit_file",
          "completed",
          { relativePath: "design/about.html", operation: "edited", bytes: 15 },
        ],
        ["edit_file", "failed", null],
        ["edit_file", "completed", null],
      ],
    );
    assert.deepEqual(
      pagesWrittenInChat([{ timeline: finishedTimeline }], (relativePath) =>
        relativePath.startsWith("src/routes/"),
      ),
      ["src/routes/home.tsx"],
    );
    assert.deepEqual(
      pagesWrittenInChat([{ timeline: finishedTimeline }], () => true),
      ["src/routes/home.tsx"],
    );
  },
);

test("a failed edit forgets only its own write, so a later edit to the same page keeps its provenance", async (t) => {
  const h = harness();
  t.after(() => h.runtime.close());
  const workspace = path.join(h.dir, "workspace");
  await fs.mkdir(path.join(workspace, "design"), { recursive: true });
  const timeline = new GenerationTimelineProjector("stream-1", () => {});
  const host = createAcpGenerationHost({
    chatId: "chat-1",
    streamId: "stream-1",
    label: "Fake Agent",
    folderPath: workspace,
    folderIdentity: await captureRootIdentity(workspace),
    scratchDir: path.join(h.dir, "scratch"),
    permission: () => "full",
    timeline,
    requestApproval: async () => "allowed",
    takeApprovalScope: () => undefined,
  });
  h.hosts.register(host);
  const page = path.join(workspace, "design", "page.html");
  const result = await turn(h, [
    toolScript([
      {
        sessionUpdate: "tool_call",
        toolCallId: "edit-a",
        title: "Edit A",
        kind: "edit",
        status: "in_progress",
        locations: [{ path: page }],
      },
      {
        sessionUpdate: "tool_call",
        toolCallId: "edit-b",
        title: "Edit B",
        kind: "edit",
        status: "in_progress",
        locations: [{ path: page }],
      },
      { write: { path: page, content: "<h1>A</h1>\n" } },
      { write: { path: page, content: "<h1>Page B</h1>\n" } },
      { sessionUpdate: "tool_call_update", toolCallId: "edit-a", status: "failed" },
      { sessionUpdate: "tool_call_update", toolCallId: "edit-b", status: "completed" },
    ]),
  ]);
  assert.equal(result.stopReason, "stop");
  const steps = timeline.finish("completed").steps.filter((step) => step.kind === "tool");
  assert.deepEqual(
    steps.map((step) => step.kind === "tool" && [step.status, step.producedFile ?? null]),
    [
      ["failed", null],
      ["completed", { relativePath: "design/page.html", operation: "edited", bytes: 16 }],
    ],
  );
});

test("a refused edit claims no later write, so the next allowed edit to the same page keeps its provenance", async (t) => {
  const h = harness();
  t.after(() => h.runtime.close());
  const workspace = path.join(h.dir, "workspace");
  await fs.mkdir(path.join(workspace, "design"), { recursive: true });
  const timeline = new GenerationTimelineProjector("stream-1", () => {});
  const answers: Array<"denied" | "allowed"> = ["denied", "allowed"];
  const host = createAcpGenerationHost({
    chatId: "chat-1",
    streamId: "stream-1",
    label: "Fake Agent",
    folderPath: workspace,
    folderIdentity: await captureRootIdentity(workspace),
    scratchDir: path.join(h.dir, "scratch"),
    permission: () => "ask",
    timeline,
    requestApproval: async () => answers.shift() ?? "denied",
    takeApprovalScope: () => undefined,
  });
  h.hosts.register(host);
  const page = path.join(workspace, "design", "page.html");
  const result = await turn(h, [
    toolScript([
      {
        permission: {
          toolCallId: "refused",
          title: "Edit page",
          kind: "edit",
          locations: [{ path: page }],
        },
      },
      {
        sessionUpdate: "tool_call",
        toolCallId: "allowed",
        title: "Edit page",
        kind: "edit",
        status: "in_progress",
        locations: [{ path: page }],
      },
      {
        permission: {
          toolCallId: "allowed",
          title: "Edit page",
          kind: "edit",
          locations: [{ path: page }],
        },
      },
      { write: { path: page, content: "<h1>Page</h1>\n" } },
      { sessionUpdate: "tool_call_update", toolCallId: "allowed", status: "completed" },
    ]),
  ]);
  assert.equal(result.stopReason, "stop");
  const steps = timeline.finish("completed").steps.filter((step) => step.kind === "tool");
  assert.deepEqual(
    steps.map((step) => step.kind === "tool" && [step.status, step.producedFile ?? null]),
    [
      ["blocked", null],
      ["completed", { relativePath: "design/page.html", operation: "edited", bytes: 14 }],
    ],
  );
});

test("a denied approval leaves the file untouched and marks the activity blocked", async () => {
  const h = harness();
  const file = path.join(h.dir, "notes.txt");
  writeFileSync(file, "old line\n");
  const host = new RecordingHost("chat-1", h.dir);
  host.approvalAnswer = "reject";
  h.hosts.register(host);
  const result = await turn(h, [userMessage(`edit:${file}`)]);
  assert.equal(text(result), "edit denied");
  assert.equal(readFileSync(file, "utf8"), "old line\n");
  assert.ok(
    host.activities.some(
      (activity) => activity.event === "finished" && activity.status === "blocked",
    ),
  );
  await h.runtime.close();
});

test("read-only chats refuse native commands without asking", async () => {
  const h = harness();
  const file = path.join(h.dir, "notes.txt");
  writeFileSync(file, "old line\n");
  const host = new RecordingHost("chat-1", h.dir);
  host.currentPermission = "read-only";
  h.hosts.register(host);
  const execResult = await turn(h, [userMessage("exec")]);
  assert.equal(text(execResult), "command denied");
  assert.equal(host.approvals.length, 0);
  await h.runtime.close();
});

test("file callbacks are confined to the chat's folder", async () => {
  const h = harness();
  const outside = path.join(tempDir(), "secret.txt");
  writeFileSync(outside, "secret");
  const host = new RecordingHost("chat-1", h.dir);
  h.hosts.register(host);
  const result = await turn(h, [userMessage(`read:${outside}`)]);
  assert.match(text(result), /^read refused:/u);
  await h.runtime.close();
});

test("agent questions delivered as permission requests reach Aiden's question prompt", async () => {
  const h = harness();
  const host = new RecordingHost("chat-1", h.dir);
  h.hosts.register(host);
  const result = await turn(h, [userMessage("question")]);
  assert.equal(text(result), "answer:blue");
  assert.equal(host.questions[0]?.title, "Which color?");
  assert.deepEqual(
    host.questions[0]?.options.map((option) => option.label),
    ["Red", "Blue"],
  );
  assert.equal(host.approvals.length, 0);
  await h.runtime.close();
});

test("bridged Aiden tools run through the Pi tool loop and the same ACP prompt resumes", async () => {
  const h = harness();
  const host = new RecordingHost("chat-1", h.dir);
  h.hosts.register(host);
  const tools = [
    {
      name: "lookup",
      description: "Look something up",
      parameters: Type.Object({ value: Type.String() }),
    },
  ];
  const first = await turn(h, [userMessage("bridge:aiden_lookup")], { tools });
  assert.equal(first.stopReason, "toolUse");
  const call = first.content.find((block) => block.type === "toolCall");
  assert.ok(call && call.type === "toolCall");
  assert.equal(call.name, "lookup");
  assert.deepEqual(call.arguments, { value: "hello" });
  // MCP activity is not duplicated as a native row: Aiden renders the real call.
  assert.equal(host.activities.length, 0);

  const result: ToolResultMessage = {
    role: "toolResult",
    toolCallId: call.id,
    toolName: call.name,
    content: [{ type: "text", text: "found it" }],
    isError: false,
    timestamp: Date.now(),
  };
  const second = await turn(h, [userMessage("bridge:aiden_lookup"), first, result], { tools });
  assert.equal(second.stopReason, "stop");
  assert.equal(text(second), "bridge:found it");
  assert.equal(readAgentLog(h.env).filter((entry) => entry.method === "prompt").length, 1);
  const listed = readAgentLog(h.env).find((entry) => entry.method === "bridgeTools");
  assert.deepEqual(listed?.names, ["aiden_lookup"]);
  await h.runtime.close();
});

test("a host instruction refresh during a bridged tool rebuilds before its result reaches ACP", async (t) => {
  const h = harness();
  t.after(() => h.runtime.close());
  h.hosts.register(new RecordingHost("chat-1", h.dir));
  const first = await turn(h, [userMessage("bridge:aiden_lookup")], {
    tools: lookupTools,
    systemPrompt: "INSTRUCTION_A",
  });
  assert.equal(first.stopReason, "toolUse");
  const result = await turn(
    h,
    [userMessage("bridge:aiden_lookup"), first, toolResultFor(first, "found it")],
    {
      tools: lookupTools,
      systemPrompt: "INSTRUCTION_B",
    },
  );
  assert.equal(result.stopReason, "stop");
  const prompts = readAgentLog(h.env).filter((entry) => entry.method === "prompt");
  assert.equal(prompts.length, 2);
  assert.notEqual(prompts[0]?.sessionId, prompts[1]?.sessionId);
  assert.match(String(prompts[1]?.contextText), hostInstructions("INSTRUCTION_B", true));
  assert.equal(readAgentLog(h.env).filter((entry) => entry.method === "newSession").length, 2);
});

test("Stop cancels the agent's turn and reports an aborted message", async () => {
  const h = harness();
  const host = new RecordingHost("chat-1", h.dir);
  h.hosts.register(host);
  const controller = new AbortController();
  const pending = turn(h, [userMessage("slow")], { signal: controller.signal });
  await waitForAgentLog(h.env, (entry) => entry.method === "prompt" && entry.text === "slow");
  controller.abort();
  const result = await pending;
  assert.equal(result.stopReason, "aborted");
  assert.ok(readAgentLog(h.env).some((entry) => entry.method === "cancel"));
  await h.runtime.close();
});

test("a crashed agent fails the turn, and the next turn starts a new process", async () => {
  const h = harness();
  const host = new RecordingHost("chat-1", h.dir);
  h.hosts.register(host);
  const crashed = await turn(h, [userMessage("crash")]);
  assert.equal(crashed.stopReason, "error");
  assert.match(crashed.errorMessage ?? "", /stopped unexpectedly/u);
  const next = await turn(h, [userMessage("echo:again")]);
  assert.equal(text(next), "again");
  assert.equal(h.launcher.launches.filter((launch) => launch.purpose === "chat").length, 2);
  await h.runtime.close();
});

test("a crashed agent surfaces prioritized redacted stderr cause and recovers on the next turn", async (t) => {
  const group = "test:acp-runtime-crash-stderr";
  const opaque = "runtime-crash-opaque-secret-6612";
  t.after(() => replaceSecretGroup(group, []));
  replaceSecretGroup(group, [opaque]);

  const h = harness();
  t.after(() => h.runtime.close());
  const host = new RecordingHost("chat-1", h.dir);
  h.hosts.register(host);

  const panicStderr = [
    `\x1b[31mpanic: upstream failed at https://u:p@internal.example/v1 Bearer secret_tok_4422 ${opaque}\x1b[0m`,
    "goroutine 1 [running]:",
    "main.runTurn()",
    "\t/app/turn.go:42 +0x1a",
  ].join("\n");
  const crashedPanic = await turn(h, [userMessage(`crash:${panicStderr}`)]);
  assert.equal(crashedPanic.stopReason, "error");
  assert.match(
    crashedPanic.errorMessage ?? "",
    /^The agent stopped unexpectedly \(code 3\)\. panic: upstream failed/u,
  );
  assert.equal((crashedPanic.errorMessage ?? "").includes("\x1b["), false);
  assert.doesNotMatch(
    crashedPanic.errorMessage ?? "",
    /goroutine 1|internal\.example|secret_tok_4422|runtime-crash-opaque-secret-6612/u,
  );

  const oomStderr = [
    "fatal error: runtime: out of memory",
    "runtime stack:",
    "runtime.throw()",
  ].join("\n");
  const crashedOom = await turn(h, [userMessage(`crash:${oomStderr}`)]);
  assert.equal(crashedOom.stopReason, "error");
  assert.equal(
    crashedOom.errorMessage,
    "The agent stopped unexpectedly (code 3). fatal error: runtime: out of memory",
  );

  const recovered = await turn(h, [userMessage("echo:back-online")]);
  assert.equal(text(recovered), "back-online");
  assert.equal(h.launcher.launches.filter((launch) => launch.purpose === "chat").length, 3);
});

test("a crashed agent with empty stderr keeps the concise exit-code message", async (t) => {
  const dir = tempDir();
  const env = { ...fakeAgentEnv(dir), extra: { FAKE_AGENT_QUIET_STDERR: "1" } };
  const h = harness(dir, env);
  t.after(() => h.runtime.close());
  h.hosts.register(new RecordingHost("chat-1", h.dir));

  const crashed = await turn(h, [userMessage("crash")]);
  assert.equal(crashed.stopReason, "error");
  assert.equal(crashed.errorMessage, "The agent stopped unexpectedly (code 3).");
});

test("after a restart the chat resumes its saved agent session instead of rebuilding", async () => {
  const dir = tempDir();
  const env = fakeAgentEnv(dir);
  const first = harness(dir, env);
  first.hosts.register(new RecordingHost("chat-1", dir));
  const reply = await turn(first, [userMessage("echo:one")]);
  await first.runtime.close();
  await first.store.flush();

  const second = harness(dir, env);
  const host = new RecordingHost("chat-1", dir);
  second.hosts.register(host);
  const result = await turn(second, [userMessage("echo:one"), reply, userMessage("history")]);
  assert.equal(text(result), "prompts:2");
  assert.ok(
    readAgentLog(env).some((entry) => entry.method === "resumeSession" && entry.known === true),
  );
  assert.equal(host.notices.length, 0);
  await second.runtime.close();
});

test("sessions closed mid-turn are not resumed, so the interrupted prompt is never sent to them again", async (t) => {
  const h = harness();
  t.after(() => h.runtime.close());
  h.hosts.register(new RecordingHost("chat-1", h.dir));
  const reply = await turn(h, [userMessage("echo:one")]);
  assert.ok(h.store.get("chat-1"), "a finished turn saves its session");
  const interrupted = turn(h, [userMessage("echo:one"), reply, userMessage("slow")]);
  await waitForAgentLog(h.env, (entry) => entry.method === "prompt" && entry.text === "slow");
  // Quit, sign-out and runtime removal close sessions while keeping idle ones resumable.
  await h.runtime.closeSessions();
  assert.notEqual((await interrupted).stopReason, "stop");
  assert.equal(
    h.store.get("chat-1"),
    undefined,
    "the record predates the prompt the agent already received",
  );

  await turn(h, [userMessage("echo:one"), reply, userMessage("slow"), userMessage("history")]);
  const log = readAgentLog(h.env);
  const slow = log.find((entry) => entry.method === "prompt" && entry.text === "slow");
  const prompts = log.filter((entry) => entry.method === "prompt");
  const last = prompts[prompts.length - 1];
  assert.equal(log.filter((entry) => entry.method === "resumeSession").length, 0);
  assert.notEqual(last?.sessionId, slow?.sessionId, "the next turn starts a new session");
});

test("at most the configured number of idle sessions stay alive", async () => {
  const h = harness(undefined, undefined, { maxLiveSessions: 1 });
  h.hosts.register(new RecordingHost("chat-a", h.dir));
  h.hosts.register(new RecordingHost("chat-b", h.dir));
  await turn(h, [userMessage("echo:a")], { chatId: "chat-a" });
  await turn(h, [userMessage("echo:b")], { chatId: "chat-b" });
  assert.equal(h.runtime.liveCount, 1);
  assert.equal(h.launcher.processes.filter((process) => process.alive).length, 1);
  await h.runtime.close();
});

function toolResultFor(message: AssistantMessage, textValue: string): ToolResultMessage {
  const call = message.content.find((block) => block.type === "toolCall");
  assert.ok(call && call.type === "toolCall", "expected a tool call");
  return {
    role: "toolResult",
    toolCallId: call.id,
    toolName: call.name,
    content: [{ type: "text", text: textValue }],
    isError: false,
    timestamp: Date.now(),
  };
}

const lookupTools = [
  {
    name: "lookup",
    description: "Look something up",
    parameters: Type.Object({ value: Type.String() }),
  },
];

test("a message sent mid-turn is answered in the same turn, then not repeated", async () => {
  const h = harness();
  h.hosts.register(new RecordingHost("chat-1", h.dir));
  const first = await turn(h, [userMessage("bridge:aiden_lookup")], { tools: lookupTools });
  const result = toolResultFor(first, "found it");
  const steer = userMessage("echo:steer this way");
  const second = await turn(h, [userMessage("bridge:aiden_lookup"), first, result, steer], {
    tools: lookupTools,
  });
  assert.equal(text(second), "bridge:found itsteer this way");
  assert.equal(readAgentLog(h.env).filter((entry) => entry.method === "prompt").length, 2);
  const third = await turn(
    h,
    [userMessage("bridge:aiden_lookup"), first, result, steer, second, userMessage("prompt-dump")],
    { tools: lookupTools },
  );
  assert.doesNotMatch(
    text(third),
    /steer this way/u,
    "the agent already answered it; nothing is replayed",
  );
  await h.runtime.close();
});

test("a continuation stops when the folder's permission can no longer be enforced natively", async () => {
  const dir = tempDir();
  const env = fakeAgentEnv(dir);
  const hosts = new AcpHostRegistry();
  const definition = {
    ...fakeDefinition,
    // An agent whose only approval mode Aiden cannot select.
    nativeModeFor: (permission: string) => (permission === "full" ? "yolo" : "unsupported-mode"),
  };
  const runtime = new AcpHarnessRuntime(
    definition,
    new FakeLauncher(env),
    hosts,
    new AcpSessionStore(path.join(dir, "s.json")),
  );
  const host = new RecordingHost("chat-1", dir);
  host.currentPermission = "full";
  hosts.register(host);
  const h = {
    runtime,
    hosts,
    launcher: new FakeLauncher(env),
    env,
    store: new AcpSessionStore(path.join(dir, "x.json")),
    dir,
  };
  const first = await turn(h, [userMessage("bridge:aiden_lookup")], { tools: lookupTools });
  assert.equal(first.stopReason, "toolUse");
  host.currentPermission = "ask";
  const second = await turn(
    h,
    [userMessage("bridge:aiden_lookup"), first, toolResultFor(first, "x")],
    { tools: lookupTools },
  );
  assert.equal(second.stopReason, "error");
  assert.match(second.errorMessage ?? "", /approval mode/u);
  // session/cancel is a notification; give it a moment to reach the agent.
  for (
    let attempt = 0;
    attempt < 50 && !readAgentLog(env).some((entry) => entry.method === "cancel");
    attempt += 1
  ) {
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  assert.ok(readAgentLog(env).some((entry) => entry.method === "cancel"));
  await runtime.close();
});

test("a bridged call that arrives after the stream ended is shown on the next stream", async () => {
  const h = harness();
  h.hosts.register(new RecordingHost("chat-1", h.dir));
  const messages: Message[] = [userMessage("bridge-late:aiden_lookup")];
  const first = await turn(h, messages, { tools: lookupTools });
  assert.equal(first.stopReason, "toolUse");
  messages.push(first, toolResultFor(first, "one"));
  const second = await turn(h, messages, { tools: lookupTools });
  assert.equal(
    second.stopReason,
    "toolUse",
    "the late call is announced instead of killing the session",
  );
  messages.push(second, toolResultFor(second, "two"));
  const third = await turn(h, messages, { tools: lookupTools });
  assert.equal(text(third), "bridge-late:one,two");
  assert.equal(h.launcher.launches.length, 1);
  await h.runtime.close();
});

test("a tool result arriving after the agent gave up does not hang the next stream", async () => {
  const h = harness();
  h.hosts.register(new RecordingHost("chat-1", h.dir));
  const messages: Message[] = [userMessage("bridge-abandon:aiden_lookup")];
  const first = await turn(h, messages, { tools: lookupTools });
  assert.equal(first.stopReason, "toolUse");
  await new Promise((resolve) => setTimeout(resolve, 600));
  messages.push(first, toolResultFor(first, "late"));
  const second = await turn(h, messages, { tools: lookupTools });
  assert.equal(second.stopReason, "stop");
  await h.runtime.close();
});

test("after a clean Stop the same agent session continues", async () => {
  const h = harness();
  h.hosts.register(new RecordingHost("chat-1", h.dir));
  const controller = new AbortController();
  const pending = turn(h, [userMessage("slow")], { signal: controller.signal });
  await waitForAgentLog(h.env, (entry) => entry.method === "prompt" && entry.text === "slow");
  controller.abort();
  const stopped = await pending;
  assert.equal(stopped.stopReason, "aborted");
  const next = await turn(h, [userMessage("slow"), stopped, userMessage("history")]);
  assert.equal(text(next), "prompts:2");
  assert.equal(h.launcher.launches.length, 1);
  await h.runtime.close();
});

test("sessions started at the same time evict an idle one instead of exceeding the limit", async (t) => {
  const h = harness(undefined, undefined, { maxLiveSessions: 2 });
  t.after(() => h.runtime.close());
  for (const chat of ["chat-a", "chat-b", "chat-c"])
    h.hosts.register(new RecordingHost(chat, h.dir));
  await turn(h, [userMessage("echo:a")], { chatId: "chat-a" });
  await Promise.all([
    turn(h, [userMessage("echo:b")], { chatId: "chat-b" }),
    turn(h, [userMessage("echo:c")], { chatId: "chat-c" }),
  ]);
  assert.equal(h.runtime.liveCount, 2);
  assert.equal(h.launcher.processes.filter((process) => process.alive).length, 2);
});

test("eviction never closes a session that is mid-turn", async () => {
  const h = harness(undefined, undefined, { maxLiveSessions: 1 });
  h.hosts.register(new RecordingHost("chat-a", h.dir));
  h.hosts.register(new RecordingHost("chat-b", h.dir));
  const controller = new AbortController();
  const busy = turn(h, [userMessage("slow")], { chatId: "chat-a", signal: controller.signal });
  await waitForAgentLog(h.env, (entry) => entry.method === "prompt" && entry.text === "slow");
  await turn(h, [userMessage("echo:b")], { chatId: "chat-b" });
  assert.equal(h.runtime.liveCount, 2);
  controller.abort();
  assert.equal((await busy).stopReason, "aborted");
  await h.runtime.close();
});

test("writes the user did not approve are refused in Ask, and every write is refused when read-only", async () => {
  const h = harness();
  const file = path.join(h.dir, "notes.txt");
  writeFileSync(file, "old line\n");
  const host = new RecordingHost("chat-1", h.dir);
  h.hosts.register(host);
  const asked = await turn(h, [userMessage(`write:${file}`)]);
  assert.match(text(asked), /^write refused:/u);
  host.currentPermission = "read-only";
  const readOnly = await turn(h, [
    userMessage(`write:${file}`),
    asked,
    userMessage(`write:${file}`),
  ]);
  assert.match(text(readOnly), /^write refused:/u);
  assert.equal(readFileSync(file, "utf8"), "old line\n");
  host.currentPermission = "full";
  const full = await turn(h, [
    userMessage(`write:${file}`),
    asked,
    userMessage(`write:${file}`),
    readOnly,
    userMessage(`write:${file}`),
  ]);
  assert.equal(text(full), "wrote");
  await h.runtime.close();
});

test("a message sent mid-turn stays owed across further tool calls and is answered", async () => {
  const h = harness();
  h.hosts.register(new RecordingHost("chat-1", h.dir));
  const messages: Message[] = [userMessage("bridge-late:aiden_lookup")];
  const first = await turn(h, messages, { tools: lookupTools });
  messages.push(first, toolResultFor(first, "one"), userMessage("echo:STEER"));
  const second = await turn(h, messages, { tools: lookupTools });
  assert.equal(second.stopReason, "toolUse", "the agent's second call still arrives");
  messages.push(second, toolResultFor(second, "two"));
  const third = await turn(h, messages, { tools: lookupTools });
  assert.match(text(third), /STEER$/u);
  assert.equal(readAgentLog(h.env).filter((entry) => entry.method === "prompt").length, 2);
  await h.runtime.close();
});

test("text the agent streams after Stop never appears in the next reply", async () => {
  const h = harness();
  h.hosts.register(new RecordingHost("chat-1", h.dir));
  const controller = new AbortController();
  const pending = turn(h, [userMessage("slow")], { signal: controller.signal });
  await waitForAgentLog(h.env, (entry) => entry.method === "prompt" && entry.text === "slow");
  controller.abort();
  const stopped = await pending;
  const next = await turn(h, [userMessage("slow"), stopped, userMessage("echo:fresh")]);
  assert.equal(text(next), "fresh");
  await h.runtime.close();
});

test("a message owed when the turn is stopped is delivered exactly once by the next turn", async () => {
  const h = harness();
  h.hosts.register(new RecordingHost("chat-1", h.dir));
  const messages: Message[] = [userMessage("bridge-late:aiden_lookup")];
  const first = await turn(h, messages, { tools: lookupTools });
  messages.push(first, toolResultFor(first, "one"), userMessage("echo:STEER"));
  const second = await turn(h, messages, { tools: lookupTools });
  assert.equal(second.stopReason, "toolUse");
  // Pi's loop stops without returning the second result (as after a Stop):
  // the next user message arrives instead.
  messages.push(second, userMessage("prompt-dump"));
  const third = await turn(h, messages, { tools: lookupTools });
  const delivered = text(third).split("STEER").length - 1;
  assert.equal(delivered, 1, text(third));
  await h.runtime.close();
});

test("signing out stops every agent process and refuses new ones until it finishes", async () => {
  const h = harness();
  h.hosts.register(new RecordingHost("chat-1", h.dir));
  await turn(h, [userMessage("echo:before")]);
  assert.equal(h.runtime.liveCount, 1);
  const reopen = await h.runtime.closeAdmission();
  assert.equal(h.runtime.liveCount, 0);
  assert.ok(h.launcher.processes.every((process) => !process.alive));
  const refused = await turn(h, [userMessage("echo:during")]);
  assert.match(refused.errorMessage ?? "", /signing out/u);
  await assert.rejects(h.runtime.discoverModels(h.dir), /signing out/u);
  reopen();
  const after = await turn(h, [userMessage("echo:after")]);
  assert.equal(text(after), "after");
  await h.runtime.close();
});

test("a bridged tool that outlives its timeout ends the agent's turn cleanly; its late result starts a fresh prompt", async () => {
  const h = harness(undefined, undefined, { toolTimeoutMs: 200 });
  h.hosts.register(new RecordingHost("chat-1", h.dir));
  const messages: Message[] = [userMessage("bridge:aiden_lookup")];
  const first = await turn(h, messages, { tools: lookupTools });
  assert.equal(first.stopReason, "toolUse");
  // The bridge timeout cancels the agent's turn; wait for that, not a clock.
  await waitForAgentLog(h.env, (entry) => entry.method === "cancel");
  messages.push(first, toolResultFor(first, "late result"));
  const second = await turn(h, messages, { tools: lookupTools });
  assert.equal(second.stopReason, "stop", second.errorMessage);
  assert.doesNotMatch(
    text(second),
    /did not finish in time/u,
    "the abandoned turn's text is not mixed in",
  );
  assert.equal(readAgentLog(h.env).filter((entry) => entry.method === "prompt").length, 2);
  await h.runtime.close();
});

test("sign-out waits for a catalog launch that was still starting and stops it", async () => {
  const dir = tempDir();
  const env = fakeAgentEnv(dir);
  const inner = new FakeLauncher(env);
  let release!: () => void;
  const gate = new Promise<void>((resolve) => {
    release = resolve;
  });
  const slowLauncher = {
    async launch(purpose: Parameters<FakeLauncher["launch"]>[0], cwd: string) {
      await gate;
      return inner.launch(purpose, cwd);
    },
  };
  const runtime = new AcpHarnessRuntime(
    fakeDefinition,
    slowLauncher,
    new AcpHostRegistry(),
    new AcpSessionStore(path.join(dir, "s.json")),
  );
  const discovery = runtime.discoverModels(dir).catch((error: unknown) => error);
  await new Promise((resolve) => setTimeout(resolve, 20));
  const closing = runtime.closeAdmission();
  release();
  const reopen = await closing;
  assert.ok(inner.processes.length <= 1);
  assert.ok(
    inner.processes.every((process) => !process.alive),
    "no process from before sign-out survives",
  );
  assert.match(String(await discovery), /signing out/u);
  reopen();
  await runtime.close();
});

test("closing the runtime at quit stops a catalog run whose agent never answers", async () => {
  const dir = tempDir();
  const processes: AcpProcess[] = [];
  // An agent that starts but never answers initialize.
  const silentLauncher = {
    async launch(_purpose: string, cwd: string) {
      const process = new AcpProcess({
        command: globalThis.process.execPath,
        args: ["-e", "setInterval(() => {}, 1000)"],
        cwd,
        env: { PATH: globalThis.process.env.PATH ?? "" },
      });
      processes.push(process);
      return { process, dispose: () => process.close() };
    },
  };
  const runtime = new AcpHarnessRuntime(
    fakeDefinition,
    silentLauncher,
    new AcpHostRegistry(),
    new AcpSessionStore(path.join(dir, "s.json")),
  );
  const discovery = runtime.discoverModels(dir).then(
    () => "resolved",
    (error: unknown) => error,
  );
  // Let the launch finish so the catalog run is waiting on the agent.
  await new Promise((resolve) => setTimeout(resolve, 100));
  await runtime.close();
  assert.ok(
    processes.length === 1 && !processes[0]!.alive,
    "the catalog agent stopped with the runtime",
  );
  let timer: NodeJS.Timeout | undefined;
  const settled = await Promise.race([
    discovery,
    new Promise((resolve) => {
      timer = setTimeout(() => resolve("still waiting"), 3_000);
    }),
  ]).finally(() => clearTimeout(timer));
  assert.ok(settled instanceof Error, String(settled));
});

test("an idle agent between turns cannot read the chat's files", async () => {
  const h = harness();
  const file = path.join(h.dir, "notes.txt");
  writeFileSync(file, "private");
  h.hosts.register(new RecordingHost("chat-1", h.dir));
  const reply = await turn(h, [userMessage(`read-later:${file}`)]);
  assert.equal(text(reply), "scheduled");
  await waitForAgentLog(h.env, (entry) => entry.method === "lateRead");
  assert.equal(readAgentLog(h.env).find((entry) => entry.method === "lateRead")?.ok, false);
  await h.runtime.close();
});

test("disconnecting a bridged tool call clears pendingTools, cancels the orphaned turn, and allows idle eviction", async (t) => {
  const h = harness(undefined, undefined, {
    toolTimeoutMs: 60_000,
    idleTimeoutMs: 150,
    maxLiveSessions: 1,
  });
  t.after(() => h.runtime.close());
  h.hosts.register(new RecordingHost("chat-1", h.dir));
  const first = await turn(h, [userMessage("bridge-disconnect:aiden_lookup")], {
    tools: lookupTools,
  });
  assert.equal(first.stopReason, "toolUse");
  await waitForAgentLog(h.env, (entry) => entry.method === "bridgeDisconnected");
  await waitForAgentLog(h.env, (entry) => entry.method === "cancel");

  const idleDeadline = Date.now() + 2_000;
  while (Date.now() < idleDeadline && h.runtime.liveCount > 0) {
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
  assert.equal(h.runtime.liveCount, 0, "idle eviction runs once the orphaned turn settles");
});

test("a chat's next generation proceeds cleanly after a bridged tool call disconnects", async (t) => {
  const h = harness(undefined, undefined, { toolTimeoutMs: 60_000 });
  t.after(() => h.runtime.close());
  h.hosts.register(new RecordingHost("chat-1", h.dir));
  const messages: Message[] = [userMessage("bridge-disconnect:aiden_lookup")];
  const first = await turn(h, messages, { tools: lookupTools });
  assert.equal(first.stopReason, "toolUse");
  await waitForAgentLog(h.env, (entry) => entry.method === "bridgeDisconnected");
  await waitForAgentLog(h.env, (entry) => entry.method === "cancel");

  messages.push(first, toolResultFor(first, "late result"), userMessage("echo:recovered"));
  const second = await turn(h, messages, { tools: lookupTools });
  assert.equal(second.stopReason, "stop", second.errorMessage);
  assert.equal(text(second), "recovered");
});
