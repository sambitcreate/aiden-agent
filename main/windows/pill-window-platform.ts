import {
  resolveLinuxDisplayBackend,
  type LinuxDisplayBackendInput,
} from "../linux-display-backend-core.js";

export function canPositionFloatingWindow(
  platform: NodeJS.Platform = process.platform,
  ...rest: [sessionOrOptions?: string | LinuxDisplayBackendInput]
): boolean {
  if (platform !== "linux") return true;
  if (rest.length === 0) {
    return resolveLinuxDisplayBackend({ env: process.env, argv: process.argv }) !== "wayland";
  }
  const sessionOrOptions = rest[0];
  if (sessionOrOptions === undefined) return true;
  if (typeof sessionOrOptions === "string") {
    return (
      resolveLinuxDisplayBackend({ env: { XDG_SESSION_TYPE: sessionOrOptions }, argv: [] }) !==
      "wayland"
    );
  }
  return resolveLinuxDisplayBackend(sessionOrOptions) !== "wayland";
}

export const shouldPositionDictationPill = canPositionFloatingWindow;
