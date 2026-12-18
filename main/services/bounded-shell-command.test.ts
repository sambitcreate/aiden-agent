// runBoundedShellCommand against a real shell: a command finishes when its
// shell exits, even when something it backgrounded still holds the output.

import assert from "node:assert/strict";
import test from "node:test";
import {
  runBoundedShellCommand,
  type BoundedShellCommandOptions,
} from "./bounded-shell-command.js";

const posixOnly = { skip: process.platform === "win32" ? "process groups are POSIX-only" : false };

function run(command: string, overrides: Partial<BoundedShellCommandOptions> = {}) {
  return runBoundedShellCommand({
    command,
    cwd: process.cwd(),
    env: { PATH: process.env.PATH },
    timeoutMs: 20_000,
    maxOutputBytes: 1024 * 1024,
    ...overrides,
  });
}

function alive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code !== "ESRCH";
  }
}

async function waitUntil(condition: () => boolean, ms: number): Promise<boolean> {
  const deadline = Date.now() + ms;
  while (Date.now() < deadline) {
    if (condition()) return true;
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
  return condition();
}

test(
  "a backgrounded child holding the output does not hold the command to its deadline",
  posixOnly,
  async () => {
    const started = Date.now();
    const result = await run("sleep 30 & echo hi");
    const elapsed = Date.now() - started;
    assert.ok(elapsed < 5_000, `finished in ${elapsed}ms`);
    assert.equal(result.stdout, "hi\n");
    assert.equal(result.exitCode, 0);
    assert.equal(result.timedOut, false);
    assert.equal(result.aborted, false);
  },
);

test(
  "what the command left running on its output is stopped once the command is done, and says so",
  posixOnly,
  async () => {
    const result = await run("sleep 30 & echo $!");
    const pid = Number(result.stdout.trim());
    assert.ok(Number.isInteger(pid) && pid > 0, result.stdout);
    assert.equal(result.backgroundStopped, true);
    assert.ok(await waitUntil(() => !alive(pid), 3_000), "the background sleep is gone");
  },
);

test("a background process that redirected its output away keeps running", posixOnly, async (t) => {
  const result = await run("nohup sleep 30 >/dev/null 2>&1 & echo $!");
  const pid = Number(result.stdout.trim());
  assert.ok(Number.isInteger(pid) && pid > 0, result.stdout);
  t.after(() => {
    try {
      process.kill(pid, "SIGKILL");
    } catch {
      // Already gone.
    }
  });
  assert.equal(result.exitCode, 0);
  assert.equal(result.backgroundStopped, false);
  // Past the drain and the SIGKILL grace period, it is still running.
  await new Promise((resolve) => setTimeout(resolve, 1_500));
  assert.equal(alive(pid), true, "the detached server is still running");
});

test("output written just before exit is kept in full, with the exit code", posixOnly, async () => {
  const result = await run("head -c 300000 /dev/zero | tr '\\0' a; echo done >&2; exit 3");
  assert.equal(result.stdout.length, 300_000);
  assert.equal(result.stderr, "done\n");
  assert.equal(result.exitCode, 3);
});

test("the deadline still stops a command that never exits", posixOnly, async () => {
  const started = Date.now();
  const result = await run("sleep 30", { timeoutMs: 200 });
  assert.equal(result.timedOut, true);
  assert.ok(Date.now() - started < 5_000);
});

test(
  "onOutput streams stdout and stderr chunks in order while the command is still running",
  posixOnly,
  async () => {
    const chunks: Array<{ stream: "stdout" | "stderr"; text: string; at: number }> = [];
    const started = Date.now();
    const result = await run(
      "node -e \"process.stdout.write('line-1\\n'); setTimeout(() => { process.stderr.write('err-1\\n'); setTimeout(() => process.stdout.write('line-2\\n'), 60); }, 60);\"",
      {
        onOutput: (chunk) => chunks.push({ ...chunk, at: Date.now() - started }),
      },
    );
    assert.equal(result.exitCode, 0);
    assert.equal(result.stdout, "line-1\nline-2\n");
    assert.equal(result.stderr, "err-1\n");
    const stdoutText = chunks
      .filter((chunk) => chunk.stream === "stdout")
      .map((chunk) => chunk.text)
      .join("");
    const stderrText = chunks
      .filter((chunk) => chunk.stream === "stderr")
      .map((chunk) => chunk.text)
      .join("");
    assert.equal(stdoutText, "line-1\nline-2\n");
    assert.equal(stderrText, "err-1\n");
    const firstStdoutIdx = chunks.findIndex((chunk) => chunk.text.includes("line-1"));
    const firstStderrIdx = chunks.findIndex((chunk) => chunk.text.includes("err-1"));
    const secondStdoutIdx = chunks.findIndex((chunk) => chunk.text.includes("line-2"));
    assert.ok(
      firstStdoutIdx >= 0 && firstStderrIdx > firstStdoutIdx && secondStdoutIdx > firstStderrIdx,
    );
  },
);

test(
  "onOutput decodes split multibyte UTF-8 sequences without replacement characters",
  posixOnly,
  async () => {
    const chunks: string[] = [];
    const result = await run(
      "node -e \"const b = Buffer.from('✓ café 🚀\\n', 'utf8'); process.stdout.write(b.subarray(0, 2)); setTimeout(() => { process.stdout.write(b.subarray(2, 7)); setTimeout(() => process.stdout.write(b.subarray(7)), 25); }, 25);\"",
      {
        onOutput: (chunk) => {
          if (chunk.stream === "stdout") chunks.push(chunk.text);
        },
      },
    );
    assert.equal(result.exitCode, 0);
    const streamed = chunks.join("");
    assert.equal(streamed, "✓ café 🚀\n");
    assert.equal(streamed.includes("\uFFFD"), false);
  },
);

test("onOutput honors abort signals and output byte limits", posixOnly, async () => {
  const controller = new AbortController();
  const seenBeforeAbort: string[] = [];
  const abortedResult = await run(
    "node -e \"process.stdout.write('ready\\n'); setInterval(() => {}, 1000);\"",
    {
      signal: controller.signal,
      onOutput: (chunk) => {
        seenBeforeAbort.push(chunk.text);
        if (chunk.text.includes("ready")) controller.abort();
      },
    },
  );
  assert.equal(abortedResult.aborted, true);
  assert.match(seenBeforeAbort.join(""), /ready/u);

  let streamedBytes = 0;
  const cappedResult = await run(
    "node -e \"process.stdout.write('a'.repeat(4096)); setInterval(() => {}, 1000);\"",
    {
      maxOutputBytes: 512,
      onOutput: (chunk) => {
        streamedBytes += Buffer.byteLength(chunk.text, "utf8");
      },
    },
  );
  assert.equal(cappedResult.outputLimitExceeded, true);
  assert.ok(streamedBytes <= 512, `expected streamed bytes <= 512, got ${streamedBytes}`);
});

test("onChunk streams UTF-8 decoded stdout and stderr before process exit", posixOnly, async () => {
  const chunks: Array<{ stream: "stdout" | "stderr"; text: string; at: number }> = [];
  let exitedAt = 0;
  const result = await run(
    `node -e '
      process.stdout.write(Buffer.from([0xf0, 0x9f]));
      setTimeout(() => {
        process.stdout.write(Buffer.from([0x9a, 0x80, 0x0a]));
        process.stderr.write("err-line\\n");
      }, 60);
      setTimeout(() => {
        process.stdout.write("second\\n");
      }, 140);
    '`,
    {
      timeoutMs: 5_000,
      onChunk: (chunk) => {
        chunks.push({ ...chunk, at: Date.now() });
      },
    },
  );
  exitedAt = Date.now();
  assert.equal(result.exitCode, 0);
  assert.equal(result.stdout, "🚀\nsecond\n");
  assert.equal(result.stderr, "err-line\n");
  assert.ok(chunks.length >= 2, "expected multiple streaming chunks");
  assert.ok(chunks[0]!.at < exitedAt - 30, "first chunk must arrive before process exit");
  const streamedStdout = chunks
    .filter((c) => c.stream === "stdout")
    .map((c) => c.text)
    .join("");
  const streamedStderr = chunks
    .filter((c) => c.stream === "stderr")
    .map((c) => c.text)
    .join("");
  assert.equal(streamedStdout, "🚀\nsecond\n");
  assert.equal(streamedStderr, "err-line\n");
});
