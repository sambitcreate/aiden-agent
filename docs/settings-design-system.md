# Settings design system

Settings adapts the Appearance page and the desktop UI references in `chatgpt-desktop-ui-inspiration.md` and `chatgpt-ui-element-specimen.html`.

## Composition

- `SettingsPage` owns the page heading and description. Destinations with their own header/actions use `settings-page-heading` and suppress the wrapper heading. Keep one destination heading; group titles describe a distinct group rather than repeating the page title.
- `FieldSet` supplies `settings-group`, `settings-group-title`, and `settings-group-card`. Existing custom connection lists use `settings-card` for the same surface.
- `Field` supplies a label/description group, inset separator, and `settings-field-control`. Default rows put controls at the right; vertical rows suit editors, lists, previews, and complex forms. Direct switches retain a trailing column even on narrow windows.
- Use the shared Button, Switch, Input, Select, and other control primitives. Inputs keep their resting border and use background/caret focus states. Non-text controls retain a neutral `--focus-ring` outline.

## Pages and tabs

`renderer/shared/settings-section.ts` is the single source for the Settings map. `SETTINGS_GROUPS` lists the sidebar groups, `SETTINGS_PAGES` lists each page with its ordered tabs, and every tab is a section. The section stays the URL state; a page is only how sections are shown. Add a new setting as a section on an existing page, and add a page only when no page fits.

- A sidebar row opens the page's first available tab. Switching tabs navigates with `replace: true`, so Back to app leaves in one step.
- The heading is the page title and the description comes from the selected section. Only the selected panel mounts, and the tablist's `aria-label` is the page title.
- A page with one available tab hides the strip and uses that tab's own title for its sidebar row and heading. Unavailable sections resolve to the page's first available tab, then to `providers`.
- Sidebar search matches a page when any tab or anchor matches, and the row opens the first matching tab, preferring a tab whose title matches. The palette keeps one row per section with the page title as detail.
- An anchor (`links`) is a section with no tab or sidebar row. It opens its page and scrolls the row into view, instantly under Reduce Motion.

Write user-facing paths with page titles: `Settings → Voice & Speech → Text to Speech`, naming a tab only when it helps.

## InfoHint rules

`InfoHint` (`renderer/components/ui-info-hint.tsx`) explains one thing in at most two short sentences. Its panel is narrow, and focus stays on the trigger and closes on blur, so a link or button inside it can't be reached by keyboard.

| Content | Where it goes |
|---|---|
| One fact, two short sentences at most, nothing to click | `InfoHint` |
| Longer steps or reference text | `SettingsDisclosure` on the page, open by default when the user needs it |
| Any button, link or control | On the page |
| Privacy disclosure, data leaving the device, charges or unattended authority | Visible on the page, shortened where possible |
| Text that changes with the current selection or status | Next to that control |

These stay on the page for those reasons: the Text to Speech cloud processing notice and **Clear generated audio**, the Computer Use data disclosure, "What leaves this device" for web pages, **Manage Bot grants** and **Manage schedule grants**, the Approvals page's locked note, the Telegram security notice, Aiden Live's state, Beta badge, Scheduled tasks and Global shortcut rows, and the connector exposure help. Context & Limits keeps "may be sent to your chat model" visible while the compaction override detail sits in a hint.

Name a hint's `topic` so that "About <topic>" reads as a label for the trigger. Tests open it by that name and assert the `tooltip` text.

## Folds and group actions

`SettingsDisclosure` (`renderer/components/ui.tsx`) folds a group the user rarely needs behind a summary row. The `summary` states what's inside, so nobody has to open it to learn its state, and `badge` carries a status such as Update available. Set `defaultOpen` when the fold holds something that needs attention. If that turns true later the fold opens unless the user has already toggled it, and it stays open when the condition clears. Its children stay mounted, so a half-filled form survives closing it. Destructive actions stay outside the fold.

A control that acts on a whole group goes in `FieldSet`'s `action`, at the end of the heading row. Image Generation opens **Add model by ID…** from there because the page heading is shared by every page and takes no controls.

Web Search → Web pages folds its Cloudflare form behind **Set up Cloudflare…** until an account ID, a key or a paused Extract switch exists. It can't use the Extract switch as the trigger, because that switch stays disabled until setup is done. "What leaves this device" appears wherever the form does.

## Tokens and adaptation

The `.settings-responsive` container defines `--settings-card-radius`, `--settings-card-fill`, `--settings-row-inset`, and `--settings-row-gap`. They derive from Aiden's semantic theme tokens; Appearance cards use these same variables. Shared heading metrics are 26/32px, with secondary copy and 26px spacing before content. Groups use soft neutral surfaces, inset separators, and restrained elevation, with no outline (Untitled borderless surfaces). Status appears in semantic labels, icons, and fills, never decorative colored borders.

Rows respond to their allocated content width, not the whole window. Below 540px complex controls stack under descriptions, while switches remain on the right. Grid groups must use `minmax(0, 1fr)` / `grid-cols-1` so long provider names or endpoints cannot force horizontal overflow. Controls and text must stay reachable without horizontal page scrolling.

Model Pad is one card: a header (model count with an ⓘ hint for the marker language and keys, the "Height: <score>" metric chip while a visible height comes from benchmarks or suggestions are previewed, naming the score those heights came from or "Height: mixed" when they differ; switching it re-ranks saved benchmark heights that have the new score as one undoable action, then Add, Arrange and ⋯), the Pad square with its axis captions and the suggestion bar under it, and an "On your Pad" tray (with an ⓘ noting that positions of temporarily unavailable models are kept) beside it, no taller than the square, that stacks under the square when the card is narrower than 640px (a container query on the card, not the window). Nothing overlays the square except its markers and the empty-Pad quick starts. Explanations live behind the shared `InfoHint` (`renderer/components/ui-info-hint.tsx`) rather than paragraphs on the page. A "Data" settings group under the card has two inset-separator rows, each a label with its ⓘ, one secondary line and trailing actions: **Benchmark scores** (source and fetch date with a warning-tone "Out of date" chip past 60 days, or "Not connected", or the error text; a "<n> of <m> models" button opening the coverage popover, Fetch latest, and a ⋯ menu with Replace key… and Disconnect; Connect or Replace key… reveals an inline password key row with Connect & fetch and a "Get a key" link, and the stored key is never shown back) and **Measured speed** (the measured count or "Nothing measured yet", with Clear… behind a confirmation). The square is sized from the actual scrollport and remaining column (`measureModelPadAvailableSize`), capped at 30rem; on very short or highly zoomed windows it keeps a usable canvas (160px when the scrollport allows) and the Settings page scrolls.

## Provider connections

Providers lists configured services and offers **Connect AI** on a fresh install or **Connect another AI** when a connection exists, using the guided three-choice chooser (**I have an account**, **I have an API key**, **I run a local model**). Keep manual catalogs, title routing, and custom endpoints in **Advanced** in Settings; first-run onboarding instead expands four inline groups (**Sign in**, **API keys**, **Local & private models**, and **More providers & custom endpoints**) with **Skip provider**. Connection errors belong beside the attempted action.

## Workspace labels

`AppearanceConfig` owns `showWorkspacePaths` (default false) and `workspacePathFormat` (`middle`, `end`, or `start`). The Appearance page no longer renders controls for them — the fields stay in the schema so stored preferences keep applying. Older v1 preferences normalize to hidden paths. The sidebar and picker follow persisted/live-preview changes, and measure their own text allocation so CSS does not replace the selected truncation with end clipping. Preserve legal whitespace, emoji, and combining characters. These strings are display-only; filesystem operations always use the full original path.

Duplicate workspace names receive a short stable ID suffix in both visible and accessible names. Worktree branches and folderless workspace identity remain available when paths are hidden. Destructive confirmation and permission-scope review still identify their exact filesystem target.

## Chat width

`AppearanceConfig.chatWidth` (`narrow`, `default`, `wide`, or `full`; default `default`) is the one Appearance layout preference stored in `AppearanceConfig`; the sidebar view below is a per-device sidebar preference shown on the same page. `applyAppearanceConfig` writes it to `--chat-content-max-width` (44rem, 52rem, 64rem, or `none`) and `data-chat-width` on the root. Every `.chat-content-column` surface shares that token, so the transcript, pending approvals, the task and subagent row above the composer, and the composer stay aligned. The dock inset still reserves the floating Live button's gutter at Full. Older v1 settings and exports without the field load as Default, and strict parsing rejects unknown values. The control is a four-option radio card group: selection is the label's list-selection fill, never a border, and keyboard focus uses the neutral focus ring. Below 540px of content width it reflows to two columns. `settings-unification.spec.ts` measures the rendered transcript and composer widths for every option and checks that the choice survives a relaunch.

## Sidebar

Settings → Appearance → Sidebar, under Chat width, picks how the sidebar lists chats: **By workspace** (the default), **Recent only** or **Inbox**, which carries a Beta pill and is named "Inbox (Beta)". It is not an `AppearanceConfig` field: `SidebarViewPicker` reads and writes the same `useSidebarView()` store as the sidebar's Organize menu (`SidebarPreferences.view` in local storage), so a change in either one shows in the other at once, in every window. The control reuses the Chat width radio cards: a three-option `radiogroup` with one tab stop, arrow keys, Home and End (`radio-navigation.ts`), selection drawn with the label's list-selection fill, never a border, and the neutral focus ring on keyboard focus. Each card's preview is a few skeleton bars (indented rows for By workspace, a flat list for Recent only, a soft warning-tinted row on top for Inbox), with no outline or stripe. The three cards keep one row down to 380px of content width (unlike Chat width, which reflows to two columns below 540px), then stack in one column. `sidebar-view-picker.test.tsx` covers the selection, the sync with the menu's store and the keyboard.

While Inbox is the chosen view, and only on a host with the `badgeCount` capability (macOS and Linux), a grouped card below the cards holds one switch row: **Show Needs you count on the Dock icon** ("on the app icon" on Linux), with a one-line description of what counts. It uses the shared `FieldSet`, `Field` and trailing `Switch`, like any other settings row. It is on by default and stored as `SidebarPreferences.dockBadge` in the same local-storage record as the view, so it is not an `AppearanceConfig` field either. Switching to another view hides the row and clears the badge, and keeps the choice for when the Inbox comes back. `sidebar-view-picker.test.tsx` covers when the row shows, its default, the stored choice and what the window reports to main.

## Window (Linux only)

`AppearanceConfig.linuxTitleBar` (`auto`, `aiden`, or `system`; default `auto`) picks the Linux window frame. Appearance shows a "Window" group with one trailing **Use system title bar** switch only when the host is Linux. `auto` draws Aiden's own title bar (window buttons in the 52px top bar, a ☰ main menu button, no menu bar strip) except on tiling window managers, which get the system title bar. The switch reads `auto` as whatever the running window uses and writes `aiden` or `system`. The frame is chosen when the main window is created, so the description adds "Takes effect the next time you open Aiden." while the saved choice differs from the running window. Older settings without the field load as `auto`, and strict parsing rejects unknown values. `linux-window-controls.spec.ts` checks that the choice is saved and applied after a relaunch.

## Aiden Live

Settings → Voice & Speech → Aiden Live opens with an "Availability" group of two trailing switches. `AppSettings.aidenLiveEnabled` (omitted means on) turns the feature off everywhere: the window's Live pill and running ribbon are not rendered, the `assistant.open` command and shortcut are ignored (so the `/assistant` slash command reports unavailable), any running session is stopped, and the main process refuses `assistant-live:start` with `aiden_live_disabled`. While it is off, the Live readiness, Audio devices, Voice and look, Chats and Actions groups are hidden. `aidenLiveButtonVisible` (omitted means shown) appears only while Live is on and hides just the idle pill. While a session runs (from the moment main returns it, through resumption and closing), the floating ribbon above the composer replaces the corner pill, whether or not the idle pill is hidden, and shows any approval, confirmation or error inside it. While Live is connecting, and after a session fails or disconnects, the corner pill shows again even when hidden, with its state ("Connecting…", "Disconnected") and the error's details beside it.

While Live is on, a "Voice and look" group (`aiden-live-voice-settings.tsx`) follows Audio devices with three trailing selects: Voice (each prebuilt voice with its character; applies the next time Live starts), Speaking speed (0.75× to 2×, pitch kept) and Ribbon colours (Spectrum or Theme accent). They save the same `aidenLiveVoice`, `aidenLiveSpeed` and `aidenLiveRibbonColors` fields as the ribbon's ••• menu.

A "Chats" group follows Voice and look with one trailing switch, **Let Live use the open chat** (`AppSettings.aidenLiveChatAccess`, omitted means on; `renderer/components/settings/live-chat-access-settings.tsx`). Off, every Live chat tool answers `chat_access_off` and no spoken chat notes are sent. The first time Live uses a chat tool, a toast says "Live can read and send to your chats. You can turn this off in Settings." with a Settings action; `aidenLiveChatAccessNoticeShown` keeps it from showing again.

An "Approvals" group (`live-voice-approval-settings.tsx`) follows Chats and has one trailing switch, **Answer approvals by voice** (`aidenLiveVoiceApprovals`, omitted means on), whose description names the 11 phrase languages. While it is on, a **What to say** `SettingsDisclosure` under it lists the allow-once and deny phrases for each language from `liveVoicePhrases`.

An "In Aiden" group follows Approvals and holds one trailing switch, **Let Live move through Aiden** (`aidenLiveAppControl`, omitted means on); its row lives in `live-app-control-settings.tsx`. Pages that grant access, pair devices, set approvals or spending, add MCP servers, schedule work, choose providers, endpoints or where recordings and speech go, fetch catalogs, download models, install updates, run your own commands or delete files (including Aiden Live, Voice, Speech, Computer Use, Hooks and Storage) are wrapped in `LiveGuard guard="you"` by `settings-view.tsx`, so Live can show them but never change them, portaled menus and dialogs included. Every other switch and checkbox is the user's too, except on the Appearance and Links pages, which are marked `data-live-safe`.

## Page notes

- **Text to Speech** has three groups: Setup, Voice and delivery, and Privacy and storage.
- **Skills** shows a search field once more than 8 skills are discovered, the same field and threshold as workspace settings (`renderer/components/list-search-field.tsx`). It matches a skill's name and description.
- **Providers** explains itself through hints. Chat title generation and Model catalog are one row each, and Model catalog keeps the manual **Update model catalogs** action.
- **Keyboard shortcuts** puts the recorder beside the row's switch.

## Connectors

Settings → Connectors (section id `mcp`) has one heading with an ⓘ, **Add custom connector** and a ⋯ menu that holds **Reset connections**. Saved connectors sit in a "Your connectors" `FieldSet`; the directory below has its own group title with an ⓘ, a search field and category chips. Directory cards come from `renderer/shared/connector-catalog.ts`. A card's badge follows the live connection (`mcpPresetCardStatus`), so only a working connection is green. A connector marked unavailable shows its reason and a button that moves focus to its alternative instead of Set Up. A search that matches only an alias (Composio's apps, or the Mac apps iMCP reaches) shows the entry's one-line hint. Secret fields say values are stored encrypted on this device, never "this Mac's keychain". Composio’s Tools sheet has one service switch. Enabled apps and operations are managed in Composio. Older individual exclusions keep that switch off until the person explicitly allows the service; changing visibility or exposure alone preserves them.

Local connectors added outside Aiden remain blocked while their environment is sealed into encrypted device-local storage. The pending card shows variable names and saved/missing indicators, never plaintext values. **Review and approve** opens a trusted native confirmation containing the exact command, arguments and resolved environment overrides, JSON-escaped without truncation so settings such as `NODE_OPTIONS` and `PATH` can be reviewed. Cancel is the default. Main resolves and compares the effective launch again before approval, and rejects failed sealing, missing values or a changed configuration. An editor save that introduces a new launch also opens this review. Ordinary unchanged approved saves and storage-only migrations keep existing consent. No plaintext fallback is permitted.

A connector served by a Mac app (iMCP, `macApp` in the catalog) appears only where `app:getInfo` reports `macAppConnectors` (macOS). Its setup dialog (`mcp-mac-app-setup.tsx`) has three rows: **Install** (a green "Installed" chip with the version, or **Check again** and a **Download** link to the vendor's page), **Open** (a green "Open" chip, or **Open iMCP**, which opens the installed copy only when pressed), and **Choose what Aiden can use** (where in the app to turn services on, with an ⓘ saying tool results go to the chat's model). Connection details show the approved server path. Setup checks the iMCP publisher’s signatures on both the app and server. Each connection verifies them again, and macOS enforces the server’s Developer ID team and signing identifier at launch. A failed Test or Connect adds a line with the app and macOS settings that usually fix it. Aiden never bundles, downloads, updates or quits the app.

Settings → Providers → Manage → Advanced shows **Let custom connectors use this key** (off by default) only for a built-in provider with a saved API key; the custom-connector key picker lists only providers with it turned on.

## Workspace settings

Workspace settings is a pop-up, not a Settings page (`renderer/components/workspace-settings-dialog.tsx`). It opens from **Workspace settings…** in a workspace's ⋯ menu in the sidebar, the same item in the top-bar workspace chip menu, the command palette, or `⇧⌘,`. Only a workspace with a folder has one. Chats without a workspace, including No workspace chats in their hidden managed folders, follow Settings: the Chats group row and the No workspace chip menu have no Workspace settings item, and the config store drops any off-list saved on a No workspace record. It uses the shared `Dialog` at `size="wide"` (860px) with a vertical tab list on the left (General, Skills, Connectors; arrow keys move between tabs and selection is the list-selection fill) and the shared `FieldSet` cards on the right. Below 640px the tabs sit in a row above the content. Done closes it.

- **General:** Name (saves on Enter or when the field loses focus; the first Escape undoes an edit), Folder with Show in Finder, Access (Work in this folder or Chat only; a stored "full" or "ask" reads as Work in this folder), Approvals (a `Select` of "Use Settings (<global mode>)", Auto when a usable model exists, Ask and Never ask; choosing a mode is Customize and stores `Workspace.approvalMode`), one row per Mac grant a card allowed here ("Run commands", "Change files", "Use your Mac with Computer Use", each with Remove), and the per-workspace Memory switch. A legacy Full workspace shows as Never ask with Run commands and Change files allowed. Only a customized or Chat only workspace shows the approvals chip in its composer; No workspace chats, which have no Workspace settings, always show it and offer Chat only there.
- **Skills** and **Connectors:** a header with "n of m on", a search field once there are more than 8 rows, and a ⋯ menu with Turn all off here and Turn all on here. Each row has a trailing switch and a soft gray "Off here" `Badge` when it is switched off for this workspace. When Settings decides (a connector off in Settings or off for the model, a skill that only runs by name or is unavailable), the switch is disabled and the row's line says why, with a link back to Settings. A connector that can't connect shows a soft red badge, its error and Fix in Settings. Skills are grouped as Your skills, From this folder, and Built-in and global. When Skills are off in Settings the tab shows one callout instead of the list.

Switches save at once on screen and roll back with a toast if saving fails. A short line under each list says changes apply from the next message. The stored off-lists (`Workspace.disabledSkills`, by canonical skill name, and `Workspace.disabledMcpServerIds`) live with the workspace in the device-local config. The main process enforces them for every chat in that workspace, including chats started from a phone and the subagents they start; Bots keep their own access, and the CLI does not read them yet.

## Context & Limits

Settings → Context & Limits (section id `limits`, in the Models & Context group) keeps long chats manageable and bounds their cost. **Automatic compaction** has the compaction engine radios (`AppSettings.compactionEngine`), **Prompt cache** the optional warming switch (`AppSettings.cacheWarmingEnabled`), and the budget group saves a per-model compaction budget through `settingsApi.setCompactionModelBudget`. Each of the three saves only its own value. **Usage limits** has one row, "Wait for a limit to clear", with a trailing Select of the longest wait (Don't wait, Up to 1, 6, 12 or 24 hours; default 6), backed by `AppSettings.usageLimitWaitHours`. **Spending limits** has four rows with trailing Selects: Each chat, Each Bot per month, Each routine run (No limit or a preset amount, `AppSettings.spendingLimits`) and "A Bot's month starts on" (1st to 28th). Each row's one secondary line says what the limit covers. Until a hosted provider with an API key is connected (and no limit is set), the Spending limits group is one row, "Nothing here costs money yet", with no controls. A Bot's Advanced tab has a "Spending" group with one "Monthly limit" row (Default, No limit or an amount, an override of the Mac's limit) and a secondary line with this month's spend, shown under the same condition or when the Bot already has its own amount. The spending notices above a composer use a warning-tone icon and a soft raised fill, never a colored border; Allow more is the shared primary button. See [usage limits and spending limits](usage-limits-and-spending.md).

## A Bot's Advanced tab

A Bot's settings are the last tab of its side panel (Activity, Files, Memory, Routines, Browser, Computer, Advanced; `renderer/main/bots/bot-advanced.tsx`). Clicking the Bot's name in its chat opens it, and old `?page=` links redirect to the matching tab or row. The header holds the avatar, whose popover picks colour, shape and photo (saved at once), and the name, which reads as text until clicked and then becomes a filled input (Enter keeps it, Escape puts it back). The groups follow in one order, each a `FieldSet` with inset separators and trailing controls: **Notifications** (a "When it finishes or needs input" switch and a Quiet hours row that opens a dialog), **Open work**, **Memory** (a row with `MemoryCardIcon` and a count, and What I've learned), **Model** (the model pickers, a **Thinking** select of the levels the chosen model supports, which shows the level that will really run and saves with the model, and a Routine models row to the Routines tab), **Health**, **Computer**, **Permissions** ("Daily check-ins on unfinished work", "Can message other Bots", an Approved Bot pairs row and an Approvals row to Settings), **Replies** (Telegram), **Instructions** (a row that opens the editor dialog), **How other Bots see it** (the description), **Tools**, **Spending** and **Clear** (Erase memory and a destructive Delete Bot…). Rows that open something are full-width buttons with a chevron and a visible `focus-visible` ring. Switches and dialogs save at once; the name, description, model and tools batch behind a sticky bottom region named "Unsaved changes" with **Revert** and a filled **Save**, shown only while something differs. There is no draft toolbar and no Discard guard: an unsaved edit stays for that Bot in this window, and a hint says so when the tab opens again. **Tools** lists only the tools that are off ("Turn on X" rows) under a **Disable a tool** action that opens a searchable `Command` picker; a Bot with only some tools on also has a **Files** group of switches and a **Use everything** row. A Bot has no Rules group or allowed list; its Approvals row opens Settings → Approvals.

Settings → Approvals (section id `approvals`, the page's first tab; Controls in chat is the second) opens with a one-time **What changed** note (a default `Callout` with a **Got it** button that stores `approvalChangesSeen`) on an install that was already in use when modes arrived (`approvalModeOrigin: "upgrade"`). **When Aiden asks** is one `RadioGroup` of borderless rows, the same treatment as Automatic compaction: Auto, Ask and Never ask, each with its helper from `APPROVAL_MODE_HELP`; Auto appears only when a usable model exists, with a secondary line saying so otherwise. A choice saves at once and rolls back if the save fails. **Advanced** has **Approval model** (a `Select`: the chat's model by default, or any usable provider's model), **Bot messaging** (a trailing switch for every Bot, `AppSettings.botMessaging`, on by default with only `false` stored, saved at once and put back if the save fails) and, only for someone who had it on, the legacy "Routines go ahead without asking" switch, which can only be turned off. The section id `bots` is a spot on this page rather than a tab: it opens the Approvals tab and scrolls the Bot messaging row into view, so older links to the removed Bots tab still land. A Bot's own "Can message other Bots" switch is disabled with a line pointing here while this is off. The rules page follows (`approval-rules-settings.tsx`), described next.

The rules page has three `FieldSet` groups, **Always allow**, **Always ask** and **Blocked**, each with a transparent **Add rule** heading action. A row's secondary line says whom it answers for ("Every Bot and workspace", "Only in <workspace>", "Only for <Bot>") and its trailing controls are an Allow / Ask / Block `Segmented` and a small transparent Remove (a row kept from a Bot's hand-off rule has a ⋯ menu with a **Do it myself** checkbox and Remove instead). An empty group is one secondary line. In Never ask a line above the groups says only Block rules apply, and every row and empty line outside Blocked is dimmed. **Allowed on this Mac** lists Mac grants and a Bot's folders, read-and-remove only. **Also decides what runs** has link rows (Hooks, Approved folders, Paired devices) with a trailing **Open** and chevron, and a neutral `Callout` with a lock icon closes the page: passwords, two-factor codes and money always come to the person. **Add rule** is a `Dialog` with a filled `Command` search (no focus ring on its input) grouped by Aiden tools, connected apps and their tools, plus typed options for a site or a sentence, and a `Segmented` decision once something is chosen; words never offer Allow. A pending change disables its row; a failed one puts it back and shows a red `Callout`. The page refreshes on `chat:approvalRules:changed`.

## Hooks

Settings → Hooks (section id `hooks`, its own page in the Capabilities group after Connectors, lucide `Webhook` icon) lives in `renderer/components/settings/hooks-settings.tsx`. The page heading is the shared `settings-page-heading` (title and one-line description) with a filled **Add hook** button trailing it, as on Connectors; it stays disabled until the hook service has answered. The first read shows a `BotPageSkeleton` under the heading rather than loading text. A first `FieldSet` (no title) holds **Pause all hooks**, a trailing switch saved at once and put back if the save fails, and **What hooks can see**, a row with a trailing Show button that opens a sheet on the stdin payload, the minimal environment, how output is treated as capped data, and the approval rule. Under it sit a `Callout` when `AIDEN_HOOKS=0` turned hooks off for this launch, then **Proposed by the agent**, then one `FieldSet` per scope (Global, each workspace by name with its folder as the secondary line, then Bots and chats). With no hooks and no proposals, one untitled `EmptyState` that points to Add hook in the heading replaces the scope groups. The Hooks destination appears in Settings and the command palette only when the host reports the `hooks` capability.

Each hook row shows its name (a button on the `rounded-control` radius that opens the detail sheet), the event and matcher as a secondary line, a soft status `Badge` (Active, Waiting for approval, Changed — re-approve, Off, Disabled after failures, Not supported in Aiden) and the command as a mono well. The trailing area holds an Approve or Re-approve primary button when the hook needs approval, then the switch, which is disabled for a hook Aiden can't run. Approve opens a confirmation that names the command and where it runs, and sends the digest the person saw, so a file that changed meanwhile is refused. The detail sheet lists the command, event, scope, source, timeout, what happens if it fails, extra environment, a short digest, then, for a workspace hook, the script files its approval covers as a mono list on the well fill and a warning `Callout` when the command also runs something Aiden can't follow to a file. Last runs shows a skeleton until the run log arrives, then the last ten runs, newest first. Test asks first when the hook isn't approved, and runs only on that press. Delete (or Remove approval for a repo hook) is a `destructive` button that opens a destructive confirmation.

A proposal card shows the name, a New hook, Change or Delete badge, the agent's summary, the command in the shared `ApprovalCodeWell` (a labelled mono well that takes keyboard focus so a long command scrolls without a pointer), or, for a change, only the changed fields as before and after lines on soft red and green fills with screen-reader "Before:" and "After:" text, then the script files and partial-coverage warning when the proposal carries them, any warnings in a warning `Callout`, when it expires, and Reject and Approve. The Add hook sheet asks Where (Every chat or a workspace) and When (the event, with a one-line description; only events that scope can run are offered, so a workspace never lists RoutineRun or RoutineFailed, and changing Where resets an event the new scope can't run), Tools for tool events only, a mono Command textarea, an optional Name, Timeout in seconds (1–120) and, for PreToolUse only, **Block if the hook fails**. Main validates every field again.

## Web pages

Settings → Web Search ends with a "Web pages" `FieldSet` (`renderer/components/settings/web-page-settings.tsx`). **Read web pages** is a trailing switch whose description says the Web Search switch above must be on. While it is on, the group adds **Extract only the values asked for** with a soft status `Badge` (On, Off or Needs setup) beside the label; the switch stays disabled until the Cloudflare account ID and a key are saved, and the row offers **Set up Cloudflare…** until the form is showing. If the setup is removed while the switch is on, the switch keeps showing the saved choice and the row reads "Paused" with Needs setup, so it can still be turned off. The account ID is a vertical field with an inline Save, the key list reuses the Web Search key pool editor, and a last row, "What leaves this device", says what extract mode sends to Cloudflare. Extract mode never turns itself on.

## Storage

Settings → Storage (section id `storage`, in the App group, between Shortcuts and About) is a stack of `FieldSet` cards. **On this computer** carries **Measure again** as the `FieldSet` action (disabled while a scan runs), then the total as a large tabular number with "used by Aiden" beside it, the scan caption below (when it was measured, that it is measuring, that it failed, or that Aiden stopped early so some sizes are a minimum), a stacked bar, and a status line with the last cleanup's outcome or a failed read. The bar segments use the chart series tokens in size order with 2px gaps and never a status color; a category under 0.8% still gets a visible sliver.

**What’s using space** has one `Field` per category with bytes, largest first, in the same order and colors as the bar: a color dot and the label with an `InfoHint` saying what it holds, then the size in tabular numerals and a fixed-width trailing action column so sizes line up down the card. The actions are **Review…** (worktrees), **Clear cache…** (browser data, disabled when nothing is cached), **Clear…** (logs) and a transparent **Manage ›** that opens the settings page owning the data (voice models, Bot computers), shown only when that page exists. Categories with no action leave the column empty. A category with nothing on disk is not listed.

**Largest worktrees** and **Largest chats** list up to eight of each as `Field` rows, each group with an `InfoHint` for its safety rule: the name, a description line with the branch or the time since last use (and a chat's picture count), the size, and a trailing **Remove…** or **Delete…** button. A kept row shows a gray `Badge` reading "Kept" in the action column, puts the reason in its description, and has no button at all rather than a disabled one. A size that was only partly measured reads "At least …".

Every action opens the shared `AlertDialog` first. Its description states the space freed, as a ceiling for the cache and logs; for a worktree review its body has an **Unused for** `Select` (7, 14, 30 or 90 days, re-previewing on change), every item with its size in a scrolling control-fill panel, a note that a branch is deleted only when nothing was committed on it, and a Kept list naming each reason. The confirm label carries the count and the size for what is deleted (`Remove 3 · 1.2 GB`, `Delete · 900 MB`, with "at least" when only partly measured) and names the action for a clear (`Clear cache`, `Clear logs`); worktree and chat removal use `destructive`, the cache and logs use the normal accent button. Nothing is styled with a decorative border; status stays in soft fills, labels, and icons, and every control keeps the neutral focus ring.

## Icons and illustrations

Use `MemoryCardIcon`, an SD-card silhouette, for Memory. Do not introduce brain glyphs or brain illustrations. The existing onboarding artwork is outside this Settings change.

## Checks

`npm run test:settings-design` covers preference defaults/migration, path formats and identities, and structural/accessibility contracts. `npm run test:storage` covers the Storage page, its measurement, and its cleanup safety rules (see [storage.md](storage.md)). The deterministic Electron suite includes `settings-unification.spec.ts` (path persistence and all settings at 390/600/1280px) and `model-pad-responsive.spec.ts` (Add list toggling into the tray; across window/zoom states the square and tray stay reachable without horizontal overflow, side by side or stacked by card width; keyboard movement and autosave with Undo). Keep layout assertions tied to rendered geometry rather than only source strings.

## Composer context usage

Appearance → Chat has a trailing “Show context usage in composer” switch,
backed by `AppearanceConfig.showComposerContextUsage` (default true for new and
legacy settings). It uses the normal live-preview/save path. This is separate
from `autoHideComposerContext`, which controls the workspace strip. Hiding the
meter changes only presentation; Context remains in the workspace launcher and
the runtime continues context accounting and compaction.

## Work details and busy sends

Appearance → Chat has **Work details** (Compact, Standard, Detailed, Verbose),
**When to collapse work details** (On completion / On next message), **Open chat
links in**, and **Send behavior while busy** (Queue / Steer). The work and send
preferences use `AppearanceConfig.workDetails`, `workDetailsCollapseTiming`, and
`busySendBehavior`, defaulting to `standard`, `completion`, and `queue` for new and
legacy v1 settings. They follow live preview and the normal debounced save path.

Compact keeps work behind summary headers. Standard shows a three-row activity
preview; Detailed opens eligible tool trails; Verbose keeps automatic details
open in history. On next message retains the latest exchange's work until the
next committed ordinary prompt, including across reopening the chat. Reasoning is
not part of these modes: it stays the steady one-line Thinking row that only the
reader opens, so the transcript does not jump while a model thinks. Manual
opens/closes win over automatic timing. Completed work never keeps live shimmer or announcements.
Answers, visuals, approvals and question recaps keep their normal placement.
Bot chats on this device show tool activity only while **Show tool activity**
is on (a switch in the same Chat group, stored with the device's appearance;
until it is set, a computer where any Bot was Detailed keeps it on, while Bots
that were Summary lose their finished-turn recaps). With it off, a finished
turn whose step failed or was blocked still shows its one recap line, since
that may need the person. When shown, the global mode and timing adjust the
recaps without adding hidden steps.

The link row edits the browser-service preference, including Ask each time, Aiden browser and System browser. Local-file checks,
loopback rules, modifier-click and restricted-content confirmation still apply.
This preference remains separate from Appearance import/reset.

While busy, Enter and the send pill use the chosen Queue/Steer default, and
Cmd/Ctrl+Enter uses the other action. The pill's menu can override the default
for that run; the next idle transition restores the saved default. Unsupported
Steer uses the Queue affordance. Shift+Enter and idle sends are unchanged. These
preferences apply to desktop viewers/composers; native phones and the CLI keep
their existing local behavior, with no Remote wire change.
