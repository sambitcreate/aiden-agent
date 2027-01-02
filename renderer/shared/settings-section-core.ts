export const SETTINGS_SECTIONS = [
  "providers",
  "agentSlider",
  "limits",
  "subagentModels",
  "subagents",
  "subagentWatchdog",
  "skills",
  "mcp",
  "hooks",
  "websearch",
  "imageGeneration",
  "remoteAccess",
  "peerHosts",
  "otherApps",
  "approvals",
  "appControls",
  "computerUse",
  "bots",
  "botComputers",
  "botBubbles",
  "simulator",
  "memory",
  "scheduledTasks",
  "geminiLive",
  "voice",
  "tts",
  "links",
  "shortcut",
  "appearance",
  "notifications",
  "storage",
  "chatBubbles",
  "about",
] as const;

export type SettingsSection = (typeof SETTINGS_SECTIONS)[number];

export type SettingsGroup = "Models & AI" | "Tools & Extensions" | "Automation & Devices" | "App";

export const SETTINGS_GROUPS: readonly SettingsGroup[] = [
  "Models & AI",
  "Tools & Extensions",
  "Automation & Devices",
  "App",
];

export type SettingsPageId =
  | "models"
  | "subagents"
  | "memory"
  | "skillsConnectors"
  | "webMedia"
  | "voiceSpeech"
  | "approvals"
  | "devicesBots"
  | "connections"
  | "preferences"
  | "notifications"
  | "storageAbout";

export type SettingsPageEntry = {
  id: SettingsPageId;
  title: string;
  group: SettingsGroup;
  /** One `section` per tab. The first available tab is the page's default. */
  tabs: readonly SettingsSection[];
  /** Sections that open a spot on the page instead of a tab. */
  anchors?: readonly SettingsSection[];
  /** Which tab holds an anchor when it does not live on the page's first tab. */
  anchorTab?: Partial<Record<SettingsSection, SettingsSection>>;
};

/** The sidebar. `section` stays the only URL state; these pages group sections into tabs. */
export const SETTINGS_PAGES: readonly SettingsPageEntry[] = [
  {
    id: "models",
    title: "Models & Providers",
    group: "Models & AI",
    tabs: ["providers", "agentSlider", "limits"],
  },
  {
    id: "subagents",
    title: "Subagents",
    group: "Models & AI",
    tabs: ["subagentModels", "subagents", "subagentWatchdog"],
  },
  { id: "memory", title: "Memory", group: "Models & AI", tabs: ["memory"] },
  {
    id: "skillsConnectors",
    title: "Skills & Connectors",
    group: "Tools & Extensions",
    tabs: ["skills", "mcp", "hooks"],
  },
  {
    id: "webMedia",
    title: "Web & Media",
    group: "Tools & Extensions",
    tabs: ["websearch", "imageGeneration"],
  },
  {
    id: "voiceSpeech",
    title: "Voice & Speech",
    group: "Tools & Extensions",
    tabs: ["voice", "tts", "geminiLive"],
  },
  {
    id: "approvals",
    title: "Approvals & Automation",
    group: "Automation & Devices",
    tabs: ["approvals", "appControls", "scheduledTasks"],
  },
  {
    id: "devicesBots",
    title: "Devices & Bots",
    group: "Automation & Devices",
    tabs: ["computerUse", "bots", "botComputers", "simulator"],
    anchors: ["botBubbles"],
    anchorTab: { botBubbles: "bots" },
  },
  {
    id: "connections",
    title: "Connections",
    group: "Automation & Devices",
    tabs: ["remoteAccess", "peerHosts", "otherApps"],
  },
  {
    id: "preferences",
    title: "Preferences",
    group: "App",
    tabs: ["appearance", "shortcut"],
    anchors: ["links", "chatBubbles"],
  },
  {
    id: "notifications",
    title: "Notifications",
    group: "App",
    tabs: ["notifications"],
  },
  {
    id: "storageAbout",
    title: "Storage & About",
    group: "App",
    tabs: ["storage", "about"],
  },
];

/** The host features that hide sections. */
export type SettingsCapabilities = {
  computerUse: boolean;
  devices: boolean;
  botComputers: boolean;
  hooks: boolean;
  /** Aiden's own MCP server for outside apps (Settings → Connections → Apps using Aiden). */
  mcpServer: boolean;
  /**
   * Aiden Live (Voice & Speech → Aiden Live), off when the AIDEN_GEMINI_LIVE flag is.
   * Callers that don't know it leave it out, and the tab stays.
   */
  geminiLive?: boolean;
  /** Bots on this host (Settings → Bots). Callers that don't know it leave it out, and the page stays. */
  bots?: boolean;
};

export function isSettingsSectionAvailable(
  section: SettingsSection,
  capabilities: SettingsCapabilities,
): boolean {
  return (
    (section !== "computerUse" || capabilities.computerUse) &&
    (section !== "simulator" || capabilities.devices) &&
    (section !== "botComputers" || (capabilities.bots !== false && capabilities.botComputers)) &&
    (section !== "hooks" || capabilities.hooks) &&
    (section !== "otherApps" || capabilities.mcpServer) &&
    (section !== "geminiLive" || capabilities.geminiLive !== false) &&
    (section !== "bots" || capabilities.bots !== false) &&
    (section !== "botBubbles" || capabilities.bots !== false)
  );
}

/** The page that holds a section, as a tab or an anchor. */
export function pageFor(section: SettingsSection): SettingsPageEntry {
  return SETTINGS_PAGES.find(
    (page) => page.tabs.includes(section) || page.anchors?.includes(section),
  )!;
}

/** A section that opens a spot on its page (scrolled into view) rather than a tab. */
export function isSettingsAnchor(section: SettingsSection): boolean {
  return pageFor(section).anchors?.includes(section) === true;
}

/** The tab a section shows: itself, its anchor tab, or the page's first tab. */
export function settingsTabFor(page: SettingsPageEntry, section: SettingsSection): SettingsSection {
  if (page.tabs.includes(section)) return section;
  const anchorTab = page.anchorTab?.[section];
  if (anchorTab && page.tabs.includes(anchorTab)) return anchorTab;
  return page.tabs[0]!;
}

/**
 * The section a deep link really opens. A section this host can't show falls to its
 * page's first available tab, then to Providers, so a link never lands on an empty page.
 */
export function resolveSettingsSection(
  requested: SettingsSection | undefined,
  capabilities: SettingsCapabilities,
): SettingsSection {
  if (!requested) return "providers";
  if (isSettingsSectionAvailable(requested, capabilities)) return requested;
  return (
    pageFor(requested).tabs.find((tab) => isSettingsSectionAvailable(tab, capabilities)) ??
    "providers"
  );
}

const SETTINGS_SECTION_ALIASES: Readonly<Record<string, SettingsSection>> = {
  experiments: "chatBubbles",
};

export function parseSettingsSection(value: unknown): SettingsSection | undefined {
  if (typeof value !== "string") return undefined;
  const canonical = SETTINGS_SECTION_ALIASES[value] ?? value;
  return SETTINGS_SECTIONS.some((section) => section === canonical)
    ? (canonical as SettingsSection)
    : undefined;
}

export function parseSettingsSearch(search: Record<string, unknown>): {
  section?: SettingsSection;
} {
  const section = parseSettingsSection(search.section);
  return section ? { section } : {};
}
