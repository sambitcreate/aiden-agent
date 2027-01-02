# iOS calm UI: design

Status: approved direction (owner picked option A on 2026-12-31, with option C's Model sheet and a cleaner scan screen). In progress on `feature/ios-ui-cleanup`.

Mocks: <https://claude.ai/artifact/5tmWetWGx4AkVDeVJKNchj>, page "A: same app, turned down".

## Why

The app is too busy: chips, icon tiles, filled cards, outlines and small text compete on every screen. The owner wants the calm of Grok Build and the new ChatGPT app, with animation, interaction and haptics that feel excellent.

## Goals

- One idea per screen, one list per page, status in words.
- The same features, permissions, data and safety gates as today. This is a client-only change: no Remote contract change, no new endpoint, no new dependency.
- Motion that explains what changed, and haptics that confirm what the finger did.

## Non-goals

Android, desktop, new features, a new navigation model, iPad redesign (iPad and iPhone Duo must keep working and inherit the calmer parts).

## Approaches

| Approach | Trade-off | Decision |
| --- | --- | --- |
| A. Same app, turned down | Fewest taps, least risk; a busy day pushes Recent below the composer | **Picked** |
| B. Chat first, four tabs | Calmest Home, hides running work, breaks the three-tab decision | Not picked |
| C. Overview, no tabs | Quick to workspaces, no sideways moves | Not picked, except its Model sheet |

## Visual rules

1. **Rows are text.** A title, at most one quiet second line, and at most one trailing value or chevron. No leading icon unless it is a Bot's face or the icon is the only way to tell rows apart. Never an icon on a tinted tile.
2. **Status is a coloured word**, not a chip, dot, pill or badge: "Needs approval", "Has a question", "Failed". The one exception is the green dot on a connected computer's glyph, from the owner's reference; VoiceOver says "Connected". Working is said once, by its section or its moving mark.
3. **One surface.** Lists sit on the canvas with no card and no separator where spacing is enough. A white grouped card is for settings and choices only. No outline on a choice or status.
4. **Three text sizes per screen**: heading, row, quiet line. Row text is the system body size (17 pt at the default setting), so the in-app default text size goes up to match. Dynamic Type and the in-app size still scale everything.
5. **One solid button** per screen at most, the dark capsule. Others are soft capsules or plain text.
6. **Spacing comes from `AidenSpacing`.** 20 pt page margin, 24–32 pt between sections, 44 pt minimum targets.
7. Every theme preset, dark mode, Increase Contrast, Reduce Transparency and accessibility sizes keep working. Colours come from the palette.

## Screens

- **Home.** Greeting, then the Bots as one small quiet row (kept, because without it messaging a Bot costs an extra tap), then **Needs you** (at most 3, then "N more"), **Running** (at most 2, then "N more"), then **Recent**. Bot attention joins these sections instead of having its own digest. "Needs you" opens the Inbox, "Recent" opens all chats. An honest single line covers offline, partial and failed reads. The top bar is menu and search; the All / Inbox segmented filter leaves compact width because the section headings do its job.
- **New chat composer** (owner's reference, 2026-12-31: Claude Code on iPhone). One composer everywhere a chat starts: Home, and the New chat sheet from other places.
  - At rest it is the one-line field. Tapped, it opens into a card: the words on top, and under them **+**, the model pill ("Sonnet 4.5" with a quieter "Medium"), then the mic and a round Send that is faint until there is something to send. Live voice keeps its place while the field is empty and at rest.
  - Two separate glass pills float above the card. **Computer**: a laptop glyph with a small green dot while it is connected, and its name; hidden when only one is paired. **Folder**: a folder glyph, its name, and a quieter " · branch"; "Just chat" with no folder. They replace today's combined "computer · folder" pill and the separate worktree pill.
  - Each pill opens a native menu that grows out of it, with a check on the current choice. Computer lists the paired computers, offline ones marked and still explained, then **All computers…**. Folder lists **Just chat**, the few most recent folders and the current one, then **Branch or worktree** when it is a repository, then **All folders…**. Menus stay short on purpose: a long `Menu` freezes the app, so the "All…" items open the searchable sheet, which also holds New workspace, Scratch and a new workspace's permission.
  - The reference's cloud environments and "Choose subfolder" have no Aiden equivalent (the phone never sends a free-form path), so they are left out.
  - The model pill opens the Model sheet for the chosen computer before a chat exists, and its choice goes with the first message. **+** stages photos and files on the phone, and they upload once the chat exists. Both survive a failed start: the words, files and choice come back together. A computer that doesn't offer a model list shows no pill.
  - The pills and the control row arrive with the keyboard in one movement and leave the same way. The list behind fades out under the pills. Changing computer or folder morphs the pill's words in place.
- **Model sheet** (option C). The stop's name large and centred, its model and effort under it, one fat track with a dark thumb, "Quick, faster" and "Deep, more thorough" at the ends, then **Other models** and **Back to my usual**. The list of every stop goes; a stop that can't run says why when the thumb rests on or tries to pass it.
- **Scan.** The camera fills the screen. One soft frame, one line of text, one button for typing the code instead. No sweeping line, no large title, no card. A computer found on Wi-Fi appears as one floating row only once it is found. On a read the frame closes onto the code itself, a check draws, and the screen says what it is connecting to. With no camera it is a plain page that goes straight to typing.
- **Everything else** follows the visual rules and its mock: Inbox, chat, approvals, questions, Bots, workspaces, settings, drawer, search and empty states.
- **Next on a waiting chat** stays limited to Catch Up, as today. The mock showed it everywhere; that is a behaviour change and is left out until the owner asks for it.

## Motion

Named curves live in one place (`AidenMotion`), and views use names, not numbers.

- Direct manipulation tracks the finger one to one, then settles with a spring that keeps the finger's speed.
- Content changes in place: names and counts morph, rows move to their new section, nothing flashes.
- Anything can be interrupted and reversed. No animation blocks input.
- Nothing loops except a mark that means "working", and it pauses off screen.
- Reduce Motion (system or in-app) turns movement into short fades or nothing.

## Haptics

All through `AidenHapticCenter`, so the in-app switch, audio capture and background rules apply. No bare `sensoryFeedback` or `UIFeedbackGenerator` in feature code.

| Moment | Feel |
| --- | --- |
| Slider passes a stop | light tick |
| Slider lands; slider hits an end or a stop that can't run | soft settle; firm stop |
| Code recognised; paired; pairing failed | firm tap; success; error |
| Allow; Deny; answer sent; message sent | success; soft tap; soft tap; start |
| Tab change, choice change, long-press menu | selection (system where native) |
| Swipe action passes its commit point | firm tap |

Never for scrolling, streaming, background refresh or anything the person didn't cause, except the outcome of something they are watching.

## Left to the builder

File layout, exact curve values, how sections share rows, test structure.

## Done means

Every option A screen matches its mock or has a written reason; the unit suite and the affected UI suites pass on the simulator; light, dark, large text and Reduce Motion are looked at; docs (`PROJECT_SPEC.md`, `ios/AGENTS.md`, playbook, changelog) match. Real haptics and the real camera need the owner's iPhone.

## Build decisions

Made while mapping the mocks onto the code (2026-12-31). The mocks set the look; where they leave out a real state, a safety detail or an accessibility cue, the app keeps it as quiet words.

### Kit names

- **Motion**, `Config/AidenMotion.swift`: `press` 0.16 s, `choose` 0.22 s, `settle` (spring 0.32 s, keeps the finger's speed), `change` 0.28 s, `fade` 0.18 s, `confirm` (spring 0.38 s). Under Reduce Motion, press, choose and settle don't move, and the rest become a 0.15 s fade.
- **Haptics**, added to `AidenHapticEvent`: `tick` (passing a stop), `soft` (landing, deny, answer sent), `limit` (an end, or a stop that can't run), `firm` (a code recognised). Every haptic goes through `AidenHapticCenter`.
- **Status**: `AidenStatusText`, with a new `working` tone that has its own readable colour, since the default accent is ink.
- **Rows**: `AidenTextRow` on the canvas, `AidenQuietLine` for a line that opens something, `AidenListSectionHeader` with an optional action.

### Text size

- Default 17 pt, stored under a new key. The app has no control for the old value, so an old 14 would be stuck. No Text size control is added.

### Kept although the mocks drop them

- Unread stays as a medium-weight title and the spoken "Unread". Computer names show whenever more than one computer is paired.
- Approvals and questions stay in the transcript with the composer in view, so Stop, steering and drafts stay reachable. Typed arguments, risk words, the exact command and wider scopes all stay.
- Privacy footers, permission before Start chat, commit and push confirmations, and the review before a scheduled task stay.
- Additions and deletions in a diff keep a sign as well as a colour.
- "Git" and "Artifacts" keep their names, which match the Mac.

### Finding things

- The drawer gains a "Needs you" row, so Done and Snoozed stay reachable when nothing is waiting. It ships in the same change that removes the All/Inbox filter.
- Home's Recent shows up to 12 chats, then All chats.

### Model sheet

- The ends show the two end stops' own names. Stops are named by the person on their computer, so the app never claims one is faster or more thorough.
- "Back to my usual" names the stop it returns to, is off when already there, and leaves the sheet open.

### Scan

- Pairing opens full screen on every device, always with Close. The check draws when the code is read, together with "Connecting to…", so it isn't taken for success.

### Owner's answers (2026-12-31)

- **Live voice call** follows the app's light or dark appearance, as the mock shows. This replaces the earlier always-dark decision noted in `AidenLiveVoiceEntry.swift`. The scan camera stays dark, because it sits on a live picture.
- **New Bot** keeps its four steps ("Meet your Bot"), restyled to the calm look. The single page in A-NewBot is not built.
- **Explicit state machines** (added the same day): every implicit state machine in the iOS app becomes an explicit one, meaning one stored state, named events and a single transition function. Tests pin today's behaviour before each conversion, and each conversion is its own commit, apart from the visual changes. Flags that can truly combine freely stay as they are.
