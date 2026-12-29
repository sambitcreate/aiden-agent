import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  copyFile,
  mkdir,
  mkdtemp,
  readdir,
  readFile,
  rm,
  symlink,
  writeFile,
} from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import process from "node:process";
import test from "node:test";
import { fileURLToPath, URL } from "node:url";
import { ESLint } from "eslint";

const PROJECT_ROOT = fileURLToPath(new URL("../", import.meta.url));
const eslint = new ESLint({
  cwd: PROJECT_ROOT,
  overrideConfigFile: path.join(PROJECT_ROOT, "eslint.config.js"),
});

async function lintRenderer(code, filePath = "renderer/components/fixture.tsx") {
  const [result] = await eslint.lintText(code, {
    filePath: path.join(PROJECT_ROOT, filePath),
  });
  return result.messages;
}

test("renderer ESLint rejects React legacy ref APIs across imports, re-exports, and React-qualified forms", async () => {
  const cases = [
    {
      label: "named forwardRef import from react",
      code: 'import { forwardRef } from "react";\nexport const fn = forwardRef;\n',
      expectedMessage: /Accept `ref` directly as a prop in React 19/u,
    },
    {
      label: "aliased forwardRef import from react",
      code: 'import { forwardRef as reactForwardRef } from "react";\nexport const fn = reactForwardRef;\n',
      expectedMessage: /Accept `ref` directly as a prop in React 19/u,
    },
    {
      label: "forwardRef re-export from react",
      code: 'export { forwardRef } from "react";\n',
      expectedMessage: /Accept `ref` directly as a prop in React 19/u,
    },
    {
      label: "React.forwardRef member access",
      code: 'import * as React from "react";\nexport const Box = React.forwardRef<HTMLDivElement>((_props, ref) => <div ref={ref} />);\n',
      expectedMessage: /Accept `ref` directly as a prop in React 19/u,
    },
    {
      label: "computed React['forwardRef'] member access",
      code: 'import * as React from "react";\nexport const Box = React["forwardRef"]<HTMLDivElement>((_props, ref) => <div ref={ref} />);\n',
      expectedMessage: /Accept `ref` directly as a prop in React 19/u,
    },
    {
      label: "destructuring forwardRef from React",
      code: 'import * as React from "react";\nconst { forwardRef } = React;\nexport const fn = forwardRef;\n',
      expectedMessage: /Accept `ref` directly as a prop in React 19/u,
    },
    {
      label: "typeof React.forwardRef",
      code: 'import * as React from "react";\nexport type Fn = typeof React.forwardRef;\n',
      expectedMessage: /Accept `ref` directly as a prop in React 19/u,
    },
    {
      label: "inline import('react').forwardRef type",
      code: 'export type Fn = typeof import("react").forwardRef;\n',
      expectedMessage: /Accept `ref` directly as a prop in React 19/u,
    },
    {
      label: "named ElementRef type import from react",
      code: 'import type { ElementRef } from "react";\nexport type DivRef = ElementRef<"div">;\n',
      expectedMessage: /deprecated `ElementRef`/u,
    },
    {
      label: "inline ElementRef type specifier from react",
      code: 'import { type ElementRef } from "react";\nexport type DivRef = ElementRef<"div">;\n',
      expectedMessage: /deprecated `ElementRef`/u,
    },
    {
      label: "ElementRef re-export from react",
      code: 'export type { ElementRef } from "react";\n',
      expectedMessage: /deprecated `ElementRef`/u,
    },
    {
      label: "React.ElementRef qualified type",
      code: 'import * as React from "react";\nexport type DivRef = React.ElementRef<"div">;\n',
      expectedMessage: /deprecated `ElementRef`/u,
    },
    {
      label: "inline import('react').ElementRef type",
      code: 'export type DivRef = import("react").ElementRef<"div">;\n',
      expectedMessage: /deprecated `ElementRef`/u,
    },
    {
      label: "named MutableRefObject type import from react",
      code: 'import type { MutableRefObject } from "react";\nexport type NumRef = MutableRefObject<number>;\n',
      expectedMessage: /deprecated `MutableRefObject`/u,
    },
    {
      label: "MutableRefObject re-export from react",
      code: 'export type { MutableRefObject } from "react";\n',
      expectedMessage: /deprecated `MutableRefObject`/u,
    },
    {
      label: "React.MutableRefObject qualified type",
      code: 'import * as React from "react";\nexport type NumRef = React.MutableRefObject<number>;\n',
      expectedMessage: /deprecated `MutableRefObject`/u,
    },
    {
      label: "inline import('react').MutableRefObject type",
      code: 'export type NumRef = import("react").MutableRefObject<number>;\n',
      expectedMessage: /deprecated `MutableRefObject`/u,
    },
  ];

  for (const { label, code, expectedMessage } of cases) {
    const messages = await lintRenderer(code);
    const restricted = messages.filter((message) => message.ruleId === "no-restricted-syntax");
    assert.equal(
      restricted.length,
      1,
      `${label}: expected 1 restricted-syntax error, got ${JSON.stringify(messages)}`,
    );
    assert.match(restricted[0].message, expectedMessage, label);
  }
});

test("renderer ESLint allows same-named non-React members, functions, imports, and types", async () => {
  const nonReactCases = [
    {
      label: "non-React adapter.forwardRef() call and property access",
      code: [
        "const adapter = { forwardRef: (value: string) => value };",
        'export const direct = adapter.forwardRef("ok");',
        'export const computed = adapter["forwardRef"]("ok");',
        "const { forwardRef } = adapter;",
        'export const destructured = forwardRef("ok");',
      ].join("\n"),
    },
    {
      label: "locally declared forwardRef helper function",
      code: [
        "function forwardRef(value: string) {",
        "  return value;",
        "}",
        'export const result = forwardRef("ok");',
      ].join("\n"),
    },
    {
      label: "non-React local imports and re-exports with matching names",
      code: [
        'import { forwardRef, type ElementRef, type MutableRefObject } from "./local-adapter";',
        'export { forwardRef, type ElementRef, type MutableRefObject } from "./local-adapter";',
        'export const forwarded = forwardRef("ok");',
        "export type LocalElement = ElementRef;",
        "export type LocalMutable = MutableRefObject<string>;",
      ].join("\n"),
    },
    {
      label: "locally declared ElementRef and MutableRefObject types",
      code: [
        "type ElementRef<T> = { node: T };",
        "interface MutableRefObject<T> { current: T }",
        'export const el: ElementRef<string> = { node: "a" };',
        "export const ref: MutableRefObject<number> = { current: 1 };",
      ].join("\n"),
    },
    {
      label: "non-React namespace qualified types and import types",
      code: [
        'import * as Adapter from "./local-adapter";',
        "export type QualifiedEl = Adapter.ElementRef;",
        "export type QualifiedMut = Adapter.MutableRefObject<number>;",
        'export type InlineEl = import("./local-adapter").ElementRef;',
        'export type InlineMut = import("./local-adapter").MutableRefObject<number>;',
        'export type InlineFn = typeof import("./local-adapter").forwardRef;',
      ].join("\n"),
    },
    {
      label: "nested object property named React with forwardRef method",
      code: [
        "const other = { React: { forwardRef: (value: string) => value } };",
        'export const result = other.React.forwardRef("ok");',
      ].join("\n"),
    },
    {
      label: "React 19 direct ref props and replacement types",
      code: [
        'import * as React from "react";',
        'import type { ComponentPropsWithRef, ComponentRef, RefObject } from "react";',
        'export type ButtonProps = React.ComponentPropsWithRef<"button"> & ComponentPropsWithRef<"button">;',
        'export type ButtonHandle = React.ComponentRef<"button"> | ComponentRef<"button">;',
        "export type ButtonRef = React.RefObject<HTMLButtonElement | null> | RefObject<HTMLButtonElement | null>;",
        "export function ActionButton({ ref, ...props }: ButtonProps) {",
        "  return <button ref={ref} {...props} />;",
        "}",
      ].join("\n"),
    },
  ];

  for (const { label, code } of nonReactCases) {
    const messages = await lintRenderer(code);
    assert.deepEqual(
      messages,
      [],
      `${label}: expected no ESLint errors, got ${JSON.stringify(messages)}`,
    );
  }
});

test("renderer ESLint bans PostHog SDK, feature-flag, and replay imports", async () => {
  for (const specifier of [
    "posthog-js",
    "posthog-js/dist/module.full.no-external",
    "posthog",
    "posthog/lib/node",
    "@posthog/feature-flags",
    "@posthog/replay/dist/index",
  ]) {
    const messages = await lintRenderer(`import "${specifier}";\n`);
    assert.ok(
      messages.some(
        (message) =>
          message.ruleId === "no-restricted-imports" && /analytics SDK/u.test(message.message),
      ),
      `${specifier}: expected the renderer analytics import ban, got ${JSON.stringify(messages)}`,
    );
  }
});

test("aiden/require-suppression-reason rejects unexplained eslint-disable and @ts-* directives", async () => {
  const failingCases = [
    {
      label: "bare eslint-disable-next-line",
      code: "// eslint-disable-next-line no-control-regex\nexport const re = /\\u0000/u;\n",
      directive: "eslint-disable-next-line",
    },
    {
      label: "bare block eslint-disable",
      code: "/* eslint-disable no-control-regex */\nexport const re = /\\u0000/u;\n/* eslint-enable no-control-regex */\n",
      directive: "eslint-disable",
    },
    {
      label: "trailing eslint-disable-line without reason",
      code: "export const re = /\\u0000/u; // eslint-disable-line no-control-regex\n",
      directive: "eslint-disable-line",
    },
    {
      label: "eslint-disable-next-line with empty trailing --",
      code: "// eslint-disable-next-line no-control-regex --   \nexport const re = /\\u0000/u;\n",
      directive: "eslint-disable-next-line",
    },
    {
      label: "bare @ts-ignore",
      code: "// @ts-ignore\nexport const value = 1;\n",
      directive: "@ts-ignore",
    },
    {
      label: "bare @ts-expect-error",
      code: "// @ts-expect-error\nexport const value = 1;\n",
      directive: "@ts-expect-error",
    },
    {
      label: "bare @ts-nocheck",
      code: "// @ts-nocheck\nexport const value = 1;\n",
      directive: "@ts-nocheck",
    },
    {
      label: "@ts-expect-error without -- separator or preceding comment",
      code: "// @ts-expect-error missing separator\nexport const value = 1;\n",
      directive: "@ts-expect-error",
    },
    {
      label: "two stacked directives without explanatory comment",
      code: "// eslint-disable-next-line no-control-regex -- first has reason\n// @ts-ignore\nexport const re = /\\u0000/u;\n",
      directive: "@ts-ignore",
    },
  ];

  for (const { label, code, directive } of failingCases) {
    const messages = await lintRenderer(code, "main/services/fixture.ts");
    const ruleHits = messages.filter(
      (message) => message.ruleId === "aiden/require-suppression-reason",
    );
    assert.equal(
      ruleHits.length,
      1,
      `${label}: expected 1 require-suppression-reason error, got ${JSON.stringify(messages)}`,
    );
    assert.match(ruleHits[0].message, new RegExp(directive, "u"), label);
  }
});

test("aiden/require-suppression-reason allows inline -- reasons and preceding-line explanations", async () => {
  const passingCases = [
    {
      label: "inline -- reason on eslint-disable-next-line",
      code: "// eslint-disable-next-line no-control-regex -- matching control characters intentionally\nexport const re = /\\u0000/u;\n",
    },
    {
      label: "inline -- reason on block eslint-disable",
      code: "/* eslint-disable no-control-regex -- matching control characters intentionally */\nexport const re = /\\u0000/u;\n/* eslint-enable no-control-regex */\n",
    },
    {
      label: "inline -- reason on eslint-disable-line",
      code: "export const re = /\\u0000/u; // eslint-disable-line no-control-regex -- matching control characters\n",
    },
    {
      label: "inline -- reason on @ts-expect-error",
      code: "// @ts-expect-error -- verifying compile-time rejection of main-only fields\nexport const value = 1;\n",
    },
    {
      label: "inline -- reason on @ts-nocheck",
      code: "// @ts-nocheck -- verbatim fixture file read as raw bytes\nexport const value = 1;\n",
    },
    {
      label: "explanatory comment on preceding line",
      code: "// Control characters are rejected intentionally by this sanitizer.\n// eslint-disable-next-line no-control-regex\nexport const re = /\\u0000/u;\n",
    },
  ];

  for (const { label, code } of passingCases) {
    const messages = await lintRenderer(code, "main/services/fixture.ts");
    const ruleHits = messages.filter(
      (message) => message.ruleId === "aiden/require-suppression-reason",
    );
    assert.deepEqual(
      ruleHits,
      [],
      `${label}: expected no require-suppression-reason errors, got ${JSON.stringify(ruleHits)}`,
    );
  }
});

test("renderer ESLint enforces react-hooks/rules-of-hooks and react-hooks/exhaustive-deps", async () => {
  const conditionalHook = await lintRenderer(
    [
      'import { useState } from "react";',
      "export function BadComponent({ flag }: { flag: boolean }) {",
      "  if (flag) {",
      "    const [count] = useState(0);",
      "    return <div>{count}</div>;",
      "  }",
      "  return null;",
      "}",
    ].join("\n"),
  );
  assert.ok(
    conditionalHook.some(
      (message) => message.ruleId === "react-hooks/rules-of-hooks" && message.severity === 2,
    ),
    `expected react-hooks/rules-of-hooks error, got ${JSON.stringify(conditionalHook)}`,
  );

  const missingDep = await lintRenderer(
    [
      'import { useEffect } from "react";',
      "export function MissingDepComponent({ value, onSync }: { value: string; onSync: (v: string) => void }) {",
      "  useEffect(() => {",
      "    onSync(value);",
      "  }, []);",
      "  return null;",
      "}",
    ].join("\n"),
  );
  assert.ok(
    missingDep.some(
      (message) => message.ruleId === "react-hooks/exhaustive-deps" && message.severity === 2,
    ),
    `expected react-hooks/exhaustive-deps error (severity 2), got ${JSON.stringify(missingDep)}`,
  );

  const mainNonReactHook = await lintRenderer(
    [
      "export function maybeUse(flag: boolean, useState: (n: number) => number) {",
      "  if (flag) return useState(0);",
      "  return 1;",
      "}",
    ].join("\n"),
    "main/services/fixture.ts",
  );
  assert.equal(
    mainNonReactHook.some((message) => message.ruleId?.startsWith("react-hooks/")),
    false,
    `react-hooks rules must stay scoped to renderer/, got ${JSON.stringify(mainNonReactHook)}`,
  );

  const validHooks = await lintRenderer(
    [
      'import { useEffect, useState } from "react";',
      "export function GoodComponent({ value }: { value: string }) {",
      "  const [label, setLabel] = useState(value);",
      "  useEffect(() => {",
      "    document.title = value;",
      "  }, [value]);",
      "  return <button onClick={() => setLabel(value)}>{label}</button>;",
      "}",
    ].join("\n"),
  );
  assert.deepEqual(validHooks, []);
});

test("TypeScript ESLint enforces flat/recommended rules while allowing underscore-prefixed unused bindings", async () => {
  const cases = [
    {
      label: "explicit any annotation",
      code: "export const value: any = 1;\n",
      ruleId: "@typescript-eslint/no-explicit-any",
    },
    {
      label: "non-reassigned let binding",
      code: "export function demo() {\n  let count = 1;\n  return count;\n}\n",
      ruleId: "prefer-const",
    },
    {
      label: "ts-nocheck directive",
      code: "// @ts-nocheck\nexport const value = 1;\n",
      ruleId: "@typescript-eslint/ban-ts-comment",
    },
    {
      label: "empty object interface",
      code: "export interface Empty {}\n",
      ruleId: "@typescript-eslint/no-empty-object-type",
    },
    {
      label: "unsafe Function type",
      code: "export type Handler = Function;\n",
      ruleId: "@typescript-eslint/no-unsafe-function-type",
    },
    {
      label: "lexical this alias",
      code: "export class Demo {\n  run() {\n    const self = this;\n    return self;\n  }\n}\n",
      ruleId: "@typescript-eslint/no-this-alias",
    },
    {
      label: "non-null assertion on optional chain",
      code: "export function read(input?: { value?: string }) {\n  return input?.value!;\n}\n",
      ruleId: "@typescript-eslint/no-non-null-asserted-optional-chain",
    },
  ];

  for (const { label, code, ruleId } of cases) {
    const messages = await lintRenderer(code, "main/services/fixture.ts");
    assert.ok(
      messages.some((message) => message.ruleId === ruleId),
      `${label}: expected ${ruleId}, got ${JSON.stringify(messages)}`,
    );
  }

  const allowed = await lintRenderer(
    "export function demo(_unusedParam: string) {\n  const _unusedLocal = 1;\n  return true;\n}\n",
    "main/services/fixture.ts",
  );
  assert.deepEqual(
    allowed,
    [],
    `underscore-prefixed unused bindings should be allowed, got ${JSON.stringify(allowed)}`,
  );
});

test("CLI ESLint bans direct @modelcontextprotocol/sdk/client imports while ACP stays exempt", async () => {
  for (const specifier of [
    "@modelcontextprotocol/sdk/client",
    "@modelcontextprotocol/sdk/client/stdio.js",
  ]) {
    const cliMessages = await lintRenderer(
      `import "${specifier}";\n`,
      "packages/cli/src/fixture.ts",
    );
    assert.ok(
      cliMessages.some(
        (message) =>
          message.ruleId === "no-restricted-imports" && /Pi's MCP client/u.test(message.message),
      ),
      `packages/cli (${specifier}): expected MCP client import ban, got ${JSON.stringify(cliMessages)}`,
    );

    const acpMessages = await lintRenderer(
      `import "${specifier}";\n`,
      "main/services/acp/fixture.ts",
    );
    assert.equal(
      acpMessages.some((message) => message.ruleId === "no-restricted-imports"),
      false,
      `main/services/acp (${specifier}) must stay exempt, got ${JSON.stringify(acpMessages)}`,
    );
  }
});

test("Node and CommonJS script globals apply to .mjs and .cjs files while AudioWorklets and design-board browser shims stay isolated", async () => {
  const mjsMessages = await lintRenderer(
    "export const env = process.env.NODE_ENV ?? Buffer.from('ok').toString('utf8');\n",
    "scripts/fixture.mjs",
  );
  assert.deepEqual(
    mjsMessages,
    [],
    `expected .mjs Node globals, got ${JSON.stringify(mjsMessages)}`,
  );

  const cjsMessages = await lintRenderer(
    'const path = require("node:path");\nmodule.exports = path.join(__dirname, process.cwd());\n',
    "scripts/fixtures/fixture.cjs",
  );
  assert.deepEqual(
    cjsMessages,
    [],
    `expected .cjs Node + CommonJS globals, got ${JSON.stringify(cjsMessages)}`,
  );

  for (const workletPath of [
    "public/gemini-live-pcm-worklet.js",
    "renderer/worklets/gemini-live-pcm-worklet.js",
  ]) {
    const workletMessages = await lintRenderer("void process.env;\n", workletPath);
    assert.ok(
      workletMessages.some((message) => message.ruleId === "no-undef"),
      `${workletPath} must not receive globals.node, got ${JSON.stringify(workletMessages)}`,
    );
  }

  const shimDirectory = new URL("../resources/design-board-runner/shims/next/", import.meta.url);
  const shimFiles = (await readdir(shimDirectory)).filter((name) => name.endsWith(".mjs"));
  assert.ok(shimFiles.length > 0, "expected design-board Next shim files");
  for (const shimFile of shimFiles) {
    const shimPath = `resources/design-board-runner/shims/next/${shimFile}`;
    const shimMessages = await lintRenderer("void process.env;\n", shimPath);
    assert.ok(
      shimMessages.some((message) => message.ruleId === "no-undef"),
      `${shimPath} must not receive globals.node, got ${JSON.stringify(shimMessages)}`,
    );
  }
});

test("packages/cli lint runs from the repository root so CLI import bans and dist ignores apply from the package cwd", async () => {
  const tempRoot = await mkdtemp(path.join(os.tmpdir(), "aiden-cli-lint-"));
  try {
    await symlink(
      path.join(PROJECT_ROOT, "node_modules"),
      path.join(tempRoot, "node_modules"),
      process.platform === "win32" ? "junction" : "dir",
    );
    await copyFile(
      path.join(PROJECT_ROOT, "eslint.config.js"),
      path.join(tempRoot, "eslint.config.js"),
    );
    const cliPackage = JSON.parse(
      await readFile(path.join(PROJECT_ROOT, "packages/cli/package.json"), "utf8"),
    );
    const cliRoot = path.join(tempRoot, "packages/cli");
    await mkdir(path.join(cliRoot, "src"), { recursive: true });
    await mkdir(path.join(cliRoot, "dist/app"), { recursive: true });
    await writeFile(
      path.join(cliRoot, "package.json"),
      JSON.stringify({
        name: "aiden-cli-lint-fixture",
        private: true,
        type: "module",
        scripts: { lint: cliPackage.scripts.lint },
      }),
    );
    await writeFile(
      path.join(cliRoot, "src/fixture.ts"),
      'import "@modelcontextprotocol/sdk/client";\n',
    );
    await writeFile(path.join(cliRoot, "dist/app/built.ts"), "export const value: any = 1;\n");

    const result = spawnSync("npm", ["run", "lint"], {
      cwd: cliRoot,
      encoding: "utf8",
      env: { ...process.env, npm_config_update_notifier: "false" },
      timeout: 60_000,
    });
    const output = `${result.stdout ?? ""}\n${result.stderr ?? ""}`;
    assert.notEqual(result.status, 0, `expected CLI lint failure, got output: ${output}`);
    assert.match(output, /Pi's MCP client/u);
    assert.match(output, /src\/fixture\.ts/u);
    assert.doesNotMatch(output, /dist\/app\/built\.ts|@typescript-eslint\/no-explicit-any/u);
  } finally {
    await rm(tempRoot, { recursive: true, force: true });
  }
});

test("renderer ESLint enforces react-hooks/rules-of-hooks", async () => {
  const cases = [
    {
      label: "hook after conditional return",
      code: [
        'import * as React from "react";',
        "export function Demo({ ready }: { ready: boolean }) {",
        "  if (!ready) return null;",
        "  const [count] = React.useState(0);",
        "  return <div>{count}</div>;",
        "}",
      ].join("\n"),
    },
    {
      label: "hook inside if branch",
      code: [
        'import { useState } from "react";',
        "export function Demo({ ready }: { ready: boolean }) {",
        "  if (ready) {",
        "    const [count] = useState(0);",
        "    return <div>{count}</div>;",
        "  }",
        "  return null;",
        "}",
      ].join("\n"),
    },
    {
      label: "hook inside loop",
      code: [
        'import { useMemo } from "react";',
        "export function Demo({ items }: { items: string[] }) {",
        "  const out: string[] = [];",
        "  for (const item of items) {",
        "    out.push(useMemo(() => item.trim(), [item]));",
        "  }",
        "  return <div>{out.join(',')}</div>;",
        "}",
      ].join("\n"),
    },
  ];

  for (const { label, code } of cases) {
    const messages = await lintRenderer(code);
    assert.ok(
      messages.some((message) => message.ruleId === "react-hooks/rules-of-hooks"),
      `${label}: expected react-hooks/rules-of-hooks error, got ${JSON.stringify(messages)}`,
    );
  }
});

test("renderer ESLint rejects hooks after conditional throws while ignoring camelCase member calls and nested functions", async () => {
  const rejectedCases = [
    {
      label: "use* hook after conditional throw in custom hook",
      code: [
        'import { useState } from "react";',
        "export function usePanel(ctx: { id: string } | null) {",
        '  if (!ctx) throw new Error("missing");',
        "  const [open] = useState(false);",
        "  return { ctx, open };",
        "}",
      ].join("\n"),
    },
    {
      label: "React.use* hook after conditional throw in component",
      code: [
        'import * as React from "react";',
        "export function Panel({ ctx }: { ctx: { id: string } | null }) {",
        '  if (!ctx) throw new Error("missing");',
        "  const ref = React.useRef<HTMLDivElement | null>(null);",
        "  return <div ref={ref}>{ctx.id}</div>;",
        "}",
      ].join("\n"),
    },
    {
      label: "hook after switch branch throw",
      code: [
        'import { useMemo } from "react";',
        'export function Panel({ mode }: { mode: "a" | "b" }) {',
        "  switch (mode) {",
        '    case "a":',
        '      throw new Error("unsupported");',
        '    case "b":',
        "      break;",
        "  }",
        "  const label = useMemo(() => mode.toUpperCase(), [mode]);",
        "  return <div>{label}</div>;",
        "}",
      ].join("\n"),
    },
  ];

  for (const { label, code } of rejectedCases) {
    const messages = await lintRenderer(code);
    assert.ok(
      messages.some(
        (message) => message.ruleId === "aiden-react-hooks/no-hooks-after-conditional-throw",
      ),
      `${label}: expected aiden-react-hooks/no-hooks-after-conditional-throw error, got ${JSON.stringify(messages)}`,
    );
  }

  const allowedCases = [
    {
      label: "camelCase member call like scheduleApi.useOwnChat after conditional throw",
      code: [
        "const scheduleApi = { useOwnChat: (id: string) => id };",
        "export function SchedulePanel({ id }: { id: string | null }) {",
        '  if (!id) throw new Error("missing");',
        "  const value = scheduleApi.useOwnChat(id);",
        "  return <div>{value}</div>;",
        "}",
      ].join("\n"),
    },
    {
      label: "nested function call after conditional throw does not cross function boundary",
      code: [
        'import * as React from "react";',
        "export function Outer({ ready }: { ready: boolean }) {",
        '  if (!ready) throw new Error("not ready");',
        "  function Inner() {",
        "    const [count] = React.useState(0);",
        "    return <span>{count}</span>;",
        "  }",
        "  return <Inner />;",
        "}",
      ].join("\n"),
    },
  ];

  for (const { label, code } of allowedCases) {
    const messages = await lintRenderer(code);
    assert.deepEqual(
      messages,
      [],
      `${label}: expected no ESLint errors, got ${JSON.stringify(messages)}`,
    );
  }
});

test("renderer ESLint enforces react-hooks/exhaustive-deps and allows valid top-level hooks", async () => {
  const missingDepMessages = await lintRenderer(
    [
      'import * as React from "react";',
      "export function Demo({ value }: { value: string }) {",
      "  const [label, setLabel] = React.useState('');",
      "  React.useEffect(() => {",
      "    setLabel(value);",
      "  }, []);",
      "  return <div>{label}</div>;",
      "}",
    ].join("\n"),
  );
  assert.ok(
    missingDepMessages.some((message) => message.ruleId === "react-hooks/exhaustive-deps"),
    `expected react-hooks/exhaustive-deps error, got ${JSON.stringify(missingDepMessages)}`,
  );

  const validMessages = await lintRenderer(
    [
      'import * as React from "react";',
      "const scheduleApi = { useOwnChat: (id: string) => id };",
      "export function usePanel(ctx: { id: string } | null) {",
      "  const [open, setOpen] = React.useState(false);",
      '  if (!ctx) throw new Error("missing");',
      "  return { id: ctx.id, open, setOpen };",
      "}",
      "export function Demo({ value }: { value: string }) {",
      "  const [label, setLabel] = React.useState('');",
      "  React.useEffect(() => {",
      "    setLabel(scheduleApi.useOwnChat(value));",
      "  }, [value]);",
      "  return <div>{label}</div>;",
      "}",
    ].join("\n"),
  );
  assert.deepEqual(
    validMessages,
    [],
    `expected no ESLint errors for valid hooks and scheduleApi.useOwnChat, got ${JSON.stringify(validMessages)}`,
  );
});

test("renderer ESLint rejects raw ResizeObserver construction while exempting renderer/lib/observe-resize.ts", async () => {
  const disallowedCases = [
    {
      label: "bare new ResizeObserver",
      code: "export const observer = new ResizeObserver(() => {});\n",
    },
    {
      label: "new window.ResizeObserver",
      code: "export const observer = new window.ResizeObserver(() => {});\n",
    },
    {
      label: "new globalThis.ResizeObserver",
      code: "export const observer = new globalThis.ResizeObserver(() => {});\n",
    },
    {
      label: "new self.ResizeObserver",
      code: "export const observer = new self.ResizeObserver(() => {});\n",
    },
    {
      label: "computed globalThis['ResizeObserver']",
      code: 'export const observer = new globalThis["ResizeObserver"](() => {});\n',
    },
  ];

  for (const { label, code } of disallowedCases) {
    const messages = await lintRenderer(code);
    const restricted = messages.filter((message) => message.ruleId === "no-restricted-syntax");
    assert.equal(
      restricted.length,
      1,
      `${label}: expected 1 restricted-syntax error, got ${JSON.stringify(messages)}`,
    );
    assert.match(restricted[0].message, /observeResize/u, label);
  }

  const exemptMessages = await lintRenderer(
    "export const observer = new ResizeObserver(() => {});\n",
    "renderer/lib/observe-resize.ts",
  );
  assert.deepEqual(exemptMessages, [], "renderer/lib/observe-resize.ts is exempt");

  const allowedMessages = await lintRenderer(
    [
      "const Custom = { ResizeObserver: class {} };",
      "export const custom = new Custom.ResizeObserver();",
      "export type Entry = ResizeObserverEntry;",
    ].join("\n"),
  );
  assert.deepEqual(
    allowedMessages,
    [],
    "non-global ResizeObserver members and type references stay allowed",
  );
});
