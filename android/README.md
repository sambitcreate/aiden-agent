# Aiden On The Go for Android

The native Compose client connects to Aiden Agent over the Remote API. The host owns execution, persistence, permissions and model configuration. The app requires Android 8.0 (API 26) or newer and compiles and targets API 36.

See the [Remote API guide](../docs/aiden-remote-api-v1.md) and [shared contract fixtures](../protocol/aiden-remote/v1/fixtures/contract.json).

## Android–iOS parity

### Multi-host engine and v3 shell

- `AidenHostRegistry` keeps every paired computer connected concurrently with per-host connection state, workspaces, chats, Bots, needs-you and active-run counts, and keep-awake status. Host-scoped object IDs keep navigation and cached state distinct across machines.
- The v3 unified shell matches iOS: a calm unpaired Home; a paired Home with Bots digest, recent chats, quick composer and active-run accessory; a floating frosted Dock; and a slide-out Drawer for primary tabs, paired computers, Settings and Appearance.
- The Unified Inbox merges every connected host into Needs you, Running, Recent and Done sections, with machine filters, inline approval/question cards and the Catch Up queue, plus Catch Up finished state.
- Bots gallery, Workspaces, Machines and Keep Awake, and Cross-Machine Search across chats, Bots, workspaces and machines.
- Adaptive navigation rail plus two-pane list-detail split view on expanded windows (`>= 840dp`) and vertical foldable hinges. Full-window flows (Bot editor, pairing, Search and Live Voice) stay single-pane; Settings pages remain split-eligible.
- Settings includes connected desktop and installations, Providers, Approvals, Voice, Agent Slider, Notifications, Mac Transcription, Memory, Appearance and About.
- Live Voice calls (revision 72) open on the full-screen `AidenScreen.LiveVoice` destination.

### Chats, composer and content

- Full GFM Markdown renderer for replies with inline text selection, headings, lists, task lists, tables, blockquotes, horizontal rules, strikethrough, links, mentions and fenced code blocks; very large replies fall back to plain text.
- Sandboxed inline SVG previews and sandboxed HTML artifact/visual previews, including the interactive visual viewer and workspace artifacts browser.
- Agent Slider (revision 70): the composer model chip opens the desktop's configured stops and per-chat thinking level, and explicit picks persist on send with `saveSelection: true`.
- Chat Rename through `PATCH /chats/{chatId}` with trimming, unchanged-title and length validation shared by the chat header and list overflow menu.
- Bot attachments (`bot-attachments-v1`) for staged photos and text files with upload progress, retry and download, plus voice input in Bot chats.
- Scheduled Tasks Create/Edit editor for cadence, scripts, MCP servers, model, thinking level, review and notifications.
- Git review and commit with a fresh-review gate, and a Git comparison diff sheet with per-file expansion and lazy diff loading.
- Read Aloud, message images, browser recordings, background jobs, sub-agent activity, Bot plans/access/settings cards, peer exchanges, routine models, Open Work, Watches and Allowed without asking lists.

### Remote API protocol parity through revision 74

- Agent Slider (revision 70, `chat:agent-slider`).
- Artifacts, Keep Awake (`GET`/`PATCH /server/keep-awake`), monthly (`range=month`) and by-Bot (`GET /spending/bots?period=current`) Usage, Bot Hatching and Profile Glance (revision 71, with `bot:last-active` and `bot:memory-text`).
- Live Voice calls (revision 72, `live:voice`): strict status, session and event decoding and the full-screen call destination.
- Pending Prompt Snapshot (revision 73, `runs:prompt-snapshot`): one-call pending approval/question reads for Inbox prompt cards, with the run feed as the older-host and `413` fallback.
- Seamless Sync (revision 74): `/inbox/events` SSE invalidation hints (`inbox:events`) that relax polling while healthy, and Bot session resume through the `Last-Event-ID` header.
- Revision 75 app proposals (`app-proposals:read`) and the revision 76 `push:alerts` contract (sealed preview decoding, push registration/test routes and scheduled-task settings) are also present in the protocol and client layers; see [`CHANGELOG.md`](CHANGELOG.md).

### Native Android integrations

- Home Screen Widgets for Quick Actions and Active Runs.
- Dynamic Launcher Shortcuts and static Quick Actions.
- Android 16 LiveUpdate Promoted Notifications.
- Foreground Active Run Service for runs in progress.
- Lock-Screen Redaction for notification content.
- Interactive Approve/Deny/Quick-Reply notification actions.

### Debug-only demo harness

Debug builds include a deterministic demo harness in `app/src/debug` (`AidenDemoBootstrap`, `AidenDemoScenario`, `AidenDemoLaunch`, `AidenDemoInterceptor`) that serves scripted multi-host fixtures for screenshots, visual audits and UI tests. It uses ephemeral installation storage and its own HTTP client, never reads or writes the person's real installations, credentials, caches or network, and is stripped from release builds, which compile only a stub in `app/src/release`.

## Build and verification

Run the full Android check from `android/` with JDK 21 and Android SDK platform 36:

```sh
./gradlew :app:testDebugUnitTest :app:lintDebug :app:lintRelease :app:assembleRelease :app:compileDebugAndroidTestKotlin
```

Run focused JVM tests from this directory with `./gradlew :app:testDebugUnitTest --tests '*AidenPhase4NavigationAndContractTest'` (or any other test class). Simulator and JVM checks do not constitute physical-device or release acceptance.

For focused allowed-list and existing Bot regressions, use the installed JDK/SDK and offline Gradle from `android/`:

```sh
JAVA_HOME='/Applications/Android Studio.app/Contents/jbr/Contents/Home' \
ANDROID_HOME="${ANDROID_HOME:-$HOME/Library/Android/sdk}" \
./gradlew --offline :app:testDebugUnitTest \
  --tests '*AidenBotAllowedTest' --tests '*AidenRemoteClientTest' \
  --tests '*AidenRemoteCoordinatorClientTest' --tests '*AidenRemotePhase0Test' \
  --tests '*AidenBotPlan*' --tests '*AidenBotSessionControllerTest' \
  --tests '*AidenBotAccessRequestsContractTest'
```

`./gradlew --offline :app:lintDebug :app:lintRelease :app:assembleRelease :app:compileDebugAndroidTestKotlin` checks lint for both variants, the minified release build, and instrumented-test compilation without claiming an emulator UI run. CI runs `:app:lintDebug` in **Verify Android** and `:app:lintRelease` plus `:app:assembleRelease` in **Verify Android release**. Kotlin compilation treats warnings as build-failing errors through the `aidenAllWarningsAsErrors` Gradle property, which defaults to `true`; pass `-PaidenAllWarningsAsErrors=false` only to bypass an upstream toolchain warning temporarily. Android Lint sets `abortOnError = true`, `warningsAsErrors = true`, and `checkDependencies = true`, and no lint baseline, `disable`, or `lintConfig` override is allowed. Only the environment-dependent SDK and remote dependency version checks (`AndroidGradlePluginVersion`, `GradleDependency`, `NewerVersionAvailable`, `OldTargetApi`) remain informational so offline and CI runs stay deterministic across runner images; `npm run test:ci-policy` pins that exact set and the `aidenAllWarningsAsErrors` default.

Suppression policy: fix the underlying warning. When a framework limitation or security requirement makes a suppression necessary, scope `@SuppressLint`/`@Suppress` to the narrowest declaration and explain why in a comment next to it (for example the paired-server trust manager in `AidenRemoteClient.kt`). Do not add file-level suppressions, lint baselines, `disable` entries, or `lintConfig` overrides; `npm run test:ci-policy` rejects them.

## Protocol and behavior notes

Opening a chat already running on another device restores available reply text, reasoning and tool activity from a revision 58 host. The phone resumes live updates from the same point. Earlier hosts use their retained run events.

An HTML visual whose snapshot is missing shows its title with **Open interactive** when the Mac offers the visual viewer (revision 35's `chat-visual-viewer-v1`), and the “Can't view on this device” card only when it doesn't. When the Mac offers the viewer, a visual on screen also draws live in its row from that page: the snapshot (or a skeleton) holds its place until the page reports its height, then crossfades to it, with an expand button for full screen. At most two rows hold a live web view at a time; the rest show their snapshot (see "Phone visual viewer" in [`docs/aiden-remote-api-v1.md`](../docs/aiden-remote-api-v1.md)).

On hosts that negotiate `bot:messaging` in Remote contract revision 54, the Bots list offers **Bots can message each other**. Advanced → **Other Bots** has receive and send switches for each Bot. When global messaging is off, both switches are disabled with **Turned off for all Bots**. Older hosts show no messaging controls. Each change sends only its changed field; Bot identity patches carry the latest Bot revision. Optimistic saves reconcile lost responses by reading the host and roll back with an error when unsaved.

Bot messages use existing labelled transcript rows, including bounded saved answers while paused. A `message` notification opens that Bot's chat, preserves the host's redacted preview and never starts or resumes a turn.

Hosts that announce Remote revision 55's `bot:access-requests` are asked for that capability in a separate foreground connection negotiation. Bot chats then show bounded access cards with only the host's offered **Not now**, **Always for this folder**, and **Allow once** actions. Whole-Mac cards offer no persistent grant. Retrying the same choice after an uncertain response keeps its idempotency key and body. Choosing a different answer sends that choice with a different key. An expired card stays dismissed; other failures restore it unless a newer feed update has replaced it. Access-needed issue cards offer **Not now** to dismiss them and may offer **Allow this folder** for a persistable folder. A successful answer with `savedForFuture: true` shows "Folder approval recorded." This acknowledges the exact committed approval operation, even when replayed after the folder was removed. It does not confirm current saved access, restore the old card, or grant access to an ended task. Older hosts keep their existing behavior.

Hosts that offer Remote revision 56's `bot:plans` are asked for it in a separate capability call. Bot chats show the host's plan with its reason, ordered steps and coverage. **Approve plan**, **Not now**, **Show details**, and an active plan's **Stop plan** use the same wording as desktop. Active checklists show step states, remaining minutes and usage counts; ended plans show compact progress. Long reviews scroll with decisions kept outside the review area. Visible pending plans hold Send while the draft stays editable. File coverage names the enforced location, read/change mode and any plan-only lifetime. Show details retains the exact location. If the location cannot fit safely, the phone omits that pending card and keeps the waiting signal; review and approve on the host desktop. Send remains available in that fallback, and a delayed phone approval is refused before granting access. Active plans retain Stop with a safe folder summary. A receipt acknowledges the answer; the host's session or event stream changes or clears the card. A `409 plan_expired` clears only the matching unchanged card. Receiving an identical pending-plan snapshot during the answer keeps that refusal applicable; a changed plan or explicit response generation still fences the old response. Unknown-outcome retries reuse the same plan-and-decision key and body; another decision gets its own key and body. Late answers cannot replace a newer card. Older hosts show no plan card or controls.

Hosts offering Remote revision 57’s `bot:allowed` are asked for that capability alone. When it is held, Bot profiles show **Allowed without asking**, with a count from the complete paginated rule-and-folder list. Remove keeps the row disabled until the host returns a fresh list; failures retain the row and show an error. Stale or foreign cursors restart from the first page. Rule rows show usage; folder rows show only their added date. Host-offered approval counts enable **Always allow for <Bot>**. B folder counts require both `bot:access-requests` and `bot:allowed`. Unknown outcomes retain the exact wait, decision and scope key/body; another scope or decision uses another key. **Always allow requested.** acknowledges the choice, while the host confirms saved access. Earlier hosts retain their existing UI.

On Macs at Remote revision 61, the app negotiates `approval:cards`, `approvals:settings`, `bot:settings-changes`, `bot:suggestions` and `bot:templates` separately and keeps today's screens for any it does not hold. Approval cards render the Mac's typed card and send only the decision and scope a button offers, optimistically, with rollback on refusal. Bot chats answer held settings changes and suggestions; Templates show versions and Open; New bot is one field; **Settings → Approvals** changes the Mac's mode and rules. On these Macs the two messaging switches become one **Can message other Bots** switch (on only when both directions are), hand-offs take two steps, Full access offers **Disable a tool** (only narrowing: web search is left off), and the per-Bot Chat activity page gives way to **Settings → Appearance → Chat → Show tool activity**, off by default, on this phone. An `aiden serve` host also offers `approval:cards`, so these client-only changes apply there too; they use only routes and fields older hosts have. See "Bot UX on phones, revision 61" in [`docs/aiden-remote-api-v1.md`](../docs/aiden-remote-api-v1.md).

Hosts offering Remote revision 64's `chat:continue-in-new-chat` are asked for it alone. When a send is refused because the chat's workspace folder is missing on the computer and the host says the chat can continue elsewhere, the error under the composer gains **Continue in a new chat**. It opens a sheet listing the host's other workspaces, as the new-chat list names them, without the chat's own or archived ones and never with a folder path. Picking one copies the whole conversation into a new chat there and opens it; the original chat stays as it is. A failure shows the host's own sentence, and when the chosen workspace's folder is missing too the sheet can be opened again to pick another. A refusal without that offer, or from an older host, shows only the host's reason as before. Run `--tests '*AidenContinueInNewChatTest'` for its fixture, negotiation and chat flow coverage.

Hosts offering Remote revision 68's `bot:needs-you` are asked for it alone. Their `GET /bots` summaries then carry `needsYou: true` for a Bot that waits on the person on that computer, and its Bots row reads "Waiting for you" instead of looking busy; an approval the phone can see keeps "Needs your OK". See "Bots that need you on phones, revision 68" in [`docs/aiden-remote-api-v1.md`](../docs/aiden-remote-api-v1.md).

Hosts offering Remote revision 69's `approval:plain-words` are asked for it alone after `approval:cards`; command approval cards open on the plain-words explanation and risk/calm tags with a flip control to view the exact command. Revision 70's `chat:agent-slider` negotiates the desktop's slider stops and per-chat `thinkingLevel`; the composer model chip opens the Agent Slider sheet, and explicit picks persist on send (`saveSelection: true`).

Hosts offering `live:voice` (revision 72) open the full-screen `AidenScreen.LiveVoice` call destination; the computer holds the call with its own Google credential while the phone streams microphone audio and plays relayed replies. Revision 73's `runs:prompt-snapshot` lets Inbox prompt cards fetch a chat's pending approval or question in one JSON call and answer in place, falling back to the run feed on older hosts or after `413`. Revision 74's `inbox:events` SSE hint stream wakes polling on invalidation hints and relaxes it while healthy, and Bot session streams resume with `Last-Event-ID` after reconnect.

Bot notification polls retain the fetch's original negotiated visibility through system permission and notification posting. Losing Bot/chat read, messaging, issue, access-request or peer visibility keeps the cursor and delivered IDs unchanged until a fresh authorized poll; issue rows do not expose their private subtype. Host support alone never grants visibility. Older hosts without a separate support inventory retain the existing Bot/chat read baseline for routine notifications only. A system banner already accepted before access changed cannot be withdrawn by this notifier.

Git review uses the host’s commit capability. Commit stays disabled when the host refuses the review, and the phone shows the host’s reason, including when a changed file could not be shown. A missing capability also keeps Commit disabled. A permitted review still needs visible changes and a snapshot; Android also waits for a fresh review before enabling Commit. When the host counts uncommitted changes but shares none of their files, the phone says the changes are hidden instead of calling the working tree clean, and says Commit is unavailable because of that.
