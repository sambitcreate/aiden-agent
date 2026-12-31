/* global process, console, document, window, URL */
// A walk through Electron's real app for comparing pages by eye: every stop of
// `stories/look/tour.json` opens the app at a route, clicks its way to a page or dialog and writes
// one picture of the window. Nothing here is a golden reference: no rects, no tree, no contract
// check. The Rust side of the walk is `apps/aiden-desktop/tests/e2e/look`.
//
//   node rust/tools/reference-shots/tour.mjs --out DIR [--only REGEX] [--theme light|dark] [--names]
//
// Run it from the root of the Electron checkout to be pictured (it needs that checkout's
// node_modules and renderer/). Headless Chromium on 127.0.0.1 only.
//
// A stop: { name, path?, story?, size?, seed?, channels?, notifications?, steps? }. The answers are
// rust/parity/fixtures/look/stories/app.json, those of the `seed` file beside it, and `channels`.
// A step is what a person does, and the Rust walk reads the same steps:
//   { click | rightClick | hover | wait | gone: [role, name] }   the name exactly, or its start when
//                                                        it ends in "…*"
//   { fill: [role, name, text] }  { type: text }  { press: "mod+k" }  { key: name of a Rust element }
//   { emit: { channel, payload } }  { only: "react" | "rust", ... }
// A channel nobody answered is printed, because the page then shows an error a person would not see.

import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";

import { chromium } from "playwright";
import { createServer } from "vite";

import { installApiStub, readFixture, stubOptions } from "./lib/api-stub.mjs";
import { appearanceSeed, chromiumLaunchOptions, readContract, repoRoot } from "./lib/contract.mjs";
import { parseSize, settle, storyVariants, trackRequests } from "./lib/stories.mjs";
import { referenceShotsConfig } from "./vite.config.mjs";

const { values: args } = parseArgs({
  options: { out: { type: "string" }, only: { type: "string" }, theme: { type: "string" }, names: { type: "boolean" } },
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

const KEYS = { mod: "Meta", shift: "Shift", alt: "Alt", ctrl: "Control" };
const chord = (text) => text.split("+").map((key) => KEYS[key] ?? key).join("+");

/** The element a person would call `name`. */
function target(page, [role, name]) {
  if (role === "text") return page.getByText(name, { exact: true }).first();
  if (name.endsWith("…*")) return page.getByRole(role, { name: new RegExp(`^${name.slice(0, -2).replace(/[.*+?^${}()|[\]\\]/gu, "\\$&")}`, "u") }).first();
  return page.getByRole(role, { name, exact: true }).first();
}

async function runStep(page, step) {
  const wait = { timeout: 4000 };
  if (step.only === "rust") return;
  if (step.click) await target(page, step.click).click(wait);
  else if (step.rightClick) await target(page, step.rightClick).click({ ...wait, button: "right" });
  else if (step.hover) await target(page, step.hover).hover(wait);
  else if (step.wait) await target(page, step.wait).waitFor(wait);
  else if (step.gone) await target(page, step.gone).waitFor({ ...wait, state: "detached" });
  else if (step.fill) await target(page, step.fill).fill(step.fill[2], wait);
  else if (step.type) await page.keyboard.type(step.type);
  else if (step.press) await page.keyboard.press(chord(step.press));
  else if (step.emit) await page.evaluate(({ channel, payload }) => window.__aidenStub.emit(channel, payload), step.emit);
  else throw new Error("unknown step");
  await settle(page);
}

const seeds = new Map();
const seedOf = (name) => {
  if (!name) return {};
  if (!seeds.has(name)) seeds.set(name, readFixture("look", name, { required: true }));
  return seeds.get(name);
};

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
    const seed = seedOf(stop.seed);
    const own = {
      ...fixture,
      channels: { ...fixture.channels, ...seed.channels, ...stop.channels },
      notifications: [...(seed.notifications ?? []), ...(stop.notifications ?? [])],
    };
    await page.addInitScript(
      installApiStub,
      stubOptions({ fixture: own, storageKey: contract.storageKey, appearance: appearanceSeed(variant), desktopHost: true }),
    );
    await page.clock.setFixedTime(tour.now);
    const url = new URL("/__reference-story.html", origin);
    url.searchParams.set("shard", "look");
    url.searchParams.set("story", stop.story ?? "app");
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
        await runStep(page, step);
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
    // The words on the page, to compare with the ones the Rust walk writes beside its picture.
    const words = await page.evaluate(() => {
      const named = [...document.querySelectorAll("[aria-label],[placeholder]")].filter((e) => e.getClientRects().length > 0);
      const names = named.flatMap((e) => [e.getAttribute("aria-label"), e.getAttribute("placeholder")]);
      return [...document.body.innerText.split("\n"), ...names].map((line) => (line ?? "").trim()).filter(Boolean);
    });
    writeFileSync(file.replace(/png$/u, "txt"), [...new Set(words)].join("\n"));
    const report = await page.evaluate(() => ({
      unhandled: [...new Set(window.__aidenStub.unhandled ?? [])],
      errors: (window.__aidenStub.errors ?? []).map((text) => text.slice(0, 300)),
    }));
    if (args.names) {
      const names = await page.evaluate(() => [...document.querySelectorAll("button,[role],a,input,textarea,summary")].filter((e) => e.getBoundingClientRect().width > 0).map((e) => `${e.getAttribute("role") ?? e.tagName.toLowerCase()}:${e.getAttribute("aria-label") ?? e.textContent?.trim().slice(0, 60)}`));
      console.log([...new Set(names)].join(" | "));
    }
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
