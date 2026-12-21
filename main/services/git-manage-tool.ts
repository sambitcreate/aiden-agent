// Wave 3.3a: Native workspace-scoped Git tool (`aiden_git`).
//
// Gives Aiden clean structured git operations backed by Aiden's own `git.ts`
// (status, bounded HEAD-vs-working-tree diff, local branches, compare, create_branch,
// checkout, commit, push). Mutating operations are gated through `workspace-tool-approval.ts`
// (`push` is strictly explicit-only).

import type { AgentTool } from "@earendil-works/pi-agent-core";
import { Type } from "typebox";
import { declarePiRuntimeReplay } from "./pi-runtime-tool.js";
import { declareOnDemandSummary } from "./on-demand-tools.js";

export const AIDEN_GIT_TOOL_NAME = "aiden_git";

const MAX_DIFF_CHARS = 16_000;
const MAX_COMPARE_FILES = 200;

export type GitToolApprovalClass = false | "mutate" | "explicit";

export function gitManageRequiresApproval(args: unknown): GitToolApprovalClass {
  if (!args || typeof args !== "object" || Array.isArray(args)) return false;
  const action = (args as { action?: unknown }).action;
  if (action === "push") return "explicit";
  if (action === "commit" || action === "create_branch" || action === "checkout") return "mutate";
  return false;
}

export interface GitManagePort {
  status(signal?: AbortSignal): Promise<{
    branch: string;
    upstream?: string;
    ahead: number;
    behind: number;
    staged: Array<{ path: string; status: string }>;
    unstaged: Array<{ path: string; status: string }>;
    untracked: string[];
  }>;
  diff(
    input: { path: string },
    signal?: AbortSignal,
  ): Promise<{ path: string; diff: string; truncated?: boolean }>;
  branches(signal?: AbortSignal): Promise<string[]>;
  compare(
    targetRef: string,
    signal?: AbortSignal,
  ): Promise<{
    baseRef: string;
    ahead: number;
    behind: number;
    files: Array<{ path: string; status: string }>;
  }>;
  createBranch(name: string, signal?: AbortSignal): Promise<{ branch: string }>;
  checkout(name: string, signal?: AbortSignal): Promise<{ branch: string }>;
  commit(
    input: { message: string; stageAll: boolean; toolCallId?: string },
    signal?: AbortSignal,
  ): Promise<{ commitSha?: string; summary: string }>;
  push(
    input: { setUpstream: boolean; toolCallId?: string },
    signal?: AbortSignal,
  ): Promise<{ pushed: boolean; summary: string }>;
}

function assertSafeRelativePath(raw: string): string {
  const normalized = raw.trim().replace(/\\/gu, "/");
  if (
    !normalized ||
    normalized.startsWith("/") ||
    normalized.includes("\0") ||
    normalized.split("/").includes("..")
  ) {
    throw new Error(`Invalid workspace-relative path: "${raw}".`);
  }
  return normalized;
}

function assertSafeRefName(raw: string, label: string): string {
  const trimmed = raw.trim();
  if (
    !trimmed ||
    trimmed.startsWith("-") ||
    trimmed.includes("..") ||
    trimmed.includes("\0") ||
    !/^[a-zA-Z0-9._/@-]+$/u.test(trimmed)
  ) {
    throw new Error(`Invalid ${label}: "${raw}".`);
  }
  return trimmed;
}

const AIDEN_GIT_PARAMETERS = Type.Object(
  {
    action: Type.Union([
      Type.Literal("status"),
      Type.Literal("diff"),
      Type.Literal("branches"),
      Type.Literal("compare"),
      Type.Literal("create_branch"),
      Type.Literal("checkout"),
      Type.Literal("commit"),
      Type.Literal("push"),
    ]),
    path: Type.Optional(Type.String({ minLength: 1, maxLength: 512 })),
    branch: Type.Optional(Type.String({ minLength: 1, maxLength: 160 })),
    targetRef: Type.Optional(Type.String({ minLength: 1, maxLength: 160 })),
    message: Type.Optional(Type.String({ minLength: 1, maxLength: 4000 })),
    stageAll: Type.Optional(Type.Boolean()),
    setUpstream: Type.Optional(Type.Boolean()),
  },
  { additionalProperties: false },
);

function jsonResult(value: unknown) {
  return {
    content: [{ type: "text" as const, text: JSON.stringify(value) }],
    details: null,
  };
}

export function createAidenGitTool(options: {
  canMutate: boolean;
  port: GitManagePort;
}): AgentTool {
  const tool: AgentTool = {
    name: AIDEN_GIT_TOOL_NAME,
    label: "Git operations",
    description:
      "Inspect repository status, file diffs (HEAD vs working tree), local branches, or base comparisons, and create branches, checkout, commit (staged changes only or stageAll), or push (mutating actions require workspace permission and approval; push always asks explicitly).",
    parameters: AIDEN_GIT_PARAMETERS,
    execute: async (toolCallId, rawArgs, signal) => {
      if (signal?.aborted) throw new Error("Git operation was cancelled.");
      const args = rawArgs as {
        action: string;
        path?: string;
        branch?: string;
        targetRef?: string;
        message?: string;
        stageAll?: boolean;
        setUpstream?: boolean;
      };

      const requireWrite = () => {
        if (!options.canMutate) {
          throw new Error("Git mutations are not permitted in a read-only workspace.");
        }
      };

      switch (args.action) {
        case "status":
          return jsonResult(await options.port.status(signal));
        case "diff": {
          if (!args.path) throw new Error("Provide a workspace-relative path for diff.");
          const safePath = assertSafeRelativePath(args.path);
          const res = await options.port.diff({ path: safePath }, signal);
          const truncated = res.diff.length > MAX_DIFF_CHARS;
          return jsonResult({
            path: res.path,
            diff: truncated ? res.diff.slice(0, MAX_DIFF_CHARS) : res.diff,
            truncated: truncated || res.truncated === true,
          });
        }
        case "branches":
          return jsonResult({ branches: await options.port.branches(signal) });
        case "compare": {
          const ref = assertSafeRefName(args.targetRef ?? "main", "targetRef");
          const res = await options.port.compare(ref, signal);
          const truncated = res.files.length > MAX_COMPARE_FILES;
          return jsonResult({
            baseRef: res.baseRef,
            ahead: res.ahead,
            behind: res.behind,
            totalFiles: res.files.length,
            truncated,
            files: truncated ? res.files.slice(0, MAX_COMPARE_FILES) : res.files,
          });
        }
        case "create_branch": {
          requireWrite();
          if (!args.branch) throw new Error("Provide a branch name to create.");
          const name = assertSafeRefName(args.branch, "branch");
          return jsonResult(await options.port.createBranch(name, signal));
        }
        case "checkout": {
          requireWrite();
          if (!args.branch) throw new Error("Provide a branch name to checkout.");
          const name = assertSafeRefName(args.branch, "branch");
          return jsonResult(await options.port.checkout(name, signal));
        }
        case "commit": {
          requireWrite();
          const message = args.message?.trim();
          if (!message) throw new Error("Provide a non-empty commit message.");
          return jsonResult(
            await options.port.commit(
              { message, stageAll: args.stageAll === true, toolCallId },
              signal,
            ),
          );
        }
        case "push": {
          requireWrite();
          return jsonResult(
            await options.port.push({ setUpstream: args.setUpstream === true, toolCallId }, signal),
          );
        }
        default:
          throw new Error("Unsupported aiden_git action.");
      }
    },
  };

  return declareOnDemandSummary(
    declarePiRuntimeReplay(tool, "never"),
    "Inspect git status/diff/branches/compare or create branches, checkout, commit, and push.",
  );
}
