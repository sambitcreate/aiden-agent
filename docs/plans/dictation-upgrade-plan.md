# Dictation upgrade

Status: **In progress** (branch `feat/dictation-upgrade`, started 2026-12-01).

Source: the 2026-11-30 transcription feature review. The owner asked for six
improvements: dictation history with
user-configurable retention, recoverable failure handling, Linux paste, true
streaming models, recognizer vocabulary biasing, and cloud chunking. Windows
and the wider model catalog stay out of scope.

The owner delegated every product decision ("you make the best choices"). The
decisions below are binding for the tracks; change them only with a note here.

## Decisions

### D1. Engine: transcribe-cpp 0.5 on macOS arm64 and Linux

- Upgrade `transcribe-cpp` from `0.4.0` to the latest `0.5.x` patch, pinned
  exactly. Its JS API adds `Session.stream()` (committed/tentative text),
  `vocabulary` / `prompt` options, `supports(feature)` and backend discovery.
- Ship the Linux packages (`@transcribe-cpp/linux-{x64,arm64}-cpu-vulkan` and
  their `koffi` native module) unpacked from asar. ggml loads its backends
  dynamically, so a host without a Vulkan loader still runs on the CPU.
- GGUF models run on macOS arm64 (Metal) and Linux x64/arm64 (Vulkan, else
  CPU). The CLI catalog stays sherpa-only, as today.

Status (A1, 2026-12-01): done. Pinned `transcribe-cpp` 0.5.2 (0.5.0 → 0.5.2
only adds a Rust types crate and device UUIDs). The Linux
packages are about 64 MB (x64) and 52 MB (arm64) unpacked, need glibc 2.27, and
`libggml-vulkan.so` is dlopen'd, so a host with no `libvulkan.so.1` runs on the
CPU. `scripts/verify-linux-package.mjs` checks the unpacked libraries. The
Linux recommended model stays sherpa Parakeet v3: the streaming models are
untested on real Linux GPUs, so they are offered but not the default.

### D2. True streaming models

- Add two curated streaming GGUF models, pinned to exact Hugging Face
  revisions, sizes and SHA-256:
  - **Parakeet Unified English 0.6B** (`Q8_0`, 731 MB), English.
  - **Nemotron 3.5 ASR Streaming 0.6B** (`Q8_0`, 751 MB), 30 languages.
- A streaming model decodes while the user speaks through one
  `Session.stream()`; the pill shows committed and tentative words. Stopping
  calls `finalize()` and uses the stream's text with no second full decode.
- The existing re-decode live preview stays for Parakeet v3 Metal.

Status (A1, 2026-12-01): done, with these choices:

- Nemotron covers 32 locales in **28** base languages (not 30). `engineLanguages`
  maps Aiden's codes to its locales (`no` → `nb-NO`, `pt` → `pt-BR`, `en` →
  `en-US`...); a detected locale maps back to its base code.
- The ids keep the upstream dotted form (`nemotron-3.5-asr-streaming-0.6b`); Remote
  model routes already allow dots.
- Hand-off: the stream runs in the speech worker from `voice:localLiveStart`.
  On stop the renderer hands the session to `voice:transcribeLocal`, which
  checks that the streamed audio is an exact prefix of the final PCM (sample
  count + FNV-1a hash), feeds the tail and finalizes. `PcmRecorder.start()`
  now replays audio kept before start, so the prefix holds. Any mismatch,
  stream error or worker loss decodes the whole clip in batch instead.
- A handed-off stream that is never finalized expires after 15 s idle, and a
  stream holds the idle-unload lease while open. transcribe.cpp runs one
  operation per model, so a batch decode ends any open stream first.
- The worker protocol version stays 2: the stream frames are additive and the
  worker ships with the app.

### D3. recoverable failure handling

- **GPU → CPU:** if a GGUF model fails to load or decode on the GPU, reload it
  with `backend: "cpu"` and retry once. That worker stays on the CPU for the
  rest of its life. A cancelled decode never falls back.
- **Stream → batch:** if a stream fails, or ends with no text while audio was
  captured, decode the full recording in batch.
- **Failed dictations are kept:** when history is on, a failed transcription
  keeps its text-less entry and its audio, so it can be retried later. The pill
  error offers **Retry**, which re-transcribes the audio it still holds.
- **Cloud chunks:** each chunk retries once on a network error, 429 or 5xx.
- LLM cleanup keeps falling back to the raw transcript (already shipped).

Status (A1, 2026-12-01): GPU → CPU and stream → batch are done. A GPU failure
that is `Aborted`, `Busy` or an input error never falls back. "Ended with no
text while audio was captured" means the final PCM holds speech by an
energy check (`containsSpeech`): an empty stream over silence stays empty
instead of costing a second decode. Failed-dictation retry and chunk retry
belong to C1 and C2.

### D4. Dictation history and retention

- Scope: global dictation (the pill). Composer dictation already lands in the
  chat, so it is not recorded.
- Settings → Voice → Dictation gains a **History** group:
  - `dictationHistoryRetention`: `off | 1d | 7d | 30d | 90d`, default `7d`.
    `off` stops recording and deletes every stored entry and audio file.
  - `dictationHistoryAudio`: `none | failed | all`, default `failed`. The
    default keeps audio only for dictations that failed, so they can be
    retried; `all` keeps every recording.
  - A **History** page lists entries newest first: time, text (or the error),
    model, Copy, Retry (when audio exists), Play, Star, Delete, Clear all.
- Starred entries never expire. There is also a hard cap of 500 entries and
  1 GB of audio (oldest unstarred audio goes first).
- Storage: `userData/dictation-history/index.json` plus
  `audio/<id>.wav|.webm`, directory `0700`, files `0600`, atomic writes.
  Nothing leaves the device; analytics gains nothing.
- Pruning runs when the store is first opened, after every insert, and when
  the retention setting changes. It never runs on a timer.
- Retry re-transcribes with the provider resolved now and copies the result to
  the clipboard. It never pastes, because focus has moved on.

#### D3/D4 implementation notes (track C1)

Shipped in `main/services/dictation-history-core.ts` (store, pruning, History
retry), `main/services/dictation-history.ts` (Electron wiring),
`main/handlers/dictation-history.ts` (main-window IPC), the coordinator and the
pill. Choices made where the decisions above left room:

- The pill learns the policy from the coordinator's `recording` broadcast
  (`historyCapture`, absent when History is off) and sends one capture report
  with the result or error: its length, the cloud model, and the recording only
  when the policy keeps it. On-device PCM travels as a 16 kHz WAV, cloud audio
  as the recorded WebM, as one `ArrayBuffer` (no base64), at most 64 MiB, and
  main checks the container from its bytes.
- The pill's Retry works whenever it still holds audio, even with History off
  (then nothing is saved). It is a new coordinator operation (`dictation:retry`)
  that pastes like any dictation and updates the same History entry. Esc
  dismisses the failure and Enter retries. A failure main raises itself (the
  watchdog) or one before any audio is captured is neither saved nor retryable.
- A delivery failure after transcription is saved as failed with the words in
  `rawText`, so they are not lost.
- History retry of a WebM recording: OpenAI takes it as is; on-device and
  Gemini need WAV, so the History page decodes it to 16 kHz WAV and sends that
  with the retry (main has no WebM decoder).
- Audio policy and stars: **None** removes every recording, starred ones
  included. **Failed only** drops a finished dictation's recording unless the
  entry is starred. The 500-entry cap removes the oldest unstarred entries and
  touches starred ones only if they alone exceed it; the 1 GB cap removes the
  oldest unstarred recordings first and keeps their text.
- Choosing **Off** in Settings asks for confirmation first, since it deletes
  everything saved.
- The History sheet names each model the way Settings does (the on-device
  catalog's name, or the cloud model's label such as GPT-4o Transcribe), with
  the id only for a model no longer in the catalog. A count line ("3
  dictations · 1 starred") sits above the list with **Clear all…**; rows show
  Copy only when there are words, and every icon action has a hover hint. The
  first read shows row-shaped placeholders.
- The pill fits its 56 px window: a saved failure shows one line of the reason
  above "Saved to History" (History keeps the full error), any other failure
  two lines, and the whole message is the hover title.

### D5. Linux paste

- After writing the clipboard, send a paste keystroke with the first working
  tool. Tools are found by scanning `PATH` for executables; no shell is used.
  - X11: `xdotool`, then `ydotool`.
  - Wayland: `wtype` (not on KDE or GNOME), then `dotool`, then `ydotool`.
  - Direct typing adds `kwtype` first on KDE Wayland.
- `dictationLinuxPasteMethod`: `auto | ctrl-shift-v | shift-insert | type |
copy`, default `auto` (Ctrl+V).
- The transcript never goes in argv. Typing sends it on stdin.
- The previous text clipboard is restored after a successful paste, only if
  the clipboard still holds the transcript.
- With no usable tool, behavior stays as today: copy, and the message names a
  tool to install.
- Settings shows the detected tool on Linux.
- Implementation notes (track B):
  - **No `kwtype`.** It accepts the text only as a command-line argument (no
    stdin mode), which breaks the "never in argv" rule, so typing on KDE
    Wayland uses `dotool`, then `ydotool`. The typing order otherwise matches
    the paste order.
  - **A timed-out tool stops the chain.** It may already have sent the keys,
    so trying the next tool could paste twice. The transcript stays on the
    clipboard ("Check the field — transcript copied.") and nothing is restored.
  - Only text is restored, after 500 ms. An empty
    previous clipboard (an image, or nothing) leaves the transcript there.
    Shift+Insert also writes and restores the primary selection.
  - When tools are installed but all fail, the message names the tools that
    failed and the paste keys; the install hint is used when none is installed.

### D6. Recognizer vocabulary biasing

- `dictationVocabulary`: up to 100 custom words or phrases, each 1–48
  characters, trimmed and de-duplicated. Edited as **Custom words** in the
  Voice page's Vocabulary group, above the dictionary's **Replacements** row.
- The effective list is the custom words first, then the dictionary's `to`
  values, capped at 100.
- Where it is used:
  - transcribe-cpp models: `vocabulary` where `supports("vocabulary")`, else
    `prompt` where `supports("context_prompt")`;
  - OpenAI: the `prompt` form field;
  - Gemini one-shot: the instruction.
- sherpa-onnx models ignore it, and Settings says which models use it (an
  ⓘ hint on the row).
- Words go to a cloud provider only when that provider transcribes.
- As built: the Gemini transcription API has a documented
  `transcription_config.custom_vocabulary` list, so Gemini gets the words
  there rather than in an instruction. OpenAI gets
  `Vocabulary: a, b, c.` capped at 600 characters, because Whisper reads only
  about the last 224 tokens of a prompt. The list also reaches paired-phone
  speech and Telegram voice notes, because they share the on-device and cloud
  paths. Gemini Live is not biased.

### D7. Cloud chunking

- A cloud recording longer than 60 s is decoded in the pill to 16 kHz mono
  PCM16 and sent to main as PCM. Main cuts it at the quietest 300 ms window
  between 45 s and 90 s. Each chunk is encoded as WAV and transcribed with at
  most three in flight, each with its own deadline and one retry. The texts
  are joined in order.
- Short recordings keep today's single WebM request.
- The pill's cloud budget scales with the audio length.
- Cloud dictation gets the same 30-minute cap as on-device.
- As built: chunking runs in the renderer's shared cloud path
  (`renderer/lib/cloud-transcription-chunks.ts`, used by the pill and the
  composer), not in main. Each chunk goes through the existing
  `voice:transcribe` IPC as WAV under its own operation id
  (`<op>-c<index>-<attempt>`). Main keeps its per-request deadline, and an
  abort cancels every chunk in flight. This adds no new IPC channel or payload
  shape. Only 429s, 5xx responses and network failures are retried; timeouts,
  cancellations and other 4xx responses fail at once. The cloud budget is 45 s
  plus 0.5 s per second of audio past the first minute, capped at 10 minutes.
  The 30-minute cap is a timer in the pill, since cloud recordings use
  MediaRecorder. OpenAI uploads are now named after their format
  (`audio.wav`, `audio.ogg` and so on), because the API infers the format from
  the file name.
- Review follow-ups: the pause planner keeps energy per 50 ms hop rather than
  per sample (about 36k values for 30 minutes). History's Retry of a long
  cloud recording uses the same chunking in main, from the WAV the History
  page decodes. The pill reports the recording length for cloud as well as
  on-device, and main's watchdog takes the longer of the two budgets (Retry
  arms it with the failed recording's length). When main gives up first, the
  pill aborts any transcription still running. A failure says "Saved to
  History" only after the entry is written; the write gets 3 s before the
  failure is shown without it.

## Tracks

| Track | Scope                                 | Where                                     |
| ----- | ------------------------------------- | ----------------------------------------- |
| A1    | D1 + D2 + D3 GPU→CPU and stream→batch | main worktree                             |
| A2    | D6                                    | main worktree, after A1                   |
| B     | D5                                    | isolated worktree, merged into the branch |
| C1    | D4 + D3 failed-dictation retry        | isolated worktree, merged into the branch |
| C2    | D7 + D3 chunk retry                   | after C1                                  |

A1, B and C1 were built by subagents. Afterwards the owner asked for the rest
(A2, C2, the merge and the checks) to be done directly, without subagent
reviews; the owner reviews the branch. It ships as one PR.

## Docs to update when shipped

`README.md`, `PRODUCT.md`, `docs/linux.md` (paste tools), `docs/privacy.md`
(history storage and vocabulary to cloud), `docs/keyboard.md` if dictation
behavior text changes, `docs/plans/follow-ups.md` §11 (recognizer biasing and
saved audio history/retry), `THIRD_PARTY_NOTICES.md` (new model licenses), and
this plan's status row in `docs/plans/README.md`.
