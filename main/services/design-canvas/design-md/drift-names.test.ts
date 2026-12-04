// The names drift matches by are the ones @google/design.md 0.4.0 writes
// (design mode v2 Phase 5a, S222, S254). This runs the real worker's
// `css-vars` and `css-tailwind` exports and checks that every variable they
// declare maps back to the token it came from through `cssNamesFor`, so a
// later pin that renames a prefix fails here instead of silently missing
// drift.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import { cssNamesFor } from "../../../../renderer/shared/design-canvas/code-drift.js";
import {
  runDesignMdWorker,
  type DesignMdExportFormat,
  type DesignMdLintResult,
} from "./lint-client.js";

const here = path.dirname(fileURLToPath(import.meta.url));
const valid = readFileSync(path.join(here, "fixtures", "valid.md"), "utf8");

const full = `---
name: Drift names
colors:
  primary: "#1A1C1E"
  on-surface: "#FFFFFF"
rounded:
  sm: 4px
  md: 8px
spacing:
  sm: 8px
  md: 16px
typography:
  body:
    fontFamily: Inter
    fontSize: 16px
    fontWeight: 600
    lineHeight: "1.5"
    letterSpacing: 0.02em
  label-lg:
    fontFamily: Inter
    fontSize: 14px
    lineHeight: "20px"
---

## Overview

Tokens of every kind drift checks.
`;

const dark = `---
name: Dark group
colors:
  primary: "#1A1C1E"
  dark:
    primary: "#F5F5F5"
---

## Overview

A dark group.
`;

const PARTS = ["fontSize", "lineHeight", "letterSpacing", "fontWeight", "fontFamily"] as const;

async function paths(content: string): Promise<string[]> {
  const outcome = await runDesignMdWorker({ op: "lint", content });
  assert.equal(outcome.ok, true);
  return (outcome as { ok: true; result: DesignMdLintResult }).result.symbols.map(([key]) => key);
}

async function declared(content: string, format: DesignMdExportFormat): Promise<string[]> {
  const outcome = await runDesignMdWorker({ op: "export", content, format });
  assert.equal(outcome.ok, true);
  const result = (outcome as { ok: true; result: { success: boolean; text?: string } }).result;
  assert.equal(result.success, true, `${format}: ${JSON.stringify(result)}`);
  return [...(result.text ?? "").matchAll(/^\s*(--[A-Za-z0-9-]+)\s*:/gmu)].map(
    (match) => match[1]!,
  );
}

/** Every token path (and typography part) whose `cssNamesFor` includes `name`. */
function owners(name: string, tokenPaths: readonly string[]): string[] {
  return tokenPaths.flatMap((tokenPath) =>
    tokenPath.startsWith("typography.")
      ? PARTS.filter((part) => cssNamesFor(tokenPath, part).includes(name)).map(
          (part) => `${tokenPath}.${part}`,
        )
      : cssNamesFor(tokenPath).includes(name)
        ? [tokenPath]
        : [],
  );
}

for (const [label, content, formats] of [
  ["a fixture of every kind", full, ["css-vars", "css-tailwind"]],
  ["fixtures/valid.md", valid, ["css-vars", "css-tailwind"]],
  ["a colors.dark group", dark, ["css-vars"]],
] as const) {
  test(`every name the real exports declare maps back to its token through cssNamesFor: ${label}`, async () => {
    const tokenPaths = await paths(content);
    for (const format of formats) {
      const names = await declared(content, format);
      assert.ok(names.length >= 2, `${format} declared ${names.join(", ")}`);
      for (const name of names) {
        assert.equal(
          owners(name, tokenPaths).length,
          1,
          `${format} ${name} → ${owners(name, tokenPaths).join(", ") || "nothing"}`,
        );
      }
    }
  });
}

test("the exports cover every typography part drift compares, and valid.md's weight name", async () => {
  const tailwind = await declared(full, "css-tailwind");
  for (const name of [
    "--text-body",
    "--leading-body",
    "--tracking-body",
    "--font-weight-body",
    "--font-body",
    "--radius-md",
    "--spacing-md",
    "--color-primary",
  ]) {
    assert.ok(tailwind.includes(name), `${name} in ${tailwind.join(", ")}`);
  }
  assert.ok((await declared(valid, "css-tailwind")).includes("--font-weight-body"));
  const vars = await declared(dark, "css-vars");
  assert.deepEqual(owners("--color-dark-primary", await paths(dark)), ["colors.dark.primary"]);
  assert.ok(vars.includes("--color-dark-primary"));
});
