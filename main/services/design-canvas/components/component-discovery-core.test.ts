// JSX-safe static top-level-export scanner (design mode v2 Phase 6a, S391, S405, B1).

import assert from "node:assert/strict";
import test from "node:test";
import { scanCanvasFile } from "./component-discovery-core.js";

test("extracts uppercase function, const/let/var, export list, and re-export cards", () => {
  const source = `
    import React from "react";
    export function Primary() { return <button>Primary</button>; }
    export const Secondary = () => <button>Secondary</button>;
    export let Tertiary = () => <button>Tertiary</button>;
    const internal = () => <button>Outline</button>;
    export { Destructive, internal as Outline };
    export { Foo as Bar, Baz } from "./other";
  `;
  const result = scanCanvasFile(source);
  assert.equal(result.status, "ok");
  assert.deepEqual(
    result.cards.map((c) => c.exportName),
    ["Primary", "Secondary", "Tertiary", "Destructive", "Outline", "Bar", "Baz"],
  );
});

test("skips default, async function, class, type/interface/enum, namespace, wildcard, and lowercase exports", () => {
  const source = `
    export default function DefaultCard() { return <div />; }
    export async function AsyncCard() { return <div />; }
    export class ClassCard { render() { return <div />; } }
    export type CardProps = { label: string };
    export interface CardMeta { width: number }
    export enum Size { Small, Large }
    export * from "./reexports";
    export * as All from "./reexports";
    export type { TypeOnly } from "./types";
    export { type SkippedType, RealCard };
    export function helper() { return 1; }
    export const meta = { width: 320, height: 180 };
    export function Kept() { return <button>OK</button>; }
  `;
  const result = scanCanvasFile(source);
  assert.equal(result.status, "ok");
  assert.deepEqual(
    result.cards.map((c) => c.exportName),
    ["RealCard", "Kept"],
  );
});

test("handles JSX apostrophes, unclosed quotes, backticks, URLs, regexes, templates, and comments without dropping exports (B1)", () => {
  const source = `
    // Leading comment with "unclosed quote and 'apostrophe
    /* Block comment with export function Fake() {} */
    const re = /'/g;
    const tpl = \`hello \${1 + 2} export function AlsoFake() {}\`;
    export function First() {
      const x = /export function Nope() {}/;
      return (
        <section>
          <p>Don't miss this — You're in!</p>
          <q>"Hi</q>
          <p>Use \`backticks\` and visit http://example.com/a/b</p>
          <button onClick={() => /'/.test("a")}>Click</button>
        </section>
      );
    }
    const generic = <T,>(x: T) => <>{String(x)} — Don't break</>;
    const genericExt = <T extends string>(x: T) => <span>{x}'s</span>;
    export const Second = () => (
      <>
        <p>It's still working "fine"</p>
      </>
    );
  `;
  const result = scanCanvasFile(source);
  assert.equal(result.status, "ok");
  assert.deepEqual(
    result.cards.map((c) => c.exportName),
    ["First", "Second"],
  );
});

test("parses static meta object clamped to 120-4000 x 80-4000 and ignores dynamic meta", () => {
  const staticRes = scanCanvasFile(`
    export const meta = { width: 320, height: 180, title: "Buttons" };
    export function Primary() { return <button>Go</button>; }
  `);
  assert.equal(staticRes.status, "ok");
  assert.deepEqual(staticRes.meta, { width: 320, height: 180, title: "Buttons" });
  assert.deepEqual(staticRes.cards, [{ exportName: "Primary", width: 320, height: 180 }]);

  const clamped = scanCanvasFile(`
    export const meta = { width: 50, height: 9999, title: "Clamped\\nTitle" };
    export function Small() { return <div />; }
  `);
  assert.equal(clamped.status, "ok");
  assert.equal(clamped.meta?.width, 120);
  assert.equal(clamped.meta?.height, 4000);
  assert.equal(clamped.meta?.title, "Clamped Title");

  const dynamic = scanCanvasFile(`
    const W = 500;
    export const meta = { width: W, height: computeHeight(), title: prefix + "x" };
    export function Dynamic() { return <div />; }
  `);
  assert.equal(dynamic.status, "ok");
  assert.deepEqual(dynamic.cards, [{ exportName: "Dynamic" }]);
  assert.equal(dynamic.meta?.width, undefined);
  assert.equal(dynamic.meta?.height, undefined);
  assert.equal(dynamic.meta?.title, undefined);
});

test("returns unreadable on unclosed strings, comments, braces, or malformed export syntax", () => {
  for (const broken of [
    `export function Broken() { const s = "unclosed; return <div />; }`,
    `/* unclosed comment\nexport function Never() {}`,
    `export function Unbalanced() { return <div />;`,
    `export { MissingClose`,
    `export const = 123;`,
  ]) {
    const result = scanCanvasFile(broken);
    assert.equal(result.status, "unreadable", broken);
  }
});

test("caps at 40 exports per file, skips ALL_CAPS constants, and handles 256 KiB adversarial unclosed `<a` and 2,000-deep JSX nesting in linear time without throwing (Main M5, m8, n6)", () => {
  const many = Array.from({ length: 50 }, (_, i) => `export function Card${i}() { return <p>Don't</p>; }`).join("\n");
  const capped = scanCanvasFile(many);
  assert.equal(capped.status, "ok");
  assert.equal(capped.cards.length, 40);
  assert.equal(capped.cards[0]!.exportName, "Card0");
  assert.equal(capped.cards[39]!.exportName, "Card39");

  // Main n6: ALL_CAPS constant bindings are skipped while PascalCase components & single-letter functions work
  const withConstants = scanCanvasFile(`
    export const COLORS = { primary: "#000" };
    export const MAX_WIDTH = 400;
    export function CTA() { return <button>Go</button>; }
    export const Primary = () => <button>Primary</button>;
  `);
  assert.equal(withConstants.status, "ok");
  assert.deepEqual(
    withConstants.cards.map((c) => c.exportName),
    ["CTA", "Primary"],
  );

  // Main M5: 256 KiB repeated unclosed `<a` (previously 43s O(n^2) hang) finishes in linear time
  const unclosed256k = "x=<a ".repeat(52_429);
  assert.ok(unclosed256k.length >= 256 * 1024);
  const t0 = performance.now();
  const unclosedRes = scanCanvasFile(unclosed256k);
  const unclosedMs = performance.now() - t0;
  assert.equal(unclosedRes.status, "unreadable");
  assert.ok(unclosedMs < 1000, `expected linear-time scan of 256 KiB unclosed '<a', took ${unclosedMs.toFixed(1)}ms`);

  // Main M5 + m8: 2,000-deep nested JSX attribute expressions never throw RangeError
  const depth = 2000;
  const deepNested = `export function Deep() { return ${"<A attr={".repeat(depth)}1${"} />".repeat(depth)}; }`;
  const deepRes = scanCanvasFile(deepNested);
  assert.equal(deepRes.status, "unreadable");

  // Valid 256 KiB file with tricky JSX text also finishes quickly
  const validUnit = `export function A() { return <p>${"Don't \" ` http://x ".repeat(10)}</p>; }\n`;
  const valid256k = validUnit.repeat(1200);
  assert.ok(valid256k.length >= 256 * 1024);
  const t1 = performance.now();
  const validRes = scanCanvasFile(valid256k);
  const validMs = performance.now() - t1;
  assert.equal(validRes.status, "ok");
  assert.deepEqual(validRes.cards.map((c) => c.exportName), ["A"]);
  assert.ok(validMs < 1000, `expected linear-time scan of 256 KiB valid JSX, took ${validMs.toFixed(1)}ms`);
});
