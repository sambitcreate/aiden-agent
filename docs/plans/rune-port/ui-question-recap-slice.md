# Read-only native question recap slice

November 6, 2026. UI lane B began from accepted `8c5f4ca90f9160888693d16246689507ff7e4647`, after preserving notes and fast-forwarding the clean prior handoff. Root approved the typed presentation input before implementation. Controller, transport, backend, schemas, manifests, dependency pins and the installed build 3 are outside this slice.

## Authoritative input and placement

`UiState.question_recaps` contains `QuestionRecapRow { id, after_message_id, recap }`. The ID is a stable timeline step identity; the anchor is an existing message identity. `QuestionRecap` contains an authoritative Answered, Dismissed or Expired outcome and one to four `QuestionRecapItem` values. Each item preserves question/header strings and a typed Option, Multi, Custom or Skipped answer.

`set_question_recaps` replaces a full snapshot only after every row validates and IDs are unique. Duplicate IDs, invalid text/answer shapes or impossible outcome combinations reject the whole update without changing the previous snapshot. The setter does not validate anchor existence, so a valid recap can wait for its message to arrive. Rendering follows message order and snapshot order within each matching anchor; orphans stay hidden. There is no silent renderer dedup, append-on-response, local recap synthesis or time-based placement.

This is a post-message input contract. Rune's current `MessageRow` has text but no chronological timeline offsets, so it cannot yet place a recap between parts of streamed prose. Root owns exact timeline mapping, completed-tool provenance, V1 wire-version checks, active authority/chat scope, stable unique message IDs, replay replacement and clearing snapshots on navigation. Only fixtures populate this input until that mapping exists. No new wire field is proposed.

The renderer preserves supplied strings and answer order. The host's existing builder already removes Recommended markers from option labels and sanitizes/clips custom recap text. Rune does not reconstruct a recap from submission labels or local drafts, re-strip a supplied marker, sort multi answers or manufacture cancellation/expiry. Recap custom text is bounded to 1,000 Unicode codepoints, separate from the pending questionnaire's 4,000-codepoint custom-entry limit. C0 controls other than tab/newline and DEL are rejected, matching the frozen parser. Presentation IDs/anchors have a defensive 1,024-codepoint bound; root still validates actual wire identities.

A recap does not acknowledge a response attempt, clear an Unknown pending display, delete a durable receipt or send another intent. Root must keep authoritative transcript facts distinct from transport uncertainty. No recap action is interactive.

## Frozen reference and native consumers

Source reference is exact `f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc`:

- `renderer/shared/ask-user-question.ts` defines the V1 recap parser and host builder. Answered may contain choices, multi, custom and skipped items. Dismissed and Expired contain skipped items only. The host maps cancelled to Dismissed and main-owned timedOut to Expired.
- `renderer/components/ask-user-question-recap.tsx` renders a trailing list named "Your answers". Options and multi labels read as choices, custom text is quoted with line breaks intact, and skipped items read "Skipped", "Dismissed" or "No answer" according to the authoritative outcome.
- `renderer/lib/assistant-message-presentation.ts` and `message-list.tsx` render valid completed `ask_user_question` timeline steps as recaps in place of the generic activity entry. Rune does not implement that mapping in this slice.
- Swift `Models/AidenChat.swift` and `AidenChatFeature.swift` preserve the same shapes, labels and trailing layout. Kotlin `AidenQuestionnaireRecap.kt`, `AidenChat.kt` and `AidenQuestionnaireRecapView.kt` match those outcomes and require a completed question tool step for a recap.

Both native clients were inspected. Their code and shared contracts are unchanged, so no new mobile behavior is credited here. Existing backend mobile results belong to root's separate validation record. A live mapping change still needs root's coordinated contract and native checks.

## Presentation and accessibility

The list uses at most 80% of the current transcript text column, capped at 560px, and aligns to the trailing edge. Cards take that bounded group width to avoid intrinsic long-text overflow. This differs from the reference's individually sized cards and is not a 95% geometry claim. Cards use existing Aiden well/separator tokens, shared card radius and spacing. Question text is secondary; selected answers use medium primary text, custom text uses normal primary text, and unanswered labels use tertiary text. Text is plain and selectable, with no Markdown interpretation or decorative status colors.

The accessibility tree exposes the named list, question/answer list items, item positions and parent list cardinality. Each item names the question and describes its answer. There are no focusable buttons, response handlers or live countdown announcements. The transcript remains scrollable for long content, while the existing composer actions stay in the footer. No authored motion is added, and reduced-motion fixtures retain a complete still state. These checks do not establish VoiceOver, physical IME or native selection fidelity.

## Validation and evidence in progress

The initial pure run passed 7/10. It reproduced a 3.6px long-card overflow, which was corrected by bounding cards to the group width. The other two failures were test-oracle errors: Rune reports cardinality on the list, and `Runtime.elements()` includes cached exiting elements. The corrected replay test independently requires the active accessibility tree to withdraw a removed recap immediately and then checks the settled render; it still rejects real duplicate active recaps.

The final narrow suite passed 10/10 in 0.23s with one build job and one test thread. It also checks that an authoritative recap cannot settle an Unknown response or clear the existing intent. No broad lifecycle suite has run for this slice. Initial load was 7.8 on 18 CPUs after backend iOS work finished.

Long Japanese fixtures emit the pinned renderer's ICU4X missing segmentation-model diagnostic. The input and diagnostic are retained rather than replaced with ASCII. Geometry and static text checks are bounded evidence, not CJK/IME acceptance.

Dedicated offline scenes are `recap-answered`, `recap-dismissed`, `recap-expired` and `recap-long` in the existing ui-parity example. The native capture tool requests both themes and 1200×800/680×560 sizes. The opt-in frozen-f7 reference spec drives actual mock-backed answered, dismissed and 30-second host-expiry outcomes; it does not inject an authoritative result from the UI. The frozen-f7 reference journeys passed 2/2 in 1.5m with no retries and --fail-on-flaky-tests, including the real 30-second deadline in each theme. Owning source/archive and cached app hashes were checked before capture. Final native run `108aebe28a9743a6906b3effb7453ba7` contains 16 captures. Its 64 fixture artifact hashes, source hashes, current binary, receipt and dimensions were independently verified. Twelve reference captures, provenance and original failure/current pass logs are retained under [evidence/ui-question-recap](evidence/ui-question-recap/summary.json). A fresh independent GPT-6.1 Sol/high reviewer found no actionable findings at source `7e8dfdaf133947bb5ae8c309f5db49b963a4d0c3`. Final documentation/evidence scope confirmation follows separately.

```sh
CARGO_BUILD_JOBS=1 cargo test --manifest-path packages/rune-macos/Cargo.toml --locked ui::question_recap::tests -- --test-threads=1
CARGO_BUILD_JOBS=1 cargo build --manifest-path packages/rune-macos/Cargo.toml --locked --example ui-parity
python3 packages/rune-macos/tests/ui-parity/capture-question-recaps-native.py
```

The Runtime tests are collected by the existing Cargo/test:rune path through the imported UI module. Reference Playwright capture files are opt-in under their dedicated config, outside ordinary Electron CI. Root owns manifests and the plan index. README.md and PRODUCT.md shipped-feature claims remain accurate; only the package guide changes to describe synthetic recap scenes. The onboarding gallery is unchanged because no live capability is exposed. No full parity score, live account, installation or release acceptance is claimed.
