import { execFile } from "node:child_process";
import * as path from "node:path";
import { linuxDesktopBusEnvironment } from "./linux-desktop-bus-environment.js";

const DBUS_FILE_MANAGER_NAME = "org.freedesktop.FileManager1";
const DBUS_PROBE_TIMEOUT_MS = 1_500;
const DBUS_PROBE_MAX_BUFFER = 256 * 1024;

export type ProbeCommand = (file: string, args: readonly string[]) => Promise<string>;

export interface RevealInFolderDependencies {
  platform?: NodeJS.Platform;
  showItemInFolder: (target: string) => void;
  openPath: (target: string) => Promise<string>;
  hasLinuxFileManagerService?: () => Promise<boolean>;
}

function runDbusProbe(file: string, args: readonly string[]): Promise<string> {
  return new Promise((resolve, reject) => {
    execFile(
      file,
      [...args],
      {
        encoding: "utf8",
        timeout: DBUS_PROBE_TIMEOUT_MS,
        maxBuffer: DBUS_PROBE_MAX_BUFFER,
        env: linuxDesktopBusEnvironment(),
      },
      (error, stdout) => {
        if (error) reject(error);
        else resolve(stdout);
      },
    );
  });
}

function isMissingExecutable(error: unknown): boolean {
  return (
    typeof error === "object" &&
    error !== null &&
    "code" in error &&
    (error as { code?: unknown }).code === "ENOENT"
  );
}

/**
 * Checks whether `org.freedesktop.FileManager1` is owned or activatable on the
 * Linux session D-Bus. Electron's `shell.showItemInFolder` silently no-ops on
 * minimal Wayland/Hyprland setups when no D-Bus file manager service exists.
 */
export async function hasLinuxFileManagerDbusService(
  run: ProbeCommand = runDbusProbe,
): Promise<boolean> {
  try {
    const owned = await run("gdbus", [
      "call",
      "--session",
      "--dest",
      "org.freedesktop.DBus",
      "--object-path",
      "/org/freedesktop/DBus",
      "--method",
      "org.freedesktop.DBus.NameHasOwner",
      DBUS_FILE_MANAGER_NAME,
    ]);
    if (/\(true,\)/u.test(owned)) return true;

    const activatable = await run("gdbus", [
      "call",
      "--session",
      "--dest",
      "org.freedesktop.DBus",
      "--object-path",
      "/org/freedesktop/DBus",
      "--method",
      "org.freedesktop.DBus.ListActivatableNames",
    ]);
    return (
      activatable.includes(`'${DBUS_FILE_MANAGER_NAME}'`) ||
      activatable.includes(`"${DBUS_FILE_MANAGER_NAME}"`)
    );
  } catch (error) {
    if (!isMissingExecutable(error)) return false;
  }

  try {
    const owned = await run("dbus-send", [
      "--session",
      "--print-reply",
      "--dest=org.freedesktop.DBus",
      "/org/freedesktop/DBus",
      "org.freedesktop.DBus.NameHasOwner",
      `string:${DBUS_FILE_MANAGER_NAME}`,
    ]);
    if (/\bboolean\s+true\b/u.test(owned)) return true;

    const activatable = await run("dbus-send", [
      "--session",
      "--print-reply",
      "--dest=org.freedesktop.DBus",
      "/org/freedesktop/DBus",
      "org.freedesktop.DBus.ListActivatableNames",
    ]);
    return activatable.includes(`"${DBUS_FILE_MANAGER_NAME}"`);
  } catch {
    return false;
  }
}

export async function revealItemInFolder(
  target: string,
  deps: RevealInFolderDependencies,
): Promise<void> {
  const platform = deps.platform ?? process.platform;
  if (platform !== "linux") {
    deps.showItemInFolder(target);
    return;
  }

  const checkService = deps.hasLinuxFileManagerService ?? hasLinuxFileManagerDbusService;
  let available = false;
  try {
    available = await checkService();
  } catch {
    available = false;
  }

  if (available) {
    try {
      deps.showItemInFolder(target);
      return;
    } catch {
      // Fall through to opening the containing folder.
    }
  }

  // Electron resolves openPath with an error string rather than rejecting.
  const failure = await deps.openPath(path.dirname(target));
  if (failure) throw new Error("The folder could not be opened.");
}

export async function showItemInFolderWithFallback(target: string): Promise<void> {
  const { shell } = await import("electron");
  await revealItemInFolder(target, {
    showItemInFolder: (item) => shell.showItemInFolder(item),
    openPath: (dir) => shell.openPath(dir),
  });
}
