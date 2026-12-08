// Marks a file Aiden saved from content it did not author (an MCP App's
// download) the way a browser marks a download, so macOS Gatekeeper checks it
// before it opens or runs. Other platforms have no equivalent here.
import { execFile } from "node:child_process";
import { randomUUID } from "node:crypto";

/** The `com.apple.quarantine` value: flags;hex time;agent;event id. */
export function quarantineValue(now: number = Date.now()): string {
  const seconds = Math.floor(now / 1000).toString(16);
  return `0083;${seconds};Aiden;${randomUUID().toUpperCase()}`;
}

/** Sets `com.apple.quarantine` on a saved file; resolves false where it can't. */
export function quarantineDownloadedFile(
  filePath: string,
  platform: NodeJS.Platform = process.platform,
): Promise<boolean> {
  if (platform !== "darwin") return Promise.resolve(false);
  return new Promise((resolve) => {
    execFile(
      "/usr/bin/xattr",
      ["-w", "com.apple.quarantine", quarantineValue(), "--", filePath],
      { timeout: 5_000 },
      (error) => resolve(!error),
    );
  });
}
