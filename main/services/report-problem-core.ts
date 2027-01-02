// Core pure helpers for Aiden's `aiden_report_problem` tool.
//
// Electron-free so Desktop chats, Aiden Assistant, Bots, and `packages/cli`
// share one fixed-target, double-redacted problem-report pipeline.
//
// Invariants:
// - Target repository is permanently fixed to `sambitcreate/aiden-agent` on `github.com`.
// - Every free-text field passes through multi-pass redaction (CommandOutputRedactor +
//   redactText + user/workspace path scrubbing + email/private-IP scrubbing + control/bidi strip).
// - Pre-filled GitHub web URLs are strictly bounded well under `externalUrl()`'s 8,192-char cap.

import { homedir, release as osRelease } from "node:os";
import { CommandOutputRedactor } from "../shared/command-output-redaction.js";
import { isRecord } from "../shared/guards.js";
import { redactText } from "../shared/redaction.js";
import {
  hostPlatformCapabilities,
  type HostPlatformCapabilities,
} from "./host-platform-capabilities.js";

export const AIDEN_REPORT_PROBLEM_TOOL_NAME = "aiden_report_problem";
export const PROBLEM_REPORT_PROPOSAL_KIND = "system.report_problem" as const;

export const AIDEN_ISSUE_REPO_HOST = "github.com";
export const AIDEN_ISSUE_REPO_OWNER = "sambitcreate";
export const AIDEN_ISSUE_REPO_NAME = "aiden-agent";
export const AIDEN_ISSUE_REPO_SLUG = `${AIDEN_ISSUE_REPO_OWNER}/${AIDEN_ISSUE_REPO_NAME}`;
export const AIDEN_ISSUE_REST_PATH = `/repos/${AIDEN_ISSUE_REPO_OWNER}/${AIDEN_ISSUE_REPO_NAME}/issues`;
export const AIDEN_ISSUE_NEW_URL = `https://${AIDEN_ISSUE_REPO_HOST}/${AIDEN_ISSUE_REPO_SLUG}/issues/new`;
export const AIDEN_SECURITY_ADVISORY_URL = `https://${AIDEN_ISSUE_REPO_HOST}/${AIDEN_ISSUE_REPO_SLUG}/security/advisories/new`;
export const AIDEN_REPO_CLONE_URL = `https://${AIDEN_ISSUE_REPO_HOST}/${AIDEN_ISSUE_REPO_SLUG}.git`;
export const AIDEN_ISSUE_URL_PATTERN =
  /^https:\/\/github\.com\/sambitcreate\/aiden-agent\/issues\/\d+$/u;

export const MAX_PROBLEM_REPORT_TITLE_CHARS = 160;
export const MAX_PROBLEM_REPORT_SUMMARY_CHARS = 4_000;
export const MAX_PROBLEM_REPORT_BODY_CHARS = 16_000;
export const MAX_PREFILLED_GITHUB_URL_CHARS = 5_000;
const MAX_EXTERNAL_LINK_URL_CHARS = 8_192;
const MAX_RECENT_DIAGNOSTIC_ENTRIES = 8;

export const PROBLEM_REPORT_CATEGORIES = [
  "bug",
  "broken_tool",
  "missing_bundled_file",
  "missing_feature",
  "performance",
  "other",
] as const;
export type ProblemReportCategory = (typeof PROBLEM_REPORT_CATEGORIES)[number];

export const PROBLEM_REPORT_SEVERITIES = ["low", "medium", "high", "critical"] as const;
export type ProblemReportSeverity = (typeof PROBLEM_REPORT_SEVERITIES)[number];

export const PROBLEM_REPORT_ACTIONS = [
  "file_issue",
  "file_and_fix",
  "open_browser",
  "open_browser_and_fix",
] as const;
export type ProblemReportAction = (typeof PROBLEM_REPORT_ACTIONS)[number];

export type ProblemReportSurface =
  | "desktop-chat"
  | "desktop-assistant"
  | "desktop-bot"
  | "cli-run"
  | "cli-serve"
  | "cli-bot";

export interface ProblemReportDiagnosticEntry {
  at: string;
  level: string;
  area: string;
  event: string;
  outcome?: string;
  code?: string;
  fields?: Readonly<Record<string, string | number | boolean | null>>;
}

export interface ProblemReportEnvironmentSnapshot {
  appVersion: string;
  buildMode: "development" | "production";
  surface: ProblemReportSurface;
  platform: NodeJS.Platform;
  osRelease: string;
  arch: string;
  nodeVersion: string;
  electronVersion: string | null;
  chromeVersion: string | null;
  capabilities: HostPlatformCapabilities;
  providerId?: string;
  modelId?: string;
  recentDiagnostics?: readonly ProblemReportDiagnosticEntry[];
}

export interface ProblemReportDraftInput {
  title: string;
  category: ProblemReportCategory;
  severity?: ProblemReportSeverity;
  summary: string;
  stepsToReproduce?: string;
  expectedBehavior?: string;
  actualBehavior?: string;
  affectedToolOrFeature?: string;
  errorExcerpt?: string;
}

export interface RedactedProblemReport {
  title: string;
  category: ProblemReportCategory;
  severity: ProblemReportSeverity;
  summary: string;
  body: string;
  labels: string[];
  diagnosticsSummary: string;
  diagnosticsBlock: string;
  affectedToolOrFeature?: string;
  fallbackUrl: string;
  fallbackUrlTruncated: boolean;
}

export interface ProblemReportProposalPayload {
  action: ProblemReportAction;
  title: string;
  category: ProblemReportCategory;
  severity: ProblemReportSeverity;
  summary: string;
  body: string;
  labels: string[];
  diagnosticsSummary: string;
  affectedToolOrFeature?: string;
}

export interface SanitizeProblemReportOptions {
  homeDir?: string;
  workspacePath?: string;
  extraRedactPaths?: readonly string[];
  maxLength?: number;
}

const CATEGORY_SET: ReadonlySet<string> = new Set(PROBLEM_REPORT_CATEGORIES);
const SEVERITY_SET: ReadonlySet<string> = new Set(PROBLEM_REPORT_SEVERITIES);
const ACTION_SET: ReadonlySet<string> = new Set(PROBLEM_REPORT_ACTIONS);
const ALLOWED_LABELS: ReadonlySet<string> = new Set(["bug", "enhancement"]);

/* eslint-disable no-control-regex -- intentionally stripping ANSI escapes, unsafe control, and bidi override chars */
const ANSI_OSC_SEQUENCE = /\u001b\][^\u0007\u001b]*(?:\u0007|\u001b\\)/gu;
const ANSI_CSI_SEQUENCE = /(?:\u001b\[|\u009b)[0-9;?]*[ -/]*[@-~]/gu;
const UNSAFE_CONTROL_AND_BIDI =
  /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\u200e\u200f\u202a-\u202e\u2066-\u2069\u061c]/gu;
/* eslint-enable no-control-regex */

const MACOS_USER_HOME_SPACED_PATH =
  /(?<![A-Za-z0-9_])\/Users\/[^/\s"'`<>),;:]{1,32}(?: +[^/\s"'`<>),;:]{1,32}){1,3}(?=\/)/giu;
const MACOS_USER_HOME_PATH = /(?<![A-Za-z0-9_])\/Users\/[^/\s"'`<>),;:]+/giu;
const LINUX_USER_HOME_PATH = /(?<![A-Za-z0-9_])\/home\/[^/\s"'`<>),;:]+/giu;
const WINDOWS_USER_HOME_SPACED_PATH =
  /(?<![A-Za-z0-9_])[A-Za-z]:(\\{1,4}|\/)Users\1[^\\/\s"'`<>),;:]{1,32}(?: +[^\\/\s"'`<>),;:]{1,32}){1,3}(?=\1)/giu;
const WINDOWS_USER_HOME_PATH = /(?<![A-Za-z0-9_])[A-Za-z]:(\\{1,4}|\/)Users\1[^\\/\s"'`<>),;:]+/giu;
const MACOS_PRIVATE_TMP_PATH = /(?<![A-Za-z0-9_])\/private\/var\/folders\/[^\s"'`<>),;:]+/giu;
const URL_ENCODED_MACOS_USER_PATH = /%2FUsers%2F(?:(?!%2F)[^/&\s"'`<>),;:]){1,120}/giu;
const URL_ENCODED_LINUX_USER_PATH = /%2Fhome%2F(?:(?!%2F)[^/&\s"'`<>),;:]){1,120}/giu;
const URL_ENCODED_WINDOWS_USER_PATH =
  /(?<![A-Za-z0-9_])[A-Za-z]%3A(%5C|%2F)Users\1(?:(?!%5C|%2F)[^\\/\s&"'`<>),;:]){1,120}/giu;
const URL_ENCODED_MACOS_PRIVATE_TMP_PATH = /%2Fprivate%2Fvar%2Ffolders%2F[^&\s"'`<>),;:]+/giu;
const EMAIL_PATTERN = /\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b/gu;
const PRIVATE_OR_TAILSCALE_IPV4 =
  /(?<![\d.])(?:10(?:\.\d{1,3}){3}|172\.(?:1[6-9]|2\d|3[01])(?:\.\d{1,3}){2}|192\.168(?:\.\d{1,3}){2}|100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7])(?:\.\d{1,3}){2})(?![\d.])/gu;
const IPV6_PRIVATE_CORE =
  "(?:fe[89ab][0-9a-f]|f[cd][0-9a-f]{2}):[0-9a-f:]*:[0-9a-f:]*(?:\\.[0-9]{1,3}){0,3}(?:%(?:25)?[A-Za-z0-9_.-]+)?";
const PRIVATE_OR_LINK_LOCAL_IPV6 = new RegExp(
  `\\[${IPV6_PRIVATE_CORE}\\]|(?<![0-9A-Fa-f:])${IPV6_PRIVATE_CORE}(?![0-9A-Fa-f:])`,
  "giu",
);
const LOCAL_OR_INTERNAL_HOST =
  /(?<![A-Za-z0-9_.-])(?:[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?\.)+(?:local|internal)(?![A-Za-z0-9_-]|\.[A-Za-z0-9])/giu;

/**
 * Slices `text` to at most `maxCodeUnits` UTF-16 code units without ever
 * splitting a surrogate pair (backing up 1 code unit if the cut lands on a
 * leading high surrogate `0xD800..0xDBFF`).
 */
export function sliceCodePoints(text: string, maxCodeUnits: number): string {
  const limit = Math.max(0, Math.floor(maxCodeUnits));
  if (limit === 0) return "";
  if (text.length <= limit) return text;
  let end = limit;
  const lastCode = text.charCodeAt(end - 1);
  if (lastCode >= 0xd800 && lastCode <= 0xdbff) {
    end -= 1;
  }
  return text.slice(0, end);
}

export function isProblemReportCategory(value: unknown): value is ProblemReportCategory {
  return typeof value === "string" && CATEGORY_SET.has(value);
}

export function isProblemReportSeverity(value: unknown): value is ProblemReportSeverity {
  return typeof value === "string" && SEVERITY_SET.has(value);
}

export function isProblemReportAction(value: unknown): value is ProblemReportAction {
  return typeof value === "string" && ACTION_SET.has(value);
}

export function categoryLabel(category: ProblemReportCategory): string {
  switch (category) {
    case "bug":
      return "Bug";
    case "broken_tool":
      return "Broken built-in tool";
    case "missing_bundled_file":
      return "Missing bundled file";
    case "missing_feature":
      return "Missing feature";
    case "performance":
      return "Performance";
    case "other":
      return "Other";
  }
}

export function labelsForProblemCategory(category: ProblemReportCategory): string[] {
  switch (category) {
    case "bug":
    case "broken_tool":
    case "missing_bundled_file":
    case "performance":
      return ["bug"];
    case "missing_feature":
      return ["enhancement"];
    case "other":
      return [];
  }
}

function escapeRegExp(literal: string): string {
  return literal.replace(/[.*+?^${}()|[\]\\]/gu, "\\$&");
}

function safeEncodeURIComponent(value: string): string | undefined {
  try {
    return encodeURIComponent(value);
  } catch {
    return undefined;
  }
}

function replacePathPrefix(text: string, prefix: string | undefined, replacement: string): string {
  const trimmed = prefix?.trim().replace(/[\\/]+$/u, "");
  if (!trimmed || trimmed.length < 3) return text;
  const forward = trimmed.replace(/\\/gu, "/");
  const backward = trimmed.replace(/\//gu, "\\");
  const variants = new Set<string>([trimmed, forward, backward]);
  if (backward.includes("\\")) {
    variants.add(backward.replace(/\\/gu, "\\\\"));
  }
  const encodedForward = safeEncodeURIComponent(forward);
  if (encodedForward && encodedForward !== forward) variants.add(encodedForward);
  const encodedBackward = safeEncodeURIComponent(backward);
  if (encodedBackward && encodedBackward !== backward) variants.add(encodedBackward);
  const encodedSegments = forward
    .split("/")
    .map((segment) => safeEncodeURIComponent(segment) ?? segment)
    .join("/");
  if (encodedSegments !== forward) variants.add(encodedSegments);

  const PATH_PREFIX_BOUNDARY = "(?!(?:(?!%2F|%5C)%[0-9A-Fa-f]{2}|[A-Za-z0-9_.-]))";

  let out = text;
  for (const variant of [...variants].sort((a, b) => b.length - a.length)) {
    const pattern = new RegExp(`${escapeRegExp(variant)}${PATH_PREFIX_BOUNDARY}`, "giu");
    out = out.replace(pattern, () => replacement);
  }
  return out;
}

/**
 * Multi-pass privacy & secret scrubber for problem report fields.
 *
 * Layers `CommandOutputRedactor.redactText` (prefixed env assignments like
 * `OPENAI_API_KEY=...`, PEM & PuTTY private keys) AND `redactText` (registered
 * runtime secrets, Bearer/Basic auth, vendor tokens, URL credentials), then
 * scrubs user home/workspace/extra paths, emails, private/Tailscale IPv4 & IPv6
 * addresses, `.local`/`.internal` hostnames, and ANSI/control/bidi sequences.
 */
export function sanitizeProblemReportText(
  input: string,
  options: SanitizeProblemReportOptions = {},
): string {
  if (!input) return "";
  let out = input
    .replace(/\r\n?/gu, "\n")
    .replace(ANSI_OSC_SEQUENCE, "")
    .replace(ANSI_CSI_SEQUENCE, "")
    .replace(UNSAFE_CONTROL_AND_BIDI, "");

  // Pass 1: streaming command-output redactor catches prefixed env secrets and PEM/PuTTY blocks.
  out = CommandOutputRedactor.redactText(out);

  // Pass 2: unified secret redactor catches registered runtime secrets, OAuth/vendor tokens, and URLs.
  out = redactText(out, {
    placeholder: "[REDACTED]",
    urlPlaceholder: "[REDACTED]",
    redactUrls: true,
    includeRegisteredSecrets: true,
  });

  // Pass 3: scrub exact workspace path and extra paths first (may live inside homeDir),
  // then spaced OS user homes (so `homeDir: /Users/alice` never partially eats `/Users/Alice Smith/...`),
  // then exact homeDir.
  out = replacePathPrefix(out, options.workspacePath, "<workspace>");
  if (options.extraRedactPaths && options.extraRedactPaths.length > 0) {
    const sortedExtra = [...options.extraRedactPaths]
      .filter((p): p is string => typeof p === "string" && p.trim().length >= 3)
      .sort((a, b) => b.length - a.length);
    for (const extraPath of sortedExtra) {
      out = replacePathPrefix(out, extraPath, "<redacted-path>");
    }
  }
  out = out.replace(MACOS_USER_HOME_SPACED_PATH, "/Users/<redacted>");
  out = out.replace(
    WINDOWS_USER_HOME_SPACED_PATH,
    (_match, sep: string) => `C:${sep}Users${sep}<redacted>`,
  );
  out = replacePathPrefix(out, options.homeDir, "~");

  // Pass 4: scrub generic OS user home paths (including JSON-escaped Windows, URL-encoded) and macOS temp paths.
  out = out.replace(MACOS_PRIVATE_TMP_PATH, "/private/var/folders/<redacted>");
  out = out.replace(URL_ENCODED_MACOS_PRIVATE_TMP_PATH, "%2Fprivate%2Fvar%2Ffolders%2F<redacted>");
  out = out.replace(MACOS_USER_HOME_PATH, "/Users/<redacted>");
  out = out.replace(LINUX_USER_HOME_PATH, "/home/<redacted>");
  out = out.replace(
    WINDOWS_USER_HOME_PATH,
    (_match, sep: string) => `C:${sep}Users${sep}<redacted>`,
  );
  out = out.replace(URL_ENCODED_MACOS_USER_PATH, "%2FUsers%2F<redacted>");
  out = out.replace(URL_ENCODED_LINUX_USER_PATH, "%2Fhome%2F<redacted>");
  out = out.replace(
    URL_ENCODED_WINDOWS_USER_PATH,
    (_match, sep: string) => `C%3A${sep}Users${sep}<redacted>`,
  );

  // Pass 5: scrub emails, private/Tailscale IPv4 & IPv6 addresses, and mDNS/internal hostnames.
  out = out.replace(EMAIL_PATTERN, "[REDACTED EMAIL]");
  out = out.replace(PRIVATE_OR_TAILSCALE_IPV4, "[REDACTED IP]");
  out = out.replace(PRIVATE_OR_LINK_LOCAL_IPV6, "[REDACTED IP]");
  out = out.replace(LOCAL_OR_INTERNAL_HOST, "[REDACTED HOST]");

  out = out.trim();
  if (options.maxLength !== undefined && out.length > options.maxLength) {
    out = sliceCodePoints(out, options.maxLength).trimEnd();
  }
  return out;
}

export function sanitizeProblemReportSingleLine(
  input: string,
  options: SanitizeProblemReportOptions = {},
): string {
  const maxLength = options.maxLength ?? MAX_PROBLEM_REPORT_TITLE_CHARS;
  return sliceCodePoints(
    sanitizeProblemReportText(input, { ...options, maxLength: undefined })
      .replace(/\s+/gu, " ")
      .trim(),
    maxLength,
  ).trimEnd();
}

function safeToken(value: string | undefined, maxLength = 80): string | undefined {
  if (!value) return undefined;
  const cleaned = sanitizeProblemReportSingleLine(value, { maxLength });
  return cleaned || undefined;
}

export function buildProblemReportEnvironment(options: {
  appVersion: string;
  buildMode: "development" | "production";
  surface: ProblemReportSurface;
  platform?: NodeJS.Platform;
  osRelease?: string;
  arch?: string;
  nodeVersion?: string;
  electronVersion?: string | null;
  chromeVersion?: string | null;
  providerId?: string;
  modelId?: string;
  recentDiagnostics?: readonly ProblemReportDiagnosticEntry[];
  homeDir?: string;
  workspacePath?: string;
  extraRedactPaths?: readonly string[];
}): ProblemReportEnvironmentSnapshot {
  const platform = options.platform ?? process.platform;
  const arch = options.arch ?? process.arch;
  const sanitizeOpts: SanitizeProblemReportOptions = {
    homeDir: options.homeDir,
    workspacePath: options.workspacePath,
    extraRedactPaths: options.extraRedactPaths,
  };
  const recentDiagnostics = options.recentDiagnostics
    ?.slice(-MAX_RECENT_DIAGNOSTIC_ENTRIES)
    .map((entry) => ({
      at: sanitizeProblemReportSingleLine(entry.at, { ...sanitizeOpts, maxLength: 40 }),
      level: sanitizeProblemReportSingleLine(entry.level, { ...sanitizeOpts, maxLength: 16 }),
      area: sanitizeProblemReportSingleLine(entry.area, { ...sanitizeOpts, maxLength: 32 }),
      event: sanitizeProblemReportSingleLine(entry.event, { ...sanitizeOpts, maxLength: 64 }),
      ...(entry.outcome
        ? {
            outcome: sanitizeProblemReportSingleLine(entry.outcome, {
              ...sanitizeOpts,
              maxLength: 32,
            }),
          }
        : {}),
      ...(entry.code
        ? { code: sanitizeProblemReportSingleLine(entry.code, { ...sanitizeOpts, maxLength: 48 }) }
        : {}),
      ...(entry.fields ? { fields: sanitizeDiagnosticFieldMap(entry.fields, sanitizeOpts) } : {}),
    }));

  return {
    appVersion: safeToken(options.appVersion, 48) ?? "unknown",
    buildMode: options.buildMode,
    surface: options.surface,
    platform,
    osRelease: safeToken(options.osRelease ?? safeOsRelease(), 64) ?? "unknown",
    arch: safeToken(arch, 32) ?? "unknown",
    nodeVersion: safeToken(options.nodeVersion ?? process.version, 32) ?? "unknown",
    electronVersion:
      options.electronVersion !== undefined
        ? (safeToken(options.electronVersion ?? undefined, 32) ?? null)
        : (safeToken(process.versions.electron, 32) ?? null),
    chromeVersion:
      options.chromeVersion !== undefined
        ? (safeToken(options.chromeVersion ?? undefined, 32) ?? null)
        : (safeToken(process.versions.chrome, 32) ?? null),
    capabilities: hostPlatformCapabilities(platform, arch),
    ...(safeToken(options.providerId, 64) ? { providerId: safeToken(options.providerId, 64) } : {}),
    ...(safeToken(options.modelId, 120) ? { modelId: safeToken(options.modelId, 120) } : {}),
    ...(recentDiagnostics && recentDiagnostics.length > 0 ? { recentDiagnostics } : {}),
  };
}

function safeOsRelease(): string {
  try {
    return osRelease();
  } catch {
    return "unknown";
  }
}

function sanitizeDiagnosticFieldMap(
  fields: Readonly<Record<string, string | number | boolean | null>>,
  sanitizeOpts: SanitizeProblemReportOptions,
): Record<string, string | number | boolean | null> {
  const out: Record<string, string | number | boolean | null> = {};
  for (const [key, value] of Object.entries(fields)) {
    const safeKey = sanitizeProblemReportSingleLine(key, { maxLength: 48 });
    if (!safeKey) continue;
    if (typeof value === "string") {
      out[safeKey] = sanitizeProblemReportSingleLine(value, { ...sanitizeOpts, maxLength: 160 });
    } else if (typeof value === "number" || typeof value === "boolean" || value === null) {
      out[safeKey] = value;
    }
  }
  return out;
}

export function formatDiagnosticsSummary(env: ProblemReportEnvironmentSnapshot): string {
  const parts = [
    `Aiden ${env.appVersion} (${env.buildMode})`,
    `surface=${env.surface}`,
    `${env.platform}/${env.arch}`,
    `node=${env.nodeVersion}`,
  ];
  if (env.electronVersion) parts.push(`electron=${env.electronVersion}`);
  return parts.join(" · ");
}

export function formatDiagnosticsBlock(env: ProblemReportEnvironmentSnapshot): string {
  const lines = [
    `appVersion: ${env.appVersion}`,
    `buildMode: ${env.buildMode}`,
    `surface: ${env.surface}`,
    `platform: ${env.platform} (${env.osRelease})`,
    `arch: ${env.arch}`,
    `node: ${env.nodeVersion}`,
    `electron: ${env.electronVersion ?? "none"}`,
    `chrome: ${env.chromeVersion ?? "none"}`,
  ];
  if (env.providerId) lines.push(`provider: ${env.providerId}`);
  if (env.modelId) lines.push(`model: ${env.modelId}`);
  const enabledCaps = Object.entries(env.capabilities)
    .filter(([key, val]) => key !== "platform" && val === true)
    .map(([key]) => key);
  lines.push(`capabilities: ${enabledCaps.length > 0 ? enabledCaps.join(", ") : "none"}`);
  if (env.recentDiagnostics && env.recentDiagnostics.length > 0) {
    lines.push("recentDiagnostics:");
    for (const entry of env.recentDiagnostics) {
      const meta = [entry.level, entry.area, entry.event, entry.outcome, entry.code]
        .filter(Boolean)
        .join(" ");
      const fields =
        entry.fields && Object.keys(entry.fields).length > 0
          ? ` ${JSON.stringify(entry.fields)}`
          : "";
      lines.push(`  - [${entry.at}] ${meta}${fields}`);
    }
  }
  return lines.join("\n");
}

function escapeCodeFence(text: string): string {
  return text.replace(/```/gu, "`\u200b``");
}

export function formatProblemReportDraft(
  input: ProblemReportDraftInput,
  env: ProblemReportEnvironmentSnapshot,
  sanitizeOpts: SanitizeProblemReportOptions = {},
): RedactedProblemReport {
  const effectiveOpts: SanitizeProblemReportOptions = {
    homeDir: sanitizeOpts.homeDir ?? safeDefaultHomeDir(),
    workspacePath: sanitizeOpts.workspacePath,
    extraRedactPaths: sanitizeOpts.extraRedactPaths,
  };
  const title = sanitizeProblemReportSingleLine(input.title, {
    ...effectiveOpts,
    maxLength: MAX_PROBLEM_REPORT_TITLE_CHARS,
  });
  if (title.length < 5) {
    throw new Error("Provide a descriptive problem title (at least 5 characters after redaction).");
  }
  const summary = sanitizeProblemReportText(input.summary, {
    ...effectiveOpts,
    maxLength: MAX_PROBLEM_REPORT_SUMMARY_CHARS,
  });
  if (summary.length < 10) {
    throw new Error("Provide a clear problem summary (at least 10 characters after redaction).");
  }

  const category: ProblemReportCategory = isProblemReportCategory(input.category)
    ? input.category
    : "other";
  const severity: ProblemReportSeverity = isProblemReportSeverity(input.severity)
    ? input.severity
    : "medium";
  const labels = labelsForProblemCategory(category);
  const affectedToolOrFeature = input.affectedToolOrFeature
    ? sanitizeProblemReportSingleLine(input.affectedToolOrFeature, {
        ...effectiveOpts,
        maxLength: 120,
      }) || undefined
    : undefined;
  const steps = input.stepsToReproduce
    ? sanitizeProblemReportText(input.stepsToReproduce, { ...effectiveOpts, maxLength: 3_000 })
    : undefined;
  const expected = input.expectedBehavior
    ? sanitizeProblemReportText(input.expectedBehavior, { ...effectiveOpts, maxLength: 2_000 })
    : undefined;
  const actual = input.actualBehavior
    ? sanitizeProblemReportText(input.actualBehavior, { ...effectiveOpts, maxLength: 2_000 })
    : undefined;
  const errorExcerpt = input.errorExcerpt
    ? sanitizeProblemReportText(input.errorExcerpt, { ...effectiveOpts, maxLength: 2_000 })
    : undefined;

  const diagnosticsSummary = formatDiagnosticsSummary(env);
  const diagnosticsBlock = sanitizeProblemReportText(formatDiagnosticsBlock(env), {
    ...effectiveOpts,
    maxLength: 3_500,
  });

  const sections: string[] = [
    "## Summary",
    summary,
    "",
    "## Metadata",
    `- **Category**: ${categoryLabel(category)} (\`${category}\`)`,
    `- **Severity**: \`${severity}\``,
    `- **Surface**: \`${env.surface}\``,
    ...(affectedToolOrFeature
      ? [`- **Affected tool / feature**: \`${affectedToolOrFeature}\``]
      : []),
  ];

  if (steps) {
    sections.push("", "## Steps to Reproduce", steps);
  }
  if (expected) {
    sections.push("", "## Expected Behavior", expected);
  }
  if (actual) {
    sections.push("", "## Actual Behavior", actual);
  }
  if (errorExcerpt) {
    sections.push(
      "",
      "## Error Excerpt (Redacted)",
      "```text",
      escapeCodeFence(errorExcerpt),
      "```",
    );
  }
  sections.push(
    "",
    "## Environment & Diagnostics",
    "```text",
    escapeCodeFence(diagnosticsBlock),
    "```",
    "",
    "_Drafted with Aiden Agent · Redacted before review_",
  );

  const body = sanitizeProblemReportText(sections.join("\n"), {
    ...effectiveOpts,
    maxLength: MAX_PROBLEM_REPORT_BODY_CHARS,
  });

  const fallback = buildPrefilledGitHubIssueUrl({ title, body, labels });

  return {
    title,
    category,
    severity,
    summary,
    body,
    labels,
    diagnosticsSummary,
    diagnosticsBlock,
    ...(affectedToolOrFeature ? { affectedToolOrFeature } : {}),
    fallbackUrl: fallback.url,
    fallbackUrlTruncated: fallback.truncated,
  };
}

function safeDefaultHomeDir(): string | undefined {
  try {
    return homedir();
  } catch {
    return undefined;
  }
}

const URL_TRUNCATION_NOTICE =
  "\n\n---\n_[Report truncated to fit browser URL length limit — copy the full redacted report from Aiden if needed.]_";

/**
 * Builds a bounded pre-filled `https://github.com/sambitcreate/aiden-agent/issues/new?...` URL.
 * Strictly capped below `externalUrl()`'s 8,192-char limit with a visible truncation notice
 * and surrogate-safe UTF-16 code-point truncation.
 */
export function buildPrefilledGitHubIssueUrl(
  input: {
    title: string;
    body: string;
    labels?: readonly string[];
  },
  maxUrlChars = MAX_PREFILLED_GITHUB_URL_CHARS,
): { url: string; truncated: boolean } {
  const safeLimit = Math.max(512, Math.min(maxUrlChars, MAX_EXTERNAL_LINK_URL_CHARS - 256));
  const safeTitle = sanitizeProblemReportSingleLine(input.title, {
    maxLength: MAX_PROBLEM_REPORT_TITLE_CHARS,
  });
  const safeLabels = (input.labels ?? []).filter((label) => ALLOWED_LABELS.has(label));
  const fullBody = sanitizeProblemReportText(input.body, {
    maxLength: MAX_PROBLEM_REPORT_BODY_CHARS,
  });

  const buildUrl = (titleText: string, bodyText: string, includeLabels = true): string => {
    const params = new URLSearchParams();
    params.set("title", titleText);
    params.set("body", bodyText);
    if (includeLabels && safeLabels.length > 0) params.set("labels", safeLabels.join(","));
    return `${AIDEN_ISSUE_NEW_URL}?${params.toString()}`;
  };

  const fullUrl = buildUrl(safeTitle, fullBody);
  if (fullUrl.length <= safeLimit) {
    return { url: fullUrl, truncated: false };
  }

  const makeTruncatedBody = (len: number): string => {
    const prefix = sliceCodePoints(fullBody, len).trimEnd();
    return prefix.length > 0
      ? `${prefix}${URL_TRUNCATION_NOTICE}`
      : URL_TRUNCATION_NOTICE.trimStart();
  };

  // Normal truncation path: binary-search the longest surrogate-safe body prefix + notice.
  if (buildUrl(safeTitle, makeTruncatedBody(0)).length <= safeLimit) {
    let lo = 0;
    let hi = fullBody.length;
    while (lo < hi) {
      const mid = Math.ceil((lo + hi) / 2);
      if (buildUrl(safeTitle, makeTruncatedBody(mid)).length <= safeLimit) {
        lo = mid;
      } else {
        hi = mid - 1;
      }
    }
    return { url: buildUrl(safeTitle, makeTruncatedBody(lo)), truncated: true };
  }

  // Extreme edge case (e.g. emoji-heavy title with tiny maxUrlChars): shorten title via
  // binary search with sliceCodePoints while retaining URL_TRUNCATION_NOTICE when it fits.
  const noticeOnly = makeTruncatedBody(0);
  if (buildUrl("", noticeOnly, true).length <= safeLimit) {
    let lo = 0;
    let hi = safeTitle.length;
    while (lo < hi) {
      const mid = Math.ceil((lo + hi) / 2);
      const candidateTitle = sliceCodePoints(safeTitle, mid).trimEnd();
      if (buildUrl(candidateTitle, noticeOnly, true).length <= safeLimit) {
        lo = mid;
      } else {
        hi = mid - 1;
      }
    }
    return {
      url: buildUrl(sliceCodePoints(safeTitle, lo).trimEnd(), noticeOnly, true),
      truncated: true,
    };
  }

  // Airtight fallback floor: omit body/labels and binary-search safeTitle so url.length <= safeLimit always holds.
  const buildMinimalTitleUrl = (titleText: string): string => {
    const params = new URLSearchParams();
    params.set("title", titleText);
    return `${AIDEN_ISSUE_NEW_URL}?${params.toString()}`;
  };
  let lo = 0;
  let hi = safeTitle.length;
  while (lo < hi) {
    const mid = Math.ceil((lo + hi) / 2);
    const candidateTitle = sliceCodePoints(safeTitle, mid).trimEnd();
    if (buildMinimalTitleUrl(candidateTitle).length <= safeLimit) {
      lo = mid;
    } else {
      hi = mid - 1;
    }
  }
  return {
    url: buildMinimalTitleUrl(sliceCodePoints(safeTitle, lo).trimEnd()),
    truncated: true,
  };
}

export function validateFiledAidenIssueUrl(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  return AIDEN_ISSUE_URL_PATTERN.test(trimmed) ? trimmed : null;
}

/**
 * Validates that a URL points strictly to a filed issue or pre-filled new-issue form on
 * `https://github.com/sambitcreate/aiden-agent`, with no credentials and bounded length.
 */
export function validateAidenGitHubUrl(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  if (!trimmed || trimmed.length > MAX_EXTERNAL_LINK_URL_CHARS) return null;
  if (AIDEN_ISSUE_URL_PATTERN.test(trimmed)) return trimmed;
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return null;
  }
  if (
    parsed.protocol !== "https:" ||
    parsed.hostname !== AIDEN_ISSUE_REPO_HOST ||
    parsed.username ||
    parsed.password ||
    parsed.pathname !== `/${AIDEN_ISSUE_REPO_SLUG}/issues/new`
  ) {
    return null;
  }
  return parsed.href;
}

/** Safe single-line `gh issue create` hint for headless CLI output. */
export function buildGhIssueCreateHint(input: {
  title: string;
  labels?: readonly string[];
}): string {
  const safeTitle = sanitizeProblemReportSingleLine(input.title, {
    maxLength: MAX_PROBLEM_REPORT_TITLE_CHARS,
  }).replace(/'/gu, `'\\''`);
  const safeLabels = (input.labels ?? []).filter((label) => ALLOWED_LABELS.has(label));
  const labelFlags = safeLabels.map((label) => ` --label ${label}`).join("");
  return `gh issue create --repo ${AIDEN_ISSUE_REPO_SLUG} --title '${safeTitle}'${labelFlags} --body-file './report.md'`;
}

/**
 * Re-validates and re-sanitizes a persisted `system.report_problem` proposal payload
 * inside the commit handler (defense-in-depth double redaction + fixed allowlists).
 */
export function parseProblemReportProposalPayload(
  raw: unknown,
  sanitizeOpts: SanitizeProblemReportOptions = {},
): ProblemReportProposalPayload {
  if (!isRecord(raw)) {
    throw new Error("Invalid problem report proposal payload.");
  }
  const effectiveOpts: SanitizeProblemReportOptions = {
    homeDir: sanitizeOpts.homeDir ?? safeDefaultHomeDir(),
    workspacePath: sanitizeOpts.workspacePath,
    extraRedactPaths: sanitizeOpts.extraRedactPaths,
  };
  if (!isProblemReportAction(raw.action)) {
    throw new Error("Invalid problem report action.");
  }
  if (typeof raw.title !== "string" || typeof raw.body !== "string") {
    throw new Error("Problem report proposal is missing title or body.");
  }
  const category: ProblemReportCategory = isProblemReportCategory(raw.category)
    ? raw.category
    : "other";
  const severity: ProblemReportSeverity = isProblemReportSeverity(raw.severity)
    ? raw.severity
    : "medium";
  const title = sanitizeProblemReportSingleLine(raw.title, {
    ...effectiveOpts,
    maxLength: MAX_PROBLEM_REPORT_TITLE_CHARS,
  });
  const body = sanitizeProblemReportText(raw.body, {
    ...effectiveOpts,
    maxLength: MAX_PROBLEM_REPORT_BODY_CHARS,
  });
  const summary =
    typeof raw.summary === "string"
      ? sanitizeProblemReportText(raw.summary, {
          ...effectiveOpts,
          maxLength: MAX_PROBLEM_REPORT_SUMMARY_CHARS,
        })
      : title;
  const diagnosticsSummary =
    typeof raw.diagnosticsSummary === "string"
      ? sanitizeProblemReportSingleLine(raw.diagnosticsSummary, {
          ...effectiveOpts,
          maxLength: 300,
        })
      : "";
  const affectedToolOrFeature =
    typeof raw.affectedToolOrFeature === "string"
      ? sanitizeProblemReportSingleLine(raw.affectedToolOrFeature, {
          ...effectiveOpts,
          maxLength: 120,
        }) || undefined
      : undefined;

  if (title.length < 5 || body.length < 10) {
    throw new Error("Problem report title or body is empty after redaction.");
  }

  // Always derive labels strictly from the allowlisted category — never trust raw payload labels.
  const labels = labelsForProblemCategory(category);

  return {
    action: raw.action,
    title,
    category,
    severity,
    summary,
    body,
    labels,
    diagnosticsSummary,
    ...(affectedToolOrFeature ? { affectedToolOrFeature } : {}),
  };
}
