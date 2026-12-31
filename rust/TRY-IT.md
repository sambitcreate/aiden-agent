# Try the Rust Aiden

A trial copy of the new app that runs beside the Aiden you use now. It is for this Mac only, and it
starts empty: your chats, settings, keys and Bots stay with the installed app.

## Open it

The app is in `build/try-package` of the checkout that made it: **Aiden Agent Trial.app**.
Double-click it, or drag it to Applications first. Aiden may stay open; the two are separate apps.

- Its own data: `~/Library/Application Support/Aiden Agent Trial` and `~/.aiden-trial`.
- The first time you save a key, macOS keeps it under "Aiden Agent Trial Safe Storage" in the Keychain.
- It leaves the global shortcuts and `aiden://` links to your installed Aiden, and never updates itself.
- It works with real folders. Start with a folder you don't mind changing, or with a copy.
- Agents you wrote in `~/.aiden/agents` show up in it too, because every Aiden on a Mac shares that folder.

If macOS says the app can't be checked, it was copied from another Mac. This copy is not signed for that.

## Ten minutes

1. **Set up:** pick a name and a theme, then connect one AI provider.
2. **Chat:** ask something, and while it answers scroll up, type the next message and switch chats.
3. **File edit:** open a small project, ask for a change, and look at the approval card and the changed lines.
4. **Terminal:** open one in the side panel, run `ls` and something that keeps printing, and resize the panel.
5. **Browser:** open one in the side panel, visit a page, and ask Aiden what is on it.
6. **Bot:** make one, send it a message, and ask it to remind you in two minutes.
7. **Design:** turn on Design mode in a chat, ask for a small page, then move and edit it on the canvas.
8. **Banner:** start a longer task and switch to another app. macOS asks once about notifications; click the banner and you should land in that chat.
9. **Phone:** Settings, Connections, turn on Remote Access and pair your phone. It appears as a second computer.
10. **Live:** Settings, Voice & Speech, Aiden Live, add a Google key. Talk with the sound on the loudspeakers: Aiden should not answer itself, and you can interrupt it.

Write down anything that looks wrong, feels slow, or is not where you expect it. Quit with Command-Q and open it again: everything should still be there.

## Not in this copy

- **Computer use** and **Bot computers:** their programs (CuaDriver, lume and the Linux driver) were not on the Mac that built it.
- **Terminals that outlive the app:** they need the real signature, so here they end when you quit.
- **Updates, global shortcuts and usage data** are off.

## Remove it

Quit it, then delete:

- `Aiden Agent Trial.app`
- `~/Library/Application Support/Aiden Agent Trial`
- `~/.aiden-trial`
- anything named `com.sambitcreate.aiden-agent.trial` in `~/Library/Preferences`, `~/Library/Caches`, `~/Library/HTTPStorages` and `~/Library/Saved Application State`
- "Aiden Agent Trial Safe Storage" and "Aiden Browser Safe Storage" in the Keychain Access app

Then paste this into Terminal. It deletes the two Keychain entries the trial copy made for its Bots:

```sh
account="user-data:$(printf %s "$HOME/Library/Application Support/Aiden Agent Trial/bot-service" | shasum -a 256 | cut -d ' ' -f 1)"
security delete-generic-password -a "$account" -s com.aiden.bot-capability.rollback-authority.v1
security delete-generic-password -a "$account" -s com.aiden.bot-capability.bootstrap-consumed.v1
```

"Could not be found" is fine: that entry was never made. Don't skip this step, and don't delete these
two while you keep the trial's folder: a new trial copy that finds only one half keeps its Bots off.
If that happens, quit it and do this whole list again. Don't delete such entries by hand in Keychain
Access: your installed Aiden has two with the same names, and its Bots need them.

If you turned them on, also remove Aiden Agent Trial in System Settings under Notifications and under
Privacy & Security, and the second computer in the phone app.

To build it again, see "macOS trial copy" in [PACKAGING.md](PACKAGING.md).
