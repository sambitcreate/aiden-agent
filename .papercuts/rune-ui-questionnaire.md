# Rune questionnaire papercuts

- The pinned Rune API has no general imperative focus request for non-text controls. Use focus groups, selected items and return-focus hooks; verify keyboard transitions rather than claiming browser ARIA/focus equivalence.
- Rune's text model exposes preedit and the runtime reserves composition Return/Escape before callbacks. Custom editor callbacks still guard preedit; real platform IME/VoiceOver acceptance remains separate.
- Initial compile caught unsupported shorthand padding and ScrollSpec::default. The adapter now uses existing px/py methods and explicit scroll policy.
- A digit-selection interaction test reproduced lost non-text focus after row replacement. A zero-size return-focus marker scoped to the stable questionnaire restores the selected option; keep this interaction covered.
- Shared host load rose above 319 on 18 CPUs during validation. Full Rust still passed 72/72 in 49.98s with no retries or deadline changes. Root requested a new heavy-work hold; retain existing runs and continue source review only until released.
