// Shared types and pure security helpers for host-owned 1-click App Proposal cards.
//
// Borrowed patterns:
// - Digest-pinned approvals & scope narrowing (bb `proposal.ts`)
// - URL credential-smuggling detection (bb `findCredentials`)
// - Two-phase zero-leak secret fields & secret scrubbing (bb `SecretCard`, T3 `SecretRequestCard`, OpenCode `env-secret.ts`)

const REMOTE_APP_PROPOSAL_KIND_LIST = [
  "mcp.save",
  "mcp.remove",
  "mcp.enable",
  "provider.save",
  "provider.remove",
  "provider.settings",
  "workspace.add",
  "workspace.remove",
  "workspace.worktree_create",
  "workspace.worktree_remove",
  "workspace.toggle_mcp",
  "bot.create",
  "bot.mcp_grant",
  "skill.propose",
  "agent.propose",
  "hook.propose",
  "system.spending",
  "system.shortcut",
  "system.web_search",
  "system.update_restart",
] as const;

export const PROBLEM_REPORT_PROPOSAL_KIND = "system.report_problem" as const;

export const PROBLEM_REPORT_REPO_CLONE_URL =
  "https://github.com/sambitcreate/aiden-agent.git" as const;

export const APP_PROPOSAL_KINDS = [
  ...REMOTE_APP_PROPOSAL_KIND_LIST,
  PROBLEM_REPORT_PROPOSAL_KIND,
] as const;

export type AppProposalKind = (typeof APP_PROPOSAL_KINDS)[number];

/** Revision 75 proposal kinds supported on the paired mobile Remote API wire contract. */
export const REMOTE_APP_PROPOSAL_KINDS: ReadonlySet<AppProposalKind> = new Set<AppProposalKind>(
  REMOTE_APP_PROPOSAL_KIND_LIST,
);

export type AppProposalStatus = "pending" | "approved" | "declined" | "cancelled" | "failed";

export interface AppProposalSecretField {
  /** Machine key passed to the commit handler (never persisted or echoed back to the model). */
  key: string;
  label: string;
  description?: string;
  required?: boolean;
  placeholder?: string;
}

export interface AppProposalScopeOption {
  id: string;
  label: string;
  description?: string;
  /** Precomputed SHA-256 digest for approving this specific narrowed scope. */
  digest: string;
}

export interface AppProposalDetailRow {
  label: string;
  value: string;
  monospace?: boolean;
  /** Render full multi-line content in a scrollable block instead of single-line truncation. */
  multiline?: boolean;
  /** Desktop-only: render as a collapsed-by-default disclosure toggle (stripped on Remote API). */
  collapsible?: boolean;
}

export interface AppProposalExternalLink {
  label: string;
  url: string;
}

export interface AppProposalWorkspaceHandoff {
  label: string;
  initialText: string;
  workspaceId?: string;
  /** Optional HTTPS Git clone URL to pre-fill when `workspaceId` is absent. */
  repoUrl?: string;
}

export interface AppProposalRef {
  version: 1;
  id: string;
  kind: AppProposalKind;
  title: string;
  summary: string;
  fallback: string;
}

export interface AppProposalView {
  version: 1;
  id: string;
  chatId: string;
  workspaceId?: string;
  kind: AppProposalKind;
  status: AppProposalStatus;
  title: string;
  summary: string;
  details: AppProposalDetailRow[];
  warnings?: string[];
  /** Primary canonical SHA-256 digest of the default proposal payload. */
  digest: string;
  scopeOptions?: AppProposalScopeOption[];
  defaultScopeId?: string;
  secretFields?: AppProposalSecretField[];
  /** When set after approval, the card offers a 1-click OAuth sign-in action for this MCP server. */
  oauthServerId?: string;
  /** Desktop-only settled action to open a validated HTTPS link (stripped on Remote API). */
  externalLink?: AppProposalExternalLink;
  /** Desktop-only settled action to open a seeded draft in a fix workspace (stripped on Remote API). */
  workspaceHandoff?: AppProposalWorkspaceHandoff;
  approveLabel?: string;
  createdAt: number;
  settledAt?: number;
  outcomeMessage?: string;
  /** Whether the proposal can be acted on from a paired mobile client (Remote rev 75). */
  remoteSupported?: boolean;
}

export interface AppProposalDecisionInput {
  proposalId: string;
  decision: "approve" | "decline";
  digest: string;
  scopeId?: string;
  /** Write-only secret values typed into masked fields on the card. Never persisted in transcripts. */
  secrets?: Record<string, string>;
}

export const APP_PROPOSALS_CHANGED_CHANNEL = "app:proposals:changed";

/** Shared wire-safe limits mirrored identically on desktop, iOS, and Android. */
export const APP_PROPOSAL_WIRE_BOUNDS = {
  maxSecretFields: 8,
  maxSecretKeyLength: 64,
  maxSecretValueChars: 16_384,
  maxTotalSecretChars: 24_576,
} as const;

const PROPOSAL_SECRET_KEY_PATTERN = /^[A-Za-z0-9._:-]{1,64}$/u;
const FORBIDDEN_PROPOSAL_SECRET_KEYS = new Set(["__proto__", "constructor", "prototype"]);
/* eslint-disable no-control-regex -- rejecting control characters in external proposal links */
const PROPOSAL_URL_CONTROL_CHAR_PATTERN = /[\u0000-\u001f\u007f]/u;
/* eslint-enable no-control-regex */
const MAX_PROPOSAL_EXTERNAL_URL_CHARS = 8192;
const PROBLEM_REPORT_ISSUE_PATH_PATTERN = /^\/sambitcreate\/aiden-agent\/issues\/\d+$/u;
const PROBLEM_REPORT_NEW_ISSUE_PATH = "/sambitcreate/aiden-agent/issues/new";

export function isWireSafeProposalSecretKey(key: string): boolean {
  return (
    key.length > 0 &&
    key.length <= APP_PROPOSAL_WIRE_BOUNDS.maxSecretKeyLength &&
    !FORBIDDEN_PROPOSAL_SECRET_KEYS.has(key) &&
    PROPOSAL_SECRET_KEY_PATTERN.test(key)
  );
}

const APP_PROPOSAL_KIND_SET: ReadonlySet<string> = new Set<string>(APP_PROPOSAL_KINDS);

export function isAppProposalKind(value: unknown): value is AppProposalKind {
  return typeof value === "string" && APP_PROPOSAL_KIND_SET.has(value);
}

/**
 * Validates an external link attached to a settled App Proposal before persisting or opening.
 * Always requires clean `https:` without embedded credentials; for `system.report_problem`,
 * strictly pins the URL to `https://github.com/sambitcreate/aiden-agent/issues/{<id>|new}`.
 */
export function isSafeProposalExternalUrl(url: string, kind?: AppProposalKind): boolean {
  if (
    typeof url !== "string" ||
    url.length === 0 ||
    url.length > MAX_PROPOSAL_EXTERNAL_URL_CHARS ||
    PROPOSAL_URL_CONTROL_CHAR_PATTERN.test(url)
  ) {
    return false;
  }
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return false;
  }
  if (parsed.protocol !== "https:" || parsed.username || parsed.password) {
    return false;
  }
  if (kind === PROBLEM_REPORT_PROPOSAL_KIND) {
    if (parsed.origin !== "https://github.com" || parsed.hash) {
      return false;
    }
    if (parsed.pathname === PROBLEM_REPORT_NEW_ISSUE_PATH) {
      return true;
    }
    return PROBLEM_REPORT_ISSUE_PATH_PATTERN.test(parsed.pathname) && !parsed.search;
  }
  return true;
}

/** Deterministic canonical JSON serialization with sorted object keys for SHA-256 digest pinning. */
export function canonicalProposalJson(value: unknown): string {
  if (value === null || typeof value !== "object") {
    return value === undefined ? "null" : JSON.stringify(value);
  }
  if (Array.isArray(value)) {
    return `[${value.map((item) => (item === undefined ? "null" : canonicalProposalJson(item))).join(",")}]`;
  }
  const entries = Object.entries(value as Record<string, unknown>)
    .filter(([, v]) => v !== undefined)
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
  return `{${entries.map(([k, v]) => `${JSON.stringify(k)}:${canonicalProposalJson(v)}`).join(",")}}`;
}

const SUSPICIOUS_TOKEN_PATTERN =
  /(?:sk-[a-zA-Z0-9_-]{12,}|ghp_[a-zA-Z0-9]{20,}|github_pat_[a-zA-Z0-9_]{20,}|glpat-[a-zA-Z0-9_-]{16,}|xox[baprs]-[a-zA-Z0-9-]{12,}|eyJ[a-zA-Z0-9_-]{16,}\.[a-zA-Z0-9_-]{16,}|AIza[0-9A-Za-z_-]{20,}|AKIA[0-9A-Z]{16})/gu;

const SECRET_QUERY_PARAM =
  /(?:key|token|secret|password|passwd|auth|bearer|apikey|credential|sig|signature)/iu;

export function looksLikeSecretValue(value: string): boolean {
  SUSPICIOUS_TOKEN_PATTERN.lastIndex = 0;
  return SUSPICIOUS_TOKEN_PATTERN.test(value);
}

function redactTokenMatches(input: string): string {
  return input.replace(SUSPICIOUS_TOKEN_PATTERN, "[redacted]");
}

/**
 * Inspects a URL for inline credentials, secret-looking query params, or known key prefixes.
 * Returns human-readable warnings and a masked display URL so credentials are never shown raw.
 */
export function inspectUrlForCredentials(rawUrl: string): {
  warnings: string[];
  maskedUrl: string;
  hasCredentials: boolean;
} {
  const warnings: string[] = [];
  let maskedUrl = rawUrl;
  try {
    const parsed = new URL(rawUrl);
    if (parsed.username || parsed.password) {
      warnings.push("URL contains embedded username/password credentials.");
      parsed.username = parsed.username ? "redacted" : "";
      parsed.password = parsed.password ? "redacted" : "";
    }
    const entries = [...parsed.searchParams.entries()];
    const redactedKeys = new Set<string>();
    for (const [k, v] of entries) {
      if (SECRET_QUERY_PARAM.test(k) || looksLikeSecretValue(v) || v.length >= 40) {
        if (!redactedKeys.has(k)) {
          warnings.push(`Query parameter "${k}" looks like an embedded secret or token.`);
          redactedKeys.add(k);
        }
      }
    }
    if (redactedKeys.size > 0) {
      for (const key of redactedKeys) {
        parsed.searchParams.set(key, "redacted");
      }
    }
    if (parsed.hash && looksLikeSecretValue(parsed.hash)) {
      warnings.push("URL fragment contains a token-like credential.");
      parsed.hash = "#redacted";
    }
    if (looksLikeSecretValue(parsed.pathname)) {
      warnings.push("URL path contains a token-like credential.");
      parsed.pathname = redactTokenMatches(parsed.pathname);
    }
    maskedUrl = parsed.toString();
  } catch {
    if (looksLikeSecretValue(rawUrl)) {
      warnings.push("Address contains a token-like credential.");
      maskedUrl = redactTokenMatches(rawUrl);
    }
  }
  return { warnings, maskedUrl, hasCredentials: warnings.length > 0 };
}

function toBase64Safe(value: string): string | null {
  try {
    if (typeof Buffer !== "undefined") {
      return Buffer.from(value, "utf8").toString("base64");
    }
    if (typeof btoa === "function") {
      return btoa(value);
    }
  } catch {
    // ignore non-latin1 in browser fallback
  }
  return null;
}

/** Scrub any submitted secret values (raw, trimmed, URI-encoded, JSON-escaped, base64) from text/errors. */
export function scrubSecretValues(text: string, secrets?: Record<string, string>): string {
  if (!secrets || !text) return text;
  const variantSet = new Set<string>();
  for (const raw of Object.values(secrets)) {
    if (!raw || raw.length < 4) continue;
    variantSet.add(raw);
    const trimmed = raw.trim();
    if (trimmed.length >= 4) {
      variantSet.add(trimmed);
      try {
        const encoded = encodeURIComponent(trimmed);
        if (encoded.length >= 4) variantSet.add(encoded);
      } catch {
        // ignore
      }
      const jsonEscaped = JSON.stringify(trimmed).slice(1, -1);
      if (jsonEscaped.length >= 4) variantSet.add(jsonEscaped);
      const b64 = toBase64Safe(trimmed);
      if (b64 && b64.length >= 6) variantSet.add(b64);
    }
  }
  const variants = [...variantSet].sort((a, b) => b.length - a.length);
  let out = text;
  for (const needle of variants) {
    if (out.includes(needle)) out = out.split(needle).join("[redacted]");
  }
  return out;
}

export function parseAppProposalRefs(
  value: unknown,
  options?: { allowedKinds?: ReadonlySet<AppProposalKind> },
): AppProposalRef[] | undefined {
  if (!Array.isArray(value) || value.length === 0 || value.length > 8) return undefined;
  const allowedKinds = options?.allowedKinds;
  const ids = new Set<string>();
  const refs: AppProposalRef[] = [];
  for (const item of value) {
    if (!item || typeof item !== "object" || Array.isArray(item)) return undefined;
    const r = item as Record<string, unknown>;
    if (
      r.version !== 1 ||
      typeof r.id !== "string" ||
      !/^[a-zA-Z0-9_-]{1,128}$/u.test(r.id) ||
      ids.has(r.id) ||
      !isAppProposalKind(r.kind) ||
      (allowedKinds && !allowedKinds.has(r.kind)) ||
      typeof r.title !== "string" ||
      r.title.length === 0 ||
      r.title.length > 200 ||
      typeof r.summary !== "string" ||
      r.summary.length > 600 ||
      typeof r.fallback !== "string" ||
      r.fallback.length > 600
    ) {
      return undefined;
    }
    ids.add(r.id);
    refs.push({
      version: 1,
      id: r.id,
      kind: r.kind,
      title: r.title,
      summary: r.summary,
      fallback: r.fallback,
    });
  }
  return refs;
}
