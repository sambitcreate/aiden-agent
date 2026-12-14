import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { performance } from "node:perf_hooks";
import test from "node:test";
import {
  piRuntimeTerminalDigest,
  type PreparePiRuntimeEffectInput,
  type StartPiRuntimeOperationInput,
} from "./pi-runtime-effect-core.js";
import { PiRuntimeEffectStore } from "./pi-runtime-effect-store.js";

/**
 * Timing budget for PiRuntimeEffectStore's SQLite WAL journal.
 * Run it alone: `npm run test:effects:perf`.
 * It is deliberately not part of `npm test`, so parallel CPU contention cannot make it flaky.
 */
const TURN_AT_1500_EFFECTS_BUDGET_MS = 1_000;
const TURN_AT_50_EFFECTS_FLOOR_MS = 250;

function operation(operationId = "operation-1", chatId = "chat-1"): StartPiRuntimeOperationInput {
  return {
    operationId,
    runId: `run-${operationId}`,
    sessionId: `session-${chatId}`,
    chatId,
    lane: "foreground",
    contributionRevision: 0,
  };
}

function effect(
  owner: StartPiRuntimeOperationInput,
  effectId = "effect-1",
  overrides: Partial<PreparePiRuntimeEffectInput> = {},
): PreparePiRuntimeEffectInput {
  return {
    ...owner,
    effectId,
    turnId: `turn-${effectId}`,
    toolCallId: `call-${effectId}`,
    toolName: "read",
    arguments: { path: "/tmp/example", nested: [true, 2] },
    ...overrides,
  };
}

function effectOwner(input: PreparePiRuntimeEffectInput) {
  return {
    effectId: input.effectId,
    operationId: input.operationId,
    runId: input.runId,
    chatId: input.chatId,
  };
}

async function measure20ToolTurn(retainedEffects: number): Promise<number> {
  const directory = await mkdtemp(path.join(os.tmpdir(), "aiden-pi-effect-perf-"));
  let clock = 10_000;
  const store = new PiRuntimeEffectStore({ root: () => directory, now: () => clock++ });
  try {
    await store.initialize();
    const opsCount = Math.ceil(retainedEffects / 10);
    let seeded = 0;
    for (let opIdx = 0; opIdx < opsCount; opIdx += 1) {
      const op = operation(`seed-op-${opIdx}`, `seed-chat-${opIdx % 8}`);
      await store.startOperation(op);
      for (let effIdx = 0; effIdx < 10 && seeded < retainedEffects; effIdx += 1, seeded += 1) {
        const eff = effect(op, `seed-eff-${seeded}`, {
          replay: "safe",
          arguments: { index: seeded, payload: "x".repeat(512) },
        });
        await store.prepareEffect(eff);
        await store.markEffectDispatchStarted(effectOwner(eff));
        await store.finishEffect({
          ...effectOwner(eff),
          state: "completed",
          terminalDigest: piRuntimeTerminalDigest(`seed-${seeded}`),
        });
      }
      await store.finishOperation(op.operationId, "completed");
      await store.acknowledgeChatEffectsDurable(op.chatId);
    }

    const benchOp = operation("bench-op", "bench-chat");
    const start = performance.now();
    await store.startOperation(benchOp);
    for (let idx = 0; idx < 20; idx += 1) {
      const eff = effect(benchOp, `bench-eff-${idx}`, {
        replay: idx % 2 === 0 ? "safe" : "never",
        arguments: { step: idx, data: "y".repeat(512) },
      });
      await store.prepareEffect(eff);
      await store.markEffectDispatchStarted(effectOwner(eff));
      await store.finishEffect({
        ...effectOwner(eff),
        state: "completed",
        terminalDigest: piRuntimeTerminalDigest(`bench-${idx}`),
      });
    }
    await store.finishOperation(benchOp.operationId, "completed");
    return performance.now() - start;
  } finally {
    await store.settleVerificationReceipts();
    store.close();
    await rm(directory, { recursive: true, force: true });
  }
}

test("SQLite WAL persistence scales O(1) from 50 to 1500 retained effects", async () => {
  const at50 = await measure20ToolTurn(50);
  const at1500 = await measure20ToolTurn(1500);
  assert.ok(
    at1500 < TURN_AT_1500_EFFECTS_BUDGET_MS,
    `expected 20-tool turn at 1,500 effects < ${TURN_AT_1500_EFFECTS_BUDGET_MS}ms, got ${at1500.toFixed(1)}ms`,
  );
  assert.ok(
    at1500 < Math.max(at50 * 4, TURN_AT_50_EFFECTS_FLOOR_MS),
    `expected O(1) scaling between 50 (${at50.toFixed(1)}ms) and 1,500 (${at1500.toFixed(1)}ms) effects`,
  );
});
