/* global process, console, document, window, URL */
// A walk through Electron's real app for comparing pages by eye: every stop of
// `stories/look/tour.json` opens the app at a route, clicks its way to a page or dialog and writes
// one picture of the window. Nothing here is a golden reference: no rects, no tree, no contract
// check. The Rust side of the walk is `apps/aiden-desktop/tests/e2e/look`.
//
//   node rust/tools/reference-shots/tour.mjs --out DIR [--only REGEX] [--theme light|dark]
//
// Run it from the root of the Electron checkout to be pictured (it needs that checkout's
// node_modules and renderer/). Headless Chromium on 127.0.0.1 only.
//
// A stop: { name, path, size?, channels?, notifications?, steps? }. `channels` adds to
// rust/parity/fixtures/look/stories/app.json; steps are those of lib/stories.mjs. A channel nobody
// answered is printed, because the page then shows an error a person would not see.

import { mkdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";

import { chromium } from "playwright";
import { createServer } from "vite";

import { installApiStub, readFixture, stubOptions } from "./lib/api-stub.mjs";
import { appearanceSeed, chromiumLaunchOptions, readContract, repoRoot } from "./lib/contract.mjs";
import { parseSize, runStep, settle, storyVariants, trackRequests } from "./lib/stories.mjs";
import { referenceShotsConfig } from "./vite.config.mjs";

const { values: args } = parseArgs({
  options: { out: { type: "string" }, only: { type: "string" }, theme: { type: "string" } },
});
if (!args.out) throw new Error("--out DIR is needed");
mkdirSync(args.out, { recursive: true });

const tour = JSON.parse(readFileSync(path.join(import.meta.dirname, "stories/look/tour.json"), "utf8"));
const fixture = readFixture("look", "app", { required: true });
const contract = readContract();
const only = args.only ? new RegExp(args.only, "u") : null;
const stops = tour.stops.filter((stop) => !only || only.test(stop.name));
const themes = storyVariants(contract).filter((variant) => !args.theme || variant.mode === args.theme);

const server = await createServer(referenceShotsConfig(repoRoot));
await server.listen();
const origin = server.resolvedUrls?.local.find((url) => url.includes("127.0.0.1"));
if (!origin) throw new Error("Vite did not bind 127.0.0.1");
const browser = await chromium.launch(chromiumLaunchOptions(chromium.executablePath()));

async function picture(stop, variant) {
  const viewport = parseSize(stop.size ?? tour.size);
  const context = await browser.newContext({
    viewport,
    deviceScaleFactor: contract.deviceScaleFactor,
    reducedMotion: "reduce",
    colorScheme: variant.mode,
    timezoneId: "UTC",
  });
  try {
    await context.route(/^(?!http:\/\/127\.0\.0\.1[:/]|data:|blob:)/u, (route) => route.abort());
    const page = await context.newPage();
    trackRequests(page);
    const own = {
      ...fixture,
      channels: { ...fixture.channels, ...stop.channels },
      notifications: [...(fixture.notifications ?? []), ...(stop.notifications ?? [])],
    };
    await page.addInitScript(
      installApiStub,
      stubOptions({ fixture: own, storageKey: contract.storageKey, appearance: appearanceSeed(variant), desktopHost: true }),
    );
    await page.clock.setFixedTime(tour.now);
    const url = new URL("/__reference-story.html", origin);
    url.searchParams.set("shard", "look");
    url.searchParams.set("story", "app");
    url.searchParams.set("path", stop.path ?? "/");
    await page.goto(url.href, { waitUntil: "load", timeout: 180_000 });
    await page.waitForFunction(() => window.__aidenStub?.mounted === true || window.__aidenStub?.errors?.length > 0, null, {
      timeout: 120_000,
    });
    await page.addStyleTag({ content: `html, body { background: ${variant.base} !important; }` });
    await page.evaluate(() => window.__aidenStub.emitFixtureNotifications());
    await settle(page);
    let trouble = "";
    for (const step of stop.steps ?? []) {
      try {
        await runStep(page, step, viewport, { timeout: 4000 });
      } catch (error) {
        trouble = ` STEP ${JSON.stringify(step)}: ${String(error.message).split("\n")[0]}`;
        break;
      }
    }
    if (!stop.keepPointer) await page.mouse.move(viewport.width - 1, viewport.height - 1);
    await page.evaluate(() => document.fonts.ready);
    await settle(page);
    const file = path.join(args.out, `${stop.name}-${variant.mode}.png`);
    await page.screenshot({ path: file, animations: "disabled", caret: "hide" });
    const report = await page.evaluate(() => ({
      unhandled: [...new Set(window.__aidenStub.unhandled ?? [])],
      errors: (window.__aidenStub.errors ?? []).map((text) => text.slice(0, 300)),
    }));
    if (report.unhandled.length) trouble += ` UNANSWERED ${report.unhandled.join(", ")}`;
    if (report.errors.length) trouble += ` ERRORS ${report.errors.join(" | ")}`;
    console.log(`${stop.name}-${variant.mode}${trouble}`);
  } catch (error) {
    console.log(`${stop.name}-${variant.mode} FAILED ${String(error.message).slice(0, 400)}`);
  } finally {
    await context.close();
  }
}

try {
  for (const stop of stops) for (const variant of themes) await picture(stop, variant);
} finally {
  await browser.close();
  await server.close();
}
process.exitCode = 0;
