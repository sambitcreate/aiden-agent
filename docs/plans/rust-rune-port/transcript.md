# Rust/Rune port spec: chat transcript and composer

> Revised 2026-12-05 by the plan review. Where this spec and the master plan disagree, the master plan wins; see its section 13 (Review dispositions).

Area owner: planner-transcript. Status: spec, not started. Sibling specs: `docs/plans/rust-rune-port/{shell,design,agent,storage,providers,settings,remote}.md`.

This spec covers everything the person sees and touches between the chat toolbar and the bottom of the
window: the transcript (user bubbles, assistant replies, streamed Markdown, reasoning, activity feed,
callouts, inline media, generative UI, rich links), the composer and everything that docks in its place
(approval cards, ask-user-question), the floating row above it (tasks chip), and the composer's footer
controls (attach, approvals chip, context meter, thinking control, model popover, mic, send/stop/queue).
Chat shell, sidebar, toolbar, Find, settings, Live, subagent panels and the provider runtime are other
specs; this one names the seams to them.

All line numbers below are against the worktree at branch `claude/aiden-rust-rune-port-9800d4`
(`bdb4b26c6`). "Rune" means the git dependency pinned at rev `15041b21d7f9728c9c9284be4871d6c0924f11b9`
(local checkout `~/.cargo/git/checkouts/rune-c9b805e9ed8a3730/0d2cad2`). Every Rune API named here was
read in that checkout.

---

## 1. Inventory

### 1.1 Transcript surfaces (renderer)

| Surface | Source | Notes |
| --- | --- | --- |
| Transcript column | `renderer/components/message-list.tsx:872-1399` (`MessageList`) | Settled rows + one live row keyed so a finished reply settles in place (`liveKeyRef`, `handedOffKeysRef`, lines 1124-1170). Rows past the newest 32 use `content-visibility:auto` (`deferOffscreenLayout`, line 1260; `.transcript-settled-contained`, `styles.css:1184`). |
| Settled row | `message-list.tsx:572-722` (`SettledMessageRow`, memoized) | Assistant / notice / user branches, fork context menu wrapper, app panels, provider failure callout. |
| Assistant response layout | `message-list.tsx:270-512` (`AssistantResponse`) | Two layouts: activity-first (no timeline rows) and chronological rows from `assistantPresentationRows`. Inline images, HTML visuals, native UI visuals and image-generation placeholders slot after their producing tool row. |
| Presentation rows | `renderer/lib/assistant-message-presentation.ts:45-271` | Pure: text / activity / reasoning / questionnaire / extraction / recording rows from UTF-16 `contentOffset`s. `clampLiveTimelineToContent` (106-135). |
| User bubble | `renderer/components/message-bubble.tsx:96-141, 220-372` | Right-aligned, `max-w-[80%]`, `rounded-dialog bg-control px-4 py-2.5`; skill chip, grabbed-element chips, attachments, body, "By voice", "From “lead”", edit-in-fork button. Long prompts fold (6 lines, chevron). Hover copy top-right. |
| Prompt fold | `renderer/lib/user-message-fold.ts`, `styles.css:990-1008` | `USER_MESSAGE_FOLD_LINES = 6`, `MIN_HIDDEN_LINES = 2`, first-paint guess 320 chars; fold mask `linear-gradient(black calc(100% - 1.5lh), transparent)`; Find selection opens it; collapse restores bubble top. |
| Assistant prose | `message-bubble.tsx:143-176` | First render while streaming keeps the `StreamingMarkdownReveal` tree after settle; otherwise `Markdown`. |
| Streaming reveal | `renderer/components/streaming-markdown-reveal.tsx`, `renderer/lib/streaming-reveal.ts` (660 lines) | Release gate: whole blocks at most every `STREAMING_REVEAL_RELEASE_MS = 300`, a boundaryless tail after `STREAMING_REVEAL_MAX_WAIT_MS = 1000`, fade `STREAMING_REVEAL_FADE_MS = 450`, handoff `STREAMING_REVEAL_HANDOFF_MS = 200`. Reduced motion keeps cadence, shows all released text. |
| Markdown | `renderer/components/markdown.tsx` | react-markdown + remark-gfm + remark-math/rehype-katex (lazy, only when content contains `$`), rich-link marking (max 50 per message), open-fence marking, local `file:` hrefs kept. Restricted variant for render_ui (no remote images, https links ask owner). |
| Code block | `renderer/components/code-block.tsx` | `rounded-card bg-well`, header (mono mini uppercase language or "text", Preview toggle for closed `svg` fences, Copy code), hljs highlight, 38 lazily loaded grammars (`renderer/lib/syntax-highlight.ts`), unlabeled fences stay plain, open fences plain. SVG preview on white paper, "Couldn't draw this SVG." |
| Math | `renderer/lib/markdown-math.ts` | `$` pre-check, KaTeX 0.18.2 lazy load, streaming-cached rehype. |
| Rich links | `renderer/components/rich-link.tsx`, `renderer/lib/rich-link.ts` | Offline URL classification (GitHub, GitLab, Drive, SharePoint, Box, Notion, Slack, Teams, Outlook): inline provider icon + label, hover card with resource icon/provider/resource kind/URL. No fetch. |
| External Markdown images | `renderer/components/transcript-image.tsx`, `main/handlers/transcript-images.ts`, `main/services/transcript-image-fetch.ts` | Never auto-load: placeholder "alt (host)" + "Load image" button; click fetches via main with validation; "This image could not be loaded." / "...decoded." |
| Reasoning disclosure | `renderer/components/reasoning-block.tsx`, `renderer/lib/reasoning-disclosure.ts` | One 36 px row (`h-9`), label "Thinking" (shimmer) / "Thought for Ns", live line rolls in, chevron; never auto-opens; body folds on grid rows; 320 ms close fallback; sticky header. |
| Activity feed | `renderer/components/activity-feed.tsx`, `renderer/lib/agent-steps.ts` | Running: 3-row ticker (24 px rows, top row masked). Settled: one deterministic summary sentence ("Explored 8 files, 4 searches, ran 1 command") as `<details>`; trail rows; "N issues"; "Success not verified" claim-check callout; `+adds −dels` line changes; produced-file pill. Work-details mode/collapse-timing preferences. |
| Agent activity line | `message-list.tsx:1401-1469`, `renderer/lib/agent-activity.ts` | Status line under the transcript: Preparing… / Model loading… / Thinking / Responding… / tool label / Visualizing / Waiting on you / Stopping… / usage-limit wait (Retry now) / retrying. 120 ms presentation delay for transient phase changes. Reserves 24 px (28 px limited). |
| Activity marks | `renderer/components/aiden-activity-mark.tsx`, `renderer/shared/activity-marks.ts`, `docs/activity-marks.md` | 11 vector marks (tri-step, quad-shuffle, compose, scan-grid, glance, bounce, helix-*), shared with iOS/Android. |
| Message actions + turn footer | `renderer/components/message-actions.tsx`, `turn-footer.tsx`, `copy-button.tsx`, `renderer/shared/assistant-turn-stats.ts:155-185` | Copy message / Fork / Read aloud appear on reply hover/focus; row laid out but `invisible` while streaming; footer "12s · model · 3.2k in · 410 out". |
| Callouts | `message-list.tsx:724-830, 1380-1395` | "Not sent: blocked by a hook.", "This reply was interrupted" + Resume, provider failure (title/description/action/Switch model), "Generation failed". |
| Questionnaire recap | `renderer/components/ask-user-question-recap.tsx` | Right-aligned Q/A, "No answer"/"Dismissed"/"Skipped". |
| Web extract recap, browser recording card | `web-extract-recap.tsx`, `browser-recording-card.tsx` | Display-only recaps of completed steps. |
| Message attachments | `renderer/components/message-attachments.tsx` | Image thumbnails, file chips, preview dialog with Copy/Save/Expand, "Image copied". |
| Image generation placeholder | `renderer/components/image-generation-placeholder.tsx`, `renderer/lib/image-generation-slots.ts` | "Lens" scan placeholder per running generate_image step, reveal on arrival. |
| Generative UI (native) | `renderer/components/aiden-ui/*`, `renderer/shared/aiden-ui/*` (3366 lines) | render_ui catalog of 40+ components (Stack, Card, Table, Chart, BarList, Heatmap, Tabs, Switch, TextInput, ...), parse/compile/validate/evaluate/expression, state saved 800 ms debounced (`message-list.tsx:833-862`). |
| Generative UI (HTML) | `renderer/components/html-artifact-frame.tsx` (665 lines), `renderer/shared/generative-ui*.ts` | Sandboxed iframe artifacts with theme bridge, guest prompts, wide/column layout, popover expand. |
| Subagent chips | `subagent-chips.tsx` | Cards for subagent launches in the reply (subagents spec owns internals). |
| Jump to bottom + follow | `renderer/components/ui.tsx:1152-1705` (`ScrollArea`), `renderer/lib/scroll-follow.ts` | Intent latch reducer, wheel-momentum ignore window, scrollbar hold, pinnedTop displacement, jump button thresholds. |
| Sticky section headers | `styles.css:1149-1205`, `renderer/lib/sticky-section.ts`, `disclosure-collapse-boundary.tsx` | Reasoning/activity headers stick under the toolbar with an opaque surface copy; collapse restores the section into view. |

### 1.2 Composer and docked surfaces

| Surface | Source | Notes |
| --- | --- | --- |
| Composer | `renderer/components/composer.tsx` (4219 lines) | Outer column `aiden-dock-inset chat-content-column pb-4 pt-3 sm:pb-5` (3151); shell `composer-shell relative z-10 -mt-1 bg-popover p-2.5 shadow-composer` (3336), 40 px squircle radius, focus-within tint (`styles.css:668-735`); drop overlay "Drop to attach"; skill chip; mention chips; grabbed/design chips; attachment chips (3446-3474); textarea `max-h-48` rows 1 (3588); status lines; footer row (3668). |
| Keyboard handling | `composer.tsx:2829-3046` | Backspace-at-start removes last chip; mention ↑/↓/Enter/Tab; slash Esc/↑/↓/PgUp/PgDn/Home/End/Enter/Tab; history ↑/↓/Enter/⌥Enter/caret detach; ↑ on empty opens history; Esc stops generation from empty draft (`escapeStopsGeneration`); Enter sends, Shift+Enter newline, ⌘/Ctrl+Enter while busy sends in the other busy mode. |
| Placeholder | `renderer/lib/composer-placeholder.ts` | 10 stable new-chat prompts hashed by chatId ("Let’s build…"), "Follow up", "Tell Aiden what to do instead", "Choose a chat model to start", "Waiting for the response…", "Can’t send yet", "One moment…". |
| Drafts | `renderer/lib/composer-draft-store.ts` | Per-chat text/grabbed elements persisted, write delay 400 ms, submission mark/settle, restore unsent, undelivered guidance merge. |
| History | `renderer/lib/composer-history.ts`, `composer-history-popover.tsx` | Sent prompts paired with reply previews; browse/live-fill; fork from turn. |
| Slash palette | `composer-slash-palette.tsx`, `renderer/lib/slash-command-core.ts`, `renderer/shared/slash-commands.ts`, `renderer/lib/slash-command-actions.ts` | `SLASH_COMMANDS` catalog (new, model, settings, hotkeys, name, copy, fork, clone, export, compact, ...), skills catalog, ranking, limits (`SLASH_LIMITS`), 150 ms in / 100 ms out animation. |
| Mentions | `composer-mention-picker.tsx`, `renderer/lib/composer-mentions.ts` | `@file` picker over workspace files. |
| Attachments | `renderer/lib/composer-attach.ts`, `composer-attachment-operation.ts`, `renderer/shared/attachment-contract.ts` | Max 20 per message, 16 MiB inline, 8 MiB per image, canonical raster MIME list, paste image, drag and drop, vision gating. |
| Approvals chip | `composer.tsx:3046-3100, 3700-3888` | "Use Settings (mode)" / modes / "Chat only"; radio menu with arrow keys. |
| Context meter | `renderer/components/context-meter.tsx`, `context-tiles.tsx`, `renderer/shared/context-pressure.ts` | Pips + percent; popover with 10×10 tile grid, rows (conversation / system + tools / recent work / reserved / model context), phase copy; 80% "approaching". |
| Thinking control | `renderer/components/thinking-control.tsx` | Vertical radio stack expanding on hover/focus (Off/Low/Med/High/XHigh/Max, "Hide"), `h-8 w-18`, arrow/Home/End. Provider variants via `renderer/shared/{anthropic,codex,google,provider}-thinking.ts`. |
| Model popover | `renderer/components/agent-model-popover.tsx` (590), `model-list-panel.tsx` (606), `renderer/lib/model-picker-data.ts`, `agent-slider-view.ts` | Agent Slider stops on top, "Other models…" searchable sub-view, "Customize slider…", hover details card. |
| Reasoning visibility | `reasoning-visibility-control.tsx` | Local-model show/hide toggle. |
| Busy send | `busy-send-button.tsx`, `renderer/lib/composer-submission.ts` | Queue/Steer pill with hold-to-choose menu. |
| Queued messages | `queued-messages.tsx`, `renderer/lib/chat-message-queue.ts` | Reorder, edit, delete, steer, pause/resume, compaction hold. |
| Approval card dock | `renderer/components/chat-approval-card.tsx`, `approval-card-parts.tsx`, `approval-code-well.tsx`, `renderer/lib/approval-shortcuts.ts`, `renderer/shared/approval-card-model.ts`, `tool-approval-preview.ts` | Takes the composer's shape above it; icon tile, headline + "1 of N", command (words ⇄ command flip, Copy command, tags), file diff, summary well, meta copy, notes, suggestion, Deny / Allow once / ▾ remember scopes; ⌘↩ allow, ⌘⌫ deny only while draft is empty. Specialized bodies: schedule, classifier, subagent write/MCP/shell/run grant, hook proposal, form fill, computer-use access. |
| Ask-user-question dock | `renderer/components/ask-user-question-composer.tsx`, `ask-user-question-expiry-notice.tsx`, `renderer/shared/ask-user-question.ts` | Replaces the composer: question tabs, options with Recommended badge, 1–5 keys, custom answer, Next/Submit, Skip (Esc), ⌘↵, key hints footnote. Limits: 4 questions, 2–5 options. |
| Floating row: tasks chip | `renderer/components/todo-panel.tsx`, `renderer/shared/todo.ts` | Pill `min-h-9 rounded-pill bg-popover/95 shadow-popover backdrop-blur-xl`, "N/M" + current task, hover card list, "Tasks unavailable" state. |
| Context bar | `composer-context-bar.tsx`, `use-composer-context-chips.ts` | Workspace chip, git branch, PR chip, started chats, follow-through chips; collapses when messages exist. |
| Review comments and quotes (v0.75.0) | `renderer/lib/review-comment-context.ts`, `text-quote.ts`, `renderer/components/quote-chip.tsx` | Chips sent with the next message: quotes, words, design sentences, review section. Rust: `aiden_composer_core::{review_comments, text_quotes}`, `aiden_desktop::composer::chips`. |
| Voice, Live, browser grab, design comments, side questions (btw), goal, worktree send | `composer.tsx` + `composer-dictation`, `composer-live-button`, `grabbed-element-chip`, `btw-card`, `goal-bar` | Composer-hosted features owned by other areas. |

### 1.3 Backend capabilities this area consumes

| Capability | TS source | Rust owner |
| --- | --- | --- |
| Generation stream channels `chat:delta`, `chat:reasoning-delta`, `chat:status`, `chat:context-pressure`, `chat:done`, `chat:error`, `chat:timeline`, `chat:artifact`, `chat:subagents`, `chat:subagent-transcript`, `chat:tool`, `chat:approval`, `chat:questionnaire`, `chat:todo` | `renderer/lib/generation-stream.ts:125-139`, `renderer/lib/ipc.ts:2630-2668` (`StreamCallbacks`) | agent-runtime spec (`aiden-runtime`); this area consumes them through a `TranscriptHost` trait. |
| `ChatMessage`, `Attachment`, `GenerationTimeline` (v1/v2/v3), `AgentStep` | `renderer/shared/ipc-chat-schedule-contracts.ts:40-104`, `renderer/shared/generation-timeline.ts` | storage/agent-runtime spec (`aiden-protocol`); serde shapes must round-trip existing `chats/*.json`. |
| Start / cancel / admit run input (steer) / queue | `ipc.ts:2604-2627` | agent-runtime |
| Approval decide (allow/deny/scope), questionnaire respond | `chat-pane.tsx` `decideApproval`, `answerQuestionnaire` | agent-runtime |
| Transcript image fetch (consented, validated) | `main/services/transcript-image-fetch.ts`, `main/handlers/transcript-images.ts` | this spec (`aiden-transcript-core::images` + host call) |
| UI-visual state save | `message-list.tsx:844-862` (`chatsApi.saveUiVisualState`) | storage |
| Attachment bytes (`aiden-attachment:` URLs), image save/copy | `renderer/lib/stored-attachments.ts` | storage |
| Context pressure projection | `renderer/shared/context-pressure.ts`, `context-pressure-feed.ts` | agent-runtime emits; this spec formats |

---

## 2. Exact UX contract

Tokens come from `renderer/styles.css` and `renderer/shared/appearance.ts`; the design spec
(planner-design, `aiden-theme`) owns the token crate. This section lists the values this area binds to
and must not restate as literals in Rust code: Rust code reads them from `aiden-theme`.

### 2.1 Column and spacing

- Chat column: `--chat-content-max-width: 52rem` (832 px), `--aiden-dock-gutter: 6rem`, `--chat-column-gutter-min: 1rem`; inline padding `clamp(1rem, 50% - 26rem + 6rem, 6rem)` (`styles.css:2607-2640`). Full-width mode uses the same clamp with no cap. Design mode: 16 px gutters, no max width.
- Transcript stack: `flex-col gap-5 py-6` (20 px gaps, 24 px top/bottom) (`message-list.tsx:1361`); compact (helper chat) `gap-4 px-4 py-4`.
- Row internal gap `gap-3` (12 px) (`message-list.tsx:661`); assistant prose stack `gap-2`.
- User bubble: max 80% of column, radius `--radius-dialog` 16 px, fill `--surface-control`, padding 16×10 px, body `text-regular` (14/20 at default UI font size). Copy button: `absolute right-1.5 top-1.5`, popover fill 95% + `shadow-popover`, opacity 0 → 1 on bubble hover/focus-within. Fold chevron `size-6` button, icon 14 px, rotates 180° over `--motion-duration`.
- Markdown prose (`markdown.tsx:48-63`): font `ui-font-size + 1px` (15 px), line-height 1.56; paragraphs `my-3`, max 72ch; h1 1.22em / h2 1.12em / h3 1em semibold with top 24/20/16 px and bottom 8/8/6 px; lists `pl-6`, items `my-1.5`; links `--accent-text` underlined offset 2; blockquote 2 px left rule `--border-separator`, `pl-3.5`, secondary text; tables block, `overflow-x:auto`, cells `py-1 px-2`, header bottom border separator, cell border separator/50; hr separator `my-3`; display math `my-3 py-1` scrolling horizontally; `overflow-wrap: anywhere` except KaTeX.
- Inline code: `rounded-md bg-well px-1.5 py-0.5 font-mono 0.9em`.
- Code block: `my-2 rounded-card bg-well`, header `px-3 py-1` with bottom border separator/60, language label mono `text-mini` uppercase tracking-wide tertiary; body `p-3 leading-relaxed`, code font `--code-font-size` 12 px (`.code-font-sized`), `text-small`, horizontal scroll. Header actions opacity 0 until block hover or focus-visible.
- Reasoning row: `h-9` header, `px-3`, gap 10 px, `rounded-card bg-well text-small`; body `px-3.5 pb-3 leading-relaxed`, `white-space: pre-wrap`.
- Activity feed: header `-mx-1.5 px-1.5 py-0.5 rounded-control`, ticker rows `h-6` `text-mini`, trail rows `min-h-5 py-px`; claim check `mt-1.5 rounded-control bg-status-warning-surface px-2.5 py-2`.
- Agent activity slot: `h-6` (limited: `h-7`), mark 20 px, gap 8 px, `text-small` secondary.
- Composer: shell padding 10 px, radius `--radius-composer` 40 px continuous corners, fill `--surface-popover`, shadow `--elevation-composer` (light `0 2px 8px rgb(0 0 0 / .12)`, dark `.45`, `styles.css:449,542`); focus-within fill `color-mix(popover 98%, text-primary)`; background transition 150 ms ease-out. Textarea `px-1.5`, one row min, max 192 px. Footer row `mt-1.5 gap-x-1.5`; buttons `size="small"` = 28 px (`ui.tsx:111`). Attachment chips `min-h-10 rounded-control bg-control`, thumbnail 28 px, name max 10rem, remove target 40 px.
- Composer responsive container queries (`styles.css:1371-1445`): ≤560 px hide permission label; ≤520 px workspace chip max 9rem and slash detail hidden; ≤420 px model and reasoning labels hidden (icons stay), footer reflows.
- Approval card: same shell (`composer-shell ... p-4 shadow-composer`), wells radius `40 - 16 = 24` px, icon tile radius 14 px; icon tile hidden at window height ≤560 px; actions `mt-3.5 gap-2`, buttons `size="large"`.
- Ask-user-question: `aiden-dock-inset chat-content-column pb-4 pt-3 sm:pb-5` wrapper, `ask-user-question-shell` animation.
- Tasks chip: `min-h-9 rounded-pill bg-popover/95 px-3.5 text-small shadow-popover backdrop-blur-xl`, max `min(100%, 38rem)`.
- Scroll-to-bottom button: `size="medium"` (32 px) filled, `bg-popover/95 shadow-popover`, centered on the chat column, `bottom = footerHeight + 12 + offset` (`ui.tsx:1650-1671`), label "Scroll to bottom".

### 2.2 Motion

Tokens (`styles.css:329-338`): `--motion-duration 200ms`, `--motion-fast-duration 120ms`,
`--motion-exit-duration 120ms`, `--motion-easing cubic-bezier(0.16,1,0.3,1)`, `--motion-large-duration 360ms`,
`--motion-large-easing cubic-bezier(0.22,1,0.36,1)`, `--motion-decelerate-easing cubic-bezier(0,0,0.2,1)`,
`--motion-popup-scale 0.96`. Reduce Motion zeroes all durations (`styles.css:615-618`).

| Motion | Spec |
| --- | --- |
| Streamed block fade | each newly mounted top-level block, `li`, `tr`: opacity 0 → 1 over `--motion-fast-duration` decelerate (`styles.css:1932-1942`). No translate. |
| Shimmer | text gradient secondary → primary → secondary, background 240% wide, `1.8s ease-in-out infinite`, keyframe positions 140% → −40% held 0-12% and 88-100% (`styles.css:1706-1716, 1902-1920`); paused offscreen and when the window is hidden. Used by "Thinking", running activity summary, live ticker rows, compacting context meter. |
| Agent event in / out | in: opacity 0 + translateY(3px) → 1/0 over 200 ms standard; out: → opacity 0, translateY(−2px) over 120 ms decelerate (`styles.css:1728-1750, 2006-2018`). |
| Ticker row in | `aiden-app-update-banner-in 150ms` per row; `activity-feed-row` arrivals 120 ms ease-out. Top row mask `linear-gradient(transparent 0%, black 45%)` when 3 rows (`styles.css:1993`). |
| Reasoning surface in | opacity + `clip-path inset(0 0 8px 0)` → full over 200 ms (`styles.css:1717-1726`); live line `translateY(4px)` + opacity over 200 ms; body grid-rows 0fr ↔ 1fr + opacity 200 ms; close fallback 320 ms. |
| Prompt fold | height transition 200 ms standard; reveal-after-find timer 260 ms. |
| Slash palette | in `translateY(4px) scale(.96)` → none 150 ms decelerate; out → `translateY(3px) scale(.985)` 100 ms. |
| Popovers / dialogs | `aiden-popover-in` 200 ms, out 100 ms; dialog in 200 ms, out 120 ms. |
| Approval card | flip `perspective(640px) rotateX(-60deg)` → none 200 ms decelerate; "Go to approval" arrival tint 1200 ms. |
| Activity presentation delay | 120 ms for non-urgent phase changes (`agent-activity.ts:38-46`). |
| Jump button | shows after 150 ms beyond 80 px idle / 160 px streaming, hides immediately (`scroll-follow.ts:74-80`). |

### 2.3 Copy strings (must match byte-for-byte)

Transcript: "Generation failed", "This reply was interrupted", "Aiden saved an approval request before it
closed.", "Check whether the action ran before trying it again.", "Aiden closed before it finished. Resume to
pick up where it stopped.", "Resume", "Switch model", "Not sent: blocked by a hook.", "Show full message",
"Show less", "Copy message", "Copy code", "Copy", "Copied", "Copied to clipboard.", "Preview", "Show code",
"Couldn't draw this SVG.", "SVG preview", "External image", "Load image", "Loading image…", "This image could
not be loaded.", "This image could not be decoded.", "Thinking", "Thought briefly", "Thought for Ns",
"Thought for Nm Ns", "Model reasoning", "Success not verified", "A required action or check did not
complete. Review the issues above before relying on this response.", "1 issue"/"N issues", "Scroll to
bottom", "Retry now", "Response details: …".

Activity verbs: the full `VERBS` and `ACTION_VERBS` tables (`renderer/lib/agent-steps.ts:26-74`),
"Preparing {label}", "{label} needs approval", "{label} failed", "{label} denied", "{label} stopped",
"{label} cancelled", and `summarizeActivity` grammar (lines 243-300: "Exploring/Explored", "editing/edited N
files", "running/ran N commands", "N web searches", "N web pages", "N Computer Use actions", "compacting/
compacted context", "N tool calls", "skipped N commands|file changes|actions", "Working", "No activity",
"Waiting for approval"). Agent activity labels: "Stopping…", "Waiting on you", "Visualizing", "Preparing…",
"Model loading…", "Responding…", "Thinking" (`agent-activity.ts:98-138`).

Composer: placeholders (`composer-placeholder.ts:1-31`), "Drop to attach", "Attach files or images",
"Choosing or loading attachments", "Remove {name}", "Send message", "Queue message", "Stop generating",
"Stop generating (⌘., or Esc from an empty message)" title pattern, "Start voice input", "Stop recording",
"Loading model…", "Compacting chat…", "Messages you send now wait until it finishes.", "The prompt cache
expired, so the next message resends ~Nk tokens.", "Compact first?", "Dismiss compaction suggestion",
"Sending…", "Couldn't send this message.", approvals chip labels ("Use Settings (mode)", "Chat only", mode
labels, "The agent can't read or change this folder."), drag hint sr text.

Context meter (`context-meter.tsx:50-62, 108-150`): "Aiden will compact context before the next request.",
"Compacting context…", "Approaching the limit. Aiden compacts before a request would cross it.",
"Context compacted." (since v0.75.0 for as long as the chat goes on from a summary, after every warning, and
with "For a new task, start a new chat so Aiden starts clean instead of from a summary." behind it and behind
"Approaching the limit."), "Context healthy. No compaction needed before the next request.", "Context usage, N percent",
"Projected context for the next request", "1% per tile", "~X of Y usable", row terms, "View context details".

Thinking control: "Off", "Low", "Med", "High", "XHigh", "Max", "Hide", "{Provider} thinking level",
"Thinking: {level} effort", "Thinking: hide model thoughts".

Approvals: "Approval needed", "{requester} needs approval", "1 of N", "Deny", "Allow once", "Sending…", "More
ways to allow", "Show the command", "Show what it will do", "What it will do", "Command", "Copy command",
"Empty file", "No visible change", "Aiden cannot safely authorize this action from this view. …", review
footers (`chat-approval-card.tsx:630-645`), "This action needs workspace permission. …", "Allow it on {host}.",
shortcut hints "⌘↩"/"⌘⌫" (macOS) and "Ctrl+Enter"/"Ctrl+Backspace".

Ask-user-question: "Questions", "Has an answer", "Close questionnaire", "Recommended", "Type your own answer",
"Custom answer for {question}", "Next", "Submit", "Skip", "Sending…", hints "1–N choose|toggle", "↵ next|submit",
"⌘ ↵", "esc skip"; recap "Your answers", "No answer", "Dismissed", "Skipped".

Tasks: "Task progress: X of Y completed.", "In progress: …", "All tasks complete.", "Tasks unavailable", "Task
tracking unavailable", "Tracked tasks", status text "Completed." / "In progress." / "Pending, blocked by task
N." / "Pending.".

Rust keeps all of these in one `strings.rs` per crate (`pub const`), with the TS line cited in a doc comment,
so a copy change is one grep in each tree.

### 2.4 Keyboard and focus

| Where | Keys | Behaviour |
| --- | --- | --- |
| Composer | Enter / Shift+Enter | send / newline; IME composition never sends. |
| Composer | ⌘/Ctrl+Enter while generating | send in the other busy mode (queue ⇄ steer). |
| Composer | Esc from an empty draft while generating | stop (not on key repeat, not while history open). |
| Composer | ↑ in an empty box (not repeat, no layer open, no chips) | open sent-message history; ↑/↓ live-fill; Enter commits; ⌥Enter forks from that turn; ←/→/Home/End/PgUp/PgDn detach. |
| Composer | Backspace at caret 0 | removes last mention, then last grabbed element, then last review comment, then last quote (v0.75.0). |
| Slash palette | ↑/↓, PgUp/PgDn, Home/End, Enter, Tab (`slashTabAcceptsSelection`), Esc | `aria-activedescendant` on the textarea. |
| Mention picker | ↑/↓ wrap, Enter/Tab pick, Enter waits while files load. |  |
| Approval card | ⌘↩ allow once, ⌘⌫ deny (Ctrl off macOS) only while every `[data-message-draft]` is empty and no overlay is open (`approval-shortcuts.ts`). Card section focusable (`tabIndex=-1`); Go to approval focuses it, never a button. |  |
| Ask-user-question | 1–5 choose/toggle, ⌘↵ next/submit, Esc skip, ←/→/Home/End across question tabs, Enter/Esc inside custom field. Focus lands on the preselected row. Acts as the composer focus region (F6). |  |
| Thinking control | ←/→/↑/↓ wrap, Home/End; roving tabindex. |  |
| Transcript scroll | ↑/PgUp/Home and Shift+Space break follow; nested horizontal scrollers do not. |  |
| Type-to-focus | printable keys anywhere outside text entry jump into the composer (`composer-type-focus.ts`). |  |

Focus rings: non-text focus is the shared ring (design spec); text entry adds no accent ring
(`text-entry-focus-contract.test.ts`), the composer tints its field instead.

### 2.5 States

- Empty chat: new-chat headline + placeholder from the stable hash list; no transcript rows.
- Loading chat: placeholder "One moment…" (readiness ends with "…").
- No provider: readiness message + "Connect a provider" action (`composer.tsx:3655-3660`).
- Streaming: live row keyed to the prompt, actions row laid out but invisible, activity line reserved.
- Stream complete: last release, 200 ms handoff, settled row replaces live row with the same key (no remount).
- Error mid-stream: "Generation failed" callout (red) under the activity slot; partial text kept.
- Provider failure (persisted): callout with action button and "Switch model".
- Interrupted reply (app quit mid-run): callout + Resume.
- Approval pending: card replaces nothing; it sits in the footer stack above the composer, activity line reads "Waiting on you".
- Question pending: ask-user-question replaces the composer.
- Reduce Motion: all durations 0, reveal shows everything released at cadence, shimmer static.

---

## 3. Rust/Rune design

### 3.1 Crates

All under `rust/crates/`, workspace lints, `edition = 2024`. Headless crates carry
`#![forbid(unsafe_code)]` and depend on no Rune crate, so their tests run without a GPU.

| Crate | Rune | Purpose |
| --- | --- | --- |
| `aiden-transcript-core` | no | Pure transcript logic: presentation rows, agent steps/activity copy, activity phase resolution, streaming reveal parser + gate, follow reducer, prompt fold rule, reasoning disclosure, work-details rules, turn footer stats, claim check, rich-link classification, SVG fence detection, UTF-16 ↔ UTF-8 offset maps, transcript-image URL policy and fetch validation (fetch itself through a host trait). |
| `aiden-composer-core` | no | Composer state machines: draft store (persist via storage trait), history, slash palette session state (catalog, parsing and ranking come from `aiden-slash`, agent spec), mentions trigger, placeholder, submission gating, busy send mode, type-to-focus decision, dismiss-key and approval-shortcut mapping, attachment contract and intake, message queue, ask-user-question model + response building, approval card view adapters over `aiden-approvals` (card model strings and previews are owned by the agent spec), todo view model, context-pressure formatting and phase, thinking-level tables per provider, model picker data, Agent Slider view. |
| `aiden-genui-core` | no | render_ui catalog/parse/compile/validate/evaluate/expression/fallback-text (port of `renderer/shared/aiden-ui/*`), generative-UI bridge message parsing and theme snapshot. Shared later by the server for Remote fallback text. |
| `aiden-markdown` | yes | Aiden's Markdown on `rune_kit::Markdown`: `MarkdownStyle` built from `aiden-theme` matching `MARKDOWN_CLASSNAME`, `code_frame` for the CodeBlock header (label, Preview, Copy), `highlight` hook backed by an hljs-compatible highlighter, math policy (inline/`$$` only, no `latex`/`math` fence rendering), rich-link `link_style` + `link_favicon` + `on_link_hover` hover card, `images` hook for the click-to-load TranscriptImage placeholder, restricted mode. |
| `aiden-transcript-view` | yes | Rune views: `MessageList`, settled/live rows, user bubble with fold and hover copy, assistant response layouts, reasoning block, activity feed, agent activity slot (marks from `aiden-ui::activity_mark`, design spec), callouts, message actions + turn footer, copy button, attachments + preview, questionnaire recap, web extract recap, jump-to-bottom, follow wiring, sticky headers. |
| `aiden-composer-view` | yes | Rune views: composer shell, editor, chips, drop overlay, status lines, footer controls (attach, approvals chip, context meter, thinking control, model popover, mic slot, send/stop/busy), slash palette, mention picker, history popover, queued messages, floating row + tasks chip, approval card dock, ask-user-question dock. |
| `aiden-genui-view` | yes (later) | Rune renderer for the render_ui catalog; HTML artifacts through the browser-pane surface the shell spec provides. |
| `aiden-rune-test` | yes (dev) | Interaction test support for Rune view crates: headless `rune::Runtime` builder with Aiden theme + fonts, accesskit-tree queries (`by_role`, `by_name`, `by_label`), key/type/paste/wheel/drop helpers, fake clock. Golden PNGs go through the design spec's `aiden-sink` stories and parity harness (`design.md` 3.9), not a second pipeline. |

Dependencies on sibling specs' crates: `aiden-theme` and `aiden-ui` (tokens, fonts, Button, Callout,
popover/menu/tooltip, activity marks, focus ring; `design.md`), `aiden-sink` (golden stories; `design.md`),
`aiden-agent-core` / `aiden-chat-orchestration` (stream events, start/cancel/admit/decide; `agent.md`),
`aiden-approvals` (card model, previews, scopes; `agent.md`), `aiden-slash` (catalog, parse, rank;
`agent.md`), `aiden-chats` (stored `ChatMessage`/attachments; `storage.md`). The wire types
`ChatMessage`, `Attachment` and `GenerationTimeline` must live in exactly one crate both agent and storage
use; this spec calls that crate `aiden-protocol` until the master plan names it (open question 4).

### 3.2 Host traits (the seam to the app)

Modelled on opencode-rune's `session-view::traits` split (`crates/session-view/src/traits.rs`), so view
crates never touch the runtime directly and tests drive them with fakes:

```rust
pub trait TranscriptSource {           // read-only
    fn messages(&self, chat: &ChatId) -> &[ChatMessage];
    fn live(&self, chat: &ChatId) -> Option<&LiveReply>;      // streaming text, reasoning, timeline, artifacts
    fn agent_activity(&self, chat: &ChatId) -> Option<&AgentActivity>;
    fn pending_approvals(&self, chat: &ChatId) -> &[ApprovalPrompt];
    fn questionnaire(&self, chat: &ChatId) -> Option<&AskUserQuestionPromptV1>;
    fn todo(&self, chat: &ChatId) -> Option<&TodoSnapshotViewV1>;
    fn context_pressure(&self, chat: &ChatId) -> Option<&ContextMeterPressure>;
}
pub trait TranscriptClock { fn now_ms(&self) -> f64; fn reduce_motion(&self) -> bool; }
pub trait TranscriptActions {
    fn open_link(&mut self, href: &str, tx: &mut Tx);
    fn copy_text(&mut self, text: &str, tx: &mut Tx);
    fn load_transcript_image(&mut self, src: &str) -> RequestId;
    fn resume_interrupted(&mut self, chat: &ChatId);
    fn provider_failure_action(&mut self, chat: &ChatId, action: ProviderFailureAction);
    fn fork(&mut self, chat: &ChatId, message: &MessageId, position: ForkPosition);
}
pub trait ComposerHost: TranscriptSource + TranscriptClock {
    fn send(&mut self, chat: &ChatId, draft: SubmittedDraft) -> Result<(), SendError>;
    fn queue(&mut self, chat: &ChatId, draft: SubmittedDraft);
    fn stop(&mut self, chat: &ChatId);
    fn decide_approval(&mut self, approval: &ApprovalId, decision: Decision, scope: Option<ToolApprovalScope>);
    fn answer_question(&mut self, response: AskUserQuestionResponseV1);
    fn select_model(&mut self, provider: &str, model: &str, level: Option<GenerationThinkingLevel>);
    fn set_thinking(&mut self, level: GenerationThinkingLevel);
    fn pick_files(&mut self, tx: &mut Tx);            // rune file_dialog
    fn drafts(&mut self) -> &mut dyn DraftStore;      // aiden-composer-core
}
```

Per-window view state lives in one struct, as opencode-rune's `ViewState` (`session-view/src/lib.rs:62-75`):
`TranscriptViewState { follow: FollowState, reveal: HashMap<RowKey, RevealGate>, disclosures, folds,
copied, media, row_keys: RowKeyLedger, math: rune_kit::math::Client }` and
`ComposerViewState { edit: rune::TextEdit, attachments, chips, history, slash, mentions, busy_mode, ... }`.

### 3.3 Key types and state machines (headless)

- `presentation::rows(content, timeline, reasoning) -> Option<Vec<Row>>` and `live_rows` with
  `clamp_live_timeline`; `Row` enum mirrors the TS union. Offsets in `AgentStep` stay UTF-16 (wire
  compatibility); `Utf16Index::new(&str)` maps them to byte ranges once per content revision, so slicing
  never panics on a non-boundary.
- `steps::{activity_line, activity_line_text, summarize_activity, issue_count, reasoning_label,
  format_thinking_duration, is_stopped_by_user}` with the `VERBS` table as a `phf`/`match`.
- `activity::{resolve_agent_activity, presentation_delay, live_visibility, resolve_visible}`.
- `reveal::{RevealParser, RevealGate, advance(gate, input, now) -> (gate, next_at)}`: direct port of
  `advanceStreamingRevealGate` and the boundary scanner (incremental `scan` carried across calls). The
  view schedules `next_at` with Rune's waker (`Tx` timer) instead of `setTimeout`.
- `follow::{FollowState, FollowEvent, reduce, needs_snap, offer_jump}`: exact port of `followReducer`
  (`scroll-follow.ts:146-232`), all constants kept.
- `fold::{may_fold(content), folds(content_height, line_height)}`, `reasoning::{Phase, reduce,
  latest_line}`.
- `turn_stats::footer_items`, `claim_check`, `rich_link::{describe, tokenize_web_links}`,
  `svg_fence::preview_source`.
- Composer: `history::{ComposerHistoryState, open, step_up, step_down, select, dismiss, detach}`,
  `slash::{derive_session, rank, move_selection, page_selection, consume_token,
  parse_submitted}`, `draft::DraftStore` (400 ms debounced write through `aiden-storage`),
  `queue::ChatMessageQueue` (state machine; IO through host), `placeholder::composer_placeholder`
  (same 31-hash), `submission::{allowed, effective_busy_mode}`, `type_focus::decide`,
  `keys::{escape_stops_generation, approval_shortcut_for_key}`, `attach::{remaining_slots,
  remaining_bytes, admit}`.

### 3.4 Mapping to Rune primitives (all verified in the pinned checkout)

| Need | Rune API | Notes |
| --- | --- | --- |
| Transcript scroller that sticks to the bottom | `El::scroll(ScrollSpec::stick_bottom())` (`rune/src/el/scroll.rs:375-396`) | Rune pins while at the bottom; Aiden's latch is stricter (only user intent breaks it). Wrap: feed `FollowEvent`s from `El::on_scroll_offset` (`layout_watch.rs:287`, `ScrollPos { offset, max, viewport, source }`; `ScrollSource::Direct` vs `Momentum` distinguishes intent from coasting) and `on_at_bottom` / `on_far_from_bottom` (`scroll.rs:86-110`); snap with `Tx::scroll_to_bottom` / `scroll_to_bottom_instant` (`tx/scroll.rs:85-89`). |
| Virtualized long transcripts | `El::virtualize(estimated_row_height)` + `virtual_rows_append_only` + `virtual_overscan` (`el/virtual_rows.rs`) | Replaces `content-visibility:auto` for rows older than the newest 32. opencode-rune uses `virtualize(80.0)` (`session-view/src/timeline/mod.rs:513`). |
| Sticky reasoning/activity headers | `El::sticky_top(inset)` (`el/sticky.rs:46`) | inset = toolbar height (`--scroll-area-sticky-top`). Opaque surface copy painted on the header. |
| Hold an element during disclosure | `Tx::keep_on_screen(key)` (`tx/scroll.rs:195`) | Replaces `useStickySectionCollapse` restore. |
| Streamed Markdown | `rune_kit::Markdown::new(src).streaming(true).block_keys(..)` (`rune-kit/src/markdown.rs`, `markdown/stream.rs`) | Rune already holds unclosed emphasis/links/table rows and keys blocks `b{index}` so appends never remount. The Aiden gate still decides how much source to pass (block cadence); `reveal(word_fade)` is not used: Aiden fades whole blocks, so new block keys get a 120 ms opacity transition instead. |
| Code block chrome | `Markdown::code_frame(|el, &CodeFrame| ...)`, `.highlight(|lang, code| Vec<Highlight>)` | Frame adds the header row and Preview/Copy; highlighter maps hljs scopes to `--syntax-*` tokens. rune-kit's default `syntax` feature (rune-highlights, about 80 languages) covers all of Aiden's hljs grammars except `ini`, which uses a `Highlighter` fallback; kinds map to the six `--syntax-*` tokens (section 6). |
| Math | `rune-kit` `math` feature (`rune-kit/src/math/mod.rs`) | Typeset in a sandbox off the window's thread; failure shows the source. The kit also reads `\(…\)`, `\[…\]` and ```` ```latex ```` as math; `aiden_markdown::math` keeps those text and code, as in Electron: only `$` starts a formula, and a ```` ```math ```` fence is one only in a message that has a `$`. |
| Links / rich links | `Markdown::on_link_tx`, `link_style(|url| Option<(Span, LinkPaint)>)`, `link_favicon`, `link_icons`, `on_link_hover` (`markdown/links.rs`, `markdown/link_icon.rs`) | Rich-link provider glyph rendered via `link_favicon` from bundled provider SVG rasters (no network). Hover card through `rune_kit` `hover_card` overlay. |
| External images | `Markdown::images(|src| Option<Image>)`, `image_frame` (`markdown/image.rs:41-49`) | Returns the placeholder frame until the person presses Load image. |
| Text shimmer | No Rune primitive; mirror opencode-rune `session-view/src/working.rs` (clip-window sweep loops the renderer runs itself, keyed to run start) | Rune's own test `runtime/tests/shimmer.rs` shows the technique. |
| Squircle composer | `El::continuous_corners()` (`el/visuals.rs:34`) + `.radius(40)` | Matches `corner-shape: squircle`. |
| Shadows | `El::shadow(y, blur, color)` (`el/visuals.rs:139`) | `--elevation-composer` 0/2/8. |
| Masks and fades | `El::clip_fade_linear(l,t,r,b)` (`visuals.rs:691`), `clip_soft` | Ticker top mask, prompt fold 1.5-line fade. |
| Editor | `rune::text_input(&TextEdit, style)` with `.placeholder`, `.on_input_key`, `.on_input_paste`, `.on_input_change`, `.on_submit`, `.animate_edit_layout`, `.max_h` (`el/input.rs:78, 315, 400`; `el/text.rs:833`); or `rune_kit::TextArea::auto_grow(1, n).max_height(192.0)` (`controls/text_input/area.rs:154-161`) | Keys arrive as `rune_edit::KeyEvent { key: Key, mods }` (`rune-edit/src/keys.rs:116-248`). IME is handled inside the editor. |
| File drop | `El::on_drop_files`, `accepts_files`, `on_drop_hover` (`el/drop.rs:61-91`) | "Drop to attach" overlay on hover. |
| Paste images | `on_input_paste(|s, &ClipboardContent, tx| bool)` | |
| File picker | `rune::file_dialog` | |
| Popovers, menus, hover cards, dialogs, toasts | `rune_kit::overlays::{popover, menu, popup_menu, hover_card, dialog, combobox, toast}` | Model popover, approvals menu, remember-scope dropdown, context meter popover, tasks hover card, preview dialog. |
| Focus | `El::focusable`, `focus_group`, `focus_ring`, `focus_return`, `Tx::focus`, `Tx::focus_when_shown` (`el/focus.rs`, `el/tx.rs:727-777`) | Roving tabindex for thinking control and question options via `focus_group` + `focus_selected`. |
| Accessibility | accesskit tree (`Runtime::accessibility_tree`, `runtime/api.rs:787`) | Labels/roles mirror the TS `aria-*`; live regions for status lines. |
| Animation | `rune-motion` springs/transitions, `El::transition` | Durations/easings from `aiden-theme` motion tokens, zeroed under reduced motion (`Runtime::system_reduced_motion`). |

### 3.5 Reuse from opencode-rune (MIT, copy with attribution, do not depend)

opencode-rune's crates are bound to `opencode_kit::model::Transcript` and `rune-theme-opencode`, so we copy
and adapt patterns rather than link them:

- `crates/session-view/src/traits.rs`: the four-trait host split (section 3.2).
- `crates/session-view/src/follow.rs` + `timeline/mod.rs:451-600`: how to combine `stick_bottom`,
  `on_at_bottom`, `on_far_from_bottom`, `keep_on_screen` and virtualization. Aiden's reducer replaces their
  three-state `Follow` enum.
- `crates/session-view/src/working.rs`: shimmer sweep implementation and per-run phase keying.
- `crates/session-view/src/disclosure.rs`: keyed disclosure state with a `Shutting` phase (maps onto
  Aiden's `ReasoningDisclosurePhase` closed/open/closing).
- `crates/session-view/src/fold.rs`: long-prompt fold layout (whole text laid out and clipped, so copy and
  select-all still work). Aiden's numbers differ (6 visible, fold when ≥8).
- `crates/session-view/src/composer/mod.rs` and `composer/attachments.rs`: editor wiring (`on_input_key`,
  `on_input_paste`, `animate_edit_layout`), attachment chips, image paste.
- `crates/session-view/src/dock/permission.rs`, `dock/question/*`: composer-morph docks (approval and
  question replace the composer's face); Aiden's cards are different but the morph mechanics carry over.
- `features/composer-input` (slash, history popover), `features/mentions`, `features/inbox` (queue strip),
  `features/timeline-extras` (todo pill, permission/question reply machines): structure only.
- `crates/session-view/src/style.rs:204` Markdown construction and `images/markdown.rs` inline image hooks.
- `crates/rune-parts`: not reused; Aiden's render_ui catalog is a JSON component tree, not an outline grammar.

Not adopted: opencode-rune's "no automated tests" policy (this port ports tests 1:1), its knobs panel
(`rune-knobs`) for production values (Aiden values are fixed tokens).

---

## 4. Test mapping

### 4.1 How tests port

- **U (unit)**: pure TS logic → `#[test]` in the headless crate's `tests/` or `mod tests`, same test names
  (snake_case), same fixtures. Runs on any CI host, no GPU.
- **C (component)**: Testing Library / react-dom tests → Rune headless tests in the view crate using
  `aiden-rune-test`: build `rune::Runtime::new(state, view, (w, h), Env)` (as `runtime/tests/shimmer.rs:79`),
  drive `key`/`pointer_down`/`paste`/`wheel`/`drop_files`, query the accesskit tree by role and name,
  advance a fake clock with `rt.frame(dt)`. Assertions mirror the TS ones (text present, aria state,
  callback called, element identity kept = Rune key unchanged).
- **G (golden)**: visual parity: render the same fixture offscreen (`Gpu::headless`, `render::Offscreen`,
  `write_png`) and compare to a React reference PNG captured by headless Playwright Chromium from the
  `renderer/visual-snapshot` harness. Tolerance per surface; text uses `rune::text::pixel_compare`.
- **S (source-contract)**: TS tests that read `styles.css`/source text (`readFileSync`) → rewritten as
  behaviour or token assertions against `aiden-theme` values (AGENTS.md prefers behaviour).
- **E (end-to-end)**: Playwright Electron specs → `aiden-desktop` integration tests with a scripted fake
  provider, offscreen window, never on the host display.
- **M (main)**: main-process tests → `#[test]`/`#[tokio::test]` in the Rust crate that owns the service.

### 4.2 Files (118 unit/component + 5 e2e in this area; 1089 TS test cases in the 116 renderer files)

v0.1 column: **1** = port in v0.1, later milestone otherwise (M2/M3/M4, section 5).

| TS test file | Cases | Kind | Rust target | v0.1 |
| --- | --- | --- | --- | --- |
| renderer/lib/agent-steps.test.ts | 31 | U | transcript-core `steps` | 1 |
| renderer/lib/agent-activity.test.ts | 12 | U | transcript-core `activity` | 1 |
| renderer/lib/scroll-follow.test.ts | 20 | U | transcript-core `follow` | 1 |
| renderer/lib/streaming-reveal.test.ts | 22 | U | transcript-core `reveal` | 1 |
| renderer/lib/streaming-motion-contract.test.ts | 4 | S | transcript-view (behaviour) | 1 |
| renderer/lib/user-message-fold.test.ts | 5 | U | transcript-core `fold` | 1 |
| renderer/lib/reasoning-disclosure.test.ts | 5 | U | transcript-core `reasoning` | 1 |
| renderer/lib/work-details.test.ts | 2 | U | transcript-core | 1 |
| renderer/lib/sticky-section.test.ts | 1 | U | transcript-view | 1 |
| renderer/lib/rich-link.test.ts | 9 | U | transcript-core `rich_link` | 1 |
| renderer/lib/syntax-highlight.test.ts | 5 | U | aiden-markdown highlighter | 1 |
| renderer/lib/svg-fence-preview.test.ts | 8 | U | transcript-core `svg_fence` | M2 |
| renderer/lib/generation-stream.test.ts | 11 | U | transcript-core live reply fold (stream buffer/replay) | 1 |
| renderer/lib/composer-history.test.ts | 6 | U | composer-core `history` | 1 |
| renderer/lib/composer-draft-store.test.ts | 9 | U | composer-core `draft` | 1 |
| renderer/lib/composer-placeholder.test.ts | 8 | U | composer-core `placeholder` | 1 |
| renderer/lib/composer-submission.test.ts | 1 | U | composer-core `submission` | 1 |
| renderer/lib/composer-type-focus.test.ts | 11 | U | composer-core `type_focus` | 1 |
| renderer/lib/composer-attach.test.ts | 2 | U | composer-core `attach` | 1 |
| renderer/lib/composer-attachment-operation.test.ts | 7 | U | composer-core `attach` | 1 |
| renderer/lib/dismiss-key.test.ts | 4 | U | composer-core `keys` | 1 |
| renderer/lib/approval-shortcuts.test.ts | 2 | U | composer-core `keys` | 1 |
| renderer/lib/chat-message-queue.test.ts | 44 | U | composer-core `queue` | 1 |
| renderer/lib/model-picker-data.test.ts | 29 | U | composer-core `models` | 1 |
| renderer/lib/model-display.test.ts | 3 | U | composer-core `models` | 1 |
| renderer/lib/model-details.test.ts | 3 | U | composer-core `models` | M2 |
| renderer/lib/agent-slider-view.test.ts | 5 | U | composer-core `slider` | 1 |
| renderer/lib/agent-slider-editor.test.ts | 9 | U | composer-core `agent_slider_editor` | v0.2 |
| renderer/lib/turn-thinking-level.test.ts | 3 | U | composer-core `thinking` | 1 |
| renderer/lib/context-pressure-feed.test.ts | 12 | U | composer-core `context` | 1 |
| renderer/lib/composer-context-chips.test.ts | 3 | U | composer-core `context_bar` | M2 |
| renderer/lib/composer-mentions.test.ts | 7 | U | composer-core `mentions` | M2 |
| renderer/lib/slash-command-core.test.ts | 18 | U | `aiden-slash` (agent spec owns) | M2 |
| renderer/lib/slash-command-actions.test.ts | 10 | U | composer-core `slash` | M2 |
| renderer/lib/slash-command-performance.test.ts | 2 | U (bench) | composer-core `slash` (criterion-style timing test) | M2 |
| renderer/lib/chat-copy-view.test.ts | 6 | U | composer-core (fork/clone copy) | M2 |
| renderer/lib/html-artifact-transcript.test.ts | 6 | U | transcript-core `visuals` | M3 |
| renderer/lib/ui-visual-transcript.test.ts | 3 | U | transcript-core `visuals` | M3 |
| renderer/lib/stored-attachments.test.tsx | 3 | U | transcript-core / storage | 1 |
| renderer/lib/text-entry-focus-contract.test.ts | 3 | S | composer-view (behaviour) | 1 |
| renderer/shared/context-pressure.test.ts | 9 | U | composer-core `context` | 1 |
| renderer/shared/assistant-turn-stats.test.ts | 6 | U | transcript-core `turn_stats` | 1 |
| renderer/shared/ask-user-question.test.ts | 10 | U | composer-core `question` | 1 |
| renderer/shared/approval-card-model.test.ts | 13 | U | `aiden-approvals` (agent spec owns) | 1 |
| renderer/shared/tool-approval-preview.test.ts | 6 | U | `aiden-approvals` (agent spec owns) | 1 |
| renderer/shared/todo.test.ts | 5 | U | composer-core `todo` | 1 |
| renderer/shared/attachment-contract.test.ts | 2 | U | composer-core `attach` | 1 |
| renderer/shared/chat-message-contract.test.ts | 1 | U | aiden-protocol | 1 |
| renderer/shared/claim-check.test.ts | 9 | U | transcript-core `claim_check` | 1 |
| renderer/shared/agent-slider.test.ts | 11 | U | composer-core `slider` | 1 |
| renderer/shared/anthropic-thinking.test.ts | 4 | U | composer-core `thinking` | 1 |
| renderer/shared/codex-thinking.test.ts | 4 | U | composer-core `thinking` | 1 |
| renderer/shared/google-thinking.test.ts | 5 | U | composer-core `thinking` | 1 |
| renderer/shared/provider-thinking.test.ts | 2 | U | composer-core `thinking` | 1 |
| renderer/shared/follow-through.test.ts | 10 | U | composer-core `context_bar` | M3 |
| renderer/shared/web-extract.test.ts | 4 | U | transcript-core | M2 |
| renderer/shared/chat-copy-contract.test.ts | 6 | U | aiden-protocol | M2 |
| renderer/shared/slash-commands.test.ts | 7 | U | `aiden-slash` (agent spec owns) | M2 |
| renderer/shared/generative-ui.test.ts | 6 | U | genui-core | M3 |
| renderer/shared/generative-ui-bridge.test.ts | 4 | U | genui-core | M4 |
| renderer/shared/generative-ui-theme.test.ts | 4 | U | genui-core | M4 |
| renderer/shared/aiden-ui/compile.test.ts | 29 | U | genui-core | M3 |
| renderer/shared/aiden-ui/evaluate.test.ts | 6 | U | genui-core | M3 |
| renderer/shared/aiden-ui/parse.test.ts | 10 | U | genui-core | M3 |
| renderer/shared/aiden-ui/validate.test.ts | 13 | U | genui-core | M3 |
| renderer/shared/aiden-ui/visual.test.ts | 6 | U | genui-core | M3 |
| renderer/components/message-bubble.test.tsx | 38 | C+G | transcript-view | 1 |
| renderer/components/message-list-settle.test.tsx | 26 | C | transcript-view (row keys stable across handoff) | 1 |
| renderer/components/scroll-area-follow.test.tsx | 26 | C | transcript-view follow wiring | 1 |
| renderer/components/activity-feed.test.tsx | 21 | C+G | transcript-view | 1 |
| renderer/components/reasoning-block.test.tsx | 8 | C+G | transcript-view | 1 |
| renderer/components/streaming-markdown-reveal.test.tsx | 5 | C | transcript-view | 1 |
| renderer/components/code-block.test.tsx | 5 | C+G | aiden-markdown | 1 |
| renderer/components/markdown-math.test.tsx | 5 | C | aiden-markdown | 1 |
| renderer/components/transcript-image.test.tsx | 5 | C | aiden-markdown | 1 |
| renderer/components/provider-failure-callout.test.tsx | 3 | C | transcript-view | 1 |
| renderer/components/aiden-activity-mark.test.tsx | 6 | C+G | `aiden-ui` (design spec owns) | 1 |
| renderer/components/message-attachments-snapshots.test.tsx | 2 | C | transcript-view | 1 |
| renderer/components/interface-polish.test.tsx | 5 | S | aiden-theme + views | 1 |
| renderer/components/composer.test.tsx | 26 | C+G | composer-view | 1 |
| renderer/components/composer-attachments-mounted.test.tsx | 24 | C | composer-view | 1 |
| renderer/components/composer-restore-unsent.test.tsx | 3 | C | composer-view | 1 |
| renderer/components/composer-edit-last.test.tsx | 9 | C | composer-view (history) | 1 |
| renderer/components/context-meter.test.tsx | 9 | C+G | composer-view | 1 |
| renderer/components/thinking-control.test.tsx | 5 | C | composer-view | 1 |
| renderer/components/model-picker.test.tsx | 12 | C | composer-view (model popover) | 1 |
| renderer/components/todo-panel.test.tsx | 6 | C | composer-view | 1 |
| renderer/components/chat-approval-card.test.tsx | 38 | C+G | composer-view `approval` | 1 |
| renderer/components/agent-approval-card.test.tsx | 3 | C | composer-view `approval` | 1 |
| renderer/components/ask-user-question-composer.test.ts | 2 | C | composer-view `question` | 1 |
| renderer/components/ask-user-question-composer-keys.test.tsx | 11 | C | composer-view `question` | 1 |
| renderer/components/ask-user-question-expiry-notice.test.tsx | 3 | C | composer-view `question` | 1 |
| renderer/components/ask-user-question-recap.test.tsx | 2 | C | transcript-view | 1 |
| renderer/components/message-list-visuals.test.tsx | 11 | C | transcript-view + genui-view | M3 |
| renderer/components/context-breakdown.test.tsx | 25 | C | environment panel spec | M2 |
| renderer/components/model-hover-details.test.tsx | 4 | C | features/models `model_hover_details` | v0.2 |
| renderer/components/reasoning-visibility-control.test.tsx | 1 | C | features/models `thinking` | v0.2 |
| renderer/components/composer-slash-palette.test.tsx | 13 | C | composer-view `slash` | M2 |
| renderer/components/composer-mentions.test.tsx | 10 | C | composer-view `mentions` | M2 |
| renderer/components/composer-context-bar.test.tsx | 16 | C | composer-view `context_bar` | M2 |
| renderer/components/classifier-approval.test.tsx | 4 | C | composer-view `approval` | M2 |
| renderer/components/subagent-shell-approval.test.tsx | 4 | C | composer-view `approval` | M3 |
| renderer/components/form-fill-approval.test.tsx | 1 | C | composer-view `approval` | M4 |
| renderer/components/computer-use-access-approval.test.tsx | 9 | C | composer-view `approval` | M4 |
| renderer/components/web-extract-recap.test.tsx | 4 | C | transcript-view | M2 |
| renderer/components/assistant-image-actions.test.tsx | 5 | C | transcript-view | M2 |
| renderer/components/image-generation-placeholder.test.tsx | 19 | C+G | transcript-view | M3 |
| renderer/components/follow-through-chips.test.tsx | 12 | C | composer-view | M3 |
| renderer/components/subagent-composer-pill.test.tsx | 20 | C | subagents spec | M3 |
| renderer/components/ui-info-hint.test.tsx | 8 | C | aiden-theme primitives | M2 |
| renderer/components/aiden-ui/aiden-ui-block.test.tsx | 19 | C+G | genui-view | M3 |
| renderer/components/html-artifact-frame.test.tsx | 22 | C | genui-view (webview) | M4 |
| renderer/components/grabbed-element-chip.test.tsx | 7 | C | composer-view (browser spec) | M4 |
| renderer/components/composer-browser-grab.test.tsx | 7 | C | composer-view (browser spec) | M4 |
| renderer/components/composer-dictation.test.tsx | 3 | C | composer-view (voice spec) | M3 |
| renderer/components/composer-live-button.test.tsx | 11 | C | composer-view (Live spec) | M4 |
| main/services/transcript-image-fetch.test.ts | 4 | M | transcript-core `images` | 1 |
| main/handlers/transcript-images.test.ts | 2 | M | app host handler | 1 |
| tests/e2e/chat-follow-bottom.spec.ts | 3 | E | aiden-desktop | 1 |
| tests/e2e/transcript-image-consent.spec.ts | 1 | E | aiden-desktop | 1 |
| tests/e2e/chat-message-queue.spec.ts | 20 | E | aiden-desktop | 1 (queue cases), M2 (steer cases) |
| tests/e2e/model-call-retry.spec.ts | 2 | E | aiden-desktop | 1 |
| tests/e2e/interrupted-question-resume.spec.ts | 4 | E | aiden-desktop | M2 |

Totals: 116 renderer files (1089 cases, 26,442 lines), 2 main files (6 cases), 5 e2e specs (30 cases).
v0.1 ports 72 of the 118 unit/component/main files (3 of them, approval-card-model, tool-approval-preview and aiden-activity-mark, land in sibling-owned crates) plus 4 e2e specs (only the queue cases of chat-message-queue.spec.ts).

Every ported Rust test file is registered with the port's CI policy (master plan), and each Rust test
module carries a `//! Port of <ts path>` header so a parity script can diff the two lists.

---

## 5. v0.1 cut

Goal: launch → sidebar → open chat → read history → send a prompt to a real provider → watch the reply
stream with reasoning, tool calls and approvals → answer a question → settle, with these surfaces pixel-
and behaviour-identical to Electron.

### 5.1 In v0.1

Transcript:
1. `MessageList` column, settled rows, live row with stable keys and in-place settle (handoff 200 ms).
2. User bubble: text with web-link tokenization, attachments (image thumbnails, file chips), 6-line fold
   with chevron and find-reveal hook, hover copy.
3. Assistant Markdown at Aiden's scale: GFM (paragraphs, headings, lists incl. tasks read-only, quotes,
   tables, rules, inline code), code blocks with header, language label, Copy code, 38-language
   highlighting, open-fence plain rendering; inline and `$$` math; rich-link inline label + provider glyph
   (no hover card yet); external images as click-to-load placeholders with the backend fetch.
4. Streaming reveal gate (300 ms cadence, 1 s tail flush, block fade 120 ms decelerate, reduced-motion
   path).
5. Reasoning block (live line, Thinking shimmer, Thought for N s, open/close).
6. Activity feed (ticker, summary, trail, issues, claim check, line changes, produced-file pill), work
   details preference (standard/compact) and collapse timing.
7. Agent activity line with the 6 marks it uses (bounce, glance, scan-grid, quad-shuffle, compose,
   tri-step) and the 120 ms presentation delay.
8. Message actions (Copy message) + turn footer; callouts: Generation failed, provider failure (action +
   Switch model), interrupted reply (Resume), hook blocked.
9. Questionnaire recap row.
10. Follow latch + jump-to-bottom button with exact thresholds; sticky disclosure headers; virtualization
    beyond the newest 32 rows.

Composer and docks:
11. Composer shell, editor (1 row → 192 px), placeholders, readiness/status lines, Enter/Shift+Enter,
    Esc-stop, ↑ history (browse, commit), drafts persisted per chat, restore unsent on failure.
12. Attachments: + button, file picker, paste image, drag-and-drop overlay, chips, limits, vision gating.
13. Send / Stop / Queue (busy send in Queue mode only; queued-messages strip with edit/delete/reorder,
    pause/resume) and type-to-focus.
14. Footer controls: model popover (Agent Slider stops + "Other models…" list + search; "Customize
    slider…" opens settings), thinking control for all four provider families, context meter + popover,
    approvals chip (mode menu). Workspace chip display only (workspace spec owns the menu).
15. Approval card for plain approvals: command (with words/command flip and tags), file change diff,
    summary well; Deny / Allow once / remember-scope dropdown; ⌘↩/⌘⌫; "1 of N"; status line.
16. Ask-user-question dock with every key and the expiry notice.
17. Floating row with the tasks chip and hover card.

### 5.2 Later milestones

- **M2 (daily-driver parity)**: slash palette + session commands + skills; @ mentions; composer history
  popover fork actions (⌥↩) and fork/edit buttons in the transcript; Steer (busy send Steer mode, steer
  queued); context bar chips (git branch, PR, started chats); compaction prompts (expired cache, compact
  first, cancel compaction); rich-link hover cards; SVG fence preview; attachment preview dialog with
  Copy/Save/Expand and assistant image actions; web extract recap; classifier approval; model hover
  details; reasoning visibility control; interrupted-question resume; context breakdown in the
  environment panel.
- **M3 (agentic extras)**: native generative UI (render_ui catalog renderer + state save); image
  generation placeholders and inline generated images by placement; subagent chips, composer pill and
  subagent approvals (shell, write, MCP mutation, run grant); follow-through chips; hook proposal and
  scheduled-task approvals; dictation in the composer; read aloud; browser recording card; remaining 5
  helix marks.
- **M4 (surfaces needing new platform work)**: HTML artifacts (sandboxed webview inside Rune, theme
  bridge, guest prompts, popover expand); Aiden Live button and voice approvals; browser element grab and
  design comment trays; form-fill and computer-use access approvals; side questions (btw) and goal bar;
  worktree-on-send status.

### 5.3 Generative UI as shipped in v0.3 (recorded 2026-12-08, review R-genui)

Plan §10 puts generative UI in v0.3 and the browser in v0.4 ("browser (CEF sidecar on explicit use),
artifacts"). The v0.3 desktop therefore ships the native renderer (M3 above) and only the parts of
HTML artifacts (M4) that need no webview. Deviations from React, each a known gap rather than a
silent change:

- **HTML visuals.** `render_artifact` stages, persists and places the artifact. The transcript draws
  React's loading frame for it: a figure named for the title, a 160px (`INITIAL_VISUAL_HEIGHT`) well
  at card radius, and a caption with an icon-only `Export {title}` button. Export runs the real flow
  (save dialog "Export artifact", `<title>.html`, standalone document with the host libraries
  inlined, written 0600). There is no guest page, Expand popover, theme bridge, guest prompts or
  snapshot until the v0.4 browser lands, so a reply with one native and one HTML visual stores one
  snapshot, not two.
  - *Update 2026-12-12 (v0.4 review R-browser).* No browser engine can be built offline on this Mac:
    the plan's engine is opencode-rune's `apps/browser-engine`, which depends on `cef`/`cef-dll-sys`
    `=156.4.0`; neither crate nor the CEF binary SDK is in the offline cargo cache, and
    `cef-dll-sys` downloads the SDK at build time. The frame therefore shows React's preview-error
    state (`Could not load this visualization.` + the engine's reason, centered secondary text in
    the well) instead of an endless loading well. HTML snapshots go through
    `SidecarBrowserEngine::capture_html_snapshot` (one-shot `aiden-browser-sidecar --html-snapshot`
    worker, offline guest document, 6 s kill); with no sidecar installed the capture fails and stores
    nothing, as the TS queue does for a failed capture. Ledger: the last-margin snapshot case,
    `html-artifact-frame`, and `tests/generative-ui/*` stay v0.4 pending/excluded with this blocker.
  - *Update 2026-12-12 (v0.4, O-browser3).* The engine now exists. `apps/aiden-browser-engine`
    (CEF 156.4.0) is a workspace member outside `default-members`; `cargo xtask build-browser-engine`
    downloads the CEF SDK at developer build time (never at app runtime) and bundles
    `rust/target/Aiden Browser Engine.app`. `SidecarBrowserEngine::discover` finds it beside the app
    (`Aiden Browser Engine.app`, `../Frameworks/…`) or, in development, in an ancestor `target/`.
    On macOS it accepts only an engine inside an app bundle, because CEF loads its framework from
    there. The path is made absolute before spawning. The app starts the sidecar only on an explicit
    action, with `AIDEN_BROWSER_PROFILE=<userData>/browser/engine-profile`. It speaks one protocol,
    `aiden-ndjson-v1` over stdio, documented in `crates/aiden-browser/src/engine.rs`:
    - Requests: `{id, method, params}`.
    - Replies: `{id, result|error}`.
    - Push events: `{event, params}`, with `frame`, `tab_update`, `find_result` and `download`.

    The Environment BrowserPanel draws real BGRA frames on its live surface. Engine `tab_update`
    events update the tab's title, URL, loading state and history. The app poll wakes at about
    30 fps while the sidecar runs with a tab open. Mouse, wheel, keyboard, find, Back/Forward/Reload,
    Stop, Appearance and Screenshot go to the engine. The e2e
    `workspace_panel::the_real_browser_engine_*` drives the bundled engine against a loopback page.

    Recording is not available: it returns the error `Browser recording isn't available in this
    version of Aiden yet.` and writes no fake file. HTML visual snapshots are still blocked. The
    engine's one-shot `--html-snapshot` worker produces no result: a minimal guest ran for 23 s and
    ended with Chromium's "Teardown watchdog expired". The client kills it at 6 s, so the frame keeps
    the preview-error state above, and the inline-visuals v0.4 exclusion and the
    `tests/generative-ui/*` rows stay.

    Browser agent tools (`browser-tools.ts`, ported 1:1 in `aiden-browser::tools`) are registered
    in real workspace turns (`turns/tools.rs`). They apply the TS gates: workspace permission,
    agent access, renderer owner, and a revalidation that ends the response when access changes.
    Approval lets the discovery tool and read-only tools through. Mutating tools ask, and the
    summary carries the tab URL. The approval-time target re-check (`assertBrowserToolApproval` at
    dispatch) is not wired yet.
  - *Update 2026-12-12 (v0.4, O-browser4a).* HTML snapshots, recording and the approval re-check
    now run on the real engine.
    - **Snapshots.** The `--html-snapshot` "hang" was a protocol mismatch, not CEF. The worker's
      host page listened for `aiden:visual:resize` with a 160px floor. The guest bridge posts
      `aiden:generative-ui:resize` (`GENERATIVE_UI_RESIZE_MESSAGE`), and TS's floor is 64px. The
      host page now uses the TS message, the 64–1600px clamp and the TS host CSP. Two more TS
      behaviours are matched. Chromium speculative preconnect and DNS prefetch are off in the
      snapshot request context (`net.network_prediction_options = 2`,
      `dns_prefetching.enabled = false`), so a refused guest fetch or navigation opens no
      connection. An offline tab cancels every non-`data:`/`about:` navigation in
      `on_before_browse` and keeps its document, like Electron's `will-frame-navigate`.
      `turns/visual_snapshots.rs` already captured through `capture_html_snapshot`, so a reply with
      one native and one HTML visual now stores two snapshots. The inline-visuals last-margin case
      is ported (the e2e
      `snapshots_run_guest_html_offline_and_keep_everything_down_to_its_last_margin`: a loopback
      server sees no request, and the tall and library visuals keep their full height). The live
      guest iframe in the transcript is still the preview frame above; it is not drawn yet.
    - **Recording.** It follows `recordings.ts`. The engine opens a hidden offline recorder page
      (canvas `captureStream` + `MediaRecorder`, mp4/avc1 when supported, otherwise webm/vp9) and
      feeds it the tab's newest painted frame as JPEG, scaled to CSS size and capped at
      1920×1080. It stops itself at five minutes. The NDJSON methods are `record_start
      {tabId, fps}` and `record_stop {tabId}`, which returns `{mimeType, data, durationMs}`.
      `BrowserService::set_recording` checks the container magic and the 128 MiB cap
      (`RECORDING_MAX_BYTES`; the Rust constant was 100 MiB and is now fixed). It saves
      `<userData>/browser/recordings/recording-<uuid>.<ext>` with mode 0600 in a 0700 folder.
      The TS error strings are kept. Build the engine with `--release` for recording: a debug
      engine at 2× scale starves its main thread encoding frames, and `record_start` times out.
      The recording card is not drawn in the transcript yet.
    - **Approval re-check.** Engine `tab_update` now carries `navigationSequence` and
      `committedNavigation`. `WorkspaceBrowser` folds them into TS's `documentRevision`
      (`"{started}:{committed}"`). Panel mouse, wheel and key input advance the tab's
      `controlRevision`. At Ask, a browser mutation tool pins the target
      (`BrowserService::approval_target` → `prepare_browser_tool_approval`; with no tab it is
      refused with the TS reason). `DesktopBrowserToolPort::command` asserts the pinned target
      before the effect. A reload between Ask and Allow returns TS's "The browser page or action
      changed while approval was pending (page navigated)…" and runs nothing (e2e
      `browser_approval_recheck`). The pinned approvals and the approval browser are kept per
      app, so two apps in one process (the e2e harness) never read each other's tabs.
    - **Discovery.** In development, `discover` searches up to seven ancestors for
      `target/Aiden Browser Engine.app`. Cargo runs integration tests from
      `target/debug/build/<pkg>/<hash>/out/`, which is too deep for the old four-level search.
    - **Permissions.** The engine's prompt handler no longer has an allow switch (the old
      `permissions_set` RPC is removed). It applies `canGrantBrowserPermission`: only
      `clipboard-sanitized-write` is grantable, and Chromium grants that without a prompt. So
      every CEF prompt is denied and every media request is cancelled.
    - **Isolated worlds.** `interact evaluate` takes an optional `world`. The script then runs in a
      named isolated world of the main frame (`Page.createIsolatedWorld`, cached per committed
      navigation), as TS's `executeJavaScriptInIsolatedWorld` does.
    - **Not yet in the engine path:**
      - Background-throttling leases. The OSR engine never hides a tab, so nothing is throttled
        for a lease to lift.
      - `BrowserPrivateSession` for private profiles. Non-default profiles already get an
        in-memory request context.
      - The PiP feed.
      - The credential mask and sign-in-origin enforcement. The policies are ported in
        `aiden-browser` but have no engine caller.
  - *Update 2026-12-13 (v0.4, O-browser7b).* Live HTML guests and the generative-UI containment
    suite now run on the real engine.
    - **Containment.** `tests/generative-ui/containment.spec.ts` is ported 1:1 in
      `crates/aiden-browser/tests/parity/generative_ui_containment.rs` (20 cases, macOS). It drives
      the bundled engine against loopback pages the test serves. Two engine fixes made frames
      reachable:
      - A sandboxed `allow-scripts` guest has an opaque origin, so Chromium runs it out of process.
        It is missing from the parent's `Page.getFrameTree`. The engine's `frames` now grafts each
        auto-attached iframe target under its parent frame.
      - CEF delivers replies to session-routed CDP calls through `OnDevToolsMessage`, not
        `OnDevToolsMethodResult`. The observer now resolves them there, so `Runtime.enable` on a
        child session no longer times out.

      The Rust guest bridge (`aiden-genui-core::html::guest_bridge_script`) was stale. It is now
      the TS `guestBridgeScript`, 1:1: the MutationObserver height tracking, `remapSeriesColors`,
      `applyChartDefaults`, and DOMContentLoaded start. The "theme messages recolor chart datasets"
      case found this.
    - **Live inline guests.** `apps/aiden-desktop/src/html_guests.rs` is the desktop half of
      `HtmlArtifactIframe`. Each mounted HTML visual with a preview is one offline engine tab
      (`create_offline_page`, profile `aiden-genui-guests`). The tab's `data:` host page
      (`aiden_browser::guest_page`) holds the TS `<iframe sandbox="allow-scripts">`, accepts only
      messages whose source is that frame, and relays them as `guest_message` push events. The
      transcript's `HtmlFrames` receives those events, so the height, theme, prompt and Expand
      routing are the transcript's existing TS ports. Frames draw into a Rune `NativeSurface`.
      Pointer, wheel and key input go back to the tab. The engine's minimum page size is now
      16×16, because a guest can be 64px tall. Deviations:
      - React loads the host libraries through the `aiden-genui:` protocol. The offline tab cannot
        reach a protocol handler, so the libraries are inlined, as the snapshot and export paths
        do.
      - The Rune app starts the browser engine while an HTML visual is on screen. React needs no
        process for this. Reconsidered (O-browser9): the start is already lazy. A guest tab is
        created only once its slot has been laid out (the slot's `on_layout` size), never at
        launch or for a chat's history that was never drawn, and it closes when its visual
        leaves the open chat. It stays open while the visual is scrolled away, because React
        keeps each `HtmlArtifactIframe` mounted (offscreen ones only get `content-visibility`
        containment), so the guest's own state survives scrolling. A shared tab pool would not
        remove the cost: that is the engine process and one renderer per opaque `data:` origin,
        and React's iframe runs in Electron's always-running renderer, which the Rune app does
        not have. Rust-only e2e `html_guest_expand`: Expand moves the same live tab into the
        dialog and repaints it at the dialog's size, and Close brings it back inline, with no
        reload.
      When the engine cannot draw guest pages (`create_offline_page` refuses), the frame shows
      React's preview error with the engine's reason, not a loading well. The e2e
      `inline_visuals` case 1 asserts that the guest document paints and reports its height.
    - **Phone visual viewer.** `tests/generative-ui/visual-viewer.spec.ts` is ported in
      `crates/aiden-browser/tests/parity/generative_ui_visual_viewer.rs` (3 cases). Two engine
      additions make Playwright's page APIs available:
      - `create_page` takes `routeOnly`. Only that entry URL (and `data:`/`about:`/`blob:`)
        loads; every other request is cancelled and listed by `route_blocked`. This is
        `page.route('**/*')`. CEF fetches the top page's favicon itself, which headless
        Playwright never does, so that request is refused without being recorded.
      - `create_page` `initScript` now enables the `Page` domain first. Chromium runs
        new-document scripts only while it is enabled, so before this the script never ran.
    - **Profiles.** `create_page` takes `partition` (`browser_partition(profile, incognito)`).
      A `persist:` partition is an on-disk CEF profile in `<engine profile>/<name>`. CEF's
      Chrome runtime creates profiles only directly under `root_cache_path`, and a new profile
      initializes asynchronously, so tab creation retries for up to 2 s. Other partitions stay
      in memory. As in Electron, a named profile keeps its cookies across an engine restart and
      incognito does not (Rust-only `engine_partitions`). `SidecarBrowserEngine::shutdown` now
      sends the engine's `shutdown` and waits up to 3 s, so cookie stores are flushed, before
      it kills the process. Deviation: the `default` profile keeps the engine's global context,
      because cookie import writes through the global cookie manager.
    - **Guest identity.** Every page gets the TS identity explicitly. `create_page` carries
      `guestIdentity`, which `aiden_browser::engine::guest_identity` builds with
      `browser_guest_user_agent`, `browser_guest_brands` and the hint values of
      `apply_browser_guest_identity_headers`, starting from the engine's reported Chromium major.
      The engine applies it with `Emulation.setUserAgentOverride` and `userAgentMetadata` before
      the first load, and on every auto-attached child session. Chromium then sends that UA and
      those `sec-ch-ua*` hints itself, and `navigator.userAgentData` agrees (plan §8.6). TS gives `https://accounts.google.com` a current Firefox UA and no
      `Sec-CH-UA*` (`applyBrowserGuestIdentityHeaders`). CEF adds the hints after
      `OnBeforeResourceLoad`, so the engine pauses that host's requests with CDP `Fetch`
      (pattern `https://accounts.google.com/*`) and continues them with the rewritten headers;
      `create_page` carries the UA (`signInUserAgent`, from `browser_google_sign_in_user_agent`),
      and such a tab starts empty so the interception is on before its first request. The
      Rust-only `engine_google_sign_in` test runs the real engine against a loopback TLS server
      that `--host-resolver-rules` maps both hosts onto (the engine forwards only that switch to
      Chromium, and with it adds `--no-proxy-server` so a system proxy cannot resolve the real
      host). The test also loads a mapped non-Google host first and stops if that request does
      not reach the loopback server, so it never opens a Google URL unmapped. Out-of-process
      iframes (O-browser11): a sign-in tab sets `Target.setAutoAttach` (flattened) when it is
      created, and the DevTools observer enables the same `Fetch` pause on every attached child
      session as it attaches (Chromium attaches the frame when its navigation starts, before
      its document arrives) and continues paused requests on their own session, so an
      `accounts.google.com` iframe inside another site gets the Firefox identity for its own
      requests too (`engine_google_sign_in`, second case). `waitForDebuggerOnStart` stays off:
      with it, CEF 156 detached the paused frame on `Runtime.runIfWaitingForDebugger`.
    - **Frames** (O-browser11). `interact frames` lists cross-origin (out-of-process) iframes
      with their real URLs, and `evaluate {frame}` runs in the frame's own session (Rust-only
      `engine_frames`). The `browser-grab.spec` frames case failed because the e2e fixture
      server answered one connection at a time: a socket Chromium opened without sending on it
      stalled the loop, so the cross-origin frame never loaded and stayed a placeholder. The
      loopback servers of the e2e and of the parity grab and partition tests now answer each
      connection on its own thread, as Node's `http` server does.
    - **DevTools.** `devtools_open`/`devtools_close`/`devtools_state` open the tab's DevTools
      front-end. It asks for a windowless one, but CEF 156 opens its own window anyway; an engine
      a test starts (`--ephemeral` or `--test-hooks`) keeps that window off the screen. The
      engine's `isDevToolsOpened()` is for the grab spec.
      Chromium counts that window as its only browser window. Before CEF 156.0.27 (CEF issue
      4353), closing it, or the tab it inspects, therefore ended the renderer of every tab without
      a crash event. `dev_tools.rs` holds the application open from the first DevTools window on;
      an upgrade past 156.0.26 makes that hold unnecessary. Quitting closes the window and lets go
      of the hold before `cef::shutdown`, which would abort otherwise. If that takes more than
      1.5 s, the engine saves its cookies and leaves without `cef::shutdown`, with exit code 40.
    - **Picture in Picture** (O-browser9). "Open separate preview window" (Browser menu and
      the floating header) opens a real always-on-top 480×320 Rune window
      (`aiden_desktop::browser_pip`, `rune::open_window`) fed through the ported `PipFeed` and
      `PipSchedulingLease`; see plan §8.6 for how it differs from the CDP screencast.
    - **Recording on a debug engine** (O-browser9). The cause was not JPEG encoding (about
      95 ms a frame) but the streamed frames: each paint's BGRA was base64- and JSON-encoded on
      the CEF UI thread inside `on_paint`, 30 times a second, which an unoptimized build cannot
      keep up with, so every DevTools call behind it, the recorder's included, timed out. A
      coalescing encoder thread now writes the frames (newest per tab wins); a debug engine
      starts a recording in about 0.5 s at 1× and 2×.
- **HTML admission** (updated 2026-12-09, R-genui2). `aiden-genui-core::html` now ports the TS
  admission (`generative-ui-html.ts`, `generative-ui-html-scan.ts`) on a real HTML5 tokenizer
  (`html5ever` 0.40) with parse5's tree construction ported in `html_scan::tree`, so the 1:1
  tables pass (37 `generative_ui_html` cases, ledger row ported). Drafts are checked
  incrementally, with linear streaming cost.
- **Script check deviation** (`aiden-genui-core::script_check`, recorded 2026-12-09). TS compiles
  each classic `<script>` with `node:vm` (`new vm.Script`), which is V8. Rust parses with
  `oxc_parser` 0.162 (script goal, no execution). The report keeps the TS shape (label "Script check", findings as `- …` lines with a "…and N more" tail, and a "Not checked: …" line). Parse errors are worded as V8 words them where the two agree on the token (`Unexpected identifier 'x'`, `Unexpected token 'x'`, `Unexpected string`, `Unexpected template string`, `Unexpected number`, `Unexpected end of input`); a script nested more than 1000 levels deep is reported as not checked ("too deeply nested to read"). Other errors keep oxc's own message, so a finding's text can differ from Electron's while its position and the admit/refuse outcome match. Size: the two parsers add 33 crates to the workspace lock, measured over every workspace member's dependency closure: 24 for oxc (`oxc_parser`, `oxc_allocator`, `oxc_span`, `oxc_ast`, `oxc_ast_visit`, `oxc_diagnostics`, `oxc_ecmascript`, `oxc_regular_expression`, `oxc_syntax` and their support crates, among them `compact_str`, `textwrap` and `simdutf8`) and 9 for html5ever (`html5ever`, `markup5ever`, `tendril`, `string_cache`, `web_atoms`, `phf_codegen` and their support crates). The release binary's size was not measured. Both are compiled at opt-level 3 in
  dev builds (`[profile.dev.package]`) so the linear-time tests stay fast.
- **Link opener.** A visual's https Open, and every https link in visual Markdown, goes through
  `link_open::ask_to_open`: React's forced "Open this link?" dialog (`openLink(url, { forcePrompt:
  true })`), with the URL, Copy link, Cancel, and "Open in system browser" (no "Remember my choice";
  no Aiden browser before v0.4). Chat Markdown links still go to the host's link router unprompted,
  as TS does with the "ask" preference unset.
- **Native renderer** (`aiden-feature-transcript::visuals`). It follows `aiden-ui-block.tsx`: no card
  chrome, `gap-3` body, inert drafts at opacity .8, follow-up confirm row, and caption with Copy. The
  gaps are:
  - Code uses the chat's highlighter (S-final3, 2026-12-09).
  - Select and TextInput are read-only.
  - Wide visuals stay in the column.
  - Streaming drafts show the finished draft visual only; partial-argument previews are not wired.
  - State saves are immediate, not debounced by 800 ms.
- **Native charts, images and Markdown** (2026-12-09, R-genui2). `<Chart>` draws natively
  (`visual_chart.rs`) with Chart.js's defaults for what `chart.tsx` leaves to it: bar, line, area,
  pie, donut and scatter in the live `--chart-1…8` tokens, nice linear ticks (at most 11) formatted
  with `formatCell`, the value grid in `--border-separator`, labels in secondary text, the legend
  for radial charts or several series, and the screen-reader data table. Line and area points are
  placed as Chart.js places them, and charts show hover tooltips (S-final3, 2026-12-09). Sparkline and Heatmap otherwise draw as React does. `<Image>`
  loads only a message attachment with inline bytes or an `aiden-attachment:` link, through the
  host's attachment image loader; any other source is its alt text. Visual `<Markdown>` and `<Math>`
  use Aiden's chat Markdown in restricted mode: remote images are alt text, https links are buttons
  that ask first (disabled while streaming), and other links are text. A paragraph that holds a link draws as one wrapped text with its emphasis and code spans, because Rune's Markdown links cannot take the button role. The offscreen snapshot draws `<Image>` pictures from the message's attachments (`turns/extensions.rs`, S-final3).
- **Snapshots.** Native visuals are captured headlessly with Rune's offscreen renderer at 720px plus
  16px padding on the light canvas. They are stored as PNG, or as JPEG at quality 88 when over 2 MB,
  through the serial snapshot queue. HTML snapshots wait for the v0.4 browser.
- **Slots.** The transcript places HTML visuals with `visuals::html_visual_slots`. The pure TS module
  is ported separately as `aiden-transcript-core::html_artifact_transcript`. The feature still orders
  several drafts in one row by call id rather than arrival order, and it does not read `layout`.

---

## 6. Risks and open questions

### Risks

1. **Markdown parity.** Aiden renders with react-markdown/remark-gfm/KaTeX; Rune renders with
   pulldown-cmark and its own layout. Edge cases (loose vs tight lists, footnotes and reference links
   across blocks, HTML passthrough, autolink rules, nested emphasis) will differ. Mitigation: a shared
   corpus of ~200 Markdown fixtures rendered by both and compared as goldens; patch with pre-parse
   normalization in `aiden-markdown`, upstream fixes to Rune last.
2. **Streaming double gating.** Rune's `streaming(true)` already holds unfinished tails; Aiden's gate also
   holds to block boundaries. Running both must not hide text the TS app shows. Test with the
   `streaming-reveal.test.ts` corpus fed to both layers.
3. **UTF-16 offsets.** `contentOffset`, `reasoningStartOffset/EndOffset` are UTF-16 indices on disk and on
   the wire (Remote). Rust must keep them UTF-16 and map to bytes; a naive byte slice panics or splits
   text. Mandatory `Utf16Index` with property tests (emoji, CJK, combining marks).
4. **Syntax highlighting.** (Corrected by the plan review.) rune-kit's default `syntax` feature uses rune-highlights with about 80 languages and covers every Aiden hljs grammar except `ini` (custom `Highlighter` fallback); Aiden's CSS colours only six `--syntax-*` tokens. Use the built-in highlighter and add a heavier option below only if the goldens fail. Original note: Aiden supports 38 with hljs token classes.
   Options: syntect (TextMate grammars, heavy, different tokenization), tree-sitter-highlight (needs
   per-language grammars, C build), or a Rust port of the hljs subset. Colors are token-level, so a
   different tokenizer changes pixels. Needs a decision (open question 1).
5. **Math engine.** Rune's math is RaTeX in a wasmi sandbox with KaTeX's fonts, not KaTeX 0.18.2. Metrics
   and coverage differ a little; a macro it doesn't know shows its source. Accepted (V75-MATH).
6. **Shimmer and gradient text.** No Rune primitive for gradient-clipped text; opencode-rune's clip-window
   sweep approximates it with two text layers. Visual match must be checked by golden frames at fixed
   phases.
7. **Text metrics.** Electron uses system fonts through Chromium (SF Pro Text on macOS); Rune lays out with
   its own shaper (CoreText-backed on macOS). Line breaks, `72ch` measure, `lh`-based fold height and
   `1lh` masks can drift by a pixel; fold decisions (`userMessageFolds`) depend on measured height.
8. **Follow latch vs Rune's scroll ownership.** Rune owns wheel/momentum/glide and only reports where it
   lands; Aiden's reducer wants raw intents (wheel-up with timestamps, scrollbar hold, key intents,
   nested horizontal scrollers). `ScrollSource::{Direct, Momentum}` covers most; scrollbar hold and the
   momentum-swallow after a jump may need a Rune hook (`El::on_wheel` exists only on canvas input,
   `input/canvas_input.rs:216`).
9. **Key repeat and IME flags.** `rune_edit::KeyEvent` has `key` + `mods` only; Aiden checks
   `event.repeat` (↑ history, Esc stop, approval shortcuts) and `isComposing`. Need to confirm Rune
   suppresses repeats or exposes them (`runtime/input/press_repeat.rs` suggests internal handling).
10. **`content-visibility` semantics.** Aiden keeps all rows in the DOM for Find and selection; Rune
    virtualization drops offscreen rows. Find (shell spec) and select-all/copy across rows must use the
    model, not laid-out text.
11. **Composer size.** `composer.tsx` is 4219 lines with many cross-area features; the Rust composer must
    be modular from day one (features plug into a `ComposerSlots` registry) or it will become the same
    monolith.
12. **Squircle and backdrop blur.** `corner-shape: squircle` vs `continuous_corners()` curves and
    `backdrop-blur-xl` on the tasks chip vs Rune `backdrop_blur(sigma)` need golden checks.
13. **Approval safety.** Shortcuts must never fire while text is in any draft or an overlay is open;
    porting `approvalShortcutTargetIsFree` requires an equivalent "reserved typing surface" registry in
    the Rust app (terminal, editors, device screens).

### Open questions

1. Highlighter choice for 38 languages (syntect vs tree-sitter vs hljs-port), and whether token colors may
   change slightly.
2. Settled: RaTeX's output is accepted, without pixel goldens against KaTeX (V75-MATH).
3. Should `aiden-rune-test` merge into the design spec's test helpers so there is one Runtime harness for every view crate?
4. Crate names for the shared protocol and theme (`aiden-protocol`, `aiden-theme`) must be fixed in the
   master plan before implementation starts.
5. HTML artifacts (M4) need an embedded webview in a Rune window; does the shell spec plan a WebView
   surface (opencode-rune has `crates/browser-pane`), or do artifacts open in a separate native window?
6. Should v0.1 keep Steer hidden (Queue only) or show the busy-send pill with Steer disabled? Hiding
   changes UX; disabling needs copy that does not exist in the TS app.
7. Fonts: bundle SF Pro-equivalent metrics, or rely on the system font through Rune on each platform?
   Linux/Windows reference shots differ from macOS today.
