#!/usr/bin/env node
// Runs one prompt through Aiden's CLI daemon harness (the same turn engine `aiden serve`
// uses) and prints the Pi session journal plus live tool events as JSONL on stdout.
// Usage: node aiden-driver.mjs --cwd <dir> --agent-dir <dir> --provider <id> --model <id>
//        [--thinking <level>] [--flags <csv|json>] [--aiden-dist <dir>] --prompt-file <file>
import { readFileSync, existsSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";

const tDriverStart = Date.now();
const here = dirname(fileURLToPath(import.meta.url));
const repo = join(here, "..", "..", "..");
const { values: args } = parseArgs({
  options: {
    cwd: { type: "string" },
    "agent-dir": { type: "string" },
    provider: { type: "string" },
    model: { type: "string" },
    thinking: { type: "string" },
    "prompt-file": { type: "string" },
    flags: { type: "string" },
    "aiden-dist": { type: "string" },
  },
});

// Normalize AIDEN_BENCH_FLAGS (JSON object or CSV like "p0,no-todo,limit=16") before importing Aiden.
const rawFlags = args.flags ?? process.env.AIDEN_BENCH_FLAGS;
if (rawFlags && rawFlags.trim()) {
  const trimmed = rawFlags.trim();
  let parsed;
  if (trimmed.startsWith("{")) {
    try {
      parsed = JSON.parse(trimmed);
    } catch {
      parsed = { raw: trimmed };
    }
  } else {
    parsed = {};
    for (const part of trimmed
      .split(",")
      .map((s) => s.trim())
      .filter(Boolean)) {
      const eq = part.indexOf("=");
      if (eq >= 0) parsed[part.slice(0, eq).trim()] = part.slice(eq + 1).trim();
      else parsed[part] = true;
    }
  }
  process.env.AIDEN_BENCH_FLAGS_RAW ??= trimmed;
  process.env.AIDEN_BENCH_FLAGS = JSON.stringify(parsed);
}

const aidenDist = resolve(
  args["aiden-dist"] ?? process.env.AIDEN_BENCH_DIST ?? join(repo, "packages", "cli", "dist"),
);
// The CLI resolves its native helpers (file mutator, shell runner) next to its entry.
process.env.AIDEN_CLI_ENTRY ??= join(aidenDist, "app", "cli.js");
process.env.AIDEN_ANALYTICS ??= "0";

// Ordered, backpressure-safe stdout writer so large journal lines never truncate on exit.
let writeChain = Promise.resolve();
const emit = (event) => {
  const line = `${JSON.stringify({ ts: Date.now(), ...event })}\n`;
  writeChain = writeChain.then(
    () =>
      new Promise((resolveWrite) => {
        process.stdout.write(line, () => resolveWrite());
      }),
  );
  return writeChain;
};
const flushStdout = async () => {
  await writeChain;
  await new Promise((resolveEnd) => {
    if (process.stdout.writableEnded) return resolveEnd();
    process.stdout.end(() => resolveEnd());
  });
};

const shortArgs = (value) => {
  if (value === undefined || value === null) return undefined;
  const text = typeof value === "string" ? value : JSON.stringify(value);
  return text.length > 400 ? `${text.slice(0, 400)}…` : text;
};

/** Extracts Turn-1 system prompt XML section sizes and per-tool JSON schema sizes without logging credentials. */
function analyzePromptPayload(body) {
  if (!body || typeof body !== "object") return undefined;
  const extractMsgText = (msgs) =>
    msgs
      .filter((m) => m?.role === "system" || m?.role === "developer")
      .map((m) =>
        typeof m.content === "string"
          ? m.content
          : Array.isArray(m.content)
            ? m.content.map((p) => p?.text ?? "").join("\n")
            : "",
      )
      .filter(Boolean)
      .join("\n");

  const systemParts = [];
  if (typeof body.system === "string" && body.system) systemParts.push(body.system);
  else if (Array.isArray(body.system))
    systemParts.push(
      body.system.map((b) => (typeof b === "string" ? b : (b?.text ?? ""))).join("\n"),
    );
  if (typeof body.instructions === "string" && body.instructions)
    systemParts.push(body.instructions);
  if (Array.isArray(body.messages)) {
    const t = extractMsgText(body.messages);
    if (t) systemParts.push(t);
  }
  if (Array.isArray(body.input)) {
    const t = extractMsgText(body.input);
    if (t) systemParts.push(t);
  }
  if (body.systemInstruction?.parts) {
    const t = body.systemInstruction.parts.map((p) => p?.text ?? "").join("\n");
    if (t) systemParts.push(t);
  }
  const systemText = systemParts.join("\n");

  const sections = [];
  if (systemText) {
    const tagRe = /<([a-zA-Z_][\w-]*)>[\s\S]*?<\/\1>/g;
    let last = 0;
    let match;
    while ((match = tagRe.exec(systemText)) !== null) {
      if (match.index > last) {
        const gap = systemText.slice(last, match.index).trim();
        if (gap) sections.push({ name: last === 0 ? "preamble" : "text", chars: gap.length });
      }
      sections.push({ name: `<${match[1]}>`, chars: match[0].length });
      last = match.index + match[0].length;
    }
    if (last < systemText.length) {
      const tail = systemText.slice(last).trim();
      if (tail) sections.push({ name: last === 0 ? "system" : "tail", chars: tail.length });
    }
  }

  const rawTools = Array.isArray(body.tools) ? body.tools : [];
  const tools = [];
  for (const t of rawTools) {
    if (Array.isArray(t?.functionDeclarations)) {
      for (const decl of t.functionDeclarations) {
        tools.push({
          name: decl?.name ?? "unknown",
          chars: JSON.stringify(decl).length,
        });
      }
    } else {
      tools.push({
        name: t?.function?.name ?? t?.name ?? "unknown",
        chars: JSON.stringify(t).length,
      });
    }
  }
  const toolsChars = tools.reduce((sum, t) => sum + t.chars, 0);
  const systemChars = systemText.length;
  if (systemChars === 0 && tools.length === 0) return undefined;
  return {
    systemChars,
    toolCount: tools.length,
    toolsChars,
    totalChars: systemChars + toolsChars,
    sections,
    tools,
  };
}

// Lightweight Turn-1 fetch tap: records exact first-LLM-request timestamp + Turn-1 prompt breakdown, then unwraps immediately.
let tFirstRequest;
let capturedPromptBreakdown;
if (typeof globalThis.fetch === "function" && process.env.AIDEN_BENCH_INSPECT_PROMPT !== "0") {
  const origFetch = globalThis.fetch;
  const inspectBodyText = (bodyText) => {
    if (typeof bodyText !== "string" || !bodyText.startsWith("{")) return;
    let parsed;
    try {
      parsed = JSON.parse(bodyText);
    } catch {
      return;
    }
    const isLlmRequest =
      Array.isArray(parsed.messages) ||
      Array.isArray(parsed.contents) ||
      Array.isArray(parsed.input) ||
      Boolean(parsed.system) ||
      Boolean(parsed.instructions);
    if (!isLlmRequest) return;
    tFirstRequest = Date.now();
    try {
      capturedPromptBreakdown = analyzePromptPayload(parsed);
    } catch {
      // Never fail a trial due to prompt inspection.
    } finally {
      globalThis.fetch = origFetch;
    }
  };
  globalThis.fetch = function benchFetchTap(input, init) {
    if (!tFirstRequest) {
      if (typeof init?.body === "string") {
        inspectBodyText(init.body);
      } else if (
        typeof Request !== "undefined" &&
        input instanceof Request &&
        input.method === "POST"
      ) {
        try {
          input
            .clone()
            .text()
            .then((text) => {
              if (!tFirstRequest) inspectBodyText(text);
            })
            .catch(() => {});
        } catch {}
      }
    }
    return origFetch.apply(this, arguments);
  };
}

const api = await import(join(aidenDist, "parity-test-api.js"));
const agentDir = args["agent-dir"];
const prompt = readFileSync(args["prompt-file"], "utf8");

// Later sessions of a multi-session task reuse the workspace the first one registered.
const { realpathSync } = await import("node:fs");
const canonicalCwd = realpathSync(args.cwd);
const workspace =
  (await api.workspaceCommand(agentDir, ["list"])).find(
    (entry) => entry.folderPath && realpathSync(entry.folderPath) === canonicalCwd,
  ) ?? (await api.workspaceCommand(agentDir, ["add", args.cwd]));
await api.workspaceCommand(agentDir, ["access", workspace.id, "full"]);
const daemon = api.createDaemonChats(agentDir);

const chatId = `bench-${Date.now()}`;
const streamId = `stream-${chatId}`;
const journalPath = daemon.sessionPath(chatId);

// Incrementally peek the Pi journal as tools fire so live tool events include toolCallId & truncated args.
let journalReadBytes = 0;
const pendingToolCalls = [];
let journalTurnsEmitted = 0;
function syncJournalLive() {
  if (!existsSync(journalPath)) return;
  let size = 0;
  try {
    size = statSync(journalPath).size;
  } catch {
    return;
  }
  if (size <= journalReadBytes) return;
  const buf = readFileSync(journalPath);
  const slice = buf.subarray(journalReadBytes);
  const lastNl = slice.lastIndexOf(0x0a);
  if (lastNl < 0) return;
  journalReadBytes += lastNl + 1;
  for (const line of slice.subarray(0, lastNl).toString("utf8").split("\n").filter(Boolean)) {
    let entry;
    try {
      entry = JSON.parse(line);
    } catch {
      continue;
    }
    if (entry?.type === "message" && entry.message?.role === "assistant") {
      journalTurnsEmitted += 1;
      for (const block of entry.message.content ?? []) {
        if (block.type === "toolCall") {
          pendingToolCalls.push({
            id: block.id,
            name: block.name,
            args: shortArgs(block.arguments),
          });
        }
      }
      if (entry.message.usage) {
        emit({
          type: "aiden_turn_end",
          turn: journalTurnsEmitted,
          timestamp: entry.message.timestamp ?? Date.now(),
          usage: entry.message.usage,
          stopReason: entry.message.stopReason,
        });
      }
    }
  }
}

let resolveDone;
const finished = new Promise((resolveDoneFn) => (resolveDone = resolveDoneFn));
const activeTools = [];
let toolMsTotal = 0;
const owner = {
  id: 0,
  kind: "remote",
  documentId: "bench",
  isDestroyed: () => false,
  onInvalidated: () => () => {},
  send(channel, value) {
    if (channel === "chat:tool") {
      syncJournalLive();
      const now = Date.now();
      const enriched = { ...value };
      if (enriched.phase === "call") {
        if (!enriched.toolCallId) {
          const idx = pendingToolCalls.findIndex((c) => c.name === enriched.toolName);
          if (idx >= 0) {
            const matched = pendingToolCalls.splice(idx, 1)[0];
            enriched.toolCallId = matched.id;
            enriched.args = matched.args;
          }
        } else if (enriched.args !== undefined) {
          enriched.args = shortArgs(enriched.args);
        }
        activeTools.push({
          toolName: enriched.toolName,
          toolCallId: enriched.toolCallId,
          startedAt: now,
        });
      } else {
        let idx = enriched.toolCallId
          ? activeTools.findIndex((a) => a.toolCallId === enriched.toolCallId)
          : -1;
        if (idx < 0) {
          idx = activeTools.findIndex((a) => a.toolName === enriched.toolName);
        }
        if (idx >= 0) {
          const started = activeTools.splice(idx, 1)[0];
          if (!enriched.toolCallId && started.toolCallId) enriched.toolCallId = started.toolCallId;
          toolMsTotal += Math.max(0, now - started.startedAt);
        }
      }
      emit({ type: "aiden_tool", value: enriched });
    } else if (channel === "chat:approval") {
      emit({ type: "aiden_approval", value });
    } else if (channel === "chat:done") {
      resolveDone({ ok: true, value });
    } else if (channel === "chat:error") {
      resolveDone({ ok: false, value });
    }
  },
};

let exitCode = 0;
let daemonStopped = false;
try {
  await daemon.chatStore.create({ id: chatId, title: chatId, workspaceId: workspace.id });
  const lease = daemon.llmClient.beginChatTurn(chatId, streamId, owner.documentId);
  await daemon.chatStore.appendMessage(chatId, { role: "user", content: prompt });
  lease.settleAsyncWork();
  const tAidenStart = Date.now();
  emit({ type: "aiden_start", chatId });
  await daemon.llmClient.start(
    streamId,
    {
      chatId,
      workspaceId: workspace.id,
      providerId: args.provider,
      model: args.model,
      messages: [{ role: "user", content: prompt }],
      ...(args.thinking ? { thinkingLevel: args.thinking } : {}),
    },
    owner,
    { usageSource: "chat" },
  );
  const result = await finished;
  await daemon.llmClient.waitForChatIdle(chatId);
  const tAidenEnd = Date.now();

  if (capturedPromptBreakdown) {
    emit({ type: "aiden_prompt_breakdown", promptBreakdown: capturedPromptBreakdown });
  }
  emit({
    type: "aiden_end",
    ok: result.ok,
    text: result.value?.content ?? result.value?.message ?? result.value?.error,
    status: result.value?.timeline?.status,
  });

  // The Pi journal holds every message with usage, timestamps, and full tool calls/results.
  const journalEntries = [];
  if (existsSync(journalPath)) {
    for (const line of readFileSync(journalPath, "utf8").split("\n").filter(Boolean)) {
      let entry;
      try {
        entry = JSON.parse(line);
      } catch {
        continue;
      }
      journalEntries.push(entry);
      emit({ type: "aiden_journal", entry });
    }
  }

  await daemon.stop();
  daemonStopped = true;
  const tTeardownEnd = Date.now();

  // Compute exact phase timing from driver checkpoints + Pi journal timestamps.
  const messages = journalEntries
    .filter((e) => e?.type === "message" && e.message)
    .map((e) => e.message);
  const firstUserTs = messages.find((m) => m.role === "user" && m.timestamp)?.timestamp;
  const asstTimestamps = messages
    .filter((m) => m.role === "assistant" && m.timestamp)
    .map((m) => m.timestamp);
  const firstLlmTs = tFirstRequest ?? firstUserTs ?? tAidenStart;
  const turnDurs = asstTimestamps.map((ts, i) =>
    Math.max(0, (i + 1 < asstTimestamps.length ? asstTimestamps[i + 1] : tAidenEnd) - ts),
  );
  const totalTurnSpan = turnDurs.reduce((a, b) => a + b, 0);
  const phases = {
    bootstrapMs: Math.max(0, tAidenStart - tDriverStart),
    preLlmMs: Math.max(0, firstLlmTs - tAidenStart),
    firstTurnMs: turnDurs.length ? turnDurs[0] : undefined,
    finalTurnMs: turnDurs.length ? turnDurs.at(-1) : undefined,
    toolMs: toolMsTotal,
    modelMs: Math.max(0, totalTurnSpan - toolMsTotal),
    teardownMs: Math.max(0, tTeardownEnd - tAidenEnd),
  };
  emit({ type: "aiden_phases", phases });
} catch (error) {
  exitCode = 1;
  emit({ type: "aiden_end", ok: false, text: String(error?.stack ?? error) });
} finally {
  if (!daemonStopped) await daemon.stop().catch(() => {});
  await flushStdout().catch(() => {});
}
process.exit(exitCode);
