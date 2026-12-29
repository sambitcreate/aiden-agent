import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import fs, {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import { tmpdir } from "node:os";
import path from "node:path";
import process from "node:process";
import { fileURLToPath, pathToFileURL } from "node:url";
import test from "node:test";
import { createServer } from "node:http";
import { gzipSync } from "node:zlib";
import { once } from "node:events";

const pkgDir = path.dirname(fileURLToPath(import.meta.url)) + "/..";
const cli = path.join(pkgDir, "dist", "app", "cli.js");

function runCli(args, options = {}) {
  return spawnSync(process.execPath, [cli, ...args], {
    encoding: "utf-8",
    timeout: 60_000,
    ...options,
  });
}

test("--version reports the Aiden CLI version", () => {
  const outer = JSON.parse(readFileSync(path.join(pkgDir, "package.json"), "utf-8"));
  const result = runCli(["--version"]);
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.stdout.trim(), outer.version);
});

test("--version answers before the runtime loads", () => {
  const result = runCli(["--version"]);
  assert.equal(result.status, 0, result.stderr);
  assert.equal(
    result.stderr,
    "",
    "the static answer must not load node:sqlite or anything that warns",
  );
});

test("an Aiden command whose reader has already closed exits quietly", async () => {
  const agentDir = mkdtempSync(path.join(tmpdir(), "aiden-cli-epipe-"));
  try {
    const child = spawn(process.execPath, [cli, "help"], {
      env: { ...process.env, AIDEN_CODING_AGENT_DIR: agentDir, PI_OFFLINE: "1" },
      stdio: ["ignore", "pipe", "pipe"],
    });
    // Like `aiden help | true`: the reader is gone before the command writes.
    child.stdout.destroy();
    let stderr = "";
    child.stderr.on("data", (chunk) => {
      stderr += chunk;
    });
    const code = await new Promise((resolve) => child.once("exit", resolve));
    assert.equal(code, 0, stderr);
    assert.doesNotMatch(stderr, /EPIPE|Unhandled 'error' event/u);
  } finally {
    rmSync(agentDir, { recursive: true, force: true });
  }
});

test(
  "a deleted current folder gets one plain line instead of a crash",
  { skip: process.platform === "win32" },
  () => {
    const parent = mkdtempSync(path.join(tmpdir(), "aiden-deleted-cwd-"));
    const doomed = path.join(parent, "gone");
    mkdirSync(doomed);
    try {
      // The shell enters the folder, removes it, then starts the CLI there.
      const result = spawnSync(
        "/bin/sh",
        [
          "-c",
          'cd "$1" && rmdir "$1" && exec "$2" "$3" mcp list',
          "sh",
          doomed,
          process.execPath,
          cli,
        ],
        {
          encoding: "utf-8",
          timeout: 60_000,
          env: { ...process.env, AIDEN_CODING_AGENT_DIR: path.join(parent, "agent") },
        },
      );
      assert.equal(result.status, 1, result.stderr || result.stdout);
      assert.equal(
        result.stderr.trim(),
        "aiden: The current folder no longer exists. Change to an existing folder and try again.",
      );
      assert.doesNotMatch(result.stderr, /uv_cwd|at .*\.js:\d+/);
    } finally {
      rmSync(parent, { recursive: true, force: true });
    }
  },
);

test("aiden help lists the Aiden commands", () => {
  const result = runCli(["help"]);
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /^Aiden commands:/);
  assert.match(result.stdout, /^ {2}workspace /m);
});

test("every command aiden help lists is accepted, and every accepted command is listed", async () => {
  const result = runCli(["help"]);
  assert.equal(result.status, 0, result.stderr);
  const listed = new Set(
    [...result.stdout.matchAll(/^ {2}([a-z][a-z-]*)/gm)].map((match) => match[1]),
  );
  const { CLI_COMMANDS } = await import(
    pathToFileURL(path.join(pkgDir, "dist", "parity-test-api.js")).href
  );
  assert.deepEqual([...listed].sort(), [...CLI_COMMANDS].sort());
});

test("the SQLite experimental warning is filtered and other warnings are not", () => {
  const filter = pathToFileURL(path.join(pkgDir, "src", "sqlite-warning.ts")).href;
  const script = [
    `import { suppressSqliteExperimentalWarning } from ${JSON.stringify(filter)};`,
    "suppressSqliteExperimentalWarning();",
    "await import('node:sqlite');",
    "process.emitWarning('Probe feature is experimental', 'ExperimentalWarning');",
    "process.emitWarning('SQLite probe without a type');",
  ].join("\n");
  const result = spawnSync(
    process.execPath,
    ["--experimental-strip-types", "--input-type=module", "-e", script],
    {
      encoding: "utf-8",
      timeout: 60_000,
    },
  );
  assert.equal(result.status, 0, result.stderr);
  assert.doesNotMatch(result.stderr, /SQLite is an experimental feature/);
  assert.match(result.stderr, /ExperimentalWarning: Probe feature is experimental/);
  assert.match(result.stderr, /Warning: SQLite probe without a type/);
});

test("bare aiden and --help print the command list, serve first", () => {
  for (const args of [[], ["--help"], ["-h"]]) {
    const result = runCli(args);
    assert.equal(result.status, 0, `${args.join(" ")}: ${result.stderr}`);
    assert.equal(result.stderr, "", args.join(" "));
    const commands = result.stdout
      .split("\n")
      .filter((line) => /^ {2}\S/.test(line))
      .map((line) => line.trim().split(/\s/)[0]);
    assert.equal(commands[0], "serve", args.join(" "));
    assert.ok(commands.includes("remote") && commands.includes("auth"), result.stdout);
    for (const removed of ["theme", "reset"])
      assert.ok(!commands.includes(removed), `${removed} must not be listed`);
  }
});

test("modes and flags of the removed interactive CLI exit non-zero with one line", () => {
  const agentDir = mkdtempSync(path.join(tmpdir(), "aiden-cli-agent-"));
  try {
    for (const args of [
      ["-p", "hi"],
      ["--mode", "rpc"],
      ["--mode", "json", "hi"],
      ["--list-models"],
      ["--tui-mode", "fullscreen"],
      ["--theme", "dark"],
      ["fix the failing test"],
      ["theme", "import"],
      ["reset"],
    ]) {
      const result = runCli(args, {
        env: { ...process.env, AIDEN_CODING_AGENT_DIR: agentDir, PI_OFFLINE: "1" },
        input: "",
      });
      assert.notEqual(result.status, 0, args.join(" "));
      assert.equal(result.stdout, "", args.join(" "));
      assert.equal(
        result.stderr,
        "aiden: the interactive CLI was removed; run `aiden serve` or `aiden help`.\n",
        args.join(" "),
      );
    }
  } finally {
    rmSync(agentDir, { recursive: true, force: true });
  }
});

test("an unknown word gets an unknown-command line, with a suggestion for a near miss", () => {
  const agentDir = mkdtempSync(path.join(tmpdir(), "aiden-cli-agent-"));
  try {
    const env = { ...process.env, AIDEN_CODING_AGENT_DIR: agentDir, PI_OFFLINE: "1" };
    const typo = runCli(["bot", "list"], { env, input: "" });
    assert.equal(typo.status, 1);
    assert.equal(typo.stdout, "");
    assert.equal(
      typo.stderr,
      'aiden: unknown command "bot". Did you mean `aiden bots`? Run `aiden help`.\n',
    );
    const unrelated = runCli(["frobnicate"], { env, input: "" });
    assert.equal(unrelated.status, 1);
    assert.equal(unrelated.stderr, 'aiden: unknown command "frobnicate". Run `aiden help`.\n');
    // Escape sequences (screen clear, OSC 52 clipboard write), bidi overrides and zero-width characters come back as visible escapes, never raw.
    const hostile = runCli(["bad\u001b[2J\u001b]52;c;aGk=\u0007\u202eevil\u200bzw\u2060j"], {
      env,
      input: "",
    });
    assert.equal(hostile.status, 1);
    assert.equal(
      hostile.stderr,
      'aiden: unknown command "bad\\u{1b}[2J\\u{1b}]52;c;aGk=\\u{7}\\u{202e}evil\\u{200b}zw\\u{2060}j". Run `aiden help`.\n',
    );
    // An OS-sized argument is echoed only in part.
    const huge = runCli(["x".repeat(100_000)], { env, input: "" });
    assert.equal(huge.status, 1);
    assert.equal(huge.stderr, `aiden: unknown command "${"x".repeat(64)}…". Run \`aiden help\`.\n`);
    for (const args of [["--frobnicate"], ["selfcheck"], ["chat"]]) {
      const removed = runCli(args, { env, input: "" });
      assert.equal(removed.status, 1, args.join(" "));
      assert.equal(
        removed.stderr,
        "aiden: the interactive CLI was removed; run `aiden serve` or `aiden help`.\n",
        args.join(" "),
      );
    }
  } finally {
    rmSync(agentDir, { recursive: true, force: true });
  }
});

test("an unknown command leaves a pending MCP migration alone; a real command runs it", () => {
  const agentDir = mkdtempSync(path.join(tmpdir(), "aiden-cli-agent-"));
  try {
    const env = { ...process.env, AIDEN_CODING_AGENT_DIR: agentDir, PI_OFFLINE: "1" };
    const legacy = JSON.stringify([
      {
        id: "old",
        name: "Existing server",
        enabled: false,
        transport: "stdio",
        command: "example",
      },
    ]);
    writeFileSync(path.join(agentDir, "mcp.json"), legacy);
    assert.equal(runCli(["bot"], { env, input: "" }).status, 1);
    assert.equal(readFileSync(path.join(agentDir, "mcp.json"), "utf8"), legacy);
    assert.equal(existsSync(path.join(agentDir, "aiden-mcp.json")), false);
    const list = runCli(["mcp", "list"], { env, input: "" });
    assert.equal(list.status, 0, list.stderr);
    assert.equal(existsSync(path.join(agentDir, "mcp.json")), false);
    assert.equal(existsSync(path.join(agentDir, "aiden-mcp.json")), true);
  } finally {
    rmSync(agentDir, { recursive: true, force: true });
  }
});

test("serve --help prints the serve usage and exits 0", () => {
  const agentDir = mkdtempSync(path.join(tmpdir(), "aiden-cli-agent-"));
  try {
    for (const flag of ["--help", "-h"]) {
      const result = runCli(["serve", flag], {
        env: { ...process.env, AIDEN_CODING_AGENT_DIR: agentDir, PI_OFFLINE: "1" },
        input: "",
      });
      assert.equal(result.status, 0, result.stderr);
      assert.match(result.stdout, /^Usage: aiden serve /);
    }
  } finally {
    rmSync(agentDir, { recursive: true, force: true });
  }
});

test("aiden app shows and accepts no appearance topic", () => {
  const agentDir = mkdtempSync(path.join(tmpdir(), "aiden-cli-app-"));
  try {
    const env = { ...process.env, AIDEN_CODING_AGENT_DIR: agentDir, PI_OFFLINE: "1" };
    const status = runCli(["app", "status"], { env });
    assert.equal(status.status, 0, status.stderr);
    const ids = JSON.parse(status.stdout).flatMap((topic) => topic.rows.map((row) => row.id));
    assert.ok(ids.includes("memory.enabled"), ids.join(", "));
    assert.ok(!ids.some((id) => id.startsWith("appearance.")), ids.join(", "));
    const appearance = runCli(["app", "get", "appearance"], { env });
    assert.equal(appearance.status, 1);
    assert.match(appearance.stderr, /^Usage: aiden app /);
  } finally {
    rmSync(agentDir, { recursive: true, force: true });
  }
});

test("AIDEN_CODING_AGENT_DIR isolates state (rebranded env override)", () => {
  const agentDir = mkdtempSync(path.join(tmpdir(), "aiden-cli-agent-"));
  try {
    const result = runCli(["provider", "list"], {
      env: { ...process.env, AIDEN_CODING_AGENT_DIR: agentDir, PI_OFFLINE: "1" },
    });
    assert.equal(result.status, 0, result.stderr);
    assert.doesNotMatch(result.stderr, /SQLite is an experimental feature/);
    // The agent dir being populated proves the rebranded env var redirected
    // state away from ~/.pi and ~/.aiden.
    assert.ok(existsSync(path.join(agentDir, "auth.json")), "auth.json must land in the agent dir");
    assert.ok(
      existsSync(path.join(agentDir, "models-store.json")),
      "models-store.json must land in the agent dir",
    );
  } finally {
    rmSync(agentDir, { recursive: true, force: true });
  }
});

test("aiden help names Aiden's MCP commands and no native pi-mcp routing", () => {
  const result = runCli(["help"]);
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /^ {2}mcp list\|presets\|add\|preset\|login\|logout\|remove /m);
  assert.doesNotMatch(result.stdout, /pi-mcp/);
});

test(
  "foreground serve drains and removes its socket when its terminal hangs up",
  { skip: process.platform === "win32" },
  async () => {
    const home = mkdtempSync(path.join(tmpdir(), "aiden-cli-hup-"));
    const agentDir = path.join(home, "agent");
    const child = spawn(process.execPath, [cli, "serve"], {
      env: { ...process.env, AIDEN_CODING_AGENT_DIR: agentDir, HOME: home, PI_OFFLINE: "1" },
      stdio: ["ignore", "ignore", "pipe"],
    });
    try {
      let stderr = "";
      child.stderr.on("data", (chunk) => {
        stderr += chunk;
      });
      const exited = new Promise((resolve) =>
        child.once("exit", (code, signal) => resolve({ code, signal })),
      );
      const deadline = Date.now() + 30_000;
      while (!/listening at (.+)\n/u.test(stderr) && Date.now() < deadline)
        await new Promise((resolve) => setTimeout(resolve, 50));
      const socket = /listening at (.+)\n/u.exec(stderr)?.[1];
      assert.ok(socket && existsSync(socket), stderr);
      // A foreground serve shares its shell job's process group, so it never claims one to force-kill.
      assert.equal(
        JSON.parse(readFileSync(path.join(agentDir, "serve.lock", "owner.json"), "utf8")).detached,
        undefined,
      );
      child.kill("SIGHUP");
      assert.deepEqual(await exited, { code: 0, signal: null }, stderr);
      assert.equal(
        existsSync(socket),
        false,
        "a hung-up daemon must still remove its control socket",
      );
    } finally {
      child.kill("SIGKILL");
      rmSync(home, { recursive: true, force: true });
    }
  },
);

test(
  "a background daemon records that it leads its own process group and stops on request",
  { skip: process.platform === "win32" },
  async () => {
    const home = mkdtempSync(path.join(tmpdir(), "aiden-cli-daemon-"));
    const agentDir = path.join(home, "agent");
    const options = {
      env: { ...process.env, AIDEN_CODING_AGENT_DIR: agentDir, HOME: home, PI_OFFLINE: "1" },
    };
    try {
      const started = runCli(["serve", "--daemon"], options);
      assert.equal(started.status, 0, started.stderr);
      const owner = JSON.parse(
        readFileSync(path.join(agentDir, "serve.lock", "owner.json"), "utf8"),
      );
      assert.equal(owner.detached, true);
      const stopped = runCli(["serve", "stop"], options);
      assert.equal(stopped.status, 0, stopped.stderr);
      assert.equal(existsSync(path.join(agentDir, "serve.lock")), false);
    } finally {
      runCli(["serve", "stop"], options);
      rmSync(home, { recursive: true, force: true });
    }
  },
);

test("a malformed or unreadable native mcp.json never blocks the CLI", () => {
  const agentDir = mkdtempSync(path.join(tmpdir(), "aiden-cli-mcp-"));
  try {
    const legacy = path.join(agentDir, "mcp.json");
    const options = { env: { ...process.env, AIDEN_CODING_AGENT_DIR: agentDir, PI_OFFLINE: "1" } };
    writeFileSync(legacy, "{ not json");
    const malformed = runCli(["mcp", "list"], options);
    assert.equal(malformed.status, 0, malformed.stderr);
    assert.deepEqual(JSON.parse(malformed.stdout), []);
    assert.match(malformed.stderr, /skipped MCP migration; .* is not valid JSON/);
    assert.equal(readFileSync(legacy, "utf8"), "{ not json");
    if (process.getuid?.() !== 0) {
      writeFileSync(
        legacy,
        JSON.stringify([
          { id: "old", name: "Old", enabled: false, transport: "stdio", command: "example" },
        ]),
      );
      chmodSync(legacy, 0o000);
      const unreadable = runCli(["mcp", "list"], options);
      chmodSync(legacy, 0o600);
      assert.equal(unreadable.status, 0, unreadable.stderr);
      assert.match(unreadable.stderr, /skipped MCP migration; .* is unreadable \(EACCES\)/);
    }
  } finally {
    rmSync(agentDir, { recursive: true, force: true });
  }
});

test("bundled ChatGPT OAuth module loads and rejects missing installation identity before networking", async () => {
  const module = await import(
    pathToFileURL(path.resolve(pkgDir, "dist/app/chunks/openai-chatgpt.js")).href
  );
  await assert.rejects(
    module.openaiChatGPTOAuth.login({
      signal: new AbortController().signal,
      prompt: async () => {
        throw new Error("Unexpected prompt before identity validation");
      },
      notify: () => {
        throw new Error("Unexpected network login before identity validation");
      },
    }),
    /requires a device ID/,
  );
});

test("built CLI transport rejects excessive encodings and remains usable", async (t) => {
  const agentDir = mkdtempSync(path.join(tmpdir(), "aiden-cli-http-security-"));
  t.after(() => rmSync(agentDir, { recursive: true, force: true }));
  const requests = [];
  const server = createServer((request, response) => {
    requests.push(request.url);
    if (request.url === "/excessive") {
      response.writeHead(200, {
        "content-encoding": "gzip, gzip, gzip, gzip, gzip, gzip",
        "content-length": "1",
      });
      response.end();
    } else {
      response.writeHead(200, { "content-encoding": "gzip", "content-type": "text/plain" });
      response.end(gzipSync("transport remains usable"));
    }
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  const endpoint = `http://127.0.0.1:${server.address().port}`;
  const resultFile = path.join(agentDir, "transport-result.json");
  // The serve-only CLI has no extension or RPC entry to run code in, so the
  // probe is preloaded into the CLI process and fetches when the command
  // exits, after the bundled runtime has loaded and could have replaced the
  // global fetch or dispatcher.
  const probe = path.join(agentDir, "transport-probe.mjs");
  writeFileSync(
    probe,
    `import { writeFileSync } from "node:fs";
const exit = process.exit.bind(process);
let probing = false;
process.exit = (code) => {
  if (probing) return;
  probing = true;
  (async () => {
    let refused = false;
    try { await fetch(${JSON.stringify(endpoint + "/excessive")}); } catch { refused = true; }
    const text = await (await fetch(${JSON.stringify(endpoint + "/healthy")})).text();
    writeFileSync(${JSON.stringify(resultFile)}, JSON.stringify({ refused, text }));
  })().finally(() => exit(code));
};`,
  );
  const child = spawn(
    process.execPath,
    ["--import", pathToFileURL(probe).href, cli, "app", "status"],
    {
      env: {
        ...process.env,
        AIDEN_CODING_AGENT_DIR: agentDir,
        PI_OFFLINE: "1",
        HTTP_PROXY: "",
        HTTPS_PROXY: "",
        ALL_PROXY: "",
        NO_PROXY: "*",
      },
      stdio: ["ignore", "pipe", "pipe"],
    },
  );
  t.after(() => {
    if (child.exitCode === null) child.kill("SIGKILL");
  });
  let stdout = "";
  let stderr = "";
  child.stdout.on("data", (chunk) => {
    stdout += chunk;
  });
  child.stderr.on("data", (chunk) => {
    stderr += chunk;
  });
  const [code] = await once(child, "close");
  assert.equal(code, 0, stderr);
  assert.ok(Array.isArray(JSON.parse(stdout)), stdout);
  assert.deepEqual(JSON.parse(readFileSync(resultFile, "utf8")), {
    refused: true,
    text: "transport remains usable",
  });
  assert.deepEqual(requests, ["/excessive", "/healthy"]);
});

test("cold credential store coalesces concurrent provider reads into one initialization", async (t) => {
  const agentDir = mkdtempSync(path.join(tmpdir(), "aiden-cli-cold-creds-"));
  t.after(() => rmSync(agentDir, { recursive: true, force: true }));
  const api = await import(pathToFileURL(path.join(pkgDir, "dist", "parity-test-api.js")).href);
  const authFile = path.join(agentDir, "auth.json");
  const ownerFile = `${authFile}.writer.lock/owner.json`;
  let writerLeaseCount = 0;
  const originalRenameSync = fs.renameSync;
  t.mock.method(fs, "renameSync", (source, target) => {
    if (String(target) === ownerFile) writerLeaseCount += 1;
    return originalRenameSync(source, target);
  });
  syncBuiltinESMExports();
  t.after(() => {
    t.mock.restoreAll();
    syncBuiltinESMExports();
  });

  const store = api.createCliProviderCredentials(authFile);
  const results = await Promise.all(
    Array.from({ length: 43 }, (_, index) => store.read(`provider-${index}`)),
  );
  assert.equal(results.length, 43);
  assert.ok(results.every((entry) => entry === undefined));
  assert.deepEqual(JSON.parse(readFileSync(authFile, "utf8")), { version: 1, entries: {} });
  // Coalescing 43 concurrent reads acquires the writer lease exactly once (avoiding the 43x flock + fsyncSync herd).
  assert.equal(writerLeaseCount, 1);

  // Subsequent reads on the migrated v1 store acquire zero writer leases.
  await Promise.all(Array.from({ length: 10 }, (_, index) => store.read(`provider-${index}`)));
  assert.equal(writerLeaseCount, 1);
});
