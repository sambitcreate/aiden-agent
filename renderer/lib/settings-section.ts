import { isSettingsAnchor, type SettingsSection } from "../shared/settings-section";

export * from "../shared/settings-section";

/**
 * Where a Settings section lives. Asking for the same spot twice is the same URL, so the
 * request rides on the history entry: an anchor scrolls back to its spot, and a page with
 * its own subpage (a connector's page in Connectors) returns to its overview.
 */
export function settingsLocation(
  section: SettingsSection,
  from?: { pathname: string },
) {
  return {
    to: "/settings" as const,
    search: { section },
    // Settings is one history entry, so Back to app leaves it from any page.
    ...(from?.pathname === "/settings" ? { replace: true } : {}),
    state: {
      aidenSettingsOpen: Date.now(),
      ...(isSettingsAnchor(section) ? { aidenSettingsAnchor: Date.now() } : {}),
    },
  };
}
