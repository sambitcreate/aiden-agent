# Unapplied Rune focus-request patch

2026-11-06. Root authorized a reviewable framework patch artifact after the D024 composer handoff investigation. The initial artifact checkpoint `dc258643d` was source-only. Root later authorized isolated SDK author validation: all 18 focus tests and both unchanged blur tests now pass. The patch remains unapplied to Aiden, with no dependency pin or manifest change; independent review and Aiden integration/native acceptance remain open.

## Artifact and provenance

- Patch: [`packages/rune-macos/patches/rune-focus-request.patch`](../../../packages/rune-macos/patches/rune-focus-request.patch).
- Base: official `anomalyco/rune` commit `781e2b6d87cd5f32d6f4365956fad4baaf24ee50`, exactly the existing Aiden `rune` and `rune-kit` pin.
- SHA-256: `a32fa514fd9ae3fb2a297efe1a8d6cef6a368ca6d3e233776c92496c359cf890`.
- Changes: framework `Tx` API, focus request ordering/resolution, frame routing boundaries, README API documentation, and 18 integration tests in `crates/rune/tests/tx_focus.rs`. Existing `tx_blur.rs` is unchanged.
- License: Rune's MIT license, `Copyright (c) 2026 Anomaly`. Preserve the complete upstream `LICENSE`, other existing notices, and attribution when materializing or distributing patched source/binaries. This artifact contains a diff, not a vendored framework copy.

Work was prepared from a `git archive` of the exact base into `/tmp/aiden-rune-focus-6_d4i0w3`. That private temporary checkout is disposable. The official Cargo Git checkout was read only and remains unmodified. The temporary Git base includes only files necessary to generate this diff; the header's official base commit is the source authority. Blank patch context lines omit the otherwise trailing prefix space; strict Git forward/reverse application and exact postimages were verified after that normalization.

## Why the current API is insufficient

Pinned [`Runtime::set_focus`](https://github.com/anomalyco/rune/blob/781e2b6d87cd5f32d6f4365956fad4baaf24ee50/crates/rune/src/runtime/input/focus.rs#L168) is internal. `El::focusable`, `focus_selected`, and `focus_group` declare behavior; they do not establish initial focus. [`sync_follows`](https://github.com/anomalyco/rune/blob/781e2b6d87cd5f32d6f4365956fad4baaf24ee50/crates/rune/src/runtime/input/focus.rs#L474) requires focus already inside a selection-following group. The public [`Runtime::accessibility_action`](https://github.com/anomalyco/rune/blob/781e2b6d87cd5f32d6f4365956fad4baaf24ee50/crates/rune/src/a11y/actions.rs#L118) is a test entry point, and production App callbacks do not receive mutable Runtime access.

The supported UI-only D024 handoff remains useful. An outgoing focused composer carrying `.focus_return("question-options")` can resolve the selected/first focusable descendant in the new question tree. The target need not have existed previously. That behavior comes from pinned [`sync_requested_focus`](https://github.com/anomalyco/rune/blob/781e2b6d87cd5f32d6f4365956fad4baaf24ee50/crates/rune/src/runtime/input/focus.rs#L215). It covers the composer-removal transition, not a cold mount, an unrelated focused control, or every replacement binding. UI lane owns its actual RED/GREEN evidence; this artifact does not claim that evidence.

Official upstream was checked during this investigation. The default branch `dev` was at [`2d6a38e654b055b2a24d6ee43d0bc0281b7d712a`](https://github.com/anomalyco/rune/commit/2d6a38e654b055b2a24d6ee43d0bc0281b7d712a), 49 commits after the pin. Fetched Tx, Cx and focus implementation still lack a generic setter/autofocus. [Issue #173](https://github.com/anomalyco/rune/issues/173) is open with zero comments and proposes `Tx::focus` and `El::autofocus`; it is not an accepted API. The [exact comparison](https://github.com/anomalyco/rune/compare/781e2b6d87cd5f32d6f4365956fad4baaf24ee50...2d6a38e654b055b2a24d6ee43d0bc0281b7d712a) includes unrelated rendering, key, Windows, web, toolchain, and dependency changes. Upgrading that snapshot does not resolve this gap. This is a dated verification, not a claim about later upstream heads.

## API and ordering

`Tx::focus(key)` requests focus after the new view commits. It focuses an eligible directly named control, otherwise the selected/first eligible descendant of the named container. Keys and key paths follow the existing selector rules. Binding-specific key paths are the caller's responsibility. A focus request never activates a control or submits an answer.

`Tx::focus_if_unfocused(key)` uses the same resolution, but checks actual eligible Runtime focus after normal text-input requests, removal restoration, and modal handling. It is ignored when another eligible control already owns focus. A live offscreen virtual editor keeps its keyboard too. This is the intended option for a controller poll installing a validated current question without taking focus from a search field or sidebar control. An existing composer return marker may already have focused the selected option; the conditional request then does nothing.

The last explicit `focus`, `focus_if_unfocused`, or `blur` request wins within a Tx and when different handler/update transactions merge. The request is consumed at the next input routing boundary or at the end of the frame after its new view commits. Ignored conditional requests and invalid targets are spent, so a later mount or blur cannot replay them. Normal declarative text focus and removal restoration run even when the explicit target is invalid. A valid unconditional request overrides their result. `blur` retains its immediate latching behavior and does not suppress a newly mounted field's declarative focus request.

The resolver rejects exiting/unmounted target nodes, zero-size or hidden controls, disabled/a11y-hidden controls or ancestors, inert subtrees, and controls outside the active modal. It does not materialize unbuilt virtual rows, automatically scroll, request OS window activation, add `El` autofocus, or change the key-handler-only `Tx::focused()` contract. Public conditional requests are imperative commands, not a durable binding authority check.

Editor focus and preedit changes use the existing internal `set_focus` path. If that changes editor state, one immediate remeasurement updates caret/view state before the host publishes the frame. Resolution runs again after that measurement to avoid reviving a removed node and to preserve the explicit target over selection-following group normalization. This path needs behavioral execution and independent review before application.

## Poll integration constraint

Pinned [`Runtime::transaction`](https://github.com/anomalyco/rune/blob/781e2b6d87cd5f32d6f4365956fad4baaf24ee50/crates/rune/src/runtime/frame.rs#L244) leaves `Tx.focused` at its default `None`. Both the [visible poll](https://github.com/anomalyco/rune/blob/781e2b6d87cd5f32d6f4365956fad4baaf24ee50/crates/rune/src/runtime/frame.rs#L420) and hidden poll use that constructor. Only [`route_key`](https://github.com/anomalyco/rune/blob/781e2b6d87cd5f32d6f4365956fad4baaf24ee50/crates/rune/src/runtime/input/keys.rs#L9) populates the focused-key snapshot. A poll must not interpret `tx.focused().is_none()` as evidence that the UI has no focused control.

Root's eventual `AppSpec.poll` / `controller::poll` integration can issue `focus_if_unfocused` when it installs a new validated current binding and returns that the view changed. The control may be absent from the old tree. The request resolves atomically against the new eligible Runtime state. Repeated refreshes should not reissue the request. This artifact changes no controller, production AppSpec, transport, authority, response journal, or Aiden UI.

## Accessibility

Rune already puts the retained focus into [`TreeUpdate.focus`](https://github.com/anomalyco/rune/blob/781e2b6d87cd5f32d6f4365956fad4baaf24ee50/crates/rune/src/a11y/tree.rs#L209). Its [macOS adapter](https://github.com/anomalyco/rune/blob/781e2b6d87cd5f32d6f4365956fad4baaf24ee50/crates/rune/src/a11y/macos.rs#L31) updates AccessKit and raises queued events. The pinned local AccessKit macOS 0.27.2 implementation emits `NSAccessibilityFocusedUIElementChangedNotification` when tree focus moves, at `src/event.rs:133-136,319-324`. No separate AppKit element-focusing mechanism is added. Tests compare the committed focused element with the AX focused node's author identifier. That is not VoiceOver cursor/speech or physical IME acceptance.

## Source-only checkpoint and authorized validation

The initial `dc258643d` source-only checkpoint completed these checks: exact base bytes for every modified existing file; Rust syntax parsing of all six changed Rust files through an already installed rustfmt binary, with stdout discarded and no file rewriting; `git diff --check`; independent forward/reverse patch application and exact postimage comparison. No Cargo command, framework compiler, dependency download, window opening, or behavioral test ran at that initial checkpoint.

The 18 authored tests cover cold no-focus mount, focused-composer handoff, already queued Enter reaching the new question, selected descendant choice, no auto-activation, ordinary refresh without focus theft, replacement bindings and stale paths, missing target not replaying, disabled/inert/hidden/zero-size targets, modal ownership, valid/invalid requests alongside declarative editor focus, last explicit request across updates/handlers, unchanged immediate blur behavior, custom-editor preedit, AX focused identifier, poll commands, conditional preservation of another control, and conditional requests following normal composer restoration. They were uncompiled and unexecuted at the initial checkpoint; the authorized run below supersedes that validation status.

After root authorized resources, the exact selected tests ran from the retained isolated source tree with existing Homebrew Cargo/rustc 1.99.1, one build job, and the dedicated target directory. The initial offline full metadata check failed on uncached optional `dioxus-devtools` index metadata. Root then authorized ordinary official registry fetching with `--locked`; the focused target fetched 11 exact locked archives and compiled. No `cargo update`, new source, toolchain installation, SDK lock edit, Aiden compilation, example or full workspace test ran. A later `--no-deps --locked --offline` workspace metadata read succeeded.

The first compile found a fixture API error, `.inert(true)` instead of the pinned `.inert()`. After that correction, 17 of 18 tests passed. The binding-replacement fixture had omitted the keyed `options` ancestor from its setup/stale selectors, so it never established the old focus it expected to restore. The corrected selector is `question-0/options/first`, with an added initial-focus precondition and the original restoration assertion intact. That exact case then passed 1/1 with 17 filtered. These corrections change only the new test fixture; production patch logic is unchanged from the source-only checkpoint.

Final author result: `tx_focus` **18 passed, 0 failed, 0 ignored, 0 filtered**, 0.09 s. Unchanged `tx_blur` **2 passed, 0 failed, 0 ignored, 0 filtered**, 0.01 s. Final incremental build took 4.05 s. No timeouts, retries or assertions were weakened. Retain the first compiler error, 17/18 failure, corrected-case run and final GREEN under ignored `build/rune-focus-sdk-validation/`:

- `tx-focus-first.log`
- `tx-focus-after-api-fix.log`
- `tx-focus-binding-fix.log`
- `tx-focus-final.log`
- `workspace-metadata-no-deps.json`

Exact final command, executed from `/tmp/aiden-rune-focus-6_d4i0w3`:

```sh
CARGO_BUILD_JOBS=1 \
CARGO_TARGET_DIR=/Users/sambitbiswas/.codex-workspaces/worktrees/rune-port-platform/aiden-macos/build/rune-focus-sdk-target \
RUSTC=/opt/homebrew/bin/rustc \
/opt/homebrew/bin/cargo test --manifest-path crates/rune/Cargo.toml \
  --locked --offline -p rune --test tx_focus --test tx_blur \
  --features native-file-dialog -- --test-threads=1
```

The initial fetch/build used the same variables and `--test tx_focus` without `--offline`; later runs were offline. The corrected-case command added `binding_replacement_resolves_the_new_key_and_never_revives_the_removed_path -- --exact --test-threads=1` to that single target.

Rune's enabled features were its defaults (`accessibility`, `dbus`, `embedded-fonts`, `metal-backend`, `ogg-audio`, `svg`) plus `native-file-dialog`, matching Aiden's direct Rune feature declaration. No `hot`, `frame-profile`, or `macos-background-cursor` feature was added. Rune Kit/markdown and the Aiden crate were not compiled. The unchanged original SDK lock SHA-256 before and after validation is `36be4587067bf06dcd01fcc117668dcf89e960d9c18f4f4247635cd4835994ea`.

SDK versions include AccessKit 0.25.2, its macOS adapter 0.27.2, wgpu 30.0.1, rfd 0.17.2, taffy 0.15.0, cc 1.9.0, ICU segmenter 2.3.0 and uuid 1.28.0. Aiden's separate lock currently has the same first four versions, but taffy 0.15.1, cc 1.11.1, ICU segmenter 2.4.0 and uuid 1.29.0. Feature matching and SDK author GREEN therefore do not prove Aiden's resolved dependency graph or integration. Aiden's lock was only read and remains unchanged by this work.

Selected `tx_focus` test names:

```text
a_new_modal_rejects_an_outside_request_but_accepts_its_own_control
binding_replacement_resolves_the_new_key_and_never_revives_the_removed_path
blur_keeps_its_existing_immediate_behavior_and_new_editor_requests_still_run
conditional_binding_replacement_ignores_removed_focus_and_uses_only_the_new_tree
conditional_focus_runs_after_a_new_declarative_editor_request
conditional_handoff_respects_composer_return_focus_and_last_explicit_request
conditional_poll_mount_focuses_only_without_an_existing_control_and_never_replays
conditional_requests_reject_ineligible_targets_without_suppressing_normal_modal_focus
custom_editor_composition_is_preserved_by_refresh_and_cleared_by_explicit_handoff
focus_only_update_requests_a_frame_and_does_not_steal_focus_on_refresh
focused_composer_handoff_and_queued_key_reach_the_new_question
ineligible_targets_do_not_move_keyboard_or_accessibility_focus
invalid_target_allows_a_new_declarative_editor_and_valid_target_overrides_it
last_explicit_request_wins_within_and_between_updates
missing_target_is_consumed_before_a_later_mount
no_focus_mount_picks_selected_descendant_without_activation_then_routes_enter
poll_can_focus_a_control_mounted_by_its_update_but_cannot_query_current_focus
separate_handlers_in_one_frame_merge_focus_then_blur_in_order
```

The two unchanged regressions are `a_submit_handler_blurs_its_field` and `an_update_blurs_and_asks_for_a_frame`. Next gates are fresh independent patch review, relevant existing focus/modal/a11y and text-input suites as root authorizes, portable dependency delivery, and Aiden integration validation. Native VoiceOver, physical IME, packaged app and CI acceptance remain separate gates.

## Portable Cargo delivery choices, not implemented

Prefer a deterministic build-local materialization step followed by a reviewable Cargo `[patch]` configuration. The step must verify the original Git commit, patch SHA-256 and complete upstream license, create a fresh source tree outside the global Cargo cache, apply the patch without fuzz or fallback, and emit a source receipt. It must run before Cargo dependency resolution, not from an Aiden `build.rs` after dependencies have been selected.

Keep the existing original `rev` values as the baseline declaration, and explicitly override both `rune` and `rune-kit` to the same materialized source root so their sibling path dependencies stay coherent. Cargo supports patching Git-source URLs, transitive patches, and patches supplied by configuration. A generated local config must be passed consistently to every developer, test, CI and release Cargo invocation. Lockfile changes and resolved package IDs must be reviewed and `--locked` builds must prove the patch was used. See the official [dependency override reference](https://doc.rust-lang.org/cargo/reference/overriding-dependencies.html#the-patch-section) and [configuration reference](https://doc.rust-lang.org/cargo/reference/config.html#patch).

A second option is an immutable reviewed fork commit derived from the exact original pin plus this patch, with both crates sourced coherently from that fork. That simplifies Cargo's source provenance but requires a new network source/revision and explicit approval for publication and pin changes. Record the original upstream base, patch hash, fork commit, and resulting lockfile. Neither option is implemented here. A whole framework vendor import would add review and maintenance cost beyond this assignment.

For either later delivery, preserve existing offline notices and add the patch/base provenance to the shipped third-party notice and source receipt. The current `generate-notices.py:83-91` ascends to a workspace license only for Git-source packages. A local path override has no Git source in Cargo metadata, so the later packaging change must explicitly supply verified upstream license/provenance for materialized workspace crates; otherwise packaging must fail. Its inventory must identify modified Rune source instead of presenting the original unmodified archive as the complete corresponding source. CI must reconstruct from a clean checkout without edits under `~/.cargo/git/checkouts`, verify patch application and resolved sources, run the framework tests and Aiden's relevant tests, and validate release notices/packaging against the reconstructed source. Cache keys must include the original base and patch hash. Removing or upgrading the patch requires fresh API/behavior validation rather than silently dropping it.

README.md, PRODUCT.md and the Rune package README were checked for affected shipped-behavior claims. This unapplied artifact changes none. The plan inventory, production source, dependency manifests/locks, packaging scripts and installed app remain root-owned and unchanged by this work.
