# Keyboard control

Aiden's desktop app aims to be fully usable without a mouse. This page lists
the keys that exist today. Keys are shown with Mac symbols; on Linux and
Windows, `⌘` is `Ctrl`, `⌥` is `Alt` and `⇧` is `Shift`.

Every key in the tables below, except the fixed keys (the approval keys, `/`,
`F6`, the arrow keys and `↑` in the message box, listed in
`renderer/shared/built-in-keys.ts` and under **Built-in keys** in Settings), lives in the
one command catalog (`renderer/shared/keybindings.ts`), so it can be changed
or turned off in **Settings → Keyboard shortcuts**, and the native menus and button tooltips
show the current choice. Keys added in a later release never take a shortcut
someone already saved for another command; that command keeps it and the new
one starts unassigned.

## Everywhere

| Key           | Does                                                                                                                                                                                 |
| ------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `⌘K`          | Command palette: commands, chats, models, providers, Settings, appearance, Bots                                                                                                      |
| `⇧⌘Space`     | Toggle Floating Quick Chat (global hotkey — works from any app while Aiden is running)                                                                                               |
| `⌘/`          | Keyboard shortcuts: every key as set in Settings plus the built-in ones, searchable                                                                                                  |
| `⌘N` / `⇧⌘N`  | New chat / New chat in…                                                                                                                                                              |
| `⇧⌘F`         | Search chats                                                                                                                                                                         |
| `⌘1`–`⌘9`     | Open the chat with that number (hold `⌘` to see the numbers); on the Bots page, the Bot on that row                                                                                  |
| `⇧⌘[` / `⇧⌘]` | Previous / next chat, or Bot on the Bots page                                                                                                                                        |
| `⌘[` / `⌘]`   | Go back / go forward                                                                                                                                                                 |
| `⇧⌘M`         | Change model                                                                                                                                                                         |
| `⌘,`          | Open Settings                                                                                                                                                                        |
| `⇧⌘,`         | Workspace settings for the workspace in use (also from the message box)                                                                                                              |
| `⌘B`          | Toggle sidebar                                                                                                                                                                       |
| `⌘O` / `⇧⌘O`  | Open workspace in preferred editor / Open folder…                                                                                                                                    |
| `⌘J` / `⇧⌘E`  | Toggle terminal / Toggle Environment                                                                                                                                                 |
| `⌥⌘B`         | Bubble this Bot: shrink the open Bot chat into a floating head ([Bot bubbles](bot-bubbles.md)); does nothing elsewhere, while that Bot is already bubbled or with bubbles turned off |
| `⌘S`          | Save file (Files editor)                                                                                                                                                             |

## Moving around the window

| Key               | Does                                                                                                                                                                                           |
| ----------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `F6` / `⇧F6`      | Move to the next / previous area: sidebar, conversation, message box, side panel                                                                                                               |
| `↑` `↓`           | Move between chats or Bots in the sidebar                                                                                                                                                      |
| `Home` / `End`    | First / last row in the sidebar                                                                                                                                                                |
| `←` / `→`         | In the sidebar, close / open a project folder; `←` on a chat goes to its folder (swapped in a right-to-left layout)                                                                            |
| Letters           | In the sidebar, go to the next row whose title starts with what you type                                                                                                                       |
| `⇧↑` / `⇧↓`       | Select a run of chats in the sidebar from the focused one; `Esc` clears the selection                                                                                                          |
| `←` `→` / `↑` `↓` | On a focused divider (the sidebar's, the Environment or Bot panel's, the design chat's, the terminal drawer's), move it 16 px; with `⇧`, 40 px (left and right swap in a right-to-left layout) |
| `Home` / `End`    | On a focused divider, make the panel as small / as large as it goes                                                                                                                            |
| `↩`               | On a focused divider, hide the sidebar or close the Environment panel, Bot panel or terminal                                                                                                   |

`F6` lands on the sidebar's open chat, on the conversation itself (scroll it
with the arrow keys, Page Up and Page Down), in the message box, or on the
side panel's selected tab. Areas that are hidden or closed are skipped, and
`F6` does nothing while a menu or dialog is open. The sidebar list is a
single `Tab` stop: `Tab` reaches the open chat (and its `•••`), then leaves the
list. Typed letters search the list only once you are moving through it with
the keyboard (`Tab`, the arrow keys); after a click on a chat, typing goes to
the message box as before. When the focused row is deleted, focus moves to the
row that took its place, or the one before it when it was last.

To work on several chats at once, `⌘`-click them (Ctrl-click on Linux),
Shift-click to select a run, or use `⇧↑` / `⇧↓`. With two or more selected, a
bar under the list shows the count and **Delete**, which asks once for all of
them. A plain click or `↩` still opens a chat (and clears the selection).
Selection is for this computer's chats in the Workspaces and Recent views; the Inbox
keeps its own triage actions. ⌘K also has **Focus sidebar**, **Focus conversation** and **Focus side
panel**, which can be given their own keys in Settings.

Saved shortcuts take priority over the built-in focus keys (`⇧F6` and
`⌥↑` / `⌥↓`) when their command can run. Disabling or changing the saved
shortcut gives the key back to focus navigation. `F6` / `⇧F6` also work from
simulator screens, Bot computers, the terminal and inline device-tab names;
the focused control receives the key only when no area move or saved command
claims it.

The chat keys (`⌘1`–`⌘9`, `⇧⌘[` / `⇧⌘]`) also work while typing in the
message box.

Global keys (`⇧⌘Space` quick chat, `⌥⌘Space` focus composer, `⇧⌘D` dictation, `⌥⌘A` open Aiden)
work while Aiden is in the background.

**Rust app:** if another app already holds one of them, only that one stays off; Settings → Keyboard
shortcuts says which and why. A new shortcut the system refuses is not saved and the old one keeps
working. `⌥⌘Space` isn't registered yet.

## In a chat

| Key                          | Does                                                                                                                                                                                                                                                                                                                |
| ---------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `↩`                          | Send message from the chat composer, Quick Chat, or side questions (rebindable under **Composer** in Settings → Keyboard shortcuts)                                                                                                                                                                                 |
| `⇧↩`                         | Insert new line in the message box without sending (rebindable under **Composer** in Settings → Keyboard shortcuts)                                                                                                                                                                                                 |
| `⌘↩`                         | Alternate busy send: use the opposite queue or steer action while a reply is running (rebindable under **Composer** in Settings → Keyboard shortcuts; while an approval is waiting and the message box is empty, `⌘↩` stays **Allow once**)                                                                         |
| `⌘.`                         | Stop the reply (`Esc` also works from the message box)                                                                                                                                                                                                                                                              |
| `⌘U`                         | Attach files                                                                                                                                                                                                                                                                                                        |
| `⌘F`                         | Find in this chat: `↩` / `⇧↩` (or `⌘G` / `⇧⌘G`) next / previous match, `Esc` closes                                                                                                                                                                                                                                 |
| `⌘F` (design canvas focused) | **Find a frame**: a list of every page's frames by title, route or file. `↑` / `↓`, `Home` and `End` move, `↩` shows the frame (on its page, fitted and selected), `Esc` closes. In a canvas text field, the composer or the rest of the chat, `⌘F` stays Find in chat. Rebindable in Settings → Keyboard shortcuts |
| `↑` / `↓`                    | In an empty message box, browse your earlier prompts with each paired reply (`↩` keeps it in the box, `Esc` restores, `⌥↩` edits a settled turn in a fork)                                                                                                                                                          |
| `⌥↑` / `⌥↓`                  | Step to the previous / next reply and its Copy and Fork buttons                                                                                                                                                                                                                                                     |
| `⌘↩`                         | Allow once, while an approval is waiting and the message box is empty                                                                                                                                                                                                                                               |
| `⌘⌫`                         | Deny, under the same conditions                                                                                                                                                                                                                                                                                     |
| `/`                          | Slash commands in the message box                                                                                                                                                                                                                                                                                   |
| `@`                          | Mention a file or folder of the chat's workspace: `↑` / `↓` choose, `↩` or `⇥` adds it as a chip, `Esc` closes; `⌫` at the start of the text removes the last chip                                                                                                                                                  |
| `⌥⌘[` / `⌥⌘]`                | Move this chat one Agent Slider stop down / up, skipping stops that can't run. Rebindable in Settings → Keyboard; does nothing in a Bot's chat or while a reply is running. Works in Quick Chat too                                                                                                                 |
| `←` / `→`, `Home` / `End`    | On the Agent Slider (the composer's model button opens it), move between stops that can run, or to the first / last one. Typing a letter opens the full model list filtered by it                                                                                                                                   |
| `⌘L`                         | In the composer's model popover, open **Other models…** (the full, searchable list). `Esc` in the list goes back to the slider; `Esc` again closes it                                                                                                                                                               |
| `⇧⌘P`                        | In a model list, pin the highlighted model (again to undo). The row's pin icon does the same with the mouse                                                                                                                                                                                                         |
| `⇧⌘L`                        | Design mode on / off for this chat (`/design` and `/design off` do the same; gone while `AIDEN_DESIGN_MODE=0` turns design mode off). `Esc` never leaves design mode                                                                                                                                                |
| `⇧⌘\`                        | In design mode, expand the canvas (the sidebar folds away and the chat stays on the left) or minimize it again; the same as the **Expand canvas** / **Minimize canvas** button beside Present. Not offered in a window too narrow to keep the sidebar beside the chat                                               |

On the design canvas (with the canvas focused, not a note or an entered
page): `⌘Z` / `⇧⌘Z` undo and redo, `⌘D` duplicates the selection (with
exactly one live app frame selected, it copies the page's file as
a variant instead; see [design mode](design-mode.md#app-viewports)), `⌫` or
`Delete` removes it, `⇧1` fits everything, `⇧2` fits the selection, `⇧0`
resets the zoom, `+` / `-` zoom, `V` / `H` pick the Select or Hand tool,
`N` adds a note, `C` turns on the comment tool (a click on an element of a
live page, a frame or the canvas opens a comment there; `⌥` picks the
element's parent; in the comment box `↩` saves and `Esc` closes; `Esc` again
leaves the tool), `X` turns on Inspect (a click on an
element of a live frame inspects it and `⇧`-click adds it to your message;
with a frame selected, `↩` inspects its first element; in the inspector `↑`
goes to the parent, `↓` to the first child and `←` / `→` to the previous and
next element, holding `⌥` over another element measures to it, `Esc` closes
the inspector and `Esc` again leaves Inspect; after the inspector's Edit
text on a live app frame, `↩` keeps the text change and `Esc` cancels it; see
[design mode](design-mode.md#inspect)), `F2` renames the selected frame (as does a double-click on
its title; `↩` keeps the name, `Esc` cancels), `M` shows the minimap and
`I` shows or hides the side panel, and closes it from inside too, outside its
text fields and pickers, putting focus back on the canvas (in its Layers list, `F2` renames a row and
`⌥↑` / `⌥↓` bring the item forward or send it back; on a row's grip, `Space`
picks the item up, `↑` / `↓`, `Home` and `End` move it, `Space` or `↩` drops
it and `Esc` puts it back). `⇧T` tidies up the selection
(or the page with nothing selected) into a row or grid, leaving locked frames
where they are, and `⇧⌘C` (or `⌥⇧⌘C`; `Ctrl+Shift+C` or `Ctrl+Alt+Shift+C`
off a Mac) copies the selection as drawn, or the whole view, to the clipboard
as an image. With Inspect measuring (`⌥` held over another element), `⌥S`
keeps the measurement on the frame. A kept measurement's label is a button:
`↩` opens it, and **Remove**, `⌫` or `Delete` in it removes the measurement.
With a Styles frame selected, `↩` enters it: `↑` `↓` `←` `→` move between a
section's items, `⇥` moves between sections, `↩` adds the item to your
message as a chip, and `Esc` leaves the frame; `⌘D` on it copies nothing
(see [design mode](design-mode.md#styles-frame)).
`X`, `⌥`/`⌥S`, `⌘F` Find a frame, `⇧T`, `⇧⌘C`/`⌥⇧⌘C`, and live-page `⌘D` are off when `AIDEN_DESIGN_LIVE=0`.
Canvas keys are ignored while a menu or popover is open.
The drawing tools: `T` text, `F` an artboard, `R` a rectangle, `O` an oval,
`L` a line, `⇧L` an arrow, `P` the pencil and `⇧P` the pen (hold `⇧` while
dragging for a square box or a 45° line; `↩`, `Esc` or a double-click
finishes a pen path). `↩` or a double-click on selected text or a shape edits
its words; `Esc` or `⌘↩` finishes. `Esc` turns a drawing tool off.
Inside a note or text item, `⌘B`, `⌘I` and `⌘U` make the selected words bold,
italic or underlined (the editor takes `⌘B` before the sidebar does); links,
lists, size and colours are on the formatting bar above it.
While presenting (the **Present** button at the canvas's top right), `→`,
`↓`, `Space`, `↩` or `PageDown` go to the next frame, `←`, `↑`, `⌫` or
`PageUp` to the previous one, `Home` and `End` to the first and last, and
`Esc` stops presenting (or closes a frame opened in a full window).
The ⌘/ list shows these under **Design canvas** while design mode is
available. `↩` or a double-click enters the selected page;
`Esc` with the canvas focused, or a click on the canvas, leaves. Keys typed
inside an entered page stay with that page. A double-click on words inside an
entered page edits them: `↩` or **Done** finishes, `Esc` puts them back, and
`⌘B`, `⌘I` and `⌘U` work while editing. Back on the canvas, `⌘Z` puts the
page file's old words back and `⇧⌘Z` writes them again.

`↑` in an empty message box opens message history above the composer, fills the box with your latest sent prompt, and shows its paired reply beneath the list. Press `↑` and `↓` to step through earlier prompts (moving `↓` past the latest entry restores the empty box), `↩` or click a row to keep that prompt in the box for editing or sending, `Esc` to close and restore the box, or `⌥↩` (`Alt+Enter` on Linux and Windows) on a settled turn to open **Edit in fork** just before that prompt. Moving the caret or typing detaches history so arrow keys edit normally. It does nothing when the box already holds text, attachments, mentions, or a skill, or while voice input is recording or waiting for its final transcript. `⌥↑` works
from the conversation or an empty message box; `⌥↓` past the latest reply
returns to the message box. In a long local chat, `Home` and `End` with the
conversation focused jump to the oldest and newest edges (or first and last turn
cards in Chat bubbles view, where `↑` / `↓` and `PageUp` / `PageDown` scroll a
long card first and step between turns at its edges). Find in chat searches the
full local conversation (including older turns not currently on screen, jumping
directly to matches and switching to the matching card in Chat bubbles view) and
searches the loaded transcript on remote or unsent chats, ignoring case, and
keeps counting as replies stream in. A word split by formatting (half bold) is
not found.

The approval keys are fixed rather than set in Settings. They act only on the
open chat's approval (the first one in a Bot chat), and only from the message
box or a button. They never act while the message box holds anything (even
spaces or an attachment), while focus is in another text field, the terminal
or the file editor, or while a menu or dialog is open. The buttons show them when the card is wide enough. When an
approval appears, screen readers announce it.

During an Aiden Live session the open chat's approval can also be answered by
voice: say allow or deny (Settings → Voice & Speech → Aiden Live → Answer approvals by voice).
Voice allow is allow once, the same as `⌘↩`.

In Quick View, a card's grip (**Move** at its right edge) reorders it:
`Space` or `↩` picks the card up, `↑` / `↓`, `Home` and `End` move it, `Space`
or `↩` drops it where it is, and `Esc` (or moving focus away) puts it back.

In the Browser panel, `⌘.` starts page markup instead of stopping the reply,
but only while focus is inside the browser.

## Keyboard list and menu bar

`⌘/` (or **Help → Keyboard Shortcuts**) opens a searchable list of every key,
grouped as General, Moving around, In a chat and Workspace. It shows the keys
as set in Settings, leaves out commands with no key, and includes the built-in
keys with when each one applies. **Change keys…** opens Settings → Keyboard
shortcuts, which lists the same built-in keys under **Built-in keys**, below
the ones you can change. `⌘/` also works from the message box.

The menu bar has **View** (sidebar, terminal, Environment, the Focus commands),
**Go** (back, forward, previous and next chat, Search chats, Bots, Scheduled,
Profile), **Chat** (model, attach, find, stop and the open chat's actions,
including Copy Last Reply and Copy Chat Link) and
**Help → Keyboard Shortcuts**, next to File, Edit and Window. Each item shows
its current key, and items that can't run right now (no chat open, nothing to
stop) are greyed out. These items only show their key: the key itself still
follows the rules on this page (for example, it doesn't act while you type in
the terminal). On Linux with Aiden's own title bar there is no menu bar: the
main menu button (☰) at the left of the top bar opens the same menus, and their
keys keep working. With **Settings → Appearance → Window → Use system title
bar** on, the menu bar comes back and `Alt` opens it.

When first-run setup finishes, the message box has focus, so you can start
typing straight away.

## From ⌘K

Besides the keyed commands above, the palette lists commands with no default
key. You can give any of them one in Settings.

- **Places:** Go to Bots, Open a Bot… (searches Bots by name), Go to Scheduled,
  Go to Profile. Open Create Images appears in the palette only while its
  experimental feature is turned on, and can't be given a key.
- **Workspace tools:** Open Changes, Files, Browser, Device, Context,
  Subagents and Artifacts.
- **Chat actions:** Rename chat…, Duplicate chat, Delete chat…, Export chat,
  Compact chat, Fork chat…, Move to workspace…, Copy last reply, Copy chat
  link, Chat details, Change folder access. These use the same rules as the
  matching slash commands and appear only while the open chat can run them.
  Copy chat link copies `aiden://chat/<id>` for saved ordinary chats; Temporary,
  Assistant, Bot and feature-owned chats have no link.

**Search chats** (`⇧⌘F`, or `⌘K` → **Chats**) searches chats across every
workspace and shows each row's workspace name (No workspace chats are grouped
as **Chats**). You can match a title, workspace name, exact or 4+ character
chat ID prefix, or paste an `aiden://chat/<id>` link; dates aren't searched.
See [Chat links and cross-workspace search](chat-links.md) for the link
contract, the **Copy chat link** menu item, and how external `aiden://` links
are validated.

## Menus on rows and messages

`⇧F10` (or the Menu key) opens the right-click menu of the focused sidebar
chat, Bot row or message (including Bot messages). Sidebar chats and Bots also have a `•••` button that
appears on hover or focus and is reachable with `Tab`. A chat's menu has
Rename, Rename with Apple (where available) and Delete; `/delete` and ⌘K →
Delete chat… ask the same question for the open chat.

In the Rust app, `⇧F10` with text selected in a finished message opens that
message's menu with **Copy** and **Quote**. `Esc` hides the **Quote** button
beside the selected text until the selection changes.

## Create Images library

On the Images home, **All Images** lists every generated image by day. The
thumbnail grid is a single `Tab` stop: `←` / `→` step through the images in
order, `↑` / `↓` move to the row above or below (into the next or previous
day), `Home` / `End` jump to the first or last image, and `↩` or `Space` opens
the viewer. `⇧F10` (or the Menu key) opens a thumbnail's menu: Save…, Copy
Image, Show in Finder (Show in folder on Linux) and Open Workflow. `Esc` in the
search field clears it. These keys can't be changed in Settings and are not
listed under **Built-in keys** while Create Images is experimental.

## Create Images image viewer

Create Images is experimental (`AIDEN_EXPERIMENTAL_CREATE_IMAGES=1`). In a
workflow, a thumbnail on an Output node or in the **History** tab opens the
image viewer; thumbnails are buttons, so `Tab` reaches them and `↩` or `Space`
opens one. `⇧F10` (or the Menu key) on an Output thumbnail opens its menu:
Save…, Copy Image and Show in Finder (Show in folder on Linux).

| Key            | Does                                                |
| -------------- | --------------------------------------------------- |
| `←` / `→`      | Previous / next image (stops at the first and last) |
| `Home` / `End` | First / last image                                  |
| `Esc`          | Close the viewer                                    |

These keys act only inside the viewer, can't be changed in Settings, and are
not listed under **Built-in keys** while Create Images is experimental. They
do nothing while focus is in a text field. The thumbnail strip under the image is one `Tab` stop that
follows the arrow keys. Clicking the image switches between fitting the window
and actual size (never larger than the image's own size), and an actual-size
image pans by dragging; **Actual Size** / **Fit to Window** under the image
does the same from the keyboard. At fit, dragging the image out of the window
drops the image file wherever you release it.
