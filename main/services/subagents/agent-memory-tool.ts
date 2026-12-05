// Bounded `agent_memory` tool for write-authorized custom subagents with `memory.enabled: true`
// (Track C, Slice C2).
//
// Strictly Electron-free so Desktop and `aiden serve` share the exact same schema,
// batch validation, reporting-turn block, and `assertCurrent` authority fence.

import type { AgentTool, AgentToolResult } from "@earendil-works/pi-agent-core";
import { Type } from "typebox";
import {
  SUBAGENT_MEMORY_MAX_BYTES,
  SUBAGENT_MEMORY_MAX_ENTRIES,
  SUBAGENT_MEMORY_MAX_LINES,
  type SubagentMemoryApplyResult,
  type SubagentMemoryOperation,
  type SubagentMemoryStore,
} from "./agent-memory-store.js";

export const AGENT_MEMORY_TOOL_NAME = "agent_memory";
export const AGENT_MEMORY_MAX_OPERATIONS = 8;

export interface AgentMemoryToolDetails {
  readonly changed: number;
}

const parameters = Type.Object({
  operations: Type.Array(
    Type.Object({
      action: Type.Union([Type.Literal("add"), Type.Literal("replace"), Type.Literal("remove")]),
      content: Type.Optional(
        Type.String({
          description: "The entry text for 'add', or the complete replacement entry for 'replace'.",
        }),
      ),
      match: Type.Optional(
        Type.String({
          description:
            "For 'replace' and 'remove': the entry's exact text, or a unique substring.",
        }),
      ),
    }),
    {
      minItems: 1,
      maxItems: AGENT_MEMORY_MAX_OPERATIONS,
      description: "Batch of operations applied atomically in order.",
    },
  ),
});

type RawOperation = { action: "add" | "replace" | "remove"; content?: string; match?: string };

const DESCRIPTION = [
  "Save durable repository or workflow notes for this custom subagent across future runs.",
  "",
  "SAVE: stable codebase conventions, architecture facts, recurring pitfalls. SKIP: passwords, tokens, API keys, raw dumps, one-off task status, or behavioral instructions.",
  "",
  `LIMITS: at most ${SUBAGENT_MEMORY_MAX_ENTRIES} entries, ${SUBAGENT_MEMORY_MAX_LINES} lines, and ${SUBAGENT_MEMORY_MAX_BYTES.toLocaleString("en-US")} bytes (16 KiB). Apply changes in ONE call; if full, remove or shorten stale entries in the same call.`,
].join("\n");

function toOperations(raw: readonly RawOperation[]): SubagentMemoryOperation[] | string {
  const operations: SubagentMemoryOperation[] = [];
  for (const [index, op] of raw.entries()) {
    const label = `Operation ${index + 1} (${op.action})`;
    if (op.action === "add") {
      if (typeof op.content !== "string") return `${label} requires 'content'.`;
      operations.push({ action: "add", content: op.content });
    } else if (op.action === "replace") {
      if (typeof op.match !== "string" || typeof op.content !== "string") {
        return `${label} requires 'match' and 'content'.`;
      }
      operations.push({ action: "replace", match: op.match, content: op.content });
    } else if (op.action === "remove") {
      if (typeof op.match !== "string") return `${label} requires 'match'.`;
      operations.push({ action: "remove", match: op.match });
    } else {
      return `${label} has unsupported action.`;
    }
  }
  return operations;
}

function makeToolResult(
  payload: unknown,
  changed: number,
  isError: boolean,
): AgentToolResult<AgentMemoryToolDetails> {
  return {
    content: [{ type: "text", text: JSON.stringify(payload) }],
    details: { changed },
    ...(isError ? { isError: true } : {}),
  };
}

function formatApplyResult(result: SubagentMemoryApplyResult): AgentToolResult<AgentMemoryToolDetails> {
  const usage = `${result.loaded.usedBytes}/${SUBAGENT_MEMORY_MAX_BYTES} bytes (${result.loaded.texts.length}/${SUBAGENT_MEMORY_MAX_ENTRIES} entries, ${result.loaded.usedLines}/${SUBAGENT_MEMORY_MAX_LINES} lines)`;
  if (result.ok) {
    return makeToolResult(
      { ok: true, changed: result.changed, usage, entries: result.texts },
      result.changed,
      false,
    );
  }
  return makeToolResult(
    {
      ok: false,
      code: result.code,
      usage,
      error: result.error,
      ...(result.candidates ? { candidates: result.candidates } : {}),
      entries: result.texts,
    },
    0,
    true,
  );
}

export interface CreateSubagentMemoryToolOptions {
  readonly scopeKey: string;
  readonly agentName: string;
  readonly store: Pick<SubagentMemoryStore, "apply">;
  readonly assertCurrent?: () => Promise<void>;
  readonly isReportingTurn?: () => boolean;
}

export function createSubagentMemoryTool(
  options: CreateSubagentMemoryToolOptions,
): AgentTool<typeof parameters, AgentMemoryToolDetails> {
  return {
    name: AGENT_MEMORY_TOOL_NAME,
    label: "Agent Memory",
    description: DESCRIPTION,
    parameters,
    async execute(_toolCallId, params, signal) {
      if (options.isReportingTurn?.()) {
        return makeToolResult(
          {
            ok: false,
            code: "invalid",
            error: "agent_memory is unavailable during the final reporting turn.",
          },
          0,
          true,
        );
      }
      const raw = (params as { operations?: RawOperation[] } | undefined)?.operations;
      if (!Array.isArray(raw) || raw.length === 0 || raw.length > AGENT_MEMORY_MAX_OPERATIONS) {
        return makeToolResult(
          {
            ok: false,
            code: "invalid",
            error: `Provide between 1 and ${AGENT_MEMORY_MAX_OPERATIONS} operations.`,
          },
          0,
          true,
        );
      }
      const operations = toOperations(raw);
      if (typeof operations === "string") {
        return makeToolResult({ ok: false, code: "invalid", error: operations }, 0, true);
      }
      const assertCurrent = async () => {
        await options.assertCurrent?.();
        signal?.throwIfAborted();
      };
      const outcome = await options.store.apply(options.scopeKey, options.agentName, operations, {
        assertCurrent,
      });
      return formatApplyResult(outcome);
    },
  };
}
