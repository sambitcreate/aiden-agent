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
2. **Status is a coloured word**, not a chip, dot, pill or badge: "Needs approval", "Has a question", "Failed". Working is said once, by its section or its moving mark.
3. **One surface.** Lists sit on the canvas with no card and no separator where spacing is enough. A white grouped card is for settings and choices only. No outline on a choice or status.
4. **Three text sizes per screen**: heading, row, quiet line. Row text is the system body size (17 pt at the default setting), so the in-app default text size goes up to match. Dynamic Type and the in-app size still scale everything.
5. **One solid button** per screen at most, the dark capsule. Others are soft capsules or plain text.
6. **Spacing comes from `AidenSpacing`.** 20 pt page margin, 24–32 pt between sections, 44 pt minimum targets.
7. Every theme preset, dark mode, Increase Contrast, Reduce Transparency and accessibility sizes keep working. Colours come from the palette.

## Screens

- **Home.** Greeting, then the Bots as one small quiet row (kept, because without it messaging a Bot costs an extra tap), then **Needs you** (at most 3, then "N more"), **Running** (at most 2, then "N more"), then **Recent**. Bot attention joins these sections instead of having its own digest. "Needs you" opens the Inbox, "Recent" opens all chats. An honest single line covers offline, partial and failed reads. The top bar is menu and search; the All / Inbox segmented filter leaves compact width because the section headings do its job.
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
