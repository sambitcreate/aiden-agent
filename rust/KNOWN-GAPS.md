# Known gaps of the Rust app

What the Rust app does not do, or does differently from Aiden for Electron v0.75.0, as of 2026-12-31. On the
Mac none of it was judged severe (P0 or P1). A few entries can lose something, or let one more request out, in a rare
moment; they say so. Most were found by reading the two programs side by side and were never seen on a screen.

- Mac first. Linux is paused; its own list is in the last section.
- Paths start in `rust/`. `D/` means `apps/aiden-desktop/src/`, `S/` means `apps/aiden-server/src/`.
- "As in Electron" marks something that is no better there. Defects of Electron that the Rust app does **not** have are
  in [electron-defects.md](../docs/plans/rust-rune-port/electron-defects.md).
- When you fix something, delete its line in the same change.

## What a person meets first

- Bot computers can't be set up or started: Set up, Update base and Start stay off until one was built on a real Mac. Settings says so. `D/bot_computers.rs` (`SET_UP_OFF`)
- Computer Use and form fill need CuaDriver.app in the package; a copy built without it says that it is not available. `xtask/src/packaging/helpers.rs`
- A package that is not signed with the Developer ID can't update itself and may ask for the Keychain again. `PACKAGING.md`
- A PDF's preview has no Save or Print, and a mail link in it opens the mail app without asking. `apps/aiden-browser-engine/src/engine/pdf_page.rs`
- The PDF viewer's own toolbar is dark and in English in every appearance. `apps/aiden-browser-engine/src/engine/pdf_page.rs`
- While a sign-in window or DevTools has the keyboard, Command-Q, M, H, R and zoom do nothing; Command-W and the edit keys work. `apps/aiden-browser-engine/src/popups/keyboard.rs`
- A sign-in window or DevTools that goes behind another window is hard to find again: it is in neither the Dock, Command-Tab nor the Window menu, and `popup.focus()` does not bring it forward. `apps/aiden-browser-engine/src/popups.rs`
- A sign-in window opens in the middle of the screen, not where the page asks. `apps/aiden-browser-engine/src/mac_app.rs`
- The browser stands still while a sign-in window is dragged, resized or shows a menu. `apps/aiden-browser-engine/src/mac_app.rs`
- Right-click on a word that is not selected: the menu has no Copy or Quote until text is selected. `features/transcript/src/list.rs`
- A right-click on a Bot opens the menu at its row, not at the pointer. `features/bots/src/bot_sidebar.rs`
- Selected text has Rune's paler colour and round corners instead of the system's highlight. `crates/aiden-ui`
- Text drawn as code outside code blocks, and inline code, stay in Menlo when another code font is chosen in Appearance. `crates/aiden-markdown`, `features/composer/src/views/follow_through_chips.rs`
- Two prices or a formula with none of `\`, `^`, `_` next to a letter (`2$x$`) stay as typed; so does `$x$` over a line break. `crates/aiden-markdown/src/math.rs`
- A formula with letters that the math fonts lack (Cyrillic, Chinese, €, µ, ²) shows its source. `crates/aiden-markdown/src/math.rs`
- A very tall display formula (some 16 lines of fractions) shows its source; an inline formula wider than the reply neither wraps nor scrolls. `crates/aiden-markdown/src/math.rs`
- The to-do list and helper chips take room above the message box; Electron floats them over the chat. `features/composer/src/views/shell.rs`
- Message history of the message box shows no time beside its rows. `features/composer/src/views/history.rs`
- Escape with only a skill chosen in the message box stops the reply; Electron lets it run. `features/composer/src/views/shell.rs`
- Files of an unsent message are gone after a restart; only the words are kept. `D/composer/drafts.rs`
- `/btw` side questions are missing in Usage and spending, and may start while the chat answers. `D/turns/btw.rs`
- An outside edit of `~/.aiden/config.json` shows only after a restart (no edit is lost). `crates/aiden-config/src/watch.rs`
- Profile offers Save where Electron opens the Mac's share sheet. `D/profile_page.rs`
- The Bot's message box shows no preview of the words while you dictate, and has no Live button. `features/bots-pages/src/composer_extras.rs`
- Attach and the microphone are off while a plan or an approval waits in a Bot's chat; a recording that already runs has no Stop button until the card is answered. `features/bots-pages/src/chat_pane_view/composer.rs`
- A model picked in a Bot's Settings, and "Use recommended", is saved at once; Revert does not take it back. `D/bots/ui.rs`
- "What I've learned" and Open work open inside the Bot panel instead of in place of the chat. `D/bots/side_panel/views.rs`
- A Bot has to sign in to its websites again: its browser sign-ins from Electron are not taken over (your own can be imported). `crates/aiden-browser/src/import/electron.rs`
- On loudspeakers Live can hear itself when a microphone or speaker other than the system's is chosen. `D/live/audio_devices.rs`
- macOS may lower music and videos while Live's echo-cancelled microphone runs. `D/live/voice_unit.rs`
- A paired computer's approval has only Allow once and Deny: no wider scopes, previews or keyboard answers. `features/peers/src/remote_chat_view/prompts.rs`
- The command palette has tabs (All, Chats, Bots, Models) that Electron does not have, and lists all models instead of 50. `D/command_palette/tabs.rs`, `D/command_palette.rs`
- The feature gallery hides a tile's description until the pointer or the focus is on it. `features/onboarding/src/gallery.rs`
- Settings, Providers has no "Connect Tailscale server" button; "Add custom endpoint" does the same with a typed address. `features/providers/src/page.rs`

## Chats and the message box

- When you stop a run, a call that ended with an error stays "failed"; Electron shows it as cancelled. `crates/aiden-agent-runtime`
- A `/worktree <branch>` that fails shows its reason and then "That app action is unavailable right now." `features/composer/src/views/commands.rs`
- Session details show times in one fixed form, not the Mac's. `D/composer/session_dialogs.rs`
- Chat 1 to Chat 9 stay enabled when there is no such chat, and do nothing. `D/commands.rs`
- Queued messages, the message history, "Edit in fork" and Quick Chat show quotes as their raw framed text; chat titles and branch names start from it too (as in Electron, except Quick Chat). `crates/aiden-composer-core`, `D/quick_chat/view.rs`
- An early Stop of a queued message gives back its quotes as chips, but its review comments as text. `crates/aiden-composer-core/src/draft_store.rs`
- More than 10 quotes in several steers: only 10 come back after a Stop. `crates/aiden-composer-core/src/draft_store.rs`
- "Continue in a new chat" carries words and files, but leaves quotes and review comments in the old chat. `D/workspace_folder.rs`
- Text selected inside a fork's summary card can be quoted as if it were a reply. `features/transcript/src/fork_summary.rs`
- The card of a grabbed element does not close on a click beside it. `features/composer`
- A message with design comments, sent just before another chat is opened, also stays as a draft in its own chat. `features/composer/src/views/shell.rs`
- A prompt given back after Stop is on disk only 0.4 s later; a crash in between loses it. `D/composer/drafts.rs`
- Unsent words for a Bot on a paired computer are not kept on disk. `D/bots/message_boxes.rs`
- Words typed for a Bot that another device deletes stay in the drafts file until the next start. `D/composer/drafts.rs`
- Drafts of new chats that Electron never sent are not taken over. `D/launch/electron_data.rs`
- A Temporary draft can be moved to a project, and is then refused when sent (as in Electron). `D/workspaces.rs`
- A chat saved under a custom provider's old id does not find that provider. `crates/aiden-chats/src/store.rs`
- A message whose only attachments are of a kind Aiden doesn't know gives no sign that something is hidden. `crates/aiden-chats/src/message_fields.rs`
- A field of a newer format inside a known attachment is dropped at the first save (as in Electron). `crates/aiden-chats/src/message_fields.rs`
- A reply with attachments of unknown kinds can be saved with more than 20 in all; Electron then hides the whole list. `crates/aiden-chats/src/store.rs`
- When a chat can't be read for a moment after a turn, the open chat goes blank with "Try again", and Quick Chat drops the finished reply without a word. `D/hosts/transcript.rs`, `D/quick_chat`
- A message that can't be saved shows the store's own words with the path of `config.json`. `features/composer/src/views/shell.rs`
- Quick Chat says nothing when "Save to Chats" worked or failed, or when a model is refused. `D/quick_chat/state.rs`
- The projects in Quick Chat's target menu scroll together with the rest of the menu. `D/quick_chat/view.rs`
- A long code line of 1,000 to 20,000 characters is coloured here and plain in Electron; a block over 128 KiB loses its colours at the end. `features/transcript`
- An image and a PDF of one message: a PDF opened while the image still loads gets a gallery without it. `features/transcript/src/attachments.rs`
- After a mouse press inside a reply its buttons do not stay visible; they follow the pointer and the keyboard focus. `features/transcript/src/bubble.rs`
- A long reply in a bubble has no "More below" chip. `features/transcript/src/bubble.rs`
- Cards view: resting on a dot does not move to its turn, a right-click opens no menu, the keyboard focus gets lost after 11 dots, and older messages of a paired computer's chat can't be loaded. `features/transcript/src/turn_deck/mod.rs`
- Cards view: the dots' hint has the old look. `features/transcript/src/turn_deck/mod.rs`
- With more than 8 MB of formula pictures in a chat, a row can show its source for a moment and jump. `crates/aiden-markdown/src/math.rs`
- A formula that the engine refuses in one unlucky moment stays as source until a restart. `crates/aiden-markdown/src/math.rs`
- `<Math>`, `<Kbd>`, `<Badge>` and `<Icon>` inside a visual's text or table cell show as plain characters. `features/transcript/src/visuals.rs`
- An approval shortcut answers the card that is current when the key is handled, not the one that was drawn. `features/approvals/src/card.rs`
- A phone's approval card for a file edit shows only the path (as in Electron). `crates/aiden-remote-host/src/approval_card.rs`
- An edit whose path is over 1,024 characters shows no preview on its card (as in Electron). `crates/aiden-shared/src/tool_approval_preview.rs`

## Models, context and cost

- The context estimate before sending leaves out the skill list and the branch line, so it is a little low. `D/hosts/transcript.rs`
- It counts tools for a model whose Tool calling is off. `D/hosts/transcript.rs`
- While a reply runs, the meter counts what tools gave back only once the reply is saved. `D/prompt_cache.rs`
- Every update of the window prices the open chat's whole history; a chat with megabytes of tool output may make typing heavier (not measured). `D/hosts/transcript.rs`
- A Stop pressed while Git records a finished turn saves the complete answer as stopped, and the time shown includes the recording. `crates/aiden-chat-orchestration/src/service.rs`
- A custom model that reads PDFs and allows one image counts a PDF as an image and refuses both together. `D/turns/generation.rs`
- When the limit of images is full, some older tool pictures are left out of the request that Electron would send. `crates/aiden-agent-runtime/src/media/mod.rs`
- With two waiting messages that hold more than 8 pictures in all, the model does not see all pictures of the first. `crates/aiden-agent-runtime/src/media/mod.rs`
- A saved provider with a models.dev name gets its limits from the shipped list only. `D/turns/generation.rs`
- On the desktop some fixed instructions come after the remembered facts, so chats with different facts share less of the provider's cache. `crates/aiden-chat-orchestration/src/service.rs`
- When a chat's history can't be read at the start of a turn, that turn has no advice about saving memory. `crates/aiden-chat-orchestration/src/service.rs`
- A change to AGENTS.md during a run is lost if the run is shortened between steps. `crates/aiden-agent-runtime/src/harness.rs`
- A letter outside ASCII directly before an `<mcp_servers>` or agents tag in hand-written instructions stops the reply. `crates/aiden-chat-orchestration/src/generation/context.rs`, `src/prompt/sections.rs`
- A summary that the model ended by asking for a tool is still stored. `crates/aiden-compaction/src/engine.rs`
- A connector tool with a parameter name that providers refuse makes the whole request fail (as in Electron). `crates/aiden-chat-orchestration/src/mcp.rs`
- Google AI Ultra is not offered (as in Electron). `crates/aiden-pi-ai/data/providers/google-ai-ultra.json`
- Google access tokens from a service account are not on the list of secrets to mask; no place that prints one was found. `crates/aiden-pi-ai/src/google_credentials.rs`
- When a key is replaced, the old one is off the masking list a moment before the new one is on it. `crates/aiden-secrets/src/provider_keys.rs`
- A Bot, routine or phone turn in the first moments of the one start that moves an old API key can fail once with "no key". `D/providers/legacy_keys.rs`
- Resetting the setup in the same moment can leave that moved key behind. `D/onboarding_reset.rs`
- Some usage events are never sent: approval mode, direction adopted, point used, drift checked, app frame added. `D/design/runtime.rs`

## Tools, helpers and started chats

- `share_image` is offered only to Bots, not in ordinary chats with a folder. `D/bots/agent_tools.rs`
- Files an Antigravity reply writes do not refresh the panels at once, and its design pages are not placed on the canvas. `D/turns/acp.rs`
- An agent such as Claude Code is not told that Aiden's tools carry the `aiden_` prefix, so it may say it has no such tool. `crates/aiden-acp/src/runtime.rs`
- Temporary chats and phone turns are offered `propose_goal`; Electron withholds it. `D/turns/tools.rs`
- A goal round without a window is still offered to save and forget facts; the card is always shown. `D/turns/tools.rs`
- A helper that waits for an approval looks like one that works in the lists. `crates/aiden-transcript-core/src/subagent_helper_chat.rs`
- The SubagentStop hook does not run for helpers of ordinary chats. `crates/aiden-subagents/src/supervisor.rs`
- A helper that starts with a copy of the chat gets no PDF and is not told. `crates/aiden-subagents/src/forked_context.rs`
- Helpers with the chat's context never reuse its warm prompt cache, which costs a little more. `D/subagent_background_host.rs`
- A connector that does not answer can delay a reply by up to 3 s, though no helper asked for it. `D/subagents_ui.rs`
- If the web and connector access of a background helper can't be made, it works without and nothing says so. `D/subagent_supervisor_bridge.rs`
- After a failed recovery at the start, helpers left by a crash stay open until the next restart. `D/subagent_background_host.rs`
- If `config.json` can't be read at a reply's first helper action, later helpers of that reply are refused too. `D/subagents_ui.rs`
- An open helper's detail does not follow new activity; press Jump to latest. `features/subagents/src/detail.rs`
- Helpers save up to 32 steps and use other words than Electron; the "writing" mark never shows. `crates/aiden-transcript-core/src/subagent_view.rs`
- The helper list stands 12 points further in than Electron's. `features/subagents/src/panel.rs`
- A helper's Stop does not interrupt a stuck file read before its 60 s are over. `crates/aiden-subagent-tools/src/child_harness.rs`
- A helper record with another version or unknown keys is accepted, and the keys are lost at the next save. `crates/aiden-subagents/src/authority_v2.rs`
- The helper run file is indented, so its 8 MiB limit is met sooner; long helper conversations are written four times a second. `crates/aiden-subagents/src/run_store_v2.rs`, `src/transcript_store.rs`
- In Electron, a helper conversation saved here shows a step a few letters early if emoji come before it. `crates/aiden-subagents/src/transcript_store.rs`
- Very long lines of one odd shape in a helper's text take seconds to mask. `crates/aiden-subagents/src/safe_text.rs`
- Helper history from Electron with hundreds of long answers takes some seconds to load once, in the background. `crates/aiden-subagents/src/stored_text.rs`
- A message to a started chat whose background-work turn runs is refused instead of waiting (as in Electron). `crates/aiden-chat-orchestration/src/child_chats/service.rs`
- After 10 minutes a finished background-work turn reads "idle" instead of "done" (as in Electron). `crates/aiden-chat-orchestration/src/child_chats/service.rs`
- A lead can hear "stopped" while a helper that was moved to the background still works. `D/turns/acp/background_cards.rs`
- The end of a started chat can be told under the wrong run when a host run was removed meanwhile. `crates/aiden-chat-orchestration/src/child_chats/settlement.rs`
- A lead's Stop in the same few milliseconds as your own message can cancel your turn. `D/child_chats.rs`
- The search in files checks a very long pattern without looking at Stop. `crates/aiden-tools/src/coding/grep.rs`
- An edit whose changes lie far apart may show only the first one in its short diff (as in Electron). `crates/aiden-tools/src/coding/edit.rs`
- An edit that looks for blank text only, with "replace all", joins every line of the file (as in Electron). `crates/aiden-tools/src/coding/edit.rs`
- "Replace all" with very many matches in one huge line can't be stopped. `crates/aiden-tools/src/coding/edit.rs`
- A text file over 8 MB that mentions `%PDF-` near its start is refused as too large a PDF (as in Electron). `crates/aiden-tools/src/coding/pdf.rs`
- PDFs: text that only limits printing stays unread, text in form objects counts as a scan, and old fonts lose curly quotes and ligatures (as in Electron). `crates/aiden-pdf/src`
- Durable jobs and tool effects are saved more slowly than in Electron v0.75.0, and a deleted chat can wait up to 5 s for another reader. `crates/aiden-agent-runtime/src/effects/journal.rs`, `crates/aiden-bot-runtime/src/durable_jobs/store.rs`

## Bots

- When the connection fails half way and the answer is asked for again, the first half stays in the chat as a bubble with "Stopped". `crates/aiden-bot-runtime/src/durable_harness/compacting.rs`
- While a Bot waits to ask its model again, the chat only shows that it works. `crates/aiden-bot-runtime/src/bot_execution/compaction.rs`
- A hosted model that fails with a server error pauses the Bot with the unknown-cost card (as in Electron). `crates/aiden-bot-runtime/src/bot_execution.rs`
- A refusal with only "413" pauses the Bot for spending before it shortens the chat. `crates/aiden-shared/src/provider_failure.rs`
- A Bot never starts its summary ahead of the limit, so you wait for it. `crates/aiden-bot-runtime/src/bot_execution/compaction.rs`
- A Bot has no Compact of its own. `crates/aiden-bot-runtime/src/durable_harness/compacting.rs`
- A stopped command of a Bot loses what it had printed; the Bot can't tell you. `crates/aiden-bot-runtime/src/bot_execution`
- A Bot with chosen connectors that gets its first message within seconds of a busy start may stop as interrupted; Resume works (as in Electron). `crates/aiden-bots/src/runtime_inventory_lease.rs`
- A Bot's question with several parts: the part tabs can't be pressed, and an answered part has no check. `features/bots-pages/src/look/question.rs`
- The recommended answer is not chosen beforehand. `features/bots-pages/src/look/question.rs`
- With an empty note at a hand-off, Send is on and marks the step done. `features/bots-pages/src/chat_pane_view/composer.rs`
- The approval buttons keep the keyboard focus from one card to the next. `features/bots-pages/src/chat_pane_view.rs`
- A swapped "Pasted image.png" in a message sent again can count as the same message, only when the refused one had been recorded after all. `features/bots-pages/src/chat_pane.rs`
- The Bot's message box gives no sign while files are dragged over it, and takes no quotes or review comments (the latter as in Electron). `features/bots-pages/src/composer_extras.rs`
- The Connect card shows a plug instead of the app's logo; after one failed Keychain read it stays on Connect until the chat is opened again. `features/bots-pages/src/chat_pane_view/cards.rs`, `crates/aiden-bot-runtime/src/live_projection/cards.rs`
- Several Connect cards are looked up one after another, so the chat opens later. `crates/aiden-bot-runtime/src/live_projection/cards.rs`
- "Forget all" closes its question before the answer is there. `D/bots/ui.rs`
- A memory longer than 500 characters can be typed and is refused on Save. `features/bots-pages/src/memory_page/view.rs`
- Open work and Bot messaging stay usable while their list is read again, so a quick second press is refused. `D/bots/side_panel`
- The "Clear" section of a Bot's Settings is empty. `features/bots-pages/src/advanced.rs`
- A Custom Bot saved before v0.31 can't save its access; choose "Use everything" or make a new Bot (as in Electron). `crates/aiden-bots/src/capability/bindings.rs`
- A local server that names its model by a path (`/models/llama`) can't be a Bot's model (as in Electron). `crates/aiden-bots/src/capability/bindings.rs`
- The memory step before a summary counts for the Bot, not for the run's own limit; the spending limit is asked once per summary. `D/bots/learning.rs`, `crates/aiden-bot-runtime`
- After a crash at one exact moment a free local model's failed answer asks for a cost confirmation, or one memory review fails. `D/bots/execution_port.rs`, `D/bots/learning.rs`
- When the skill key can't be read at the start, the Bots list shows an error instead of the Bots. `crates/aiden-bots/src/application_service.rs`
- One Bot with a missing folder or model stops the whole list at the start (as in Electron). `crates/aiden-bots/src/application_service.rs`
- Opening a Bot's settings from an issue does not bring Aiden's window forward. `D/bots/live.rs`
- When a card opens in a rare place of the start, no notification is sent; the card shows. `crates/aiden-bot-runtime/src/bot_handoff_notifications.rs`
- A Bot's script that declares its own `tools` fails with a syntax error, and a failed call to a tool named like `call` or `bind` is not thrown. `crates/aiden-bot-runtime/src/bot_extension.rs`
- An edit whose list comes as text is refused and the model has to send it again. `crates/aiden-bot-runtime/src/tool_adapter.rs`
- A Bot's requests are a few words longer than in Electron. `crates/aiden-bot-runtime/src/bot_extension.rs`
- In a session-start hook, "compact" can be named though the summary failed. `crates/aiden-bot-runtime/src/bot_extension.rs`
- Look: the row menu does not show the bubble's shortcut, a working Bot's line has no shimmer, own messages are up to 512 px wide in a narrow column, the plan joins its count with a dot, Stop beside a routine is a filled button, and the box is not tinted while it has the keyboard. `features/bots/src/bot_sidebar.rs`, `features/bots-pages/src`
- The page of a Bot whose chat is in a bubble was never compared with Electron's. `features/bots/src/bot_bubble_card.rs`
- Bots on a paired computer: Find counts addresses behind links, and there is a Find button that Electron lacks. `features/bots-pages/src/remote_bot_chat_view.rs`
- Leaving a paired Bot's chat while an old message is only looked at with the up arrow saves it as the draft. `D/bots/ui.rs`
- The access card of a paired Bot is answered without its number, so a press in the frame in which it changes could reach the next one. `features/bots-pages/src/remote_bot_chat_view.rs`

## Routines and scheduled tasks

- A failed or cut-off routine reads "The Bot was interrupted…" instead of the real cause. `crates/aiden-bot-runtime/src/bot_session_service/routine_sessions.rs`
- While a routine's own file can't be read, its event runs, retries and catch-ups are refused and reported. `crates/aiden-bots/src/scheduled_routines.rs`
- An answer found again after a crash is delivered without the check for unproven claims. `crates/aiden-bots/src/scheduled_routines/filed.rs`
- A catch-up cut off by an update can run a second time. `crates/aiden-bots/src/scheduled_routines.rs`
- A routine can still start just after its Bot was paused (as in Electron). `crates/aiden-bot-runtime/src/bot_session_service.rs`
- After a crash while a routine is deleted, its folder stays until the Bot is deleted. `crates/aiden-bots/src/scheduled_routines.rs`
- A blocked run's card is not linked to its routine and stays after a good run. `crates/aiden-bot-runtime/src/bot_execution.rs`
- Phones and paired computers are not told which routines run now (nor does v0.75.0 tell them). `crates/aiden-remote-server`
- Find sources for a task can't be stopped, hides the connector's own reason, and its answer lands in whatever editor is open. `D/scheduled_ext/view.rs`, `D/schedule_runtime/connectors.rs`
- A task that watches Mail does not ask for its source again after the sign-in changed. `D/schedule_runtime/connectors.rs`
- Find sources asks a Composio connector whose address was changed and says "Restore the trusted Composio preset." `crates/aiden-schedule/src/connector_discovery.rs`
- A code check runs its connector calls one after another, so many slow calls end at 30 s. `crates/aiden-schedule/src/script.rs`
- A check's script gets no `AIDEN_` variables at all; Electron removes only Aiden's keys. `crates/aiden-schedule/src/script.rs`
- A trial copy looks for global scripts in `~/.aiden/scripts`. `crates/aiden-schedule/src/script.rs`
- Testing a check with connectors and Read-only answers with an error instead of "unavailable". `crates/aiden-schedule/src/application.rs`
- A task in a worktree that is being moved or removed is not refused. `D/schedule_runtime.rs`
- "New task defaults" does not open by itself when the connectors can't be read. `features/scheduled/src/settings_page.rs`
- A page shown by a run without a window in a design chat is still placed on the canvas. `D/turns/post_turn.rs`
- A command of a run without a window still finds the device helper of an earlier turn. `D/turns/tools.rs`
- A watch that finds nothing new rewrites `event-routines.json` each time. `crates/aiden-bot-routine-events/src/store.rs`
- Running the Calendar check or the connection inspection in Settings replaces a record of a newer Aiden. `D/hosts/settings.rs`
- A Pause in the same microseconds as a goal's next round is overwritten. `crates/aiden-goals/src/loop_engine.rs`

## Browser

- A window opened by a page on a busy tab, or a preview, can stand still once its tab is hidden (seen in tests). `crates/aiden-browser/src/engine/tab_residency.rs`
- Reload on a tab whose engine has ended says so instead of opening the page again; a Bot's crashed tab comes back only when the window next wakes. `crates/aiden-browser/src/engine/opening.rs`, `D/browser.rs`
- Deleting a browser profile, a Bot or the last private tab in the first seconds of a tab's opening may leave cookies behind. `crates/aiden-browser/src/engine.rs`
- An address the assistant opens waits in the tab's queue without asking for the approval again. `crates/aiden-browser/src/engine.rs`
- One more page than in Electron can stay awake in the background. `crates/aiden-browser/src/engine/tab_residency.rs`
- A tab without a page leaves the strip when another tool is chosen. `D/environment_ui.rs`
- In a window about 390 wide the device toolbar is cut off; "Hide device toolbar" is in the More menu. `features/browser/src/panel.rs`
- Colour fields of an annotation open no colour picker. `features/browser/src/annotation.rs`
- "Capture screenshot" has no "(shift to record)" hint, "Find in page" is an extra row, and the empty Bot browser's words stand to the left. `features/browser/src/more_menu.rs`, `src/panel.rs`

## Environment, Git and files

- Review: the second Shift-click after an upward one extends from the upper line. `D/git_review_diff/comments.rs`
- Review's added and removed lines are a little stronger in colour, and it has Push and Commit buttons and a Unified/Split row that Electron keeps in menus. `D/git_review_panel`
- Opening one file's changes runs the whole review twice, which is slow in a large repository. `crates/aiden-git/src/review.rs`
- Every finished tool, reading ones too, reads the Git panels again; one file write does it twice. `D/turns/mod.rs`, `crates/aiden-worktrees/src/git_query_sync.rs`
- A branch changed in a terminal while its workspace was closed for less than 5 s shows late. `D/git_queries.rs`
- Without an event from the system, a Git change shows only at the next look or window focus. `D/git_queries.rs`
- A branch change that ends after you moved to another workspace closes that one's branch picker and its typed name. `D/environment_ui/branches.rs`
- The push list offers a remote that has only a push address. `crates/aiden-git/src`
- When GitHub stalls half way, the message says it could not be reached. `D/github_pr.rs`
- A file restored after deleting a worktree can be missing after a power loss at that moment. `crates/aiden-worktrees/src/snapshot.rs`
- Undo of a turn: quitting in the middle leaves some files restored and some not (as in Electron). `crates/aiden-git/src/turn_checkpoints.rs`
- Undo of a turn deletes ignored files inside a folder that took a file's place, and an ignored file that the turn committed. `crates/aiden-git/src/turn_checkpoints.rs`
- Files hidden from Git (skip-worktree) seem changed by the turn, or keep it from being recorded; so does a sparse checkout with a file outside it (as in Electron). `crates/aiden-git/src/turn_checkpoints.rs`
- Recording a turn reads every tracked file: 1.5 to 3.5 s for 17,000 files (as in Electron). `crates/aiden-git/src/managed.rs`
- A program that runs in a terminal does not stop an undo (as in Electron); nor do a phone's commit or a goal round that starts at that moment. `crates/aiden-chats/src/checkpoint_restore_safety.rs`
- After a refused undo the footer can show "Rolling back…" until another chat is opened, and the keyboard focus is lost. `D/turns/rollback.rs`, `features/transcript/src/turn_checkpoint.rs`
- Records of turns stay in the old repository when a chat moves, its workspace was removed first, or a reply is not saved. `D/chat_application.rs`
- The coloured preview of a file whose text changes underneath can stay old until the next frame; the same path in two workspaces keeps the preview and Review's comments. `D/environment_ui/files/preview.rs`, `D/git_review_diff/mod.rs`
- A long Markdown file in Files is drawn as one piece (not measured). `D/environment_ui/files/markdown_preview.rs`
- Terminal: its saved history is not written again after another program emptied the file, and on a very busy Mac a terminal ends at an update. `crates/aiden-terminal/src/history.rs`
- Terminal: with many or long tab names the row of tabs does not scroll sideways; the last tabs run under the buttons. `features/terminal/src/view.rs`
- A saved page: changes made just before switching to another workspace's chat are not on disk after a restart. `features/transcript/src/artifacts_panel.rs`
- An older version of a saved page does not read its sources again until Refresh. `features/transcript/src/artifacts_panel.rs`
- A saved page's Refresh does not turn, a result stands as a line instead of a toast, and a workspace file of more than 20,000 lines is refused (Electron: 50,000). `features/transcript/src/artifacts_panel/view.rs`, `crates/aiden-artifacts/src/file_policy.rs`
- A page's command that is still running when Aiden quits, or that ignores a polite stop, goes on. `crates/aiden-artifacts/src/runner.rs`
- An Artifacts tab can stay open though it is empty. `D/artifacts_ui.rs`

## Design, Images and devices

- A new page file saved while the folder watch still starts is seen only at the next save. `crates/aiden-design-canvas/src/canvas_store/watch.rs`
- A page that needs more than 2 s after loading to report is taken for missing until the next save. `features/design-mode/src/nodes/file_node.rs`
- A new route can show the app's own "Not found" until a reload. `crates/aiden-design-canvas`
- A save noticed late, or in the moment a card starts, gives no "updated" toast or dot. `crates/aiden-design-canvas/src/app_frames/app_save_watch.rs`
- When the canvas page is changed while the question for the app's home frame waits, the frame lands on the page shown before. `D/design/runtime.rs`
- After quitting in design mode, the sidebar stays closed at the next start on an ordinary chat. `D/design/layout.rs`
- An unreadable chat is taken for a deleted one when an undo brings back its page. `D/design/runtime.rs`
- A frame that reloads itself all the time can put off the canvas's save until quitting. `features/design-mode/src/canvas_shell/design_canvas_sync.rs`
- When the browser engine does not answer, other frames wait behind up to three time limits. `D/design/page_host.rs`
- Exports of tall pages can miss a row that was drawn late. `D/design/export_render.rs`
- Dictate is missing in the box for design comments. `features/design-mode/src`
- Look: dialogs stand in the middle of the canvas, only the title row of a chosen node is tinted, frame titles keep their size when zooming, the page menu has no greatest height, the line beside the side panel is missing, and paths in the component picker are not in the code font. `features/design-mode/src`
- The wheel over the canvas's overview map moves instead of zooming; a press on Images' map jumps. `features/design-mode/src/canvas_shell/design_canvas_view.rs`, `features/images/src/views/canvas.rs`
- A phone's turn in a design chat gets the design instructions though it has no canvas tools. `D/app.rs`
- Images: a node without a saved size is only 48 points high, so its fields hang below it; the page shows the chat's top bar above its own. `features/images/src/views/nodes.rs`, `D/view.rs`
- After "Discard" with Aiden left running, a later edit still waiting for its save is skipped when the system ends Aiden. `D/create_images.rs`
- Devices: leaving the 3D view during a touch leaves the finger down; one refused connection ends the device log; a time limit over SSH reads "Could not connect". `D/devices_3d.rs`, `D/devices.rs`, `crates/aiden-devices`

## Settings and first start

- "Other Custom Provider" in the first start needs Continue after Save. `features/onboarding/src/machine.rs`
- The first start puts the keyboard in the name field, not on the heading. `D/hosts/onboarding.rs`
- The form-fill model that Electron downloaded is not found, so it can't be removed here. `D/computer_use.rs`
- Storage counts copies of some chat stores as "Other". `crates/aiden-storage-usage/src/inventory.rs`
- The export of diagnostics does not warn that memory dumps can hold prompts, and there is no export with dumps. `features/settings/src`
- With a damaged `settings.json`, Notifications shows previews as on while banners show only phrases. `features/settings/src/notifications.rs`
- An empty `diagnostic-health.json` turns health counts off until it is removed. `crates/aiden-analytics/src/diagnostic_health.rs`
- Skills: a description that Electron refuses is accepted here, and one odd way to close a list is refused. `crates/aiden-skills/src/discovery.rs`
- The remove button of the last web search destination gives no reason. `features/settings/src`
- The setup page of a Mac app connector names neither the version needed nor the Homebrew command. `features/settings/src/mcp/mac_app_setup.rs`
- Sign-ins of retired connectors and the old voice models folder are never removed. `crates/aiden-settings-service/src/config_store.rs`, `crates/aiden-voice/src/local_speech/downloads.rs`
- A shared fact can leave Settings, Memory until a chat recalls it when two workspaces are joined. `crates/aiden-memory/src/writer.rs`
- Many lists treat a click on the chosen option as a change; the memory label of Workspace settings has no icon. `features/providers`, `features/models`, `features/onboarding`
- An info hint opens by itself when a dialog gives the focus back. `crates/aiden-ui/src/components/overlay.rs`
- The hook's digest hint can lie under the text below it. `features/settings/src/hooks/detail.rs`
- The folder path in Workspace settings wraps instead of being cut. `features/settings/src/workspace_settings.rs`
- Time fields of routines show 22:00, not 10:00 PM. `features/bots-pages/src/routines/editor.rs`

## Look

- Font smoothing changes at once only in the main window. `D/app.rs`
- A dialog opened with the mouse does not shade the button that has the focus. `crates/aiden-shell/src/dialogs.rs`
- Some numbers have no equal digit width: context meter, model details, Review's line numbers. `features/composer`, `features/models`
- Longer texts break greedily; Electron evens out the lines. `crates/aiden-ui`
- Some small labels are slightly bolder; "Done" and "Out of date" badges are stretched; the return arrow of a shortcut is smaller. `features`
- The side panel button keeps its "open" icon while the panel is open. `crates/aiden-shell/src/top_bar.rs`
- A menu option for a provider without a logo shows no letter. `crates/aiden-ui/src/components/overlay.rs`
- A refused undo has the small shared buttons; the shared Bot card has round instead of squircle corners. `features/transcript/src/turn_checkpoint.rs`, `features/bots/src/shared_cards.rs`
- The dictation pill shows all words in one colour, does not rise in, and draws its wave from one level. `features/voice/src/pill.rs`
- With SF Mono or Inter installed, the two apps pick different faces. `crates/aiden-ui/src/typo.rs`
- A story's picture may differ from Electron's in edge smoothing; 104 such pictures are accepted by name. `features/*/tests/golden/accepted`

## Moments in which the window stands still

Each is short, and Electron does the same work beside its window.

- Sending in or opening a chat with many pictures, saving a finished reply, forking, moving a chat into a project, "Continue in a new chat", deleting a chat. `D/turns/mod.rs`, `D/turns/fork.rs`, `D/attach_workspace.rs`, `D/chat_application.rs`
- Exporting a chat, copying a picture, attaching files, reading skills for the message box (every 5 s). `D/chat_copy_export.rs`, `D/attachment_intake.rs`, `D/turns/skills.rs`
- A steer whose UserPromptSubmit hook is slow. `D/turns/mod.rs`
- Browser screenshots, recording, Element Grab and Annotate; opening a workspace page in the browser. `D/browser.rs`, `D/browser_screenshot.rs`
- Rendering a design capture; the Library's text file with one very long line. `D/design/export_render.rs`, `features/bots/src/bot_panel/library.rs`
- Closing a terminal tab, Git's remote for the sidebar, Bot computer settings (up to 2 s). `D/terminal.rs`, `D/github_pr.rs`, `D/bot_computers.rs`
- The start: interrupted pictures, unfinished worktree deletions and left temporary chats are cleared before the first frame. `D/startup_artifacts.rs`, `D/app.rs`
- "Create Bot" from a chat or the first start with a connector that does not answer (up to 10 s). `D/app_proposals/commit/bots.rs`
- The list of saved pages; agent settings read recent helper runs in every frame. `D/artifacts_ui.rs`, `features/settings/src/subagents.rs`

## Phones, paired computers and Remote Access

- A prompt that is only a PDF is an empty bubble on phones. `crates/aiden-remote-server`
- With Skills off, a message from a phone makes the model read "[Document unavailable]" for the chat's PDFs. `D/remote_api.rs`
- A project behind a linked folder answers 409 for a linked file, and the phone does not list the folder instead (as in Electron). `crates/aiden-remote-host/src/files/by_path.rs`
- A routine's report after a failed turn takes away Retry on the phone; sending the words again works. `crates/aiden-remote-server/src/bots/session.rs`
- A run that needs more than 20 s to start refuses a phone's message, and the same words get that answer again. `crates/aiden-chat-orchestration/src/service/run_input.rs`
- A phone's message in the first moments of a run can be saved out of order. `crates/aiden-chat-orchestration/src/service/run_input.rs`
- Removing a phone while its message waits for a run holds Settings for up to 20 s, and that message still arrives. `D/remote_access.rs`
- Phones may show a Bot as idle a moment before its last answer. `crates/aiden-remote-server/src/bots/session.rs`
- Each Bot's state is read one after another for the first list. `S/serve_startup/bot/signals.rs`
- A sleeping phone's connection is given up later, and a phone over its limit after up to 30 s. `crates/aiden-remote-server/src/server.rs`, `src/sse.rs`
- A long upload right after a refused one can be cut after 30 s. `crates/aiden-remote-server/src/server/connection.rs`
- A progress frame published right before the server stops can be lost; the next read brings it. `crates/aiden-remote-server/src/sse.rs`
- Phones don't hear that a computer had frozen; they show a plain connection error. `crates/aiden-remote-server`
- A pairing answer that is cut or stalls ends the pairing instead of trying again. `crates/aiden-peer/src`
- A paired computer whose clock runs ahead shows its pause as recent for too long (as in Electron). `crates/aiden-peer/src/hosts/freeze_notice.rs`
- While Remote Access still starts, this computer can list itself for pairing. `crates/aiden-peer/src/discovery.rs`
- A folder chosen while Remote Access became busy is dropped without a word. `D/hosts/settings.rs`
- A link in the place of `aiden-remote-v1.json` is followed when a Bot's folders are listed. `D/bots`
- The read-aloud service wakes every 30 s while Remote Access is on. `D/remote_access.rs`
- A quit cuts an answer of the Bot computer viewer or the device proxy at once. `crates/aiden-bot-computers/src/viewer_hub.rs`

## `aiden serve` and the `aiden` commands

- `models.json`: comments make the whole file fail, a model without limits gets 32,000/4,096 instead of 128,000/16,384, only some fields of `modelOverrides` count, and `!command` as a key is sent as text. `S/daemon_turns/configured_models.rs`, `S/daemon_turns/config_value.rs`
- A provider with an id of its own gets no AWS, Azure or Google settings from the environment. `crates/aiden-pi-ai/src/provider_env.rs`
- Concentrate is not offered; `aiden catalog refresh` does not fetch the lists that belong to an account (Radius, OpenRouter), and drops cache and input limits. `S/daemon_turns/model_lists.rs`, `crates/aiden-providers/src/pi_remote_catalog.rs`
- There is no `SYSTEM.md` of the agent folder. `S/daemon_turns/system_prompt.rs`
- A Bot's chat reads the person's global AGENTS.md; Electron leaves it out. `S/daemon_turns.rs`
- Importing a chat file with a PDF fails as a whole; an exported PDF is named `document.pdf` (the latter as in Electron). `S/serve_parity/sessions_usage_cache/transfer.rs`
- `~` in `AIDEN_CODING_AGENT_DIR` is not expanded when no shell does it. `S/cli.rs`
- A Bot's spending month is counted in UTC, and an answer that passes a limit lowered meanwhile is not counted. `S/serve_parity.rs`
- A Bot's summary is written while you wait. `S/serve_startup/bot`
- A header that joins text and a variable without a space is masked only as a whole. `S/daemon_turns/stored_keys.rs`
- If access is taken away while the sign-in is renewed, one more request goes out. `S/daemon_turns.rs`
- A reply that starts in the moment a workspace's access changes is not refused. `S/host.rs`
- A stopped run's attempt to reach a connector goes on in the background to its own limit. `S/daemon_turns.rs`
- A stuck read in a chat holds up no other chat's limit, but nothing fences it either. `S/daemon_turns.rs`
- A phone's Resume while a connector is away reads "access changed" instead of the connector's name. `S/serve_startup/bot/sessions.rs`
- A helper's 33rd progress note is an error to it. `S/serve_hosts.rs`
- Usage events are tried again after 10 ms, not 3 s, so a short loss of the network can cost one. `S/serve_analytics.rs`
- Two Aidens on one profile: a phone's message to a Bot the other one holds gets a plain error. `S/serve_startup/bot/turns.rs`
- A connector sign-in shared with the npm version was never tested in both directions. `S/serve_parity.rs`
- There is no command that packages the server: its catalog and viewer files have to lie beside it (`README.md`). `crates/aiden-providers/src/bundled_catalog.rs`

## Masking of secrets

- Some ordinary words and names behind a credential's name are masked though Electron shows them, and whole lines of escaped text become `[REDACTED ENCODED TEXT]` in helper reports. `crates/aiden-shared/src/credential`, `crates/aiden-subagents/src/safe_text.rs`
- Command output loses the `;` or `,` behind a masked type at the end of a line. `crates/aiden-shared/src/command_output/redaction.rs`
- One line of 1 MB made of key headers takes seconds. `crates/aiden-shared/src/credential/extra.rs`
- In damaged text (a key block without an end followed by another one) one later line can stay readable. `crates/aiden-shared/src/stderr_diagnostics.rs`
- Device tools write error lines with device and package names to the log. `crates/aiden-devices`

## Kept in the background: nobody sees it

- Unchanged files, an image workflow's index and durable-job reads are written again. `crates/aiden-fs/src/store.rs`, `crates/aiden-create-images/src/workflow_store.rs`
- Memory, Studio and the image ledger use slower, older settings of SQLite. `crates/aiden-memory/src/writer.rs`, `crates/aiden-studio/src/store.rs`
- Moving tool outputs of an interim build into a full store drops the oldest. `crates/aiden-chat-orchestration`
- If Electron ended by force left text in its search queue, search finds it after the next change. `crates/aiden-memory/src/document_index.rs`
- A Computer Use permission does not renew the chat's summary token. `crates/aiden-chats/src/store.rs`
- Each banner leaves an ended process until Aiden quits. `D/notifications.rs`
- The program holds the folder it was built in, in a few unused fallbacks, and its 42 MB symbol table. `Cargo.toml`, `tools/rustc-release-wrapper.sh`
- Memory of the measured chat grew by 60 MB between 2026-12-22 and 2026-12-30; nobody looked why. `PERFORMANCE.md`
- `package macos` without a browser engine, or with a wrong path to it, makes an app without a browser and says nothing unless `--require-browser-engine` is given. `xtask/src/packaging/helpers.rs`
- `cargo xtask catalog update` drops curated limits and does not try again. `xtask/src/update_model_capabilities.rs`

## Tests

- Some tests fail now and then on a loaded machine and pass alone: held Git gates, helper pills, LSP prepass, preview windows, device logs, folder watches. Run a failed one alone before you look for a defect.
- Four tests need Node or macOS's `com.apple.provenance` mark, so they fail on a machine without them.
- The reference pictures for Linux are old. `parity/reference`
- Some 340 of Electron's test cases that are new in v0.75.0 have no Rust test (reason "New in v0.75.0"). What they check was compared by reading. `parity/entries`

## Linux (paused)

The app builds and its headless tests run in the container (`tools/linux`), but nobody has used it on a Linux desktop,
and there is no package to try. Worst first:

- KDE: KWallet is not supported, so every key Electron saved is unreadable and no new one can be saved.
- A locked or missing keyring never asks, so a new key can be lost at the next start.
- A package made in today's container needs a newer glibc than the promised 2.34 and would probably not start on Debian 12, Ubuntu 22.04 or RHEL 9.
- No package has a browser engine: no browser, visuals, PDF preview, design pages or sign-in windows (such a page opens as a tab), and without an AppArmor profile it would run without its sandbox.
- An installed app looks for its Bot helper in the wrong folder, so Bots stay closed.
- Every Open, Save and Choose folder window needs the desktop portal; no package asks for it, and most places fail without a word.
- Two title bars; with "Use system title bar" there is no menu at all. No app id, so icon, grouping and badge are wrong.
- Wayland: global shortcuts hold up the first window and ask one by one.
- The dictation pill can take the keyboard, so the text lands in the pill.
- Code is drawn in a proportional font.
- Live has no screen share and hears its own voice; an emulator's H.264 screen has no decoder.
- Keep awake does not stop GNOME's automatic sleep; downloads always go to `~/Downloads`; deleted files can't be restored from the trash.
- Banners whose text starts with `-` do not show; recordings are WebM; browser sign-ins are kept without the keyring.
- Packaging: libraries are missing from DEB and RPM, an upgrade from Electron runs its old removal script last, version 0.1.0 counts as a downgrade, the AppImage runtime is not pinned, the RPM names the wrong licence, and no job builds a package.
- The browser engine's tests do not compile on Linux, which stops the Linux lint and test jobs.
- [`docs/linux.md`](../docs/linux.md) describes Electron.
