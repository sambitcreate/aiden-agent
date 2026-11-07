# Mobile reconciliation validation

- 2026-11-06: Initial combined inspection output truncated; narrowed later reads. zsh rejected an unmatched `AidenQuestion*` glob; exact test class inventory is read from existing files instead. No product change.
- Android offline build warns that SDK XML v4 is newer than the reader's v3 support. Compilation continues; no SDK changes were made.
- Simulator XCTest passed with two existing runtime main-thread responsiveness warnings; preserved in xcresult and summary. Five physical/signed-device tests skip without explicit proof configuration, as expected for this simulator scope.
- Final exact-device shutdown returned CoreSimulator 405 because Xcode had already shut down its selected simulator; no retry or simulator data changes.
