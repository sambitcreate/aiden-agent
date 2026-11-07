# Unapplied Rune focus request artifact

2026-11-06. Root authorized only a patch artifact against official Rune `781e2b6d87cd5f32d6f4365956fad4baaf24ee50`, not Aiden dependency integration. Files: `packages/rune-macos/patches/rune-focus-request.patch` and `docs/plans/rune-port/rune-focus-request.md`. Preparation used an isolated `/tmp` source archive; global Cargo Git source remained untouched.

Adds one-shot `Tx::focus` and root-requested `Tx::focus_if_unfocused`, ordered with existing immediate blur. Resolve against the new committed eligible tree; invalid or ignored requests are consumed after normal declarative/restoration handling. Poll `Tx::focused()` is always None at the pin, so it cannot guard against stealing another control's focus. The conditional API checks actual Runtime focus and retains a live offscreen virtual editor.

18 framework behavioral tests authored, syntax/applicability checks only. Compilation/test execution waits for root resource authorization; no passed behavior or VoiceOver claim. No Aiden source, manifest, pin, lockfile, production AppSpec/controller, package or installation change. Root owns future review, application and Cargo provenance/notices/CI delivery. Existing composer `focus_return` can independently close one handoff case; cold mount and full integration remain gated until the framework change is reviewed/applied/verified.


## Authorized SDK author validation

Root subsequently authorized one isolated 1.99.1 SDK validation phase with one job, a dedicated target and original SDK lock enforced. Ordinary exact-locked official registry fetching resolved the initial offline index gap. Two new-fixture corrections were required: `.inert()` API shape, and a complete `question-0/options/first` selector plus explicit setup-focus precondition. Production focus logic stayed unchanged. Final tx_focus18/18 and unchanged tx_blur2/2 passed. SDK lock remained36be4587067bf06dcd01fcc117668dcf89e960d9c18f4f4247635cd4835994ea. Match Aiden's default Rune features plus native-file-dialog, but note its separate transitive lock versions differ. Raw error/failure/GREEN logs remain under ignored build/rune-focus-sdk-validation/. Patch is still unapplied; review, delivery, Aiden integration and native acceptance remain open.
