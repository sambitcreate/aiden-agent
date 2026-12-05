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

function resolveOzonePlatformValue(rawValue: string | undefined): LinuxDisplayBackend | null {
  const normalized = normalizeToken(rawValue);
  if (!normalized) return null;
  return normalized === "wayland" ? "wayland" : "x11";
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
 * Resolves the Linux Ozone display backend (`wayland` vs `x11`) the way
 * Chromium selects it. Chromium honors an explicit `--ozone-platform` switch
 * and otherwise appends one itself before the main script runs, so in the
 * Electron main process `app.commandLine` carries the effective backend and
 * production callers must pass it. `--ozone-platform-hint`,
 * `ELECTRON_OZONE_PLATFORM_HINT`, and `OZONE_PLATFORM` are not Chromium
 * selectors and are ignored. Without a switch (tests, or a command line that
 * predates selection) the desktop session indicators decide.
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
  return resolveOzonePlatformValue(cliPlatform) ?? (isWaylandSession(env) ? "wayland" : "x11");
}
