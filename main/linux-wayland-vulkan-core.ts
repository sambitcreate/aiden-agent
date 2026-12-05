import {
  isWaylandSession,
  resolveLinuxDisplayBackend,
  type LinuxCommandLineLike,
} from "./linux-display-backend-core.js";

export { isWaylandSession };

export function shouldSuppressOzoneWaylandVulkan(
  platform: NodeJS.Platform = process.platform,
  env: NodeJS.ProcessEnv = process.env,
  ozonePlatformOverride?: string,
  options?: {
    ozonePlatformHint?: string;
    commandLine?: LinuxCommandLineLike;
    argv?: readonly string[];
  },
): boolean {
  if (platform !== "linux") return false;
  return (
    resolveLinuxDisplayBackend({
      env,
      ozonePlatform: ozonePlatformOverride,
      ozonePlatformHint: options?.ozonePlatformHint,
      commandLine: options?.commandLine,
      argv: options?.argv,
    }) === "wayland"
  );
}

export function mergeChromiumFeature(existing: string, feature: string): string {
  return [
    ...new Set([
      ...existing
        .split(",")
        .map((value) => value.trim())
        .filter(Boolean),
      feature,
    ]),
  ].join(",");
}

export function disableVulkanFeature(existing: string): string {
  return mergeChromiumFeature(existing, "Vulkan");
}

export function enableGlobalShortcutsPortalFeature(existing: string): string {
  return mergeChromiumFeature(existing, "GlobalShortcutsPortal");
}

export const PACKAGED_LINUX_DESKTOP_NAME = "com.sambitcreate.aiden-agent.desktop";

export interface LinuxAppStartupTarget {
  commandLine: {
    getSwitchValue(name: string): string;
    appendSwitch(name: string, value?: string): void;
  };
  setDesktopName?(name: string): void;
}

export function configureLinuxMainStartup(
  target: LinuxAppStartupTarget,
  options: { platform?: NodeJS.Platform; isPackaged: boolean },
): void {
  if ((options.platform ?? process.platform) !== "linux") return;
  target.commandLine.appendSwitch(
    "enable-features",
    enableGlobalShortcutsPortalFeature(target.commandLine.getSwitchValue("enable-features")),
  );
  if (options.isPackaged) {
    target.setDesktopName?.(PACKAGED_LINUX_DESKTOP_NAME);
  }
}
