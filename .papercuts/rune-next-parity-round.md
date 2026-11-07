# Rune next parity round, 2026-11-07

- Broad memory/plan reads produced truncated output. Narrow discovery to exact Rune entries and current acceptance records, and print command output directly instead of wrapping large strings in JSON.
- The coordination directory is outside Git. Query branch/status from each actual checkout, not the shared status directory.
- Tightened run envelope validation exposed an old HTTPS question fixture missing required terminal:false. It was rejected before question replay, causing the existing five-second wait to expire. Correct the fixture against published host output; preserve the original failure and leave timeout/assertions unchanged.
- Child-module impl methods need pub(super) for parent controller calls; initial compile visibility error corrected before behavior checks.
- Independent review found successful history reads can still be stale, and saved replies may arrive before queued SSE suffixes. Both schedules now have behavioral RED reproductions; keep one live generation until terminal and require saved-current-reply evidence before dropping output.
- zsh treats unmatched globs as errors; use rg file inventories before reading optional paths.
- UI lane mirrored the pending-run guard beside busy while root placed it beside loading. Git merged both without a textual conflict, creating duplicate Rust fields/defaults and guards. First assembly compile caught this; resolve the semantic overlap to one field/default/guard before testing composition.
- Early private-controller review caught auth cancel ACK vs terminal cleanup and stale prompt-error ownership; fixture now follows original coordinator semantics rather than treating any ACK as settlement.
- Assembly review caught raw verifier intents rejected by the real UI draft/selection guards; drive mounted inputs and radio choices instead. Resolve and select the added canonical folder by actual workspace ID before claiming its chat acceptance.
- Auth request errors can follow accepted input. Preserve the exact flow until authoritative progress or terminal cleanup; a setup snapshot alone cannot resolve that uncertainty.

- Packaged HTTPS fixture used a saved ID different from done.messageId and omitted the cancelled partial transcript/timeline. Strict history ownership exposed both inaccuracies. Align fixture with original server persistence and timeline-before-cancel ordering; retain both initial failures, with no timeout, retry or assertion weakening.
- Long evidence lines can exceed tool output limits. Read bounded fields or excerpts instead of dumping full manifest/logs.
