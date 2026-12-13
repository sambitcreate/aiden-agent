import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { registerHooks } from "node:module";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { Window } from "happy-dom";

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
  assert.match(
    read("./live-audio-settings.tsx"),
    /<Tooltip content=\{selectedLabel\}>\s*<SelectTrigger/u,
  );
  assert.doesNotMatch(read("./live-audio-settings.tsx"), /title=\{selectedLabel\}/u);
});

test("every settings destination uses the shared page and grouped row system", () => {
  const view = read("../../main/settings-view.tsx");
  assert.match(view, /<SettingsPage[\s\S]*<ActiveSection \/>[\s\S]*<\/SettingsPage>/u);
  for (const page of ["appearance", "shortcut", "web-search"]) {
    assert.match(read(`./${page}-settings.tsx`), /settings-page-heading/u);
  }
  assert.match(
    read("./web-search-settings.tsx"),
    /<header className="settings-page-heading flex[\s\S]*?Web Search[\s\S]*?Allow Web Search/u,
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
  assert.match(read("../../main/settings-view.tsx"), /memory: <MemoryCardIcon/u);
  for (const path of [
    "../../main/settings-view.tsx",
    "../onboarding-flow.tsx",
    "./gemini-voice-setup-dialog.tsx",
  ]) {
    assert.doesNotMatch(read(path), /\bBrain(?:Circuit|Cog)?\b/u);
  }
});

test("Connectors, Providers, and Skills settings render their title inside the shared settings page heading", () => {
  for (const [Component, expectedTitle] of [
    [McpSettings, "Connectors"],
    [ProvidersSettings, "Providers"],
    [SkillsSettings, "Skills"],
  ] as const) {
    const markup = renderToStaticMarkup(
      createElement(QueryClientProvider, { client: new QueryClient() }, createElement(Component)),
    );
    const { document } = new Window();
    document.body.innerHTML = markup;
    const headings = [...document.querySelectorAll("h1")];
    assert.deepEqual(
      headings.map((heading) => heading.textContent),
      [expectedTitle],
    );
    assert.ok(
      headings[0]!.closest(".settings-page-heading"),
      `${expectedTitle} page title sits in the shared heading`,
    );
  }
});
