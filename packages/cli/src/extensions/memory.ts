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
 * daemon chats (scheduled tasks, Telegram) run read-only — matching the
 * desktop rule that unattended generations get recall but no durable writes.
 */

import { mkdirSync } from "node:fs";
import { join } from "node:path";
import type { ExtensionFactory } from "@earendil-works/pi-coding-agent";
import {
  MemoryStore,
  type MemoryFact,
  type MemoryProvenance,
  type MemoryScope,
} from "../../../../main/services/memory-store.js";
import {
  approvedMemoryFactLines,
  createMemoryExtension,
  formatAlwaysOnMemory,
  formatMemoryFactLine,
} from "../../../../main/services/memory-context.js";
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
  /** Scope and provenance for authorizing remember/forget calls on this turn. */
  approvalContext?: { scope: MemoryScope; provenance: MemoryProvenance };
  /** Scoped active-fact lookup for authorizeMemoryRemoval. */
  resolveFact?: (
    scope: MemoryScope,
    factId: string,
  ) => Promise<Pick<MemoryFact, "text"> | undefined>;
}> {
  // Memory disabled → never open the store (no migration writes either).
  if (!memoryEnabledFor(options.agentDir, options.workspaceRoot)) {
    return { name: "aiden-memory", factory: () => undefined };
  }
  const root = sharedMemoryRoot(options.agentDir);
  mkdirSync(root, { recursive: true });
  const store = new MemoryStore({
    root: () => root,
    imports: async () => [
      {
        file: join(options.agentDir, "memory", "memory-v1.sqlite"),
        scopeIds: legacyWorkspaceScopeIdMap(options.agentDir, options.workspaceRoot),
      },
    ],
  });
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
  const writeProvenance = options.readOnly ? undefined : options.provenance;
  const extension = await createMemoryExtension({
    store,
    scope,
    ...(writeProvenance ? { provenance: writeProvenance } : {}),
    enabled,
  }).catch(async (error: unknown) => {
    await store.close();
    throw error;
  });
  // The desktop's createMemoryExtension freezes the always-on prompt at
  // construction; strip it here and inject it per turn instead.
  const { factory } = aidenExtensionToInlineFactory("aiden-memory", {
    id: extension.id,
    tools: extension.tools,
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
    ...(writeProvenance ? { approvalContext: { scope, provenance: writeProvenance } } : {}),
    resolveFact: async (targetScope: MemoryScope, factId: string) => {
      if (!(await enabled())) return undefined;
      if (targetScope.kind !== scope.kind || targetScope.id !== scope.id) return undefined;
      return (await store.list(scope)).find(
        (fact) => fact.id === factId && fact.state === "active",
      );
    },
  };
}
