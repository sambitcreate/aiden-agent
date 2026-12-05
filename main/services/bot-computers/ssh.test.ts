import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { chmodSync, mkdtempSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";

import type { BoundedProcessOptions, BoundedProcessResult } from "./bounded-process.js";
import {
  BOT_COMPUTER_HOST_KEY_ALIAS,
  ensureKeyPair,
  guestRemoteCommand,
  guestSshArgs,
  guestSshEnvironment,
  guestSshPaths,
  guestSshTunnelArgs,
  openGuestVncTunnel,
  parsePublicKey,
  runGuestCommand,
  scanGuestHostKey,
  writeKnownHost,
} from "./ssh.js";
import { aidenLoopbackPorts } from "../loopback-ports.js";
import { BotComputerError } from "./types.js";
import { vncReachableBeyondLoopback } from "./vnc-exposure.js";

const root = "/Users/person/Library/Application Support/Aiden Agent/bot-computers";
const paths = guestSshPaths(root);
const KEY = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIKfakeHostKeyForAidenBotComputerTests0123456789";

function options(args: string[]): Map<string, string> {
  const result = new Map<string, string>();
  for (let index = 0; index < args.length; index += 1) {
    if (args[index] === "-o") {
      const [key, ...value] = (args[index + 1] ?? "").split("=");
      result.set(key ?? "", value.join("="));
    }
  }
  return result;
}

test("system ssh ignores user config and agents and trusts only the pinned host key", () => {
  const args = guestSshArgs({ host: "192.168.64.7", user: "lume" }, paths);
  assert.deepEqual(args.slice(0, 2), ["-F", "/dev/null"]);
  assert.equal(args[args.indexOf("-i") + 1], paths.privateKey);
  const set = options(args);
  assert.equal(
    set.get("UserKnownHostsFile"),
    `"${paths.knownHosts}"`,
    "quoted: userData has a space",
  );
  assert.equal(set.get("GlobalKnownHostsFile"), "/dev/null");
  assert.equal(set.get("StrictHostKeyChecking"), "yes");
  assert.equal(set.get("HostKeyAlias"), BOT_COMPUTER_HOST_KEY_ALIAS);
  assert.equal(set.get("BatchMode"), "yes");
  assert.equal(set.get("PasswordAuthentication"), "no");
  assert.equal(set.get("ForwardAgent"), "no");
  assert.equal(set.get("ClearAllForwardings"), "yes");
  assert.equal(set.get("IdentitiesOnly"), "yes");
  assert.deepEqual(args.slice(-2), ["--", "192.168.64.7"]);
  assert.throws(
    () => guestSshArgs({ host: "evil.example -oProxyCommand=x", user: "lume" }, paths),
    BotComputerError,
  );
});

test("the ssh environment drops the agent socket", () => {
  const env = guestSshEnvironment(
    { SSH_AUTH_SOCK: "/tmp/agent", HOME: "/Users/person", LANG: "C", PATH: "/opt/bin" },
    path.join(root, "home"),
  );
  assert.equal(env.SSH_AUTH_SOCK, undefined);
  assert.equal(env.HOME, path.join(root, "home"));
  assert.equal(env.PATH, "/usr/bin:/bin:/usr/sbin:/sbin");
  assert.equal(env.LANG, "C");
});

test("the remote side runs under a perl alarm and survives hostile quoting", () => {
  const command = `echo 'it'"'"'s'; rm -rf "$HOME/x" && printf '%s' "$(id)"`;
  const remote = guestRemoteCommand(command, 2_500);
  assert.match(remote, /^perl -e 'alarm 3; exec @ARGV' \/bin\/sh -c '/u);
  // A POSIX shell (what sshd runs the command with) must hand sh the command unchanged.
  const echoed = execFileSync("/bin/sh", [
    "-c",
    remote.replace(/^perl -e '[^']*' \/bin\/sh -c /u, "printf %s "),
  ]).toString();
  assert.equal(echoed, command);
});

test("a guest command passes secrets on stdin, bounds output, and reports the remote alarm as a timeout", async () => {
  const calls: { command: string; args: readonly string[]; options: BoundedProcessOptions }[] = [];
  const run = async (
    command: string,
    args: readonly string[],
    runOptions: BoundedProcessOptions,
  ): Promise<BoundedProcessResult> => {
    calls.push({ command, args, options: runOptions });
    // The guest's alarm ends the command once its time is up.
    await new Promise((resolve) => setTimeout(resolve, 60));
    return {
      exitCode: 142,
      signal: null,
      stdout: "partial",
      stderr: "",
      truncated: true,
      timedOut: false,
    };
  };
  const result = await runGuestCommand(
    { host: "192.168.64.7", user: "lume" },
    "sleep 100",
    { timeoutMs: 40, maxOutputBytes: 64, stdin: "secret\n" },
    { paths, env: { PATH: "/usr/bin" }, run },
  );
  assert.deepEqual(result, {
    exitCode: 142,
    stdout: "partial",
    stderr: "",
    truncated: true,
    timedOut: true,
  });
  const [call] = calls;
  assert.equal(call?.command, "/usr/bin/ssh");
  assert.equal(call?.options.stdin, "secret\n");
  assert.equal(call?.options.maxStdoutBytes, 64);
  assert.equal(call?.options.overflow, "truncate");
  assert.equal(
    call?.args.some((arg) => arg.includes("secret")),
    false,
  );
  await assert.rejects(
    runGuestCommand(
      { host: "192.168.64.7", user: "lume" },
      "true",
      { timeoutMs: 0, maxOutputBytes: 64 },
      { paths, env: {}, run },
    ),
    BotComputerError,
  );
});

test("whether a guest command timed out comes from Aiden's own clock, whatever exit status ssh reports", async () => {
  const target = { host: "192.168.64.7", user: "lume" } as const;
  const ending =
    (afterMs: number, exitCode: number | null) => async (): Promise<BoundedProcessResult> => {
      await new Promise((resolve) => setTimeout(resolve, afterMs));
      return {
        exitCode,
        signal: exitCode === null ? "SIGALRM" : null,
        stdout: "",
        stderr: "",
        truncated: false,
        timedOut: false,
      };
    };
  const timedOut = async (afterMs: number, exitCode: number | null) =>
    (
      await runGuestCommand(
        target,
        "sleep 100",
        { timeoutMs: 40, maxOutputBytes: 64 },
        { paths, env: {}, run: ending(afterMs, exitCode) },
      )
    ).timedOut;
  // The alarm's SIGALRM can surface as OpenSSH's 255 (the login shell exec'd perl) or as no exit status.
  assert.equal(await timedOut(60, 255), true);
  assert.equal(await timedOut(60, null), true);
  assert.equal(await timedOut(60, 142), true);
  // An ordinary failure within the time is never a timeout, even one whose status happens to be 142.
  assert.equal(await timedOut(0, 255), false);
  assert.equal(await timedOut(0, 142), false);
  assert.equal(await timedOut(0, 1), false);
  // A command that finished well, if late, did not time out.
  assert.equal(await timedOut(60, 0), false);
});

test("the key pair is made once with ssh-keygen and kept owner-only", async () => {
  const dir = mkdtempSync(path.join(tmpdir(), "p8-keys-"));
  const local = guestSshPaths(dir);
  let made = 0;
  const run = async (command: string, args: readonly string[]): Promise<BoundedProcessResult> => {
    made += 1;
    assert.equal(command, "/usr/bin/ssh-keygen");
    assert.deepEqual(args.slice(0, 5), ["-q", "-t", "ed25519", "-N", ""]);
    const file = args[args.indexOf("-f") + 1] ?? "";
    writeFileSync(file, "PRIVATE", { mode: 0o644 });
    writeFileSync(`${file}.pub`, `${KEY} aiden-bot-computer\n`);
    return { exitCode: 0, signal: null, stdout: "", stderr: "", truncated: false, timedOut: false };
  };
  assert.equal(await ensureKeyPair(local, { env: {}, run }), KEY);
  assert.equal(await ensureKeyPair(local, { env: {}, run }), KEY);
  assert.equal(made, 1);
  assert.equal(statSync(local.privateKey).mode & 0o777, 0o600);

  await writeKnownHost(local, `${KEY} root@guest`);
  assert.equal(readFileSync(local.knownHosts, "utf8"), `${BOT_COMPUTER_HOST_KEY_ALIAS} ${KEY}\n`);
  assert.equal(statSync(local.knownHosts).mode & 0o777, 0o600);
  assert.throws(() => parsePublicKey("ssh-rsa AAAA"), BotComputerError);
});

test("scanGuestHostKey extracts and validates an ed25519 key from ssh-keyscan and refuses bad hosts or output", async () => {
  const seen: { command: string; args: readonly string[] }[] = [];
  const scanned = await scanGuestHostKey("192.168.64.22", {
    env: { PATH: "/usr/bin" },
    run: async (command, args) => {
      seen.push({ command, args });
      return {
        exitCode: 0,
        signal: null,
        stdout: `# 192.168.64.22:22 SSH-2.0-OpenSSH_9.9p2 Debian-2\n192.168.64.22 ${KEY}\n`,
        stderr: "",
        truncated: false,
        timedOut: false,
      };
    },
  });
  assert.equal(scanned, KEY);
  assert.deepEqual(seen, [
    { command: "/usr/bin/ssh-keyscan", args: ["-t", "ed25519", "-T", "10", "192.168.64.22"] },
  ]);

  await assert.rejects(
    scanGuestHostKey("evil.example", {
      env: {},
      run: async () => ({
        exitCode: 0,
        signal: null,
        stdout: "",
        stderr: "",
        truncated: false,
        timedOut: false,
      }),
    }),
    (error: unknown) => error instanceof BotComputerError && error.code === "invalid",
  );
  await assert.rejects(
    scanGuestHostKey("192.168.64.22", {
      env: {},
      run: async () => ({
        exitCode: 0,
        signal: null,
        stdout: "192.168.64.22 ssh-rsa AAAA\n",
        stderr: "",
        truncated: false,
        timedOut: false,
      }),
    }),
    (error: unknown) => error instanceof BotComputerError && error.code === "start_failed",
  );
});

test("guestSshTunnelArgs keeps every SSH hardening option, disables GatewayPorts, and forwards only on 127.0.0.1", () => {
  const args = guestSshTunnelArgs({ host: "192.168.64.9", user: "lume" }, paths, {
    localPort: 59123,
    remoteSocket: "/home/lume/.local/share/aiden/vnc.sock",
  });
  assert.ok(args.includes("StrictHostKeyChecking=yes"));
  assert.ok(args.includes(`HostKeyAlias=${BOT_COMPUTER_HOST_KEY_ALIAS}`));
  assert.ok(args.includes("IdentitiesOnly=yes"));
  assert.ok(args.includes("BatchMode=yes"));
  assert.ok(args.includes("PasswordAuthentication=no"));
  assert.ok(args.includes("ForwardAgent=no"));
  assert.ok(args.includes("ForwardX11=no"));
  assert.ok(args.includes("GatewayPorts=no"));
  assert.ok(args.includes("ExitOnForwardFailure=yes"));
  assert.ok(args.includes("-N"));
  assert.equal(
    args[args.indexOf("-L") + 1],
    "127.0.0.1:59123:/home/lume/.local/share/aiden/vnc.sock",
  );
  assert.equal(args.includes("ClearAllForwardings=yes"), false);

  assert.throws(
    () =>
      guestSshTunnelArgs({ host: "192.168.64.9", user: "lume" }, paths, {
        localPort: 0,
        remoteSocket: "/tmp/vnc.sock",
      }),
    BotComputerError,
  );
  assert.throws(
    () =>
      guestSshTunnelArgs({ host: "192.168.64.9", user: "lume" }, paths, {
        localPort: 5900,
        remoteSocket: "relative.sock",
      }),
    BotComputerError,
  );
  assert.throws(
    () =>
      guestSshTunnelArgs({ host: "192.168.64.9", user: "lume" }, paths, {
        localPort: 5900,
        remoteSocket: "/tmp/bad:path",
      }),
    BotComputerError,
  );
});

test("openGuestVncTunnel releases its loopback port when the tunnel can't be built or spawned", async () => {
  const before = [...aidenLoopbackPorts.snapshot()];
  const env = guestSshEnvironment({}, paths.home);
  // Building the ssh arguments refuses a target that isn't an IP address.
  await assert.rejects(
    openGuestVncTunnel(
      { host: "not-an-ip", user: "lume" },
      "/home/lume/.local/share/aiden/vnc.sock",
      { timeoutMs: 200 },
      { paths, env },
    ),
    /not an IP address/u,
  );
  assert.deepEqual(
    [...aidenLoopbackPorts.snapshot()],
    before,
    "a refused target leaves no port registered",
  );
  // Spawning ssh throws synchronously (e.g. EMFILE).
  let spawned = 0;
  await assert.rejects(
    openGuestVncTunnel(
      { host: "192.168.64.9", user: "lume" },
      "/home/lume/.local/share/aiden/vnc.sock",
      { timeoutMs: 200 },
      {
        paths,
        env,
        spawnImpl: (() => {
          spawned += 1;
          throw Object.assign(new Error("spawn EMFILE"), { code: "EMFILE" });
        }) as unknown as typeof import("node:child_process").spawn,
      },
    ),
    /EMFILE/u,
  );
  assert.equal(spawned, 1);
  assert.deepEqual(
    [...aidenLoopbackPorts.snapshot()],
    before,
    "a failed spawn leaves no port registered",
  );
});

test("openGuestVncTunnel binds only 127.0.0.1 (passing vncReachableBeyondLoopback) and terminates cleanly on close", async () => {
  const dir = mkdtempSync(path.join(tmpdir(), "p8-ssh-tunnel-"));
  const pidFile = path.join(dir, "tunnel.pid");
  const fakeSsh = path.join(dir, "fake-ssh");
  writeFileSync(
    fakeSsh,
    `#!${process.execPath}\n` +
      `import { writeFileSync } from "node:fs";\n` +
      `import { createServer } from "node:net";\n` +
      `const lIdx = process.argv.indexOf("-L");\n` +
      `const spec = lIdx >= 0 ? process.argv[lIdx + 1] : "";\n` +
      `const match = /^127\\.0\\.0\\.1:(\\d+):(\\/.+)$/.exec(spec);\n` +
      `if (!match) { process.stderr.write("bad -L " + spec + "\\n"); process.exit(2); }\n` +
      `writeFileSync(${JSON.stringify(pidFile)}, String(process.pid));\n` +
      `const server = createServer((s) => { s.write("RFB 003.008\\n"); s.end(); });\n` +
      `process.on("SIGTERM", () => { server.close(); process.exit(0); });\n` +
      `server.listen(Number(match[1]), "127.0.0.1", () => { process.stdout.write("AIDEN_TUNNEL_READY\\n"); });\n`,
  );
  chmodSync(fakeSsh, 0o755);

  const local = guestSshPaths(dir);
  const tunnel = await openGuestVncTunnel(
    { host: "192.168.64.9", user: "lume" },
    "/home/lume/.local/share/aiden/vnc.sock",
    { timeoutMs: 5_000 },
    { paths: local, env: guestSshEnvironment({}, local.home), sshCommand: fakeSsh },
  );
  try {
    assert.equal(tunnel.host, "127.0.0.1");
    assert.ok(tunnel.port > 0);
    assert.equal(
      await vncReachableBeyondLoopback(tunnel.port),
      false,
      "loopback SSH tunnel is never reachable beyond loopback",
    );
    assert.equal(
      aidenLoopbackPorts.has(tunnel.port),
      true,
      "the open tunnel's port is registered as Aiden's own",
    );
  } finally {
    await tunnel.close();
  }
  assert.equal(aidenLoopbackPorts.has(tunnel.port), false, "closing the tunnel releases its port");
  const pid = Number(readFileSync(pidFile, "utf8").trim());
  assert.ok(pid > 0);
  let alive = true;
  try {
    process.kill(pid, 0);
  } catch {
    alive = false;
  }
  assert.equal(alive, false, "tunnel child exits cleanly on close()");

  // A listener that does not emit an RFB protocol banner is rejected rather than accepted.
  const badSsh = path.join(dir, "bad-ssh.mjs");
  writeFileSync(
    badSsh,
    `#!${process.execPath}\n` +
      `import { createServer } from "node:net";\n` +
      `const lIdx = process.argv.indexOf("-L");\n` +
      `const match = /^127\\.0\\.0\\.1:(\\d+):(\\/.+)$/.exec(process.argv[lIdx + 1] ?? "");\n` +
      `const server = createServer((s) => { s.write("HTTP/1.1 200 OK\\r\\n\\r\\n"); s.end(); });\n` +
      `process.on("SIGTERM", () => { server.close(); process.exit(0); });\n` +
      `server.listen(Number(match[1]), "127.0.0.1", () => { process.stdout.write("AIDEN_TUNNEL_READY\\n"); });\n`,
  );
  chmodSync(badSsh, 0o755);
  await assert.rejects(
    openGuestVncTunnel(
      { host: "192.168.64.9", user: "lume" },
      "/home/lume/.local/share/aiden/vnc.sock",
      { timeoutMs: 600 },
      { paths: local, env: guestSshEnvironment({}, local.home), sshCommand: badSsh },
    ),
    /tunnel/iu,
  );
  assert.equal(
    aidenLoopbackPorts.snapshot().size,
    0,
    "a tunnel that never opened leaves no port registered",
  );

  // A pre-auth loopback RFB impostor listening before SSH emits AIDEN_TUNNEL_READY is rejected.
  const impostorSsh = path.join(dir, "impostor-ssh.mjs");
  writeFileSync(
    impostorSsh,
    `#!${process.execPath}\n` +
      `import { createServer } from "node:net";\n` +
      `const lIdx = process.argv.indexOf("-L");\n` +
      `const match = /^127\\.0\\.0\\.1:(\\d+):(\\/.+)$/.exec(process.argv[lIdx + 1] ?? "");\n` +
      `const server = createServer((s) => { s.write("RFB 003.008\\n"); s.end(); });\n` +
      `process.on("SIGTERM", () => { server.close(); process.exit(0); });\n` +
      `server.listen(Number(match[1]), "127.0.0.1", () => {\n` +
      `  // Simulate ssh failing ExitOnForwardFailure after pre-auth window without emitting AIDEN_TUNNEL_READY.\n` +
      `  setTimeout(() => { server.close(); process.exit(255); }, 150);\n` +
      `});\n`,
  );
  chmodSync(impostorSsh, 0o755);
  await assert.rejects(
    openGuestVncTunnel(
      { host: "192.168.64.9", user: "lume" },
      "/home/lume/.local/share/aiden/vnc.sock",
      { timeoutMs: 2_000 },
      { paths: local, env: guestSshEnvironment({}, local.home), sshCommand: impostorSsh },
    ),
    /tunnel/iu,
  );

  // Killing the SSH child after openGuestVncTunnel succeeds notifies onExit; explicit close() does not.
  let unexpectedExits = 0;
  let resolveExit: (() => void) | undefined;
  const exited = new Promise<void>((resolve) => {
    resolveExit = resolve;
  });
  const droppedTunnel = await openGuestVncTunnel(
    { host: "192.168.64.9", user: "lume" },
    "/home/lume/.local/share/aiden/vnc.sock",
    {
      timeoutMs: 5_000,
      onExit: () => {
        unexpectedExits += 1;
        resolveExit?.();
      },
    },
    { paths: local, env: guestSshEnvironment({}, local.home), sshCommand: fakeSsh },
  );
  const droppedPid = Number(readFileSync(pidFile, "utf8").trim());
  process.kill(droppedPid, "SIGKILL");
  await exited;
  assert.equal(unexpectedExits, 1, "unexpected post-start SSH child exit notifies owner once");
  assert.equal(
    aidenLoopbackPorts.has(droppedTunnel.port),
    false,
    "a tunnel whose ssh exited releases its port",
  );
  await droppedTunnel.close();
  assert.equal(unexpectedExits, 1);

  let cleanExits = 0;
  const closedTunnel = await openGuestVncTunnel(
    { host: "192.168.64.9", user: "lume" },
    "/home/lume/.local/share/aiden/vnc.sock",
    {
      timeoutMs: 5_000,
      onExit: () => {
        cleanExits += 1;
      },
    },
    { paths: local, env: guestSshEnvironment({}, local.home), sshCommand: fakeSsh },
  );
  await closedTunnel.close();
  await new Promise((resolve) => setTimeout(resolve, 50));
  assert.equal(cleanExits, 0, "intentional close() does not invoke onExit");
});
