# Worst-Case Catalog (Aiden Desktop)

Realistic values and environment extremes that break desktop UI, grouped by data shape. Pick every row that applies to your Phase 1 field map.

Use `example.com`, `example.org`, or `.test` domains for emails and URLs so fixtures never point at real inboxes or live endpoints.

---

## People, Bots, and names

| Value | Breaks |
| --- | --- |
| `Aleksandra Wiśniewska-Kowalczyk` | Long, hyphenated, diacritics; wraps to two lines at hyphens |
| `Christopher Alexander Montgomery III` | Long with suffix; naive first + last initials yield `CI` |
| `Konstantin Oberhauser-Wettstein` | Long compound; overflows single-line sidebar/header rows |
| `Jo` | Two letters; exposes awkward spacing or oversized alignment gaps |
| `J` | One letter; single-char initial, tiny click target if name is the trigger |
| `Ólafur Darri Ólafsson` | Leading accented capital; sorting, case folding, initials `ÓÓ` |
| `Đặng Thị Ngọc Hân` | Stacked Vietnamese diacritics; clipped by tight line-height + `overflow: hidden` |
| `王秀英` | CJK with no spaces; word-split initials logic sees one word; wraps anywhere |
| `نور الهدى عبد الرحمن` | RTL text; trailing icons/chevrons land on wrong side without `dir="auto"` |
| `Seán O'Brien-Ó Súilleabháin` | Apostrophe + accents; escaping, search matching, initials |
| `María José de la Cruz y Fernández` | Lowercase particles; initials `Md` / `MF`, sorting |
| `dana` | All lowercase; initials should still render uppercase |
| `🦊 Fox` | Leading emoji; `.charAt(0)` returns broken surrogate (`\uFFFD` / ``) |
| `👩🏽‍💻 Priya — Daily Ops & Escalation Triage` | ZWJ emoji sequence (`.length >= 7`) + long Bot title; slicing corrupts emoji, overflows 260px sidebar & 360px Bot panel |
| `  Sam   Lee ` | Leading/trailing/repeated spaces; empty word initials, ragged gaps |
| *(missing)* | No display name, only email/ID; UI must fall back cleanly |

## Aiden paths, branches, models, emails, and URLs

Unbreakable strings without whitespace — they blow out flex/grid rows unless `min-w-0` + `overflow-wrap: anywhere` or `truncatePathMiddle()` is applied.

| Value | Breaks |
| --- | --- |
| `/Users/aleksandra-wisniewska/Documents/client-work/northwind-enterprise-monorepo/packages/billing-reconciliation-v2` | Deep workspace/file path; end-truncation hides leaf folder, pushes trailing actions off-screen |
| `feat/reconcile-multi-currency-settlement-webhooks-2026-q4` | Long Git branch name in composer branch chip & Quick View Environment row |
| `openrouter/anthropic/claude-opus-4-1-20250805:extended-thinking` | Long provider/model ID in model picker, hover card, composer bar, and Settings → Providers |
| `mcp__atlassian_enterprise_prod__search_confluence_pages_by_cql` | Long MCP tool name in approval cards, tool disclosure headers, and Settings → MCP |
| `bartholomew.fitzgerald@northwind-industries-holdings.example.com` | Classic unbreakable email; pushes trailing `•••` menu off narrow rows |
| `a@b.test` | Shortest realistic email; layouts assuming long emails look sparse |
| `first.last+billing-notifications@example.com` | Plus-addressing; naive validation rejects `+`, truncation hides suffix |
| `https://example.com/workspaces/acme/projects/q3-launch/docs/9f8e7d6c5b4a?tab=comments&filter=unresolved` | Long URL in `LinkOpenDialog`, `RichLink`, browser toolbar, and approval cards |
| `9f8e7d6c-5b4a-4c3d-8e2f-1a0b9c8d7e6f` | UUID / run ID / session ID; monospace width, middle-truncation candidate |
| `Q3 Board Deck — FINAL (revised) v12 [approved by legal].pdf` | Long attachment/artifact filename; end-truncation hides version and `.pdf` extension |
| `IMG_20250914_183022_HDR_portrait_edited_edited.HEIC` | Unbreakable camera filename with uppercase extension |

## Labels, titles, and copy from data

| Value | Breaks |
| --- | --- |
| `Senior Product Design Engineer, Platform Infrastructure` | Long subtitle wrapping to 3 lines in secondary slot |
| `Waiting for macOS Screen Recording permission` | Long status badge/pill; wraps onto two lines or crushes title |
| `Benachrichtigungseinstellungen` | 30-char unbreakable German compound word; overflows narrow `Field` labels |
| `Paramètres de confidentialité et de sécurité` | ~30% longer translated UI string; breaks fixed-width buttons and tabs |
| 12 tags / grabbed elements / attachments on one composer draft | Chip row expands vertically into a wall; needs wrap/scroll bounds or `+N` overflow |
| Single chip `customer-feedback-from-enterprise-onboarding-v2` | Chip wider than its parent column |
| `Untitled` / `""` / `"   "` | Missing title; collapsed heading or zero-height clickable row |
| `<script>alert(1)</script>` / `&amp;` / `**bold**` | Escaping; must render literally, never execute or double-escape |
| `Line one\nLine two` | Embedded newline in single-line title/label; doubles row height or breaks layout |
| 2,000-character pasted prompt / Bot instruction / hook command | Clamping, scrollable well bounds, textarea auto-growth max height |

## Numbers, tokens, and spending

| Value | Breaks |
| --- | --- |
| `0` | Zero states (`"0 changes"`), empty `Progress`, division-by-zero percentages |
| `1` | Singular pluralization (`"1 files"`, `"1 chats"`, `"1 routines"`, `"1 minutes ago"`) |
| `1284` | Missing thousands separator (`1,284`) |
| `1000000` / `2000000` | Context-window token count width (`2M` vs `2,000,000` in compact `ContextMeter` / `Badge`) |
| `$12,345,678.90` | Large spending total / budget cap overflowing `Stat` or `DataTable` right-aligned column |
| `-42.5` | Negative deltas/trends in `Stat` and charts |
| `0.1 + 0.2` | Raw floating-point `0.30000000000000004` in cost/price displays |
| `142%` / `-3%` | Out-of-bounds context pressure or progress bars |
| `null` / `undefined` / `NaN` | Rendered literally in UI |
| Live ticking value (`99` → `100`, `59s` → `1m 0s`) | Horizontal layout jitter without `tabular-nums` |

## Collections

| Value | Breaks |
| --- | --- |
| `0` items | Missing `<EmptyState>` or broken empty card chrome |
| `1` item | Multi-column grid looking lopsided; `"1 of 1"` pagination headers (e.g. `NeedsYouHeader`) |
| Exact page size & page size + 1 | Off-by-one counts, empty next page |
| `1,000+` items unpaginated | Scroll/render jank in chat sidebar, file tree, command palette, MCP tools, model list |
| One item 10× taller than siblings | Grid/flex rows stretching neighbors awkwardly |
| Duplicate names (e.g. two `main` worktrees or two `Claude Sonnet` providers) | Lists that omit secondary disambiguator (folder path, provider badge) |

## Time and schedules

| Value | Breaks |
| --- | --- |
| Now (`0s`) | `"0 seconds ago"` instead of `"just now"` |
| 12 days ago, 11 months ago, 3 years ago | Relative-time thresholds vs absolute date formatting |
| Future timestamp (`CheckBackChip`, `WakeUpChip`, scheduled routines) | `"in 3 days"` vs `"-3 days ago"` |
| `1970-01-01T00:00:00Z` | Epoch zero rendered as a real date |
| `2025-12-31T23:30:00-08:00` | Day boundary mismatch between UTC and local timezone |
| Very long duration (`1,284 hours`) | Elapsed timers that never roll up to days |

Use `Intl.RelativeTimeFormat` and `Intl.DateTimeFormat`, never hand-rolled date math.

## Images, icons, and media

| Value | Breaks |
| --- | --- |
| Avatar / thumbnail URL that 404s | Broken-image glyph instead of `BotAvatar` sprite or `MarkInitial` fallback |
| Missing avatar/logo | Fallback parity (size, radius, contrast across light/dark) |
| `4000×200` panorama or `200×4000` tall image | Distortion without `object-cover`/`object-contain`, or card height blowup |
| Dark monochrome SVG logo in Dark Mode | Invisible if not rendered via `ThemedMark` (`currentColor` CSS mask) |
| Slow-loading image / generated image | Layout shift without `aspect-ratio` or `ImageScanPlaceholder` |

## Component & IPC states

| Value | Breaks |
| --- | --- |
| Initial read loading | Read-path `Loader2 animate-spin` instead of layout-matched skeleton (`DESIGN.md` rule) |
| IPC / network error | Missing `<Callout color="red">` or raw `TypeError: Cannot read properties of undefined` |
| Partial optional fields | Misaligned rows when some items have descriptions/badges/shortcuts and others don't |
| All enum statuses at once | Mixed `Badge` / `Status` widths (`running`, `waiting`, `failed`, `paused`, `completed`, `needs-you`) |
| Disabled / `permission="none"` / read-only | Action row shifts height or drops focus when disabled |
| Active streaming + queued actions | Live updates shifting buttons under the cursor or stealing keyboard focus |

## Aiden Environment & Appearance Matrix

Flip to worst-case data, then sweep every condition below:

| Condition | Aiden Surface / Control Target | What It Breaks |
| --- | --- | --- |
| **Monochrome Dark** (`preset="monochrome"`, dark) | `AgentSlider`, `Switch`, `Checkbox`, `Button variant="accent"`, radio dots | `--fill-accent` is `#FFFFFF`; any hardcoded `bg-white` thumb/dot/icon becomes **invisible** |
| **Tinted Light & Dark presets** (`Nordic`, `Warm`, `Sakura`, `Forest`, etc.) | Cards, badges, canvas `MiniMap`, charts, `ProfileShareCard`, OAuth templates | Hardcoded `#hex`, `rgb()`, `bg-black`, or `bg-secondary` (ink painted as surface) |
| **`uiFontSize: 12px` and `18px`** | Settings rows, Quick Chat, `AssistantLive`, Composer bar, `Badge`, `DataTable` | Fixed `text-sm`/`text-xs`/`text-[13px]` fails to scale; fixed `h-7`/`h-8` clips 18px text |
| **`High Contrast` (`data-high-contrast="true"`)** | `FieldSet`, `well`, `control`, `separator`, secondary/tertiary text, disabled rows | Low-contrast translucent surfaces or missing visual separation |
| **Reduce Motion (`:root[data-reduce-motion="true"]`)** | `animate-spin`, `animate-pulse`, shimmers, `AidenActivityMark`, `LiveRibbonWave`, `BotBubbles` | Animations that bypass `motion-reduce:animate-none` / `prefersReducedMotion()` or only check OS `@media` |
| **Narrow containers (`260px` sidebar, `320px` Quick View/Pill, `360px` Bot Workbench, `540px` Settings `@container`)** | Sidebar items, Bots Workbench, Settings `Field` rows, Pill/Quick Chat | Viewport `sm:` breakpoints ignoring `@container settings-content`; squeezed trailing controls; clipped horizontal overflow |
| **Ultra-wide (`2560px`)** | Chat column, Settings page, Design/Images Studio | Unbounded reading lines, stranded controls, floating panels misaligned |
| **Keyboard focus traversal (`Tab` / arrows)** | Flush `FieldSet` rows, `overflow-hidden` cards/filmstrips, `Input`/`Textarea`, modals | Focus ring clipped by `overflow-hidden` + `outline-offset: 2px`, doubled by `focus-visible:ring-*`, or forbidden focus ring on text inputs |
| **`dir="rtl"`** | Chevrons, breadcrumbs, trailing row controls, badges | Directional icons and logical start/end spacing |
