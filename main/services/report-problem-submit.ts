// GitHub issue submission & local auth check for `system.report_problem` proposals.
//
// Always targets the hardcoded `sambitcreate/aiden-agent` repository on `github.com`
// through Aiden's shared `GitHubApi` + `GitHubCredentialProvider`. Never exposes raw
// tokens or unredacted upstream error messages.

import { isRecord } from "../shared/guards.js";
import { redactText } from "../shared/redaction.js";
import type {
  GitHubApiResult,
  GitHubCredentialProvider,
  GitHubRestRequest,
} from "./github/github-api.js";
import {
  AIDEN_ISSUE_REPO_HOST,
  AIDEN_ISSUE_REST_PATH,
  buildPrefilledGitHubIssueUrl,
  parseProblemReportProposalPayload,
  validateFiledAidenIssueUrl,
  type ProblemReportProposalPayload,
  type SanitizeProblemReportOptions,
} from "./report-problem-core.js";

export interface GitHubIssueSubmitApi {
  rest<T>(request: GitHubRestRequest): Promise<GitHubApiResult<T>>;
}

export type GitHubIssueAuthChecker = Pick<GitHubCredentialProvider, "resolve">;

export type ProblemReportSubmitResult =
  | {
      status: "filed";
      issueNumber: number;
      issueUrl: string;
    }
  | {
      status: "fallback_required";
      reason: "unauthenticated" | "unauthorized" | "not-found" | "rate-limited" | "failed";
      message: string;
      fallbackUrl: string;
      fallbackTruncated: boolean;
    };

/**
 * Local-only credential readiness check for `github.com` (environment token or `gh auth token`).
 * Makes zero network requests to GitHub.
 */
export async function checkAidenGitHubIssueAuth(
  credentials: GitHubIssueAuthChecker,
): Promise<{ authenticated: boolean; reason?: "missing-tool" | "unauthenticated" }> {
  const resolved = await credentials.resolve(AIDEN_ISSUE_REPO_HOST);
  if (resolved.ok) return { authenticated: true };
  return { authenticated: false, reason: resolved.missing.reason };
}

function safeErrorText(message: string): string {
  const scrubbed = redactText(message, {
    placeholder: "[REDACTED]",
    urlPlaceholder: "[REDACTED]",
    redactUrls: true,
    includeRegisteredSecrets: true,
  })
    .replace(/\s+/gu, " ")
    .trim();
  return scrubbed.slice(0, 240) || "GitHub rejected the request.";
}

/**
 * Submits a redacted problem report to the fixed `sambitcreate/aiden-agent` repository.
 * Re-sanitizes title and body before sending (double redaction) and falls back cleanly
 * to a bounded pre-filled GitHub web URL whenever API submission cannot complete.
 */
export async function submitProblemReportToGitHub(
  rawPayload: ProblemReportProposalPayload,
  deps: {
    api: GitHubIssueSubmitApi;
    signal?: AbortSignal;
    sanitizeOptions?: SanitizeProblemReportOptions;
  },
): Promise<ProblemReportSubmitResult> {
  // Defense-in-depth double redaction + strict label allowlisting right before POST.
  const payload = parseProblemReportProposalPayload(rawPayload, deps.sanitizeOptions);
  const fallback = buildPrefilledGitHubIssueUrl({
    title: payload.title,
    body: payload.body,
    labels: payload.labels,
  });

  const response = await deps.api.rest<unknown>({
    host: AIDEN_ISSUE_REPO_HOST,
    method: "POST",
    path: AIDEN_ISSUE_REST_PATH,
    operation: "problem.report.create",
    interactive: true,
    signal: deps.signal,
    body: {
      title: payload.title,
      body: payload.body,
      ...(payload.labels.length > 0 ? { labels: payload.labels } : {}),
    },
  });

  if (response.kind === "ok") {
    const data = response.data;
    const issueUrl = isRecord(data) ? validateFiledAidenIssueUrl(data.html_url) : null;
    const issueNumber =
      isRecord(data) &&
      typeof data.number === "number" &&
      Number.isInteger(data.number) &&
      data.number > 0
        ? data.number
        : null;
    if (issueUrl && issueNumber !== null) {
      return { status: "filed", issueNumber, issueUrl };
    }
    return {
      status: "fallback_required",
      reason: "failed",
      message: "GitHub returned an unexpected issue response.",
      fallbackUrl: fallback.url,
      fallbackTruncated: fallback.truncated,
    };
  }

  switch (response.kind) {
    case "unavailable":
      return {
        status: "fallback_required",
        reason: "unauthenticated",
        message: "GitHub is not signed in on this computer.",
        fallbackUrl: fallback.url,
        fallbackTruncated: fallback.truncated,
      };
    case "unauthorized":
      return {
        status: "fallback_required",
        reason: "unauthorized",
        message: "Your GitHub credential was rejected or expired.",
        fallbackUrl: fallback.url,
        fallbackTruncated: fallback.truncated,
      };
    case "not-found":
      return {
        status: "fallback_required",
        reason: "not-found",
        message: "Your GitHub token does not have access to file issues on this repository.",
        fallbackUrl: fallback.url,
        fallbackTruncated: fallback.truncated,
      };
    case "rate-limited":
      return {
        status: "fallback_required",
        reason: "rate-limited",
        message: "GitHub's API rate limit was reached.",
        fallbackUrl: fallback.url,
        fallbackTruncated: fallback.truncated,
      };
    case "not-modified":
    case "failed":
      return {
        status: "fallback_required",
        reason: "failed",
        message: safeErrorText(
          response.kind === "failed" ? response.message : "GitHub did not create the issue.",
        ),
        fallbackUrl: fallback.url,
        fallbackTruncated: fallback.truncated,
      };
  }
}
