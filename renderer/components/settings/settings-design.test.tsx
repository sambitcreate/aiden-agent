import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { registerHooks } from "node:module";
import test from "node:test";
import { createElement, type ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import {
  RouterProvider,
  createMemoryHistory,
  createRootRoute,
  createRouter,
} from "@tanstack/react-router";
import { Window } from "happy-dom";
import {
  firstMatchingSettingsSection,
  pageFor,
  SETTINGS_PAGES,
  type SettingsSection,
} from "../../shared/settings-section";
import { SETTINGS_DESCRIPTIONS, settingsDescriptions } from "../../shared/settings-descriptions";
import { queryKeys } from "../../lib/queries";
import type { WebSearchRendererSnapshot } from "../../lib/types";

registerHooks({
  resolve(specifier, context, next) {
    if (specifier.endsWith(".css"))
      return { url: "data:text/javascript,export%20default%20%7B%7D", shortCircuit: true };
    return next(specifier, context);
  },
});

const { HooksSettings } = await import("./hooks-settings");
const { McpSettings } = await import("./mcp-settings");
const { ProvidersSettings } = await import("./providers-settings");
const { SkillsSettings } = await import("./skills-settings");
const { WebSearchSettings } = await import("./web-search-settings");

const read = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");

test("Live device pickers keep chevrons on one line and truncate long device names", () => {
  const css = read("../../main/settings/settings.css");
  assert.match(
    css,
    /settings-field-control > \.live-audio-device-select\s*\{\s*flex-wrap: nowrap;/,
  );
  assert.match(
    css,
    /\.live-audio-device-select > span:first-child\s*\{[^}]*min-width: 0;[^}]*text-overflow: ellipsis;/,
  );
  assert.match(read("./live-audio-settings.tsx"), /title=\{selectedLabel\}/);
});

test("every settings destination uses the shared page and grouped row system", () => {
  const view = read("../../main/settings-view.tsx");
  assert.match(view, /<SettingsPage[\s\S]*<ActiveSection \/>[\s\S]*<\/SettingsPage>/u);
  assert.match(
    view,
    /OWN_HEADING = new Set<SettingsPageId>\(\[\s*"providers",\s*"skills",\s*"mcp",\s*"hooks",\s*"websearch",?\s*\]\)/u,
  );
  for (const page of ["appearance", "shortcut"]) {
    assert.doesNotMatch(read(`./${page}-settings.tsx`), /settings-page-heading/u);
  }
  assert.match(read("./web-search-settings.tsx"), /<SettingsPageHeading/u);
  for (const [page, title] of [
    ["about", "About"],
    ["memory", "Memory"],
    ["remote-access", "Remote Access"],
    ["scheduled-tasks", "Scheduled tasks"],
  ]) {
    assert.ok(!read(`./${page}-settings.tsx`).includes(`<FieldSet title="${title}">`));
  }
  const ui = read("../ui-core.tsx");
  assert.match(ui, /settings-group-card/u);
  assert.match(ui, /settings-field-control/u);
  const css = read("../../main/settings/settings.css");
  assert.doesNotMatch(css, /\.appearance-heading\b/u);
  assert.match(css, /--settings-card-fill:/u);
  assert.match(css, /settings-field-horizontal:has\(\.settings-field-control \[role="switch"\]\)/u);
  assert.doesNotMatch(
    css,
    /settings-field-control > \[role="switch"\][\s\S]{0,80}display:\s*flex/u,
  );
  assert.match(
    css,
    /@container settings-content \(max-width: 540px\)[\s\S]*settings-field-horizontal:has\(\.settings-field-control \[role="switch"\]\)/u,
  );
  assert.match(ui, /settings-group-card overflow-visible/u);
  assert.match(read("../../styles.css"), /outline: 2px solid var\(--focus-ring\)/u);
});

test("Memory uses an SD-card silhouette and settings/onboarding use no brain icons", () => {
  assert.match(read("../../main/settings-view.tsx"), /memory: <MemoryCardIcon/u);
  for (const path of [
    "../../main/settings-view.tsx",
    "../onboarding-flow.tsx",
    "./gemini-voice-setup-dialog.tsx",
  ]) {
    assert.doesNotMatch(read(path), /\bBrain(?:Circuit|Cog)?\b/u);
  }
});

const MINIMAL_WEB_SEARCH_SNAPSHOT: WebSearchRendererSnapshot = {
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
    status: {
      targetProviderId: "openai",
      state: "not-consented",
      configured: false,
    },
  },
};

test("all OWN_HEADING settings pages render header.settings-page-heading with text-small p copy matching the shared search catalog", async () => {
  const descriptions = settingsDescriptions("computer");

  for (const [Component, section, expectedTitle] of [
    [ProvidersSettings, "providers", "Providers"],
    [SkillsSettings, "skills", "Skills"],
    [McpSettings, "mcp", "Connectors"],
    [HooksSettings, "hooks", "Hooks"],
    [WebSearchSettings, "websearch", "Web Search"],
  ] as const) {
    const queryClient = new QueryClient();
    if (section === "websearch") {
      queryClient.setQueryData(queryKeys.webSearch, MINIMAL_WEB_SEARCH_SNAPSHOT);
    }

    let element: ReactElement;
    if (section === "websearch") {
      const rootRoute = createRootRoute({ component: Component });
      const router = createRouter({
        routeTree: rootRoute,
        history: createMemoryHistory({ initialEntries: ["/"] }),
      });
      await router.load();
      element = createElement(
        QueryClientProvider,
        { client: queryClient },
        createElement(RouterProvider, { router }),
      );
    } else {
      element = createElement(
        QueryClientProvider,
        { client: queryClient },
        createElement(Component),
      );
    }

    const markup = renderToStaticMarkup(element);
    const { document } = new Window();
    document.body.innerHTML = markup;

    const headings = [...document.querySelectorAll("h1")];
    assert.deepEqual(
      headings.map((heading) => heading.textContent),
      [expectedTitle],
      `${expectedTitle} renders a single h1`,
    );

    const header = headings[0]!.closest("header.settings-page-heading");
    assert.ok(
      header,
      `${expectedTitle} page title sits inside <header class="settings-page-heading">`,
    );

    const descriptionEl = header.querySelector("p");
    assert.ok(descriptionEl, `${expectedTitle} renders its description as <p>`);
    assert.ok(
      descriptionEl.classList.contains("text-small"),
      `${expectedTitle} description uses text-small`,
    );
    assert.equal(
      descriptionEl.textContent,
      SETTINGS_DESCRIPTIONS[section],
      `${expectedTitle} visible description matches the shared catalog`,
    );
    assert.equal(
      firstMatchingSettingsSection(
        pageFor(section),
        descriptionEl.textContent ?? "",
        (item) => descriptions[item],
      ),
      section,
      `${expectedTitle} visible description matches sidebar search`,
    );
  }

  // Every section across all 21 Settings pages is indexed by its shared description.
  for (const page of SETTINGS_PAGES) {
    for (const section of [...page.tabs, ...(page.anchors ?? [])] as SettingsSection[]) {
      assert.ok(
        firstMatchingSettingsSection(page, descriptions[section], (item) => descriptions[item]),
        `sidebar search matches ${page.id} (${section}) by its description`,
      );
    }
  }
});
