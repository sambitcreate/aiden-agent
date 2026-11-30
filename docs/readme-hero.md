# README hero image

`docs/assets/aiden-agent-app.png` shows the Mac app and the iPhone app side by side, paired to each other, so both halves show the same chats. Both are staged with demo data only, so the image never shows a real chat, workspace, or account.

## Refresh it

Run these on a Mac.

1. **Phone app.** Build the Debug `AidenOnTheGo` scheme into a dedicated iPhone simulator (other sessions may be driving the shared ones), set a clean status bar (`xcrun simctl status_bar <device> override --time 9:41 --batteryState charged --batteryLevel 100`) and light appearance, and open it on the **Add Computer** screen.
2. **Desktop, paired.** `npm run build`, then `AIDEN_README_HERO_PAIR=1 npm run readme:hero`. This launches the built app with a disposable profile and two demo workspaces ("Northwind Coffee" and "Personal"). It saves a placeholder Google Gemini API key (never validated, never used), so the model list shows the bundled Gemini API models. It then plays scripted chats: an interactive HTML infographic, a launch plan kept in Artifacts, and one chat left running.
   The app names itself "Studio Mac", turns on Local Network access and writes a fresh setup code to `test-results/readme-hero/pairing-code.txt` every minute. On the phone, tap **Use** next to Studio Mac, enter that code, and confirm. The capture notices the paired phone by itself and waits until then.
3. **Phone screenshot.** While the desktop capture is still running (so the running chat shows as in progress), take `xcrun simctl io <device> screenshot test-results/readme-hero/phone.png`. The desktop capture then selects Gemini 4 Neon, opens the model list and writes `test-results/readme-hero/desktop-content.png`.
4. **Compose.** `node scripts/compose-readme-hero.mjs test-results/readme-hero/desktop-content.png test-results/readme-hero/phone.png` draws the window frame and phone bezel and writes the 3560×2000 hero to `docs/assets/aiden-agent-app.png`.

Without `AIDEN_README_HERO_PAIR=1` the capture skips pairing and only writes the desktop half.

The capture is not a test and is not in any CI suite.
