import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { afterEach, test } from "node:test";
import * as React from "react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useSearch } from "@tanstack/react-router";
import { DISABLED_APP_CAPABILITIES, type AppCapabilities } from "../../lib/app-capabilities";
import {
  availableSettingsPages,
  pageFor,
  settingsTabFor,
  type SettingsPageEntry,
  type SettingsSection,
} from "../../lib/settings-section";
import { settingsDescriptions } from "../../shared/settings-descriptions";
import { CommandSystemProvider } from "../../lib/command-system";
import { installBotTestIpc } from "../../main/bots/test-dom";
import { TooltipProvider } from "../ui";
import { SplitView, useSplitViewSidebar } from "../ui-split-view";
import { SettingsSidebar } from "./settings-sidebar";
import {
  SettingsOpenContext,
  SettingsPage,
  SettingsPageHeading,
  SettingsPageTabs,
  SettingsSubpage,
  useSettingsSubpage,
} from "./settings-page";

registerHooks({
  resolve(specifier, context, next) {
    if (specifier.endsWith(".css"))
      return { url: "data:text/javascript,export%20default%20%7B%7D", shortCircuit: true };
    return next(specifier, context);
  },
});

const { SettingsView } = await import("../../main/settings-view");
const { mountWithBotRouter } = await import("../../main/bots/test-providers");
const { EnvironmentPanelProvider } = await import("../environment-panel");
const { WorkspaceProvider } = await import("../../lib/workspace-context");
const { WorkspaceTerminalProvider } = await import("../terminal-drawer");

afterEach(cleanup);

function Harness({
  initial,
  onSelect,
}: {
  initial: SettingsSection;
  onSelect?: (section: SettingsSection) => void;
}) {
  const [section, setSection] = React.useState(initial);
  return (
    <SettingsPageTabs
      page={pageFor(section)}
      section={section}
      onSelect={(next) => {
        onSelect?.(next);
        setSection(next);
      }}
    >
      <p>Content for {section}</p>
    </SettingsPageTabs>
  );
}

test("a merged page names its tablist and links the selected tab to the panel", () => {
  render(<Harness initial="peerHosts" />);
  const tablist = screen.getByRole("tablist", { name: "Connections" });
  assert.ok(tablist);
  const tabs = screen.getAllByRole("tab");
  assert.deepEqual(
    tabs.map((tab) => tab.textContent),
    ["Control this device", "Control other devices", "Apps using Aiden"],
  );
  const selected = screen.getByRole("tab", { selected: true });
  assert.equal(selected.textContent, "Control other devices");
  const panel = screen.getByRole("tabpanel", { name: "Control other devices" });
  assert.equal(selected.getAttribute("aria-controls"), panel.id);
  // Only the selected panel exists, so no other tab may point at one.
  for (const tab of tabs.filter((item) => item !== selected)) {
    assert.equal(tab.getAttribute("aria-controls"), null);
  }
  assert.match(panel.textContent ?? "", /Content for peerHosts/u);
});

test("clicking a tab selects its section and shows only that panel", () => {
  const selected: SettingsSection[] = [];
  render(<Harness initial="voice" onSelect={(section) => selected.push(section)} />);
  const tab = screen.getByRole("tab", { name: "Text to Speech" });
  fireEvent.mouseDown(tab, { button: 0 });
  assert.deepEqual(selected, ["tts"]);
  assert.equal(screen.getAllByRole("tabpanel").length, 1);
  assert.match(screen.getByRole("tabpanel").textContent ?? "", /Content for tts/u);
});

test("a merged page left with one tab on this host drops the strip", () => {
  const page = availableSettingsPages({
    computerUse: false,
    devices: false,
    botComputers: false,
    hooks: true,
    mcpServer: true,
  }).find((entry) => entry.id === pageFor("bots").id);
  assert.ok(page);
  assert.equal(page.title, "Bots");
  render(
    <SettingsPageTabs page={page} section="bots" onSelect={() => {}}>
      <p>Content for bots</p>
    </SettingsPageTabs>,
  );
  assert.equal(screen.queryByRole("tablist"), null);
  assert.ok(screen.getByText("Content for bots"));
});

test("a page with one tab shows its content with no tab strip", () => {
  render(<Harness initial="memory" />);
  assert.equal(screen.queryByRole("tablist"), null);
  assert.equal(screen.queryByRole("tabpanel"), null);
  assert.ok(screen.getByText("Content for memory"));
});

function SidebarHarness({
  pages,
  initial = "providers",
}: {
  pages: readonly SettingsPageEntry[];
  initial?: SettingsSection;
}) {
  const [section, setSection] = React.useState<SettingsSection>(initial);
  const [search, setSearch] = React.useState("");
  const headingRef = React.useRef<HTMLHeadingElement>(null);
  const [queryClient] = React.useState(
    () => new QueryClient({ defaultOptions: { queries: { retry: false, gcTime: 0 } } }),
  );
  const activePage = pages.find((page) => page.id === pageFor(section).id)!;
  const rows = pages.map((page) => ({ page, target: page.tabs[0]! }));

  function OpenDrawerButton() {
    const split = useSplitViewSidebar();
    return (
      <button type="button" onClick={() => split?.setCollapsed(false)}>
        Open drawer
      </button>
    );
  }

  return (
    <QueryClientProvider client={queryClient}>
      <CommandSystemProvider>
        <SplitView
          storageKey="settings-page-test"
          sidebar={
            <SettingsSidebar
              search={search}
              onSearchChange={setSearch}
              rows={rows}
              activePageId={activePage.id}
              onSelect={setSection}
              onCompactSelect={() => {
                requestAnimationFrame(() => {
                  requestAnimationFrame(() => {
                    headingRef.current?.focus({ preventScroll: true });
                  });
                });
              }}
              onBack={() => {}}
            />
          }
        >
          <OpenDrawerButton />
          <SettingsPage title={activePage.title} description="Description" headingRef={headingRef}>
            <p>Section {section}</p>
          </SettingsPage>
        </SplitView>
      </CommandSystemProvider>
    </QueryClientProvider>
  );
}

test("settings sidebar uses one roving Tab stop with ArrowUp, ArrowDown, Home, and End", () => {
  Object.defineProperty(window, "innerWidth", { value: 1280, configurable: true });
  localStorage.removeItem("settings-page-test.sidebar-collapsed");
  const pages = availableSettingsPages({
    computerUse: true,
    devices: true,
    botComputers: true,
    hooks: true,
    mcpServer: true,
  });
  render(<SidebarHarness pages={pages} initial="providers" />);

  const nav = screen.getByRole("navigation", { name: "Settings" });
  const items = Array.from(nav.querySelectorAll<HTMLButtonElement>("[data-roving-item]"));
  assert.equal(items.length, 12);
  // Only the active item is in the Tab order.
  const tabbable = items.filter((item) => item.getAttribute("tabindex") !== "-1");
  assert.deepEqual(
    tabbable.map((item) => item.textContent),
    ["Models & Providers"],
  );

  items[0]!.focus();
  fireEvent.keyDown(items[0]!, { key: "ArrowDown" });
  assert.equal(document.activeElement, items[1]);
  fireEvent.keyDown(items[1]!, { key: "End" });
  assert.equal(document.activeElement, items[11]);
  fireEvent.keyDown(items[11]!, { key: "ArrowUp" });
  assert.equal(document.activeElement, items[10]);
  fireEvent.keyDown(items[10]!, { key: "Home" });
  assert.equal(document.activeElement, items[0]);
});

test("selecting a sidebar page below 700px collapses the compact overlay and focuses the heading", async () => {
  Object.defineProperty(window, "innerWidth", { value: 640, configurable: true });
  localStorage.removeItem("settings-page-test.sidebar-collapsed");
  const pages = availableSettingsPages({
    computerUse: true,
    devices: true,
    botComputers: true,
    hooks: true,
    mcpServer: true,
  });
  const { container } = render(<SidebarHarness pages={pages} initial="providers" />);
  const root = container.querySelector<HTMLElement>("[data-compact-sidebar-open]");
  assert.ok(root);
  assert.equal(root.getAttribute("data-compact-sidebar-open"), "false");

  // Open compact overlay drawer.
  fireEvent.click(screen.getByRole("button", { name: "Open drawer" }));
  assert.equal(root.getAttribute("data-compact-sidebar-open"), "true");
  const main = container.querySelector("main")!;
  assert.equal(main.hasAttribute("inert"), true);

  // Select Voice & Speech in the overlay.
  fireEvent.click(screen.getByRole("button", { name: "Voice & Speech" }));
  assert.equal(root.getAttribute("data-compact-sidebar-open"), "false");
  assert.equal(main.hasAttribute("inert"), false);
  assert.equal(screen.getByRole("heading", { level: 1 }).textContent, "Voice & Speech");

  await act(async () => {
    await new Promise((resolve) =>
      requestAnimationFrame(() => requestAnimationFrame(() => resolve(undefined))),
    );
  });
  assert.equal(document.activeElement, screen.getByRole("heading", { level: 1 }));
});

test("SettingsPage subpage slot hides parent heading and tabs, focuses subpage h1, resets scroll, and restores focus across stacked levels", () => {
  let mountCount = 0;

  function DemoSection() {
    const subpage = useSettingsSubpage();
    const [preservedCount, setPreservedCount] = React.useState(0);
    React.useEffect(() => {
      mountCount += 1;
    }, []);

    if (subpage.current?.id === "level-2") {
      return (
        <SettingsSubpage
          key="level-2"
          backLabel="Back to Level 1"
          onBack={() => subpage.pop()}
          title="Level 2 detail"
          description="Deep detail view."
        >
          <p>Preserved: {preservedCount}</p>
        </SettingsSubpage>
      );
    }

    if (subpage.current?.id === "level-1") {
      return (
        <SettingsSubpage
          key="level-1"
          backLabel="Back to Overview"
          onBack={() => subpage.pop()}
          title="Level 1 list"
          description="First drill-down level."
        >
          <button
            id="open-level-2"
            type="button"
            onClick={() =>
              subpage.push("level-2", {
                returnFocus: () => document.getElementById("open-level-2"),
              })
            }
          >
            Open level 2
          </button>
        </SettingsSubpage>
      );
    }

    return (
      <div>
        <button type="button" onClick={() => setPreservedCount((n) => n + 1)}>
          Increment ({preservedCount})
        </button>
        <button
          id="open-level-1"
          type="button"
          onClick={() =>
            subpage.push("level-1", {
              returnFocus: () => document.getElementById("open-level-1"),
            })
          }
        >
          Open level 1
        </button>
      </div>
    );
  }

  function SubpageShellHarness() {
    const [section, setSection] = React.useState<SettingsSection>("websearch");
    const [openRequest, setOpenRequest] = React.useState(0);
    return (
      <div data-scroll-restoration-id={`settings-${section}`}>
        <button type="button" onClick={() => setOpenRequest((n) => n + 1)}>
          Re-select sidebar
        </button>
        <button type="button" onClick={() => setSection("voice")}>
          Switch section
        </button>
        <SettingsOpenContext.Provider value={openRequest}>
          <SettingsPage
            title={pageFor(section).title}
            description="Parent description"
            section={section}
          >
            <SettingsPageTabs page={pageFor(section)} section={section} onSelect={setSection}>
              <DemoSection />
            </SettingsPageTabs>
          </SettingsPage>
        </SettingsOpenContext.Provider>
      </div>
    );
  }

  const { container } = render(<SubpageShellHarness />);
  const scrollport = container.querySelector<HTMLElement>("[data-scroll-restoration-id]")!;
  scrollport.scrollTop = 240;

  // Overview has parent h1 and tablist.
  assert.equal(screen.getAllByRole("heading", { level: 1 }).length, 1);
  assert.equal(screen.getByRole("heading", { level: 1 }).textContent, "Web & Media");
  assert.ok(screen.getByRole("tablist"));
  fireEvent.click(screen.getByRole("button", { name: "Increment (0)" }));
  assert.equal(mountCount, 1);

  // Level 1 hides parent h1 and tablist, resets scroll, and focuses level 1 h1.
  fireEvent.click(screen.getByRole("button", { name: "Open level 1" }));
  assert.equal(screen.getAllByRole("heading", { level: 1 }).length, 1);
  const level1Heading = screen.getByRole("heading", { level: 1, name: "Level 1 list" });
  assert.equal(document.activeElement, level1Heading);
  assert.equal(screen.queryByRole("tablist"), null);
  assert.equal(scrollport.scrollTop, 0);
  assert.equal(mountCount, 1, "entering a subpage must not unmount the section");

  // Level 2 pushes onto stack, focuses level 2 h1, and preserves section state.
  scrollport.scrollTop = 180;
  fireEvent.click(screen.getByRole("button", { name: "Open level 2" }));
  assert.equal(screen.getAllByRole("heading", { level: 1 }).length, 1);
  const level2Heading = screen.getByRole("heading", { level: 1, name: "Level 2 detail" });
  assert.equal(document.activeElement, level2Heading);
  assert.equal(screen.queryByRole("tablist"), null);
  assert.equal(scrollport.scrollTop, 0);
  assert.ok(screen.getByText("Preserved: 1"));

  // Popping level 2 restores focus to level 1 trigger without clobbering it.
  fireEvent.click(screen.getByRole("button", { name: "Back to Level 1" }));
  assert.equal(screen.getByRole("heading", { level: 1 }).textContent, "Level 1 list");
  assert.equal(document.activeElement, screen.getByRole("button", { name: "Open level 2" }));

  // Popping level 1 restores overview, tablist, and focus to overview trigger.
  fireEvent.click(screen.getByRole("button", { name: "Back to Overview" }));
  assert.equal(screen.getByRole("heading", { level: 1 }).textContent, "Web & Media");
  assert.ok(screen.getByRole("tablist"));
  assert.equal(document.activeElement, screen.getByRole("button", { name: "Open level 1" }));
  assert.equal(mountCount, 1, "leaving a subpage must not unmount the section");

  // Re-selecting sidebar clears active subpage stack.
  fireEvent.click(screen.getByRole("button", { name: "Open level 1" }));
  fireEvent.click(screen.getByRole("button", { name: "Open level 2" }));
  fireEvent.click(screen.getByRole("button", { name: "Re-select sidebar" }));
  assert.equal(screen.getByRole("heading", { level: 1 }).textContent, "Web & Media");
  assert.ok(screen.getByRole("tablist"));

  // Switching section clears active subpage stack.
  fireEvent.click(screen.getByRole("button", { name: "Open level 1" }));
  fireEvent.click(screen.getByRole("button", { name: "Switch section" }));
  assert.equal(screen.getByRole("heading", { level: 1 }).textContent, "Voice & Speech");
  assert.ok(screen.getByRole("tablist"));
});

test("SettingsPageHeading defaults to a block wrapper, h1, and small p with optional descriptionId and headingRef", () => {
  const headingRef = React.createRef<HTMLHeadingElement>();
  const { container } = render(
    <SettingsPageHeading
      title="Web Search"
      description="Search current information in attended conversations."
      descriptionId="web-search-desc"
      headingId="web-search-heading"
      headingRef={headingRef}
    />,
  );
  const headingBlock = container.querySelector("div.settings-page-heading");
  assert.ok(
    headingBlock,
    "renders a div.settings-page-heading by default (not a nested header landmark)",
  );
  assert.equal(container.querySelector("header"), null);

  const heading = screen.getByRole("heading", { level: 1, name: "Web Search" });
  assert.equal(heading.id, "web-search-heading");
  assert.equal(heading.getAttribute("tabindex"), "-1");
  assert.equal(headingRef.current, heading);
  headingRef.current?.focus();
  assert.equal(document.activeElement, heading);

  const description = headingBlock.querySelector("p");
  assert.ok(description, "renders description as <p> by default");
  assert.equal(description.id, "web-search-desc");
  assert.ok(description.classList.contains("text-small"));
  assert.ok(description.classList.contains("text-secondary"));
});

const SETTINGS_TEST_CAPABILITIES: AppCapabilities = {
  ...DISABLED_APP_CAPABILITIES,
  platform: "darwin",
  computerUse: true,
  devices: true,
  botComputers: true,
  hooks: true,
  mcpServer: true,
  geminiLive: true,
  bots: true,
};

const WEB_SEARCH_SNAPSHOT = {
  settings: {
    version: 2,
    enabled: true,
    selection: { mode: "automatic", route: [], fallbackOn: ["transient", "quota"] },
    providerConfig: {},
  },
  providers: [],
  selection: { mode: "automatic", route: [], fallbackOn: ["transient", "quota"] },
  route: [],
  routeReadiness: [],
  existingAuth: {
    options: [],
    status: { targetProviderId: "openai", state: "not-consented", configured: false },
  },
};

function installSettingsIpc(handlers: Record<string, (...args: unknown[]) => unknown> = {}) {
  const calls = installBotTestIpc({
    "settings:get": () => ({}),
    "settings:set": (patch: unknown) => patch,
    "settings:getAppearanceState": () => ({ appearance: null, pending: false }),
    "shortcut:get": () => null,
    "workspaces:list": () => [],
    "chats:list": () => [],
    "app:renderer-ready": () => null,
    "browser:link-preference": () => "ask",
    "providers:list": () => [],
    // A failed Codex status read remounts the status panel on every retry.
    "providers:auth:status": () => ({
      id: "openai-codex",
      name: "OpenAI Codex",
      authName: "OpenAI (ChatGPT Plus/Pro)",
      configured: false,
      needsAttention: false,
      models: [],
    }),
    "providers:catalogStatus": () => ({ source: "bundled", fetchedAt: null }),
    "skills:list": () => [],
    "skillCatalog:list": () => [],
    "mcp:list": () => [],
    "mcp:presets": () => [],
    "mcp:liveStatus": () => [],
    "mcp:dependents": () => ({ schedules: [], bots: [] }),
    "mcp:launchApprovals": () => [],
    "hooks:list": () => null,
    "webSearch:get": () => WEB_SEARCH_SNAPSHOT,
    "localModels:list": () => [],
    "localVoice:status": () => ({ ready: true, error: null }),
    "voice:resolveProvider": () => ({ kind: "needs-setup", reason: "no-local-model" }),
    ...handlers,
  });
  const api = window.aidenAPI as unknown as Record<string, unknown>;
  api.nativeTheme = {
    getInfo: async () => ({ themeSource: "system", shouldUseDarkColors: false }),
    onChanged: () => () => undefined,
    setThemeSource: async () => undefined,
  };
  api.systemPreferences = {
    getMediaAccessStatus: async () => "granted",
    askForMediaAccess: async () => true,
  };
  return calls;
}

function SettingsRoute() {
  const search = useSearch({ strict: false }) as { section?: SettingsSection };
  return <SettingsView initialSection={search.section} />;
}

async function mountSettings(section: SettingsSection, capabilities = SETTINGS_TEST_CAPABILITIES) {
  // Earlier sidebar tests leave the compact width in place; mount these at desktop width.
  Object.defineProperty(window, "innerWidth", { value: 1280, configurable: true });
  await mountWithBotRouter(
    <WorkspaceProvider>
      <WorkspaceTerminalProvider>
        <EnvironmentPanelProvider>
          <TooltipProvider>
            <SettingsRoute />
          </TooltipProvider>
        </EnvironmentPanelProvider>
      </WorkspaceTerminalProvider>
    </WorkspaceProvider>,
    {
      initialPath: `/settings?section=${section}`,
      capabilities,
    },
  );
}

function settingsPage(): HTMLElement {
  const page = document.querySelector<HTMLElement>(".settings-page");
  assert.ok(page, "a settings page is rendered");
  return page;
}

function pageHeading() {
  const page = settingsPage();
  const headings = within(page).getAllByRole("heading", { level: 1 });
  const wrapper = page.querySelector<HTMLElement>(".settings-page-heading");
  assert.ok(wrapper, "the destination heading uses SettingsPageHeading");
  const description = wrapper.querySelector<HTMLElement>("p");
  assert.ok(description, "the destination heading renders its description as <p>");
  return { headings, wrapper, description };
}

test("SettingsPage renders the shared heading with one h1 and forwards descriptionId", () => {
  render(
    <SettingsPage
      title="Storage"
      description="See how much disk Aiden uses on this computer."
      descriptionId="storage-description"
    >
      <p>Body</p>
    </SettingsPage>,
  );
  const { headings, description } = pageHeading();
  assert.deepEqual(
    headings.map((heading) => heading.textContent),
    ["Storage"],
  );
  assert.equal(description.id, "storage-description");
  assert.ok(description.classList.contains("text-small"));
  assert.ok(description.classList.contains("text-secondary"));
  assert.ok(screen.getByText("Body"));
});

test("every Settings destination mounts one page heading wired to the shared description catalog", async () => {
  installSettingsIpc();
  const descriptions = settingsDescriptions("Mac");
  const capabilities = {
    computerUse: true,
    devices: true,
    botComputers: true,
    hooks: true,
    mcpServer: true,
    geminiLive: true,
    bots: true,
  };
  const pages = availableSettingsPages(capabilities);

  for (const page of pages) {
    for (const section of page.tabs) {
      await mountSettings(section);
      if (section === "websearch") {
        await screen.findByRole("heading", { level: 2, name: "Web Search" });
      }
      const { headings, description } = pageHeading();
      assert.deepEqual(
        headings.map((heading) => heading.textContent),
        [page.title],
        `${section} renders one destination h1`,
      );
      const owningTab = settingsTabFor(page, section);
      assert.equal(
        description.textContent,
        descriptions[owningTab],
        `${section} visible description matches the shared catalog`,
      );
      assert.ok(
        description.classList.contains("text-small"),
        `${section} description is text-small`,
      );
      assert.ok(
        description.classList.contains("text-secondary"),
        `${section} description is secondary copy`,
      );
      cleanup();
    }
  }
});

test("storage and Connections descriptions use the host noun in the rendered heading", async () => {
  installSettingsIpc();
  await mountSettings("storage");
  assert.equal(pageHeading().description.textContent, settingsDescriptions("Mac").storage);
  assert.match(pageHeading().description.textContent ?? "", /this Mac/u);
  cleanup();

  await mountSettings("remoteAccess", { ...SETTINGS_TEST_CAPABILITIES, platform: "linux" });
  assert.equal(
    pageHeading().description.textContent,
    settingsDescriptions("computer").remoteAccess,
  );
  assert.match(pageHeading().description.textContent ?? "", /this computer/u);
});

test("searching for Links opens Preferences with Appearance's description, not the anchor copy", async () => {
  installSettingsIpc();
  await mountSettings("providers");
  const search = screen.getByRole("combobox", { name: "Search settings" });
  fireEvent.change(search, { target: { value: "links" } });
  const nav = screen.getByRole("navigation", { name: "Settings" });
  fireEvent.click(within(nav).getByRole("option", { name: "Preferences: Links, Section" }));
  await waitFor(() => {
    const { headings, description } = pageHeading();
    assert.deepEqual(
      headings.map((heading) => heading.textContent),
      ["Preferences"],
    );
    assert.equal(description.textContent, settingsDescriptions("Mac").appearance);
  });
});

test("sidebar search finds Skills by load and chats and Web Search by reads", async () => {
  installSettingsIpc();
  await mountSettings("providers");
  const search = screen.getByRole("combobox", { name: "Search settings" });
  const nav = screen.getByRole("navigation", { name: "Settings" });
  for (const [term, expectedOption] of [
    ["load", "Skills & Connectors: Skills, Tab"],
    ["chats", "Skills & Connectors: Skills, Tab"],
    ["reads", "Web & Media: Web Search, Tab"],
  ] as const) {
    fireEvent.change(search, { target: { value: term } });
    assert.ok(
      within(nav).getByRole("option", { name: expectedOption }),
      `searching ${term} keeps ${expectedOption}`,
    );
  }
});

test("migrated pages keep their user-facing copy and Web Search keeps its disclosure width", async () => {
  installSettingsIpc();
  for (const [section, copy] of [
    ["providers", "Choose which AI services Aiden can use for chat."],
    ["mcp", "Connect apps and tool servers the assistant can use."],
    [
      "shortcut",
      "One command map powers the app, command palette, menus, and these controls. Global shortcuts work while Aiden is in the background.",
    ],
  ] as const) {
    await mountSettings(section);
    assert.equal(pageHeading().description.textContent, copy, `${section} keeps its copy`);
    cleanup();
  }

  await mountSettings("websearch");
  await screen.findByRole("heading", { level: 2, name: "Web Search" });
  const description = document.getElementById("web-search-master-description");
  assert.ok(description, "Web Search keeps its master description id");
  assert.equal(description.textContent, settingsDescriptions("Mac").websearch);
  assert.ok(description.classList.contains("max-w-xl"));
  assert.equal(
    screen.getByRole("switch", { name: "Allow Web Search" }).getAttribute("aria-describedby"),
    "web-search-master-description",
  );
});

test("the Transcription models subpage replaces the parent Voice & Speech h1 and tab strip", async () => {
  installSettingsIpc();
  await mountSettings("voice");
  const page = settingsPage();
  assert.deepEqual(
    within(page)
      .getAllByRole("heading", { level: 1 })
      .map((heading) => heading.textContent),
    ["Voice & Speech"],
  );
  assert.ok(within(page).getByRole("tablist"));
  fireEvent.click(await screen.findByRole("button", { name: /Manage Models/u }));
  await screen.findByRole("heading", { level: 1, name: "Transcription models" });
  assert.deepEqual(
    within(page)
      .getAllByRole("heading", { level: 1 })
      .map((heading) => heading.textContent),
    ["Transcription models"],
  );
  assert.equal(within(page).queryByRole("tablist"), null);
  fireEvent.click(screen.getByRole("button", { name: "Back to Voice" }));
  assert.deepEqual(
    within(page)
      .getAllByRole("heading", { level: 1 })
      .map((heading) => heading.textContent),
    ["Voice & Speech"],
  );
  assert.ok(within(page).getByRole("tablist"));
});
