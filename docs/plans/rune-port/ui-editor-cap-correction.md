# Daily-chat editor cap correction

2026-11-06. Root's fresh integration reviewer found a regression in the previously reviewed daily-chat candidate. Rune's `auto_grow(field, 1, 7)` set the viewport maximum to seven 21px lines, 147px. The following `.max_h(180)` replaced that maximum rather than intersecting it. Long drafts could therefore occupy 180px. Candidate `e5910b8cc` and root's staged `f4f6d023` were not accepted or installed.

The correction removes that overriding maximum. `auto_grow` again owns the seven-line cap; the 64px minimum on the editor/hit area remains. No theme, controller, transport, authority, draft-admission, approval, dependency or manifest change accompanies this correction.

The existing long-draft behavioral test now uses twenty explicit lines at both 680×560 and 1200×800. It independently asserts a 64–147px editor viewport, then exercises Unicode composition, retained draft contents and Send reachability/dispatch at each size. Expected heights are fixed contract values, not computed from production constants. The existing blank-area focus and disabled-editor tests remain in the full suite.

Evidence in [evidence/ui-editor-cap](evidence/ui-editor-cap):

- RED before the production correction. The extended test failed with editor bounds `[106, 306, 468, 180]` at minimum size, reproducing the review finding.
- GREEN after removing the override. The same test passed at both sizes.
- The full Rust suite passed 60/60 in 8.64s, including all 26 UI tests. No assertion, timeout or retry was weakened.
- A new immutable eight-scene native capture published successfully. All eight PNGs are byte-identical to the slice's previous short-draft captures. `unchanged-short-fixtures.json` records their hashes and earlier paths; the fresh native manifest hashes the corrected source. Its HEAD records the pre-commit capture checkpoint, while content hashes identify the corrected files.

The four frozen paired chat views and their geometry do not change. Electron recapture was unnecessary because its sources/fixtures and the short-draft comparison state are unchanged. This correction's behavioral evidence covers the long-draft height change. Prior HTTPS and production-app smoke records remain historical evidence for the earlier slice; root will validate its corrected integration/package separately. No root build or installed app was modified by this lane.

The earlier lane review missed the override. Its dated record is retained, and the correction requires reviewer confirmation against the new exact candidate. Root's integration reviewer also owns an independent correction check. The scoring rubric remains candidate, no 95% claim is made, and all previously documented Mac font/corner/motion/accessibility/IME/live and missing-capability gates remain open.
