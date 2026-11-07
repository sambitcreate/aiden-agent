# Native question visibility

The native question window fallback and the controller's deferred focus request now share `UiState::conversation_interactive()`. Host settings, disconnected or unready local hosts, compact navigation, authentication and open model/workspace/provider pickers block that boundary. A wide layout still shows the conversation when the narrow navigation flag remains set.

Rune's poll transaction cannot read layout or actual focus. The view records its own compact-layout and interactive-conversation result in a private cell, using the same `conversation_visible_at` predicate that chooses conversation rendering. The guard also checks current navigation and overlay state, so a handler that hides the conversation cannot use an earlier positive result. Rune settles its `Cx::layout_size` read during commit. Every changed presentation schedules a follow-up poll through the existing action waker; unchanged rebuilds do not schedule work. Cold focus therefore waits until the mounted view has published its presentation, then requests focus on the following poll.

While the conversation is hidden or covered, the controller clears only its ephemeral `question_focus_binding`. It preserves the question, admission, selections, custom drafts, target authority and durable response state. Returning to the same Ready binding can then request `focus_if_unfocused("question-options")`; the reviewed Rune implementation preserves an eligible search, sidebar, editor or picker focus owner. Focus requests neither select nor submit an answer. Existing recommended defaults stay selected.

The main window applies the same boundary to its question fallback and Send, New chat and Refresh shortcuts. This also closes the existing hidden-composer Command-Return path through compact navigation. No input styling, SDK source, dependency, ledger, transport or installed application changes belong to this fix.

## Behavioral evidence

`build/rune-question-visibility/red.log` records three genuine Runtime failures before the production fix: Host settings and compact navigation published a hidden question intent, and a Ready question arriving in settings lost its focus request before returning to conversation. The tests use the public native controls and the actual main-window key callback, without opening an OS window or contacting a service.

`build/rune-question-visibility/green.log` records all six visibility tests passing. They cover both hidden question paths, deferred admission and same-binding return, wide resize with the narrow flag retained, visible recommended-answer submission, hidden composer draft/shortcuts, workspace picker ownership and the no-focus window fallback behind it, and bounded presentation wakes. The picker normally restores native modal focus; its extra fallback check calls the real window hook through a Runtime non-key transaction with no focused-key snapshot.

`build/rune-question-visibility/focus.log` records all three existing controller focus tests passing, including cold mount, admission, search preservation, removed-custom-editor recovery, matching keyboard/accessibility focus and unchanged answer/submission invariants. The focus fixture commits its initial view before the assertion poll to model the scheduled follow-up.

Commands ran serially with one Cargo build job and default test threading:

```sh
cargo test --manifest-path packages/rune-macos/Cargo.toml --locked -j1 question_visibility -- --nocapture
cargo test --manifest-path packages/rune-macos/Cargo.toml --locked -j1 question_focus -- --nocapture
```

Root owns the full suite, rebuilt composition fixture, independent review, documentation index integration and delivery. These focused tests do not establish packaged-app acceptance, VoiceOver behavior or installed build 3 parity.
