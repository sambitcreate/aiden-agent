import * as fs from "node:fs";
import * as path from "node:path";

const VALID_DBUS_SESSION_ADDRESS_RE =
  /^unix:(?:path=\/|abstract=)[A-Za-z0-9_./-]*(?:%[a-fA-F0-9]{2}[A-Za-z0-9_./-]*)*(?:,guid=[a-fA-F0-9]{32})?$/u;

function defaultSocketExists(candidatePath: string): boolean {
  try {
    return fs.lstatSync(candidatePath).isSocket();
  } catch {
    return false;
  }
}

/**
 * Secret Service and the file-manager probe talk to a local Unix session bus.
 * A D-Bus address may list several transports separated by `;`: keep only the
 * individually valid local Unix entries, never remote transports or malformed
 * escaping, and give up on the whole value if nothing local survives.
 */
function localSessionBusAddresses(bus: string | undefined): string | undefined {
  if (!bus || bus.length > 4096) return undefined;
  const local = bus
    .split(";")
    .filter((entry) => entry !== "" && VALID_DBUS_SESSION_ADDRESS_RE.test(entry));
  return local.length > 0 ? local.join(";") : undefined;
}

/** Preserve only the local desktop bus address, never ambient credentials or loader hooks. */
export function linuxDesktopBusEnvironment(
  source: NodeJS.ProcessEnv = process.env,
  socketExists: (candidatePath: string) => boolean = defaultSocketExists,
): NodeJS.ProcessEnv {
  const env: NodeJS.ProcessEnv = { PATH: "/usr/bin:/bin", LANG: "C.UTF-8", LC_ALL: "C.UTF-8" };
  const runtimeDir = source.XDG_RUNTIME_DIR;
  if (
    runtimeDir &&
    runtimeDir.length <= 4096 &&
    path.isAbsolute(runtimeDir) &&
    Array.from(runtimeDir).every(
      (character) => character.charCodeAt(0) >= 32 && character.charCodeAt(0) !== 127,
    ) &&
    path.normalize(runtimeDir) === runtimeDir
  ) {
    env.XDG_RUNTIME_DIR = runtimeDir;
  }
  const bus = localSessionBusAddresses(source.DBUS_SESSION_BUS_ADDRESS);
  if (bus) {
    env.DBUS_SESSION_BUS_ADDRESS = bus;
  } else if (
    (!source.DBUS_SESSION_BUS_ADDRESS || source.DBUS_SESSION_BUS_ADDRESS.trim() === "") &&
    env.XDG_RUNTIME_DIR
  ) {
    const candidateSocket = path.join(env.XDG_RUNTIME_DIR, "bus");
    const derived = `unix:path=${candidateSocket}`;
    if (
      derived.length <= 4096 &&
      VALID_DBUS_SESSION_ADDRESS_RE.test(derived) &&
      socketExists(candidateSocket)
    ) {
      env.DBUS_SESSION_BUS_ADDRESS = derived;
    }
  }
  return env;
}
