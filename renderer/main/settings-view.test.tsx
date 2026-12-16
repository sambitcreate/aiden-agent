import "./bots/test-dom";
import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import {
  createMemoryHistory,
  createRootRoute,
  createRoute,
  createRouter,
  Outlet,
  RouterProvider,
  useNavigate,
} from "@tanstack/react-router";
import {
  availableSettingsPages,
  pageFor,
  parseSettingsSearch,
  resolveSettingsSection,
  settingsLocation,
  SETTINGS_SECTIONS,
  type SettingsCapabilities,
  type SettingsSection,
} from "../lib/settings-section";

registerHooks({
  resolve(specifier, context, next) {
    if (specifier.endsWith(".css"))
      return { url: "data:text/javascript,export%20default%20%7B%7D", shortCircuit: true };
    return next(specifier, context);
  },
});

const { SettingsSidebar } = await import("./settings-view");

afterEach(cleanup);

const FULL_CAPABILITIES: SettingsCapabilities = {
  computerUse: true,
  devices: true,
  botComputers: true,
  hooks: true,
  mcpServer: true,
  geminiLive: true,
  bots: true,
};

const TEST_DESCRIPTIONS = Object.fromEntries(
  SETTINGS_SECTIONS.map((id) => [
    id,
    id === "limits"
      ? "Choose how long chats stay manageable, how replies wait out usage limits, and how much chats and Bots may spend."
      : "",
  ]),
) as Record<SettingsSection, string>;

async function mountSettingsSidebar(initialSection: SettingsSection = "providers") {
  const history = createMemoryHistory({
    initialEntries: ["/", `/settings?section=${initialSection}`],
  });

  const rootRoute = createRootRoute({ component: () => <Outlet /> });
  const indexRoute = createRoute({
    getParentRoute: () => rootRoute,
    path: "/",
    component: () => <div>Home</div>,
  });
  const settingsRoute = createRoute({
    getParentRoute: () => rootRoute,
    path: "/settings",
    validateSearch: parseSettingsSearch,
    component: function SettingsSidebarRoute() {
      const navigate = useNavigate();
      const { section: requested } = settingsRoute.useSearch();
      const section = resolveSettingsSection(requested, FULL_CAPABILITIES);
      const pages = availableSettingsPages(FULL_CAPABILITIES);
      const activePage = pages.find((page) => page.id === pageFor(section).id)!;
      return (
        <SettingsSidebar
          pages={pages}
          activePage={activePage}
          section={section}
          descriptions={TEST_DESCRIPTIONS}
          onOpen={(next) => void navigate({ ...settingsLocation(next), replace: true })}
          onBack={() => history.back()}
        />
      );
    },
  });

  const router = createRouter({
    routeTree: rootRoute.addChildren([indexRoute, settingsRoute]),
    history,
  });
  await router.load();

  await act(async () => {
    render(<RouterProvider router={router} />);
  });

  const searchInput = await screen.findByLabelText("Search settings");
  return { router, history, searchInput };
}

function searchOptions(): HTMLElement[] {
  return screen.getAllByRole("option");
}

test("browse mode shows all 21 settings pages without listbox semantics or nested rows", async () => {
  const { searchInput } = await mountSettingsSidebar("providers");

  assert.equal(searchInput.getAttribute("role"), null);
  assert.equal(screen.queryByRole("listbox"), null);
  const nav = screen.getByRole("navigation", { name: "Settings" });
  const buttons = nav.querySelectorAll("button");
  assert.equal(buttons.length, 21);
});

test("searching 'open links' surfaces Links under Appearance and Enter opens it with replace navigation", async () => {
  const { router, history, searchInput } = await mountSettingsSidebar("providers");
  const initialHistoryLength = history.length;

  fireEvent.change(searchInput, { target: { value: "open links" } });

  const listbox = screen.getByRole("listbox", { name: "Settings search results" });
  assert.ok(listbox);
  assert.equal(searchInput.getAttribute("role"), null);
  assert.equal(screen.getByRole("searchbox", { name: "Search settings" }), searchInput);
  assert.equal(searchInput.getAttribute("aria-controls"), listbox.id);

  const options = searchOptions();
  assert.equal(options.length, 1);
  assert.match(options[0].textContent ?? "", /Links.*Section/u);
  assert.equal(options[0].getAttribute("aria-selected"), "true");
  assert.equal(searchInput.getAttribute("aria-activedescendant"), options[0].id);

  const liveRegion = document.querySelector('[role="status"][aria-live="polite"]');
  assert.equal(liveRegion?.textContent, "1 matching setting");

  fireEvent.keyDown(searchInput, { key: "Enter" });

  await waitFor(() => {
    assert.equal(router.state.location.search.section, "links");
  });
  assert.equal(typeof router.state.location.state.aidenSettingsAnchor, "number");
  assert.equal(
    history.length,
    initialHistoryLength,
    "opening a match replaces the settings history entry",
  );
});

test("searching 'bot' surfaces Bot bubbles, General, and Computers under Bots with MatchText highlights and arrow-key navigation", async () => {
  const { router, history, searchInput } = await mountSettingsSidebar("providers");
  const initialHistoryLength = history.length;

  fireEvent.change(searchInput, { target: { value: "bot" } });

  const options = searchOptions();
  const labels = options.map((option) => option.textContent ?? "");
  assert.ok(labels.some((text) => /Bot bubbles.*Section/u.test(text)));
  assert.ok(labels.some((text) => /General.*Tab/u.test(text)));
  assert.ok(labels.some((text) => /Computers.*Tab/u.test(text)));

  // Matched substrings are highlighted with <mark> inside the listbox.
  const marks = [...screen.getByRole("listbox").querySelectorAll("mark")].map(
    (mark) => mark.textContent,
  );
  assert.ok(marks.length >= 2);
  assert.ok(marks.every((text) => text?.toLocaleLowerCase() === "bot"));

  // Live region announces the total count of matching settings.
  const liveRegion = document.querySelector('[role="status"][aria-live="polite"]');
  assert.equal(liveRegion?.textContent, `${options.length} matching settings`);

  // Step down to Bot bubbles and open it with Enter.
  const botBubblesIndex = labels.findIndex((text) => /Bot bubbles/u.test(text));
  assert.ok(botBubblesIndex >= 0);
  for (let step = 0; step < botBubblesIndex; step += 1) {
    fireEvent.keyDown(searchInput, { key: "ArrowDown" });
  }
  assert.equal(options[botBubblesIndex].getAttribute("aria-selected"), "true");
  assert.equal(searchInput.getAttribute("aria-activedescendant"), options[botBubblesIndex].id);

  fireEvent.keyDown(searchInput, { key: "Enter" });
  await waitFor(() => {
    assert.equal(router.state.location.search.section, "botBubbles");
  });
  assert.equal(typeof router.state.location.state.aidenSettingsAnchor, "number");
  assert.equal(history.length, initialHistoryLength);

  // Step down to General and open it with Enter.
  const botsGeneralIndex = labels.findIndex((text) => /General.*Tab/u.test(text));
  assert.equal(botsGeneralIndex, botBubblesIndex + 1);
  fireEvent.keyDown(searchInput, { key: "ArrowDown" });
  assert.equal(options[botsGeneralIndex].getAttribute("aria-selected"), "true");
  fireEvent.keyDown(searchInput, { key: "Enter" });
  await waitFor(() => {
    assert.equal(router.state.location.search.section, "bots");
  });

  // Step down once more to Computers and open it with Enter.
  const botComputersIndex = labels.findIndex((text) => /Computers.*Tab/u.test(text));
  assert.equal(botComputersIndex, botsGeneralIndex + 1);
  fireEvent.keyDown(searchInput, { key: "ArrowDown" });
  assert.equal(options[botComputersIndex].getAttribute("aria-selected"), "true");
  fireEvent.keyDown(searchInput, { key: "Enter" });
  await waitFor(() => {
    assert.equal(router.state.location.search.section, "botComputers");
  });

  // End jumps to the last match, Home jumps back to the first, ArrowUp wraps to the last.
  fireEvent.keyDown(searchInput, { key: "End" });
  assert.equal(options[options.length - 1].getAttribute("aria-selected"), "true");
  fireEvent.keyDown(searchInput, { key: "Home" });
  assert.equal(options[0].getAttribute("aria-selected"), "true");
  fireEvent.keyDown(searchInput, { key: "ArrowUp" });
  assert.equal(options[options.length - 1].getAttribute("aria-selected"), "true");
});

test("searching 'connect' disambiguates Connectors and Connections with matching tabs", async () => {
  const { router, searchInput } = await mountSettingsSidebar("providers");

  fireEvent.change(searchInput, { target: { value: "connect" } });

  const listbox = screen.getByRole("listbox");
  assert.ok(listbox.textContent?.includes("MCP tools & integrations"));
  assert.ok(listbox.textContent?.includes("Paired devices & local apps"));

  const labels = searchOptions().map((option) => option.textContent ?? "");
  assert.ok(labels.some((text) => text.includes("Connectors")));
  assert.ok(labels.some((text) => /Control this device.*Tab/u.test(text)));
  assert.ok(labels.some((text) => /Control other devices.*Tab/u.test(text)));
  assert.ok(labels.some((text) => /Apps using Aiden.*Tab/u.test(text)));

  // Clicking a nested tab opens that exact tab.
  const otherAppsOption = searchOptions().find((option) =>
    (option.textContent ?? "").includes("Apps using Aiden"),
  );
  assert.ok(otherAppsOption);
  fireEvent.click(otherAppsOption);
  await waitFor(() => {
    assert.equal(router.state.location.search.section, "otherApps");
  });
});

test("pressing Escape clears the query, resets selection, blurs input, and restores browse mode", async () => {
  const { searchInput } = await mountSettingsSidebar("providers");

  searchInput.focus();
  fireEvent.change(searchInput, { target: { value: "bot" } });
  fireEvent.keyDown(searchInput, { key: "ArrowDown" });
  assert.ok(screen.getByRole("listbox"));

  fireEvent.keyDown(searchInput, { key: "Escape" });

  assert.equal((searchInput as HTMLInputElement).value, "");
  assert.equal(screen.queryByRole("listbox"), null);
  assert.equal(searchInput.getAttribute("aria-activedescendant"), null);
  assert.notEqual(document.activeElement, searchInput);

  const liveRegion = document.querySelector('[role="status"][aria-live="polite"]');
  assert.equal(liveRegion?.textContent, "");
});

test("no-match search announces 0 matching settings without duplicating visible empty-state text", async () => {
  const { searchInput } = await mountSettingsSidebar("providers");

  fireEvent.change(searchInput, { target: { value: "not-a-real-settings-section" } });

  assert.equal(screen.getByRole("searchbox", { name: "Search settings" }), searchInput);
  assert.equal(screen.getAllByText(/No settings match “not-a-real-settings-section”/u).length, 1);

  const liveRegion = document.querySelector('[role="status"][aria-live="polite"]');
  assert.equal(liveRegion?.textContent, "0 matching settings");
});
