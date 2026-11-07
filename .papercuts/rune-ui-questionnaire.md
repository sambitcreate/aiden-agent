# Rune questionnaire papercuts

- The pinned Rune API has no general imperative focus request for non-text controls. Use focus groups, selected items and return-focus hooks; verify keyboard transitions rather than claiming browser ARIA/focus equivalence.
- Rune's text model exposes preedit and the runtime reserves composition Return/Escape before callbacks. Custom editor callbacks still guard preedit; real platform IME/VoiceOver acceptance remains separate.
- Initial compile caught unsupported shorthand padding and ScrollSpec::default. The adapter now uses existing px/py methods and explicit scroll policy.
- A digit-selection interaction test reproduced lost non-text focus after row replacement. A zero-size return-focus marker scoped to the stable questionnaire restores the selected option; keep this interaction covered.
- Shared host load rose above 319 on 18 CPUs during validation. Full Rust still passed 72/72 in 49.98s with no retries or deadline changes. Root requested a new heavy-work hold; retain existing runs and continue source review only until released.
- Fresh review reproduced stale Option submission after custom typing and Escape. Synchronize trimmed Custom answers on every edit and clear blank answers; retain the gesture-to-intent RED/GREEN.
- TextEdit focus requests outrank tab focus. Roving into a drafted question must not request editor focus; only explicit custom entry does.
- Rune El.on_key is not called with no focused control. Fixture fallback requires AppSpec/Runtime.on_key; production hook and real initial focus remain root integration gates.
- Native capture correctly rejected a partial custom string: Rune script typing defaults to 35ms per character and outlasted the 1s still. Set the fixture typing interval to 10ms so the full synthetic answer arrives before the unchanged settle time. Failed stage retained; no assertion or timeout weakened.
- Paired visual review found the focused custom input only16/64px visible below the bounded options scroll. Reveal the full editor well on explicit open and input growth; an existing minimum-window test now requires all64px visible. Preserve the clipped run as before evidence.
- Root source investigation found a supported composer handoff despite no generic focus request API: attach focus_return to the actual outgoing composer subtree. Its target can appear only in the new tree. Runtime RED/GREEN proves selected-option focus and preserved sidebar focus; cold mount remains unresolved.
- Verbatim Cargo logs contain trailing blank lines, producing seven evidence-only git diff --check warnings. Preserve raw logs and report the exception; source/authored docs checks remain clean.
