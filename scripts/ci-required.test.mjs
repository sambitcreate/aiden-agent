import assert from "node:assert/strict";
import test from "node:test";

import {
  REQUIRED_JOB_RULES,
  evaluateRequiredEnvironment,
  evaluateRequiredGate,
  parseChangedAreaDecisions,
} from "./ci-required.mjs";

const allTrue = {
  android: true,
  apple: true,
  catalog: true,
  cli: true,
  desktop: true,
  ios: true,
  linux: true,
  rust: true,
  "mac-e2e": true,
  "rust-parity": true,
};

function needsFor(decisions = allTrue, overrides = {}) {
  const needs = {
    "android-ui": { result: "success" },
    "android-verify": { result: "success" },
    apple: { result: "success" },
    build: { result: "success" },
    catalog: { result: "success" },
    changes: { result: "success" },
    "cli-linux": { result: "success" },
    "dependency-review": { result: "success" },
    e2e: { result: "success" },
    ios: { result: "success" },
    "linux-build": { result: "success" },
    "linux-e2e": { result: "success" },
    policy: { result: "success" },
    "rust-goldens-linux": { result: "success" },
    "rust-macos": { result: "success" },
    "rust-parity": { result: "success" },
    "rust-static": { result: "success" },
    "rust-test": { result: "success" },
    static: { result: "success" },
    unit: { result: "success" },
    verify: { result: "success" },
    "wire-budget": { result: "success" },
  };
  return { decisions, needs: { ...needs, ...overrides } };
}

test("the aggregate gate accepts successful required jobs", () => {
  const { decisions, needs } = needsFor();
  const result = evaluateRequiredGate(needs, decisions);
  assert.equal(result.ok, true);
  assert.equal(result.failures.length, 0);
  assert.equal(result.checkedCount, Object.keys(REQUIRED_JOB_RULES).length);
});

test("a conditional job may be skipped only for its explicitly false area", () => {
  const decisions = {
    ...allTrue,
    desktop: false,
    android: false,
    catalog: false,
    "mac-e2e": false,
  };
  const { needs } = needsFor(decisions, {
    "android-ui": { result: "skipped" },
    "android-verify": { result: "skipped" },
    build: { result: "skipped" },
    catalog: { result: "skipped" },
    e2e: { result: "skipped" },
    unit: { result: "skipped" },
    verify: { result: "skipped" },
    "wire-budget": { result: "skipped" },
  });
  assert.equal(evaluateRequiredGate(needs, decisions).ok, true);

  const { needs: allAreaNeeds } = needsFor(allTrue, { verify: { result: "skipped" } });
  const unexpected = evaluateRequiredGate(allAreaNeeds, allTrue);
  assert.equal(unexpected.ok, false);
  assert.deepEqual(unexpected.failures, [{ job: "verify", reason: "unexpected-skip" }]);

  const { needs: androidUiSkipped } = needsFor(allTrue, { "android-ui": { result: "skipped" } });
  assert.deepEqual(evaluateRequiredGate(androidUiSkipped, allTrue).failures, [
    { job: "android-ui", reason: "unexpected-skip" },
  ]);
});

test("a job selected by several areas may skip only when all of them are false", () => {
  // Static checks lint the CLI packages, so a CLI-only change keeps them.
  const cliOnly = {
    ...allTrue,
    desktop: false,
    apple: false,
    ios: false,
    android: false,
    linux: false,
    catalog: false,
    "mac-e2e": false,
  };
  const { needs: cliNeeds } = needsFor(cliOnly, {
    "android-ui": { result: "skipped" },
    "android-verify": { result: "skipped" },
    apple: { result: "skipped" },
    build: { result: "skipped" },
    catalog: { result: "skipped" },
    e2e: { result: "skipped" },
    ios: { result: "skipped" },
    "linux-build": { result: "skipped" },
    "linux-e2e": { result: "skipped" },
    static: { result: "skipped" },
    unit: { result: "skipped" },
    verify: { result: "skipped" },
    "wire-budget": { result: "skipped" },
  });
  assert.deepEqual(evaluateRequiredGate(cliNeeds, cliOnly).failures, [
    { job: "static", reason: "unexpected-skip" },
  ]);

  // Linux-only changes also rely on static for TypeScript and ESLint.
  const linuxOnly = Object.fromEntries(
    Object.keys(allTrue).map((area) => [area, area === "linux"]),
  );
  const linuxSkipped = Object.fromEntries(
    Object.keys(REQUIRED_JOB_RULES)
      .filter(
        (job) =>
          ![
            "changes",
            "policy",
            "dependency-review",
            "static",
            "linux-build",
            "linux-e2e",
          ].includes(job),
      )
      .map((job) => [job, { result: "skipped" }]),
  );
  assert.equal(evaluateRequiredGate(needsFor(linuxOnly, linuxSkipped).needs, linuxOnly).ok, true);
  assert.deepEqual(
    evaluateRequiredGate(
      needsFor(linuxOnly, { ...linuxSkipped, static: { result: "skipped" } }).needs,
      linuxOnly,
    ).failures,
    [{ job: "static", reason: "unexpected-skip" }],
  );

  // A catalog-only change runs the catalog contracts and the desktop unit lanes.
  const catalogOnly = Object.fromEntries(
    Object.keys(allTrue).map((area) => [area, area === "catalog"]),
  );
  const skipped = Object.fromEntries(
    Object.keys(REQUIRED_JOB_RULES)
      .filter((job) => !["changes", "policy", "dependency-review", "catalog", "unit"].includes(job))
      .map((job) => [job, { result: "skipped" }]),
  );
  assert.equal(evaluateRequiredGate(needsFor(catalogOnly, skipped).needs, catalogOnly).ok, true);
  const missingCatalog = evaluateRequiredGate(
    needsFor(catalogOnly, { ...skipped, catalog: { result: "skipped" } }).needs,
    catalogOnly,
  );
  assert.deepEqual(missingCatalog.failures, [{ job: "catalog", reason: "unexpected-skip" }]);
  const missingUnit = evaluateRequiredGate(
    needsFor(catalogOnly, { ...skipped, unit: { result: "skipped" } }).needs,
    catalogOnly,
  );
  assert.deepEqual(missingUnit.failures, [{ job: "unit", reason: "unexpected-skip" }]);
});

test("a desktop PR without macOS-only specs skips macOS build and E2E but still needs linux-build and Linux shards", () => {
  // A renderer-only PR: desktop selected, Linux packaging not, no macOS-only spec.
  const rendererPr = {
    ...allTrue,
    apple: false,
    ios: false,
    android: false,
    cli: false,
    linux: false,
    catalog: false,
    "mac-e2e": false,
  };
  const skippedPlatforms = {
    "android-ui": { result: "skipped" },
    "android-verify": { result: "skipped" },
    apple: { result: "skipped" },
    build: { result: "skipped" },
    catalog: { result: "skipped" },
    "cli-linux": { result: "skipped" },
    e2e: { result: "skipped" },
    ios: { result: "skipped" },
  };
  assert.equal(
    evaluateRequiredGate(needsFor(rendererPr, skippedPlatforms).needs, rendererPr).ok,
    true,
  );

  const linuxBuildSkipped = evaluateRequiredGate(
    needsFor(rendererPr, { ...skippedPlatforms, "linux-build": { result: "skipped" } }).needs,
    rendererPr,
  );
  assert.deepEqual(linuxBuildSkipped.failures, [{ job: "linux-build", reason: "unexpected-skip" }]);

  const linuxSkipped = evaluateRequiredGate(
    needsFor(rendererPr, { ...skippedPlatforms, "linux-e2e": { result: "skipped" } }).needs,
    rendererPr,
  );
  assert.deepEqual(linuxSkipped.failures, [{ job: "linux-e2e", reason: "unexpected-skip" }]);
  const linuxFailed = evaluateRequiredGate(
    needsFor(rendererPr, { ...skippedPlatforms, "linux-e2e": { result: "failure" } }).needs,
    rendererPr,
  );
  assert.deepEqual(linuxFailed.failures, [{ job: "linux-e2e", reason: "result-failure" }]);

  // When the plan selects macOS E2E (main, or a PR touching a macOS-only spec), skipping build or e2e fails.
  const planned = { ...rendererPr, "mac-e2e": true };
  const macSkipped = evaluateRequiredGate(needsFor(planned, skippedPlatforms).needs, planned);
  assert.deepEqual(macSkipped.failures, [
    { job: "build", reason: "unexpected-skip" },
    { job: "e2e", reason: "unexpected-skip" },
  ]);
});

test("failed, canceled, unknown, and missing results fail the aggregate", () => {
  const { needs, decisions } = needsFor();
  const cases = [
    ["failure", { result: "failure" }, "result-failure"],
    ["cancelled", { result: "cancelled" }, "result-cancelled"],
    ["unknown", { result: "neutral" }, "result-neutral"],
    ["missing", {}, "missing-result"],
  ];
  for (const [name, entry, reason] of cases) {
    const result = evaluateRequiredGate({ ...needs, e2e: entry }, decisions);
    assert.equal(result.ok, false, name);
    assert.deepEqual(result.failures, [{ job: "e2e", reason }], name);
  }
});

test("GitHub matrix jobs expose one aggregate result on their needs entry", () => {
  const { needs, decisions } = needsFor();
  const successful = evaluateRequiredGate({ ...needs, unit: { result: "success" } }, decisions);
  assert.equal(successful.ok, true);

  const failed = evaluateRequiredGate({ ...needs, unit: { result: "failure" } }, decisions);
  assert.deepEqual(failed.failures, [{ job: "unit", reason: "result-failure" }]);
});

test("malformed needs entries fail closed instead of authorizing a skip", () => {
  const { needs, decisions } = needsFor({ ...allTrue, desktop: false });
  for (const entry of ["skipped", ["skipped"], { results: "skipped" }, { result: ["skipped"] }]) {
    const result = evaluateRequiredGate({ ...needs, unit: entry }, decisions);
    assert.equal(result.ok, false, JSON.stringify(entry));
    assert.deepEqual(
      result.failures,
      [{ job: "unit", reason: "missing-result" }],
      JSON.stringify(entry),
    );
  }
});

test("changes decisions reject malformed or incomplete values", () => {
  assert.deepEqual(
    parseChangedAreaDecisions({
      outputs: {
        desktop: "true",
        apple: "false",
        ios: true,
        android: false,
        cli: "true",
        linux: "false",
        catalog: "true",
        rust: "false",
        "mac-e2e": "false",
        "rust-parity": "false",
      },
    }),
    {
      desktop: true,
      apple: false,
      ios: true,
      android: false,
      cli: true,
      linux: false,
      catalog: true,
      rust: false,
      "mac-e2e": false,
      "rust-parity": false,
    },
  );
  // A detector that does not report the macOS E2E plan cannot authorize its skip.
  assert.throws(
    () =>
      parseChangedAreaDecisions({
        desktop: true,
        apple: true,
        ios: true,
        android: true,
        cli: true,
        linux: true,
        catalog: true,
        rust: true,
      }),
    /changes-invalid/u,
  );
  // A detector that does not report the Rust parity plan cannot authorize its skip either.
  assert.throws(
    () =>
      parseChangedAreaDecisions({
        desktop: true,
        apple: true,
        ios: true,
        android: true,
        cli: true,
        linux: true,
        catalog: true,
        rust: true,
        "mac-e2e": false,
      }),
    /changes-invalid/u,
  );
  assert.throws(() => parseChangedAreaDecisions({ desktop: "maybe" }), /changes-invalid/u);
  assert.throws(
    () => parseChangedAreaDecisions({ desktop: true, apple: true, ios: true }),
    /changes-invalid/u,
  );
  // An older detector that omits the newer areas cannot authorize skips.
  assert.throws(
    () => parseChangedAreaDecisions({ desktop: true, apple: true, ios: true, android: true }),
    /changes-invalid/u,
  );
  assert.throws(() => parseChangedAreaDecisions("[]"), /changes-malformed/u);

  const { needs } = needsFor();
  const malformed = evaluateRequiredGate(needs, { desktop: "maybe" });
  assert.equal(malformed.ok, false);
  assert.equal(malformed.failures[0].job, "changes");
});

test("the environment adapter requires both JSON inputs and keeps failures safe", () => {
  const { needs, decisions } = needsFor();
  const pass = evaluateRequiredEnvironment({
    CI_CHANGES_JSON: JSON.stringify({ outputs: decisions }),
    CI_NEEDS_JSON: JSON.stringify(needs),
  });
  assert.equal(pass.ok, true);

  const missing = evaluateRequiredEnvironment({ CI_CHANGES_JSON: JSON.stringify(decisions) });
  assert.equal(missing.ok, false);
  assert.ok(missing.failures.some(({ job }) => job === "needs"));

  const malformed = evaluateRequiredEnvironment({
    CI_CHANGES_JSON: "not-json",
    CI_NEEDS_JSON: "{}",
  });
  assert.equal(malformed.ok, false);
  assert.ok(malformed.failures.length > 0);
});

test("dependency-review may skip only outside pull_request events and fails closed otherwise", () => {
  const { needs, decisions } = needsFor(allTrue, { "dependency-review": { result: "skipped" } });

  for (const eventName of ["push", "workflow_dispatch", "merge_group"]) {
    assert.equal(
      evaluateRequiredGate(needs, decisions, { eventName }).ok,
      true,
      `expected skip to be allowed on ${eventName}`,
    );
    assert.equal(
      evaluateRequiredEnvironment({
        CI_CHANGES_JSON: JSON.stringify({ outputs: decisions }),
        CI_NEEDS_JSON: JSON.stringify(needs),
        CI_EVENT_NAME: eventName,
      }).ok,
      true,
      `expected env adapter to allow skip on ${eventName}`,
    );
  }

  for (const [label, options] of [
    ["pull_request", { eventName: "pull_request" }],
    ["missing event name", {}],
    ["empty event name", { eventName: "" }],
  ]) {
    const result = evaluateRequiredGate(needs, decisions, options);
    assert.equal(result.ok, false, label);
    assert.deepEqual(
      result.failures,
      [{ job: "dependency-review", reason: "unexpected-skip" }],
      label,
    );
  }

  const failedPr = evaluateRequiredGate(
    needsFor(allTrue, { "dependency-review": { result: "failure" } }).needs,
    decisions,
    { eventName: "pull_request" },
  );
  assert.equal(failedPr.ok, false);
  assert.deepEqual(failedPr.failures, [{ job: "dependency-review", reason: "result-failure" }]);
});
