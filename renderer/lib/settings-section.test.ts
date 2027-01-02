import assert from "node:assert/strict";
import test from "node:test";
import { rankPaletteResults, paletteResult } from "./command-palette-results";
import {
  assistantSettingsPages,
  availableSettingsDestinations,
  availableSettingsPages,
  firstMatchingSettingsSection,
  isSettingsAnchor,
  matchesSettingsSearch,
  matchingSettingsSections,
  pageFor,
  parseSettingsSearch,
  parseSettingsSection,
  resolveSettingsSection,
  settingsLocation,
  settingsPathLabel,
  SETTINGS_DESTINATIONS,
  SETTINGS_GROUPS,
  SETTINGS_PAGES,
  SETTINGS_SECTIONS,
  settingsTabFor,
  settingsTabLabel,
  type SettingsSection,
} from "./settings-section.js";

const APPLE_SILICON = {
  computerUse: true,
  devices: true,
  botComputers: true,
  hooks: true,
  mcpServer: true,
};
const INTEL_MAC = {
  computerUse: true,
  devices: true,
  botComputers: false,
  hooks: true,
  mcpServer: true,
};
const LINUX = {
  computerUse: false,
  devices: false,
  botComputers: false,
  hooks: true,
  mcpServer: true,
};

test("capability-aware settings destinations hide Computer Use everywhere", () => {
  assert.equal(
    availableSettingsDestinations({
      computerUse: false,
      devices: true,
      botComputers: true,
      hooks: true,
      mcpServer: true,
    }).some((destination) => destination.id === "computerUse"),
    false,
  );
  assert.equal(
    availableSettingsDestinations({
      computerUse: true,
      devices: true,
      botComputers: true,
      hooks: true,
      mcpServer: true,
    }).some((destination) => destination.id === "computerUse"),
    true,
  );
});

test("capability-aware settings destinations hide Simulator without the devices capability", () => {
  const ids = (capabilities: Parameters<typeof availableSettingsDestinations>[0]) =>
    availableSettingsDestinations(capabilities).map((destination) => destination.id);
  assert.equal(
    ids({
      computerUse: true,
      devices: false,
      botComputers: true,
      hooks: true,
      mcpServer: true,
    }).includes("simulator"),
    false,
  );
  assert.equal(
    ids({
      computerUse: true,
      devices: true,
      botComputers: true,
      hooks: true,
      mcpServer: true,
    }).includes("simulator"),
    true,
  );
  const linux = ids({
    computerUse: false,
    devices: false,
    botComputers: false,
    hooks: true,
    mcpServer: true,
  });
  assert.equal(linux.includes("simulator"), false);
  assert.equal(linux.includes("computerUse"), false);
  assert.equal(linux.includes("botComputers"), false);
  assert.equal(linux.length, SETTINGS_DESTINATIONS.length - 3);
});

test("Bot computers appear only on Apple silicon and are found by VM words", () => {
  const ids = (botComputers: boolean) =>
    availableSettingsDestinations({
      computerUse: true,
      devices: true,
      botComputers,
      hooks: true,
      mcpServer: true,
    }).map((destination) => destination.id);
  assert.equal(
    ids(false).includes("botComputers"),
    false,
    "an Intel Mac has Computer Use but no Bot computers",
  );
  assert.equal(ids(true).includes("botComputers"), true);
  const destination = SETTINGS_DESTINATIONS.find((entry) => entry.id === "botComputers");
  assert.ok(destination);
  for (const term of ["virtual machine", "vm", "lume", "linux", "debian", "bot computer"]) {
    assert.ok(matchesSettingsSearch(destination, term), term);
  }
  assert.equal(parseSettingsSection("botComputers"), "botComputers");
  // The assistant never offers a tab this Mac can't show.
  assert.equal(assistantSettingsPages(INTEL_MAC).join().includes("Bot computers"), false);
  assert.equal(assistantSettingsPages(APPLE_SILICON).join().includes("Bot computers"), true);
});

test("Hooks appear only where the host can run them", () => {
  const ids = (hooks: boolean) =>
    availableSettingsDestinations({
      computerUse: true,
      devices: true,
      botComputers: true,
      hooks,
      mcpServer: true,
    }).map((destination) => destination.id);
  assert.equal(
    ids(false).includes("hooks"),
    false,
    "a host without process-group support has no Hooks page",
  );
  assert.equal(ids(true).includes("hooks"), true);
  // Only Hooks goes; every other page stays.
  assert.deepEqual(
    ids(true).filter((id) => id !== "hooks"),
    ids(false),
  );
});

test("Apps using Aiden appears only where the host offers the MCP server", () => {
  const capabilities = (mcpServer: boolean) => ({ ...APPLE_SILICON, mcpServer });
  const ids = (mcpServer: boolean) =>
    availableSettingsDestinations(capabilities(mcpServer)).map((destination) => destination.id);
  assert.equal(ids(false).includes("otherApps"), false);
  assert.equal(ids(true).includes("otherApps"), true);
  assert.deepEqual(
    ids(true).filter((id) => id !== "otherApps"),
    ids(false),
    "only Apps using Aiden goes",
  );

  // It is a Connections tab; without the server the page keeps its other tabs.
  const connections = (mcpServer: boolean) =>
    availableSettingsPages(capabilities(mcpServer)).find((page) => page.id === "connections");
  assert.equal(connections(true)?.tabs.includes("otherApps"), true);
  assert.equal(connections(false)?.tabs.includes("otherApps"), false);
  assert.equal(connections(false)?.title, "Connections");

  // A deep link on a host without it lands on the page's first tab, not an empty page.
  assert.equal(resolveSettingsSection("otherApps", capabilities(true)), "otherApps");
  assert.equal(resolveSettingsSection("otherApps", capabilities(false)), "remoteAccess");
  for (const term of ["mcp server", "claude code", "codex", "model context protocol"]) {
    assert.ok(searchIds(term).includes("otherApps"), term);
  }
  assert.equal(
    assistantSettingsPages(capabilities(false)).join().includes("Apps using Aiden"),
    false,
  );
  assert.equal(
    assistantSettingsPages(capabilities(true)).join().includes("Apps using Aiden"),
    true,
  );
});

test("Aiden Live appears only where the host has it", () => {
  const capabilities = (geminiLive: boolean) => ({ ...APPLE_SILICON, geminiLive });
  const ids = (geminiLive: boolean) =>
    availableSettingsDestinations(capabilities(geminiLive)).map((destination) => destination.id);
  assert.equal(ids(false).includes("geminiLive"), false);
  assert.equal(ids(true).includes("geminiLive"), true);
  assert.deepEqual(
    ids(true).filter((id) => id !== "geminiLive"),
    ids(false),
    "only Aiden Live goes",
  );

  // Voice & Speech keeps its other tabs and its name.
  const voiceSpeech = (geminiLive: boolean) =>
    availableSettingsPages(capabilities(geminiLive)).find((page) => page.id === "voiceSpeech");
  assert.deepEqual(voiceSpeech(false)?.tabs, ["voice", "tts"]);
  assert.equal(voiceSpeech(false)?.title, "Voice & Speech");
  assert.equal(voiceSpeech(true)?.tabs.includes("geminiLive"), true);

  // A link to Aiden Live (such as Live's own toast) lands on the page's first tab instead.
  assert.equal(resolveSettingsSection("geminiLive", capabilities(true)), "geminiLive");
  assert.equal(resolveSettingsSection("geminiLive", capabilities(false)), "voice");
  assert.equal(assistantSettingsPages(capabilities(false)).join().includes("Aiden Live"), false);
  assert.equal(assistantSettingsPages(capabilities(true)).join().includes("Aiden Live"), true);
  // A caller that doesn't know about Live keeps the tab.
  assert.equal(
    availableSettingsDestinations(APPLE_SILICON).some((entry) => entry.id === "geminiLive"),
    true,
  );
});

test("accepts known settings deep links and rejects arbitrary search values", () => {
  assert.equal(parseSettingsSection("agentSlider"), "agentSlider");
  // The retired Model Pad section is no longer a destination.
  assert.equal(parseSettingsSection("modelData"), undefined);
  assert.equal(parseSettingsSection("computerUse"), "computerUse");
  assert.equal(parseSettingsSection("scheduledTasks"), "scheduledTasks");
  assert.equal(parseSettingsSection("geminiLive"), "geminiLive");
  assert.equal(parseSettingsSection("assistant"), undefined);
  assert.equal(parseSettingsSection("remoteAccess"), "remoteAccess");
  assert.equal(parseSettingsSection("memory"), "memory");
  assert.equal(parseSettingsSection("chatBubbles"), "chatBubbles");
  assert.equal(parseSettingsSection("experiments"), "chatBubbles");
  assert.deepEqual(parseSettingsSearch({ section: "experiments" }), { section: "chatBubbles" });
  assert.equal(parseSettingsSection("about"), "about");
  assert.equal(parseSettingsSection("unknown"), undefined);
  assert.equal(parseSettingsSection(["agentSlider"]), undefined);
  assert.deepEqual(parseSettingsSearch({ section: "agentSlider", ignored: "value" }), {
    section: "agentSlider",
  });
  assert.deepEqual(parseSettingsSearch({ section: "unknown" }), {});
});

test("moving around Settings keeps one history entry so Back to app leaves it", () => {
  const onLinks = { pathname: "/settings" };
  assert.equal(settingsLocation("links", onLinks).replace, true);
  assert.equal(settingsLocation("providers", onLinks).replace, true);
  assert.equal(settingsLocation("links", { pathname: "/chat" }).replace, undefined);
});

test("parses the Remote Access settings deep link", () => {
  assert.deepEqual(parseSettingsSearch({ section: "remoteAccess" }), {
    section: "remoteAccess",
  });
});

test("parses the Gemini Live settings deep link", () => {
  assert.deepEqual(parseSettingsSearch({ section: "geminiLive" }), {
    section: "geminiLive",
  });
});

test("Connectors navigation is found by its name, MCP, and the apps it connects", () => {
  const destination = SETTINGS_DESTINATIONS.find((entry) => entry.id === "mcp");
  assert.ok(destination);
  assert.equal(destination.title, "Connectors");
  // The former names stay findable.
  for (const keyword of ["mcp", "plugins", "integrations", "composio"])
    assert.ok(destination.keywords.includes(keyword), keyword);
});

test("Web Search navigation advertises provider routing and privacy controls", () => {
  const destination = SETTINGS_DESTINATIONS.find((entry) => entry.id === "websearch");
  assert.ok(destination);
  assert.deepEqual(destination.keywords, [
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
  ]);
});

test("settings can be found by the user's task without knowing feature names", () => {
  for (const [query, expected] of [
    ["connect my phone", "remoteAccess"],
    ["use my voice", "voice"],
    ["connect my ai", "providers"],
    ["see my screen", "computerUse"],
    ["do this every day", "scheduledTasks"],
    ["stop asking me", "approvals"],
  ]) {
    assert.ok(
      SETTINGS_DESTINATIONS.find((entry) => entry.id === expected)?.keywords.includes(query),
    );
  }
  assert.equal(
    SETTINGS_DESTINATIONS.find((entry) => entry.id === "remoteAccess")?.title,
    "Connections",
  );
});

function searchIds(search: string, descriptions: Partial<Record<string, string>> = {}): string[] {
  return SETTINGS_DESTINATIONS.filter((destination) =>
    matchesSettingsSearch(destination, search, descriptions[destination.id]),
  ).map((destination) => destination.id);
}

test("settings search keeps the load, chats and reads terms from the shared descriptions", () => {
  assert.ok(searchIds("load").includes("skills"));
  assert.ok(searchIds("chats").includes("skills"));
  assert.ok(searchIds("reads").includes("websearch"));
});

test("settings search matches every term in any order across title and keywords", () => {
  assert.deepEqual(searchIds("phone connect"), searchIds("connect phone"));
  assert.ok(searchIds("phone connect").includes("remoteAccess"));
  assert.ok(searchIds("  Phone   CONNECT ").includes("remoteAccess"));
  // A term that appears nowhere for a destination excludes it even when others match.
  assert.equal(searchIds("phone zzqx").length, 0);
});

test("settings search finds the check-back switch by what it does", () => {
  for (const term of ["check back", "come back later", "check-backs"]) {
    assert.ok(searchIds(term).includes("scheduledTasks"), term);
  }
});

test("settings search finds About by update, diagnostics, logs, and reset terms", () => {
  for (const term of ["update", "diagnostics", "logs", "reset onboarding"]) {
    assert.ok(searchIds(term).includes("about"), term);
  }
});

test("settings search also matches the page description", () => {
  const destination = { title: "Voice", keywords: ["microphone"] };
  assert.equal(matchesSettingsSearch(destination, "dictation"), false);
  assert.equal(
    matchesSettingsSearch(destination, "voice dictation", "Dictation and transcription."),
    true,
  );
  assert.equal(searchIds("").length, SETTINGS_DESTINATIONS.length);
});

test("Image Generation is reachable by deep link and model names", () => {
  assert.deepEqual(parseSettingsSearch({ section: "imageGeneration" }), {
    section: "imageGeneration",
  });
  const destination = SETTINGS_DESTINATIONS.find((entry) => entry.id === "imageGeneration");
  assert.equal(destination?.title, "Image Generation");
  assert.equal(pageFor("imageGeneration").group, "Tools & Extensions");
  for (const term of ["replicate", "fal", "nano banana", "flux", "seedream", "image api keys"]) {
    assert.ok(searchIds(term).includes("imageGeneration"), term);
  }
  // Every platform shows it; no capability gates image generation.
  assert.ok(
    availableSettingsDestinations({
      computerUse: false,
      devices: false,
      botComputers: false,
      hooks: false,
      mcpServer: false,
    }).some((entry) => entry.id === "imageGeneration"),
  );
});

test("every section lives on exactly one page, and every destination has a section", () => {
  for (const section of SETTINGS_SECTIONS) {
    const homes = SETTINGS_PAGES.filter(
      (page) => page.tabs.includes(section) || page.anchors?.includes(section),
    );
    assert.equal(homes.length, 1, section);
    assert.equal(parseSettingsSection(section), section);
    assert.ok(
      SETTINGS_DESTINATIONS.some((entry) => entry.id === section),
      section,
    );
  }
});

test("SETTINGS_PAGES consolidates all 33 sections into 12 pages across 4 groups", () => {
  assert.deepEqual(SETTINGS_GROUPS, [
    "Models & AI",
    "Tools & Extensions",
    "Automation & Devices",
    "App",
  ]);
  assert.equal(SETTINGS_PAGES.length, 12);
  assert.equal(SETTINGS_SECTIONS.length, 33);
  for (const group of SETTINGS_GROUPS) {
    assert.ok(
      SETTINGS_PAGES.some((page) => page.group === group),
      group,
    );
  }
  const notificationsPage = pageFor("notifications");
  assert.equal(notificationsPage.id, "notifications");
  assert.equal(notificationsPage.group, "App");
  assert.deepEqual(notificationsPage.tabs, ["notifications"]);
  for (const query of ["notifications", "previews", "privacy"]) {
    assert.equal(
      firstMatchingSettingsSection(notificationsPage, query),
      "notifications",
      `expected query "${query}" to match notifications`,
    );
  }
});

test("old deep links reach their merged page", () => {
  assert.equal(pageFor("providers").title, "Models & Providers");
  assert.equal(pageFor("limits").title, "Models & Providers");
  assert.equal(pageFor("hooks").title, "Skills & Connectors");
  assert.equal(pageFor("approvals").title, "Approvals & Automation");
  assert.equal(pageFor("scheduledTasks").title, "Approvals & Automation");
  assert.equal(pageFor("computerUse").title, "Devices & Bots");
  assert.equal(pageFor("bots").title, "Devices & Bots");
  assert.equal(pageFor("botBubbles").title, "Devices & Bots");
  assert.equal(pageFor("botComputers").title, "Devices & Bots");
  assert.equal(pageFor("tts").title, "Voice & Speech");
  assert.equal(pageFor("remoteAccess").title, "Connections");
  assert.equal(pageFor("links").title, "Preferences");
  assert.equal(pageFor("chatBubbles").title, "Preferences");
  assert.equal(pageFor("about").title, "Storage & About");
});

test("links and chatBubbles open Preferences as anchors on the page, not tabs", () => {
  for (const anchor of ["links", "chatBubbles"] as const) {
    assert.equal(pageFor(anchor).id, "preferences", anchor);
    assert.deepEqual(pageFor(anchor).tabs, ["appearance", "shortcut"], anchor);
    assert.equal(isSettingsAnchor(anchor), true, anchor);
    assert.equal(settingsTabFor(pageFor(anchor), anchor), "appearance", anchor);
    assert.equal(resolveSettingsSection(anchor, LINUX), anchor, anchor);
  }
});

test("Devices & Bots consolidates Computer Use, Bots, Bot computers, Simulator, and the Bot bubbles anchor", () => {
  const page = pageFor("bots");
  assert.equal(page.id, "devicesBots");
  assert.deepEqual(page.tabs, ["computerUse", "bots", "botComputers", "simulator"]);
  assert.deepEqual(page.anchors, ["botBubbles"]);
  assert.equal(isSettingsAnchor("botBubbles"), true);
  assert.equal(isSettingsAnchor("bots"), false);
  assert.equal(isSettingsAnchor("botComputers"), false);
  assert.equal(settingsTabFor(page, "botBubbles"), "bots");
  assert.equal(settingsTabFor(page, "bots"), "bots");
  assert.equal(settingsTabFor(page, "botComputers"), "botComputers");
  assert.deepEqual(page.tabs.map(settingsTabLabel), [
    "Computer Use",
    "Bots",
    "Bot computers",
    "Simulator",
  ]);
  assert.equal(resolveSettingsSection("bots", LINUX), "bots");
  assert.equal(resolveSettingsSection("botBubbles", LINUX), "botBubbles");
  // Asking for the spot again scrolls again; a tab carries no scroll request, only a fresh open.
  assert.equal(typeof settingsLocation("botBubbles").state.aidenSettingsAnchor, "number");
  assert.equal("aidenSettingsAnchor" in settingsLocation("bots").state, false);
  assert.equal(typeof settingsLocation("bots").state.aidenSettingsOpen, "number");
});

test("Connections names its tabs for what they do", () => {
  assert.deepEqual(pageFor("remoteAccess").tabs.map(settingsTabLabel), [
    "Control this device",
    "Control other devices",
    "Apps using Aiden",
  ]);
});

test("Devices & Bots follows the host and collapses its title when one tab remains", () => {
  const page = (capabilities: Parameters<typeof availableSettingsPages>[0]) =>
    availableSettingsPages(capabilities).find((entry) => entry.id === "devicesBots");
  assert.deepEqual(page(APPLE_SILICON)?.tabs, ["computerUse", "bots", "botComputers", "simulator"]);
  assert.equal(page(APPLE_SILICON)?.title, "Devices & Bots");
  assert.deepEqual(page(INTEL_MAC)?.tabs, ["computerUse", "bots", "simulator"]);
  assert.equal(page(INTEL_MAC)?.title, "Devices & Bots");
  assert.deepEqual(page(LINUX)?.tabs, ["bots"]);
  assert.deepEqual(page(LINUX)?.anchors, ["botBubbles"]);
  assert.equal(page(LINUX)?.title, "Bots");
  assert.equal(
    page({
      computerUse: true,
      devices: false,
      botComputers: false,
      hooks: true,
      mcpServer: true,
      bots: false,
    })?.title,
    "Computer Use",
  );
  assert.equal(page({ ...LINUX, bots: false }), undefined);
});

test("a section this host can't show opens the next tab on its page, then Providers", () => {
  assert.equal(resolveSettingsSection("botComputers", INTEL_MAC), "computerUse");
  assert.equal(resolveSettingsSection("botComputers", LINUX), "bots");
  assert.equal(resolveSettingsSection("botComputers", { ...LINUX, bots: false }), "providers");
  assert.equal(resolveSettingsSection("computerUse", { ...LINUX, bots: false }), "providers");
  assert.equal(resolveSettingsSection("simulator", { ...LINUX, bots: false }), "providers");
  assert.equal(resolveSettingsSection("hooks", { ...APPLE_SILICON, hooks: false }), "skills");
  assert.equal(resolveSettingsSection(undefined, APPLE_SILICON), "providers");
  assert.equal(resolveSettingsSection("tts", LINUX), "tts");
});

test("the assistant names pages as people see them, and none this host hides", () => {
  const pages = assistantSettingsPages(APPLE_SILICON);
  assert.ok(pages.includes("Models & Providers (Providers, Agent Slider, Context & Limits)"));
  assert.ok(pages.includes("Skills & Connectors (Skills, Connectors, Hooks)"));
  assert.ok(pages.includes("Web & Media (Web Search, Image Generation)"));
  assert.ok(
    pages.includes("Approvals & Automation (Approvals, Controls in chat, Scheduled tasks)"),
  );
  assert.ok(
    pages.includes("Devices & Bots (Computer Use, Bots, Bot computers, Simulator, Bot bubbles)"),
  );
  assert.ok(
    pages.includes("Connections (Control this device, Control other devices, Apps using Aiden)"),
  );
  assert.ok(pages.includes("Preferences (Appearance, Keyboard shortcuts, Links, Chat bubbles)"));
  assert.equal(
    pages.some((entry) => entry.includes("Experiments")),
    false,
  );
  assert.ok(pages.includes("Storage & About (Storage, About)"));
  assert.ok(pages.includes("Memory"));
  assert.ok(
    assistantSettingsPages({
      computerUse: true,
      devices: false,
      botComputers: false,
      hooks: true,
      mcpServer: true,
      bots: false,
    }).includes("Computer Use"),
  );
  assert.ok(
    assistantSettingsPages(INTEL_MAC).includes(
      "Devices & Bots (Computer Use, Bots, Simulator, Bot bubbles)",
    ),
  );
  assert.equal(assistantSettingsPages(LINUX).join().includes("Computer"), false);
  assert.ok(assistantSettingsPages(LINUX).includes("Bots (Bot bubbles)"));
});

test("search finds a tab by what the tab says", () => {
  const connections = pageFor("peerHosts");
  assert.equal(firstMatchingSettingsSection(connections, "this device"), "remoteAccess");
  assert.equal(firstMatchingSettingsSection(connections, "other devices"), "peerHosts");
});

test("chat links finds the Links row", () => {
  assert.equal(firstMatchingSettingsSection(pageFor("links"), "chat links"), "links");
});

function searchSidebar(search: string, capabilities = APPLE_SILICON) {
  return availableSettingsPages(capabilities).flatMap((page) => {
    const target = firstMatchingSettingsSection(page, search);
    return target ? [{ page: page.id, target }] : [];
  });
}

test("sidebar search opens the tab that matched", () => {
  assert.deepEqual(searchSidebar("read aloud"), [{ page: "voiceSpeech", target: "tts" }]);
  assert.deepEqual(searchSidebar("stop asking me"), [{ page: "approvals", target: "approvals" }]);
  assert.deepEqual(searchSidebar("message each other"), [{ page: "devicesBots", target: "bots" }]);
  assert.ok(searchSidebar("chat controls").some((row) => row.target === "appControls"));
  assert.ok(searchSidebar("multiple computers").some((row) => row.target === "peerHosts"));
});

test("sidebar search on a page title's word prefers the tab that names it", () => {
  assert.ok(searchSidebar("approvals").some((row) => row.target === "approvals"));
  assert.deepEqual(searchSidebar("voice & speech"), [{ page: "voiceSpeech", target: "voice" }]);
  assert.deepEqual(searchSidebar("connections other devices"), [
    { page: "connections", target: "peerHosts" },
  ]);
});

test("sidebar search opens the links row from Preferences", () => {
  assert.ok(
    searchSidebar("open links").some((row) => row.page === "preferences" && row.target === "links"),
  );
});

test("an empty sidebar search opens each page's first tab", () => {
  const rows = searchSidebar("", INTEL_MAC);
  assert.equal(rows.length, availableSettingsPages(INTEL_MAC).length);
  assert.equal(rows.find((row) => row.page === "connections")?.target, "remoteAccess");
  assert.equal(rows.find((row) => row.page === "preferences")?.target, "appearance");
});

test("sidebar search can't open a hidden tab", () => {
  assert.equal(searchSidebar("lume", INTEL_MAC).length, 0);
});

test("sleep words find the keep-awake row on Approvals & Automation", () => {
  for (const term of ["awake", "sleep", "caffeinate", "keep awake"]) {
    assert.deepEqual(searchSidebar(term), [{ page: "approvals", target: "scheduledTasks" }], term);
  }
});

test("Bots lives under Automation & Devices, collapses to Bots on Linux, and hides when Bots are off", () => {
  const page = availableSettingsPages(LINUX).find((entry) => entry.id === "devicesBots");
  assert.equal(page?.title, "Bots");
  assert.equal(page?.group, "Automation & Devices");
  assert.deepEqual(page?.tabs, ["bots"]);
  assert.deepEqual(page?.anchors, ["botBubbles"]);
  assert.ok(
    searchSidebar("bubbles", LINUX).some(
      (row) => row.page === "devicesBots" && row.target === "botBubbles",
    ),
    "bubbles finds Bots",
  );
  for (const term of ["chat heads", "float over apps"]) {
    assert.deepEqual(
      searchSidebar(term, LINUX),
      [{ page: "devicesBots", target: "botBubbles" }],
      term,
    );
  }
  assert.ok(
    searchSidebar("chat bubbles", LINUX).some(
      (row) => row.page === "preferences" && row.target === "chatBubbles",
    ),
    "chat bubbles finds Chat bubbles under Preferences",
  );
  for (const term of ["experimental", "experiments", "turn cards", "labs"]) {
    assert.deepEqual(
      searchSidebar(term, LINUX),
      [{ page: "preferences", target: "chatBubbles" }],
      term,
    );
  }
  assert.equal(parseSettingsSection("botBubbles"), "botBubbles");
  assert.deepEqual(searchSidebar("bot messaging"), [{ page: "devicesBots", target: "bots" }]);
  assert.deepEqual(searchSidebar("bot bubbles"), [{ page: "devicesBots", target: "botBubbles" }]);
  assert.ok(
    searchSidebar("bot computers").some(
      (row) => row.page === "devicesBots" && row.target === "botComputers",
    ),
  );
  const noBots = { ...LINUX, bots: false };
  assert.equal(
    availableSettingsPages(noBots).some((entry) => entry.id === "devicesBots"),
    false,
  );
  for (const id of ["bots", "botBubbles", "botComputers"] as const) {
    assert.equal(
      availableSettingsDestinations(noBots).some((entry) => entry.id === id),
      false,
      id,
    );
    assert.equal(resolveSettingsSection(id, noBots), "providers", id);
    assert.equal(resolveSettingsSection(id, { ...APPLE_SILICON, bots: false }), "computerUse", id);
  }
  assert.equal(assistantSettingsPages(noBots).join().includes("Bot"), false);
});

test("settingsPathLabel formats single-tab pages, multi-tab pages, anchors, and subpages", () => {
  // Single-tab page omits redundant tab segment.
  assert.equal(settingsPathLabel("memory"), "Settings → Memory");

  // Multi-tab pages include both the consolidated page title and the tab label.
  assert.equal(settingsPathLabel("providers"), "Settings → Models & Providers → Providers");
  assert.equal(settingsPathLabel("agentSlider"), "Settings → Models & Providers → Agent Slider");
  assert.equal(settingsPathLabel("limits"), "Settings → Models & Providers → Context & Limits");
  assert.equal(settingsPathLabel("subagentModels"), "Settings → Subagents → Models & Scope");
  assert.equal(settingsPathLabel("subagents"), "Settings → Subagents → Agents");
  assert.equal(settingsPathLabel("skills"), "Settings → Skills & Connectors → Skills");
  assert.equal(settingsPathLabel("mcp"), "Settings → Skills & Connectors → Connectors");
  assert.equal(settingsPathLabel("hooks"), "Settings → Skills & Connectors → Hooks");
  assert.equal(settingsPathLabel("websearch"), "Settings → Web & Media → Web Search");
  assert.equal(settingsPathLabel("imageGeneration"), "Settings → Web & Media → Image Generation");
  assert.equal(settingsPathLabel("voice"), "Settings → Voice & Speech → Voice");
  assert.equal(settingsPathLabel("tts"), "Settings → Voice & Speech → Text to Speech");
  assert.equal(settingsPathLabel("geminiLive"), "Settings → Voice & Speech → Aiden Live");
  assert.equal(settingsPathLabel("approvals"), "Settings → Approvals & Automation → Approvals");
  assert.equal(
    settingsPathLabel("appControls"),
    "Settings → Approvals & Automation → Controls in chat",
  );
  assert.equal(
    settingsPathLabel("scheduledTasks"),
    "Settings → Approvals & Automation → Scheduled tasks",
  );
  assert.equal(settingsPathLabel("computerUse"), "Settings → Devices & Bots → Computer Use");
  assert.equal(settingsPathLabel("bots"), "Settings → Devices & Bots → Bots");
  assert.equal(settingsPathLabel("botComputers"), "Settings → Devices & Bots → Bot computers");
  assert.equal(settingsPathLabel("simulator"), "Settings → Devices & Bots → Simulator");
  assert.equal(settingsPathLabel("remoteAccess"), "Settings → Connections → Control this device");
  assert.equal(settingsPathLabel("peerHosts"), "Settings → Connections → Control other devices");
  assert.equal(settingsPathLabel("otherApps"), "Settings → Connections → Apps using Aiden");
  assert.equal(settingsPathLabel("appearance"), "Settings → Preferences → Appearance");
  assert.equal(settingsPathLabel("shortcut"), "Settings → Preferences → Keyboard shortcuts");
  assert.equal(settingsPathLabel("storage"), "Settings → Storage & About → Storage");
  assert.equal(settingsPathLabel("about"), "Settings → Storage & About → About");

  // Anchors include their page title and anchor label.
  assert.equal(settingsPathLabel("links"), "Settings → Preferences → Links");
  assert.equal(settingsPathLabel("chatBubbles"), "Settings → Preferences → Chat bubbles");
  assert.equal(settingsPathLabel("botBubbles"), "Settings → Devices & Bots → Bot bubbles");

  // Optional trailing subpage segments append cleanly and ignore blank segments.
  assert.equal(
    settingsPathLabel("about", "Diagnostics"),
    "Settings → Storage & About → About → Diagnostics",
  );
  assert.equal(
    settingsPathLabel("approvals", "Advanced"),
    "Settings → Approvals & Automation → Approvals → Advanced",
  );
  assert.equal(
    settingsPathLabel("websearch", "Web pages"),
    "Settings → Web & Media → Web Search → Web pages",
  );
  assert.equal(
    settingsPathLabel("memory", "What Aiden remembers"),
    "Settings → Memory → What Aiden remembers",
  );
  assert.equal(
    settingsPathLabel("providers", "  Manage ", "", "Advanced"),
    "Settings → Models & Providers → Providers → Manage → Advanced",
  );
});

test("matchingSettingsSections returns all matching tabs and anchors in priority order", () => {
  const connections = pageFor("remoteAccess");
  assert.deepEqual(matchingSettingsSections(connections, "connect"), [
    "remoteAccess",
    "otherApps",
    "peerHosts",
  ]);
  assert.deepEqual(matchingSettingsSections(connections, "other devices"), ["peerHosts"]);
  assert.deepEqual(matchingSettingsSections(connections, ""), ["remoteAccess"]);

  const approvals = pageFor("approvals");
  assert.deepEqual(matchingSettingsSections(approvals, "controls"), ["appControls"]);

  const models = pageFor("providers");
  assert.deepEqual(matchingSettingsSections(models, "providers"), [
    "providers",
    "agentSlider",
    "limits",
  ]);

  const devicesBots = pageFor("bots");
  assert.deepEqual(matchingSettingsSections(devicesBots, "bot"), [
    "bots",
    "botComputers",
    "botBubbles",
    "computerUse",
    "simulator",
  ]);
  assert.deepEqual(matchingSettingsSections(devicesBots, "computers"), ["botComputers"]);

  const skillsConnectors = pageFor("mcp");
  assert.deepEqual(matchingSettingsSections(skillsConnectors, "connect"), [
    "mcp",
    "skills",
    "hooks",
  ]);

  const preferences = pageFor("appearance");
  assert.deepEqual(matchingSettingsSections(preferences, "open links"), ["links"]);

  // Hidden capabilities never appear in matchingSettingsSections.
  const intelDevicesBots = availableSettingsPages(INTEL_MAC).find(
    (page) => page.id === "devicesBots",
  )!;
  assert.deepEqual(matchingSettingsSections(intelDevicesBots, "lume"), []);

  // firstMatchingSettingsSection always agrees with the first element of matchingSettingsSections.
  for (const query of ["", "bot", "connect", "open links", "chat controls", "voice & speech"]) {
    for (const page of availableSettingsPages(APPLE_SILICON)) {
      assert.equal(
        firstMatchingSettingsSection(page, query),
        matchingSettingsSections(page, query)[0],
        `${page.id} (${query})`,
      );
    }
  }
});

test("all 36 audited settings control queries match their target section in sidebar search and Command Palette", () => {
  const auditedQueries: ReadonlyArray<[string, SettingsSection]> = [
    // shortcut
    ["composer submit", "shortcut"],
    ["send message", "shortcut"],
    ["return", "shortcut"],
    ["enter", "shortcut"],
    ["newline", "shortcut"],
    ["shift+enter", "shortcut"],
    ["alternate busy send", "shortcut"],
    // appearance
    ["work details", "appearance"],
    ["send behavior while busy", "appearance"],
    ["steer", "appearance"],
    ["queue", "appearance"],
    ["inline visuals", "appearance"],
    ["charts", "appearance"],
    ["diagrams", "appearance"],
    ["chat details", "appearance"],
    ["collapse", "appearance"],
    ["tool activity", "appearance"],
    ["context usage", "appearance"],
    ["token meter", "appearance"],
    ["window", "appearance"],
    ["system title bar", "appearance"],
    ["sidebar", "appearance"],
    ["inbox", "appearance"],
    ["dock badge", "appearance"],
    // limits
    ["prompt cache", "limits"],
    ["cache lifetime", "limits"],
    // voice
    ["vocabulary", "voice"],
    ["custom words", "voice"],
    ["dictionary", "voice"],
    ["replacements", "voice"],
    ["dictation history", "voice"],
    ["recordings", "voice"],
    // scheduledTasks
    ["timezone", "scheduledTasks"],
    ["default timezone", "scheduledTasks"],
    ["default permission", "scheduledTasks"],
    // notifications
    ["quiet hours", "notifications"],
    ["daily limit", "notifications"],
  ];

  const pages = availableSettingsPages(APPLE_SILICON);
  const paletteItems = availableSettingsDestinations(APPLE_SILICON).map((destination) => {
    const pageTitle = pages.find((page) => page.id === pageFor(destination.id).id)?.title ?? "";
    return {
      destination,
      pageTitle,
      result: paletteResult(
        `settings:${destination.id}`,
        destination.paletteTitle ?? settingsTabLabel(destination.id),
        [destination.title, ...destination.keywords, pageTitle],
      ),
    };
  });

  for (const [query, expectedSection] of auditedQueries) {
    const sidebarMatches = pages.flatMap((page) => matchingSettingsSections(page, query));
    assert.ok(
      sidebarMatches.includes(expectedSection),
      `sidebar search for "${query}" should include "${expectedSection}" (got: ${sidebarMatches.join(", ")})`,
    );

    const paletteMatches = rankPaletteResults(paletteItems, query).map((row) => row.destination.id);
    assert.ok(
      paletteMatches.includes(expectedSection),
      `Command Palette search for "${query}" should include "${expectedSection}" (got: ${paletteMatches.join(", ")})`,
    );
  }

  const chatBubblesPalette = rankPaletteResults(paletteItems, "chat bubbles");
  assert.equal(chatBubblesPalette[0]?.result.title, "Chat bubbles");
  assert.equal(chatBubblesPalette[0]?.pageTitle, "Preferences");
});
