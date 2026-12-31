import { toolOutputScope } from "./tool-output-store.js";
import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import {
  chmod,
  link,
  lstat,
  mkdir,
  mkdtemp,
  readdir,
  readFile,
  rename,
  rm,
  stat,
  symlink,
  utimes,
  writeFile,
} from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import test from "node:test";
import { reconcileChatScopedStores } from "./startup-chat-reconciliation.js";
import {
  PiCompactionSessionStore,
  recordPiEffectRecoveryBoundary,
} from "./pi-compaction-session-store.js";
import {
  MAX_PI_RUNTIME_OPERATIONS,
  digestPiRuntimeEffectArguments,
  emptyPiRuntimeEffectDatabase,
  parseDurablePiRuntimeEffect,
  parseDurablePiRuntimeEffectDatabase,
  parseDurablePiRuntimeEffectOwner,
  piRuntimeTerminalDigest,
  snapshotPiRuntimeEffectArguments,
  type DurablePiRuntimeEffect,
  type DurablePiRuntimeEffectDatabase,
  type DurablePiRuntimeOperation,
  type PreparePiRuntimeEffectInput,
  type StartPiRuntimeOperationInput,
} from "./pi-runtime-effect-core.js";
import { PiRuntimeEffectStore } from "./pi-runtime-effect-store.js";
import { piRuntimeReplayPolicy } from "./pi-runtime-tool.js";

const STORE_NAME = "pi-runtime-effects.json";
const SQLITE_STORE_NAME = "pi-runtime-effects-v1.sqlite";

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

async function withTempDirectory(run: (directory: string) => Promise<void>): Promise<void> {
  const directory = await mkdtemp(path.join(os.tmpdir(), "aiden-pi-effect-"));
  try {
    await run(directory);
  } finally {
    // Startup receipt catch-up runs in the background; let it finish before cleanup.
    await Promise.all([...openedStores].map((store) => store.settleVerificationReceipts()));
    for (const store of openedStores) store.close();
    openedStores.clear();
    await rm(directory, { recursive: true, force: true });
  }
}

async function filesUnder(directory: string): Promise<string[]> {
  const files: string[] = [];
  const walk = async (current: string): Promise<void> => {
    for (const entry of await readdir(current, { withFileTypes: true })) {
      const entryPath = path.join(current, entry.name);
      if (entry.isDirectory()) await walk(entryPath);
      else files.push(entryPath);
    }
  };
  await walk(directory);
  return files;
}

const openedStores = new Set<PiRuntimeEffectStore>();
function makeStore(directory: string, startAt = 1_000): PiRuntimeEffectStore {
  let clock = startAt;
  const store = new PiRuntimeEffectStore({ root: () => directory, now: () => clock++ });
  openedStores.add(store);
  return store;
}

test("replay metadata is closed and defaults every non-safe declaration to never", () => {
  assert.equal(piRuntimeReplayPolicy({}), "never");
  assert.equal(piRuntimeReplayPolicy({ replay: "never" }), "never");
  assert.equal(piRuntimeReplayPolicy({ replay: "later" }), "never");
  assert.equal(piRuntimeReplayPolicy({ replay: "safe" }), "safe");
});

test("argument snapshots are canonical, bounded, and reject hostile non-JSON input", () => {
  const left = snapshotPiRuntimeEffectArguments({ z: 1, a: { y: 2, x: 3 } });
  const right = snapshotPiRuntimeEffectArguments({ a: { x: 3, y: 2 }, z: 1 });
  assert.equal(left.canonical, '{"a":{"x":3,"y":2},"z":1}');
  assert.equal(left.digest, right.digest);

  const reserved = JSON.parse('{"__proto__":{"sentinel":"retained"}}') as unknown;
  const reservedSnapshot = snapshotPiRuntimeEffectArguments(reserved);
  assert.equal(reservedSnapshot.canonical, '{"__proto__":{"sentinel":"retained"}}');
  assert.notEqual(reservedSnapshot.digest, snapshotPiRuntimeEffectArguments({}).digest);
  assert.notEqual(digestPiRuntimeEffectArguments(reserved), digestPiRuntimeEffectArguments({}));
  assert.notEqual(
    digestPiRuntimeEffectArguments("\ud800"),
    digestPiRuntimeEffectArguments("\ud801"),
  );
  assert.notEqual(
    digestPiRuntimeEffectArguments({ "\ud800": true }),
    digestPiRuntimeEffectArguments({ "\ud801": true }),
  );

  let getterCalls = 0;
  const accessor = Object.defineProperty({}, "secret", {
    enumerable: true,
    get() {
      getterCalls += 1;
      return "no";
    },
  });
  assert.throws(() => snapshotPiRuntimeEffectArguments(accessor), /plain object/u);
  assert.equal(getterCalls, 0);
  assert.throws(() => snapshotPiRuntimeEffectArguments(new Proxy({ value: 1 }, {})), /plain JSON/u);
  const cyclic: { self?: unknown } = {};
  cyclic.self = cyclic;
  assert.throws(() => snapshotPiRuntimeEffectArguments(cyclic), /cyclic/u);
  const sparse: unknown[] = [];
  sparse.length = 2;
  sparse[1] = 1;
  assert.throws(() => snapshotPiRuntimeEffectArguments(sparse), /sparse/u);
  assert.throws(() => snapshotPiRuntimeEffectArguments(Number.POSITIVE_INFINITY), /JSON-safe/u);
  assert.throws(
    () => snapshotPiRuntimeEffectArguments("x".repeat(65 * 1024)),
    /durable replay limit/u,
  );
});

test("strict parsers enforce exact schemas and replay argument invariants", () => {
  const argument = snapshotPiRuntimeEffectArguments({ value: 1 });
  const base: DurablePiRuntimeEffect = {
    version: 1,
    effectId: "effect",
    operationId: "operation",
    runId: "run",
    sessionId: "session",
    chatId: "chat",
    lane: "child",
    turnId: "turn",
    toolCallId: "call",
    toolName: "read",
    replay: "safe",
    state: "prepared",
    argumentDigest: argument.digest,
    arguments: argument.value,
    preparedAt: 1,
    updatedAt: 1,
  };
  assert.deepEqual(parseDurablePiRuntimeEffect(base), base);
  assert.equal(parseDurablePiRuntimeEffect({ ...base, extra: true }), undefined);
  assert.equal(parseDurablePiRuntimeEffect({ ...base, arguments: undefined }), undefined);
  assert.equal(parseDurablePiRuntimeEffect({ ...base, argumentDigest: "0".repeat(64) }), undefined);
  assert.equal(
    parseDurablePiRuntimeEffect({ ...base, replay: "never", arguments: argument.value }),
    undefined,
  );
  assert.equal(
    parseDurablePiRuntimeEffect({
      ...base,
      state: "completed",
      terminalDigest: undefined,
    }),
    undefined,
  );
  assert.equal(
    parseDurablePiRuntimeEffect({
      ...base,
      recoveryRecordedAt: 2,
    }),
    undefined,
  );
  assert.equal(
    parseDurablePiRuntimeEffectOwner({
      effectId: "effect",
      operationId: "operation",
      runId: "run",
      chatId: "chat",
      extra: true,
    }),
    undefined,
  );
});

test("restart recovery installs one durable no-repeat boundary before releasing evidence", async () => {
  await withTempDirectory(async (directory) => {
    const effectRoot = path.join(directory, "effects");
    const piRoot = path.join(directory, "pi");
    await mkdir(piRoot, { recursive: true });
    const first = makeStore(effectRoot);
    await first.initialize();
    const neverOperation = operation("operation-never", "chat-recovery");
    await first.startOperation(neverOperation);
    const neverEffect = effect(neverOperation, "effect-never", {
      toolName: "write_file",
      replay: "never",
      arguments: { path: "/private/workspace/file", content: "PRIVATE_ARGUMENT" },
    });
    await first.prepareEffect(neverEffect);
    await first.markEffectDispatchStarted(effectOwner(neverEffect));

    const safeOperation = operation("operation-safe", "chat-recovery");
    await first.startOperation(safeOperation);
    const safeEffect = effect(safeOperation, "effect-safe", {
      toolName: "read_file",
      replay: "safe",
    });
    await first.prepareEffect(safeEffect);
    await first.markEffectDispatchStarted(effectOwner(safeEffect));
    await first.finishEffect({
      ...effectOwner(safeEffect),
      state: "completed",
      terminalDigest: piRuntimeTerminalDigest("read complete"),
    });
    await first.finishOperation(safeOperation.operationId, "completed");

    const restarted = makeStore(effectRoot, 2_000);
    await restarted.initialize();
    const pending = await restarted.listEffectsNeedingRecoveryByChat("chat-recovery");
    assert.deepEqual(pending.map(({ effectId }) => effectId).sort(), [
      "effect-never",
      "effect-safe",
    ]);

    const sessions = new PiCompactionSessionStore({ root: async () => piRoot });
    const session = await sessions.openChat("chat-recovery");
    await session.appendMessage({ role: "user", content: "older request", timestamp: 1 });
    await session.appendMessage({
      role: "assistant",
      content: [{ type: "text", text: "older answer" }],
      api: "openai-completions",
      provider: "test",
      model: "test",
      usage: {
        input: 0,
        output: 0,
        cacheRead: 0,
        cacheWrite: 0,
        totalTokens: 0,
        cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
      },
      stopReason: "stop",
      timestamp: 2,
    });
    await recordPiEffectRecoveryBoundary(session, pending);
    for (const recovered of pending) {
      await restarted.markRecoveryRecorded({
        effectId: recovered.effectId,
        operationId: recovered.operationId,
        runId: recovered.runId,
        chatId: recovered.chatId,
      });
    }
    await recordPiEffectRecoveryBoundary(session, pending);
    await session.appendMessage({ role: "user", content: "current request", timestamp: 3 });

    const context = await session.buildContext();
    assert.equal(context.messages.length, 4);
    assert.deepEqual(
      context.messages.map(({ role }) => role),
      ["user", "assistant", "assistant", "user"],
    );
    const boundary = context.messages[2];
    assert.equal(boundary?.role, "assistant");
    const serialized = JSON.stringify(boundary);
    assert.match(serialized, /Do not repeat/u);
    assert.doesNotMatch(serialized, /PRIVATE_ARGUMENT|private\/workspace/u);
    assert.equal((await restarted.listEffectsNeedingRecoveryByChat("chat-recovery")).length, 0);
    const recoveredEffects = await restarted.listEffectsByChat("chat-recovery");
    assert.equal(
      recoveredEffects.every(({ recoveryRecordedAt }) => recoveryRecordedAt !== undefined),
      true,
    );

    const committedOperation = operation("operation-committed", "chat-recovery");
    await restarted.startOperation(committedOperation);
    const committedEffect = effect(committedOperation, "effect-committed", {
      toolName: "write_file",
      replay: "never",
    });
    await restarted.prepareEffect(committedEffect);
    await restarted.markEffectDispatchStarted(effectOwner(committedEffect));
    await restarted.finishEffect({
      ...effectOwner(committedEffect),
      state: "completed",
      terminalDigest: piRuntimeTerminalDigest("write complete"),
    });
    await restarted.finishOperation(committedOperation.operationId, "completed");
    await restarted.acknowledgeChatEffectsDurable("chat-recovery");
    assert.equal((await restarted.listEffectsNeedingRecoveryByChat("chat-recovery")).length, 0);

    const childOperation = {
      ...operation("operation-child", "chat-recovery"),
      lane: "child" as const,
    };
    await restarted.startOperation(childOperation);
    const childEffect = effect(childOperation, "effect-child", {
      toolName: "write_file",
      replay: "never",
    });
    await restarted.prepareEffect(childEffect);
    await restarted.markEffectDispatchStarted(effectOwner(childEffect));
    await restarted.finishEffect({
      ...effectOwner(childEffect),
      state: "completed",
      terminalDigest: piRuntimeTerminalDigest("child write complete"),
    });
    await restarted.finishOperation(childOperation.operationId, "completed");
    await restarted.acknowledgeChatEffectsDurable("chat-recovery");
    assert.deepEqual(
      (await restarted.listEffectsNeedingRecoveryByChat("chat-recovery")).map(
        ({ effectId }) => effectId,
      ),
      ["effect-child"],
    );

    const childRestart = makeStore(effectRoot, 3_000);
    await childRestart.initialize();
    const childPending = await childRestart.listEffectsNeedingRecoveryByChat("chat-recovery");
    assert.deepEqual(
      childPending.map(({ effectId }) => effectId),
      ["effect-child"],
    );
    await recordPiEffectRecoveryBoundary(session, childPending);
    for (const recovered of childPending) {
      await childRestart.markRecoveryRecorded({
        effectId: recovered.effectId,
        operationId: recovered.operationId,
        runId: recovered.runId,
        chatId: recovered.chatId,
      });
    }
    const recoveredContext = await session.buildContext();
    const childBoundary = recoveredContext.messages[recoveredContext.messages.length - 1];
    assert.equal(childBoundary?.role, "assistant");
    assert.match(JSON.stringify(childBoundary), /write_file/u);
    assert.equal((await childRestart.listEffectsNeedingRecoveryByChat("chat-recovery")).length, 0);
  });
});

test("turn-scoped acknowledgeChatEffectsDurable(chatId, runId) never pre-acknowledges a later turn's effects", async () => {
  await withTempDirectory(async (directory) => {
    const store = makeStore(directory, 1_000);
    await store.initialize();

    const turnOneOp = {
      ...operation("operation-turn-1", "chat-scoped"),
      runId: "stream-turn-1",
    };
    await store.startOperation(turnOneOp);
    const turnOneEffect = effect(turnOneOp, "effect-turn-1", {
      toolName: "write_file",
      replay: "never",
    });
    await store.prepareEffect(turnOneEffect);
    await store.markEffectDispatchStarted(effectOwner(turnOneEffect));
    await store.finishEffect({
      ...effectOwner(turnOneEffect),
      state: "completed",
      terminalDigest: piRuntimeTerminalDigest("turn-1-ok"),
    });
    await store.finishOperation(turnOneOp.operationId, "completed");

    const turnTwoOp = {
      ...operation("operation-turn-2", "chat-scoped"),
      runId: "stream-turn-2",
    };
    await store.startOperation(turnTwoOp);
    const turnTwoEffect = effect(turnTwoOp, "effect-turn-2", {
      toolName: "write_file",
      replay: "never",
    });
    await store.prepareEffect(turnTwoEffect);
    await store.markEffectDispatchStarted(effectOwner(turnTwoEffect));
    await store.finishEffect({
      ...effectOwner(turnTwoEffect),
      state: "completed",
      terminalDigest: piRuntimeTerminalDigest("turn-2-ok"),
    });
    await store.finishOperation(turnTwoOp.operationId, "completed");

    // Acknowledging turn 1 leaves turn 2's uncommitted effect needing recovery.
    await store.acknowledgeChatEffectsDurable("chat-scoped", "stream-turn-1");
    assert.deepEqual(
      (await store.listEffectsNeedingRecoveryByChat("chat-scoped")).map(({ effectId }) => effectId),
      ["effect-turn-2"],
    );

    // Invalid runId fails closed.
    await assert.rejects(
      () => store.acknowledgeChatEffectsDurable("chat-scoped", ""),
      /Invalid Pi runtime effect chat acknowledgement/u,
    );

    // Once turn 2 commits its Pi turn, acknowledging turn 2 clears its effect too.
    await store.acknowledgeChatEffectsDurable("chat-scoped", "stream-turn-2");
    assert.deepEqual(await store.listEffectsNeedingRecoveryByChat("chat-scoped"), []);
  });
});

test("prepare, dispatch, and terminal writes are durable, minimal, and idempotent", async () => {
  await withTempDirectory(async (directory) => {
    const store = makeStore(directory);
    await assert.rejects(() => store.startOperation(operation()), /not initialized/u);
    await store.initialize();
    const operationInput = operation();
    const started = await store.startOperation(operationInput);
    assert.deepEqual(await store.startOperation(operationInput), started);

    const input = effect(operationInput);
    const prepared = await store.prepareEffect(input);
    assert.equal(prepared.replay, "never");
    assert.equal(prepared.arguments, undefined);
    assert.match(prepared.argumentDigest, /^[a-f0-9]{64}$/u);
    assert.deepEqual(await store.prepareEffect(input), prepared);

    const dispatching = await store.markEffectDispatchStarted(effectOwner(input));
    assert.equal(dispatching.state, "dispatch_started");
    assert.deepEqual(await store.markEffectDispatchStarted(effectOwner(input)), dispatching);
    assert.deepEqual(await store.prepareEffect(input), dispatching);

    const terminalDigest = piRuntimeTerminalDigest("tool-result");
    const [completed, concurrentDuplicate] = await Promise.all([
      store.finishEffect({
        ...effectOwner(input),
        state: "completed",
        terminalDigest,
      }),
      store.finishEffect({
        ...effectOwner(input),
        state: "completed",
        terminalDigest,
      }),
    ]);
    assert.equal(completed.state, "completed");
    assert.deepEqual(concurrentDuplicate, completed);
    assert.deepEqual(
      await store.finishEffect({
        ...effectOwner(input),
        state: "completed",
        terminalDigest,
      }),
      completed,
    );
    await assert.rejects(
      () =>
        store.finishEffect({
          ...effectOwner(input),
          state: "remote_error",
          terminalDigest: piRuntimeTerminalDigest("conflict"),
        }),
      /not dispatch-started/u,
    );
    assert.equal((await store.getEffect(effectOwner(input)))?.state, "completed");
    const finished = await store.finishOperation(operationInput.operationId, "completed");
    assert.equal(finished.state, "completed");
    const receipts = await store.verification.list(
      operationInput.chatId,
      toolOutputScope({ runId: operationInput.runId, sessionId: operationInput.sessionId }),
    );
    assert.equal(receipts.length, 1);
    assert.equal(receipts[0]?.kind, "response_ended");
    assert.deepEqual(receipts[0]?.limitations, ["lifecycle_only"]);
    assert.equal(
      receipts.some((receipt) => receipt.kind === "task_predicate"),
      false,
    );
    assert.deepEqual(
      await store.finishOperation(operationInput.operationId, "completed"),
      finished,
    );

    const dbPath = path.join(directory, SQLITE_STORE_NAME);
    assert.equal((await stat(dbPath)).mode & 0o777, 0o600);
    const reader = new DatabaseSync(dbPath, { readOnly: true });
    try {
      const mode = reader.prepare("PRAGMA journal_mode").get() as { journal_mode: string };
      assert.equal(mode.journal_mode.toLowerCase(), "wal");
      const row = reader
        .prepare("SELECT arguments_json, state FROM effects WHERE effect_id = ?")
        .get(input.effectId) as { arguments_json: string | null; state: string } | undefined;
      assert.equal(row?.arguments_json, null);
      assert.equal(row?.state, "completed");
    } finally {
      reader.close();
    }
  });
});

test("never-replay effects accept large arguments without retaining them", async () => {
  await withTempDirectory(async (directory) => {
    const store = makeStore(directory);
    await store.initialize();
    const operationInput = operation();
    await store.startOperation(operationInput);
    const input = effect(operationInput, "large-never", {
      replay: "never",
      toolName: "write_file",
      arguments: { path: "large.txt", content: "x".repeat(70 * 1024) },
    });
    const prepared = await store.prepareEffect(input);
    assert.equal(prepared.arguments, undefined);
    assert.match(prepared.argumentDigest, /^[a-f0-9]{64}$/u);
  });
});

test("identity reuse, ownership mismatch, and invalid transitions fail closed", async () => {
  await withTempDirectory(async (directory) => {
    const store = makeStore(directory);
    await store.initialize();
    const operationInput = operation();
    await store.startOperation(operationInput);
    await assert.rejects(
      () => store.startOperation({ ...operationInput, runId: "different" }),
      /identity was reused/u,
    );
    const input = effect(operationInput);
    await store.prepareEffect(input);
    await assert.rejects(
      () => store.prepareEffect({ ...input, arguments: { different: true } }),
      /identity was reused/u,
    );
    await store.prepareEffect({
      ...input,
      effectId: "different-effect",
      turnId: "later-turn",
    });
    await assert.rejects(
      () => store.prepareEffect({ ...input, effectId: "same-turn-effect" }),
      /tool-call identity was reused/u,
    );
    await assert.rejects(
      () =>
        store.markEffectDispatchStarted({
          ...effectOwner(input),
          runId: "wrong-run",
        }),
      /ownership mismatch/u,
    );
    await assert.rejects(
      () => store.finishOperation(operationInput.operationId, "completed"),
      /unsettled effect/u,
    );
    const cancelled = await store.cancelEffectBeforeDispatch(effectOwner(input));
    assert.equal(cancelled.state, "cancelled_before_dispatch");
    assert.deepEqual(await store.cancelEffectBeforeDispatch(effectOwner(input)), cancelled);
    await assert.rejects(
      () =>
        store.finishEffect({
          ...effectOwner(input),
          state: "completed",
          terminalDigest: piRuntimeTerminalDigest("impossible"),
        }),
      /not dispatch-started/u,
    );
  });
});

test("byte pressure prunes terminal history before it can block a new run", async () => {
  await withTempDirectory(async (directory) => {
    const operations: DurablePiRuntimeOperation[] = [];
    const effects: DurablePiRuntimeEffect[] = [];
    for (let index = 0; ; index += 1) {
      const operationId = `operation-${index}`;
      const runId = `run-${index}`;
      const chatId = `chat-${index}`;
      const argument = snapshotPiRuntimeEffectArguments({ value: "x".repeat(60 * 1024) });
      operations.push({
        version: 1,
        operationId,
        runId,
        sessionId: `session-${index}`,
        chatId,
        lane: "foreground",
        contributionRevision: 0,
        state: "completed",
        startedAt: index + 1,
        updatedAt: index + 1,
      });
      effects.push({
        version: 1,
        effectId: `effect-${index}`,
        operationId,
        runId,
        sessionId: `session-${index}`,
        chatId,
        lane: "foreground",
        turnId: `turn-${index}`,
        toolCallId: `call-${index}`,
        toolName: "read_file",
        replay: "safe",
        state: "completed",
        argumentDigest: argument.digest,
        arguments: argument.value,
        preparedAt: index + 1,
        updatedAt: index + 1,
        terminalDigest: piRuntimeTerminalDigest("completed"),
        recoveryRecordedAt: index + 1,
      });
      const candidate: DurablePiRuntimeEffectDatabase = {
        version: 1,
        revision: 1,
        operations,
        effects,
      };
      if (
        Buffer.byteLength(`${JSON.stringify(candidate, null, 2)}\n`) >
        8 * 1024 * 1024 - 32 * 1024
      ) {
        operations.pop();
        effects.pop();
        break;
      }
    }
    const seeded: DurablePiRuntimeEffectDatabase = {
      version: 1,
      revision: 1,
      operations,
      effects,
    };
    assert.ok(parseDurablePiRuntimeEffectDatabase(seeded));
    await writeFile(path.join(directory, STORE_NAME), `${JSON.stringify(seeded, null, 2)}\n`, {
      mode: 0o600,
    });
    const store = makeStore(directory, 10_000);
    await store.initialize();
    await store.startOperation(operation("new-operation", "new-chat"));
    assert.equal((await store.listOperationsByChat("new-chat")).length, 1);
    assert.ok(
      (await store.listOperationsByChat(operations[0]!.chatId)).length === 0,
      "oldest terminal history should be pruned under byte pressure",
    );
  });
});

test("startup reconciliation distinguishes prepared, never-replay, and safe effects", async () => {
  await withTempDirectory(async (directory) => {
    const first = makeStore(directory, 10);
    await first.initialize();
    const operationInput = operation();
    await first.startOperation(operationInput);

    const preparedInput = effect(operationInput, "prepared");
    await first.prepareEffect(preparedInput);
    const neverInput = effect(operationInput, "never");
    await first.prepareEffect(neverInput);
    await first.markEffectDispatchStarted(effectOwner(neverInput));
    const safeInput = effect(operationInput, "safe", {
      replay: "safe",
      arguments: { exact: ["bounded", 1] },
    });
    await first.prepareEffect(safeInput);
    await first.markEffectDispatchStarted(effectOwner(safeInput));

    const restarted = makeStore(directory, 1_000);
    await restarted.initialize();
    const effects = new Map(
      (await restarted.listEffectsByChat(operationInput.chatId)).map((entry) => [
        entry.effectId,
        entry,
      ]),
    );
    assert.equal(effects.get("prepared")?.state, "cancelled_before_dispatch");
    assert.equal(effects.get("never")?.state, "unknown");
    assert.equal(effects.get("never")?.arguments, undefined);
    assert.equal(effects.get("safe")?.state, "interrupted");
    assert.deepEqual(effects.get("safe")?.arguments, { exact: ["bounded", 1] });
    assert.equal(
      (await restarted.listOperationsByChat(operationInput.chatId))[0]?.state,
      "interrupted",
    );
  });
});

test("a terminal persistence failure exposes local unknown evidence and restart preserves uncertainty", async () => {
  await withTempDirectory(async (directory) => {
    let failWrites = false;
    let clock = 1;
    const store = new PiRuntimeEffectStore({
      root: () => directory,
      now: () => clock++,
      beforeCommit: () => {
        if (failWrites) throw new Error("simulated terminal write failure");
      },
    });
    openedStores.add(store);
    await store.initialize();
    const operationInput = operation();
    await store.startOperation(operationInput);
    const input = effect(operationInput);
    await store.prepareEffect(input);
    await store.markEffectDispatchStarted(effectOwner(input));
    failWrites = true;
    await assert.rejects(
      () =>
        store.finishEffect({
          ...effectOwner(input),
          state: "completed",
          terminalDigest: piRuntimeTerminalDigest("result"),
        }),
      /simulated terminal write failure/u,
    );
    assert.equal((await store.getEffect(effectOwner(input)))?.state, "unknown");
    assert.deepEqual(
      (await store.listEffectsNeedingRecoveryByChat(operationInput.chatId)).map(
        ({ state }) => state,
      ),
      ["unknown"],
    );

    failWrites = false;
    const recovered = await store.markRecoveryRecorded(effectOwner(input));
    assert.equal(recovered.state, "unknown");
    assert.equal(recovered.recoveryRecordedAt !== undefined, true);

    const restarted = makeStore(directory, 100);
    await restarted.initialize();
    assert.equal((await restarted.getEffect(effectOwner(input)))?.state, "unknown");
    assert.equal(
      (await restarted.getEffect(effectOwner(input)))?.recoveryRecordedAt !== undefined,
      true,
    );
  });
});

test("same-process local unknown evidence does not block explicit chat deletion", async () => {
  await withTempDirectory(async (directory) => {
    let failWrites = false;
    const store = new PiRuntimeEffectStore({
      root: () => directory,
      beforeCommit: () => {
        if (failWrites) throw new Error("simulated terminal write failure");
      },
    });
    openedStores.add(store);
    await store.initialize();
    const operationInput = operation();
    const input = effect(operationInput);
    await store.startOperation(operationInput);
    await store.prepareEffect(input);
    await store.markEffectDispatchStarted(effectOwner(input));
    failWrites = true;
    await assert.rejects(
      () =>
        store.finishEffect({
          ...effectOwner(input),
          state: "completed",
          terminalDigest: piRuntimeTerminalDigest("result"),
        }),
      /simulated terminal write failure/u,
    );
    failWrites = false;
    await store.deleteChat(operationInput.chatId);
    assert.deepEqual(await store.listEffectsByChat(operationInput.chatId), []);
    assert.deepEqual(await store.listOperationsByChat(operationInput.chatId), []);
  });
});

test("unknown effects are never evicted under pressure but explicit chat deletion removes them", async () => {
  await withTempDirectory(async (directory) => {
    const argumentDigest = snapshotPiRuntimeEffectArguments({ value: 1 }).digest;
    const operations: DurablePiRuntimeOperation[] = [];
    const effects: DurablePiRuntimeEffect[] = [];
    for (let index = 0; index < MAX_PI_RUNTIME_OPERATIONS; index += 1) {
      const operationId = `operation-${index}`;
      const runId = `run-${index}`;
      const chatId = `chat-${index}`;
      operations.push({
        version: 1,
        operationId,
        runId,
        sessionId: `session-${index}`,
        chatId,
        lane: "child",
        contributionRevision: index,
        state: "interrupted",
        startedAt: 1,
        updatedAt: 2,
      });
      effects.push({
        version: 1,
        effectId: `effect-${index}`,
        operationId,
        runId,
        sessionId: `session-${index}`,
        chatId,
        lane: "child",
        turnId: `turn-${index}`,
        toolCallId: `call-${index}`,
        toolName: "write",
        replay: "never",
        state: "unknown",
        argumentDigest,
        preparedAt: 1,
        updatedAt: 2,
        terminalDigest: piRuntimeTerminalDigest(`unknown-${index}`),
      });
    }
    const database: DurablePiRuntimeEffectDatabase = {
      version: 1,
      revision: 1,
      operations,
      effects,
    };
    assert.ok(parseDurablePiRuntimeEffectDatabase(database));
    await writeFile(path.join(directory, STORE_NAME), JSON.stringify(database));

    const store = makeStore(directory, 10);
    await store.initialize();
    await assert.rejects(
      () => store.startOperation(operation("overflow", "overflow-chat")),
      /history is at capacity/u,
    );
    assert.equal((await store.listEffectsByChat("chat-0"))[0]?.state, "unknown");
    await store.deleteChat("chat-0");
    assert.deepEqual(await store.listEffectsByChat("chat-0"), []);
    assert.deepEqual(await store.listOperationsByChat("chat-0"), []);
    await store.startOperation(operation("replacement", "replacement-chat"));
  });
});

test("chat deletion rejects live work and then explicitly deletes terminal unknown records", async () => {
  await withTempDirectory(async (directory) => {
    const store = makeStore(directory);
    await store.initialize();
    const operationInput = operation();
    await store.startOperation(operationInput);
    const input = effect(operationInput);
    await store.prepareEffect(input);
    await store.markEffectDispatchStarted(effectOwner(input));
    await assert.rejects(() => store.deleteChat(operationInput.chatId), /active durable effects/u);
    await store.finishEffect({
      ...effectOwner(input),
      state: "unknown",
      terminalDigest: piRuntimeTerminalDigest("host-lost-result"),
    });
    await store.finishOperation(operationInput.operationId, "interrupted");
    await store.deleteChat(operationInput.chatId);
    assert.deepEqual(await store.listEffectsByChat(operationInput.chatId), []);
    assert.deepEqual(await store.listOperationsByChat(operationInput.chatId), []);
  });
});

test("startup reconciliation removes orphan effect history but retains visible chats", async () => {
  await withTempDirectory(async (directory) => {
    const store = makeStore(directory);
    await store.initialize();
    for (const [operationId, chatId] of [
      ["kept-operation", "kept-chat"],
      ["orphan-operation", "orphan-chat"],
    ] as const) {
      const input = operation(operationId, chatId);
      await store.startOperation(input);
      await store.finishOperation(operationId, "completed");
    }

    await store.reconcileChats(new Set(["kept-chat"]));
    assert.equal((await store.listOperationsByChat("kept-chat")).length, 1);
    assert.deepEqual(await store.listOperationsByChat("orphan-chat"), []);
  });
});

test("corrupt and unsupported stores are rejected without overwriting their bytes", async () => {
  await withTempDirectory(async (directory) => {
    const filename = path.join(directory, STORE_NAME);
    const corrupt = "{not-json";
    await writeFile(filename, corrupt);
    await assert.rejects(() => makeStore(directory).initialize(), /unreadable/u);
    assert.equal(await readFile(filename, "utf8"), corrupt);

    await rm(filename);
    const unsupported = JSON.stringify({ version: 2, revision: 0, operations: [], effects: [] });
    await writeFile(filename, unsupported);
    await assert.rejects(() => makeStore(directory).initialize(), /unsupported shape/u);
    assert.equal(await readFile(filename, "utf8"), unsupported);
  });
});

test("concurrent startup callers share recovery and cannot interrupt newly admitted work", async () => {
  await withTempDirectory(async (directory) => {
    const first = makeStore(directory);
    await first.initialize();
    const old = operation("old");
    await first.startOperation(old);
    const sent = effect(old, "sent", { toolName: "write_file", replay: "never" });
    await first.prepareEffect(sent);
    await first.markEffectDispatchStarted(effectOwner(sent));

    let loadCalls = 0;
    let releaseSecond!: () => void;
    const secondGate = new Promise<void>((resolve) => {
      releaseSecond = resolve;
    });
    const restarted = new PiRuntimeEffectStore({
      root: () => directory,
      beforeInitialize: async () => {
        loadCalls += 1;
        if (loadCalls === 2) await secondGate;
      },
    });
    openedStores.add(restarted);
    const initial = restarted.initialize();
    const concurrent = restarted.initialize();
    await initial;
    const fresh = operation("fresh");
    await restarted.startOperation(fresh);
    const freshEffect = effect(fresh, "fresh-effect");
    await restarted.prepareEffect(freshEffect);
    await restarted.markEffectDispatchStarted(effectOwner(freshEffect));
    releaseSecond();
    await concurrent;
    assert.equal(loadCalls, 1);
    assert.equal((await restarted.getEffect(effectOwner(sent)))?.state, "unknown");
    assert.equal((await restarted.getEffect(effectOwner(freshEffect)))?.state, "dispatch_started");
    assert.equal(
      (await restarted.listOperationsByChat(fresh.chatId)).find(
        (entry) => entry.operationId === fresh.operationId,
      )?.state,
      "running",
    );
  });
});

test("failed shared startup stays closed and can retry recovery", async () => {
  await withTempDirectory(async (directory) => {
    let calls = 0;
    const store = new PiRuntimeEffectStore({
      root: () => directory,
      beforeInitialize: () => {
        calls += 1;
        if (calls === 1) throw new Error("startup unavailable");
      },
    });
    openedStores.add(store);
    const results = await Promise.allSettled([store.initialize(), store.initialize()]);
    assert.deepEqual(
      results.map((result) => result.status),
      ["rejected", "rejected"],
    );
    await assert.rejects(store.startOperation(operation()), /not initialized/u);
    await store.initialize();
    await store.startOperation(operation());
    assert.equal(calls, 2);
  });
});

for (const invalidSnapshot of ["{not-json", '{"version":999}']) {
  test(`startup quarantine requires a fresh store after repairing ${invalidSnapshot}`, async () => {
    await withTempDirectory(async (directory) => {
      const filename = path.join(directory, STORE_NAME);
      await writeFile(filename, invalidSnapshot, { mode: 0o600 });
      const store = makeStore(directory);
      await assert.rejects(store.initialize(), /unreadable|unsupported/u);
      const repaired = `${JSON.stringify(emptyPiRuntimeEffectDatabase())}\n`;
      await writeFile(filename, repaired, { mode: 0o600 });
      // A cached unsafe read is never converted to authority by resetting only
      // the single-flight promise. An explicit new owner must reread the file.
      await assert.rejects(store.initialize(), /unreadable|unsupported/u);
      await assert.rejects(store.startOperation(operation()), /not initialized/u);
      assert.equal(await readFile(filename, "utf8"), repaired);
      const fresh = makeStore(directory);
      await fresh.initialize();
      await fresh.startOperation(operation());
      assert.equal((await fresh.listOperationsByChat("chat-1"))[0]?.state, "running");
    });
  });
}

test("a failed durable recovery write can retry without repeating external effects", async () => {
  await withTempDirectory(async (directory) => {
    const first = makeStore(directory);
    await first.initialize();
    const owner = operation();
    await first.startOperation(owner);
    const sent = effect(owner, "sent", { replay: "never", toolName: "write_file" });
    await first.prepareEffect(sent);
    await first.markEffectDispatchStarted(effectOwner(sent));
    let failRecovery = true;
    const restarted = new PiRuntimeEffectStore({
      root: () => directory,
      beforeCommit: () => {
        if (failRecovery) throw new Error("recovery write unavailable");
      },
    });
    openedStores.add(restarted);
    const results = await Promise.allSettled([restarted.initialize(), restarted.initialize()]);
    assert.deepEqual(
      results.map((result) => result.status),
      ["rejected", "rejected"],
    );
    const reader = new DatabaseSync(path.join(directory, SQLITE_STORE_NAME), { readOnly: true });
    try {
      const row = reader
        .prepare("SELECT state FROM effects WHERE effect_id = ?")
        .get(sent.effectId) as { state: string } | undefined;
      assert.equal(row?.state, "dispatch_started");
    } finally {
      reader.close();
    }
    await assert.rejects(restarted.startOperation(operation("new")), /not initialized/u);
    failRecovery = false;
    await restarted.initialize();
    assert.equal((await restarted.getEffect(effectOwner(sent)))?.state, "unknown");
    const reopened = makeStore(directory);
    await reopened.initialize();
    assert.equal((await reopened.getEffect(effectOwner(sent)))?.state, "unknown");
    assert.equal((await reopened.getEffect(effectOwner(sent)))?.arguments, undefined);
  });
});

test("restart retries lifecycle receipt publication after effect recovery already committed", async () => {
  await withTempDirectory(async (directory) => {
    const first = makeStore(directory);
    await first.initialize();
    const input = operation("interrupted-receipt");
    await first.startOperation(input);
    const restarted = makeStore(directory);
    const publish = restarted.verification.check.bind(restarted.verification);
    let fail = true;
    restarted.verification.check = (...args) => {
      if (fail) {
        fail = false;
        return Promise.reject(new Error("receipt publication failed"));
      }
      return publish(...args);
    };
    // A failed receipt never blocks startup; the next restart retries it.
    await restarted.initialize();
    await restarted.settleVerificationReceipts();
    const scope = toolOutputScope({ runId: input.runId, sessionId: input.sessionId });
    assert.equal((await restarted.verification.list(input.chatId, scope)).length, 0);
    assert.equal((await restarted.listOperationsByChat(input.chatId))[0]?.state, "interrupted");
    const again = makeStore(directory);
    await again.initialize();
    await again.settleVerificationReceipts();
    const receipts = await again.verification.list(input.chatId, scope);
    assert.equal(receipts.length, 1);
    assert.equal(receipts[0]?.result, "inconclusive");
  });
});

test("startup chat reconciliation completes with unreadable private evidence files", async () => {
  await withTempDirectory(async (directory) => {
    const first = makeStore(directory);
    await first.initialize();
    const orphan = operation("orphan", "deleted-chat");
    await first.startOperation(orphan);
    await writeFile(path.join(directory, "pi-verification-receipts.json"), "{not json");
    await writeFile(
      path.join(directory, "workflow-evidence.json"),
      JSON.stringify({ version: 99 }),
    );
    const restarted = makeStore(directory);
    await restarted.initialize();
    await reconcileChatScopedStores({ list: async () => [] }, [restarted]);
    assert.deepEqual(await restarted.listOperationsByChat(orphan.chatId), []);
    assert.equal(
      await readFile(path.join(directory, "pi-verification-receipts.json"), "utf8"),
      "{not json",
    );
  });
});

test("reconciliation fences receipt catch-up items that have not been published yet", async () => {
  await withTempDirectory(async (directory) => {
    const first = makeStore(directory);
    await first.initialize();
    first.verification.check = () => Promise.reject(new Error("receipt publication failed"));
    const kept = operation("kept-op", "kept-chat");
    const deleted = operation("deleted-op", "deleted-chat");
    for (const input of [kept, deleted]) {
      await first.startOperation(input);
      await first.finishOperation(input.operationId, "completed");
    }
    const restarted = makeStore(directory);
    const publish = restarted.verification.check.bind(restarted.verification);
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    let calls = 0;
    restarted.verification.check = async (...args) => {
      if (calls++ === 0) await gate;
      return publish(...args);
    };
    await restarted.initialize();
    await restarted.reconcileChats(new Set(["kept-chat"]));
    release();
    await restarted.settleVerificationReceipts();
    const receipts = (input: typeof kept) =>
      restarted.verification.list(
        input.chatId,
        toolOutputScope({ runId: input.runId, sessionId: input.sessionId }),
      );
    assert.equal((await receipts(kept)).length, 1);
    assert.equal((await receipts(deleted)).length, 0);
  });
});

test("unreadable verification receipts never block startup or fail a finished run", async () => {
  await withTempDirectory(async (directory) => {
    const first = makeStore(directory);
    await first.initialize();
    const interrupted = operation("before-corruption");
    await first.startOperation(interrupted);
    await writeFile(path.join(directory, "pi-verification-receipts.json"), "{not json");
    const restarted = makeStore(directory);
    await restarted.initialize();
    await restarted.settleVerificationReceipts();
    assert.equal(
      (await restarted.listOperationsByChat(interrupted.chatId))[0]?.state,
      "interrupted",
    );
    const next = operation("after-corruption");
    await restarted.startOperation(next);
    assert.equal(
      (await restarted.finishOperation(next.operationId, "completed")).state,
      "completed",
    );
  });
});

test("legacy printable runtime identities remain usable with private receipt identities", async () => {
  await withTempDirectory(async (directory) => {
    const store = new PiRuntimeEffectStore({ root: () => directory });
    await store.initialize();
    const input = {
      ...operation("operation.valid"),
      runId: "run.valid",
      sessionId: "session.valid",
    };
    await store.startOperation(input);
    assert.equal((await store.finishOperation(input.operationId, "completed")).state, "completed");
    const reopened = new PiRuntimeEffectStore({ root: () => directory });
    await reopened.initialize();
    const receipts = await reopened.verification.list(
      input.chatId,
      toolOutputScope({ runId: input.runId, sessionId: input.sessionId }),
    );
    assert.equal(receipts.length, 1);
    assert.equal(receipts[0]?.result, "passed");
    assert.equal(JSON.stringify(receipts).includes("run.valid"), false);
  });
});

test("a recovery boundary carries what the caller knows a cut-off call already did, once", async () => {
  await withTempDirectory(async (directory) => {
    const effectRoot = path.join(directory, "effects");
    const piRoot = path.join(directory, "pi");
    await mkdir(piRoot, { recursive: true });
    const first = makeStore(effectRoot);
    await first.initialize();
    const startOperation = operation("operation-start", "chat-lead");
    await first.startOperation(startOperation);
    const startEffect = effect(startOperation, "effect-start", {
      toolName: "child_chats",
      replay: "never",
    });
    await first.prepareEffect(startEffect);
    await first.markEffectDispatchStarted(effectOwner(startEffect));

    const restarted = makeStore(effectRoot, 2_000);
    await restarted.initialize();
    const pending = await restarted.listEffectsNeedingRecoveryByChat("chat-lead");
    const session = await new PiCompactionSessionStore({ root: async () => piRoot }).openChat(
      "chat-lead",
    );
    await session.appendMessage({ role: "user", content: "start two chats", timestamp: 1 });
    const described: string[][] = [];
    const describe = async (effects: readonly { toolCallId: string }[]) => {
      described.push(effects.map(({ toolCallId }) => toolCallId));
      return `Your start call ${effects[0]!.toolCallId} had already started "Docs" (chat_id chat-9).`;
    };
    await recordPiEffectRecoveryBoundary(session, pending, describe);
    // Recorded once: a second pass finds the marker and adds nothing.
    await recordPiEffectRecoveryBoundary(session, pending, describe);

    const context = await session.buildContext();
    const boundaries = context.messages.filter((message) => message.role === "assistant");
    assert.equal(boundaries.length, 1);
    const text = JSON.stringify(boundaries[0]);
    assert.match(text, /Do not repeat these operations automatically/u);
    assert.match(
      text,
      /Your start call call-effect-start had already started \\"Docs\\" \(chat_id chat-9\)\./u,
    );
    assert.deepEqual(described, [["call-effect-start"]]);
  });
});

test("legacy JSON store migrates atomically into SQLite once and preserves crash recovery", async () => {
  await withTempDirectory(async (directory) => {
    const safeArg = snapshotPiRuntimeEffectArguments({ path: "/tmp/file.ts", flags: [1, true] });
    const neverDigest = digestPiRuntimeEffectArguments({ secret: "not-stored" });
    const legacy: DurablePiRuntimeEffectDatabase = {
      version: 1,
      revision: 7,
      operations: [
        {
          version: 1,
          operationId: "op-running",
          runId: "run-op-running",
          sessionId: "session-chat-legacy",
          chatId: "chat-legacy",
          lane: "foreground",
          contributionRevision: 2,
          state: "running",
          startedAt: 100,
          updatedAt: 110,
        },
        {
          version: 1,
          operationId: "op-done",
          runId: "run-op-done",
          sessionId: "session-chat-legacy",
          chatId: "chat-legacy",
          lane: "child",
          contributionRevision: 3,
          state: "completed",
          startedAt: 50,
          updatedAt: 90,
        },
      ],
      effects: [
        {
          version: 1,
          effectId: "eff-prepared",
          operationId: "op-running",
          runId: "run-op-running",
          sessionId: "session-chat-legacy",
          chatId: "chat-legacy",
          lane: "foreground",
          turnId: "turn-1",
          toolCallId: "call-1",
          toolName: "write_file",
          replay: "never",
          state: "prepared",
          argumentDigest: neverDigest,
          preparedAt: 101,
          updatedAt: 101,
        },
        {
          version: 1,
          effectId: "eff-dispatched-never",
          operationId: "op-running",
          runId: "run-op-running",
          sessionId: "session-chat-legacy",
          chatId: "chat-legacy",
          lane: "foreground",
          turnId: "turn-1",
          toolCallId: "call-2",
          toolName: "write_file",
          replay: "never",
          state: "dispatch_started",
          argumentDigest: neverDigest,
          preparedAt: 102,
          updatedAt: 103,
        },
        {
          version: 1,
          effectId: "eff-dispatched-safe",
          operationId: "op-running",
          runId: "run-op-running",
          sessionId: "session-chat-legacy",
          chatId: "chat-legacy",
          lane: "foreground",
          turnId: "turn-1",
          toolCallId: "call-3",
          toolName: "read_file",
          replay: "safe",
          state: "dispatch_started",
          argumentDigest: safeArg.digest,
          arguments: safeArg.value,
          preparedAt: 104,
          updatedAt: 105,
        },
        {
          version: 1,
          effectId: "eff-done",
          operationId: "op-done",
          runId: "run-op-done",
          sessionId: "session-chat-legacy",
          chatId: "chat-legacy",
          lane: "child",
          turnId: "turn-done",
          toolCallId: "call-done",
          toolName: "read_file",
          replay: "safe",
          state: "completed",
          argumentDigest: safeArg.digest,
          arguments: safeArg.value,
          preparedAt: 60,
          updatedAt: 80,
          terminalDigest: piRuntimeTerminalDigest("done"),
          recoveryRecordedAt: 85,
        },
      ],
    };
    const legacyPath = path.join(directory, STORE_NAME);
    await writeFile(legacyPath, `${JSON.stringify(legacy, null, 2)}\n`, { mode: 0o600 });

    const store = makeStore(directory, 5_000);
    await store.initialize();

    const dbPath = path.join(directory, SQLITE_STORE_NAME);
    assert.equal(existsSync(dbPath), true);
    assert.equal((await stat(dbPath)).mode & 0o777, 0o600);
    assert.equal(existsSync(legacyPath), false);

    const ops = await store.listOperationsByChat("chat-legacy");
    assert.equal(ops.length, 2);
    assert.equal(ops.find((o) => o.operationId === "op-running")?.state, "interrupted");
    assert.equal(ops.find((o) => o.operationId === "op-done")?.state, "completed");

    const effects = new Map(
      (await store.listEffectsByChat("chat-legacy")).map((entry) => [entry.effectId, entry]),
    );
    assert.equal(effects.get("eff-prepared")?.state, "cancelled_before_dispatch");
    assert.equal(effects.get("eff-dispatched-never")?.state, "unknown");
    assert.equal(effects.get("eff-dispatched-safe")?.state, "interrupted");
    assert.deepEqual(effects.get("eff-dispatched-safe")?.arguments, safeArg.value);
    assert.equal(effects.get("eff-done")?.recoveryRecordedAt, 85);

    // The migration is one-way: a legacy file recreated beside SQLite (for example
    // by a downgraded build) is never re-imported and is removed on the next startup.
    await writeFile(legacyPath, "{corrupt-after-migration", { mode: 0o600 });
    const reopened = makeStore(directory, 6_000);
    await reopened.initialize();
    assert.equal((await reopened.listOperationsByChat("chat-legacy")).length, 2);
    assert.equal(existsSync(legacyPath), false);
  });
});

test("migrated legacy journal is removed and chat deletion scrubs effect evidence", async () => {
  await withTempDirectory(async (directory) => {
    const privateArguments = {
      path: "/private/chat/secret/UNIQUE_REPLAY_ARGUMENT",
      query: "UNIQUE_REPLAY_ARGUMENT",
    };
    const snapshot = snapshotPiRuntimeEffectArguments(privateArguments);
    const legacy: DurablePiRuntimeEffectDatabase = {
      version: 1,
      revision: 3,
      operations: [
        {
          version: 1,
          operationId: "op-private",
          runId: "run-op-private",
          sessionId: "session-chat-private",
          chatId: "chat-private",
          lane: "foreground",
          contributionRevision: 0,
          state: "completed",
          startedAt: 1,
          updatedAt: 2,
        },
      ],
      effects: [
        {
          version: 1,
          effectId: "effect-private",
          operationId: "op-private",
          runId: "run-op-private",
          sessionId: "session-chat-private",
          chatId: "chat-private",
          lane: "foreground",
          turnId: "turn-private",
          toolCallId: "call-private",
          toolName: "read_file",
          replay: "safe",
          state: "completed",
          argumentDigest: snapshot.digest,
          arguments: snapshot.value,
          preparedAt: 1,
          updatedAt: 1,
          terminalDigest: piRuntimeTerminalDigest("private"),
          recoveryRecordedAt: 2,
        },
      ],
    };
    const legacyPath = path.join(directory, STORE_NAME);
    await writeFile(legacyPath, JSON.stringify(legacy), { mode: 0o600 });

    const store = makeStore(directory, 100);
    await store.initialize();
    assert.equal(existsSync(legacyPath), false);
    await store.deleteChat("chat-private");
    store.close();

    for (const file of await filesUnder(directory)) {
      const bytes = await readFile(file);
      assert.equal(
        bytes.includes(Buffer.from("UNIQUE_REPLAY_ARGUMENT")),
        false,
        `deleted chat arguments survived in ${file}`,
      );
      assert.equal(
        bytes.includes(Buffer.from("effect-private")),
        false,
        `deleted chat effect id survived in ${file}`,
      );
    }
    const reopened = makeStore(directory, 200);
    await reopened.initialize();
    assert.deepEqual(await reopened.listEffectsByChat("chat-private"), []);
    assert.deepEqual(await reopened.listOperationsByChat("chat-private"), []);
  });
});

test(
  "an owned symlinked profile root is accepted",
  { skip: process.platform === "win32" },
  async () => {
    await withTempDirectory(async (directory) => {
      const target = path.join(directory, "real-profile");
      const root = path.join(directory, "profile-link");
      await mkdir(target, { mode: 0o700 });
      await symlink(target, root);
      const store = makeStore(root);
      await store.initialize();
      assert.equal((await lstat(root)).isSymbolicLink(), true);
      assert.equal(existsSync(path.join(target, SQLITE_STORE_NAME)), true);
      await store.startOperation(operation());
      assert.equal((await store.listOperationsByChat("chat-1")).length, 1);
    });
  },
);

test("concurrent migration on a fresh root publishes one database for both stores", async () => {
  await withTempDirectory(async (directory) => {
    const legacy: DurablePiRuntimeEffectDatabase = {
      version: 1,
      revision: 1,
      operations: [
        {
          version: 1,
          operationId: "op-shared",
          runId: "run-op-shared",
          sessionId: "session-chat-shared",
          chatId: "chat-shared",
          lane: "foreground",
          contributionRevision: 0,
          state: "completed",
          startedAt: 1,
          updatedAt: 2,
        },
      ],
      effects: [],
    };
    await writeFile(path.join(directory, STORE_NAME), JSON.stringify(legacy), { mode: 0o600 });
    let ready = 0;
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const makeConcurrent = (): PiRuntimeEffectStore => {
      const store = new PiRuntimeEffectStore({
        root: () => directory,
        now: () => 1_000,
        beforeInitialize: async () => {
          ready += 1;
          if (ready === 2) release();
          await gate;
        },
      });
      openedStores.add(store);
      return store;
    };
    const first = makeConcurrent();
    const second = makeConcurrent();
    await Promise.all([first.initialize(), second.initialize()]);
    assert.equal((await first.listOperationsByChat("chat-shared")).length, 1);
    assert.equal((await second.listOperationsByChat("chat-shared")).length, 1);
    assert.equal(existsSync(path.join(directory, STORE_NAME)), false);
    assert.equal(
      (await readdir(directory)).some((entry) => entry.includes(".migrating-")),
      false,
    );
  });
});

test("startup removes stale SQLite sidecars and sweeps old migration temp files", async () => {
  await withTempDirectory(async (directory) => {
    const dbPath = path.join(directory, SQLITE_STORE_NAME);
    const walPath = `${dbPath}-wal`;
    const shmPath = `${dbPath}-shm`;
    const staleTemp = path.join(directory, `.${SQLITE_STORE_NAME}.migrating-old`);
    await writeFile(walPath, "stale-wal-marker", { mode: 0o600 });
    await writeFile(shmPath, "stale-shm-marker", { mode: 0o600 });
    await writeFile(staleTemp, "stale-migrating-marker", { mode: 0o600 });
    await utimes(staleTemp, new Date(0), new Date(0));

    const store = makeStore(directory);
    await store.initialize();
    await store.startOperation(operation());
    assert.equal(existsSync(staleTemp), false);
    for (const [file, marker] of [
      [walPath, "stale-wal-marker"],
      [shmPath, "stale-shm-marker"],
    ] as const) {
      const bytes = existsSync(file) ? await readFile(file) : Buffer.alloc(0);
      assert.equal(bytes.includes(Buffer.from(marker)), false);
    }
  });
});

test("corrupt, unsupported, and unsafe legacy JSON or SQLite files fail closed without modification", async () => {
  await withTempDirectory(async (directory) => {
    const dbPath = path.join(directory, SQLITE_STORE_NAME);
    const legacyPath = path.join(directory, STORE_NAME);

    // Symlinked legacy JSON is refused without creating SQLite file.
    const outsideTarget = path.join(directory, "outside.json");
    await writeFile(outsideTarget, JSON.stringify(emptyPiRuntimeEffectDatabase()), { mode: 0o600 });
    await symlink(outsideTarget, legacyPath);
    await assert.rejects(() => makeStore(directory).initialize(), /unreadable/u);
    assert.equal(existsSync(dbPath), false);
    await rm(legacyPath);

    // A recovery marker on a non-terminal legacy effect is rejected, not migrated.
    const invalidRecovery = `${JSON.stringify({
      version: 1,
      revision: 0,
      operations: [
        {
          version: 1,
          operationId: "op-invalid",
          runId: "run-op-invalid",
          sessionId: "session-chat-invalid",
          chatId: "chat-invalid",
          lane: "foreground",
          contributionRevision: 0,
          state: "running",
          startedAt: 1,
          updatedAt: 1,
        },
      ],
      effects: [
        {
          version: 1,
          effectId: "effect-invalid",
          operationId: "op-invalid",
          runId: "run-op-invalid",
          sessionId: "session-chat-invalid",
          chatId: "chat-invalid",
          lane: "foreground",
          turnId: "turn-invalid",
          toolCallId: "call-invalid",
          toolName: "write_file",
          replay: "never",
          state: "prepared",
          argumentDigest: digestPiRuntimeEffectArguments({}),
          preparedAt: 1,
          updatedAt: 1,
          recoveryRecordedAt: 2,
        },
      ],
    })}`;
    await writeFile(legacyPath, invalidRecovery, { mode: 0o600 });
    await assert.rejects(() => makeStore(directory).initialize(), /unsupported shape/u);
    assert.equal(await readFile(legacyPath, "utf8"), invalidRecovery);
    assert.equal(existsSync(dbPath), false);
    await rm(legacyPath);

    // Corrupt SQLite file is rejected without overwriting.
    const garbage = "not a sqlite database";
    await writeFile(dbPath, garbage, { mode: 0o600 });
    await assert.rejects(() => makeStore(directory).initialize(), /unreadable/u);
    assert.equal(await readFile(dbPath, "utf8"), garbage);
    await rm(dbPath);

    // Unsupported SQLite schema version is rejected.
    const futureDb = new DatabaseSync(dbPath);
    futureDb.exec("PRAGMA user_version = 99;");
    futureDb.close();
    await assert.rejects(() => makeStore(directory).initialize(), /unsupported shape/u);
    await rm(dbPath);

    // Symlinked SQLite file is rejected.
    await symlink(outsideTarget, dbPath);
    await assert.rejects(() => makeStore(directory).initialize(), /unreadable/u);
    await rm(dbPath);

    // Extra hard link on SQLite file is rejected.
    const valid = makeStore(directory);
    await valid.initialize();
    valid.close();
    const hardLink = path.join(directory, "extra-link.sqlite");
    await link(dbPath, hardLink);
    await assert.rejects(() => makeStore(directory).initialize(), /unreadable/u);
    await rm(hardLink);
  });
});

test("a 1,500-effect store keeps a 20-tool turn bounded without rewriting history", async () => {
  await withTempDirectory(async (directory) => {
    const operations: DurablePiRuntimeOperation[] = [];
    const effects: DurablePiRuntimeEffect[] = [];
    let currentChat = 0;
    let currentOperation: DurablePiRuntimeOperation | undefined;
    for (let index = 0; index < 1_500; index += 1) {
      if (index % 10 === 0) {
        currentChat += 1;
        const operationId = `seed-op-${currentChat}`;
        currentOperation = {
          version: 1,
          operationId,
          runId: `run-${operationId}`,
          sessionId: `session-seed-chat-${currentChat % 8}`,
          chatId: `seed-chat-${currentChat % 8}`,
          lane: "foreground",
          contributionRevision: 0,
          state: "completed",
          startedAt: index + 1,
          updatedAt: index + 2,
        };
        operations.push(currentOperation);
      }
      const owner = currentOperation!;
      const argument = { index, payload: "x".repeat(512) };
      const snapshot = snapshotPiRuntimeEffectArguments(argument);
      effects.push({
        version: 1,
        effectId: `seed-eff-${index}`,
        operationId: owner.operationId,
        runId: owner.runId,
        sessionId: owner.sessionId,
        chatId: owner.chatId,
        lane: owner.lane,
        turnId: `seed-turn-${index}`,
        toolCallId: `seed-call-${index}`,
        toolName: "read_file",
        replay: "safe",
        state: "completed",
        argumentDigest: snapshot.digest,
        arguments: snapshot.value,
        preparedAt: index + 1,
        updatedAt: index + 2,
        terminalDigest: piRuntimeTerminalDigest(`seed-${index}`),
        recoveryRecordedAt: index + 3,
      });
    }
    const seeded: DurablePiRuntimeEffectDatabase = {
      version: 1,
      revision: 1,
      operations,
      effects,
    };
    assert.ok(parseDurablePiRuntimeEffectDatabase(seeded));
    await writeFile(path.join(directory, STORE_NAME), JSON.stringify(seeded), { mode: 0o600 });

    const store = makeStore(directory, 10_000);
    await store.initialize();
    const dbPath = path.join(directory, SQLITE_STORE_NAME);
    const pageStats = (): { pageCount: number; pageSize: number } => {
      const reader = new DatabaseSync(dbPath, { readOnly: true });
      try {
        const pageCount = (reader.prepare("PRAGMA page_count").get() as { page_count: number })
          .page_count;
        const pageSize = (reader.prepare("PRAGMA page_size").get() as { page_size: number })
          .page_size;
        return { pageCount: Number(pageCount), pageSize: Number(pageSize) };
      } finally {
        reader.close();
      }
    };
    const before = pageStats();

    const benchOp = operation("bench-op", "bench-chat");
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
    const after = pageStats();
    // SQLite updates the touched rows/pages instead of rewriting the 1,500-effect history.
    assert.ok(
      after.pageCount - before.pageCount <= 64,
      `expected a bounded 20-tool turn page delta, got ${after.pageCount - before.pageCount}`,
    );
    assert.ok(after.pageCount * after.pageSize < 8 * 1024 * 1024);
    assert.equal((await store.listOperationsByChat("bench-chat")).length, 1);
    assert.equal((await store.listEffectsByChat("bench-chat")).length, 20);
    assert.equal((await store.listEffectsByChat(effects[0]!.chatId)).length >= 1, true);
  });
});

test("startup recovery preserves an existing recovery marker on an active effect", async () => {
  await withTempDirectory(async (directory) => {
    const store = makeStore(directory, 10);
    await store.initialize();
    const activeOperation = operation("op-marker");
    await store.startOperation(activeOperation);
    const activeEffect = effect(activeOperation, "effect-marker", {
      replay: "never",
      toolName: "write_file",
    });
    await store.prepareEffect(activeEffect);
    store.close();

    const db = new DatabaseSync(path.join(directory, SQLITE_STORE_NAME));
    try {
      db.prepare(
        "UPDATE effects SET recovery_recorded_at = MAX(updated_at, ?) WHERE effect_id = ?",
      ).run(50, activeEffect.effectId);
    } finally {
      db.close();
    }

    const restarted = makeStore(directory, 1_000);
    await restarted.initialize();
    const recovered = await restarted.getEffect(effectOwner(activeEffect));
    assert.equal(recovered?.state, "cancelled_before_dispatch");
    assert.equal(recovered?.updatedAt, 1_000);
    assert.equal(recovered?.recoveryRecordedAt, 1_000);
  });
});

test("damaged stored effect arguments fail closed on read", async () => {
  await withTempDirectory(async (directory) => {
    const store = makeStore(directory, 10);
    await store.initialize();
    const owner = operation();
    await store.startOperation(owner);
    const invalidJsonEffect = effect(owner, "invalid-json", {
      replay: "safe",
      arguments: { path: "/tmp/invalid" },
    });
    const mismatchedDigestEffect = effect(owner, "mismatched-digest", {
      replay: "safe",
      arguments: { path: "/tmp/digest" },
    });
    for (const input of [invalidJsonEffect, mismatchedDigestEffect]) {
      await store.prepareEffect(input);
      await store.cancelEffectBeforeDispatch(effectOwner(input));
    }
    store.close();

    const db = new DatabaseSync(path.join(directory, SQLITE_STORE_NAME));
    try {
      db.prepare("UPDATE effects SET arguments_json = ? WHERE effect_id = ?").run(
        "{not-json",
        invalidJsonEffect.effectId,
      );
      db.prepare("UPDATE effects SET arguments_json = ? WHERE effect_id = ?").run(
        '{"tampered":true}',
        mismatchedDigestEffect.effectId,
      );
    } finally {
      db.close();
    }

    const reopened = makeStore(directory, 20);
    await reopened.initialize();
    await assert.rejects(() => reopened.getEffect(effectOwner(invalidJsonEffect)), /unreadable/u);
    await assert.rejects(
      () => reopened.getEffect(effectOwner(mismatchedDigestEffect)),
      /unreadable/u,
    );
    await assert.rejects(() => reopened.listEffectsByChat(owner.chatId), /unreadable/u);
  });
});

test("writes fail closed when the SQLite file is replaced while open", async () => {
  await withTempDirectory(async (directory) => {
    const store = makeStore(directory, 10);
    await store.initialize();
    const dbPath = path.join(directory, SQLITE_STORE_NAME);
    await rename(dbPath, path.join(directory, "moved.sqlite"));
    await writeFile(dbPath, "", { mode: 0o600 });
    await assert.rejects(() => store.startOperation(operation()), /changed while open/u);
  });
});

test(
  "a read-only database file fails with a classified availability error",
  { skip: process.platform === "win32" || process.getuid?.() === 0 },
  async () => {
    await withTempDirectory(async (directory) => {
      const store = makeStore(directory, 10);
      await store.initialize();
      store.close();
      const dbPath = path.join(directory, SQLITE_STORE_NAME);
      await chmod(dbPath, 0o400);
      const reopened = makeStore(directory, 20);
      await assert.rejects(() => reopened.initialize(), /storage is unavailable/u);
    });
  },
);

test("SQLite connection configures standardized WAL pragmas and preserves store-specific settings", async (t) => {
  await withTempDirectory(async (directory) => {
    let observed:
      | {
          busyTimeout: number;
          foreignKeys: number;
          journalMode: string;
          synchronous: number;
          checkpointFullfsync: number;
          tempStore: number;
          journalSizeLimit: number;
          secureDelete: number;
          walAutocheckpoint: number;
        }
      | undefined;
    const originalExec = DatabaseSync.prototype.exec;
    const spy = t.mock.method(
      DatabaseSync.prototype,
      "exec",
      function (this: DatabaseSync, sql: string) {
        const out = originalExec.call(this, sql);
        if (sql.includes("PRAGMA secure_delete=ON; PRAGMA wal_autocheckpoint=256;")) {
          observed = {
            busyTimeout: Number(
              (this.prepare("PRAGMA busy_timeout").get() as { timeout: number }).timeout,
            ),
            foreignKeys: Number(
              (this.prepare("PRAGMA foreign_keys").get() as { foreign_keys: number }).foreign_keys,
            ),
            journalMode: String(
              (this.prepare("PRAGMA journal_mode").get() as { journal_mode: string }).journal_mode,
            ).toLowerCase(),
            synchronous: Number(
              (this.prepare("PRAGMA synchronous").get() as { synchronous: number }).synchronous,
            ),
            checkpointFullfsync: Number(
              (
                this.prepare("PRAGMA checkpoint_fullfsync").get() as {
                  checkpoint_fullfsync: number;
                }
              ).checkpoint_fullfsync,
            ),
            tempStore: Number(
              (this.prepare("PRAGMA temp_store").get() as { temp_store: number }).temp_store,
            ),
            journalSizeLimit: Number(
              (
                this.prepare("PRAGMA journal_size_limit").get() as {
                  journal_size_limit: number;
                }
              ).journal_size_limit,
            ),
            secureDelete: Number(
              (this.prepare("PRAGMA secure_delete").get() as { secure_delete: number })
                .secure_delete,
            ),
            walAutocheckpoint: Number(
              (
                this.prepare("PRAGMA wal_autocheckpoint").get() as {
                  wal_autocheckpoint: number;
                }
              ).wal_autocheckpoint,
            ),
          };
        }
        return out;
      },
    );
    const store = makeStore(directory, 10);
    t.after(() => store.close());
    await store.initialize();
    spy.mock.restore();

    assert.deepEqual(observed, {
      busyTimeout: 5_000,
      foreignKeys: 1,
      journalMode: "wal",
      synchronous: 1,
      checkpointFullfsync: 1,
      tempStore: 2,
      journalSizeLimit: 134_217_728,
      secureDelete: 1,
      walAutocheckpoint: 256,
    });
  });
});

test("deleteChat and reconcileChats run PASSIVE checkpoints without blocking readers while close runs TRUNCATE", async (t) => {
  await withTempDirectory(async (directory) => {
    const store = makeStore(directory, 10);
    t.after(() => store.close());
    await store.initialize();

    const op1 = operation("op-delete-1", "chat-delete-1");
    await store.startOperation(op1);
    await store.finishOperation(op1.operationId, "completed");

    const op2 = operation("op-orphan-1", "chat-orphan-1");
    await store.startOperation(op2);
    await store.finishOperation(op2.operationId, "completed");

    const checkpoints: string[] = [];
    const originalExec = DatabaseSync.prototype.exec;
    const spy = t.mock.method(
      DatabaseSync.prototype,
      "exec",
      function (this: DatabaseSync, sql: string) {
        const match = /PRAGMA wal_checkpoint\((PASSIVE|TRUNCATE)\)/u.exec(sql);
        if (match?.[1]) checkpoints.push(match[1]);
        return originalExec.call(this, sql);
      },
    );

    const dbPath = path.join(directory, SQLITE_STORE_NAME);
    const reader = new DatabaseSync(dbPath, { readOnly: true });
    try {
      reader.exec("BEGIN");
      const beforeCount = (
        reader.prepare("SELECT COUNT(*) AS count FROM operations").get() as { count: number }
      ).count;
      assert.equal(beforeCount, 2);

      await store.deleteChat("chat-delete-1");
      await store.reconcileChats(new Set());
      assert.deepEqual(checkpoints, ["PASSIVE", "PASSIVE"]);

      reader.exec("COMMIT");
    } finally {
      reader.close();
    }

    store.close();
    spy.mock.restore();
    assert.deepEqual(checkpoints, ["PASSIVE", "PASSIVE", "TRUNCATE"]);
  });
});

test("markRecoveryRecordedBatch commits multiple effects atomically in one transaction and rolls back on mismatch", async () => {
  await withTempDirectory(async (directory) => {
    const readRevision = (): number => {
      const db = new DatabaseSync(path.join(directory, SQLITE_STORE_NAME), { readOnly: true });
      try {
        return Number(
          (db.prepare("SELECT revision FROM metadata WHERE id = 1").get() as { revision: number })
            .revision,
        );
      } finally {
        db.close();
      }
    };
    const store = makeStore(directory, 10);
    await store.initialize();
    const op = operation();
    await store.startOperation(op);
    const first = effect(op, "eff-batch-1", { toolCallId: "tc-1" });
    const second = effect(op, "eff-batch-2", { toolCallId: "tc-2" });
    await store.prepareEffect(first);
    await store.prepareEffect(second);
    await store.markEffectDispatchStarted(effectOwner(first));
    await store.markEffectDispatchStarted(effectOwner(second));
    await store.finishEffect({
      ...effectOwner(first),
      state: "completed",
      terminalDigest: piRuntimeTerminalDigest("batch-1-ok"),
    });
    await store.finishEffect({
      ...effectOwner(second),
      state: "remote_error",
      terminalDigest: piRuntimeTerminalDigest("batch-2-err"),
    });

    assert.deepEqual(await store.markRecoveryRecordedBatch([]), []);

    // A mismatched entry rolls back the whole batch without partially recording the first effect.
    await assert.rejects(
      () =>
        store.markRecoveryRecordedBatch([
          effectOwner(first),
          { ...effectOwner(second), runId: "wrong-run" },
        ]),
      /ownership mismatch/u,
    );
    assert.equal((await store.listEffectsNeedingRecoveryByChat(op.chatId)).length, 2);

    const beforeRevision = readRevision();
    const recorded = await store.markRecoveryRecordedBatch([
      effectOwner(first),
      effectOwner(second),
    ]);
    assert.equal(recorded.length, 2);
    assert.ok(recorded.every((item) => item.recoveryRecordedAt !== undefined));
    assert.equal(readRevision(), beforeRevision + 1);
    assert.deepEqual(await store.listEffectsNeedingRecoveryByChat(op.chatId), []);

    // Repeating an already-recorded batch is idempotent and does not bump revision.
    const repeated = await store.markRecoveryRecordedBatch([
      effectOwner(first),
      effectOwner(second),
    ]);
    assert.equal(repeated.length, 2);
    assert.equal(readRevision(), beforeRevision + 1);

    store.close();
  });
});
