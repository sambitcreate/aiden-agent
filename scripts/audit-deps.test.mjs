import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";

import {
  EXCLUDED_TEMPLATE_LOCKFILES,
  PRODUCTION_LOCKFILES,
  classifyOsvFindingSeverity,
  convertGradleVersionCatalogToLockfile,
  evaluateOsvResults,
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
