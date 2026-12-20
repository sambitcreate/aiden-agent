// Behavioral oracles for `aiden run`: the built CLI as a real process against a
// local provider. What it prints, how it exits, and what it leaves behind.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { createServer } from "node:http";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import test from "node:test";
import * as api from "../dist/parity-test-api.js";
import {
  callTool,
  chunk,
  hangAfter,
  reject,
  reply,
  startFakeProvider,
  usage,
} from "./fixtures/fake-provider.mjs";

const pkgDir = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const cli = join(pkgDir, "dist", "app", "cli.js");
const traceLoads = [
  "--import",
  pathToFileURL(join(pkgDir, "tests", "fixtures", "trace-loads.mjs")).href,
];
const posix = { skip: process.platform === "win32" };

async function until(condition, label, timeoutMs = 30_000) {
  const deadline = Date.now() + timeoutMs;
  while (!condition()) {
    if (Date.now() > deadline) throw new Error(`Timed out waiting for ${label}.`);
    await new Promise((resolveWait) => setTimeout(resolveWait, 10));
  }
}

/** A profile, a task folder and a temp root of their own, so anything a run leaves behind shows. */
async function sandbox(t, { models } = {}) {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "aiden-run-test-")));
  const box = {
    root,
    home: join(root, "home"),
    agentDir: join(root, "agent"),
    work: join(root, "work"),
    temp: join(root, "tmp"),
  };
  for (const dir of [box.home, box.agentDir, box.work, box.temp]) mkdirSync(dir, { mode: 0o700 });
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const provider = await startFakeProvider(t);
  api.atomicJson(join(box.agentDir, "models.json"), {
    providers: {
      fake: {
        api: "openai-completions",
        baseUrl: provider.baseUrl,
        apiKey: "$AIDEN_RUN_API_KEY",
        models: models ?? [
          { id: "plain", name: "Plain", reasoning: false, contextWindow: 32_000, maxTokens: 4_096 },
          {
            id: "thinker",
            name: "Thinker",
            reasoning: true,
            contextWindow: 32_000,
            maxTokens: 4_096,
            thinkingLevelMap: { minimal: null },
          },
        ],
      },
    },
  });
  box.env = {
    ...process.env,
    HOME: box.home,
    TMPDIR: box.temp,
    AIDEN_CODING_AGENT_DIR: box.agentDir,
    AIDEN_RUN_API_KEY: "run-secret",
    PI_OFFLINE: "1",
  };
  delete box.env.AIDEN_HOOKS;
  delete box.env.AIDEN_CONFIG_DIR;
  return { ...box, provider, steps: provider.steps, requests: provider.requests };
}

const MODEL = ["--provider", "fake", "--model", "plain"];

/** Starts `aiden run`; `finished` resolves with its exit and everything it printed. */
function start(
  t,
  box,
  args = MODEL,
  { task = "Do the task.", cwd = box.work, env, node = [] } = {},
) {
  const child = spawn(process.execPath, [...node, cli, "run", ...args], {
    cwd,
    env: { ...box.env, ...env },
    stdio: ["pipe", "pipe", "pipe"],
  });
  const out = { stdout: "", stderr: "" };
  for (const name of ["stdout", "stderr"])
    child[name].setEncoding("utf8").on("data", (part) => {
      out[name] += part;
    });
  child.stdin.on("error", () => {});
  if (task !== null) child.stdin.end(task);
  const finished = new Promise((resolveExit) =>
    child.once("close", (code, signal) => resolveExit({ code, signal, ...out })),
  );
  t.after(() => {
    if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
  });
  return { child, out, finished };
}
const run = (...args) => start(...args).finished;

const jsonLines = (stdout) =>
  stdout
    .trimEnd()
    .split("\n")
    .map((line) => JSON.parse(line));

/** Every file under `dir` with its content, apart from the files a model runtime may refresh. */
function snapshot(dir) {
  const files = {};
  for (const entry of readdirSync(dir, { recursive: true, withFileTypes: true })) {
    const path = join(entry.parentPath, entry.name);
    const name = relative(dir, path);
    if (/^(?:auth|models-store)\.json/u.test(name)) continue;
    files[name] = entry.isFile() ? readFileSync(path, "base64") : "";
  }
  return files;
}

/** Whether the process still runs. A zombie nobody has reaped yet does not. */
const alive = (pid) => {
  const { error, stdout } = spawnSync("ps", ["-o", "stat=", "-p", String(pid)], {
    encoding: "utf8",
  });
  if (error) throw error;
  return stdout.trim() !== "" && !stdout.trim().startsWith("Z");
};

test("a run prints only the answer, exits 0 and leaves nothing behind", async (t) => {
  const box = await sandbox(t);
  box.steps.push(
    callTool("run_command", { command: "echo made > made.txt", description: "Makes a file" }),
    reply("The file is ready."),
  );
  const before = snapshot(box.agentDir);
  const result = await run(t, box, MODEL, { task: "Make a file." });
  assert.equal(result.code, 0, result.stderr);
  assert.equal(result.stdout, "The file is ready.\n");
  assert.equal(result.stderr, "", "nothing to warn about");
  assert.equal(readFileSync(join(box.work, "made.txt"), "utf8"), "made\n");
  assert.match(JSON.stringify(box.requests[0].messages.at(-1)), /Make a file\./u);
  assert.equal(box.provider.headers[0].authorization, "Bearer run-secret");
  assert.deepEqual(snapshot(box.agentDir), before, "the profile is untouched");
  assert.deepEqual(readdirSync(box.temp), [], "the temporary state is removed");
});

test("--json prints the session, its messages and one final result", async (t) => {
  const box = await sandbox(t);
  box.steps.push(
    callTool("run_command", { command: "echo hi", description: "Says hi" }),
    reply("All done."),
  );
  const result = await run(t, box, [...MODEL, "--json"]);
  assert.equal(result.code, 0, result.stderr);
  const lines = jsonLines(result.stdout);
  assert.equal(lines[0].type, "session");
  assert.equal(lines[0].cwd, box.work);
  assert.deepEqual(
    lines.filter((line) => line.type === "message_end").map((line) => line.message.role),
    ["system", "user", "assistant", "toolResult", "assistant"],
  );
  assert.equal(lines.filter((line) => line.type === "aiden_result").length, 1);
  const { usage, ...last } = lines.at(-1);
  assert.deepEqual(last, {
    type: "aiden_result",
    status: "completed",
    exitCode: 0,
    text: "All done.",
  });
  assert.equal(usage.input, 20);
  assert.equal(usage.output, 8);
});

test("a run that does not finish its answer exits 1 and says why", async (t) => {
  const cases = [
    ["a provider error", [reject], /Rejected/u],
    ["a reply cut off at the output limit", [reply("Half an ans", "length")], /cut off/u],
    ["an empty answer", [reply("")], /no final answer/u],
  ];
  for (const [name, steps, reason] of cases)
    await t.test(name, async (t) => {
      const box = await sandbox(t);
      box.steps.push(...steps);
      const result = await run(t, box);
      assert.equal(result.code, 1);
      assert.equal(result.stdout, "", "an unfinished answer is never printed as the answer");
      assert.match(result.stderr, reason);
      assert.deepEqual(readdirSync(box.temp), []);

      box.steps.push(...steps);
      const last = jsonLines((await run(t, box, [...MODEL, "--json"])).stdout).at(-1);
      assert.equal(last.type, "aiden_result");
      assert.equal(last.status, "failed");
      assert.equal(last.exitCode, 1);
      assert.match(last.error, reason);
    });
});

test("an AGENTS.md too long to use whole is reported once", async (t) => {
  const box = await sandbox(t);
  writeFileSync(join(box.work, "AGENTS.md"), "Use tabs.\n".repeat(40_000));
  box.steps.push(callTool("list_dir", { path: "." }), reply("Done."));
  const result = await run(t, box);
  assert.equal(result.code, 0, result.stderr);
  assert.equal(result.stderr.match(/This workspace's AGENTS\.md is /gu)?.length, 1, result.stderr);
});

test("bad input is refused before any request", async (t) => {
  const box = await sandbox(t);
  const full = join(box.root, "full");
  mkdirSync(full);
  writeFileSync(join(full, "keep.txt"), "keep");
  const cases = [
    [["--model", "plain"], {}, /Usage: aiden run/u],
    [["--provider", "fake"], {}, /Usage: aiden run/u],
    [[...MODEL, "--provider", "fake"], {}, /Usage: aiden run/u],
    [[...MODEL, "--bogus"], {}, /Usage: aiden run/u],
    [[...MODEL, "fix it"], {}, /Usage: aiden run/u],
    [[...MODEL, "--command-timeout", "0"], {}, /--command-timeout/u],
    [[...MODEL, "--command-timeout", "ten"], {}, /--command-timeout/u],
    [[...MODEL, "--state-dir", full], {}, /new or empty folder/u],
    [MODEL, { task: " \n" }, /standard input/u],
    [["--provider", "fake", "--model", "missing"], {}, /fake\/missing/u],
    [["--provider", "nobody", "--model", "plain"], {}, /nobody\/plain/u],
    [[...MODEL, "--thinking", "high"], {}, /Supported: off\b/u],
    [
      ["--provider", "fake", "--model", "thinker", "--thinking", "minimal"],
      {},
      /Supported: off, low, medium, high/u,
    ],
  ];
  for (const [args, options, reason] of cases) {
    const result = await run(t, box, args, options);
    assert.equal(result.code, 1, args.join(" "));
    assert.equal(result.stdout, "", args.join(" "));
    assert.match(result.stderr, reason, args.join(" "));
  }
  assert.equal(box.requests.length, 0);
  assert.deepEqual(readdirSync(full), ["keep.txt"]);
  assert.deepEqual(readdirSync(box.temp), []);
});

test("--thinking reaches the provider, and --help needs no task", async (t) => {
  const box = await sandbox(t);
  const result = await run(t, box, ["--provider=fake", "--model=thinker", "--thinking=high"]);
  assert.equal(result.code, 0, result.stderr);
  assert.equal(box.requests[0].reasoning_effort, "high");

  const help = await run(t, box, ["--help"]);
  assert.equal(help.code, 0);
  assert.match(help.stdout, /^Usage: aiden run/u);
});

test("--command-timeout stops a long command and tells the model the limit", posix, async (t) => {
  const box = await sandbox(t);
  box.steps.push(
    callTool("run_command", { command: "sleep 30", description: "Waits" }),
    reply("It timed out."),
  );
  const result = await run(t, box, [...MODEL, "--command-timeout", "1"]);
  assert.equal(result.code, 0, result.stderr);
  const tool = box.requests[0].tools.find((entry) => entry.function.name === "run_command");
  assert.match(tool.function.description, /after 1 second\b/u);
  assert.match(JSON.stringify(box.requests[1].messages.at(-1)), /Command timed out/u);
});

test("--state-dir keeps the session journal", async (t) => {
  const box = await sandbox(t);
  const state = join(box.root, "logs", "state");
  const result = await run(t, box, [...MODEL, "--state-dir", state]);
  assert.equal(result.code, 0, result.stderr);
  const journals = join(state, "daemon-chats", "journals");
  const [journal] = readdirSync(journals).filter((name) => name.endsWith(".jsonl"));
  const entries = jsonLines(readFileSync(join(journals, journal), "utf8"));
  assert.equal(entries[0].type, "session");
  assert.equal(entries.at(-1).message.role, "assistant");
  assert.equal(statSync(state).mode & 0o077, process.platform === "win32" ? 0o066 : 0);
  assert.deepEqual(readdirSync(box.temp), []);
});

test("SIGTERM ends a run at any point with 143 and nothing left running", posix, async (t) => {
  await t.test("while it waits for the task", async (t) => {
    const box = await sandbox(t);
    const trace = join(box.root, "loads.txt");
    writeFileSync(trace, "");
    const { child, finished } = start(t, box, [...MODEL, "--json"], {
      task: null,
      env: { AIDEN_TEST_LOAD_TRACE: trace },
      node: traceLoads,
    });
    child.stdin.write("Half a task");
    // Loaded right after the run starts listening for signals, and before it reads its input.
    await until(() => /one-shot-\w+\.js/u.test(readFileSync(trace, "utf8")), "the run to load");
    child.kill("SIGTERM");
    const result = await finished;
    assert.deepEqual([result.code, result.signal], [143, null], result.stderr);
    assert.equal(jsonLines(result.stdout).at(-1).status, "cancelled", "it stopped in order");
    assert.equal(box.requests.length, 0);
    assert.deepEqual(readdirSync(box.temp), []);
  });
  await t.test("while the model streams", async (t) => {
    const box = await sandbox(t);
    box.steps.push(hangAfter("Thinking about"));
    const { child, finished } = start(t, box, [...MODEL, "--json"]);
    await box.provider.requestCount(1);
    child.kill("SIGTERM");
    const result = await finished;
    assert.deepEqual([result.code, result.signal], [143, null], result.stderr);
    const last = jsonLines(result.stdout).at(-1);
    assert.deepEqual([last.type, last.status, last.exitCode], ["aiden_result", "cancelled", 143]);
    assert.deepEqual(readdirSync(box.temp), []);
  });
  await t.test("while a command runs", async (t) => {
    const box = await sandbox(t);
    box.steps.push(
      callTool("run_command", {
        command: "sleep 60 & echo $! > pid; wait",
        description: "Waits a minute",
      }),
    );
    const { child, finished } = start(t, box);
    const pidFile = join(box.work, "pid");
    await until(() => existsSync(pidFile) && readFileSync(pidFile, "utf8").trim(), "the command");
    child.kill("SIGTERM");
    const result = await finished;
    assert.deepEqual([result.code, result.signal], [143, null], result.stderr);
    assert.equal(box.requests.length, 1, "nothing is asked of the model after the stop");
    assert.equal(alive(Number(readFileSync(pidFile, "utf8"))), false);
    assert.deepEqual(readdirSync(box.temp), []);
  });
});

test("SIGINT and SIGHUP exit with their own codes", posix, async (t) => {
  for (const [signal, code] of [
    ["SIGINT", 130],
    ["SIGHUP", 129],
  ]) {
    const box = await sandbox(t);
    box.steps.push(hangAfter("Working"));
    const { child, finished } = start(t, box);
    await box.provider.requestCount(1);
    child.kill(signal);
    assert.equal((await finished).code, code, signal);
    assert.deepEqual(readdirSync(box.temp), [], signal);
  }
});

test("a second signal exits at once and leaves nothing behind", posix, async (t) => {
  await t.test("while a command runs", async (t) => {
    const box = await sandbox(t);
    // The command ignores the polite stop, so the first signal has something to wait for.
    box.steps.push(
      callTool("run_command", {
        command: "trap '' TERM; echo $$ > pid; sleep 60",
        description: "Ignores the stop",
      }),
    );
    const { child, finished } = start(t, box, [...MODEL, "--json"]);
    const pidFile = join(box.work, "pid");
    await until(() => existsSync(pidFile) && readFileSync(pidFile, "utf8").trim(), "the command");
    const group = Number(readFileSync(pidFile, "utf8"));
    t.after(() => alive(group) && process.kill(-group, "SIGKILL"));
    child.kill("SIGTERM");
    await new Promise((resolveWait) => setTimeout(resolveWait, 100));
    child.kill("SIGTERM");
    const result = await finished;
    assert.equal(result.code, 143);
    const last = jsonLines(result.stdout).at(-1);
    assert.notEqual(last.type, "aiden_result", "the second signal does not wait for the command");
    await until(() => !alive(group), "the command to be killed", 5_000);
    assert.deepEqual(readdirSync(box.temp), []);
  });
  await t.test("while an approved hook runs", async (t) => {
    const box = await sandbox(t);
    await approveHooks(box, {
      PreToolUse: [
        {
          hooks: [
            {
              type: "command",
              command: "trap '' TERM; echo $$ > pid; sleep 60",
            },
          ],
        },
      ],
    });
    box.steps.push(
      callTool("run_command", { command: "echo hi", description: "Says hi" }),
      reply("Done."),
    );
    const { child, finished } = start(t, box, [...MODEL, "--json"]);
    const pidFile = join(box.work, "pid");
    await until(() => existsSync(pidFile) && readFileSync(pidFile, "utf8").trim(), "the hook");
    const group = Number(readFileSync(pidFile, "utf8"));
    t.after(() => alive(group) && process.kill(-group, "SIGKILL"));
    child.kill("SIGTERM");
    await new Promise((resolveWait) => setTimeout(resolveWait, 100));
    child.kill("SIGTERM");
    const result = await finished;
    assert.equal(result.code, 143);
    const last = jsonLines(result.stdout).at(-1);
    assert.notEqual(last.type, "aiden_result", "the second signal does not wait for the hook");
    await until(() => !alive(group), "the hook to be killed", 5_000);
    assert.deepEqual(readdirSync(box.temp), []);
  });
});

test("a server the task leaves in the background outlives the run", posix, async (t) => {
  const box = await sandbox(t);
  box.steps.push(
    callTool("run_command", {
      command: "sleep 60 > /dev/null 2>&1 & echo $! > pid",
      description: "Starts a server",
    }),
    reply("It is up."),
  );
  const result = await run(t, box);
  const pid = Number(readFileSync(join(box.work, "pid"), "utf8"));
  t.after(() => alive(pid) && process.kill(pid, "SIGKILL"));
  assert.equal(result.code, 0, result.stderr);
  assert.ok(alive(pid));
});

test("a signal while an MCP server connects still ends in order", posix, async (t) => {
  const box = await sandbox(t);
  let asked = false;
  const silent = createServer(() => {
    asked = true;
  });
  await new Promise((resolveListen) => silent.listen(0, "127.0.0.1", resolveListen));
  t.after(() => {
    silent.closeAllConnections();
    silent.close();
  });
  api.atomicJson(join(box.agentDir, "aiden-mcp.json"), [
    {
      id: "silent",
      name: "Silent",
      enabled: true,
      transport: "http",
      url: `http://127.0.0.1:${silent.address().port}/mcp`,
    },
  ]);
  const { child, finished } = start(t, box, [...MODEL, "--json"]);
  await until(() => asked, "the connection");
  child.kill("SIGTERM");
  const result = await finished;
  assert.equal(result.code, 143, result.stderr);
  const last = jsonLines(result.stdout).at(-1);
  assert.deepEqual([last?.type, last?.status], ["aiden_result", "cancelled"]);
  assert.equal(result.stderr, "", "a server the person stopped waiting for is not a problem");
  assert.equal(box.requests.length, 0);
});

test("a run leaves retired MCP servers in the profile's list", async (t) => {
  const box = await sandbox(t);
  const file = join(box.agentDir, "aiden-mcp.json");
  api.atomicJson(file, [
    { id: "old", name: "Old", enabled: true, transport: "sse", url: "https://old.example/sse" },
  ]);
  const before = readFileSync(file, "utf8");
  const result = await run(t, box);
  assert.equal(result.code, 0, result.stderr);
  assert.equal(readFileSync(file, "utf8"), before);
});

/** A finished answer that leaves the context over its compaction threshold. */
const nearlyFull = (text) => (response) => {
  response.write(chunk({ role: "assistant", content: text }));
  response.write(chunk({}, "stop"));
  response.write(
    usage.replace('"prompt_tokens":10', '"prompt_tokens":31000').replace(":14", ":31004"),
  );
  response.end("data: [DONE]\n\n");
};

test("a full context is summarized only when the run goes on", posix, async (t) => {
  const keepLittle = (box) =>
    api.atomicJson(join(box.agentDir, "settings.json"), { compaction: { keepRecentTokens: 1 } });
  await t.test("not after the final answer", async (t) => {
    const box = await sandbox(t);
    keepLittle(box);
    box.steps.push(callTool("list_dir", { path: "." }), nearlyFull("The answer."));
    const result = await run(t, box);
    assert.deepEqual([result.code, result.stdout], [0, "The answer.\n"], result.stderr);
    assert.equal(box.requests.length, 2);
  });
  await t.test("before a Stop hook's next request", async (t) => {
    const box = await sandbox(t);
    keepLittle(box);
    const again = JSON.stringify({ decision: "block", reason: "Check it once more." });
    const command = `[ -e asked ] || { touch asked; echo '${again}'; }`;
    await approveHooks(box, { Stop: [{ hooks: [{ type: "command", command }] }] });
    box.steps.push(
      callTool("list_dir", { path: "." }),
      nearlyFull("The answer."),
      reply("A summary."),
      reply("Checked."),
    );
    const result = await run(t, box);
    assert.deepEqual([result.code, result.stdout], [0, "Checked.\n"], result.stderr);
    assert.equal(box.requests.length, 4);
  });
});

test("a run offers no tools that draw for a person", async (t) => {
  const box = await sandbox(t);
  await run(t, box);
  const names = box.requests[0].tools.map((tool) => tool.function.name);
  assert.ok(names.includes("run_command"));
  assert.deepEqual(
    names.filter((name) => name.startsWith("render_")),
    [],
  );
});

test("--state-dir keeps a readable journal however the run was ended", posix, async (t) => {
  for (const signal of ["SIGTERM", "SIGKILL"]) {
    const box = await sandbox(t);
    const state = join(box.root, "state");
    box.steps.push(
      callTool("run_command", { command: "echo one", description: "Says one" }),
      hangAfter("Still going"),
    );
    const { child, finished } = start(t, box, [...MODEL, "--state-dir", state]);
    await box.provider.requestCount(2);
    child.kill(signal);
    await finished;
    const journals = join(state, "daemon-chats", "journals");
    const [journal] = readdirSync(journals).filter((name) => name.endsWith(".jsonl"));
    const roles = jsonLines(readFileSync(join(journals, journal), "utf8"))
      .filter((entry) => entry.type === "message")
      .map((entry) => entry.message.role);
    assert.ok(roles.includes("toolResult"), `${signal} kept ${roles.join(", ")}`);
  }
});

test(
  "a signal while the result is still being read ends the run as that signal",
  posix,
  async (t) => {
    for (const json of [false, true]) {
      const box = await sandbox(t);
      // More than the pipe holds, so the result waits for its reader.
      const answer = "word ".repeat(400_000);
      box.steps.push(reply(answer));
      const { child, finished } = start(t, box, json ? [...MODEL, "--json"] : MODEL);
      child.stdout.pause();
      await box.provider.requestCount(1);
      // The state goes once the turn is over, right before the result is written.
      await until(() => readdirSync(box.temp).length === 0, "the turn to end");
      child.kill("SIGTERM");
      await new Promise((resolveWait) => setTimeout(resolveWait, 100));
      child.stdout.resume();
      const result = await finished;
      assert.deepEqual([result.code, result.signal], [143, null], `${json ? "json" : "plain"}`);
      if (!json) continue;
      const last = jsonLines(result.stdout).at(-1);
      assert.deepEqual([last.type, last.status, last.exitCode], ["aiden_result", "cancelled", 143]);
    }
  },
);

test("a reader that closes early makes the run fail, not pass", posix, async (t) => {
  const box = await sandbox(t);
  box.steps.push(callTool("run_command", { command: "sleep 60", description: "Waits" }));
  const { child, finished } = start(t, box, [...MODEL, "--json"]);
  await new Promise((resolveData) => child.stdout.once("data", resolveData));
  child.stdout.destroy();
  const result = await finished;
  assert.equal(result.code, 1, result.stderr);
  assert.deepEqual(readdirSync(box.temp), []);
});

test("an answer nobody is there to read is a failure", posix, async (t) => {
  const box = await sandbox(t);
  const { child, finished } = start(t, box);
  child.stdout.destroy();
  const result = await finished;
  assert.equal(result.code, 1, result.stderr);
  assert.doesNotMatch(result.stderr, /Unhandled|EPIPE/u);
  assert.deepEqual(readdirSync(box.temp), []);
});

/** Approves the folder's own hooks, as the person would at a terminal. */
async function approveHooks(box, hooks) {
  mkdirSync(join(box.work, ".aiden"), { recursive: true });
  writeFileSync(join(box.work, ".aiden", "hooks.json"), JSON.stringify({ hooks }));
  await api.workspaceCommand(box.agentDir, ["add", box.work]);
  const listed = (await api.hooksAdminCommand(box.agentDir, ["list"])).hooks;
  assert.ok(listed.length > 0);
  for (const { id, digest } of listed)
    await api.hooksAdminCommand(box.agentDir, ["approve", id, digest], {
      isInteractive: () => true,
    });
}
const hookDecision = (event, output) => ({
  [event]: [
    {
      hooks: [
        {
          type: "command",
          command: `echo '${JSON.stringify(output)}'`,
        },
      ],
    },
  ],
});

test("the person's approved hooks still guard a run", posix, async (t) => {
  await t.test("a hook that asks is refused at once", async (t) => {
    const box = await sandbox(t);
    await approveHooks(
      box,
      hookDecision("PreToolUse", {
        hookSpecificOutput: {
          hookEventName: "PreToolUse",
          permissionDecision: "ask",
          permissionDecisionReason: "Needs a look.",
        },
      }),
    );
    box.steps.push(
      callTool("run_command", { command: "touch ran", description: "Makes a file" }),
      reply("I was refused."),
    );
    const before = snapshot(box.agentDir);
    const result = await run(t, box);
    assert.equal(result.code, 0, result.stderr);
    assert.match(
      JSON.stringify(box.requests[1].messages.at(-1)),
      /Needs a look\..*No one is here to approve/u,
    );
    assert.equal(existsSync(join(box.work, "ran")), false);
    assert.deepEqual(snapshot(box.agentDir), before, "the hook ran from a copy of the store");
  });
  await t.test("a hook that refuses the prompt fails the run", async (t) => {
    const box = await sandbox(t);
    await approveHooks(
      box,
      hookDecision("UserPromptSubmit", { decision: "block", reason: "Not this task." }),
    );
    const result = await run(t, box);
    assert.equal(result.code, 1);
    assert.match(result.stderr, /Not this task\./u);
    assert.equal(box.requests.length, 0);
  });
  // Every tool would be refused and the prompt's own hook skipped, so a reply would look like success.
  for (const [name, file] of [
    ["store", (box) => join(box.agentDir, "hooks", "hooks-trust.json")],
    ["project file", (box) => join(box.work, ".aiden", "hooks.json")],
  ])
    await t.test(`a hook ${name} that can't be used fails the run`, async (t) => {
      const box = await sandbox(t);
      await approveHooks(
        box,
        hookDecision("UserPromptSubmit", { decision: "block", reason: "Not this task." }),
      );
      writeFileSync(file(box), "{ not json");
      const result = await run(t, box);
      assert.equal(result.code, 1, result.stdout);
      assert.match(result.stderr, /hook/iu);
      assert.equal(box.requests.length, 0);
    });
});

test(
  "file tools can't change the profile's trust files from a folder above it",
  posix,
  async (t) => {
    const box = await sandbox(t);
    const path = "agent/subagent-agents-trust.json";
    box.steps.push(callTool("write_file", { path, content: "{}" }), reply("I was refused."));
    const result = await run(t, box, MODEL, { cwd: box.root });
    assert.equal(result.code, 0, result.stderr);
    assert.equal(existsSync(join(box.root, path)), false);
  },
);

test("a run neither reads nor writes memory", async (t) => {
  const box = await sandbox(t);
  const root = api.sharedMemoryRoot(box.agentDir);
  mkdirSync(root, { recursive: true });
  const store = new api.MemoryStore({ root: () => root });
  const scope = { kind: "workspace", id: api.workspaceScopeId(box.work) };
  await store.put({
    scope,
    text: "Prefers metric units",
    alwaysOn: true,
    provenance: {
      kind: "model_proposal",
      chatId: "earlier",
      turnId: "earlier",
      anchorMessageId: "earlier",
    },
  });
  await store.close();
  const before = snapshot(root);
  const result = await run(t, box);
  assert.equal(result.code, 0, result.stderr);
  assert.doesNotMatch(JSON.stringify(box.requests[0]), /metric units/u);
  assert.doesNotMatch(
    box.requests[0].tools.map((entry) => entry.function.name).join(" "),
    /memor|_fact\b/u,
  );
  assert.deepEqual(snapshot(root), before);
});

test("a run never loads the analytics client, with consent on file", async (t) => {
  const box = await sandbox(t);
  const consent = join(box.agentDir, "aiden-analytics.json");
  writeFileSync(
    consent,
    JSON.stringify({ enabled: true, installId: "3f0c7a52-5a0e-4b52-9d4b-0c8f2f6f1a11" }),
  );
  const before = readFileSync(consent, "utf8");
  const trace = join(box.root, "loads.txt");
  const result = await run(t, box, MODEL, {
    env: { AIDEN_TEST_LOAD_TRACE: trace, AIDEN_ANALYTICS_DEBUG: "1" },
    node: traceLoads,
  });
  assert.equal(result.code, 0, result.stderr);
  const chunks = join(pkgDir, "dist", "app", "chunks");
  const client = readdirSync(chunks).find((name) =>
    readFileSync(join(chunks, name), "utf8").includes("us.i.posthog.com"),
  );
  assert.ok(client);
  assert.equal(readFileSync(trace, "utf8").includes(client), false);
  assert.doesNotMatch(result.stderr, /analytics/u);
  assert.equal(readFileSync(consent, "utf8"), before);
});

test("runs work beside a server on the same profile and beside each other", posix, async (t) => {
  const box = await sandbox(t);
  const other = join(box.root, "other");
  mkdirSync(other);
  const server = (args) =>
    spawnSync(process.execPath, [cli, "serve", ...args], {
      env: box.env,
      encoding: "utf8",
      timeout: 60_000,
    });
  const started = server(["--daemon", "--no-remote"]);
  assert.equal(started.status, 0, started.stderr);
  try {
    const results = await Promise.all([run(t, box), run(t, box, MODEL, { cwd: other })]);
    for (const result of results) {
      assert.equal(result.code, 0, result.stderr);
      assert.equal(result.stdout, "Done\n");
    }
    assert.deepEqual(api.readJson(join(box.agentDir, "workspaces.json"), []), []);
    assert.deepEqual(
      readdirSync(join(box.agentDir, "daemon-chats"), { recursive: true }).filter((name) =>
        /\.jsonl$/u.test(name),
      ),
      [],
    );
  } finally {
    // Before the sandbox goes: a server whose folder is gone can no longer be found.
    const stopped = server(["stop"]);
    assert.equal(stopped.status, 0, stopped.stderr);
  }
});
