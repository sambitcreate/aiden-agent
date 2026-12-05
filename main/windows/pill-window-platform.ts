import {
  resolveLinuxDisplayBackend,
  type LinuxCommandLineLike,
  type LinuxDisplayBackendInput,
} from "../linux-display-backend-core.js";

/**
 * Wayland compositors own window placement, so floating windows only position
 * themselves elsewhere. Production callers pass Electron's `app.commandLine`,
 * which carries the `--ozone-platform` Chromium actually selected.
 */
export function canPositionFloatingWindow(
  platform: NodeJS.Platform = process.platform,
  sessionOrOptions: string | LinuxDisplayBackendInput | undefined = process.env.XDG_SESSION_TYPE,
): boolean {
  if (platform !== "linux") return true;
  if (sessionOrOptions === undefined) return true;
  const input =
    typeof sessionOrOptions === "string"
      ? { env: { XDG_SESSION_TYPE: sessionOrOptions }, argv: [] }
      : sessionOrOptions;
  return resolveLinuxDisplayBackend(input) !== "wayland";
}

/** The production check against the backend Chromium selected for this process. */
export function canPositionFloatingWindowFor(commandLine: LinuxCommandLineLike): boolean {
  return canPositionFloatingWindow(process.platform, {
    env: process.env,
    commandLine,
    argv: process.argv,
  });
}

export const shouldPositionDictationPill = canPositionFloatingWindow;
