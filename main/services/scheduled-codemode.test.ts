import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import test from "node:test";
import type { AgentTool, AgentToolCallOutcome } from "@earendil-works/pi-agent-core";
import type { JsonObject } from "@earendil-works/pi-ai";
import { Type } from "typebox";
import { SCHEDULED_TASK_CODEMODE_LIMITS } from "../../renderer/shared/scheduled-task-trigger.js";
import {
  FORBIDDEN_SCHEDULED_CODEMODE_TOOLS,
  assertScheduledCodemodeBinding,
  createScheduledCodemodeBinding,
  createScheduledCodemodeToolExecutor,
  decodeScheduledCodemodeResult,
  runScheduledCodemodeCheck,
  scanScheduledCodemodeAst,
  testScheduledCodemodeCheck,
} from "./scheduled-codemode.js";

function makeTool(name: string, description = `Tool ${name}`): AgentTool {
  return {
    name,
    label: name,
    description,
    parameters: Type.Object({}),
    execute: async () => ({ content: [{ type: "text", text: "unused" }], details: null }),
  };
}

function makeOutcome(
  name: string,
  args: unknown,
  options?: { text?: string; structuredContent?: JsonObject; isError?: boolean },
): AgentToolCallOutcome {
  return {
    toolCall: { type: "toolCall", id: `call-${name}`, name, arguments: (args ?? {}) as JsonObject },
    result: {
      content: [{ type: "text", text: options?.text ?? `ok:${name}` }],
      ...(options?.structuredContent !== undefined
        ? { structuredContent: options.structuredContent }
        : {}),
      details: { secret: "host-only" },
    },
    isError: options?.isError ?? false,
  };
}

test("FORBIDDEN_SCHEDULED_CODEMODE_TOOLS contains all required forbidden tools", () => {
  const expected = [
    "schedule_task",
    "edit_automation",
    "list_scheduled_tasks",
    "routines",
    "wake_up",
    "check_back",
    "subagent",
    "child_chats",
    "workspace_chats",
    "codemode",
    "propose_goal",
    "propose_skill",
    "hand_off",
    "sign_in",
    "ask_user_question",
  ];
  for (const name of expected) {
    assert.equal(FORBIDDEN_SCHEDULED_CODEMODE_TOOLS.has(name), true, `missing ${name}`);
  }
  assert.equal(FORBIDDEN_SCHEDULED_CODEMODE_TOOLS.size, expected.length);
});

test("scanScheduledCodemodeAst extracts deduplicated static tool calls in first-seen order and computes sha256", () => {
  const code = `
    const a = await tools.read_file({ path: "a.txt" });
    const b = await tools["my-tool"]({ x: 1 });
    const c = await tools.github.list_issues({ repo: "a/b" });
    const d = await tools.read_file({ path: "b.txt" });
    const e = await tools.a.b.c(await tools.github["get-pr"]({ id: 1 }));
    return { state: { ok: true } };
  `;
  const scan = scanScheduledCodemodeAst(code);
  assert.equal(scan.ok, true);
  assert.deepEqual(scan.tools, [
    "read_file",
    "my-tool",
    "github.list_issues",
    "a.b.c",
    "github.get-pr",
  ]);
  assert.equal(scan.digest, createHash("sha256").update(code, "utf8").digest("hex"));
});

test("scanScheduledCodemodeAst rejects empty, null-byte, oversized, and syntax-invalid scripts", () => {
  assert.equal(scanScheduledCodemodeAst("").ok, false);
  assert.equal(scanScheduledCodemodeAst("   \n\t  ").ok, false);
  assert.equal(scanScheduledCodemodeAst("return null;\0").ok, false);
  assert.equal(
    scanScheduledCodemodeAst("a".repeat(SCHEDULED_TASK_CODEMODE_LIMITS.maxCodeChars + 1)).ok,
    false,
  );
  const syntax = scanScheduledCodemodeAst("const x = ;\nreturn null;");
  assert.equal(syntax.ok, false);
  assert.equal(syntax.location?.line, 1);
  assert.equal(typeof syntax.location?.column, "number");
});

test("scanScheduledCodemodeAst tracks lexical scope so shadowed local tools are allowed while unshadowed misuse fails", () => {
  const shadowedScripts = [
    'const tools = { a: () => 1 }; const t = tools; return { state: t["a"]() };',
    "var tools = { x: 1 }; return { state: tools.x };",
    "function f(tools) { const copy = { ...tools }; return tools[k]; } return null;",
    'const f = (tools) => [tools, tools["dyn"]]; return null;',
    "try { throw 1; } catch (tools) { console.log(tools); } return null;",
    "const f = function tools() { return tools; }; return null;",
    "for (const tools of [1, 2]) { console.log(tools); } return null;",
    "const obj = { tools: { x: 1 }, process: 2 }; const { tools } = obj; return { state: [tools.x, obj.process] };",
    "const obj = { tools: 1, process: 2 }; const { process: p } = obj; return { state: [obj.tools, p] };",
    "tools: for (let i = 0; i < 1; i++) { break tools; } return null;",
    "class A { tools() { return 1; } } return null;",
  ];
  for (const code of shadowedScripts) {
    const scan = scanScheduledCodemodeAst(code);
    assert.equal(scan.ok, true, `expected valid script: ${code} -> ${!scan.ok ? scan.error : ""}`);
    assert.deepEqual(scan.tools, []);
  }

  // Outer unshadowed call + inner shadowed variable
  const mixed = `
    await tools.read_file({ path: "a" });
    {
      const tools = { x: 1 };
      const alias = tools;
      console.log(alias.x);
    }
    return null;
  `;
  const mixedScan = scanScheduledCodemodeAst(mixed);
  assert.equal(mixedScan.ok, true);
  assert.deepEqual(mixedScan.tools, ["read_file"]);

  // Dynamic access, aliasing, passing, destructuring, spreading, assignment, optional call
  const rejectedScripts = [
    'const name = "read_file"; await tools[name]({});',
    'await tools["read_" + "file"]({});',
    "await tools[`read_file`]({});",
    'await tools[""]({});',
    "const t = tools; await t.read_file({});",
    "const fn = tools.read_file; await fn({});",
    "const { read_file } = tools; await read_file({});",
    "const copy = { ...tools }; return null;",
    "const arr = [...tools]; return null;",
    "function helper(x) { return x; } helper(tools);",
    "await tools.read_file(tools);",
    "const x = { tools }; return null;",
    "tools = {}; return null;",
    "let a; ({ a: tools } = {});",
    "await tools();",
    "new tools.read_file();",
    "await tools?.read_file({});",
    "await tools.__proto__({});",
    "await tools.ns.constructor({});",
  ];
  for (const code of rejectedScripts) {
    const scan = scanScheduledCodemodeAst(code);
    assert.equal(scan.ok, false, `expected rejection for: ${code}`);
    assert.ok(scan.location, `expected location for: ${code}`);
  }
});

test("scanScheduledCodemodeAst rejects forbidden identifiers, imports, with, and forbidden tools", () => {
  const forbiddenConstructs = [
    'eval("1")',
    'new Function("return 1")()',
    "WebAssembly.validate(new Uint8Array())",
    "process.env.HOME",
    'require("fs")',
    "globalThis.tools",
    "const x = { process }; return null;",
    'import fs from "node:fs";',
    'await import("node:fs");',
    "export const x = 1;",
    "with ({}) { }",
  ];
  for (const code of forbiddenConstructs) {
    const scan = scanScheduledCodemodeAst(code);
    assert.equal(scan.ok, false, `expected rejection for: ${code}`);
  }

  for (const forbiddenTool of FORBIDDEN_SCHEDULED_CODEMODE_TOOLS) {
    const direct = scanScheduledCodemodeAst(`await tools.${forbiddenTool}({});`);
    assert.equal(direct.ok, false, `expected direct ${forbiddenTool} rejected`);
    const dotted = scanScheduledCodemodeAst(`await tools.mcp.${forbiddenTool}({});`);
    assert.equal(dotted.ok, false, `expected dotted ${forbiddenTool} rejected`);
    const bracket = scanScheduledCodemodeAst(`await tools["ns.${forbiddenTool}"]({});`);
    assert.equal(bracket.ok, false, `expected bracket ${forbiddenTool} rejected`);
  }
});

test("createScheduledCodemodeBinding and assertScheduledCodemodeBinding verify digest and approved tools", () => {
  const code = 'await tools.read_file({ path: "README.md" }); return null;';
  const binding = createScheduledCodemodeBinding(code, 1_700_000_000_000);
  assert.deepEqual(binding.approvedTools, ["read_file"]);
  assert.equal(binding.approvedAt, 1_700_000_000_000);
  assert.equal(binding.digest, createHash("sha256").update(code, "utf8").digest("hex"));

  const ok = assertScheduledCodemodeBinding(code, binding);
  assert.equal(ok.ok, true);
  assert.deepEqual(ok.tools, ["read_file"]);

  assert.equal(assertScheduledCodemodeBinding(code, undefined).ok, false);
  assert.equal(
    assertScheduledCodemodeBinding(`${code} `, binding).ok,
    false,
    "single-char modification must fail digest check",
  );
  assert.equal(
    assertScheduledCodemodeBinding(code, { ...binding, digest: "not-a-hex-digest" }).ok,
    false,
  );
  assert.equal(
    assertScheduledCodemodeBinding(code, { ...binding, approvedTools: [] }).ok,
    false,
    "unapproved tool must fail even when digest matches",
  );
  assert.throws(() => createScheduledCodemodeBinding("eval('bad')"));
});

test("decodeScheduledCodemodeResult validates structure, aliases, sizes, and rejects invalid shapes", () => {
  assert.deepEqual(decodeScheduledCodemodeResult(null), { ok: true, result: null });
  assert.deepEqual(decodeScheduledCodemodeResult(undefined), { ok: true, result: null });
  assert.deepEqual(decodeScheduledCodemodeResult({}), { ok: true, result: {} });
  assert.deepEqual(decodeScheduledCodemodeResult({ state: null, done: true }), {
    ok: true,
    result: { state: null, done: true },
  });
  assert.deepEqual(
    decodeScheduledCodemodeResult({
      state: { cursor: 7 },
      wake: { prompt: "  Price dropped  ", summary: "  Drop alert  " },
    }),
    {
      ok: true,
      result: { state: { cursor: 7 }, wake: { prompt: "Price dropped", summary: "Drop alert" } },
    },
  );
  assert.deepEqual(
    decodeScheduledCodemodeResult({
      send: { prompt: "Issue opened" },
    }),
    {
      ok: true,
      result: { wake: { prompt: "Issue opened" } },
    },
  );

  // Rejections
  assert.equal(decodeScheduledCodemodeResult("nope").ok, false);
  assert.equal(decodeScheduledCodemodeResult([]).ok, false);
  assert.equal(decodeScheduledCodemodeResult(new Date()).ok, false);
  assert.equal(decodeScheduledCodemodeResult({ extra: 1 }).ok, false);
  assert.equal(
    decodeScheduledCodemodeResult({ wake: { prompt: "a" }, send: { prompt: "b" } }).ok,
    false,
  );
  assert.equal(decodeScheduledCodemodeResult({ done: "yes" }).ok, false);
  assert.equal(decodeScheduledCodemodeResult({ wake: "bad" }).ok, false);
  assert.equal(decodeScheduledCodemodeResult({ wake: { prompt: "   " } }).ok, false);
  assert.equal(decodeScheduledCodemodeResult({ wake: { prompt: "ok", extra: 1 } }).ok, false);
  assert.equal(
    decodeScheduledCodemodeResult({
      wake: { prompt: "x".repeat(SCHEDULED_TASK_CODEMODE_LIMITS.maxWakePromptChars + 1) },
    }).ok,
    false,
  );
  assert.equal(
    decodeScheduledCodemodeResult({
      wake: { prompt: "ok", summary: "s".repeat(301) },
    }).ok,
    false,
  );
  assert.equal(decodeScheduledCodemodeResult({ wake: { prompt: "ok", summary: 123 } }).ok, false);

  // Non-JSON state and oversized UTF-8 state
  const circular: Record<string, unknown> = {};
  circular.self = circular;
  assert.equal(decodeScheduledCodemodeResult({ state: circular }).ok, false);
  assert.equal(decodeScheduledCodemodeResult({ state: () => 1 }).ok, false);
  assert.equal(decodeScheduledCodemodeResult({ state: 10n }).ok, false);
  // Multi-byte UTF-8 ("🔥" is 4 UTF-8 bytes; 9000 * 4 = 36,000 > 32,768)
  assert.equal(decodeScheduledCodemodeResult({ state: "🔥".repeat(9_000) }).ok, false);
  assert.equal(decodeScheduledCodemodeResult({ state: "a".repeat(32_000) }).ok, true);
});

test("runScheduledCodemodeCheck runs pure checks, passes input bindings, and handles state/wake/send/done", async () => {
  const code = `
    console.log("run", runs, "now", now);
    const prev = state?.count ?? 0;
    const next = prev + (args?.step ?? 1);
    if (event?.method === "notifications/resources/updated") {
      return {
        state: { count: next, lastEvent: event.id },
        send: { prompt: "Updated: " + event.data.uri, summary: "Resource updated" },
        done: next >= 3,
      };
    }
    return { state: { count: next } };
  `;
  const binding = createScheduledCodemodeBinding(code);

  const outcome = await runScheduledCodemodeCheck({
    code,
    binding,
    args: { step: 2 },
    state: { count: 1 },
    now: 1_700_000_000_000,
    runs: 4,
    event: {
      id: "evt-1",
      method: "notifications/resources/updated",
      timestamp: 1_700_000_000_000,
      data: { uri: "file:///tmp/x" },
    },
    tools: [],
    executeTool: async () => {
      throw new Error("should not be called");
    },
  });

  assert.equal(outcome.ok, true);
  assert.equal(outcome.woke, true);
  assert.equal(outcome.wakePrompt, "Updated: file:///tmp/x");
  assert.equal(outcome.wakeSummary, "Resource updated");
  assert.equal(outcome.hasState, true);
  assert.deepEqual(outcome.state, { count: 3, lastEvent: "evt-1" });
  assert.equal(outcome.done, true);
  assert.deepEqual(outcome.logs, ["run 4 now 1700000000000"]);
  assert.deepEqual(outcome.toolCalls, []);
  assert.equal(typeof outcome.durationMs, "number");

  // Returning null / undefined does not wake and hasState is false
  const silentCode = "return null;";
  const silent = await runScheduledCodemodeCheck({
    code: silentCode,
    binding: createScheduledCodemodeBinding(silentCode),
    now: 100,
    runs: 1,
    tools: [],
    executeTool: async () => makeOutcome("x", {}),
  });
  assert.equal(silent.ok, true);
  assert.equal(silent.woke, false);
  assert.equal(silent.hasState, false);
  assert.equal(silent.done, false);

  // Returning explicit state: null sets hasState: true
  const resetCode = "return { state: null };";
  const reset = await runScheduledCodemodeCheck({
    code: resetCode,
    binding: createScheduledCodemodeBinding(resetCode),
    now: 100,
    runs: 1,
    tools: [],
    executeTool: async () => makeOutcome("x", {}),
  });
  assert.equal(reset.ok, true);
  assert.equal(reset.hasState, true);
  assert.equal(reset.state, null);
});

test("runScheduledCodemodeCheck resolves exact, identifier, and dotted tools and confines sandbox to approved tools only", async () => {
  const code = `
    const r1 = await tools.read_file({ path: "a" });
    const r2 = await tools["my-tool"]({ v: 1 });
    const r3 = await tools.github.list_issues({ repo: "a/b" });
    const r4 = await tools.slack.post_message({ ch: "ops" });
    const exposed = ALL_TOOLS.map((t) => t.name).sort();
    return {
      state: {
        r1: r1.structuredContent,
        hasDetails: "details" in r1,
        r2: r2.content[0].text,
        r3: r3.structuredContent.count,
        r4: r4.content[0].text,
        exposed,
      },
    };
  `;
  const binding = createScheduledCodemodeBinding(code);
  const invoked: Array<{ name: string; args: unknown }> = [];

  const outcome = await runScheduledCodemodeCheck({
    code,
    binding,
    now: 1,
    runs: 1,
    tools: [
      makeTool("read_file"),
      makeTool("my-tool"),
      makeTool("github_list_issues"), // matched via dotted ns.name -> ns_name
      makeTool("slack.post_message"), // matched via exact dotted tool.name
      makeTool("unapproved_dangerous_tool"), // MUST NOT be exposed to sandbox
    ],
    async executeTool(name, args) {
      invoked.push({ name, args });
      if (name === "read_file") {
        return makeOutcome(name, args, { structuredContent: { ok: true } });
      }
      if (name === "github_list_issues") {
        return makeOutcome(name, args, { structuredContent: { count: 9 } });
      }
      return makeOutcome(name, args, { text: `ran:${name}` });
    },
  });

  assert.equal(outcome.ok, true);
  assert.deepEqual(outcome.toolCalls, [
    "read_file",
    "my-tool",
    "github_list_issues",
    "slack.post_message",
  ]);
  assert.deepEqual(invoked, [
    { name: "read_file", args: { path: "a" } },
    { name: "my-tool", args: { v: 1 } },
    { name: "github_list_issues", args: { repo: "a/b" } },
    { name: "slack.post_message", args: { ch: "ops" } },
  ]);
  assert.deepEqual(outcome.state, {
    r1: { ok: true },
    hasDetails: false,
    r2: "ran:my-tool",
    r3: 9,
    r4: "ran:slack.post_message",
    exposed: ["github_list_issues", "my_tool", "read_file", "slack_post_message"],
  });
});

test("runScheduledCodemodeCheck fails closed on missing tools, tampered bindings, call limits, timeouts, and caps logs", async () => {
  // Missing tool -> unavailable: true
  const missingCode = "await tools.missing_tool({}); return null;";
  const missing = await runScheduledCodemodeCheck({
    code: missingCode,
    binding: createScheduledCodemodeBinding(missingCode),
    now: 1,
    runs: 1,
    tools: [makeTool("other_tool")],
    executeTool: async () => makeOutcome("x", {}),
  });
  assert.equal(missing.ok, false);
  assert.equal(missing.unavailable, true);
  assert.equal(missing.error, "Tool missing_tool is currently unavailable.");

  // Tampered code fails binding verification before running
  let called = false;
  const origCode = "await tools.read_file({}); return null;";
  const tampered = await runScheduledCodemodeCheck({
    code: "await tools.read_file({}); return { done: true };",
    binding: createScheduledCodemodeBinding(origCode),
    now: 1,
    runs: 1,
    tools: [makeTool("read_file")],
    executeTool: async () => {
      called = true;
      return makeOutcome("read_file", {});
    },
  });
  assert.equal(tampered.ok, false);
  assert.equal(called, false);

  // maxToolCalls cap enforced
  const loopCallsCode = `
    await tools.read_file({ i: 1 });
    await tools.read_file({ i: 2 });
    await tools.read_file({ i: 3 });
    return null;
  `;
  const cappedCalls = await runScheduledCodemodeCheck({
    code: loopCallsCode,
    skipBindingCheck: true,
    maxToolCalls: 2,
    now: 1,
    runs: 1,
    tools: [makeTool("read_file")],
    executeTool: async (name, args) => makeOutcome(name, args),
  });
  assert.equal(cappedCalls.ok, false);
  assert.deepEqual(cappedCalls.toolCalls, ["read_file", "read_file"]);
  assert.match(cappedCalls.error, /limited to 2 tool calls/u);

  // Timeout enforced
  const infiniteCode = "while (true) {}";
  const timedOut = await runScheduledCodemodeCheck({
    code: infiniteCode,
    skipBindingCheck: true,
    timeoutMs: 150,
    now: 1,
    runs: 1,
    tools: [],
    executeTool: async () => makeOutcome("x", {}),
  });
  assert.equal(timedOut.ok, false);
  assert.match(timedOut.error, /timed out/iu);

  // Logs capped to SCHEDULED_TASK_CODEMODE_LIMITS.maxOutputBytes (32 KiB)
  const chattyCode = `
    for (let i = 0; i < 60; i++) {
      console.log("x".repeat(1024));
    }
    return null;
  `;
  const chatty = await runScheduledCodemodeCheck({
    code: chattyCode,
    skipBindingCheck: true,
    now: 1,
    runs: 1,
    tools: [],
    executeTool: async () => makeOutcome("x", {}),
  });
  assert.equal(chatty.ok, true);
  const totalBytes = Buffer.byteLength(chatty.logs.join(""), "utf8");
  assert.equal(totalBytes, SCHEDULED_TASK_CODEMODE_LIMITS.maxOutputBytes);
});

test("runScheduledCodemodeCheck settles unawaited pending tool calls and supports top-level shadowed tools", async () => {
  let started = false;
  let settled = false;
  const unawaitedCode = `
    tools.slow_tool({});
    return { done: true };
  `;
  const outcome = await runScheduledCodemodeCheck({
    code: unawaitedCode,
    skipBindingCheck: true,
    now: 1,
    runs: 1,
    tools: [makeTool("slow_tool")],
    async executeTool(name, args, signal) {
      started = true;
      await new Promise<void>((resolve) => {
        if (signal.aborted) resolve();
        else signal.addEventListener("abort", () => resolve(), { once: true });
      });
      await new Promise<void>((resolve) => setImmediate(resolve));
      settled = true;
      return makeOutcome(name, args, { isError: true });
    },
  });
  assert.equal(outcome.ok, true);
  assert.equal(started, true);
  assert.equal(settled, true);

  // Top-level shadowed `const tools` executes cleanly in sandbox
  const shadowedTopLevel = `
    const tools = { double: (n) => n * 2 };
    return { state: tools.double(21) };
  `;
  const shadowedResult = await runScheduledCodemodeCheck({
    code: shadowedTopLevel,
    skipBindingCheck: true,
    now: 1,
    runs: 1,
    tools: [],
    executeTool: async () => makeOutcome("x", {}),
  });
  assert.equal(shadowedResult.ok, true);
  assert.equal(shadowedResult.state, 42);
});

test("testScheduledCodemodeCheck returns dry-run preview with approvedTools, digest, and errors", async () => {
  const code = `
    const r = await tools.check_price({ ticker: "ACME" });
    return {
      state: { last: r.structuredContent.price },
      wake: { prompt: "Price hit " + r.structuredContent.price, summary: "Price alert" },
    };
  `;
  const preview = await testScheduledCodemodeCheck({
    code,
    now: 1_700_000_000_000,
    runs: 0,
    tools: [makeTool("check_price")],
    executeTool: async (name, args) =>
      makeOutcome(name, args, { structuredContent: { price: 99 } }),
  });

  assert.equal(preview.ok, true);
  assert.equal(preview.wouldWake, true);
  assert.equal(preview.wakePrompt, "Price hit 99");
  assert.equal(preview.wakeSummary, "Price alert");
  assert.deepEqual(preview.nextState, { last: 99 });
  assert.equal(preview.done, false);
  assert.deepEqual(preview.approvedTools, ["check_price"]);
  assert.deepEqual(preview.toolCalls, ["check_price"]);
  assert.equal(preview.digest, createHash("sha256").update(code, "utf8").digest("hex"));

  const invalidPreview = await testScheduledCodemodeCheck({
    code: "eval('nope')",
    now: 1,
    runs: 0,
    tools: [],
    executeTool: async () => makeOutcome("x", {}),
  });
  assert.equal(invalidPreview.ok, false);
  assert.equal(invalidPreview.wouldWake, false);
  assert.deepEqual(invalidPreview.approvedTools, []);
  assert.equal(invalidPreview.digest, undefined);
  assert.ok(invalidPreview.error);

  const unavailableCode = "await tools.missing_tool({}); return null;";
  const unavailablePreview = await testScheduledCodemodeCheck({
    code: unavailableCode,
    now: 1,
    runs: 0,
    tools: [],
    executeTool: async () => makeOutcome("x", {}),
  });
  assert.equal(unavailablePreview.ok, false);
  assert.deepEqual(unavailablePreview.approvedTools, ["missing_tool"]);
  assert.equal(
    unavailablePreview.digest,
    createHash("sha256").update(unavailableCode, "utf8").digest("hex"),
  );
  assert.equal(unavailablePreview.error, "Tool missing_tool is currently unavailable.");
});

test("runScheduledCodemodeCheck handles AbortSignal, runtime errors, invalid return shapes, and identifier matching", async () => {
  // AbortSignal cancels in-flight tool call and returns ok: false
  const controller = new AbortController();
  let abortedTool = false;
  let releaseStarted!: () => void;
  const toolStarted = new Promise<void>((resolve) => {
    releaseStarted = resolve;
  });
  const abortRun = runScheduledCodemodeCheck({
    code: "await tools.wait_tool({}); return null;",
    skipBindingCheck: true,
    signal: controller.signal,
    now: 1,
    runs: 1,
    tools: [makeTool("wait_tool")],
    async executeTool(name, args, signal) {
      releaseStarted();
      await new Promise<void>((resolve) => {
        if (signal.aborted) {
          abortedTool = true;
          resolve();
        } else {
          signal.addEventListener(
            "abort",
            () => {
              abortedTool = true;
              resolve();
            },
            { once: true },
          );
        }
      });
      return makeOutcome(name, args, { isError: true });
    },
  });
  await toolStarted;
  controller.abort(new Error("user cancelled"));
  const abortedOutcome = await abortRun;
  assert.equal(abortedOutcome.ok, false);
  assert.equal(abortedTool, true);

  // Runtime exception preserves prior console logs
  const runtimeErr = await runScheduledCodemodeCheck({
    code: 'console.log("before-throw"); throw new Error("boom");',
    skipBindingCheck: true,
    now: 1,
    runs: 1,
    tools: [],
    executeTool: async () => makeOutcome("x", {}),
  });
  assert.equal(runtimeErr.ok, false);
  assert.match(runtimeErr.error, /boom/u);
  assert.deepEqual(runtimeErr.logs, ["before-throw"]);

  // Invalid return value from script fails decode validation
  const badReturn = await runScheduledCodemodeCheck({
    code: 'return { wake: { prompt: "   " }, extra: 1 };',
    skipBindingCheck: true,
    now: 1,
    runs: 1,
    tools: [],
    executeTool: async () => makeOutcome("x", {}),
  });
  assert.equal(badReturn.ok, false);
  assert.match(badReturn.error, /Unexpected codemode return key/u);

  // Identifier matching (`tools.my_tool` -> `AgentTool.name = "my-tool"`) and `input` object
  const idMatch = await runScheduledCodemodeCheck({
    code: `
      const r = await tools.my_tool({ run: input.runs });
      return { state: { text: r.content[0].text, now: input.now, arg: input.args.k } };
    `,
    skipBindingCheck: true,
    args: { k: "v" },
    now: 999,
    runs: 5,
    tools: [makeTool("my-tool")],
    executeTool: async (name, args) =>
      makeOutcome(name, args, { text: `${name}:${(args as { run: number }).run}` }),
  });
  assert.equal(idMatch.ok, true);
  assert.deepEqual(idMatch.toolCalls, ["my-tool"]);
  assert.deepEqual(idMatch.state, { text: "my-tool:5", now: 999, arg: "v" });
});

test("createScheduledCodemodeToolExecutor normalizes args, runs prepareArguments, propagates isError, records durationMs, and catches errors", async () => {
  const seenArgs: unknown[] = [];
  const preparedTool: AgentTool = {
    name: "prep_tool",
    label: "prep_tool",
    description: "Prepares arguments",
    parameters: Type.Object({}),
    prepareArguments: (args) => ({ ...(args as Record<string, unknown>), normalized: true }),
    execute: async (_id, args) => {
      seenArgs.push(args);
      return { content: [{ type: "text", text: JSON.stringify(args) }], details: null };
    },
  };
  const errorResultTool: AgentTool = {
    name: "error_result_tool",
    label: "error_result_tool",
    description: "Returns isError: true",
    parameters: Type.Object({}),
    execute: async () => ({
      content: [{ type: "text", text: "soft failure" }],
      details: null,
      isError: true,
    }),
  };
  const throwingTool: AgentTool = {
    name: "throwing_tool",
    label: "throwing_tool",
    description: "Throws on execute",
    parameters: Type.Object({}),
    execute: async () => {
      throw new Error("hard failure");
    },
  };

  const executeTool = createScheduledCodemodeToolExecutor([
    preparedTool,
    errorResultTool,
    throwingTool,
  ]);
  const signal = new AbortController().signal;

  const nonObjectOutcome = await executeTool("prep_tool", ["not-an-object"], signal);
  assert.equal(nonObjectOutcome.isError, false);
  assert.deepEqual(nonObjectOutcome.toolCall.arguments, {});
  assert.deepEqual(seenArgs[0], { normalized: true });
  assert.equal(typeof nonObjectOutcome.durationMs, "number");
  assert.ok((nonObjectOutcome.durationMs ?? -1) >= 0);

  const objectOutcome = await executeTool("prep_tool", { value: 42 }, signal);
  assert.equal(objectOutcome.isError, false);
  assert.deepEqual(seenArgs[1], { value: 42, normalized: true });

  const softErr = await executeTool("error_result_tool", null, signal);
  assert.equal(softErr.isError, true);
  assert.equal(typeof softErr.durationMs, "number");

  const hardErr = await executeTool("throwing_tool", {}, signal);
  assert.equal(hardErr.isError, true);
  assert.equal(hardErr.result.isError, true);
  assert.equal(hardErr.result.content[0]?.type, "text");
  assert.equal(
    hardErr.result.content[0]?.type === "text" ? hardErr.result.content[0].text : "",
    "hard failure",
  );
  assert.equal(typeof hardErr.durationMs, "number");

  const unknownOutcome = await executeTool("missing_tool", {}, signal);
  assert.equal(unknownOutcome.isError, true);
  assert.equal(unknownOutcome.result.isError, true);
});

test("runScheduledCodemodeCheck and testScheduledCodemodeCheck dispatch tools via default executor when executeTool is omitted", async () => {
  const tool: AgentTool = {
    name: "echo_tool",
    label: "echo_tool",
    description: "Echoes prepared input",
    parameters: Type.Object({}),
    prepareArguments: (args) => ({ ...(args as Record<string, unknown>), viaDefault: true }),
    execute: async (_id, args) => ({
      content: [{ type: "text", text: JSON.stringify(args) }],
      details: null,
    }),
  };
  const failingTool: AgentTool = {
    name: "fail_tool",
    label: "fail_tool",
    description: "Returns isError: true",
    parameters: Type.Object({}),
    execute: async () => ({
      content: [{ type: "text", text: "denied" }],
      details: null,
      isError: true,
    }),
  };

  const code = `
    const okRes = await tools.echo_tool({ msg: "hi" });
    const errRes = await tools.fail_tool({});
    return {
      state: {
        echo: JSON.parse(okRes.content[0].text),
        errFlag: errRes.isError,
        errText: errRes.content[0].text,
      },
    };
  `;

  const runOutcome = await runScheduledCodemodeCheck({
    code,
    skipBindingCheck: true,
    now: 100,
    runs: 1,
    tools: [tool, failingTool],
  });
  assert.equal(runOutcome.ok, true);
  assert.deepEqual(runOutcome.toolCalls, ["echo_tool", "fail_tool"]);
  assert.deepEqual(runOutcome.state, {
    echo: { msg: "hi", viaDefault: true },
    errFlag: true,
    errText: "denied",
  });

  const testOutcome = await testScheduledCodemodeCheck({
    code,
    now: 100,
    runs: 0,
    tools: [tool, failingTool],
  });
  assert.equal(testOutcome.ok, true);
  assert.deepEqual(testOutcome.nextState, {
    echo: { msg: "hi", viaDefault: true },
    errFlag: true,
    errText: "denied",
  });
});
