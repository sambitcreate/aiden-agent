# Daily-chat integration and artifact checkpoint

Status: corrected source and local installed artifact accepted within the bounded scope below. Original integrated candidate `f4f6d02316ca2959bbb3e475162ac1a4e4f2948c` merges lane final `e5910b8cc268916997756a1106fe3f7e7bc3f43d` onto accepted `6b5f94940a38c10a65e3856ec95c598f51462793`.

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

## Corrected installed artifact — 2026-11-06

Built from clean source `e91708da488f1f5665f7fb8bf5123c7f3dfd9158`, which the source reviewer confirmed contains the exact accepted production/test/capture content plus documentation only. Installed at `/Users/sambitbiswas/Applications/Aiden Rune.app`, version0.2.0/build2, arm64. The prior app was preserved at `/Users/sambitbiswas/Applications/Aiden Rune.app.backup-20261106T181254Z-38811`. This is an ad-hoc signed local preview, not a notarized release.

- Native binary SHA256: `91aa067cde186d919310f9d7bbf944022fd34e4b926208bbce7bf1f60c6f6b21`.
- ZIP: `packages/rune-macos/dist/Aiden-Rune-0.2.0-e91708da-macos-arm64.zip`,61021515bytes; SHA256 `f5e9730eae4c270acf363de94e0e643b94dabde9b0e7bf28d889a40ab0508689`.
- Full local receipt: `packages/rune-macos/dist/daily-chat-e91708da/verification.json`;1726 installed/staged/extracted file hashes match. Installed/extracted app and embedded Node strict signatures pass. Offline notices cover336Rust and191npm packages.
- Exact installed executable passed six HTTPS/controller scenarios; the relocated packaged host passed isolated dependencies, offline readiness, trusted TLS, credential/loopback checks and parent-EOF shutdown. Sixteen headless native scenes rendered successfully. Logs are retained with the local receipt; summaries/log copies are in [artifact evidence](evidence/ui-chat-installed/).
- Root observed the updated native app open, local Start→Running, Stop→Stopped, then returned it to host choice. No provider sign-in, credential entry or inference occurred. The updated app is left open with its local server stopped.

These checks supersede the original installed prototype for this local build. They do not establish live account/chat acceptance, native VoiceOver/IME/motion fidelity, clean-Mac installation, signing/notarization, full backend outcomes or95%UI fidelity. Source-main/Remote reconciliation and hosted Rune CI remain open.

## Independent artifact confirmation

Fresh GPT-6.1 Sol high reviewer `daily_chat_artifact_review`, `fork_turns:none`, found no actionable findings. It independently matched all1726 installed/staged/archive app files against the receipt, checked exact ZIP/native hashes and ZIP size, verified strict installed app/Node signatures, compared all14 compiled Mach-O sections with the signed installed executable, and verified the336Rust/191host notice inventories and their source-lock hashes with no unavailable notices. It inspected the corrected source and artifact logs.

The reviewer did not rebuild, launch or rerun tests; native launch/Start/Stop evidence is root's CUA observation. This accepts consistency of the local artifact and recorded checks only. The final record commit changes documentation/evidence summaries; the built source remains immutable `e91708da488f1f5665f7fb8bf5123c7f3dfd9158`.
