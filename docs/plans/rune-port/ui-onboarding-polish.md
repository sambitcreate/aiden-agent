# Bounded onboarding polish

This follow-up preserves the reviewed `5393ec896` functional contract and the immutable `f1003d1dbeea4205b3ae518353c29a39` before captures. Root requested the next visual pass before build 5. It does not change persistence, controller actions, provider discovery or workspace behavior.

The frozen renderer supplies the exact app icon, a compact 20 px numbered/check progress list with 8 px gaps, sidebar insets of 20 px horizontally/bottom and 28 px at the top, 56 px header, neutral structural separators and a 65 px footer containing 32 px actions. Native actions retain RuneKit semantics and use the shared 16 px continuous-corner treatment. Forward/back chevrons and 14 px regular labels restore their existing affordances. The active onboarding shadow values are adapted from `renderer/styles.css`. The heading remains the measured 18 px semibold / 24 px role, not a guessed 20 px size.

Reuse `resources/app-icon.png`, whose Git blob `5fda07a14be318999fc218aafc963272ee5d51a6` matches the frozen reference. Embed the existing bytes and decode locally. No asset generation, network, SDK pin or manifest changes. The compact header gets the same mark at 32 px. Gallery illustrations remain code-only and theme-aware.

The profile field uses its existing secure-independent editor and callbacks, with the reference label line box, 8 px label gap, 40 px input height and 12 px text inset. Draft and authority guards remain unchanged. Client-area normalization accounts for the Linux reference's 28 px custom chrome; native layout receives no arbitrary 14 px vertical padding.

Run the existing affected UI suite and focused new layout/accessibility checks, capture a unique after run from the immutable candidate, and obtain a fresh GPT-6.1 Sol high review before delivery. No unchanged reference E2E repeat is needed. Full parity, IME, VoiceOver, normal motion, live provider and installed-app acceptance remain open. Before-state calibration is independently confirmed at `0294c2d1e`; every full-product hard gate remains unknown.

Implementation uses the existing local PNG through Rune's asynchronous image cache, with a wake callback for the active app. Offline fixtures explicitly wait for asset decoding; interactive renders do not wait. The compact progress list remains read-only. Its descriptions say current, previous and upcoming step rather than treating a skipped provider as configured. Profile field, header and footer dimensions follow the reference; no readiness or completion logic changed. The affected UI suite passed 73 tests, zero failures, in 10.27 seconds on the final source candidate. Independent review and unique after captures follow.

Fresh review of `86169b2b6` identified insufficient contrast for white progress numerals on the raw dark accent. Reached steps now use the existing solid-label accent token, with a rendered contrast test in both themes. Review also confirmed two older retained local callbacks needed source-step and auth-visibility checks. Behavioral tests first establish a working Back or provider choice, then reject it after a local step/auth transition, preserving explicit Skip and selection. The suite now passes 76 tests, zero failures, in 10.73 seconds. Profile/provider/tour footer bounds are checked at both 720 and the app's actual 680 px minimum width. The optional `--include-minimum` capture flag adds six 680 by 560 usability views, explicitly without a reference score.

The first after run `650e1988263e4bc6b306f2a045a9d91b` is retained. Visual inspection also showed the modal shadow was clipped by its own rounded content. The existing shadow role now sits outside that inner clip; dialog sizing and client normalization stay unchanged. Final immutable captures and exact-head confirmation follow these fixes.

## Reviewed candidate and final evidence

Source `a84a746c688418b868debf208daa85b7ca3c03ac` is independently confirmed by a fresh GPT-6.1 Sol high reviewer with no unresolved actionable finding. The reviewer checked actual images in both themes and at the 680 px minimum, plus all 184 required artifact hashes, 46 PNGs and the binary hash. Provider/tour content remains in the scroll area and sampled footer controls do not overlap or clip.

The final offline example built in 3.78 seconds. Binary SHA-256 is `54c62574e36e0753a9a37101718f96b03b54677a53900c1944adb491316366ed`. Final run `6cc1970432eb493089a18561610cc278` has 40 comparison captures and six additional 680 by 560 usability views, with no Runtime warnings. Each minimum view records `reference: null` and no score. Source Git blobs and all receipt hashes are recorded in the [before/after diagnostics](evidence/ui-onboarding/polish-diagnostics.json). No installed app was changed by this lane.

The profile's measured changes after client-area normalization are:

| Region/control | Frozen reference | Before | After |
| --- | --- | --- | --- |
| Footer height | 65 px | 68 px | 65 px |
| Body height, default | 479 px | 476 px | 479 px |
| Forward action | 88.625 by 32 px | 68 by 36 px | 87 by 32 px |
| Back action | 90 by 32 px | Absent at profile | 89 by 32 px |
| Name input | x414, y275, 448 by 40 px | x422, y270, 432 by 32 px | x414, y275, 448 by 40 px |
| Shadow sample 20 px below dialog | RGB 217,217,218 | RGB 246,247,249 | RGB 217,218,219 |

These are diagnostics, not a new full-family or full-product score. The report contains twelve comparison records across profile and shell proxy states, plus six unscored minimum views. Its source blobs remain exactly `a84a746c6`. Existing before-state scores at `0294c2d1e` stay historical; the anchored `onboarding_report.py` now explicitly refuses other source versions so its old missing-brand conclusions cannot be reused against changed markup. Typography face resolution, full control-state palettes, motion, IME, VoiceOver, live auth/persistence and installed-app gates remain open. No 95 percent acceptance claim is made.
