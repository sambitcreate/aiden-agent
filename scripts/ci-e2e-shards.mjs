import { appendFileSync, readFileSync, readdirSync } from "node:fs";
import { spawnSync } from "node:child_process";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";
import {
  DEFAULT_SPEC_SECONDS,
  extractSpecSeconds,
  readTimingsStore,
  specWeight,
  timingPlatform,
  timingWeights,
  writeJson,
} from "./ci-e2e-timings.mjs";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

// Conservative complete file windows from hosted runs 41784199399 and 41789418295.
// Preserve larger historical weights; partial cancelled windows never lower them.
// Independent completed run 41778188548 validates the allocation and budget reserve.
// Weights affect scheduling only; newly discovered specs always run.
export const E2E_SHARD_COUNT = 6;
export const FILE_SECONDS = Object.freeze({
  "accessibility.spec.ts": 15,
  "agent-slider-settings.spec.ts": 14,
  "aiden-mcp-settings.spec.ts": 15,
  "app-controls.spec.ts": 59,
  "assistant-scheduled-profile.spec.ts": 67,
  "bot-access-requests.spec.ts": 30,
  "bot-browser.spec.ts": 21,
  "bot-computer-tab.spec.ts": 14,
  "bot-connect-card.spec.ts": 8,
  "bot-connector-watches.spec.ts": 30,
  "bot-handoff-own-screen.spec.ts": 10,
  "bot-messaging.spec.ts": 16,
  "bot-open-work.spec.ts": 30,
  "bot-peers.spec.ts": 30,
  "bot-plans.spec.ts": 28,
  "bot-routine-models.spec.ts": 30,
  "bot-sign-in.spec.ts": 5,
  "bots-persistence.spec.ts": 45,
  "bots-sidebar-panel.spec.ts": 7,
  "bots-starter.spec.ts": 22,
  "browser-agent.spec.ts": 38,
  "browser-cancellation.spec.ts": 66,
  "browser-grab.spec.ts": 60,
  "browser-initial-crash.spec.ts": 3,
  "browser-lifecycle.spec.ts": 237,
  "browser-throttling.spec.ts": 29,
  "browser-trust.spec.ts": 55,
  "browser.spec.ts": 166,
  "chat-follow-bottom.spec.ts": 61,
  "chat-fork.spec.ts": 13,
  "chat-message-queue.spec.ts": 263,
  "chat-shell-interactions.spec.ts": 310,
  "chat-top-bar.spec.ts": 166,
  "chats-that-run-chats.spec.ts": 18,
  "crash-reporting.spec.ts": 30,
  "create-images.spec.ts": 166,
  "custom-model-options.spec.ts": 54,
  "cut-off-reply.spec.ts": 21,
  "design-app-server.spec.ts": 22,
  "design-app-status.spec.ts": 24,
  "design-canvas.spec.ts": 180,
  "design-containment.spec.ts": 32,
  "design-live-board-tools.spec.ts": 20,
  "design-live-components.spec.ts": 28,
  "design-live-consistency.spec.ts": 20,
  "design-live-directions.spec.ts": 22,
  "design-live-feedback.spec.ts": 22,
  "design-live-frames.spec.ts": 26,
  "design-live-inspect.spec.ts": 22,
  "design-live-routes.spec.ts": 22,
  "design-live-styles.spec.ts": 24,
  "design-live-viewports.spec.ts": 22,
  "design-mock-app.spec.ts": 24,
  "design-mode.spec.ts": 65,
  "draft-agent-chats.spec.ts": 112,
  "environment-devices-agent.spec.ts": 21,
  "environment-devices-android.spec.ts": 19,
  "environment-devices-features.spec.ts": 18,
  "environment-devices-stream.spec.ts": 22,
  "environment-devices-tab.spec.ts": 23,
  "environment-focus.spec.ts": 76,
  "floating-chat.spec.ts": 28,
  "follow-through-lifecycle.spec.ts": 48,
  "guided-setup.spec.ts": 94,
  "inbox-sidebar.spec.ts": 59,
  "inline-visuals.spec.ts": 56,
  "keep-going-goals.spec.ts": 90,
  "keep-going-goals-computer-use.spec.ts": 5,
  "interrupted-question-resume.spec.ts": 75,
  "interrupted-reply-resume.spec.ts": 64,
  "linux-window-controls.spec.ts": 1,
  "live-app-control.spec.ts": 15,
  "lmstudio-chat-attachments.spec.ts": 22,
  "memory-list.spec.ts": 16,
  "model-call-retry.spec.ts": 26,
  "no-workspace-chat.spec.ts": 37,
  "onboarding-lmstudio.spec.ts": 41,
  "peer-project-clone.spec.ts": 11,
  "provider-artwork.spec.ts": 8,
  "provider-failure-actions.spec.ts": 26,
  "providers-settings.spec.ts": 25,
  "quick-view-cards.spec.ts": 27,
  "remote-access-lifecycle.spec.ts": 43,
  "settings-connectors.spec.ts": 39,
  "settings-model-picker.spec.ts": 20,
  "settings-simulator-ssh-hosts.spec.ts": 16,
  "settings-unification.spec.ts": 156,
  "studio-foundation.spec.ts": 30,
  "subagent-background.spec.ts": 18,
  "subagent-helper-chat.spec.ts": 14,
  "subagent-pill.spec.ts": 14,
  "subagent-workflows.spec.ts": 22,
  "svg-code-preview.spec.ts": 14,
  "terminal.spec.ts": 11,
  "transcript-image-consent.spec.ts": 30,
  "usage-data.spec.ts": 11,
  "usage-limit-wait.spec.ts": 18,
  "workspace-folder-missing.spec.ts": 8,
  "workspace-panel.spec.ts": 140,
  "workspace-settings.spec.ts": 12,
  "worktree-folder-deleted.spec.ts": 11,
});

export function discoverSpecs(directory = path.join(root, "tests/e2e")) {
  return readdirSync(directory, { recursive: true, withFileTypes: true })
    .filter((entry) => entry.isFile() && entry.name.endsWith(".spec.ts"))
    .map((entry) =>
      path.relative(directory, path.join(entry.parentPath, entry.name)).split(path.sep).join("/"),
    )
    .sort();
}

export function planShards(specs, count = E2E_SHARD_COUNT, options = {}) {
  if (!Number.isInteger(count) || count < 1 || count > 16)
    throw new Error("Invalid E2E shard count");
  if (
    !Array.isArray(specs) ||
    new Set(specs).size !== specs.length ||
    specs.some(
      (file) =>
        typeof file !== "string" ||
        !/^[\w/-]+(?:\.[\w-]+)*\.spec\.ts$/u.test(file) ||
        file.includes(".."),
    )
  ) {
    throw new Error("Invalid or duplicate E2E spec paths");
  }
  const files = specs.filter(
    (file) => !file.endsWith(".live.spec.ts") && file !== "diagnostics-production.spec.ts",
  );
  const recorded = options.recorded ?? {};
  const fallback = options.fallback ?? FILE_SECONDS;
  const weight = (file) =>
    specWeight(file, recorded, fallback, options.defaultSeconds ?? DEFAULT_SPEC_SECONDS);
  files.sort((a, b) => weight(b) - weight(a) || a.localeCompare(b, "en"));
  const shards = Array.from({ length: count }, (_, index) => ({
    index: index + 1,
    seconds: 0,
    files: [],
  }));
  for (const file of files) {
    const shard = shards.reduce((best, candidate) =>
      candidate.seconds < best.seconds ? candidate : best,
    );
    shard.files.push(file);
    shard.seconds += weight(file);
  }
  return shards;
}

export function loadRecordedWeights(filePath = process.env.AIDEN_E2E_TIMINGS, platform) {
  return timingWeights(readTimingsStore(filePath), platform ?? timingPlatform());
}

export function shardArguments(specs, selection, options = {}) {
  const match = /^([1-9][0-9]*)\/([1-9][0-9]*)$/u.exec(selection ?? "");
  if (!match || Number(match[1]) > Number(match[2]))
    throw new Error("Use an E2E shard such as 1/3");
  const shard = planShards(specs, Number(match[2]), options)[Number(match[1]) - 1];
  if (!shard.files.length) {
    if (options.allowEmpty) return { shard, args: [], empty: true };
    throw new Error("E2E shard must contain tests");
  }
  const patterns = shard.files.map(
    (file) => `(?:^|/)tests/e2e/${file.replace(/[.*+?^${}()|[\]\\]/gu, "\\$&")}$`,
  );
  return {
    shard,
    args: [
      "test",
      "--config=playwright.config.ts",
      "--workers=1",
      "--fail-on-flaky-tests",
      ...patterns,
    ],
  };
}

export function selectedSpecs(discovered, selection) {
  if (!selection || selection.e2e?.mode !== "related") return discovered;
  const wanted = selection.e2e.specs;
  if (!Array.isArray(wanted) || wanted.length === 0) return discovered;
  const present = new Set(discovered);
  if (wanted.some((file) => !present.has(file))) return discovered;
  return discovered.filter((file) => present.has(file) && wanted.includes(file));
}

// On a pull request the macOS shard runs only its planned macOS-only specs;
// on Linux every shard runs the exact planned hosted runnable specs from
// selection.linuxE2E so full and related runs share one canonical spec list
// with changes shard planning. A missing or malformed plan falls back to the
// ordinary selection (unless strict mode is enabled on a running Linux plan).
export function specsForRunner(discovered, selection, runner) {
  const specs = selectedSpecs(discovered, selection);
  if (runner === "macos") {
    const plan = selection?.macE2E;
    if (plan?.scope !== "macos" || !Array.isArray(plan.specs) || plan.specs.length === 0) {
      return specs;
    }
    const present = new Set(discovered);
    if (plan.specs.some((file) => !present.has(file))) return specs;
    const planned = new Set(plan.specs);
    return discovered.filter((file) => planned.has(file));
  }
  if (runner === "linux") {
    const plan = selection?.linuxE2E;
    if (
      !plan ||
      !LINUX_PLANNED_WEIGHT_SCOPES.has(plan.scope) ||
      !Array.isArray(plan.specs) ||
      plan.specs.length === 0
    ) {
      return specs;
    }
    const present = new Set(discovered);
    if (plan.specs.some((file) => !present.has(file))) return specs;
    const planned = new Set(plan.specs);
    return discovered.filter((file) => planned.has(file));
  }
  return specs;
}

function isValidPlannedWeights(specs, plan, allowedScopes) {
  if (
    !plan ||
    !allowedScopes.has(plan.scope) ||
    !Array.isArray(plan.specs) ||
    plan.specs.length === 0
  ) {
    return false;
  }
  if (!plan.weights || typeof plan.weights !== "object" || Array.isArray(plan.weights))
    return false;
  if (specs.length !== plan.specs.length) return false;
  const planned = new Set(plan.specs);
  return specs.every(
    (file) => planned.has(file) && Number.isFinite(plan.weights[file]) && plan.weights[file] > 0,
  );
}

const MACOS_PLANNED_WEIGHT_SCOPES = new Set(["macos"]);
const LINUX_PLANNED_WEIGHT_SCOPES = new Set(["all", "related"]);

// Keep dynamic E2E shard assignment on the exact effective platform weights
// that sized the matrix in the changes job, even if the timing cache changes
// or fails to restore between jobs.
export function recordedWeightsForRunner(
  specs,
  selection,
  runner,
  fallbackRecorded = {},
  { strict = false } = {},
) {
  if (
    runner === "macos" &&
    isValidPlannedWeights(specs, selection?.macE2E, MACOS_PLANNED_WEIGHT_SCOPES)
  ) {
    return Object.fromEntries(specs.map((file) => [file, selection.macE2E.weights[file]]));
  }
  if (runner === "linux") {
    if (isValidPlannedWeights(specs, selection?.linuxE2E, LINUX_PLANNED_WEIGHT_SCOPES)) {
      return Object.fromEntries(specs.map((file) => [file, selection.linuxE2E.weights[file]]));
    }
    if (strict && selection?.linuxE2E?.run === true) {
      const plannedCount = Array.isArray(selection.linuxE2E.specs)
        ? selection.linuxE2E.specs.length
        : 0;
      throw new Error(
        `Linux E2E shard plan/weights mismatch: planned ${plannedCount} specs, resolved ${specs.length} specs`,
      );
    }
  }
  return fallbackRecorded;
}

export function readTestSelection(filePath = process.env.AIDEN_CI_TEST_SELECTION) {
  if (!filePath) return null;
  try {
    return JSON.parse(readFileSync(filePath, "utf8"));
  } catch {
    return null;
  }
}

function writeShardTimings(reportPath, outputPath) {
  try {
    const extracted = extractSpecSeconds(JSON.parse(readFileSync(reportPath, "utf8")));
    writeJson(outputPath, extracted);
  } catch {
    // A missing or truncated Playwright report must not fail the shard after tests.
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const selection = readTestSelection();
  const runner = process.env.AIDEN_E2E_RUNNER;
  const specs = specsForRunner(discoverSpecs(), selection, runner);
  const { shard, args, empty } = shardArguments(specs, process.argv[2], {
    recorded: recordedWeightsForRunner(specs, selection, runner, loadRecordedWeights(), {
      strict: runner === "linux" && selection?.linuxE2E?.run === true,
    }),
    allowEmpty:
      selection?.e2e?.mode === "related" ||
      (runner === "macos" && selection?.macE2E?.scope === "macos"),
  });
  if (process.argv[3] === "--list") {
    process.stdout.write(`${JSON.stringify(shard, null, 2)}\n`);
  } else {
    if (process.argv.length !== 3) throw new Error("Unexpected E2E shard arguments");
    if (empty) {
      process.stdout.write(`Electron shard ${shard.index}: 0 spec files selected; skipping.\n`);
      if (process.env.GITHUB_STEP_SUMMARY) {
        appendFileSync(
          process.env.GITHUB_STEP_SUMMARY,
          `Electron shard ${shard.index}: 0 spec files selected; skipped.\n`,
        );
      }
    } else {
      const start = Date.now();
      const result = spawnSync(
        process.execPath,
        [path.join(root, "node_modules/@playwright/test/cli.js"), ...args],
        {
          cwd: root,
          env: process.env,
          stdio: "inherit",
        },
      );
      const seconds = Math.round((Date.now() - start) / 1000);
      const success = !result.error && result.status === 0;
      writeShardTimings(
        path.join(root, "test-results/e2e-playwright.json"),
        path.join(root, "test-results/e2e-shard-timings.json"),
      );
      if (process.env.GITHUB_STEP_SUMMARY) {
        appendFileSync(
          process.env.GITHUB_STEP_SUMMARY,
          `Electron shard ${shard.index}: ${shard.files.length} spec files, ${seconds}s, ${success ? "passed" : "failed"}.\n`,
        );
      }
      process.exitCode = success ? 0 : 1;
    }
  }
}
