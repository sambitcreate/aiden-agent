// Byte-exact golden for the durable Pi runtime effect store (`pi-runtime-effect-store.ts` /
// `pi-runtime-effect-core.ts`, plan D11): the TS store's own `pi-runtime-effects.json` bytes
// after one full foreground operation with a never-replay write and a replay-safe read, so the
// Rust store proves it reads and rewrites the identical document (profile compatibility).
//
// Since v0.74.0 the store is `pi-runtime-effects-v1.sqlite` and this document is the file it imports
// once. The golden stays as an earlier Aiden wrote it, so it comes from a checkout of v0.73.0 or older;
// with this repository's own store the script writes nothing.
//
// Read-only over main/; writes:
//   rust/parity/fixtures/agent/runtime/effects/store.json
//
// Run from the repository root:
//   node --import tsx rust/tools/ts-fixtures/agent/runtime-effect-store.mjs --ts-root <checkout> --ts-commit <sha>

import { existsSync } from "node:fs";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

import { tsRoot } from "../lib/preflight.mjs";
import { writeFixture } from "../lib/fixture.mjs";

const ts = tsRoot();

const core = await import(pathToFileURL(join(ts, "main/services/pi-runtime-effect-core.ts")).href);
const { PiRuntimeEffectStore } = await import(
  pathToFileURL(join(ts, "main/services/pi-runtime-effect-store.ts")).href
);

function ownerOf(input) {
  return {
    effectId: input.effectId,
    operationId: input.operationId,
    runId: input.runId,
    chatId: input.chatId,
  };
}

if (existsSync(join(ts, "main/services/sqlite-reclamation.ts"))) {
  console.log("runtime-effect-store.mjs: this store writes SQLite, nothing generated (see the note above)");
  process.exit(0);
}

const directory = await mkdtemp(join(tmpdir(), "aiden-effect-fixture-"));
try {
  let clock = 1000;
  const store = new PiRuntimeEffectStore({ root: () => directory, now: () => clock++ });
  await store.initialize();
  const operation = {
    operationId: "operation-fixture",
    runId: "run-fixture",
    sessionId: "session-fixture",
    chatId: "chat-fixture",
    lane: "foreground",
    contributionRevision: 3,
  };
  await store.startOperation(operation);
  const never = {
    ...operation,
    effectId: "effect-never",
    turnId: "turn-1",
    toolCallId: "call-never",
    toolName: "write_file",
    arguments: { content: "FIXTURE", path: "/tmp/fixture.txt" },
  };
  await store.prepareEffect(never);
  await store.markEffectDispatchStarted(ownerOf(never));
  await store.finishEffect({
    ...ownerOf(never),
    state: "completed",
    terminalDigest: core.piRuntimeTerminalDigest("fixture-write"),
  });
  const safe = {
    ...operation,
    effectId: "effect-safe",
    turnId: "turn-2",
    toolCallId: "call-safe",
    toolName: "read_file",
    replay: "safe",
    arguments: { nested: { z: 1, a: [true, null] }, path: "/tmp/fixture.txt" },
  };
  await store.prepareEffect(safe);
  await store.markEffectDispatchStarted(ownerOf(safe));
  await store.finishEffect({
    ...ownerOf(safe),
    state: "completed",
    terminalDigest: core.piRuntimeTerminalDigest("fixture-read"),
  });
  await store.acknowledgeChatEffectsDurable(operation.chatId);
  await store.finishOperation(operation.operationId, "completed");
  await store.settleVerificationReceipts();
  const storeFile = await readFile(join(directory, "pi-runtime-effects.json"), "utf8");
  const document = JSON.parse(storeFile);
  if (core.parseDurablePiRuntimeEffectDatabase(document) === undefined) {
    throw new Error("the TS store wrote a document its own parser rejects");
  }
  const written = writeFixture("agent", "runtime/effects/store.json", fileURLToPath(import.meta.url), {
    storeFile,
    store: document,
  });
  console.log(`wrote ${written} (${Buffer.byteLength(storeFile, "utf8")} bytes)`);
} finally {
  await rm(directory, { recursive: true, force: true });
}
