import assert from "node:assert/strict";
import { Buffer } from "node:buffer";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import process from "node:process";
import test from "node:test";

import {
  analyzeChangedPaths,
  buildDiffArgs,
  classifyChangedPath,
  decideChangedAreas,
  detectChangedAreas,
  isParityTestPath,
  isSafeDocumentationPath,
  parseChangedPaths,
  writeChangedAreaOutputs,
} from "./ci-changes.mjs";

const allFalse = {
  android: false,
  apple: false,
  catalog: false,
  cli: false,
  desktop: false,
  ios: false,
  linux: false,
  rust: false,
};
const allTrue = Object.fromEntries(Object.keys(allFalse).map((name) => [name, true]));

function select(...names) {
  return { ...allFalse, ...Object.fromEntries(names.map((name) => [name, true])) };
}

function areasOf(result) {
  return Object.fromEntries(Object.keys(allFalse).map((name) => [name, result[name]]));
}

const desktopOnly = select("desktop", "catalog");

test("changed-area classification is conservative and table-driven", () => {
  const cases = [
    ["docs/guide.md", allFalse],
    ["docs/executable.js", desktopOnly],
    ["docs/chatgpt-ui-element-specimen.html", desktopOnly],
    ["docs/design-guide.md", desktopOnly],
    ["docs/analytics.md", desktopOnly],
    ["README.md", allFalse],
    ["CHANGELOG.markdown", allFalse],
    ["AGENTS.md", desktopOnly],
    ["CLAUDE.md", allFalse],
    ["PRODUCT.md", allFalse],
    ["LICENSE.md", allFalse],
    ["THIRD_PARTY_NOTICES.md", select("desktop", "catalog", "cli", "linux")],
    ["LICENSE", allTrue],
    ["NOTES.md", allTrue],
    [".papercuts/troubleshooting.md", allFalse],
    [".memory/bots.md", allFalse],
    [".memory/notes/history.md", allFalse],
    [".memory/state.json", allTrue],
    ["android/app/src/main/MainActivity.kt", select("android")],
    ["android/app/build.gradle.kts", select("android")],
    ["ios/AidenOnTheGo/ContentView.swift", select("ios")],
    ["renderer/components/chat.tsx", desktopOnly],
    ["renderer/components/settings/linux-keyring.tsx", select("desktop", "catalog", "linux")],
    [
      "renderer/assets/provider-logos/anthropic.svg",
      select("desktop", "catalog", "ios", "android"),
    ],
    ["renderer/lib/settings-section.ts", select("desktop", "catalog", "cli")],
    ["renderer/preload-channels.ts", select("desktop", "catalog", "cli")],
    ["assets/mobile-nav-icons/bots-filled.svg", select("ios", "android")],
    ["tests/e2e/chat.spec.ts", desktopOnly],
    ["tests/e2e/linux-packaging.spec.ts", select("desktop", "catalog", "linux")],
    ["renderer/shared/provider.ts", select("desktop", "catalog", "cli", "linux")],
    ["renderer/shared/appearance.ts", allTrue],
    ["renderer/shared/generation-timeline.ts", allTrue],
    ["renderer/shared/image-generation/aspect-ratio.ts", allTrue],
    ["renderer/shared/image-generation/placeholder-spec.ts", allTrue],
    ["main/services/chat.ts", select("desktop", "catalog", "cli", "linux")],
    ["main/loaded-subsystems.ts", select("desktop", "catalog", "cli", "linux")],
    ["main/services/chat-store.ts", select("desktop", "catalog", "cli", "linux")],
    ["main/shared/guards.ts", select("desktop", "catalog", "cli", "linux", "ios", "android")],
    [
      "main/services/gemini-live/protocol.ts",
      select("desktop", "catalog", "cli", "linux", "ios", "android"),
    ],
    [
      "main/services/host-run-registry.ts",
      select("desktop", "catalog", "cli", "linux", "ios", "android"),
    ],
    [
      "main/services/aiden-remote-router.ts",
      select("desktop", "catalog", "cli", "linux", "ios", "android"),
    ],
    [
      "main/handlers/aiden-remote.ts",
      select("desktop", "catalog", "cli", "linux", "ios", "android"),
    ],
    ["native/apple-foundation-models/Package.swift", select("desktop", "catalog", "apple")],
    ["native/cua-s1-forms/Package.swift", select("desktop", "catalog", "apple")],
    [
      "native/cua-s1-forms/Sources/AidenCuaS1FormsCore/Planner.swift",
      select("desktop", "catalog", "apple"),
    ],
    ["native/worktree-file-io/main.c", select("desktop", "catalog", "cli", "linux")],
    [
      "protocol/aiden-remote/v1/fixtures/contract.json",
      select("desktop", "catalog", "cli", "ios", "android", "rust"),
    ],
    [
      "protocol/aiden-appearance-v1.json",
      select("desktop", "catalog", "cli", "ios", "android", "rust"),
    ],
    ["packages/cli/src/commands.ts", select("desktop", "catalog", "cli")],
    ["packages/cli/package.json", select("desktop", "catalog", "cli")],
    ["packages/cli/src/remote.ts", select("desktop", "catalog", "cli", "ios", "android")],
    ["packages/cli/src/remote-bots.ts", select("desktop", "catalog", "cli", "ios", "android")],
    ["packages/cli/src/remote-chats.ts", select("desktop", "catalog", "cli", "ios", "android")],
    ["packages/cli/src/remote-worktrees.ts", select("desktop", "catalog", "cli", "ios", "android")],
    ["resources/model-capabilities.json", select("desktop", "cli", "linux", "catalog")],
    ["packaging/aur/aiden-agent-bin/PKGBUILD", select("desktop", "catalog", "linux")],
    ["rust/crates/aiden-core/src/lib.rs", select("rust")],
    ["rust/parity/entries/desktop.json", select("rust")],
    ["rust/parity/reference/desktop/a11y/aiden-light-14/reference.png", select("rust")],
    ["rust/tools/reference-shots/run.mjs", select("rust", "desktop", "catalog")],
    ["rust/tools/linux/run.sh", select("rust", "desktop", "catalog", "linux")],
    ["rust/Cargo.lock", select("rust")],
    ["resources/generative-ui/runtime.js", allTrue],
    ["scripts/ci-changes.mjs", allTrue],
    [".githooks/pre-commit", allTrue],
    [".githooks/pre-push", allTrue],
    ["scripts/ci-test-registry.json", desktopOnly],
    [".github/workflows/ci.yml", allTrue],
    ["package.json", allTrue],
    ["package-lock.json", allTrue],
    ["vite.config.ts", allTrue],
    [".oxfmtrc.json", allTrue],
    ["unknown/new-file.bin", allTrue],
    ["marketing/rive/aiden/scene.rml", allFalse],
    ["marketing/rive/tools/render.py", allFalse],
    ["marketing/rive/exports/aiden.riv", allFalse],
    ["marketing/rive/README.md", allFalse],
    ["marketing/../main/services/chat.ts", allTrue],
    ["website/src/App.tsx", allFalse],
    ["website/package.json", allFalse],
    ["website/wrangler.jsonc", allFalse],
    ["website/cloudflare/download-redirect/index.mjs", allFalse],
    [".github/workflows/website.yml", allFalse],
    [".github/workflows/website-preview-cleanup.yml", allFalse],
    ["website/../main/services/chat.ts", allTrue],
  ];

  for (const [path, expected] of cases) {
    assert.deepEqual(classifyChangedPath(path), expected, path);
    assert.deepEqual(decideChangedAreas([path]), expected, path);
  }
  assert.equal(analyzeChangedPaths([".oxfmtrc.json"]).reason, "changed-paths");
  assert.equal(analyzeChangedPaths(["unknown/new-file.bin"]).reason, "unknown-path");
});

test("the rust-parity decision covers TS test files without building the Rust workspace", () => {
  for (const path of [
    "main/services/chat.test.ts",
    "renderer/components/chat.test.tsx",
    "renderer/lib/chat-copy-view.test.ts",
    "tests/e2e/chat.spec.ts",
    "packages/cli/tests/bundle.test.mjs",
  ]) {
    const result = analyzeChangedPaths([path]);
    assert.equal(result["rust-parity"], true, path);
    assert.equal(result.rust, false, `a TS test change must not run the Rust build: ${path}`);
    assert.equal(isParityTestPath(path), true, path);
  }
  // A script change is infrastructure: it already selects every job, Rust included.
  assert.equal(analyzeChangedPaths(["scripts/check-ci-policy.test.mjs"])["rust-parity"], true);
  assert.equal(analyzeChangedPaths(["scripts/check-ci-policy.test.mjs"]).rust, true);
  assert.equal(isParityTestPath("scripts/check-ci-policy.test.mjs"), true);
  for (const path of [
    "docs/guide.md",
    "renderer/components/chat.tsx",
    "main/services/chat.ts",
    "tests/e2e/chat.ts",
    "rust/crates/aiden-core/src/lib.rs",
    "node_modules/pkg/index.test.ts",
  ]) {
    assert.equal(isParityTestPath(path), false, path);
  }
  assert.equal(analyzeChangedPaths(["docs/guide.md"])["rust-parity"], false);
  assert.equal(analyzeChangedPaths(["renderer/components/chat.tsx"])["rust-parity"], false);
  // A Rust change selects every Rust job, the parity check included.
  assert.equal(analyzeChangedPaths(["rust/parity/entries/desktop.json"])["rust-parity"], true);
  assert.equal(analyzeChangedPaths(["rust/crates/aiden-core/src/lib.rs"]).rust, true);
  assert.equal(analyzeChangedPaths(["unknown/new-file.bin"])["rust-parity"], true);

  const directory = mkdtempSync(join(tmpdir(), "ci-changes-rust-"));
  try {
    const outputPath = join(directory, "output");
    writeChangedAreaOutputs(analyzeChangedPaths(["main/services/chat.test.ts"]), outputPath);
    const output = readFileSync(outputPath, "utf8");
    assert.match(output, /^rust=false$/mu);
    assert.match(output, /^rust-parity=true$/mu);
    assert.match(output, /^desktop=true$/mu);
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test("scoped paths never select mobile or Apple jobs for desktop-only server changes", () => {
  const desktopServer = decideChangedAreas([
    "main/services/chat.ts",
    "renderer/components/chat.tsx",
  ]);
  assert.equal(desktopServer.ios, false);
  assert.equal(desktopServer.android, false);
  assert.equal(desktopServer.apple, false);

  // A protocol change and a Remote server change together still reach every
  // contract consumer.
  assert.deepEqual(
    decideChangedAreas([
      "protocol/aiden-remote/v1/fixtures/contract.json",
      "main/services/aiden-remote-router.ts",
    ]),
    select("desktop", "catalog", "cli", "linux", "ios", "android", "rust"),
  );
  // A CLI-only change keeps the desktop lanes, which run the CLI package tests.
  assert.deepEqual(
    decideChangedAreas(["packages/cli/src/commands.ts", ".memory/cli.md"]),
    select("desktop", "catalog", "cli"),
  );
});

test("public Remote parser and DTO edits select both native clients without a server-file change", () => {
  for (const path of [
    "renderer/shared/background-jobs.ts",
    "renderer/shared/subagent-runs.ts",
    "renderer/shared/bot-connector-watches.ts",
    "renderer/shared/bot-open-work.ts",
    "renderer/shared/bot-routine-models.ts",
    "renderer/shared/bot-routine-model-directory.ts",
    "renderer/shared/bot-presets.ts",
    "renderer/shared/bot-peers.ts",
    "renderer/shared/bot-execution-resume.ts",
    "renderer/shared/bot-access-requests.ts",
    "renderer/shared/bot-issues.ts",
    "renderer/shared/bot-messages.ts",
    "renderer/shared/bot-plans.ts",
    "renderer/shared/bot-routine-schedule.ts",
    "renderer/shared/bot-routine-proposals.ts",
    "renderer/shared/bot-memory.ts",
    "renderer/shared/bot-handoffs.ts",
    "renderer/shared/chat-run-input.ts",
    "renderer/shared/chat-row-state.ts",
    "renderer/shared/chat-copy-contract.ts",
    "renderer/shared/devices.ts",
    "renderer/shared/app-controls.ts",
    "renderer/shared/tool-approval-scope.ts",
  ]) {
    assert.deepEqual(decideChangedAreas([path]), allTrue, path);
  }
});

test("phone connect cards, message outcomes, triage and approval/provider inputs keep native validation", () => {
  for (const path of [
    "renderer/shared/bot-connections.ts",
    "renderer/shared/provider-failure.ts",
    "renderer/shared/chat-triage.ts",
    "renderer/shared/assistant.ts",
    "renderer/shared/custom-model-options.ts",
  ]) {
    assert.deepEqual(decideChangedAreas([path]), allTrue, path);
  }
});

test("newly routed Remote and native-cited shared contracts select both native clients", () => {
  for (const path of [
    "renderer/shared/chat-started-by.ts",
    "renderer/shared/scheduled-task-trigger.ts",
    "renderer/shared/ipc-chat-schedule-contracts.ts",
    "renderer/shared/subagent-escalations.ts",
    "renderer/shared/generation-thinking.ts",
    "renderer/shared/approval-card-model.ts",
    "renderer/shared/unicode-prefix.ts",
    "renderer/shared/model-visibility.ts",
    "renderer/shared/subagent-safe-text.ts",
  ]) {
    assert.deepEqual(decideChangedAreas([path]), allTrue, path);
  }
});

test("host-only shared helpers still avoid unrelated native and Apple jobs", () => {
  for (const path of [
    "renderer/shared/provider.ts",
    "renderer/shared/aiden-mcp.ts",
    "renderer/shared/analytics.ts",
    "renderer/shared/design-canvas/drawing.ts",
  ]) {
    assert.deepEqual(
      decideChangedAreas([path]),
      select("desktop", "catalog", "cli", "linux"),
      path,
    );
  }
});

test("non-host directories ignore LINUX_SPECIFIC token promotion", () => {
  for (const [path, expected] of [
    ["ios/AidenOnTheGo/Models/LinuxHostView.swift", select("ios")],
    ["ios/AidenOnTheGo/Models/linux-host.swift", select("ios")],
    ["android/app/src/main/java/linux_helper.kt", select("android")],
    [
      "protocol/aiden-remote/v1/fixtures/linux-host.json",
      select("desktop", "catalog", "cli", "ios", "android", "rust"),
    ],
    ["packages/cli/src/linux-notes.ts", select("desktop", "catalog", "cli")],
    ["packages/cli/src/remote-linux.ts", select("desktop", "catalog", "cli", "ios", "android")],
    [
      "native/apple-foundation-models/Sources/linux-stub.swift",
      select("desktop", "catalog", "apple"),
    ],
    ["native/cua-s1-forms/Sources/linux-stub.swift", select("desktop", "catalog", "apple")],
    ["assets/mobile-nav-icons/linux-filled.svg", select("ios", "android")],
    ["renderer/assets/provider-logos/linux.svg", select("desktop", "catalog", "ios", "android")],
  ]) {
    const areas = classifyChangedPath(path);
    assert.equal(areas.linux, false, `${path} should not promote linux`);
    assert.deepEqual(areas, expected, path);
  }
});

test("documentation-only decisions are restricted to the explicit safe paths", () => {
  assert.equal(isSafeDocumentationPath("docs/reference.txt"), false);
  assert.equal(isSafeDocumentationPath("README.md"), true);
  assert.equal(isSafeDocumentationPath("CONTRIBUTING.md"), true);
  assert.equal(isSafeDocumentationPath("SECURITY.md"), true);
  assert.equal(isSafeDocumentationPath("CODE_OF_CONDUCT.md"), true);
  assert.equal(isSafeDocumentationPath("CLAUDE.md"), true);
  assert.equal(isSafeDocumentationPath("PRODUCT.md"), true);
  assert.equal(isSafeDocumentationPath("LICENSE.md"), true);
  assert.equal(isSafeDocumentationPath(".github/ISSUE_TEMPLATE/config.yml"), true);
  assert.equal(isSafeDocumentationPath(".github/ISSUE_TEMPLATE/bug_report.yml"), true);
  assert.equal(isSafeDocumentationPath(".github/ISSUE_TEMPLATE/feature_request.yaml"), true);
  assert.equal(isSafeDocumentationPath(".github/ISSUE_TEMPLATE/legacy.md"), true);
  assert.equal(isSafeDocumentationPath(".github/pull_request_template.md"), true);
  assert.equal(isSafeDocumentationPath(".github/PULL_REQUEST_TEMPLATE.md"), true);
  assert.equal(isSafeDocumentationPath(".github/PULL_REQUEST_TEMPLATE/default.md"), true);
  // Tests or packaging read these documents.
  assert.equal(isSafeDocumentationPath("AGENTS.md"), false);
  assert.equal(isSafeDocumentationPath("docs/analytics.md"), false);
  assert.equal(isSafeDocumentationPath("docs/design-guide.md"), false);
  assert.equal(isSafeDocumentationPath("THIRD_PARTY_NOTICES.md"), false);
  assert.equal(isSafeDocumentationPath("LICENSE"), false);
  assert.equal(isSafeDocumentationPath("NOTES.md"), false);
  assert.equal(isSafeDocumentationPath(".papercuts/notes.md"), true);
  assert.equal(isSafeDocumentationPath(".memory/notes.md"), true);
  assert.equal(isSafeDocumentationPath(".memory/../main/notes.md"), false);
  assert.equal(isSafeDocumentationPath("android/README.md"), false);
  assert.equal(isSafeDocumentationPath(".github/README.md"), false);
  assert.equal(isSafeDocumentationPath(".github/ISSUE_TEMPLATE/script.sh"), false);
  assert.equal(isSafeDocumentationPath(".github/workflows/ci.yml"), false);
  assert.equal(isSafeDocumentationPath(".github/CODEOWNERS"), false);
  assert.equal(isSafeDocumentationPath("renderer/AGENTS.md"), false);
  assert.equal(isSafeDocumentationPath("docs/../main/service.ts"), false);

  assert.deepEqual(
    decideChangedAreas(["docs/guide.md", "android/app/build.gradle"]),
    select("android"),
  );
  assert.deepEqual(decideChangedAreas(["README.md", "unknown/new-file.bin"]), allTrue);
  assert.deepEqual(
    analyzeChangedPaths([
      "docs/guide.md",
      "README.md",
      "CONTRIBUTING.md",
      "SECURITY.md",
      ".github/ISSUE_TEMPLATE/bug_report.yml",
      ".github/pull_request_template.md",
      ".memory/ci.md",
    ]),
    {
      ...allFalse,
      areas: allFalse,
      "rust-parity": false,
      changedCount: 7,
      safeDocsOnly: true,
      reason: "documentation-only",
    },
  );
  assert.deepEqual(analyzeChangedPaths(["CLAUDE.md", "renderer/components/chat.tsx"]), {
    ...desktopOnly,
    areas: desktopOnly,
    "rust-parity": false,
    changedCount: 2,
    safeDocsOnly: false,
    reason: "changed-paths",
  });
});

test("marketing assets skip every check only when nothing else changed", () => {
  assert.deepEqual(
    analyzeChangedPaths([
      "marketing/rive/exports/aiden.riv",
      "marketing/rive/README.md",
      "docs/guide.md",
    ]),
    {
      ...allFalse,
      areas: allFalse,
      "rust-parity": false,
      changedCount: 3,
      safeDocsOnly: false,
      reason: "marketing-only",
    },
  );
  assert.deepEqual(
    analyzeChangedPaths(["marketing/rive/aiden/scene.rml", "renderer/components/chat.tsx"]),
    {
      ...desktopOnly,
      areas: desktopOnly,
      "rust-parity": false,
      changedCount: 2,
      safeDocsOnly: false,
      reason: "changed-paths",
    },
  );
  assert.deepEqual(
    decideChangedAreas(["marketing/rive/tools/render.py", "scripts/ci-changes.mjs"]),
    allTrue,
  );

  const directory = mkdtempSync(join(tmpdir(), "ci-changes-"));
  try {
    const outputPath = join(directory, "output");
    writeChangedAreaOutputs(analyzeChangedPaths(["marketing/rive/exports/aiden.riv"]), outputPath);
    const output = readFileSync(outputPath, "utf8");
    assert.match(output, /^decision_reason=marketing-only$/mu);
    assert.match(
      output,
      /^summary=CI changed-area decision: marketing-only \(1 changed paths\)\.$/mu,
    );
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test("website changes skip app areas only when nothing else changed", () => {
  assert.deepEqual(
    analyzeChangedPaths([
      "website/src/App.tsx",
      "website/public/_headers",
      "website/wrangler.jsonc",
      ".github/workflows/website.yml",
      ".github/workflows/website-preview-cleanup.yml",
      "docs/guide.md",
    ]),
    {
      ...allFalse,
      areas: allFalse,
      "rust-parity": false,
      changedCount: 6,
      safeDocsOnly: false,
      reason: "website-only",
    },
  );
  assert.deepEqual(analyzeChangedPaths(["website/src/App.tsx", "renderer/components/chat.tsx"]), {
    ...desktopOnly,
    areas: desktopOnly,
    "rust-parity": false,
    changedCount: 2,
    safeDocsOnly: false,
    reason: "changed-paths",
  });
  assert.deepEqual(decideChangedAreas(["website/src/App.tsx", "scripts/ci-changes.mjs"]), allTrue);

  const directory = mkdtempSync(join(tmpdir(), "ci-changes-"));
  try {
    const outputPath = join(directory, "output");
    writeChangedAreaOutputs(analyzeChangedPaths(["website/src/App.tsx"]), outputPath);
    const output = readFileSync(outputPath, "utf8");
    assert.match(output, /^decision_reason=website-only$/mu);
    assert.match(
      output,
      /^summary=CI changed-area decision: website-only \(1 changed paths\)\.$/mu,
    );
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test("NUL-delimited changed paths preserve rename, deletion, and newline names", () => {
  const paths = parseChangedPaths(
    Buffer.from("android/old.txt\0android/new.txt\0renderer/line\nname.ts\0"),
  );
  assert.deepEqual(paths, ["android/old.txt", "android/new.txt", "renderer/line\nname.ts"]);
  assert.deepEqual(decideChangedAreas(paths), select("android", "desktop", "catalog"));
  assert.deepEqual(decideChangedAreas(parseChangedPaths("ios/deleted.swift\0")), select("ios"));
});

test("pull requests use the actual triple-dot range and pushes use a two-dot range", () => {
  assert.deepEqual(buildDiffArgs({ eventName: "pull_request", baseSha: "base", headSha: "head" }), [
    "diff",
    "--name-only",
    "--no-renames",
    "-z",
    "base...head",
  ]);
  assert.deepEqual(buildDiffArgs({ eventName: "merge_group", baseSha: "base", headSha: "head" }), [
    "diff",
    "--name-only",
    "--no-renames",
    "-z",
    "base...head",
  ]);
  assert.deepEqual(buildDiffArgs({ eventName: "push", baseSha: "base", headSha: "head" }), [
    "diff",
    "--name-only",
    "--no-renames",
    "-z",
    "base..head",
  ]);
});

function fakeGit({
  diffStatus = 0,
  diffOutput = "renderer/app.tsx\0",
  catFileStatus = 0,
  mergeBaseStatus = 0,
  mergeBaseOutput = `${"a".repeat(40)}\n`,
  showStatus = 0,
} = {}) {
  const calls = [];
  const spawn = (command, args, options) => {
    calls.push({ command, args, options });
    if (args[0] === "cat-file") {
      return { status: catFileStatus, stdout: "", stderr: "" };
    }
    if (args[0] === "merge-base") {
      return { status: mergeBaseStatus, stdout: mergeBaseOutput, stderr: "" };
    }
    if (args[0] === "show") {
      return { status: showStatus, stdout: "{}", stderr: "" };
    }
    return { status: diffStatus, stdout: diffOutput, stderr: "" };
  };
  return { calls, spawn };
}

test("git-backed detection reads only NUL-safe output and fails open", () => {
  const pullRequest = fakeGit({ diffOutput: "renderer/app.tsx\0" });
  const result = detectChangedAreas({
    baseSha: "base",
    cwd: "/repo",
    env: {},
    eventName: "pull_request",
    headSha: "head",
    spawn: pullRequest.spawn,
  });
  assert.deepEqual(areasOf(result), desktopOnly);
  assert.equal(pullRequest.calls[2].args.at(-1), "base...head");
  assert.equal(pullRequest.calls[2].options.shell, false);

  const push = fakeGit({ diffOutput: "android/app/build.gradle\0" });
  const pushResult = detectChangedAreas({
    baseSha: "base",
    env: {},
    eventName: "push",
    headSha: "head",
    spawn: push.spawn,
  });
  assert.deepEqual(areasOf(pushResult), select("android"));
  assert.equal(push.calls[2].args.at(-1), "base..head");

  for (const invalid of [
    { baseSha: "", headSha: "head" },
    // A created branch whose merge base with main cannot be found.
    { baseSha: "0".repeat(40), headSha: "head", mergeBaseStatus: 1 },
    { baseSha: "base", headSha: "head", catFileStatus: 1 },
    { baseSha: "base", headSha: "head", diffStatus: 1 },
  ]) {
    const fake = fakeGit(invalid);
    const invalidResult = detectChangedAreas({
      baseSha: invalid.baseSha,
      env: {},
      eventName: "push",
      headSha: invalid.headSha,
      spawn: fake.spawn,
    });
    assert.deepEqual(areasOf(invalidResult), allTrue);
  }
});

// Drop repository-scoped Git variables (hooks export GIT_DIR in linked worktrees)
// so the scratch `git init` never targets the checkout running this suite.
function scratchGitEnv() {
  return Object.fromEntries(
    Object.entries(process.env).filter(
      ([key]) =>
        !/^GIT_(?:DIR|WORK_TREE|INDEX_FILE|OBJECT_DIRECTORY|ALTERNATE_OBJECT_DIRECTORIES|COMMON_DIR|PREFIX|QUARANTINE_PATH)$/u.test(
          key,
        ),
    ),
  );
}

function manifestPullRequest(base, head, extraFiles = {}) {
  const directory = mkdtempSync(join(tmpdir(), "ci-changes-manifest-"));
  const git = (...args) => {
    const result = spawnSync(
      "git",
      ["-c", "user.name=ci", "-c", "user.email=ci@example.invalid", ...args],
      { cwd: directory, encoding: "utf8", env: scratchGitEnv() },
    );
    assert.equal(result.status, 0, result.stderr);
    return result.stdout.trim();
  };
  try {
    git("init", "--quiet");
    writeFileSync(join(directory, "package.json"), base);
    git("add", "-A");
    git("commit", "--quiet", "-m", "base");
    const baseSha = git("rev-parse", "HEAD");
    writeFileSync(join(directory, "package.json"), head);
    for (const [name, contents] of Object.entries(extraFiles)) {
      writeFileSync(join(directory, name), contents);
    }
    git("add", "-A");
    git("commit", "--quiet", "-m", "head");
    return detectChangedAreas({
      baseSha,
      cwd: directory,
      env: {},
      eventName: "pull_request",
      headSha: git("rev-parse", "HEAD"),
    });
  } finally {
    rmSync(directory, { force: true, recursive: true });
  }
}

test("a root manifest change skips the native jobs only when it touches host npm scripts alone", () => {
  const hostAreas = select("desktop", "catalog", "cli", "linux");
  const manifest = (fields) =>
    JSON.stringify({ name: "aiden", version: "1.0.0", ...fields }, null, 2);
  const scripts = {
    "test:foo": "tsx --test a.ts",
    "test:form-fill:native": "swift test --package-path native/cua-s1-forms",
    "test:ios-release": "ruby a.rb",
    "test:native": "swift test",
  };

  const added = manifestPullRequest(
    manifest({ scripts }),
    manifest({ scripts: { ...scripts, "test:bar": "tsx --test b.ts" } }),
  );
  assert.deepEqual(areasOf(added), hostAreas);

  for (const [name, head] of [
    ["a dependency", manifest({ dependencies: { left: "1.0.0" }, scripts })],
    ["the version", manifest({ scripts, version: "1.0.1" })],
    [
      "the iOS job's script",
      manifest({ scripts: { ...scripts, "test:ios-release": "ruby b.rb" } }),
    ],
    ["the Apple job's script", manifest({ scripts: { ...scripts, "test:native": "swift build" } })],
    [
      "the CUA-S1 Swift job's script",
      manifest({ scripts: { ...scripts, "test:form-fill:native": "swift build" } }),
    ],
    ["a removed native script", manifest({ scripts: { "test:foo": scripts["test:foo"] } })],
    [
      "a new hook before the Apple job",
      manifest({ scripts: { ...scripts, "pretest:native": "node a.mjs" } }),
    ],
    [
      "a new hook before the CUA-S1 Swift job",
      manifest({ scripts: { ...scripts, "pretest:form-fill:native": "node a.mjs" } }),
    ],
    [
      "a new hook after the iOS job",
      manifest({ scripts: { ...scripts, "posttest:ios-release": "node a.mjs" } }),
    ],
    ["an unparsable manifest", "{"],
    ["a non-object manifest", "[]"],
  ]) {
    assert.deepEqual(areasOf(manifestPullRequest(manifest({ scripts }), head)), allTrue, name);
  }

  // A script the Apple job reaches through `npm run` counts, along with its hooks.
  const nested = {
    ...scripts,
    helper: "node a.mjs",
    "test:native": "npm run helper && swift test",
  };
  for (const [name, change] of [
    ["the nested script", { helper: "node b.mjs" }],
    ["the nested script's hook", { prehelper: "node b.mjs" }],
  ]) {
    assert.deepEqual(
      areasOf(
        manifestPullRequest(
          manifest({ scripts: nested }),
          manifest({ scripts: { ...nested, ...change } }),
        ),
      ),
      allTrue,
      name,
    );
  }
  for (const command of [
    "npm run-script helper",
    "npm run --silent helper",
    "npm run-script --silent helper",
  ]) {
    const spelled = { ...nested, "test:native": `${command} && swift test` };
    assert.deepEqual(
      areasOf(
        manifestPullRequest(
          manifest({ scripts: spelled }),
          manifest({ scripts: { ...spelled, helper: "node b.mjs" } }),
        ),
      ),
      allTrue,
      command,
    );
  }
  assert.deepEqual(
    areasOf(
      manifestPullRequest(
        manifest({ scripts: nested }),
        manifest({ scripts: { ...nested, unrelated: "node c.mjs" } }),
      ),
    ),
    hostAreas,
  );

  // Another infrastructure path in the same pull request keeps every job.
  const mixed = manifestPullRequest(
    manifest({ scripts }),
    manifest({ scripts: { ...scripts, "test:bar": "tsx --test b.ts" } }),
    { "package-lock.json": "{}" },
  );
  assert.deepEqual(areasOf(mixed), allTrue);
});

test("a root manifest that cannot be compared keeps every job", () => {
  const options = { baseSha: "base", env: {}, eventName: "pull_request", headSha: "head" };
  for (const failure of [
    { mergeBaseStatus: 1 },
    { mergeBaseOutput: "not a sha\n" },
    { showStatus: 1 },
  ]) {
    const fake = fakeGit({ diffOutput: "package.json\0", ...failure });
    assert.deepEqual(
      areasOf(detectChangedAreas({ ...options, spawn: fake.spawn })),
      allTrue,
      JSON.stringify(failure),
    );
  }

  // Main pushes never read the manifest: they keep the path decision.
  const push = fakeGit({ diffOutput: "package.json\0" });
  const pushResult = detectChangedAreas({ ...options, eventName: "push", spawn: push.spawn });
  assert.deepEqual(areasOf(pushResult), allTrue);
  assert.ok(push.calls.every(({ args }) => args[0] !== "show"));
});

test("unknown changed paths force all checks even when a known area is also changed", () => {
  const result = analyzeChangedPaths(["android/app/src/Main.kt", "new-root-file"]);
  assert.deepEqual(result.areas, allTrue);
  assert.equal(result.reason, "unknown-path");
  assert.equal(result.safeDocsOnly, false);
});

test("FORCE_FULL applies to main pushes while pull requests keep path selection", () => {
  assert.deepEqual(decideChangedAreas(["docs/guide.md"], { forceFull: true }), allTrue);
  assert.deepEqual(
    decideChangedAreas(["docs/guide.md"], { eventName: "merge_group", forceFull: true }),
    allTrue,
  );
  assert.deepEqual(
    decideChangedAreas(["docs/guide.md"], { eventName: "pull_request", forceFull: true }),
    allFalse,
  );
  assert.equal(analyzeChangedPaths(["docs/guide.md"], { forceFull: true }).reason, "forced-full");

  const push = fakeGit({ diffOutput: "docs/guide.md\0" });
  const forced = detectChangedAreas({
    baseSha: "base",
    env: { FORCE_FULL: "true" },
    eventName: "push",
    headSha: "head",
    spawn: push.spawn,
  });
  assert.deepEqual(areasOf(forced), allTrue);
  assert.equal(forced.reason, "forced-full");
  assert.equal(push.calls.at(-1).args.at(-1), "base..head");

  const pullRequest = fakeGit({ diffOutput: "docs/guide.md\0" });
  const selected = detectChangedAreas({
    baseSha: "base",
    env: { FORCE_FULL: "true" },
    eventName: "pull_request",
    headSha: "head",
    spawn: pullRequest.spawn,
  });
  assert.deepEqual(areasOf(selected), allFalse);
  assert.equal(selected.reason, "documentation-only");
});

test("a catalog-only change is narrow on pull requests but full on forced main pushes and merge groups", () => {
  const prGit = fakeGit({ diffOutput: "resources/model-capabilities.json\0" });
  const pr = detectChangedAreas({
    baseSha: "base",
    env: { FORCE_FULL: "false" },
    eventName: "pull_request",
    headSha: "head",
    spawn: prGit.spawn,
  });
  assert.deepEqual(areasOf(pr), select("desktop", "cli", "linux", "catalog"));
  assert.equal(pr.reason, "catalog-only");
  assert.equal(pr.safeDocsOnly, false);

  // Forced main pushes and merge groups always run full validation, while still
  // inspecting real diffs rather than falling back to invalid-git-input.
  for (const eventName of ["push", "merge_group"]) {
    const refresh = fakeGit({ diffOutput: "resources/model-capabilities.json\0" });
    const forced = detectChangedAreas({
      baseSha: "base",
      env: { FORCE_FULL: "true" },
      eventName,
      headSha: "head",
      spawn: refresh.spawn,
    });
    assert.deepEqual(areasOf(forced), allTrue, eventName);
    assert.equal(forced.reason, "forced-full", eventName);
    assert.deepEqual(forced.changedPaths, ["resources/model-capabilities.json"], eventName);
  }
  const unforcedMergeGroup = fakeGit({ diffOutput: "resources/model-capabilities.json\0" });
  const unforcedCatalog = detectChangedAreas({
    baseSha: "base",
    env: { FORCE_FULL: "false" },
    eventName: "merge_group",
    headSha: "head",
    spawn: unforcedMergeGroup.spawn,
  });
  assert.deepEqual(areasOf(unforcedCatalog), select("desktop", "cli", "linux", "catalog"));
  assert.equal(unforcedCatalog.reason, "catalog-only");
  assert.equal(unforcedMergeGroup.calls.at(-1).args.at(-1), "base...head");
  assert.deepEqual(
    decideChangedAreas(["resources/model-capabilities.json"], {
      eventName: "push",
      forceFull: true,
    }),
    allTrue,
  );

  // A forced push with no previous tip is also full.
  const created = fakeGit({ diffOutput: "resources/model-capabilities.json\0" });
  const createdResult = detectChangedAreas({
    baseSha: "0".repeat(40),
    env: { FORCE_FULL: "true" },
    eventName: "push",
    headSha: "head",
    spawn: created.spawn,
  });
  assert.deepEqual(areasOf(createdResult), allTrue);
  assert.deepEqual(created.calls[0].args, ["merge-base", "origin/main", "head"]);
  assert.equal(created.calls.at(-1).args.at(-1), `${"a".repeat(40)}..head`);
});

test("empty change results select full validation rather than skipping every lane", () => {
  assert.deepEqual(decideChangedAreas([]), allTrue);
  const empty = fakeGit({ diffOutput: "" });
  const result = detectChangedAreas({
    baseSha: "base",
    headSha: "head",
    eventName: "pull_request",
    env: {},
    spawn: empty.spawn,
  });
  assert.deepEqual(result.areas, allTrue);
});

test("workflow outputs expose every area the CI jobs read", () => {
  const directory = mkdtempSync(join(tmpdir(), "ci-changes-"));
  try {
    const outputPath = join(directory, "output");
    writeChangedAreaOutputs(
      analyzeChangedPaths(["resources/model-capabilities.json"], { eventName: "pull_request" }),
      outputPath,
    );
    const outputs = Object.fromEntries(
      readFileSync(outputPath, "utf8")
        .trim()
        .split("\n")
        .map((line) => {
          const separator = line.indexOf("=");
          return [line.slice(0, separator), line.slice(separator + 1)];
        }),
    );
    const catalogPrAreas = new Set(["desktop", "cli", "linux", "catalog"]);
    for (const name of Object.keys(allFalse)) {
      assert.equal(outputs[name], catalogPrAreas.has(name) ? "true" : "false", name);
    }
    assert.equal(outputs.decision_reason, "catalog-only");
    assert.match(outputs.summary, /model catalog only/u);
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});
