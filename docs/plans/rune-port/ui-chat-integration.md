# Daily-chat integration and artifact checkpoint

Status: source correction accepted; corrected package validation pending. Original integrated candidate `f4f6d02316ca2959bbb3e475162ac1a4e4f2948c` merges lane final `e5910b8cc268916997756a1106fe3f7e7bc3f43d` onto accepted `6b5f94940a38c10a65e3856ec95c598f51462793`.

## Independent integrated review

Fresh GPT-6.1 Sol high reviewer `ui_chat_integration_review`, `fork_turns:none`, found one P2: the new editor's `.max_h(180.0)` overwrites the seven-line maximum established by `auto_grow` (147px at the configured21px line height). This changes long-draft behavior despite the stated preservation of the seven-line cap. The UI lane owns the correction and an independent behavioral height/Send-reachability assertion. Candidate acceptance and installation are withheld pending that correction.

No additional actionable findings. The reviewer inspected all four default/minimum light/dark source/native pairs, verified98 artifact hashes and capture/source identities, recomputed geometry and Send color samples, and confirmed the four non-chat PNGs are unchanged. It reviewed disabled/draft ownership, Return/Command-Return, rich-style and dispatch boundaries. Root also inspected all four pairs using the graphical-audit skill and Aiden's current design baseline. No new theme drift was confirmed in this bounded inspection; existing missing controls, font/baseline differences, exact corner paths and gutter offsets remain visible gaps.

## Verification before correction

Root `npm run test:rune` passed60Rust,4platform policy and13Python tests (`/tmp/rune-ui-integrated-tests.log`). These passing tests did not cover the height-cap regression.

A staged package was built from the candidate with valid local ad-hoc signature and offline dependency notices. Its six HTTPS/controller scenarios, isolated offline packaged-host smoke and16native render checks passed. Logs live under `packages/rune-macos/dist/daily-chat-f4f6d023/`. This build is superseded by the required correction and has not replaced the installed app.

The installed app remains the earlier `72e511f76` artifact. No account, signed distribution, whole-app fidelity or95% acceptance is implied. Native question/scoped-approval wiring, real Mac IME, VoiceOver, Retina/multiple displays, motion, performance and the newer Aiden baseline remain separate work.

## Corrected source acceptance

Both the lane reviewer and fresh root integration reviewer accepted exact correction `52445e3af657ce11d24813e5484f319e4b219a1f`; root merged it at `9f605f52ad73535b24c10be3c01058b90eddf557`. The sole production correction removes the overriding maximum. The existing long-draft test independently bounds the editor to64–147px at both680×560 and1200×800, preserves Unicode/draft content and requires Send reachability/dispatch. The test reproduced180px before correction and passed afterward.

Root reviewer independently verified49 new receipt/artifact hashes, exact source identities and eight unchanged short-fixture PNGs. No additional findings. Its correction review was read-only and did not rerun builds/tests; the lane reviewer independently reran the targeted test. New package acceptance must be tied to the corrected source, not the superseded staged artifact above.

Root corrected `npm run test:rune` passed60Rust,4current-checkout policy and13Python checks after the merge (`/tmp/rune-ui-corrected-integrated-tests.log`). This is local verification; hosted Rune CI remains unwired.
