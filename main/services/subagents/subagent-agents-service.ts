// Shared Electron-free Custom Subagent Service (Desktop main + `aiden serve`).
//
// Owns the profile-side `SubagentAgentTrustStore` (`<profileRoot>/subagent-agents-trust.json`),
// additively registers protected config roots so agent file tools can never edit
// `~/.aiden/agents` or the trust store, and enforces TOCTOU re-read/re-hash on
// both user approval and runtime launch.

import * as path from "node:path";
import type {
  SubagentAgentApproveRequest,
  SubagentAgentListingItem,
  SubagentAgentRevokeRequest,
  SubagentAgentsListResponse,
} from "../../../renderer/shared/subagent-agents.js";
import { addProtectedAgentConfigRoots } from "../protected-agent-config-paths.js";
import type {
  ApprovedCustomAgentInventoryItem,
  CustomSubagentEntry,
  ResolvedApprovedCustomSubagent,
} from "./agent-discovery.js";
import { SUBAGENT_AGENTS_TRUST_FILENAME, SubagentAgentTrustStore } from "./agent-trust-store.js";
import { subagentCustomAgentsEnabled } from "./feature-flag.js";

let agentDiscoveryPromise: Promise<typeof import("./agent-discovery.js")> | null = null;
function loadAgentDiscovery(): Promise<typeof import("./agent-discovery.js")> {
  agentDiscoveryPromise ??= import("./agent-discovery.js").catch((error: unknown) => {
    agentDiscoveryPromise = null;
    throw error;
  });
  return agentDiscoveryPromise;
}

export interface SubagentAgentsWorkspaceRef {
  readonly id: string;
  readonly name: string;
  readonly folderPath: string;
}

export interface CreateSubagentAgentsServiceInput {
  readonly profileRoot: () => string;
  readonly homeDir: () => string;
  readonly listWorkspaces?: () => Promise<readonly SubagentAgentsWorkspaceRef[]>;
  readonly isEnabled?: () => boolean;
  readonly now?: () => number;
}

export interface SubagentAgentsService {
  readonly trustStore: SubagentAgentTrustStore;
  load(): Promise<void>;
  flush(): Promise<void>;
  list(): Promise<SubagentAgentsListResponse>;
  listApprovedForWorkspace(
    workspaceRoot?: string,
  ): Promise<readonly ApprovedCustomAgentInventoryItem[]>;
  resolveForLaunch(
    agentName: string,
    workspaceRoot?: string,
  ): Promise<ResolvedApprovedCustomSubagent>;
  approve(request: SubagentAgentApproveRequest): Promise<SubagentAgentsListResponse>;
  revoke(request: SubagentAgentRevokeRequest): Promise<SubagentAgentsListResponse>;
}

function projectCustomEntry(entry: CustomSubagentEntry): SubagentAgentListingItem {
  const def = entry.definition;
  const scopeTag = entry.source === "project" ? (entry.workspaceId ?? entry.canonicalRoot) : "user";
  return {
    id: `${entry.source}:${scopeTag}:${entry.relativePath}`,
    source: entry.source,
    name: def?.name ?? path.basename(entry.relativePath, path.extname(entry.relativePath)),
    baseRole: def?.baseRole ?? "scout",
    description: def?.description ?? "",
    status: entry.status,
    shadowsBuiltin: entry.shadowsBuiltin,
    relativePath: entry.relativePath,
    ...(entry.workspaceId ? { workspaceId: entry.workspaceId } : {}),
    ...(entry.workspaceName ? { workspaceName: entry.workspaceName } : {}),
    ...(entry.source === "project" ? { workspaceRoot: entry.canonicalRoot } : {}),
    ...(def ? { digest: def.digest } : {}),
    ...(def?.maxTurns !== undefined ? { maxTurns: def.maxTurns } : {}),
    ...(def?.defaultContext ? { defaultContext: def.defaultContext } : {}),
    ...(def?.capabilities ? { capabilities: def.capabilities } : {}),
    ...(def?.tools ? { tools: [...def.tools] } : {}),
    ...(def?.model ? { model: def.model } : {}),
    ...(def?.effort ? { effort: def.effort } : {}),
    ...(def?.memory?.enabled !== undefined ? { memoryEnabled: def.memory.enabled } : {}),
    ...(def ? { promptBody: def.promptBody } : {}),
    ...(entry.error ? { error: entry.error } : {}),
  };
}

export function createSubagentAgentsService(
  input: CreateSubagentAgentsServiceInput,
): SubagentAgentsService {
  const trustStore = new SubagentAgentTrustStore(input.profileRoot, input.now);
  const isEnabled = input.isEnabled ?? subagentCustomAgentsEnabled;
  let lastLoadError: string | undefined;

  const registerProtectedRoots = (): void => {
    const profileDir = input.profileRoot();
    const home = input.homeDir();
    addProtectedAgentConfigRoots([
      path.join(profileDir, SUBAGENT_AGENTS_TRUST_FILENAME),
      path.join(home, ".aiden", "agents"),
    ]);
  };
  registerProtectedRoots();

  const ensureLoaded = async (): Promise<void> => {
    registerProtectedRoots();
    await trustStore.flush();
    try {
      await trustStore.load();
      lastLoadError = undefined;
    } catch (error) {
      lastLoadError = error instanceof Error ? error.message : String(error);
    }
  };

  const resolveWorkspaceById = async (
    workspaceId: string | undefined,
  ): Promise<SubagentAgentsWorkspaceRef | undefined> => {
    if (!workspaceId || !input.listWorkspaces) return undefined;
    const workspaces = await input.listWorkspaces();
    return workspaces.find((ws) => ws.id === workspaceId);
  };

  const list = async (): Promise<SubagentAgentsListResponse> => {
    await ensureLoaded();
    const enabled = isEnabled();
    const [workspaces, { discoverSubagentAgents }] = await Promise.all([
      input.listWorkspaces ? input.listWorkspaces() : Promise.resolve([]),
      loadAgentDiscovery(),
    ]);
    const inventory = await discoverSubagentAgents({
      homeDir: input.homeDir(),
      workspaces: workspaces
        .filter((ws) => typeof ws.folderPath === "string" && ws.folderPath.length > 0)
        .map((ws) => ({
          workspaceId: ws.id,
          workspaceName: ws.name,
          workspaceRoot: ws.folderPath,
        })),
      trustStore,
    });

    const agents: SubagentAgentListingItem[] = [
      ...inventory.builtins.map((item) => ({
        id: `builtin:${item.name}`,
        source: "builtin" as const,
        name: item.name,
        baseRole: item.baseRole,
        description: item.description,
        status: "approved" as const,
        shadowsBuiltin: false,
      })),
      ...inventory.user.map(projectCustomEntry),
      ...inventory.project.map(projectCustomEntry),
    ];

    return {
      enabled,
      ...(lastLoadError ? { trustStoreError: lastLoadError } : {}),
      agents,
    };
  };

  return {
    trustStore,

    async load(): Promise<void> {
      registerProtectedRoots();
      try {
        await trustStore.load();
        lastLoadError = undefined;
      } catch (error) {
        lastLoadError = error instanceof Error ? error.message : String(error);
        throw error;
      }
    },

    flush(): Promise<void> {
      return trustStore.flush();
    },

    list,

    async listApprovedForWorkspace(
      workspaceRoot?: string,
    ): Promise<readonly ApprovedCustomAgentInventoryItem[]> {
      if (!isEnabled()) return [];
      await ensureLoaded();
      if (trustStore.hasReadError) return [];
      const { listApprovedCustomSubagentsForWorkspace } = await loadAgentDiscovery();
      return listApprovedCustomSubagentsForWorkspace({
        homeDir: input.homeDir(),
        workspaceRoot,
        trustStore,
      });
    },

    async resolveForLaunch(
      agentName: string,
      workspaceRoot?: string,
    ): Promise<ResolvedApprovedCustomSubagent> {
      if (!isEnabled()) {
        throw new Error("Custom subagents are disabled.");
      }
      await ensureLoaded();
      if (trustStore.hasReadError) {
        throw new Error(
          lastLoadError ??
            "Custom agent trust store could not be loaded; refusing custom agent launch.",
        );
      }
      const { resolveApprovedCustomSubagentForLaunch } = await loadAgentDiscovery();
      return resolveApprovedCustomSubagentForLaunch({
        agentName,
        homeDir: input.homeDir(),
        workspaceRoot,
        trustStore,
      });
    },

    async approve(request: SubagentAgentApproveRequest): Promise<SubagentAgentsListResponse> {
      await ensureLoaded();
      if (trustStore.hasReadError) {
        throw new Error(
          lastLoadError ??
            "Custom agent trust store could not be loaded; repair it before approving.",
        );
      }
      let workspaceRoot: string | undefined;
      if (request.source === "project") {
        const ws = await resolveWorkspaceById(request.workspaceId);
        if (!ws?.folderPath) {
          throw new Error("Project custom agent approval requires a valid configured workspace.");
        }
        workspaceRoot = ws.folderPath;
      }
      const { approveCustomSubagentOnDisk } = await loadAgentDiscovery();
      await approveCustomSubagentOnDisk({
        source: request.source,
        homeDir: input.homeDir(),
        workspaceRoot,
        relativePath: request.relativePath,
        expectedDigest: request.expectedDigest,
        trustStore,
      });
      return list();
    },

    async revoke(request: SubagentAgentRevokeRequest): Promise<SubagentAgentsListResponse> {
      await ensureLoaded();
      if (trustStore.hasReadError) {
        throw new Error(
          lastLoadError ??
            "Custom agent trust store could not be loaded; repair it before revoking.",
        );
      }
      let canonicalRoot: string;
      if (request.source === "project") {
        const ws = await resolveWorkspaceById(request.workspaceId);
        if (!ws?.folderPath) {
          throw new Error("Project custom agent revocation requires a valid configured workspace.");
        }
        const fs = await import("node:fs/promises");
        canonicalRoot = await fs.realpath(ws.folderPath);
      } else {
        const fs = await import("node:fs/promises");
        const userDir = path.join(input.homeDir(), ".aiden", "agents");
        canonicalRoot = await fs.realpath(userDir).catch(() => path.resolve(userDir));
      }
      const { normalizeRelativeAgentPath } = await loadAgentDiscovery();
      const normalizedRelative = normalizeRelativeAgentPath(request.relativePath);
      if (!normalizedRelative) {
        throw new Error("Invalid custom agent relative path.");
      }
      await trustStore.revoke({
        source: request.source,
        canonicalRoot,
        canonicalPath: normalizedRelative,
        digest: request.digest,
      });
      return list();
    },
  };
}
