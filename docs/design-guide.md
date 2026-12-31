# Aiden design guide

> See [`DESIGN.md`](../DESIGN.md) for the canonical design-token reference, theme preset contract, typography/spacing/z-index ladders, and the `.agents/skills/` UI skill map (`graphical-ui`, `graphical-audit`, `graphical-convert`, `animate`, `review-animations`, `remove-animations`, `animation-performance`, `break-ui`, `learn-taste`).

## Reusable action shapes

Use the shared `Button` from `renderer/components/ui.tsx` for actions, including
icon-only controls and links rendered with `asChild`. Labeled and icon-only
buttons use the same soft squircle shape. Choose the existing size and variant
for emphasis; do not add a separate pill or circular button variant.

| Surface                                                                                                         | Reuse                                                                                                           | Geometry                                                                                                                                                                                                                                                                                                             |
| --------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Buttons, toolbar actions, navigation actions, and button links                                                  | `Button`, or the shared action rule in `renderer/styles.css` for existing native buttons                        | `--radius-button: 16px` and `corner-shape: squircle`                                                                                                                                                                                                                                                                 |
| Window top-bar actions (sidebar toggle, history, chat tools, header menus)                                      | `Button` with `variant="bar"` and `size="small"`                                                                | The same squircle at 28px: no fill at rest, list-hover fill on hover, list-selection fill while `aria-pressed`/`aria-expanded`                                                                                                                                                                                       |
| Linux window controls (minimize, maximize/restore, close) and the Linux main menu button                        | `WindowControls` / `Button` with `variant="bar"` and `size="small"`                                             | The same 28px bar squircle with 14px custom glyphs, separated from the header tools by a 16px separator. Close stays neutral on hover (closing is guarded, not destructive). Top bars that reach the window's top-right corner add the cluster's width to their right padding (`useTrailingWindowControlsClearance`) |
| A custom visual that must follow a button's silhouette, such as its artwork mask                                | `.squircle-control`                                                                                             | The same button radius and corner shape                                                                                                                                                                                                                                                                              |
| Joined actions, such as an action with a separate menu trigger                                                  | `.squircle-control.squircle-action-group` around direct `Button` children                                       | 16px outer corners, square internal seams                                                                                                                                                                                                                                                                            |
| Non-squircle interactive targets (circular ports/thumbs/avatars/info buttons, full-width flush rows, backdrops) | `data-shape="circle"`, `data-shape="flush"`, or `.no-squircle`                                                  | Explicit opt-out from the global `16px squircle` rule (`circle` → `var(--radius-pill)` + `corner-shape: round`; `flush` → `0` radius)                                                                                                                                                                                |
| Borderless radio choice cards                                                                                   | `RadioChoiceCard` (`renderer/components/ui.tsx`)                                                                | `rounded-card`, `bg-list-selection` when selected, zero decorative borders, `RadioGroupItem` indicator                                                                                                                                                                                                               |
| Full-width interactive card rows                                                                                | `FieldRowButton` (`renderer/components/ui.tsx`)                                                                 | Flush row inside an `overflow-visible` card with inset `[--keyboard-focus-offset:-2px]` and `hover:bg-list-hover`                                                                                                                                                                                                    |
| Searchable list & Settings filter bars                                                                          | `ListSearchField` (`renderer/components/list-search-field.tsx`)                                                 | Borderless filled `bg-input focus-within:bg-control` (`fullWidth`, `clearable`, `placeholder`, `inputRef`, `@max-[540px]:` stacking)                                                                                                                                                                                 |
| Status & metadata pills                                                                                         | `Badge` (`renderer/components/ui.tsx`) with `size="default"` or `size="compact"`                                | `shrink-0 whitespace-nowrap` borderless soft semantic fills (`bg-status-*-surface text-status-*`)                                                                                                                                                                                                                    |
| Chat composer                                                                                                   | `.composer-shell`                                                                                               | `--radius-composer: 32px` and `corner-shape: squircle` (with a borderless floating eyebrow strip above it)                                                                                                                                                                                                           |
| Tool approval card above the composer (workspace and Bot chats), and its answered status line                   | `.composer-shell` on the card, `.approval-well` for its code and note wells, `.approval-icon-tile` for the icon | The composer's 32px squircle; wells use the composer radius less the card's 16px padding (`16px` squircle); the icon tile is a 14px squircle                                                                                                                                                                         |

The renderer's action rule also covers existing `button`, `[role="button"]`, and
`[data-slot="button"]` elements, including the compact dictation window. Reuse
that rule instead of adding per-screen geometry. Radio indicators, checkboxes,
switch tracks, and elements marked `data-shape="circle"`, `data-shape="flush"`,
or `.no-squircle` opt out cleanly from the global squircle. Text fields keep
their existing field geometry and focus treatment.

Use native CSS geometry in the Electron renderer. Keep shadows on the shaped
element and preserve visible overflow for menus, badges, and focus rings. Apply
clipping only to an inner artwork mask that needs it, never to the whole action
or composer. No JavaScript path generation or new dependency is needed.

Joined actions reuse the group rule instead of per-corner utility overrides.
Their individual hover and focus fills meet at straight seams, while the group
and its end buttons share the outer squircle. Leave the group overflow visible
so each button's keyboard outline and portaled menus remain unobstructed.

## Approval card

One approval card serves workspace chats, subagents, paired hosts' chats and
Bot chats (`ChatApprovalCard` in `renderer/components/chat-approval-card.tsx`,
with its shared pieces in `approval-card-parts.tsx`). It reads top to bottom as
one centered question: an accent icon tile, the question, the exact request in
a monospaced well, one quiet line under it ("Aiden is paused until you
choose.", a Bot's own name in a Bot chat, or the file and its size of change),
and two equal large buttons. A call on the person's Mac names the Mac: **Run on
your Mac?** for a command, **Change files on your Mac?** for an edit, write,
move or delete, and **Use your Mac with Computer Use?** for Computer Use (one
grant covers every app). Everything else reads **Review before {tool}**, adding
"→ {site}" when the request names one. Deny is the filled neutral action and
keeps initial focus; Allow once is the accent action. In the open chat each
button carries its key as a quiet trailing label (`⌘⌫` Deny, `⌘↩` Allow once),
at reduced opacity rather than in a keycap, so the pair still reads as two
plain actions. When the host offers remembered scopes, Allow once becomes a
joined action whose chevron menu lists **Allow in this chat** and **Allow in
this workspace** (a Bot's card lists **Always allow for {Bot}**, its own allow
list), each with one line on what it covers: a command rule covers only that
exact command, but a file rule covers any later edit (or write) to that file,
whatever it changes, so the line says so. The Computer Use card's primary is
**Allow in this chat**, with **Always allow** (every chat) in the menu. A file
change shows removed and added lines on the soft red and green status fills,
with screen-reader labels instead of relying on color. A command card opens on
**What it will do**: the model's one-line description of the command (now
required on `run_command`), with a quiet icon-only flip button in the well's
corner that turns to the exact command (with Copy) and back; it always opens on
the words, the flip is a short tilt that Reduce Motion turns off, and flipping
never answers the card. Under the well, Aiden's own tags read from the command
text: soft red `Badge` fills with a warning icon for risky steps (deleting
files, the internet, a downloaded script, admin rights, files outside the
project, stopping programs) and quiet grey ones for calm steps, listed as
"What Aiden sees in this command". A call with no description shows the command
as before, with the tags. iPhone and Android draw the same flip and tags.
Specialized approvals
(scheduled tasks, subagent grants, form fills, classifiers, hook proposals)
keep their own review bodies inside the same card.

When a card offers a first-use workspace permission, the line below the
request explains why it asks and points to **Allow in this workspace** for
future actions of that type.

Cards show one at a time with "1 of N". Calls waiting in the same run share one
card that answers all of them only when they are the same call: the same tool
with the same arguments (and, in the browser, the same tab). Cards whose text
matches but whose arguments differ stay separate. A card never blocks the
composer.
Once answered, the card collapses for a few seconds to one quiet status line
where it was: **Allowed once**, **Allowed in this chat**, **Allowed in this
workspace**, **Always allowed** or **Denied**, with a soft green check for an
allow and a neutral mark otherwise. A Bot card that went away without an answer
from this device (answered elsewhere, expired, or its run ended) reads **No
longer active**.

The iPhone and Android cards use the same layout; they show the approval
summary instead of a diff, because phones never receive tool arguments, and a
scheduled task asks the same question as the desktop ("Save this scheduled
task?", "Change this automation?"). Until the typed card model reaches phones,
their other questions keep their earlier wording. A long request folds to six lines behind **Show all**, and once
expanded it scrolls inside a bounded well, so Show less and the buttons stay on
screen when the card sits in a non-scrolling footer. While the end of the
request is still out of view, the well says **Scroll for more** next to Show
less, so no part of what is being approved can hide without a cue. On iPhone the
card's shadow belongs to its surface only, never to the text inside it.

A scheduled-task approval replaces the monospaced well with a structured review
on every platform. The icon tile shows a calendar clock, and the question names
the action ("Save this scheduled task?", "Update this scheduled task?", "Pause
…", "Resume …", "Delete …", "Run this scheduled task now?"). A hero well follows:
the task name, its cadence in words (never cron), and a "Next run" line only
while the task will start on its own once approved (a resumed task does, a
paused one does not). Under an inset separator, icon-led detail
rows list **Runs in** (the project, else the connectors by name, else "Anywhere
on your computer" for Full access, else "No project"), **Access** as a chip
("Read-only" on the neutral fill, "Full access" on the warning fill with a
warning-tinted icon), **Model** ("OpenRouter · Qwen3 Coder") or **Runs** →
"Script", **Notifications** and **Time zone**. The instructions or script sit in
their own labelled well, the script monospaced, with the same folding and
scroll cue as a long command. Status notes use soft semantic fills with no
border: "Scheduling is off…" on the warning fill when the scheduler is off,
otherwise "This task stays paused." for a task saved or run while paused (not
for a pause, a resume or a delete). On desktop the card sits in the chat's
fixed footer above the composer. That footer never grows under the toolbar,
so an approval card gets only the room the composer leaves, even while a long
draft is being typed. When the composer alone is taller than that room (many
attachments and a long draft), the excess leaves through the top, so the text
box and Send stay in view. A schedule card's review (the hero well, details and
instructions) scrolls inside it and shrinks first, keeping the question, notes
and buttons on screen. It keeps a few lines (up to 7rem, 12% of the window
height) and past that the whole card scrolls, starting from its question. The quiet line under the body reads "Scheduled work runs on your
desktop while Aiden is open and the computer is awake." The desktop also shows
the project and connector ids in a tertiary monospaced line, because it
authorizes the exact host scope; phones receive names only. A phone shows this
review only when the host sends the revision 39 `schedule` card, and otherwise
keeps the summary card.

## Composer banner stack

Notices and interactive cards above a composer mount through `ComposerBannerStack`
and `ComposerBannerSlot` (`renderer/components/composer-banner-stack.tsx`) using
`ComposerBanner` (`renderer/components/composer-banner.tsx`) for standard notices.
Slots render in three fixed top-to-bottom priority groups regardless of JSX order:

1. **`environment`** (top, farthest from the composer): workspace/folder missing
   notices, remote host availability, spending limits, and onboarding strips.
2. **`status`** (middle): the floating task/subagent row (`ComposerFloatingRow`),
   goal bar, side questions (`BtwCard`), expiry/recovery notices, and consent prompts.
3. **`attention`** (bottom, directly above the composer): pending approvals,
   interactive handoffs, and composer-adjacent callouts.

When `exclusivePrompt` is set (such as an active questionnaire replacing the
composer), `environment` and `status` slots suppress automatically unless they
pass `keepDuringExclusivePrompt`, while `attention` slots stay visible unless
they pass `suppressDuringExclusivePrompt`. Every `ComposerBannerSlot` must be a
direct child of `ComposerBannerStack` (or inside a `React.Fragment`); nesting a
slot inside a wrapper element, custom component, or another slot throws instead
of silently demoting it to `status`.

Because `ComposerBannerStack` shares `ScrollAreaFooterStack`'s bottom-anchored
`justify-end` flex layout and approval cards hold a `min-h-[min(11rem,35dvh)]`
floor (with `flex-shrink: 0` on `attention` banners), cramped viewports overflow
lower-priority `environment` and `status` banners out the top before squeezing
an active approval. In `layout="attached"`, non-overlay siblings separate by
`0.5rem` (using `~` so the out-of-flow `[data-composer-banner-overlay]` never
collapses the gap) while consecutive attached `ComposerBanner`s join edge to
edge along a `1px` `--border-separator` seam. `ComposerBannerNoticeText` reveals
truncated copy through a shared `Button` trigger (`PopoverAnchor` with
`onOpenAutoFocus` prevented) so hovering never steals focus from the composer.

## Untitled structure

Aiden adopts the structural layer of the Untitled theme (`GUI.md`, `gui/`) while keeping its own radii and preset palettes:

- **Motion.** Controls, menus, popovers, and dialogs use `--motion-duration` (200ms) with `--motion-easing` and enter from `--motion-popup-scale` (0.96); quick micro-transitions and exits use `--motion-fast-duration` / `--motion-exit-duration` (120ms) with `--motion-decelerate-easing` (never `ease-in` exits). Shared buttons settle by `--motion-press-distance` (1px) while held. Tailwind exposes the curves as `ease-standard`, `ease-emphasized`, and `ease-decelerate`. The sidebar keeps its 300ms width timing with the emphasized curve. Every motion is removed under Reduce Motion. See [Motion](#motion) for tokens, compositor safety, Reduce Motion, and exit presence.
- **Dialog sizes.** The shared `Dialog` is 440px by default, `large` (680px) for searchable lists, `wide` (860px) for a dialog with its own vertical tab list such as Workspace settings, and `full` (`max-h-[94vh]`) for an image's full view. `default`, `large`, and `wide` cap at 85% of the window height and scroll their body; `full` caps at `94vh`.
- **Surfaces.** Cards, sheets, popovers, and floating panels have no outline: fill and the existing elevation tokens define their edge. Inset row separators and header separators remain.
- **Fields.** Inputs, textareas, and select triggers rest on the `--surface-input` fill with their neutral resting border; focus deepens the fill to `--surface-control`. No accent border or ring.
- **Buttons.** Labeled buttons use roomier horizontal padding (12/16/20px for small/medium/large) with `min-h-*` vertical resilience so `18px` UI font never clips labels.
- **Type.** Text tokens follow Untitled's step ratios anchored to the UI font-size preference (at 14px: mini 10/14, small 12/16, regular 14/20, large-strong 16/24, heading1 24/32; heading2 stays 18/24).

## Motion

**Tokens.** Curves and durations come from the tokens in `renderer/styles.css`:
`--motion-duration` (200ms) with `--motion-easing` for controls, menus, dialogs
and popovers, `--motion-fast-duration` / `--motion-exit-duration` (120ms) with
`--motion-decelerate-easing` (`cubic-bezier(0, 0, 0.2, 1)`) for hover lifts,
tooltips, streaming reveals, and quick exits (never `ease-in`), and
`--motion-large-duration` (360ms) with `--motion-large-easing` for panels,
drawers and disclosure. Tailwind reads them as `duration-(--motion-duration)`,
`duration-(--motion-fast-duration)`, `ease-standard`, `ease-emphasized`, and
`ease-decelerate`. A one-off curve (activity marks shared with iOS and Android,
the image scan, a Web Animations keyframe, which cannot read a CSS variable)
needs a `literal-motion` allowance with its reason.

**Compositor safety & origin.** Animate only GPU-composited properties
(`transform`, `opacity`, `clip-path`) on interactive and streaming hot paths —
never `transition-all`, never `height`/`width`/`margin` reflow loops (for
example `Progress` scales via `transform: scaleX(...)` and `.live-outline`
rotates a conic layer behind a stationary edge mask), and never `filter: blur()`
on frequent transitions. Popovers derive entrance/exit offsets from Radix
`[data-side]` (`--popover-shift-x/y`) and anchor scale from
`--radix-*-transform-origin` (including `Tooltip` via
`--radix-tooltip-content-transform-origin`). Show agent/read activity with
`AidenActivityMark` rather than `Loader2` spinners, and prefix every
`animate-spin`/`animate-pulse` utility with `motion-safe:`. Pause continuous
animations while offscreen or when `:root[data-document-hidden]` is set.

**Reduce Motion follows Aiden's setting.** The appearance runtime writes
`:root[data-reduce-motion]`, folding in the system preference only when the
setting is System, so an explicit On or Off wins over the OS.

- CSS keys reduced motion on `:root[data-reduce-motion="true"]` (or gates motion
  on `="false"`), never on `@media (prefers-reduced-motion)` alone. The
  `motion-reduce:` and `motion-safe:` Tailwind variants are redefined at the top
  of `styles.css` to read the attribute.
- Under Reduce Motion the duration tokens are 0ms, so anything timed from them,
  including generated UI that receives `--motion-duration`, lands at once. A
  global rule also collapses other animations and transitions to 0.001ms so their
  end events still fire.
- Generated UI is outside that rule: with a 0ms token its transitions never run,
  so its `transitionend` does not fire. Guest code must not wait on it.
- Script-driven motion (Web Animations, smooth scrolls, canvas and 3D loops, the
  terminal cursor blink) asks `prefersReducedMotion()` from
  `renderer/lib/appearance-runtime.ts`, or `useReduceMotion()` to re-render on
  change, and listens for `APPEARANCE_CHANGE_EVENT` rather than a media query.
  Only the sandboxed visual viewer, which has no settings, reads the OS query.

**Toolbar presence.** A header control that can't be used in the current
context is left out, not greyed, unless the reason passes in a moment (a Git
operation keeps the buttons and dims them after 300ms). Wrap such a control in
`ToolbarPresence` (`renderer/components/toolbar-presence.tsx`): it widens its
slot and fades in when the control becomes usable while the same chat is open,
leaves the same way, hands keyboard focus to the next control, and shows the
final state at once on a first render, a chat switch or under Reduce Motion.
A divider belongs to the group after it, so a group that leaves takes its
divider along.

**Presence.** An element that animates out stays mounted until its exit
finishes, not for a fixed timer. `usePresence(present, ref)`
(`renderer/lib/use-presence.ts`) returns `{ rendered, exiting }`: style the exit
from `exiting` (usually `data-presence="exiting"` or `data-state="closed"`) on
the element itself, and the hook waits for its finite animations
(`Promise.allSettled` over `element.getAnimations()`; animations inside it do not
hold the exit). With none, or under Reduce Motion, it unmounts before the next
paint; infinite loops are ignored, and a timeout from the longest computed end
covers a paused or cancelled animation. `whenAnimationsSettle(element, done)` is
the same wait for non-React callers. `useCollapsibleBody` uses it to hide a
collapsed disclosure body, so a cancelled transition with no `transitionend`
still hides it, and `QuickViewSection`'s `bodyWhileOpen` then drops its
children.

## Color, state, and accessibility

Reuse semantic surface, text, accent, status, and elevation tokens from
`renderer/styles.css` and `renderer/shared/appearance.ts`. Shape does not change
an action's meaning: primary actions retain their accent, destructive actions
retain their semantic treatment, and transparent actions gain a soft fill on
hover. Avoid decorative borders and outlines.

Solid fills that carry a label or glyph use the `--fill-accent*` and
`--fill-danger*` pairs (`bg-fill-accent text-fill-accent-foreground`): primary
and destructive buttons, highlighted menu rows, checked switches, checkboxes and
radios, and send buttons. The hue moves toward black just enough for white
content to reach WCAG AA (4.5:1). Light presets already pass and keep their
accent, dark presets deepen, and a white accent (Monochrome) keeps black content.
Hover and press stay visible even on a pure black or white fill. iOS
(`AidenSolidFill`) and Android (`AidenPalette.accentFill`/`dangerFill`) use the
same rule and values. Keep `--accent`
for dots, bars and other non-text marks, and use `text-accent-text` when the
accent colors text (links, inline actions): it is corrected to stay readable on
every surface and on hovered or selected rows. A highlighted menu row turns all of
its content, including icons and secondary labels, to the row's foreground;
destructive rows highlight with the danger fill rather than the accent.

Preserve neutral `focus-visible` outlines on non-text controls (including native
`range`, `color`, `checkbox`, and `radio` inputs), accessible labels
for icon actions, disabled semantics, and existing hit-target sizes. Icon-only
controls smaller than 24 × 24 px grow their interactive box to at least 24 × 24 px
to meet WCAG 2.2 AA SC 2.5.8 (Target Size (Minimum)), keeping the glyph centered
and its visual weight unchanged — for example `InfoHint`'s `size-6` trigger with
a `size-3.5` icon. The minimum gives pointer and touch users a forgiving target
for small icon buttons; prefer the next standard size over invisible padding
hacks, and accept the small layout footprint where a row has room. Because the
global keyboard focus rule sets `outline-offset: var(--keyboard-focus-offset, 2px) !important`,
adjust inset or outset rings by setting `--keyboard-focus-offset` (for example
`[--keyboard-focus-offset:-2px]` on full-width card rows like `FieldRowButton`
or `3px` on swatches) rather than raw `outline-offset` or stacked `focus-visible:ring-2`.
A ring draws 4px outside its control (2px offset plus 2px width), and any box that
scrolls or clips (`overflow-x-auto`, `overflow-y-auto`, `overflow-hidden`) cuts off
whatever reaches past its padding edge. So a scrolling strip or list whose controls
can sit at its edge keeps 4px of padding on those sides, cancelled by a matching
negative margin so the layout does not move (`-mx-1 p-1` on the Environment and
terminal tab strips, `-mt-1 pt-1` on the sidebar list); where that can't fit, inset
the ring with `[--keyboard-focus-offset:-2px]`.
Rings are for keyboard navigation only: after a click, `renderer/lib/input-modality.ts`
marks `<html data-input-modality="pointer">` and every ring is hidden until the
next navigation key, so style rings with `:focus-visible` and never on `:focus`
or hover. Text-entry
focus uses fill and caret changes without a new border or ring. Reuse existing
hover and press feedback and respect Reduce Motion; do not animate the corner
shape or add layout shifts.

## Model and provider marks

Every row, chip, or menu item that names a model or a provider shows its mark
with `ProviderIcon` (`renderer/components/provider-icon.tsx`), never a generic
glyph such as a robot or server icon. Pass `modelId` when the row is a model, so a
Claude or Grok model shows that model's mark as the composer's picker does, and
pass the provider's `artwork` when it is known, so a custom connection shows the
picture its owner chose. A provider without a bundled logo falls back to a
neutral initial. Name models with `resolveModelDisplay` and the device-local
model info (`useProvidersModelInfo`) rather than the raw id, so a model reads the
same in the composer, the command palette, Bots, and scheduled tasks. The Bot
capability catalog carries opaque grant ids, so the Bot model picker finds the
real provider by its label (only when exactly one provider has that label) and
uses the model's display name as the Claude or Grok hint. iOS
(`AidenProviderIcon`) and Android (`AidenProviderIcon`) use the same marks for
new work; some native lists, such as the iOS scheduled-task model picker and
the iOS Bot model rows, still show text or an initial.

## Loading and optimistic updates

Reads follow the cache-first rule ([plan](plans/cache-first-loading-states-plan.md)):
saved or last-known data renders at once and revalidates underneath, shaped
skeletons appear only on a true first read with nothing saved, an empty state
only once the read has settled, and connection status stays quiet. Reads never
show indeterminate spinners.

Writes follow the instant optimistic-update rule:
a tap changes the screen before the round trip. Rename, toggle, send, resume,
dismiss and list edits apply to the local cache or view first and settle when
the host answers; a failure rolls the row back and shows one toast or inline
error, never a second confirmation. Sends show a pending echo keyed by one
idempotent request id that is kept across a retry. Navigation never waits for
the network: open from the cache or from the create receipt and refresh behind
the new screen. Destructive actions that cannot be restored keep a pending label
(Delete Bot, Remove workspace) until the host confirms; rows that can be
restored are removed at once and put back on failure. Feature gates on phones
read the pairing's saved `/server` features until the connection answers.

Settings saves through the shared `useSettingsSave` FIFO queue and inline
`SettingsSaveBanner` described in
[`docs/settings-design-system.md`](settings-design-system.md#saving-settings).
Security and privacy controls (approvals, Computer Use Always allow, app control,
Aiden Live permissions, voice processing location, Memory, Dictation history)
opt out of optimistic paint and wait for the host to confirm the persisted value.
A failure that occurs after main persisted the value keeps the saved value and
surfaces a partially-applied error instead of rolling back; a stale Retry never
cancels a newer debounced choice or rewinds its revision.

## Activity marks

Show agent activity with the shared activity marks (`AidenActivityMark` on desktop), never with new spinners, canvas loops or shimmering icons. Geometry, timing and the phase mapping live in [`activity-marks.md`](activity-marks.md), and iOS and Android draw the same marks natively. Chat marks use the text colour, and Live uses the accent. Pass `active={false}` for terminal states so the mark freezes on its still pose rather than disappearing.

The documented exception is a Bot's Hi-bit sprite avatar, which acts out its Bot's live state itself; see [Bot avatar states](activity-marks.md#bot-avatar-states-hi-bit-sprites). Its eyes use the tone's `deep` at every size. Faces drawn at 24 px and below add a small white glint while the eyes are open; larger faces keep the tone's `light` glint.

## Inbox rows

The sidebar's Inbox view uses a compact
two-line row (`data-chat-row-layout="inbox"` in `renderer/components/sidebar/chat-row.tsx`)
instead of the one-line chat row. Line 1 is quiet `text-small` meta (the
workspace, plus the host for a paired Mac, or "Bot" led by a 14px copy of the
Bot's face) with the status trailing it. A Bot carries its face in that meta
line, not as a leading avatar, so every title starts at the same edge; line 2 is the title, in medium weight while unread. In Needs you
the status is a soft pill (`bg-status-warning-surface` or
`bg-status-red-surface` with its matching text token, an icon and a short label
such as "Needs you" or "Approval") followed by the wait; elsewhere it is plain
tertiary text. Never mark a row with a coloured border, stripe or outline: the
pill, the section and the medium title carry the state. Rows held in place
after they leave, or on an offline host, step their text tokens down rather
than fading the whole row.

The Needs you count also goes on the app icon: the Dock badge on macOS and
the launcher count on Linux. That count is made in the main process from the
same placement rules (`renderer/shared/inbox-state.ts`), so the icon and the
section always agree, and nothing in the window draws a second count for it.

A row offers at most one quick action, shown as a single transparent icon
button over the row's right edge on hover or focus (`data-inbox-action`:
**Mark read** with `CheckCheck`, **Acknowledge** with `Check`), beside the
overflow menu when the row has one. The row reserves right padding for the
controls it shows, so the title truncates instead of sliding under them. The
action's accessible name repeats the title ("Mark read: Fix the build"), and
the same action sits in the row's context and overflow menus. The row's own
accessible name leads with the title, then meta, status, wait and "Unread":
"Fix the build, aiden, 2h, Unread". While ⌘ is held, the trailing status gives
way to the row's shortcut hint.

Triage (**Pin** or **Unpin**, **Mark done**, and a **Snooze** submenu) lives
only in an Inbox row's overflow and context menus, never as an inline row
button, and never on a Bot row. The Snooze submenu lists its presets (1 hour,
This evening, Tomorrow, Next week) with each one's time as trailing tertiary
`text-small`, worked out when the submenu opens: the time alone for today
("6:00 PM"), a short weekday and the time within the week ("Mon 9:00 AM"), else
the date ("Nov 9, 9:00 AM"), since the label already names the day. This
evening drops out once it is less than an hour away. A row that waits on the
person or runs offers Pin alone, since Done or Snooze wouldn't move it, plus
**Unsnooze** while a snooze set earlier is still running. On an unread failed
run, Mark done and Snooze also mark the chat read, and the row leaves Needs you
the moment the person acts (it reads unread again, with an error toast, if the
read fails); a paired host that can't mark it read offers Pin alone there. In
search, a Done or snoozed match shows a quiet "Done" or a short "Until 6 PM" /
"Until Mon 9 AM" / "Until Nov 16" status (a 24-hour clock keeps its minutes,
"Until 18:00"), short enough to keep the workspace beside it on a narrow sidebar (its
accessible name still reads "Snoozed until" with the full time), and its menu
offers **Mark not done** or **Unsnooze** in place of Mark done and Snooze. A host that can't take writes shows the items disabled rather
than hiding them. Pinned chats get their own **Pinned** group between Needs you
and Updates, and a pinned chat that needs the person still sits in Needs you.
An action moves its row at once and then shows one Undo toast for five seconds;
actions of the same kind inside that window merge into it ("3 chats marked
done") instead of stacking toasts. The toast's action (Undo, Open, Retry) is
the shared small filled squircle button, not Sonner's inverted pill. A failed
write puts the row back with one error toast in the host's own words, and an Undo that finds the chat
changed elsewhere leaves it alone and says so in the toast.

## Layers and Escape

Everything open over the page sits on one stack in `renderer/lib/layer-stack.ts`.
The Radix overlays in `renderer/components/ui.tsx` (Dialog, AlertDialog,
DropdownMenu, ContextMenu, Select, Popover), the command palette and onboarding
join it while open and keep handling their own Escape.

- A custom surface that Escape closes calls `useLayer(open, kind, { onEscape })`
  instead of adding its own document or window keydown listener. `onEscape` runs
  only for an unhandled, non-composing Escape while nothing covers the layer,
  and calls `preventDefault()` when it acted. Kinds: `sheet` for an overlay
  over the page (the compact sidebar), `panel` for a docked surface (Quick View
  and tools, the Bot panel). Layers stack in tiers whatever order they opened
  in: panels, then sheets, then dialogs, menus and popovers. Within a tier the
  newer layer is on top, except that panels never cover each other, so focus
  decides which panel closes. A layer nested in another that opens in the same
  render joins first (React runs layout effects child first) and sits below its
  parent; open nested layers one after the other.
- To ask whether a dialog, menu or popover is open, use `hasOpenLayer(...)` or a
  handle's `isTop()`. Never search the DOM for `[data-state="open"]` overlays.
- Escape handlers use `renderer/lib/dismiss-key.ts`. `isDismissKey(event)` is an
  Escape that nothing nearer the focus handled and that does not end an input
  method's composition; use it for listeners that compete for Escape.
  `isEscapeKey(event)` drops only the composition check, for a field's own
  `onKeyDown` that must act even though the Radix layer around it already
  handled the key (Radix listens on the document in the capture phase).
- An Escape that ends a composition keeps a Dialog, AlertDialog, Popover or the
  command palette open; wrap new Radix `onEscapeKeyDown` handlers in
  `keepOpenWhileComposing` from `ui.tsx`. A DropdownMenu, ContextMenu or Select
  that holds a text field must pass its `onEscapeKeyDown` through
  `keepOpenWhileComposing` too; their shared content components do not.

## Focus return

Put focus back after a close with `returnFocus(candidates, options)` from
`renderer/lib/focus-return.ts`, never a bare `element.focus()`. The element to
return to can be gone by then (a deleted row, a menu item, a toggle the layout
hid). Each candidate (an element or a function that finds one) gets a turn in
order; one that is disconnected, `[hidden]`, under `display: none` or `inert`,
or disabled is skipped, and one counts only if focus really landed on it. After
the candidates come the message box's focus-region entry (`region`, or `null`
for none) and `[data-app-focus-root]`, but only while focus is lost: on the
page, or still inside the `closing` surface. Focus the app already moved
elsewhere stays there. Candidates under `aria-hidden="true"` are skipped too.

- Dialog and AlertDialog already do this on close: their `returnFocus` prop
  first, then whatever had focus when they opened, then the fallbacks.
- Tooltips share one provider at the root: 300 ms before the first opens, then
  a 400 ms window in which the next opens at once. Set no per-tooltip delay.
- `InfoHint` is a clickable popover rather than a `Tooltip`, so it keeps its own
  timing instead of using `TooltipProvider`: 250 ms of pointer rest to open and a
  300 ms grace to close, long enough for the pointer to cross its 6 px offset into
  the hint text. Its pinned open state ignores pointer leave.
- A tooltip does not open when `returnFocus` puts focus back on its trigger;
  Radix Tooltip would otherwise open on any focus, programmatic or not.
- Use the shared `Tooltip` instead of a native `title` so keyboard and screen
  reader users get the hint. A natively `disabled` button cannot open or focus
  its tooltip, so keep its information in its `aria-label` or a static
  `aria-describedby`. Control tooltips that carry an explanation or advice need
  a persistent description in the DOM, not only the portaled tooltip content.

## Search and highlight

Pickers and palettes match with `renderer/lib/text-match.ts`, not cmdk's filter
(pass `shouldFilter={false}` and render the ranked rows in order).

- `matchItem(title, keywords, query)` ignores case and accents and ranks a
  match at the start above one at a word start, above one anywhere, then word
  initials ("gp" finds Git push), then letters in order. `rankMatches` keeps
  input order for equal scores, and an empty query shows everything in order.
- Only the title a row shows is highlighted. Put other searchable text, like a
  provider name or a folder path, in `keywords`: it matches but is never
  marked. Never put dates or timestamps in keywords; a day number would match
  everything from that month.
- Render the title with `<MatchText text ranges />`: the matched part is a
  `<mark>` in the `text-match` color (`--text-match`), with no fill or border.
- Announce the count in a polite live region about 500 ms after typing pauses,
  silent for an empty query (`useDebouncedAnnouncement`, `resultCountMessage`).
- Keep the active row visible with `revealInList` from
  `renderer/lib/reveal-in-list.ts`, never `scrollIntoView`, which can scroll
  the page or the dialog around the list.

### Long lists

cmdk registers every mounted item and walks them all on each arrow key, so a
list that can reach hundreds of rows (the model picker's List, the palette's
chats) renders one page and a **Show N more** row, through
`renderer/lib/list-limit.ts`.

- Rank everything, then cap what renders: `limitRows(sections, limit, keep)`
  keeps sections (Pinned, Recent, the rest) in order, and `keep` holds a later
  row in its place (the model picker keeps the current and the highlighted
  model, so cmdk can select it and Enter chooses it). `useListLimit(page,
resetKey)` goes back to one page whenever the query, mode or opening
  changes, including back to an earlier key.
- Show more is an ordinary option, so arrows, Enter and a click reach it and a
  screen reader counts it. Its name is `showMoreLabel(...).label` ("Show 50
  more, 950 not shown"). Pressing it selects the first row it revealed, in
  its place, and keeps the list open. Keep it mounted, hidden and disabled,
  after the last page (`grown`), or cmdk jumps to the first row.
- The live count names every match, not just the rendered page.
- An option holds no focusable control (axe `nested-interactive`). A row's
  secondary actions are `aria-hidden` mouse targets with a `title`, and the
  keyboard gets a shortcut on the highlighted row, named in its description
  and `aria-keyshortcuts` (the model list: ⇧⌘P pins).

## Composer banner stack

Banners, status cards, and approval prompts docked above a composer render inside
one priority-ordered stack (`aiden_ui::components::banner_stack::BannerStack` /
`ComposerBanner`) with three fixed groups from top to bottom:

1. **Environment** (top): missing workspace folder, spending limits, host offline/recovery notices.
2. **Status** (middle): todo panel, goal bar, subagent pill, btw card, worktree status, design consents, expiry/countdown, remote warnings.
3. **Attention** (bottom, closest to the composer): active approval cards and blocking questions.

In `Attached` layout, consecutive `ComposerBanner` items join edge-to-edge along a
`1px` separator while distinct blocks separate by `8px`; `Detached` layout renders
standalone rounded cards with `8px` spacing (Quick Chat). The stack shrinks cleanly
inside short viewports so tall approval cards keep their header and actions in view.

## Accessibility gate

`tests/e2e/accessibility.spec.ts` opens Aiden's core surfaces (the chat window and composer, the composer's model popover with its Agent Slider and model list, the command palette, a confirm dialog, Settings) and runs axe with the WCAG 2.x A and AA tags through `auditAccessibility` in `tests/e2e/axe-gate.ts`. Each surface also gets one small `toMatchAriaSnapshot`. To add a surface, open it in a new `test.step`, call `auditAccessibility(page, { surface, include })` with its root selector, and snapshot only its stable structure: roles, names and states, with no model lists, dates or platform shortcut text. Fix violations in the component. When a fix is out of scope, add an `AXE_EXCLUSIONS` entry keyed by surface, rule id and target selector, with a reason. An entry that stops matching fails the gate until it is deleted, so the list only shrinks.

## Component sink

`npm run dev:sink` starts the renderer dev server on port 4144 and opens
`component-sink.html`. While `npm run dev` is running, the same page is at
`http://127.0.0.1:4143/component-sink.html`. It is a plain browser page with no
preload, so only the shared primitives work there, not anything that calls IPC.
It shows every shared primitive from `ui.tsx`, `ui-primitives.tsx`,
`ui-info-hint.tsx`, `composer-banner.tsx`, `composer-banner-stack.tsx`, and
`settings/settings-page.tsx` in its states: button
variants at rest, disabled and loading; inputs empty, filled, disabled and
invalid; switches, checkboxes, radios and sliders; badges, status fills and
composer banners;
tooltips, menus, popovers and dialogs behind trigger buttons; and Settings
groups, rows and folds. The toolbar picks a theme preset and Light or Dark and
applies them with `applyAppearanceConfig`, as the app does, then puts the
app's cached appearance back.

The page exists only in development. `vite.config.ts` does not list it as a
build input, and nothing in the app links to it, so the packaged renderer
contains none of it. `renderer/component-sink/component-sink.test.tsx` fails
when one of those six modules exports a component that no case's `data-sink`
names. Add a case for a new primitive, or a reason in the test's `NOT_IN_SINK`.

## Reordering

A list people can reorder uses `renderer/lib/reorder-draft.ts` (Quick View's
cards, the design side panel's Layers).

- Keyboard: each item has a grip button (`Move <name>`). Space or Enter picks
  the item up, ArrowUp and ArrowDown (Left and Right in a horizontal list,
  swapped right to left) and Home and End move it in a draft, and Space or
  Enter drops it. Escape, or focus leaving the grip, puts it back where it was.
  `useReorderDraft` keeps the order in the draft and calls `onCommit` once per
  drop that changed it, so one drop is one save and one undo step. Lay the list
  out with `arrangeByDraft` while an item is held. Focus stays on the moved
  item's grip.
- Every step is announced through one `ReorderAnnouncer` (an assertive live
  region) rendered outside the keyed items: "Picked up X, position 2 of 7.",
  "X, position 3 of 7.", "Dropped X at position 3 of 7.", "Moved X back to
  position 2 of 7."
- Pointer: `usePointerReorder` starts a drag only after 3px of travel, marks
  the landing spot in the list (no browser drag ghost), scrolls the list within
  48px of its edges (up to 18px a frame), cancels on Escape and commits once on
  release. Quick View keeps its own grip drag, which slides the other cards.
- A documented shortcut that already moves an item at once (Layers' `⌥↑` and
  `⌥↓`) stays as an alias.

## Resize handles

A divider that resizes one panel along one axis uses `useResizeHandle` from
`renderer/lib/use-resize-handle.ts` and spreads its props on the
`role="separator"` element, adding only `aria-label` and the line's classes.
The sidebar, the workbench panels (Environment and Bot), the design chat
column and the terminal drawer use it. The panel keeps its own size state,
bounds and saving: `onResize` gets the size while a pointer drags and
`onCommit` the settled one, both clamped to `min` and `max`.

- `orientation` is the divider's own: `vertical` between columns (a width),
  `horizontal` between rows (a height). `panel` says whether the sized panel
  is before the divider (`start`) or after it (`end`); arrows and drags then
  move the divider the way they point, and right-to-left text flips the
  horizontal direction.
- A press resizes only after it moves 3px along the divider's axis, so a click
  never does. A press with Shift, Alt, Control or Meta, a button other than the
  primary one, or a second pointer is ignored. The pointer is captured, and the
  page keeps the resize cursor while the drag lasts. A mouse press never
  focuses the divider, so Enter after a drag still reaches the message box
  instead of collapsing the panel; `Tab` still focuses it.
- Arrows step 16px, Shift with an arrow 40px, Home and End jump to `min` and
  `max`. Alt, Control and Meta with a key are left to the system. Enter calls
  `onToggleCollapse` when the panel can collapse; that callback puts focus
  somewhere visible, since the divider hides with the panel.
- Draw the focused line with `focus-visible:before:bg-focus-ring`, the neutral
  focus token, thickened to 2px. That line is the divider's focus mark: the
  hook marks the element `data-resize-divider`, which turns the global ring
  off, because a ring around a full-length divider is always cut off at its
  panel's edges.
- A divider on a panel's edge straddles it, about half its width over the
  neighbour (the workbench panels' 8px target is 4px over the chat), so it still takes a press where the panel's content can't
  give one up, such as the Environment browser's native page, which sits above
  the whole window. The panel must not clip its own divider: the workbench
  panels clip an inner column instead, and a floating panel's line stops where
  its rounded corners begin.
- Window-drag areas (`drag-region`) take a press ahead of anything on top of
  them: Electron applies drag and no-drag areas in document order, last one
  wins, whatever the stacking order. A divider that crosses one, such as the
  workbench panels' tab strip, needs a `no-drag` box after that area in
  document order. The workbench panels add an empty `aria-hidden` one, without
  pointer events, while the panel is open and uncovered, so the divider keeps
  its place first in Tab order.
- Two-dimensional handles (the floating browser's edges and corners, the
  browser viewport's) and the device mini player's edges are not dividers and
  keep their own code.

## Mentions

The composer's `@` picker (`renderer/lib/composer-mentions.ts`,
`renderer/components/composer-mention-picker.tsx`) names files and folders of
the chat's workspace. It is offered only in a local workspace chat with folder
access, and reads the Files panel's bounded index (`workspaces:files`) only
once a mention starts.

- `@` opens it at the start of the text, after whitespace, or after an opening
  bracket or quote, never mid-word (an email address stays text). The query is
  path characters up to the caret; a space or a new line ends it. The
  full-width `＠` counts.
- The textarea keeps focus and owns the listbox through `aria-controls` and
  `aria-activedescendant`. ↑/↓ move, Enter or Tab picks, and composing keys
  (`isComposingKey`) never move or pick. Escape closes it through the layer
  stack (`useLayer("popover")`) and the text stays; typing on in that token
  keeps it closed until the `@` is deleted or the box is focused again.
- Rows rank with `rankMatches` (the name is the title and is marked with
  `MatchText`, the path is a keyword) and scroll with `revealInList`.
- A pick takes the typed `@query` out of the text and becomes a chip above it,
  like attachments, so the chip is one unit: the caret can't enter it, its X
  button removes it, and Backspace at the very start of the text removes the
  last chip whole. Chips use the soft accent fill, with no border.
- Send writes the chips first, in order, as `@path` (`@path/` for a folder,
  `@"path"` when it has whitespace or a quote), then the typed text. A failed
  send gives the chips back as chips (as `@path` text the `@` would reopen the
  picker), while the reload-recovery copy keeps them as `@path`. Pasted
  `@path` text is sent as is.
- No picker while the text is an argument slash command (`/btw`, `/visualize`),
  whose prompt is sent without the chips. While the files load, Enter waits
  instead of sending the half-typed `@query`. A folder also matches as `dir/`.

## Message history

Pressing `↑` in an empty composer (`renderer/lib/composer-history.ts`,
`renderer/components/composer-history-popover.tsx`) opens a borderless floating
popover above the composer listing past user-authored prompts oldest-to-newest
(newest at the bottom, nearest the input) with a compact **Previous reply**
preview below an inset separator.

- The textarea keeps focus and owns the listbox through `aria-controls` and
  `aria-activedescendant`. `↑` live-fills the composer and steps older; `↓`
  steps newer and restores the empty box past the latest entry. `↩` or clicking
  a row keeps the prompt in the box without immediately sending. `⌥↩` (`Alt+Enter`
  off macOS) opens **Edit in fork** on an eligible settled turn.
- Escape closes through the layer stack (`useLayer("popover")`) and restores
  the empty box without stopping an active reply. Typing, moving the caret,
  pasting, or blurring detaches history while keeping the recalled text;
  opening an approval or dialog dismisses back to the saved draft.
- Options hold no nested focusable controls, scroll with `revealInList`,
  prevent blur on pointer interaction, and exclude system notices
  (`message.notice`) and lead-chat injections (`fromLeadChat`).

## Collections

A list of rows people move through (the sidebar's chats, the Bot list) is one
keyboard collection built from `renderer/lib/roving-rows.ts`. Rows stay
buttons with their `•••` button beside them, so their menus and names keep
working; mark them up instead of changing roles: `data-roving-item` on the
row's button, `data-roving-row` on the wrapper that holds its other buttons,
`data-roving-group` on a folder.

- `useRovingRows(ref)` makes the list one `Tab` stop with ↑ ↓ Home End, → ←
  for folders (swapped under `dir="rtl"`), and a 500 ms typeahead on the
  visible text (parts marked `aria-hidden`, like shortcut hints, are skipped).
  Typeahead starts only once the person moves through the list by keyboard
  (the arrows, or Tab and F6 by the app's input modality); focus that script
  moves to a row keeps the last way the person arrived. It sets
  `data-typeahead="on"`, which only type-to-focus reads (`isTypeaheadTarget`),
  so letters stay in the list while approval keys and focus still work. After
  a click, typing still goes to the message box.
- Focus recovery is built in (`renderer/lib/focus-recovery.ts`): when the
  focused row leaves the page, focus goes to the next row, else the previous,
  else the list's Tab stop, else the list itself (focusable only until it
  loses focus), never the page. A dialog that deletes a row returns
  focus to that row (its `returnFocus`) so recovery can move on from it.
- Multi-select is `useRowSelection(ref, { enabled, platform })` from
  `renderer/lib/use-row-selection.ts`, on rows that carry `data-select-id`:
  ⌘-click (Ctrl-click off macOS) toggles, Shift-click and ⇧↑ ⇧↓ select a range
  with the anchor-plus-base rule in `renderer/lib/range-selection.ts`, Escape
  (`isDismissKey`) clears. A plain click and ↩ keep opening the row. Selected
  rows use the list-selection fill and the description "Selected".
- With two or more selected, show a compact bar under the list
  (`SelectionBar` in `renderer/components/sidebar/selection-bar.tsx`) with the
  count and only actions that already exist per row and are safe to repeat,
  each looping over the existing per-row call with `runInOrder` from
  `renderer/lib/bulk-delete.ts`, skipping a row its single action would refuse.
  A failure stops the run, says how many went ("Deleted 2 of 5; …") and leaves
  the rest selected. A destructive action asks once in an `AlertDialog` that
  names the count and lists the rows.
- Every listener sits on the list element itself, none on a row, the
  document or the window, and plain
  arrow keys move DOM focus without re-rendering rows.

## Enforced rules

`npm run check:aiden-rules` (`scripts/check-aiden-rules.mjs`) encodes the
scriptable design rules and prints `file:line rule message` for each hit; run it
for the current list. That includes `no-local-bounded-body`, which blocks raw
`.getReader()` calls in production `main/` TypeScript files outside
`main/shared/bounded-body.ts` so buffered HTTP responses share one
`readBoundedBody`/`readBoundedText`/`cancelResponseBody` implementation
(streaming pass-through and disk-download readers stay explicitly allowlisted
with ratcheting `max` budgets).

Known gaps: the checker does not see focus styles on `focus-within` wrappers,
CSS `:focus` outlines, a `className` passed in through a variable, or a
focus shadow ring that does not name the accent (`focus:shadow-[…]` with a
literal color). It also
misses source-grep tests that use `indexOf` or `split` instead of `match` or
`includes`, an OpenRouter base URL that is joined with a catalog path in
another file, and a default session reached dynamically (unpackaged builds
replace its setters with throwing stubs after the dispatchers claim them).
`no-decorative-status-border`, `no-stacked-focus-ring` and `no-raw-color-literal`
skip design mode (`renderer/design/`), which its owners migrate separately; the
other rules still check it. For renderer hooks and effects,
`no-render-ref-write` flags `.current` mutations during render (component/hook
bodies, `useMemo` callbacks, and React class `render()` methods—use
`useStableCallback` from `renderer/lib/use-stable-callback.ts` for handlers or
sync non-callable refs in `useInsertionEffect`/`useLayoutEffect`),
`no-unreasoned-state-sync` flags synchronous top-level calls inside
`useEffect`/`useLayoutEffect` to `useState`/`useReducer` setters or `set[A-Z]*`
setters destructured from custom/context hooks (opaque prop callbacks are out of
scope), and `no-hookless-use-function` flags `use[A-Z]*` helpers that call no
React hooks. Pair these with ESLint's `react-hooks/rules-of-hooks` (`"error"`)
and `react-hooks/exhaustive-deps` (`"warn"`, advisory in `npm run lint`).

An exception needs a reason. For one line, put
`// check-aiden-rules: allow <rule> <why>` (or `/* … */` in CSS) on that line or
the line above (for `no-unreasoned-state-sync`, name the external system being
synchronized on or above the effect or setter line). For a file, add
`{"rule", "file", "reason"}` to `scripts/aiden-rules-allowlist.json`, with
`"max": N` when the file may keep at most N hits. Per-file `"max"` budgets are
upper bounds: exceeding `max` fails CI, while dropping below `max` (including
via cleanups or inline allowances) passes and prints a tightening notice so
unrelated PRs do not break `main`; whole-file entries without `max` still fail
when unused. There is no `--update`.

## Verification & UI Skills

Follow [`DESIGN.md`](../DESIGN.md) and the specialized repo skills under `.agents/skills/`:

- **Theme & UI authoring:** `graphical-ui`, `graphical-audit`, `graphical-convert`
- **Motion & performance:** `animate`, `review-animations`, `remove-animations`, `animation-performance`
- **Resilience & governance:** `break-ui` (adversarial stress-testing across worst-case strings, narrow `@container` panes, `18px` font size, and Monochrome Dark), `learn-taste` (turning design corrections into durable rules)

Check shared and custom actions in onboarding, the chat toolbar and composer,
queued-message dialogs, Settings, and compact windows. Exercise hover, keyboard
focus, disabled states, light and dark themes (including Monochrome Dark),
Reduce Motion, `12px`–`18px` UI font sizes, narrow container layouts, and
overflow menus. The interactive [element specimen](chatgpt-ui-element-specimen.html)
and `npm run dev:sink` demonstrate the same geometry. Extend the button
appearance contract and Electron interaction tests when these rules change.
