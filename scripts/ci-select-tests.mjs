import { appendFileSync } from "node:fs";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";
import { detectChangedAreas } from "./ci-changes.mjs";
import { E2E_SHARD_COUNT, discoverSpecs, loadRecordedWeights } from "./ci-e2e-shards.mjs";
import { writeJson } from "./ci-e2e-timings.mjs";
import {
  LINUX_E2E_MAX_SHARDS,
  planLinuxE2E,
  planMacE2E,
  readE2ESpecMap,
  selectReachableTests,
} from "./ci-related-tests.mjs";
import { PROJECT_ROOT, readRegistry } from "./ci-test-registry.mjs";

export function buildTestSelection(options = {}) {
  const detection = options.detection ?? detectChangedAreas(options);
  const eventName =
    options.eventName ?? options.env?.GITHUB_EVENT_NAME ?? process.env.GITHUB_EVENT_NAME ?? "push";
  const registry = options.registry ?? readRegistry();
  const testFiles = (registry.lanes ?? []).flatMap((lane) => lane.files ?? []);
  const selection = selectReachableTests({
    eventName,
    changedPaths: detection.changedPaths ?? options.changedPaths ?? [],
    testFiles,
    specs: options.specs ?? discoverSpecs(),
    sourceFiles: options.sourceFiles,
    readFile: options.readFile,
    map: options.map,
  });
  if (
    selection.unit.mode === "all" &&
    selection.e2e.mode === "all" &&
    selection.reason === "related"
  ) {
    selection.reason =
      selection.unit.reason === "infrastructure" || selection.e2e.reason === "infrastructure"
        ? "infrastructure"
        : selection.unit.reason;
  }
  const timingsPath =
    options.timingsPath ??
    (options.env ? options.env.AIDEN_E2E_TIMINGS : process.env.AIDEN_E2E_TIMINGS);
  const recorded =
    options.recorded ??
    (options.weights === undefined
      ? timingsPath
        ? loadRecordedWeights(timingsPath, "darwin")
        : {}
      : undefined);
  const linuxRecorded =
    options.linuxRecorded ??
    (options.linuxWeights === undefined
      ? timingsPath
        ? loadRecordedWeights(timingsPath, "linux")
        : {}
      : undefined);
  const macE2E = planMacE2E({
    eventName,
    desktop: detection.desktop === true,
    e2e: selection.e2e,
    map: options.map ?? readE2ESpecMap(),
    shardCount: options.shardCount ?? E2E_SHARD_COUNT,
    weights: options.weights,
    recorded,
    fallback: options.fallback,
  });
  const linuxE2E = planLinuxE2E({
    desktop: detection.desktop === true,
    linux: detection.linux === true,
    e2e: selection.e2e,
    shardCount: options.linuxShardCount ?? LINUX_E2E_MAX_SHARDS,
    weights: options.linuxWeights,
    recorded: linuxRecorded,
    fallback: options.fallback,
  });
  return {
    ...selection,
    macE2E,
    linuxE2E,
    changedCount: detection.changedCount ?? (detection.changedPaths ?? []).length,
    decisionReason: detection.reason,
  };
}

export function formatMacE2ESummary(macE2E) {
  const runners = macE2E.shards.length;
  const runnerLabel = `${runners} ${runners === 1 ? "runner" : "runners"}`;
  if (macE2E.scope === "macos") {
    return `macOS E2E: ${macE2E.specs.length} macOS-only specs on ${runnerLabel}; Linux runs the rest.`;
  }
  if (macE2E.scope === "all") {
    return `macOS E2E: full suite on ${runnerLabel}.`;
  }
  return "macOS E2E: none selected; Linux runs the selected specs.";
}

export function formatLinuxE2ESummary(linuxE2E) {
  const runners = linuxE2E.shards.length;
  const runnerLabel = `${runners} ${runners === 1 ? "runner" : "runners"}`;
  if (!linuxE2E.run || linuxE2E.scope === "none") {
    return "Linux E2E: skipped (desktop and linux areas unselected).";
  }
  if (linuxE2E.scope === "related") {
    return `Linux E2E: ${linuxE2E.specs.length} selected specs on ${runnerLabel}.`;
  }
  return `Linux E2E: full suite (${linuxE2E.specs.length} specs) on ${runnerLabel}.`;
}

function main() {
  const selection = buildTestSelection();
  const outputPath =
    process.env.AIDEN_CI_TEST_SELECTION_OUT ?? path.join(PROJECT_ROOT, "ci-test-selection.json");
  writeJson(outputPath, selection);
  const cliNote = selection.cli?.run === false ? ", cli-package skipped" : "";
  const summary =
    selection.unit.mode === "related" || selection.e2e.mode === "related"
      ? `CI test selection: ${selection.unit.mode === "related" ? selection.unit.files.length : "all"} unit files, ${selection.e2e.mode === "related" ? selection.e2e.specs.length : "all"} E2E specs${cliNote} (${selection.reason}).`
      : `CI test selection: full suites (${selection.reason}).`;
  if (process.env.GITHUB_OUTPUT) {
    // A skipped job still parses its matrix, so an unused plan keeps one shard.
    const shards = selection.macE2E.shards.length > 0 ? selection.macE2E.shards : [1];
    const linuxShards = selection.linuxE2E.shards.length > 0 ? selection.linuxE2E.shards : [1];
    appendFileSync(
      process.env.GITHUB_OUTPUT,
      `selection_reason=${selection.reason}\nmac_e2e=${selection.macE2E.run ? "true" : "false"}\nmac_e2e_shards=${JSON.stringify(shards)}\nlinux_e2e_shards=${JSON.stringify(linuxShards)}\n`,
    );
  }
  const macSummary = formatMacE2ESummary(selection.macE2E);
  const linuxSummary = formatLinuxE2ESummary(selection.linuxE2E);
  if (process.env.GITHUB_STEP_SUMMARY) {
    appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${summary}\n${macSummary}\n${linuxSummary}\n`);
  }
  process.stdout.write(`${summary}\n${macSummary}\n${linuxSummary}\n`);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main();
}
