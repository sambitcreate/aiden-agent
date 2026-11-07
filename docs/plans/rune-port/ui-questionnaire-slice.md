# Synthetic native questionnaire slice

2026-11-06. UI lane B began at accepted documentation checkpoint `145c1c9f5`, with production source still at `068121efa`. Root's D018/D019 assignment authorizes presentation, drafts and intent types in synthetic fixtures only. Root owns the production daemon/controller/transport, authority, durable receipts and eventual exposure. This slice does not change those modules, manifests, permissions or the installed app.

## Presentation and intent boundary

`ui.rs` imports the local `ui_question.rs` module. `UiState.pending_question` holds a validated `QuestionnaireState`. The controller/fixture supplies `QuestionPrompt` with opaque `binding`, distinct `prompt_id`, optional display-only `expires_at` and one to four questions. Each question has its header, text, single/multi mode and two to five raw-label/description options. `QuestionAnswer` has typed Option, Multi and Custom variants with a question index. Raw labels, including a recommended suffix, remain answer identity.

`set_pending_question` validates bounds before installation. Binding, prompt ID or content changes reset answers, custom drafts and editor focus. An identical prompt refresh may preserve drafts while changing the passed display state. Recommended single/all-multi choices start selected, without dispatching. Option selection/toggling clears that question's custom answer draft. Custom drafts persist across tabs and Escape, and committed custom text is trimmed and bounded to 4,000 Unicode codepoints as assigned by root. The controller still owns authoritative grammar validation and serialization.

`UiAction::SubmitQuestion { binding, prompt_id, cancelled, answers }` is an intent. Skips and empty multi choices are omitted; Close has cancellation and no answers. UI dispatch checks binding, prompt identity, answer validity and display eligibility, then enters Loading to debounce further gestures. It creates no request key or durable receipt. Unknown cannot submit or Close. An authoritative controller must retain the immutable original attempt across UI replacement/relaunch; changing the selection cannot reuse its key/body identity or bypass ambiguity with a new key. See [the accepted boundary proposal](ui-response-boundary-proposal.md).

A guarded `question::unfocused_key` helper is connected only to the synthetic example AppSpec and test Runtime. Rune element handlers receive no keys when no control has focus, so root must separately assign any production AppSpec hook. The fallback admits only explicit handled keys for a current Ready question with no focused control or active custom editor/composition. It creates no focus or automatic submission and never steals a live control's keys.

Only synthetic example/test setup calls the setter. The existing production controller does not populate questionnaire state or handle the intent. Its wildcard remains unchanged. No live capability is advertised, and the normal chat path remains unchanged when pending_question is absent. A pending question replaces the composer and blocks ordinary Send. Global Stop remains a separate action when the run is busy.

## Interaction and states

Native tabs support Left/Right/Home/End. Digits choose/toggle options outside text entry. Enter on an unselected single-choice row selects it; Enter on a selected row commits. Multi-choice Enter/Space toggles. Command/Control-Enter commits the current answer, advancing until the last question and submitting only there. Escape skips the current question; Close dismisses the questionnaire. Custom Enter commits trimmed text; Shift-Enter inserts a line; Escape leaves custom editing without discarding the draft. Composition Return/Escape remain with Rune's input method, and custom handlers also check TextEdit.preedit.

Ready, Loading, Disabled, Expired and Unknown are controller-provided display states. Non-ready states disable response changes, including Close. Expiry is metadata, with no UI timer, deadline settlement or invented timeout outcome. Follow-up is explicitly disabled until an authorized route exists. Unknown displays uncertainty and asks for host confirmation without retrying.

The card uses existing Aiden theme tokens, the shared composer surface and action radii. Choices use semantic selection fill without decorative borders. Text entry has caret/selection focus, and non-text controls keep neutral keyboard rings. The content region scrolls within a bounded card so actions remain outside the scroll area. No authored animation is added; reduced-motion fixtures have a complete still state.

Rune supplies roles, labels, descriptions, selected/checked state, disabled actions, status live regions and set positions. Its API does not expose browser-style tab/panel ID relationships or a general imperative focus request for non-text controls. Focus groups and documented return-focus markers implement tab/option transitions; explicit custom entry uses TextEdit focus requests. Returning to a drafted question through the tab bar preserves tab focus. Actual first-mount option focus remains OPEN for platform/controller integration. A Runtime flow starts with a genuinely focused chat composer, mounts the question and records that no control is focused afterward. Fixture keyboard fallback handles explicit keys in that state, but does not close the focus/VoiceOver gap. Root explicitly accepted this bounded limitation and retained the live-exposure gate. Accessibility tree checks are not VoiceOver or physical IME acceptance.

## Validation and review status

After normal merging accepted `45534bc4f` at `06a8d342a`, 14 focused tests passed. Fresh independent GPT-6.1 Sol/high review found three P2 issues. Custom edits retained an earlier Option answer after Escape/tab navigation; the new gesture-to-intent regression reproduced the incorrect Option, then passed after edits immediately synchronized trimmed Custom answers or removed blanks. Custom typing is capped at 4,000 Unicode codepoints. A second fix preserves tab focus when an existing custom draft remounts. Composition tests now assert that preedit text does not enter the answer payload.

The third finding, automatic initial option focus, remains an explicit OPEN integration gate. Root approved the guarded fixture AppSpec fallback without representing it as actual focus parity. The composer-to-question flow test records the real empty-focus state. An initial draft of that test selected an unrelated input; it now locates and verifies the actual composer editor before mounting the question.

Current focused result is 17/17 passing with one Cargo build job and one test thread, 1.29s runtime. The earlier full pre-merge 72/72 result is distinct and is not a full-current-77-test claim. Root requested no full process/lifecycle rerun during resource contention. Historical digit-focus RED, invalid oversized long-content fixture, custom-answer RED and earlier passing logs are retained under evidence/ui-questionnaire/validation. No retry or deadline weakening was used.

Exact frozen f7 was rebuilt in the lane's disposable Cua Space from the retained exact source archive, SHA-256 `e2c0b5ef4167832b9f28186cc51e2b1d165289a37a5baff5599b1de24de7637f`. The new opt-in reference spec type-checked and passed 2/2 theme journeys in 55.3s with `--fail-on-flaky-tests` and no retries. Twelve Ready/Multi/Custom captures cover light/dark and 1200×800/680×560. Source/tool/result hashes and retained PNG/metadata/ARIA are in evidence/ui-questionnaire/reference-f7dc35c0. Reference runs use the mock provider, never live accounts. They are opt-in, not ordinary Electron CI.

The native example built incrementally with one job in 6.62s. Final source-hashed native captures and fresh reviewer confirmation of the fixes are pending. Paired captures compare questionnaire states only. The reference has live synthetic tool activity while Rune uses static synthetic history, and native header/footer/card height/selection treatment still differ. No score is assigned. Rust behavioral tests live in the imported UI module and the existing Cargo/test:rune path collects them without manifest edits.

```sh
CARGO_BUILD_JOBS=2 cargo test --manifest-path packages/rune-macos/Cargo.toml --locked ui::question::tests
CARGO_BUILD_JOBS=2 cargo build --manifest-path packages/rune-macos/Cargo.toml --locked --example ui-parity
python3 packages/rune-macos/tests/ui-parity/capture-questions-native.py
# Individual scene:
packages/rune-macos/target/debug/examples/ui-parity --scene questions --theme light --size 680x560 --scale 1 --at 1 --reduced-motion --snap /tmp/rune-question.png --tree /tmp/rune-question.json
```

README.md and PRODUCT.md were checked; their shipped prototype descriptions remain accurate because synthetic presentation does not enable live question responses. The package README now distinguishes fixture scenes from the supported feature set. The plan index and onboarding gallery remain root-owned and unchanged; no durable shipped capability or plan status changed. Shared/native contracts still require root's coordinated validation when production response wiring is implemented. No full parity score, live account, accessibility, release or installation acceptance is claimed.
