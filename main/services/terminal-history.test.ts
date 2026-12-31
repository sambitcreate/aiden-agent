import assert from "node:assert/strict";
import test from "node:test";
import { createHash } from "node:crypto";
import { mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import {
  MAX_HISTORY_CHARS,
  TerminalHistoryStore,
  capHistory,
  sanitizeTerminalHistoryChunk,
} from "./terminal-history.js";

function safeId(workspaceId: string): string {
  return createHash("sha256").update(workspaceId).digest("hex");
}

// Device-query / reply sequences that MUST be stripped from replayed history.
// CSI cursor-position report (CSI 6 n).
const CSI_CPR = "\u001b[6n";
// CSI device-attributes query (CSI c).
const CSI_DA = "\u001b[c";
// CSI device-status report (CSI 5 n).
const CSI_DSR = "\u001b[5n";

// Benign sequences that MUST survive sanitization.
// SGR red (CSI 3 1 m).
const SGR_RED = "\u001b[31m";
// SGR reset (CSI 0 m).
const SGR_RESET = "\u001b[0m";

test("sanitizer strips CSI cursor-position, device-attributes, and device-status queries", () => {
  const input = `hello ${CSI_CPR}${CSI_DA}world${CSI_DSR}!`;
  const { visibleText, pendingControlSequence } = sanitizeTerminalHistoryChunk("", input);
  assert.equal(pendingControlSequence, "");
  assert.equal(visibleText, "hello world!");
});

test("sanitizer preserves benign SGR color sequences", () => {
  const input = `${SGR_RED}error${SGR_RESET}`;
  const { visibleText } = sanitizeTerminalHistoryChunk("", input);
  assert.equal(visibleText, input);
});

test("sanitizer carries an incomplete escape sequence across chunk boundaries", () => {
  // Split right in the middle of a CSI sequence: "\x1b[6" then "n".
  const first = sanitizeTerminalHistoryChunk("", "a\u001b[6");
  assert.equal(first.visibleText, "a");
  assert.equal(first.pendingControlSequence, "\u001b[6");

  const second = sanitizeTerminalHistoryChunk(first.pendingControlSequence, "nb");
  assert.equal(second.pendingControlSequence, "");
  // The full CSI 6 n was recognized and stripped; "b" is the only new visible text.
  assert.equal(second.visibleText, "b");
});

test("sanitizer strips OSC color queries (10;?) and rgb: replies", () => {
  // OSC 10 ; ? ST — a foreground-color query. ST is ESC \.
  const oscQuery = "\u001b]10;?\u001b\\";
  const { visibleText } = sanitizeTerminalHistoryChunk("", `x${oscQuery}y`);
  assert.equal(visibleText, "xy");
});

test("sanitizer strips DCS DECRQSS ($q) queries", () => {
  // DCS $ q m ST — a DECRQSS query for SGR.
  const dcsQuery = "\u001bP$qm\u001b\\";
  const { visibleText } = sanitizeTerminalHistoryChunk("", `pre${dcsQuery}post`);
  assert.equal(visibleText, "prepost");
});

test("capHistory keeps only the most recent N lines", () => {
  const lines = Array.from({ length: 10 }, (_, i) => `line${i}`).join("\n");
  const capped = capHistory(lines, 3);
  assert.equal(capped, "line7\nline8\nline9");
});

test("capHistory preserves a trailing newline", () => {
  const lines = Array.from({ length: 10 }, (_, i) => `line${i}`).join("\n") + "\n";
  const capped = capHistory(lines, 2);
  assert.equal(capped, "line8\nline9\n");
});

test("capHistory bounds a long history without line breaks", () => {
  const capped = capHistory("x".repeat(MAX_HISTORY_CHARS + 100), 5_000);
  assert.equal(capped.length, MAX_HISTORY_CHARS);
});

test("TerminalHistoryStore round-trips appended chunks after flush", async () => {
  const dir = await mkdtemp(path.join(tmpdir(), "pty-history-"));
  const store = new TerminalHistoryStore({ logsDir: dir, debounceMs: 0 });
  try {
    store.append("ws-1", "hello ");
    store.append("ws-1", "world");
    await store.flush("ws-1");
    const read = await store.read("ws-1");
    assert.equal(read, "hello world");
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test("TerminalHistoryStore preserves restored history when appending after restart", async () => {
  const dir = await mkdtemp(path.join(tmpdir(), "pty-history-restart-"));
  try {
    const first = new TerminalHistoryStore({ logsDir: dir, debounceMs: 0 });
    first.append("ws-1", "before restart\n");
    await first.flush("ws-1");

    const restarted = new TerminalHistoryStore({ logsDir: dir, debounceMs: 0 });
    assert.equal(await restarted.read("ws-1"), "before restart\n");
    restarted.append("ws-1", "after restart\n");
    await restarted.flush("ws-1");

    const verified = new TerminalHistoryStore({ logsDir: dir });
    assert.equal(await verified.read("ws-1"), "before restart\nafter restart\n");
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test("TerminalHistoryStore flushAll settles every workspace before shutdown", async () => {
  const dir = await mkdtemp(path.join(tmpdir(), "pty-history-flush-all-"));
  const store = new TerminalHistoryStore({ logsDir: dir, debounceMs: 60_000 });
  try {
    store.append("ws-1", "alpha");
    store.append("ws-2", "beta");
    await store.flushAll();

    const verified = new TerminalHistoryStore({ logsDir: dir });
    assert.equal(await verified.read("ws-1"), "alpha");
    assert.equal(await verified.read("ws-2"), "beta");
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test("TerminalHistoryStore flushAll retains output appended during an active write", async () => {
  const writes: string[] = [];
  let fire: () => void = () => {};
  let releaseFirstWrite: () => void = () => {};
  const firstWriteBlocked = new Promise<void>((resolve) => {
    releaseFirstWrite = resolve;
  });
  const store = new TerminalHistoryStore({
    logsDir: "/unused-test-history",
    schedule: (fn) => {
      fire = fn;
      return () => {
        fire = () => {};
      };
    },
    writeFile: async (_filePath, history) => {
      writes.push(history);
      if (writes.length === 1) await firstWriteBlocked;
    },
  });

  store.append("ws-1", "alpha");
  fire();
  await new Promise<void>((resolve) => setImmediate(resolve));
  store.append("ws-1", " beta");
  releaseFirstWrite();
  await store.flushAll();

  assert.deepEqual(writes, ["alpha", "alpha beta"]);
});

test("clearAll removes every file and no later flush recreates cleared scrollback", async () => {
  // Settings → Storage reports the freed bytes, so a debounced write from state
  // that was never invalidated must not bring the old history back.
  const dir = await mkdtemp(path.join(tmpdir(), "pty-history-clear-all-"));
  const writes: string[] = [];
  let firePending: (() => void) | null = null;
  const store = new TerminalHistoryStore({
    logsDir: dir,
    debounceMs: 60_000,
    schedule: (fn) => {
      firePending = fn;
      return () => {
        firePending = null;
      };
    },
    writeFile: async (filePath, history) => {
      writes.push(history);
      await writeFile(filePath, history, "utf8");
    },
  });
  try {
    store.append("ws-1", "alpha");
    await store.flush("ws-1");
    store.append("ws-2", "beta");
    await store.flush("ws-2");
    // A fresh append leaves a write scheduled: this is the write that would
    // otherwise restore cleared history after cleanup reports success.
    store.append("ws-1", " pending");

    await store.clearAll();
    assert.deepEqual(await readdir(dir), [], "every scrollback file is gone");
    assert.equal(firePending, null, "the pending debounced write was cancelled");

    await store.flushAll();
    assert.deepEqual(writes, ["alpha", "beta"], "no write ran after the clear");
    assert.deepEqual(await readdir(dir), [], "flushAll recreated nothing");
    assert.equal(await store.read("ws-1"), "", "the in-memory history was dropped too");
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test("TerminalHistoryStore persists sanitized output to disk", async () => {
  const dir = await mkdtemp(path.join(tmpdir(), "pty-history-sanitize-"));
  const store = new TerminalHistoryStore({ logsDir: dir, debounceMs: 0 });
  try {
    store.append("ws-1", `visible ${CSI_CPR}text`);
    await store.flush("ws-1");
    const file = path.join(dir, `${safeId("ws-1")}.log`);
    const raw = await readFile(file, "utf8");
    // The device query must not be in the persisted file.
    assert.ok(!raw.includes(CSI_CPR));
    assert.equal(raw, "visible text");
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test("TerminalHistoryStore isolates histories per workspace", async () => {
  const dir = await mkdtemp(path.join(tmpdir(), "pty-history-iso-"));
  const store = new TerminalHistoryStore({ logsDir: dir, debounceMs: 0 });
  try {
    store.append("ws-1", "alpha");
    store.append("ws-2", "beta");
    await store.flush("ws-1");
    await store.flush("ws-2");
    assert.equal(await store.read("ws-1"), "alpha");
    assert.equal(await store.read("ws-2"), "beta");
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test("TerminalHistoryStore.clear removes the persisted log", async () => {
  const dir = await mkdtemp(path.join(tmpdir(), "pty-history-clear-"));
  const store = new TerminalHistoryStore({ logsDir: dir, debounceMs: 0 });
  try {
    store.append("ws-1", "data");
    await store.flush("ws-1");
    assert.equal(await store.read("ws-1"), "data");
    await store.clear("ws-1");
    assert.equal(await store.read("ws-1"), "");
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test("TerminalHistoryStore coalesces rapid appends into one debounced write", async () => {
  const dir = await mkdtemp(path.join(tmpdir(), "pty-history-coalesce-"));
  // Use a fake scheduler so the test is deterministic and fast.
  let scheduledCount = 0;
  let fire: () => void = () => {};
  const store = new TerminalHistoryStore({
    logsDir: dir,
    debounceMs: 100,
    schedule: (fn) => {
      scheduledCount += 1;
      fire = fn;
      return () => {
        fire = () => {};
      };
    },
  });
  try {
    // Many rapid appends should schedule the write exactly once.
    for (let i = 0; i < 50; i += 1) store.append("ws-1", "x");
    assert.equal(scheduledCount, 1);
    // Fire the coalesced write.
    fire();
    // Allow the writeFile to settle.
    await new Promise<void>((resolve) => setImmediate(resolve));
    assert.equal(await store.read("ws-1"), "x".repeat(50));
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test("production startup installs and flushes persisted terminal history", async () => {
  const main = await readFile(new URL("../index.ts", import.meta.url), "utf8");
  assert.match(main, /TerminalHistoryStore/u);
  assert.match(
    main,
    /terminalService\.installHistoryStore\(\s*await TerminalHistoryStore\.create\(\),?\s*\)/u,
  );
  assert.match(main, /terminalService\.flushHistory\(\)/u);
});

test("TerminalHistoryStore keeps reads and the persisted log within the line cap", async () => {
  const dir = await mkdtemp(path.join(tmpdir(), "pty-history-"));
  const store = new TerminalHistoryStore({ logsDir: dir, debounceMs: 60_000, maxLines: 3 });
  try {
    for (let index = 0; index < 50; index += 1) store.append("ws-1", `line ${index}\n`);
    assert.equal(await store.read("ws-1"), "line 47\nline 48\nline 49\n");
    store.append("ws-1", "line 50\n");
    await store.flush("ws-1");
    const persisted = await readFile(path.join(dir, `${safeId("ws-1")}.log`), "utf8");
    assert.equal(persisted, "line 48\nline 49\nline 50\n");
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test("sanitizeTerminalHistoryChunk slice fast-path matches character sanitization across mixed ESC and C1 runs", () => {
  const plain = "hello world 123\nsecond line";
  const plainResult = sanitizeTerminalHistoryChunk("", plain);
  assert.equal(plainResult.visibleText, plain);
  assert.equal(plainResult.pendingControlSequence, "");

  // Keep benign SGR sequences while stripping DSR/CPR, OSC queries, DCS $q, and C1 equivalents.
  const mixed =
    '\x1b[32mgreen\x1b[0m\x1b[6n\x9b1;2Rmiddle\x1b]10;?\x07tail\x1bP$q"p\x1b\\done\x9d11;rgb:1/2/3\x9c!';
  const mixedResult = sanitizeTerminalHistoryChunk("", mixed);
  assert.equal(mixedResult.visibleText, "\x1b[32mgreen\x1b[0mmiddletaildone!");
  assert.equal(mixedResult.pendingControlSequence, "");

  // Incomplete ESC at chunk tail carries forward into the next chunk.
  const splitA = sanitizeTerminalHistoryChunk("", "abc\x1b[");
  assert.equal(splitA.visibleText, "abc");
  assert.equal(splitA.pendingControlSequence, "\x1b[");
  const splitB = sanitizeTerminalHistoryChunk(splitA.pendingControlSequence, "6nxyz");
  assert.equal(splitB.visibleText, "xyz");
  assert.equal(splitB.pendingControlSequence, "");
});

test("capHistory backward scan matches split/slice semantics across newlines and char bounds", () => {
  const referenceCapHistory = (history: string, maxLines: number, maxChars: number) => {
    if (history.length === 0) return history;
    const hasTrailingNewline = history.endsWith("\n");
    const lines = history.split("\n");
    if (hasTrailingNewline) lines.pop();
    const lineCapped =
      lines.length <= maxLines ? history : lines.slice(lines.length - maxLines).join("\n");
    const withTrailingNewline =
      lines.length > maxLines && hasTrailingNewline ? `${lineCapped}\n` : lineCapped;
    return withTrailingNewline.slice(-maxChars);
  };

  const samples = [
    "",
    "\n",
    "\n\n\n",
    "single",
    "single\n",
    "a\nb\nc\n",
    "a\nb\nc",
    Array.from({ length: 120 }, (_, i) => `row-${i}-${"x".repeat((i % 7) * 5)}`).join("\n") + "\n",
    "no-newlines-".repeat(40),
  ];
  for (const sample of samples) {
    for (const maxLines of [0, 1, 2, 5, 200]) {
      for (const maxChars of [1, 8, 64, 500, 10_000]) {
        assert.equal(
          capHistory(sample, maxLines, maxChars),
          referenceCapHistory(sample, maxLines, maxChars),
          `mismatch for sample len=${sample.length} maxLines=${maxLines} maxChars=${maxChars}`,
        );
      }
    }
  }
});

test("TerminalHistoryStore appends small chunks incrementally and compacts once disk exceeds 2x maxChars", async () => {
  const dir = await mkdtemp(path.join(tmpdir(), "pty-history-append-"));
  const writeCalls: string[] = [];
  const appendCalls: string[] = [];
  const store = new TerminalHistoryStore({
    logsDir: dir,
    debounceMs: 0,
    maxLines: 100,
    maxChars: 50,
    writeFile: async (filePath, history) => {
      writeCalls.push(history);
      const { writeFile } = await import("node:fs/promises");
      await writeFile(filePath, history, "utf8");
    },
    appendFile: async (filePath, chunk) => {
      appendCalls.push(chunk);
      const { appendFile } = await import("node:fs/promises");
      await appendFile(filePath, chunk, "utf8");
    },
  });
  try {
    // First flush creates the file via writeFile.
    store.append("ws-1", "a".repeat(30));
    await store.flush("ws-1");
    assert.equal(writeCalls.length, 1);
    assert.equal(appendCalls.length, 0);

    // Subsequent chunks under 2 * maxChars (100 chars on disk) append incrementally.
    store.append("ws-1", "b".repeat(30));
    await store.flush("ws-1");
    store.append("ws-1", "c".repeat(30));
    await store.flush("ws-1");
    assert.equal(writeCalls.length, 1, "incremental chunks do not rewrite the full file");
    assert.deepEqual(appendCalls, ["b".repeat(30), "c".repeat(30)]);

    // A fresh store reading the uncompacted file still observes the exact maxChars tail.
    const readerBeforeCompact = new TerminalHistoryStore({
      logsDir: dir,
      maxLines: 100,
      maxChars: 50,
    });
    assert.equal(await readerBeforeCompact.read("ws-1"), `${"b".repeat(20)}${"c".repeat(30)}`);

    // Crossing 2 * maxChars (90 + 25 = 115 > 100) triggers compaction back down to maxChars.
    store.append("ws-1", "d".repeat(25));
    await store.flush("ws-1");
    assert.equal(writeCalls.length, 2, "crossing 2x maxChars compacts via full rewrite");
    assert.equal(writeCalls[1], `${"c".repeat(25)}${"d".repeat(25)}`);

    const readerAfterCompact = new TerminalHistoryStore({
      logsDir: dir,
      maxLines: 100,
      maxChars: 50,
    });
    assert.equal(await readerAfterCompact.read("ws-1"), `${"c".repeat(25)}${"d".repeat(25)}`);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test("TerminalHistoryStore append fallback does not duplicate chunks arriving during failed append", async () => {
  const dir = await mkdtemp(path.join(tmpdir(), "pty-history-fallback-"));
  let failAppend = true;
  let releaseAppendFailure: (() => void) | undefined;
  const appendStarted = new Promise<void>((resolve) => {
    releaseAppendFailure = resolve;
  });
  let triggerAppendReject: (() => void) | undefined;
  const appendGate = new Promise<void>((resolve) => {
    triggerAppendReject = resolve;
  });
  const store = new TerminalHistoryStore({
    logsDir: dir,
    debounceMs: 0,
    maxLines: 100,
    maxChars: 200,
    writeFile: async (filePath, history) => {
      const { writeFile } = await import("node:fs/promises");
      await writeFile(filePath, history, "utf8");
    },
    appendFile: async (filePath, chunk) => {
      if (failAppend) {
        failAppend = false;
        releaseAppendFailure?.();
        await appendGate;
        throw Object.assign(new Error("ENOENT"), { code: "ENOENT" });
      }
      const { appendFile } = await import("node:fs/promises");
      await appendFile(filePath, chunk, "utf8");
    },
  });
  try {
    store.append("ws-1", "first-");
    await store.flush("ws-1");

    store.append("ws-1", "second-");
    const flushing = store.flush("ws-1");
    await appendStarted;
    // Arrive while appendFile is in flight before it rejects and falls back to writeFile.
    store.append("ws-1", "third");
    triggerAppendReject?.();
    await flushing;

    const persisted = await readFile(path.join(dir, `${safeId("ws-1")}.log`), "utf8");
    assert.equal(persisted, "first-second-third");
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test("TerminalHistoryStore falls back to full rewrite when the log file is truncated or replaced externally", async () => {
  const dir = await mkdtemp(path.join(tmpdir(), "pty-history-external-replace-"));
  const file = path.join(dir, `${safeId("ws-1")}.log`);
  try {
    const store = new TerminalHistoryStore({
      logsDir: dir,
      debounceMs: 0,
      maxLines: 100,
      maxChars: 200,
    });
    store.append("ws-1", "alpha-");
    await store.flush("ws-1");
    assert.equal(await readFile(file, "utf8"), "alpha-");

    // 1. External truncation before the next append must rewrite the full scrollback.
    const { writeFile, rename } = await import("node:fs/promises");
    await writeFile(file, "", "utf8");
    store.append("ws-1", "beta-");
    await store.flush("ws-1");
    assert.equal(await readFile(file, "utf8"), "alpha-beta-");

    // 2. External atomic replacement (different inode, same byte length) must also rewrite full scrollback.
    const replacement = path.join(dir, "external.tmp");
    await writeFile(replacement, "X".repeat("alpha-beta-".length), "utf8");
    await rename(replacement, file);
    store.append("ws-1", "gamma");
    await store.flush("ws-1");
    assert.equal(await readFile(file, "utf8"), "alpha-beta-gamma");
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});
