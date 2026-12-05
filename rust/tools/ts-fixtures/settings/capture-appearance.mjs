/* global console, document, process, URL */
// The React reference for Settings → Appearance (`stories/settings/appearance-page.jsx`):
// renders the real `AppearanceSettings` in headless Playwright Chromium (never a window) through
// the reference-shots Vite server on 127.0.0.1, under the golden render contract, and writes
//   rust/parity/reference/settings/appearance-page/<variant>/{tree.json, rects.json, react.png}
// `tree.json` is what the Rust golden compares against. The PNG is named `react.png`, not
// `reference.png`: the Rust render is the page alone and is checked by tree, not by pixels,
// until the whole page (Links, Quick Chat, Inline visuals) is drawn.
//
//   node rust/tools/ts-fixtures/settings/capture-appearance.mjs [--variant aiden-light-14]
//
// Run from the repo root. Never downloads anything: Playwright's Chromium must already be
// installed. Every request off 127.0.0.1 is aborted.

import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";

import { chromium } from "playwright";
import { createServer } from "vite";

import { installApiStub, readFixture } from "../../reference-shots/lib/api-stub.mjs";
import { axTreeOf } from "../../reference-shots/lib/ax-tree.mjs";
import { appearanceSeed, readContract, repoRoot, variants } from "../../reference-shots/lib/contract.mjs";
import { referenceShotsConfig } from "../../reference-shots/vite.config.mjs";

const SHARD = "settings";
const { values: args } = parseArgs({ options: { variant: { type: "string" } } });
const manifest = JSON.parse(
  readFileSync(path.join(repoRoot, "rust/tools/reference-shots/stories/settings/appearance-page.golden.json"), "utf8"),
);
const contract = readContract();
// Light and dark Aiden only: the Rust goldens render those two.
const selected = variants(contract).filter(
  (v) => (args.variant ? v.name === args.variant : ["aiden-light-14", "aiden-dark-14"].includes(v.name)),
);
if (selected.length === 0) throw new Error(`no variant ${args.variant}`);

const executable = chromium.executablePath();
if (!existsSync(executable)) {
  throw new Error(`Playwright Chromium is not installed (${executable}); this tool never downloads browsers.`);
}

const server = await createServer(referenceShotsConfig(repoRoot));
await server.listen();
const origin = server.resolvedUrls?.local.find((url) => url.includes("127.0.0.1"));
if (!origin) throw new Error("Vite did not bind 127.0.0.1");
const browser = await chromium.launch({ headless: true });
try {
  for (const variant of selected) {
    const context = await browser.newContext({
      viewport: contract.viewport,
      deviceScaleFactor: contract.deviceScaleFactor,
      reducedMotion: "reduce",
      colorScheme: variant.mode,
    });
    await context.route(/^(?!http:\/\/127\.0\.0\.1[:/]|data:|blob:)/u, (route) => route.abort());
    const page = await context.newPage();
    await page.addInitScript(installApiStub, {
      fixture: readFixture(SHARD, manifest.story),
      storageKey: contract.storageKey,
      appearance: appearanceSeed(variant),
    });
    const url = new URL("/__reference-story.html", origin);
    url.searchParams.set("shard", SHARD);
    url.searchParams.set("story", manifest.story);
    await page.goto(url.href, { waitUntil: "networkidle" });
    // Hydrated: the page drops aria-busy once the stored appearance is read.
    await page.locator('.appearance-page[aria-busy="false"]').waitFor();
    await page.addStyleTag({ content: `html, body { background: ${variant.base} !important; }` });
    await page.evaluate(() => document.fonts.ready);
    const box = page.locator(manifest.case.selector).first();
    await box.evaluate((el) => el.setAttribute("data-reference-shot", ""));
    const height = await box.evaluate((el) => el.getBoundingClientRect().height);
    if (Math.ceil(height) + 128 > contract.viewport.height) {
      await page.setViewportSize({ width: contract.viewport.width, height: Math.ceil(height) + 128 });
    }
    const dir = path.join(repoRoot, "rust/parity/reference", SHARD, manifest.story, variant.name);
    mkdirSync(dir, { recursive: true });
    await box.screenshot({ path: path.join(dir, "react.png"), animations: "disabled", caret: "hide" });
    const rects = await box.evaluate((el) => {
      const r = el.getBoundingClientRect();
      return { case: { x: 0, y: 0, width: r.width, height: r.height } };
    });
    writeFileSync(path.join(dir, contract.files.rects), `${JSON.stringify(rects, null, 2)}\n`);
    writeFileSync(path.join(dir, contract.files.tree), `${JSON.stringify(await axTreeOf(page), null, 2)}\n`);
    await context.close();
    console.log(`capture-appearance: ${variant.name}`);
  }
} finally {
  await browser.close();
  await server.close();
}
process.exitCode = 0;
