// Optional "Open fix workspace" handoff for Aiden Agent problem reports.
//
// Locates an existing local `sambitcreate/aiden-agent` workspace via verified
// git remote identity (preferring a primary checkout over managed worktrees).
// Only when explicitly requested by the user (`allowClone !== false`), registers
// an already-cloned local repo at the default clone destination or clones
// `https://github.com/sambitcreate/aiden-agent.git` in safe `ask` permission,
// then opens a pre-filled draft chat in the main window without auto-sending.

import { randomUUID } from "node:crypto";
import { ASSISTANT_WORKSPACE_ID } from "../../renderer/shared/assistant.js";
import type {
  WorkspaceClonePreview,
  WorkspaceCloneProgress,
  WorkspaceCloneResult,
  WorkspaceOpenPathResult,
} from "../../renderer/shared/workspace-intake.js";
import type { LocalRepositoryResult } from "./github/github-local-repository.js";
import type { Workspace } from "./types.js";

const AIDEN_AGENT_REPO_HOST = "github.com";
const AIDEN_AGENT_REPO_OWNER = "sambitcreate";
const AIDEN_AGENT_REPO_NAME = "aiden-agent";

export const AIDEN_AGENT_CLONE_URL = "https://github.com/sambitcreate/aiden-agent.git";

const AIDEN_ISSUE_URL_PATTERN = /^https:\/\/github\.com\/sambitcreate\/aiden-agent\/issues\/\d+$/u;
const MAX_DRAFT_TITLE_CHARS = 180;
const MAX_DRAFT_SUMMARY_CHARS = 1_600;
const MAX_DRAFT_BODY_EXCERPT_CHARS = 2_400;

export interface FixWorkspaceCandidate {
  id: string;
  name: string;
  folderPath?: string;
  noWorkspace?: boolean;
  managedWorktree?: unknown;
}

export interface ResolvedAidenWorkspace {
  id: string;
  name: string;
  folderPath: string;
  isManagedWorktree: boolean;
}

export interface ProblemReportFixDraftInput {
  title: string;
  summary: string;
  redactedBody?: string;
  issueUrl?: string;
  fallbackUrl?: string;
}

export interface ProblemReportFixWorkspaceResult {
  workspaceId: string;
  workspaceName: string;
  folderPath: string;
  source: "existing" | "registered" | "cloned";
  draftText: string;
  navigated: boolean;
}

export interface ProblemReportFixWorkspaceDeps {
  listWorkspaces(): Promise<readonly FixWorkspaceCandidate[]>;
  resolveRepository(folderPath: string, signal?: AbortSignal): Promise<LocalRepositoryResult>;
  previewClone(url: string): Promise<WorkspaceClonePreview>;
  openFolder(
    folderPath: string,
    options: { create: false },
  ): Promise<WorkspaceOpenPathResult<Workspace>>;
  cloneRepository(
    input: { url: string },
    options: {
      cloneId: string;
      signal: AbortSignal;
      onProgress: (progress: WorkspaceCloneProgress) => void;
    },
  ): Promise<WorkspaceCloneResult<Workspace>>;
  notifyWorkspacesChanged(): void;
  putDraftTicket(input: { workspaceId: string; text: string; attachments: unknown[] }): string;
  claimDraftTicket(ticketId: string): unknown;
  requestAppPath(path: string): Promise<boolean>;
  newCloneId?: () => string;
}

function stripUnsafeDraftChars(value: string): string {
  return value
    .replace(
      // Strip ASCII control chars (except \n and \t) and Unicode bidi overrides.
      // eslint-disable-next-line no-control-regex -- defense-in-depth scrubbing
      /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f\u200e\u200f\u061c\u202a-\u202e\u2066-\u2069]/gu,
      "",
    )
    .trim();
}

function boundText(value: string, maxChars: number): string {
  const clean = stripUnsafeDraftChars(value);
  if (clean.length <= maxChars) return clean;
  return `${clean.slice(0, maxChars - 1).trimEnd()}…`;
}

function isAidenAgentRepository(result: LocalRepositoryResult): boolean {
  if (!result.ok) return false;
  return (
    result.repository.host.toLowerCase() === AIDEN_AGENT_REPO_HOST &&
    result.repository.owner.toLowerCase() === AIDEN_AGENT_REPO_OWNER &&
    result.repository.name.toLowerCase() === AIDEN_AGENT_REPO_NAME
  );
}

/**
 * Formats a concise, redacted draft prompt for a new chat in the Aiden Agent
 * fix workspace. Pre-fills the composer without auto-sending so the user can
 * review or adjust the prompt before starting a fix turn.
 */
export function buildFixWorkspaceDraftPrompt(input: ProblemReportFixDraftInput): string {
  const title = boundText(input.title, MAX_DRAFT_TITLE_CHARS);
  const summary = boundText(input.summary, MAX_DRAFT_SUMMARY_CHARS);
  const validatedIssueUrl =
    typeof input.issueUrl === "string" && AIDEN_ISSUE_URL_PATTERN.test(input.issueUrl.trim())
      ? input.issueUrl.trim()
      : undefined;

  const lines: string[] = [
    validatedIssueUrl
      ? `Help investigate and fix Aiden Agent issue ${validatedIssueUrl}: ${title}`
      : `Help investigate and fix this Aiden Agent problem: ${title}`,
  ];

  if (summary) {
    lines.push("", "Summary:", summary);
  }

  if (input.redactedBody) {
    const excerpt = boundText(input.redactedBody, MAX_DRAFT_BODY_EXCERPT_CHARS);
    if (excerpt && excerpt !== summary) {
      lines.push("", "Redacted report details:", excerpt);
    }
  }

  lines.push(
    "",
    "Please reproduce or locate the root cause in this repository, propose a minimal fix, and add behavioral test coverage.",
  );

  return lines.join("\n");
}

/**
 * Finds an existing registered workspace whose verified local GitHub remote
 * targets `sambitcreate/aiden-agent`, preferring a primary checkout over
 * managed worktrees.
 */
export async function findLocalAidenWorkspace(
  deps: Pick<ProblemReportFixWorkspaceDeps, "listWorkspaces" | "resolveRepository">,
  signal?: AbortSignal,
): Promise<ResolvedAidenWorkspace | undefined> {
  if (signal?.aborted) return undefined;
  const workspaces = await deps.listWorkspaces();
  const candidates = workspaces
    .filter(
      (workspace): workspace is FixWorkspaceCandidate & { folderPath: string } =>
        Boolean(workspace.folderPath) &&
        workspace.noWorkspace !== true &&
        workspace.id !== ASSISTANT_WORKSPACE_ID,
    )
    .sort((left, right) => {
      const leftWorktree = left.managedWorktree ? 1 : 0;
      const rightWorktree = right.managedWorktree ? 1 : 0;
      return leftWorktree - rightWorktree;
    });

  for (const workspace of candidates) {
    if (signal?.aborted) return undefined;
    let resolved: LocalRepositoryResult;
    try {
      resolved = await deps.resolveRepository(workspace.folderPath, signal);
    } catch {
      continue;
    }
    if (isAidenAgentRepository(resolved)) {
      return {
        id: workspace.id,
        name: workspace.name,
        folderPath: workspace.folderPath,
        isManagedWorktree: Boolean(workspace.managedWorktree),
      };
    }
  }
  return undefined;
}

/**
 * Resolves (or, on explicit user approval, registers/clones in safe `ask` mode)
 * a local `sambitcreate/aiden-agent` workspace and opens a new draft chat
 * seeded with the redacted problem summary and filed issue URL.
 */
export async function openProblemReportFixWorkspace(
  deps: ProblemReportFixWorkspaceDeps,
  input: ProblemReportFixDraftInput & { allowClone?: boolean; signal?: AbortSignal },
): Promise<ProblemReportFixWorkspaceResult> {
  const signal = input.signal;
  if (signal?.aborted) {
    throw new Error("Fix workspace handoff was cancelled.");
  }

  let target = await findLocalAidenWorkspace(deps, signal);
  let source: "existing" | "registered" | "cloned" = "existing";

  if (!target) {
    if (input.allowClone === false) {
      throw new Error(
        "No local sambitcreate/aiden-agent workspace is registered yet. Clone or add the repository first.",
      );
    }
    if (signal?.aborted) {
      throw new Error("Fix workspace handoff was cancelled.");
    }

    const preview = await deps.previewClone(AIDEN_AGENT_CLONE_URL);
    if (preview.ok) {
      let existingRepoAtDestination: LocalRepositoryResult | null = null;
      try {
        existingRepoAtDestination = await deps.resolveRepository(preview.destination, signal);
      } catch {
        existingRepoAtDestination = null;
      }
      if (existingRepoAtDestination && isAidenAgentRepository(existingRepoAtDestination)) {
        const opened = await deps.openFolder(preview.destination, { create: false });
        if (opened.ok && opened.workspace.folderPath) {
          if (!opened.existing) deps.notifyWorkspacesChanged();
          target = {
            id: opened.workspace.id,
            name: opened.workspace.name,
            folderPath: opened.workspace.folderPath,
            isManagedWorktree: Boolean(opened.workspace.managedWorktree),
          };
          source = opened.existing ? "existing" : "registered";
        }
      }
    }

    if (!target) {
      if (signal?.aborted) {
        throw new Error("Fix workspace handoff was cancelled.");
      }
      const cloneController = new AbortController();
      const onAbort = () => cloneController.abort();
      signal?.addEventListener("abort", onAbort, { once: true });
      try {
        const cloneId = deps.newCloneId?.() ?? `fix-${randomUUID().slice(0, 12)}`;
        const cloned = await deps.cloneRepository(
          { url: AIDEN_AGENT_CLONE_URL },
          {
            cloneId,
            signal: cloneController.signal,
            onProgress: () => undefined,
          },
        );
        if (!cloned.ok) {
          throw new Error(
            cloned.reason || "Could not clone sambitcreate/aiden-agent for the fix workspace.",
          );
        }
        deps.notifyWorkspacesChanged();
        target = {
          id: cloned.workspace.id,
          name: cloned.workspace.name,
          folderPath: cloned.workspace.folderPath ?? cloned.destination,
          isManagedWorktree: Boolean(cloned.workspace.managedWorktree),
        };
        source = "cloned";
      } finally {
        signal?.removeEventListener("abort", onAbort);
      }
    }
  }

  const draftText = buildFixWorkspaceDraftPrompt(input);
  const ticketId = deps.putDraftTicket({
    workspaceId: target.id,
    text: draftText,
    attachments: [],
  });

  let navigated = false;
  try {
    navigated = await deps.requestAppPath(`/quick-chat-handoff/draft/${ticketId}`);
  } catch (error) {
    deps.claimDraftTicket(ticketId);
    throw error;
  }
  if (!navigated) {
    deps.claimDraftTicket(ticketId);
  }

  return {
    workspaceId: target.id,
    workspaceName: target.name,
    folderPath: target.folderPath,
    source,
    draftText,
    navigated,
  };
}
