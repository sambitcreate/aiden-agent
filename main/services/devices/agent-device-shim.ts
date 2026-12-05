/**
 * Adapted from t3code apps/server/src/device/AgentDeviceShim.ts and
 * AgentDeviceTarget.ts @ 1c127066 (MIT)
 *
 * A directory holding an `agent-device` launcher that runs the pinned install
 * with the resolved standalone Node runtime. `run_command` prepends it
 * to PATH while device tools are attached, so the agent gets the version the
 * `device_open` guidance was written for, whatever is installed globally.
 */
import { createHash } from "node:crypto";
import { chmod, mkdir, readFile } from "node:fs/promises";
import path from "node:path";
import type { AgentDeviceEndpoint } from "./device-host.js";
import { writeFileAtomic } from "../durable-fs.js";

const SHIM_DIR = "bin";

const shQuote = (value: string): string => `'${value.split("'").join(`'"'"'`)}'`;

/** The launcher refuses to drive a device without the flags `device_open` returned. */
export function agentDeviceLauncherSource(nodePath: string, entryPath: string): string {
  return `import { spawn } from "node:child_process";
const args = process.argv.slice(2);
// Only agent-device's own help fast paths pass without device_open's flags: a lone help flag or --version,
// help <guide>, and <command> --help. A help flag anywhere else can be a positional (after --, or to cdp).
const helpFlag = arg => arg === "--help" || arg === "-h";
const informational =
  (args.length === 1 && (helpFlag(args[0]) || ["help", "--version", "-V", "version"].includes(args[0]))) ||
  (args.length === 2 && (args[0] === "help" || helpFlag(args[1])));
const hasValue = flag => { const index = args.indexOf(flag); return index >= 0 && !!args[index + 1] && !args[index + 1].startsWith("--"); };
if (!informational && !(hasValue("--config") && hasValue("--session"))) {
  console.error("Call device_open first and include its --config and --session flags.");
  process.exit(1);
}
// No empty PATH entry: it means the working folder, which is the person's repo here.
const PATH = [${JSON.stringify(path.dirname(nodePath))}, ...(process.env.PATH ?? "").split(${JSON.stringify(path.delimiter)})].filter(entry => entry !== "").join(${JSON.stringify(path.delimiter)});
const env = { ...process.env, PATH, AGENT_DEVICE_NO_UPDATE_NOTIFIER: "1" };
delete env.ELECTRON_RUN_AS_NODE;
delete env.AGENT_DEVICE_DAEMON_BASE_URL;
delete env.AGENT_DEVICE_DAEMON_AUTH_TOKEN;
delete env.AGENT_DEVICE_CONFIG;
const child = spawn(${JSON.stringify(nodePath)}, [${JSON.stringify(entryPath)}, ...args], { stdio: "inherit", env });
child.on("error", error => { console.error(error.message); process.exitCode = 1; });
child.on("exit", code => { process.exitCode = code ?? 1; });
`;
}

export function agentDeviceShimSource(nodePath: string, launcherPath: string): string {
  return `#!/bin/sh\nunset ELECTRON_RUN_AS_NODE\nexec ${shQuote(nodePath)} ${shQuote(launcherPath)} "$@"\n`;
}

/** Writes `<baseDir>/bin/agent-device` and its launcher; returns the executable path. */
export async function ensureAgentDeviceShim(input: {
  baseDir: string;
  nodePath: string;
  entryPath: string;
}): Promise<{ shimDir: string; command: string }> {
  const shimDir = path.join(input.baseDir, SHIM_DIR);
  await mkdir(shimDir, { recursive: true });
  const launcherPath = path.join(shimDir, "agent-device-launcher.mjs");
  const command = path.join(shimDir, "agent-device");
  await writeIfChanged(
    launcherPath,
    agentDeviceLauncherSource(input.nodePath, input.entryPath),
    0o644,
  );
  await writeIfChanged(command, agentDeviceShimSource(input.nodePath, launcherPath), 0o755);
  return { shimDir, command };
}

const key = (value: string) => createHash("sha256").update(value).digest("hex").slice(0, 24);

/** A stable file per host lets the daemon endpoint change without retargeting other commands. */
export const agentDeviceConfigPath = (baseDir: string, hostId: string): string =>
  path.join(baseDir, "hosts", `${key(hostId)}.json`);

/** One agent-device session per chat and device, so chats never share a device session. */
export const agentDeviceSession = (chatId: string, hostId: string, deviceId: string): string =>
  `aiden-${key(JSON.stringify([chatId, hostId, deviceId]))}`;

/** Holds the daemon token, so it is owner-only and replaced atomically. */
export async function writeAgentDeviceConfig(
  file: string,
  endpoint: AgentDeviceEndpoint,
): Promise<void> {
  const content = JSON.stringify({
    daemonBaseUrl: endpoint.baseUrl,
    daemonAuthToken: endpoint.token,
  });
  await writeIfChanged(file, content, 0o600);
}

async function writeIfChanged(file: string, content: string, mode: number): Promise<void> {
  await mkdir(path.dirname(file), { recursive: true });
  if ((await readFile(file, "utf8").catch(() => null)) === content) {
    await chmod(file, mode);
    return;
  }
  await writeFileAtomic(file, content, { mode });
}
