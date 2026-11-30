import { access, mkdir, writeFile } from "node:fs/promises";
import path from "node:path";
import type { Page } from "@playwright/test";
import { chooseWorkspace, setDisplayWidth } from "./design-mode-helpers";
import {
  expect,
  finishLmStudioOnboarding,
  test,
  waitForToastsToClear,
} from "./fixtures";

/**
 * Stages the desktop half of the README hero image with demo data only: a
 * disposable profile, demo workspaces, the deterministic local model, scripted
 * replies, and a placeholder Gemini API key that is stored but never used (the
 * Gemini model is chosen only after the last reply, and nothing sends after it).
 * Run with `npm run readme:hero` on a Mac. With `AIDEN_README_HERO_PAIR=1` it
 * also turns on Remote Access, writes the pairing details, and waits for a
 * phone to pair before the final screenshot. Not part of any test suite.
 */

const OUTPUT_DIR = process.env.AIDEN_README_HERO_DIR?.trim() || path.resolve("test-results", "readme-hero");
const PAIR = process.env.AIDEN_README_HERO_PAIR === "1";
const WORKSPACE = "Northwind Coffee";
const WIDTH = 1512;
const HEIGHT = 945;
const GEMINI_MODEL = "Gemini 4 Neon";
const GEMINI_MODEL_ID = "gemini-4-neon";

const INFOGRAPHIC = `<style>
  :root{color-scheme:light;--ink:#1d1d1f;--sub:#6e6e73;--line:#e8e8ed;--card:#fbfbfd;--blue:#0071e3;--teal:#30b0c7;--sand:#d9c7a7}
  *{box-sizing:border-box}
  body{margin:0;font:13px/1.45 -apple-system,BlinkMacSystemFont,"SF Pro Text","Helvetica Neue",sans-serif;color:var(--ink);background:transparent}
  .wrap{padding:18px 20px 16px;border-radius:18px;background:var(--card)}
  .top{display:flex;align-items:flex-start;justify-content:space-between;gap:12px}
  .eyebrow{font-size:11px;letter-spacing:.08em;text-transform:uppercase;color:var(--sub)}
  h2{margin:2px 0 0;font-size:21px;letter-spacing:-.02em;font-weight:650}
  .seg{display:inline-flex;padding:2px;border-radius:9px;background:#ececf0}
  .seg button{border:0;background:transparent;font:inherit;font-size:12px;padding:4px 11px;border-radius:7px;color:var(--sub);cursor:pointer}
  .seg button[aria-pressed=true]{background:#fff;color:var(--ink);box-shadow:0 1px 2px rgba(0,0,0,.12)}
  .grid{display:grid;grid-template-columns:1.25fr 1fr;gap:18px;margin-top:16px;align-items:center}
  .big{font-size:40px;font-weight:650;letter-spacing:-.03em;line-height:1}
  .delta{display:inline-block;margin-left:6px;font-size:12px;color:#248a3d;font-weight:600}
  .bars{margin-top:14px;display:grid;gap:9px}
  .row{display:grid;grid-template-columns:72px 1fr 54px;align-items:center;gap:10px;cursor:default}
  .row span:first-child{color:var(--sub)}
  .track{height:10px;border-radius:99px;background:#efeff3;overflow:hidden}
  .fill{height:100%;border-radius:99px;background:var(--blue);width:0;transition:width .6s cubic-bezier(.2,.8,.2,1),opacity .2s}
  .row:hover .fill{opacity:.75}
  .val{text-align:right;font-variant-numeric:tabular-nums;font-weight:600}
  .ringbox{display:flex;align-items:center;gap:14px;justify-content:center}
  .legend{display:grid;gap:6px;font-size:12px}
  .legend i{display:inline-block;width:8px;height:8px;border-radius:50%;margin-right:6px}
  .foot{display:flex;align-items:center;justify-content:space-between;margin-top:16px;padding-top:12px;border-top:1px solid var(--line);color:var(--sub);font-size:12px}
  .cta{border:0;border-radius:99px;background:var(--ink);color:#fff;font:inherit;font-size:12px;font-weight:600;padding:6px 13px;cursor:pointer}
</style>
<div class="wrap">
  <div class="top">
    <div><div class="eyebrow">Northwind Coffee · Q3</div><h2>Cold brew carried the quarter</h2></div>
    <div class="seg" role="group" aria-label="Metric"><button aria-pressed="true" data-m="rev">Revenue</button><button aria-pressed="false" data-m="ord">Orders</button></div>
  </div>
  <div class="grid">
    <div>
      <div><span class="big" id="big">$1.28M</span><span class="delta" id="delta">▲ 14% vs Q2</span></div>
      <div class="bars" id="bars"></div>
    </div>
    <div class="ringbox">
      <svg width="132" height="132" viewBox="0 0 42 42" aria-label="Drink mix">
        <circle cx="21" cy="21" r="15.9" fill="none" stroke="#efeff3" stroke-width="5"/>
        <circle cx="21" cy="21" r="15.9" fill="none" stroke="var(--blue)" stroke-width="5" stroke-dasharray="41 59" stroke-dashoffset="25" stroke-linecap="round"/>
        <circle cx="21" cy="21" r="15.9" fill="none" stroke="var(--teal)" stroke-width="5" stroke-dasharray="26 74" stroke-dashoffset="-17" stroke-linecap="round"/>
        <circle cx="21" cy="21" r="15.9" fill="none" stroke="var(--sand)" stroke-width="5" stroke-dasharray="29 71" stroke-dashoffset="-44" stroke-linecap="round"/>
        <text x="21" y="20.5" text-anchor="middle" font-size="6" font-weight="650" fill="#1d1d1f">26%</text>
        <text x="21" y="26" text-anchor="middle" font-size="2.6" fill="#6e6e73">cold brew</text>
      </svg>
      <div class="legend"><div><i style="background:var(--blue)"></i>Espresso 41%</div><div><i style="background:var(--teal)"></i>Cold brew 26%</div><div><i style="background:var(--sand)"></i>Tea &amp; other 33%</div></div>
    </div>
  </div>
  <div class="foot"><span id="note">Pacific led all three months.</span><button class="cta" id="cta">Drill into Pacific</button></div>
</div>
<script>
  const data = {
    rev: { big: "$1.28M", delta: "▲ 14% vs Q2", fmt: (v) => "$" + v + "K", rows: [["Pacific", 592], ["Mountain", 363], ["Northeast", 329]] },
    ord: { big: "214K", delta: "▲ 9% vs Q2", fmt: (v) => v + "K", rows: [["Pacific", 96], ["Mountain", 61], ["Northeast", 57]] },
  };
  const bars = document.getElementById("bars");
  function draw(key) {
    const d = data[key];
    document.getElementById("big").textContent = d.big;
    document.getElementById("delta").textContent = d.delta;
    const max = Math.max(...d.rows.map((r) => r[1]));
    bars.innerHTML = d.rows.map(([name, v]) => '<div class="row" title="' + name + ': ' + d.fmt(v) + '"><span>' + name + '</span><div class="track"><div class="fill" data-w="' + (v / max) * 100 + '"></div></div><span class="val">' + d.fmt(v) + "</span></div>").join("");
    requestAnimationFrame(() => bars.querySelectorAll(".fill").forEach((el) => { el.style.width = el.dataset.w + "%"; }));
    document.querySelectorAll(".seg button").forEach((b) => b.setAttribute("aria-pressed", String(b.dataset.m === key)));
  }
  document.querySelectorAll(".seg button").forEach((b) => b.addEventListener("click", () => draw(b.dataset.m)));
  document.getElementById("cta").addEventListener("click", () => window.aiden && window.aiden.sendPrompt("Break down Pacific revenue by store"));
  draw("rev");
</script>`;

const PORTLAND_PLAN = `<Visual title="Portland opening plan">
  <Row gap={3}>
    <Stat label="Opening day" value="Dec 12" format="text" />
    <Stat label="Ready" value={0.68} format="percent" />
    <Stat label="Baristas hired" value={7} caption="of 9" />
  </Row>
  <Progress value={68} max={100} label="Launch readiness" />
  <Checklist items={[{label:"Sign the Alberta St lease", done:true},{label:"Install the espresso line", done:true},{label:"Health inspection", done:false},{label:"Soft open for neighbors", done:false}]} />
</Visual>`;

type Scripted = { prompt: string; title: string; reply: string; calls?: { name: string; arguments: Record<string, unknown> }[] };

const NOTES_CHAT: Scripted = {
  prompt: "Plan a slow weekend in Big Sur: two nights, one long hike, good coffee.",
  title: "Weekend in Big Sur",
  reply: "Stay two nights near Pfeiffer, hike the Ewoldsen Trail on Saturday morning, and get coffee at the bakery on the way out.",
};
const EMAIL_CHAT: Scripted = {
  prompt: "Draft the email announcing the holiday menu to our loyalty members.",
  title: "Holiday menu launch email",
  reply: "Here's a short draft: \"The holiday menu is here: a maple oat cortado, gingerbread cold brew, and the return of the cardamom bun. Members get first sips this Friday.\"",
};
const PORTLAND_CHAT: Scripted = {
  prompt: "Where are we on the Portland store opening?",
  title: "Portland store opening",
  reply: "We're about two thirds ready for December 12. The inspection is the next blocker.",
  calls: [{ name: "render_ui", arguments: { title: "Portland opening plan", markup: PORTLAND_PLAN } }],
};
const SUPPLIER_PROMPT = "Compare espresso supplier quotes";
const SUPPLIER_TITLE = "Compare espresso supplier quotes";
const HERO_CHAT: Scripted = {
  prompt: "Pull Q3 from sales.csv and make me an infographic I can share with the team.",
  title: "Q3 sales review",
  reply: "Q3 revenue rose 14% to $1.28M. Pacific led every month, and cold brew is now a quarter of what we sell. Toggle Orders to see volume.",
  calls: [{ name: "render_artifact", arguments: { title: "Q3 at a glance", layout: "wide", html: INFOGRAPHIC } }],
};

test.use({ workspaceSeed: [WORKSPACE, "Personal"], lmStudioCatalog: ["Qwen3 Coder 30B"] });
test.setTimeout(PAIR ? 900_000 : 240_000);

async function newChat(page: Page, workspace: "northwind" | "notes"): Promise<void> {
  await page.getByRole("button", { name: "New Agent", exact: true }).click();
  await chooseWorkspace(page, new RegExp(`^${workspace === "notes" ? "Personal" : WORKSPACE}`, "u"));
}

async function send(page: Page, prompt: string): Promise<void> {
  await page.locator("textarea").first().fill(prompt);
  await page.getByRole("button", { name: "Send message" }).click();
}

test("README hero: desktop window", async ({ aiden }) => {
  await mkdir(OUTPUT_DIR, { recursive: true });
  await finishLmStudioOnboarding(aiden.page);

  const { page, app, lmStudio, workspaceDir } = aiden;
  await mkdir(path.join(workspaceDir, "quotes"), { recursive: true });
  await writeFile(path.join(workspaceDir, "sales.csv"), "month,region,revenue\nJul,Pacific,182000\n");
  await writeFile(path.join(workspaceDir, "README.md"), "# Northwind Coffee\n");
  await setDisplayWidth(app, WIDTH);
  await app.evaluate(({ BrowserWindow }, size) => {
    const window = BrowserWindow.getAllWindows()[0];
    window.setBounds({ x: 40, y: 40, width: size.width, height: size.height });
    window.show();
  }, { width: WIDTH, height: HEIGHT });
  await waitForToastsToClear(page);

  // Connect the Gemini API with a placeholder key. Saving a Google key does not validate it.
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page.getByRole("navigation", { name: "Settings" }).getByRole("button", { name: "Providers", exact: true }).click();
  await page.getByRole("button", { name: "Connect another AI" }).click();
  await page.getByRole("button", { name: /I have an API key/u }).click();
  await page.getByRole("button", { name: "Google", exact: true }).click();
  const scope = page.getByRole("dialog", { name: /^Set up Google Gemini access/u });
  await scope.getByRole("radio", { name: /^Models \+ transcription/u }).click();
  await scope.getByRole("button", { name: "Continue to API key" }).click();
  await page.getByRole("dialog", { name: "Set up Google" }).getByRole("button", { name: "Gemini API key" }).click();
  const key = page.locator('input[type="password"]').last();
  await key.fill("readme-hero-placeholder-not-a-key");
  await page.getByRole("button", { name: "Save key" }).click();
  await expect(key).toBeHidden();
  await expect(page.getByText("Configured", { exact: true }).first()).toBeVisible();
  await page.getByRole("button", { name: "Back to app" }).click();
  await waitForToastsToClear(page);

  // Plain replies, each with a scripted title.
  for (const [chat, workspace] of [[NOTES_CHAT, "notes"], [EMAIL_CHAT, "northwind"], [PORTLAND_CHAT, "northwind"]] as const) {
    await newChat(page, workspace);
    lmStudio.answerToolFreeCompletions!(chat.prompt, chat.title);
    const state = lmStudio.enqueueToolScenario!({ prompt: chat.prompt, calls: chat.calls ?? [], finalText: chat.reply });
    await send(page, chat.prompt);
    await expect(page.getByText(chat.reply, { exact: true }).first()).toBeVisible({ timeout: 60_000 });
    expect(state.error).toBeUndefined();
    await expect(page.getByRole("button", { name: "Stop generating" })).toBeHidden();
  }

  // Keep the Portland plan in Artifacts, which opens the Artifacts tab beside the chat.
  await waitForToastsToClear(page);
  await page.getByRole("button", { name: "Actions for Portland opening plan" }).click();
  await page.getByRole("menuitem", { name: "Keep in Artifacts" }).click();
  await expect(page.getByRole("tabpanel", { name: "Artifacts" }).getByRole("figure", { name: "Portland opening plan" })).toBeVisible();
  await waitForToastsToClear(page);

  // A chat that is still working: its reply streams in and never finishes.
  await newChat(page, "northwind");
  lmStudio.answerToolFreeCompletions!(SUPPLIER_PROMPT, SUPPLIER_TITLE);
  const supplier = lmStudio.enqueueStreamedReply!(SUPPLIER_PROMPT);
  await send(page, SUPPLIER_PROMPT);
  supplier.push("Reading the three quotes. So far Ridgeline is cheapest per kilo, but ");
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeVisible();

  // The hero chat: an interactive HTML infographic.
  await newChat(page, "northwind");
  lmStudio.answerToolFreeCompletions!(HERO_CHAT.prompt, HERO_CHAT.title);
  const hero = lmStudio.enqueueToolScenario!({ prompt: HERO_CHAT.prompt, calls: HERO_CHAT.calls!, finalText: HERO_CHAT.reply });
  await send(page, HERO_CHAT.prompt);
  await expect(page.getByText(HERO_CHAT.reply, { exact: true }).first()).toBeVisible({ timeout: 60_000 });
  expect(hero.error).toBeUndefined();
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeHidden();
  await expect(page.locator('iframe[title="Q3 at a glance"]')).toBeVisible();
  await waitForToastsToClear(page);

  if (PAIR) await pairPhone(page);

  // Choose Gemini 4 Neon for the next message, then show the model list.
  const modelButton = page.getByRole("button", { name: /^Selected model: .+\. Choose a model\.$/u });
  await modelButton.click();
  await page.getByText("Other models…", { exact: true }).click();
  await page.getByPlaceholder("Filter models…").fill(GEMINI_MODEL);
  await page.getByRole("option", { name: new RegExp(GEMINI_MODEL, "u") }).first().click();
  await expect(modelButton).toHaveAccessibleName(new RegExp(GEMINI_MODEL, "u"));
  await page.locator('iframe[title="Q3 at a glance"]').evaluate((node) => node.scrollIntoView({ block: "start" }));
  await page.mouse.move(900, 300);
  await page.mouse.wheel(0, -90);
  await modelButton.click();
  await page.getByText("Other models…", { exact: true }).click();
  await page.getByPlaceholder("Filter models…").fill("Gemini");
  await page.getByRole("option", { name: new RegExp(GEMINI_MODEL, "u") }).first().hover();
  await page.waitForTimeout(900);

  // The reply footer names the scripted model by id; show the chosen model's id instead.
  await page.evaluate((modelId) => {
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      if (node.nodeValue?.includes("aiden-e2e-vision")) node.nodeValue = node.nodeValue.split("aiden-e2e-vision").join(modelId);
    }
  }, GEMINI_MODEL_ID);
  await page.screenshot({ path: path.join(OUTPUT_DIR, "desktop-content.png") });
  // Let the working chat finish so the app can shut down.
  supplier.push("Ridgeline is the pick.");
  supplier.finish();
});

type AidenIpcWindow = { aidenAPI: { ipc: { invoke(channel: string, ...args: unknown[]): Promise<unknown> } } };

/** Turns on Local Network access, writes the pairing details, and waits for a phone. */
async function pairPhone(page: Page): Promise<void> {
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page.getByRole("navigation", { name: "Settings" }).getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByText("On the same Wi-Fi", { exact: true }).click();
  await page.getByRole("button", { name: "Connect a device" }).click();
  await page.getByRole("button", { name: "Enable and show code" }).click();
  await page.waitForTimeout(3_000);
  // Name the demo computer neutrally. Pairing codes expire after five minutes, so hand
  // out a fresh setup code (and full payload) every minute until the phone is paired.
  await page.evaluate(() => (window as unknown as AidenIpcWindow).aidenAPI.ipc.invoke("remote:setDisplayName", "Studio Mac"));
  await writeFile(path.join(OUTPUT_DIR, "pairing.txt"), await page.locator("body").innerText());
  await page.screenshot({ path: path.join(OUTPUT_DIR, "pairing.png") });
  const marker = path.join(OUTPUT_DIR, "paired");
  const isPaired = async () => await access(marker).then(() => true, () => false) || await page.evaluate(async () => {
    const snapshot = await (window as unknown as AidenIpcWindow).aidenAPI.ipc.invoke("remote:get") as { devices?: unknown[] };
    return (snapshot.devices?.length ?? 0) > 0;
  });
  for (let minute = 0; minute < 20 && !(await isPaired()); minute += 1) {
    const pairing = await page.evaluate(() => (window as unknown as AidenIpcWindow).aidenAPI.ipc.invoke("remote:beginPairing", "lan")) as {
      qrPayload?: string; manualCode?: string; endpoint?: string;
    };
    await writeFile(path.join(OUTPUT_DIR, "pairing-code.txt"), `${pairing.manualCode ?? ""}\n${pairing.endpoint ?? ""}\n`);
    await writeFile(path.join(OUTPUT_DIR, "pairing-payload.txt"), pairing.qrPayload ?? "");
    for (let tick = 0; tick < 30 && !(await isPaired()); tick += 1) await page.waitForTimeout(2_000);
  }
  expect(await isPaired()).toBe(true);
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "Back to app" }).click();
  await page.getByText(HERO_CHAT.title, { exact: true }).first().click();
}
