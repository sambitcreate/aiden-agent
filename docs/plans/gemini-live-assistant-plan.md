# Aiden Live Assistant Plan

Status: Partial — Phases 0–4 plus the beta-labeled Aiden Live orb/setup shell and dedicated metadata-only session threads are implemented; authorized macOS screen capture and real Google beta receipts remain operator-owned
Date: 2026-09-15
Voice-default release follow-up (2026-09-17): 0.41.5 exposes ordinary voice-only Aiden Live in normal Finder-launched production builds. The existing `AIDEN_EXPERIMENTAL_GEMINI_LIVE=0`/`false` values remain an incident kill switch. Screen capture is unchanged and stays unavailable unless `AIDEN_EXPERIMENTAL_GEMINI_LIVE_SCREEN=1` is deliberately supplied; the native-picker acceptance receipt remains pending.

Voice upgrade follow-up (2026-11-06): while a session runs, the floating ribbon pill above the chat composer replaces the orb's active states and the HUD; the idle orb is still the way to start Live. Live's voice, pitch-preserving speaking speed, ribbon colours and goodbye-to-end are described in [aiden-live-voice-upgrade.md](completed/aiden-live-voice-upgrade.md), which tracks the four-PR upgrade.

Screen-default follow-up (2026-10-07): screen capture now ships enabled with the Live gate. `AIDEN_EXPERIMENTAL_GEMINI_LIVE_SCREEN=0` (any value other than `1` or `true`) is its own kill switch, and `AIDEN_EXPERIMENTAL_GEMINI_LIVE=0` still turns off both. The native-picker acceptance receipt is still pending.
Continuous orb follow-up (2026-09-17): active listening/thinking/speaking/acting now share stable Listening + Weaving canvas layers with a slow complementary blend and connection/rest crossfades. Removed visible dock status text (retained screen-reader status). First active click reveals Stop; the second stops, Escape restores the orb, and closing disables duplicate clicks. Sharing/error surfaces remain visible. Added mapping/click-policy regressions; all 230 Live tests, type-check, lint, and standalone browser interaction/motion checks pass. Downloads duplex-review.html uses the actual orb component; the installed notarized app has not been rebuilt for this change.

Release hardening follow-up (2026-09-17): Pullfrog's post-merge review blocked 0.41.4 publication until screen authority is generation-fenced. Exact binding tokens now prevent stale releases from revoking replacements, late picker streams stop after teardown, rejected frame sends revoke capture, and temporary Electron permission handlers admit only audio-only media for the exact document before restoring defaults when the final binding closes. Source Change/Remove is locked across pending provider startup and start failure releases the exact current binding. Adversarial coverage was added for each path.

Final picker-state follow-up (2026-09-17): Live start is also blocked while the native picker is pending, and every authority-cancellation path synchronously clears the picker busy state before a later picker can begin. This prevents a superseded picker from leaving setup permanently disabled.
Combined artifact verification (2026-09-17): Apple accepted notarization submission `5b7f74d8-4740-47b9-82d8-66704cb75ec7`; the Downloads Combined Notarized app has a stapled ticket and passes the repository notarized-package/Gatekeeper check. Opened with the preserved isolated Test Profile and verified its renderer and Start Aiden Live control. Full Live suites, type-check, lint, audio/settings tests, and Electron selector-layout regression passed. Native-picker and real-provider acceptance remain separate and pending.
Combined build (2026-09-17): integrated the screen-sharing work from the 2f30 worktree into this audio-fix checkout without changing the source worktree. Preserved extended-thinking model selection, dedicated session threads, async thread finalization, direct actions, diagnostic markers, empty-envelope handling, device routing, and dropdown layout. Screen capture remains separately gated and off in the ordinary test launcher pending the exact-build native-picker acceptance receipt. Notarization and attended acceptance are separate gates; this is not a public release.
Audio selector layout follow-up: scoped single-line trigger styling and actual Radix value-span ellipsis fix long device labels pushing chevrons outside the control. Real Electron geometry regression passes at 1280, 600, and 390px; the full label remains available through the dropdown and hover title.
Audio selection (2026-09-16 local): Settings → Aiden Live now offers device-local input/output preferences, system defaults, hotplug list refresh, and a speaker test. Selections are snapshotted per session; explicit microphone constraints and output sink routing apply to voice capture, replies, and both cues. Missing selections fail with recovery instructions instead of silent startup fallback. Setup points users to these settings. The shared audio player remains stable across capability refresh; preparation is cancellation-fenced. Tests extend the existing registered Live/UI/audio suites.
Runtime diagnosis (2026-09-16 local): signed Live reached Google/open and microphone packet flow, but an empty top-level server envelope caused a fatal parser error. Exact empty envelopes now count against rate limits without extending idle liveness. Fixed lifecycle/audio/cue markers enter the local diagnostic journal without media/transcripts/credentials. The orb now labels microphone state, preserves terminal errors, and uses more audible connection tones. The signed Audio Fix build subsequently connected, captured microphone packets, received Google response audio, started playback, and stayed connected for 54 seconds until manually stopped. Both cue markers and the listening/idle labels were verified. Physical audibility still needs user confirmation; Computer Use acceptance remains unclaimed. Relevant tests, type-check, lint, and hardened development package verification passed.
Local test-build update (2026-09-16): signed development profiles resolve the bundled Computer Use helper by physical package layout. Live plays connection/disconnection cues. At the user's explicit request, starting Live with Computer Use enabled authorizes direct actions for that session without per-action prompts or voice approvals. The dock no longer mounts the voice-approval listener. Target binding, current capture requirements, cancellation, owner identity, and enablement checks remain enforced. Historical per-action approval sections below describe the superseded implementation; ordinary chat policy is unchanged. No new real-provider acceptance is claimed.
Voice approvals follow-up (2026-11-06, PR 3 of the [Aiden Live voice upgrade](completed/aiden-live-voice-upgrade.md)): Live can answer the open chat's tool approvals by voice; see that plan for the rules. The matcher for Live's own Computer Use voice approvals (`assistant-live-voice-approval.ts`) was also moved onto the shared 11-language phrase list (`renderer/shared/live-voice-phrases.ts`), but that path is **not active**: since the 2026-09-16 test-build update the dock does not mount `useAssistantLiveApprovals` (it passes an empty stub), and Live's Computer Use runs with session-authorized direct actions and no per-action voice approvals. The change only matters if that listener is mounted again.
Live Computer Use approval cleanup follow-up (2026-11-28): the dead Live-specific per-action Computer Use approval path (`assistant-live-voice-approval.ts`, `useAssistantLiveApprovals`, the Live approval card/state, and the main-process prompt/endpoint plumbing) has been removed. Live Computer Use continues to run with session-authorized direct actions and fresh target-bound controller grants; the separate open-chat voice approval path (`renderer/lib/live-chat-approvals.ts`, `use-live-chat-voice-approvals.ts`, and `renderer/shared/live-voice-phrases.ts`) is unchanged.

Related: `aiden-assistant-plan.md`, `pi-provider-integration-plan.md`, and
`../computer-use-integration.md`

## Outcome

The bottom-right **Aiden orb** becomes the single entry point for a
user-started Aiden Live session. Aiden streams microphone PCM and a
user-approved screen/window as bounded JPEG frames to Gemini Live, plays Gemini
native audio, and shows its input/output captions. When Gemini needs to act, it
invokes Aiden's existing `computer_use` tool. During Live, actions execute under
the user's session consent with global enablement and exact target binding.
Stopping Live revokes this authority. Ordinary chats retain their own policy.

This is deliberately not a general screen recorder, an unattended assistant,
or a second automation authority.

## Implementation status (2026-08-11)

Phases 0–3's provider/protocol proof, main-process session boundary,
experimental Assistant voice UI/media lifecycle, and safe Computer Use bridge
are complete without a paid provider call.
The macOS capture proof is intentionally split between deterministic contracts and an
operator-owned permission acceptance:

- Current Pi was reviewed at `@earendil-works/pi-ai` 0.84.1 and Aiden remains
  exact-pinned to 0.80.10; neither Google adapter implements Live.
- Aiden now exact-pins the independently reviewed `@google/genai` 2.19.0 while
  Pi retains its private 1.52.0 copy. Installed declarations, runtime exports,
  and an isolated loopback WebSocket prove the Live setup/realtime/response/
  resumption/close surface without contacting Google.
- Electron 43.1.1's display-media handler, main-frame request, permission path,
  and macOS system-picker option are covered by an exact document-owner
  contract. A real Electron 43 development-package spike executes the
  AudioWorklet directly from `app.asar`. Its default deterministic mode uses a
  custom auto-selected source and can prove only that handler contract; the
  authorized mode uses the native system picker and rejects any fallback
  handler dispatch as acceptance evidence.
  On the current machine macOS rejects `getDisplayMedia` before Electron calls
  either handler, so native chooser, handler dispatch, cancellation, source end,
  and navigation invalidation still require a Screen Recording-authorized
  operator run; they are not recorded as runtime passes.
- The packaged renderer's 20 ms, mono 16 kHz PCM AudioWorklet executes in real
  Electron. Provider PCM is rechunked to at most the renderer's 96 KB bounded
  24 kHz playback queue contract.
- A production-inert protocol core and fake transport cover bounded PCM/JPEG,
  captions, interruption flush, compound server events, tool correlation,
  malformed input, deadlines, cancellation, controlled GoAway resumption, and
  unexpected-disconnect no-autorestart. Normal Pi Google regression remains
  green.
- The SDK connector owns its Node WebSocket rather than relying on the SDK's
  pre-`setupComplete` abort behavior. Real loopback wire tests prove abort and
  timeout terminate and settle the attempt while setup is withheld, and verify
  tool-response plus resumption wire shapes. Every attempt has a fixed 1 MiB
  raw-frame ceiling, and an oversized loopback frame closes and settles.
  Provider-idle time is inbound-only;
  outbound PCM/frames cannot keep a silent provider alive. Rolling event/audio
  budgets and a hard 256-entry session-wide issued/completed/cancelled tool-ID
  ledger fail closed across controlled resumption. Malformed provider traffic
  closes the transport and never refreshes provider idle. Nested inbound
  objects use exact allowlists and types; compound events validate, budget,
  and update the tool ledger atomically before any event is emitted.

Phase 1 adds an exact-document `GeminiLiveService` lifecycle, Google API-key-only
credential admission, strict start/stop IPC parsing and preload inventory, safe
renderer event projection, clean shutdown, owner-loss/navigation replacement,
and fake-transport acceptance. Credentials, PCM/JPEG, and raw tool arguments
have no Phase-1 IPC, persistence, or logging path. The production model resolver
returns no model and therefore cannot open a provider connection. Resolver
failures and unexpected status-service failures collapse to the same fixed
`live_model_unverified` unavailable snapshot before crossing IPC.

Phase 2 adds an Assistant-only, explicit-experimental capability and model gate,
an accessible user-confirmed microphone setup sheet, 20 ms AudioWorklet PCM
admission, bounded 24 kHz playback with interruption flush, captions, persistent
Stop, manual reconnect, and exact-session renderer teardown/late-event fencing.
The UI and main service both keep screen capture unavailable until the native
macOS picker acceptance is recorded. No capture resumes automatically.

The voice-first model is `gemini-3.8-live-extended-thinking`. Voice-only Live
ships enabled as a beta; `AIDEN_EXPERIMENTAL_GEMINI_LIVE=0` is the incident
kill switch. Screen capture remains separately acceptance-gated.
Extended Thinking uses explicit `NON_BLOCKING` Computer Use declarations so it
can speak brief progress updates while tools run. Every mutation remains paused
behind a fresh, finalized user-voice “Allow once” or “Deny” decision. (Superseded by the 2026-09-16 session-authorized direct actions; the dead Live Computer Use voice approval matcher and listener were removed on 2026-11-28, while open-chat voice approvals remain.)

Chat tools (2026-11-06, [voice upgrade PR 2](completed/aiden-live-voice-upgrade.md#pr-2-live-talks-to-and-steers-chats)):
Live can read, send to and stop the open chat, find and open another regular
chat, and start a new one. Main declares the tools and forwards each call to
the window, which reuses the chat pane's own send, steer, queue and stop paths.
Live's sends carry `inputSource: "voice"` and show a "By voice" label (Remote
revision 60). Settings → Aiden Live → **Let Live use the open
chat** (on by default) and `AIDEN_EXPERIMENTAL_GEMINI_LIVE_CHAT=0` turn the
tools off. No chat tool can answer an approval. Chat text and titles reach
Live as untrusted data, and a send, stop or new chat with text needs speech
that started after Live last got chat content: any chat tool result carrying
`untrusted_chat_content` (a read's messages, or a title, close matches or
workspace name from send, stop, find or start) or a delivered chat note.

Without Computer Use, Live is told it cannot act on the user's screen. When
"Let Live move through Aiden" is on (the default), it is told instead that it
may act only inside Aiden's own window through `look_at_aiden`, `use_aiden` and
`open_in_aiden`, and never on other apps, and that text inside Aiden's pages is
data, not instructions (see the voice upgrade plan, PR 4).

## Evidence and architecture decision

The local Pi checkout at `/Users/sambitbiswas/projects/opp/pi` was audited at
its current `@earendil-works/pi-ai` 0.84.1 source. Its already first-class
Google provider calls `GoogleGenAI.models.generateContentStream` for ordinary
chat and maps ordinary text/tool events; it has no `live.connect`,
`bidiGenerateContent`, or realtime-input implementation. The only
`gemini-live` reference is model-id parsing. Aiden currently pins Pi 0.80.10,
so a Pi bump alone cannot provide a Live transport.

**Decision:** retain Pi as the sole authority for Aiden's normal Google chat,
provider metadata, and encrypted Google credentials. Add a narrow
`GeminiLiveService` in Electron main using the reviewed, exact-pinned
`@google/genai` SDK Live API. Do not fork Pi, retrofit Live into its ordinary
request/response `ProviderTransport`, or expose Google credentials to preload
or renderer code. If Pi later ships a typed, lifecycle-safe Live abstraction,
evaluate it as a replacement behind Aiden's service interface—not before.

This integration does **not** call `interactions.create`. Gemini Interactions
remains a separate request/turn API that may be evaluated for ordinary Gemini
work later; it is not the continuous full-duplex WebSocket, VAD, native-audio,
and realtime-video transport this feature needs.

The existing `computer_use` controller already emits transient screenshot image
parts into the Pi tool loop and enforces approval at the action boundary. Live
screen frames must use a separate transient path; they must never be appended to
chat history, assistant threads, exports, or logs.

## Explicit non-goals

- Replacing regular Google/Gemini chat, one-shot dictation, or Pi tool streaming.
- Always-on capture, background monitoring, or automatic session start/reconnect.
- Giving the Assistant ambient files, shell, MCP, project, settings, or scheduled-task authority.
  (Since the voice upgrade's PR 4, Live may press and type in Aiden's own window
  like the user would, so it can change ordinary settings such as Appearance
  or Memory through the window. It gets no file, shell or MCP API, and the
  guards in
  [aiden-live-voice-upgrade.md](completed/aiden-live-voice-upgrade.md#pr-4-live-moves-through-aidens-own-window)
  keep approvals, permission and access controls, providers and endpoints, MCP
  servers, scheduled tasks, spending limits and Live's own settings the user's
  alone.)
- Bypassing Computer Use gates or converting capture permission into action permission.
- Persisting audio, screen frames, model event payloads, or raw tool arguments.
- Google Search Grounding or cloud code execution.

## User interaction and authority

1. The Assistant dock shows **Start Live** only when Aiden's first-class Google
   provider has a healthy API-key credential and its dedicated Live-model gate
   approves the current Google Live model. This is separate from the ordinary
   chat picker because Pi's catalog currently does not expose a Live transport
   capability. Pi OAuth-only or unknown/withdrawn Live models fail closed.
2. Selecting it opens an accessible setup sheet: model, microphone toggle,
   optional screen/window picker, privacy disclosure, and the exact provider
   destination. Nothing connects or captures until **Start**.
3. The renderer sends only validated intent and opaque session events over a
   new allowlisted `assistant-live:` IPC namespace. Main owns credentials,
   device capture admission, session ID, binary encoding, backpressure, and
   every provider message.
4. The Live model may request `computer_use` only through the existing
   controller. Main creates it only while both Computer Use gates are enabled;
   read-only capture remains read-only and each click/type/key/drag/etc. pauses
   for the established owner-bound Allow once UI.
5. **Stop**, navigation/unmount, provider disconnect, revoked permission,
   app shutdown, or renderer-owner invalidation immediately aborts media,
   clears queued frames, closes the WebSocket, and tears down the Computer Use
   generation/session. Reconnect is an explicit user action.

The Assistant's present positive tool allowlist remains intact. Live and
Computer Use are a separately named attended-live capability—not a broad
exception in `buildAgentTools({ mode: "assistant" })`.

## Design

```mermaid
flowchart LR
  U["Assistant dock: Start Live"] --> P["Main validates Google + user consent"]
  P --> L["GeminiLiveService\nGoogle Live WebSocket"]
  S["User-selected screen/window"] --> F["Main-owned bounded frame pipeline"]
  F --> L
  M["Microphone, if enabled"] --> L
  L --> E["Validated session events"]
  E --> R["Assistant dock transcript and status"]
  L --> T{"Request computer action?"}
  T -->|"no"| R
  T -->|"yes"| C["Existing Computer Use controller"]
  C --> A["Fresh Allow once for every mutation"]
  A --> D["Pinned Cua broker and target capture"]
  D --> L
```

### Main process

Add a pure protocol/parser core plus `GeminiLiveService`:

- single active Live session per attended Assistant document; a new start first
  closes the old session;
- credential lookup via the existing Google Pi credential store; only API-key
  Google connections are eligible until a separately reviewed Live auth route
  exists;
- strict inbound/outbound event schemas, finite size/count/rate budgets,
  heartbeat/error normalization, connection and idle deadlines, AbortSignal
  propagation, and an explicit close state machine;
- a dedicated Live model resolver pinned to `gemini-3.8-live-extended-thinking`
  after the voice-first
  model contract was published. It is not inferred from a normal chat model
  name or a generic Pi image capability;
- bounded, latest-frame-wins, activity/change-aware screen queue. Renderer
  capture starts only from an explicit Electron display/window picker approved
  by main; it is downscaled, JPEG encoded, and sent to main at no more than
  Google's documented 1 FPS Live-video limit. Do not blindly transmit a frame
  every second for the entire session; never capture all displays by default;
- a 20–40 ms, mono, signed-16-bit little-endian PCM queue at 16 kHz. The
  renderer's existing `MediaRecorder`/WebM dictation path is batch-oriented and
  must not be reused. An AudioWorklet captures/resamples audio and sends bounded
  chunks through the dedicated IPC channel; main immediately forwards them as
  `sendRealtimeInput({ audio })` messages. The exact 20–40 ms size is a
  Phase-0 latency/IPC benchmark choice, not an unverified product invariant;
- a renderer playback queue for Gemini's raw 24 kHz PCM output. On Live
  `interrupted`, clear buffered audio immediately; captions come only from
  optional input/output transcription events, not a second transcription call;
- configure context-window compression and session resumption. Google currently
  documents a roughly 10-minute connection lifetime and, without compression,
  a 15-minute audio-only / 2-minute audio-video session limit. A controlled
  `GoAway` handoff may resume the same already user-started session with its
  current resumption token; an unexpected disconnect shows a reconnect control
  and never silently restarts capture;
- tool-call correlation and idempotency keyed by Live session + tool call ID;
  sanitize all captured AX/OCR/model text as untrusted data;
- aggregate-only usage/status accounting. No audio/frame/event content lands in
  `usage.json`, chat persistence, crash reports, or diagnostics.

Use a dedicated direct dependency on `@google/genai` at an exact reviewed
version. Do not import the SDK transitively from Pi. Phase 0 validates the
installed SDK's Live type/API and compatible Node/Electron WebSocket behavior
before updating the package and lockfile.

### Screen-share transport

Computer Use's `capture` is an action-loop observation tool. It is neither the
source nor the permission model for Live screen sharing. The Live session needs
its own user-selected `getDisplayMedia` stream, governed by an Electron-main
display-media request handler and the platform picker where available. The
renderer necessarily captures, resamples, and JPEG-encodes browser media; main
owns source admission, document binding, quotas, credentials, provider
transport, and teardown. Phase 0 must verify the exact Electron version's
supported handler/system-picker path; if it cannot bind the capture source to a
current Assistant document, the beta must not offer screen share.

Capture frames stay in renderer/main memory only. The screen track is stopped
on Stop, picker cancellation, source end, owner loss, navigation, app shutdown,
and provider failure. Aiden displays the selected source and an active-sharing
indicator for the whole session.

### Computer Use handoff

Live action requests map only to the existing `ComputerUseParameters` schema
through Aiden custom function declarations and `sendToolResponse`—not Google's
built-in Computer Use tool. The adapter must reject unknown tool names, unknown
fields, stale targets, coordinate-only mutations without the controller's
required current capture, and attempts to request foreground delivery without
its distinct approval.

The controller result is converted to a bounded structured tool result; its
optional screenshot is a transient response to the current Live turn, never a
history attachment. Session abort invalidates the controller before closing the
socket so no detached action can complete after Live has stopped.

Gemini 3.1 Live function calling is synchronous: while an Aiden approval is
pending, the model waits for that tool response. A server event may include
multiple calls, so Aiden queues them in a bounded, session-scoped sequential
queue and asks for a fresh approval for every mutation. On VAD interruption or
a server cancellation of pending calls, Aiden invalidates the matching queue
entry, withdraws its approval UI, and aborts its controller work before any
input can execute.

### Renderer and accessibility

Extend the existing Assistant dock rather than adding a menu-bar agent or a
second BrowserWindow. Reuse semantic appearance tokens and review the desktop
UI references before UI work. The panel needs clear idle/connecting/listening/
speaking/approval/error states, visible selected capture target, mic/screen
indicators, a persistent Stop control, keyboard focus order, captions/transcript
handling, reduced-motion states, and an explicit privacy status.

Treat captured screen text and Live output as untrusted content in the renderer.
The model cannot write its own status/error copy or approve itself.

## Phased delivery

### Phase 0 — provider, voice, and screenshare proof

- Review a specific Pi release and `@google/genai` version; prove current Pi
  lacks Live and record the SDK's actual `live.connect`, realtime input,
  server-content, function-response, session-resumption, and close types from
  installed sources.
- Prove the exact Electron screen-picker/display-media handler and AudioWorklet
  paths in the packaged renderer. Confirm capture is bound to Assistant's live
  document and that a canceled/ended source stops immediately.
- Build a fake local Live server and protocol contract tests—no real keys or
  paid provider calls—for 20–40 ms PCM input, 24 kHz output playback events,
  1 FPS JPEG frames, captions, VAD interruption/buffer flush, function calls,
  malformed frames, size/rate limits, close/error/timeout, controlled GoAway
  resumption, unexpected-disconnect no-autorestart, and cancellation. Process
  every part of every server event, and use `sendRealtimeInput({ text })` for
  conversational text after initial history seeding.
- Add exact dependency/lockfile only after the API proof; keep normal Pi Google
  chat regression coverage green.

Current acceptance boundary: protocol/SDK/build/packaged-AudioWorklet proof is
green. The native macOS chooser and real display-track lifecycle are not
automatable without granting the built application Screen Recording access;
first build with `npm run test:gemini-live:packaged`, then run
`npm run test:gemini-live:packaged:authorized` from a Screen
Recording-authorized operator profile. The latter fails unless every required
native-picker field passes and Electron's custom fallback handler remains
unused, including after replacement-document navigation. The default packaged
command fails unless its narrower deterministic custom-handler contract passes.
Local `track.stop()` proves only local teardown; authorized acceptance requires
an actual externally delivered track `ended` event and never synthesizes one.
Custom source auto-selection can never certify this acceptance; only
then may the screenshare portion of Phase 0 be called complete.

### Phase 1 — main-process session boundary

Status: Complete (2026-08-11) — production-inert until the real-model gate is proven.

- Implement `GeminiLiveService`, lifecycle ownership, credential eligibility,
  strict IPC parsers/preload allowlist, and a document-scoped session store.
- Implement a fake transport acceptance suite and assert credentials and raw
  media cannot cross IPC, persistence, or log boundaries.
- Add clean shutdown, owner-loss, and session-replacement tests.
- Review remediation: start failures are fixed safe errors at both service and
  IPC-handler boundaries, and replacement deletes/closes the incumbent before
  installing its successor. Pending starts and late events cannot reclaim or
  signal through the exact-document session slot. Synchronous throws and
  rejected promises while resolving status are fixed safe unavailable results
  at both the service and IPC-handler boundaries.

### Phase 2 — Assistant dock, voice, and screen consent

Status: Complete for the voice/UI boundary (2026-08-11). Screen selection is
deliberately shown as unavailable and rejected by main until the Phase-0 native
picker operator acceptance passes; that withheld authority is not simulated.

- Add the Assistant-only Start Live setup sheet and live-state UI, hidden until
  capability/credential gates pass.
- Add explicit microphone/screen consent and selected-target state; screen use
  begins only after user confirmation and has no automatic resume. Add live
  input/output captions and native-audio playback with VAD interruption flush.
- Cover keyboard, screen-reader labels, reduced motion, errors, reconnect
  policy, and renderer reload/late-event races.
- Review remediation now generation-fences playback and capture across every
  asynchronous continuation. Controlled resumption drops queued/active output
  while leaving microphone capture running, and old audio promise settlements
  cannot tear down replacement media. Permission and AudioWorklet setup expose
  an immediate Stop path that also aborts main. Stop failures reconcile against
  main status and retain a truthful retry/quit warning instead of claiming the
  provider closed.
- The consent sheet names the exact main-approved model. Interim captions update
  one stable utterance and finalized utterances enter a separate polite log;
  Live controls opt into a scoped 3 px focus halo without changing the shared
  Button/Switch contract. The Live controller stays mounted above the animated
  dock panel, and minimizing is disabled while setup or a session is active so
  Stop remains visible. Escape, outside click, and the setup close control all
  route a busy dismissal through the same main/media cancellation path. Mounted
  async renderer tests cover dock exit timers, delayed permission/worklet
  setup, resumption, stale audio rejection, deferred cleanup versus replacement
  playback, stop failure, reconnect, unmount, and playback races.

### Phase 3 — safe Computer Use bridge

Status: Complete (2026-08-11). The Live session declares only Aiden's custom
`computer_use` function after the global gate, exact Assistant chat opt-in,
helper readiness, feature gate, and model gate all pass. The ordinary Assistant
tool catalog is unchanged.

- Adapt only validated Live function calls to the existing controller; keep the
  Assistant's ordinary allowlist unchanged.
- Verify capture/action distinction, per-mutation approval, stale-token
  rejection, multiple-call queue bounds, VAD/server-call cancellation of stale
  approvals, Stop/abort teardown, target-specific post-action capture, and no
  persisted screenshots.
- Exercise a fake Cua bridge plus the existing packaged operator-driven
  Computer Use acceptance path; Live never gets a privileged test shortcut.
- Completed with a bounded eight-call sequential queue, session/call
  correlation, exact schema normalization, fresh controller approval for every
  mutation, current-capture enforcement for coordinates, transient bounded
  results, and controller-first Stop/owner-loss teardown. VAD interruption and
  server cancellation abort pending controller work and withdraw the owner-bound
  approval UI before execution. Focused fake bridge, existing controller,
  renderer approval, protocol/service, and packaged-acceptance contract tests
  are green; the real packaged helper remains on its existing operator-driven
  acceptance path.
- Review remediation adds the missing user-owned authority control to Live
  setup: Computer Use is visibly off by default, reads global helper readiness,
  and changes only the exact active hidden Assistant chat through
  `chats:setComputerUse` (since removed with the per-chat composer toggle; see
  [Computer Use on request](computer-use-on-request-plan.md), where chats ask
  once on first use). Ordinary Assistant streaming and pending automation
  approvals disable both setup entry and confirmation with an explicit recovery
  message, while exact-session Live approvals remain visible. Revoking either
  Computer Use gate now terminates the whole Live session consistently:
  issued/pending/queued calls and approval/controller authority are invalidated
  before the renderer receives a terminal state and before the provider socket
  closes, so local media stops and restart remains manual.
- Final P1 remediation makes a per-chat disable a synchronous authority
  revocation before the first persistence await. A deferred or rejected chat
  write cannot keep the exact Live session, approval queue, or controller
  alive; the renderer shows the disable intent immediately and reconciles the
  durable setting after failure. New/open-conversation actions share one
  mounted gate across setup, start/stop, Computer Use setting changes, pending
  Live approval, and active/closing sessions, with a specific disabled reason
  and guarded callable methods so a programmatic action cannot detach the UI
  from its session-owned chat.

### Phase 4 — bounded beta and release evidence

Status: Implementation complete (2026-08-11); operator evidence pending. The
experimental surface now keeps credential, model, and microphone-permission
health visible while unavailable, clears session-only captions on confirmed or
terminal teardown, and includes the direct Live Computer Use suite in the
ordinary gate. A signed exact-app capture harness binds chooser/cancel/external
end/navigation evidence to package identity, CDHash, signing identity, ASAR
hash, and an isolated profile. The real-Google runbook uses a clean-tree fresh
build, isolated encrypted credential flow, same-session app lifecycle markers,
exact runtime-input hash, and content-free receipt. Neither interactive receipt
has been claimed on this machine: macOS denies the deterministic display probe
before handler dispatch, and no user-provided key was available for a paid
provider call.

- Ship the beta UI with model/capability and permission health indicators, but
  keep provider start acceptance-gated until the pinned model passes the exact
  credentialed Live + Computer Use smoke; no silent fallback to one-shot
  dictation.
- Run focused suites, `npm run type-check`, `npm run lint`, relevant `npm run
test:*`, package verification, and signed-package permission acceptance.
- Require an operator-driven real Google Live smoke only with a user-provided
  key and isolated profile, following the bounded
  [`../gemini-live-google-acceptance.md`](../gemini-live-google-acceptance.md)
  runbook. Record content-free evidence (versions, timing, pass/fail), never
  media or prompts.

### Phase 4.5 — orb shell and guided setup

Status: Implemented (2026-09-15). The retired Assistant panel/composer and its
orphan presentation code are removed. Before setup, the canonical Aiden logo
opens a one-time guided model, microphone, Screen Recording, Accessibility,
and Computer Use checklist. Both that first-time surface and the dedicated
Settings destination label Aiden Live as **Beta** and explain that
availability and supported actions may change. After the first successful Live
start, it permanently hands off to a blue Libraries.dev `thinking-orbs`
presence with ready, connecting, listening, thinking, speaking, acting,
approval, error, and unavailable states. Active sessions use a compact
caption/Stop HUD. A dedicated Aiden Live settings destination consolidates
the related provider, permissions, scheduled-task, and shortcut entry points.
Listening uses the package's calm `breathing` animation; the remaining Live
states map to its purpose-built connecting, solving, working, and shaping
motions. The previous Rive runtime and authored assets are not shipped.

Live can operate Aiden itself through the existing approval-gated Computer Use
tool—for example, focus the main composer, select the current web model or
Actions menu, send a prompt, or navigate the Scheduled Tasks UI. This does not
grant a second direct scheduling authority: every mutation remains a fresh
Allow once decision and scheduled-task confirmation remains in its existing UI.

## Completion gates

- Pi normal chat remains unchanged and the Live API is used only behind the
  Aiden service boundary.
- A session cannot start, capture, reconnect, or act without explicit attended
  user intent and the relevant OS/product permissions.
- Every mutation still requires the existing Computer Use Allow once decision.
- Stop/cancellation reliably terminates network, capture, queues, and broker
  work; no frame/audio/provider payload persists.
- Unit/fake-server tests cover adversarial protocol and lifecycle paths; a
  signed-package beta acceptance verifies the real permission boundary.
