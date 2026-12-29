import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import process from "node:process";
import test from "node:test";
import { fileURLToPath } from "node:url";
import {
  collectSourceTests,
  discoverCliTestFiles,
  discoverIosUiTests,
  discoverSmokeScripts,
  discoverSwiftPackages,
  discoverTestFiles,
  manualTestFiles,
  parseIosUiTestSource,
  parseIosUiTestSources,
  parseSwiftPackageManifest,
  readCliPackageManifest,
  readPackageManifest,
  readRegistry,
  readWorkflows,
  runnerLabelToPlatform,
  validateRegistry,
} from "./ci-test-registry.mjs";

test("CI registry assigns the complete deduplicated serial test union", () => {
  const registry = readRegistry();
  const validation = validateRegistry({ registry });

  assert.equal(
    validation.sourceFiles.length,
    validation.unitFiles.length + validation.preservedFiles.length,
  );
  assert.deepEqual(Object.keys(validation.laneCounts).toSorted(), [
    "core-git",
    "macos",
    "renderer-other",
    "runtime-subagents",
  ]);
  const laneSizes = Object.values(validation.laneCounts);
  assert.ok(laneSizes.every((size) => size > 0));

  const devices = collectSourceTests({ sourceScripts: ["test:devices"] });
  assert.ok(devices.files.size > 0);
  for (const file of devices.files.keys()) {
    assert.ok(validation.sourceFiles.includes(file), `Device file is missing: ${file}`);
  }
});

test("Native lease-flock consumers stage the helper before their CI lanes", () => {
  const lanes = new Map(readRegistry().lanes.map((lane) => [lane.name, lane]));
  for (const [name, consumer] of [
    ["macos", "main/services/workspace-files.test.ts"],
    ["runtime-subagents", "main/services/bot-runtime/harness-host.test.ts"],
  ]) {
    const lane = lanes.get(name);
    assert.ok(lane?.files.includes(consumer), `${consumer} must be assigned to ${name}`);
    assert.ok(
      lane.prerequisites.includes("lease-flock-build"),
      `${name} must stage the guard helper`,
    );
  }
});

test("malformed npm multi-script invocations fail closed", () => {
  const packageManifest = structuredClone(readPackageManifest());
  packageManifest.scripts["test:serial"] = packageManifest.scripts["test:serial"].replace(
    "npm run test:devices",
    "npm run test:custom-model-options test:devices",
  );

  assert.throws(() => collectSourceTests({ packageManifest }), /malformed npm invocation/u);
});

test("npm package commands are accepted only for the audited standalone CLI suite", () => {
  const { visited } = collectSourceTests();
  assert.ok(visited.includes("test:cli"));
  assert.ok(visited.includes("cli:build"));

  const packageManifest = structuredClone(readPackageManifest());
  packageManifest.scripts["test:cli"] += " && npm --prefix packages/cli run format";
  assert.throws(
    () => collectSourceTests({ packageManifest }),
    /test:cli uses an unregistered npm command: npm --prefix packages\/cli run format/u,
  );

  const elsewhere = structuredClone(readPackageManifest());
  elsewhere.scripts["pretest:serial"] += " && npm --prefix packages/cli test";
  assert.throws(
    () => collectSourceTests({ packageManifest: elsewhere }),
    /pretest:serial uses an unregistered npm command/u,
  );
});

test("new test environment and flags fail closed until explicitly audited", () => {
  const packageManifest = structuredClone(readPackageManifest());
  packageManifest.scripts["pretest:serial"] +=
    " && FOO=bar tsx --test main/services/custom-model-options.test.ts";
  assert.throws(
    () => collectSourceTests({ packageManifest }),
    /unregistered environment assignments/u,
  );

  const flaggedManifest = structuredClone(readPackageManifest());
  flaggedManifest.scripts["pretest:serial"] +=
    " && tsx --test --test-name-pattern=slow main/services/custom-model-options.test.ts";
  assert.throws(
    () => collectSourceTests({ packageManifest: flaggedManifest }),
    /unregistered test flag/u,
  );
});

test("a newly registered source test cannot bypass lane assignment", () => {
  const packageManifest = structuredClone(readPackageManifest());
  packageManifest.scripts["pretest:serial"] +=
    " && tsx --test main/services/diagnostics-contract.test.ts";

  assert.throws(
    () => validateRegistry({ registry: readRegistry(), packageManifest }),
    /CI registry\/source mismatch.*unassigned/u,
  );
});

test("new npm post-test lifecycle coverage also requires a lane assignment", () => {
  for (const script of ["posttest:serial", "posttest:devices"]) {
    const packageManifest = structuredClone(readPackageManifest());
    packageManifest.scripts[script] = "tsx --test main/services/diagnostics-contract.test.ts";
    assert.throws(
      () => validateRegistry({ registry: readRegistry(), packageManifest }),
      /unassigned/u,
    );
  }
});

test("npm test hooks cannot run tests outside the registry runner", () => {
  // npm runs pretest and posttest around `npm test`, which the lanes never see.
  for (const hook of ["pretest", "posttest"]) {
    const packageManifest = structuredClone(readPackageManifest());
    packageManifest.scripts[hook] = "tsx --test main/services/diagnostics-contract.test.ts";
    assert.throws(
      () => validateRegistry({ registry: readRegistry(), packageManifest }),
      /would bypass the CI registry/u,
    );
  }
});

test("unit lanes cannot overlap and preserved modes stay explicit", () => {
  const registry = structuredClone(readRegistry());
  registry.lanes[1].files.push(registry.lanes[0].files[0]);
  assert.throws(() => validateRegistry({ registry }), /assigned to multiple lanes/u);

  const preserved = new Map(readRegistry().preserved.map((entry) => [entry.id, entry]));
  assert.deepEqual(preserved.get("terminal-coverage").command, [
    "npm",
    "run",
    "test:terminal:coverage",
  ]);
  assert.deepEqual(preserved.get("generative-ui-chromium").command, [
    "npm",
    "run",
    "test:generative-ui",
  ]);
  assert.deepEqual(preserved.get("computer-use-rust-native").command, [
    "npm",
    "run",
    "test:computer-use:native",
  ]);
  assert.ok(preserved.get("generative-ui-chromium").kind === "chromium");
  assert.ok(preserved.get("terminal-coverage").kind === "coverage");

  const lanePreserved = readRegistry().lanes.flatMap((lane) => lane.preserved ?? []);
  assert.equal(lanePreserved.length, preserved.size);
  assert.equal(new Set(lanePreserved).size, preserved.size);
});

test("native helper and compaction regression files run in a lane that builds their workers", () => {
  const registry = readRegistry();
  for (const [file, required] of [
    ["main/services/subagents/agent-compatibility.test.ts", ["vcc-build"]],
    [
      "scripts/worktree-file-io.test.mjs",
      ["worktree-file-io-build", "worktree-file-io-test-build"],
    ],
    [
      "main/services/managed-worktree-lifecycle.test.ts",
      ["worktree-file-io-build", "worktree-remover-build"],
    ],
    [
      "scripts/subagent-run-store.test.mjs",
      ["subagent-run-store-build", "subagent-run-store-test-build"],
    ],
    [
      "main/services/subagents/subagent-shell-runner-io.test.ts",
      ["subagent-shell-runner-build", "subagent-shell-runner-test-build"],
    ],
  ]) {
    const lane = registry.lanes.find((candidate) => candidate.files.includes(file));
    assert.ok(lane, file);
    for (const prerequisite of required) {
      assert.ok(lane.prerequisites.includes(prerequisite), `${file}: ${prerequisite}`);
      const build = registry.prerequisites.find((entry) => entry.id === prerequisite);
      assert.ok(build, prerequisite);
      if (build.for)
        assert.ok(build.for.includes(lane.name), `${prerequisite} must support ${lane.name}`);
    }
  }
});

test("non-file execution modes and native prerequisites cannot disappear behind a green inventory", () => {
  const registry = structuredClone(readRegistry());
  registry.preserved = registry.preserved.filter((entry) => entry.kind !== "rust");
  assert.throws(() => validateRegistry({ registry }), /Missing preserved execution mode/u);
  const withoutCli = structuredClone(readRegistry());
  withoutCli.preserved = withoutCli.preserved.filter((entry) => entry.kind !== "cli");
  for (const lane of withoutCli.lanes)
    lane.preserved = (lane.preserved ?? []).filter((id) => id !== "cli-package");
  assert.throws(
    () => validateRegistry({ registry: withoutCli }),
    /Missing preserved execution mode: test:cli/u,
  );
  const missingBuild = structuredClone(readRegistry());
  missingBuild.prerequisites = missingBuild.prerequisites.filter(
    (entry) => entry.id !== "worktree-file-io-build",
  );
  assert.throws(
    () => validateRegistry({ registry: missingBuild }),
    /Unknown build prerequisite|Missing build prerequisite/u,
  );
  const unassigned = structuredClone(readRegistry());
  for (const lane of unassigned.lanes)
    lane.prerequisites = lane.prerequisites.filter((id) => id !== "worktree-file-io-build");
  assert.throws(() => validateRegistry({ registry: unassigned }), /Unassigned build prerequisite/u);
});

test("every test file on disk runs in CI or is allowlisted as manual", () => {
  const validation = validateRegistry();
  const accounted = new Set([
    ...validation.sourceFiles,
    ...validation.workflowFiles,
    ...validation.manualFiles,
  ]);
  const discovered = discoverTestFiles();
  assert.ok(discovered.includes("main/services/concentrate-provider.test.ts"));
  assert.deepEqual(
    discovered.filter((file) => !accounted.has(file)),
    [],
  );

  // Unregistering a script orphans its files even when the serial graph and
  // lanes stay consistent with each other.
  const packageManifest = structuredClone(readPackageManifest());
  packageManifest.scripts["test:serial"] = packageManifest.scripts["test:serial"].replace(
    " && npm run test:concentrate",
    "",
  );
  const registry = structuredClone(readRegistry());
  for (const lane of registry.lanes)
    lane.files = lane.files.filter((file) => file !== "main/services/concentrate-provider.test.ts");
  assert.throws(
    () => validateRegistry({ registry, packageManifest }),
    /never run in CI: \["main\/services\/concentrate-provider\.test\.ts"\]/u,
  );

  assert.throws(
    () =>
      validateRegistry({ discoveredFiles: [...discovered, "renderer/lib/new-feature.test.ts"] }),
    /never run in CI: \["renderer\/lib\/new-feature\.test\.ts"\]/u,
  );
});

test("manual allowlist accepts standalone smoke scripts", () => {
  const root = mkdtempSync(path.join(os.tmpdir(), "aiden-manual-smoke-"));
  try {
    mkdirSync(path.join(root, "scripts"));
    writeFileSync(path.join(root, "scripts/example-smoke.mjs"), "process.exit(0);\n");
    assert.deepEqual(
      [
        ...manualTestFiles(
          { manual: [{ file: "scripts/example-smoke.mjs", reason: "manual smoke" }] },
          root,
        ),
      ],
      ["scripts/example-smoke.mjs"],
    );
    assert.throws(
      () =>
        manualTestFiles({ manual: [{ file: "scripts/deleted-smoke.mjs", reason: "gone" }] }, root),
      /missing or unsupported test file: scripts\/deleted-smoke\.mjs/u,
    );
    assert.throws(
      () => manualTestFiles({ manual: [{ file: "scripts/example-smoke.mjs" }] }, root),
      /Every manual test entry needs a file and reason/u,
    );
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("manual allowlist entries are required for intentionally manual suites and cannot go stale", () => {
  const withoutPerf = structuredClone(readRegistry());
  withoutPerf.manual = withoutPerf.manual.filter(
    (entry) => entry.file !== "main/services/create-images/run-ledger.perf.test.ts",
  );
  assert.throws(
    () => validateRegistry({ registry: withoutPerf }),
    /never run in CI: \["main\/services\/create-images\/run-ledger\.perf\.test\.ts"\]/u,
  );

  const stale = structuredClone(readRegistry());
  stale.manual.push({
    file: "main/services/concentrate-provider.test.ts",
    reason: "already in a lane",
  });
  assert.throws(
    () => validateRegistry({ registry: stale }),
    /allowlist names files CI already runs/u,
  );

  const missing = structuredClone(readRegistry());
  missing.manual.push({ file: "main/services/deleted.perf.test.ts", reason: "gone" });
  assert.throws(() => validateRegistry({ registry: missing }), /missing or unsupported test file/u);
});

test("workflow-owned scripts count only while a workflow still invokes them", () => {
  const workflows = readWorkflows().replaceAll(
    "npm run test:linux-native",
    "npm run test:linux-native-removed",
  );
  assert.throws(
    () => validateRegistry({ workflows }),
    /not invoked by any workflow: test:linux-native/u,
  );

  // Comments, echo commands, conditional/fallback/pipeline/subshell/background/dead-code
  // shell constructs, and non-executing Actions step/job conditions do not count as execution.
  for (const replacement of [
    "# npm run test:form-fill:native",
    "echo npm run test:form-fill:native",
    "true || npm run test:form-fill:native",
    "npm run test:form-fill:native || true",
    "false && npm run test:form-fill:native",
    "npm run test:form-fill:native | true",
    "npm run test:form-fill:native &",
    "(npm run test:form-fill:native)",
    "if false; then npm run test:form-fill:native; fi",
    "exit 0; npm run test:form-fill:native",
    "set +e; npm run test:form-fill:native",
  ]) {
    const spoofedWorkflows = readWorkflows().replaceAll(
      "npm run test:form-fill:native",
      replacement,
    );
    assert.throws(
      () => validateRegistry({ workflows: spoofedWorkflows }),
      /not invoked by any workflow: test:form-fill:native/u,
    );
  }

  for (const multilineRun of [
    "          false &&\n            npm run test:form-fill:native",
    "          { npm run test:form-fill:native; } || true",
    "          f() {\n            npm run test:form-fill:native\n          }",
  ]) {
    const multilineWorkflows = readWorkflows().replaceAll(
      "run: npm run test:form-fill:native",
      `run: |\n${multilineRun}`,
    );
    assert.throws(
      () => validateRegistry({ workflows: multilineWorkflows }),
      /not invoked by any workflow: test:form-fill:native/u,
    );
  }

  for (const skippedStepGuard of [
    "if: failure()",
    "if: false",
    'if: "false"',
    "if: ${{ false }}",
    "if: ${{ !true }}",
    "if: ${{ 0 }}",
    "if: ${{ false && needs.changes.outputs.desktop == 'true' }}",
    "continue-on-error: true",
    'continue-on-error: "true"',
    "continue-on-error: ${{ true }}",
    "continue-on-error: ${{ github.event_name }}",
    "continue-on-error: ${{ inputs.x }}",
    "continue-on-error: ${{ vars.ALLOW_FAIL }}",
    "continue-on-error: ${{ false || vars.ALLOW_FAIL }}",
    "continue-on-error: ${{ failure() }}",
    "continue-on-error: null",
    `continue-on-error: "''"`,
  ]) {
    const skippedStepWorkflows = readWorkflows().replaceAll(
      "run: npm run test:foreground-file-tools:electron",
      `${skippedStepGuard}\n        run: npm run test:foreground-file-tools:electron`,
    );
    assert.throws(
      () => validateRegistry({ workflows: skippedStepWorkflows }),
      /not invoked by any workflow: test:foreground-file-tools:electron/u,
    );
  }

  // Statically false continue-on-error values stay blocking and continue to credit the step.
  for (const blockingGuard of [
    "continue-on-error: false",
    'continue-on-error: "false"',
    "continue-on-error: ${{ false }}",
    "continue-on-error: ${{ !true }}",
    "continue-on-error: ${{ false && vars.ALLOW_FAIL }}",
  ]) {
    const blockingStepWorkflows = readWorkflows().replaceAll(
      "run: npm run test:foreground-file-tools:electron",
      `${blockingGuard}\n        run: npm run test:foreground-file-tools:electron`,
    );
    assert.doesNotThrow(() => validateRegistry({ workflows: blockingStepWorkflows }));
  }

  for (const nonBlockingJobGuard of [
    "if: false",
    "continue-on-error: true",
    "continue-on-error: ${{ vars.ALLOW_FAIL }}",
  ]) {
    const baseWorkflows = readWorkflows();
    const skippedJobWorkflows = baseWorkflows.replace(
      "  verify:\n    name: Desktop build and diagnostics\n    needs: [changes, linux-build]\n    if: ${{ needs.changes.outputs.desktop == 'true' }}",
      `  verify:\n    name: Desktop build and diagnostics\n    needs: [changes, linux-build]\n    ${nonBlockingJobGuard}`,
    );
    assert.notEqual(skippedJobWorkflows, baseWorkflows);
    assert.throws(
      () => validateRegistry({ workflows: skippedJobWorkflows }),
      /not invoked by any workflow: test:foreground-file-tools:electron/u,
    );
  }
});

test("duplicate prerequisite and preserved ids are rejected", () => {
  const prerequisites = structuredClone(readRegistry());
  prerequisites.prerequisites.push(
    structuredClone(prerequisites.prerequisites.find((entry) => entry.id === "vcc-build")),
  );
  assert.throws(
    () => validateRegistry({ registry: prerequisites }),
    /Duplicate prerequisite ids: vcc-build/u,
  );

  const preserved = structuredClone(readRegistry());
  preserved.preserved.push(structuredClone(preserved.preserved[0]));
  assert.throws(
    () => validateRegistry({ registry: preserved }),
    new RegExp(`Duplicate preserved ids: ${preserved.preserved[0].id}`, "u"),
  );
});

test("Swift package manifests are statically inventoried and fail closed on unwired targets or stale allowlists", () => {
  const discoveredPackages = discoverSwiftPackages();
  assert.deepEqual(
    discoveredPackages.map((pkg) => pkg.packagePath),
    ["native/apple-foundation-models", "native/cua-s1-forms"],
  );
  const validation = validateRegistry();
  assert.deepEqual(validation.swiftTargets, [
    "native/apple-foundation-models:AidenFoundationModelsCore",
    "native/apple-foundation-models:AidenFoundationModelsCoreTests",
    "native/apple-foundation-models:AidenFoundationModelsHelper",
    "native/cua-s1-forms:AidenCuaS1FormsCore",
    "native/cua-s1-forms:AidenCuaS1FormsCoreTests",
    "native/cua-s1-forms:AidenCuaS1FormsHelper",
  ]);

  // Lexical parser strips comments, multiline strings, and raw strings while reading products/targets.
  const fixtureManifest = parseSwiftPackageManifest(
    `
      // .executableTarget(name: "CommentedOut")
      /* nested /* .testTarget(name: "NestedComment") */ still comment */
      let ignored = """
      .target(name: "InsideMultiline")
      """
      let rawIgnored = #".executableTarget(name: "InsideRaw")"#
      let package = Package(
        name: "FixturePkg",
        products: [
          .executable(name: "fixture-bin", targets: ["FixtureExec"])
        ],
        targets: [
          .target(name: "FixtureLib"),
          .executableTarget(name: "FixtureExec", dependencies: [.target(name: "FixtureLib")]),
          .testTarget(name: "FixtureLibTests", dependencies: ["FixtureLib"])
        ]
      )
    `,
    "native/fixture-pkg",
  );
  assert.deepEqual(fixtureManifest.productTargets, { "fixture-bin": ["FixtureExec"] });
  assert.deepEqual(fixtureManifest.targets, [
    { kind: "target", name: "FixtureLib", dependencies: [] },
    { kind: "executableTarget", name: "FixtureExec", dependencies: ["FixtureLib"] },
    { kind: "testTarget", name: "FixtureLibTests", dependencies: ["FixtureLib"] },
  ]);
  assert.throws(
    () =>
      parseSwiftPackageManifest(
        'let package = Package(targets: [.plugin(name: "GenPlugin")])',
        "native/plugin-pkg",
      ),
    /Unsupported Swift target kind '\.plugin'/u,
  );

  // Adding an unwired Swift package or target fails closed until wired or allowlisted.
  assert.throws(
    () => validateRegistry({ swiftPackages: [...discoveredPackages, fixtureManifest] }),
    /Swift package targets never run in CI: \["native\/fixture-pkg:FixtureExec","native\/fixture-pkg:FixtureLib","native\/fixture-pkg:FixtureLibTests"\]/u,
  );

  // Dropping build:native --required helper compilation orphans the Swift executable targets.
  const optionalBuildManifest = structuredClone(readPackageManifest());
  optionalBuildManifest.scripts["build:native"] =
    "node scripts/build-foundation-models-helper.mjs --optional && node scripts/build-cua-s1-forms-helper.mjs --optional";
  assert.throws(
    () => validateRegistry({ packageManifest: optionalBuildManifest }),
    /Swift package targets never run in CI: \["native\/apple-foundation-models:AidenFoundationModelsHelper","native\/cua-s1-forms:AidenCuaS1FormsHelper"\]/u,
  );

  // A shared Swift helper build only counts when executable code calls it:
  // a commented-out, quoted, templated or regex-literal buildSwiftHelperApp(
  // must not keep targets covered.
  const inertHelperSource = (folder, product) =>
    [
      `const packagePath = path.join(projectRoot, "native", "${folder}");`,
      `const product = "${product}";`,
      "// buildSwiftHelperApp({ projectRoot, packagePath, product });",
      'const note = "buildSwiftHelperApp(";',
      "/* buildSwiftHelperApp( */",
      "const matcher = /buildSwiftHelperApp(foo)/u;",
      "const label = `buildSwiftHelperApp(${matcher.source})`;",
    ].join("\n");
  assert.throws(
    () =>
      validateRegistry({
        helperScriptSources: {
          "scripts/build-foundation-models-helper.mjs": inertHelperSource(
            "apple-foundation-models",
            "AidenFoundationModelsHelper",
          ),
          "scripts/build-cua-s1-forms-helper.mjs": inertHelperSource(
            "cua-s1-forms",
            "AidenCuaS1FormsHelper",
          ),
        },
      }),
    /Swift package targets never run in CI: \["native\/apple-foundation-models:AidenFoundationModelsHelper","native\/cua-s1-forms:AidenCuaS1FormsHelper"\]/u,
  );

  // Dropping test:form-fill:native from workflows orphans AidenCuaS1FormsCore and AidenCuaS1FormsCoreTests? Note AidenCuaS1FormsHelper depends on AidenCuaS1FormsCore, so AidenCuaS1FormsCoreTests is orphaned.
  const withoutFormFillRegistry = structuredClone(readRegistry());
  withoutFormFillRegistry.workflowScripts = withoutFormFillRegistry.workflowScripts.filter(
    (entry) => entry.script !== "test:form-fill:native",
  );
  withoutFormFillRegistry.manualScripts.push({
    script: "test:form-fill:native",
    reason: "temporarily unhooked in fixture",
  });
  const withoutFormFillWorkflows = readWorkflows().replaceAll(
    "npm run test:form-fill:native",
    "echo skipped",
  );
  assert.throws(
    () =>
      validateRegistry({
        registry: withoutFormFillRegistry,
        workflows: withoutFormFillWorkflows,
      }),
    /Swift package targets never run in CI: \["native\/cua-s1-forms:AidenCuaS1FormsCoreTests"\]/u,
  );

  // Leaving a wired Swift target in manualSwiftTargets fails closed as stale.
  const staleSwiftRegistry = structuredClone(readRegistry());
  staleSwiftRegistry.manualSwiftTargets = [
    {
      target: "native/cua-s1-forms:AidenCuaS1FormsCoreTests",
      reason: "already runs via test:form-fill:native",
    },
  ];
  assert.throws(
    () => validateRegistry({ registry: staleSwiftRegistry }),
    /Manual Swift target allowlist names targets CI already runs: \["native\/cua-s1-forms:AidenCuaS1FormsCoreTests"\]/u,
  );

  const unknownSwiftRegistry = structuredClone(readRegistry());
  unknownSwiftRegistry.manualSwiftTargets = [
    { target: "native/cua-s1-forms:DeletedTests", reason: "gone" },
  ];
  assert.throws(
    () => validateRegistry({ registry: unknownSwiftRegistry }),
    /Manual Swift target allowlist references an unknown target: native\/cua-s1-forms:DeletedTests/u,
  );
});

test("iOS UI XCTest classes and methods are statically inventoried against -only-testing flags and manualIosUiTests", () => {
  const discoveredIos = discoverIosUiTests();
  assert.deepEqual(discoveredIos.classes, [
    "AidenAgentSliderUITests",
    "AidenBotLifecycleUITests",
    "AidenBotProfileUITests",
    "AidenBotUXUITests",
    "AidenComputerDetailUITests",
    "AidenDockRecentsUITests",
    "AidenInboxPromptsUITests",
    "AidenLiveVoiceUITests",
    "AidenNewChatUITests",
    "AidenSandboxedHTMLUITests",
    "AidenShellUITests",
    "AidenTabSwitchUITests",
    "AidenUsageUITests",
    "AidenWorkspaceDetailRunUITests",
    "AidenWorkspaceHTMLUITests",
    "AidenWorkspacesGitUITests",
  ]);
  const validation = validateRegistry();
  assert.deepEqual(validation.workflowIosUiTests, [
    "AidenAgentSliderUITests/testANewChatStaysOnTheStopItStartedOn",
    "AidenAgentSliderUITests/testAStopChosenOnTheSliderIsTheModelTheTurnRunsOn",
    "AidenAgentSliderUITests/testOtherModelsPutsTheChatOnAModelAndLevelOffTheSlider",
    "AidenAgentSliderUITests/testTheComposersModelChipOpensTheModels",
    "AidenSandboxedHTMLUITests/testATapOnAPreviewLinkAsksFirstAndAScrollNeverDoes",
    "AidenShellUITests/testShellLaunchesForEveryScenario",
    "AidenShellUITests/testUnpairedChatsOffersPairingAndExplainsInvalidManualInput",
    "AidenWorkspaceHTMLUITests/testATruncatedHtmlFileStaysOnSourceWithANote",
    "AidenWorkspaceHTMLUITests/testAnHtmlFileOpensOnPreviewSwitchesToSourceAndAsksBeforeALink",
    "AidenWorkspaceHTMLUITests/testFileWrittenOpensTheFileInAWorkspaceChatOnly",
  ]);
  assert.equal(validation.manualIosUiTests.length, 123);
  assert.ok(discoveredIos.tests.some((testId) => testId.startsWith("AidenBotUXUITests/")));
  assert.ok(validation.manualIosUiTests.some((testId) => testId.startsWith("AidenBotUXUITests/")));

  // Parser ignores non-XCTestCase classes, parameterized helpers, and comments/strings.
  const parsedUi = parseIosUiTestSource(`
    import XCTest
    final class HelperObject {
      func testNotAnXCTestCase() {}
    }
    // final class CommentedUITests: XCTestCase { func testIgnored() {} }
    final class SamplePreviewUITests: XCTestCase {
      let note = "func testInsideString() {}"
      func helperSetUp() {}
      func testParameterized(_ flag: Bool) {}
      @MainActor func testRendersOfflinePreview() async throws {}
    }
    extension SamplePreviewUITests {
      func testSupportsAccessibilityRotor() {}
    }
  `);
  assert.deepEqual(parsedUi, {
    classes: ["SamplePreviewUITests"],
    tests: [
      "SamplePreviewUITests/testRendersOfflinePreview",
      "SamplePreviewUITests/testSupportsAccessibilityRotor",
    ],
  });

  // XCTestCase extensions split across separate Swift files are discovered regardless of file order.
  assert.deepEqual(
    parseIosUiTestSources([
      `
        import XCTest
        extension SplitUITests {
          func testDefinedInEarlierSortedExtensionFile() {}
        }
      `,
      `
        import XCTest
        final class SplitUITests: XCTestCase {
          func testDefinedOnClass() {}
        }
      `,
      `
        import XCTest
        extension SplitUITests {
          func testDefinedInLaterSortedExtensionFile() {}
        }
      `,
    ]),
    {
      classes: ["SplitUITests"],
      tests: [
        "SplitUITests/testDefinedInEarlierSortedExtensionFile",
        "SplitUITests/testDefinedInLaterSortedExtensionFile",
        "SplitUITests/testDefinedOnClass",
      ],
    },
  );

  // Interpolated code with quotes, braces and parentheses does not end the
  // string early, and subclasses of a parsed test class are test classes in any file order.
  assert.deepEqual(
    parseIosUiTestSources([
      `
        import XCTest
        final class LeafUITests: MiddleUITests {
          func testOnLeaf() {}
        }
      `,
      String.raw`
        import XCTest
        class BaseUITests: XCTestCase {
          func testOnBase() { let label = "\(flag ? "}" : ")")"; _ = #"raw \#(count(")")) }"# }
          func testAfterInterpolation() {}
        }
        class MiddleUITests: BaseUITests {
          func testOnMiddle() { let text = """
            \(items.map { "\($0))" }.joined())
            """ }
        }
      `,
    ]),
    {
      classes: ["BaseUITests", "LeafUITests", "MiddleUITests"],
      tests: [
        "BaseUITests/testAfterInterpolation",
        "BaseUITests/testOnBase",
        "LeafUITests/testOnLeaf",
        "MiddleUITests/testOnMiddle",
      ],
    },
  );

  // A test method the parser cannot tie to XCTestCase fails loudly instead of being dropped.
  assert.throws(
    () =>
      parseIosUiTestSource(
        "import XCTest\nfinal class ExternalBaseUITests: SomeSharedBase { func testDropped() {} }\n",
      ),
    /ExternalBaseUITests\.testDropped/u,
  );
  assert.throws(
    () =>
      parseIosUiTestSource(
        "import XCTest\nextension DeclaredElsewhereUITests { func testDropped() {} }\n",
      ),
    /DeclaredElsewhereUITests\.testDropped/u,
  );

  const tempIosRoot = mkdtempSync(path.join(os.tmpdir(), "aiden-ios-ui-split-"));
  try {
    const uiDir = path.join(tempIosRoot, "ios/AidenOnTheGoUITests");
    mkdirSync(uiDir, { recursive: true });
    writeFileSync(
      path.join(uiDir, "ASplitUITests+Extra.swift"),
      "import XCTest\nextension SplitUITests { func testFromSeparateExtensionFile() {} }\n",
    );
    writeFileSync(
      path.join(uiDir, "SplitUITests.swift"),
      "import XCTest\nfinal class SplitUITests: XCTestCase { func testOnPrimaryClass() {} }\n",
    );
    assert.deepEqual(discoverIosUiTests(tempIosRoot), {
      classes: ["SplitUITests"],
      tests: ["SplitUITests/testFromSeparateExtensionFile", "SplitUITests/testOnPrimaryClass"],
    });
  } finally {
    rmSync(tempIosRoot, { recursive: true, force: true });
  }

  // Adding a new UI test class or method without -only-testing or manualIosUiTests fails closed.
  assert.throws(
    () =>
      validateRegistry({
        discoveredIosUi: {
          classes: [...discoveredIos.classes, "AidenNewFeatureUITests"],
          tests: [...discoveredIos.tests, "AidenNewFeatureUITests/testOfflineBanner"],
        },
      }),
    /iOS UI tests on disk never run in CI: \["AidenNewFeatureUITests\/testOfflineBanner"\]/u,
  );

  // Removing -only-testing from only one of jobs.ios / jobs.ios-27 fails closed on parity mismatch.
  const mismatchedIosWorkflows = readWorkflows().replace(
    "-only-testing:AidenOnTheGoUITests/AidenWorkspaceHTMLUITests",
    "-only-testing:AidenOnTheGoUITests/AidenSandboxedHTMLUITests",
  );
  assert.throws(
    () => validateRegistry({ workflows: mismatchedIosWorkflows }),
    /Workflow jobs "ios" and "ios-27" must run identical iOS UI -only-testing targets/u,
  );

  // Disabling the iOS UI test step, marking it with dynamic continue-on-error, or gating xcodebuild behind `false &&` fails closed.
  for (const iosStepGuard of [
    "if: false",
    "continue-on-error: ${{ github.event_name }}",
    "continue-on-error: ${{ vars.ALLOW_FAIL }}",
  ]) {
    const disabledIosStepWorkflows = readWorkflows().replace(
      "      - name: Run Aiden On The Go shell UI smoke tests on the simulator\n        shell: bash",
      `      - name: Run Aiden On The Go shell UI smoke tests on the simulator\n        ${iosStepGuard}\n        shell: bash`,
    );
    assert.throws(
      () => validateRegistry({ workflows: disabledIosStepWorkflows }),
      /Workflow jobs "ios" and "ios-27" must run identical iOS UI -only-testing targets/u,
    );
  }

  // Making the blocking jobs.ios job itself continue-on-error fails closed, while statically false continue-on-error stays accepted.
  const nonBlockingIosJobWorkflows = readWorkflows().replace(
    "  ios:\n    name: iOS build and simulator tests",
    "  ios:\n    name: iOS build and simulator tests\n    continue-on-error: ${{ inputs.allow_fail }}",
  );
  assert.throws(
    () => validateRegistry({ workflows: nonBlockingIosJobWorkflows }),
    /Workflow jobs "ios" and "ios-27" must run identical iOS UI -only-testing targets/u,
  );

  const blockingIosStepWorkflows = readWorkflows().replace(
    "      - name: Run Aiden On The Go shell UI smoke tests on the simulator\n        shell: bash",
    "      - name: Run Aiden On The Go shell UI smoke tests on the simulator\n        continue-on-error: ${{ false }}\n        shell: bash",
  );
  assert.doesNotThrow(() => validateRegistry({ workflows: blockingIosStepWorkflows }));

  const conditionalIosRunWorkflows = readWorkflows().replace(
    /(phase="ios \/ test \(shell UI\)"[\s\S]*?\n {10})xcodebuild test-without-building/u,
    "$1false && xcodebuild test-without-building",
  );
  assert.throws(
    () => validateRegistry({ workflows: conditionalIosRunWorkflows }),
    /Workflow jobs "ios" and "ios-27" must run identical iOS UI -only-testing targets/u,
  );

  // Removing -only-testing for AidenWorkspaceHTMLUITests from both iOS jobs fails closed as unrun.
  const withoutHtmlWorkflows = readWorkflows().replaceAll(
    "-only-testing:AidenOnTheGoUITests/AidenWorkspaceHTMLUITests",
    "-only-testing:AidenOnTheGoUITests/AidenSandboxedHTMLUITests",
  );
  assert.throws(
    () => validateRegistry({ workflows: withoutHtmlWorkflows }),
    /iOS UI tests on disk never run in CI: \["AidenWorkspaceHTMLUITests\/testATruncatedHtmlFileStaysOnSourceWithANote"/u,
  );

  // Leaving a CI-wired class or method in manualIosUiTests fails closed as stale.
  const staleClassRegistry = structuredClone(readRegistry());
  staleClassRegistry.manualIosUiTests.push({
    test: "AidenWorkspaceHTMLUITests",
    reason: "already runs in jobs.ios",
  });
  assert.throws(
    () => validateRegistry({ registry: staleClassRegistry }),
    /Manual iOS UI test allowlist names tests CI already runs: \["AidenWorkspaceHTMLUITests"\]/u,
  );

  const staleMethodRegistry = structuredClone(readRegistry());
  staleMethodRegistry.manualIosUiTests.push({
    test: "AidenShellUITests/testShellLaunchesForEveryScenario",
    reason: "already runs as shell smoke",
  });
  assert.throws(
    () => validateRegistry({ registry: staleMethodRegistry }),
    /Manual iOS UI test allowlist names tests CI already runs: \["AidenShellUITests\/testShellLaunchesForEveryScenario"\]/u,
  );

  const missingIosRegistry = structuredClone(readRegistry());
  missingIosRegistry.manualIosUiTests.push({
    test: "AidenShellUITests/testDeletedScenario",
    reason: "deleted",
  });
  assert.throws(
    () => validateRegistry({ registry: missingIosRegistry }),
    /Manual iOS UI test allowlist references a missing test method: AidenShellUITests\/testDeletedScenario/u,
  );
});

test("CLI test files and server-bundle packaging workflows fail closed when CLI tests are omitted or keyed", () => {
  const discoveredCli = discoverCliTestFiles();
  assert.equal(discoveredCli.length, 16);
  assert.ok(discoveredCli.includes("packages/cli/tests/bundle.test.mjs"));
  assert.ok(discoveredCli.every((file) => !file.includes("/fixtures/")));

  // New CLI test file on disk omitted from packages/cli/package.json scripts.test fails closed.
  assert.throws(
    () =>
      validateRegistry({
        discoveredCliFiles: [...discoveredCli, "packages/cli/tests/unwired-route.test.mjs"],
      }),
    /CLI test files on disk never run in packages\/cli test script: \["packages\/cli\/tests\/unwired-route\.test\.mjs"\]/u,
  );

  // Referencing a deleted test file in packages/cli/package.json fails closed.
  const brokenCliManifest = structuredClone(readCliPackageManifest());
  brokenCliManifest.scripts.test += " tests/deleted.test.mjs";
  assert.throws(
    () => validateRegistry({ cliManifest: brokenCliManifest }),
    /packages\/cli test script references a missing or unsupported test file: tests\/deleted\.test\.mjs/u,
  );

  // Any workflow that packs ./packages/cli without running keyless CLI tests before cli:dist fails closed.
  const withoutCliTestsWorkflow = readWorkflows().replace(
    "      - name: Build and test the keyless server bundle\n        run: |\n          npm run cli:build\n          npm --prefix packages/cli test\n\n",
    "",
  );
  assert.throws(
    () => validateRegistry({ workflows: withoutCliTestsWorkflow }),
    /Workflow "Build keyed server bundle" job "bundle" packs packages\/cli without building a keyless bundle and running CLI tests before cli:dist and npm pack/u,
  );

  // Running CLI tests with AIDEN_POSTHOG_PROJECT_KEY set fails closed because bundle/analytics tests require keyless builds.
  const keyedCliTestsWorkflow = readWorkflows().replace(
    "      - name: Build and test the keyless server bundle\n        run: |",
    "      - name: Build and test the keyless server bundle\n        env:\n          AIDEN_POSTHOG_PROJECT_KEY: ${{ secrets.AIDEN_POSTHOG_PROJECT_KEY }}\n        run: |",
  );
  assert.throws(
    () => validateRegistry({ workflows: keyedCliTestsWorkflow }),
    /must run CLI tests without AIDEN_POSTHOG_PROJECT_KEY before packing packages\/cli/u,
  );

  // Running CLI tests only after cli:dist fails closed.
  const lateCliTestsWorkflow = readWorkflows()
    .replace(
      "      - name: Build and test the keyless server bundle\n        run: |\n          npm run cli:build\n          npm --prefix packages/cli test\n\n",
      "",
    )
    .replace(
      "      - name: Pack the server\n",
      "      - name: Test too late\n        run: |\n          npm run cli:build\n          npm --prefix packages/cli test\n\n      - name: Pack the server\n",
    );
  assert.throws(
    () => validateRegistry({ workflows: lateCliTestsWorkflow }),
    /packs packages\/cli without building a keyless bundle and running CLI tests before cli:dist and npm pack/u,
  );

  // Shell comments, echo commands, conditional/fallback/pipeline/dead-code branches,
  // and statically skipped Actions steps cannot spoof the keyless CLI build/test gate.
  for (const spoofedRun of [
    "          # npm run cli:build\n          # npm --prefix packages/cli test",
    "          echo npm run cli:build\n          echo npm --prefix packages/cli test",
    "          npm run cli:build\n          true || npm --prefix packages/cli test",
    "          npm run cli:build\n          npm --prefix packages/cli test || true",
    "          false && npm run cli:build\n          false && npm --prefix packages/cli test\n          true",
    "          npm run cli:build\n          false && npm --prefix packages/cli test\n          true",
    "          false && npm run cli:build\n          npm --prefix packages/cli test",
    "          npm run cli:build\n          exit 0\n          npm --prefix packages/cli test",
    "          npm run cli:build\n          set +e\n          npm --prefix packages/cli test",
  ]) {
    const spoofedCliWorkflow = readWorkflows().replace(
      "          npm run cli:build\n          npm --prefix packages/cli test",
      spoofedRun,
    );
    assert.throws(
      () => validateRegistry({ workflows: spoofedCliWorkflow }),
      /packs packages\/cli without building a keyless bundle and running CLI tests before cli:dist and npm pack/u,
    );
  }

  for (const skippedStepGuard of [
    "if: false",
    'if: "false"',
    "if: ${{ false }}",
    "if: ${{ false && github.ref == 'refs/heads/main' }}",
    "if: failure()",
    "continue-on-error: true",
    "continue-on-error: ${{ github.event_name }}",
    "continue-on-error: ${{ inputs.x }}",
    "continue-on-error: ${{ vars.ALLOW_FAIL }}",
  ]) {
    const skippedCliStepWorkflow = readWorkflows().replace(
      "      - name: Build and test the keyless server bundle\n        run: |",
      `      - name: Build and test the keyless server bundle\n        ${skippedStepGuard}\n        run: |`,
    );
    assert.throws(
      () => validateRegistry({ workflows: skippedCliStepWorkflow }),
      /packs packages\/cli without building a keyless bundle and running CLI tests before cli:dist and npm pack/u,
    );
  }

  for (const blockingGuard of ["continue-on-error: false", "continue-on-error: ${{ false }}"]) {
    const blockingCliStepWorkflow = readWorkflows().replace(
      "      - name: Build and test the keyless server bundle\n        run: |",
      `      - name: Build and test the keyless server bundle\n        ${blockingGuard}\n        run: |`,
    );
    assert.doesNotThrow(() => validateRegistry({ workflows: blockingCliStepWorkflow }));
  }

  for (const nonBlockingJobGuard of [
    "continue-on-error: true",
    'continue-on-error: "true"',
    "continue-on-error: ${{ true }}",
    "continue-on-error: ${{ github.event_name }}",
    "continue-on-error: ${{ inputs.x }}",
    "continue-on-error: ${{ vars.ALLOW_FAIL }}",
    "continue-on-error: ${{ false || vars.ALLOW_FAIL }}",
    "continue-on-error: ${{ failure() }}",
    "continue-on-error: null",
  ]) {
    const nonBlockingCliJobWorkflow = readWorkflows().replace(
      "  bundle:\n    name: Keyed server bundle (${{ matrix.platform }})",
      `  bundle:\n    name: Keyed server bundle (\${{ matrix.platform }})\n    ${nonBlockingJobGuard}`,
    );
    assert.throws(
      () => validateRegistry({ workflows: nonBlockingCliJobWorkflow }),
      /Workflow "Build keyed server bundle" job "bundle" packs packages\/cli with non-blocking continue-on-error enabled/u,
    );
  }

  for (const blockingJobGuard of [
    "continue-on-error: false",
    'continue-on-error: "false"',
    "continue-on-error: ${{ false }}",
    "continue-on-error: ${{ !true }}",
    "continue-on-error: ${{ false && vars.ALLOW_FAIL }}",
  ]) {
    const blockingCliJobWorkflow = readWorkflows().replace(
      "  bundle:\n    name: Keyed server bundle (${{ matrix.platform }})",
      `  bundle:\n    name: Keyed server bundle (\${{ matrix.platform }})\n    ${blockingJobGuard}`,
    );
    assert.doesNotThrow(() => validateRegistry({ workflows: blockingCliJobWorkflow }));
  }
});

test("root package.json test:* scripts and build:native fail closed when unwired or left in manualScripts", () => {
  const validation = validateRegistry();
  assert.ok(!validation.manualScripts.includes("test:subagent-worker-smoke"));
  assert.ok(!validation.manualScripts.includes("test:subagent-worker-smoke:run"));

  // Adding a new unwired root test:* script fails closed.
  const unwiredManifest = structuredClone(readPackageManifest());
  unwiredManifest.scripts["test:forgotten-smoke"] = "node scripts/run-forgotten-smoke.mjs";
  assert.throws(
    () => validateRegistry({ packageManifest: unwiredManifest }),
    /Package scripts never run in CI: \["test:forgotten-smoke"\]/u,
  );

  // Leaving a serial, workflow-invoked, or covered-alias script in manualScripts fails closed as stale.
  for (const staleScript of [
    "test:devices",
    "test:subagent-worker-smoke:run",
    "test:subagent-worker-smoke",
    "test:coverage",
  ]) {
    const staleRegistry = structuredClone(readRegistry());
    staleRegistry.manualScripts.push({
      script: staleScript,
      reason: "stale allowlist entry",
    });
    assert.throws(
      () => validateRegistry({ registry: staleRegistry }),
      new RegExp(
        `Manual script allowlist names scripts CI already runs: \\["${staleScript}"\\]`,
        "u",
      ),
    );
  }

  // Referencing a deleted script in manualScripts fails closed.
  const missingManualScript = structuredClone(readRegistry());
  missingManualScript.manualScripts.push({
    script: "test:deleted-packaged-check",
    reason: "removed",
  });
  assert.throws(
    () => validateRegistry({ registry: missingManualScript }),
    /Manual script allowlist references a missing or unsupported package script: test:deleted-packaged-check/u,
  );
});

test("standalone *-smoke.* scripts are discovered and fail closed when unwired", () => {
  const discoveredSmoke = discoverSmokeScripts();
  assert.ok(discoveredSmoke.includes("scripts/workflow-script-worker-smoke.mjs"));
  assert.ok(discoveredSmoke.includes("scripts/run-foreground-file-tools-smoke.mjs"));
  assert.ok(!discoveredSmoke.some((file) => file.includes("/fixtures/")));

  assert.throws(
    () =>
      validateRegistry({
        discoveredSmokeScripts: [...discoveredSmoke, "scripts/example-smoke.mjs"],
      }),
    /never run in CI: \["scripts\/example-smoke\.mjs"\]/u,
  );
});

test("workflowScripts require verified platforms and areas matching parsed workflows", () => {
  const missingPlatforms = structuredClone(readRegistry());
  delete missingPlatforms.workflowScripts[0].platforms;
  assert.throws(
    () => validateRegistry({ registry: missingPlatforms }),
    /must declare non-empty platforms/u,
  );

  const wrongPlatforms = structuredClone(readRegistry());
  const linuxNative = wrongPlatforms.workflowScripts.find(
    (entry) => entry.script === "test:linux-native",
  );
  linuxNative.platforms = ["darwin", "linux"];
  assert.throws(() => validateRegistry({ registry: wrongPlatforms }), /platforms mismatch/u);

  const wrongAreas = structuredClone(readRegistry());
  const catalogEntry = wrongAreas.workflowScripts.find(
    (entry) => entry.script === "test:model-catalog",
  );
  catalogEntry.areas = ["desktop"];
  assert.throws(() => validateRegistry({ registry: wrongAreas }), /areas mismatch/u);

  const unknownArea = structuredClone(readRegistry());
  const diagnosticsEntry = unknownArea.workflowScripts.find(
    (entry) => entry.script === "test:diagnostics",
  );
  diagnosticsEntry.areas = ["always"];
  assert.throws(
    () => validateRegistry({ registry: unknownArea }),
    /Workflow script test:diagnostics declares invalid area: "always"/u,
  );

  assert.equal(runnerLabelToPlatform("xcode-27"), "darwin");
  assert.equal(runnerLabelToPlatform("macos-26"), "darwin");
  assert.equal(runnerLabelToPlatform("ubuntu-24.04"), "linux");
  assert.equal(runnerLabelToPlatform("ubuntu-24.04-arm"), "linux");
  assert.equal(runnerLabelToPlatform("windows-latest"), null);
  assert.equal(runnerLabelToPlatform("blacksmith-6vcpu-macos-26"), "darwin");
  assert.equal(runnerLabelToPlatform("blacksmith-8vcpu-ubuntu-2404"), "linux");
  assert.equal(runnerLabelToPlatform("blacksmith-4vcpu-ubuntu-2404-arm"), "linux");
  assert.equal(runnerLabelToPlatform("blacksmith-4vcpu-windows-2025"), null);
  assert.equal(runnerLabelToPlatform("depot-macos-26"), "darwin");
  assert.equal(runnerLabelToPlatform("depot-ubuntu-24.04-8"), "linux");
  assert.equal(runnerLabelToPlatform("depot-ubuntu-24.04-arm-4"), "linux");
  assert.equal(runnerLabelToPlatform("depot-windows-2025"), null);
  assert.equal(runnerLabelToPlatform("namespace-profile-macos-26"), "darwin");
  assert.equal(runnerLabelToPlatform("namespace-profile-xcode-27"), "darwin");
  assert.equal(runnerLabelToPlatform("namespace-profile-linux-x64"), "linux");
  assert.equal(runnerLabelToPlatform("namespace-profile-android-kvm"), "linux");
  assert.equal(runnerLabelToPlatform("nscloud-macos-26-arm64-6x14"), "darwin");
  assert.equal(runnerLabelToPlatform("nscloud-ubuntu-24.04-amd64-8x16"), "linux");
  assert.equal(runnerLabelToPlatform("warp-macos-26-arm64-6x"), "darwin");
  assert.equal(runnerLabelToPlatform("warp-ubuntu-2404-x64-4x"), "linux");
  assert.equal(runnerLabelToPlatform("warp-windows-2025-x64-4x"), null);
});

test("darwinDivergentUnitAllowlist entries are validated and fail closed when unknown or stale", () => {
  const registry = structuredClone(readRegistry());
  assert.deepEqual(registry.darwinDivergentUnitAllowlist, []);

  const allowed = structuredClone(readRegistry());
  const macosLane = allowed.lanes.find((lane) => lane.name === "macos");
  const coreGitLane = allowed.lanes.find((lane) => lane.name === "core-git");
  macosLane.files = macosLane.files.filter(
    (file) => file !== "main/services/download-quarantine.test.ts",
  );
  coreGitLane.files.push("main/services/download-quarantine.test.ts");
  allowed.darwinDivergentUnitAllowlist.push({
    file: "main/services/download-quarantine.test.ts",
    reason: "both-platform assertions stay in core-git",
  });
  assert.deepEqual(validateRegistry({ registry: allowed }).darwinDivergentUnitAllowlist, [
    "main/services/download-quarantine.test.ts",
  ]);

  const missingReason = structuredClone(allowed);
  missingReason.darwinDivergentUnitAllowlist[0].reason = " ";
  assert.throws(
    () => validateRegistry({ registry: missingReason }),
    /Every darwinDivergentUnitAllowlist entry needs a file and reason/u,
  );

  const duplicate = structuredClone(allowed);
  duplicate.darwinDivergentUnitAllowlist.push({
    file: "main/services/download-quarantine.test.ts",
    reason: "duplicate",
  });
  assert.throws(
    () => validateRegistry({ registry: duplicate }),
    /Duplicate darwinDivergentUnitAllowlist entry: main\/services\/download-quarantine\.test\.ts/u,
  );

  const unknown = structuredClone(readRegistry());
  unknown.darwinDivergentUnitAllowlist.push({
    file: "main/services/deleted.test.ts",
    reason: "gone",
  });
  assert.throws(
    () => validateRegistry({ registry: unknown }),
    /darwinDivergentUnitAllowlist references a missing or unsupported test file: main\/services\/deleted\.test\.ts/u,
  );

  const notInNonMacLane = structuredClone(readRegistry());
  notInNonMacLane.darwinDivergentUnitAllowlist.push({
    file: "main/services/download-quarantine.test.ts",
    reason: "already in macos",
  });
  assert.throws(
    () => validateRegistry({ registry: notInNonMacLane }),
    /not assigned to a non-macos unit lane: main\/services\/download-quarantine\.test\.ts/u,
  );

  const notDivergent = structuredClone(readRegistry());
  notDivergent.darwinDivergentUnitAllowlist.push({
    file: "main/services/design-canvas/design-md/watcher.test.ts",
    reason: "no longer divergent",
  });
  assert.throws(
    () => validateRegistry({ registry: notDivergent }),
    /names a file that is not Darwin-divergent: main\/services\/design-canvas\/design-md\/watcher\.test\.ts/u,
  );
});

test("macOS-lane files with Linux-only branches must remain covered on Linux", () => {
  assert.doesNotThrow(() => validateRegistry());
  assert.throws(
    () =>
      validateRegistry({
        readFile: (relativePath) =>
          relativePath === "main/services/download-quarantine.test.ts"
            ? 'import test from "node:test";\ntest("linux", () => { if (process.platform === "linux") { assert.ok(true); } });\n'
            : undefined,
      }),
    /macos-lane test files with Linux-only branches must also run on Linux via a linux-platform workflowScript or split the platform cases: \["main\/services\/download-quarantine\.test\.ts"\]/u,
  );
  assert.doesNotThrow(() =>
    validateRegistry({
      readFile: (relativePath) =>
        relativePath === "main/services/subagents/subagent-run-store-io.test.ts"
          ? 'import test from "node:test";\ntest("linux", () => { if (process.platform === "linux") { assert.ok(true); } });\n'
          : undefined,
    }),
  );
});

test("non-macos unit lanes reject Darwin-divergent unit tests and Linux-only workflow tests require linuxOnlyTestFiles without darwin branches", () => {
  const misplacedRegistry = structuredClone(readRegistry());
  const macosLane = misplacedRegistry.lanes.find((lane) => lane.name === "macos");
  const coreGitLane = misplacedRegistry.lanes.find((lane) => lane.name === "core-git");
  macosLane.files = macosLane.files.filter(
    (file) => file !== "main/services/download-quarantine.test.ts",
  );
  coreGitLane.files.push("main/services/download-quarantine.test.ts");
  assert.throws(
    () => validateRegistry({ registry: misplacedRegistry }),
    /Darwin-divergent unit test files must belong to the "macos" lane: \["core-git:main\/services\/download-quarantine\.test\.ts"\]/u,
  );

  const missingLinuxOnly = structuredClone(readRegistry());
  missingLinuxOnly.linuxOnlyTestFiles = missingLinuxOnly.linuxOnlyTestFiles.filter(
    (entry) => entry.file !== "scripts/verify-linux-package.test.mjs",
  );
  assert.throws(
    () => validateRegistry({ registry: missingLinuxOnly }),
    /covered only by Linux-gated workflowScripts.*scripts\/verify-linux-package\.test\.mjs/u,
  );

  const staleLinuxOnly = structuredClone(readRegistry());
  staleLinuxOnly.linuxOnlyTestFiles.push({
    file: "renderer/components/window-controls.test.tsx",
    reason: "stale now that window-controls runs in test:serial",
  });
  assert.throws(
    () => validateRegistry({ registry: staleLinuxOnly }),
    /no longer Linux-only workflow tests.*renderer\/components\/window-controls\.test\.tsx/u,
  );

  assert.throws(
    () =>
      validateRegistry({
        readFile: (relativePath) =>
          relativePath === "scripts/verify-linux-package.test.mjs"
            ? 'if (process.platform === "darwin") { assert.ok(true); }\n'
            : undefined,
      }),
    /Linux-only workflow test files branch on darwin.*scripts\/verify-linux-package\.test\.mjs/u,
  );
});

test("the CI selection scripts import without node_modules, as the pre-npm-ci change-detection job runs them", () => {
  const scriptsDir = path.dirname(fileURLToPath(import.meta.url));
  const sandbox = mkdtempSync(path.join(os.tmpdir(), "aiden-ci-registry-no-deps-"));
  try {
    const sandboxScripts = path.join(sandbox, "scripts");
    mkdirSync(sandboxScripts);
    for (const name of readdirSync(scriptsDir)) {
      if (name.endsWith(".mjs") || name.endsWith(".json")) {
        cpSync(path.join(scriptsDir, name), path.join(sandboxScripts, name));
      }
    }
    const result = spawnSync(
      process.execPath,
      [
        "--input-type=module",
        "-e",
        'const m = await import("./scripts/ci-test-registry.mjs"); m.readRegistry(); await import("./scripts/ci-changes.mjs");',
      ],
      { cwd: sandbox, encoding: "utf8" },
    );
    assert.equal(result.status, 0, result.stderr);
  } finally {
    rmSync(sandbox, { recursive: true, force: true });
  }
});
