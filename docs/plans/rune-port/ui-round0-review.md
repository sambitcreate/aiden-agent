# UI Round 0 independent review

Fresh reviewer `gpt-6.1-sol`, high reasoning, `fork_turns: none`, task `ui_round0_review`, 2026-11-06. It reviewed immutable candidate `0c5b16714a70da94eb6e63868e308554f56e6de2` against base `b8c3a0da1d5a71724908d766acbebfb2b156fc85`. This report records its findings and the lane's corrections. Resulting-head confirmation is required before publishing ready-for-integration in the shared UI status.

## Findings and corrections

| Severity / finding | Evidence at initial candidate | Correction and validation |
| --- | --- | --- |
| P2 stale capture reuse | capture-reference.sh45–49 could ignore failed artifact transfer and return guest success; extraction reused a host folder. Native rendering could overwrite some old files while retaining an old manifest | Unique host staging and remote source/tools/results names, exact run/ref/status receipt, all expected fixture validation, immutable completed run folders, atomic latest.json pointer. Failed transfer/validation returns failure and leaves earlier run untouched. Native uses the same publication helper. Behavioral tests cover partial native, missing transfer, wrong-run archive, incomplete reference, fresh success without old files. Both refs and native recaptured with the corrected protocol |
| P2 overlapping deduction bands |28→29px fit the2px absolute tolerance but also the old percentage major rule;80→92ms fit16.7ms but also the old percentage minor rule | Within bound is max(absolute, relative); minor has its own maximum bound; classify within first, then minor, then major. Exact boundary examples are in rubric docs, JSON thresholds and measurement_anchor tests. No manual calibration slot changed its anchor |
| P2 offviewport visible metadata | Reference chat-light metadata included Environment aside atx1200 and Tools heading atx1220 in1200px viewport | Capture filters viewport intersection, hidden/inert/aria-hidden ancestry and CSS visibility/opacity. The actual journey independently asserts closed Environment/Tools are absent and visible Send remains. Both exact refs' geometry was regenerated; offscreen entries are absent |

No production ui.rs/theme.rs, coordinator, host, transport, manifests, installed app or main branch changed. The scoring helper is an authoring tool; it does not independently inspect images or certify parity.

## Independent calibration and inventory conclusions

The reviewer inspected the actual default and minimum chat images and the DOM/Rune measurements. It independently confirmed sidebar272/260px, composer640/832px and Send28×28/71×36px, the documented wrapping/control differences and sampled colors. Candidate anchors produce29.5earned points: layout12.5, typography5, surfaces7, controls2.5 and state/motion2.5. Six unknown slots withhold credit and all hard gates remain unverified. This remains an incomplete assessment, not a total fidelity percentage or95-point acceptance. The rubric remains candidate until root freezes it.

Source inventory regenerated equivalently against both frozen refs. The reviewer verified all retained artifact/native source hashes and ran the five original scorer tests independently. It did not rerun Electron captures, Rust tests or the recovery-lock flake. The lane then extended scorer/publication checks to11tests and reran the changed capture journeys and their TypeScript checks in the dedicated Space.

The reviewer found the ownership boundaries and explicit gaps sound. With the three corrections and resulting-head confirmation, the deliverable is suitable as a bounded Round0spike. Complete outcome/state specification, current-main integration, full Round0exit criteria, Mac font/chrome, normal motion, VoiceOver/IME, platform/live/account/device and release acceptance remain open.

## Resulting-head confirmation

The same independent reviewer confirmed exact correction head `45cb418e80eadd82189120e1993d34cc7ea33467`: all three P2 findings resolved, no remaining actionable findings in the correction diff, and ready for integration as a bounded Round0spike. It independently reran all11Python tests, shell syntax and diff checks; verified immutable publication/receipts, disjoint tolerance bands, regenerated visible metadata, artifact/source hashes and receipt mappings; and reconfirmed calibration images/arithmetic. It did not rerun Electron captures or Rust tests.

Calibration remains29.5earned, six unknown slots, unverified hard gates and `accepted: false`. The rubric remains candidate. Full Round0,95-point fidelity, Mac/live and replacement acceptance remain open. This final documentation-only record does not change the reviewed implementation or evidence.
