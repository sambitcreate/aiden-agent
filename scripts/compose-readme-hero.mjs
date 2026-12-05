#!/usr/bin/env node
/* global process, console */
// Composes the README hero from the staged screenshots:
//   node scripts/compose-readme-hero.mjs <desktop-window.png> <phone.png> <phone-bots.png> [out.png]
// The desktop image is the page capture from `npm run readme:hero`; the phone images
// are raw simulator screenshots of Home and the Bots tab. The window frame and phone
// bezels are drawn here in CSS.
import { readFile } from "node:fs/promises";
import path from "node:path";
import { chromium } from "@playwright/test";

const [desktopPath, phonePath, botsPhonePath, outPath = "docs/assets/aiden-agent-app.png"] =
  process.argv.slice(2);
if (!desktopPath || !phonePath || !botsPhonePath) {
  console.error(
    "Usage: node scripts/compose-readme-hero.mjs <desktop-window.png> <phone.png> <phone-bots.png> [out.png]",
  );
  process.exit(2);
}

const dataUrl = async (file) =>
  `data:image/png;base64,${(await readFile(file)).toString("base64")}`;
const [desktop, phone, botsPhone] = await Promise.all([
  dataUrl(desktopPath),
  dataUrl(phonePath),
  dataUrl(botsPhonePath),
]);

// Canvas in CSS pixels; rendered at 2x. The desktop capture is the page at
// 1512×945 CSS pixels; the window frame and traffic lights are drawn here.
const WIDTH = 2180;
const HEIGHT = 1000;
const html = `<!doctype html><html><head><style>
  html,body{margin:0;width:${WIDTH}px;height:${HEIGHT}px;overflow:hidden}
  body{background:radial-gradient(120% 90% at 20% 10%,#f5f7fb 0%,#e9edf5 55%,#dfe5ef 100%);position:relative}
  .mac{position:absolute;z-index:2;left:53px;top:62px;width:1512px;height:945px;transform:scale(.9);transform-origin:top left;
    border-radius:14px;overflow:hidden;background:#fff;
    box-shadow:0 0 0 1px rgba(15,23,42,.12),0 50px 100px -30px rgba(15,23,42,.35),0 24px 48px -24px rgba(15,23,42,.25)}
  .mac img{width:100%;height:100%;display:block}
  .lights{position:absolute;left:20px;top:20px;display:flex;gap:8px}
  .lights i{width:12px;height:12px;border-radius:50%;box-shadow:inset 0 0 0 .5px rgba(0,0,0,.18)}
  .phone{position:absolute;width:352px;padding:11px;border-radius:64px;
    background:linear-gradient(145deg,#3a3d42,#121315);
    box-shadow:0 0 0 1.5px #6b6f76 inset,0 40px 80px -20px rgba(15,23,42,.45),0 18px 36px -18px rgba(15,23,42,.35)}
  .screen{position:relative;border-radius:54px;overflow:hidden;background:#000}
  .screen img{width:100%;display:block}
  .phone.bots{left:1728px;top:150px;z-index:1}
  .phone.home{left:1470px;top:44px;z-index:3}
  .island{position:absolute;left:50%;top:11px;width:31%;height:3.6%;transform:translateX(-50%);background:#000;border-radius:999px}
</style></head><body>
  <div class="mac"><img src="${desktop}">
    <div class="lights"><i style="background:#ff5f57"></i><i style="background:#febc2e"></i><i style="background:#28c840"></i></div>
  </div>
  <div class="phone bots"><div class="screen"><img src="${botsPhone}"><div class="island"></div></div></div>
  <div class="phone home"><div class="screen"><img src="${phone}"><div class="island"></div></div></div>
</body></html>`;

const browser = await chromium.launch();
try {
  const page = await browser.newPage({
    viewport: { width: WIDTH, height: HEIGHT },
    deviceScaleFactor: 2,
  });
  await page.setContent(html, { waitUntil: "load" });
  await page.screenshot({ path: outPath, omitBackground: false });
  console.log(`Wrote ${path.resolve(outPath)}`);
} finally {
  await browser.close();
}
