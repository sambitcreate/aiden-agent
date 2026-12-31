// The frame error contract (design mode v2 Phase 4b, S156–S162): fixed
// sentences for main's facts, one-line references, and what
// designCanvas:appFrameError accepts.

import assert from "node:assert/strict";
import test from "node:test";

import {
  errorReference,
  loadFailureSentence,
  parseAppFrameErrorReport,
  serverStoppedSentence,
} from "./app-frame-errors.ts";

test("loadFailureSentence gives the fixed sentence for -102, -7, -324, -101 and http 404, and the code otherwise", () => {
  assert.equal(
    loadFailureSentence({ reason: "network", code: -102 }, "/"),
    "The app's server refused the connection.",
  );
  assert.equal(
    loadFailureSentence({ reason: "network", code: -7 }, "/"),
    "The page took too long to load.",
  );
  assert.equal(
    loadFailureSentence({ reason: "network", code: -324 }, "/"),
    "The app's server sent an empty response.",
  );
  assert.equal(
    loadFailureSentence({ reason: "network", code: -101 }, "/"),
    "The app's server closed the connection.",
  );
  assert.equal(
    loadFailureSentence({ reason: "network", code: -100 }, "/"),
    "The app's server closed the connection.",
  );
  assert.equal(
    loadFailureSentence({ reason: "http", status: 404 }, "/pricing"),
    "The app answered 404 for /pricing.",
  );
  assert.equal(
    loadFailureSentence({ reason: "network", code: -999 }, "/"),
    "The page didn't load (error -999).",
  );
});

test("an http failure on a 2 048-character route gives a sentence the error report accepts, with the route's start kept", () => {
  const route = `/search?q=${"x".repeat(2038)}`;
  const message = loadFailureSentence({ reason: "http", status: 500 }, route);
  assert.ok(message.startsWith("The app answered 500 for /search?q=xxx"));
  assert.ok(message.endsWith("."));
  const report = parseAppFrameErrorReport({
    frameId: "11111111-1111-4111-8111-111111111111",
    route,
    error: { origin: "load", message },
  });
  assert.equal(report?.error?.message, message);
});

test("serverStoppedSentence names the exit code or the signal", () => {
  assert.equal(
    serverStoppedSentence({ exitCode: 1 }),
    "The app's dev server stopped (exit code 1).",
  );
  assert.equal(
    serverStoppedSentence({ exitCode: null, signal: "SIGKILL" }),
    "The app's dev server stopped (signal SIGKILL).",
  );
  assert.equal(serverStoppedSentence({}), "The app's dev server stopped.");
});

test("errorReference is one line, leaves out unknown parts and puts log lines below", () => {
  assert.equal(
    errorReference({ message: "Boom", source: "src/Probe.tsx:12", route: "/probe" }),
    "Boom · src/Probe.tsx:12 · /probe",
  );
  assert.equal(errorReference({ message: "Boom" }), "Boom");
  assert.equal(errorReference({ message: "Boom", route: "/" }), "Boom · /");
  assert.equal(
    errorReference({
      message: "The app's dev server stopped (exit code 1).",
      logs: ["error one", "error two"],
    }),
    "The app's dev server stopped (exit code 1).\nerror one\nerror two",
  );
  assert.equal(errorReference({ message: "a\nb" }).includes("\n"), false);
});

test("parseAppFrameErrorReport refuses a server origin, a 501-character message and more than 10 000; null clears", () => {
  const base = { frameId: "frame-1", route: "/probe" };
  assert.deepEqual(parseAppFrameErrorReport({ ...base, error: null }), { ...base, error: null });
  assert.deepEqual(
    parseAppFrameErrorReport({
      ...base,
      error: {
        origin: "page",
        message: "Boom‮\nnow",
        at: { path: "src/Probe.tsx", line: 12 },
        more: 3,
      },
    }),
    {
      ...base,
      error: {
        origin: "page",
        message: "Boom now",
        at: { path: "src/Probe.tsx", line: 12 },
        more: 3,
      },
    },
  );
  assert.deepEqual(
    parseAppFrameErrorReport({
      ...base,
      error: { origin: "load", message: "The app answered 500 for /probe." },
    }),
    {
      ...base,
      error: { origin: "load", message: "The app answered 500 for /probe." },
    },
  );
  assert.deepEqual(
    parseAppFrameErrorReport({
      ...base,
      error: { origin: "page", message: "x", at: { path: ".env", line: 1 } },
    }),
    {
      ...base,
      error: { origin: "page", message: "x" },
    },
  );
  assert.equal(
    parseAppFrameErrorReport({ ...base, error: { origin: "server", message: "x" } }),
    null,
  );
  assert.equal(
    parseAppFrameErrorReport({ ...base, error: { origin: "page", message: "m".repeat(501) } }),
    null,
  );
  assert.equal(
    parseAppFrameErrorReport({ ...base, error: { origin: "page", message: "x", more: 10_001 } }),
    null,
  );
  assert.equal(
    parseAppFrameErrorReport({ ...base, error: { origin: "page", message: "x", more: -1 } }),
    null,
  );
  assert.equal(parseAppFrameErrorReport({ ...base, frameId: "a b", error: null }), null);
  assert.equal(parseAppFrameErrorReport({ ...base, route: "pricing", error: null }), null);
  assert.equal(parseAppFrameErrorReport({ ...base }), null);
});
