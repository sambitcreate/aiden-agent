import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import process from "node:process";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { FILE_SECONDS, discoverSpecs } from "./ci-e2e-shards.mjs";
import { mergeTimings } from "./ci-e2e-timings.mjs";
import {
  isSupplementalUnitTest,
  listSourceFiles,
  parseImportSpecifiers,
  LINUX_E2E_MAX_SHARDS,
  LINUX_E2E_SHARD_BUDGET_SECONDS,
  planLinuxE2E,
  planMacE2E,
  readE2ESpecMap,
  selectReachableTests,
  selectRelatedCli,
  selectRelatedE2ESpecs,
  selectRelatedUnitFiles,
  sourcePathReferences,
  sourceWalkReferences,
  validateE2ESpecMap,
} from "./ci-related-tests.mjs";
import { readRegistry } from "./ci-test-registry.mjs";

const files = {
  "main/services/x.ts": 'import { helper } from "./helper.js";\nexport const x = helper;\n',
  "main/services/helper.ts": "export const helper = 1;\n",
  "main/services/x.test.ts":
    'import { x } from "./x.js";\nimport test from "node:test";\ntest("x", () => x);\n',
  "main/services/importer.test.ts": 'import { x } from "./x.js";\n',
  "main/services/unrelated.test.ts": 'import { helper } from "./helper.js";\n',
  "main/services/acp/test-support.ts": "export const FAKE_FLASH = 1;\n",
  "main/services/acp/runtime.test.ts":
    'import {\n  FAKE_FLASH,\n  FakeLauncher,\n} from "./test-support.js";\n',
  "renderer/components/settings/about-settings.tsx": "export const About = 1;\n",
};

const testFiles = [
  "main/services/x.test.ts",
  "main/services/importer.test.ts",
  "main/services/unrelated.test.ts",
  "main/services/acp/runtime.test.ts",
];

function readFile(file) {
  if (!(file in files)) throw new Error(`missing ${file}`);
  return files[file];
}

test("import specifiers include static, export-from, and require forms", () => {
  assert.deepEqual(
    parseImportSpecifiers(
      'import { a } from "./a.ts"; export { b } from "../b.js"; require("./c"); import("./d");',
    ),
    ["./a.ts", "../b.js", "./c", "./d"],
  );
});

test("import specifiers keep multiline named imports and ignore comment delimiters in line comments", () => {
  assert.deepEqual(
    parseImportSpecifiers('import {\n  parseRemoteFrame,\n} from "./aiden-remote-parse.js";\n'),
    ["./aiden-remote-parse.js"],
  );
  assert.deepEqual(
    parseImportSpecifiers('// keep /* inside this line\nimport helper from "./helper.js";\n'),
    ["./helper.js"],
  );
});

test("a changed module reaches a differently named test through a multiline import", () => {
  const selected = selectRelatedUnitFiles({
    changedPaths: ["main/services/acp/test-support.ts"],
    testFiles,
    sourceFiles: Object.keys(files),
    readFile,
  });
  assert.equal(selected.mode, "related");
  assert.deepEqual(selected.files, ["main/services/acp/runtime.test.ts"]);
});

test("a source change selects its test file and importers, not an unrelated test", () => {
  const selected = selectRelatedUnitFiles({
    changedPaths: ["main/services/x.ts"],
    testFiles,
    sourceFiles: Object.keys(files),
    readFile,
  });
  assert.equal(selected.mode, "related");
  assert.deepEqual(selected.files, ["main/services/importer.test.ts", "main/services/x.test.ts"]);
});

test("a test that reads a component's source as text is selected when that component changes", () => {
  const sourceReaders = {
    "renderer/components/panel.tsx": "export const Panel = 1;\n",
    "renderer/components/panel-contract.test.ts":
      'import { readFileSync } from "node:fs";\nconst source = readFileSync(new URL("./panel.tsx", import.meta.url), "utf8");\n',
    "main/services/store.ts": "export const store = 1;\n",
    "main/services/store-contract.test.ts":
      'import { readFileSync } from "node:fs";\nimport path from "node:path";\nreadFileSync(path.resolve("main/services/store.ts"), "utf8");\n',
    "main/services/other.test.ts": 'import test from "node:test";\n',
  };
  const readerTests = [
    "main/services/other.test.ts",
    "main/services/store-contract.test.ts",
    "renderer/components/panel-contract.test.ts",
  ];
  const read = (file) => sourceReaders[file];
  for (const [changed, expected] of [
    ["renderer/components/panel.tsx", "renderer/components/panel-contract.test.ts"],
    ["main/services/store.ts", "main/services/store-contract.test.ts"],
  ]) {
    const selected = selectRelatedUnitFiles({
      changedPaths: [changed],
      testFiles: readerTests,
      sourceFiles: Object.keys(sourceReaders),
      readFile: read,
    });
    assert.equal(selected.mode, "related", changed);
    assert.deepEqual(selected.files, [expected], changed);
  }
});

test("targeted subdirectory walks and path.join segments select their test while top-level root walks are ignored", () => {
  const sources = {
    "renderer/preload.ts": "export const preload = 1;\n",
    "main/handlers/chats.ts": "export const chats = 1;\n",
    "main/services/unrelated.ts": "export const unrelated = 1;\n",
    "main/services/bot-runtime/test-support/question-scenario.ts": "export const scenario = 1;\n",
    "main/handlers/ipc-walk.test.ts": `
      import * as fs from "node:fs/promises";
      import * as path from "node:path";
      import { fileURLToPath } from "node:url";
      const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
      const MAIN_ROOT = path.join(REPO_ROOT, "main");
      const HANDLERS_DIR = path.join(REPO_ROOT, "main", "handlers");
      const PRELOAD_PATH = path.join(REPO_ROOT, "renderer", "preload.ts");
      await fs.readdir(MAIN_ROOT, { withFileTypes: true });
      await fs.readdir(HANDLERS_DIR, { withFileTypes: true });
      await fs.readFile(PRELOAD_PATH, "utf8");
    `,
    "main/services/bot-runtime/bot-question-tool.test.ts": `
      import * as path from "node:path";
      import { fileURLToPath } from "node:url";
      const scenarioFile = path.join(
        path.dirname(fileURLToPath(import.meta.url)),
        "test-support",
        "question-scenario.ts",
      );
      export const ref = scenarioFile;
    `,
    "main/handlers/other.test.ts": 'import test from "node:test";\n',
  };
  const tests = [
    "main/handlers/ipc-walk.test.ts",
    "main/handlers/other.test.ts",
    "main/services/bot-runtime/bot-question-tool.test.ts",
  ];
  const read = (file) => sources[file];
  const walkRefs = sourceWalkReferences(
    "main/handlers/ipc-walk.test.ts",
    sources["main/handlers/ipc-walk.test.ts"],
    new Set(Object.keys(sources)),
  );
  assert.ok(walkRefs.includes("main/handlers/chats.ts"));
  assert.ok(walkRefs.includes("renderer/preload.ts"));
  assert.ok(!walkRefs.includes("main/services/unrelated.ts"));

  for (const [changed, expected] of [
    ["main/handlers/chats.ts", "main/handlers/ipc-walk.test.ts"],
    ["renderer/preload.ts", "main/handlers/ipc-walk.test.ts"],
    [
      "main/services/bot-runtime/test-support/question-scenario.ts",
      "main/services/bot-runtime/bot-question-tool.test.ts",
    ],
  ]) {
    const selected = selectRelatedUnitFiles({
      changedPaths: [changed],
      testFiles: tests,
      sourceFiles: Object.keys(sources),
      readFile: read,
    });
    assert.equal(selected.mode, "related", changed);
    assert.deepEqual(selected.files, [expected], changed);
  }

  // An unowned file under main/ is no longer masked by the top-level MAIN_ROOT readdir.
  const unowned = selectRelatedUnitFiles({
    changedPaths: ["main/services/unrelated.ts"],
    testFiles: tests,
    sourceFiles: Object.keys(sources),
    readFile: read,
  });
  assert.equal(unowned.mode, "all");
  assert.equal(unowned.reason, "unmapped-path");
});

test("a handler change selects the registered IPC contract inventory test", () => {
  const contract = "main/handlers/ipc-contract.test.ts";
  const sources = {
    [contract]: readFileSync(
      new URL("../main/handlers/ipc-contract.test.ts", import.meta.url),
      "utf8",
    ),
    "main/handlers/chats.ts": "export const chats = 1;\n",
    "main/handlers/index.ts": "export const handlers = 1;\n",
    "main/handlers/attachments.ts": "export const attachments = 1;\n",
    "renderer/preload.ts": "export const preload = 1;\n",
    "renderer/lib/ipc.ts": "export const ipc = 1;\n",
    "renderer/lib/bot-peers-api.ts": "export const peers = 1;\n",
    "renderer/shared/attachment-contract.ts": "export const limits = 1;\n",
    "main/services/attachments.ts": "export const bytes = 1;\n",
    "main/handlers/other.test.ts": 'import test from "node:test";\n',
  };
  const selected = selectRelatedUnitFiles({
    changedPaths: ["main/handlers/chats.ts"],
    testFiles: [contract, "main/handlers/other.test.ts"],
    sourceFiles: Object.keys(sources),
    readFile: (file) => sources[file],
  });
  assert.equal(selected.mode, "related");
  assert.deepEqual(selected.files, [contract]);
});

test("package locks, CI scripts, and unknown paths keep the full unit suite", () => {
  for (const changedPaths of [
    ["package-lock.json"],
    [".oxfmtrc.json"],
    ["renderer/.oxfmtrc.json"],
    ["scripts/ci-related-tests.mjs"],
    ["scripts/patch-electron-builder-keychain.mjs"],
    ["renderer/styles.css"],
    ["resources/generative-ui/runtime.js"],
  ]) {
    const selected = selectRelatedUnitFiles({
      changedPaths,
      testFiles,
      sourceFiles: Object.keys(files),
      readFile,
    });
    assert.equal(selected.mode, "all", changedPaths[0]);
    assert.deepEqual(selected.files, testFiles);
  }
});

test("main pushes and merge groups keep every test", () => {
  for (const eventName of ["push", "merge_group", "workflow_dispatch"]) {
    const selected = selectReachableTests({
      eventName,
      changedPaths: ["main/services/x.ts"],
      testFiles,
      specs: ["settings-unification.spec.ts", "chat-fork.spec.ts"],
      sourceFiles: Object.keys(files),
      readFile,
      map: {
        version: 1,
        full: [],
        specs: {
          "settings-unification.spec.ts": ["renderer/components/settings/"],
          "chat-fork.spec.ts": ["main/services/chat-fork"],
        },
      },
    });
    assert.equal(selected.unit.mode, "all", eventName);
    assert.equal(selected.e2e.mode, "all", eventName);
    assert.deepEqual(selected.cli, { run: true, reason: "forced-full" }, eventName);
  }
});

test("pull requests run cli-package only when packages/cli or its import graph is reachable", () => {
  const cliSources = {
    ...files,
    "packages/cli/src/server.ts":
      'import { x } from "../../../main/services/x.js";\nexport const server = x;\n',
  };
  const readCliSource = (file) => {
    if (!(file in cliSources)) throw new Error(`missing ${file}`);
    return cliSources[file];
  };
  const sourceFiles = Object.keys(cliSources);
  const specMap = {
    version: 1,
    full: [],
    specs: {
      "settings-unification.spec.ts": ["renderer/components/settings/"],
      "chat-fork.spec.ts": ["main/services/"],
    },
  };

  // Unreachable desktop renderer change skips preserved cli-package on pull requests.
  const rendererPr = selectReachableTests({
    eventName: "pull_request",
    changedPaths: ["renderer/components/settings/about-settings.tsx"],
    testFiles,
    specs: ["settings-unification.spec.ts", "chat-fork.spec.ts"],
    sourceFiles,
    readFile: readCliSource,
    map: specMap,
  });
  assert.deepEqual(rendererPr.cli, { run: false, reason: "unreachable" });

  // Transitive dependency imported by packages/cli keeps cli-package active.
  assert.deepEqual(
    selectRelatedCli({
      changedPaths: ["main/services/helper.ts"],
      sourceFiles,
      readFile: readCliSource,
    }),
    { run: true, reason: "related" },
  );

  // Direct packages/cli edits, lockfile edits, and infrastructure/unmapped paths keep cli-package active.
  for (const [changedPath, reason] of [
    ["packages/cli/src/server.ts", "related"],
    ["packages/cli/Dockerfile", "related"],
    ["packages/cli/package-lock.json", "infrastructure"],
    ["package-lock.json", "infrastructure"],
    ["renderer/styles.css", "infrastructure"],
    ["main/services/brand-new.ts", "unmapped-path"],
  ]) {
    assert.deepEqual(
      selectRelatedCli({
        changedPaths: [changedPath],
        sourceFiles,
        readFile: readCliSource,
      }),
      { run: true, reason },
      changedPath,
    );
  }
});

test("a settings-only renderer diff selects the settings E2E specs", () => {
  const selected = selectRelatedE2ESpecs({
    changedPaths: ["renderer/components/settings/about-settings.tsx"],
    specs: discoverSpecs(),
  });
  assert.equal(selected.mode, "related");
  assert.ok(selected.specs.includes("settings-unification.spec.ts"));
  assert.ok(selected.specs.includes("settings-connectors.spec.ts"));
  assert.ok(!selected.specs.includes("browser-lifecycle.spec.ts"));
  assert.ok(!selected.specs.includes("design-canvas.spec.ts"));
});

test("an unmapped desktop path or shared fixture keeps every E2E spec", () => {
  const specs = discoverSpecs();
  const unmapped = selectRelatedE2ESpecs({
    changedPaths: ["renderer/components/not-in-the-map.tsx"],
    specs,
  });
  assert.equal(unmapped.mode, "all");
  assert.equal(unmapped.reason, "unmapped-path");
  const fixtures = selectRelatedE2ESpecs({
    changedPaths: ["tests/e2e/fixtures.ts"],
    specs,
  });
  assert.equal(fixtures.mode, "all");
});

test("a companion unit test or prose doc beside a mapped change keeps related selection", () => {
  const specs = discoverSpecs();
  const source = "renderer/components/settings/about-settings.tsx";
  const alone = selectRelatedE2ESpecs({ changedPaths: [source], specs });
  assert.equal(alone.mode, "related");
  for (const extra of [
    "renderer/lib/chat-message-queue.test.ts",
    "scripts/ci-related-tests.test.mjs",
    "docs/ci.md",
    "README.md",
  ]) {
    const selected = selectRelatedE2ESpecs({ changedPaths: [source, extra], specs });
    assert.equal(selected.mode, "related", extra);
    assert.deepEqual(selected.specs, alone.specs, extra);
  }

  // A changed Playwright spec still selects itself next to a unit test.
  const spec = selectRelatedE2ESpecs({
    changedPaths: [
      "tests/e2e/settings-unification.spec.ts",
      "renderer/lib/chat-message-queue.test.ts",
    ],
    specs,
  });
  assert.equal(spec.mode, "related");
  assert.deepEqual(spec.specs, ["settings-unification.spec.ts"]);

  // A document a test reads is not prose: it still escalates.
  const agents = selectRelatedE2ESpecs({ changedPaths: [source, "AGENTS.md"], specs });
  assert.equal(agents.mode, "all");

  // Docs alone keep the old fallback rather than selecting nothing.
  const docsOnly = selectRelatedE2ESpecs({ changedPaths: ["docs/ci.md"], specs });
  assert.equal(docsOnly.mode, "all");
});

test("prose docs beside code do not force the full unit suite or cli-package", () => {
  const sourceFiles = Object.keys(files);
  for (const doc of ["docs/ci.md", "README.md", "PRODUCT.md"]) {
    const unit = selectRelatedUnitFiles({
      changedPaths: ["main/services/x.ts", doc],
      testFiles,
      sourceFiles,
      readFile,
    });
    assert.equal(unit.mode, "related", doc);
    assert.deepEqual(
      unit.files,
      ["main/services/importer.test.ts", "main/services/x.test.ts"],
      doc,
    );
    assert.deepEqual(
      selectRelatedCli({
        changedPaths: ["main/services/x.ts", doc],
        testFiles,
        sourceFiles,
        readFile,
      }),
      { run: false, reason: "unreachable" },
      doc,
    );
  }
  for (const changedPaths of [["docs/ci.md"], ["main/services/x.ts", "docs/design-guide.md"]]) {
    assert.equal(
      selectRelatedUnitFiles({ changedPaths, testFiles, sourceFiles, readFile }).mode,
      "all",
      changedPaths.join(","),
    );
    assert.equal(
      selectRelatedCli({ changedPaths, testFiles, sourceFiles, readFile }).run,
      true,
      changedPaths.join(","),
    );
  }
});

test("every deterministic spec has a source map entry, and dropping one fails", () => {
  const specs = discoverSpecs();
  const map = validateE2ESpecMap(specs, readE2ESpecMap(), { requireMatchingFiles: true });
  assert.ok(Object.keys(map.specs).length > 0);
  const copy = structuredClone(map);
  delete copy.specs["settings-unification.spec.ts"];
  assert.throws(() => validateE2ESpecMap(specs, copy), /settings-unification\.spec\.ts/u);
});

test("a chat-fork service change selects the fork spec rather than falling through to chat-shell only", () => {
  const selected = selectRelatedE2ESpecs({
    changedPaths: ["main/services/chat-fork-service.ts"],
    specs: discoverSpecs(),
  });
  assert.equal(selected.mode, "related");
  assert.ok(selected.specs.includes("chat-fork.spec.ts"));
});

test("pull requests send only their selected macOS-only specs to a Mac; other events keep the full macOS suite", () => {
  const specs = discoverSpecs();
  const map = readE2ESpecMap();
  const plan = (eventName, changedPaths, desktop = true) =>
    planMacE2E({
      eventName,
      desktop,
      e2e: selectRelatedE2ESpecs({ changedPaths, specs, map }),
      map,
      shardCount: 5,
    });

  for (const eventName of ["push", "merge_group", "workflow_dispatch"]) {
    assert.deepEqual(
      plan(eventName, ["main/services/chat-fork-service.ts"]),
      {
        run: true,
        scope: "all",
        shards: [1, 2, 3, 4, 5],
        specs: [],
      },
      eventName,
    );
  }
  assert.equal(plan("push", ["main/services/chat-fork-service.ts"], false).run, false);

  // A chat change still has E2E specs to run, but none of them needs a Mac.
  const chat = selectRelatedE2ESpecs({
    changedPaths: ["main/services/chat-fork-service.ts"],
    specs,
    map,
  });
  assert.ok(chat.specs.length > 0);
  assert.deepEqual(plan("pull_request", ["main/services/chat-fork-service.ts"]), {
    run: false,
    scope: "none",
    shards: [],
    specs: [],
  });

  // A devices change keeps the iOS Simulator specs, which skip off macOS, on one Mac.
  const devices = plan("pull_request", ["main/services/devices/device-hub.ts"]);
  assert.equal(devices.run, true);
  assert.equal(devices.scope, "macos");
  assert.deepEqual(devices.shards, [1]);
  assert.ok(devices.specs.includes("environment-devices-tab.spec.ts"));
  assert.ok(!devices.specs.includes("bots-persistence.spec.ts"));
  assert.ok(devices.specs.every((file) => map.macos.includes(file)));

  // Settings and Aiden Live changes keep their darwin-branch specs on a Mac too.
  const settings = plan("pull_request", ["renderer/components/settings/about-settings.tsx"]);
  assert.equal(settings.scope, "macos");
  assert.ok(settings.specs.includes("settings-model-picker.spec.ts"));
  const assistant = plan("pull_request", ["renderer/components/assistant/assistant-live.tsx"]);
  assert.equal(assistant.scope, "macos");
  assert.ok(assistant.specs.includes("assistant-scheduled-profile.spec.ts"));

  // A shared-harness change selects every hosted spec; the Mac still runs only the macOS-only ones.
  const harness = plan("pull_request", ["tests/e2e/fixtures.ts"]);
  assert.equal(harness.scope, "macos");
  assert.deepEqual(harness.shards, [1]);
  assert.deepEqual(harness.specs.toSorted(), map.macos.toSorted());
  assert.deepEqual(plan("pull_request", ["tests/e2e/fixtures.ts"], false), {
    run: false,
    scope: "none",
    shards: [],
    specs: [],
  });
});

test("the macOS-only and host-only spec lists name distinct runnable specs once", () => {
  const specs = discoverSpecs();
  const map = validateE2ESpecMap(specs, readE2ESpecMap());
  assert.equal(map.macos.length, 11);
  assert.deepEqual(map.hostOnly, ["keep-going-goals-computer-use.spec.ts"]);
  assert.throws(
    () => validateE2ESpecMap(specs, { ...map, macos: [...map.macos, "not-a-spec.spec.ts"] }),
    /not-a-spec\.spec\.ts/u,
  );
  assert.throws(
    () => validateE2ESpecMap(specs, { ...map, macos: [map.macos[0], map.macos[0]] }),
    /macos list is malformed/u,
  );
  assert.throws(
    () => validateE2ESpecMap(specs, { ...map, hostOnly: ["not-a-spec.spec.ts"] }),
    /not-a-spec\.spec\.ts/u,
  );
  assert.throws(
    () => validateE2ESpecMap(specs, { ...map, hostOnly: [map.hostOnly[0], map.hostOnly[0]] }),
    /hostOnly list is malformed/u,
  );
  assert.throws(
    () => validateE2ESpecMap(specs, { ...map, hostOnly: null }),
    /hostOnly list is malformed/u,
  );
  assert.throws(
    () => validateE2ESpecMap(specs, { ...map, macos: [...map.macos, map.hostOnly[0]] }),
    /both macos and hostOnly/u,
  );
});

test("high-fanout shared modules escalate pull-request E2E selection to all hosted specs", () => {
  const specs = discoverSpecs();
  const map = readE2ESpecMap();
  for (const file of [
    "renderer/components/ui.tsx",
    "renderer/shared/bots.ts",
    "renderer/shared/assistant.ts",
    "renderer/shared/browser-element-grab.ts",
    "main/services/generation-runtime.ts",
  ]) {
    const selected = selectRelatedE2ESpecs({ changedPaths: [file], specs, map });
    assert.equal(selected.mode, "all", file);
    assert.equal(selected.reason, "high-fanout", file);
    assert.ok(!selected.specs.includes("keep-going-goals-computer-use.spec.ts"), file);
    assert.equal(selected.specs.length, 100, file);
  }
});

test("reverse-import fanout escalates at 8 direct importers or 25 matched specs", () => {
  const makeImporterGraph = (importerCount) => {
    const sourceMap = { "renderer/shared/token.ts": "export const token = 1;\n" };
    for (let index = 0; index < importerCount; index += 1) {
      sourceMap[`renderer/components/feature-${index}.tsx`] =
        'import { token } from "../shared/token.js";\nexport const v = token;\n';
    }
    return sourceMap;
  };
  const specs = ["alpha.spec.ts", "beta.spec.ts"];
  const baseMap = {
    version: 1,
    macos: [],
    hostOnly: [],
    full: [],
    specs: {
      "alpha.spec.ts": ["renderer/components/feature-"],
      "beta.spec.ts": ["renderer/components/other"],
    },
  };

  const seven = makeImporterGraph(7);
  const belowImporterLimit = selectRelatedE2ESpecs({
    changedPaths: ["renderer/shared/token.ts"],
    specs,
    sourceFiles: Object.keys(seven),
    readFile: (file) => seven[file],
    map: baseMap,
  });
  assert.equal(belowImporterLimit.mode, "related");
  assert.deepEqual(belowImporterLimit.specs, ["alpha.spec.ts"]);

  const eight = makeImporterGraph(8);
  const atImporterLimit = selectRelatedE2ESpecs({
    changedPaths: ["renderer/shared/token.ts"],
    specs,
    sourceFiles: Object.keys(eight),
    readFile: (file) => eight[file],
    map: baseMap,
  });
  assert.equal(atImporterLimit.mode, "all");
  assert.equal(atImporterLimit.reason, "high-fanout");

  const manySpecs = Array.from({ length: 26 }, (_, index) => `spec-${index}.spec.ts`);
  const specEntriesFor = (matchedCount) =>
    Object.fromEntries(
      manySpecs.map((spec, index) => [
        spec,
        [index < matchedCount ? "renderer/components/target" : "renderer/components/untouched"],
      ]),
    );
  const specGraph = {
    "renderer/lib/leaf-helper.ts": "export const leaf = 1;\n",
    "renderer/components/target.tsx":
      'import { leaf } from "../lib/leaf-helper.js";\nexport const view = leaf;\n',
  };
  const twentyFour = selectRelatedE2ESpecs({
    changedPaths: ["renderer/lib/leaf-helper.ts"],
    specs: manySpecs,
    sourceFiles: Object.keys(specGraph),
    readFile: (file) => specGraph[file],
    map: { version: 1, macos: [], hostOnly: [], full: [], specs: specEntriesFor(24) },
  });
  assert.equal(twentyFour.mode, "related");
  assert.equal(twentyFour.specs.length, 24);

  const twentyFive = selectRelatedE2ESpecs({
    changedPaths: ["renderer/lib/leaf-helper.ts"],
    specs: manySpecs,
    sourceFiles: Object.keys(specGraph),
    readFile: (file) => specGraph[file],
    map: { version: 1, macos: [], hostOnly: [], full: [], specs: specEntriesFor(25) },
  });
  assert.equal(twentyFive.mode, "all");
  assert.equal(twentyFive.reason, "high-fanout");
});

test("reverse-import walks expand through importers but stop at full-suite paths, wiring hubs, and 40-import aggregators", () => {
  const deps = Array.from({ length: 40 }, (_, index) => `main/services/dep-${index}.ts`);
  const fixtureSources = {
    "main/services/leaf-logic.ts": "export const leaf = 1;\n",
    "main/services/mapped-feature.ts":
      'import { leaf } from "./leaf-logic.js";\nexport const feature = leaf;\n',
    "main/handlers/index.ts":
      'import { feature } from "../services/mapped-feature.js";\nexport const h = feature;\n',
    "renderer/lib/ipc.ts":
      'import { leaf } from "../../main/services/leaf-logic.js";\nexport const ipc = leaf;\n',
    "renderer/main/app-shell.tsx":
      'import { leaf } from "../../main/services/leaf-logic.js";\nexport const shell = leaf;\n',
    "main/services/mega-aggregator.ts": [
      'import { leaf } from "./leaf-logic.js";',
      ...deps.map((dep, index) => `import { d${index} } from "./dep-${index}.js";`),
      "export const all = leaf;",
    ].join("\n"),
    "main/services/behind-hub.ts":
      'import { h } from "../handlers/index.js";\nimport { ipc } from "../../renderer/lib/ipc.js";\nimport { shell } from "../../renderer/main/app-shell.tsx";\nimport { all } from "./mega-aggregator.js";\nexport const behind = [h, ipc, shell, all];\n',
  };
  for (const [index, dep] of deps.entries()) {
    fixtureSources[dep] = `export const d${index} = ${index};\n`;
  }
  const map = {
    version: 1,
    macos: [],
    hostOnly: [],
    full: ["renderer/main/"],
    specs: {
      "feature.spec.ts": ["main/services/mapped-feature"],
      "unrelated.spec.ts": ["main/services/behind-hub"],
    },
  };
  const specs = ["feature.spec.ts", "unrelated.spec.ts"];
  const selected = selectRelatedE2ESpecs({
    changedPaths: ["main/services/leaf-logic.ts"],
    specs,
    sourceFiles: Object.keys(fixtureSources),
    readFile: (file) => fixtureSources[file],
    map,
  });
  assert.equal(selected.mode, "related");
  assert.deepEqual(selected.specs, ["feature.spec.ts"]);

  // Direct edits to map.full still escalate to the full suite.
  const directFull = selectRelatedE2ESpecs({
    changedPaths: ["renderer/main/app-shell.tsx"],
    specs,
    sourceFiles: Object.keys(fixtureSources),
    readFile: (file) => fixtureSources[file],
    map,
  });
  assert.equal(directFull.mode, "all");
  assert.equal(directFull.reason, "infrastructure");

  // Real leaf edits remain scoped and exclude unrelated browser or studio specs.
  const realSpecs = discoverSpecs();
  for (const leaf of [
    "renderer/components/settings/about-settings.tsx",
    "main/services/chat-fork-service.ts",
  ]) {
    const leafSelected = selectRelatedE2ESpecs({ changedPaths: [leaf], specs: realSpecs });
    assert.equal(leafSelected.mode, "related", leaf);
    assert.ok(!leafSelected.specs.includes("browser.spec.ts"), leaf);
    assert.ok(!leafSelected.specs.includes("browser-lifecycle.spec.ts"), leaf);
    assert.ok(!leafSelected.specs.includes("studio-foundation.spec.ts"), leaf);
    assert.ok(!leafSelected.specs.includes("design-canvas.spec.ts"), leaf);
  }
});

test("every Computer Use service file selects active hosted specs and ignores hostOnly", async () => {
  const { listSourceFiles } = await import("./ci-related-tests.mjs");
  const specs = discoverSpecs();
  const map = readE2ESpecMap();
  const computerUseFiles = listSourceFiles().filter(
    (file) => file.startsWith("main/services/computer-use/") && !file.endsWith(".test.ts"),
  );
  assert.equal(computerUseFiles.length, 21);
  for (const file of computerUseFiles) {
    const selected = selectRelatedE2ESpecs({ changedPaths: [file], specs, map });
    assert.ok(selected.specs.includes("guided-setup.spec.ts"), file);
    assert.ok(selected.specs.includes("keep-going-goals.spec.ts"), file);
    assert.ok(!selected.specs.includes("keep-going-goals-computer-use.spec.ts"), file);
  }
  const directHostOnly = selectRelatedE2ESpecs({
    changedPaths: ["tests/e2e/keep-going-goals-computer-use.spec.ts"],
    specs,
    map,
  });
  assert.equal(directHostOnly.mode, "all");
  assert.ok(!directHostOnly.specs.includes("keep-going-goals-computer-use.spec.ts"));
});

test("bot-store pairs with bots-starter and related selection falls back to all when Linux has zero active specs", () => {
  const specs = discoverSpecs();
  const map = readE2ESpecMap();
  const botStore = selectRelatedE2ESpecs({
    changedPaths: ["main/services/bot-store-leaf.ts"],
    specs,
    sourceFiles: ["main/services/bot-store-leaf.ts"],
    readFile: () => "export const leaf = 1;\n",
    map,
  });
  assert.equal(botStore.mode, "related");
  assert.ok(botStore.specs.includes("bots-persistence.spec.ts"));
  assert.ok(botStore.specs.includes("bots-starter.spec.ts"));

  const darwinOnlyFixture = {
    "main/services/darwin-only.ts": "export const onlyMac = true;\n",
    "tests/e2e/mac-only.spec.ts":
      'import { test } from "./fixtures";\ntest.skip(process.platform !== "darwin", "macOS only");\ntest("mac", async () => {});\n',
    "tests/e2e/linux-active.spec.ts":
      'import { test } from "./fixtures";\ntest("cross-platform", async () => {});\n',
  };
  const fallback = selectRelatedE2ESpecs({
    changedPaths: ["main/services/darwin-only.ts"],
    specs: ["mac-only.spec.ts", "linux-active.spec.ts"],
    sourceFiles: ["main/services/darwin-only.ts"],
    readFile: (file) => darwinOnlyFixture[file],
    map: {
      version: 1,
      macos: ["mac-only.spec.ts"],
      hostOnly: [],
      full: [],
      specs: {
        "mac-only.spec.ts": ["main/services/darwin-only"],
        "linux-active.spec.ts": ["main/services/other"],
      },
    },
  });
  assert.equal(fallback.mode, "all");
  assert.equal(fallback.reason, "no-active-linux-specs");
  assert.deepEqual(fallback.specs, ["mac-only.spec.ts", "linux-active.spec.ts"]);
});

test("planMacE2E covers Picture in Picture, Settings model picker, and Live surfaces and scales shards past 900s", async () => {
  const { buildTestSelection, formatMacE2ESummary } = await import("./ci-select-tests.mjs");
  const specs = discoverSpecs();
  const map = readE2ESpecMap();

  for (const [changed, expectedSpec] of [
    ["main/services/browser/pip-feed.ts", "browser-throttling.spec.ts"],
    ["renderer/components/model-list-panel.tsx", "settings-model-picker.spec.ts"],
    ["renderer/shared/assistant.ts", "assistant-scheduled-profile.spec.ts"],
  ]) {
    const e2e = selectRelatedE2ESpecs({ changedPaths: [changed], specs, map });
    const planned = planMacE2E({
      eventName: "pull_request",
      desktop: true,
      e2e,
      map,
      shardCount: 5,
    });
    assert.equal(planned.run, true, changed);
    assert.equal(planned.scope, "macos", changed);
    assert.deepEqual(planned.shards, [1], changed);
    assert.ok(planned.specs.includes(expectedSpec), `${changed} -> ${expectedSpec}`);
  }

  // At 900s total, one macOS shard still suffices; 901s scales to two; heavy weights cap at shardCount.
  const twoSpecMap = {
    version: 1,
    macos: ["assistant-scheduled-profile.spec.ts", "guided-setup.spec.ts"],
    hostOnly: [],
    full: [],
    specs: {
      "assistant-scheduled-profile.spec.ts": ["renderer/components/assistant"],
      "guided-setup.spec.ts": ["renderer/components/onboarding"],
    },
  };
  const e2eBoth = { mode: "all", reason: "high-fanout", specs: twoSpecMap.macos };
  const atBudget = planMacE2E({
    eventName: "pull_request",
    desktop: true,
    e2e: e2eBoth,
    map: twoSpecMap,
    shardCount: 5,
    weights: { "assistant-scheduled-profile.spec.ts": 450, "guided-setup.spec.ts": 450 },
  });
  assert.deepEqual(atBudget.shards, [1]);
  assert.equal(
    formatMacE2ESummary(atBudget),
    "macOS E2E: 2 macOS-only specs on 1 runner; Linux runs the rest.",
  );

  const overBudget = planMacE2E({
    eventName: "pull_request",
    desktop: true,
    e2e: e2eBoth,
    map: twoSpecMap,
    shardCount: 5,
    weights: { "assistant-scheduled-profile.spec.ts": 451, "guided-setup.spec.ts": 450 },
  });
  assert.deepEqual(overBudget.shards, [1, 2]);
  assert.equal(
    formatMacE2ESummary(overBudget),
    "macOS E2E: 2 macOS-only specs on 2 runners; Linux runs the rest.",
  );

  const capped = buildTestSelection({
    eventName: "pull_request",
    detection: {
      desktop: true,
      changedPaths: ["tests/e2e/fixtures.ts"],
      changedCount: 1,
      reason: "pull-request-diff",
    },
    registry: { lanes: [] },
    specs: twoSpecMap.macos,
    map: { ...twoSpecMap, full: ["tests/e2e/fixtures.ts"] },
    shardCount: 3,
    weights: { "assistant-scheduled-profile.spec.ts": 2_000, "guided-setup.spec.ts": 2_000 },
  });
  assert.deepEqual(capped.macE2E.shards, [1, 2, 3]);
});

test("buildTestSelection scales macOS PR shards from cached Darwin timings and ci-e2e-shards assigns with those same weights", async () => {
  const { buildTestSelection } = await import("./ci-select-tests.mjs");
  const root = fileURLToPath(new URL("../", import.meta.url));
  const tempDir = mkdtempSync(path.join(tmpdir(), "ci-macos-timings-"));
  try {
    const twoSpecMap = {
      version: 1,
      macos: ["assistant-scheduled-profile.spec.ts", "guided-setup.spec.ts"],
      hostOnly: [],
      full: ["tests/e2e/fixtures.ts"],
      specs: {
        "assistant-scheduled-profile.spec.ts": ["renderer/components/assistant"],
        "guided-setup.spec.ts": ["renderer/components/onboarding"],
      },
    };
    let store = mergeTimings(
      null,
      { "assistant-scheduled-profile.spec.ts": 500, "guided-setup.spec.ts": 500 },
      { platform: "darwin", recordedAt: "2026-11-28T00:00:00.000Z" },
    );
    store = mergeTimings(
      store,
      { "assistant-scheduled-profile.spec.ts": 50, "guided-setup.spec.ts": 50 },
      { platform: "linux", recordedAt: "2026-11-28T00:00:00.000Z" },
    );
    const timingsPath = path.join(tempDir, "e2e-spec-timings.json");
    writeFileSync(timingsPath, `${JSON.stringify(store, null, 2)}\n`);

    // Even when the selection runner runs on Linux with AIDEN_E2E_TIMINGS_PLATFORM=linux,
    // macOS PR matrix sizing must read the cached Darwin weights so 1,000s allocates two runners.
    const cachedSelection = buildTestSelection({
      eventName: "pull_request",
      env: { AIDEN_E2E_TIMINGS: timingsPath, AIDEN_E2E_TIMINGS_PLATFORM: "linux" },
      detection: {
        desktop: true,
        changedPaths: ["tests/e2e/fixtures.ts"],
        changedCount: 1,
        reason: "pull-request-diff",
      },
      registry: { lanes: [] },
      specs: twoSpecMap.macos,
      map: twoSpecMap,
      shardCount: 5,
    });
    assert.deepEqual(cachedSelection.macE2E.shards, [1, 2]);
    assert.deepEqual(cachedSelection.macE2E.weights, {
      "assistant-scheduled-profile.spec.ts": 500,
      "guided-setup.spec.ts": 500,
    });

    const selectionPath = path.join(tempDir, "ci-test-selection.json");
    writeFileSync(selectionPath, `${JSON.stringify(cachedSelection, null, 2)}\n`);

    const listShard = (shardSpec, extraEnv = {}) => {
      const result = spawnSync(
        process.execPath,
        ["scripts/ci-e2e-shards.mjs", shardSpec, "--list"],
        {
          cwd: root,
          encoding: "utf8",
          env: {
            ...process.env,
            AIDEN_CI_TEST_SELECTION: selectionPath,
            AIDEN_E2E_RUNNER: "macos",
            AIDEN_E2E_TIMINGS: timingsPath,
            AIDEN_E2E_TIMINGS_PLATFORM: "darwin",
            ...extraEnv,
          },
        },
      );
      assert.equal(result.status, 0, result.stderr || result.stdout);
      return JSON.parse(result.stdout);
    };

    const shardsWithCache = [listShard("1/2"), listShard("2/2")];
    assert.deepEqual(
      shardsWithCache.flatMap((entry) => entry.files).toSorted(),
      twoSpecMap.macos.toSorted(),
    );
    for (const shard of shardsWithCache) {
      assert.equal(shard.files.length, 1);
      assert.equal(shard.seconds, 500);
      assert.ok(shard.seconds <= 900);
    }

    // If a runner misses the timing cache or sees drifted weights later, shard assignment
    // still follows the snapshotted weights that sized the macOS matrix.
    const shardsWithMissingCache = [
      listShard("1/2", { AIDEN_E2E_TIMINGS: path.join(tempDir, "missing.json") }),
      listShard("2/2", { AIDEN_E2E_TIMINGS: path.join(tempDir, "missing.json") }),
    ];
    assert.deepEqual(shardsWithMissingCache, shardsWithCache);

    // When the changes job has a cache miss, it falls back to FILE_SECONDS and records those
    // effective weights so the runner assigns with the same model even if a cache appears later.
    const fallbackSelection = buildTestSelection({
      eventName: "pull_request",
      env: { AIDEN_E2E_TIMINGS: path.join(tempDir, "missing.json") },
      detection: {
        desktop: true,
        changedPaths: ["tests/e2e/fixtures.ts"],
        changedCount: 1,
        reason: "pull-request-diff",
      },
      registry: { lanes: [] },
      specs: twoSpecMap.macos,
      map: twoSpecMap,
      shardCount: 5,
    });
    assert.deepEqual(fallbackSelection.macE2E.shards, [1]);
    assert.deepEqual(fallbackSelection.macE2E.weights, {
      "assistant-scheduled-profile.spec.ts": FILE_SECONDS["assistant-scheduled-profile.spec.ts"],
      "guided-setup.spec.ts": FILE_SECONDS["guided-setup.spec.ts"],
    });
    const fallbackSelectionPath = path.join(tempDir, "ci-test-selection-fallback.json");
    writeFileSync(fallbackSelectionPath, `${JSON.stringify(fallbackSelection, null, 2)}\n`);
    const singleShard = listShard("1/1", { AIDEN_CI_TEST_SELECTION: fallbackSelectionPath });
    assert.equal(
      singleShard.seconds,
      FILE_SECONDS["assistant-scheduled-profile.spec.ts"] + FILE_SECONDS["guided-setup.spec.ts"],
    );

    // When a high-weight macOS PR plan allocates more shards than specs under mode: "all",
    // unused trailing shards exit cleanly as empty instead of failing.
    const excessShardSelection = {
      ...cachedSelection,
      macE2E: { ...cachedSelection.macE2E, shards: [1, 2, 3] },
    };
    const excessPath = path.join(tempDir, "ci-test-selection-excess.json");
    writeFileSync(excessPath, `${JSON.stringify(excessShardSelection, null, 2)}\n`);
    const unusedShard = listShard("3/3", { AIDEN_CI_TEST_SELECTION: excessPath });
    assert.deepEqual(unusedShard.files, []);
  } finally {
    rmSync(tempDir, { recursive: true, force: true });
  }
});

test("planLinuxE2E scales dynamically from 1-3 shards on scoped PRs up to LINUX_E2E_MAX_SHARDS on full runs", async () => {
  const { buildTestSelection, formatLinuxE2ESummary } = await import("./ci-select-tests.mjs");
  assert.equal(
    planLinuxE2E({ desktop: false, linux: false, e2e: { mode: "all", specs: ["a.spec.ts"] } }).run,
    false,
  );
  assert.equal(
    formatLinuxE2ESummary(
      planLinuxE2E({ desktop: false, linux: false, e2e: { mode: "all", specs: [] } }),
    ),
    "Linux E2E: skipped (desktop and linux areas unselected).",
  );

  // Scoped single-spec PR runs on 1 runner even if its runtime exceeds one shard budget.
  const singleSpec = planLinuxE2E({
    desktop: true,
    linux: false,
    e2e: { mode: "related", specs: ["a.spec.ts"] },
    weights: { "a.spec.ts": LINUX_E2E_SHARD_BUDGET_SECONDS + 200 },
  });
  assert.deepEqual(singleSpec.shards, [1]);
  assert.equal(formatLinuxE2ESummary(singleSpec), "Linux E2E: 1 selected specs on 1 runner.");

  // Medium scoped PR scales to 2 shards when planned runtime crosses one budget.
  const twoShards = planLinuxE2E({
    desktop: true,
    linux: false,
    e2e: { mode: "related", specs: ["a.spec.ts", "b.spec.ts", "c.spec.ts"] },
    weights: { "a.spec.ts": 300, "b.spec.ts": 300, "c.spec.ts": 300 },
  });
  assert.deepEqual(twoShards.shards, [1, 2]);

  // Full suite scales up to LINUX_E2E_MAX_SHARDS (8) and stays capped there.
  const full = buildTestSelection({
    eventName: "push",
    detection: {
      desktop: true,
      linux: true,
      changedPaths: [],
      changedCount: 0,
      reason: "forced-full",
    },
    registry: { lanes: [] },
    specs: discoverSpecs(),
    linuxRecorded: {},
  });
  assert.equal(full.linuxE2E.run, true);
  assert.equal(full.linuxE2E.scope, "all");
  assert.equal(full.linuxE2E.shards.length, LINUX_E2E_MAX_SHARDS);
  assert.match(
    formatLinuxE2ESummary(full.linuxE2E),
    /Linux E2E: full suite \(\d+ specs\) on 8 runners\./u,
  );
});

test("full Linux E2E run executes the exact planned spec set and snapshotted weights across every shard even when runner timings drift", async () => {
  const { buildTestSelection } = await import("./ci-select-tests.mjs");
  const { recordedWeightsForRunner, specsForRunner } = await import("./ci-e2e-shards.mjs");
  const discovered = discoverSpecs();
  const repoRoot = fileURLToPath(new URL("../", import.meta.url));
  const tempDir = mkdtempSync(path.join(tmpdir(), "aiden-linux-e2e-full-parity-"));
  try {
    const plannedTimingsPath = path.join(tempDir, "planned-timings.json");
    const driftedTimingsPath = path.join(tempDir, "drifted-timings.json");
    const linuxSamples = Object.fromEntries(
      Object.keys(FILE_SECONDS).map((file, index) => [file, [40 + (index % 7) * 5]]),
    );
    const driftedSamples = Object.fromEntries(
      Object.keys(FILE_SECONDS).map((file, index) => [file, [200 - (index % 11) * 10]]),
    );
    writeFileSync(
      plannedTimingsPath,
      `${JSON.stringify({ version: 1, platforms: { linux: linuxSamples } }, null, 2)}\n`,
    );
    writeFileSync(
      driftedTimingsPath,
      `${JSON.stringify({ version: 1, platforms: { linux: driftedSamples } }, null, 2)}\n`,
    );

    const selection = buildTestSelection({
      eventName: "push",
      env: { AIDEN_E2E_TIMINGS: plannedTimingsPath },
      detection: {
        desktop: true,
        linux: true,
        changedPaths: [],
        changedCount: 0,
        reason: "forced-full",
      },
      registry: { lanes: [] },
      specs: discovered,
    });

    const resolvedSpecs = specsForRunner(discovered, selection, "linux");
    assert.deepEqual(resolvedSpecs.toSorted(), selection.linuxE2E.specs.toSorted());
    assert.deepEqual(
      recordedWeightsForRunner(
        resolvedSpecs,
        selection,
        "linux",
        { sentinel: 999 },
        { strict: true },
      ),
      selection.linuxE2E.weights,
    );

    const selectionPath = path.join(tempDir, "ci-test-selection.json");
    writeFileSync(selectionPath, `${JSON.stringify(selection, null, 2)}\n`);

    const totalShards = selection.linuxE2E.shards.length;
    assert.ok(totalShards >= 2 && totalShards <= LINUX_E2E_MAX_SHARDS);

    const assignedSpecs = [];
    for (let index = 1; index <= totalShards; index += 1) {
      // Alternate missing and conflicting runner-local caches to prove shards stay locked
      // to the exact snapshotted weights and spec list planned in changes.
      const timingsFile =
        index % 2 === 0 ? driftedTimingsPath : path.join(tempDir, "missing-timings.json");
      const result = spawnSync(
        process.execPath,
        ["scripts/ci-e2e-shards.mjs", `${index}/${totalShards}`, "--list"],
        {
          cwd: repoRoot,
          env: {
            ...process.env,
            AIDEN_E2E_RUNNER: "linux",
            AIDEN_E2E_TIMINGS: timingsFile,
            AIDEN_E2E_TIMINGS_PLATFORM: "linux",
            AIDEN_CI_TEST_SELECTION: selectionPath,
          },
          encoding: "utf8",
        },
      );
      assert.equal(result.status, 0, result.stderr || result.stdout);
      const shard = JSON.parse(result.stdout);
      assert.ok(shard.files.length > 0, `shard ${index}/${totalShards} must be non-empty`);
      assignedSpecs.push(...shard.files);
    }

    assert.equal(
      assignedSpecs.length,
      new Set(assignedSpecs).size,
      "no spec may run twice across Linux E2E shards",
    );
    assert.deepEqual(
      assignedSpecs.toSorted(),
      selection.linuxE2E.specs.toSorted(),
      "Linux E2E shards must execute the exact full-run planned spec set with zero skips",
    );

    // A corrupted plan on a running Linux matrix must fail closed rather than silently
    // falling back to runner-local weights.
    const corruptedSelectionPath = path.join(tempDir, "ci-test-selection-corrupt.json");
    writeFileSync(
      corruptedSelectionPath,
      `${JSON.stringify(
        {
          ...selection,
          linuxE2E: {
            ...selection.linuxE2E,
            weights: {},
          },
        },
        null,
        2,
      )}\n`,
    );
    const corruptedResult = spawnSync(
      process.execPath,
      ["scripts/ci-e2e-shards.mjs", `1/${totalShards}`, "--list"],
      {
        cwd: repoRoot,
        env: {
          ...process.env,
          AIDEN_E2E_RUNNER: "linux",
          AIDEN_E2E_TIMINGS: driftedTimingsPath,
          AIDEN_E2E_TIMINGS_PLATFORM: "linux",
          AIDEN_CI_TEST_SELECTION: corruptedSelectionPath,
        },
        encoding: "utf8",
      },
    );
    assert.notEqual(corruptedResult.status, 0);
    assert.match(corruptedResult.stderr, /Linux E2E shard plan\/weights mismatch/u);
  } finally {
    rmSync(tempDir, { recursive: true, force: true });
  }
});

test("sourcePathReferences strips query suffixes and resolves compiled worker scripts to TypeScript sources", () => {
  const present = new Set([
    "main/services/local-speech.ts",
    "main/services/local-speech-worker.ts",
    "renderer/lib/live-pcm-capture.ts",
    "renderer/worklets/gemini-live-pcm-worklet.js",
  ]);
  assert.deepEqual(
    sourcePathReferences(
      "main/services/local-speech.ts",
      'const entry = fileURLToPath(new URL("./local-speech-worker.js", import.meta.url));',
      present,
    ),
    ["main/services/local-speech-worker.ts"],
  );
  assert.deepEqual(
    sourcePathReferences(
      "renderer/lib/live-pcm-capture.ts",
      'await context.audioWorklet.addModule(new URL("../worklets/gemini-live-pcm-worklet.js?no-inline", import.meta.url));',
      present,
    ),
    ["renderer/worklets/gemini-live-pcm-worklet.js"],
  );
});

test("workers, worklets, Browser Grab, fixtures, preloads, and window entrypoints select behavioral unit suites", () => {
  const registry = readRegistry();
  const registeredTests = (registry.lanes ?? []).flatMap((lane) => lane.files ?? []);

  const cases = [
    ["main/services/local-speech-worker.ts", "main/services/local-speech-worker-host.test.ts"],
    ["main/services/pi-vcc/worker.ts", "main/services/pi-vcc/vcc.test.ts"],
    [
      "main/services/subagents/subagent-inference-worker.ts",
      "main/services/subagents/subagent-inference-process-core.test.ts",
    ],
    [
      "main/services/subagents/subagent-inference-worker-bootstrap.ts",
      "main/services/subagents/subagent-inference-process-core.test.ts",
    ],
    ["renderer/worklets/gemini-live-pcm-worklet.js", "renderer/lib/live-pcm-capture.test.ts"],
    ["main/services/browser/grab-runtime/index.ts", "renderer/shared/browser-element-grab.test.ts"],
    [
      "main/services/browser/grab-runtime/overlay.ts",
      "renderer/components/composer-browser-grab.test.tsx",
    ],
    [
      "main/services/fixtures/brave-search/json-success.json",
      "main/services/web-search-wave1-adapters.test.ts",
    ],
    [
      "main/services/bot-computers/fixtures/lume-get-running.json",
      "main/services/bot-computers/lume-output.test.ts",
    ],
    [
      "renderer/assets/devices/models/sources.json",
      "renderer/lib/device-3d/bundled-models.test.ts",
    ],
    ["renderer/preload-pill.ts", "renderer/pill-preload-channels.test.ts"],
    ["renderer/preload-quick-chat.ts", "renderer/quick-chat-preload-channels.test.ts"],
    ["renderer/preload-bot-bubbles.ts", "renderer/bot-bubbles-preload-channels.test.ts"],
    ["renderer/quick-chat/main.tsx", "renderer/quick-chat/floating-chat-app.test.tsx"],
    ["renderer/pill/main.tsx", "renderer/pill/pill-app.test.tsx"],
    ["renderer/bot-bubbles/main.tsx", "renderer/bot-bubbles/bot-bubble-heads.test.tsx"],
    ["renderer/lib/secondary-window-root.tsx", "renderer/quick-chat/floating-chat-app.test.tsx"],
  ];

  for (const [changed, expectedTest] of cases) {
    const selected = selectRelatedUnitFiles({
      changedPaths: [changed],
      testFiles: registeredTests,
    });
    assert.equal(selected.mode, "related", changed);
    assert.ok(selected.files.includes(expectedTest), `${changed} -> ${expectedTest}`);
    assert.ok(
      selected.files.includes("main/handlers/ipc-contract.test.ts"),
      `${changed} appends IPC contract supplemental check`,
    );
  }
});

test("unowned main/ and renderer/ files fall back to mode all with reason unmapped-path", () => {
  const registry = readRegistry();
  const registeredTests = (registry.lanes ?? []).flatMap((lane) => lane.files ?? []);

  for (const unowned of [
    "renderer/global.d.ts",
    "main/bootstrap.ts",
    "main/services/brand-new-unreferenced.ts",
  ]) {
    const selected = selectRelatedUnitFiles({
      changedPaths: [unowned],
      testFiles: registeredTests,
    });
    assert.equal(selected.mode, "all", unowned);
    assert.equal(selected.reason, "unmapped-path", unowned);
    assert.equal(selected.files.length, registeredTests.length, unowned);
  }

  // Supplemental script/packaging checks never mask an unowned desktop file.
  const syntheticSources = {
    "main/bootstrap.ts": "export const boot = 1;\n",
    "scripts/build-electron.mjs": 'export const entry = "main/bootstrap.ts";\n',
    "scripts/build-electron.test.mjs": 'import { entry } from "./build-electron.mjs";\n',
    "main/handlers/ipc-contract.test.ts": 'import test from "node:test";\n',
  };
  const syntheticTests = ["scripts/build-electron.test.mjs", "main/handlers/ipc-contract.test.ts"];
  const fallback = selectRelatedUnitFiles({
    changedPaths: ["main/bootstrap.ts"],
    testFiles: syntheticTests,
    sourceFiles: Object.keys(syntheticSources),
    readFile: (file) => syntheticSources[file],
  });
  assert.equal(fallback.mode, "all");
  assert.equal(fallback.reason, "unmapped-path");
});

test("every main/ and renderer/ source file selects behavioral unit suites or falls back to mode all", () => {
  const registry = readRegistry();
  const registeredTests = (registry.lanes ?? []).flatMap((lane) => lane.files ?? []);
  const desktopFiles = listSourceFiles().filter(
    (file) =>
      (file.startsWith("main/") || file.startsWith("renderer/")) &&
      !/\.test\.(?:cjs|mjs|js|ts|tsx)$/u.test(file),
  );
  assert.ok(desktopFiles.length > 0);
  const masked = [];
  for (const file of desktopFiles) {
    const selected = selectRelatedUnitFiles({
      changedPaths: [file],
      testFiles: registeredTests,
    });
    if (selected.mode !== "related") continue;
    const behavioral = selected.files.filter((testFile) => !isSupplementalUnitTest(testFile, file));
    if (behavioral.length === 0) masked.push(file);
  }
  assert.deepEqual(masked, []);
});
