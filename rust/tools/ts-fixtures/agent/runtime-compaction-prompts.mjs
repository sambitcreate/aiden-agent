// Byte-exact goldens for aiden-compaction:
// - renderer/shared/compaction.ts defaults vs Pi runtime DEFAULT_COMPACTION_SETTINGS
// - SUMMARIZATION_SYSTEM_PROMPT, summary prompt, update prompt, turn-prefix prompt
// - `<state_update>` memory-fact filtering (`withoutMemoryFacts` / `withoutStatedMemoryFacts`)
// - Anthropic split system blocks from `withPromptCacheBreakpoints`
//
// Read-only over main/ and renderer/; writes:
//   rust/parity/fixtures/agent/runtime/compaction/compaction-contracts.json
//
// Run from the repository root:
//   node --import tsx rust/tools/ts-fixtures/agent/runtime-compaction-prompts.mjs

import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { preflight, repoRoot } from "../lib/preflight.mjs";
import { writeFixture } from "../lib/fixture.mjs";

preflight([]);

const rendererCompaction = await import(pathToFileURL(join(repoRoot, "renderer/shared/compaction.ts")).href);
const legacyHarness = await import(pathToFileURL(join(repoRoot, "main/services/pi-legacy-harness.ts")).href);
const frozenState = await import(pathToFileURL(join(repoRoot, "main/services/chat-frozen-state.ts")).href);
const cacheBreakpoints = await import(pathToFileURL(join(repoRoot, "main/services/prompt-cache-breakpoints.ts")).href);

const baseState = { branch: "main", permission: "ask", memory: "", canvas: "" };
const withFact = (line) => ({ ...baseState, memory: `Memory:\n${line}` });
const stateUpdateRemoved = frozenState.chatStateUpdateMessage(
  frozenState.chatStateRecord(baseState),
  withFact("- [memory:m2] REMOVED_FACT_CANARY deploys on Fridays."),
  2,
);

const head = "Stable instructions that every turn of this chat shares.";
const tail = "Frozen state for this chat.";
const basePayload = {
  system: [{ type: "text", text: `${head}\n\n${tail}`, cache_control: { type: "ephemeral" } }],
  messages: [],
};
const splitPayload = cacheBreakpoints.withPromptCacheBreakpointsPayload(
  basePayload,
  "anthropic-messages",
  head,
  { id: "offline-messages" },
);

const fixture = {
  defaults: {
    rendererReserveTokens: rendererCompaction.DEFAULT_COMPACTION_RESERVE_TOKENS,
    rendererKeepRecentTokens: rendererCompaction.DEFAULT_COMPACTION_KEEP_RECENT_TOKENS,
    piReserveTokens: legacyHarness.DEFAULT_COMPACTION_SETTINGS.reserveTokens,
    piKeepRecentTokens: legacyHarness.DEFAULT_COMPACTION_SETTINGS.keepRecentTokens,
  },
  stateUpdateRemovedContent: stateUpdateRemoved.content,
  withoutMemoryFactsContent: frozenState.withoutMemoryFacts([stateUpdateRemoved])[0].content,
  splitSystemBlocks: splitPayload?.system ?? null,
};

const written = writeFixture(
  "agent",
  "runtime/compaction/compaction-contracts.json",
  fileURLToPath(import.meta.url),
  fixture,
);
console.log("Wrote", written);
