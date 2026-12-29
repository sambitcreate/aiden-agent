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
  "storage",
  "experiments",
  "about",
] as const;

export type SettingsSection = (typeof SETTINGS_SECTIONS)[number];

export const SETTINGS_DESTINATIONS: ReadonlyArray<{
  id: SettingsSection;
  title: string;
  /** The tab's label when it differs from the title; search reads it and the palette shows it by default. */
  tabLabel?: string;
  /** The palette's row title when the tab label would hide the setting's own name. */
  paletteTitle?: string;
  keywords: string[];
}> = [
  {
    id: "providers",
    title: "Providers",
    keywords: [
      "models",
      "api",
      "keys",
      "connect my ai",
      "chatgpt",
      "lm studio",
      "ollama",
      "custom provider",
      "manage",
    ],
  },
  {
    id: "agentSlider",
    title: "Agent Slider",
    keywords: [
      "models",
      "model and effort",
      "effort",
      "reasoning",
      "thinking",
      "stops",
      "home stop",
      "local to cloud",
      "effort ladder",
    ],
  },
  {
    id: "limits",
    title: "Context & Limits",
    keywords: [
      "rate limit",
      "usage limit",
      "wait",
      "retry",
      "subscription",
      "weekly limit",
      "429",
      "spending",
      "cost",
      "budget",
      "cap",
      "money",
      "compaction",
      "compact",
      "context",
      "cache",
      "warm",
    ],
  },
  {
    id: "subagentModels",
    title: "Subagent models",
    tabLabel: "Models & Scope",
    keywords: [
      "subagents",
      "helpers",
      "models",
      "model scope",
      "scope",
      "strict",
      "glob",
      "inherit",
      "slider",
      "verify response model",
      "aliases",
      "cost",
      "effort",
      "roles",
      "scout",
      "planner",
      "reviewer",
      "implementer",
    ],
  },
  {
    id: "subagents",
    title: "Subagents",
    tabLabel: "Agents",
    keywords: [
      "subagents",
      "helpers",
      "custom agents",
      "agents",
      "markdown agents",
      "roles",
      "scout",
      "planner",
      "reviewer",
      "implementer",
      "approval",
    ],
  },
  {
    id: "subagentWatchdog",
    title: "Watchdog & Verification",
    tabLabel: "Watchdog & Verification",
    keywords: [
      "subagents",
      "helpers",
      "watchdog",
      "verification",
      "lsp",
      "pre-pass",
      "diagnostics",
      "watchdog.md",
      "cadence",
      "mid-run",
      "boundary",
      "fail closed",
      "digest",
    ],
  },
  { id: "skills", title: "Skills", keywords: ["instructions", "tools", "load", "chats"] },
  {
    id: "mcp",
    title: "Connectors",
    keywords: [
      "mcp",
      "plugins",
      "apps",
      "integrations",
      "tools",
      "servers",
      "composio",
      "services",
      "extend",
    ],
  },
  {
    id: "hooks",
    title: "Hooks",
    keywords: [
      "hooks",
      "hooks.json",
      "pretooluse",
      "posttooluse",
      "shell command",
      "scripts",
      "lint",
      "format",
      "block a tool",
      "claude code hooks",
      "automation",
    ],
  },
  {
    id: "websearch",
    title: "Web Search",
    keywords: [
      "web access",
      "search",
      "internet",
      "providers",
      "route",
      "automatic",
      "fixed",
      "privacy",
      "exa",
      "searches",
      "reads",
    ],
  },
  {
    id: "imageGeneration",
    title: "Image Generation",
    keywords: [
      "images",
      "image generation",
      "replicate",
      "fal",
      "openrouter",
      "flux",
      "nano banana",
      "seedream",
      "api keys",
    ],
  },
  {
    id: "remoteAccess",
    title: "Connections",
    tabLabel: "Control this device",
    keywords: [
      "aiden on the go",
      "remote access",
      "iphone",
      "ipad",
      "android",
      "connect my phone",
      "connect my tablet",
      "away from home",
      "tailscale",
      "local network",
      "pairing",
    ],
  },
  {
    id: "peerHosts",
    title: "Control other devices",
    keywords: [
      "control other computers",
      "other devices",
      "multiple computers",
      "paired computers",
      "add device",
      "tailscale",
      "pairing",
    ],
  },
  {
    id: "otherApps",
    title: "Apps using Aiden",
    keywords: [
      "mcp server",
      "model context protocol",
      "claude code",
      "codex",
      "other apps",
      "outside apps",
      "connect an app",
      "access token",
      "localhost",
    ],
  },
  {
    id: "scheduledTasks",
    title: "Scheduled tasks",
    keywords: [
      "automation",
      "cron",
      "recurring",
      "background",
      "scripts",
      "notifications",
      "do this every day",
      "run later",
      "awake",
      "sleep",
      "caffeinate",
      "keep awake",
      "check back",
      "check-backs",
      "come back later",
      "while you're away",
    ],
  },
  {
    id: "geminiLive",
    title: "Aiden Live",
    keywords: [
      "live",
      "voice assistant",
      "send button",
      "orb",
      "hotkey",
      "shortcut",
      "model",
      "access",
      "proactive",
      "beta",
    ],
  },
  {
    id: "approvals",
    title: "Approvals",
    keywords: [
      "auto",
      "ask",
      "never ask",
      "approval mode",
      "approval model",
      "always allow",
      "allow for this chat",
      "remembered",
      "permissions",
      "revoke",
      "commands",
      "stop asking me",
      "chats can start other chats",
      "started chats",
      "child chats",
    ],
  },
  {
    id: "appControls",
    title: "Controls in chat",
    keywords: [
      "chat controls",
      "app controls",
      "agent app actions",
      "paired-device",
      "change settings from chat",
    ],
  },
  {
    id: "computerUse",
    title: "Computer Use",
    keywords: [
      "desktop",
      "native apps",
      "accessibility",
      "screen recording",
      "beta",
      "control my computer",
      "see my screen",
      "permissions",
    ],
  },
  {
    id: "bots",
    title: "Bot messaging",
    tabLabel: "Bots",
    paletteTitle: "Bot messaging",
    keywords: [
      "bot",
      "bots",
      "general",
      "message each other",
      "other bots",
      "bot to bot",
      "peers",
      "ask another bot",
    ],
  },
  {
    id: "botComputers",
    title: "Bot computers",
    keywords: [
      "virtual machine",
      "vm",
      "lume",
      "linux",
      "debian",
      "xfce",
      "bot computer",
      "disk space",
      "apple silicon",
    ],
  },
  {
    id: "botBubbles",
    title: "Bot bubbles",
    keywords: [
      "bubble",
      "bubbles",
      "chat heads",
      "heads",
      "floating",
      "float over apps",
      "on top",
      "mini chat",
      "edge",
    ],
  },
  {
    id: "simulator",
    title: "Simulator",
    keywords: [
      "ios",
      "iphone",
      "ipad",
      "simulator",
      "xcode",
      "devices",
      "agent-device",
      "npm",
      "paired macs",
      "floating",
      "auto-show",
    ],
  },
  {
    id: "memory",
    title: "Memory",
    keywords: ["remember", "facts", "recall", "workspace", "privacy"],
  },
  {
    id: "voice",
    title: "Voice",
    keywords: [
      "microphone",
      "audio",
      "transcription",
      "dictation",
      "use my voice",
      "microphone not working",
      "talk to aiden",
    ],
  },
  {
    id: "tts",
    title: "Text to Speech",
    keywords: [
      "read aloud",
      "speaker",
      "speech output",
      "gemini",
      "voice design",
      "voice replication",
      "text to speech",
      "listen",
    ],
  },
  {
    id: "links",
    title: "Links",
    keywords: [
      "browser",
      "open links",
      "chat links",
      "external",
      "system browser",
      "aiden browser",
      "url",
    ],
  },
  {
    id: "shortcut",
    title: "Keyboard shortcuts",
    keywords: ["hotkey", "command"],
  },
  {
    id: "appearance",
    title: "Appearance",
    keywords: [
      "theme",
      "light",
      "dark",
      "mode",
      "system",
      "chat width",
      "layout",
      "wide",
      "narrow",
      "quick chat",
      "floating",
    ],
  },
  {
    id: "storage",
    title: "Storage",
    keywords: [
      "disk",
      "disk space",
      "disk usage",
      "storage",
      "gigabytes",
      "clean up",
      "cleanup",
      "worktrees",
      "unused worktrees",
      "chats",
      "delete a chat",
      "browser cache",
      "clear cache",
      "bot computers",
      "voice models",
      "logs",
      "free space",
      "hard drive",
    ],
  },
  {
    id: "experiments",
    title: "Experiments",
    keywords: [
      "experimental",
      "beta",
      "preview",
      "labs",
      "chat bubbles",
      "turn cards",
      "bubbles",
      "cards",
      "magnetic",
      "outcome shelf",
    ],
  },
  {
    id: "about",
    title: "About",
    keywords: [
      "version",
      "build",
      "github",
      "repository",
      "app information",
      "update",
      "diagnostics",
      "logs",
      "reset",
      "onboarding",
      "restart",
    ],
  },
];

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
  | "experiments"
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
    anchors: ["links"],
  },
  {
    id: "experiments",
    title: "Experiments",
    group: "App",
    tabs: ["experiments"],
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

function isSettingsSectionAvailable(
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

export function availableSettingsDestinations(
  capabilities: SettingsCapabilities,
): typeof SETTINGS_DESTINATIONS {
  return SETTINGS_DESTINATIONS.filter((destination) =>
    isSettingsSectionAvailable(destination.id, capabilities),
  );
}

/** The Settings pages the assistant may name on this host, each with its tabs and spots in brackets. */
export function assistantSettingsPages(capabilities: SettingsCapabilities): string[] {
  return availableSettingsPages(capabilities).map((page) => {
    const parts = [...(page.tabs.length > 1 ? page.tabs : []), ...(page.anchors ?? [])];
    return parts.length > 0
      ? `${page.title} (${parts.map(settingsTabLabel).join(", ")})`
      : page.title;
  });
}

function destinationFor(section: SettingsSection): (typeof SETTINGS_DESTINATIONS)[number] {
  return SETTINGS_DESTINATIONS.find((destination) => destination.id === section)!;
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

/** What a section's tab says. */
export function settingsTabLabel(section: SettingsSection): string {
  const destination = destinationFor(section);
  return destination.tabLabel ?? destination.title;
}

/**
 * Canonical user-facing Settings path (e.g. `Settings → Models & Providers → Providers`),
 * derived from `SETTINGS_PAGES` so page renames and tab moves propagate automatically.
 */
export function settingsPathLabel(
  section: SettingsSection,
  ...subpages: readonly string[]
): string {
  const page = pageFor(section);
  const tabLabel = settingsTabLabel(section);
  const parts = ["Settings", page.title];
  if ((page.tabs.length > 1 || isSettingsAnchor(section)) && tabLabel !== page.title) {
    parts.push(tabLabel);
  }
  for (const subpage of subpages) {
    const trimmed = subpage.trim();
    if (trimmed) parts.push(trimmed);
  }
  return parts.join(" → ");
}

/**
 * The sidebar for this host: unavailable tabs and anchors are removed, pages with none
 * left are dropped, and a merged page left with one tab takes that tab's label.
 */
export function availableSettingsPages(capabilities: SettingsCapabilities): SettingsPageEntry[] {
  return SETTINGS_PAGES.flatMap((page) => {
    const tabs = page.tabs.filter((tab) => isSettingsSectionAvailable(tab, capabilities));
    if (tabs.length === 0) return [];
    const anchors = page.anchors?.filter((anchor) =>
      isSettingsSectionAvailable(anchor, capabilities),
    );
    const merged = page.tabs.length > 1 && tabs.length === 1;
    return [
      {
        ...page,
        tabs,
        ...(anchors ? { anchors } : {}),
        title: merged ? settingsTabLabel(tabs[0]!) : page.title,
      },
    ];
  });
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

/**
 * All sections on a page that match a search, in priority order: sections whose own tab
 * or anchor label matches come first, then sections matching via their own keywords or
 * description, then sections matching only via the parent page title.
 */
export function matchingSettingsSections(
  page: SettingsPageEntry,
  search: string,
  describe: (section: SettingsSection) => string = () => "",
): SettingsSection[] {
  const sections = [...page.tabs, ...(page.anchors ?? [])];
  if (!search.trim()) return page.tabs.length > 0 ? [page.tabs[0]!] : [];
  const matches = (section: SettingsSection, context: string) =>
    matchesSettingsSearch(
      destinationFor(section),
      search,
      `${settingsTabLabel(section)} ${describe(section)} ${context}`,
    );
  const named = sections.filter((section) =>
    matchesSettingsSearch({ title: settingsTabLabel(section), keywords: [] }, search),
  );
  const direct = sections.filter((section) => !named.includes(section) && matches(section, ""));
  const viaPage = sections.filter(
    (section) =>
      !named.includes(section) && !direct.includes(section) && matches(section, page.title),
  );
  return [...named, ...direct, ...viaPage];
}

/**
 * The section a sidebar row opens for a search, or undefined when the page doesn't match.
 * A tab that matches on its own wins, so "controls in chat" opens that tab and not the
 * first tab of Approvals. The page title counts only after that.
 */
export function firstMatchingSettingsSection(
  page: SettingsPageEntry,
  search: string,
  describe: (section: SettingsSection) => string = () => "",
): SettingsSection | undefined {
  return matchingSettingsSections(page, search, describe)[0];
}

/**
 * Settings search matches when every whitespace-separated term appears somewhere in the
 * destination's title, keywords, or description, in any order ("phone connect").
 */
export function matchesSettingsSearch(
  destination: { title: string; keywords: string | readonly string[] },
  search: string,
  description = "",
): boolean {
  const terms = search.toLocaleLowerCase().split(/\s+/u).filter(Boolean);
  if (terms.length === 0) return true;
  const keywords =
    typeof destination.keywords === "string" ? [destination.keywords] : destination.keywords;
  const haystack = [destination.title, ...keywords, description].join(" ").toLocaleLowerCase();
  return terms.every((term) => haystack.includes(term));
}

export function parseSettingsSection(value: unknown): SettingsSection | undefined {
  return typeof value === "string" && SETTINGS_SECTIONS.some((section) => section === value)
    ? (value as SettingsSection)
    : undefined;
}

export function parseSettingsSearch(search: Record<string, unknown>): {
  section?: SettingsSection;
} {
  const section = parseSettingsSection(search.section);
  return section ? { section } : {};
}
