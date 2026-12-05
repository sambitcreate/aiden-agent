// Linux dictation paste status shared by main (dictation-paste-linux-core.ts)
// and Settings → Voice. Pure and Electron-free.

/**
 * Keystroke tools Aiden drives, in no particular order. `kwtype` is not one of
 * them: it takes the text only as an argument, so the transcript would be
 * visible in its argv.
 */
export type LinuxPasteTool = "xdotool" | "ydotool" | "wtype" | "dotool";
export const LINUX_PASTE_TOOLS: readonly LinuxPasteTool[] = [
  "xdotool",
  "wtype",
  "dotool",
  "ydotool",
];

export type LinuxSessionType = "x11" | "wayland" | "unknown";
export type LinuxDesktop = "kde" | "gnome" | "other";

export interface LinuxPasteStatus {
  session: LinuxSessionType;
  desktop: LinuxDesktop;
  /** Every supported tool found on PATH. */
  installed: LinuxPasteTool[];
  /** The tool pasting and typing try first in this session, or null. */
  tool: LinuxPasteTool | null;
  /** A tool to install when the session has none of its tools. */
  installHint: LinuxPasteTool | null;
}

function isTool(value: unknown): value is LinuxPasteTool {
  return typeof value === "string" && (LINUX_PASTE_TOOLS as readonly string[]).includes(value);
}

/** Validate the `dictation:linuxPasteStatus` reply. Anything malformed reads as no status. */
export function parseLinuxPasteStatus(value: unknown): LinuxPasteStatus | null {
  if (typeof value !== "object" || value === null) return null;
  const record = value as Record<string, unknown>;
  const session = record.session;
  const desktop = record.desktop;
  if (session !== "x11" && session !== "wayland" && session !== "unknown") return null;
  if (desktop !== "kde" && desktop !== "gnome" && desktop !== "other") return null;
  if (!Array.isArray(record.installed)) return null;
  return {
    session,
    desktop,
    installed: LINUX_PASTE_TOOLS.filter((tool) => (record.installed as unknown[]).includes(tool)),
    tool: isTool(record.tool) ? record.tool : null,
    installHint: isTool(record.installHint) ? record.installHint : null,
  };
}
