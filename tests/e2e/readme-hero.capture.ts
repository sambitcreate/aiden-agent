import { mkdir, rm, stat, writeFile } from "node:fs/promises";
import path from "node:path";
import type { Page } from "@playwright/test";
import { chooseWorkspace, setDisplayWidth } from "./design-mode-helpers";
import {
  connectOnboardingLmStudio,
  E2E_PROFILE_NAME,
  expect,
  test,
  waitForToastsToClear,
} from "./fixtures";

/**
 * Stages the desktop half of the README hero image with demo data only: a
 * disposable profile, demo workspaces, the deterministic local model, scripted
 * replies, demo Bots with scripted introductions, and a placeholder Gemini API key that is stored but never used (the
 * Gemini model is chosen only after the last reply, and nothing sends after it).
 * Run with `npm run readme:hero` on a Mac. With `AIDEN_README_HERO_PAIR=1` it
 * also turns on Remote Access, writes the pairing details, and waits for a
 * phone to pair before the final screenshot. The real Bot store needs the
 * isolated keychain fixture, so this runs only on a Mac. Not part of any test suite.
 */

const OUTPUT_DIR =
  process.env.AIDEN_README_HERO_DIR?.trim() || path.resolve("test-results", "readme-hero");
const PAIR = process.env.AIDEN_README_HERO_PAIR === "1";
const WORKSPACE = "Northwind Coffee";
const WIDTH = 1512;
const HEIGHT = 945;
const GEMINI_MODEL = "Gemini 4 Neon";
const GEMINI_MODEL_ID = "gemini-4-neon";

const CUP_STUDIO = `<style>
  :root{color-scheme:light;--ink:#1d1d1f;--sub:#6e6e73;--line:#e8e8ed;--card:#fbfbfd;--sleeve:#2f5d50;--glow:rgba(47,93,80,.14)}
  *{box-sizing:border-box}
  body{margin:0;font:13px/1.45 -apple-system,BlinkMacSystemFont,"SF Pro Text","Helvetica Neue",sans-serif;color:var(--ink);background:transparent}
  .wrap{display:grid;grid-template-columns:230px 1fr;gap:22px;padding:18px 22px 16px;border-radius:18px;background:var(--card)}
  .stage{position:relative;display:grid;place-items:center;height:250px;border-radius:16px;background:radial-gradient(circle at 50% 62%,var(--glow),transparent 68%);transition:background .5s}
  .stage svg{width:170px;height:226px;overflow:visible}
  .sleeve-base{fill:var(--sleeve);transition:fill .45s cubic-bezier(.2,.8,.2,1)}
  .steam path{fill:none;stroke:#c7c7cc;stroke-width:3;stroke-linecap:round;opacity:.0;animation:rise 3.2s ease-in-out infinite}
  .steam path:nth-child(2){animation-delay:1s}.steam path:nth-child(3){animation-delay:2s}
  @keyframes rise{0%{transform:translateY(10px);opacity:0}35%{opacity:.85}100%{transform:translateY(-14px);opacity:0}}
  @media (prefers-reduced-motion:reduce){.steam path{animation:none;opacity:.7}}
  .eyebrow{font-size:11px;letter-spacing:.08em;text-transform:uppercase;color:var(--sub)}
  h2{margin:2px 0 2px;font-size:22px;letter-spacing:-.02em;font-weight:650}
  .tag{margin:0;color:var(--sub)}
  .label{margin:16px 0 7px;font-size:11px;font-weight:600;color:var(--sub);letter-spacing:.02em}
  .swatches{display:flex;gap:10px}
  .swatches button{width:30px;height:30px;border-radius:50%;border:0;cursor:pointer;box-shadow:inset 0 0 0 1px rgba(0,0,0,.08);transition:transform .2s}
  .swatches button:hover{transform:scale(1.08)}
  .swatches button[aria-pressed=true]{box-shadow:0 0 0 2px #fff,0 0 0 4px var(--sleeve)}
  .seg{display:inline-flex;padding:2px;border-radius:9px;background:#ececf0}
  .seg button{border:0;background:transparent;font:inherit;font-size:12px;padding:4px 12px;border-radius:7px;color:var(--sub);cursor:pointer}
  .seg button[aria-pressed=true]{background:#fff;color:var(--ink);box-shadow:0 1px 2px rgba(0,0,0,.12)}
  .foot{display:flex;align-items:center;justify-content:space-between;gap:12px;margin-top:18px;padding-top:12px;border-top:1px solid var(--line);color:var(--sub);font-size:12px}
  .votes{display:flex;align-items:center;gap:8px}
  .faces{display:flex}
  .faces span{width:22px;height:22px;margin-left:-6px;border-radius:50%;border:2px solid var(--card);display:grid;place-items:center;font-size:9px;font-weight:700;color:#fff}
  .faces span:first-child{margin-left:0}
  .cta{border:0;border-radius:99px;background:var(--ink);color:#fff;font:inherit;font-size:12px;font-weight:600;padding:6px 13px;cursor:pointer}
</style>
<div class="wrap">
  <div class="stage">
    <svg viewBox="0 0 200 260" role="img" aria-label="Holiday cup preview">
      <defs>
        <clipPath id="cup"><path d="M38 70 H162 L148 246 Q147 252 140 252 H60 Q53 252 52 246 Z"/></clipPath>
        <pattern id="p-snow" width="26" height="26" patternUnits="userSpaceOnUse"><g stroke="#fff" stroke-width="1.6" stroke-linecap="round" opacity=".55"><path d="M13 6v14M7 9.5l12 7M7 16.5l12-7"/></g></pattern>
        <pattern id="p-stars" width="22" height="22" patternUnits="userSpaceOnUse"><path d="M11 5l1.6 3.6 3.9.4-2.9 2.6.8 3.9L11 13.6 7.6 15.5l.8-3.9-2.9-2.6 3.9-.4z" fill="#fff" opacity=".5"/></pattern>
        <pattern id="p-stripes" width="14" height="14" patternUnits="userSpaceOnUse" patternTransform="rotate(35)"><rect width="6" height="14" fill="#fff" opacity=".28"/></pattern>
      </defs>
      <g class="steam"><path d="M82 40c-8-10 8-16 0-28"/><path d="M100 42c-8-10 8-16 0-28"/><path d="M118 40c-8-10 8-16 0-28"/></g>
      <path d="M38 70 H162 L148 246 Q147 252 140 252 H60 Q53 252 52 246 Z" fill="#f6f2eb"/>
      <g clip-path="url(#cup)">
        <rect class="sleeve-base" x="20" y="118" width="160" height="82"/>
        <rect id="pattern" x="20" y="118" width="160" height="82" fill="url(#p-snow)"/>
      </g>
      <circle cx="100" cy="159" r="17" fill="#f6f2eb"/>
      <text x="100" y="165" text-anchor="middle" font-size="17" font-weight="700" fill="var(--sleeve)" style="transition:fill .45s">N</text>
      <rect x="30" y="56" width="140" height="18" rx="9" fill="#e9e3d8"/>
      <rect x="58" y="47" width="84" height="13" rx="6.5" fill="#e1dacd"/>
    </svg>
  </div>
  <div>
    <div class="eyebrow">Northwind Coffee · Holiday cup</div>
    <h2 id="name">Evergreen</h2>
    <p class="tag" id="tag">Pine green with falling snow. Calm on the shelf, loud in photos.</p>
    <div class="label">Colorway</div>
    <div class="swatches" role="group" aria-label="Colorway">
      <button aria-label="Evergreen" aria-pressed="true" data-c="evergreen" style="background:#2f5d50"></button>
      <button aria-label="Cranberry" aria-pressed="false" data-c="cranberry" style="background:#a3324a"></button>
      <button aria-label="Maple" aria-pressed="false" data-c="maple" style="background:#c0763a"></button>
      <button aria-label="Midnight" aria-pressed="false" data-c="midnight" style="background:#24304f"></button>
    </div>
    <div class="label">Sleeve pattern</div>
    <div class="seg" role="group" aria-label="Sleeve pattern"><button aria-pressed="true" data-p="snow">Snow</button><button aria-pressed="false" data-p="stars">Stars</button><button aria-pressed="false" data-p="stripes">Stripes</button></div>
    <div class="foot">
      <div class="votes"><div class="faces"><span style="background:#2f5d50">JR</span><span style="background:#c0763a">AM</span><span style="background:#5e5ce6">KT</span><span style="background:#a3324a">LO</span></div><span id="votes">7 of 9 baristas picked Evergreen</span></div>
      <button class="cta" id="cta">Send to team vote</button>
    </div>
  </div>
</div>
<script>
  const ways = {
    evergreen: ["Evergreen", "#2f5d50", "Pine green with falling snow. Calm on the shelf, loud in photos.", "7 of 9 baristas picked Evergreen"],
    cranberry: ["Cranberry", "#a3324a", "Deep berry red that pairs with the gingerbread cold brew.", "2 of 9 baristas picked Cranberry"],
    maple: ["Maple", "#c0763a", "Warm amber for the maple oat cortado.", "No votes yet. Be the first."],
    midnight: ["Midnight", "#24304f", "Navy and starlight for late-night lines.", "No votes yet. Be the first."],
  };
  const root = document.documentElement.style;
  function pick(group, attr, value) { document.querySelectorAll("[" + attr + "]").forEach((b) => b.setAttribute("aria-pressed", String(b.getAttribute(attr) === value))); }
  document.querySelectorAll("[data-c]").forEach((b) => b.addEventListener("click", () => {
    const [name, color, tag, votes] = ways[b.dataset.c];
    root.setProperty("--sleeve", color);
    root.setProperty("--glow", color + "26");
    document.getElementById("name").textContent = name;
    document.getElementById("tag").textContent = tag;
    document.getElementById("votes").textContent = votes;
    pick("c", "data-c", b.dataset.c);
  }));
  document.querySelectorAll("[data-p]").forEach((b) => b.addEventListener("click", () => {
    document.getElementById("pattern").setAttribute("fill", "url(#p-" + b.dataset.p + ")");
    pick("p", "data-p", b.dataset.p);
  }));
  document.getElementById("cta").addEventListener("click", () => window.aiden && window.aiden.sendPrompt("Post the " + document.getElementById("name").textContent + " cup to the team vote"));
</script>`;

const OPENING_DAY = `<Visual title="Portland opening day" state={{playlist: "jazz"}}>
  <Row gap={2} wrap>
    <Badge color="blue" icon="calendar">Sat, Dec 12</Badge>
    <Badge color="green" icon="map-pin">Alberta St</Badge>
    <Badge color="warning" icon="sparkles">First 100 cortados free</Badge>
  </Row>
  <Grid columns={3} gap={2} minWidth={120}>
    <Card tone="accent"><Icon name="coffee" /><Text weight="strong">Free cortados</Text><Text size="small" tone="secondary">7 to 9 am</Text></Card>
    <Card tone="warning"><Icon name="sparkles" /><Text weight="strong">Latte art throwdown</Text><Text size="small" tone="secondary">Winner names a drink</Text></Card>
    <Card tone="green"><Icon name="music" /><Text weight="strong">Trio on the patio</Text><Text size="small" tone="secondary">4 pm till close</Text></Card>
  </Grid>
  <Timeline items={[{time:"6:30 am", title:"Crew huddle", description:"Dial in the new grinder"},{time:"7:00 am", title:"Doors open", description:"Neighbors first, cardamom buns warm"},{time:"11:00 am", title:"Latte art throwdown"},{time:"4:00 pm", title:"Live trio"}]} />
  <Checklist items={[{label:"Grinder dialed in", done:true},{label:"Window decals up", done:true},{label:"Pastry pre-order confirmed", done:true},{label:"Patio heaters on", done:false}]} />
  <Callout color="blue" title="Rain plan">The trio moves inside by the window bar.</Callout>
  <Segmented bind="playlist" label="Shop playlist" options={[{value:"jazz",label:"🎷 Jazz"},{value:"indie",label:"🎸 Indie"},{value:"lofi",label:"🌧️ Lo-fi"}]} />
</Visual>`;

type Scripted = {
  prompt: string;
  title: string;
  reply: string;
  calls?: { name: string; arguments: Record<string, unknown> }[];
};

const NOTES_CHAT: Scripted = {
  prompt: "Plan a slow weekend in Big Sur: two nights, one long hike, good coffee.",
  title: "Weekend in Big Sur",
  reply:
    "Stay two nights near Pfeiffer, hike the Ewoldsen Trail on Saturday morning, and get coffee at the bakery on the way out.",
};
const EMAIL_CHAT: Scripted = {
  prompt: "Draft the email announcing the holiday menu to our loyalty members.",
  title: "Holiday menu launch email",
  reply:
    'Here\'s a short draft: "The holiday menu is here: a maple oat cortado, gingerbread cold brew, and the return of the cardamom bun. Members get first sips this Friday."',
};
const PORTLAND_CHAT: Scripted = {
  prompt: "Plan a fun opening day for the Portland store.",
  title: "Portland store opening",
  reply:
    "Here's the run of show for December 12: free cortados at the door, a latte art throwdown before lunch, and a trio on the patio to close.",
  calls: [{ name: "render_ui", arguments: { title: "Portland opening day", markup: OPENING_DAY } }],
};
const SUPPLIER_PROMPT = "Compare espresso supplier quotes";
const SUPPLIER_TITLE = "Compare espresso supplier quotes";
const HERO_CHAT: Scripted = {
  prompt: "Mock up the holiday cup so the team can play with colorways before we vote.",
  title: "Holiday cup design",
  reply:
    "Here's a cup you can play with. Evergreen with snow is the early favorite, and it photographs well in the Alberta St windows. Try a colorway, then send your pick to the team vote.",
  calls: [
    {
      name: "render_artifact",
      arguments: { title: "Holiday cup studio", layout: "wide", html: CUP_STUDIO },
    },
  ],
};

// Onboarding makes Chief by itself; the others come from New bot. Each Bot's
// hidden first-meeting turn offers no tools, so it is answered as a tool-free
// completion, one queued answer per Bot in creation order.
const BOT_INTRO_PROMPT = "Introduce yourself to me for the first time";
/** The phone screenshots the operator takes, and the file that hands control back. */
const PHONE_SHOTS = ["phone.png", "phone-bots.png"] as const;
const PHONE_DONE = "phone-done";
const PHONE_WAIT_MS = 10 * 60_000;
const BOTS = [
  {
    name: "Chief",
    intro: "Hi, I'm Chief. I keep Northwind's week on track and pass work to the right Bot.",
  },
  {
    name: "Inventory Scout",
    intro: "Oat milk at Alberta St runs out Thursday. Want me to add two cases to Friday's order?",
  },
  {
    name: "Social Editor",
    intro: "I drafted three posts for the holiday cup reveal. The Evergreen one is my favorite.",
  },
  {
    name: "Shift Planner",
    intro: "Saturday's opening needs one more barista from 7 to 11. Jordan and Ana are free.",
  },
] as const;

test.use({
  workspaceSeed: [WORKSPACE, "Personal"],
  lmStudioCatalog: ["Qwen3 Coder 30B"],
  isolatedKeychain: true,
});
test.skip(process.platform !== "darwin", "The isolated keychain fixture is macOS-only.");
// Pairing waits up to 20 minutes and the phone handoff up to 10 more.
test.setTimeout(PAIR ? 2_400_000 : 240_000);

async function newChat(page: Page, workspace: "northwind" | "notes"): Promise<void> {
  await page.getByRole("button", { name: "New Agent", exact: true }).click();
  await chooseWorkspace(
    page,
    new RegExp(`^${workspace === "notes" ? "Personal" : WORKSPACE}`, "u"),
  );
}

async function send(page: Page, prompt: string): Promise<void> {
  await page.locator("textarea").first().fill(prompt);
  await page.getByRole("button", { name: "Send message" }).click();
}

test("README hero: desktop window", async ({ aiden }) => {
  await mkdir(OUTPUT_DIR, { recursive: true });
  // Outputs of an earlier run must never satisfy this run's phone handoff.
  await Promise.all(
    [...PHONE_SHOTS, PHONE_DONE].map((name) => rm(path.join(OUTPUT_DIR, name), { force: true })),
  );
  const runStartedAt = Date.now();
  const { page, app, lmStudio, workspaceDir } = aiden;
  // The introduction offers no tools, so queue one tool-free answer per Bot, used in order.
  for (const { intro } of BOTS)
    lmStudio.answerToolFreeCompletions!(BOT_INTRO_PROMPT, intro, { times: 1 });

  // With an empty Bot store, onboarding makes Chief and opens its chat.
  const onboarding = page.locator('section[aria-label="Set up Aiden"]');
  await expect(onboarding).toBeVisible();
  await onboarding.getByPlaceholder("Your name").fill(E2E_PROFILE_NAME);
  await onboarding.getByRole("button", { name: /^Next/u }).click();
  await connectOnboardingLmStudio(onboarding);
  await expect(
    onboarding.getByRole("region", { name: "Your first Bot" }).getByRole("status"),
  ).toHaveText("Chief is ready");
  await onboarding.getByRole("button", { name: "Start using Aiden" }).click();
  await expect(onboarding).toBeHidden();
  await expect(page.getByText(BOTS[0].intro, { exact: true }).first()).toBeVisible({
    timeout: 60_000,
  });

  // The rest of the team, each introducing itself.
  for (const bot of BOTS.slice(1)) {
    await page.getByRole("button", { name: "Create", exact: true }).first().click();
    await page.getByRole("menuitem", { name: "New bot" }).click();
    const dialog = page.getByRole("dialog", { name: "New bot" });
    await dialog.getByRole("textbox", { name: "Name your Bot" }).fill(bot.name);
    await dialog.getByRole("button", { name: "Create", exact: true }).click();
    await expect(page.getByPlaceholder(`Ask ${bot.name}`)).toBeVisible();
    await expect(page.getByText(bot.intro, { exact: true }).first()).toBeVisible({
      timeout: 60_000,
    });
    await waitForToastsToClear(page);
  }
  // Onboarding left Aiden in the Bots space; go back to chats.
  await page.getByRole("button", { name: "Back to Aiden", exact: true }).click();

  await mkdir(path.join(workspaceDir, "quotes"), { recursive: true });
  await writeFile(path.join(workspaceDir, "README.md"), "# Northwind Coffee\n");
  await setDisplayWidth(app, WIDTH);
  await app.evaluate(
    ({ BrowserWindow }, size) => {
      const window = BrowserWindow.getAllWindows()[0];
      window.setBounds({ x: 40, y: 40, width: size.width, height: size.height });
      window.show();
    },
    { width: WIDTH, height: HEIGHT },
  );
  await waitForToastsToClear(page);

  // Connect the Gemini API with a placeholder key. Saving a Google key does not validate it.
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  // The hero is always light, whatever the host's appearance.
  await page
    .getByRole("navigation", { name: "Settings" })
    .getByRole("button", { name: "Preferences", exact: true })
    .click();
  await page
    .getByRole("radiogroup", { name: "Theme mode" })
    .getByRole("radio", { name: "Light" })
    .click();
  await page
    .getByRole("navigation", { name: "Settings" })
    .getByRole("button", { name: "Models & Providers", exact: true })
    .click();
  await page.getByRole("button", { name: "Connect another AI" }).click();
  await page.getByRole("button", { name: /I have an API key/u }).click();
  await page.getByRole("button", { name: "Google", exact: true }).click();
  const scope = page.getByRole("dialog", { name: /^Set up Google Gemini access/u });
  await scope.getByRole("radio", { name: /^Models \+ transcription/u }).click();
  await scope.getByRole("button", { name: "Continue to API key" }).click();
  await page
    .getByRole("dialog", { name: "Set up Google" })
    .getByRole("button", { name: "Gemini API key" })
    .click();
  const key = page.locator('input[type="password"]').last();
  await key.fill("readme-hero-placeholder-not-a-key");
  await page.getByRole("button", { name: "Save key" }).click();
  await expect(key).toBeHidden();
  await expect(page.getByText("Configured", { exact: true }).first()).toBeVisible();
  await page.getByRole("button", { name: "Back to app" }).click();
  await waitForToastsToClear(page);

  // Plain replies, each with a scripted title.
  for (const [chat, workspace] of [
    [NOTES_CHAT, "notes"],
    [EMAIL_CHAT, "northwind"],
    [PORTLAND_CHAT, "northwind"],
  ] as const) {
    await newChat(page, workspace);
    lmStudio.answerToolFreeCompletions!(chat.prompt, chat.title);
    const state = lmStudio.enqueueToolScenario!({
      prompt: chat.prompt,
      calls: chat.calls ?? [],
      finalText: chat.reply,
    });
    await send(page, chat.prompt);
    await expect(page.getByText(chat.reply, { exact: true }).first()).toBeVisible({
      timeout: 60_000,
    });
    expect(state.error).toBeUndefined();
    await expect(page.getByRole("button", { name: "Stop generating" })).toBeHidden();
  }

  // Keep the Portland plan in Artifacts, which opens the Artifacts tab beside the chat.
  await waitForToastsToClear(page);
  await page.getByRole("button", { name: "Actions for Portland opening day" }).click();
  await page.getByRole("menuitem", { name: "Keep in Artifacts" }).click();
  await expect(
    page
      .getByRole("tabpanel", { name: "Artifacts" })
      .getByRole("figure", { name: "Portland opening day" }),
  ).toBeVisible();
  await waitForToastsToClear(page);

  // A chat that is still working: its reply streams in and never finishes.
  await newChat(page, "northwind");
  lmStudio.answerToolFreeCompletions!(SUPPLIER_PROMPT, SUPPLIER_TITLE);
  const supplier = lmStudio.enqueueStreamedReply!(SUPPLIER_PROMPT);
  await send(page, SUPPLIER_PROMPT);
  supplier.push("Reading the three quotes. So far Ridgeline is cheapest per kilo, but ");
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeVisible();

  // The hero chat: a playable HTML cup designer.
  await newChat(page, "northwind");
  lmStudio.answerToolFreeCompletions!(HERO_CHAT.prompt, HERO_CHAT.title);
  const hero = lmStudio.enqueueToolScenario!({
    prompt: HERO_CHAT.prompt,
    calls: HERO_CHAT.calls!,
    finalText: HERO_CHAT.reply,
  });
  await send(page, HERO_CHAT.prompt);
  await expect(page.getByText(HERO_CHAT.reply, { exact: true }).first()).toBeVisible({
    timeout: 60_000,
  });
  expect(hero.error).toBeUndefined();
  await expect(page.getByRole("button", { name: "Stop generating" })).toBeHidden();
  await expect(page.locator('iframe[title="Holiday cup studio"]')).toBeVisible();
  await waitForToastsToClear(page);

  if (PAIR) await pairPhone(page);

  // Show the kept opening-day visual in the side panel's Artifacts tab.
  const keptVisual = page
    .getByRole("tabpanel", { name: "Artifacts" })
    .getByRole("figure", { name: "Portland opening day" });
  if (!(await keptVisual.isVisible()))
    await page.getByRole("button", { name: "Artifacts", exact: true }).last().click();
  await expect(keptVisual).toBeVisible();

  // Choose Gemini 4 Neon for the next message, then show the model list.
  const modelButton = page.getByRole("button", {
    name: /^Selected model: .+\. Choose a model\.$/u,
  });
  await modelButton.click();
  await page.getByText("Other models…", { exact: true }).click();
  await page.getByPlaceholder("Filter models…").fill(GEMINI_MODEL);
  await page
    .getByRole("option", { name: new RegExp(GEMINI_MODEL, "u") })
    .first()
    .click();
  await expect(modelButton).toHaveAccessibleName(new RegExp(GEMINI_MODEL, "u"));
  await page
    .locator('iframe[title="Holiday cup studio"]')
    .evaluate((node) => node.scrollIntoView({ block: "start" }));
  await page.mouse.move(900, 300);
  await page.mouse.wheel(0, -90);
  await modelButton.click();
  await page.getByText("Other models…", { exact: true }).click();
  await page.getByPlaceholder("Filter models…").fill("Gemini");
  await page
    .getByRole("option", { name: new RegExp(GEMINI_MODEL, "u") })
    .first()
    .hover();
  await page.waitForTimeout(900);

  // The reply footer names the scripted model by id; show the chosen model's id instead.
  await page.evaluate((modelId) => {
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      if (node.nodeValue?.includes("aiden-e2e-vision"))
        node.nodeValue = node.nodeValue.split("aiden-e2e-vision").join(modelId);
    }
  }, GEMINI_MODEL_ID);
  try {
    await page.screenshot({ path: path.join(OUTPUT_DIR, "desktop-content.png") });
    // Keep the app, its Remote server and the running supplier chat up until the
    // operator hands back with this run's phone screenshots, so both halves show it in progress.
    if (PAIR) await waitForPhoneHandoff(page, runStartedAt);
  } finally {
    // Let the working chat finish so the app can shut down.
    supplier.push("Ridgeline is the pick.");
    supplier.finish();
  }
});

/** The output file if it was written during this run. */
async function freshFile(name: string, since: number): Promise<string | undefined> {
  const file = path.join(OUTPUT_DIR, name);
  const info = await stat(file).catch(() => undefined);
  return info && info.mtimeMs >= since ? file : undefined;
}

/**
 * Waits for this run's `phone-done`, then checks both phone screenshots were
 * taken in this run too. Fails loudly rather than letting the capture end, and
 * fixture teardown close the app and its paired Remote server, without them.
 */
async function waitForPhoneHandoff(page: Page, since: number): Promise<void> {
  console.log(
    `[readme-hero] Desktop captured. Take ${PHONE_SHOTS.join(" and ")} in ${OUTPUT_DIR}, then touch ${path.join(OUTPUT_DIR, PHONE_DONE)}.`,
  );
  const deadline = Date.now() + PHONE_WAIT_MS;
  while (!(await freshFile(PHONE_DONE, since))) {
    if (Date.now() >= deadline) {
      throw new Error(
        `No ${PHONE_DONE} in ${OUTPUT_DIR} within ${PHONE_WAIT_MS / 60_000} minutes; the phone half was not captured.`,
      );
    }
    await page.waitForTimeout(2_000);
  }
  const missing: string[] = [];
  for (const name of PHONE_SHOTS) if (!(await freshFile(name, since))) missing.push(name);
  if (missing.length > 0)
    throw new Error(
      `${PHONE_DONE} arrived but ${missing.join(" and ")} from this run are missing in ${OUTPUT_DIR}.`,
    );
}

type AidenIpcWindow = {
  aidenAPI: { ipc: { invoke(channel: string, ...args: unknown[]): Promise<unknown> } };
};

/** Turns on Local Network access, writes the pairing details, and waits for a phone. */
async function pairPhone(page: Page): Promise<void> {
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page
    .getByRole("navigation", { name: "Settings" })
    .getByRole("button", { name: "Connections", exact: true })
    .click();
  await page.getByText("On the same Wi-Fi", { exact: true }).click();
  await page.getByRole("button", { name: "Connect a device" }).click();
  await page.getByRole("button", { name: "Enable and show code" }).click();
  await page.waitForTimeout(3_000);
  // Name the demo computer neutrally. Pairing codes expire after five minutes, so hand
  // out a fresh setup code (and full payload) every four minutes until the phone is paired.
  await page.evaluate(() =>
    (window as unknown as AidenIpcWindow).aidenAPI.ipc.invoke(
      "remote:setDisplayName",
      "Studio Mac",
    ),
  );
  await writeFile(path.join(OUTPUT_DIR, "pairing.txt"), await page.locator("body").innerText());
  await page.screenshot({ path: path.join(OUTPUT_DIR, "pairing.png") });
  const isPaired = async () =>
    await page.evaluate(async () => {
      const snapshot = (await (window as unknown as AidenIpcWindow).aidenAPI.ipc.invoke(
        "remote:get",
      )) as { devices?: unknown[] };
      return (snapshot.devices?.length ?? 0) > 0;
    });
  for (let round = 0; round < 5 && !(await isPaired()); round += 1) {
    const pairing = (await page.evaluate(() =>
      (window as unknown as AidenIpcWindow).aidenAPI.ipc.invoke("remote:beginPairing", "lan"),
    )) as {
      qrPayload?: string;
      manualCode?: string;
      endpoint?: string;
    };
    await writeFile(
      path.join(OUTPUT_DIR, "pairing-code.txt"),
      `${pairing.manualCode ?? ""}\n${pairing.endpoint ?? ""}\n`,
    );
    await writeFile(path.join(OUTPUT_DIR, "pairing-payload.txt"), pairing.qrPayload ?? "");
    for (let tick = 0; tick < 120 && !(await isPaired()); tick += 1)
      await page.waitForTimeout(2_000);
  }
  expect(await isPaired()).toBe(true);
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "Back to app" }).click();
  await page.getByText(HERO_CHAT.title, { exact: true }).first().click();
}
