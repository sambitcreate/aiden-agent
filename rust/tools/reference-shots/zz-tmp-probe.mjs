// TEMP probe (REVIEW-GS-shell): DOM text rects for a story; deleted after use.
import { chromium } from "playwright";
import { createServer } from "vite";
import { installApiStub, readFixture, stubOptions } from "./lib/api-stub.mjs";
import { installV01Hidden, V01_SETTINGS_PAGES, V01_SLASH_COMMANDS } from "./lib/v01-hidden.mjs";
import { appearanceSeed, readContract, repoRoot } from "./lib/contract.mjs";
import { storyVariants } from "./lib/stories.mjs";
import { referenceShotsConfig } from "./vite.config.mjs";
const [shard, story, probe] = process.argv.slice(2);
const contract = readContract();
const variant = storyVariants(contract).find((v) => v.name === "aiden-light-14");
const server = await createServer(referenceShotsConfig(repoRoot));
await server.listen();
const origin = server.resolvedUrls.local.find((u) => u.includes("127.0.0.1"));
const browser = await chromium.launch({ headless: true });
const context = await browser.newContext({ viewport: { width: Number(process.env.VW ?? 1280), height: 800 }, deviceScaleFactor: 2, reducedMotion: "reduce", colorScheme: "light", timezoneId: "UTC" });
await context.route((u) => !u.href.startsWith(origin), (r) => r.abort());
const page = await context.newPage();
const fixture = readFixture(shard, story);
await page.addInitScript(installApiStub, stubOptions({ fixture, storageKey: contract.storageKey, appearance: appearanceSeed(variant) }));
await page.addInitScript(installV01Hidden, { settingsPages: V01_SETTINGS_PAGES, slashCommands: V01_SLASH_COMMANDS });
if (typeof fixture.now === "number") await page.clock.setFixedTime(fixture.now);
const url = new URL("/__reference-story.html", origin);
url.searchParams.set("shard", shard); url.searchParams.set("story", story); url.searchParams.set("path", "/");
await page.goto(url.href, { waitUntil: "load", timeout: 180000 });
await page.waitForFunction(() => window.__aidenStub?.mounted === true, null, { timeout: 120000 });
await page.evaluate(() => window.__aidenStub.emitFixtureNotifications());
await page.waitForTimeout(1500);
if (process.env.STEP) { for (const st of process.env.STEP.split('|')) { if (st.startsWith('hover:')) await page.locator(st.slice(6)).first().hover(); else await page.locator(st).first().click({ force: true }); await page.waitForTimeout(700); } }
await page.mouse.move(Number(process.env.VW ?? 1280) - 1, 799);
await page.evaluate(() => document.fonts.ready);
await page.evaluate(() => window.__aidenHideV01());
await page.waitForTimeout(800);
await page.evaluate(() => window.__aidenHideV01());
const out = await page.evaluate((probe) => {
  const res = [];
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  while (walker.nextNode()) {
    const n = walker.currentNode; const t = n.textContent.trim(); if (!t) continue;
    if (probe && !t.includes(probe)) continue;
    const r = document.createRange(); r.selectNodeContents(n); const b = r.getBoundingClientRect();
    const el = n.parentElement; let chain=[]; for (let a=el; a && chain.length<14; a=a.parentElement) chain.push(`${a.tagName.toLowerCase()}.${(a.getAttribute('class')||'').slice(0,140)} r=${JSON.stringify(a.getBoundingClientRect().toJSON()).slice(0,70)} sg=${getComputedStyle(a).scrollbarGutter} ov=${getComputedStyle(a).overflowY} lh=${getComputedStyle(a).lineHeight} twl=${getComputedStyle(a).getPropertyValue("--tw-leading")}`); const eb = el.getBoundingClientRect(); const cs = getComputedStyle(el);
    res.push(`${JSON.stringify(t.slice(0, 30))} range=[${b.x},${b.y},${b.width},${b.height}] el=<${el.tagName.toLowerCase()} ${el.className.slice(0, 60)}> [${eb.x},${eb.y},${eb.width},${eb.height}] font=${cs.fontSize}/${cs.lineHeight} ${cs.fontWeight} ${cs.fontFamily.slice(0, 30)}\n    ${chain.join('\n    ')}`);
  }
  return res;
}, probe);
console.log(out.join("\n"));
if (process.env.SEL) console.log('SEL', await page.evaluate((sel)=>[...document.querySelectorAll(sel)].map(e=>{const r=e.getBoundingClientRect(); const c=getComputedStyle(e); return `${e.tagName}.${(e.getAttribute('class')||'').slice(0,80)} [${r.x},${r.y},${r.width},${r.height}] pad=${c.padding} font=${c.fontSize}/${c.lineHeight} ${c.fontWeight}`;}).join('\n  '), process.env.SEL));
if (process.env.PT) { const [px,py]=process.env.PT.split(',').map(Number); console.log('PT', await page.evaluate(([x,y])=>{ return document.elementsFromPoint(x,y).slice(0,6).map(e=>{const c=getComputedStyle(e); const r=e.getBoundingClientRect(); return `${e.tagName}.${(e.getAttribute('class')||'').slice(0,90)} bg=${c.backgroundColor} r=[${r.x},${r.y},${r.width},${r.height}]`;}).join('\n  ');},[px,py])); }
const rules2 = await page.evaluate(() => { const btn=[...document.querySelectorAll('button')].find(b=>b.textContent.trim()==='New Agent'); const o=[]; for (const sh of document.styleSheets) { let rs; try { rs = sh.cssRules; } catch { continue; } const walk=(list,layer)=>{ for (const r of list) { if (r.cssRules) walk(r.cssRules, r.name ?? layer); if (r.selectorText && r.style && (r.style.lineHeight || r.style.font)) { try { if (btn.matches(r.selectorText)) o.push(`[${layer}] ${r.cssText.slice(0,200)}`);} catch {} } } }; walk(rs, 'unlayered');} return o; });
console.log(rules2.join("\n"));
const rules = await page.evaluate(() => { const o=[]; for (const sh of document.styleSheets) { let rs; try { rs = sh.cssRules; } catch { continue; } const walk=(list)=>{ for (const r of list) { if (r.cssRules) walk(r.cssRules); if (r.selectorText && /\.text-regular\b|^\.text-small\b|\.leading-5\b/.test(r.selectorText)) o.push(r.cssText.slice(0,300)); } }; walk(rs);} return o; });
console.log(rules.join("\n"));
await browser.close(); await server.close();
