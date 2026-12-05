import { app } from "electron";
import {
  disableVulkanFeature,
  shouldSuppressOzoneWaylandVulkan,
} from "./linux-wayland-vulkan-core.js";

export function applyLinuxGraphicsFlags(): void {
  const ozonePlatformOverride = app.commandLine.hasSwitch("ozone-platform")
    ? app.commandLine.getSwitchValue("ozone-platform")
    : undefined;
  if (
    !shouldSuppressOzoneWaylandVulkan(process.platform, process.env, ozonePlatformOverride, {
      commandLine: app.commandLine,
      argv: process.argv,
    })
  ) {
    return;
  }
  app.commandLine.appendSwitch(
    "disable-features",
    disableVulkanFeature(app.commandLine.getSwitchValue("disable-features")),
  );
}
