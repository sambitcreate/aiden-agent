import { botMessagingEnabled } from "../../../renderer/shared/bot-messages.js";
import { botFullComputerLabel } from "../../../renderer/shared/bot-capabilities.js";
import { publicBotApprovalPrompt } from "../../../main/services/bot-runtime/bot-approvals.js";
import type { AgentTool } from "@earendil-works/pi-agent-core";
import type { AppSettings, McpServer } from "../../../main/services/types.js";
import { parseBotSend } from "../../../main/handlers/bot-params.js";
import {
  createBotOpenWorkRoutineOrigin,
  createBotRoutineOriginSender,
} from "../../../main/services/bot-open-work-host-origin.js";
import { BACKGROUND_CONTEXT } from "@earendil-works/chord/context";
import type { JsonValue } from "@earendil-works/chord/json";
import { createBotRoutineService } from "../../../main/services/scheduled-bot-routines.js";
import { createBotRoutineProposalService } from "../../../main/services/bot-routine-proposals.js";
import { createBotWakeUps } from "../../../main/services/bot-wake-ups/wake-ups.js";
import { renderBotRoutineNotes } from "../../../main/services/bot-routine-notes.js";
import { renderActiveBotWaits } from "../../../main/services/bot-waits/store.js";
import {
  createBotDeliveryLog,
  type BotDeliveryClass,
} from "../../../main/services/bot-delivery/log.js";
import { createBotDeliveryFunnel } from "../../../main/services/bot-delivery/funnel.js";
import { countedToday, createBotDeliveryGate } from "../../../main/services/bot-delivery/gate.js";
import { resolveBotInterruptions } from "../../../renderer/shared/bots.js";
import type { createCliScheduler } from "./schedules.ts";
import { cliDurableBotMarker, enableCliDurableBots } from "./bot-durable-migration.ts";
import { LegacyBotChatFence } from "./legacy-bot-chat-fence.ts";
import { createCliDurableBots, type CliDurableBotToolContext } from "./bot-durable.ts";
import { subagentsEnabled } from "../../../main/services/subagents/feature-flag.js";
import { createBotSubagentTool, deleteCliBotSubagentHistory } from "./bot-subagents.ts";
import { ModelRegistry } from "@earendil-works/pi-coding-agent";
import { createVisionAnalysisTool } from "../../../main/services/vision-analysis-tool-core.js";
import { resolveRuntimeFromContext } from "./pi-bridge/model-runtime.ts";
import { createCliModelRuntime } from "./providers.ts";
import { recordUsageRecord } from "./usage-ledger.ts";
import { loadSkillsFromDir } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";
import { homedir } from "node:os";
import { open } from "node:fs/promises";
import {
  createBotMcpScopeCache,
  resolveBotMcpInventory,
} from "../../../main/services/bot-mcp-inventory.js";
import { resolveBotCapabilitySkills } from "../../../main/services/bot-skill-inventory.js";
import {
  botMcpLiveToolMatchesGrant,
  exactBotMcpToolNames,
} from "../../../main/services/bot-tool-authority.js";
import { mcpAgentToolDescriptor } from "../../../main/services/mcp-agent-tool-descriptor.js";
import { createCliMcpPool, mcpCredentialSignature } from "./mcp.ts";
import { createCliWebSearch } from "./extensions/web-search.ts";
import { dirname, join } from "node:path";
import { mkdir, lstat, chmod, rm } from "node:fs/promises";
import { watch } from "node:fs";
import { createHmac } from "node:crypto";
import { createBotStore } from "../../../main/services/bot-store-core.js";
import { createBotPauseStore } from "../../../main/services/bot-pause-store.js";
import { AidenRemoteServiceError } from "../../../main/services/aiden-remote-errors.js";
import { createBotApplicationService } from "../../../main/services/bot-application-service.js";
import { createBotCapabilityStore } from "../../../main/services/bot-capability-store.js";
import { createBotCapabilityOpaqueKeyStore } from "../../../main/services/bot-capability-key-store.js";
import {
  createBotCapabilityStateCheckpoint,
  type BotCapabilityBootstrapMarkerState,
} from "../../../main/services/bot-capability-state-checkpoint.js";
import { createBotCapabilityIncarnationStore } from "../../../main/services/bot-capability-incarnation-store.js";
import { createBotCapabilityMigrationSeal } from "../../../main/services/bot-capability-migration-seal.js";
import { createBotManagedWorkspaceService } from "../../../main/services/bot-managed-workspace.js";
import { createBotLifecycleJournal } from "../../../main/services/bot-lifecycle-journal.js";
import { createBotCapabilityCatalogMainService } from "../../../main/services/bot-capability-catalog-main.js";
import { createBotCapabilityInventoryPorts } from "../../../main/services/bot-capability-inventory-ports.js";
import { botCapabilityFactsFingerprint } from "../../../main/services/bot-capability-catalog-core.js";
import { BotMutationGate } from "../../../main/services/bot-mutation-gate.js";
import { BotRuntimeInventoryLeaseRegistry } from "../../../main/services/bot-runtime-inventory-lease.js";
import {
  createBotRuntimeAuthorityResolver,
  assertBotRuntimeProviderSelection,
  type BotRuntimeAuthorityAdmission,
} from "../../../main/services/bot-runtime-authority.js";
import {
  buildBotFileTools,
  type BotFileToolLocation,
} from "../../../main/services/bot-file-tool-router.js";
import { buildPinnedCodingTools } from "../../../main/services/coding-tools.js";
import { protectAdmittedBotTool } from "../../../main/services/bot-tool-authority.js";
import type { AidenRemoteStateDocument } from "../../../main/services/aiden-remote-state.js";
import { verifyApprovedRootIdentity } from "../../../main/services/aiden-remote-approved-roots.js";
import type {
  BotAccessUpdate,
  BotChatAccessUpdate,
  BotNoticeAcknowledgement,
} from "../../../renderer/shared/bot-capabilities.js";
import type { BotCreateInput, BotUpdateInput } from "../../../renderer/shared/bots.js";
import { JsonStore, readJson, requireJsonFile } from "./state.ts";
import { listCliProviders } from "./providers.ts";
import type { createDaemonChats } from "./daemon-chats.ts";

export interface CliBotGenerationRuntime {
  assertLegacyChatAllowed?(): void;
  authority: ReturnType<typeof createBotRuntimeAuthorityResolver>;
  /** Whether the person paused the Bot (`aiden bots pause`). Throws when the pause file is unreadable. */
  isPaused(botId: string): Promise<boolean>;
  /** Refuses a turn for a Bot the person paused, or when the pause file is unreadable (fail closed). */
  assertNotPaused(botId: string): Promise<void>;
  instructions(admission: BotRuntimeAuthorityAdmission): Promise<string>;
  tools(
    admission: BotRuntimeAuthorityAdmission,
  ): Promise<import("../../../main/services/bot-tool-authority.js").BotToolCandidate["tool"][]>;
}

/** Separate from bot-service so restoring that directory cannot rewind authority. */
function checkpointFile<T>(agentDir: string, name: string) {
  const store = new JsonStore<{ value: T | null }>(join(agentDir, "authority", name), {
    value: null,
  });
  return {
    load: async () => (await store.load()).value,
    async store(value: T, expected: T | null) {
      await store.update((state) => {
        if (JSON.stringify(state.value) !== JSON.stringify(expected))
          throw new Error("Bot authority checkpoint changed concurrently.");
        state.value = value;
      });
    },
  };
}

const BOTS_USAGE = {
  acknowledge: `Usage: bots acknowledge '{"version":"<version from bots notice>","decision":"continue_full|customize_first","confirmedForeground":true}'`,
  create: "Usage: bots create <JSON file with bot and optional access>",
  update: "Usage: bots update <JSON file with the Bot update>",
  access: "Usage: bots access <bot-id> [JSON file with expectedRevision and access]",
  chat: "Usage: bots chat <bot-id> <JSON file with providerId and model>",
  chatAccess: "Usage: bots chat-access <JSON file with botId, chatId, expectedRevision and access>",
  send: "Usage: bots send <bot-id> <JSON file with text and requestId>",
} as const;

/** `bots acknowledge` takes the decision inline, as JSON. */
function parseAcknowledgement(value: string | undefined): BotNoticeAcknowledgement {
  if (!value) throw new Error(BOTS_USAGE.acknowledge);
  try {
    return JSON.parse(value) as BotNoticeAcknowledgement;
  } catch {
    throw new Error(`The acknowledgement is not valid JSON. ${BOTS_USAGE.acknowledge}`);
  }
}

/** The CLI host owner's Bot capability audience (`aiden bots …`, remote Bot Files). */
export const CLI_BOT_OWNER_AUDIENCE_ID = "cli:local";
/** The notice refusal on `aiden serve`, where the notice is acknowledged with these commands. */
export const CLI_BOT_NOTICE_REQUIRED_MESSAGE =
  "This Bot can't act until the Bot access notice is accepted on this server. Run `aiden bots notice`, then `aiden bots acknowledge`, or give the Bot Custom access.";

const MAX_CONCURRENT_BOT_MCP_LOADS = 4;

/**
 * Load granted MCP servers with a bounded pool, aborting in-flight siblings on
 * the first failure and reporting failures deterministically in server order.
 */
async function loadBotMcpTools(
  servers: readonly McpServer[],
  signal: AbortSignal,
  load: (server: McpServer, signal: AbortSignal) => Promise<AgentTool[]>,
): Promise<AgentTool[]> {
  const abortReason = () => signal.reason ?? new Error("Bot MCP loading cancelled.");
  if (signal.aborted) throw abortReason();
  if (servers.length === 0) return [];
  const controller = new AbortController();
  const relay = () => controller.abort(abortReason());
  signal.addEventListener("abort", relay, { once: true });
  type LoadOutcome = { ok: true; tools: AgentTool[] } | { ok: false; error: unknown } | undefined;
  const outcomes = new Array<LoadOutcome>(servers.length);
  let cursor = 0;
  let hasError = false;
  const worker = async () => {
    while (!controller.signal.aborted) {
      const index = cursor;
      cursor += 1;
      if (index >= servers.length) return;
      try {
        outcomes[index] = { ok: true, tools: await load(servers[index]!, controller.signal) };
      } catch (error) {
        outcomes[index] = { ok: false, error };
        if (!hasError) {
          hasError = true;
          controller.abort(error);
        }
        return;
      }
    }
  };
  try {
    await Promise.all(
      Array.from({ length: Math.min(MAX_CONCURRENT_BOT_MCP_LOADS, servers.length) }, () =>
        worker(),
      ),
    );
  } finally {
    signal.removeEventListener("abort", relay);
  }
  if (signal.aborted) throw abortReason();
  const waveReason = controller.signal.aborted ? controller.signal.reason : undefined;
  let abortFallback: { ok: false; error: unknown } | undefined;
  for (const outcome of outcomes) {
    if (!outcome || outcome.ok) continue;
    if (waveReason !== undefined && outcome.error === waveReason) {
      abortFallback ??= outcome;
      continue;
    }
    throw outcome.error;
  }
  if (abortFallback) throw abortFallback.error;
  if (waveReason !== undefined) throw waveReason;
  return outcomes.flatMap((outcome) => {
    if (!outcome || !outcome.ok) throw new Error("Bot MCP load did not settle.");
    return outcome.tools;
  });
}

export async function createCliBots(
  agentDir: string,
  daemon: ReturnType<typeof createDaemonChats>,
) {
  const settings = new JsonStore<AppSettings>(join(agentDir, "aiden.json"), {});
  const cliEntry = process.env.AIDEN_CLI_ENTRY;
  const fileMutatorBinary = cliEntry
    ? join(dirname(cliEntry), "native", "aiden-subagent-file-mutator")
    : undefined;
  const directory = join(agentDir, "bot-service"),
    root = () => directory;
  await mkdir(directory, { recursive: true, mode: 0o700 });
  const info = await lstat(directory);
  if (
    !info.isDirectory() ||
    info.isSymbolicLink() ||
    (process.getuid && info.uid !== process.getuid())
  )
    throw new Error("Bot storage must be a private directory owned by this user.");
  await chmod(directory, 0o700);
  const botStore = createBotStore({ root }),
    keyStore = createBotCapabilityOpaqueKeyStore({ root });
  const checkpoint = createBotCapabilityStateCheckpoint({
    root,
    keyStore,
    anchor: checkpointFile<string>(agentDir, "bot-anchor.json"),
    bootstrapMarker: checkpointFile<BotCapabilityBootstrapMarkerState>(
      agentDir,
      "bot-bootstrap.json",
    ),
    inspectInitialBootstrap: async () => {
      const botIds = await botStore.storedIds(),
        chats = (await daemon.chatStore.list()).filter((chat) => chat.botId);
      if (!botIds.length && !chats.length) return "clean";
      return chats.every((chat) => botIds.includes(chat.botId!)) ? "legacy" : "deny";
    },
  });
  const capabilities = createBotCapabilityStore({ root, checkpoint });
  // The same file shape as the desktop's, under this agent directory (plan §7).
  const pauses = createBotPauseStore({ root });
  const isPaused = async (botId: string) => (await pauses.get(botId)) !== undefined;
  async function assertNotPaused(botId: string) {
    if (!(await isPaused(botId))) return;
    const name = (await botStore.get(botId))?.name ?? "This Bot";
    throw new AidenRemoteServiceError("operation_stale", `${name} is paused.`, 409);
  }
  /** Pause: record it first, so no new turn starts, then stop the Bot's running chats. */
  async function pauseBot(botId: string) {
    if (!(await botStore.get(botId))) throw new Error("This Bot no longer exists.");
    if (durable) {
      // The durable session records it in the same store, then closes a running turn and leaves it for Resume.
      const state = await durable.runtime.pause(botId, "cli");
      return {
        botId,
        paused: true as const,
        since: state.kind === "paused" ? state.since : (await pauses.get(botId))!.since,
      };
    }
    const record = await pauses.pause(botId, "cli");
    // Stopped as the person's Stop (`user_stop`), as Pause does on the Mac.
    for (const chat of await daemon.chatStore.listByBot(botId))
      await daemon.llmClient.stopChatWork(chat.id);
    return { botId, paused: true as const, since: record.since };
  }
  const managedWorkspace = createBotManagedWorkspaceService({ root });
  const mutationGate = new BotMutationGate(),
    inventoryLeases = new BotRuntimeInventoryLeaseRegistry(),
    legacyChatFence = new LegacyBotChatFence();
  const approvedRoots = () =>
    readJson<Pick<AidenRemoteStateDocument, "approvedRoots">>(join(agentDir, "remote.json"), {
      approvedRoots: [],
    }).approvedRoots;
  const incarnations = createBotCapabilityIncarnationStore(capabilities);
  const mcp = createCliMcpPool(agentDir),
    web = createCliWebSearch(agentDir);
  async function skills(botId?: string) {
    return resolveBotCapabilitySkills({
      loadIdentityKey: () => keyStore.load(),
      listConfigured: async () => [],
      botId,
      ...(botId
        ? { loadBotHomePath: async () => (await managedWorkspace.resolve(botId)).homePath }
        : {}),
      discover: async (workspace) => {
        const source = workspace ? ("workspace" as const) : ("global" as const);
        const paths = workspace
          ? [
              join(workspace, ".aiden/skills"),
              join(workspace, ".agents/skills"),
              join(workspace, ".claude/skills"),
            ]
          : [
              join(agentDir, "skills"),
              ...[".aiden", ".agents", ".claude"].map((name) => join(homedir(), name, "skills")),
            ];
        const discovered = paths
          .flatMap((dir) => loadSkillsFromDir({ dir, source }).skills)
          .filter((skill) => !skill.disableModelInvocation)
          .slice(0, 128);
        return Promise.all(
          discovered.map(async (skill) => {
            const handle = await open(skill.filePath, "r");
            try {
              const before = await handle.stat();
              if (!before.isFile() || before.size > 256_000)
                throw new Error("Bot skill exceeds its instruction budget.");
              const instructions = await handle.readFile("utf8"),
                after = await handle.stat();
              if (before.mtimeMs !== after.mtimeMs || before.size !== after.size)
                throw new Error("Bot skill changed while reading.");
              return {
                id: skill.filePath,
                name: skill.name,
                description: skill.description,
                instructions,
                source,
                path: skill.filePath,
              };
            } finally {
              await handle.close();
            }
          }),
        );
      },
    });
  }
  const mcpScopeCache = createBotMcpScopeCache({ generation: () => inventoryLeases.revision() });
  const catalog = createBotCapabilityCatalogMainService(
    createBotCapabilityInventoryPorts({
      loadOpaqueSelectionKey: () => keyStore.load(),
      loadNoticeStatus: (id) => capabilities.noticeStatus(id),
      listProviders: () => listCliProviders(agentDir),
      providerCredentialSignature: async (provider) =>
        createHmac("sha256", await keyStore.load())
          .update(
            JSON.stringify({
              provider: provider.id,
              auth: readJson<{ entries?: Record<string, unknown> }>(join(agentDir, "auth.json"), {})
                .entries?.[provider.id],
              models: readJson(join(agentDir, "models.json"), {}),
            }),
          )
          .digest("hex"),
      listMcpServers: mcp.listServers,
      inspectMcpScopes: (signal) =>
        resolveBotMcpInventory(signal, {
          listServers: mcp.listServers,
          inspectTools: mcp.inspectTools,
          credentialSignature: (server) => mcpCredentialSignature(agentDir, server),
          incarnations,
          scopeCache: mcpScopeCache,
        }),
      listSkills: (target) => skills(target?.botId),
      listApprovedLocations: async () =>
        approvedRoots().map((item) => ({
          sourceId: item.id,
          label: item.label,
          available: true,
          scopeFingerprint: botCapabilityFactsFingerprint({
            device: item.device,
            inode: item.inode,
            policyRevision: item.policyRevision,
          }),
        })),
      incarnations,
      getSettings: async () => ({}),
      webSearchAvailability: () => web.availability(),
      subagentsAvailable: () => subagentsEnabled(),
    }),
    {
      onRuntimeSnapshot: (id, snapshot) =>
        inventoryLeases.publishFingerprint(id ? `bot:${id}` : "global", snapshot.catalog.revision),
      // A Bot turn reads its authority many times before its model request; share one inventory
      // read per revision (the watcher below moves it) for at most a few seconds, as the desktop does.
      runtimeReuse: { revision: () => inventoryLeases.revision(), ttlMs: 3_000 },
    },
  );
  const application = createBotApplicationService({
    botStore,
    chatStore: daemon.chatStore,
    capabilityStore: capabilities,
    catalog,
    managedWorkspace,
    lifecycleJournal: createBotLifecycleJournal({ root }),
    migrationSeal: createBotCapabilityMigrationSeal({ root }),
    mutationGate,
    inventoryLeases,
    deleteChatWithEffects: async (id, assertCurrent, onRollForward) => {
      const deletion = daemon.deletion.begin(id);
      if (!deletion) throw new Error("Chat deletion is already in progress.");
      try {
        await daemon.llmClient.cancelChat(id);
        await daemon.llmClient.waitForChatIdle(id);
        await assertCurrent(await daemon.chatStore.get(id));
        onRollForward?.();
        await deleteCliBotSubagentHistory(agentDir, id);
        await rm(daemon.sessionPath(id), { force: true });
        await daemon.chatStore.remove(id);
      } finally {
        deletion();
      }
    },
  });
  await application.initialize();
  const authority = createBotRuntimeAuthorityResolver({
    botStore,
    chatStore: daemon.chatStore,
    capabilityStore: capabilities,
    catalog,
    managedWorkspace,
    inventoryLeases,
    noticeRequiredMessage: CLI_BOT_NOTICE_REQUIRED_MESSAGE,
  });
  let rootFingerprint = JSON.stringify(approvedRoots());
  const watcher = watch(agentDir, (_event, filename) => {
    if (
      ["auth.json", "models.json", "aiden-mcp.json", "web-search.json"].includes(String(filename))
    )
      inventoryLeases.invalidate("inventory_changed");
    if (String(filename) === "remote.json") {
      try {
        const next = JSON.stringify(approvedRoots());
        if (next !== rootFingerprint) {
          rootFingerprint = next;
          inventoryLeases.invalidate("inventory_changed");
        }
      } catch {
        inventoryLeases.invalidate("inventory_changed");
      }
    }
  });
  watcher.unref();
  async function tools(
    admission: BotRuntimeAuthorityAdmission,
    context?: CliDurableBotToolContext,
  ) {
    const { authority } = admission,
      locations: BotFileToolLocation[] = [];
    if (authority.files.botHome)
      locations.push({
        id: "builtin.bot_home.v1",
        label: "Bot folder",
        root: authority.workingDirectory,
        expectedIdentity: authority.managedHome.incarnation,
      });
    if (authority.files.fullMac)
      locations.push({
        id: authority.files.fullMac.sourceId,
        label: botFullComputerLabel(process.platform),
        root: "/",
      });
    for (const grant of authority.files.approvedLocations) {
      const candidate = approvedRoots().find((item) => item.id === grant.sourceId);
      if (!candidate) throw new Error("The approved Bot folder is unavailable.");
      // A remount can renumber the volume; the tool pin uses the live device.
      const live = await verifyApprovedRootIdentity(candidate, agentDir);
      if (
        !live ||
        botCapabilityFactsFingerprint({
          device: candidate.device,
          inode: candidate.inode,
          policyRevision: candidate.policyRevision,
        }) !== grant.scopeFingerprint
      )
        throw new Error("The approved Bot folder changed.");
      locations.push({
        id: candidate.id,
        label: candidate.label,
        root: live.root,
        expectedIdentity: { device: live.device, inode: live.inode },
      });
    }
    const selected = locations.length
      ? buildBotFileTools({
          defaultLocation: locations[0],
          additionalLocations: locations.slice(1),
          fileMutatorBinary,
        })
      : [];
    if (authority.shell.enabled)
      selected.push(
        buildPinnedCodingTools(authority.workingDirectory).find(
          (tool) => tool.name === "run_command",
        )!,
      );
    const retained = await capabilities.getBotBinding(authority.botId);
    const snapshot = await catalog.snapshotForRuntime({
      botId: authority.botId,
      signal: admission.signal,
      retainedBindings: retained ? [retained] : undefined,
      retainedProviders: [
        authority.provider,
        ...(authority.visionProvider ? [authority.visionProvider] : []),
      ],
    });
    const servers = await mcp.listServers();
    const built = await loadBotMcpTools(
      servers.filter((item) => authority.connections.some((grant) => grant.sourceId === item.id)),
      admission.signal,
      (server, signal) => mcp.agentTools(server, signal),
    );
    // Joined by MCP identity, so the built tools' real names are what is granted.
    const names = exactBotMcpToolNames(authority, snapshot.resources.connections, built);
    // A same-identity tool is not enough: the live tool must carry the grant's exact schema and effect.
    selected.push(
      ...built.filter((tool) => {
        const grant = names.get(tool.name);
        return (
          grant !== undefined && botMcpLiveToolMatchesGrant(grant, mcpAgentToolDescriptor(tool))
        );
      }),
    );
    const currentSkills = await skills(authority.botId);
    for (const grant of authority.skills) {
      const published = snapshot.resources.skills.find(
        (skill) =>
          skill.option.available &&
          skill.sourceId === grant.sourceId &&
          skill.exactFingerprint === grant.exactFingerprint,
      );
      const skill = currentSkills.find(
        (skill) => skill.sourceId === grant.sourceId && skill.available,
      );
      if (!published || !skill)
        throw new Error("A selected Bot skill changed or became unavailable.");
      const instructions = skill.instructions;
      selected.push({
        name: `skill_${createHmac("sha256", await keyStore.load())
          .update(grant.sourceId)
          .digest("hex")
          .slice(0, 24)}`,
        label: skill.label,
        description: `${skill.label}: ${skill.description}`,
        parameters: Type.Object({}),
        execute: async () => {
          const current = (await skills(authority.botId)).find(
            (candidate) => candidate.sourceId === grant.sourceId,
          );
          if (
            current?.instructions !== instructions ||
            current.label !== skill.label ||
            current.description !== skill.description
          )
            throw new Error("Bot skill changed before invocation.");
          return { content: [{ type: "text" as const, text: instructions }], details: {} };
        },
      });
    }
    if (authority.otherCapabilities.some((grant) => grant.kind === "web")) {
      const tool = await web.toolForGeneration();
      if (!tool) throw new Error("Selected Web Search service is unavailable.");
      selected.push(tool);
    }
    if (authority.visionProvider) {
      const chat = await daemon.chatStore.get(authority.chatId);
      selected.push(
        createVisionAnalysisTool(
          {
            attachments:
              context?.attachments ??
              chat?.messages.flatMap((message) => message.attachments ?? []) ??
              [],
            authority: {
              providerId: authority.visionProvider.sourceProviderId,
              modelId: authority.visionProvider.sourceModelId,
              revalidateBeforeEffect: () => admission.revalidateBeforeEffect(),
            },
          },
          {
            resolveRuntime: async (providerId, modelId) =>
              resolveRuntimeFromContext(
                { modelRegistry: new ModelRegistry(await createCliModelRuntime(agentDir)) },
                providerId,
                modelId,
              ),
            recordUsage: (record) => recordUsageRecord(agentDir, record),
          },
        ),
      );
    }
    if (authority.otherCapabilities.some((grant) => grant.kind === "subagents")) {
      selected.push(
        createBotSubagentTool(
          agentDir,
          admission,
          selected,
          context?.loadChat ?? (() => daemon.chatStore.get(authority.chatId)),
          context?.replyClock,
        ),
      );
    }
    await admission.revalidateBeforeEffect();
    return selected.map((tool) => protectAdmittedBotTool(tool, admission));
  }
  let routineScheduler: ReturnType<typeof createCliScheduler> | undefined;
  let routines: ReturnType<typeof createBotRoutineService> | undefined;
  let proposals: ReturnType<typeof createBotRoutineProposalService> | undefined;
  let wakeUps: ReturnType<typeof createBotWakeUps> | undefined;
  const deliveryLog = createBotDeliveryLog({ profileDir: () => agentDir });
  let pushDeliverySink:
    | ((row: {
        id: string;
        botId: string;
        class: BotDeliveryClass;
        title: string;
        body: string;
        status?: "succeeded" | "failed" | "info";
        dedupeKey: string;
        routineId?: string;
        requestId?: string;
        requiredCapability?: string;
        quiet?: boolean;
      }) => void)
    | undefined;
  const deliveryFunnel = createBotDeliveryFunnel({
    log: deliveryLog,
    gate: createBotDeliveryGate({
      settings: async (botId) =>
        resolveBotInterruptions((await botStore.get(botId))?.interruptions),
      sentToday: async (botId, dayStart, now) =>
        countedToday(await deliveryLog.list(botId), dayStart, now),
      timeZone: () => Intl.DateTimeFormat().resolvedOptions().timeZone,
    }),
    botName: async (botId) => (await botStore.get(botId))?.name,
    inFront: () => false,
    push: (input) => {
      try {
        pushDeliverySink?.({
          id: input.requestId ?? input.dedupeKey,
          botId: input.botId,
          class: input.class,
          title: input.title,
          body: input.body,
          ...(input.status ? { status: input.status } : {}),
          dedupeKey: input.dedupeKey,
          ...(input.routineTask?.id ? { routineId: input.routineTask.id } : {}),
          ...(input.requestId ? { requestId: input.requestId } : {}),
          ...(input.requiredCapability ? { requiredCapability: input.requiredCapability } : {}),
          ...(input.quiet ? { quiet: true } : {}),
        });
      } catch {
        // Push fan-out is best-effort and never blocks local delivery.
      }
    },
    mac: async () => undefined,
    now: Date.now,
  });
  let deliveryFlushTimer: ReturnType<typeof setTimeout> | undefined;
  let deliveryFlushStopped = false;
  const scheduleDeliveryFlush = () => {
    if (deliveryFlushStopped) return;
    void deliveryFunnel
      .flush(Date.now())
      .then((next) => {
        if (deliveryFlushTimer) clearTimeout(deliveryFlushTimer);
        deliveryFlushTimer = undefined;
        if (deliveryFlushStopped || next === undefined) return;
        deliveryFlushTimer = setTimeout(
          scheduleDeliveryFlush,
          Math.max(1_000, Math.min(5 * 60_000, next - Date.now())),
        );
        deliveryFlushTimer.unref?.();
      })
      .catch(() => {
        if (deliveryFlushStopped) return;
        if (deliveryFlushTimer) clearTimeout(deliveryFlushTimer);
        deliveryFlushTimer = setTimeout(scheduleDeliveryFlush, 60_000);
        deliveryFlushTimer.unref?.();
      });
  };
  const marker = cliDurableBotMarker(agentDir);
  const durable =
    marker?.state === "enabled"
      ? await createCliDurableBots(agentDir, {
          application,
          botStore,
          capabilities,
          authority,
          tools,
          pauses,
          routines: () => routines,
          proposals: () => proposals,
          wakeUps: () => wakeUps,
          routineApprovedReadActions: async (botId, taskId) => {
            const task = await routineScheduler?.store.get(taskId);
            return task?.botId === botId && task.wakeUp === undefined
              ? task.approvedReadActions
              : undefined;
          },
          forgetDeliveryLog: (botId) => deliveryLog.forgetBot(botId),
          messagingEnabled: async () => botMessagingEnabled(await settings.load()),
          instructions: async (admission) => {
            await admission.revalidateBeforeEffect();
            const bot = await botStore.get(admission.authority.botId);
            if (!bot) throw new Error("Bot is unavailable.");
            return `You are ${bot.name}. Follow these Bot instructions within the granted tools and access:\n${bot.instructions}`;
          },
          deleteRoutines: async (botId) => {
            const { createCliScheduler } = await import("./schedules.ts");
            const schedules = routineScheduler ?? createCliScheduler(agentDir);
            for (const task of await schedules.store.list())
              if (task.botId === botId) await schedules.service.remove(task.id);
          },
        })
      : undefined;
  return {
    application,
    botStore,
    capabilities,
    catalog,
    managedWorkspace,
    mutationGate,
    inventoryLeases,
    authority,
    tools,
    durable,
    deliveryLog,
    setPushDeliverySink(sink: typeof pushDeliverySink) {
      pushDeliverySink = sink;
      if (sink && routineScheduler) scheduleDeliveryFlush();
    },
    isPaused,
    assertNotPaused,
    /** A paired device's Bot-chat writes: one Bot at a time, and ordered against `enable-durable`. */
    legacyChatMutations: {
      run: <T>(botId: string, operation: () => Promise<T>) =>
        legacyChatFence.shared(() => mutationGate.run(botId, operation)),
    },
    get routines() {
      return routines;
    },
    get proposals() {
      return proposals;
    },
    setScheduler(scheduler: ReturnType<typeof createCliScheduler>) {
      if (!durable) return;
      routineScheduler = scheduler;
      const runtime = durable.runtime;
      const resolveOrigin = createBotOpenWorkRoutineOrigin({
        task: (id) => scheduler.store.get(id).then((task) => task ?? undefined),
        run: (id, requestId) => scheduler.store.runById(id, requestId),
        events: async () => [],
      });
      // RoutineRun / RoutineFailed hooks run in the Bot's folder.
      scheduler.setBotPorts({
        ...runtime,
        send: createBotRoutineOriginSender({
          resolveOrigin,
          send: (botId, input) => runtime.send(botId, input),
        }),
        wakeUpAllowed: async (botId, generation) => {
          const current = await botStore.wakeUpGeneration(botId);
          return current !== null && current === (generation ?? "");
        },
        routineNotes: async (botId, taskId) => {
          const [notes, waits] = await Promise.all([
            durable.notesStore.read(botId, taskId).catch(() => ({})),
            durable.waitStore.matchingForRoutine(botId, taskId).catch(() => []),
          ]);
          return [renderBotRoutineNotes(notes), renderActiveBotWaits(waits)]
            .filter(Boolean)
            .join("\n\n");
        },
        consumeNoUpdate: async (botId, requestId) => {
          const inMemory = durable.noUpdateTracker.consume(botId, requestId);
          const persisted = await runtime
            .consumeRoutineNoUpdate(botId, requestId)
            .catch(() => false);
          return inMemory || persisted;
        },
        hookCwd: async (botId) => (await managedWorkspace.resolve(botId)).homePath,
        hookReport: (botId, lines) => {
          for (const line of lines)
            process.stderr.write(
              `aiden: Bot ${botId} routine hook: ${line.replace(/[\r\n]+/gu, " ").slice(0, 500)}\n`,
            );
        },
      });
      scheduler.setBotDelivery(async (input) => {
        const outcome = await deliveryFunnel.deliver(input);
        if (outcome === "deferred") scheduleDeliveryFlush();
        return outcome;
      });
      scheduler.setOnBotRoutineRemoved(async (botId, routineId) => {
        await Promise.all([
          durable.waitStore.clearForRoutine(botId, routineId),
          durable.notesStore.clear(botId, routineId),
        ]);
      });
      routines = createBotRoutineService({
        store: scheduler.store,
        service: scheduler.service,
        botExists: async (botId) => Boolean(await botStore.get(botId)),
        isPaused,
        defaultTimezone: () => Intl.DateTimeFormat().resolvedOptions().timeZone,
        notifyChanged: () => {},
      });
      proposals = createBotRoutineProposalService({
        profileDir: () => agentDir,
        routines,
        defaultTimezone: () => Intl.DateTimeFormat().resolvedOptions().timeZone,
        appendEntry: (botId, kind, data) =>
          durable.runtime.appendEntry(botId, kind, data as JsonValue),
        conversationEntries: async (botId) =>
          (await (await durable.runtime.conversation(botId)).context(BACKGROUND_CONTEXT)).entries,
      });
      wakeUps = createBotWakeUps({
        store: scheduler.store,
        routines,
        timezone: () => Intl.DateTimeFormat().resolvedOptions().timeZone,
        generation: (botId) => botStore.wakeUpGeneration(botId),
      });
      if (pushDeliverySink) scheduleDeliveryFlush();
    },
    /**
     * False once durable Bot sessions are on or being enabled: legacy Bot chats
     * are then history only. An unreadable marker counts as enabled, so it
     * fails closed for Bot chats and never throws into a caller.
     */
    legacyChatsAllowed: () => {
      if (durable) return false;
      try {
        return !cliDurableBotMarker(agentDir);
      } catch {
        return false;
      }
    },
    assertLegacyChatAllowed() {
      if (durable || cliDurableBotMarker(agentDir))
        throw new Error(
          "This Bot uses durable sessions. Restart the daemon after migration and use bots send or the Bot session endpoint.",
        );
    },
    async instructions(admission: BotRuntimeAuthorityAdmission) {
      await admission.revalidateBeforeEffect();
      const bot = await botStore.get(admission.authority.botId);
      if (!bot) throw new Error("Bot is unavailable.");
      return `You are ${bot.name}. Follow these Bot instructions within the granted tools and access:\n${bot.instructions}`;
    },
    async preflight(input: {
      audienceId: string;
      botId: string;
      chatId: string;
      providerId: string;
      model: string;
    }) {
      if (durable || cliDurableBotMarker(agentDir))
        throw new Error("Use the durable Bot session endpoint.");
      await assertNotPaused(input.botId);
      const lease = await authority.admit(input);
      try {
        assertBotRuntimeProviderSelection(lease.authority.provider, input);
        await lease.revalidateBeforeEffect();
        return { supportsCompanionImages: Boolean(lease.authority.visionProvider) };
      } finally {
        lease.release();
      }
    },
    async stop() {
      deliveryFlushStopped = true;
      if (deliveryFlushTimer) clearTimeout(deliveryFlushTimer);
      deliveryFlushTimer = undefined;
      await durable?.messages.dispose();
      await durable?.runtime.shutdown();
      watcher.close();
      inventoryLeases.invalidate("inventory_changed");
      await mcp.close();
    },
    async command(args: string[]) {
      const [action = "list", id, input] = args,
        audienceId = CLI_BOT_OWNER_AUDIENCE_ID;
      switch (action) {
        case "enable-durable":
          return enableCliDurableBots(agentDir, daemon, legacyChatFence);
        case "session":
          if (!durable) throw new Error("Run bots enable-durable, then restart the daemon.");
          return durable.runtime.state(id);
        case "send": {
          if (!durable || !id || !input) throw new Error(BOTS_USAGE.send);
          const fields = requireJsonFile<Record<string, unknown>>(input, BOTS_USAGE.send);
          const { botId, ...message } = parseBotSend({ ...fields, botId: id });
          return durable.runtime.send(botId, message);
        }
        case "resume":
          if (!durable || !input) throw new Error("Provide a Bot id and request UUID.");
          return durable.runtime.resume(id, input);
        case "dismiss":
          if (!durable || !input) throw new Error("Provide a Bot id and request UUID.");
          return durable.runtime.dismiss(id, input);
        case "stop":
          if (!durable) throw new Error("Durable sessions are not enabled.");
          return durable.runtime.stop(id);
        case "delete":
          if (!durable) throw new Error("Durable sessions are not enabled.");
          return durable.runtime.deleteBot(id);
        case "approvals":
          return durable?.approvals.pending(id).map(publicBotApprovalPrompt) ?? [];
        case "approve":
          if (!durable || !["allow", "deny"].includes(input))
            throw new Error("Usage: bots approve <wait-id> allow|deny");
          return durable.approvals.decide(id, input as "allow" | "deny");
        case "list":
          return application.list();
        case "get":
          return application.get(id);
        case "catalog":
          return application.capabilityCatalog(audienceId, id);
        case "notice":
          return application.noticeStatus(audienceId);
        case "acknowledge":
          return application.acknowledgeNotice(audienceId, parseAcknowledgement(id));
        case "create":
          return application.createBot({
            audienceId,
            ...requireJsonFile<{ bot: BotCreateInput; access?: BotAccessUpdate }>(
              id,
              BOTS_USAGE.create,
            ),
          });
        case "update":
          return application.updateBot(requireJsonFile<BotUpdateInput>(id, BOTS_USAGE.update));
        case "access":
          if (!id) throw new Error(BOTS_USAGE.access);
          return input
            ? application.updateBotAccess({
                audienceId,
                botId: id,
                ...requireJsonFile<{ expectedRevision: string; access: BotAccessUpdate }>(
                  input,
                  BOTS_USAGE.access,
                ),
              })
            : application.getBotAccess(id);
        case "chat":
          if (!id) throw new Error(BOTS_USAGE.chat);
          return application.createChat({
            audienceId,
            botId: id,
            ...requireJsonFile<{ providerId: string; model: string }>(input, BOTS_USAGE.chat),
          });
        case "chat-access":
          return application.updateChatAccess({
            audienceId,
            ...requireJsonFile<{
              botId: string;
              chatId: string;
              expectedRevision: string;
              access: BotChatAccessUpdate;
            }>(id, BOTS_USAGE.chatAccess),
          });
        case "pause":
          if (!id) throw new Error("Usage: bots pause <bot-id>");
          return pauseBot(id);
        case "unpause":
          if (!id) throw new Error("Usage: bots unpause <bot-id>");
          await (durable ? durable.runtime.unpause(id) : pauses.unpause(id));
          return { botId: id, paused: false };
        default:
          throw new Error(
            "Usage: bots list|get|catalog|notice|acknowledge|create|update|access|chat|chat-access|pause|unpause",
          );
      }
    },
  };
}
