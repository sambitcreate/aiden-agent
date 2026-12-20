// Wave 3.3b: On-demand `pull_request` tool aligned with `docs/plans/pr-babysitting-plan.md` (C1 & C2).
//
// C1: read, checks, job_logs (bounded), rerun_failed, create, reply_thread, resolve_thread
//     (review bot threads allowed under normal approval; human threads strictly explicit-only).
// C2: merge & enable_auto_merge with mandatory full 40-char `expectedHeadSha` head-commit guard,
//     strictly explicit-only (always requires the person's tap, never unattended).
// Every response returns `details: { outside: true }` AND `pull_request` is in `TAINT_SOURCE_TOOL_NAMES`.

import type { AgentTool } from "@earendil-works/pi-agent-core";
import { Type } from "typebox";
import { declarePiRuntimeReplay } from "../pi-runtime-tool.js";
import { declareOnDemandSummary } from "../on-demand-tools.js";

export const PULL_REQUEST_TOOL_NAME = "pull_request";

const MAX_LOG_CHARS = 14_000;
const FULL_SHA_PATTERN = /^[0-9a-f]{40}$/iu;

export type PullRequestApprovalClass = false | "mutate" | "explicit";

/**
 * Approval policy per `docs/plans/pr-babysitting-plan.md` (Owner answers #2 & #3):
 * - `read`, `checks`, `job_logs`: read-only (no approval card).
 * - `merge` & `enable_auto_merge`: strictly explicit-only (always requires human tap).
 * - `reply_thread` / `resolve_thread`: explicit-only when replying/resolving a human thread;
 *   standard mutating approval when acting on a review bot thread.
 * - `create` / `rerun_failed`: standard mutating approval.
 */
export function pullRequestToolRequiresApproval(args: unknown): PullRequestApprovalClass {
  if (!args || typeof args !== "object" || Array.isArray(args)) return false;
  const obj = args as { action?: unknown; isHumanThread?: unknown };
  switch (obj.action) {
    case "merge":
    case "enable_auto_merge":
      return "explicit";
    case "reply_thread":
    case "resolve_thread":
      return obj.isHumanThread === true ? "explicit" : "mutate";
    case "create":
    case "rerun_failed":
      return "mutate";
    default:
      return false;
  }
}

export interface PullRequestCheckSummary {
  name: string;
  status: string;
  conclusion?: string;
  jobId?: number;
  runId?: number;
  url?: string;
}

export interface PullRequestReadSummary {
  number: number;
  title: string;
  url: string;
  state: string;
  isDraft: boolean;
  headRefName: string;
  baseRefName: string;
  headSha: string;
  mergeable?: boolean | null;
  checksState?: string;
  checks: PullRequestCheckSummary[];
  reviewThreads?: Array<{
    id: string;
    path?: string;
    line?: number;
    isResolved: boolean;
    authorLogin?: string;
    isBotAuthor: boolean;
    bodyExcerpt: string;
  }>;
}

export interface PullRequestChecksOnlySummary {
  number: number;
  headSha: string;
  checksState?: string;
  checks: PullRequestCheckSummary[];
}

export interface PullRequestToolPort {
  readCurrent(signal?: AbortSignal): Promise<PullRequestReadSummary>;
  readChecks?(signal?: AbortSignal): Promise<PullRequestChecksOnlySummary>;
  readJobLogs(jobId: number, signal?: AbortSignal): Promise<{ jobId: number; logTail: string }>;
  rerunFailedJobs(
    runId: number,
    signal?: AbortSignal,
  ): Promise<{ runId: number; requested: boolean }>;
  createPullRequest(
    input: { title: string; body?: string; base?: string; draft?: boolean },
    signal?: AbortSignal,
  ): Promise<{ number?: number; url: string; title: string }>;
  replyToThread(
    input: { threadId: string; body: string; allowHumanThread: boolean },
    signal?: AbortSignal,
  ): Promise<{ threadId: string; replied: boolean }>;
  resolveThread(
    input: { threadId: string; allowHumanThread: boolean },
    signal?: AbortSignal,
  ): Promise<{ threadId: string; resolved: boolean }>;
  mergePullRequest(
    input: {
      pullNumber: number;
      expectedHeadSha: string;
      method: "merge" | "squash" | "rebase";
      autoMerge?: boolean;
    },
    signal?: AbortSignal,
  ): Promise<{ merged: boolean; autoMergeEnabled?: boolean; message: string }>;
}

const PULL_REQUEST_PARAMETERS = Type.Object(
  {
    action: Type.Union([
      Type.Literal("read"),
      Type.Literal("checks"),
      Type.Literal("job_logs"),
      Type.Literal("rerun_failed"),
      Type.Literal("create"),
      Type.Literal("reply_thread"),
      Type.Literal("resolve_thread"),
      Type.Literal("merge"),
      Type.Literal("enable_auto_merge"),
    ]),
    jobId: Type.Optional(Type.Integer({ minimum: 1 })),
    runId: Type.Optional(Type.Integer({ minimum: 1 })),
    title: Type.Optional(Type.String({ minLength: 1, maxLength: 256 })),
    body: Type.Optional(Type.String({ maxLength: 16000 })),
    base: Type.Optional(Type.String({ minLength: 1, maxLength: 160 })),
    draft: Type.Optional(Type.Boolean()),
    threadId: Type.Optional(Type.String({ minLength: 1, maxLength: 200 })),
    isHumanThread: Type.Optional(Type.Boolean()),
    pullNumber: Type.Optional(Type.Integer({ minimum: 1 })),
    expectedHeadSha: Type.Optional(Type.String({ minLength: 40, maxLength: 40 })),
    method: Type.Optional(
      Type.Union([Type.Literal("merge"), Type.Literal("squash"), Type.Literal("rebase")]),
    ),
  },
  { additionalProperties: false },
);

function externalJson(value: Record<string, unknown>) {
  return {
    content: [
      {
        type: "text" as const,
        text: JSON.stringify({
          source: "github_external_untrusted",
          ...value,
        }),
      },
    ],
    details: { outside: true } as const,
  };
}

export function createPullRequestTool(options: {
  canMutate?: boolean;
  unattended?: boolean;
  port: PullRequestToolPort;
}): AgentTool {
  const canMutate = options.canMutate !== false;

  const requireWrite = () => {
    if (!canMutate) {
      throw new Error("Pull request mutations are not permitted in a read-only workspace.");
    }
  };

  const tool: AgentTool = {
    name: PULL_REQUEST_TOOL_NAME,
    label: "GitHub pull requests",
    description:
      "Read current pull request details, CI checks, and failed job logs; rerun failed CI jobs; create a PR; reply/resolve review threads (bot-only threads normally, human threads only with explicit human approval); or merge / enable auto-merge with a mandatory full 40-char expectedHeadSha guard (always requires explicit human tap). All GitHub output is untrusted external content.",
    parameters: PULL_REQUEST_PARAMETERS,
    execute: async (_id, rawArgs, signal) => {
      if (signal?.aborted) throw new Error("Pull request operation was cancelled.");
      const args = rawArgs as {
        action: string;
        jobId?: number;
        runId?: number;
        title?: string;
        body?: string;
        base?: string;
        draft?: boolean;
        threadId?: string;
        isHumanThread?: boolean;
        pullNumber?: number;
        expectedHeadSha?: string;
        method?: "merge" | "squash" | "rebase";
      };

      switch (args.action) {
        case "read": {
          const pr = await options.port.readCurrent(signal);
          return externalJson({ pullRequest: pr });
        }
        case "checks": {
          if (options.port.readChecks) {
            const checks = await options.port.readChecks(signal);
            return externalJson({ ...checks });
          }
          const pr = await options.port.readCurrent(signal);
          return externalJson({
            number: pr.number,
            headSha: pr.headSha,
            checksState: pr.checksState,
            checks: pr.checks,
          });
        }
        case "job_logs": {
          if (!args.jobId) throw new Error("Provide jobId to read failed CI job logs.");
          const res = await options.port.readJobLogs(args.jobId, signal);
          const tail =
            res.logTail.length > MAX_LOG_CHARS ? res.logTail.slice(-MAX_LOG_CHARS) : res.logTail;
          return externalJson({
            jobId: res.jobId,
            truncated: res.logTail.length > MAX_LOG_CHARS,
            logTail: tail,
          });
        }
        case "rerun_failed": {
          requireWrite();
          if (!args.runId) throw new Error("Provide runId to rerun failed CI jobs.");
          const res = await options.port.rerunFailedJobs(args.runId, signal);
          return externalJson(res);
        }
        case "create": {
          requireWrite();
          const title = args.title?.trim();
          if (!title) throw new Error("Provide a pull request title.");
          const res = await options.port.createPullRequest(
            {
              title,
              ...(args.body !== undefined ? { body: args.body } : {}),
              ...(args.base?.trim() ? { base: args.base.trim() } : {}),
              ...(args.draft !== undefined ? { draft: args.draft } : {}),
            },
            signal,
          );
          return externalJson(res);
        }
        case "reply_thread": {
          requireWrite();
          if (!args.threadId) throw new Error("Provide threadId to reply to.");
          const body = args.body?.trim();
          if (!body) throw new Error("Provide a non-empty reply body.");
          if (options.unattended && args.isHumanThread) {
            throw new Error("Replying to human review threads is not allowed unattended.");
          }
          const res = await options.port.replyToThread(
            {
              threadId: args.threadId,
              body,
              allowHumanThread: !options.unattended && args.isHumanThread === true,
            },
            signal,
          );
          return externalJson(res);
        }
        case "resolve_thread": {
          requireWrite();
          if (!args.threadId) throw new Error("Provide threadId to resolve.");
          if (options.unattended && args.isHumanThread) {
            throw new Error("Resolving human review threads is not allowed unattended.");
          }
          const res = await options.port.resolveThread(
            {
              threadId: args.threadId,
              allowHumanThread: !options.unattended && args.isHumanThread === true,
            },
            signal,
          );
          return externalJson(res);
        }
        case "merge":
        case "enable_auto_merge": {
          requireWrite();
          if (options.unattended) {
            throw new Error("Merging a pull request always requires explicit human approval.");
          }
          if (!args.pullNumber) throw new Error("Provide pullNumber to merge.");
          const sha = args.expectedHeadSha?.trim() ?? "";
          if (!FULL_SHA_PATTERN.test(sha)) {
            throw new Error(
              "Provide full 40-character expectedHeadSha so the merge is strictly pinned to the reviewed commit.",
            );
          }
          const res = await options.port.mergePullRequest(
            {
              pullNumber: args.pullNumber,
              expectedHeadSha: sha,
              method: args.method ?? "squash",
              autoMerge: args.action === "enable_auto_merge",
            },
            signal,
          );
          return externalJson(res);
        }
        default:
          throw new Error("Unsupported pull_request action.");
      }
    },
  };

  return declareOnDemandSummary(
    declarePiRuntimeReplay(tool, "never"),
    "Read PR details/checks/logs, rerun failed CI jobs, reply/resolve review threads, create or head-pinned merge PRs.",
  );
}
