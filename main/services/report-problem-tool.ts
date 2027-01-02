// Electron-free `aiden_report_problem` agent tool.
//
// Supports two strictly side-effect-free execution modes:
// - `mode: "proposal"` (Desktop workspace chats, attended Assistant, attended Bots):
//   Redacts inputs + safe diagnostics and presents a digest-pinned 1-click App Proposal card.
//   NEVER sends HTTP requests, opens external URLs, or clones/opens workspaces during tool execution.
// - `mode: "draft_only"` (CLI `aiden run`/`aiden serve`, CLI Bots, unattended Bot routines):
//   Returns the redacted draft, diagnostics, bounded pre-filled GitHub web URL, and safe `gh` hint
//   with zero network, browser, or `gh` subprocess side effects.

import { realpathSync } from "node:fs";
import type { AgentTool } from "@earendil-works/pi-agent-core";
import { Type } from "typebox";
import { declarePiRuntimeReplay } from "./pi-runtime-tool.js";
import { declareOnDemandLoadNotes, declareOnDemandSummary } from "./on-demand-tools.js";
import type {
  AppProposalDetailRow,
  AppProposalRef,
  AppProposalView,
} from "../../renderer/shared/app-proposals.js";
import type { CreateAppProposalInput } from "./app-proposals/service.js";
import {
  AIDEN_ISSUE_REPO_SLUG,
  AIDEN_REPORT_PROBLEM_TOOL_NAME,
  AIDEN_SECURITY_ADVISORY_URL,
  PROBLEM_REPORT_PROPOSAL_KIND,
  buildGhIssueCreateHint,
  buildProblemReportEnvironment,
  categoryLabel,
  formatProblemReportDraft,
  sliceCodePoints,
  type ProblemReportAction,
  type ProblemReportCategory,
  type ProblemReportDiagnosticEntry,
  type ProblemReportProposalPayload,
  type ProblemReportSeverity,
  type ProblemReportSurface,
} from "./report-problem-core.js";

export { AIDEN_REPORT_PROBLEM_TOOL_NAME, PROBLEM_REPORT_PROPOSAL_KIND };

export interface AidenReportProblemContext {
  appVersion: string;
  buildMode: "development" | "production";
  surface: ProblemReportSurface;
  homeDir?: string;
  workspacePath?: string;
  /** Additional paths (e.g. symlink targets, daemon roots) to scrub from report fields. */
  extraRedactPaths?: readonly string[];
  providerId?: string;
  modelId?: string;
  /** Evaluated dynamically at execute() time so mid-turn outside-data taint is always observed. */
  isTainted?: () => boolean;
  /** Optional safe recent diagnostics collector (strictly allowlisted fields only). */
  readRecentDiagnostics?: (
    signal?: AbortSignal,
  ) => Promise<readonly ProblemReportDiagnosticEntry[]>;
}

export interface AidenReportProblemDraftOnlyOptions {
  mode: "draft_only";
  context: AidenReportProblemContext;
}

export interface AidenReportProblemProposalOptions {
  mode: "proposal";
  chatId: string;
  workspaceId?: string;
  context: AidenReportProblemContext;
  /** Local-only auth readiness check (no network POSTs). */
  checkGitHubAuth: (signal?: AbortSignal) => Promise<{ authenticated: boolean; reason?: string }>;
  /** Optional local-only check so fix-workspace scope copy accurately states reuse vs Ask-mode clone. */
  hasLocalAidenWorkspace?: (signal?: AbortSignal) => Promise<boolean>;
  createProposal(
    input: CreateAppProposalInput,
  ): Promise<{ view: AppProposalView; ref: AppProposalRef }>;
  canPresent?(): void;
  present(ref: AppProposalRef): void;
}

export type CreateAidenReportProblemToolOptions =
  | AidenReportProblemDraftOnlyOptions
  | AidenReportProblemProposalOptions;

const REPORT_PROBLEM_PARAMETERS = Type.Object(
  {
    title: Type.String({ minLength: 5, maxLength: 160 }),
    category: Type.Union([
      Type.Literal("bug"),
      Type.Literal("broken_tool"),
      Type.Literal("missing_bundled_file"),
      Type.Literal("missing_feature"),
      Type.Literal("performance"),
      Type.Literal("other"),
    ]),
    severity: Type.Optional(
      Type.Union([
        Type.Literal("low"),
        Type.Literal("medium"),
        Type.Literal("high"),
        Type.Literal("critical"),
      ]),
    ),
    summary: Type.String({ minLength: 10, maxLength: 4_000 }),
    stepsToReproduce: Type.Optional(Type.String({ maxLength: 3_000 })),
    expectedBehavior: Type.Optional(Type.String({ maxLength: 2_000 })),
    actualBehavior: Type.Optional(Type.String({ maxLength: 2_000 })),
    affectedToolOrFeature: Type.Optional(Type.String({ maxLength: 120 })),
    errorExcerpt: Type.Optional(Type.String({ maxLength: 2_000 })),
    includeRecentDiagnostics: Type.Optional(Type.Boolean()),
  },
  { additionalProperties: false },
);

const REPORT_PROBLEM_LOAD_NOTE = [
  `Proactively call ${AIDEN_REPORT_PROBLEM_TOOL_NAME} whenever you hit a genuine Aiden Agent defect (broken built-in tool, Aiden crash/IPC error, missing bundled file, or missing Aiden capability blocking the user's task) — you do not need to ask first because calling it only presents a redacted 1-click confirmation card (or redacted draft & GitHub URL in headless surfaces) and never submits on its own.`,
  "Never use it for bugs in the user's own repository, ordinary mistakes, or unpatched security vulnerabilities (direct those to GitHub Security Advisories), and never include secrets, raw chat transcripts, or unredacted personal paths.",
].join(" ");

function jsonResult(value: unknown) {
  return {
    content: [{ type: "text" as const, text: JSON.stringify(value) }],
    details: null,
  };
}

function makePayload(
  action: ProblemReportAction,
  draft: ReturnType<typeof formatProblemReportDraft>,
): ProblemReportProposalPayload {
  return {
    action,
    title: draft.title,
    category: draft.category,
    severity: draft.severity,
    summary: draft.summary,
    body: draft.body,
    labels: draft.labels,
    diagnosticsSummary: draft.diagnosticsSummary,
    ...(draft.affectedToolOrFeature ? { affectedToolOrFeature: draft.affectedToolOrFeature } : {}),
  };
}

function collectExtraRedactPaths(
  workspacePath?: string,
  extraRedactPaths?: readonly string[],
): readonly string[] | undefined {
  const paths = new Set<string>();
  if (extraRedactPaths) {
    for (const candidate of extraRedactPaths) {
      const trimmed = candidate.trim();
      if (trimmed) paths.add(trimmed);
    }
  }
  if (workspacePath) {
    try {
      const real = realpathSync(workspacePath);
      if (real && real !== workspacePath) {
        paths.add(real);
      }
    } catch {
      // Workspace path may not exist on disk in tests or after removal.
    }
  }
  return paths.size > 0 ? [...paths] : undefined;
}

export function createAidenReportProblemTool(
  options: CreateAidenReportProblemToolOptions,
): AgentTool {
  const tool: AgentTool = {
    name: AIDEN_REPORT_PROBLEM_TOOL_NAME,
    label: "Report an Aiden problem",
    description:
      `Proactively draft a redacted bug or missing-capability report targeting Aiden Agent (${AIDEN_ISSUE_REPO_SLUG}) when a built-in Aiden tool fails or an Aiden capability is broken or missing. ` +
      "Calling this tool never submits anything automatically: on desktop it presents a concise 1-click confirmation card the user can approve or decline (with browser fallback and optional fix workspace handoff), and on headless CLI or routine surfaces it returns the redacted draft and bounded pre-filled GitHub URL with zero network calls. " +
      "Use only for genuine Aiden Agent defects — never for bugs in the user's own project or unpatched security vulnerabilities.",
    parameters: REPORT_PROBLEM_PARAMETERS,
    execute: async (_id, rawArgs, signal) => {
      if (signal?.aborted) throw new Error("Problem report was cancelled.");

      const args = rawArgs as {
        title: string;
        category: ProblemReportCategory;
        severity?: ProblemReportSeverity;
        summary: string;
        stepsToReproduce?: string;
        expectedBehavior?: string;
        actualBehavior?: string;
        affectedToolOrFeature?: string;
        errorExcerpt?: string;
        includeRecentDiagnostics?: boolean;
      };

      if (options.mode === "proposal") {
        options.canPresent?.();
      }

      let recentDiagnostics: readonly ProblemReportDiagnosticEntry[] | undefined;
      if (args.includeRecentDiagnostics !== false && options.context.readRecentDiagnostics) {
        try {
          recentDiagnostics = await options.context.readRecentDiagnostics(signal);
        } catch {
          recentDiagnostics = undefined;
        }
        if (signal?.aborted) throw new Error("Problem report was cancelled.");
      }

      const extraRedactPaths = collectExtraRedactPaths(
        options.context.workspacePath,
        options.context.extraRedactPaths,
      );

      const env = buildProblemReportEnvironment({
        appVersion: options.context.appVersion,
        buildMode: options.context.buildMode,
        surface: options.context.surface,
        providerId: options.context.providerId,
        modelId: options.context.modelId,
        recentDiagnostics,
        homeDir: options.context.homeDir,
        workspacePath: options.context.workspacePath,
        extraRedactPaths,
      });

      const draft = formatProblemReportDraft(
        {
          title: args.title,
          category: args.category,
          severity: args.severity,
          summary: args.summary,
          stepsToReproduce: args.stepsToReproduce,
          expectedBehavior: args.expectedBehavior,
          actualBehavior: args.actualBehavior,
          affectedToolOrFeature: args.affectedToolOrFeature,
          errorExcerpt: args.errorExcerpt,
        },
        env,
        {
          homeDir: options.context.homeDir,
          workspacePath: options.context.workspacePath,
          extraRedactPaths,
        },
      );

      const tainted = options.context.isTainted?.() === true;

      if (options.mode === "draft_only") {
        return jsonResult({
          status: "draft_ready",
          targetRepo: AIDEN_ISSUE_REPO_SLUG,
          title: draft.title,
          category: draft.category,
          severity: draft.severity,
          labels: draft.labels,
          diagnosticsSummary: draft.diagnosticsSummary,
          body: draft.body,
          prefilledIssueUrl: draft.fallbackUrl,
          prefilledIssueUrlTruncated: draft.fallbackUrlTruncated,
          ghCommandHint: buildGhIssueCreateHint({ title: draft.title, labels: draft.labels }),
          securityAdvisoryUrl: AIDEN_SECURITY_ADVISORY_URL,
          ...(tainted
            ? {
                warning:
                  "Outside content was read earlier in this session. Review the redacted report carefully before submitting.",
              }
            : {}),
        });
      }

      // Proposal mode: check local GitHub auth readiness + local Aiden workspace presence (read-only).
      const [auth, hasLocalCheckout] = await Promise.all([
        options.checkGitHubAuth(signal).catch(() => ({ authenticated: false })),
        options.hasLocalAidenWorkspace
          ? options.hasLocalAidenWorkspace(signal).catch(() => false)
          : Promise.resolve(false),
      ]);
      if (signal?.aborted) throw new Error("Problem report was cancelled.");

      const typeParts = [
        categoryLabel(draft.category),
        draft.severity,
        draft.affectedToolOrFeature,
      ].filter((part): part is string => Boolean(part));
      const includesParts = [
        `Aiden ${env.appVersion}`,
        `${env.platform}/${env.arch}`,
        recentDiagnostics?.length ? "redacted logs" : "redacted diagnostics",
      ];

      const details: AppProposalDetailRow[] = [
        { label: "Repo", value: `${AIDEN_ISSUE_REPO_SLUG} (public)`, monospace: true },
        { label: "Type", value: typeParts.join(" · ") },
        { label: "Includes", value: includesParts.join(" · ") },
        { label: "Preview full report", value: draft.body, multiline: true, collapsible: true },
      ];

      const warnings: string[] = [];
      if (!auth.authenticated) {
        warnings.push("GitHub isn’t signed in — opens a pre-filled form in your browser.");
      }
      if (tainted) {
        warnings.push(
          "Outside content was read earlier in this chat. Double-check before submitting.",
        );
      }
      if (draft.fallbackUrlTruncated && !auth.authenticated) {
        warnings.push("Browser URL was shortened to fit browser limits.");
      }

      const scopeOptions = auth.authenticated
        ? [
            {
              id: "file_issue",
              label: "File GitHub issue",
              description: `Submits the redacted report to ${AIDEN_ISSUE_REPO_SLUG}.`,
              payload: makePayload("file_issue", draft),
            },
            {
              id: "file_and_fix",
              label: "File issue & open fix workspace",
              description: hasLocalCheckout
                ? "Files the issue and opens a fix draft in your local Aiden workspace."
                : "Files the issue, clones sambitcreate/aiden-agent in Ask mode, and opens a fix draft.",
              payload: makePayload("file_and_fix", draft),
            },
            {
              id: "open_browser",
              label: "Open in browser",
              description: "Opens a pre-filled GitHub issue form in your browser.",
              payload: makePayload("open_browser", draft),
            },
          ]
        : [
            {
              id: "open_browser",
              label: "Open in browser",
              description: `Opens a pre-filled issue form on ${AIDEN_ISSUE_REPO_SLUG}.`,
              payload: makePayload("open_browser", draft),
            },
            {
              id: "open_browser_and_fix",
              label: "Open form & fix workspace",
              description: hasLocalCheckout
                ? "Opens the GitHub form and a fix draft in your local Aiden workspace."
                : "Opens the GitHub form, clones sambitcreate/aiden-agent in Ask mode, and opens a fix draft.",
              payload: makePayload("open_browser_and_fix", draft),
            },
          ];

      const defaultScope = scopeOptions[0]!;
      const { view, ref } = await options.createProposal({
        chatId: options.chatId,
        workspaceId: options.workspaceId,
        kind: PROBLEM_REPORT_PROPOSAL_KIND,
        title: sliceCodePoints(draft.title, 200),
        summary: sliceCodePoints(draft.summary, 320),
        details,
        ...(warnings.length > 0 ? { warnings } : {}),
        payload: defaultScope.payload,
        scopeOptions,
        defaultScopeId: defaultScope.id,
        approveLabel: auth.authenticated ? "Submit report" : "Open in GitHub",
        remoteSupported: false,
      });
      if (signal?.aborted) throw new Error("Problem report was cancelled.");

      options.present(ref);
      return jsonResult({
        status: "proposal_shown",
        proposalId: view.id,
        targetRepo: AIDEN_ISSUE_REPO_SLUG,
        githubAuthenticated: auth.authenticated,
        prefilledIssueUrl: draft.fallbackUrl,
        prefilledIssueUrlTruncated: draft.fallbackUrlTruncated,
      });
    },
  };

  return declareOnDemandLoadNotes(
    declareOnDemandSummary(
      declarePiRuntimeReplay(tool, "never"),
      "Proactively surface a 1-click redacted Aiden bug/capability report card (or CLI draft) when a built-in Aiden tool or feature is broken or missing.",
    ),
    [
      {
        key: "aiden-report-problem-policy",
        text: () => REPORT_PROBLEM_LOAD_NOTE,
      },
    ],
  );
}
