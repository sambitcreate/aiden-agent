# Synthetic native questionnaire slice

2026-11-06. UI lane B began at accepted documentation checkpoint `145c1c9f5`, with production source still at `068121efa`. Root's D018/D019 assignment authorizes presentation, drafts and intent types in synthetic fixtures only. Root owns the production daemon/controller/transport, authority, durable receipts and eventual exposure. This slice does not change those modules, manifests, permissions or the installed app.

## Presentation and intent boundary

`ui.rs` imports the local `ui_question.rs` module. `UiState.pending_question` holds a validated `QuestionnaireState`. The controller/fixture supplies `QuestionPrompt` with opaque `binding`, distinct `prompt_id`, optional display-only `expires_at` and one to four questions. Each question has its header, text, single/multi mode and two to five raw-label/description options. `QuestionAnswer` has typed Option, Multi and Custom variants with a question index. Raw labels, including a recommended suffix, remain answer identity.

`set_pending_question` validates bounds before installation. Binding, prompt ID or content changes reset answers, custom drafts and editor focus. An identical prompt refresh may preserve drafts while changing the passed display state. Recommended single/all-multi choices start selected, without dispatching. Option selection/toggling clears that question's custom answer draft. Custom drafts persist across tabs and Escape, and committed custom text is trimmed and bounded to 4,000 Unicode codepoints as assigned by root. The controller still owns authoritative grammar validation and serialization.

`UiAction::SubmitQuestion { binding, prompt_id, cancelled, answers }` is an intent. Skips and empty multi choices are omitted; Close has cancellation and no answers. UI dispatch checks binding, prompt identity, answer validity and display eligibility, then enters Loading to debounce further gestures. It creates no request key or durable receipt. Unknown cannot submit or Close. An authoritative controller must retain the immutable original attempt across UI replacement/relaunch; changing the selection cannot reuse its key/body identity or bypass ambiguity with a new key. See [the accepted boundary proposal](ui-response-boundary-proposal.md).

Only synthetic example/test setup calls the setter. The existing production controller does not populate questionnaire state or handle the intent. Its wildcard remains unchanged. No live capability is advertised, and the normal chat path remains unchanged when pending_question is absent. A pending question replaces the composer and blocks ordinary Send. Global Stop remains a separate action when the run is busy.

## Interaction and states

Native tabs support Left/Right/Home/End. Digits choose/toggle options outside text entry. Enter on an unselected single-choice row selects it; Enter on a selected row commits. Multi-choice Enter/Space toggles. Command/Control-Enter commits the current answer, advancing until the last question and submitting only there. Escape skips the current question; Close dismisses the questionnaire. Custom Enter commits trimmed text; Shift-Enter inserts a line; Escape leaves custom editing without discarding the draft. Composition Return/Escape remain with Rune's input method, and custom handlers also check TextEdit.preedit.

Ready, Loading, Disabled, Expired and Unknown are controller-provided display states. Non-ready states disable response changes, including Close. Expiry is metadata, with no UI timer, deadline settlement or invented timeout outcome. Follow-up is explicitly disabled until an authorized route exists. Unknown displays uncertainty and asks for host confirmation without retrying.

The card uses existing Aiden theme tokens, the shared composer surface and action radii. Choices use semantic selection fill without decorative borders. Text entry has caret/selection focus, and non-text controls keep neutral keyboard rings. The content region scrolls within a bounded card so actions remain outside the scroll area. No authored animation is added; reduced-motion fixtures have a complete still state.

Rune supplies roles, labels, descriptions, selected/checked state, disabled actions, status live regions and set positions. Its API does not expose browser-style tab/panel ID relationships or a general imperative focus request for non-text controls. Focus groups and documented return-focus markers implement tab/option transitions; custom fields use TextEdit focus requests. Accessibility tree checks are not VoiceOver or physical IME acceptance.

## Validation in progress

The first 12 focused behavioral tests passed, including real Runtime keyboard/composition events and accessibility metadata. The full pre-merge suite passed 72/72 in 49.98s, without rerun or deadline changes, during high host load. A later 14-case run passed 13; its new long-content fixture accidentally exceeded the 1,000-character question bound and correctly failed validation before layout. The fixture is corrected; its rerun and final exact-head verification await root's resource hold. No green claim is made for that later tree yet.

The digit-selection test first reproduced lost focus after selecting a row. A documented zero-size return-focus marker scoped to the stable questionnaire restores the selected option; the 12-case run includes that correction. Compilation also caught unsupported padding shorthand and a nonexistent ScrollSpec default; both adapters now use the installed Rune API.

The offline example was built with two Cargo jobs. An initial light 680×560 render was inspected, with actions on screen. Final source-hashed captures, exact-f7 paired question states and fresh independent GPT-6.1 Sol/high review are pending. The opt-in `questions-reference.config.ts` and `questions-reference.spec.ts` capture Ready, Multi and Custom reference states in the lane's Cua Space, using only the mock provider. They do not run in ordinary Electron CI. Rust tests live in the imported UI module and are collected by the existing Cargo/test:rune path without manifest edits.

```sh
CARGO_BUILD_JOBS=2 cargo test --manifest-path packages/rune-macos/Cargo.toml --locked ui::question::tests
CARGO_BUILD_JOBS=2 cargo build --manifest-path packages/rune-macos/Cargo.toml --locked --example ui-parity
packages/rune-macos/target/debug/examples/ui-parity --scene questions --theme light --size 680x560 --scale 1 --at 1 --reduced-motion --snap /tmp/rune-question.png --tree /tmp/rune-question.json
```

README.md and PRODUCT.md were checked; their shipped prototype descriptions remain accurate because synthetic presentation does not enable live question responses. The package README now distinguishes fixture scenes from the supported feature set. The plan index and onboarding gallery remain root-owned and unchanged; no durable shipped capability or plan status changed. Shared/native contracts still require root's coordinated validation when production response wiring is implemented. No full parity score, live account, accessibility, release or installation acceptance is claimed.
