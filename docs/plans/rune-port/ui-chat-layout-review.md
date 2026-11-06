# Daily-chat layout independent review

2026-11-06. Fresh independent reviewer `gpt-6.1-sol`, high reasoning, `fork_turns: none`, task `ui_chat_slice_review`. Accepted root base `6b5f94940a38c10a65e3856ec95c598f51462793`; reviewed candidate `d36e83d5f345b7ebf154db48c13c52ac00882f6e`. The initial layout commit is `61773e067fe1f78a8b7187e92582db0c760ad5cc`; log-ending cleanup `3d0cca73b` and the normal accepted-root merge precede the reviewed candidate.

The reviewer found no actionable issues and accepted the candidate for bounded integration. It independently inspected all four default/minimum light/dark source/native PNG, DOM, native-tree and geometry pairs; verified all tracked artifact hashes, the candidate UI/theme/fixture hashes, capture-script hash, unchanged non-chat PNGs and Send color samples; recomputed the geometry report; ran all 13 Python tests and checked the diff. It read the corrected logs showing 60/60 Rust, six HTTPS/controller scenarios and 16 native smoke scenes. It did not rerun Rust, Electron captures or the host flake.

The source review confirmed that the editor adapter preserves disabled-state protection, draft ownership, Return/Command-Return behavior and the old native rich-style token mapping. New native tests exercise the editor's full blank hit area, simulated Unicode composition and long-draft Send reachability at minimum size. These do not establish real Mac IME or VoiceOver acceptance.

The original 59-pass/one-failure full run and its single targeted rerun are retained. Root's independently reviewed PID-fixture publication correction arrived through accepted checkpoint `6b5f94940`; the authorized combined run on `d36e83d5f` then passed all 60 tests. No assertion, timeout or retry was weakened, and UI made no production Host lifecycle change.

The [slice record](ui-chat-layout-slice.md) and [retained evidence](evidence/ui-chat-slice) contain the exact commands, source references and measured differences. No scoring rubric was frozen and no new overall score was proposed. Default horizontal offset, minimum Linux/native scrollbar occupancy, font rasterization/baselines, exact corners, motion, VoiceOver, real Mac IME, Retina/multiple displays, mobile/live/provider/device and installed-release acceptance remain open. Missing controls, questions and structured approvals remain separate root-assigned work.

The final documentation/result commit contains only this report, corrected test logs and status documentation. Exact-head confirmation of that commit is recorded in the shared UI status before root integration. Production source and captured images remain the reviewed candidate's exact content.

## Root integration finding, 2026-11-06

The root integration reviewer later found that the editor's `.max_h(180)` replaced the seven-line limit installed by Rune `auto_grow`. The earlier lane review missed this regression; the integrated/staged candidate was not accepted or installed. The [editor cap correction](ui-editor-cap-correction.md) records the reproduced 180px failure, corrected independent height/reachability test at both window sizes, 60/60 Rust result and unchanged short-fixture captures. Corrected-candidate confirmation is recorded separately before root integration.
