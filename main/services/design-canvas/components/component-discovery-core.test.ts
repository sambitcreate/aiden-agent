// JSX-safe static top-level-export scanner (design mode v2 Phase 6a, S391, S405, B1).

import assert from "node:assert/strict";
import test from "node:test";
import { scanCanvasFile, scanCanvasFileWithStatsForTests } from "./component-discovery-core.js";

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
  const many = Array.from(
    { length: 50 },
    (_, i) => `export function Card${i}() { return <p>Don't</p>; }`,
  ).join("\n");
  const capped = scanCanvasFile(many);
  assert.equal(capped.status, "ok");
  assert.equal(capped.cards.length, 40);
  assert.equal(capped.cards[0]!.exportName, "Card0");
  assert.equal(capped.cards[39]!.exportName, "Card39");

  // Main n6 + n2-R2: ALL_CAPS data constants skipped while acronym arrow/HOC components (CTA, FAQ) stay
  const withConstants = scanCanvasFile(`
    export const COLORS = { primary: "#000" };
    export const MAX_WIDTH = 400;
    export const SIZES = ["sm", "lg"];
    export const LABEL = "Hi";
    export const CTA = () => <button>Go</button>;
    export const FAQ = memo(() => <section>Q&A</section>);
    export const Primary = () => <button>Primary</button>;
  `);
  assert.equal(withConstants.status, "ok");
  assert.deepEqual(
    withConstants.cards.map((c) => c.exportName),
    ["CTA", "FAQ", "Primary"],
  );

  // Main M5 + n3-R2: 256 KiB repeated unclosed `<a` (previously 43s O(n^2)) stays strictly linear in step count
  const unclosed256k = "x=<a ".repeat(52_429);
  assert.ok(unclosed256k.length >= 256 * 1024);
  const unclosedStats = scanCanvasFileWithStatsForTests(unclosed256k);
  assert.equal(unclosedStats.result.status, "unreadable");
  assert.ok(
    unclosedStats.steps <= unclosed256k.length * 4,
    `expected linear step count for unclosed '<a', got ${unclosedStats.steps} for ${unclosed256k.length} chars`,
  );

  // Main m2-R2 + n3-R2: 256 KiB repeated `export const meta\n` stays strictly linear in step count (no quadratic export lookahead)
  const repeatedMeta256k = "export const meta\n".repeat(14_600);
  assert.ok(repeatedMeta256k.length >= 256 * 1024);
  const metaStats = scanCanvasFileWithStatsForTests(repeatedMeta256k);
  assert.equal(metaStats.result.status, "ok");
  assert.ok(
    metaStats.steps <= repeatedMeta256k.length * 4,
    `expected linear step count for repeated 'export const meta', got ${metaStats.steps} for ${repeatedMeta256k.length} chars`,
  );

  // Main M5 + m8: 2,000-deep nested JSX attribute expressions never throw RangeError
  const depth = 2000;
  const deepNested = `export function Deep() { return ${"<A attr={".repeat(depth)}1${"} />".repeat(depth)}; }`;
  const deepStats = scanCanvasFileWithStatsForTests(deepNested);
  assert.equal(deepStats.result.status, "unreadable");
  assert.ok(deepStats.steps <= deepNested.length * 4);

  // Valid 256 KiB file with tricky JSX text also stays strictly linear
  const validUnit = `export function A() { return <p>${"Don't \" ` http://x ".repeat(10)}</p>; }\n`;
  const valid256k = validUnit.repeat(1200);
  assert.ok(valid256k.length >= 256 * 1024);
  const validStats = scanCanvasFileWithStatsForTests(valid256k);
  assert.equal(validStats.result.status, "ok");
  assert.deepEqual(
    validStats.result.cards.map((c) => c.exportName),
    ["A"],
  );
  assert.ok(validStats.steps <= valid256k.length * 4);
});
