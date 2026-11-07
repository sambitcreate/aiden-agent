# Native onboarding reference and implementation

The UI lane uses the frozen renderer at `f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc` as the reference. The accepted native base is `ea8f65dc44284077c527e6731c0ad1a0243b3684`. This bounded round adds Profile, Provider and Tour presentation. Root owns private setup persistence, controller integration, installation and plan status.

The reference source is [onboarding-flow.tsx](https://github.com/sambitcreate/aiden-agent/blob/f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc/renderer/components/onboarding-flow.tsx). Its wizard has a 220-point sidebar, 56-point header, independently scrolling body and persistent footer within an 860 by 600 dialog. At widths of 760 or less the sidebar disappears. Workspace selection follows onboarding and is not a persisted wizard step.

## State and evidence matrix

The opt-in capture spec runs the production frozen renderer with an isolated profile and deterministic loopback LM Studio. Each state has light and dark PNG, accessibility tree and geometry/style metadata. The default viewport is 1200 by 800. The minimum comparison viewport is 720 by 560. Captures use reduced motion and a declared 300 ms settle interval. They do not prove normal motion, macOS font/chrome, VoiceOver or IME behavior.

| State | Reference evidence and independent assertion | Native outcome required |
| --- | --- | --- |
| Profile empty | Next disabled | No saved name or readiness invented |
| Profile filled and focused | Synthetic Avery draft, focused name field | Name preference only; no prompt personalization claim |
| Profile minimum | Sidebar hidden, footer reachable | Responsive layout and scrolling |
| Profile saving | Held `profile:setName`, input disabled | Busy state; duplicate submission blocked |
| Profile error | Rejected synthetic IPC response, profile remains open | Error preserves draft; no advance |
| Provider unconnected | Next disabled with accessible reason | Cached choices only; no automatic sign-in or catalog fetch |
| Profile Back | Saved name restored | Back changes presentation only |
| Provider resume | Real isolated relaunch after saved profile | Host chooses resume step |
| Custom provider error | Save without discovered default rejected | Actual supported auth/validation only |
| Custom provider cancel | Dialog closed, wizard remains | Cancellation does not create readiness |
| Provider expanded | Additional frozen renderer providers | Native choices come from current server status |
| Secret prompt | Secure Google key field, no key entered | Shared secure auth controls; secrets absent from actions/debug |
| Auth cancel | Key dialog closed, provider step remains | Bound cancellation; no fabricated success |
| Provider no models | Explicit empty discovery result | Error remains at provider |
| Tour skipped | Explicit transient provider skip | Finish can request Deferred; no local completion |
| Tour minimum | Body scrolls, footer stays visible | Accessible code-drawn native capability cards |
| Resume after skip | Real relaunch returns to provider | Transient skip is not durable completion |
| Tour ready | Real loopback discovery/save/progress | Only authoritative usable catalog admits provider |
| Workspace unselected | Completed wizard, No workspace | Workspace remains separate HostSettings |
| Workspace picker | Existing post-setup picker | Existing local workspace controls remain usable |
| Workspace cancel | Escape closes picker | No invented workspace creation |
| Completed resume | Real relaunch, wizard absent, selected model visible | Host acknowledgment is the only close/completion authority |
| Initial loading/error | Not in settled reference run | Checking setup; empty revision blocks writes, retry and host recovery remain |
| Uncertain write receipt | Not in settled reference run | Requires explicit reload before another mutation |

The profile failure and no-model states are labelled fault injection. They verify renderer behavior against controlled replies, not real disk-failure or network-failure handling. Native/backend tests must independently verify those contracts.

## Capture receipt

First run `b28b8fad632f43898495c321d5d9b0ed` passed both journeys in 37.5 seconds. Visual review found that a lingering synthetic profile-error toast and provider-success toast contaminated later clean states. That immutable run is retained for diagnosis.

Clean-state run `770f8e4e42404cc18bdb9eaf7bf4044c` passed both journeys in 50.7 seconds. Its spec waits for those unrelated toasts to disappear. It verified the complete cached source inventory against a fresh exact-f7 Git archive before reusing the earlier successful build. No source, dependency or app build changed between captures. Artifacts live under `packages/rune-macos/dist/ui-parity/onboarding-reference-f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc/runs/`; `capture-run.json` hashes every required artifact. Each run is immutable and only `latest.json` is replaced after validation.

Reproduce in the owned Cua Space with `bash packages/rune-macos/tests/ui-parity/capture-onboarding-reference.sh`. `RUNE_CAPTURE_REUSE=1` is valid only for that existing owned Space and verifies its frozen source inventory before use. The specs/config are opt-in comparison tooling outside ordinary E2E collection.

## Authority and intended differences

`ui_onboarding.rs` contains presentation and local drafts. A fresh opaque binding identifies each host owner/revision. All intents echo it. The backend revision is an opaque String. Same-revision refreshes retain drafts; replacement owner/revision resets presentation to the host-selected resume state. No UI code writes profile readiness, provider readiness or completion.

An empty revision, Loading, a pending request or `requires_reload` disables writes. An idle error can be reloaded explicitly. Auth responses remain available during ConnectingProvider only for the current flow/prompt, use the shared secure field and never place secrets in an action. Provider labels and auth choices come from server status. Only authoritative nonempty catalog counts populate usable provider IDs. Root revalidates every use/finish operation.

The native profile copy intentionally describes a name preference. The frozen renderer's model-context personalization claim has no ordinary prompt consumer and is not repeated. There is no operating-system name seed. The native tour advertises only shipped conversations, workspace selection, questions, approvals and saved question recaps. Unsupported Bots, browser, voice, attachments and device-sharing claims are omitted. Art uses code and theme tokens, without raster or brain illustrations. Workspace remains the existing HostSettings workflow and never blocks a completed onboarding outcome.

## Acceptance accounting

Reload reads private local state and never initiates model discovery or a network request. First-time setup for a keyless provider with no cached models is incomplete in this bounded native round. The UI explains that discovery is unavailable and allows another provider or explicit skip. A future explicit connection-check action needs separate backend review. Unknown auth cancellation retains the flow until a terminal event proves cleanup. Stop local server remains reachable on requires-reload errors.

Root approved `round0-proposal-v1` for provisional per-state measurements. Every slot needs evidence, unknowns receive zero credit and each hard gate is evaluated separately. The rubric remains labelled candidate in source. There is no 95 percent acceptance claim. Native per-state measurements and focused interaction results are recorded below. Full live-provider, physical input/IME, VoiceOver, normal motion and installed-app acceptance remain open.

## Reviewed source and native evidence

Code candidate `8e6c8b3ef550427b07c8e55f17dc3752d3791dc1` passed 69 native UI tests. Independent GPT-6.1 Sol high review found two P2 stale-control issues and one P3 copy issue. Follow-up `5393ec896021c24a4b3e77f249295dd75d353b56` fixes all three. The shared auth editor/radio guard checks exact current flow/prompt, submission, owner/revision, reload and busy state. Covered dispatch permits only bound onboarding and server-stop recovery. The sidebar promises only supported provider changes later. The reviewer confirmed this exact head with no further actionable findings.

The exact-source affected UI suite passed 72 tests, zero failures, in 10.14 seconds. Its 17 onboarding cases include live preconditions before retained-control rejection, keyboard profile submission, secure auth payloads, stale owner/flow/prompt rejection, loading/reload, back/skip, host-acknowledged advancement, minimum footer visibility and Stop recovery. These tests do not prove real daemon persistence or live provider authentication.

The offline example built on clean `5393ec896` in 2.89 seconds. Binary SHA-256 is `99461f146684df9806084276684eb5bb3c229c2d8e1281c8ef7b0d21f42f3290`. Native run `f1003d1dbeea4205b3ae518353c29a39` contains all 40 combinations of ten synthetic states, two themes and two viewports. All render successfully and report no Runtime warnings. The earlier run `27a62c959c574a1898b243ebf02b0972` is retained. Artifacts are under `packages/rune-macos/dist/ui-onboarding/native/runs/`; each immutable receipt hashes its binary and required capture files.

The [provisional assessment](evidence/ui-onboarding/provisional-assessments.json) accounts for all 44 frozen-reference states independently, with all 20 slots and six hard gates present in every case. Thirteen reference states per theme have a profile or wizard-shell counterpart. The other nine per theme receive no visual credit because their exact native state was not captured. Provider/tour records explicitly compare the shell only, since cached inventory and filtered capabilities differ. Background RGB samples are diagnostics and do not earn an entire palette slot. Unknown typography, density, corner geometry, full control-state palette, normal motion and reduced-motion traces receive zero credit.

| State group, in each theme | Provisional accounted credit | Main limits |
| --- | --- | --- |
| Profile filled-focus/minimum | 27.5 / 100 | Thirteen unknown slots; missing brand/forward glyphs; minor shell dimensions; client-normalized anchoring matches |
| Other captured profile states | 22.5 / 100 | Fourteen unknown slots; exact focused/error/saving feedback and full control geometry remain unmeasured |
| Provider and tour shell proxies | 13.75 / 100 | Fifteen unknown slots; exact body content and distinct reflow remain unmeasured |
| Expanded/custom/auth modal and workspace/completed states | 0 / 100 | All twenty slots unmeasured for an exact native counterpart |

These numbers are partial evidence accounting, not an estimate of overall UI quality or backend completion. No case is accepted. Every hard gate remains unknown at the full product level, despite focused behavioral coverage. The report records exact source Git blobs, reference/native receipt hashes and binary hash, and verifies every receipt artifact before scoring. `onboarding_report.py` reproduces it using the documented immutable run directories and `--source-head 5393ec896021c24a4b3e77f249295dd75d353b56`; it refuses stale source blobs. The scoring arithmetic is delegated to the existing `score.py` rather than a second calculator.


Independent arithmetic review reproduced all 44 results and all capture/source hashes, then required stricter inputs. The corrected record samples dialog, header, body and footer dimensions, uses the worst minor anchor for the 3 px footer/body mismatch, assigns zero for missing forward/brand glyphs, and leaves whole-family control geometry unmeasured instead of crediting a single forward button. The minimum profile now pairs with Avery-filled native evidence. Gallery reflow no longer repeats its grid-to-list regions deduction. Linux reference custom chrome is 28 px; dialog placement is compared relative to each client area's center, then major regions relative to the dialog. The raw 14 px origin difference is retained as data and does not cause artificial native padding or a fidelity deduction. The dependent 3 px footer/body boundary movement is diagnostic only and is charged once to dimensions. Independent client-normalized header/body-start and footer-bottom anchors match.
