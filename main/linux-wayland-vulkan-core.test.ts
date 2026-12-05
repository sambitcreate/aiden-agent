import assert from "node:assert/strict";
import test from "node:test";
import {
  configureLinuxMainStartup,
  disableVulkanFeature,
  enableGlobalShortcutsPortalFeature,
  isWaylandSession,
  PACKAGED_LINUX_DESKTOP_NAME,
  shouldSuppressOzoneWaylandVulkan,
} from "./linux-wayland-vulkan-core.js";

test("Wayland session detection mirrors Chromium ozone auto-selection", () => {
  assert.equal(isWaylandSession({ XDG_SESSION_TYPE: "wayland" }), true);
  assert.equal(isWaylandSession({ XDG_SESSION_TYPE: "Wayland" }), true);
  assert.equal(isWaylandSession({ WAYLAND_DISPLAY: "wayland-0" }), true);
  assert.equal(isWaylandSession({ XDG_SESSION_TYPE: "x11" }), false);
  assert.equal(isWaylandSession({ XDG_SESSION_TYPE: "tty" }), false);
  assert.equal(isWaylandSession({ WAYLAND_DISPLAY: "  " }), false);
  assert.equal(isWaylandSession({}), false);
});

test("Vulkan suppression is Linux Wayland only and respects explicit Ozone overrides and hints", () => {
  const wayland = { XDG_SESSION_TYPE: "wayland" };
  assert.equal(shouldSuppressOzoneWaylandVulkan("linux", wayland), true);
  assert.equal(shouldSuppressOzoneWaylandVulkan("linux", { WAYLAND_DISPLAY: "wayland-1" }), true);
  assert.equal(shouldSuppressOzoneWaylandVulkan("linux", wayland, "x11"), false);
  assert.equal(shouldSuppressOzoneWaylandVulkan("linux", wayland, "X11"), false);
  assert.equal(
    shouldSuppressOzoneWaylandVulkan("linux", {
      XDG_SESSION_TYPE: "wayland",
      ELECTRON_OZONE_PLATFORM_HINT: "x11",
    }),
    false,
  );
  assert.equal(
    shouldSuppressOzoneWaylandVulkan("linux", {
      XDG_SESSION_TYPE: "wayland",
      OZONE_PLATFORM: "x11",
    }),
    false,
  );
  assert.equal(
    shouldSuppressOzoneWaylandVulkan("linux", wayland, undefined, {
      argv: ["aiden-agent", "--ozone-platform-hint=x11"],
    }),
    false,
  );
  assert.equal(
    shouldSuppressOzoneWaylandVulkan("linux", { XDG_SESSION_TYPE: "x11" }, undefined, {
      argv: ["aiden-agent", "--ozone-platform=wayland"],
    }),
    true,
  );
  assert.equal(shouldSuppressOzoneWaylandVulkan("linux", { XDG_SESSION_TYPE: "x11" }), false);
  assert.equal(shouldSuppressOzoneWaylandVulkan("darwin", wayland), false);
  assert.equal(shouldSuppressOzoneWaylandVulkan("win32", wayland), false);
  assert.equal(shouldSuppressOzoneWaylandVulkan("linux", {}), false);
});

test("Vulkan suppression preserves existing disabled features without duplicates", () => {
  assert.equal(disableVulkanFeature(""), "Vulkan");
  assert.equal(
    disableVulkanFeature("ExistingFeature, AnotherFeature"),
    "ExistingFeature,AnotherFeature,Vulkan",
  );
  assert.equal(disableVulkanFeature("ExistingFeature,Vulkan"), "ExistingFeature,Vulkan");
});

test("GlobalShortcutsPortal feature merges without clobbering existing --enable-features", () => {
  assert.equal(enableGlobalShortcutsPortalFeature(""), "GlobalShortcutsPortal");
  assert.equal(
    enableGlobalShortcutsPortalFeature("WaylandWindowDecorations, UseOzonePlatform"),
    "WaylandWindowDecorations,UseOzonePlatform,GlobalShortcutsPortal",
  );
  assert.equal(
    enableGlobalShortcutsPortalFeature("WaylandWindowDecorations,GlobalShortcutsPortal"),
    "WaylandWindowDecorations,GlobalShortcutsPortal",
  );
});

test("configureLinuxMainStartup merges enable-features and sets desktopName only on packaged Linux", () => {
  const switches = new Map<string, string>([["enable-features", "WaylandWindowDecorations"]]);
  const desktopNames: string[] = [];
  const target = {
    commandLine: {
      getSwitchValue: (name: string) => switches.get(name) ?? "",
      appendSwitch: (name: string, value?: string) => {
        switches.set(name, value ?? "");
      },
    },
    setDesktopName: (name: string) => {
      desktopNames.push(name);
    },
  };

  configureLinuxMainStartup(target, { platform: "darwin", isPackaged: true });
  assert.equal(switches.get("enable-features"), "WaylandWindowDecorations");
  assert.deepEqual(desktopNames, []);

  configureLinuxMainStartup(target, { platform: "linux", isPackaged: false });
  assert.equal(switches.get("enable-features"), "WaylandWindowDecorations,GlobalShortcutsPortal");
  assert.deepEqual(desktopNames, []);

  configureLinuxMainStartup(target, { platform: "linux", isPackaged: true });
  assert.equal(switches.get("enable-features"), "WaylandWindowDecorations,GlobalShortcutsPortal");
  assert.deepEqual(desktopNames, [PACKAGED_LINUX_DESKTOP_NAME]);
});
