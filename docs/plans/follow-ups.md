# Shipped Feature Follow-Ups

Remaining narrow deltas from mostly-shipped plans that were retired so `docs/plans/` tracks only genuinely active work. Each item notes what is already live on `main` (`v0.72.0`, Remote rev 72) and the exact remaining scope.

---

## 1. Agent Slider — Android UI

- **Shipped:** Desktop (`#888`–`#896`) and iOS (`#927`, Remote rev 70 `chat:agent-slider`). Android already decodes the wire fixture (`AidenRemoteClientTest.kt`).
- **Remaining:** Request `chat:agent-slider` on Android, render the per-chat slider control in the Android composer/chat bar, and wire Android Settings/model selection to match iOS.

## 2. iPhone Duo — Phase 4 polish

- **Shipped:** Phases 1–3 and fold state-preservation (`#880`).
- **Remaining:**
  - Verify all poses (closed, half-open, open, rotated) on simulator; add bounded reading width in the detail column and `ReservedRegion` for any custom overlays not moved by system containers.
  - Ensure sheets on the inner display use system placement.
  - Close open UIKit `swipeActions` on list rows when their row leaves the screen across navigation.
  - Resolve remaining `testEveryMainScreenPassesTheAudit` failures on iPad mini portrait (two Form near-pass ceilings: `'Connection'` in machine editor and `'3 of 4 online'` in Settings; flaky Dynamic Type audit sampling under host load).
  - Verify shell-first onboarding (`Add Computer` empty states and inline pairing sheet) at regular width on an open iPhone Duo.

## 3. Inline HTML & SVG Previews — Android parity & Mermaid

- **Shipped:** Desktop & iOS Tasks 1–8 (`#849`: crash-reload limits, "Open interactive" for snapshot-less HTML visuals, locked-down preview web view, SVG code-block View button, theme CSS variables, workspace `.html` preview, tapping "File written" to open). Android has Task 2 ("Open interactive").
- **Remaining:**
  - **Android parity (Tasks 3–8):** Shared locked-down preview WebView, View button on SVG code blocks, sandboxed workspace `.html` preview, theme CSS variables, and tappable "File written" activity rows.
  - **Mermaid diagrams (deferred):** Requires owner approval for a bundled MIT engine (~730 KB, `JSContext`/offline render → SVG preview), license/provenance check, `THIRD_PARTY_NOTICES.md` entry, and desktop `markdown.tsx` parity.

## 4. Workspace Settings — CLI, phones, and built-in tools

- **Shipped:** Desktop v1 (`workspace-settings-dialog.tsx`, main-process enforcement of `disabledSkills` and `disabledMcpServerIds` for desktop/phone chats and subagents).
- **Remaining:**
  - `packages/cli` (`aiden serve`) parity for per-workspace settings.
  - iOS and Android workspace-settings screens (requires a Remote revision).
  - Built-in tools tab in workspace settings, and optional opt-in project file that can only switch capabilities off (with a trust prompt).

## 5. Inbox Sidebar — Exit Beta & onboarding

- **Shipped:** Phases 0–3c (`#694`) across desktop, iOS, and Android as `Inbox (Beta)` (Remote `chat-triage-v1`, `inbox-signals-v1`, Dock/launcher badge, `aiden serve` host feed).
- **Remaining:**
  - Phase 3d: onboarding feature-gallery tile (with code-drawn art in `renderer/components/onboarding-art/`) once Inbox graduates out of Beta.
  - Remove `(Beta)` labels across desktop, iOS, and Android when promoted to GA.
  - Optional: roll child-stream prompts into parent Inbox rows.

## 6. Hybrid New Chat — Phase 5 remote drafts

- **Shipped:** Phases 1–4 (`#491`) on desktop + phone `chat:new-worktree` (Remote rev 53).
- **Remaining:** Phase 5 — desktop draft creation and worktree-on-first-send targeting a paired remote Mac/server.

## 7. Bot Hand-offs, Rules & Computers — Phone computer state & CLI parity

- **Shipped:** Hand-offs, Pause, Rules, Bot browser/`sign_in` (Remote rev 37/40/43), and desktop Bot computers E1–E4 (`#559`, `#583`, Lume `0.6.1`, guest `cua-driver` `0.36.0`).
- **Remaining:**
  - **Phone Bot computer state UI:** Expose Bot computer state on Remote Bot detail ("Ada's computer is running") and optional live viewer reusing the simulator viewer pipeline (`simulators:mobile`).
  - **CLI parity:** Bot hand-offs and rules on `aiden serve`.
  - **Computer sign-in hardening (`1b`):** Harden Bot-computer sign-in suspend/resume against surviving background processes.
  - **Packaged acceptance:** Run owner-attended `AIDEN_BOT_COMPUTERS_ACCEPTANCE=1 npm run test:bot-computers:packaged` on Apple silicon after VM/Lume changes and record receipt.

## 8. Gemini TTS Read Aloud — Streaming & Voice Studio

- **Shipped:** Desktop unary-WAV Read Aloud and desktop-owned phone playback (`#245`, `tts-v1`).
- **Remaining (gated, not advertised):**
  - Streaming TTS playback (lower time-to-first-audio).
  - Phase 4: Voice library, voice design, and voice replication UI.
  - Phase 5: Audio-focus arbitration across Read Aloud, dictation, and Aiden Live.

## 9. Aiden Harness Quality Upgrade — Live pilot & adoption UI

- **Shipped:** Foundation H0–H4b and H5a (`#553`: memory-index retention, verification receipts, protected task-quality evaluation fixtures, CLI durable Bot migration, transcript perf bounds, lesson drafts).
- **Remaining:**
  - **H2c:** Run one bounded baseline-vs-candidate live pilot once provider/model/spend configuration is chosen.
  - **H5b:** Off-by-default "Improve this workflow" adoption UI (gated on H2c measurement results).

## 10. Aiden Hooks — Phone step kind

- **Shipped:** Desktop & `aiden serve` command hooks (`#687`, `docs/hooks.md`).
- **Remaining:** Capability-gated Remote `hook` activity step kind for iOS/Android transcripts.

## 11. Voice Dictation — Pill silence stop, dictionary biasing & Dictation UX

- **Shipped:** On-device Parakeet / `transcribe-cpp` Metal GPU dictation with live preview (`#579`, `#581`), plus the full dictation upgrade (`#1032`: `transcribe-cpp` 0.5 streaming GGUF models, Linux Vulkan/CPU dictation and paste, device-local Dictation History with retention, starred entries, audio policy, and pill/History Retry, **Custom Words** + dictionary recognizer biasing for `transcribe-cpp`, OpenAI, and Gemini, and 30-minute chunked cloud transcription).
- **Remaining (later):** Silero-based silence auto-stop in the dictation pill, Remote dictionary/warm-up, dedicated onboarding voice setup step, and the rest of STT Sub-project 3 ("Dictation UX": mic picker, Esc cancel while recording, mute-while-recording, dedicated LLM cleanup model).

## 12. One-shot `aiden run` — Harness Leaderboard entry

- **Shipped:** `aiden run` does one task from standard input and exits, with its own state, no memory writes and no usage data ([guide](../../packages/cli/README.md#run-one-task)).
- **Remaining, in order:**
  - An ATIF writer (`--atif <file>`) on the same session events. The board's `prime-agent` converter reads Aiden's journal but labels it "prime-agent".
  - A pinned Linux x64 release with a sha256, holding Node and the three runtime dependencies `npm pack` leaves out. The native helpers need glibc 2.34, so file edits fail on older images such as Ubuntu 20.04.
  - The board's manifest and logo. Its profile must turn web search off in `web-search.json`, because an answer found online counts as a fail.
  - A local Harbor baseline, then the submission.
- **Smaller gaps:**
  - A signal while a slow MCP server connects can take the 10-second forced exit, with no `aiden_result` line.
  - A finished answer over the compaction threshold still pays for a summary nobody will read.
  - `render_artifact` tells the model a person sees the picture, and no one does.
