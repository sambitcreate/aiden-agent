import { BOT_WORKSPACE_CHATS_TOOL_NAME } from "../../../renderer/shared/bot-workspace-chats.js";
import { botMessageOffer } from "../bot-messages/messages-main.js";
import { botFullComputerLabel } from "../../../renderer/shared/bot-capabilities.js";
// Production candidate tools for durable Bot turns, built by the same legacy
// factories and gates `llm-client.ts` used for Bot generations:
//
// - `buildAgentTools` for MCP connection tools (exact Bot connection ids,
//   strict, no provider-authenticated servers), skills (the Bot-filtered
//   snapshot), web search, Computer Use and the subagent tool;
// - the Bot file router, the pinned shell, the Bot routine tool and
//   `suggest_connection`;
// - `share_image` and companion vision `inspect_image` through the durable
//   bindings in `bot-tool-candidates.ts`;
// - the Bot's own browser (`bot-browser-tools.ts`): the `browser` gateway and
//   the browser tools without page scripts or recording;
// - the Bot's own computer (`bot-computers/computer-tool.ts`): `computer` and
//   `computer_shell`, when the Bot has the capability and a computer;
// - the cards a person answers: `ask_user_question`, `hand_off` and `sign_in`.
//
// Policy is applied afterwards by `bot-tool-assembly.ts`. This module only
// builds; it never decides what a Bot may use.

import type { AgentTool } from "@earendil-works/pi-agent-core";
import type { BotHandoffTarget } from "../../../renderer/shared/bot-handoffs.js";
import { compactionEngineFrom } from "../../../renderer/shared/compaction.js";
import { resolveBotRuntimeSkills } from "../bot-capability-services-main.js";
import type { BotConnectionDismissalStore } from "../bot-connection-dismissals.js";
import type { BotFileToolLocation } from "../bot-file-tool-router.js";
import {
  resolveBotRuntimeApprovedRoots,
  resolveBotRuntimeCatalogSnapshot,
} from "../bot-runtime-authority-main.js";
import {
  connectionSourceIdFor,
  isBotConnectionReady,
} from "../bot-runtime-tools/suggest-connection.js";
import { buildPinnedCodingTools } from "../coding-tools.js";
import { createComputerUseController } from "../computer-use/runtime.js";
import { computerUseSupported } from "../computer-use/platform.js";
import { computerUseStatus } from "../computer-use/status.js";
import type { ComputerUseController } from "../computer-use/controller.js";
import { COMPUTER_USE_TOOL_NAME } from "../computer-use/tool.js";
import { chatStore } from "../chat-store.js";
import { configStore } from "../config-store.js";
import { planActionGate } from "../approval-gate/gate.js";
import { effectiveApprovalMode } from "../../../renderer/shared/approval-mode.js";
import { app, logger } from "../../platform.js";
import { mcpPresetKeyBinding } from "../mcp-credential-cleanup-core.js";
import { hasOAuthTokens } from "../mcp-oauth.js";
import { presetSecretId } from "../mcp-presets.js";
import { mcpAgentToolIdentity } from "../mcp-tool-identity.js";
import { secrets } from "../secrets.js";
import { resolveBotModelRuntime } from "../model-runtime.js";
import { skillRegistry } from "../skill-registry-main.js";
import { inheritedSubagentReadToolCeiling } from "../subagents/capability-profile.js";
import { subagentsAllowedForGeneration } from "../subagents/eligibility.js";
import { subagentHealthMetrics } from "../subagents/subagent-health-metrics.js";
import { SubagentSupervisor } from "../subagents/subagent-supervisor.js";
import { subagentTranscriptStore } from "../subagents/subagent-run-store.js";
import { createSubagentTranscriptFactory } from "../subagents/subagent-transcript-store.js";
import { botSurfaceHooks } from "../agent-surface-hooks.js";
import { createSubagentTool } from "../subagents/subagent-tool.js";
import { buildAgentTools } from "../tools.js";
import { botMcpLiveToolMatchesGrant } from "../bot-tool-authority.js";
import { collectMcpAgentTools } from "../mcp.js";
import { mcpAgentToolDescriptor } from "../mcp-agent-tool-descriptor.js";
import type { BotTurnContext } from "./bot-extension.js";
import type {
  BotAdmission,
  BotCandidateSet,
  BotToolCandidate,
  BotToolSources,
} from "./bot-tool-assembly.js";
import {
  routineNotesCandidate,
  botOpenWorkCandidate,
  eventRoutinesToolSource,
  routinesCandidate,
  proposeSkillCandidate,
  reportProblemCandidate,
  routineTaskIdOfCall,
  shareImageCandidate,
  suggestConnectionCandidate,
  visionCandidate,
} from "./bot-tool-candidates.js";
import { botComputerUseApproval } from "./bot-computer-use-approval.js";
import { botQuestionCandidate } from "./bot-question-tool.js";
import { botQuestions } from "./bot-questions-main.js";
import { botHandoffCandidate } from "./bot-handoff-tool.js";
import { botHandoffs } from "./bot-handoffs-main.js";
import { signInCandidate } from "./bot-sign-in-tool.js";
import { wakeUpCandidate } from "../bot-wake-ups/wake-up-candidate.js";
import { createBotToolFacts, type BotToolFactsWithSkills } from "./bot-tool-facts.js";
import { botTurnAttended, SUBAGENT_TOOL } from "./bot-tool-policy.js";
import { isBrowserToolName } from "../browser-tools.js";
import { botBrowser } from "./bot-browser-main.js";
import { BOT_BROWSER_GATEWAY_TOOL } from "./bot-tool-disclosure.js";
import { botComputerAction } from "./bot-computer-approval.js";
import {
  botComputerCandidates,
  botHasComputer as hasOwnComputer,
} from "./bot-computer-candidates.js";
import {
  createBotComputerToolState,
  type BotComputerToolState,
} from "../bot-computers/computer-tool.js";
import { BOT_COMPUTER_SHELL_TOOL_NAME, BOT_COMPUTER_TOOL_NAME } from "../bot-computers/types.js";
import { botOwnWrites } from "../bot-routine-events/own-writes.js";
import { botFileCandidates } from "./bot-file-candidates.js";
import { botExecutionScope } from "./bot-execution.js";
import { botSubagentReplyClocks } from "./bot-subagent-reply-clocks.js";
import { createBotRunAccess } from "./bot-run-access.js";
import { botAccessRequestCandidate, botSavedLocationForCall } from "./bot-access-request-tool.js";
import { botAccessRequests } from "./bot-access-requests-main.js";
import { botAccessPrivateRoots, resolveBotAccessTarget } from "./bot-access-target.js";
import { aidenConfigDir } from "../aiden-config-dir.js";
import os from "node:os";
import { proposePlanCandidate, planStepCandidate, type BotPlanToolDeps } from "./bot-plan-tools.js";
import { createAidenUsageTool } from "../aiden-utility-tools.js";
import { createBotListRulesTool } from "./bot-rules-tool.js";

export const botRunAccess = createBotRunAccess({ now: Date.now });

const BOT_HOME_LOCATION_ID = "builtin.bot_home.v1";

export interface BotToolSourceDeps {
  /** The Bot's canonical chat (owner of subagent runs and Computer Use opt-in). */
  canonicalChatId(botId: string): Promise<string>;
  /** Whether the Bot's resolved model takes images. */
  imageInput(botId: string): Promise<boolean>;
  /** A fresh admission, used by tools that revalidate during their own effect. */
  admit(botId: string): Promise<BotAdmission>;
  policyRevision(botId: string): Promise<string>;
  dismissals: Pick<BotConnectionDismissalStore, "isDismissed">;
  /**
   * The Bot's own Custom access leaves this connection out: the same check its
   * connect card uses, so the tool and the card agree on "Add to this Bot".
   */
  botLacksConnection?(botId: string, sourceId: string): Promise<boolean>;
  /** The Bot's name, for what its browser tells the person. */
  botName?(botId: string): Promise<string | undefined>;
  /** Desktop-only plan cards and coverage. The CLI does not supply this port. */
  planTools?: BotPlanToolDeps;
  folderOffer?(botId: string, path: string): Promise<{ count: number } | undefined>;
}

type ProductionFacts = BotToolFactsWithSkills;

export async function botFileLocations(admission: BotAdmission): Promise<BotFileToolLocation[]> {
  const authority = admission.authority;
  const locations: BotFileToolLocation[] = [];
  if (authority.files.botHome) {
    locations.push({
      id: BOT_HOME_LOCATION_ID,
      label: "Bot folder",
      root: authority.workingDirectory,
      expectedIdentity: authority.managedHome.incarnation,
    });
  }
  if (authority.files.fullMac) {
    locations.push({
      id: authority.files.fullMac.sourceId,
      label: botFullComputerLabel(process.platform),
      root: "/",
    });
  }
  for (const { device, inode, ...location } of await resolveBotRuntimeApprovedRoots(authority)) {
    locations.push({ ...location, expectedIdentity: { device, inode } });
  }
  return locations;
}

/** Whether a suggested plugin is set up, switched on, and signed in (the connect card's "Connected" state). */
export function isConnected(pluginId: string): Promise<boolean> {
  return isBotConnectionReady(pluginId, {
    listServers: () => configStore.listMcpServers(),
    hasPresetKey: async (server) =>
      Boolean(
        await secrets.getOrBindLegacyProviderKey(
          presetSecretId(server.id),
          mcpPresetKeyBinding(server),
        ),
      ),
    hasOAuthTokens: (server, preset) =>
      hasOAuthTokens({
        ...server,
        url: server.url ?? (preset.transport === "http" ? preset.url : undefined),
      }),
  });
}

/** Where a call a rule handed to the person would have acted: the Bot's own browser or computer, else nowhere. */
export function ruleHandoffTarget(toolName: string): BotHandoffTarget | undefined {
  if (toolName === BOT_BROWSER_GATEWAY_TOOL || isBrowserToolName(toolName)) return "browser";
  if (toolName === BOT_COMPUTER_TOOL_NAME || toolName === BOT_COMPUTER_SHELL_TOOL_NAME)
    return "computer";
  return undefined;
}

// Routine services load lazily: they import the scheduler, which must not
// load while the Bot runtime module graph is still initializing.
const routineServices = () => import("../scheduled-bot-routines-main.js");
const proposalServices = () => import("../bot-routine-proposals-main.js");
const eventRoutineServices = () => import("../bot-routine-events/sources-main.js");

const botRoutineToolDependencies: Omit<
  Parameters<typeof routinesCandidate>[1],
  "ownerStarted" | "readOutside"
> = {
  list: async (botId) => (await routineServices()).botRoutineService.list(botId),
  create: async (botId, input) =>
    (await routineServices()).botRoutineService.create({
      botId,
      name: input.name,
      prompt: input.prompt,
      schedule: input.schedule,
      enabled: true,
      modelAuthoredPrompt: true,
    }),
  enable: async (botId, routineId, patch) =>
    (await routineServices()).botRoutineService.enable(botId, routineId, patch),
  update: async (botId, routineId, patch) =>
    (await routineServices()).botRoutineService.updateDirect(botId, routineId, patch),
  pause: async (botId, routineId) =>
    (await routineServices()).botRoutineService.pause(botId, routineId),
  propose: async (botId, input, append, entries) => {
    const outcome = await (
      await proposalServices()
    ).botRoutineProposals.propose(botId, input, append, entries);
    return outcome.ok ? { ok: true, proposalId: outcome.proposal.proposalId } : outcome;
  },
  revise: async (botId, proposalId, input, append, entries) => {
    const outcome = await (
      await proposalServices()
    ).botRoutineProposals.revise(botId, proposalId, input, append, entries);
    return outcome.ok
      ? { ok: true, proposalId: outcome.proposal.proposalId, replaced: outcome.replaced }
      : outcome;
  },
  withdraw: async (botId, proposalId, append, entries) =>
    (await proposalServices()).botRoutineProposals.withdraw(botId, proposalId, append, entries),
  pending: async (botId) => (await proposalServices()).botRoutineProposals.pending(botId),
  eventRoutines: eventRoutinesToolSource(async () => {
    const services = await eventRoutineServices();
    return { store: services.botEventRoutines, changed: services.botEventRoutinesChanged };
  }),
  recentDecisions: async (botId) =>
    (await proposalServices()).botRoutineProposals.recentDecisions(botId),
};

const lazyRoutineNotes = {
  set: async (botId: string, taskId: string, key: unknown, value: unknown) =>
    (await routineServices()).botRoutineNotes.set(botId, taskId, key, value),
  delete: async (botId: string, taskId: string, key: unknown) =>
    (await routineServices()).botRoutineNotes.delete(botId, taskId, key),
};

// Wake-ups reach the scheduler too, so they load lazily as well.
const wakeUpServices = () => import("../bot-wake-ups/wake-ups-main.js");
const lazyWakeUps = {
  set: async (...args: Parameters<import("../bot-wake-ups/wake-ups.js").BotWakeUps["set"]>) =>
    (await wakeUpServices()).botWakeUps.set(...args),
  pending: async (botId: string) => (await wakeUpServices()).botWakeUps.pending(botId),
  cancel: async (botId: string, id: string) =>
    (await wakeUpServices()).botWakeUps.cancel(botId, id),
};

function once<T>(load: () => Promise<T>): () => Promise<T> {
  let value: Promise<T> | undefined;
  return () => (value ??= load());
}

// Bot computers load lazily, and only where the platform has them.
const botComputerServices = () => import("../bot-computers/bot-computers-main.js");
let botComputerToolState: BotComputerToolState | undefined;

/** Whether the Bot has its own computer. Never on Linux or Intel Macs; an unreadable state counts as none. */
async function botHasComputer(botId: string): Promise<boolean> {
  const { botComputers, botComputersEnabled } = await botComputerServices();
  return hasOwnComputer(botId, { enabled: botComputersEnabled, computers: botComputers });
}

export interface BotToolSourcesMain extends BotToolSources {
  /** Close every Bot's Computer Use controller and browser state (app quit). */
  shutdown(): Promise<void>;
  /** Close one Bot's Computer Use controller and browser tabs (Bot deleted). */
  forgetBot(botId: string): Promise<void>;
  /** The Bot's connected-service (MCP) tool names from its newest tool build. */
  mcpToolNames(botId: string): ReadonlySet<string>;
}

export function createBotToolSources(deps: BotToolSourceDeps): BotToolSourcesMain {
  const controllers = new Map<string, ComputerUseController>();

  async function closeController(botId: string): Promise<void> {
    const controller = controllers.get(botId);
    controllers.delete(botId);
    await controller?.close().catch(() => undefined);
  }

  /**
   * The Bot's Computer Use controller: platform support, the global beta, an
   * existing grant (Always allow, or the Bot chat was allowed from a desktop
   * turn) or the Never ask mode, and a ready driver. The durable runtime
   * cannot raise the once-per-chat access card, so outside Never ask an
   * ungranted Bot never gets the tool. A
   * controller lives across the Bot's turns until it is no longer allowed,
   * the Bot is deleted, or the app quits.
   */
  async function computerUseGranted(botId: string): Promise<boolean> {
    const computerUseAllowed = await chatStore.readWithImageReferencesReadOnly(
      await deps.canonicalChatId(botId),
      (chat) => chat?.computerUseAllowed === true,
    );
    const settings = await configStore.getSettings();
    if (!computerUseSupported() || settings.computerUseEnabled !== true) return false;
    // The person's Mac: a grant covers it, or the mode does (Never ask).
    return (
      planActionGate(
        { surface: "bot", access: "ask", mode: effectiveApprovalMode(settings, true) },
        {
          toolName: COMPUTER_USE_TOOL_NAME,
          mac: true,
          macClass: "computer-use",
          consequential: true,
          granted: settings.computerUseAlwaysAllow === true || computerUseAllowed,
        },
      ).outcome === "allow"
    );
  }

  async function computerUseFor(
    botId: string,
    supportsImages: boolean,
  ): Promise<ComputerUseController | undefined> {
    if (!(await computerUseGranted(botId))) {
      await closeController(botId);
      return undefined;
    }
    const status = await computerUseStatus.status({});
    if (!status.ready) {
      logger.warn(
        "bots",
        `Computer Use is allowed for Bot ${botId} but is not ready. ${status.detail}`,
      );
      await closeController(botId);
      return undefined;
    }
    const current = controllers.get(botId);
    if (current && current.lifecycleState !== "closed" && current.lifecycleState !== "poisoned")
      return current;
    const controller = createComputerUseController(`bot:${botId}`, supportsImages);
    controllers.set(botId, controller);
    return controller;
  }

  function subagentCandidate(
    botId: string,
    admission: BotAdmission,
    schema: AgentTool,
  ): BotToolCandidate {
    const authority = admission.authority;
    return {
      tool: schema,
      replay: "unsafe",
      bind: (call) =>
        ({
          ...schema,
          async execute(toolCallId, params, signal, onUpdate) {
            const settings = await configStore.getSettings();
            const execution = botExecutionScope(botId);
            const helpers = execution ? await import("./bot-session-main.js") : undefined;
            const runtime = helpers
              ? await helpers.resolveBotExecutionHelperRuntime(
                  botId,
                  "primary",
                  authority.provider.sourceProviderId,
                  authority.provider.sourceModelId,
                  signal,
                )
              : await resolveBotModelRuntime(
                  authority.provider.sourceProviderId,
                  authority.provider.sourceModelId,
                  signal,
                  authority.chatId,
                );
            // Children belong to this exact parent call, in the Bot's own chat
            // and folder. Nothing is persisted that could relaunch them: the
            // tool is `unsafe`, so a replayed parent call never reruns.
            const supervisor = new SubagentSupervisor({
              compactionEngine: compactionEngineFrom(settings.compactionEngine),
              compactionModelOverrides: settings.compactionModelOverrides,
              generationId: `bot:${botId}:${call.callId}`,
              chatId: await deps.canonicalChatId(botId),
              workspaceId: authority.managedHome.workspaceId,
              runtime,
              ...(helpers
                ? {
                    transformRuntime: (isolated, context) =>
                      helpers.bindBotExecutionHelperRuntime(
                        botId,
                        `subagent:${context.childId}`,
                        isolated,
                        runtime,
                      ),
                  }
                : {}),
              thinkingLevel: execution
                ? (execution.claim.actual === "fallback"
                    ? execution.claim.fallback!
                    : execution.claim.primary
                  ).thinkingLevel
                : "off",
              workspaceRoot: authority.workingDirectory,
              permission: "full",
              inheritedCeiling: authority.files.botHome
                ? inheritedSubagentReadToolCeiling(undefined)
                : [],
              healthMetrics: subagentHealthMetrics,
              // The tools are rebuilt for every task phase, so the clock is held
              // per execution claim: every helper call in this reply shares 60
              // minutes from the first launch.
              policy: { timeLimit: "bot", replyClock: botSubagentReplyClocks.clockFor(botId) },
              // SubagentStop runs the Bot's hooks, in the Bot's folder.
              stopHooks: botSurfaceHooks(botId, authority.workingDirectory, undefined, {
                report: (lines) => logger.info("hooks", `Bot ${botId} hook messages.`, lines),
              }),
              // Each helper's conversation is saved under the Bot's chat and
              // removed with it. Nothing is streamed: no window owns this run.
              transcripts: createSubagentTranscriptFactory(subagentTranscriptStore, {
                onError: (error) =>
                  logger.warn("subagents", "Could not save a Bot helper conversation.", error),
              }),
            });
            return createSubagentTool(supervisor).execute(toolCallId, params, signal, onUpdate);
          },
        }) satisfies AgentTool,
    };
  }

  // The MCP tools each Bot's last candidate build produced; policy facts join
  // grants to these by identity rather than recomputing tool names.
  const builtMcpTools = new Map<string, readonly AgentTool[]>();

  const sources: BotToolSourcesMain = {
    async facts(botId, admission): Promise<ProductionFacts> {
      const authority = admission.authority;
      const catalog = once(() => resolveBotRuntimeCatalogSnapshot(authority));
      const computerGranted = authority.otherCapabilities.some(
        (grant) => grant.kind === "computer",
      );
      return createBotToolFacts({
        admission,
        supportsImages: await deps.imageInput(botId),
        fileLocations: (await botFileLocations(admission)).length,
        hasComputer: computerGranted && (await botHasComputer(botId)),
        catalog: async () => (await catalog()).resources,
        mcpTools: async () => builtMcpTools.get(botId) ?? [],
        liveMcpTools: async () => {
          const servers = (await configStore.listMcpServers()).filter((server) =>
            authority.connections.some(({ sourceId }) => sourceId === server.id),
          );
          // The same live inventory (and reused tool objects) the turn's tools are built from.
          const tools = await collectMcpAgentTools(servers, { strict: true });
          return new Map(
            tools.flatMap((tool) => {
              const descriptor = mcpAgentToolDescriptor(tool);
              return descriptor && mcpAgentToolIdentity(tool)
                ? [[tool.name, descriptor] as const]
                : [];
            }),
          );
        },
        skills: async () => ({
          snapshot: await skillRegistry.snapshotResolved({
            id: authority.managedHome.workspaceId,
            folderPath: authority.workingDirectory,
            permission: "full",
          }),
          resolved: await resolveBotRuntimeSkills(botId),
        }),
      });
    },

    async candidates(botId, admission, facts, turn: BotTurnContext): Promise<BotCandidateSet> {
      const authority = admission.authority;
      const production = facts as ProductionFacts;
      // The candidates are one fixed set per chat, whatever this turn's
      // ingress: a routine, Bot-message or peer turn declares the
      // same tools as a person's turn, so the provider's cached tool list
      // survives a change of ingress. Each call is checked against the run it
      // serves (`botIngressAllowsTool`, `botToolVerdict`) before it runs.
      const routineRun = turn.requestId?.startsWith("routine:") ?? false;
      const peerRun = botExecutionScope(botId)?.claim.peer !== undefined;
      const has = (kind: string) =>
        authority.otherCapabilities.some((grant) => grant.kind === kind);
      const workspace = {
        id: authority.managedHome.workspaceId,
        folderPath: authority.workingDirectory,
      };
      const skillSnapshot = await production.skillSnapshot();
      const subagentsAllowed =
        has("subagents") &&
        subagentsAllowedForGeneration({
          assistantMode: false,
          providerId: authority.provider.sourceProviderId,
          allowSubagents: true,
          usageSource: "chat",
          workspaceId: workspace.id,
          folderPath: workspace.folderPath,
          permission: "full",
        });
      const computerUse = has("computer_use")
        ? await computerUseFor(botId, facts.supportsImages)
        : undefined;
      if (!has("computer_use")) await closeController(botId);
      const connectionIds = authority.connections.map(({ sourceId }) => sourceId);
      const subagentSchema = createSubagentTool({
        execute: async () => {
          throw new Error("Subagents need a Bot conversation.");
        },
      });

      const built = await buildAgentTools({
        allowMcpProviderAuth: false,
        workspaceId: workspace.id,
        workspaceRoot: workspace.folderPath,
        ...(skillSnapshot === undefined ? { includeSkillTools: false } : { skillSnapshot }),
        permission: "full",
        ...(computerUse === undefined ? {} : { computerUse }),
        allowScheduling: false,
        allowMcpTools: connectionIds.length > 0,
        mcpServerIds: connectionIds,
        allowSubagents: subagentsAllowed,
        ...(subagentsAllowed ? { createSubagentTool: () => subagentSchema } : {}),
        includeCodingTools: false,
      });
      builtMcpTools.set(
        botId,
        built.filter((tool) => mcpAgentToolIdentity(tool) !== undefined),
      );
      const mcpNames = await facts.mcpTools();
      const tools: BotToolCandidate[] = built.flatMap((tool): BotToolCandidate[] => {
        if (tool.name === SUBAGENT_TOOL) return [subagentCandidate(botId, admission, tool)];
        const grant = mcpNames.get(tool.name);
        if (!grant) return [{ tool }];
        // The built tool itself must be the granted tool, not only a same-named one.
        return botMcpLiveToolMatchesGrant(grant, mcpAgentToolDescriptor(tool))
          ? [{ tool, mcp: true }]
          : [];
      });
      // The Bot's own computer. Routines may use it unattended (§8.7); the
      // screen is vision only, so a model without image input gets the shell alone.
      tools.push(
        ...(await botComputerCandidates(botId, {
          granted: has("computer"),
          hasComputer: facts.hasComputer,
          supportsImages: facts.supportsImages,
          // Declared as for an attended turn; each call runs as the tool of the run it serves.
          routine: false,
          computers: async () => (await botComputerServices()).botComputers(),
          state: (control) => (botComputerToolState ??= createBotComputerToolState(control)),
          botName: async (id) => (await deps.botName?.(id).catch(() => undefined)) ?? "The Bot",
        })),
      );
      // The Bot's own browser. Declared on every turn, but refused on routine
      // turns: nobody is there to approve a click or use a held
      // tab (blueprint G12, `UNATTENDED_WITHHELD`).
      if (has("browser")) {
        tools.push(
          ...(await botBrowser.candidates(botId, {
            workspaceId: workspace.id,
            chatId: await deps.canonicalChatId(botId),
            generationId: `bot:${botId}:${turn.requestId ?? "turn"}`,
            supportsImages: facts.supportsImages,
            botName: (await deps.botName?.(botId).catch(() => undefined)) ?? "this Bot",
          })),
        );
      }

      // A routine's own files must not fire its folder trigger again.
      const boundFileLocations = await botFileLocations(admission);
      const botOwnerKey = `bot:${botId}`;
      tools.push(
        ...botFileCandidates(boundFileLocations, {
          routine: routineRun || peerRun,
          recordOwnWrite: (written) => botOwnWrites.record(botId, written),
          ownerKey: botOwnerKey,
          ...(authority.accessMode === "custom" && authority.files.mode === "scoped"
            ? {
                runAccess: {
                  resolve: async (call: import("./tool-adapter.js").BotToolCall) => {
                    await call.assertRunActive?.();
                    // Named ingress IDs remain unchanged; unnamed person inputs use
                    // the same durable host identities as their plan-owned grant.
                    const ids = call.runInputIds
                      ? await call.runInputIds()
                      : ((await call.runRequestIds?.()) ?? []);
                    return botRunAccess.location(botId, ids, await deps.policyRevision(botId));
                  },
                },
                savedAccess: {
                  resolve: (call: import("./tool-adapter.js").BotToolCall) =>
                    botSavedLocationForCall(
                      botId,
                      { runAccess: botRunAccess, policyRevision: deps.policyRevision },
                      call,
                    ),
                },
              }
            : {}),
        }),
      );
      if (authority.files.botHome) {
        tools.push(shareImageCandidate(authority, { ownerKey: botOwnerKey }));
      }
      if (authority.shell.enabled) {
        const shell = buildPinnedCodingTools(authority.workingDirectory).find(
          ({ name }) => name === "run_command",
        );
        if (shell) tools.push({ tool: shell });
      }
      if (!facts.supportsImages) {
        const execution = botExecutionScope(botId),
          savedVision = execution?.claim.vision,
          currentVision = authority.visionProvider;
        const matchingVision =
          !execution ||
          Boolean(
            savedVision &&
            currentVision &&
            savedVision.sourceProviderId === currentVision.sourceProviderId &&
            savedVision.sourceModelId === currentVision.sourceModelId &&
            savedVision.connectionFingerprint === currentVision.connectionFingerprint &&
            savedVision.providerExactFingerprint === currentVision.providerExactFingerprint &&
            savedVision.modelExactFingerprint === currentVision.modelExactFingerprint,
          );
        const vision = matchingVision
          ? visionCandidate(authority, {
              revalidateBeforeEffect: async () => {
                const fresh = await deps.admit(botId);
                try {
                  await fresh.revalidateBeforeEffect();
                } finally {
                  fresh.release();
                }
              },
              dependencies: {
                resolveRuntime: async (providerId, modelId, signal) => {
                  if (!botExecutionScope(botId))
                    return resolveBotModelRuntime(providerId, modelId, signal, authority.chatId);
                  const helpers = await import("./bot-session-main.js");
                  const runtime = await helpers.resolveBotExecutionHelperRuntime(
                    botId,
                    "vision",
                    providerId,
                    modelId,
                    signal,
                  );
                  return helpers.bindBotExecutionHelperRuntime(botId, "vision", runtime);
                },
                recordUsage: async (record) => {
                  const { usageStore } = await import("../usage-store.js");
                  await usageStore.record(record);
                },
              },
            })
          : undefined;
        if (vision) tools.push(vision);
      }
      const settings = await import("../bot-settings-changes/service-main.js");
      const { updateBotCandidate, updateBotOwnerStarted, updateBotReadOutside } =
        await import("../bot-settings-changes/tool.js");
      // Both are always installed; ingress (`botIngressAllowsTool`) keeps
      // `routines` off routine runs and `routine_notes` on routine runs only.
      tools.push(
        routinesCandidate(botId, {
          ...botRoutineToolDependencies,
          ownerStarted: async (call) =>
            updateBotOwnerStarted(
              botExecutionScope(botId)?.requestIds,
              call.runRequestIds ? await call.runRequestIds() : undefined,
            ),
          readOutside: (call) => updateBotReadOutside(call),
        }),
      );
      tools.push(
        proposeSkillCandidate(botId, async (id, input, append) =>
          (await import("../bot-skills/skill-proposals-main.js")).botSkillProposals.propose(
            id,
            input,
            append,
          ),
        ),
      );
      tools.push(
        routineNotesCandidate(botId, { notes: lazyRoutineNotes, taskIdOf: routineTaskIdOfCall }),
      );
      const { routineNoUpdateCandidate } = await import("../bot-routine-no-update.js");
      tools.push(routineNoUpdateCandidate(botId));
      const [{ botWaits }, { botAwaitEventCandidate }] = await Promise.all([
        import("../bot-waits/service-main.js"),
        import("../bot-waits/tool.js"),
      ]);
      tools.push(
        botAwaitEventCandidate(botId, {
          store: botWaits,
          ownerStarted: async (call) =>
            updateBotOwnerStarted(
              botExecutionScope(botId)?.requestIds,
              call.runRequestIds ? await call.runRequestIds() : undefined,
            ),
          readOutside: (call) => updateBotReadOutside(call),
        }),
      );
      const peers = await import("../bot-peers/host-main.js");
      const { botPeerCandidate } = await import("../bot-peers/tool.js");
      tools.push(
        botPeerCandidate(botId, {
          service: peers.botPeerHost,
          source: peers.botPeerToolSource,
          wake: peers.wakeBotPeers,
        }),
      );
      tools.push(
        updateBotCandidate(botId, {
          service: settings.botSettingsChanges,
          ownerStarted: async (call) =>
            updateBotOwnerStarted(
              botExecutionScope(botId)?.requestIds,
              call.runRequestIds ? await call.runRequestIds() : undefined,
            ),
        }),
      );
      const openWork = await import("../bot-open-work/service-main.js");
      tools.push(
        botOpenWorkCandidate(botId, {
          service: openWork.botOpenWork,
          routineOrigin: openWork.resolveBotOpenWorkRoutineOrigin,
          peerOrigin: peers.botPeerOpenWorkOrigin,
        }),
      );
      tools.push({
        tool: createAidenUsageTool({
          // Bots only read their own spending status/limit — never host-wide usage or global limits.
          summary: async () => ({ scope: "bot", botId }),
          spending: async () => {
            const { spending } = await import("../spending-main.js");
            const [botStatus, ownLimit] = await Promise.all([
              spending.status("bot", botId),
              spending.ownBotLimit(botId),
            ]);
            return {
              bot: botStatus ?? null,
              ownBotLimit: ownLimit ?? null,
            };
          },
        }),
        replay: "safe",
      });
      const botChatId = await deps.canonicalChatId(botId);
      tools.push(
        reportProblemCandidate({
          chatId: botChatId,
          context: {
            appVersion: app.getVersion(),
            buildMode: app.isPackaged ? "production" : "development",
            surface: "desktop-bot",
            homeDir: os.homedir(),
            workspacePath: authority.workingDirectory,
            providerId: authority.provider.sourceProviderId,
            modelId: authority.provider.sourceModelId,
            readRecentDiagnostics: async (toolSignal) => {
              if (toolSignal?.aborted) return [];
              try {
                const [
                  { open },
                  { diagnosticJournalPath },
                  { exportableDiagnosticFields },
                  { isRecord },
                ] = await Promise.all([
                  import("node:fs/promises"),
                  import("../diagnostic-journal.js"),
                  import("../diagnostics-contract.js"),
                  import("../../shared/guards.js"),
                ]);
                const journalPath = diagnosticJournalPath();
                if (!journalPath || toolSignal?.aborted) return [];
                const handle = await open(journalPath, "r");
                let text = "";
                try {
                  const stats = await handle.stat();
                  const readBytes = Math.min(stats.size, 64 * 1024);
                  if (readBytes <= 0) return [];
                  const buffer = Buffer.alloc(readBytes);
                  const start = Math.max(0, stats.size - readBytes);
                  const { bytesRead } = await handle.read(buffer, 0, readBytes, start);
                  text = buffer.toString("utf8", 0, bytesRead);
                  if (start > 0) {
                    const firstNewline = text.indexOf("\n");
                    text = firstNewline >= 0 ? text.slice(firstNewline + 1) : "";
                  }
                } finally {
                  await handle.close();
                }
                const entries: import("../report-problem-core.js").ProblemReportDiagnosticEntry[] =
                  [];
                for (const line of text.split(/\r?\n/u)) {
                  if (!line.trim()) continue;
                  let parsed: unknown;
                  try {
                    parsed = JSON.parse(line);
                  } catch {
                    continue;
                  }
                  if (!isRecord(parsed)) continue;
                  const level = typeof parsed.level === "string" ? parsed.level : "";
                  if (level !== "warn" && level !== "error" && level !== "fatal") continue;
                  const at = typeof parsed.at === "string" ? parsed.at : "";
                  const area = typeof parsed.area === "string" ? parsed.area : "";
                  const event = typeof parsed.event === "string" ? parsed.event : "";
                  if (!at || !area || !event) continue;
                  const rawFields = isRecord(parsed.fields)
                    ? (parsed.fields as import("../diagnostics-contract.js").DiagnosticSafeFields)
                    : undefined;
                  const safeFields = exportableDiagnosticFields(rawFields);
                  entries.push({
                    at,
                    level,
                    area,
                    event,
                    ...(typeof parsed.outcome === "string" ? { outcome: parsed.outcome } : {}),
                    ...(typeof parsed.code === "string" ? { code: parsed.code } : {}),
                    ...(safeFields ? { fields: safeFields } : {}),
                  });
                }
                return entries.slice(-8);
              } catch {
                return [];
              }
            },
          },
          isAttended: async (call) => {
            const requestIds =
              (call.runRequestIds ? await call.runRequestIds() : undefined) ??
              botExecutionScope(botId)?.requestIds ??
              [];
            return botTurnAttended(requestIds);
          },
          readOutside: (call) => updateBotReadOutside(call),
          checkGitHubAuth: async () => {
            const [{ checkAidenGitHubIssueAuth }, { GitHubCredentialSource }] = await Promise.all([
              import("../report-problem-submit.js"),
              import("../github/github-credentials.js"),
            ]);
            return checkAidenGitHubIssueAuth(new GitHubCredentialSource());
          },
          hasLocalAidenWorkspace: async (toolSignal) => {
            const { findLocalAidenWorkspaceMain } =
              await import("../problem-report-fix-workspace-main.js");
            return Boolean(await findLocalAidenWorkspaceMain(toolSignal));
          },
          createProposal: async (input) => {
            const { appProposalService } = await import("../app-proposals/service-main.js");
            return appProposalService.create(input);
          },
        }),
      );
      tools.push({
        tool: createBotListRulesTool(async () => {
          const [rules, settings, mcpMap, skillSet] = await Promise.all([
            import("../bot-rules/store-main.js").then(({ botRules }) => botRules.rules(botId)),
            configStore.getSettings(),
            facts.mcpTools(),
            facts.skillToolNames(),
          ]);
          return {
            accessMode: authority.accessMode,
            approvalMode: effectiveApprovalMode(settings, true),
            capabilities: {
              web: has("web"),
              shell: authority.shell.enabled,
              browser: has("browser"),
              computer: has("computer") && facts.hasComputer,
              computerUse: has("computer_use"),
              schedules: has("schedules"),
              subagents: has("subagents"),
              tasks: has("tasks"),
            },
            fileScope: {
              mode: authority.files.mode,
              locationCount: facts.fileLocations,
            },
            mcpToolCount: mcpMap.size,
            skillCount: skillSet.size,
            rules,
          };
        }),
        replay: "safe",
      });
      // This turn's own authority: Custom access (and any chat reduction) that leaves the app out.
      const turnLacksConnection = (sourceId: string) =>
        authority.accessMode === "custom" &&
        !authority.connections.some((connection) => connection.sourceId === sourceId);
      // Only the Bot's own access can be widened from a card; a chat reduction stays as it is.
      const botLacksConnection = async (id: string, sourceId: string) =>
        deps.botLacksConnection
          ? deps.botLacksConnection(id, sourceId)
          : turnLacksConnection(sourceId);
      tools.push(
        suggestConnectionCandidate(botId, {
          isConnected,
          isDismissed: (id, pluginId) => deps.dismissals.isDismissed(id, pluginId),
          botLacksConnection: async (id, pluginId) => {
            const sourceId = connectionSourceIdFor(pluginId);
            return sourceId !== undefined && (await botLacksConnection(id, sourceId));
          },
          chatLacksConnection: async (id, pluginId) => {
            const sourceId = connectionSourceIdFor(pluginId);
            return (
              sourceId !== undefined &&
              turnLacksConnection(sourceId) &&
              !(await botLacksConnection(id, sourceId))
            );
          },
        }),
      );
      // A routine turn's question call is refused (bot-tool-policy.ts).
      tools.push(botQuestionCandidate(botId, botQuestions));
      // While the person's per-Bot switch is on. Only a turn a person started
      // may set one; the call is refused on routine, catch-up, wake-up and
      // intro runs.
      if (await (await wakeUpServices()).botSelfWakeUpsEnabled(botId)) {
        tools.push(wakeUpCandidate(botId, lazyWakeUps));
      }
      // From the messaging switch and this Bot's own send setting; the other
      // Bots are read by `list` and when sending (candidate.ts).
      const messageBot = await botMessageOffer(botId);
      if (messageBot) tools.push(messageBot);
      // Chats in the person's workspaces, led by this Bot's own conversation (docs/bots-start-chats.md).
      const workspaceChats = await (
        await import("../bot-workspace-chats/tool-main.js")
      ).botWorkspaceChatsOffer(botId, authority.chatId);
      if (workspaceChats) tools.push(workspaceChats);
      const signInOnComputer = has("computer") && facts.hasComputer;
      // A step in the Bot's own browser or on its computer: Open brings that forward, and phones finish it on the Mac.
      tools.push(
        botHandoffCandidate(botId, botHandoffs, {
          targets: { browser: has("browser"), computer: signInOnComputer },
        }),
      );
      if (deps.planTools)
        tools.push(
          proposePlanCandidate(botId, deps.planTools),
          planStepCandidate(botId, deps.planTools.plans),
        );
      if (authority.accessMode === "custom" && authority.files.mode === "scoped")
        tools.push(
          botAccessRequestCandidate(botId, {
            requests: botAccessRequests,
            runAccess: botRunAccess,
            policyRevision: deps.policyRevision,
            boundLocations: boundFileLocations,
            ...(deps.folderOffer ? { folderOffer: deps.folderOffer } : {}),
            resolveTarget: (requested) =>
              resolveBotAccessTarget(requested, {
                homeDirectory: os.homedir,
                privateRoots: () =>
                  botAccessPrivateRoots(app.getPath("userData"), aidenConfigDir()),
                approvedRoots: async () =>
                  (
                    await (await import("../aiden-remote-service-main.js")).getAidenRemoteRuntime()
                  ).state
                    .snapshot()
                    .then((state) => state.approvedRoots),
              }),
            currentLocations: async () => {
              const fresh = await deps.admit(botId);
              try {
                if (
                  fresh.authority.accessMode !== "custom" ||
                  fresh.authority.files.mode !== "scoped"
                )
                  throw new Error("This Bot's access changed. Ask for access again.");
                await fresh.revalidateBeforeEffect();
                return await botFileLocations(fresh);
              } finally {
                fresh.release();
              }
            },
            raiseIssue: async (input) =>
              (await import("../bot-issues/service-main.js")).botIssues.raise(input),
            resolveIssue: async (id, key, resolution) =>
              (await import("../bot-issues/service-main.js")).botIssues.resolve(
                id,
                key,
                resolution,
              ),
          }),
        );
      // Needs the Browser or a computer in the Bot's access; the verdict keeps it off otherwise.
      tools.push(
        signInCandidate(botId, botHandoffs, {
          ...(deps.botName ? { botName: deps.botName } : {}),
          targets: { browser: has("browser"), computer: signInOnComputer },
          hasBrowser: async () => has("browser"),
          hasComputer: async () => signInOnComputer,
        }),
      );
      return {
        tools,
        ...(skillSnapshot === undefined ? {} : { skillSnapshot }),
      };
    },

    // A tool whose approval depends on live state, and what the call does for
    // the Bot rules classifier. Other tools defer to the policy (`undefined`).
    async approvalFor(botId, toolName, call) {
      switch (toolName) {
        case COMPUTER_USE_TOOL_NAME: {
          const controller = controllers.get(botId);
          if (!controller) throw new Error("Computer Use is not enabled for this response.");
          return botComputerUseApproval(controller, call, {
            granted: () => computerUseGranted(botId),
            revoke: () => closeController(botId),
          });
        }
        // Allowed inside the Bot's own computer; the rules read the stated intent.
        case BOT_COMPUTER_TOOL_NAME:
          return botComputerAction(call, botComputerToolState?.driverFacts(botId));
        // A guest shell command: allowed, and not something the rules can read.
        case BOT_COMPUTER_SHELL_TOOL_NAME:
          return undefined;
        // A start asks only where the Bot's list says Ask each time (docs/bots-start-chats.md).
        case BOT_WORKSPACE_CHATS_TOOL_NAME:
          return (await import("../bot-workspace-chats/tool-main.js")).botWorkspaceChatsApprovalFor(
            botId,
            call,
          );
        default:
          // The browser gateway and tools: the live tab, page and targeted field.
          if (toolName === BOT_BROWSER_GATEWAY_TOOL || isBrowserToolName(toolName)) {
            return botBrowser.approvalFor(botId, toolName, call);
          }
          return undefined;
      }
    },

    mcpToolNames(botId) {
      return new Set((builtMcpTools.get(botId) ?? []).map((tool) => tool.name));
    },

    async shutdown() {
      botRunAccess.clearAll();
      botBrowser.shutdown();
      await Promise.all([...controllers.keys()].map(closeController));
      await botComputerToolState?.shutdown();
    },

    async forgetBot(botId) {
      botRunAccess.clearBot(botId);
      botSubagentReplyClocks.forgetBot(botId);
      await closeController(botId);
      // The host deletes the Bot's computer on its own Delete Bot step.
      botComputerToolState?.forget(botId);
      // Bot delete clears the browser profile, closing any tab left, on its own step.
      await botBrowser
        .forget(botId)
        .catch((error: unknown) =>
          logger.warn("bots", `Could not close Bot ${botId}'s browser tabs.`, error),
        );
    },
  };
  return sources;
}
