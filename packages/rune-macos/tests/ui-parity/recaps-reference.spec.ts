import { writeFile } from "node:fs/promises";
import { expect, test, finishLmStudioOnboarding, chooseFolderlessWorkspace } from "../../../../tests/e2e/fixtures";
const reference = process.env.RUNE_UI_REFERENCE;
if (reference !== "f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc") throw new Error("Requires exact frozen f7 reference");
const questions = [
  {header:"Format",question:"Which format should we use?",multiSelect:false,options:[{label:"Plain text (Recommended)",description:"Keep the answer easy to read."},{label:"Markdown",description:"Use headings and lists."}]},
  {header:"Checks",question:"Which checks should run?",multiSelect:true,options:[{label:"Keyboard (Recommended)",description:"Check focus and shortcuts."},{label:"Layout (Recommended)",description:"Check the minimum window."}]},
  {header:"Guidance",question:"Any extra guidance?",multiSelect:false,options:[{label:"Use the default",description:"Keep the existing behavior."},{label:"Explore first",description:"Compare alternatives."}]},
  {header:"Optional",question:"Anything else?",multiSelect:false,options:[{label:"No extra changes",description:"Stay within this task."},{label:"Add notes",description:"Record useful observations."}]},
];
// Opt-in historical reference captures. Outcomes come from the real mock-backed question flow.
for (const theme of ["light","dark"] as const) {
  test(`settled question recaps ${theme}`,async({aiden},info)=>{
    const {page}=aiden;
    await aiden.app.evaluate(({BrowserWindow})=>BrowserWindow.getAllWindows()[0].setContentSize(1200,800));
    await page.evaluate(async mode=>{
      const ipc=(window as unknown as {aidenAPI:{ipc:{invoke(c:string,a?:unknown):Promise<unknown>}}}).aidenAPI.ipc;
      const appearance=await ipc.invoke("settings:getAppearance") as Record<string,unknown>;
      await ipc.invoke("settings:set",{appearance:{...appearance,mode,reduceMotion:"on"}});
    },theme);
    await finishLmStudioOnboarding(page);await chooseFolderlessWorkspace(page,"Notes");
    const recaps=page.getByRole("list",{name:"Your answers",exact:true});
    const capture=async(state:string)=>{
      for(const size of [[1200,800],[680,560]]){
        await aiden.app.evaluate(({BrowserWindow},s)=>BrowserWindow.getAllWindows()[0].setContentSize(s[0],s[1]),size);
        await recaps.last().scrollIntoViewIfNeeded();
        await page.mouse.move(size[0]-8,size[1]/2);
        await page.evaluate(async()=>{await document.fonts.ready;});await page.waitForTimeout(1000);
        const stem=info.outputPath(`${state}-${size[0]}`);
        await page.screenshot({path:`${stem}.png`,scale:"css"});
        await writeFile(`${stem}.aria.txt`,await recaps.last().ariaSnapshot());
        const cards=await recaps.last().getByRole("listitem").evaluateAll(nodes=>nodes.map(e=>{const r=e.getBoundingClientRect();return{text:e.textContent,x:r.x,y:r.y,width:r.width,height:r.height};}));
        await writeFile(`${stem}.json`,JSON.stringify({reference,theme,state,viewport:size,platform:process.platform,cards,limitations:"Linux Electron; settled authoritative mock-backed recap only"},null,2));
      }
    };
    for(const outcome of ["answered","dismissed","expired"] as const){
      const prompt=`Synthetic recap reference ${outcome}`;
      const scenario=aiden.lmStudio.enqueueToolScenario!({prompt,calls:[{name:"ask_user_question",arguments:{questions,...(outcome==="expired"?{timeoutSeconds:30}:{})}}],finalText:`Finished ${outcome} recap fixture.`});
      await page.locator("textarea").fill(prompt);await page.getByRole("button",{name:"Send message",exact:true}).click();
      await expect(page.getByRole("heading",{name:questions[0].question})).toBeVisible();
      if(outcome==="answered"){
        await page.getByRole("button",{name:"Next",exact:true}).click();
        await page.getByRole("button",{name:"Next",exact:true}).click();
        await page.getByRole("button",{name:"Type your own answer"}).click();
        await page.locator("textarea").fill("Keep it small.\nPreserve the existing flow.");
        await page.getByRole("button",{name:"Next",exact:true}).click();
        await page.getByRole("button",{name:"Skip",exact:true}).click();
      }else if(outcome==="dismissed"){
        await page.getByRole("button",{name:"Close questionnaire"}).click();
      }
      // Expiry has a genuine 30-second host deadline, not a UI clock or injected recap.
      await expect(recaps).toHaveCount(outcome==="answered"?1:outcome==="dismissed"?2:3,{timeout:45_000});
      await expect(page.getByText(`Finished ${outcome} recap fixture.`,{exact:true}).last()).toBeVisible();
      await expect(recaps.last().getByRole("listitem")).toHaveCount(4);
      if(outcome==="answered"){
        await expect(recaps.last()).toContainText("Plain text");await expect(recaps.last()).toContainText("Keyboard, Layout");
        await expect(recaps.last()).toContainText("Keep it small.");await expect(recaps.last()).toContainText("Skipped");
      }else{
        await expect(recaps.last().getByRole("listitem").first()).toContainText(outcome==="dismissed"?"Dismissed":"No answer");
      }
      expect(scenario.error).toBeUndefined();await capture(outcome);
    }
  });
}
