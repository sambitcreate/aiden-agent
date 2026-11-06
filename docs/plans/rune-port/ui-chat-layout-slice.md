# Native daily-chat layout slice

2026-11-06. Lane B, `feature/rune-port-ui`, started from accepted common checkpoint `87b623d3027e346cee1f3a40a8d29141ec96cf21`. The later accepted checkpoint `6b5f94940a38c10a65e3856ec95c598f51462793`, including response contracts at `860c4c4e68f6d5ed89ed2e54eea7eb3aacaa266d` and the reviewed startup-test fixture correction, is merged at the clean checkpoint before final review. Electron references remain exactly `bc663001f5efe88e94d26be8d2e7828ed92cfec4` and `f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc`. Root owns current-main reconciliation and rubric freeze.

This slice improves the existing chat presentation at 1200×800 and 680×560, in light and dark. It changes no controller, transport, Remote schema, message content, approval/question decisions, persistence, dependencies, manifests or installed app. Other screens, missing controls and unverified hard gates remain open. There is no 95-point or replacement acceptance claim.

## Resulting presentation and behavior

The sidebar is 272px. Chat uses the existing Aiden 832px outer column and 96px dock gutters on both sides, rather than treating the whole 832px as the composer width. The default composer is 640×128px with a 20px bottom inset. The minimum composer is 488×128px. The header is 52px, titles truncate on one line and workspace metadata sits beside the title. Subtitle/status information and all existing navigation actions remain available.

Send and Stop use 28px icon buttons with accessible names and the existing dispatch actions. Send uses Aiden's solid accent/foreground/hover/pressed pairs, with Rune's sheen removed only for this scoped action. The composer uses Aiden's popover fill, 40px radius and 2px/8px semantic shadow. Native continuous corners approximate the shared treatment; exact CSS squircle-path equivalence remains unverified. User bubbles use the existing 16px message radius/control fill and align to the trailing edge. Assistant prose uses Aiden's separate 15px/1.56 scale. Setup/provider typography and buttons are unchanged.

The composer reuses Rune's native `text_input`, `on_edit` and `auto_grow` machinery with the measured 14px/21px editor style and 64px minimum hit area. Return still inserts a newline; Command/Control-Return dispatches Send when permitted. It keeps seven-line growth and bounded scrolling. Disabled editors have no write/key/submit bindings, matching the old TextArea wrapper. Only host admission may consume the draft. The shortcut/host hint remains in the composer's accessible description and Send tooltip rather than adding a visible footer row.

## Paired evidence

Artifacts are in [evidence/ui-chat-slice](evidence/ui-chat-slice). Before/after native manifests hash production UI/theme, fixture source and binary. Both frozen Electron refs have exact-source/archive/tool receipts, PNGs, geometry/effective text styles and ARIA. Native before and after runs each contain eight scenes; the four onboarding/provider PNGs are byte-identical, while the four chat views changed. Runs publish through unique staging and validated immutable receipts; `latest.json` updates only after success. Historical Round 0 evidence is untouched.

The capture now explicitly moves the pointer to a neutral canvas point in both renderers and blurs the Electron textarea for the settled rest view. Round 0 left Electron's pointer over Send and its editor focused while Rune was at rest. These state differences explained part of its earlier palette deduction. New records disclose pointer/focus state; they do not silently rewrite that dated calibration. The source refs, fixture strings, sizes, scale and themes remain fixed. Stills use reduced motion and one settled second, with no alignment, crop, mask or rescale.

| Measurement | Electron A and B | Before native | After native |
| --- | --- | --- | --- |
| Default sidebar width | 272 | 260 | 272 |
| Default composer rectangle | 411.5, 652, 640, 128 | 314, 633, 832, 127 | 416, 652, 640, 128 |
| Minimum composer rectangle | 97, 412, 477, 128 | 24, 393, 632, 127 | 96, 412, 488, 128 |
| Send target | 28×28 | 71×36 | 28×28 |
| Light rest Send fill sample | 0, 106, 214 | Rune sheen differs | 0, 106, 214 |
| Dark rest Send fill sample | 49, 119, 194 | Rune sheen differs | 49, 119, 194 |
| Reply typography | CSS 15px, 23.4px line height | configured 14/20 | configured 15/23.4 |
| Default reply line-box height | 23.390625 | 20 | 24 |
| Minimum reply line-box height | two lines, fractional CSS bounds | one line at old wider column | two lines, 47px rendered bounds |

Coordinates are x, y, width, height in logical pixels. Light/dark geometry agrees. The remaining default horizontal offset is 4.5px; minimum width is 11px larger than the Linux reference. Electron reserves classic scrollbar space and frame insets; Rune uses overlay scrolling. This slice does not hardcode Linux scrollbar occupancy into Mac geometry. Actual default line-box bounds round to 24px and minimum two-line bounds to 47px at scale 1. Matching configured typography is not proof of identical font rasterization or baselines.

[geometry.json](evidence/ui-chat-slice/geometry.json) records signed errors without normalization, text metrics, line bounds and sampled pixel coordinates. The comparison overlay/difference is diagnostic only. No new total score is proposed. The original candidate rubric and historical incomplete 29.5 assessment remain unchanged until root decides how to freeze/recalibrate them.

![Native chat after the slice](evidence/ui-chat-slice/after/chat-light.png)

## Reproduce and verify

From this lane's worktree, with its own Cargo target and `CUA_SPACE=rune-ui`:

```sh
python3 packages/rune-macos/tests/ui-parity/capture-native.py --output packages/rune-macos/dist/ui-chat-slice/after
bash packages/rune-macos/tests/ui-parity/capture-reference.sh bc663001f5efe88e94d26be8d2e7828ed92cfec4
bash packages/rune-macos/tests/ui-parity/capture-reference.sh f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc
python3 packages/rune-macos/tests/ui-parity/chat_report.py docs/plans/rune-port/evidence/ui-chat-slice/reference-bc663001 docs/plans/rune-port/evidence/ui-chat-slice/before docs/plans/rune-port/evidence/ui-chat-slice/after /tmp/rune-chat-geometry.json
python3 -m unittest discover -s packages/rune-macos/tests/ui-parity -p 'test_*.py'
cargo test --manifest-path packages/rune-macos/Cargo.toml --locked
```

Read each capture output's `latest.json` pointer for its current immutable run; tracked evidence is a retained copy of the recorded runs, with filename mappings in the reference manifests. Reference capture includes its TypeScript check. `chat_report.py` pixel diagnostics use the same optional Pillow dependency as `compare.py`; ordinary Python tests do not require Pillow. Existing root `test:rune:ui` discovery already includes the two new report tests, so no manifest edit is needed.

Validation results:

- Both exact Electron references passed two capture scenarios each, including TypeScript checks. Final A took 23.5s and B 19.8s. Both export neutral pointer, unfocused textarea and 15px/23.4px reply metrics.
- Before/after native eight-scene runs published successfully, with source/artifact hashes verified. Four unrelated onboarding/provider PNGs are unchanged.
- All 26 UI tests pass within the final full Rust run. New behavioral coverage exercises long Unicode/IME input at minimum width with reachable Send and retained draft; loss of workspace authority while focused; and clicking/pasting in the editor's blank area. Existing Return/Command-Return, Stop, approval identity, host/local recovery and setup behavior tests continue to pass. Simulated IME is not real Mac input-method acceptance.
- Final full Rust run returned 59 passed and one failure in unchanged `host::tests::cancelling_startup_reaps_the_owned_child_and_leaves_other_processes_running`, `host.rs:525:69`, parsing an empty PID file. One targeted rerun passed, still recorded as a flake. An earlier full run passed 59/59 before the extra hit-area test. UI did not edit host.rs or weaken the assertion. Exact failure/commands are in shared `requests/ui-startup-cancellation-flake.md`; root/platform supplied the reviewed fixture correction in `6b5f94940`. After the accepted correction merged normally, the one authorized combined full run at clean `d36e83d5f345b7ebf154db48c13c52ac00882f6e` passed all 60 Rust tests. The original failure and single rerun remain in the retained logs. No hosted run URL exists.
- Thirteen Python scorer/publication/report tests pass. The report tests independently check signed rectangle errors and reject missing measurements rather than granting zero error.
- All six HTTPS transport/controller scenarios pass under the installed system Node 22.23.4, including the final rebuilt app at `d36e83d5f`. The first attempt under system Node 26.12.1 failed before fixtures because the unchanged loader's transform mode is unavailable. No transport assertion changed. Use the pinned runtime explicitly: `/Users/sambitbiswas/.nvm/versions/node/v22.23.4/bin/node packages/rune-macos/scripts/verify-transport.mjs --binary packages/rune-macos/target/debug/aiden-rune`.
- Production native smoke on the final rebuilt `d36e83d5f` app rendered all 16 existing scenes successfully, including streaming, approval and error states in both themes. These are render/artifact checks, not paired interaction acceptance. Final reviewer results are recorded in the slice review record before handoff. Shell/diff checks pass.

The focused tests caught and corrected two adapter problems before review: writing through a disabled editor and an unfocusable blank part of the enlarged editor. The failed development runs are documented in `.papercuts/rune-ui-chat-slice.md`; they are not flaky passes or acceptance evidence.

## Scope and open gates

No remembered approval scope, question answer, retry attempt or uncertainty state changed. D011's unknown outcome after a failed durable approval save remains owned by shared services/controller work. Phone consumers were inspected in iOS `Features/Remote/AidenChatFeature.swift`, `Features/Chat/AidenTranscriptPolish.swift` and Android `features/chat/AidenChatViewModel.kt`/transcript code. They consume unchanged wire roles/content; no mobile implementation or schema changed. Mobile simulator/device suites were not run for this private Mac geometry change, and no shared mobile UI acceptance is claimed.

Actual effective font identity, exact corner paths, normal/reduced-motion interaction traces, VoiceOver, native CJK composition, Retina/multiple displays, long-history performance and live/provider/device acceptance remain open. Missing shell/composer/message actions, model marks, queue/fork/attachments, questions and structured approvals remain missing. Different native controls are not dummy copies of these capabilities. Root must assign their complete interfaces and future slices. README/PRODUCT and existing Rune usage facts remain unchanged; root can link this lane record when updating the plan/index at integration.
