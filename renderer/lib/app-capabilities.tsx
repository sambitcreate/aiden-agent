import * as React from "react";
import { shortcutApi } from "./ipc";

export interface AppCapabilities {
  platform: "darwin" | "linux" | "other";
  subagents: boolean;
  bots: boolean;
  appUpdates: boolean;
  /** Installing a downloaded update asks for the person's password (Linux .deb/.rpm). */
  appUpdateNeedsPassword: boolean;
  computerUse: boolean;
  /** A macOS VM per Bot (Apple silicon only). */
  botComputers: boolean;
  /** Settings → Hooks (macOS and Linux). */
  hooks: boolean;
  /** Aiden's own MCP server for outside apps such as Claude Code and Codex. */
  mcpServer: boolean;
  /** Chats can start other chats (macOS and Linux). */
  childChats: boolean;
  dockIcon: boolean;
  /** A Needs you count on the app icon (Dock on macOS, launcher on Linux). */
  badgeCount: boolean;
  accessibilityPaste: boolean;
  dictationHoldToTalk: boolean;
  dictationHoldSetup: boolean;
  dictationHoldTrigger: string | null;
  /** Dictation pastes with a Linux keystroke tool (xdotool, wtype, dotool, ydotool). */
  linuxPaste: boolean;
  nativeShare: boolean;
  /** Connectors served by a separate Mac app, such as iMCP. */
  macAppConnectors: boolean;
  appleFoundationModels: boolean;
  geminiLive: boolean;
  devices: boolean;
  createImages: boolean;
  /** Design mode: a chat column beside a design canvas (on unless `AIDEN_DESIGN_MODE=0`). */
  designMode: boolean;
  /** Design mode v2's DESIGN.md and live apps (on with design mode unless `AIDEN_DESIGN_LIVE=0`). */
  designLive: boolean;
}

export const DISABLED_APP_CAPABILITIES: AppCapabilities = Object.freeze({
  platform: "other",
  subagents: false,
  bots: false,
  appUpdates: false,
  appUpdateNeedsPassword: false,
  computerUse: false,
  botComputers: false,
  hooks: false,
  mcpServer: false,
  childChats: false,
  dockIcon: false,
  badgeCount: false,
  accessibilityPaste: false,
  dictationHoldToTalk: false,
  dictationHoldSetup: false,
  dictationHoldTrigger: null,
  linuxPaste: false,
  nativeShare: false,
  macAppConnectors: false,
  appleFoundationModels: false,
  geminiLive: false,
  devices: false,
  createImages: false,
  designMode: false,
  designLive: false,
});

export function parseAppCapabilities(value: unknown): AppCapabilities {
  if (typeof value !== "object" || value === null) return DISABLED_APP_CAPABILITIES;
  const record = value as Record<string, unknown>;
  return {
    platform:
      record.platform === "darwin" || record.platform === "linux" ? record.platform : "other",
    subagents: record.subagents === true,
    bots: record.bots === true,
    appUpdates: record.appUpdates === true,
    appUpdateNeedsPassword: record.appUpdateNeedsPassword === true,
    computerUse: record.computerUse === true,
    botComputers: record.botComputers === true,
    hooks: record.hooks === true,
    mcpServer: record.mcpServer === true,
    childChats: record.childChats === true,
    dockIcon: record.dockIcon === true,
    badgeCount: record.badgeCount === true,
    accessibilityPaste: record.accessibilityPaste === true,
    dictationHoldToTalk: record.dictationHoldToTalk === true,
    dictationHoldSetup: record.dictationHoldSetup === true,
    dictationHoldTrigger:
      typeof record.dictationHoldTrigger === "string"
        ? record.dictationHoldTrigger.slice(0, 128)
        : null,
    linuxPaste: record.linuxPaste === true,
    nativeShare: record.nativeShare === true,
    macAppConnectors: record.macAppConnectors === true,
    appleFoundationModels: record.appleFoundationModels === true,
    geminiLive: record.geminiLive === true,
    devices: record.devices === true,
    createImages: record.createImages === true,
    designMode: record.designMode === true,
    designLive: record.designLive === true,
  };
}

const AppCapabilitiesContext = React.createContext<AppCapabilities>(DISABLED_APP_CAPABILITIES);

export function AppCapabilitiesProvider({
  capabilities,
  refresh,
  children,
}: React.PropsWithChildren<{
  capabilities: AppCapabilities;
  refresh?: () => Promise<AppCapabilities>;
}>) {
  const [current, setCurrent] = React.useState(capabilities);

  React.useEffect(() => setCurrent(capabilities), [capabilities]);

  React.useEffect(() => {
    if (!refresh) return;
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let revision = 0;
    const update = async () => {
      const request = ++revision;
      try {
        const next = await refresh();
        if (!cancelled && request === revision) setCurrent(next);
      } catch {
        if (!cancelled && request === revision) timer = setTimeout(() => void update(), 1_000);
      }
    };
    void update();
    const onFocus = () => void update();
    window.addEventListener("focus", onFocus);
    const unsubscribe = shortcutApi.onChanged(onFocus);
    return () => {
      cancelled = true;
      clearTimeout(timer);
      window.removeEventListener("focus", onFocus);
      unsubscribe();
    };
  }, [refresh]);

  return (
    <AppCapabilitiesContext.Provider value={current}>{children}</AppCapabilitiesContext.Provider>
  );
}

export function useAppCapabilities(): AppCapabilities {
  return React.useContext(AppCapabilitiesContext);
}
