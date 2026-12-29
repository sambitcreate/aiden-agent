/**
 * Durable memory for server chats: reuses Aiden's SQLite memory core
 * (main/services/memory-store.ts + memory-context.ts). The store lives in the
 * shared `~/.aiden/memory` root the desktop also uses, scoped to the
 * workspace's canonical folder hash — facts remembered here are recalled by
 * the desktop and vice versa. The legacy per-CLI store under
 * <agentDir>/memory is absorbed on first open. Model-proposed writes require
 * explicit owner approval per call and record `model_proposal` provenance tied
 * to the attended chat turn.
 *
 * Desktop parity note: the desktop injects the always-on memory prompt per
 * generation, gated by the memory settings. The CLI mirrors that by
 * re-checking the setting and re-reading facts at every turn boundary
 * (before_agent_start) instead of freezing a startup snapshot. Unattended
 * daemon chats (scheduled tasks) run read-only — matching the
 * desktop rule that unattended generations get recall but no durable writes.
 */

import { existsSync, mkdirSync } from "node:fs";
import { join } from "node:path";
import type { ExtensionFactory } from "@earendil-works/pi-coding-agent";
import type {
  MemoryProvenance,
  MemoryScope,
  MemoryStore,
} from "../../../../main/services/memory-store.js";
import {
  FORGET_MEMORY_TOOL_NAME,
  REMEMBER_MEMORY_TOOL_NAME,
  approvedMemoryFactLines,
  authorizeMemoryProposal,
  authorizeMemoryRemoval,
  createMemoryExtension,
  formatAlwaysOnMemory,
  formatMemoryFactLine,
} from "../../../../main/services/memory-context.js";
import type { ToolApprovalOutcome } from "../../../../main/services/tool-approval.js";
import {
  aidenExtensionToInlineFactory,
  type AidenExtensionShape,
} from "../pi-bridge/adapt-aiden-extension.ts";
import { sharedMemoryRoot } from "../../../../main/services/memory-shared.js";
import { legacyWorkspaceScopeIdMap, memoryEnabledFor, workspaceScopeId } from "./memory-scope.ts";

export async function createMemoryInlineExtension(options: {
  agentDir: string;
  workspaceRoot: string;
  /** Recall-only: no remember/forget tools (unattended generations). */
  readOnly?: boolean;
  /** Turn provenance for model-proposed writes; omitted means recall-only. */
  provenance?: MemoryProvenance;
  /**
   * Gains every fact line the always-on prompt tells the chat. The prompt
   * is not part of the session, so a compaction learns from this which
   * facts its summary must not keep, removed ones included.
   */
  toldFacts?: Set<string>;
  /** Ask the person to approve one proposed memory write or removal. */
  requestApproval?: (input: {
    toolCallId: string;
    toolName: string;
    summary: string;
    signal?: AbortSignal;
  }) => Promise<boolean | ToolApprovalOutcome>;
  /** Recheck generation and workspace authority after approval, before the write. */
  revalidateAfterApproval?: (input: { args: unknown; original: string }) => Promise<void>;
}): Promise<{
  name: string;
  factory: ExtensionFactory;
  close?: () => Promise<void>;
  /**
   * The fact lines the chat may be told now; none once memory is off.
   * Still answers after the session ended, for an idle cache warmer.
   */
  approvedFactLines?: () => Promise<string[]>;
  /**
   * This turn's system prompt before the always-on memory was appended, or
   * undefined when the turn told no memory: the stable head the cache
   * breakpoint extension splits at.
   */
  stableHead?: () => string | undefined;
  /** Write tools actually offered this turn (none for recall-only turns). */
  writeToolNames: ReadonlySet<string>;
}> {
  // Memory disabled → never open the store (no migration writes either).
  if (!memoryEnabledFor(options.agentDir, options.workspaceRoot)) {
    return { name: "aiden-memory", factory: () => undefined, writeToolNames: new Set() };
  }
  const root = sharedMemoryRoot(options.agentDir);
  const sharedDbFile = join(root, "memory-v1.sqlite");
  const legacyDbFile = join(options.agentDir, "memory", "memory-v1.sqlite");
  const hasPersistedDb = () => existsSync(sharedDbFile) || existsSync(legacyDbFile);
  let realStore: MemoryStore | undefined;
  let realStorePromise: Promise<MemoryStore> | undefined;
  const openStore = async (): Promise<MemoryStore> => {
    if (realStore) return realStore;
    if (!realStorePromise) {
      realStorePromise = (async () => {
        mkdirSync(root, { recursive: true, mode: 0o700 });
        const { MemoryStore: StoreClass } =
          await import("../../../../main/services/memory-store.js");
        const instance = new StoreClass({
          root: () => root,
          imports: async () => [
            {
              file: legacyDbFile,
              scopeIds: legacyWorkspaceScopeIdMap(options.agentDir, options.workspaceRoot),
            },
          ],
        });
        realStore = instance;
        return instance;
      })().catch((error) => {
        realStorePromise = undefined;
        throw error;
      });
    }
    return realStorePromise;
  };
  // Defer opening SQLite (and creating memory-v1.sqlite) until a persisted DB
  // exists on disk or a mutating memory tool (`remember_fact`) is invoked.
  const store = {
    alwaysOn: async (targetScope: Parameters<MemoryStore["alwaysOn"]>[0]) =>
      !realStore && !hasPersistedDb() ? [] : (await openStore()).alwaysOn(targetScope),
    list: async (targetScope: Parameters<MemoryStore["list"]>[0]) =>
      !realStore && !hasPersistedDb() ? [] : (await openStore()).list(targetScope),
    recall: async (
      targetScope: Parameters<MemoryStore["recall"]>[0],
      query: Parameters<MemoryStore["recall"]>[1],
      limit?: Parameters<MemoryStore["recall"]>[2],
    ) =>
      !realStore && !hasPersistedDb() ? [] : (await openStore()).recall(targetScope, query, limit),
    put: async (input: Parameters<MemoryStore["put"]>[0]) => (await openStore()).put(input),
    remove: async (
      targetScope: Parameters<MemoryStore["remove"]>[0],
      factId: Parameters<MemoryStore["remove"]>[1],
    ) =>
      !realStore && !hasPersistedDb() ? false : (await openStore()).remove(targetScope, factId),
    close: async () => {
      if (realStore) {
        await realStore.close();
      } else if (realStorePromise) {
        const instance = await realStorePromise.catch(() => undefined);
        if (instance) await instance.close();
      }
    },
  } as unknown as MemoryStore;
  const scope: MemoryScope = { kind: "workspace", id: workspaceScopeId(options.workspaceRoot) };
  // A settings read failure must fail closed — never let it bubble a
  // handler rejection into the turn.
  const enabled = async (): Promise<boolean> => {
    try {
      return memoryEnabledFor(options.agentDir, options.workspaceRoot);
    } catch {
      return false;
    }
  };
  const writeProvenance =
    options.readOnly || !options.requestApproval || !options.revalidateAfterApproval
      ? undefined
      : options.provenance;
  const extension = await createMemoryExtension({
    store,
    scope,
    ...(writeProvenance ? { provenance: writeProvenance } : {}),
    enabled,
  }).catch(async (error: unknown) => {
    await store.close();
    throw error;
  });
  const resolveActiveFact = async (targetScope: MemoryScope, factId: string) => {
    if (!(await enabled())) return undefined;
    if (targetScope.kind !== scope.kind || targetScope.id !== scope.id) return undefined;
    const now = Date.now();
    return (await store.list(scope)).find(
      (fact) =>
        fact.id === factId &&
        fact.state === "active" &&
        (fact.expiresAt === undefined || fact.expiresAt > now),
    );
  };
  // The memory tools own their approval gate here (not by tool name in the
  // host): no write runs until its exact proposal or removal is allowed and
  // authority is rechecked.
  const tools = (extension.tools ?? []).map((tool) => {
    if (
      !writeProvenance ||
      (tool.name !== REMEMBER_MEMORY_TOOL_NAME && tool.name !== FORGET_MEMORY_TOOL_NAME)
    )
      return tool;
    const requestApproval = options.requestApproval!;
    const revalidateAfterApproval = options.revalidateAfterApproval!;
    const execute = tool.execute.bind(tool);
    return {
      ...tool,
      execute: async (
        toolCallId: string,
        parameters: unknown,
        signal?: AbortSignal,
        onUpdate?: Parameters<typeof tool.execute>[3],
      ) => {
        const original = JSON.stringify(parameters);
        const request = (summary: string, approvalSignal?: AbortSignal) =>
          requestApproval({
            toolCallId,
            toolName: tool.name,
            summary,
            signal: approvalSignal ?? signal,
          });
        const approvalContext = { scope, provenance: writeProvenance };
        const decision =
          tool.name === FORGET_MEMORY_TOOL_NAME
            ? await authorizeMemoryRemoval(
                parameters,
                approvalContext,
                resolveActiveFact,
                request,
                signal,
              )
            : await authorizeMemoryProposal(parameters, approvalContext, request, signal);
        if (!decision.allowed) throw new Error(decision.reason);
        await revalidateAfterApproval({ args: parameters, original });
        return execute(toolCallId, parameters as never, signal, onUpdate);
      },
    };
  });
  const writeToolNames = new Set(
    tools
      .filter(
        (tool) => tool.name === REMEMBER_MEMORY_TOOL_NAME || tool.name === FORGET_MEMORY_TOOL_NAME,
      )
      .map((tool) => tool.name),
  );
  // The desktop's createMemoryExtension freezes the always-on prompt at
  // construction; strip it here and inject it per turn instead. The stable
  // save-and-recall guidance stays, ahead of the always-on facts.
  const { factory } = aidenExtensionToInlineFactory("aiden-memory", {
    id: extension.id,
    ...(extension.systemPrompt ? { systemPrompt: extension.systemPrompt } : {}),
    tools,
  } as AidenExtensionShape);
  let stableHead: string | undefined;
  // Once the session ends, a later read (an idle cache warmer confirming its
  // facts) reopens the store only for that read.
  let ended = false;
  const close = () => {
    ended = true;
    return store.close();
  };
  const wrapped: ExtensionFactory = (pi) => {
    factory(pi);
    // Daemon chats build a fresh store per generation — release the handle
    // when the session ends instead of leaking it until GC.
    pi.on("session_shutdown", () => {
      void close();
    });
    pi.on("before_agent_start", async (event) => {
      stableHead = undefined;
      if (!(await enabled())) return;
      try {
        const facts = await store.alwaysOn(scope);
        for (const fact of facts) options.toldFacts?.add(formatMemoryFactLine(fact));
        const prompt = formatAlwaysOnMemory(scope, facts);
        if (prompt.trim()) {
          stableHead = event.systemPrompt;
          return { systemPrompt: `${event.systemPrompt}\n\n${prompt}` };
        }
      } catch {
        // A memory read failure must never break the turn.
      }
      return undefined;
    });
  };
  // A daemon turn that fails before its session exists never emits
  // session_shutdown, so it closes the store through this instead.
  return {
    name: "aiden-memory",
    factory: wrapped,
    close,
    approvedFactLines: async () => {
      if (!(await enabled())) return [];
      try {
        return await approvedMemoryFactLines([extension]);
      } finally {
        if (ended) await store.close();
      }
    },
    stableHead: () => stableHead,
    writeToolNames,
  };
}
