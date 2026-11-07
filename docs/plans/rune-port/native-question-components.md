# Native question components checkpoint

November 6, 2026. Component assembly `8b931ed57bf05487ca79f5ad779cae49dfcb3073` is accepted after fresh individual and root GPT-6.1 Sol high reviews. It combines native questionnaire presentation `aad4b5672`, response ledger `2ec921ce` and question transport `d47880f`. This is component acceptance. Production controller population, immutable-attempt orchestration, host integration and live question exposure remain open.

## Verified behavior

The UI preserves raw option identity and per-binding drafts, distinguishes skipped, cancelled, custom and multi-select answers, guards composition and stale state, and keeps the custom editor visible at both required window sizes. Runtime regressions reproduced and fixed stale custom answers, tab focus theft and editor clipping. Removing the actual focused chat composer now restores focus to the selected question option, while sidebar focus remains intact. Cold mounting and broader replacement focus still need the separate platform solution and native VoiceOver checks. No 95% score is claimed.

The content-free ledger binds the host instance and pin, typed chat/stream-or-run/prompt target, original device and immutable intent. Unknown outcomes retain their key, while changed intents cannot obtain another key for the same unresolved prompt. New and reused keys require successful receipt and directory synchronization through an explicit durable anchor. Review caught and corrected two durability gaps and an age-policy bug: an expired receipt now blocks only its matching retry, independent prompts remain usable, and exact definite late acknowledgements may retire their own receipt. No automatic resend or purge is introduced. Tests do not simulate physical power loss.

Transport validates existing v1 stream/run shapes, bounded Unicode answers, raw labels, dates, bindings and exact receipts. It rejects invalid writes before opening a connection. Run prompts come from the existing event stream; there is no invented run-question GET endpoint. HTTP requests explicitly disable automatic retries while retaining certificate validation, hostname checks, SPKI pinning and redirect rejection. The consumed-POST/lost-ack fixture observes one write; it does not reproduce an HTTP/2 protocol-NACK because that feature is absent from the locked build.

## Integrated evidence and limits

The [validation receipt](evidence/question-components/validation.json) retains 104 Rust tests, four platform-policy tests, 13 Python harness tests, six HTTPS scenarios and the native build, all passing. The existing approval, Stop and controller scenarios remain green. The root reviewer independently checked 80 native artifact hashes, six source hashes and 38 reference hashes, and found no actionable assembly issues.

The installed version 0.2.0 build 3 remains source `45534bc4`. This component checkpoint does not replace it. Backend question-session tests and native controller wiring are separate ongoing work. The proposed framework focus patch is not applied, and Cargo manifests, dependency pins, private-host lifetime and legacy chat storage remain unchanged.
