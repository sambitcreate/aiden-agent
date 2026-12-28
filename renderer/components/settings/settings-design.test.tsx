import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { registerHooks } from "node:module";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { Window } from "happy-dom";
import { localComputerNoun, runtimeComputerPlatform } from "../../shared/computer-noun";
import { SETTINGS_DESCRIPTIONS, settingsDescriptions } from "../../shared/settings-descriptions";

registerHooks({
  resolve(specifier, context, next) {
    if (specifier.endsWith(".css"))
      return { url: "data:text/javascript,export%20default%20%7B%7D", shortCircuit: true };
    return next(specifier, context);
  },
});

const { McpSettings } = await import("./mcp-settings");
const { ProvidersSettings } = await import("./providers-settings");
const { SkillsSettings } = await import("./skills-settings");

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
});

test("every settings destination uses the shared page and grouped row system", () => {
  const view = read("../../main/settings-view.tsx");
  assert.match(view, /<SettingsPage[\s\S]*<ActiveSection \/>[\s\S]*<\/SettingsPage>/u);
  assert.match(
    read("./web-search-settings.tsx"),
    /<header className="mb-5 flex[\s\S]*?Web Search[\s\S]*?Allow Web Search/u,
  );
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
  assert.match(read("./settings-sidebar.tsx"), /memory: <MemoryCardIcon/u);
  for (const path of [
    "./settings-sidebar.tsx",
    "../../main/settings-view.tsx",
    "../onboarding-flow.tsx",
    "./gemini-voice-setup-dialog.tsx",
  ]) {
    assert.doesNotMatch(read(path), /\bBrain(?:Circuit|Cog)?\b/u);
  }
});

test("Connectors, Providers, and Skills tab panels render h2 tab headers without duplicate h1 page headings", () => {
  for (const [Component, expectedTitle] of [
    [McpSettings, "Connectors"],
    [ProvidersSettings, "Connections"],
    [SkillsSettings, "Skills"],
  ] as const) {
    const markup = renderToStaticMarkup(
      createElement(QueryClientProvider, { client: new QueryClient() }, createElement(Component)),
    );
    const { document } = new Window();
    document.body.innerHTML = markup;
    assert.equal(
      document.querySelectorAll("h1").length,
      0,
      `${expectedTitle} tab panel should not duplicate the shared SettingsPage h1`,
    );
    const h2Texts = [...document.querySelectorAll("h2")].map((heading) => heading.textContent);
    assert.ok(
      h2Texts.includes(expectedTitle),
      `${expectedTitle} tab panel renders an h2 content header`,
    );
  }
});

test("SettingsSubpage renders a single focusable h1 with a back button", async () => {
  const { SettingsSubpage } = await import("./settings-page");
  const markup = renderToStaticMarkup(
    createElement(
      SettingsSubpage,
      {
        backLabel: "Back to Voice",
        onBack: () => {},
        title: "Transcription models",
        description: "Manage on-device models.",
      },
      createElement("p", null, "Body"),
    ),
  );
  const { document } = new Window();
  document.body.innerHTML = markup;
  const headings = [...document.querySelectorAll("h1")];
  assert.equal(headings.length, 1);
  assert.equal(headings[0]?.textContent, "Transcription models");
  assert.equal(headings[0]?.getAttribute("tabindex"), "-1");
  assert.match(document.querySelector("button")?.textContent ?? "", /Back to Voice/u);
});

test("settingsDescriptions names the host computer from the requested noun and platform default", () => {
  const mac = settingsDescriptions("Mac");
  const computer = settingsDescriptions("computer");
  assert.match(mac.remoteAccess, /this Mac/u);
  assert.match(mac.storage, /this Mac/u);
  assert.match(computer.remoteAccess, /this computer/u);
  assert.match(computer.storage, /this computer/u);
  assert.equal(mac.providers, computer.providers);
  assert.equal(mac.websearch, computer.websearch);
  const runtimeNoun = localComputerNoun(runtimeComputerPlatform());
  assert.equal(SETTINGS_DESCRIPTIONS.storage, settingsDescriptions(runtimeNoun).storage);
  assert.equal(SETTINGS_DESCRIPTIONS.remoteAccess, settingsDescriptions(runtimeNoun).remoteAccess);
  // happy-dom defaults to no platform evidence, so the catalog uses "computer" there.
  const { document } = new Window();
  document.body.innerHTML = `<p>${SETTINGS_DESCRIPTIONS.storage}</p>`;
  assert.match(document.body.textContent ?? "", /this (Mac|computer)/u);
});
