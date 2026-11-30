# README hero image

`docs/assets/aiden-agent-app.png` shows the Mac app and the iPhone app side by side, paired to each other, so both halves show the same chats. Both are staged with demo data only, so the image never shows a real chat, workspace, or account.

## Refresh it

Run these on a Mac.

1. **Phone app.** Build the Debug `AidenOnTheGo` scheme into a dedicated iPhone simulator (other sessions may be driving the shared ones), set a clean status bar (`xcrun simctl status_bar <device> override --time 9:41 --batteryState charged --batteryLevel 100`) and light appearance, and open it on the **Add Computer** screen.
2. **Desktop, paired.** `npm run build`, then `AIDEN_README_HERO_PAIR=1 npm run readme:hero`. This launches the built app with a disposable profile and two demo workspaces ("Northwind Coffee" and "Personal"). It saves a placeholder Google Gemini API key (never validated, never used), so the model list shows the bundled Gemini API models. It then plays scripted chats: a playable holiday-cup designer (an interactive HTML artifact), an opening-day run of show kept in Artifacts as a native visual, and one chat left running.
   The app names itself "Studio Mac", turns on Local Network access and, every four minutes (setup codes last five), writes a fresh setup code to `test-results/readme-hero/pairing-code.txt` and the full pairing payload to `pairing-payload.txt`. On the phone, tap **Add Computer**, then **Enter address and code**, paste the payload (or tap **Use** next to Studio Mac and enter the code), and confirm. The capture notices the paired phone by itself and waits until then. It then selects Gemini 4 Neon, opens the model list and writes `test-results/readme-hero/desktop-content.png`.
3. **Phone screenshot.** The desktop capture keeps the supplier chat running until `test-results/readme-hero/phone-done` exists (up to ten minutes). Open the phone's chat list, take `xcrun simctl io <device> screenshot test-results/readme-hero/phone.png`, then `touch test-results/readme-hero/phone-done` to let the capture finish.
4. **Compose.** `node scripts/compose-readme-hero.mjs test-results/readme-hero/desktop-content.png test-results/readme-hero/phone.png` draws the window frame and phone bezel and writes the 3560×2000 hero to `docs/assets/aiden-agent-app.png`.

Without `AIDEN_README_HERO_PAIR=1` the capture skips pairing and only writes the desktop half.

The capture is not a test and is not in any CI suite.
