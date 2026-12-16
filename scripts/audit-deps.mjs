import { spawnSync } from "node:child_process";
import console from "node:console";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

export const OSV_CONFIG_PATH = "osv-scanner.toml";

export const PRODUCTION_LOCKFILES = Object.freeze([
  "package-lock.json",
  "packages/cli/package-lock.json",
  "native/computer-use-broker/Cargo.lock",
  "native/linux-managed-payload/Cargo.lock",
  "android/gradle/libs.versions.toml",
  "ios/AidenOnTheGo.xcodeproj/project.xcworkspace/xcshareddata/swiftpm/Package.resolved",
]);

export const EXCLUDED_TEMPLATE_LOCKFILES = Object.freeze([
  "resources/design-app-template/package-lock.json",
  "resources/design-board-runner/package-lock.json",
]);

const SEVERITY_RANK = Object.freeze({
  unknown: 0,
  low: 1,
  moderate: 2,
  high: 3,
  critical: 4,
});

function parseTomlStringValue(raw) {
  const match = raw.match(/^"([^"]*)"$/u);
  return match ? match[1] : null;
}

/**
 * Parses `android/gradle/libs.versions.toml` and emits Gradle lockfile lines
 * (`group:artifact:version=compileClasspath`) so OSV-Scanner can scan Maven
 * coordinates declared in the Gradle version catalog.
 */
export function convertGradleVersionCatalogToLockfile(tomlSource) {
  const versions = new Map();
  const coordinates = new Set();
  let section = "";

  for (const rawLine of tomlSource.split(/\r?\n/u)) {
    const line = rawLine.replace(/#.*$/u, "").trim();
    if (!line) continue;

    const sectionMatch = line.match(/^\[([^\]]+)\]$/u);
    if (sectionMatch) {
      section = sectionMatch[1].trim();
      continue;
    }

    if (section === "versions") {
      const entry = line.match(/^([A-Za-z0-9_.-]+)\s*=\s*(.+)$/u);
      if (!entry) continue;
      const value = parseTomlStringValue(entry[2].trim());
      if (value) {
        versions.set(entry[1], value);
      }
      continue;
    }

    if (section === "libraries") {
      const inlineTable = line.match(/^[A-Za-z0-9_.-]+\s*=\s*\{(.+)\}$/u);
      if (!inlineTable) continue;
      const fields = new Map();
      for (const pair of inlineTable[1].split(",")) {
        const kv = pair.trim().match(/^([A-Za-z0-9_.-]+)\s*=\s*(.+)$/u);
        if (!kv) continue;
        const val = parseTomlStringValue(kv[2].trim());
        if (val !== null) {
          fields.set(kv[1], val);
        }
      }

      let group = fields.get("group") ?? null;
      let name = fields.get("name") ?? null;
      const mod = fields.get("module");
      if (mod && mod.includes(":")) {
        const [modGroup, modName] = mod.split(":", 2);
        group = modGroup;
        name = modName;
      }

      const versionRef = fields.get("version.ref");
      const version = fields.get("version") ?? (versionRef ? versions.get(versionRef) : null);
      if (group && name && version) {
        coordinates.add(`${group}:${name}:${version}`);
      }
    }
  }

  const sorted = [...coordinates].sort();
  return [
    "# Generated from android/gradle/libs.versions.toml for OSV-Scanner.",
    ...sorted.map((coord) => `${coord}=compileClasspath`),
    "empty=",
    "",
  ].join("\n");
}

export function normalizeSeverityLabel(label) {
  if (typeof label !== "string") return "unknown";
  const normalized = label.trim().toLowerCase();
  if (normalized === "critical") return "critical";
  if (normalized === "high") return "high";
  if (normalized === "moderate" || normalized === "medium") return "moderate";
  if (normalized === "low") return "low";
  return "unknown";
}

export function severityFromCvssScore(scoreValue) {
  const numeric = typeof scoreValue === "number" ? scoreValue : Number.parseFloat(scoreValue);
  if (!Number.isFinite(numeric) || numeric <= 0) return "unknown";
  if (numeric >= 9.0) return "critical";
  if (numeric >= 7.0) return "high";
  if (numeric >= 4.0) return "moderate";
  return "low";
}

function higherSeverity(a, b) {
  return (SEVERITY_RANK[a] ?? 0) >= (SEVERITY_RANK[b] ?? 0) ? a : b;
}

export function classifyOsvFindingSeverity(vulnerability, groupMaxSeverity) {
  let severity = severityFromCvssScore(groupMaxSeverity);
  const dbSeverity = normalizeSeverityLabel(vulnerability?.database_specific?.severity);
  severity = higherSeverity(severity, dbSeverity);
  return severity;
}

export function evaluateOsvResults(report, { minSeverity = "high" } = {}) {
  const threshold = SEVERITY_RANK[normalizeSeverityLabel(minSeverity)];
  if (!threshold) {
    throw new Error(`Unsupported minSeverity: ${minSeverity}`);
  }
  if (!report || typeof report !== "object" || !Array.isArray(report.results)) {
    throw new Error("Invalid OSV-Scanner JSON report: missing results array");
  }

  const findings = [];
  const blocking = [];

  for (const result of report.results) {
    const sourcePath = result?.source?.path ?? "unknown";
    for (const pkgEntry of result?.packages ?? []) {
      const pkg = pkgEntry?.package ?? {};
      const packageLabel = pkg.version
        ? `${pkg.name ?? "unknown"}@${pkg.version}`
        : (pkg.name ?? "unknown");
      const ecosystem = pkg.ecosystem ?? "unknown";

      const groupSeverityById = new Map();
      for (const group of pkgEntry?.groups ?? []) {
        for (const id of group?.ids ?? []) {
          groupSeverityById.set(id, group.max_severity ?? "");
        }
      }

      for (const vuln of pkgEntry?.vulnerabilities ?? []) {
        const id = vuln?.id ?? "UNKNOWN";
        const severity = classifyOsvFindingSeverity(vuln, groupSeverityById.get(id));
        const finding = {
          id,
          severity,
          package: packageLabel,
          ecosystem,
          source: sourcePath,
          summary: vuln?.summary ?? "",
        };
        findings.push(finding);
        if ((SEVERITY_RANK[severity] ?? 0) >= threshold) {
          blocking.push(finding);
        }
      }
    }
  }

  return {
    ok: blocking.length === 0,
    minSeverity: normalizeSeverityLabel(minSeverity),
    totalFindings: findings.length,
    blockingCount: blocking.length,
    findings,
    blocking,
  };
}

function formatEvaluationReport(evaluation, repoRoot) {
  const lines = [];
  if (evaluation.totalFindings === 0) {
    lines.push("[audit:deps] No unwaived dependency vulnerabilities found.");
    return lines.join("\n");
  }

  lines.push(
    `[audit:deps] Found ${evaluation.totalFindings} unwaived advisory finding(s) (${evaluation.blockingCount} at or above ${evaluation.minSeverity}):`,
  );
  for (const item of evaluation.findings) {
    const relSource = item.source.startsWith(repoRoot)
      ? path.relative(repoRoot, item.source)
      : item.source;
    const tag =
      (SEVERITY_RANK[item.severity] ?? 0) >= (SEVERITY_RANK[evaluation.minSeverity] ?? 3)
        ? "BLOCK"
        : "INFO ";
    lines.push(
      `  [${tag}] ${item.severity.toUpperCase().padEnd(8)} ${item.id}  ${item.package} (${item.ecosystem})  [${relSource}]${item.summary ? ` - ${item.summary}` : ""}`,
    );
  }
  return lines.join("\n");
}

function resolveOsvScannerBinary() {
  if (process.env.OSV_SCANNER_BIN) {
    return process.env.OSV_SCANNER_BIN;
  }
  const probe = spawnSync("osv-scanner", ["--version"], { encoding: "utf8" });
  if (!probe.error && probe.status === 0) {
    return "osv-scanner";
  }
  return null;
}

function runLocalAudit(repoRoot, minSeverity) {
  const osvBin = resolveOsvScannerBinary();
  if (!osvBin) {
    console.error(
      "[audit:deps] `osv-scanner` is not installed on PATH (or set OSV_SCANNER_BIN).\n" +
        "Install it to run the full 6-manifest scan with osv-scanner.toml waivers:\n" +
        "  macOS (Homebrew): brew install osv-scanner\n" +
        "  Linux/Go:         https://github.com/google/osv-scanner/releases\n" +
        "Falling back to `npm audit --audit-level=high` for root and packages/cli (Rust, Android, and iOS require osv-scanner).",
    );
    const npmCmd = process.platform === "win32" ? "npm.cmd" : "npm";
    const rootAudit = spawnSync(npmCmd, ["audit", "--audit-level=high"], {
      cwd: repoRoot,
      stdio: "inherit",
    });
    const cliAudit = spawnSync(
      npmCmd,
      ["--prefix", "packages/cli", "audit", "--audit-level=high"],
      {
        cwd: repoRoot,
        stdio: "inherit",
      },
    );
    return rootAudit.status === 0 && cliAudit.status === 0 ? 0 : 1;
  }

  const tempDir = mkdtempSync(path.join(os.tmpdir(), "aiden-audit-deps-"));
  try {
    const androidCatalogPath = path.join(repoRoot, "android/gradle/libs.versions.toml");
    const androidLockfilePath = path.join(tempDir, "android-libs.versions.gradle.lockfile");
    const androidLockfileContent = convertGradleVersionCatalogToLockfile(
      readFileSync(androidCatalogPath, "utf8"),
    );
    writeFileSync(androidLockfilePath, androidLockfileContent, "utf8");

    const resultsPath = path.join(tempDir, "osv-results.json");
    const args = [
      "scan",
      "source",
      `--config=${path.join(repoRoot, OSV_CONFIG_PATH)}`,
      "--format=json",
      `--output-file=${resultsPath}`,
      "-L",
      path.join(repoRoot, "package-lock.json"),
      "-L",
      path.join(repoRoot, "packages/cli/package-lock.json"),
      "-L",
      path.join(repoRoot, "native/computer-use-broker/Cargo.lock"),
      "-L",
      path.join(repoRoot, "native/linux-managed-payload/Cargo.lock"),
      "-L",
      `gradle.lockfile:${androidLockfilePath}`,
      "-L",
      path.join(
        repoRoot,
        "ios/AidenOnTheGo.xcodeproj/project.xcworkspace/xcshareddata/swiftpm/Package.resolved",
      ),
    ];

    const scan = spawnSync(osvBin, args, { cwd: repoRoot, encoding: "utf8" });
    if (scan.error) {
      console.error(`[audit:deps] Failed to execute ${osvBin}: ${scan.error.message}`);
      return 1;
    }

    let report;
    try {
      report = JSON.parse(readFileSync(resultsPath, "utf8"));
    } catch {
      console.error("[audit:deps] OSV-Scanner did not produce a valid JSON report.");
      if (scan.stderr) console.error(scan.stderr.trimEnd());
      return 1;
    }

    const evaluation = evaluateOsvResults(report, { minSeverity });
    console.log(formatEvaluationReport(evaluation, repoRoot));
    return evaluation.ok ? 0 : 1;
  } finally {
    rmSync(tempDir, { recursive: true, force: true });
  }
}

function parseCliArgs(argv) {
  const options = {
    exportAndroidLockfile: null,
    evaluateJson: null,
    minSeverity: "high",
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--export-android-lockfile") {
      options.exportAndroidLockfile = argv[i + 1] ?? null;
      i += 1;
    } else if (arg === "--evaluate-json") {
      options.evaluateJson = argv[i + 1] ?? null;
      i += 1;
    } else if (arg === "--min-severity") {
      options.minSeverity = argv[i + 1] ?? "high";
      i += 1;
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }
  return options;
}

function main() {
  const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
  let options;
  try {
    options = parseCliArgs(process.argv.slice(2));
  } catch (error) {
    console.error(`[audit:deps] ${error instanceof Error ? error.message : String(error)}`);
    process.exitCode = 1;
    return;
  }

  if (options.exportAndroidLockfile) {
    const source = readFileSync(path.join(repoRoot, "android/gradle/libs.versions.toml"), "utf8");
    const output = convertGradleVersionCatalogToLockfile(source);
    writeFileSync(path.resolve(options.exportAndroidLockfile), output, "utf8");
    return;
  }

  if (options.evaluateJson) {
    let report;
    try {
      report = JSON.parse(readFileSync(path.resolve(options.evaluateJson), "utf8"));
    } catch (error) {
      console.error(
        `[audit:deps] Failed to read OSV-Scanner JSON report (${options.evaluateJson}): ${
          error instanceof Error ? error.message : String(error)
        }`,
      );
      process.exitCode = 1;
      return;
    }
    const evaluation = evaluateOsvResults(report, { minSeverity: options.minSeverity });
    console.log(formatEvaluationReport(evaluation, repoRoot));
    if (!evaluation.ok) {
      process.exitCode = 1;
    }
    return;
  }

  process.exitCode = runLocalAudit(repoRoot, options.minSeverity);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main();
}
