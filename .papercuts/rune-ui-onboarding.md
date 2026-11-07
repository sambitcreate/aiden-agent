# Rune onboarding UI papercuts

- 2026-11-07: Batched source reads exceeded the output budget and hid an SDK verification result. Re-ran verification alone, verified true. Keep source reads bounded by symbol and state.
- 2026-11-07: Guessed parity wrapper and workspace component paths were absent. Use the tracked file inventory before opening related files.
- 2026-11-07: This lane has no node_modules, so host TypeScript invocation failed before any test ran. Type-check succeeded inside the owned Cua Space using the installed frozen harness dependencies.
- 2026-11-07: First successful reference run retained transient fault/success toasts in later clean states. Added explicit disappearance assertions and published a second immutable run after the full journey passed. The original artifacts remain unchanged.
- 2026-11-07: Headless Runtime tests initially clicked newly inserted auth controls at virtual time zero, while Rune's reduced-motion opacity fade still excluded them from hit testing. Tests now use the reference's declared 300 ms settled comparison time before one click, with no retry. Direct external state replacement also requires Runtime.invalidate before checking its new tree.
- 2026-11-07: Independent review found old auth editor/radio callbacks and queued pointer actions could outlive the onboarding cover. Added common live edit checks and a recovery-only dispatch whitelist, with behavioral retained-control tests. Also removed a later-profile-edit promise absent from the native app.
