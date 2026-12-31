import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

function source(relativePath: string): string {
  return readFileSync(new URL(relativePath, import.meta.url), "utf8");
}

function between(value: string, start: string, end: string): string {
  const startIndex = value.indexOf(start);
  const endIndex = value.indexOf(end, startIndex + start.length);
  assert.notEqual(startIndex, -1, `Missing ${start}`);
  assert.notEqual(endIndex, -1, `Missing ${end}`);
  return value.slice(startIndex, endIndex);
}

// Rendered fill/border behavior is covered by settings-unification.spec.ts.
test("text-entry focus adds no accent border or ring", () => {
  const ui = source("../components/ui-core.tsx");
  const input = between(ui, "export function Input", "type TextareaProps");
  const textarea = between(ui, "export function Textarea", "type TextProps");

  for (const control of [input, textarea]) {
    assert.doesNotMatch(control, /focus(?:-visible)?:border-focus-ring/u);
    assert.doesNotMatch(control, /focus(?:-visible)?:ring-/u);
  }
});

test("search and shortcut text-entry wrappers do not recolor their border on focus", () => {
  for (const relativePath of [
    "../components/ui-core.tsx",
    "../components/ui-split-view.tsx",
    "../main/settings-view.tsx",
    "../components/settings/web-search-settings.tsx",
    "../components/settings/mcp-settings.tsx",
    "../components/settings/shortcut-settings.tsx",
  ]) {
    assert.doesNotMatch(source(relativePath), /focus-within:border-focus-ring/u, relativePath);
  }
});

test("direct question and follow-up textareas visibly tint their containing field", () => {
  for (const component of ["ask-user-question-composer", "btw-card"]) {
    assert.match(source(`../components/${component}.tsx`), /text-entry-shell/u);
  }
  const focus = between(source("../styles.css"), ".text-entry-shell:focus-within {", "}");
  assert.match(focus, /background: var\(--surface-control-active\)/u);
  assert.doesNotMatch(focus, /border|outline|box-shadow/u);
});
