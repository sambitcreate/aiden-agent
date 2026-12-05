// Electron main singleton owning per-agent MEMORY.md and evidence-backed
// refinement overlays (Track C, Slice C2).

import { app } from "electron";
import type { SubagentRunSnapshotV2 } from "../../../renderer/shared/subagent-runs.js";
import { isAcpHarnessProvider } from "../../../renderer/shared/acp-harness.js";
import { chatStore } from "../chat-store.js";
import { configStore } from "../config-store.js";
import { resolveModelRuntime } from "../model-runtime.js";
import { listConfiguredProviders } from "../provider-list-main.js";
import { spending } from "../spending-main.js";
import { responseCostUsd, spendCounts } from "../spending-service.js";
import { assistantUsageRecord } from "../usage-accounting.js";
import { usageStore } from "../usage-store.js";
import { workspaceApplicationService } from "../workspace-application-service-main.js";
import {
  createSubagentMemoryRefinementsService,
  resolveSubagentAgentProfileRuntimeContext,
  type SubagentMemoryRefinementsService,
} from "./agent-refinement-service.js";
import { subagentResponseModelVerifyEnabled } from "./feature-flag.js";
import { parseSubagentModelSettings } from "./subagent-model-selection.js";
import { subagentRunStore } from "./subagent-run-store.js";

const REFINEMENT_SPENDING_OWNER = { kind: "chat" as const, id: "settings:subagent-refinement" };
const MAX_CHATS_SCANNED_FOR_EVIDENCE = 40;

let service: SubagentMemoryRefinementsService | undefined;

async function resolveProposalRuntime() {
  const settings = await configStore.getSettings().catch(() => undefined);
  const subagentModels = parseSubagentModelSettings(settings?.subagentModels);
  const candidates: Array<{ providerId: string; modelId: string }> = [];

  if (subagentModels?.defaultModel) {
    const slash = subagentModels.defaultModel.indexOf("/");
    if (slash > 0) {
      candidates.push({
        providerId: subagentModels.defaultModel.slice(0, slash),
        modelId: subagentModels.defaultModel.slice(slash + 1),
      });
    }
  }
  for (const stop of settings?.agentSlider?.stops ?? []) {
    if (stop.providerId && stop.model) {
      candidates.push({ providerId: stop.providerId, modelId: stop.model });
    }
  }

  const configured = await listConfiguredProviders().catch(() => []);
  for (const provider of configured) {
    if (!provider.hasKey || isAcpHarnessProvider(provider.id)) continue;
    const firstModel = provider.defaultModel || provider.models[0];
    if (firstModel) {
      candidates.push({ providerId: provider.id, modelId: firstModel });
    }
  }

  for (const candidate of candidates) {
    if (!candidate.providerId || !candidate.modelId || isAcpHarnessProvider(candidate.providerId)) {
      continue;
    }
    try {
      const resolved = await resolveModelRuntime(candidate.providerId, candidate.modelId);
      if (!isAcpHarnessProvider(resolved.provider.id)) {
        return resolved;
      }
    } catch {
      // Try next connected non-ACP candidate.
    }
  }
  return undefined;
}

export function getSubagentMemoryRefinementsService(): SubagentMemoryRefinementsService {
  if (!service) {
    service = createSubagentMemoryRefinementsService({
      profileRoot: () => app.getPath("userData"),
      listWorkspaces: async () =>
        (await workspaceApplicationService.list()).flatMap((ws) =>
          ws.folderPath && !ws.noWorkspace ? [{ id: ws.id, folderPath: ws.folderPath }] : [],
        ),
      listRecentTerminalRuns: async ({ workspaceId }) => {
        if (subagentRunStore.selection !== "v2") return [];
        const chats = (await chatStore.list(workspaceId).catch(() => []))
          .filter((chat) => !chat.botId && !chat.owner && !chat.ephemeral)
          .sort((a, b) => b.updatedAt - a.updatedAt)
          .slice(0, MAX_CHATS_SCANNED_FOR_EVIDENCE);
        const snapshots: SubagentRunSnapshotV2[] = [];
        for (const chat of chats) {
          const runs = await subagentRunStore.listByChat(chat.id).catch(() => []);
          for (const run of runs) {
            if (run.version === 2) {
              snapshots.push(run);
            }
          }
        }
        return snapshots;
      },
      resolveProposalRuntime,
      responseModelVerification: async () => {
        const settings = await configStore.getSettings().catch(() => undefined);
        const subagentModels = parseSubagentModelSettings(settings?.subagentModels);
        return {
          enabled:
            subagentResponseModelVerifyEnabled() && subagentModels?.verifyResponseModel !== false,
          ...(subagentModels?.modelResponseAliases
            ? { aliases: subagentModels.modelResponseAliases }
            : {}),
        };
      },
      checkSpendingRefusal: () => spending.refusal(REFINEMENT_SPENDING_OWNER),
      recordSpending: async (message, runtime) => {
        const cost = responseCostUsd(message);
        if (
          cost > 0 &&
          (await spendCounts({
            local: /^(ollama|lmstudio)$/.test(runtime.provider.id),
            provider: runtime.provider,
            models: runtime.models,
          }))
        ) {
          await spending.record(REFINEMENT_SPENDING_OWNER, cost);
        }
      },
      recordUsage: async (message, runtime) => {
        await usageStore.record(
          assistantUsageRecord({
            message,
            provider: runtime.provider,
            model: runtime.model,
            source: "subagent",
          }),
        );
      },
    });
  }
  return service;
}

export function initializeSubagentMemoryRefinementsService(): SubagentMemoryRefinementsService {
  const current = getSubagentMemoryRefinementsService();
  current.registerProtectedRoots();
  return current;
}

export function resolveDesktopSubagentAgentProfileContext(params: {
  readonly chatId: string;
  readonly canonicalWorkspaceRoot?: string;
  readonly agentName: string;
  readonly source: "builtin" | "user" | "project";
  readonly customAgentMemoryEnabled: boolean;
  readonly workspaceWriteAuthorized: boolean;
  readonly depth: number;
}) {
  return resolveSubagentAgentProfileRuntimeContext({
    service: getSubagentMemoryRefinementsService(),
    profileRoot: app.getPath("userData"),
    chatId: params.chatId,
    canonicalWorkspaceRoot: params.canonicalWorkspaceRoot,
    agentName: params.agentName,
    source: params.source,
    customAgentMemoryEnabled: params.customAgentMemoryEnabled,
    workspaceWriteAuthorized: params.workspaceWriteAuthorized,
    depth: params.depth,
  });
}
