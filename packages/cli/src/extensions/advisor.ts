/**
 * Advisor for daemon chats: reuses Aiden's AdvisorRuntime core
 * (main/services/advisor-runtime.ts, bundled straight from the desktop
 * source) — the same one-consultation-per-response, tool-free second opinion as the desktop —
 * with the model runtime resolved through pi's extension ModelRegistry
 * instead of the Electron provider stores. The desktop builds one runtime per
 * response; the CLI registers one delegating tool and refreshes the
 * underlying consultation at every turn boundary (before_agent_start),
 * preserving the once-per-response semantics.
 */

import type { ResolvedModelRuntime } from "../../../../main/services/model-runtime.js";
import { recordUsage, recordUsageRecord } from "../usage-ledger.ts";
import type { AssistantMessage } from "@earendil-works/pi-ai";
import { join } from "node:path";
import type { ExtensionFactory } from "@earendil-works/pi-coding-agent";
import { type Api, type Model } from "@earendil-works/pi-ai";
import { Type } from "typebox";
import { AdvisorAttemptStore } from "../../../../main/services/advisor-attempt-store.js";
import type {
  AdvisorCandidate,
  AdvisorExtensionInput,
  AdvisorGenerationScope,
} from "../../../../main/services/advisor-runtime.js";
import { GENERATION_THINKING_LEVELS } from "../../../../renderer/shared/generation-thinking.js";
import {
  asModelRuntimeContext,
  liveMessages as projectLiveMessages,
  resolveRuntimeFromContext,
  type ModelRuntimeContext,
} from "../pi-bridge/model-runtime.ts";
import {
  composeCliAuthorityChecks,
  getCliModelRuntimeAuthority,
  type CliAuthorityCheck,
} from "../cli-agents-instructions.ts";

const DEFAULT_EFFORTS = GENERATION_THINKING_LEVELS.filter((level) => level !== "off");

function candidatesFromContext(ctx: ModelRuntimeContext): AdvisorCandidate[] {
  const scoped = (ctx.scopedModels ?? []).map((scopedModel) => scopedModel.model);
  const models = [...(scoped.length > 0 ? scoped : ctx.model ? [ctx.model] : [])];
  const unique = new Map<string, Model<Api>>();
  for (const model of models) {
    if (model) unique.set(`${model.provider}/${model.id}`, model);
  }
  return [...unique.values()].map((model) => ({
    providerId: model.provider,
    providerLabel: model.provider,
    modelId: model.id,
    modelLabel: model.name || model.id,
    efforts: DEFAULT_EFFORTS,
  }));
}

/** Structural surface the CLI needs from the lazily loaded AdvisorRuntime. */
interface VendorAdvisorRuntime {
  extensionForGeneration(input: AdvisorExtensionInput): Promise<{
    id: string;
    systemPrompt?: string;
    tools?: ReadonlyArray<{
      execute: (id: string, params: unknown, signal?: AbortSignal) => Promise<unknown>;
    }>;
  } | null>;
}

export function createAdvisorInlineExtension(context: {
  agentDir: string;
  assertAuthority?: CliAuthorityCheck;
}): { name: string; factory: ExtensionFactory } {
  const attempts = new AdvisorAttemptStore({ root: () => join(context.agentDir, "advisor") });
  let runtime: VendorAdvisorRuntime | undefined;
  // Each turn's before_agent_start ctx is the resolution source.
  let turnContext: ModelRuntimeContext | undefined;
  const effectiveAuthority = () =>
    composeCliAuthorityChecks(
      getCliModelRuntimeAuthority(turnContext?.modelRegistry),
      context.assertAuthority,
    );
  const ensureRuntime = async (): Promise<VendorAdvisorRuntime> => {
    if (runtime) return runtime;
    // Loaded on first use so sessions that never consult the advisor skip
    // evaluating the runtime; esbuild emits it as its own shared chunk.
    const module = (await import("../../../../main/services/advisor-runtime.js")) as unknown as {
      AdvisorRuntime: new (dependencies: Record<string, unknown>) => VendorAdvisorRuntime;
    };
    runtime = new module.AdvisorRuntime({
      attempts,
      listCandidates: async () => {
        return turnContext ? candidatesFromContext(turnContext) : [];
      },
      resolveRuntime: async (providerId: string, modelId: string, signal?: AbortSignal) => {
        if (!turnContext) throw new Error("The session context is unavailable.");
        return resolveRuntimeFromContext(turnContext, providerId, modelId, {
          assertAuthority: context.assertAuthority,
          signal,
        });
      },
      recordUsage: async (
        message: AssistantMessage,
        _runtime: ResolvedModelRuntime,
        attemptId: string,
      ) => recordUsage(context.agentDir, "advisor", message, attemptId),
      recordUnreportedUsage: async (
        runtime: ResolvedModelRuntime,
        status: "failed" | "cancelled",
        attemptId: string,
      ) =>
        recordUsageRecord(
          context.agentDir,
          {
            source: "advisor",
            providerId: runtime.provider.id,
            providerLabel: runtime.provider.label,
            modelId: runtime.model.id,
            modelLabel: runtime.model.name,
            local: /^(ollama|lmstudio)$/.test(runtime.provider.id),
            status,
            tokens: null,
            costStatus: "unavailable",
          },
          attemptId,
        ),
    });
    return runtime;
  };

  const scope: AdvisorGenerationScope = {
    usageSource: "chat",
    bot: false,
    child: false,
    rendererOwner: true,
    excluded: false,
  };

  let currentTurn:
    | {
        tool: { execute: (id: string, params: unknown, signal?: AbortSignal) => Promise<unknown> };
        prompt: string;
      }
    | undefined;

  const factory: ExtensionFactory = (pi) => {
    pi.on("before_agent_start", async (event, ctx) => {
      const advisorContext = asModelRuntimeContext(ctx);
      turnContext = advisorContext;
      const input: AdvisorExtensionInput = {
        scope,
        executor: advisorContext.model
          ? { providerId: advisorContext.model.provider, modelId: advisorContext.model.id }
          : { providerId: "", modelId: "" },
        executorTools: [],
        getLiveMessages: () => projectLiveMessages(advisorContext),
        // Headless sessions have no one to ask, so the reviewer must be named.
        requestQuestionnaire: undefined,
      };
      const extension = await (await ensureRuntime()).extensionForGeneration(input);
      const advisorTool = extension?.tools?.[0] as
        | { execute: (id: string, params: unknown, signal?: AbortSignal) => Promise<unknown> }
        | undefined;
      if (!extension || !advisorTool) {
        currentTurn = undefined;
        return;
      }
      currentTurn = { tool: advisorTool, prompt: extension.systemPrompt ?? "" };
      const promptBlock = currentTurn.prompt.trim();
      return promptBlock ? { systemPrompt: `${event.systemPrompt}\n\n${promptBlock}` } : undefined;
    });
    pi.registerTool({
      name: "advisor",
      label: "Advisor",
      description:
        "Request one tool-free second opinion from another model. Call it only when the user explicitly named the reviewer, and pass both providerId and modelId. This server cannot ask the user to choose: a call without both IDs returns without a consultation.",
      parameters: Type.Object({
        providerId: Type.Optional(Type.String({ minLength: 1, maxLength: 256 })),
        modelId: Type.Optional(Type.String({ minLength: 1, maxLength: 256 })),
        // Same literal union as the desktop tool: enables constrained
        // sampling on providers that support it; the runtime filters
        // unknown efforts to its default, matching desktop behavior.
        effort: Type.Optional(Type.Union(DEFAULT_EFFORTS.map((effort) => Type.Literal(effort)))),
      }),
      executionMode: "sequential" as const,
      execute: async (toolCallId, params, signal) => {
        const assertAuthority = effectiveAuthority();
        await assertAuthority?.(signal);
        const turn = currentTurn;
        if (!turn) {
          return {
            content: [
              { type: "text" as const, text: "The advisor is unavailable for this response." },
            ],
            details: { status: "blocked" },
          };
        }
        const result = (await turn.tool.execute(toolCallId, params, signal)) as {
          content: Array<{ type: "text"; text: string }>;
          details: unknown;
        };
        await assertAuthority?.(signal);
        return result;
      },
    });
  };

  // Not built via the bridge: the advisor tool is per-turn dynamic, so this
  // factory manages registration itself while keeping the InlineExtension shape.
  return { name: "aiden-advisor", factory };
}
