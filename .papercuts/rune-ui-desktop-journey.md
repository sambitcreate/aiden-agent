# Desktop journey papercuts

- 2026-11-07: The previous acceptance flow still exposed host choice and server administration as the normal app entry. This round uses the actual Desktop chat/onboarding/project journey as its product reference.
- 2026-11-07: Scratch and Desktop No workspace have different identities and lifecycle. Keep the supported temporary-workspace action explicitly named; do not use it to claim folderless Desktop parity.
- 2026-11-07: Batched inspection output again exceeded the tool budget. Narrow reads by route/component and keep state/style evidence separate.
- 2026-11-07: Shared shortcut extraction initially omitted the `crate::ui` module import and failed the first Desktop test compile. Reported to its root owner before changing that file.
- 2026-11-07: Independent review found the legacy Open conversations action still visible in Desktop Settings but unable to clear its cover. Reproduced in the existing real-navigation test, then removed that redundant action from Desktop mode.
- 2026-11-07: The advanced Settings-to-Remote exit also retained its local Settings cover after a successful connection. Reproduced with real control clicks and acknowledged Remote state, then shared the guarded startup/Settings exit so both clear the cover.
