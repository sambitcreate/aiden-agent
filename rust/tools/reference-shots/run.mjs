/* global console, document, process, URL */
// Reference shots (master plan 5.3, design.md 3.9): renders the React component sink and
// per-package stories in headless Playwright Chromium (never a window) through Vite on
// 127.0.0.1, under the golden render contract, and writes for every story and variant
//   rust/parity/reference/<shard>/<story>/<variant>/{reference.png, rects.json, tree.json}
//
//   node rust/tools/reference-shots/run.mjs [--shard design] [--story KEY] [--variant aiden-light-14]
//
// Run from the repo root. Never downloads anything: Playwright's Chromium must already be
// installed (`npx playwright install chromium` is the developer's call, not this tool's).

import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";

import { chromium } from "playwright";
import { createServer } from "vite";

import { installApiStub, readFixture } from "./lib/api-stub.mjs";
import { axTreeOf } from "./lib/ax-tree.mjs";
import { appearanceSeed, readContract, repoRoot, variants } from "./lib/contract.mjs";
import { referenceShotsConfig } from "./vite.config.mjs";

const { values: args } = parseArgs({
  options: {
    shard: { type: "string", default: "design" },
    story: { type: "string" },
    variant: { type: "string" },
  },
});

const contract = readContract();
const storiesDir = path.join(repoRoot, "rust/tools/reference-shots/stories", args.shard);
const manifests = readdirSync(storiesDir)
  .filter((f) => f.endsWith(".golden.json"))
  .sort()
  .map((f) => JSON.parse(readFileSync(path.join(storiesDir, f), "utf8")))
  .filter((m) => !args.story || m.story === args.story);
const selectedVariants = variants(contract).filter((v) => !args.variant || v.name === args.variant);
if (manifests.length === 0 || selectedVariants.length === 0) {
  throw new Error(`nothing to capture for shard=${args.shard} story=${args.story ?? "*"} variant=${args.variant ?? "*"}`);
}

const executable = chromium.executablePath();
if (!existsSync(executable)) {
  throw new Error(`Playwright Chromium is not installed (${executable}); this tool never downloads browsers.`);
}

const xpathLiteral = (text) => (text.includes("'") ? `concat('${text.split("'").join(`', "'", '`)}')` : `'${text}'`);

/** The case element: a `SinkCase` by its title, or the manifest's selector. */
function caseLocator(page, manifest) {
  if (manifest.case.selector) return page.locator(manifest.case.selector).first();
  const title = xpathLiteral(manifest.case.title);
  return page.locator(`xpath=//div[contains(concat(' ', normalize-space(@class), ' '), ' bg-well ')][*[1][normalize-space(.)=${title}]]`).first();
}

async function capture(page, manifest, variant) {
  const box = caseLocator(page, manifest);
  await box.waitFor({ state: "visible" });
  await box.evaluate((el, width) => {
    el.style.width = `${width}px`;
    el.style.maxWidth = `${width}px`;
    el.style.flex = "none";
    // A grid row stretches its cases to the tallest one; a story is its own height.
    el.style.alignSelf = "start";
    el.setAttribute("data-reference-shot", "");
  }, contract.caseWidth);
  // A case taller than the contract viewport (the settings page) would be captured past the
  // viewport's edge, where Chromium leaves parts of it unpainted. Grow the viewport to hold the
  // whole case for the shot, then put the contract size back. Layout does not change: the case
  // width is pinned and nothing in the sink sizes to the viewport height.
  const caseHeight = await box.evaluate((el) => el.getBoundingClientRect().height);
  const margin = 64;
  const grown = Math.ceil(caseHeight) + 2 * margin > contract.viewport.height;
  if (grown) await page.setViewportSize({ width: contract.viewport.width, height: Math.ceil(caseHeight) + 2 * margin });
  await box.scrollIntoViewIfNeeded();
  const dir = path.join(repoRoot, "rust/parity/reference", args.shard, manifest.story, variant.name);
  mkdirSync(dir, { recursive: true });
  await box.screenshot({ path: path.join(dir, contract.files.png), animations: "disabled", caret: "hide" });
  if (grown) await page.setViewportSize(contract.viewport);
  const rects = await box.evaluate((el, keys) => {
    const origin = el.getBoundingClientRect();
    const out = {};
    for (const [key, { selector }] of keys) {
      const target = selector === ":scope" ? el : el.querySelector(selector);
      if (!target) continue;
      const r = target.getBoundingClientRect();
      out[key] = { x: r.x - origin.x, y: r.y - origin.y, width: r.width, height: r.height };
    }
    return out;
  }, Object.entries(manifest.rects));
  writeFileSync(path.join(dir, contract.files.rects), `${JSON.stringify(rects, null, 2)}\n`);
  const tree = await axTreeOf(page);
  writeFileSync(path.join(dir, contract.files.tree), `${JSON.stringify(tree, null, 2)}\n`);
  await box.evaluate((el) => {
    el.removeAttribute("data-reference-shot");
    el.style.width = "";
    el.style.maxWidth = "";
    el.style.flex = "";
    el.style.alignSelf = "";
  });
}

async function assertMounted(page, variant) {
  const state = await page.evaluate(() => ({
    reduceMotion: document.documentElement.dataset.reduceMotion,
    theme: document.documentElement.dataset.theme,
  }));
  if (state.reduceMotion !== "true" || state.theme !== variant.preset) {
    throw new Error(`${variant.name}: sink mounted with data-reduce-motion=${state.reduceMotion} data-theme=${state.theme}`);
  }
}

const server = await createServer(referenceShotsConfig(repoRoot));
await server.listen();
const origin = server.resolvedUrls?.local.find((url) => url.includes("127.0.0.1"));
if (!origin) throw new Error("Vite did not bind 127.0.0.1");
const browser = await chromium.launch({ headless: true });
let written = 0;
try {
  for (const variant of selectedVariants) {
    const context = await browser.newContext({
      viewport: contract.viewport,
      deviceScaleFactor: contract.deviceScaleFactor,
      reducedMotion: "reduce",
      colorScheme: variant.mode,
    });
    // Only the local Vite origin: anything else is a bug in a story, not a reason to go online.
    await context.route(/^(?!http:\/\/127\.0\.0\.1[:/]|data:|blob:)/u, (route) => route.abort());
    const page = await context.newPage();
    await page.addInitScript(installApiStub, {
      fixture: readFixture(args.shard, "component-sink"),
      storageKey: contract.storageKey,
      appearance: appearanceSeed(variant),
    });
    await page.goto(new URL("component-sink.html", origin).href, { waitUntil: "networkidle" });
    await page.locator("[data-sink]").first().waitFor();
    // The opaque window base under everything, and the sink's sticky toolbar out of the way of
    // element screenshots (it would cover a scrolled-to case).
    await page.addStyleTag({
      content: `html, body { background: ${variant.base} !important; } header.sticky { position: static !important; }`,
    });
    await assertMounted(page, variant);
    await page.evaluate(() => document.fonts.ready);
    for (const manifest of manifests) {
      await capture(page, manifest, variant);
      written += 1;
    }
    await context.close();
    console.log(`reference-shots: ${variant.name} (${manifests.length} stories)`);
  }
} finally {
  await browser.close();
  await server.close();
}
console.log(`reference-shots: wrote ${written} story captures under rust/parity/reference/${args.shard}`);
process.exitCode = 0;
