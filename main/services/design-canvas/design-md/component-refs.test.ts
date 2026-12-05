// Confined DESIGN.md `@*.canvas.tsx` component ref extraction, two-candidate
// fallback (m-r2-4), 3-state live status (n4), and O(n) scaling (m11).

import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm, symlink, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  DESIGN_MD_COMPONENT_REF_LIMIT,
  DESIGN_MD_COMPONENT_REF_MAX_BYTES,
  extractDesignMdComponentRefs,
  resolveComponentRefWatchTargets,
  resolveDesignMdComponentRefStatus,
} from "./component-refs.js";

async function tempDir(prefix: string): Promise<string> {
  return mkdtemp(path.join(os.tmpdir(), prefix));
}

test("extractDesignMdComponentRefs parses YAML (2-space & 4-space) and prose ## Components, skipping code fences and emails", () => {
  const md = `---
title: Demo
components:
    button-primary:
        canvas: "@src/components/Button.canvas.tsx#Primary"
    card-shell:
        file: "@src/components/Card.canvas.jsx"
other:
    ignored: "@src/components/Ignored.canvas.tsx"
---

## Overview

Contact design@src/components/Email.canvas.tsx or see @src/components/OutsideSection.canvas.tsx.

## Components

### button-secondary
See \`@src/components/Button.canvas.tsx#Secondary\`.

### badge-item
Inline ref (@src/components/Badge.canvas.tsx).

\`\`\`tsx
// Fenced example must be skipped:
// @src/components/Fenced.canvas.tsx
\`\`\`

## Tokens

@src/components/AfterComponents.canvas.tsx
`;

  const refs = extractDesignMdComponentRefs(md, "DESIGN.md", ".");
  assert.deepEqual(
    refs.map((r) => ({ file: r.file, exportName: r.exportName, componentName: r.componentName })),
    [
      {
        file: "src/components/Button.canvas.tsx",
        exportName: "Primary",
        componentName: "button-primary",
      },
      {
        file: "src/components/Card.canvas.jsx",
        exportName: undefined,
        componentName: "card-shell",
      },
      {
        file: "src/components/Button.canvas.tsx",
        exportName: "Secondary",
        componentName: "button-secondary",
      },
      {
        file: "src/components/Badge.canvas.tsx",
        exportName: undefined,
        componentName: "badge-item",
      },
    ],
  );
});

test("extractDesignMdComponentRefs & resolveDesignMdComponentRefStatus handle docs/DESIGN.md relative .., m-r2-4 two-candidate fallback, and monorepo apps/web confinement", async (t) => {
  const ws = await tempDir("aiden-dm-refs-");
  t.after(async () => {
    await rm(ws, { recursive: true, force: true });
  });

  await mkdir(path.join(ws, "docs"), { recursive: true });
  await mkdir(path.join(ws, "src", "components"), { recursive: true });
  await writeFile(
    path.join(ws, "src", "components", "Button.canvas.tsx"),
    "export function Primary() { return null; }\n",
  );

  // 1) docs/DESIGN.md with BOTH @../src/components/Button.canvas.tsx AND @src/components/Button.canvas.tsx (m-r2-4)
  const docsMd = `## Components\n\n- @../src/components/Button.canvas.tsx#Primary\n- @src/components/Button.canvas.tsx#Secondary\n- @../../outside.canvas.tsx\n`;
  const docsParsed = extractDesignMdComponentRefs(docsMd, "docs/DESIGN.md", ".");
  assert.equal(docsParsed.length, 2, "escape @../../outside.canvas.tsx rejected");
  assert.deepEqual(docsParsed[0]!.candidates, ["src/components/Button.canvas.tsx"]);
  assert.deepEqual(docsParsed[1]!.candidates, [
    "docs/src/components/Button.canvas.tsx",
    "src/components/Button.canvas.tsx",
  ]);

  const docsResolved = await resolveDesignMdComponentRefStatus(ws, ".", docsParsed);
  assert.deepEqual(docsResolved, [
    { file: "src/components/Button.canvas.tsx", exportName: "Primary", status: "ok" },
    { file: "src/components/Button.canvas.tsx", exportName: "Secondary", status: "ok" },
  ]);

  // Dedupe after resolution when both @../src/components/Button.canvas.tsx and @src/components/Button.canvas.tsx resolve to the same file & export!
  const dupMd = `## Components\n\n- @../src/components/Button.canvas.tsx\n- @src/components/Button.canvas.tsx\n`;
  const dupResolved = await resolveDesignMdComponentRefStatus(
    ws,
    ".",
    extractDesignMdComponentRefs(dupMd, "docs/DESIGN.md", "."),
  );
  assert.deepEqual(dupResolved, [{ file: "src/components/Button.canvas.tsx", status: "ok" }]);

  // 2) Monorepo: workspace-root DESIGN.md with appRoot = "apps/web"
  await mkdir(path.join(ws, "apps", "web", "src"), { recursive: true });
  await writeFile(
    path.join(ws, "apps", "web", "src", "Hero.canvas.tsx"),
    "export function Hero() { return null; }\n",
  );
  const monoMd = `## Components\n\n- @apps/web/src/Hero.canvas.tsx#Hero\n- @src/Hero.canvas.tsx#Alt\n- @apps/other/src/Other.canvas.tsx\n`;
  const monoParsed = extractDesignMdComponentRefs(monoMd, "DESIGN.md", "apps/web");
  assert.equal(monoParsed.length, 2, "@apps/other/... must be rejected for appRoot apps/web");
  const monoResolved = await resolveDesignMdComponentRefStatus(ws, "apps/web", monoParsed);
  assert.deepEqual(monoResolved, [
    { file: "src/Hero.canvas.tsx", exportName: "Hero", status: "ok" },
    { file: "src/Hero.canvas.tsx", exportName: "Alt", status: "ok" },
  ]);
});

test("resolveDesignMdComponentRefStatus reports 3-state ok/missing/unreadable, enforces 256 KiB cap, symlink refusal, credential refusal, and 40-ref cap", async (t) => {
  const ws = await tempDir("aiden-dm-ref-status-");
  const outside = await tempDir("aiden-dm-ref-out-");
  t.after(async () => {
    await rm(ws, { recursive: true, force: true });
    await rm(outside, { recursive: true, force: true });
  });

  await mkdir(path.join(ws, "src"), { recursive: true });
  await writeFile(path.join(ws, "src", "Ok.canvas.tsx"), "export function Ok() { return null; }\n");
  await writeFile(
    path.join(ws, "src", "Huge.canvas.tsx"),
    "x".repeat(DESIGN_MD_COMPONENT_REF_MAX_BYTES + 16),
  );
  await writeFile(
    path.join(outside, "LinkTarget.canvas.tsx"),
    "export function L() { return null; }\n",
  );
  await symlink(
    path.join(outside, "LinkTarget.canvas.tsx"),
    path.join(ws, "src", "Linked.canvas.tsx"),
  );

  const md = [
    "## Components",
    "",
    "- @src/Ok.canvas.tsx",
    "- @src/Missing.canvas.tsx",
    "- @src/Linked.canvas.tsx",
    "- @src/Huge.canvas.tsx",
    "- @.env.canvas.tsx",
    "- @.aws/Cred.canvas.tsx",
    "- @src/api_secret.json",
  ].join("\n");

  const parsed = extractDesignMdComponentRefs(md, "DESIGN.md", ".");
  assert.equal(
    parsed.some((r) => r.rawPath.includes(".env")),
    false,
    "hidden dotfile rejected",
  );
  assert.equal(
    parsed.some((r) => r.rawPath.includes(".aws")),
    false,
    "protected credential dir rejected",
  );
  assert.equal(
    parsed.some((r) => r.rawPath.includes("api_secret")),
    false,
    "non-canvas credential file rejected",
  );

  const resolved = await resolveDesignMdComponentRefStatus(ws, ".", parsed);
  assert.deepEqual(resolved, [
    { file: "src/Ok.canvas.tsx", status: "ok" },
    { file: "src/Missing.canvas.tsx", status: "missing" },
    { file: "src/Linked.canvas.tsx", status: "unreadable" },
    { file: "src/Huge.canvas.tsx", status: "unreadable" },
  ]);

  // 40-ref cap
  const manyLines = ["## Components", ""];
  for (let i = 0; i < 60; i += 1) {
    manyLines.push(`- @src/Comp${i}.canvas.tsx`);
  }
  const manyResolved = await resolveDesignMdComponentRefStatus(
    ws,
    ".",
    extractDesignMdComponentRefs(manyLines.join("\n"), "DESIGN.md", "."),
  );
  assert.equal(manyResolved.length, DESIGN_MD_COMPONENT_REF_LIMIT);

  // Watch targets handle both existing parent and missing nested parent (overrideWait style)
  const targets = await resolveComponentRefWatchTargets(ws, ".", [
    { file: "src/Ok.canvas.tsx" },
    { file: "src/future/nested/Card.canvas.tsx" },
  ]);
  assert.deepEqual(targets, [
    { folder: "src", name: "Ok.canvas.tsx" },
    { folder: "src", name: "future" },
  ]);
});

function fastestExtract(text: string): number {
  let best = Infinity;
  for (let run = 0; run < 5; run += 1) {
    const started = performance.now();
    extractDesignMdComponentRefs(text, "DESIGN.md", ".");
    best = Math.min(best, performance.now() - started);
  }
  return best;
}

function growthExtract(make: (size: number) => string): number {
  const small = make(1_024);
  const large = make(65_536);
  extractDesignMdComponentRefs(small, "DESIGN.md", ".");
  extractDesignMdComponentRefs(large, "DESIGN.md", ".");
  return fastestExtract(large) / Math.max(fastestExtract(small), 0.05);
}

test("extractDesignMdComponentRefs scales linearly on 64 KiB adversarial lines (m11)", () => {
  const LINEAR = 1_000;
  const shapes: Array<{ name: string; make: (size: number) => string }> = [
    { name: "repeated @ signs", make: (size) => `## Components\n\n${"@".repeat(size)}\n` },
    {
      name: "long heading spaces",
      make: (size) => `##${" ".repeat(size)}Components\n\n@src/A.canvas.tsx\n`,
    },
    {
      name: "long yaml line",
      make: (size) =>
        `---\ncomponents:\n  btn: "${"a@b".repeat(Math.ceil(size / 3)).slice(0, size)}"\n---\n`,
    },
    {
      name: "unclosed fence",
      make: (size) =>
        `## Components\n\n\`\`\`\n${"@src/A.canvas.tsx ".repeat(Math.ceil(size / 18)).slice(0, size)}\n`,
    },
  ];
  for (const shape of shapes) {
    const ratio = growthExtract(shape.make);
    assert.ok(ratio < LINEAR, `${shape.name}: 64× the input took ${ratio.toFixed(1)}× as long`);
  }
});
