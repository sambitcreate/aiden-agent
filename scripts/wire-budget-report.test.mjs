import assert from "node:assert/strict";
import test from "node:test";
import {
  REPORT_MARKER,
  formatByteDelta,
  renderWireBudgetComment,
  selectLatestArtifact,
  upsertPrComment,
} from "../.github/scripts/wire-budget-report.mjs";

test("formatByteDelta formats positive, negative, zero, and missing baselines deterministically", () => {
  assert.equal(formatByteDelta(1_100, 1_000), "+100 B (+10.0%)");
  assert.equal(formatByteDelta(950, 1_000), "-50 B (-5.0%)");
  assert.equal(formatByteDelta(1_000, 1_000), "0 B (0.0%)");
  assert.equal(formatByteDelta(1_000, undefined), "n/a");
});

test("selectLatestArtifact chooses newest non-expired wire-budget artifact", () => {
  const chosen = selectLatestArtifact([
    {
      name: "wire-budget-report-10-1",
      expired: false,
      created_at: "2026-01-01T00:00:00Z",
    },
    {
      name: "wire-budget-report-10-2",
      expired: true,
      created_at: "2026-01-03T00:00:00Z",
    },
    {
      name: "wire-budget-report-11-1",
      expired: false,
      created_at: "2026-01-02T00:00:00Z",
    },
    {
      name: "other-artifact-12-1",
      expired: false,
      created_at: "2026-01-04T00:00:00Z",
    },
  ]);
  assert.equal(chosen?.name, "wire-budget-report-11-1");
});

test("renderWireBudgetComment builds a markdown diff table with baseline deltas and marker", () => {
  const body = renderWireBudgetComment({
    prSha: "abcdef1234567890",
    baseSha: "1234567890abcdef",
    prReport: {
      version: 1,
      scenarios: [
        {
          id: "chat-summary-page",
          label: "GET /chat-summaries?limit=50",
          rawBytes: 18_000,
          gzipBytes: 2_900,
          maxRawBytes: 22_000,
          maxGzipBytes: 3_600,
        },
      ],
    },
    baseReport: {
      version: 1,
      scenarios: [
        {
          id: "chat-summary-page",
          label: "GET /chat-summaries?limit=50",
          rawBytes: 17_500,
          gzipBytes: 2_800,
          maxRawBytes: 22_000,
          maxGzipBytes: 3_600,
        },
      ],
    },
  });
  assert.ok(body.startsWith(REPORT_MARKER));
  assert.match(body, /`abcdef1` against `main` \(`1234567`\)/u);
  assert.match(body, /\| `chat-summary-page` \| 18,000 B \/ 22,000 B \| \+500 B \(\+2\.9%\) \|/u);
  assert.match(body, /\| PASS \|/u);
});

test("upsertPrComment creates a new comment when absent and updates existing marker comment", async () => {
  const calls = [];
  const createFetch = async (url, init = {}) => {
    calls.push({ url, method: init.method ?? "GET" });
    if (!init.method || init.method === "GET") {
      return { ok: true, json: async () => [] };
    }
    return { ok: true, json: async () => ({ id: 42 }) };
  };
  const created = await upsertPrComment({
    repo: "sambitcreate/aiden-agent",
    prNumber: 7,
    token: "tok",
    body: `${REPORT_MARKER}\nhello`,
    fetchImpl: createFetch,
  });
  assert.deepEqual(created, { action: "created", id: 42 });
  assert.equal(calls[1].method, "POST");

  const updateCalls = [];
  const updateFetch = async (url, init = {}) => {
    updateCalls.push({ url, method: init.method ?? "GET" });
    if (!init.method || init.method === "GET") {
      return {
        ok: true,
        json: async () => [{ id: 99, body: `${REPORT_MARKER}\nold` }],
      };
    }
    return { ok: true, json: async () => ({ id: 99 }) };
  };
  const updated = await upsertPrComment({
    repo: "sambitcreate/aiden-agent",
    prNumber: 7,
    token: "tok",
    body: `${REPORT_MARKER}\nnew`,
    fetchImpl: updateFetch,
  });
  assert.deepEqual(updated, { action: "updated", id: 99 });
  assert.equal(updateCalls[1].method, "PATCH");
  assert.match(updateCalls[1].url, /\/issues\/comments\/99$/u);
});
