/* global console, crypto, document, getComputedStyle, HTMLElement, window, URL */
// Per-package reference stories: one fresh browser context per story, size and variant, the
// story host (`/__reference-story.html`, lib/story-host.tsx) mounting `stories/<shard>/<story>.jsx`
// inside the app's provider tree with the IPC stub answering from the story's fixture.
//
// A manifest (`stories/<shard>/<story>.golden.json`) says:
//   story        the story key (directory under rust/parity/reference/<shard>/)
//   path         the route the memory router opens (default "/")
//   sizes        ["1280x800", ...] window sizes; variants get a `-<W>x<H>` suffix. Without it the
//                story renders in the contract viewport and the variant has no suffix.
//   viewport     "900x720": the one window size the Rust golden mounts (`Harness::mount(..,
//                (900.0, 720.0), ..)`), without a variant suffix. Portaled dialogs, toasts and
//                popover collisions then lay out against the same window as on the Rust side, and
//                the story is never grown.
//   pointer      "keep" leaves the pointer where the last step put it (a hover state the Rust
//                golden sets, e.g. `ThinkingUi { hovered: true }`); by default it is parked.
//   module       the `.jsx` file to mount, when several stories show one screen (default: the story)
//   fixture      the fixture to answer from, when several stories share one (default: the story)
//   channels     answers of this story alone, over the fixture's `channels`; `localStorage` works the same way
//   case         { selector } the captured element (default `[data-reference-story]`), and
//                optional `tree` (selector whose subtree is `tree.json`, default the case)
//   steps        what the capture does before the shot (see `runStep`)
//   desktopHost  true answers `app:getInfo` as the real macOS app (always so in the desktop shard)
//   expect       { alert: true } when the story is an error state that shows an alert
//   rects        { key: { selector, rune, scope? } } rects relative to the case; `scope:
//                "document"` looks the selector up in the whole document (portaled popovers)
//   frozen       why the story can't be captured any more (main dropped the component); its last
//                reference stays and the story has no `.jsx`
//   rune         { story, test } the Rust golden that consumes the reference; a story without it is only
//                for looking at, and its captures are not committed
// The fixture may also carry `localStorage` (keys seeded before load) and `now` (epoch ms the
// page's `Date` is fixed at, the Rust golden's clock).
//
// Every capture shows the surface of its `--milestone` (default v1.0, what the desktop ships now):
// lib/v01-hidden.mjs removes what the Rust side does not build at that milestone (unported Settings
// pages and rows, slash commands, ...) before the shot.
// After the steps the pointer is parked in the window's bottom-right corner so no row keeps a
// hover look the Rust render (which has no pointer) cannot have.

import { mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import path from "node:path";

import { chromium } from "playwright";
import { createServer } from "vite";

import { installApiStub, readFixture, stubOptions } from "./api-stub.mjs";
import { DEFAULT_MILESTONE, hiddenOptionsForMilestone, installV01Hidden } from "./v01-hidden.mjs";
import { axTreeOf } from "./ax-tree.mjs";
import { appearanceSeed, chromiumLaunchOptions, pinnedTestFont, readContract, referencePlatform, referenceVariantName, repoRoot, variants } from "./contract.mjs";
import { referenceShotsConfig } from "../vite.config.mjs";

/** The story variants: Aiden light and dark at UI size 14. */
export function storyVariants(contract) {
  return variants(contract).filter((v) => v.name === "aiden-light-14" || v.name === "aiden-dark-14");
}

/** `aiden-light-14` or `aiden-light-14-1280x800`. */
export function variantName(variant, size) {
  return size ? `${variant.name}-${size.width}x${size.height}` : variant.name;
}

export function parseSize(text) {
  const match = /^(\d+)x(\d+)$/u.exec(text);
  if (!match) throw new Error(`bad size ${text}`);
  return { width: Number(match[1]), height: Number(match[2]) };
}

export function readManifests(shard, story) {
  const dir = path.join(repoRoot, "rust/tools/reference-shots/stories", shard);
  return readdirSync(dir)
    .filter((f) => f.endsWith(".golden.json"))
    .sort()
    .map((f) => {
      const manifest = JSON.parse(readFileSync(path.join(dir, f), "utf8"));
      if (`${manifest.story}.golden.json` !== f) throw new Error(`${shard}/${f}: story key ${manifest.story} does not match the file`);
      return manifest;
    })
    .filter((m) => !story || m.story === story)
    .filter((m) => {
      if (m.frozen) console.log(`reference-shots: ${shard}/${m.story} is frozen: ${m.frozen}`);
      return !m.frozen;
    });
}

/**
 * Counts the page's requests in flight (module loads, lazy chunks, fonts): `settle` waits for
 * zero instead of Playwright's `networkidle`, which a cold Vite transform could push past its
 * timeout on the first story of a run.
 */
export function trackRequests(page) {
  let inflight = 0;
  page.on("request", () => (inflight += 1));
  page.on("requestfinished", () => (inflight = Math.max(0, inflight - 1)));
  page.on("requestfailed", () => (inflight = Math.max(0, inflight - 1)));
  page.__aidenInflight = () => inflight;
}

/**
 * Waits until no request is in flight, the stub has seen no new IPC call and the DOM has not
 * changed for a while.
 */
export async function settle(page, { quietMs = 300, maxMs = 8000 } = {}) {
  const started = Date.now();
  let last = "";
  let quietSince = Date.now();
  while (Date.now() - started < maxMs) {
    const inflight = page.__aidenInflight?.() ?? 0;
    const now = await page.evaluate(
      () => `${window.__aidenStub?.invoked.length ?? 0}:${document.body.innerHTML.length}:${document.getAnimations().length}`,
    );
    if (now !== last || inflight > 0) {
      last = now;
      quietSince = Date.now();
    } else if (Date.now() - quietSince >= quietMs) {
      return;
    }
    await page.waitForTimeout(50);
  }
}

/** One manifest step. */
export async function runStep(page, step, viewport) {
  if (step.when === "compact" && viewport.width >= 700) return;
  if (step.when === "wide" && viewport.width < 700) return;
  if (step.click) await page.locator(step.click).first().click(step.options ?? {});
  else if (step.dblclick) await page.locator(step.dblclick).first().dblclick();
  else if (step.rightClick) await page.locator(step.rightClick).first().click({ button: "right" });
  else if (step.hover) await page.locator(step.hover).first().hover();
  else if (step.focus) await page.locator(step.focus).first().focus();
  else if (step.fill) await page.locator(step.fill.selector).first().fill(step.fill.text);
  else if (step.type) {
    await page.locator(step.type.selector).first().click();
    await page.keyboard.type(step.type.text);
  } else if (step.press) await page.keyboard.press(step.press);
  else if (step.waitFor) await page.locator(step.waitFor).first().waitFor({ state: step.state ?? "visible" });
  else if (step.emit) await page.evaluate(({ channel, payload }) => window.__aidenStub.emit(channel, payload), step.emit);
  else if (step.wait) await page.waitForTimeout(step.wait);
  else if (step.blur) await page.evaluate(() => document.activeElement instanceof HTMLElement && document.activeElement.blur());
  else throw new Error(`unknown step ${JSON.stringify(step)}`);
  await settle(page);
}

/** Fails on anything that means the story did not render as the app would. */
async function assertRendered(page, manifest, variant, caseSelector) {
  const report = await page.evaluate(
    ({ caseSelector, allowAlert }) => {
      const stub = window.__aidenStub ?? { unhandled: [], errors: [] };
      const root = document.querySelector(caseSelector);
      const rect = root?.getBoundingClientRect();
      const text = document.body.innerText;
      const alerts = [...document.querySelectorAll("[role=alert]")].filter((el) => {
        const r = el.getBoundingClientRect();
        return r.width > 0 && r.height > 0 && getComputedStyle(el).visibility !== "hidden";
      });
      return {
        unhandled: stub.unhandled ?? [],
        errors: stub.errors ?? [],
        errorView: /Something went wrong|could not render this screen/u.test(text),
        alerts: allowAlert ? [] : alerts.map((el) => el.textContent?.slice(0, 120) ?? ""),
        size: rect ? { width: rect.width, height: rect.height } : null,
        theme: document.documentElement.dataset.theme,
        reduceMotion: document.documentElement.dataset.reduceMotion,
      };
    },
    { caseSelector, allowAlert: manifest.expect?.alert === true },
  );
  const problems = [];
  if (report.unhandled.length) problems.push(`unhandled IPC channels:\n  ${[...new Set(report.unhandled)].join("\n  ")}`);
  if (report.errors.length) problems.push(`render errors:\n  ${report.errors.join("\n  ")}`);
  if (report.errorView) problems.push("the app's error view is on screen");
  if (report.alerts.length) problems.push(`unexpected role=alert: ${JSON.stringify(report.alerts)}`);
  if (!report.size || report.size.width === 0 || report.size.height === 0)
    problems.push(`story root ${caseSelector} has no size (${JSON.stringify(report.size)})`);
  if (report.reduceMotion !== "true" || report.theme !== variant.preset)
    problems.push(`mounted with data-reduce-motion=${report.reduceMotion} data-theme=${report.theme}`);
  if (problems.length) throw new Error(`${manifest.story} ${variant.name}: ${problems.join("\n")}`);
}

/** What the page holds when a capture failed: the failures the stub recorded, and the DOM. */
async function failureDetail(page) {
  try {
    return await page.evaluate(() => {
      const stub = window.__aidenStub ?? {};
      return {
        errors: stub.errors ?? [],
        unhandled: [...new Set(stub.unhandled ?? [])],
        invoked: [...new Set(stub.invoked ?? [])],
        text: (document.body?.innerText ?? "").slice(0, 600),
        html: document.body?.children.length ?? 0,
      };
    });
  } catch {
    return null;
  }
}

async function captureStory({ browser, origin, contract, shard, manifest, variant, size, milestone, blocked, consoleLog }) {
  const fixedViewport = size ?? (manifest.viewport ? parseSize(manifest.viewport) : null);
  const viewport = fixedViewport ?? contract.viewport;
  const context = await browser.newContext({
    viewport,
    deviceScaleFactor: contract.deviceScaleFactor,
    reducedMotion: "reduce",
    colorScheme: variant.mode,
    // Recent-view buckets compare against the Rust golden's fixed UTC clock: pin the page's
    // timezone so the capture does not depend on the machine's local offset.
    timezoneId: "UTC",
  });
  const name = variantName(variant, size);
  // Only the local Vite origin: anything else is a bug in a story, not a reason to go online.
  await context.route(/^(?!http:\/\/127\.0\.0\.1[:/]|data:|blob:)/u, (route) => {
    blocked.push(`${shard}/${manifest.story}/${name}: ${route.request().url()}`);
    return route.abort();
  });
  let page;
  try {
    page = await context.newPage();
    trackRequests(page);
    page.on("pageerror", (error) => consoleLog.push(`${manifest.story}/${name} pageerror: ${error.message}`));
    page.on("console", (message) => {
      if (message.type() === "error") consoleLog.push(`${manifest.story}/${name} console.error: ${message.text().slice(0, 400)}`);
    });
    const shared = readFixture(shard, manifest.fixture ?? manifest.story, { required: true });
    const fixture = {
      ...shared,
      channels: { ...shared.channels, ...manifest.channels },
      localStorage: { ...shared.localStorage, ...manifest.localStorage },
    };
    await page.addInitScript(
      installApiStub,
      stubOptions({
        fixture,
        storageKey: contract.storageKey,
        appearance: appearanceSeed(variant),
        // Earlier milestones' desktop references were captured with the shared stub.
        desktopHost:
          (shard === "desktop" || shard === "workbench" || manifest.desktopHost === true) && milestone === "v1.0",
      }),
    );
    await page.addInitScript(installV01Hidden, { ...hiddenOptionsForMilestone(milestone), shard });
    // A fixture's `now` (epoch ms) fixes `Date` for the story, as the Rust golden fixes its clock
    // (relative times, Recent view groups). Timers keep running.
    if (typeof fixture.now === "number") await page.clock.setFixedTime(fixture.now);
    // A fixture's `seededUuids: true` makes `crypto.randomUUID` count up from
    // `00000000-0000-4000-8000-000000000001`, so ids the renderer mints (a new chat's draft id,
    // which picks the composer placeholder) are the same on every capture.
    if (fixture.seededUuids === true) {
      await page.addInitScript(() => {
        let next = 0;
        crypto.randomUUID = () => `00000000-0000-4000-8000-${String(++next).padStart(12, "0")}`;
      });
    }
    const url = new URL("/__reference-story.html", origin);
    url.searchParams.set("shard", shard);
    url.searchParams.set("story", manifest.module ?? manifest.story);
    url.searchParams.set("path", manifest.path ?? "/");
    // `load`, then the stub's own mounted flag, then `settle` (no request in flight): a cold Vite
    // server transforms the whole renderer graph on the first story, so the budget is generous
    // and the wait ends on a fact, never on a quiet-network guess.
    await page.goto(url.href, { waitUntil: "load", timeout: 180_000 });
    // A Linux capture pins the same test font the Rust golden registers
    // (`AIDEN_GOLDEN_FONT`), so both sides shape text with one face.
    const font = pinnedTestFont();
    if (font) {
      await page.addStyleTag({
        content:
          `html { --font-ui-family: ${JSON.stringify(font.sans)}, system-ui, sans-serif !important;` +
          ` --font-code-family: ${JSON.stringify(font.mono)}, ui-monospace, monospace !important; }`,
      });
    }
    await page.waitForFunction(() => window.__aidenStub?.mounted === true || (window.__aidenStub?.errors?.length ?? 0) > 0, null, {
      timeout: 120_000,
    });
    const mountErrors = await page.evaluate(() => window.__aidenStub?.errors ?? []);
    if (mountErrors.length) throw new Error(`${manifest.story} ${name}: mount failed:\n  ${mountErrors.join("\n  ")}`);
    // The opaque window base under everything (RENDER_CONTRACT `base`).
    await page.addStyleTag({ content: `html, body { background: ${variant.base} !important; }` });
    const caseSelector = manifest.case?.selector ?? "[data-reference-story]";
    await page.evaluate(() => window.__aidenStub.emitFixtureNotifications());
    await settle(page);
    await page.locator(caseSelector).first().waitFor({ state: "visible", timeout: 15_000 });
    for (const step of manifest.steps ?? []) await runStep(page, step, viewport);
    if (manifest.pointer !== "keep") await page.mouse.move(viewport.width - 1, viewport.height - 1);
    await page.evaluate(() => document.fonts.ready);
    await page.evaluate(() => window.__aidenHideV01());
    await settle(page);
    await page.evaluate(() => window.__aidenHideV01());
    await assertRendered(page, manifest, variant, caseSelector);

    const box = page.locator(caseSelector).first();
    await box.evaluate((el) => el.setAttribute("data-reference-shot", ""));
    const treeSelector = manifest.case?.tree;
    if (treeSelector && treeSelector !== caseSelector) {
      await page.locator(treeSelector).first().evaluate((el) => el.setAttribute("data-reference-tree", ""));
    }
    // A story taller than its viewport is captured whole: grow the viewport for the shot only.
    // Sized stories and full-window (100vh) stories fill their window and never grow: they are
    // captured at the size the Rust golden mounts (the contract viewport or the manifest size).
    const caseBox = await box.evaluate((el) => {
      const r = el.getBoundingClientRect();
      return { width: r.width, height: r.height };
    });
    const grown = !fixedViewport && Math.ceil(caseBox.height) > viewport.height;
    if (grown) await page.setViewportSize({ width: viewport.width, height: Math.ceil(caseBox.height) });
    const platform = referencePlatform();
    const dir = path.join(repoRoot, "rust/parity/reference", shard, manifest.story, referenceVariantName(name, platform));
    mkdirSync(dir, { recursive: true });
    await box.screenshot({ path: path.join(dir, contract.files.png), animations: "disabled", caret: "hide" });
    if (grown) await page.setViewportSize(viewport);
    const rects = await box.evaluate((el, keys) => {
      const origin = el.getBoundingClientRect();
      const out = {};
      for (const [key, { selector, scope }] of keys) {
        const target = selector === ":scope" ? el : (scope === "document" ? document : el).querySelector(selector);
        if (!target) continue;
        const r = target.getBoundingClientRect();
        out[key] = { x: r.x - origin.x, y: r.y - origin.y, width: r.width, height: r.height };
      }
      return out;
    }, Object.entries(manifest.rects ?? {}));
    const missing = Object.keys(manifest.rects ?? {}).filter((key) => !(key in rects));
    if (missing.length) throw new Error(`${manifest.story} ${name}: rect selectors match nothing: ${missing.join(", ")}`);
    writeFileSync(path.join(dir, contract.files.rects), `${JSON.stringify(rects, null, 2)}\n`);
    // The accessibility tree is platform-independent: Linux captures keep the macOS `tree.json`
    // as the single oracle and add only the platform's rects and pixels beside it.
    if (platform === "macos") {
      const tree = await axTreeOf(page, treeSelector && treeSelector !== caseSelector ? "[data-reference-tree]" : "[data-reference-shot]");
      writeFileSync(path.join(dir, contract.files.tree), `${JSON.stringify(tree, null, 2)}\n`);
    }
    return name;
  } catch (error) {
    const detail = page ? await failureDetail(page) : null;
    const suffix = detail
      ? `\n  render errors: ${detail.errors.join("\n  ")}\n  unhandled: ${detail.unhandled.join(", ")}\n  invoked: ${detail.invoked.join(", ")}\n  body: ${JSON.stringify(detail.text.slice(0, 400))}`
      : "";
    throw new Error(`${error instanceof Error ? error.message : String(error)}${suffix}`);
  } finally {
    await context.close();
  }
}

export async function runStoryShard(args) {
  const milestone = args.milestone ?? DEFAULT_MILESTONE;
  hiddenOptionsForMilestone(milestone);
  const contract = readContract();
  const manifests = readManifests(args.shard, args.story);
  const selected = storyVariants(contract).filter((v) => !args.variant || v.name === args.variant);
  if (manifests.length === 0 || selected.length === 0) {
    throw new Error(`nothing to capture for shard=${args.shard} story=${args.story ?? "*"} variant=${args.variant ?? "*"}`);
  }
  const executable = chromium.executablePath();
  if (!executable) throw new Error("Playwright Chromium is not installed; this tool never downloads browsers.");
  const server = await createServer(referenceShotsConfig(repoRoot));
  await server.listen();
  const origin = server.resolvedUrls?.local.find((url) => url.includes("127.0.0.1"));
  if (!origin) throw new Error("Vite did not bind 127.0.0.1");
  const browser = await chromium.launch(chromiumLaunchOptions(executable));
  const blocked = [];
  const consoleLog = [];
  const failures = [];
  let written = 0;
  try {
    for (const manifest of manifests) {
      const sizes = manifest.sizes ? manifest.sizes.map(parseSize) : [null];
      for (const size of sizes) {
        for (const variant of selected) {
          try {
            const name = await captureStory({ browser, origin, contract, shard: args.shard, manifest, variant, size, milestone, blocked, consoleLog });
            written += 1;
            console.log(`reference-shots: ${args.shard}/${manifest.story}/${name}`);
          } catch (error) {
            failures.push(error instanceof Error ? error.message : String(error));
            console.error(`reference-shots: FAILED ${args.shard}/${manifest.story}: ${error instanceof Error ? error.message : error}`);
          }
        }
      }
    }
  } finally {
    await browser.close();
    await server.close();
  }
  if (consoleLog.length) console.log(`reference-shots: ${consoleLog.length} console errors (first 20):\n  ${consoleLog.slice(0, 20).join("\n  ")}`);
  if (blocked.length) failures.push(`blocked ${blocked.length} request(s) off 127.0.0.1:\n  ${blocked.join("\n  ")}`);
  console.log(`reference-shots: wrote ${written} story captures under rust/parity/reference/${args.shard}`);
  if (failures.length) throw new Error(`${failures.length} capture(s) failed:\n${failures.join("\n\n")}`);
}
