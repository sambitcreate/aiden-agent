import assert from "node:assert/strict";
import test from "node:test";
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
  SETTINGS_DESTINATIONS,
  SETTINGS_GROUPS,
  SETTINGS_PAGES,
  SETTINGS_SECTIONS,
  settingsTabFor,
  settingsTabLabel,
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
  assert.equal(assistantSettingsPages(INTEL_MAC).join().includes("Computers"), false);
  assert.equal(assistantSettingsPages(APPLE_SILICON).join().includes("Computers"), true);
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
  assert.equal(pageFor("imageGeneration").group, "Capabilities");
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

test("every sidebar group holds a page", () => {
  for (const group of SETTINGS_GROUPS) {
    assert.ok(
      SETTINGS_PAGES.some((page) => page.group === group),
      group,
    );
  }
});

test("old deep links reach their merged page", () => {
  assert.equal(pageFor("approvals").title, "Approvals");
  assert.equal(pageFor("bots").title, "Bots");
  assert.equal(pageFor("botBubbles").title, "Bots");
  assert.equal(pageFor("botComputers").title, "Bots");
  assert.equal(pageFor("computerUse").title, "Computer Use");
  assert.equal(pageFor("tts").title, "Voice & Speech");
  assert.equal(pageFor("remoteAccess").title, "Connections");
});

test("links opens Appearance as a spot on the page, not a tab", () => {
  assert.equal(pageFor("links").id, "appearance");
  assert.deepEqual(pageFor("links").tabs, ["appearance"]);
  assert.equal(resolveSettingsSection("links", LINUX), "links");
});

test("Bots consolidates General, Computers, and the Bot bubbles anchor", () => {
  const page = pageFor("bots");
  assert.equal(page.id, "bots");
  assert.deepEqual(page.tabs, ["bots", "botComputers"]);
  assert.deepEqual(page.anchors, ["botBubbles"]);
  assert.equal(isSettingsAnchor("botBubbles"), true);
  assert.equal(isSettingsAnchor("bots"), false);
  assert.equal(isSettingsAnchor("botComputers"), false);
  assert.equal(settingsTabFor(page, "botBubbles"), "bots");
  assert.equal(settingsTabFor(page, "bots"), "bots");
  assert.equal(settingsTabFor(page, "botComputers"), "botComputers");
  assert.deepEqual(page.tabs.map(settingsTabLabel), ["General", "Computers"]);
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

test("Computer Use and Bots follow the host", () => {
  const computersPage = (capabilities: typeof APPLE_SILICON) =>
    availableSettingsPages(capabilities).find((entry) => entry.id === "computers");
  assert.deepEqual(computersPage(APPLE_SILICON)?.tabs, ["computerUse"]);
  assert.equal(computersPage(APPLE_SILICON)?.title, "Computer Use");
  assert.deepEqual(computersPage(INTEL_MAC)?.tabs, ["computerUse"]);
  assert.equal(computersPage(INTEL_MAC)?.title, "Computer Use");
  assert.equal(computersPage(LINUX), undefined);

  const botsPage = (capabilities: typeof APPLE_SILICON) =>
    availableSettingsPages(capabilities).find((entry) => entry.id === "bots");
  assert.deepEqual(botsPage(APPLE_SILICON)?.tabs, ["bots", "botComputers"]);
  assert.equal(botsPage(APPLE_SILICON)?.title, "Bots");
  assert.deepEqual(botsPage(INTEL_MAC)?.tabs, ["bots"]);
  assert.equal(botsPage(INTEL_MAC)?.title, "Bots");
  assert.deepEqual(botsPage(LINUX)?.tabs, ["bots"]);
  assert.equal(botsPage(LINUX)?.title, "Bots");
});

test("a section this host can't show opens the next tab on its page, then Providers", () => {
  assert.equal(resolveSettingsSection("botComputers", INTEL_MAC), "bots");
  assert.equal(resolveSettingsSection("botComputers", LINUX), "bots");
  assert.equal(resolveSettingsSection("computerUse", LINUX), "providers");
  assert.equal(resolveSettingsSection("simulator", LINUX), "providers");
  assert.equal(resolveSettingsSection(undefined, APPLE_SILICON), "providers");
  assert.equal(resolveSettingsSection("tts", LINUX), "tts");
});

test("the assistant names pages as people see them, and none this host hides", () => {
  const pages = assistantSettingsPages(APPLE_SILICON);
  assert.ok(pages.includes("Approvals (Approvals, Controls in chat)"));
  assert.ok(pages.includes("Bots (General, Computers, Bot bubbles)"));
  assert.ok(
    pages.includes("Connections (Control this device, Control other devices, Apps using Aiden)"),
  );
  assert.ok(pages.includes("Appearance (Links)"));
  assert.ok(pages.includes("Memory"));
  assert.ok(assistantSettingsPages(INTEL_MAC).includes("Computer Use"));
  assert.ok(assistantSettingsPages(INTEL_MAC).includes("Bots (Bot bubbles)"));
  assert.equal(assistantSettingsPages(LINUX).join().includes("Computer"), false);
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
  assert.deepEqual(searchSidebar("message each other"), [{ page: "bots", target: "bots" }]);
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

test("sidebar search opens the links row from Appearance", () => {
  assert.ok(
    searchSidebar("open links").some((row) => row.page === "appearance" && row.target === "links"),
  );
});

test("an empty sidebar search opens each page's first tab", () => {
  const rows = searchSidebar("", INTEL_MAC);
  assert.equal(rows.length, availableSettingsPages(INTEL_MAC).length);
  assert.equal(rows.find((row) => row.page === "connections")?.target, "remoteAccess");
  assert.equal(rows.find((row) => row.page === "appearance")?.target, "appearance");
});

test("sidebar search can't open a hidden tab", () => {
  assert.equal(searchSidebar("lume", INTEL_MAC).length, 0);
});

test("sleep words find the keep-awake row on Scheduled tasks", () => {
  for (const term of ["awake", "sleep", "caffeinate", "keep awake"]) {
    assert.deepEqual(
      searchSidebar(term),
      [{ page: "scheduledTasks", target: "scheduledTasks" }],
      term,
    );
  }
});

test("Bots is one page under Autonomy & Devices, found by bubble/messaging words, and hidden when capabilities.bots is false", () => {
  const page = availableSettingsPages(LINUX).find((entry) => entry.id === "bots");
  assert.equal(page?.title, "Bots");
  assert.equal(page?.group, "Autonomy & Devices");
  assert.deepEqual(page?.tabs, ["bots"]);
  assert.deepEqual(page?.anchors, ["botBubbles"]);
  for (const term of ["bubbles", "chat heads", "float over apps"]) {
    assert.deepEqual(searchSidebar(term, LINUX), [{ page: "bots", target: "botBubbles" }], term);
  }
  assert.equal(parseSettingsSection("botBubbles"), "botBubbles");
  assert.deepEqual(searchSidebar("bot messaging"), [{ page: "bots", target: "bots" }]);
  assert.deepEqual(searchSidebar("bot bubbles"), [{ page: "bots", target: "botBubbles" }]);
  assert.ok(
    searchSidebar("bot computers").some(
      (row) => row.page === "bots" && row.target === "botComputers",
    ),
  );
  const noBots = { ...APPLE_SILICON, bots: false };
  assert.equal(
    availableSettingsPages(noBots).some((entry) => entry.id === "bots"),
    false,
  );
  for (const id of ["bots", "botBubbles", "botComputers"] as const) {
    assert.equal(
      availableSettingsDestinations(noBots).some((entry) => entry.id === id),
      false,
      id,
    );
    assert.equal(resolveSettingsSection(id, noBots), "providers", id);
  }
  assert.equal(assistantSettingsPages(noBots).join().includes("Bot"), false);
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

  const bots = pageFor("bots");
  assert.deepEqual(matchingSettingsSections(bots, "bot"), ["botBubbles", "bots", "botComputers"]);
  assert.deepEqual(matchingSettingsSections(bots, "computers"), ["botComputers"]);

  const appearance = pageFor("appearance");
  assert.deepEqual(matchingSettingsSections(appearance, "open links"), ["links"]);

  // Hidden capabilities never appear in matchingSettingsSections.
  const intelBots = availableSettingsPages(INTEL_MAC).find((page) => page.id === "bots")!;
  assert.deepEqual(matchingSettingsSections(intelBots, "lume"), []);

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
