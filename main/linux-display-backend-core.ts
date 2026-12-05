export type LinuxDisplayBackend = "wayland" | "x11";

export interface LinuxCommandLineLike {
  hasSwitch(name: string): boolean;
  getSwitchValue(name: string): string;
}

export interface LinuxDisplayBackendInput {
  env?: NodeJS.ProcessEnv;
  argv?: readonly string[];
  commandLine?: LinuxCommandLineLike;
  ozonePlatform?: string;
  ozonePlatformHint?: string;
}

function normalizeToken(value: string | undefined): string {
  return value?.trim().toLowerCase() ?? "";
}

/**
 * Reads the last occurrence of `--<switchName>=<value>` or `--<switchName> <value>`
 * before any `--` argument terminator.
 */
export function readCliSwitchValue(
  argv: readonly string[],
  switchName: string,
): string | undefined {
  const exactFlag = `--${switchName}`;
  const prefix = `${exactFlag}=`;
  let found: string | undefined;
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index] ?? "";
    if (arg === "--") break;
    if (arg.startsWith(prefix)) {
      found = arg.slice(prefix.length);
    } else if (arg === exactFlag) {
      const next = argv[index + 1];
      if (next !== undefined && next !== "--" && !next.startsWith("-")) {
        found = next;
        index += 1;
      } else {
        found = "";
      }
    }
  }
  return found;
}

export function hasCliSwitch(argv: readonly string[], switchName: string): boolean {
  return readCliSwitchValue(argv, switchName) !== undefined;
}

export function isWaylandSession(env: NodeJS.ProcessEnv = process.env): boolean {
  if (normalizeToken(env.XDG_SESSION_TYPE) === "wayland") return true;
  return (env.WAYLAND_DISPLAY ?? "").trim().length > 0;
}

function resolveOzonePlatformValue(
  rawValue: string | undefined,
  env: NodeJS.ProcessEnv,
): LinuxDisplayBackend | null {
  const normalized = normalizeToken(rawValue);
  if (!normalized) return null;
  if (normalized === "wayland") return "wayland";
  if (normalized === "auto") return isWaylandSession(env) ? "wayland" : "x11";
  return "x11";
}

function resolveOzoneHintValue(
  rawValue: string | undefined,
  env: NodeJS.ProcessEnv,
): LinuxDisplayBackend | null {
  const normalized = normalizeToken(rawValue);
  if (normalized === "wayland") return "wayland";
  if (normalized === "x11") return "x11";
  if (normalized === "auto") return isWaylandSession(env) ? "wayland" : "x11";
  return null;
}

function readEffectiveSwitch(
  switchName: string,
  explicit: string | undefined,
  commandLine: LinuxCommandLineLike | undefined,
  argv: readonly string[] | undefined,
): string | undefined {
  if (explicit !== undefined) return explicit;
  if (commandLine?.hasSwitch(switchName)) return commandLine.getSwitchValue(switchName);
  if (argv) return readCliSwitchValue(argv, switchName);
  return undefined;
}

/**
 * Resolves Linux Ozone display backend (`wayland` vs `x11`) consistently across
 * CLI switches (`--ozone-platform`, `--ozone-platform-hint`), Ozone environment
 * variables (`OZONE_PLATFORM`, `ELECTRON_OZONE_PLATFORM_HINT`), and desktop
 * session indicators (`XDG_SESSION_TYPE`, `WAYLAND_DISPLAY`).
 */
export function resolveLinuxDisplayBackend(
  input: LinuxDisplayBackendInput = {},
): LinuxDisplayBackend {
  const env = input.env ?? process.env;

  const cliPlatform = readEffectiveSwitch(
    "ozone-platform",
    input.ozonePlatform,
    input.commandLine,
    input.argv,
  );
  const fromCliPlatform = resolveOzonePlatformValue(cliPlatform, env);
  if (fromCliPlatform) return fromCliPlatform;

  const cliHint = readEffectiveSwitch(
    "ozone-platform-hint",
    input.ozonePlatformHint,
    input.commandLine,
    input.argv,
  );
  const fromCliHint = resolveOzoneHintValue(cliHint, env);
  if (fromCliHint) return fromCliHint;

  const fromEnvPlatform = resolveOzonePlatformValue(env.OZONE_PLATFORM, env);
  if (fromEnvPlatform) return fromEnvPlatform;

  const fromEnvHint = resolveOzoneHintValue(env.ELECTRON_OZONE_PLATFORM_HINT, env);
  if (fromEnvHint) return fromEnvHint;

  return isWaylandSession(env) ? "wayland" : "x11";
}
