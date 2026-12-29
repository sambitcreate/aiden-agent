import test from "node:test";
import assert from "node:assert/strict";
import {
  tokenize,
  parse,
  validate,
  compile,
  optimize,
  execute,
  createDiagnostics,
  formatOutput,
  runPipeline,
} from "./src/index.js";
import { runCli } from "./src/cli.js";

test("individual stages accept unified options object { env, flags }", () => {
  const opts = { env: { INITIAL: 10, PREFIX: "r" }, flags: { stepBudget: 5, stripNops: true } };
  const t = tokenize("NOP ADD:4 MUL:2", opts);
  const a = parse(t, opts);
  const v = validate(a, opts);
  const c = compile(v, opts);
  const o = optimize(c, opts);
  assert.equal(o.program.length, 2);
  const res = execute(o, opts);
  assert.equal(res.status, "OK");
  assert.equal(res.value, 28);
  const diag = createDiagnostics(res, opts);
  assert.equal(diag.limit, 5);
  assert.equal(formatOutput(res, opts), "r:28");
});

test("stepBudget default is 100 and reports BUDGET_EXCEEDED", () => {
  const prog = Array(101).fill("ADD:1").join(" ");
  const out = runPipeline(prog);
  assert.equal(out.result.ok, false);
  assert.equal(out.result.status, "BUDGET_EXCEEDED");
  assert.equal(out.diagnostics.limit, 100);
  assert.equal(out.diagnostics.status, "BUDGET_EXCEEDED");
  assert.match(out.formatted, /BUDGET_EXCEEDED/);
});

test("runCli uses options object and BUDGET_EXCEEDED", () => {
  const s = runCli("ADD:1 ADD:1 ADD:1", { flags: { stepBudget: 2 } });
  assert.match(s, /BUDGET_EXCEEDED/);
});
