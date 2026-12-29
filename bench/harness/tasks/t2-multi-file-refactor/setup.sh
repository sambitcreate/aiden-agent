#!/usr/bin/env bash
set -euo pipefail

mkdir -p src test

cat > package.json <<'JSON'
{
  "name": "t2-multi-file-refactor",
  "version": "1.0.0",
  "type": "module"
}
JSON

cat > src/tokens.js <<'JS'
export function tokenize(source, env = {}, flags = {}) {
  const maxSteps = flags.maxSteps ?? 100;
  const parts = String(source).trim().split(/\s+/).filter(Boolean);
  return { parts, env, maxSteps };
}
JS

cat > src/parser.js <<'JS'
export function parse(tokenResult, env = {}, flags = {}) {
  const maxSteps = flags.maxSteps ?? tokenResult.maxSteps ?? 100;
  const ops = tokenResult.parts.map((raw) => {
    const [op, arg] = raw.split(":");
    return { op, arg: arg ?? null };
  });
  return { ops, env, maxSteps };
}
JS

cat > src/validator.js <<'JS'
const ALLOWED = new Set(["ADD", "MUL", "SET", "NOP"]);

export function validate(ast, env = {}, flags = {}) {
  const maxSteps = flags.maxSteps ?? ast.maxSteps ?? 100;
  for (const node of ast.ops) {
    if (!ALLOWED.has(node.op)) {
      return { ok: false, error: `Unknown op ${node.op}`, ops: ast.ops, maxSteps };
    }
  }
  return { ok: true, ops: ast.ops, env, maxSteps };
}
JS

cat > src/compiler.js <<'JS'
export function compile(validated, env = {}, flags = {}) {
  const maxSteps = flags.maxSteps ?? validated.maxSteps ?? 100;
  if (!validated.ok) return { ok: false, error: validated.error, program: [], maxSteps };
  const program = validated.ops.map((n, index) => ({
    pc: index,
    op: n.op,
    value: n.arg !== null ? Number(n.arg) : 0,
  }));
  return { ok: true, program, env, maxSteps };
}
JS

cat > src/optimizer.js <<'JS'
export function optimize(compiled, env = {}, flags = {}) {
  const maxSteps = flags.maxSteps ?? compiled.maxSteps ?? 100;
  if (!compiled.ok) return compiled;
  const program = flags.stripNops ? compiled.program.filter((i) => i.op !== "NOP") : compiled.program;
  return { ok: true, program, env, maxSteps };
}
JS

cat > src/runtime.js <<'JS'
export function execute(optimized, env = {}, flags = {}) {
  const maxSteps = flags.maxSteps ?? optimized.maxSteps ?? 100;
  if (!optimized.ok) return { ok: false, status: "ERROR", error: optimized.error, value: 0, steps: 0 };
  let acc = Number(env.INITIAL ?? 0);
  let steps = 0;
  for (const instr of optimized.program) {
    steps += 1;
    if (steps > maxSteps) {
      return { ok: false, status: "ABORTED", value: acc, steps };
    }
    if (instr.op === "SET") acc = instr.value;
    else if (instr.op === "ADD") acc += instr.value;
    else if (instr.op === "MUL") acc *= instr.value;
  }
  return { ok: true, status: "OK", value: acc, steps };
}
JS

cat > src/diagnostics.js <<'JS'
export function createDiagnostics(execResult, env = {}, flags = {}) {
  const maxSteps = flags.maxSteps ?? 100;
  return {
    status: execResult.status,
    aborted: execResult.status === "ABORTED",
    steps: execResult.steps,
    limit: maxSteps,
    envKeys: Object.keys(env).sort(),
  };
}
JS

cat > src/formatter.js <<'JS'
export function formatOutput(execResult, env = {}, flags = {}) {
  const prefix = env.PREFIX ? `${env.PREFIX}:` : "";
  if (execResult.status === "ABORTED") {
    return `${prefix}ABORTED@${execResult.steps}`;
  }
  if (!execResult.ok) {
    return `${prefix}ERROR:${execResult.error}`;
  }
  return `${prefix}${execResult.value}`;
}
JS

cat > src/index.js <<'JS'
import { tokenize } from "./tokens.js";
import { parse } from "./parser.js";
import { validate } from "./validator.js";
import { compile } from "./compiler.js";
import { optimize } from "./optimizer.js";
import { execute } from "./runtime.js";
import { createDiagnostics } from "./diagnostics.js";
import { formatOutput } from "./formatter.js";

export { tokenize, parse, validate, compile, optimize, execute, createDiagnostics, formatOutput };

export function runPipeline(source, env = {}, flags = {}) {
  const t = tokenize(source, env, flags);
  const a = parse(t, env, flags);
  const v = validate(a, env, flags);
  const c = compile(v, env, flags);
  const o = optimize(c, env, flags);
  const result = execute(o, env, flags);
  const diagnostics = createDiagnostics(result, env, flags);
  const formatted = formatOutput(result, env, flags);
  return { result, diagnostics, formatted };
}
JS

cat > src/cli.js <<'JS'
import { runPipeline } from "./index.js";

export function runCli(source, env = {}, flags = {}) {
  const out = runPipeline(source, env, flags);
  return `${out.formatted} [${out.diagnostics.status}]`;
}
JS

cat > test/pipeline.test.js <<'JS'
import test from "node:test";
import assert from "node:assert/strict";
import { runPipeline } from "../src/index.js";
import { runCli } from "../src/cli.js";

test("executes arithmetic program", () => {
  const out = runPipeline("SET:2 ADD:5 MUL:3", { PREFIX: "ans" }, { maxSteps: 10 });
  assert.equal(out.result.status, "OK");
  assert.equal(out.result.value, 21);
  assert.equal(out.formatted, "ans:21");
});

test("stops when exceeding maxSteps", () => {
  const out = runPipeline("ADD:1 ADD:1 ADD:1", {}, { maxSteps: 2 });
  assert.equal(out.result.status, "ABORTED");
  assert.equal(out.diagnostics.limit, 2);
  assert.equal(runCli("ADD:1 ADD:1 ADD:1", {}, { maxSteps: 2 }), "ABORTED@3 [ABORTED]");
});
JS

git init -q -b main
git config user.email bench@example.com
git config user.name bench
git add -A
git commit -qm "task start"
