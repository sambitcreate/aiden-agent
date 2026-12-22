// Deterministic Workspace LSP Pre-Pass Diagnostic Ledger (Track B, Slice B3).
//
// Electron-free core: normalizes, sanitizes, deduplicates, caps, and baseline-diffs
// workspace LSP diagnostics for committed subagent edits. Never touches the network,
// filesystem, or Electron APIs.

import { createHash } from "node:crypto";
import { sanitizeSubagentText } from "../../../../renderer/shared/subagent-safe-text.js";
import { normalizeSubagentModelText } from "../model-text.js";
import { sanitizeSubagentWorkText } from "../subagent-work-text-filter.js";

export const LSP_PREPASS_TIMEOUT_MS = 10_000;
export const MAX_LSP_FILES = 32;
export const MAX_LSP_FILE_BYTES = 200 * 1024;
export const MAX_LSP_DIAGNOSTICS_PER_FILE = 25;
export const MAX_LSP_DIAGNOSTICS_TOTAL = 100;
export const MAX_LSP_DIAGNOSTIC_MESSAGE_CHARS = 240;
export const MAX_LSP_DIAGNOSTIC_META_CHARS = 64;
const MAX_LSP_BASELINE_KEYS = 4_096;
const MAX_LSP_RELATIVE_PATH_CHARS = 1_024;

export const LSP_SUPPORTED_EXTENSIONS: ReadonlySet<string> = new Set([
  ".ts",
  ".tsx",
  ".js",
  ".jsx",
  ".mts",
  ".cts",
]);

const FORBIDDEN_PATH_SEGMENTS: ReadonlySet<string> = new Set([".git", ".aiden", "node_modules"]);

/* eslint-disable no-control-regex -- reject control and bidi characters in LSP prepass diagnostics */
const DISALLOWED_CONTROL_OR_BIDI =
  /[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]/gu;
/* eslint-enable no-control-regex */
const WINDOWS_DRIVE_PREFIX = /^[A-Za-z]:/u;

export type SubagentLspSeverity = "blocker" | "concern";

export interface RawLspDiagnostic {
  readonly range?: {
    readonly start?: {
      readonly line?: unknown;
      readonly character?: unknown;
    };
  };
  readonly severity?: unknown;
  readonly code?: unknown;
  readonly source?: unknown;
  readonly message?: unknown;
}

export interface SubagentLspFinding {
  /** Canonical POSIX relative path inside the workspace root (never a host absolute path). */
  readonly relativePath: string;
  /** 1-based line number. */
  readonly line: number;
  /** 1-based column number. */
  readonly column: number;
  readonly severity: SubagentLspSeverity;
  readonly code?: string;
  readonly source?: string;
  /** Redacted, single-line diagnostic message bounded to <= 240 characters. */
  readonly message: string;
  /** Deterministic deduplication key over (relativePath, line, column, code, source, messageDigest). */
  readonly key: string;
}

/**
 * Strip credentials, absolute host paths, file URLs, NUL/control/bidi characters,
 * collapse to a single line, and bound to `maxChars`.
 */
export function sanitizeLspDiagnosticText(
  value: string,
  maxChars = MAX_LSP_DIAGNOSTIC_MESSAGE_CHARS,
): string {
  if (typeof value !== "string" || !value) return "";
  const normalized = normalizeSubagentModelText(value)
    .replace(/\r\n|[\r\n\u2028\u2029]/gu, " ")
    .replace(DISALLOWED_CONTROL_OR_BIDI, " ")
    .trim();
  if (!normalized) return "";
  const workRedacted = sanitizeSubagentWorkText(normalized);
  const safe = sanitizeSubagentText(workRedacted)
    .replace(/\r\n|[\r\n\u2028\u2029]/gu, " ")
    .replace(DISALLOWED_CONTROL_OR_BIDI, "")
    .replace(/\s+/gu, " ")
    .trim();
  if (!safe) return "";
  const limit = Math.max(1, Math.floor(maxChars));
  if (safe.length <= limit) return safe;
  return limit === 1 ? "…" : `${safe.slice(0, limit - 1)}…`;
}

/**
 * Validate and normalize a committed workspace-relative path for LSP pre-pass.
 * Rejects NUL, control/bidi characters, absolute paths, `..` traversals,
 * `.git/`, `.aiden/`, `node_modules/`, and unsupported file extensions.
 */
export function canonicalLspRelativePath(rawPath: string): string | undefined {
  if (typeof rawPath !== "string") return undefined;
  if (rawPath.length === 0 || rawPath.length > MAX_LSP_RELATIVE_PATH_CHARS) return undefined;
  if (rawPath.includes("\0") || DISALLOWED_CONTROL_OR_BIDI.test(rawPath)) {
    DISALLOWED_CONTROL_OR_BIDI.lastIndex = 0;
    return undefined;
  }
  DISALLOWED_CONTROL_OR_BIDI.lastIndex = 0;
  if (rawPath.startsWith("/") || rawPath.startsWith("\\") || WINDOWS_DRIVE_PREFIX.test(rawPath)) {
    return undefined;
  }
  const slashNormalized = rawPath.replace(/\\/gu, "/");
  let trimmed = slashNormalized;
  while (trimmed.startsWith("./")) {
    trimmed = trimmed.slice(2);
  }
  if (!trimmed || trimmed.startsWith("/") || trimmed.endsWith("/")) return undefined;

  const segments = trimmed.split("/");
  for (const segment of segments) {
    if (!segment || segment === "." || segment === "..") return undefined;
    if (FORBIDDEN_PATH_SEGMENTS.has(segment.toLowerCase())) return undefined;
  }

  const canonical = segments.join("/");
  const dotIndex = canonical.lastIndexOf(".");
  const slashIndex = canonical.lastIndexOf("/");
  if (dotIndex <= slashIndex + 1) return undefined;
  const extension = canonical.slice(dotIndex).toLowerCase();
  if (!LSP_SUPPORTED_EXTENSIONS.has(extension)) return undefined;
  return canonical;
}

/** Map a canonical supported relative path to its LSP `languageId`. */
export function lspLanguageIdForPath(relativePath: string): string {
  const dotIndex = relativePath.lastIndexOf(".");
  const ext = dotIndex >= 0 ? relativePath.slice(dotIndex).toLowerCase() : "";
  switch (ext) {
    case ".tsx":
      return "typescriptreact";
    case ".js":
      return "javascript";
    case ".jsx":
      return "javascriptreact";
    default:
      return "typescript";
  }
}

/**
 * Map LSP DiagnosticSeverity:
 * - 1 (Error) -> "blocker"
 * - 2 (Warning) -> "concern"
 * - 3 (Information) / 4 (Hint) / unknown -> undefined (ignored)
 */
export function mapLspDiagnosticSeverity(severity: unknown): SubagentLspSeverity | undefined {
  if (severity === 1) return "blocker";
  if (severity === 2) return "concern";
  return undefined;
}

function normalizeDiagnosticCode(code: unknown): string | undefined {
  if (typeof code === "number" && Number.isFinite(code)) {
    return sanitizeLspDiagnosticText(String(code), MAX_LSP_DIAGNOSTIC_META_CHARS) || undefined;
  }
  if (typeof code === "string") {
    return sanitizeLspDiagnosticText(code, MAX_LSP_DIAGNOSTIC_META_CHARS) || undefined;
  }
  return undefined;
}

function normalizeDiagnosticSource(source: unknown): string | undefined {
  if (typeof source !== "string") return undefined;
  return sanitizeLspDiagnosticText(source, MAX_LSP_DIAGNOSTIC_META_CHARS) || undefined;
}

function normalizeOneBasedPosition(value: unknown): number {
  if (typeof value !== "number" || !Number.isFinite(value) || value < 0) return 1;
  return Math.floor(value) + 1;
}

function diagnosticMessageDigest(sanitizedMessage: string): string {
  return createHash("sha256").update(sanitizedMessage, "utf8").digest("hex");
}

function diagnosticLedgerKey(
  relativePath: string,
  line: number,
  column: number,
  code: string | undefined,
  source: string | undefined,
  messageDigest: string,
): string {
  return `${relativePath}\0${line}\0${column}\0${code ?? ""}\0${source ?? ""}\0${messageDigest}`;
}

/**
 * Normalize and sanitize one raw LSP diagnostic into a `SubagentLspFinding`.
 * Returns `undefined` if severity is not Error (1) or Warning (2), or if
 * `relativePath` is invalid.
 */
export function normalizeLspDiagnostic(
  relativePath: string,
  diagnostic: RawLspDiagnostic,
): SubagentLspFinding | undefined {
  const canonicalPath = canonicalLspRelativePath(relativePath);
  if (!canonicalPath) return undefined;
  const severity = mapLspDiagnosticSeverity(diagnostic.severity);
  if (!severity) return undefined;

  const safePath = sanitizeLspDiagnosticText(canonicalPath, MAX_LSP_RELATIVE_PATH_CHARS);
  if (!safePath) return undefined;

  const line = normalizeOneBasedPosition(diagnostic.range?.start?.line);
  const column = normalizeOneBasedPosition(diagnostic.range?.start?.character);
  const code = normalizeDiagnosticCode(diagnostic.code);
  const source = normalizeDiagnosticSource(diagnostic.source);
  const rawMessage = typeof diagnostic.message === "string" ? diagnostic.message : "";
  const message =
    sanitizeLspDiagnosticText(rawMessage, MAX_LSP_DIAGNOSTIC_MESSAGE_CHARS) || "[diagnostic]";
  const messageDigest = diagnosticMessageDigest(message);
  const key = diagnosticLedgerKey(safePath, line, column, code, source, messageDigest);

  return {
    relativePath: safePath,
    line,
    column,
    severity,
    ...(code ? { code } : {}),
    ...(source ? { source } : {}),
    message,
    key,
  };
}

/** Format one sanitized finding as a single concise line for parent / acceptance blockers. */
export function formatSubagentLspFindingLine(finding: SubagentLspFinding): string {
  const tag =
    finding.source && finding.code
      ? ` [${finding.source} ${finding.code}]`
      : finding.code
        ? ` [${finding.code}]`
        : finding.source
          ? ` [${finding.source}]`
          : "";
  return sanitizeLspDiagnosticText(
    `${finding.relativePath}:${finding.line}:${finding.column}${tag} ${finding.message}`,
    MAX_LSP_DIAGNOSTIC_MESSAGE_CHARS,
  );
}

export interface SubagentDiagnosticLedgerOptions {
  readonly maxPerFile?: number;
  readonly maxTotal?: number;
}

/**
 * Deduplicated, bounded, baseline-aware diagnostic ledger.
 *
 * Keyed by `(relativePath, line, column, code, source, messageDigest)`.
 * Pre-existing baseline diagnostics recorded before child edits are subtracted
 * so pre-existing repository errors never falsely reject unrelated child edits.
 */
export class SubagentDiagnosticLedger {
  private readonly maxPerFile: number;
  private readonly maxTotal: number;
  private readonly baselineKeys = new Set<string>();
  private readonly seenKeys = new Set<string>();
  private readonly countByFile = new Map<string, number>();
  private readonly findings: SubagentLspFinding[] = [];

  constructor(options: SubagentDiagnosticLedgerOptions = {}) {
    this.maxPerFile = Math.max(1, Math.floor(options.maxPerFile ?? MAX_LSP_DIAGNOSTICS_PER_FILE));
    this.maxTotal = Math.max(1, Math.floor(options.maxTotal ?? MAX_LSP_DIAGNOSTICS_TOTAL));
  }

  get baselineSize(): number {
    return this.baselineKeys.size;
  }

  /** Record pre-edit baseline diagnostics so matching post-edit diagnostics are excluded. */
  recordBaseline(relativePath: string, diagnostics: readonly RawLspDiagnostic[]): void {
    const canonicalPath = canonicalLspRelativePath(relativePath);
    if (!canonicalPath) return;
    for (const diagnostic of diagnostics) {
      if (this.baselineKeys.size >= MAX_LSP_BASELINE_KEYS) break;
      const finding = normalizeLspDiagnostic(canonicalPath, diagnostic);
      if (finding) {
        this.baselineKeys.add(finding.key);
      }
    }
  }

  /**
   * Record post-edit diagnostics for one file. Blockers (severity 1) are
   * prioritized ahead of concerns (severity 2) so warnings cannot crowd out
   * errors under the per-file or total caps.
   */
  recordPostEdit(relativePath: string, diagnostics: readonly RawLspDiagnostic[]): void {
    const canonicalPath = canonicalLspRelativePath(relativePath);
    if (!canonicalPath) return;
    const normalized: SubagentLspFinding[] = [];
    for (const diagnostic of diagnostics) {
      const finding = normalizeLspDiagnostic(canonicalPath, diagnostic);
      if (!finding) continue;
      if (this.baselineKeys.has(finding.key)) continue;
      if (this.seenKeys.has(finding.key)) continue;
      normalized.push(finding);
    }
    // Prioritize blockers ahead of concerns before applying per-file / total caps.
    normalized.sort((left, right) => {
      if (left.severity !== right.severity) {
        return left.severity === "blocker" ? -1 : 1;
      }
      if (left.line !== right.line) return left.line - right.line;
      if (left.column !== right.column) return left.column - right.column;
      return left.key.localeCompare(right.key);
    });

    for (const finding of normalized) {
      const fileCount = this.countByFile.get(finding.relativePath) ?? 0;
      if (fileCount >= this.maxPerFile) continue;
      if (this.seenKeys.has(finding.key)) continue;
      if (this.findings.length >= this.maxTotal) {
        // B3 polish: when the total cap is reached, a later file's "blocker"
        // may evict an existing lower-priority "concern" so warnings from early
        // files can never crowd out hard errors from later files.
        if (finding.severity !== "blocker") break;
        let evictIndex = -1;
        for (let idx = this.findings.length - 1; idx >= 0; idx -= 1) {
          if (this.findings[idx]!.severity === "concern") {
            evictIndex = idx;
            break;
          }
        }
        if (evictIndex < 0) break;
        const [evicted] = this.findings.splice(evictIndex, 1);
        if (evicted) {
          this.seenKeys.delete(evicted.key);
          const prevCount = this.countByFile.get(evicted.relativePath) ?? 0;
          if (prevCount <= 1) this.countByFile.delete(evicted.relativePath);
          else this.countByFile.set(evicted.relativePath, prevCount - 1);
        }
      }
      const refreshedFileCount = this.countByFile.get(finding.relativePath) ?? 0;
      if (refreshedFileCount >= this.maxPerFile) continue;
      this.seenKeys.add(finding.key);
      this.countByFile.set(finding.relativePath, refreshedFileCount + 1);
      this.findings.push(finding);
    }
  }

  getFindings(): readonly SubagentLspFinding[] {
    return [...this.findings].sort((left, right) => {
      if (left.severity !== right.severity) {
        return left.severity === "blocker" ? -1 : 1;
      }
      if (left.relativePath !== right.relativePath) {
        return left.relativePath.localeCompare(right.relativePath);
      }
      if (left.line !== right.line) return left.line - right.line;
      if (left.column !== right.column) return left.column - right.column;
      return left.key.localeCompare(right.key);
    });
  }

  getBlockers(): readonly SubagentLspFinding[] {
    return this.getFindings().filter((finding) => finding.severity === "blocker");
  }

  getConcerns(): readonly SubagentLspFinding[] {
    return this.getFindings().filter((finding) => finding.severity === "concern");
  }

  getBlockerLines(): readonly string[] {
    return this.getBlockers()
      .map((finding) => formatSubagentLspFindingLine(finding))
      .filter(Boolean);
  }
}
