import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { copyFile, mkdir, mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { describe, test as rawTest } from "node:test";
import { URL } from "node:url";
import ts from "typescript";
import { parse } from "yaml";
import { execFile, spawnSync } from "node:child_process";
import process from "node:process";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { AREA_NAMES, readRoutingManifest } from "./ci-changes.mjs";
import { discoverSpecs } from "./ci-e2e-shards.mjs";
import {
  isDarwinDivergentE2ESpec,
  isDarwinDivergentUnitTest,
  isSupplementalUnitTest,
  listSourceFiles,
  readE2ESpecMap,
  selectRelatedUnitFiles,
  unitTestHasDarwinPlatformBranch,
  unitTestHasLinuxPlatformBranch,
} from "./ci-related-tests.mjs";
import { PLAN_DECISIONS, REQUIRED_JOB_RULES } from "./ci-required.mjs";
import {
  PROJECT_ROOT,
  readPackageManifest,
  readRegistry,
  validateRegistry,
} from "./ci-test-registry.mjs";
import { REQUIRED_HELPERS } from "./verify-linux-package.mjs";
import { assertOpencodePtyArtifactManifest } from "./opencode-pty-pins.mjs";

const execFileAsync = promisify(execFile);
const policyTests = [];
function test(name, ...rest) {
  policyTests.push([name, ...rest]);
}

const repoRoot = fileURLToPath(new URL("..", import.meta.url));
const packageJsonUrl = new URL("../package.json", import.meta.url);
const workflowsDirUrl = new URL("../.github/workflows/", import.meta.url);
const workflowUrl = new URL("../.github/workflows/ci.yml", import.meta.url);
const releaseWorkflowUrl = new URL("../.github/workflows/release.yml", import.meta.url);
const linuxInstallersWorkflowUrl = new URL(
  "../.github/workflows/linux-installers.yml",
  import.meta.url,
);
const serverBundleWorkflowUrl = new URL("../.github/workflows/server-bundle.yml", import.meta.url);
const iosXcode27WorkflowUrl = new URL(
  "../.github/workflows/ios-xcode27-nightly.yml",
  import.meta.url,
);
const pullfrogWorkflowUrl = new URL("../.github/workflows/pullfrog.yml", import.meta.url);

const CI_CHECKED_TSCONFIGS = [
  "tsconfig.json",
  "scripts/tsconfig.json",
  "tests/e2e/tsconfig.json",
  "packages/cli/tsconfig.json",
  "website/tsconfig.json",
];
const LOCAL_SPLIT_TSCONFIGS = ["tsconfig.main.json", "tsconfig.renderer.json"];
const TRACKED_TYPESCRIPT_PATH = /\.(?:tsx?|[cm]ts)$/u;
const STANDALONE_FIXTURE_AND_TEMPLATE_TS_PREFIXES = [
  // Bundled Vite + React design-app starter copied into user workspaces (uses its own JSX runtime and Vite env).
  "resources/design-app-template/",
  // Standalone Vite / Next.js / route-discovery fixture apps used by tests (import fixture-local or board-shimmed packages).
  "tests/fixtures/",
];

function collectCoveredTypeScriptFiles(rootDir, configPaths = CI_CHECKED_TSCONFIGS) {
  const covered = new Set();
  for (const relativeConfig of configPaths) {
    const configPath = path.resolve(rootDir, relativeConfig);
    const readResult = ts.readConfigFile(configPath, ts.sys.readFile);
    assert.equal(
      readResult.error,
      undefined,
      `Failed to read ${relativeConfig}: ${readResult.error && ts.flattenDiagnosticMessageText(readResult.error.messageText, "\n")}`,
    );
    const parsed = ts.parseJsonConfigFileContent(
      readResult.config,
      ts.sys,
      path.dirname(configPath),
      undefined,
      configPath,
    );
    assert.deepEqual(
      parsed.errors.map((diagnostic) =>
        ts.flattenDiagnosticMessageText(diagnostic.messageText, "\n"),
      ),
      [],
      `Invalid tsconfig ${relativeConfig}`,
    );
    for (const filePath of parsed.fileNames) {
      const relativeFile = path.relative(rootDir, path.resolve(filePath)).split(path.sep).join("/");
      covered.add(relativeFile);
    }
  }
  return covered;
}

function assertAllTrackedTypeScriptFilesCovered(
  rootDir,
  trackedPaths,
  configPaths = CI_CHECKED_TSCONFIGS,
) {
  const covered = collectCoveredTypeScriptFiles(rootDir, configPaths);
  const uncovered = trackedPaths
    .filter((filePath) => TRACKED_TYPESCRIPT_PATH.test(filePath))
    .filter(
      (filePath) =>
        !STANDALONE_FIXTURE_AND_TEMPLATE_TS_PREFIXES.some((prefix) => filePath.startsWith(prefix)),
    )
    .filter((filePath) => !covered.has(filePath));
  assert.deepEqual(
    uncovered,
    [],
    `Git-tracked TypeScript files are missing from CI-checked tsconfig.json projects:\n${uncovered.join("\n")}`,
  );
}

function workflowStep(workflow, name) {
  const marker = `      - name: ${name}`;
  const start = workflow.indexOf(marker);
  assert.notEqual(start, -1, `Missing workflow step: ${name}`);
  const next = workflow.indexOf("\n      - name:", start + marker.length);
  return workflow.slice(start, next === -1 ? workflow.length : next);
}

test("CI assigns platform work conservatively and exposes one complete required result", async () => {
  const workflow = await readFile(workflowUrl, "utf8");
  const parsed = parse(workflow);
  const { jobs } = parsed;
  assert.ok(
    Object.prototype.hasOwnProperty.call(parsed.on, "merge_group"),
    "CI workflow must trigger on merge_group",
  );
  assert.deepEqual(jobs.required.needs.toSorted(), Object.keys(REQUIRED_JOB_RULES).toSorted());
  assert.equal(jobs.required.name, "CI required");
  assert.equal(jobs.required.if, "${{ always() && !cancelled() }}");
  const gate = jobs.required.steps.find((step) => step.run === "node scripts/ci-required.mjs");
  assert.equal(gate.env.CI_NEEDS_JSON, "${{ toJSON(needs) }}");
  assert.equal(gate.env.CI_CHANGES_JSON, "${{ toJSON(needs.changes.outputs) }}");
  assert.equal(gate.env.CI_EVENT_NAME, "${{ github.event_name }}");
  assert.equal(jobs["stitchbot-gate"]?.environment, "stitchbot-ci");
  assert.equal(
    jobs["stitchbot-gate"]?.if,
    "${{ github.event_name == 'pull_request' && (github.event.pull_request.user.login == 'google-labs-stitch[bot]' || startsWith(github.head_ref, 'stitch/')) }}",
  );
  // GitHub Actions treats implicit success() as false whenever any transitive
  // ancestor job is skipped. Because stitchbot-gate is skipped on non-StitchBot
  // runs, every job downstream of stitchbot-gate must declare an explicit
  // status check function (always() or !failure() && !cancelled()).
  const hasExplicitStatusCheck = (expr) =>
    /\b(?:always|failure|cancelled)\(\)/u.test(String(expr ?? ""));
  for (const [name, job] of Object.entries(jobs)) {
    if (name === "stitchbot-gate") continue;
    assert.ok(
      hasExplicitStatusCheck(job.if),
      `ci.yml job '${name}' must include an explicit status check function in 'if' so skipping stitchbot-gate does not skip downstream jobs`,
    );
  }
  for (const [name, rule] of Object.entries(REQUIRED_JOB_RULES)) {
    assert.ok(jobs[name], name);
    if (rule.areas) {
      // Every area that can select a job must appear in its run condition, so
      // the aggregate never treats a selected job's skip as intentional.
      assert.ok([jobs[name].needs].flat().includes("changes"), name);
      const condition = rule.areas
        .map((area) => `needs.changes.outputs.${area} == 'true'`)
        .join(" || ");
      const wrappedCondition = rule.areas.length > 1 ? `(${condition})` : condition;
      assert.equal(
        jobs[name].if,
        `\${{ !failure() && !cancelled() && ${wrappedCondition} }}`,
        name,
      );
    } else if (rule.events) {
      assert.deepEqual([jobs[name].needs].flat(), ["stitchbot-gate"], name);
      const condition = rule.events
        .map((eventName) => `github.event_name == '${eventName}'`)
        .join(" || ");
      assert.equal(
        jobs[name].if,
        `\${{ always() && !cancelled() && (needs.stitchbot-gate.result == 'success' || needs.stitchbot-gate.result == 'skipped') && ${condition} }}`,
        name,
      );
    } else {
      assert.deepEqual([jobs[name].needs].flat(), ["stitchbot-gate"], name);
      assert.equal(
        jobs[name].if,
        "${{ always() && !cancelled() && (needs.stitchbot-gate.result == 'success' || needs.stitchbot-gate.result == 'skipped') }}",
        name,
      );
    }
  }
  const filter = jobs.changes.steps.find((step) => step.id === "filter");
  const selection = jobs.changes.steps.find((step) => step.id === "selection");
  assert.equal(filter.run, "node scripts/ci-changes.mjs");
  for (const step of [filter, selection]) {
    assert.equal(
      step.env.BASE_SHA,
      "${{ github.event.pull_request.base.sha || github.event.merge_group.base_sha || github.event.before }}",
      step.id,
    );
    assert.equal(
      step.env.HEAD_SHA,
      "${{ github.event.pull_request.head.sha || github.event.merge_group.head_sha || github.sha }}",
      step.id,
    );
    assert.equal(
      step.env.FORCE_FULL,
      "${{ (github.event_name == 'push' || github.event_name == 'merge_group') && 'true' || 'false' }}",
      step.id,
    );
  }
  assert.equal(jobs.changes.steps[0].with["fetch-depth"], 0);
  assert.equal(jobs.changes.steps[0].with.filter, "blob:none");
  assert.deepEqual(
    Object.keys(jobs.changes.outputs).toSorted(),
    [
      ...AREA_NAMES,
      ...PLAN_DECISIONS,
      "linux-e2e-shards",
      "mac-e2e-shards",
      "selection-artifact",
    ].toSorted(),
  );
  assert.equal(
    jobs.changes.outputs["selection-artifact"],
    "${{ steps.selection.outputs.artifact }}",
  );
  assert.equal(jobs.changes.outputs["mac-e2e"], "${{ steps.selection.outputs.mac_e2e }}");
  assert.equal(
    jobs.changes.outputs["mac-e2e-shards"],
    "${{ steps.selection.outputs.mac_e2e_shards }}",
  );
  assert.equal(
    jobs.changes.outputs["linux-e2e-shards"],
    "${{ steps.selection.outputs.linux_e2e_shards }}",
  );
  // Linux packaging still follows its own area, but the branch ruleset
  // requires its per-arch checks. A skipped matrix job reports under the
  // unexpanded name, so the job always starts and every step carries the gate.
  const linuxGate = "needs.changes.outputs.linux == 'true'";
  assert.equal(jobs.linux.if, "${{ !failure() && !cancelled() }}");
  assert.deepEqual(jobs.linux.needs, ["changes", "linux-build"]);
  for (const step of jobs.linux.steps) {
    if (String(step.if ?? "").includes("failure()")) continue;
    assert.ok(String(step.if ?? "").includes(linuxGate), step.name);
  }
  assert.deepEqual(jobs["linux-rpm"].needs, ["changes", "linux"]);
  assert.equal(jobs["linux-rpm"].if, `\${{ !failure() && !cancelled() && ${linuxGate} }}`);
  assert.deepEqual(jobs["linux-arch"].needs, ["changes", "linux"]);
  assert.equal(jobs["linux-arch"].if, `\${{ !failure() && !cancelled() && ${linuxGate} }}`);
  assert.ok(jobs.catalog.steps.some((step) => step.run === "npm run test:model-catalog"));
});

function workflowJob(workflow, jobId) {
  const match = workflow.match(
    new RegExp(`^ {2}${jobId}:\\n[\\s\\S]*?(?=^ {2}\\S|(?![\\s\\S]))`, "mu"),
  )?.[0];
  assert.ok(match, `Missing workflow job: ${jobId}`);
  return match;
}

function assertPinnedAttestationStep(step, { expectedCondition, expectedSubjects }) {
  assert.match(
    step,
    /^ {8}uses: actions\/attest@1e69f48acb82d1966a394da916b4c1698aa569d6(?: # v4\.2\.2)?$/mu,
  );
  assert.match(step, expectedCondition);
  assert.match(step, /^ {10}create-storage-record: false$/mu);
  assert.match(step, /^ {10}push-to-registry: false$/mu);
  assert.doesNotMatch(
    step,
    /(?:predicate(?:-type|-path)?|sbom-path|subject-digest|subject-checksums):/u,
    "Automatic SLSA provenance must hash the verified files, not accept supplied predicates or digests",
  );
  assert.doesNotMatch(step, /continue-on-error:/u);

  const subjects = step.match(/^ {10}subject-path: \|\n((?: {12}[^\n]+\n)+)/mu)?.[1];
  assert.ok(subjects, "Explicit attestation subjects are required");
  assert.deepEqual(
    subjects
      .trim()
      .split("\n")
      .map((line) => line.trim()),
    expectedSubjects,
  );
}

function assertJobPermissions(jobBlock, expectedPermissions, label) {
  const permissions = jobBlock.match(/^ {4}permissions:\n((?: {6}[^\n]+\n)+)/mu)?.[1];
  assert.ok(permissions, `${label} must declare explicit job permissions`);
  assert.deepEqual(
    permissions
      .trim()
      .split("\n")
      .map((line) => line.trim())
      .sort(),
    expectedPermissions.toSorted(),
  );
}

function assertTopLevelReadOnlyPermissions(workflow, label) {
  const parsed = parse(workflow);
  assert.deepEqual(
    parsed.permissions,
    { contents: "read" },
    `${label} top-level permissions must stay contents: read`,
  );
}

function assertAndroidProvenance(workflow) {
  assertTopLevelReadOnlyPermissions(workflow, "ci.yml");
  const androidVerifyJob = workflowJob(workflow, "android-verify");
  assertJobPermissions(
    androidVerifyJob,
    ["attestations: write", "contents: read", "id-token: write"],
    "Android verify job",
  );

  const sdkSetup = workflowStep(androidVerifyJob, "Set up Android SDK tools");
  assert.match(sdkSetup, /^ {10}packages: platform-tools$/mu);

  const mainPushOnly =
    /^ {8}if: \$\{\{ github\.event_name == 'push' && github\.ref == 'refs\/heads\/main' \}\}$/mu;
  assert.doesNotMatch(workflowStep(androidVerifyJob, "Verify Android"), /:app:assembleDebug/u);

  const assembly = workflowStep(androidVerifyJob, "Assemble installable debug APK");
  assert.match(assembly, mainPushOnly);
  assert.match(assembly, /:app:assembleDebug/u);
  const checksum = workflowStep(androidVerifyJob, "Record APK checksum");
  assert.match(checksum, mainPushOnly);
  assert.match(
    checksum,
    /\(cd app\/build\/outputs\/apk\/debug && sha256sum -- app-debug\.apk > app-debug\.apk\.sha256\)/u,
  );

  const expectedSubjects = [
    "android/app/build/outputs/apk/debug/app-debug.apk",
    "android/app/build/outputs/apk/debug/app-debug.apk.sha256",
  ];
  const attestName = "Attest installable debug APK and checksum";
  const attestation = workflowStep(androidVerifyJob, attestName);
  assertPinnedAttestationStep(attestation, {
    expectedCondition: mainPushOnly,
    expectedSubjects,
  });

  const upload = workflowStep(androidVerifyJob, "Upload installable debug APK");
  assert.match(upload, mainPushOnly);
  assert.match(
    upload,
    /^ {10}name: aiden-on-the-go-debug-apk-\$\{\{ github\.sha \}\}-\$\{\{ github\.run_id \}\}-\$\{\{ github\.run_attempt \}\}$/mu,
  );
  const uploadedPaths = upload.match(/^ {10}path: \|\n((?: {12}[^\n]+\n)+)/mu)?.[1];
  assert.ok(uploadedPaths, "Android upload must list explicit artifact paths");
  assert.deepEqual(
    uploadedPaths
      .trim()
      .split("\n")
      .map((line) => line.trim()),
    expectedSubjects,
  );
  assert.doesNotMatch(upload, /continue-on-error:|always\(\)/u);

  const orderedSteps = [
    "Verify Android",
    "Verify Android release",
    "Assemble installable debug APK",
    "Record APK checksum",
    attestName,
    "Upload installable debug APK",
  ];
  for (let index = 1; index < orderedSteps.length; index += 1) {
    const previous = androidVerifyJob.indexOf(`- name: ${orderedSteps[index - 1]}`);
    const current = androidVerifyJob.indexOf(`- name: ${orderedSteps[index]}`);
    assert.ok(
      previous >= 0 && current > previous,
      `${orderedSteps[index - 1]} must precede ${orderedSteps[index]}`,
    );
  }

  const androidUiJob = workflowJob(workflow, "android-ui");
  assertJobPermissions(androidUiJob, ["contents: read"], "Android UI job");
  const parsedUiJob = parse(workflow).jobs["android-ui"];
  assert.deepEqual(
    parsedUiJob?.strategy?.matrix?.shard,
    [0, 1, 2],
    "android-ui must run 3 parallel Compose UI shards [0, 1, 2]",
  );
  const uiSdkSetup = workflowStep(androidUiJob, "Set up Android SDK tools");
  assert.match(uiSdkSetup, /^ {10}packages: platform-tools$/mu);
  const uiStep = workflowStep(androidUiJob, "Run Android Compose UI tests");
  assert.match(
    uiStep,
    /:app:connectedDebugAndroidTest\b[\s\S]*-Pandroid\.testInstrumentationRunnerArguments\.numShards=3\b/u,
    "android-ui must pass numShards=3 to AndroidJUnitRunner",
  );
  assert.match(
    uiStep,
    /-Pandroid\.testInstrumentationRunnerArguments\.shardIndex=\$\{\{\s*matrix\.shard\s*\}\}/u,
    "android-ui must pass matrix.shard as shardIndex to AndroidJUnitRunner",
  );
}

test("Android keeps validation and publishes attested installable artifacts only on main", async () => {
  assertAndroidProvenance(await readFile(workflowUrl, "utf8"));
});

function stripKotlinComments(source) {
  return source.replace(/\/\*[\s\S]*?\*\//gu, "").replace(/\/\/[^\n]*/gu, "");
}

function extractBraceBlock(source, headerRegex, label) {
  const match = headerRegex.exec(source);
  assert.ok(match, `Missing ${label} block in android/app/build.gradle.kts`);
  const openBrace = match.index + match[0].length - 1;
  let depth = 0;
  for (let index = openBrace; index < source.length; index += 1) {
    const ch = source[index];
    if (ch === "{") depth += 1;
    else if (ch === "}") {
      depth -= 1;
      if (depth === 0) return source.slice(openBrace + 1, index);
    }
  }
  assert.fail(`Unterminated ${label} block in android/app/build.gradle.kts`);
}

const ANDROID_INFORMATIONAL_LINT_CHECKS = [
  "AndroidGradlePluginVersion",
  "GradleDependency",
  "NewerVersionAvailable",
  "OldTargetApi",
];

function assertEffectiveBooleanSetting(block, propertyName, message) {
  const assignments = [
    ...block.matchAll(new RegExp(`\\b${propertyName}\\s*=\\s*([^\\n;]+)`, "gu")),
  ];
  assert.ok(assignments.length > 0, message);
  assert.ok(
    assignments.every((match) => match[1].trim() === "true"),
    message,
  );
}

function extractKotlinPropertyDeclaration(source, propertyName) {
  const declarations = [...source.matchAll(new RegExp(`^val\\s+${propertyName}\\s*=`, "gmu"))];
  assert.equal(
    declarations.length,
    1,
    `android/app/build.gradle.kts must declare exactly one top-level ${propertyName} property`,
  );
  const lines = source.split("\n");
  const startIndex = lines.findIndex((line) =>
    new RegExp(`^val\\s+${propertyName}\\s*=`, "u").test(line),
  );
  assert.ok(startIndex >= 0, `Missing ${propertyName} property declaration`);
  const declarationLines = [lines[startIndex]];
  for (let index = startIndex + 1; index < lines.length; index += 1) {
    const line = lines[index];
    if (line.trim() === "" || !/^\s/u.test(line)) break;
    declarationLines.push(line);
  }
  return declarationLines.join("\n").trim();
}

function assertAndroidFatalWarningGates(gradleSource) {
  const cleaned = stripKotlinComments(gradleSource);
  const androidBlock = extractBraceBlock(cleaned, /\bandroid\s*\{/u, "android");
  const lintBlock = extractBraceBlock(androidBlock, /\blint\s*\{/u, "android.lint");

  assertEffectiveBooleanSetting(
    lintBlock,
    "abortOnError",
    "android/app/build.gradle.kts lint block must set abortOnError = true",
  );
  assertEffectiveBooleanSetting(
    lintBlock,
    "warningsAsErrors",
    "android/app/build.gradle.kts lint block must set warningsAsErrors = true",
  );
  assertEffectiveBooleanSetting(
    lintBlock,
    "checkDependencies",
    "android/app/build.gradle.kts lint block must set checkDependencies = true",
  );
  for (const [forbidden, message] of [
    [
      /\bbaseline\b/u,
      "android/app/build.gradle.kts lint block must not suppress warnings with a baseline file",
    ],
    [
      /\blintConfig\b/u,
      "android/app/build.gradle.kts lint block must not load an external lintConfig",
    ],
    [/\bdisable\b/u, "android/app/build.gradle.kts lint block must not disable lint checks"],
  ]) {
    assert.doesNotMatch(lintBlock, forbidden, message);
  }

  assert.equal(
    [...lintBlock.matchAll(/\binformational\b/gu)].length,
    1,
    "android/app/build.gradle.kts lint block must keep only the pinned informational checks",
  );
  const informationalSet = /\binformational\s*\+=\s*setOf\(([\s\S]*?)\)/u.exec(lintBlock);
  assert.ok(
    informationalSet,
    "android/app/build.gradle.kts lint block must set informational += setOf(...) with the pinned checks",
  );
  assert.equal(
    informationalSet[1].replace(/"[^"]*"/gu, "").replace(/[\s,]/gu, ""),
    "",
    "android/app/build.gradle.kts lint block informational entries must be string literals",
  );
  const informationalIds = [...informationalSet[1].matchAll(/"([^"]+)"/gu)].map(
    (match) => match[1],
  );
  assert.deepEqual(
    informationalIds.toSorted(),
    ANDROID_INFORMATIONAL_LINT_CHECKS.toSorted(),
    "android/app/build.gradle.kts lint block must keep exactly the pinned informational checks",
  );

  const warningsProperty = extractKotlinPropertyDeclaration(cleaned, "aidenAllWarningsAsErrors");
  assert.match(
    warningsProperty,
    /\b(?:findProperty|gradleProperty)\(\s*"aidenAllWarningsAsErrors"\s*\)/u,
    "android/app/build.gradle.kts aidenAllWarningsAsErrors must read the Gradle property",
  );
  assert.match(
    warningsProperty,
    /toBooleanStrictOrNull\(\)/u,
    "android/app/build.gradle.kts aidenAllWarningsAsErrors must accept only true or false",
  );
  assert.match(
    warningsProperty,
    /\?:\s*true\s*$/u,
    "android/app/build.gradle.kts aidenAllWarningsAsErrors must default to true",
  );

  const kotlinBlock = extractBraceBlock(cleaned, /\bkotlin\s*\{/u, "kotlin");
  const compilerOptionsBlock = extractBraceBlock(
    kotlinBlock,
    /\bcompilerOptions\s*\{/u,
    "kotlin.compilerOptions",
  );
  const kotlinWarningAssignments = [
    ...compilerOptionsBlock.matchAll(
      /\ballWarningsAsErrors(?:\.set\(\s*([^)]+)\s*\)|\s*=\s*([^\n;]+))/gu,
    ),
  ];
  assert.ok(
    kotlinWarningAssignments.length > 0 &&
      kotlinWarningAssignments.every(
        (match) => (match[1] ?? match[2]).trim() === "aidenAllWarningsAsErrors",
      ),
    "android/app/build.gradle.kts kotlin.compilerOptions must bind allWarningsAsErrors to the aidenAllWarningsAsErrors property whose default is true",
  );
}

test("Android build enforces fatal Lint and Kotlin compiler warnings without a lint baseline", async () => {
  const workflow = await readFile(workflowUrl, "utf8");
  const androidJob = workflowJob(workflow, "android-verify");
  const verifyStep = workflowStep(androidJob, "Verify Android");
  assert.match(verifyStep, /:app:lintDebug\b/u, "Verify Android step must run :app:lintDebug");
  const releaseStep = workflowStep(androidJob, "Verify Android release");
  assert.match(
    releaseStep,
    /:app:lintRelease\b/u,
    "Verify Android release step must run :app:lintRelease",
  );
  assert.match(
    releaseStep,
    /:app:assembleRelease\b/u,
    "Verify Android release step must run :app:assembleRelease",
  );
  assert.doesNotMatch(
    releaseStep,
    /^ {8}if:/mu,
    "Verify Android release step must run on every Android change",
  );

  const gradleSource = await readFile(
    new URL("../android/app/build.gradle.kts", import.meta.url),
    "utf8",
  );
  assertAndroidFatalWarningGates(gradleSource);

  const replaceOnce = (source, before, after) => {
    assert.ok(source.includes(before), `Expected mutation target ${JSON.stringify(before)}`);
    return source.replace(before, after);
  };
  const kotlinBindingPattern = /\ballWarningsAsErrors(?:\.set\([^)]*\)|\s*=\s*[^\n;]+)/u;
  const kotlinBinding = gradleSource.match(kotlinBindingPattern)?.[0];
  assert.ok(kotlinBinding, "Expected Kotlin allWarningsAsErrors binding");
  const replaceKotlinBinding = (replacement) =>
    gradleSource.replace(kotlinBindingPattern, replacement);

  for (const [label, mutated, pattern] of [
    [
      "disabled abortOnError",
      replaceOnce(gradleSource, "abortOnError = true", "abortOnError = false"),
      /abortOnError = true/u,
    ],
    [
      "overridden abortOnError",
      replaceOnce(
        gradleSource,
        "abortOnError = true",
        "abortOnError = true\n      abortOnError = false",
      ),
      /abortOnError = true/u,
    ],
    [
      "disabled warningsAsErrors",
      replaceOnce(gradleSource, "warningsAsErrors = true", "warningsAsErrors = false"),
      /warningsAsErrors = true/u,
    ],
    [
      "overridden warningsAsErrors",
      replaceOnce(
        gradleSource,
        "warningsAsErrors = true",
        "warningsAsErrors = true\n      warningsAsErrors = false",
      ),
      /warningsAsErrors = true/u,
    ],
    [
      "commented out warningsAsErrors",
      replaceOnce(gradleSource, "warningsAsErrors = true", "// warningsAsErrors = true"),
      /warningsAsErrors = true/u,
    ],
    [
      "disabled checkDependencies",
      replaceOnce(gradleSource, "checkDependencies = true", "checkDependencies = false"),
      /checkDependencies = true/u,
    ],
    [
      "overridden checkDependencies",
      replaceOnce(
        gradleSource,
        "checkDependencies = true",
        "checkDependencies = true\n      checkDependencies = false",
      ),
      /checkDependencies = true/u,
    ],
    [
      "added lint baseline suppression",
      replaceOnce(
        gradleSource,
        "checkDependencies = true",
        'checkDependencies = true\n      baseline = file("lint-baseline.xml")',
      ),
      /baseline/u,
    ],
    [
      "added disabled lint check",
      replaceOnce(
        gradleSource,
        "checkDependencies = true",
        'checkDependencies = true\n      disable += "MissingTranslation"',
      ),
      /disable/u,
    ],
    [
      "replaced informational with disabled lint check",
      replaceOnce(gradleSource, "informational += setOf(", "disable += setOf("),
      /disable/u,
    ],
    [
      "added external lint configuration",
      replaceOnce(
        gradleSource,
        "checkDependencies = true",
        'checkDependencies = true\n      lintConfig = file("lint.xml")',
      ),
      /lintConfig/u,
    ],
    [
      "added extra informational lint check",
      replaceOnce(gradleSource, '"OldTargetApi"', '"OldTargetApi",\n        "MissingTranslation"'),
      /informational/u,
    ],
    [
      "dropped pinned informational lint check",
      replaceOnce(gradleSource, '"OldTargetApi"', '"NewerVersionAvailable"'),
      /informational/u,
    ],
    [
      "added second informational assignment",
      replaceOnce(
        gradleSource,
        "checkDependencies = true",
        'checkDependencies = true\n      informational += setOf("MissingTranslation")',
      ),
      /informational/u,
    ],
    [
      "set Kotlin allWarningsAsErrors default to false",
      replaceOnce(gradleSource, "?: true", "?: false"),
      /aidenAllWarningsAsErrors/u,
    ],
    [
      "hardcoded Kotlin allWarningsAsErrors to true",
      replaceKotlinBinding("allWarningsAsErrors.set(true)"),
      /aidenAllWarningsAsErrors/u,
    ],
    [
      "disabled Kotlin allWarningsAsErrors",
      replaceKotlinBinding("allWarningsAsErrors.set(false)"),
      /aidenAllWarningsAsErrors/u,
    ],
    [
      "overridden Kotlin allWarningsAsErrors via set(false)",
      replaceKotlinBinding(`${kotlinBinding}\n        allWarningsAsErrors.set(false)`),
      /aidenAllWarningsAsErrors/u,
    ],
    [
      "overridden Kotlin allWarningsAsErrors via = false",
      replaceKotlinBinding(`${kotlinBinding}\n        allWarningsAsErrors = false`),
      /aidenAllWarningsAsErrors/u,
    ],
  ]) {
    assert.throws(() => assertAndroidFatalWarningGates(mutated), pattern, label);
  }
});

test("Android Kotlin allWarningsAsErrors property defaults to true and accepts either compilerOptions spelling", async () => {
  const gradleSource = await readFile(
    new URL("../android/app/build.gradle.kts", import.meta.url),
    "utf8",
  );
  const propertyDeclaration = extractKotlinPropertyDeclaration(
    stripKotlinComments(gradleSource),
    "aidenAllWarningsAsErrors",
  );
  assert.match(propertyDeclaration, /\?:\s*true\s*$/u, "the guarded default must be true");
  assert.doesNotThrow(() => assertAndroidFatalWarningGates(gradleSource));

  const kotlinBindingPattern = /\ballWarningsAsErrors(?:\.set\([^)]*\)|\s*=\s*[^\n;]+)/u;
  const alternateSpelling = gradleSource.replace(
    kotlinBindingPattern,
    "allWarningsAsErrors = aidenAllWarningsAsErrors",
  );
  assert.doesNotThrow(
    () => assertAndroidFatalWarningGates(alternateSpelling),
    "guard accepts the property assignment spelling as well as .set(...)",
  );
  assert.throws(
    () =>
      assertAndroidFatalWarningGates(
        alternateSpelling.replace(
          "allWarningsAsErrors = aidenAllWarningsAsErrors",
          "allWarningsAsErrors = false",
        ),
      ),
    /aidenAllWarningsAsErrors/u,
    "property assignment spelling still rejects a literal value",
  );
});

test("Android APK checksum manifest matches the extracted upload-artifact layout", async () => {
  const workflow = parse(await readFile(workflowUrl, "utf8"));
  const androidJob = workflow.jobs["android-verify"];
  const checksumStep = androidJob.steps.find((step) => step.name === "Record APK checksum");
  const uploadStep = androidJob.steps.find((step) => step.name === "Upload installable debug APK");
  assert.ok(checksumStep?.run, "Record APK checksum step must define a shell command");
  assert.ok(uploadStep?.with?.path, "Upload installable debug APK step must define explicit paths");

  const uploadPaths = String(uploadStep.with.path)
    .trim()
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean);
  assert.ok(uploadPaths.length >= 2);

  // actions/upload-artifact v4 roots multi-path uploads at their least common ancestor directory.
  const splitDirs = uploadPaths.map((entry) => path.posix.dirname(entry).split("/"));
  const lcaSegments = [];
  for (let index = 0; index < Math.min(...splitDirs.map((parts) => parts.length)); index += 1) {
    const candidate = splitDirs[0][index];
    if (splitDirs.every((parts) => parts[index] === candidate)) {
      lcaSegments.push(candidate);
    } else {
      break;
    }
  }
  const lcaDir = lcaSegments.join("/");

  const tempRoot = await mkdtemp(path.join(os.tmpdir(), "aiden-android-apk-checksum-"));
  try {
    const workspace = path.join(tempRoot, "workspace");
    const extracted = path.join(tempRoot, "extracted");
    const apkPath = path.join(workspace, "android/app/build/outputs/apk/debug/app-debug.apk");
    await mkdir(path.dirname(apkPath), { recursive: true });
    await writeFile(apkPath, "android debug apk payload\n");

    const stepWorkDir = path.join(
      workspace,
      checksumStep["working-directory"] ?? androidJob.defaults?.run?.["working-directory"] ?? ".",
    );
    const generate = spawnSync("bash", ["-euo", "pipefail", "-c", checksumStep.run], {
      cwd: stepWorkDir,
      encoding: "utf8",
    });
    assert.equal(generate.status, 0, `${generate.stdout}${generate.stderr}`);

    for (const relPath of uploadPaths) {
      const relativeInArchive = path.posix.relative(lcaDir, relPath);
      const destination = path.join(extracted, relativeInArchive);
      await mkdir(path.dirname(destination), { recursive: true });
      await copyFile(path.join(workspace, relPath), destination);
    }

    const manifestText = await readFile(path.join(extracted, "app-debug.apk.sha256"), "utf8");
    assert.match(
      manifestText,
      /^[0-9a-f]{64} {2}app-debug\.apk\n$/u,
      "manifest must reference only basename app-debug.apk so sha256sum --check succeeds at the extracted artifact root",
    );

    const verify = spawnSync("sha256sum", ["--check", "app-debug.apk.sha256"], {
      cwd: extracted,
      encoding: "utf8",
    });
    assert.equal(verify.status, 0, `${verify.stdout}${verify.stderr}`);

    await writeFile(path.join(extracted, "app-debug.apk"), "tampered apk payload\n");
    const tampered = spawnSync("sha256sum", ["--check", "app-debug.apk.sha256"], {
      cwd: extracted,
      encoding: "utf8",
    });
    assert.notEqual(tampered.status, 0, "tampered APK must fail checksum verification");
  } finally {
    await rm(tempRoot, { recursive: true, force: true });
  }
});

test("both Linux package gates exercise the desktop Pi extensions", async () => {
  const workflow = await readFile(workflowUrl, "utf8");
  assert.equal(workflow.match(/npm run test:pi-extensions/gu)?.length, 2);
});

test("Linux managed-payload contracts install the native SELinux build dependencies", async () => {
  const workflow = await readFile(workflowUrl, "utf8");
  const releaseWorkflow = await readFile(releaseWorkflowUrl, "utf8");
  const linuxJob = workflow.match(/^ {2}linux:\n[\s\S]*?(?=^ {2}\S|(?![\s\S]))/mu)?.[0];
  const rpmJob = workflow.match(/^ {2}linux-rpm:\n[\s\S]*?(?=^ {2}\S|(?![\s\S]))/mu)?.[0];
  const releaseJob = releaseWorkflow.match(
    /^ {2}linux-release:\n[\s\S]*?(?=^ {2}\S|(?![\s\S]))/mu,
  )?.[0];

  assert.ok(linuxJob && rpmJob && releaseJob);
  assert.match(linuxJob, /apt-get install --yes[^\n]*\blibselinux1-dev\b/u);
  assert.match(releaseJob, /apt-get install --yes[^\n]*\blibselinux1-dev\b/u);
  assert.match(rpmJob, /dnf install --assumeyes[^\n]*\blibselinux-devel\b/u);
  assert.match(rpmJob, /dnf install --assumeyes[^\n]*\bcargo\b/u);
  assert.match(rpmJob, /dnf install --assumeyes[^\n]*\brust\b/u);
  assert.match(rpmJob, /dnf install --assumeyes[^\n]*\bclippy\b/u);
  assert.match(rpmJob, /dnf install --assumeyes[^\n]*\brustfmt\b/u);
});

function extractShellCargoInvocations(scriptCommand) {
  const invocations = [];
  for (const rawSegment of scriptCommand.split("&&")) {
    const tokens = rawSegment.trim().split(/\s+/u).filter(Boolean);
    let index = 0;
    while (/^[A-Za-z_][A-Za-z0-9_]*=/u.test(tokens[index] ?? "")) index += 1;
    if (tokens[index] === "cargo") {
      invocations.push(tokens.slice(index + 1));
    }
  }
  return invocations;
}

function arrayLiteralTokens(node) {
  if (!ts.isArrayLiteralExpression(node)) return null;
  return node.elements.map((element) =>
    ts.isStringLiteralLike(element) ? element.text : "<expr>",
  );
}

function extractJsCargoSurface(filePath, sourceText) {
  const sourceFile = ts.createSourceFile(
    filePath,
    sourceText,
    ts.ScriptTarget.Latest,
    true,
    ts.ScriptKind.JS,
  );
  const stringLiterals = [];
  const arrayBindings = new Map();
  const invocations = [];

  const visit = (node) => {
    if (ts.isStringLiteralLike(node)) {
      stringLiterals.push(node.text);
    }
    if (ts.isVariableDeclaration(node) && ts.isIdentifier(node.name) && node.initializer) {
      if (ts.isArrayLiteralExpression(node.initializer)) {
        const direct = arrayLiteralTokens(node.initializer);
        const nested = node.initializer.elements.map(arrayLiteralTokens).filter(Boolean);
        arrayBindings.set(
          node.name.text,
          nested.length === node.initializer.elements.length && nested.length > 0
            ? nested
            : [direct],
        );
      }
    }
    if (ts.isForOfStatement(node) && ts.isVariableDeclarationList(node.initializer)) {
      const decl = node.initializer.declarations[0];
      if (decl && ts.isIdentifier(decl.name)) {
        if (ts.isArrayLiteralExpression(node.expression)) {
          const nested = node.expression.elements.map(arrayLiteralTokens).filter(Boolean);
          if (nested.length > 0) arrayBindings.set(decl.name.text, nested);
        } else if (ts.isIdentifier(node.expression) && arrayBindings.has(node.expression.text)) {
          arrayBindings.set(decl.name.text, arrayBindings.get(node.expression.text));
        }
      }
    }
    if (ts.isCallExpression(node)) {
      const callee = ts.isIdentifier(node.expression)
        ? node.expression.text
        : ts.isPropertyAccessExpression(node.expression)
          ? node.expression.name.text
          : "";
      const [cmdArg, argsArg] = node.arguments;
      if (
        (callee === "spawnSync" || callee === "execFileSync") &&
        cmdArg &&
        ts.isStringLiteralLike(cmdArg) &&
        cmdArg.text === "cargo" &&
        argsArg
      ) {
        const direct = arrayLiteralTokens(argsArg);
        if (direct) {
          invocations.push(direct);
        } else if (ts.isIdentifier(argsArg) && arrayBindings.has(argsArg.text)) {
          invocations.push(...arrayBindings.get(argsArg.text));
        }
      }
    }
    ts.forEachChild(node, visit);
  };
  visit(sourceFile);
  return { stringLiterals, invocations };
}

function hasCargoFmtCheck(args) {
  const separator = args.indexOf("--");
  return args[0] === "fmt" && separator > 0 && args.slice(separator + 1).includes("--check");
}

function hasCargoTestLocked(args) {
  const separator = args.indexOf("--");
  const cargoFlags = separator === -1 ? args.slice(1) : args.slice(1, separator);
  return args[0] === "test" && cargoFlags.includes("--locked");
}

function hasCargoClippyDenyWarnings(args) {
  const separator = args.indexOf("--");
  if (args[0] !== "clippy" || separator <= 0) return false;
  const cargoFlags = args.slice(1, separator);
  if (!cargoFlags.includes("--locked") || !cargoFlags.includes("--all-targets")) return false;
  const lintFlags = args.slice(separator + 1);
  if (lintFlags.includes("-Dwarnings")) return true;
  return lintFlags.some((flag, index) => flag === "-D" && lintFlags[index + 1] === "warnings");
}

function assertRustCrateGuardrails({ crates, surfaces }) {
  assert.ok(crates.length > 0, "Expected at least one native/*/Cargo.toml crate");
  for (const crate of crates) {
    const marker = `native/${crate}`;
    const matching = surfaces.filter((surface) =>
      surface.references.some((ref) => ref.includes(marker)),
    );
    assert.ok(
      matching.length > 0,
      `${marker}/Cargo.toml is not covered by any CI-executed script or test`,
    );
    const invocations = matching.flatMap((surface) => surface.invocations);
    assert.ok(
      invocations.some(hasCargoFmtCheck),
      `${marker}/Cargo.toml must enforce 'cargo fmt -- --check' in CI`,
    );
    assert.ok(
      invocations.some(hasCargoTestLocked),
      `${marker}/Cargo.toml must enforce 'cargo test --locked' in CI`,
    );
    assert.ok(
      invocations.some(hasCargoClippyDenyWarnings),
      `${marker}/Cargo.toml must enforce 'cargo clippy --locked --all-targets -- -D warnings' in CI`,
    );
  }
}

test("every native Rust crate enforces cargo fmt -- --check and cargo clippy --locked --all-targets with -D warnings in CI", async () => {
  const nativeDir = new URL("../native/", import.meta.url);
  const nativeEntries = await readdir(nativeDir, { withFileTypes: true });
  const crates = nativeEntries
    .filter(
      (entry) => entry.isDirectory() && existsSync(new URL(`${entry.name}/Cargo.toml`, nativeDir)),
    )
    .map((entry) => entry.name)
    .sort();
  assert.deepEqual(crates, ["computer-use-broker", "linux-managed-payload"]);

  const registry = readRegistry();
  const packageManifest = readPackageManifest();
  const validation = validateRegistry({ registry, packageManifest });
  const ciScripts = new Set([
    ...validation.visitedScripts,
    ...(registry.workflowScripts ?? []).map((entry) => entry.script),
  ]);
  const ciScriptFiles = [...new Set([...validation.sourceFiles, ...validation.workflowFiles])]
    .filter((file) => file.startsWith("scripts/"))
    .sort();

  const surfaces = [];
  for (const scriptName of [...ciScripts].sort()) {
    const command = packageManifest.scripts?.[scriptName];
    if (typeof command !== "string" || !command.includes("cargo")) continue;
    surfaces.push({
      id: `package.json#${scriptName}`,
      references: [command],
      invocations: extractShellCargoInvocations(command),
    });
  }
  const fileTexts = new Map();
  for (const file of ciScriptFiles) {
    const text = await readFile(new URL(`../${file}`, import.meta.url), "utf8");
    if (!text.includes("cargo")) continue;
    fileTexts.set(file, text);
    const parsed = extractJsCargoSurface(file, text);
    surfaces.push({
      id: file,
      references: parsed.stringLiterals,
      invocations: parsed.invocations,
    });
  }

  assertRustCrateGuardrails({ crates, surfaces });

  const replaceOnce = (source, before, after) => {
    assert.ok(source.includes(before), `Expected mutation target ${JSON.stringify(before)}`);
    return source.replace(before, after);
  };

  const payloadFile = "scripts/linux-managed-payload.test.mjs";
  const payloadSource = fileTexts.get(payloadFile);
  assert.ok(payloadSource, `${payloadFile} must be part of the CI-executed test inventory`);
  const rebuildPayloadSurface = (mutatedSource) => {
    const parsed = extractJsCargoSurface(payloadFile, mutatedSource);
    return surfaces.map((surface) =>
      surface.id === payloadFile
        ? {
            id: payloadFile,
            references: parsed.stringLiterals,
            invocations: parsed.invocations,
          }
        : surface,
    );
  };

  const brokerSurfaceId = "package.json#test:computer-use:native";
  const brokerCommand = packageManifest.scripts?.["test:computer-use:native"];
  assert.equal(typeof brokerCommand, "string", `${brokerSurfaceId} must exist`);
  const rebuildBrokerSurface = (mutatedCommand) =>
    surfaces.map((surface) =>
      surface.id === brokerSurfaceId
        ? {
            id: brokerSurfaceId,
            references: [mutatedCommand],
            invocations: extractShellCargoInvocations(mutatedCommand),
          }
        : surface,
    );

  assert.throws(
    () =>
      assertRustCrateGuardrails({
        crates: [...crates, "unguarded-crate"],
        surfaces,
      }),
    /native\/unguarded-crate\/Cargo\.toml is not covered/u,
  );
  assert.throws(
    () =>
      assertRustCrateGuardrails({
        crates,
        surfaces: rebuildPayloadSurface(replaceOnce(payloadSource, '"fmt",', '"check",')),
      }),
    /linux-managed-payload\/Cargo\.toml must enforce 'cargo fmt -- --check'/u,
  );
  assert.throws(
    () =>
      assertRustCrateGuardrails({
        crates,
        surfaces: rebuildPayloadSurface(replaceOnce(payloadSource, '"--check"', '"--version"')),
      }),
    /linux-managed-payload\/Cargo\.toml must enforce 'cargo fmt -- --check'/u,
  );
  for (const [label, mutatedSource] of [
    ["dropped clippy", replaceOnce(payloadSource, '"clippy",', '"check",')],
    [
      "dropped --locked on clippy",
      replaceOnce(
        payloadSource,
        '"clippy", "--locked", "--all-targets",',
        '"clippy", "--all-targets",',
      ),
    ],
    [
      "dropped --all-targets on clippy",
      replaceOnce(payloadSource, '"clippy", "--locked", "--all-targets",', '"clippy", "--locked",'),
    ],
    [
      "reduced to bare clippy -D warnings",
      replaceOnce(payloadSource, '"clippy", "--locked", "--all-targets",', '"clippy",'),
    ],
    [
      "placed clippy cargo flags after --",
      replaceOnce(
        payloadSource,
        '"clippy", "--locked", "--all-targets", "--manifest-path", manifest, "--", "-D", "warnings"',
        '"clippy", "--manifest-path", manifest, "--", "--locked", "--all-targets", "-D", "warnings"',
      ),
    ],
    ["weakened -D warnings", replaceOnce(payloadSource, '"-D", "warnings"', '"-W", "warnings"')],
  ]) {
    assert.throws(
      () =>
        assertRustCrateGuardrails({
          crates,
          surfaces: rebuildPayloadSurface(mutatedSource),
        }),
      /linux-managed-payload\/Cargo\.toml must enforce 'cargo clippy --locked --all-targets -- -D warnings'/u,
      label,
    );
  }
  for (const [label, mutatedCommand] of [
    [
      "broker dropped --locked on clippy",
      replaceOnce(
        brokerCommand,
        "cargo clippy --locked --all-targets -- -D warnings",
        "cargo clippy --all-targets -- -D warnings",
      ),
    ],
    [
      "broker dropped --all-targets on clippy",
      replaceOnce(
        brokerCommand,
        "cargo clippy --locked --all-targets -- -D warnings",
        "cargo clippy --locked -- -D warnings",
      ),
    ],
    [
      "broker reduced to bare clippy -D warnings",
      replaceOnce(
        brokerCommand,
        "cargo clippy --locked --all-targets -- -D warnings",
        "cargo clippy -- -D warnings",
      ),
    ],
  ]) {
    assert.throws(
      () =>
        assertRustCrateGuardrails({
          crates,
          surfaces: rebuildBrokerSurface(mutatedCommand),
        }),
      /computer-use-broker\/Cargo\.toml must enforce 'cargo clippy --locked --all-targets -- -D warnings'/u,
      label,
    );
  }
});

const IOS_LOCAL_TARGETS = [
  "AidenOnTheGo",
  "AidenOnTheGoTests",
  "AidenOnTheGoUITests",
  "AidenLiveActivityWidget",
];

const REQUIRED_SWIFT_LINT_DIRS = [
  "ios/AidenOnTheGo",
  "ios/AidenOnTheGoTests",
  "ios/AidenOnTheGoUITests",
  "ios/AidenLiveActivityWidget",
  "native/apple-foundation-models",
  "native/cua-s1-forms",
  "native/imcp-launcher",
];

function extractPbxBuildConfigs(pbxproj) {
  const configs = new Map();
  const configPattern =
    /^\t\t([A-F0-9]{24}) \/\* (Debug|Release) \*\/ = \{\n\t\t\tisa = XCBuildConfiguration;\n([\s\S]*?)\n\t\t\};$/gmu;
  for (const match of pbxproj.matchAll(configPattern)) {
    configs.set(match[1], { name: match[2], body: match[3] });
  }
  return configs;
}

function extractPbxConfigListIds(pbxproj, ownerKind, ownerName) {
  const escaped = ownerName.replace(/[.*+?^${}()|[\]\\]/gu, "\\$&");
  const listPattern = new RegExp(
    `\\/\\* Build configuration list for ${ownerKind} "${escaped}" \\*\\/ = \\{\\n\\t\\t\\tisa = XCConfigurationList;\\n\\t\\t\\tbuildConfigurations = \\(([\\s\\S]*?)\\n\\t\\t\\t\\);`,
    "u",
  );
  const match = listPattern.exec(pbxproj);
  assert.ok(match, `Missing XCConfigurationList for ${ownerKind} "${ownerName}"`);
  return [...match[1].matchAll(/([A-F0-9]{24}) \/\* (Debug|Release) \*\//gu)].map((entry) => ({
    id: entry[1],
    name: entry[2],
  }));
}

function assertSwiftLintCommand(command, label) {
  assert.match(
    command,
    /\bxcrun swift format lint\b[^\n]*\s--strict\b[^\n]*\s--recursive\b[^\n]*\s--configuration \.swift-format\b/u,
    `${label} must invoke 'xcrun swift format lint --strict --recursive --configuration .swift-format'`,
  );
  for (const dir of REQUIRED_SWIFT_LINT_DIRS) {
    assert.ok(command.includes(dir), `${label} must lint Swift directory ${dir}`);
  }
}

function assertSwiftGuardrails({
  pbxproj,
  ciWorkflow,
  iosXcode27Workflow,
  packageManifest,
  swiftHelperSource,
  imcpLauncherSource,
  swiftFormatText,
}) {
  const configs = extractPbxBuildConfigs(pbxproj);
  for (const target of IOS_LOCAL_TARGETS) {
    const entries = extractPbxConfigListIds(pbxproj, "PBXNativeTarget", target);
    assert.deepEqual(
      entries.map((entry) => entry.name).sort(),
      ["Debug", "Release"],
      `${target} must have Debug and Release build configurations`,
    );
    for (const entry of entries) {
      const config = configs.get(entry.id);
      assert.ok(config, `Missing XCBuildConfiguration ${entry.id} for ${target} (${entry.name})`);
      assert.match(
        config.body,
        /\bSWIFT_TREAT_WARNINGS_AS_ERRORS = YES;/u,
        `${target} (${entry.name}) must set SWIFT_TREAT_WARNINGS_AS_ERRORS = YES`,
      );
      assert.match(
        config.body,
        /\bGCC_TREAT_WARNINGS_AS_ERRORS = YES;/u,
        `${target} (${entry.name}) must set GCC_TREAT_WARNINGS_AS_ERRORS = YES`,
      );
    }
  }

  const projectEntries = extractPbxConfigListIds(pbxproj, "PBXProject", "AidenOnTheGo");
  for (const entry of projectEntries) {
    const config = configs.get(entry.id);
    assert.ok(config, `Missing project XCBuildConfiguration ${entry.id}`);
    assert.doesNotMatch(
      config.body,
      /\b(?:SWIFT|GCC)_TREAT_WARNINGS_AS_ERRORS\b/u,
      `PBXProject (${entry.name}) must not set project-wide warning-as-error flags that affect remote SwiftPM packages`,
    );
  }

  const parsedWorkflow = parse(ciWorkflow);
  const parsedIosXcode27Workflow = parse(iosXcode27Workflow);
  for (const [label, job] of [
    ["ci.yml jobs.ios", parsedWorkflow.jobs?.ios],
    ["ios-xcode27-nightly.yml jobs.ios-27", parsedIosXcode27Workflow.jobs?.["ios-27"]],
  ]) {
    assert.ok(job, `${label} must be defined`);
    const buildSteps = (job.steps ?? []).filter((step) =>
      String(step.run ?? "").includes("xcodebuild build-for-testing"),
    );
    assert.ok(
      buildSteps.length >= 2,
      `${label} must define device and simulator xcodebuild build-for-testing steps`,
    );
    for (const step of buildSteps) {
      assert.doesNotMatch(
        String(step.run ?? ""),
        /\bxcodebuild\s+build-for-testing\b[^\n]*\s-quiet\b/u,
        `${label} step '${step.name}' must not pass -quiet to xcodebuild build-for-testing`,
      );
      assert.doesNotMatch(
        String(step.run ?? ""),
        /\bSWIFT_TREAT_WARNINGS_AS_ERRORS=/u,
        `${label} step '${step.name}' must not pass global SWIFT_TREAT_WARNINGS_AS_ERRORS CLI overrides`,
      );
    }
  }

  const iosLintStep = (parsedWorkflow.jobs.ios.steps ?? []).find((step) =>
    String(step.run ?? "").includes("swift format lint"),
  );
  assert.ok(iosLintStep, "jobs.ios must include a strict swift format lint step");
  assertSwiftLintCommand(String(iosLintStep.run ?? ""), "jobs.ios lint step");

  const appleLintStep = (parsedWorkflow.jobs.apple.steps ?? []).find(
    (step) =>
      String(step.run ?? "").includes("npm run lint:swift") ||
      String(step.run ?? "").includes("swift format lint"),
  );
  assert.ok(appleLintStep, "jobs.apple must run strict Swift format lint");

  const scripts = packageManifest.scripts ?? {};
  for (const scriptName of ["test:native", "test:form-fill:native"]) {
    assert.match(
      String(scripts[scriptName] ?? ""),
      /-Xswiftc\s+-warnings-as-errors\b/u,
      `package.json script '${scriptName}' must pass -Xswiftc -warnings-as-errors`,
    );
  }
  assertSwiftLintCommand(String(scripts["lint:swift"] ?? ""), "package.json#lint:swift");
  assert.match(
    String(scripts["format:swift"] ?? ""),
    /\bxcrun swift format format\b[^\n]*\s--in-place\b[^\n]*\s--recursive\b[^\n]*\s--configuration \.swift-format\b/u,
    "package.json#format:swift must invoke 'xcrun swift format format --in-place --recursive --configuration .swift-format'",
  );

  assert.match(
    swiftHelperSource,
    /"-Xswiftc"\s*,\s*"-warnings-as-errors"/u,
    "scripts/swift-helper-build.mjs must pass -Xswiftc -warnings-as-errors",
  );
  assert.match(
    imcpLauncherSource,
    /"-warnings-as-errors"/u,
    "scripts/build-imcp-launcher.mjs must pass -warnings-as-errors to swiftc",
  );

  const parsedSwiftFormat = JSON.parse(swiftFormatText);
  assert.equal(parsedSwiftFormat.version, 1, ".swift-format must declare version 1");
}

test("Swift targets, macOS helpers, and CI enforce warnings-as-errors and built-in swift-format", async () => {
  const [
    pbxproj,
    ciWorkflow,
    iosXcode27Workflow,
    swiftHelperSource,
    imcpLauncherSource,
    swiftFormatText,
  ] = await Promise.all([
    readFile(new URL("../ios/AidenOnTheGo.xcodeproj/project.pbxproj", import.meta.url), "utf8"),
    readFile(workflowUrl, "utf8"),
    readFile(iosXcode27WorkflowUrl, "utf8"),
    readFile(new URL("./swift-helper-build.mjs", import.meta.url), "utf8"),
    readFile(new URL("./build-imcp-launcher.mjs", import.meta.url), "utf8"),
    readFile(new URL("../.swift-format", import.meta.url), "utf8"),
  ]);
  const packageManifest = readPackageManifest();

  const baseline = {
    pbxproj,
    ciWorkflow,
    iosXcode27Workflow,
    packageManifest,
    swiftHelperSource,
    imcpLauncherSource,
    swiftFormatText,
  };
  assertSwiftGuardrails(baseline);

  const swiftlintScan = spawnSync("git", ["grep", "-n", "swiftlint:", "--", "ios/", "native/"], {
    cwd: repoRoot,
    encoding: "utf8",
  });
  assert.equal(
    swiftlintScan.status,
    1,
    `Orphaned swiftlint directives found:\n${swiftlintScan.stdout}`,
  );

  const replaceOnce = (source, before, after) => {
    assert.ok(source.includes(before), `Expected mutation target ${JSON.stringify(before)}`);
    return source.replace(before, after);
  };

  for (const [label, mutated, pattern] of [
    [
      "dropped SWIFT_TREAT_WARNINGS_AS_ERRORS on target",
      {
        ...baseline,
        pbxproj: replaceOnce(
          pbxproj,
          "SWIFT_TREAT_WARNINGS_AS_ERRORS = YES;",
          "SWIFT_TREAT_WARNINGS_AS_ERRORS = NO;",
        ),
      },
      /SWIFT_TREAT_WARNINGS_AS_ERRORS = YES/u,
    ],
    [
      "dropped GCC_TREAT_WARNINGS_AS_ERRORS on target",
      {
        ...baseline,
        pbxproj: replaceOnce(
          pbxproj,
          "GCC_TREAT_WARNINGS_AS_ERRORS = YES;",
          "GCC_TREAT_WARNINGS_AS_ERRORS = NO;",
        ),
      },
      /GCC_TREAT_WARNINGS_AS_ERRORS = YES/u,
    ],
    [
      "leaked SWIFT_TREAT_WARNINGS_AS_ERRORS to project-level config",
      {
        ...baseline,
        pbxproj: replaceOnce(
          pbxproj,
          "SWIFT_STRICT_CONCURRENCY = targeted;",
          "SWIFT_STRICT_CONCURRENCY = targeted;\n\t\t\t\tSWIFT_TREAT_WARNINGS_AS_ERRORS = YES;",
        ),
      },
      /must not set project-wide warning-as-error flags/u,
    ],
    [
      "re-added -quiet to xcodebuild build-for-testing in ci.yml",
      {
        ...baseline,
        ciWorkflow: replaceOnce(
          ciWorkflow,
          "xcodebuild build-for-testing \\",
          "xcodebuild build-for-testing -quiet \\",
        ),
      },
      /must not pass -quiet to xcodebuild build-for-testing/u,
    ],
    [
      "re-added -quiet to xcodebuild build-for-testing in ios-xcode27-nightly.yml",
      {
        ...baseline,
        iosXcode27Workflow: replaceOnce(
          iosXcode27Workflow,
          "xcodebuild build-for-testing \\",
          "xcodebuild build-for-testing -quiet \\",
        ),
      },
      /must not pass -quiet to xcodebuild build-for-testing/u,
    ],
    [
      "added global SWIFT_TREAT_WARNINGS_AS_ERRORS CLI override",
      {
        ...baseline,
        ciWorkflow: replaceOnce(
          ciWorkflow,
          "CODE_SIGNING_ALLOWED=NO",
          "CODE_SIGNING_ALLOWED=NO SWIFT_TREAT_WARNINGS_AS_ERRORS=YES",
        ),
      },
      /must not pass global SWIFT_TREAT_WARNINGS_AS_ERRORS CLI overrides/u,
    ],
    [
      "removed strict swift format lint from jobs.ios",
      {
        ...baseline,
        ciWorkflow: replaceOnce(
          ciWorkflow,
          "xcrun swift format lint --strict --recursive",
          "xcrun swift format lint --recursive",
        ),
      },
      /must invoke 'xcrun swift format lint --strict --recursive/u,
    ],
    [
      "removed lint:swift from jobs.apple",
      {
        ...baseline,
        ciWorkflow: replaceOnce(ciWorkflow, "run: npm run lint:swift", "run: echo skipped"),
      },
      /jobs\.apple must run strict Swift format lint/u,
    ],
    [
      "dropped -warnings-as-errors from test:native",
      {
        ...baseline,
        packageManifest: {
          ...packageManifest,
          scripts: {
            ...packageManifest.scripts,
            "test:native": replaceOnce(
              packageManifest.scripts["test:native"],
              "-Xswiftc -warnings-as-errors ",
              "",
            ),
          },
        },
      },
      /test:native' must pass -Xswiftc -warnings-as-errors/u,
    ],
    [
      "dropped -warnings-as-errors from test:form-fill:native",
      {
        ...baseline,
        packageManifest: {
          ...packageManifest,
          scripts: {
            ...packageManifest.scripts,
            "test:form-fill:native": replaceOnce(
              packageManifest.scripts["test:form-fill:native"],
              "-Xswiftc -warnings-as-errors ",
              "",
            ),
          },
        },
      },
      /test:form-fill:native' must pass -Xswiftc -warnings-as-errors/u,
    ],
    [
      "dropped --strict from lint:swift",
      {
        ...baseline,
        packageManifest: {
          ...packageManifest,
          scripts: {
            ...packageManifest.scripts,
            "lint:swift": replaceOnce(packageManifest.scripts["lint:swift"], "--strict ", ""),
          },
        },
      },
      /package\.json#lint:swift must invoke 'xcrun swift format lint --strict/u,
    ],
    [
      "dropped -warnings-as-errors from swift-helper-build.mjs",
      {
        ...baseline,
        swiftHelperSource: replaceOnce(
          swiftHelperSource,
          '"-Xswiftc",\n    "-warnings-as-errors",',
          "",
        ),
      },
      /swift-helper-build\.mjs must pass -Xswiftc -warnings-as-errors/u,
    ],
    [
      "dropped -warnings-as-errors from build-imcp-launcher.mjs",
      {
        ...baseline,
        imcpLauncherSource: replaceOnce(imcpLauncherSource, '"-warnings-as-errors",', ""),
      },
      /build-imcp-launcher\.mjs must pass -warnings-as-errors/u,
    ],
  ]) {
    assert.throws(() => assertSwiftGuardrails(mutated), pattern, label);
  }
});

test("Fedora installs the baseline-verified RPM instead of rebuilding native modules", async () => {
  const workflow = await readFile(workflowUrl, "utf8");
  const linuxJob = workflow.match(/^ {2}linux:\n[\s\S]*?(?=^ {2}\S|(?![\s\S]))/mu)?.[0];
  const rpmJob = workflow.match(/^ {2}linux-rpm:\n[\s\S]*?(?=^ {2}\S|(?![\s\S]))/mu)?.[0];

  assert.ok(linuxJob, "Linux package job is missing");
  assert.ok(rpmJob, "Linux RPM job is missing");
  assert.match(
    rpmJob,
    /dnf install --assumeyes[^\n]*\bdbus-daemon\b/u,
    "Fedora native portal tests require dbus-run-session from dbus-daemon",
  );
  assert.match(linuxJob, /sha256sum "\$rpm_name" > rpm\.sha256/u);
  const verifier = linuxJob.indexOf("node scripts/verify-linux-package.mjs");
  const upload = linuxJob.indexOf("Upload baseline-verified RPM for Fedora acceptance");
  assert.ok(
    verifier >= 0 && upload > verifier,
    "The baseline verifier must finish before the RPM is uploaded",
  );
  assert.match(linuxJob, /name: linux-rpm-x64-\$\{\{ github\.run_id \}\}$/mu);
  const uploadStep = linuxJob.match(
    /- name: Upload baseline-verified RPM for Fedora acceptance\n[\s\S]*?(?=\n {6}- name:|$)/u,
  )?.[0];
  assert.ok(uploadStep, "Baseline RPM upload step is missing");
  assert.match(
    uploadStep,
    /if: \$\{\{ needs\.changes\.outputs\.linux == 'true' && matrix\.arch == 'x64' \}\}/u,
  );
  assert.match(uploadStep, /actions\/upload-artifact@ea165f8d65b6e75b540449e92b4886f43607fa02/u);
  assert.match(uploadStep, /^ {10}compression-level: 0$/mu);
  // Re-running only linux-rpm keeps the earlier linux attempt's RPM; a linux
  // re-run replaces it under the same run-scoped name.
  assert.match(uploadStep, /^ {10}overwrite: true$/mu);
  const debUploadStep = linuxJob.match(
    /- name: Upload baseline-verified DEB for Arch acceptance\n[\s\S]*?(?=\n {6}- name:|$)/u,
  )?.[0];
  assert.ok(debUploadStep, "Baseline DEB upload step is missing");
  assert.match(debUploadStep, /^ {10}compression-level: 0$/mu);
  assert.match(linuxJob, /^ {10}XZ_DEFAULTS: "-T0"$/mu);
  assert.doesNotMatch(
    linuxJob,
    /\bnpm run (?:type-check|lint)\b/u,
    "linux job must rely on static (gated on linux) instead of duplicating type-check/lint",
  );
  assert.match(rpmJob, /^ {4}needs: \[changes, linux\]$/mu);
  assert.match(rpmJob, /actions\/download-artifact@95815c38cf2ff2164869cbab79da8d1f422bc89e/u);
  assert.match(rpmJob, /name: linux-rpm-x64-\$\{\{ github\.run_id \}\}$/mu);
  assert.match(rpmJob, /sha256sum --check rpm\.sha256/u);
  assert.match(rpmJob, /test "\$\{#rpm_files\[@\]\}" -eq 1/u);
  assert.match(rpmJob, /aiden-agent \$expected_version x86_64/u);
  assert.match(rpmJob, /node scripts\/verify-linux-package\.mjs "\/opt\/Aiden Agent"/u);
  assert.doesNotMatch(rpmJob, /npx electron-builder|npm run dist:linux/u);
  assert.doesNotMatch(
    rpmJob,
    /\bnpm run (?:type-check|lint)\b/u,
    "linux-rpm must rely on static (gated on linux) instead of duplicating type-check/lint",
  );
  assert.doesNotMatch(rpmJob, /^\s+npm run build\s*$/mu);
  assert.doesNotMatch(rpmJob, /\blibxcrypt-compat\b/u);
  assert.doesNotMatch(rpmJob, /\brpm-build\b/u);
});

test("Arch installs the baseline-verified DEB through the AUR PKGBUILD instead of rebuilding native modules", async () => {
  const workflow = await readFile(workflowUrl, "utf8");
  const linuxJob = workflow.match(/^ {2}linux:\n[\s\S]*?(?=^ {2}\S|(?![\s\S]))/mu)?.[0];
  const archJob = workflow.match(/^ {2}linux-arch:\n[\s\S]*?(?=^ {2}\S|(?![\s\S]))/mu)?.[0];

  assert.ok(linuxJob, "Linux package job is missing");
  assert.ok(archJob, "Linux Arch job is missing");
  assert.match(archJob, /^ {4}container: archlinux:base-[0-9.]+@sha256:[0-9a-f]{64}$/mu);
  assert.match(
    archJob,
    /pacman -Syu --noconfirm --needed[\s\S]*\bdbus\b[\s\S]*\bbzip2\b/u,
    "Arch job must install dbus (for dbus-run-session) and bzip2 (for .tar.bz2 extraction)",
  );
  const pacmanStep = workflowStep(archJob, "Install Arch Linux build and runtime prerequisites");
  assert.doesNotMatch(
    pacmanStep,
    /\bvulkan-icd-loader\b/u,
    "Arch job must omit vulkan-icd-loader so transcribe-cpp CPU fallback is exercised",
  );
  assert.match(linuxJob, /sha256sum "\$deb_name" > deb\.sha256/u);
  const verifier = linuxJob.indexOf("node scripts/verify-linux-package.mjs");
  const upload = linuxJob.indexOf("Upload baseline-verified DEB for Arch acceptance");
  assert.ok(
    verifier >= 0 && upload > verifier,
    "The baseline verifier must finish before the DEB is uploaded",
  );
  const uploadStep = linuxJob.match(
    /- name: Upload baseline-verified DEB for Arch acceptance\n[\s\S]*?(?=\n {6}- name:|$)/u,
  )?.[0];
  assert.ok(uploadStep, "Baseline DEB upload step is missing");
  assert.match(
    uploadStep,
    /if: \$\{\{ needs\.changes\.outputs\.linux == 'true' && matrix\.arch == 'x64' \}\}/u,
  );
  assert.match(uploadStep, /actions\/upload-artifact@ea165f8d65b6e75b540449e92b4886f43607fa02/u);
  assert.match(uploadStep, /name: linux-deb-x64-\$\{\{ github\.run_id \}\}$/mu);
  assert.match(uploadStep, /^ {10}overwrite: true$/mu);

  assert.match(archJob, /^ {4}needs: \[changes, linux\]$/mu);
  assert.match(archJob, /actions\/download-artifact@95815c38cf2ff2164869cbab79da8d1f422bc89e/u);
  assert.match(archJob, /name: linux-deb-x64-\$\{\{ github\.run_id \}\}$/mu);
  assert.match(archJob, /sha256sum --check deb\.sha256/u);
  assert.match(archJob, /node scripts\/verify-aur-pkgbuild\.mjs/u);
  assert.match(archJob, /npm run test:linux-contracts/u);
  assert.match(archJob, /npm run test:linux-native/u);
  assert.match(archJob, /packaging\/aur\/aiden-agent-bin\/PKGBUILD/u);
  assert.match(archJob, /node scripts\/verify-linux-package\.mjs "\/opt\/Aiden Agent"/u);
  assert.match(archJob, /backendAvailable\("cpu"\)/u);
  assert.match(archJob, /tar -xjf/u);
  assert.doesNotMatch(archJob, /npx electron-builder|npm run dist:linux/u);
  assert.doesNotMatch(archJob, /^\s+npm run build\s*$/mu);
});

test("Linux pull-request builds and E2E never grant privileges to checkout content", async () => {
  const workflow = await readFile(workflowUrl, "utf8");
  const linuxBuildJob = workflow.match(/^ {2}linux-build:\n[\s\S]*?(?=^ {2}\S|(?![\s\S]))/mu)?.[0];
  const linuxJob = workflow.match(/^ {2}linux:\n[\s\S]*?(?=^ {2}\S|(?![\s\S]))/mu)?.[0];
  const e2eJob = workflow.match(/^ {2}linux-e2e:\n[\s\S]*?(?=^ {2}\S|(?![\s\S]))/mu)?.[0];
  assert.ok(linuxBuildJob, "Linux build job is missing");
  assert.ok(linuxJob, "Linux package job is missing");
  assert.ok(e2eJob, "Linux E2E job is missing");

  for (const job of [linuxBuildJob, linuxJob, e2eJob]) {
    assert.match(job, /^ {4}permissions:\n {6}contents: read\n/mu);
    const checkout = job.match(/- name: Check out source\n[\s\S]*?(?=\n {6}- name:)/u)?.[0];
    assert.match(checkout ?? "", /persist-credentials: false/u);
    assert.doesNotMatch(job, /\$\{\{\s*secrets\./u);

    // npm ci runs PR-controlled lifecycle scripts, so nothing below the checkout
    // may become setuid or root-owned.
    assert.doesNotMatch(job, /sudo (chown|chmod)[^\n]*node_modules/u);
    assert.doesNotMatch(job, /chmod [0-7]*[4-7][0-7]{3}\b[^\n]*node_modules/u);
  }
  const e2e = e2eJob.match(
    /- name: Run deterministic Electron E2E gate\n[\s\S]*?(?=\n {6}- name:)/u,
  )?.[0];
  assert.ok(e2e, "Linux E2E gate is missing");
  assert.match(e2e, /sudo sysctl -w kernel\.apparmor_restrict_unprivileged_userns=0/u);
  // Dumpable namespace-sandboxed renderers must not stall on apport core dumps.
  const commands = e2e.replace(/^\s*#.*$/gmu, "");
  const e2eRun = commands.indexOf(
    "xvfb-run --auto-servernum node scripts/ci-e2e-shards.mjs ${{ matrix.shard }}/${{ strategy.job-total }}",
  );
  assert.ok(e2eRun >= 0);
  assert.ok(commands.indexOf("sudo sysctl -w kernel.core_pattern=core") >= 0);
  assert.ok(commands.indexOf("sudo sysctl -w kernel.core_pattern=core") < e2eRun);
  assert.ok(commands.indexOf("ulimit -c 0") >= 0 && commands.indexOf("ulimit -c 0") < e2eRun);
  assert.doesNotMatch(e2e.replace(/^\s*#.*$/gmu, ""), /chrome-sandbox|--no-sandbox/u);
});

test("Linux GUI smokes force teardown without masking startup failures", async () => {
  const workflows = await Promise.all([
    readFile(workflowUrl, "utf8"),
    readFile(releaseWorkflowUrl, "utf8"),
  ]);

  for (const workflow of workflows) {
    assert.equal(workflow.match(/timeout --signal=KILL 15s/gu)?.length, 1);
    assert.equal(workflow.match(/if \[\[ "\$status" -ne 137 \]\]/gu)?.length, 1);
    assert.match(
      workflow,
      /\(FATAL\|symbol lookup error\|error while loading shared libraries\|Failed to start Aiden Agent\)/u,
    );
    assert.doesNotMatch(workflow, /timeout --kill-after/u);
    assert.doesNotMatch(workflow, /if \[\[ "\$status" -ne 124 \]\]/u);
  }
});

test("desktop E2E and unit work are sharded with independent Apple and iOS checks", async () => {
  const { jobs } = parse(await readFile(workflowUrl, "utf8"));
  // The changes job plans the macOS shards: all five off pull requests, scaled by planned Darwin runtime or none on them.
  assert.equal(
    jobs.e2e.strategy.matrix.shard,
    "${{ fromJSON(needs.changes.outputs.mac-e2e-shards) }}",
  );
  assert.equal(jobs.e2e.name, "Electron E2E (${{ matrix.shard }}/${{ strategy.job-total }})");
  for (const step of jobs.e2e.steps.filter((entry) =>
    String(entry.run ?? "").includes("scripts/ci-e2e-shards.mjs"),
  )) {
    assert.equal(step.env.AIDEN_E2E_RUNNER, "macos", step.name);
  }
  assert.equal(jobs.e2e["timeout-minutes"], 20);
  assert.equal(jobs.e2e.strategy["fail-fast"], false);
  assert.equal(jobs.unit.strategy["fail-fast"], false);
  assert.deepEqual(
    jobs.unit.strategy.matrix.lane,
    readRegistry().lanes.map((lane) => lane.name),
  );
  // Only the macos lane runs on scarce macOS runners (both on PRs and main);
  // validateRegistry() enforces zero Darwin-divergent tests outside macos.
  assert.deepEqual(
    jobs.unit.strategy.matrix.include
      .filter((entry) => entry.runner.startsWith("macos-"))
      .map((entry) => entry.lane),
    ["macos"],
  );
  assert.equal(jobs.unit["runs-on"], "${{ matrix.runner }}");
  const releaseJobs = parse(await readFile(releaseWorkflowUrl, "utf8")).jobs;
  assert.deepEqual(
    releaseJobs.unit.strategy.matrix.include.map((entry) => entry.lane),
    readRegistry().lanes.map((lane) => lane.name),
  );
  assert.deepEqual(
    releaseJobs.unit.strategy.matrix.include
      .filter((entry) => entry.runner.startsWith("macos-"))
      .map((entry) => entry.lane),
    ["macos"],
  );
  const releaseRunner = releaseJobs.unit.steps.find((step) =>
    step.run?.includes("scripts/run-ci-tests.mjs"),
  );
  assert.equal(
    releaseRunner?.run,
    "node scripts/run-ci-tests.mjs --lane ${{ matrix.lane }} --parallel --summary",
  );
  const nightlyDoc = parse(
    await readFile(new URL("../.github/workflows/unit-macos-nightly.yml", import.meta.url), "utf8"),
  );
  assert.ok(
    Array.isArray(nightlyDoc.on?.schedule) && nightlyDoc.on.schedule.length > 0,
    "unit-macos-nightly.yml must run on a daily schedule",
  );
  assert.ok(
    Object.prototype.hasOwnProperty.call(nightlyDoc.on ?? {}, "workflow_dispatch"),
    "unit-macos-nightly.yml must allow manual workflow_dispatch",
  );
  const nightlyUnit = nightlyDoc.jobs.unit;
  assert.equal(nightlyUnit["runs-on"], "macos-26");
  assert.equal(
    nightlyUnit["continue-on-error"],
    undefined,
    "unit-macos-nightly.yml must fail red on Mac-only unit regressions",
  );
  assert.equal(nightlyUnit.strategy["fail-fast"], false);
  assert.deepEqual(
    nightlyUnit.strategy.matrix.lane,
    readRegistry().lanes.map((lane) => lane.name),
  );
  const nightlyCheckout = nightlyUnit.steps.find((step) =>
    step.uses?.startsWith("actions/checkout@"),
  );
  assert.equal(nightlyCheckout?.with?.["fetch-depth"], 0);
  assert.equal(nightlyCheckout?.with?.filter, "blob:none");
  assert.equal(nightlyCheckout?.with?.["persist-credentials"], false);
  const nightlyRunner = nightlyUnit.steps.find((step) =>
    step.run?.includes("scripts/run-ci-tests.mjs"),
  );
  assert.equal(
    nightlyRunner?.run,
    "node scripts/run-ci-tests.mjs --lane ${{ matrix.lane }} --parallel --summary",
  );
  const playwrightCache = jobs.unit.steps.find((step) => step.id === "playwright-cache");
  assert.equal(playwrightCache.if, "${{ matrix.chromium == true }}");
  assert.equal(playwrightCache.uses, "actions/cache@55cc8345863c7cc4c66a329aec7e433d2d1c52a9");
  const browserInstall = jobs.unit.steps.find(
    (step) => step.run === "npx playwright install --with-deps chromium",
  );
  assert.equal(
    browserInstall.if,
    "${{ matrix.chromium == true && steps.playwright-cache.outputs.cache-hit != 'true' }}",
  );
  const browserDeps = jobs.unit.steps.find(
    (step) => step.name === "Install Playwright Chromium system dependencies",
  );
  assert.ok(browserDeps, "unit must define Playwright system dependencies step");
  assert.equal(
    browserDeps.if,
    "${{ matrix.chromium == true && runner.os == 'Linux' && steps.playwright-cache.outputs.cache-hit == 'true' }}",
  );
  assert.match(String(browserDeps.run ?? ""), /ldd "\$chrome_bin" \| grep -q '=> not found'/u);
  assert.match(String(browserDeps.run ?? ""), /\bnpx playwright install-deps chromium\b/u);
  const registry = readRegistry();
  const browserModes = new Set(
    registry.preserved
      .filter((entry) => ["browser", "chromium"].includes(entry.kind))
      .map((entry) => entry.id),
  );
  const browserLanes = registry.lanes
    .filter((lane) => lane.preserved.some((id) => browserModes.has(id)))
    .map((lane) => lane.name);
  assert.deepEqual(
    jobs.unit.strategy.matrix.include
      .filter((entry) => entry.chromium)
      .map((entry) => entry.lane)
      .toSorted(),
    browserLanes.toSorted(),
  );
  const runner = jobs.unit.steps.find((step) => step.run?.includes("scripts/run-ci-tests.mjs"));
  assert.equal(
    runner.run,
    "node scripts/run-ci-tests.mjs --lane ${{ matrix.lane }} --parallel --summary",
  );
  assert.equal(
    runner.env.AIDEN_CI_TEST_SELECTION,
    "${{ runner.temp }}/ci-test-selection/ci-test-selection.json",
  );
  assert.ok(
    jobs.changes.steps.some((step) =>
      String(step.run ?? "").includes("node scripts/ci-select-tests.mjs"),
    ),
  );
  const changesTimingsRestoreIndex = jobs.changes.steps.findIndex(
    (step) =>
      step.uses?.startsWith("actions/cache/restore@") &&
      step.with?.path === "test-results/e2e-spec-timings.json",
  );
  const selectionStepIndex = jobs.changes.steps.findIndex((step) => step.id === "selection");
  assert.ok(
    changesTimingsRestoreIndex >= 0 && changesTimingsRestoreIndex < selectionStepIndex,
    "changes must restore recorded E2E timings before selecting tests and sizing macOS shards",
  );
  const e2eTimingsRestore = jobs.e2e.steps.find(
    (step) =>
      step.uses?.startsWith("actions/cache/restore@") &&
      step.with?.path === "test-results/e2e-spec-timings.json",
  );
  assert.ok(e2eTimingsRestore, "e2e job must restore recorded E2E timings");
  const changesTimingsRestore = jobs.changes.steps[changesTimingsRestoreIndex];
  assert.equal(changesTimingsRestore["continue-on-error"], true);
  assert.equal(changesTimingsRestore.uses, e2eTimingsRestore.uses);
  assert.deepEqual(changesTimingsRestore.with, e2eTimingsRestore.with);
  const selectionStep = jobs.changes.steps[selectionStepIndex];
  assert.equal(selectionStep.env.AIDEN_E2E_TIMINGS, "test-results/e2e-spec-timings.json");
  assert.equal(selectionStep.env.AIDEN_E2E_TIMINGS_PLATFORM, "darwin");
  const selectionUpload = jobs.changes.steps.find(
    (step) =>
      step.uses?.startsWith("actions/upload-artifact@") &&
      String(step.with?.path ?? "").includes("ci-test-selection.json"),
  );
  assert.equal(selectionUpload.with.name, "${{ steps.selection.outputs.artifact }}");
  for (const name of ["unit", "e2e", "linux-e2e"]) {
    const download = jobs[name].steps.find(
      (step) =>
        step.uses?.startsWith("actions/download-artifact@") &&
        String(step.with?.path ?? "").includes("ci-test-selection"),
    );
    assert.equal(download?.with.name, "${{ needs.changes.outputs.selection-artifact }}", name);
  }
  const timingCacheKey =
    "e2e-spec-timings-v1-${{ github.sha }}-${{ github.run_id }}-${{ github.run_attempt }}";
  const timingRestoreKeys = ["e2e-spec-timings-v1-${{ github.sha }}-", "e2e-spec-timings-v1-"];
  for (const name of ["changes", "e2e", "linux-e2e", "e2e-spec-timings"]) {
    const restore = jobs[name].steps.find((step) =>
      step.uses?.startsWith("actions/cache/restore@"),
    );
    assert.ok(restore, `${name}: missing timing cache restore step`);
    assert.equal(
      restore.uses,
      "actions/cache/restore@55cc8345863c7cc4c66a329aec7e433d2d1c52a9",
      name,
    );
    assert.equal(restore["continue-on-error"], true, name);
    assert.equal(restore.with.path, "test-results/e2e-spec-timings.json", name);
    assert.equal(restore.with.key, timingCacheKey, name);
    assert.deepEqual(
      String(restore.with["restore-keys"] ?? "")
        .trim()
        .split("\n")
        .map((entry) => entry.trim()),
      timingRestoreKeys,
      name,
    );
    assert.equal(
      restore.with.enableCrossOsArchive,
      true,
      `${name}: restore must share the cross-OS archive scope`,
    );
  }
  const timingSave = jobs["e2e-spec-timings"].steps.find((step) =>
    step.uses?.startsWith("actions/cache/save@"),
  );
  assert.ok(timingSave, "e2e-spec-timings: missing timing cache save step");
  assert.equal(timingSave.uses, "actions/cache/save@55cc8345863c7cc4c66a329aec7e433d2d1c52a9");
  assert.equal(timingSave["continue-on-error"], true);
  assert.equal(timingSave.with.path, "test-results/e2e-spec-timings.json");
  assert.equal(timingSave.with.key, timingCacheKey);
  assert.equal(
    timingSave.with.enableCrossOsArchive,
    true,
    "e2e-spec-timings: save must share the cross-OS archive scope",
  );
  assert.equal(jobs["e2e-spec-timings"]["runs-on"], "ubuntu-24.04");
  assert.ok(!jobs.required.needs.includes("e2e-spec-timings"));
  await Promise.all(
    jobs.unit.strategy.matrix.lane.map(async (lane) => {
      try {
        await execFileAsync(
          process.execPath,
          ["scripts/run-ci-tests.mjs", "--lane", lane, "--dry-run"],
          {
            cwd: fileURLToPath(new URL("../", import.meta.url)),
            encoding: "utf8",
            maxBuffer: 2 * 1024 * 1024,
          },
        );
      } catch (error) {
        assert.fail(`${lane}: ${error?.stderr || error?.message || error}`);
      }
    }),
  );
  assert.ok(
    jobs.e2e.steps.some(
      (step) =>
        step.run === "node scripts/ci-e2e-shards.mjs ${{ matrix.shard }}/${{ strategy.job-total }}",
    ),
  );
  const receipt = jobs.e2e.steps.find((step) => step.uses?.startsWith("actions/upload-artifact@"));
  assert.ok(receipt.with.name.includes("${{ matrix.shard }}"));
  assert.ok(jobs.apple.steps.some((step) => step.run === "npm run test:native"));
  const formFillApple = jobs.apple.steps.find(
    (step) => step.run === "npm run test:form-fill:native",
  );
  assert.ok(formFillApple, "the Apple job must execute CUA-S1 form-fill Swift tests");
  assert.equal(formFillApple.env?.DEVELOPER_DIR, "/Applications/Xcode_26.6.app/Contents/Developer");
  const iosBuilds = jobs.ios.steps.filter((step) =>
    step.run?.includes("xcodebuild build-for-testing"),
  );
  assert.ok(
    iosBuilds.some((step) => step.run.includes("generic/platform=iOS")),
    "device build must stay covered",
  );
  const simulatorTest = jobs.ios.steps.find((step) =>
    step.run?.includes("xcodebuild test-without-building"),
  );
  const simulatorResults = jobs.ios.steps.find((step) =>
    step.uses?.startsWith("actions/upload-artifact@"),
  );
  assert.ok(jobs.ios.steps.indexOf(simulatorTest) > jobs.ios.steps.indexOf(iosBuilds.at(-1)));
  assert.ok(
    simulatorTest.run.includes(
      "-resultBundlePath '${{ runner.temp }}/AidenOnTheGoSimulator.xcresult'",
    ),
  );
  assert.equal(simulatorTest["continue-on-error"], undefined);
  assert.equal(simulatorResults.if, "failure()");
  assert.equal(
    simulatorResults.uses,
    "actions/upload-artifact@ea165f8d65b6e75b540449e92b4886f43607fa02",
  );
  assert.ok(
    simulatorTest.run.includes("-skip-testing:AidenOnTheGoUITests"),
    "the unit run must not launch the UI target",
  );
  const iosXcode27Workflow = parse(await readFile(iosXcode27WorkflowUrl, "utf8"));
  for (const [label, targetJob] of [
    ["ios", jobs.ios],
    ["ios-27", iosXcode27Workflow.jobs["ios-27"]],
  ]) {
    const unitRun = targetJob.steps.find((step) =>
      step.run?.includes("-skip-testing:AidenOnTheGoUITests"),
    );
    assert.ok(
      unitRun?.run.includes("-parallel-testing-enabled NO"),
      `${label}: simulator clones stall and hang the hosted runner; the unit run uses one simulator`,
    );
  }
  const shellSmoke = jobs.ios.steps.find((step) =>
    step.run?.includes(
      "-only-testing:AidenOnTheGoUITests/AidenShellUITests/testShellLaunchesForEveryScenario",
    ),
  );
  assert.ok(shellSmoke, "the shell UI smoke step is missing");
  assert.ok(jobs.ios.steps.indexOf(shellSmoke) > jobs.ios.steps.indexOf(simulatorTest));
  assert.ok(
    shellSmoke.run.includes("-resultBundlePath '${{ runner.temp }}/AidenOnTheGoShellUI.xcresult'"),
  );
  for (const uiTarget of [
    "-only-testing:AidenOnTheGoUITests/AidenSandboxedHTMLUITests",
    "-only-testing:AidenOnTheGoUITests/AidenWorkspaceHTMLUITests",
    "-only-testing:AidenOnTheGoUITests/AidenAgentSliderUITests",
  ]) {
    assert.ok(shellSmoke.run.includes(uiTarget), `missing iOS UI target: ${uiTarget}`);
  }
  assert.equal(shellSmoke["continue-on-error"], undefined);
  assert.equal(
    simulatorResults.with.path.trim(),
    "${{ runner.temp }}/AidenOnTheGoSimulator.xcresult\n${{ runner.temp }}/AidenOnTheGoShellUI.xcresult",
  );
  assert.equal(simulatorResults.with["retention-days"], 7);
  // One macOS job builds the production bundles and native Swift helpers when
  // mac-e2e is selected; one Ubuntu linux-build job feeds Linux E2E shards,
  // Linux x64 packaging, and verify.
  const builders = Object.entries(jobs)
    .filter(([, job]) => job.steps?.some((step) => step.run === "npm run build"))
    .map(([name]) => name);
  assert.deepEqual(builders, ["build", "linux-build"]);
  assert.equal(
    jobs.build.if,
    "${{ !failure() && !cancelled() && needs.changes.outputs.mac-e2e == 'true' }}",
  );
  const jsBuildStep = jobs.build.steps.findIndex((step) => step.run === "npm run build");
  const nativeBuildStep = jobs.build.steps.findIndex((step) => step.run === "npm run build:native");
  const tarStep = jobs.build.steps.findIndex((step) => step.id === "bundle");
  assert.ok(
    jsBuildStep >= 0 && nativeBuildStep > jsBuildStep && tarStep > nativeBuildStep,
    "jobs.build must compile required Swift helpers after npm run build and before packaging desktop-build.tar",
  );
  assert.equal(
    jobs.build.steps[nativeBuildStep].env?.DEVELOPER_DIR,
    "/Applications/Xcode_26.6.app/Contents/Developer",
  );
  const bundle = jobs.build.steps.find((step) => step.uses?.startsWith("actions/upload-artifact@"));
  // Downloads follow the producer output, even when only a consumer is rerun
  // and its github.run_attempt differs from the successful build's attempt.
  assert.equal(jobs.build.outputs["artifact-name"], bundle.with.name);
  assert.equal(bundle.with.name, "${{ steps.bundle.outputs.name }}");
  assert.ok(jobs.build.steps.some((step) => step.id === "bundle"));
  assert.ok(jobs.build.steps.some((step) => step.run === "npm run check:bundle-budget"));
  assert.ok(jobs.e2e.needs.includes("build"));
  assert.ok(
    jobs.e2e.steps.some((step) => step.with?.name === "${{ needs.build.outputs.artifact-name }}"),
  );

  assert.equal(jobs["linux-build"]["runs-on"], "ubuntu-24.04");
  assert.equal(
    jobs["linux-build"].if,
    "${{ !failure() && !cancelled() && (needs.changes.outputs.desktop == 'true' || needs.changes.outputs.linux == 'true') }}",
  );
  const linuxBundle = jobs["linux-build"].steps.find((step) =>
    step.uses?.startsWith("actions/upload-artifact@"),
  );
  assert.equal(jobs["linux-build"].outputs["artifact-name"], linuxBundle.with.name);
  assert.equal(linuxBundle.with.name, "${{ steps.bundle.outputs.name }}");
  assert.match(linuxBundle.with.path, /linux-desktop-build\.tar$/u);
  assert.ok(jobs["linux-build"].steps.some((step) => step.id === "bundle"));
  assert.ok(jobs["linux-build"].steps.some((step) => step.run === "npm run check:bundle-budget"));
  for (const consumer of ["verify", "linux-e2e", "linux"]) {
    assert.ok(jobs[consumer].needs.includes("linux-build"), consumer);
    const download = jobs[consumer].steps.find(
      (step) => step.with?.name === "${{ needs.linux-build.outputs.artifact-name }}",
    );
    assert.ok(download, consumer);
    assert.equal(
      download.uses,
      "actions/download-artifact@95815c38cf2ff2164869cbab79da8d1f422bc89e",
      consumer,
    );
  }
  const restoreVerify = jobs.verify.steps.findIndex((step) =>
    String(step.run ?? "").includes("linux-desktop-build.tar"),
  );
  const rebuildVerifyNative = jobs.verify.steps.findIndex(
    (step) => step.run === "rm -rf build/native && npm run build:native:c",
  );
  const smokeVerify = jobs.verify.steps.findIndex(
    (step) => step.run === "npm run test:foreground-file-tools:electron",
  );
  const subagentSmokeVerify = jobs.verify.steps.findIndex(
    (step) => step.run === "npm run test:subagent-worker-smoke:run",
  );
  const workflowSmokeVerify = jobs.verify.steps.findIndex(
    (step) => step.run === "npm run test:workflow-script-worker-smoke:run",
  );
  const diagnosticsVerify = jobs.verify.steps.findIndex(
    (step) => step.run === "npm run test:e2e:diagnostics:production:run",
  );
  assert.ok(
    restoreVerify >= 0 &&
      rebuildVerifyNative > restoreVerify &&
      smokeVerify > rebuildVerifyNative &&
      subagentSmokeVerify > rebuildVerifyNative &&
      workflowSmokeVerify > rebuildVerifyNative &&
      diagnosticsVerify > rebuildVerifyNative,
    "jobs.verify must restore linux-desktop-build.tar and rebuild darwin C helpers before running Electron smokes, workflow worker smoke, and production diagnostics",
  );
  const linuxDistStep = jobs.linux.steps.find(
    (step) => step.name === "Build, install, and verify Linux distributions",
  );
  assert.match(linuxDistStep.run, /AIDEN_DISTRIBUTION_BUILD=1 npm run build:electron:production/u);
  assert.match(linuxDistStep.run, /npm run package:model-catalog/u);
  assert.match(
    linuxDistStep.run,
    /\.\/node_modules\/\.bin\/electron-builder --linux AppImage deb rpm --config\.forceCodeSigning=false --config\.directories\.output=release\/linux-distribution --publish never/u,
  );
  assert.match(linuxDistStep.run, /npm run dist:linux/u);
  assert.ok(
    jobs.verify.steps.some((step) => step.run === "npm run test:e2e:diagnostics:production:run"),
  );
  const manifest = JSON.parse(await readFile(new URL("../package.json", import.meta.url), "utf8"));
  assert.equal(
    manifest.scripts["test:subagent-worker-smoke:run"],
    "node --test scripts/subagent-inference-worker-smoke.test.mjs",
  );
  assert.ok(!manifest.scripts["test:subagent-worker-smoke:run"].includes("npm run build"));
  assert.match(
    manifest.scripts["test:e2e:diagnostics:production:run"],
    /^AIDEN_E2E_RUNTIME_PROFILE=production playwright test tests\/e2e\/diagnostics-production\.spec\.ts /u,
  );
  assert.match(manifest.scripts["test:e2e:diagnostics:production:run"], /--fail-on-flaky-tests/u);
  assert.ok(!manifest.scripts["test:e2e:diagnostics:production:run"].includes("npm run build"));
  assert.ok(!jobs.verify.steps.some((step) => step.run === "npm test"));
  // Host-only Computer Use rounds need macOS Accessibility and Screen Recording
  // permissions, so hosted CI must never enable AIDEN_E2E_COMPUTER_USE_HOST.
  for (const jobName of ["e2e", "linux-e2e"]) {
    assert.equal(jobs[jobName].env?.AIDEN_E2E_COMPUTER_USE_HOST, undefined, jobName);
    for (const step of jobs[jobName].steps) {
      assert.equal(step.env?.AIDEN_E2E_COMPUTER_USE_HOST, undefined, `${jobName}: ${step.name}`);
    }
  }
});

test("every darwin-divergent E2E spec appears in map.macos or map.hostOnly", () => {
  const specs = discoverSpecs();
  const map = readE2ESpecMap();
  const covered = new Set([...(map.macos ?? []), ...(map.hostOnly ?? [])]);
  const missing = specs.filter((spec) => isDarwinDivergentE2ESpec(spec) && !covered.has(spec));
  assert.deepEqual(
    missing,
    [],
    `Specs that skip tests or subsystem checks off darwin must appear in map.macos or map.hostOnly: ${missing.join(", ")}`,
  );

  // Synthetic fixtures verify the invariant catches skipped tests, native-helper
  // darwin branches, and omitted Linux spread assertions while keeping shared
  // modifier/noun branches Linux-only on pull requests.
  const syntheticFiles = {
    "tests/e2e/skip-darwin.spec.ts":
      'import { test } from "./fixtures";\ntest.skip(process.platform !== "darwin", "macOS only");\ntest("x", async () => {});\n',
    "tests/e2e/native-branch.spec.ts":
      'import { test } from "./fixtures";\nconst entry = "./native-branch-native.ts";\ntest("x", async () => { void entry; });\n',
    "tests/e2e/native-branch-native.ts":
      'const mode = process.platform === "linux" ? "hidden" : "minimized";\nif (mode === "minimized") { console.log("pip"); }\n',
    "tests/e2e/spread-darwin.spec.ts":
      'const items = ["General", ...(process.platform === "darwin" ? ["Computer Use"] : [])];\nexport { items };\n',
    "tests/e2e/shared-modifier.spec.ts":
      'const mod = process.platform === "darwin" ? "Meta" : "Control";\nconst noun = process.platform === "darwin" ? "Mac" : "computer";\nexport { mod, noun };\n',
    "tests/e2e/both-desktop.spec.ts":
      'import { test } from "./fixtures";\ntest.skip(process.platform !== "darwin" && process.platform !== "linux", "desktop");\ntest("x", async () => {});\n',
  };
  const readSynthetic = (file) => {
    if (file in syntheticFiles) return syntheticFiles[file];
    throw new Error(`missing ${file}`);
  };
  assert.equal(
    isDarwinDivergentE2ESpec("skip-darwin.spec.ts", {
      readFile: readSynthetic,
    }),
    true,
  );
  assert.equal(
    isDarwinDivergentE2ESpec("native-branch.spec.ts", {
      readFile: readSynthetic,
    }),
    true,
  );
  assert.equal(
    isDarwinDivergentE2ESpec("spread-darwin.spec.ts", {
      readFile: readSynthetic,
    }),
    true,
  );
  assert.equal(
    isDarwinDivergentE2ESpec("shared-modifier.spec.ts", {
      readFile: readSynthetic,
    }),
    false,
  );
  assert.equal(
    isDarwinDivergentE2ESpec("both-desktop.spec.ts", {
      readFile: readSynthetic,
    }),
    false,
  );
});

test("all non-macos unit lanes hold zero unallowlisted Darwin-divergent unit tests", () => {
  const registry = readRegistry();
  const allowlist = new Set(
    (registry.darwinDivergentUnitAllowlist ?? []).map((entry) => entry.file),
  );
  const validation = validateRegistry();
  assert.deepEqual(validation.darwinDivergentUnitAllowlist, [...allowlist].sort());
  const nonMacLanes = registry.lanes.filter((lane) => lane.name !== "macos");
  const misplaced = [];
  for (const lane of nonMacLanes) {
    for (const file of lane.files) {
      if (allowlist.has(file)) continue;
      if (isDarwinDivergentUnitTest(file)) {
        misplaced.push(`${lane.name}:${file}`);
      }
    }
  }
  assert.deepEqual(
    misplaced,
    [],
    `Darwin-divergent unit tests must belong to lanes.macos: ${misplaced.join(", ")}`,
  );

  const syntheticUnitFiles = {
    "main/services/skip-darwin.test.ts":
      'import test from "node:test";\ntest("x", { skip: process.platform !== "darwin" }, () => {});\n',
    "main/services/skip-apfs.test.ts":
      'import test from "node:test";\ntest("x", async (t) => { if (!(await caseInsensitive(dir))) { t.skip("case-sensitive"); return; } });\n',
    "main/services/darwin-assert.test.ts":
      'import test from "node:test";\ntest("x", () => { if (process.platform === "darwin") { assert.ok(true); } });\n',
    "main/services/win-skip.test.ts":
      'import test from "node:test";\ntest("x", { skip: process.platform === "win32" }, () => {});\n',
    "main/services/linux-only-skip.test.ts":
      'import test from "node:test";\ntest("x", { skip: process.platform !== "linux" }, () => {});\n',
    "main/services/env-cleanup.test.ts":
      'import test from "node:test";\ntest("x", () => { if (process.platform === "darwin") delete env.__CF_USER_TEXT_ENCODING; });\n',
    "main/services/darwin-label.test.ts":
      'import test from "node:test";\ntest("x", () => { const noun = process.platform === "darwin" ? "Mac" : "computer"; assert.ok(noun); });\n',
    "main/services/darwin-else.test.ts":
      'import test from "node:test";\ntest("x", () => { if (process.platform === "darwin") { assert.ok(true); } else { throw new Error("linux"); } });\n',
    "main/services/linux-label.test.ts":
      'import test from "node:test";\ntest("x", () => { const kind = process.platform === "linux" ? "a" : "b"; assert.ok(kind); });\n',
  };
  const readSyntheticUnit = (file) => {
    if (file in syntheticUnitFiles) return syntheticUnitFiles[file];
    throw new Error(`missing ${file}`);
  };
  assert.equal(
    isDarwinDivergentUnitTest("main/services/skip-darwin.test.ts", { readFile: readSyntheticUnit }),
    true,
  );
  assert.equal(
    isDarwinDivergentUnitTest("main/services/skip-apfs.test.ts", { readFile: readSyntheticUnit }),
    true,
  );
  assert.equal(
    isDarwinDivergentUnitTest("main/services/darwin-assert.test.ts", {
      readFile: readSyntheticUnit,
    }),
    true,
  );
  assert.equal(
    isDarwinDivergentUnitTest("main/services/win-skip.test.ts", { readFile: readSyntheticUnit }),
    false,
  );
  assert.equal(
    isDarwinDivergentUnitTest("main/services/linux-only-skip.test.ts", {
      readFile: readSyntheticUnit,
    }),
    false,
  );
  assert.equal(
    isDarwinDivergentUnitTest("main/services/env-cleanup.test.ts", {
      readFile: readSyntheticUnit,
    }),
    false,
  );
  // The bare-comparison detector catches runtime-only platform branches without
  // flagging them as Darwin-divergent unit tests.
  assert.equal(
    isDarwinDivergentUnitTest("main/services/darwin-label.test.ts", {
      readFile: readSyntheticUnit,
    }),
    false,
  );
  assert.equal(
    unitTestHasDarwinPlatformBranch("main/services/darwin-label.test.ts", {
      readFile: readSyntheticUnit,
    }),
    true,
  );
  assert.equal(
    unitTestHasLinuxPlatformBranch("main/services/darwin-else.test.ts", {
      readFile: readSyntheticUnit,
    }),
    true,
  );
  assert.equal(
    unitTestHasLinuxPlatformBranch("main/services/linux-label.test.ts", {
      readFile: readSyntheticUnit,
    }),
    true,
  );
  assert.equal(
    unitTestHasLinuxPlatformBranch("main/services/linux-only-skip.test.ts", {
      readFile: readSyntheticUnit,
    }),
    true,
  );
  assert.equal(
    unitTestHasLinuxPlatformBranch("main/services/darwin-label.test.ts", {
      readFile: readSyntheticUnit,
    }),
    false,
  );
});

test("Pullfrog uses immutable action source and frozen local runtime with OIDC", async () => {
  const { jobs } = parse(await readFile(pullfrogWorkflowUrl, "utf8"));
  const job = jobs.pullfrog;
  assert.equal(job["timeout-minutes"], 130);
  assert.deepEqual(job.permissions, { "id-token": "write", contents: "read" });
  assert.equal(job.steps[0].uses, "actions/checkout@d23441a48e516b6c34aea4fa41551a30e30af803");
  const node = job.steps.find((step) => step.name === "Use pinned Node with Corepack");
  assert.equal(node.uses, "actions/setup-node@249970729cb0ef3589644e2896645e5dc5ba9c38");
  assert.equal(node.with["node-version"], "22.23.4");
  const agent = job.steps.find((step) => step.name === "Run agent");
  assert.equal(agent.uses, "pullfrog/pullfrog@0657d542f2e34565c6254d5c84581313e631cd90");
  assert.equal(agent.env.PULLFROG_FORCE_LOCAL_CLI, "1");
  assert.equal(job.steps[0].with.ref, "main");
  assert.equal(job.steps[0].with["persist-credentials"], false);
  const bootstrap = job.steps.find((step) => step.id === "bootstrap");
  assert.match(bootstrap.env.BOOTSTRAP_BLOB, /^[a-f0-9]{40}$/u);
  assert.match(bootstrap.env.BOOTSTRAP_SHA256, /^[a-f0-9]{64}$/u);
  assert.equal(agent.env.NODE_OPTIONS, "${{ steps.bootstrap.outputs.node_options }}");
  assert.equal(agent.with.timeout, "2h");
});

test("release preflight checks drafts for every publishing job", async () => {
  const parsedRelease = parse(await readFile(releaseWorkflowUrl, "utf8"));
  const { jobs } = parsedRelease;
  assert.equal(typeof parsedRelease.on?.push, "object", "release.yml push trigger must parse");
  const pathsIgnore = parsedRelease.on.push["paths-ignore"];
  assert.ok(
    Array.isArray(pathsIgnore) && pathsIgnore.length > 0,
    "release.yml push paths-ignore must be present",
  );
  assert.ok(
    !pathsIgnore.includes(".github/workflows/release.yml"),
    "release.yml must not ignore pushes to .github/workflows/release.yml",
  );
  assert.ok(
    !pathsIgnore.includes("resources/model-capabilities.json"),
    "release.yml must not ignore pushes to resources/model-capabilities.json",
  );
  const packageJson = JSON.parse(
    await readFile(new URL("../package.json", import.meta.url), "utf8"),
  );
  assert.equal(
    packageJson.scripts?.["release:update-model-capabilities"],
    undefined,
    "package.json must not define release:update-model-capabilities",
  );
  for (const [label, workflowUrl] of [
    ["release.yml", releaseWorkflowUrl],
    ["linux-installers.yml", new URL("../.github/workflows/linux-installers.yml", import.meta.url)],
    ["server-bundle.yml", new URL("../.github/workflows/server-bundle.yml", import.meta.url)],
  ]) {
    const rawWorkflow = await readFile(workflowUrl, "utf8");
    assert.doesNotMatch(
      rawWorkflow,
      /models:refresh|release:update-model-capabilities|update-model-capabilities\.mjs/u,
      `${label} must package the committed model catalog offline without live models.dev refreshes`,
    );
  }
  assert.deepEqual(
    jobs.prepare.permissions,
    { contents: "write" },
    "prepare needs contents: write so its preflight can read draft releases",
  );
  for (const jobName of ["prepare", "release", "linux-release", "publish"]) {
    const versionStep = jobs[jobName].steps.find((step) => step.id === "version");
    assert.ok(versionStep, `release.yml:${jobName} must declare a version preflight step`);
    assert.equal(
      versionStep.env?.GH_TOKEN,
      "${{ github.token }}",
      `release.yml:${jobName} preflight must pass GH_TOKEN for draft identity checks`,
    );
    assert.match(
      String(versionStep.run ?? ""),
      /node scripts\/prepare-ci-release\.mjs "\$base_tag_exists" --check-github-release/u,
      `release.yml:${jobName} preflight must check GitHub release drafts`,
    );
  }
});

test("every release build and publisher requires main even on manual dispatch", async () => {
  const parsedRelease = parse(await readFile(releaseWorkflowUrl, "utf8"));
  const { jobs } = parsedRelease;
  const mainEnabled = "${{ vars.RELEASES_ENABLED == 'true' && github.ref == 'refs/heads/main' }}";
  const mainPublish =
    "${{ vars.RELEASES_ENABLED == 'true' && github.ref == 'refs/heads/main' && needs.prepare.outputs.publish == 'true' }}";
  assert.equal(jobs.prepare.if, mainEnabled);
  for (const name of [
    "dependency-audit",
    "macos-build",
    "unit",
    "apple",
    "macos-e2e",
    "macos-e2e-diagnostics",
    "release",
    "linux-release",
    "publish",
  ]) {
    assert.equal(jobs[name].if, mainPublish, `release.yml:${name} must require main and publish`);
  }
  assert.deepEqual([jobs.release.needs].flat().toSorted(), [
    "apple",
    "macos-build",
    "macos-e2e",
    "macos-e2e-diagnostics",
    "prepare",
    "unit",
  ]);
  const appleSteps = jobs.apple.steps;
  const nativeTestsIndex = appleSteps.findIndex((step) => step.run === "npm run test:native");
  const formFillIndex = appleSteps.findIndex(
    (step) => step.run === "npm run test:form-fill:native",
  );
  assert.ok(
    nativeTestsIndex >= 0 && formFillIndex > nativeTestsIndex,
    "release apple job must run CUA-S1 form-fill Swift tests",
  );
  assert.equal(appleSteps[formFillIndex]["continue-on-error"], undefined);

  const e2eStep = jobs["macos-e2e"].steps.find((step) =>
    String(step.run ?? "").includes("node scripts/ci-e2e-shards.mjs"),
  );
  assert.ok(e2eStep, "release macos-e2e job must run sharded Electron E2E");
  assert.equal(e2eStep["continue-on-error"], undefined);

  const macosBuildModelCatalogIndex = jobs["macos-build"].steps.findIndex(
    (step) => step.run === "npm run test:model-catalog",
  );
  assert.ok(
    macosBuildModelCatalogIndex >= 0,
    "release macos-build job must run npm run test:model-catalog",
  );
  assert.equal(
    jobs["macos-build"].steps[macosBuildModelCatalogIndex]["continue-on-error"],
    undefined,
  );

  const diagSteps = jobs["macos-e2e-diagnostics"].steps;
  const workerSmokeIndex = diagSteps.findIndex(
    (step) => step.run === "npm run test:subagent-worker-smoke:run",
  );
  const workflowWorkerSmokeIndex = diagSteps.findIndex(
    (step) => step.run === "npm run test:workflow-script-worker-smoke:run",
  );
  const prodDiagIndex = diagSteps.findIndex(
    (step) => step.run === "npm run test:e2e:diagnostics:production",
  );
  assert.ok(
    workerSmokeIndex >= 0 &&
      workflowWorkerSmokeIndex > workerSmokeIndex &&
      prodDiagIndex > workflowWorkerSmokeIndex,
    "release macos-e2e-diagnostics job must run subagent worker smoke, workflow script worker smoke, and production diagnostics",
  );
  assert.equal(diagSteps[workerSmokeIndex]["continue-on-error"], undefined);
  assert.equal(diagSteps[workflowWorkerSmokeIndex]["continue-on-error"], undefined);
  assert.equal(diagSteps[prodDiagIndex]["continue-on-error"], undefined);

  const linuxReleaseVerifyStep = jobs["linux-release"].steps.find((step) =>
    String(step.run ?? "").includes("npm run test:linux-contracts"),
  );
  assert.ok(
    linuxReleaseVerifyStep &&
      String(linuxReleaseVerifyStep.run).includes("npm run test:model-catalog"),
    "release linux-release job must run npm run test:model-catalog",
  );
});

test("server-bundle workflow runs CLI tests on a keyless bundle before building and packing the keyed tarball", async () => {
  const { jobs } = parse(await readFile(serverBundleWorkflowUrl, "utf8"));
  const steps = jobs.bundle.steps;
  assert.equal(jobs.bundle.env?.AIDEN_POSTHOG_PROJECT_KEY, undefined);
  const keylessTestIndex = steps.findIndex(
    (step) =>
      String(step.run ?? "").includes("npm run cli:build") &&
      String(step.run ?? "").includes("npm --prefix packages/cli test"),
  );
  const workerSmokeIndex = steps.findIndex(
    (step) =>
      step.run ===
      "node scripts/workflow-script-worker-smoke.mjs packages/cli/dist/app/workflow-script-host.cjs",
  );
  const keyedDistIndex = steps.findIndex((step) => step.run === "npm run cli:dist");
  const packIndex = steps.findIndex((step) =>
    String(step.run ?? "").includes("npm pack ./packages/cli"),
  );
  assert.ok(keylessTestIndex >= 0, "server-bundle must build and test the keyless CLI bundle");
  assert.equal(steps[keylessTestIndex].env?.AIDEN_POSTHOG_PROJECT_KEY, undefined);
  assert.doesNotMatch(steps[keylessTestIndex].run, /AIDEN_POSTHOG_PROJECT_KEY/u);
  assert.ok(
    workerSmokeIndex > keylessTestIndex && keyedDistIndex > workerSmokeIndex,
    "server-bundle must smoke keyless workflow-script-host.cjs before keyed cli:dist build",
  );
  assert.equal(steps[workerSmokeIndex].env?.AIDEN_POSTHOG_PROJECT_KEY, undefined);
  assert.equal(steps[workerSmokeIndex]["continue-on-error"], undefined);
  assert.ok(packIndex > keyedDistIndex, "npm pack must follow keyed cli:dist build");

  const cliDockerfile = await readFile(
    new URL("../packages/cli/Dockerfile", import.meta.url),
    "utf8",
  );
  assert.match(
    cliDockerfile,
    /RUN node scripts\/workflow-script-worker-smoke\.mjs packages\/cli\/dist\/app\/workflow-script-host\.cjs/u,
  );
});

const PINNED_UPLOAD_ARTIFACT = "actions/upload-artifact@ea165f8d65b6e75b540449e92b4886f43607fa02";
const PINNED_DOWNLOAD_ARTIFACT =
  "actions/download-artifact@95815c38cf2ff2164869cbab79da8d1f422bc89e";

// Single-producer handoffs a separately re-runnable consumer downloads by a
// fixed name. They are run-scoped and overwrite, so a consumer-only re-run
// still finds the producer's artifact and a producer re-run replaces it.
const RUN_SCOPED_HANDOFF_UPLOADS = new Map([
  [
    "ci.yml:linux:Upload baseline-verified RPM for Fedora acceptance",
    "linux-rpm-x64-${{ github.run_id }}",
  ],
  [
    "ci.yml:linux:Upload baseline-verified DEB for Arch acceptance",
    "linux-deb-x64-${{ github.run_id }}",
  ],
]);

function assertAttemptScopedUploads(workflowName, raw) {
  const doc = parse(raw);
  let uploadCount = 0;
  for (const [jobName, job] of Object.entries(doc?.jobs ?? {})) {
    const steps = job?.steps ?? [];
    for (const [stepIndex, step] of steps.entries()) {
      if (!String(step.uses ?? "").startsWith("actions/upload-artifact@")) continue;
      uploadCount += 1;
      const context = `${workflowName}:${jobName}:${step.name ?? stepIndex}`;
      assert.equal(
        step.uses,
        PINNED_UPLOAD_ARTIFACT,
        `${context}: upload-artifact must stay SHA-pinned`,
      );
      if (RUN_SCOPED_HANDOFF_UPLOADS.has(context)) {
        assert.equal(
          step.with?.name,
          RUN_SCOPED_HANDOFF_UPLOADS.get(context),
          `${context}: run-scoped handoff name`,
        );
        assert.equal(
          step.with?.overwrite,
          true,
          `${context}: run-scoped handoff must overwrite on producer re-runs`,
        );
        continue;
      }
      assert.notEqual(
        step.with?.overwrite,
        true,
        `${context}: uploads must use immutable attempt-scoped names instead of overwrite`,
      );
      const artifactName = step.with?.name;
      assert.equal(typeof artifactName, "string", `${context}: upload step must specify with.name`);
      assert.ok(artifactName.trim().length > 0, `${context}: upload name must not be empty`);

      const directAttemptScoped =
        /\$\{\{\s*github\.run_id\s*\}\}/u.test(artifactName) &&
        /\$\{\{\s*github\.run_attempt\s*\}\}/u.test(artifactName);
      if (directAttemptScoped) continue;

      const outputMatch = artifactName.match(
        /^\$\{\{\s*steps\.([A-Za-z0-9_-]+)\.outputs\.([A-Za-z0-9_-]+)\s*\}\}$/u,
      );
      assert.ok(
        outputMatch,
        `${context}: upload name '${artifactName}' must include github.run_id and github.run_attempt or bind a step output`,
      );
      const [, producerId, outputKey] = outputMatch;
      const producer = steps.slice(0, stepIndex).find((candidate) => candidate.id === producerId);
      assert.ok(producer, `${context}: producer step '${producerId}' must precede the upload step`);
      const escapedKey = outputKey.replace(/[.*+?^${}()|[\]\\]/gu, "\\$&");
      assert.match(
        String(producer.run ?? ""),
        new RegExp(
          `${escapedKey}=[^\\n]*\\$\\{?GITHUB_RUN_ID\\}?[^\\n]*\\$\\{?GITHUB_RUN_ATTEMPT\\}?[^\\n]*>>\\s*"?\\$GITHUB_OUTPUT"?`,
          "u",
        ),
        `${context}: step '${producerId}' output '${outputKey}' must embed GITHUB_RUN_ID and GITHUB_RUN_ATTEMPT`,
      );
    }
  }
  return uploadCount;
}

test("every workflow upload is immutable and attempt-scoped across reruns and commits", async () => {
  const workflowFiles = (await readdir(workflowsDirUrl))
    .filter((name) => /\.ya?ml$/u.test(name))
    .sort();
  assert.ok(workflowFiles.length > 0, "expected workflow files in .github/workflows/");
  let totalUploads = 0;
  for (const name of workflowFiles) {
    const raw = await readFile(new URL(name, workflowsDirUrl), "utf8");
    totalUploads += assertAttemptScopedUploads(name, raw);
  }
  assert.ok(
    totalUploads >= 16,
    `expected all workflow upload steps to be checked, found ${totalUploads}`,
  );

  const [ciRaw, linuxInstallersRaw, serverBundleRaw] = await Promise.all([
    readFile(workflowUrl, "utf8"),
    readFile(linuxInstallersWorkflowUrl, "utf8"),
    readFile(serverBundleWorkflowUrl, "utf8"),
  ]);
  const ciJobs = parse(ciRaw).jobs;
  const androidUpload = ciJobs["android-verify"].steps.find(
    (step) => step.name === "Upload installable debug APK",
  );
  assert.equal(
    androidUpload?.with?.name,
    "aiden-on-the-go-debug-apk-${{ github.sha }}-${{ github.run_id }}-${{ github.run_attempt }}",
  );
  const installerUpload = parse(linuxInstallersRaw).jobs.build.steps.find(
    (step) => step.name === "Upload verified Linux installers",
  );
  assert.equal(
    installerUpload?.with?.name,
    "aiden-linux-installers-${{ matrix.arch }}-${{ github.sha }}-${{ github.run_id }}-${{ github.run_attempt }}",
  );
  const serverUpload = parse(serverBundleRaw).jobs.bundle.steps.find(
    (step) => step.name === "Upload the server package",
  );
  assert.equal(
    serverUpload?.with?.name,
    "aiden-server-keyed-${{ matrix.platform }}-${{ github.sha }}-${{ github.run_id }}-${{ github.run_attempt }}",
  );

  for (const [label, mutate] of [
    [
      "missing direct run_attempt",
      (source) =>
        source.replace(
          "aiden-on-the-go-debug-apk-${{ github.sha }}-${{ github.run_id }}-${{ github.run_attempt }}",
          "aiden-on-the-go-debug-apk",
        ),
    ],
    [
      "missing producer output GITHUB_RUN_ATTEMPT",
      (source) =>
        source.replace(
          "desktop-build-${GITHUB_RUN_ID}-${GITHUB_RUN_ATTEMPT}",
          "desktop-build-${GITHUB_RUN_ID}",
        ),
    ],
    [
      "mutable overwrite upload",
      (source) =>
        source.replace(
          "name: ${{ steps.bundle.outputs.name }}",
          "name: ${{ steps.bundle.outputs.name }}\n          overwrite: true",
        ),
    ],
  ]) {
    assert.throws(() => assertAttemptScopedUploads("ci.yml", mutate(ciRaw)), undefined, label);
  }
});

function assertReleaseStagingAndPublishPolicy(raw) {
  const { jobs } = parse(raw);
  assert.ok(jobs.release && jobs["linux-release"] && jobs.publish);

  const releaseSteps = jobs.release.steps;
  const migrationIndex = releaseSteps.findIndex(
    (step) => step.run === "npm run test:subagents:migration:packaged",
  );
  const diagnosticsIndex = releaseSteps.findIndex(
    (step) => step.run === "npm run test:e2e:diagnostics:packaged",
  );
  const symbolsIndex = releaseSteps.findIndex(
    (step) => step.name === "Keep source maps for crash symbolication",
  );
  const artifactRecordIndex = releaseSteps.findIndex((step) => step.id === "artifact");
  const stageMacIndex = releaseSteps.findIndex(
    (step) => step.name === "Stage verified macOS release assets",
  );

  assert.ok(
    migrationIndex >= 0 && diagnosticsIndex > migrationIndex,
    "packaged macOS checks must run in order",
  );
  assert.ok(
    symbolsIndex > migrationIndex && symbolsIndex > diagnosticsIndex,
    "crash symbols must upload only after signed packaged checks pass",
  );
  assert.equal(
    releaseSteps[symbolsIndex]?.with?.name,
    "symbols-macos-${{ github.run_id }}-${{ github.run_attempt }}",
  );
  assert.ok(
    artifactRecordIndex > diagnosticsIndex && stageMacIndex > artifactRecordIndex,
    "macOS artifact output must be recorded after packaged checks and before staging",
  );
  assert.match(
    String(releaseSteps[artifactRecordIndex]?.run ?? ""),
    /^echo "name=release-macos-\$\{GITHUB_RUN_ID\}-\$\{GITHUB_RUN_ATTEMPT\}" >> "\$GITHUB_OUTPUT"$/mu,
  );
  assert.equal(jobs.release.outputs?.["artifact-name"], "${{ steps.artifact.outputs.name }}");
  assert.equal(releaseSteps[stageMacIndex]?.with?.name, "${{ steps.artifact.outputs.name }}");
  const macStagedPaths = String(releaseSteps[stageMacIndex]?.with?.path ?? "")
    .trim()
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean);
  assert.deepEqual(macStagedPaths, [
    "release/distribution/*.dmg",
    "release/distribution/*.zip",
    "release/distribution/latest-mac.yml",
  ]);

  const linuxStage = jobs["linux-release"].steps.find(
    (step) => step.name === "Stage verified Linux release assets",
  );
  assert.equal(
    linuxStage?.with?.name,
    "release-linux-${{ matrix.arch }}-${{ github.run_id }}-${{ github.run_attempt }}",
  );

  const publishSteps = jobs.publish.steps;
  assert.deepEqual([jobs.publish.needs].flat().toSorted(), ["linux-release", "prepare", "release"]);
  const downloads = publishSteps.filter((step) =>
    String(step.uses ?? "").startsWith("actions/download-artifact@"),
  );
  assert.equal(
    downloads.length,
    2,
    "jobs.publish must download macOS and Linux release artifacts separately",
  );
  for (const download of downloads) {
    assert.equal(download.uses, PINNED_DOWNLOAD_ARTIFACT);
    assert.equal(download.if, "${{ steps.version.outputs.publish == 'true' }}");
    assert.notEqual(download.with?.pattern, "release-*");
    assert.notEqual(download.with?.["merge-multiple"], true);
    assert.equal(download["continue-on-error"], undefined);
  }

  const macDownloadIndex = publishSteps.findIndex(
    (step) => step.name === "Download verified macOS release assets",
  );
  const linuxDownloadIndex = publishSteps.findIndex(
    (step) => step.name === "Download verified Linux release assets",
  );
  const stageLinuxIndex = publishSteps.findIndex(
    (step) => step.name === "Stage newest verified Linux release assets",
  );
  const publishReleaseIndex = publishSteps.findIndex(
    (step) => step.name === "Publish verified release assets",
  );
  const resolveIdentityIndex = publishSteps.findIndex((step) => step.id === "version");

  assert.ok(resolveIdentityIndex >= 0);
  assert.equal(
    publishSteps[resolveIdentityIndex]?.env?.MACOS_ARTIFACT,
    "${{ needs.release.outputs.artifact-name }}",
  );
  assert.ok(macDownloadIndex > resolveIdentityIndex && macDownloadIndex < publishReleaseIndex);
  assert.equal(
    publishSteps[macDownloadIndex]?.with?.name,
    "${{ needs.release.outputs.artifact-name }}",
  );
  assert.equal(publishSteps[macDownloadIndex]?.with?.path, "release/distribution");

  assert.ok(linuxDownloadIndex > resolveIdentityIndex && stageLinuxIndex > linuxDownloadIndex);
  assert.ok(publishReleaseIndex > stageLinuxIndex);
  assert.equal(
    publishSteps[linuxDownloadIndex]?.with?.pattern,
    "release-linux-*-${{ github.run_id }}-*",
  );
  assert.equal(publishSteps[linuxDownloadIndex]?.with?.path, "${{ runner.temp }}/release-linux");
  assert.equal(publishSteps[linuxDownloadIndex]?.with?.["merge-multiple"], false);
  assert.equal(publishSteps[stageLinuxIndex]?.if, "${{ steps.version.outputs.publish == 'true' }}");
}

test("macOS and Linux release staging defer symbols, restrict globs, and pin publish downloads", async () => {
  const workflow = await readFile(releaseWorkflowUrl, "utf8");
  assertReleaseStagingAndPublishPolicy(workflow);

  for (const [label, mutate] of [
    [
      "symbols uploaded before packaged checks",
      (source) => {
        const step = workflowStep(source, "Keep source maps for crash symbolication");
        return source
          .replace(step, "")
          .replace(
            "      - name: Verify reboot-safe subagent migration in the signed app",
            `${step}      - name: Verify reboot-safe subagent migration in the signed app`,
          );
      },
    ],
    [
      "whole release/distribution staged",
      (source) =>
        source.replace(
          "          path: |\n            release/distribution/*.dmg\n            release/distribution/*.zip\n            release/distribution/latest-mac.yml",
          "          path: release/distribution",
        ),
    ],
    [
      "blockmap included in macOS staging",
      (source) => {
        const step = workflowStep(source, "Stage verified macOS release assets");
        return source.replace(
          step,
          step.replace(
            "            release/distribution/latest-mac.yml",
            "            release/distribution/latest-mac.yml\n            release/distribution/*.blockmap",
          ),
        );
      },
    ],
    [
      "unpinned macOS download name",
      (source) =>
        source.replace(
          "          name: ${{ needs.release.outputs.artifact-name }}",
          "          name: release-macos-${{ github.run_id }}-${{ github.run_attempt }}",
        ),
    ],
    [
      "merged wildcard Linux download",
      (source) =>
        source.replace("          merge-multiple: false", "          merge-multiple: true"),
    ],
  ]) {
    assert.throws(() => assertReleaseStagingAndPublishPolicy(mutate(workflow)), undefined, label);
  }
});

test("publish Linux staging selects each architecture's highest attempt across partial and full reruns", async () => {
  const { jobs } = parse(await readFile(releaseWorkflowUrl, "utf8"));
  const stageStep = jobs.publish.steps.find(
    (step) => step.name === "Stage newest verified Linux release assets",
  );
  assert.ok(stageStep?.run);

  async function writeAttemptAssets(runnerTemp, arch, runId, attempt, tag) {
    const dir = path.join(runnerTemp, "release-linux", `release-linux-${arch}-${runId}-${attempt}`);
    await mkdir(dir, { recursive: true });
    const appImageArch = arch === "x64" ? "x86_64" : "arm64";
    const debArch = arch === "x64" ? "amd64" : "arm64";
    const rpmArch = arch === "x64" ? "x86_64" : "aarch64";
    const feedName = arch === "x64" ? "latest-linux.yml" : "latest-linux-arm64.yml";
    await Promise.all([
      writeFile(
        path.join(dir, `Aiden-Agent-0.70.0-${appImageArch}-linux.AppImage`),
        `appimage-${tag}`,
      ),
      writeFile(path.join(dir, `Aiden-Agent-0.70.0-${debArch}-linux.deb`), `deb-${tag}`),
      writeFile(path.join(dir, `Aiden-Agent-0.70.0-${rpmArch}-linux.rpm`), `rpm-${tag}`),
      writeFile(path.join(dir, feedName), `feed-${tag}`),
    ]);
  }

  function runStage(workspace, runnerTemp, runId = "424242") {
    return spawnSync("bash", ["-c", stageStep.run], {
      cwd: workspace,
      env: {
        ...process.env,
        RUNNER_TEMP: runnerTemp,
        GITHUB_RUN_ID: runId,
      },
      encoding: "utf8",
    });
  }

  // 1. Partial rerun + multi-digit numeric attempt comparison (10 > 9 > 2) + foreign run_id ignored.
  const partialRoot = await mkdtemp(path.join(os.tmpdir(), "aiden-publish-stage-partial-"));
  try {
    const workspace = path.join(partialRoot, "workspace");
    const runnerTemp = path.join(partialRoot, "runner-temp");
    const dist = path.join(workspace, "release", "distribution");
    await mkdir(dist, { recursive: true });
    await Promise.all([
      writeFile(path.join(dist, "Aiden-Agent-Beta-0.70.0-arm64.dmg"), "mac-dmg"),
      writeFile(path.join(dist, "Aiden-Agent-0.70.0-arm64-mac.zip"), "mac-zip"),
      writeFile(path.join(dist, "latest-mac.yml"), "mac-feed"),
      writeAttemptAssets(runnerTemp, "x64", "424242", 1, "x64-a1"),
      writeAttemptAssets(runnerTemp, "arm64", "424242", 2, "arm64-a2"),
      writeAttemptAssets(runnerTemp, "arm64", "424242", 9, "arm64-a9"),
      writeAttemptAssets(runnerTemp, "arm64", "424242", 10, "arm64-a10"),
      writeAttemptAssets(runnerTemp, "x64", "999999", 50, "foreign-run"),
    ]);
    const result = runStage(workspace, runnerTemp, "424242");
    assert.equal(result.status, 0, `${result.stdout}${result.stderr}`);
    assert.equal(
      await readFile(path.join(dist, "Aiden-Agent-Beta-0.70.0-arm64.dmg"), "utf8"),
      "mac-dmg",
    );
    assert.equal(
      await readFile(path.join(dist, "Aiden-Agent-0.70.0-x86_64-linux.AppImage"), "utf8"),
      "appimage-x64-a1",
    );
    assert.equal(await readFile(path.join(dist, "latest-linux.yml"), "utf8"), "feed-x64-a1");
    assert.equal(
      await readFile(path.join(dist, "Aiden-Agent-0.70.0-arm64-linux.AppImage"), "utf8"),
      "appimage-arm64-a10",
    );
    assert.equal(
      await readFile(path.join(dist, "latest-linux-arm64.yml"), "utf8"),
      "feed-arm64-a10",
    );
  } finally {
    await rm(partialRoot, { recursive: true, force: true });
  }

  // 2. Full rerun: both architectures select attempt 2 over attempt 1.
  const fullRoot = await mkdtemp(path.join(os.tmpdir(), "aiden-publish-stage-full-"));
  try {
    const workspace = path.join(fullRoot, "workspace");
    const runnerTemp = path.join(fullRoot, "runner-temp");
    await mkdir(workspace, { recursive: true });
    await Promise.all([
      writeAttemptAssets(runnerTemp, "x64", "777", 1, "x64-a1"),
      writeAttemptAssets(runnerTemp, "x64", "777", 2, "x64-a2"),
      writeAttemptAssets(runnerTemp, "arm64", "777", 1, "arm64-a1"),
      writeAttemptAssets(runnerTemp, "arm64", "777", 2, "arm64-a2"),
    ]);
    const result = runStage(workspace, runnerTemp, "777");
    assert.equal(result.status, 0, `${result.stdout}${result.stderr}`);
    const dist = path.join(workspace, "release", "distribution");
    assert.equal(
      await readFile(path.join(dist, "Aiden-Agent-0.70.0-amd64-linux.deb"), "utf8"),
      "deb-x64-a2",
    );
    assert.equal(
      await readFile(path.join(dist, "Aiden-Agent-0.70.0-aarch64-linux.rpm"), "utf8"),
      "rpm-arm64-a2",
    );
  } finally {
    await rm(fullRoot, { recursive: true, force: true });
  }

  // 3. Missing architecture, empty artifact directory, and duplicate staged assets fail closed.
  const errorRoot = await mkdtemp(path.join(os.tmpdir(), "aiden-publish-stage-errors-"));
  try {
    const missingWorkspace = path.join(errorRoot, "missing-ws");
    const missingTemp = path.join(errorRoot, "missing-temp");
    await mkdir(missingWorkspace, { recursive: true });
    await writeAttemptAssets(missingTemp, "x64", "555", 1, "x64-only");
    const missingResult = runStage(missingWorkspace, missingTemp, "555");
    assert.notEqual(missingResult.status, 0);
    assert.match(
      `${missingResult.stdout}${missingResult.stderr}`,
      /Missing verified Linux arm64 release artifact/u,
    );

    const emptyWorkspace = path.join(errorRoot, "empty-ws");
    const emptyTemp = path.join(errorRoot, "empty-temp");
    await mkdir(emptyWorkspace, { recursive: true });
    await writeAttemptAssets(emptyTemp, "x64", "555", 1, "x64-ok");
    await mkdir(path.join(emptyTemp, "release-linux", "release-linux-arm64-555-1"), {
      recursive: true,
    });
    const emptyResult = runStage(emptyWorkspace, emptyTemp, "555");
    assert.notEqual(emptyResult.status, 0);
    assert.match(`${emptyResult.stdout}${emptyResult.stderr}`, /is empty/u);

    const dupWorkspace = path.join(errorRoot, "dup-ws");
    const dupTemp = path.join(errorRoot, "dup-temp");
    await mkdir(path.join(dupWorkspace, "release", "distribution"), {
      recursive: true,
    });
    await writeFile(
      path.join(dupWorkspace, "release", "distribution", "latest-linux.yml"),
      "preexisting",
    );
    await writeAttemptAssets(dupTemp, "x64", "555", 1, "x64-dup");
    await writeAttemptAssets(dupTemp, "arm64", "555", 1, "arm64-dup");
    const dupResult = runStage(dupWorkspace, dupTemp, "555");
    assert.notEqual(dupResult.status, 0);
    assert.match(
      `${dupResult.stdout}${dupResult.stderr}`,
      /Duplicate staged release asset: latest-linux\.yml/u,
    );
  } finally {
    await rm(errorRoot, { recursive: true, force: true });
  }
});

test("coverage collection is enabled before positional test paths", async () => {
  const manifest = JSON.parse(await readFile(new URL("../package.json", import.meta.url), "utf8"));
  const command = manifest.scripts["test:coverage"].split(/\s+/u);
  const flag = command.indexOf("--experimental-test-coverage");
  const firstTest = command.findIndex((argument) => /\.test\.[cm]?[jt]sx?$/u.test(argument));
  assert.ok(flag > 0 && firstTest > flag, "Node coverage flags must precede test files");
});

function assertMacosReleaseProvenance(workflow) {
  const macJob = workflowJob(workflow, "release");
  assert.match(
    macJob,
    /^ {4}if: \$\{\{ vars\.RELEASES_ENABLED == 'true' && github\.ref == 'refs\/heads\/main'(?: && needs\.prepare\.outputs\.publish == 'true')? \}\}$/mu,
    "Non-main dispatches must not build or attest macOS releases",
  );
  assertJobPermissions(
    macJob,
    ["attestations: write", "contents: read", "id-token: write"],
    "macOS release job",
  );

  const expectedSubjects = [
    "release/distribution/*.dmg",
    "release/distribution/*.zip",
    "release/distribution/latest-mac.yml",
  ];
  const attestName = "Attest verified macOS packages and update feed";
  const attestation = workflowStep(macJob, attestName);
  assertPinnedAttestationStep(attestation, {
    expectedCondition:
      /^ {8}if: \$\{\{ github\.ref == 'refs\/heads\/main' && steps\.version\.outputs\.publish == 'true' \}\}$/mu,
    expectedSubjects,
  });

  const staging = workflowStep(macJob, "Stage verified macOS release assets");
  const staged = staging.match(/^ {10}path: \|\n((?: {12}[^\n]+\n)+)/mu)?.[1];
  assert.ok(staged, "macOS release staging must list explicit verified asset globs");
  assert.deepEqual(
    staged
      .trim()
      .split("\n")
      .map((line) => line.trim()),
    expectedSubjects,
    "Staged macOS assets must exactly match the attested subject classes",
  );
  assert.match(staging, /^ {8}if: \$\{\{ steps\.version\.outputs\.publish == 'true' \}\}$/mu);
  assert.doesNotMatch(staging, /continue-on-error:|always\(\)/u);

  const attestationPosition = macJob.indexOf(`- name: ${attestName}`);
  for (const predecessor of [
    "Build, sign, notarize, and verify distribution",
    "Verify the built app carries the analytics key",
    "Verify reboot-safe subagent migration in the signed app",
    "Verify diagnostics in the signed packaged app",
  ]) {
    const position = macJob.indexOf(`- name: ${predecessor}`);
    assert.ok(
      position >= 0 && position < attestationPosition,
      `${predecessor} must precede macOS attestation`,
    );
  }
  assert.ok(macJob.indexOf("- name: Stage verified macOS release assets") > attestationPosition);
}

function assertLinuxReleaseProvenance(workflow) {
  const linuxJob = workflowJob(workflow, "linux-release");
  assert.match(
    linuxJob,
    /^ {4}if: \$\{\{ vars\.RELEASES_ENABLED == 'true' && github\.ref == 'refs\/heads\/main'(?: && needs\.prepare\.outputs\.publish == 'true')? \}\}$/mu,
    "Non-main dispatches must not bypass provenance by skipping attestation",
  );
  assertJobPermissions(
    linuxJob,
    ["attestations: write", "contents: read", "id-token: write"],
    "Linux release job",
  );

  const name = "Attest verified Linux packages and update feeds";
  const attestation = workflowStep(linuxJob, name);
  const expectedSubjects = [
    "release/linux-distribution/*.AppImage",
    "release/linux-distribution/*.deb",
    "release/linux-distribution/*.rpm",
    "release/linux-distribution/latest-linux*.yml",
  ];
  assertPinnedAttestationStep(attestation, {
    expectedCondition:
      /^ {8}if: \$\{\{ github\.ref == 'refs\/heads\/main' && steps\.version\.outputs\.publish == 'true' \}\}$/mu,
    expectedSubjects,
  });

  const staging = workflowStep(linuxJob, "Stage verified Linux release assets");
  const staged = staging.match(/^ {10}path: \|\n((?: {12}[^\n]+\n)+)/mu)?.[1];
  assert.ok(staged);
  assert.deepEqual(
    staged
      .trim()
      .split("\n")
      .map((line) => line.trim()),
    expectedSubjects,
    "Staged Linux assets must exactly match the attested subject classes",
  );
  const attestationPosition = linuxJob.indexOf(`- name: ${name}`);
  for (const predecessor of [
    "Verify Linux contracts, diagnostics, and native helpers",
    "Build and verify Linux distributions",
    "Smoke the exact release GUI without a keyring session",
  ]) {
    const position = linuxJob.indexOf(`- name: ${predecessor}`);
    assert.ok(
      position >= 0 && position < attestationPosition,
      `${predecessor} must precede attestation`,
    );
  }
  assert.ok(linuxJob.indexOf("- name: Stage verified Linux release assets") > attestationPosition);
  assert.match(staging, /^ {8}if: \$\{\{ steps\.version\.outputs\.publish == 'true' \}\}$/mu);
  assert.doesNotMatch(staging, /continue-on-error:|always\(\)/u);
}

function assertPublishReleaseProvenance(workflow) {
  const publishJob = workflowJob(workflow, "publish");
  assert.match(
    publishJob,
    /^ {4}if: \$\{\{ vars\.RELEASES_ENABLED == 'true' && github\.ref == 'refs\/heads\/main'(?: && needs\.prepare\.outputs\.publish == 'true')? \}\}$/mu,
    "Non-main dispatches must not publish releases",
  );
  assertJobPermissions(
    publishJob,
    ["attestations: write", "contents: write", "id-token: write"],
    "Publish release job",
  );

  const prepare = workflowStep(publishJob, "Prepare verified release manifests");
  assert.match(prepare, /^ {8}if: \$\{\{ steps\.version\.outputs\.publish == 'true' \}\}$/mu);
  assert.match(
    prepare,
    /^ {8}run: bash scripts\/publish-github-release\.sh release\/distribution --prepare$/mu,
  );

  const attestName = "Attest release installer and checksums";
  const attestation = workflowStep(publishJob, attestName);
  assertPinnedAttestationStep(attestation, {
    expectedCondition:
      /^ {8}if: \$\{\{ github\.ref == 'refs\/heads\/main' && steps\.version\.outputs\.publish == 'true' \}\}$/mu,
    expectedSubjects: ["release/distribution/install.sh", "release/distribution/SHA256SUMS"],
  });

  const publish = workflowStep(publishJob, "Publish verified release assets");
  assert.match(publish, /^ {8}if: \$\{\{ steps\.version\.outputs\.publish == 'true' \}\}$/mu);
  assert.match(
    publish,
    /^ {8}run: bash scripts\/publish-github-release\.sh release\/distribution --publish$/mu,
  );
  assert.doesNotMatch(publish, /continue-on-error:|always\(\)/u);

  const orderedSteps = [
    "Download verified macOS release assets",
    "Download verified Linux release assets",
    "Stage newest verified Linux release assets",
    "Prepare verified release manifests",
    attestName,
    "Publish verified release assets",
  ];
  for (let index = 1; index < orderedSteps.length; index += 1) {
    const previous = publishJob.indexOf(`- name: ${orderedSteps[index - 1]}`);
    const current = publishJob.indexOf(`- name: ${orderedSteps[index]}`);
    assert.ok(
      previous >= 0 && current > previous,
      `${orderedSteps[index - 1]} must precede ${orderedSteps[index]}`,
    );
  }
}

function assertReleaseProvenance(workflow) {
  assertTopLevelReadOnlyPermissions(workflow, "release.yml");
  assertJobPermissions(
    workflowJob(workflow, "prepare"),
    ["contents: write"],
    "Release prepare job",
  );
  const parsed = parse(workflow);
  const writeJobs = Object.entries(parsed.jobs)
    .filter(([, job]) => job.permissions?.contents === "write")
    .map(([name]) => name);
  assert.deepEqual(
    writeJobs,
    ["prepare", "publish"],
    "Only jobs.prepare and jobs.publish may hold contents: write",
  );
  assertMacosReleaseProvenance(workflow);
  assertLinuxReleaseProvenance(workflow);
  assertPublishReleaseProvenance(workflow);
}

function assertServerBundleProvenance(workflow) {
  assertTopLevelReadOnlyPermissions(workflow, "server-bundle.yml");
  assert.match(workflow, /^ {2}workflow_dispatch:/mu, "server-bundle must support manual dispatch");
  assert.match(
    workflow,
    /^ {2}push:\n {4}branches:\n {6}- main\n/mu,
    "server-bundle must trigger on main-branch release pushes",
  );
  const bundleJob = workflowJob(workflow, "bundle");
  assert.match(
    bundleJob,
    /^ {4}if: \$\{\{ github\.ref == 'refs\/heads\/main' \}\}$/mu,
    "Keyed server bundle must run only on main",
  );
  assertJobPermissions(
    bundleJob,
    ["attestations: write", "contents: read", "id-token: write"],
    "Server bundle job",
  );
  for (const [platform, runner] of [
    ["linux-x64", "ubuntu-24.04"],
    ["linux-arm64", "ubuntu-24.04-arm"],
    ["darwin-arm64", "macos-26"],
  ]) {
    assert.match(
      bundleJob,
      new RegExp(`- platform: ${platform}\\n {12}runner: ${runner}`, "u"),
      `Server bundle matrix must include ${platform} on ${runner}`,
    );
  }

  const pack = workflowStep(bundleJob, "Pack the server");
  assert.match(
    pack,
    /npm prune --omit=dev --prefix packages\/cli/u,
    "Pack step must prune devDependencies before npm pack",
  );
  assert.match(
    pack,
    /npm pack \.\/packages\/cli --pack-destination "\$RUNNER_TEMP\/server-bundle"/u,
  );
  assert.match(pack, /sha256sum -- \*\.tgz > SHA256SUMS/u);
  assert.match(pack, /shasum -a 256 -- \*\.tgz > SHA256SUMS/u);

  const postPackVerifyName = "Verify packed server archive in isolation";
  const postPackVerify = workflowStep(bundleJob, postPackVerifyName);
  assert.match(postPackVerify, /AIDEN_ANALYTICS:\s*"0"/u);
  assert.match(postPackVerify, /node scripts\/verify-server-bundle\.mjs/u);
  assert.match(postPackVerify, /--expect-key/u);
  assert.doesNotMatch(postPackVerify, /continue-on-error:/u);

  const expectedSubjects = [
    "${{ runner.temp }}/server-bundle/*.tgz",
    "${{ runner.temp }}/server-bundle/SHA256SUMS",
  ];
  const attestName = "Attest keyed server package and checksums";
  const attestation = workflowStep(bundleJob, attestName);
  assertPinnedAttestationStep(attestation, {
    expectedCondition: /^ {8}if: \$\{\{ github\.ref == 'refs\/heads\/main' \}\}$/mu,
    expectedSubjects,
  });

  const upload = workflowStep(bundleJob, "Upload the server package");
  assert.match(
    upload,
    /^ {10}name: aiden-server-keyed-\$\{\{ matrix\.platform \}\}-\$\{\{ github\.sha \}\}-\$\{\{ github\.run_id \}\}-\$\{\{ github\.run_attempt \}\}$/mu,
  );
  const uploadedPaths = upload.match(/^ {10}path: \|\n((?: {12}[^\n]+\n)+)/mu)?.[1];
  assert.ok(uploadedPaths, "Server bundle upload must list explicit artifact paths");
  assert.deepEqual(
    uploadedPaths
      .trim()
      .split("\n")
      .map((line) => line.trim()),
    expectedSubjects,
  );
  assert.doesNotMatch(upload, /continue-on-error:|always\(\)|overwrite:\s*true/u);

  const orderedSteps = [
    "Build the keyed bundle",
    "Verify the bundle carries the key and starts",
    "Pack the server",
    postPackVerifyName,
    attestName,
    "Upload the server package",
  ];
  for (let index = 1; index < orderedSteps.length; index += 1) {
    const previous = bundleJob.indexOf(`- name: ${orderedSteps[index - 1]}`);
    const current = bundleJob.indexOf(`- name: ${orderedSteps[index]}`);
    assert.ok(
      previous >= 0 && current > previous,
      `${orderedSteps[index - 1]} must precede ${orderedSteps[index]}`,
    );
  }
}

test("release, server bundle, and Android attestations cover all 16 deliverables with scoped main-only permissions", async () => {
  const [releaseWorkflow, serverBundleWorkflow, ciWorkflow] = await Promise.all([
    readFile(releaseWorkflowUrl, "utf8"),
    readFile(serverBundleWorkflowUrl, "utf8"),
    readFile(workflowUrl, "utf8"),
  ]);
  assertReleaseProvenance(releaseWorkflow);
  assertServerBundleProvenance(serverBundleWorkflow);
  assertAndroidProvenance(ciWorkflow);
});

test("provenance policy rejects bypasses, incomplete subjects, ordering regressions, and permission escalations", async () => {
  const [releaseWorkflow, serverBundleWorkflow, ciWorkflow] = await Promise.all([
    readFile(releaseWorkflowUrl, "utf8"),
    readFile(serverBundleWorkflowUrl, "utf8"),
    readFile(workflowUrl, "utf8"),
  ]);

  const mutateJob = (workflow, jobId, transform) => {
    const original = workflowJob(workflow, jobId);
    const updated = transform(original);
    assert.notEqual(updated, original, `Mutation on ${jobId} produced no change`);
    return workflow.replace(original, updated);
  };

  for (const [name, mutate] of [
    [
      "top-level release contents: write",
      (source) =>
        source.replace("permissions:\n  contents: read", "permissions:\n  contents: write"),
    ],
    [
      "prepare extra write permission",
      (source) =>
        mutateJob(source, "prepare", (job) =>
          job.replace("      contents: write", "      contents: write\n      actions: write"),
        ),
    ],
    [
      "macOS moving action ref",
      (source) =>
        mutateJob(source, "release", (job) =>
          job.replace(
            "actions/attest@1e69f48acb82d1966a394da916b4c1698aa569d6",
            "actions/attest@v4",
          ),
        ),
    ],
    [
      "macOS branch dispatch bypass",
      (source) =>
        mutateJob(source, "release", (job) =>
          job.replace(
            "vars.RELEASES_ENABLED == 'true' && github.ref == 'refs/heads/main'",
            "vars.RELEASES_ENABLED == 'true'",
          ),
        ),
    ],
    [
      "macOS missing main-ref attestation guard",
      (source) =>
        mutateJob(source, "release", (job) =>
          job.replace(
            "github.ref == 'refs/heads/main' && steps.version.outputs.publish == 'true'",
            "steps.version.outputs.publish == 'true'",
          ),
        ),
    ],
    [
      "macOS unnecessary content writes",
      (source) =>
        mutateJob(source, "release", (job) =>
          job.replace("      contents: read", "      contents: write"),
        ),
    ],
    [
      "macOS missing DMG subject",
      (source) =>
        mutateJob(source, "release", (job) =>
          job.replace("            release/distribution/*.dmg\n", ""),
        ),
    ],
    [
      "macOS missing ZIP subject",
      (source) =>
        mutateJob(source, "release", (job) =>
          job.replace("            release/distribution/*.zip\n", ""),
        ),
    ],
    [
      "macOS missing latest-mac.yml subject",
      (source) =>
        mutateJob(source, "release", (job) =>
          job.replace("            release/distribution/latest-mac.yml\n", ""),
        ),
    ],
    [
      "macOS broad directory staging",
      (source) =>
        mutateJob(source, "release", (job) =>
          job.replace(
            "          path: |\n            release/distribution/*.dmg\n            release/distribution/*.zip\n            release/distribution/latest-mac.yml",
            "          path: release/distribution",
          ),
        ),
    ],
    [
      "macOS attestation before packaged diagnostics",
      (source) =>
        mutateJob(source, "release", (job) => {
          const step = workflowStep(job, "Attest verified macOS packages and update feed");
          return job
            .replace(step, "")
            .replace(
              "      - name: Verify diagnostics in the signed packaged app",
              `${step}      - name: Verify diagnostics in the signed packaged app`,
            );
        }),
    ],
    [
      "Linux moving action ref",
      (source) =>
        mutateJob(source, "linux-release", (job) =>
          job.replace(
            "actions/attest@1e69f48acb82d1966a394da916b4c1698aa569d6",
            "actions/attest@v4",
          ),
        ),
    ],
    [
      "Linux branch dispatch bypass",
      (source) =>
        mutateJob(source, "linux-release", (job) =>
          job.replace(
            "vars.RELEASES_ENABLED == 'true' && github.ref == 'refs/heads/main'",
            "vars.RELEASES_ENABLED == 'true'",
          ),
        ),
    ],
    [
      "Linux missing publish gate",
      (source) =>
        mutateJob(source, "linux-release", (job) =>
          job.replace(
            "github.ref == 'refs/heads/main' && steps.version.outputs.publish == 'true'",
            "github.ref == 'refs/heads/main'",
          ),
        ),
    ],
    [
      "Linux unnecessary content writes",
      (source) =>
        mutateJob(source, "linux-release", (job) =>
          job.replace("      contents: read", "      contents: write"),
        ),
    ],
    [
      "Linux extra metadata permission",
      (source) =>
        mutateJob(source, "linux-release", (job) =>
          job.replace(
            "      attestations: write",
            "      attestations: write\n      artifact-metadata: write",
          ),
        ),
    ],
    [
      "Linux missing RPM subject",
      (source) =>
        mutateJob(source, "linux-release", (job) =>
          job.replace("            release/linux-distribution/*.rpm\n", ""),
        ),
    ],
    [
      "Linux broad subject wildcard",
      (source) =>
        mutateJob(source, "linux-release", (job) =>
          job.replace(
            "            release/linux-distribution/*.AppImage",
            "            release/linux-distribution/*",
          ),
        ),
    ],
    [
      "Linux custom predicate",
      (source) =>
        mutateJob(source, "linux-release", (job) =>
          job.replace(
            "          create-storage-record: false",
            "          predicate-type: https://example.invalid/custom\n          predicate: '{}'\n          create-storage-record: false",
          ),
        ),
    ],
    [
      "Linux registry publication",
      (source) =>
        mutateJob(source, "linux-release", (job) =>
          job.replace("          push-to-registry: false", "          push-to-registry: true"),
        ),
    ],
    [
      "Linux ignored attestation failure",
      (source) =>
        mutateJob(source, "linux-release", (job) =>
          job.replace(
            "        uses: actions/attest@",
            "        continue-on-error: true\n        uses: actions/attest@",
          ),
        ),
    ],
    [
      "Linux missing smoke gate",
      (source) =>
        mutateJob(source, "linux-release", (job) =>
          job.replace(
            "      - name: Smoke the exact release GUI without a keyring session",
            "      - name: Removed smoke",
          ),
        ),
    ],
    [
      "Linux attestation before smoke",
      (source) =>
        mutateJob(source, "linux-release", (job) => {
          const step = workflowStep(job, "Attest verified Linux packages and update feeds");
          return job
            .replace(step, "")
            .replace(
              "      - name: Smoke the exact release GUI without a keyring session",
              `${step}      - name: Smoke the exact release GUI without a keyring session`,
            );
        }),
    ],
    [
      "publish missing main-ref attestation guard",
      (source) =>
        mutateJob(source, "publish", (job) =>
          job.replace(
            "github.ref == 'refs/heads/main' && steps.version.outputs.publish == 'true'",
            "steps.version.outputs.publish == 'true'",
          ),
        ),
    ],
    [
      "publish missing install.sh subject",
      (source) =>
        mutateJob(source, "publish", (job) =>
          job.replace("            release/distribution/install.sh\n", ""),
        ),
    ],
    [
      "publish missing SHA256SUMS subject",
      (source) =>
        mutateJob(source, "publish", (job) =>
          job.replace("            release/distribution/SHA256SUMS\n", ""),
        ),
    ],
    [
      "publish attestation after release creation",
      (source) =>
        mutateJob(source, "publish", (job) => {
          const step = workflowStep(job, "Attest release installer and checksums");
          const publishStep = workflowStep(job, "Publish verified release assets");
          return job.replace(step, "").replace(publishStep, `${publishStep}\n${step}`);
        }),
    ],
    [
      "publish unsplit script invocation",
      (source) =>
        mutateJob(source, "publish", (job) =>
          job.replace(
            "run: bash scripts/publish-github-release.sh release/distribution --publish",
            "run: bash scripts/publish-github-release.sh release/distribution",
          ),
        ),
    ],
  ]) {
    assert.throws(() => assertReleaseProvenance(mutate(releaseWorkflow)), undefined, name);
  }

  for (const [name, mutate] of [
    [
      "server-bundle top-level contents: write",
      (source) =>
        source.replace("permissions:\n  contents: read", "permissions:\n  contents: write"),
    ],
    [
      "server-bundle job contents: write",
      (source) =>
        mutateJob(source, "bundle", (job) =>
          job.replace("      contents: read", "      contents: write"),
        ),
    ],
    [
      "server-bundle missing main-ref guard on attestation",
      (source) =>
        mutateJob(source, "bundle", (job) =>
          job.replace("        if: ${{ github.ref == 'refs/heads/main' }}\n", ""),
        ),
    ],
    [
      "server-bundle missing SHA256SUMS generation",
      (source) =>
        mutateJob(source, "bundle", (job) =>
          job.replace("sha256sum -- *.tgz > SHA256SUMS", "true"),
        ),
    ],
    [
      "server-bundle missing tarball subject",
      (source) =>
        mutateJob(source, "bundle", (job) =>
          job.replace("            ${{ runner.temp }}/server-bundle/*.tgz\n", ""),
        ),
    ],
    [
      "server-bundle missing SHA256SUMS subject",
      (source) =>
        mutateJob(source, "bundle", (job) =>
          job.replace("            ${{ runner.temp }}/server-bundle/SHA256SUMS\n", ""),
        ),
    ],
    [
      "server-bundle upload missing SHA256SUMS",
      (source) =>
        mutateJob(source, "bundle", (job) =>
          job.replace(
            "          path: |\n            ${{ runner.temp }}/server-bundle/*.tgz\n            ${{ runner.temp }}/server-bundle/SHA256SUMS",
            "          path: ${{ runner.temp }}/server-bundle/*.tgz",
          ),
        ),
    ],
    [
      "server-bundle missing devDependencies prune",
      (source) =>
        mutateJob(source, "bundle", (job) =>
          job.replace("          npm prune --omit=dev --prefix packages/cli\n", ""),
        ),
    ],
    [
      "server-bundle missing isolated post-pack verification",
      (source) =>
        mutateJob(source, "bundle", (job) => {
          const step = workflowStep(job, "Verify packed server archive in isolation");
          return job.replace(step, "");
        }),
    ],
    [
      "server-bundle attestation before isolated post-pack verification",
      (source) =>
        mutateJob(source, "bundle", (job) => {
          const verify = workflowStep(job, "Verify packed server archive in isolation");
          const attest = workflowStep(job, "Attest keyed server package and checksums");
          return job.replace(verify, "").replace(attest, `${attest}\n${verify}`);
        }),
    ],
    [
      "server-bundle attestation after upload",
      (source) =>
        mutateJob(source, "bundle", (job) => {
          const step = workflowStep(job, "Attest keyed server package and checksums");
          const upload = workflowStep(job, "Upload the server package");
          return job.replace(step, "").replace(upload, `${upload}\n${step}`);
        }),
    ],
  ]) {
    assert.throws(
      () => assertServerBundleProvenance(mutate(serverBundleWorkflow)),
      undefined,
      name,
    );
  }

  for (const [name, mutate] of [
    [
      "ci top-level contents: write",
      (source) =>
        source.replace("permissions:\n  contents: read", "permissions:\n  contents: write"),
    ],
    [
      "android-verify job contents: write",
      (source) =>
        mutateJob(source, "android-verify", (job) =>
          job.replace("      contents: read", "      contents: write"),
        ),
    ],
    [
      "android-ui job contents: write",
      (source) =>
        mutateJob(source, "android-ui", (job) =>
          job.replace("      contents: read", "      contents: write"),
        ),
    ],
    [
      "android-ui missing numShards argument",
      (source) =>
        mutateJob(source, "android-ui", (job) =>
          job.replace(" -Pandroid.testInstrumentationRunnerArguments.numShards=3", ""),
        ),
    ],
    [
      "android PR attestation leak",
      (source) =>
        mutateJob(source, "android-verify", (job) => {
          const step = workflowStep(job, "Attest installable debug APK and checksum");
          return job.replace(
            step,
            step.replace(
              "github.event_name == 'push' && github.ref == 'refs/heads/main'",
              "github.ref == 'refs/heads/main'",
            ),
          );
        }),
    ],
    [
      "android missing main-ref guard",
      (source) =>
        mutateJob(source, "android-verify", (job) => {
          const step = workflowStep(job, "Attest installable debug APK and checksum");
          return job.replace(
            step,
            step.replace(
              "github.event_name == 'push' && github.ref == 'refs/heads/main'",
              "github.event_name == 'push'",
            ),
          );
        }),
    ],
    [
      "android checksum records nested build path instead of basename",
      (source) =>
        mutateJob(source, "android-verify", (job) =>
          job.replace(
            "(cd app/build/outputs/apk/debug && sha256sum -- app-debug.apk > app-debug.apk.sha256)",
            "sha256sum app/build/outputs/apk/debug/app-debug.apk > app/build/outputs/apk/debug/app-debug.apk.sha256",
          ),
        ),
    ],
    [
      "android missing APK subject",
      (source) =>
        mutateJob(source, "android-verify", (job) =>
          job.replace("            android/app/build/outputs/apk/debug/app-debug.apk\n", ""),
        ),
    ],
    [
      "android missing checksum subject",
      (source) =>
        mutateJob(source, "android-verify", (job) =>
          job.replace("            android/app/build/outputs/apk/debug/app-debug.apk.sha256\n", ""),
        ),
    ],
    [
      "android attestation before checksum generation",
      (source) =>
        mutateJob(source, "android-verify", (job) => {
          const step = workflowStep(job, "Attest installable debug APK and checksum");
          return job
            .replace(step, "")
            .replace(
              "      - name: Record APK checksum",
              `${step}      - name: Record APK checksum`,
            );
        }),
    ],
  ]) {
    assert.throws(() => assertAndroidProvenance(mutate(ciWorkflow)), undefined, name);
  }
});

test("CI supersedes older PR and merge-group runs, isolates main pushes and dispatches, and keeps portable static checks on Linux", async () => {
  const workflow = parse(await readFile(workflowUrl, "utf8"));
  const packageJson = JSON.parse(await readFile(packageJsonUrl, "utf8"));
  assert.equal(
    workflow.concurrency["cancel-in-progress"],
    "${{ github.event_name == 'pull_request' || github.event_name == 'merge_group' }}",
  );
  assert.equal(
    workflow.concurrency.group,
    "ci-${{ (github.event_name == 'pull_request' || github.event_name == 'merge_group') && github.ref || github.run_id }}",
  );
  assert.equal(workflow.jobs.static["runs-on"], "ubuntu-24.04");
  const staticSteps = workflow.jobs.static.steps;
  const expectedParallelStaticCommands = [
    "npm run type-check",
    "npm run type-check:e2e",
    "npm --prefix packages/cli run type-check",
    "npm run check:rust",
    "npm run lint -- --cache --cache-location .eslintcache --cache-strategy content",
    "npm run check:aiden-rules",
    "npm run check:frozen-migrations",
    "npm run check:knip",
  ];
  const waitAllIndex = staticSteps.findIndex((step) =>
    Object.prototype.hasOwnProperty.call(step, "wait-all"),
  );
  assert.ok(waitAllIndex >= 0, "static must include a wait-all step for background checks");
  for (const command of expectedParallelStaticCommands) {
    const stepIndex = staticSteps.findIndex((step) => step.run === command);
    assert.ok(stepIndex >= 0, `static must include step: ${command}`);
    assert.equal(
      staticSteps[stepIndex].background,
      true,
      `static step "${command}" must run with background: true`,
    );
    assert.ok(stepIndex < waitAllIndex, `static step "${command}" must precede wait-all barrier`);
  }
  const lintStep = staticSteps.find((step) => step.name === "Verify lint");
  assert.match(
    String(lintStep?.run ?? ""),
    /--cache-strategy\s+content\b/u,
    "cached CI lint step must use --cache-strategy content so fresh checkouts hit .eslintcache by file content hash instead of mtime",
  );
  const cliInstallIndex = staticSteps.findIndex(
    (step) => step.run === "npm --prefix packages/cli ci",
  );
  const cliTypeCheckIndex = staticSteps.findIndex(
    (step) => step.run === "npm --prefix packages/cli run type-check",
  );
  assert.ok(
    cliInstallIndex >= 0 && cliInstallIndex < cliTypeCheckIndex,
    "static must install packages/cli before CLI type-check",
  );
  assert.equal(staticSteps[cliInstallIndex].if, "${{ needs.changes.outputs.cli == 'true' }}");
  assert.equal(staticSteps[cliTypeCheckIndex].if, "${{ needs.changes.outputs.cli == 'true' }}");
  assert.match(packageJson.scripts["type-check"], /\btsc --noEmit\b/u);
  assert.match(packageJson.scripts["type-check"], /\bnpm run type-check:scripts\b/u);
  assert.match(
    packageJson.scripts["type-check:main"],
    /\btsc --noEmit --project tsconfig\.main\.json$/u,
  );
  assert.match(
    packageJson.scripts["type-check:renderer"],
    /\btsc --noEmit --project tsconfig\.renderer\.json$/u,
  );
  assert.match(
    packageJson.scripts["type-check:scripts"],
    /\btsc --noEmit --project scripts\/tsconfig\.json$/u,
  );
  assert.match(
    packageJson.scripts["type-check:e2e"],
    /\btsc --noEmit --project tests\/e2e\/tsconfig\.json$/u,
  );
  assert.match(packageJson.scripts["test:cli"], /\bnpm --prefix packages\/cli run type-check\b/u);
  for (const [name, job] of Object.entries(workflow.jobs))
    assert.ok(job["timeout-minutes"] > 0, name);
  assert.equal(workflow.jobs.timings.if, "${{ always() && !cancelled() }}");
  assert.equal(workflow.jobs.timings["continue-on-error"], true);
  assert.equal(workflow.jobs.timings.permissions.actions, "read");
  assert.deepEqual(workflow.jobs.timings.needs, ["required", "linux-required"]);
});

test("CLI package version stays synchronized with root package.json", async () => {
  const rootManifest = JSON.parse(await readFile(packageJsonUrl, "utf8"));
  const cliManifest = JSON.parse(
    await readFile(new URL("../packages/cli/package.json", import.meta.url), "utf8"),
  );
  assert.equal(
    cliManifest.version,
    rootManifest.version,
    "packages/cli/package.json version must match root package.json",
  );
});

test("CLI lint runs from the repository root in test:cli, server-bundle.yml, and packages/cli/Dockerfile", async () => {
  const packageJson = JSON.parse(await readFile(packageJsonUrl, "utf8"));
  assert.match(packageJson.scripts["test:cli"], /\bnpm --prefix packages\/cli run lint\b/u);
  const cliPackageJson = JSON.parse(
    await readFile(new URL("../packages/cli/package.json", import.meta.url), "utf8"),
  );
  assert.match(cliPackageJson.scripts?.lint ?? "", /^cd \.\.\/\.\. && eslint packages\/cli$/u);
  const serverBundleWorkflow = parse(await readFile(serverBundleWorkflowUrl, "utf8"));
  const bundleSteps = serverBundleWorkflow.jobs.bundle.steps;
  const bundleInstallIndex = bundleSteps.findIndex((step) =>
    step.run?.includes("npm ci --prefix packages/cli"),
  );
  const bundleLintIndex = bundleSteps.findIndex(
    (step) => step.run === "npm --prefix packages/cli run lint",
  );
  const bundleTypeCheckIndex = bundleSteps.findIndex(
    (step) => step.run === "npm --prefix packages/cli run type-check",
  );
  const bundleBuildIndex = bundleSteps.findIndex((step) => step.run === "npm run cli:dist");
  assert.ok(
    bundleInstallIndex >= 0 &&
      bundleInstallIndex < bundleLintIndex &&
      bundleLintIndex < bundleBuildIndex,
    "server-bundle.yml must run packages/cli lint after install and before building cli:dist",
  );
  assert.ok(
    bundleInstallIndex >= 0 &&
      bundleInstallIndex < bundleTypeCheckIndex &&
      bundleTypeCheckIndex < bundleBuildIndex,
    "server-bundle.yml must run packages/cli type-check after install and before building cli:dist",
  );
  const cliDockerfile = await readFile(
    new URL("../packages/cli/Dockerfile", import.meta.url),
    "utf8",
  );
  const copyConfigIndex = cliDockerfile.search(/^COPY\s+.*\beslint\.config\.js\b/mu);
  const dockerLintIndex = cliDockerfile.search(/\bnpm run lint --prefix packages\/cli\b/u);
  const dockerBuildIndex = cliDockerfile.search(/\bnpm run build --prefix packages\/cli\b/u);
  assert.ok(
    copyConfigIndex >= 0 && copyConfigIndex < dockerLintIndex && dockerLintIndex < dockerBuildIndex,
    "packages/cli/Dockerfile must copy eslint.config.js and run packages/cli lint before building",
  );
});

test("verify:static, type-check heap limits, and contributor docs stay in parity with ci.yml static and policy gates", async () => {
  const workflow = parse(await readFile(workflowUrl, "utf8"));
  const releaseWorkflow = parse(await readFile(releaseWorkflowUrl, "utf8"));
  const manifest = JSON.parse(await readFile(new URL("../package.json", import.meta.url), "utf8"));
  const { scripts, dependencies = {}, devDependencies = {} } = manifest;

  for (const [label, job] of [
    ["ci.yml jobs.policy", workflow.jobs.policy],
    ["ci.yml jobs.unit", workflow.jobs.unit],
    ["release.yml jobs.unit", releaseWorkflow.jobs.unit],
  ]) {
    const checkoutStep = job.steps.find((step) => step.uses?.startsWith("actions/checkout@"));
    assert.ok(checkoutStep, `${label} must check out source`);
    assert.equal(checkoutStep.with?.["fetch-depth"], 0, `${label} must fetch full commit history`);
    assert.equal(checkoutStep.with?.filter, "blob:none", `${label} must use blobless clone`);
  }

  const prefixedCiGateMap = new Map([["packages/cli:type-check", "type-check:cli"]]);
  const extractNpmRunScripts = (job) =>
    job.steps.flatMap((step) => {
      const gates = [];
      for (const rawLine of String(step.run ?? "").split(/\r?\n/u)) {
        const line = rawLine.trim();
        if (!line || line.startsWith("#")) continue;
        for (const segment of line.split("&&")) {
          const match = segment
            .trim()
            .match(/^npm(?:\s+--prefix\s+([^\s]+))?\s+run\s+([\w:-]+)(?:\s+--\s+.*)?$/u);
          if (!match) continue;
          const [, prefix, scriptName] = match;
          if (!prefix) {
            gates.push(scriptName);
            continue;
          }
          const normalizedPrefix = prefix.replaceAll("\\", "/").replace(/^\.\//u, "");
          const key = `${normalizedPrefix}:${scriptName}`;
          gates.push(prefixedCiGateMap.get(key) ?? key);
        }
      }
      return gates;
    });

  const ciStaticAndPolicyGates = [
    ...extractNpmRunScripts(workflow.jobs.policy),
    ...extractNpmRunScripts(workflow.jobs.static),
  ];
  assert.deepEqual(ciStaticAndPolicyGates, [
    "test:ci-policy",
    "format:check",
    "type-check",
    "type-check:e2e",
    "type-check:cli",
    "check:rust",
    "lint",
    "check:aiden-rules",
    "check:frozen-migrations",
    "check:knip",
  ]);

  const { STATIC_VERIFICATION_GATES } = await import("./run-verify-static.mjs");
  assert.equal(scripts["verify:static"], "node scripts/run-verify-static.mjs");
  assert.equal(scripts["type-check:cli"], "node scripts/run-cli-type-check.mjs");
  assert.equal(scripts["check:rust"], "node scripts/check-rust-static.mjs");
  assert.deepEqual(STATIC_VERIFICATION_GATES, ciStaticAndPolicyGates);
  assert.equal(scripts.prepare, "node scripts/install-git-hooks.mjs");
  for (const forbiddenPkg of ["husky", "lefthook", "simple-git-hooks", "lint-staged"]) {
    assert.equal(
      forbiddenPkg in dependencies,
      false,
      `${forbiddenPkg} must not be in dependencies`,
    );
    assert.equal(
      forbiddenPkg in devDependencies,
      false,
      `${forbiddenPkg} must not be in devDependencies`,
    );
  }

  assert.match(
    scripts["type-check"] ?? "",
    /--max-old-space-size=6144/u,
    "type-check must set 6144 MB heap limit",
  );
  for (const scriptName of [
    "type-check:main",
    "type-check:renderer",
    "type-check:scripts",
    "type-check:e2e",
  ]) {
    assert.match(
      scripts[scriptName] ?? "",
      /--max-old-space-size=4096/u,
      `${scriptName} must set 4096 MB heap limit`,
    );
  }
  const { CLI_HEAP_FLAG } = await import("./run-cli-type-check.mjs");
  assert.equal(
    CLI_HEAP_FLAG,
    "--max-old-space-size=4096",
    "type-check:cli must set 4096 MB heap limit",
  );
  const cliManifest = JSON.parse(
    await readFile(new URL("../packages/cli/package.json", import.meta.url), "utf8"),
  );
  assert.equal(
    cliManifest.scripts?.["type-check"],
    "tsc --noEmit",
    "packages/cli type-check script must run tsc --noEmit",
  );

  const releaseTypeCheckStep = releaseWorkflow.jobs["macos-build"].steps.find(
    (step) => step.name === "Verify TypeScript",
  );
  assert.ok(releaseTypeCheckStep, "release.yml must include Verify TypeScript step");
  assert.equal(releaseTypeCheckStep.run, "npm run type-check");
  assert.equal(releaseTypeCheckStep.env?.NODE_OPTIONS, undefined);

  for (const docPath of ["../AGENTS.md", "../CONTRIBUTING.md", "../docs/development.md"]) {
    const content = await readFile(new URL(docPath, import.meta.url), "utf8");
    assert.match(content, /\bverify:static\b/u, `${docPath} must document verify:static`);
    assert.match(content, /\.githooks\b/u, `${docPath} must document .githooks`);
    for (const gate of ciStaticAndPolicyGates) {
      assert.ok(content.includes(gate), `${docPath} must document ${gate}`);
    }
  }

  const hooksDoc = await readFile(new URL("../docs/hooks.md", import.meta.url), "utf8");
  assert.match(hooksDoc, /\.githooks\b/u, "docs/hooks.md must clarify repository .githooks");
  assert.match(hooksDoc, /\bverify:static\b/u, "docs/hooks.md must reference verify:static");
  for (const gate of ciStaticAndPolicyGates) {
    assert.ok(hooksDoc.includes(gate), `docs/hooks.md must document ${gate}`);
  }
});

test("pre-commit shouldRunCiPolicy covers every policy surface enforced by test:ci-policy", async () => {
  const { shouldRunCiPolicy } = await import("./run-pre-commit.mjs");
  const modified = (stagedPath) => ({
    present: new Map([[stagedPath, { status: "M", mode: "100644" }]]),
    deleted: new Set(),
  });
  const added = (stagedPath) => ({
    present: new Map([[stagedPath, { status: "A", mode: "100644" }]]),
    deleted: new Set(),
  });

  const mustTriggerModified = [
    "eslint.config.js",
    "eslint.config.mjs",
    "eslint.config.cjs",
    ".oxfmtrc.json",
    ".oxfmtrc.jsonc",
    ".git-blame-ignore-revs",
    "tests/e2e/settings-unification.spec.ts",
    "tests/e2e/nested/feature.spec.ts",
    "packages/cli/package.json",
    "packages/cli/package-lock.json",
    "packages/cli/Dockerfile",
    "packages/cli/Dockerfile.dockerignore",
    "website/package.json",
    "native/linux-managed-payload/Cargo.toml",
    "native/linux-managed-payload/Cargo.lock",
    "native/apple-foundation-models/Package.swift",
    "ios/AidenOnTheGoUITests/LaunchTests.swift",
    "tools/uncovered.ts",
    "benchmarks/uncovered.mts",
    "packages/cli/scripts/uncovered.ts",
  ];
  for (const stagedPath of mustTriggerModified) {
    assert.equal(
      shouldRunCiPolicy(modified(stagedPath)),
      true,
      `Expected modified ${stagedPath} to trigger test:ci-policy in pre-commit`,
    );
  }
  assert.equal(
    shouldRunCiPolicy(added("tools/new-uncovered.cts")),
    true,
    "Expected added uncovered .cts file to trigger test:ci-policy in pre-commit",
  );

  const shouldNotTriggerModified = [
    "main/services/example.ts",
    "renderer/components/example.tsx",
    "packages/cli/src/example.ts",
    "website/src/App.tsx",
    "website/vite.config.ts",
    "resources/design-app-template/src/App.tsx",
    "tests/fixtures/sample-app/src/index.ts",
    "README.md",
  ];
  for (const stagedPath of shouldNotTriggerModified) {
    assert.equal(
      shouldRunCiPolicy(modified(stagedPath)),
      false,
      `Did not expect ordinary modified ${stagedPath} to trigger test:ci-policy`,
    );
  }
});

test("every git-tracked TypeScript file belongs to a CI-checked tsconfig.json project", () => {
  const gitLs = spawnSync("git", ["ls-files", "-z"], {
    cwd: repoRoot,
    encoding: "utf8",
    maxBuffer: 16 * 1024 * 1024,
  });
  assert.equal(gitLs.status, 0, gitLs.stderr);
  const trackedPaths = gitLs.stdout.split("\0").filter(Boolean);
  assert.ok(trackedPaths.length > 0, "git ls-files returned no tracked files");
  assertAllTrackedTypeScriptFilesCovered(repoRoot, trackedPaths);
});

test("local split tsconfig.main.json and tsconfig.renderer.json parse cleanly and cover root tsconfig.json", () => {
  const rootCovered = [...collectCoveredTypeScriptFiles(repoRoot, ["tsconfig.json"])].sort();
  const splitCovered = [...collectCoveredTypeScriptFiles(repoRoot, LOCAL_SPLIT_TSCONFIGS)].sort();
  assert.deepEqual(
    splitCovered,
    rootCovered,
    "tsconfig.main.json + tsconfig.renderer.json must cover the exact same files as root tsconfig.json",
  );

  const seenBuildInfo = new Set();
  for (const relativeConfig of ["tsconfig.json", ...LOCAL_SPLIT_TSCONFIGS]) {
    const configPath = path.resolve(repoRoot, relativeConfig);
    const readResult = ts.readConfigFile(configPath, ts.sys.readFile);
    assert.equal(readResult.error, undefined, `Failed to read ${relativeConfig}`);
    const parsed = ts.parseJsonConfigFileContent(
      readResult.config,
      ts.sys,
      path.dirname(configPath),
      undefined,
      configPath,
    );
    assert.equal(parsed.options.incremental, true, `${relativeConfig} must enable incremental`);
    assert.ok(
      typeof parsed.options.tsBuildInfoFile === "string" &&
        parsed.options.tsBuildInfoFile.includes("build/tsbuildinfo/"),
      `${relativeConfig} must write tsBuildInfoFile under build/tsbuildinfo/`,
    );
    assert.equal(
      seenBuildInfo.has(parsed.options.tsBuildInfoFile),
      false,
      `${relativeConfig} must use a distinct tsBuildInfoFile`,
    );
    seenBuildInfo.add(parsed.options.tsBuildInfoFile);
  }
});

test("orphan TypeScript policy rejects uncovered tracked .ts and .mts paths", async () => {
  const tempRoot = await mkdtemp(path.join(os.tmpdir(), "aiden-tsconfig-policy-"));
  try {
    for (const relativeConfig of CI_CHECKED_TSCONFIGS) {
      const sourcePath = path.join(repoRoot, relativeConfig);
      const targetPath = path.join(tempRoot, relativeConfig);
      await mkdir(path.dirname(targetPath), { recursive: true });
      await writeFile(targetPath, await readFile(sourcePath, "utf8"));
    }
    const baselineCovered = [
      "main/covered.ts",
      "renderer/covered.ts",
      "scripts/covered.mts",
      "docs/research/covered.ts",
      "tests/generative-ui/covered.spec.ts",
      "packages/cli/src/covered.ts",
      "website/src/covered.ts",
      "website/vite.config.ts",
    ];
    for (const relativeFile of baselineCovered) {
      const targetPath = path.join(tempRoot, relativeFile);
      await mkdir(path.dirname(targetPath), { recursive: true });
      await writeFile(targetPath, "export const ok = 1;\n");
    }
    assertAllTrackedTypeScriptFilesCovered(tempRoot, baselineCovered);

    for (const orphanPath of ["tools/uncovered.ts", "benchmarks/uncovered.mts"]) {
      const targetPath = path.join(tempRoot, orphanPath);
      await mkdir(path.dirname(targetPath), { recursive: true });
      await writeFile(targetPath, "export const orphan = 1;\n");
      assert.throws(
        () => assertAllTrackedTypeScriptFilesCovered(tempRoot, [...baselineCovered, orphanPath]),
        (error) => error instanceof assert.AssertionError && error.message.includes(orphanPath),
        `Expected uncovered path ${orphanPath} to fail policy check`,
      );
    }
  } finally {
    await rm(tempRoot, { recursive: true, force: true });
  }
});

test("iOS-only PRs retain shipping and TestFlight policy checks when desktop lanes skip", async () => {
  const { jobs } = parse(await readFile(workflowUrl, "utf8"));
  const selection = "${{ needs.changes.outputs.desktop == 'false' }}";
  const steps = jobs.ios.steps;
  const install = steps.findIndex((step) => step.name === "Install iOS policy dependencies");
  const policies = steps.findIndex((step) => step.run === "npm run test:ios-release");
  const setup = steps.findIndex((step) => step.uses?.startsWith("actions/setup-node@"));
  assert.ok(setup >= 0 && setup < install && install < policies);
  for (const index of [setup, install, policies]) assert.equal(steps[index].if, selection);
  assert.equal(steps[install].run, "npm ci");
  const registry = readRegistry();
  assert.ok(registry.lanes.some((lane) => lane.preserved.includes("ios-release-policy")));
});

test("the Xcode 27 iOS check never gates a PR or release builds", async () => {
  const { jobs } = parse(await readFile(workflowUrl, "utf8"));
  assert.equal(jobs.ios["runs-on"], "macos-26");
  assert.equal(jobs.ios.env.DEVELOPER_DIR, "/Applications/Xcode_26.6.app/Contents/Developer");
  assert.equal(jobs.ios["continue-on-error"], undefined, "the Xcode 26.6 job must stay blocking");
  assert.equal(
    jobs["ios-27"],
    undefined,
    "ios-27 must live in ios-xcode27-nightly.yml rather than consuming PR macOS slots in ci.yml",
  );
  assert.ok(
    !jobs.required.needs.includes("ios-27"),
    "the required gate must not wait on the preview job",
  );
  assert.ok(!("ios-27" in REQUIRED_JOB_RULES));

  const previewWorkflow = parse(await readFile(iosXcode27WorkflowUrl, "utf8"));
  assert.deepEqual(previewWorkflow.permissions, { contents: "read" });
  assert.ok(
    Array.isArray(previewWorkflow.on?.schedule) && previewWorkflow.on.schedule.length > 0,
    "ios-xcode27-nightly.yml must run on a schedule",
  );
  assert.ok("workflow_dispatch" in (previewWorkflow.on ?? {}));
  assert.deepEqual(previewWorkflow.on?.push?.branches, ["main"]);
  assert.deepEqual(previewWorkflow.on?.push?.paths, [
    "ios/**",
    "protocol/**",
    ".github/workflows/ios-xcode27-nightly.yml",
  ]);
  const preview = previewWorkflow.jobs["ios-27"];
  assert.ok(preview, "ios-xcode27-nightly.yml must define ios-27");
  assert.equal(preview["runs-on"], "xcode-27");
  assert.equal(preview.env.DEVELOPER_DIR, "/Applications/Xcode_27.1.app/Contents/Developer");
  assert.equal(
    preview["continue-on-error"],
    undefined,
    "standalone nightly Xcode 27 workflow must fail red rather than masking failures with continue-on-error: true",
  );
  const commands = (job) =>
    job.steps.filter((step) => step.run?.includes("xcodebuild")).map((step) => step.run);
  assert.deepEqual(
    commands(preview),
    commands(jobs.ios),
    "the preview runs the same xcodebuild steps",
  );
  const upload = (job) =>
    job.steps.find((step) => step.uses?.startsWith("actions/upload-artifact@"));
  assert.equal(upload(preview).uses, upload(jobs.ios).uses);
  assert.notEqual(
    upload(preview).with.name,
    upload(jobs.ios).with.name,
    "result artifacts must not collide",
  );
});

test("foreground Electron smoke is a required package command in desktop verification", async () => {
  const { scripts } = JSON.parse(
    await readFile(new URL("../package.json", import.meta.url), "utf8"),
  );
  const { jobs } = parse(await readFile(workflowUrl, "utf8"));
  const command = "test:foreground-file-tools:electron";
  assert.ok(scripts[command], "Electron smoke must be runnable from the package manifest");
  const smoke = jobs.verify.steps.find((step) => step.run === `npm run ${command}`);
  assert.ok(smoke, "Desktop CI must execute the foreground runtime assertions");
  assert.notEqual(smoke["continue-on-error"], true, "Smoke failures must fail CI");
  assert.equal(smoke.if, undefined, "Every desktop verification run must execute the smoke");
});

test("Linux required contexts exist for scoped PRs and fail closed", async () => {
  const { jobs } = parse(await readFile(workflowUrl, "utf8"));
  const gate = jobs["linux-required"];
  assert.equal(gate.name, "Linux ${{ matrix.arch }}");
  assert.equal(gate.if, "${{ always() && !cancelled() }}");
  assert.deepEqual(gate.strategy.matrix.arch, ["x64", "arm64"]);
  assert.deepEqual(gate.needs, ["changes", "linux-build", "linux", "linux-e2e"]);
  assert.equal(jobs["linux-e2e"].name, "Linux E2E (${{ matrix.shard }}/${{ strategy.job-total }})");
  assert.equal(
    jobs["linux-e2e"].strategy.matrix.shard,
    "${{ fromJSON(needs.changes.outputs.linux-e2e-shards) }}",
  );
  assert.equal(jobs["linux-e2e"].strategy["fail-fast"], false);
  for (const shardStep of jobs["linux-e2e"].steps.filter((entry) =>
    String(entry.run ?? "").includes("scripts/ci-e2e-shards.mjs"),
  )) {
    assert.equal(shardStep.env?.AIDEN_E2E_RUNNER, "linux", shardStep.name);
  }
  const linuxDepsStep = jobs["linux-e2e"].steps.find(
    (entry) => entry.name === "Install Linux test dependencies",
  );
  assert.ok(linuxDepsStep, "linux-e2e must install runtime test dependencies");
  assert.equal(linuxDepsStep.background, true);
  assert.match(linuxDepsStep.run, /Acquire::Languages=none/u);
  assert.match(linuxDepsStep.run, /\bxvfb\b/u);
  assert.match(linuxDepsStep.run, /\bgnome-keyring\b/u);
  assert.match(linuxDepsStep.run, /\bdbus-x11\b/u);
  assert.doesNotMatch(
    linuxDepsStep.run,
    /\b(?:rpm|pkg-config|libsecret-1-dev|libselinux1-dev)\b/u,
    "linux-e2e runs prebuilt Electron and must not install build-only apt packages",
  );
  const linuxDownloadStep = jobs["linux-e2e"].steps.find(
    (entry) => entry.name === "Download Linux production build",
  );
  assert.equal(linuxDownloadStep?.background, true);
  const linuxWaitStep = jobs["linux-e2e"].steps.find((entry) =>
    Object.prototype.hasOwnProperty.call(entry, "wait"),
  );
  assert.ok(linuxWaitStep, "linux-e2e must wait for background setup steps");
  assert.equal(
    linuxWaitStep.if,
    undefined,
    "GitHub Actions wait steps always run and must not declare an if conditional",
  );
  assert.deepEqual(linuxWaitStep.wait, [linuxDepsStep.id, linuxDownloadStep.id]);
  assert.notEqual(jobs.linux.name, gate.name);
  const step = gate.steps[0];
  assert.deepEqual(step.env, {
    CHANGES_RESULT: "${{ needs.changes.result }}",
    DESKTOP_SELECTED: "${{ needs.changes.outputs.desktop }}",
    LINUX_SELECTED: "${{ needs.changes.outputs.linux }}",
    LINUX_BUILD_RESULT: "${{ needs.linux-build.result }}",
    LINUX_RESULT: "${{ needs.linux.result }}",
    LINUX_E2E_RESULT: "${{ needs.linux-e2e.result }}",
  });
  for (const [detection, desktop, selected, linuxBuild, result, e2e, expected] of [
    ["success", "false", "false", "skipped", "skipped", "skipped", 0],
    // The linux matrix always starts and skips its steps when unselected, so GitHub reports success.
    ["success", "false", "false", "skipped", "success", "skipped", 0],
    ["success", "true", "true", "success", "success", "success", 0],
    ["success", "false", "true", "success", "success", "success", 0],
    // A desktop-only PR runs linux-build and the Linux E2E shards without packaging.
    ["success", "true", "false", "success", "success", "success", 0],
    ["success", "true", "true", "success", "failure", "success", 1],
    ["success", "true", "true", "success", "cancelled", "success", 1],
    ["success", "true", "true", "success", "skipped", "success", 1],
    ["success", "true", "false", "failure", "success", "success", 1],
    ["success", "true", "false", "cancelled", "success", "success", 1],
    ["success", "true", "false", "skipped", "success", "success", 1],
    ["success", "false", "true", "failure", "success", "success", 1],
    ["success", "false", "true", "skipped", "success", "success", 1],
    ["failure", "false", "false", "skipped", "skipped", "skipped", 1],
    ["cancelled", "false", "false", "skipped", "skipped", "skipped", 1],
    ["success", "", "false", "skipped", "skipped", "skipped", 1],
    ["success", "false", "", "skipped", "skipped", "skipped", 1],
    ["success", "false", "false", "skipped", "failure", "skipped", 1],
    // A failed, cancelled or missing E2E shard fails the required checks.
    ["success", "true", "true", "success", "success", "failure", 1],
    ["success", "true", "true", "success", "success", "cancelled", 1],
    ["success", "true", "true", "success", "success", "skipped", 1],
    ["success", "true", "false", "success", "success", "failure", 1],
    ["success", "true", "false", "success", "success", "skipped", 1],
  ]) {
    const run = spawnSync("bash", ["-e", "-c", step.run], {
      env: {
        ...process.env,
        CHANGES_RESULT: detection,
        DESKTOP_SELECTED: desktop,
        LINUX_SELECTED: selected,
        LINUX_BUILD_RESULT: linuxBuild,
        LINUX_RESULT: result,
        LINUX_E2E_RESULT: e2e,
      },
      encoding: "utf8",
    });
    assert.equal(
      run.status,
      expected,
      `${detection}/${desktop}/${selected}/${linuxBuild}/${result}/${e2e}: ${run.stdout}${run.stderr}`,
    );
  }
});

const WORKFLOWS_DIR = new URL("../.github/workflows/", import.meta.url);
const CACHE_ACTION = "actions/cache@55cc8345863c7cc4c66a329aec7e433d2d1c52a9";
const CACHE_RESTORE_ACTION = "actions/cache/restore@55cc8345863c7cc4c66a329aec7e433d2d1c52a9";
const CACHE_SAVE_ACTION = "actions/cache/save@55cc8345863c7cc4c66a329aec7e433d2d1c52a9";
const CACHE_READ_ACTIONS = new Set([CACHE_ACTION, CACHE_RESTORE_ACTION]);

function isRootElectronInstallStep(job, step) {
  if (typeof step.run !== "string") return false;
  const workingDir = String(
    step["working-directory"] ?? job.defaults?.run?.["working-directory"] ?? "",
  ).trim();
  if (workingDir && workingDir !== ".") return false;
  const commands = step.run.split(/(?:\r?\n|&&|\|\||;)/u);
  return commands.some((segment) => {
    const trimmed = segment.trim();
    if (!trimmed || trimmed.startsWith("#")) return false;
    if (!/^(?:[A-Z_][A-Z0-9_]*=\S+\s+)*npm\s+(?:ci|install)(?:\s|$)/u.test(trimmed)) return false;
    if (/(?:^|\s)--ignore-scripts(?:\s|$)/u.test(trimmed)) return false;
    if (/(?:^|\s)(?:--prefix|-w|--workspace)(?:=|\s|$)/u.test(trimmed)) return false;
    return true;
  });
}

function resolveJobOsSet(job) {
  const runners = [];
  const runsOn = String(job["runs-on"] ?? "");
  if (!runsOn.includes("${{")) {
    runners.push(runsOn);
  } else {
    for (const match of runsOn.matchAll(/['"]([^'"]+)['"]/gu)) {
      runners.push(match[1]);
    }
    const matrix = job.strategy?.matrix;
    if (Array.isArray(matrix?.runner)) runners.push(...matrix.runner.map(String));
    if (Array.isArray(matrix?.os)) runners.push(...matrix.os.map(String));
    for (const entry of matrix?.include ?? []) {
      if (entry?.runner) runners.push(String(entry.runner));
      if (entry?.os) runners.push(String(entry.os));
    }
  }
  const oses = new Set();
  if (job.container) oses.add("linux");
  for (const runner of runners) {
    if (/^(?:ubuntu-|linux)/iu.test(runner)) oses.add("linux");
    if (/^(?:macos-|xcode-)/iu.test(runner)) oses.add("macos");
  }
  return oses;
}

function assertElectronCacheCoverage(workflowDocs) {
  const installerJobs = [];
  const packagingJobs = [];
  for (const [workflowName, doc] of workflowDocs) {
    for (const [jobName, job] of Object.entries(doc.jobs ?? {})) {
      const steps = job.steps ?? [];
      const label = `${workflowName}:${jobName}`;
      const oses = resolveJobOsSet(job);

      for (const [installIndex, step] of steps.entries()) {
        if (!isRootElectronInstallStep(job, step)) continue;
        installerJobs.push(label);
        assert.ok(oses.size > 0, `${label}: cannot determine runner OS for root npm install`);
        const requiredPaths = [
          ...(oses.has("linux") ? ["~/.cache/electron"] : []),
          ...(oses.has("macos") ? ["~/Library/Caches/electron"] : []),
        ];
        const precedingCache = steps.slice(0, installIndex).find((candidate) => {
          if (!CACHE_READ_ACTIONS.has(candidate.uses)) return false;
          const cachePaths = String(candidate.with?.path ?? "")
            .split(/\r?\n/u)
            .map((line) => line.trim())
            .filter(Boolean);
          return requiredPaths.every((expectedPath) => cachePaths.includes(expectedPath));
        });
        assert.ok(
          precedingCache,
          `${label}: root npm install step "${step.name ?? installIndex}" must be preceded by an Electron cache restore covering ${requiredPaths.join(", ")}`,
        );
        assert.equal(
          precedingCache.if,
          step.if,
          `${label}: Electron cache restore condition must match root npm install condition`,
        );
        const cacheKey = String(precedingCache.with?.key ?? "");
        assert.match(
          cacheKey,
          /hashFiles\(['"]package-lock\.json['"]\)/u,
          `${label}: Electron cache key must hash package-lock.json`,
        );
        if (job.container) {
          assert.doesNotMatch(
            cacheKey,
            /^electron-\$\{\{\s*runner\.os\s*\}\}-/u,
            `${label}: containerized job must isolate its Electron cache key from host runner paths`,
          );
        } else {
          assert.doesNotMatch(
            cacheKey,
            /fedora-44|archlinux/u,
            `${label}: host job must not use a container-specific Electron cache key`,
          );
        }
      }

      const runsPackaging = steps.some((step) => {
        if (typeof step.run !== "string") return false;
        return step.run
          .split(/\r?\n/u)
          .map((line) => line.trim())
          .some(
            (line) =>
              line &&
              !line.startsWith("#") &&
              /(?:electron-builder|\bnpm\s+run\s+dist(?::linux)?(?:\s|$))/u.test(line),
          );
      });
      if (runsPackaging) {
        packagingJobs.push(label);
        const requiredBuilderPaths = [
          ...(oses.has("linux") ? ["~/.cache/electron-builder"] : []),
          ...(oses.has("macos") ? ["~/Library/Caches/electron-builder"] : []),
        ];
        const builderCache = steps.find((candidate) => {
          if (!CACHE_READ_ACTIONS.has(candidate.uses)) return false;
          const cachePaths = String(candidate.with?.path ?? "")
            .split(/\r?\n/u)
            .map((line) => line.trim())
            .filter(Boolean);
          return requiredBuilderPaths.every((expectedPath) => cachePaths.includes(expectedPath));
        });
        assert.ok(
          builderCache,
          `${label}: packaging job must restore electron-builder cache covering ${requiredBuilderPaths.join(", ")}`,
        );
      }
    }
  }
  return { installerJobs, packagingJobs };
}

const DIGEST_PINNED_IMAGE = /@sha256:[0-9a-f]{64}$/u;
const FLOATING_RUNNER_LABEL = /(?:^|-)latest(?:-|$)/iu;

function findLineNumber(raw, token) {
  const lines = raw.split(/\r?\n/u);
  const index = lines.findIndex((line) => line.includes(token));
  return index >= 0 ? index + 1 : 1;
}

function collectJobRunnerLabels(job) {
  const runners = [];
  const runsOn = job["runs-on"];
  const inspectValue = (value) => {
    if (typeof value !== "string") return;
    if (!value.includes("${{")) {
      runners.push(value);
      return;
    }
    for (const match of value.matchAll(/['"]([^'"]+)['"]/gu)) {
      runners.push(match[1]);
    }
  };
  if (Array.isArray(runsOn)) {
    for (const item of runsOn) inspectValue(String(item));
  } else if (runsOn !== undefined) {
    inspectValue(String(runsOn));
  }
  const matrix = job.strategy?.matrix;
  if (Array.isArray(matrix?.runner)) runners.push(...matrix.runner.map(String));
  if (Array.isArray(matrix?.os)) runners.push(...matrix.os.map(String));
  for (const entry of matrix?.include ?? []) {
    if (entry?.runner) runners.push(String(entry.runner));
    if (entry?.os) runners.push(String(entry.os));
  }
  return runners;
}

function assertWorkflowRunnersPinned(workflowName, raw, doc) {
  for (const [jobName, job] of Object.entries(doc.jobs ?? {})) {
    for (const runner of collectJobRunnerLabels(job)) {
      if (FLOATING_RUNNER_LABEL.test(runner)) {
        const line = findLineNumber(raw, runner);
        assert.fail(
          `.github/workflows/${workflowName}:${line} (${jobName}): floating runner label "${runner}" is not allowed; pin a versioned runner`,
        );
      }
    }
  }
}

function assertWorkflowContainersPinned(workflowName, raw, doc) {
  const checkImage = (jobName, image) => {
    if (typeof image !== "string" || !image.trim()) return;
    const trimmed = image.trim();
    const line = findLineNumber(raw, trimmed);
    assert.match(
      trimmed,
      DIGEST_PINNED_IMAGE,
      `.github/workflows/${workflowName}:${line} (${jobName}): container image "${trimmed}" must be pinned to a 64-character @sha256: digest`,
    );
    assert.doesNotMatch(
      trimmed,
      /:latest@sha256:/u,
      `.github/workflows/${workflowName}:${line} (${jobName}): container image "${trimmed}" must not use a floating :latest tag`,
    );
  };
  for (const [jobName, job] of Object.entries(doc.jobs ?? {})) {
    if (typeof job.container === "string") {
      checkImage(jobName, job.container);
    } else if (job.container && typeof job.container === "object") {
      checkImage(jobName, job.container.image);
    }
    for (const service of Object.values(job.services ?? {})) {
      if (typeof service === "string") {
        checkImage(jobName, service);
      } else if (service && typeof service === "object") {
        checkImage(jobName, service.image);
      }
    }
  }
}

function assertDockerfileFromDigests(dockerfilePath, content) {
  const stages = new Set();
  const externalImages = [];
  const lines = content.split(/\r?\n/u);
  for (const [index, rawLine] of lines.entries()) {
    const line = rawLine.trim();
    if (!line || line.startsWith("#")) continue;
    const match = line.match(/^FROM\s+(.+)$/iu);
    if (!match) continue;
    const tokens = match[1].trim().split(/\s+/u);
    let cursor = 0;
    while (cursor < tokens.length && tokens[cursor].startsWith("--")) {
      cursor += 1;
    }
    const image = tokens[cursor] ?? "";
    const asIndex = tokens.findIndex((token, i) => i > cursor && token.toUpperCase() === "AS");
    if (asIndex >= 0 && tokens[asIndex + 1]) {
      stages.add(tokens[asIndex + 1].toLowerCase());
    }
    if (image.toLowerCase() === "scratch" || stages.has(image.toLowerCase())) {
      continue;
    }
    const lineNumber = index + 1;
    assert.match(
      image,
      DIGEST_PINNED_IMAGE,
      `${dockerfilePath}:${lineNumber}: FROM image "${image}" must be pinned to a 64-character @sha256: digest`,
    );
    assert.doesNotMatch(
      image,
      /:latest@sha256:/u,
      `${dockerfilePath}:${lineNumber}: FROM image "${image}" must not use a floating :latest tag`,
    );
    externalImages.push(image);
  }
  assert.ok(externalImages.length > 0, `${dockerfilePath}: expected at least one FROM image`);
  return externalImages;
}

function assertNativeHelperDockerImagePinned(scriptPath, content) {
  const dockerRunMatch = content.match(/spawnSync\(\s*["']docker["']\s*,\s*\[([\s\S]*?)\]/u);
  assert.ok(dockerRunMatch, `${scriptPath}: expected docker run invocation`);
  const argsBlock = dockerRunMatch[1];
  const imageMatch = argsBlock.match(/["']\/repo["']\s*,\s*\n?\s*["']([^"']+)["']/u);
  assert.ok(imageMatch, `${scriptPath}: expected container image argument after "/repo"`);
  const image = imageMatch[1];
  const lineNumber = findLineNumber(content, image);
  assert.match(
    image,
    DIGEST_PINNED_IMAGE,
    `${scriptPath}:${lineNumber}: Docker image "${image}" must be pinned to a 64-character @sha256: digest`,
  );
  assert.doesNotMatch(
    image,
    /:latest@sha256:/u,
    `${scriptPath}:${lineNumber}: Docker image "${image}" must not use a floating :latest tag`,
  );
  return image;
}

test("workflows pin actions to 40-char SHAs, resolve dependencies, and configure toolchain caches", async () => {
  const workflowFiles = (await readdir(WORKFLOWS_DIR))
    .filter((name) => /\.ya?ml$/u.test(name))
    .sort();
  assert.ok(workflowFiles.length > 0, "expected workflow files in .github/workflows/");
  const parsed = new Map();
  const workflowDocs = new Map();
  for (const name of workflowFiles) {
    const raw = await readFile(new URL(name, WORKFLOWS_DIR), "utf8");
    assert.doesNotMatch(
      raw,
      /ELECTRON_SKIP_BINARY_DOWNLOAD/u,
      `${name} must not set ELECTRON_SKIP_BINARY_DOWNLOAD`,
    );
    const doc = parse(raw);
    parsed.set(name, { raw, doc });
    workflowDocs.set(name, doc);
    assertWorkflowRunnersPinned(name, raw, doc);
    assertWorkflowContainersPinned(name, raw, doc);
    for (const [jobName, job] of Object.entries(doc.jobs ?? {})) {
      for (const dependency of [job.needs ?? []].flat()) {
        assert.ok(doc.jobs[dependency], `${name}:${jobName} depends on missing job ${dependency}`);
      }
      for (const step of job.steps ?? []) {
        if (step.uses) {
          assert.match(
            step.uses,
            /^[^@]+@[0-9a-f]{40}$/u,
            `${name}:${jobName} unpinned action ${step.uses}`,
          );
        }
      }
    }
  }

  const hasCachePath = (job, substring) =>
    job.steps.some(
      (step) =>
        CACHE_READ_ACTIONS.has(step.uses) && String(step.with?.path ?? "").includes(substring),
    );

  // Derive every root npm ci/install job across all workflows so any new job
  // that runs electron/install.js without a preceding platform cache fails here.
  const { installerJobs, packagingJobs } = assertElectronCacheCoverage(workflowDocs);
  assert.deepEqual(installerJobs.toSorted(), [
    "benchmarks.yml:macos-transcript-benchmark",
    "benchmarks.yml:ubuntu-benchmarks",
    "ci.yml:build",
    "ci.yml:catalog",
    "ci.yml:e2e",
    "ci.yml:ios",
    "ci.yml:linux",
    "ci.yml:linux-arch",
    "ci.yml:linux-build",
    "ci.yml:linux-e2e",
    "ci.yml:linux-rpm",
    "ci.yml:policy",
    "ci.yml:static",
    "ci.yml:unit",
    "ci.yml:verify",
    "ci.yml:wire-budget",
    "linux-installers.yml:build",
    "release.yml:linux-release",
    "release.yml:macos-build",
    "release.yml:macos-e2e",
    "release.yml:macos-e2e-diagnostics",
    "release.yml:release",
    "release.yml:unit",
    "unit-macos-nightly.yml:unit",
  ]);
  assert.deepEqual(packagingJobs.toSorted(), [
    "ci.yml:linux",
    "linux-installers.yml:build",
    "release.yml:linux-release",
    "release.yml:release",
  ]);

  const ciJobs = parsed.get("ci.yml").doc.jobs;
  const releaseJobs = parsed.get("release.yml").doc.jobs;
  const linuxInstallerJobs = parsed.get("linux-installers.yml").doc.jobs;
  const nightlyUnitJobs = parsed.get("unit-macos-nightly.yml").doc.jobs;

  // Sharded E2E jobs rely on upstream build/linux-build to populate Electron caches and stay restore-only.
  for (const jobName of ["e2e", "linux-e2e"]) {
    const job = ciJobs[jobName];
    for (const step of job.steps ?? []) {
      assert.notEqual(
        step.uses,
        CACHE_ACTION,
        `ci.yml:${jobName} must use restore-only cache steps since upstream build populates the Electron cache`,
      );
      assert.notEqual(
        step.uses,
        CACHE_SAVE_ACTION,
        `ci.yml:${jobName} must not upload duplicate shard caches`,
      );
    }
  }

  // unit and linux keep read+write actions/cache so PRs always populate warm caches.
  for (const jobName of ["unit", "linux"]) {
    const job = ciJobs[jobName];
    for (const step of job.steps ?? []) {
      assert.notEqual(
        step.uses,
        CACHE_RESTORE_ACTION,
        `ci.yml:${jobName} must keep read+write actions/cache so PR runs get warm caches`,
      );
      assert.notEqual(
        step.uses,
        CACHE_SAVE_ACTION,
        `ci.yml:${jobName} must keep read+write actions/cache instead of non-PR-only saves`,
      );
    }
  }

  // All 4 packaging jobs key electron-builder caches on toolset versions, not package-lock.json.
  for (const [label, job] of [
    ["ci.yml:linux", ciJobs.linux],
    ["linux-installers.yml:build", linuxInstallerJobs.build],
    ["release.yml:linux-release", releaseJobs["linux-release"]],
    ["release.yml:release", releaseJobs.release],
  ]) {
    const ebCache = (job.steps ?? []).find(
      (step) =>
        CACHE_READ_ACTIONS.has(step.uses) &&
        String(step.with?.path ?? "").includes("electron-builder"),
    );
    assert.ok(ebCache, `${label}: missing electron-builder cache step`);
    assert.match(
      String(ebCache.with?.key ?? ""),
      /^electron-builder-toolset-\$\{\{\s*runner\.os\s*\}\}-\$\{\{\s*runner\.arch\s*\}\}-\$\{\{\s*steps\.electron-builder-toolset\.outputs\.key\s*\}\}$/u,
      `${label}: electron-builder cache must key on electron-builder toolset versions`,
    );
  }

  // Playwright Chromium cache in release.yml unit and unit-macos-nightly.yml unit, plus ldd-guarded deps on Linux.
  for (const [label, job] of [
    ["release-unit", releaseJobs.unit],
    ["unit-macos-nightly", nightlyUnitJobs.unit],
  ]) {
    const playwrightCache = job.steps.find((step) => step.id === "playwright-cache");
    assert.equal(playwrightCache?.uses, CACHE_ACTION, label);
    assert.ok(
      String(playwrightCache?.with?.path ?? "").includes("~/Library/Caches/ms-playwright"),
      label,
    );
  }
  const releasePlaywrightDeps = releaseJobs.unit.steps.find(
    (step) => step.name === "Install Playwright Chromium system dependencies",
  );
  assert.match(
    String(releasePlaywrightDeps?.run ?? ""),
    /ldd "\$chrome_bin" \| grep -q '=> not found'/u,
  );

  // Cargo caches across all Rust job instances, isolating fedora:44 keys from ubuntu-24.04.
  assert.ok(hasCachePath(ciJobs.unit, "build/computer-use-broker-test"));
  assert.ok(hasCachePath(nightlyUnitJobs.unit, "build/computer-use-broker-test"));
  assert.ok(hasCachePath(ciJobs.linux, "native/linux-managed-payload/target"));
  assert.ok(hasCachePath(ciJobs["linux-rpm"], "native/linux-managed-payload/target"));
  assert.ok(hasCachePath(linuxInstallerJobs.build, "native/linux-managed-payload/target"));
  assert.ok(hasCachePath(releaseJobs.release, "build/computer-use-broker-cargo"));
  assert.ok(hasCachePath(releaseJobs["linux-release"], "native/linux-managed-payload/target"));
  const fedoraCargo = ciJobs["linux-rpm"].steps.find(
    (step) =>
      CACHE_READ_ACTIONS.has(step.uses) &&
      String(step.with?.path ?? "").includes("native/linux-managed-payload/target"),
  );
  const ubuntuCargo = ciJobs.linux.steps.find(
    (step) =>
      CACHE_READ_ACTIONS.has(step.uses) &&
      String(step.with?.path ?? "").includes("native/linux-managed-payload/target"),
  );
  assert.match(fedoraCargo.with.key, /fedora-44/u);
  assert.doesNotMatch(ubuntuCargo.with.key, /fedora-44/u);

  // Incremental static-analysis caches in ci.yml static.
  assert.ok(hasCachePath(ciJobs.static, "build/tsbuildinfo"));
  assert.ok(hasCachePath(ciJobs.static, ".eslintcache"));
  assert.ok(hasCachePath(ciJobs.static, "build/rust-static-check"));

  // CLI npm lockfile caching across server-bundle.yml, ci.yml static, ci.yml unit, release.yml unit, and unit-macos-nightly.yml unit.
  for (const [label, job] of [
    ["server-bundle", parsed.get("server-bundle.yml").doc.jobs.bundle],
    ["ci-static", ciJobs.static],
    ["ci-unit", ciJobs.unit],
    ["release-unit", releaseJobs.unit],
    ["unit-macos-nightly", nightlyUnitJobs.unit],
  ]) {
    const setupNode = job.steps.find((step) => step.uses?.startsWith("actions/setup-node@"));
    assert.match(
      String(setupNode?.with?.["cache-dependency-path"] ?? ""),
      /packages\/cli\/package-lock\.json/u,
      label,
    );
  }

  // BuildKit cache in cli-linux and cache mounts in packages/cli/Dockerfile.
  assert.ok(hasCachePath(ciJobs["cli-linux"], ".buildx-cache"));
  assert.ok(
    ciJobs["cli-linux"].steps.some((step) =>
      String(step.run ?? "").includes("docker buildx build --load"),
    ),
  );
  const cliDockerfile = await readFile(
    new URL("../packages/cli/Dockerfile", import.meta.url),
    "utf8",
  );
  assert.match(cliDockerfile, /--mount=type=cache,target=\/var\/cache\/apt,sharing=locked/u);
  assert.match(cliDockerfile, /--mount=type=cache,target=\/root\/\.npm/u);
  const dockerfileImages = assertDockerfileFromDigests("packages/cli/Dockerfile", cliDockerfile);
  assert.equal(
    dockerfileImages.length,
    3,
    "packages/cli/Dockerfile must have three digest-pinned FROM stages",
  );
  assert.match(
    dockerfileImages[0],
    /^mirror\.gcr\.io\/library\/node:22\.23\.4-bookworm@sha256:[0-9a-f]{64}$/u,
  );
  assert.equal(
    dockerfileImages[1],
    dockerfileImages[0],
    "packages/cli/Dockerfile runtime-deps stage must share the build stage Node 22.23.4 digest",
  );
  assert.match(
    dockerfileImages[2],
    /^mirror\.gcr\.io\/library\/node:22\.23\.4-bookworm-slim@sha256:[0-9a-f]{64}$/u,
  );

  const nativeHelpersScript = await readFile(
    new URL("./build-native-helpers.mjs", import.meta.url),
    "utf8",
  );
  const nativeHelperDockerImage = assertNativeHelperDockerImagePinned(
    "scripts/build-native-helpers.mjs",
    nativeHelpersScript,
  );
  assert.equal(
    nativeHelperDockerImage,
    dockerfileImages[0],
    "scripts/build-native-helpers.mjs must use the same digest-pinned Node 22.23.4 bookworm image as packages/cli/Dockerfile",
  );

  // SwiftPM caches in both TestFlight workflows (DerivedData kept uncached) and Android 36 SDK cache.
  for (const name of [
    "aiden-on-the-go-internal-testflight.yml",
    "aiden-on-the-go-external-testflight.yml",
  ]) {
    const job = parsed.get(name).doc.jobs.upload;
    const spmCache = job.steps.find((step) => step.uses === CACHE_ACTION);
    assert.ok(spmCache, name);
    assert.match(String(spmCache.with.path), /AidenOnTheGoSourcePackages/u);
    assert.doesNotMatch(String(spmCache.with.path), /DerivedData/u);
  }
  const androidVerifyCache = ciJobs["android-verify"].steps.find(
    (step) => step.id === "android-sdk-cache",
  );
  assert.equal(androidVerifyCache?.uses, CACHE_ACTION);
  assert.match(String(androidVerifyCache?.with?.path ?? ""), /platforms\/android-36/u);
  assert.doesNotMatch(
    String(androidVerifyCache?.with?.path ?? ""),
    /system-images\/android-36/u,
    "android-verify does not run an emulator and should not cache system images",
  );
  const androidUiCache = ciJobs["android-ui"].steps.find((step) => step.id === "android-sdk-cache");
  assert.equal(androidUiCache?.uses, CACHE_ACTION);
  assert.match(String(androidUiCache?.with?.path ?? ""), /platforms\/android-36/u);
  assert.match(
    String(androidUiCache?.with?.path ?? ""),
    /system-images\/android-36\/google_apis\/x86_64/u,
  );
});

test("container digest and runner pinning policy rejects unpinned images and floating -latest runners", () => {
  const floatingWorkflowRaw = ["jobs:", "  lint:", "    runs-on: ubuntu-latest"].join("\n");
  assert.throws(
    () =>
      assertWorkflowRunnersPinned("sample.yml", floatingWorkflowRaw, parse(floatingWorkflowRaw)),
    /\.github\/workflows\/sample\.yml:3 \(lint\): floating runner label "ubuntu-latest"/u,
  );

  const floatingMatrixRaw = [
    "jobs:",
    "  build:",
    "    runs-on: ${{ matrix.runner }}",
    "    strategy:",
    "      matrix:",
    "        runner: [ubuntu-24.04, macos-latest]",
  ].join("\n");
  assert.throws(
    () => assertWorkflowRunnersPinned("matrix.yml", floatingMatrixRaw, parse(floatingMatrixRaw)),
    /\.github\/workflows\/matrix\.yml:6 \(build\): floating runner label "macos-latest"/u,
  );

  const unpinnedContainerRaw = [
    "jobs:",
    "  rpm:",
    "    runs-on: ubuntu-24.04",
    "    container: fedora:44",
  ].join("\n");
  assert.throws(
    () =>
      assertWorkflowContainersPinned(
        "container.yml",
        unpinnedContainerRaw,
        parse(unpinnedContainerRaw),
      ),
    /\.github\/workflows\/container\.yml:4 \(rpm\): container image "fedora:44" must be pinned/u,
  );

  const unpinnedObjectContainerRaw = [
    "jobs:",
    "  arch:",
    "    runs-on: ubuntu-24.04",
    "    container:",
    "      image: archlinux:latest",
  ].join("\n");
  assert.throws(
    () =>
      assertWorkflowContainersPinned(
        "object-container.yml",
        unpinnedObjectContainerRaw,
        parse(unpinnedObjectContainerRaw),
      ),
    /\.github\/workflows\/object-container\.yml:5 \(arch\): container image "archlinux:latest" must be pinned/u,
  );

  const unpinnedDockerfile = [
    "FROM mirror.gcr.io/library/node:22.23.4-bookworm@sha256:" + "a".repeat(64) + " AS build",
    "FROM build AS derived",
    "FROM mirror.gcr.io/library/node:22-bookworm-slim",
  ].join("\n");
  assert.throws(
    () => assertDockerfileFromDigests("packages/cli/Dockerfile", unpinnedDockerfile),
    /packages\/cli\/Dockerfile:3: FROM image "mirror\.gcr\.io\/library\/node:22-bookworm-slim" must be pinned/u,
  );

  const unpinnedHelperScript = [
    'spawnSync("docker", [',
    '  "run",',
    '  "-w",',
    '  "/repo",',
    '  "node:22-bookworm",',
    '  "sh",',
    "]);",
  ].join("\n");
  assert.throws(
    () =>
      assertNativeHelperDockerImagePinned("scripts/build-native-helpers.mjs", unpinnedHelperScript),
    /scripts\/build-native-helpers\.mjs:5: Docker image "node:22-bookworm" must be pinned/u,
  );
});

test("Electron cache coverage policy rejects missing, misordered, wrong-OS, mismatched-guard, and unisolated container restores", async () => {
  const ciRaw = await readFile(workflowUrl, "utf8");
  const cloneCi = () => new Map([["ci.yml", parse(ciRaw)]]);

  const missingCache = cloneCi();
  missingCache.get("ci.yml").jobs["linux-build"].steps = missingCache
    .get("ci.yml")
    .jobs["linux-build"].steps.filter((step) => !CACHE_READ_ACTIONS.has(step.uses));
  assert.throws(
    () => assertElectronCacheCoverage(missingCache),
    /ci\.yml:linux-build.*preceded by an Electron cache restore/u,
  );

  const cacheAfterInstall = cloneCi();
  const buildSteps = cacheAfterInstall.get("ci.yml").jobs.build.steps;
  const cacheIdx = buildSteps.findIndex((step) => CACHE_READ_ACTIONS.has(step.uses));
  const [cacheStep] = buildSteps.splice(cacheIdx, 1);
  buildSteps.push(cacheStep);
  assert.throws(
    () => assertElectronCacheCoverage(cacheAfterInstall),
    /ci\.yml:build.*preceded by an Electron cache restore/u,
  );

  const missingMacPathOnMultiOs = cloneCi();
  const unitCache = missingMacPathOnMultiOs
    .get("ci.yml")
    .jobs.unit.steps.find(
      (step) =>
        CACHE_READ_ACTIONS.has(step.uses) && String(step.with?.path ?? "").includes("electron"),
    );
  unitCache.with.path = "~/.cache/electron";
  assert.throws(
    () => assertElectronCacheCoverage(missingMacPathOnMultiOs),
    /ci\.yml:unit.*~\/Library\/Caches\/electron/u,
  );

  const mismatchedGuard = cloneCi();
  const iosCache = mismatchedGuard
    .get("ci.yml")
    .jobs.ios.steps.find(
      (step) =>
        CACHE_READ_ACTIONS.has(step.uses) && String(step.with?.path ?? "").includes("electron"),
    );
  iosCache.if = undefined;
  assert.throws(
    () => assertElectronCacheCoverage(mismatchedGuard),
    /ci\.yml:ios.*condition must match/u,
  );

  const unisolatedContainerKey = cloneCi();
  const rpmCache = unisolatedContainerKey
    .get("ci.yml")
    .jobs["linux-rpm"].steps.find(
      (step) =>
        CACHE_READ_ACTIONS.has(step.uses) && String(step.with?.path ?? "").includes("electron"),
    );
  rpmCache.with.key =
    "electron-${{ runner.os }}-${{ runner.arch }}-${{ hashFiles('package-lock.json') }}";
  assert.throws(
    () => assertElectronCacheCoverage(unisolatedContainerKey),
    /ci\.yml:linux-rpm.*isolate its Electron cache key/u,
  );
});

const ISSUE_TEMPLATE_DIR = new URL("../.github/ISSUE_TEMPLATE/", import.meta.url);
const VALID_ISSUE_FORM_TYPES = new Set([
  "markdown",
  "textarea",
  "input",
  "dropdown",
  "checkboxes",
  "upload",
]);

function isPlainObject(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function isNonEmptyString(value) {
  return typeof value === "string" && value.trim().length > 0;
}

test("GitHub issue forms and chooser config are valid YAML matching GitHub's required schema", async () => {
  const entries = (await readdir(ISSUE_TEMPLATE_DIR))
    .filter((name) => /\.ya?ml$/u.test(name))
    .sort();
  assert.ok(entries.length > 0, "expected at least one YAML file in .github/ISSUE_TEMPLATE/");

  for (const name of entries) {
    const raw = await readFile(new URL(name, ISSUE_TEMPLATE_DIR), "utf8");
    const doc = parse(raw);
    assert.ok(isPlainObject(doc), `${name}: root YAML value must be a mapping`);

    if (name === "config.yml" || name === "config.yaml") {
      if (doc.blank_issues_enabled !== undefined) {
        assert.equal(
          typeof doc.blank_issues_enabled,
          "boolean",
          `${name}: blank_issues_enabled must be boolean`,
        );
      }
      if (doc.contact_links !== undefined) {
        assert.ok(Array.isArray(doc.contact_links), `${name}: contact_links must be an array`);
        for (const [index, link] of doc.contact_links.entries()) {
          assert.ok(isPlainObject(link), `${name}: contact_links[${index}] must be a mapping`);
          assert.ok(
            isNonEmptyString(link.name),
            `${name}: contact_links[${index}].name is required`,
          );
          assert.ok(
            isNonEmptyString(link.about),
            `${name}: contact_links[${index}].about is required`,
          );
          assert.ok(
            isNonEmptyString(link.url) && /^https:\/\//u.test(link.url),
            `${name}: contact_links[${index}].url must be https://`,
          );
        }
      }
      continue;
    }

    assert.ok(isNonEmptyString(doc.name), `${name}: missing required string 'name'`);
    assert.ok(isNonEmptyString(doc.description), `${name}: missing required string 'description'`);
    if (doc.title !== undefined) {
      assert.equal(typeof doc.title, "string", `${name}: 'title' must be a string`);
    }
    if (doc.labels !== undefined) {
      const validLabels =
        isNonEmptyString(doc.labels) ||
        (Array.isArray(doc.labels) && doc.labels.every((label) => isNonEmptyString(label)));
      assert.ok(
        validLabels,
        `${name}: 'labels' must be a non-empty string or array of non-empty strings`,
      );
    }
    assert.ok(
      Array.isArray(doc.body) && doc.body.length > 0,
      `${name}: missing required non-empty 'body' array`,
    );

    const seenIds = new Set();
    let inputCount = 0;
    for (const [index, item] of doc.body.entries()) {
      assert.ok(isPlainObject(item), `${name}: body[${index}] must be a mapping`);
      assert.ok(
        VALID_ISSUE_FORM_TYPES.has(item.type),
        `${name}: body[${index}].type '${item.type}' is not a valid GitHub issue form type`,
      );
      assert.ok(
        isPlainObject(item.attributes),
        `${name}: body[${index}].attributes must be a mapping`,
      );

      if (item.id !== undefined) {
        assert.ok(
          isNonEmptyString(item.id),
          `${name}: body[${index}].id must be a non-empty string`,
        );
        assert.equal(seenIds.has(item.id), false, `${name}: duplicate field id '${item.id}'`);
        seenIds.add(item.id);
      }

      if (item.type === "markdown") {
        assert.ok(
          isNonEmptyString(item.attributes.value),
          `${name}: body[${index}] markdown requires attributes.value`,
        );
      } else {
        inputCount += 1;
        assert.ok(
          isNonEmptyString(item.attributes.label),
          `${name}: body[${index}] (${item.type}) requires attributes.label`,
        );
        if (item.type === "dropdown") {
          assert.ok(
            Array.isArray(item.attributes.options) &&
              item.attributes.options.length > 0 &&
              item.attributes.options.every((option) => isNonEmptyString(option)),
            `${name}: body[${index}] dropdown requires non-empty string options`,
          );
        }
        if (item.type === "checkboxes") {
          assert.ok(
            Array.isArray(item.attributes.options) &&
              item.attributes.options.length > 0 &&
              item.attributes.options.every(
                (option) => isPlainObject(option) && isNonEmptyString(option.label),
              ),
            `${name}: body[${index}] checkboxes require options with non-empty label`,
          );
        }
        if (item.validations !== undefined) {
          assert.ok(
            isPlainObject(item.validations),
            `${name}: body[${index}].validations must be a mapping`,
          );
          if (item.validations.required !== undefined) {
            assert.equal(
              typeof item.validations.required,
              "boolean",
              `${name}: body[${index}].validations.required must be boolean`,
            );
          }
        }
      }
    }
    assert.ok(inputCount > 0, `${name}: issue form must contain at least one non-markdown input`);
  }
});

test("CI scripts executed before npm ci run cleanly in an isolated checkout without node_modules", async () => {
  const { jobs } = parse(await readFile(workflowUrl, "utf8"));
  const changeNodeScripts = jobs.changes.steps.flatMap((step) =>
    [...String(step.run ?? "").matchAll(/\bnode\s+(scripts\/[^\s"']+\.mjs)\b/gu)].map(
      (match) => match[1],
    ),
  );
  assert.deepEqual(changeNodeScripts, ["scripts/ci-changes.mjs", "scripts/ci-select-tests.mjs"]);
  assert.ok(
    !jobs.changes.steps.some((step) => String(step.run ?? "").includes("npm ci")),
    "jobs.changes must stay dependency-free for fast changed-area routing",
  );

  const dependencyFreeJobScripts = new Set();
  for (const job of Object.values(jobs)) {
    const steps = job?.steps ?? [];
    if (steps.some((step) => String(step?.run ?? "").includes("npm ci"))) continue;
    for (const step of steps) {
      for (const match of String(step?.run ?? "").matchAll(
        /\bnode\s+(scripts\/[^\s"']+\.mjs)\b/gu,
      )) {
        dependencyFreeJobScripts.add(match[1]);
      }
    }
  }
  assert.ok(dependencyFreeJobScripts.size >= 5);

  const tmpRoot = await mkdtemp(path.join(os.tmpdir(), "aiden-pre-npm-ci-"));
  const worktreeDir = path.join(tmpRoot, "repo");
  const githubOutputPath = path.join(tmpRoot, "github-output.txt");
  const stepSummaryPath = path.join(tmpRoot, "step-summary.md");

  try {
    const addWorktree = spawnSync("git", ["worktree", "add", "--detach", worktreeDir, "HEAD"], {
      cwd: PROJECT_ROOT,
      encoding: "utf8",
    });
    assert.equal(addWorktree.status, 0, addWorktree.stderr);

    // Sync working-tree manifests and scripts into the detached worktree so uncommitted changes are tested.
    const scriptEntries = (
      await readdir(path.join(PROJECT_ROOT, "scripts"), {
        withFileTypes: true,
      })
    ).filter((entry) => entry.isFile() && /\.(?:mjs|cjs|js|json)$/u.test(entry.name));
    await Promise.all([
      copyFile(path.join(PROJECT_ROOT, "package.json"), path.join(worktreeDir, "package.json")),
      ...scriptEntries.map((entry) =>
        copyFile(
          path.join(PROJECT_ROOT, "scripts", entry.name),
          path.join(worktreeDir, "scripts", entry.name),
        ),
      ),
    ]);

    assert.equal(existsSync(path.join(tmpRoot, "node_modules")), false);
    assert.equal(existsSync(path.join(worktreeDir, "node_modules")), false);
    await writeFile(githubOutputPath, "");
    await writeFile(stepSummaryPath, "");

    const headSha = spawnSync("git", ["rev-parse", "HEAD"], {
      cwd: worktreeDir,
      encoding: "utf8",
    }).stdout.trim();
    const parentRes = spawnSync("git", ["rev-parse", "HEAD~1"], {
      cwd: worktreeDir,
      encoding: "utf8",
    });
    const baseSha = parentRes.status === 0 ? parentRes.stdout.trim() : headSha;

    const env = {
      ...process.env,
      NODE_PATH: "",
      GITHUB_EVENT_NAME: "pull_request",
      FORCE_FULL: "false",
      BASE_SHA: baseSha,
      HEAD_SHA: headSha,
      GITHUB_OUTPUT: githubOutputPath,
      GITHUB_STEP_SUMMARY: stepSummaryPath,
    };

    await Promise.all(
      [...dependencyFreeJobScripts].sort().map(async (scriptPath) => {
        try {
          await execFileAsync(
            process.execPath,
            ["--input-type=module", "-e", "await import(process.env.AIDEN_IMPORT_TARGET);"],
            {
              cwd: worktreeDir,
              env: { ...env, AIDEN_IMPORT_TARGET: `./${scriptPath}` },
              encoding: "utf8",
            },
          );
        } catch (error) {
          assert.fail(
            `Expected ${scriptPath} to import without node_modules:\n${error?.stdout ?? ""}\n${error?.stderr ?? error?.message ?? error}`,
          );
        }
      }),
    );

    const runIsolatedCommand = async (command) => {
      try {
        await execFileAsync(process.execPath, command, {
          cwd: worktreeDir,
          env,
          encoding: "utf8",
        });
      } catch (error) {
        assert.fail(
          `Expected node ${command.join(" ")} to succeed without node_modules:\n${error?.stdout ?? ""}\n${error?.stderr ?? error?.message ?? error}`,
        );
      }
    };
    await Promise.all([
      (async () => {
        for (const scriptPath of changeNodeScripts) {
          await runIsolatedCommand([scriptPath]);
        }
      })(),
      runIsolatedCommand(["scripts/ci-e2e-shards.mjs", "1/4", "--list"]),
    ]);

    const selection = JSON.parse(
      await readFile(path.join(worktreeDir, "ci-test-selection.json"), "utf8"),
    );
    assert.ok(isPlainObject(selection.unit));
    assert.ok(isPlainObject(selection.e2e));
    assert.ok(isPlainObject(selection.macE2E));
    assert.ok(isPlainObject(selection.linuxE2E));
    const githubOutput = await readFile(githubOutputPath, "utf8");
    assert.match(githubOutput, /^desktop=(?:true|false)$/mu);
    assert.match(githubOutput, /^mac_e2e=(?:true|false)$/mu);
    assert.match(githubOutput, /^linux_e2e_shards=\[[0-9,]+\]$/mu);
  } finally {
    spawnSync("git", ["worktree", "remove", "--force", worktreeDir], {
      cwd: PROJECT_ROOT,
      encoding: "utf8",
    });
    await rm(tmpRoot, { recursive: true, force: true });
  }
});

function findStandaloneShellNegations(source) {
  const rawLines = source.split("\n");
  const filtered = [];
  let heredocEnd = null;
  for (let i = 0; i < rawLines.length; i += 1) {
    const line = rawLines[i];
    if (heredocEnd !== null) {
      if (line.trim() === heredocEnd) heredocEnd = null;
      filtered.push("");
      continue;
    }
    const strippedQuotes = line
      .replace(/<<(-?\s*)['"]([A-Za-z_][A-Za-z0-9_]*)['"]/gu, "<<$1$2")
      .replace(/'[^']*'/gu, "''")
      .replace(/"(?:\\.|[^"\\])*"/gu, '""')
      .replace(/(?:^|\s)#.*$/u, "");
    const heredocMatch = strippedQuotes.match(/<<-?\s*([A-Za-z_][A-Za-z0-9_]*)/u);
    if (heredocMatch) heredocEnd = heredocMatch[1];
    filtered.push(line);
  }

  let masked = filtered.join("\n");
  masked = masked.replace(/\\\n/gu, " ");
  masked = masked.replace(/'[^']*'/gu, (match) => "''" + "\n".repeat(match.split("\n").length - 1));
  masked = masked.replace(
    /"(?:\\.|[^"\\])*"/gu,
    (match) => '""' + "\n".repeat(match.split("\n").length - 1),
  );

  const offenders = [];
  for (const [index, rawLine] of masked.split("\n").entries()) {
    let line = rawLine
      .replace(/\[\[[^\n]*?\]\]/gu, "[[ ]]")
      .replace(/(?:^|\s)#.*$/u, "")
      .trim();
    while (/^(?:then|do|else|\{)\b\s*;?/u.test(line)) {
      line = line.replace(/^(?:then|do|else|\{)\b\s*;?/u, "").trim();
    }
    if (/^(?:if|elif|while|until)\b/u.test(line)) {
      const branch = line.match(/;\s*(?:then|do)\b(.*)$/u);
      if (!branch) continue;
      line = branch[1].trim();
    }
    if (/(?:^|[;&|]+)\s*!(?:\s|\(|$)/u.test(line)) {
      offenders.push(index + 1);
    }
  }
  return offenders;
}

async function listFilesWithSuffix(dirUrl, suffix) {
  const results = [];
  const entries = await readdir(dirUrl, { withFileTypes: true });
  for (const entry of entries) {
    const childUrl = new URL(`${entry.name}${entry.isDirectory() ? "/" : ""}`, dirUrl);
    if (entry.isDirectory()) {
      results.push(...(await listFilesWithSuffix(childUrl, suffix)));
    } else if (entry.name.endsWith(suffix)) {
      results.push(childUrl);
    }
  }
  return results;
}

function assertNoStandaloneNegationsInRepoSources({ workflows, shellScripts }) {
  const violations = [];
  for (const [workflowName, raw] of workflows) {
    const doc = parse(raw);
    for (const [jobName, job] of Object.entries(doc.jobs ?? {})) {
      for (const [stepIndex, step] of (job.steps ?? []).entries()) {
        if (typeof step.run !== "string") continue;
        const lines = findStandaloneShellNegations(step.run);
        if (lines.length > 0) {
          violations.push(
            `${workflowName}:${jobName}:${step.name ?? stepIndex}:L${lines.join(",L")}`,
          );
        }
      }
    }
  }
  for (const [scriptName, raw] of shellScripts) {
    const lines = findStandaloneShellNegations(raw);
    if (lines.length > 0) {
      violations.push(`${scriptName}:L${lines.join(",L")}`);
    }
  }
  assert.deepEqual(violations, []);
}

test("workflows and repository shell scripts contain zero standalone ! commands under set -e", async () => {
  const workflowsDir = new URL("../.github/workflows/", import.meta.url);
  const workflowEntries = (await readdir(workflowsDir))
    .filter((name) => /\.ya?ml$/u.test(name))
    .sort();
  const workflows = await Promise.all(
    workflowEntries.map(async (name) => [
      name,
      await readFile(new URL(name, workflowsDir), "utf8"),
    ]),
  );

  const scriptsDir = new URL("../scripts/", import.meta.url);
  const scriptUrls = await listFilesWithSuffix(scriptsDir, ".sh");
  const repoRoot = fileURLToPath(new URL("../", import.meta.url));
  const shellScripts = await Promise.all(
    scriptUrls.map(async (url) => [
      path.relative(repoRoot, fileURLToPath(url)),
      await readFile(url, "utf8"),
    ]),
  );

  assertNoStandaloneNegationsInRepoSources({ workflows, shellScripts });

  for (const mutatedLine of [
    '! ldd "/opt/Aiden Agent/aiden-agent" | grep -q "not found"',
    '! getent passwd "$user" >/dev/null',
    "! semodule -l | grep -q aiden_ipc_probe",
    "! grep -q 'invalid context' \"$evidence/runcon.txt\"",
    "echo ready && ! false",
  ]) {
    assert.throws(() =>
      assertNoStandaloneNegationsInRepoSources({
        workflows,
        shellScripts: [["mutated.sh", `set -euo pipefail\n${mutatedLine}\n`]],
      }),
    );
    assert.throws(() =>
      assertNoStandaloneNegationsInRepoSources({
        workflows: [
          [
            "mutated.yml",
            `jobs:\n  linux:\n    steps:\n      - name: Check\n        run: |\n          set -euo pipefail\n          ${mutatedLine}\n`,
          ],
        ],
        shellScripts: [],
      }),
    );
  }
});

test("all five Linux packaging jobs verify aiden-agent and all 8 native ELF helpers fail-closed", async () => {
  const [ciRaw, releaseRaw, installersRaw] = await Promise.all([
    readFile(workflowUrl, "utf8"),
    readFile(releaseWorkflowUrl, "utf8"),
    readFile(linuxInstallersWorkflowUrl, "utf8"),
  ]);
  const ciJobs = parse(ciRaw).jobs;
  const releaseJobs = parse(releaseRaw).jobs;
  const installerJobs = parse(installersRaw).jobs;

  const targets = [
    [
      "ci.yml:linux",
      ciJobs.linux.steps.find((s) => s.name === "Build, install, and verify Linux distributions")
        ?.run,
    ],
    [
      "ci.yml:linux-rpm",
      ciJobs["linux-rpm"].steps.find(
        (s) => s.name === "Install and verify baseline-verified RPM package",
      )?.run,
    ],
    [
      "ci.yml:linux-arch",
      ciJobs["linux-arch"].steps.find(
        (s) => s.name === "Verify installed Arch package, libraries, and runtimes",
      )?.run,
    ],
    [
      "release.yml:linux-release",
      releaseJobs["linux-release"].steps.find(
        (s) => s.name === "Build and verify Linux distributions",
      )?.run,
    ],
    [
      "linux-installers.yml:build",
      installerJobs.build.steps.find((s) => s.name === "Build and verify Linux installers")?.run,
    ],
  ];

  const expectedBinaries = [
    "/opt/Aiden Agent/aiden-agent",
    ...REQUIRED_HELPERS.map((helper) => `/opt/Aiden Agent/Helpers/${helper}`),
  ];
  assert.equal(expectedBinaries.length, 9);

  for (const [label, runScript] of targets) {
    assert.equal(typeof runScript, "string", `${label}: missing packaging verification step`);
    assert.doesNotMatch(
      runScript,
      /aiden-package-install/u,
      `${label}: must exclude root shell script from ELF ldd checks`,
    );
    const loopMatch = runScript.match(/for binary in[\s\S]*?\bdone\b/u);
    assert.ok(loopMatch, `${label}: missing fail-closed ldd loop`);
    const loopSource = loopMatch[0];
    for (const binaryPath of expectedBinaries) {
      assert.ok(
        loopSource.includes(`"${binaryPath}"`),
        `${label}: missing ldd target ${binaryPath}`,
      );
    }

    const tempRoot = await mkdtemp(path.join(os.tmpdir(), "linux-ldd-guard-"));
    try {
      const binDir = path.join(tempRoot, "bin");
      const installRoot = path.join(tempRoot, "opt/Aiden Agent");
      await mkdir(binDir, { recursive: true });
      await mkdir(path.join(installRoot, "Helpers"), { recursive: true });
      const logFile = path.join(tempRoot, "ldd-calls.log");
      await writeFile(
        path.join(binDir, "ldd"),
        [
          "#!/usr/bin/env bash",
          'printf "%s\\n" "$1" >> "$MOCK_LDD_LOG"',
          'if [[ -n "${MOCK_LDD_FAIL_TARGET:-}" && "$1" == *"$MOCK_LDD_FAIL_TARGET" ]]; then',
          '  echo "ldd: error: cannot read header" >&2',
          '  exit "${MOCK_LDD_EXIT:-1}"',
          "fi",
          'if [[ -n "${MOCK_LDD_MISSING_TARGET:-}" && "$1" == *"$MOCK_LDD_MISSING_TARGET" ]]; then',
          '  echo "\tlibmissing.so.1 => not found"',
          "  exit 0",
          "fi",
          'echo "\tlibc.so.6 => /lib/x86_64-linux-gnu/libc.so.6 (0x00007f)"',
        ].join("\n") + "\n",
        { mode: 0o755 },
      );

      const harnessPath = path.join(tempRoot, "check-ldd.sh");
      await writeFile(
        harnessPath,
        `#!/usr/bin/env bash\nset -euo pipefail\n${loopSource.replaceAll("/opt/Aiden Agent", installRoot)}\n`,
        { mode: 0o755 },
      );

      const runHarness = (extraEnv = {}) =>
        spawnSync("bash", [harnessPath], {
          encoding: "utf8",
          env: {
            ...process.env,
            PATH: `${binDir}:${process.env.PATH}`,
            MOCK_LDD_LOG: logFile,
            ...extraEnv,
          },
        });

      const okRun = runHarness();
      assert.equal(okRun.status, 0, `${label}: ${okRun.stderr}`);
      const loggedTargets = (await readFile(logFile, "utf8")).trim().split("\n");
      assert.deepEqual(
        loggedTargets,
        expectedBinaries.map((target) => target.replace("/opt/Aiden Agent", installRoot)),
        `${label}: must check main binary and every ELF helper`,
      );

      for (const missingTarget of ["aiden-agent", "Helpers/aiden-subagent-shell-runner"]) {
        const missingRun = runHarness({
          MOCK_LDD_MISSING_TARGET: missingTarget,
        });
        assert.equal(missingRun.status, 1, `${label} missing library on ${missingTarget}`);
        assert.match(missingRun.stderr, /libmissing\.so\.1 => not found/u);
      }

      for (const exitCode of ["1", "2"]) {
        const errorRun = runHarness({
          MOCK_LDD_FAIL_TARGET: "Helpers/aiden-secret-service-authority",
          MOCK_LDD_EXIT: exitCode,
        });
        assert.equal(errorRun.status, 1, `${label} ldd exit ${exitCode}`);
      }
    } finally {
      await rm(tempRoot, { recursive: true, force: true });
    }
  }
});

test("iOS failure summary steps fail closed without || true while skipping absent bundles", async () => {
  const { jobs } = parse(await readFile(workflowUrl, "utf8"));
  const previewJobs = parse(await readFile(iosXcode27WorkflowUrl, "utf8")).jobs;
  for (const [jobName, targetJob] of [
    ["ios", jobs.ios],
    ["ios-27", previewJobs["ios-27"]],
  ]) {
    const step = targetJob.steps.find(
      (entry) => entry.name === "Print failed iOS simulator test messages",
    );
    assert.ok(step, `${jobName}: missing simulator failure message step`);
    assert.equal(step.shell, "bash");
    assert.match(step.run, /^\s*set -euo pipefail$/mu, `${jobName}: must set -euo pipefail`);
    assert.match(
      step.run,
      /\[\[ -d "\$path" \]\] \|\| continue/u,
      `${jobName}: must skip missing xcresult bundles`,
    );
    assert.doesNotMatch(
      step.run,
      /\|\|\s*true\b/u,
      `${jobName}: must not mask xcrun/python failures with || true`,
    );

    const tempRoot = await mkdtemp(path.join(os.tmpdir(), `ios-xcresult-${jobName}-`));
    try {
      const binDir = path.join(tempRoot, "bin");
      const bundlesDir = path.join(tempRoot, "bundles");
      await mkdir(binDir, { recursive: true });
      await mkdir(bundlesDir, { recursive: true });
      await writeFile(
        path.join(binDir, "xcrun"),
        [
          "#!/usr/bin/env bash",
          'if [[ "${MOCK_XCRUN_EXIT:-0}" != "0" ]]; then exit "$MOCK_XCRUN_EXIT"; fi',
          'printf "%s\\n" "${MOCK_XCRUN_STDOUT:-}"',
        ].join("\n") + "\n",
        { mode: 0o755 },
      );

      const scriptPath = path.join(tempRoot, "print-ios-failures.sh");
      await writeFile(scriptPath, step.run.replaceAll("${{ runner.temp }}", bundlesDir), {
        mode: 0o755,
      });
      const runStep = (extraEnv = {}) =>
        spawnSync("bash", [scriptPath], {
          encoding: "utf8",
          env: {
            ...process.env,
            PATH: `${binDir}:${process.env.PATH}`,
            ...extraEnv,
          },
        });

      assert.equal(
        runStep({ MOCK_XCRUN_EXIT: "9" }).status,
        0,
        `${jobName}: missing bundles must continue cleanly`,
      );

      await mkdir(path.join(bundlesDir, "AidenOnTheGoSimulator.xcresult"));
      const valid = runStep({
        MOCK_XCRUN_STDOUT: JSON.stringify({
          testFailures: [
            {
              testName: "AidenTests.testExample",
              failureText: "Expected 1\nGot 2",
            },
          ],
        }),
      });
      assert.equal(valid.status, 0, valid.stderr);
      assert.match(valid.stdout, /^::error title=AidenTests\.testExample::Expected 1 Got 2$/mu);

      assert.notEqual(
        runStep({ MOCK_XCRUN_EXIT: "1" }).status,
        0,
        `${jobName}: xcrun error must fail step`,
      );
      assert.notEqual(
        runStep({ MOCK_XCRUN_STDOUT: "not-json" }).status,
        0,
        `${jobName}: invalid JSON must fail step`,
      );
    } finally {
      await rm(tempRoot, { recursive: true, force: true });
    }
  }
});

function assertFailureReceiptWorkflowPolicy({ ciWorkflow, releaseWorkflow }) {
  for (const [workflowName, raw] of [
    ["ci.yml", ciWorkflow],
    ["release.yml", releaseWorkflow],
  ]) {
    const doc = parse(raw);
    let receiptCommands = 0;
    for (const [jobName, job] of Object.entries(doc.jobs ?? {})) {
      for (const step of job.steps ?? []) {
        if (typeof step.run !== "string") continue;
        if (!/diagnostics:failure-receipt|write-diagnostic-failure-receipt\.mjs/u.test(step.run))
          continue;
        receiptCommands += 1;
        const match = step.run
          .trim()
          .match(
            /^(?:npm run diagnostics:failure-receipt --|node scripts\/write-diagnostic-failure-receipt\.mjs)\s+(\S+)\s+(\S+)\s+(\S+)\s+(\S+)$/u,
          );
        assert.ok(
          match,
          `${workflowName}:${jobName}:${step.name} must pass exactly 4 receipt arguments`,
        );
        const detailsArg = match[4];
        assert.ok(
          detailsArg === "--no-details" || detailsArg.endsWith("safe-test-details.json"),
          `${workflowName}:${jobName}:${step.name} must pass safe-test-details.json or --no-details`,
        );
      }
    }
    assert.ok(receiptCommands >= 1, `${workflowName} must build sanitized failure receipts`);
  }

  const parsedRelease = parse(releaseWorkflow);
  const e2eJobSteps = parsedRelease.jobs["macos-e2e"]?.steps ?? [];
  const diagJobSteps = parsedRelease.jobs["macos-e2e-diagnostics"]?.steps ?? [];
  const e2eStep = e2eJobSteps.find((step) => step.name === "Run deterministic Electron E2E gate");
  const diagStep = diagJobSteps.find(
    (step) => step.name === "Verify production-profile diagnostics support workflow",
  );
  assert.ok(e2eStep?.id, "release.yml E2E gate must declare a step id");
  assert.ok(diagStep?.id, "release.yml production diagnostics E2E gate must declare a step id");

  for (const [jobLabel, jobSteps, stepId] of [
    ["macos-e2e", e2eJobSteps, e2eStep.id],
    ["macos-e2e-diagnostics", diagJobSteps, diagStep.id],
  ]) {
    const expectedOutcomeGate = `steps.${stepId}.outcome == 'failure'`;
    for (const stepName of [
      "Build sanitized E2E failure receipt",
      "Upload sanitized E2E failure receipt",
    ]) {
      const step = jobSteps.find((entry) => entry.name === stepName);
      assert.ok(step?.if, `release.yml:${jobLabel} ${stepName} must have an if condition`);
      assert.ok(
        step.if.includes("failure()") && step.if.includes(expectedOutcomeGate),
        `release.yml:${jobLabel} ${stepName} must gate on E2E step failure outcome`,
      );
    }
  }
}

test("workflow failure receipts require explicit details argument and gate release receipts on E2E outcomes", async () => {
  const [ciWorkflow, releaseWorkflow] = await Promise.all([
    readFile(workflowUrl, "utf8"),
    readFile(releaseWorkflowUrl, "utf8"),
  ]);
  assertFailureReceiptWorkflowPolicy({ ciWorkflow, releaseWorkflow });

  for (const [name, mutateCi, mutateRelease] of [
    [
      "3-argument ci receipt call",
      (s) =>
        s.replace(
          "electron-e2e test-failed test-results/safe-test-details.json",
          "electron-e2e test-failed",
        ),
      (s) => s,
    ],
    [
      "3-argument release receipt call",
      (s) => s,
      (s) =>
        s.replace(
          "electron-e2e test-failed test-results/safe-test-details.json",
          "electron-e2e test-failed",
        ),
    ],
    ["missing release E2E step id", (s) => s, (s) => s.replace("        id: e2e\n", "")],
    [
      "ungated release receipt upload",
      (s) => s,
      (s) =>
        s.replace(
          "- name: Upload sanitized E2E failure receipt\n        if: ${{ failure() && steps.e2e.outcome == 'failure' }}",
          "- name: Upload sanitized E2E failure receipt\n        if: ${{ failure() }}",
        ),
    ],
  ]) {
    assert.throws(
      () =>
        assertFailureReceiptWorkflowPolicy({
          ciWorkflow: mutateCi(ciWorkflow),
          releaseWorkflow: mutateRelease(releaseWorkflow),
        }),
      undefined,
      name,
    );
  }
});

test("wire-budget-report.yml stays isolated to trusted default-branch .github/scripts and benchmarks.yml splits Ubuntu and macOS runs", async () => {
  const wireReportWorkflow = parse(
    await readFile(new URL("../.github/workflows/wire-budget-report.yml", import.meta.url), "utf8"),
  );
  assert.deepEqual(wireReportWorkflow.permissions, { contents: "read" });
  assert.deepEqual(wireReportWorkflow.on?.workflow_run?.workflows, ["CI"]);
  assert.deepEqual(wireReportWorkflow.on?.workflow_run?.types, ["completed"]);

  const reportJobNames = Object.keys(wireReportWorkflow.jobs ?? {});
  assert.deepEqual(reportJobNames, ["comment"]);
  const commentJob = wireReportWorkflow.jobs.comment;
  assert.equal(commentJob["runs-on"], "ubuntu-24.04");
  assert.deepEqual(commentJob.permissions, {
    contents: "read",
    actions: "read",
    "pull-requests": "write",
  });
  const checkoutStep = commentJob.steps.find((step) =>
    String(step.uses ?? "").startsWith("actions/checkout@"),
  );
  assert.ok(checkoutStep, "wire-budget-report.yml must check out trusted scripts");
  assert.equal(checkoutStep.with?.ref, "${{ github.event.repository.default_branch }}");
  assert.equal(checkoutStep.with?.["sparse-checkout"], ".github/scripts");
  assert.equal(checkoutStep.with?.["sparse-checkout-cone-mode"], false);
  assert.equal(checkoutStep.with?.["persist-credentials"], false);

  const benchmarksWorkflow = parse(
    await readFile(new URL("../.github/workflows/benchmarks.yml", import.meta.url), "utf8"),
  );
  assert.deepEqual(benchmarksWorkflow.permissions, { contents: "read" });
  assert.ok(Array.isArray(benchmarksWorkflow.on?.schedule));
  assert.equal(benchmarksWorkflow.jobs["ubuntu-benchmarks"]?.["runs-on"], "ubuntu-24.04");
  assert.equal(benchmarksWorkflow.jobs["macos-transcript-benchmark"]?.["runs-on"], "macos-26");
});

const REMOTE_SERVER_FILE_RE =
  /^main\/(?:services|handlers)\/(?:[^/]+\/)*aiden-remote[^/]*(?:\/.*)?$/u;
const CLI_REMOTE_FILE_RE = /^packages\/cli\/src\/remote[^/]*\.ts$/u;

async function walkNonTestFiles(rootDir, relativeDir, extensionRe) {
  const results = [];
  const startDir = path.join(rootDir, relativeDir);
  if (!existsSync(startDir)) return results;
  async function visit(dir) {
    for (const entry of await readdir(dir, { withFileTypes: true })) {
      const fullPath = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        if (entry.name === "node_modules" || entry.name === "fixtures" || entry.name === "dist") {
          continue;
        }
        await visit(fullPath);
      } else if (extensionRe.test(entry.name) && !/\.test\./u.test(entry.name)) {
        results.push(path.relative(rootDir, fullPath).split(path.sep).join("/"));
      }
    }
  }
  await visit(startDir);
  return results.sort();
}

async function walkTestFiles(rootDir, relativeDirs) {
  const results = [];
  async function visit(dir) {
    for (const entry of await readdir(dir, { withFileTypes: true })) {
      const fullPath = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        if (entry.name === "node_modules" || entry.name === "fixtures" || entry.name === "dist") {
          continue;
        }
        await visit(fullPath);
      } else if (/\.test\.(?:cjs|mjs|js|ts|tsx)$/u.test(entry.name)) {
        results.push(path.relative(rootDir, fullPath).split(path.sep).join("/"));
      }
    }
  }
  for (const relativeDir of relativeDirs) {
    const startDir = path.join(rootDir, relativeDir);
    if (existsSync(startDir)) {
      await visit(startDir);
    }
  }
  return results.sort();
}

async function collectRoutingPolicyGroundTruth(rootDir) {
  const rootConfigPath = path.join(rootDir, "tsconfig.json");
  const rootParsed = ts.parseJsonConfigFileContent(
    ts.readConfigFile(rootConfigPath, ts.sys.readFile).config,
    ts.sys,
    rootDir,
  );
  const cliConfigPath = path.join(rootDir, "packages/cli/tsconfig.json");
  const cliParsed = ts.parseJsonConfigFileContent(
    ts.readConfigFile(cliConfigPath, ts.sys.readFile).config,
    ts.sys,
    path.join(rootDir, "packages/cli"),
  );
  const compilerHost = ts.createCompilerHost(rootParsed.options);

  const importCache = new Map();
  async function resolveLocalImports(fileRel) {
    if (importCache.has(fileRel)) return importCache.get(fileRel);
    const absPath = path.join(rootDir, fileRel);
    if (!existsSync(absPath)) {
      importCache.set(fileRel, []);
      return [];
    }
    const sourceText = await readFile(absPath, "utf8");
    const sourceFile = ts.createSourceFile(absPath, sourceText, ts.ScriptTarget.Latest, false);
    const options = fileRel.startsWith("packages/cli/") ? cliParsed.options : rootParsed.options;
    const resolved = new Set();
    function visit(node) {
      let specifier = null;
      if (
        (ts.isImportDeclaration(node) || ts.isExportDeclaration(node)) &&
        node.moduleSpecifier &&
        ts.isStringLiteral(node.moduleSpecifier)
      ) {
        specifier = node.moduleSpecifier.text;
      } else if (
        ts.isCallExpression(node) &&
        node.expression.kind === ts.SyntaxKind.ImportKeyword &&
        node.arguments.length === 1 &&
        ts.isStringLiteral(node.arguments[0])
      ) {
        specifier = node.arguments[0].text;
      } else if (
        ts.isImportTypeNode(node) &&
        ts.isLiteralTypeNode(node.argument) &&
        ts.isStringLiteral(node.argument.literal)
      ) {
        specifier = node.argument.literal.text;
      }
      if (specifier && (specifier.startsWith(".") || specifier.startsWith("@/"))) {
        const lookup = ts.resolveModuleName(specifier, absPath, options, compilerHost);
        if (lookup.resolvedModule && !lookup.resolvedModule.isExternalLibraryImport) {
          const rel = path
            .relative(rootDir, lookup.resolvedModule.resolvedFileName)
            .split(path.sep)
            .join("/");
          if (!rel.startsWith("..") && !rel.includes("node_modules")) {
            resolved.add(rel);
          }
        }
      }
      ts.forEachChild(node, visit);
    }
    visit(sourceFile);
    const list = [...resolved].sort();
    importCache.set(fileRel, list);
    return list;
  }

  const [mainFiles, cliFiles, iosFiles, androidFiles, docsFiles, testFiles] = await Promise.all([
    walkNonTestFiles(rootDir, "main", /\.(?:ts|tsx|mts|cts)$/u),
    walkNonTestFiles(rootDir, "packages/cli/src", /\.(?:ts|tsx|mts|cts)$/u),
    walkNonTestFiles(rootDir, "ios", /\.swift$/u),
    walkNonTestFiles(rootDir, "android", /\.kts?$/u),
    walkNonTestFiles(rootDir, "docs", /\.(?:md|markdown)$/u),
    walkTestFiles(rootDir, ["main", "renderer", "scripts"]),
  ]);

  const remoteEntrypoints = [
    ...mainFiles.filter((file) => REMOTE_SERVER_FILE_RE.test(file)),
    ...cliFiles.filter((file) => CLI_REMOTE_FILE_RE.test(file)),
  ].sort();

  const nativeCitedShared = new Set();
  await Promise.all(
    [...iosFiles, ...androidFiles].map(async (nativeFile) => {
      const text = await readFile(path.join(rootDir, nativeFile), "utf8");
      for (const match of text.matchAll(/renderer\/shared\/[A-Za-z0-9._/-]+\.tsx?/gu)) {
        if (existsSync(path.join(rootDir, match[0]))) {
          nativeCitedShared.add(match[0]);
        }
      }
    }),
  );

  const cliProgram = ts.createProgram(cliParsed.fileNames, cliParsed.options);
  const cliNonSharedRendererFiles = new Set();
  for (const sourceFile of cliProgram.getSourceFiles()) {
    if (sourceFile.isDeclarationFile) continue;
    const rel = path.relative(rootDir, sourceFile.fileName).split(path.sep).join("/");
    if (rel.startsWith("renderer/") && !rel.startsWith("renderer/shared/")) {
      cliNonSharedRendererFiles.add(rel);
    }
  }

  const rootPkg = JSON.parse(await readFile(path.join(rootDir, "package.json"), "utf8"));
  const policyTestFiles = new Set(
    [
      ...String(rootPkg.scripts?.["test:ci-policy"] ?? "").matchAll(
        /scripts\/[^\s]+\.test\.[cm]?js/gu,
      ),
    ].map((match) => match[0]),
  );
  const existingDocs = new Set(docsFiles);
  const unitTestedDocs = new Set();
  await Promise.all(
    testFiles
      .filter((testFile) => !policyTestFiles.has(testFile))
      .map(async (testFile) => {
        const text = await readFile(path.join(rootDir, testFile), "utf8");
        if (!/readFile(?:Sync)?/u.test(text)) return;
        for (const match of text.matchAll(/(?:\.\.\/)*docs\/[A-Za-z0-9._/-]+\.(?:md|markdown)/gu)) {
          const normalized = match[0].replace(/^(?:\.\.\/)+/u, "");
          if (existingDocs.has(normalized)) unitTestedDocs.add(normalized);
        }
        for (const match of text.matchAll(
          /["']docs["']\s*,\s*["']([A-Za-z0-9._/-]+\.(?:md|markdown))["']/gu,
        )) {
          const normalized = `docs/${match[1]}`;
          if (existingDocs.has(normalized)) unitTestedDocs.add(normalized);
        }
      }),
  );

  return {
    cliNonSharedRendererFiles: [...cliNonSharedRendererFiles].sort(),
    nativeCitedShared: [...nativeCitedShared].sort(),
    remoteEntrypoints,
    resolveLocalImports,
    unitTestedDocs: [...unitTestedDocs].sort(),
  };
}

async function assertCiRoutingManifestPolicy(manifest, groundTruth, rootDir = repoRoot) {
  assert.equal(manifest.version, 1, "scripts/ci-routing-manifest.json must declare version: 1");
  const listFields = [
    "mobileSharedContracts",
    "remoteServerModules",
    "remoteStopNodes",
    "cliRendererModules",
    "desktopConsumedDocuments",
  ];
  for (const field of listFields) {
    const entries = manifest[field];
    assert.ok(Array.isArray(entries), `${field} must be an array`);
    assert.deepEqual(entries, [...new Set(entries)].sort(), `${field} must be sorted and unique`);
    const missingOnDisk = entries.filter((entry) => !existsSync(path.join(rootDir, entry)));
    assert.deepEqual(
      missingOnDisk,
      [],
      `${field} lists paths that do not exist on disk:\n${missingOnDisk.join("\n")}`,
    );
  }

  const mobileShared = new Set(manifest.mobileSharedContracts);
  const remoteServerModules = new Set(manifest.remoteServerModules);
  const remoteStopNodes = new Set(manifest.remoteStopNodes);
  const cliRendererModules = new Set(manifest.cliRendererModules);
  const desktopConsumedDocs = new Set(manifest.desktopConsumedDocuments);

  const overlap = manifest.remoteServerModules.filter((entry) => remoteStopNodes.has(entry));
  assert.deepEqual(
    overlap,
    [],
    `remoteServerModules and remoteStopNodes must be disjoint:\n${overlap.join("\n")}`,
  );
  const remoteEntrypointsInStopNodes = manifest.remoteStopNodes.filter(
    (entry) => REMOTE_SERVER_FILE_RE.test(entry) || CLI_REMOTE_FILE_RE.test(entry),
  );
  assert.deepEqual(
    remoteEntrypointsInStopNodes,
    [],
    `Remote entrypoints must not be listed in remoteStopNodes:\n${remoteEntrypointsInStopNodes.join("\n")}`,
  );
  for (const hub of ["main/loaded-subsystems.ts", "main/services/chat-store.ts"]) {
    assert.ok(
      remoteStopNodes.has(hub),
      `Desktop wiring hub ${hub} must stay in remoteStopNodes so desktop edits skip mobile runners`,
    );
  }

  // Walk imports from all Remote entrypoints, remoteServerModules, and mobileSharedContracts,
  // stopping at remoteStopNodes. Every imported file must be explicitly classified.
  const visited = new Set([
    ...groundTruth.remoteEntrypoints,
    ...manifest.remoteServerModules,
    ...manifest.mobileSharedContracts,
  ]);
  const queue = [...visited];
  const uncategorizedShared = new Set();
  const uncategorizedRemoteDeps = new Set();

  while (queue.length > 0) {
    const current = queue.shift();
    for (const imported of await groundTruth.resolveLocalImports(current)) {
      if (imported.startsWith("renderer/shared/")) {
        if (!mobileShared.has(imported)) {
          uncategorizedShared.add(`${imported} (imported by ${current})`);
        } else if (!visited.has(imported)) {
          visited.add(imported);
          queue.push(imported);
        }
      } else if (
        REMOTE_SERVER_FILE_RE.test(imported) ||
        CLI_REMOTE_FILE_RE.test(imported) ||
        remoteServerModules.has(imported)
      ) {
        if (!visited.has(imported)) {
          visited.add(imported);
          queue.push(imported);
        }
      } else if (!remoteStopNodes.has(imported)) {
        uncategorizedRemoteDeps.add(`${imported} (imported by ${current})`);
      }
    }
  }

  assert.deepEqual(
    [...uncategorizedShared].sort(),
    [],
    `Remote shared contracts missing from scripts/ci-routing-manifest.json mobileSharedContracts:\n${[...uncategorizedShared].sort().join("\n")}`,
  );
  assert.deepEqual(
    [...uncategorizedRemoteDeps].sort(),
    [],
    `Remote dependencies missing from scripts/ci-routing-manifest.json remoteServerModules or remoteStopNodes:\n${[...uncategorizedRemoteDeps].sort().join("\n")}`,
  );

  const missingNativeCitations = groundTruth.nativeCitedShared.filter(
    (entry) => !mobileShared.has(entry),
  );
  assert.deepEqual(
    missingNativeCitations,
    [],
    `Native iOS/Android cited renderer/shared contracts missing from mobileSharedContracts:\n${missingNativeCitations.join("\n")}`,
  );

  const missingCliRenderer = groundTruth.cliNonSharedRendererFiles.filter(
    (entry) => !cliRendererModules.has(entry),
  );
  assert.deepEqual(
    missingCliRenderer,
    [],
    `CLI-compiled non-shared renderer files missing from cliRendererModules:\n${missingCliRenderer.join("\n")}`,
  );

  const missingTestedDocs = groundTruth.unitTestedDocs.filter(
    (entry) => !desktopConsumedDocs.has(entry),
  );
  assert.deepEqual(
    missingTestedDocs,
    [],
    `Unit-tested docs/*.md files missing from desktopConsumedDocuments:\n${missingTestedDocs.join("\n")}`,
  );
}

test("scripts/ci-routing-manifest.json stays complete against Remote imports, native citations, CLI renderer files, and unit-tested docs", async () => {
  const manifest = readRoutingManifest();
  const groundTruth = await collectRoutingPolicyGroundTruth(repoRoot);
  await assertCiRoutingManifestPolicy(manifest, groundTruth);

  // Verify the policy fails closed and names the missing file for each drift class.
  const mutations = [
    [
      "missing Remote shared contract",
      {
        ...manifest,
        mobileSharedContracts: manifest.mobileSharedContracts.filter(
          (entry) => entry !== "renderer/shared/chat-started-by.ts",
        ),
      },
      /renderer\/shared\/chat-started-by\.ts/u,
    ],
    [
      "missing native-cited shared contract",
      {
        ...manifest,
        mobileSharedContracts: manifest.mobileSharedContracts.filter(
          (entry) => entry !== "renderer/shared/generation-thinking.ts",
        ),
      },
      /renderer\/shared\/generation-thinking\.ts/u,
    ],
    [
      "missing Remote main/ server module or stop-node",
      {
        ...manifest,
        remoteServerModules: manifest.remoteServerModules.filter(
          (entry) => entry !== "main/shared/guards.ts",
        ),
      },
      /main\/shared\/guards\.ts/u,
    ],
    [
      "missing CLI renderer module",
      {
        ...manifest,
        cliRendererModules: manifest.cliRendererModules.filter(
          (entry) => entry !== "renderer/lib/settings-section.ts",
        ),
      },
      /renderer\/lib\/settings-section\.ts/u,
    ],
    [
      "missing unit-tested doc",
      {
        ...manifest,
        desktopConsumedDocuments: manifest.desktopConsumedDocuments.filter(
          (entry) => entry !== "docs/analytics.md",
        ),
      },
      /docs\/analytics\.md/u,
    ],
  ];

  for (const [label, mutated, pattern] of mutations) {
    await assert.rejects(() => assertCiRoutingManifestPolicy(mutated, groundTruth), pattern, label);
  }
});

function assertWorkflowCredentialAndTimeoutHardening(workflowsByName) {
  assert.ok(workflowsByName.size >= 8, "expected at least 8 workflow files");

  for (const [fileName, doc] of workflowsByName.entries()) {
    const jobs = doc?.jobs ?? {};
    assert.ok(Object.keys(jobs).length > 0, `${fileName} must declare at least one job`);

    for (const [jobName, job] of Object.entries(jobs)) {
      const timeout = job["timeout-minutes"];
      assert.ok(
        typeof timeout === "number" && Number.isInteger(timeout) && timeout > 0,
        `${fileName}:${jobName} must declare a positive integer timeout-minutes`,
      );

      for (const step of job.steps ?? []) {
        if (typeof step?.uses === "string" && step.uses.startsWith("actions/checkout@")) {
          assert.equal(
            step.with?.["persist-credentials"],
            false,
            `${fileName}:${jobName} checkout step "${step.name ?? step.uses}" must set persist-credentials: false`,
          );
        }
      }
    }
  }

  const pullfrogDoc = workflowsByName.get("pullfrog.yml");
  assert.ok(pullfrogDoc, "pullfrog.yml must be present");
  assert.equal(
    pullfrogDoc.jobs?.pullfrog?.["timeout-minutes"],
    130,
    "pullfrog.yml:pullfrog must set timeout-minutes: 130",
  );

  const releaseDoc = workflowsByName.get("release.yml");
  assert.ok(releaseDoc, "release.yml must be present");
  for (const jobName of ["prepare", "release", "linux-release", "publish"]) {
    const versionStep = (releaseDoc.jobs?.[jobName]?.steps ?? []).find(
      (step) => step.id === "version",
    );
    assert.ok(versionStep, `release.yml:${jobName} must declare a version preflight step`);
    const runScript = String(versionStep.run ?? "");
    assert.match(
      runScript,
      /GIT_CONFIG_COUNT=1/u,
      `release.yml:${jobName} tag check must authenticate via GIT_CONFIG_COUNT=1`,
    );
    assert.match(
      runScript,
      /GIT_CONFIG_KEY_0="http\.\$\{GITHUB_SERVER_URL:-https:\/\/github\.com\}\/\.extraheader"/u,
      `release.yml:${jobName} tag check must scope GIT_CONFIG_KEY_0 to the GitHub server extraheader`,
    );
    assert.match(
      runScript,
      /GIT_CONFIG_VALUE_0="AUTHORIZATION: basic \$\{auth_header\}"/u,
      `release.yml:${jobName} tag check must pass basic auth via GIT_CONFIG_VALUE_0`,
    );
    assert.match(
      runScript,
      /git ls-remote --tags origin/u,
      `release.yml:${jobName} tag check must invoke git ls-remote --tags origin`,
    );
  }

  const macosReleaseJob = releaseDoc.jobs?.release;
  assert.ok(macosReleaseJob, "release.yml:release must exist");
  assert.equal(
    macosReleaseJob.env?.APPLE_API_KEY_P8,
    undefined,
    "release.yml:release must not expose APPLE_API_KEY_P8 in job env",
  );
  const keySteps = (macosReleaseJob.steps ?? []).filter(
    (step) => step?.env && Object.prototype.hasOwnProperty.call(step.env, "APPLE_API_KEY_P8"),
  );
  assert.deepEqual(
    keySteps.map((step) => step.name),
    ["Prepare App Store Connect key"],
    "release.yml:release must scope APPLE_API_KEY_P8 only to Prepare App Store Connect key",
  );
  const prepareKeyIndex = macosReleaseJob.steps.findIndex(
    (step) => step.name === "Prepare App Store Connect key",
  );
  const cleanupKeyIndex = macosReleaseJob.steps.findIndex(
    (step) =>
      step.if === "${{ always() }}" &&
      /rm -f ["']?\$RUNNER_TEMP["']?\/AuthKey_\*\.p8/u.test(String(step.run ?? "")),
  );
  assert.ok(
    prepareKeyIndex >= 0 && cleanupKeyIndex > prepareKeyIndex,
    "release.yml:release must delete $RUNNER_TEMP/AuthKey_*.p8 under if: ${{ always() }} after writing the key",
  );
}

test("every workflow disables persisted checkout credentials, bounds job timeouts, authenticates private tag checks, and cleans up signing keys", async () => {
  const entries = (await readdir(workflowsDirUrl)).filter((name) => name.endsWith(".yml")).sort();
  const rawByName = new Map(
    await Promise.all(
      entries.map(async (name) => [name, await readFile(new URL(name, workflowsDirUrl), "utf8")]),
    ),
  );
  const parseAll = (overrides = new Map()) =>
    new Map(entries.map((name) => [name, parse(overrides.get(name) ?? rawByName.get(name))]));

  assertWorkflowCredentialAndTimeoutHardening(parseAll());

  const missingPersist = parseAll();
  delete missingPersist.get("ci.yml").jobs.static.steps[0].with["persist-credentials"];
  assert.throws(
    () => assertWorkflowCredentialAndTimeoutHardening(missingPersist),
    /persist-credentials: false/u,
  );

  const missingTimeout = parseAll();
  delete missingTimeout.get("pullfrog.yml").jobs.pullfrog["timeout-minutes"];
  assert.throws(
    () => assertWorkflowCredentialAndTimeoutHardening(missingTimeout),
    /positive integer timeout-minutes/u,
  );

  const wrongPullfrogTimeout = parseAll();
  wrongPullfrogTimeout.get("pullfrog.yml").jobs.pullfrog["timeout-minutes"] = 360;
  assert.throws(
    () => assertWorkflowCredentialAndTimeoutHardening(wrongPullfrogTimeout),
    /timeout-minutes: 130/u,
  );

  const unauthenticatedTagCheck = parseAll();
  const prepareVersion = unauthenticatedTagCheck
    .get("release.yml")
    .jobs.prepare.steps.find((step) => step.id === "version");
  prepareVersion.run = 'git ls-remote --tags origin "refs/tags/v1.0.0"';
  assert.throws(
    () => assertWorkflowCredentialAndTimeoutHardening(unauthenticatedTagCheck),
    /GIT_CONFIG_COUNT=1/u,
  );

  const missingKeyCleanup = parseAll();
  missingKeyCleanup.get("release.yml").jobs.release.steps = missingKeyCleanup
    .get("release.yml")
    .jobs.release.steps.filter((step) => step.name !== "Clean up App Store Connect key");
  assert.throws(
    () => assertWorkflowCredentialAndTimeoutHardening(missingKeyCleanup),
    /AuthKey_\*\.p8/u,
  );
});

test("dependency review, scheduled OSV-Scanner, release preflight audits, and osv-scanner.toml stay blocking and policy-compliant", async () => {
  const dependencyAuditWorkflowUrl = new URL(
    "../.github/workflows/dependency-audit.yml",
    import.meta.url,
  );
  const osvConfigUrl = new URL("../osv-scanner.toml", import.meta.url);
  const [
    ciRaw,
    depAuditRaw,
    releaseRaw,
    serverBundleRaw,
    osvConfigRaw,
    packageJsonRaw,
    agentsDoc,
    ciDoc,
  ] = await Promise.all([
    readFile(workflowUrl, "utf8"),
    readFile(dependencyAuditWorkflowUrl, "utf8"),
    readFile(releaseWorkflowUrl, "utf8"),
    readFile(serverBundleWorkflowUrl, "utf8"),
    readFile(osvConfigUrl, "utf8"),
    readFile(packageJsonUrl, "utf8"),
    readFile(new URL("../AGENTS.md", import.meta.url), "utf8"),
    readFile(new URL("../docs/ci.md", import.meta.url), "utf8"),
  ]);

  const ciDocYaml = parse(ciRaw);
  const depAuditYaml = parse(depAuditRaw);
  const releaseYaml = parse(releaseRaw);
  const serverBundleYaml = parse(serverBundleRaw);

  // 1. PR dependency-review job in ci.yml
  const depReview = ciDocYaml.jobs["dependency-review"];
  assert.ok(depReview, "ci.yml must define dependency-review job");
  assert.equal(depReview["runs-on"], "ubuntu-24.04");
  assert.ok(depReview["timeout-minutes"] > 0, "dependency-review must declare timeout-minutes");
  assert.deepEqual([depReview.needs].flat(), ["stitchbot-gate"]);
  assert.equal(
    depReview.if,
    "${{ always() && !cancelled() && (needs.stitchbot-gate.result == 'success' || needs.stitchbot-gate.result == 'skipped') && github.event_name == 'pull_request' }}",
  );
  assert.deepEqual(depReview.permissions, { contents: "read" });
  assert.equal(depReview["continue-on-error"], undefined);
  const depReviewCheckout = depReview.steps.find((s) => s.uses?.startsWith("actions/checkout@"));
  assert.equal(depReviewCheckout?.with?.["persist-credentials"], false);
  const depReviewDetect = depReview.steps.find((s) =>
    String(s.run ?? "").includes("node scripts/audit-deps.mjs --prepare-pr-diff"),
  );
  assert.ok(depReviewDetect, "dependency-review must detect changed dependency manifests");
  const depReviewOsvSteps = depReview.steps.filter((s) =>
    s.uses?.startsWith("google/osv-scanner-action/osv-scanner-action@"),
  );
  assert.equal(
    depReviewOsvSteps.length,
    2,
    "dependency-review must run SHA-pinned OSV-Scanner for head and base lockfiles",
  );
  for (const step of depReviewOsvSteps) {
    assert.match(
      step.uses,
      /^google\/osv-scanner-action\/osv-scanner-action@[0-9a-f]{40}$/u,
      "dependency-review OSV-Scanner action must be 40-char SHA pinned",
    );
    const args = String(step.with?.["scan-args"] ?? "");
    assert.match(args, /--config=osv-scanner\.toml/u);
    assert.doesNotMatch(args, /resources\/design-app-template|resources\/design-board-runner/u);
  }
  const depReviewGate = depReview.steps.find((s) =>
    String(s.run ?? "").includes("node scripts/audit-deps.mjs --evaluate-json"),
  );
  assert.ok(
    depReviewGate,
    "dependency-review must block on newly introduced high/critical findings",
  );
  assert.match(String(depReviewGate.run ?? ""), /--base-json\b/u);
  assert.equal(depReviewGate["continue-on-error"], undefined);

  // 2. Daily & main-push dependency-audit.yml workflow
  assertTopLevelReadOnlyPermissions(depAuditRaw, "dependency-audit.yml");
  assert.ok(Array.isArray(depAuditYaml.on?.schedule) && depAuditYaml.on.schedule.length > 0);
  assert.ok("workflow_dispatch" in (depAuditYaml.on ?? {}));
  assert.deepEqual(depAuditYaml.on?.push?.branches, ["main"]);
  const osvJob = depAuditYaml.jobs["osv-scan"];
  assert.ok(osvJob, "dependency-audit.yml must define osv-scan job");
  assert.equal(osvJob["runs-on"], "ubuntu-24.04");
  assert.ok(osvJob["timeout-minutes"] > 0, "dependency-audit.yml:osv-scan must declare timeout");
  assert.deepEqual(osvJob.permissions, { contents: "read", "security-events": "write" });
  const osvCheckout = osvJob.steps.find((s) => s.uses?.startsWith("actions/checkout@"));
  assert.equal(osvCheckout?.with?.["persist-credentials"], false);
  const exportAndroidStep = osvJob.steps.find((s) =>
    String(s.run ?? "").includes("--export-android-lockfile"),
  );
  assert.ok(exportAndroidStep, "dependency-audit.yml must export Android Gradle catalog lockfile");
  const osvScannerSteps = osvJob.steps.filter((s) =>
    s.uses?.startsWith("google/osv-scanner-action/osv-scanner-action@"),
  );
  assert.ok(
    osvScannerSteps.length >= 2,
    "dependency-audit.yml must run OSV-Scanner for SARIF and JSON",
  );
  for (const step of osvScannerSteps) {
    assert.match(
      step.uses,
      /^google\/osv-scanner-action\/osv-scanner-action@[0-9a-f]{40}$/u,
      "OSV-Scanner action must be 40-char SHA pinned",
    );
    const args = String(step.with?.["scan-args"] ?? "");
    assert.match(args, /--config=osv-scanner\.toml/u);
    for (const expectedTarget of [
      "package-lock.json",
      "packages/cli/package-lock.json",
      "native/computer-use-broker/Cargo.lock",
      "native/linux-managed-payload/Cargo.lock",
      "gradle.lockfile:.osv-android-deps.lockfile",
      "ios/AidenOnTheGo.xcodeproj/project.xcworkspace/xcshareddata/swiftpm/Package.resolved",
    ]) {
      assert.ok(args.includes(expectedTarget), `OSV-Scanner must scan ${expectedTarget}`);
    }
    assert.doesNotMatch(args, /resources\/design-app-template|resources\/design-board-runner/u);
  }
  const uploadSarifStep = osvJob.steps.find((s) =>
    s.uses?.startsWith("github/codeql-action/upload-sarif@"),
  );
  assert.ok(uploadSarifStep, "dependency-audit.yml must upload SARIF to GitHub Security");
  assert.match(uploadSarifStep.uses, /^github\/codeql-action\/upload-sarif@[0-9a-f]{40}$/u);
  assert.equal(uploadSarifStep["continue-on-error"], undefined);
  const depAuditGateStep = osvJob.steps.find((s) =>
    String(s.run ?? "").includes("node scripts/audit-deps.mjs --evaluate-json"),
  );
  assert.ok(depAuditGateStep, "dependency-audit.yml must block on unwaived high/critical findings");
  assert.equal(depAuditGateStep["continue-on-error"], undefined);

  // 3. Release preflight audit in release.yml
  const releaseAudit = releaseYaml.jobs["dependency-audit"];
  assert.ok(releaseAudit, "release.yml must define dependency-audit job");
  assert.equal(releaseAudit["runs-on"], "ubuntu-24.04");
  assert.ok(releaseAudit["timeout-minutes"] > 0);
  assert.deepEqual(releaseAudit.permissions, { contents: "read" });
  const releaseAuditCheckout = releaseAudit.steps.find((s) =>
    s.uses?.startsWith("actions/checkout@"),
  );
  assert.equal(releaseAuditCheckout?.with?.["persist-credentials"], false);
  const releaseOsvStep = releaseAudit.steps.find((s) =>
    s.uses?.startsWith("google/osv-scanner-action/osv-scanner-action@"),
  );
  assert.ok(releaseOsvStep, "release.yml:dependency-audit must run OSV-Scanner");
  const releaseOsvArgs = String(releaseOsvStep.with?.["scan-args"] ?? "");
  for (const target of [
    "package-lock.json",
    "native/computer-use-broker/Cargo.lock",
    "native/linux-managed-payload/Cargo.lock",
  ]) {
    assert.ok(releaseOsvArgs.includes(target), `release.yml must scan ${target}`);
  }
  const releaseGateStep = releaseAudit.steps.find((s) =>
    String(s.run ?? "").includes("node scripts/audit-deps.mjs --evaluate-json"),
  );
  assert.ok(releaseGateStep, "release.yml:dependency-audit must block on high/critical findings");
  assert.equal(releaseGateStep["continue-on-error"], undefined);
  assert.ok([releaseYaml.jobs["macos-build"].needs].flat().includes("dependency-audit"));
  assert.ok([releaseYaml.jobs["linux-release"].needs].flat().includes("dependency-audit"));

  // 4. Server bundle preflight audit in server-bundle.yml (Linux-only Docker action gates matrix)
  const serverBundleAudit = serverBundleYaml.jobs["dependency-audit"];
  assert.ok(serverBundleAudit, "server-bundle.yml must define dependency-audit job");
  assert.equal(serverBundleAudit["runs-on"], "ubuntu-24.04");
  assert.ok(serverBundleAudit["timeout-minutes"] > 0);
  assert.deepEqual(serverBundleAudit.permissions, { contents: "read" });
  const serverBundleAuditCheckout = serverBundleAudit.steps.find((s) =>
    s.uses?.startsWith("actions/checkout@"),
  );
  assert.equal(serverBundleAuditCheckout?.with?.["persist-credentials"], false);
  const bundleOsvIdx = serverBundleAudit.steps.findIndex((s) =>
    s.uses?.startsWith("google/osv-scanner-action/osv-scanner-action@"),
  );
  const bundleGateIdx = serverBundleAudit.steps.findIndex((s) =>
    String(s.run ?? "").includes("node scripts/audit-deps.mjs --evaluate-json"),
  );
  assert.ok(
    bundleOsvIdx >= 0 && bundleGateIdx > bundleOsvIdx,
    "server-bundle.yml:dependency-audit must run blocking OSV-Scanner check",
  );
  assert.match(
    String(serverBundleAudit.steps[bundleOsvIdx].with?.["scan-args"] ?? ""),
    /packages\/cli\/package-lock\.json/u,
  );
  assert.equal(serverBundleAudit.steps[bundleGateIdx]["continue-on-error"], undefined);
  assert.ok(
    [serverBundleYaml.jobs.bundle.needs].flat().includes("dependency-audit"),
    "server-bundle.yml:bundle must depend on dependency-audit",
  );

  // 5. osv-scanner.toml waiver discipline
  const osvConfigWithoutComments = osvConfigRaw.replace(/^\s*#.*$/gmu, "");
  assert.doesNotMatch(
    osvConfigWithoutComments,
    /group\s*=\s*"dev"/u,
    "osv-scanner.toml must not ignore devDependencies because packages/cli bundles them",
  );
  const waiverBlocks = osvConfigRaw.split(/^\[\[IgnoredVulns\]\]\s*$/mu).slice(1);
  assert.ok(waiverBlocks.length > 0, "osv-scanner.toml must declare temporary baseline waivers");
  for (const block of waiverBlocks) {
    assert.match(block, /^id\s*=\s*"[^"]+"/mu, "each waiver must declare id");
    assert.match(
      block,
      /^effectiveUntil\s*=\s*\d{4}-\d{2}-\d{2}\b/mu,
      "each waiver must declare YYYY-MM-DD effectiveUntil date",
    );
    assert.match(block, /^reason\s*=\s*"[^"]+"/mu, "each waiver must declare reason");
  }

  // 6. Local audit:deps script, offline verify:static separation, and docs parity
  const { scripts } = JSON.parse(packageJsonRaw);
  assert.equal(scripts["audit:deps"], "node scripts/audit-deps.mjs");
  const { STATIC_VERIFICATION_GATES } = await import("./run-verify-static.mjs");
  assert.equal(
    STATIC_VERIFICATION_GATES.includes("audit:deps"),
    false,
    "audit:deps must not be added to offline STATIC_VERIFICATION_GATES",
  );
  assert.match(agentsDoc, /\bnpm run audit:deps\b/u, "AGENTS.md must document npm run audit:deps");
  assert.match(ciDoc, /\bnpm run audit:deps\b/u, "docs/ci.md must document npm run audit:deps");
});

test("opencode-pty manifest matches build script pins and every CI/release packaging path runs terminal:vendor", async () => {
  const [manifestRaw, ciWorkflow, releaseWorkflow, pkg] = await Promise.all([
    readFile(new URL("../resources/terminal/opencode-pty-artifact.json", import.meta.url), "utf8"),
    readFile(workflowUrl, "utf8"),
    readFile(releaseWorkflowUrl, "utf8"),
    readPackageManifest(),
  ]);

  // 1. Artifact manifest matches scripts/opencode-pty-pins.mjs.
  const manifest = JSON.parse(manifestRaw);
  assertOpencodePtyArtifactManifest(manifest);

  // 2. Every packaging path vendors opencode-pty before electron-builder.
  const ciLinuxStep = workflowStep(ciWorkflow, "Build, install, and verify Linux distributions");
  const vendorIndex = ciLinuxStep.indexOf("npm run terminal:vendor");
  const builderIndex = ciLinuxStep.indexOf("electron-builder --linux");
  assert.ok(
    vendorIndex !== -1 && builderIndex !== -1 && vendorIndex < builderIndex,
    "CI Linux x64 packaging must run npm run terminal:vendor before electron-builder",
  );
  assert.match(ciLinuxStep, /npm run dist:linux/u);
  assert.match(releaseWorkflow, /npm run dist:linux/u);
  assert.match(releaseWorkflow, /npm run dist\b/u);
  assert.match(pkg.scripts["dist:linux"], /npm run terminal:vendor/u);
  assert.match(pkg.scripts["package:linux"], /npm run terminal:vendor/u);
  assert.match(pkg.scripts.package, /npm run terminal:vendor/u);
});

test("website workflow stays isolated from desktop/release pushes and pins Wrangler to website/package.json", async () => {
  const ciDoc = parse(await readFile(workflowUrl, "utf8"));
  const releaseDoc = parse(await readFile(releaseWorkflowUrl, "utf8"));
  const websiteDoc = parse(
    await readFile(new URL("../.github/workflows/website.yml", import.meta.url), "utf8"),
  );
  const cleanupDoc = parse(
    await readFile(
      new URL("../.github/workflows/website-preview-cleanup.yml", import.meta.url),
      "utf8",
    ),
  );
  const websitePkg = JSON.parse(
    await readFile(new URL("../website/package.json", import.meta.url), "utf8"),
  );

  for (const ignoredPath of [
    "website/**",
    ".github/workflows/website.yml",
    ".github/workflows/website-preview-cleanup.yml",
  ]) {
    assert.ok(
      ciDoc.on.push["paths-ignore"]?.includes(ignoredPath),
      `ci.yml push paths-ignore must include ${ignoredPath}`,
    );
    assert.ok(
      releaseDoc.on.push["paths-ignore"]?.includes(ignoredPath),
      `release.yml push paths-ignore must include ${ignoredPath}`,
    );
  }
  assert.equal(
    websiteDoc.env?.WRANGLER_VERSION,
    websitePkg.devDependencies?.wrangler,
    "website.yml WRANGLER_VERSION must match website/package.json devDependencies.wrangler",
  );
  assert.equal(
    cleanupDoc.env?.WRANGLER_VERSION,
    websitePkg.devDependencies?.wrangler,
    "website-preview-cleanup.yml WRANGLER_VERSION must match website/package.json devDependencies.wrangler",
  );
  const verifyRuns = (websiteDoc.jobs.verify?.steps ?? []).map((step) => String(step.run ?? ""));
  assert.ok(verifyRuns.includes("npm test"), "website.yml verify must run npm test");
  assert.ok(verifyRuns.includes("npm run build"), "website.yml verify must run npm run build");
  assert.ok(
    verifyRuns.includes("npm run check:worker"),
    "website.yml verify must run npm run check:worker",
  );
  assert.match(
    String(websiteDoc.jobs.preview?.if ?? ""),
    /head\.repo\.full_name == github\.repository/u,
    "website.yml preview must only run on same-repo pull requests",
  );
  assert.match(
    String(cleanupDoc.jobs["preview-cleanup"]?.if ?? ""),
    /head\.repo\.full_name == github\.repository/u,
    "website-preview-cleanup.yml preview-cleanup must only run on same-repo pull requests",
  );
});

test("pull-request unit test selection gives every main/ and renderer/ file behavioral unit coverage or full-suite fallback", () => {
  const registry = readRegistry();
  const registeredTests = Object.freeze((registry.lanes ?? []).flatMap((lane) => lane.files ?? []));
  const desktopFiles = listSourceFiles().filter(
    (file) =>
      (file.startsWith("main/") || file.startsWith("renderer/")) &&
      !/\.test\.(?:cjs|mjs|js|ts|tsx)$/u.test(file),
  );
  assert.ok(desktopFiles.length > 0);

  const maskedFiles = [];
  for (const file of desktopFiles) {
    const selected = selectRelatedUnitFiles({
      changedPaths: [file],
      testFiles: registeredTests,
    });
    if (selected.mode !== "related") continue;
    const behavioral = selected.files.filter((testFile) => !isSupplementalUnitTest(testFile, file));
    if (behavioral.length === 0) maskedFiles.push(file);
  }
  assert.deepEqual(
    maskedFiles,
    [],
    `Expected every main/ and renderer/ file under mode: "related" to run at least one behavioral unit suite, but found only supplemental suites for: ${maskedFiles.join(", ")}`,
  );
});

describe("CI policy", { concurrency: Math.max(1, os.availableParallelism()) }, () => {
  for (const [name, ...rest] of policyTests) {
    rawTest(name, ...rest);
  }
});
