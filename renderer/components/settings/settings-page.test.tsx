import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import * as React from "react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import {
  availableSettingsPages,
  pageFor,
  type SettingsPageEntry,
  type SettingsSection,
} from "../../lib/settings-section";
import { CommandSystemProvider } from "../../lib/command-system";
import { SplitView, useSplitViewSidebar } from "../ui-split-view";
import { SettingsSidebar } from "./settings-sidebar";
import { SettingsPage, SettingsPageTabs } from "./settings-page";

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

test("a merged page left with one tab on this host drops the strip and takes the tab's name", () => {
  const page = availableSettingsPages({
    computerUse: true,
    devices: false,
    botComputers: false,
    hooks: true,
    mcpServer: true,
    bots: false,
  }).find((entry) => entry.id === pageFor("computerUse").id);
  assert.ok(page);
  assert.equal(page.title, "Computer Use");
  render(
    <SettingsPageTabs page={page} section="computerUse" onSelect={() => {}}>
      <p>Content for computerUse</p>
    </SettingsPageTabs>,
  );
  assert.equal(screen.queryByRole("tablist"), null);
  assert.ok(screen.getByText("Content for computerUse"));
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
  assert.equal(items.length, 11);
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
  assert.equal(document.activeElement, items[10]);
  fireEvent.keyDown(items[10]!, { key: "ArrowUp" });
  assert.equal(document.activeElement, items[9]);
  fireEvent.keyDown(items[9]!, { key: "Home" });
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
