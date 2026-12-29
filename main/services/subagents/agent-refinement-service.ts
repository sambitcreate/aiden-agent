// User-Initiated Evidence-Backed Refinement Proposal Service (Track C, Slice C2).
//
// Strictly Electron-free so Desktop main and `packages/cli` share the exact same
// evidence collection, tool-free `oneOffCallOptions` (`cacheRetention: "none"`)
// non-ACP proposal runner, strict JSON validation, and overlay store coordination.
//
// NEVER auto-triggered after runs or from chat/Bots — invoked only when the user
// explicitly clicks "Suggest refinement from recent runs…" in Settings.

import type { AssistantMessage, Context } from "@earendil-works/pi-ai";
import type {
  SubagentAgentProfileScope,
  SubagentMemoryEditRequest,
  SubagentMemoryEditResponse,
  SubagentMemoryView,
  SubagentRefinementMutationResponse,
  SubagentRefinementProposal,
  SubagentRefinementView,
} from "../../../renderer/shared/subagent-agents.js";
import type { SubagentRunSnapshotV2 } from "../../../renderer/shared/subagent-runs.js";
import { sanitizeSubagentText } from "../../../renderer/shared/subagent-safe-text.js";
import { hasExactKeys, isRecord } from "../../shared/guards.js";
import { isAcpHarnessProvider } from "../../../renderer/shared/acp-harness.js";
import { escapePromptText } from "../bot-system-prompt.js";
import type { ResolvedModelRuntime } from "../model-runtime-core.js";
import { oneOffCallOptions } from "../side-call-prefix.js";
import { isValidCustomAgentName } from "./agent-definition-core.js";
import {
  createSubagentMemoryStore,
  renderSubagentMemoryPromptBlock,
  subagentMemoryView,
  subagentScopeKeyForWorkspace,
  type LoadedSubagentMemory,
  type SubagentMemoryStore,
} from "./agent-memory-store.js";
import { createSubagentMemoryTool } from "./agent-memory-tool.js";
import {
  createSubagentRefinementStore,
  subagentRefinementView,
  type SubagentRefinementStore,
} from "./agent-refinement-store.js";
import {
  MAX_SUBAGENT_REFINEMENT_CHARS,
  validateSubagentRefinementText,
} from "./agent-refinement-validator.js";
import {
  subagentAgentMemoryEnabled,
  subagentRefinementsEnabled,
  subagentResponseModelVerifyEnabled,
} from "./feature-flag.js";
import { verifySubagentResponseModel } from "./subagent-model-verification.js";
import { settingsPathLabel } from "../../../renderer/shared/settings-section.js";

export const MAX_REFINEMENT_EVIDENCE_RUNS = 10;
export const REFINEMENT_PROPOSAL_MAX_TOKENS = 700;
export const REFINEMENT_PROPOSAL_TIMEOUT_MS = 30_000;

const TERMINAL_RUN_STATES = new Set<string>(["completed", "failed", "timed_out", "interrupted"]);

export interface RefinementEvidenceRunSummary {
  readonly state: string;
  readonly role: string;
  readonly acceptanceStatus?: string;
  readonly watchdogStatus?: string;
  readonly turns: number;
  readonly tools: number;
  readonly taskPreview: string;
  readonly warnings: readonly string[];
}

export interface SubagentMemoryRefinementsWorkspaceRef {
  readonly id: string;
  readonly folderPath: string;
}

export interface CreateSubagentMemoryRefinementsServiceInput {
  readonly profileRoot: () => string;
  readonly listWorkspaces?: () => Promise<readonly SubagentMemoryRefinementsWorkspaceRef[]>;
  /** Lists terminal V2 run snapshots across chats (bounded, sanitized metadata only). */
  readonly listRecentTerminalRuns?: (filter: {
    readonly agentName: string;
    readonly workspaceId?: string;
    readonly limit: number;
  }) => Promise<readonly SubagentRunSnapshotV2[]>;
  /** Resolves an eligible connected non-ACP model for user-initiated refinement suggestion. */
  readonly resolveProposalRuntime?: () => Promise<ResolvedModelRuntime | undefined>;
  readonly responseModelVerification?: () =>
    | Promise<{
        readonly enabled?: boolean;
        readonly aliases?: Readonly<Record<string, readonly string[]>>;
      }>
    | {
        readonly enabled?: boolean;
        readonly aliases?: Readonly<Record<string, readonly string[]>>;
      };
  readonly checkSpendingRefusal?: () => Promise<string | undefined>;
  readonly recordUsage?: (
    message: AssistantMessage,
    runtime: ResolvedModelRuntime,
  ) => Promise<void> | void;
  readonly recordSpending?: (
    message: AssistantMessage,
    runtime: ResolvedModelRuntime,
  ) => Promise<void> | void;
  readonly isMemoryEnabled?: () => boolean;
  readonly isRefinementsEnabled?: () => boolean;
  readonly timeoutMs?: number;
  readonly now?: () => number;
}

export interface SubagentMemoryRefinementsService {
  readonly memoryStore: SubagentMemoryStore;
  readonly refinementStore: SubagentRefinementStore;
  registerProtectedRoots(): void;
  resolveScopeKey(scope: SubagentAgentProfileScope): Promise<{
    readonly scopeKey: string;
    readonly workspaceId?: string;
  }>;
  getMemory(agentName: string, scope: SubagentAgentProfileScope): Promise<SubagentMemoryView>;
  editMemory(request: SubagentMemoryEditRequest): Promise<SubagentMemoryEditResponse>;
  loadMemoryForRun(
    workspaceRoot: string | undefined,
    agentName: string,
  ): Promise<{
    readonly scopeKey: string;
    readonly loaded: LoadedSubagentMemory;
  }>;
  loadActiveRefinementForRun(
    workspaceRoot: string | undefined,
    agentName: string,
  ): Promise<{ readonly scopeKey: string; readonly text?: string }>;
  getRefinement(
    agentName: string,
    scope: SubagentAgentProfileScope,
  ): Promise<SubagentRefinementView>;
  suggestRefinement(
    agentName: string,
    scope: SubagentAgentProfileScope,
    signal?: AbortSignal,
  ): Promise<SubagentRefinementProposal>;
  applyRefinement(
    agentName: string,
    scope: SubagentAgentProfileScope,
    text: string,
    summary?: string,
  ): Promise<SubagentRefinementMutationResponse>;
  rollbackRefinement(
    agentName: string,
    scope: SubagentAgentProfileScope,
    revisionId: string,
  ): Promise<SubagentRefinementMutationResponse>;
  clearRefinement(
    agentName: string,
    scope: SubagentAgentProfileScope,
  ): Promise<SubagentRefinementMutationResponse>;
}

/**
 * Project ONLY closed, sanitized metadata from terminal subagent snapshots.
 * Never includes raw credentials, hidden reasoning, file contents, or raw tool outputs.
 */
export function collectRefinementEvidenceFromSnapshots(
  snapshots: readonly SubagentRunSnapshotV2[],
  agentName: string,
  workspaceId?: string,
  limit = MAX_REFINEMENT_EVIDENCE_RUNS,
): RefinementEvidenceRunSummary[] {
  const matched = snapshots
    .filter((snap) => {
      if (!TERMINAL_RUN_STATES.has(snap.state)) return false;
      if (workspaceId && snap.workspaceId !== workspaceId) return false;
      const snapAgent = snap.agentName ?? snap.role;
      return snapAgent === agentName;
    })
    .sort((a, b) => (b.finishedAt ?? b.updatedAt) - (a.finishedAt ?? a.updatedAt))
    .slice(0, Math.max(1, Math.min(limit, MAX_REFINEMENT_EVIDENCE_RUNS)));

  return matched.map((snap) => ({
    state: snap.state,
    role: snap.role,
    ...(snap.acceptanceStatus ? { acceptanceStatus: snap.acceptanceStatus } : {}),
    ...(snap.watchdogStatus ? { watchdogStatus: snap.watchdogStatus } : {}),
    turns: Math.max(0, Math.floor(snap.turns)),
    tools: Math.max(0, Math.floor(snap.tools)),
    taskPreview: sanitizeSubagentText(snap.taskPreview).slice(0, 180),
    warnings: snap.warnings
      .slice(0, 4)
      .map((warning) => sanitizeSubagentText(warning).slice(0, 180))
      .filter(Boolean),
  }));
}

function extractStrictJsonObject(raw: string): string | undefined {
  const trimmed = raw.trim();
  if (!trimmed) return undefined;
  if (trimmed.startsWith("{") && trimmed.endsWith("}")) return trimmed;
  const fenced = /^```(?:json)?\s*\n([\s\S]*?)\n```$/u.exec(trimmed);
  if (fenced?.[1]) {
    const inner = fenced[1].trim();
    if (inner.startsWith("{") && inner.endsWith("}")) return inner;
  }
  return undefined;
}

export function parseRefinementProposalJson(
  rawText: string,
  hadToolCalls: boolean,
):
  | { readonly ok: true; readonly proposedText: string; readonly rationale: string }
  | { readonly ok: false; readonly error: string } {
  if (hadToolCalls) {
    return { ok: false, error: "Refinement proposal model attempted tool calls." };
  }
  const jsonText = extractStrictJsonObject(rawText);
  if (!jsonText) {
    return { ok: false, error: "Refinement proposal did not return strict JSON." };
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(jsonText);
  } catch {
    return { ok: false, error: "Refinement proposal JSON could not be parsed." };
  }
  if (!isRecord(parsed) || !hasExactKeys(parsed, ["proposedText", "rationale"])) {
    return {
      ok: false,
      error: "Refinement proposal must contain only proposedText and rationale.",
    };
  }
  if (typeof parsed.proposedText !== "string" || typeof parsed.rationale !== "string") {
    return { ok: false, error: "Refinement proposal fields must be strings." };
  }
  const validated = validateSubagentRefinementText(parsed.proposedText);
  if (!validated.ok) {
    return { ok: false, error: validated.error };
  }
  const rationale = sanitizeSubagentText(parsed.rationale)
    .replace(/\s+/gu, " ")
    .trim()
    .slice(0, 320);
  if (!rationale) {
    return { ok: false, error: "Refinement proposal rationale cannot be empty." };
  }
  return { ok: true, proposedText: validated.text, rationale };
}

function buildProposalContext(input: {
  readonly agentName: string;
  readonly currentText: string | null;
  readonly evidence: readonly RefinementEvidenceRunSummary[];
}): Context {
  const evidenceLines = input.evidence.map((run, idx) => {
    const parts = [
      `Run ${idx + 1}: state=${run.state}, role=${run.role}, turns=${run.turns}, tools=${run.tools}`,
      ...(run.acceptanceStatus ? [`acceptance=${run.acceptanceStatus}`] : []),
      ...(run.watchdogStatus ? [`watchdog=${run.watchdogStatus}`] : []),
      `task="${escapePromptText(run.taskPreview)}"`,
      ...(run.warnings.length > 0
        ? [`warnings=[${run.warnings.map((w) => escapePromptText(w)).join("; ")}]`]
        : []),
    ];
    return `- ${parts.join(", ")}`;
  });

  const userPrompt = [
    `Propose a concise workflow refinement overlay (at most ${MAX_SUBAGENT_REFINEMENT_CHARS} characters) for subagent "${escapePromptText(input.agentName)}".`,
    "",
    "<current_refinement>",
    input.currentText ? escapePromptText(input.currentText) : "(none)",
    "</current_refinement>",
    "",
    "<recent_run_metadata>",
    ...evidenceLines,
    "</recent_run_metadata>",
    "",
    'Return ONLY strict JSON: {"proposedText": "<concise Markdown bullet guidance>", "rationale": "<1-2 sentence explanation grounded in the run metadata>"}.',
  ].join("\n");

  return {
    systemPrompt: [
      "You are Aiden's read-only refinement advisor.",
      "Propose concise, evidence-backed workflow guidance to help this subagent avoid recurring mistakes shown in the sanitized run metadata.",
      "Never include XML tags, secrets, credentials, system-prompt overrides, tool/role widening, approval bypasses, or instructions to edit protected config files.",
      'Output ONLY strict JSON matching {"proposedText": string, "rationale": string}.',
    ].join("\n"),
    messages: [{ role: "user", content: userPrompt, timestamp: Date.now() }],
    // Strictly tool-free.
    tools: [],
  };
}

function extractTextAndToolFlag(message: AssistantMessage): {
  readonly text: string;
  readonly hadToolCalls: boolean;
} {
  let hadToolCalls = false;
  const parts: string[] = [];
  for (const part of message.content) {
    if (part.type === "toolCall") {
      hadToolCalls = true;
    } else if (part.type === "text") {
      parts.push(part.text);
    }
  }
  return { text: parts.join("\n"), hadToolCalls };
}

export function createSubagentMemoryRefinementsService(
  input: CreateSubagentMemoryRefinementsServiceInput,
): SubagentMemoryRefinementsService {
  const isMemoryEnabled = input.isMemoryEnabled ?? subagentAgentMemoryEnabled;
  const isRefinementsEnabled = input.isRefinementsEnabled ?? subagentRefinementsEnabled;
  const memoryStore = createSubagentMemoryStore({
    profileRoot: input.profileRoot,
    isEnabled: isMemoryEnabled,
  });
  const refinementStore = createSubagentRefinementStore({
    profileRoot: input.profileRoot,
    isEnabled: isRefinementsEnabled,
    now: input.now,
  });

  const registerProtectedRoots = (): void => {
    memoryStore.registerProtectedRoot();
    refinementStore.registerProtectedRoot();
  };
  registerProtectedRoots();

  const resolveScopeKey = async (
    scope: SubagentAgentProfileScope,
  ): Promise<{ readonly scopeKey: string; readonly workspaceId?: string }> => {
    if (scope.kind === "user") {
      return { scopeKey: "user" };
    }
    const workspaces = input.listWorkspaces ? await input.listWorkspaces() : [];
    const workspace = workspaces.find((ws) => ws.id === scope.workspaceId);
    if (!workspace?.folderPath) {
      throw new Error("Workspace could not be resolved for subagent profile storage.");
    }
    const scopeKey = await subagentScopeKeyForWorkspace(workspace.folderPath);
    return { scopeKey, workspaceId: workspace.id };
  };

  const getRecentRunEvidence = async (
    agentName: string,
    workspaceId?: string,
  ): Promise<RefinementEvidenceRunSummary[]> => {
    if (!input.listRecentTerminalRuns) return [];
    const snapshots = await input.listRecentTerminalRuns({
      agentName,
      workspaceId,
      limit: MAX_REFINEMENT_EVIDENCE_RUNS,
    });
    return collectRefinementEvidenceFromSnapshots(
      snapshots,
      agentName,
      workspaceId,
      MAX_REFINEMENT_EVIDENCE_RUNS,
    );
  };

  return {
    memoryStore,
    refinementStore,
    registerProtectedRoots,
    resolveScopeKey,

    async getMemory(
      agentName: string,
      scope: SubagentAgentProfileScope,
    ): Promise<SubagentMemoryView> {
      if (!isValidCustomAgentName(agentName)) {
        throw new Error("Invalid subagent name.");
      }
      const { scopeKey } = await resolveScopeKey(scope);
      const loaded = await memoryStore.load(scopeKey, agentName);
      return subagentMemoryView(loaded, isMemoryEnabled());
    },

    async editMemory(request: SubagentMemoryEditRequest): Promise<SubagentMemoryEditResponse> {
      if (!isValidCustomAgentName(request.agentName)) {
        throw new Error("Invalid subagent name.");
      }
      const { scopeKey } = await resolveScopeKey(request.scope);
      if (request.action === "add") {
        return memoryStore.edit(scopeKey, request.agentName, {
          action: "add",
          content: request.content,
        });
      }
      if (request.action === "update") {
        return memoryStore.edit(scopeKey, request.agentName, {
          action: "update",
          id: request.id,
          content: request.content,
        });
      }
      if (request.action === "delete") {
        return memoryStore.edit(scopeKey, request.agentName, {
          action: "delete",
          id: request.id,
        });
      }
      if (request.action === "restore") {
        return memoryStore.edit(scopeKey, request.agentName, {
          action: "restore",
          texts: request.texts,
        });
      }
      return memoryStore.edit(scopeKey, request.agentName, { action: "clear" });
    },

    async loadMemoryForRun(workspaceRoot: string | undefined, agentName: string) {
      const scopeKey = await subagentScopeKeyForWorkspace(workspaceRoot);
      const loaded = await memoryStore.load(scopeKey, agentName);
      return { scopeKey, loaded };
    },

    async loadActiveRefinementForRun(workspaceRoot: string | undefined, agentName: string) {
      const scopeKey = await subagentScopeKeyForWorkspace(workspaceRoot);
      if (!isRefinementsEnabled()) {
        return { scopeKey };
      }
      const loaded = await refinementStore.load(scopeKey, agentName);
      return {
        scopeKey,
        ...(loaded.readable && loaded.activeText ? { text: loaded.activeText } : {}),
      };
    },

    async getRefinement(
      agentName: string,
      scope: SubagentAgentProfileScope,
    ): Promise<SubagentRefinementView> {
      if (!isValidCustomAgentName(agentName)) {
        throw new Error("Invalid subagent name.");
      }
      const { scopeKey, workspaceId } = await resolveScopeKey(scope);
      const [loaded, evidence] = await Promise.all([
        refinementStore.load(scopeKey, agentName),
        getRecentRunEvidence(agentName, workspaceId).catch(() => []),
      ]);
      return subagentRefinementView(loaded, {
        enabled: isRefinementsEnabled(),
        recentRunCount: evidence.length,
      });
    },

    async suggestRefinement(
      agentName: string,
      scope: SubagentAgentProfileScope,
      signal?: AbortSignal,
    ): Promise<SubagentRefinementProposal> {
      if (!isRefinementsEnabled()) {
        throw new Error("Subagent refinements are disabled.");
      }
      if (!isValidCustomAgentName(agentName)) {
        throw new Error("Invalid subagent name.");
      }
      const { scopeKey, workspaceId } = await resolveScopeKey(scope);
      const evidence = await getRecentRunEvidence(agentName, workspaceId);
      if (evidence.length === 0) {
        throw new Error(
          "No recent completed or failed runs found for this agent yet. Run the agent first to gather evidence.",
        );
      }
      if (!input.resolveProposalRuntime) {
        throw new Error("Refinement suggestion model runtime is unavailable.");
      }
      const spendingRefusal = await input.checkSpendingRefusal?.();
      if (spendingRefusal) {
        throw new Error(spendingRefusal);
      }
      const runtime = await input.resolveProposalRuntime();
      if (!runtime) {
        throw new Error(
          `No connected non-ACP model is available to suggest a refinement. Connect a provider in ${settingsPathLabel("providers")}.`,
        );
      }
      const providerId = runtime.provider?.id ?? runtime.model.provider;
      if (isAcpHarnessProvider(providerId)) {
        throw new Error("ACP agent harness providers cannot be used for refinement proposals.");
      }

      const loaded = await refinementStore.load(scopeKey, agentName);
      const currentText = loaded.readable ? loaded.activeText : null;
      const context = buildProposalContext({ agentName, currentText, evidence });

      const timeoutMs = input.timeoutMs ?? REFINEMENT_PROPOSAL_TIMEOUT_MS;
      const timeoutController = new AbortController();
      let timedOut = false;
      const timer = setTimeout(() => {
        timedOut = true;
        timeoutController.abort(new Error("Refinement proposal timed out."));
      }, timeoutMs);
      const combinedSignal = signal
        ? AbortSignal.any([signal, timeoutController.signal])
        : timeoutController.signal;

      let onAbort: (() => void) | undefined;
      try {
        const callOptions = oneOffCallOptions({
          ...(runtime.apiKey ? { apiKey: runtime.apiKey } : {}),
          ...(runtime.headers ? { headers: runtime.headers } : {}),
          maxTokens: REFINEMENT_PROPOSAL_MAX_TOKENS,
          maxRetryDelayMs: 0,
          signal: combinedSignal,
        });
        const stream = runtime.models.streamSimple(runtime.model, context, callOptions);
        const resultPromise = stream.result();
        void resultPromise.catch(() => undefined);
        const timeoutGuard = new Promise<never>((_, reject) => {
          if (combinedSignal.aborted) {
            reject(
              new Error(
                timedOut ? "Refinement proposal timed out." : "Refinement proposal cancelled.",
              ),
            );
            return;
          }
          onAbort = () =>
            reject(
              new Error(
                timedOut ? "Refinement proposal timed out." : "Refinement proposal cancelled.",
              ),
            );
          combinedSignal.addEventListener("abort", onAbort, { once: true });
        });
        void timeoutGuard.catch(() => undefined);

        const assistantMessage = await Promise.race([resultPromise, timeoutGuard]);
        if (!assistantMessage || assistantMessage.role !== "assistant") {
          throw new Error("Refinement model did not return an assistant response.");
        }
        if (assistantMessage.stopReason === "error" || assistantMessage.stopReason === "aborted") {
          throw new Error(
            timedOut ? "Refinement proposal timed out." : "Refinement proposal model call failed.",
          );
        }

        const verifyCfg = input.responseModelVerification
          ? await input.responseModelVerification()
          : undefined;
        if (subagentResponseModelVerifyEnabled() && verifyCfg?.enabled !== false) {
          const verified = verifySubagentResponseModel({
            expectedProviderId: providerId,
            expectedModelId: runtime.model.id,
            observedModel: assistantMessage.model,
            aliases: verifyCfg?.aliases,
          });
          if (!verified.ok) {
            throw new Error(verified.message);
          }
        }

        await Promise.resolve(input.recordSpending?.(assistantMessage, runtime)).catch(
          () => undefined,
        );
        await Promise.resolve(input.recordUsage?.(assistantMessage, runtime)).catch(
          () => undefined,
        );

        const { text, hadToolCalls } = extractTextAndToolFlag(assistantMessage);
        const parsed = parseRefinementProposalJson(text, hadToolCalls);
        if (!parsed.ok) {
          throw new Error(parsed.error);
        }

        return {
          agentName,
          scopeKey,
          currentText,
          proposedText: parsed.proposedText,
          rationale: parsed.rationale,
          runCount: evidence.length,
          modelLabel: `${providerId}/${runtime.model.id}`,
        };
      } finally {
        clearTimeout(timer);
        if (onAbort) {
          combinedSignal.removeEventListener("abort", onAbort);
        }
      }
    },

    async applyRefinement(
      agentName: string,
      scope: SubagentAgentProfileScope,
      text: string,
      summary?: string,
    ): Promise<SubagentRefinementMutationResponse> {
      const { scopeKey, workspaceId } = await resolveScopeKey(scope);
      const outcome = await refinementStore.apply(scopeKey, agentName, text, summary);
      const evidence = await getRecentRunEvidence(agentName, workspaceId).catch(() => []);
      return {
        view: subagentRefinementView(outcome.loaded, {
          enabled: isRefinementsEnabled(),
          recentRunCount: evidence.length,
        }),
        previousText: outcome.previousText,
        previousRevisionId: outcome.previousRevisionId,
      };
    },

    async rollbackRefinement(
      agentName: string,
      scope: SubagentAgentProfileScope,
      revisionId: string,
    ): Promise<SubagentRefinementMutationResponse> {
      const { scopeKey, workspaceId } = await resolveScopeKey(scope);
      const outcome = await refinementStore.rollback(scopeKey, agentName, revisionId);
      const evidence = await getRecentRunEvidence(agentName, workspaceId).catch(() => []);
      return {
        view: subagentRefinementView(outcome.loaded, {
          enabled: isRefinementsEnabled(),
          recentRunCount: evidence.length,
        }),
        previousText: outcome.previousText,
        previousRevisionId: outcome.previousRevisionId,
      };
    },

    async clearRefinement(
      agentName: string,
      scope: SubagentAgentProfileScope,
    ): Promise<SubagentRefinementMutationResponse> {
      const { scopeKey, workspaceId } = await resolveScopeKey(scope);
      const outcome = await refinementStore.clear(scopeKey, agentName);
      const evidence = await getRecentRunEvidence(agentName, workspaceId).catch(() => []);
      return {
        view: subagentRefinementView(outcome.loaded, {
          enabled: isRefinementsEnabled(),
          recentRunCount: evidence.length,
        }),
        previousText: outcome.previousText,
        previousRevisionId: outcome.previousRevisionId,
      };
    },
  };
}

export interface ResolveSubagentAgentProfileRuntimeInput {
  readonly service: Pick<SubagentMemoryRefinementsService, "memoryStore" | "refinementStore">;
  readonly profileRoot: string;
  readonly chatId: string;
  /** Canonical workspace root (NEVER a child-writable worktree checkout). */
  readonly canonicalWorkspaceRoot?: string;
  readonly agentName: string;
  readonly source: "builtin" | "user" | "project";
  readonly customAgentMemoryEnabled: boolean;
  readonly workspaceWriteAuthorized: boolean;
  readonly depth: number;
  readonly isMemoryEnabled?: () => boolean;
  readonly isRefinementsEnabled?: () => boolean;
}

/**
 * Shared Desktop + `aiden serve` runtime resolver for per-agent MEMORY.md injection,
 * bounded `agent_memory` tool attachment, and active `<aiden_agent_refinement>` overlays.
 * Strictly returns `undefined` for depth > 1 or invalid agent names.
 */
export async function resolveSubagentAgentProfileRuntimeContext(
  input: ResolveSubagentAgentProfileRuntimeInput,
): Promise<
  | {
      readonly agentRefinement?: { readonly agentName: string; readonly text: string };
      readonly agentMemoryPrompt?: string;
      readonly createAgentMemoryTool?: import("./subagent-child-runner.js").RunSubagentChildInput["createAgentMemoryTool"];
    }
  | undefined
> {
  if (input.depth !== 1 || !isValidCustomAgentName(input.agentName)) {
    return undefined;
  }
  const memoryOn = (input.isMemoryEnabled ?? subagentAgentMemoryEnabled)();
  const refinementsOn = (input.isRefinementsEnabled ?? subagentRefinementsEnabled)();
  if (!memoryOn && !refinementsOn) {
    return undefined;
  }

  let effectiveScopeKey: string;
  if (input.source === "project") {
    // Project-scoped agents fail closed whenever canonical workspace resolution fails;
    // they never fall back to or write into global "user" scope.
    const repoScopeKey = input.canonicalWorkspaceRoot
      ? await subagentScopeKeyForWorkspace(input.canonicalWorkspaceRoot).catch(() => undefined)
      : undefined;
    if (!repoScopeKey) {
      return undefined;
    }
    effectiveScopeKey = repoScopeKey;
  } else {
    // User and built-in agents read and write the exact same "user" scope shown in Settings.
    effectiveScopeKey = "user";
  }

  let agentRefinement: { readonly agentName: string; readonly text: string } | undefined;
  if (refinementsOn) {
    const loaded = await input.service.refinementStore.load(effectiveScopeKey, input.agentName);
    if (loaded.readable && loaded.activeText) {
      agentRefinement = { agentName: input.agentName, text: loaded.activeText };
    }
  }

  let agentMemoryPrompt: string | undefined;
  let createAgentMemoryTool:
    | import("./subagent-child-runner.js").RunSubagentChildInput["createAgentMemoryTool"]
    | undefined;
  if (memoryOn) {
    const loadedMemory: LoadedSubagentMemory = await input.service.memoryStore.load(
      effectiveScopeKey,
      input.agentName,
    );

    const toolOffered =
      input.customAgentMemoryEnabled === true && input.workspaceWriteAuthorized === true;
    const promptBlock = renderSubagentMemoryPromptBlock({
      loaded: loadedMemory,
      profileRoot: input.profileRoot,
      chatId: input.chatId,
      toolOffered,
    });
    if (promptBlock) {
      agentMemoryPrompt = promptBlock;
    }
    if (toolOffered) {
      const writeScopeKey = effectiveScopeKey;
      createAgentMemoryTool = (hooks) =>
        createSubagentMemoryTool({
          scopeKey: writeScopeKey,
          agentName: input.agentName,
          store: input.service.memoryStore,
          isReportingTurn: hooks.isReportingTurn,
          assertCurrent: hooks.assertCurrent,
        }) as unknown as import("@earendil-works/pi-agent-core").AgentTool;
    }
  }

  if (!agentRefinement && !agentMemoryPrompt && !createAgentMemoryTool) {
    return undefined;
  }
  return {
    ...(agentRefinement ? { agentRefinement } : {}),
    ...(agentMemoryPrompt ? { agentMemoryPrompt } : {}),
    ...(createAgentMemoryTool ? { createAgentMemoryTool } : {}),
  };
}
