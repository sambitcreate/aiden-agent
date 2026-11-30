import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { copyFile, mkdir, mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { URL } from "node:url";
import ts from "typescript";
import { parse } from "yaml";
import { spawnSync } from "node:child_process";
import process from "node:process";
import { fileURLToPath } from "node:url";
import { AREA_NAMES } from "./ci-changes.mjs";
import { PLAN_DECISIONS, REQUIRED_JOB_RULES } from "./ci-required.mjs";
import { readPackageManifest, readRegistry, validateRegistry } from "./ci-test-registry.mjs";

const workflowUrl = new URL("../.github/workflows/ci.yml", import.meta.url);
const releaseWorkflowUrl = new URL("../.github/workflows/release.yml", import.meta.url);
const serverBundleWorkflowUrl = new URL(
  "../.github/workflows/server-bundle.yml",
  import.meta.url,
);
const pullfrogWorkflowUrl = new URL(
  "../.github/workflows/pullfrog.yml",
  import.meta.url,
);

function workflowStep(workflow, name) {
  const marker = `      - name: ${name}`;
  const start = workflow.indexOf(marker);
  assert.notEqual(start, -1, `Missing workflow step: ${name}`);
  const next = workflow.indexOf("\n      - name:", start + marker.length);
  return workflow.slice(start, next === -1 ? workflow.length : next);
}

test("CI assigns platform work conservatively and exposes one complete required result", async () => {
  const workflow = await readFile(workflowUrl, "utf8");
  const { jobs } = parse(workflow);
  assert.deepEqual(jobs.required.needs.toSorted(), Object.keys(REQUIRED_JOB_RULES).toSorted());
  assert.equal(jobs.required.name, "CI required");
  assert.equal(jobs.required.if, "${{ always() }}");
  const gate = jobs.required.steps.find((step) => step.run === "node scripts/ci-required.mjs");
  assert.equal(gate.env.CI_NEEDS_JSON, "${{ toJSON(needs) }}");
  assert.equal(gate.env.CI_CHANGES_JSON, "${{ toJSON(needs.changes.outputs) }}");
  for (const [name, rule] of Object.entries(REQUIRED_JOB_RULES)) {
    assert.ok(jobs[name], name);
    if (rule.areas) {
      // Every area that can select a job must appear in its run condition, so
      // the aggregate never treats a selected job's skip as intentional.
      assert.ok([jobs[name].needs].flat().includes("changes"), name);
      const condition = rule.areas.map((area) => `needs.changes.outputs.${area} == 'true'`).join(" || ");
      assert.equal(jobs[name].if, `\${{ ${condition} }}`, name);
    } else {
      assert.equal(jobs[name].if, undefined, name);
    }
  }
  const filter = jobs.changes.steps.find((step) => step.id === "filter");
  assert.equal(filter.run, "node scripts/ci-changes.mjs");
  assert.equal(filter.env.FORCE_FULL, "${{ (github.event_name == 'push' || github.event_name == 'merge_group') && 'true' || 'false' }}");
  assert.equal(jobs.changes.steps[0].with["fetch-depth"], 0);
  assert.deepEqual(
    Object.keys(jobs.changes.outputs).toSorted(),
    [...AREA_NAMES, ...PLAN_DECISIONS, "mac-e2e-shards", "selection-artifact"].toSorted(),
  );
  assert.equal(jobs.changes.outputs["selection-artifact"], "${{ steps.selection.outputs.artifact }}");
  assert.equal(jobs.changes.outputs["mac-e2e"], "${{ steps.selection.outputs.mac_e2e }}");
  assert.equal(jobs.changes.outputs["mac-e2e-shards"], "${{ steps.selection.outputs.mac_e2e_shards }}");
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
  assert.equal(jobs["linux-rpm"].if, `\${{ ${linuxGate} }}`);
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
  const androidJob = workflowJob(workflow, "android");
  assertJobPermissions(
    androidJob,
    ["attestations: write", "contents: read", "id-token: write"],
    "Android job",
  );

  const sdkSetup = workflowStep(androidJob, "Set up Android SDK tools");
  assert.match(sdkSetup, /^ {10}packages: platform-tools$/mu);

  const mainPushOnly =
    /^ {8}if: \$\{\{ github\.event_name == 'push' && github\.ref == 'refs\/heads\/main' \}\}$/mu;
  assert.doesNotMatch(workflowStep(androidJob, "Verify Android"), /:app:assembleDebug/u);

  const assembly = workflowStep(androidJob, "Assemble installable debug APK");
  assert.match(assembly, mainPushOnly);
  assert.match(assembly, /:app:assembleDebug/u);
  const checksum = workflowStep(androidJob, "Record APK checksum");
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
  const attestation = workflowStep(androidJob, attestName);
  assertPinnedAttestationStep(attestation, {
    expectedCondition: mainPushOnly,
    expectedSubjects,
  });

  const upload = workflowStep(androidJob, "Upload installable debug APK");
  assert.match(upload, mainPushOnly);
  assert.match(upload, /^ {10}name: aiden-on-the-go-debug-apk$/mu);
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
    "Run Android Compose UI tests",
    "Assemble installable debug APK",
    "Record APK checksum",
    attestName,
    "Upload installable debug APK",
  ];
  for (let index = 1; index < orderedSteps.length; index += 1) {
    const previous = androidJob.indexOf(`- name: ${orderedSteps[index - 1]}`);
    const current = androidJob.indexOf(`- name: ${orderedSteps[index]}`);
    assert.ok(
      previous >= 0 && current > previous,
      `${orderedSteps[index - 1]} must precede ${orderedSteps[index]}`,
    );
  }
}

test("Android keeps validation and publishes attested installable artifacts only on main", async () => {
  assertAndroidProvenance(await readFile(workflowUrl, "utf8"));
});

test("Android APK checksum manifest matches the extracted upload-artifact layout", async () => {
  const workflow = parse(await readFile(workflowUrl, "utf8"));
  const androidJob = workflow.jobs.android;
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
  const sourceFile = ts.createSourceFile(filePath, sourceText, ts.ScriptTarget.Latest, true, ts.ScriptKind.JS);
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
          nested.length === node.initializer.elements.length && nested.length > 0 ? nested : [direct],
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
    const matching = surfaces.filter((surface) => surface.references.some((ref) => ref.includes(marker)));
    assert.ok(matching.length > 0, `${marker}/Cargo.toml is not covered by any CI-executed script or test`);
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
    .filter((entry) => entry.isDirectory() && existsSync(new URL(`${entry.name}/Cargo.toml`, nativeDir)))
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
        ? { id: payloadFile, references: parsed.stringLiterals, invocations: parsed.invocations }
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
    () => assertRustCrateGuardrails({ crates: [...crates, "unguarded-crate"], surfaces }),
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
      replaceOnce(payloadSource, '"clippy", "--locked", "--all-targets",', '"clippy", "--all-targets",'),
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

test("Fedora installs the baseline-verified RPM instead of rebuilding native modules", async () => {
  const workflow = await readFile(workflowUrl, "utf8");
  const linuxJob = workflow.match(/^ {2}linux:\n[\s\S]*?(?=^ {2}\S|(?![\s\S]))/mu)?.[0];
  const rpmJob = workflow.match(/^ {2}linux-rpm:\n[\s\S]*?(?=^ {2}\S|(?![\s\S]))/mu)?.[0];

  assert.ok(linuxJob, "Linux package job is missing");
  assert.ok(rpmJob, "Linux RPM job is missing");
  assert.match(rpmJob, /dnf install --assumeyes[^\n]*\bdbus-daemon\b/u,
    "Fedora native portal tests require dbus-run-session from dbus-daemon");
  assert.match(linuxJob, /sha256sum "\$rpm_name" > rpm\.sha256/u);
  const verifier = linuxJob.indexOf("node scripts/verify-linux-package.mjs");
  const upload = linuxJob.indexOf("Upload baseline-verified RPM for Fedora acceptance");
  assert.ok(
    verifier >= 0 && upload > verifier,
    "The baseline verifier must finish before the RPM is uploaded",
  );
  assert.match(
    linuxJob,
    /name: linux-rpm-x64-\$\{\{ github\.run_id \}\}-\$\{\{ github\.run_attempt \}\}/u,
  );
  const uploadStep = linuxJob.match(
    /- name: Upload baseline-verified RPM for Fedora acceptance\n[\s\S]*?(?=\n {6}- name:|$)/u,
  )?.[0];
  assert.ok(uploadStep, "Baseline RPM upload step is missing");
  assert.match(uploadStep, /if: \$\{\{ needs\.changes\.outputs\.linux == 'true' && matrix\.arch == 'x64' \}\}/u);
  assert.match(uploadStep, /actions\/upload-artifact@ea165f8d65b6e75b540449e92b4886f43607fa02/u);
  assert.match(rpmJob, /^ {4}needs: \[changes, linux\]$/mu);
  assert.match(rpmJob, /actions\/download-artifact@95815c38cf2ff2164869cbab79da8d1f422bc89e/u);
  assert.match(
    rpmJob,
    /name: linux-rpm-x64-\$\{\{ github\.run_id \}\}-\$\{\{ github\.run_attempt \}\}/u,
  );
  assert.match(rpmJob, /sha256sum --check rpm\.sha256/u);
  assert.match(rpmJob, /test "\$\{#rpm_files\[@\]\}" -eq 1/u);
  assert.match(rpmJob, /aiden-agent \$expected_version x86_64/u);
  assert.match(rpmJob, /node scripts\/verify-linux-package\.mjs "\/opt\/Aiden Agent"/u);
  assert.doesNotMatch(rpmJob, /npx electron-builder|npm run dist:linux/u);
  assert.doesNotMatch(rpmJob, /^\s+npm run build\s*$/mu);
  assert.doesNotMatch(rpmJob, /\blibxcrypt-compat\b/u);
  assert.doesNotMatch(rpmJob, /\brpm-build\b/u);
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
  const e2e = e2eJob.match(/- name: Run deterministic Electron E2E gate\n[\s\S]*?(?=\n {6}- name:)/u)?.[0];
  assert.ok(e2e, "Linux E2E gate is missing");
  assert.match(e2e, /sudo sysctl -w kernel\.apparmor_restrict_unprivileged_userns=0/u);
  // Dumpable namespace-sandboxed renderers must not stall on apport core dumps.
  const commands = e2e.replace(/^\s*#.*$/gmu, "");
  const e2eRun = commands.indexOf("xvfb-run --auto-servernum node scripts/ci-e2e-shards.mjs ${{ matrix.shard }}/3");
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
  // The changes job plans the macOS shards: all five off pull requests, one or none on them.
  assert.equal(jobs.e2e.strategy.matrix.shard, "${{ fromJSON(needs.changes.outputs.mac-e2e-shards) }}");
  assert.equal(jobs.e2e.name, "Electron E2E (${{ matrix.shard }}/${{ strategy.job-total }})");
  for (const step of jobs.e2e.steps.filter((entry) => String(entry.run ?? "").includes("scripts/ci-e2e-shards.mjs"))) {
    assert.equal(step.env.AIDEN_E2E_RUNNER, "macos", step.name);
  }
  assert.equal(jobs.e2e["timeout-minutes"], 20);
  assert.equal(jobs.e2e.strategy["fail-fast"], false);
  assert.equal(jobs.unit.strategy["fail-fast"], false);
  assert.deepEqual(jobs.unit.strategy.matrix.lane, readRegistry().lanes.map((lane) => lane.name));
  // Pull requests keep one lane on the scarce macOS runners; main runs them all there.
  assert.deepEqual(
    jobs.unit.strategy.matrix.include.filter((entry) => entry.runner.startsWith("macos-")).map((entry) => entry.lane),
    ["macos"],
  );
  assert.equal(jobs.unit["runs-on"], "${{ github.event_name == 'pull_request' && matrix.runner || 'macos-26' }}");
  const playwrightCache = jobs.unit.steps.find((step) => step.id === "playwright-cache");
  assert.equal(playwrightCache.if, "${{ matrix.chromium == true }}");
  assert.equal(playwrightCache.uses, "actions/cache@55cc8345863c7cc4c66a329aec7e433d2d1c52a9");
  const browserInstall = jobs.unit.steps.find((step) => step.run === "npx playwright install --with-deps chromium");
  assert.equal(browserInstall.if, "${{ matrix.chromium == true && steps.playwright-cache.outputs.cache-hit != 'true' }}");
  const browserDeps = jobs.unit.steps.find((step) => step.run === "npx playwright install-deps chromium");
  assert.equal(browserDeps.if, "${{ matrix.chromium == true && runner.os == 'Linux' && steps.playwright-cache.outputs.cache-hit == 'true' }}");
  const registry = readRegistry();
  const browserModes = new Set(registry.preserved.filter((entry) => ["browser", "chromium"].includes(entry.kind)).map((entry) => entry.id));
  const browserLanes = registry.lanes.filter((lane) => lane.preserved.some((id) => browserModes.has(id))).map((lane) => lane.name);
  assert.deepEqual(jobs.unit.strategy.matrix.include.filter((entry) => entry.chromium).map((entry) => entry.lane).toSorted(), browserLanes.toSorted());
  const runner = jobs.unit.steps.find((step) => step.run?.includes("scripts/run-ci-tests.mjs"));
  assert.equal(runner.run, "node scripts/run-ci-tests.mjs --lane ${{ matrix.lane }} --summary");
  assert.equal(runner.env.AIDEN_CI_TEST_SELECTION, "${{ runner.temp }}/ci-test-selection/ci-test-selection.json");
  assert.ok(jobs.changes.steps.some((step) => String(step.run ?? "").includes("node scripts/ci-select-tests.mjs")));
  const selectionUpload = jobs.changes.steps.find((step) => step.uses?.startsWith("actions/upload-artifact@") && String(step.with?.path ?? "").includes("ci-test-selection.json"));
  assert.equal(selectionUpload.with.name, "${{ steps.selection.outputs.artifact }}");
  for (const name of ["unit", "e2e", "linux-e2e"]) {
    const download = jobs[name].steps.find((step) => step.uses?.startsWith("actions/download-artifact@") && String(step.with?.path ?? "").includes("ci-test-selection"));
    assert.equal(download?.with.name, "${{ needs.changes.outputs.selection-artifact }}", name);
  }
  const timingCacheKey = "e2e-spec-timings-v1-${{ github.sha }}-${{ github.run_id }}-${{ github.run_attempt }}";
  const timingRestoreKeys = ["e2e-spec-timings-v1-${{ github.sha }}-", "e2e-spec-timings-v1-"];
  for (const name of ["e2e", "linux-e2e", "e2e-spec-timings"]) {
    const restore = jobs[name].steps.find((step) => step.uses?.startsWith("actions/cache/restore@"));
    assert.ok(restore, `${name}: missing timing cache restore step`);
    assert.equal(restore.uses, "actions/cache/restore@55cc8345863c7cc4c66a329aec7e433d2d1c52a9", name);
    assert.equal(restore["continue-on-error"], true, name);
    assert.equal(restore.with.path, "test-results/e2e-spec-timings.json", name);
    assert.equal(restore.with.key, timingCacheKey, name);
    assert.deepEqual(
      String(restore.with["restore-keys"] ?? "").trim().split("\n").map((entry) => entry.trim()),
      timingRestoreKeys,
      name,
    );
    assert.equal(restore.with.enableCrossOsArchive, true, `${name}: restore must share the cross-OS archive scope`);
  }
  const timingSave = jobs["e2e-spec-timings"].steps.find((step) => step.uses?.startsWith("actions/cache/save@"));
  assert.ok(timingSave, "e2e-spec-timings: missing timing cache save step");
  assert.equal(timingSave.uses, "actions/cache/save@55cc8345863c7cc4c66a329aec7e433d2d1c52a9");
  assert.equal(timingSave["continue-on-error"], true);
  assert.equal(timingSave.with.path, "test-results/e2e-spec-timings.json");
  assert.equal(timingSave.with.key, timingCacheKey);
  assert.equal(timingSave.with.enableCrossOsArchive, true, "e2e-spec-timings: save must share the cross-OS archive scope");
  assert.equal(jobs["e2e-spec-timings"]["runs-on"], "ubuntu-24.04");
  assert.ok(!jobs.required.needs.includes("e2e-spec-timings"));
  for (const lane of jobs.unit.strategy.matrix.lane) {
    const result = spawnSync(process.execPath, ["scripts/run-ci-tests.mjs", "--lane", lane, "--dry-run"], {
      cwd: fileURLToPath(new URL("../", import.meta.url)), encoding: "utf8", maxBuffer: 2 * 1024 * 1024,
    });
    assert.equal(result.status, 0, `${lane}: ${result.stderr}`);
  }
  assert.ok(jobs.e2e.steps.some((step) => step.run === "node scripts/ci-e2e-shards.mjs ${{ matrix.shard }}/${{ strategy.job-total }}"));
  const receipt = jobs.e2e.steps.find((step) => step.uses?.startsWith("actions/upload-artifact@"));
  assert.ok(receipt.with.name.includes("${{ matrix.shard }}"));
  assert.ok(jobs.apple.steps.some((step) => step.run === "npm run test:native"));
  const iosBuilds = jobs.ios.steps.filter((step) => step.run?.includes("xcodebuild build-for-testing"));
  assert.ok(iosBuilds.some((step) => step.run.includes("generic/platform=iOS")), "device build must stay covered");
  const simulatorTest = jobs.ios.steps.find((step) => step.run?.includes("xcodebuild test-without-building"));
  const simulatorResults = jobs.ios.steps.find((step) => step.uses?.startsWith("actions/upload-artifact@"));
  assert.ok(jobs.ios.steps.indexOf(simulatorTest) > jobs.ios.steps.indexOf(iosBuilds.at(-1)));
  assert.ok(simulatorTest.run.includes("-resultBundlePath '${{ runner.temp }}/AidenOnTheGoSimulator.xcresult'"));
  assert.equal(simulatorTest["continue-on-error"], undefined);
  assert.equal(simulatorResults.if, "failure()");
  assert.equal(simulatorResults.uses, "actions/upload-artifact@ea165f8d65b6e75b540449e92b4886f43607fa02");
  assert.ok(simulatorTest.run.includes("-skip-testing:AidenOnTheGoUITests"), "the unit run must not launch the UI target");
  for (const job of ["ios", "ios-27"]) {
    const unitRun = jobs[job].steps.find((step) => step.run?.includes("-skip-testing:AidenOnTheGoUITests"));
    assert.ok(
      unitRun?.run.includes("-parallel-testing-enabled NO"),
      `${job}: simulator clones stall and hang the hosted runner; the unit run uses one simulator`,
    );
  }
  const shellSmoke = jobs.ios.steps.find((step) => step.run?.includes("-only-testing:AidenOnTheGoUITests/AidenShellUITests/testShellLaunchesForEveryScenario"));
  assert.ok(shellSmoke, "the shell UI smoke step is missing");
  assert.ok(jobs.ios.steps.indexOf(shellSmoke) > jobs.ios.steps.indexOf(simulatorTest));
  assert.ok(shellSmoke.run.includes("-resultBundlePath '${{ runner.temp }}/AidenOnTheGoShellUI.xcresult'"));
  assert.equal(shellSmoke["continue-on-error"], undefined);
  assert.equal(
    simulatorResults.with.path.trim(),
    "${{ runner.temp }}/AidenOnTheGoSimulator.xcresult\n${{ runner.temp }}/AidenOnTheGoShellUI.xcresult",
  );
  assert.equal(simulatorResults.with["retention-days"], 7);
  // One macOS job builds the production bundles when mac-e2e is selected; one
  // Ubuntu linux-build job feeds Linux E2E shards, Linux x64 packaging, and verify.
  const builders = Object.entries(jobs)
    .filter(([, job]) => job.steps?.some((step) => step.run === "npm run build"))
    .map(([name]) => name);
  assert.deepEqual(builders, ["build", "linux-build"]);
  assert.equal(jobs.build.if, "${{ needs.changes.outputs.mac-e2e == 'true' }}");
  const bundle = jobs.build.steps.find((step) => step.uses?.startsWith("actions/upload-artifact@"));
  // Downloads follow the producer output, even when only a consumer is rerun
  // and its github.run_attempt differs from the successful build's attempt.
  assert.equal(jobs.build.outputs["artifact-name"], bundle.with.name);
  assert.equal(bundle.with.name, "${{ steps.bundle.outputs.name }}");
  assert.ok(jobs.build.steps.some((step) => step.id === "bundle"));
  assert.ok(jobs.build.steps.some((step) => step.run === "npm run check:bundle-budget"));
  assert.ok(jobs.e2e.needs.includes("build"));
  assert.ok(jobs.e2e.steps.some((step) => step.with?.name === "${{ needs.build.outputs.artifact-name }}"));

  assert.equal(jobs["linux-build"]["runs-on"], "ubuntu-24.04");
  assert.equal(jobs["linux-build"].if, "${{ needs.changes.outputs.desktop == 'true' || needs.changes.outputs.linux == 'true' }}");
  const linuxBundle = jobs["linux-build"].steps.find((step) => step.uses?.startsWith("actions/upload-artifact@"));
  assert.equal(jobs["linux-build"].outputs["artifact-name"], linuxBundle.with.name);
  assert.equal(linuxBundle.with.name, "${{ steps.bundle.outputs.name }}");
  assert.match(linuxBundle.with.path, /linux-desktop-build\.tar$/u);
  assert.ok(jobs["linux-build"].steps.some((step) => step.id === "bundle"));
  assert.ok(jobs["linux-build"].steps.some((step) => step.run === "npm run check:bundle-budget"));
  for (const consumer of ["verify", "linux-e2e", "linux"]) {
    assert.ok(jobs[consumer].needs.includes("linux-build"), consumer);
    const download = jobs[consumer].steps.find((step) => step.with?.name === "${{ needs.linux-build.outputs.artifact-name }}");
    assert.ok(download, consumer);
    assert.equal(download.uses, "actions/download-artifact@95815c38cf2ff2164869cbab79da8d1f422bc89e", consumer);
  }
  const restoreVerify = jobs.verify.steps.findIndex((step) => String(step.run ?? "").includes("linux-desktop-build.tar"));
  const rebuildVerifyNative = jobs.verify.steps.findIndex((step) => step.run === "rm -rf build/native && npm run build:native:c");
  const smokeVerify = jobs.verify.steps.findIndex((step) => step.run === "npm run test:foreground-file-tools:electron");
  const diagnosticsVerify = jobs.verify.steps.findIndex((step) => step.run === "npm run test:e2e:diagnostics:production:run");
  assert.ok(restoreVerify >= 0 && rebuildVerifyNative > restoreVerify && smokeVerify > rebuildVerifyNative && diagnosticsVerify > rebuildVerifyNative);
  const linuxDistStep = jobs.linux.steps.find((step) => step.name === "Build, install, and verify Linux distributions");
  assert.match(linuxDistStep.run, /AIDEN_DISTRIBUTION_BUILD=1 npm run build:electron:production/u);
  assert.match(linuxDistStep.run, /npm run package:model-catalog/u);
  assert.match(linuxDistStep.run, /\.\/node_modules\/\.bin\/electron-builder --linux AppImage deb rpm --config\.forceCodeSigning=false --config\.directories\.output=release\/linux-distribution --publish never/u);
  assert.match(linuxDistStep.run, /npm run dist:linux/u);
  assert.ok(jobs.verify.steps.some((step) => step.run === "npm run test:e2e:diagnostics:production:run"));
  const manifest = JSON.parse(await readFile(new URL("../package.json", import.meta.url), "utf8"));
  assert.match(manifest.scripts["test:e2e:diagnostics:production:run"], /^AIDEN_E2E_RUNTIME_PROFILE=production playwright test tests\/e2e\/diagnostics-production\.spec\.ts /u);
  assert.match(manifest.scripts["test:e2e:diagnostics:production:run"], /--fail-on-flaky-tests/u);
  assert.ok(!manifest.scripts["test:e2e:diagnostics:production:run"].includes("npm run build"));
  assert.ok(!jobs.verify.steps.some((step) => step.run === "npm test"));
});

test("Pullfrog uses immutable action source and frozen local runtime with OIDC", async () => {
  const { jobs } = parse(await readFile(pullfrogWorkflowUrl, "utf8"));
  const job = jobs.pullfrog;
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

test("every release build and publisher requires main even on manual dispatch", async () => {
  const { jobs } = parse(await readFile(releaseWorkflowUrl, "utf8"));
  const required = "${{ vars.RELEASES_ENABLED == 'true' && github.ref == 'refs/heads/main' }}";
  for (const name of ["release", "linux-release", "publish"]) assert.equal(jobs[name].if, required);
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
    /^ {4}if: \$\{\{ vars\.RELEASES_ENABLED == 'true' && github\.ref == 'refs\/heads\/main' \}\}$/mu,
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
    /^ {4}if: \$\{\{ vars\.RELEASES_ENABLED == 'true' && github\.ref == 'refs\/heads\/main' \}\}$/mu,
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
    assert.ok(position >= 0 && position < attestationPosition, `${predecessor} must precede attestation`);
  }
  assert.ok(linuxJob.indexOf("- name: Stage verified Linux release assets") > attestationPosition);
  assert.match(staging, /^ {8}if: \$\{\{ steps\.version\.outputs\.publish == 'true' \}\}$/mu);
  assert.doesNotMatch(staging, /continue-on-error:|always\(\)/u);
}

function assertPublishReleaseProvenance(workflow) {
  const publishJob = workflowJob(workflow, "publish");
  assert.match(
    publishJob,
    /^ {4}if: \$\{\{ vars\.RELEASES_ENABLED == 'true' && github\.ref == 'refs\/heads\/main' \}\}$/mu,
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
    expectedSubjects: [
      "release/distribution/install.sh",
      "release/distribution/SHA256SUMS",
    ],
  });

  const publish = workflowStep(publishJob, "Publish verified release assets");
  assert.match(publish, /^ {8}if: \$\{\{ steps\.version\.outputs\.publish == 'true' \}\}$/mu);
  assert.match(
    publish,
    /^ {8}run: bash scripts\/publish-github-release\.sh release\/distribution --publish$/mu,
  );
  assert.doesNotMatch(publish, /continue-on-error:|always\(\)/u);

  const orderedSteps = [
    "Download verified desktop assets",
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
  const parsed = parse(workflow);
  const writeJobs = Object.entries(parsed.jobs)
    .filter(([, job]) => job.permissions?.contents === "write")
    .map(([name]) => name);
  assert.deepEqual(writeJobs, ["publish"], "Only jobs.publish may hold contents: write");
  assertMacosReleaseProvenance(workflow);
  assertLinuxReleaseProvenance(workflow);
  assertPublishReleaseProvenance(workflow);
}

function assertServerBundleProvenance(workflow) {
  assertTopLevelReadOnlyPermissions(workflow, "server-bundle.yml");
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

  const pack = workflowStep(bundleJob, "Pack the server");
  assert.match(pack, /npm pack \.\/packages\/cli --pack-destination "\$RUNNER_TEMP\/server-bundle"/u);
  assert.match(pack, /sha256sum -- \*\.tgz > SHA256SUMS/u);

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
  assert.match(upload, /^ {10}name: aiden-server-keyed-linux-x64$/mu);
  const uploadedPaths = upload.match(/^ {10}path: \|\n((?: {12}[^\n]+\n)+)/mu)?.[1];
  assert.ok(uploadedPaths, "Server bundle upload must list explicit artifact paths");
  assert.deepEqual(
    uploadedPaths
      .trim()
      .split("\n")
      .map((line) => line.trim()),
    expectedSubjects,
  );
  assert.doesNotMatch(upload, /continue-on-error:|always\(\)/u);

  const orderedSteps = [
    "Build the keyed bundle",
    "Verify the bundle carries the key and starts",
    "Pack the server",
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
      (source) => source.replace("permissions:\n  contents: read", "permissions:\n  contents: write"),
    ],
    [
      "macOS moving action ref",
      (source) =>
        mutateJob(source, "release", (job) =>
          job.replace("actions/attest@1e69f48acb82d1966a394da916b4c1698aa569d6", "actions/attest@v4"),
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
          return job.replace(step, "").replace(
            "      - name: Verify diagnostics in the signed packaged app",
            `${step}      - name: Verify diagnostics in the signed packaged app`,
          );
        }),
    ],
    [
      "Linux moving action ref",
      (source) =>
        mutateJob(source, "linux-release", (job) =>
          job.replace("actions/attest@1e69f48acb82d1966a394da916b4c1698aa569d6", "actions/attest@v4"),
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
          return job.replace(step, "").replace(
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
      (source) => source.replace("permissions:\n  contents: read", "permissions:\n  contents: write"),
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
      "server-bundle attestation after upload",
      (source) =>
        mutateJob(source, "bundle", (job) => {
          const step = workflowStep(job, "Attest keyed server package and checksums");
          const upload = workflowStep(job, "Upload the server package");
          return job.replace(step, "").replace(upload, `${upload}\n${step}`);
        }),
    ],
  ]) {
    assert.throws(() => assertServerBundleProvenance(mutate(serverBundleWorkflow)), undefined, name);
  }

  for (const [name, mutate] of [
    [
      "ci top-level contents: write",
      (source) => source.replace("permissions:\n  contents: read", "permissions:\n  contents: write"),
    ],
    [
      "android job contents: write",
      (source) =>
        mutateJob(source, "android", (job) =>
          job.replace("      contents: read", "      contents: write"),
        ),
    ],
    [
      "android PR attestation leak",
      (source) =>
        mutateJob(source, "android", (job) => {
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
        mutateJob(source, "android", (job) => {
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
        mutateJob(source, "android", (job) =>
          job.replace(
            "(cd app/build/outputs/apk/debug && sha256sum -- app-debug.apk > app-debug.apk.sha256)",
            "sha256sum app/build/outputs/apk/debug/app-debug.apk > app/build/outputs/apk/debug/app-debug.apk.sha256",
          ),
        ),
    ],
    [
      "android missing APK subject",
      (source) =>
        mutateJob(source, "android", (job) =>
          job.replace("            android/app/build/outputs/apk/debug/app-debug.apk\n", ""),
        ),
    ],
    [
      "android missing checksum subject",
      (source) =>
        mutateJob(source, "android", (job) =>
          job.replace("            android/app/build/outputs/apk/debug/app-debug.apk.sha256\n", ""),
        ),
    ],
    [
      "android attestation before checksum generation",
      (source) =>
        mutateJob(source, "android", (job) => {
          const step = workflowStep(job, "Attest installable debug APK and checksum");
          return job.replace(step, "").replace(
            "      - name: Record APK checksum",
            `${step}      - name: Record APK checksum`,
          );
        }),
    ],
  ]) {
    assert.throws(() => assertAndroidProvenance(mutate(ciWorkflow)), undefined, name);
  }
});

test("CI supersedes older PR and main runs, keeps dispatches independent, and keeps portable static checks on Linux", async () => {
  const workflow = parse(await readFile(workflowUrl, "utf8"));
  assert.equal(workflow.concurrency["cancel-in-progress"], "${{ github.event_name != 'workflow_dispatch' }}");
  assert.equal(workflow.concurrency.group, "ci-${{ github.event_name == 'workflow_dispatch' && github.run_id || github.ref }}");
  assert.equal(workflow.jobs.static["runs-on"], "ubuntu-24.04");
  assert.ok(workflow.jobs.static.steps.some((step) => step.run?.includes("npm run type-check")));
  assert.ok(workflow.jobs.static.steps.some((step) => step.run === "npm run lint"));
  for (const [name, job] of Object.entries(workflow.jobs)) assert.ok(job["timeout-minutes"] > 0, name);
  assert.equal(workflow.jobs.timings["continue-on-error"], true);
  assert.equal(workflow.jobs.timings.permissions.actions, "read");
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
  const preview = jobs["ios-27"];
  assert.equal(preview["runs-on"], "xcode-27");
  assert.equal(preview.env.DEVELOPER_DIR, "/Applications/Xcode_27.1.app/Contents/Developer");
  assert.equal(preview["continue-on-error"], true, "the preview image must not block");
  assert.equal(preview.if, jobs.ios.if, "both iOS jobs run for the same changes");
  assert.ok(!jobs.required.needs.includes("ios-27"), "the required gate must not wait on the preview job");
  assert.ok(!("ios-27" in REQUIRED_JOB_RULES));
  const commands = (job) => job.steps.filter((step) => step.run?.includes("xcodebuild")).map((step) => step.run);
  assert.deepEqual(commands(preview), commands(jobs.ios), "the preview runs the same xcodebuild steps");
  const upload = (job) => job.steps.find((step) => step.uses?.startsWith("actions/upload-artifact@"));
  assert.equal(upload(preview).uses, upload(jobs.ios).uses);
  assert.notEqual(upload(preview).with.name, upload(jobs.ios).with.name, "result artifacts must not collide");
});

test("foreground Electron smoke is a required package command in desktop verification", async () => {
  const { scripts } = JSON.parse(await readFile(new URL("../package.json", import.meta.url), "utf8"));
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
  assert.equal(gate.if, "${{ always() }}");
  assert.deepEqual(gate.strategy.matrix.arch, ["x64", "arm64"]);
  assert.deepEqual(gate.needs, ["changes", "linux-build", "linux", "linux-e2e"]);
  assert.deepEqual(jobs["linux-e2e"].strategy.matrix.shard, [1, 2, 3]);
  assert.equal(jobs["linux-e2e"].strategy["fail-fast"], false);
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
    assert.equal(run.status, expected, `${detection}/${desktop}/${selected}/${linuxBuild}/${result}/${e2e}: ${run.stdout}${run.stderr}`);
  }
});

const WORKFLOWS_DIR = new URL("../.github/workflows/", import.meta.url);
const CACHE_ACTION = "actions/cache@55cc8345863c7cc4c66a329aec7e433d2d1c52a9";

function isRootElectronInstallStep(job, step) {
  if (typeof step.run !== "string") return false;
  const workingDir = String(step["working-directory"] ?? job.defaults?.run?.["working-directory"] ?? "").trim();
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
          if (candidate.uses !== CACHE_ACTION) return false;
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
            /fedora-44/u,
            `${label}: host job must not use a container-specific Electron cache key`,
          );
        }
      }

      const runsPackaging = steps.some((step) => {
        if (typeof step.run !== "string") return false;
        return step.run
          .split(/\r?\n/u)
          .map((line) => line.trim())
          .some((line) => line && !line.startsWith("#") && /(?:electron-builder|\bnpm\s+run\s+dist(?::linux)?(?:\s|$))/u.test(line));
      });
      if (runsPackaging) {
        packagingJobs.push(label);
        const requiredBuilderPaths = [
          ...(oses.has("linux") ? ["~/.cache/electron-builder"] : []),
          ...(oses.has("macos") ? ["~/Library/Caches/electron-builder"] : []),
        ];
        const builderCache = steps.find((candidate) => {
          if (candidate.uses !== CACHE_ACTION) return false;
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

test("workflows pin actions to 40-char SHAs, resolve dependencies, and configure toolchain caches", async () => {
  const workflowFiles = (await readdir(WORKFLOWS_DIR))
    .filter((name) => /\.ya?ml$/u.test(name))
    .sort();
  assert.ok(workflowFiles.length > 0, "expected workflow files in .github/workflows/");
  const parsed = new Map();
  const workflowDocs = new Map();
  for (const name of workflowFiles) {
    const raw = await readFile(new URL(name, WORKFLOWS_DIR), "utf8");
    assert.doesNotMatch(raw, /ELECTRON_SKIP_BINARY_DOWNLOAD/u, `${name} must not set ELECTRON_SKIP_BINARY_DOWNLOAD`);
    const doc = parse(raw);
    parsed.set(name, { raw, doc });
    workflowDocs.set(name, doc);
    for (const [jobName, job] of Object.entries(doc.jobs ?? {})) {
      for (const dependency of [job.needs ?? []].flat()) {
        assert.ok(doc.jobs[dependency], `${name}:${jobName} depends on missing job ${dependency}`);
      }
      for (const step of job.steps ?? []) {
        if (step.uses) {
          assert.match(step.uses, /^[^@]+@[0-9a-f]{40}$/u, `${name}:${jobName} unpinned action ${step.uses}`);
        }
      }
    }
  }

  const hasCachePath = (job, substring) =>
    job.steps.some((step) => step.uses === CACHE_ACTION && String(step.with?.path ?? "").includes(substring));

  // Derive every root npm ci/install job across all workflows so any new job
  // that runs electron/install.js without a preceding platform cache fails here.
  const { installerJobs, packagingJobs } = assertElectronCacheCoverage(workflowDocs);
  assert.deepEqual(
    installerJobs.toSorted(),
    [
      "ci.yml:build",
      "ci.yml:catalog",
      "ci.yml:e2e",
      "ci.yml:ios",
      "ci.yml:linux",
      "ci.yml:linux-build",
      "ci.yml:linux-e2e",
      "ci.yml:linux-rpm",
      "ci.yml:policy",
      "ci.yml:static",
      "ci.yml:unit",
      "ci.yml:verify",
      "linux-installers.yml:build",
      "release.yml:linux-release",
      "release.yml:release",
    ],
  );
  assert.deepEqual(
    packagingJobs.toSorted(),
    [
      "ci.yml:linux",
      "linux-installers.yml:build",
      "release.yml:linux-release",
      "release.yml:release",
    ],
  );

  const ciJobs = parsed.get("ci.yml").doc.jobs;
  const releaseJobs = parsed.get("release.yml").doc.jobs;
  const linuxInstallerJobs = parsed.get("linux-installers.yml").doc.jobs;

  // Playwright Chromium cache in release.yml as well as ci.yml unit.
  const releasePlaywright = releaseJobs.release.steps.find((step) => step.id === "playwright-cache");
  assert.equal(releasePlaywright?.uses, CACHE_ACTION);
  assert.ok(String(releasePlaywright?.with?.path ?? "").includes("~/Library/Caches/ms-playwright"));

  // Cargo caches across all 9 Rust job instances, isolating fedora:44 keys from ubuntu-24.04.
  assert.ok(hasCachePath(ciJobs.unit, "build/computer-use-broker-test"));
  assert.ok(hasCachePath(ciJobs.linux, "native/linux-managed-payload/target"));
  assert.ok(hasCachePath(ciJobs["linux-rpm"], "native/linux-managed-payload/target"));
  assert.ok(hasCachePath(linuxInstallerJobs.build, "native/linux-managed-payload/target"));
  assert.ok(hasCachePath(releaseJobs.release, "build/computer-use-broker-cargo"));
  assert.ok(hasCachePath(releaseJobs["linux-release"], "native/linux-managed-payload/target"));
  const fedoraCargo = ciJobs["linux-rpm"].steps.find((step) => step.uses === CACHE_ACTION && String(step.with?.path ?? "").includes("native/linux-managed-payload/target"));
  const ubuntuCargo = ciJobs.linux.steps.find((step) => step.uses === CACHE_ACTION && String(step.with?.path ?? "").includes("native/linux-managed-payload/target"));
  assert.match(fedoraCargo.with.key, /fedora-44/u);
  assert.doesNotMatch(ubuntuCargo.with.key, /fedora-44/u);

  // CLI npm lockfile caching across server-bundle.yml, ci.yml unit, and release.yml release.
  for (const [label, job] of [
    ["server-bundle", parsed.get("server-bundle.yml").doc.jobs.bundle],
    ["ci-unit", ciJobs.unit],
    ["release", releaseJobs.release],
  ]) {
    const setupNode = job.steps.find((step) => step.uses?.startsWith("actions/setup-node@"));
    assert.match(String(setupNode?.with?.["cache-dependency-path"] ?? ""), /packages\/cli\/package-lock\.json/u, label);
  }

  // BuildKit cache in cli-linux and cache mounts in packages/cli/Dockerfile.
  assert.ok(hasCachePath(ciJobs["cli-linux"], ".buildx-cache"));
  assert.ok(ciJobs["cli-linux"].steps.some((step) => String(step.run ?? "").includes("docker buildx build --load")));
  const cliDockerfile = await readFile(new URL("../packages/cli/Dockerfile", import.meta.url), "utf8");
  assert.match(cliDockerfile, /--mount=type=cache,target=\/var\/cache\/apt,sharing=locked/u);
  assert.match(cliDockerfile, /--mount=type=cache,target=\/root\/\.npm/u);

  // SwiftPM caches in both TestFlight workflows (DerivedData kept uncached) and Android 36 SDK cache.
  for (const name of ["aiden-on-the-go-internal-testflight.yml", "aiden-on-the-go-external-testflight.yml"]) {
    const job = parsed.get(name).doc.jobs.upload;
    const spmCache = job.steps.find((step) => step.uses === CACHE_ACTION);
    assert.ok(spmCache, name);
    assert.match(String(spmCache.with.path), /AidenOnTheGoSourcePackages/u);
    assert.doesNotMatch(String(spmCache.with.path), /DerivedData/u);
  }
  const androidCache = ciJobs.android.steps.find((step) => step.id === "android-sdk-cache");
  assert.equal(androidCache?.uses, CACHE_ACTION);
  assert.match(String(androidCache?.with?.path ?? ""), /platforms\/android-36/u);
  assert.match(String(androidCache?.with?.path ?? ""), /system-images\/android-36\/google_apis\/x86_64/u);
});

test("Electron cache coverage policy rejects missing, misordered, wrong-OS, mismatched-guard, and unisolated container restores", async () => {
  const ciRaw = await readFile(workflowUrl, "utf8");
  const cloneCi = () => new Map([["ci.yml", parse(ciRaw)]]);

  const missingCache = cloneCi();
  missingCache.get("ci.yml").jobs["linux-build"].steps = missingCache
    .get("ci.yml")
    .jobs["linux-build"].steps.filter((step) => step.uses !== CACHE_ACTION);
  assert.throws(() => assertElectronCacheCoverage(missingCache), /ci\.yml:linux-build.*preceded by an Electron cache restore/u);

  const cacheAfterInstall = cloneCi();
  const buildSteps = cacheAfterInstall.get("ci.yml").jobs.build.steps;
  const cacheIdx = buildSteps.findIndex((step) => step.uses === CACHE_ACTION);
  const [cacheStep] = buildSteps.splice(cacheIdx, 1);
  buildSteps.push(cacheStep);
  assert.throws(() => assertElectronCacheCoverage(cacheAfterInstall), /ci\.yml:build.*preceded by an Electron cache restore/u);

  const missingMacPathOnMultiOs = cloneCi();
  const unitCache = missingMacPathOnMultiOs
    .get("ci.yml")
    .jobs.unit.steps.find((step) => step.uses === CACHE_ACTION && String(step.with?.path ?? "").includes("electron"));
  unitCache.with.path = "~/.cache/electron";
  assert.throws(() => assertElectronCacheCoverage(missingMacPathOnMultiOs), /ci\.yml:unit.*~\/Library\/Caches\/electron/u);

  const mismatchedGuard = cloneCi();
  const iosCache = mismatchedGuard
    .get("ci.yml")
    .jobs.ios.steps.find((step) => step.uses === CACHE_ACTION && String(step.with?.path ?? "").includes("electron"));
  iosCache.if = undefined;
  assert.throws(() => assertElectronCacheCoverage(mismatchedGuard), /ci\.yml:ios.*condition must match/u);

  const unisolatedContainerKey = cloneCi();
  const rpmCache = unisolatedContainerKey
    .get("ci.yml")
    .jobs["linux-rpm"].steps.find((step) => step.uses === CACHE_ACTION && String(step.with?.path ?? "").includes("electron"));
  rpmCache.with.key = "electron-${{ runner.os }}-${{ runner.arch }}-${{ hashFiles('package-lock.json') }}";
  assert.throws(() => assertElectronCacheCoverage(unisolatedContainerKey), /ci\.yml:linux-rpm.*isolate its Electron cache key/u);
});

const ISSUE_TEMPLATE_DIR = new URL("../.github/ISSUE_TEMPLATE/", import.meta.url);
const VALID_ISSUE_FORM_TYPES = new Set(["markdown", "textarea", "input", "dropdown", "checkboxes", "upload"]);

function isPlainObject(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function isNonEmptyString(value) {
  return typeof value === "string" && value.trim().length > 0;
}

test("GitHub issue forms and chooser config are valid YAML matching GitHub's required schema", async () => {
  const entries = (await readdir(ISSUE_TEMPLATE_DIR)).filter((name) => /\.ya?ml$/u.test(name)).sort();
  assert.ok(entries.length > 0, "expected at least one YAML file in .github/ISSUE_TEMPLATE/");

  for (const name of entries) {
    const raw = await readFile(new URL(name, ISSUE_TEMPLATE_DIR), "utf8");
    const doc = parse(raw);
    assert.ok(isPlainObject(doc), `${name}: root YAML value must be a mapping`);

    if (name === "config.yml" || name === "config.yaml") {
      if (doc.blank_issues_enabled !== undefined) {
        assert.equal(typeof doc.blank_issues_enabled, "boolean", `${name}: blank_issues_enabled must be boolean`);
      }
      if (doc.contact_links !== undefined) {
        assert.ok(Array.isArray(doc.contact_links), `${name}: contact_links must be an array`);
        for (const [index, link] of doc.contact_links.entries()) {
          assert.ok(isPlainObject(link), `${name}: contact_links[${index}] must be a mapping`);
          assert.ok(isNonEmptyString(link.name), `${name}: contact_links[${index}].name is required`);
          assert.ok(isNonEmptyString(link.about), `${name}: contact_links[${index}].about is required`);
          assert.ok(isNonEmptyString(link.url) && /^https:\/\//u.test(link.url), `${name}: contact_links[${index}].url must be https://`);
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
      assert.ok(validLabels, `${name}: 'labels' must be a non-empty string or array of non-empty strings`);
    }
    assert.ok(Array.isArray(doc.body) && doc.body.length > 0, `${name}: missing required non-empty 'body' array`);

    const seenIds = new Set();
    let inputCount = 0;
    for (const [index, item] of doc.body.entries()) {
      assert.ok(isPlainObject(item), `${name}: body[${index}] must be a mapping`);
      assert.ok(VALID_ISSUE_FORM_TYPES.has(item.type), `${name}: body[${index}].type '${item.type}' is not a valid GitHub issue form type`);
      assert.ok(isPlainObject(item.attributes), `${name}: body[${index}].attributes must be a mapping`);

      if (item.id !== undefined) {
        assert.ok(isNonEmptyString(item.id), `${name}: body[${index}].id must be a non-empty string`);
        assert.equal(seenIds.has(item.id), false, `${name}: duplicate field id '${item.id}'`);
        seenIds.add(item.id);
      }

      if (item.type === "markdown") {
        assert.ok(isNonEmptyString(item.attributes.value), `${name}: body[${index}] markdown requires attributes.value`);
      } else {
        inputCount += 1;
        assert.ok(isNonEmptyString(item.attributes.label), `${name}: body[${index}] (${item.type}) requires attributes.label`);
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
              item.attributes.options.every((option) => isPlainObject(option) && isNonEmptyString(option.label)),
            `${name}: body[${index}] checkboxes require options with non-empty label`,
          );
        }
        if (item.validations !== undefined) {
          assert.ok(isPlainObject(item.validations), `${name}: body[${index}].validations must be a mapping`);
          if (item.validations.required !== undefined) {
            assert.equal(typeof item.validations.required, "boolean", `${name}: body[${index}].validations.required must be boolean`);
          }
        }
      }
    }
    assert.ok(inputCount > 0, `${name}: issue form must contain at least one non-markdown input`);
  }
});

