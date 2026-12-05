import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import {
  assertScheduledScriptBinding,
  bindScheduledScript,
  listScheduledScripts,
  resolveScheduledScript,
  runBoundScheduledScript,
  runScheduledScript,
} from "./schedule-script.js";

async function fixture() {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-schedule-"));
  const workspace = path.join(root, "workspace");
  const home = path.join(root, "home");
  await Promise.all([
    fs.mkdir(path.join(workspace, ".aiden", "scripts"), { recursive: true }),
    fs.mkdir(path.join(home, ".aiden", "scripts"), { recursive: true }),
  ]);
  return {
    root,
    workspace,
    home,
    async cleanup() {
      await fs.rm(root, { recursive: true, force: true });
    },
  };
}

test("approved global selection survives a later workspace basename shadow", async () => {
  const files = await fixture();
  try {
    const selected = path.join(files.home, ".aiden/scripts/report.sh");
    await fs.writeFile(selected, "printf global");
    const binding = await bindScheduledScript({
      script: "report.sh",
      workspaceRoot: files.workspace,
      homeDirectory: files.home,
    });
    assert.equal(binding.location, "global");
    await fs.writeFile(path.join(files.workspace, ".aiden/scripts/report.sh"), "printf shadow");
    const result = await runBoundScheduledScript(binding, { cwd: files.workspace });
    assert.equal(result.stdout, "global");
    assert.equal(result.exitCode, 0);
  } finally {
    await files.cleanup();
  }
});

test("same-file edits take effect but atomic replacement and retargeted symlinks require review", async () => {
  const files = await fixture();
  try {
    const selected = path.join(files.workspace, ".aiden/scripts/report.sh");
    await fs.writeFile(selected, "printf original");
    const binding = await bindScheduledScript({
      script: "report.sh",
      workspaceRoot: files.workspace,
      homeDirectory: files.home,
    });
    await fs.writeFile(selected, "printf edited");
    assert.equal(
      (await runBoundScheduledScript(binding, { cwd: files.workspace })).stdout,
      "edited",
    );
    await fs.rename(selected, `${selected}.old`);
    await fs.writeFile(selected, "printf replaced");
    await assert.rejects(runBoundScheduledScript(binding, { cwd: files.workspace }), /review/i);
    await fs.rm(selected);
    await fs.symlink(`${selected}.old`, selected);
    await assert.rejects(runBoundScheduledScript(binding, { cwd: files.workspace }), /review/i);
  } finally {
    await files.cleanup();
  }
});

test("the opened entry snapshot closes the validation-to-interpreter reopen race", async () => {
  const files = await fixture();
  try {
    const selected = path.join(files.workspace, ".aiden/scripts/report.sh");
    const outside = path.join(files.root, "outside.sh");
    const marker = path.join(files.root, "unapproved-effect");
    await fs.writeFile(selected, "printf approved");
    await fs.writeFile(outside, `touch '${marker}'; printf unapproved`);
    const binding = await bindScheduledScript({
      script: "report.sh",
      workspaceRoot: files.workspace,
      homeDirectory: files.home,
    });
    const result = await runBoundScheduledScript(binding, { cwd: files.workspace }, async () => {
      await fs.rename(selected, `${selected}.old`);
      await fs.symlink(outside, selected);
    });
    assert.equal(result.stdout, "approved");
    assert.equal(result.exitCode, 0);
    await assert.rejects(fs.access(marker), { code: "ENOENT" });
  } finally {
    await files.cleanup();
  }
});

test("script root, workspace reincarnation, and script/workspace mismatches fail closed", async () => {
  const files = await fixture();
  try {
    const root = path.join(files.workspace, ".aiden/scripts");
    const selected = path.join(root, "report.sh");
    await fs.writeFile(selected, "printf original");
    const binding = await bindScheduledScript({
      script: "report.sh",
      workspaceRoot: files.workspace,
      homeDirectory: files.home,
    });
    await assert.rejects(assertScheduledScriptBinding(binding, null, "report.sh"), /review/i);
    await assert.rejects(
      assertScheduledScriptBinding(binding, files.workspace, "other.sh"),
      /review/i,
    );
    await fs.rename(root, `${root}.old`);
    await fs.mkdir(root);
    await fs.link(path.join(`${root}.old`, "report.sh"), selected);
    await assert.rejects(runBoundScheduledScript(binding, { cwd: files.workspace }), /review/i);
    await assert.rejects(runBoundScheduledScript(undefined, { cwd: files.workspace }), /review/i);
  } finally {
    await files.cleanup();
  }
});

for (const [extension, source, dependencyName, dependency] of [
  ["sh", 'source "$(dirname "$0")/helper.sh"; printf "$value"', "helper.sh", "value=relative-bash"],
  ["py", 'import helper\nprint(helper.value, end="")', "helper.py", 'value="relative-python"'],
  [
    "cjs",
    'process.stdout.write(require("./helper.cjs"))',
    "helper.cjs",
    'module.exports="relative-cjs"',
  ],
  [
    "mjs",
    'import value from "../helper.mjs"; process.stdout.write(value)',
    "../helper.mjs",
    'export default "relative-esm"',
  ],
] as const) {
  test(`private entry handoff preserves ordinary ${extension} relative imports`, async () => {
    const files = await fixture();
    try {
      const root = path.join(files.workspace, ".aiden/scripts");
      await fs.writeFile(path.join(root, `report.${extension}`), source);
      await fs.writeFile(path.join(root, dependencyName), dependency);
      const binding = await bindScheduledScript({
        script: `report.${extension}`,
        workspaceRoot: files.workspace,
        homeDirectory: files.home,
      });
      const result = await runBoundScheduledScript(binding, { cwd: files.workspace });
      assert.equal(result.exitCode, 0, result.stderr);
      assert.match(result.stdout, /^relative-(bash|python|cjs|esm)$/);
    } finally {
      await files.cleanup();
    }
  });
}

test("private entry copies are removed after success and rejected interpreter execution", async () => {
  const files = await fixture();
  try {
    const selected = path.join(files.workspace, ".aiden/scripts/name.cjs");
    await fs.writeFile(selected, "process.stdout.write(__filename)");
    const binding = await bindScheduledScript({
      script: "name.cjs",
      workspaceRoot: files.workspace,
      homeDirectory: files.home,
    });
    const result = await runBoundScheduledScript(binding, { cwd: files.workspace });
    assert.equal(result.exitCode, 0, result.stderr);
    assert.notEqual(result.stdout, binding.file.path);
    await assert.rejects(fs.access(result.stdout), { code: "ENOENT" });
    await fs.writeFile(selected, "process.exit(7)");
    assert.equal((await runBoundScheduledScript(binding, { cwd: files.workspace })).exitCode, 7);
  } finally {
    await files.cleanup();
  }
});

test("entry size limits fail before starting a child and listing filters invalid names", async () => {
  const files = await fixture();
  try {
    const root = path.join(files.workspace, ".aiden/scripts");
    await fs.writeFile(path.join(root, "large.sh"), "#".repeat(2 * 1024 * 1024 + 1));
    await fs.writeFile(path.join(root, ".hidden.sh"), "printf hidden");
    await fs.writeFile(path.join(root, "secret.pem"), "pem");
    await fs.writeFile(path.join(root, " padded.sh"), "printf padded");
    assert.deepEqual(
      await listScheduledScripts({ workspaceRoot: files.workspace, homeDirectory: files.home }),
      ["large.sh"],
    );
    const binding = await bindScheduledScript({
      script: "large.sh",
      workspaceRoot: files.workspace,
      homeDirectory: files.home,
    });
    await assert.rejects(
      runBoundScheduledScript(binding, { cwd: files.workspace }),
      /at most 2 MB/,
    );
  } finally {
    await files.cleanup();
  }
});

test("workspace scripts win over global scripts and traversal is rejected", async () => {
  const files = await fixture();
  try {
    const workspaceScript = path.join(files.workspace, ".aiden", "scripts", "report.sh");
    const globalScript = path.join(files.home, ".aiden", "scripts", "report.sh");
    await Promise.all([
      fs.writeFile(workspaceScript, "#!/bin/bash\nprintf workspace", "utf-8"),
      fs.writeFile(globalScript, "#!/bin/bash\nprintf global", "utf-8"),
    ]);
    const resolved = await resolveScheduledScript({
      script: "report.sh",
      workspaceRoot: files.workspace,
      homeDirectory: files.home,
    });
    assert.equal(resolved, await fs.realpath(workspaceScript));
    await assert.rejects(
      resolveScheduledScript({
        script: "../report.sh",
        workspaceRoot: files.workspace,
        homeDirectory: files.home,
      }),
      /single file name/iu,
    );
  } finally {
    await files.cleanup();
  }
});

test("script resolution rejects a symlink that escapes an allowed root", async () => {
  const files = await fixture();
  try {
    const outside = path.join(files.root, "outside.sh");
    const link = path.join(files.workspace, ".aiden", "scripts", "linked.sh");
    await fs.writeFile(outside, "#!/bin/bash\nprintf outside", "utf-8");
    await fs.symlink(outside, link);
    await assert.rejects(
      resolveScheduledScript({
        script: "linked.sh",
        workspaceRoot: files.workspace,
        homeDirectory: files.home,
      }),
      /resolves outside/iu,
    );
  } finally {
    await files.cleanup();
  }
});

test("script runner maps stdout, nonzero exit, timeout, output bounds, and cancellation", async () => {
  const files = await fixture();
  try {
    const ok = path.join(files.root, "ok.sh");
    const fail = path.join(files.root, "fail.sh");
    const slow = path.join(files.root, "slow.sh");
    const noisy = path.join(files.root, "noisy.sh");
    await Promise.all([
      fs.writeFile(ok, "#!/bin/bash\nprintf 'hello'", { mode: 0o755 }),
      fs.writeFile(fail, "#!/bin/bash\nprintf 'bad' >&2\nexit 7", { mode: 0o755 }),
      fs.writeFile(slow, "#!/bin/bash\nsleep 2", { mode: 0o755 }),
      fs.writeFile(noisy, "#!/bin/bash\nprintf '1234567890'", { mode: 0o755 }),
    ]);
    const success = await runScheduledScript(ok, { cwd: files.root });
    assert.equal(success.stdout, "hello");
    assert.equal(success.exitCode, 0);
    assert.equal(success.backgroundStopped, false);
    const failure = await runScheduledScript(fail, { cwd: files.root });
    assert.equal(failure.exitCode, 7);
    assert.equal(failure.stderr, "bad");
    const timeout = await runScheduledScript(slow, { cwd: files.root, timeoutMs: 25 });
    assert.equal(timeout.timedOut, true);
    const bounded = await runScheduledScript(noisy, { cwd: files.root, outputLimit: 5 });
    assert.equal(bounded.outputLimitExceeded, true);
    assert.equal(bounded.stdout, "12345");
    const abort = new AbortController();
    const cancelled = runScheduledScript(slow, {
      cwd: files.root,
      timeoutMs: 5_000,
      signal: abort.signal,
    });
    setTimeout(() => abort.abort(), 25);
    assert.equal((await cancelled).aborted, true);
  } finally {
    await files.cleanup();
  }
});

test("cancellation kills descendants even after the script leader exits", async () => {
  if (process.platform === "win32") return;
  const files = await fixture();
  try {
    const detached = path.join(files.root, "detached.sh");
    await fs.writeFile(detached, "#!/bin/bash\nsleep 30 &\nexit 0", { mode: 0o755 });
    const abort = new AbortController();
    const startedAt = Date.now();
    const result = runScheduledScript(detached, {
      cwd: files.root,
      timeoutMs: 35_000,
      signal: abort.signal,
    });
    setTimeout(() => abort.abort(), 50);
    assert.equal((await result).aborted, true);
    assert.ok(Date.now() - startedAt < 3_000, "process group should settle after cancellation");
  } finally {
    await files.cleanup();
  }
});

test("a background job that cannot be confirmed gone is not reported stopped", async () => {
  if (process.platform === "win32") return;
  const files = await fixture();
  try {
    const script = path.join(files.root, "stuck.sh");
    await fs.writeFile(script, "#!/bin/bash\nsleep 30 &\necho started", { mode: 0o755 });
    const result = await runScheduledScript(script, {
      cwd: files.root,
      // Falls inside cleanup: the script itself finished well before this.
      timeoutMs: 1_500,
      groupProbe: { exists: () => true, stillRuns: async () => true },
    });
    assert.equal(result.exitCode, 0);
    assert.equal(result.timedOut, false);
    assert.equal(result.backgroundStopped, false);
  } finally {
    await files.cleanup();
  }
});

test("a script that leaves a background job on its output still finishes", async () => {
  if (process.platform === "win32") return;
  const files = await fixture();
  try {
    const script = path.join(files.root, "daemon.sh");
    await fs.writeFile(script, "#!/bin/bash\nsleep 30 &\necho started", { mode: 0o755 });
    const startedAt = Date.now();
    const result = await runScheduledScript(script, { cwd: files.root, timeoutMs: 35_000 });
    assert.ok(
      Date.now() - startedAt < 10_000,
      "the run must not wait for the 30 s job or the timeout",
    );
    assert.equal(result.exitCode, 0);
    assert.equal(result.timedOut, false);
    assert.equal(result.stdout.trim(), "started");
    assert.equal(
      result.backgroundStopped,
      true,
      "the caller learns the background job was stopped",
    );
  } finally {
    await files.cleanup();
  }
});

test("scripts run without Aiden's own credentials and with the agent PATH", async () => {
  if (process.platform === "win32") return;
  const files = await fixture();
  const saved = {
    secret: process.env.AIDEN_TELEGRAM_BOT_TOKEN,
    tooling: process.env.NPM_TOKEN,
    path: process.env.PATH,
  };
  try {
    process.env.AIDEN_TELEGRAM_BOT_TOKEN = "aiden-secret";
    process.env.NPM_TOKEN = "tooling-token";
    process.env.PATH = "/usr/bin:/bin";
    const script = path.join(files.root, "env.sh");
    await fs.writeFile(
      script,
      '#!/bin/bash\nprintf "%s|%s|%s" "${AIDEN_TELEGRAM_BOT_TOKEN-unset}" "${NPM_TOKEN-unset}" "$PATH"',
      { mode: 0o755 },
    );
    const result = await runScheduledScript(script, { cwd: files.root });
    const [secret, tooling, scriptPath] = result.stdout.split("|");
    assert.equal(secret, "unset");
    assert.equal(tooling, "tooling-token");
    if (process.platform === "darwin") {
      // A GUI launch's short PATH is extended so Homebrew interpreters resolve.
      assert.ok(scriptPath!.split(":").includes("/opt/homebrew/bin"));
    }
  } finally {
    for (const [name, value] of [
      ["AIDEN_TELEGRAM_BOT_TOKEN", saved.secret],
      ["NPM_TOKEN", saved.tooling],
      ["PATH", saved.path],
    ] as const) {
      if (value === undefined) delete process.env[name];
      else process.env[name] = value;
    }
    await files.cleanup();
  }
});
