import { readFile, writeFile } from "node:fs/promises";
import { expect, test, finishLmStudioOnboarding, chooseFolderlessWorkspace } from "../../../../tests/e2e/fixtures";
const fixture = JSON.parse(await readFile(new URL("./core.json", import.meta.url), "utf8"));
const reference = process.env.RUNE_UI_REFERENCE;
if (reference !== "f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc") throw new Error("Requires exact frozen f7 reference");
// Opt-in synthetic evidence, isolated in the UI lane's Cua Space. No live account.
for (const theme of ["light", "dark"] as const) {
  test(`questionnaire reference ${theme}`, async ({ aiden }, info) => {
    const {page} = aiden;
    await aiden.app.evaluate(({BrowserWindow}) => BrowserWindow.getAllWindows()[0].setContentSize(1200,800));
    await page.evaluate(async mode => {
      const ipc = (window as unknown as {aidenAPI:{ipc:{invoke(c:string,a?:unknown):Promise<unknown>}}}).aidenAPI.ipc;
      const appearance = await ipc.invoke("settings:getAppearance") as Record<string,unknown>;
      await ipc.invoke("settings:set", {appearance:{...appearance,mode,reduceMotion:"on"}});
    }, theme);
    await finishLmStudioOnboarding(page);
    await chooseFolderlessWorkspace(page, fixture.workspace);
    const reply = aiden.lmStudio.enqueueStreamedReply!(fixture.prompt);
    reply.push(fixture.reply); reply.finish();
    await page.locator("textarea").fill(fixture.prompt);
    await page.getByRole("button",{name:"Send message",exact:true}).click();
    await expect(page.getByText(fixture.reply,{exact:true})).toBeVisible();
    const prompt = "Choose the prototype review approach.";
    aiden.lmStudio.enqueueToolScenario!({prompt,calls:[{name:"ask_user_question",arguments:{questions:[
      {header:"Approach",question:"Which approach should we use?",multiSelect:false,options:[
        {label:"Small change (Recommended)",description:"Keep the existing flow and improve one step."},
        {label:"Explore first",description:"Compare alternatives before making a change."}]},
      {header:"Checks",question:"Which checks should we include?",multiSelect:true,options:[
        {label:"Keyboard (Recommended)",description:"Exercise focus and shortcuts."},
        {label:"Layout (Recommended)",description:"Check the minimum window."}]}]}}],finalText:"Synthetic questionnaire complete."});
    await page.locator("textarea").fill(prompt);
    await page.getByRole("button",{name:"Send message",exact:true}).click();
    await expect(page.getByRole("heading",{name:"Which approach should we use?"})).toBeVisible();
    const capture = async (state:string) => {
      for (const size of [[1200,800],[680,560]]) {
        await aiden.app.evaluate(({BrowserWindow},s) => BrowserWindow.getAllWindows()[0].setContentSize(s[0],s[1]),size);
        await page.mouse.move(size[0]-8,size[1]/2);
        await page.evaluate(async()=>{await document.fonts.ready;});
        await page.waitForTimeout(1000);
        const stem = info.outputPath(`${state}-${size[0]}`);
        await page.screenshot({path:`${stem}.png`,scale:"css"});
        await writeFile(`${stem}.aria.txt`,await page.locator("body").ariaSnapshot());
        await writeFile(`${stem}.json`,JSON.stringify({reference,theme,state,viewport:size,platform:process.platform,limitations:"Linux Electron font/chrome; synthetic card state only",controls:await page.locator('[role="tab"], [role="checkbox"], section button, section textarea').evaluateAll(nodes=>nodes.map(e=>({label:e.getAttribute("aria-label")??e.textContent,role:e.getAttribute("role"),selected:e.getAttribute("aria-selected"),checked:e.getAttribute("aria-checked"),disabled:e.hasAttribute("disabled")})))},null,2));
      }
    };
    await capture("ready");
    await page.getByRole("tab",{name:/Checks/u}).click();
    await expect(page.getByRole("checkbox",{name:/Keyboard/u})).toBeVisible();
    await capture("multi");
    await page.getByRole("tab",{name:/Approach/u}).click();
    await page.getByRole("button",{name:"Type your own answer"}).click();
    await page.locator("textarea").fill("A small, reversible step.");
    await capture("custom");
    // Teardown closes the synthetic pending question; no answer reaches a live service.
  });
}
