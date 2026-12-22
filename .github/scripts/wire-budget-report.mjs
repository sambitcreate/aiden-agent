import { Buffer } from "node:buffer";
import { execFileSync } from "node:child_process";
import console from "node:console";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

export const REPORT_MARKER = "<!-- aiden-wire-budget-report -->";
export const ARTIFACT_PREFIX = "wire-budget-report-";

export function formatBytes(bytes) {
  return `${bytes.toLocaleString("en-US")} B`;
}

export function formatByteDelta(current, baseline) {
  if (typeof baseline !== "number" || !Number.isFinite(baseline)) {
    return "n/a";
  }
  const delta = current - baseline;
  const sign = delta > 0 ? "+" : "";
  const pct = baseline === 0 ? 0 : (delta / baseline) * 100;
  return `${sign}${delta.toLocaleString("en-US")} B (${sign}${pct.toFixed(1)}%)`;
}

export function selectLatestArtifact(artifacts, prefix = ARTIFACT_PREFIX) {
  return (
    [...artifacts]
      .filter(
        (artifact) =>
          !artifact.expired &&
          typeof artifact.name === "string" &&
          artifact.name.startsWith(prefix),
      )
      .sort((a, b) => Date.parse(b.created_at ?? "") - Date.parse(a.created_at ?? ""))[0] ?? null
  );
}

export function renderWireBudgetComment({ prReport, baseReport, prSha, baseSha }) {
  const baseById = new Map((baseReport?.scenarios ?? []).map((entry) => [entry.id, entry]));
  const rows = (prReport?.scenarios ?? []).map((scenario) => {
    const base = baseById.get(scenario.id);
    const status =
      scenario.rawBytes <= scenario.maxRawBytes && scenario.gzipBytes <= scenario.maxGzipBytes
        ? "PASS"
        : "FAIL";
    return `| \`${scenario.id}\` | ${formatBytes(scenario.rawBytes)} / ${formatBytes(scenario.maxRawBytes)} | ${formatByteDelta(scenario.rawBytes, base?.rawBytes)} | ${formatBytes(scenario.gzipBytes)} / ${formatBytes(scenario.maxGzipBytes)} | ${formatByteDelta(scenario.gzipBytes, base?.gzipBytes)} | ${status} |`;
  });

  const baselineLine = baseSha
    ? `Comparing PR commit \`${prSha.slice(0, 7)}\` against \`main\` (\`${baseSha.slice(0, 7)}\`).`
    : `Measured PR commit \`${prSha.slice(0, 7)}\` (no \`main\` baseline artifact found yet).`;

  return [
    REPORT_MARKER,
    "### HTTP & SSE Wire-Budget Report",
    "",
    baselineLine,
    "",
    "| Scenario | Raw UTF-8 (budget) | Raw delta vs `main` | Gzip (budget) | Gzip delta vs `main` | Status |",
    "| --- | ---: | ---: | ---: | ---: | :---: |",
    ...rows,
    "",
  ].join("\n");
}

function githubHeaders(token) {
  return {
    accept: "application/vnd.github+json",
    authorization: `Bearer ${token}`,
    "x-github-api-version": "2022-11-28",
    "user-agent": "aiden-wire-budget-report",
  };
}

async function fetchJson(url, token, fetchImpl = globalThis.fetch) {
  const response = await fetchImpl(url, { headers: githubHeaders(token) });
  if (!response.ok) {
    throw new Error(`GitHub API ${response.status} for ${url}`);
  }
  return await response.json();
}

async function downloadAndExtractJson(archiveUrl, token, fileNames, fetchImpl = globalThis.fetch) {
  const response = await fetchImpl(archiveUrl, { headers: githubHeaders(token) });
  if (!response.ok) {
    throw new Error(`Failed to download artifact (${response.status}) from ${archiveUrl}`);
  }
  const zipBuffer = Buffer.from(await response.arrayBuffer());
  const tempDir = await mkdtemp(path.join(os.tmpdir(), "aiden-wire-budget-"));
  try {
    const zipPath = path.join(tempDir, "artifact.zip");
    const extractDir = path.join(tempDir, "extracted");
    await writeFile(zipPath, zipBuffer);
    execFileSync("unzip", ["-oq", zipPath, "-d", extractDir], { stdio: "pipe" });
    const result = {};
    for (const fileName of fileNames) {
      try {
        const raw = await readFile(path.join(extractDir, fileName), "utf8");
        result[fileName] = JSON.parse(raw);
      } catch {
        result[fileName] = null;
      }
    }
    return result;
  } finally {
    await rm(tempDir, { recursive: true, force: true });
  }
}

export async function upsertPrComment({
  repo,
  prNumber,
  token,
  body,
  fetchImpl = globalThis.fetch,
}) {
  const baseApi = `https://api.github.com/repos/${repo}`;
  const comments = await fetchJson(
    `${baseApi}/issues/${prNumber}/comments?per_page=100`,
    token,
    fetchImpl,
  );
  const existing = comments.find(
    (comment) => typeof comment.body === "string" && comment.body.includes(REPORT_MARKER),
  );
  if (existing) {
    const response = await fetchImpl(`${baseApi}/issues/comments/${existing.id}`, {
      method: "PATCH",
      headers: { ...githubHeaders(token), "content-type": "application/json" },
      body: JSON.stringify({ body }),
    });
    if (!response.ok) {
      throw new Error(`Failed to update PR comment ${existing.id}: ${response.status}`);
    }
    return { action: "updated", id: existing.id };
  }

  const response = await fetchImpl(`${baseApi}/issues/${prNumber}/comments`, {
    method: "POST",
    headers: { ...githubHeaders(token), "content-type": "application/json" },
    body: JSON.stringify({ body }),
  });
  if (!response.ok) {
    throw new Error(`Failed to create PR comment on #${prNumber}: ${response.status}`);
  }
  const created = await response.json();
  return { action: "created", id: created.id };
}

async function main() {
  const token = process.env.GITHUB_TOKEN;
  const repo = process.env.GITHUB_REPOSITORY;
  const runId = process.env.WORKFLOW_RUN_ID;
  if (!token || !repo || !runId) {
    throw new Error("GITHUB_TOKEN, GITHUB_REPOSITORY, and WORKFLOW_RUN_ID are required.");
  }

  const baseApi = `https://api.github.com/repos/${repo}`;
  const prArtifactsPayload = await fetchJson(
    `${baseApi}/actions/runs/${runId}/artifacts?per_page=100`,
    token,
  );
  const prArtifact = selectLatestArtifact(prArtifactsPayload.artifacts ?? []);
  if (!prArtifact) {
    console.log("No wire-budget-report artifact found for this run; skipping comment.");
    return;
  }

  const prFiles = await downloadAndExtractJson(prArtifact.archive_download_url, token, [
    "wire-budget-report.json",
    "wire-budget-meta.json",
  ]);
  const prReport = prFiles["wire-budget-report.json"];
  const prMeta = prFiles["wire-budget-meta.json"];
  const prNumber = Number(process.env.PR_NUMBER || prMeta?.prNumber || 0);
  const prSha = String(process.env.PR_HEAD_SHA || prMeta?.headSha || "unknown");
  if (!prReport || !Number.isInteger(prNumber) || prNumber <= 0) {
    console.log("Wire-budget report or PR number missing; skipping comment.");
    return;
  }

  let baseReport = null;
  let baseSha = null;
  const mainRuns = await fetchJson(
    `${baseApi}/actions/workflows/ci.yml/runs?branch=main&event=push&status=success&per_page=10`,
    token,
  );
  for (const run of mainRuns.workflow_runs ?? []) {
    const runArtifacts = await fetchJson(
      `${baseApi}/actions/runs/${run.id}/artifacts?per_page=100`,
      token,
    );
    const artifact = selectLatestArtifact(runArtifacts.artifacts ?? []);
    if (!artifact) continue;
    const files = await downloadAndExtractJson(artifact.archive_download_url, token, [
      "wire-budget-report.json",
    ]);
    if (files["wire-budget-report.json"]) {
      baseReport = files["wire-budget-report.json"];
      baseSha = run.head_sha;
      break;
    }
  }

  const body = renderWireBudgetComment({ prReport, baseReport, prSha, baseSha });
  const outcome = await upsertPrComment({ repo, prNumber, token, body });
  console.log(`Wire-budget PR comment ${outcome.action} (id=${outcome.id}) on #${prNumber}.`);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  await main();
}
