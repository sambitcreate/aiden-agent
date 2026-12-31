import test from "node:test";
import assert from "node:assert/strict";
import {
  MAX_WORKFLOW_ARGS_BYTES,
  MAX_WORKFLOW_ARGS_DEPTH,
  MAX_WORKFLOW_ARGS_FIELDS,
  MAX_WORKFLOW_ARGS_ITEMS,
  MAX_WORKFLOW_SCRIPT_BYTES,
  validateAndFreezeWorkflowArgs,
  validateWorkflowScriptAst,
  WORKFLOW_SCRIPT_ERROR_CODES,
  WorkflowScriptValidationError,
} from "./workflow-script-ast.js";

test("validateWorkflowScriptAst accepts clean top-level async workflow script and tracks runs calls", () => {
  const summary = validateWorkflowScriptAst(`
    const res = await runs.run("a", { role: "scout", task: "Inspect " + args.topic });
    const all = await runs.all([{ key: "b", role: "reviewer", task: "Review" }]);
    const host = await runs.host("check", { command: "npm test" });
    return { res, all, host };
  `);
  assert.equal(summary.usesChildCall, true);
  assert.equal(summary.usesHostCall, true);
  assert.ok(summary.byteLength > 0);
});

test("validateWorkflowScriptAst detects indirect, computed, destructured, and aliased runs.host access (#253-4)", () => {
  const indirectCases: readonly [string, string][] = [
    [
      "computed string concat",
      'const h = "ho" + "st"; return await runs[h]("k", { command: "id" });',
    ],
    ["computed identifier", 'const k = "host"; return await runs[k]("k", { command: "id" });'],
    ["destructured host", 'const { host } = runs; return await host("k", { command: "id" });'],
    ["rest destructuring of runs", "const { ...allRuns } = runs; return allRuns;"],
    ["aliased runs variable", 'const r = runs; return await r.host("k", { command: "id" });'],
    ["aliased runs assignment", 'let r; r = runs; return await r["host"]("k", { command: "id" });'],
  ];
  for (const [label, source] of indirectCases) {
    const summary = validateWorkflowScriptAst(source);
    assert.equal(summary.usesHostCall, true, `Expected usesHostCall=true for ${label}`);
  }
  // Safe destructuring of only `run` / `all` does NOT falsely flag usesHostCall.
  const safeDestructure = validateWorkflowScriptAst(
    'const { run } = runs; return await run("a", { role: "scout", task: "Inspect" });',
  );
  assert.equal(safeDestructure.usesChildCall, true);
  assert.equal(safeDestructure.usesHostCall, false);
});

test("validateWorkflowScriptAst rejects script over 64 KiB, empty script, and wrapper breakout", () => {
  assert.throws(
    () => validateWorkflowScriptAst("   \n  "),
    (err: unknown) =>
      err instanceof WorkflowScriptValidationError &&
      err.code === WORKFLOW_SCRIPT_ERROR_CODES.SCRIPT_AST_REJECTED,
  );
  const huge = `return "${"a".repeat(MAX_WORKFLOW_SCRIPT_BYTES)}";`;
  assert.throws(
    () => validateWorkflowScriptAst(huge),
    (err: unknown) =>
      err instanceof WorkflowScriptValidationError &&
      err.code === WORKFLOW_SCRIPT_ERROR_CODES.SCRIPT_TOO_LARGE,
  );
  // Wrapper breakout attempt: closes the synthetic async wrapper prematurely.
  assert.throws(
    () => validateWorkflowScriptAst("})(); process.exit(1); (async () => {"),
    (err: unknown) =>
      err instanceof WorkflowScriptValidationError &&
      (err.code === WORKFLOW_SCRIPT_ERROR_CODES.SCRIPT_AST_REJECTED ||
        err.code === WORKFLOW_SCRIPT_ERROR_CODES.SCRIPT_SYNTAX_ERROR),
  );
});

test("validateWorkflowScriptAst rejects all banned syntax, identifiers, dynamic codegen, and nested async/generators", () => {
  const forbiddenScripts: readonly [string, string][] = [
    ["import declaration", 'import fs from "node:fs"; return 1;'],
    ["export declaration", "export const x = 1;"],
    ["dynamic import()", 'return await import("node:fs");'],
    ["import.meta", "return import.meta.url;"],
    ["with statement", "with ({ a: 1 }) { return a; }"],
    ["debugger statement", "debugger; return 1;"],
    ["eval call", 'return eval("1+1");'],
    ["Function constructor", 'return Function("return 1")();'],
    ["WebAssembly", "return WebAssembly;"],
    ["process identifier", "return process.env;"],
    ["require identifier", 'return require("node:fs");'],
    ["globalThis identifier", "return globalThis;"],
    ["global identifier", "return global;"],
    ["Buffer identifier", 'return Buffer.from("hi");'],
    ["SharedArrayBuffer", "return new SharedArrayBuffer(8);"],
    ["Atomics", "return Atomics;"],
    ["fetch", 'return fetch("https://example.com");'],
    ["setTimeout", "setTimeout(() => {}, 10);"],
    ["nested async arrow", "const f = async () => 1; return await f();"],
    ["nested async function", "async function f() { return 1; } return await f();"],
    ["generator function", "function* g() { yield 1; } return g();"],
    ["constructor property", "return ({}).constructor;"],
    ["__proto__ property", "return ({}).__proto__;"],
    ["computed __proto__", 'const o = {}; return o["__proto__"];'],
    ["prepareStackTrace", "Error.prepareStackTrace = () => 1; return 1;"],
    ["Proxy", "return new Proxy({}, {});"],
    ["Reflect", "return Reflect.ownKeys({});"],
  ];

  for (const [label, source] of forbiddenScripts) {
    assert.throws(
      () => validateWorkflowScriptAst(source),
      (err: unknown) =>
        err instanceof WorkflowScriptValidationError &&
        (err.code === WORKFLOW_SCRIPT_ERROR_CODES.SCRIPT_AST_REJECTED ||
          err.code === WORKFLOW_SCRIPT_ERROR_CODES.SCRIPT_SYNTAX_ERROR),
      `Expected AST rejection for ${label}`,
    );
  }
});

test("validateAndFreezeWorkflowArgs enforces plain JSON object, depth, field, array, and 16 KiB bounds", () => {
  const ok = validateAndFreezeWorkflowArgs({
    topic: "security",
    retries: 2,
    flags: [true, false, null],
    nested: { a: { b: "ok" } },
  });
  assert.equal(ok.topic, "security");
  assert.equal(Object.isFrozen(ok), true);
  assert.equal(Object.isFrozen(ok.nested), true);
  assert.equal(Object.isFrozen(ok.flags), true);

  // Undefined defaults to empty frozen object.
  const empty = validateAndFreezeWorkflowArgs(undefined);
  assert.deepEqual(empty, {});
  assert.equal(Object.isFrozen(empty), true);

  // Rejects non-plain / primitive / array top-level.
  assert.throws(() => validateAndFreezeWorkflowArgs(["a"]), WorkflowScriptValidationError);
  assert.throws(() => validateAndFreezeWorkflowArgs("str"), WorkflowScriptValidationError);
  assert.throws(
    () => validateAndFreezeWorkflowArgs({ bad: Number.NaN }),
    WorkflowScriptValidationError,
  );
  assert.throws(
    () => validateAndFreezeWorkflowArgs({ fn: () => 1 }),
    WorkflowScriptValidationError,
  );

  // Rejects prototype-polluting keys.
  assert.throws(
    () => validateAndFreezeWorkflowArgs(JSON.parse('{"__proto__": {"polluted": true}}')),
    WorkflowScriptValidationError,
  );
  assert.throws(
    () => validateAndFreezeWorkflowArgs({ constructor: "nope" }),
    WorkflowScriptValidationError,
  );

  // Rejects too many fields.
  const tooManyFields: Record<string, number> = {};
  for (let i = 0; i <= MAX_WORKFLOW_ARGS_FIELDS; i += 1) tooManyFields[`k${i}`] = i;
  assert.throws(() => validateAndFreezeWorkflowArgs(tooManyFields), WorkflowScriptValidationError);

  // Rejects too many array items.
  const tooManyItems = { items: Array.from({ length: MAX_WORKFLOW_ARGS_ITEMS + 1 }, (_, i) => i) };
  assert.throws(() => validateAndFreezeWorkflowArgs(tooManyItems), WorkflowScriptValidationError);

  // Rejects excessive nesting depth.
  let deep: Record<string, unknown> = { leaf: 1 };
  for (let i = 0; i <= MAX_WORKFLOW_ARGS_DEPTH; i += 1) deep = { child: deep };
  assert.throws(() => validateAndFreezeWorkflowArgs(deep), WorkflowScriptValidationError);

  // Rejects payload over 16 KiB.
  const hugeArgs = { text: "x".repeat(MAX_WORKFLOW_ARGS_BYTES) };
  assert.throws(() => validateAndFreezeWorkflowArgs(hugeArgs), WorkflowScriptValidationError);
});
