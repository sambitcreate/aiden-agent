# UI Round 0 evidence

2026-11-06. Bounded source inventory and comparison spike. Production UI and theme files are unchanged. This round does not establish full Round 0 acceptance or any 95-point screen acceptance.

## Immutable inputs and runnable output

Seed `b8c3a0da1d5a71724908d766acbebfb2b156fc85`. Electron A `bc663001f5efe88e94d26be8d2e7828ed92cfec4`; B `f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc`. Sources came from exact `git archive` snapshots into `local:rune-ui`, never a host checkout switch. Each snapshot installed its own lockfile dependencies and built in that disposable Space. The source archives are ignored local outputs; their SHA-256 values are in the retained reference manifests. No shared mutable dependencies/targets, real profiles, prompts or credentials were copied.

[Source catalog](ui-catalog.md), [source/blob inventory](ui-source-inventory.json), [candidate rubric](ui-scoring-rubric.md) and [core fixture](../../../packages/rune-macos/tests/ui-parity/core.json) define the comparison. Source enumeration found 15 routes in both refs, 23/25 settings sections, 340/353 production TSX paths, 32/36 gallery entries and 6/8 Bot subpages. The full renderer delta has209 files, including tests and TS helpers. It remains pending coordinated outcome reconciliation.

Retained artifacts under [evidence/ui-round0](evidence/ui-round0):

- `reference-bc663001/` and `reference-f7dc35c0/`: eight full-content PNGs each, DOM geometry/effective styles/visible control metadata, ARIA snapshots and exact-ref/hash manifests.
- `native/`: eight PNGs and Rune element/accessibility trees. Its manifest hashes the executable, production ui.rs/theme.rs, example and shared fixture. The native manifest records the capture checkpoint0c5b16714 and exact source-content hashes. Retained run-receipt.json files identify the validated immutable capture runs; reference manifests map retained filenames to their original run paths. All64 screenshot/measurement/ARIA files plus native manifest and run receipts are evidence, not shipped app output.
- `calibration-chat-light/`: unaligned 50% overlay, absolute pixel difference, input hashes, explicit slot assessment and arithmetic result. No masks/crops/resizing. `compare.py`'s RGB errors are diagnostics, never a score.

![Electron A core chat](evidence/ui-round0/reference-bc663001/chat-light.png)

![Native production UI core chat](evidence/ui-round0/native/chat-light.png)

## Commands and results

| Command | Result and scope |
| --- | --- |
| `python3 packages/rune-macos/tests/ui-parity/inventory.py --output docs/plans/rune-port/ui-source-inventory.json` | Exact-ref source enumeration succeeded; not a behavior test |
| `python3 packages/rune-macos/tests/ui-parity/capture-native.py` | Eight production UI stills at default/minimum sizes, both themes; validates fixture text reaches rendered elements. No worker/profile/network hooks in normal executable |
| `bash packages/rune-macos/tests/ui-parity/capture-reference.sh bc663001f5efe88e94d26be8d2e7828ed92cfec4` | Two Playwright scenarios passed in19.9s after review corrections, eight stills. Keyless synthetic provider and isolated E2E HOME/config |
| Same command with `f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc` | Two scenarios passed in19.2s after review corrections, eight stills. No assertion that current-main settings are already ported |
| `cargo test --manifest-path packages/rune-macos/Cargo.toml --locked --example ui-parity ui::tests` |23 existing production UI behavioral tests passed. The example's cfg(test)-only modules satisfy an existing UI test's real coordinator dependency; normal fixture executable excludes them |
| `python3 -m unittest discover -s packages/rune-macos/tests/ui-parity -p 'test_*.py'` | Eleven scorer/publication tests passed. Independent known93/95 arithmetic, disjoint tolerance boundaries, unknown-motion97 and broken-consent rejection, review/freeze requirements, missing evidence/slot rejection, partial/missing-transfer/wrong-receipt/incomplete-reference retention and fresh successful publication |
| `cua sb exec -i local:rune-ui -- bash -c 'cd /home/cua/aiden-agent && /opt/node22/bin/node node_modules/typescript/bin/tsc --project packages/rune-macos/tests/ui-parity/tsconfig.json'` | Capture/config type-check passed against exact B source/dependencies. tsconfig was copied to the Space after capture; no production source changed |
| `bash -n packages/rune-macos/tests/ui-parity/capture-reference.sh`; `git diff --check` | Passed |

The first clean full Rust run at seed failed55pass/1fail in `idempotency::tests::recovery_transaction_lock_prevents_overlapping_completion_or_replacement`, `src/idempotency.rs:445:55`. The completion call saw `local_recovery`, "Another Rune request is updating recovery. Wait briefly, then try again; nothing was sent." One targeted rerun passed1/1 in1.03s. This remains a flake, not a clean full-suite pass. No hosted run URL exists. Platform accepted fix ownership; UI made no idempotency edit or further rerun. The exact failure excerpt and command are preserved in shared `requests/ui-recovery-lock-flake.md`.

Capture-runner development failures were also recorded in the lane's `.papercuts/rune-ui-round0.md`: nested Playwright relative globalSetup path, restoring the sidebar after minimum resize, and example test imports. They were fixed without product assertion weakening, extra retries or timeouts. The first harness timeout was a navigation precondition error, not a product failure. Independent review later found and corrected overlapping numeric bands, offviewport visible metadata and stale-output publication. Updated capture runs validate fresh run/ref receipts and all expected files before publishing immutable run folders and an atomic latest.json pointer. No failed run can silently reuse an earlier result. Only the final passing captures are retained for comparison.

## Calibration proposal

The reviewed candidate should use the A/native chat-light pair at1200×800. Current author assessment is29.5/100 earned points, with six unmeasured slots and every hard interaction gate unverified. This is a conservative incomplete assessment, not a measured total-fidelity percentage. Initial neutral-only samples gave33.5; adding the Send fill sample lowered palette credit by4. The full slot reasons/regions are in `assessment.json`.

Concrete anchors include sidebar272 versus260px; composer640 versus832px, left edge411.5 versus314px, top652 versus633px; Send target28×28 versus71×36px. Neutral canvas/sidebar RGB errors are at most1, selected-row fill matches209,224,240, but Send interior is0,99,199 versus25,120,218, max-channel error25. The scorer uses the worst sampled mismatch for the category's palette slot. The mostly empty image has mean RGB absolute errors of only6.69/5.59/4.83, which does not establish usable fidelity.

Effective font matching, transcript typography metrics, exact corner path/radii, feedback transitions, normal motion and reduced-motion interaction traces are unmeasured. Missing shell/composer controls, different layout/message hierarchy and no question/structured approval response keep the separate hard gates open. A passing API fixture elsewhere cannot close them.

The fresh GPT-6.1 Sol high reviewer independently confirmed the29.5 arithmetic, six unknown slots, measurements and colors on candidate0c5b16714. Its three P2 tooling findings required correction and regenerated measurements. Final exact-head confirmation is recorded in the adjacent UI review report. The rubric remains a proposal until root freezes it after review. Review findings and resulting-head confirmation belong in the adjacent UI review report.

## Open acceptance

Mac-to-Mac font/chrome pair; all presets/type sizes/long content; loading/disabled/error/active comparisons; motion recordings; VoiceOver traversal; CJK/multiline editing; clipboard/selection/scrolling/focus restoration; Retina/multiple displays/resizing; complete question and typed approval round trips; browser/terminal engine integration; live provider/hardware/physical-device behavior; installed/signed release acceptance. No real account or shared installed app was used.

Root owns current-main reconciliation, shared schemas, app wiring/manifests, plan/index links and the next slice. Lane B stops after the reviewed Round 0 deliverable is ready for integration. Full outcome/state specification remains incomplete and is not hidden by this handoff.
