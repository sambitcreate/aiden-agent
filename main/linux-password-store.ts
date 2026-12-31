import { spawnSync } from "node:child_process";
import { statSync } from "node:fs";
import path from "node:path";
import { hasCliSwitch, type LinuxCommandLineLike } from "./linux-display-backend-core.js";

export type LinuxPasswordStoreBackend = "gnome-libsecret" | "kwallet6" | "kwallet5";

export interface LinuxPasswordStoreCommandLine extends LinuxCommandLineLike {
  appendSwitch(name: string, value?: string): void;
}

export interface DbusProbeCommandResult {
  status: number | null;
  stdout: string;
  errorCode?: string;
}

export type DbusProbeRunner = (
  command: string,
  args: readonly string[],
  env: NodeJS.ProcessEnv,
) => DbusProbeCommandResult;

export interface ResolveLinuxPasswordStoreOptions {
  platform?: NodeJS.Platform;
  env?: NodeJS.ProcessEnv;
  argv?: readonly string[];
  isUnixSocket?: (candidatePath: string) => boolean;
  runProbe?: DbusProbeRunner;
}

const VALID_LOCAL_DBUS_ADDRESS =
  /^unix:(?:path=\/|abstract=)[A-Za-z0-9_./-]*(?:%[a-fA-F0-9]{2}[A-Za-z0-9_./-]*)*(?:,guid=[a-fA-F0-9]{32})?$/u;

// Desktop environments Chromium's os_crypt natively maps to libsecret or KWallet.
// Leaving them untouched avoids startup probe latency and prevents overriding
// KDE Plasma 6 users (where kwalletd6 also exposes org.freedesktop.secrets).
const CHROMIUM_RECOGNIZED_XDG_DESKTOPS = new Set([
  "cinnamon",
  "x-cinnamon",
  "deepin",
  "gnome",
  "kde",
  "lxqt",
  "pantheon",
  "ukui",
  "unity",
  "xfce",
]);

const CHROMIUM_RECOGNIZED_DESKTOP_SESSIONS = new Set([
  "cinnamon",
  "deepin",
  "gnome",
  "kde",
  "kde4",
  "kde-plasma",
  "kde-plasma-safe",
  "lxqt",
  "mate",
  "pantheon",
  "plasma",
  "ukui",
  "unity",
  "xfce",
  "xubuntu",
]);

const DBUS_PROBE_TIMEOUT_MS = 500;
const DBUS_PROBE_MAX_BUFFER_BYTES = 256 * 1024;

interface DbusProbeTool {
  command: string;
  argsFor(method: "ListNames" | "ListActivatableNames"): readonly string[];
}

const DBUS_PROBE_TOOLS: readonly DbusProbeTool[] = [
  {
    command: "dbus-send",
    argsFor: (method) => [
      "--session",
      "--dest=org.freedesktop.DBus",
      "--type=method_call",
      "--print-reply",
      "/org/freedesktop/DBus",
      `org.freedesktop.DBus.${method}`,
    ],
  },
  {
    command: "gdbus",
    argsFor: (method) => [
      "call",
      "--session",
      "--dest",
      "org.freedesktop.DBus",
      "--object-path",
      "/org/freedesktop/DBus",
      "--method",
      `org.freedesktop.DBus.${method}`,
    ],
  },
  {
    command: "busctl",
    argsFor: (method) => [
      "--user",
      "call",
      "org.freedesktop.DBus",
      "/org/freedesktop/DBus",
      "org.freedesktop.DBus",
      method,
    ],
  },
];

function isSafeRuntimeDir(value: string | undefined): value is string {
  if (!value || value.length > 4096 || !path.posix.isAbsolute(value)) return false;
  for (let index = 0; index < value.length; index += 1) {
    const code = value.charCodeAt(index);
    if (code < 32 || code === 127) return false;
  }
  const normalized = path.posix.normalize(value);
  return normalized === value || `${normalized}/` === value;
}

function encodeDbusAddressPath(socketPath: string): string {
  const bytes = Buffer.from(socketPath, "utf8");
  let encoded = "";
  for (const byte of bytes) {
    const isUnreserved =
      (byte >= 0x30 && byte <= 0x39) || // 0-9
      (byte >= 0x41 && byte <= 0x5a) || // A-Z
      (byte >= 0x61 && byte <= 0x7a) || // a-z
      byte === 0x2d || // -
      byte === 0x2e || // .
      byte === 0x2f || // /
      byte === 0x5f; // _
    encoded += isUnreserved
      ? String.fromCharCode(byte)
      : `%${byte.toString(16).toUpperCase().padStart(2, "0")}`;
  }
  return encoded;
}

function defaultIsUnixSocket(candidatePath: string): boolean {
  try {
    return statSync(candidatePath).isSocket();
  } catch {
    return false;
  }
}

function defaultRunProbe(
  command: string,
  args: readonly string[],
  env: NodeJS.ProcessEnv,
): DbusProbeCommandResult {
  const result = spawnSync(command, args, {
    encoding: "utf8",
    shell: false,
    timeout: DBUS_PROBE_TIMEOUT_MS,
    maxBuffer: DBUS_PROBE_MAX_BUFFER_BYTES,
    env,
    windowsHide: true,
  });
  const errorCode =
    result.error && typeof (result.error as NodeJS.ErrnoException).code === "string"
      ? (result.error as NodeJS.ErrnoException).code
      : undefined;
  return {
    status: result.status,
    stdout: typeof result.stdout === "string" ? result.stdout : "",
    errorCode,
  };
}

export function isChromiumRecognizedLinuxDesktop(env: NodeJS.ProcessEnv = process.env): boolean {
  // Mirrors Chromium's GetDesktopEnvironment: an unmatched XDG_CURRENT_DESKTOP
  // falls through to DESKTOP_SESSION and the legacy KDE/GNOME variables, so a
  // desktop Chromium already maps to a keyring is never overridden here.
  const currentDesktop = (env.XDG_CURRENT_DESKTOP ?? "").trim().toLowerCase();
  if (
    currentDesktop.split(":").some((token) => CHROMIUM_RECOGNIZED_XDG_DESKTOPS.has(token.trim()))
  ) {
    return true;
  }
  const session = (env.DESKTOP_SESSION ?? "").trim().toLowerCase();
  if (
    session &&
    (CHROMIUM_RECOGNIZED_DESKTOP_SESSIONS.has(session) ||
      session.includes("xfce") ||
      session.startsWith("kde"))
  ) {
    return true;
  }
  if ((env.KDE_FULL_SESSION ?? "").trim().length > 0) return true;
  if ((env.GNOME_DESKTOP_SESSION_ID ?? "").trim().length > 0) return true;
  return false;
}

export function resolveLinuxSessionBusAddress(
  env: NodeJS.ProcessEnv = process.env,
  isUnixSocket: (candidatePath: string) => boolean = defaultIsUnixSocket,
): string | null {
  const explicitBus = env.DBUS_SESSION_BUS_ADDRESS?.trim();
  if (explicitBus && explicitBus.length > 0) {
    if (explicitBus.length > 4096) return null;
    // The address may be a semicolon-separated list; probe only a local Unix
    // entry and never a TCP, nonce-TCP, autolaunch, or other transport.
    return (
      explicitBus
        .split(";")
        .map((entry) => entry.trim())
        .find((entry) => VALID_LOCAL_DBUS_ADDRESS.test(entry)) ?? null
    );
  }
  const runtimeDir = env.XDG_RUNTIME_DIR;
  if (!isSafeRuntimeDir(runtimeDir)) return null;
  const socketPath = path.posix.join(path.posix.normalize(runtimeDir), "bus");
  if (!isUnixSocket(socketPath)) return null;
  return `unix:path=${encodeDbusAddressPath(socketPath)}`;
}

export function selectBackendFromDbusNamesOutput(output: string): LinuxPasswordStoreBackend | null {
  const tokens = new Set<string>();
  const pattern =
    /(?:^|[\s"'[\](,])(org\.freedesktop\.secrets|org\.kde\.kwalletd6|org\.kde\.kwalletd5)(?=$|[\s"'[\]),])/gu;
  for (const match of output.matchAll(pattern)) {
    if (match[1]) tokens.add(match[1]);
  }
  if (tokens.has("org.freedesktop.secrets")) return "gnome-libsecret";
  if (tokens.has("org.kde.kwalletd6")) return "kwallet6";
  if (tokens.has("org.kde.kwalletd5")) return "kwallet5";
  return null;
}

export function probeLinuxSecretServiceBackend(
  busAddress: string,
  options: {
    env?: NodeJS.ProcessEnv;
    runProbe?: DbusProbeRunner;
  } = {},
): LinuxPasswordStoreBackend | null {
  const sourceEnv = options.env ?? process.env;
  const runProbe = options.runProbe ?? defaultRunProbe;
  const probeEnv: NodeJS.ProcessEnv = {
    PATH: sourceEnv.PATH || "/usr/bin:/bin",
    LANG: "C.UTF-8",
    LC_ALL: "C.UTF-8",
    DBUS_SESSION_BUS_ADDRESS: busAddress,
  };
  if (isSafeRuntimeDir(sourceEnv.XDG_RUNTIME_DIR)) {
    probeEnv.XDG_RUNTIME_DIR = path.posix.normalize(sourceEnv.XDG_RUNTIME_DIR);
  }

  for (const tool of DBUS_PROBE_TOOLS) {
    const active = runProbe(tool.command, tool.argsFor("ListNames"), probeEnv);
    if (active.errorCode === "ENOENT") continue;
    if (active.status !== 0) return null;
    const activeBackend = selectBackendFromDbusNamesOutput(active.stdout);
    if (activeBackend) return activeBackend;

    const activatable = runProbe(tool.command, tool.argsFor("ListActivatableNames"), probeEnv);
    if (activatable.status !== 0) return null;
    return selectBackendFromDbusNamesOutput(activatable.stdout);
  }

  return null;
}

export function resolveLinuxPasswordStore(
  commandLine: LinuxCommandLineLike,
  options: ResolveLinuxPasswordStoreOptions = {},
): LinuxPasswordStoreBackend | null {
  const platform = options.platform ?? process.platform;
  if (platform !== "linux") return null;

  const argv = options.argv ?? process.argv;
  if (commandLine.hasSwitch("password-store") || hasCliSwitch(argv, "password-store")) {
    return null;
  }

  const env = options.env ?? process.env;
  if (isChromiumRecognizedLinuxDesktop(env)) {
    return null;
  }

  const busAddress = resolveLinuxSessionBusAddress(env, options.isUnixSocket);
  if (!busAddress) return null;

  return probeLinuxSecretServiceBackend(busAddress, {
    env,
    runProbe: options.runProbe,
  });
}

/**
 * Selects a keyring-backed Chromium `--password-store` on Linux sessions that
 * Chromium's `os_crypt` does not recognize (such as Hyprland and other tiling
 * Wayland compositors), preventing fallback to unencrypted `basic_text`.
 * Must be called before `app.whenReady()`.
 */
export function applyLinuxPasswordStore(
  commandLine: LinuxPasswordStoreCommandLine,
  options: ResolveLinuxPasswordStoreOptions = {},
): LinuxPasswordStoreBackend | null {
  try {
    const backend = resolveLinuxPasswordStore(commandLine, options);
    if (!backend) return null;
    commandLine.appendSwitch("password-store", backend);
    return backend;
  } catch {
    return null;
  }
}
