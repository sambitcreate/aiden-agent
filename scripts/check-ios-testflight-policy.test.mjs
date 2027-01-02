import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { URL } from "node:url";
import { parse } from "yaml";

const internalWorkflowUrl = new URL(
  "../.github/workflows/aiden-on-the-go-internal-testflight.yml",
  import.meta.url,
);
const externalWorkflowUrl = new URL(
  "../.github/workflows/aiden-on-the-go-external-testflight.yml",
  import.meta.url,
);
const internalExportUrl = new URL("../ios/ci/TestFlightExportOptions.plist", import.meta.url);
const externalExportUrl = new URL(
  "../ios/ci/ExternalTestFlightExportOptions.plist",
  import.meta.url,
);
const pbxprojUrl = new URL("../ios/AidenOnTheGo.xcodeproj/project.pbxproj", import.meta.url);

async function loadReleaseFiles() {
  const [internalWorkflow, externalWorkflow, internalExport, externalExport, pbxproj] =
    await Promise.all([
      readFile(internalWorkflowUrl, "utf8"),
      readFile(externalWorkflowUrl, "utf8"),
      readFile(internalExportUrl, "utf8"),
      readFile(externalExportUrl, "utf8"),
      readFile(pbxprojUrl, "utf8"),
    ]);

  return { internalWorkflow, externalWorkflow, internalExport, externalExport, pbxproj };
}

function assertCommonUploadPolicy(workflow, environment) {
  assert.match(workflow, /^on:\n {2}workflow_dispatch:/mu);
  assert.doesNotMatch(workflow, /^ {2}(?:push|pull_request|schedule):/mu);
  assert.match(workflow, /permissions:\n {2}contents: read/u);
  assert.match(workflow, new RegExp(`environment: ${environment}`, "u"));
  assert.match(workflow, new RegExp(`group: ${environment}`, "u"));
  assert.match(workflow, /cancel-in-progress: false/u);
  assert.match(workflow, /\$\{GITHUB_REF_NAME\}" != "main"/u);
  assert.match(workflow, /actions\/checkout@d23441a48e516b6c34aea4fa41551a30e30af803/u);
  assert.doesNotMatch(workflow, /actions\/checkout@v\d+/u);
  assert.match(workflow, /PROJECT_PATH: ios\/AidenOnTheGo\.xcodeproj/u);
  assert.match(workflow, /SCHEME: AidenOnTheGo/u);
  assert.match(workflow, /TEAM_ID: 5WP229CBB8/u);
  assert.match(workflow, /BUNDLE_ID: sbtbiswas\.AidenOnTheGo/u);
  assert.match(workflow, /ruby ios\/ci\/select_testflight_build_number\.rb/u);
  assert.match(workflow, /-destination "generic\/platform=iOS"/u);
  assert.match(workflow, /-authenticationKeyPath/u);
  assert.match(workflow, /-authenticationKeyID/u);
  assert.match(workflow, /-authenticationKeyIssuerID/u);
  assert.match(workflow, /CURRENT_PROJECT_VERSION="\$\{BUILD_NUMBER\}"/u);
  assert.match(
    workflow,
    /xcrun swift format lint --strict --recursive --configuration \.swift-format ios\/AidenOnTheGo ios\/AidenOnTheGoTests ios\/AidenOnTheGoUITests ios\/AidenLiveActivityWidget native\/apple-foundation-models native\/cua-s1-forms native\/imcp-launcher/u,
  );
  const lintIndex = workflow.indexOf("xcrun swift format lint --strict");
  const archiveIndex = workflow.indexOf("- name: Archive");
  assert.ok(
    lintIndex >= 0 && archiveIndex > lintIndex,
    "Swift format lint must run before Archive",
  );
  assert.doesNotMatch(workflow, /\bxcodebuild\b[\s\S]*?\s-quiet\b/u);
  assert.doesNotMatch(workflow, /\bSWIFT_TREAT_WARNINGS_AS_ERRORS=/u);
  assert.doesNotMatch(workflow, /simulator/iu);
  assert.doesNotMatch(workflow, /Hermes/u);

  const parsed = parse(workflow);
  const uploadJob = parsed?.jobs?.upload;
  assert.ok(uploadJob, `${environment} must define jobs.upload`);
  assert.ok(
    typeof uploadJob["timeout-minutes"] === "number" &&
      Number.isInteger(uploadJob["timeout-minutes"]) &&
      uploadJob["timeout-minutes"] > 0,
    `${environment} jobs.upload must declare a positive integer timeout-minutes`,
  );

  const steps = uploadJob.steps ?? [];
  const checkouts = steps.filter(
    (step) => typeof step?.uses === "string" && step.uses.startsWith("actions/checkout@"),
  );
  assert.ok(checkouts.length > 0, `${environment} must include an actions/checkout step`);
  for (const checkout of checkouts) {
    assert.equal(
      checkout.with?.["persist-credentials"],
      false,
      `${environment} checkout must set persist-credentials: false`,
    );
  }

  assert.equal(
    uploadJob.env?.APP_STORE_CONNECT_PRIVATE_KEY,
    undefined,
    `${environment} jobs.upload.env must not expose APP_STORE_CONNECT_PRIVATE_KEY`,
  );
  const privateKeyEnvSteps = steps.filter(
    (step) =>
      step?.env && Object.prototype.hasOwnProperty.call(step.env, "APP_STORE_CONNECT_PRIVATE_KEY"),
  );
  assert.deepEqual(
    privateKeyEnvSteps.map((step) => step.name),
    ["Write App Store Connect key"],
    `${environment} must scope APP_STORE_CONNECT_PRIVATE_KEY only to Write App Store Connect key`,
  );
  assert.equal(
    privateKeyEnvSteps[0].env.APP_STORE_CONNECT_PRIVATE_KEY,
    "${{ secrets.APP_STORE_CONNECT_PRIVATE_KEY }}",
  );
  for (const step of steps) {
    if (step.name !== "Write App Store Connect key") {
      assert.doesNotMatch(
        JSON.stringify(step),
        /APP_STORE_CONNECT_PRIVATE_KEY/u,
        `${environment} step "${step.name}" must not reference APP_STORE_CONNECT_PRIVATE_KEY`,
      );
    }
  }

  const writeKeyIndex = steps.findIndex((step) => step.name === "Write App Store Connect key");
  const uploadIndex = steps.findIndex((step) => step.name === "Upload to App Store Connect");
  const cleanupIndex = steps.findIndex(
    (step) =>
      step.if === "${{ always() }}" &&
      /rm -f ["']?\$\{?RUNNER_TEMP\}?["']?\/AuthKey_\*\.p8/u.test(String(step.run ?? "")),
  );
  assert.ok(
    writeKeyIndex >= 0 && uploadIndex > writeKeyIndex && cleanupIndex > uploadIndex,
    `${environment} must delete $RUNNER_TEMP/AuthKey_*.p8 under if: \${{ always() }} after upload`,
  );
}

function assertReleaseTargetWarningGuardrails(pbxproj) {
  const configs = new Map();
  for (const match of pbxproj.matchAll(
    /^\t\t([A-F0-9]{24}) \/\* (Debug|Release) \*\/ = \{\n\t\t\tisa = XCBuildConfiguration;\n([\s\S]*?)\n\t\t\};$/gmu,
  )) {
    configs.set(match[1], { name: match[2], body: match[3] });
  }
  for (const target of [
    "AidenOnTheGo",
    "AidenOnTheGoTests",
    "AidenOnTheGoUITests",
    "AidenLiveActivityWidget",
  ]) {
    const listMatch = new RegExp(
      `\\/\\* Build configuration list for PBXNativeTarget "${target}" \\*\\/ = \\{\\n\\t\\t\\tisa = XCConfigurationList;\\n\\t\\t\\tbuildConfigurations = \\(([\\s\\S]*?)\\n\\t\\t\\t\\);`,
      "u",
    ).exec(pbxproj);
    assert.ok(listMatch, `Missing XCConfigurationList for ${target}`);
    for (const entry of listMatch[1].matchAll(/([A-F0-9]{24}) \/\* (Debug|Release) \*\//gu)) {
      const config = configs.get(entry[1]);
      assert.ok(config, `Missing config ${entry[1]} for ${target} (${entry[2]})`);
      assert.match(config.body, /\bSWIFT_TREAT_WARNINGS_AS_ERRORS = YES;/u);
      assert.match(config.body, /\bGCC_TREAT_WARNINGS_AS_ERRORS = YES;/u);
    }
  }
}

test("internal TestFlight workflow remains manually gated and internal-only", async () => {
  const { internalWorkflow, internalExport } = await loadReleaseFiles();

  assertCommonUploadPolicy(internalWorkflow, "aiden-on-the-go-internal-testflight");
  assert.match(internalWorkflow, /confirm_internal_only/u);
  assert.match(internalWorkflow, /CONFIRM_INTERNAL_ONLY\}" != "INTERNAL"/u);
  assert.match(internalWorkflow, /EXPORT_OPTIONS_PLIST: ios\/ci\/TestFlightExportOptions\.plist/u);
  assert.doesNotMatch(internalWorkflow, /ENFORCE_OPEN_TRAIN/u);
  assert.match(internalExport, /<key>testFlightInternalTestingOnly<\/key>\s*<true\/>/u);
});

test("external TestFlight workflow is explicit, train-safe, and upload-only", async () => {
  const { externalWorkflow, externalExport } = await loadReleaseFiles();

  assertCommonUploadPolicy(externalWorkflow, "aiden-on-the-go-external-testflight");
  assert.match(externalWorkflow, /confirm_external_review/u);
  assert.match(externalWorkflow, /CONFIRM_EXTERNAL_REVIEW\}" != "EXTERNAL_REVIEW"/u);
  assert.match(
    externalWorkflow,
    /EXPORT_OPTIONS_PLIST: ios\/ci\/ExternalTestFlightExportOptions\.plist/u,
  );
  assert.match(externalWorkflow, /ENFORCE_OPEN_TRAIN: "1"/u);
  assert.match(
    externalWorkflow,
    /uploads only; App Store Connect external group assignment and Beta App Review submission remain manual/u,
  );
  assert.doesNotMatch(externalExport, /testFlightInternalTestingOnly/u);
});

test("TestFlight Release archives enforce target-scoped warning-as-error settings", async () => {
  const { internalWorkflow, externalWorkflow, pbxproj } = await loadReleaseFiles();

  assertReleaseTargetWarningGuardrails(pbxproj);
  assert.throws(
    () =>
      assertReleaseTargetWarningGuardrails(
        pbxproj.replace(
          "SWIFT_TREAT_WARNINGS_AS_ERRORS = YES;",
          "SWIFT_TREAT_WARNINGS_AS_ERRORS = NO;",
        ),
      ),
    /SWIFT_TREAT_WARNINGS_AS_ERRORS = YES/u,
  );
  assert.throws(
    () =>
      assertCommonUploadPolicy(
        internalWorkflow.replace("--strict ", ""),
        "aiden-on-the-go-internal-testflight",
      ),
    /xcrun swift format lint --strict/u,
  );
  assert.throws(
    () =>
      assertCommonUploadPolicy(
        externalWorkflow.replace("--strict ", ""),
        "aiden-on-the-go-external-testflight",
      ),
    /xcrun swift format lint --strict/u,
  );
});

test("TestFlight workflow policy rejects persisted credentials, unscoped keys, missing cleanup, and missing timeouts", async () => {
  const { internalWorkflow } = await loadReleaseFiles();
  const environment = "aiden-on-the-go-internal-testflight";

  assert.throws(
    () =>
      assertCommonUploadPolicy(
        internalWorkflow.replace("          persist-credentials: false\n", ""),
        environment,
      ),
    /persist-credentials: false/u,
  );
  assert.throws(
    () =>
      assertCommonUploadPolicy(
        internalWorkflow.replace(
          "      APP_STORE_CONNECT_ISSUER_ID: ${{ secrets.APP_STORE_CONNECT_ISSUER_ID }}\n",
          "      APP_STORE_CONNECT_ISSUER_ID: ${{ secrets.APP_STORE_CONNECT_ISSUER_ID }}\n      APP_STORE_CONNECT_PRIVATE_KEY: ${{ secrets.APP_STORE_CONNECT_PRIVATE_KEY }}\n",
        ),
        environment,
      ),
    /jobs\.upload\.env must not expose APP_STORE_CONNECT_PRIVATE_KEY/u,
  );
  assert.throws(
    () =>
      assertCommonUploadPolicy(
        internalWorkflow.replace(
          '      - name: Clean up App Store Connect key\n        if: ${{ always() }}\n        run: rm -f "${RUNNER_TEMP}"/AuthKey_*.p8\n',
          "",
        ),
        environment,
      ),
    /AuthKey_\*\.p8/u,
  );
  assert.throws(
    () =>
      assertCommonUploadPolicy(
        internalWorkflow.replace("    timeout-minutes: 60\n", ""),
        environment,
      ),
    /positive integer timeout-minutes/u,
  );
});

test("both export policies use automatic App Store Connect upload signing", async () => {
  const { internalExport, externalExport } = await loadReleaseFiles();

  for (const exportPolicy of [internalExport, externalExport]) {
    assert.match(exportPolicy, /<key>destination<\/key>\s*<string>upload<\/string>/u);
    assert.match(exportPolicy, /<key>method<\/key>\s*<string>app-store-connect<\/string>/u);
    assert.match(exportPolicy, /<key>signingStyle<\/key>\s*<string>automatic<\/string>/u);
    assert.match(exportPolicy, /<key>teamID<\/key>\s*<string>5WP229CBB8<\/string>/u);
    assert.match(exportPolicy, /<key>manageAppVersionAndBuildNumber<\/key>\s*<false\/>/u);
  }
});
