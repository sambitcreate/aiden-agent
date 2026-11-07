# Native question transport, 2026-11-06

Bounded platform component extends `packages/rune-macos/src/remote.rs` only. See `docs/plans/rune-port/native-question-transport.md` for API signatures, source contracts and focused validation. `StreamQuestion` has stream/chat IDs and required expiry; `RunQuestion` has neither stream/chat ID and optional expiry. `RunQuestionSnapshot` locally binds the run supplied by the owner of a validated SSE event. There is no run-question GET endpoint.

Raw labels including `(Recommended)` remain wire identities. Strict field/type, Unicode length, displayed-label uniqueness, answer membership/index/mode and receipt/date validation run before writes or receipt adoption. Current APIs preserve existing v1 request/receipt bodies and caller-owned stable keys. The shared reqwest builder disables protocol-NACK retry defaults; no certificate/hostname/SPKI, proxy or redirect policy is weakened.

Ten focused Rust question tests passed with one Cargo job and default test threading, including the production pinned-TLS fixture and a zero-TCP negative validation case. The initial compile comparison typo was corrected before execution. The response UI/controller, generation/authority ownership, durable ledger integration, capability population, daemon support and installed build remain separate root-owned work. No plan status or shipped capability is advanced.
