# Synthetic questionnaire review

2026-11-06. Fresh independent GPT-6.1 Sol/high review began at `06a8d342ab90d935aab2436a13a4f3168be0f1d3`, after normal merging accepted `45534bc4fcf4afcc75a9b1e034b251ac5bbe2eab`. Corrected source candidate is `3c7d69ebcc07156fb2f7e7c395f2a6a49611d888`. The reviewer confirmed no new actionable findings at that exact source. Cold-mount and broader focus/accessibility gates remain open by root's explicit scope decision.

## Findings and disposition

| Finding | Correction and evidence |
| --- | --- |
| P2 custom edits retained the previous Option after Escape/tab navigation | `56aeb96a4` synchronizes trimmed Custom answers on edit and removes blank answers. The retained RED emitted `Small change (Recommended)` instead of the typed custom answer. Current Runtime tests drive typing, Escape, navigation and submission, and check the emitted typed payload. They also assert that preedit text never enters that payload. |
| P2 returning to a drafted question stole tab focus | `56aeb96a4` keeps tab navigation from requesting custom-editor focus. Actual Runtime Home/Right navigation remains on tabs while preserving the draft. Explicit custom entry still requests editor focus. |
| P2 initial presentation did not focus an option | Root investigated the pinned public API and authorized `3c7d69ebc` to attach `focus_return("question-options")` to the real outgoing composer-input subtree. RED records no focus after a genuinely focused composer unmounts; GREEN records the selected option actually focused before any new gesture. Sidebar search retains focus and owns its typed `2`. Cold mount without outgoing focus, broader rebinding and VoiceOver handoff remain OPEN. The fixture-only AppSpec fallback admits explicit keys in the no-focus case and is not represented as actual focus parity. |
| P2 focused custom editor was clipped by the options viewport | `0d1dcf8f1` reveals the complete editor well on explicit open and input growth. The existing minimum-window interaction test now requires full input width and at least 64px visible height. All four final custom captures show the full 64px input inside the viewport. The clipped run remains separate before evidence. |

The reviewer inspected Rune's pinned focus and reveal implementations. Return focus resolves its target in the new tree and stays within the old focused subtree. Reveal requests resolve after the updated view commit, covering a newly mounted well and later growth. No framework pin, vendor patch, hidden text field, modal focus trap or simulated OS key is introduced.

## Validation and independent checks

- Current pure questionnaire suite passes 17/17 in 0.49s with one build job and one test thread. The earlier full pre-merge 72/72 result remains a separate dated result. No full-current-77 acceptance is claimed; root retained integration validation ownership during resource contention.
- Exact-f7 Electron reference was rebuilt from the retained immutable archive and type-checked. Its two opt-in theme journeys passed in 55.3s with no retries and `--fail-on-flaky-tests`. Twelve Ready/Multi/Custom captures cover both themes and both sizes.
- Final native run `0614b6429ddc4989aa92a91a6d4c6383` contains 20 Ready/Multi/Custom/Expired/Unknown captures. The reviewer independently verified all 80 artifact hashes, six source hashes, current binary and latest receipt. PNG dimensions match the requested sizes.
- Final custom inputs occupy y388–452 inside y236–464 at 680×560, and y628–692 inside y476–704 at 1200×800, in both themes. The focused input and footer actions were inspected visually.
- The reviewer also verified 38 retained reference artifact hashes and the earlier 80-artifact clipped run. All 20 final cold-state PNGs remain byte-identical to the reveal-corrected run before the composer-focus marker. The actual composer handoff is established by the separate Runtime flow, not those stills.
- The baseline diff leaves controller, transport, main, idempotency, host and manifests unchanged. Only synthetic fixture/test code populates the question state and connects the no-focus AppSpec hook. Production does not answer questions or advertise support.

Sources, hashes and logs are under [evidence/ui-questionnaire](evidence/ui-questionnaire/summary.json). Failed typing-timing capture, oversized fixture, stale custom answer and missing composer focus evidence are preserved. Fixture corrections did not weaken assertions, change production bounds, add retries or raise deadlines.

The [slice record](ui-questionnaire-slice.md) describes the typed intent and controller boundary. Root still owns production responder/clock/capability wiring, immutable durable response receipts, cold/rebinding/accessibility focus, exact integration acceptance and any live exposure. This is a bounded synthetic presentation handoff with no 95% score, installation or release claim. A final documentation/evidence commit requires exact-head scope confirmation before delivery.

Raw test logs retain Cargo's trailing blank lines. `git diff --check` therefore reports seven evidence-log EOF warnings; those logs are preserved verbatim. Source and authored-document whitespace checks pass. No whole-diff whitespace-clean claim is made.
