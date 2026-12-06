import { COMPOSIO_SERVICE_SERVER_ID } from "../../renderer/shared/composio-service.js";
import { localComputerNoun } from "../../renderer/shared/computer-noun.js";
import { createBotCapabilityOpaqueIdMint } from "./bot-capability-bindings.js";
import {
  botConnectionCapabilityIdentity,
  COMPOSIO_SERVICE_ACCESS_IDENTITY,
} from "./bot-connection-capability-identity.js";
import { createBotSkillApprovals } from "./bot-skill-approvals.js";
import type { DiscoveredSkill } from "./types.js";
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { app, logger } from "../platform.js";
import { isSubsystemLoaded } from "../loaded-subsystems.js";
import { readPersistedApprovedRoots } from "./aiden-remote-startup-restore.js";
import { createBotCapabilityCatalogMainService } from "./bot-capability-catalog-main.js";
import { createBotCapabilityInventoryPorts } from "./bot-capability-inventory-ports.js";
import { createBotCapabilityIncarnationStore } from "./bot-capability-incarnation-store.js";
import {
  botMcpCredentialSignature,
  createBotProviderCredentialSignature,
} from "./bot-capability-credential-signatures.js";
import { createBotCapabilityOpaqueKeyStore } from "./bot-capability-key-store.js";
import {
  botCapabilityAuthorityAccountForCanonicalRoot,
  createBotAuthorities,
} from "./bot-capability-authority.js";
import { createBotCapabilityMigrationSeal } from "./bot-capability-migration-seal.js";
import { createBotCapabilityStore } from "./bot-capability-store.js";
import { createBotCapabilityStateCheckpoint } from "./bot-capability-state-checkpoint.js";
import { createBotLifecycleJournal } from "./bot-lifecycle-journal.js";
import { createBotManagedWorkspaceService } from "./bot-managed-workspace.js";
import { configStore } from "./config-store.js";
import { listConfiguredProviders } from "./provider-list-main.js";
import {
  createBotMcpScopeCache,
  resolveBotMcpConnectionIdentities,
  resolveBotMcpInventory,
  type BotMcpInspectionFailureReport,
} from "./bot-mcp-inventory.js";
import { mcpDiagnostics } from "./mcp-failure-diagnostics.js";
import {
  resolveBotCapabilitySkills,
  resolveBotRuntimeSkillBindings,
} from "./bot-skill-inventory.js";
import { discoverSkillCandidates } from "./skills-discovery.js";
import { subagentsEnabled } from "./subagents/feature-flag.js";
import { botCapabilityFactsFingerprint } from "./bot-capability-catalog-core.js";
import { botStore } from "./bot-store.js";
import { chatStore } from "./chat-store.js";
import {
  botRuntimeInventoryLeases,
  invalidateBotRuntimeInventoryAuthority,
} from "./bot-runtime-inventory-lease.js";
import { BotSkillContentWatcher } from "./bot-skill-content-watcher.js";
import { skillRegistry } from "./skill-registry-main.js";
import { webSearchService } from "./web-search-main.js";
import { hostPlatformCapabilities } from "./host-platform-capabilities.js";

export const BOT_SERVICE_DIRECTORY = "bot-service";

export function botServiceRoot(): string {
  return path.join(app.getPath("userData"), BOT_SERVICE_DIRECTORY);
}

/** Establish the shared private root before any independent store opens it. */
export async function prepareBotServiceStorage(): Promise<void> {
  const root = botServiceRoot();
  await fs.mkdir(root, { recursive: true, mode: 0o700 });
  const info = await fs.lstat(root);
  if (info.isSymbolicLink() || !info.isDirectory()) {
    throw new Error("Bot service storage is not a private directory.");
  }
  const getuid = process.getuid;
  if (typeof getuid === "function" && info.uid !== getuid()) {
    throw new Error("Bot service storage is not owned by the current user.");
  }
  await fs.chmod(root, 0o700);
}

const opaqueKeyStore = createBotCapabilityOpaqueKeyStore({
  root: botServiceRoot,
});

export const botSkillContentWatcher = new BotSkillContentWatcher(() => {
  skillRegistry.invalidate();
  invalidateBotRuntimeInventoryAuthority("skill_content");
});

/** Which home skills of a Bot the person approved (spec 2026-10-27 §7 L0). */
export const botSkillApprovals = createBotSkillApprovals({
  profileDir: () => app.getPath("userData"),
});

/** A skill found in a Bot's folder that nobody approved waits on one review card. */
function reportUnapprovedHomeSkills(botId: string, found: readonly DiscoveredSkill[]): void {
  void import("./bot-skills/proposals-main.js")
    .then(({ reviewHomeSkills }) => reviewHomeSkills(botId, found))
    .catch((error: unknown) =>
      logger.warn("bots", `Bot ${botId} skill review card failed.`, error),
    );
}

/** A Bot skill was added or approved: reload skills and Bot authority. */
export function invalidateBotSkills(): void {
  skillRegistry.invalidate();
  invalidateBotRuntimeInventoryAuthority("skill_content");
}

/** Skill names in use for a Bot, and where each comes from. */
export async function botSkillNameSources(
  botId: string,
): Promise<Map<string, "configured" | "workspace" | "global">> {
  const sources = new Map<string, "configured" | "workspace" | "global">();
  const home = (await botManagedWorkspace.resolve(botId)).homePath;
  for (const skill of await discoverSkillCandidates(home)) {
    if (skill.source === "workspace") sources.set(skill.name, "workspace");
  }
  for (const skill of await discoverSkillCandidates(undefined)) {
    if (skill.source === "global") sources.set(skill.name, "global");
  }
  for (const skill of await configStore.listSkills()) sources.set(skill.name, "configured");
  return sources;
}

/** Main-only join from exact Bot grants to the existing runtime skill registry. */
export async function resolveBotRuntimeSkills(botId: string) {
  const skills = await resolveBotRuntimeSkillBindings({
    isEnabled: async () => (await configStore.getSettings()).skillsEnabled !== false,
    loadIdentityKey: () => opaqueKeyStore.load(),
    listConfigured: () => configStore.listSkills(),
    botId,
    loadBotHomePath: async () => (await botManagedWorkspace.resolve(botId)).homePath,
    discover: (workspaceRoot) => discoverSkillCandidates(workspaceRoot),
    // Approval is of exact content, keyed by its fingerprint.
    isHomeSkillApproved: (_stableId, fingerprint) =>
      botSkillApprovals.isApproved(botId, fingerprint, fingerprint),
    onUnapprovedHomeSkills: (found) => reportUnapprovedHomeSkills(botId, found),
  });
  await botSkillContentWatcher.watchSkillFiles(
    skills.flatMap(({ runtimePath }) => (runtimePath ? [runtimePath] : [])),
  );
  return skills;
}

let capabilityAuthorityAccountPromise: Promise<string> | undefined;
const capabilityAuthorityAccount = (): Promise<string> => {
  capabilityAuthorityAccountPromise ??= fs
    .realpath(app.getPath("userData"))
    .then(botCapabilityAuthorityAccountForCanonicalRoot)
    .catch((error) => {
      capabilityAuthorityAccountPromise = undefined;
      throw error;
    });
  return capabilityAuthorityAccountPromise;
};
const capabilityAuthorities = createBotAuthorities({ account: capabilityAuthorityAccount });
const capabilityStateCheckpoint = createBotCapabilityStateCheckpoint({
  root: botServiceRoot,
  keyStore: opaqueKeyStore,
  anchor: capabilityAuthorities.anchor,
  bootstrapMarker: capabilityAuthorities.bootstrapMarker,
  inspectInitialBootstrap: async () => {
    const [storedBotIds, chats] = await Promise.all([botStore.storedIds(), chatStore.list()]);
    const botIds = new Set(storedBotIds);
    const botChats = chats.filter(({ botId }) => botId !== undefined);
    if (botIds.size === 0 && botChats.length === 0) return "clean";
    return botChats.every(({ botId }) => botId !== undefined && botIds.has(botId))
      ? "legacy"
      : "deny";
  },
});

export const botCapabilityStore = createBotCapabilityStore({
  root: botServiceRoot,
  checkpoint: capabilityStateCheckpoint,
});
const capabilityIncarnations = createBotCapabilityIncarnationStore(botCapabilityStore);

/** Fresh durable identities for the exact Bot-to-child MCP authority join. */
export function resolveBotRuntimeMcpConnectionIdentities(signal: AbortSignal) {
  return resolveBotMcpConnectionIdentities(signal, {
    listServers: () => configStore.listMcpServers(),
    credentialSignature: async (server, currentSignal) => {
      if (currentSignal.aborted) throw currentSignal.reason;
      return botMcpCredentialSignature(server, await opaqueKeyStore.load());
    },
    incarnations: capabilityIncarnations,
  });
}
export const botManagedWorkspace = createBotManagedWorkspaceService({
  root: botServiceRoot,
});
export const botLifecycleJournal = createBotLifecycleJournal({
  root: botServiceRoot,
});
export const botCapabilityMigrationSeal = createBotCapabilityMigrationSeal({
  root: botServiceRoot,
});

const botProviderCredentialSignature = createBotProviderCredentialSignature();

/** How long a runtime capability snapshot answers later reads at the same inventory revision. */
const BOT_RUNTIME_SNAPSHOT_REUSE_MS = 3_000;

// Shared across catalog snapshots so admission and per-effect revalidation do
// not re-open every MCP server. Any Bot inventory fence (MCP configuration or
// credential mutation, observed drift) forces fresh inspections. A server that
// failed is skipped and retried in the background, so it cannot hold every Bot
// turn at the discovery deadline.
const botMcpScopeCache = createBotMcpScopeCache({
  generation: () => botRuntimeInventoryLeases.revision(),
  reportFailure: reportBotMcpInspectionFailure,
});

function reportBotMcpInspectionFailure(report: BotMcpInspectionFailureReport): void {
  mcpDiagnostics.degraded(report.server, report.error, {
    phase: "mcp-bot-inventory",
    ...(report.kind === "timed_out" ? { outcome: "timed-out" as const } : {}),
    extra: { keptLastGood: report.keptLastGood },
  });
}

export const botCapabilityCatalog = createBotCapabilityCatalogMainService(
  createBotCapabilityInventoryPorts({
    loadOpaqueSelectionKey: () => opaqueKeyStore.load(),
    loadNoticeStatus: (audienceId) => botCapabilityStore.noticeStatus(audienceId),
    // Bots and ordinary chats must see the same main-owned provider authority.
    // The inventory adapter below removes unconfigured connections and applies
    // the narrower Bot protocol bounds before anything reaches iOS.
    listProviders: listConfiguredProviders,
    providerCredentialSignature: async (provider, signal) => {
      if (signal.aborted) throw signal.reason;
      return botProviderCredentialSignature(provider, await opaqueKeyStore.load(), signal);
    },
    listMcpServers: () => configStore.listMcpServers(),
    inspectMcpScopes: (signal) =>
      resolveBotMcpInventory(signal, {
        listServers: () => configStore.listMcpServers(),
        credentialSignature: async (server, currentSignal) => {
          if (currentSignal.aborted) throw currentSignal.reason;
          return botMcpCredentialSignature(server, await opaqueKeyStore.load());
        },
        inspectTools: async (server, inspectSignal) => {
          const { inspectConfiguredMcpToolsForBotCatalog } = await import("./mcp.js");
          const tools = await inspectConfiguredMcpToolsForBotCatalog(server, inspectSignal);
          mcpDiagnostics.recovered(server);
          return tools;
        },
        incarnations: capabilityIncarnations,
        scopeCache: botMcpScopeCache,
        reportFailure: reportBotMcpInspectionFailure,
      }),
    listSkills: (target) =>
      resolveBotCapabilitySkills({
        isEnabled: async () => (await configStore.getSettings()).skillsEnabled !== false,
        loadIdentityKey: () => opaqueKeyStore.load(),
        listConfigured: () => configStore.listSkills(),
        ...(target
          ? {
              botId: target.botId,
              loadBotHomePath: async () =>
                (await botManagedWorkspace.resolve(target.botId)).homePath,
              isHomeSkillApproved: (_stableId: string, fingerprint: string) =>
                botSkillApprovals.isApproved(target.botId, fingerprint, fingerprint),
            }
          : {}),
        discover: (workspaceRoot) => discoverSkillCandidates(workspaceRoot),
      }),
    listApprovedLocations: async () => {
      // Read persisted roots directly when Remote is not loaded so Bot
      // capability checks never pull Remote initialization into startup.
      const persistedRoots = isSubsystemLoaded("aidenRemote")
        ? null
        : await readPersistedApprovedRoots(app.getPath("userData"));
      const roots =
        persistedRoots ??
        (
          await (
            await (await import("./aiden-remote-service-main.js")).getAidenRemoteRuntime()
          ).state.snapshot()
        ).approvedRoots;
      return roots.map((root) => ({
        sourceId: root.id,
        label: root.label,
        description: `A folder approved on this ${localComputerNoun(process.platform)}.`,
        available: true,
        scopeFingerprint: botCapabilityFactsFingerprint({
          device: root.device,
          inode: root.inode,
          policyRevision: root.policyRevision,
        }),
      }));
    },
    incarnations: capabilityIncarnations,
    getSettings: () => configStore.getSettings(),
    webSearchAvailability: async () => {
      const availability = await webSearchService.availability();
      return { ready: availability.ready };
    },
    subagentsAvailable: () => subagentsEnabled(),
    computerUseSupported: () => hostPlatformCapabilities().computerUse,
    // Loaded lazily: the browser service pulls in Electron's web contents.
    browserAgentAccess: async () =>
      (await import("./browser/service.js")).browserService.agentAccessDefaultAllowed(),
    // Never on Linux or Intel Macs; elsewhere once Settings → Computers & VMs → Bot computers is set up.
    botComputersReady: async () => {
      const { botComputers, botComputersEnabled } =
        await import("./bot-computers/bot-computers-main.js");
      return botComputersEnabled() && (await botComputers().host.baseReady());
    },
  }),
  {
    onRuntimeSnapshot: (botId, snapshot) => {
      botRuntimeInventoryLeases.publishFingerprint(
        botId === undefined ? "global" : `bot:${botId}`,
        snapshot.catalog.revision,
      );
    },
    // A Bot turn reads its authority more than a dozen times before one model
    // request; reading the whole inventory each time made every message wait
    // seconds. Any hooked change moves the revision and is seen at once.
    runtimeReuse: {
      revision: () => botRuntimeInventoryLeases.revision(),
      ttlMs: BOT_RUNTIME_SNAPSHOT_REUSE_MS,
    },
  },
);

/** Model-free source ceilings; no providers, MCP inventory or credentials are read. */
export async function botConnectorSourceSelectionIds(serverId: string) {
  const mint = createBotCapabilityOpaqueIdMint(await opaqueKeyStore.load());
  return {
    connectionId: mint(
      "connection",
      botConnectionCapabilityIdentity({
        sourceId: serverId,
        ...(serverId === COMPOSIO_SERVICE_SERVER_ID
          ? { accessIdentity: COMPOSIO_SERVICE_ACCESS_IDENTITY }
          : {}),
      }),
      "0".repeat(64),
    ),
    schedulesId: mint("other", "schedules", "0".repeat(64)),
  };
}

import { registerLoadedSubsystem } from "../loaded-subsystems.js";
registerLoadedSubsystem("botSkillContentWatcher", botSkillContentWatcher);
