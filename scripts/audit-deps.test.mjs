import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";

import {
  EXCLUDED_TEMPLATE_LOCKFILES,
  PRODUCTION_LOCKFILES,
  classifyOsvFindingSeverity,
  classifyPrChangedFiles,
  convertGradleVersionCatalogToLockfile,
  evaluateOsvDelta,
  evaluateOsvResults,
  normalizeAuditSourcePath,
} from "./audit-deps.mjs";

test("convertGradleVersionCatalogToLockfile resolves version.ref and literal versions from android/gradle/libs.versions.toml", async () => {
  const source = await readFile(
    new URL("../android/gradle/libs.versions.toml", import.meta.url),
    "utf8",
  );
  const lockfile = convertGradleVersionCatalogToLockfile(source);
  assert.match(lockfile, /^com\.squareup\.okhttp3:okhttp:4\.12\.0=compileClasspath$/mu);
  assert.match(lockfile, /^com\.google\.crypto\.tink:tink-android:1\.24\.0=compileClasspath$/mu);
  assert.match(lockfile, /^androidx\.compose:compose-bom:2026\.03\.01=compileClasspath$/mu);
  assert.match(lockfile, /^empty=$/mu);
});

test("evaluateOsvResults blocks unwaived high and critical findings while allowing low and moderate", () => {
  const lowAndModerateReport = {
    results: [
      {
        source: { path: "packages/cli/package-lock.json", type: "lockfile" },
        packages: [
          {
            package: { name: "semver", version: "7.8.5", ecosystem: "npm" },
            groups: [{ ids: ["GHSA-rfgr-cjwv-66j6"], max_severity: "6.2" }],
            vulnerabilities: [
              {
                id: "GHSA-rfgr-cjwv-66j6",
                database_specific: { severity: "MODERATE" },
                summary: "ReDoS",
              },
            ],
          },
          {
            package: { name: "serde_json", version: "1.0.149", ecosystem: "crates.io" },
            groups: [{ ids: ["RUSTSEC-2026-0649"], max_severity: "" }],
            vulnerabilities: [{ id: "RUSTSEC-2026-0649", summary: "Unscored advisory" }],
          },
        ],
      },
    ],
  };

  const pass = evaluateOsvResults(lowAndModerateReport, { minSeverity: "high" });
  assert.equal(pass.ok, true);
  assert.equal(pass.totalFindings, 2);
  assert.equal(pass.blockingCount, 0);

  const highReport = {
    results: [
      {
        source: { path: "packages/cli/package-lock.json", type: "lockfile" },
        packages: [
          {
            package: { name: "ws", version: "8.22.0", ecosystem: "npm" },
            groups: [{ ids: ["GHSA-37g9-w4hg-h9qr"], max_severity: "7.5" }],
            vulnerabilities: [
              {
                id: "GHSA-37g9-w4hg-h9qr",
                database_specific: { severity: "HIGH" },
                summary: "DoS",
              },
            ],
          },
        ],
      },
    ],
  };

  const fail = evaluateOsvResults(highReport, { minSeverity: "high" });
  assert.equal(fail.ok, false);
  assert.equal(fail.blockingCount, 1);
  assert.equal(fail.blocking[0].id, "GHSA-37g9-w4hg-h9qr");
  assert.equal(fail.blocking[0].severity, "high");
});

test("classifyOsvFindingSeverity uses the higher of CVSS score and database_specific severity", () => {
  assert.equal(
    classifyOsvFindingSeverity({ database_specific: { severity: "CRITICAL" } }, "6.5"),
    "critical",
  );
  assert.equal(
    classifyOsvFindingSeverity({ database_specific: { severity: "MODERATE" } }, "8.1"),
    "high",
  );
  assert.equal(classifyOsvFindingSeverity({}, ""), "unknown");
});

test("evaluateOsvResults fails closed on malformed reports", () => {
  assert.throws(() => evaluateOsvResults(null), /Invalid OSV-Scanner JSON report/u);
  assert.throws(() => evaluateOsvResults({}), /Invalid OSV-Scanner JSON report/u);
});

test("production lockfile list excludes template fixtures", () => {
  assert.equal(PRODUCTION_LOCKFILES.length, 6);
  for (const excluded of EXCLUDED_TEMPLATE_LOCKFILES) {
    assert.equal(PRODUCTION_LOCKFILES.includes(excluded), false, excluded);
  }
});

test("classifyPrChangedFiles skips unrelated PRs, diffs lockfile changes, and validates osv-scanner.toml edits", () => {
  assert.deepEqual(
    classifyPrChangedFiles(["renderer/App.tsx", "resources/design-app-template/package-lock.json"]),
    {
      changedLockfiles: [],
      configChanged: false,
      shouldScan: false,
      scanBase: false,
    },
  );

  assert.deepEqual(classifyPrChangedFiles(["packages/cli/package-lock.json", "docs/ci.md"]), {
    changedLockfiles: ["packages/cli/package-lock.json"],
    configChanged: false,
    shouldScan: true,
    scanBase: true,
  });

  assert.deepEqual(classifyPrChangedFiles(["osv-scanner.toml"]), {
    changedLockfiles: [],
    configChanged: true,
    shouldScan: true,
    scanBase: false,
  });
});

test("normalizeAuditSourcePath aligns base, head, and generated Android lockfile paths", () => {
  assert.equal(
    normalizeAuditSourcePath(
      "/github/workspace/.osv-base/packages/cli/package-lock.json",
      "/github/workspace",
    ),
    "packages/cli/package-lock.json",
  );
  assert.equal(
    normalizeAuditSourcePath("/github/workspace/.osv-head-android.lockfile", "/github/workspace"),
    "android/gradle/libs.versions.toml",
  );
  assert.equal(
    normalizeAuditSourcePath(
      "/github/workspace/.osv-base/.osv-base-android.lockfile",
      "/github/workspace",
    ),
    "android/gradle/libs.versions.toml",
  );
  assert.equal(
    normalizeAuditSourcePath(
      "/github/workspace/.osv-base/package-lock.json",
      "/home/runner/work/aiden-agent/aiden-agent",
    ),
    "package-lock.json",
  );
  assert.equal(
    normalizeAuditSourcePath(
      "/github/workspace/package-lock.json",
      "/home/runner/work/aiden-agent/aiden-agent",
    ),
    "package-lock.json",
  );
});

test("evaluateOsvDelta aligns /github/workspace Docker container paths when evaluated on host runner", () => {
  const baseReport = {
    results: [
      {
        source: { path: "/github/workspace/.osv-base/package-lock.json", type: "lockfile" },
        packages: [
          {
            package: { name: "axios", version: "1.20.0", ecosystem: "npm" },
            groups: [{ ids: ["GHSA-6746-99mh-37fc"], max_severity: "7.5" }],
            vulnerabilities: [
              {
                id: "GHSA-6746-99mh-37fc",
                database_specific: { severity: "HIGH" },
                summary: "Pre-existing advisory",
              },
            ],
          },
        ],
      },
    ],
  };

  const headReport = {
    results: [
      {
        source: { path: "/github/workspace/package-lock.json", type: "lockfile" },
        packages: [
          {
            package: { name: "axios", version: "1.20.0", ecosystem: "npm" },
            groups: [{ ids: ["GHSA-6746-99mh-37fc"], max_severity: "7.5" }],
            vulnerabilities: [
              {
                id: "GHSA-6746-99mh-37fc",
                database_specific: { severity: "HIGH" },
                summary: "Pre-existing advisory",
              },
            ],
          },
        ],
      },
    ],
  };

  const delta = evaluateOsvDelta(headReport, baseReport, {
    minSeverity: "high",
    repoRoot: "/home/runner/work/aiden-agent/aiden-agent",
  });
  assert.equal(delta.ok, true);
  assert.equal(delta.blockingCount, 0);
  assert.equal(delta.preExistingBlockingCount, 1);
});

test("evaluateOsvDelta ignores pre-existing base advisories and blocks newly introduced high/critical advisories", () => {
  const baseReport = {
    results: [
      {
        source: { path: "/repo/.osv-base/packages/cli/package-lock.json", type: "lockfile" },
        packages: [
          {
            package: { name: "ws", version: "8.22.0", ecosystem: "npm" },
            groups: [{ ids: ["GHSA-37g9-w4hg-h9qr"], max_severity: "7.5" }],
            vulnerabilities: [
              {
                id: "GHSA-37g9-w4hg-h9qr",
                database_specific: { severity: "HIGH" },
                summary: "Pre-existing DoS",
              },
            ],
          },
        ],
      },
    ],
  };

  const unchangedHeadReport = {
    results: [
      {
        source: { path: "/repo/packages/cli/package-lock.json", type: "lockfile" },
        packages: [
          {
            package: { name: "ws", version: "8.22.0", ecosystem: "npm" },
            groups: [{ ids: ["GHSA-37g9-w4hg-h9qr"], max_severity: "7.5" }],
            vulnerabilities: [
              {
                id: "GHSA-37g9-w4hg-h9qr",
                database_specific: { severity: "HIGH" },
                summary: "Pre-existing DoS",
              },
            ],
          },
        ],
      },
    ],
  };

  const unchanged = evaluateOsvDelta(unchangedHeadReport, baseReport, {
    minSeverity: "high",
    repoRoot: "/repo",
  });
  assert.equal(unchanged.ok, true);
  assert.equal(unchanged.blockingCount, 0);
  assert.equal(unchanged.preExistingBlockingCount, 1);

  const regressedHeadReport = {
    results: [
      ...unchangedHeadReport.results,
      {
        source: { path: "/repo/package-lock.json", type: "lockfile" },
        packages: [
          {
            package: { name: "foo", version: "1.0.0", ecosystem: "npm" },
            groups: [{ ids: ["GHSA-new1-new2-new3"], max_severity: "8.8" }],
            vulnerabilities: [
              {
                id: "GHSA-new1-new2-new3",
                database_specific: { severity: "HIGH" },
                summary: "Newly introduced RCE",
              },
            ],
          },
        ],
      },
    ],
  };

  const regressed = evaluateOsvDelta(regressedHeadReport, baseReport, {
    minSeverity: "high",
    repoRoot: "/repo",
  });
  assert.equal(regressed.ok, false);
  assert.equal(regressed.blockingCount, 1);
  assert.equal(regressed.preExistingBlockingCount, 1);
  assert.equal(regressed.blocking[0].id, "GHSA-new1-new2-new3");
});
