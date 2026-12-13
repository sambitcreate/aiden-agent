import assert from "node:assert/strict";
import path from "node:path";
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
    missingDep.some((message) => message.ruleId === "react-hooks/exhaustive-deps"),
    `expected react-hooks/exhaustive-deps diagnostic, got ${JSON.stringify(missingDep)}`,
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
